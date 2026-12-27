//! VP9 (perfiles 0 y 2): la parte del mensaje. Las referencias son las 8
//! ranuras de la norma, que aquí se llevan a huecos de la memoria interna.

use alloc::vec::Vec;

use video_flujo::vp9::{Cuadro, Flujo, cuadros};

use super::hevc::TRAMADO;
use super::mensaje::Datos;
use super::norma::{Norma, Preparado, leido};
use crate::interfaz::{Falla, R};

const LARGO: usize = 120;
pub const RANURAS: usize = 8;
/// Las 8 de la norma y la que se escribe.
pub const HUECOS: usize = RANURAS + 1;
const SIN_REFERENCIA: u8 = 0x7f;
/// Lo que ocupan las probabilidades y, detrás, los segmentos.
pub const PROBABILIDADES: usize = 2304;
const TABLA: usize = 2560;
const FILTRO_MAXIMO: i32 = 63;

pub struct Vp9 {
    flujo: Flujo,
    /// El hueco de cada ranura de la norma.
    ranuras: [Option<usize>; RANURAS],
    /// Las medidas de la imagen de cada hueco.
    medidas: [(u32, u32); HUECOS],
    salida_10: bool,
}

/// El nivel del filtro de bloques de cada segmento, referencia y modo.
fn niveles(c: &Cuadro) -> [u8; 64] {
    let f = &c.filtro;
    let s = &c.segmentacion;
    let base = i32::from(f.nivel);
    let escala = 1i32 << (f.nivel >> 5);
    let recortar = |v: i32| v.clamp(0, FILTRO_MAXIMO) as u8;
    let mut salida = [0u8; 64];
    for (segmento, fila) in salida.chunks_mut(8).enumerate() {
        let mut nivel = base;
        // La función 1 cambia el filtro del segmento.
        if s.encendida && s.funciones.get(segmento).is_some_and(|m| m & 2 != 0) {
            let v = s.datos.get(segmento).map_or(0, |d| i32::from(d[1]));
            nivel = i32::from(recortar(if s.absoluta { v } else { v + base }));
        }
        for (i, hueco) in fila.iter_mut().enumerate() {
            let (referencia, modo) = (i / 2, i % 2);
            *hueco = if !f.deltas_encendidos {
                nivel as u8
            } else if referencia == 0 {
                // Intra solo tiene un nivel.
                if modo == 0 { recortar(nivel + i32::from(f.de_referencia[0]) * escala) } else { 0 }
            } else {
                recortar(nivel + (i32::from(f.de_referencia[referencia]) + i32::from(f.de_modo[modo])) * escala)
            };
        }
        if !f.deltas_encendidos {
            fila[1] = 0;
        }
    }
    salida
}

impl Vp9 {
    pub fn nuevo(salida_10: bool) -> Vp9 {
        Vp9 { flujo: Flujo::default(), ranuras: [None; RANURAS], medidas: [(0, 0); HUECOS], salida_10 }
    }

