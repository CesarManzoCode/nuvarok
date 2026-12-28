//! El enlace DisplayPort: capacidades del monitor, entrenamiento y el flujo de video.

use super::conector::Conexion;
use super::registros::*;
use super::{doce, flujo, hpo, relojes};
use super::calculo::Tiempos;
use super::salida::Colores;
use crate::atom::{AccionTransmisor, Atom, ModoSenal, Transmisor};
use alloc::vec::Vec;
use crate::interfaz::R;
use controlador::familias::video::{Codificacion, Colorimetria};
use pantalla::infoframe;

/// En `DP_FISICO`: la corrección de errores.
const FEC_ENCENDIDO: u32 = 1 << 4;
const FEC_LISTO: u32 = 1 << 5;

/// Un enlace entrenado: carriles y velocidad en múltiplos de 270 MHz, o el
/// código del DPCD de las de 128b/132b: 1 son 10 Gb/s, 4 son 13,5 y 2 son 20.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enlace {
    pub carriles: u8,
    pub velocidad: u8,
}

/// Velocidades de DP 1.4, de mayor a menor (8,1, 5,4, 2,7 y 1,62 Gb/s).
const VELOCIDADES: [u8; 4] = [30, 20, 10, 6];

impl Enlace {
    /// Es de los de 128b/132b.
    pub fn es_alto(&self) -> bool {
        matches!(self.velocidad, 1 | 2 | 4)
    }

    /// Reloj de símbolo, en kHz: un byte por carril y ciclo, o la décima parte
    /// de los bits en los de 128b/132b.
    pub fn simbolo_khz(&self) -> u32 {
        match self.velocidad {
            1 => 1_000_000,
            2 => 2_000_000,
            4 => 1_350_000,
            v => u32::from(v) * 27_000,
        }
    }

    /// Un enlace normal alcanza para esos bits por punto (en dieciseisavos), con lo que se pierde
    /// en el espectro ensanchado y, si va, en corregir errores.
    pub fn alcanza(&self, pixel_khz: u32, bpp_16: u32, fec: bool) -> bool {
        let util = if fec { 970 } else { 994 };
        u64::from(pixel_khz) * u64::from(bpp_16) * 125 <= u64::from(self.simbolo_khz()) * u64::from(self.carriles) * 16 * util
    }
}

/// Lo que dice el monitor de su enlace.
#[derive(Clone, Debug)]
pub struct Capacidades {
    pub maximo: Enlace,
    /// Las velocidades que admite, de mayor a menor. Un panel puede tener las
    /// suyas en una tabla: entonces se piden por su lugar en ella.
    velocidades: Vec<(u8, Option<u8>)>,
    /// Las de 128b/132b que tienen los dos lados, de mayor a menor.
    pub altas: Vec<u8>,
    /// Un panel que pide su propio arranque del aleatorizador.
    alterno: bool,
    /// Corrige errores del enlace.
    pub fec: bool,
    mejorado: bool,
    patron3: bool,
    patron4: bool,
}

