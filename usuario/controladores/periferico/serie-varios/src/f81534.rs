//! Fintek F81532 y F81534 (los que no son de la serie A): cuatro UART 16550
//! detrás de pedidos de registro, con un solo par de puntos bulk partido en
//! bloques de 128 bytes, uno por puerto. Qué puertos existen y en qué modo
//! quedan está en la memoria del chip.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_periferico::serie::{Chip, Recibido};
use comun_periferico::uart::{self, DLL, DLM, FCR, IER, LCR, LSR, MCR, MSR};
use comun_periferico::usb::Usb;
use controlador::familias::periferico::{Flujo, InfoSerie, LineasSerie, ModoSerial};
use controlador::{Causa, Fallo, espera};

const PEDIDO: u8 = 0xa0;
const UART: u16 = 0x1200;
const PASO: u16 = 0x10;
const RELOJ: u16 = 0x08;
const AJUSTE: u16 = 0x09;
const BLOQUE: usize = 128;
const DATOS: usize = 124;
const PUERTOS: usize = 4;
const ES_RECIBIDO: u8 = 0x01;
const ES_ESCRITURA: u8 = 0x02;
const ES_VACIO: u8 = 0x03;
const ES_LINEAS: u8 = 0x04;
/// Reloj de la UART encendido y un bit de retardo al mandar (sin él se rompen
/// tramas entre 384000 y 500000 baudios).
const RELOJ_FIJO: u8 = 0x01 | 0x08;
const RS485: u8 = 0x10;
const RS485_INVERTIDO: u8 = 0x20;
/// Las cuatro bases de baudios y cómo se eligen.
const BASES: [(u32, u8); 4] = [(115_200, 0x00), (921_600, 0x06), (1_152_000, 0x02), (1_500_000, 0x04)];
/// Las patas `(registro, bit)` que manejan el transceptor de cada puerto.
const PATAS: [[(u16, u8); 3]; PUERTOS] = [
    [(0x2ae8, 0x80), (0x2a90, 0x20), (0x2a90, 0x10)],
    [(0x2ae8, 0x40), (0x2ae8, 0x01), (0x2ae8, 0x08)],
    [(0x2a90, 0x01), (0x2ae8, 0x04), (0x2a80, 0x40)],
    [(0x2a90, 0x08), (0x2a90, 0x04), (0x2a90, 0x02)],
];
// La memoria del chip, por su bus SPI.
const SPI_FIN: u16 = 0x1001;
const SPI_SIGUE: u16 = 0x1002;
const SPI_ESTADO: u16 = 0x1003;
const SPI_DATO: u16 = 0x1004;
const SPI_LEER: u8 = 0x03;
const CONFIGURACION_PROPIA: u32 = 0x2f00;
const CONFIGURACION_DE_FABRICA: u32 = 0x3000;
const MARCA_PROPIA: u8 = 0xf0;
const NO_DISPONIBLE: u8 = 0x88;

fn poner(usb: &Usb, registro: u16, valor: u8) -> Result<(), Fallo> {
    // El aparato puede no contestar cuando está cargado: se insiste.
    let mut ultimo = usb.control_salida(0x40, PEDIDO, registro, 0, &[valor]);
    for _ in 0..3 {
        if ultimo.is_ok() {
            break;
        }
        ultimo = usb.control_salida(0x40, PEDIDO, registro, 0, &[valor]);
    }
    ultimo
}

fn leer(usb: &Usb, registro: u16) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    if usb.control_entrada(0xc0, PEDIDO, registro, 0, &mut b)? != 1 {
        return Err(Fallo::protocolo("el F81534 no contestó un registro"));
    }
    Ok(b[0])
}

fn esperar_spi(usb: &Usb) -> Result<(), Fallo> {
    for _ in 0..20 {
        let e = leer(usb, SPI_ESTADO)?;
        if e & 0x03 == 0 && e & 0x04 != 0 {
            return poner(usb, SPI_ESTADO, e & !0x04);
        }
    }
    Err(Fallo::plazo("el bus de la memoria del F81534"))
}

fn poner_spi(usb: &Usb, registro: u16, valor: u8) -> Result<(), Fallo> {
    poner(usb, registro, valor)?;
    esperar_spi(usb)
}

fn leer_memoria(usb: &Usb, direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
    let [_, alto, medio, bajo] = direccion.to_be_bytes();
    for b in [SPI_LEER, alto, medio, bajo] {
        poner_spi(usb, SPI_SIGUE, b)?;
    }
    let total = destino.len();
    for (i, d) in destino.iter_mut().enumerate() {
        // Una escritura cualquiera genera el pulso de lectura; la última lo termina.
        poner_spi(usb, if i + 1 == total { SPI_FIN } else { SPI_SIGUE }, 0xf1)?;
        *d = leer(usb, SPI_DATO)?;
        esperar_spi(usb)?;
    }
    Ok(())
}

