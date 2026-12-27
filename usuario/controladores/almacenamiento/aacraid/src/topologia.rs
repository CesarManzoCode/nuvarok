//! Lo que hay detrás del controlador: volúmenes («contenedores»), que no
//! hablan SCSI y se contestan aquí, y discos físicos.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, InfoUnidad, Limites, Lugar, Transporte, estado as en, sabe};
use hba::util::{be32, le32, pon_bytes};
use hba::{Final, Hallado};
use scsi::{Rarezas, Resultado};

use crate::adaptador::{Aacraid, Interfaz};
use crate::fib::{self, Nombre};

/// Opciones de los datos del adaptador.
const CON_DATOS_AMPLIADOS: u32 = 1 << 16;
/// Funciones de los datos ampliados.
const JBOD: u32 = 0x0800_0000;
const BLOQUE_VARIABLE: u32 = 0x0004_0000;

const MAXIMO_VOLUMENES: u32 = 32;
const MAXIMO_FISICOS_SA: usize = 256;

#[derive(Clone)]
pub struct Volumen {
    pub bloques: u64,
    pub tamano: u32,
    pub solo_lectura: bool,
    pub preparandose: bool,
    pub identificador: [u8; 16],
}

#[derive(Clone, Copy)]
pub struct Fisico {
    pub canal: u32,
    pub objetivo: u32,
    /// Con asa, las órdenes van directas (modo HBA).
    pub asa: Option<u32>,
}

impl Volumen {
    /// Contesta las órdenes con que se reconoce un disco.
    pub fn contestar(&self, cid: u32, cdb: &[u8]) -> Result<Vec<u8>, (u8, u8, u8)> {
        match cdb.first().copied().unwrap_or(0) {
            // TEST UNIT READY.
            0x00 if self.preparandose => Err((0x2, 0x04, 0x01)),
            0x00 => Ok(Vec::new()),
            // INQUIRY, sin páginas VPD (versión 2).
            0x12 if cdb.get(1).is_none_or(|b| b & 1 == 0) => {
                let mut b = vec![b' '; 36];
                pon_bytes(&mut b, 0, &[0, 0, 2, 2, 31, 0, 0, 2]);
                pon_bytes(&mut b, 8, b"Adaptec ");
                let nombre = format!("volumen {:<8}", cid);
                pon_bytes(&mut b, 16, &nombre.as_bytes()[..nombre.len().min(16)]);
                pon_bytes(&mut b, 32, b"1.0 ");
                Ok(b)
            }
            // READ CAPACITY(10).
            0x25 => {
                let ultimo = u32::try_from(self.bloques.saturating_sub(1)).unwrap_or(u32::MAX);
                let mut b = vec![0u8; 8];
                pon_bytes(&mut b, 0, &ultimo.to_be_bytes());
                pon_bytes(&mut b, 4, &self.tamano.to_be_bytes());
                Ok(b)
            }
            // READ CAPACITY(16).
            0x9e => {
                let mut b = vec![0u8; 32];
                pon_bytes(&mut b, 0, &self.bloques.saturating_sub(1).to_be_bytes());
                pon_bytes(&mut b, 8, &self.tamano.to_be_bytes());
                Ok(b)
            }
            // MODE SENSE: la protección y la caché de escritura, que tiene.
            codigo @ (0x1a | 0x5a) => {
                let protegida = if self.solo_lectura { 0x80 } else { 0 };
                let mut pagina = vec![0u8; 20];
                pon_bytes(&mut pagina, 0, &[0x08, 0x12, 0x04]);
                let mut b = if codigo == 0x1a {
                    vec![3 + 20, 0, protegida | 0x10, 0]
                } else {
                    vec![0, 6 + 20, 0, protegida | 0x10, 0, 0, 0, 0]
                };
                b.extend_from_slice(&pagina);
                Ok(b)
            }
            _ => Err((0x5, 0x20, 0x00)),
        }
    }
}

/// Traduce la respuesta de un SRB (52 bytes).
pub fn respuesta_srb(b: &[u8], largo: u32) -> Final {
    let (estado, srb, scsi_estado) = (le32(b, 0), le32(b, 4) & 0x3f, le32(b, 8) as u8);
    let movidos = le32(b, 12).min(largo);
    let n = (le32(b, 16) as usize).min(30);
    let sentido = b.get(20..20 + n).map_or_else(Vec::new, <[u8]>::to_vec);
    let fallo = |clase, texto: String| Final::Fallo(FalloOrden::nuevo(clase, texto));
    if estado != 0 {
        return fallo(ClaseFallo::Aparato, format!("el firmware rechazó la orden con estado {}", estado));
    }
    let resto = largo - movidos;
    match srb {
        0x01 | 0x12 => Final::Scsi(Resultado { estado: scsi_estado, sentido, resto }),
        _ if scsi_estado != 0 => Final::Scsi(Resultado { estado: scsi_estado, sentido, resto }),
        0x08 | 0x0a | 0x20 | 0x21 => fallo(ClaseFallo::Ausente, format!("no contesta (estado SRB {:#x})", srb)),
        0x05 | 0x0e | 0x17 => Final::Repetir,
        0x09 | 0x0b => fallo(ClaseFallo::Plazo, format!("venció en el firmware (estado SRB {:#x})", srb)),
        0x02 => fallo(ClaseFallo::Cancelada, String::from("el firmware abortó la orden")),
        0x0f | 0x13 | 0x14 => fallo(ClaseFallo::Enlace, format!("error del enlace (estado SRB {:#x})", srb)),
        _ => fallo(ClaseFallo::Aparato, format!("estado SRB {:#x}", srb)),
    }
}

