//! HDMI 2.1: el enlace de velocidad fija (FRL), que se entrena con el monitor
//! por sus registros de control y lleva modos que ya no caben en la señal
//! HDMI normal. Hay uno por gráfica. Se usa solo cuando hace falta.

use alloc::vec::Vec;

use pantalla::edid::Edid;
use pantalla::infoframe;
use controlador::familias::video::Codificacion;

use super::calculo::Tiempos;
use super::conector::Conexion;
use super::flujo;
use super::hpo::{self, Alto};
use super::registros::*;
use super::relojes;
use super::salida::Camino;
use crate::atom::{AccionTransmisor, Atom, ModoSenal, Transmisor};
use crate::dcn::relojes::rapido;
use crate::interfaz::{Modo, R};

/// Cómo va un modo por el enlace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ritmo {
    /// Como la numera HDMI: 1 y 2 son 3 y 6 Gb/s por tres carriles; de 3 a 6
    /// son 6, 8, 10 y 12 por cuatro.
    pub velocidad: u8,
    /// La parte visible de la línea toma prestado tiempo del blanqueo.
    prestado: bool,
    /// Paquetes de sonido que van en cada línea, como mucho.
    paquetes: u32,
}

impl Ritmo {
    fn carriles(&self) -> u8 {
        if self.velocidad <= 2 { 3 } else { 4 }
    }

    fn mbps(&self) -> u64 {
        match self.velocidad {
            1 => 3_000,
            2 | 3 => 6_000,
            4 => 8_000,
            5 => 10_000,
            _ => 12_000,
        }
    }

    /// El reloj de carácter, de 18 bits: el que piden el transmisor y el sonido.
    pub fn caracter_khz(&self) -> u32 {
        match self.velocidad {
            1 => 166_667,
            2 | 3 => 333_333,
            4 => 444_444,
            5 => 555_555,
            _ => 666_667,
        }
    }
}

/// Paquetes de sonido por segundo que hay que reservar para un monitor.
fn sonido_de(edid: &Edid) -> u64 {
    if edid.cta.audio.iter().any(|d| d[0] & 7 > 1) {
        // Con más de dos canales, un paquete por muestra a 192 kHz.
        192_000
    } else if edid.cta.audio_basico || !edid.cta.audio.is_empty() {
        48_000
    } else {
        0
    }
}

/// Las cuentas de HDMI 2.1: si el modo cabe sin comprimir a esa velocidad.
fn cabe(velocidad: u8, m: &Modo, bits: u8, sonido: u64) -> Option<Ritmo> {
    const MILLON: u128 = 1_000_000;
    let mut r = Ritmo { velocidad, prestado: false, paquetes: 0 };
    let carriles = u128::from(r.carriles());
    let (bits, activo, total) = (u128::from(bits), u128::from(m.ancho), u128::from(m.h_total));
    let blanqueo = total.checked_sub(activo).filter(|&b| b > 0)?;
    // El reloj de píxel puede ir medio por ciento por encima.
    let reloj_hz = u128::from(m.reloj_khz) * 1_005;
    if reloj_hz == 0 {
        return None;
    }
    // Lo que se pierde en separar y corregir bloques, en millonésimas.
    let perdido = ((carriles * 10 + 345) * MILLON / 10).div_ceil(4 * 510 + carriles) + 3_000;
    // Caracteres por segundo de todos los carriles, con el reloj 300 millonésimas corto.
    let caracteres = u128::from(r.mbps()) * carriles * (MILLON - 300) / 18;
    let utiles = caracteres * (MILLON - perdido) / MILLON;

    // Con los 3000 paquetes por segundo de los que recomponen el reloj, y la
    // tolerancia del reloj de sonido.
    let paquetes = ((u128::from(sonido) + 3_000) * 1_001 * total).div_ceil(1_000 * reloj_hz);
    // Ternas de bytes de la parte visible y del blanqueo.
    let ternas = (activo * bits).div_ceil(8);
    let ternas_blanqueo = (blanqueo * bits).div_ceil(8);
    if 32 + 32 * paquetes > ternas_blanqueo {
        return None;
    }
    // Cada terna visible son 3/2 caracteres.
    if ternas_blanqueo * reloj_hz > blanqueo * utiles {
        return None;
    }
    r.prestado = 3 * ternas * reloj_hz > 2 * activo * utiles;
    // Los ceros seguidos del blanqueo viajan comprimidos.
    let libres = (blanqueo * bits).saturating_sub(8 * (32 * (1 + paquetes) + 7)).div_ceil(8);
    let ahorro = (7 * libres / 8).saturating_sub(4);
    let carga = (3 * ternas).div_ceil(2) + ternas_blanqueo.saturating_sub(ahorro);
    let uso = (carga * reloj_hz * MILLON).div_ceil(total * caracteres);
    // Se admite pasarse una centésima, que es lo que redondean las cuentas.
    if uso + perdido > MILLON + MILLON / 100 {
        return None;
    }
    r.paquetes = u32::try_from(paquetes).ok()?.min(0x1f);
    Some(r)
}

