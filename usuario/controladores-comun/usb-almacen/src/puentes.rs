//! Órdenes ATA a través de un puente USB: SAT y las propias de JMicron,
//! Sunplus, Cypress y Prolific. Formatos e identificadores: datos tomados de
//! smartmontools (`scsiata.cpp`, `drivedb.h`) y de `cypress_atacb.c` (I-104).

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, ProtocoloAta, RegistrosAta, Salud, Sentido as Direccion};
use scsi::sentido::{Sentido, clave};
use scsi::{Resultado, Traslado, cdb, estado};

use ata::smart::{PAGINAS_ESTADISTICAS, REGISTRO_ESTADISTICAS, registros_registro, registros_smart, suborden, veredicto};

use crate::Transporte;

const PLAZO_MS: u32 = 10_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Puente {
    /// ATA PASS-THROUGH (16) de la norma SAT.
    #[default]
    Sat,
    /// Solo la de 12 bytes.
    Sat12,
    /// `puerto`: 0 o 1; `None` se le pregunta al puente.
    JMicron { puerto: Option<u8>, prolific: bool },
    Sunplus,
    Cypress,
    Prolific,
    /// Puente a NVMe u otro que no lleva ATA.
    SinAta,
}

/// Familias conocidas por identificador; `None` si no es ninguna (SAT).
#[rustfmt::skip]
pub fn conocido(fabricante: u16, producto: u16) -> Option<Puente> {
    let jm = Some(Puente::JMicron { puerto: None, prolific: false });
    match (fabricante, producto) {
        (0x03f0, 0x070c) | (0x0480, 0xa004) | (0x04fc, 0x0c05 | 0x0c15 | 0x0c25) | (0x059b, 0x0370) | (0x059f, 0x1010)
        | (0x0766, 0x0017) | (0x07ab, 0xfc8e) | (0x0930, 0x0b03 | 0x0b09 | 0x0b11 | 0xa002) | (0x0939, 0x0b15 | 0x0b16)
        | (0x0c0b, 0xb159) | (0x18a5, 0x0214 | 0x0216) | (0x1bcf, 0x0c31) | (0x3538, 0x0064) => Some(Puente::Sunplus),
        (0x043e, 0x70f1) | (0x04e8, 0x1f05 | 0x1f06 | 0x1f08 | 0x1f0a | 0x2f03 | 0x2f06 | 0x6032)
        | (0x059b, 0x0277 | 0x0278 | 0x0470 | 0x0475 | 0x0571 | 0x0575) | (0x059f, 0x0951 | 0x1019 | 0x101d | 0x1021 | 0x102a)
        | (0x07ab, 0xfc85 | 0xfc88 | 0xfcd6 | 0xfcda)
        | (0x152d, 0x0551 | 0x2329 | 0x2336 | 0x2337 | 0x2338 | 0x2339 | 0x2352 | 0x2509 | 0x2566)
        | (0x18a5, 0x0227 | 0x022a | 0x022b) | (0x4971, 0x1011 | 0xce17) => jm,
        (0x059b, 0x0274) | (0x067b, 0x2507) => Some(Puente::JMicron { puerto: Some(0), prolific: false }),
        (0x067b, 0x3507) => Some(Puente::JMicron { puerto: Some(0), prolific: true }),
        (0x067b, 0x2571 | 0x2771 | 0x2773 | 0x2775) => Some(Puente::Prolific),
        (0x04b4, 0x6830 | 0x6831) | (0x059b, 0x0272) | (0x05ab, 0x0060) | (0x0bc2, 0x0503) | (0x0c0b, 0xb001)
        | (0x0dbf, 0x9001) | (0x0e21, 0x0510) | (0x1006, 0x3002) | (0x1058, 0x0701) | (0x125f, 0xa93a | 0xa94a) => Some(Puente::Cypress),
        (0x0350, 0x0038) | (0x0939, 0x0b13) | (0x0951, 0x177f) | (0x0bc2, 0x3008 | 0x5031 | 0x50a1) | (0x13fd, 0x1640 | 0x1650)
        | (0x18a5, 0x0237) | (0x2109, 0x0700) => Some(Puente::Sat12),
        // NVMe de ASMedia, Realtek y JMicron.
        (0x0411, 0x039d) | (0x04e8, 0x4001 | 0x61fb | 0x61fd) | (0x0781, 0x55ae) | (0x0bc2, 0xaa1a) | (0x0bda, 0x9210 | 0x9211 | 0x9220)
        | (0x152d, 0x0583 | 0xa583 | 0xb581) | (0x174c, 0x2362 | 0x2364) | (0x1de1, 0xe101) | (0x30de, 0x1000) => Some(Puente::SinAta),
        _ => None,
    }
}

