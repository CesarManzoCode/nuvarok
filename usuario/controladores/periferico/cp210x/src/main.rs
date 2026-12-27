//! Puentes UART USB de Silicon Labs: CP2101, CP2102, CP2102N, CP2103, CP2104,
//! CP2105 (dos canales) y CP2108 (cuatro). Cada canal es una interfaz USB y un
//! puerto aparte. El tipo se le pregunta al chip.
//!
//! Los errores de línea llegan metidos entre los datos (modo de eventos) con el
//! byte de escape 0xEC; los clones que no lo admiten quedan sin ese modo.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-cp210x.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{self, Chip, Puntos, Recibido};
use comun_periferico::usb::{self, Usb, reglas_de};
use controlador::familias::periferico::{
    ControladorPeriferico, Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad, Periferico,
};
use controlador::{Causa, Contexto, Fallo, Regla};

/// Los de Silicon Labs y los productos que llevan un CP210x con identificadores propios.
const IDS: [(u16, u16); 205] = [
    (0x0404, 0x034c), (0x045b, 0x0053), (0x0471, 0x066a), (0x0489, 0xe000), (0x0489, 0xe003),
    (0x04bf, 0x1301), (0x04bf, 0x1303), (0x0745, 0x1000), (0x0846, 0x1100), (0x08e6, 0x5501),
    (0x08fd, 0x000a), (0x0908, 0x0070), (0x0908, 0x01ff), (0x0988, 0x0578), (0x0b00, 0x3070),
    (0x0bed, 0x1100), (0x0bed, 0x1101), (0x0fcf, 0x1003), (0x0fcf, 0x1004), (0x0fcf, 0x1006),
    (0x0fde, 0xca05), (0x106f, 0x0003), (0x10a6, 0xaa26), (0x10ab, 0x10c5), (0x10b5, 0xac70),
    (0x10c4, 0x0f91), (0x10c4, 0x1101), (0x10c4, 0x1601), (0x10c4, 0x800a), (0x10c4, 0x803b),
    (0x10c4, 0x8044), (0x10c4, 0x804e), (0x10c4, 0x8053), (0x10c4, 0x8054), (0x10c4, 0x8056),
    (0x10c4, 0x8066), (0x10c4, 0x806f), (0x10c4, 0x807a), (0x10c4, 0x80c4), (0x10c4, 0x80ca),
    (0x10c4, 0x80dd), (0x10c4, 0x80f6), (0x10c4, 0x8115), (0x10c4, 0x813d), (0x10c4, 0x813f),
    (0x10c4, 0x814a), (0x10c4, 0x814b), (0x2405, 0x0003), (0x10c4, 0x8156), (0x10c4, 0x815e),
    (0x10c4, 0x815f), (0x10c4, 0x817c), (0x10c4, 0x817d), (0x10c4, 0x817e), (0x10c4, 0x818b),
    (0x10c4, 0x819f), (0x10c4, 0x81a6), (0x10c4, 0x81a9), (0x10c4, 0x81ac), (0x10c4, 0x81ad),
    (0x10c4, 0x81c8), (0x10c4, 0x81d7), (0x10c4, 0x81e2), (0x10c4, 0x81e7), (0x10c4, 0x81e8),
    (0x10c4, 0x81f2), (0x10c4, 0x8218), (0x10c4, 0x822b), (0x10c4, 0x826b), (0x10c4, 0x8281),
    (0x10c4, 0x8293), (0x10c4, 0x82aa), (0x10c4, 0x82ef), (0x10c4, 0x82f1), (0x10c4, 0x82f2),
    (0x10c4, 0x82f4), (0x10c4, 0x82f9), (0x10c4, 0x8341), (0x10c4, 0x8382), (0x10c4, 0x83a8),
    (0x10c4, 0x83aa), (0x10c4, 0x83d8), (0x10c4, 0x8411), (0x10c4, 0x8414), (0x10c4, 0x8418),
    (0x10c4, 0x846e), (0x10c4, 0x8470), (0x10c4, 0x8477), (0x10c4, 0x84b6), (0x10c4, 0x851e),
    (0x10c4, 0x85a7), (0x10c4, 0x85b8), (0x10c4, 0x85ea), (0x10c4, 0x85eb), (0x10c4, 0x85f8),
    (0x10c4, 0x863c), (0x10c4, 0x8664), (0x10c4, 0x8665), (0x10c4, 0x87ed), (0x10c4, 0x8856),
    (0x10c4, 0x8857), (0x10c4, 0x88a4), (0x10c4, 0x88a5), (0x10c4, 0x88d8), (0x10c4, 0x88fb),
    (0x10c4, 0x8938), (0x10c4, 0x8946), (0x10c4, 0x8962), (0x10c4, 0x8977), (0x10c4, 0x8998),
    (0x10c4, 0x89a4), (0x10c4, 0x89fb), (0x10c4, 0x8a2a), (0x10c4, 0x8a5b), (0x10c4, 0x8a5e),
    (0x10c4, 0x8b34), (0x10c4, 0xea60), (0x10c4, 0xea61), (0x10c4, 0xea63), (0x10c4, 0xea70),
    (0x10c4, 0xea71), (0x10c4, 0xea7a), (0x10c4, 0xea7b), (0x10c4, 0xf001), (0x10c4, 0xf002),
    (0x10c4, 0xf003), (0x10c4, 0xf004), (0x10c5, 0xea61), (0x10ce, 0xea6a), (0x11ca, 0x0212),
    (0x12b8, 0xec60), (0x12b8, 0xec62), (0x13ad, 0x9999), (0x1555, 0x0004), (0x155a, 0x1006),
    (0x166a, 0x0201), (0x166a, 0x0301), (0x166a, 0x0303), (0x166a, 0x0304), (0x166a, 0x0305),
    (0x166a, 0x0401), (0x166a, 0x0101), (0x16c0, 0x09b0), (0x16c0, 0x09b1), (0x16d6, 0x0001),
    (0x16dc, 0x0010), (0x16dc, 0x0011), (0x16dc, 0x0012), (0x16dc, 0x0015), (0x17a8, 0x0001),
    (0x17a8, 0x0005), (0x17a8, 0x0011), (0x17a8, 0x0013), (0x17a8, 0x0101), (0x17a8, 0x0102),
    (0x17f4, 0xaaaa), (0x1843, 0x0200), (0x18ef, 0xe00f), (0x18ef, 0xe025), (0x18ef, 0xe030),
    (0x18ef, 0xe032), (0x1901, 0x0190), (0x1901, 0x0193), (0x1901, 0x0194), (0x1901, 0x0195),
    (0x1901, 0x0196), (0x1901, 0x0197), (0x1901, 0x0198), (0x199b, 0xba30), (0x19cf, 0x3000),
    (0x1adb, 0x0001), (0x1b1c, 0x1c00), (0x1b1c, 0x1c02), (0x1b93, 0x1013), (0x1ba4, 0x0002),
    (0x1be3, 0x07a6), (0x1d6f, 0x0010), (0x1e29, 0x0102), (0x1e29, 0x0501), (0x1fb9, 0x0100),
    (0x1fb9, 0x0200), (0x1fb9, 0x0201), (0x1fb9, 0x0202), (0x1fb9, 0x0203), (0x1fb9, 0x0300),
    (0x1fb9, 0x0301), (0x1fb9, 0x0302), (0x1fb9, 0x0303), (0x1fb9, 0x0400), (0x1fb9, 0x0401),
    (0x1fb9, 0x0402), (0x1fb9, 0x0403), (0x1fb9, 0x0404), (0x1fb9, 0x0600), (0x1fb9, 0x0601),
    (0x1fb9, 0x0602), (0x1fb9, 0x0700), (0x1fb9, 0x0701), (0x2184, 0x0030), (0x2626, 0xea60),
    (0x3195, 0xf190), (0x3195, 0xf280), (0x3195, 0xf281), (0x3923, 0x7a0b), (0x413c, 0x9500),
];
const TABLA: [Regla; IDS.len()] = reglas_de(&IDS);

