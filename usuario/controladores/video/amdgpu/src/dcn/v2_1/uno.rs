//! Lo que en DCN 1.0 (Raven, Picasso, Raven2 y Dalí) no está donde en las
//! demás: el negro lo ponen los tiempos y no el ajuste final, la curva de
//! salida va en cada tubería y no en la mezcla, y la apertura de memoria, el
//! aviso de las marcas y los paquetes HDMI 2 y 3 tienen otros registros. Todos
//! van con sus direcciones propias, sin pasar por la vista (I-087).

use super::calculo::Sincronia;
use super::gama::Curva;
use super::registros::*;
use crate::interfaz::R;

const PASO_HUBP1: u32 = 0xc4;
const PASO_DPP1: u32 = 0x11b;

/// `HUBPREQ_DEBUG_DB`: el bit 12 es lo que en las demás está en el control.
const AJUSTE_DB: Sitio = Sitio(2, 0x569, PASO_HUBP1);
/// Apertura de memoria: principio, final y a dónde va lo de afuera, cada uno
/// con su parte baja y su parte alta, en páginas de 4 KiB.
const APERTURA: Sitio = Sitio(2, 0x5a4, PASO_HUBP1);
const AVISO_DE_MARCAS: Sitio = Sitio(2, 0x51d, 0);
const DPP_RELOJ: Sitio = Sitio(2, 0xc3d, PASO_DPP1);
const LINEAS_FORMATO: Sitio = Sitio(2, 0xc7d, PASO_DPP1);
const GAMA_ENTRADA: Sitio = Sitio(2, 0xc9f, PASO_DPP1);
const MATRIZ_SALIDA: Sitio = Sitio(2, 0xcb7, PASO_DPP1);
/// Escala y desplazamiento de rojo, verde y azul, seguidos.
const ESCALA_COLOR: Sitio = Sitio(2, 0xcbe, PASO_DPP1);
const COLOR_REDONDEO: Sitio = Sitio(2, 0xd30, PASO_DPP1);
/// Curva de salida: control, índice, dato, memoria que se escribe y, después,
/// los registros de la memoria A y los de la B.
const CURVA: Sitio = Sitio(2, 0xced, PASO_DPP1);
const CURVA_A: u32 = 4;
const CURVA_B: u32 = 0x21;
/// Energía de las memorias de color; su estado es el siguiente.
const COLOR_ENERGIA: Sitio = Sitio(2, 0xd32, PASO_DPP1);
const NEGRO_COLOR: Sitio = Sitio(2, 0x1b63, PASO_OTG);
const NEGRO_AL_CUADRO: Sitio = Sitio(2, 0x1b5b, PASO_OTG);
/// Los paquetes HDMI 2 y 3: enviar, seguido y en qué línea.
const PAQUETES_23: Sitio = Sitio(2, 0x2095, PASO_DIG);

/// Este motor es una DCN 1.0.
pub fn es(p: Puerto) -> bool {
    p.g.version.0 == 1
}

/// Tapa con negro lo que sale por `otg`, o lo destapa.
pub fn negro(p: Puerto, otg: usize, si: bool) {
    p.ex(NEGRO_COLOR, 0, otg, 0);
    p.c(inst(OTG_BORRAR, PASO_OTG, otg), 1 << 8 | 1 << 16, u32::from(si) << 8);
    if si {
        p.cx(NEGRO_AL_CUADRO, 0, otg, 1 << 16, 0);
    }
}

/// La apertura de memoria de una tubería.
#[derive(Clone, Copy, Debug)]
pub struct Apertura([u32; 6]);

impl Apertura {
    pub fn tomar(p: Puerto, i: usize) -> Apertura {
        Apertura(core::array::from_fn(|k| p.lx(APERTURA, k as u32, i)))
    }

    /// La memoria de video entera; `base` y `tope` van de 16 en 16 MiB.
    pub fn propia(base: u32, tope: u32) -> Apertura {
        let inicio = u64::from(base) << 12;
        let fin = u64::from(tope) << 12 | 0xfff;
        // Lo de afuera va a la memoria del sistema (bit 28).
        Apertura([inicio as u32, (inicio >> 32) as u32 & 0xf, fin as u32, (fin >> 32) as u32 & 0xf, 0, 1 << 28])
    }

