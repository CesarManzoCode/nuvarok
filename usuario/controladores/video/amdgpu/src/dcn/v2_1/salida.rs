//! Una salida: los tiempos (OTG), el ajuste final de los píxeles (OPP), el
//! codificador (DIG) y el transmisor. Aquí vive el orden de encender y apagar.

use alloc::vec::Vec;
use core::cell::Cell;

use super::calculo::{Sincronia, Tiempos};
use super::comprimir::{self, Compresion};
use super::conector::Conexion;
use super::dp::{self, Enlace};
use super::flujo;
use super::frl;
use super::hpo::{self, Alto};
use super::red::Flujo;
use super::registros::*;
use super::relojes;
use super::{doce, uno};
use crate::atom::{AccionCodificador, AccionTransmisor, Atom, Codificador, ModoSenal, RelojPixel, TipoConector, Transmisor};
use pantalla::edid::Edid;
use pantalla::infoframe;
use controlador::familias::video::{Codificacion, Colorimetria, MetadatosHdr};
use crate::interfaz::{Falla, Modo, R};

/// Por encima de este reloj HDMI va aleatorizado y con el reloj a un cuarto.
pub const HDMI_RAPIDO_KHZ: u32 = 340_000;
/// Plazo de cualquier espera de cuadro: cinco cuadros del modo más lento (20 Hz).
pub const PLAZO_CUADRO_US: u64 = 250_000;
/// Cuánto antes de lo previsto se despierta para seguir mirando el contador: el
/// sueño puede volver algo tarde.
const MARGEN_NS: u64 = 600_000;
/// Más separadas que esto, dos lecturas no dicen cuándo empezó el cuadro.
const SEGUIDAS_NS: u64 = 200_000;
/// La señal con que AMD prepara un transmisor que no es de panel: ninguna.
const SIN_SENAL: u8 = 15;
/// El divisor de la línea, como está en las que lo pueden llevar a mano.
const H_DIV: Sitio = Sitio(2, 0x1b2e, 0x80);
/// Pasados estos cuadros, el error del período acumulado ya no deja predecir.
const FASE_VIEJA: u32 = 120;

/// Cuándo se vio empezar un cuadro: con el período del modo dice cuánto falta
/// para cualquiera de los siguientes.
#[derive(Clone, Copy, Debug)]
pub struct Fase {
    cuadro: u32,
    ns: u64,
    periodo_ns: u64,
}

/// El codificador TMDS manda YCbCr 4:2:2 (bit de `DIG_FE`).
const TMDS_422: u32 = 1 << 28;
/// Cuántos relojes de flujo cuenta cada uno de DisplayPort (`DP_MN`): 4:2:0
/// pide el doble.
const DP_N_POR: u32 = 3 << 10;
const DP_N_POR_DOS: u32 = 1 << 10;

/// Matrices de RGB a YCbCr de rango limitado, por filas en el orden de los
/// canales de salida (Cr, Y, Cb) y con el desplazamiento al final (I-132).
const YCBCR_601: [u32; 12] = [0xe04, 0xf444, 0xfdb9, 0x1004, 0x831, 0x1016, 0x320, 0x201, 0xfb45, 0xf6b7, 0xe04, 0x1004];
const YCBCR_709: [u32; 12] = [0xe04, 0xf345, 0xfeb7, 0x1004, 0x5d3, 0x1399, 0x1fa, 0x201, 0xfcca, 0xf533, 0xe04, 0x1004];
const YCBCR_2020: [u32; 12] = [0xe04, 0xf31d, 0xfedf, 0x1004, 0x733, 0x1294, 0x1a0, 0x201, 0xfc16, 0xf5e6, 0xe04, 0x1004];
/// El negro de YCbCr como lo pinta el generador de fondo: croma y luma.
const NEGRO_CROMA: u32 = 0x1f4 << 6;
const NEGRO_LUMA: u32 = 0x40 << 6;

/// Cómo van los colores por el cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colores {
    /// Bits por color: 8, 10 o 12; 0, los que convenga.
    pub bits: u8,
    pub colorimetria: Colorimetria,
    pub hdr: Option<MetadatosHdr>,
    /// RGB o YCbCr con su muestreo; `Automatica` solo al pedirlos.
    pub codificacion: Codificacion,
}

impl Default for Colores {
    fn default() -> Colores {
        Colores { bits: 8, colorimetria: Colorimetria::Normal, hdr: None, codificacion: Codificacion::Rgb }
    }
}

impl Colores {
    pub fn es_ycbcr(&self) -> bool {
        matches!(self.codificacion, Codificacion::Ycc444 | Codificacion::Ycc422 | Codificacion::Ycc420)
    }

    pub fn es_420(&self) -> bool {
        self.codificacion == Codificacion::Ycc420
    }

    /// Los bits por punto de un flujo DisplayPort, en dieciseisavos.
    pub fn bpp_16(&self) -> u32 {
        u32::from(self.bits)
            * match self.codificacion {
                Codificacion::Ycc420 => 24,
                Codificacion::Ycc422 => 32,
                _ => 48,
            }
    }

    /// Los bits que suben el reloj TMDS: en 4:2:2 van siempre 12 por
    /// componente en el mismo reloj que 8 en RGB.
    pub fn bits_tmds(&self) -> u8 {
        if self.codificacion == Codificacion::Ycc422 { 8 } else { self.bits }
    }

    /// El reloj con que salen los puntos: en 4:2:0 van de a dos.
    pub fn reloj_pixel_khz(&self, reloj_khz: u32) -> u32 {
        if self.es_420() { reloj_khz / 2 } else { reloj_khz }
    }

    fn matriz(&self) -> Option<&'static [u32; 12]> {
        self.es_ycbcr().then_some(match self.colorimetria {
            Colorimetria::Bt601 => &YCBCR_601,
            Colorimetria::Bt2020 => &YCBCR_2020,
            _ => &YCBCR_709,
        })
    }
}

