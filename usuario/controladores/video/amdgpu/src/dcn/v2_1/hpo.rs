//! La salida de alta velocidad (HPO, desde la DCN 3.0): el camino que siguen,
//! en vez del codificador normal, HDMI 2.1 (`frl`) y el DisplayPort de 10 a 20
//! Gb/s por carril (128b/132b), que está aquí con lo que comparten: a dónde
//! va cada salida, su reloj de píxel y el bloque entero.
//!
//! El codificador de flujo se elige por la salida (`otg`): hay cuatro de cada
//! uno. Los enlaces son aparte y los reparte `mod.rs`.

use core::cmp::Reverse;

use super::calculo::Tiempos;
use super::conector::Conexion;
use super::dp::{self, Capacidades, Enlace};
use super::flujo;
use super::frl::Ritmo;
use super::registros::*;
use super::relojes;
use super::salida::Camino;
use crate::atom::{AccionTransmisor, Atom, ModoSenal, Transmisor};
use crate::dcn::relojes::rapido;
use crate::interfaz::{Modo, R};

/// Por cuál de los dos caminos de alta velocidad va una salida.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alto {
    /// DisplayPort 128b/132b, por este enlace.
    Dp(usize),
    /// HDMI con enlace de velocidad fija.
    Hdmi(Ritmo),
}

// ---- Codificador de flujo, uno por salida ----
const PASO: u32 = 0xd4;
const FLUJO_RELOJ: Sitio = Sitio(2, 0x3623, PASO);
const FLUJO_FUENTE: Sitio = Sitio(2, 0x3624, PASO);
const FLUJO_SONIDO: Sitio = Sitio(2, 0x3625, PASO);
const FLUJO_COLA: Sitio = Sitio(2, 0x3626, PASO);
const SONIDO_CONTROL: Sitio = Sitio(2, 0x3630, PASO);
const SONIDO_CONTROL2: Sitio = Sitio(2, 0x3631, PASO);
const SONIDO_CANALES: Sitio = Sitio(2, 0x3632, PASO);
const SONIDO_MEMORIA: Sitio = Sitio(2, 0x3644, PASO);
const PAQUETES: Sitio = Sitio(2, 0x3651, PASO);
const TRAMA: Sitio = Sitio(2, 0x365d, PASO);
const TRAMA_COLA: Sitio = Sitio(2, 0x365e, PASO);
/// Los dos avisos de «entra al próximo cuadro», del video y de su formato.
const TRAMA_DOBLE: Sitio = Sitio(2, 0x365f, PASO);
const TRAMA_FORMATO: Sitio = Sitio(2, 0x3661, PASO);
/// Nueve palabras con la descripción del video.
const TRAMA_VIDEO: Sitio = Sitio(2, 0x3662, PASO);
const TRAMA_BLANQUEO: Sitio = Sitio(2, 0x366b, PASO);
/// Control de cada paquete, uno detrás de otro.
const TRAMA_PAQUETE: Sitio = Sitio(2, 0x366c, PASO);
const TRAMA_SECUNDARIOS: Sitio = Sitio(2, 0x367b, PASO);
const TRAMA_SONIDO: Sitio = Sitio(2, 0x367c, PASO);
const TRAMA_IMAGEN: Sitio = Sitio(2, 0x3685, PASO);
/// A qué enlace va cada flujo.
const MAPA: Sitio = Sitio(3, 0xe56, 1);

// ---- Relojes ----
const RELOJES_FLUJO: Sitio = Sitio(1, 0x4a, 0);
const RELOJES_SIMBOLO: Sitio = Sitio(1, 0x65, 0);
const COMPUERTAS3: Sitio = Sitio(2, 0x5a, 0);
const CONTROL_PIXEL: Sitio = Sitio(1, RELOJ_PIXEL, PASO_RELOJ_OTG);
const RAPIDO_FASE: Sitio = Sitio(2, 0x18, 1);
const RAPIDO_MODULO: Sitio = Sitio(2, 0x1f, 1);
const RAPIDO_PONER: u32 = 1 << 3;
const RAPIDO_ANDA: u32 = 1 << 6;

/// Los bits por segundo que de verdad lleva el enlace, en diezmilésimas de los
/// que da (codificación, corrección de errores y espectro ensanchado).
const UTIL: u64 = 9_641;
/// En cuántas partes se reparte el enlace.
const RANURAS: u32 = 64;
/// Lo que se pide para el reloj del enlace: el del DisplayPort más rápido de
/// los normales, que trae la tensión más alta.
const TENSION_KHZ: u32 = 810_000;

