//! Puentes serie USB de Prolific: PL2303 en todas sus versiones (H, HX, TA,
//! TB, HXD, la serie G: GC, GB, GT, GL, GE, GS, GR, GQ) y los PL2533, PL2543 y
//! PL2565 de varios puertos.
//!
//! El tipo sale del descriptor del aparato y, en dos casos, de si contesta un
//! registro. La velocidad va directa o como mantisa y exponente; los pedidos de
//! registro cambian de número en la serie G.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-pl2303.md`.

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
use controlador::buses::usb::TipoPunto;
use controlador::familias::periferico::{
    ControladorPeriferico, Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad, Periferico,
};
use controlador::{Causa, Contexto, Fallo, Regla};

/// Los de Prolific y los adaptadores que llevan un PL2303 con identificadores propios.
const IDS: [(u16, u16); 78] = [
    (0x067b, 0x2303), (0x067b, 0x04bb), (0x067b, 0x1234), (0x067b, 0xaaa2), (0x067b, 0xaaa8),
    (0x067b, 0xaaa0), (0x067b, 0x0611), (0x067b, 0x0612), (0x067b, 0x0609), (0x067b, 0x331a),
    (0x067b, 0x0307), (0x067b, 0xe1f1), (0x067b, 0x2304), (0x067b, 0x23a3), (0x067b, 0x23b3),
    (0x067b, 0x23c3), (0x067b, 0x23d3), (0x067b, 0x23e3), (0x067b, 0x23f3), (0x067b, 0x2533),
    (0x04bb, 0x0a03), (0x04bb, 0x0a0e), (0x0557, 0x2008), (0x0557, 0x2021), (0x0557, 0x2022),
    (0x0557, 0x2118), (0x0547, 0x2008), (0x056e, 0x5003), (0x056e, 0x5004), (0x0eba, 0x1080),
    (0x0eba, 0x2080), (0x0df7, 0x0620), (0x0584, 0xb000), (0x2478, 0x2008), (0x1453, 0x4026),
    (0x0731, 0x0528), (0x6189, 0x2068), (0x11f7, 0x02df), (0x11f5, 0x0001), (0x11f5, 0x0003),
    (0x11f5, 0x0004), (0x11f5, 0x0005), (0x04a5, 0x4027), (0x0745, 0x0001), (0x078b, 0x1234),
    (0x10b5, 0xac70), (0x079b, 0x0027), (0x0413, 0x2101), (0x0e55, 0x110b), (0x0731, 0x2003),
    (0x050d, 0x0257), (0x058f, 0x9720), (0x11f6, 0x2001), (0x07aa, 0x002a), (0x05ad, 0x0fba),
    (0x5372, 0x2303), (0x03f0, 0x3524), (0x03f0, 0x4349), (0x03f0, 0x0f7f), (0x03f0, 0x0183),
    (0x03f0, 0x0b39), (0x03f0, 0x4439), (0x03f0, 0x3139), (0x03f0, 0x3239), (0x03f0, 0x026b),
    (0x03f0, 0x0f9b), (0x03f0, 0x5039), (0x03f0, 0x0956), (0x04b8, 0x0521), (0x04b8, 0x0522),
    (0x054c, 0x0437), (0x11ad, 0x0001), (0x0b63, 0x6530), (0x0b63, 0x653a), (0x0b8c, 0x2303),
    (0x0caa, 0x3001), (0x04b3, 0x4016), (0x345f, 0x3020),
];
const TABLA: [Regla; IDS.len()] = reglas_de(&IDS);

controlador::modulo! {
    nombre: "ctl-periferico-pl2303",
    familia: Periferico,
    reglas: &TABLA,
    firmware: &[],
    iniciar: iniciar,
}

const SIEMENS: u16 = 0x11f5;

// Pedidos de clase a la interfaz.
const A_INTERFAZ: u8 = 0x21;
const DE_INTERFAZ: u8 = 0xa1;
const SET_LINE: u8 = 0x20;
const GET_LINE: u8 = 0x21;
const SET_CONTROL: u8 = 0x22;
const BREAK: u8 = 0x23;
/// Reinicio de la UART de los PL256x (de fabricante).
const REINICIO_256X: u8 = 0x96;

// Registros.
const HXN_REINICIO: u16 = 0x07;
const HXN_LAS_DOS_COLAS: u16 = 0x03;
const HXN_FLUJO: u16 = 0x0a;
/// Se contesta en TA y TB, y no en los G con el mismo `bcdDevice`.
const ESTADO_HX: u16 = 0x8080;
const FLUJO_256X: [u16; 4] = [0xc005, 0xd005, 0xe005, 0xf005];

