//! El reparto del reloj del motor de Kaveri, Kabini y Mullins: su SMC ya está
//! en marcha y el voltaje lo pone él según el VID de cada nivel. Aquí se le da
//! la tabla de niveles de PowerPlay (`SMU7_Fusion_DpmTable`), se enciende el
//! reparto y se eligen los niveles permitidos; con él van los niveles de UVD y
//! VCE y, donde el BIOS de la máquina lo permite, el reparto del puente norte.
//! Los límites de potencia del paquete los lleva el firmware de la máquina.

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

use super::powerplay::Tablas;
use super::pplib::{self, Video};
use super::smc::{self, Tabla};
use crate::chip::Chip;
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// `SMU7_Firmware_Header::DpmTable`.
const CABECERA_TABLA: u32 = 52;
// Desplazamientos dentro de `SMU7_Fusion_DpmTable`.
const CUANTOS_NIVELES: u32 = 76;
const NIVELES: u32 = 84;
const NIVEL_ARRANQUE: u32 = 752;
const INTERVALO: u32 = 753;
const FRENO_TERMICO: u32 = 754;
const CAMBIO_DE_VOLTAJE: u32 = 755;
/// `SMU7_Fusion_GraphicsLevel` y cuántos caben.
const LARGO_DE_NIVEL: usize = 28;
pub const MAXIMO: usize = 8;
// Los niveles de los bloques de video.
const CUANTOS_UVD: u32 = 78;
const CUANTOS_VCE: u32 = 79;
const NIVELES_UVD: u32 = 328;
const NIVELES_VCE: u32 = 456;
const LARGO_UVD: usize = 16;
const LARGO_VCE: usize = 12;
const ARRANQUE_UVD: u32 = 744;
const ARRANQUE_VCE: u32 = 745;
const INTERVALO_UVD: u32 = 748;
const INTERVALO_VCE: u32 = 749;
const MAXIMO_DE_VIDEO: usize = 8;

/// `IntegratedSystemInfo` 1.8.
const INTEGRATED_SYSTEM_INFO: usize = 30;
const RELOJ_DE_MEMORIA_AL_ARRANCAR: usize = 12;
const CAPACIDADES_GRAFICAS: usize = 56;
const CONFIGURACION: usize = 72;
/// El reloj de memoria del último estado del puente norte.
const MEMORIA_DEL_ULTIMO_ESTADO: usize = 336;
const CON_DESVIO_DE_DFS: u32 = 0x10;
const CON_REPARTO_DEL_PUENTE: u32 = 1 << 3;
/// En las placas de este fabricante el reparto del puente norte impide el del
/// motor.
const ASROCK: u16 = 0x1849;
/// Los estados del puente norte entre los que se reparte en Kaveri: el 2, sin
/// bajar al más lento, que dejaría cortas a las pantallas.
const NB_DPM_CONFIG_1: u32 = 0x3_f9e8;
const SIN_EL_ESTADO_LENTO: u32 = 0x0202_0202;

/// Umbral de actividad de fábrica (`TRINITY_AT_DFLT`).
const ACTIVIDAD: u16 = 30;

const SMC_IND_ACCESS_CNTL: u32 = 0x90;
const AVANZA_0: u32 = 1;
const GENERAL_PWRMGT: u32 = 0xc020_0000;
const REPARTO_GLOBAL: u32 = 1;
const SCLK_PWRMGT_CNTL: u32 = 0xc020_0008;
const REINICIAR_CUENTAS: u32 = 0x10 | 0x20;
const REPARTO_DINAMICO: u32 = 0x20_0000;
/// Qué puede pedir cambios de frecuencia (`CG_FREQ_TRAN_VOTING_0`).
const VOTOS: u32 = 0xc020_01a8;
const VOTANTES: u32 = 0x3fff_c100;

