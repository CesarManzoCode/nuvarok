//! Las tablas del SMC de Southern Islands (`SISLANDS_SMC_STATETABLE`, la de la
//! PLL del motor, la de tiempos y la de registros de la memoria). La forma de
//! cada una es la de `sislands_smc.h`; las cuentas, las de `si_dpm.c`. Datos en
//! `I-130`.
//!
//! El estado del controlador se arma dos veces: con la memoria en el reloj del
//! nivel más bajo y en el del más alto, y todos sus niveles con ese mismo
//! reloj, para que la memoria no cambie mientras se trabaja.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use super::estados::{Estados, Nivel};
use crate::energia::gddr::{self, Registros, TablaMc};
use crate::energia::pplib::{CAP_DC, CAP_PASOS_DE_VDDC, CAP_REGULADOR_CALIENTE, Extendida, Par};
use crate::energia::smc::Tabla;
use crate::energia::voltajes::{Arranque, Patron};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

const MC_SEQ_MISC0: u32 = 0x0a80;
const MC_ARB_RAMCFG: u32 = 0x09d8;
const MC_ARB_DRAM_TIMING: u32 = 0x09dd;
const MC_ARB_DRAM_TIMING2: u32 = 0x09de;
const MC_ARB_BURST_TIME: u32 = 0x0a02;

const CAP_CAC_NUEVO: u32 = 0x4_0000;
const CAP_GPIO5_INVERTIDO: u32 = 0x8_0000;

/// Cuántos voltajes por patas admite la tabla.
const PASOS_DE_VOLTAJE: usize = 32;
/// Las columnas de la tabla de máscaras.
const MASCARA_VDDC: usize = 0;
const MASCARA_MVDD: usize = 1;
const MASCARA_VDDCI: usize = 2;
/// Por debajo de este reloj de memoria, la tensión MVDD baja.
const MVDD_A_PARTIR_DE: u32 = 30_000;
/// Hasta aquí la memoria va en modo estrobo y sin detección de errores.
const UMBRAL_DE_MEMORIA: u32 = 40_000;
/// Cuánto pueden separarse VDDC y VDDCI, en milivoltios.
const DIFERENCIA_DE_VOLTAJES: u16 = 200;
/// El motor no baja de un cuarto de la memoria, ni la memoria más de esto del motor.
const MEMORIA_POR_MOTOR: u32 = 4;
const MOTOR_SOBRE_MEMORIA: u32 = 15_000;

const NIVEL: usize = 148;
const EN_INICIAL: usize = 184;
const EN_ACPI: usize = EN_INICIAL + 4 + NIVEL;
const EN_ULV: usize = EN_ACPI + 4 + NIVEL;
/// El estado que pone el controlador.
pub const EN_DEL_CONTROLADOR: usize = EN_ULV + 4 + NIVEL;
pub const LARGO_ESTADOS: usize = EN_DEL_CONTROLADOR + 4 + 16 * NIVEL;
const LARGO_MC: usize = 68 + 20 * 64;
const ENTRADA_DE_TIEMPOS: usize = 12;

/// Las posiciones de la tabla de tiempos y de la de registros: arranque, ACPI
/// y muy poco consumo; luego los niveles con la memoria baja y con la alta.
const PRIMER_JUEGO: usize = 3;

/// Un riel de voltaje.
pub enum Tension {
    /// Lo que puso el arranque.
    Fija,
    Patas { patrones: Vec<Patron>, mascara: u32 },
    /// SVI2: los voltajes de la tabla PowerPlay, en orden.
    Svi2(Vec<u16>),
}

impl Tension {
    /// El voltaje que se pone para pedir `mv`, su posición y los bits de sus patas.
    fn poner(&self, mv: u16, techo: u16) -> Result<(u16, u8), Fallo> {
        let (valor, en) = match self {
            Tension::Fija => (mv, 0),
            Tension::Patas { patrones, .. } => patrones
                .iter()
                .enumerate()
                .find(|(_, p)| p.mv >= mv)
                .map(|(n, p)| (p.mv, n))
                .ok_or_else(|| Fallo::protocolo(format!("el regulador no llega a {mv} mV")))?,
            Tension::Svi2(valores) => valores
                .iter()
                .enumerate()
                .find(|&(_, &v)| v >= mv)
                .map_or((mv, valores.len().saturating_sub(1)), |(n, &v)| (v, n)),
        };
        if valor > techo {
            return Err(Fallo::protocolo(format!("{valor} mV pasa del máximo de la tabla PowerPlay ({techo})")));
        }
        Ok((valor, u8::try_from(en).unwrap_or(0)))
    }
}

