//! Las órdenes de administración de MPT 1: páginas de configuración, los
//! destinos que hay, los sucesos y las tareas SCSI.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{Lugar, Transporte, estado};
use controlador::{Causa, Fallo};
use lsi::memoria::{le16, le32, le64, poner, poner16, poner32, poner64};
use lsi::{Clase, Destino, Gestion, PLAZO_GESTION_US, mpi, timbre};

use crate::chip::{CTX_ADMIN, CTX_SUCESOS, CTX_TAREA, Mpt, PUERTO_SAS};

const FUNCION_TAREA: u8 = 0x01;
const FUNCION_CONFIG: u8 = 0x04;
const FUNCION_ENCENDER_PUERTO: u8 = 0x06;
const FUNCION_SUCESOS: u8 = 0x07;
const FUNCION_ACUSE: u8 = 0x08;

const PAGINA_IOC: u8 = 0x01;
const PAGINA_VOLUMEN: u8 = 0x08;
const PAGINA_EXTENDIDA: u8 = 0x0f;
const EXTENDIDA_APARATO_SAS: u8 = 0x12;
const LEER_CABECERA: u8 = 0x00;
const LEER_ACTUAL: u8 = 0x01;

const SAS_SATA: u32 = 0x0000_0080;
const SAS_DESTINO_STP: u32 = 0x0000_0200;
const SAS_DESTINO_SSP: u32 = 0x0000_0400;
const SAS_SEP: u32 = 0x0000_4000;
const SAS_TIPO: u32 = 0x0000_0007;
const SAS_APARATO_FINAL: u32 = 1;

const TAREA_ABORTAR: u8 = 0x01;
const TAREA_REINICIAR_DESTINO: u8 = 0x03;
const TAREA_REINICIAR_BUS: u8 = 0x04;
const TAREA_REINICIAR_LUN: u8 = 0x05;

/// Sucesos que piden volver a mirar los discos: volúmenes, discos SAS que
/// llegan o se van, enlaces y descubrimiento.
const SUCESOS_DE_CAMBIO: [u32; 5] = [0x0b, 0x0f, 0x12, 0x15, 0x16];

/// Marca de las claves que no son una dirección SAS.
const CLAVE_PARALELA: u64 = 0x5c51_0000_0000_0000;
const CLAVE_VOLUMEN: u64 = 0x5c52_0000_0000_0000;

pub fn pedir_sucesos(m: &mut Mpt) {
    let mut p = [0u8; 12];
    p[0] = 1;
    p[3] = FUNCION_SUCESOS;
    poner32(&mut p, 0x08, CTX_SUCESOS);
    // Contesta con cada suceso y no se la espera: va por el timbre para no
    // ocupar la trama de administración.
    if let Err(f) = timbre::mandar(&m.regs, "EVENT NOTIFICATION", &p) {
        m.diario.avisar(format!("sin avisos de sucesos: {}", f));
    }
}

pub fn encender_puerto(m: &mut Mpt) -> Result<(), Fallo> {
    let mut p = [0u8; 12];
    p[3] = FUNCION_ENCENDER_PUERTO;
    poner32(&mut p, 0x08, CTX_ADMIN);
    // Incluye el descubrimiento de los discos.
    let r = m.administrar(&p, CTX_ADMIN, 120_000_000).map_err(|f| f.en("PORT ENABLE"))?;
    let ioc = le16(&r, 0x0e) & 0x7fff;
    if !r.is_empty() && ioc != mpi::IOC_BIEN {
        return Err(Fallo::protocolo(format!("PORT ENABLE: IOCStatus {:#06x}, LogInfo {:#010x}", ioc, le32(&r, 0x10))));
    }
    Ok(())
}

pub fn suceso(m: &mut Mpt, t: &[u8]) {
    if t.get(3) != Some(&FUNCION_SUCESOS) {
        return;
    }
    let codigo = le32(t, 0x14);
    if SUCESOS_DE_CAMBIO.contains(&codigo) {
        m.cambio = true;
        m.diario.anotar(format!("suceso {:#04x}: {:#010x} {:#010x}", codigo, le32(t, 0x1c), le32(t, 0x20)));
    }
    if t.get(6).is_some_and(|&a| a != 0) {
        let mut p = [0u8; 20];
        p[3] = FUNCION_ACUSE;
        poner32(&mut p, 0x08, CTX_ADMIN);
        poner32(&mut p, 0x0c, codigo);
        poner32(&mut p, 0x10, le32(t, 0x18));
        // El acuse va por el timbre: puede haber otra orden en la trama propia.
        if let Err(f) = timbre::mandar(&m.regs, "EVENT ACK", &p) {
            m.diario.avisar(format!("{}", f));
        }
    }
}

