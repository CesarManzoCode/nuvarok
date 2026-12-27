//! VP9 (especificación de bitstream 0.6): la cabecera sin comprimir de cada
//! cuadro y lo que se hereda entre cuadros. La cabecera comprimida la lee el
//! motor.

use alloc::vec::Vec;

use crate::Res;
use crate::bits::Lector;

/// Los cuadros de un supercuadro, o el dato entero si no lo es.
pub fn cuadros(datos: &[u8]) -> Vec<&[u8]> {
    let entero = || alloc::vec![datos];
    let Some(&marca) = datos.last() else { return Vec::new() };
    if marca & 0xe0 != 0xc0 {
        return entero();
    }
    let ancho = usize::from(marca >> 3 & 3) + 1;
    let n = usize::from(marca & 7) + 1;
    let indice = 2 + ancho * n;
    let Some(desde) = datos.len().checked_sub(indice).filter(|d| datos.get(*d) == Some(&marca)) else { return entero() };
    let mut salida = Vec::with_capacity(n);
    let mut en = 0usize;
    for i in 0..n {
        let largo = (0..ancho).fold(0usize, |v, b| v | usize::from(datos[desde + 1 + i * ancho + b]) << (8 * b));
        let Some(c) = datos.get(en..en.saturating_add(largo)).filter(|_| en + largo <= desde) else { return entero() };
        if !c.is_empty() {
            salida.push(c);
        }
        en += largo;
    }
    salida
}

/// El deblocking y la segmentación que se heredan de un cuadro a otro.
#[derive(Clone, Copy, Default)]
pub struct Filtro {
    pub nivel: u8,
    pub nitidez: u8,
    pub deltas_encendidos: bool,
    pub deltas_cambiados: bool,
    pub de_referencia: [i8; 4],
    pub de_modo: [i8; 2],
}

#[derive(Clone, Copy, Default)]
pub struct Segmentacion {
    pub encendida: bool,
    pub cambia_mapa: bool,
    pub temporal: bool,
    pub cambia_datos: bool,
    pub absoluta: bool,
    pub del_arbol: [u8; 7],
    pub de_prediccion: [u8; 3],
    /// Un bit por función (cuantizador, filtro, referencia, saltar).
    pub funciones: [u8; 8],
    pub datos: [[i16; 4]; 8],
}

#[derive(Clone, Copy, Default)]
pub struct Cuadro {
    pub perfil: u8,
    pub bits: u8,
    /// Repite el de esa ranura sin decodificar nada.
    pub ya_hecho: Option<u8>,
    pub clave: bool,
    pub mostrar: bool,
    pub tolera_errores: bool,
    pub solo_intra: bool,
    pub reinicia_contexto: u8,
    /// Qué ranuras pasan a tener este cuadro.
    pub refresca: u8,
    /// Ranura de LAST, GOLDEN y ALTREF, y el sentido de cada una.
    pub referencias: [u8; 3],
    pub sentido: [bool; 3],
    pub ancho: u32,
    pub alto: u32,
    pub alta_precision: bool,
    pub filtro_de_interpolacion: u8,
    pub refresca_contexto: bool,
    pub paralelo: bool,
    pub contexto: u8,
    pub filtro: Filtro,
    pub q_base: u8,
    pub q_y_dc: i8,
    pub q_uv_dc: i8,
    pub q_uv_ac: i8,
    pub segmentacion: Segmentacion,
    pub log2_columnas: u8,
    pub log2_filas: u8,
    pub largo_sin_comprimir: u32,
    pub largo_comprimido: u32,
    pub usa_vectores_anteriores: bool,
}

#[derive(Default)]
pub struct Flujo {
    medidas: [(u32, u32); 8],
    filtro: Filtro,
    segmentacion: Segmentacion,
    anterior: Option<(u32, u32, bool)>,
    bits: u8,
}

fn con_signo(l: &mut Lector, n: u32) -> i32 {
    let v = l.bits(n) as i32;
    if l.si() { -v } else { v }
}

fn color(l: &mut Lector, perfil: u8) -> Res<u8> {
    let bits = if perfil >= 2 { if l.si() { 12 } else { 10 } } else { 8 };
    let espacio = l.bits(3);
    if espacio != 7 {
        l.saltar(1);
        if perfil == 1 || perfil == 3 {
            return Err("no soportado: VP9 que no es 4:2:0");
        }
        Ok(bits)
    } else {
        Err("no soportado: VP9 en RGB 4:4:4")
    }
}

fn medidas(l: &mut Lector) -> (u32, u32) {
    (l.bits(16) + 1, l.bits(16) + 1)
}

fn tamano_dibujado(l: &mut Lector) {
    if l.si() {
        l.saltar(32);
    }
}

fn codigo(l: &mut Lector) -> Res<()> {
    if l.bits(24) != 0x49_8342 { Err("un cuadro VP9 sin su código de sincronía") } else { Ok(()) }
}

impl Flujo {
    pub fn nuevo() -> Flujo {
        Flujo::default()
    }

