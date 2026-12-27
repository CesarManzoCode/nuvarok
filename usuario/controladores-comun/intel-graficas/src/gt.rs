//! Un GT: el bloque con motores, su microcontrolador y sus registros. Hasta DG2
//! hay uno; desde Meteor Lake el de video va aparte, con los mismos registros
//! corridos. Aquí están los accesos, los registros repetidos (MCR), los
//! fusibles y el reinicio.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::Fallo;

use crate::chip::{Chip, Familia};
use crate::mmio::{CORRE_MEDIOS, Mmio, con_mascara, sin_mascara};

/// Hasta dónde se corren los registros del GT de video.
const LIMITE_CORRIDOS: u32 = 0x4_0000;

const GMD_ID: u32 = 0xd8c;
const FUSE2: u32 = 0x9120;
const FUSE4: u32 = 0x9114;
const FUSE3_ESPEJO: u32 = 0x9118;
const EU_APAGADAS: u32 = 0x9134;
const DSS_GEOMETRIA: u32 = 0x913c;
const FUSIBLES_VIDEO: u32 = 0x9140;
const DSS_COMPUTO: u32 = 0x9144;
const DSS_COMPUTO_XE2: [u32; 3] = [0x9144, 0x9148, 0x914c];
const DSS_GEOMETRIA_XE2: [u32; 3] = [0x913c, 0x9150, 0x9154];

const MCR_SELECTOR: u32 = 0xfdc;
const MCR_SELECTOR_MTL: u32 = 0xfd4;
/// En DG2 es otro selector; desde Meteor Lake, el semáforo del selector.
const MCR_SEMAFORO: u32 = 0xfd0;
const MCR_SELECTOR_SF: u32 = 0xfd8;
const MCR_TODOS: u32 = 1 << 31;

pub const GDRST: u32 = 0x941c;
const GDRST_ENTERO: u32 = 1 << 0;

const PEDIR_VDBOX: u32 = 0xa540;
const PEDIR_VEBOX: u32 = 0xa560;
const ACK_VDBOX: u32 = 0xd50;
const ACK_VEBOX: u32 = 0xd70;
/// En gen 9 los motores de video comparten un dominio.
const PEDIR_MEDIOS_GEN9: u32 = 0xa270;
const ACK_MEDIOS_GEN9: u32 = 0xd88;

/// Las clases de motores, con el número que les da el hardware en el
/// descriptor de un contexto.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Clase {
    Dibujo,
    Video,
    MejoraVideo,
    Copias,
    Computo,
}

impl Clase {
    /// La clase como la llama el hardware.
    pub fn hardware(self) -> u32 {
        match self {
            Clase::Dibujo => 0,
            Clase::Video => 1,
            Clase::MejoraVideo => 2,
            Clase::Copias => 3,
            Clase::Computo => 5,
        }
    }

    /// La clase como la llama el GuC.
    pub fn guc(self) -> u32 {
        match self {
            Clase::Dibujo => 0,
            Clase::Video => 1,
            Clase::MejoraVideo => 2,
            Clase::Copias => 3,
            Clase::Computo => 4,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Clase::Dibujo => "de dibujo",
            Clase::Video => "de video",
            Clase::MejoraVideo => "de mejora de video",
            Clase::Copias => "de copias",
            Clase::Computo => "de cómputo",
        }
    }
}

/// Un motor que esta gráfica tiene.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Unidad {
    pub clase: Clase,
    /// Cuál de su clase, contando los que faltan.
    pub instancia: u32,
    /// Cuál de su clase, contando solo los que hay.
    pub logica: u32,
    /// Dónde empiezan sus registros, sin correr.
    pub base: u32,
}

