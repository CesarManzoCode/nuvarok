//! onsemi FUSB302 / FUSB302B. No es TCPCI: el sistema arma las tramas en su
//! cola. No conmuta VBUS (lo hace la placa, sin forma común de pedírselo), así
//! que este controlador trabaja **solo como sumidero**.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::usbc::{ControladorUsbc, Usbc};
use controlador::{Contexto, Fallo, Regla, espera};
use tcpc::{Cc, Evento, Fisico, Puerto, Terminacion};
use usb_pd::{Cabecera, Datos, Energia, Mensaje, Rp, Sop};

controlador::modulo! {
    nombre: "ctl-usbc-fusb302",
    familia: Usbc,
    reglas: &[Regla::acpi("fcs,fusb302"), Regla::acpi("FUSB0302"), Regla::otro("i2c", "fusb302")],
    firmware: &[],
    iniciar: iniciar,
}

mod reg {
    pub const ID: u8 = 0x01;
    pub const SWITCHES0: u8 = 0x02;
    pub const SWITCHES1: u8 = 0x03;
    pub const CONTROL0: u8 = 0x06;
    pub const CONTROL1: u8 = 0x07;
    pub const CONTROL3: u8 = 0x09;
    pub const MASK: u8 = 0x0a;
    pub const POWER: u8 = 0x0b;
    pub const RESET: u8 = 0x0c;
    pub const MASKA: u8 = 0x0e;
    pub const MASKB: u8 = 0x0f;
    pub const STATUS0A: u8 = 0x3c;
    pub const INTERRUPTA: u8 = 0x3e;
    pub const INTERRUPTB: u8 = 0x3f;
    pub const STATUS0: u8 = 0x40;
    pub const STATUS1: u8 = 0x41;
    pub const INTERRUPT: u8 = 0x42;
    pub const FIFOS: u8 = 0x43;
}

/// Fichas de la cola de envío.
mod ficha {
    pub const ENCENDER: u8 = 0xa1;
    pub const SYNC1: u8 = 0x12;
    pub const SYNC2: u8 = 0x13;
    pub const SYNC3: u8 = 0x1b;
    pub const DATOS: u8 = 0x80;
    pub const CRC: u8 = 0xff;
    pub const FIN: u8 = 0x14;
    pub const APAGAR: u8 = 0xfe;
}

/// `SWITCHES0`: Rd en las dos patillas y a cuál se mide.
const RD_CC1: u8 = 1 << 0;
const RD_CC2: u8 = 1 << 1;
const MEDIR_CC1: u8 = 1 << 2;
const MEDIR_CC2: u8 = 1 << 3;
/// `SWITCHES1`.
const GOODCRC_SOLO: u8 = 1 << 2;
const PD2: u8 = 1 << 5;

const PLAZO_MS: u32 = 50;

struct Fusb302 {
    i2c: Box<dyn AparatoI2c>,
    id: u8,
    /// Por qué patilla va la comunicación (`None` sin conexión).
    orientacion: Option<bool>,
    datos: Datos,
    energia: Energia,
}

impl Fusb302 {
    fn leer(&self, r: u8) -> Result<u8, Fallo> {
        self.i2c.leer_registro(r, PLAZO_MS).map_err(|f| f.en(&format!("leer el registro {:#04x} del FUSB302", r)))
    }

    fn escribir(&self, r: u8, v: u8) -> Result<(), Fallo> {
        self.i2c.escribir_registro(r, v, PLAZO_MS).map_err(|f| f.en(&format!("escribir el registro {:#04x} del FUSB302", r)))
    }

    fn cola(&self, destino: &mut [u8]) -> Result<(), Fallo> {
        self.i2c.pedir(&[reg::FIFOS], destino, PLAZO_MS).map_err(|f| f.en("leer la cola de recepción del FUSB302"))
    }

    /// Lo que anuncia la fuente en la patilla que se mide.
    fn nivel(&self) -> Result<Cc, Fallo> {
        espera::pausa_us(250);
        Ok(match self.leer(reg::STATUS0)? & 3 {
            1 => Cc::Rp(Rp::Usb),
            2 => Cc::Rp(Rp::Amp15),
            3 => Cc::Rp(Rp::Amp30),
            _ => Cc::Abierta,
        })
    }

    fn escuchar(&self) -> Result<(), Fallo> {
        let medir = match self.orientacion {
            Some(false) => MEDIR_CC1,
            Some(true) => MEDIR_CC2,
            None => 0,
        };
        self.escribir(reg::SWITCHES0, RD_CC1 | RD_CC2 | medir)
    }