pub struct Placa {
    pub tablas: Extendida,
    pub estados: Estados,
    pub vddc: Tension,
    pub vddci: Tension,
    pub mvdd: Tension,
    pub arranque: Arranque,
    pub gddr5: bool,
    pub registros: Registros,
    /// Los registros de la PLL del motor como los dejó el arranque: las cuatro
    /// de control y las dos del espectro ensanchado.
    pub spll: [u32; 6],
    /// La generación del enlace como está (0 la primera).
    pub enlace: u8,
    /// Los muestreos (`BSP`) corto y largo: sus cuentas y como van al registro.
    pub cuentas: (u32, u32),
    pub muestreo: (u32, u32),
    /// Las placas cuyo regulador no se vigila.
    pub sin_regulador_caliente: bool,
}

impl Placa {
    fn techo(&self) -> (u16, u16, u16) {
        let de = |p: &[Par]| p.iter().map(|p| p.mv).max().unwrap_or(0);
        let vddc = self.estados.trabajo.iter().map(|n| n.vddc).max().unwrap_or(0);
        let vddci = self.estados.trabajo.iter().map(|n| n.vddci).max().unwrap_or(0);
        (
            vddc.max(de(&self.tablas.motor)).max(de(&self.tablas.memoria)).max(self.arranque.vddc),
            vddci.max(de(&self.tablas.vddci)).max(self.arranque.vddci),
            de(&self.tablas.mvdd).max(self.arranque.mvdd),
        )
    }

    /// Lo que la tabla de dependencia pide como mínimo para un reloj.
    fn pide(tabla: &[Par], khz10: u32) -> u16 {
        tabla.iter().find(|p| p.khz10 >= khz10).or_else(|| tabla.last()).map_or(0, |p| p.mv)
    }

    /// El nivel `n` del estado de trabajo con la memoria al reloj `memoria`,
    /// recortado a lo que la placa admite y con sus voltajes.
    fn nivel(&self, n: &Nivel, memoria: u32, vddci_del_reloj: u16) -> Nivel {
        let t = &self.tablas;
        let maximo = |p: &[Par], khz10: u32| p.iter().map(|p| p.khz10).max().map_or(khz10, |m| khz10.min(m));
        let mut motor = maximo(&t.motor, n.motor);
        let mut memoria = maximo(&t.vddci, maximo(&t.memoria, memoria));
        let tope_motor = self.estados.trabajo.iter().map(|n| n.motor).max().unwrap_or(motor);
        let tope_memoria = self.estados.trabajo.iter().map(|n| n.memoria).max().unwrap_or(memoria);
        if memoria > motor.saturating_mul(MEMORIA_POR_MOTOR) {
            motor = memoria.div_ceil(MEMORIA_POR_MOTOR).min(tope_motor);
        } else if motor.saturating_sub(memoria) > MOTOR_SOBRE_MEMORIA {
            memoria = (motor - MOTOR_SOBRE_MEMORIA).min(tope_memoria);
        }
        let (techo_vddc, techo_vddci, _) = self.techo();
        // Nunca por debajo del de arranque: los relojes de video se ponen
        // aparte y están probados a ese voltaje.
        let mut vddc = n
            .vddc
            .max(Self::pide(&t.motor, motor))
            .max(Self::pide(&t.memoria, memoria))
            .max(self.arranque.vddc);
        let mut vddci = vddci_del_reloj.max(Self::pide(&t.vddci, memoria));
        if vddci != 0 {
            if vddc > vddci.saturating_add(DIFERENCIA_DE_VOLTAJES) {
                vddci = vddc - DIFERENCIA_DE_VOLTAJES;
            } else if vddci > vddc.saturating_add(DIFERENCIA_DE_VOLTAJES) {
                vddc = vddci - DIFERENCIA_DE_VOLTAJES;
            }
        }
        Nivel { motor, memoria, vddc: vddc.min(techo_vddc), vddci: vddci.min(techo_vddci) }
    }