/// La velocidad más baja en la que cabe el modo, si los dos lados llegan.
pub fn elegir(p: Puerto, c: &Conexion, m: &Modo, bits: u8, edid: &Edid) -> Option<Ritmo> {
    let maxima = edid.cta.hdmi_forum.as_ref().map_or(0, |f| f.frl).min(c.frl);
    if !hpo::cabe_reloj(p, m.reloj_khz) {
        return None;
    }
    let sonido = sonido_de(edid);
    (1..=maxima.min(6)).find_map(|v| cabe(v, m, bits, sonido))
}

// ---- Codificador ----
const S: u8 = 3;
const ENLACE: Sitio = Sitio(S, 0x95b, 0);
const ENLACE_RELOJ: Sitio = Sitio(S, 0x95c, 0);
const ENLACE_CONFIG: Sitio = Sitio(S, 0x965, 0);
const ENLACE_MEMORIA: Sitio = Sitio(S, 0x968, 0);
/// En `ENLACE_CONFIG`: manda patrones en vez de datos.
const ENTRENANDO: u32 = 1 << 1;

const FLUJO_RELOJ: Sitio = Sitio(S, 0x8d3, 0);
const FLUJO_FUENTE: Sitio = Sitio(S, 0x8d5, 0);
const FLUJO_COLA: Sitio = Sitio(S, 0x8d6, 0);
const FLUJO_COLA2: Sitio = Sitio(S, 0x8d8, 0);

const TRAMA: Sitio = Sitio(S, 0x8df, 0);
const TRAMA_FORMATO: Sitio = Sitio(S, 0x8e0, 0);
const TRAMA_PAQUETES: Sitio = Sitio(S, 0x8e1, 0);
const TRAMA_RELOJ_SONIDO: Sitio = Sitio(S, 0x8e2, 0);
const TRAMA_VBI: Sitio = Sitio(S, 0x8e3, 0);
const TRAMA_GENERAL: Sitio = Sitio(S, 0x8e5, 0);
/// Los paquetes 0 a 7 y, en el siguiente, 8 a 14.
const TRAMA_GENERICOS: Sitio = Sitio(S, 0x8e6, 0);
const TRAMA_LINEAS: Sitio = Sitio(S, 0x8e9, 0);
const TRAMA_DOBLE: Sitio = Sitio(S, 0x8f1, 0);
/// CTS y N de las familias de 32, 44,1 y 48 kHz (dos registros cada una).
const TRAMA_N: Sitio = Sitio(S, 0x8f2, 0);
const TRAMA_LINEA: Sitio = Sitio(S, 0x900, 0);
const TRAMA_LINEA_COMPRIMIDA: Sitio = Sitio(S, 0x901, 0);
const TRAMA_MODO: Sitio = Sitio(S, 0x908, 0);