pub fn capacidades(p: Puerto, c: &Conexion) -> R<Capacidades> {
    let mut v = c.dpcd_leer(p, 0, 16)?;
    // Los monitores 1.3 en adelante ponen lo verdadero en la zona extendida.
    if v[0xe] & 0x80 != 0 {
        if let Ok(e) = c.dpcd_leer(p, 0x2200, 16) {
            v = e;
        }
    }
    let carriles = v[2] & 0x1f;
    if !matches!(carriles, 1 | 2 | 4) {
        return Err(falla!("el monitor DP declara {} carriles: {:02x?}", carriles, v));
    }
    let carriles = carriles.min(c.pares_usb_c(p)?);
    let mut velocidades: Vec<_> = VELOCIDADES.iter().filter(|&&x| x <= v[1].min(c.dp_maxima)).map(|&x| (x, None)).collect();
    if velocidades.is_empty() && c.es_panel() {
        // En pasos de 200 kHz por carril: 270 Mb/s son 1350.
        let tabla = c.dpcd_leer(p, 0x10, 16)?;
        velocidades = tabla
            .chunks_exact(2)
            .map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])))
            .zip(0u8..)
            .filter(|&(paso, _)| paso > 0 && paso % 1350 == 0 && paso / 1350 <= u32::from(c.dp_maxima))
            .map(|(paso, lugar)| ((paso / 1350) as u8, Some(lugar)))
            .collect();
        velocidades.sort_by(|a, b| b.0.cmp(&a.0));
    }
    let Some(&(velocidad, _)) = velocidades.first() else {
        return Err(falla!("el monitor DP declara una velocidad que no existe: {:02x?}", v));
    };
    // Solo si dice que sabe esa codificación.
    let altas = match c.altas {
        0 => Vec::new(),
        _ if v[6] & 2 == 0 => Vec::new(),
        propias => hpo::velocidades(propias & c.dpcd_leer(p, 0x2215, 1).map_or(0, |x| x[0])),
    };
    Ok(Capacidades {
        velocidades,
        altas,
        alterno: c.es_panel() && v[0xd] & 1 != 0,
        maximo: Enlace { carriles, velocidad },
        // Desde DisplayPort 1.4.
        fec: v[0] >= 0x14 && c.dpcd_leer(p, 0x90, 1).is_ok_and(|x| x[0] & 1 != 0),
        mejorado: v[2] & 0x80 != 0,
        patron3: v[2] & 0x40 != 0,
        patron4: v[3] & 0x80 != 0,
    })
}

fn transmisor(regs: Puerto, atom: &mut Atom, c: &Conexion, e: &Enlace, accion: AccionTransmisor, modo: u8, carriles: u8) -> R<()> {
    atom.transmisor(
        regs.regs,
        &Transmisor {
            phy: c.fisico as u8,
            accion,
            modo_o_ajuste: modo,
            carriles,
            reloj_simbolo_khz: e.simbolo_khz(),
            hpd: c.presencia.map_or(0, |h| h as u8 + 1),
            digs: 0,
            conector: c.objeto,
            hpo: 0,
        },
    )
}

/// Pone en el cable un patrón de entrenamiento (1 a 4).
fn patron(p: Puerto, f: usize, cual: u8) {
    let d = |r| inst(r, PASO_DIG, f);
    p.c(d(DP_PATRON), 3, u32::from(cual - 1));
    p.c(d(DP_ENLACE), 1 << 4, 0);
    p.c(d(DP_FISICO), 0xf | 1 << 16, 0);
    p.c(d(DP_PRBS), 1, 0);
}

/// Vuelve a mandar símbolos normales por el enlace ya entrenado.
fn normal(p: Puerto, f: usize, mejorado: bool, alterno: bool) {
    let d = |r| inst(r, PASO_DIG, f);
    p.e(d(DP_MODO_PANEL), u32::from(alterno));
    p.c(d(DP_TRAMA), 0x3_ffff | 1 << 24 | 1 << 28, 0x2000 | u32::from(mejorado) << 28);
    p.c(d(DP_ALEATORIO), 0x3ff << 8, 0x1ff << 8);
    p.c(d(DP_ENLACE), 1 << 4, 1 << 4);
    p.c(d(DP_FISICO), 0xf | 1 << 16, 0);
    p.c(d(DP_PRBS), 1, 0);
}

