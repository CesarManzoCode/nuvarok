//! Un TCPC que sigue la interfaz TCPCI de USB-IF (revisiones 1 y 2).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::{AparatoI2c, Tramo};
use controlador::{Fallo, espera};
use usb_pd::{Datos, Energia, Mensaje, Rp, Sop};

use crate::fisico::{Cc, Evento, Fisico, Terminacion};

/// Registros.
pub mod reg {
    pub const VENDOR_ID: u8 = 0x00;
    pub const PRODUCT_ID: u8 = 0x02;
    pub const PD_INT_REV: u8 = 0x0a;
    pub const ALERT: u8 = 0x10;
    pub const ALERT_MASK: u8 = 0x12;
    pub const POWER_STATUS_MASK: u8 = 0x14;
    pub const FAULT_STATUS_MASK: u8 = 0x15;
    pub const TCPC_CONTROL: u8 = 0x19;
    pub const ROLE_CONTROL: u8 = 0x1a;
    pub const POWER_CONTROL: u8 = 0x1c;
    pub const CC_STATUS: u8 = 0x1d;
    pub const POWER_STATUS: u8 = 0x1e;
    pub const FAULT_STATUS: u8 = 0x1f;
    pub const COMMAND: u8 = 0x23;
    pub const MESSAGE_HEADER_INFO: u8 = 0x2e;
    pub const RECEIVE_DETECT: u8 = 0x2f;
    pub const RECEIVE_BYTE_COUNT: u8 = 0x30;
    pub const TRANSMIT: u8 = 0x50;
    pub const TRANSMIT_BYTE_COUNT: u8 = 0x51;
    pub const VBUS_VOLTAGE: u8 = 0x70;
}

mod alerta {
    pub const CC: u16 = 1 << 0;
    pub const ENERGIA: u16 = 1 << 1;
    pub const RECIBIDO: u16 = 1 << 2;
    pub const REINICIO_DURO: u16 = 1 << 3;
    pub const ENVIO_FALLIDO: u16 = 1 << 4;
    pub const ENVIO_DESCARTADO: u16 = 1 << 5;
    pub const ENVIADO: u16 = 1 << 6;
    pub const FALLO: u16 = 1 << 9;
    pub const DESBORDE: u16 = 1 << 10;
    pub const TODAS: u16 = CC | ENERGIA | RECIBIDO | REINICIO_DURO | ENVIO_FALLIDO | ENVIO_DESCARTADO | ENVIADO | FALLO | DESBORDE;
}

mod comando {
    pub const DESPERTAR: u8 = 0x11;
    pub const MIRAR_VBUS: u8 = 0x33;
    pub const CERRAR_CONSUMO: u8 = 0x44;
    pub const CONSUMIR: u8 = 0x55;
    pub const APAGAR_FUENTE: u8 = 0x66;
    pub const FUENTE_5V: u8 = 0x77;
    pub const BUSCAR_CONEXION: u8 = 0x99;
}

const PLAZO_MS: u32 = 50;

/// El bus: registros de 8 y 16 bits y bloques, little-endian.
pub struct Registros {
    pub i2c: Box<dyn AparatoI2c>,
}

impl Registros {
    pub fn bloque(&self, r: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        self.i2c.pedir(&[r], destino, PLAZO_MS).map_err(|f| f.en(&format!("leer el registro {:#04x}", r)))
    }
    pub fn leer8(&self, r: u8) -> Result<u8, Fallo> {
        let mut b = [0u8];
        self.bloque(r, &mut b)?;
        Ok(b[0])
    }
    pub fn leer16(&self, r: u8) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        self.bloque(r, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }
    pub fn escribir_bloque(&self, bytes: &[u8]) -> Result<(), Fallo> {
        self.i2c.transferir(&mut [Tramo::Escribir(bytes)], PLAZO_MS)
    }
    pub fn escribir8(&self, r: u8, v: u8) -> Result<(), Fallo> {
        self.escribir_bloque(&[r, v]).map_err(|f| f.en(&format!("escribir {:#04x} en el registro {:#04x}", v, r)))
    }
    pub fn escribir16(&self, r: u8, v: u16) -> Result<(), Fallo> {
        let [a, b] = v.to_le_bytes();
        self.escribir_bloque(&[r, a, b]).map_err(|f| f.en(&format!("escribir {:#06x} en el registro {:#04x}", v, r)))
    }
    pub fn cambiar8(&self, r: u8, quitar: u8, poner: u8) -> Result<(), Fallo> {
        let v = self.leer8(r)?;
        self.escribir8(r, v & !quitar | poner)
    }
}

