//! Lo que el GuC necesita saber del chip antes de arrancar: qué motores hay,
//! qué registros reponer cuando reinicie uno, cómo es un contexto sano y su
//! memoria propia. Es un solo búfer con todo; el GuC lo lee por la GGTT.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::contexto;
use crate::gt::{Clase, Gt, Unidad, Version};
use crate::memoria::{Bufer, Gestor, PAGINA, Vista};
use crate::mmio::Mmio;
use crate::remedios::Guardado;

const CLASES: usize = 16;
const INSTANCIAS: usize = 32;

// La cabecera, en octetos.
const REGISTROS: usize = 0;
const POLITICAS: usize = 4100;
const SISTEMA: usize = 4104;
const DORADOS: usize = 4116;
const LARGO_ESTADO: usize = 4180;
const PRIVADA: usize = 4244;
const FALLOS_PAGINA: usize = 4248;
const CAPTURA: usize = 4252;
/// Dos veces por instancia, dos por clase, y las dos del GT.
const CAPTURAS: usize = 4 * CLASES + 2;
const ARREGLOS: usize = 4516;

// Dónde va cada cosa a la que apunta.
const EN_POLITICAS: usize = 0x2000;
const EN_SISTEMA: usize = 0x2400;
const EN_FALLOS: usize = 0x2800;
const EN_CAPTURA: usize = 0x3000;
const EN_ARREGLOS: usize = 0x4000;
const EN_REGISTROS: usize = 0x5000;
const SITIO_REGISTROS: usize = 0x4000;
const EN_DORADOS: usize = EN_REGISTROS + SITIO_REGISTROS;

const COLA_FALLOS: u32 = 64 << 10;
const COLAS_FALLOS: u32 = 3;

const RING_HWS_PGA: u32 = 0x80;
const RING_IMR: u32 = 0xa8;
const RING_MODE: u32 = 0x29c;
pub const RCU_MODE: u32 = 0x1_4800;
pub const CCS_MODE: u32 = 0x1_4804;
const DIST_DBS_POPULATED: u32 = 0xd08;

const TODAS: [Clase; 5] = [Clase::Dibujo, Clase::Video, Clase::MejoraVideo, Clase::Copias, Clase::Computo];

pub struct Ads {
    pub b: Bufer,
    v: Vista,
    /// Desde Xe2: las colas de fallos de página. No se usan, pero las pide.
    fallos: Option<Bufer>,
    privada: usize,
}

fn dorados(chip: &Chip, motores: &[Unidad]) -> Vec<(Clase, usize, u64)> {
    let mut d = EN_DORADOS;
    let hay = TODAS.into_iter().filter(|c| motores.iter().any(|u| u.clase == *c));
    hay.map(|c| {
        let suyo = (c, d, contexto::bytes(chip, c));
        d += suyo.2 as usize;
        suyo
    })
    .collect()
}

impl Ads {
    pub fn nuevo(mmio: &Mmio, gestor: &mut Gestor, chip: &Chip, motores: &[Unidad], privada: u32) -> Result<Ads, Fallo> {
        let fin = dorados(chip, motores).last().map_or(EN_DORADOS, |d| d.1 + d.2 as usize);
        let en_privada = fin.next_multiple_of(PAGINA as usize);
        let b = gestor.crear(mmio, en_privada as u64 + u64::from(privada), true)?;
        // La privada no se toca desde aquí.
        let v = match Vista::nueva(&b.memoria, en_privada as u64) {
            Ok(v) => v,
            Err(f) => {
                gestor.soltar(mmio, b);
                return Err(f);
            }
        };
        let mut ads = Ads { b, v, fallos: None, privada: en_privada };
        if chip.graficos >= 2000 {
            match gestor.crear_contigua(mmio, u64::from(COLA_FALLOS * COLAS_FALLOS)) {
                Ok(f) => ads.fallos = Some(f),
                Err(f) => {
                    ads.soltar(mmio, gestor);
                    return Err(f);
                }
            }
        }
        Ok(ads)
    }