const SONIDO_FORMATO2: Sitio = Sitio(S, 0x91d, 0);
const SONIDO_CANAL0: Sitio = Sitio(S, 0x920, 0);
const SONIDO_CANAL1: Sitio = Sitio(S, 0x921, 0);
const SONIDO_CANAL2: Sitio = Sitio(S, 0x927, 0);
const SONIDO_FORMATO: Sitio = Sitio(S, 0x92a, 0);
const SONIDO_AVISO: Sitio = Sitio(S, 0x92b, 0);
const SONIDO_FUENTE: Sitio = Sitio(S, 0x92d, 0);
const SONIDO_MEMORIA: Sitio = Sitio(S, 0x92f, 0);
const PAQUETES: Sitio = Sitio(S, 0x931, 0);

/// El reloj con que la imagen entra al codificador.
const RELOJ_FLUJO: Sitio = Sitio(2, 0x59, 0);
const COMPUERTAS3: Sitio = Sitio(2, 0x5a, 0);
const COMPUERTAS6: Sitio = Sitio(1, 0xa9, 0);
/// El divisor del reloj de sonido desde el reloj de alta velocidad.
const SONIDO_FASE: Sitio = Sitio(2, 0x61, 0);
const SONIDO_MODULO: Sitio = Sitio(2, 0x62, 0);

/// Registros de control del monitor.
const M_VERSION: u8 = 0x01;
const M_VERSION_PROPIA: u8 = 0x02;
const M_CAMBIOS: u8 = 0x10;
const M_VELOCIDAD: u8 = 0x31;
const M_PRUEBAS: u8 = 0x35;
const M_ESTADO: u8 = 0x40;
const M_PATRONES: u8 = 0x41;
/// En `M_CAMBIOS`.
const PUEDE_EMPEZAR: u8 = 1 << 4;
const PIDE_PATRON: u8 = 1 << 5;

/// Ajustes de señal que ofrece la gráfica, además del 0.
const AJUSTES: u8 = 3;
/// Plazo de cada parte del entrenamiento, algo más que los 200 ms de la norma.
const PLAZO_US: u64 = 220_000;
const PASO_US: u64 = 2_000;

fn reloj_flujo(p: Puerto, otg: usize, si: bool) {
    match p.g.version {
        (3, 0, _) => {}
        v @ (3, 1, 2 | 5 | 6) => {
            let directo = if v.2 == 2 { 1 << 4 } else { 1 << 16 };
            p.cx(RELOJ_FLUJO, 0, 0, 3 | directo, u32::from(si) | directo);
        }
        v => {
            if v >= (3, 5, 0) && v.0 == 3 {
                p.cx(COMPUERTAS3, 0, 0, 1, 1);
                p.cx(COMPUERTAS6, 0, 0, 1 << 15, 1 << 15);
            }
            // Hasta la 3.2 tiene además un divisor, que se deja de lado.
            let directo = if v < (3, 5, 0) { 1 << 4 } else { 0 };
            p.cx(RELOJ_FLUJO, 0, 0, 1 << 3 | 7 | directo, if si { 1 << 3 | otg as u32 | directo } else { directo });
        }
    }
}

fn transmisor(p: Puerto, atom: &mut Atom, c: &Conexion, r: &Ritmo, accion: AccionTransmisor, ajuste: u8, khz: u32) -> R<()> {
    atom.transmisor(
        p.regs,
        &Transmisor {
            phy: c.fisico as u8,
            accion,
            modo_o_ajuste: ajuste,
            carriles: r.carriles(),
            reloj_simbolo_khz: khz,
            hpd: c.presencia.map_or(0, |h| h as u8 + 1),
            digs: 1 << c.fisico,
            conector: c.objeto,
            hpo: 0,
        },
    )
}

/// Pone el paquete `n` (0 a 14); `None` lo quita.
pub fn paquete(p: Puerto, n: u32, bytes: Option<&[u8; 32]>) -> R<()> {
    if let Some(b) = bytes {
        // Desde la suma: 29 bytes de paquete y el resto en cero.
        let mut datos = [0; 32];
        datos[..29].copy_from_slice(&b[3..]);
        flujo::guardar_en(p, PAQUETES, 0, n, [b[0], b[1], b[2], 0], &datos)?;
    }
    mandar_paquete(p, n, bytes.is_some());
    Ok(())
}

