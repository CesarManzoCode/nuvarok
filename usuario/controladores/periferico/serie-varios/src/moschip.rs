//! MosChip/ASIX MCS7810, 7820 y 7840 (y los B&B que los usan) y MCS7715 y
//! 7720: UART 16550 cuyos registros se escriben en el valor del pedido.

use alloc::string::String;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart::{self, DLL, DLM, FCR, IER, LCR, LSR, MCR, MSR, SCR};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial};
use controlador::{Causa, Fallo};

const ESCRIBIR: u8 = 0x0e;
const LEER: u8 = 0x0d;
/// Flujo por hardware: el bit que estos chips usan en MCR.
const MCR_FLUJO: u8 = 0x20;

fn poner(usb: &Usb, seleccion: u16, registro: u16, valor: u8) -> Result<(), Fallo> {
    usb.control_salida(0x40, ESCRIBIR, seleccion | u16::from(valor), registro, &[])
}

fn leer(usb: &Usb, seleccion: u16, registro: u16) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    if usb.control_entrada(0xc0, LEER, seleccion, registro, &mut b)? != 1 {
        return Err(Fallo::protocolo("el MosChip no contestó un registro"));
    }
    Ok(b[0])
}

/// Cambia bits de un registro del aparato (no de una UART).
fn cambiar(usb: &Usb, registro: u16, quitar: u8, poner_bits: u8) -> Result<(), Fallo> {
    let v = leer(usb, 0, registro)?;
    poner(usb, 0, registro, v & !quitar | poner_bits)
}

/// Cuántos puertos tiene un 78x0 que no viene en la tabla con la cuenta.
pub fn contar(usb: &Usb) -> Result<usize, Fallo> {
    if leer(usb, 0, 7)? & 1 != 0 {
        return Ok(4);
    }
    // El 7810 devuelve en su pata de prueba lo que se pone en el MCR 3.
    let antes = leer(usb, 0x0300, MCR)?;
    let patron: u16 = 0x55aa;
    let mut pasadas = 0;
    for i in 0..16 {
        let bit = (patron >> i) & 1;
        poner(usb, 0x0300, MCR, (bit << 1) as u8)?;
        let dato = u16::from(leer(usb, 0, 7)?);
        if (bit ^ (!dato >> 1)) & 1 != 0 {
            break;
        }
        pasadas += 1;
    }
    poner(usb, 0x0300, MCR, antes)?;
    Ok(if pasadas == 16 { 1 } else { 2 })
}

#[derive(Default)]
struct Sombra {
    lcr: u8,
    mcr: u8,
}

/// Un puerto de un MCS7810/7820/7840.
pub struct Mos7840 {
    /// El puerto físico, de 1 a 4.
    fisico: u16,
    dos_puertos: bool,
    /// El MCS7810 trae un indicador luminoso.
    luz: bool,
    sombra: Mutex<Sombra>,
}

/// Los relojes: hasta qué velocidad llega cada uno y cómo se elige.
const RELOJES: [(u32, u8); 8] = [
    (115_200, 0x00),
    (230_400, 0x10),
    (403_200, 0x20),
    (460_800, 0x30),
    (806_400, 0x40),
    (921_600, 0x50),
    (1_572_864, 0x60),
    (3_145_728, 0x70),
];

impl Mos7840 {
    /// `indice` cuenta los puertos desde 0; con dos, el segundo es el físico 3.
    pub fn nuevo(indice: usize, puertos: usize) -> Mos7840 {
        let dos = puertos == 2;
        let fisico = if dos && indice != 0 { 3 } else { indice as u16 + 1 };
        Mos7840 { fisico, dos_puertos: dos, luz: false, sombra: Mutex::new(Sombra { lcr: 3, mcr: 8 }) }
    }

    pub fn con_luz(mut self, luz: bool) -> Mos7840 {
        self.luz = luz;
        self
    }

    fn encender(&self, usb: &Usb, encendida: bool) -> Result<(), Fallo> {
        if self.luz {
            poner(usb, 0x0300, MCR, u8::from(encendida))?;
        }
        Ok(())
    }

    fn uart(&self) -> u16 {
        self.fisico << 8
    }

    /// Los registros del aparato propios del puerto: `(SP, control, DCR)`.
    fn registros(&self) -> (u16, u16, u16) {
        if self.fisico == 1 {
            (0x00, 0x01, 0x04)
        } else {
            let n = self.fisico - 2;
            (0x08 + 2 * n, 0x09 + 2 * n, 0x16 + 3 * n)
        }
    }

