//! Cargador dinámico de Nuvarok: el intérprete (`PT_INTERP`) de los
//! programas enlazados con bibliotecas compartidas. Corre dentro del proceso
//! del programa, en modo usuario; el núcleo solo lo carga a él (con
//! `ProcesoCargar`, como a cualquier static-pie).
//!
//! Recibe en el mensaje inicial el programa (`papel::EJECUTABLE`) y las
//! bibliotecas que puede usar (`papel::BIBLIOTECA`), y entonces:
//! 1. Lee el programa y, a lo ancho, cada `DT_NEEDED` (`carga::descubrir`).
//! 2. Mapea cada módulo en una base al azar con W^X (`carga::mapear`).
//! 3. Ubica los bloques de TLS (`tls`).
//! 4. Resuelve símbolos y aplica las reubicaciones, las que llaman a un
//!    resolvedor al final (`enlace`), y deja RELRO de solo lectura.
//! 5. Arma el mensaje inicial del programa con todas las manijas que recibió
//!    y el `EntornoDinamico` (finalizadores y TLS).
//! 6. Prepara el TLS del hilo principal y le fija la base de FS.
//! 7. Corre los iniciadores (dependencias antes que quien las usa) y salta a
//!    la entrada del programa con `rdi` = canal, `rsi` = base y `rdx` =
//!    entorno. El programa llama a `finalizar` antes de salir.
//!
//! Si algo falla, escribe en la consola el detalle completo y termina con
//! el error como código negativo. Declaración:
//! `docs/declaraciones/cargador-dinamico.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod carga;
mod enlace;
mod tls;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use biblioteca as nv;
use cargador_dinamico::elf_dinamico::{Imagen, Rango};
use cargador_dinamico::lanzar::bytes_mensaje;
use nv::interfaz::{
    EntornoDinamico, RESERVA_BLOQUE_HILO, TipoObjeto, VERSION_ENTORNO_DINAMICO, derechos, mapeo, papel, propiedad,
};
use nv::{Canal, Error, Inicio, Manija, Memoria, llamada, memoria};

use carga::{Disponible, Problema, problema};
use enlace::{Enlazador, Modulo};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    match cargar(&mut inicio) {
        // `cargar` solo vuelve si algo falló: si no, salta al programa.
        Ok(nunca) => match nunca {},
        Err(p) => {
            nv::eprintln!("cargador dinámico: {}", p.detalle);
            -(p.error as i64)
        }
    }
}

/// Una manija para el mensaje inicial del programa.
struct Entrega {
    papel: u32,
    indice: u32,
    nombre: String,
    manija: Manija,
}

/// Finalizadores de todos los módulos, en el orden en que se llaman.
static FINALIZADORES: AtomicPtr<Vec<u64>> = AtomicPtr::new(core::ptr::null_mut());
static FINALIZADO: AtomicBool = AtomicBool::new(false);

/// `EntornoDinamico::finalizar`: corre los finalizadores una sola vez. No
/// reserva memoria ni toma candados (corre con la base de FS del programa).
extern "C" fn finalizar() {
    if FINALIZADO.swap(true, Ordering::AcqRel) {
        return;
    }
    let lista = FINALIZADORES.load(Ordering::Acquire);
    if lista.is_null() {
        return;
    }
    // SEGURIDAD: viene de `Box::leak` y nunca se libera ni cambia.
    for &funcion in unsafe { &*lista } {
        llamar(funcion);
    }
}

/// Llama a un iniciador o finalizador (`extern "C" fn()`). Nuvarok no les
/// pasa argumentos.
fn llamar(funcion: u64) {
    // SEGURIDAD: la dirección sale de `DT_INIT`, `DT_FINI` o de un arreglo de
    // iniciadores o finalizadores de un módulo mapeado y reubicado; por
    // convención es una función sin argumentos.
    let f: extern "C" fn() = unsafe { core::mem::transmute(funcion as usize) };
    f();
}