/// Manda (o deja de mandar) en cada cuadro el paquete `n` ya guardado.
fn mandar_paquete(p: Puerto, n: u32, si: bool) {
    let lado = 4 * (n % 8);
    p.cx(TRAMA_GENERICOS, n / 8, 0, 3 << lado, if si { 3 << lado } else { 0 });
    let lado = 16 * (n % 2);
    p.cx(TRAMA_LINEAS, n / 2, 0, 0xffff << lado, if si { 2 << lado } else { 0 });
}

fn atributos(p: Puerto, c: &Camino, r: &Ritmo, edid: Option<&Edid>) -> R<()> {
    let hondo = u32::from(c.colores.bits.saturating_sub(8) / 2);
    p.cx(TRAMA_FORMATO, 0, 0, 1 | 3 << 8 | 3 << 16 | 3 << 24, u32::from(hondo != 0) | hondo << 8);
    // RGB, de una sola parte y sin comprimir.
    p.cx(FLUJO_COLA, 0, 0, if p.g.version.0 == 4 { 1 << 8 | 1 << 12 | 1 << 16 } else { 3 << 8 | 3 << 12 | 3 << 16 }, 0);
    p.ex(TRAMA_LINEA, 0, 0, c.modo.ancho | c.modo.h_total.saturating_sub(c.modo.ancho) << 16);
    p.cx(TRAMA_MODO, 0, 0, 3, if r.prestado { 2 } else { 0 });
    p.cx(TRAMA_PAQUETES, 0, 0, 0x1f, r.paquetes);
    p.ex(TRAMA_LINEA_COMPRIMIDA, 0, 0, 0);
    // El paquete general en cada cuadro y el del sonido en la línea 2.
    p.cx(TRAMA_VBI, 0, 0, 3 | 1 << 8 | 1 << 12 | 0x7fff << 16, 3 | 1 << 12 | 2 << 16);
    p.cx(SONIDO_AVISO, 0, 0, 1 << 7, 1 << 7);
    silenciar(p, false);

    let propio = infoframe::vendor_hdmi(&c.modo);
    let hdr = c.colores.hdr.map(|m| infoframe::hdr(Some(&m)));
    paquete(p, 0, Some(&infoframe::avi_con(&c.modo, edid, Codificacion::Rgb, c.colores.colorimetria)))?;
    paquete(p, 1, (infoframe::vic_hdmi(&c.modo) != 0).then_some(&propio))?;
    paquete(p, 3, Some(&infoframe::spd("Nuvarok", "Radeon")))?;
    paquete(p, 4, hdr.as_ref())
}

/// El aviso de que lo que sigue no se muestra.
pub fn silenciar(p: Puerto, si: bool) {
    p.cx(TRAMA_GENERAL, 0, 0, 1, u32::from(si));
}

/// Pone el patrón que pide cada carril (4 bits por carril, contados desde 1).
fn patrones(p: Puerto, pedidos: u16) {
    p.cx(ENLACE_CONFIG, 0, 0, ENTRENANDO, ENTRENANDO);
    for k in 0..4 {
        if let n @ 1..=8 = u32::from(pedidos >> (4 * k) & 0xf) {
            p.cx(ENLACE_CONFIG, 0, 0, 0xf << (16 + 4 * k), (n - 1) << (16 + 4 * k));
        }
    }
}