    fn preparar(&self, usb: &Usb) -> Result<(), Fallo> {
        let (_, control, dcr) = self.registros();
        cambiar(usb, control, 0, 0x08 | 0x04)?;
        poner(usb, 0, dcr, 0x01)?;
        poner(usb, 0, dcr + 1, 0x05)?;
        poner(usb, 0, dcr + 2, 0x24)?;
        poner(usb, 0, 0x03, 0x00)?;
        poner(usb, 0, 0x02, 0x20)?;
        poner(usb, self.uart(), SCR, 0)?;
        // Paquete vacío al final de una transferencia justa.
        let numero = if self.dos_puertos && self.fisico != 1 { 2 } else { self.fisico };
        let salto = if self.dos_puertos && self.fisico != 1 { numero } else { numero - 1 };
        poner(usb, 0, 0x3a + salto, 0xff)?;
        poner(usb, 0, 0x3e, 0x0f)
    }

    fn divisor_uno(&self, usb: &Usb, lcr: u8, divisor: u16) -> Result<(), Fallo> {
        let u = self.uart();
        poner(usb, u, LCR, lcr | uart::LCR_DLAB)?;
        let puesto = poner(usb, u, DLL, divisor as u8).and_then(|()| poner(usb, u, DLM, (divisor >> 8) as u8));
        poner(usb, u, LCR, lcr)?;
        puesto
    }
}

fn sin_flujo_raro(modo: &ModoSerial) -> Result<(), Fallo> {
    if matches!(modo.flujo, Flujo::DtrDsr | Flujo::XonXoff) {
        return Err(Fallo::no_soportado("ese control de flujo en el MosChip"));
    }
    Ok(())
}

fn patas(mcr: u8, dtr: bool, rts: bool) -> u8 {
    let v = mcr & !(uart::MCR_DTR | uart::MCR_RTS);
    v | if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 }
}

fn info(chip: &str, maximo: u32) -> InfoSerie {
    InfoSerie {
        chip: String::from(chip),
        baudios_minimos: 50,
        baudios_maximos: maximo,
        rs485: false,
        modos_bits: false,
        eeprom: false,
        pines: 0,
    }
}

impl Chip for Mos7840 {
    fn info(&self) -> InfoSerie {
        info("MosChip MCS78x0", 3_145_728)
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.preparar(usb)?;
        let (sp, control, _) = self.registros();
        let u = self.uart();
        // Reinicia la UART.
        cambiar(usb, sp, 0, 0x80)?;
        cambiar(usb, sp, 0x80, 0)?;
        cambiar(usb, control, 0, 0x08 | 0x20)?;
        poner(usb, u, IER, 0)?;
        poner(usb, u, FCR, 0)?;
        poner(usb, u, FCR, 0xcf)?;
        poner(usb, u, LCR, 0x03)?;
        poner(usb, u, MCR, 0x0b)?;
        self.divisor_uno(usb, 0x03, 12)?;
        cambiar(usb, sp, 0, 0x0c)?;
        cambiar(usb, sp, 0x0c, 0)?;
        poner(usb, u, IER, 0x0c)?;
        // Vuelve a recibir.
        cambiar(usb, control, 0x20, 0)?;
        cambiar(usb, control, 0, 0x10)?;
        *self.sombra.tomar() = Sombra { lcr: 0x03, mcr: 0x08 };
        self.encender(usb, true)
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.encender(usb, false);
        let _ = poner(usb, self.uart(), MCR, 0);
        let _ = poner(usb, self.uart(), IER, 0);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        sin_flujo_raro(modo)?;
        let (base, reloj) = *RELOJES
            .iter()
            .find(|(base, _)| modo.baudios != 0 && modo.baudios <= *base)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el MCS78x0 llega a 3145728 baudios"))?;
        let divisor = u16::try_from(base / modo.baudios)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "esa velocidad es demasiado baja"))?;
        let formato = uart::formato(modo)?;
        let u = self.uart();
        let (sp, _, _) = self.registros();
        let mut s = self.sombra.tomar();
        let lcr = formato | s.lcr & uart::LCR_CORTE;
        poner(usb, u, IER, 0)?;
        poner(usb, u, FCR, 0)?;
        poner(usb, u, FCR, 0xcf)?;
        poner(usb, u, LCR, lcr)?;
        poner(usb, u, MCR, 0x0b)?;
        let mcr = 0x08 | s.mcr & (uart::MCR_DTR | uart::MCR_RTS) | if modo.flujo == Flujo::RtsCts { MCR_FLUJO } else { 0 };
        poner(usb, u, MCR, mcr)?;
        cambiar(usb, sp, 0x70, reloj)?;
        self.divisor_uno(usb, lcr, divisor)?;
        poner(usb, u, IER, 0x0c)?;
        *s = Sombra { lcr, mcr };
        Ok(ModoSerial { baudios: base / u32::from(divisor.max(1)), ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut s = self.sombra.tomar();
        s.mcr = patas(s.mcr, dtr, rts);
        poner(usb, self.uart(), MCR, s.mcr)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let mut s = self.sombra.tomar();
        s.lcr = s.lcr & !uart::LCR_CORTE | if activo { uart::LCR_CORTE } else { 0 };
        poner(usb, self.uart(), LCR, s.lcr)
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(uart::lineas(leer(usb, self.uart(), MSR)?))
    }

    fn transmisor_vacio(&self, usb: &Usb, _recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        Ok(Some(leer(usb, self.uart(), LSR)? & uart::LSR_VACIO != 0))
    }
}

