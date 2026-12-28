//! Los Ralink anteriores al RT2800 (802.11a/b/g): RT2400 y RT2500 por PCI
//! (`pci25`), RT2570 por USB (`usb25`), RT2561 y RT2661 por PCI (`rt61`) y
//! RT2573 por USB (`rt73`). Todos se manejan igual desde fuera (`estado`): cada
//! familia cumple `Circuito`, y el servicio cifra, numera y elige la tasa.

mod anillo;
mod estado;
mod mac61;
mod pci25;
mod rt61;
mod rt73;
mod tablas;
mod usb25;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Acceso, Banda, CapacidadesBanda, ControladorWifi, Edca, Enviada, ErrorTx, Mac, TASAS_LEGADAS, Tasa, Trama,
};
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo};
use mediatek_wifi::bytes;
use mediatek_wifi::registros::Bus;

/// Datos de las reglas de `modulo!`.
pub const PCI_25: u64 = 2;
pub const PCI_61: u64 = 3;
pub const USB_25: u64 = 4;
pub const USB_73: u64 = 5;
/// El 050d:7050 salió con un chip y después con el otro.
pub const USB_25_O_73: u64 = 6;

/// Cómo sigue el reloj del chip (TSF) a la red.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sincronia {
    Ninguna,
    /// Sigue las balizas del punto.
    Estacion,
    /// Las manda él.
    Punto,
}

impl Sincronia {
    /// El valor del campo `TSF_SYNC`, el mismo en las cuatro familias.
    fn codigo(self) -> u32 {
        match self {
            Sincronia::Ninguna => 0,
            Sincronia::Estacion => 1,
            Sincronia::Punto => 3,
        }
    }
}

/// Los parámetros de la red que van a registros.
#[derive(Clone, Copy)]
pub struct Erp {
    pub ranura_corta: bool,
    pub preambulo_corto: bool,
    /// Tasas obligatorias, con el bit 0 en la primera que admite la banda.
    pub basicas: u32,
    /// Entre balizas, en unidades de 1024 µs.
    pub intervalo: u16,
}

/// Qué deja pasar el chip. Las de grupo pasan siempre.
#[derive(Clone, Copy, Default)]
pub struct Filtrado {
    pub monitor: bool,
    pub punto: bool,
    pub fcs_mal: bool,
    pub control: bool,
}

/// Una trama por mandar.
#[derive(Clone, Copy)]
pub struct Salida<'a> {
    /// Cabecera 802.11 y cuerpo, sin FCS.
    pub trama: &'a [u8],
    /// Posición en `TASAS_LEGADAS`.
    pub tasa: usize,
    pub preambulo_corto: bool,
    pub acuse: bool,
    /// El chip le escribe la hora (balizas y respuestas a sondas).
    pub hora: bool,
    pub acceso: Acceso,
    pub edca: Edca,
    pub marca: u32,
    pub estacion: Option<u16>,
}

/// Lo que se recogió del chip.
#[derive(Default)]
pub struct Llegada {
    pub tramas: Vec<Trama>,
    pub enviadas: Vec<Enviada>,
    /// Un bit por `Acceso` que vuelve a tener lugar.
    pub hay_lugar: u8,
    pub errores: u32,
}

