//! Fallos de página (#PF, vector 14).
//!
//! Orden (I-009 sección 6):
//! 1. Se lee CR2 antes que nada (otro fallo lo pisaría).
//! 2. Bits reservados en una entrada: las tablas están corruptas → `fallo_nucleo`.
//! 3. Modo núcleo en una dirección del núcleo (incluida la guarda de una pila
//!    del núcleo) → `fallo_nucleo` con el motivo.
//! 4. Modo núcleo en una dirección de usuario: solo se resuelve si la
//!    instrucción tiene recuperación (`cpu::usuario::buscar_recuperacion`) y
//!    el contexto es válido (interrupciones habilitadas, fuera de una
//!    interrupción, con un proceso actual). Si no se resuelve, se sigue en la
//!    recuperación. Sin recuperación → `fallo_nucleo`.
//! 5. Resolución con interrupciones habilitadas: región, permisos
//!    (ejecución, escritura), demanda, copia al escribir, paginador (se
//!    espera de forma interrumpible), página guardada en un respaldo (igual),
//!    crecimiento de pilas `CRECE_ABAJO`, instalación; si falta memoria se
//!    recupera de forma directa una vez y, si un respaldo puede sacar páginas,
//!    se espera a que salgan (`respaldo::Paciencia`).
//! 6. Fallo de usuario sin resolver: primero un rango de reparo del proceso
//!    (`avisos::buscar_reparo`: continúa allí con `rax = -DireccionInvalida`);
//!    si no, `avisos::excepcion_de_usuario` con el motivo (`motivo_fallo`).
//!
//! Con la raíz huésped G cargada la zona anfitriona no se ve: un acceso
//! ahí es `NO_MAPEADO` y no se buscan reparos (el código huésped no los tiene).

use alloc::sync::Arc;

use comun::arranque::disposicion::MITAD_ALTA;
use comun::llamadas::{Error, motivo_fallo};
use comun::medicion::cuenta;

use super::espacio::{Espacio, Pedido, Resolucion};
use super::respaldo::Paciencia;
use super::{DirVirtual, pcid, presion, zona_nucleo};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::registros;
use crate::tareas::Proceso;

/// Bits del código de error de #PF.
mod codigo {
    pub const ESCRITURA: u64 = 1 << 1;
    pub const RESERVADO: u64 = 1 << 3;
    pub const INSTRUCCION: u64 = 1 << 4;
    pub const CLAVE: u64 = 1 << 5;
    /// Acceso de pila sombra (CET).
    pub const PILA_SOMBRA: u64 = 1 << 6;
    pub const PRESENTE: u64 = 1 << 0;
    pub const USUARIO: u64 = 1 << 2;
}

/// Cómo terminó el intento de resolver.
enum Final {
    Resuelto,
    /// Una espera del paginador se interrumpió por un aviso: el acceso se
    /// repite después de entregarlo (en modo núcleo, va a la recuperación).
    Interrumpido,
    /// No se pudo: motivo de `motivo_fallo`.
    Fallo(u32),
}

/// Atiende un fallo de página. Lo llama `cpu::idt` para el vector 14.
pub fn fallo_de_pagina(marco: &mut MarcoInterrupcion) {
    let cr2 = registros::leer_cr2();
    crate::medicion::contar(crate::medicion::Contador::FallosPagina);
    let desde = crate::medicion::muestreo::ahora();
    let error = marco.codigo_error;
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::FALLOS_PAGINA, crate::medicion::traza::tipo::FALLO_DE_PAGINA, cr2, error as u32);

    if error & codigo::RESERVADO != 0 {
        crate::fallos::fallo_nucleo(marco, "fallo de página por bits reservados en una entrada de las tablas de páginas");
    }

    // Una página que el anfitrión está trayendo no es un fallo del programa.
    if marco.es_usuario() && crate::anfitriones::esperar_pagina(cr2) {
        registros::deshabilitar_interrupciones();
        return;
    }

    if !marco.es_usuario() {
        fallo_en_nucleo(marco, cr2, error);
    } else {
        fallo_en_usuario(marco, cr2, error);
    }
    let lugar = if error & codigo::USUARIO != 0 { cuenta::FALLO_USUARIO } else { cuenta::FALLO_NUCLEO };
    crate::medicion::muestreo::contar(lugar, desde);
    // `preparar_vuelta_usuario` y la vuelta al núcleo esperan las
    // interrupciones apagadas (el `iretq` restaura las del marco).
    registros::deshabilitar_interrupciones();
}

