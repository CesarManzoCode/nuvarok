//! La potencia de envío, gobernada por programa: se atenúa en la banda base y
//! en la radio, y se corrige cada tanto según lo que mide el detector de
//! potencia (TSSI) sobre las tramas que van saliendo.

use alloc::format;

use controlador::Fallo;

use crate::d11::{D11, FISICA_0, anfitrion, shm};
use crate::sprom::placa_con;

use super::tablas::TSSI_A_DBM;
use super::{FABRICANTE_BROADCOM, FisicaG, ITSSI, PLACA_BCM4309G, PLACA_BU4306, PlacaG, DACCTL};

/// Los dos bytes de cada par de medidas sin medir.
const SIN_MEDIDA: u16 = 0x7F7F;
const CONTROL_MEZCLADOR: u8 = 0x10;
const CONTROL_PA_2DB: u8 = 0x20;
const ATENUACION_BB_MAXIMA: i32 = 8;
const ATENUACION_RF_MAXIMA: i32 = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Atenuacion {
    pub bb: u8,
    pub rf: u8,
    pub mezclador: bool,
}

pub(super) struct Tssi {
    /// Cuartos de dBm para cada lectura.
    a_dbm: [i8; 64],
    reposo_de_placa: i32,
    /// Lo que mide sin transmitir; 0 mientras no se mida.
    reposo: i32,
}

/// División que redondea al entero más cercano cuando el dividendo no es
/// negativo.
fn redondeada(n: i64, d: i64) -> i64 {
    if n < 0 { n / d } else { (n + d / 2) / d }
}

impl Tssi {
    /// La curva sale de los tres coeficientes del amplificador, si la placa los
    /// trae.
    pub fn de(p: &PlacaG) -> Result<Tssi, Fallo> {
        let [b0, b1, b2] = p.pa;
        if p.pa.iter().any(|&c| c == 0 || c == -1) {
            return Ok(Tssi { a_dbm: TSSI_A_DBM, reposo_de_placa: 52, reposo: 0 });
        }
        let mut a_dbm = [0i8; 64];
        for (i, v) in a_dbm.iter_mut().enumerate() {
            let i = i as i64;
            let m1 = redondeada(16 * i64::from(b0) + i * i64::from(b1), 32);
            let m2 = redondeada(32768 + i * i64::from(b2), 256).max(1);
            let mut f = 256i64;
            let mut vueltas = 0;
            loop {
                if vueltas > 15 {
                    return Err(Fallo::protocolo(format!("los coeficientes del amplificador ({b0}, {b1}, {b2}) no dan curva")));
                }
                let q = redondeada(f * 4096 - redondeada(m2 * f, 16) * f, 2048);
                let delta = (q - f).abs();
                f = q;
                vueltas += 1;
                if delta < 2 {
                    break;
                }
            }
            *v = redondeada(m1 * f, 8192).clamp(-127, 127) as i8;
        }
        let reposo_de_placa = if p.tssi_reposo != 0 && p.tssi_reposo != -1 { i32::from(p.tssi_reposo) } else { 62 };
        Ok(Tssi { a_dbm, reposo_de_placa, reposo: 0 })
    }

    pub fn olvidar(&mut self) {
        self.reposo = 0;
    }
}

impl FisicaG {
    pub(super) fn atenuacion_de_partida(&self) -> Atenuacion {
        let bb = if self.radio_rev < 6 { 0 } else { 2 };
        let p = &self.placa;
        let broadcom = p.fabricante == FABRICANTE_BROADCOM;
        let bcm4309 = broadcom && p.modelo == PLACA_BCM4309G;
        let bu4306 = broadcom && p.modelo == PLACA_BU4306;
        let rf = if bcm4309 && p.revision < 0x43 {
            2
        } else if bcm4309 && p.revision < 0x51 {
            3
        } else {
            match self.radio_rev {
                0 => 5,
                1 => {
                    if (bcm4309 && p.revision >= 30) || bu4306 {
                        3
                    } else {
                        1
                    }
                }
                2 => {
                    if bcm4309 && p.revision >= 30 {
                        3
                    } else if bu4306 {
                        5
                    } else if p.chip == 0x4320 {
                        4
                    } else {
                        3
                    }
                }
                4 | 5 => 1,
                8 => 10,
                _ => 5,
            }
        };
        Atenuacion { bb, rf, mezclador: self.radio_rev == 8 }
    }

