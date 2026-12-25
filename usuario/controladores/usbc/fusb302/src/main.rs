//! onsemi FUSB302 / FUSB302B. No es TCPCI: el sistema arma las tramas en su
//! cola. Presenta Rd, Rp o alterna entre las dos, y enciende VCONN.
//!
//! VBUS no lo conmuta el chip: lo hace la placa. Para ser fuente (y doble
//! papel) la placa tiene que declarar en `_DSD` la línea que lo enciende,
//! `vbus-gpios`, con la forma común de una referencia a GPIO del ACPI
//! (aparato, recurso GPIO, línea, activa en bajo). Sin ella, solo sumidero.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::{Recurso, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::familias::usbc::{ControladorUsbc, Usbc};
use controlador::{Contexto, Fallo, Regla, espera};
use tcpc::{Cc, Evento, Fisico, Puerto, Terminacion};
use usb_pd::{Cabecera, Datos, Energia, Mensaje, Rp, Sop};

controlador::modulo! {
    nombre: "ctl-usbc-fusb302",
    familia: Usbc,
    reglas: &[Regla::acpi("fcs,fusb302"), Regla::otro("i2c", "fusb302")],
    firmware: &[],
    iniciar: iniciar,
}

mod reg {
    pub const ID: u8 = 0x01;
    pub const SWITCHES0: u8 = 0x02;
    pub const SWITCHES1: u8 = 0x03;
    pub const CONTROL0: u8 = 0x06;
    pub const CONTROL1: u8 = 0x07;
    pub const CONTROL2: u8 = 0x08;
    pub const MEASURE: u8 = 0x04;
    pub const STATUS1A: u8 = 0x3d;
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
const VCONN_CC1: u8 = 1 << 4;
const VCONN_CC2: u8 = 1 << 5;
const RP_CC1: u8 = 1 << 6;
const RP_CC2: u8 = 1 << 7;
/// `CONTROL2`: alternar entre Rd y Rp, parando solo ante una Rd (un cable solo
/// no la detiene).
const ALTERNAR: u8 = 1 << 5 | 0b01 << 1 | 1;
/// Escalones del comparador (`MEASURE`, 42 mV cada uno): por encima no hay nada
/// conectado; por debajo del de `Ra`, es un cable.
const ABIERTA_3A: u8 = 0x3e;
const ABIERTA: u8 = 0x26;
const RA_3A: u8 = 0x13;
const RA_15A: u8 = 0x0a;
/// `SWITCHES1`.
const GOODCRC_SOLO: u8 = 1 << 2;
const PD2: u8 = 1 << 5;

const PLAZO_MS: u32 = 50;

/// Lo que se está presentando en CC.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Modo {
    Sumidero,
    Fuente(Rp),
    /// El chip alterna solo y avisa cuando aparece algo.
    Alternando,
}

/// La línea de la placa que enciende VBUS.
struct Conmutador {
    linea: Box<dyn LineaGpio>,
    activa_en_bajo: bool,
}

struct Fusb302 {
    i2c: Box<dyn AparatoI2c>,
    id: u8,
    /// Por qué patilla va la comunicación (`None` sin conexión).
    orientacion: Option<bool>,
    datos: Datos,
    energia: Energia,
    modo: Modo,
    /// Al quedar libre se vuelve a alternar.
    doble: bool,
    vconn: bool,
    vbus: Option<Conmutador>,
}

/// La corriente que anuncia cada Rp, en `CONTROL0`.
fn corriente(rp: Rp) -> u8 {
    match rp {
        Rp::Usb => 0b01 << 2,
        Rp::Amp15 => 0b10 << 2,
        Rp::Amp30 => 0b11 << 2,
    }
}

