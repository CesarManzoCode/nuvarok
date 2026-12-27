//! El dibujo de un cuadro con las unidades de cálculo. Cada lista de triángulos
//! va por tandas de 1024 y en tres pasadas: preparar los triángulos, apuntar qué
//! casillas de 64×64 toca cada uno y pintar los píxeles. Todo corre en el
//! espacio del cliente: lo que no mapeó no se alcanza.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::cuadro::{
    AnchoIndice, Borde, Comparacion, Descarte, Filtro, Llamada, Mezcla, Rectangulo, Sombreado, Textura, Ventana, Zona,
};
use controlador::familias::video::{Cuadro, Formato, Superficie};

use crate::computo::Taller;
use crate::memoria::Gestor;
use crate::mmio::Mmio;
use crate::motor::{Cliente, Componer, Composicion, Copias, PLAZO_CLIENTE_US, Superficie as Propia, pedido, sin_calculo};
use crate::sombreadores::{self, Cual};

/// Triángulos por tanda, y píxeles por lado de casilla.
const TANDA: u32 = 1024;
const CASILLA: u32 = 64;
/// Lo que alcanzan las máscaras de una tanda.
const LADO: u32 = 8192;
/// Lo mayor que se deja mover una ventana.
const VENTANA: f32 = 16384.0;
/// La memoria de profundidad se cuenta en bloques de 128×128 de 64 KiB; dentro
/// van las líneas seguidas, con un número de coma flotante por píxel.
const BLOQUE_Z: u32 = 128;
const BYTES_BLOQUE_Z: u64 = 64 << 10;