/// Cuántos enlaces de 128b/132b hay.
pub fn enlaces(p: Puerto) -> usize {
    match p.g.version {
        (4, 1, _) => 4,
        _ if p.g.desde((3, 1, 2)) => 2,
        _ => 0,
    }
}

/// Esta versión tiene HDMI 2.1.
pub fn con_hdmi(p: Puerto) -> bool {
    p.g.desde((3, 0, 0)) && p.g.version != (3, 0, 1)
}

/// El reloj de píxel sale de la cuarta parte: las que tienen el divisor propio
/// de cada salida (las 3.1.2, 3.1.5 y 3.1.6 no).
pub fn por_cuatro(p: Puerto) -> bool {
    p.g.propio(|x| x.razon_pixel).is_some()
}

/// Hasta qué reloj de píxel se puede generar por este camino.
pub fn cabe_reloj(p: Puerto, khz: u32) -> bool {
    match p.g.version {
        (3, 0, _) => khz <= p.g.ref_dp_khz,
        _ if por_cuatro(p) => true,
        _ => khz <= 600_000,
    }
}

fn destino(p: Puerto) -> Option<Sitio> {
    con_hdmi(p).then(|| Sitio(2, if p.g.desde((3, 5, 0)) { 0x1b43 } else { 0x1b41 }, 0x80))
}

/// Por dónde sale la salida `i`: 0 el codificador normal, 1 HDMI 2.1, 2
/// DisplayPort 128b/132b.
fn dirigir(p: Puerto, i: usize, cual: u32) {
    let Some(r) = destino(p) else { return };
    let (campo, cual) = match p.g.version {
        (3, 0, _) => (1, cual),
        // Ahí los dos son el 2.
        (4, ..) => (3, if cual != 0 { 2 } else { 0 }),
        _ => (3, cual),
    };
    p.cx(r, 0, i, campo << 20, cual << 20);
}

/// La salida `i` va por aquí.
pub fn usada(p: Puerto, i: usize) -> bool {
    destino(p).is_some_and(|r| p.lx(r, 0, i) & 3 << 20 != 0)
}

fn otra(p: Puerto, i: usize) -> bool {
    p.tuberias().any(|k| k != i && usada(p, k))
}

/// Enciende el bloque y le da la imagen de la salida.
pub fn abrir(p: Puerto, i: usize, alto: &Alto) {
    bloque(p, true);
    dirigir(p, i, if matches!(alto, Alto::Dp(_)) { 2 } else { 1 });
}

/// La salida vuelve al codificador normal; sin nadie más, el bloque se apaga.
pub fn cerrar(p: Puerto, i: usize) {
    dirigir(p, i, 0);
    if !otra(p, i) && p.g.version.0 == 3 {
        bloque(p, false);
    }
}

fn bloque(p: Puerto, si: bool) {
    let r = match p.g.version {
        (4, ..) => Sitio(3, 0xe44, 0),
        // En la 3.0 y la 3.2 no hay qué encender.
        (3, 0 | 2, _) => return,
        _ => Sitio(3, 0xe4a, 0),
    };
    p.cx(r, 0, 0, 1, u32::from(si));
}