// El byte de estado del punto de interrupción.
const DCD: u8 = 0x01;
const DSR: u8 = 0x02;
const CORTE_RECIBIDO: u8 = 0x04;
const RI: u8 = 0x08;
const ERROR_TRAMA: u8 = 0x10;
const ERROR_PARIDAD: u8 = 0x20;
const DESBORDE: u8 = 0x40;
const CTS: u8 = 0x80;

/// Los ritmos que se piden sin divisor.
const DIRECTOS: [u32; 25] = [
    75, 150, 300, 600, 1200, 1800, 2400, 3600, 4800, 7200, 9600, 14400, 19200, 28800, 38400, 57600,
    115_200, 230_400, 460_800, 614_400, 921_600, 1_228_800, 2_457_600, 3_000_000, 6_000_000,
];
/// 12 MHz por 32.
const BASE: u32 = 384_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tipo {
    H,
    Hx,
    Ta,
    Tb,
    Hxd,
    /// La serie G.
    Hxn,
    /// PL2533, PL2543 y PL2565.
    Mp,
}

impl Tipo {
    fn nombre(self) -> &'static str {
        match self {
            Tipo::H => "PL2303H",
            Tipo::Hx => "PL2303HX",
            Tipo::Ta => "PL2303TA",
            Tipo::Tb => "PL2303TB",
            Tipo::Hxd => "PL2303HXD",
            Tipo::Hxn => "PL2303 serie G",
            Tipo::Mp => "PL25x3/PL2565",
        }
    }

    fn maximo(self) -> u32 {
        match self {
            Tipo::H => 1_228_800,
            Tipo::Hx | Tipo::Ta => 6_000_000,
            Tipo::Tb | Tipo::Hxd | Tipo::Hxn => 12_000_000,
            Tipo::Mp => 24_000_000,
        }
    }

    fn lee(self) -> u8 {
        match self {
            Tipo::Hxn => 0x81,
            Tipo::Mp => 0x80,
            _ => 0x01,
        }
    }

    fn escribe(self) -> u8 {
        match self {
            Tipo::Hxn | Tipo::Mp => 0x80,
            _ => 0x01,
        }
    }
}

/// Los cuatro bytes de velocidad y los baudios que salen.
fn velocidad(tipo: Tipo, pedidos: u32) -> Result<([u8; 4], u32), Fallo> {
    if !(46..=tipo.maximo()).contains(&pedidos) {
        return Err(Fallo::nuevo(
            Causa::Argumento,
            format!("el {} genera hasta {} baudios, no {}", tipo.nombre(), tipo.maximo(), pedidos),
        ));
    }
    // La serie G y los de varios puertos no entienden divisores.
    if matches!(tipo, Tipo::Hxn | Tipo::Mp) || DIRECTOS.contains(&pedidos) {
        return Ok((pedidos.to_le_bytes(), pedidos));
    }
    let mut mantisa = (BASE / pedidos).max(1);
    let mut exponente = 0u32;
    if matches!(tipo, Tipo::Ta | Tipo::Tb) {
        // Mantisa de 11 bits y potencia de dos.
        while mantisa >= 2048 && exponente < 15 {
            mantisa >>= 1;
            exponente += 1;
        }
        let mantisa = mantisa.min(2047);
        let b = [
            mantisa as u8,
            ((exponente & !1) << 4 | mantisa >> 8) as u8,
            (exponente & 1) as u8,
            0x80,
        ];
        Ok((b, (BASE / mantisa) >> exponente))
    } else {
        // Mantisa de 9 bits y potencia de cuatro.
        while mantisa >= 512 && exponente < 7 {
            mantisa >>= 2;
            exponente += 1;
        }
        let mantisa = mantisa.clamp(1, 511);
        let b = [mantisa as u8, (exponente << 1 | mantisa >> 8) as u8, 0, 0x80];
        Ok((b, (BASE / mantisa) >> (exponente << 1)))
    }
}

struct Pl2303 {
    tipo: Tipo,
    interfaz: u16,
    /// Los HXD falsos no tienen corte ni contestan el formato.
    sin_corte: bool,
    /// Dónde está el byte de estado en el paquete de interrupción.
    estado_en: usize,
    entrada: u8,
    salida: u8,
    /// El último byte de estado, para contar cada cambio una vez.
    anterior: Mutex<u8>,
}

impl Pl2303 {
    fn leer_registro(&self, usb: &Usb, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        let n = usb.control_entrada(0xc0, self.tipo.lee(), registro, 0, &mut b)?;
        if n != 1 {
            return Err(Fallo::protocolo(format!("el registro {:#06x} no contestó", registro)));
        }
        Ok(b[0])
    }

    fn escribir_registro(&self, usb: &Usb, registro: u16, valor: u16) -> Result<(), Fallo> {
        usb.control_salida(0x40, self.tipo.escribe(), registro, valor, &[])
            .map_err(|f| f.en(&format!("escribir el registro {:#06x}", registro)))
    }

