//! Exar/MaxLinear XR21V141x, XR21B1411, XR21B142x y XR2280x. Se presentan como
//! CDC pero se programan por registros de fabricante; el primero además genera
//! la velocidad con un divisor y máscaras de reloj propias.

use alloc::string::String;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{
    Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad, Rs485,
};
use controlador::{Causa, Fallo};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    V141x,
    B142x,
    B1411,
    X2280x,
}

/// Dónde está cada registro según el tipo.
struct Mapa {
    ancho_16: bool,
    a_interfaz: bool,
    poner: u8,
    leer: u8,
    encender: u16,
    flujo: u16,
    xon: u16,
    xoff: u16,
    corte: u16,
    modo_patas: u16,
    direccion_patas: u16,
    patas_poner: u16,
    patas_quitar: u16,
    patas_estado: u16,
    vaciar_salida: u16,
    vaciar_entrada: u16,
    propio: u16,
}

const fn mapa(tipo: Tipo) -> Mapa {
    let (ancho_16, a_interfaz, poner, leer, base, vaciar_salida, vaciar_entrada, propio) = match tipo {
        Tipo::V141x => (false, false, 0x00, 0x01, 0, 0, 0, 0),
        Tipo::B142x => (true, true, 0x00, 0x00, 0x00, 0x40, 0x43, 0x60),
        Tipo::B1411 => (true, false, 0x00, 0x01, 0xc00, 0xc80, 0xcc0, 0x20d),
        Tipo::X2280x => (true, false, 0x05, 0x05, 0x40, 0x60, 0x63, 0x81),
    };
    match tipo {
        Tipo::V141x => Mapa {
            ancho_16,
            a_interfaz,
            poner,
            leer,
            encender: 0x03,
            flujo: 0x0c,
            xon: 0x10,
            xoff: 0x11,
            corte: 0x14,
            modo_patas: 0x1a,
            direccion_patas: 0x1b,
            patas_poner: 0x1d,
            patas_quitar: 0x1e,
            patas_estado: 0x1f,
            vaciar_salida,
            vaciar_entrada,
            propio,
        },
        _ => Mapa {
            ancho_16,
            a_interfaz,
            poner,
            leer,
            encender: base,
            flujo: base + 0x06,
            xon: base + 0x07,
            xoff: base + 0x08,
            corte: base + 0x0a,
            modo_patas: base + 0x0c,
            direccion_patas: base + 0x0d,
            patas_poner: base + 0x0e,
            patas_quitar: base + 0x0f,
            patas_estado: base + 0x10,
            vaciar_salida,
            vaciar_entrada,
            propio,
        },
    }
}

// Registros solo del XR21V141x: su bloque de UART.
const DIVISOR_0: u16 = 0x04;
const FORMATO: u16 = 0x0b;
// Y su bloque de administración (canal 4), indexado por canal.
const BLOQUE_ADMIN: u8 = 4;
const COLAS_ENCENDER: u16 = 0x10;
const COLA_ENTRADA_REINICIAR: u16 = 0x18;
const COLA_SALIDA_REINICIAR: u16 = 0x1c;

// Patas: las líneas van negadas.
const P_RI: u16 = 1 << 0;
const P_CD: u16 = 1 << 1;
const P_DSR: u16 = 1 << 2;
const P_DTR: u16 = 1 << 3;
const P_CTS: u16 = 1 << 4;
const P_RTS: u16 = 1 << 5;

const MODO_RTS_CTS: u16 = 0x1;
const MODO_RS485: u16 = 0x3;
const MODO_RS485_ALTO: u16 = 0x8;
const MODO_AVISOS: u16 = 0x100 | 0x200;

const RELOJ: u32 = 48_000_000;
/// Las máscaras de reloj del XR21V141x, por la fracción de divisor en 32 avos:
/// `(enviar, recibir con divisor par, recibir con divisor impar)`.
const MASCARAS: [(u16, u16, u16); 32] = [
    (0x000, 0x000, 0x000), (0x000, 0x000, 0x000), (0x100, 0x000, 0x100), (0x020, 0x400, 0x020),
    (0x010, 0x100, 0x010), (0x208, 0x040, 0x208), (0x104, 0x820, 0x108), (0x844, 0x210, 0x884),
    (0x444, 0x110, 0x444), (0x122, 0x888, 0x224), (0x912, 0x448, 0x924), (0x492, 0x248, 0x492),
    (0x252, 0x928, 0x292), (0x94a, 0x4a4, 0xa52), (0x52a, 0xaa4, 0x54a), (0xaaa, 0x954, 0x4aa),
    (0xaaa, 0x554, 0xaaa), (0x555, 0xad4, 0x5aa), (0xb55, 0xab4, 0x55a), (0x6b5, 0x5ac, 0xb56),
    (0x5b5, 0xd6c, 0x6d6), (0xb6d, 0xb6a, 0xdb6), (0x76d, 0x6da, 0xbb6), (0xedd, 0xdda, 0x76e),
    (0xddd, 0xbba, 0xeee), (0x7bb, 0xf7a, 0xdde), (0xf7b, 0xef6, 0x7de), (0xdf7, 0xbf6, 0xf7e),
    (0x7f7, 0xfee, 0xefe), (0xfdf, 0xfbe, 0x7fe), (0xf7f, 0xefe, 0xffe), (0xfff, 0xffe, 0xffd),
];