fn entrenar(p: Puerto, atom: &mut Atom, c: &Conexion, r: &Ritmo) -> R<()> {
    let leer = |reg: u8| -> R<u8> {
        let mut v = [0u8];
        c.control_leer(p, reg, &mut v)?;
        Ok(v[0])
    };
    let sondear = |que: &str, reg: u8, bit: u8| -> R<()> {
        let mut pasado = 0;
        loop {
            let v = leer(reg)?;
            if v & bit != 0 {
                return Ok(());
            }
            if pasado >= PLAZO_US {
                return Err(falla!("el monitor HDMI {} en {} ms: {:#x}", que, PLAZO_US / 1_000, v));
            }
            p.dormir(PASO_US);
            pasado += PASO_US;
        }
    };
    // Un analizador puede pedir la señal sin realce de algún tipo.
    let pruebas = leer(M_PRUEBAS)?;
    let (sin_enfasis, sin_previo) = (pruebas & 1 << 1 != 0 || pruebas & 1 << 3 != 0, pruebas & 1 << 2 != 0 || pruebas & 1 << 3 != 0);
    let mut ajustar = |nivel: u8| {
        let v = nivel | u8::from(sin_previo) << 5 | u8::from(sin_enfasis) << 6;
        // Para esto AMD da el reloj en decenas de kHz.
        transmisor(p, atom, c, r, AccionTransmisor::Voltaje, v, r.caracter_khz() / 10)
    };
    c.control_escribir(p, M_VELOCIDAD, 0)?;
    match leer(M_VERSION)? {
        0 => return Err(falla!("el monitor no tiene los registros de control de HDMI 2.1")),
        1 => c.control_escribir(p, M_VERSION_PROPIA, 1)?,
        _ => {}
    }
    sondear("no quedó listo para entrenar", M_ESTADO, 1 << 6)?;
    c.control_escribir(p, M_CAMBIOS, PIDE_PATRON)?;
    let mut nivel = 0;
    ajustar(nivel)?;
    c.control_escribir(p, M_VELOCIDAD, r.velocidad | AJUSTES << 4)?;

    let desde = p.ahora_ns();
    let mut ultimo = 0u16;
    // El cuarto carril no cuenta si son tres.
    let cuentan = if r.carriles() == 3 { 0x0fff } else { 0xffff };
    while p.ahora_ns().saturating_sub(desde) < PLAZO_US * 1_000 {
        if leer(M_CAMBIOS)? & PIDE_PATRON == 0 {
            p.dormir(PASO_US);
            continue;
        }
        let mut b = [0u8; 2];
        c.control_leer(p, M_PATRONES, &mut b)?;
        ultimo = u16::from_le_bytes(b) & cuentan;
        c.control_escribir(p, M_CAMBIOS, PIDE_PATRON)?;
        let alguno = |que: u16| (0..r.carriles()).any(|k| ultimo >> (4 * k) & 0xf == que);
        if ultimo == 0 {
            return Ok(());
        } else if alguno(3) {
            // Pide esperar con lo que hay.
        } else if alguno(0xf) {
            return Err(falla!("el monitor pide una velocidad menor que {:?}, y el modo no cabe en ella", r));
        } else if alguno(0xe) {
            nivel = if nivel < AJUSTES { nivel + 1 } else { 0 };
            ajustar(nivel)?;
        } else {
            patrones(p, ultimo);
        }
    }
    let _ = c.control_escribir(p, M_VELOCIDAD, 0);
    Err(falla!("el monitor HDMI no terminó de entrenar {:?}: pidió {:#06x}, ajuste {}", r, ultimo, nivel))
}

fn encender_enlace(p: Puerto, r: &Ritmo) -> R<()> {
    if matches!(p.g.version, (3, 5 | 6, _)) {
        p.cx(ENLACE_MEMORIA, 0, 0, 1, 1);
        p.esperax("despertar la memoria del enlace HDMI", ENLACE_MEMORIA, 0, 0, 3 << 4, 0, 1_000)?;
    }
    p.cx(ENLACE_RELOJ, 0, 0, 1, 1);
    p.cx(ENLACE_CONFIG, 0, 0, 1, u32::from(r.carriles() == 4));
    p.cx(ENLACE, 0, 0, 1 | 1 << 4, 1 << 4);
    p.cx(ENLACE, 0, 0, 1 << 4, 0);
    p.cx(ENLACE, 0, 0, 1, 1);
    Ok(())
}