fn malo(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

/// Lo que ocupa una superficie, si está bien hecha.
fn zona_de(s: &Superficie, que: &str) -> Result<Zona, Fallo> {
    let linea = u64::from(s.ancho) * 4;
    if s.ancho == 0 || s.alto == 0 || s.ancho > LADO || s.alto > LADO || s.direccion % 4 != 0 || s.paso % 4 != 0 || u64::from(s.paso) < linea {
        return Err(malo(format!("{que} de {}×{} en {:#x}, con {} bytes por línea", s.ancho, s.alto, s.direccion, s.paso)));
    }
    Ok(Zona::nueva(s.direccion, u64::from(s.paso) * u64::from(s.alto - 1) + linea))
}

/// Que el cliente tenga mapeada la zona entera, aunque sea en varios búferes.
fn alcanza(c: &Cliente, z: &Zona, escribir: bool, que: &str) -> Result<(), Fallo> {
    let fin = z.fin().filter(|_| z.largo > 0).ok_or_else(|| malo(format!("{que}: una zona de {} bytes en {:#x}", z.largo, z.direccion)))?;
    let mut d = z.direccion;
    while d < fin {
        let suyo = c.mapas.range(..=d).next_back().filter(|(_, m)| m.escribir || !escribir);
        match suyo.map(|(&en, m)| en.saturating_add(m.bytes)) {
            Some(hasta) if hasta > d => d = hasta,
            _ => return Err(malo(format!("{que}: {d:#x} no está mapeado{}", if escribir { " para escribir" } else { "" }))),
        }
    }
    Ok(())
}

/// El menor entero que no baja de `v`, que es positivo y pequeño.
fn hacia_arriba(v: f32) -> u32 {
    let t = v as u32;
    if (t as f32) < v { t + 1 } else { t }
}

/// Un color en el formato de su superficie.
fn pixel(c: [f32; 4], formato: Formato) -> u32 {
    let [r, g, b, a] = c.map(|x| if x > 0.0 { x.min(1.0) } else { 0.0 });
    let n = |x: f32, tope: u32| (x * tope as f32 + 0.5) as u32;
    match formato {
        Formato::Xrgb2101010 => 3 << 30 | n(r, 1023) << 20 | n(g, 1023) << 10 | n(b, 1023),
        Formato::Argb8888 => n(a, 255) << 24 | n(r, 255) << 16 | n(g, 255) << 8 | n(b, 255),
        _ => 0xff << 24 | n(r, 255) << 16 | n(g, 255) << 8 | n(b, 255),
    }
}

/// La parte del destino que toca un dibujo: (x0, y0, x1, y1).
fn recorte(d: &Superficie, v: &Ventana, r: Option<Rectangulo>) -> Option<(u32, u32, u32, u32)> {
    let r = r.unwrap_or(Rectangulo { x: 0, y: 0, ancho: d.ancho, alto: d.alto });
    let x0 = r.x.max(v.x.max(0.0) as u32);
    let y0 = r.y.max(v.y.max(0.0) as u32);
    let x1 = r.x.saturating_add(r.ancho).min(d.ancho).min(hacia_arriba((v.x + v.ancho).max(0.0)));
    let y1 = r.y.saturating_add(r.alto).min(d.alto).min(hacia_arriba((v.y + v.alto).max(0.0)));
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

fn comprobar_ventana(v: &Ventana) -> Result<(), Fallo> {
    let cabe = |x: f32| x > -VENTANA && x < VENTANA;
    let z = |x: f32| (0.0..=1.0).contains(&x);
    let bien = cabe(v.x) && cabe(v.y) && v.ancho > 0.0 && v.alto > 0.0 && cabe(v.ancho) && cabe(v.alto) && z(v.z_cerca) && z(v.z_lejos);
    if bien { Ok(()) } else { Err(malo(format!("una ventana {v:?}"))) }
}

/// Un dibujo ya comprobado: lo que cambia de una tanda a otra se pone al armarla.
struct Preparado {
    parametros: [u32; 68],
    indices: u64,
    ancho_indice: u64,
    triangulos: u32,
    recorte: (u32, u32, u32, u32),
}

/// Dónde está cada cosa en los parámetros, en palabras.
const EN_INDICES: usize = 6;
const EN_TRIANGULOS: usize = 10;
const EN_MASCARAS: usize = 12;
const EN_CUENTA: usize = 19;

fn doble(p: &mut [u32; 68], en: usize, v: u64) {
    p[en] = v as u32;
    p[en + 1] = (v >> 32) as u32;
}

/// La casilla donde empieza la cuadrícula de un recorte, en píxeles.
fn origen((x0, y0, ..): (u32, u32, u32, u32)) -> (u32, u32) {
    (x0 / CASILLA * CASILLA, y0 / CASILLA * CASILLA)
}

fn preparar(c: &Cliente, cuadro: &Cuadro, escritas: &[Zona], paso_z: u32, d: &Llamada) -> Result<Option<Preparado>, Fallo> {
    if d.cuenta == 0 || d.cuenta % 3 != 0 {
        return Err(malo(format!("{} índices no son triángulos", d.cuenta)));
    }
    let ancho_indice = d.ancho_indice.bytes();
    if d.indices.direccion % ancho_indice != 0 || u64::from(d.cuenta) * ancho_indice > d.indices.largo {
        return Err(malo(format!("{} índices de {ancho_indice} bytes en {:?}", d.cuenta, d.indices)));
    }
    if d.vertices.direccion % 4 != 0 {
        return Err(malo("los vértices no empiezan en un múltiplo de 4"));
    }
    alcanza(c, &d.indices, false, "los índices")?;
    alcanza(c, &d.vertices, false, "los vértices")?;
    let (sombreado, textura): (u32, Option<&Textura>) = match &d.sombreado {
        Sombreado::Color => (0, None),
        Sombreado::Textura(t) => (1, Some(t)),
        Sombreado::TexturaAlfa(t) => (2, Some(t)),
        Sombreado::Propios(_) => return Err(Fallo::no_soportado("sombreadores propios del programa en esta gráfica")),
    };
    if let Some(t) = textura {
        let z = zona_de(&t.superficie, "una textura")?;
        alcanza(c, &z, false, "la textura")?;
        if escritas.iter().any(|e| e.cruza(&z)) {
            return Err(malo("una textura sobre lo que se está dibujando"));
        }
    }
    let prueba = match d.prueba {
        // Escribir la profundidad sin prueba es que pase siempre.
        None if d.escribir_z => Some(Comparacion::Siempre),
        p => p,
    };
    if prueba.is_some() && cuadro.profundidad.is_none() {
        return Err(malo("la prueba de profundidad en un cuadro que no la tiene"));
    }
    let destino = &cuadro.destino;
    let toda = Ventana { x: 0.0, y: 0.0, ancho: destino.ancho as f32, alto: destino.alto as f32, z_cerca: 0.0, z_lejos: 1.0 };
    let v = d.ventana.unwrap_or(toda);
    comprobar_ventana(&v)?;
    let Some(recorte) = recorte(destino, &v, d.recorte) else {
        return Ok(None);
    };

    let mut p = [0u32; 68];
    doble(&mut p, 0, destino.direccion);
    doble(&mut p, 2, cuadro.profundidad.map_or(0, |z| z.direccion));
    doble(&mut p, 4, d.vertices.direccion);
    doble(&mut p, 8, d.vertices.largo);
    p[16] = destino.paso;
    p[17] = formato(destino)?;
    p[18] = paso_z;
    p[20] = u32::from(d.ancho_indice == AnchoIndice::Bits16);
    p[21] = match d.descarte {
        Descarte::Ninguno => 0,
        Descarte::Frontales => 1,
        Descarte::Traseras => 2,
    };
    p[22] = match d.mezcla {
        Mezcla::Ninguna => 0,
        Mezcla::Premultiplicada => 1,
        Mezcla::Recta => 2,
        Mezcla::Suma => 3,
    };
    p[23] = match prueba {
        Some(Comparacion::Nunca) => 0,
        Some(Comparacion::Menor) => 1,
        Some(Comparacion::Igual) => 2,
        Some(Comparacion::MenorIgual) => 3,
        Some(Comparacion::Mayor) => 4,
        Some(Comparacion::Distinto) => 5,
        Some(Comparacion::MayorIgual) => 6,
        Some(Comparacion::Siempre) => 7,
        None => 8,
    };
    p[24] = u32::from(d.escribir_z);
    p[25] = u32::from(d.escribir_color);
    p[26] = sombreado;
    if let Some(t) = textura {
        doble(&mut p, 14, t.superficie.direccion);
        p[27] = u32::from(t.filtro == Filtro::Bilineal);
        p[28] = match t.borde {
            Borde::Repetir => 0,
            Borde::Espejo => 1,
            Borde::Estirar => 2,
        };
        p[29] = t.superficie.ancho;
        p[30] = t.superficie.alto;
        p[31] = t.superficie.paso;
        p[32] = formato(&t.superficie)?;
    }
    p[33] = (recorte.2 - origen(recorte).0).div_ceil(CASILLA);
    let numeros = d.color.iter().chain(&d.matriz);
    for (en, x) in p[36..56].iter_mut().zip(numeros) {
        *en = x.to_bits();
    }
    let (medio_x, medio_y) = (v.ancho / 2.0, v.alto / 2.0);
    let ventana = [medio_x, medio_y, v.x + medio_x, v.y + medio_y, v.z_lejos - v.z_cerca, v.z_cerca];
    for (en, x) in p[56..62].iter_mut().zip(ventana) {
        *en = x.to_bits();
    }
    (p[64], p[65], p[66], p[67]) = recorte;
    Ok(Some(Preparado { parametros: p, indices: d.indices.direccion, ancho_indice, triangulos: d.cuenta / 3, recorte }))
}

fn formato(s: &Superficie) -> Result<u32, Fallo> {
    sombreadores::formato(Formato::from(s.formato)).ok_or_else(|| Fallo::no_soportado(&format!("dibujar en {:?}", s.formato)))
}

/// Las tres pasadas de una tanda.
fn tanda(t: &mut Taller, d: &Preparado, desde: u32) -> Result<(), Fallo> {
    let (mascaras, triangulos) = t.borradores().ok_or_else(sin_calculo)?;
    let cuenta = (d.triangulos - desde).min(TANDA);
    let mut p = d.parametros;
    doble(&mut p, EN_INDICES, d.indices + u64::from(desde) * 3 * d.ancho_indice);
    doble(&mut p, EN_TRIANGULOS, triangulos);
    doble(&mut p, EN_MASCARAS, mascaras);
    p[EN_CUENTA] = cuenta;
    let parametros = t.parametros(&p)?;
    let (ox, oy) = origen(d.recorte);
    let (ancho, alto) = (d.recorte.2 - ox, d.recorte.3 - oy);
    t.lanzar(Cual::Preparar, parametros, (cuenta.div_ceil(16), 1, 1))?;
    t.barrera();
    t.lanzar(Cual::Repartir, parametros, (2, ancho.div_ceil(CASILLA), alto.div_ceil(CASILLA)))?;
    t.barrera();
    t.lanzar(Cual::Pintar, parametros, (ancho.div_ceil(8), alto.div_ceil(8), 1))?;
    t.barrera();
    Ok(())
}

/// Llena una superficie entera con un píxel.
fn limpiar(t: &mut Taller, destino: Propia, ancho: u32, alto: u32, color: u32) -> Result<(), Fallo> {
    let hasta = (0, 0, ancho, alto);
    let c = Componer { que: Composicion::Llenar([color, 0]), destino, hasta, origen: None, desde: hasta, bilineal: false };
    let parametros = t.parametros(&pedido(&c))?;
    t.lanzar(Cual::Componer, parametros, (ancho.div_ceil(8), alto.div_ceil(8), 1))?;
    t.barrera();
    Ok(())
}

impl Copias {
    /// Dibuja un cuadro en el espacio de un cliente. Lo comprueba entero antes de
    /// mandar nada.
    pub fn dibujar(&mut self, mmio: &Mmio, gestor: &mut Gestor, id: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        let c = self.cliente(id)?;
        let destino = &cuadro.destino;
        let zona = zona_de(destino, "un destino")?;
        alcanza(c, &zona, true, "el destino")?;
        let mut escritas = Vec::from([zona]);
        let paso_z = destino.ancho.next_multiple_of(BLOQUE_Z) * 4;
        if let Some(z) = cuadro.profundidad {
            let bloques = u64::from(destino.ancho.div_ceil(BLOQUE_Z)) * u64::from(destino.alto.div_ceil(BLOQUE_Z));
            let zona_z = Zona::nueva(z.direccion, bloques * BYTES_BLOQUE_Z);
            if z.direccion % BYTES_BLOQUE_Z != 0 || zona_z.cruza(&zona) {
                return Err(malo(format!("la profundidad en {:#x}", z.direccion)));
            }
            alcanza(c, &zona_z, true, "la profundidad")?;
            escritas.push(zona_z);
        }
        if let Some(z) = cuadro.limpiar_z
            && (cuadro.profundidad.is_none() || !(0.0..=1.0).contains(&z))
        {
            return Err(malo(format!("limpiar la profundidad con {z}")));
        }
        let mut dibujos = Vec::with_capacity(cuadro.dibujos.len());
        for (n, d) in cuadro.dibujos.iter().enumerate() {
            let p = preparar(c, cuadro, &escritas, paso_z, d).map_err(|f| f.en(&format!("el dibujo {n}")))?;
            dibujos.extend(p);
        }
        let formato_destino = formato(destino)?;

        let t = self.preparar_taller(mmio, gestor, id)?;
        // `propia` solo le importa al motor de copias.
        let lineal = |va, paso, formato| Propia { va, paso, bytes: 4, formato: Some(formato), propia: false };
        if let Some(color) = cuadro.limpiar {
            let color = pixel(color, Formato::from(destino.formato));
            limpiar(t, lineal(destino.direccion, destino.paso, formato_destino), destino.ancho, destino.alto, color)?;
        }
        if let (Some(z), Some(p)) = (cuadro.limpiar_z, cuadro.profundidad) {
            limpiar(t, lineal(p.direccion, paso_z, 0), destino.ancho, destino.alto, z.to_bits())?;
        }
        for d in &dibujos {
            for desde in (0..d.triangulos).step_by(TANDA as usize) {
                if !self.taller_de(id)?.cabe(3) {
                    let trabajo = self.enviar_taller(mmio, id)?;
                    self.esperar(mmio, trabajo, PLAZO_CLIENTE_US)?;
                    self.preparar_taller(mmio, gestor, id)?;
                }
                tanda(self.taller_de(id)?, d, desde)?;
            }
        }
        self.enviar_taller(mmio, id)
    }
}