/// Versión, funciones y canales del controlador.
pub fn datos_del_adaptador(a: &mut Aacraid) -> Result<(), Fallo> {
    let r = a.pedir("datos del adaptador", fib::DATOS_ADAPTADOR, &[0; 88], 88)?;
    let (nucleo, construccion, opciones) = (le32(&r, 28), le32(&r, 32), le32(&r, 80));
    a.texto = format!("firmware {}.{}-{} [{}]", nucleo >> 24, (nucleo >> 16) & 0xff, nucleo & 0xff, construccion);
    a.jbod = false;
    a.bloque_variable = false;
    a.virtual_canal = 0xffff;
    if opciones & CON_DATOS_AMPLIADOS != 0 && a.fib_maximo >= 512 {
        let s = a.pedir("datos ampliados del adaptador", fib::DATOS_AMPLIADOS, &[0; 480], 480)?;
        let nombre = s.get(..18).unwrap_or(&[]);
        let fin = nombre.iter().position(|&c| c == 0).unwrap_or(nombre.len());
        a.texto = format!("{}, {}", String::from_utf8_lossy(&nombre[..fin]).trim(), a.texto);
        a.jbod = le32(&s, 36) & JBOD != 0;
        a.bloque_variable = le32(&s, 144) & BLOQUE_VARIABLE != 0;
        a.virtual_canal = u32::from(hba::util::le16(&s, 200));
        a.virtual_objetivo = u32::from(hba::util::le16(&s, 202));
    }
    let r = a.pedir("canales del controlador", fib::CONTENEDOR, &fib::informar_bus(), 52)?;
    (a.canales, a.objetivos) = if le32(&r, 0) == 0 { (le32(&r, 24).min(5), le32(&r, 28).min(256)) } else { (0, 0) };
    Ok(())
}

fn leer_volumen(a: &mut Aacraid, cid: u32) -> Result<Option<Volumen>, Fallo> {
    let cual = if a.bloque_variable { Nombre::Bloques } else { Nombre::Largo };
    let mut r = a.pedir("leer un volumen", fib::CONTENEDOR, &fib::nombrar(cual, cid), 116)?;
    let mut alta = true;
    if le32(&r, 0) != 0 && !a.bloque_variable {
        r = a.pedir("leer un volumen", fib::CONTENEDOR, &fib::nombrar(Nombre::Corto, cid), 116)?;
        alta = false;
    }
    // El registro empieza a los 12 bytes: tipo a 52, estado a 60.
    let (estado, tipo, banderas) = (le32(&r, 0), le32(&r, 52), le32(&r, 60));
    if estado != 0 || tipo == 0 || banderas & 0x4 != 0 {
        return Ok(None);
    }
    let bajos = u64::from(le32(&r, 48));
    let altos = if alta { u64::from(le32(&r, 100)) } else { 0 };
    let tamano = if a.bloque_variable { le32(&r, 64) } else { 512 };
    let mut identificador = [0u8; 16];
    identificador.copy_from_slice(r.get(72..88).unwrap_or(&[0; 16]));
    Ok(Some(Volumen {
        bloques: altos << 32 | bajos,
        tamano,
        solo_lectura: banderas & 0x2 != 0,
        preparandose: banderas & 0x8 != 0,
        identificador,
    }))
}

fn volumenes(a: &mut Aacraid) -> Result<(), Fallo> {
    let r = a.pedir("contar los volúmenes", fib::CONTENEDOR, &fib::contar(), 24)?;
    let mut total = le32(&r, 12);
    if le32(&r, 20) > total && a.bloque_variable {
        total = le32(&r, 20);
    }
    let total = total.clamp(MAXIMO_VOLUMENES, 256);
    a.volumenes.clear();
    for cid in 0..total {
        if let Some(v) = leer_volumen(a, cid)? {
            a.volumenes.insert(cid, v);
        }
    }
    Ok(())
}

fn clave_fisica(canal: u32, objetivo: u32) -> u64 {
    1 << 32 | u64::from(canal) << 16 | u64::from(objetivo)
}

