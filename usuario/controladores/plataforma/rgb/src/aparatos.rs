//! Lo que cada controlador de luces entiende. Los registros y tramas salen de
//! lo que documentaron OpenRGB y openrazer (I-117); aquí no se guarda nada en
//! la memoria permanente del aparato.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::AparatoI2c;
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto};
use controlador::{Fallo, espera};

const PLAZO: u32 = 500;

/// Efectos que se ofrecen, en orden; cada aparato usa los primeros que admite.
pub const EFECTOS: [&str; 6] = ["apagado", "fijo", "respiración", "parpadeo", "ciclo de colores", "arcoíris"];

pub trait Luz: Send {
    fn nombre(&self) -> &'static str;
    /// Las zonas que tiene.
    fn zonas(&self) -> Vec<String>;
    /// Cuántos de `EFECTOS` admite.
    fn efectos(&self) -> usize;
    /// Pone una zona. `color` ya lleva el brillo aplicado.
    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo>;
    fn presente(&self) -> bool {
        true
    }
}

// --- HID por la tubería de control --------------------------------------------------------------

/// Tipos de informe de HID (1.11, 7.2).
const SALIDA: u16 = 2;
const CARACTERISTICA: u16 = 3;

struct Hid {
    usb: Box<dyn AparatoUsb>,
    interfaz: u8,
}

impl Hid {
    fn nuevo(mut usb: Box<dyn AparatoUsb>, interfaz: u8) -> Result<Hid, Fallo> {
        usb.tomar_interfaz(interfaz).map_err(|f| f.en("al tomar la interfaz de las luces"))?;
        Ok(Hid { usb, interfaz })
    }

    /// SET_REPORT; `datos` incluye el identificador si el informe lo lleva.
    fn mandar(&self, tipo: u16, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let pedido = Pedido { tipo: 0x21, pedido: 0x09, valor: tipo << 8 | u16::from(id), indice: u16::from(self.interfaz) };
        self.usb.control_salida(pedido, datos, PLAZO).map_err(|f| f.en(&format!("al mandar el informe {:#04x}", id)))
    }

    /// GET_REPORT de característica; devuelve cuántos bytes llegaron.
    fn pedir(&self, id: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
        let pedido = Pedido { tipo: 0xa1, pedido: 0x01, valor: CARACTERISTICA << 8 | u16::from(id), indice: u16::from(self.interfaz) };
        self.usb.control_entrada(pedido, destino, PLAZO).map_err(|f| f.en(&format!("al pedir el informe {:#04x}", id)))
    }

    /// El punto de interrupción de entrada de la interfaz.
    fn entrada(&self) -> Result<u8, Fallo> {
        self.usb
            .interfaces()
            .iter()
            .find(|i| i.numero == self.interfaz)
            .and_then(|i| i.punto(TipoPunto::Interrupcion, true))
            .map(|p| p.direccion)
            .ok_or_else(|| Fallo::protocolo("la interfaz no tiene punto de entrada"))
    }
}

// --- ASUS Aura (placas, por USB) -----------------------------------------------------------------

struct Aura {
    hid: Hid,
    /// Canales: cuántos LED lleva cada uno.
    canales: Vec<u8>,
}

fn aura_trama(hid: &Hid, cabeza: &[u8]) -> Result<(), Fallo> {
    let mut t = [0u8; 65];
    t[0] = 0xec;
    t[1..1 + cabeza.len()].copy_from_slice(cabeza);
    hid.mandar(SALIDA, 0xec, &t)
}

pub fn aura(usb: Box<dyn AparatoUsb>) -> Result<Box<dyn Luz>, Fallo> {
    let hid = Hid::nuevo(usb, 0)?;
    let punto = hid.entrada()?;
    // La tabla de configuración: 60 bytes desde el quinto de la respuesta.
    aura_trama(&hid, &[0xb0])?;
    let mut r = [0u8; 65];
    let n = hid.usb.leer(punto, &mut r, PLAZO).map_err(|f| f.en("al leer la tabla de configuración"))?;
    if n < 64 || r[1] != 0x30 {
        return Err(Fallo::protocolo(format!("Aura contestó {} bytes con código {:#04x} en vez de la tabla", n, r[1])));
    }
    let tabla = &r[4..64];
    let (fijos, direccionables) = (tabla[0x1b].min(16), tabla[0x02].min(4));
    let mut canales = Vec::new();
    if fijos != 0 {
        canales.push(fijos);
    }
    canales.extend(core::iter::repeat_n(1, usize::from(direccionables)));
    if canales.is_empty() {
        return Err(Fallo::protocolo("la tabla de Aura no declara ninguna zona"));
    }
    Ok(Box::new(Aura { hid, canales }))
}

