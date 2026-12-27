//! Adaptadores serie de FTDI: SIO, FT232A/B/R, FT2232C/D/H, FT4232H, FT232H,
//! la serie HP con USB-PD y FT-X. Cada canal es una interfaz USB y por lo tanto
//! un puerto aparte. Con su EEPROM, el temporizador de latencia, los modos de bits
//! (bit-bang, MPSSE, CBUS, FIFO) y los pines CBUS.
//!
//! Cada paquete de entrada empieza con dos bytes de estado (líneas y línea de
//! recepción). La versión del chip sale de `bcdDevice`.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-ftdi.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{self, Chip, Puntos, Recibido};
use comun_periferico::usb::{self, Usb};
use controlador::familias::periferico::{
    ControladorPeriferico, Flujo, InfoSerie, LineasSerie, ModoBits, ModoSerial, Paradas, Paridad, Periferico,
};
use controlador::{Causa, Contexto, Fallo, Regla};

const FTDI: u16 = 0x0403;

controlador::modulo! {
    nombre: "ctl-periferico-ftdi",
    familia: Periferico,
    reglas: &[
        Regla::usb(FTDI, 0x6001),
        Regla::usb(FTDI, 0x6006),
        Regla::usb(FTDI, 0x6010),
        Regla::usb(FTDI, 0x6011),
        Regla::usb(FTDI, 0x6014),
        Regla::usb(FTDI, 0x6015),
        Regla::usb(FTDI, 0x6040),
        Regla::usb(FTDI, 0x6041),
        Regla::usb(FTDI, 0x6042),
        Regla::usb(FTDI, 0x6043),
        Regla::usb(FTDI, 0x6044),
        Regla::usb(FTDI, 0x6045),
        Regla::usb(FTDI, 0x6048),
    ],
    firmware: &[],
    iniciar: iniciar,
}

// Pedidos de control (bRequest), de fabricante.
const REINICIAR: u8 = 0;
const CONTROL_MODEM: u8 = 1;
const CONTROL_FLUJO: u8 = 2;
const VELOCIDAD: u8 = 3;
const DATOS: u8 = 4;
const ESTADO_MODEM: u8 = 5;
const PONER_LATENCIA: u8 = 9;
const LEER_LATENCIA: u8 = 10;
const MODO_DE_BITS: u8 = 11;
const LEER_PATAS: u8 = 12;
const EEPROM_LEER: u8 = 0x90;
const EEPROM_ESCRIBIR: u8 = 0x91;

const PURGAR_ENTRADA: u16 = 1;
const PURGAR_SALIDA: u16 = 2;
const FLUJO_RTS_CTS: u16 = 0x100;
const FLUJO_DTR_DSR: u16 = 0x200;
const FLUJO_XON_XOFF: u16 = 0x400;
const XON: u16 = 0x11;
const XOFF: u16 = 0x13;
const CORTE: u16 = 1 << 14;

// Primer byte de estado.
const CTS: u8 = 0x10;
const DSR: u8 = 0x20;
const RI: u8 = 0x40;
const DCD: u8 = 0x80;
// Segundo byte: línea de recepción.
const DESBORDE: u8 = 1 << 1;
const ERROR_PARIDAD: u8 = 1 << 2;
const ERROR_TRAMA: u8 = 1 << 3;
const CORTE_RECIBIDO: u8 = 1 << 4;
const TRANSMISOR_VACIO: u8 = 1 << 6;

/// La latencia con que las herramientas de FTDI graban la EEPROM del FT232R.
const LATENCIA_GRABANDO: u16 = 0x77;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tipo {
    Sio,
    Am,
    Bm,
    C2232,
    R,
    H2232,
    H4232,
    H232,
    X,
    /// Los HP con USB-PD y el FT4232HA.
    Hp(&'static str),
}

impl Tipo {
    fn nombre(self) -> &'static str {
        match self {
            Tipo::Sio => "SIO (FT8U100AX)",
            Tipo::Am => "FT232A",
            Tipo::Bm => "FT232B/245B",
            Tipo::C2232 => "FT2232C/D",
            Tipo::R => "FT232R/245R",
            Tipo::H2232 => "FT2232H",
            Tipo::H4232 => "FT4232H",
            Tipo::H232 => "FT232H",
            Tipo::X => "FT-X",
            Tipo::Hp(n) => n,
        }
    }

    /// Alta velocidad: el generador de 120 MHz.
    fn rapido(self) -> bool {
        matches!(self, Tipo::H2232 | Tipo::H4232 | Tipo::H232 | Tipo::Hp(_))
    }

    fn baudios(self) -> (u32, u32) {
        match self {
            Tipo::Sio => (300, 115_200),
            t if t.rapido() => (183, 12_000_000),
            _ => (183, 3_000_000),
        }
    }
}