/// El reloj de píxel de una salida que va por aquí.
pub fn reloj_pixel(p: Puerto, i: usize, khz: u32, alto: &Alto) -> R<()> {
    let hdmi = matches!(alto, Alto::Hdmi(_));
    if !cabe_reloj(p, khz) {
        return Err(falla!("no soportado: {} kHz por el camino de alta velocidad con una sola tubería", khz));
    }
    match (p.g.version, hdmi) {
        ((4, ..), false) | ((3, 0, _), _) => return flujo::reloj_dp(p, i, khz),
        ((4, ..), true) => return flujo::reloj_desde(p, i, khz, rapido(p.regs, true)?, 2),
        // El divisor de siempre queda puesto y sin andar.
        (_, true) => {
            p.er(inst(DTO_FASE, PASO_RELOJ_OTG, i), khz.saturating_mul(1000));
            p.er(inst(DTO_MODULO, PASO_RELOJ_OTG, i), p.g.ref_dp_khz.saturating_mul(1000));
            p.cx(CONTROL_PIXEL, 0, i, DTO_HABILITADO, 0);
        }
        (_, false) => flujo::reloj_dp(p, i, khz)?,
    }
    let referencia = rapido(p.regs, true)?;
    let nuevas = por_cuatro(p);
    let (fase, campo, origen) = if nuevas { (khz / 4, 3, 2) } else { (khz, 1, 1) };
    if fase > referencia {
        return Err(falla!("el reloj de alta velocidad quedó en {} kHz y hacen falta {}", referencia, fase));
    }
    if nuevas {
        flujo::origen_dto(p, i, 2);
    } else {
        // Un punto por ciclo.
        p.cx(CONTROL_PIXEL, 0, i, 0xf << 28, 8 << 28);
    }
    p.ex(RAPIDO_MODULO, 0, i, referencia.saturating_mul(1000));
    p.ex(RAPIDO_FASE, 0, i, fase.saturating_mul(1000));
    p.cx(CONTROL_PIXEL, 0, i, RAPIDO_PONER, RAPIDO_PONER);
    p.esperax("reloj de píxel de alta velocidad", CONTROL_PIXEL, 0, i, RAPIDO_ANDA, RAPIDO_ANDA, 1_000)?;
    if nuevas {
        flujo::razon(p, i, 0)?;
    }
    // Se elige cuando ya anda.
    p.cx(CONTROL_PIXEL, 0, i, campo << 12, origen << 12);
    Ok(())
}

/// Con la salida detenida: para su reloj de píxel y, si nadie más lo usa, el
/// de alta velocidad.
pub fn soltar_reloj(p: Puerto, i: usize) -> R<()> {
    p.cx(CONTROL_PIXEL, 0, i, DTO_HABILITADO, 0);
    if p.g.version.1 == 0 && p.g.version.0 == 3 {
        return Ok(());
    }
    let nuevas = por_cuatro(p);
    if p.g.version.0 == 3 {
        p.cx(CONTROL_PIXEL, 0, i, RAPIDO_PONER | if nuevas { 3 << 12 } else { 1 << 12 }, u32::from(nuevas) << 12);
        p.ex(RAPIDO_FASE, 0, i, 0);
        p.ex(RAPIDO_MODULO, 0, i, 0);
    }
    if nuevas {
        flujo::soltar_origen(p, i);
    }
    if otra(p, i) { Ok(()) } else { rapido(p.regs, false).map(drop) }
}

// ---- DisplayPort 128b/132b ----

/// El registro `r` de un enlace, con la dirección de las 3.x.
fn enlace(p: Puerto, r: u32) -> Sitio {
    let r = match (p.g.version.0, r) {
        (4, ENLACE_RELOJ) => 0x369f,
        (4, _) => r - 0xc,
        _ => r,
    };
    Sitio(2, r, PASO)
}

const ENLACE_RELOJ: u32 = 0x3697;
const ENLACE_CONTROL: u32 = 0x36c0;
const ENLACE_ESTADO: u32 = 0x36c1;
const ENLACE_CARGAR: u32 = 0x36c4;
/// Cuánto manda cada flujo, uno detrás de otro.
const ENLACE_RITMO: u32 = 0x36c5;
/// Las cuatro filas del reparto.
const ENLACE_REPARTO: u32 = 0x36cb;

/// Lo que sale por el enlace.
const PATRON1: u32 = 0;
const PATRON2: u32 = 1;
const ACTIVO: u32 = 2;

fn mandar(p: Puerto, l: usize, que: u32) {
    p.cx(enlace(p, ENLACE_CONTROL), 0, l, 3 << 4, que << 4);
}

/// Lo que un flujo ocupa del enlace: las ranuras que usa de media (con 25 bits
/// de fracción) y las que se le reservan. `None` si no cabe.
fn ranuras(m: &Modo, bits: u8, e: &Enlace) -> Option<(u32, u32)> {
    let bpp = u64::from(bits) * 3;
    // Cada línea se completa a un símbolo de los cuatro carriles.
    let linea = (u64::from(m.ancho) * bpp).max(1);
    let kbps = (u64::from(m.reloj_khz) * bpp * linea.div_ceil(128) * 128).div_ceil(linea);
    let da = (u64::from(e.simbolo_khz()) * u64::from(e.carriles) * UTIL / 1000).max(1);
    let media = ((kbps * u64::from(RANURAS)) << 25).div_ceil(da);
    let cuenta = media.div_ceil(1 << 25);
    (cuenta <= u64::from(RANURAS)).then_some((media as u32, cuenta as u32))
}