    /// Cambia unos bits de un registro; en los anteriores a la serie G se lee
    /// con el bit 7 puesto.
    fn cambiar_registro(&self, usb: &Usb, registro: u16, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let direccion = if matches!(self.tipo, Tipo::Hxn | Tipo::Mp) { registro } else { registro | 0x80 };
        let v = self.leer_registro(usb, direccion)? & !mascara | valor & mascara;
        self.escribir_registro(usb, registro, u16::from(v))
    }

    /// La secuencia de encendido de los anteriores a la serie G.
    fn preparar(&self, usb: &Usb) -> Result<(), Fallo> {
        if matches!(self.tipo, Tipo::Hxn | Tipo::Mp) {
            return Ok(());
        }
        // Algunos clones no contestan las lecturas; la secuencia sigue igual.
        let leer = |r: u16| {
            let _ = self.leer_registro(usb, r);
        };
        leer(0x8484);
        self.escribir_registro(usb, 0x0404, 0)?;
        leer(0x8484);
        leer(0x8383);
        leer(0x8484);
        self.escribir_registro(usb, 0x0404, 1)?;
        leer(0x8484);
        leer(0x8383);
        self.escribir_registro(usb, 0, 1)?;
        self.escribir_registro(usb, 1, 0)?;
        self.escribir_registro(usb, 2, if self.tipo == Tipo::H { 0x24 } else { 0x44 })
    }

    fn flujo(&self, usb: &Usb, flujo: Flujo) -> Result<(), Fallo> {
        match self.tipo {
            Tipo::Hxn => {
                let v = match flujo {
                    Flujo::RtsCts => 0x18,
                    Flujo::XonXoff => 0x0c,
                    _ => 0x1c,
                };
                self.cambiar_registro(usb, HXN_FLUJO, 0x1c, v)
            }
            Tipo::Mp => {
                let registro = *FLUJO_256X
                    .get(usize::from(self.interfaz))
                    .ok_or_else(|| Fallo::protocolo("un PL25x3 con más de cuatro puertos"))?;
                let v = match flujo {
                    Flujo::RtsCts => 0x03,
                    Flujo::XonXoff => 0x40,
                    _ => 0x00,
                };
                self.escribir_registro(usb, registro, v)
            }
            t => {
                let v = match flujo {
                    Flujo::RtsCts if t == Tipo::H => 0x40,
                    Flujo::RtsCts => 0x60,
                    Flujo::XonXoff => 0xc0,
                    _ => 0x00,
                };
                self.cambiar_registro(usb, 0, 0xf0, v)
            }
        }
    }
}

impl Chip for Pl2303 {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(self.tipo.nombre()),
            baudios_minimos: 75,
            baudios_maximos: self.tipo.maximo(),
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        *self.anterior.tomar() = 0;
        self.preparar(usb)?;
        match self.tipo {
            Tipo::H => {
                usb.aparato().despejar(self.entrada)?;
                usb.aparato().despejar(self.salida)
            }
            Tipo::Hxn => self.escribir_registro(usb, HXN_REINICIO, HXN_LAS_DOS_COLAS),
            Tipo::Mp => usb.control_salida(0x40, REINICIO_256X, 0, self.interfaz, &[]),
            _ => {
                self.escribir_registro(usb, 8, 0)?;
                self.escribir_registro(usb, 9, 0)
            }
        }
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.corte(usb, false);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !(5..=8).contains(&modo.bits) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bits de datos", modo.bits)));
        }
        if modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("control de flujo DTR/DSR en el PL2303"));
        }
        if modo.flujo == Flujo::XonXoff && self.tipo == Tipo::H {
            return Err(Fallo::no_soportado("XON/XOFF en el chip del PL2303H"));
        }
        let (baudios, real) = velocidad(self.tipo, modo.baudios)?;
        let mut linea = [0u8; 7];
        linea[..4].copy_from_slice(&baudios);
        // Con 5 bits, «dos paradas» de este chip son una y media.
        linea[4] = match modo.paradas {
            Paradas::Una => 0,
            Paradas::UnaYMedia => 1,
            Paradas::Dos => 2,
        };
        linea[5] = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => 1,
            Paridad::Par => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        linea[6] = modo.bits;
        usb.control_salida(A_INTERFAZ, SET_LINE, 0, self.interfaz, &linea).map_err(|f| f.en("poner el formato"))?;
        self.flujo(usb, modo.flujo)?;
        Ok(ModoSerial { baudios: real, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        usb.control_salida(A_INTERFAZ, SET_CONTROL, u16::from(dtr) | u16::from(rts) << 1, self.interfaz, &[])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        if self.sin_corte {
            return Err(Fallo::no_soportado("el corte en este clon de PL2303HXD"));
        }
        usb.control_salida(A_INTERFAZ, BREAK, if activo { 0xffff } else { 0 }, self.interfaz, &[])
    }

    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let Some(&s) = paquete.get(self.estado_en) else { return };
        let mut anterior = self.anterior.tomar();
        let nuevos = s & !*anterior;
        *anterior = s;
        recibido.lineas = Some(LineasSerie { cts: s & CTS != 0, dsr: s & DSR != 0, ri: s & RI != 0, cd: s & DCD != 0 });
        // Los errores son transitorios: cada paquete que los trae es uno.
        let e = &mut recibido.errores;
        e.cortes = e.cortes.saturating_add(u64::from(s & CORTE_RECIBIDO != 0 && nuevos & CORTE_RECIBIDO != 0));
        e.trama = e.trama.saturating_add(u64::from(s & ERROR_TRAMA != 0));
        e.paridad = e.paridad.saturating_add(u64::from(s & ERROR_PARIDAD != 0));
        e.desborde = e.desborde.saturating_add(u64::from(s & DESBORDE != 0));
    }
}

