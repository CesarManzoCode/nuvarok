//! El cómputo del módulo: arma el lote que echa a andar los sombreadores en las
//! unidades de cálculo, con las órdenes de cada generación (GPGPU_WALKER hasta
//! gen 12, COMPUTE_WALKER desde DG2). Hay un taller por espacio de direcciones,
//! con su copia del código: un cliente no puede cambiar el que usan los demás.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};

use crate::cache;
use crate::chip::Chip;
use crate::contexto::{MI_BATCH_BUFFER_END, PIPE_CONTROL, bits_de, pc, primera};
use crate::gt::{Clase, Topologia, Unidad};
use crate::memoria::{Bufer, Gestor, Vista};
use crate::mmio::Mmio;
use crate::ppgtt::Espacio;
use crate::sombreadores::{self, Cual, Paquete};

// El taller: el código, el lote, los datos de cada lanzamiento y, si dibuja, los
// borradores.
const EN_LOTE: usize = 128 << 10;
const EN_VALLA: usize = EN_LOTE + (384 << 10);
const EN_DATOS: usize = EN_VALLA + 4096;
const FIN_DATOS: usize = EN_LOTE + (2 << 20);
/// Un bit por triángulo de la tanda y casilla de 64×64, hasta 8192×8192.
const MASCARAS: usize = 2 << 20;
/// Los triángulos ya preparados de una tanda.
const TRIANGULOS: usize = 192 << 10;

/// Lo más que pide un lanzamiento: órdenes (con su barrera) y datos.
const ORDENES_UNO: usize = 96 * 4;
const DATOS_UNO: usize = 1536;

/// Lo que se le da a cada hilo hasta gen 12: 19 registros de 32 octetos comunes
/// y uno propio con su número.
const COMUNES: usize = 19 * 32;
const POR_HILO: usize = 32;
const HILOS_GRUPO: usize = 8;

const PIPELINE_SELECT_GEN9: u32 = 0x6904_0302;
const PIPELINE_SELECT_GEN12: [u32; 2] = [0x6904_1310, 0x6904_1312];
const PIPELINE_SELECT_XE: u32 = 0x6904_9312;
const STATE_BASE_ADDRESS: u32 = 0x6101_0000;
const MEDIA_VFE_STATE: u32 = 0x7000_0007;
const MEDIA_CURBE_LOAD: u32 = 0x7001_0002;
const MEDIA_INTERFACE_DESCRIPTOR_LOAD: u32 = 0x7002_0002;
const GPGPU_WALKER: u32 = 0x7105_000d;
const MEDIA_STATE_FLUSH: u32 = 0x7004_0000;
const STATE_COMPUTE_MODE: u32 = 0x6105_0000;
const STATE_SYSTEM_MEM_FENCE_ADDRESS: u32 = 0x6109_0001;
const CFE_STATE: u32 = 0x7200_0004;
const COMPUTE_WALKER: u32 = 0x7208_0000;

pub struct Taller {
    chip: Chip,
    unidad: Unidad,
    paquete: &'static Paquete,
    /// Hilos a la vez en toda la gráfica.
    hilos: u32,
    pub b: Bufer,
    v: Vista,
    /// Dónde lo ve la gráfica.
    pub va: u64,
    ordenes: Vec<u32>,
    datos: usize,
    con_borradores: bool,
}

/// Cuántos hilos caben a la vez en las unidades de cálculo.
fn hilos(chip: &Chip, t: &Topologia) -> u32 {
    let por_subrodaja = match chip.graficos {
        0..1100 if chip.es_atom9() => 36,
        0..1200 => 56,
        1200..1255 => 112,
        1255..2000 => 128,
        _ => 64,
    };
    t.subrodajas.max(1) * por_subrodaja
}