/// El modo cabe sin comprimir por alguno de los enlaces de alta velocidad que
/// tienen los dos lados.
pub fn cabe(p: Puerto, cap: &Capacidades, m: &Modo, bits: u8) -> bool {
    cabe_reloj(p, m.reloj_khz)
        && cap.altas.iter().any(|&velocidad| ranuras(m, bits, &Enlace { carriles: cap.maximo.carriles, velocidad }).is_some())
}

/// No cabe entero por un enlace normal, y por uno de estos sí.
pub fn hace_falta(p: Puerto, c: &Conexion, m: &Modo, bits: u8) -> R<bool> {
    if c.altas == 0 {
        return Ok(false);
    }
    let cap = dp::capacidades(p, c)?;
    Ok(!cap.maximo.alcanza(m.reloj_khz, u32::from(bits) * 48, false) && cabe(p, &cap, m, bits))
}

fn transmisor(p: Puerto, atom: &mut Atom, c: &Conexion, l: usize, e: &Enlace, accion: AccionTransmisor, ajuste: u8) -> R<()> {
    atom.transmisor(
        p.regs,
        &Transmisor {
            phy: c.fisico as u8,
            accion,
            modo_o_ajuste: ajuste,
            carriles: e.carriles,
            reloj_simbolo_khz: e.simbolo_khz(),
            hpd: c.presencia.map_or(0, |h| h as u8 + 1),
            digs: 0,
            conector: c.objeto,
            hpo: l as u8,
        },
    )
}

fn compuertas(p: Puerto, l: usize, si: bool) {
    let bits = 3 << (20 + 2 * l);
    p.cx(COMPUERTAS3, 0, 0, bits, if si { bits } else { 0 });
}

fn apagar_enlace(p: Puerto, atom: &mut Atom, c: &Conexion, l: usize, e: &Enlace) -> R<()> {
    let parar = || {
        p.cx(enlace(p, ENLACE_CONTROL), 0, l, 1, 0);
        p.cx(enlace(p, ENLACE_RELOJ), 0, l, 1, 0);
    };
    parar();
    let r = transmisor(p, atom, c, l, e, AccionTransmisor::Apagar, ModoSenal::DpMst as u8);
    parar();
    r
}

/// Enciende el enlace `l` y lo entrena para `m`: empieza por lo más rápido que
/// aguantan los dos lados y baja hasta que uno funcione.
fn entrenar(p: Puerto, atom: &mut Atom, c: &Conexion, l: usize, m: &Modo, bits: u8) -> R<Enlace> {
    let cap = dp::capacidades(p, c)?;
    c.dpcd_escribir(p, 0x600, &[1])?;
    p.pausa(1_000);
    compuertas(p, l, true);
    let mut ultimo = falla!("ninguno alcanza para {} kHz", m.reloj_khz);
    for carriles in [4u8, 2, 1] {
        for &velocidad in &cap.altas {
            let e = Enlace { carriles, velocidad };
            if carriles > cap.maximo.carriles || ranuras(m, bits, &e).is_none() {
                continue;
            }
            match entrenar_uno(p, atom, c, l, e) {
                Ok(()) => return Ok(e),
                Err(f) => {
                    ultimo = falla!("{:?}: {}", e, f);
                    let _ = c.dpcd_escribir(p, 0x102, &[0]);
                    apagar_enlace(p, atom, c, l, &e)?;
                }
            }
        }
    }
    compuertas(p, l, false);
    Err(falla!("el enlace DP de alta velocidad no entrenó; lo último: {}", ultimo))
}

