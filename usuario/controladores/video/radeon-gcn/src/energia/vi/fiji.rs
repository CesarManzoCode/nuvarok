//! La tabla de niveles del SMC 7.3 de Fiji (`SMU73_Discrete_DpmTable`). El
//! motor se programa con los registros del SPLL y la memoria apilada (HBM) solo
//! con su reloj y su divisor. Los desplazamientos son los de las estructuras
//! empaquetadas; fuentes en `I-130`.

use controlador::Fallo;

use super::bios::{Control, NIVELES_DE_VOLTAJE, Placa, voltaje_creible};
use super::polaris::{Armada, Pcie, byte, cercano, divisor, ganancia};
use crate::energia::smc::Tabla;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

pub const LARGO_DPM: usize = 1632;
pub const LARGO_ARBITRO: usize = 384;
pub const LARGO_FUSIBLES: usize = 176;

const SYSTEM_FLAGS: usize = 108;
const VR_CONFIG: usize = 112;
const VID_FUGA_BAJA: usize = 176;
const VID_FUGA_ALTA: usize = 160;
const NIVELES_MOTOR: usize = 208;
const NIVELES_MEMORIA: usize = 209;
const NIVELES_ENLACE: usize = 210;
const NIVELES_UVD: usize = 212;
const NIVELES_VCE: usize = 213;
const NIVELES_ACP: usize = 214;
const SALIDA_TERMICA: usize = 216;
const SALIDA_POLARIDAD: usize = 217;
const SALIDA_MODO: usize = 218;
const MOTOR: usize = 236;
const PASO_MOTOR: usize = 44;
const MEMORIA_ACPI: usize = 588;
const MEMORIA: usize = 612;
const PASO_MEMORIA: usize = 24;
const ENLACE: usize = 708;
const PASO_ENLACE: usize = 16;
const ACPI: usize = 836;
const UVD: usize = 884;
const PASO_UVD: usize = 16;
const VCE: usize = 1012;
const ACP: usize = 1108;
const PASO_EXTRA: usize = 12;
const PASO_DE_RELOJ: usize = 1316;
const BOOT_MOTOR: usize = 1452;
const CAMBIA_VOLTAJE_MOTOR: usize = 1453;
const FRENO_MOTOR: usize = 1454;
const INTERVALO_MOTOR: usize = 1455;
const INTERVALO_VOLTAJE: usize = 1456;
const INTERVALO_TERMICO: usize = 1457;
const TEMPERATURA_ALTA: usize = 1458;
const TEMPERATURA_BAJA: usize = 1460;
const BOOT_MEMORIA: usize = 1462;
const CAMBIA_VOLTAJE_MEMORIA: usize = 1463;
const BOOT_MVDD: usize = 1464;
const INTERVALO_MEMORIA: usize = 1466;
const FRENO_MEMORIA: usize = 1467;
const INTERVALO_ENLACE: usize = 1473;
const VRHOT_PATA: usize = 1477;
const CA_CC_PATA: usize = 1478;
const PATA_TERMICA: usize = 1479;
const TDP_DE_FABRICA: usize = 1484;
const TDP_OBJETIVO: usize = 1486;
/// Borde, punto caliente, líquido 1 y 2, reguladores del motor y la memoria, y
/// puente, seguidos.
const LIMITES: usize = 1492;
const GANANCIAS: usize = 1506;
const DIRECCIONES: usize = 1520;
const LINEAS: usize = 1536;
const AMBIENTE_BASE: usize = 1552;
const TJ_MAXIMA: usize = 1554;
const TJ_HISTERESIS: usize = 1555;
const BOOT_VDDC: usize = 1556;
const BOOT_VDDCI: usize = 1558;

/// Los registros del SPLL, por el SMC.
const CG_SPLL_FUNC_CNTL: u32 = 0xc050_0140;
const CG_SPLL_FUNC_CNTL_2: u32 = 0xc050_0144;
const CG_SPLL_FUNC_CNTL_3: u32 = 0xc050_0148;
const CG_SPLL_FUNC_CNTL_4: u32 = 0xc050_014c;
const CG_SPLL_SPREAD_SPECTRUM: u32 = 0xc050_0164;
const CG_SPLL_SPREAD_SPECTRUM_2: u32 = 0xc050_0168;
const SPLL_REINICIO: u32 = 1;
const SPLL_ENCENDIDO: u32 = 2;
const SCLK_DE_REFERENCIA: u32 = 4;
const FB_DIV: u32 = 0x03ff_ffff;
const DITHER: u32 = 1 << 28;
const ESPECTRO_ENSANCHADO: u32 = 1;

