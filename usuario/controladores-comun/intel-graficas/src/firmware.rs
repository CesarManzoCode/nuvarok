//! Lo que dejó encendido el firmware, leído de los registros sin tocar nada.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::{Colorimetria, MezclaPlano, Modo, TipoConector, TipoSenal};
use controlador::fallo::Fallo;
use controlador::modulo::Diario;
use pantalla::canal_aux;
use pantalla::enlace::{Enlace, Velocidad};

use crate::enchufe::Enchufe;
use crate::estado::{Pantalla, PlanoPuesto};
use crate::marcas::{self, PLANOS};
use crate::memoria::Gestor;
use crate::planos::{self, Plano};
use crate::salida::{self, Senalizacion};
use crate::salidas::Hw;
use crate::tiempos;

const CUR_CTL: u32 = 0x70080;
const CUR_BASE: u32 = 0x70084;
const ENLACE_M: u32 = 0x40;
const ENLACE_N: u32 = 0x44;

/// El reloj de enlace que explica el M/N programado, entre los que existen.
fn enlace_de(hw: &Hw, trans: u32, carriles: u8, pixel_khz: u32) -> Option<Enlace> {
    let (m, n) = (hw.mmio.leer(trans + ENLACE_M), hw.mmio.leer(trans + ENLACE_N));
    if m == 0 {
        return None;
    }
    let medido = u64::from(pixel_khz) * u64::from(n & 0xff_ffff) / u64::from(m & 0xff_ffff).max(1);
    let normas = [162_000u64, 216_000, 243_000, 270_000, 324_000, 432_000, 540_000, 675_000, 810_000];
    let cerca = normas.iter().copied().min_by_key(|v| v.abs_diff(medido))?;
    (cerca.abs_diff(medido) <= cerca / 100)
        .then_some(Enlace { carriles, velocidad: Velocidad { simbolo_khz: cerca as u32, indice: None }, fec: false })
}

// Autorrefresco del panel (PSR, PSR2 y Panel Replay), desde la base del
// transcodificador.
const PSR_CTL: u32 = 0x800;
const PSR_ESTADO: u32 = 0x840;
const PSR2_CTL: u32 = 0x900;
const PSR2_ESTADO: u32 = 0x940;
const DP2_CTL: u32 = 0xa0;
const PSR_ENCENDIDO: u32 = 1 << 31;
const PANEL_REPLAY: u32 = 1 << 30;
const DPCD_ALPM: u32 = 0x116;
const DPCD_PSR: u32 = 0x170;

/// Si el firmware dejó el panel refrescándose solo, se quita: el controlador no
/// le avisa de lo que se dibuja y la imagen se quedaría quieta. Dice qué había.
fn sin_autorrefresco(hw: &Hw, trans: u32, enchufe: &Enchufe) -> Result<Option<String>, Fallo> {
    let (m, chip) = (&hw.mmio, &hw.chip);
    // Antes de Tiger Lake solo lo tiene el transcodificador del panel.
    if !chip.transcodificador_nuevo() && trans != tiempos::TRANS_EDP {
        return Ok(None);
    }
    let que;
    if chip.pantalla >= 14 && m.leer(trans + DP2_CTL) & PANEL_REPLAY != 0 {
        m.cambiar(trans + DP2_CTL, PANEL_REPLAY, 0);
        m.esperar("Panel Replay no sale", trans + PSR2_ESTADO, 0xf << 28, 0, 2_000_000)?;
        que = "Panel Replay";
    } else if m.leer(trans + PSR2_CTL) & PSR_ENCENDIDO != 0 {
        m.cambiar(trans + PSR2_CTL, PSR_ENCENDIDO, 0);
        m.esperar("PSR2 no sale", trans + PSR2_ESTADO, 0xf << 28, 0, 2_000_000)?;
        que = "PSR2";
    } else if m.leer(trans + PSR_CTL) & PSR_ENCENDIDO != 0 {
        m.cambiar(trans + PSR_CTL, PSR_ENCENDIDO, 0);
        m.esperar("PSR no sale", trans + PSR_ESTADO, 0x7 << 29, 0, 2_000_000)?;
        que = "PSR";
    } else {
        return Ok(None);
    }
    // Y en el panel.
    if let Some(r) = enchufe.con_aux(m, |a| canal_aux::escribir(a, DPCD_PSR, &[0]).and_then(|()| canal_aux::escribir(a, DPCD_ALPM, &[0]))) {
        r?;
    }
    Ok(Some(format!("el firmware dejó {que}: apagado")))
}

