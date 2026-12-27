//! Los Falcon: los procesadores chicos que arrancan al GSP. Reinicio, carga por
//! registros o por DMA, y arranque de programas firmados.

use alloc::format;

use controlador::espera;
use controlador::pci::dma::{Coherente, barrera};
use controlador::{Causa, Fallo};

use crate::base::Base;
use crate::chip::Generacion;
use crate::fw::{Parte, Programa, trozo};

/// Un bloque de la memoria de instrucciones o de una copia por DMA.
const BLOQUE: usize = 256;
/// Lo que tarda como mucho un programa firmado.
const PLAZO_US: u64 = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Falcon {
    pub nombre: &'static str,
    pub base: usize,
}

pub const GSP: Falcon = Falcon { nombre: "GSP", base: 0x110000 };
pub const SEC2: Falcon = Falcon { nombre: "SEC2", base: 0x840000 };
pub const FSP: Falcon = Falcon { nombre: "FSP", base: 0x8f2000 };

impl Falcon {
    pub fn leer(&self, b: &Base, d: usize) -> u32 {
        b.r.leer32(self.base + d)
    }

    pub fn escribir(&self, b: &Base, d: usize, v: u32) {
        b.r.escribir32(self.base + d, v);
    }

    pub fn cambiar(&self, b: &Base, d: usize, quitar: u32, poner: u32) {
        b.r.cambiar32(self.base + d, quitar, poner);
    }

    pub fn buzones(&self, b: &Base) -> (u32, u32) {
        (self.leer(b, 0x40), self.leer(b, 0x44))
    }

    pub fn fijar_buzones(&self, b: &Base, dato: u64) {
        self.escribir(b, 0x40, dato as u32);
        self.escribir(b, 0x44, (dato >> 32) as u32);
    }

    /// Reinicia el procesador y espera a que limpie sus memorias.
    fn reiniciar_motor(&self, b: &Base) -> Result<(), Fallo> {
        if b.chip.falcon_nuevo() {
            // Que no avise no impide el reinicio.
            let _ = espera::hasta(150, || self.leer(b, 0xf4) & 0x8000_0000 != 0);
        }
        self.cambiar(b, 0x3c0, 1, 1);
        espera::pausa_us(10);
        self.cambiar(b, 0x3c0, 1, 0);
        self.esperar_limpieza(b)
    }

    fn esperar_limpieza(&self, b: &Base) -> Result<(), Fallo> {
        let (registro, bits, plazo) = if b.chip.falcon_nuevo() { (0xf4, 0x1000, 20_000) } else { (0x10c, 6, 10_000) };
        espera::bits(&format!("que el Falcon {} limpie su memoria", self.nombre), plazo, bits, 0, || self.leer(b, registro)).map(|_| ())
    }

    /// Lo deja en modo Falcon: comparte el bloque con un RISC-V.
    fn elegir_falcon(&self, b: &Base) -> Result<(), Fallo> {
        if !b.chip.falcon_nuevo() || self.leer(b, 0x1668) & 0x10 == 0 {
            return Ok(());
        }
        self.escribir(b, 0x1668, 0);
        espera::bits(&format!("que el {} pase a Falcon", self.nombre), 10_000, 1, 1, || self.leer(b, 0x1668)).map(|_| ())
    }

    pub fn reiniciar(&self, b: &Base) -> Result<(), Fallo> {
        self.elegir_falcon(b)?;
        self.cambiar(b, 0x48, 3, 0);
        self.escribir(b, 0x14, u32::MAX);
        self.reiniciar_motor(b)?;
        self.reiniciar_motor(b)?;
        self.elegir_falcon(b)?;
        self.esperar_limpieza(b)?;
        self.escribir(b, 0x84, b.r.leer32(0));
        Ok(())
    }

    /// Reinicia el bloque del GSP para que lo tome su RISC-V.
    pub fn a_riscv(&self, b: &Base) -> Result<(), Fallo> {
        self.reiniciar_motor(b)?;
        if b.chip.falcon_nuevo() {
            self.cambiar(b, 0x1668, 0x111, 0x111);
        }
        Ok(())
    }

    pub fn riscv_activo(&self, b: &Base) -> bool {
        if b.chip.falcon_nuevo() { self.leer(b, 0x1388) & 0x80 != 0 } else { self.leer(b, 0x1240) & 1 != 0 }
    }

    pub fn riscv_detenido(&self, b: &Base) -> bool {
        self.leer(b, 0x1388) & 0x10 != 0
    }

    /// Tamaños de sus memorias de instrucciones y de datos.
    fn limites(&self, b: &Base) -> (usize, usize) {
        let v = self.leer(b, 0x108);
        (((v & 0x1ff) << 8) as usize, ((v & 0x3fe00) >> 1) as usize)
    }

