//! Las órdenes de administración de MPI 2.x: páginas de configuración, los
//! destinos que hay (discos SAS y SATA, NVMe y volúmenes), los sucesos y las
//! tareas SCSI. Los expansores los recorre el firmware.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{Lugar, Transporte, estado};
use controlador::{Causa, Fallo};
use lsi::memoria::{le16, le32, le64, poner, poner16, poner32, poner64};
use lsi::{Clase, Destino, Gestion, PLAZO_GESTION_US, mpi};

use crate::chip::{CAPACIDAD_RAID, FUNCION_SUCESOS, PETICION_COMUN, PETICION_PRIORITARIA, Sas};

const FUNCION_TAREA: u8 = 0x01;
const FUNCION_CONFIG: u8 = 0x04;
const FUNCION_ENCENDER_PUERTO: u8 = 0x06;
const FUNCION_ACUSE: u8 = 0x08;
const FUNCION_UNIDAD_SAS: u8 = 0x1b;
const QUITAR_APARATO: u8 = 0x0d;

const PAGINA_VOLUMEN: u8 = 0x08;
const PAGINA_DISCO_DE_VOLUMEN: u8 = 0x0a;
const PAGINA_EXTENDIDA: u8 = 0x0f;
const EXTENDIDA_APARATO_SAS: u8 = 0x12;
const EXTENDIDA_APARATO_PCIE: u8 = 0x1d;
const LEER_CABECERA: u8 = 0x00;
const LEER_ACTUAL: u8 = 0x01;
/// Cómo se nombra la página que se pide (bits altos de la dirección).
const POR_ASA_VOLUMEN: u32 = 0x1000_0000;

const SAS_SATA: u32 = 0x0000_0080;
const SAS_DESTINO_STP: u32 = 0x0000_0200;
const SAS_DESTINO_SSP: u32 = 0x0000_0400;
const SAS_SEP: u32 = 0x0000_4000;
const SAS_TIPO: u32 = 0x0000_0007;
const SAS_APARATO_FINAL: u32 = 1;
const PCIE_TIPO: u32 = 0x0000_000f;
const PCIE_NVME: u32 = 3;

const TAREA_ABORTAR: u8 = 0x01;
const TAREA_REINICIAR_DESTINO: u8 = 0x03;
const TAREA_REINICIAR_LUN: u8 = 0x05;

/// Sucesos que piden volver a mirar los discos: aparatos SAS, topología,
/// volúmenes, discos de volumen, configuración del RAID y lo mismo en PCIe.
const SUCESOS_DE_CAMBIO: [u16; 7] = [0x0f, 0x1c, 0x1e, 0x1f, 0x20, 0x30, 0x32];
/// Los demás que interesan para el diario: descubrimiento y temperatura.
const SUCESOS_DE_AVISO: [u16; 2] = [0x16, 0x27];

/// Marca de las claves que no son una dirección del aparato.
const CLAVE_VOLUMEN: u64 = 0x5c52_0000_0000_0000;

/// Pide los sucesos; el firmware los manda como tramas de respuesta.
pub fn pedir_sucesos(s: &mut Sas) -> Result<(), Fallo> {
    let mut mascaras = [u32::MAX; 4];
    for suceso in SUCESOS_DE_CAMBIO.iter().chain(&SUCESOS_DE_AVISO) {
        // Un bit puesto tapa el suceso.
        if let Some(m) = mascaras.get_mut(usize::from(suceso / 32)) {
            *m &= !(1 << (suceso % 32));
        }
    }
    let mut p = [0u8; 0x2c];
    p[3] = FUNCION_SUCESOS;
    for (i, m) in mascaras.iter().enumerate() {
        poner32(&mut p, 0x14 + i * 4, *m);
    }
    let smid = s.smid_admin();
    let r = s.administrar(&p, smid, PETICION_COMUN, PLAZO_GESTION_US)?;
    if !r.is_empty() {
        comprobar("EVENT NOTIFICATION", &r)?;
    }
    Ok(())
}