fn entrenar_uno(p: Puerto, atom: &mut Atom, c: &Conexion, l: usize, e: Enlace) -> R<()> {
    let n = usize::from(e.carriles);
    let todos = |estado: &[u8], bit: u8| (0..n).all(|k| dp::carril(estado, k) & bit != 0);
    // Un solo ajuste para todos: el mayor de los que piden.
    let pedido = |estado: &[u8]| (0..n).map(|k| dp::carril(&estado[4..], k)).max().unwrap_or(0);
    let _ = relojes::voltaje_enlace(p, TENSION_KHZ);
    transmisor(p, atom, c, l, &e, AccionTransmisor::Encender, ModoSenal::DpMst as u8)?;
    let vivo = p.lx(enlace(p, ENLACE_ESTADO), 0, l);
    if vivo & 1 == 0 {
        return Err(falla!("el BIOS de video no encendió el enlace {}: estado {:#x}", l, vivo));
    }
    c.dpcd_escribir(p, 0x107, &[0x10, 2])?;
    c.dpcd_escribir(p, 0x100, &[e.velocidad, e.carriles])?;
    mandar(p, l, PATRON1);
    c.dpcd_escribir(p, 0x102, &[1])?;
    // El monitor dice cuánto tarda en mirar cada ajuste, y puede cambiarlo.
    let espera = || -> R<u64> {
        let v = c.dpcd_leer(p, 0x2216, 1)?[0];
        Ok((u64::from(v & 0x7f) + 1) * if v & 0x80 != 0 { 1_000 } else { 2_000 })
    };
    let mut tarda = espera()?;
    let mut ajuste = pedido(&c.dpcd_leer(p, 0x202, 6)?);
    transmisor(p, atom, c, l, &e, AccionTransmisor::Voltaje, ajuste)?;
    mandar(p, l, PATRON2);
    let mut orden = [ajuste; 5];
    orden[0] = 2;
    c.dpcd_escribir(p, 0x102, &orden[..n + 1])?;

    let mut vueltas = 0;
    loop {
        p.dormir(tarda);
        let estado = c.dpcd_leer(p, 0x202, 6)?;
        tarda = espera()?;
        if estado[2] & 1 << 4 != 0 {
            return Err(falla!("el monitor abandonó el entrenamiento: estado {:02x?}", estado));
        }
        if todos(&estado, 2) {
            break;
        }
        vueltas += 1;
        if vueltas >= 20 {
            return Err(falla!("no ecualizó: estado {:02x?}, ajuste {}", estado, ajuste));
        }
        ajuste = pedido(&estado);
        transmisor(p, atom, c, l, &e, AccionTransmisor::Voltaje, ajuste)?;
        c.dpcd_escribir(p, 0x103, &[ajuste; 4][..n])?;
    }
    let sondear = |que: &str, dir: u32, paso: u64, tope: u64, listo: &dyn Fn(&[u8]) -> bool| -> R<()> {
        let mut pasado = 0;
        loop {
            let v = c.dpcd_leer(p, dir, 6)?;
            if listo(&v) {
                return Ok(());
            }
            if pasado >= tope {
                return Err(falla!("{} en {} ms: {:02x?}", que, tope / 1_000, v));
            }
            p.dormir(paso);
            pasado += paso;
        }
    };
    sondear("los carriles no se alinearon", 0x202, 2_500, 400_000, &|v: &[u8]| v[2] & 1 << 2 != 0)?;
    // Cada repetidor del camino suma su tiempo: el DPCD los cuenta con un bit.
    let repetidores = match c.dpcd_leer(p, 0xf0002, 1).map_or(0, |v| v[0]) {
        0 => 0,
        v => u64::from(v.leading_zeros()) + 1,
    };
    c.dpcd_escribir(p, 0x102, &[3])?;
    sondear("el monitor no enganchó los símbolos", 0x202, 2_500, 20_000 * (repetidores + 1), &|v: &[u8]| todos(v, 4) && v[2] & 1 << 3 != 0)?;
    c.dpcd_escribir(p, 0x102, &[0])?;
    sondear("el monitor no salió del entrenamiento", 0x205, 1_000, 10_000.max(300_000 * repetidores), &|v: &[u8]| v[0] & 1 << 3 == 0)?;
    mandar(p, l, ACTIVO);
    Ok(())
}

/// Lo que dice el monitor en 0x202 de un enlace de estos, ya entrenado.
pub fn sano(estado: &[u8], carriles: u8) -> bool {
    (0..usize::from(carriles)).all(|k| dp::carril(estado, k) & 7 == 7) && estado[2] & (1 << 2 | 1 << 3) == 1 << 2 | 1 << 3
}