const BASES_VIDEO: [u32; 8] = [0x1c_0000, 0x1c_4000, 0x1d_0000, 0x1d_4000, 0x1e_0000, 0x1e_4000, 0x1f_0000, 0x1f_4000];
const BASES_MEJORA: [u32; 4] = [0x1c_8000, 0x1d_8000, 0x1e_8000, 0x1f_8000];
const BASES_COMPUTO: [u32; 4] = [0x1_a000, 0x1_c000, 0x1_e000, 0x2_6000];
pub const BASE_DIBUJO: u32 = 0x2000;
pub const BASE_COPIAS: u32 = 0x2_2000;

/// La revisión exacta del bloque de motores: decide qué arreglos lleva.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Version {
    /// Por cien: 1255, 1271, 2004…
    pub numero: u32,
    /// 0 es A0 y 4 es B0.
    pub paso: u32,
}

/// Lo que dicen los fusibles de los motores de cálculo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Topologia {
    /// Subrodajas (o DSS, o núcleos Xe) con motores de cálculo.
    pub subrodajas: u32,
    /// La primera que existe.
    pub primera: u32,
    pub rodajas: u32,
    /// Unidades de cálculo de cada subrodaja, donde el contexto las pide.
    pub unidades: u32,
    /// Rodajas de cómputo con su propio motor, un bit por cada una.
    pub rodajas_computo: u32,
}

#[derive(Clone, Copy)]
pub struct Gt<'a> {
    pub m: &'a Mmio,
    pub medios: bool,
    chip: Chip,
}