/// Registros que el cómputo necesita: el reparto de la L3 y cómo se
/// interrumpe. Van en el anillo, que tiene privilegio.
pub fn registros(chip: &Chip, u: &Unidad) -> Vec<(u32, u32)> {
    let todos: &[(u32, u32)] = match chip.graficos {
        0..1100 => &[(0x7034, 0x6000_0060)],
        1100..1200 => &[
            (0xe18c, 0x20_0020),
            (0xe194, 0x2_0002),
            (0xb0a4, 0xf),
            (0x2090, 0x20_0020),
            (0x20d8, 0x10_0010),
            (0x7034, 0x8000_0640),
            (0x2580, 0x6_0002),
        ],
        1200..1255 => &[
            (0x7018, 0x2000_2000),
            (0x6604, 0xe004_e000),
            (0x7010, 0x4000_4000),
            (0x2090, 0x20_0020),
            (0x20d8, 0x10_0010),
            (0xb134, 0xb000_0040),
            (0x2580, 0x6_0002),
        ],
        1255..2000 => &[(0x20d8, 0x10_0010), (0xb134, 0x200), (0xb158, 0xe0_007f), (0x2580, 0x6_0002)],
        _ => &[(0x6204, 0x20_0020), (0x20d8, 0x10_0010), (0x2580, 0x6_0002)],
    };
    // Los del motor de dibujo no existen en los de cómputo.
    let vale = |r: u32| u.clase == Clase::Dibujo || !(0x2000..0x8000).contains(&r);
    todos.iter().copied().filter(|&(r, _)| vale(r)).collect()
}

impl Taller {
    /// `en`: dónde se ve en `espacio`; si no se dice, en su sitio de la GGTT.
    pub fn nuevo(
        mmio: &Mmio,
        gestor: &mut Gestor,
        espacio: &mut Espacio,
        chip: &Chip,
        (unidad, topologia): (Unidad, &Topologia),
        en: Option<u64>,
        con_borradores: bool,
    ) -> Result<Taller, Fallo> {
        let paquete = sombreadores::de(chip);
        if paquete.codigo.len() > EN_LOTE {
            return Err(Fallo::protocolo("los sombreadores no caben en su sitio"));
        }
        let largo = FIN_DATOS + if con_borradores { MASCARAS + TRIANGULOS } else { 0 };
        let b = gestor.crear(mmio, largo as u64, true)?;
        let va = en.unwrap_or(b.ggtt);
        let v = Vista::nueva(&b.memoria, FIN_DATOS as u64).and_then(|v| {
            espacio.mapear(gestor, va, &b.paginas, b.en_lmem, true)?;
            Ok(v)
        });
        match v {
            Ok(v) => {
                let t = Taller {
                    chip: *chip,
                    unidad,
                    paquete,
                    hilos: hilos(chip, topologia),
                    b,
                    v,
                    va,
                    ordenes: Vec::new(),
                    datos: EN_DATOS,
                    con_borradores,
                };
                t.poner_codigo();
                Ok(t)
            }
            Err(f) => {
                gestor.soltar(mmio, b);
                Err(f)
            }
        }
    }

    /// El código, que un cliente pudo cambiar en su copia.
    pub fn poner_codigo(&self) {
        for (i, t) in self.paquete.codigo.chunks(4).enumerate() {
            let mut p = [0u8; 4];
            p[..t.len()].copy_from_slice(t);
            self.v.escribir32(i * 4, u32::from_le_bytes(p));
        }
    }

    /// Dónde van las máscaras y los triángulos preparados.
    pub fn borradores(&self) -> Option<(u64, u64)> {
        let desde = self.va + FIN_DATOS as u64;
        self.con_borradores.then_some((desde, desde + MASCARAS as u64))
    }

    pub fn soltar(self, mmio: &Mmio, gestor: &mut Gestor) {
        let Taller { b, v, .. } = self;
        drop(v);
        gestor.soltar(mmio, b);
    }

    fn control(&mut self, cero: u32, bits: u32) {
        let bits = bits_de(&self.unidad, bits);
        self.ordenes.extend_from_slice(&[cero, bits, 0, 0, 0, 0]);
    }

    // --- El lote ------------------------------------------------------------------------

