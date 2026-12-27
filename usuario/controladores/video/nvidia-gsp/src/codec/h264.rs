//! H.264: las cabeceras del flujo, qué cuadros siguen siendo referencia y la
//! hoja de cada cuadro que lee el decodificador. Solo cuadros enteros: los
//! campos sueltos no.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use super::bits::{Bits, limpiar, unidades};
use crate::datos::Datos;

/// Cuadros que el motor sabe nombrar.
pub const CUADROS: usize = 17;
const REFERENCIAS: usize = 16;
/// Trozos de un cuadro, con el que marca el final.
pub const TROZOS: usize = 256;
/// Lo que se limpia de una cabecera: ninguna llega a esto.
const CABECERA: usize = 4096;
/// Lo que mide la hoja de un cuadro.
pub const LARGO_HOJA: usize = 0x2fc;
/// El final del flujo, dos veces, como lo espera el motor.
pub const FINAL: [u8; 16] = [0, 0, 1, 0xb, 0, 0, 0, 0, 0, 0, 1, 0xb, 0, 0, 0, 0];

fn no(que: &str) -> Fallo {
    Fallo::no_soportado(&format!("H.264: {}", que))
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("H.264: {}", que))
}

/// Las matrices de cuantización, por filas.
#[derive(Clone, PartialEq)]
struct Matrices {
    de4: [[u8; 16]; 6],
    de8: [[u8; 64]; 2],
}

const PLANAS: Matrices = Matrices { de4: [[16; 16]; 6], de8: [[16; 64]; 2] };

/// Las de la norma solo dependen de la diagonal, salvo un lugar en las de 8.
fn de_la_norma4(entre: bool) -> [u8; 16] {
    let d: [u8; 7] = if entre { [10, 14, 20, 24, 27, 30, 34] } else { [6, 13, 20, 28, 32, 37, 42] };
    core::array::from_fn(|n| d[n / 4 + n % 4])
}

fn de_la_norma8(entre: bool) -> [u8; 64] {
    let (d, otro): ([u8; 15], u8) = if entre {
        ([9, 13, 15, 17, 19, 21, 22, 24, 25, 27, 28, 30, 32, 33, 35], 13)
    } else {
        ([6, 10, 13, 16, 18, 23, 25, 27, 29, 31, 33, 36, 38, 40, 42], 11)
    };
    core::array::from_fn(|n| if n == 9 { otro } else { d[n / 8 + n % 8] })
}

/// En qué lugar por filas va cada valor, que llega en zigzag.
fn zigzag(lado: usize) -> Vec<usize> {
    let mut v = Vec::with_capacity(lado * lado);
    for d in 0..2 * lado - 1 {
        let filas = d.saturating_sub(lado - 1)..=d.min(lado - 1);
        let lugar = |f: usize| f * lado + d - f;
        if d % 2 == 1 { v.extend(filas.map(lugar)) } else { v.extend(filas.rev().map(lugar)) }
    }
    v
}

/// Una matriz del flujo; si no viene, la que toca en su lugar.
fn leer_matriz<const N: usize>(b: &mut Bits, lado: usize, norma: [u8; N], anterior: [u8; N]) -> Result<[u8; N], Fallo> {
    if !b.uno()? {
        return Ok(anterior);
    }
    let mut m = [0; N];
    let (mut ultimo, mut sigue) = (8i32, 8i32);
    for (n, lugar) in zigzag(lado).into_iter().enumerate() {
        if sigue != 0 {
            let delta = b.se()?;
            if !(-128..=127).contains(&delta) {
                return Err(mal("una matriz de cuantización con un paso imposible"));
            }
            sigue = (ultimo + delta) & 0xff;
        }
        if n == 0 && sigue == 0 {
            return Ok(norma);
        }
        if sigue != 0 {
            ultimo = sigue;
        }
        if let Some(x) = m.get_mut(lugar) {
            *x = ultimo as u8;
        }
    }
    Ok(m)
}