/// El tipo, por `bcdDevice`.
fn identificar(version: u16) -> Option<Tipo> {
    Some(match version {
        0x0200 => Tipo::Am,
        0x0400 => Tipo::Bm,
        0x0500 => Tipo::C2232,
        0x0600 => Tipo::R,
        0x0700 => Tipo::H2232,
        0x0800 => Tipo::H4232,
        0x0900 => Tipo::H232,
        0x1000 => Tipo::X,
        0x2800 => Tipo::Hp("FT2233HP"),
        0x2900 => Tipo::Hp("FT4233HP"),
        0x3000 => Tipo::Hp("FT2232HP"),
        0x3100 => Tipo::Hp("FT4232HP"),
        0x3200 => Tipo::Hp("FT233HP"),
        0x3300 => Tipo::Hp("FT232HP"),
        0x3600 => Tipo::Hp("FT4232HA"),
        v if v < 0x0200 => Tipo::Sio,
        _ => return None,
    })
}

/// El divisor del pedido de velocidad y los baudios que de verdad salen.
fn divisor(tipo: Tipo, baudios: u32) -> Result<(u32, u32), Fallo> {
    let (minimo, maximo) = tipo.baudios();
    if !(minimo..=maximo).contains(&baudios) {
        return Err(Fallo::nuevo(
            Causa::Argumento,
            format!("el {} genera de {} a {} baudios, no {}", tipo.nombre(), minimo, maximo, baudios),
        ));
    }
    let b = u64::from(baudios);
    if tipo == Tipo::Sio {
        const TABLA: [u32; 10] = [300, 600, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115_200];
        let n = TABLA.iter().position(|v| *v == baudios);
        let n = n.ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("el SIO no genera {} baudios", baudios)))?;
        return Ok((n as u32, baudios));
    }
    let redondo = |n: u64, d: u64| (n + d / 2) / d;
    // En octavos de divisor.
    if tipo == Tipo::Am {
        let mut o = redondo(48_000_000, 2 * b);
        if o & 7 == 7 {
            o += 1;
        }
        let entero = (o >> 3) as u32;
        // Solo octavos 0, 1, 2 y 4.
        let (bits, efectivo) = match o & 7 {
            1 => (0xc000, 1),
            0 => (0, 0),
            2 | 3 => (0x8000, 2),
            _ => (0x4000, 4),
        };
        let mut valor = entero | bits;
        if valor == 1 {
            valor = 0;
        }
        let real = 3_000_000 * 8 / (u64::from(entero) * 8 + efectivo).max(8);
        return Ok((valor, real as u32));
    }
    const FRACCION: [u32; 8] = [0, 3, 2, 4, 1, 5, 6, 7];
    let rapido = tipo.rapido() && baudios >= 1200;
    let o = if rapido { redondo(8 * 120_000_000, 10 * b) } else { redondo(48_000_000, 2 * b) };
    let mut valor = (o >> 3) as u32 | FRACCION[(o & 7) as usize] << 14;
    let mut efectivo = o.max(8);
    if valor == 1 {
        valor = 0;
        efectivo = 8;
    } else if valor == 0x4001 {
        valor = 1;
        efectivo = 12;
    }
    let real = if rapido {
        // Quita la división por 2,5.
        valor |= 0x0002_0000;
        8 * 120_000_000 / (10 * efectivo)
    } else {
        48_000_000 / (2 * efectivo)
    };
    Ok((valor, real as u32))
}

/// La suma de la EEPROM: el último par de bytes es la suma de los demás; en
/// FT-X, sin el área de usuario (0x24 a 0x7F).
fn suma(tipo: Tipo, imagen: &[u8]) -> u16 {
    let mut s: u16 = 0xaaaa;
    let palabras = (imagen.len() / 2).saturating_sub(1);
    for i in 0..palabras {
        if tipo == Tipo::X && (0x12..0x40).contains(&i) {
            continue;
        }
        let v = u16::from_le_bytes([imagen[2 * i], imagen[2 * i + 1]]);
        s = (s ^ v).rotate_left(1);
    }
    s
}