/// Entrena el enlace y deja el flujo listo, sin imagen todavía.
pub fn encender(p: Puerto, atom: &mut Atom, c: &Camino, r: &Ritmo, edid: Option<&Edid>) -> R<()> {
    let k = &c.conexion;
    hpo::abrir(p, c.otg, &Alto::Hdmi(*r));
    if p.g.version.0 == 4 {
        // Ahí la memoria de los paquetes ya lo necesita.
        reloj_flujo(p, c.otg, true);
    }
    atributos(p, c, r, edid)?;
    let _ = relojes::voltaje_enlace(p, r.caracter_khz());
    transmisor(p, atom, k, r, AccionTransmisor::Encender, ModoSenal::Frl as u8, r.caracter_khz())?;
    encender_enlace(p, r)?;
    let mut ultimo = Ok(());
    for vez in 0..4 {
        if vez > 0 {
            p.dormir(200_000);
        }
        ultimo = entrenar(p, atom, k, r);
        if ultimo.is_ok() {
            break;
        }
    }
    ultimo?;
    p.cx(ENLACE_CONFIG, 0, 0, ENTRENANDO, 0);
    // El monitor dice cuándo recibe imagen; si calla se verá en `verificar`.
    for _ in 0..100 {
        let mut v = [0u8];
        k.control_leer(p, M_CAMBIOS, &mut v)?;
        if v[0] & PUEDE_EMPEZAR != 0 {
            k.control_escribir(p, M_CAMBIOS, PUEDE_EMPEZAR)?;
            break;
        }
        p.dormir(PASO_US);
    }
    reloj_flujo(p, c.otg, true);
    p.cx(FLUJO_RELOJ, 0, 0, 1, 1);
    p.cx(TRAMA, 0, 0, 1, 0);
    hpo::reiniciar(p, TRAMA, 0, 1 << 4, 1 << 8);
    if p.g.version.0 == 3 {
        p.cx(FLUJO_COLA2, 0, 0, 1 << 12, 1 << 12);
    }
    p.cx(TRAMA_DOBLE, 0, 0, 1 << 12, 1 << 12);
    p.cx(FLUJO_FUENTE, 0, 0, 7, c.otg as u32);
    Ok(())
}

/// Empieza a mandar la imagen.
pub fn destapar(p: Puerto) {
    p.cx(FLUJO_COLA, 0, 0, 1, 0);
    hpo::reiniciar(p, FLUJO_COLA, 0, 1 << 4, 1 << 20);
    p.cx(TRAMA, 0, 0, 1, 1);
    p.cx(FLUJO_COLA, 0, 0, 1, 1);
}

/// Corta el flujo y el enlace, con los tiempos todavía andando.
pub fn apagar(p: Puerto, atom: &mut Atom, c: &Camino, r: &Ritmo) -> R<()> {
    p.cx(FLUJO_COLA, 0, 0, 1, 0);
    p.cx(TRAMA, 0, 0, 1, 0);
    (0..15).for_each(|n| mandar_paquete(p, n, false));
    p.cx(FLUJO_RELOJ, 0, 0, 1, 0);
    reloj_flujo(p, c.otg, false);
    // Desenchufado no contesta, y no importa.
    let _ = c.conexion.control_escribir(p, M_VELOCIDAD, 0);
    p.cx(ENLACE_CONFIG, 0, 0, ENTRENANDO | 0xffff << 16, ENTRENANDO);
    p.cx(ENLACE, 0, 0, 1, 0);
    p.cx(ENLACE_RELOJ, 0, 0, 1, 0);
    transmisor(p, atom, &c.conexion, r, AccionTransmisor::Apagar, ModoSenal::Frl as u8, r.caracter_khz())
}

/// El monitor recibe el enlace: reloj y carriles enganchados.
pub fn sano(p: Puerto, c: &Conexion, r: &Ritmo) -> R<()> {
    let mut v = [0u8; 2];
    c.control_leer(p, M_ESTADO, &mut v)?;
    // El reloj, y del segundo carril en adelante hasta los que haya.
    let bien = (1u8 << (r.carriles() + 1)) - 1;
    if v[0] & bien == bien { Ok(()) } else { Err(falla!("el monitor HDMI no engancha {:?}: estado {:02x?}", r, v)) }
}

