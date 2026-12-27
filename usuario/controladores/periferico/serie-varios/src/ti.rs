//! TI TUSB3410 (un puerto) y TUSB5052 (dos), y los módems y adaptadores que
//! los llevan. Sin firmware propio se presentan con un solo punto para
//! recibirlo; se les sube y vuelven a aparecer.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::usb::Usb;
use controlador::buses::usb::{AparatoUsb, TipoPunto};
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad};
use controlador::firmware::Firmware;
use controlador::{Causa, Fallo, espera};

const PEDIR_ESTADO: u8 = 0x02;
const CONFIGURAR: u8 = 0x05;
const ABRIR: u8 = 0x06;
const CERRAR: u8 = 0x07;
const ARRANCAR: u8 = 0x08;
const PURGAR: u8 = 0x0b;
const ESCRIBIR_DATOS: u8 = 0x80;

/// Los «módulos» a los que va un pedido.
const UART1: u16 = 0x03;
const RAM: u16 = 0x05;
/// Canal continuo con vencimiento de 2.
const AJUSTE_APERTURA: u16 = 0x89;
const PURGAR_ENTRADA: u16 = 0x80;
const PURGAR_SALIDA: u16 = 0x00;

const MCR_DTR: u8 = 0x10;
const MCR_RTS: u8 = 0x20;
const MCR_LAZO: u8 = 0x04;
const LCR_CORTE: u8 = 0x40;

const RTS_ENTRADA: u16 = 0x0001;
const REVISAR_PARIDAD: u16 = 0x0008;
const CTS_SALIDA: u16 = 0x0020;
const X_SALIDA: u16 = 0x0040;
const X_ENTRADA: u16 = 0x0100;
const AVISOS_MODEM: u16 = 0x2000;
const DMA_SOLO: u16 = 0x4000;

const MAX_FIRMWARE: usize = 16_284;

/// Lo que hay que hacer antes de tener puertos: subir firmware al que arranca
/// sin él, o pasar a la configuración de trabajo.
pub fn preparar(aparato: &mut dyn AparatoUsb, es_3410: bool, firmware: &Firmware) -> Result<(), Fallo> {
    let (equipo, configuracion) = aparato.descriptores();
    let configuraciones = equipo.get(17).copied().unwrap_or(0);
    let interfaces = aparato.interfaces();
    let puntos = interfaces.first().map_or(0, |i| i.puntos.len());
    if configuraciones == 1 && puntos == 1 {
        let salida = interfaces
            .first()
            .and_then(|i| i.punto(TipoPunto::Bulk, false))
            .map(|p| p.direccion)
            .ok_or_else(|| Fallo::protocolo("el TI en arranque no tiene punto para el firmware"))?;
        subir(aparato, es_3410, firmware, salida)?;
        if es_3410 {
            espera::pausa_ms(100);
            // Al volver con el firmware ya es otro aparato.
            match aparato.reiniciar() {
                Err(f) if f.causa != Causa::Ausente => return Err(f.en("reiniciar el TUSB3410 con su firmware")),
                _ => {}
            }
        }
        return Err(Fallo::ausente("firmware subido; el aparato vuelve a aparecer"));
    }
    // La de arranque es la 1; se trabaja en la 2.
    if configuraciones >= 2 && configuracion.get(5) == Some(&1) {
        aparato.configurar(2).map_err(|f| f.en("pasar el TI a su configuración de trabajo"))?;
    }
    Ok(())
}

