//! Las tramas MFI: las órdenes directas al firmware (DCMD), los volúmenes y los
//! discos que expone y sus sucesos.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{Lugar, Transporte, estado};
use controlador::{Causa, Fallo};
use lsi::memoria::{le16, le32, le64, poner, poner16, poner32};
use lsi::{Clase, Destino, PLAZO_GESTION_US};

use crate::adaptador::Mega;

pub const INIT: u8 = 0x00;
pub const SCSI_DE_VOLUMEN: u8 = 0x03;
pub const SCSI_DE_DISCO: u8 = 0x04;
const DIRECTA: u8 = 0x05;
const ABORTAR: u8 = 0x06;

pub const SIN_ESTADO: u8 = 0xff;
pub const NO_PONER_EN_COLA: u16 = 0x0001;
pub const LISTA_64: u16 = 0x0002;
pub const ESCRIBIR: u16 = 0x0008;
pub const LEER: u16 = 0x0010;
pub const LISTA_IEEE: u16 = 0x0020;

const PEDIR_INFORMACION_DE_SUCESOS: u32 = 0x0104_0100;
const ESPERAR_SUCESO: u32 = 0x0104_0500;
pub const VACIAR_CACHE: u32 = 0x0110_1000;
pub const APAGAR: u32 = 0x0105_0000;
const LISTA_DE_VOLUMENES: u32 = 0x0301_0000;
const LISTA_DE_DISCOS: u32 = 0x0201_0100;
const MAPA_DE_DISCOS: u32 = 0x0200_e102;
/// Los discos que la controladora deja ver al equipo.
const EXPUESTOS_AL_EQUIPO: u8 = 5;

const BYTES_SUCESO: u32 = 256;
const MAX_VOLUMENES: usize = 64;
const MAX_DISCOS: usize = 256;

/// Claves de lo que no trae una dirección propia.
const CLAVE_VOLUMEN: u64 = 0x5c53_0000_0000_0000;
const CLAVE_DISCO: u64 = 0x5c54_0000_0000_0000;
/// El asa de un volumen lleva este bit; la de un disco no.
pub const ASA_VOLUMEN: u32 = 0x1_0000;

/// Arma la trama de una orden directa. `datos`: dónde y cuánto.
fn trama_directa(t: &mut [u8], contexto: u32, codigo: u32, mbox: &[u8], datos: Option<(u64, u32)>, escribir: bool, ieee: bool) {
    t[0] = DIRECTA;
    t[2] = SIN_ESTADO;
    poner32(t, 0x08, contexto);
    let mut banderas = NO_PONER_EN_COLA;
    if let Some((bus, largo)) = datos {
        t[7] = 1;
        banderas |= if escribir { ESCRIBIR } else { LEER };
        poner32(t, 0x14, largo);
        poner32(t, 0x28, bus as u32);
        if ieee {
            // Dirección de 64 bits, largo y marcas.
            banderas |= LISTA_IEEE | LISTA_64;
            poner32(t, 0x2c, (bus >> 32) as u32);
            poner32(t, 0x30, largo);
        } else {
            poner32(t, 0x2c, largo);
        }
    }
    poner16(t, 0x10, banderas);
    poner32(t, 0x18, codigo);
    poner(t, 0x1c, &mbox[..mbox.len().min(12)]);
}

/// La trama que aborta la orden de la ficha `contexto`, que está en `bus`.
pub fn trama_abortar(t: &mut [u8], propio: u32, contexto: u32, bus: u64) {
    t[0] = ABORTAR;
    t[2] = SIN_ESTADO;
    poner32(t, 0x08, propio);
    poner16(t, 0x10, NO_PONER_EN_COLA);
    poner32(t, 0x18, contexto);
    poner32(t, 0x20, bus as u32);
    poner32(t, 0x24, (bus >> 32) as u32);
}

/// Una orden directa que se espera. Devuelve el estado MFI y los datos leídos.
pub fn directa(m: &mut Mega, codigo: u32, mbox: &[u8], largo: usize) -> Result<(u8, Vec<u8>), Fallo> {
    if largo > m.pagina.largo() {
        return Err(Fallo::nuevo(Causa::Argumento, "una respuesta que no cabe en la página"));
    }
    let smid = m.smid_admin();
    let datos = (largo > 0).then(|| (m.pagina.bus(), largo as u32));
    let mut t = [0u8; 64];
    trama_directa(&mut t, u32::from(smid), codigo, mbox, datos, false, m.ieee());
    m.pagina.poner_cero(0, largo);
    let estado = m.entregar_trama(smid, &t, PLAZO_GESTION_US)?;
    controlador::pci::dma::recoger();
    let mut b = alloc::vec![0u8; largo];
    m.pagina.copiar_de(0, &mut b);
    Ok((estado, b))
}

fn exigir(que: &str, codigo: u32, mbox: &[u8], m: &mut Mega, largo: usize) -> Result<Vec<u8>, Fallo> {
    match directa(m, codigo, mbox, largo)? {
        (0, b) => Ok(b),
        (s, _) => Err(Fallo::protocolo(format!("{}: el firmware contestó {:#04x}", que, s))),
    }
}

