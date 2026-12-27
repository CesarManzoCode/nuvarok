//! Puentes serie USB de WCH: la familia CH340/CH341 (un canal, registros de
//! fabricante) y la familia CH342, CH343, CH344, CH347, CH910x, CH9111, CH9114,
//! CH346 y CH9433 (uno a cuatro canales, cada uno una función CDC o de
//! fabricante).
//!
//! Las dos se programan con pedidos de control propios; la segunda se identifica
//! por el producto USB y lo que contesta al pedido de versión.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-ch34x.md`.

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
use comun_periferico::usb::{self, Usb};
use controlador::buses::usb::{Interfaz, Punto, TipoPunto};
use controlador::familias::periferico::{
    ControladorPeriferico, Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad, Periferico,
};
use controlador::{Causa, Contexto, Fallo, Regla, espera};

const WCH: u16 = 0x1a86;

controlador::modulo! {
    nombre: "ctl-periferico-ch34x",
    familia: Periferico,
    reglas: &[
        // CH340 y CH341.
        Regla::usb(WCH, 0x5523),
        Regla::usb(WCH, 0x7522),
        Regla::usb(WCH, 0x7523),
        Regla::usb(0x2184, 0x0057),
        Regla::usb(0x4348, 0x5523),
        Regla::usb(0x9986, 0x7523),
        // Los demás. En los que traen además SPI, I²C o JTAG, solo sus UART.
        Regla::usb(WCH, 0x55d2),
        Regla::usb(WCH, 0x55d3),
        Regla::usb(WCH, 0x55d4),
        Regla::usb(WCH, 0x55d5),
        Regla::usb(WCH, 0x55d6),
        Regla::usb(WCH, 0x55d7),
        Regla::usb(WCH, 0x55d8),
        Regla::usb(WCH, 0x55da),
        Regla::usb(WCH, 0x55db).numero_interfaz(0),
        Regla::usb(WCH, 0x55dd).numero_interfaz(0),
        Regla::usb(WCH, 0x55de).numero_interfaz(0),
        Regla::usb(WCH, 0x55de).numero_interfaz(2),
        Regla::usb(WCH, 0x55df),
        Regla::usb(WCH, 0x55e7).numero_interfaz(0),
        Regla::usb(WCH, 0x55e8),
        Regla::usb(WCH, 0x55e9),
        Regla::usb(WCH, 0x55ea),
        Regla::usb(WCH, 0x55eb).numero_interfaz(0),
        Regla::usb(WCH, 0x55ec),
        Regla::usb(WCH, 0x55ef),
        Regla::usb(WCH, 0x5610).numero_interfaz(1),
    ],
    firmware: &[],
    iniciar: iniciar,
}

// ---------------------------------------------------------------- CH340/CH341

const LEER_VERSION: u8 = 0x5f;
const ESCRIBIR_REGISTRO: u8 = 0x9a;
const LEER_REGISTRO: u8 = 0x95;
const INICIAR_SERIE: u8 = 0xa1;
const LINEAS_DE_SALIDA: u8 = 0xa4;

const REG_CORTE: u16 = 0x05;
/// El registro de corte en el byte bajo y el de formato (0x18) en el alto.
const REG_CORTE_Y_FORMATO: u16 = 0x1805;
const REG_PREESCALA_Y_DIVISOR: u16 = 0x1312;
const REG_LCR: u16 = 0x2518;
const REG_FLUJO: u16 = 0x2727;
const REG_ESTADO: u16 = 0x0706;

const LCR_RECIBIR: u8 = 0x80;
const LCR_ENVIAR: u8 = 0x40;
const LCR_MARCA_O_ESPACIO: u8 = 0x20;
const LCR_PAR: u8 = 0x10;
const LCR_CON_PARIDAD: u8 = 0x08;
const LCR_DOS_PARADAS: u8 = 0x04;

const BIT_DTR: u8 = 1 << 5;
const BIT_RTS: u8 = 1 << 6;

const CTS: u8 = 0x01;
const DSR: u8 = 0x02;
const RI: u8 = 0x04;
const DCD: u8 = 0x08;

const RELOJ: u64 = 48_000_000;
const MINIMO_341: u32 = 46;
const MAXIMO_341: u32 = 3_000_000;