/// Qué pidió el acceso, según el código de error.
fn pedido_de(error: u64) -> Pedido {
    if error & codigo::PILA_SOMBRA != 0 {
        Pedido::PilaSombra
    } else if error & codigo::INSTRUCCION != 0 {
        Pedido::Ejecutar
    } else if error & codigo::ESCRITURA != 0 {
        Pedido::Escribir
    } else {
        Pedido::Leer
    }
}

fn fallo_en_nucleo(marco: &mut MarcoInterrupcion, cr2: u64, error: u64) {
    if cr2 >= MITAD_ALTA {
        if error & (codigo::INSTRUCCION | codigo::PRESENTE) == codigo::INSTRUCCION | codigo::PRESENTE {
            crate::seguridad::registrar_violacion(
                comun::llamadas::evento_seguridad::NX,
                error | comun::llamadas::evento_seguridad::EN_NUCLEO,
                marco.rip,
                cr2,
            );
        }
        if zona_nucleo::es_guarda_de_pila(DirVirtual(cr2)) {
            crate::fallos::fallo_nucleo(marco, "desborde de una pila del núcleo (acceso a su página de guarda)");
        }
        crate::fallos::fallo_nucleo(marco, "fallo de página del núcleo en una dirección del núcleo");
    }
    if error & codigo::INSTRUCCION != 0 {
        // El núcleo saltó a código de usuario: SMEP lo detuvo.
        crate::seguridad::registrar_violacion(
            comun::llamadas::evento_seguridad::SMEP,
            error | comun::llamadas::evento_seguridad::EN_NUCLEO,
            marco.rip,
            cr2,
        );
        crate::fallos::fallo_nucleo(marco, "el núcleo intentó ejecutar una página de usuario (SMEP)");
    }
    let Some(recuperacion) = crate::cpu::usuario::buscar_recuperacion(marco.rip) else {
        if error & codigo::PRESENTE != 0 && crate::cpu::caracteristicas::smap_activo() {
            crate::seguridad::registrar_violacion(
                comun::llamadas::evento_seguridad::SMAP,
                error | comun::llamadas::evento_seguridad::EN_NUCLEO,
                marco.rip,
                cr2,
            );
        }
        crate::fallos::fallo_nucleo(
            marco,
            "fallo de página del núcleo en una dirección de usuario fuera de las rutinas de copia",
        );
    };
    let contexto_valido = marco.rflags & registros::rflags::IF != 0
        && crate::cpu::percpu::actual().anidamiento() == 0
        && error & codigo::CLAVE == 0;
    let proceso = crate::tareas::proceso_actual();
    let resuelto = match (&proceso, contexto_valido) {
        (Some(proceso), true) => {
            // SEGURIDAD: el código interrumpido tenía las interrupciones
            // habilitadas (IF en el marco) y no era una interrupción: puede
            // dormir, así que el fallo también.
            unsafe { registros::habilitar_interrupciones() };
            matches!(resolver(proceso, cr2, pedido_de(error), false), Final::Resuelto)
        }
        _ => false,
    };
    if !resuelto {
        // Con pila sombra del núcleo, el `iretq` compara el rip del marco
        // con el que guardó el procesador: se cambian los dos.
        crate::cpu::pila_sombra::cambiar_rip_de_marco(marco, recuperacion);
    }
}

