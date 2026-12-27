//! Qué presenta el firmware: discos sueltos, cajas y volúmenes, con el mapa de
//! los que admiten el camino directo.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::almacenamiento::{InfoUnidad, Limites, Lugar, Sentido, Transporte, estado as en, sabe};
use hba::Hallado;
use hba::mapa::{Geometria, nivel};
use hba::util::{be32, le16, le32, le64, u8_en};
use scsi::Rarezas;

use crate::adaptador::Hpsa;
use crate::cfg::*;

const MAXIMO_LUN: usize = 1024;
const ENTRADA_LARGA: usize = 24;
const LARGO_MAPA: usize = 2112;
const ENTRADAS_MAPA: usize = 256;

#[derive(Clone)]
pub struct Mapa {
    pub geometria: Geometria,
    pub cifrado: bool,
    pub clave: u16,
    pub bytes_bloque: u32,
    /// El `ioaccel_handle` de cada entrada.
    pub discos: Vec<u32>,
}

#[derive(Clone)]
pub enum Clase {
    Fisico {
        /// Destino del camino directo, si el disco se presenta suelto y lo admite.
        directo: Option<u32>,
    },
    Volumen {
        nivel: u8,
        mapa: Option<Mapa>,
    },
}

pub struct Destino {
    pub clave: u64,
    pub lun: [u8; 8],
    pub clase: Clase,
    /// Lecturas repartidas entre las copias.
    pub turno: u32,
}

/// Un disco al que se llega por el camino directo, aunque esté oculto.
#[derive(Clone, Copy)]
pub struct DiscoDirecto {
    pub asa: u32,
    pub profundidad: u32,
}

pub fn clave_de(lun: &[u8; 8]) -> u64 {
    u64::from_le_bytes(*lun)
}

fn lun_de(b: &[u8], d: usize) -> [u8; 8] {
    let mut l = [0; 8];
    if let Some(t) = b.get(d..d + 8) {
        l.copy_from_slice(t);
    }
    l
}

/// `Ok(entradas, largo de cada una)` de REPORT PHYSICAL/LOGICAL LUNS.
fn informe(h: &mut Hpsa, codigo: u8, extendido: u8, entrada: usize) -> Result<(Vec<u8>, usize), Fallo> {
    let largo = 8 + MAXIMO_LUN * entrada;
    let mut b = vec![0u8; largo];
    let mut cdb = [0u8; 12];
    cdb[0] = codigo;
    cdb[1] = extendido;
    cdb[6..10].copy_from_slice(&(largo as u32).to_be_bytes());
    h.leer(&[0; 8], &cdb, &mut b)?;
    let bytes = (be32(&b, 0) as usize).min(largo - 8);
    b.truncate(8 + bytes);
    // El firmware viejo ignora el formato pedido y contesta el corto.
    let real = if extendido != 0 && u8_en(&b, 4) == extendido { entrada } else { 8 };
    Ok((b, real))
}

/// Una página VPD de un LUN; `None` si no la tiene.
fn vpd(h: &mut Hpsa, lun: &[u8; 8], pagina: u8) -> Option<[u8; 64]> {
    let mut b = [0u8; 64];
    let cdb = [0x12, 1, pagina, 0, 64, 0];
    h.leer(lun, &cdb, &mut b).ok()?;
    (b[1] == pagina).then_some(b)
}