const MSG_ENCENDER_ULV: u32 = 0x62;
const MSG_APAGAR_ULV: u32 = 0x63;
const MSG_ENCENDER_CAC: u32 = 0x53;
const MSG_APAGAR_CAC: u32 = 0x54;
const MSG_NIVELES_PERMITIDOS: u32 = 0x145;
const MSG_ENCENDER: u32 = 0x14e;
const MSG_APAGAR: u32 = 0x14f;
const MSG_MASCARA_UVD: u32 = 0x12d;
const MSG_ENCENDER_PUENTE: u32 = 0x140;
const MSG_APAGAR_PUENTE: u32 = 0x141;
const MSG_ENCENDER_UVD: u32 = 0x154;
const MSG_APAGAR_UVD: u32 = 0x155;
const MSG_ENCENDER_VCE: u32 = 0x15a;
const MSG_APAGAR_VCE: u32 = 0x15b;

/// Lo que el BIOS de video declara además de los niveles del motor.
pub struct Datos {
    uvd: Vec<Video>,
    vce: Vec<Video>,
    /// El reparto del puente norte está permitido.
    puente: bool,
    desvio_de_dfs: bool,
    kaveri: bool,
    /// La memoria va al reloj del estado más rápido del puente.
    memoria_rapida: bool,
}

impl Datos {
    pub fn leer(atom: &Atom, chip: Chip, fabricante_de_la_placa: u16) -> Result<Datos, Fallo> {
        let extendida = pplib::leer(atom)?;
        let t = atom.tabla_datos(INTEGRATED_SYSTEM_INFO).map_err(|e| Fallo::protocolo(format!("BIOS de video: {}", e.texto)))?;
        if t.contenido != 8 {
            return Err(Fallo::protocolo(format!("IntegratedSystemInfo en la revisión {}", t.contenido)));
        }
        let leer = |en: usize| Imagen(t.bytes).u32(en).map_err(|e| Fallo::protocolo(format!("IntegratedSystemInfo: {}", e.texto)));
        // Relojes entre 50 MHz y 1 GHz; UVD necesita además el DCLK.
        let creible = |khz10: u32| (5_000..=100_000).contains(&khz10);
        Ok(Datos {
            uvd: extendida.uvd.into_iter().filter(|v| creible(v.a) && creible(v.b)).take(MAXIMO_DE_VIDEO).collect(),
            vce: extendida.vce.into_iter().filter(|v| creible(v.a)).take(MAXIMO_DE_VIDEO).collect(),
            puente: leer(CONFIGURACION)? & CON_REPARTO_DEL_PUENTE != 0 && fabricante_de_la_placa != ASROCK,
            desvio_de_dfs: leer(CAPACIDADES_GRAFICAS)? & CON_DESVIO_DE_DFS != 0,
            kaveri: chip == Chip::Kaveri,
            memoria_rapida: leer(RELOJ_DE_MEMORIA_AL_ARRANCAR)? >= leer(MEMORIA_DEL_ULTIMO_ESTADO)?,
        })
    }

    /// Si el nivel del motor deja lento el puente norte (`GnbSlow`): siempre,
    /// salvo en Kabini y Mullins con reparto del puente, que lo apuran en los
    /// niveles 1 a 4, o en todos con la memoria rápida.
    fn puente_lento(&self, nivel: usize) -> bool {
        self.kaveri || !self.puente || (!self.memoria_rapida && !(1..=4).contains(&nivel))
    }

    /// Cómo se salta el divisor el reloj, para los que se pueden.
    fn desvio(&self, khz10: u32) -> u8 {
        if !self.desvio_de_dfs {
            return 0;
        }
        [(40_000u32, 3), (30_000, 2), (20_000, 7), (15_000, 6), (10_000, 8)]
            .into_iter()
            .find(|&(k, _)| khz10.abs_diff(k) < 200)
            .map_or(0, |(_, codigo)| codigo)
    }

