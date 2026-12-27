//! Los puertos USB-C y Thunderbolt de Ice Lake, Tiger Lake y Alder Lake P: la
//! entrega del PHY según lo enchufado (modo alterno de DisplayPort, túnel de
//! Thunderbolt o puerto fijo), los PLL MG y Dekel, el de Thunderbolt y los
//! niveles eléctricos (I-090).

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use intel_graficas::plataforma::UsbC;
use intel_graficas::{Familia, Mmio, indice_nivel};
use pantalla::enlace::Ajuste;

const SDE_ISR: u32 = 0xc4000;
const DE_HPD_ISR: u32 = 0x4_4470;
const PCODE_SALIR_TCCOLD: u32 = 0x12;
const PCODE_TCCOLD: u32 = 0x26;
const TCSS_ESTADO: u32 = 0x16_1500;
const DPCLKA: u32 = 0x16_4280;
const DDI_CLK_SEL: u32 = 0x4_6100;
const DDI_BUF_CTL: u32 = 0x6_4000;
const BUF_TOMADO: u32 = 1 << 6;
const POZOS_AUX: u32 = 0x4_5444;
const PLL_TBT: u32 = 0x4_6020;
const PLL_ENCENDIDO: u32 = 1 << 31;
const PLL_FIJO: u32 = 1 << 30;
const PLL_ENERGIA: u32 = 1 << 27;
const PLL_CON_ENERGIA: u32 = 1 << 26;
/// El PHY del primer puerto; cada uno ocupa 4 KiB.
const PHY: u32 = 0x16_8000;
const HIP: u32 = 0x10_10a0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Modo {
    #[default]
    Nada,
    /// Túnel por Thunderbolt: el PHY es del controlador Thunderbolt.
    Tbt,
    /// Modo alterno de DisplayPort sobre USB-C.
    Alterno,
    /// Un HDMI o DisplayPort soldado a un puerto de estos.
    Fijo,
}

#[derive(Clone, Copy, Default)]
struct Puerto {
    modo: Modo,
    /// Asignación de pines de USB-C (1 a 6: A a F), 0 sin ella.
    pines: u8,
    carriles: u8,
    tomado: bool,
}

/// Los valores del PLL de un puerto, antes de repartirlos en sus registros.
struct Pll {
    a_divratio: u32,
    tlinedrv: u32,
    entrada: u32,
    hsdiv: u32,
    dsdiv: u32,
    m1: u32,
    m2_entero: u32,
    m2_fraccion: u32,
    exacto: bool,
    cuenta_tdc: u32,
    adelanto: u32,
    proporcional: u32,
    integral: u32,
    iref_ndiv: u32,
    iref_ajuste: u32,
    iref_pulso: u32,
}

/// Los divisores de un PLL de puerto USB-C para `khz` (reloj TMDS o de enlace).
fn divisores(khz: u32, dp: bool, referencia: u32, dekel: bool) -> Result<Pll, Fallo> {
    let (minimo, maximo) = if dp { (8_100_000u64, 8_100_000u64) } else { (7_992_000, 10_000_000) };
    let sin_pll = || Fallo::no_soportado(&format!("{khz} kHz: el PLL del puerto USB-C no llega"));
    let (div1, div2, dco) = [7u32, 5, 3, 2]
        .iter()
        .flat_map(|&d1| (1..=10u32).rev().map(move |d2| (d1, d2, u64::from(d1 * d2) * u64::from(khz) * 5)))
        .find(|&(_, _, dco)| dco >= minimo && dco <= maximo)
        .ok_or_else(sin_pll)?;
    let dco = dco as u32;
    let (a_divratio, tlinedrv) = match div2 {
        1 => (5, 0),
        _ => (if dp { 10 } else { 5 }, if dekel { 1 } else { 2 }),
    };
    let hsdiv = match div1 {
        2 => 0,
        3 => 1,
        5 => 2,
        _ => 3,
    };
    let mut m1 = 2u32;
    let mut m2_entero = dco / (referencia * m1);
    if m2_entero > 255 && !dekel {
        m1 = 4;
        m2_entero = dco / (referencia * m1);
    }
    if m2_entero > 255 {
        return Err(sin_pll());
    }
    let resto = dco % (referencia * m1);
    let m2_fraccion = ((u64::from(resto) << 22) / u64::from(referencia * m1)) as u32;
    let (iref_ndiv, iref_ajuste, iref_pulso) = match referencia {
        19_200 => (1, 28, 1),
        24_000 => (1, 25, 2),
        _ => (2, 28, 1),
    };
    let (proporcional, integral) = if dco >= 9_000_000 { (5, 10) } else { (4, 8) };
    Ok(Pll {
        a_divratio,
        tlinedrv,
        entrada: u32::from(!dp),
        hsdiv,
        dsdiv: div2,
        m1,
        m2_entero,
        m2_fraccion,
        exacto: resto == 0,
        cuenta_tdc: (2 * 1000 * 100_000 * 10 / (132 * referencia) + 5) / 10,
        adelanto: if resto > 0 { m1 * 100_000_000 / (dco * 3 / 10) } else { 0 },
        proporcional,
        integral,
        iref_ndiv,
        iref_ajuste,
        iref_pulso,
    })
}