/// Los bloques y la señal de una salida.
#[derive(Clone, Debug)]
pub struct Camino {
    pub conexion: Conexion,
    pub otg: usize,
    pub opp: usize,
    /// Codificador que arma la señal; el transmisor es `conexion.fisico`.
    pub fe: usize,
    pub modo: Modo,
    pub hdmi: bool,
    /// Es DisplayPort; el enlace se conoce al entrenarlo.
    pub dp: bool,
    pub enlace: Option<Enlace>,
    /// La parte del enlace que usa, si lo comparte con otros monitores.
    pub mst: Option<Flujo>,
    /// Va comprimida: con qué compresor y qué parámetros.
    pub compresion: Option<Compresion>,
    pub colores: Colores,
    /// Va por la salida de alta velocidad en vez del codificador normal.
    pub alto: Option<Alto>,
}

impl Camino {
    pub fn senal(&self) -> ModoSenal {
        if let Some(Alto::Hdmi(_)) = self.alto {
            return ModoSenal::Frl;
        }
        match (self.dp, self.hdmi) {
            (true, _) if self.mst.is_some() => ModoSenal::DpMst,
            (true, _) => ModoSenal::Dp,
            (_, true) => ModoSenal::Hdmi,
            _ => ModoSenal::Dvi,
        }
    }

    /// El reloj del cable: en HDMI sube con los bits por color, y en HDMI 2.1
    /// es fijo; en DisplayPort y DVI se cuenta el de píxel.
    pub fn simbolo_khz(&self) -> u32 {
        if let Some(Alto::Hdmi(r)) = &self.alto {
            return r.caracter_khz();
        }
        let reloj = self.colores.reloj_pixel_khz(self.modo.reloj_khz);
        if self.senal() == ModoSenal::Hdmi { con_color(reloj, self.colores.bits_tmds()) } else { reloj }
    }

    /// Los bits por punto en el cable, en dieciseisavos, y si hay que corregir
    /// errores: un flujo comprimido no aguanta ninguno (un panel no lo pide).
    fn carga(&self) -> (u32, bool) {
        match &self.compresion {
            Some(x) => (u32::from(x.parametros.bpp_16), !self.conexion.es_panel()),
            None => (self.colores.bpp_16(), false),
        }
    }

    /// HDMI 2.0: aleatorizado y con el reloj a un cuarto.
    fn rapido(&self) -> bool {
        self.senal() == ModoSenal::Hdmi && self.simbolo_khz() > HDMI_RAPIDO_KHZ
    }
}

/// El reloj TMDS de un reloj de píxel con esos bits por color.
pub fn con_color(reloj_khz: u32, bits: u8) -> u32 {
    (u64::from(reloj_khz) * u64::from(bits.max(8)) / 8).min(u64::from(u32::MAX)) as u32
}

fn otg(r: u32, i: usize) -> u32 {
    inst(r, PASO_OTG, i)
}

pub fn encendida(p: Puerto, i: usize) -> bool {
    p.l(otg(OTG_CONTROL, i)) & OTG_ENCENDIDO_AHORA != 0
}

/// Los ajustes finales que una salida junta, de izquierda a derecha.
pub fn partes(p: Puerto, i: usize) -> Vec<usize> {
    if doce::es(p) {
        return alloc::vec![i];
    }
    let v = p.l(inst(OPTC_ORIGEN, PASO_ODM, i));
    // En la 3.0 caben cuatro, y en la 3.1.2 cambian de lugar.
    let (cuantas, desde, v) = match p.g.version {
        ver if ver >= (3, 1, 2) => (3, 16, p.lx(ORIGEN_CRUDO, 0, i)),
        ver if ver >= (3, 0, 0) => (3, 8, p.lx(ORIGEN_CRUDO, 0, i)),
        _ => (1, 8, v),
    };
    (0..=v & cuantas).map(|k| (v >> (desde + 4 * k) & 0xf) as usize).collect()
}

/// Deja un transmisor listo después de perder la energía.
pub fn iniciar_transmisor(p: Puerto, atom: &mut Atom, k: &Conexion) -> R<()> {
    atom.transmisor(
        p.regs,
        &Transmisor {
            phy: k.fisico as u8,
            accion: AccionTransmisor::Iniciar,
            modo_o_ajuste: if k.tipo == TipoConector::Edp { ModoSenal::Dp as u8 } else { SIN_SENAL },
            carriles: 4,
            reloj_simbolo_khz: 0,
            hpd: k.presencia.map_or(0, |h| h as u8 + 1),
            digs: 0,
            conector: k.objeto,
            hpo: 0,
        },
    )
}

/// Retiene los cambios de una salida para que entren juntos en un cuadro.
pub fn bloquear(p: Puerto, i: usize) -> R<()> {
    if doce::es(p) {
        doce::bloquear(p, i);
        return Ok(());
    }
    match p.g.cerrojo_de_salida() {
        Some(cerrojo) => p.cx(cerrojo, 0, i, 7 << 25, (i as u32) << 25),
        None => p.c(otg(OTG_GLOBAL0, i), 7 << 25, (i as u32) << 25),
    }
    p.e(otg(OTG_CERROJO, i), 1);
    p.espera("bloquear la salida", otg(OTG_CERROJO, i), 1 << 8, 1 << 8, 1_000).map(drop)
}

pub fn soltar(p: Puerto, i: usize) {
    if doce::es(p) {
        return doce::soltar(p, i);
    }
    p.e(otg(OTG_CERROJO, i), 0);
}

pub fn cuadros(p: Puerto, i: usize) -> u32 {
    p.l(otg(OTG_CUADROS, i)) & 0xff_ffff
}

/// Espera que empiecen `n` cuadros más.
pub fn esperar_cuadros(p: Puerto, i: usize, n: u32, plazo_us: u64) -> R<()> {
    let desde = cuadros(p, i);
    let mut pasado = 0;
    while cuadros(p, i).wrapping_sub(desde) & 0xff_ffff < n {
        if pasado >= plazo_us || !encendida(p, i) {
            return Err(sin_avanzar(p, i, n, pasado, desde));
        }
        p.pausa(50);
        pasado += 50;
    }
    Ok(())
}

fn sin_avanzar(p: Puerto, i: usize, n: u32, pasado: u64, desde: u32) -> Falla {
    falla!(
        "la salida {} no avanzó {} cuadros en {} us: contador {:#x} desde {:#x}, control {:#x}, posición {:#x}",
        i, n, pasado, cuadros(p, i), desde, p.l(otg(OTG_CONTROL, i)), p.l(otg(OTG_POSICION, i))
    )
}

