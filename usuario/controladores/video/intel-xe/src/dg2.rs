//! Arc Alchemist (DG2): los PHY Synopsys, cada uno con su PLL (MPLLB) y sus
//! niveles (I-090).

use alloc::format;

use controlador::fallo::Fallo;
use intel_graficas::{Mmio, Plataforma, indice_nivel};
use pantalla::enlace::{Ajuste, Limites};

use crate::pll_hdmi;
use crate::tablas_dg2::{DP, EDP, HDMI, Mpllb};

const PHY: u32 = 0x16_8000;
const PLL_ENCENDIDO: u32 = 1 << 31;
const PLL_FIJO: u32 = 1 << 30;
const PHY_MISC: u32 = 0x6_4c00;
const PHY_CALIBRANDO: u32 = 0xf << 20;
const FORZAR: u32 = 1 << 31;

/// (amplitud, cursor anterior, cursor posterior) por nivel de 8b/10b.
const NIVELES: [[u8; 3]; 10] = [
    [25, 0, 0], [32, 0, 6], [35, 0, 10], [43, 0, 17], [35, 0, 0], [45, 0, 8], [48, 0, 14], [47, 0, 0], [55, 0, 7], [62, 0, 0],
];
const NIVEL_HDMI: [u8; 3] = [62, 0, 0];
/// Los preajustes del emisor de 128b/132b (0 a 15).
const UHBR: [[u8; 3]; 16] = [
    [62, 0, 0], [55, 0, 7], [50, 0, 12], [44, 0, 18], [35, 0, 21], [59, 3, 0], [53, 3, 6], [48, 3, 11], [42, 5, 15], [37, 5, 20],
    [56, 6, 0], [48, 7, 7], [45, 7, 10], [39, 8, 15], [48, 14, 0], [45, 4, 4],
];

pub struct Snps;

/// El PHY de un puerto: A, B y C; D (el séptimo) y el primero de USB-C, que va
/// en el sexto lugar.
fn phy(puerto: u8) -> Option<u32> {
    match puerto {
        0..=2 => Some(u32::from(puerto)),
        7 => Some(3),
        3 => Some(5),
        _ => None,
    }
}

fn habilitacion(phy: u32) -> u32 {
    if phy < 4 { 0x4_6010 + phy * 4 } else { 0x4_6030 }
}

fn programar(m: &Mmio, puerto: u8, valores: &Mpllb) -> Result<(), Fallo> {
    let phy = phy(puerto).ok_or_else(|| intel_graficas::plataforma::sin_reloj(puerto))?;
    let [_, cp, div, div2, fracn1, fracn2, sscen, sscstep] = valores.1;
    let base = PHY + phy * 0x1000;
    // El PHY calibra solo al arrancar; hasta que termina no se le puede pedir nada.
    m.esperar("el PHY no terminó de calibrarse", PHY_MISC + phy * 4, PHY_CALIBRANDO, 0, 25_000)?;
    apagar_pll(m, phy);
    m.escribir(base, cp);
    m.escribir(base + 0x04, div);
    m.escribir(base + 0x1c, div2);
    m.escribir(base + 0x14, sscen);
    m.escribir(base + 0x18, sscstep);
    m.escribir(base + 0x08, fracn1);
    m.escribir(base + 0x0c, fracn2);
    let r = habilitacion(phy);
    m.cambiar(r, 0, PLL_ENCENDIDO);
    // Forzado para que siga andando mientras se preparan los carriles.
    m.escribir(base + 0x04, div | FORZAR);
    m.esperar("el PLL no enganchó", r, PLL_FIJO, PLL_FIJO, 5_000).map(|_| ())
}

fn apagar_pll(m: &Mmio, phy: u32) {
    let r = habilitacion(phy);
    m.cambiar(r, PLL_ENCENDIDO, 0);
    m.cambiar(PHY + phy * 0x1000 + 0x04, FORZAR, 0);
    let _ = m.esperar("el PLL no soltó", r, PLL_FIJO, 0, 5_000);
}

