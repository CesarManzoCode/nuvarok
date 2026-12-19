//! Modo huésped: un proceso con zona huésped cuyo hilo anfitrión entra al
//! huésped, que ejecuta instrucciones propias y sale por `syscall`, por
//! excepciones y por expulsión desde otro hilo.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::interfaz::{EstadoHuesped, PROCESO_CON_HUESPED, mapeo, motivo_fallo};
use nv::llamada;
use nv::tiempo::{Duracion, Instante};
use nv::{Error, Memoria};

use crate::apoyo::plazo_ms;
use crate::ctx::Ctx;
use crate::hijos::{
    BASE_CODIGO_HUESPED, BASE_COMPARTIDA, BASE_DATOS_HUESPED, Compartida, Hijo,
};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas::{self, Huesped};

const RONDAS: usize = 4;
const TAM_DATOS: u64 = 0x1_0000;

struct Escenario {
    hijo: Hijo,
    compartida: Compartida,
    guest: Huesped,
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("modo huésped");
    let mut escenario: Option<Escenario> = None;
    informe.probar("ProcesoCrear(PROCESO_CON_HUESPED) y zona huésped", || {
        let creado = preparar(ctx)?;
        let texto = dice(
            "proceso con zona huésped, código y datos del huésped mapeados en ella",
            format!(
                "código en {:#x} y datos en {:#x} (zona huésped), anfitrión en marcha",
                BASE_CODIGO_HUESPED, BASE_DATOS_HUESPED
            ),
        );
        escenario = Some(creado);
        Ok(texto)
    });
    informe.probar("HuespedEntrar: el huésped ejecuta y hace syscall", || {
        llamada_del_huesped(necesario(&escenario)?)
    });
    informe.probar("HuespedEntrar: excepción #UD del huésped", || {
        excepcion_ud(necesario(&escenario)?)
    });
    informe.probar("HuespedEntrar: fallo de página del huésped", || {
        fallo_de_pagina(necesario(&escenario)?)
    });
    informe.probar("HuespedExpulsar desde otro hilo", || expulsion(necesario(&escenario)?));
    informe.probar("Fin del anfitrión y contabilidad del huésped", || {
        fin(necesario(&escenario)?)
    });
}

fn necesario(escenario: &Option<Escenario>) -> Result<&Escenario, Falla> {
    escenario.as_ref().ok_or_else(|| {
        Falla::con_error(
            "el proceso con huésped no se pudo preparar (ver la primera línea de la sección)",
            Error::EstadoIncorrecto,
        )
    })
}