/// El valor de los registros de preescala y divisor, y los baudios que salen:
/// `48 MHz / (2^(12 - 3·ps - fact) · div)`.
fn divisor_341(baudios: u32, limitado: bool) -> Result<(u16, u32), Fallo> {
    let b = u64::from(baudios.clamp(MINIMO_341, MAXIMO_341));
    let base = |ps: u32, fact: u32| 1u64 << (12 - 3 * ps - fact);
    let ps = (0..4u32).rev().find(|ps| b > RELOJ / (base(*ps, 1) * 512));
    let Some(ps) = ps else {
        return Err(Fallo::nuevo(Causa::Argumento, format!("{} baudios no se pueden generar", baudios)));
    };
    let mut fact = 1u32;
    let mut reloj = base(ps, fact);
    let mut div = RELOJ / (reloj * b);
    if !(9..=255).contains(&div) || (ps < 3 && limitado) {
        div /= 2;
        reloj *= 2;
        fact = 0;
    }
    if div < 2 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("{} baudios no se pueden generar", baudios)));
    }
    let en_16 = |d: u64| 16 * RELOJ / (reloj * d);
    if en_16(div).saturating_sub(16 * b) >= (16 * b).saturating_sub(en_16(div + 1)) {
        div += 1;
    }
    // Con divisor par, el reloj base bajo tolera más error al recibir.
    if fact == 1 && div % 2 == 0 {
        div /= 2;
        reloj *= 2;
        fact = 0;
    }
    let valor = ((0x100 - div.min(0x100)) as u16) << 8 | (fact as u16) << 2 | ps as u16;
    Ok((valor, (RELOJ / (reloj * div)) as u32))
}

struct Estado341 {
    mcr: u8,
    lcr: u8,
    baudios: u32,
}

struct Ch341 {
    version: u8,
    /// Los que no tienen corte verdadero tampoco tienen toda la preescala.
    limitado: bool,
    salida: u8,
    estado: Mutex<Estado341>,
}

impl Ch341 {
    fn registro(&self, usb: &Usb, registro: u16, valor: u16) -> Result<(), Fallo> {
        usb.fabricante_salida(ESCRIBIR_REGISTRO, registro, valor, &[])
    }

    /// Velocidad y formato.
    fn programar(&self, usb: &Usb, baudios: u32, lcr: u8) -> Result<u32, Fallo> {
        let (mut valor, real) = divisor_341(baudios, self.limitado)?;
        // Sin este bit el CH341A junta 32 bytes antes de entregar; la versión
        // 0x27 lo tiene al revés.
        if self.version > 0x27 {
            valor |= 0x80;
        }
        self.registro(usb, REG_PREESCALA_Y_DIVISOR, valor)?;
        // Antes de la versión 0x30 el formato va en otros registros.
        if self.version >= 0x30 {
            self.registro(usb, REG_LCR, u16::from(lcr))?;
        }
        Ok(real)
    }
}

