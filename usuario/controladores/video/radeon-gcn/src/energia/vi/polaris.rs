//! La tabla de niveles del SMC 7.4 de Polaris (`SMU74_Discrete_DpmTable`), la de tiempos
//! del árbitro de memoria y los fusibles de PowerTune, armados con lo que
//! declara la placa. Los desplazamientos son los de las estructuras
//! empaquetadas; fuentes en `I-130`.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use super::bios::{Control, NIVELES_DE_VOLTAJE, Patron, Placa, voltaje_creible};
use crate::energia::smc::Tabla;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// El largo de la tabla y desde dónde se copia (antes van los reguladores que
/// el propio firmware trae).
pub const LARGO_DPM: usize = 1884;
pub const DESDE: usize = 108;
pub const LARGO_ARBITRO: usize = 384;
/// De los fusibles se copian los primeros 84 bytes.
pub const LARGO_FUSIBLES: usize = 84;

const SYSTEM_FLAGS: usize = 108;
const VR_CONFIG: usize = 112;
const SMIO_MASK_1: usize = 116;
const SMIO_MASK_2: usize = 120;
const SMIO_TABLA_1: usize = 124;
const SMIO_TABLA_2: usize = 140;
const MVDD_NIVELES: usize = 156;
const VID_FUGA_MEDIA: usize = 160;
const VID_FUGA_BAJA: usize = 176;
const VID_FUGA_ALTA: usize = 192;
const NIVELES_MOTOR: usize = 208;
const NIVELES_MEMORIA: usize = 209;
const NIVELES_ENLACE: usize = 210;
const NIVELES_UVD: usize = 212;
const NIVELES_VCE: usize = 213;
const NIVELES_SAMU: usize = 215;
const SALIDA_TERMICA: usize = 216;
const SALIDA_POLARIDAD: usize = 217;
const SALIDA_MODO: usize = 218;
const VRHOT_NIVEL: usize = 220;
const RIELES: usize = 222;
const MOTOR: usize = 236;
const PASO_MOTOR: usize = 56;
const MEMORIA_ACPI: usize = 684;
const MEMORIA: usize = 708;
const PASO_MEMORIA: usize = 24;
const ENLACE: usize = 804;
const PASO_ENLACE: usize = 16;
const ACPI: usize = 932;
const UVD: usize = 980;
const PASO_UVD: usize = 16;
const VCE: usize = 1108;
const SAMU: usize = 1300;
const PASO_EXTRA: usize = 12;
const ULV: usize = 1396;
const PASO_DE_RELOJ: usize = 1444;
const SMIO: usize = 1448;
const BOOT_MOTOR: usize = 1580;
const CAMBIA_VOLTAJE_MOTOR: usize = 1581;
const FRENO_MOTOR: usize = 1582;
const INTERVALO_MOTOR: usize = 1583;
const INTERVALO_VOLTAJE: usize = 1584;
const INTERVALO_TERMICO: usize = 1585;
const TEMPERATURA_ALTA: usize = 1586;
const TEMPERATURA_BAJA: usize = 1588;
const BOOT_MEMORIA: usize = 1590;
const CAMBIA_VOLTAJE_MEMORIA: usize = 1591;
const BOOT_MVDD: usize = 1592;
const INTERVALO_MEMORIA: usize = 1594;
const FRENO_MEMORIA: usize = 1595;
const BOOT_ENLACE: usize = 1600;
const INTERVALO_ENLACE: usize = 1601;
const VRHOT_PATA: usize = 1605;
const CA_CC_PATA: usize = 1606;
const PATA_TERMICA: usize = 1607;
const TDP_DE_FABRICA: usize = 1612;
const TDP_OBJETIVO: usize = 1614;
const BAPM_R: usize = 1620;
const BAPM_RC: usize = 1650;
const LIMITE_BORDE: usize = 1680;
const LIMITE_PUNTO: usize = 1682;
const BOOT_VDDC: usize = 1684;
const BOOT_VDDCI: usize = 1686;
const GANANCIA_BORDE: usize = 1688;
const GANANCIA_PUNTO: usize = 1690;
const RANGO_ACTUAL: usize = 1760;
const RANGOS: usize = 1764;