/// Los registros del enlace, para el informe.
pub fn estado(p: Puerto) -> alloc::string::String {
    let leidos: Vec<u32> = [ENLACE, ENLACE_CONFIG, TRAMA, FLUJO_COLA, TRAMA_GENERICOS].into_iter().map(|r| p.lx(r, 0, 0)).collect();
    alloc::format!("HDMI 2.1: enlace, ajuste, trama, cola y paquetes {:#x?}", leidos)
}

/// El extremo de audio que suena por aquí, si alguno.
pub fn extremo(p: Puerto) -> Option<usize> {
    (p.lx(SONIDO_FORMATO, 0, 0) & 1 != 0).then(|| (p.lx(SONIDO_FUENTE, 0, 0) & 7) as usize)
}

/// El reloj de muestras sale del de alta velocidad. Dice si esta gráfica lo
/// hace así; las demás lo sacan del reloj de píxel, como en HDMI normal.
pub fn reloj_de_muestras(p: Puerto) -> R<bool> {
    if p.g.version.0 != 3 || p.g.version.1 == 0 {
        return Ok(false);
    }
    p.ex(SONIDO_MODULO, 0, 0, rapido(p.regs, true)?.saturating_mul(1000));
    p.ex(SONIDO_FASE, 0, 0, 24_000_000);
    Ok(true)
}

/// Une el extremo de audio con el flujo, en silencio. `canales`: los que suenan.
pub fn preparar_sonido(p: Puerto, caracter_khz: u32, extremo: usize, canales: u32) {
    p.cx(SONIDO_MEMORIA, 0, 0, 3 << 4, 0);
    p.cx(SONIDO_FORMATO, 0, 0, 1, 0);
    p.cx(SONIDO_FORMATO, 0, 0, 1 << 26, 1 << 26);
    p.cx(SONIDO_FORMATO2, 0, 0, 1 | 1 << 28 | 0xff << 8, canales << 8);
    p.cx(SONIDO_CANAL0, 0, 0, 0xf << 20 | 3 << 28, 1 << 20);
    p.cx(SONIDO_CANAL1, 0, 0, 0xf << 20, 2 << 20);
    p.cx(SONIDO_CANAL2, 0, 0, 0xff_ffff, 0x87_6543);
    p.cx(TRAMA_RELOJ_SONIDO, 0, 0, 1 << 8 | 1 << 12 | 1 << 31, 1 << 12);
    // Los de la norma para cada reloj de carácter: N y CTS.
    let tabla: [(u32, u32); 3] = match caracter_khz {
        166_667 => [(4224, 171_875), (5292, 156_250), (5760, 156_250)],
        333_333 => [(4032, 328_125), (5292, 312_500), (6048, 328_125)],
        444_444 => [(4032, 437_500), (3969, 312_500), (6048, 437_500)],
        555_555 => [(3456, 468_750), (3969, 390_625), (5184, 468_750)],
        _ => [(3072, 500_000), (3969, 468_750), (4752, 515_625)],
    };
    for (i, (n, cts)) in (0u32..).zip(tabla) {
        p.cx(TRAMA_N, 2 * i, 0, 0xf_ffff << 12, cts << 12);
        p.cx(TRAMA_N, 2 * i + 1, 0, 0xf_ffff, n);
    }
    p.cx(SONIDO_FUENTE, 0, 0, 7, extremo as u32);
    // Lo que se dice del sonido sale de lo que se le fija al códec.
    p.cx(SONIDO_AVISO, 0, 0, 1 << 6 | 1 << 7, 1 << 7);
    p.cx(TRAMA_VBI, 0, 0, 3 << 12, 3 << 12);
}

pub fn sonar(p: Puerto, si: bool) {
    p.cx(SONIDO_FORMATO, 0, 0, 1, u32::from(si));
    if !si {
        p.cx(TRAMA_VBI, 0, 0, 3 << 12, 0);
    }
}