/// Espera el cuadro siguiente durmiendo casi todo lo que falta, según la fase
/// vista antes; el último tramo, o todo si no hay fase, mirando el contador.
pub fn esperar_cuadro(p: Puerto, i: usize, periodo_ns: u64, fase: &Cell<Option<Fase>>, plazo_us: u64) -> R<()> {
    let inicio = p.ahora_ns();
    let desde = cuadros(p, i);
    if let Some(f) = fase.get().filter(|f| f.periodo_ns == periodo_ns) {
        let pasados = desde.wrapping_sub(f.cuadro) & 0xff_ffff;
        if pasados < FASE_VIEJA {
            let previsto = f.ns + u64::from(pasados + 1) * periodo_ns;
            // Nunca más de un cuadro: una fase mala no alarga la espera.
            let falta = previsto.saturating_sub(inicio).min(periodo_ns);
            if falta > MARGEN_NS {
                p.dormir((falta - MARGEN_NS) / 1_000);
            }
        }
    }
    let mut antes = inicio;
    loop {
        let cuadro = cuadros(p, i);
        let ahora = p.ahora_ns();
        if cuadro != desde {
            // Si se durmió de más no se sabe cuándo empezó: la próxima vez se
            // mira el cuadro entero.
            let visto = ahora.saturating_sub(antes) < SEGUIDAS_NS;
            fase.set(visto.then_some(Fase { cuadro, ns: ahora, periodo_ns }));
            return Ok(());
        }
        let pasado = ahora.saturating_sub(inicio) / 1_000;
        if pasado >= plazo_us || !encendida(p, i) {
            return Err(sin_avanzar(p, i, 1, pasado, desde));
        }
        antes = ahora;
        p.descansar(pasado);
    }
}

/// `de_a_dos`: cada reloj de los tiempos lleva dos puntos (4:2:0).
fn tiempos(p: Puerto, i: usize, m: &Modo, t: &Tiempos, dp: bool, de_a_dos: bool) {
    let o = |r| otg(r, i);
    p.e(o(OTG_H_TOTAL), t.h_total - 1);
    p.e(o(OTG_H_BORRADO), t.h_borrado | t.h_activo << 16);
    p.e(o(OTG_H_SINC), t.h_sinc << 16);
    p.c(o(OTG_H_SINC_POL), 1, u32::from(!m.h_positivo));
    p.c(o(OTG_H_DIV), 1, u32::from(de_a_dos));
    for r in [OTG_V_TOTAL, OTG_V_TOTAL_MIN, OTG_V_TOTAL_MAX] {
        p.e(o(r), t.v_total - 1);
    }
    p.e(o(OTG_V_TOTAL_CONTROL), 0);
    if let Some(paro) = p.g.propio(|x| x.paro_v) {
        p.ex(paro, 0, i, t.v_total - 1);
        p.ex(paro, 1, i, 0);
    }
    p.e(o(OTG_V_BORRADO), t.v_borrado | t.v_activo << 16);
    p.e(o(OTG_V_SINC), t.v_sinc << 16);
    p.c(o(OTG_V_SINC_POL), 1, u32::from(!m.v_positivo));
    p.c(o(OTG_ENTRELAZADO), 1, 0);
    p.c(o(OTG_CONTROL), 1 << 12 | 1 << 13, u32::from(dp) << 12);
    p.c(o(OTG_BORRAR), 1 << 8 | 1 << 16, 0);
}

/// Cuándo se toman los cambios y se empieza a leer, dentro del blanqueo.
pub fn sincronia(p: Puerto, i: usize, t: &Tiempos, s: &Sincronia) {
    p.e(otg(OTG_VSTARTUP, i), s.inicio);
    p.e(otg(OTG_VUPDATE, i), s.cambio | s.cambio_ancho << 16);
    p.e(otg(OTG_VREADY, i), s.listo);
    p.c(inst(VTG_CONTROL, 1, i), 0x7fff | 0x7fff << 16, s.fp2 | t.v_borrado << 16);
}

/// Frecuencia variable: cada cuadro dura hasta que llega una imagen nueva, y
/// como mucho `maximo` líneas. `None` vuelve a la del modo.
pub fn variable(p: Puerto, i: usize, t: &Tiempos, maximo: Option<u32>) {
    if doce::es(p) {
        return doce::variable(p, i, t, maximo);
    }
    let o = |r| otg(r, i);
    let tope = maximo.unwrap_or(t.v_total).max(t.v_total) - 1;
    p.e(o(OTG_V_TOTAL_MIN), t.v_total - 1);
    p.e(o(OTG_V_TOTAL_MAX), tope);
    if let Some(paro) = p.g.propio(|x| x.paro_v) {
        p.ex(paro, 0, i, tope);
    }
    if maximo.is_none() {
        p.e(o(OTG_V_TOTAL_CONTROL), 0);
        p.e(o(OTG_DISPARO), 0);
        return;
    }
    // El disparo A, que se da a mano, acaba el blanqueo.
    p.c(o(OTG_V_TOTAL_CONTROL), 0xffff << 16 | 1 << 7 | 1 << 4 | 3, 1 << 17 | 3);
    p.e(o(OTG_DISPARO), 21 | (i as u32) << 5 | 1 << 16 | 1 << 31);
}

/// Con frecuencia variable: la imagen nueva ya está puesta y puede entrar.
pub fn disparar(p: Puerto, i: usize) {
    if doce::es(p) {
        // Ahí lo hace el propio cambio de superficie.
        return;
    }
    p.e(otg(OTG_DISPARO_A_MANO, i), 1);
}

/// Dice por el cable HDMI, en el paquete del fabricante, entre qué
/// frecuencias se mueve la imagen; `None` lo deja como estaba.
pub fn anunciar_variable(p: Puerto, c: &Camino, rango: Option<(u32, u32)>) -> R<()> {
    let poner = |b: &[u8; 32]| match c.alto {
        Some(_) => frl::paquete(p, 3, Some(b)),
        None => paquete(p, c.fe, 2, Some(b)),
    };
    let Some((minimo, maximo)) = rango else {
        return poner(&infoframe::spd("Nuvarok", "Radeon"));
    };
    let mut b = [0u8; 32];
    // Admitida, encendida y en uso.
    let datos = [0x1a, 0, 0, 0, 0, 7, minimo.min(255) as u8, maximo.min(255) as u8];
    b[..3].copy_from_slice(&[0x83, 1, datos.len() as u8]);
    b[4..12].copy_from_slice(&datos);
    b[3] = b.iter().fold(0u8, |s, x| s.wrapping_sub(*x));
    poner(&b)
}