/// Un puerto con su RX a tierra no está cableado: se ve como un corte al soltar
/// el lazo interno.
fn sin_cablear(usb: &Usb, fisico: usize) -> Result<bool, Fallo> {
    let base = UART + PASO * fisico as u16;
    if leer(usb, base + MSR)? & 0xf0 != 0xf0 {
        return Ok(false);
    }
    poner(usb, base + FCR, 0x07)?;
    let antes = leer(usb, base + MCR)?;
    poner(usb, base + MCR, uart::MCR_LAZO)?;
    poner(usb, base + MCR, 0)?;
    espera::pausa_ms(60);
    let lsr = leer(usb, base + LSR)?;
    poner(usb, base + MCR, antes)?;
    Ok(lsr & uart::LSR_CORTE != 0)
}

/// Lee la configuración, deja los transceptores en su modo y devuelve un chip
/// por cada puerto que existe.
pub fn preparar(usb: &Usb) -> Result<Vec<Box<dyn Chip>>, Fallo> {
    let mut marca = [0u8; 1];
    leer_memoria(usb, CONFIGURACION_PROPIA, &mut marca)?;
    let donde = if marca[0] == MARCA_PROPIA { CONFIGURACION_PROPIA + 1 } else { CONFIGURACION_DE_FABRICA };
    let mut conf = [0u8; 12];
    leer_memoria(usb, donde, &mut conf)?;
    let mut fisicos = Vec::with_capacity(PUERTOS);
    for f in 0..PUERTOS {
        if conf[f] & NO_DISPONIBLE == 0 && !sin_cablear(usb, f)? {
            fisicos.push(f);
        }
    }
    if fisicos.is_empty() {
        // Los primeros no guardaban nada: son de cuatro puertos.
        fisicos.extend(0..PUERTOS);
    }
    let comun = Arc::new(Compartido::default());
    let mut chips: Vec<Box<dyn Chip>> = Vec::with_capacity(fisicos.len());
    let mapa: Vec<usize> = fisicos.clone();
    for (indice, &fisico) in fisicos.iter().enumerate() {
        let base = UART + PASO * fisico as u16;
        // Sin interrupción de línea: con ella y un desborde, el chip se cuelga.
        poner(usb, base + IER, uart::IER_DATOS | uart::IER_VACIO | uart::IER_MODEM)?;
        // Los más nuevos arrancan con el transceptor apagado.
        let mut patas = conf[4 + fisico];
        if patas >= 7 {
            patas = conf[8 + fisico];
            if patas >= 7 {
                patas = 1;
            }
        }
        for (i, &(registro, bit)) in PATAS[fisico].iter().enumerate() {
            let v = leer(usb, registro)?;
            poner(usb, registro, v & !bit | if patas & (1 << i) != 0 { bit } else { 0 })?;
        }
        let reloj = RELOJ_FIJO
            | match conf[fisico] & 0x03 {
                0x03 => RS485 | RS485_INVERTIDO,
                0x01 => RS485,
                _ => 0,
            };
        chips.push(Box::new(F81534 {
            indice,
            fisico,
            mapa: mapa.clone(),
            comun: Arc::clone(&comun),
            registros: Mutex::new(Registros { reloj, lcr: 3, mcr: uart::MCR_OUT2 }),
        }));
    }
    Ok(chips)
}

#[derive(Clone, Copy)]
struct Puerto {
    /// El transmisor avisó que quedó vacío y no se le mandó nada desde entonces.
    vacio: bool,
    lineas: Option<u8>,
    errores: u8,
}

impl Default for Puerto {
    fn default() -> Puerto {
        Puerto { vacio: true, lineas: None, errores: 0 }
    }
}

#[derive(Default)]
struct Compartido {
    puertos: Mutex<[Puerto; PUERTOS]>,
}

struct Registros {
    reloj: u8,
    lcr: u8,
    mcr: u8,
}

pub struct F81534 {
    /// El puerto como lo ve el sistema.
    indice: usize,
    /// El puerto del chip.
    fisico: usize,
    /// Qué puerto del chip es cada puerto del sistema.
    mapa: Vec<usize>,
    comun: Arc<Compartido>,
    registros: Mutex<Registros>,
}

impl F81534 {
    fn registro(&self, r: u16) -> u16 {
        UART + PASO * self.fisico as u16 + r
    }
}

