//! AV1 (perfil 0, 8 y 10 bits): la parte del mensaje. Las 8 ranuras de la norma
//! se llevan a huecos de la memoria interna. El grano de película que pida el
//! flujo no se añade: la imagen sale sin él, que es la que usan como referencia
//! los cuadros que siguen.

use alloc::vec::Vec;

use video_flujo::av1::{CLAVE, Cuadro, Flujo, REFERENCIAS, SOLO_INTRA, Secuencia};

use super::hevc::TRAMADO;
use super::mensaje::Datos;
use super::norma::{Norma, Preparado, leido};
use crate::interfaz::{Falla, R};

const LARGO: usize = 3584;
const RANURAS: usize = 8;
/// Las 8 de la norma y la que se escribe.
pub const HUECOS: usize = RANURAS + 1;
const TESELAS: usize = 256;
/// Los segmentos que el motor lee junto a las probabilidades.
const TABLA: usize = 256;
const SIN_MATRIZ: u8 = 0xff;
/// El largo de la cuenta de cada tesela no hace falta: van sus lugares.
const SIN_LARGO_DE_TESELA: u32 = 0xff;

pub struct Av1 {
    flujo: Flujo,
    /// El hueco de cada ranura y el búfer en que salió su imagen.
    ranuras: [Option<(usize, u32)>; RANURAS],
    salida_10: bool,
}

impl Av1 {
    pub fn nuevo(salida_10: bool) -> Av1 {
        Av1 { flujo: Flujo::nuevo(), ranuras: [None; RANURAS], salida_10 }
    }