/// Esta versión sabe mandar el paquete de frecuencia variable de HDMI 2.1.
pub fn anuncia_vrr(p: Puerto) -> bool {
    hpo::con_hdmi(p)
}

/// La frecuencia variable de HDMI 2.1, que se anuncia en cada cuadro. Apagada
/// se sigue mandando, vacía, hasta el próximo modo.
pub fn anunciar_vrr(p: Puerto, c: &Camino, si: bool, refresco: u32) -> R<()> {
    let m = &c.modo;
    let mut b = [0u8; 32];
    b[..3].copy_from_slice(&[0x7f, 0xc0, 0]);
    // Sigue al cuadro, de la norma, juego de datos 1 de 4 bytes.
    b[3..10].copy_from_slice(&[4, 0, 1, 0, 1, 0, if si { 4 } else { 0 }]);
    b[10] = u8::from(si);
    if m.vic == 0 {
        // Un modo que el monitor no conoce por número: de dónde parte.
        b[11] = m.v_sinc_inicio.saturating_sub(m.alto).min(255) as u8;
        b[12] = (refresco >> 8 & 3) as u8;
        b[13] = refresco as u8;
    }
    if c.alto.is_some() {
        return frl::paquete(p, 12, Some(&b));
    }
    // El séptimo paquete del codificador, que nadie más usa.
    let (enviar, linea) = match p.g.version {
        v if v >= (3, 5, 0) => (0x20a5, 0x20ac),
        (3, 1, 4) | (3, 2, _) => (0x209b, 0x20a2),
        _ => (0x209a, 0x20a1),
    };
    let mut datos = [0; 32];
    datos[..29].copy_from_slice(&b[3..]);
    flujo::guardar_paquete(p, c.fe, 6, [b[0], b[1], b[2], 0], &datos)?;
    p.cx(Sitio(2, linea, PASO_DIG), 0, c.fe, 0xffff, 2);
    p.cx(Sitio(2, enviar, PASO_DIG), 0, c.fe, 3 << 24, 3 << 24);
    Ok(())
}

/// Tapa la imagen con negro (o la destapa) sin tocar lo que hay detrás.
fn negro(p: Puerto, c: &Camino, si: bool) {
    let (opp, m) = (c.opp, &c.modo);
    if uno::es(p) {
        return uno::negro(p, c.otg, si);
    }
    if doce::es(p) {
        return doce::negro(p, c.otg, si);
    }
    let o = |r| inst(r, PASO_OPP, opp);
    // El generador va después de la matriz: en YCbCr el negro no es cero. En
    // 4:2:0 dos canales llevan luma.
    let par = |v: u32| v | v << 16;
    let (rojo, verde, azul) = match c.colores.codificacion {
        _ if !c.colores.es_ycbcr() => (0, 0, 0),
        Codificacion::Ycc420 => (par(NEGRO_LUMA), par(NEGRO_LUMA), par(NEGRO_CROMA)),
        _ => (par(NEGRO_CROMA), par(NEGRO_LUMA), par(NEGRO_CROMA)),
    };
    for (r, v) in [(DPG_ROJO, rojo), (DPG_VERDE, verde), (DPG_AZUL, azul), (DPG_DESPLAZAMIENTO, 0)] {
        p.e(o(r), v);
    }
    if si {
        p.e(o(DPG_TAMANO), m.alto | m.ancho << 16);
    }
    p.e(o(DPG_CONTROL), if si { DPG_NEGRO } else { 0 });
}

fn ajuste_final(p: Puerto, opp: usize, k: &Colores) {
    let o = |r| inst(r, PASO_OPP, opp);
    let bits = k.bits;
    if k.es_420() {
        // La memoria que junta los puntos de a dos, sin apagar a la fuerza.
        p.c(o(FMT_MAP420), 3, 0);
    }
    p.e(o(FMT_EXPANSION), 0);
    // Muestreo (bits 17:16), submuestreo (19:18) y, en 4:2:0, sin tocar la
    // croma al recortar (21).
    p.e(o(FMT_CONTROL), match k.codificacion {
        Codificacion::Ycc422 => 1 << 16 | 2 << 18,
        Codificacion::Ycc420 => 2 << 16 | 2 << 18 | 1 << 21,
        _ => 0,
    });
    // Se trama a los bits del cable: esconde los escalones de la gama y los
    // bits que sobran. Por dentro van 12, y entonces no hay qué tramar.
    let tramado = |hondo: u32| 1 << 8 | hondo << 11 | 1 << 14 | 1 << 15;
    p.e(o(FMT_BITS), match bits {
        12 => 0,
        10 => tramado(2),
        _ => tramado(1),
    });
    p.e(o(FMT_LIMITE), 0);
    let s = |r| inst(r, PASO_MPC_SALIDA, opp);
    p.e(s(MPC_DENORM), 0xfff << 12 | 2 << 24);
    p.e(s(MPC_DENORM_G), 0xfff << 12);
    p.e(s(MPC_DENORM_B), 0xfff << 12);
    let csc = |r| inst(r, PASO_MPC_CSC, opp);
    let Some(m) = k.matriz() else {
        p.e(csc(MPC_CSC), 0);
        return;
    };
    // El primer juego de coeficientes, de a dos por registro, y luego usarlo.
    for (n, par) in (1u32..).zip(m.chunks_exact(2)) {
        if let [a, b] = par {
            p.e(csc(MPC_CSC + n), a | b << 16);
        }
    }
    p.e(csc(MPC_CSC), 1);
}

