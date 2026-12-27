//! La tabla DCB 4.x y las que cuelgan de ella: salidas, conectores, puertos de
//! comunicación (CCB) y señales GPIO. Formatos: especificación «DCB 4.x» de
//! NVIDIA (open-gpu-doc).

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use super::Bios;

/// Firma de la cabecera DCB.
const FIRMA: u32 = 0x4EDC_BDCB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoSalida {
    Analogica,
    Tv,
    Tmds,
    Lvds,
    Dp,
    Otra(u8),
}

impl TipoSalida {
    fn de(v: u8) -> TipoSalida {
        match v {
            0x0 => TipoSalida::Analogica,
            0x1 => TipoSalida::Tv,
            0x2 => TipoSalida::Tmds,
            0x3 => TipoSalida::Lvds,
            0x6 => TipoSalida::Dp,
            v => TipoSalida::Otra(v),
        }
    }

    pub fn codigo(self) -> u8 {
        match self {
            TipoSalida::Analogica => 0x0,
            TipoSalida::Tv => 0x1,
            TipoSalida::Tmds => 0x2,
            TipoSalida::Lvds => 0x3,
            TipoSalida::Dp => 0x6,
            TipoSalida::Otra(v) => v,
        }
    }
}

/// Una entrada de dispositivo: un camino de una cabeza a un conector.
#[derive(Clone, Copy, Debug)]
pub struct Salida {
    pub indice: u8,
    pub tipo: TipoSalida,
    /// Entrada de la tabla CCB por la que se habla con el monitor (0xF: ninguna).
    pub puerto: u8,
    /// Cabezas que puede usar.
    pub cabezas: u8,
    pub conector: u8,
    /// Dos salidas con el mismo bus no pueden encenderse a la vez.
    pub bus: u8,
    /// Con un codificador fuera del chip.
    pub externa: bool,
    /// Máscara de SOR (o de macro de pads) o de DAC.
    pub salidas_or: u8,
    /// Enlaces del macro de pads cableados: bit 0 el A, bit 1 el B.
    pub enlaces: u8,
    pub hdmi: bool,
    /// Los guiones hablan por el puerto secundario de la CCB, no por el primario.
    pub puerto_secundario: bool,
    /// Velocidad máxima de DP en unidades de 0,27 Gbit/s (0x06, 0x0a, 0x14, 0x1e).
    pub dp_velocidad: u8,
    pub dp_carriles: u8,
    /// El número del codificador externo (0 en el chip).
    pub externo: u8,
}

impl Salida {
    /// Con qué se busca en las tablas de guiones: tipo, sitio y codificador.
    pub fn hasht(&self) -> u16 {
        u16::from(self.externo) << 8 | u16::from(self.externa) << 4 | u16::from(self.tipo.codigo())
    }