impl Chip for Ch341 {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: format!("CH340/CH341 versión {:#04x}", self.version),
            baudios_minimos: MINIMO_341,
            baudios_maximos: MAXIMO_341,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        usb.fabricante_salida(INICIAR_SERIE, 0, 0, &[])
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let mut lcr = LCR_RECIBIR | LCR_ENVIAR;
        lcr |= match modo.bits {
            5..=8 => modo.bits - 5,
            n => return Err(Fallo::nuevo(Causa::Argumento, format!("{} bits de datos", n))),
        };
        lcr |= match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => LCR_CON_PARIDAD,
            Paridad::Par => LCR_CON_PARIDAD | LCR_PAR,
            Paridad::Marca => LCR_CON_PARIDAD | LCR_MARCA_O_ESPACIO,
            Paridad::Espacio => LCR_CON_PARIDAD | LCR_MARCA_O_ESPACIO | LCR_PAR,
        };
        match modo.paradas {
            Paradas::Una => {}
            Paradas::Dos => lcr |= LCR_DOS_PARADAS,
            Paradas::UnaYMedia => return Err(Fallo::no_soportado("una parada y media en el CH34x")),
        }
        if self.version < 0x30 && lcr != LCR_RECIBIR | LCR_ENVIAR | 0x03 {
            return Err(Fallo::no_soportado("otro formato que 8N1 en un CH34x anterior a la versión 0x30"));
        }
        let flujo: u16 = match modo.flujo {
            Flujo::Ninguno => 0x0000,
            Flujo::RtsCts => 0x0101,
            _ => return Err(Fallo::no_soportado("control de flujo que no sea RTS/CTS en el CH34x")),
        };
        let real = self.programar(usb, modo.baudios, lcr)?;
        self.registro(usb, REG_FLUJO, flujo)?;
        let mut e = self.estado.tomar();
        e.lcr = lcr;
        e.baudios = modo.baudios;
        Ok(ModoSerial { baudios: real, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut e = self.estado.tomar();
        e.mcr = if dtr { BIT_DTR } else { 0 } | if rts { BIT_RTS } else { 0 };
        // Las líneas van negadas.
        usb.fabricante_salida(LINEAS_DE_SALIDA, !u16::from(e.mcr), 0, &[])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        if !self.limitado {
            let mut b = [0u8; 2];
            usb.fabricante_exacto(LEER_REGISTRO, REG_CORTE_Y_FORMATO, 0, &mut b)?;
            if activo {
                b[0] &= !0x01;
                b[1] &= !LCR_ENVIAR;
            } else {
                b[0] |= 0x01;
                b[1] |= LCR_ENVIAR;
            }
            return self.registro(usb, REG_CORTE_Y_FORMATO, u16::from_le_bytes(b));
        }
        // Sin corte en el chip: un byte nulo a la velocidad más baja deja la
        // línea baja casi un quinto de segundo.
        let (lcr, baudios) = {
            let e = self.estado.tomar();
            (e.lcr, e.baudios)
        };
        if activo {
            self.programar(usb, MINIMO_341, LCR_RECIBIR | LCR_ENVIAR | 0x03)?;
            usb.aparato().escribir(self.salida, &[0], 1000)?;
            espera::pausa_ms(240);
            Ok(())
        } else {
            self.programar(usb, baudios, lcr).map(|_| ())
        }
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        let mut b = [0u8; 2];
        usb.fabricante_exacto(LEER_REGISTRO, REG_ESTADO, 0, &mut b)?;
        let m = !b[0];
        Ok(LineasSerie { cts: m & CTS != 0, dsr: m & DSR != 0, ri: m & RI != 0, cd: m & DCD != 0 })
    }
}

// ------------------------------------------------------------- CH342 y demás

// Pedidos; los canales 2 y 3 suman 0x10.
const FORMATO: u8 = 0xa1;
const LINEAS: u8 = 0xa4;
const CORTE: u8 = 0xa8;
const RELOJ_DE_UART: u8 = 0xc0;
const ENCENDER_UART: u8 = 0xc1;

const L_PARIDAD_IMPAR: u8 = 0x08;
const L_PARIDAD_PAR: u8 = 0x18;
const L_PARIDAD_MARCA: u8 = 0x28;
const L_PARIDAD_ESPACIO: u8 = 0x38;
const L_DOS_PARADAS: u8 = 0x04;
const L_ENVIAR: u8 = 0x40;
const L_RECIBIR: u8 = 0x80;
/// Se cambian velocidad, formato y temporizador.
const CAMBIAR_TODO: u16 = 0x80 | 0x04 | 0x08;

const C_DTR: u8 = 0x20;
const C_RTS: u8 = 0x40;
const C_FLUJO_AUTOMATICO: u8 = 0x80;

// El paquete de estado.
const E_CORTE: u8 = 0x01;
const E_DESBORDE: u8 = 0x02;
const E_PARIDAD: u8 = 0x04;
const E_LINEAS: u8 = 0x08;
const E_TRAMA: u8 = 0x44;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modelo {
    Ch342,
    Ch343,
    Ch344L,
    Ch344LV2,
    Ch344Q,
    Ch347,
    Ch9101,
    Ch9102,
    Ch9103,
    Ch9104,
    Ch9143,
    Ch339,
    Ch9111,
    Ch9114,
    Ch346,
    /// El CH346 en modo 2, con dos UART que hay que encender.
    Ch346Dos,
    Ch9105,
    Ch9433,
}

