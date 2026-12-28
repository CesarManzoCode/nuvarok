//! Moxa UPort de las series 1200, 1400 y 1600, y las placas MU y MUX que
//! hablan igual. Un punto trae los datos de todos los puertos, otro los avisos,
//! y hay uno solo de salida: cada trozo lleva su puerto y su largo.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart;
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad, Rs485};
use controlador::firmware::Firmware;
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};

const PONER_VELOCIDAD: u8 = 0x01;
const PONER_LINEA: u8 = 0x02;
const PONER_LETRAS: u8 = 0x03;
const PONER_RTS: u8 = 0x04;
const PONER_XONXOFF: u8 = 0x06;
const RECIBIR: u8 = 0x07;
const ABRIR: u8 = 0x08;
const PONER_MCR: u8 = 0x0a;
const CORTE: u8 = 0x0b;
const FW_EMPEZAR: u8 = 0x0c;
const FW_TERMINAR: u8 = 0x0d;
const FW_LISTO: u8 = 0x0e;
const SIN_FIFO: u8 = 0x0f;
const INTERFAZ: u8 = 0x10;
const ALTO_RENDIMIENTO: u8 = 0x11;
const FW_DATOS: u8 = 0x20;
const FW_CONFIGURACION: u8 = 0x24;
const REGISTRO_DEL_SISTEMA: u8 = 0x34;
const VERSION: u8 = 0x81;
const EN_COLA_DE_SALIDA: u8 = 0x85;
const EVENTO_SIGUE: u16 = 2;
const EVENTO_LINEAS: u16 = 3;
const EVENTO_ERROR: u16 = 4;
/// Bit del encabezado que pide que avisen cuando quepa más.
const PEDIR_AVISO: u8 = 0x80;
const MAX_PUERTOS: usize = 16;
/// Datos por transferencia: 512 menos el encabezado.
const DATOS: usize = 508;

/// Los de la segunda generación y las placas, que tienen otro firmware.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Familia {
    Primera,
    Segunda,
    Placa,
}

/// Cuántos puertos y de qué familia es cada modelo.
pub fn modelo(producto: u16) -> Option<(usize, Familia)> {
    use Familia::{Placa, Primera, Segunda};
    Some(match producto {
        0x1250 | 0x1251 => (2, Primera),
        0x1410 | 0x1450 | 0x1451 => (4, Primera),
        0x1618 | 0x1658 => (8, Primera),
        0x1613 | 0x1653 => (16, Primera),
        0x1252 | 0x1253 => (2, Segunda),
        0x1411 | 0x1452 | 0x1453 => (4, Segunda),
        0x1619 | 0x1659 | 0x165a | 0x165b => (8, Segunda),
        0x0250 => (2, Placa),
        0x0450 => (4, Placa),
        0x0850 => (8, Placa),
        0x7002 => (6, Placa),
        0x7003 => (3, Placa),
        0x7004 => (5, Placa),
        0x7005 => (7, Placa),
        _ => return None,
    })
}

fn orden(usb: &Usb, pedido: u8, valor: u16, puerto: usize, datos: &[u8]) -> Result<(), Fallo> {
    usb.fabricante_salida(pedido, valor, puerto as u16, datos)
}

fn version(usb: &Usb) -> Result<[u8; 3], Fallo> {
    let mut b = [0u8; 4];
    usb.fabricante_exacto(VERSION, 0, 0, &mut b)?;
    Ok([b[0], b[1], b[2]])
}