fn subir(aparato: &mut dyn AparatoUsb, es_3410: bool, firmware: &Firmware, salida: u8) -> Result<(), Fallo> {
    let (vendedor, producto) = (aparato.fabricante(), aparato.producto());
    let general = if es_3410 { "ti_3410.fw" } else { "ti_5052.fw" };
    let propio = format!("ti_usb-v{:04x}-p{:04x}.fw", vendedor, producto);
    let moxa = format!("moxa/moxa-{:04x}.fw", producto);
    let mut imagen = match (vendedor, producto) {
        (0x110a, _) => firmware.leer(&moxa)?,
        (0x06e0, 0xf110) => firmware.leer("mts_cdma.fw")?,
        (0x06e0, 0xf111) => firmware.leer("mts_gsm.fw")?,
        (0x06e0, 0xf112) => firmware.leer("mts_edge.fw")?,
        (0x06e0, 0xf114) => firmware.leer("mts_mt9234mu.fw")?,
        (0x06e0, 0xf115 | 0x0319) => firmware.leer("mts_mt9234zba.fw")?,
        _ => firmware.primero(&[propio.as_str(), general])?.1,
    };
    let largo = imagen.len();
    if largo <= 3 || largo > MAX_FIRMWARE {
        return Err(Fallo::nuevo(Causa::FaltaFirmware, format!("el firmware del TI mide {} bytes, que no sirve", largo)));
    }
    // Los tres primeros bytes son el encabezado: largo y suma del resto.
    let suma = imagen[3..].iter().fold(0u8, |s, b| s.wrapping_add(*b));
    let resto = (largo - 3) as u16;
    imagen[..2].copy_from_slice(&resto.to_le_bytes());
    imagen[2] = suma;
    for trozo in imagen.chunks(64) {
        aparato.escribir(salida, trozo, 1000).map_err(|f| f.en("subir el firmware al TI"))?;
    }
    Ok(())
}

struct Estado {
    mcr: u8,
    /// Recién abierto: tras el primer modo se vuelve a abrir.
    reabrir: bool,
}

pub struct Ti {
    es_3410: bool,
    puerto: u16,
    /// Dónde están los registros de su UART.
    base: u16,
    /// 0 es RS-232; 1, RS-485 sin oírse (los Moxa 1130 y 1131).
    modo_uart: u8,
    estado: Mutex<Estado>,
}

impl Ti {
    pub fn nuevo(es_3410: bool, indice: usize, vendedor: u16, producto: u16) -> Ti {
        Ti {
            es_3410,
            puerto: UART1 + indice as u16,
            base: if indice == 0 { 0xffa0 } else { 0xffb0 },
            modo_uart: u8::from(vendedor == 0x110a && matches!(producto, 0x1130 | 0x1131)),
            estado: Mutex::new(Estado { mcr: 0, reabrir: false }),
        }
    }

    fn orden(&self, usb: &Usb, pedido: u8, valor: u16, datos: &[u8]) -> Result<(), Fallo> {
        usb.control_salida(0x40, pedido, valor, self.puerto, datos)
    }

    fn abrir_y_arrancar(&self, usb: &Usb) -> Result<(), Fallo> {
        self.orden(usb, ABRIR, AJUSTE_APERTURA, &[])?;
        self.orden(usb, ARRANCAR, 0, &[])
    }

    /// Cambia los bits de `mascara` de un registro de su UART.
    fn registro(&self, usb: &Usb, desplazamiento: u16, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let d = (self.base + desplazamiento).to_be_bytes();
        // Memoria XDATA, un byte; la dirección va en dos mitades.
        let datos = [0x30, 0x01, 1, 0, 0, d[0], d[1], mascara, valor];
        usb.control_salida(0x40, ESCRIBIR_DATOS, 0, RAM, &datos)
    }

    /// `(MSR, LSR)`.
    fn leer_estado(&self, usb: &Usb) -> Result<(u8, u8), Fallo> {
        let mut b = [0u8; 5];
        if usb.control_entrada(0xc0, PEDIR_ESTADO, 0, self.puerto, &mut b)? != b.len() {
            return Err(Fallo::protocolo("el TI no contestó el estado del puerto"));
        }
        Ok((b[3], b[4]))
    }
}