fn pedir_mapa(h: &mut Hpsa, lun: &[u8; 8]) -> Result<Mapa, Fallo> {
    let mut b = vec![0u8; LARGO_MAPA];
    let mut cdb = [0u8; 12];
    cdb[0] = CISS_LEER;
    cdb[1] = PEDIR_MAPA;
    cdb[6..10].copy_from_slice(&(LARGO_MAPA as u32).to_be_bytes());
    h.leer(lun, &cdb, &mut b)?;
    let geometria = Geometria {
        bloques_volumen: le64(&b, 8),
        desplazamiento_bloque: u8_en(&b, 16),
        desplazamiento_paridad: u8_en(&b, 17),
        bloques_tira: le16(&b, 18),
        primer_bloque: le64(&b, 20),
        discos_datos: le16(&b, 36),
        discos_metadatos: le16(&b, 38),
        filas: le16(&b, 40),
        copias: le16(&b, 42),
    };
    let entradas = (usize::from(geometria.filas))
        .saturating_mul(usize::from(geometria.copias))
        .saturating_mul(usize::from(geometria.discos_datos) + usize::from(geometria.discos_metadatos));
    if entradas == 0 || entradas > ENTRADAS_MAPA || le32(&b, 0) as usize > LARGO_MAPA {
        return Err(Fallo::protocolo(format!("mapa RAID con {} entradas", entradas)));
    }
    Ok(Mapa {
        geometria,
        cifrado: le16(&b, 44) & 1 != 0,
        clave: le16(&b, 46),
        bytes_bloque: le32(&b, 4),
        discos: (0..entradas).map(|n| le32(&b, 64 + 8 * n)).collect(),
    })
}

fn base(h: &Hpsa, transporte: Transporte, lun: &[u8; 8]) -> InfoUnidad {
    let puerto = u32::from(lun[7] & 0x3f);
    InfoUnidad {
        transporte,
        lugar: Lugar { puerto, objetivo: u32::from(lun[6]), unidad: clave_de(lun) },
        limites: Limites {
            sectores: 2048,
            tramos: h.tramos_maximos(),
            bytes_tramo: 1 << 20,
            alineacion: 4,
            frontera: 0,
            sin_huecos: 0,
            profundidad: u32::from(h.ranuras_de_datos()),
        },
        sabe: sabe::COLA,
        ..InfoUnidad::default()
    }
}

/// Estado de un volumen (página 0xc3): texto si no se puede usar.
fn estado_volumen(e: u8) -> Option<&'static str> {
    Some(match e {
        0x01 => "falló",
        0x0b => "no está disponible",
        0x0f => "se está borrando",
        0x12 => "se está reconstruyendo el índice de paridad",
        0x13 => "espera iniciar la paridad",
        0x14 => "cifrado sin clave",
        0x15 => "en claro en un controlador que solo admite cifrados",
        0x16 => "se está cifrando",
        0x17 => "se está cambiando la clave",
        0x18 => "cifrado en un controlador sin cifrado",
        0x19 => "esperando cifrarse",
        0x1a => "esperando el cambio de clave",
        _ => return None,
    })
}

fn volumen(h: &mut Hpsa, lun: [u8; 8]) -> (Hallado, Destino) {
    let clave = clave_de(&lun);
    let mut info = base(h, Transporte::Raid, &lun);
    let mut estado = 0;
    let raid = vpd(h, &lun, 0xc1).map_or(7, |b| b[8]);
    info.notas.push(String::from(nivel::nombre(raid)));
    if let Some(b) = vpd(h, &lun, 0xc3)
        && let Some(texto) = estado_volumen(b[4])
    {
        info.notas.push(format!("volumen: {}", texto));
        estado |= en::CAIDA;
    }
    let mut mapa = None;
    // Bit 0: configurado; bit 1: activo.
    if h.hay_camino_directo()
        && let Some(b) = vpd(h, &lun, 0xc2)
        && b[4] & 3 == 3
    {
        match pedir_mapa(h, &lun) {
            Ok(m) => {
                info.notas.push(String::from("camino directo a los discos (SSD Smart Path)"));
                mapa = Some(m);
            }
            Err(f) => info.notas.push(format!("sin camino directo: {}", f)),
        }
    }
    let hallado = Hallado { clave, base: info, rarezas: Rarezas::default(), estado };
    (hallado, Destino { clave, lun, clase: Clase::Volumen { nivel: raid, mapa }, turno: 0 })
}

