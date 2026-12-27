//! Lo que se cuenta de cada unidad: una tarjeta SD, o cada parte de una eMMC.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{
    Aviso, InfoUnidad, Limites, LimitesDescarte, Lugar, TipoUnidad, Transporte, estado, sabe,
};

use crate::anfitrion::Capacidades;
use crate::mmc::{self, Particion};
use crate::registros::{entero, ext};
use crate::sd;
use crate::tarjeta::{Familia, Tarjeta};

/// Sectores por rango de un descarte, para que ningún CMD38 sea eterno.
pub const SECTORES_POR_BORRADO: u64 = 1 << 21;
/// Bytes por orden cuando no hay DMA y se copia por memoria propia.
const SECTORES_SIN_DMA: u32 = 128;

/// Tipo SCSI de una unidad lógica bien conocida, como la RPMB de UFS.
pub const TIPO_RPMB: u8 = 0x1E;

/// Cómo se borra en esta tarjeta.
#[derive(Clone, Copy)]
pub struct Borrado {
    pub argumento: u32,
    /// Solo borra grupos enteros.
    pub por_grupos: bool,
    /// Lo borrado se lee en ceros.
    pub en_ceros: bool,
    /// Argumento que garantiza ceros sector a sector, si hay.
    pub ceros: Option<u32>,
}

pub fn borrado(t: &Tarjeta) -> Borrado {
    match t.familia {
        Familia::Sd => {
            let argumento = u32::from(sd::descarta(t));
            let ceros = sd::borra_en_ceros(t).then_some(0);
            Borrado { argumento, por_grupos: !t.por_sector, en_ceros: argumento == 0 && ceros.is_some(), ceros }
        }
        Familia::Mmc => {
            let argumento = mmc::argumento_descarte(t).unwrap_or(mmc::BORRAR);
            let ceros = mmc::recorta_a_ceros(t).then_some(mmc::RECORTAR);
            Borrado {
                argumento,
                por_grupos: argumento == mmc::BORRAR,
                en_ceros: argumento == mmc::RECORTAR && ceros.is_some(),
                ceros,
            }
        }
    }
}

/// La tarjeta sabe borrar (clase 5).
pub fn borra(t: &Tarjeta) -> bool {
    let clases = crate::registros::campo(&t.csd_crudo, 84, 12);
    clases & (1 << 5) != 0
}

pub struct Contexto<'a> {
    pub ranura: u32,
    pub cap: &'a Capacidades,
    pub aviso: Aviso,
    /// La ranura informa el seguro de escritura.
    pub seguro: bool,
    /// Las particiones de arranque admiten escritura.
    pub arranque_abierto: bool,
}

fn version_de_firmware(t: &Tarjeta) -> String {
    match (&t.ext_csd, t.familia) {
        (Some(e), Familia::Mmc) if e[ext::REV] >= 7 => {
            let f = entero(e, ext::FIRMWARE_VERSION, 8);
            format!("{:016x}", f)
        }
        _ => format!("{}.{}", t.cid.revision >> 4, t.cid.revision & 0xF),
    }
}