/// Una familia de chips.
pub trait Circuito: Send {
    fn nombre(&self) -> String;
    fn mac(&self) -> Mac;
    fn bandas(&self) -> Vec<CapacidadesBanda>;
    /// Arranca el chip desde cero: colas, registros y BBP.
    fn encender(&mut self) -> Result<(), Fallo>;
    fn apagar(&mut self);
    fn sintonizar(&mut self, banda: Banda, numero: u8, dbm: i8) -> Result<(), Fallo>;
    fn direccion(&mut self, m: &Mac);
    fn bssid(&mut self, m: &Mac);
    fn sincronizar(&mut self, como: Sincronia);
    fn erp(&mut self, e: &Erp);
    /// Los parámetros por categoría, en los chips que los guardan en registros.
    fn edca(&mut self, _e: &[Edca; 4]) {}
    fn filtrar(&mut self, f: &Filtrado);
    fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx>;
    /// Deja la baliza que el chip repite, o la quita.
    fn baliza(&mut self, b: Option<&Salida<'_>>) -> Result<(), Fallo>;
    fn recoger(&mut self, numero: u32) -> Llegada;
    /// Duerme la radio hasta poco antes de la baliza que hace `balizas`, con
    /// `intervalo` TU entre ellas.
    fn dormir(&mut self, balizas: u8, intervalo: u16) -> Result<(), Fallo>;
    fn despertar(&mut self) -> Result<(), Fallo>;
    /// El chip se despierta solo antes de la baliza.
    fn despierta_solo(&self) -> bool;
    fn ausente(&self) -> bool;
    fn fallo(&self) -> Option<String>;
    fn despertar_bus(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
}

/// Los chips por USB de estas familias no dicen si una trama llegó, así que el
/// servicio no tiene con qué bajar la tasa. Lo hace el equipo con la señal de lo
/// que recibe de cada otro extremo: la sensibilidad que la norma exige a cada
/// tasa OFDM (802.11, 17.3.10.1) y a la de 11 Mb/s deja margen de sobra sobre la
/// de un chip; las más lentas de CCK van escalonadas por debajo.
#[derive(Default)]
struct Tasador {
    senales: Vec<(Mac, i8)>,
}

/// La señal mínima, en dBm, de cada tasa de `TASAS_LEGADAS`.
const SENSIBILIDAD: [i8; 12] = [-90, -84, -80, -76, -82, -81, -79, -77, -74, -70, -66, -65];

impl Tasador {
    /// Las que se recuerdan a la vez.
    const MAXIMO: usize = 32;

    fn oida(&mut self, trama: &[u8], senal: i8) {
        let Some(de) = bytes::mac_en(trama, 10) else { return };
        match self.senales.iter_mut().find(|s| s.0 == de) {
            // Media móvil: una trama suelta no cambia la tasa.
            Some(s) => s.1 = ((i16::from(s.1) * 7 + i16::from(senal)) / 8) as i8,
            None => {
                if self.senales.len() >= Tasador::MAXIMO {
                    self.senales.remove(0);
                }
                self.senales.push((de, senal));
            }
        }
    }

    /// La que se pide o, si la señal no da, la más rápida que sí.
    fn tasa(&self, trama: &[u8], pedida: usize) -> usize {
        let para = bytes::mac_en(trama, 4);
        let Some(&(_, senal)) = para.and_then(|p| self.senales.iter().find(|s| s.0 == p)) else { return pedida };
        let tope = TASAS_LEGADAS.get(pedida).copied().unwrap_or(10);
        (0..TASAS_LEGADAS.len())
            .filter(|&i| TASAS_LEGADAS[i] <= tope && SENSIBILIDAD[i] <= senal && (i >= 4) == (pedida >= 4))
            .max_by_key(|&i| TASAS_LEGADAS[i])
            // Ni la más lenta de su clase: se queda en ella (6 o 1 Mb/s).
            .unwrap_or(if pedida >= 4 { 4 } else { 0 })
    }
}

/// Abre el aparato según el dato de su regla.
pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, diario, .. } = contexto;
    let (aparato, dato) = match aparato {
        AparatoModulo::Usb(u) if dato == USB_25_O_73 => {
            let cual = if es_rt2573(&*u) { USB_73 } else { USB_25 };
            (AparatoModulo::Usb(u), cual)
        }
        otro => (otro, dato),
    };
    let circuito: Box<dyn Circuito> = match (aparato, dato) {
        (AparatoModulo::Pci(a), PCI_25) => Box::new(pci25::Chip::abrir(a, &avisos)?),
        (AparatoModulo::Pci(a), PCI_61) => Box::new(rt61::Chip::abrir(a, &avisos, &firmware)?),
        (otro, USB_25) => Box::new(usb25::Chip::abrir(otro.usb()?, avisos.duplicar()?)?),
        (otro, USB_73) => Box::new(rt73::Chip::abrir(otro.usb()?, avisos.duplicar()?, &firmware)?),
        _ => return Err(Fallo::no_soportado("este Ralink por este bus")),
    };
    Ok(Box::new(estado::Antiguo::nuevo(circuito, avisos, diario)?))
}