controlador::modulo! {
    nombre: "ctl-periferico-cp210x",
    familia: Periferico,
    reglas: &TABLA,
    firmware: &[],
    iniciar: iniciar,
}

// bmRequestType.
const A_INTERFAZ: u8 = 0x41;
const DE_INTERFAZ: u8 = 0xc1;
const A_APARATO: u8 = 0x40;
const DE_APARATO: u8 = 0xc0;

// Pedidos.
const IFC_ENABLE: u8 = 0x00;
const SET_LINE_CTL: u8 = 0x03;
const SET_BREAK: u8 = 0x05;
const SET_MHS: u8 = 0x07;
const GET_MDMSTS: u8 = 0x08;
const GET_COMM_STATUS: u8 = 0x10;
const PURGE: u8 = 0x12;
const SET_FLOW: u8 = 0x13;
const GET_FLOW: u8 = 0x14;
const EMBED_EVENTS: u8 = 0x15;
const SET_CHARS: u8 = 0x19;
const SET_BAUDRATE: u8 = 0x1e;
const DE_FABRICANTE: u8 = 0xff;

// Valores de `DE_FABRICANTE`.
const VERSION_FW_2N: u16 = 0x0010;
const LEER_LATCH: u16 = 0x00c2;
const NUMERO_DE_PARTE: u16 = 0x370b;
const ESCRIBIR_LATCH: u16 = 0x37e1;