    /// Escribe las tablas de UVD y VCE en la tabla del SMC. Los voltajes van
    /// como los da PowerPlay.
    fn subir_video(&self, mmio: &Mmio, ordenes: &mut Ordenes, dpm: u32) -> Result<(), Fallo> {
        let mut uvd = Tabla::de(MAXIMO_DE_VIDEO * LARGO_UVD);
        for (i, v) in self.uvd.iter().enumerate() {
            let en = i * LARGO_UVD;
            uvd.p32(en, v.a);
            uvd.p32(en + 4, v.b);
            uvd.p16(en + 8, v.mv);
            uvd.p8(en + 10, ordenes.divisor_del_reparto(mmio, v.a)?);
            uvd.p8(en + 11, ordenes.divisor_del_reparto(mmio, v.b)?);
            uvd.p8(en + 12, self.desvio(v.a));
            uvd.p8(en + 13, self.desvio(v.b));
        }
        let mut vce = Tabla::de(MAXIMO_DE_VIDEO * LARGO_VCE);
        for (i, v) in self.vce.iter().enumerate() {
            let en = i * LARGO_VCE;
            vce.p32(en, v.a);
            vce.p16(en + 4, v.mv);
            vce.p8(en + 6, ordenes.divisor_del_reparto(mmio, v.a)?);
            vce.p8(en + 7, self.desvio(v.a));
        }
        for (cuantos, cuantos_en, arranque, intervalo, tabla_en, tabla) in [
            (self.uvd.len(), CUANTOS_UVD, ARRANQUE_UVD, INTERVALO_UVD, NIVELES_UVD, &uvd),
            (self.vce.len(), CUANTOS_VCE, ARRANQUE_VCE, INTERVALO_VCE, NIVELES_VCE, &vce),
        ] {
            if cuantos == 0 {
                continue;
            }
            smc::escribir(mmio, dpm + cuantos_en, &[cuantos as u8])?;
            smc::escribir(mmio, dpm + intervalo, &[1])?;
            smc::escribir(mmio, dpm + tabla_en, &tabla.0)?;
            smc::escribir(mmio, dpm + arranque, &[cuantos as u8 - 1])?;
        }
        Ok(())
    }
}

pub struct Kv {
    /// El nivel más alto que hay.
    pub maximo: u32,
    uvd: bool,
    vce: bool,
    puente: bool,
}