/// El tipo, por el descriptor de aparato: clase, paquete del punto 0, `bcdUSB`
/// y `bcdDevice`.
fn identificar(usb: &Usb, descriptor: &[u8]) -> Result<Tipo, Fallo> {
    let &[_, _, usb_bajo, usb_alto, clase, _, _, paquete_0, _, _, _, _, bajo, alto, ..] = descriptor else {
        return Err(Fallo::protocolo("el descriptor de aparato del PL2303 es corto"));
    };
    // Los primeros H.
    if clase == 0x02 || paquete_0 != 0x40 {
        return Ok(Tipo::H);
    }
    let usb_version = u16::from_le_bytes([usb_bajo, usb_alto]);
    let version = u16::from_le_bytes([bajo, alto]);
    let contesta_hx = || {
        let mut b = [0u8; 1];
        matches!(usb.control_entrada(0xc0, 0x01, ESTADO_HX, 0, &mut b), Ok(1))
    };
    let tipo = match (usb_version, version) {
        (0x0101 | 0x0110, 0x400) => Tipo::Hxd,
        (0x0101 | 0x0110, _) => Tipo::Hx,
        (0x0200, 0x100 | 0x105 | 0x305 | 0x400 | 0x405 | 0x505 | 0x600 | 0x605 | 0x700 | 0x705 | 0x905 | 0x1005) => Tipo::Hxn,
        (0x0200, 0x300) => {
            if contesta_hx() { Tipo::Ta } else { Tipo::Hxn }
        }
        (0x0200, 0x500) => {
            if contesta_hx() { Tipo::Tb } else { Tipo::Hxn }
        }
        (0x0200, 0x3302 | 0x3304 | 0x4302 | 0x4304 | 0x6502 | 0x6504 | 0x6506) => Tipo::Mp,
        _ => {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("un PL2303 desconocido: bcdUSB {:#06x}, bcdDevice {:#06x}", usb_version, version),
            ));
        }
    };
    Ok(tipo)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let interfaz = usb::primera(&*aparato)?;
    let (entrada, salida) = usb::bulk(&interfaz)?;
    let interrupcion = interfaz.punto(TipoPunto::Interrupcion, true).copied();
    let (fabricante, producto) = (aparato.fabricante(), aparato.producto());
    let (descriptor, _) = aparato.descriptores();
    let usb = Arc::new(Usb::nuevo(aparato));
    let tipo = identificar(&usb, &descriptor)?;
    let numero = u16::from(interfaz.numero);
    // Un HXD falso rechaza la lectura del formato.
    let sin_corte = tipo == Tipo::Hxd && {
        let mut b = [0u8; 7];
        usb.control_entrada(DE_INTERFAZ, GET_LINE, 0, numero, &mut b).is_err()
    };
    diario.anotar(format!("{}, interfaz {}{}", tipo.nombre(), numero, if sin_corte { ", clon" } else { "" }));
    if interrupcion.is_none() {
        diario.anotar(String::from("sin punto de interrupción: no se sabrán las líneas ni los errores"));
    }
    let chip = Pl2303 {
        tipo,
        interfaz: numero,
        sin_corte,
        estado_en: if fabricante == SIEMENS && matches!(producto, 1 | 3 | 4) { 0 } else { 8 },
        entrada: entrada.direccion,
        salida: salida.direccion,
        anterior: Mutex::new(0),
    };
    let puntos = Puntos {
        entrada: entrada.direccion,
        largo_entrada: usb::largo_de_lectura(&entrada, 4096),
        salida: salida.direccion,
        estado: interrupcion.map(|p| (p.direccion, usize::from(p.paquete_maximo).max(10))),
    };
    let puertos: Vec<(String, Box<dyn Chip>, Puntos)> = alloc::vec![(String::from("0"), Box::new(chip), puntos)];
    serie::armar(usb, avisos, diario, String::from(tipo.nombre()), puertos)
}