/// Los relojes del flujo de la salida `i`, desde el transmisor `fisico`.
fn relojes_flujo(p: Puerto, i: usize, fisico: usize, si: bool) {
    // En la 3.1.2 los dos últimos transmisores cambian de número.
    let fuente = match (p.g.version, fisico) {
        ((3, 1, 2), 2 | 3) => fisico + 3,
        _ => fisico,
    } as u32;
    if matches!(p.g.version, (3, 1, 2 | 5 | 6)) {
        p.cx(COMPUERTAS3, 0, 0, 3 << 6, 3 << 6);
        p.cx(RELOJES_FLUJO, 0, 0, 1 << (1 + i), u32::from(si) << (1 + i));
    } else {
        p.cx(flujo::COMPUERTAS5, 0, 0, 3 << (6 + 2 * i), 3 << (6 + 2 * i));
        p.cx(RELOJES_FLUJO, 0, 0, 0xf << (4 * i), if si { (i as u32 | 8) << (4 * i) } else { 0 });
    }
    p.cx(COMPUERTAS3, 0, 0, 3 << (8 + 2 * i), 3 << (8 + 2 * i));
    p.cx(RELOJES_SIMBOLO, 0, 0, 0xf << (4 * i), if si { (fuente | 8) << (4 * i) } else { 0 });
}

/// Reinicia algo con su bit `poner`, que contesta en `hecho`. Sin todos los
/// relojes no contesta: entonces solo se le da tiempo.
pub fn reiniciar(p: Puerto, r: Sitio, i: usize, poner: u32, hecho: u32) {
    for si in [true, false] {
        p.cx(r, 0, i, poner, if si { poner } else { 0 });
        let _ = p.esperax("reiniciar una parte de la salida de alta velocidad", r, 0, i, hecho, if si { hecho } else { 0 }, 1_000);
    }
}

/// Describe el video dentro del flujo: formato y tiempos, en RGB.
fn describir(p: Puerto, c: &Camino, t: &Tiempos) {
    let (i, m) = (c.otg, &c.modo);
    p.cx(TRAMA_DOBLE, 0, i, 1, 0);
    p.cx(TRAMA_DOBLE, 1, i, 1, 0);
    // 1 son 8 bits por color, 2 son 10 y 3 son 12.
    let hondo = c.colores.bits.saturating_sub(6) / 2;
    p.cx(TRAMA_FORMATO, 0, i, 1 | 3 << 4 | 3 << 8, u32::from(hondo) << 8);
    let hz = u64::from(m.reloj_khz) * 1000;
    let reloj = |lugar: u32| (hz >> lugar) as u8;
    let par = |v: u32| [(v >> 8) as u8, v as u8];
    let ([ht, hb], [hi, hj], [ha, hc]) = (par(t.h_total), par(t.h_activo), par(m.ancho));
    let ([vt, vb], [vi, vj], [va, vc]) = (par(t.v_total), par(t.v_activo), par(m.alto));
    let ([hs, hr], [vs, vr]) = (par(t.h_sinc), par(t.v_sinc));
    let negativa = |positiva: bool| if positiva { 0 } else { 0x80 };
    let palabras: [[u8; 4]; 9] = [
        [0, 0, 0, reloj(40)],
        [0, 0, 0, reloj(32)],
        [0, 0, 0, reloj(24)],
        [ht, hi, ha, reloj(16)],
        [hb, hj, hc, reloj(8)],
        [vt, vi, va, reloj(0)],
        [vb, vj, vc, hondo << 5],
        [hs | negativa(m.h_positivo), vs | negativa(m.v_positivo), 0, if dp::con_paquete(&c.colores) { 0x40 } else { 0 }],
        [hr, vr, 0, 0],
    ];
    for (n, v) in palabras.into_iter().enumerate() {
        p.ex(TRAMA_VIDEO, n as u32, i, u32::from_le_bytes(v));
    }
}

/// Pone los paquetes que acompañan al video y quita los que ya no van.
fn paquetes(p: Puerto, c: &Camino) -> R<()> {
    let i = c.otg;
    let van = dp::que_paquetes(&c.colores);
    for (n, cabecera, datos) in &van {
        flujo::guardar_en(p, PAQUETES, i, *n, *cabecera, datos)?;
    }
    for n in [0, 2, 3] {
        p.cx(TRAMA_PAQUETE, n, i, 1, u32::from(van.iter().any(|v| v.0 == n)));
    }
    p.cx(TRAMA_SECUNDARIOS, 0, i, 1, 1);
    Ok(())
}