    pub fn hashm(&self) -> u16 {
        u16::from(self.cabezas) << 8 | u16::from(self.enlaces) << 6 | u16::from(self.salidas_or)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Conector {
    pub indice: u8,
    /// Código de la tabla de conectores (0x30 DVI-I, 0x46 DP, 0x47 eDP, 0x61 HDMI…).
    pub tipo: u8,
    /// Función GPIO que dice si hay monitor.
    pub funcion_hpd: Option<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct Gpio {
    pub linea: u8,
    pub funcion: u8,
    /// Los dos estados lógicos: bit 0 el nivel, bit 1 entrada (1) o salida (0).
    pub logica: [u8; 2],
    /// Nivel con el que la deja el arranque.
    pub inicial: bool,
    pub seleccion_salida: u8,
    /// Señal de entrada a la que alimenta, más uno (0: ninguna).
    pub seleccion_entrada: u8,
}

/// Una entrada de la tabla CCB: por qué pines se habla.
#[derive(Clone, Copy, Debug, Default)]
pub struct Puerto {
    /// Bus I²C (índice de su registro).
    pub i2c: Option<u8>,
    /// Canal AUX.
    pub aux: Option<u8>,
    /// Macro de pads que I²C y AUX comparten: hay que elegir el modo.
    pub compartido: Option<u8>,
}

pub mod funcion {
    pub const ENCENDIDO_PANEL: u8 = 0x01;
    pub const VENTILADOR: u8 = 0x09;
    /// La señal que da la luz de fondo (ciclo PWM).
    pub const LUZ_PWM: u8 = 0x21;
    pub const LUZ: u8 = 0x00;
    pub const SENSOR_VENTILADOR: u8 = 0x3d;
    pub const SIN_USO: u8 = 0xff;
    /// Funciones de HPD, en el orden de los bits de la tabla de conectores.
    pub const HPD: [u8; 7] = [0x07, 0x08, 0x51, 0x52, 0x5e, 0x5f, 0x60];
}

pub struct Dcb {
    pub version: u8,
    pub salidas: Vec<Salida>,
    pub conectores: Vec<Conector>,
    pub gpios: Vec<Gpio>,
    pub puertos: Vec<Puerto>,
    /// Los puertos primario y secundario que la CCB nombra para los guiones.
    pub primario: u8,
    pub secundario: u8,
}

impl Dcb {
    pub fn leer(bios: &Bios) -> Result<Dcb, Fallo> {
        let base = usize::from(bios.r16(0x36));
        let version = bios.r8(base);
        if base == 0 || !(0x40..0x42).contains(&version) {
            return Err(Fallo::protocolo(format!(
                "VBIOS: tabla DCB de versión {version:#04x} en {base:#x}; se conocen la 4.0 y la 4.1"
            )));
        }
        let firma = bios.r32(base + 6);
        if firma != FIRMA {
            return Err(Fallo::protocolo(format!("VBIOS: la DCB no lleva su firma ({firma:#010x})")));
        }
        let cabecera = usize::from(bios.r8(base + 1));
        let cuantas = usize::from(bios.r8(base + 2));
        let largo = usize::from(bios.r8(base + 3));
        if largo < 8 || cuantas > 64 {
            return Err(Fallo::protocolo(format!("VBIOS: DCB con {cuantas} entradas de {largo} bytes")));
        }

        let mut salidas = Vec::new();
        for i in 0..cuantas {
            let e = base + cabecera + i * largo;
            let camino = bios.r32(e);
            let tipo = (camino & 0xf) as u8;
            // 0xE termina la lista y 0xF es una entrada vacía.
            if tipo == 0xe || camino == 0 || camino == 0xffff_ffff {
                break;
            }
            if tipo == 0xf {
                continue;
            }
            let conf = bios.r32(e + 4);
            let tipo = TipoSalida::de(tipo);
            let externa = camino & 0x0030_0000 != 0;
            let digital = matches!(tipo, TipoSalida::Tmds | TipoSalida::Lvds | TipoSalida::Dp);
            salidas.push(Salida {
                indice: i as u8,
                tipo,
                puerto: ((camino >> 4) & 0xf) as u8,
                cabezas: ((camino >> 8) & 0xf) as u8,
                conector: ((camino >> 12) & 0xf) as u8,
                bus: ((camino >> 16) & 0xf) as u8,
                externa,
                salidas_or: ((camino >> 24) & 0xf) as u8,
                enlaces: if digital { ((conf >> 4) & 3) as u8 } else { 0 },
                hdmi: digital && conf & (1 << 17) != 0,
                puerto_secundario: digital && conf & (1 << 20) != 0,
                dp_velocidad: match (conf >> 21) & 7 {
                    0 => 0x06,
                    1 => 0x0a,
                    2 => 0x14,
                    _ => 0x1e,
                },
                dp_carriles: match (conf >> 24) & 0xf {
                    0xf | 0x4 => 4,
                    0x3 | 0x2 => 2,
                    _ => 1,
                },
                externo: if digital && externa { ((conf >> 8) & 0xff) as u8 } else { 0 },
            });
        }

        let ccb = usize::from(bios.r16(base + 4));
        let preferidos = if ccb != 0 { bios.r8(ccb + 4) } else { 0x10 };
        Ok(Dcb {
            primario: preferidos & 0x0f,
            secundario: preferidos >> 4,
            version,
            salidas,
            conectores: conectores(bios, base, cabecera),
            gpios: gpios(bios, base, cabecera),
            puertos: puertos(bios, base),
        })
    }

    pub fn conector(&self, indice: u8) -> Option<&Conector> {
        self.conectores.iter().find(|c| c.indice == indice)
    }

    pub fn gpio(&self, funcion: u8) -> Option<&Gpio> {
        self.gpios.iter().find(|g| g.funcion == funcion)
    }

    pub fn puerto(&self, indice: u8) -> Option<Puerto> {
        self.puertos.get(usize::from(indice)).copied()
    }
}

/// Cabecera de las tablas que cuelgan de la DCB: versión, largo, cuántas, cada una.
fn tabla(bios: &Bios, d: usize) -> (u8, usize, usize, usize) {
    (bios.r8(d), usize::from(bios.r8(d + 1)), usize::from(bios.r8(d + 2)), usize::from(bios.r8(d + 3)))
}

fn conectores(bios: &Bios, dcb: usize, cabecera_dcb: usize) -> Vec<Conector> {
    let mut lista = Vec::new();
    if cabecera_dcb < 0x16 {
        return lista;
    }
    let d = usize::from(bios.r16(dcb + 0x14));
    if d == 0 {
        return lista;
    }
    let (_, cabecera, cuantas, largo) = tabla(bios, d);
    if largo < 2 {
        return lista;
    }
    for i in 0..cuantas.min(32) {
        let e = d + cabecera + i * largo;
        let tipo = bios.r8(e);
        if tipo == 0xff {
            continue;
        }
        let mut hpd = u32::from((bios.r8(e + 1) & 0x30) >> 4);
        if largo >= 4 {
            hpd |= u32::from(bios.r8(e + 2) & 0x03) << 2;
            hpd |= u32::from(bios.r8(e + 3) & 0x07) << 4;
        }
        let funcion_hpd = (hpd != 0).then(|| hpd.trailing_zeros() as usize).and_then(|b| funcion::HPD.get(b).copied());
        lista.push(Conector { indice: i as u8, tipo, funcion_hpd });
    }
    lista
}

fn gpios(bios: &Bios, dcb: usize, cabecera_dcb: usize) -> Vec<Gpio> {
    let mut lista = Vec::new();
    if cabecera_dcb < 0x0c {
        return lista;
    }
    let d = usize::from(bios.r16(dcb + 0x0a));
    if d == 0 {
        return lista;
    }
    let (version, cabecera, cuantas, largo) = tabla(bios, d);
    if !(0x40..=0x41).contains(&version) || largo < 4 {
        return lista;
    }
    for i in 0..cuantas.min(64) {
        let e = d + cabecera + i * largo;
        let v = bios.r32(e);
        let funcion = ((v >> 8) & 0xff) as u8;
        let (linea, logica) = if version >= 0x41 {
            let extra = bios.r8(e + 4);
            ((v & 0x3f) as u8, [(extra & 0x30) >> 4, (extra & 0xc0) >> 6])
        } else {
            ((v & 0x1f) as u8, [((v >> 27) & 3) as u8, ((v >> 29) & 3) as u8])
        };
        if funcion == funcion::SIN_USO {
            continue;
        }
        lista.push(Gpio {
            linea,
            funcion,
            logica,
            inicial: v & 0x80 != 0,
            seleccion_salida: ((v >> 16) & 0xff) as u8,
            seleccion_entrada: ((v >> 24) & 0x1f) as u8,
        });
    }
    lista
}

fn puertos(bios: &Bios, dcb: usize) -> Vec<Puerto> {
    let mut lista = Vec::new();
    let d = usize::from(bios.r16(dcb + 4));
    if d == 0 {
        return lista;
    }
    let (version, cabecera, cuantas, largo) = tabla(bios, d);
    if !(0x30..0x42).contains(&version) || largo < 4 {
        return lista;
    }
    for i in 0..cuantas.min(32) {
        let e = d + cabecera + i * largo;
        let mut p = Puerto::default();
        if version >= 0x41 {
            let v = bios.r16(e);
            let i2c = (v & 0x1f) as u8;
            let aux = ((v >> 5) & 0x1f) as u8;
            p.i2c = (i2c != 0x1f).then_some(i2c);
            p.aux = (aux != 0x1f).then_some(aux);
            p.compartido = p.aux;
        } else {
            let b0 = bios.r8(e);
            let b1 = bios.r8(e + 1);
            match bios.r8(e + 3) {
                // Pines I²C de NVIO.
                0x05 => {
                    p.i2c = Some(b0 & 0x0f);
                    p.compartido = (b1 & 1 != 0).then_some(b1 >> 1);
                }
                // Canal AUX de NVIO.
                0x06 => {
                    p.aux = Some(b0 & 0x0f);
                    p.compartido = (b1 & 1 != 0).then_some(b0 & 0x0f);
                }
                _ => {}
            }
        }
        lista.push(p);
    }
    lista
}