/// Las velocidades de enlace: las de DisplayPort y, además, las propias de eDP.
fn buscar(khz: u32) -> Result<&'static Mpllb, Fallo> {
    DP.iter()
        .chain(EDP)
        .find(|t| t.0 == khz)
        .ok_or_else(|| Fallo::no_soportado(&format!("un enlace a {khz} kHz en los PHY de Arc")))
}

/// Los registros del MPLLB para un reloj que no está en las tablas.
fn calculado(khz: u32) -> Result<Mpllb, Fallo> {
    let p = pll_hdmi::calcular(&pll_hdmi::DG2, khz, 100_000_000, 1)
        .ok_or_else(|| Fallo::no_soportado(&format!("{khz} kHz por HDMI en Arc")))?;
    let fraccionario = u32::from(p.fraccionario);
    Ok((
        khz,
        [
            3 << 27,
            p.cp_int << 25 | 64 << 17 | p.cp_prop << 9 | 124 << 1,
            1 << 29 | p.v2i << 26 | p.vco << 24 | fraccionario << 10 | p.tx_clk_div << 5,
            1 << 15 | 1 << 12 | (p.multiplicador & 0xfff),
            fraccionario << 31 | 1 << 30 | 0xffff,
            p.fracn_rem << 16 | p.fracn_quot,
            1 << 30,
            0,
        ],
    ))
}

fn niveles(m: &Mmio, puerto: u8, n: &[[u8; 3]; 4]) -> Result<(), Fallo> {
    let phy = phy(puerto).ok_or_else(|| intel_graficas::plataforma::sin_reloj(puerto))?;
    for (ln, &[amplitud, antes, despues]) in (0u32..4).zip(n) {
        let v = u32::from(amplitud) << 18 | u32::from(despues) << 10 | u32::from(antes) << 2;
        m.escribir(PHY + phy * 0x1000 + 0x300 + ln * 0x10, v);
    }
    Ok(())
}

impl Plataforma for Snps {
    fn cambia_reloj(&self, puerto: u8) -> bool {
        phy(puerto).is_some()
    }

    fn reloj_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        let valores = match HDMI.iter().find(|t| t.0 == khz) {
            Some(t) => *t,
            None => calculado(khz)?,
        };
        programar(m, puerto, &valores)
    }

    fn niveles_tmds(&mut self, m: &Mmio, puerto: u8, _khz: u32) -> Result<(), Fallo> {
        niveles(m, puerto, &[NIVEL_HDMI; 4])
    }

    fn reloj_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32) -> Result<(), Fallo> {
        programar(m, puerto, buscar(simbolo_khz)?)
    }

    fn niveles_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        let uhbr = simbolo_khz >= 1_000_000;
        let primero = ajustes.first().copied().unwrap_or(Ajuste { voltaje: 0, preenfasis: 0 });
        let mut n = [[0; 3]; 4];
        for (ln, v) in n.iter_mut().enumerate() {
            let a = ajustes.get(ln).copied().unwrap_or(primero);
            let fila = if uhbr { UHBR.get(usize::from(a.voltaje)) } else { NIVELES.get(indice_nivel(a)) };
            *v = fila.copied().ok_or_else(|| Fallo::protocolo("la tabla de niveles no llega a ese ajuste"))?;
        }
        niveles(m, puerto, &n)
    }

    fn velocidades_uhbr(&self, _puerto: u8) -> &'static [u32] {
        &[1_000_000, 1_350_000]
    }

    fn limites_dp(&self, _puerto: u8) -> Limites {
        Limites { carriles: 4, simbolo_khz: 810_000, voltaje: 3, preenfasis: 3, patron3: true, patron4: true }
    }

    fn soltar_reloj(&mut self, m: &Mmio, puerto: u8) {
        if let Some(phy) = phy(puerto) {
            apagar_pll(m, phy);
        }
    }
}