    fn uno(&mut self, datos: &[u8]) -> R<Preparado> {
        let c = leido("VP9", self.flujo.cuadro(datos))?;
        if c.ya_hecho.is_some() {
            return Err(Falla::nueva("VP9: el cuadro repite uno ya decodificado: se muestra ese, sin decodificar nada"));
        }
        if c.bits > 10 {
            return Err(Falla::nueva("VP9: el motor lee 8 y 10 bits"));
        }
        if c.bits == 8 && self.salida_10 {
            return Err(Falla::nueva("VP9: un flujo de 8 bits se decodifica a NV12"));
        }
        if c.clave {
            self.ranuras = [None; RANURAS];
        }
        if !c.clave && !c.solo_intra {
            for &r in &c.referencias {
                let hueco = self.ranuras.get(usize::from(r)).copied().flatten().ok_or_else(|| {
                    Falla::nueva("VP9: falta una referencia: hay que seguir desde un cuadro clave")
                })?;
                if self.medidas.get(hueco) != Some(&(c.ancho, c.alto)) {
                    return Err(Falla::nueva("VP9: no soportado: referencias de otro tamaño que el cuadro"));
                }
            }
        }
        let actual = (0..HUECOS)
            .find(|h| !self.ranuras.contains(&Some(*h)))
            .ok_or_else(|| Falla::nueva("VP9: no queda hueco para el cuadro"))?;

        let mut m = Datos::nuevos(LARGO);
        let s = &c.segmentacion;
        let f = &c.filtro;
        let bits = [
            false,
            !c.clave,
            c.tolera_errores,
            c.solo_intra,
            c.alta_precision,
            c.refresca_contexto,
            c.paralelo,
            s.encendida,
            s.cambia_mapa,
            s.temporal,
            s.cambia_datos,
            f.deltas_encendidos,
            f.deltas_cambiados,
            c.usa_vectores_anteriores,
        ];
        m.u32(0, bits.iter().enumerate().fold(0, |v, (i, &b)| v | u32::from(b) << i));
        for (en, v) in [
            (4, c.contexto),
            (5, c.reinicia_contexto),
            (6, actual as u8),
            (7, c.filtro_de_interpolacion),
            (8, f.nivel),
            (9, f.nitidez),
            (74, c.q_base),
            (75, c.q_y_dc as u8),
            (76, c.q_uv_ac as u8),
            (77, c.q_uv_dc as u8),
            (78, c.log2_columnas),
            (79, c.log2_filas),
            // 4:2:0.
            (82, 1),
            (98, c.bits.saturating_sub(8)),
            (99, c.bits.saturating_sub(8)),
        ] {
            m.u8(en, u32::from(v));
        }
        m.bytes(10, &niveles(&c));
        for (i, hueco) in self.ranuras.iter().enumerate() {
            m.u8(83 + i, u32::from(hueco.map_or(SIN_REFERENCIA, |h| h as u8)));
        }
        for i in 0..3 {
            m.u8(91 + i, u32::from(c.referencias[i]));
            m.u8(94 + i, u32::from(c.sentido[i]));
        }
        if c.bits > 8 {
            if self.salida_10 {
                m.u8(100, 1);
                m.u8(101, 1);
            } else {
                m.u8(102, TRAMADO);
                m.u8(103, TRAMADO);
            }
        }
        m.u32(108, c.largo_comprimido);
        m.u32(112, c.largo_sin_comprimir);

        let mut tabla = Datos::nuevos(TABLA);
        if s.encendida {
            for (i, d) in s.datos.iter().enumerate() {
                let v = (d[0] as u32 & 0xffff)
                    | (d[1] as u32 & 0xff) << 16
                    | (d[2] as u32 & 0xf) << 24
                    | (d[3] as u32 & 0xf) << 28;
                tabla.u32(PROBABILIDADES + i * 4, v);
            }
            tabla.bytes(PROBABILIDADES + 32, &s.del_arbol);
            tabla.bytes(PROBABILIDADES + 39, &s.de_prediccion);
            tabla.u8(PROBABILIDADES + 42, u32::from(s.absoluta));
            tabla.bytes(PROBABILIDADES + 43, &s.funciones);
        }

        if let Some(m) = self.medidas.get_mut(actual) {
            *m = (c.ancho, c.alto);
        }
        for (i, r) in self.ranuras.iter_mut().enumerate() {
            if c.refresca & 1 << i != 0 {
                *r = Some(actual);
            }
        }
        Ok(Preparado { flujo: datos.to_vec(), parte: m.0, tabla: tabla.0, ancho: c.ancho, alto: c.alto, bits: c.bits })
    }
}

impl Norma for Vp9 {
    /// Un paquete puede traer dos cuadros (uno oculto y el que se muestra): se
    /// decodifican en orden al mismo destino.
    fn preparar(&mut self, datos: &[u8], _destino: u32, _referencias: &[u32]) -> R<Vec<Preparado>> {
        cuadros(datos).into_iter().map(|c| self.uno(c)).collect()
    }
}