/// Enciende el transmisor y entrena el enlace para `pixel_khz`. Empieza por lo
/// más rápido que aguantan los dos lados y baja hasta que uno funcione.
///
/// Para varios monitores (`modo` `DpMst`) se pide con 0 kHz: el más grande.
pub fn entrenar(p: Puerto, atom: &mut Atom, c: &Conexion, modo: ModoSenal, pixel_khz: u32, bpp_16: u32, fec: bool) -> R<Enlace> {
    let cap = capacidades(p, c)?;
    if modo == ModoSenal::Dp && c.dpcd_leer(p, 0x111, 1).is_ok_and(|v| v[0] & 1 != 0) {
        // Alguien lo dejó esperando varios flujos.
        c.dpcd_escribir(p, 0x111, &[0])?;
    }
    c.dpcd_escribir(p, 0x600, &[1])?;
    p.pausa(1_000);
    let mut ultimo = falla!("ningún enlace de hasta {:?} alcanza para {} kHz de {}/16 bits por punto", cap.maximo, pixel_khz, bpp_16);
    for carriles in [4u8, 2, 1] {
        for &(velocidad, lugar) in &cap.velocidades {
            let e = Enlace { carriles, velocidad };
            if carriles > cap.maximo.carriles || !e.alcanza(pixel_khz, bpp_16, fec) {
                continue;
            }
            match entrenar_uno(p, atom, c, &cap, e, lugar, modo, fec) {
                Ok(()) => return Ok(e),
                Err(f) => {
                    ultimo = falla!("{:?}: {}", e, f);
                    let _ = c.dpcd_escribir(p, 0x102, &[0]);
                    apagar_fisico(p, atom, c, &e)?;
                }
            }
        }
    }
    Err(falla!("el enlace DP no entrenó; lo último: {}", ultimo))
}

pub fn apagar_fisico(p: Puerto, atom: &mut Atom, c: &Conexion, e: &Enlace) -> R<()> {
    let r = transmisor(p, atom, c, e, AccionTransmisor::Apagar, ModoSenal::Dp as u8, e.carriles);
    p.c(inst(FISICO_CONTROL6, PASO_FISICO, c.fisico), FISICO_REF_DP, 0);
    r
}

fn entrenar_uno(p: Puerto, atom: &mut Atom, c: &Conexion, cap: &Capacidades, e: Enlace, lugar: Option<u8>, modo: ModoSenal, fec: bool) -> R<()> {
    let f = c.fisico;
    let fisico = inst(DP_FISICO, PASO_DIG, f);
    p.c(inst(FISICO_CONTROL6, PASO_FISICO, f), FISICO_REF_DP, FISICO_REF_DP);
    // Si el firmware de energía no lo conoce, el entrenamiento lo mostrará.
    let _ = relojes::voltaje_enlace(p, e.simbolo_khz());
    transmisor(p, atom, c, &e, AccionTransmisor::Encender, modo as u8, e.carriles)?;
    p.e(inst(DP_CARRILES, PASO_DIG, f), u32::from(e.carriles) - 1);
    c.dpcd_escribir(p, 0x107, &[0x10, 1])?;
    let velocidad = if lugar.is_some() { 0 } else { e.velocidad };
    c.dpcd_escribir(p, 0x100, &[velocidad, e.carriles | u8::from(cap.mejorado) << 7])?;
    if let Some(n) = lugar {
        c.dpcd_escribir(p, 0x115, &[n])?;
    }
    if c.es_panel() {
        let modo = c.dpcd_leer(p, 0x10a, 1)?[0];
        if modo & 1 != u8::from(cap.alterno) {
            c.dpcd_escribir(p, 0x10a, &[modo ^ 1])?;
        }
    }

    // La corrección de errores se anuncia antes de entrenar y empieza después.
    if fec {
        c.dpcd_escribir(p, 0x120, &[1])?;
        p.c(fisico, FEC_ENCENDIDO | FEC_LISTO, FEC_LISTO);
    } else if p.l(fisico) & FEC_LISTO != 0 {
        c.dpcd_escribir(p, 0x120, &[0])?;
        p.c(fisico, FEC_ENCENDIDO | FEC_LISTO, 0);
    }

    let mut ajuste = [0u8; 4];
    let n = usize::from(e.carriles);
    // Primera parte: que el monitor enganche el reloj de cada carril.
    patron(p, f, 1);
    aplicar(p, atom, c, &e, &ajuste)?;
    c.dpcd_escribir(p, 0x102, &[0x21])?;
    c.dpcd_escribir(p, 0x103, &con_topes(&ajuste)[..n])?;
    let mut iguales = 0;
    let mut vueltas = 0;
    loop {
        p.pausa(100);
        let estado = c.dpcd_leer(p, 0x202, 6)?;
        if (0..n).all(|k| carril(&estado, k) & 1 != 0) {
            break;
        }
        let en_tope = ajuste[..n].iter().all(|a| a & 3 == 3);
        let nuevo = pedido(&estado);
        iguales = if nuevo[..n] == ajuste[..n] { iguales + 1 } else { 0 };
        vueltas += 1;
        if en_tope || iguales >= 5 || vueltas >= 20 {
            return Err(falla!("sin reloj: estado {:02x?}, ajuste {:02x?}", estado, &ajuste[..n]));
        }
        ajuste = nuevo;
        aplicar(p, atom, c, &e, &ajuste)?;
        c.dpcd_escribir(p, 0x103, &con_topes(&ajuste)[..n])?;
    }
    // Segunda parte: ecualizar y alinear los carriles.
    let (cual, codigo) = match () {
        () if e.velocidad == 30 && cap.patron4 => (4, 0x07),
        () if e.velocidad >= 20 && cap.patron3 => (3, 0x23),
        () => (2, 0x22),
    };
    patron(p, f, cual);
    c.dpcd_escribir(p, 0x102, &[codigo])?;
    for _ in 0..6 {
        p.pausa(400);
        let estado = c.dpcd_leer(p, 0x202, 6)?;
        if !(0..n).all(|k| carril(&estado, k) & 1 != 0) {
            return Err(falla!("perdió el reloj al ecualizar: estado {:02x?}", estado));
        }
        if estado[2] & 1 != 0 && (0..n).all(|k| carril(&estado, k) & 7 == 7) {
            c.dpcd_escribir(p, 0x102, &[0])?;
            normal(p, f, cap.mejorado, cap.alterno);
            if fec {
                // Primero tienen que pasar mil símbolos.
                p.pausa(10);
                p.c(fisico, FEC_ENCENDIDO, FEC_ENCENDIDO);
            }
            return Ok(());
        }
        ajuste = pedido(&estado);
        aplicar(p, atom, c, &e, &ajuste)?;
        c.dpcd_escribir(p, 0x103, &con_topes(&ajuste)[..n])?;
    }
    Err(falla!("no ecualizó: estado {:02x?}, ajuste {:02x?}", c.dpcd_leer(p, 0x202, 6)?, &ajuste[..n]))
}