/// Une el transmisor con el codificador que arma su imagen. La tabla que
/// enciende el transmisor borra esta unión: va también después de ella (E-197).
fn conectar(p: Puerto, c: &Camino) {
    if let Some(reloj) = p.g.propio(|x| x.be_reloj).filter(|_| p.g.desde((3, 5, 0))) {
        p.cx(reloj, 0, c.conexion.fisico, 7 | 1 << 4, c.senal() as u32 | 1 << 4);
    }
    let r = inst(DIG_BE, PASO_DIG, c.conexion.fisico);
    if c.mst.is_some() {
        // Los otros codificadores del mismo enlace siguen unidos.
        p.c(r, 1 << (8 + c.fe) | 7 << 16, 1 << (8 + c.fe) | (ModoSenal::DpMst as u32) << 16);
        return;
    }
    p.c(r, 0x7f << 8, 1 << (8 + c.fe));
}

/// Otro codificador sigue mandando por el transmisor de `c`.
fn compartido(p: Puerto, c: &Camino) -> bool {
    c.mst.is_some() && p.l(inst(DIG_BE, PASO_DIG, c.conexion.fisico)) >> 8 & 0x7f & !(1 << c.fe) != 0
}

fn silenciar(p: Puerto, fe: usize, si: bool) {
    p.c(inst(HDMI_GC, PASO_DIG, fe), 1 | 1 << 2, u32::from(si));
}

/// El codificador `fe` deja de mandar paquetes HDMI.
fn sin_paquetes(p: Puerto, fe: usize) {
    if doce::es(p) {
        return doce::sin_paquetes(p, fe);
    }
    p.e(inst(HDMI_GENERICOS, PASO_DIG, fe), 0);
    if uno::es(p) {
        (2..4).for_each(|n| uno::enviar_paquete(p, fe, n, false));
    }
}

/// Pone el paquete `n` (0 a 3) en el codificador `fe`; `None` lo quita.
fn paquete(p: Puerto, fe: usize, n: u32, bytes: Option<&[u8; 32]>) -> R<()> {
    if doce::es(p) {
        return doce::paquete(p, fe, n, bytes);
    }
    let d = |r| inst(r, PASO_DIG, fe);
    let Some(b) = bytes else {
        if uno::es(p) {
            uno::enviar_paquete(p, fe, n, false);
        }
        p.c(d(HDMI_GENERICOS), 0xf << (4 * n), 0);
        return Ok(());
    };
    // Desde la suma: 29 bytes de paquete y el resto en cero.
    let mut datos = [0; 32];
    datos[..29].copy_from_slice(&b[3..]);
    flujo::guardar_paquete(p, fe, n, [b[0], b[1], b[2], 0], &datos)?;
    if uno::es(p) {
        uno::enviar_paquete(p, fe, n, true);
        return Ok(());
    }
    let lineas = if n < 2 { HDMI_LINEA_01 } else { HDMI_LINEA_23 };
    let lado = 16 * (n % 2);
    p.c(d(lineas), 0xffff << lado, 2 << lado);
    p.c(d(HDMI_GENERICOS), 0xf << (4 * n), 3 << (4 * n));
    Ok(())
}

fn atributos_hdmi(p: Puerto, c: &Camino, edid: Option<&Edid>) -> R<()> {
    let d = |r| inst(r, PASO_DIG, c.fe);
    let rapido = c.rapido();
    let hondo = u32::from(c.colores.bits_tmds().saturating_sub(8) / 2);
    p.c(d(HDMI_DB), 1 << 12, 1 << 12);
    p.c(
        d(HDMI_CONTROL),
        0x1f | 1 << 24 | 3 << 28,
        1 | u32::from(rapido) << 1 | u32::from(rapido) << 2 | 1 << 3 | 1 << 4 | u32::from(hondo != 0) << 24 | hondo << 28,
    );
    p.c(d(HDMI_VBI), 1 | HDMI_GC_ENVIAR | 1 << 5 | 1 << 12, 1 | HDMI_GC_ENVIAR | 1 << 5);
    paquete(p, c.fe, 0, Some(&infoframe::avi_con(&c.modo, edid, c.colores.codificacion, c.colores.colorimetria)))?;
    // Solo los modos 4K de HDMI 1.4 necesitan el paquete de fabricante.
    let propio = infoframe::vendor_hdmi(&c.modo);
    paquete(p, c.fe, 1, (infoframe::vic_hdmi(&c.modo) != 0).then_some(&propio))?;
    paquete(p, c.fe, 2, Some(&infoframe::spd("Nuvarok", "Radeon")))?;
    paquete(p, c.fe, 3, c.colores.hdr.map(|m| infoframe::hdr(Some(&m))).as_ref())
}

fn preparar_flujo(p: Puerto, atom: &mut Atom, c: &Camino) -> R<()> {
    atom.codificador(
        p.regs,
        &Codificador {
            dig: c.fe as u8,
            accion: AccionCodificador::PrepararFlujo,
            senal: c.senal(),
            carriles: c.enlace.map_or(4, |e| e.carriles),
            reloj_pixel_khz: c.colores.reloj_pixel_khz(c.modo.reloj_khz),
            bits_por_color: if c.hdmi { c.colores.bits_tmds() } else { c.colores.bits },
            dp_270mhz: c.enlace.map_or(0, |e| e.velocidad),
        },
    )
}

fn transmisor_tmds(p: Puerto, atom: &mut Atom, c: &Camino, accion: AccionTransmisor) -> R<()> {
    let k = &c.conexion;
    atom.transmisor(
        p.regs,
        &Transmisor {
            phy: k.fisico as u8,
            accion,
            modo_o_ajuste: c.senal() as u8,
            carriles: 4,
            reloj_simbolo_khz: c.simbolo_khz(),
            hpd: k.presencia.map_or(0, |h| h as u8 + 1),
            digs: 0,
            conector: k.objeto,
            hpo: 0,
        },
    )
}