    fn en(&self, d: usize) -> u32 {
        (self.b.ggtt + d as u64) as u32
    }

    /// Lo llena todo. `guardados`: los registros que cambió cada motor.
    pub fn llenar(&self, gt: &Gt, chip: &Chip, v: Version, motores: &[(Unidad, Vec<Guardado>)], con_modo_ccs: bool) -> Result<(), Fallo> {
        self.v.poner_cero();
        let p = |d: usize, x: u32| self.v.escribir32(d, x);

        // Políticas: cada cuánto atiende lo aplazado, que valen, y cuántos
        // trabajos toma de una vez.
        p(EN_POLITICAS + 4 * CLASES, 500_000);
        p(EN_POLITICAS + 4 * CLASES + 4, 1);
        p(EN_POLITICAS + 4 * CLASES + 8, 15);
        p(POLITICAS, self.en(EN_POLITICAS));

        // Qué instancia es cada motor contado solo entre los que hay. Los que
        // faltan llevan un número imposible.
        for d in (0..CLASES * INSTANCIAS).step_by(4) {
            p(EN_SISTEMA + d, 0x2020_2020);
        }
        let mascaras = EN_SISTEMA + CLASES * INSTANCIAS;
        for (u, _) in motores {
            let clase = u.clase.guc() as usize;
            let d = EN_SISTEMA + clase * INSTANCIAS + u.logica as usize;
            let (palabra, corre) = (d & !3, (d & 3) * 8);
            p(palabra, self.v.leer32(palabra) & !(0xff << corre) | u.instancia << corre);
            let m = mascaras + clase * 4;
            p(m, self.v.leer32(m) | 1 << u.instancia);
        }
        if !chip.discreta {
            // Los timbres de cada parte.
            p(mascaras + 4 * CLASES + 2 * 4, (gt.leer(DIST_DBS_POPULATED) >> 16 & 0xff) + 1);
        }
        p(SISTEMA, self.en(EN_SISTEMA));

        // Los registros que repone al reiniciar un motor.
        let mut d = EN_REGISTROS;
        let primero = motores.iter().map(|(u, _)| u.clase).find(|c| matches!(c, Clase::Dibujo | Clase::Computo));
        let mut cuenta_modos = true;
        for (u, suyos) in motores {
            let desde = d;
            let mut poner = |r: u32, mascara: bool, copia: Option<(u32, u32)>| -> Result<(), Fallo> {
                if d + 16 > EN_REGISTROS + SITIO_REGISTROS {
                    return Err(Fallo::protocolo(format!("los registros de los motores no caben en lo que lee el GuC (motor {:?})", u.clase)));
                }
                let elegir = copia.map_or(0, |(grupo, instancia)| 1 << 1 | grupo << 12 | instancia << 20);
                p(d, r);
                p(d + 8, u32::from(mascara) | elegir);
                d += 16;
                Ok(())
            };
            for g in suyos {
                poner(g.r, g.mascara, if g.repetido { gt.copia(g.r) } else { None })?;
            }
            poner(u.base + RING_MODE, false, None)?;
            poner(u.base + RING_HWS_PGA, false, None)?;
            poner(u.base + RING_IMR, false, None)?;
            if Some(u.clase) == primero && cuenta_modos {
                cuenta_modos = false;
                poner(RCU_MODE, true, None)?;
                if con_modo_ccs {
                    poner(CCS_MODE, true, None)?;
                }
            }
            let entrada = REGISTROS + (u.clase.guc() as usize * INSTANCIAS + u.instancia as usize) * 8;
            p(entrada, self.en(desde));
            p(entrada + 4, ((d - desde) / 16) as u32);
        }

        // Los contextos sanos. De lo que mide cada uno no cuenta lo que el GuC
        // pone por su lado: la página de estado y los registros del anillo.
        let solos: Vec<Unidad> = motores.iter().map(|(u, _)| *u).collect();
        for (clase, sitio, largo) in dorados(chip, &solos) {
            p(DORADOS + 4 * clase.guc() as usize, self.en(sitio));
            p(LARGO_ESTADO + 4 * clase.guc() as usize, largo as u32 - PAGINA as u32 - 96 * 4);
        }

        // Nada que copiar cuando algo se cuelga: los registros los lee el módulo.
        for i in 0..CAPTURAS {
            p(CAPTURA + 4 * i, self.en(EN_CAPTURA));
        }

        let mut largo = 0;
        for (clave, datos) in arreglos(v, gt.medios) {
            p(EN_ARREGLOS + largo, clave << 16 | datos.len() as u32);
            for (i, &x) in datos.iter().enumerate() {
                p(EN_ARREGLOS + largo + 4 + 4 * i, x);
            }
            largo += 4 + 4 * datos.len();
        }
        if largo > 0 {
            p(ARREGLOS, self.en(EN_ARREGLOS));
            p(ARREGLOS + 8, largo as u32);
        }

        if let Some(f) = &self.fallos {
            let fisica = f.paginas.first().copied().unwrap_or(0);
            // Sin plazo para contestarlos.
            self.v.escribir64(EN_FALLOS, u64::MAX);
            for i in 0..COLAS_FALLOS {
                let d = EN_FALLOS + 32 + 32 * i as usize;
                self.v.escribir64(d, fisica + u64::from(i * COLA_FALLOS));
                p(d + 8, f.ggtt as u32 + i * COLA_FALLOS);
                p(d + 12, COLA_FALLOS);
            }
            p(FALLOS_PAGINA, self.en(EN_FALLOS));
        }
        p(PRIVADA, self.en(self.privada));
        Ok(())
    }

