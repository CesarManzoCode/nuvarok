//! Las letras que trae Nuvarok: vienen juntas en `\NUVAROK\LETRAS.PAQ`, en la
//! partición de arranque, y un hilo aparte las deja en `/sistema/letras`, donde las
//! lee cualquiera. No se cargan con el arranque ni se copian de nuevo las que ya
//! están.
//!
//! El paquete: `NVLETRAS`, cuántos archivos (u32), de cada uno el largo de su nombre
//! (u16), el nombre y lo que mide (u64), y detrás los contenidos en el mismo orden.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use archivos::discos::{Discos, Origen};
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;
use fat::Fat;
use nv::Canal;

use crate::base::Base;

/// GUID de tipo de la partición de sistema EFI.
const TIPO_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const PAQUETE: &str = "/NUVAROK/LETRAS.PAQ";
const CARPETA: &str = "/sistema/letras";
const MAGIA: &[u8; 8] = b"NVLETRAS";
const MAX_LETRAS: u32 = 64;
const MAX_UNA: u64 = 64 << 20;
const TROZO: usize = 1 << 18;

static EN_MARCHA: AtomicBool = AtomicBool::new(false);

/// Lanza el hilo que las pone, si no hay ya uno.
pub fn poner(base: &Base, archivos: &archivos::Cliente) -> Result<(), String> {
    if base.usb.is_none() && base.disco.is_none() {
        return Ok(());
    }
    if EN_MARCHA.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let hecho = lanzar(base, archivos);
    if hecho.is_err() {
        EN_MARCHA.store(false, Ordering::Release);
    }
    hecho
}

fn lanzar(base: &Base, archivos: &archivos::Cliente) -> Result<(), String> {
    let otra = |que: &str, e: nv::Error| format!("otra conexión con {}: {} ({:?})", que, e.nombre(), e);
    let discos = Discos {
        usb: base.usb.as_ref().map(|c| c.conectar()).transpose().map_err(|e| otra("usb", e))?,
        internos: base.disco.as_ref().map(|c| c.conectar(false)).transpose().map_err(|e| otra("disco", e))?,
        armados: None,
    };
    let canal = crate::levantar::conexion_archivos(archivos)?;
    let arranque = base.arranque;
    nv::hilo::lanzar("letras", move || {
        if let Err(t) = atender(&discos, arranque, canal) {
            nv::println!("sistema: sin las letras de la partición de arranque: {}", t);
        }
        EN_MARCHA.store(false, Ordering::Release);
        0i64
    })
    .map(|_| ())
    .map_err(|e| format!("crear el hilo de las letras: {}", e.nombre()))
}

/// Busca el paquete, primero en el disco del que se arrancó.
fn atender(discos: &Discos, arranque: Option<Origen>, canal: Canal) -> Result<(), String> {
    let archivos = archivos::Cliente::nuevo(canal);
    let mut lista = discos.listar();
    lista.discos.sort_by_key(|d| arranque != Some(d.origen));
    for d in &lista.discos {
        let tamano = d.tamano_bloque;
        let mut entero = discos.bloques(d, 0, d.bloques, true);
        // Un disco que no se deja leer no tiene por qué ser el de las letras.
        let Ok(tabla) = disco::gpt::leer_tabla(tamano, d.bloques, &mut |lba, n| {
            let mut v = vec![0u8; n as usize * tamano as usize];
            entero.leer(lba, &mut v).map(|()| v)
        }) else {
            continue;
        };
        for p in tabla.particiones.iter().filter(|p| disco::gpt::guid_a_texto(&p.tipo).eq_ignore_ascii_case(TIPO_ESP)) {
            let Ok(mut f) = Fat::montar(discos.bloques(d, p.primer_lba, p.sectores(), true)) else { continue };
            if f.info(PAQUETE).is_ok() {
                return repartir(&mut f, &archivos);
            }
        }
    }
    // Una imagen construida en una máquina sin letras no lo trae.
    Ok(())
}

fn exacto<A: AparatoBloques>(f: &mut Fat<A>, desde: u64, destino: &mut [u8]) -> Result<(), String> {
    let mut hecho = 0;
    while hecho < destino.len() {
        let n = f.leer(PAQUETE, desde + hecho as u64, &mut destino[hecho..]).map_err(|e| format!("leer {}: {}", PAQUETE, e))?;
        if n == 0 {
            return Err(format!("{} está cortado", PAQUETE));
        }
        hecho += n;
    }
    Ok(())
}

fn repartir<A: AparatoBloques>(f: &mut Fat<A>, archivos: &archivos::Cliente) -> Result<(), String> {
    let malo = || format!("{} no es un paquete de letras", PAQUETE);
    let mut cabeza = [0u8; 12];
    exacto(f, 0, &mut cabeza)?;
    let cuantas = u32::from_le_bytes([cabeza[8], cabeza[9], cabeza[10], cabeza[11]]);
    if &cabeza[..8] != MAGIA || cuantas > MAX_LETRAS {
        return Err(malo());
    }
    let mut lugar = 12u64;
    let mut entradas: Vec<(String, u64)> = Vec::new();
    for _ in 0..cuantas {
        let mut largo = [0u8; 2];
        exacto(f, lugar, &mut largo)?;
        let largo = usize::from(u16::from_le_bytes(largo));
        if largo == 0 || largo > 128 {
            return Err(malo());
        }
        let mut resto = vec![0u8; largo + 8];
        exacto(f, lugar + 2, &mut resto)?;
        lugar += 2 + resto.len() as u64;
        let nombre = core::str::from_utf8(&resto[..largo]).map_err(|_| malo())?;
        let mut mide = [0u8; 8];
        mide.copy_from_slice(&resto[largo..]);
        let mide = u64::from_le_bytes(mide);
        if nombre.starts_with('.') || nombre.contains('/') || mide > MAX_UNA {
            return Err(malo());
        }
        entradas.push((String::from(nombre), mide));
    }
    match archivos.crear_directorio(CARPETA, 0o755) {
        Err(e) if e.archivos() != Some(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", CARPETA, e)),
        _ => {}
    }
    let mut trozo = vec![0u8; TROZO];
    for (nombre, mide) in entradas {
        let desde = lugar;
        lugar += mide;
        let ruta = format!("{}/{}", CARPETA, nombre);
        if archivos.atributos(&ruta).is_ok_and(|a| a.tamano == mide) {
            continue;
        }
        // Con otro nombre hasta estar entera, así nadie lee una a medias.
        let parcial = format!("{}.parcial", ruta);
        let fallo = |e: &dyn core::fmt::Display| format!("escribir {}: {}", parcial, e);
        {
            let destino = archivos.crear(&parcial, 0o644).map_err(|e| fallo(&e))?;
            let mut hecho = 0;
            while hecho < mide {
                let n = (mide - hecho).min(TROZO as u64) as usize;
                exacto(f, desde + hecho, &mut trozo[..n])?;
                if destino.escribir(&trozo[..n]).map_err(|e| fallo(&e))? != n {
                    return Err(fallo(&"no cupo entera"));
                }
                hecho += n as u64;
            }
        }
        archivos.renombrar(&parcial, &ruta).map_err(|e| fallo(&e))?;
    }
    Ok(())
}