    pub fn poner(&self, p: Puerto, i: usize) {
        (0u32..).zip(self.0).for_each(|(k, v)| p.ex(APERTURA, k, i, v));
    }
}

/// La tubería recibe DISPCLK entero, no la mitad.
pub fn reloj_entero(p: Puerto, i: usize) {
    p.cx(DPP_RELOJ, 0, i, 1 << 24, 0);
}

/// Si la lectura empieza antes de que acabe la sincronía hay que decírselo.
pub fn tras_sincronia(p: Puerto, i: usize, s: &Sincronia, h_total: u32, v_activo: u32) {
    let espera = 2 * (s.cambio + s.cambio_ancho + s.listo) / h_total.max(1);
    let si = s.inicio.saturating_sub(espera) <= v_activo;
    p.cx(AJUSTE_DB, 0, i, 1 << 8 | 1 << 12, 1 << 8 | u32::from(si) << 12);
}

/// Lo que esta versión pone de más entre el formato y la mezcla: todo pasa sin
/// tocar, en enteros.
pub fn colores(p: Puerto, i: usize) {
    // Líneas guardadas con 10 bits por color, redondeando.
    p.cx(LINEAS_FORMATO, 0, i, 3 | 1 << 8 | 1 << 12 | 1 << 16 | 1 << 20, 1 << 12);
    // Entrada en enteros y sin curva.
    p.cx(GAMA_ENTRADA, 0, i, 3 | 3 << 26, 2 << 26);
    p.ex(MATRIZ_SALIDA, 0, i, 0);
    for k in 0..3 {
        // 1.0 con 13 bits de fracción.
        p.ex(ESCALA_COLOR, k, i, 0x2000 << 16);
    }
    p.cx(COLOR_REDONDEO, 0, i, 0xf, 8);
}

/// Pide que las marcas recién escritas entren.
pub fn estrenar_marcas(p: Puerto) {
    p.cx(AVISO_DE_MARCAS, 0, 0, 1 << 8, 0);
    p.cx(AVISO_DE_MARCAS, 0, 0, 1 << 8, 1 << 8);
}

/// Carga `curva` en la tubería `i`, o la quita con `None`. Tiene dos memorias:
/// se llena la que no se usa.
pub fn curva(p: Puerto, i: usize, curva: Option<&Curva>) -> R<()> {
    let Some(c) = curva else {
        p.ex(CURVA, 0, i, 0);
        return Ok(());
    };
    c.revisar()?;
    // Sin forzar el sueño de su memoria ni dejar que duerma sola.
    p.cx(COLOR_ENERGIA, 0, i, 3 << 4 | 1 << 6, 1 << 6);
    p.esperax("dar energía a la curva", COLOR_ENERGIA, 1, i, 3 << 2, 0, 1_000)?;
    // 3 usa la memoria A y 4 la B.
    let usa_b = p.lx(CURVA, 0, i) & 7 == 3;
    p.cx(CURVA, 3, i, 7 | 1 << 4, 7 | u32::from(usa_b) << 4);
    let regiones = if usa_b { CURVA_B } else { CURVA_A };
    super::gama::cargar(c, |n, v| p.ex(CURVA, regiones + n, i, v), |v| p.ex(CURVA, 2, i, v), || p.ex(CURVA, 1, i, 0));
    p.ex(CURVA, 0, i, if usa_b { 4 } else { 3 });
    Ok(())
}

/// Manda (o deja de mandar) el paquete HDMI `n`, de 0 a 3, en cada cuadro.
pub fn enviar_paquete(p: Puerto, fe: usize, n: u32, si: bool) {
    let sitio = if n < 2 { Sitio(2, HDMI_GENERICOS, PASO_DIG) } else { PAQUETES_23 };
    let lugar = n % 2;
    let mascara = 3 << (4 * lugar) | 0x3f << (16 + 8 * lugar);
    let valor = if si { 3 << (4 * lugar) | 2 << (16 + 8 * lugar) } else { 0 };
    p.cx(sitio, 0, fe, mascara, valor);
}