/// Los cuatro bits de estado del carril `k`.
pub fn carril(estado: &[u8], k: usize) -> u8 {
    estado[k / 2] >> (4 * (k % 2)) & 0xf
}

/// El voltaje (bits 0-1) y preénfasis (3-4) que pide el monitor para cada
/// carril; entre los dos no pueden pasar de 3.
fn pedido(estado: &[u8]) -> [u8; 4] {
    core::array::from_fn(|k| {
        let v = carril(&estado[4..], k);
        let voltaje = v & 3;
        voltaje | (v >> 2).min(3 - voltaje) << 3
    })
}

/// Marca los valores que ya no pueden subir, como los espera el monitor.
fn con_topes(ajuste: &[u8; 4]) -> [u8; 4] {
    ajuste.map(|a| {
        let (v, e) = (a & 3, a >> 3 & 3);
        a | u8::from(v == 3) << 2 | u8::from(v + e == 3) << 5
    })
}

fn aplicar(p: Puerto, atom: &mut Atom, c: &Conexion, e: &Enlace, ajuste: &[u8; 4]) -> R<()> {
    // Con esta acción, `carriles` es el número del carril que se ajusta.
    (0..e.carriles).try_for_each(|k| transmisor(p, atom, c, e, AccionTransmisor::Voltaje, ajuste[usize::from(k)], k))
}