/// La línea de `vbus-gpios`, si la placa la declara.
fn conmutador_de_vbus(i2c: &dyn AparatoI2c) -> Result<Option<Conmutador>, Fallo> {
    let Some(acpi) = i2c.acpi() else { return Ok(None) };
    let Some(valor) = acpi.propiedad("vbus-gpios")? else { return Ok(None) };
    let mal = || Fallo::protocolo("«vbus-gpios» no tiene la forma (aparato, recurso, línea, activa en bajo)");
    let Valor::Paquete(partes) = valor else { return Err(mal()) };
    let [_, Valor::Entero(indice), Valor::Entero(linea), Valor::Entero(bajo)] = partes.as_slice() else {
        return Err(mal());
    };
    // El índice cuenta solo los recursos GPIO de `_CRS`.
    let recurso = acpi
        .recursos()?
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r, Recurso::Gpio { .. } | Recurso::InterrupcionGpio { .. }))
        .nth(usize::try_from(*indice).map_err(|_| mal())?)
        .map(|(n, _)| n)
        .ok_or_else(mal)?;
    let linea = acpi.gpio(recurso, usize::try_from(*linea).map_err(|_| mal())?)?;
    Ok(Some(Conmutador { linea, activa_en_bajo: *bajo != 0 }))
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

    /// Pone en CC lo que toca según el modo, la orientación y VCONN.
    fn escuchar(&self) -> Result<(), Fallo> {
        let medir = match self.orientacion {
            Some(false) => MEDIR_CC1,
            Some(true) => MEDIR_CC2,
            None => 0,
        };
        // VCONN va por la patilla que no se usa, sin resistencia en ella.
        let vconn = match self.orientacion {
            Some(false) if self.vconn => VCONN_CC2,
            Some(true) if self.vconn => VCONN_CC1,
            _ => 0,
        };
        let terminaciones = match (self.modo, self.orientacion) {
            (Modo::Alternando, _) => return Ok(()),
            (Modo::Sumidero, Some(false)) if self.vconn => RD_CC1,
            (Modo::Sumidero, Some(true)) if self.vconn => RD_CC2,
            (Modo::Sumidero, _) => RD_CC1 | RD_CC2,
            (Modo::Fuente(_), Some(false)) => RP_CC1,
            (Modo::Fuente(_), Some(true)) => RP_CC2,
            (Modo::Fuente(_), None) => RP_CC1 | RP_CC2,
        };
        self.escribir(reg::SWITCHES0, terminaciones | medir | vconn)
    }

    /// Deja de alternar y vuelve a escuchar todos los avisos.
    fn fijar(&mut self, modo: Modo) -> Result<(), Fallo> {
        self.escribir(reg::CONTROL2, 0)?;
        self.escribir(reg::MASK, 0)?;
        self.escribir(reg::MASKA, 0)?;
        self.escribir(reg::MASKB, 0)?;
        self.modo = modo;
        let rp = if let Modo::Fuente(rp) = modo { rp } else { Rp::Usb };
        self.escribir(reg::CONTROL0, corriente(rp))?;
        self.escuchar()
    }

    fn alternar(&mut self) -> Result<(), Fallo> {
        self.fijar(Modo::Alternando)?;
        // Mientras alterna solo interesa que termine.
        self.escribir(reg::MASK, 0xff)?;
        self.escribir(reg::MASKA, 0xbf)?;
        self.escribir(reg::MASKB, 0x01)?;
        self.escribir(reg::SWITCHES0, 0)?;
        self.escribir(reg::CONTROL2, ALTERNAR)
    }

    fn comparar(&self, escalon: u8) -> Result<bool, Fallo> {
        self.escribir(reg::MEASURE, escalon)?;
        espera::pausa_us(250);
        Ok(self.leer(reg::STATUS0)? & (1 << 5) != 0)
    }

    /// Como fuente, lo que hay en la patilla que se mide. `cable`: distinguir
    /// además una Ra (no hace falta ya conectado).
    fn carga(&self, rp: Rp, cable: bool) -> Result<Cc, Fallo> {
        let abierta = if rp == Rp::Amp30 { ABIERTA_3A } else { ABIERTA };
        if self.comparar(abierta)? {
            return Ok(Cc::Abierta);
        }
        if !cable {
            return Ok(Cc::Rd);
        }
        let nivel = self.leer(reg::STATUS0)? & 3;
        let ra = match rp {
            Rp::Usb => nivel == 0,
            Rp::Amp15 => nivel <= 1 && !self.comparar(RA_15A)?,
            Rp::Amp30 => nivel <= 2 && !self.comparar(RA_3A)?,
        };
        // El comparador queda vigilando la desconexión.
        self.escribir(reg::MEASURE, abierta)?;
        Ok(if ra { Cc::Ra } else { Cc::Rd })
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
        self.vbus.is_some()
    }
    fn puede_dar_vconn(&self) -> bool {
        // La alimentación de VCONN viene de la placa, como la de VBUS.
        self.vbus.is_some()
    }

    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.escribir(reg::RESET, 1)?;
        espera::pausa_ms(2);
        self.escribir(reg::POWER, 0x0f)?;
        self.fuente_vbus(false)?;
        // Reintento automático, dos veces.
        self.escribir(reg::CONTROL3, 1 << 0 | 2 << 1)?;
        self.orientacion = None;
        self.vconn = false;
        self.doble = false;
        // Sin máscaras; INT_N habilitada (bit 5 de CONTROL0 en 0).
        self.fijar(Modo::Sumidero)
    }

    fn presentar(&mut self, terminacion: Terminacion) -> Result<(), Fallo> {
        if terminacion != Terminacion::Sumidero && self.vbus.is_none() {
            return Err(Fallo::no_soportado("presentar Rp: la placa no declara quién enciende VBUS («vbus-gpios»)"));
        }
        self.doble = terminacion == Terminacion::Doble;
        match terminacion {
            Terminacion::Sumidero => self.fijar(Modo::Sumidero),
            Terminacion::Fuente(rp) => self.fijar(Modo::Fuente(rp)),
            Terminacion::Doble => {
                self.orientacion = None;
                self.alternar()
            }
        }
    }

    fn leer_cc(&mut self) -> Result<(Cc, Cc), Fallo> {
        if self.modo == Modo::Alternando {
            // Dónde se detuvo (`TOGSS`): 1 y 2 fuente, 5 y 6 sumidero.
            match (self.leer(reg::STATUS1A)? >> 3) & 7 {
                1 | 2 => self.fijar(Modo::Fuente(Rp::Usb))?,
                5 | 6 => self.fijar(Modo::Sumidero)?,
                _ => return Ok((Cc::Abierta, Cc::Abierta)),
            }
        }
        // Conectado no se toca el comparador de la patilla en uso.
        if let Some(cc2) = self.orientacion {
            let n = match self.modo {
                Modo::Fuente(rp) => self.carga(rp, false)?,
                _ => self.nivel()?,
            };
            return Ok(if cc2 { (Cc::Abierta, n) } else { (n, Cc::Abierta) });
        }
        let (cc1, cc2) = match self.modo {
            Modo::Fuente(rp) => {
                self.escribir(reg::SWITCHES0, RP_CC1 | RP_CC2 | MEDIR_CC1)?;
                let cc1 = self.carga(rp, true)?;
                self.escribir(reg::SWITCHES0, RP_CC1 | RP_CC2 | MEDIR_CC2)?;
                (cc1, self.carga(rp, true)?)
            }
            _ => {
                self.escribir(reg::SWITCHES0, RD_CC1 | RD_CC2 | MEDIR_CC1)?;
                let cc1 = self.nivel()?;
                self.escribir(reg::SWITCHES0, RD_CC1 | RD_CC2 | MEDIR_CC2)?;
                (cc1, self.nivel()?)
            }
        };
        self.escuchar()?;
        // Lo que detuvo la alternancia ya no está.
        let hay = |c: Cc| matches!(c, Cc::Rd | Cc::Rp(_));
        if self.doble && !hay(cc1) && !hay(cc2) {
            self.alternar()?;
        }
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
        if encender && self.vbus.is_none() {
            return Err(Fallo::no_soportado("encender VCONN sin fuente declarada por la placa"));
        }
        self.vconn = encender;
        self.escuchar()
    }

    fn fuente_vbus(&mut self, encender: bool) -> Result<(), Fallo> {
        match &self.vbus {
            Some(c) => c.linea.escribir(encender != c.activa_en_bajo).map_err(|f| f.en("conmutar VBUS")),
            None if encender => Err(Fallo::no_soportado("encender VBUS sin «vbus-gpios»")),
            None => Ok(()),
        }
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
            self.vconn = false;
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
        let rp = if let Modo::Fuente(rp) = self.modo { rp } else { Rp::Usb };
        self.escribir(reg::CONTROL0, 1 << 6 | corriente(rp))?; // vacía la cola de envío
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
        // Fin de la alternancia (bit 6), comparador de CC o nivel.
        if a & (1 << 6) != 0 || c & (1 << 0 | 1 << 5) != 0 {
            eventos.push(Evento::Cc);
        }
        Ok(eventos)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.fuente_vbus(false)?;
        self.orientacion = None;
        self.vconn = false;
        self.doble = false;
        self.fijar(Modo::Sumidero)?;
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
    let i2c = aparato.i2c()?;
    let vbus = conmutador_de_vbus(i2c.as_ref())?;
    let mut chip = Fusb302 {
        i2c,
        id: 0,
        orientacion: None,
        datos: Datos::Dispositivo,
        energia: Energia::Sumidero,
        modo: Modo::Sumidero,
        doble: false,
        vconn: false,
        vbus,
    };
    chip.id = chip.leer(reg::ID)?;
    // Versión 8 o 9 en la mitad alta (FUSB302 y FUSB302B).
    if !matches!(chip.id >> 4, 0x8 | 0x9) {
        return Err(Fallo::no_soportado(&format!("identificador {:#04x}: no es un FUSB302", chip.id)));
    }
    Ok(Box::new(Puerto::iniciar(chip, &avisos, diario)?))
}