/// Voltaje en cuartos de milivoltio, con sus campos.
const VDDCI_EN: u32 = 15;
const UNA_FASE: u32 = 1 << 30;
/// La diferencia que se admite entre el voltaje del motor y el de la memoria.
const DIFERENCIA_VDDCI: u16 = 200;
const ACTIVIDAD_MOTOR: u16 = 30;
const PATA_SIN_USAR: u8 = 0x7f;
const ES_GDDR5: u32 = 0x04;
const MARCA_ALTA: u8 = 1;
/// Los reguladores (`VR_*`).
const POR_SVI2_1: u32 = 1;
const POR_SVI2_2: u32 = 2;
const POR_PATRON_1: u32 = 3;
const POR_PATRON_2: u32 = 4;
const FIJO: u32 = 5;

const MC_ARB_DRAM_TIMING: u32 = 0x9dd;
const MC_ARB_DRAM_TIMING2: u32 = 0x9de;
const MC_ARB_BURST_TIME: u32 = 0xa02;

/// Las constantes térmicas de PowerTune que AMD publica para Polaris.
const BAPMTI_R: [u16; 15] =
    [0x79, 0x253, 0x25d, 0xae, 0x72, 0x80, 0x83, 0x86, 0x6f, 0xc8, 0xc9, 0xc9, 0x2f, 0x4d, 0x61];
const BAPMTI_RC: [u16; 15] =
    [0x17c, 0x172, 0x180, 0x1bc, 0x1b3, 0x1bd, 0x206, 0x200, 0x203, 0x25d, 0x25a, 0x255, 0x2c3, 0x2c5, 0x2b4];

/// El enlace PCIe como está: generación (0 la primera) y líneas.
#[derive(Clone, Copy)]
pub struct Pcie {
    pub generacion: u8,
    pub lineas: u8,
}

impl Pcie {
    /// El código de líneas de la tabla.
    pub fn codigo_de_lineas(self) -> u8 {
        match self.lineas {
            1 => 1,
            2 => 2,
            4 => 3,
            8 => 4,
            12 => 5,
            16 => 6,
            _ => 0,
        }
    }
}

pub struct Armada {
    pub dpm: Vec<u8>,
    pub arbitro: Vec<u8>,
    /// Hay que dejar que el SMC cambie el voltaje de la memoria.
    pub permitir_mvdd: bool,
}

pub(super) fn byte(n: usize) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

pub(super) fn cercano(valores: impl Iterator<Item = u16> + Clone, pedido: u16) -> Option<u16> {
    valores.clone().filter(|&v| v >= pedido).min().or_else(|| valores.max())
}

struct Armador<'a> {
    placa: &'a Placa,
}

impl Armador<'_> {
    /// El voltaje de la memoria que acompaña a uno del motor; `propio` es el
    /// que declara la tabla para ese nivel, si lo declara.
    fn vddci(&self, vddc: u16, propio: u16) -> Result<u16, Fallo> {
        let pedido = vddc.saturating_sub(DIFERENCIA_VDDCI);
        let mv = match &self.placa.vddci {
            Control::Fijo => return Ok(self.placa.arranque.vddci),
            _ if propio != 0 => propio,
            Control::Gpio { patrones, .. } => cercano(patrones.iter().map(|p| p.mv), pedido).unwrap_or(0),
            Control::Svi2 => cercano(self.placa.memoria.iter().map(|m| m.vddci).filter(|&v| v != 0), pedido).unwrap_or(0),
        };
        voltaje_creible(mv, "el voltaje de la interfaz de memoria")
    }

    fn voltajes(vddc: u16, vddci: u16) -> u32 {
        u32::from(vddc) * 4 | (u32::from(vddci) * 4) << VDDCI_EN | UNA_FASE
    }

    /// El voltaje de los bloques multimedia.
    fn multimedia(&self, vddc: u16) -> Result<u32, Fallo> {
        let vddci = match &self.placa.vddci {
            Control::Fijo => self.placa.arranque.vddci,
            Control::Gpio { .. } => self.vddci(vddc, 0)?,
            Control::Svi2 => vddc.saturating_sub(DIFERENCIA_VDDCI),
        };
        Ok(Self::voltajes(vddc, vddci))
    }

    /// El voltaje del nivel del motor que cubre un reloj.
    fn del_motor(&self, khz10: u32) -> u16 {
        let nivel = self.placa.motor.iter().find(|m| m.khz10 >= khz10).or_else(|| self.placa.motor.last());
        nivel.map_or(0, |n| self.placa.mv(n.indice))
    }

    fn mvdd(&self, propio: u16) -> u32 {
        match &self.placa.mvdd {
            Control::Fijo => u32::from(self.placa.arranque.mvdd) * 4,
            _ => u32::from(propio) * 4,
        }
    }
}