/// El RT2573 contesta su identificador en un registro de 32 bits que el RT2570
/// no tiene.
fn es_rt2573(u: &dyn AparatoUsb) -> bool {
    let p = Pedido { tipo: tipo::FABRICANTE, pedido: 7, valor: 0, indice: 0x3000 };
    let mut id = [0u8; 4];
    matches!(u.control_entrada(p, &mut id, 500), Ok(4)) && u32::from_le_bytes(id) >> 4 & 0xffff == 0x2573
}

/// El campo de `n` bits que empieza en el bit `desde`.
fn campo(v: u32, desde: u32, n: u32) -> u32 {
    v >> desde & (u32::MAX >> (32 - n.clamp(1, 32)))
}

/// Los campos de la cabecera de radio (PLCP) que arma el equipo.
struct Plcp {
    senal: u8,
    servicio: u8,
    bajo: u8,
    alto: u8,
    ofdm: bool,
}

/// El código de cada tasa de `TASAS_LEGADAS` en el PLCP de estos chips.
const SENAL: [u8; 12] = [0x00, 0x01, 0x02, 0x03, 0x0b, 0x0f, 0x0a, 0x0e, 0x09, 0x0d, 0x08, 0x0c];

/// El de una trama de `largo` bytes sin FCS. En CCK el largo va en µs; en OFDM,
/// en bytes partidos en dos de 6 bits (802.11, 17.3 y 16.2).
fn plcp(largo: usize, tasa: usize, preambulo_corto: bool) -> Plcp {
    let tasa = tasa.min(TASAS_LEGADAS.len() - 1);
    let bytes = largo.saturating_add(4).min(0x0fff) as u32;
    let mut p = Plcp { senal: SENAL[tasa], servicio: 0x04, bajo: 0, alto: 0, ofdm: tasa >= 4 };
    if p.ofdm {
        p.alto = (bytes >> 6 & 0x3f) as u8;
        p.bajo = (bytes & 0x3f) as u8;
        return p;
    }
    let x100k = u32::from(TASAS_LEGADAS[tasa]);
    let (mut us, resto) = (bytes * 80 / x100k, bytes * 80 % x100k);
    if resto != 0 {
        us += 1;
        // A 11 Mb/s los microsegundos no alcanzan a decir el largo.
        if x100k == 110 && resto <= 30 {
            p.servicio |= 0x80;
        }
    }
    p.alto = (us >> 8) as u8;
    p.bajo = us as u8;
    if preambulo_corto && tasa > 0 {
        p.senal |= 0x08;
    }
    p
}

/// La tasa de una recibida. `en_100k`: en CCK el chip da la tasa y no el código.
fn tasa_recibida(senal: u8, ofdm: bool, en_100k: bool) -> Option<Tasa> {
    let x100k = if ofdm {
        TASAS_LEGADAS.get(4 + SENAL[4..].iter().position(|s| *s == senal)?).copied()?
    } else if en_100k {
        u16::from(senal)
    } else {
        *TASAS_LEGADAS.get(SENAL[..4].iter().position(|s| *s == senal & !0x08)?)?
    };
    TASAS_LEGADAS.contains(&x100k).then_some(Tasa::Legado { x100k, preambulo_corto: false })
}

/// Una palabra de la EEPROM (16 bits, en el orden en que se guardó).
fn palabra(eeprom: &[u8], n: usize) -> u16 {
    bytes::le16(eeprom, n * 2).unwrap_or(0xffff)
}