impl Modelo {
    fn nombre(self) -> &'static str {
        match self {
            Modelo::Ch342 => "CH342",
            Modelo::Ch343 => "CH343",
            Modelo::Ch344L | Modelo::Ch344LV2 => "CH344L",
            Modelo::Ch344Q => "CH344Q",
            Modelo::Ch347 => "CH347",
            Modelo::Ch9101 => "CH9101",
            Modelo::Ch9102 => "CH9102",
            Modelo::Ch9103 => "CH9103",
            Modelo::Ch9104 => "CH9104",
            Modelo::Ch9143 => "CH9143",
            Modelo::Ch339 => "CH339",
            Modelo::Ch9111 => "CH9111",
            Modelo::Ch9114 => "CH9114",
            Modelo::Ch346 | Modelo::Ch346Dos => "CH346",
            Modelo::Ch9105 => "CH9105",
            Modelo::Ch9433 => "CH9433",
        }
    }

    fn de(producto: u16, version: &[u8; 8]) -> Option<Modelo> {
        Some(match producto {
            0x55d2 => Modelo::Ch342,
            0x55d3 => Modelo::Ch343,
            0x55d4 => Modelo::Ch9102,
            0x55d5 => match (version[1], version[0] & 0xf0) {
                (0xc0, 0x40) => Modelo::Ch344L,
                (0xc0, _) => Modelo::Ch344LV2,
                _ => Modelo::Ch344Q,
            },
            0x55d6 => Modelo::Ch9143,
            0x55d7 => Modelo::Ch9103,
            0x55d8 => Modelo::Ch9101,
            0x55da | 0x55db | 0x55dd | 0x55de => Modelo::Ch347,
            0x55df => Modelo::Ch9104,
            0x55e7 => Modelo::Ch339,
            0x55e8 => Modelo::Ch9114,
            0x55e9 | 0x55ea => Modelo::Ch9111,
            0x55eb => Modelo::Ch346,
            0x55ec => Modelo::Ch346Dos,
            0x55ef => Modelo::Ch9105,
            0x5610 => Modelo::Ch9433,
            _ => return None,
        })
    }

    /// Los chips de la segunda generación: el canal va dentro del corte y del
    /// estado.
    fn nuevo(self) -> bool {
        !matches!(self, Modelo::Ch342 | Modelo::Ch343 | Modelo::Ch9101 | Modelo::Ch9102 | Modelo::Ch9103 | Modelo::Ch9143)
    }

    fn hay_que_encender(self) -> bool {
        matches!(self, Modelo::Ch9114 | Modelo::Ch346Dos)
    }

    /// Hasta dónde llega lo que se puede pedir.
    fn maximo(self) -> u32 {
        match self {
            Modelo::Ch9111 | Modelo::Ch9114 | Modelo::Ch346 | Modelo::Ch346Dos => 13_000_000,
            Modelo::Ch344Q | Modelo::Ch347 | Modelo::Ch9105 | Modelo::Ch9433 => 13_000_000,
            _ => 6_000_000,
        }
    }

    /// Los dos números que describen la velocidad en el pedido, y la que sale.
    fn velocidad(self, baudios: u32) -> Result<(u8, u8, u32), Fallo> {
        let malo = || Fallo::nuevo(Causa::Argumento, format!("el {} no genera {} baudios", self.nombre(), baudios));
        if !(50..=self.maximo()).contains(&baudios) {
            return Err(malo());
        }
        let alto = matches!(self, Modelo::Ch9111 | Modelo::Ch9114 | Modelo::Ch346 | Modelo::Ch346Dos)
            && baudios >= 2_000_000;
        let medio = matches!(self, Modelo::Ch344Q | Modelo::Ch347 | Modelo::Ch9105 | Modelo::Ch9433) && baudios > 358_400;
        if alto || medio {
            // En pasos de 200 baudios, hasta donde caben en dos bytes.
            let v = u16::try_from(baudios / 200).map_err(|_| malo())?;
            return Ok((v as u8, (v >> 8) as u8, u32::from(v) * 200));
        }
        let b = u64::from(baudios);
        let (escala, reloj): (u8, u64) = match baudios {
            6_000_000 | 4_000_000 | 2_400_000 | 921_600 | 307_200 | 256_000 => (7, 12_000_000),
            _ if b > 6_000_000 / 255 => (3, 6_000_000),
            _ if b > 750_000 / 255 => (2, 750_000),
            _ if b > 93_750 / 255 => (1, 93_750),
            _ => (0, 11_719),
        };
        let mut a = reloj / b;
        if a == 0 || a >= 0xff {
            return Err(malo());
        }
        if (reloj / a).saturating_sub(b) > b.saturating_sub(reloj / (a + 1)) {
            a += 1;
        }
        Ok(((256 - a) as u8, escala, (reloj / a) as u32))
    }
}

struct Estado343 {
    control: u8,
}