    fn codigo(&self, b: &Base, datos: &[u8], destino: u32, etiqueta: u32, seguro: bool) {
        self.escribir(b, 0x180, if seguro { 1 << 28 } else { 0 } | 1 << 24 | destino);
        for (n, bloque) in datos.chunks(BLOQUE).enumerate() {
            self.escribir(b, 0x188, etiqueta.wrapping_add(n as u32) & 0xffff);
            self.palabras(b, 0x184, bloque);
        }
    }

    fn datos(&self, b: &Base, datos: &[u8], destino: u32) {
        self.escribir(b, 0x1c0, 1 << 24 | destino);
        self.palabras(b, 0x1c4, datos);
    }

    fn palabras(&self, b: &Base, registro: usize, datos: &[u8]) {
        for t in datos.chunks(4) {
            let mut p = [0u8; 4];
            p[..t.len()].copy_from_slice(t);
            self.escribir(b, registro, u32::from_le_bytes(p));
        }
    }

    /// La memoria con que se habla con él desde fuera (mensajes del FSP).
    pub fn escribir_externa(&self, b: &Base, datos: &[u8]) {
        self.escribir(b, 0xac0, 1 << 24);
        self.palabras(b, 0xac4, datos);
    }

    pub fn leer_externa(&self, b: &Base, destino: &mut [u8]) {
        self.escribir(b, 0xac0, 1 << 25);
        for t in destino.chunks_mut(4) {
            let p = self.leer(b, 0xac4).to_le_bytes();
            let largo = t.len();
            t.copy_from_slice(&p[..largo]);
        }
    }

    /// Copia una parte de la imagen, ya en memoria DMA, con el motor del Falcon.
    fn por_dma(&self, b: &Base, imagen: &Coherente, parte: Parte, instrucciones: bool, seguro: bool) -> Result<(), Fallo> {
        if parte.largo == 0 || parte.largo % BLOQUE != 0 || parte.imagen % BLOQUE != 0 {
            return Err(Fallo::protocolo(format!("la parte {:x?} no va en bloques de {} bytes", parte, BLOQUE)));
        }
        let (base, origen) = if instrucciones { (imagen.bus(), parte.imagen) } else { (imagen.bus_en(parte.imagen), 0) };
        let orden = (BLOQUE.ilog2() - 2) << 8 | if instrucciones { 0x10 } else { 0 } | if seguro { 4 } else { 0 };
        self.escribir(b, 0x110, (base >> 8) as u32);
        self.escribir(b, 0x128, 0);
        for d in (0..parte.largo).step_by(BLOQUE) {
            self.escribir(b, 0x114, parte.destino.wrapping_add(d as u32));
            self.escribir(b, 0x11c, (origen + d) as u32);
            self.escribir(b, 0x118, orden);
            espera::bits(&format!("la copia por DMA al {} en {:#x}", self.nombre, d), PLAZO_US, 2, 2, || self.leer(b, 0x118))?;
        }
        Ok(())
    }