pub fn encender_puerto(s: &mut Sas) -> Result<(), Fallo> {
    let mut p = [0u8; 12];
    p[3] = FUNCION_ENCENDER_PUERTO;
    let smid = s.smid_admin();
    // Incluye el descubrimiento de los discos.
    let r = s.administrar(&p, smid, PETICION_COMUN, 300_000_000).map_err(|f| f.en("PORT ENABLE"))?;
    if !r.is_empty() {
        comprobar("PORT ENABLE", &r)?;
    }
    Ok(())
}

fn comprobar(que: &str, r: &[u8]) -> Result<(), Fallo> {
    let ioc = le16(r, 0x0e) & 0x7fff;
    if ioc != mpi::IOC_BIEN {
        return Err(Fallo::protocolo(format!("{}: IOCStatus {:#06x}, LogInfo {:#010x}", que, ioc, le32(r, 0x10))));
    }
    Ok(())
}

pub fn suceso(s: &mut Sas, t: &[u8]) {
    let codigo = le16(t, 0x14);
    if SUCESOS_DE_CAMBIO.contains(&codigo) {
        s.cambio = true;
    }
    if SUCESOS_DE_CAMBIO.contains(&codigo) || SUCESOS_DE_AVISO.contains(&codigo) {
        s.diario.anotar(format!("suceso {:#04x}: {:#010x} {:#010x}", codigo, le32(t, 0x1c), le32(t, 0x20)));
    }
    if t.get(6).is_some_and(|&a| a != 0) && s.acuses.len() < 64 {
        s.acuses.push((codigo, le32(t, 0x18)));
    }
}

pub fn acuse(suceso: u16, contexto: u32) -> [u8; 0x14] {
    let mut p = [0u8; 0x14];
    p[3] = FUNCION_ACUSE;
    poner16(&mut p, 0x0e, suceso);
    poner32(&mut p, 0x10, contexto);
    p
}

/// Una página de configuración; `None` si la controladora no la tiene.
fn pagina(s: &mut Sas, tipo: u8, extendida: u8, numero: u8, direccion: u32) -> Result<Option<Vec<u8>>, Fallo> {
    let mut p = [0u8; 0x28];
    p[0] = LEER_CABECERA;
    p[3] = FUNCION_CONFIG;
    p[0x06] = extendida;
    p[0x16] = numero;
    p[0x17] = tipo;
    poner32(&mut p, 0x18, direccion);
    // Elemento simple vacío que cierra la lista.
    poner32(&mut p, 0x1c, 0xd300_0000);
    let smid = s.smid_admin();
    let r = s.administrar(&p, smid, PETICION_COMUN, PLAZO_GESTION_US)?;
    if r.len() < 0x18 || le16(&r, 0x0e) & 0x7fff != mpi::IOC_BIEN {
        return Ok(None);
    }
    let cabecera = le32(&r, 0x14).to_le_bytes();
    let largo_extendida = le16(&r, 0x04);
    let bytes = 4 * if tipo == PAGINA_EXTENDIDA { usize::from(largo_extendida) } else { usize::from(cabecera[1]) };
    if bytes == 0 || bytes > s.pagina.largo() {
        return Err(Fallo::protocolo(format!("la página {}/{} dice medir {} bytes", tipo, numero, bytes)));
    }
    p[0] = LEER_ACTUAL;
    poner16(&mut p, 0x04, largo_extendida);
    poner(&mut p, 0x14, &cabecera);
    poner32(&mut p, 0x1c, 0xd300_0000 | bytes as u32);
    poner64(&mut p, 0x20, s.pagina.bus());
    s.pagina.poner_cero(0, bytes);
    let r = s.administrar(&p, smid, PETICION_COMUN, PLAZO_GESTION_US)?;
    if r.len() < 0x18 || le16(&r, 0x0e) & 0x7fff != mpi::IOC_BIEN {
        return Ok(None);
    }
    controlador::pci::dma::recoger();
    let mut b = alloc::vec![0u8; bytes];
    s.pagina.copiar_de(0, &mut b);
    Ok(Some(b))
}