/// Los discos del firmware SmartRAID: los presenta una lista como la de CISS.
fn fisicos_sa(a: &mut Aacraid) -> Result<(), Fallo> {
    let largo = 8 + MAXIMO_FISICOS_SA * 24;
    let mut cdb = [0u8; 16];
    cdb[0] = 0xc3;
    cdb[1] = 2;
    cdb[8] = (largo >> 8) as u8;
    cdb[9] = largo as u8;
    let srb = fib::Srb {
        funcion: fib::SRB_EJECUTAR,
        canal: a.virtual_canal,
        objetivo: a.virtual_objetivo,
        lun: 0,
        plazo_s: 30,
        banderas: 0x40,
        cdb: &cdb,
    };
    let r = a.srb("informar los discos físicos", &srb, largo)?;
    if r.get(4) != Some(&2) {
        return Err(Fallo::protocolo("la lista de discos físicos no trae el formato ampliado"));
    }
    let n = (be32(&r, 0) as usize / 24).min(MAXIMO_FISICOS_SA);
    for e in r.get(8..).unwrap_or(&[]).chunks_exact(24).take(n) {
        let (canal, objetivo) = (u32::from(e[7] & 0x3f), u32::from(e[6]));
        // Los dos bits altos marcan los discos que son parte de un volumen.
        if e[3] >> 6 != 0 || canal >= 5 {
            continue;
        }
        let asa = le32(e, 20);
        let directa = asa != 0 && e[17] & 8 != 0;
        a.fisicos.insert(clave_fisica(canal, objetivo), Fisico { canal, objetivo, asa: directa.then_some(asa) });
    }
    Ok(())
}

/// Los discos sueltos (JBOD) del firmware anterior: se les pregunta uno por uno.
/// Los que forman parte de un volumen contestan con un calificador distinto de 0.
fn fisicos_jbod(a: &mut Aacraid) {
    let cdb = [0x12u8, 0, 0, 0, 36, 0];
    for canal in 0..a.canales {
        for objetivo in 0..a.objetivos.min(128) {
            let srb = fib::Srb { funcion: fib::SRB_EJECUTAR, canal, objetivo, lun: 0, plazo_s: 10, banderas: 0x40, cdb: &cdb };
            let Ok(r) = a.srb("preguntar por un disco", &srb, 36) else { continue };
            if r.first().is_some_and(|b| b >> 5 == 0 && b & 0x1f != 0x1f) {
                a.fisicos.insert(clave_fisica(canal, objetivo), Fisico { canal, objetivo, asa: None });
            }
        }
    }
}

/// Los tramos que admite una orden con datos de `cabecera` bytes y `entrada`
/// por tramo.
fn tramos(a: &Aacraid, cabecera: usize, entrada: usize) -> u32 {
    let caben = a.fib_maximo.saturating_sub(fib::CABECERA + cabecera) / entrada;
    (caben as u32).min(a.tramos_firmware).max(1)
}

fn base(a: &Aacraid, transporte: Transporte, lugar: Lugar, tramos: u32, sectores: u32) -> InfoUnidad {
    InfoUnidad {
        transporte,
        lugar,
        limites: Limites {
            sectores,
            tramos,
            bytes_tramo: if a.interfaz == Interfaz::Productor { 65536 } else { 1 << 20 },
            alineacion: 4,
            frontera: 0,
            sin_huecos: 0,
            profundidad: u32::from(hba::Adaptador::ranuras(a)).saturating_sub(1).max(1),
        },
        sabe: sabe::COLA,
        ..InfoUnidad::default()
    }
}

pub fn listar(a: &mut Aacraid) -> Result<Vec<Hallado>, Fallo> {
    volumenes(a)?;
    a.fisicos.clear();
    if a.sa && a.virtual_canal != 0xffff {
        fisicos_sa(a)?;
    } else if a.jbod {
        fisicos_jbod(a);
    }
    let (por_volumen, sectores) = match a.interfaz {
        Interfaz::Tipo2 | Interfaz::Tipo3 => (tramos(a, 32, 16), a.sectores_maximos),
        Interfaz::Mensaje | Interfaz::Tipo1 => (tramos(a, 24, 24), a.sectores_maximos),
        Interfaz::Productor => (tramos(a, 24, 8), a.sectores_maximos.min(256)),
    };
    let por_srb = tramos(a, 56, if a.sa { 12 } else { 8 });
    let mut hallados = Vec::new();
    for (&cid, v) in &a.volumenes {
        let lugar = Lugar { puerto: 0, objetivo: cid, unidad: u64::from(cid) };
        let mut info = base(a, Transporte::Raid, lugar, por_volumen, sectores);
        if v.identificador != [0; 16] {
            info.identificador = v.identificador.to_vec();
            info.serie = v.identificador.iter().map(|b| format!("{:02x}", b)).collect();
        }
        let estado = if v.preparandose { en::DEGRADADA } else { 0 };
        hallados.push(Hallado { clave: u64::from(cid), base: info, rarezas: Rarezas::default(), estado });
    }
    for (&clave, f) in &a.fisicos {
        let lugar = Lugar { puerto: f.canal, objetivo: f.objetivo, unidad: clave };
        let tramos = if f.asa.is_some() { fib::NATIVA_TRAMOS as u32 } else { por_srb };
        let mut info = base(a, Transporte::Sas, lugar, tramos, a.sectores_maximos);
        info.sabe |= sabe::CRUDA_SCSI;
        hallados.push(Hallado { clave, base: info, rarezas: Rarezas::default(), estado: 0 });
    }
    Ok(hallados)
}