/// Comprueba el aparato y le sube el firmware si el del disco es más nuevo (o,
/// en la segunda generación, si corre el de fábrica). Sin archivo, sigue con el
/// que trae.
pub fn preparar(usb: &Usb, producto: u16, familia: Familia, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
    orden(usb, FW_CONFIGURACION, 0, 0, &[])?;
    let actual = version(usb)?;
    let (nombre, lugares) = match familia {
        Familia::Primera => (alloc::format!("moxa/moxa-{:04x}.fw", producto), [0x20, 0x24, 0x28]),
        Familia::Segunda => (String::from("moxa/moxa-up-mux50u.fw"), [0x86, 0x88, 0x8a]),
        Familia::Placa => (String::from("moxa/moxa-pf-mux50u.fw"), [0x86, 0x88, 0x8a]),
    };
    let imagen = match firmware.leer(&nombre) {
        Ok(i) => i,
        Err(f) => {
            diario.anotar(alloc::format!("sigue con su firmware {}.{}.{}: {}", actual[0], actual[1], actual[2], f));
            return Ok(());
        }
    };
    let mut nueva = [0u8; 3];
    for (v, lugar) in nueva.iter_mut().zip(lugares) {
        *v = *imagen
            .get(lugar)
            .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, "el firmware del Moxa está cortado"))?;
    }
    let subir = if familia == Familia::Primera {
        nueva > actual
    } else {
        let mut r = [0u8; 4];
        usb.fabricante_exacto(REGISTRO_DEL_SISTEMA, 0x20, 0, &mut r)?;
        r[0] & 0x03 != 0x02
    };
    if !subir {
        return Ok(());
    }
    orden(usb, FW_EMPEZAR, 0, 0, &[])?;
    for trozo in imagen.chunks(64) {
        if let Err(f) = orden(usb, FW_DATOS, 0, 0, trozo) {
            let _ = orden(usb, FW_TERMINAR, 0, 0, &[]);
            return Err(f.en("subir el firmware del Moxa"));
        }
        espera::pausa_ms(1);
    }
    espera::pausa_ms(1000);
    orden(usb, FW_TERMINAR, 0, 0, &[])?;
    espera::pausa_ms(1000);
    orden(usb, FW_LISTO, 0, 0, &[])?;
    let quedo = version(usb)?;
    diario.anotar(alloc::format!("firmware subido: {}.{}.{}", quedo[0], quedo[1], quedo[2]));
    Ok(())
}

/// Ajustes de un puerto que se hacen una vez.
pub fn preparar_puerto(usb: &Usb, puerto: usize) -> Result<(), Fallo> {
    orden(usb, SIN_FIFO, 0, puerto, &[])?;
    orden(usb, ALTO_RENDIMIENTO, 0, puerto, &[])?;
    orden(usb, INTERFAZ, 0, puerto, &[])
}

#[derive(Clone, Copy, Default)]
struct PuertoMxu {
    /// Se mandó un trozo y el aparato no avisó todavía que quepa otro.
    esperando: bool,
    lineas: Option<u8>,
    errores: u8,
}

#[derive(Default)]
pub struct Compartido {
    puertos: Mutex<[PuertoMxu; MAX_PUERTOS]>,
}

pub struct Mxu {
    puerto: usize,
    comun: Arc<Compartido>,
}

impl Mxu {
    pub fn nuevo(puerto: usize, comun: Arc<Compartido>) -> Mxu {
        Mxu { puerto: puerto.min(MAX_PUERTOS - 1), comun }
    }

    fn pasar(&self, p: &mut PuertoMxu, recibido: &mut Recibido) {
        uart::anotar(core::mem::take(&mut p.errores), recibido);
        if let Some(msr) = p.lineas {
            recibido.lineas = Some(uart::lineas(msr));
        }
    }
}

