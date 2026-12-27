//! Fintek F81232 y la serie F81534A: una UART 16550 detrás de pedidos de
//! registro. El primero manda cada byte con el estado de la línea delante; los
//! otros, `[largo, datos…, estado]`. Los puertos de la serie A están apagados
//! hasta que su aparato de control (2c42:16f8) los enciende.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart::{self, DLL, DLM, FCR, IER, LCR, MCR, MSR};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial};
use controlador::{Causa, Fallo};

const PEDIDO: u8 = 0xa0;
/// Donde empiezan los registros de la UART.
const BASE: u16 = 0x0120;
const RELOJ: u16 = 0x106;
/// Las cuatro bases de baudios y cómo se eligen en el registro de reloj.
const BASES: [(u32, u8); 4] = [(115_200, 0), (921_600, 3), (1_152_000, 1), (1_500_000, 2)];
const DISPARO_8: u8 = 0x80;
// Solo en la serie A.
const MODO: u16 = 0x107;
/// Disparo por cuatro y colas de 128 bytes.
const MODO_COLAS: u8 = 0x0b;
const MODO_MASCARA: u8 = 0x0f;
const PATAS: u16 = 0x10e;
/// RS-232: patas sueltas, la tercera como entrada.
const PATAS_RS232: u8 = 0x40;
const PUERTOS_ENCENDIDOS: u16 = 0x116;

struct Registros {
    lcr: u8,
}

pub struct Fintek {
    serie_a: bool,
    registros: Mutex<Registros>,
}

impl Fintek {
    pub fn nuevo(serie_a: bool) -> Fintek {
        Fintek { serie_a, registros: Mutex::new(Registros { lcr: 3 }) }
    }

    fn escribir(&self, usb: &Usb, registro: u16, valor: u8) -> Result<(), Fallo> {
        usb.control_salida(0x40, PEDIDO, registro, 0, &[valor])
    }

    fn leer(&self, usb: &Usb, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        if usb.control_entrada(0xc0, PEDIDO, registro, 0, &mut b)? != 1 {
            return Err(Fallo::protocolo("el F81232 no contestó un registro"));
        }
        Ok(b[0])
    }
}

impl Chip for Fintek {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(if self.serie_a { "Fintek F81534A" } else { "Fintek F81232" }),
            baudios_minimos: 2,
            baudios_maximos: 1_500_000,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        if self.serie_a {
            self.escribir(usb, PATAS, PATAS_RS232)?;
            let antes = self.leer(usb, MODO)?;
            self.escribir(usb, MODO, antes & !MODO_MASCARA | MODO_COLAS)?;
        }
        let fifo = DISPARO_8 | uart::FCR_ACTIVAR | uart::FCR_LIMPIAR_ENTRADA | uart::FCR_LIMPIAR_SALIDA;
        self.escribir(usb, BASE + FCR, fifo)?;
        self.escribir(usb, BASE + IER, uart::IER_MODEM)
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.escribir(usb, BASE + IER, 0);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if modo.flujo != Flujo::Ninguno {
            return Err(Fallo::no_soportado("control de flujo en el F81232"));
        }
        // Solo los ritmos que dividen exacta una de las bases.
        let base = BASES.iter().find(|(b, _)| modo.baudios != 0 && modo.baudios <= *b && b % modo.baudios == 0);
        let Some(&(base, reloj)) = base else {
            return Err(Fallo::nuevo(Causa::Argumento, "el F81232 solo genera divisores exactos de 115200, 921600, 1152000 y 1500000"));
        };
        let divisor = u16::try_from(base / modo.baudios)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "esa velocidad es demasiado baja para el F81232"))?;
        let lcr = uart::formato(modo)?;
        let antes = self.leer(usb, RELOJ)?;
        self.escribir(usb, RELOJ, antes & !0x03 | reloj)?;
        let mut r = self.registros.tomar();
        let lcr = lcr | r.lcr & uart::LCR_CORTE;
        self.escribir(usb, BASE + LCR, lcr | uart::LCR_DLAB)?;
        let puesto = self
            .escribir(usb, BASE + DLL, divisor as u8)
            .and_then(|()| self.escribir(usb, BASE + DLM, (divisor >> 8) as u8));
        // El pestillo se cierra aunque el divisor haya fallado.
        self.escribir(usb, BASE + LCR, lcr)?;
        puesto?;
        r.lcr = lcr;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let v = uart::MCR_OUT2 | if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        self.escribir(usb, BASE + MCR, v)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let mut r = self.registros.tomar();
        if activo {
            r.lcr |= uart::LCR_CORTE;
        } else {
            r.lcr &= !uart::LCR_CORTE;
        }
        self.escribir(usb, BASE + LCR, r.lcr)
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(uart::lineas(self.leer(usb, BASE + MSR)?))
    }

    fn datos(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) {
        if self.serie_a {
            match paquete.as_slice() {
                [largo, datos @ .., estado] if usize::from(*largo) == paquete.len() && !datos.is_empty() => {
                    uart::anotar(*estado, recibido);
                    *paquete = datos.to_vec();
                }
                _ => paquete.clear(),
            }
            return;
        }
        let mut datos = Vec::with_capacity(paquete.len() / 2);
        for par in paquete.chunks_exact(2) {
            uart::anotar(par[0], recibido);
            datos.push(par[1]);
        }
        *paquete = datos;
    }
}

/// El aparato de control de la serie A: enciende todos los puertos, o los apaga.
pub fn encender_puertos(usb: &Usb, encender: bool) -> Result<(), Fallo> {
    let mut valor = [0u8; 2];
    if encender {
        usb.control_entrada(0xc0, PEDIDO, PUERTOS_ENCENDIDOS, 0, &mut valor)?;
        valor = [0xff, 0x8f];
    }
    usb.control_salida(0x40, PEDIDO, PUERTOS_ENCENDIDOS, 0, &valor)
}
