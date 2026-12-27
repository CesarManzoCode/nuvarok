//! ARK3116: una UART 16550 cuyos registros se leen y escriben por pedidos de
//! control; hay un adaptador IrDA con el mismo chip.

use alloc::string::String;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart::{self, DLL, DLM, FCR, IER, LCR, MCR, MSR};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial};
use controlador::{Causa, Fallo};

const PEDIDO: u8 = 0xfe;
/// El reloj entre 16: el divisor es 3 000 000 / baudios.
const BASE: u32 = 3_000_000;

struct Registros {
    lcr: u8,
    mcr: u8,
}

pub struct Ark {
    irda: bool,
    registros: Mutex<Registros>,
}

impl Ark {
    pub fn nuevo(fabricante: u16) -> Ark {
        Ark { irda: fabricante == 0x18ec, registros: Mutex::new(Registros { lcr: 3, mcr: 0 }) }
    }

    fn escribir(&self, usb: &Usb, registro: u16, valor: u8) -> Result<(), Fallo> {
        usb.control_salida(0x40, PEDIDO, u16::from(valor), registro, &[])
    }

    fn leer(&self, usb: &Usb, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        if usb.control_entrada(0xc0, PEDIDO, 0, registro, &mut b)? != 1 {
            return Err(Fallo::protocolo("el ARK3116 no contestó un registro"));
        }
        Ok(b[0])
    }
}

impl Chip for Ark {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(if self.irda { "ARK3116 IrDA" } else { "ARK3116" }),
            baudios_minimos: 75,
            baudios_maximos: 3_000_000,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.escribir(usb, IER, 0)?;
        self.escribir(usb, FCR, 0)?;
        self.escribir(usb, 0x8, 0)?;
        self.escribir(usb, MCR, 0)?;
        if self.irda {
            self.escribir(usb, 0xb, 1)?;
            self.escribir(usb, 0xc, 0)?;
            self.escribir(usb, 0xd, 0x41)?;
            self.escribir(usb, 0xa, 1)?;
            self.escribir(usb, 0x9, 0)?;
        } else {
            self.escribir(usb, 0xb, 0)?;
        }
        // Avisos de cambios del módem y de errores de línea.
        self.escribir(usb, IER, uart::IER_MODEM | uart::IER_LINEA)?;
        self.escribir(usb, FCR, uart::FCR_DMA)
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.escribir(usb, FCR, 0);
        let _ = self.escribir(usb, IER, 0);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !(75..=3_000_000).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "el ARK3116 genera de 75 a 3000000 baudios"));
        }
        let flujo = match modo.flujo {
            Flujo::Ninguno => 0x00,
            Flujo::RtsCts => 0x03,
            _ => return Err(Fallo::no_soportado("control de flujo que no sea RTS/CTS en el ARK3116")),
        };
        let lcr = uart::formato(modo)?;
        let divisor = ((BASE * 4 + 2 * modo.baudios) / (4 * modo.baudios)).max(1);
        // Dos ritmos altos llevan además un ajuste aparte.
        let ajuste = match modo.baudios {
            460_800 => 1,
            921_600 => 2,
            _ => 0,
        };
        let mut r = self.registros.tomar();
        let lcr = lcr | r.lcr & uart::LCR_CORTE;
        self.escribir(usb, 0x8, flujo)?;
        self.escribir(usb, FCR, 0)?;
        self.escribir(usb, LCR, lcr | uart::LCR_DLAB)?;
        self.escribir(usb, DLL, divisor as u8)?;
        self.escribir(usb, DLM, (divisor >> 8) as u8)?;
        self.escribir(usb, LCR, lcr)?;
        self.escribir(usb, 0xe, ajuste)?;
        self.escribir(usb, FCR, uart::FCR_DMA)?;
        r.lcr = lcr;
        Ok(ModoSerial { baudios: BASE / divisor, ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut r = self.registros.tomar();
        r.mcr = if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        self.escribir(usb, MCR, r.mcr)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let mut r = self.registros.tomar();
        if activo {
            r.lcr |= uart::LCR_CORTE;
        } else {
            r.lcr &= !uart::LCR_CORTE;
        }
        self.escribir(usb, LCR, r.lcr)
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(uart::lineas(self.leer(usb, MSR)?))
    }

    /// `E8, IIR, LSR, MSR`: según el identificador de la interrupción vale uno.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let &[0xe8, iir, lsr, msr] = paquete else { return };
        match iir & 0x0e {
            0x00 => recibido.lineas = Some(uart::lineas(msr)),
            0x06 => uart::anotar(lsr, recibido),
            _ => {}
        }
    }
}