/// Niveles del PHY MG: énfasis 11:6, 5:0 y 17:12.
const MG_RBR: [[u8; 3]; 10] = [
    [24, 0, 0], [29, 0, 5], [36, 0, 12], [43, 0, 20], [33, 0, 0], [43, 0, 8], [48, 0, 15], [49, 0, 3], [52, 0, 11], [63, 0, 0],
];
const MG_HBR2: [[u8; 3]; 10] = [
    [24, 0, 0], [29, 0, 5], [36, 0, 12], [43, 0, 20], [38, 0, 0], [44, 0, 7], [51, 0, 12], [46, 0, 0], [54, 0, 9], [63, 0, 0],
];
const MG_HDMI: [u8; 3] = [54, 0, 9];
/// Niveles del PHY Dekel: tensión, pre-énfasis y des-énfasis.
const TGL_HBR: [[u8; 3]; 10] = [
    [7, 0, 0], [5, 0, 5], [2, 0, 11], [0, 0, 24], [5, 0, 0], [2, 0, 8], [0, 0, 20], [2, 0, 0], [0, 0, 11], [0, 0, 0],
];
const TGL_HBR2: [[u8; 3]; 10] = [
    [7, 0, 0], [5, 0, 5], [2, 0, 11], [0, 0, 25], [5, 0, 0], [2, 0, 8], [0, 0, 20], [2, 0, 0], [0, 0, 11], [0, 0, 0],
];
const ADLP_HBR: [[u8; 3]; 10] = [
    [7, 0, 1], [5, 0, 6], [2, 0, 11], [0, 0, 23], [5, 0, 0], [2, 0, 8], [0, 0, 20], [2, 0, 0], [0, 0, 11], [0, 0, 0],
];
const ADLP_HBR2: [[u8; 3]; 10] = [
    [7, 0, 0], [5, 0, 4], [2, 0, 10], [0, 0, 24], [5, 0, 0], [2, 0, 6], [0, 0, 20], [2, 0, 0], [0, 0, 9], [0, 0, 0],
];
const DEKEL_HDMI: [u8; 3] = [0, 0, 10];

pub struct TipoC {
    familia: Familia,
    puertos: [Puerto; 6],
}

impl TipoC {
    pub fn nuevo(familia: Familia) -> TipoC {
        TipoC { familia, puertos: [Puerto::default(); 6] }
    }

    /// El número del puerto USB-C (0 el primero) de un DDI, si lo es.
    pub fn indice(&self, puerto: u8) -> Option<u32> {
        use Familia::*;
        let (primero, cuantos) = match self.familia {
            IceLake => (2, 4),
            TigerLake => (3, 6),
            AlderLakeP | AlderLakeN | RaptorLakeP => (3, 4),
            _ => return None,
        };
        (puerto >= primero && puerto < primero + cuantos).then(|| u32::from(puerto - primero))
    }

    /// Ice Lake lleva el PHY MG; desde Tiger Lake, el Dekel.
    fn dekel(&self) -> bool {
        self.familia != Familia::IceLake
    }

    fn adlp(&self) -> bool {
        matches!(self.familia, Familia::AlderLakeP | Familia::AlderLakeN | Familia::RaptorLakeP)
    }