/// Lee los punteros de un arreglo de iniciadores o finalizadores (ya
/// reubicados). 0 y -1 no son funciones y se saltan.
fn arreglo(base: u64, rango: Option<Rango>, modulo: &Modulo<'_>) -> Result<Vec<u64>, Problema> {
    let Some(r) = rango else { return Ok(Vec::new()) };
    let direccion = base.wrapping_add(r.direccion);
    if !modulo.mapeado.contiene(direccion, r.largo.saturating_mul(8)) {
        return Err(problema(
            Error::FormatoInvalido,
            format!("«{}»: un arreglo de iniciadores o finalizadores ({:#x}) está fuera de la imagen", modulo.nombre, r.direccion),
        ));
    }
    let mut lista = Vec::new();
    for i in 0..r.largo {
        // SEGURIDAD: dentro de un segmento del módulo (comprobado arriba).
        let valor = unsafe { core::ptr::read_unaligned((direccion + 8 * i) as *const u64) };
        if valor != 0 && valor != u64::MAX {
            lista.push(valor);
        }
    }
    Ok(lista)
}

/// Orden de iniciación: cada módulo después de sus dependencias (recorrido
/// en profundidad desde el programa; un ciclo se corta donde se cierra).
fn orden_de_iniciacion(dependencias: &[Vec<usize>]) -> Vec<usize> {
    let mut orden = Vec::new();
    let mut visto = alloc::vec![false; dependencias.len()];
    // Pila explícita: (módulo, siguiente dependencia a mirar).
    let mut pila: Vec<(usize, usize)> = alloc::vec![(0, 0)];
    visto[0] = true;
    while let Some((m, i)) = pila.pop() {
        if let Some(&d) = dependencias[m].get(i) {
            pila.push((m, i + 1));
            if !visto[d] {
                visto[d] = true;
                pila.push((d, 0));
            }
        } else {
            orden.push(m);
        }
    }
    orden
}

