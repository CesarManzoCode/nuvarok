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
    /// Manda lo que `poner` dejó pendiente: quien pinta por cuadros enteros
    /// los envía una vez por orden.
    fn enviar(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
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
    /// Punto de interrupción de salida, si la interfaz lo tiene.
    salida: Option<u8>,
}

impl Hid {
    fn nuevo(mut usb: Box<dyn AparatoUsb>, interfaz: u8) -> Result<Hid, Fallo> {
        usb.tomar_interfaz(interfaz).map_err(|f| f.en("al tomar la interfaz de las luces"))?;
        let salida = usb
            .interfaces()
            .iter()
            .find(|i| i.numero == interfaz)
            .and_then(|i| i.punto(TipoPunto::Interrupcion, false))
            .map(|p| p.direccion);
        Ok(Hid { usb, interfaz, salida })
    }

    /// Manda un informe; `datos` incluye el identificador si el informe lo lleva.
    /// Los de salida van por su punto; lo demás, por SET_REPORT.
    fn mandar(&self, tipo: u16, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        if let (SALIDA, Some(punto)) = (tipo, self.salida) {
            return self.usb.escribir(punto, datos, PLAZO).map_err(|f| f.en(&format!("al mandar el informe {:#04x}", id)));
        }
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
    /// LED propios de la placa (canal 0) y tiras direccionables (uno cada una).
    fijos: u8,
    direccionables: u8,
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
    if fijos == 0 && direccionables == 0 {
        return Err(Fallo::protocolo("la tabla de Aura no declara ninguna zona"));
    }
    Ok(Box::new(Aura { hid, fijos, direccionables }))
}

/// Los LED que se pintan en una tira: no dice cuántos tiene, y los que sobran
/// no van a ninguna parte.
const LED_DE_TIRA: u8 = 120;

impl Aura {
    fn directo(&self, tira: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let mut desde = 0u8;
        while desde < LED_DE_TIRA {
            let cuantos = (LED_DE_TIRA - desde).min(20);
            // El último paquete aplica.
            let aplica = if desde + cuantos == LED_DE_TIRA { 0x80 } else { 0 };
            let mut t = [0u8; 64];
            t[..4].copy_from_slice(&[0x40, tira | aplica, desde, cuantos]);
            for led in t[4..].chunks_exact_mut(3).take(usize::from(cuantos)) {
                led.copy_from_slice(&color);
            }
            aura_trama(&self.hid, &t)?;
            desde += cuantos;
        }
        Ok(())
    }
}

impl Luz for Aura {
    fn nombre(&self) -> &'static str {
        "ASUS Aura"
    }

    fn zonas(&self) -> Vec<String> {
        let placa = (1..=self.fijos).map(|i| format!("placa, LED {}", i));
        placa.chain((1..=self.direccionables).map(|i| format!("tira {}", i))).collect()
    }