struct Ftdi {
    tipo: Tipo,
    /// 0 en los chips de un canal; 1 = A, 2 = B… en los demás.
    canal: u16,
    paquete: usize,
    /// Lo último que se mandó a `DATOS`, para poner el corte.
    datos: Mutex<u16>,
    en_bits: AtomicBool,
}

impl Ftdi {
    fn salida(&self, usb: &Usb, pedido: u8, valor: u16, indice: u16) -> Result<(), Fallo> {
        usb.fabricante_salida(pedido, valor, indice, &[])
    }

    fn orden(&self, usb: &Usb, pedido: u8, valor: u16) -> Result<(), Fallo> {
        self.salida(usb, pedido, valor, self.canal)
    }

    fn estado_modem(&self, usb: &Usb) -> Result<[u8; 2], Fallo> {
        let mut b = [0u8; 2];
        let n = usb.fabricante_entrada(ESTADO_MODEM, 0, self.canal, &mut b)?;
        if n == 0 {
            return Err(Fallo::protocolo("el estado del módem llegó vacío"));
        }
        Ok(b)
    }

    fn latencia_actual(&self, usb: &Usb) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        usb.fabricante_exacto(LEER_LATENCIA, 0, self.canal, &mut b)?;
        Ok(b[0])
    }

    fn palabra_eeprom(&self, usb: &Usb, n: u16) -> Result<[u8; 2], Fallo> {
        let mut b = [0u8; 2];
        usb.fabricante_exacto(EEPROM_LEER, 0, n, &mut b).map_err(|f| f.en(&format!("leer la palabra {:#04x} de la EEPROM", n)))?;
        Ok(b)
    }

    /// La imagen, con el tamaño que tiene la memoria de este chip.
    fn imagen(&self, usb: &Usb) -> Result<Vec<u8>, Fallo> {
        if self.tipo == Tipo::Sio {
            return Err(Fallo::no_soportado("el SIO no tiene EEPROM de configuración"));
        }
        let palabras: u16 = if self.tipo == Tipo::R { 64 } else { 128 };
        let mut v = Vec::with_capacity(usize::from(palabras) * 2);
        for n in 0..palabras {
            v.extend_from_slice(&self.palabra_eeprom(usb, n)?);
        }
        // Las memorias externas chicas se repiten: la 93C46 cabe dos veces. Una
        // sin grabar (todo unos) se toma como la más chica, para no dar la vuelta.
        let externa = !matches!(self.tipo, Tipo::R | Tipo::X);
        if externa && (v.iter().all(|b| *b == 0xff) || v[..128] == v[128..256]) {
            v.truncate(128);
        }
        Ok(v)
    }
}