impl Kv {
    pub fn encender(
        tablas: &Tablas,
        datos: Option<&Datos>,
        motor_khz: u32,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
    ) -> Result<Kv, Fallo> {
        let niveles = &tablas.dependencia[..tablas.dependencia.len().min(MAXIMO)];
        if niveles.is_empty() {
            return Err(Fallo::protocolo("PowerPlay no trae la tabla de voltaje por reloj"));
        }
        let arranque = niveles.iter().rposition(|n| n.khz10 <= motor_khz / 10).unwrap_or(0);
        let mut tabla = Tabla::de(MAXIMO * LARGO_DE_NIVEL);
        for (i, n) in niveles.iter().enumerate() {
            // En las integradas la tabla da un VID; 6200 - 25 × VID son cuartos de milivoltio.
            let voltaje = 6200u32
                .checked_sub(u32::from(n.mv).saturating_mul(25))
                .filter(|v| (2000..=6200).contains(v))
                .ok_or_else(|| Fallo::protocolo(format!("PowerPlay da el VID imposible {}", n.mv)))?;
            if n.khz10 == 0 {
                return Err(Fallo::protocolo("PowerPlay da un nivel sin reloj"));
            }
            let divisor = ordenes.divisor_del_reparto(mmio, n.khz10)?;
            let en = i * LARGO_DE_NIVEL;
            tabla.p32(en, voltaje);
            tabla.p32(en + 4, n.khz10);
            tabla.p16(en + 10, ACTIVIDAD);
            tabla.p8(en + 13, u8::from(datos.is_none_or(|d| d.puente_lento(i))));
            tabla.p8(en + 15, divisor);
            tabla.p8(en + 16, u8::from(i + 1 == niveles.len()));
            tabla.p8(en + 17, u8::from(i == arranque));
            tabla.p8(en + 18, 1);
        }
        let dpm = smc::puntero(mmio, CABECERA_TABLA)?;
        mmio.cambiar(SMC_IND_ACCESS_CNTL, AVANZA_0, 0);
        smc::escribir(mmio, dpm + NIVELES, &tabla.0)?;
        smc::escribir(mmio, dpm + CUANTOS_NIVELES, &[niveles.len() as u8])?;
        mmio.escribir_smc(VOTOS, VOTANTES);
        let control = mmio.leer_smc(SCLK_PWRMGT_CNTL);
        mmio.escribir_smc(SCLK_PWRMGT_CNTL, control & !REINICIAR_CUENTAS | REPARTO_DINAMICO);
        smc::escribir(mmio, dpm + INTERVALO, &[1])?;
        smc::escribir(mmio, dpm + FRENO_TERMICO, &[1])?;
        smc::escribir(mmio, dpm + CAMBIO_DE_VOLTAJE, &[1])?;
        smc::escribir(mmio, dpm + NIVEL_ARRANQUE, &[arranque as u8])?;
        if let Some(d) = datos {
            d.subir_video(mmio, ordenes, dpm)?;
            if d.puente && d.kaveri {
                mmio.escribir_smc(NB_DPM_CONFIG_1, SIN_EL_ESTADO_LENTO);
            }
        }
        let kv = Kv {
            maximo: niveles.len() as u32 - 1,
            uvd: datos.is_some_and(|d| !d.uvd.is_empty()),
            vce: datos.is_some_and(|d| !d.vce.is_empty()),
            puente: datos.is_some_and(|d| d.puente),
        };
        let niveles_de_uvd = datos.map_or(0, |d| d.uvd.len());
        let encender = || -> Result<(), Fallo> {
            smc::mensaje(mmio, MSG_ENCENDER_ULV, 0)?;
            let global = mmio.leer_smc(GENERAL_PWRMGT);
            mmio.escribir_smc(GENERAL_PWRMGT, global | REPARTO_GLOBAL);
            smc::mensaje(mmio, MSG_ENCENDER, 0)?;
            smc::mensaje(mmio, MSG_ENCENDER_CAC, 0)?;
            if kv.puente {
                smc::mensaje(mmio, MSG_ENCENDER_PUENTE, 0)?;
            }
            if kv.uvd {
                smc::mensaje(mmio, MSG_MASCARA_UVD, (1u32 << niveles_de_uvd.min(MAXIMO_DE_VIDEO)) - 1)?;
                smc::mensaje(mmio, MSG_ENCENDER_UVD, 0)?;
            }
            if kv.vce {
                smc::mensaje(mmio, MSG_ENCENDER_VCE, 0)?;
            }
            Ok(())
        };
        if let Err(f) = encender() {
            let _ = kv.apagar(mmio);
            return Err(f);
        }
        Ok(kv)
    }

    /// Permite los niveles de `desde` a `hasta`.
    pub fn limitar(&self, mmio: &Mmio, desde: u32, hasta: u32) -> Result<(), Fallo> {
        let (desde, hasta) = (desde.min(self.maximo), hasta.min(self.maximo));
        let mascara = (desde..=hasta).fold(0u32, |m, n| m | 1 << n);
        smc::mensaje(mmio, MSG_NIVELES_PERMITIDOS, mascara).map(drop)
    }

    pub fn apagar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        let mut bloques = Ok(());
        for (encendido, mensaje) in
            [(self.uvd, MSG_APAGAR_UVD), (self.vce, MSG_APAGAR_VCE), (self.puente, MSG_APAGAR_PUENTE)]
        {
            if encendido {
                bloques = bloques.and(smc::mensaje(mmio, mensaje, 0).map(drop));
            }
        }
        let cac = smc::mensaje(mmio, MSG_APAGAR_CAC, 0);
        mmio.escribir_smc(VOTOS, 0);
        let reparto = smc::mensaje(mmio, MSG_APAGAR, 0);
        let ulv = smc::mensaje(mmio, MSG_APAGAR_ULV, 0);
        let control = mmio.leer_smc(SCLK_PWRMGT_CNTL);
        mmio.escribir_smc(SCLK_PWRMGT_CNTL, control | REINICIAR_CUENTAS);
        bloques.and(cac.and(reparto).and(ulv).map(drop))
    }
}