    pub fn carriles(&self, tc: u32) -> u8 {
        self.puertos.get(tc as usize).map_or(4, |p| if p.carriles == 0 { 4 } else { p.carriles })
    }

    /// El FIA que atiende al puerto y su lugar dentro.
    fn fia(&self, m: &Mmio, tc: u32) -> (u32, u32) {
        const BASES: [u32; 3] = [0x16_3000, 0x16_e000, 0x16_f000];
        let modular = self.adlp() || (self.dekel() && m.leer(BASES[0] + 0x8a0) & 1 << 4 != 0);
        if modular { (BASES[(tc / 2).min(2) as usize], tc % 2) } else { (BASES[0], tc) }
    }

    fn vivo(&self, m: &Mmio, tc: u32) -> Modo {
        let (alterno, tbt) = if self.adlp() {
            let v = m.leer(DE_HPD_ISR);
            (v & 1 << (16 + tc) != 0, v & 1 << tc != 0)
        } else {
            let (fia, i) = self.fia(m, tc);
            let v = m.leer(fia + 0x8a0);
            // Todo unos: el PHY está en TC-cold y no hay nada.
            if v == u32::MAX {
                return Modo::Nada;
            }
            (v & 1 << (i * 8 + 5) != 0, v & 1 << (i * 8 + 6) != 0)
        };
        if alterno {
            Modo::Alterno
        } else if tbt {
            Modo::Tbt
        } else if m.leer(SDE_ISR) & 1 << (24 + tc) != 0 {
            Modo::Fijo
        } else {
            Modo::Nada
        }
    }

    /// Saca al PHY del reposo profundo y pide que no vuelva a él.
    fn despertar_bloque(&self, m: &Mmio, block: bool) -> Result<(), Fallo> {
        if !self.dekel() {
            if block {
                // Un firmware viejo no conoce la orden: se sigue igual.
                let _ = m.pcode_escribir(PCODE_SALIR_TCCOLD, 0);
                espera::pausa_us(1000);
            }
            return Ok(());
        }
        let respuesta = m.pcode_leer(PCODE_TCCOLD, u32::from(!block))?;
        if block && respuesta & 1 != 0 {
            return Err(Fallo::protocolo("el PCU no sacó al PHY USB-C de su reposo"));
        }
        Ok(())
    }

    /// Pide la propiedad del PHY (o la devuelve) y dice si está listo.
    fn propiedad(&self, m: &Mmio, puerto: u8, tc: u32, tomar: bool) -> Result<(), Fallo> {
        if self.adlp() {
            let r = DDI_BUF_CTL + u32::from(puerto) * 0x100;
            m.cambiar(r, BUF_TOMADO, if tomar { BUF_TOMADO } else { 0 });
            if tomar {
                m.esperar("el PHY USB-C no quedó listo", TCSS_ESTADO + tc * 4, 1 << 2, 1 << 2, 500_000)?;
            }
            return Ok(());
        }
        let (fia, i) = self.fia(m, tc);
        if tomar {
            m.esperar("el PHY USB-C no quedó listo", fia + 0x890, 1 << i, 1 << i, 500_000)?;
        }
        m.cambiar(fia + 0x894, 1 << i, if tomar { 1 << i } else { 0 });
        Ok(())
    }

    fn pines(&self, m: &Mmio, tc: u32) -> u8 {
        let (fia, i) = self.fia(m, tc);
        (m.leer(fia + 0x880) >> (i * 4) & 0xf) as u8
    }

    /// Los carriles que dejó el acuerdo de USB-C (2 si comparte con datos USB).
    fn carriles_dados(&self, m: &Mmio, tc: u32) -> u8 {
        let (fia, i) = self.fia(m, tc);
        match m.leer(fia + 0x8a0) >> (i * 8) & 0xf {
            0xf => 4,
            0x3 | 0xc => 2,
            _ => 1,
        }
    }

    fn pozo_aux_tbt(&self, m: &Mmio, tc: u32) {
        let n = if self.dekel() { 9 } else { 8 } + tc;
        m.cambiar(POZOS_AUX, 0, 2 << (n * 2));
        // Con el túnel caído no llega a encender; el canal AUX lo dirá.
        let _ = m.esperar("el pozo AUX de Thunderbolt no encendió", POZOS_AUX, 1 << (n * 2), 1 << (n * 2), 2_000);
    }