/// El enlace sigue entrenado, según el monitor.
pub fn sano(p: Puerto, c: &Conexion, e: &Enlace) -> R<()> {
    let estado = c.dpcd_leer(p, 0x202, 6)?;
    if e.es_alto() {
        return if hpo::sano(&estado, e.carriles) { Ok(()) } else { Err(falla!("el monitor DP perdió el enlace {:?}: estado {:02x?}", e, estado)) };
    }
    if estado[2] & 1 != 0 && (0..usize::from(e.carriles)).all(|k| carril(&estado, k) & 7 == 7) {
        return Ok(());
    }
    Err(falla!("el monitor DP perdió el enlace {:?}: estado {:02x?}", e, estado))
}

/// La colorimetría no es la normal: solo se puede decir con un paquete, y el
/// monitor tiene que saber leerlo.
pub fn con_paquete(k: &Colores) -> bool {
    // BT.601 y BT.709 de YCbCr caben en los atributos del flujo.
    k.es_420() || match k.colorimetria {
        Colorimetria::Normal => false,
        Colorimetria::Bt601 | Colorimetria::Bt709 => !k.es_ycbcr(),
        Colorimetria::Bt2020 | Colorimetria::DciP3 => true,
    }
}

/// El monitor entiende la colorimetría dicha por paquete.
pub fn entiende_colorimetria(p: Puerto, c: &Conexion) -> bool {
    c.dpcd_leer(p, 0x2210, 1).is_ok_and(|v| v[0] & 1 << 3 != 0)
}

/// Los paquetes que acompañan al video, con su número: la colorimetría (0) y
/// los metadatos de HDR (3).
pub fn que_paquetes(k: &Colores) -> Vec<(u32, [u8; 4], [u8; 32])> {
    let mut van = Vec::new();
    if con_paquete(k) {
        let mut datos = [0u8; 32];
        // Bits 7:4 la codificación, 3:0 la colorimetría de esa codificación.
        let codificacion = match k.codificacion {
            Codificacion::Ycc444 => 1,
            Codificacion::Ycc422 => 2,
            Codificacion::Ycc420 => 3,
            Codificacion::Automatica | Codificacion::Rgb => 0,
        };
        datos[16] = codificacion << 4
            | match (k.es_ycbcr(), k.colorimetria) {
                (false, Colorimetria::Bt2020) => 6,
                (false, Colorimetria::DciP3) => 4,
                (false, _) | (true, Colorimetria::Bt601) => 0,
                (true, Colorimetria::Bt2020) => 7,
                (true, _) => 1,
            };
        // El bit 7 dice rango limitado.
        datos[17] = (k.bits.saturating_sub(6)) / 2 | u8::from(k.es_ycbcr()) << 7;
        van.push((0, [0, 7, 5, 0x13], datos));
    }
    if let Some(m) = &k.hdr {
        let (cabecera, datos) = infoframe::hdr_dp(Some(m));
        van.push((3, cabecera, datos));
    }
    van
}

/// Pone los paquetes en el codificador `fe` y quita los que ya no van.
pub fn paquetes(p: Puerto, fe: usize, k: &Colores) -> R<()> {
    let mut cuales = 0;
    for (n, cabecera, datos) in que_paquetes(k) {
        flujo::guardar_paquete(p, fe, n, cabecera, &datos)?;
        cuales |= 1 << (20 + n);
    }
    let r = inst(DP_SECUNDARIOS, PASO_DIG, fe);
    if cuales != 0 || p.l(r) & (1 << 20 | 1 << 23) != 0 {
        p.c(r, 1 << 20 | 1 << 23, cuales);
    }
    if cuales != 0 {
        p.c(r, 1, 1);
    }
    Ok(())
}