/// Una página de configuración; `None` si la controladora no la tiene.
fn pagina(m: &mut Mpt, tipo: u8, extendida: u8, numero: u8, direccion: u32) -> Result<Option<Vec<u8>>, Fallo> {
    let mut p = [0u8; 0x28];
    p[0] = LEER_CABECERA;
    p[3] = FUNCION_CONFIG;
    p[0x06] = extendida;
    poner32(&mut p, 0x08, CTX_ADMIN);
    p[0x16] = numero;
    p[0x17] = tipo;
    poner32(&mut p, 0x18, direccion);
    // Elemento simple vacío que cierra la lista.
    poner32(&mut p, 0x1c, 0xd300_0000);
    let r = m.administrar(&p, CTX_ADMIN, PLAZO_GESTION_US)?;
    if le16(&r, 0x0e) & 0x7fff != mpi::IOC_BIEN {
        return Ok(None);
    }
    let cabecera = le32(&r, 0x14).to_le_bytes();
    let largo_extendida = le16(&r, 0x04);
    let bytes = 4 * if tipo == PAGINA_EXTENDIDA { usize::from(largo_extendida) } else { usize::from(cabecera[1]) };
    if bytes == 0 || bytes > m.pagina.largo() {
        return Err(Fallo::protocolo(format!("la página {}/{} dice medir {} bytes", tipo, numero, bytes)));
    }
    p[0] = LEER_ACTUAL;
    poner16(&mut p, 0x04, largo_extendida);
    poner(&mut p, 0x14, &cabecera);
    poner32(&mut p, 0x1c, 0xd300_0000 | bytes as u32);
    poner64(&mut p, 0x20, m.pagina.bus());
    m.pagina.poner_cero(0, bytes);
    let r = m.administrar(&p, CTX_ADMIN, PLAZO_GESTION_US)?;
    if le16(&r, 0x0e) & 0x7fff != mpi::IOC_BIEN {
        return Ok(None);
    }
    let mut b = alloc::vec![0u8; bytes];
    m.pagina.copiar_de(0, &mut b);
    Ok(Some(b))
}

fn destino_de(asa: u32, clave: u64, clase: Clase, transporte: Transporte) -> Destino {
    let lugar = Lugar { puerto: asa >> 8, objetivo: asa & 0xff, unidad: 0 };
    Destino { clave, asa, clase, transporte, lugar, varios_lun: clase == Clase::Fisico, ..Destino::default() }
}

/// Los volúmenes del RAID integrado y los discos que les pertenecen (que no se
/// enseñan sueltos).
fn raid(m: &mut Mpt) -> Result<(Vec<Destino>, Vec<u32>), Fallo> {
    let mut volumenes = Vec::new();
    let mut ocultos = Vec::new();
    if let Some(p) = pagina(m, PAGINA_IOC, 0, 3, 0)? {
        for e in p.get(8..).unwrap_or(&[]).chunks_exact(4).take(usize::from(p.get(4).copied().unwrap_or(0))) {
            ocultos.push(u32::from(e[1]) << 8 | u32::from(e[0]));
        }
    }
    let Some(p) = pagina(m, PAGINA_IOC, 0, 2, 0)? else { return Ok((volumenes, ocultos)) };
    for e in p.get(0x0c..).unwrap_or(&[]).chunks_exact(8).take(usize::from(p.get(8).copied().unwrap_or(0))) {
        let asa = u32::from(e[1]) << 8 | u32::from(e[0]);
        let mut d = destino_de(asa, CLAVE_VOLUMEN | u64::from(asa), Clase::Volumen, Transporte::Raid);
        if let Some(v) = pagina(m, PAGINA_VOLUMEN, 0, 0, asa)? {
            let banderas = v.get(0x08).copied().unwrap_or(0);
            let (nombre, bits) = match v.get(0x09).copied().unwrap_or(0) {
                0 => ("óptimo", 0),
                1 => ("degradado", estado::DEGRADADA),
                2 => ("fallido", estado::CAIDA),
                _ => ("incompleto", estado::CAIDA),
            };
            d.estado = bits;
            d.notas.push(format!(
                "volumen RAID tipo {}, {} discos, {}{}",
                v.get(0x07).copied().unwrap_or(0),
                v.get(0x24).copied().unwrap_or(0),
                nombre,
                if banderas & 0x04 != 0 { ", resincronizando" } else { "" },
            ));
        }
        volumenes.push(d);
    }
    Ok((volumenes, ocultos))
}