    fn interruptores1(&self, recibir: bool) -> Result<(), Fallo> {
        // La patilla por la que se transmite.
        let patilla = match self.orientacion {
            Some(false) => 1 << 0,
            Some(true) => 1 << 1,
            None => 0,
        };
        let papeles = u8::from(self.energia == Energia::Fuente) << 7 | u8::from(self.datos == Datos::Anfitrion) << 4;
        let goodcrc = if recibir { GOODCRC_SOLO } else { 0 };
        self.escribir(reg::SWITCHES1, PD2 | papeles | goodcrc | patilla)
    }

    /// Un mensaje de la cola: ficha de destino, cabecera, objetos y CRC.
    fn recibido(&self) -> Result<Option<Mensaje>, Fallo> {
        let mut inicio = [0u8; 3];
        self.cola(&mut inicio)?;
        let cabecera = Cabecera(u16::from_le_bytes([inicio[1], inicio[2]]));
        let mut resto = alloc::vec![0u8; 4 * cabecera.cuantos() + 4];
        self.cola(&mut resto)?;
        let sop = match inicio[0] & 0xe0 {
            0xe0 => Sop::Sop,
            0xc0 => Sop::SopPrima,
            0xa0 => Sop::SopDoblePrima,
            _ => return Ok(None),
        };
        let mut bytes = Vec::from(&inicio[1..]);
        bytes.extend_from_slice(&resto[..resto.len() - 4]);
        Ok(Mensaje::de_bytes(sop, &bytes))
    }
}