const MC_ARB_DRAM_TIMING: u32 = 0x9dd;
const MC_ARB_DRAM_TIMING2: u32 = 0x9de;
const MC_ARB_BURST_TIME: u32 = 0xa02;

const EN_UNA_FASE: u32 = 1 << 30;
const DIFERENCIA_VDDCI: u16 = 300;
const ACTIVIDAD_MOTOR: u16 = 30;
const ACTIVIDAD_MEMORIA: u16 = 10;
const PATA_SIN_USAR: u8 = 0x7f;
const ES_GDDR5: u32 = 0x04;
const MARCA_ALTA: u8 = 1;
const POR_SVI2_1: u32 = 1;
const POR_SVI2_2: u32 = 2;
const POR_PATRON_1: u32 = 3;
const POR_PATRON_2: u32 = 4;
const FIJO: u32 = 5;

/// Las patas I²C de cada línea (`SMU7_I2CLineID_*`): reloj y datos.
fn patas_i2c(linea: u8) -> (u8, u8) {
    match linea {
        0x90 => (1, 0),
        0x91 => (3, 2),
        0x92 => (5, 4),
        0x93 => (66, 65),
        0x94 => (0x49, 0x48),
        0x95 => (0x4b, 0x4a),
        0x96 => (41, 40),
        0x97 => (0x4d, 0x4c),
        _ => (0, 0),
    }
}

/// Lo que el divisor del SPLL contesta para un reloj: el divisor de salida y
/// el de realimentación.
pub(super) fn divisores(ordenes: &mut Ordenes, mmio: &Mmio, khz10: u32) -> Result<(u8, u32), Fallo> {
    let s = ordenes.pll_del_motor(mmio, khz10)?;
    let realimentacion = u32::from_le_bytes([s[4], s[5], s[6], s[7]]) & FB_DIV;
    if realimentacion == 0 {
        return Err(Fallo::protocolo(alloc::format!("el BIOS de video no da cómo poner el motor a {} MHz", khz10 / 100)));
    }
    Ok((s[3], realimentacion))
}

/// Cómo quedaron los registros del SPLL en el arranque; sin ensanchar el
/// espectro, que pide datos por reloj.
pub(super) struct Spll {
    pub(super) cntl: [u32; 4],
    pub(super) espectro: [u32; 2],
}

impl Spll {
    pub(super) fn leer(mmio: &Mmio) -> Spll {
        Spll {
            cntl: [
                CG_SPLL_FUNC_CNTL,
                CG_SPLL_FUNC_CNTL_2,
                CG_SPLL_FUNC_CNTL_3,
                CG_SPLL_FUNC_CNTL_4,
            ]
            .map(|r| mmio.leer_smc(r)),
            espectro: [
                mmio.leer_smc(CG_SPLL_SPREAD_SPECTRUM) & !ESPECTRO_ENSANCHADO,
                mmio.leer_smc(CG_SPLL_SPREAD_SPECTRUM_2),
            ],
        }
    }
}

struct Armador<'a> {
    placa: &'a Placa,
}

impl Armador<'_> {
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
        u32::from(vddc) * 4 | (u32::from(vddci) * 4) << 15 | EN_UNA_FASE
    }

    /// El voltaje de los bloques multimedia.
    fn multimedia(vddc: u16) -> u32 {
        Self::voltajes(vddc, vddc.saturating_sub(DIFERENCIA_VDDCI))
    }

    fn mvdd(&self, propio: u16) -> u32 {
        match &self.placa.mvdd {
            Control::Fijo => u32::from(self.placa.arranque.mvdd) * 4,
            _ => u32::from(propio) * 4,
        }
    }
}

/// El escalón de la frecuencia de memoria (`FreqRange`): uno cada 50 MHz.
fn escalon_de_memoria(khz10: u32) -> u8 {
    (khz10.saturating_sub(1) / 5000).saturating_sub(1).min(0xf) as u8
}