    /// Mira qué hay en el puerto y toma o suelta su PHY. Con la pantalla
    /// encendida no se suelta.
    pub fn mirar(&mut self, m: &Mmio, puerto: u8, tc: u32, en_uso: bool) -> Result<UsbC, Fallo> {
        let vivo = self.vivo(m, tc);
        let antes = self.puertos.get(tc as usize).copied().unwrap_or_default();
        if vivo != antes.modo && antes.tomado && (!en_uso || vivo != Modo::Nada) {
            self.propiedad(m, puerto, tc, false)?;
            self.despertar_bloque(m, false)?;
        } else if vivo == antes.modo {
            return Ok(UsbC { hay: vivo != Modo::Nada, tbt: vivo == Modo::Tbt });
        }
        let mut nuevo = Puerto { modo: vivo, carriles: 4, ..Puerto::default() };
        match vivo {
            Modo::Nada => {
                nuevo.tomado = antes.tomado && en_uso;
            }
            Modo::Tbt => self.pozo_aux_tbt(m, tc),
            Modo::Alterno | Modo::Fijo => {
                intel_graficas::pozos::puerto_usb_c(m, puerto)?;
                self.despertar_bloque(m, true)?;
                if let Err(f) = self.propiedad(m, puerto, tc, true) {
                    let _ = self.despertar_bloque(m, false);
                    return Err(f);
                }
                nuevo.tomado = true;
                if vivo == Modo::Alterno {
                    nuevo.pines = self.pines(m, tc);
                    nuevo.carriles = self.carriles_dados(m, tc);
                }
                if self.dekel() {
                    // El microcontrolador del PHY tiene que estar sano.
                    if !espera::hasta(1_000, || self.leer_dekel(m, tc, 0x236c) & 1 << 15 != 0) {
                        return Err(Fallo::protocolo("el microcontrolador del PHY USB-C no responde"));
                    }
                }
            }
        }
        if let Some(p) = self.puertos.get_mut(tc as usize) {
            *p = nuevo;
        }
        Ok(UsbC { hay: vivo != Modo::Nada, tbt: vivo == Modo::Tbt })
    }

    /// Los registros del Dekel pasan de 4 KiB: el índice elige el banco.
    fn dekel_en(m: &Mmio, tc: u32, r: u32) -> u32 {
        m.escribir(HIP + if tc < 4 { 0 } else { 4 }, (r >> 12 & 0xf) << (8 * (tc % 4)));
        PHY + tc * 0x1000 + (r & 0xfff)
    }

    fn leer_dekel(&self, m: &Mmio, tc: u32, r: u32) -> u32 {
        m.leer(Self::dekel_en(m, tc, r))
    }

    fn cambiar_dekel(m: &Mmio, tc: u32, r: u32, quitar: u32, poner: u32) {
        m.cambiar(Self::dekel_en(m, tc, r), quitar, poner);
    }

    fn referencia(m: &Mmio) -> Result<u32, Fallo> {
        match m.leer(0x5_1004) >> 29 {
            0 => Ok(24_000),
            1 => Ok(19_200),
            2 => Ok(38_400),
            n => Err(Fallo::protocolo(format!("el cristal de referencia dice {n}, que no existe"))),
        }
    }

    fn habilitacion(&self, tc: u32) -> u32 {
        if self.adlp() { 0x4_6038 + tc * 8 } else { 0x4_6030 + tc * 4 }
    }

    fn encender_pll(m: &Mmio, r: u32, programar: impl FnOnce()) -> Result<(), Fallo> {
        m.cambiar(r, 0, PLL_ENERGIA);
        m.esperar("el PLL no tomó energía", r, PLL_CON_ENERGIA, PLL_CON_ENERGIA, 1000)?;
        programar();
        m.cambiar(r, 0, PLL_ENCENDIDO);
        m.esperar("el PLL no enganchó", r, PLL_FIJO, PLL_FIJO, 1000)?;
        Ok(())
    }

    fn apagar_pll(&self, m: &Mmio, tc: u32) {
        let r = self.habilitacion(tc);
        if m.leer(r) & PLL_ENCENDIDO == 0 {
            return;
        }
        m.cambiar(r, PLL_ENCENDIDO, 0);
        let _ = m.esperar("el PLL no soltó", r, PLL_FIJO, 0, 1000);
        m.cambiar(r, PLL_ENERGIA, 0);
        let _ = m.esperar("el PLL no quedó sin energía", r, PLL_CON_ENERGIA, 0, 1000);
    }