/// Reloj de píxel y tiempos en marcha, con la imagen tapada en negro. Después
/// de esto se pueden conectar los planos.
pub fn encender_tiempos(p: Puerto, atom: &mut Atom, c: &Camino, t: &Tiempos, s: &Sincronia) -> R<()> {
    let i = c.otg;
    for r in VGA_CONTROLES {
        p.cr(r, 1, 0);
    }
    if doce::es(p) {
        return doce::encender_tiempos(p, atom, c, t);
    }
    let optc = |r| inst(r, PASO_ODM, i);
    p.c(optc(OPTC_RELOJ), 3, 3);
    p.espera("reloj de la salida", optc(OPTC_RELOJ), 1 << 2, 1 << 2, 1_000)?;
    p.c(otg(OTG_RELOJ, i), 3, 3);
    p.espera("reloj de los tiempos", otg(OTG_RELOJ, i), 1 << 8, 1 << 8, 1_000)?;

    let directo = c.alto.is_none();
    if directo && hpo::usada(p, i) {
        // La dejó así el firmware.
        hpo::cerrar(p, i);
    }
    if directo && !c.dp {
        flujo::reloj_del_transmisor(p, i);
    }
    // Desde la 3.0 el reloj de DP es solo cosa de su divisor.
    if directo && (!c.dp || !p.g.desde((3, 0, 0))) {
        atom.reloj_pixel(
            p.regs,
            &RelojPixel {
                reloj_100hz: c.simbolo_khz().saturating_mul(10),
                // Los PLL de los transmisores se cuentan desde 20; 0xff es el divisor de DP.
                pll: if c.dp { 0xff } else { 20 + c.conexion.fisico as u8 },
                codificador: c.conexion.codificador,
                senal: c.senal(),
                banderas: 0,
                crtc: i as u8,
                color_profundo: if c.senal() == ModoSenal::Hdmi { c.colores.bits_tmds().saturating_sub(8) / 2 } else { 0 },
            },
        )?;
        if !c.dp {
            flujo::color_profundo(p, c.conexion.fisico, if c.hdmi { c.colores.bits_tmds() } else { 8 });
        }
    }
    match &c.alto {
        Some(a) => hpo::reloj_pixel(p, i, c.modo.reloj_khz, a)?,
        None if c.dp => flujo::reloj_dp(p, i, c.colores.reloj_pixel_khz(c.modo.reloj_khz))?,
        None => {}
    }
    tiempos(p, i, &c.modo, t, c.dp, c.colores.es_420());
    if hpo::con_hdmi(p) && hpo::por_cuatro(p) {
        // Quién manda el divisor de la línea: solo en HDMI 2.1 va a mano.
        p.cx(H_DIV, 0, i, 1 << 8, u32::from(matches!(c.alto, Some(Alto::Hdmi(_)))) << 8);
    }
    sincronia(p, i, t, s);
    p.e(optc(OPTC_ORIGEN), (c.opp as u32) << 8 | 0xf << 12);
    p.e(optc(OPTC_MEMORIA), 0);
    p.c(inst(OPP_RELOJ, PASO_OPP, c.opp), 1, 1);
    p.c(inst(OPPBUF, PASO_OPP, c.opp), 0x3fff, c.modo.ancho);
    negro(p, c, true);
    ajuste_final(p, c.opp, &c.colores);
    p.c(inst(VTG_CONTROL, 1, i), VTG_ENCENDIDO, VTG_ENCENDIDO);
    p.c(otg(OTG_CONTROL, i), 3 << 8 | OTG_ENCENDIDO, 3 << 8 | OTG_ENCENDIDO);
    // En TMDS el reloj de píxel sale del transmisor, que aún está apagado: los
    // cuadros se comprueban después de encenderlo.
    Ok(())
}

/// Señal al monitor: codificador, paquetes y transmisor, en ese orden.
pub fn encender_senal(p: Puerto, atom: &mut Atom, c: &mut Camino, t: &Tiempos, edid: Option<&Edid>) -> R<()> {
    match c.alto {
        Some(Alto::Dp(l)) => return hpo::encender(p, atom, c, l, t),
        Some(Alto::Hdmi(r)) => return frl::encender(p, atom, c, &r, edid),
        None => {}
    }
    let (fe, fisico) = (c.fe, c.conexion.fisico);
    let fe_reg = inst(DIG_FE, PASO_DIG, fe);
    if c.dp {
        conectar(p, c);
        let (bpp_16, fec) = c.carga();
        match (&c.mst, c.enlace) {
            // Ya lo entrenó otra salida que va por él.
            (Some(_), Some(_)) => {}
            (Some(_), None) => c.enlace = Some(dp::entrenar(p, atom, &c.conexion, ModoSenal::DpMst, 0, bpp_16, false)?),
            (None, _) => c.enlace = Some(dp::entrenar(p, atom, &c.conexion, ModoSenal::Dp, c.modo.reloj_khz, bpp_16, fec)?),
        }
        conectar(p, c);
        flujo::abrir(p, c)?;
        preparar_flujo(p, atom, c)?;
        p.c(fe_reg, 7, c.otg as u32);
        dp::describir(p, fe, t, c.modo.h_positivo, c.modo.v_positivo, &c.colores);
        dp::paquetes(p, fe, &c.colores)?;
        return comprimir::poner(p, c);
    }
    let rapido = c.rapido();
    // El monitor debe saber cómo viene la señal antes de recibirla.
    if c.hdmi && !c.conexion.scdc(p, rapido)? && rapido {
        return Err(falla!("el monitor no tiene el control de HDMI 2.0 y {} kHz lo exige", c.simbolo_khz()));
    }
    flujo::abrir(p, c)?;
    preparar_flujo(p, atom, c)?;
    if c.hdmi {
        atributos_hdmi(p, c, edid)?;
        silenciar(p, fe, true);
    } else {
        p.c(inst(HDMI_VBI, PASO_DIG, fe), 1 | HDMI_GC_ENVIAR | 1 << 5, 0);
        sin_paquetes(p, fe);
        p.c(inst(HDMI_CONTROL, PASO_DIG, fe), 1 << 1 | 1 << 2, 0);
    }
    p.c(inst(TMDS_BITS, PASO_DIG, fe), 1, 1);
    p.c(fe_reg, 7, c.otg as u32);
    conectar(p, c);
    // Hay firmware de energía que no conoce este aviso y sube el voltaje solo;
    // si de verdad faltara, el transmisor no engancha y `verificar` lo dice.
    let _ = relojes::voltaje_enlace(p, c.simbolo_khz());
    transmisor_tmds(p, atom, c, AccionTransmisor::Encender)?;
    p.c(inst(DIG_PATRON_RELOJ, PASO_DIG, fisico), 0x3ff, 0x1f);
    // Encender el transmisor lo separa del codificador y puede cambiarle el
    // modo: las dos cosas se repiten.
    conectar(p, c);
    preparar_flujo(p, atom, c)?;
    if c.colores.codificacion == Codificacion::Ycc422 {
        p.c(fe_reg, TMDS_422, TMDS_422);
    }
    if !doce::es(p) {
        p.c(fe_reg, DIG_REINICIAR_FIFO, DIG_REINICIAR_FIFO);
        p.pausa(1);
        p.c(fe_reg, DIG_REINICIAR_FIFO, 0);
    }
    // Con el reloj del transmisor ya andando.
    flujo::llenar(p, fe)
}