/// Recorre las páginas de un tipo que se piden por «el asa siguiente».
fn recorrer(s: &mut Sas, tipo: u8, extendida: u8, asa_en: usize) -> Result<Vec<Vec<u8>>, Fallo> {
    let mut paginas = Vec::new();
    let mut asa = 0xffffu32;
    // Cota: no hay más asas que estas.
    for _ in 0..4096 {
        let Some(p) = pagina(s, tipo, extendida, 0, asa)? else { break };
        let siguiente = u32::from(le16(&p, asa_en));
        if siguiente == asa || p.len() < asa_en + 2 {
            break;
        }
        asa = siguiente;
        paginas.push(p);
    }
    Ok(paginas)
}

/// Los volúmenes del RAID integrado y las asas de los discos que son suyos
/// (que no se enseñan sueltos).
fn raid(s: &mut Sas) -> Result<(Vec<Destino>, Vec<u16>), Fallo> {
    let mut volumenes = Vec::new();
    let mut ocultos = Vec::new();
    if s.datos.capacidades & CAPACIDAD_RAID == 0 {
        return Ok((volumenes, ocultos));
    }
    // Los discos de volumen se piden por «el número siguiente», desde 0xff.
    let mut numero = 0xffu32;
    for _ in 0..256 {
        let Some(p) = pagina(s, PAGINA_DISCO_DE_VOLUMEN, 0, 0, numero)? else { break };
        let siguiente = u32::from(p.get(7).copied().unwrap_or(0xff));
        if siguiente == numero {
            break;
        }
        numero = siguiente;
        ocultos.push(le16(&p, 0x04));
    }
    for v in recorrer(s, PAGINA_VOLUMEN, 0, 0x04)? {
        let asa = le16(&v, 0x04);
        let (nombre, bits) = match v.get(0x06).copied().unwrap_or(0) {
            5 => ("óptimo", 0),
            3 => ("en línea", 0),
            4 => ("degradado", estado::DEGRADADA),
            2 => ("iniciándose", 0),
            1 => ("fallido", estado::CAIDA),
            _ => ("incompleto", estado::CAIDA),
        };
        let banderas = le32(&v, 0x08);
        let identidad = pagina(s, PAGINA_VOLUMEN, 0, 1, POR_ASA_VOLUMEN | u32::from(asa))?.map_or(0, |u| le64(&u, 0x30));
        let mut d = Destino {
            clave: if identidad == 0 { CLAVE_VOLUMEN | u64::from(asa) } else { identidad },
            asa: u32::from(asa),
            clase: Clase::Volumen,
            transporte: Transporte::Raid,
            lugar: Lugar { puerto: 0xff, objetivo: u32::from(asa), unidad: 0 },
            estado: bits,
            ..Destino::default()
        };
        if identidad != 0 {
            d.identificador = identidad.to_be_bytes().to_vec();
        }
        d.notas.push(format!(
            "volumen RAID tipo {}, {} discos, {}{}",
            v.get(0x07).copied().unwrap_or(0),
            v.get(0x24).copied().unwrap_or(0),
            nombre,
            if banderas & 0x0001_0000 != 0 { ", resincronizando" } else { "" },
        ));
        volumenes.push(d);
    }
    Ok((volumenes, ocultos))
}