/// Lo que dejó una orden ATA.
pub struct Fin {
    /// Los registros que el puente devolvió; `None` si no los da.
    pub registros: Option<RegistrosAta>,
    pub resto: u32,
}

/// Una orden ATA: sus registros y cómo va.
#[derive(Clone, Copy)]
pub struct Ata {
    pub registros: RegistrosAta,
    pub protocolo: ProtocoloAta,
    pub sentido: Direccion,
    pub extendida: bool,
}

fn exigir_bien(que: &str, r: &Resultado) -> Result<(), FalloOrden> {
    let recuperado = Sentido::leer(&r.sentido).is_some_and(|s| s.clave <= clave::RECUPERADO);
    if r.estado == estado::BIEN || (r.estado == estado::REVISAR && recuperado) {
        Ok(())
    } else {
        Err(scsi::unidad::fallo_de(que, r))
    }
}

/// Lo que queda de `datos` para mandarlos otra vez.
fn prestar<'a>(datos: &'a mut Traslado<'_>) -> Traslado<'a> {
    match datos {
        Traslado::Ninguno => Traslado::Ninguno,
        Traslado::Leer(b) => Traslado::Leer(b),
        Traslado::Escribir(b) => Traslado::Escribir(b),
    }
}

fn largo(datos: &Traslado<'_>) -> usize {
    match datos {
        Traslado::Ninguno => 0,
        Traslado::Leer(b) => b.len(),
        Traslado::Escribir(b) => b.len(),
    }
}