/// Lo que un fabricante añade a TCPCI.
pub trait Propio: Send {
    fn nombre(&self) -> &'static str;
    /// Tras el arranque estándar y en cada reanudación.
    fn preparar(&mut self, _regs: &Registros) -> Result<(), Fallo> {
        Ok(())
    }
    /// Al encender o apagar VCONN.
    fn vconn(&mut self, _regs: &Registros, _encendido: bool) -> Result<(), Fallo> {
        Ok(())
    }
}

/// El que no añade nada.
pub struct Generico;

impl Propio for Generico {
    fn nombre(&self) -> &'static str {
        "TCPCI"
    }
}

pub struct Tcpci<P: Propio> {
    pub regs: Registros,
    propio: P,
    fabricante: u16,
    producto: u16,
    /// Lo último que se presentó, para leer CC.
    buscando: bool,
    revision: u8,
}

impl<P: Propio> Tcpci<P> {
    /// Lee los identificadores. `NoSoportado` si no contesta como un TCPC.
    pub fn identificar(i2c: Box<dyn AparatoI2c>, propio: P) -> Result<Tcpci<P>, Fallo> {
        let regs = Registros { i2c };
        let _ = regs.escribir8(reg::COMMAND, comando::DESPERTAR);
        let fabricante = regs.leer16(reg::VENDOR_ID)?;
        let producto = regs.leer16(reg::PRODUCT_ID)?;
        let interfaz = regs.leer16(reg::PD_INT_REV)?;
        if fabricante == 0 || fabricante == 0xffff || !matches!(interfaz >> 8, 0x10 | 0x20) {
            return Err(Fallo::no_soportado(&format!(
                "no es un TCPC de TCPCI (fabricante {:#06x}, interfaz {:#06x})",
                fabricante, interfaz
            )));
        }
        Ok(Tcpci { regs, propio, fabricante, producto, buscando: false, revision: 2 })
    }

    pub fn fabricante(&self) -> u16 {
        self.fabricante
    }

    fn orden(&self, c: u8) -> Result<(), Fallo> {
        self.regs.escribir8(reg::COMMAND, c)
    }

    fn mensaje(&self) -> Result<Option<Mensaje>, Fallo> {
        // Cuenta, clase de trama, cabecera y datos, de una vez.
        let mut b = [0u8; 32];
        self.regs.bloque(reg::RECEIVE_BYTE_COUNT, &mut b)?;
        let cuenta = usize::from(b[0]);
        let sop = match b[1] & 7 {
            0 => Sop::Sop,
            1 => Sop::SopPrima,
            2 => Sop::SopDoblePrima,
            _ => return Ok(None),
        };
        // La cuenta abarca la clase de trama, la cabecera y los datos.
        Ok(b.get(2..1 + cuenta).and_then(|cuerpo| Mensaje::de_bytes(sop, cuerpo)))
    }
}

impl<P: Propio> Fisico for Tcpci<P> {
    fn nombre(&self) -> String {
        format!("{} {:04x}:{:04x}", self.propio.nombre(), self.fabricante, self.producto)
    }
    fn aparato(&self) -> &dyn AparatoI2c {
        self.regs.i2c.as_ref()
    }
    fn puede_ser_fuente(&self) -> bool {
        true
    }
    fn puede_dar_vconn(&self) -> bool {
        true
    }