/// En SAS, la lista de aparatos del firmware; en SCSI paralelo, se prueba cada
/// destino del bus.
pub fn destinos(m: &mut Mpt) -> Result<Vec<Destino>, Fallo> {
    let (mut lista, ocultos) = raid(m)?;
    if m.datos.tipo_puerto == PUERTO_SAS {
        let mut asa_sas = 0xffffu32;
        for _ in 0..1024 {
            let Some(p) = pagina(m, PAGINA_EXTENDIDA, EXTENDIDA_APARATO_SAS, 0, asa_sas)? else { break };
            let siguiente = u32::from(le16(&p, 0x18));
            if siguiente == asa_sas {
                break;
            }
            asa_sas = siguiente;
            let info = le32(&p, 0x1c);
            if info & SAS_TIPO != SAS_APARATO_FINAL || info & SAS_SEP != 0 || info & (SAS_DESTINO_SSP | SAS_DESTINO_STP | SAS_SATA) == 0 {
                continue;
            }
            // TargetID y Bus, seguidos.
            let asa = u32::from(le16(&p, 0x1a));
            if ocultos.contains(&asa) {
                continue;
            }
            let sata = info & (SAS_SATA | SAS_DESTINO_STP) != 0;
            let direccion = le64(&p, 0x0c);
            let mut d = destino_de(asa, direccion, Clase::Fisico, if sata { Transporte::Sata } else { Transporte::Sas });
            d.identificador = direccion.to_be_bytes().to_vec();
            d.notas.push(format!("bahía {}, fy {}", le16(&p, 0x08), p.get(0x16).copied().unwrap_or(0)));
            lista.push(d);
        }
    } else {
        let destinos = if m.datos.destinos == 0 { 16 } else { m.datos.destinos.min(16) };
        for id in 0..u32::from(destinos) {
            if id == u32::from(m.datos.iniciador) || ocultos.contains(&id) {
                continue;
            }
            // INQUIRY de 36 bytes: calificador 0 es que hay algo.
            if m.sondear(id, &[0x12, 0, 0, 0, 36, 0], 36).is_some_and(|b| b.first().is_some_and(|&v| v >> 5 == 0)) {
                lista.push(destino_de(id, CLAVE_PARALELA | u64::from(id), Clase::Fisico, Transporte::Scsi));
            }
        }
    }
    Ok(lista)
}

fn mandar_tarea(m: &mut Mpt, tipo: u8, asa: u32, lun: u64, ficha: u32) -> Result<(), Fallo> {
    let mut p = [0u8; 0x34];
    p[0] = asa as u8;
    p[1] = (asa >> 8) as u8;
    p[3] = FUNCION_TAREA;
    p[5] = tipo;
    poner32(&mut p, 0x08, CTX_TAREA);
    poner(&mut p, 0x0c, &lun.to_be_bytes());
    poner32(&mut p, 0x30, ficha);
    // Las tareas van por el timbre; la respuesta, por la cola.
    timbre::mandar(&m.regs, "SCSI TASK MANAGEMENT", &p)?;
    let r = m.esperar(CTX_TAREA, PLAZO_GESTION_US, tipo)?;
    let (ioc, codigo) = (le16(&r, 0x0e) & 0x7fff, r.get(4).copied().unwrap_or(0));
    // Completa, con éxito o encolada en el IOC.
    if ioc != mpi::IOC_BIEN || !matches!(codigo, 0x00 | 0x08 | 0x80) {
        let texto = format!("tarea {} al destino {:#x}: IOCStatus {:#06x}, respuesta {:#04x}", tipo, asa, ioc, codigo);
        return Err(Fallo::nuevo(Causa::Rechazado, texto));
    }
    Ok(())
}

pub fn tarea(m: &mut Mpt, gestion: Gestion) -> Result<(), Fallo> {
    match gestion {
        Gestion::AbortarOrden { ficha, asa, lun } => mandar_tarea(m, TAREA_ABORTAR, asa, lun, u32::from(ficha)),
        Gestion::ReiniciarUnidad { asa, lun } => mandar_tarea(m, TAREA_REINICIAR_LUN, asa, lun, 0),
        Gestion::ReiniciarDestino { asa } => {
            let fin = mandar_tarea(m, TAREA_REINICIAR_DESTINO, asa, 0, 0);
            if fin.is_err() && m.datos.tipo_puerto != PUERTO_SAS {
                // En un bus paralelo queda reiniciarlo entero.
                m.diario.avisar(String::from("el destino no se reinició: se reinicia el bus SCSI"));
                return mandar_tarea(m, TAREA_REINICIAR_BUS, asa, 0, 0);
            }
            fin
        }
    }
}