struct Estado {
    flujo: Flujo,
    rs485: Option<Rs485>,
}

pub struct Exar {
    tipo: Tipo,
    canal: u8,
    interfaz: u16,
    estado: Mutex<Estado>,
}

impl Exar {
    pub fn tipo_de(producto: u16) -> Option<Tipo> {
        Some(match producto {
            0x1400..=0x1403 => Tipo::X2280x,
            0x1410 | 0x1412 | 0x1414 => Tipo::V141x,
            0x1411 => Tipo::B1411,
            0x1420 | 0x1422 | 0x1424 => Tipo::B142x,
            _ => return None,
        })
    }

    pub fn nuevo(tipo: Tipo, interfaz: u8) -> Exar {
        let canal = if tipo == Tipo::V141x { interfaz / 2 } else { interfaz };
        Exar { tipo, canal, interfaz: u16::from(interfaz), estado: Mutex::new(Estado { flujo: Flujo::Ninguno, rs485: None }) }
    }

    fn poner_en(&self, usb: &Usb, bloque: u8, registro: u16, valor: u16) -> Result<(), Fallo> {
        let m = mapa(self.tipo);
        let tipo = if m.a_interfaz { 0x41 } else { 0x40 };
        usb.control_salida(tipo, m.poner, valor, u16::from(bloque) << 8 | registro, &[])
    }

    fn poner(&self, usb: &Usb, registro: u16, valor: u16) -> Result<(), Fallo> {
        self.poner_en(usb, self.canal, registro, valor)
    }

    fn leer(&self, usb: &Usb, registro: u16) -> Result<u16, Fallo> {
        let m = mapa(self.tipo);
        let tipo = if m.a_interfaz { 0xc1 } else { 0xc0 };
        let largo = if m.ancho_16 { 2 } else { 1 };
        let mut b = [0u8; 2];
        let indice = u16::from(self.canal) << 8 | registro;
        if usb.control_entrada(tipo, m.leer, 0, indice, &mut b[..largo])? != largo {
            return Err(Fallo::protocolo("el XR21 no contestó un registro"));
        }
        Ok(u16::from_le_bytes(b))
    }

    /// El registro de administración del canal (solo V141x).
    fn administrar(&self, usb: &Usb, registro: u16, valor: u16) -> Result<(), Fallo> {
        self.poner_en(usb, BLOQUE_ADMIN, registro + u16::from(self.canal), valor)
    }

    fn encender(&self, usb: &Usb) -> Result<(), Fallo> {
        let m = mapa(self.tipo);
        if self.tipo == Tipo::V141x {
            self.administrar(usb, COLAS_ENCENDER, 1)?;
            self.poner(usb, m.encender, 3)?;
            self.administrar(usb, COLAS_ENCENDER, 3)
        } else {
            self.poner(usb, m.encender, 3)
        }
    }

    fn apagar(&self, usb: &Usb) -> Result<(), Fallo> {
        self.poner(usb, mapa(self.tipo).encender, 0)?;
        if self.tipo == Tipo::V141x {
            self.administrar(usb, COLAS_ENCENDER, 0)?;
        }
        Ok(())
    }

    /// Flujo y uso de las patas, con la UART detenida.
    fn programar_flujo(&self, usb: &Usb, estado: &Estado) -> Result<(), Fallo> {
        let m = mapa(self.tipo);
        let mut modo = if m.propio != 0 && self.tipo == Tipo::B142x { MODO_AVISOS } else { 0 };
        let mut flujo = 0;
        if let Some(r) = estado.rs485 {
            modo |= MODO_RS485;
            if !r.rts_al_enviar {
                modo |= MODO_RS485_ALTO;
            }
        } else if estado.flujo == Flujo::RtsCts {
            modo |= MODO_RTS_CTS;
            flujo = 1;
        }
        if estado.rs485.is_none() && estado.flujo == Flujo::XonXoff {
            self.poner(usb, m.xon, 0x11)?;
            self.poner(usb, m.xoff, 0x13)?;
            flujo = 2;
        }
        self.poner(usb, m.flujo, flujo)?;
        self.poner(usb, m.modo_patas, modo)
    }

    /// Divisor y máscaras del XR21V141x.
    fn velocidad_141x(&self, usb: &Usb, baudios: u32) -> Result<(), Fallo> {
        let divisor = RELOJ / baudios;
        let indice = ((32u64 * u64::from(RELOJ)) / u64::from(baudios)) as usize & 0x1f;
        let (enviar, par, impar) = MASCARAS[indice];
        let recibir = if divisor & 1 != 0 { impar } else { par };
        let bytes = [
            divisor as u8,
            (divisor >> 8) as u8,
            (divisor >> 16) as u8,
            enviar as u8,
            (enviar >> 8) as u8,
            recibir as u8,
            (recibir >> 8) as u8,
        ];
        // Siete registros seguidos desde el primero del divisor.
        for (i, v) in bytes.into_iter().enumerate() {
            self.poner(usb, DIVISOR_0 + i as u16, u16::from(v))?;
        }
        Ok(())
    }
}