/// `base`: lo que vale cuando falta la primera de cada clase.
fn leer_matrices(b: &mut Bits, con_8: bool, base: Option<&Matrices>) -> Result<Matrices, Fallo> {
    let mut m = PLANAS;
    for n in 0..6 {
        let entre = n >= 3;
        let norma = de_la_norma4(entre);
        let anterior = if n % 3 == 0 { base.map_or(norma, |x| x.de4[n]) } else { m.de4[n - 1] };
        m.de4[n] = leer_matriz(b, 4, norma, anterior)?;
    }
    for n in 0..2 {
        let norma = de_la_norma8(n == 1);
        let anterior = base.map_or(norma, |x| x.de8[n]);
        m.de8[n] = if con_8 { leer_matriz(b, 8, norma, anterior)? } else { anterior };
    }
    Ok(m)
}

/// Los parámetros de una secuencia.
#[derive(Clone, PartialEq)]
pub struct Secuencia {
    matrices: Option<Matrices>,
    bits_cuadro: u32,
    orden: u32,
    bits_orden: u32,
    delta_siempre_cero: bool,
    orden_no_referencia: i32,
    orden_abajo: i32,
    ciclo: Vec<i32>,
    pub referencias: u32,
    con_huecos: bool,
    /// En macrobloques, el alto del cuadro entero.
    pub ancho: u32,
    pub alto: u32,
    solo_cuadros: bool,
    mezcla_campos: bool,
    directa_8x8: bool,
    sin_perdida: bool,
    /// Lo que se recorta: izquierda y arriba, y lo que queda.
    pub recorte: (u32, u32, u32, u32),
}

fn leer_secuencia(b: &mut Bits) -> Result<(u32, Secuencia), Fallo> {
    let perfil = b.n(8)?;
    b.n(16)?;
    let id = b.hasta(31, "el número de una secuencia")?;
    let (mut matrices, mut sin_perdida) = (None, false);
    if matches!(perfil, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        let croma = b.hasta(3, "el formato de color")?;
        if croma != 1 {
            return Err(no("un formato de color que no es 4:2:0"));
        }
        if b.ue()? != 0 || b.ue()? != 0 {
            return Err(no("más de 8 bits por color"));
        }
        sin_perdida = b.uno()?;
        if b.uno()? {
            matrices = Some(leer_matrices(b, true, None)?);
        }
    }
    let bits_cuadro = b.hasta(12, "los bits del número de cuadro")? + 4;
    let orden = b.hasta(2, "la clase de orden")?;
    let mut s = Secuencia {
        matrices,
        bits_cuadro,
        orden,
        bits_orden: 4,
        delta_siempre_cero: false,
        orden_no_referencia: 0,
        orden_abajo: 0,
        ciclo: Vec::new(),
        referencias: 0,
        con_huecos: false,
        ancho: 0,
        alto: 0,
        solo_cuadros: true,
        mezcla_campos: false,
        directa_8x8: false,
        sin_perdida,
        recorte: (0, 0, 0, 0),
    };
    if orden == 0 {
        s.bits_orden = b.hasta(12, "los bits del orden")? + 4;
    } else if orden == 1 {
        s.delta_siempre_cero = b.uno()?;
        s.orden_no_referencia = b.se()?;
        s.orden_abajo = b.se()?;
        for _ in 0..b.hasta(255, "el ciclo de orden")? {
            s.ciclo.push(b.se()?);
        }
    }
    s.referencias = b.hasta(REFERENCIAS as u32, "los cuadros de referencia")?;
    s.con_huecos = b.uno()?;
    s.ancho = b.hasta(1023, "el ancho")? + 1;
    s.alto = b.hasta(1023, "el alto")? + 1;
    s.solo_cuadros = b.uno()?;
    if !s.solo_cuadros {
        s.alto *= 2;
        s.mezcla_campos = b.uno()?;
    }
    s.directa_8x8 = b.uno()?;
    let (ancho, alto) = (s.ancho * 16, s.alto * 16);
    s.recorte = (0, 0, ancho, alto);
    if b.uno()? {
        let paso = if s.solo_cuadros { 2u64 } else { 4 };
        let [izquierda, derecha, arriba, abajo] = [b.ue()?, b.ue()?, b.ue()?, b.ue()?].map(u64::from);
        let (x, y) = (izquierda * 2, arriba * paso);
        let (quita_x, quita_y) = (x + derecha * 2, y + abajo * paso);
        if quita_x >= u64::from(ancho) || quita_y >= u64::from(alto) {
            return Err(mal("el recorte se lleva el cuadro entero"));
        }
        s.recorte = (x as u32, y as u32, ancho - quita_x as u32, alto - quita_y as u32);
    }
    Ok((id, s))
}

