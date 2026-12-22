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
//!   tamaño (en páginas enteras, que es como los entrega el núcleo) y, los
//!   ejecutables (`.elf`, `.so`), byte por byte iguales. Si ninguna coincide,
//!   o coinciden dos, no escribe nada y dice qué no coincidió.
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

/// El tamaño de página con que el núcleo redondea las memorias que entrega.
const PAGINA: u64 = 4096;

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

pub fn detalle(e: &BloquesUsb<'_>) -> String {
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
            Ok((desde, cantidad)) => encontrados.push((a, desde, cantidad)),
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

/// Mira un aparato (solo lee): el primer bloque y los bloques de su partición
/// EFI si es la USB de arranque; si no lo es, por qué.
pub fn examinar(cliente: &usb::Cliente, a: &InfoAlmacen, inicio: &Inicio) -> Result<(u64, u64), String> {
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
        return Err(format!("no tiene una tabla GPT válida (estado {}, {} bloques de {} bytes)", tabla.info.estado, a.bloques, tam));
    }
    let mut coincidencias: Vec<(u64, u64)> = Vec::new();
    let mut motivos: Vec<String> = Vec::new();
    for p in tabla.particiones.iter().filter(|p| gpt::guid_a_texto(&p.tipo) == TIPO_ESP) {
        let b = BloquesUsb::nuevo(cliente, a.id, tam, p.primer_lba, p.sectores(), true);
        let mut f = match Fat::montar(b) {
            Ok(f) => f,
            Err(e) => {
                motivos.push(format!("la partición EFI {} no se pudo montar: {}", p.indice, e));
                continue;
            }
        };
        match verificar(&mut f, inicio) {
            Ok(()) => coincidencias.push((p.primer_lba, p.sectores())),
            Err(e) => motivos.push(format!("la partición EFI {} no tiene el paquete de arranque que se cargó: {}{}", p.indice, e, detalle(f.aparato()))),
        }
    }
    match coincidencias.len() {
        1 => Ok(coincidencias[0]),
        0 if motivos.is_empty() => Err(format!("ninguna de sus {} particiones es de sistema EFI", tabla.particiones.len())),
        0 => Err(motivos.join("; ")),
        n => Err(format!("{} particiones EFI del mismo aparato tienen el paquete de arranque; no se sabe cuál es", n)),
    }
}

/// `Ok` si el volumen tiene en `\NUVAROK\PROGRAMAS` todos los archivos del
/// paquete de arranque con el mismo tamaño y, los ejecutables, iguales; si no,
/// qué no coincide.
///
/// El núcleo entrega cada archivo en una memoria de páginas enteras, con ceros
/// después del último byte: el tamaño del archivo se compara redondeado hacia
/// arriba a páginas, y lo que sobra tiene que ser cero.
fn verificar(f: &mut Fat<BloquesUsb<'_>>, inicio: &Inicio) -> Result<(), String> {
    let lista = f.listar(DIRECTORIO_PROGRAMAS).map_err(|e| format!("leer {}: {}", DIRECTORIO_PROGRAMAS, e))?;
    let mut vistos = 0usize;
    for (nombre, memoria) in inicio.programas() {
        let e = lista
            .iter()
            .find(|e| !e.es_directorio() && (e.nombre.eq_ignore_ascii_case(nombre) || e.nombre_corto.eq_ignore_ascii_case(nombre)))
            .ok_or_else(|| format!("falta {}", nombre))?;
        let tamano = memoria.tamano().map_err(|e| format!("tamaño en memoria de {}: {} ({:?})", nombre, e.nombre(), e))?;
        if u64::from(e.tamano).next_multiple_of(PAGINA) != tamano {
            return Err(format!("{} mide {} bytes en la USB y su memoria es de {}", nombre, e.tamano, tamano));
        }
        let minuscula = nombre.to_ascii_lowercase();
        if minuscula.ends_with(".elf") || minuscula.ends_with(".so") {
            let mut en_memoria = vec![0u8; tamano as usize];
            memoria.leer(0, &mut en_memoria).map_err(|e| format!("leer {} de la memoria: {} ({:?})", nombre, e.nombre(), e))?;
            let ruta = format!("{}/{}", DIRECTORIO_PROGRAMAS, e.nombre);
            let mut en_usb = f.leer_todo(&ruta).map_err(|e| format!("leer {}: {}", ruta, e))?;
            en_usb.resize(tamano as usize, 0);
            if let Some(k) = en_usb.iter().zip(&en_memoria).position(|(a, b)| a != b) {
                return Err(format!("{} es distinto desde el byte {}", nombre, k));
            }
        }
        vistos += 1;
    }
    if vistos == 0 { Err(String::from("`inicio` no recibió ningún archivo en el paquete de arranque")) } else { Ok(()) }
}