    fn uno(&mut self, s: &Secuencia, c: &Cuadro, datos: &[u8], destino: u32) -> R<Preparado> {
        if s.perfil != 0 || s.bits > 10 || s.submuestreo != (true, true) {
            return Err(Falla::nueva("AV1: el motor lee el perfil 0 (4:2:0) de 8 y 10 bits"));
        }
        if s.bits == 8 && self.salida_10 {
            return Err(Falla::nueva("AV1: un flujo de 8 bits se decodifica a NV12"));
        }
        if c.teselas.len() > TESELAS {
            return Err(Falla::nueva(alloc::format!("AV1: el motor admite {TESELAS} teselas")));
        }
        if c.tipo == CLAVE && c.mostrar {
            self.ranuras = [None; RANURAS];
        }
        let intra = c.tipo == CLAVE || c.tipo == SOLO_INTRA;
        if !intra {
            for &r in &c.referencias {
                if self.ranuras.get(usize::from(r)).copied().flatten().is_none() {
                    return Err(Falla::nueva("AV1: falta una referencia: hay que seguir desde un cuadro clave"));
                }
            }
        }
        let actual = (0..HUECOS)
            .find(|h| !self.ranuras.iter().any(|r| r.is_some_and(|(usado, _)| usado == *h)))
            .ok_or_else(|| Falla::nueva("AV1: no queda hueco para el cuadro"))?;

        let mut m = Datos::nuevos(LARGO);
        let seg = &c.segmentacion;
        let bits = [
            c.mostrar,
            c.sin_actualizar_cdf,
            !c.sin_actualizar_contexto,
            c.tipo == SOLO_INTRA,
            c.intra_copia,
            c.mv_precisos,
            s.monocromo,
            c.salto_de_modo,
            c.matrices.is_some(),
            s.filtro_intra,
            s.bordes_intra,
            s.inter_intra,
            s.compuesto_con_mascara,
            c.deformado,
            s.doble_filtro,
            s.bits_de_orden != 0,
            s.compuesto_ponderado,
            c.movimiento_de_referencias,
            c.pantalla,
            c.mv_enteros,
            c.deltas_encendidos,
            c.deltas_cambiados,
            c.hay_delta_q,
            c.hay_delta_lf,
            c.transformadas_reducidas,
            seg.encendida,
            seg.cambia_mapa,
            seg.temporal,
            c.delta_lf_multiple,
            c.modo_cambiable,
            c.refresca == 0,
            !s.movimiento_de_referencias,
        ];
        m.u32(0, bits.iter().enumerate().fold(0, |v, (i, &b)| v | u32::from(b) << i));
        m.u32(8, c.orden);
        let matrices = c.matrices.unwrap_or([SIN_MATRIZ; 3]);
        for (en, v) in [
            (12, s.perfil),
            (14, c.tipo),
            (15, c.principal),
            (16, actual as u8),
            (17, u8::from(s.bloque_128)),
            (18, c.filtro),
            (19, c.niveles[0]),
            (20, c.niveles[1]),
            (21, c.niveles[2]),
            (22, c.niveles[3]),
            (23, c.nitidez),
            (32, c.deltas_de_modo[0] as u8),
            (33, c.deltas_de_modo[1] as u8),
            (34, c.q_base),
            (35, c.q_y_dc as u8),
            (36, c.q_u_dc as u8),
            (37, c.q_v_dc as u8),
            (38, c.q_u_ac as u8),
            (39, c.q_v_ac as u8),
            (40, matrices[0]),
            (41, matrices[1]),
            (42, matrices[2]),
            (43, 1u8.wrapping_shl(u32::from(c.escala_delta_q))),
            (44, 1u8.wrapping_shl(u32::from(c.escala_delta_lf))),
            (45, c.columnas as u8),
            (46, c.filas as u8),
            (47, c.modo_de_transformada),
            (48, if c.referencia_a_elegir { 2 } else { 0 }),
            (49, u8::from(!s.monocromo)),
            (600, c.divisor_superres),
            (601, s.bits_de_orden as u8),
            (658, s.bits.saturating_sub(8)),
            (659, s.bits.saturating_sub(8)),
            (924, c.cdef_amortiguacion),
            (925, c.cdef_bits),
        ] {
            m.u8(en, u32::from(v));
        }
        for (i, d) in c.deltas_de_referencia.iter().enumerate() {
            m.u8(24 + i, u32::from(*d as u8));
        }
        m.u32(52, SIN_LARGO_DE_TESELA);
        m.u32(56, c.tesela_del_contexto);
        for i in 0..c.inicio_columnas.len() {
            m.u32(60 + i * 4, u32::from(c.inicio_columnas[i]));
            m.u32(320 + i * 4, u32::from(c.inicio_filas[i]));
        }
        for (en, v) in [(580, s.ancho_maximo), (584, s.alto_maximo), (588, c.ancho), (592, c.alto), (596, c.ancho_final)] {
            m.u32(en, v);
        }
        // Las ranuras sin imagen apuntan a una que la tenga.
        let alguna = self.ranuras.iter().find_map(|r| r.map(|(h, _)| h)).unwrap_or(0);
        for (i, r) in self.ranuras.iter().enumerate() {
            m.u8(602 + i, r.map_or(alguna, |(h, _)| h) as u32);
        }
        for i in 0..REFERENCIAS {
            let h = self.ranuras.get(usize::from(c.referencias[i])).copied().flatten().map_or(alguna, |(h, _)| h);
            m.u8(644 + i, h as u32);
        }

        let mut tabla = Datos::nuevos(TABLA);
        let mut sin_perdida = 0u32;
        let (mut ultimo_activo, mut antes_de_saltar) = (0, 0);
        for i in 0..8 {
            let mut q = i32::from(c.q_base);
            if seg.encendida && seg.funciones[i] & 1 != 0 {
                q = (q + i32::from(seg.datos[i][0])).clamp(0, 255);
            }
            let exacto = q == 0 && [c.q_y_dc, c.q_u_dc, c.q_v_dc, c.q_u_ac, c.q_v_ac].iter().all(|&d| d == 0);
            sin_perdida |= u32::from(exacto) << i;
            m.u8(916 + i, u32::from(seg.funciones[i]));
            for f in 0..8 {
                m.u32(660 + (i * 8 + f) * 4, i32::from(seg.datos[i][f]) as u32);
                tabla.u16((i * 8 + f) * 2, seg.datos[i][f] as u32);
                if seg.funciones[i] & 1 << f != 0 {
                    ultimo_activo = i as u32;
                    if f >= 5 {
                        antes_de_saltar = 1;
                    }
                }
            }
            tabla.u8(128 + i, u32::from(seg.funciones[i]));
        }
        for i in 0..8 {
            m.u16(926 + i * 2, u32::from(c.cdef_y[i]));
            m.u16(958 + i * 2, u32::from(c.cdef_uv[i]));
        }
        for i in 0..3 {
            m.u8(990 + i, u32::from(c.restauracion[i]));
            m.u8(993 + i, u32::from(c.unidad[i]));
        }
        if s.bits > 8 {
            if self.salida_10 {
                m.u8(996, 1);
                m.u8(997, 1);
            } else {
                m.u8(998, TRAMADO);
                m.u8(999, TRAMADO);
            }
        }
        m.u8(1000, antes_de_saltar);
        m.u8(1001, ultimo_activo);
        m.u8(1002, sin_perdida);
        for (i, g) in c.global.iter().enumerate() {
            let en = 1176 + i * 44;
            // La ranura 0 es la intra, que no tiene movimiento.
            if i > 0 {
                m.u32(en, u32::from(g.tipo));
                for (j, p) in g.parametros.iter().enumerate() {
                    m.u32(en + 4 + j * 4, *p as u32);
                }
            }
        }
        for (i, (lugar, largo)) in c.teselas.iter().enumerate() {
            m.u32(1528 + i * 8, *lugar);
            m.u32(1532 + i * 8, *largo);
        }

        for (i, r) in self.ranuras.iter_mut().enumerate() {
            if c.refresca & 1 << i != 0 {
                *r = Some((actual, destino));
            }
        }
        Ok(Preparado {
            flujo: datos.to_vec(),
            parte: m.0,
            tabla: tabla.0,
            ancho: c.ancho_final,
            alto: c.alto,
            bits: s.bits,
        })
    }
}

impl Norma for Av1 {
    fn preparar(&mut self, datos: &[u8], destino: u32, _referencias: &[u32]) -> R<Vec<Preparado>> {
        let cuadros = leido("AV1", self.flujo.cuadros(datos))?;
        let s = self.flujo.secuencia().cloned().ok_or_else(|| Falla::nueva("AV1: falta la cabecera de secuencia"))?;
        let mut salida = Vec::new();
        let mut repetido = None;
        for c in &cuadros {
            let Some(ranura) = c.ya_hecho else {
                salida.push(self.uno(&s, c, datos, destino)?);
                continue;
            };
            let guardado = self.ranuras.get(usize::from(ranura)).copied().flatten();
            repetido = guardado.map(|(_, bufer)| bufer);
            // Repetir un cuadro clave deja su imagen en todas las ranuras.
            if c.refresca != 0 {
                self.ranuras = [guardado; RANURAS];
            }
        }
        match repetido {
            Some(bufer) if salida.is_empty() => Err(Falla::nueva(alloc::format!(
                "AV1: el cuadro repite el que quedó en el búfer {bufer}: se muestra ese, sin decodificar nada"
            ))),
            _ => Ok(salida),
        }
    }
}