/// Hace todo; si sale bien no vuelve (salta al programa).
fn cargar(inicio: &mut Inicio) -> Result<core::convert::Infallible, Problema> {
    let pagina_tiempo = inicio.mensaje().map(|m| m.pagina_tiempo).ok_or_else(|| {
        problema(Error::EstadoIncorrecto, String::from("arrancó sin mensaje inicial; no sabe qué programa cargar"))
    })?;

    // Las manijas recibidas, separadas: el programa, las bibliotecas y lo demás.
    let mut entregas: Vec<Entrega> = Vec::new();
    let mut programa: Option<(Disponible, u32)> = None;
    let mut bibliotecas: Vec<(Disponible, u32)> = Vec::new();
    for suelta in inicio.tomar_otras() {
        let es_memoria = suelta.tipo == Some(TipoObjeto::Memoria);
        match suelta.papel {
            papel::EJECUTABLE if es_memoria && programa.is_none() => {
                let memoria = Memoria::desde_manija(suelta.manija);
                programa = Some((Disponible { nombre: suelta.nombre, memoria }, suelta.indice));
            }
            papel::BIBLIOTECA if es_memoria => {
                let memoria = Memoria::desde_manija(suelta.manija);
                bibliotecas.push((Disponible { nombre: suelta.nombre, memoria }, suelta.indice));
            }
            _ => entregas.push(Entrega {
                papel: suelta.papel,
                indice: suelta.indice,
                nombre: suelta.nombre,
                manija: suelta.manija,
            }),
        }
    }
    let (programa, indice_programa) = programa.ok_or_else(|| {
        problema(Error::NoEncontrado, String::from("el mensaje inicial no trae el programa (papel::EJECUTABLE)"))
    })?;

    // 1 y 2: leer y mapear cada módulo.
    let archivos = carga::descubrir(&programa, &bibliotecas)?;
    let mut modulos: Vec<Modulo<'_>> = Vec::with_capacity(archivos.len());
    for archivo in &archivos {
        let imagen = Imagen::leer(&archivo.datos, &archivo.nombre)?;
        let mapeado = carga::mapear(&imagen, &archivo.nombre)?;
        modulos.push(Modulo { nombre: &archivo.nombre, imagen, mapeado, tls: None });
    }

    // 3: bloques de TLS, en el orden de los módulos (el programa primero).
    let entrada_tls: Vec<_> = modulos.iter().map(|m| (m.imagen.tls, m.mapeado.base)).collect();
    let (tabla, indices) = tls::Tabla::calcular(&entrada_tls);
    for (modulo, indice) in modulos.iter_mut().zip(indices) {
        modulo.tls = indice;
    }
    let tabla = tls::publicar(tabla);

    // 4: reubicar de la última biblioteca al programa, después las diferidas
    // y RELRO.
    let mut enlazador = Enlazador::nuevo(&modulos, tabla);
    for m in (0..modulos.len()).rev() {
        enlazador.reubicar(m);
    }
    if enlazador.problemas.is_empty() {
        enlazador.aplicar_diferidas();
    }
    enlazador.resultado()?;
    for modulo in &modulos {
        carga::proteger_relro(&modulo.imagen, &modulo.mapeado, modulo.nombre)?;
    }

    // Iniciadores y finalizadores, ya reubicados.
    let dependencias: Vec<Vec<usize>> = archivos.iter().map(|a| a.dependencias.clone()).collect();
    let orden = orden_de_iniciacion(&dependencias);
    let mut iniciadores: Vec<u64> = Vec::new();
    let mut finalizadores: Vec<u64> = Vec::new();
    if let Some(d) = modulos[0].imagen.dinamica.as_ref() {
        iniciadores.extend(arreglo(modulos[0].mapeado.base, d.preinit_array, &modulos[0])?);
    }
    for &m in &orden {
        let modulo = &modulos[m];
        let Some(d) = modulo.imagen.dinamica.as_ref() else { continue };
        let base = modulo.mapeado.base;
        if let Some(init) = d.init {
            iniciadores.push(base.wrapping_add(init));
        }
        iniciadores.extend(arreglo(base, d.init_array, modulo)?);
    }
    for &m in orden.iter().rev() {
        let modulo = &modulos[m];
        let Some(d) = modulo.imagen.dinamica.as_ref() else { continue };
        let base = modulo.mapeado.base;
        finalizadores.extend(arreglo(base, d.fini_array, modulo)?.into_iter().rev());
        if let Some(fini) = d.fini {
            finalizadores.push(base.wrapping_add(fini));
        }
    }
    FINALIZADORES.store(Box::leak(Box::new(finalizadores)), Ordering::Release);

    let base_programa = modulos[0].mapeado.inicio;
    let entrada = modulos[0].mapeado.base.wrapping_add(modulos[0].imagen.elf.punto_de_entrada());
    if !modulos[0].mapeado.contiene(entrada, 1) {
        return Err(problema(Error::FormatoInvalido, format!("la entrada de «{}» ({entrada:#x}) cae fuera de sus segmentos", modulos[0].nombre)));
    }

    // 5: mensaje inicial del programa: todo lo que llegó, en el orden del
    // núcleo, más el programa y las bibliotecas.
    let hilo_propio = llamada::hilo_actual().map_err(|e| problema(e, String::from("HiloActual")))?;
    let mut lista: Vec<Entrega> = Vec::new();
    let espacio = match inicio.tomar_espacio() {
        Some(e) => e.en_manija(),
        None => {
            let copia = llamada::manija_duplicar(memoria::espacio_bruto(), derechos::MISMOS)
                .map_err(|e| problema(e, String::from("ManijaDuplicar del espacio propio")))?;
            // SEGURIDAD: la manija la acaba de crear el núcleo y solo la tiene este valor.
            unsafe { Manija::desde_bruto(copia) }
        }
    };
    if let Some(p) = inicio.tomar_proceso() {
        lista.push(Entrega { papel: papel::PROCESO_PROPIO, indice: 0, nombre: String::new(), manija: p.en_manija() });
    }
    if let Some(h) = inicio.tomar_hilo() {
        lista.push(Entrega { papel: papel::HILO_PROPIO, indice: 0, nombre: String::from("principal"), manija: h.en_manija() });
    }
    lista.push(Entrega { papel: papel::ESPACIO_PROPIO, indice: 0, nombre: String::new(), manija: espacio });
    if let Some(g) = inicio.tomar_grupo_raiz() {
        lista.push(Entrega { papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new(), manija: g.en_manija() });
    }
    if let Some(r) = inicio.tomar_recurso_raiz() {
        lista.push(Entrega { papel: papel::RECURSO_RAIZ, indice: 0, nombre: String::new(), manija: r.en_manija() });
    }
    if let Some(r) = inicio.tomar_registro_previo() {
        lista.push(Entrega { papel: papel::REGISTRO_PREVIO, indice: 0, nombre: String::new(), manija: r.en_manija() });
    }
    for p in inicio.tomar_programas() {
        lista.push(Entrega { papel: papel::PROGRAMA, indice: p.indice, nombre: p.nombre, manija: p.memoria.en_manija() });
    }
    lista.push(Entrega {
        papel: papel::EJECUTABLE,
        indice: indice_programa,
        nombre: programa.nombre.clone(),
        manija: programa.memoria.en_manija(),
    });
    for (b, indice) in bibliotecas {
        lista.push(Entrega { papel: papel::BIBLIOTECA, indice, nombre: b.nombre, manija: b.memoria.en_manija() });
    }
    lista.extend(entregas);
    let vistas: Vec<(u32, u32, &str)> = lista.iter().map(|e| (e.papel, e.indice, e.nombre.as_str())).collect();
    let bytes = bytes_mensaje(pagina_tiempo, base_programa, &vistas);
    drop(vistas);
    let manijas: Vec<Manija> = lista.into_iter().map(|e| e.manija).collect();
    let cantidad = manijas.len();
    let (nuestro, suyo) = Canal::crear().map_err(|e| problema(e, String::from("CanalCrear del canal inicial del programa")))?;
    nuestro
        .escribir_moviendo(&bytes, manijas)
        .map_err(|e| problema(e.error, format!("CanalEscribir del mensaje inicial del programa ({cantidad} manijas)")))?;
    drop(nuestro);
    let canal = suyo.en_manija().soltar_sin_cerrar();

    // 6: TLS del hilo principal: los bloques bajo `tp` y la reserva del
    // bloque del hilo sobre él, todo en cero.
    let largo = tabla
        .tamano
        .checked_add(RESERVA_BLOQUE_HILO)
        .and_then(|n| n.checked_add(tabla.alineacion))
        .ok_or_else(|| problema(Error::FueraDeRango, String::from("TLS demasiado grande")))?;
    let region = memoria::mapear_anonima(largo as usize, mapeo::LEER | mapeo::ESCRIBIR)
        .map_err(|e| problema(e, format!("mapear el TLS del hilo principal ({largo} bytes)")))?;
    let (direccion, _) = region.into_raw();
    let tp = (direccion as u64 + tabla.tamano).div_ceil(tabla.alineacion) * tabla.alineacion;
    let entorno: &'static EntornoDinamico = Box::leak(Box::new(EntornoDinamico {
        version: VERSION_ENTORNO_DINAMICO,
        _relleno: 0,
        finalizar: finalizar as *const () as u64,
        tls_tamano: tabla.tamano,
        tls_alineacion: tabla.alineacion,
        tls_iniciar: tls::iniciar as *const () as u64,
        tp_principal: tp,
    }));
    let iniciadores: &'static [u64] = Box::leak(iniciadores.into_boxed_slice());
    tls::iniciar(tp);
    // Desde aquí la base de FS es la del programa: nada de lo que sigue
    // reserva memoria ni toma candados de la biblioteca del cargador.
    llamada::objeto_escribir_propiedad(hilo_propio, propiedad::BASE_FS, &tp.to_ne_bytes())
        .map_err(|e| problema(e, format!("fijar la base de FS del hilo principal en {tp:#x}")))?;
    let _ = llamada::manija_cerrar(hilo_propio);

    // 7: iniciadores y entrada.
    for &f in iniciadores {
        llamar(f);
    }
    // SEGURIDAD: `entrada` está dentro de un segmento del programa
    // (comprobado); por la convención de arranque es una
    // `extern "C" fn(canal, base, entorno) -> !`.
    let saltar: extern "C" fn(u64, u64, u64) -> ! = unsafe { core::mem::transmute(entrada as usize) };
    saltar(u64::from(canal), base_programa, entorno as *const EntornoDinamico as u64)
}