impl Chip for Exar {
    fn info(&self) -> InfoSerie {
        let nombre = match self.tipo {
            Tipo::V141x => "XR21V141x",
            Tipo::B142x => "XR21B142x",
            Tipo::B1411 => "XR21B1411",
            Tipo::X2280x => "XR2280x",
        };
        InfoSerie {
            chip: String::from(nombre),
            baudios_minimos: 46,
            baudios_maximos: RELOJ,
            rs485: true,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        let m = mapa(self.tipo);
        if m.propio != 0 {
            self.poner(usb, m.propio, 1)?;
        }
        // DTR y RTS como salidas, apagadas.
        self.poner(usb, m.direccion_patas, P_DTR | P_RTS)?;
        self.poner(usb, m.patas_poner, P_DTR | P_RTS)?;
        self.vaciar(usb, true, true)?;
        self.encender(usb)
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.apagar(usb);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let cinco_y_seis = self.tipo == Tipo::B142x;
        if !matches!(modo.bits, 7 | 8) && !(cinco_y_seis && matches!(modo.bits, 5 | 6)) {
            return Err(Fallo::no_soportado("ese número de bits en este XR21"));
        }
        if modo.paradas == Paradas::UnaYMedia {
            return Err(Fallo::no_soportado("una parada y media en el XR21"));
        }
        if modo.flujo == Flujo::DtrDsr {
            return Err(Fallo::no_soportado("control de flujo DTR/DSR en el XR21"));
        }
        if !(46..=RELOJ).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "el XR21 genera de 46 a 48000000 baudios"));
        }
        let paridad: u8 = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => 1,
            Paridad::Par => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        let mut e = self.estado.tomar();
        self.apagar(usb)?;
        let puesto = (|| -> Result<(), Fallo> {
            if self.tipo == Tipo::V141x {
                self.velocidad_141x(usb, modo.baudios)?;
                let v = modo.bits | paridad << 4 | u8::from(modo.paradas == Paradas::Dos) << 7;
                self.poner(usb, FORMATO, u16::from(v))?;
            } else {
                let mut c = [0u8; 7];
                c[..4].copy_from_slice(&modo.baudios.to_le_bytes());
                c[4] = if modo.paradas == Paradas::Dos { 2 } else { 0 };
                c[5] = paridad;
                c[6] = modo.bits;
                usb.control_salida(0x21, 0x20, 0, self.interfaz, &c)?;
            }
            e.flujo = modo.flujo;
            self.programar_flujo(usb, &e)
        })();
        // La UART vuelve a quedar encendida también si algo falló.
        self.encender(usb)?;
        puesto?;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let m = mapa(self.tipo);
        let activas = if dtr { P_DTR } else { 0 } | if rts { P_RTS } else { 0 };
        let apagadas = (P_DTR | P_RTS) & !activas;
        // Negadas: quitar la pata activa la línea.
        if activas != 0 {
            self.poner(usb, m.patas_quitar, activas)?;
        }
        if apagadas != 0 {
            self.poner(usb, m.patas_poner, apagadas)?;
        }
        Ok(())
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let todo = if mapa(self.tipo).ancho_16 { 0xffff } else { 0xff };
        self.poner(usb, mapa(self.tipo).corte, if activo { todo } else { 0 })
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let p = !self.leer(usb, mapa(self.tipo).patas_estado)?;
        Ok(LineasSerie { cts: p & P_CTS != 0, dsr: p & P_DSR != 0, ri: p & P_RI != 0, cd: p & P_CD != 0 })
    }

    fn vaciar(&self, usb: &Usb, entrada: bool, salida: bool) -> Result<(), Fallo> {
        let m = mapa(self.tipo);
        if salida {
            if self.tipo == Tipo::V141x {
                self.administrar(usb, COLA_SALIDA_REINICIAR, 1)?;
            } else {
                self.poner(usb, m.vaciar_salida, 1)?;
            }
        }
        if entrada {
            if self.tipo == Tipo::V141x {
                self.administrar(usb, COLA_ENTRADA_REINICIAR, 1)?;
            } else {
                self.poner(usb, m.vaciar_entrada, 1)?;
            }
        }
        Ok(())
    }

    fn rs485(&self, usb: &Usb, modo: Option<Rs485>) -> Result<(), Fallo> {
        if modo.is_some_and(|r| r.antes_ms != 0 || r.despues_ms != 0 || r.recibir_al_enviar) {
            return Err(Fallo::no_soportado("esperas o recibir lo enviado en el RS-485 del XR21"));
        }
        let mut e = self.estado.tomar();
        e.rs485 = modo;
        self.apagar(usb)?;
        let puesto = self.programar_flujo(usb, &e);
        self.encender(usb)?;
        puesto
    }
}