impl Chip for Ftdi {
    fn info(&self) -> InfoSerie {
        let (baudios_minimos, baudios_maximos) = self.tipo.baudios();
        let chip = match self.canal {
            0 => String::from(self.tipo.nombre()),
            c => format!("{} canal {}", self.tipo.nombre(), char::from(b'A'.wrapping_add((c as u8).wrapping_sub(1)))),
        };
        let cbus = matches!(self.tipo, Tipo::R | Tipo::X | Tipo::H232);
        InfoSerie {
            chip,
            baudios_minimos,
            baudios_maximos,
            rs485: false,
            modos_bits: !matches!(self.tipo, Tipo::Sio | Tipo::Am),
            eeprom: self.tipo != Tipo::Sio,
            pines: if cbus { 4 } else { 0 },
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.orden(usb, REINICIAR, 0)
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.salida(usb, CONTROL_FLUJO, 0, self.canal);
        if self.en_bits.swap(false, Ordering::AcqRel) {
            let _ = self.orden(usb, MODO_DE_BITS, 0);
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !matches!(modo.bits, 7 | 8) {
            return Err(Fallo::no_soportado("un FTDI con 5 o 6 bits de datos"));
        }
        let (valor, real) = divisor(self.tipo, modo.baudios)?;
        // El canal va en el byte bajo del índice; lo que sobra del divisor, arriba.
        let alto = (valor >> 16) as u16;
        let indice = if self.canal != 0 { alto << 8 | self.canal } else { alto };
        self.salida(usb, VELOCIDAD, valor as u16, indice)?;
        let paridad: u16 = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => 1,
            Paridad::Par => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        let paradas: u16 = match modo.paradas {
            Paradas::Una => 0,
            Paradas::UnaYMedia => 1,
            Paradas::Dos => 2,
        };
        let datos = u16::from(modo.bits) | paridad << 8 | paradas << 11;
        self.orden(usb, DATOS, datos)?;
        *self.datos.tomar() = datos;
        let (valor, flujo) = match modo.flujo {
            Flujo::Ninguno => (0, 0),
            Flujo::RtsCts => (0, FLUJO_RTS_CTS),
            Flujo::DtrDsr => (0, FLUJO_DTR_DSR),
            Flujo::XonXoff => (XOFF << 8 | XON, FLUJO_XON_XOFF),
        };
        self.salida(usb, CONTROL_FLUJO, valor, flujo | self.canal)?;
        Ok(ModoSerial { baudios: real, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        // El byte alto dice qué líneas se cambian.
        self.orden(usb, CONTROL_MODEM, 0x0300 | u16::from(dtr) | u16::from(rts) << 1)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let datos = *self.datos.tomar();
        self.orden(usb, DATOS, if activo { datos | CORTE } else { datos })
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let [m, _] = self.estado_modem(usb)?;
        Ok(LineasSerie { cts: m & CTS != 0, dsr: m & DSR != 0, ri: m & RI != 0, cd: m & DCD != 0 })
    }

    fn transmisor_vacio(&self, usb: &Usb, _recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        let [_, l] = self.estado_modem(usb)?;
        Ok(Some(l & TRANSMISOR_VACIO != 0))
    }

    fn datos(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) {
        let mut datos = Vec::with_capacity(paquete.len());
        for trozo in paquete.chunks(self.paquete) {
            let [m, l, resto @ ..] = trozo else { continue };
            recibido.lineas = Some(LineasSerie { cts: m & CTS != 0, dsr: m & DSR != 0, ri: m & RI != 0, cd: m & DCD != 0 });
            recibido.vacio = Some(l & TRANSMISOR_VACIO != 0);
            // Los errores solo valen en paquetes con datos.
            if !resto.is_empty() {
                let e = &mut recibido.errores;
                e.desborde = e.desborde.saturating_add(u64::from(l & DESBORDE != 0));
                e.paridad = e.paridad.saturating_add(u64::from(l & ERROR_PARIDAD != 0));
                e.trama = e.trama.saturating_add(u64::from(l & ERROR_TRAMA != 0));
                e.cortes = e.cortes.saturating_add(u64::from(l & CORTE_RECIBIDO != 0));
                datos.extend_from_slice(resto);
            }
        }
        *paquete = datos;
    }

    fn vaciar(&self, usb: &Usb, entrada: bool, salida: bool) -> Result<(), Fallo> {
        if entrada {
            self.orden(usb, REINICIAR, PURGAR_ENTRADA)?;
        }
        if salida {
            self.orden(usb, REINICIAR, PURGAR_SALIDA)?;
        }
        Ok(())
    }

    fn latencia(&self, usb: &Usb, ms: u8) -> Result<(), Fallo> {
        if ms == 0 || matches!(self.tipo, Tipo::Sio | Tipo::Am) {
            return Err(Fallo::no_soportado("ese temporizador de latencia en este FTDI"));
        }
        self.orden(usb, PONER_LATENCIA, u16::from(ms))
    }

    fn modo_bits(&self, usb: &Usb, modo: ModoBits, salidas: u8) -> Result<(), Fallo> {
        if matches!(self.tipo, Tipo::Sio | Tipo::Am) {
            return Err(Fallo::no_soportado("modos de bits en este FTDI"));
        }
        let m: u16 = match modo {
            ModoBits::Serie => 0x00,
            ModoBits::Bits => 0x01,
            ModoBits::Mpsse => 0x02,
            ModoBits::BitsSincrono => 0x04,
            ModoBits::Mcu => 0x08,
            ModoBits::Opto => 0x10,
            ModoBits::Cbus => 0x20,
            ModoBits::Fifo => 0x40,
        };
        // El chip que no tenga el modo pedido queda como estaba.
        self.orden(usb, MODO_DE_BITS, m << 8 | u16::from(salidas))?;
        self.en_bits.store(modo != ModoBits::Serie, Ordering::Release);
        Ok(())
    }

    fn leer_pines(&self, usb: &Usb) -> Result<u32, Fallo> {
        if matches!(self.tipo, Tipo::Sio | Tipo::Am) {
            return Err(Fallo::no_soportado("leer los pines de este FTDI"));
        }
        let mut b = [0u8; 1];
        usb.fabricante_exacto(LEER_PATAS, 0, self.canal, &mut b)?;
        Ok(u32::from(b[0]))
    }

    fn escribir_pines(&self, usb: &Usb, mascara: u32, valores: u32) -> Result<(), Fallo> {
        if !matches!(self.tipo, Tipo::R | Tipo::X | Tipo::H232) {
            return Err(Fallo::no_soportado("pines CBUS en este FTDI"));
        }
        // Dirección en los 4 bits altos, valor en los bajos.
        let v = ((mascara & 0xf) << 4 | (valores & mascara & 0xf)) as u16;
        self.orden(usb, MODO_DE_BITS, 0x20 << 8 | v)?;
        self.en_bits.store(true, Ordering::Release);
        Ok(())
    }

    fn eeprom_leer(&self, usb: &Usb) -> Result<Vec<u8>, Fallo> {
        self.imagen(usb)
    }

    /// Graba las palabras que cambian, con la suma recalculada.
    fn eeprom_escribir(&self, usb: &Usb, datos: &[u8]) -> Result<(), Fallo> {
        let antes = self.imagen(usb)?;
        if datos.len() != antes.len() {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("la EEPROM de este {} mide {} bytes y se pasaron {}", self.tipo.nombre(), antes.len(), datos.len()),
            ));
        }
        let mut nueva = datos.to_vec();
        let s = suma(self.tipo, &nueva).to_le_bytes();
        let fin = nueva.len();
        nueva[fin - 2..].copy_from_slice(&s);
        let latencia = self.latencia_actual(usb).ok();
        self.orden(usb, REINICIAR, 0)?;
        self.estado_modem(usb)?;
        self.orden(usb, PONER_LATENCIA, LATENCIA_GRABANDO)?;
        let grabado = (|| -> Result<(), Fallo> {
            for (n, (a, b)) in antes.chunks_exact(2).zip(nueva.chunks_exact(2)).enumerate() {
                if a != b {
                    self.salida(usb, EEPROM_ESCRIBIR, u16::from_le_bytes([b[0], b[1]]), n as u16)
                        .map_err(|f| f.en(&format!("grabar la palabra {:#04x} de la EEPROM", n)))?;
                }
            }
            Ok(())
        })();
        if let Some(l) = latencia {
            let _ = self.orden(usb, PONER_LATENCIA, u16::from(l));
        }
        grabado?;
        let quedo = self.imagen(usb)?;
        if quedo != nueva {
            return Err(Fallo::protocolo("la EEPROM no quedó como se grabó: puede no haber memoria o ser de solo lectura"));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let interfaz = usb::primera(&*aparato)?;
    let (entrada, salida) = usb::bulk(&interfaz)?;
    let version = aparato.version();
    let (_, _, numero_de_serie) = aparato.textos();
    let mut tipo = identificar(version)
        .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("un FTDI con bcdDevice {:#06x} que no se conoce", version)))?;
    let usb = Arc::new(Usb::nuevo(aparato));
    // Un FT232B sin número de serie se anuncia como FT232A; el A no tiene latencia.
    if tipo == Tipo::Am && numero_de_serie.is_empty() {
        let mut b = [0u8; 1];
        if usb.fabricante_exacto(LEER_LATENCIA, 0, 0, &mut b).is_ok() {
            tipo = Tipo::Bm;
        }
    }
    let canal = if matches!(tipo, Tipo::Sio | Tipo::Am | Tipo::Bm | Tipo::R) { 0 } else { u16::from(interfaz.numero) + 1 };
    diario.anotar(format!("{} (bcdDevice {:#06x}), interfaz {}", tipo.nombre(), version, interfaz.numero));
    let chip = Ftdi {
        tipo,
        canal,
        paquete: usize::from(entrada.paquete_maximo).max(8),
        datos: Mutex::new(8),
        en_bits: AtomicBool::new(false),
    };
    let puntos = Puntos {
        entrada: entrada.direccion,
        largo_entrada: usb::largo_de_lectura(&entrada, 4096),
        salida: salida.direccion,
        estado: None,
    };
    serie::armar(usb, avisos, diario, format!("FTDI {}", tipo.nombre()), alloc::vec![(String::from("0"), Box::new(chip) as Box<dyn Chip>, puntos)])
}