/// Las pantallas encendidas. Aparta de la GGTT lo que están mostrando y agrega
/// a `enchufes` el puerto que no figurara.
pub fn leer(hw: &mut Hw, gestor: &mut Gestor, enchufes: &mut Vec<Enchufe>, diario: &mut Diario) -> Vec<Pantalla> {
    let chip = hw.chip;
    let mut candidatos: Vec<u32> = (0..chip.tuberias).map(tiempos::trans).collect();
    if !chip.transcodificador_nuevo() {
        candidatos.push(tiempos::TRANS_EDP);
    }
    let mut lista: Vec<Pantalla> = Vec::new();
    for trans in candidatos {
        let m = &hw.mmio;
        if !tiempos::encendido(m, trans) {
            continue;
        }
        let Some(f) = salida::leer_funcion(m, &chip, trans) else { continue };
        let tuberia = match crate::salidas::numero(trans) {
            Some(n) => n,
            None => f.tuberia_edp,
        };
        let mut modo: Modo = tiempos::leer(m, trans);
        modo.h_positivo = f.h_positivo;
        modo.v_positivo = f.v_positivo;
        match tiempos::medir_milihertz(m, tuberia) {
            Ok(mhz) => {
                modo.reloj_khz = (u64::from(mhz) * u64::from(modo.h_total) * u64::from(modo.v_total) / 1_000_000) as u32;
            }
            Err(e) => {
                diario.avisar(format!("FALLO al medir la tubería {tuberia}: {e}"));
                continue;
            }
        }
        let conector = match enchufes.iter().position(|e| e.puerto == f.puerto) {
            Some(i) => i,
            None => {
                let tipo = match f.senal {
                    Senalizacion::Hdmi => TipoConector::Hdmi,
                    Senalizacion::Dvi => TipoConector::Dvi,
                    _ if f.puerto == 0 && !chip.discreta => TipoConector::Edp,
                    _ => TipoConector::DisplayPort,
                };
                let aux = matches!(f.senal, Senalizacion::DisplayPort | Senalizacion::DisplayPortMst | Senalizacion::DisplayPortUhbr).then_some(f.puerto);
                enchufes.push(Enchufe { puerto: f.puerto, tipo, canal_aux: aux, par_gmbus: None, tbt: false, pantalla: chip.pantalla });
                enchufes.len() - 1
            }
        };
        let senal = match f.senal {
            Senalizacion::Hdmi => TipoSenal::Hdmi,
            Senalizacion::Dvi => TipoSenal::Dvi,
            _ if enchufes[conector].tipo == TipoConector::Edp => TipoSenal::Panel,
            _ => TipoSenal::DisplayPort,
        };
        // El tipo del conector es el de lo que está saliendo por él.
        enchufes[conector].tipo = match senal {
            TipoSenal::Panel => TipoConector::Edp,
            TipoSenal::DisplayPort => TipoConector::DisplayPort,
            TipoSenal::Dvi if enchufes[conector].tipo == TipoConector::Dvi => TipoConector::Dvi,
            _ => TipoConector::Hdmi,
        };
        // De un enlace 128b/132b del firmware no se deduce cómo quedó: se vuelve
        // a entrenar en el primer cambio.
        let enlace = (matches!(senal, TipoSenal::DisplayPort | TipoSenal::Panel) && f.senal != Senalizacion::DisplayPortUhbr)
            .then(|| enlace_de(hw, trans, f.carriles, modo.reloj_khz))
            .flatten();

        if matches!(senal, TipoSenal::DisplayPort | TipoSenal::Panel) {
            match sin_autorrefresco(hw, trans, &enchufes[conector]) {
                Ok(Some(nota)) => diario.anotar(format!("tubería {tuberia}: {nota}")),
                Ok(None) => {}
                Err(e) => diario.avisar(format!("FALLO al quitar el autorrefresco de la tubería {tuberia}: {e}")),
            }
        }

        let m = &hw.mmio;
        let mut primario = None;
        for n in 0..chip.planos(tuberia) as u8 {
            let Some((direccion, paso, ancho, alto, formato)) = planos::leer(m, tuberia, n) else { continue };
            gestor.reservar_encendida(m, direccion, u64::from(paso) * u64::from(alto));
            match formato {
                Some(formato) if n == 0 && paso != 0 => {
                    let plano = Plano { direccion, paso, formato, desde_x: 0, desde_y: 0, x: 0, y: 0, ancho, alto, alfa: 255, mezcla: MezclaPlano::Ignorar, girado: false };
                    primario = Some(PlanoPuesto { bufer: None, plano });
                }
                _ => diario.avisar(format!("la tubería {tuberia} muestra un plano {n} del firmware que no se sabe describir (con mosaico o de otro formato)")),
            }
        }
        if m.leer(CUR_CTL + tiempos::tub(tuberia)) & 0x3f != 0 {
            gestor.reservar_encendida(m, u64::from(m.leer(CUR_BASE + tiempos::tub(tuberia)) & 0xffff_f000), 256 * 256 * 4);
        }
        let origen = tiempos::leer_origen(m, tuberia);
        let parte = marcas::parte_de(m, &chip, tuberia);
        diario.anotar(format!(
            "encendido por el firmware: tubería {tuberia}, puerto {}, {:?}, {}×{} a {} kHz, origen {}×{}",
            f.puerto, senal, modo.ancho, modo.alto, modo.reloj_khz, origen.0, origen.1
        ));
        lista.push(Pantalla {
            conector: conector as u32 + 1,
            puerto: f.puerto,
            tuberia,
            trans,
            senal,
            modo,
            origen,
            primario,
            superpuestos: [None; PLANOS - 1],
            puntero: None,
            puntero_en: (0, 0),
            gama: None,
            matriz: None,
            bits: if f.bits == 10 { 10 } else { 8 },
            colorimetria: Colorimetria::Normal,
            hdr: None,
            variable: None,
            parte,
            enlace,
            mst: None,
            dsc: None,
            autorrefresco: None,
            en_negro: false,
        });
    }
    // La principal primero: el panel si está.
    lista.sort_by_key(|p| (p.senal != TipoSenal::Panel, p.tuberia));
    lista
}