    /// Los niveles de trabajo con la memoria baja (`alta` falso) o alta.
    pub fn niveles(&self, alta: bool) -> Vec<Nivel> {
        let trabajo = &self.estados.trabajo;
        let Some(referencia) = (if alta { trabajo.last() } else { trabajo.first() }) else {
            return Vec::new();
        };
        let mut salida: Vec<Nivel> =
            trabajo.iter().map(|n| self.nivel(n, referencia.memoria, referencia.vddci)).collect();
        // De menor a mayor, y todos con la memoria del que más pida.
        let memoria = salida.iter().map(|n| n.memoria).max().unwrap_or(0);
        let vddci = salida.iter().map(|n| n.vddci).max().unwrap_or(0);
        let (mut motor, mut vddc) = (0, 0);
        for n in &mut salida {
            motor = n.motor.max(motor);
            vddc = n.vddc.max(vddc);
            (n.motor, n.vddc, n.memoria, n.vddci) = (motor, vddc, memoria, vddci);
        }
        salida
    }

    /// Los registros de la PLL del motor para un reloj, en decenas de kHz.
    fn motor(&self, khz10: u32, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<[u32; 6], Fallo> {
        let (referencia, salida) = ordenes.pll_del_motor_si(mmio, khz10)?;
        if referencia > 0x3f || salida > 0x7f {
            return Err(Fallo::protocolo(format!("divisores {referencia} y {salida} de la PLL del motor")));
        }
        let cuenta = u64::from(khz10)
            * (1 + u64::from(referencia))
            * u64::from(salida)
            * 16384
            / u64::from(self.arranque.referencia_khz10);
        let realimentacion = u32::try_from(cuenta)
            .ok()
            .filter(|&v| v <= 0x03ff_ffff)
            .ok_or_else(|| Fallo::protocolo(format!("la PLL del motor no llega a {khz10}0 kHz")))?;
        let [mut func, mut func_2, mut func_3, func_4, mut ss, ss_2] = self.spll;
        func = func & !(0x7f << 20 | 0x3f << 4) | u32::from(referencia) << 4 | u32::from(salida) << 20;
        func_2 = func_2 & !0x1ff | 2;
        func_3 = func_3 & !0x03ff_ffff | realimentacion | 1 << 28;
        // Sin espectro ensanchado.
        ss &= !1;
        Ok([func, func_2, func_3, func_4, ss, ss_2])
    }

    /// La tabla de 256 relojes del motor, de 5,12 en 5,12 MHz.
    pub fn tabla_del_motor(&self, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<Vec<u8>, Fallo> {
        let mut t = Tabla::de(2048);
        for i in 0..256u32 {
            let [func, _, func_3, _, ss, ss_2] = self.motor(i * 512, mmio, ordenes)?;
            let salida = func >> 20 & 0x7f;
            let realimentacion = (func_3 & 0x03ff_ffff & !0x1fff) >> 1;
            let (paso, variacion) = (ss >> 4 & 0xfff, (ss_2 & 0x03ff_ffff) >> 6);
            if realimentacion > 0x01ff_ffff || variacion > 0x000f_ffff {
                return Err(Fallo::protocolo("la PLL del motor no cabe en la tabla del SMC"));
            }
            t.p32(i as usize * 4, realimentacion | salida << 25);
            t.p32(1024 + i as usize * 4, variacion | paso << 20);
        }
        Ok(t.0)
    }

    /// Los registros de la memoria para un reloj, su modo de estrobo y sus
    /// banderas.
    fn memoria(&self, khz10: u32, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<([u32; 9], u8, u8), Fallo> {
        let estrobo = khz10 <= UMBRAL_DE_MEMORIA;
        let relacion =
            if self.gddr5 { gddr::relacion_gddr5(khz10, estrobo) } else { gddr::relacion_ddr3(khz10) };
        let modo = relacion | if estrobo { 0x10 } else { 0 };
        let banderas = if self.gddr5 && khz10 > UMBRAL_DE_MEMORIA { 0x01 | 0x02 } else { 0 };
        let dll = gddr::dll_encendida(mmio, khz10, estrobo, self.gddr5);
        let pll = ordenes.pll_de_memoria(mmio, khz10, estrobo)?;
        Ok((self.registros.para(&pll, self.gddr5, dll).en_orden(), modo, banderas))
    }

    /// Un voltaje de la tabla de estados: valor, posición y fase.
    fn voltaje(t: &mut Tabla, en: usize, v: (u16, u8)) {
        t.p16(en, v.0);
        t.p8(en + 2, v.1);
    }

    /// El voltaje corregido por las fugas, que el SMC usa para estimar consumo.
    fn corregido(&self, vddc: (u16, u8)) -> u16 {
        let fugas = &self.tablas.fugas;
        if fugas.is_empty() {
            return vddc.0;
        }
        let en = if self.tablas.capacidades & CAP_CAC_NUEVO != 0 {
            let motor = &self.tablas.motor;
            motor
                .iter()
                .position(|p| p.mv == vddc.0)
                .or_else(|| motor.iter().position(|p| vddc.0 <= p.mv))
                .map(|n| n.min(fugas.len() - 1))
        } else {
            Some(usize::from(vddc.1))
        };
        en.and_then(|n| fugas.get(n)).map_or(vddc.0, |f| f.0)
    }

    /// El nivel en la tabla de estados, sin lo que depende de su posición.
    fn escribir(
        &self,
        t: &mut Tabla,
        en: usize,
        n: &Nivel,
        motor: &[u32; 6],
        memoria: &[u32; 9],
    ) -> Result<(), Fallo> {
        let (techo_vddc, techo_vddci, techo_mvdd) = self.techo();
        t.p8(en + 2, self.enlace);
        for (i, v) in motor.iter().enumerate() {
            t.p32(en + 16 + i * 4, *v);
        }
        t.p32(en + 40, n.motor);
        for (i, v) in memoria.iter().enumerate() {
            t.p32(en + 44 + i * 4, *v);
        }
        t.p32(en + 80, n.memoria);
        let vddc = self.vddc.poner(n.vddc, techo_vddc)?;
        Self::voltaje(t, en + 84, vddc);
        if !matches!(self.mvdd, Tension::Fija) {
            let bajo = n.memoria <= MVDD_A_PARTIR_DE;
            if let Tension::Patas { patrones, .. } = &self.mvdd {
                let cual = if bajo { 0 } else { patrones.len().saturating_sub(1) };
                if let Some(p) = patrones.get(cual) {
                    if p.mv > techo_mvdd.max(1) && techo_mvdd != 0 {
                        return Err(Fallo::protocolo(format!("MVDD: {} mV pasa de la tabla", p.mv)));
                    }
                    Self::voltaje(t, en + 88, (p.mv, u8::try_from(cual).unwrap_or(0)));
                }
            }
        }
        if !matches!(self.vddci, Tension::Fija) && n.vddci != 0 {
            Self::voltaje(t, en + 92, self.vddci.poner(n.vddci, techo_vddci)?);
        }
        Self::voltaje(t, en + 96, (self.corregido(vddc), vddc.1));
        // Sin límite de potencia por nivel: los topes del SQ, abiertos.
        t.p32(en + 104, 0x3fff | 0x3fff << 16);
        t.p32(en + 108, 0x3fff | 0x3ff << 16 | 0xf << 27);
        Ok(())
    }

    /// Los tiempos de la memoria para un par de relojes, como entrada de la
    /// tabla del SMC.
    fn tiempos(&self, t: &mut Tabla, en: usize, n: &Nivel, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
        ordenes.tiempos_de_memoria(mmio, n.motor, n.memoria)?;
        let filas = mmio.leer(MC_ARB_RAMCFG) >> 3 & 7;
        let filas = if filas >= 4 { 16_384u32 } else { 1 << (filas + 10) };
        let tasa = 1u32 << ((mmio.leer(MC_SEQ_MISC0) & 3) + 3);
        let refresco = (n.motor.saturating_mul(10).saturating_mul(tasa) / filas).saturating_sub(32) / 64;
        t.p32(en, mmio.leer(MC_ARB_DRAM_TIMING));
        t.p32(en + 4, mmio.leer(MC_ARB_DRAM_TIMING2));
        t.p8(en + 8, (refresco & 0xff) as u8);
        t.p8(en + 9, (mmio.leer(MC_ARB_BURST_TIME) & 0x1f) as u8);
        Ok(())
    }

    /// Los umbrales de subida y bajada entre los niveles de un estado.
    fn umbrales(&self, niveles: &[Nivel]) -> Vec<u32> {
        let (corto, largo) = self.cuentas;
        let n = niveles.len();
        let mut at = alloc::vec![0u32; n];
        if n < 2 {
            if let Some(a) = at.first_mut() {
                *a = 0xffff;
            }
            return at;
        }
        for i in 0..n - 1 {
            let t = 1000 * (i as u32 + 1);
            // `r600_calculate_at` con t = 1000·(i+1) y h = 500.
            let (bajo, alto) = match (niveles[i + 1].motor, niveles[i].motor) {
                (fh, fl) if fl != 0 && fh >= fl => {
                    let k = 100 * u64::from(fh) / u64::from(fl);
                    let t1 = u64::from(t) * (k - 100);
                    let a = (1000 * (100 * 500 + t1)) / (10_000 + t1 / 100);
                    let a = (a + 5) / 10;
                    let ah = ((a * u64::from(t) + 5000) / 10_000) as u32;
                    let al = (a as u32).saturating_sub(ah);
                    (t + al, t.saturating_sub(ah))
                }
                _ => (t + 250, t - 250),
            };
            let cuenta = |v: u32, m: u32| (u64::from(v) * u64::from(m) / 20_000).min(0xffff) as u32;
            at[i] = at[i] & !0xffff | cuenta(bajo, corto);
            let m = if i == n - 2 { largo } else { corto };
            at[i + 1] = 0xffff | cuenta(alto, m) << 16;
        }
        at
    }
}

/// Todo lo que se sube al SMC.
pub struct Armada {
    pub estados: Vec<u8>,
    /// El estado del controlador con la memoria baja y con la alta.
    pub bajo: Vec<u8>,
    pub alto: Vec<u8>,
    /// Los niveles de cada uno.
    pub niveles: usize,
    /// El reloj de motor de cada nivel, en decenas de kHz.
    pub motor: Vec<u32>,
    /// El reloj de motor más alto, dividido entre 512, para las marcas de agua.
    pub umbral: u32,
    pub tiempos: Vec<u8>,
    pub mc: Option<Vec<u8>>,
}

pub fn armar(placa: &Placa, mc: Option<&TablaMc>, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<Armada, Fallo> {
    let t_pp = &placa.tablas;
    let arranque = &placa.arranque;
    let (techo_vddc, _, _) = placa.techo();
    let bajos = placa.niveles(false);
    let altos = if mc.is_some() { placa.niveles(true) } else { Vec::new() };
    let cuantos = bajos.len();
    if cuantos == 0 {
        return Err(Fallo::protocolo("un estado de rendimiento sin niveles"));
    }
    // Sin la tabla de registros de la memoria, su reloj no se cambia.
    let fija = |v: &[Nivel]| -> Vec<Nivel> {
        v.iter().map(|n| Nivel { memoria: arranque.memoria_khz10, ..*n }).collect()
    };
    let bajos = if mc.is_some() { bajos } else { fija(&bajos) };
    let altos = if mc.is_some() { altos } else { bajos.clone() };

    let mut t = Tabla::de(LARGO_ESTADOS);
    let mut tiempos = Tabla::de(4 + 16 * ENTRADA_DE_TIEMPOS);
    // Protección térmica interna.
    t.p8(0, 0);
    let mut sistema = 0;
    if t_pp.capacidades & CAP_DC != 0 {
        sistema |= 0x01;
    }
    if t_pp.capacidades & CAP_PASOS_DE_VDDC != 0 {
        sistema |= 0x02;
    }
    if placa.gddr5 {
        sistema |= 0x04;
    }
    if t_pp.capacidades & CAP_REGULADOR_CALIENTE != 0 && !placa.sin_regulador_caliente {
        sistema |= 0x10;
    }
    t.p8(1, sistema);
    if t_pp.capacidades & CAP_GPIO5_INVERTIDO != 0 {
        t.p8(3, 0x02);
    }
    for (columna, riel) in
        [(MASCARA_VDDC, &placa.vddc), (MASCARA_MVDD, &placa.mvdd), (MASCARA_VDDCI, &placa.vddci)]
    {
        let Tension::Patas { patrones, mascara } = riel else { continue };
        if patrones.len() > PASOS_DE_VOLTAJE {
            return Err(Fallo::protocolo("demasiados voltajes por patas para el SMC"));
        }
        for (i, p) in patrones.iter().enumerate() {
            let en = 4 + i * 4;
            let previo = u32::from_be_bytes([
                t.0.get(en).copied().unwrap_or(0),
                t.0.get(en + 1).copied().unwrap_or(0),
                t.0.get(en + 2).copied().unwrap_or(0),
                t.0.get(en + 3).copied().unwrap_or(0),
            ]);
            t.p32(en, previo | p.bits);
        }
        t.p32(132 + columna * 4, *mascara);
    }
    if let Tension::Patas { patrones, .. } = &placa.vddc {
        if let Some(n) = patrones.iter().position(|p| p.mv >= techo_vddc) {
            t.p8(2, u8::try_from(n).unwrap_or(0));
        }
    }

    // El estado inicial: relojes y voltajes del arranque y los registros como
    // están.
    let inicial = Nivel {
        motor: arranque.motor_khz10,
        memoria: arranque.memoria_khz10,
        vddc: arranque.vddc,
        vddci: arranque.vddci,
    };
    let [f1, f2, f3, f4, ss1, ss2] = placa.spll;
    let leidos = placa.registros.en_orden();
    let (_, modo, banderas) = placa.memoria(inicial.memoria, mmio, ordenes)?;
    let en = EN_INICIAL + 4;
    t.p8(EN_INICIAL, 0x01);
    t.p8(EN_INICIAL + 1, 1);
    placa.escribir(&mut t, en, &inicial, &placa.spll, &leidos)?;
    t.p8(en + 5, if placa.gddr5 { modo } else { 0 });
    t.p8(en + 6, banderas);
    t.p32(en + 8, 0xffff);
    t.p32(en + 12, placa.muestreo.0);
    placa.tiempos(&mut tiempos, 4, &inicial, mmio, ordenes)?;

    // El estado ACPI: sin relojes, con las DLL en reposo.
    let en = EN_ACPI + 4;
    t.0.copy_within(EN_INICIAL..EN_INICIAL + 4 + NIVEL, EN_ACPI);
    t.p8(EN_ACPI, 0);
    let minimo = t_pp.motor.iter().map(|p| p.mv).min().unwrap_or(arranque.vddc);
    let vddc = placa.estados.acpi.map_or(minimo, |n| n.vddc).max(arranque.vddc).min(techo_vddc);
    let vddc = placa.vddc.poner(vddc, techo_vddc)?;
    Placa::voltaje(&mut t, en + 84, vddc);
    Placa::voltaje(&mut t, en + 96, (placa.corregido(vddc), vddc.1));
    let mut apagada = leidos;
    apagada[5] = (apagada[5] | 3 << 16) & !(3 << 8);
    apagada[6] &= !(3 << 24);
    for (i, v) in apagada.iter().enumerate() {
        t.p32(en + 44 + i * 4, *v);
    }
    for (i, v) in [f1, f2 & !0x1ff | 4, f3, f4, ss1, ss2].iter().enumerate() {
        t.p32(en + 16 + i * 4, *v);
    }
    t.p32(en + 40, 0);
    t.p32(en + 80, 0);
    // La posición 1 de los tiempos lleva los del arranque.
    let de_arranque: Vec<u8> = tiempos.0.get(4..4 + ENTRADA_DE_TIEMPOS).unwrap_or(&[]).to_vec();
    for posicion in [1, 2] {
        let en = 4 + posicion * ENTRADA_DE_TIEMPOS;
        if let Some(d) = tiempos.0.get_mut(en..en + ENTRADA_DE_TIEMPOS) {
            if d.len() == de_arranque.len() {
                d.copy_from_slice(&de_arranque);
            }
        }
    }

    // Sin el estado de muy poco consumo (ULV): su sitio repite el inicial.
    t.0.copy_within(EN_INICIAL..EN_INICIAL + 4 + NIVEL, EN_ULV);

    // El del controlador empieza igual que el inicial.
    t.0.copy_within(EN_INICIAL..EN_INICIAL + 4 + NIVEL, EN_DEL_CONTROLADOR);

    let mut estados_del_controlador = Vec::with_capacity(2);
    for (juego, niveles) in [&bajos, &altos].into_iter().enumerate() {
        let primero = PRIMER_JUEGO + juego * cuantos;
        let umbrales = placa.umbrales(niveles);
        let mut e = Tabla::de(4 + niveles.len() * NIVEL);
        e.p8(0, 0x01);
        e.p8(1, u8::try_from(niveles.len()).unwrap_or(0));
        for (i, n) in niveles.iter().enumerate() {
            let en = 4 + i * NIVEL;
            let motor = placa.motor(n.motor, mmio, ordenes)?;
            // Sin la tabla de la memoria, sus registros quedan como están.
            let (memoria, modo, banderas) = placa.memoria(n.memoria, mmio, ordenes)?;
            let memoria = if mc.is_some() { memoria } else { leidos };
            placa.escribir(&mut e, en, n, &motor, &memoria)?;
            e.p8(en, u8::try_from(primero + i).unwrap_or(0));
            e.p8(en + 1, u8::from(i >= 2));
            e.p8(en + 5, modo);
            e.p8(en + 6, banderas);
            e.p32(en + 8, umbrales.get(i).copied().unwrap_or(0));
            let muestreo = if i + 1 == niveles.len() { placa.muestreo.1 } else { placa.muestreo.0 };
            e.p32(en + 12, muestreo);
            if i == 0 {
                // El motor puede dormir a fondo en el nivel más bajo.
                e.p8(en + 102, 0x40);
            }
            e.p8(en + 103, u8::try_from(primero + i).unwrap_or(0));
            placa.tiempos(&mut tiempos, 4 + (primero + i) * ENTRADA_DE_TIEMPOS, n, mmio, ordenes)?;
        }
        estados_del_controlador.push(e.0);
    }
    let alto = estados_del_controlador.pop().unwrap_or_default();
    let bajo = estados_del_controlador.pop().unwrap_or_default();

    let mc = mc.map(|mc| registros_de_memoria(mc, &inicial, [&bajos, &altos]));
    let umbral = bajos.iter().chain(altos.iter()).map(|n| n.motor).max().unwrap_or(0) / 512;
    let motor = bajos.iter().map(|n| n.motor).collect();
    Ok(Armada { estados: t.0, bajo, alto, niveles: cuantos, motor, umbral, tiempos: tiempos.0, mc })
}

/// La tabla de registros de la memoria (`SMC_SIslands_MCRegisters`).
fn registros_de_memoria(mc: &TablaMc, inicial: &Nivel, juegos: [&Vec<Nivel>; 2]) -> Vec<u8> {
    let mut t = Tabla::de(LARGO_MC);
    let mut cuantos = 0u8;
    for (i, (copia, registro)) in mc.direcciones().enumerate() {
        t.p16(4 + i * 4, copia);
        t.p16(6 + i * 4, registro);
        cuantos = cuantos.saturating_add(1);
    }
    t.p8(0, cuantos);
    let mut poner = |posicion: usize, khz10: u32| {
        for (i, v) in mc.valores(khz10).enumerate() {
            t.p32(68 + posicion * 64 + i * 4, v);
        }
    };
    // Arranque; ACPI y muy poco consumo llevan el primer tramo.
    poner(0, inicial.memoria);
    poner(1, 0);
    poner(2, 0);
    let mut posicion = PRIMER_JUEGO;
    for niveles in juegos {
        for n in niveles {
            poner(posicion, n.memoria);
            posicion += 1;
        }
    }
    t.0
}