/// Reserva en los dos lados las ranuras del flujo `i` (o las devuelve).
fn repartir(p: Puerto, c: &Conexion, l: usize, i: usize, carga: Option<(u32, u32)>, carriles: u8) -> R<()> {
    let (media, cuenta) = carga.unwrap_or((0, 0));
    if carga.is_some() {
        c.dpcd_escribir(p, 0x2c0, &[1])?;
        c.dpcd_escribir(p, 0x1c0, &[1, 0, cuenta as u8])?;
        esperar_reparto(p, c, 1, carriles)?;
    }
    let reparto = enlace(p, ENLACE_REPARTO);
    p.cx(reparto, 0, l, 7 | 0x7f << 8, if carga.is_some() { i as u32 | cuenta << 8 } else { 0 });
    (1..4).for_each(|fila| p.cx(reparto, fila, l, 7 | 0x7f << 8, 0));
    p.cx(enlace(p, ENLACE_CARGAR), 0, l, 3, 1);
    let estado = enlace(p, ENLACE_ESTADO);
    p.esperax("cambiar el reparto del enlace", estado, 0, l, 3 << 16, 0, 20_000)?;
    if carga.is_some() {
        esperar_reparto(p, c, 2, carriles)?;
    }
    // Enteros arriba y fracción abajo: la media ya viene así.
    p.ex(enlace(p, ENLACE_RITMO), i as u32, l, media);
    p.esperax("cambiar el ritmo del flujo", estado, 0, l, 1 << 12, 0, 1_000)?;
    Ok(())
}

/// El monitor avisa que tomó el reparto (1) o que ya lo usa (2).
fn esperar_reparto(p: Puerto, c: &Conexion, bit: u8, carriles: u8) -> R<()> {
    let mut v = 0;
    for _ in 0..30 {
        v = c.dpcd_leer(p, 0x2c0, 1)?[0];
        if v & bit != 0 {
            return Ok(());
        }
        let estado = c.dpcd_leer(p, 0x202, 6)?;
        if !sano(&estado, carriles) {
            return Err(falla!("el monitor DP perdió el enlace al repartirlo: estado {:02x?}", estado));
        }
        p.dormir(5_000);
    }
    Err(falla!("el monitor DP no tomó su parte del enlace: {:#x}, faltaba {}", v, bit))
}

/// Entrena el enlace y deja el flujo listo, sin imagen todavía.
pub fn encender(p: Puerto, atom: &mut Atom, c: &mut Camino, l: usize, t: &Tiempos) -> R<()> {
    let (i, bits) = (c.otg, c.colores.bits);
    abrir(p, i, &Alto::Dp(l));
    describir(p, c, t);
    let e = entrenar(p, atom, &c.conexion, l, &c.modo, bits)?;
    c.enlace = Some(e);
    relojes_flujo(p, i, c.conexion.fisico, true);
    p.cx(FLUJO_RELOJ, 0, i, 1, 1);
    reiniciar(p, TRAMA, i, 1 << 4, 1 << 8);
    p.cx(TRAMA, 0, i, 1, 1);
    p.cx(MAPA, 0, i, 7, l as u32);
    paquetes(p, c)?;
    let carga = ranuras(&c.modo, bits, &e).ok_or_else(|| falla!("el modo no cabe en {:?}", e))?;
    // Lo que cabe en el blanqueo de cada línea, en símbolos de cuatro carriles.
    let blanqueo = u64::from(t.h_total.saturating_sub(c.modo.ancho)) * u64::from(bits) * 3 / 128;
    repartir(p, &c.conexion, l, i, Some(carga), e.carriles)?;
    p.cx(TRAMA_BLANQUEO, 0, i, 0xffff, blanqueo.min(0xffff) as u32);
    Ok(())
}

/// Empieza a mandar la imagen.
pub fn destapar(p: Puerto, i: usize) {
    p.cx(FLUJO_FUENTE, 0, i, 7, i as u32);
    p.cx(TRAMA_IMAGEN, 0, i, 1, 1);
    reiniciar(p, TRAMA_COLA, i, 1 << 4, 1 << 8);
    p.cx(TRAMA_COLA, 0, i, 1, 1);
    reiniciar(p, FLUJO_COLA, i, 1 << 4, 1 << 20);
    p.cx(FLUJO_COLA, 0, i, 1, 1);
}

