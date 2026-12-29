//! Los aparatos de la máquina como datos, sin conexión con quien los maneja: lo
//! que `sistema` contesta a `sistema::orden::APARATOS`.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;

use crate::codec::{Escritor, Lector};
use crate::pantallas::Equipo;

/// Qué se pide, en bits.
pub mod que {
    pub const DISCOS: u32 = 1 << 0;
    pub const USB: u32 = 1 << 1;
    pub const PANTALLAS: u32 = 1 << 2;
    /// Marca, modelo y placa.
    pub const MAQUINA: u32 = 1 << 3;
    pub const SENSORES: u32 = 1 << 4;
}

/// `Disco::transporte`.
pub mod transporte {
    pub const OTRO: u32 = 0;
    pub const SATA: u32 = 1;
    pub const SCSI: u32 = 2;
    pub const NVME: u32 = 3;
    pub const USB: u32 = 4;
    /// Tarjetas SD y memorias eMMC.
    pub const TARJETA: u32 = 5;
    /// El de una máquina virtual.
    pub const VIRTUAL: u32 = 6;
}

/// Bits de `Disco::es`.
pub mod es {
    pub const ROTATORIO: u32 = 1 << 0;
    pub const SOLO_LECTURA: u32 = 1 << 1;
    /// Lectora de discos ópticos.
    pub const OPTICO: u32 = 1 << 2;
}

/// `Sensor::magnitud`.
pub mod magnitud {
    /// Milésimas de °C.
    pub const TEMPERATURA: u32 = 1;
    /// mV.
    pub const TENSION: u32 = 2;
    /// mA.
    pub const CORRIENTE: u32 = 3;
    /// mW.
    pub const POTENCIA: u32 = 4;
    /// Revoluciones por minuto.
    pub const GIRO: u32 = 5;
}

#[derive(Clone, Debug, Default)]
pub struct Particion {
    /// Su lugar en la tabla, desde 1.
    pub numero: u32,
    /// Sector lógico en que empieza.
    pub primero: u64,
    pub sectores: u64,
    /// GUID, en el orden de bytes del disco.
    pub tipo: [u8; 16],
    pub unica: [u8; 16],
    pub nombre: String,
}

#[derive(Clone, Debug, Default)]
pub struct Disco {
    /// Qué servicio lo atiende y su número ahí (`Origen::numeros`). En uno que
    /// atiende `usb`, el número es `Usb::id`.
    pub origen: (u32, u32),
    /// Dirección PCI de su controlador: segmento, bus, dispositivo y función
    /// empacados (16, 8, 5 y 3 bits).
    pub controlador: Option<u32>,
    /// `transporte::*`.
    pub transporte: u32,
    /// `es::*`.
    pub es: u32,
    /// Sectores lógicos.
    pub sectores: u64,
    pub tamano_sector: u32,
    pub tamano_fisico: u32,
    pub fabricante: String,
    pub modelo: String,
    pub serie: String,
    pub firmware: String,
    /// Identificador único mundial; vacío si no tiene.
    pub identificador: Vec<u8>,
    /// Sectores lógicos leídos y escritos; `None` si quien lo atiende no los cuenta.
    pub movidos: Option<(u64, u64)>,
    pub particiones: Vec<Particion>,
}

#[derive(Clone, Debug, Default)]
pub struct Usb {
    pub id: u32,
    /// `id` de lo que lo sostiene; `None` en un controlador.
    pub padre: Option<u32>,
    /// Número del controlador.
    pub controlador: u32,
    /// Nombre del controlador en el administrador de aparatos (`usb0`).
    pub aparato: String,
    pub ranura: u32,
    /// Puerto de lo que lo sostiene, desde 1.
    pub puerto: u32,
    pub puertos: u32,
    /// Mbit/s; en un controlador, 0.
    pub velocidad: u32,
    pub bajo: bool,
    /// Versión de USB, en BCD.
    pub version: u32,
    pub fabricante: String,
    pub producto: String,
    pub serie: String,
    /// El del aparato y los de sus configuraciones, como él los dio; vacío en un
    /// controlador o si no se pudieron leer.
    pub descriptores: Vec<u8>,
    /// Valor de la configuración puesta.
    pub configuracion: u32,
}

/// El EDID de un monitor.
#[derive(Clone, Debug, Default)]
pub struct Edid {
    pub aparato: String,
    pub monitor: String,
    pub datos: Vec<u8>,
}

/// Lo que el firmware dice del equipo; lo que no diga queda vacío.
#[derive(Clone, Debug, Default)]
pub struct Maquina {
    pub bios: [String; 3],
    /// Fabricante, producto, versión, familia y referencia.
    pub sistema: [String; 5],
    /// Fabricante, nombre y versión.
    pub placa: [String; 3],
    /// Fabricante y versión.
    pub gabinete: [String; 2],
    /// Como la numera SMBIOS; 0 si no dice.
    pub clase_gabinete: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Sensor {
    /// El aparato del que es.
    pub aparato: String,
    pub nombre: String,
    /// `magnitud::*`.
    pub magnitud: u32,
    pub valor: Option<i64>,
    pub minimo: Option<i64>,
    pub maximo: Option<i64>,
    pub critico: Option<i64>,
}

/// Solo trae lo que se pidió.
#[derive(Clone, Debug, Default)]
pub struct Aparatos {
    pub discos: Vec<Disco>,
    pub usb: Vec<Usb>,
    pub pantallas: Equipo,
    pub edid: Vec<Edid>,
    pub maquina: Maquina,
    pub sensores: Vec<Sensor>,
    /// Lo que no se pudo preguntar, y por qué.
    pub fallos: Vec<String>,
}

fn guid(l: &mut Lector<'_>) -> Result<[u8; 16], Error> {
    l.trozo()?.try_into().map_err(|_| Error::FormatoInvalido)
}

/// Un número que puede faltar: si está, y él.
fn quiza(e: &mut Escritor, v: Option<u64>) {
    e.u32(u32::from(v.is_some())).u64(v.unwrap_or(0));
}

fn leer_quiza(l: &mut Lector<'_>) -> Result<Option<u64>, Error> {
    let (hay, v) = (l.u32()? != 0, l.u64()?);
    Ok(hay.then_some(v))
}

fn varios<T>(l: &mut Lector<'_>, uno: impl Fn(&mut Lector<'_>) -> Result<T, Error>) -> Result<Vec<T>, Error> {
    (0..l.u32()?).map(|_| uno(l)).collect()
}