    pub(super) fn atenuar_banda_base(&self, d: &D11, v: u8) {
        let v = u16::from(v);
        if self.analog == 0 {
            d.ms16(FISICA_0, 0xFFF0, v);
        } else if self.analog > 1 {
            d.fis_ms(DACCTL, 0xFFC3, v << 2);
        } else {
            d.fis_ms(DACCTL, 0xFF87, v << 3);
        }
    }

    /// Pone la atenuación y su control del mezclador, con la corrección de
    /// oscilador que le toca.
    pub(super) fn poner_atenuacion(&mut self, d: &D11, a: Atenuacion, control: u8) -> Result<(), Fallo> {
        self.control_tx = control;
        self.atenuacion = Atenuacion { mezclador: control & CONTROL_MEZCLADOR != 0, ..a };
        let (sesgo, magnitud) = self.oscilador.sesgo();
        self.atenuar_banda_base(d, a.bb);
        d.escribir_compartida(shm::ATENUACION_RF, u16::from(a.rf));
        let rf = u16::from(a.rf & 0x0F);
        let control = u16::from(control & 0x70);
        if self.radio_rev == 8 {
            d.pon_rad(0x0043, rf | control);
        } else {
            d.rad_ms(0x0043, 0xFFF0, rf);
            d.rad_ms(0x0052, !0x0070, control);
        }
        if self.magnifica_envio() {
            d.pon_rad(0x0052, magnitud | sesgo);
        } else {
            d.rad_ms(0x0052, 0xFFF0, sesgo & 0x000F);
        }
        self.aplicar_oscilador(d)
    }

    /// Mide la lectura del detector en reposo: sin ella no se corrige nada.
    pub(super) fn iniciar_potencia(&mut self, d: &D11) -> Result<(), Fallo> {
        if self.placa.fabricante == FABRICANTE_BROADCOM && self.placa.modelo == PLACA_BU4306 {
            return Ok(());
        }
        d.pon_fis(0x0028, 0x8018);
        d.ms16(FISICA_0, 0xFFDF, 0);
        if !self.gmode {
            return Ok(());
        }
        // Sin el control de potencia del chip.
        d.pon_fis(0x047A, 0xC111);
        if self.tssi.reposo == 0 {
            if self.analog == 0 {
                d.rad_ms(0x0076, 0x00F7, 0x0084);
                self.trama_de_prueba(d);
                self.tssi.reposo = i32::from(d.fis(ITSSI));
                d.rad_y(0x0076, 0xFF7B);
            } else {
                let (antes, control) = (self.atenuacion, self.control_tx);
                let de_reposo = if self.radio_rev == 8 {
                    Atenuacion { bb: 11, rf: 15, mezclador: true }
                } else {
                    Atenuacion { bb: 11, rf: 9, mezclador: false }
                };
                self.poner_atenuacion(d, de_reposo, 0)?;
                self.trama_de_prueba(d);
                self.tssi.reposo = i32::from(d.fis(ITSSI));
                self.poner_atenuacion(d, antes, control)?;
            }
        }
        d.bandera(0x0080_0000, false);
        for i in [shm::TSSI_CCK, shm::TSSI_CCK + 2, shm::TSSI_OFDM_G, shm::TSSI_OFDM_G + 2] {
            d.escribir_compartida(i, SIN_MEDIDA);
        }
        Ok(())
    }

    /// El promedio de las cuatro últimas medidas en `donde`, si están las cuatro.
    fn medida(d: &D11, donde: u16, ofdm: bool) -> Option<u32> {
        let (bajas, altas) = (d.leer_compartida(donde), d.leer_compartida(donde + 2));
        let mut v = [bajas & 0xFF, bajas >> 8, altas & 0xFF, altas >> 8];
        if v.iter().any(|&x| x == 0 || x == 0x7F) {
            return None;
        }
        d.escribir_compartida(donde, SIN_MEDIDA);
        d.escribir_compartida(donde + 2, SIN_MEDIDA);
        if ofdm {
            for x in &mut v {
                *x = (*x + 32) & 0x3F;
            }
        }
        let mut promedio = v.iter().map(|&x| u32::from(x)).sum::<u32>().wrapping_add(2) / 4;
        if ofdm && d.banderas() & anfitrion::SUBIR_CCK != 0 {
            promedio = promedio.saturating_sub(13);
        }
        Some(promedio)
    }

