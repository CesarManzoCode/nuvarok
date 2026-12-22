//! Guarda el informe completo de la corrida en la memoria USB de la que
//! arrancó Nuvarok, para leerlo después desde otra máquina (D-035: cuando algo
//! falla, el sistema lo muestra completo; la pantalla solo guarda lo último).
//!
//! # Dónde y cómo
//! - Escribe `\NUVAROK\INFORME.TXT` en la partición de sistema EFI de la USB,
//!   reemplazando el de la corrida anterior, con `fat` sobre
//!   `usb::BloquesUsb` (los bloques de esa partición por el servicio `usb`).
//! - Para saber cuál es la USB desde la que corre, mira
//!   cada aparato de almacenamiento masivo que el servicio USB dejó listo,
//!   lee su tabla GPT y monta en solo lectura cada partición de sistema EFI;
//!   la USB de arranque es aquella cuyo `\NUVAROK\PROGRAMAS` tiene todos los
//!   archivos del paquete de arranque que `inicio` recibió, con el mismo
//!   tamaño y, los ejecutables (`.elf`, `.so`), byte por byte iguales. Si
//!   ninguna coincide, o coinciden dos, no escribe nada y lo dice.
//! - Después de escribir, vuelve a leer el archivo y lo compara.
//! - Todo fallo se devuelve con su causa completa para el resumen.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::bloques::AparatoBloques;
use disco::{estado_gpt, gpt};
use fat::{Fat, Fecha};
use nv::Inicio;
use nv::tiempo::FechaHora;
use usb::{BloquesUsb, InfoAlmacen};

use crate::informe::Informe;
use crate::pruebas::usb::Prueba;

/// Dónde queda el informe, tal como se ve desde Linux.
pub const RUTA_VISIBLE: &str = "\\NUVAROK\\INFORME.TXT";
const RUTA: &str = "/NUVAROK/INFORME.TXT";
const DIRECTORIO_PROGRAMAS: &str = "/NUVAROK/PROGRAMAS";
/// GUID de tipo de la partición de sistema EFI.
const TIPO_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";

fn reloj() -> Fecha {
    let f = FechaHora::ahora();
    Fecha {
        anio: f.anio.clamp(1980, 2107) as u16,
        mes: f.mes,
        dia: f.dia,
        hora: f.hora,
        minuto: f.minuto,
        segundo: f.segundo,
    }
}

fn nombre_de(a: &InfoAlmacen) -> String {
    format!("«{} {}» (id {:#x}, USB {:04x}:{:04x})", a.vendedor(), a.modelo(), a.id, a.fabricante, a.producto)
}

fn detalle(e: &BloquesUsb<'_>) -> String {
    match e.ultimo_error() {
        Some(u) => format!(" [{}]", u),
        None => String::new(),
    }
}

/// Guarda el informe. `Ok` dice dónde y cuánto; `Err`, el motivo completo.
pub fn guardar(informe: &Informe, inicio: &Inicio, usb: Option<&Prueba>) -> Result<String, String> {
    let usb = usb.ok_or_else(|| {
        String::from("el servicio USB no quedó corriendo, así que no hay por dónde escribir en la memoria USB de arranque")
    })?;
    let cliente = usb.cliente();
    let almacenes = cliente
        .almacenes()
        .map_err(|e| format!("no se pudo pedir al servicio USB la lista de aparatos de almacenamiento: {}", e))?;
    if almacenes.is_empty() {
        return Err(String::from(
            "el servicio USB no tiene ningún aparato de almacenamiento masivo (la memoria USB de arranque no quedó atendida por la clase `masa`)",
        ));
    }
    let mut encontrados: Vec<(&InfoAlmacen, u64, u64)> = Vec::new();
    let mut motivos: Vec<String> = Vec::new();
    for a in &almacenes {
        if !a.listo() {
            motivos.push(format!("{}: no quedó listo: {}", nombre_de(a), a.error()));
            continue;
        }
        match examinar(cliente, a, inicio) {
            Ok(Some((desde, cantidad))) => encontrados.push((a, desde, cantidad)),
            Ok(None) => motivos.push(format!("{}: no es la USB de arranque (ninguna partición EFI tiene el paquete de arranque que se cargó)", nombre_de(a))),
            Err(texto) => motivos.push(format!("{}: {}", nombre_de(a), texto)),
        }
    }
    let (a, desde, cantidad) = match encontrados.len() {
        1 => encontrados[0],
        0 => {
            return Err(format!(
                "no se encontró la USB de la que arrancó Nuvarok entre {} aparatos de almacenamiento; no se escribió nada. {}",
                almacenes.len(),
                motivos.join(" | ")
            ));
        }
        n => {
            let nombres: Vec<String> = encontrados.iter().map(|(a, _, _)| nombre_de(a)).collect();
            return Err(format!(
                "{} USB tienen el mismo paquete de arranque ({}); no se sabe en cuál se corre y no se escribió nada",
                n,
                nombres.join(", ")
            ));
        }
    };

    // El informe, con el registro del servicio USB (donde queda lo de las
    // órdenes de almacenamiento) antes del resumen.
    let mut adicional = String::from("\n== registro del servicio USB ==\n");
    match cliente.registro(0) {
        Ok((lineas, _)) => {
            for l in lineas {
                adicional.push_str(&l);
                adicional.push('\n');
            }
        }
        Err(e) => adicional.push_str(&format!("no se pudo leer el registro del servicio USB: {} ({:?})\n", e.nombre(), e)),
    }
    let f = FechaHora::ahora();
    let mut contenido = format!(
        "Nuvarok · informe de la corrida de inicio · {:04}-{:02}-{:02} {:02}:{:02}:{:02} (hora del equipo)\n",
        f.anio, f.mes, f.dia, f.hora, f.minuto, f.segundo
    );
    contenido.push_str(&informe.contenido_guardable(&adicional));
    let bytes = contenido.as_bytes();

    let aparato = BloquesUsb::nuevo(cliente, a.id, a.tamano_bloque, desde, cantidad, false);
    let mut volumen = Fat::montar(aparato).map_err(|e| format!("montar la partición EFI de {} para escribir: {}", nombre_de(a), e))?;
    volumen.poner_reloj(reloj);
    let r = volumen.escribir_todo(RUTA, bytes);
    if let Err(e) = r {
        return Err(format!("escribir {} en {}: {}{}", RUTA_VISIBLE, nombre_de(a), e, detalle(volumen.aparato())));
    }
    if let Err(e) = volumen.sincronizar() {
        return Err(format!("llevar {} al medio de {}: {}{}", RUTA_VISIBLE, nombre_de(a), e, detalle(volumen.aparato())));
    }
    match volumen.leer_todo(RUTA) {
        Ok(leido) if leido == bytes => {}
        Ok(leido) => {
            return Err(format!(
                "se escribió {} en {} pero al leerlo de vuelta tiene {} bytes y se escribieron {}: no coincide",
                RUTA_VISIBLE,
                nombre_de(a),
                leido.len(),
                bytes.len()
            ));
        }
        Err(e) => return Err(format!("releer {} de {}: {}{}", RUTA_VISIBLE, nombre_de(a), e, detalle(volumen.aparato()))),
    }
    volumen
        .desmontar()
        .map_err(|e| format!("desmontar la partición EFI de {}: {}", nombre_de(a), e))?;
    Ok(format!("{} en la USB {}: {} bytes, escritos y releídos", RUTA_VISIBLE, nombre_de(a), bytes.len()))
}