/// Las dos colas, las dos veces (el CP2108 lo necesita).
const PURGAR_TODO: u16 = 0x000f;
const PURGAR_SALIDA: u16 = 0x0005;
const PURGAR_ENTRADA: u16 = 0x000a;
const ESCAPE: u8 = 0xec;

// Estado de línea dentro de un evento.
const DESBORDE: u8 = 1 << 1;
const ERROR_PARIDAD: u8 = 1 << 2;
const ERROR_TRAMA: u8 = 1 << 3;
const CORTE_RECIBIDO: u8 = 1 << 4;

// Líneas en SET_MHS y GET_MDMSTS.
const DTR: u16 = 0x0001;
const RTS: u16 = 0x0002;
const ESCRIBIR_DTR: u16 = 0x0100;
const ESCRIBIR_RTS: u16 = 0x0200;
const CTS: u8 = 0x10;
const DSR: u8 = 0x20;
const RI: u8 = 0x40;
const DCD: u8 = 0x80;

// Control de flujo: `ulControlHandshake` y `ulFlowReplace`.
const DTR_MASCARA: u32 = 0x3;
const DTR_ACTIVO: u32 = 1;
const DTR_DE_FLUJO: u32 = 2;
const PIDE_CTS: u32 = 1 << 3;
const PIDE_DSR: u32 = 1 << 4;
const PIDE_DCD: u32 = 1 << 5;
const SENSIBLE_A_DSR: u32 = 1 << 6;
const XON_AL_ENVIAR: u32 = 1 << 0;
const XON_AL_RECIBIR: u32 = 1 << 1;
const RTS_MASCARA: u32 = 0x3 << 6;
const RTS_ACTIVO: u32 = 1 << 6;
const RTS_DE_FLUJO: u32 = 2 << 6;
const LIMITE_XON_XOFF: u32 = 128;