    /// La cabecera de un cuadro (no de un supercuadro).
    pub fn cuadro(&mut self, datos: &[u8]) -> Res<Cuadro> {
        let mut l = Lector::nuevo(datos);
        if l.bits(2) != 2 {
            return Err("no es un cuadro VP9");
        }
        let bajo = l.bit();
        let perfil = (l.bit() << 1 | bajo) as u8;
        if perfil == 3 {
            l.saltar(1);
        }
        let mut c = Cuadro { perfil, ..Cuadro::default() };
        if l.si() {
            c.ya_hecho = Some(l.bits(3) as u8);
            l.fin()?;
            return Ok(c);
        }
        c.clave = !l.si();
        c.mostrar = l.si();
        c.tolera_errores = l.si();
        if c.clave {
            codigo(&mut l)?;
            self.bits = color(&mut l, perfil)?;
            (c.ancho, c.alto) = medidas(&mut l);
            tamano_dibujado(&mut l);
            c.refresca = 0xff;
        } else {
            c.solo_intra = !c.mostrar && l.si();
            c.reinicia_contexto = if c.tolera_errores { 0 } else { l.bits(2) as u8 };
            if c.solo_intra {
                codigo(&mut l)?;
                self.bits = if perfil > 0 { color(&mut l, perfil)? } else { 8 };
                c.refresca = l.bits(8) as u8;
                (c.ancho, c.alto) = medidas(&mut l);
                tamano_dibujado(&mut l);
            } else {
                c.refresca = l.bits(8) as u8;
                for i in 0..3 {
                    c.referencias[i] = l.bits(3) as u8;
                    c.sentido[i] = l.si();
                }
                for i in 0..3 {
                    if l.si() {
                        (c.ancho, c.alto) = self.medidas[usize::from(c.referencias[i])];
                        break;
                    }
                }
                if c.ancho == 0 {
                    (c.ancho, c.alto) = medidas(&mut l);
                }
                tamano_dibujado(&mut l);
                c.alta_precision = l.si();
                // 4 es «se elige en cada bloque».
                c.filtro_de_interpolacion = if l.si() { 4 } else { [1, 0, 2, 3][l.bits(2) as usize] };
            }
        }
        if self.bits == 0 {
            return Err("el flujo VP9 no empieza por un cuadro clave");
        }
        c.bits = self.bits;
        if c.tolera_errores {
            c.paralelo = true;
        } else {
            c.refresca_contexto = l.si();
            c.paralelo = l.si();
        }
        c.contexto = l.bits(2) as u8;
        if c.clave || c.solo_intra || c.tolera_errores {
            // Se olvida lo heredado.
            self.segmentacion = Segmentacion::default();
            self.filtro.de_referencia = [1, 0, -1, -1];
            self.filtro.de_modo = [0, 0];
        }
        self.filtro.nivel = l.bits(6) as u8;
        self.filtro.nitidez = l.bits(3) as u8;
        self.filtro.deltas_encendidos = l.si();
        self.filtro.deltas_cambiados = false;
        if self.filtro.deltas_encendidos {
            self.filtro.deltas_cambiados = l.si();
            if self.filtro.deltas_cambiados {
                for d in self.filtro.de_referencia.iter_mut().chain(self.filtro.de_modo.iter_mut()) {
                    if l.si() {
                        *d = con_signo(&mut l, 6) as i8;
                    }
                }
            }
        }
        c.filtro = self.filtro;
        c.q_base = l.bits(8) as u8;
        let mut delta = |l: &mut Lector| if l.si() { con_signo(l, 4) as i8 } else { 0 };
        c.q_y_dc = delta(&mut l);
        c.q_uv_dc = delta(&mut l);
        c.q_uv_ac = delta(&mut l);
        let s = &mut self.segmentacion;
        s.encendida = l.si();
        s.cambia_mapa = false;
        s.temporal = false;
        s.cambia_datos = false;
        if s.encendida {
            let probabilidad = |l: &mut Lector| if l.si() { l.bits(8) as u8 } else { 255 };
            s.cambia_mapa = l.si();
            if s.cambia_mapa {
                for p in &mut s.del_arbol {
                    *p = probabilidad(&mut l);
                }
                s.temporal = l.si();
                for p in &mut s.de_prediccion {
                    *p = if s.temporal { probabilidad(&mut l) } else { 255 };
                }
            }
            s.cambia_datos = l.si();
            if s.cambia_datos {
                s.absoluta = l.si();
                for seg in 0..8 {
                    s.funciones[seg] = 0;
                    for (j, (bits, signo)) in [(8, true), (6, true), (2, false), (0, false)].into_iter().enumerate() {
                        s.datos[seg][j] = 0;
                        if l.si() {
                            s.funciones[seg] |= 1 << j;
                            let v = l.bits(bits) as i16;
                            s.datos[seg][j] = if signo && l.si() { -v } else { v };
                        }
                    }
                }
            }
        }
        c.segmentacion = *s;
        // Columnas de superbloques de 64: cada tesela lleva de 4 a 64.
        let superbloques = c.ancho.div_ceil(8).div_ceil(8);
        let mut minimo = 0;
        while (64u32 << minimo) < superbloques {
            minimo += 1;
        }
        let mut maximo = 1;
        while (superbloques >> maximo) >= 4 {
            maximo += 1;
        }
        let maximo = maximo - 1;
        c.log2_columnas = minimo;
        while c.log2_columnas < maximo && l.si() {
            c.log2_columnas += 1;
        }
        c.log2_filas = l.bit() as u8;
        if c.log2_filas != 0 {
            c.log2_filas += l.bit() as u8;
        }
        c.largo_comprimido = l.bits(16);
        l.fin()?;
        c.largo_sin_comprimir = l.posicion().div_ceil(8) as u32;
        c.usa_vectores_anteriores = self.anterior == Some((c.ancho, c.alto, true)) && !c.tolera_errores && !c.solo_intra && !c.clave;
        for i in 0..8 {
            if c.refresca & (1 << i) != 0 {
                self.medidas[i] = (c.ancho, c.alto);
            }
        }
        self.anterior = Some((c.ancho, c.alto, c.mostrar));
        Ok(c)
    }
}