/// Los parámetros de un cuadro.
#[derive(Clone)]
struct Parametros {
    secuencia: u32,
    aritmetico: bool,
    orden_abajo: bool,
    activas: [u32; 2],
    con_pesos: bool,
    pesos_dobles: u32,
    cuantizador: i32,
    croma: [i32; 2],
    control_filtro: bool,
    intra_restringida: bool,
    redundantes: bool,
    con_8x8: bool,
    matrices: Option<Matrices>,
}

fn leer_parametros(b: &mut Bits, secuencias: &BTreeMap<u32, Secuencia>) -> Result<(u32, Parametros), Fallo> {
    let id = b.hasta(255, "el número de unos parámetros")?;
    let secuencia = b.hasta(31, "el número de una secuencia")?;
    let aritmetico = b.uno()?;
    let orden_abajo = b.uno()?;
    if b.ue()? != 0 {
        return Err(no("los grupos de trozos"));
    }
    let activas = [b.hasta(31, "las referencias")?, b.hasta(31, "las referencias")?];
    let con_pesos = b.uno()?;
    let pesos_dobles = b.n(2)?;
    let cuantizador = b.se()?;
    b.se()?;
    let croma = b.se()?;
    let mut p = Parametros {
        secuencia,
        aritmetico,
        orden_abajo,
        activas,
        con_pesos,
        pesos_dobles,
        cuantizador,
        croma: [croma; 2],
        control_filtro: b.uno()?,
        intra_restringida: b.uno()?,
        redundantes: b.uno()?,
        con_8x8: false,
        matrices: None,
    };
    if b.queda() {
        p.con_8x8 = b.uno()?;
        if b.uno()? {
            let base = secuencias.get(&secuencia).and_then(|s| s.matrices.as_ref());
            p.matrices = Some(leer_matrices(b, p.con_8x8, base)?);
        }
        p.croma[1] = b.se()?;
    }
    if !(-26..=25).contains(&p.cuantizador) || p.croma.iter().any(|c| !(-12..=12).contains(c)) || pesos_dobles > 2 {
        return Err(mal("unos parámetros de cuadro fuera de la norma"));
    }
    Ok((id, p))
}

/// Lo que un cuadro cambia de las referencias.
#[derive(Clone, Copy)]
enum Marca {
    /// Deja de serlo la corta que está a tantos cuadros.
    SoltarCorta(u32),
    SoltarLarga(u32),
    /// La corta a tantos cuadros pasa a larga con ese número.
    Alargar(u32, u32),
    /// Cuántos números de larga valen.
    Limite(u32),
    SoltarTodas,
    /// Este cuadro es larga con ese número.
    EstaLarga(u32),
}

struct Trozo {
    parametros: u32,
    cuadro: u32,
    inmediato: bool,
    larga: bool,
    orden: u32,
    orden_abajo: i32,
    delta: [i32; 2],
    /// `None`: la ventana que corre.
    marcas: Option<Vec<Marca>>,
}