fn preparar(ctx: &Ctx) -> Result<Escenario, Falla> {
    let compartida = Compartida::nueva()?;
    compartida.registrar_futex()?;
    let anfitrion = programas::anfitrion_huesped(BASE_COMPARTIDA, RONDAS);
    let hijo = Hijo::crear(ctx.grupo()?, "huesped", PROCESO_CON_HUESPED, &anfitrion)?;
    hijo.mapear(compartida.memoria(), BASE_COMPARTIDA, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    let guest = programas::huesped();
    let codigo = Memoria::crear(4096).en("MemoriaCrear(código del huésped)")?;
    codigo
        .escribir(0, guest.codigo.bytes())
        .en("MemoriaEscribir(código del huésped)")?;
    hijo.mapear(
        &codigo,
        BASE_CODIGO_HUESPED,
        4096,
        mapeo::LEER | mapeo::EJECUTAR | mapeo::ZONA_HUESPED,
    )?;
    let datos = Memoria::crear(TAM_DATOS).en("MemoriaCrear(datos del huésped)")?;
    hijo.mapear(
        &datos,
        BASE_DATOS_HUESPED,
        TAM_DATOS,
        mapeo::LEER | mapeo::ESCRIBIR | mapeo::ZONA_HUESPED,
    )?;
    let mut estado = EstadoHuesped::default();
    estado.registros.rip = BASE_CODIGO_HUESPED;
    estado.registros.rsp = BASE_DATOS_HUESPED + TAM_DATOS - 8;
    estado.registros.rflags = 0x202;
    compartida.pagina().guardar_estado(&estado);
    hijo.iniciar()?;
    Ok(Escenario { hijo, compartida, guest })
}

/// Una ronda: el huésped sale de `rip` y se devuelve el motivo de salida
/// (valor de `rax` de `HuespedEntrar`) con el estado que dejó el núcleo.
fn ronda(
    e: &Escenario,
    i: usize,
    rip: u64,
    expulsar: bool,
) -> Result<(u64, EstadoHuesped), Falla> {
    let pagina = e.compartida.pagina();
    let mut estado = pagina.cargar_estado();
    estado.registros.rip = rip;
    estado.registros.rax = 0;
    estado.vector = 0;
    estado.codigo_error = 0;
    estado.direccion_fallo = 0;
    estado.motivo_fallo = 0;
    pagina.guardar_estado(&estado);
    pagina.ir[i].store(1, Ordering::Release);
    llamada::futex_despertar(&pagina.ir[i], 1, 0).en("FutexDespertar")?;
    if expulsar {
        nv::hilo::dormir(Duracion::desde_ms(60));
        e.hijo.hilo.expulsar_huesped().en("HuespedExpulsar")?;
    }
    let limite = Instante::ahora().mas(Duracion::desde_ms(3000));
    while pagina.hecho[i].load(Ordering::Acquire) == 0 {
        exigir(!limite.vencido(), || {
            format!("el anfitrión no terminó la ronda {} en 3 s", i)
        })?;
        match llamada::futex_esperar(&pagina.hecho[i], 0, plazo_ms(100), 0) {
            Ok(()) | Err(Error::ValorDistinto) | Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(error) => return Err(Falla::con_error("FutexEsperar(hecho)", error)),
        }
    }
    Ok((pagina.salida[i].load(Ordering::Acquire), pagina.cargar_estado()))
}

fn motivo(valor: u64) -> String {
    match valor {
        0 => String::from("Llamada"),
        1 => String::from("Excepcion"),
        2 => String::from("Aviso"),
        3 => String::from("Expulsado"),
        otro => format!("error {} de HuespedEntrar", otro as i64),
    }
}

fn llamada_del_huesped(e: &Escenario) -> R {
    let inicio = Instante::ahora();
    let (salida, estado) = ronda(e, 0, BASE_CODIGO_HUESPED + e.guest.inicio_llamada, false)?;
    let tardo = inicio.transcurrido();
    exigir(salida == 0, || format!("salió por {} y debía salir por Llamada", motivo(salida)))?;
    exigir(estado.registros.rax == 0x1234 + 0x5678, || {
        format!("rax = {:#x} y el huésped debía dejar 0x68ac", estado.registros.rax)
    })?;
    exigir(estado.registros.rbx == 0x5678, || format!("rbx = {:#x}", estado.registros.rbx))?;
    let siguiente = BASE_CODIGO_HUESPED + e.guest.fin_llamada;
    exigir(estado.registros.rip == siguiente, || {
        format!(
            "rip = {:#x} y debía apuntar a la instrucción siguiente a syscall ({:#x})",
            estado.registros.rip, siguiente
        )
    })?;
    Ok(dice(
        "el huésped suma 0x1234 + 0x5678 y hace syscall",
        format!(
            "salida Llamada con rax = {:#x}, rip tras la syscall, ida y vuelta {}",
            estado.registros.rax, tardo
        ),
    ))
}

fn excepcion_ud(e: &Escenario) -> R {
    let (salida, estado) = ronda(e, 1, BASE_CODIGO_HUESPED + e.guest.inicio_ud2, false)?;
    exigir(salida == 1, || format!("salió por {} y debía salir por Excepcion", motivo(salida)))?;
    exigir(estado.vector == 6, || format!("vector {} y debía ser 6 (#UD)", estado.vector))?;
    exigir(estado.registros.rip == BASE_CODIGO_HUESPED + e.guest.inicio_ud2, || {
        format!("rip = {:#x}", estado.registros.rip)
    })?;
    Ok(dice(
        "el huésped ejecuta `ud2`",
        format!("salida Excepcion, vector {} (#UD) en el rip de la instrucción", estado.vector),
    ))
}

fn fallo_de_pagina(e: &Escenario) -> R {
    let (salida, estado) = ronda(e, 2, BASE_CODIGO_HUESPED + e.guest.inicio_acceso, false)?;
    exigir(salida == 1, || format!("salió por {} y debía salir por Excepcion", motivo(salida)))?;
    exigir(estado.vector == 14, || format!("vector {} y debía ser 14 (#PF)", estado.vector))?;
    exigir(estado.direccion_fallo == 0, || {
        format!("el fallo fue en {:#x} y debía ser en 0", estado.direccion_fallo)
    })?;
    exigir(estado.motivo_fallo == motivo_fallo::NO_MAPEADO, || {
        format!("motivo del fallo {} y debía ser NO_MAPEADO", estado.motivo_fallo)
    })?;
    Ok(dice(
        "el huésped lee la dirección 0, que no existe en su zona",
        format!(
            "salida Excepcion, vector 14, dirección {:#x}, motivo NO_MAPEADO, código de error {:#x}",
            estado.direccion_fallo, estado.codigo_error
        ),
    ))
}

fn expulsion(e: &Escenario) -> R {
    let inicio = Instante::ahora();
    let (salida, estado) = ronda(e, 3, BASE_CODIGO_HUESPED + e.guest.inicio_bucle, true)?;
    let tardo = inicio.transcurrido();
    exigir(salida == 3, || format!("salió por {} y debía salir por Expulsado", motivo(salida)))?;
    let rip = estado.registros.rip;
    exigir(
        rip >= BASE_CODIGO_HUESPED + e.guest.inicio_bucle && rip <= BASE_CODIGO_HUESPED + e.guest.inicio_bucle + 2,
        || format!("expulsado con rip = {:#x}, fuera del bucle del huésped", rip),
    )?;
    Ok(dice(
        "el huésped gira en `jmp $` y otro hilo lo expulsa a los 60 ms",
        format!("salida Expulsado con rip {:#x} dentro del bucle, ronda completa en {}", rip, tardo),
    ))
}

fn fin(e: &Escenario) -> R {
    let codigo = e.hijo.esperar_fin(3000)?;
    exigir(codigo == 0, || format!("el anfitrión salió con {} y debía salir con 0", codigo))?;
    let info = e.hijo.hilo.info_hilo().en("HiloInfo")?;
    exigir(info.tiempo_huesped_ns > 0, || {
        "el hilo anfitrión no registra tiempo en modo huésped".into()
    })?;
    Ok(dice(
        "el anfitrión terminó sus 4 rondas",
        format!(
            "salió con 0; tiempo en modo huésped {} µs, en usuario {} µs, en el núcleo {} µs",
            info.tiempo_huesped_ns / 1000,
            info.tiempo_usuario_ns / 1000,
            info.tiempo_nucleo_ns / 1000
        ),
    ))
}