impl Luz for Aura {
    fn nombre(&self) -> &'static str {
        "ASUS Aura"
    }

    fn zonas(&self) -> Vec<String> {
        (1..=self.canales.len()).map(|i| format!("canal {}", i)).collect()
    }

    fn efectos(&self) -> usize {
        6
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        // Los códigos de modo coinciden con el orden de `EFECTOS`.
        aura_trama(&self.hid, &[0x35, zona as u8, 0, 0, efecto])?;
        let primero: usize = self.canales.iter().take(zona).map(|&n| usize::from(n)).sum();
        let cuantos = usize::from(*self.canales.get(zona).ok_or_else(Fallo::ausente)?);
        // Caben 20 colores en la trama y 16 bits en la máscara.
        if primero + cuantos > 16 {
            return Err(Fallo::no_soportado("el color de un canal de Aura más allá del LED 16"));
        }
        let mascara = ((1u32 << cuantos) - 1) << primero;
        let mut t = [0u8; 64];
        t[0] = 0x36;
        t[1] = (mascara >> 8) as u8;
        t[2] = mascara as u8;
        for led in primero..primero + cuantos {
            t[4 + 3 * led..7 + 3 * led].copy_from_slice(&color);
        }
        aura_trama(&self.hid, &t[..4 + 3 * (primero + cuantos)])
    }
}

// --- Gigabyte RGB Fusion 2 (IT8297 y parientes, por USB) -----------------------------------------

struct Fusion {
    hid: Hid,
}

impl Fusion {
    fn orden(&self, a: u8, b: u8, c: u8) -> Result<(), Fallo> {
        let mut t = [0u8; 64];
        t[..4].copy_from_slice(&[0xcc, a, b, c]);
        self.hid.mandar(CARACTERISTICA, 0xcc, &t)
    }
}

pub fn fusion(usb: Box<dyn AparatoUsb>) -> Result<Box<dyn Luz>, Fallo> {
    let f = Fusion { hid: Hid::nuevo(usb, 0)? };
    f.orden(0x60, 0, 0)?;
    let mut r = [0u8; 64];
    let n = f.hid.pedir(0xcc, &mut r)?;
    if n < 56 {
        return Err(Fallo::protocolo(format!("Fusion dio un informe de {} bytes", n)));
    }
    Ok(Box::new(f))
}

impl Luz for Fusion {
    fn nombre(&self) -> &'static str {
        "Gigabyte RGB Fusion 2"
    }

    fn zonas(&self) -> Vec<String> {
        (1..=8).map(|i| format!("zona {}", i)).collect()
    }

    fn efectos(&self) -> usize {
        2
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let z = zona.min(7) as u8;
        let mut t = [0u8; 64];
        t[0] = 0xcc;
        t[1] = 0x20 + z;
        t[2..6].copy_from_slice(&(1u32 << z).to_le_bytes());
        // Efecto fijo; apagado es fijo en negro.
        t[11] = 1;
        t[12] = 255;
        let c = if efecto == 0 { [0; 3] } else { color };
        t[14..18].copy_from_slice(&[c[2], c[1], c[0], 0]);
        self.hid.mandar(CARACTERISTICA, 0xcc, &t)?;
        // Aplicar (el 5711 usa otra máscara).
        let alto = if self.hid.usb.producto() == 0x5711 { 0x07 } else { 0x00 };
        self.orden(0x28, 0xff, alto)
    }
}

// --- MSI Mystic Light (placas, por USB) ----------------------------------------------------------

struct Mystic {
    hid: Hid,
    informe: [u8; 185],
    largo: usize,
    /// Nombre y desplazamiento de cada zona dentro del informe.
    zonas: &'static [(&'static str, usize)],
}

const Z185: &[(&str, usize)] = &[("JRGB 1", 1), ("JRAINBOW 1", 31), ("JRAINBOW 2", 42), ("JCORSAIR", 53), ("placa", 74), ("JRGB 2", 174)];
const Z162: &[(&str, usize)] = &[("JRGB 1", 1), ("JRAINBOW 1", 11), ("JCORSAIR", 21), ("placa", 41), ("JRGB 2", 151)];
const Z112: &[(&str, usize)] = &[("JRGB 1", 1), ("JRAINBOW 1", 11), ("JCORSAIR", 21), ("placa", 41)];

pub fn mystic(usb: Box<dyn AparatoUsb>, interfaz: u8) -> Result<Box<dyn Luz>, Fallo> {
    let hid = Hid::nuevo(usb, interfaz)?;
    let mut informe = [0u8; 185];
    let largo = hid.pedir(0x52, &mut informe)?;
    let zonas = match largo {
        185 => Z185,
        162 => Z162,
        112 => Z112,
        n => return Err(Fallo::no_soportado(&format!("un MSI cuyo informe de luces mide {} bytes", n))),
    };
    Ok(Box::new(Mystic { hid, informe, largo, zonas }))
}