fn fallo_en_usuario(marco: &mut MarcoInterrupcion, cr2: u64, error: u64) {
    let Some(proceso) = crate::tareas::proceso_actual() else {
        crate::fallos::fallo_nucleo(marco, "fallo de página de usuario sin proceso actual");
    };
    // SEGURIDAD: venía de modo usuario, donde las interrupciones siempre
    // están habilitadas; resolver puede dormir (paginador, cerrojos).
    unsafe { registros::habilitar_interrupciones() };
    let final_ = if cr2 >= MITAD_ALTA {
        Final::Fallo(motivo_fallo::NO_MAPEADO)
    } else if error & codigo::CLAVE != 0 {
        Final::Fallo(motivo_fallo::PERMISO)
    } else {
        resolver(&proceso, cr2, pedido_de(error), true)
    };
    let motivo = match final_ {
        Final::Resuelto | Final::Interrumpido => return,
        Final::Fallo(m) => m,
    };
    if motivo == motivo_fallo::PERMISO
        && error & (codigo::INSTRUCCION | codigo::PRESENTE) == codigo::INSTRUCCION | codigo::PRESENTE
    {
        crate::seguridad::registrar_violacion(comun::llamadas::evento_seguridad::NX, error, marco.rip, cr2);
    }
    if !en_raiz_huesped(proceso.espacio())
        && let Some(reparo) = crate::avisos::buscar_reparo(&proceso, marco.rip)
    {
        marco.rip = reparo;
        marco.rax = (-(Error::DireccionInvalida as i64)) as u64;
        return;
    }
    let excepcion = crate::avisos::Excepcion { vector: 14, codigo: error, direccion: cr2, motivo_fallo: motivo };
    drop(proceso);
    crate::avisos::excepcion_de_usuario(marco, excepcion);
}

/// Indica si la CPU tiene cargada la raíz huésped G de `espacio`.
fn en_raiz_huesped(espacio: &Espacio) -> bool {
    let (_, id) = pcid::espacio_actual();
    espacio.id_raiz_huesped() == Some(id)
}

/// Resuelve el fallo en el espacio del proceso actual. `de_usuario`: lo hizo
/// el programa y no una copia del núcleo.
fn resolver(proceso: &Arc<Proceso>, cr2: u64, pedido: Pedido, de_usuario: bool) -> Final {
    let espacio = proceso.espacio();
    espacio.contar_fallo();
    let huesped = en_raiz_huesped(espacio);
    if huesped && espacio.es_de_anfitriona(cr2) {
        return Final::Fallo(motivo_fallo::NO_MAPEADO);
    }
    let emergencia = espacio.es_critico_memoria();
    let mut recupero = false;
    let mut paciencia = Paciencia::nueva();
    loop {
        match espacio.resolver(cr2, pedido, huesped, emergencia || paciencia.usar_reserva()) {
            Resolucion::Resuelta => return Final::Resuelto,
            Resolucion::Esperar(espera) => match espera.esperar(de_usuario) {
                Ok(()) => {}
                Err(Error::Interrumpido) => return Final::Interrumpido,
                Err(_) => return Final::Fallo(motivo_fallo::PAGINADOR),
            },
            Resolucion::NoMapeado => return Final::Fallo(motivo_fallo::NO_MAPEADO),
            Resolucion::Permiso => return Final::Fallo(motivo_fallo::PERMISO),
            Resolucion::Paginador(_) => return Final::Fallo(motivo_fallo::PAGINADOR),
            Resolucion::SinMemoria(_) => {
                // Una sola recuperación directa; si no liberó nada (o el
                // límite es el del grupo), solo queda lo que pueda sacar un
                // respaldo. Sin él, el fallo es por falta de memoria.
                if !recupero {
                    recupero = true;
                    if presion::recuperar_directo() != 0 {
                        continue;
                    }
                }
                match paciencia.esperar(de_usuario) {
                    Ok(true) => {}
                    Ok(false) => return Final::Fallo(motivo_fallo::SIN_MEMORIA),
                    Err(_) => return Final::Interrumpido,
                }
            }
        }
    }
}