impl Chip for Ti {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(if self.es_3410 { "TI TUSB3410" } else { "TI TUSB5052" }),
            baudios_minimos: if self.es_3410 { 15 } else { 8 },
            baudios_maximos: if self.es_3410 { 921_600 } else { 460_800 },
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        self.abrir_y_arrancar(usb)?;
        self.orden(usb, PURGAR, PURGAR_ENTRADA, &[])?;
        self.orden(usb, PURGAR, PURGAR_SALIDA, &[])?;
        self.estado.tomar().reabrir = true;
        Ok(())
    }

    fn cerrar(&self, usb: &Usb) {
        let _ = self.orden(usb, CERRAR, 0, &[]);
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let (reloj, maximo) = if self.es_3410 { (923_077u32, 921_600) } else { (461_538, 460_800) };
        if modo.baudios == 0 || modo.baudios > maximo {
            return Err(Fallo::nuevo(Causa::Argumento, "velocidad fuera de lo que da el TI"));
        }
        let divisor = u16::try_from((reloj + modo.baudios / 2) / modo.baudios)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "esa velocidad es demasiado baja para el TI"))?;
        if !(5..=8).contains(&modo.bits) {
            return Err(Fallo::no_soportado("otro número de bits que de 5 a 8"));
        }
        let mut banderas = AVISOS_MODEM | DMA_SOLO;
        let paridad = match modo.paridad {
            Paridad::Ninguna => 0,
            Paridad::Impar => 1,
            Paridad::Par => 2,
            Paridad::Marca => 3,
            Paridad::Espacio => 4,
        };
        if paridad != 0 {
            banderas |= REVISAR_PARIDAD;
        }
        match modo.flujo {
            Flujo::Ninguno => {}
            Flujo::RtsCts => banderas |= RTS_ENTRADA | CTS_SALIDA,
            Flujo::XonXoff => banderas |= X_ENTRADA | X_SALIDA,
            Flujo::DtrDsr => return Err(Fallo::no_soportado("control de flujo DTR/DSR en el TI")),
        }
        let paradas = match modo.paradas {
            Paradas::Una => 0,
            Paradas::UnaYMedia => 1,
            Paradas::Dos => 2,
        };
        let mut c: Vec<u8> = Vec::with_capacity(10);
        c.extend_from_slice(&divisor.to_be_bytes());
        c.extend_from_slice(&banderas.to_be_bytes());
        c.extend_from_slice(&[modo.bits - 5, paridad, paradas, 0x11, 0x13, self.modo_uart]);
        self.orden(usb, CONFIGURAR, 0, &c)?;
        let mut e = self.estado.tomar();
        if e.reabrir {
            self.abrir_y_arrancar(usb)?;
            e.reabrir = false;
        }
        Ok(ModoSerial { baudios: reloj / u32::from(divisor.max(1)), ..*modo })
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mcr = if dtr { MCR_DTR } else { 0 } | if rts { MCR_RTS } else { 0 };
        let mut e = self.estado.tomar();
        self.registro(usb, 4, MCR_DTR | MCR_RTS | MCR_LAZO, mcr)?;
        e.mcr = mcr;
        Ok(())
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        self.registro(usb, 2, LCR_CORTE, if activo { LCR_CORTE } else { 0 })
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(comun_periferico::uart::lineas(self.leer_estado(usb)?.0))
    }

    /// Avisos de un puerto: código y dato. Solo se leen en el de un puerto.
    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let [codigo, dato] = paquete else { return };
        let (puerto, que) = (u16::from(codigo >> 6 & 1), codigo & 0x0f);
        if *codigo == 0xff || UART1 + puerto != self.puerto {
            return;
        }
        match que {
            // Error de datos: el LSR con sus bits en este orden.
            0x03 => {
                let e = &mut recibido.errores;
                e.desborde = e.desborde.saturating_add(u64::from(dato & 0x01 != 0));
                e.paridad = e.paridad.saturating_add(u64::from(dato & 0x02 != 0));
                e.trama = e.trama.saturating_add(u64::from(dato & 0x04 != 0));
                e.cortes = e.cortes.saturating_add(u64::from(dato & 0x08 != 0));
            }
            0x04 => recibido.lineas = Some(comun_periferico::uart::lineas(*dato)),
            _ => {}
        }
    }

    fn vaciar(&self, usb: &Usb, entrada: bool, salida: bool) -> Result<(), Fallo> {
        if entrada {
            self.orden(usb, PURGAR, PURGAR_ENTRADA, &[])?;
        }
        if salida {
            self.orden(usb, PURGAR, PURGAR_SALIDA, &[])?;
        }
        Ok(())
    }

    fn transmisor_vacio(&self, usb: &Usb, _recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        // El 3410 distingue el vacío de sus dos registros.
        let mascara = if self.es_3410 { 0x40 } else { 0x20 };
        Ok(Some(self.leer_estado(usb)?.1 & mascara != 0))
    }
}