impl Luz for Mystic {
    fn nombre(&self) -> &'static str {
        "MSI Mystic Light"
    }

    fn zonas(&self) -> Vec<String> {
        self.zonas.iter().map(|z| String::from(z.0)).collect()
    }

    fn efectos(&self) -> usize {
        4
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let &(nombre, i) = self.zonas.get(zona).ok_or_else(Fallo::ausente)?;
        let z = self.informe.get_mut(i..i + 9).ok_or_else(|| Fallo::protocolo("zona fuera del informe"))?;
        z[0] = efecto;
        z[1..4].copy_from_slice(&color);
        // La de Corsair solo tiene efecto y color.
        if nombre != "JCORSAIR" {
            // Velocidad en los bits 0-1; brillo a tope en 2-6.
            z[4] = z[4] & 0x83 | 10 << 2;
            // Color propio, sin seguir a otra zona.
            z[8] = 0x80;
        }
        // El último byte pide guardar: no.
        self.informe[self.largo - 1] = 0;
        self.hid.mandar(CARACTERISTICA, 0x52, &self.informe[..self.largo])
    }
}

// --- Razer (accesorios sin teclas) ---------------------------------------------------------------

struct Razer {
    hid: Hid,
    /// Identificador de transacción y orden que contestaron bien.
    forma: Option<(u8, bool)>,
}

/// El informe de 90 bytes; la suma es el XOR de los bytes 2 a 87.
fn razer_informe(transaccion: u8, clase: u8, orden: u8, argumentos: &[u8]) -> [u8; 90] {
    let mut r = [0u8; 90];
    r[1] = transaccion;
    r[5] = argumentos.len() as u8;
    r[6] = clase;
    r[7] = orden;
    r[8..8 + argumentos.len()].copy_from_slice(argumentos);
    r[88] = r[2..88].iter().fold(0, |a, b| a ^ b);
    r
}

impl Razer {
    fn probar(&self, informe: &[u8; 90]) -> Result<u8, Fallo> {
        self.hid.mandar(CARACTERISTICA, 0, informe)?;
        espera::pausa_ms(20);
        let mut r = [0u8; 90];
        let n = self.hid.pedir(0, &mut r)?;
        if n < 90 {
            return Err(Fallo::protocolo(format!("Razer contestó {} bytes", n)));
        }
        Ok(r[0])
    }
}

pub fn razer(usb: Box<dyn AparatoUsb>) -> Result<Box<dyn Luz>, Fallo> {
    Ok(Box::new(Razer { hid: Hid::nuevo(usb, 0)?, forma: None }))
}

impl Luz for Razer {
    fn nombre(&self) -> &'static str {
        "Razer Chroma"
    }

    fn zonas(&self) -> Vec<String> {
        alloc::vec![String::from("aparato")]
    }

    fn efectos(&self) -> usize {
        2
    }

    fn poner(&mut self, _zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let [r, g, b] = if efecto == 0 { [0; 3] } else { color };
        // Los modelos difieren en la transacción y en la familia de órdenes.
        let formas: Vec<(u8, bool)> = match self.forma {
            Some(f) => alloc::vec![f],
            None => [0x3f, 0x1f, 0xff].into_iter().flat_map(|t| [(t, true), (t, false)]).collect(),
        };
        let mut estado = 0;
        for (t, extendida) in formas {
            let informe = if extendida {
                // Guardado variable, LED 0, efecto fijo (1) de un color.
                razer_informe(t, 0x0f, 0x02, &[1, 0, 1, 0, 0, 1, r, g, b])
            } else {
                // Efecto fijo (6) de la familia clásica.
                razer_informe(t, 0x03, 0x0a, &[0x06, r, g, b])
            };
            estado = self.probar(&informe)?;
            if estado == 0x02 {
                self.forma = Some((t, extendida));
                return Ok(());
            }
        }
        Err(Fallo::protocolo(format!("el Razer no aceptó el color (estado {:#04x})", estado)))
    }
}

// --- Ratones Corsair -----------------------------------------------------------------------------

struct Corsair {
    hid: Hid,
}

pub fn corsair(usb: Box<dyn AparatoUsb>) -> Result<Box<dyn Luz>, Fallo> {
    Ok(Box::new(Corsair { hid: Hid::nuevo(usb, 1)? }))
}