    /// El estado que guardó un contexto ya usado, sin su primera página: con él
    /// repone el GuC al que se cuelga.
    pub fn dorado(&self, chip: &Chip, motores: &[Unidad], clase: Clase, estado: &[u32]) {
        for (_, sitio, largo) in dorados(chip, motores).into_iter().filter(|d| d.0 == clase) {
            for (i, &x) in estado.iter().enumerate().take((largo - PAGINA) as usize / 4) {
                self.v.escribir32(sitio + PAGINA as usize + 4 * i, x);
            }
        }
    }

    pub fn reponer(&self, mmio: &Mmio, gestor: &mut Gestor) {
        gestor.reponer(mmio, &self.b);
        if let Some(f) = &self.fallos {
            gestor.reponer(mmio, f);
        }
    }

    pub fn soltar(self, mmio: &Mmio, gestor: &mut Gestor) {
        let Ads { b, v, fallos, .. } = self;
        drop(v);
        gestor.soltar(mmio, b);
        if let Some(f) = fallos {
            gestor.soltar(mmio, f);
        }
    }
}

/// Los arreglos que hace el propio GuC: clave y datos.
fn arreglos(v: Version, medios: bool) -> Vec<(u32, &'static [u32])> {
    let n = v.numero;
    let g = !medios;
    let mut a: Vec<(u32, &'static [u32])> = Vec::new();
    let mut si = |toca: bool, clave: u32, datos: &'static [u32]| {
        if toca {
            a.push((clave, datos));
        }
    };
    // 16021333562
    si(g && n <= 1274 || medios && n == 1300, 0x9002, &[]);
    // 18024947630
    si(g && (n == 2001 || n == 2004) || medios && n == 2000, 0x9005, &[]);
    // 16022287689
    si(g && (n == 2001 || n == 2004), 0x9007, &[]);
    // 14022866841
    si(n == 3000 && v.paso < 4, 0x900a, &[]);
    // 13011645652
    si(g && (n == 2004 || matches!(n, 3000 | 3001 | 3003..=3005)), 0x9008, &[0xc40]);
    // 14022293748, 22019794406
    si(g && (matches!(n, 2001 | 2002 | 2004) || (3000..=3005).contains(&n)), 0x9009, &[]);
    // 16026508708
    si(g && (n <= 3001 || (3003..=3005).contains(&n)) || medios && ((1300..=3000).contains(&n) || n == 3002), 0x900b, &[]);
    // 16026007364
    si(medios && n == 3000, 0x900c, &[0, 0xf]);
    a
}