impl Fisico for Fusb302 {
    fn nombre(&self) -> String {
        format!("FUSB302 (identificador {:#04x})", self.id)
    }
    fn aparato(&self) -> &dyn AparatoI2c {
        self.i2c.as_ref()
    }
    fn puede_ser_fuente(&self) -> bool {
        false
    }
    fn puede_dar_vconn(&self) -> bool {
        false
    }

    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.escribir(reg::RESET, 1)?;
        espera::pausa_ms(2);
        self.escribir(reg::POWER, 0x0f)?;
        // Sin máscaras; INT_N habilitada (bit 5 de CONTROL0 en 0).
        self.escribir(reg::MASK, 0)?;
        self.escribir(reg::MASKA, 0)?;
        self.escribir(reg::MASKB, 0)?;
        self.escribir(reg::CONTROL0, 0x04)?;
        // Reintento automático, dos veces.
        self.escribir(reg::CONTROL3, 1 << 0 | 2 << 1)?;
        self.orientacion = None;
        self.escuchar()
    }

    fn presentar(&mut self, terminacion: Terminacion) -> Result<(), Fallo> {
        if terminacion != Terminacion::Sumidero {
            return Err(Fallo::no_soportado("presentar Rp sin poder encender VBUS"));
        }
        self.escuchar()
    }

    fn leer_cc(&mut self) -> Result<(Cc, Cc), Fallo> {
        // Conectado no se toca el comparador de la patilla en uso.
        if let Some(cc2) = self.orientacion {
            let n = self.nivel()?;
            return Ok(if cc2 { (Cc::Abierta, n) } else { (n, Cc::Abierta) });
        }
        self.escribir(reg::SWITCHES0, RD_CC1 | RD_CC2 | MEDIR_CC1)?;
        let cc1 = self.nivel()?;
        self.escribir(reg::SWITCHES0, RD_CC1 | RD_CC2 | MEDIR_CC2)?;
        let cc2 = self.nivel()?;
        self.escuchar()?;
        Ok((cc1, cc2))
    }

    fn orientar(&mut self, cc2: bool) -> Result<(), Fallo> {
        self.orientacion = Some(cc2);
        self.escuchar()
    }

    fn vbus(&mut self) -> Result<bool, Fallo> {
        Ok(self.leer(reg::STATUS0)? & (1 << 7) != 0)
    }

    fn vconn(&mut self, encender: bool) -> Result<(), Fallo> {
        if encender { Err(Fallo::no_soportado("encender VCONN")) } else { Ok(()) }
    }

    fn fuente_vbus(&mut self, encender: bool) -> Result<(), Fallo> {
        if encender { Err(Fallo::no_soportado("encender VBUS")) } else { Ok(()) }
    }

    fn consumir(&mut self, _contrato: Option<(u32, u32)>) -> Result<(), Fallo> {
        // El camino de consumo y el cargador son de la placa.
        Ok(())
    }

    fn papeles(&mut self, energia: Energia, datos: Datos, _revision: u8) -> Result<(), Fallo> {
        self.energia = energia;
        self.datos = datos;
        let recibiendo = self.leer(reg::SWITCHES1)? & GOODCRC_SOLO != 0;
        self.interruptores1(recibiendo)
    }

    fn recibir(&mut self, si: bool) -> Result<(), Fallo> {
        if !si {
            self.orientacion = None;
            self.escuchar()?;
        }
        self.escribir(reg::CONTROL1, 1 << 2)?; // vacía la cola de recepción
        self.interruptores1(si)
    }

    fn transmitir(&mut self, m: &Mensaje) -> Result<(), Fallo> {
        use ficha::*;
        let cuerpo = m.a_bytes();
        let mut b = Vec::with_capacity(cuerpo.len() + 12);
        b.push(reg::FIFOS);
        b.extend_from_slice(match m.sop {
            Sop::Sop => &[SYNC1, SYNC1, SYNC1, SYNC2],
            Sop::SopPrima => &[SYNC1, SYNC1, SYNC3, SYNC3],
            Sop::SopDoblePrima => &[SYNC1, SYNC3, SYNC1, SYNC3],
        });
        b.push(DATOS | (cuerpo.len() as u8 & 0x1f));
        b.extend_from_slice(&cuerpo);
        b.extend_from_slice(&[CRC, FIN, APAGAR, ENCENDER]);
        self.escribir(reg::CONTROL0, 1 << 6 | 0x04)?; // vacía la cola de envío
        self.i2c.transferir(&mut [Tramo::Escribir(&b)], PLAZO_MS).map_err(|f| f.en("llenar la cola de envío del FUSB302"))
    }

    fn reinicio_duro(&mut self) -> Result<(), Fallo> {
        let v = self.leer(reg::CONTROL3)?;
        self.escribir(reg::CONTROL3, v | 1 << 6)?;
        espera::pausa_ms(3);
        self.escribir(reg::RESET, 1 << 1) // reinicia la lógica de PD
    }

    fn atender(&mut self) -> Result<Vec<Evento>, Fallo> {
        let mut eventos = Vec::new();
        // Se leen (y con eso se limpian) las tres de una.
        let a = self.leer(reg::INTERRUPTA)?;
        let b = self.leer(reg::INTERRUPTB)?;
        let c = self.leer(reg::INTERRUPT)?;
        if self.leer(reg::ID)? != self.id {
            return Err(Fallo::ausente("el FUSB302 dejó de contestar su identificador"));
        }
        if a & (1 << 0) != 0 || self.leer(reg::STATUS0A)? & (1 << 0) != 0 {
            self.escribir(reg::RESET, 1 << 1)?;
            eventos.push(Evento::ReinicioDuro);
        }
        if a & (1 << 2) != 0 {
            // La cola trae primero el GoodCRC de lo enviado: se consume abajo.
            eventos.push(Evento::Enviado(true));
        }
        if a & (1 << 4) != 0 {
            eventos.push(Evento::Enviado(false));
        }
        if b & 1 != 0 || a & (1 << 2) != 0 || c & (1 << 4) != 0 {
            for _ in 0..8 {
                if self.leer(reg::STATUS1)? & (1 << 5) != 0 {
                    break; // vacía
                }
                if let Some(m) = self.recibido()? {
                    eventos.push(Evento::Recibido(m));
                }
            }
        }
        // VBUSOK y el comparador de CC.
        if c & (1 << 7) != 0 {
            eventos.push(Evento::Vbus);
        }
        if c & (1 << 0 | 1 << 5) != 0 {
            eventos.push(Evento::Cc);
        }
        Ok(eventos)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.orientacion = None;
        self.escuchar()?;
        self.interruptores1(false)?;
        // Solo lo necesario para despertar.
        self.escribir(reg::POWER, 0x01)
    }

    fn describir(&mut self) -> String {
        format!("{}, STATUS0 {:?}", Fisico::nombre(self), self.leer(reg::STATUS0))
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorUsbc>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let mut chip = Fusb302 { i2c: aparato.i2c()?, id: 0, orientacion: None, datos: Datos::Dispositivo, energia: Energia::Sumidero };
    chip.id = chip.leer(reg::ID)?;
    // Versión 8 o 9 en la mitad alta (FUSB302 y FUSB302B).
    if !matches!(chip.id >> 4, 0x8 | 0x9) {
        return Err(Fallo::no_soportado(&format!("identificador {:#04x}: no es un FUSB302", chip.id)));
    }
    Ok(Box::new(Puerto::iniciar(chip, &avisos, diario)?))
}