impl Luz for Corsair {
    fn nombre(&self) -> &'static str {
        "ratón Corsair"
    }

    fn zonas(&self) -> Vec<String> {
        alloc::vec![String::from("ratón")]
    }

    fn efectos(&self) -> usize {
        2
    }

    fn poner(&mut self, _zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let [r, g, b] = if efecto == 0 { [0; 3] } else { color };
        // Las luces las manda el equipo.
        let mut t = [0u8; 64];
        t[..5].copy_from_slice(&[0x07, 0x05, 0x02, 0x00, 0x01]);
        self.hid.mandar(SALIDA, 0, &t)?;
        // Color de hasta cuatro zonas; el ratón ignora las que no tiene.
        let mut t = [0u8; 64];
        t[..4].copy_from_slice(&[0x07, 0x22, 4, 0]);
        for z in 0..4u8 {
            let i = 4 + usize::from(z) * 4;
            t[i..i + 4].copy_from_slice(&[z, r, g, b]);
        }
        self.hid.mandar(SALIDA, 0, &t)
    }
}

// --- Ratón Logitech G203 (HID++) ------------------------------------------------------------------

struct Logitech {
    hid: Hid,
}

pub fn logitech(usb: Box<dyn AparatoUsb>) -> Result<Box<dyn Luz>, Fallo> {
    Ok(Box::new(Logitech { hid: Hid::nuevo(usb, 1)? }))
}

impl Luz for Logitech {
    fn nombre(&self) -> &'static str {
        "Logitech G203"
    }

    fn zonas(&self) -> Vec<String> {
        alloc::vec![String::from("ratón")]
    }

    fn efectos(&self) -> usize {
        2
    }

    fn poner(&mut self, _zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let [r, g, b] = if efecto == 0 { [0; 3] } else { color };
        // Informe largo (0x11): aparato 0xFF, índice de la función de luces 0x0E,
        // función 1 (modo); modo 1 es fijo.
        let mut t = [0u8; 20];
        t[..10].copy_from_slice(&[0x11, 0xff, 0x0e, 0x10, 0x00, 0x01, r, g, b, 0x02]);
        t[16] = 0x01;
        self.hid.mandar(SALIDA, 0x11, &t)
    }
}

// --- ENE (ASUS Aura por SMBus: placas y memorias) ------------------------------------------------

struct Ene {
    bus: Box<dyn AparatoI2c>,
    /// Registro de los colores de efecto.
    colores: u16,
    cuantos: u8,
    ausente: bool,
}

impl Ene {
    /// El registro (16 bits) se da escribiendo una palabra en la orden 0x00.
    fn apuntar(&self, registro: u16) -> Result<(), Fallo> {
        let [alto, bajo] = registro.to_be_bytes();
        self.bus.escribir(&[0x00, alto, bajo], PLAZO)
    }

    fn leer(&self, registro: u16) -> Result<u8, Fallo> {
        self.apuntar(registro)?;
        self.bus.leer_registro(0x81, PLAZO)
    }

    fn escribir(&self, registro: u16, valor: u8) -> Result<(), Fallo> {
        self.apuntar(registro)?;
        self.bus.escribir_registro(0x01, valor, PLAZO)
    }
}

pub fn ene(bus: Box<dyn AparatoI2c>) -> Result<Box<dyn Luz>, Fallo> {
    let mut e = Ene { bus, colores: 0, cuantos: 0, ausente: false };
    let mut nombre = [0u8; 16];
    for (i, b) in nombre.iter_mut().enumerate() {
        *b = e.leer(0x1000 + i as u16)?;
    }
    let version = String::from_utf8_lossy(&nombre);
    let version = version.trim_end_matches('\0');
    e.colores = match version {
        "LED-0116" | "DIMM_LED-0102" | "DIMM_LED-0103" | "AUMA0-E8K4-0101" => 0x8010,
        v if v.starts_with("AUDA0-") || v.starts_with("AUMA0-") => 0x8160,
        v => return Err(Fallo::no_soportado(&format!("el controlador ENE de versión «{}»", v))),
    };
    e.cuantos = e.leer(0x1c02)?.min(10);
    if e.cuantos == 0 {
        return Err(Fallo::protocolo("el controlador ENE no declara ningún LED"));
    }
    Ok(Box::new(e))
}

impl Luz for Ene {
    fn nombre(&self) -> &'static str {
        "ENE (Aura por SMBus)"
    }

    fn zonas(&self) -> Vec<String> {
        (1..=self.cuantos).map(|i| format!("LED {}", i)).collect()
    }

    fn efectos(&self) -> usize {
        6
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let base = self.colores + 3 * zona as u16;
        // El chip guarda rojo, azul, verde.
        for (i, v) in [color[0], color[2], color[1]].into_iter().enumerate() {
            let r = self.escribir(base + i as u16, v);
            self.ausente = r.as_ref().is_err_and(|f| f.causa == controlador::Causa::Ausente);
            r?;
        }
        // Salir del modo directo y poner el modo (es de todo el controlador).
        self.escribir(0x8020, 0)?;
        self.escribir(0x8021, efecto)?;
        self.escribir(0x80a0, 0x01)
    }

    fn presente(&self) -> bool {
        !self.ausente
    }
}
