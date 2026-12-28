//! La cabecera sin comprimir de un cuadro VP9 y lo que de ella se arrastra de
//! un cuadro al siguiente (filtro de bucle y segmentos). La cabecera
//! comprimida la lee HCP.

use alloc::format;

use controlador::fallo::Fallo;

use crate::codec::bits::{Bits, mal};

/// El tamaño de un cuadro: el suyo o el de una de sus tres referencias.
#[derive(Clone, Copy)]
pub(super) enum Tamano {
    Propio(u32, u32),
    DeReferencia(usize),
}

/// Lo que dura más que un cuadro.
#[derive(Clone)]
pub(super) struct Estado {
    pub bits: u32,
    pub deltas_de_referencia: [i32; 4],
    pub deltas_de_modo: [i32; 2],
    pub segmentos: bool,
    pub actualiza_mapa: bool,
    pub prediccion_temporal: bool,
    pub probabilidades_arbol: [u8; 7],
    pub probabilidades_prediccion: [u8; 3],
    pub valores_absolutos: bool,
    /// Por segmento: cuantizador, filtro, referencia y salto.
    pub rasgos: [[Option<i32>; 4]; 8],
}

impl Default for Estado {
    fn default() -> Estado {
        Estado {
            bits: 8,
            deltas_de_referencia: [1, 0, -1, -1],
            deltas_de_modo: [0, 0],
            segmentos: false,
            actualiza_mapa: false,
            prediccion_temporal: false,
            probabilidades_arbol: [255; 7],
            probabilidades_prediccion: [255; 3],
            valores_absolutos: false,
            rasgos: [[None; 4]; 8],
        }
    }
}

pub(super) struct Cabecera {
    pub perfil: u32,
    pub clave: bool,
    pub visible: bool,
    pub resiliente: bool,
    pub solo_intra: bool,
    pub reiniciar_contexto: u32,
    /// Qué sitios de referencia pasan a ser este cuadro.
    pub refrescar: u8,
    /// Los sitios de las referencias última, dorada y alternativa.
    pub referencias: [usize; 3],
    pub sesgos: [bool; 3],
    pub tamano: Tamano,
    pub alta_precision: bool,
    /// Como lo quiere HCP: 0 normal, 1 suave, 2 nítido, 3 bilineal, 4 a elegir.
    pub filtro_de_interpolacion: u32,
    pub refrescar_contexto: bool,
    pub paralelo: bool,
    pub contexto: usize,
    pub nivel: u32,
    pub nitidez: u32,
    /// Si el filtro se ajusta por referencia y por modo.
    pub deltas_activos: bool,
    pub q_base: i32,
    /// Lo que se suma al cuantizador para luma DC, croma DC y croma AC.
    pub deltas_q: [i32; 3],
    pub log2_columnas: u32,
    pub log2_filas: u32,
    pub largo_comprimida: u32,
    pub largo_sin_comprimir: u32,
}

impl Cabecera {
    pub fn intra(&self) -> bool {
        self.clave || self.solo_intra
    }

    pub fn sin_perdida(&self) -> bool {
        self.q_base == 0 && self.deltas_q == [0, 0, 0]
    }
}

pub(super) enum Cuadro {
    /// No se decodifica: se muestra el de este sitio.
    Repetido(usize),
    Nuevo(Cabecera),
}

/// `su(n)`: el valor y después el signo.
fn con_signo(b: &mut Bits<'_>, n: u32) -> Result<i32, Fallo> {
    let v = b.u(n)? as i32;
    Ok(if b.si()? { -v } else { v })
}

fn tamano(b: &mut Bits<'_>) -> Result<(u32, u32), Fallo> {
    Ok((b.u(16)? + 1, b.u(16)? + 1))
}

/// `render_size()`: cómo quiere verse; no cambia la decodificación.
fn saltar_tamano_de_vista(b: &mut Bits<'_>) -> Result<(), Fallo> {
    if b.si()? {
        b.saltar(32)?;
    }
    Ok(())
}

fn colores(b: &mut Bits<'_>, perfil: u32) -> Result<u32, Fallo> {
    let bits = if perfil >= 2 { if b.si()? { 12 } else { 10 } } else { 8 };
    if b.u(3)? == 7 {
        return Err(Fallo::no_soportado("VP9 en RGB"));
    }
    b.saltar(1)?;
    if bits > 10 {
        return Err(Fallo::no_soportado("VP9 de 12 bits"));
    }
    Ok(bits)
}

fn codigo_de_arranque(b: &mut Bits<'_>) -> Result<(), Fallo> {
    if b.u(24)? != 0x49_83_42 {
        return Err(mal("no lleva el código de arranque de VP9"));
    }
    Ok(())
}