    /// Empieza un lote. El anterior ya tiene que haber acabado.
    pub fn empezar(&mut self) {
        self.ordenes.clear();
        self.datos = EN_DATOS;
        let g = self.chip.graficos;
        let hilos = (self.hilos - 1) << 16;
        match g {
            0..1255 => {
                self.control(PIPE_CONTROL, pc::ESPERAR | pc::DATOS | pc::DIBUJO);
                if g >= 1200 {
                    // 1607854226: las direcciones se ponen en modo de dibujo.
                    self.ordenes.push(PIPELINE_SELECT_GEN12[0]);
                }
                self.direcciones();
                self.control(PIPE_CONTROL, pc::SIN_ESTADO | pc::SIN_CONSTANTES | pc::SIN_TEXTURAS | pc::SIN_INSTRUCCIONES);
                self.control(PIPE_CONTROL, pc::ESPERAR | pc::DATOS);
                self.ordenes.push(if g >= 1200 { PIPELINE_SELECT_GEN12[1] } else { PIPELINE_SELECT_GEN9 });
                self.control(PIPE_CONTROL, pc::ESPERAR | pc::DATOS);
                let resto = if g >= 1100 { 0x200 } else { 0x280 };
                let registros = ((COMUNES + POR_HILO * HILOS_GRUPO) / 32).next_multiple_of(2) as u32;
                self.ordenes.extend_from_slice(&[MEDIA_VFE_STATE, 0, 0, hilos | resto, 0, 2 << 16 | registros, 0, 0, 0]);
            }
            _ => {
                self.control(PIPE_CONTROL, pc::ESPERAR | pc::DIBUJO);
                self.ordenes.push(PIPELINE_SELECT_XE);
                self.direcciones();
                if g >= 2000 {
                    let valla = self.va + EN_VALLA as u64;
                    self.ordenes.extend_from_slice(&[STATE_SYSTEM_MEM_FENCE_ADDRESS, valla as u32, (valla >> 32) as u32]);
                    let modo = if g >= 3000 { 0xffff_0400 } else { 0xffff_0000 };
                    self.ordenes.extend_from_slice(&[STATE_COMPUTE_MODE | 1, modo, 0xffff_0040]);
                } else {
                    self.ordenes.extend_from_slice(&[STATE_COMPUTE_MODE, 0xffff_0000]);
                }
                let bits = pc::SIN_ESTADO | pc::SIN_CONSTANTES | pc::SIN_TEXTURAS | pc::SIN_INSTRUCCIONES | pc::ESPERAR;
                self.control(primera(&self.chip, true) | primera(&self.chip, false), bits);
                self.ordenes.extend_from_slice(&[CFE_STATE, 0, 0, hilos, 0, 0]);
            }
        }
    }

    /// STATE_BASE_ADDRESS: todo desde el cero, menos el código y los datos que
    /// se cuentan desde su taller.
    fn direcciones(&mut self) {
        let mocs = cache::mocs_calculo(&self.chip);
        let campo = mocs << 5 | 1;
        let base = |va: u64| [va as u32 | campo, (va >> 32) as u32];
        let g = self.chip.graficos;
        let sin_estado = mocs << 17 | if g >= 1255 { 1 << 24 } else { 0 };
        const TODO: u32 = 0xffff_f001;
        let largo = if g >= 1100 { 22 } else { 19 };
        self.ordenes.extend_from_slice(&[STATE_BASE_ADDRESS | (largo - 2)]);
        self.ordenes.extend(base(0));
        self.ordenes.push(sin_estado);
        self.ordenes.extend(base(0));
        self.ordenes.extend(base(self.va));
        self.ordenes.extend(base(0));
        self.ordenes.extend(base(self.va));
        self.ordenes.extend_from_slice(&[TODO; 4]);
        self.ordenes.extend(base(0));
        self.ordenes.push(0xffff_f000);
        if g >= 1100 {
            self.ordenes.extend(base(0));
            self.ordenes.push(0);
        }
    }

    /// Caben otros `lanzamientos`.
    pub fn cabe(&self, lanzamientos: usize) -> bool {
        let cierre = 64;
        self.ordenes.len() * 4 + lanzamientos * ORDENES_UNO + cierre < EN_VALLA - EN_LOTE && self.datos + lanzamientos * DATOS_UNO <= FIN_DATOS
    }

    /// Deja `palabras` donde la gráfica las lee.
    fn dejar(&mut self, palabras: &[u32]) -> Result<usize, Fallo> {
        let d = self.datos;
        let fin = d + (palabras.len() * 4).next_multiple_of(64);
        if fin > FIN_DATOS {
            return Err(Fallo::nuevo(Causa::Lleno, "los datos de un cálculo no caben en su lote"));
        }
        for (i, &p) in palabras.iter().enumerate() {
            self.v.escribir32(d + i * 4, p);
        }
        self.datos = fin;
        Ok(d)
    }