/// Deja pedido el aviso del suceso que siga a los ya vistos.
pub fn esperar_sucesos(m: &mut Mega) -> Result<(), Fallo> {
    let secuencia = match m.secuencia {
        Some(s) => s,
        None => {
            let b = exigir("información de sucesos", PEDIR_INFORMACION_DE_SUCESOS, &[], m, 20)?;
            let s = le32(&b, 0).wrapping_add(1);
            m.secuencia = Some(s);
            s
        }
    };
    let mut mbox = [0u8; 8];
    poner32(&mut mbox, 0, secuencia);
    // Todos los lugares, de la clase informativa para arriba.
    poner32(&mut mbox, 4, 0x0000_ffff);
    let smid = m.smid_sucesos();
    let mut t = [0u8; 64];
    let datos = Some((m.sucesos.bus(), BYTES_SUCESO));
    trama_directa(&mut t, u32::from(smid), ESPERAR_SUCESO, &mbox, datos, false, m.ieee());
    m.sucesos.poner_cero(0, BYTES_SUCESO as usize);
    m.poner_trama(smid, &t)?;
    m.esperando_suceso = true;
    Ok(())
}

/// ¿Llegó el suceso pedido? Si sí, lo anota y pide el siguiente.
pub fn mirar_sucesos(m: &mut Mega) -> bool {
    if !m.esperando_suceso {
        return false;
    }
    let smid = m.smid_sucesos();
    let estado = m.estado_de(smid);
    if estado == SIN_ESTADO {
        return false;
    }
    m.esperando_suceso = false;
    if estado != 0 {
        m.diario.avisar(format!("se dejaron de recibir sucesos: estado {:#04x}", estado));
        return true;
    }
    controlador::pci::dma::recoger();
    let mut b = [0u8; 12];
    m.sucesos.copiar_de(0, &mut b);
    m.secuencia = Some(le32(&b, 0).wrapping_add(1));
    m.diario.anotar(format!("suceso {} del firmware, código {:#06x}", le32(&b, 0), le32(&b, 8)));
    if let Err(f) = esperar_sucesos(m) {
        m.diario.avisar(format!("{}", f));
    }
    true
}

/// Los volúmenes y los discos que el firmware expone.
pub fn destinos(m: &mut Mega) -> Result<Vec<Destino>, Fallo> {
    let mut lista = Vec::new();
    let b = exigir("lista de volúmenes", LISTA_DE_VOLUMENES, &[], m, 8 + MAX_VOLUMENES * 16)?;
    for e in b[8..].chunks_exact(16).take(le32(&b, 0) as usize) {
        let id = u32::from(e[0]);
        let (nombre, bits) = match e[4] {
            3 => ("óptimo", 0),
            1 => ("parcialmente degradado", estado::DEGRADADA),
            2 => ("degradado", estado::DEGRADADA),
            _ => ("fuera de línea", estado::CAIDA),
        };
        let mut d = Destino {
            clave: CLAVE_VOLUMEN | u64::from(id),
            asa: ASA_VOLUMEN | id,
            clase: Clase::Volumen,
            transporte: Transporte::Raid,
            lugar: Lugar { puerto: 0xff, objetivo: id, unidad: 0 },
            estado: bits,
            ..Destino::default()
        };
        d.notas.push(format!("volumen {}, {}, {} sectores", id, nombre, le64(e, 8)));
        lista.push(d);
    }
    let b = exigir("lista de discos", LISTA_DE_DISCOS, &[EXPUESTOS_AL_EQUIPO], m, 8 + MAX_DISCOS * 24)?;
    for e in b[8..].chunks_exact(24).take(le32(&b, 4) as usize) {
        let id = le16(e, 0);
        // Tipo 0 es disco; los gabinetes se nombran a sí mismos.
        if id == le16(e, 2) || e[6] != 0 || id > 0xff {
            continue;
        }
        let direccion = le64(e, 8);
        let mut d = Destino {
            clave: if direccion == 0 { CLAVE_DISCO | u64::from(id) } else { direccion },
            asa: u32::from(id),
            clase: Clase::Fisico,
            transporte: Transporte::Desconocido,
            lugar: Lugar { puerto: u32::from(e[4]), objetivo: u32::from(e[5]), unidad: 0 },
            ..Destino::default()
        };
        if direccion != 0 {
            d.identificador = direccion.to_be_bytes().to_vec();
        }
        d.notas.push(format!("disco sin RAID {}, gabinete {}, bahía {}", id, e[4], e[5]));
        lista.push(d);
    }
    Ok(lista)
}

/// El asa de dispositivo de un disco expuesto, que las tareas de las Fusion
/// necesitan.
pub fn asa_de_disco(m: &mut Mega, disco: u32) -> Result<u16, Fallo> {
    let b = exigir("mapa de discos", MAPA_DE_DISCOS, &[], m, 8 + MAX_DISCOS * 8)?;
    let entrada = b[8..].chunks_exact(8).take(le32(&b, 4) as usize).nth(disco as usize);
    match entrada.map(|e| le16(e, 2)) {
        Some(asa) if asa != 0 && asa != 0xffff => Ok(asa),
        _ => Err(Fallo::no_soportado("una tarea SCSI sobre un disco que el firmware no nombra")),
    }
}