/// Corta el flujo y el enlace, con los tiempos todavía andando. Hace todos los
/// pasos y devuelve el primer fallo.
pub fn apagar(p: Puerto, atom: &mut Atom, c: &Camino, l: usize) -> R<()> {
    let (i, k) = (c.otg, &c.conexion);
    let e = c.enlace.unwrap_or(Enlace { carriles: 4, velocidad: 1 });
    p.cx(TRAMA_IMAGEN, 0, i, 1, 0);
    let callado = p.esperax("detener el flujo DP", TRAMA_IMAGEN, 0, i, 1 << 8, 0, 50_000).map(drop);
    p.cx(TRAMA_SECUNDARIOS, 0, i, 1, 0);
    p.cx(TRAMA_COLA, 0, i, 1, 0);
    p.cx(FLUJO_COLA, 0, i, 1, 0);
    let devuelto = repartir(p, k, l, i, None, e.carriles);
    p.cx(TRAMA_BLANQUEO, 0, i, 0xffff, 0);
    p.cx(TRAMA, 0, i, 1, 0);
    p.cx(FLUJO_RELOJ, 0, i, 1, 0);
    // Monitor a dormir; si ya se desconectó no contesta y no importa.
    let _ = k.dpcd_escribir(p, 0x600, &[2]);
    let cortado = apagar_enlace(p, atom, k, l, &e);
    compuertas(p, l, false);
    relojes_flujo(p, i, k.fisico, false);
    callado.and(devuelto).and(cortado)
}

/// Los registros de una salida de estas, para el informe.
pub fn estado(p: Puerto, i: usize, l: usize) -> alloc::string::String {
    alloc::format!(
        "alta velocidad: trama {:#x}, imagen {:#x}, enlace {} control {:#x} estado {:#x} reparto {:#x}",
        p.lx(TRAMA, 0, i),
        p.lx(TRAMA_IMAGEN, 0, i),
        l,
        p.lx(enlace(p, ENLACE_CONTROL), 0, l),
        p.lx(enlace(p, ENLACE_ESTADO), 0, l),
        p.lx(enlace(p, ENLACE_REPARTO), 0, l)
    )
}

/// El extremo de audio que suena por la salida `i`, si alguno.
pub fn extremo(p: Puerto, i: usize) -> Option<usize> {
    (p.lx(TRAMA_SONIDO, 0, i) & 1 != 0).then(|| (p.lx(FLUJO_SONIDO, 0, i) & 7) as usize)
}

/// Une el extremo de audio con el flujo, todavía sin mandar nada.
pub fn preparar_sonido(p: Puerto, i: usize, extremo: usize) {
    p.cx(FLUJO_SONIDO, 0, i, 7, extremo as u32);
    p.cx(SONIDO_CONTROL2, 0, i, 0xff << 8, 0);
    // Los ocho: cuáles suenan lo dice el propio flujo de audio.
    p.cx(SONIDO_CANALES, 0, i, 0xff << 8, 0xff << 8);
    p.cx(SONIDO_MEMORIA, 0, i, 3 << 4, 0);
}

pub fn sonar(p: Puerto, i: usize) {
    p.cx(TRAMA_SONIDO, 0, i, 1, 1);
    p.cx(TRAMA_SONIDO, 0, i, 3 << 1, 3 << 1);
    p.cx(TRAMA_SECUNDARIOS, 0, i, 1, 1);
    reiniciar(p, SONIDO_CONTROL, i, 1 << 1, 1 << 2);
    p.cx(SONIDO_CONTROL2, 0, i, 1, 1);
}

pub fn callar_sonido(p: Puerto, i: usize) {
    /// Muestras, marcas de tiempo, información y gestión de audio.
    const TODO: u32 = 0xf;
    p.cx(TRAMA_SONIDO, 0, i, TODO, 0);
    if [0, 2, 3, 11].into_iter().all(|n| p.lx(TRAMA_PAQUETE, n, i) & 1 == 0) {
        p.cx(TRAMA_SECUNDARIOS, 0, i, 1, 0);
    }
    p.cx(SONIDO_CONTROL2, 0, i, 1, 0);
}

/// Las velocidades de alta, de mayor a menor, de una máscara con los bits del
/// monitor (el código de cada una es su bit).
pub fn velocidades(mascara: u8) -> alloc::vec::Vec<u8> {
    let mut v: alloc::vec::Vec<u8> = [1u8, 2, 4].into_iter().filter(|x| mascara & x != 0).collect();
    v.sort_by_key(|&velocidad| Reverse(Enlace { carriles: 1, velocidad }.simbolo_khz()));
    v
}