fn fijos<const N: usize>(l: &mut Lector<'_>) -> Result<[String; N], Error> {
    l.textos()?.try_into().map_err(|_| Error::FormatoInvalido)
}

impl Disco {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.origen.0).u32(self.origen.1);
        quiza(e, self.controlador.map(u64::from));
        e.u32(self.transporte).u32(self.es).u64(self.sectores).u32(self.tamano_sector).u32(self.tamano_fisico);
        e.texto(&self.fabricante).texto(&self.modelo).texto(&self.serie).texto(&self.firmware).trozo(&self.identificador);
        quiza(e, self.movidos.map(|m| m.0));
        quiza(e, self.movidos.map(|m| m.1));
        e.u32(self.particiones.len() as u32);
        for p in &self.particiones {
            e.u32(p.numero).u64(p.primero).u64(p.sectores).trozo(&p.tipo).trozo(&p.unica).texto(&p.nombre);
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Disco, Error> {
        Ok(Disco {
            origen: (l.u32()?, l.u32()?),
            controlador: leer_quiza(l)?.map(|v| v as u32),
            transporte: l.u32()?,
            es: l.u32()?,
            sectores: l.u64()?,
            tamano_sector: l.u32()?,
            tamano_fisico: l.u32()?,
            fabricante: l.texto()?,
            modelo: l.texto()?,
            serie: l.texto()?,
            firmware: l.texto()?,
            identificador: l.trozo()?.to_vec(),
            movidos: leer_quiza(l)?.zip(leer_quiza(l)?),
            particiones: varios(l, |l| {
                Ok(Particion {
                    numero: l.u32()?,
                    primero: l.u64()?,
                    sectores: l.u64()?,
                    tipo: guid(l)?,
                    unica: guid(l)?,
                    nombre: l.texto()?,
                })
            })?,
        })
    }
}

impl Usb {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.id);
        quiza(e, self.padre.map(u64::from));
        e.u32(self.controlador).texto(&self.aparato).u32(self.ranura).u32(self.puerto).u32(self.puertos);
        e.u32(self.velocidad).u32(u32::from(self.bajo)).u32(self.version);
        e.texto(&self.fabricante).texto(&self.producto).texto(&self.serie).trozo(&self.descriptores).u32(self.configuracion);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Usb, Error> {
        Ok(Usb {
            id: l.u32()?,
            padre: leer_quiza(l)?.map(|v| v as u32),
            controlador: l.u32()?,
            aparato: l.texto()?,
            ranura: l.u32()?,
            puerto: l.u32()?,
            puertos: l.u32()?,
            velocidad: l.u32()?,
            bajo: l.u32()? != 0,
            version: l.u32()?,
            fabricante: l.texto()?,
            producto: l.texto()?,
            serie: l.texto()?,
            descriptores: l.trozo()?.to_vec(),
            configuracion: l.u32()?,
        })
    }
}

impl Sensor {
    pub fn escribir(&self, e: &mut Escritor) {
        e.texto(&self.aparato).texto(&self.nombre).u32(self.magnitud);
        for v in [self.valor, self.minimo, self.maximo, self.critico] {
            quiza(e, v.map(|v| v as u64));
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Sensor, Error> {
        let (aparato, nombre, magnitud) = (l.texto()?, l.texto()?, l.u32()?);
        let mut medida = || leer_quiza(l).map(|v| v.map(|v| v as i64));
        Ok(Sensor { aparato, nombre, magnitud, valor: medida()?, minimo: medida()?, maximo: medida()?, critico: medida()? })
    }
}

impl Aparatos {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.discos.len() as u32);
        self.discos.iter().for_each(|d| d.escribir(e));
        e.u32(self.usb.len() as u32);
        self.usb.iter().for_each(|u| u.escribir(e));
        self.pantallas.escribir(e);
        e.u32(self.edid.len() as u32);
        for x in &self.edid {
            e.texto(&x.aparato).texto(&x.monitor).trozo(&x.datos);
        }
        let m = &self.maquina;
        e.textos(&m.bios).textos(&m.sistema).textos(&m.placa).textos(&m.gabinete).u32(m.clase_gabinete);
        e.u32(self.sensores.len() as u32);
        self.sensores.iter().for_each(|s| s.escribir(e));
        e.textos(&self.fallos);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Aparatos, Error> {
        Ok(Aparatos {
            discos: varios(l, Disco::leer)?,
            usb: varios(l, Usb::leer)?,
            pantallas: Equipo::leer(l)?,
            edid: varios(l, |l| Ok(Edid { aparato: l.texto()?, monitor: l.texto()?, datos: l.trozo()?.to_vec() }))?,
            maquina: Maquina {
                bios: fijos(l)?,
                sistema: fijos(l)?,
                placa: fijos(l)?,
                gabinete: fijos(l)?,
                clase_gabinete: l.u32()?,
            },
            sensores: varios(l, Sensor::leer)?,
            fallos: l.textos()?,
        })
    }
}
