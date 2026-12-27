//! El intérprete de los guiones del VBIOS: las secuencias de registros, esperas,
//! I²C y DisplayPort con las que la placa se inicia y con las que se enciende o
//! se apaga cada salida. Los códigos de operación y sus operandos son datos de
//! hardware tomados de nouveau y envytools (I-091).
//!
//! El guion es un dato de la placa: cada ejecución tiene un tope de operaciones y
//! de anidamiento, y un código desconocido la corta con un fallo que dice cuál y
//! dónde.

use alloc::format;

use controlador::Fallo;
use controlador::espera;

use super::dcb::{Dcb, Salida, TipoSalida};
use super::{Bios, salidas};

/// Lo que un guion toca del aparato.
pub trait Soporte {
    fn leer(&mut self, registro: u32) -> u32;
    fn escribir(&mut self, registro: u32, valor: u32);
    fn vga_leer(&mut self, cabeza: u8, puerto: u16) -> u8;
    fn vga_escribir(&mut self, cabeza: u8, puerto: u16, valor: u8);
    /// Un trozo por I²C por el puerto `puerto` de la CCB: escribe y luego lee.
    fn i2c(&mut self, puerto: u8, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> bool;
    fn aux_leer(&mut self, puerto: u8, direccion: u32) -> Option<u8>;
    fn aux_escribir(&mut self, puerto: u8, direccion: u32, valor: u8) -> bool;
    /// Programa el PLL con ese identificador o ese registro, en kHz.
    fn pll(&mut self, cual: u32, khz: u32) -> Result<(), Fallo>;
    /// Devuelve a su estado de arranque las señales GPIO cuya función cumpla `cuales`.
    fn gpio_reiniciar(&mut self, cuales: &dyn Fn(u8) -> bool);
}

/// Para qué salida corre el guion.
#[derive(Clone, Copy, Default)]
pub struct Senas {
    pub salida: Option<Salida>,
    /// Número de SOR o de DAC.
    pub or: u8,
    /// 1 el enlace A, 2 el B, 3 los dos.
    pub enlace: u8,
    pub cabeza: u8,
}

/// Operaciones que como mucho ejecuta una llamada.
const TOPE: u32 = 200_000;
/// Guiones llamando a guiones, como mucho.
const ANIDAMIENTO: u8 = 8;

struct Guion<'a> {
    soporte: &'a mut dyn Soporte,
    bios: &'a Bios,
    dcb: &'a Dcb,
    senas: Senas,
    d: usize,
    repetir: usize,
    fin_repetir: usize,
    /// Bit 0: corriendo; 1: una condición falló; 2: forzado.
    ejecutar: u8,
    anidado: u8,
    hechas: u32,
}

/// Corre el guion que empieza en `donde` (0: no hay guion y no hace nada).
pub fn correr(soporte: &mut dyn Soporte, bios: &Bios, dcb: &Dcb, donde: u16, senas: Senas) -> Result<(), Fallo> {
    if donde == 0 {
        return Ok(());
    }
    let mut g = Guion {
        soporte,
        bios,
        dcb,
        senas,
        d: usize::from(donde),
        repetir: 0,
        fin_repetir: 0,
        ejecutar: 1,
        anidado: 0,
        hechas: 0,
    };
    g.bucle()
}

/// Entrada `indice` de la tabla BIT «I»: las tablas que usan los guiones.
fn tabla(bios: &Bios, desplazamiento: usize) -> usize {
    match bios.bit(b'I') {
        Some(i) if i.largo >= desplazamiento + 2 => usize::from(bios.r16(i.datos + desplazamiento)),
        _ => 0,
    }
}

/// El inicio de la placa (devinit) por guiones, para las que no lo hacen con un
/// programa en la PMU.
pub fn arranque(soporte: &mut dyn Soporte, bios: &Bios, dcb: &Dcb) -> Result<(), Fallo> {
    let guiones = tabla(bios, 0x00);
    if guiones == 0 {
        return Err(Fallo::protocolo("VBIOS: sin tabla de guiones de arranque"));
    }
    for i in 0..64 {
        let guion = bios.r16(guiones + i * 2);
        if guion == 0 {
            break;
        }
        correr(soporte, bios, dcb, guion, Senas::default())?;
    }
    let ultimo = tabla(bios, 0x0e) as u16;
    correr(soporte, bios, dcb, ultimo, Senas::default())
}