/// Describe el video dentro del flujo: formato y tiempos, en RGB.
pub fn describir(p: Puerto, fe: usize, t: &Tiempos, h_positivo: bool, v_positivo: bool, k: &Colores) {
    let d = |r| inst(r, PASO_DIG, fe);
    // 1 son 8 bits por color, 2 son 10 y 3 son 12.
    let hondo = u32::from(k.bits.saturating_sub(6) / 2);
    let pixeles = match k.codificacion {
        Codificacion::Ycc422 => 1,
        Codificacion::Ycc444 => 2,
        Codificacion::Ycc420 => 5,
        Codificacion::Automatica | Codificacion::Rgb => 0,
    };
    p.c(d(DP_PIXELES), 7 | 7 << 24, pixeles | hondo << 24);
    // Sin paquete VSC la colorimetría de YCbCr va aquí: rango limitado (bit 3),
    // BT.709 (bit 4) y el muestreo (bits 2:1).
    let ycbcr = if k.es_ycbcr() && !con_paquete(k) {
        let norma = u32::from(k.colorimetria != Colorimetria::Bt601) << 4;
        1 << 3 | norma | if k.codificacion == Codificacion::Ycc422 { 1 << 1 } else { 1 << 2 }
    } else {
        0
    };
    p.c(d(DP_COLORIMETRIA), 0xff << 24, hondo << 29 | ycbcr << 24);
    p.e(d(DP_MISC), if con_paquete(k) { 0x40 } else { 0 });
    let (ancho, alto) = (t.h_borrado - t.h_activo, t.v_borrado - t.v_activo);
    p.e(d(DP_TIEMPOS1), t.v_total | t.h_total << 16);
    p.e(d(DP_TIEMPOS2), t.v_activo | t.h_activo << 16);
    p.e(d(DP_TIEMPOS3), t.v_sinc | u32::from(!v_positivo) << 15 | t.h_sinc << 16 | u32::from(!h_positivo) << 31);
    p.e(d(DP_TIEMPOS4), alto | ancho << 16);
}

/// Empieza a mandar video por el enlace.
pub fn mostrar(p: Puerto, fe: usize, pixel_khz: u32, e: &Enlace) -> R<()> {
    let d = |r| inst(r, PASO_DIG, fe);
    const N: u32 = 0x8000;
    p.c(d(DP_MN), 1 << 8, 0);
    p.e(d(DP_N), N);
    p.e(d(DP_M), (u64::from(pixel_khz) * u64::from(N) / u64::from(e.simbolo_khz())) as u32);
    p.c(d(DP_MN), 1 << 8, 1 << 8);
    if doce::es(p) {
        // Ahí el bit con que las DCN reinician la cola la pone en marcha: se queda en 1.
        p.c(d(DIG_FE), DIG_REINICIAR_FIFO, DIG_REINICIAR_FIFO);
        p.c(d(DP_FIFO), 1, 0);
        p.pausa(100);
        p.c(d(DP_FLUJO), DP_FLUJO_ENCENDIDO, DP_FLUJO_ENCENDIDO);
        return Ok(());
    }
    p.c(d(DP_FLUJO), DP_FLUJO_ENCENDIDO, 0);
    p.espera("flujo DP detenido", d(DP_FLUJO), DP_FLUJO_ESTADO, 0, 110_000)?;
    p.c(d(DIG_FE), DIG_REINICIAR_FIFO, DIG_REINICIAR_FIFO);
    p.pausa(1);
    p.c(d(DIG_FE), DIG_REINICIAR_FIFO, 0);
    p.c(d(DP_FIFO), 1, 1);
    p.pausa(10);
    p.c(d(DP_FIFO), 1, 0);
    if let Some(cola) = p.g.cola_dp() {
        p.cx(cola, 0, fe, 1, 1);
    }
    p.pausa(100);
    p.c(d(DP_FLUJO), DP_FLUJO_ENCENDIDO, DP_FLUJO_ENCENDIDO);
    flujo::llenar(p, fe)
}

/// Deja de mandar video, al final de un cuadro.
pub fn callar(p: Puerto, fe: usize) -> R<()> {
    let d = |r| inst(r, PASO_DIG, fe);
    if p.l(d(DP_FLUJO)) & DP_FLUJO_ENCENDIDO == 0 {
        return Ok(());
    }
    p.c(d(DP_FLUJO), DP_FLUJO_ENCENDIDO | 3 << 8, 2 << 8);
    let r = p.espera("detener el flujo DP", d(DP_FLUJO), DP_FLUJO_ESTADO, 0, 110_000);
    p.c(d(DP_FIFO), 1, 1);
    r.map(drop)
}