impl Puente {
    pub fn nombre(&self) -> &'static str {
        match self {
            Puente::Sat => "SAT",
            Puente::Sat12 => "SAT de 12 bytes",
            Puente::JMicron { .. } => "JMicron",
            Puente::Sunplus => "Sunplus",
            Puente::Cypress => "Cypress ATACB",
            Puente::Prolific => "Prolific",
            Puente::SinAta => "sin paso de órdenes ATA",
        }
    }

    /// El CDB es propio del fabricante (no lo arma `scsi`).
    pub fn propio(&self) -> bool {
        !matches!(self, Puente::Sat | Puente::SinAta)
    }

    /// Manda la orden y la espera.
    pub fn orden(&mut self, t: &mut dyn Transporte, lun: u8, a: &Ata, mut datos: Traslado<'_>) -> Result<Fin, FalloOrden> {
        let r = &a.registros;
        let lba = r.lba.to_le_bytes();
        let n = largo(&datos);
        let no_va = |que: &str| Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, format!("el puente {} no lleva {}", que, "esa orden ATA")));
        // Sin extensión solo caben 28 bits, 8 de cuenta y 8 de características.
        let grande = a.extendida && (r.cuenta > 0xff || r.caracteristicas > 0xff || r.lba > 0x00ff_ffff);
        match *self {
            Puente::SinAta => Err(FalloOrden::no_soportado("órdenes ATA en este puente")),
            Puente::Sat | Puente::Sat12 => {
                let corta = *self == Puente::Sat12;
                if corta && grande {
                    return no_va(self.nombre());
                }
                let c = if corta { cdb::ata12(r, a.protocolo, a.sentido) } else { cdb::ata16(r, a.protocolo, a.sentido, a.extendida) };
                let fin = t.ejecutar(lun, &c, datos, PLAZO_MS)?;
                let quedo = Sentido::leer(&fin.sentido).and_then(|s| s.registros_ata);
                match quedo {
                    Some(q) if q.orden & 0x21 != 0 => {
                        let texto = format!("la orden ATA {:#04x} terminó con estado {:#04x} y error {:#04x}", r.orden, q.orden, q.caracteristicas);
                        Err(FalloOrden::nuevo(ClaseFallo::Aparato, texto))
                    }
                    Some(_) => Ok(Fin { registros: quedo, resto: fin.resto }),
                    None => exigir_bien("orden ATA por SAT", &fin).map(|()| Fin { registros: None, resto: fin.resto }),
                }
            }
            Puente::JMicron { puerto, prolific } => {
                if grande {
                    return no_va(self.nombre());
                }
                let puerto = match puerto {
                    Some(p) => p,
                    None => {
                        let p = puerto_jmicron(t, lun, prolific)?;
                        *self = Puente::JMicron { puerto: Some(p), prolific };
                        p
                    }
                };
                let estado_smart = r.orden == ata::smart::registros_smart(suborden::ESTADO).orden && r.caracteristicas == u16::from(suborden::ESTADO);
                let leer = a.sentido != Direccion::AlAparato;
                let pedido = if estado_smart { 1 } else { n as u16 };
                let [alto, bajo] = pedido.to_be_bytes();
                let c = [
                    0xdf,
                    if leer { 0x10 } else { 0 },
                    0,
                    alto,
                    bajo,
                    r.caracteristicas as u8,
                    r.cuenta as u8,
                    lba[0],
                    lba[1],
                    lba[2],
                    r.aparato | if puerto == 0 { 0xa0 } else { 0xb0 },
                    r.orden,
                    0x06,
                    0x7b,
                ];
                let c = &c[..if prolific { 14 } else { 12 }];
                if estado_smart {
                    let mut b = [0u8; 1];
                    let fin = t.ejecutar(lun, c, Traslado::Leer(&mut b), PLAZO_MS)?;
                    exigir_bien("estado SMART por JMicron", &fin)?;
                    let lba = match (b[0], fin.resto) {
                        (0xc2, 0) => 0xc2_4f00,
                        (0x2c, 0) => 0x2c_f400,
                        (v, _) => {
                            let texto = format!("el puente JMicron contestó {:#04x} como estado SMART", v);
                            return Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, texto));
                        }
                    };
                    return Ok(Fin { registros: Some(RegistrosAta { orden: 0x50, lba, ..RegistrosAta::default() }), resto: 0 });
                }
                let fin = t.ejecutar(lun, c, datos, PLAZO_MS)?;
                exigir_bien("orden ATA por JMicron", &fin)?;
                Ok(Fin { registros: None, resto: fin.resto })
            }
            Puente::Sunplus => {
                if a.extendida {
                    let previa = [0xf8, 0, 0x23, 0, 0, (r.caracteristicas >> 8) as u8, (r.cuenta >> 8) as u8, lba[3], lba[4], lba[5], 0, 0];
                    let fin = t.ejecutar(lun, &previa, Traslado::Ninguno, PLAZO_MS)?;
                    exigir_bien("registros altos por Sunplus", &fin)?;
                }
                let modo = match a.sentido {
                    Direccion::Ninguno => 0x00,
                    Direccion::DelAparato => 0x10,
                    Direccion::AlAparato => 0x11,
                };
                let bloques = (n >> 9) as u8;
                let c = [0xf8, 0, 0x22, modo, bloques, r.caracteristicas as u8, r.cuenta as u8, lba[0], lba[1], lba[2], r.aparato | 0xa0, r.orden];
                let fin = t.ejecutar(lun, &c, datos, PLAZO_MS)?;
                exigir_bien("orden ATA por Sunplus", &fin)?;
                let mut q = [0u8; 8];
                let pedir = [0xf8, 0, 0x21, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                let regs = t.ejecutar(lun, &pedir, Traslado::Leer(&mut q), PLAZO_MS)?;
                exigir_bien("leyendo registros por Sunplus", &regs)?;
                Ok(Fin {
                    registros: (regs.resto == 0).then(|| registros(q[7], q[1], q[2], [q[3], q[4], q[5]], q[6])),
                    resto: fin.resto,
                })
            }
            Puente::Cypress => {
                if grande || a.protocolo == ProtocoloAta::Dma {
                    return no_va(self.nombre());
                }
                let mut c = [0u8; 16];
                c[..5].copy_from_slice(&[0x24, 0x24, 0, 0xfe, 1]);
                // Identify (ATA y ATAPI) se avisa aparte.
                if matches!(r.orden, 0xec | 0xa1) {
                    c[2] = 1 << 7;
                }
                c[6..13].copy_from_slice(&[r.caracteristicas as u8, r.cuenta as u8, lba[0], lba[1], lba[2], r.aparato, r.orden]);
                let fin = t.ejecutar(lun, &c, prestar(&mut datos), PLAZO_MS)?;
                exigir_bien("orden ATA por Cypress", &fin)?;
                // La misma orden con «leer registros» no la ejecuta.
                c[2] = 1;
                let mut q = [0u8; 8];
                let regs = t.ejecutar(lun, &c, Traslado::Leer(&mut q), PLAZO_MS)?;
                let registros = (regs.estado == estado::BIEN && regs.resto == 0).then(|| registros(q[7], q[1], q[2], [q[3], q[4], q[5]], q[6]));
                Ok(Fin { registros, resto: fin.resto })
            }
            Puente::Prolific => {
                if grande {
                    return no_va(self.nombre());
                }
                let l = (n as u32).to_be_bytes();
                let modo = if a.sentido == Direccion::AlAparato { 0x05 } else { 0x15 };
                let c = [
                    0xd8, modo, 0, r.caracteristicas as u8, 0x06, 0x7b, l[0], l[1], l[2], l[3], r.cuenta as u8, lba[0], lba[1], lba[2], r.aparato | 0xa0,
                    r.orden,
                ];
                let fin = t.ejecutar(lun, &c, datos, PLAZO_MS)?;
                exigir_bien("orden ATA por Prolific", &fin)?;
                let mut pedir = [0u8; 16];
                (pedir[0], pedir[4], pedir[5]) = (0xd7, 0x06, 0x7b);
                let mut q = [0u8; 16];
                let regs = t.ejecutar(lun, &pedir, Traslado::Leer(&mut q), PLAZO_MS)?;
                exigir_bien("leyendo registros por Prolific", &regs)?;
                Ok(Fin { registros: (regs.resto == 0).then(|| registros(q[0], q[1], q[2], [q[4], q[6], q[8]], q[10])), resto: fin.resto })
            }
        }
    }

    /// SMART y, si el puente lleva órdenes de 48 bits, las estadísticas.
    pub fn salud(&mut self, t: &mut dyn Transporte, lun: u8) -> Result<Salud, FalloOrden> {
        let mut bloque = |p: &mut Puente, registros: RegistrosAta, extendida: bool| -> Result<Vec<u8>, FalloOrden> {
            let mut b = vec![0u8; 512];
            let a = Ata { registros, protocolo: ProtocoloAta::Pio, sentido: Direccion::DelAparato, extendida };
            let fin = p.orden(t, lun, &a, Traslado::Leer(&mut b))?;
            if fin.resto != 0 {
                return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("SMART contestó {} bytes de menos", fin.resto)));
            }
            Ok(b)
        };
        let datos = bloque(self, registros_smart(suborden::DATOS), false)?;
        let umbrales = bloque(self, registros_smart(suborden::UMBRALES), false).ok();
        let mut paginas: Vec<(u8, Vec<u8>)> = Vec::new();
        if matches!(self, Puente::Sat | Puente::Sunplus) {
            for p in PAGINAS_ESTADISTICAS {
                match bloque(self, registros_registro(REGISTRO_ESTADISTICAS, u16::from(p)), true) {
                    Ok(b) => paginas.push((p, b)),
                    Err(_) if paginas.is_empty() => break,
                    Err(_) => {}
                }
            }
        }
        let estado = Ata { registros: registros_smart(suborden::ESTADO), protocolo: ProtocoloAta::SinDatos, sentido: Direccion::Ninguno, extendida: false };
        let bien = self.orden(t, lun, &estado, Traslado::Ninguno).ok().and_then(|f| f.registros).and_then(|r| veredicto(&r));
        Ok(ata::smart::salud(Some(&datos), umbrales.as_deref(), bien, |p| paginas.iter().find(|x| x.0 == p).map(|x| x.1.as_slice())))
    }
}