/// Con los planos puestos: quita el negro y el silencio.
pub fn destapar(p: Puerto, c: &Camino) -> R<()> {
    match (&c.alto, &c.enlace) {
        (Some(Alto::Dp(_)), _) => hpo::destapar(p, c.otg),
        (Some(Alto::Hdmi(_)), _) => frl::destapar(p),
        (None, Some(e)) => {
            if c.colores.es_420() {
                p.c(inst(DP_MN, PASO_DIG, c.fe), DP_N_POR, DP_N_POR_DOS);
            }
            dp::mostrar(p, c.fe, c.modo.reloj_khz, e)?;
        }
        (None, None) => {}
    }
    negro(p, c, false);
    if c.hdmi && c.alto.is_none() {
        silenciar(p, c.fe, false);
    }
    Ok(())
}

/// Tapa la imagen antes de cortar la señal, para que el monitor no muestre basura.
pub fn tapar(p: Puerto, c: &Camino) {
    if let Some(Alto::Hdmi(_)) = c.alto {
        frl::silenciar(p, true);
    } else if c.hdmi {
        p.c(inst(HDMI_VBI, PASO_DIG, c.fe), HDMI_GC_ENVIAR | 1 << 5, HDMI_GC_ENVIAR | 1 << 5);
        silenciar(p, c.fe, true);
    }
    negro(p, c, true);
    // Dos cuadros para que el aviso llegue; si ya no avanza no hay nada que esperar.
    let _ = esperar_cuadros(p, c.otg, 2, PLAZO_CUADRO_US);
}

/// Corta la señal y detiene los tiempos. Hace todos los pasos aunque alguno
/// falle: a medio apagar no se puede volver a encender. Devuelve el primer fallo.
pub fn apagar(p: Puerto, atom: &mut Atom, c: &Camino) -> R<()> {
    if let Some(a) = &c.alto {
        return apagar_alto(p, atom, c, a);
    }
    let mut fallo = Ok(());
    let mut anotar = |r: R<()>| {
        if fallo.is_ok() {
            fallo = r;
        }
    };
    if c.dp {
        anotar(dp::callar(p, c.fe));
    } else if c.rapido() {
        // El monitor vuelve a esperar señal normal, que es la que da el firmware.
        anotar(c.conexion.scdc(p, false).map(drop));
    }
    // Los tiempos se detienen con su reloj todavía vivo: en TMDS lo da el
    // transmisor, y sin él esta espera no terminaría.
    let i = c.otg;
    if doce::es(p) {
        anotar(doce::detener(p, atom, i));
    } else {
        p.c(otg(OTG_CONTROL, i), 3 << 8 | OTG_ENCENDIDO, 3 << 8);
        p.c(inst(VTG_CONTROL, 1, i), VTG_ENCENDIDO, 0);
        anotar(p.espera("detener los tiempos", otg(OTG_RELOJ, i), OTG_OCUPADO, 0, 100_000).map(drop));
    }
    anotar(comprimir::soltar(p, c));
    let sigue = compartido(p, c);
    if sigue {
        // El transmisor queda para los demás monitores.
    } else if c.dp {
        let e = c.enlace.unwrap_or(Enlace { carriles: 4, velocidad: 6 });
        // Monitor a dormir; si ya se desconectó no contesta y no importa.
        // Un concentrador tiene que seguir atendiendo.
        if c.mst.is_none() {
            let _ = c.conexion.dpcd_escribir(p, 0x600, &[2]);
        }
        anotar(dp::apagar_fisico(p, atom, &c.conexion, &e));
    } else {
        anotar(transmisor_tmds(p, atom, c, AccionTransmisor::Apagar));
    }
    p.c(inst(DIG_BE, PASO_DIG, c.conexion.fisico), if sigue { 1 << (8 + c.fe) } else { 0x7f << 8 }, 0);
    // Lo que solo pone YCbCr se quita: otro encendido no lo escribe.
    if c.colores.codificacion == Codificacion::Ycc422 && !c.dp {
        p.c(inst(DIG_FE, PASO_DIG, c.fe), TMDS_422, 0);
    }
    if c.colores.es_420() {
        p.c(otg(OTG_H_DIV, i), 1, 0);
        if c.dp {
            p.c(inst(DP_MN, PASO_DIG, c.fe), DP_N_POR, 0);
        }
    }
    flujo::cerrar(p, c);
    sin_paquetes(p, c.fe);
    p.c(otg(OTG_RELOJ, i), 1, 0);
    p.c(inst(OPTC_RELOJ, PASO_ODM, i), 2, 0);
    if c.dp {
        p.cr(inst(RELOJ_PIXEL, PASO_RELOJ_OTG, i), DTO_HABILITADO, 0);
    }
    if !doce::es(p) {
        negro(p, c, false);
    }
    p.c(inst(OPP_RELOJ, PASO_OPP, c.opp), 1, 0);
    fallo
}