    fn efectos(&self) -> usize {
        6
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        if zona >= usize::from(self.fijos) + usize::from(self.direccionables) {
            return Err(Fallo::ausente("luces"));
        }
        // Una tira direccionable, apagada o fija, va en modo directo (0xFF): se
        // pinta LED por LED y vale para cualquier posición.
        if let Some(tira) = zona.checked_sub(usize::from(self.fijos))
            && efecto <= 1
        {
            let canal = tira + usize::from(self.fijos != 0);
            aura_trama(&self.hid, &[0x35, canal as u8, 0, 0, 0xff])?;
            return self.directo(tira as u8, if efecto == 0 { [0; 3] } else { color });
        }
        // El efecto es de todo el canal; los códigos coinciden con `EFECTOS`.
        let canal = match zona.checked_sub(usize::from(self.fijos)) {
            None => 0,
            Some(tira) => tira + usize::from(self.fijos != 0),
        };
        aura_trama(&self.hid, &[0x35, canal as u8, 0, 0, efecto])?;
        // El color se pone por LED: la posición es la zona.
        if zona >= 16 {
            return Err(Fallo::no_soportado("el color de una zona de Aura más allá del LED 16"));
        }
        let mascara = 1u16 << zona;
        let mut t = [0u8; 64];
        t[0] = 0x36;
        t[1..3].copy_from_slice(&mascara.to_be_bytes());
        t[4 + 3 * zona..7 + 3 * zona].copy_from_slice(&color);
        aura_trama(&self.hid, &t[..7 + 3 * zona])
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

pub fn mystic(usb: Box<dyn AparatoUsb>, interfaz: u8, placa: &str) -> Result<Box<dyn Luz>, Fallo> {
    let hid = Hid::nuevo(usb, interfaz)?;
    let mut informe = [0u8; 185];
    let respuesta = hid.pedir(0x52, &mut informe);
    let zonas = match respuesta {
        Ok(185) => Z185,
        Ok(162) => Z162,
        Ok(112) => Z112,
        // Las placas nuevas no tienen ese informe sino el de configuración 0x50.
        otra => {
            let mut c = [0u8; MSI_CONFIGURACION];
            return match hid.pedir(0x50, &mut c) {
                Ok(MSI_CONFIGURACION) => msi761(hid, placa),
                _ => Err(match otra {
                    Ok(n) => Fallo::no_soportado(&format!("un MSI cuyo informe de luces mide {} bytes", n)),
                    Err(f) => f,
                }),
            };
        }
    };
    let largo = respuesta?;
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
        let &(nombre, i) = self.zonas.get(zona).ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, "esa zona de luces no existe"))?;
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

// --- MSI Mystic Light de las placas nuevas (informes 0x50 y 0x51) --------------------------------

const MSI_CONFIGURACION: usize = 290;
const MSI_COLORES: usize = 727;
/// Un conector: nombre, clase y número en el informe de colores, cuántos LED se
/// mandan, su fila en la configuración y su byte de opciones.
type Conector = (&'static str, u8, u8, u8, usize, u8);

/// Los que tienen todas las placas.
const Z761: [Conector; 4] = [
    ("JARGB 1", 0x04, 0, 240, 0, 0x15),
    ("JARGB 2", 0x04, 1, 240, 1, 0x15),
    ("JARGB 3", 0x04, 2, 240, 2, 0x15),
    ("JAF", 0x08, 0, 240, 3, 0x15),
];

/// Los demás, según la placa que diga SMBIOS.
fn propios(placa: &str) -> &'static [Conector] {
    match placa {
        "MPG X870E EDGE TI WIFI (MS-7E59)" | "MPG B850 EDGE TI WIFI (MS-7E62)" => &[("J_PIPE 1", 0x06, 0, 10, 4, 0x95)],
        "MEG X870E ACE MAX (MS-7E85)" => &[("J_PIPE 1", 0x06, 0, 6, 4, 0x95), ("J_PIPE 3", 0x03, 2, 2, 6, 0x15)],
        "B850MPOWER (MS-7E83)" => &[("JRGB 1", 0x02, 0, 1, 9, 0x95)],
        _ => &[],
    }
}

struct Msi761 {
    hid: Hid,
    configuracion: [u8; MSI_CONFIGURACION],
    conectores: Vec<Conector>,
    /// Los que ya tienen su fila puesta en modo directo.
    activas: Vec<bool>,
}

/// Fija la configuración de los conectores comunes, sin guardarla en la placa.
/// Lo demás se deja como la placa lo tenga.
fn msi761(hid: Hid, placa: &str) -> Result<Box<dyn Luz>, Fallo> {
    let mut c = [0u8; MSI_CONFIGURACION];
    let leida = hid.pedir(0x50, &mut c);
    if !leida.is_ok_and(|n| n == MSI_CONFIGURACION && c[0] == 0x50) {
        // Sin poder leerla: las demás filas quedan apagadas, con su cuenta de LED.
        c = [0; MSI_CONFIGURACION];
        for fila in 4..18 {
            c[fila * 16 + 16] = 0x1e;
        }
    }
    c[0] = 0x50;
    // El último byte pide guardarla.
    c[MSI_CONFIGURACION - 1] = 0;
    let conectores: Vec<Conector> = Z761.iter().chain(propios(placa)).copied().collect();
    let activas = alloc::vec![false; conectores.len()];
    let mut m = Msi761 { hid, configuracion: c, conectores, activas };
    for zona in 0..4 {
        m.activar(zona);
    }
    m.hid.mandar(CARACTERISTICA, 0x50, &m.configuracion)?;
    Ok(Box::new(m))
}

impl Msi761 {
    fn activar(&mut self, zona: usize) {
        let Some(&(_, _, _, _, fila, modo)) = self.conectores.get(zona) else { return };
        let leds = if fila < 4 { 0x78 } else { 0x1e };
        let desde = fila * 16 + 1;
        if let Some(f) = self.configuracion.get_mut(desde..desde + 16) {
            f.copy_from_slice(&[0x09, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x03, modo, leds]);
            self.activas[zona] = true;
        }
    }
}

impl Luz for Msi761 {
    fn nombre(&self) -> &'static str {
        "MSI Mystic Light"
    }