impl<'a> Gt<'a> {
    pub fn principal(m: &'a Mmio, chip: &Chip) -> Gt<'a> {
        Gt { m, medios: false, chip: *chip }
    }

    /// El GT de video, si es aparte.
    pub fn de_medios(m: &'a Mmio, chip: &Chip) -> Option<Gt<'a>> {
        (chip.graficos >= 1270).then_some(Gt { m, medios: true, chip: *chip })
    }

    pub fn nombre(&self) -> &'static str {
        if self.medios { "GT de video" } else { "GT" }
    }

    fn d(&self, r: u32) -> u32 {
        if self.medios && r < LIMITE_CORRIDOS { r + CORRE_MEDIOS } else { r }
    }

    pub fn leer(&self, r: u32) -> u32 {
        self.m.leer(self.d(r))
    }

    pub fn escribir(&self, r: u32, v: u32) {
        self.m.escribir(self.d(r), v);
    }

    pub fn cambiar(&self, r: u32, quitar: u32, poner: u32) {
        self.m.cambiar(self.d(r), quitar, poner);
    }

    pub fn asentar(&self, r: u32) {
        self.m.asentar(self.d(r));
    }

    pub fn esperar(&self, que: &str, r: u32, mascara: u32, esperado: u32, plazo_us: u64) -> Result<u32, Fallo> {
        self.m.esperar(que, self.d(r), mascara, esperado, plazo_us)
    }

    /// Hace `f` con este GT despierto.
    pub fn despierto<T>(&self, f: impl FnOnce() -> Result<T, Fallo>) -> Result<T, Fallo> {
        if !self.medios {
            return self.m.despierto(f);
        }
        self.m.despertar_medios()?;
        let salida = f();
        self.m.dormir_medios();
        salida
    }

    /// Hace `f` con el bloque de un motor de video despierto; los demás van con
    /// su GT.
    pub fn con_motor<T>(&self, u: &Unidad, f: impl FnOnce() -> Result<T, Fallo>) -> Result<T, Fallo> {
        let (pedir, ack) = match u.clase {
            Clase::Video | Clase::MejoraVideo if self.chip.graficos < 1100 => (PEDIR_MEDIOS_GEN9, ACK_MEDIOS_GEN9),
            Clase::Video => (PEDIR_VDBOX + 4 * u.instancia, ACK_VDBOX + 4 * u.instancia),
            Clase::MejoraVideo => (PEDIR_VEBOX + 4 * u.instancia, ACK_VEBOX + 4 * u.instancia),
            _ => return f(),
        };
        self.escribir(pedir, con_mascara(1));
        self.esperar("el motor de video no despertó", ack, 1, 1, 50_000)?;
        let salida = f();
        self.escribir(pedir, sin_mascara(1));
        salida
    }

    // --- Registros repetidos (MCR) -------------------------------------------------------

    fn tomar_selector(&self) {
        if self.chip.graficos >= 1270 {
            // El semáforo se comparte con el firmware. Si no lo suelta, se sigue:
            // el que lo tenía ya no contesta.
            let _ = espera::hasta(1_000, || self.leer(MCR_SEMAFORO) & 1 != 0);
        }
    }

    fn soltar_selector(&self) {
        if self.chip.graficos >= 1270 {
            self.escribir(MCR_SEMAFORO, 1);
        }
    }

    fn selector(&self) -> u32 {
        if self.chip.graficos >= 1270 { MCR_SELECTOR_MTL } else { MCR_SELECTOR }
    }

    /// Escribe todas las copias de un registro repetido.
    pub fn escribir_mcr(&self, r: u32, v: u32) {
        self.tomar_selector();
        if self.chip.graficos >= 1255 {
            self.escribir(self.selector(), MCR_TODOS);
        }
        self.escribir(r, v);
        self.soltar_selector();
    }

    /// Este GT tiene registros con copias que se eligen.
    pub fn hay_copias(&self) -> bool {
        self.chip.graficos >= 1255
    }

    /// Lee una copia que exista de un registro repetido.
    pub fn leer_mcr(&self, r: u32) -> u32 {
        let Some((grupo, instancia)) = self.copia(r) else {
            return self.leer(r);
        };
        let elegida = if self.chip.graficos >= 1270 { grupo << 8 | instancia } else { grupo << 27 | instancia << 24 };
        self.tomar_selector();
        self.escribir(self.selector(), MCR_TODOS | elegida);
        let v = self.leer(r);
        self.escribir(self.selector(), MCR_TODOS);
        self.soltar_selector();
        v
    }

    pub fn cambiar_mcr(&self, r: u32, quitar: u32, poner: u32) {
        let v = self.leer_mcr(r);
        self.escribir_mcr(r, v & !quitar | poner);
    }

    /// Qué copia (grupo, instancia) de un registro contesta. `None`: no hace
    /// falta elegir.
    pub fn copia(&self, r: u32) -> Option<(u32, u32)> {
        if self.chip.graficos < 1255 {
            return None;
        }
        if self.medios {
            return Some((0, 0));
        }
        let dss = || {
            let primera = self.topologia().primera;
            // Cuatro por rodaja.
            (primera / 4, primera % 4)
        };
        let fuse3 = self.leer(FUSE3_ESPEJO);
        if self.chip.graficos < 1270 {
            let m = (fuse3 & 0xf).trailing_zeros().min(3);
            return match r {
                0xb00..=0xbff | 0x1000..=0x1fff | 0x4000..=0x4aff | 0x8700..=0x87ff | 0xc800..=0xcfff | 0xf000..=0xffff => None,
                0x8c80..=0x8cff | 0xb100..=0xb3ff => Some((m * 2 & 7, 0)),
                0xb000..=0xb0ff | 0xd880..=0xd8ff => Some((m * 2, 0)),
                0xdd00..=0xddff | 0xe900..=0xefff => Some((m, 0)),
                _ => Some(dss()),
            };
        }
        if self.chip.graficos < 2000 {
            return match r {
                0xb100..=0xb3ff => {
                    let bancos = self.leer(FUSE4) >> 4 & 7;
                    Some(((fuse3 & 0xf).trailing_zeros().min(3), if bancos & 1 != 0 { 0 } else { 2 }))
                }
                0xb00..=0xbff
                | 0x1000..=0x1fff
                | 0x4000..=0x48ff
                | 0x8700..=0x87ff
                | 0xb000..=0xb0ff
                | 0xc800..=0xcfff
                | 0xd880..=0xd8ff
                | 0xdd00..=0xddff => Some((0, 0)),
                _ => Some(dss()),
            };
        }
        match r {
            0xb00..=0xbff | 0x1000..=0x1fff => {
                let n = (fuse3 >> 16).trailing_zeros().min(15);
                Some((n >> 1, n & 1))
            }
            0x4000..=0x4aff
            | 0x8700..=0x887f
            | 0xb000..=0xb3ff
            | 0xc800..=0xcfff
            | 0xd880..=0xd8ff
            | 0xdd00..=0xddff
            | 0xe900..=0xe97f
            | 0xf000..=0xffff
            | 0x1_3400..=0x1_35ff => Some((0, 0)),
            _ => Some(dss()),
        }
    }

    /// Los selectores que se ponen una vez: en DG2 hay registros cuya copia
    /// (0, 0) no siempre existe.
    pub fn selectores(&self) {
        if self.chip.graficos == 1255 {
            self.escribir(MCR_SEMAFORO, 2 << 24);
            self.escribir(MCR_SELECTOR_SF, 2 << 24);
        }
    }

    // --- Qué hay --------------------------------------------------------------------------

    pub fn version(&self, chip: &Chip, revision_pci: u8) -> Version {
        if chip.graficos >= 1270 {
            let id = self.leer(GMD_ID);
            let numero = (id >> 22) * 100 + (id >> 14 & 0xff);
            if (1200..4000).contains(&numero) {
                return Version { numero, paso: id & 0x3f };
            }
        }
        let numero = if self.medios { chip.graficos.min(1300) } else { chip.graficos };
        Version { numero, paso: u32::from(revision_pci) }
    }

    /// Hay que estar despierto.
    pub fn topologia(&self) -> Topologia {
        if self.chip.graficos < 1100 {
            let f = self.leer(FUSE2);
            let mascara = f >> 25 & 7;
            let rodajas = mascara.count_ones().max(1);
            let hay = !(f >> 20) & if self.chip.es_atom9() { 7 } else { 0xf };
            // Un registro por rodaja, con un octeto de apagadas por subrodaja.
            let (mut unidades, mut subrodajas) = (0u32, 0u32);
            for r in (0..3).filter(|r| mascara >> r & 1 != 0) {
                let apagadas = self.leer(EU_APAGADAS + 4 * r);
                for ss in (0..4).filter(|ss| hay >> ss & 1 != 0) {
                    unidades += 8 - (apagadas >> (8 * ss) & 0xff).count_ones();
                    subrodajas += 1;
                }
            }
            let subrodajas = subrodajas.max(1);
            return Topologia {
                subrodajas,
                primera: hay.trailing_zeros().min(3),
                rodajas,
                unidades: u32::div_ceil(unidades, subrodajas),
                rodajas_computo: 0,
            };
        }
        if self.chip.graficos < 1255 {
            let v = self.leer(DSS_GEOMETRIA);
            // Hasta gen 11 el fusible dice las apagadas, y son 8 como mucho (4 en
            // las pequeñas); en gen 12, las encendidas, y son 6.
            let hay = match self.chip.familia {
                Familia::ElkhartLake | Familia::JasperLake => !v & 0xf,
                _ if self.chip.graficos < 1200 => !v & 0xff,
                _ => v & 0x3f,
            };
            return Topologia {
                subrodajas: hay.count_ones().max(1),
                primera: hay.trailing_zeros().min(7),
                rodajas: 1,
                unidades: 8 - (self.leer(EU_APAGADAS) & 0xff).count_ones(),
                rodajas_computo: 0,
            };
        }
        if self.chip.graficos < 2000 {
            let computo = self.leer(DSS_COMPUTO);
            let todas = computo | self.leer(DSS_GEOMETRIA);
            let rodajas_computo =
                if self.chip.graficos >= 1270 { 1 } else { (0..4).filter(|q| todas >> (q * 8) & 0xff != 0).fold(0, |m, q| m | 1 << q) };
            return Topologia { subrodajas: computo.count_ones().max(1), primera: todas.trailing_zeros().min(31), rodajas_computo, ..Topologia::default() };
        }
        let mut subrodajas = 0u32;
        let mut primera = u32::MAX;
        for (i, (&c, &g)) in DSS_COMPUTO_XE2.iter().zip(&DSS_GEOMETRIA_XE2).enumerate() {
            let c = self.leer(c);
            subrodajas += c.count_ones();
            let juntas = c | self.leer(g);
            if juntas != 0 && primera == u32::MAX {
                primera = i as u32 * 32 + juntas.trailing_zeros();
            }
        }
        Topologia {
            subrodajas: subrodajas.max(1),
            primera: if primera == u32::MAX { 0 } else { primera },
            rodajas_computo: self.leer(FUSE4) >> 16 & 0xf,
            ..Topologia::default()
        }
    }

    /// Los motores que tiene este GT, sin los que el fusible apagó. Hay que
    /// estar despierto.
    pub fn motores(&self, chip: &Chip) -> Vec<Unidad> {
        let mut v = Vec::new();
        if !self.medios {
            v.push(Unidad { clase: Clase::Dibujo, instancia: 0, logica: 0, base: BASE_DIBUJO });
            v.push(Unidad { clase: Clase::Copias, instancia: 0, logica: 0, base: BASE_COPIAS });
            if chip.graficos >= 1255 {
                varios(&mut v, Clase::Computo, &BASES_COMPUTO, self.topologia().rodajas_computo);
            }
        }
        if chip.graficos >= 1100 && (self.medios || chip.graficos < 1270) {
            let f = self.leer(FUSIBLES_VIDEO);
            let f = if chip.graficos < 1255 { !f } else { f };
            varios(&mut v, Clase::Video, &BASES_VIDEO, f & 0xff);
            varios(&mut v, Clase::MejoraVideo, &BASES_MEJORA, f >> 16 & 0xf);
        }
        v
    }

    /// Reinicia el GT entero. Lo que hubiera en vuelo se pierde, y con él el
    /// firmware del GuC. Hay que estar despierto.
    pub fn reiniciar(&self) -> Result<(), Fallo> {
        self.escribir(GDRST, GDRST_ENTERO);
        self.esperar(&format!("el reinicio del {}", self.nombre()), GDRST, GDRST_ENTERO, 0, 50_000).map(|_| ())
    }
}

fn varios(v: &mut Vec<Unidad>, clase: Clase, bases: &[u32], mascara: u32) {
    let hay = bases.iter().enumerate().filter(|(i, _)| mascara >> i & 1 != 0);
    for (logica, (i, &base)) in hay.enumerate() {
        v.push(Unidad { clase, instancia: i as u32, logica: logica as u32, base });
    }
}

/// La memoria de una DG2 o una Battlemage acaba donde empieza la que guarda los
/// datos de compresión: ese trozo no se reparte. `None` si no se sabe.
pub fn fin_lmem(gt: &Gt, chip: &Chip) -> Option<u64> {
    let limite = match chip.familia {
        Familia::Dg2 => u64::from(gt.leer_mcr(0x4910) >> 8) * (64 << 10),
        Familia::Battlemage => {
            // Cada nodo guarda una parte: la base de uno por cuántos hay.
            let base = u64::from(gt.leer_mcr(0x8804) & 0xff) << 32 | u64::from(gt.leer_mcr(0x8800) & !0x3f) << 6;
            let nodos = u64::from((gt.leer(FUSE3_ESPEJO) >> 16).count_ones());
            base.checked_mul(nodos)? & !0x1_ffff
        }
        _ => return None,
    };
    (limite > 0).then_some(limite)
}