    fn escribir_mg(m: &Mmio, tc: u32, p: &Pll, referencia: u32) {
        let base = PHY + tc * 0x1000;
        m.cambiar(base + 0x92c, 7 << 8, 1 << 8);
        m.cambiar(base + 0x8d8, 0xff << 8, p.a_divratio << 8);
        m.cambiar(base + 0x8d4, 1 << 16 | 3 << 14 | 3 << 12 | 0xf << 8, p.entrada << 16 | p.tlinedrv << 14 | p.hsdiv << 12 | p.dsdiv << 8);
        m.escribir(base + 0xa00, u32::from(!p.exacto) << 30 | p.m2_fraccion << 8 | p.m2_entero);
        m.escribir(base + 0xa04, p.iref_ndiv << 16 | 1 << 12 | 1 << 4 | p.m1);
        m.escribir(base + 0xa08, p.cuenta_tdc << 24 | 1 << 20 | 1 << 16 | p.integral << 8 | p.proporcional);
        let adelanto = if p.exacto { 0 } else { 1 << 8 };
        m.escribir(base + 0xa0c, 1 << 18 | 1 << 16 | 10 << 11 | 1 << 10 | adelanto | p.adelanto);
        m.escribir(base + 0xa10, 2 << 26 | 4 << 10 | 1 << 9);
        let polarizacion = 3 << 30 | 0x3f << 24 | 10 << 16 | 1 << 15 | 12 << 8 | 4 << 5 | p.iref_ajuste;
        let tdc = 1 << 27 | p.iref_pulso << 17 | 1 << 16 | 1 << 2 | 3;
        // Con referencia de 38,4 MHz solo se toca el arranque en frío.
        if referencia == 38_400 {
            m.cambiar(base + 0xa18, 1 << 16, 1 << 16);
        } else {
            m.escribir(base + 0xa14, polarizacion);
            m.escribir(base + 0xa18, tdc);
        }
        m.asentar(base + 0xa18);
    }

    fn escribir_dekel(m: &Mmio, tc: u32, p: &Pll) {
        Self::cambiar_dekel(m, tc, 0x212c, 7 << 8, 1 << 8);
        Self::cambiar_dekel(m, tc, 0x20d8, 0xff << 8, p.a_divratio << 8);
        Self::cambiar_dekel(m, tc, 0x20d4, 1 << 16 | 3 << 14 | 3 << 12 | 0xf << 8, p.entrada << 16 | p.tlinedrv << 14 | p.hsdiv << 12 | p.dsdiv << 8);
        let div0 = p.integral << 16 | p.proporcional << 12 | p.m1 << 8 | p.m2_entero;
        Self::cambiar_dekel(m, tc, 0x2200, 0x1f << 16 | 0xf << 12 | 0xf << 8 | 0xff, div0);
        Self::cambiar_dekel(m, tc, 0x2204, 0x1f << 16 | 0xff, p.iref_ajuste << 16 | p.cuenta_tdc);
        Self::cambiar_dekel(m, tc, 0x2210, 7 << 29 | 0xff << 16 | 7 << 11 | 1 << 9, p.iref_ndiv << 29 | 4 << 11);
        let fraccion = u32::from(p.m2_fraccion != 0) << 30 | p.m2_fraccion << 8;
        Self::cambiar_dekel(m, tc, 0x2214, 1 << 30 | 0x3f_ffff << 8, fraccion);
        Self::cambiar_dekel(m, tc, 0x2218, 0xff << 8 | 0xff, p.adelanto);
    }