    fn iniciar(&mut self) -> Result<(), Fallo> {
        let _ = self.orden(comando::DESPERTAR);
        // Recién encendido avisa que todavía se está preparando.
        let mut ultimo = Ok(0u8);
        let listo = espera::hasta(200_000, || {
            ultimo = self.regs.leer8(reg::POWER_STATUS);
            matches!(ultimo, Ok(v) if v & (1 << 6) == 0)
        });
        if !listo {
            ultimo?;
            return Err(Fallo::plazo("que el TCPC termine de prepararse"));
        }
        self.regs.escribir8(reg::RECEIVE_DETECT, 0)?;
        let falla = self.regs.leer8(reg::FAULT_STATUS)?;
        self.regs.escribir8(reg::FAULT_STATUS, falla)?;
        self.regs.escribir16(reg::ALERT, 0xffff)?;
        self.regs.escribir8(reg::POWER_STATUS_MASK, 1 << 2)?;
        self.regs.escribir8(reg::FAULT_STATUS_MASK, 0x7f)?;
        // Sin descarga automática: con más de 5 V cortaría un contrato válido.
        self.regs.cambiar8(reg::POWER_CONTROL, 1 << 4 | 1, 0)?;
        self.orden(comando::MIRAR_VBUS)?;
        self.propio.preparar(&self.regs)?;
        self.regs.escribir16(reg::ALERT_MASK, alerta::TODAS)
    }

    fn presentar(&mut self, terminacion: Terminacion) -> Result<(), Fallo> {
        let rp = |rp: Rp| match rp {
            Rp::Usb => 0u8,
            Rp::Amp15 => 1,
            Rp::Amp30 => 2,
        };
        let valor = match terminacion {
            Terminacion::Sumidero => 0b1010,
            Terminacion::Fuente(r) => rp(r) << 4 | 0b0101,
            // Arranca en Rd y el chip alterna solo.
            Terminacion::Doble => 1 << 6 | 0b1010,
        };
        self.regs.escribir8(reg::ROLE_CONTROL, valor)?;
        self.buscando = terminacion == Terminacion::Doble;
        if self.buscando {
            self.orden(comando::BUSCAR_CONEXION)?;
        }
        Ok(())
    }

    fn leer_cc(&mut self) -> Result<(Cc, Cc), Fallo> {
        let s = self.regs.leer8(reg::CC_STATUS)?;
        if s & (1 << 5) != 0 {
            return Ok((Cc::Abierta, Cc::Abierta)); // todavía alternando
        }
        let rol = self.regs.leer8(reg::ROLE_CONTROL)?;
        // Al alternar, el bit 4 dice en cuál quedó; si no, lo dice lo programado.
        let como_sumidero = if self.buscando { s & (1 << 4) != 0 } else { rol & 0b11 == 0b10 };
        let de = |estado: u8| match (como_sumidero, estado) {
            (true, 1) => Cc::Rp(Rp::Usb),
            (true, 2) => Cc::Rp(Rp::Amp15),
            (true, 3) => Cc::Rp(Rp::Amp30),
            (false, 1) => Cc::Ra,
            (false, 2) => Cc::Rd,
            _ => Cc::Abierta,
        };
        Ok((de(s & 3), de((s >> 2) & 3)))
    }

    fn orientar(&mut self, cc2: bool) -> Result<(), Fallo> {
        self.buscando = false;
        self.regs.cambiar8(reg::TCPC_CONTROL, 1, u8::from(cc2))
    }

    fn vbus(&mut self) -> Result<bool, Fallo> {
        Ok(self.regs.leer8(reg::POWER_STATUS)? & (1 << 2) != 0)
    }

    fn vconn(&mut self, encender: bool) -> Result<(), Fallo> {
        self.regs.cambiar8(reg::POWER_CONTROL, 1, u8::from(encender))?;
        self.propio.vconn(&self.regs, encender)
    }

    fn fuente_vbus(&mut self, encender: bool) -> Result<(), Fallo> {
        if encender {
            self.orden(comando::CERRAR_CONSUMO)?;
            self.orden(comando::FUENTE_5V)
        } else {
            self.orden(comando::APAGAR_FUENTE)?;
            // Descarga de VBUS.
            self.regs.cambiar8(reg::POWER_CONTROL, 0, 1 << 3)?;
            espera::pausa_ms(30);
            self.regs.cambiar8(reg::POWER_CONTROL, 1 << 3, 0)
        }
    }

    fn consumir(&mut self, contrato: Option<(u32, u32)>) -> Result<(), Fallo> {
        // TCPCI abre o cierra el camino; el límite de corriente es del cargador.
        match contrato {
            Some(_) => self.orden(comando::CONSUMIR),
            None => self.orden(comando::CERRAR_CONSUMO),
        }
    }