/// Lo mismo por el camino de alta velocidad: ahí el flujo y el enlace se
/// cortan con los tiempos todavía andando.
fn apagar_alto(p: Puerto, atom: &mut Atom, c: &Camino, alto: &Alto) -> R<()> {
    let i = c.otg;
    let cortado = match alto {
        Alto::Dp(l) => hpo::apagar(p, atom, c, *l),
        Alto::Hdmi(r) => frl::apagar(p, atom, c, r),
    };
    hpo::cerrar(p, i);
    p.c(otg(OTG_CONTROL, i), 3 << 8 | OTG_ENCENDIDO, 3 << 8);
    p.c(inst(VTG_CONTROL, 1, i), VTG_ENCENDIDO, 0);
    let detenido = p.espera("detener los tiempos", otg(OTG_RELOJ, i), OTG_OCUPADO, 0, 100_000).map(drop);
    p.c(otg(OTG_RELOJ, i), 1, 0);
    p.c(inst(OPTC_RELOJ, PASO_ODM, i), 2, 0);
    let suelto = hpo::soltar_reloj(p, i);
    negro(p, c, false);
    p.c(inst(OPP_RELOJ, PASO_OPP, c.opp), 1, 0);
    cortado.and(detenido).and(suelto)
}

/// La salida de verdad muestra: tiempos andando, transmisor encendido y sin quejas.
pub fn verificar(p: Puerto, c: &Camino) -> R<()> {
    esperar_cuadros(p, c.otg, 3, PLAZO_CUADRO_US)?;
    let optc = inst(OPTC_ENTRADA, PASO_ODM, c.otg);
    // Al arrancar se queda sin datos un instante; cuenta lo que pase desde aquí.
    p.c(optc, OPTC_AGOTADO_LIMPIAR, OPTC_AGOTADO_LIMPIAR);
    p.c(optc, OPTC_AGOTADO_LIMPIAR, 0);
    esperar_cuadros(p, c.otg, 3, PLAZO_CUADRO_US)?;
    let f = c.conexion.fisico;
    if let Some(a) = &c.alto {
        let (entrada, etapa) = (p.l(optc), p.l(inst(FISICO_RESULTADO, PASO_FISICO, f)) & 0xff);
        if etapa != 0 || entrada & OPTC_AGOTADO != 0 {
            return Err(falla!("la salida {} no muestra: etapa fallida del transmisor {}: {:#x}, entrada {:#x}", c.otg, f, etapa, entrada));
        }
        return match (a, &c.enlace) {
            (Alto::Hdmi(r), _) => frl::sano(p, &c.conexion, r),
            (Alto::Dp(_), Some(e)) => dp::sano(p, &c.conexion, e),
            (Alto::Dp(_), None) => Ok(()),
        };
    }
    let be = p.l(inst(DIG_BE_HABILITADO, PASO_DIG, f));
    let resultado = p.l(inst(FISICO_RESULTADO, PASO_FISICO, f)) & 0xff;
    let entrada = p.l(optc);
    if be & 1 == 0 || resultado != 0 {
        return Err(falla!("el transmisor {} no encendió: habilitado {:#x}, etapa fallida {:#x}", f, be, resultado));
    }
    // Un transmisor encendido y sin codificador da los relojes y ninguna imagen:
    // por dentro todo avanza y el monitor dice que no hay señal.
    let union = p.l(inst(DIG_BE, PASO_DIG, f));
    let fuente = p.l(inst(DIG_FE, PASO_DIG, c.fe));
    let senal = union >> 16 & 7;
    let esperada = if c.dp { matches!(senal, 0 | 5) } else { senal == c.senal() as u32 };
    let unidos = union >> 8 & 0x7f;
    let unido = if c.mst.is_some() { unidos & 1 << c.fe != 0 } else { unidos == 1 << c.fe };
    if !unido || fuente & 7 != c.otg as u32 || !esperada {
        return Err(falla!(
            "el transmisor {} no recibe la imagen de la salida {}: unión {:#x} (codificador {}, señal {:?}), fuente {:#x}",
            f, c.otg, union, c.fe, c.senal(), fuente
        ));
    }
    if entrada & OPTC_AGOTADO != 0 {
        return Err(falla!("la salida {} se queda sin píxeles: entrada {:#x}", c.otg, entrada));
    }
    if let Some(e) = &c.enlace {
        dp::sano(p, &c.conexion, e)?;
    } else if c.rapido() && !c.conexion.scdc_aleatorio(p)? {
        return Err(falla!("el monitor no reconoce la señal aleatorizada a {} kHz", c.simbolo_khz()));
    }
    Ok(())
}

/// Los registros de la señal de una salida encendida, para el informe. Solo
/// los de su propio transmisor: tocar los de uno apagado deja sin respuesta a
/// toda la pantalla.
pub fn estado_senal(p: Puerto, c: &Camino) -> alloc::string::String {
    match &c.alto {
        Some(Alto::Dp(l)) => return hpo::estado(p, c.otg, *l),
        Some(Alto::Hdmi(_)) => return frl::estado(p),
        None => {}
    }
    let f = c.conexion.fisico;
    let d = |r, i| p.l(inst(r, PASO_DIG, i));
    alloc::format!(
        "fuente {:#x}, unión {:#x}, habilitado {:#x}, patrón {:#x}, HDMI {:#x}, paquetes {:#x}, silencio {:#x}, etapa {:#x}, cuadro {}",
        d(DIG_FE, c.fe), d(DIG_BE, f), d(DIG_BE_HABILITADO, f), d(DIG_PATRON_RELOJ, f), d(HDMI_CONTROL, c.fe),
        d(HDMI_GENERICOS, c.fe), d(HDMI_GC, c.fe), p.l(inst(FISICO_RESULTADO, PASO_FISICO, f)), cuadros(p, c.otg)
    )
}

/// Suma de comprobación de la imagen que sale: (rojo, verde, azul). Es la
/// única forma de saber desde adentro que la pantalla no está negra.
pub fn suma_imagen(p: Puerto, i: usize, m: &Modo) -> R<[u16; 3]> {
    let o = |r| otg(r, i);
    for (rx, ry) in [(OTG_CRC_X, OTG_CRC_Y), (OTG_CRC_X2, OTG_CRC_Y2)] {
        p.e(o(rx), m.ancho << 16);
        p.e(o(ry), m.alto << 16);
    }
    p.e(o(OTG_CRC), 1 | 1 << 4);
    let r = esperar_cuadros(p, i, 3, PLAZO_CUADRO_US);
    let (rg, b) = (p.l(o(OTG_CRC_RG)), p.l(o(OTG_CRC_B)));
    p.e(o(OTG_CRC), 0);
    r?;
    Ok([rg as u16, (rg >> 16) as u16, b as u16])
}