/// Mira un aparato (solo lee): `Some((primer bloque, bloques))` de su
/// partición EFI si es la USB de arranque, `None` si no lo es.
fn examinar(cliente: &usb::Cliente, a: &InfoAlmacen, inicio: &Inicio) -> Result<Option<(u64, u64)>, String> {
    let tam = a.tamano_bloque;
    let mut entero = BloquesUsb::nuevo(cliente, a.id, tam, 0, a.bloques, true);
    let tabla = gpt::leer_tabla(tam, a.bloques, &mut |lba, n| {
        let mut v = vec![0u8; n as usize * tam as usize];
        let r = entero.leer(lba, &mut v);
        match r {
            Ok(()) => Ok(v),
            Err(e) => Err(format!("leer {} sectores desde el {}: {:?}{}", n, lba, e, detalle(&entero))),
        }
    })?;
    if tabla.info.estado != estado_gpt::VALIDA && tabla.info.estado != estado_gpt::SOLO_RESPALDO {
        return Ok(None);
    }
    let mut coincidencias: Vec<(u64, u64)> = Vec::new();
    for p in tabla.particiones.iter().filter(|p| gpt::guid_a_texto(&p.tipo) == TIPO_ESP) {
        let b = BloquesUsb::nuevo(cliente, a.id, tam, p.primer_lba, p.sectores(), true);
        let mut f = match Fat::montar(b) {
            Ok(f) => f,
            Err(_) => continue,
        };
        match verificar(&mut f, inicio) {
            Ok(true) => coincidencias.push((p.primer_lba, p.sectores())),
            Ok(false) => {}
            Err(e) => return Err(format!("comparar el paquete de arranque con la partición {}: {}{}", p.indice, e, detalle(f.aparato()))),
        }
    }
    match coincidencias.len() {
        0 => Ok(None),
        1 => Ok(Some(coincidencias[0])),
        n => Err(format!("{} particiones EFI del mismo aparato tienen el paquete de arranque; no se sabe cuál es", n)),
    }
}

/// `true` si el volumen tiene en `\NUVAROK\PROGRAMAS` todos los archivos del
/// paquete de arranque con el mismo tamaño y, los ejecutables, iguales.
fn verificar(f: &mut Fat<BloquesUsb<'_>>, inicio: &Inicio) -> Result<bool, String> {
    let lista = match f.listar(DIRECTORIO_PROGRAMAS) {
        Ok(l) => l,
        Err(_) => return Ok(false),
    };
    let mut vistos = 0usize;
    for (nombre, memoria) in inicio.programas() {
        let Some(e) = lista
            .iter()
            .find(|e| !e.es_directorio() && (e.nombre.eq_ignore_ascii_case(nombre) || e.nombre_corto.eq_ignore_ascii_case(nombre)))
        else {
            return Ok(false);
        };
        let tamano = memoria.tamano().map_err(|e| format!("tamaño en memoria de {}: {} ({:?})", nombre, e.nombre(), e))?;
        if u64::from(e.tamano) != tamano {
            return Ok(false);
        }
        let minuscula = nombre.to_ascii_lowercase();
        if minuscula.ends_with(".elf") || minuscula.ends_with(".so") {
            let en_memoria = {
                let mut v = vec![0u8; tamano as usize];
                memoria.leer(0, &mut v).map_err(|e| format!("leer {} de la memoria: {} ({:?})", nombre, e.nombre(), e))?;
                v
            };
            let ruta = format!("{}/{}", DIRECTORIO_PROGRAMAS, e.nombre);
            let en_usb = f.leer_todo(&ruta).map_err(|e| format!("leer {}: {}", ruta, e))?;
            if en_usb != en_memoria {
                return Ok(false);
            }
        }
        vistos += 1;
    }
    Ok(vistos > 0)
}