/// Cómo se programa el PLL del motor para un reloj (`SMU_SclkSetting`, 24 bytes).
fn reloj_del_motor(t: &mut Tabla, en: usize, khz10: u32, ordenes: &mut Ordenes, mmio: &Mmio) -> Result<(), Fallo> {
    let s = ordenes.pll_del_motor(mmio, khz10)?;
    let v = |i: usize| u16::from_le_bytes([s[i], s[i + 1]]);
    let (entero, rango) = (v(6), s[10]);
    if entero == 0 || rango > 7 {
        return Err(Fallo::protocolo(format!(
            "el BIOS de video no da cómo poner el motor a {} MHz",
            khz10 / 100
        )));
    }
    t.p32(en, khz10);
    t.p16(en + 4, entero);
    t.p16(en + 6, v(4));
    t.p16(en + 8, v(18));
    t.p8(en + 10, rango);
    t.p8(en + 11, s[11]);
    t.p16(en + 12, 0x400);
    t.p16(en + 14, v(22));
    t.p16(en + 16, 0xffff);
    t.p16(en + 18, v(14));
    t.p16(en + 20, v(12));
    t.p16(en + 22, v(20));
    Ok(())
}

pub(super) fn divisor(ordenes: &mut Ordenes, mmio: &Mmio, khz10: u32) -> Result<u8, Fallo> {
    if khz10 == 0 {
        return Ok(0);
    }
    Ok(ordenes.divisor_de_salida(mmio, khz10)?.1)
}

fn patrones(t: &mut Tabla, tabla: usize, mascara: usize, control: &Control, smio: &mut [u32; 32]) -> usize {
    let Control::Gpio { mascara: m, patrones } = control else { return 0 };
    for (n, Patron { mv, bits }) in patrones.iter().enumerate().take(4) {
        t.p16(tabla + n * 4, mv.saturating_mul(4));
        t.p8(tabla + n * 4 + 2, byte(n));
        if let Some(s) = smio.get_mut(n) {
            *s |= bits;
        }
    }
    t.p32(mascara, *m);
    patrones.len().min(4)
}