/// Bits del registro por el que se maneja una EEPROM serie 93C46/66.
const EE_RELOJ: u32 = 1 << 1;
const EE_ELEGIDA: u32 = 1 << 2;
const EE_DATO_A: u32 = 1 << 3;
const EE_DATO_DE: u32 = 1 << 4;
const EE_ES_93C46: u32 = 1 << 5;

/// Lee una EEPROM 93Cx6 moviendo sus patas por `registro` (Microwire: elegirla,
/// orden `110` y dirección, y 16 bits de respuesta, el más alto primero).
fn leer_93cx6(bus: &mut dyn Bus, registro: u32, destino: &mut [u8]) -> Result<(), Fallo> {
    let inicial = bus.leer(registro);
    if inicial == u32::MAX {
        return Err(Fallo::ausente("el chip no contesta al leer su EEPROM"));
    }
    let ancho: u32 = if inicial & EE_ES_93C46 != 0 { 6 } else { 8 };
    let base = inicial & !(EE_RELOJ | EE_ELEGIDA | EE_DATO_A | EE_DATO_DE);
    fn mover(bus: &mut dyn Bus, registro: u32, valor: u32) {
        bus.escribir(registro, valor);
        controlador::espera::pausa_us(1);
    }
    for (n, par) in destino.chunks_mut(2).enumerate() {
        let mut valor = 0u16;
        if n < 1 << ancho {
            mover(bus, registro, base | EE_ELEGIDA);
            let orden = 0b110 << ancho | n as u32;
            for i in (0..ancho + 3).rev() {
                let bit = if orden >> i & 1 != 0 { EE_DATO_A } else { 0 };
                mover(bus, registro, base | EE_ELEGIDA | bit);
                mover(bus, registro, base | EE_ELEGIDA | bit | EE_RELOJ);
                mover(bus, registro, base | EE_ELEGIDA | bit);
            }
            for _ in 0..16 {
                mover(bus, registro, base | EE_ELEGIDA | EE_RELOJ);
                valor = valor << 1 | u16::from(bus.leer(registro) & EE_DATO_DE != 0);
                mover(bus, registro, base | EE_ELEGIDA);
            }
            mover(bus, registro, base);
        } else {
            valor = 0xffff;
        }
        for (d, v) in par.iter_mut().zip(valor.to_le_bytes()) {
            *d = v;
        }
    }
    Ok(())
}

/// La dirección, en las palabras 2 a 4 de la EEPROM de las cuatro familias.
fn mac_de_eeprom(eeprom: &[u8]) -> Result<Mac, Fallo> {
    let m = bytes::mac_en(eeprom, 4).ok_or_else(|| Fallo::protocolo("la EEPROM quedó corta"))?;
    if m == [0; 6] || m == [0xff; 6] || m[0] & 1 != 0 {
        return Err(Fallo::protocolo("la EEPROM no trae una dirección válida"));
    }
    Ok(m)
}

/// Comprueba la suma (CRC ITU-T) con que terminan `rt2561.bin`, `rt2661.bin` y
/// `rt73.bin`: se calcula sobre todo menos los dos últimos bytes y dos ceros.
fn firmware_bueno(datos: &[u8], largo: usize, nombre: &str) -> Result<(), Fallo> {
    let Some((cuerpo, [alto, bajo])) = datos.split_last_chunk::<2>() else {
        return Err(Fallo::protocolo(alloc::format!("{} está vacío", nombre)));
    };
    let suma = cuerpo.iter().chain([0u8, 0].iter()).fold(0u16, |mut crc, b| {
        crc ^= u16::from(*b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 };
        }
        crc
    });
    if datos.len() != largo || suma != u16::from_be_bytes([*alto, *bajo]) {
        return Err(Fallo::protocolo(alloc::format!("{} está dañado: {} bytes, se esperaban {}", nombre, datos.len(), largo)));
    }
    Ok(())
}