    fn zonas(&self) -> Vec<String> {
        self.conectores.iter().map(|z| String::from(z.0)).collect()
    }

    fn efectos(&self) -> usize {
        2
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let &(_, clase, numero, cuantos, _, _) = self.conectores.get(zona).ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, "esa zona de luces no existe"))?;
        if !self.activas[zona] {
            self.activar(zona);
            self.hid.mandar(CARACTERISTICA, 0x50, &self.configuracion)?;
        }
        let mut t = [0u8; MSI_COLORES];
        t[..7].copy_from_slice(&[0x51, 0x09, clase, numero, 0, 0, cuantos]);
        let c = if efecto == 0 { [0; 3] } else { color };
        for led in t[7..].chunks_exact_mut(3).take(usize::from(cuantos)) {
            led.copy_from_slice(&c);
        }
        self.hid.mandar(CARACTERISTICA, 0x51, &t)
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

// --- Teclados Corsair ----------------------------------------------------------------------------

/// Los identificadores de tecla que tienen todos los teclados completos.
#[rustfmt::skip]
const TECLAS: &[u8] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 15, 17, 18, 20, 21, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 36, 37, 38,
    39, 40, 42, 43, 44, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 60, 61, 62, 63, 64, 66, 67, 68, 69, 72, 73, 74, 75, 76,
    78, 79, 80, 81, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 108, 109,
    110, 111, 112, 113, 115, 116, 117, 120, 121, 122, 123, 124, 126, 127, 128, 129, 132, 133, 134, 135, 136, 137, 139,
    140, 141, 16, 114,
];
/// Las que añaden el K70 LUX RGB y el MK.2, el K95 y el K95 Platinum.
const EXTRA_K70: &[u8] = &[47, 59, 125];
#[rustfmt::skip]
const EXTRA_K95: &[u8] = &[10, 22, 34, 46, 58, 70, 82, 94, 106, 118, 59, 71, 83, 95, 107, 119, 131, 143, 11, 23, 35, 47];
#[rustfmt::skip]
const EXTRA_PLATINUM: &[u8] = &[
    10, 22, 34, 46, 58, 70, 125, 144, 145, 146, 158, 160, 147, 148, 149, 150, 151, 152, 153, 154, 155, 159, 162, 161,
    156, 157,
];
/// Identificadores que se saltan al repartir los de los modelos nuevos.
const SALTADOS_ANSI: &[u8] = &[0x31, 0x3f, 0x41, 0x42, 0x51, 0x53, 0x55, 0x6f, 0x7e, 0x7f, 0x80, 0x81];
const SALTADOS_ISO: &[u8] = &[0x3f, 0x41, 0x42, 0x50, 0x53, 0x55, 0x6f, 0x78, 0x7e, 0x7f, 0x80, 0x81];
#[rustfmt::skip]
const SALTADOS_ISO_K70: &[u8] = &[
    0x3f, 0x41, 0x42, 0x50, 0x53, 0x55, 0x6f, 0x78, 0x79, 0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f, 0x80, 0x81,
];

/// Un cuadro tiene un plano de 168 bytes por canal.
const PLANO: usize = 168;

struct CorsairTeclado {
    hid: Hid,
    /// Las teclas, por su identificador; el K55 solo tiene tres franjas.
    teclas: Vec<u8>,
    planos: [[u8; PLANO]; 3],
}

pub fn corsair_teclado(usb: Box<dyn AparatoUsb>) -> Result<Box<dyn Luz>, Fallo> {
    let producto = usb.producto();
    let extra = match producto {
        0x1b3d => None,
        0x1b11 => Some(EXTRA_K95),
        0x1b2d | 0x1b82 => Some(EXTRA_PLATINUM),
        0x1b33 | 0x1b38 | 0x1b49 | 0x1b6b | 0x1b55 => Some(EXTRA_K70),
        _ => Some(&[][..]),
    };
    let teclas = match extra {
        Some(extra) => TECLAS.iter().chain(extra).copied().collect(),
        None => alloc::vec![0, 1, 2],
    };
    Ok(Box::new(CorsairTeclado { hid: Hid::nuevo(usb, 1)?, teclas, planos: [[0; PLANO]; 3] }))
}