/// Cuántas órdenes del camino directo admite un disco.
fn profundidad(h: &mut Hpsa, lun: &[u8; 8]) -> u32 {
    let numero = (u32::from(lun[7] & 0x3f).wrapping_sub(1) << 8).wrapping_add(u32::from(lun[6]));
    let mut b = vec![0u8; 2560];
    let mut cdb = [0u8; 10];
    cdb[0] = BMIC_LEER;
    cdb[2] = numero as u8;
    cdb[6] = BMIC_IDENTIFICAR_FISICO;
    cdb[8] = (b.len() >> 8) as u8;
    cdb[9] = (numero >> 8) as u8;
    let limite = h.leer(&[0; 8], &cdb, &mut b).map(|()| le16(&b, 1796)).unwrap_or(0);
    // Dos quedan para el firmware.
    if limite > 2 { u32::from(limite) - 2 } else { 7 }
}

/// Todo lo que hay. Deja en el adaptador los destinos y los discos directos.
pub fn listar(h: &mut Hpsa) -> Result<Vec<Hallado>, Fallo> {
    let (fisicas, entrada) = informe(h, INFORMAR_FISICAS, 2, ENTRADA_LARGA).map_err(|f| f.en("informar los discos físicos"))?;
    let (logicas, _) = informe(h, INFORMAR_LOGICAS, 0, 8).map_err(|f| f.en("informar los volúmenes"))?;
    let mut hallados = Vec::new();
    let mut destinos = Vec::new();
    let mut directos = Vec::new();
    let mut d = 8;
    while d + entrada <= fisicas.len() {
        let lun = lun_de(&fisicas, d);
        let (banderas, asa) = if entrada == ENTRADA_LARGA { (u8_en(&fisicas, d + 17), le32(&fisicas, d + 20)) } else { (0, 0) };
        let wwid: Vec<u8> = if entrada == ENTRADA_LARGA { fisicas.get(d + 8..d + 16).unwrap_or(&[]).to_vec() } else { Vec::new() };
        d += entrada;
        // La primera dirección nula es el propio controlador.
        if lun == [0; 8] {
            continue;
        }
        if asa != 0 && h.hay_camino_directo() {
            directos.push(DiscoDirecto { asa, profundidad: profundidad(h, &lun) });
        }
        // Los ocultos son miembros de un volumen: no se tocan.
        if lun[3] & 0xc0 != 0 {
            continue;
        }
        let clave = clave_de(&lun);
        let mut info = base(h, Transporte::Sas, &lun);
        info.identificador = wwid.iter().copied().filter(|_| wwid.iter().any(|&x| x != 0)).collect();
        info.sabe |= sabe::ENCHUFABLE;
        hallados.push(Hallado { clave, base: info, rarezas: Rarezas::default(), estado: 0 });
        let directo = (asa != 0 && banderas & 0x08 != 0 && h.hay_camino_directo()).then_some(asa);
        destinos.push(Destino { clave, lun, clase: Clase::Fisico { directo }, turno: 0 });
    }
    let mut d = 8;
    while d + 8 <= logicas.len() {
        let lun = lun_de(&logicas, d);
        d += 8;
        if lun == [0; 8] {
            continue;
        }
        let (hallado, destino) = volumen(h, lun);
        hallados.push(hallado);
        destinos.push(destino);
    }
    h.poner_destinos(destinos, directos);
    Ok(hallados)
}

/// Sentido de la orden según su byte de tipo.
pub fn tipo_de(sentido: Sentido, mensaje: bool) -> u8 {
    let direccion = match sentido {
        Sentido::Ninguno => 0,
        Sentido::AlAparato => orden::ESCRIBE,
        Sentido::DelAparato => orden::LEE,
    };
    let clase = if mensaje { orden::TIPO_MENSAJE } else { orden::TIPO_ORDEN };
    clase | orden::ATRIBUTO_SIMPLE << 3 | direccion << 6
}