    fn papeles(&mut self, energia: Energia, datos: Datos, revision: u8) -> Result<(), Fallo> {
        self.revision = revision;
        let v = u8::from(energia == Energia::Fuente) | (revision & 3) << 1 | u8::from(datos == Datos::Anfitrion) << 3;
        self.regs.escribir8(reg::MESSAGE_HEADER_INFO, v)
    }

    fn recibir(&mut self, si: bool) -> Result<(), Fallo> {
        // SOP, SOP′ y reinicio duro.
        self.regs.escribir8(reg::RECEIVE_DETECT, if si { 1 << 0 | 1 << 1 | 1 << 5 } else { 0 })
    }

    fn transmitir(&mut self, m: &Mensaje) -> Result<(), Fallo> {
        let cuerpo = m.a_bytes();
        let mut b = Vec::with_capacity(cuerpo.len() + 2);
        b.push(reg::TRANSMIT_BYTE_COUNT);
        b.push(cuerpo.len() as u8);
        b.extend_from_slice(&cuerpo);
        self.regs.escribir_bloque(&b).map_err(|f| f.en("llenar el búfer de envío"))?;
        // Reintentos: 3 en PD 2.0 y 2 en PD 3.
        let reintentos: u8 = if self.revision >= 2 { 2 } else { 3 };
        self.regs.escribir8(reg::TRANSMIT, reintentos << 4 | m.sop.indice() as u8)
    }

    fn reinicio_duro(&mut self) -> Result<(), Fallo> {
        self.regs.escribir8(reg::TRANSMIT, 5)
    }

    fn atender(&mut self) -> Result<Vec<Evento>, Fallo> {
        let mut eventos = Vec::new();
        for _ in 0..8 {
            let a = self.regs.leer16(reg::ALERT)?;
            if a == 0xffff {
                return Err(Fallo::ausente("el TCPC contesta todo unos"));
            }
            if a & alerta::TODAS == 0 {
                break;
            }
            // El búfer de recepción se libera al limpiar su alerta: se lee antes.
            let recibido = if a & alerta::RECIBIDO != 0 { self.mensaje()? } else { None };
            self.regs.escribir16(reg::ALERT, a)?;
            if a & alerta::REINICIO_DURO != 0 {
                eventos.push(Evento::ReinicioDuro);
                // El reinicio duro apaga la recepción.
                self.recibir(true)?;
            }
            // Un reinicio duro propio marca a la vez enviado y fallido.
            if a & alerta::ENVIADO != 0 && a & alerta::ENVIO_FALLIDO == 0 {
                eventos.push(Evento::Enviado(true));
            } else if a & (alerta::ENVIO_FALLIDO | alerta::ENVIO_DESCARTADO) != 0 && a & alerta::ENVIADO == 0 {
                eventos.push(Evento::Enviado(false));
            }
            if let Some(m) = recibido {
                eventos.push(Evento::Recibido(m));
            }
            if a & alerta::DESBORDE != 0 {
                eventos.push(Evento::Fallo(String::from("se desbordó el búfer de recepción")));
            }
            if a & alerta::FALLO != 0 {
                let f = self.regs.leer8(reg::FAULT_STATUS)?;
                self.regs.escribir8(reg::FAULT_STATUS, f)?;
                eventos.push(Evento::Fallo(format!("fallo del TCPC, FAULT_STATUS {:#04x}", f)));
            }
            if a & alerta::CC != 0 {
                eventos.push(Evento::Cc);
            }
            if a & alerta::ENERGIA != 0 {
                eventos.push(Evento::Vbus);
            }
        }
        Ok(eventos)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.regs.escribir8(reg::RECEIVE_DETECT, 0)?;
        self.regs.escribir16(reg::ALERT_MASK, 0)?;
        self.regs.escribir8(reg::ROLE_CONTROL, 0b1010)
    }

    fn describir(&mut self) -> String {
        format!("{}, VBUS {:?}", Fisico::nombre(self), self.regs.leer16(reg::VBUS_VOLTAGE).map(|v| u32::from(v & 0x3ff) * 25))
    }
}