struct Ch343 {
    modelo: Modelo,
    /// El canal dentro del chip.
    canal: u8,
    estado: Mutex<Estado343>,
}

impl Ch343 {
    fn pedido(&self, base: u8) -> u8 {
        if self.canal <= 1 { base + self.canal } else { base + 0x10 + (self.canal - 2) }
    }

    fn encender(&self, usb: &Usb, si: bool) -> Result<(), Fallo> {
        let valor = if si { 0x01 } else { 0x02 };
        usb.fabricante_salida(ENCENDER_UART, valor | u16::from(self.canal) << 8, 0, &[])
    }

    /// En los CH9114 y CH346 de dos canales, el reloj de la UART se elige al
    /// encenderla: si no sirve para la velocidad, se apaga y se enciende.
    fn revisar_reloj(&self, usb: &Usb, baudios: u32) -> Result<(), Fallo> {
        for intento in 0..2 {
            let mut b = [0u8; 8];
            usb.fabricante_entrada(RELOJ_DE_UART, 0x01, 0, &mut b)?;
            let reloj = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let tope = match reloj {
                120_000_000 => 15_000_000,
                96_000_000 => 12_000_000,
                80_000_000 => 10_000_000,
                _ => return Ok(()),
            };
            if b[4] != 0 || baudios <= 1_000_000 || tope % baudios == 0 {
                return Ok(());
            }
            if intento == 0 {
                self.encender(usb, false)?;
                self.encender(usb, true)?;
            }
        }
        Err(Fallo::nuevo(Causa::Argumento, format!("el reloj del {} no da {} baudios exactos", self.modelo.nombre(), baudios)))
    }
}

impl Chip for Ch343 {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: format!("{} canal {}", self.modelo.nombre(), self.canal),
            baudios_minimos: 50,
            baudios_maximos: self.modelo.maximo(),
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        if self.modelo.hay_que_encender() {
            self.encender(usb, true)?;
        }
        Ok(())
    }

    fn cerrar(&self, usb: &Usb) {
        if self.modelo.hay_que_encender() {
            let _ = self.encender(usb, false);
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let mut formato = L_ENVIAR | L_RECIBIR;
        formato |= match modo.bits {
            5..=8 => modo.bits - 5,
            n => return Err(Fallo::nuevo(Causa::Argumento, format!("{} bits de datos", n))),
        };
        formato |= match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => L_PARIDAD_IMPAR,
            Paridad::Par => L_PARIDAD_PAR,
            Paridad::Marca => L_PARIDAD_MARCA,
            Paridad::Espacio => L_PARIDAD_ESPACIO,
        };
        match modo.paradas {
            Paradas::Una => {}
            Paradas::Dos => formato |= L_DOS_PARADAS,
            Paradas::UnaYMedia => return Err(Fallo::no_soportado("una parada y media en el CH343")),
        }
        if !matches!(modo.flujo, Flujo::Ninguno | Flujo::RtsCts) {
            return Err(Fallo::no_soportado("control de flujo que no sea RTS/CTS en el CH343"));
        }
        let (fct, dvs, real) = self.modelo.velocidad(modo.baudios)?;
        if self.modelo.hay_que_encender() {
            self.revisar_reloj(usb, modo.baudios)?;
        }
        usb.fabricante_salida(
            self.pedido(FORMATO),
            CAMBIAR_TODO | u16::from(formato) << 8,
            u16::from_le_bytes([dvs, fct]),
            &[],
        )?;
        let mut e = self.estado.tomar();
        if modo.flujo == Flujo::RtsCts {
            e.control |= C_FLUJO_AUTOMATICO | C_RTS;
        } else {
            e.control &= !C_FLUJO_AUTOMATICO;
        }
        usb.fabricante_salida(self.pedido(LINEAS), !u16::from(e.control), 0, &[])?;
        Ok(ModoSerial { baudios: real, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut e = self.estado.tomar();
        e.control &= !(C_DTR | C_RTS);
        if dtr {
            e.control |= C_DTR;
        }
        if rts {
            e.control |= C_RTS;
        }
        usb.fabricante_salida(self.pedido(LINEAS), !u16::from(e.control), 0, &[])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let (valor, indice) = if self.modelo.nuevo() {
            (u16::from_le_bytes([self.canal, u8::from(activo)]), 0)
        } else {
            let v: u16 = if activo { 0x80 } else { 0x90 };
            if self.canal == 0 { (v, 0) } else { (0, v) }
        };
        usb.fabricante_salida(CORTE, valor, indice, &[])
    }

    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        if paquete.len() < 4 {
            return;
        }
        let tipo = match self.modelo {
            Modelo::Ch344L if paquete[0] != 0 => return,
            m if m.nuevo() => paquete[1],
            _ => paquete[0],
        };
        if tipo & E_LINEAS != 0 {
            let mut m = !paquete[paquete.len() - 1] & 0x0f;
            if matches!(self.modelo, Modelo::Ch344L | Modelo::Ch344LV2) {
                m &= CTS;
            }
            recibido.lineas = Some(LineasSerie { cts: m & CTS != 0, dsr: m & DSR != 0, ri: m & RI != 0, cd: m & DCD != 0 });
        }
        let e = &mut recibido.errores;
        e.cortes = e.cortes.saturating_add(u64::from(tipo & E_CORTE != 0));
        e.desborde = e.desborde.saturating_add(u64::from(tipo & E_DESBORDE != 0));
        if tipo & E_TRAMA == E_TRAMA {
            e.trama = e.trama.saturating_add(1);
        } else if tipo & E_PARIDAD != 0 {
            e.paridad = e.paridad.saturating_add(1);
        }
    }
}