/// Los ritmos de la tabla 1 de la nota AN205: `(se pide, hasta)`.
const AN205: [(u32, u32); 29] = [
    (300, 300), (600, 600), (1200, 1200), (1800, 1800), (2400, 2400), (4000, 4000), (4800, 4803),
    (7200, 7207), (9600, 9612), (14400, 14428), (16000, 16062), (19200, 19250), (28800, 28912),
    (38400, 38601), (51200, 51558), (56000, 56280), (57600, 58053), (64000, 64111), (76800, 77608),
    (115_200, 117_028), (128_000, 129_347), (153_600, 156_868), (230_400, 237_832),
    (250_000, 254_234), (256_000, 273_066), (460_800, 491_520), (500_000, 567_138),
    (576_000, 670_254), (921_600, u32::MAX),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parte {
    Cp2101,
    Cp2102,
    Cp2103,
    Cp2104,
    Cp2105,
    Cp2108,
    /// Con las patas del encapsulado.
    Cp2102n(u8),
    Otra,
}

impl Parte {
    fn de(n: u8) -> Parte {
        match n {
            0x01 => Parte::Cp2101,
            0x02 => Parte::Cp2102,
            0x03 => Parte::Cp2103,
            0x04 => Parte::Cp2104,
            0x05 => Parte::Cp2105,
            0x08 => Parte::Cp2108,
            0x20 => Parte::Cp2102n(28),
            0x21 => Parte::Cp2102n(24),
            0x22 => Parte::Cp2102n(20),
            _ => Parte::Otra,
        }
    }

    fn nombre(self) -> String {
        match self {
            Parte::Cp2101 => String::from("CP2101"),
            Parte::Cp2102 => String::from("CP2102"),
            Parte::Cp2103 => String::from("CP2103"),
            Parte::Cp2104 => String::from("CP2104"),
            Parte::Cp2105 => String::from("CP2105"),
            Parte::Cp2108 => String::from("CP2108"),
            Parte::Cp2102n(p) => format!("CP2102N-QFN{}", p),
            Parte::Otra => String::from("CP210x sin identificar"),
        }
    }
}

struct Lineas {
    flujo: Flujo,
    dtr: bool,
    rts: bool,
}

/// Dónde va la lectura del modo de eventos.
#[derive(Clone, Copy)]
enum Evento {
    Datos,
    Escape,
    /// El estado de un byte con error, y luego el byte.
    EstadoDeByte,
    ByteConError,
    Estado,
    Modem,
}

struct Cp210x {
    parte: Parte,
    interfaz: u16,
    sin_flujo: bool,
    sin_eventos: bool,
    lineas: Mutex<Lineas>,
    evento: Mutex<Evento>,
}

impl Cp210x {
    fn poner(&self, usb: &Usb, pedido: u8, valor: u16) -> Result<(), Fallo> {
        usb.control_salida(A_INTERFAZ, pedido, valor, self.interfaz, &[])
    }

    fn poner_bloque(&self, usb: &Usb, pedido: u8, datos: &[u8]) -> Result<(), Fallo> {
        usb.control_salida(A_INTERFAZ, pedido, 0, self.interfaz, datos)
    }

    fn leer_bloque(&self, usb: &Usb, pedido: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        let n = usb.control_entrada(DE_INTERFAZ, pedido, 0, self.interfaz, destino)?;
        if n < destino.len() {
            return Err(Fallo::protocolo(format!("el pedido {:#04x} contestó {} de {} bytes", pedido, n, destino.len())));
        }
        Ok(())
    }

    /// El rango de baudios.
    fn baudios(&self) -> (u32, u32) {
        match self.parte {
            Parte::Cp2101 => (300, 921_600),
            Parte::Cp2102 | Parte::Cp2103 => (300, 1_000_000),
            Parte::Cp2105 if self.interfaz == 1 => (2400, 921_600),
            Parte::Cp2102n(_) => (300, 3_000_000),
            _ => (300, 2_000_000),
        }
    }

    /// Lo que el chip va a generar al pedirle `baudios`.
    fn ritmo(&self, baudios: u32) -> u32 {
        let (minimo, maximo) = self.baudios();
        let b = baudios.clamp(minimo, maximo);
        let divisor_entero = match self.parte {
            Parte::Cp2104 | Parte::Cp2102n(_) => true,
            Parte::Cp2105 => self.interfaz == 0,
            _ => false,
        };
        if divisor_entero {
            let pre = if b <= 365 { 4 } else { 1 };
            let d = ((48_000_000 + pre * b) / (2 * pre * b)).max(1);
            48_000_000 / (2 * pre * d)
        } else if b < 1_000_000 {
            AN205.iter().find(|(_, hasta)| b <= *hasta).map_or(b, |(r, _)| *r)
        } else {
            b
        }
    }

    fn poner_flujo(&self, usb: &Usb, l: &Lineas) -> Result<(), Fallo> {
        let mut b = [0u8; 16];
        self.leer_bloque(usb, GET_FLOW, &mut b)?;
        let palabra = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let mut control = palabra(0) & !(PIDE_CTS | PIDE_DSR | PIDE_DCD | SENSIBLE_A_DSR | DTR_MASCARA);
        let mut reemplazo = palabra(4) & !(RTS_MASCARA | XON_AL_ENVIAR | XON_AL_RECIBIR);
        let (mut xon, mut xoff) = (palabra(8), palabra(12));
        control |= match (l.flujo, l.dtr) {
            (Flujo::DtrDsr, true) => DTR_DE_FLUJO | PIDE_DSR,
            (_, true) => DTR_ACTIVO,
            (_, false) => 0,
        };
        if l.flujo == Flujo::RtsCts {
            control |= PIDE_CTS;
        }
        reemplazo |= match (l.flujo, l.rts) {
            (Flujo::RtsCts, true) => RTS_DE_FLUJO,
            (_, true) => RTS_ACTIVO,
            (_, false) => 0,
        };
        if l.flujo == Flujo::XonXoff {
            reemplazo |= XON_AL_ENVIAR | XON_AL_RECIBIR;
            xon = LIMITE_XON_XOFF;
            xoff = LIMITE_XON_XOFF;
        }
        let mut nuevo = [0u8; 16];
        for (i, v) in [control, reemplazo, xon, xoff].into_iter().enumerate() {
            nuevo[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        self.poner_bloque(usb, SET_FLOW, &nuevo)
    }

    /// Cuántos pines de propósito general tiene este canal.
    fn pines(&self) -> u8 {
        match self.parte {
            Parte::Cp2104 => 4,
            Parte::Cp2105 => {
                if self.interfaz == 0 {
                    2
                } else {
                    3
                }
            }
            Parte::Cp2108 => {
                if self.interfaz == 0 {
                    16
                } else {
                    0
                }
            }
            Parte::Cp2102n(28) => 7,
            Parte::Cp2102n(_) => 4,
            _ => 0,
        }
    }

    fn hay_pines(&self) -> Result<(), Fallo> {
        if self.pines() == 0 {
            return Err(Fallo::no_soportado("pines de propósito general en este canal"));
        }
        Ok(())
    }
}

impl Chip for Cp210x {
    fn info(&self) -> InfoSerie {
        let (baudios_minimos, baudios_maximos) = self.baudios();
        let chip = match self.parte {
            Parte::Cp2105 | Parte::Cp2108 => format!("{} canal {}", self.parte.nombre(), self.interfaz),
            p => p.nombre(),
        };
        InfoSerie {
            chip,
            baudios_minimos,
            baudios_maximos,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: self.pines(),
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.poner(usb, IFC_ENABLE, 1)?;
        *self.evento.tomar() = Evento::Datos;
        if !self.sin_eventos {
            self.poner(usb, EMBED_EVENTS, u16::from(ESCAPE))?;
        }
        Ok(())
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.poner(usb, PURGE, PURGAR_TODO);
        // Apagar la interfaz apaga también el modo de eventos.
        let _ = self.poner(usb, IFC_ENABLE, 0);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !(5..=8).contains(&modo.bits) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bits de datos", modo.bits)));
        }
        if self.parte == Parte::Cp2101
            && (modo.bits != 8 || modo.paradas != Paradas::Una || matches!(modo.paridad, Paridad::Marca | Paridad::Espacio))
        {
            return Err(Fallo::no_soportado("en el CP2101 otra cosa que 8 bits, una parada y paridad ninguna, par o impar"));
        }
        if modo.flujo != Flujo::Ninguno && self.sin_flujo {
            return Err(Fallo::no_soportado("control de flujo en este CP2102N (errata CP2102N_E104)"));
        }
        let real = self.ritmo(modo.baudios);
        self.poner_bloque(usb, SET_BAUDRATE, &real.to_le_bytes())
            .map_err(|f| f.en(&format!("poner {} baudios", real)))?;
        let paridad: u16 = match modo.paridad {
            Paridad::Ninguna => 0x00,
            Paridad::Impar => 0x10,
            Paridad::Par => 0x20,
            Paridad::Marca => 0x30,
            Paridad::Espacio => 0x40,
        };
        let paradas: u16 = match modo.paradas {
            Paradas::Una => 0,
            Paradas::UnaYMedia => 1,
            Paradas::Dos => 2,
        };
        self.poner(usb, SET_LINE_CTL, u16::from(modo.bits) << 8 | paridad | paradas)?;
        let mut l = self.lineas.tomar();
        l.flujo = modo.flujo;
        if modo.flujo == Flujo::XonXoff {
            // Fin, error, corte, evento, XON y XOFF.
            self.poner_bloque(usb, SET_CHARS, &[0, 0, 0, 0, 0x11, 0x13])?;
        }
        if !self.sin_flujo {
            self.poner_flujo(usb, &l)?;
        }
        Ok(ModoSerial { baudios: real, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut l = self.lineas.tomar();
        l.dtr = dtr;
        l.rts = rts;
        // Con RTS o DTR puestos a controlar el flujo, se mandan por SET_FLOW.
        if matches!(l.flujo, Flujo::RtsCts | Flujo::DtrDsr) && !self.sin_flujo {
            return self.poner_flujo(usb, &l);
        }
        let mut v = ESCRIBIR_DTR | ESCRIBIR_RTS;
        if dtr {
            v |= DTR;
        }
        if rts {
            v |= RTS;
        }
        self.poner(usb, SET_MHS, v)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        if self.parte == Parte::Cp2105 && self.interfaz == 1 {
            return Err(Fallo::no_soportado("el corte en el canal SCI del CP2105"));
        }
        self.poner(usb, SET_BREAK, u16::from(activo))
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let mut b = [0u8; 1];
        self.leer_bloque(usb, GET_MDMSTS, &mut b)?;
        let m = b[0];
        Ok(LineasSerie { cts: m & CTS != 0, dsr: m & DSR != 0, ri: m & RI != 0, cd: m & DCD != 0 })
    }

    fn transmisor_vacio(&self, usb: &Usb, _recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        // 19 bytes; en el 12, cuánto queda en la cola de salida.
        let mut b = [0u8; 19];
        self.leer_bloque(usb, GET_COMM_STATUS, &mut b)?;
        Ok(Some(u32::from_le_bytes([b[12], b[13], b[14], b[15]]) == 0))
    }

    fn datos(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) {
        if self.sin_eventos {
            return;
        }
        let mut evento = self.evento.tomar();
        let mut datos = Vec::with_capacity(paquete.len());
        let e = &mut recibido.errores;
        let mut anotar = |l: u8| {
            e.desborde = e.desborde.saturating_add(u64::from(l & DESBORDE != 0));
            e.paridad = e.paridad.saturating_add(u64::from(l & ERROR_PARIDAD != 0));
            e.trama = e.trama.saturating_add(u64::from(l & ERROR_TRAMA != 0));
            e.cortes = e.cortes.saturating_add(u64::from(l & CORTE_RECIBIDO != 0));
        };
        for &c in paquete.iter() {
            *evento = match *evento {
                Evento::Datos if c == ESCAPE => Evento::Escape,
                Evento::Datos => {
                    datos.push(c);
                    Evento::Datos
                }
                Evento::Escape => match c {
                    0 => {
                        datos.push(ESCAPE);
                        Evento::Datos
                    }
                    1 => Evento::EstadoDeByte,
                    2 => Evento::Estado,
                    3 => Evento::Modem,
                    _ => Evento::Datos,
                },
                Evento::EstadoDeByte => {
                    anotar(c);
                    Evento::ByteConError
                }
                Evento::ByteConError => {
                    datos.push(c);
                    Evento::Datos
                }
                Evento::Estado => {
                    anotar(c);
                    Evento::Datos
                }
                Evento::Modem => Evento::Datos,
            };
        }
        *paquete = datos;
    }

    fn vaciar(&self, usb: &Usb, entrada: bool, salida: bool) -> Result<(), Fallo> {
        let mut v = 0;
        if entrada {
            v |= PURGAR_ENTRADA;
        }
        if salida {
            v |= PURGAR_SALIDA;
        }
        if v != 0 { self.poner(usb, PURGE, v) } else { Ok(()) }
    }

    fn leer_pines(&self, usb: &Usb) -> Result<u32, Fallo> {
        self.hay_pines()?;
        let (tipo, indice, largo) = match self.parte {
            Parte::Cp2105 => (DE_INTERFAZ, self.interfaz, 1),
            Parte::Cp2108 => (DE_INTERFAZ, self.interfaz, 2),
            _ => (DE_APARATO, self.interfaz, 1),
        };
        let mut b = [0u8; 2];
        let n = usb.control_entrada(tipo, DE_FABRICANTE, LEER_LATCH, indice, &mut b[..largo])?;
        if n < largo {
            return Err(Fallo::protocolo("el chip no entregó el estado de los pines"));
        }
        Ok(u32::from(u16::from_le_bytes(b)))
    }

    fn escribir_pines(&self, usb: &Usb, mascara: u32, valores: u32) -> Result<(), Fallo> {
        self.hay_pines()?;
        let m = mascara as u16;
        let v = (valores & mascara) as u16;
        match self.parte {
            Parte::Cp2105 => {
                usb.control_salida(A_INTERFAZ, DE_FABRICANTE, ESCRIBIR_LATCH, self.interfaz, &[m as u8, v as u8])
            }
            Parte::Cp2108 => {
                let (m, v) = (m.to_le_bytes(), v.to_le_bytes());
                usb.control_salida(A_INTERFAZ, DE_FABRICANTE, ESCRIBIR_LATCH, self.interfaz, &[m[0], m[1], v[0], v[1]])
            }
            // La máscara y el valor van en el índice.
            _ => usb.control_salida(A_APARATO, DE_FABRICANTE, ESCRIBIR_LATCH, (v & 0xff) << 8 | (m & 0xff), &[]),
        }
    }
}

/// Pregunta el número de parte y arregla lo que ese chip no hace.
fn identificar(usb: &Usb, interfaz: u16) -> (Parte, bool, bool) {
    let leer = |valor: u16, b: &mut [u8]| usb.control_entrada(DE_APARATO, DE_FABRICANTE, valor, interfaz, b);
    let mut n = [0u8; 1];
    if !matches!(leer(NUMERO_DE_PARTE, &mut n), Ok(1)) {
        return (Parte::Otra, false, true);
    }
    let parte = Parte::de(n[0]);
    let mut sin_flujo = false;
    let mut sin_eventos = false;
    if parte == Parte::Cp2102 {
        // Clones: a un pedido de dos bytes contestan uno, y no tienen eventos.
        let mut dos = [0u8; 2];
        sin_eventos = matches!(leer(NUMERO_DE_PARTE, &mut dos), Ok(1));
    }
    if matches!(parte, Parte::Cp2102n(_)) {
        let mut v = [0u8; 3];
        if matches!(leer(VERSION_FW_2N, &mut v), Ok(3)) {
            sin_flujo = u32::from(v[0]) << 16 | u32::from(v[1]) << 8 | u32::from(v[2]) <= 0x01_0004;
        }
    }
    (parte, sin_flujo, sin_eventos)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let interfaz = usb::primera(&*aparato)?;
    let (entrada, salida) = usb::bulk(&interfaz)?;
    let usb = Arc::new(Usb::nuevo(aparato));
    let numero = u16::from(interfaz.numero);
    let (parte, sin_flujo, sin_eventos) = identificar(&usb, numero);
    diario.anotar(format!("{}, interfaz {}", parte.nombre(), numero));
    let chip = Cp210x {
        parte,
        interfaz: numero,
        sin_flujo,
        sin_eventos,
        lineas: Mutex::new(Lineas { flujo: Flujo::Ninguno, dtr: false, rts: false }),
        evento: Mutex::new(Evento::Datos),
    };
    let puntos = Puntos {
        entrada: entrada.direccion,
        largo_entrada: usb::largo_de_lectura(&entrada, 4096),
        salida: salida.direccion,
        estado: None,
    };
    serie::armar(usb, avisos, diario, parte.nombre(), alloc::vec![(String::from("0"), Box::new(chip) as Box<dyn Chip>, puntos)])
}