/// Lee la cabecera. `ancho_de` da el ancho del cuadro de un sitio de
/// referencia: de él dependen los bits de las baldosas.
pub(super) fn leer(datos: &[u8], estado: &mut Estado, ancho_de: impl Fn(usize) -> Option<u32>) -> Result<Cuadro, Fallo> {
    let mut b = Bits::nuevo(datos);
    if b.u(2)? != 2 {
        return Err(mal("no es un cuadro VP9"));
    }
    let perfil = b.u(1)? | b.u(1)? << 1;
    if perfil == 1 || perfil == 3 {
        return Err(Fallo::no_soportado(&format!("VP9 del perfil {perfil} (4:4:4 o 4:2:2)")));
    }
    if b.si()? {
        return Ok(Cuadro::Repetido(b.u(3)? as usize));
    }
    let clave = !b.si()?;
    let visible = b.si()?;
    let resiliente = b.si()?;
    let mut c = Cabecera {
        perfil,
        clave,
        visible,
        resiliente,
        solo_intra: false,
        reiniciar_contexto: 0,
        refrescar: 0xff,
        referencias: [0; 3],
        sesgos: [false; 3],
        tamano: Tamano::Propio(0, 0),
        alta_precision: false,
        filtro_de_interpolacion: 0,
        refrescar_contexto: false,
        paralelo: true,
        contexto: 0,
        nivel: 0,
        nitidez: 0,
        deltas_activos: false,
        q_base: 0,
        deltas_q: [0; 3],
        log2_columnas: 0,
        log2_filas: 0,
        largo_comprimida: 0,
        largo_sin_comprimir: 0,
    };
    if clave {
        codigo_de_arranque(&mut b)?;
        estado.bits = colores(&mut b, perfil)?;
        let (w, h) = tamano(&mut b)?;
        c.tamano = Tamano::Propio(w, h);
        saltar_tamano_de_vista(&mut b)?;
    } else {
        c.solo_intra = !visible && b.si()?;
        c.reiniciar_contexto = if resiliente { 0 } else { b.u(2)? };
        if c.solo_intra {
            codigo_de_arranque(&mut b)?;
            estado.bits = if perfil > 0 { colores(&mut b, perfil)? } else { 8 };
            c.refrescar = b.u(8)? as u8;
            let (w, h) = tamano(&mut b)?;
            c.tamano = Tamano::Propio(w, h);
            saltar_tamano_de_vista(&mut b)?;
        } else {
            c.refrescar = b.u(8)? as u8;
            for (r, s) in c.referencias.iter_mut().zip(&mut c.sesgos) {
                *r = b.u(3)? as usize;
                *s = b.si()?;
            }
            let mut tomado = None;
            for i in 0..3 {
                if b.si()? {
                    tomado = Some(Tamano::DeReferencia(i));
                    break;
                }
            }
            c.tamano = match tomado {
                Some(t) => t,
                None => {
                    let (w, h) = tamano(&mut b)?;
                    Tamano::Propio(w, h)
                }
            };
            saltar_tamano_de_vista(&mut b)?;
            c.alta_precision = b.si()?;
            c.filtro_de_interpolacion = if b.si()? {
                4
            } else {
                // El número de la norma cambia suave por normal.
                let m = b.u(2)?;
                m ^ u32::from(m <= 1)
            };
        }
    }
    if !resiliente {
        c.refrescar_contexto = b.si()?;
        c.paralelo = b.si()?;
    }
    c.contexto = b.u(2)? as usize;

    // Un cuadro que no depende de los anteriores olvida lo arrastrado.
    if c.intra() || resiliente {
        let bits = estado.bits;
        *estado = Estado { bits, ..Estado::default() };
    }

    c.nivel = b.u(6)?;
    c.nitidez = b.u(3)?;
    c.deltas_activos = b.si()?;
    if c.deltas_activos && b.si()? {
        for d in estado.deltas_de_referencia.iter_mut().chain(&mut estado.deltas_de_modo) {
            if b.si()? {
                *d = con_signo(&mut b, 6)?;
            }
        }
    }

    c.q_base = b.u(8)? as i32;
    for d in &mut c.deltas_q {
        if b.si()? {
            *d = con_signo(&mut b, 4)?;
        }
    }

    estado.segmentos = b.si()?;
    estado.actualiza_mapa = false;
    estado.prediccion_temporal = false;
    if estado.segmentos {
        let probabilidad = |b: &mut Bits<'_>| -> Result<u8, Fallo> { Ok(if b.si()? { b.u(8)? as u8 } else { 255 }) };
        estado.actualiza_mapa = b.si()?;
        if estado.actualiza_mapa {
            for p in &mut estado.probabilidades_arbol {
                *p = probabilidad(&mut b)?;
            }
            estado.prediccion_temporal = b.si()?;
            for p in &mut estado.probabilidades_prediccion {
                *p = if estado.prediccion_temporal { probabilidad(&mut b)? } else { 255 };
            }
        }
        if b.si()? {
            estado.valores_absolutos = b.si()?;
            for segmento in &mut estado.rasgos {
                for (rasgo, (largo, firmado)) in segmento.iter_mut().zip([(8, true), (6, true), (2, false), (0, false)]) {
                    *rasgo = None;
                    if b.si()? {
                        let mut v = b.u(largo)? as i32;
                        if firmado && b.si()? {
                            v = -v;
                        }
                        *rasgo = Some(v);
                    }
                }
            }
        }
    }

    let ancho = match c.tamano {
        Tamano::Propio(w, _) => w,
        Tamano::DeReferencia(i) => ancho_de(c.referencias[i]).ok_or_else(|| mal("falta la referencia que da el tamaño"))?,
    };
    // Baldosas de entre 4 y 64 superbloques de ancho.
    let superbloques = ancho.div_ceil(64);
    let mut minimo = 0;
    while (64 << minimo) < superbloques {
        minimo += 1;
    }
    let mut maximo = 1;
    while superbloques >> maximo >= 4 {
        maximo += 1;
    }
    maximo -= 1;
    c.log2_columnas = minimo;
    while c.log2_columnas < maximo && b.si()? {
        c.log2_columnas += 1;
    }
    c.log2_filas = b.u(1)?;
    if c.log2_filas == 1 {
        c.log2_filas += b.u(1)?;
    }
    c.largo_comprimida = b.u(16)?;
    if c.largo_comprimida == 0 {
        return Err(mal("la cabecera comprimida no puede medir cero"));
    }
    c.largo_sin_comprimir = b.leidos().div_ceil(8);
    Ok(Cuadro::Nuevo(c))
}