// ----------------------------------------------------------------------------

/// El primer punto de ese tipo y sentido entre las interfaces de la función.
fn punto(interfaces: &[Interfaz], tipo: TipoPunto, entrada: bool) -> Option<Punto> {
    interfaces.iter().filter(|i| i.alternativa == 0).find_map(|i| i.punto(tipo, entrada).copied())
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let interfaces = aparato.interfaces();
    let primera = usb::primera(&*aparato)?;
    let falta = || Fallo::protocolo("al adaptador de WCH le faltan sus puntos bulk");
    let entrada = punto(&interfaces, TipoPunto::Bulk, true).ok_or_else(falta)?;
    let salida = punto(&interfaces, TipoPunto::Bulk, false).ok_or_else(falta)?;
    let interrupcion = punto(&interfaces, TipoPunto::Interrupcion, true);
    let producto = aparato.producto();
    let usb = Arc::new(Usb::nuevo(aparato));

    let mut version = [0u8; 8];
    let largo = usb.fabricante_entrada(LEER_VERSION, 0, 0, &mut version)?;
    if largo == 0 {
        return Err(Fallo::protocolo("el chip no contestó su versión"));
    }
    let clasico = matches!(producto, 0x5523 | 0x7522 | 0x7523 | 0x0057);
    let (chip, nombre, estado): (Box<dyn Chip>, String, Option<(u8, usize)>) = if clasico {
        let mut b = [0u8; 2];
        let limitado = usb.fabricante_exacto(LEER_REGISTRO, REG_CORTE, 0, &mut b).is_err();
        if limitado {
            diario.anotar(String::from("sin corte ni preescala completa: se simulan"));
        }
        let chip = Ch341 {
            version: version[0],
            limitado,
            salida: salida.direccion,
            estado: Mutex::new(Estado341 { mcr: 0, lcr: LCR_RECIBIR | LCR_ENVIAR | 0x03, baudios: 9600 }),
        };
        (Box::new(chip), format!("CH340/CH341 versión {:#04x}", version[0]), None)
    } else {
        let modelo = Modelo::de(producto, &version)
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("un producto de WCH desconocido ({:#06x})", producto)))?;
        let canal = primera.numero / 2;
        if canal > 3 {
            return Err(Fallo::protocolo(format!("el canal {} de un {}", canal, modelo.nombre())));
        }
        diario.anotar(format!("{}: versión {:02x?}", modelo.nombre(), &version[..largo.min(8)]));
        let chip = Ch343 { modelo, canal, estado: Mutex::new(Estado343 { control: 0 }) };
        let estado = interrupcion.map(|p| (p.direccion, usize::from(p.paquete_maximo).max(8)));
        (Box::new(chip), String::from(modelo.nombre()), estado)
    };
    let puntos = Puntos {
        entrada: entrada.direccion,
        largo_entrada: usb::largo_de_lectura(&entrada, 4096),
        salida: salida.direccion,
        estado,
    };
    let puertos: Vec<(String, Box<dyn Chip>, Puntos)> = alloc::vec![(String::from("0"), chip, puntos)];
    serie::armar(usb, avisos, diario, nombre, puertos)
}