pub fn informacion(t: &Tarjeta, parte: Particion, sectores: u64, c: &Contexto<'_>) -> InfoUnidad {
    let cap = c.cap;
    let mut info = InfoUnidad {
        transporte: match t.familia {
            Familia::Sd => Transporte::Sd,
            Familia::Mmc => Transporte::Mmc,
        },
        lugar: Lugar { puerto: c.ranura, objetivo: 0, unidad: u64::from(parte.acceso()) },
        fabricante: format!("{} {:#04x}", if t.familia == Familia::Sd { "SD" } else { "MMC" }, t.cid.fabricante),
        modelo: match parte {
            Particion::Usuario => t.cid.producto.clone(),
            _ => format!("{} ({})", t.cid.producto, parte.nombre()),
        },
        serie: format!("{:08x}", t.cid.serie),
        firmware: version_de_firmware(t),
        sectores,
        tamano_sector: 512,
        tamano_fisico: 512,
        aviso: c.aviso,
        rotacion: 1,
        ..Default::default()
    };
    for palabra in t.cid_crudo {
        info.identificador.extend_from_slice(&palabra.to_be_bytes());
    }
    if parte != Particion::Usuario {
        info.identificador.push(parte.acceso());
    }
    if let Some(e) = &t.ext_csd {
        info.identificacion = e.to_vec();
    } else {
        for palabra in t.cid_crudo.iter().chain(&t.csd_crudo) {
            info.identificacion.extend_from_slice(&palabra.to_be_bytes());
        }
    }

    let cola = if parte == Particion::Usuario && cap.cola { t.cola.min(32) } else { 0 };
    info.cola = cola;
    info.limites = if cap.tramos > 0 {
        let por_tramos = u64::from(cap.tramos).saturating_mul(u64::from(cap.bytes_tramo)) / 512;
        let sectores = u32::try_from(por_tramos).unwrap_or(u32::MAX).min(cap.bloques);
        // Con cola, cada tarea cuenta sus sectores en 16 bits.
        Limites {
            sectores: if cola > 0 { sectores.min(0xFFFF) } else { sectores },
            tramos: cap.tramos,
            bytes_tramo: cap.bytes_tramo,
            alineacion: cap.alineacion,
            frontera: cap.frontera,
            sin_huecos: 0,
            profundidad: cola.max(1),
        }
    } else {
        Limites { sectores: cap.bloques.min(SECTORES_SIN_DMA), profundidad: 1, ..Limites::default() }
    };

    let mut s = 0;
    let mut e = 0;
    if cap.extraible {
        s |= sabe::REMOVIBLE | sabe::EXPULSAR | sabe::ENCHUFABLE;
    }
    if t.bloqueada {
        e |= estado::BLOQUEADA;
    }
    if t.solo_lectura || c.seguro {
        e |= estado::SOLO_LECTURA;
    }
    if parte == Particion::Rpmb {
        info.tipo = TipoUnidad::Otra(TIPO_RPMB);
        s |= sabe::CRUDA_SCSI;
        info.sabe = s;
        info.estado = e;
        info.notas.push("RPMB: solo tramas autenticadas, con SECURITY PROTOCOL (protocolo 0xEC)".into());
        return info;
    }
    if matches!(parte, Particion::Arranque1 | Particion::Arranque2) {
        if mmc::arranque_protegido(t) {
            e |= estado::SOLO_LECTURA;
            info.notas.push("protegida contra escritura en la propia eMMC".into());
        } else if !c.arranque_abierto {
            e |= estado::SOLO_LECTURA;
            info.notas.push("de solo lectura hasta que se permita escribirla (orden de medio «permitir»)".into());
            s |= sabe::EXPULSAR;
        }
    }
    if t.cache {
        s |= sabe::VACIAR;
        e |= estado::CACHE_ESCRITURA;
    }
    // Sin caché, lo escrito ya está en el medio; con cola, se fuerza por tarea.
    if !t.cache || cola > 0 {
        s |= sabe::FUA;
    }
    if borra(t) {
        let b = borrado(t);
        s |= sabe::DESCARTAR;
        if b.en_ceros {
            s |= sabe::DESCARTE_EN_CEROS;
        }
        let ceros = if b.ceros.is_some() { u32::try_from(SECTORES_POR_BORRADO).unwrap_or(0) } else { 0 };
        if ceros > 0 {
            s |= sabe::CEROS;
        }
        let grano = if b.por_grupos { t.borrado } else { 1 };
        info.descarte = LimitesDescarte {
            rangos: 64,
            sectores: u32::try_from(SECTORES_POR_BORRADO).unwrap_or(0),
            granularidad: grano,
            alineacion: 0,
            ceros,
        };
    }
    if cola > 0 {
        s |= sabe::COLA;
    }
    if t.familia == Familia::Mmc && parte == Particion::Usuario {
        s |= sabe::CRUDA_SCSI;
        if t.ext_csd.as_ref().is_some_and(|x| x[ext::REV] >= 7) {
            s |= sabe::SALUD;
        }
        if t.ext_csd.as_ref().is_some_and(|x| x[ext::PRE_EOL_INFO] >= 2) {
            e |= estado::DEGRADADA;
        }
    }
    info.optimo = t.borrado;
    let doble = if t.modo.doble() { 2 } else { 1 };
    info.velocidad = u32::try_from(u64::from(t.reloj) * u64::from(t.ancho.lineas()) * doble / 1_000_000).unwrap_or(0);
    info.sabe = s;
    info.estado = e;
    info.notas.extend(notas(t));
    info
}

/// La tarjeta en líneas.
pub fn notas(t: &Tarjeta) -> Vec<String> {
    let mut v = Vec::new();
    v.push(format!("bus: {}", t.describir_bus()));
    v.push(format!("fabricada {:02}/{}, OEM {:#06x}", t.cid.mes, t.cid.anio, t.cid.oem));
    if let Some(scr) = t.scr {
        let tipo = if t.sduc {
            "SDUC"
        } else if t.sectores > 0x0400_0000 {
            "SDXC"
        } else if t.por_sector {
            "SDHC"
        } else {
            "SDSC"
        };
        v.push(format!("{} de la norma {}", tipo, scr.version_texto()));
    }
    if let Some(s) = t.estado_sd {
        v.push(format!("clase de velocidad {}, clase UHS {}", s.clase_velocidad, s.clase_uhs));
    }
    if let Some(e) = &t.ext_csd {
        v.push(format!("eMMC, EXT_CSD revisión {}, tipo {:#04x}", e[ext::REV], e[ext::CARD_TYPE]));
    }
    v.extend(t.notas.iter().cloned());
    v
}