fn saltar_pesos(b: &mut Bits, activas: [u32; 2], doble: bool) -> Result<(), Fallo> {
    b.ue()?;
    b.ue()?;
    for lista in 0..if doble { 2 } else { 1 } {
        for _ in 0..=activas[lista] {
            for cuantos in [2, 4] {
                if b.uno()? {
                    for _ in 0..cuantos {
                        b.se()?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn leer_marcas(b: &mut Bits) -> Result<Option<Vec<Marca>>, Fallo> {
    if !b.uno()? {
        return Ok(None);
    }
    let mut v = Vec::new();
    loop {
        v.push(match b.hasta(6, "un cambio de las referencias")? {
            0 => return Ok(Some(v)),
            1 => Marca::SoltarCorta(b.ue()?),
            2 => Marca::SoltarLarga(b.ue()?),
            3 => Marca::Alargar(b.ue()?, b.hasta(15, "una referencia larga")?),
            4 => Marca::Limite(b.hasta(16, "las referencias largas")?),
            5 => Marca::SoltarTodas,
            _ => Marca::EstaLarga(b.hasta(15, "una referencia larga")?),
        });
        if v.len() > 66 {
            return Err(mal("demasiados cambios de las referencias"));
        }
    }
}

/// Una foto que el motor tiene guardada.
#[derive(Clone, Copy, Default)]
struct Foto {
    usada: bool,
    larga: bool,
    /// El número de cuadro, o el de larga.
    numero: u32,
    orden: [i32; 2],
    /// Faltó en el flujo: ocupa lugar y nada más.
    falta: bool,
    /// Su lugar en la lista de la hoja, que no cambia mientras se use.
    entrada: Option<usize>,
}

#[derive(Default)]
pub struct Lector {
    secuencias: BTreeMap<u32, Secuencia>,
    parametros: BTreeMap<u32, Parametros>,
    fotos: [Foto; CUADROS],
    /// La secuencia con que se armó lo que hay.
    activa: Option<Secuencia>,
    ultimo: u32,
    ultimo_referencia: u32,
    vueltas: i64,
    orden_alto: i64,
    orden_bajo: i64,
    /// El anterior soltó todas las referencias.
    solto_todas: bool,
    cuadros: u32,
}

/// Un cuadro leído y listo para el motor.
pub struct Cuadro {
    pub hoja: Box<Datos>,
    /// Los trozos con su comienzo, y el final.
    pub flujo: Vec<u8>,
    pub lugares: Vec<u32>,
    pub secuencia: Secuencia,
    /// Dónde se guarda: cuál de las fotos.
    pub foto: usize,
    /// Cambió la secuencia: la memoria se arma de nuevo.
    pub nueva: bool,
    pub numero: u32,
    /// Lo que queda para cuando se haya mandado.
    despues: Despues,
}

struct Despues {
    marcas: Option<Vec<Marca>>,
    referencia: bool,
    inmediato: bool,
    larga: bool,
    cuadro: u32,
    orden: [i32; 2],
}

/// Medidas de la memoria de trabajo del motor.
pub struct Trabajo {
    pub movimiento: u64,
    pub bloques: u64,
    pub historia: u32,
}

impl Secuencia {
    pub fn trabajo(&self) -> Trabajo {
        let una = (u64::from(self.alto.next_multiple_of(2)) * u64::from(self.ancho) * 64 - 63).next_multiple_of(0x100);
        Trabajo {
            movimiento: una * CUADROS as u64,
            bloques: u64::from(self.ancho * 104).next_multiple_of(0x100),
            historia: (self.ancho * 0x300).next_multiple_of(0x200),
        }
    }

    /// Bytes de una fila de las fotos, que van en bloques de 64.
    pub fn paso(&self) -> u32 {
        (self.ancho * 16).next_multiple_of(64)
    }
}

impl Lector {
    fn leer_trozo(&self, unidad: &[u8]) -> Result<Trozo, Fallo> {
        let clase = unidad[0] & 0x1f;
        let referencia = unidad[0] >> 5 & 3;
        let limpio = limpiar(unidad.get(1..).unwrap_or(&[]), CABECERA);
        let b = &mut Bits::nuevos(&limpio);
        b.ue()?;
        let tipo = b.hasta(9, "la clase de un trozo")? % 5;
        let parametros = b.hasta(255, "el número de unos parámetros")?;
        let p = self.parametros.get(&parametros).ok_or_else(|| mal("un trozo nombra unos parámetros que no llegaron"))?;
        let s = self.secuencias.get(&p.secuencia).ok_or_else(|| mal("unos parámetros nombran una secuencia que no llegó"))?;
        let cuadro = b.n(s.bits_cuadro)?;
        if !s.solo_cuadros && b.uno()? {
            return Err(no("los cuadros partidos en campos"));
        }
        let mut t = Trozo { parametros, cuadro, inmediato: clase == 5, larga: false, orden: 0, orden_abajo: 0, delta: [0; 2], marcas: None };
        if t.inmediato {
            b.ue()?;
        }
        if s.orden == 0 {
            t.orden = b.n(s.bits_orden)?;
            if p.orden_abajo {
                t.orden_abajo = b.se()?;
            }
        } else if s.orden == 1 && !s.delta_siempre_cero {
            t.delta[0] = b.se()?;
            if p.orden_abajo {
                t.delta[1] = b.se()?;
            }
        }
        if p.redundantes {
            b.ue()?;
        }
        // Clases: 0 P, 1 B, 2 I, 3 SP, 4 SI.
        if tipo >= 3 {
            return Err(no("los trozos SP y SI"));
        }
        let mut activas = p.activas;
        if tipo == 1 {
            b.uno()?;
        }
        if tipo != 2 {
            if b.uno()? {
                activas[0] = b.hasta(31, "las referencias")?;
                if tipo == 1 {
                    activas[1] = b.hasta(31, "las referencias")?;
                }
            }
            for _ in 0..=tipo {
                if b.uno()? {
                    let mut n = 0;
                    while b.hasta(3, "el orden de las referencias")? != 3 {
                        b.ue()?;
                        n += 1;
                        if n > 66 {
                            return Err(mal("demasiados cambios en el orden de las referencias"));
                        }
                    }
                }
            }
            if p.con_pesos && tipo == 0 || p.pesos_dobles == 1 && tipo == 1 {
                saltar_pesos(b, activas, tipo == 1)?;
            }
        }
        if referencia != 0 {
            if t.inmediato {
                b.uno()?;
                t.larga = b.uno()?;
            } else {
                t.marcas = leer_marcas(b)?;
            }
        }
        Ok(t)
    }

    /// El orden en que se muestra, de los campos de arriba y de abajo.
    fn orden(&mut self, s: &Secuencia, t: &Trozo, referencia: bool) -> Result<[i32; 2], Fallo> {
        let maximo = 1i64 << s.bits_cuadro;
        if t.inmediato {
            (self.vueltas, self.orden_alto, self.orden_bajo) = (0, 0, 0);
        } else {
            let antes = if self.solto_todas { 0 } else { self.ultimo };
            if self.solto_todas {
                self.vueltas = 0;
            }
            if t.cuadro < antes {
                self.vueltas += maximo;
            }
        }
        let cuadro = i64::from(t.cuadro);
        let (arriba, abajo) = match s.orden {
            0 => {
                let (tope, bajo) = (1i64 << s.bits_orden, i64::from(t.orden));
                let alto = if bajo < self.orden_bajo && self.orden_bajo - bajo >= tope / 2 {
                    self.orden_alto + tope
                } else if bajo > self.orden_bajo && bajo - self.orden_bajo > tope / 2 {
                    self.orden_alto - tope
                } else {
                    self.orden_alto
                };
                if referencia {
                    (self.orden_alto, self.orden_bajo) = (alto, bajo);
                }
                (alto + bajo, alto + bajo + i64::from(t.orden_abajo))
            }
            1 => {
                let largo = s.ciclo.len() as i64;
                let mut n = if largo != 0 { self.vueltas + cuadro } else { 0 };
                if !referencia && n > 0 {
                    n -= 1;
                }
                let mut espera = 0i64;
                if n > 0 {
                    let suma: i64 = s.ciclo.iter().map(|x| i64::from(*x)).sum();
                    espera = ((n - 1) / largo).saturating_mul(suma);
                    espera += s.ciclo.iter().take(((n - 1) % largo) as usize + 1).map(|x| i64::from(*x)).sum::<i64>();
                }
                if !referencia {
                    espera += i64::from(s.orden_no_referencia);
                }
                let arriba = espera + i64::from(t.delta[0]);
                (arriba, arriba + i64::from(s.orden_abajo) + i64::from(t.delta[1]))
            }
            _ => {
                let v = 2 * (self.vueltas + cuadro) - i64::from(!referencia);
                (v, v)
            }
        };
        match (i32::try_from(arriba), i32::try_from(abajo)) {
            (Ok(a), Ok(b)) => Ok([a, b]),
            _ => Err(mal("el orden de un cuadro no cabe en 32 bits")),
        }
    }

    fn soltar_todas(&mut self) {
        self.fotos = [Foto::default(); CUADROS];
    }

    /// Cuántos cuadros atrás quedó una corta.
    fn numero_corta(&self, f: &Foto, cuadro: u32) -> i64 {
        let n = i64::from(f.numero);
        let maximo = self.activa.as_ref().map_or(0, |s| 1i64 << s.bits_cuadro);
        if f.numero > cuadro { n - maximo } else { n }
    }

    /// La ventana que corre: suelta la corta más vieja si ya no caben.
    fn correr(&mut self, cuadro: u32) {
        let maximo = self.activa.as_ref().map_or(1, |s| s.referencias.max(1)) as usize;
        while self.fotos.iter().filter(|f| f.usada).count() >= maximo {
            let cortas = self.fotos.iter().enumerate().filter(|(_, f)| f.usada && !f.larga);
            let Some(n) = cortas.min_by_key(|(_, f)| self.numero_corta(f, cuadro)).map(|(n, _)| n) else {
                // Solo largas: el flujo está mal; se suelta la de número más alto.
                let peor = self.fotos.iter().enumerate().filter(|(_, f)| f.usada).max_by_key(|(_, f)| f.numero).map(|(n, _)| n);
                let Some(n) = peor else { return };
                self.fotos[n] = Foto::default();
                continue;
            };
            self.fotos[n] = Foto::default();
        }
    }

    fn libre(&self, menos: Option<usize>) -> Result<usize, Fallo> {
        // Una que se acaba de soltar puede estarse copiando todavía: quien
        // manda espera a esa copia antes de volver a escribirla.
        (0..CUADROS)
            .map(|n| (n + self.cuadros as usize) % CUADROS)
            .find(|n| !self.fotos[*n].usada && Some(*n) != menos)
            .ok_or_else(|| mal("no queda dónde poner un cuadro"))
    }

    /// Los números que se saltó el flujo ocupan lugar como si hubieran llegado.
    fn llenar_huecos(&mut self, s: &Secuencia, cuadro: u32) -> Result<(), Fallo> {
        let maximo = 1u32 << s.bits_cuadro;
        let antes = self.ultimo_referencia % maximo;
        if cuadro == antes || cuadro == (antes + 1) % maximo {
            return Ok(());
        }
        if !s.con_huecos && self.fotos.iter().all(|f| !f.usada) {
            return Err(Fallo::nuevo(Causa::Argumento, "H.264: el flujo no empieza en un cuadro clave"));
        }
        let faltan = (cuadro + maximo - antes - 1) % maximo;
        // Más de los que caben no cambia nada.
        let desde = faltan - faltan.min(s.referencias.max(1));
        for k in desde..faltan {
            let n = (antes + 1 + k) % maximo;
            self.correr(n);
            let foto = self.libre(None)?;
            self.fotos[foto] = Foto { usada: true, numero: n, falta: true, ..Foto::default() };
        }
        self.ultimo_referencia = (cuadro + maximo - 1) % maximo;
        Ok(())
    }

    /// Lee los bytes de un cuadro. `None`: solo traían cabeceras.
    pub fn leer(&mut self, datos: &[u8]) -> Result<Option<Cuadro>, Fallo> {
        let mut primero: Option<(Trozo, u8)> = None;
        let mut flujo = Vec::with_capacity(datos.len() + FINAL.len());
        let mut lugares = Vec::new();
        let partes = unidades(datos);
        if partes.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "H.264: los datos no tienen ningún comienzo 00 00 01"));
        }
        for (desde, hasta) in partes {
            let unidad = &datos[desde..hasta];
            let cabecera = |maximo| limpiar(unidad.get(1..).unwrap_or(&[]), maximo);
            match unidad[0] & 0x1f {
                1 | 5 => {
                    let t = self.leer_trozo(unidad)?;
                    match &primero {
                        None => primero = Some((t, unidad[0])),
                        Some((p, _)) if p.cuadro != t.cuadro || p.inmediato != t.inmediato => {
                            return Err(Fallo::nuevo(Causa::Argumento, "H.264: los datos traen más de un cuadro"));
                        }
                        _ => {}
                    }
                    lugares.push(flujo.len() as u32);
                    flujo.extend_from_slice(&[0, 0, 1]);
                    flujo.extend_from_slice(unidad);
                }
                2..=4 => return Err(no("los trozos partidos en datos aparte")),
                7 => {
                    let (id, s) = leer_secuencia(&mut Bits::nuevos(&cabecera(CABECERA)))?;
                    self.secuencias.insert(id, s);
                }
                8 => {
                    let (id, p) = leer_parametros(&mut Bits::nuevos(&cabecera(CABECERA)), &self.secuencias)?;
                    self.parametros.insert(id, p);
                }
                _ => {}
            }
        }
        let Some((t, encabezado)) = primero else { return Ok(None) };
        if lugares.len() >= TROZOS {
            return Err(no(&format!("un cuadro en {} trozos: caben {}", lugares.len(), TROZOS - 1)));
        }
        let trozos = lugares.len() as u32;
        lugares.push(flujo.len() as u32);
        flujo.extend_from_slice(&FINAL);
        let p = self.parametros.get(&t.parametros).cloned().ok_or_else(|| mal("faltan los parámetros del cuadro"))?;
        let s = self.secuencias.get(&p.secuencia).cloned().ok_or_else(|| mal("falta la secuencia del cuadro"))?;
        let nueva = self.activa.as_ref() != Some(&s);
        if nueva {
            if !t.inmediato && self.activa.is_some() {
                return Err(mal("la secuencia cambia en un cuadro que no es clave"));
            }
            self.activa = Some(s.clone());
        }
        let referencia = encabezado >> 5 & 3 != 0;
        if t.inmediato {
            self.soltar_todas();
        } else {
            self.llenar_huecos(&s, t.cuadro)?;
        }
        let orden = self.orden(&s, &t, referencia)?;
        let foto = self.libre(None)?;
        let hoja = self.hoja(&s, &p, &t, foto, orden, referencia, trozos, flujo.len() as u32)?;
        let numero = self.cuadros;
        Ok(Some(Cuadro {
            hoja: Box::new(hoja),
            flujo,
            lugares,
            secuencia: s,
            foto,
            nueva,
            numero,
            despues: Despues { marcas: t.marcas, referencia, inmediato: t.inmediato, larga: t.larga, cuadro: t.cuadro, orden },
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn hoja(&mut self, s: &Secuencia, p: &Parametros, t: &Trozo, foto: usize, orden: [i32; 2], referencia: bool, trozos: u32, flujo: u32) -> Result<Datos, Fallo> {
        let si = |b: bool| u32::from(b);
        let trabajo = s.trabajo();
        let mut h = Datos::nuevos(LARGO_HOJA);
        h.poner(0x34, &FINAL);
        // El final viene dicho.
        h.p8(0x44, 1);
        h.p32(0x48, flujo);
        h.p32(0x4c, trozos);
        h.p32(0x50, trabajo.bloques as u32);
        // Cuánto se le espera a un cuadro, en ciclos del motor.
        h.p32(0x54, 81_000_000);
        h.p32(0x58, s.bits_orden - 4);
        h.p32(0x5c, si(s.delta_siempre_cero));
        h.p32(0x60, si(s.solo_cuadros));
        h.p32(0x64, s.ancho);
        h.p32(0x68, s.alto);
        // En bloques de dos.
        h.p32(0x6c, 1);
        h.p32(0x70, si(p.aritmetico));
        h.p32(0x74, si(p.orden_abajo));
        h.p32(0x78, p.activas[0]);
        h.p32(0x7c, p.activas[1]);
        h.p32(0x80, si(p.control_filtro));
        h.p32(0x84, si(p.redundantes));
        h.p32(0x88, si(p.con_8x8));
        h.p32(0x8c, s.paso());
        h.p32(0x90, s.paso());
        h.p32(0x98, s.ancho * 16);
        h.p32(0xa4, s.paso() / 2);
        h.p32(0xac, trabajo.historia >> 8);
        let firmado = |v: i32, bits: u32| v as u32 & ((1 << bits) - 1);
        let banderas = si(s.mezcla_campos)
            | si(s.directa_8x8) << 1
            | si(p.con_pesos) << 2
            | si(p.intra_restringida) << 3
            | si(referencia) << 4
            | (s.bits_cuadro - 4) << 8
            | 1 << 12
            | s.orden << 14
            | firmado(p.cuantizador, 6) << 16
            | firmado(p.croma[0], 5) << 22
            | firmado(p.croma[1], 5) << 27;
        h.p32(0xb0, banderas);
        h.p32(0xb4, p.pesos_dobles | (foto as u32) << 2 | (foto as u32) << 9 | t.cuadro << 14);
        h.p32(0xb8, orden[0] as u32);
        h.p32(0xbc, orden[1] as u32);
        for n in 0..CUADROS {
            if !self.fotos[n].usada {
                continue;
            }
            let entrada = match self.fotos[n].entrada {
                Some(e) => e,
                None => {
                    let libre = (0..REFERENCIAS).find(|e| self.fotos.iter().all(|f| f.entrada != Some(*e)));
                    libre.ok_or_else(|| mal("más de 16 referencias"))?
                }
            };
            self.fotos[n].entrada = Some(entrada);
            let f = self.fotos[n];
            // Los dos campos son referencia: 1 corta, 2 larga.
            let marca = if f.larga { 2 } else { 1 };
            let e = 0xc0 + entrada * 16;
            h.p32(e, n as u32 | (n as u32) << 7 | 3 << 12 | si(f.larga) << 14 | si(f.falta) << 15 | marca << 17 | marca << 21);
            h.p32(e + 4, f.orden[0] as u32);
            h.p32(e + 8, f.orden[1] as u32);
            h.p32(e + 12, f.numero);
        }
        let planas = PLANAS;
        let m = p.matrices.as_ref().or(s.matrices.as_ref()).unwrap_or(&planas);
        for (n, x) in m.de4.iter().enumerate() {
            h.poner(0x1c0 + n * 16, x);
        }
        for (n, x) in m.de8.iter().enumerate() {
            h.poner(0x220 + n * 64, x);
        }
        h.p32(0x2d0, si(s.sin_perdida) << 1);
        Ok(h)
    }

    /// El cuadro ya se mandó: pone al día las referencias.
    pub fn terminar(&mut self, c: &Cuadro) {
        let d = &c.despues;
        self.cuadros = self.cuadros.wrapping_add(1);
        self.solto_todas = false;
        self.ultimo = d.cuadro;
        if !d.referencia {
            return;
        }
        self.ultimo_referencia = d.cuadro;
        let mut esta = Foto { usada: true, numero: d.cuadro, orden: d.orden, ..Foto::default() };
        if d.inmediato {
            if d.larga {
                (esta.larga, esta.numero) = (true, 0);
            }
        } else if let Some(marcas) = &d.marcas {
            for m in marcas {
                self.marcar(m, d.cuadro, &mut esta);
            }
            // Un flujo mal hecho puede dejar más de las que caben.
            if !esta.larga {
                self.correr(d.cuadro);
            }
        } else {
            self.correr(d.cuadro);
        }
        if let Some(f) = self.fotos.get_mut(c.foto) {
            *f = esta;
        }
    }

    fn corta_a(&self, cuadro: u32, distancia: u32) -> Option<usize> {
        let numero = i64::from(cuadro) - i64::from(distancia) - 1;
        self.fotos.iter().position(|f| f.usada && !f.larga && self.numero_corta(f, cuadro) == numero)
    }

    fn soltar_larga(&mut self, numero: u32) {
        for f in self.fotos.iter_mut().filter(|f| f.usada && f.larga && f.numero == numero) {
            *f = Foto::default();
        }
    }

    fn marcar(&mut self, m: &Marca, cuadro: u32, esta: &mut Foto) {
        match *m {
            Marca::SoltarCorta(d) => {
                if let Some(n) = self.corta_a(cuadro, d) {
                    self.fotos[n] = Foto::default();
                }
            }
            Marca::SoltarLarga(n) => self.soltar_larga(n),
            Marca::Alargar(d, n) => {
                if let Some(k) = self.corta_a(cuadro, d) {
                    self.soltar_larga(n);
                    self.fotos[k].larga = true;
                    self.fotos[k].numero = n;
                }
            }
            Marca::Limite(n) => {
                for f in self.fotos.iter_mut().filter(|f| f.usada && f.larga && f.numero >= n) {
                    *f = Foto::default();
                }
            }
            Marca::SoltarTodas => {
                self.soltar_todas();
                // Desde aquí se cuenta como si este hubiera sido clave.
                let menor = esta.orden[0].min(esta.orden[1]);
                esta.orden = esta.orden.map(|o| o.saturating_sub(menor));
                esta.numero = 0;
                (self.ultimo, self.ultimo_referencia, self.vueltas) = (0, 0, 0);
                (self.orden_alto, self.orden_bajo) = (0, i64::from(esta.orden[0]));
                self.solto_todas = true;
            }
            Marca::EstaLarga(n) => {
                self.soltar_larga(n);
                (esta.larga, esta.numero) = (true, n);
            }
        }
    }
}