/// Arma la tabla de niveles. `ancho` es el de la memoria en bits.
pub fn armar(
    placa: &Placa,
    ordenes: &mut Ordenes,
    mmio: &Mmio,
    pcie: Pcie,
    ancho: u32,
    gddr5: bool,
) -> Result<Armada, Fallo> {
    let armador = Armador { placa };
    let mut t = Tabla::de(LARGO_DPM);
    let mut smio = [0u32; 32];
    let arranque = placa.arranque;

    patrones(&mut t, SMIO_TABLA_1, SMIO_MASK_1, &placa.vddci, &mut smio);
    let niveles_mvdd = patrones(&mut t, SMIO_TABLA_2, SMIO_MASK_2, &placa.mvdd, &mut smio);
    t.p32(MVDD_NIVELES, niveles_mvdd as u32);
    for (n, s) in smio.iter().enumerate() {
        t.p32(SMIO + n * 4, *s);
    }

    // Las fugas de cada voltaje, de menor a mayor.
    let mut lista = placa.voltajes.clone();
    lista.sort_by_key(|v| v.mv);
    let vid = |mv: u16| byte(usize::from(6200u16.saturating_sub(mv.saturating_mul(4)) / 25));
    for (n, v) in lista.iter().enumerate().take(NIVELES_DE_VOLTAJE) {
        t.p8(VID_FUGA_BAJA + n, vid(v.fuga_baja));
        t.p8(VID_FUGA_MEDIA + n, vid(v.fuga_media));
        t.p8(VID_FUGA_ALTA + n, vid(v.fuga_alta));
    }

    // El enlace: la primera entrada de la placa es la del reposo.
    let niveles_enlace = placa.enlace.len().saturating_sub(1);
    let spc = if pcie.generacion >= 2 { 20 } else { 16 };
    for n in 0..=niveles_enlace {
        let en = ENLACE + n * PASO_ENLACE;
        t.p8(en, pcie.generacion);
        t.p8(en + 1, pcie.codigo_de_lineas());
        t.p8(en + 2, 1);
        t.p8(en + 3, spc);
        t.p32(en + 4, 5);
        t.p32(en + 8, 30);
    }
    for (n, &khz10) in placa.enlace.iter().enumerate() {
        let d = u16::from(divisor(ordenes, mmio, khz10)?);
        match n {
            0 => t.p16(ULV + 12, d),
            _ => t.p16(ENLACE + (n - 1) * PASO_ENLACE + 12, d),
        }
    }
    t.p8(NIVELES_ENLACE, byte(niveles_enlace));
    t.p8(BOOT_ENLACE, byte(niveles_enlace));

    for (n, motor) in placa.motor.iter().enumerate() {
        let en = MOTOR + n * PASO_MOTOR;
        let vddc = placa.mv(motor.indice);
        t.p32(en, Armador::voltajes(vddc, armador.vddci(vddc, 0)?));
        t.p8(en + 4, byte(n.min(niveles_enlace.saturating_sub(1))));
        t.p16(en + 6, ACTIVIDAD_MOTOR);
        t.p8(en + 26, 1);
        t.p8(en + 27, 1);
        t.p8(en + 29, 100);
        reloj_del_motor(&mut t, en + 32, motor.khz10, ordenes, mmio)?;
    }
    t.p8(NIVELES_MOTOR, byte(placa.motor.len()));

    let (sube, baja, actividad) = match ancho {
        256.. => (10, 60, 25),
        128..256 => (5, 16, 20),
        _ => (3, 16, 20),
    };
    for (n, memoria) in placa.memoria.iter().enumerate() {
        let en = MEMORIA + n * PASO_MEMORIA;
        let vddc = placa.mv(memoria.indice);
        t.p32(en, Armador::voltajes(vddc, armador.vddci(vddc, memoria.vddci)?));
        t.p32(en + 4, armador.mvdd(memoria.mvdd));
        t.p32(en + 8, memoria.khz10);
        t.p8(en + 13, 1);
        t.p8(en + 14, 1);
        t.p8(en + 16, sube);
        t.p8(en + 17, baja);
        t.p16(en + 20, actividad);
        if n + 1 == placa.memoria.len() {
            t.p8(en + 22, MARCA_ALTA);
        }
    }
    t.p8(NIVELES_MEMORIA, byte(placa.memoria.len()));

    // El estado de reposo de la máquina: los relojes del arranque.
    let vddc = armador.del_motor(arranque.motor_khz10);
    t.p32(ACPI + 4, Armador::voltajes(vddc, armador.vddci(vddc, 0)?));
    reloj_del_motor(&mut t, ACPI + 24, arranque.motor_khz10, ordenes, mmio)?;
    let de_arranque =
        placa.memoria.iter().find(|m| m.khz10 >= arranque.memoria_khz10).or_else(|| placa.memoria.last());
    if let Some(m) = de_arranque {
        let vddc = placa.mv(m.indice);
        t.p32(MEMORIA_ACPI, Armador::voltajes(vddc, armador.vddci(vddc, m.vddci)?));
    }
    if !matches!(placa.mvdd, Control::Fijo) {
        t.p32(MEMORIA_ACPI + 4, placa.memoria.first().map_or(0, |m| u32::from(m.mvdd)));
    }
    t.p32(MEMORIA_ACPI + 8, arranque.memoria_khz10);
    t.p8(MEMORIA_ACPI + 17, 100);
    t.p16(MEMORIA_ACPI + 20, ACTIVIDAD_MOTOR);

    for (n, mm) in placa.multimedia.iter().enumerate() {
        let voltaje = armador.multimedia(placa.mv(mm.indice))?;
        let uvd = UVD + n * PASO_UVD;
        t.p32(uvd, mm.vclk);
        t.p32(uvd + 4, mm.dclk);
        t.p32(uvd + 8, voltaje);
        t.p8(uvd + 12, divisor(ordenes, mmio, mm.vclk)?);
        t.p8(uvd + 13, divisor(ordenes, mmio, mm.dclk)?);
        for (tabla, khz10) in [(VCE, mm.eclk), (SAMU, mm.samclk)] {
            let en = tabla + n * PASO_EXTRA;
            t.p32(en, khz10);
            t.p32(en + 4, voltaje);
            t.p8(en + 8, divisor(ordenes, mmio, khz10)?);
        }
    }
    for en in [NIVELES_UVD, NIVELES_VCE, NIVELES_SAMU] {
        t.p8(en, byte(placa.multimedia.len()));
    }

    // Arranque.
    let primero = |relojes: &mut dyn Iterator<Item = u32>, pedido: u32| {
        byte(relojes.enumerate().find(|(_, k)| *k >= pedido).map_or(0, |(i, _)| i))
    };
    t.p8(BOOT_MOTOR, primero(&mut placa.motor.iter().map(|m| m.khz10), arranque.motor_khz10));
    t.p8(BOOT_MEMORIA, primero(&mut placa.memoria.iter().map(|m| m.khz10), arranque.memoria_khz10));
    t.p16(BOOT_VDDC, arranque.vddc.saturating_mul(4));
    t.p16(BOOT_VDDCI, arranque.vddci.saturating_mul(4));
    t.p16(BOOT_MVDD, arranque.mvdd.saturating_mul(4));

    // PowerTune: los vatios y grados de la placa.
    let potencia = placa.potencia;
    t.p16(TDP_DE_FABRICA, potencia.tdp_w.saturating_mul(128));
    t.p16(TDP_OBJETIVO, potencia.tdp_w.saturating_mul(128));
    t.p16(LIMITE_BORDE, potencia.temperatura.saturating_mul(256));
    t.p16(LIMITE_PUNTO, potencia.punto_caliente.saturating_mul(256));
    t.p16(TEMPERATURA_ALTA, potencia.temperatura.saturating_mul(256));
    t.p16(TEMPERATURA_BAJA, potencia.temperatura.saturating_sub(1).saturating_mul(256));
    t.p16(GANANCIA_BORDE, ganancia(placa.ganancias[0]));
    t.p16(GANANCIA_PUNTO, ganancia(placa.ganancias[1]));
    for (n, (&r, &rc)) in BAPMTI_R.iter().zip(BAPMTI_RC.iter()).enumerate() {
        t.p16(BAPM_R + n * 2, r);
        t.p16(BAPM_RC + n * 2, rc);
    }

    // Reguladores.
    let vddci = match placa.vddci {
        Control::Svi2 => POR_SVI2_2,
        Control::Gpio { .. } => POR_PATRON_1,
        Control::Fijo => FIJO,
    };
    let (mvdd, permitir_mvdd) = match placa.mvdd {
        Control::Svi2 if vddci != POR_SVI2_2 => (POR_SVI2_2, true),
        Control::Gpio { .. } => (POR_PATRON_2, true),
        _ => (FIJO, false),
    };
    t.p32(VR_CONFIG, POR_SVI2_1 | vddci << 16 | mvdd << 24);
    t.p32(SYSTEM_FLAGS, if gddr5 { ES_GDDR5 } else { 0 });
    t.p8(RIELES, placa.riel_compartido);

    for (n, r) in placa.rangos.iter().enumerate() {
        let en = RANGOS + n * 8;
        t.p8(en, r.vco);
        t.p8(en + 1, r.divisor);
        t.p16(en + 2, r.pcc);
        t.p16(en + 4, r.arriba);
        t.p16(en + 6, r.abajo);
    }
    t.p32(RANGO_ACTUAL, 0xff);
    t.p32(PASO_DE_RELOJ, 0x4000);
    for en in [
        CAMBIA_VOLTAJE_MOTOR,
        FRENO_MOTOR,
        INTERVALO_MOTOR,
        INTERVALO_VOLTAJE,
        INTERVALO_TERMICO,
        CAMBIA_VOLTAJE_MEMORIA,
        INTERVALO_MEMORIA,
        FRENO_MEMORIA,
        INTERVALO_ENLACE,
    ] {
        t.p8(en, 1);
    }
    t.p8(PATA_TERMICA, 17);
    match placa.pata_vrhot {
        Some(p) => {
            t.p8(VRHOT_PATA, p);
            t.p8(VRHOT_NIVEL, placa.nivel_vrhot);
        }
        None => t.p8(VRHOT_PATA, PATA_SIN_USAR),
    }
    t.p8(CA_CC_PATA, placa.pata_ca_cc.unwrap_or(PATA_SIN_USAR));
    // La salida térmica queda sin usar.
    t.p8(SALIDA_TERMICA, 17);
    t.p8(SALIDA_POLARIDAD, 1);
    t.p8(SALIDA_MODO, 0);

    // Los tiempos de memoria de cada pareja de relojes.
    let mut arbitro = Tabla::de(LARGO_ARBITRO);
    for (i, motor) in placa.motor.iter().enumerate() {
        for (j, memoria) in placa.memoria.iter().enumerate() {
            ordenes.tiempos_de_memoria(mmio, motor.khz10, memoria.khz10)?;
            let en = (i * 4 + j) * 12;
            arbitro.p32(en, mmio.leer(MC_ARB_DRAM_TIMING));
            arbitro.p32(en + 4, mmio.leer(MC_ARB_DRAM_TIMING2));
            arbitro.p8(en + 8, (mmio.leer(MC_ARB_BURST_TIME) & 0x1f) as u8);
            if i == 0 {
                ordenes.ajustes_de_nivel_de_memoria(mmio, memoria.khz10, byte(j))?;
            }
        }
    }
    Ok(Armada { dpm: t.0, arbitro: arbitro.0, permitir_mvdd })
}

/// La ganancia del ventilador en el formato del SMC.
pub(super) fn ganancia(g: u16) -> u16 {
    u16::try_from(u32::from(g) * 4096 / 100).unwrap_or(u16::MAX)
}

/// Los fusibles de PowerTune. `del_firmware` es la palabra de los bytes 32 a
/// 35, de la que se conservan las temperaturas que el firmware ya trae.
pub fn fusibles(placa: &Placa, del_firmware: u32, largo: usize) -> Vec<u8> {
    let mut t = Tabla::de(largo);
    let potencia = placa.potencia;
    // La línea de carga por SVI2 y el tope de corriente.
    t.p8(24, 1);
    t.p8(25, 0x0f);
    t.p8(26, 3);
    t.p16(28, potencia.tdc_a.saturating_mul(128));
    t.p8(30, 0xfd);
    t.p8(31, 0x19);
    t.p32(32, 5 << 24 | del_firmware & 0x00ff_ffff);
    t.p16(80, potencia.fuga_alta / 100 * 256);
    t.p16(82, potencia.fuga_baja / 100 * 256);
    t.0
}