    /// Carga y corre un programa firmado. Da los buzones con que terminó; el
    /// primero tiene que quedar en cero.
    pub fn correr(&self, b: &Base, p: &Programa, buzones: Option<u64>) -> Result<(u32, u32), Fallo> {
        self.reiniciar(b).map_err(|f| f.en(p.nombre))?;
        let imagen = b.dma.coherente(p.imagen.len())?;
        imagen.copiar_a(0, &p.imagen);
        barrera();
        self.cambiar(b, 0x624, 0x80, 0x80);
        self.escribir(b, 0x10c, 0);
        let (tope_codigo, tope_datos) = self.limites(b);
        let cabe = |q: Parte, tope: usize| {
            if q.destino as usize + q.largo > tope {
                return Err(Fallo::protocolo(format!("{}: {:x?} no cabe en los {:#x} bytes del {}", p.nombre, q, tope, self.nombre)));
            }
            Ok(())
        };
        if b.chip.falcon_nuevo() {
            cabe(p.seguro, tope_codigo)?;
            cabe(p.datos, tope_datos)?;
            self.cambiar(b, 0x600, 0x1_0007, 5);
            self.por_dma(b, &imagen, p.seguro, true, true).map_err(|f| f.en(p.nombre))?;
            self.por_dma(b, &imagen, p.datos, false, false).map_err(|f| f.en(p.nombre))?;
            self.escribir(b, 0x1210, p.firma_en_datos);
            self.escribir(b, 0x119c, p.motor);
            self.escribir(b, 0x1198, p.ucodigo);
            self.escribir(b, 0x1180, 1);
        } else if let Some(cargador) = &p.cargador {
            // El cargador va al final de la memoria y trae el resto por DMA.
            let lugar = tope_codigo
                .checked_sub(cargador.len())
                .ok_or_else(|| Fallo::protocolo(format!("el cargador de {} no cabe en el {}", p.nombre, self.nombre)))?;
            self.codigo(b, cargador, lugar as u32, p.arranque >> 8, false);
            self.descriptor(b, p, &imagen);
        } else {
            cabe(p.libre, tope_codigo)?;
            cabe(p.seguro, tope_codigo)?;
            cabe(p.datos, tope_datos)?;
            let de = |q: Parte| trozo(&p.imagen, q.imagen, q.largo, p.nombre);
            self.codigo(b, de(p.libre)?, p.libre.destino, p.libre.destino >> 8, false);
            self.codigo(b, de(p.seguro)?, p.seguro.destino, p.seguro.destino >> 8, true);
            self.datos(b, de(p.datos)?, p.datos.destino);
        }
        match buzones {
            Some(dato) => self.fijar_buzones(b, dato),
            None => self.escribir(b, 0x40, 0),
        }
        self.escribir(b, 0x104, p.arranque);
        self.escribir(b, 0x100, 2);
        let fin = espera::bits(&format!("que termine {}", p.nombre), PLAZO_US, 0x10, 0x10, || self.leer(b, 0x100));
        let (uno, dos) = self.buzones(b);
        if let Err(f) = fin {
            return Err(f.en(&format!("{} en el {} (buzones {:#x} {:#x})", p.nombre, self.nombre, uno, dos)));
        }
        if uno != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} en el {} terminó con los buzones {:#x} {:#x}", p.nombre, self.nombre, uno, dos)));
        }
        Ok((uno, dos))
    }

    /// Echa a andar lo que ya tiene cargado.
    pub fn arrancar(&self, b: &Base) {
        let registro = if self.leer(b, 0x100) & 0x40 != 0 { 0x130 } else { 0x100 };
        self.escribir(b, registro, 2);
    }

    /// Lo que necesita el cargador genérico, al principio de los datos.
    fn descriptor(&self, b: &Base, p: &Programa, imagen: &Coherente) {
        // Memoria del sistema sin espiar cachés, por dirección física.
        const INDICE: u32 = 4;
        let codigo = imagen.bus();
        let datos = imagen.bus_en(p.datos.imagen);
        let mut d = [0u32; 21];
        d[8] = INDICE;
        d[9] = codigo as u32;
        d[10] = (codigo >> 32) as u32;
        d[11] = p.libre.destino;
        d[12] = p.libre.largo as u32;
        d[13] = p.seguro.destino;
        d[14] = p.seguro.largo as u32;
        d[16] = datos as u32;
        d[17] = (datos >> 32) as u32;
        d[18] = p.datos.largo as u32;
        self.cambiar(b, 0x600 + INDICE as usize * 4, 7, 5);
        self.escribir(b, 0x1c0, 1 << 24);
        for v in d {
            self.escribir(b, 0x1c4, v);
        }
    }
}

/// Entre las firmas de un programa, la que acepta este chip según sus fusibles.
pub fn elegir_firma(b: &Base, version: u32, motor: u32, ucodigo: u32, cuantas: usize) -> Result<usize, Fallo> {
    let fusible = leer_fusible(b, motor, ucodigo)?;
    if fusible == 0 {
        return cuantas.checked_sub(1).ok_or_else(|| Fallo::protocolo("un programa sin firmas"));
    }
    let minima = 32 - fusible.leading_zeros();
    version
        .checked_sub(minima)
        .map(|n| n as usize)
        .ok_or_else(|| Fallo::nuevo(Causa::Rechazado, format!("el chip exige la versión {} del programa y esta es la {}", minima, version)))
}

/// Como `elegir_firma`, con las versiones firmadas como bits (FWSEC).
pub fn elegir_firma_fwsec(b: &Base, versiones: u32, motor: u32, ucodigo: u32) -> Result<usize, Fallo> {
    if motor & 0x400 == 0 {
        return Err(Fallo::no_soportado(&format!("el FWSEC firmado para el motor {:#x}", motor)));
    }
    let fusible = leer_fusible(b, motor, ucodigo)?;
    let bit = 1u32.checked_shl(32 - fusible.leading_zeros()).unwrap_or(0);
    if versiones & bit == 0 {
        return Err(Fallo::nuevo(
            Causa::Rechazado,
            format!("el FWSEC está firmado para las versiones {:#x} y el chip exige {:#x}", versiones, bit),
        ));
    }
    Ok((versiones & (bit - 1)).count_ones() as usize)
}

fn leer_fusible(b: &Base, motor: u32, ucodigo: u32) -> Result<u32, Fallo> {
    let banco = match motor {
        m if m & 1 != 0 => 0x824140,
        m if m & 4 != 0 => 0x824100,
        m if m & 0x400 != 0 => 0x8241c0,
        m => return Err(Fallo::no_soportado(&format!("los fusibles del motor {:#x}", m))),
    };
    // Cada banco tiene uno por programa, hasta 16.
    match ucodigo {
        1..=16 => Ok(b.r.leer32(banco + (ucodigo as usize - 1) * 4)),
        otro => Err(Fallo::protocolo(format!("el programa dice ser el número {}", otro))),
    }
}

/// Repite el aviso del GSP si quedó algo pendiente (GA100 en adelante).
pub fn repetir_aviso(b: &Base) {
    if b.chip.generacion >= Generacion::Ga100 {
        GSP.escribir(b, 0x3e8, 1);
    }
}