// Registros del aparato en el 77x0.
const SP1: u16 = 0x01;
const SP2: u16 = 0x02;
const SP_CONTROL: u16 = 0x08;

/// Un puerto serie de un MCS7715 o 7720. Llega a 115200 baudios.
pub struct Mos7720 {
    indice: u16,
    sombra: Mutex<Sombra>,
}

impl Mos7720 {
    pub fn nuevo(indice: usize) -> Mos7720 {
        Mos7720 { indice: indice as u16, sombra: Mutex::new(Sombra { lcr: 3, mcr: 8 }) }
    }

    fn uart(&self) -> u16 {
        (self.indice + 2) << 8
    }
}

impl Chip for Mos7720 {
    fn info(&self) -> InfoSerie {
        info("MosChip MCS77x0", 115_200)
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        let u = self.uart();
        leer(usb, u, LSR)?;
        poner(usb, 0, SP1, 0x02)?;
        poner(usb, 0, SP2, 0x02)?;
        poner(usb, u, IER, 0)?;
        poner(usb, u, FCR, 0)?;
        poner(usb, u, FCR, 0xcf)?;
        poner(usb, u, LCR, 0x03)?;
        poner(usb, u, MCR, 0x0b)?;
        poner(usb, 0, SP_CONTROL, 0)?;
        cambiar(usb, SP_CONTROL, 0, self.indice as u8 + 1)?;
        poner(usb, u, LCR, 0x83)?;
        poner(usb, u, DLL, 0x0c)?;
        poner(usb, u, IER, 0)?;
        poner(usb, u, LCR, 0x03)?;
        poner(usb, u, IER, 0x0c)?;
        *self.sombra.tomar() = Sombra { lcr: 0x03, mcr: 0x08 };
        Ok(())
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = poner(usb, self.uart(), MCR, 0);
        let _ = poner(usb, self.uart(), IER, 0);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        sin_flujo_raro(modo)?;
        if !(50..=115_200).contains(&modo.baudios) {
            return Err(Fallo::nuevo(Causa::Argumento, "en el MCS77x0 solo de 50 a 115200 baudios"));
        }
        // Divisor redondeado al más cercano.
        let divisor = (115_200 + modo.baudios / 2) / modo.baudios;
        let formato = uart::formato(modo)?;
        let u = self.uart();
        let mut s = self.sombra.tomar();
        let lcr = formato | s.lcr & uart::LCR_CORTE;
        poner(usb, u, IER, 0)?;
        poner(usb, u, FCR, 0)?;
        poner(usb, u, FCR, 0xcf)?;
        poner(usb, u, LCR, lcr)?;
        poner(usb, u, MCR, 0x0b)?;
        let mut mcr = 0x08 | s.mcr & (uart::MCR_DTR | uart::MCR_RTS);
        if modo.flujo == Flujo::RtsCts {
            mcr |= MCR_FLUJO;
            poner(usb, 0, SP_CONTROL, if self.indice != 0 { 0x01 } else { 0x02 })?;
        }
        poner(usb, u, MCR, mcr)?;
        poner(usb, u, LCR, lcr | uart::LCR_DLAB)?;
        let puesto = poner(usb, u, DLL, divisor as u8).and_then(|()| poner(usb, u, DLM, (divisor >> 8) as u8));
        poner(usb, u, LCR, lcr)?;
        puesto?;
        poner(usb, u, IER, 0x0c)?;
        *s = Sombra { lcr, mcr };
        Ok(ModoSerial { baudios: 115_200 / divisor.max(1), ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut s = self.sombra.tomar();
        s.mcr = patas(s.mcr, dtr, rts);
        poner(usb, self.uart(), MCR, s.mcr)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let mut s = self.sombra.tomar();
        s.lcr = s.lcr & !uart::LCR_CORTE | if activo { uart::LCR_CORTE } else { 0 };
        poner(usb, self.uart(), LCR, s.lcr)
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(uart::lineas(leer(usb, self.uart(), MSR)?))
    }
}