impl CorsairTeclado {
    fn orden(&self, cabeza: &[u8]) -> Result<(), Fallo> {
        let mut t = [0u8; 64];
        t[..cabeza.len()].copy_from_slice(cabeza);
        self.hid.mandar(SALIDA, 0, &t)
    }

    /// La distribución física, de la respuesta a la consulta del firmware.
    fn iso(&self) -> bool {
        let mut t = [0u8; 64];
        let leida = self.orden(&[0x0e, 0x01]).and_then(|()| self.hid.entrada()).and_then(|p| self.hid.usb.leer(p, &mut t, PLAZO));
        leida.is_ok_and(|n| n > 0x17 && t[0x17] == 1)
    }

    /// Las luces las manda el equipo; los modelos nuevos piden además las
    /// teclas especiales y el reparto de identificadores.
    fn tomar_luces(&self) -> Result<(), Fallo> {
        let producto = self.hid.usb.producto();
        let nuevo = matches!(producto, 0x1b2d | 0x1b82 | 0x1b3d | 0x1b38 | 0x1b49 | 0x1b6b | 0x1b55 | 0x1b4f);
        if nuevo {
            self.orden(&[0x07, 0x04, 0x02])?;
        }
        self.orden(&[0x07, 0x05, 0x02, 0x00, 0x03])?;
        if !nuevo {
            return Ok(());
        }
        self.orden(&[0x07, 0x05, 0x08, 0x00, 0x01])?;
        let k70 = matches!(producto, 0x1b38 | 0x1b49 | 0x1b6b | 0x1b55);
        let saltados = match (self.iso(), k70) {
            (false, _) => SALTADOS_ANSI,
            (true, true) => SALTADOS_ISO_K70,
            (true, false) => SALTADOS_ISO,
        };
        let mut ids = (0..=u8::MAX).filter(|i| !saltados.contains(i));
        for _ in 0..4 {
            let mut t = [0u8; 64];
            t[..3].copy_from_slice(&[0x07, 0x40, 0x1e]);
            for par in t[4..].chunks_exact_mut(2) {
                par.copy_from_slice(&[ids.next().unwrap_or(u8::MAX), 0xc0]);
            }
            self.hid.mandar(SALIDA, 0, &t)?;
        }
        Ok(())
    }
}

impl Luz for CorsairTeclado {
    fn nombre(&self) -> &'static str {
        "teclado Corsair"
    }

    fn zonas(&self) -> Vec<String> {
        if self.hid.usb.producto() == 0x1b3d {
            return ["izquierda", "centro", "derecha"].map(String::from).to_vec();
        }
        self.teclas.iter().map(|t| format!("tecla {}", t)).collect()
    }

    fn efectos(&self) -> usize {
        2
    }

    fn poner(&mut self, zona: usize, efecto: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let tecla = usize::from(*self.teclas.get(zona).ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, "esa zona de luces no existe"))?);
        let color = if efecto == 0 { [0; 3] } else { color };
        for (plano, valor) in self.planos.iter_mut().zip(color) {
            if let Some(b) = plano.get_mut(tecla) {
                *b = valor;
            }
        }
        Ok(())
    }

    fn enviar(&mut self) -> Result<(), Fallo> {
        self.tomar_luces()?;
        let producto = self.hid.usb.producto();
        if producto == 0x1b3d {
            let [r, g, b] = &self.planos;
            return self.orden(&[0x07, 0x25, 0, 0, r[0], g[0], b[0], r[1], g[1], b[1], r[2], g[2], b[2]]);
        }
        // Cada plano en tres trozos (60, 60 y el resto, mayor en los K95).
        let resto = if matches!(producto, 0x1b11 | 0x1b2d | 0x1b82) { 48 } else { 24 };
        for (canal, plano) in (1u8..).zip(&self.planos) {
            for (trozo, desde, largo) in [(1u8, 0usize, 60usize), (2, 60, 60), (3, 120, resto)] {
                let mut t = [0u8; 64];
                t[..4].copy_from_slice(&[0x7f, trozo, largo as u8, 0]);
                t[4..4 + largo].copy_from_slice(&plano[desde..desde + largo]);
                self.hid.mandar(SALIDA, 0, &t)?;
            }
            // El último canal aplica.
            self.orden(&[0x07, 0x28, canal, 3, if canal == 3 { 2 } else { 1 }])?;
        }
        Ok(())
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