/// Arma la tabla de niveles.
pub fn armar(
    placa: &Placa,
    ordenes: &mut Ordenes,
    mmio: &Mmio,
    pcie: Pcie,
    gddr5: bool,
) -> Result<Armada, Fallo> {
    let armador = Armador { placa };
    let mut t = Tabla::de(LARGO_DPM);
    let spll = Spll::leer(mmio);
    let arranque = placa.arranque;

    let mut lista = placa.voltajes.clone();
    lista.sort_by_key(|v| v.mv);
    let vid = |mv: u16| byte(usize::from(6200u16.saturating_sub(mv.saturating_mul(4)) / 25));
    for (n, v) in lista.iter().enumerate().take(NIVELES_DE_VOLTAJE) {
        t.p8(VID_FUGA_BAJA + n, vid(v.fuga_baja));
        t.p8(VID_FUGA_ALTA + n, vid(v.fuga_alta));
    }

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
    t.p8(NIVELES_ENLACE, byte(niveles_enlace));

    for (n, motor) in placa.motor.iter().enumerate() {
        let en = MOTOR + n * PASO_MOTOR;
        let vddc = placa.mv(motor.indice);
        let (divisor_de_salida, realimentacion) = divisores(ordenes, mmio, motor.khz10)?;
        t.p32(en, Armador::voltajes(vddc, armador.vddci(vddc, 0)?));
        t.p32(en + 4, motor.khz10);
        t.p8(en + 8, byte(n.min(niveles_enlace.saturating_sub(1))));
        t.p16(en + 10, ACTIVIDAD_MOTOR);
        t.p32(en + 12, spll.cntl[2] & !FB_DIV | realimentacion | DITHER);
        t.p32(en + 16, spll.cntl[3]);
        t.p32(en + 20, spll.espectro[0]);
        t.p32(en + 24, spll.espectro[1]);
        t.p8(en + 36, divisor_de_salida);
        t.p8(en + 37, if n + 1 == placa.motor.len() { MARCA_ALTA } else { 0 });
        t.p8(en + 38, u8::from(n == 0));
        t.p8(en + 39, 1);
        t.p8(en + 41, 100);
    }
    t.p8(NIVELES_MOTOR, byte(placa.motor.len()));

    for (n, memoria) in placa.memoria.iter().enumerate() {
        let en = MEMORIA + n * PASO_MEMORIA;
        let vddc = placa.mv(memoria.indice);
        t.p32(en, Armador::voltajes(vddc, armador.vddci(vddc, memoria.vddci)?));
        t.p32(en + 4, armador.mvdd(memoria.mvdd));
        t.p32(en + 8, memoria.khz10);
        t.p8(en + 13, escalon_de_memoria(memoria.khz10));
        t.p8(en + 14, 1);
        t.p8(en + 15, u8::from(n == 0));
        t.p8(en + 17, 100);
        t.p16(en + 20, ACTIVIDAD_MEMORIA);
        if n + 1 == placa.memoria.len() {
            t.p8(en + 22, MARCA_ALTA);
        }
        t.p8(en + 23, ordenes.divisor_de_memoria(mmio, memoria.khz10)?);
    }
    t.p8(NIVELES_MEMORIA, byte(placa.memoria.len()));

    // El estado de reposo de la máquina: el primer nivel, con el SPLL apagado.
    if let Some(primero) = placa.motor.first() {
        let vddc = placa.mv(primero.indice);
        let (divisor_de_salida, _) = divisores(ordenes, mmio, primero.khz10)?;
        t.p32(ACPI + 4, Armador::voltajes(vddc, armador.vddci(vddc, 0)?));
        t.p32(ACPI + 8, primero.khz10);
        t.p8(ACPI + 12, divisor_de_salida);
    }
    t.p32(ACPI + 16, spll.cntl[0] & !SPLL_ENCENDIDO | SPLL_REINICIO);
    t.p32(ACPI + 20, spll.cntl[1] & !0x1ff | SCLK_DE_REFERENCIA);
    t.p32(ACPI + 24, spll.cntl[2]);
    t.p32(ACPI + 28, spll.cntl[3]);
    t.p32(ACPI + 32, spll.espectro[0]);
    t.p32(ACPI + 36, spll.espectro[1]);
    if let Some(m) = placa.memoria.first() {
        let vddc = placa.mv(m.indice);
        t.p32(MEMORIA_ACPI, Armador::voltajes(vddc, armador.vddci(vddc, m.vddci)?));
        t.p32(MEMORIA_ACPI + 4, armador.mvdd(m.mvdd));
        t.p32(MEMORIA_ACPI + 8, m.khz10);
    }
    t.p8(MEMORIA_ACPI + 17, 100);
    t.p16(MEMORIA_ACPI + 20, ACTIVIDAD_MEMORIA);

    for (n, mm) in placa.multimedia.iter().enumerate() {
        let voltaje = Armador::multimedia(placa.mv(mm.indice));
        let uvd = UVD + n * PASO_UVD;
        t.p32(uvd, mm.vclk);
        t.p32(uvd + 4, mm.dclk);
        t.p32(uvd + 8, voltaje);
        t.p8(uvd + 12, divisor(ordenes, mmio, mm.vclk)?);
        t.p8(uvd + 13, divisor(ordenes, mmio, mm.dclk)?);
        for (tabla, khz10) in [(VCE, mm.eclk), (ACP, mm.aclk)] {
            let en = tabla + n * PASO_EXTRA;
            t.p32(en, khz10);
            t.p32(en + 4, voltaje);
            t.p8(en + 8, divisor(ordenes, mmio, khz10)?);
        }
    }
    for en in [NIVELES_UVD, NIVELES_VCE, NIVELES_ACP] {
        t.p8(en, byte(placa.multimedia.len()));
    }

    let primero = |relojes: &mut dyn Iterator<Item = u32>, pedido: u32| {
        byte(relojes.enumerate().find(|(_, k)| *k >= pedido).map_or(0, |(i, _)| i))
    };
    t.p8(BOOT_MOTOR, primero(&mut placa.motor.iter().map(|m| m.khz10), arranque.motor_khz10));
    t.p8(BOOT_MEMORIA, primero(&mut placa.memoria.iter().map(|m| m.khz10), arranque.memoria_khz10));
    t.p16(BOOT_VDDC, arranque.vddc.saturating_mul(4));
    t.p16(BOOT_VDDCI, arranque.vddci.saturating_mul(4));
    t.p16(BOOT_MVDD, arranque.mvdd.saturating_mul(4));

    // PowerTune.
    let potencia = placa.potencia;
    t.p16(TDP_DE_FABRICA, potencia.tdp_w.saturating_mul(128));
    t.p16(TDP_OBJETIVO, potencia.tdp_w.saturating_mul(128));
    let limites = [potencia.temperatura, potencia.punto_caliente].into_iter().chain(potencia.otros);
    for (n, grados) in limites.enumerate() {
        t.p16(LIMITES + n * 2, grados.saturating_mul(256));
    }
    t.p16(TEMPERATURA_ALTA, potencia.temperatura.saturating_mul(256));
    t.p16(TEMPERATURA_BAJA, potencia.temperatura.saturating_sub(1).saturating_mul(256));
    for (n, &g) in placa.ganancias.iter().enumerate() {
        t.p16(GANANCIAS + n * 2, ganancia(g));
    }
    for (n, &d) in potencia.direcciones.iter().enumerate() {
        t.p8(DIRECCIONES + n, d);
    }
    for (n, &linea) in potencia.lineas.iter().enumerate() {
        let (reloj, datos) = patas_i2c(linea);
        t.p8(LINEAS + n * 2, reloj);
        t.p8(LINEAS + n * 2 + 1, datos);
    }
    t.p8(AMBIENTE_BASE, 45);
    t.p8(TJ_MAXIMA, u8::try_from(potencia.temperatura).unwrap_or(u8::MAX));
    t.p8(TJ_HISTERESIS, 8);

    // Reguladores: el de la memoria por SVI2 comparte el plano del motor.
    let vddci = match placa.vddci {
        Control::Svi2 => POR_SVI2_1,
        Control::Gpio { .. } => POR_PATRON_1,
        Control::Fijo => FIJO,
    };
    let (mvdd, permitir_mvdd) = match placa.mvdd {
        Control::Svi2 => (POR_SVI2_2, true),
        Control::Gpio { .. } => (POR_PATRON_2, true),
        Control::Fijo => (FIJO, false),
    };
    t.p32(VR_CONFIG, POR_SVI2_1 | vddci << 16 | mvdd << 24);
    t.p32(SYSTEM_FLAGS, if gddr5 { ES_GDDR5 } else { 0 });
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
    t.p8(VRHOT_PATA, placa.pata_vrhot.unwrap_or(PATA_SIN_USAR));
    t.p8(CA_CC_PATA, placa.pata_ca_cc.unwrap_or(PATA_SIN_USAR));
    t.p8(SALIDA_TERMICA, 17);
    t.p8(SALIDA_POLARIDAD, 1);
    t.p8(SALIDA_MODO, 0);

    // Los tiempos de memoria de cada pareja de relojes.
    let mut arbitro = Tabla::de(LARGO_ARBITRO);
    for (i, motor) in placa.motor.iter().enumerate() {
        for (j, memoria) in placa.memoria.iter().enumerate() {
            ordenes.tiempos_de_memoria(mmio, motor.khz10, memoria.khz10)?;
            let en = (i * 4 + j) * 12;
            let rafaga = mmio.leer(MC_ARB_BURST_TIME);
            arbitro.p32(en, mmio.leer(MC_ARB_DRAM_TIMING));
            arbitro.p32(en + 4, mmio.leer(MC_ARB_DRAM_TIMING2));
            arbitro.p8(en + 8, rafaga as u8);
            // TRRDS0 y TRRDL0.
            arbitro.p8(en + 9, (rafaga >> 10 & 0x1f) as u8);
            arbitro.p8(en + 10, (rafaga >> 20 & 0x1f) as u8);
        }
    }
    Ok(Armada { dpm: t.0, arbitro: arbitro.0, permitir_mvdd })
}