pub fn destinos(s: &mut Sas) -> Result<Vec<Destino>, Fallo> {
    let (mut lista, ocultos) = raid(s)?;
    for p in recorrer(s, PAGINA_EXTENDIDA, EXTENDIDA_APARATO_SAS, 0x18)? {
        let info = le32(&p, 0x1c);
        let asa = le16(&p, 0x18);
        if info & SAS_TIPO != SAS_APARATO_FINAL
            || info & SAS_SEP != 0
            || info & (SAS_DESTINO_SSP | SAS_DESTINO_STP | SAS_SATA) == 0
            || ocultos.contains(&asa)
        {
            continue;
        }
        let sata = info & (SAS_SATA | SAS_DESTINO_STP) != 0;
        let direccion = le64(&p, 0x0c);
        let fisico = p.get(0x16).copied().unwrap_or(0);
        let mut d = Destino {
            clave: direccion,
            asa: u32::from(asa),
            clase: Clase::Fisico,
            transporte: if sata { Transporte::Sata } else { Transporte::Sas },
            lugar: Lugar { puerto: u32::from(fisico), objetivo: u32::from(le16(&p, 0x08)), unidad: 0 },
            varios_lun: !sata,
            identificador: direccion.to_be_bytes().to_vec(),
            ..Destino::default()
        };
        d.notas.push(format!("gabinete {:#06x}, bahía {}, fy {}", le16(&p, 0x0a), le16(&p, 0x08), fisico));
        lista.push(d);
    }
    // Los NVMe detrás de una controladora de tres modos.
    if s.datos.version_mpi >= 0x0206 {
        for p in recorrer(s, PAGINA_EXTENDIDA, EXTENDIDA_APARATO_PCIE, 0x18)? {
            if le32(&p, 0x1c) & PCIE_TIPO != PCIE_NVME {
                continue;
            }
            let identidad = le64(&p, 0x0c);
            let puerto = p.get(0x16).copied().unwrap_or(0);
            let mut d = Destino {
                clave: identidad,
                asa: u32::from(le16(&p, 0x18)),
                clase: Clase::Nvme,
                transporte: Transporte::Nvme,
                lugar: Lugar { puerto: u32::from(puerto), objetivo: u32::from(le16(&p, 0x08)), unidad: 0 },
                identificador: identidad.to_be_bytes().to_vec(),
                ..Destino::default()
            };
            d.notas.push(format!("NVMe, gabinete {:#06x}, puerto {}", le16(&p, 0x0a), puerto));
            lista.push(d);
        }
    }
    Ok(lista)
}

fn mandar_tarea(s: &mut Sas, tipo: u8, asa: u32, lun: u64, smid_abortado: u16) -> Result<(), Fallo> {
    let mut p = [0u8; 0x34];
    poner16(&mut p, 0x00, asa as u16);
    p[3] = FUNCION_TAREA;
    p[5] = tipo;
    poner(&mut p, 0x0c, &lun.to_be_bytes());
    poner16(&mut p, 0x30, smid_abortado);
    let smid = s.smid_tarea();
    let r = s.administrar(&p, smid, PETICION_PRIORITARIA, PLAZO_GESTION_US)?;
    if r.is_empty() {
        return Ok(());
    }
    let (ioc, codigo) = (le16(&r, 0x0e) & 0x7fff, r.get(4).copied().unwrap_or(0));
    // Completa, con éxito o encolada en el IOC.
    if ioc != mpi::IOC_BIEN || !matches!(codigo, 0x00 | 0x08 | 0x80) {
        let texto = format!("tarea {} al destino {:#x}: IOCStatus {:#06x}, respuesta {:#04x}", tipo, asa, ioc, codigo);
        return Err(Fallo::nuevo(Causa::Rechazado, texto));
    }
    Ok(())
}

pub fn tarea(s: &mut Sas, gestion: Gestion) -> Result<(), Fallo> {
    match gestion {
        Gestion::AbortarOrden { ficha, asa, lun } => mandar_tarea(s, TAREA_ABORTAR, asa, lun, ficha + 1),
        Gestion::ReiniciarUnidad { asa, lun } => mandar_tarea(s, TAREA_REINICIAR_LUN, asa, lun, 0),
        Gestion::ReiniciarDestino { asa } => mandar_tarea(s, TAREA_REINICIAR_DESTINO, asa, 0, 0),
    }
}

/// Devuelve al firmware el asa de un aparato que se fue.
pub fn quitar(s: &mut Sas, asa: u16) {
    let mut p = [0u8; 0x2c];
    p[0] = QUITAR_APARATO;
    p[3] = FUNCION_UNIDAD_SAS;
    poner16(&mut p, 0x04, asa);
    let smid = s.smid_admin();
    let fin = s.administrar(&p, smid, PETICION_COMUN, PLAZO_GESTION_US);
    let fallo = match fin {
        Ok(r) if !r.is_empty() => comprobar("SAS IO UNIT CONTROL (quitar)", &r).err(),
        Ok(_) => None,
        Err(f) => Some(f),
    };
    if let Some(f) = fallo {
        s.diario.avisar(format!("no se soltó el asa {:#06x}: {}", asa, f));
    }
}