impl Chip for Mxu {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("Moxa UPort"),
            baudios_minimos: 50,
            baudios_maximos: 921_600,
            rs485: true,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.comun.puertos.tomar()[self.puerto] = PuertoMxu::default();
        orden(usb, RECIBIR, 1, self.puerto, &[])?;
        orden(usb, ABRIR, 1, self.puerto, &[])
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = orden(usb, ABRIR, 0, self.puerto, &[]);
        let _ = orden(usb, RECIBIR, 0, self.puerto, &[]);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("control de flujo DTR/DSR en el Moxa UPort"));
        }
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => 1,
            Paridad::Par => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        let paradas = match modo.paradas {
            Paradas::Una => 0,
            Paradas::UnaYMedia => 1,
            Paradas::Dos => 2,
        };
        orden(usb, PONER_LINEA, 0, self.puerto, &[modo.bits, paridad, paradas, 0])?;
        let letras = modo.flujo == Flujo::XonXoff;
        if letras {
            orden(usb, PONER_LETRAS, 0, self.puerto, &[0x11, 0x13])?;
        }
        orden(usb, PONER_XONXOFF, u16::from(letras), self.puerto, &[])?;
        orden(usb, PONER_RTS, if modo.flujo == Flujo::RtsCts { 2 } else { 1 }, self.puerto, &[])?;
        orden(usb, PONER_VELOCIDAD, 0, self.puerto, &modo.baudios.to_le_bytes())?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mcr = if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        orden(usb, PONER_MCR, u16::from(mcr), self.puerto, &[])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        orden(usb, CORTE, u16::from(activo), self.puerto, &[])
    }

    fn rs485(&self, usb: &Usb, modo: Option<Rs485>) -> Result<(), Fallo> {
        let interfaz = match modo {
            None => 0,
            Some(m) if m.recibir_al_enviar => 3,
            Some(_) => 1,
        };
        orden(usb, INTERFAZ, interfaz, self.puerto, &[])
    }

    fn lineas(&self, _usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let msr = self.comun.puertos.tomar()[self.puerto].lineas;
        msr.map(uart::lineas).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el Moxa todavía no avisó cómo están las líneas"))
    }

    fn transmisor_vacio(&self, usb: &Usb, _recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        let mut b = [0u8; 4];
        usb.fabricante_exacto(EN_COLA_DE_SALIDA, 0, self.puerto as u16, &mut b)?;
        Ok(Some(u32::from_be_bytes(b) == 0))
    }

    fn repartir(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) -> Vec<(usize, Vec<u8>)> {
        let todo = core::mem::take(paquete);
        let mut ajenos = Vec::new();
        let mut resto = todo.as_slice();
        while let [a, b, c, d, cuerpo @ ..] = resto {
            let puerto = usize::from(u16::from_be_bytes([*a, *b]));
            let largo = usize::from(u16::from_be_bytes([*c, *d]));
            let Some((datos, sigue)) = cuerpo.split_at_checked(largo) else { break };
            if puerto >= MAX_PUERTOS || largo == 0 {
                break;
            }
            resto = sigue;
            if puerto == self.puerto {
                paquete.extend_from_slice(datos);
            } else {
                ajenos.push((puerto, datos.to_vec()));
            }
        }
        self.pasar(&mut self.comun.puertos.tomar()[self.puerto], recibido);
        ajenos
    }

    /// Los avisos, de 8 bytes: puerto, cuál es y sus datos.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let mut puertos = self.comun.puertos.tomar();
        for aviso in paquete.chunks_exact(8) {
            let Some(p) = puertos.get_mut(usize::from(u16::from_be_bytes([aviso[0], aviso[1]]))) else { continue };
            match u16::from_be_bytes([aviso[2], aviso[3]]) {
                EVENTO_SIGUE => p.esperando = false,
                EVENTO_LINEAS if aviso[4] != 0 || aviso[5] != 0 => p.lineas = Some(aviso[6] & 0xf0),
                EVENTO_ERROR => p.errores |= aviso[6],
                _ => {}
            }
        }
        self.pasar(&mut puertos[self.puerto], recibido);
    }

    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        let esperando = self.comun.puertos.tomar()[self.puerto].esperando;
        Ok(Some(if esperando { 0 } else { DATOS }))
    }

    fn enmarcar_trozo(&self, trozo: &[u8]) -> Option<Vec<u8>> {
        self.comun.puertos.tomar()[self.puerto].esperando = true;
        let mut m = Vec::with_capacity(trozo.len() + 4);
        m.extend_from_slice(&[PEDIR_AVISO, self.puerto as u8]);
        m.extend_from_slice(&(trozo.len() as u16).to_be_bytes());
        m.extend_from_slice(trozo);
        Some(m)
    }

    fn largo_de_escritura(&self) -> usize {
        DATOS + 4
    }
}