    /// La potencia máxima de la placa en cuartos de dBm.
    fn tope(&self) -> i32 {
        let mut t = i32::from(self.placa.potencia_maxima);
        if self.con(placa_con::AMPLIFICADOR) {
            t -= 3;
        }
        // Una SPROM disparatada no puede pedir 30 dBm o más.
        if !(1..120).contains(&t) { 80 } else { t }
    }

    /// Acerca la potencia a la pedida (en dBm; sin pedido, la de la placa).
    pub fn ajustar_potencia(&mut self, d: &D11, deseada: Option<i8>) -> Result<(), Fallo> {
        if !self.encendida || self.tssi.reposo == 0 {
            return Ok(());
        }
        let cck = Self::medida(d, shm::TSSI_CCK, false);
        let ofdm = Self::medida(d, shm::TSSI_OFDM_G, true);
        let mut medido = match (cck, ofdm) {
            (Some(a), Some(b)) => (a + b) / 2,
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => return Ok(()),
        };
        if let Some(antes) = self.tssi_medio {
            medido = (medido + u32::from(antes)) / 2;
        }
        self.tssi_medio = Some(medido.min(0x3F) as u8);
        let i = (self.tssi.reposo_de_placa - self.tssi.reposo + medido as i32).clamp(0, 0x3F);
        let estimada = i32::from(self.tssi.a_dbm[i as usize]);
        let tope = self.tope();
        let pedida = deseada.map_or(tope, |p| (i32::from(p) * 4).clamp(0, tope));
        let falta = pedida - estimada;
        let rf = -((falta + 7) / 8);
        let bb = -(falta / 2) - 4 * rf;
        if rf == 0 && bb == 0 {
            return Ok(());
        }
        self.delta = (bb, rf);
        self.corregir(d)
    }

    fn corregir(&mut self, d: &D11) -> Result<(), Fallo> {
        let mut bb = i32::from(self.atenuacion.bb) + self.delta.0;
        let mut rf = i32::from(self.atenuacion.rf) + self.delta.1;
        a_su_rango(&mut bb, &mut rf);
        let mut control = self.control_tx;
        if self.radio_rev == 2 {
            if rf <= 1 {
                if control == 0 {
                    control = CONTROL_PA_2DB | CONTROL_MEZCLADOR;
                    rf += 2;
                    bb += 2;
                } else if self.con(placa_con::AMPLIFICADOR) {
                    bb += 4 * (rf - 2);
                    rf = 2;
                }
            } else if rf > 4 && control != 0 {
                control = 0;
                if bb < 3 {
                    rf -= 3;
                    bb += 2;
                } else {
                    rf -= 2;
                    bb -= 2;
                }
            }
        }
        a_su_rango(&mut bb, &mut rf);
        let a = Atenuacion { bb: bb as u8, rf: rf as u8, mezclador: control & CONTROL_MEZCLADOR != 0 };
        d.detener()?;
        let r = self.poner_atenuacion(d, a, control);
        d.soltar();
        r
    }
}

/// Lleva el par a los rangos válidos cambiando cuatro pasos de banda base por
/// uno de radio.
fn a_su_rango(bb: &mut i32, rf: &mut i32) {
    for _ in 0..16 {
        if (*rf > ATENUACION_RF_MAXIMA && *bb > ATENUACION_BB_MAXIMA - 4)
            || (*rf < 0 && *bb < 4)
            || (*bb > ATENUACION_BB_MAXIMA && *rf > ATENUACION_RF_MAXIMA - 1)
            || (*bb < 0 && *rf < 1)
        {
            break;
        }
        if *bb > ATENUACION_BB_MAXIMA {
            *bb -= 4;
            *rf += 1;
        } else if *bb < 0 {
            *bb += 4;
            *rf -= 1;
        } else if *rf > ATENUACION_RF_MAXIMA {
            *rf -= 1;
            *bb += 4;
        } else if *rf < 0 {
            *rf += 1;
            *bb -= 4;
        } else {
            break;
        }
    }
    *rf = (*rf).clamp(0, ATENUACION_RF_MAXIMA);
    *bb = (*bb).clamp(0, ATENUACION_BB_MAXIMA);
}