fn registros(orden: u8, error: u8, cuenta: u8, lba: [u8; 3], aparato: u8) -> RegistrosAta {
    RegistrosAta {
        orden,
        caracteristicas: u16::from(error),
        cuenta: u16::from(cuenta),
        lba: u64::from(lba[0]) | u64::from(lba[1]) << 8 | u64::from(lba[2]) << 16,
        aparato,
        auxiliar: 0,
    }
}

/// Qué puerto del puente JMicron tiene el disco (registro 0x720f).
fn puerto_jmicron(t: &mut dyn Transporte, lun: u8, prolific: bool) -> Result<u8, FalloOrden> {
    let c = [0xdf, 0x10, 0, 0, 1, 0, 0x72, 0x0f, 0, 0, 0, 0xfd, 0x06, 0x7b];
    let mut b = [0u8; 1];
    let fin = t.ejecutar(lun, &c[..if prolific { 14 } else { 12 }], Traslado::Leer(&mut b), PLAZO_MS)?;
    exigir_bien("preguntando el puerto a JMicron", &fin)?;
    match b[0] & 0x44 {
        0x04 => Ok(0),
        0x40 => Ok(1),
        // Con dos discos se usa el primero.
        0x44 => Ok(0),
        v => Err(FalloOrden::nuevo(ClaseFallo::Ausente, format!("el puente JMicron no ve ningún disco (registro {:#04x})", v))),
    }
}