/// Cuántas configuraciones de VRAM describe el VBIOS y cuál es la de esta placa.
fn ramcfg(bios: &Bios, correas: u32) -> (u8, u8) {
    let seleccion = ((correas & 0x3c) >> 2) as usize;
    let (mut cuantas, mut traduccion) = (0, 0usize);
    if let Some(m) = bios.bit(b'M') {
        if m.version == 1 && m.largo >= 5 {
            cuantas = bios.r8(m.datos + 2);
            traduccion = usize::from(bios.r16(m.datos + 3));
        } else if m.version == 2 && m.largo >= 3 {
            cuantas = bios.r8(m.datos);
            traduccion = usize::from(bios.r16(m.datos + 1));
        }
    }
    let indice = if traduccion != 0 { bios.r8(traduccion + seleccion) } else { seleccion as u8 };
    (cuantas, indice)
}

impl Guion<'_> {
    fn activo(&self) -> bool {
        self.ejecutar == 1 || self.ejecutar & 5 == 5
    }

    fn condicion(&mut self, cumple: bool) {
        if cumple {
            self.ejecutar &= !0x02;
        } else {
            self.ejecutar |= 0x02;
        }
    }

    fn forzar(&mut self, si: bool) {
        if si {
            self.ejecutar |= 0x04;
        } else {
            self.ejecutar &= !0x04;
        }
    }

    fn u8(&self, desp: usize) -> u8 {
        self.bios.r8(self.d.saturating_add(desp))
    }

    fn u16(&self, desp: usize) -> u16 {
        self.bios.r16(self.d.saturating_add(desp))
    }

    fn u32(&self, desp: usize) -> u32 {
        self.bios.r32(self.d.saturating_add(desp))
    }

    fn avanzar(&mut self, cuanto: usize) {
        self.d = self.d.saturating_add(cuanto);
    }

    fn mal(&self, que: &str) -> Fallo {
        Fallo::protocolo(format!("guion del VBIOS en {:#06x}: {que}", self.d))
    }

    fn contar(&mut self) -> Result<(), Fallo> {
        self.hechas = self.hechas.saturating_add(1);
        if self.hechas > TOPE {
            return Err(self.mal("no termina"));
        }
        Ok(())
    }

    /// Los registros de los guiones pueden pedir que se les sume la cabeza, el OR
    /// o el enlace.
    fn registro(&self, mut r: u32) -> Option<u32> {
        r &= !3;
        let activo = self.activo();
        if r & 0x8000_0000 != 0 {
            let cabeza = if activo { u32::from(self.senas.cabeza) } else { 0 };
            r = (r & !0x8000_0000).wrapping_add(cabeza * 0x800);
        }
        if r & 0x4000_0000 != 0 {
            let or = if activo { u32::from(self.senas.or) } else { 0 };
            r = (r & !0x4000_0000).wrapping_add(or * 0x800);
            if r & 0x2000_0000 != 0 {
                let enlace = u32::from(activo && self.senas.enlace == 2);
                r = (r & !0x2000_0000).wrapping_add(enlace * 0x80);
            }
        }
        // Fuera del BAR0 no hay registros.
        (r & !0x00ff_fffc == 0).then_some(r)
    }

    fn rd(&mut self, registro: u32) -> u32 {
        match self.registro(registro) {
            Some(r) if self.activo() => self.soporte.leer(r),
            _ => 0,
        }
    }

    fn wr(&mut self, registro: u32, valor: u32) {
        if let Some(r) = self.registro(registro)
            && self.activo()
        {
            self.soporte.escribir(r, valor);
        }
    }

    /// Quita los bits de `quitar`, pone los de `poner`.
    fn cambiar(&mut self, registro: u32, quitar: u32, poner: u32) -> u32 {
        match self.registro(registro) {
            Some(r) if self.activo() => {
                let antes = self.soporte.leer(r);
                self.soporte.escribir(r, (antes & !quitar) | poner);
                antes
            }
            _ => 0,
        }
    }

    fn vga_rd(&mut self, puerto: u16, indice: u8) -> u8 {
        if !self.activo() {
            return 0;
        }
        let cabeza = self.senas.cabeza;
        self.soporte.vga_escribir(cabeza, puerto, indice);
        self.soporte.vga_leer(cabeza, puerto.wrapping_add(1))
    }

    fn vga_wr(&mut self, puerto: u16, indice: u8, valor: u8) {
        if self.activo() {
            let cabeza = self.senas.cabeza;
            self.soporte.vga_escribir(cabeza, puerto, indice);
            self.soporte.vga_escribir(cabeza, puerto.wrapping_add(1), valor);
        }
    }

    fn puerto_i2c(&self, indice: u8) -> u8 {
        match indice {
            0xff if self.senas.salida.is_some_and(|s| s.puerto_secundario) => self.dcb.secundario,
            0xff | 0x80 => self.dcb.primario,
            0x81 => self.dcb.secundario,
            i => i,
        }
    }

    fn i2c_registro(&mut self, indice: u8, direccion: u8, registro: u8) -> Option<u8> {
        if !self.activo() {
            return None;
        }
        let puerto = self.puerto_i2c(indice);
        let mut leido = [0u8];
        self.soporte.i2c(puerto, direccion, &[registro], &mut leido).then_some(leido[0])
    }

    fn i2c_escribir(&mut self, indice: u8, direccion: u8, datos: &[u8]) {
        if self.activo() {
            let puerto = self.puerto_i2c(indice);
            self.soporte.i2c(puerto, direccion, datos, &mut []);
        }
    }

    fn aux_rd(&mut self, direccion: u32) -> u8 {
        match self.senas.salida {
            Some(s) if self.activo() => self.soporte.aux_leer(s.puerto, direccion).unwrap_or(0),
            _ => 0,
        }
    }

    fn aux_wr(&mut self, direccion: u32, valor: u8) {
        if let Some(s) = self.senas.salida
            && self.activo()
        {
            self.soporte.aux_escribir(s.puerto, direccion, valor);
        }
    }

    fn pll(&mut self, cual: u32, khz: u32) -> Result<(), Fallo> {
        if self.activo() {
            self.soporte.pll(cual, khz).map_err(|f| f.en("guion del VBIOS"))?;
        }
        Ok(())
    }

    fn dormir_ms(&self, ms: u64) {
        if self.activo() {
            espera::pausa_ms(ms);
        }
    }

    // --- Condiciones -----------------------------------------------------------------------

    fn cumple(&mut self, condicion: u8) -> bool {
        let t = tabla(self.bios, 0x06);
        if t == 0 {
            return false;
        }
        let e = t + usize::from(condicion) * 12;
        let (registro, mascara, valor) = (self.bios.r32(e), self.bios.r32(e + 4), self.bios.r32(e + 8));
        self.rd(registro) & mascara == valor
    }

    fn cumple_io(&mut self, condicion: u8) -> bool {
        let t = tabla(self.bios, 0x08);
        if t == 0 {
            return false;
        }
        let e = t + usize::from(condicion) * 5;
        let (puerto, indice) = (self.bios.r16(e), self.bios.r8(e + 2));
        let (mascara, valor) = (self.bios.r8(e + 3), self.bios.r8(e + 4));
        self.vga_rd(puerto, indice) & mascara == valor
    }

    fn cumple_bandera(&mut self, condicion: u8) -> bool {
        let t = tabla(self.bios, 0x0a);
        if t == 0 {
            return false;
        }
        let e = t + usize::from(condicion) * 9;
        let (puerto, indice) = (self.bios.r16(e), self.bios.r8(e + 2));
        let (mascara, giro) = (self.bios.r8(e + 3), self.bios.r8(e + 4));
        let datos = usize::from(self.bios.r16(e + 5));
        let (mascara_dato, valor) = (self.bios.r8(e + 7), self.bios.r8(e + 8));
        let leido = (self.vga_rd(puerto, indice) & mascara).checked_shr(u32::from(giro)).unwrap_or(0);
        self.bios.r8(datos + usize::from(leido)) & mascara_dato == valor
    }

    fn conector(&self) -> u8 {
        match self.senas.salida {
            Some(s) if self.activo() => self.dcb.conector(s.conector).map_or(0xff, |c| c.tipo),
            _ => 0xff,
        }
    }

    // --- El bucle ----------------------------------------------------------------------------

    fn bucle(&mut self) -> Result<(), Fallo> {
        self.anidado += 1;
        if self.anidado > ANIDAMIENTO {
            return Err(self.mal("guiones demasiado anidados"));
        }
        while self.d != 0 {
            self.contar()?;
            if self.d >= 0x2_0000 {
                return Err(self.mal("se sale del VBIOS"));
            }
            let codigo = self.u8(0);
            self.operacion(codigo)?;
        }
        self.anidado -= 1;
        Ok(())
    }

    /// Salta a `destino`, lo corre y vuelve a donde estaba.
    fn llamar(&mut self, destino: u16) -> Result<(), Fallo> {
        let vuelta = self.d;
        self.d = usize::from(destino);
        self.bucle()?;
        self.d = vuelta;
        Ok(())
    }

    fn operacion(&mut self, codigo: u8) -> Result<(), Fallo> {
        match codigo {
            // Escribir un registro u otro según un valor VGA.
            0x32 => {
                let (puerto, indice) = (self.u16(1), self.u8(3));
                let (mascara, giro, cuantos) = (self.u8(4), self.u8(5), self.u8(6));
                let registro = self.u32(7);
                self.avanzar(11);
                let cual = (self.vga_rd(puerto, indice) & mascara).checked_shr(u32::from(giro)).unwrap_or(0);
                for i in 0..cuantos {
                    if i == cual {
                        let dato = self.u32(0);
                        self.wr(registro, dato);
                    }
                    self.avanzar(4);
                }
            }
            // Repetir hasta el fin de repetición.
            0x33 => {
                let mut veces = self.u8(1);
                let anterior = self.repetir;
                self.avanzar(2);
                self.repetir = self.d;
                self.fin_repetir = self.d;
                while veces > 0 {
                    veces -= 1;
                    self.d = self.repetir;
                    self.contar()?;
                    self.bucle()?;
                }
                self.d = self.fin_repetir;
                self.repetir = anterior;
            }
            // PLL según un valor VGA, con o sin doblar.
            0x34 => {
                let (puerto, indice) = (self.u16(1), self.u8(3));
                let (mascara, giro) = (self.u8(4), self.u8(5));
                let (bandera, cuantos) = (self.u8(6) as i8, self.u8(7));
                let registro = self.u32(8);
                self.avanzar(12);
                let cual = (self.vga_rd(puerto, indice) & mascara).checked_shr(u32::from(giro)).unwrap_or(0);
                for i in 0..cuantos {
                    if i == cual {
                        let mut khz = u32::from(self.u16(0)) * 10;
                        if bandera > 0 && self.cumple_bandera(bandera as u8) {
                            khz *= 2;
                        }
                        self.pll(registro, khz)?;
                    }
                    self.avanzar(2);
                }
            }
            0x36 => {
                self.avanzar(1);
                if self.repetir != 0 {
                    self.fin_repetir = self.d;
                    self.d = 0;
                }
            }
            0x37 => {
                let registro = self.u32(1);
                let (giro, mascara_reg) = (self.u8(5), self.u8(6));
                let (puerto, indice, mascara) = (self.u16(7), self.u8(9), self.u8(10));
                self.avanzar(11);
                let antes = self.vga_rd(puerto, indice) & mascara;
                let dato = girar(self.rd(registro), giro) as u8 & mascara_reg;
                self.vga_wr(puerto, indice, antes | dato);
            }
            // NOT.
            0x38 => {
                self.avanzar(1);
                self.ejecutar ^= 0x02;
            }
            0x39 => {
                let c = self.u8(1);
                self.avanzar(2);
                if !self.cumple_bandera(c) {
                    self.condicion(false);
                }
            }
            // Condiciones genéricas.
            0x3a => {
                let (cual, largo) = (self.u8(1), self.u8(2));
                self.avanzar(3);
                match cual {
                    0 => {
                        if self.conector() != 0x47 {
                            self.condicion(false);
                        }
                    }
                    1 | 2 => {
                        let banderas = self.senas.salida.and_then(|s| {
                            let enlaces = u16::from(s.enlaces) << 6 | u16::from(s.salidas_or);
                            let hasht = u16::from(TipoSalida::Dp.codigo());
                            salidas::Dp::buscar(self.bios, hasht, enlaces).map(|d| d.banderas)
                        });
                        if banderas.is_some_and(|b| b & cual == 0) {
                            self.condicion(false);
                        }
                    }
                    5 => {
                        if self.aux_rd(0x0d) & 1 == 0 {
                            self.condicion(false);
                        }
                    }
                    7 => self.condicion(false),
                    _ => self.avanzar(usize::from(largo)),
                }
            }
            0x3b | 0x3c => {
                let indice = self.u8(1);
                let bit = 1u8.checked_shl(u32::from(self.senas.or)).unwrap_or(0);
                self.avanzar(2);
                let dato = self.vga_rd(0x03d4, indice);
                self.vga_wr(0x03d4, indice, if codigo == 0x3b { dato & !bit } else { dato | bit });
            }
            0x47 | 0x48 => {
                let (registro, mascara) = (self.u32(1), self.u32(5));
                self.avanzar(9);
                if codigo == 0x47 {
                    self.cambiar(registro, mascara, 0);
                } else {
                    self.cambiar(registro, 0, mascara);
                }
            }
            0x49 => {
                let (control, datos) = (self.u32(1), self.u32(5));
                let (mascara, valor, cuantos) = (self.u32(9), self.u32(13), self.u8(17));
                self.avanzar(18);
                for _ in 0..cuantos {
                    let (indice, dato) = (self.u8(0), self.u8(1));
                    self.avanzar(2);
                    self.wr(datos, u32::from(dato));
                    self.cambiar(control, !mascara, valor | u32::from(indice));
                }
            }
            0x4a => {
                let (puerto, indice) = (self.u16(1), self.u8(3));
                let (mascara, giro, cuantos) = (self.u8(4), self.u8(5), self.u8(6));
                let registro = self.u32(7);
                self.avanzar(11);
                let cual = (self.vga_rd(puerto, indice) & mascara).checked_shr(u32::from(giro)).unwrap_or(0);
                for i in 0..cuantos {
                    if i == cual {
                        let khz = self.u32(0);
                        self.pll(registro, khz)?;
                    }
                    self.avanzar(4);
                }
            }
            0x4b => {
                let (registro, khz) = (self.u32(1), self.u32(5));
                self.avanzar(9);
                self.pll(registro, khz)?;
            }
            // I²C: cambiar bits, escribir registros, escribir una ráfaga.
            0x4c => {
                let (indice, direccion, cuantos) = (self.u8(1), self.u8(2) >> 1, self.u8(3));
                self.avanzar(4);
                for _ in 0..cuantos {
                    let (registro, mascara, dato) = (self.u8(0), self.u8(1), self.u8(2));
                    self.avanzar(3);
                    if let Some(v) = self.i2c_registro(indice, direccion, registro) {
                        self.i2c_escribir(indice, direccion, &[registro, (v & mascara) | dato]);
                    }
                }
            }
            0x4d => {
                let (indice, direccion, cuantos) = (self.u8(1), self.u8(2) >> 1, self.u8(3));
                self.avanzar(4);
                for _ in 0..cuantos {
                    let (registro, dato) = (self.u8(0), self.u8(1));
                    self.avanzar(2);
                    self.i2c_escribir(indice, direccion, &[registro, dato]);
                }
            }
            0x4e => {
                let (indice, direccion, cuantos) = (self.u8(1), self.u8(2) >> 1, self.u8(3));
                self.avanzar(4);
                let mut datos = [0u8; 256];
                for d in datos.iter_mut().take(usize::from(cuantos)) {
                    *d = self.u8(0);
                    self.avanzar(1);
                }
                self.i2c_escribir(indice, direccion, &datos[..usize::from(cuantos)]);
            }
            // Los TMDS de antes de los SOR.
            0x4f => {
                let (tmds, direccion, mascara, dato) = (self.u8(1), self.u8(2), self.u8(3), self.u8(4));
                self.avanzar(5);
                if let Some(r) = self.registro_tmds(tmds) {
                    self.wr(r, u32::from(direccion) | 0x0001_0000);
                    let antes = self.rd(r + 4);
                    self.wr(r + 4, u32::from(dato) | (antes & u32::from(mascara)));
                    self.wr(r, u32::from(direccion));
                }
            }
            0x50 => {
                let (tmds, cuantos) = (self.u8(1), self.u8(2));
                let registro = self.registro_tmds(tmds);
                self.avanzar(3);
                for _ in 0..cuantos {
                    let (direccion, dato) = (self.u8(0), self.u8(1));
                    self.avanzar(2);
                    if let Some(r) = registro {
                        self.wr(r + 4, u32::from(dato));
                        self.wr(r, u32::from(direccion));
                    }
                }
            }
            0x51 => {
                let (dir0, dir1, mut base, cuantos) = (self.u8(1), self.u8(2), self.u8(3), self.u8(4));
                self.avanzar(5);
                let guardado = self.vga_rd(0x03d4, dir0);
                for _ in 0..cuantos {
                    let dato = self.u8(0);
                    self.avanzar(1);
                    self.vga_wr(0x03d4, dir0, base);
                    base = base.wrapping_add(1);
                    self.vga_wr(0x03d4, dir1, dato);
                }
                self.vga_wr(0x03d4, dir0, guardado);
            }
            0x52 => {
                let (indice, mascara, dato) = (self.u8(1), self.u8(2), self.u8(3));
                self.avanzar(4);
                let v = self.vga_rd(0x03d4, indice) & mascara;
                self.vga_wr(0x03d4, indice, v | dato);
            }
            0x53 => {
                let (indice, dato) = (self.u8(1), self.u8(2));
                self.avanzar(3);
                self.vga_wr(0x03d4, indice, dato);
            }
            0x54 => {
                let cuantos = self.u8(1);
                self.avanzar(2);
                for _ in 0..cuantos {
                    let (indice, dato) = (self.u8(0), self.u8(1));
                    self.avanzar(2);
                    self.vga_wr(0x03d4, indice, dato);
                }
            }
            // Esperar una condición; si no llega, se deja de ejecutar.
            0x56 => {
                let (c, reintentos) = (self.u8(1), self.u8(2));
                let mut veces = (u16::from(reintentos) * 50).min(100);
                self.avanzar(3);
                if !self.activo() {
                    return Ok(());
                }
                while veces > 0 {
                    veces -= 1;
                    if self.cumple(c) {
                        return Ok(());
                    }
                    self.dormir_ms(20);
                }
                self.condicion(false);
            }
            0x57 => {
                let ms = self.u16(1);
                self.avanzar(3);
                self.dormir_ms(u64::from(ms));
            }
            0x58 => {
                let (mut registro, cuantos) = (self.u32(1), self.u8(5));
                self.avanzar(6);
                for _ in 0..cuantos {
                    let dato = self.u32(0);
                    self.avanzar(4);
                    self.wr(registro, dato);
                    registro = registro.wrapping_add(4);
                }
            }
            0x59 => {
                let registro = self.u32(1);
                let khz = u32::from(self.bios.r16(usize::from(self.u16(5)))) * 1000;
                self.avanzar(7);
                self.pll(registro, khz)?;
            }
            0x5a => {
                let registro = self.u32(1);
                let dato = self.bios.r32(usize::from(self.u16(5)));
                self.avanzar(7);
                self.wr(registro, dato);
            }
            0x5b => {
                let destino = self.u16(1);
                if self.activo() {
                    self.llamar(destino)?;
                }
                self.avanzar(3);
            }
            0x5c => {
                let destino = self.u16(1);
                if self.activo() {
                    self.d = usize::from(destino);
                } else {
                    self.avanzar(3);
                }
            }
            0x5e => {
                let (indice, direccion, registro) = (self.u8(1), self.u8(2), self.u8(3));
                let (mascara, dato) = (self.u8(4), self.u8(5));
                self.avanzar(6);
                self.forzar(true);
                let leido = self.i2c_registro(indice, direccion, registro);
                if leido.is_none_or(|v| v & mascara != dato) {
                    self.condicion(false);
                }
                self.forzar(false);
            }
            0x5f => {
                let origen = self.u32(1);
                let giro = self.u8(5);
                let (mascara, inversion) = (self.u32(6), self.u32(10));
                let (destino, conservar) = (self.u32(14), self.u32(18));
                self.avanzar(22);
                let dato = girar(self.rd(origen), giro);
                self.cambiar(destino, !conservar, (dato & mascara) ^ inversion);
            }
            0x62 => {
                let (puerto, indice, dato) = (self.u16(1), self.u8(3), self.u8(4));
                self.avanzar(5);
                self.vga_wr(puerto, indice, dato);
            }
            // El cálculo de memoria de placas sin guion propio: nada que hacer
            // desde Kepler.
            0x63 => self.avanzar(1),
            0x65 => {
                let (registro, uno, dos) = (self.u32(1), self.u32(5), self.u32(9));
                self.avanzar(13);
                self.forzar(true);
                let guardado = self.cambiar(0x00_184c, 0x0000_0f00, 0);
                self.wr(registro, uno);
                if self.activo() {
                    espera::pausa_us(10);
                }
                self.wr(registro, dos);
                self.wr(0x00_184c, guardado);
                self.cambiar(0x00_1850, 1, 0);
                self.forzar(false);
            }
            // Configuración de memoria y relojes de VBIOS viejos: en los de estas
            // placas terminan el guion.
            0x66..=0x68 => self.d = 0,
            0x69 => {
                let (puerto, mascara, dato) = (self.u16(1), self.u8(3), self.u8(4));
                self.avanzar(5);
                if puerto == 0x03c3 && dato == 0x01 {
                    self.encender_vga();
                }
                if self.activo() {
                    let cabeza = self.senas.cabeza;
                    let v = self.soporte.vga_leer(cabeza, puerto) & mascara;
                    self.soporte.vga_escribir(cabeza, puerto, dato | v);
                }
            }
            0x6b => {
                let indice = self.u8(1);
                let destino = self.bios.r16(tabla(self.bios, 0x00) + usize::from(indice) * 2);
                if destino != 0 && self.activo() {
                    self.llamar(destino)?;
                }
                self.avanzar(2);
            }
            0x6d => {
                let (mascara, valor) = (self.u8(1), self.u8(2));
                self.avanzar(3);
                if self.rd(0x10_0000) & u32::from(mascara) != u32::from(valor) {
                    self.condicion(false);
                }
            }
            0x6e => {
                let (registro, conservar, dato) = (self.u32(1), self.u32(5), self.u32(9));
                self.avanzar(13);
                self.cambiar(registro, !conservar, dato);
            }
            0x6f => {
                let cual = self.u8(1);
                let t = tabla(self.bios, 0x04);
                if t != 0 {
                    let e = t + usize::from(cual) * 8;
                    let (registro, dato) = (self.bios.r32(e), self.bios.r32(e + 4));
                    self.wr(registro, dato);
                }
                self.avanzar(2);
            }
            // Fin.
            0x71 => self.d = 0,
            // Volver a ejecutar tras una condición.
            0x72 => {
                self.avanzar(1);
                self.condicion(true);
            }
            0x73 => {
                let (mascara, valor) = (self.u32(1), self.u32(5));
                self.avanzar(9);
                if self.rd(0x10_1000) & mascara != valor {
                    self.condicion(false);
                }
            }
            0x74 => {
                let us = self.u16(1);
                self.avanzar(3);
                if self.activo() {
                    if us < 1000 {
                        espera::pausa_us(u64::from(us));
                    } else {
                        espera::pausa_ms((u64::from(us) + 900) / 1000);
                    }
                }
            }
            0x75 => {
                let c = self.u8(1);
                self.avanzar(2);
                if !self.cumple(c) {
                    self.condicion(false);
                }
            }
            0x76 => {
                let c = self.u8(1);
                self.avanzar(2);
                if !self.cumple_io(c) {
                    self.condicion(false);
                }
            }
            0x77 => {
                let (registro, dato) = (self.u32(1), self.u16(5));
                self.avanzar(7);
                self.wr(registro, u32::from(dato));
            }
            0x78 => {
                let (puerto, indice) = (self.u16(1), self.u8(3));
                let (mascara, dato) = (self.u8(4), self.u8(5));
                self.avanzar(6);
                let v = self.vga_rd(puerto, indice) & mascara;
                self.vga_wr(puerto, indice, dato | v);
            }
            0x79 => {
                let (registro, khz) = (self.u32(1), u32::from(self.u16(5)) * 10);
                self.avanzar(7);
                self.pll(registro, khz)?;
            }
            0x7a => {
                let (registro, mut dato) = (self.u32(1), self.u32(5));
                self.avanzar(9);
                // PMC_ENABLE nunca apaga el maestro.
                if registro == 0x00_0200 {
                    dato |= 1;
                }
                self.wr(registro, dato);
            }
            // Según la configuración de VRAM de la placa.
            0x87 => {
                let tipo = self.u8(1);
                let (cuantas, mia) = self.configuracion_ram();
                self.avanzar(2);
                for i in 0..cuantas {
                    if i == mia {
                        let khz = self.u32(0);
                        self.pll(u32::from(tipo), khz)?;
                    }
                    self.avanzar(4);
                }
            }
            0x8c | 0x8d | 0x92 => self.avanzar(1),
            0x8e => {
                self.avanzar(1);
                if self.activo() {
                    self.soporte.gpio_reiniciar(&|_| true);
                }
            }
            0x8f => {
                let (mut registro, paso, cuantos) = (self.u32(1), self.u8(5), self.u8(6));
                let (configuraciones, mia) = self.configuracion_ram();
                self.avanzar(7);
                for _ in 0..cuantos {
                    for j in 0..configuraciones {
                        if j == mia {
                            let dato = self.u32(0);
                            self.wr(registro, dato);
                        }
                        self.avanzar(4);
                    }
                    self.contar()?;
                    registro = registro.wrapping_add(u32::from(paso));
                }
            }
            0x90 => {
                let (origen, destino) = (self.u32(1), self.u32(5));
                self.avanzar(9);
                let dato = self.rd(origen);
                self.wr(destino, dato);
            }
            0x91 => {
                let (registro, cuantos) = (self.u32(1), self.u8(5));
                self.avanzar(6);
                for _ in 0..cuantos {
                    let dato = self.u32(0);
                    self.wr(registro, dato);
                    self.avanzar(4);
                }
            }
            0x96 => {
                let (origen, giro, mascara, indice) = (self.u32(1), self.u8(5), self.u8(6), self.u8(7));
                let (destino, conservar, subida) = (self.u32(8), self.u32(12), self.u8(16));
                self.avanzar(17);
                let dato = girar(self.rd(origen), giro) & u32::from(mascara);
                let t = tabla(self.bios, 0x10);
                let traducido = if t == 0 {
                    0
                } else {
                    match usize::from(self.bios.r16(t + usize::from(indice) * 2)) {
                        0 => 0,
                        lista => u32::from(self.bios.r8(lista + dato as usize)),
                    }
                };
                let poner = traducido.checked_shl(u32::from(subida)).unwrap_or(0);
                self.cambiar(destino, !conservar, poner);
            }
            0x97 => {
                let (registro, mascara, suma) = (self.u32(1), self.u32(5), self.u32(9));
                self.avanzar(13);
                let v = self.rd(registro);
                self.wr(registro, (v & mascara) | (v.wrapping_add(suma) & !mascara));
            }
            0x98 => {
                let (direccion, cuantos) = (self.u32(1), self.u8(5));
                self.avanzar(6);
                for _ in 0..cuantos {
                    let (mascara, dato) = (self.u8(0), self.u8(1));
                    let v = self.aux_rd(direccion) & mascara;
                    self.aux_wr(direccion, v | dato);
                    self.avanzar(2);
                }
            }
            0x99 => {
                let (direccion, cuantos) = (self.u32(1), self.u8(5));
                self.avanzar(6);
                for _ in 0..cuantos {
                    let dato = self.u8(0);
                    self.aux_wr(direccion, dato);
                    self.avanzar(1);
                }
            }
            // Condición por un registro I²C de dirección de 16 bits.
            0x9a => {
                let (indice, direccion) = (self.u8(1), self.u8(2) >> 1);
                let (bajo, alto, mascara, dato) = (self.u8(3), self.u8(4), self.u8(5), self.u8(6));
                self.avanzar(7);
                if self.activo() {
                    let puerto = self.puerto_i2c(indice);
                    let mut leido = [0u8];
                    let bien = self.soporte.i2c(puerto, direccion, &[alto, bajo], &mut leido);
                    if !bien || leido[0] & mascara != dato {
                        self.condicion(false);
                    }
                }
            }
            // Reiniciar las GPIO cuya función no esté en la lista.
            0xa9 => {
                let cuantas = usize::from(self.u8(1));
                self.avanzar(2);
                let mut salvo = [0u8; 256];
                for (i, f) in salvo.iter_mut().take(cuantas).enumerate() {
                    *f = self.u8(i);
                }
                if self.activo() {
                    self.soporte.gpio_reiniciar(&|f| !salvo[..cuantas].contains(&f));
                }
                self.avanzar(cuantas);
            }
            0xaa => self.avanzar(4),
            _ => return Err(self.mal(&format!("operación {codigo:#04x} desconocida"))),
        }
        Ok(())
    }

    fn configuracion_ram(&mut self) -> (u8, u8) {
        let correas = self.soporte.leer(0x10_1000);
        ramcfg(self.bios, correas)
    }

    fn registro_tmds(&self, tmds: u8) -> Option<u32> {
        // Desplazamiento de cada OR respecto del primer PRAMDAC.
        const POR_OR: [u32; 13] = [0, 0, 0x8, 0, 0x2000, 0, 0, 0, 0x2008, 0, 0, 0, 0x2000];
        if tmds >= 0x80 {
            let salida = self.senas.salida?;
            let mut d = *POR_OR.get(usize::from(salida.salidas_or))?;
            if tmds == 0x81 {
                d ^= 8;
            }
            Some(0x68_08b0 + d)
        } else {
            [0x68_08b0, 0x68_08b8, 0x68_28b0, 0x68_28b8].get(usize::from(tmds)).copied()
        }
    }

    /// La secuencia que acompaña a encender el subsistema VGA.
    fn encender_vga(&mut self) {
        self.cambiar(0x61_4100, 0xf080_0000, 0x0080_0000);
        self.cambiar(0x00_e18c, 0x0002_0000, 0x0002_0000);
        self.cambiar(0x61_4900, 0xf080_0000, 0x0080_0000);
        self.cambiar(0x00_0200, 0x4000_0000, 0);
        self.dormir_ms(10);
        self.cambiar(0x00_e18c, 0x0002_0000, 0);
        self.cambiar(0x00_0200, 0x4000_0000, 0x4000_0000);
        self.wr(0x61_4100, 0x0080_0018);
        self.wr(0x61_4900, 0x0080_0018);
        self.dormir_ms(10);
        self.wr(0x61_4100, 0x1000_0018);
        self.wr(0x61_4900, 0x1000_0018);
    }
}

/// Desplazamiento de los guiones: hasta 0x7f a la derecha; desde 0x80, a la
/// izquierda lo que falte hasta 0x100.
fn girar(v: u32, giro: u8) -> u32 {
    if giro < 0x80 {
        v.checked_shr(u32::from(giro)).unwrap_or(0)
    } else {
        v.checked_shl(0x100 - u32::from(giro)).unwrap_or(0)
    }
}