    /// El PLL de Thunderbolt, compartido: se enciende y no se vuelve a apagar.
    fn pll_tbt(&self, m: &Mmio) -> Result<(), Fallo> {
        if m.leer(PLL_TBT) & (PLL_ENCENDIDO | PLL_FIJO) == PLL_ENCENDIDO | PLL_FIJO {
            return Ok(());
        }
        let referencia = Self::referencia(m)?;
        let (entero, mut fraccion) = match (self.dekel(), referencia) {
            (true, 24_000) => (0x43u32, 0x4000u32),
            (true, _) => (0x54, 0x3000),
            (false, 24_000) => (0x151, 0x4000),
            (false, _) => (0x1a5, 0x7000),
        };
        if self.dekel() && referencia == 38_400 {
            fraccion = fraccion.div_ceil(2);
        }
        let (cfgcr0, cfgcr1, valor1) = if self.dekel() { (0x16_429c, 0x16_42a0, 0) } else { (0x16_4100, 0x16_4104, 1 << 6 | 4 << 2 | 3) };
        Self::encender_pll(m, PLL_TBT, || {
            m.escribir(cfgcr0, fraccion << 10 | entero);
            m.escribir(cfgcr1, valor1);
            m.asentar(cfgcr1);
        })
    }

    fn corte_reloj(tc: u32) -> u32 {
        1 << if tc < 3 { tc + 12 } else { tc - 3 + 21 }
    }

    pub fn poner_reloj(&mut self, m: &Mmio, puerto: u8, tc: u32, khz: u32, dp: bool) -> Result<(), Fallo> {
        let estado = self.puertos.get(tc as usize).copied().unwrap_or_default();
        let selector = if estado.modo == Modo::Tbt {
            let s = match khz {
                162_000 => 0xc,
                270_000 => 0xd,
                540_000 => 0xe,
                810_000 => 0xf,
                _ => return Err(Fallo::no_soportado(&format!("un enlace de Thunderbolt a {khz} kHz"))),
            };
            self.pll_tbt(m)?;
            s
        } else {
            if !estado.tomado {
                return Err(Fallo::no_soportado("el puerto USB-C sin nada enchufado"));
            }
            let referencia = Self::referencia(m)?;
            let pll = divisores(khz, dp, referencia, self.dekel())?;
            self.apagar_pll(m, tc);
            let dekel = self.dekel();
            Self::encender_pll(m, self.habilitacion(tc), || {
                if dekel {
                    Self::escribir_dekel(m, tc, &pll);
                } else {
                    Self::escribir_mg(m, tc, &pll, referencia);
                }
            })?;
            8
        };
        m.escribir(DDI_CLK_SEL + u32::from(puerto) * 4, selector << 28);
        m.cambiar(DPCLKA, Self::corte_reloj(tc), 0);
        m.asentar(DPCLKA);
        Ok(())
    }

    pub fn soltar_reloj(&mut self, m: &Mmio, puerto: u8, tc: u32) {
        m.cambiar(DPCLKA, 0, Self::corte_reloj(tc));
        m.escribir(DDI_CLK_SEL + u32::from(puerto) * 4, 0);
        self.apagar_pll(m, tc);
    }

    /// Los carriles que se usan: el reparto del FIA y el modo del PHY según los
    /// pines.
    pub fn alimentar_carriles(&mut self, m: &Mmio, tc: u32, carriles: u8, girados: bool) {
        let estado = self.puertos.get(tc as usize).copied().unwrap_or_default();
        if estado.modo == Modo::Tbt {
            return;
        }
        let (fia, i) = self.fia(m, tc);
        let usados: u32 = match (carriles, girados) {
            (1, false) => 1,
            (1, true) => 8,
            (2, false) => 3,
            (2, true) => 0xc,
            _ => 0xf,
        };
        m.cambiar(fia + 0x8c0, 0xf << (i * 4), usados << (i * 4));
        const X1: u32 = 1 << 6;
        const X2: u32 = 1 << 7;
        let (ln0, ln1) = match (estado.pines, carriles) {
            (0, 1) => (0, X1),
            (0, _) => (X2, X2),
            (1, 4) | (2, 2) => (X2, X2),
            (1 | 2, _) => (0, 0),
            (_, 1) => (X1, X1),
            _ => (X2, X2),
        };
        for (ln, v) in [(0u32, ln0), (1, ln1)] {
            if self.dekel() {
                Self::cambiar_dekel(m, tc, 0xa0 + ln * 0x1000, X1 | X2, v);
            } else {
                m.cambiar(PHY + tc * 0x1000 + 0x3a0 + ln * 0x400, X1 | X2, v);
            }
        }
    }