impl Chip for F81534 {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("Fintek F81532/F81534"),
            baudios_minimos: 50,
            baudios_maximos: 1_500_000,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn abrir(&self, usb: &Usb) -> Result<(), Fallo> {
        poner(usb, self.registro(FCR), 0x07)?;
        let msr = leer(usb, self.registro(MSR))?;
        self.comun.puertos.tomar()[self.fisico] = Puerto { lineas: Some(msr), ..Puerto::default() };
        Ok(())
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if modo.flujo != Flujo::Ninguno {
            return Err(Fallo::no_soportado("control de flujo en el F81534"));
        }
        let Some(&(base, bits)) =
            BASES.iter().find(|(base, _)| modo.baudios != 0 && modo.baudios <= *base && base % modo.baudios == 0)
        else {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                "el F81534 solo genera divisores exactos de 115200, 921600, 1152000 o 1500000",
            ));
        };
        let divisor = u16::try_from(base / modo.baudios)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "esa velocidad es demasiado baja"))?;
        let formato = uart::formato(modo)?;
        let mut r = self.registros.tomar();
        r.reloj = r.reloj & !0x06 | bits;
        poner(usb, self.registro(RELOJ), r.reloj)?;
        let lento = modo.baudios <= 1200;
        poner(usb, self.registro(AJUSTE), if lento { 0xc3 } else { 0xcf })?;
        poner(usb, self.registro(FCR), if lento { 0x01 } else { 0x81 })?;
        let lcr = formato | r.lcr & uart::LCR_CORTE;
        poner(usb, self.registro(LCR), uart::LCR_DLAB)?;
        poner(usb, self.registro(DLL), divisor as u8)?;
        poner(usb, self.registro(DLM), (divisor >> 8) as u8)?;
        poner(usb, self.registro(LCR), lcr)?;
        r.lcr = lcr;
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut r = self.registros.tomar();
        r.mcr = uart::MCR_OUT2 | if dtr { uart::MCR_DTR } else { 0 } | if rts { uart::MCR_RTS } else { 0 };
        poner(usb, self.registro(MCR), r.mcr)
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        let mut r = self.registros.tomar();
        r.lcr = r.lcr & !uart::LCR_CORTE | if activo { uart::LCR_CORTE } else { 0 };
        poner(usb, self.registro(LCR), r.lcr)
    }

    fn lineas(&self, usb: &Usb, _recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        Ok(uart::lineas(leer(usb, self.registro(MSR))?))
    }

    fn repartir(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) -> Vec<(usize, Vec<u8>)> {
        let todo = core::mem::take(paquete);
        let mut salidas: [Vec<u8>; PUERTOS] = Default::default();
        let mut puertos = self.comun.puertos.tomar();
        for bloque in todo.chunks_exact(BLOQUE) {
            let fisico = usize::from(bloque[0]);
            let (Some(p), Some(salida)) = (puertos.get_mut(fisico), salidas.get_mut(fisico)) else { continue };
            match bloque[1] {
                ES_VACIO => p.vacio = true,
                ES_LINEAS => p.lineas = Some(bloque[3]),
                ES_RECIBIDO => {
                    let largo = usize::from(bloque[2]).min(DATOS);
                    // De a pares: el byte y el estado de la línea cuando llegó.
                    for par in bloque[4..4 + largo].chunks_exact(2) {
                        p.errores |= par[1] & (uart::LSR_DESBORDE | uart::LSR_PARIDAD | uart::LSR_TRAMA | uart::LSR_CORTE);
                        salida.push(par[0]);
                    }
                }
                _ => {}
            }
        }
        let propio = &mut puertos[self.fisico];
        uart::anotar(core::mem::take(&mut propio.errores), recibido);
        recibido.vacio = Some(propio.vacio);
        if let Some(msr) = propio.lineas {
            recibido.lineas = Some(uart::lineas(msr));
        }
        let mut ajenos = Vec::new();
        for (indice, &fisico) in self.mapa.iter().enumerate() {
            let datos = salidas.get_mut(fisico).map(core::mem::take).unwrap_or_default();
            if indice == self.indice {
                *paquete = datos;
            } else if !datos.is_empty() {
                ajenos.push((indice, datos));
            }
        }
        ajenos
    }

    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        let vacio = self.comun.puertos.tomar()[self.fisico].vacio;
        Ok(Some(if vacio { DATOS } else { 0 }))
    }

    /// Los cuatro bloques van siempre; solo el del puerto lleva datos.
    fn enmarcar_trozo(&self, trozo: &[u8]) -> Option<Vec<u8>> {
        self.comun.puertos.tomar()[self.fisico].vacio = false;
        let mut m = alloc::vec![0u8; BLOQUE * PUERTOS];
        for (i, bloque) in m.chunks_exact_mut(BLOQUE).enumerate() {
            bloque[0] = i as u8;
            bloque[1] = ES_ESCRITURA;
            if i == self.fisico {
                let n = trozo.len().min(DATOS);
                bloque[2] = n as u8;
                bloque[4..4 + n].copy_from_slice(&trozo[..n]);
            }
        }
        Some(m)
    }

    fn largo_de_escritura(&self) -> usize {
        BLOQUE * PUERTOS
    }
}