    /// Deja los parámetros de un sombreador y devuelve dónde quedaron.
    pub fn parametros(&mut self, palabras: &[u32]) -> Result<u64, Fallo> {
        let d = self.dejar(palabras)?;
        Ok(self.va + d as u64)
    }

    /// Echa a andar un programa en `grupos` grupos.
    pub fn lanzar(&mut self, cual: Cual, parametros: u64, (x, y, z): (u32, u32, u32)) -> Result<(), Fallo> {
        if x == 0 || y == 0 || z == 0 {
            return Ok(());
        }
        let paquete = self.paquete;
        let p = paquete.programa(cual);
        let mut descriptor = p.descriptor;
        descriptor[0] |= p.desde;
        let directo = [parametros as u32, (parametros >> 32) as u32];
        let g = self.chip.graficos;
        if g < 1255 {
            let hilos = p.hilos.clamp(1, HILOS_GRUPO as u32);
            let mut datos = Vec::with_capacity(16 + (COMUNES + POR_HILO * HILOS_GRUPO) / 4);
            datos.extend_from_slice(&descriptor);
            datos.resize(16, 0);
            datos.extend_from_slice(&directo);
            datos.resize(16 + COMUNES / 4, 0);
            for n in 0..hilos {
                datos.extend_from_slice(&[0, 0, 0, 0, n, 0, 0, 0]);
            }
            let d = self.dejar(&datos)? as u32;
            let largo = (COMUNES as u32 + POR_HILO as u32 * hilos).next_multiple_of(64);
            let simd = (p.simd / 16) << 30;
            self.ordenes.extend_from_slice(&[MEDIA_CURBE_LOAD, 0, largo, d + 64]);
            self.ordenes.extend_from_slice(&[MEDIA_INTERFACE_DESCRIPTOR_LOAD, 0, 32, d]);
            self.ordenes.extend_from_slice(&[GPGPU_WALKER, 0, 0, 0, simd | (hilos - 1), 0, 0, x, 0, 0, y, 0, z, p.mascara, 0xffff_ffff]);
            self.ordenes.extend_from_slice(&[MEDIA_STATE_FLUSH, 0]);
            return Ok(());
        }
        // El programa recibe la dirección de donde está la de sus parámetros.
        let indirecto = self.parametros(&directo)?;
        // Xe2 tiene una palabra más antes del descriptor.
        let (largo, en_descriptor) = if g >= 2000 { (40usize, 19usize) } else { (39, 18) };
        let mut w = [0u32; 40];
        w[0] = COMPUTE_WALKER | (largo as u32 - 2);
        w[4] = (p.simd / 16) << 30 | 1 << 29 | p.emite << 26 | 1 << 25 | (p.simd / 16) << 17;
        w[5] = p.mascara;
        // Lado del grupo, menos uno: 8×8 o 16×1.
        w[6] = if matches!(cual, Cual::Componer | Cual::Pintar) { 7 << 10 | 7 } else { 15 };
        (w[7], w[8], w[9]) = (x, y, z);
        w[en_descriptor..en_descriptor + 8].copy_from_slice(&descriptor);
        w[en_descriptor + 8] = cache::mocs_calculo(&self.chip) << 5;
        w[en_descriptor + 13] = indirecto as u32;
        w[en_descriptor + 14] = (indirecto >> 32) as u32;
        self.ordenes.extend_from_slice(&w[..largo]);
        Ok(())
    }

    /// Lo que viene ve lo que escribió lo anterior.
    pub fn barrera(&mut self) {
        let mut bits = pc::ESPERAR | pc::DATOS;
        if self.chip.graficos < 1255 {
            // Hasta gen 12 parar exige algo más que hacer.
            bits |= pc::ESPERAR_PIXELES;
        }
        self.control(primera(&self.chip, true), bits);
    }

    /// Acaba el lote y dice dónde empieza.
    pub fn cerrar(&mut self) -> Result<u64, Fallo> {
        self.barrera();
        self.ordenes.push(MI_BATCH_BUFFER_END);
        if self.ordenes.len() * 4 > EN_VALLA - EN_LOTE {
            return Err(Fallo::nuevo(Causa::Lleno, format!("un lote de cálculo de {} palabras", self.ordenes.len())));
        }
        for (i, &p) in self.ordenes.iter().enumerate() {
            self.v.escribir32(EN_LOTE + i * 4, p);
        }
        Ok(self.va + EN_LOTE as u64)
    }
}