    /// Los niveles de la señal: un ajuste por carril, o `None` para HDMI.
    pub fn niveles(&self, m: &Mmio, tc: u32, khz: u32, ajustes: Option<&[Ajuste]>) -> Result<(), Fallo> {
        // Por Thunderbolt el PHY no es de la pantalla.
        if self.puertos.get(tc as usize).is_some_and(|p| p.modo == Modo::Tbt) {
            return Ok(());
        }
        let alta = khz > 270_000;
        let tabla: &[[u8; 3]; 10] = match (self.dekel(), self.adlp(), alta) {
            (false, _, false) => &MG_RBR,
            (false, _, true) => &MG_HBR2,
            (true, false, false) => &TGL_HBR,
            (true, false, true) => &TGL_HBR2,
            (true, true, false) => &ADLP_HBR,
            (true, true, true) => &ADLP_HBR2,
        };
        let mut n = [[0u8; 3]; 4];
        for (ln, v) in n.iter_mut().enumerate() {
            *v = match ajustes {
                None if self.dekel() => DEKEL_HDMI,
                None => MG_HDMI,
                Some(a) => {
                    let primero = a.first().copied().unwrap_or(Ajuste { voltaje: 0, preenfasis: 0 });
                    let a = a.get(ln).copied().unwrap_or(primero);
                    tabla.get(indice_nivel(a)).copied().ok_or_else(|| Fallo::protocolo("la tabla de niveles no llega a ese ajuste"))?
                }
            };
        }
        if self.dekel() {
            self.niveles_dekel(m, tc, ajustes.is_none(), &n);
        } else {
            Self::niveles_mg(m, tc, khz, &n);
        }
        Ok(())
    }

    fn niveles_mg(m: &Mmio, tc: u32, khz: u32, niveles: &[[u8; 3]; 4]) {
        for (ln, par) in (0u32..2).zip(niveles.chunks_exact(2)) {
            let base = PHY + tc * 0x1000 + ln * 0x400;
            // (parámetros, énfasis 17:12, énfasis 11:0, DCC, carga) de TX1 y TX2.
            const TX: [[u32; 5]; 2] = [[0x12c, 0x148, 0x144, 0x110, 0x14c], [0x0ac, 0x0c8, 0x0c4, 0x090, 0x0cc]];
            for (tx, &[parametros, alto, bajo, dcc, carga]) in TX.iter().enumerate() {
                let [e11, e5, e17] = par.get(tx).copied().unwrap_or_default().map(u32::from);
                m.cambiar(base + parametros, 1 << 5, 0);
                m.cambiar(base + alto, 0x3f, e17);
                m.cambiar(base + bajo, 0x3f << 24 | 0x3f << 16, e11 << 24 | e5 << 16 | 1 << 22);
                m.cambiar(base + dcc, 3 << 25 | 1 << 24, if khz > 500_000 { 1 << 25 | 1 << 24 } else { 0 });
                m.cambiar(base + carga, 0, 1 << 1);
            }
            m.cambiar(base + 0x39c, 1 << 11, u32::from(khz < 300_000) << 11);
        }
    }

    fn niveles_dekel(&self, m: &Mmio, tc: u32, hdmi: bool, niveles: &[[u8; 3]; 4]) {
        const CAMPOS: u32 = 0x1f << 13 | 0x1f << 8 | 7;
        for (ln, par) in (0u32..2).zip(niveles.chunks_exact(2)) {
            let lado = ln * 0x1000;
            m.escribir(Self::dekel_en(m, tc, 0xd00 + lado), 0);
            for (tx, r) in [0x2c0u32, 0x2c4].into_iter().enumerate() {
                let [tension, pre, des] = par.get(tx).copied().unwrap_or_default().map(u32::from);
                Self::cambiar_dekel(m, tc, r + lado, CAMPOS, pre << 13 | des << 8 | tension);
            }
            Self::cambiar_dekel(m, tc, 0x2c8 + lado, 1 << 2, 0);
            if self.adlp() {
                let (tx1, tx2) = match (hdmi, ln) {
                    (false, _) => (0, 0),
                    (true, 0) => (0, 2),
                    (true, _) => (3, 3),
                };
                Self::cambiar_dekel(m, tc, 0x2c8 + lado, 0xf << 3, tx1 << 3 | tx2 << 5);
            }
        }
    }
}
