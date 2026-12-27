//! El dibujo de cuadros con el motor 3D. El color va directo al destino, que es
//! lineal; con profundidad, el motor exige que los dos estén en bloques: se
//! dibuja en una copia en bloques y al final se lleva al destino.

mod estado;
mod sombreadores;
mod texturas;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::cuadro::{Comparacion, Cuadro, Descarte, LARGO_VERTICE, Llamada, Mezcla, Rectangulo, Sombreado, Textura, Ventana, Zona};
use controlador::familias::video::{FormatoPixel, Superficie};
use controlador::pci::dma::Tramo;
use controlador::{Causa, Fallo};

use crate::chip::Generacion;
use crate::clientes::Almacen;
use crate::cola::{Canal, Compartido, PALABRAS_MAXIMAS, PLAZO_US, Tanda, uno_y_repetido};
use crate::graficos::{COPIA, DIBUJO, ESTADO};
use crate::memoria::{BuferVideo, PAGINA, Video};
use crate::mmu::{Clase, EN_BLOQUES, Permisos};
use sombreadores::Cual;

const GIB: u64 = 1 << 30;
/// Lo que el dibujo usa del espacio de cada cliente, justo debajo del estado del
/// motor de gráficos.
pub const LIENZO: u64 = ESTADO - (2 + FONDOS) * GIB;
const TABLAS: u64 = LIENZO;
const COLOR: u64 = LIENZO + GIB;
const FONDO: u64 = LIENZO + 2 * GIB;
/// Memorias de profundidad que se tienen a la vista a la vez.
const FONDOS: u64 = 8;

/// Dónde va cada cosa en las tablas.
const LARGO_SOMBREADOR: usize = 0x1000;
const MUESTREADORES: usize = 0x8000;
const CONSTANTES: usize = 0x9000;
const LARGO_CONSTANTES: u32 = 0x100;
const TEXTURAS: usize = 0x1_0000;
/// Texturas distintas entre los cuadros que no terminaron.
const LUGARES: usize = 16384;
const LARGO_TABLAS: usize = TEXTURAS + LUGARES * texturas::LARGO;

const LADO_MAXIMO: u32 = 16384;
/// Un bloque: 64 bytes por 8 filas, 16 veces hacia abajo.
const FILAS_BLOQUE: u32 = 128;
const PUNTOS_BLOQUE: u32 = 128;
const ALTO_BLOQUE: u32 = 4;
/// Lo que se alinea la profundidad.
pub const CASILLA: u64 = 0x1_0000;
/// Lo más que ocupa un dibujo o la preparación de un cuadro, en palabras.
const HOLGURA: usize = 1024;

/// Por dirección: cuánto mide, qué es y si el cliente lo puede escribir.
pub type Mapas = BTreeMap<u64, (u64, Almacen, bool)>;
/// El motor 3D nombra el destino, los vértices y los índices con 40 bits.
const FIN_CORTAS: u64 = 1 << 40;

fn argumento(t: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, t)
}

/// Lo que ocupa en bloques una imagen de 32 bits por punto.
fn en_bloques(ancho: u32, alto: u32) -> (u32, u64) {
    let paso = ancho.next_multiple_of(PUNTOS_BLOQUE) * 4;
    (paso, u64::from(paso) * u64::from(alto.next_multiple_of(FILAS_BLOQUE)))
}

/// El formato como lo llama el motor 3D.
fn formato(f: FormatoPixel) -> u32 {
    match f {
        FormatoPixel::Xrgb8888 => 0xe6,
        FormatoPixel::Argb8888 => 0xcf,
        FormatoPixel::Xrgb2101010 => 0xdf,
    }
}

/// Una memoria de profundidad del cliente, vista en bloques.
struct Fondo {
    memoria: Rc<BuferVideo>,
    inicio: u64,
    largo: u64,
    lugar: u64,
}

/// Lo que el dibujo guarda de un cliente. Se suelta después de su canal.
pub struct Lienzo {
    espacio: Compartido,
    video: Rc<Video>,
    generacion: Generacion,
    tablas: BuferVideo,
    largos: [u32; 4],
    color: Option<BuferVideo>,
    fondos: Vec<Fondo>,
    /// El próximo lugar de textura, y los que usan los cuadros mandados.
    siguiente: usize,
    usos: VecDeque<(u64, usize, usize)>,
}

fn poner_mapa(espacio: &Compartido, va: u64, bus: u64, largo: u64, escribir: bool, tipo: u8) -> Result<(), Fallo> {
    let tramo = Tramo { bus, largo: largo as usize };
    espacio.borrow_mut().mapear_tipo(va, &[tramo], Clase::Video, Permisos { escribir, privado: false }, tipo)
}

/// Las órdenes de un cuadro, que se mandan por partes si son muchas.
struct Envio<'a> {
    canal: &'a Canal,
    t: Tanda,
}

impl Envio<'_> {
    fn hacer_lugar(&mut self) -> Result<(), Fallo> {
        if self.t.palabras.len() + HOLGURA > PALABRAS_MAXIMAS {
            self.canal.mandar(&self.t.palabras)?;
            self.t.palabras.clear();
        }
        Ok(())
    }

    fn d(&mut self, metodo: u32, datos: &[u32]) {
        self.t.poner(DIBUJO, metodo, datos);
    }
}

/// Un cuadro ya revisado.
struct Revisado {
    con_fondo: bool,
    /// Qué memoria de video es la profundidad y desde dónde.
    fondo: Option<(Rc<BuferVideo>, u64, u64)>,
}

fn zona_de(s: &Superficie) -> Result<Zona, Fallo> {
    let mal = |que: &str| Err(argumento(format!("superficie {:x?}: {}", s, que)));
    if s.ancho == 0 || s.alto == 0 || s.ancho > LADO_MAXIMO || s.alto > LADO_MAXIMO {
        return mal("lado fuera de 1 a 16384");
    }
    if s.direccion % 256 != 0 {
        return mal("la dirección no es múltiplo de 256");
    }
    if s.paso % 256 != 0 || s.paso / 4 < s.ancho || s.paso / 4 > LADO_MAXIMO {
        return mal("el paso no es múltiplo de 256, no cubre el ancho o pasa de 16384 puntos");
    }
    let z = Zona::nueva(s.direccion, u64::from(s.paso) * u64::from(s.alto));
    if z.fin().is_none() {
        return mal("se sale de las direcciones");
    }
    Ok(z)
}

fn textura_de(d: &Llamada) -> Option<&Textura> {
    match &d.sombreado {
        Sombreado::Textura(t) | Sombreado::TexturaAlfa(t) => Some(t),
        _ => None,
    }
}

/// Toda la zona tiene algo mapeado, y se puede escribir si hace falta.
fn cubierta(mapas: &Mapas, z: &Zona, escribir: bool, que: &str) -> Result<(), Fallo> {
    let fin = z.fin().filter(|_| z.largo > 0);
    let mut en = z.direccion;
    while let Some(fin) = fin {
        if en >= fin {
            return Ok(());
        }
        match mapas.range(..=en).next_back() {
            Some((desde, (largo, _, puede))) if desde + largo > en && (*puede || !escribir) => en = desde + largo,
            _ => break,
        }
    }
    Err(argumento(format!("{} está en {:x?}, que el cliente no tiene mapeado entero{}", que, z, if escribir { " y para escribir" } else { "" })))
}

/// Lo mismo, para lo que además se nombra con 40 bits.
fn cerca(mapas: &Mapas, z: &Zona, escribir: bool, que: &str) -> Result<(), Fallo> {
    if z.fin().is_none_or(|f| f > FIN_CORTAS) {
        return Err(Fallo::no_soportado(&format!("{} en {:x?}: el motor 3D solo llega a los primeros {} GiB del espacio", que, z, FIN_CORTAS >> 30)));
    }
    cubierta(mapas, z, escribir, que)
}

fn revisar(c: &Cuadro, mapas: &Mapas) -> Result<Revisado, Fallo> {
    let destino = zona_de(&c.destino).map_err(|f| f.en("el destino"))?;
    cerca(mapas, &destino, true, "el destino")?;
    let mut escritas = alloc::vec![destino];
    if let Some(p) = &c.profundidad {
        let z = Zona::nueva(p.direccion, en_bloques(c.destino.ancho, c.destino.alto).1);
        if p.direccion % CASILLA != 0 || z.fin().is_none() {
            return Err(argumento(format!("la profundidad en {:#x} no es múltiplo de 64 KiB o se sale de las direcciones", p.direccion)));
        }
        if z.cruza(&destino) {
            return Err(argumento(format!("la profundidad {:x?} se cruza con el destino {:x?}", z, destino)));
        }
        cubierta(mapas, &z, true, "la profundidad")?;
        escritas.push(z);
    } else if c.limpiar_z.is_some() {
        return Err(argumento(String::from("llenar la profundidad de un cuadro que no la tiene")));
    }
    if c.limpiar_z.is_some_and(|z| !(0.0..=1.0).contains(&z)) {
        return Err(argumento(format!("llenar la profundidad con {:?}: va de 0 a 1", c.limpiar_z)));
    }
    let mut con_fondo = c.limpiar_z.is_some();
    for (n, d) in c.dibujos.iter().enumerate() {
        let mal = |que: String| Err(argumento(format!("dibujo {} del cuadro: {}", n, que)));
        if d.cuenta == 0 || d.cuenta % 3 != 0 {
            return mal(format!("{} índices no son triángulos enteros", d.cuenta));
        }
        let ancho = d.ancho_indice.bytes();
        if d.indices.direccion % ancho != 0 || u64::from(d.cuenta) * ancho > d.indices.largo {
            return mal(format!("{} índices de {} bytes no caben alineados en {:x?}", d.cuenta, ancho, d.indices));
        }
        if d.vertices.direccion % 4 != 0 {
            return mal(format!("los vértices en {:#x} no son múltiplo de 4", d.vertices.direccion));
        }
        if d.prueba.is_some() || d.escribir_z {
            if c.profundidad.is_none() {
                return mal(String::from("usa profundidad y el cuadro no la tiene"));
            }
            con_fondo = true;
        }
        cerca(mapas, &d.vertices, false, "los vértices").map_err(|f| f.en(&format!("dibujo {}", n)))?;
        cerca(mapas, &d.indices, false, "los índices").map_err(|f| f.en(&format!("dibujo {}", n)))?;
        if let Sombreado::Propios(_) = &d.sombreado {
            return Err(Fallo::no_soportado("dibujar con sombreadores del cliente: el servicio los describe para GCN y RDNA; con `ordenar` sí se pueden usar"));
        }
        if let Some(t) = textura_de(d) {
            let z = zona_de(&t.superficie).map_err(|f| f.en(&format!("la textura del dibujo {}", n)))?;
            if escritas.iter().any(|e| e.cruza(&z)) {
                return mal(format!("la textura {:x?} se cruza con lo que el cuadro escribe", z));
            }
            cubierta(mapas, &z, false, "la textura").map_err(|f| f.en(&format!("dibujo {}", n)))?;
        }
        if let Some(v) = &d.ventana {
            ventana_valida(v)?;
        }
    }
    let fondo = match &c.profundidad {
        Some(p) if con_fondo => Some(memoria_del_fondo(mapas, p.direccion, en_bloques(c.destino.ancho, c.destino.alto).1)?),
        _ => None,
    };
    Ok(Revisado { con_fondo, fondo })
}

fn memoria_del_fondo(mapas: &Mapas, va: u64, largo: u64) -> Result<(Rc<BuferVideo>, u64, u64), Fallo> {
    let Some((desde, (n, almacen, _))) = mapas.range(..=va).next_back() else { return Err(argumento(format!("no hay nada en {:#x}", va))) };
    let Almacen::Video(b) = almacen else { return Err(Fallo::no_soportado("una profundidad fuera de la memoria de video")) };
    let d = va - desde;
    if d + largo > *n || (b.inicio() + d) % CASILLA != 0 {
        return Err(argumento(format!("la profundidad en {:#x} no está entera en un búfer o no cae en 64 KiB de la memoria de video", va)));
    }
    Ok((b.clone(), b.inicio() + d, largo))
}

fn ventana_valida(v: &Ventana) -> Result<(), Fallo> {
    let lado = LADO_MAXIMO as f32;
    let dentro = |a: f32, min: f32, max: f32| a >= min && a <= max;
    let bien = dentro(v.x, -lado, lado)
        && dentro(v.y, -lado, lado)
        && v.ancho > 0.0
        && v.alto > 0.0
        && dentro(v.x + v.ancho, -lado, lado)
        && dentro(v.y + v.alto, -lado, lado)
        && dentro(v.z_cerca, 0.0, 1.0)
        && dentro(v.z_lejos, 0.0, 1.0);
    if bien { Ok(()) } else { Err(argumento(format!("ventana {:?} fuera de -16384 a 16384 o con profundidad fuera de 0 a 1", v))) }
}

/// De `desde` a `hasta`, en puntos enteros y dentro de `lado`.
fn tramo(desde: f32, hasta: f32, lado: u32) -> (u32, u32) {
    // La conversión ya deja en cero lo negativo.
    let a = (desde as u32).min(lado);
    let entero = hasta as u32;
    let b = if (entero as f32) < hasta { entero + 1 } else { entero };
    (a, b.min(lado).max(a))
}

/// Qué parte del destino toca un dibujo; `None` si ninguna.
fn recorte(c: &Cuadro, r: Option<Rectangulo>) -> Option<(u32, u32, u32, u32)> {
    let (ancho, alto) = (c.destino.ancho, c.destino.alto);
    let Some(r) = r else { return Some((0, 0, ancho, alto)) };
    let (x1, y1) = (r.x.saturating_add(r.ancho).min(ancho), r.y.saturating_add(r.alto).min(alto));
    (r.x < x1 && r.y < y1).then_some((r.x, r.y, x1, y1))
}

/// Una copia entre el destino lineal y su copia en bloques.
fn copiar(t: &mut Tanda, s: &Superficie, a_bloques: bool) {
    let (paso, _) = en_bloques(s.ancho, s.alto);
    let (de, a) = if a_bloques { ((s.direccion, s.paso), (COLOR, paso)) } else { ((COLOR, paso), (s.direccion, s.paso)) };
    t.direccion(COPIA, 0x400, de.0);
    t.direccion(COPIA, 0x408, a.0);
    t.poner(COPIA, 0x410, &[de.1, a.1, s.ancho * 4, s.alto]);
    // Tamaño del bloque, medidas en bytes y filas, una capa, desde el principio.
    let (medidas, origen) = if a_bloques { (0x70c, 0x74c) } else { (0x728, 0x744) };
    t.poner(COPIA, medidas, &[ALTO_BLOQUE << 4 | 1 << 12, paso, s.alto, 1, 0]);
    t.poner(COPIA, origen, &[0, 0]);
    // Termina lo anterior, vacía al terminar, de varias filas; lo lineal se dice.
    let lineal = if a_bloques { 1 << 7 } else { 1 << 8 };
    t.poner(COPIA, 0x300, &[2 | 1 << 2 | 1 << 9 | lineal]);
}

impl Lienzo {
    pub fn nuevo(espacio: &Compartido, video: &Rc<Video>, generacion: Generacion) -> Result<Lienzo, Fallo> {
        let tablas = video.reservar(LARGO_TABLAS as u64, CASILLA)?;
        let nueva = generacion >= Generacion::Gb10x;
        let mut largos = [0; 4];
        for (n, cual) in Cual::TODOS.into_iter().enumerate() {
            let palabras = sombreadores::armar(cual, nueva);
            largos[n] = palabras.len() as u32 * 4;
            if largos[n] as usize > LARGO_SOMBREADOR {
                return Err(Fallo::protocolo(format!("el sombreador {:?} mide {} bytes", cual, largos[n])));
            }
            for (k, p) in palabras.iter().enumerate() {
                tablas.escribir32(n * LARGO_SOMBREADOR + k * 4, *p);
            }
        }
        for n in 0..texturas::MUESTREADORES {
            for (k, p) in texturas::muestreador(n as u32).iter().enumerate() {
                tablas.escribir32(MUESTREADORES + n * texturas::LARGO + k * 4, *p);
            }
        }
        video.asentar();
        poner_mapa(espacio, TABLAS, tablas.inicio(), tablas.largo(), true, 0)?;
        Ok(Lienzo {
            espacio: espacio.clone(),
            video: video.clone(),
            generacion,
            tablas,
            largos,
            color: None,
            fondos: Vec::new(),
            siguiente: 0,
            usos: VecDeque::new(),
        })
    }

    /// Se va a soltar esa memoria: ya no se ve en bloques. El canal está quieto.
    pub fn olvidar(&mut self, almacen: &Almacen) -> Result<(), Fallo> {
        let Almacen::Video(b) = almacen else { return Ok(()) };
        while let Some(n) = self.fondos.iter().position(|f| Rc::ptr_eq(&f.memoria, b)) {
            self.quitar_fondo(n)?;
        }
        Ok(())
    }

    fn quitar_fondo(&mut self, n: usize) -> Result<(), Fallo> {
        let (va, largo) = (FONDO + self.fondos[n].lugar * GIB, self.fondos[n].largo);
        self.espacio.borrow_mut().desmapear(va, largo)?;
        self.fondos.remove(n);
        Ok(())
    }

    /// Dónde se ve en bloques esa memoria.
    fn ver_fondo(&mut self, canal: &Canal, (memoria, inicio, largo): (Rc<BuferVideo>, u64, u64)) -> Result<u64, Fallo> {
        let largo = largo.next_multiple_of(PAGINA);
        if let Some(n) = self.fondos.iter().position(|f| f.inicio == inicio && f.largo >= largo && Rc::ptr_eq(&f.memoria, &memoria)) {
            // Lo último usado queda al final: lo que sobra se quita del principio.
            let f = self.fondos.remove(n);
            let va = FONDO + f.lugar * GIB;
            self.fondos.push(f);
            return Ok(va);
        }
        if self.fondos.len() as u64 >= FONDOS {
            canal.esperar(canal.ultima(), PLAZO_US)?;
            self.quitar_fondo(0)?;
        }
        let lugar = (0..FONDOS).find(|l| self.fondos.iter().all(|f| f.lugar != *l)).unwrap_or(0);
        let va = FONDO + lugar * GIB;
        poner_mapa(&self.espacio, va, inicio, largo, true, EN_BLOQUES)?;
        self.fondos.push(Fondo { memoria, inicio, largo, lugar });
        Ok(va)
    }

    /// La copia en bloques del destino, de al menos `largo` bytes.
    fn preparar_color(&mut self, canal: &Canal, largo: u64) -> Result<(), Fallo> {
        if self.color.as_ref().is_some_and(|b| b.largo() >= largo) {
            return Ok(());
        }
        canal.esperar(canal.ultima(), PLAZO_US)?;
        if let Some(b) = &self.color {
            self.espacio.borrow_mut().desmapear(COLOR, b.largo())?;
        }
        self.color = None;
        // Los programas pueden leer su espacio entero: va en cero.
        let b = self.video.reservar(largo, CASILLA)?;
        self.video.asentar();
        poner_mapa(&self.espacio, COLOR, b.inicio(), b.largo(), true, EN_BLOQUES)?;
        self.color = Some(b);
        Ok(())
    }

    /// Escribe los descriptores de las texturas del cuadro, sin repetir, y da
    /// dónde quedó la de cada dibujo y qué tramo se usó.
    fn poner_texturas(&mut self, canal: &Canal, c: &Cuadro) -> Result<(Vec<u32>, usize, usize), Fallo> {
        let mut distintas: BTreeMap<(u64, u32, u32, u32, u32), usize> = BTreeMap::new();
        let mut lista: Vec<&Superficie> = Vec::new();
        let mut cuales = Vec::with_capacity(c.dibujos.len());
        for d in &c.dibujos {
            let Some(t) = textura_de(d) else {
                cuales.push(0);
                continue;
            };
            let s = &t.superficie;
            let n = *distintas.entry((s.direccion, s.ancho, s.alto, s.paso, formato(s.formato))).or_insert_with(|| {
                lista.push(s);
                lista.len() - 1
            });
            cuales.push(n);
        }
        if lista.len() > LUGARES {
            return Err(Fallo::nuevo(Causa::Lleno, format!("un cuadro con {} texturas distintas: caben {}", lista.len(), LUGARES)));
        }
        let inicio = if self.siguiente + lista.len() > LUGARES { 0 } else { self.siguiente };
        let fin = inicio + lista.len();
        let hecho = canal.hecho();
        while self.usos.front().is_some_and(|u| u.0 <= hecho) {
            self.usos.pop_front();
        }
        while let Some(&(marca, a, b)) = self.usos.front() {
            if !self.usos.iter().any(|u| u.1 < fin && inicio < u.2) {
                break;
            }
            if a < b {
                canal.esperar(marca, PLAZO_US)?;
            }
            self.usos.pop_front();
        }
        for (n, s) in lista.iter().enumerate() {
            let en = TEXTURAS + (inicio + n) * texturas::LARGO;
            for (k, p) in texturas::textura(s, self.generacion >= Generacion::Gb10x).iter().enumerate() {
                self.tablas.escribir32(en + k * 4, *p);
            }
        }
        self.siguiente = fin;
        let lugares = c.dibujos.iter().zip(cuales).map(|(d, n)| match textura_de(d) {
            Some(t) => (inicio + n) as u32 | texturas::lugar(t.filtro, t.borde) << 20,
            None => 0,
        });
        Ok((lugares.collect(), inicio, fin))
    }

    /// Revisa el cuadro, lo manda y da la marca con que termina.
    pub fn dibujar(&mut self, canal: &Canal, con_copia: bool, mapas: &Mapas, c: &Cuadro) -> Result<u64, Fallo> {
        let r = revisar(c, mapas)?;
        if r.con_fondo && !con_copia {
            return Err(Fallo::no_soportado("dibujar con profundidad sin el motor de copia de los gráficos"));
        }
        let fondo = match r.fondo {
            Some(f) => {
                self.preparar_color(canal, en_bloques(c.destino.ancho, c.destino.alto).1)?;
                Some(self.ver_fondo(canal, f)?)
            }
            None => None,
        };
        let (lugares, inicio, fin) = self.poner_texturas(canal, c)?;
        let mut e = Envio { canal, t: Tanda::nueva() };
        e.t.quieto();
        if fondo.is_some() && c.limpiar.is_none() {
            copiar(&mut e.t, &c.destino, true);
            e.t.quieto();
        }
        self.preparar(&mut e, c, fondo);
        let mut puesto = None;
        for (d, lugar) in c.dibujos.iter().zip(lugares) {
            e.hacer_lugar()?;
            trazar(&mut e, c, d, lugar, &mut |e, cual| {
                if puesto != Some(cual) {
                    self.poner_sombreador(e, 5, cual);
                    puesto = Some(cual);
                }
            });
        }
        if fondo.is_some() {
            // Lo dibujado sale de las cachés del motor antes de copiarse.
            e.d(0x110, &[0]);
            e.t.quieto();
            copiar(&mut e.t, &c.destino, false);
        }
        let marca = canal.mandar(&e.t.palabras)?;
        if inicio < fin {
            self.usos.push_back((marca, inicio, fin));
        }
        Ok(marca)
    }

    /// El estado de todo el cuadro: a dónde se dibuja, con qué tablas, y los llenados.
    fn preparar(&self, e: &mut Envio, c: &Cuadro, fondo: Option<u64>) {
        estado::poner(&mut e.t, self.generacion);
        let s = &c.destino;
        let (paso, bytes) = en_bloques(s.ancho, s.alto);
        e.d(0xff4, &[s.ancho << 16, s.alto << 16]);
        // Una capa; el paso entre capas va en palabras.
        match fondo {
            None => {
                let (alto, bajo) = ((s.direccion >> 32) as u32, s.direccion as u32);
                e.d(0x800, &[alto, bajo, s.paso, s.alto, formato(s.formato), 1 << 12, 1, 0, 0]);
                e.d(0x1538, &[0]);
            }
            Some(va) => {
                let capa = (bytes >> 2) as u32;
                e.d(0x800, &[(COLOR >> 32) as u32, COLOR as u32, paso / 4, s.alto, formato(s.formato), ALTO_BLOQUE << 4, 1, capa, 0]);
                const Z_FLOTANTE: u32 = 0x0a;
                e.d(0xfe0, &[(va >> 32) as u32, va as u32, Z_FLOTANTE, ALTO_BLOQUE << 4, capa]);
                e.d(0x1538, &[1]);
                e.d(0x1228, &[paso / 4, s.alto, 1]);
                e.d(0x179c, &[0]);
                e.d(0x1208, &[0]);
            }
        }
        for n in 1..8 {
            e.d(0x800 + n * 64, &[0, 0, 64, 0, 0, 0, 1, 0, 0]);
        }
        e.d(0x121c, &[1]);
        // Las tablas de texturas y muestreadores, con su última entrada.
        let (t, m) = (TABLAS + TEXTURAS as u64, TABLAS + MUESTREADORES as u64);
        e.d(0x155c, &[(m >> 32) as u32, m as u32, texturas::MUESTREADORES as u32 - 1]);
        e.d(0x1574, &[(t >> 32) as u32, t as u32, LUGARES as u32 - 1]);
        // Lo que quedó en las cachés de lo que se leyó antes ya no vale.
        e.d(0x1424, &[0]);
        e.d(0x1428, &[0]);
        e.d(0x1288, &[0]);
        e.d(0xda4, &[1 | 1 << 4 | 1 << 12]);
        // El búfer de constantes 0, para vértices y para píxeles.
        let k = TABLAS + CONSTANTES as u64;
        e.d(0x2380, &[LARGO_CONSTANTES, (k >> 32) as u32, k as u32]);
        e.d(0x2410, &[1]);
        e.d(0x2410 + 4 * 32, &[1]);
        for etapa in [0, 2, 3, 4] {
            e.d(0x2000 + etapa * 64, &[etapa << 4]);
        }
        self.poner_sombreador(e, 1, Cual::Vertices);
        // Los llenados respetan qué colores se escriben, no el recorte.
        e.d(0x1a00, &[0x1111]);
        e.d(0x12e8, &[1]);
        e.d(0x10f8, &[0]);
        let mut llenar = 0;
        if let Some(color) = c.limpiar {
            e.d(0xd80, &color.map(f32::to_bits));
            llenar |= 0xf << 2;
        }
        if let (Some(z), Some(_)) = (c.limpiar_z, fondo) {
            e.d(0xd90, &[z.to_bits()]);
            llenar |= 1;
        }
        if llenar != 0 {
            e.d(0x19d0, &[llenar]);
        }
    }

    fn poner_sombreador(&self, e: &mut Envio, etapa: u32, cual: Cual) {
        let n = cual as usize;
        let va = TABLAS + (n * LARGO_SOMBREADOR) as u64;
        let base = 0x2000 + etapa * 64;
        // Los búferes de constantes de cada etapa: 0 los vértices, 4 los píxeles.
        let grupo = if etapa == 1 { 0 } else { 4 };
        e.d(base, &[1 | etapa << 4]);
        e.d(base + 0xc, &[sombreadores::REGISTROS, grupo]);
        e.d(base + 0x14, &[(va >> 32) as u32, va as u32]);
        if self.generacion >= Generacion::Ampere {
            e.d(base + 0x1c, &[self.largos[n].div_ceil(256)]);
        }
    }
}

fn mezcla(m: Mezcla) -> Option<[u32; 7]> {
    const SUMAR: u32 = 0x8006;
    const UNO: u32 = 0x4001;
    const ALFA: u32 = 0x4302;
    const SIN_ALFA: u32 = 0x4303;
    Some(match m {
        Mezcla::Ninguna => return None,
        Mezcla::Premultiplicada => [1, SUMAR, UNO, SIN_ALFA, SUMAR, UNO, SIN_ALFA],
        Mezcla::Recta => [1, SUMAR, ALFA, SIN_ALFA, SUMAR, UNO, SIN_ALFA],
        Mezcla::Suma => [1, SUMAR, UNO, UNO, SUMAR, UNO, UNO],
    })
}

/// Un dibujo. `sombrear` pone el de píxeles que toque.
fn trazar(e: &mut Envio, c: &Cuadro, d: &Llamada, lugar: u32, sombrear: &mut dyn FnMut(&mut Envio, Cual)) {
    let Some((x0, y0, x1, y1)) = recorte(c, d.recorte) else { return };
    let toda = Ventana { x: 0.0, y: 0.0, ancho: c.destino.ancho as f32, alto: c.destino.alto as f32, z_cerca: 0.0, z_lejos: 1.0 };
    let v = d.ventana.unwrap_or(toda);
    let (vx0, vx1) = tramo(v.x, v.x + v.ancho, c.destino.ancho);
    let (vy0, vy1) = tramo(v.y, v.y + v.alto, c.destino.alto);
    if vx0 == vx1 || vy0 == vy1 {
        return;
    }
    sombrear(
        e,
        match d.sombreado {
            Sombreado::Textura(_) => Cual::Textura,
            Sombreado::TexturaAlfa(_) => Cual::TexturaAlfa,
            _ => Cual::Color,
        },
    );
    // Ventana: escala, lugar y hasta dónde se pinta.
    let (sx, sy) = (v.ancho / 2.0, v.alto / 2.0);
    let escala = [sx, sy, v.z_lejos - v.z_cerca, v.x + sx, v.y + sy, v.z_cerca].map(f32::to_bits);
    e.d(0xa00, &escala);
    e.d(0xa18, &[0x6420]);
    let (cerca, lejos) = (v.z_cerca.min(v.z_lejos), v.z_cerca.max(v.z_lejos));
    e.d(0xc00, &[vx0 | (vx1 - vx0) << 16, vy0 | (vy1 - vy0) << 16, cerca.to_bits(), lejos.to_bits()]);
    e.d(0xe00, &[1, x0 | x1 << 16, y0 | y1 << 16]);
    // Color.
    match mezcla(d.mezcla) {
        Some(m) => {
            e.d(0x1e00, &m);
            e.d(0x1360, &[1]);
        }
        None => e.d(0x1360, &[0]),
    }
    e.d(0x1a00, &[if d.escribir_color { 0x1111 } else { 0 }]);
    // Profundidad: escribir sin prueba también exige la prueba, que pasa siempre.
    e.d(0x12cc, &[u32::from(d.prueba.is_some() || d.escribir_z)]);
    e.d(0x12e8, &[u32::from(d.escribir_z)]);
    e.d(0x130c, &[0x200 + d.prueba.unwrap_or(Comparacion::Siempre) as u32]);
    // Frontal: la que gira como el reloj.
    let cara = if d.descarte == Descarte::Frontales { 0x404 } else { 0x405 };
    e.d(0x1918, &[u32::from(d.descarte != Descarte::Ninguno), 0x900, cara]);
    // Constantes: el búfer sigue elegido desde la preparación.
    let mut k = [0; 2 + sombreadores::PALABRAS_CONSTANTES];
    k[0] = uno_y_repetido(DIBUJO, 0x238c, 1 + sombreadores::PALABRAS_CONSTANTES as u32);
    let valores = d.matriz.iter().chain(&d.color).map(|x| x.to_bits()).chain([lugar]);
    for (a, b) in k[2..].iter_mut().zip(valores) {
        *a = b;
    }
    e.t.palabras.extend_from_slice(&k);
    // Vértices e índices.
    let partes = |x: u64| [(x >> 32) as u32, x as u32];
    let [alto, bajo] = partes(d.vertices.direccion);
    e.d(0x1c00, &[LARGO_VERTICE | 1 << 12, alto, bajo]);
    e.d(0x600, &partes(d.vertices.largo));
    let usados = u64::from(d.cuenta) * d.ancho_indice.bytes();
    e.d(0x17c8, &partes(d.indices.direccion));
    e.d(0x238, &partes(usados));
    e.d(0x17d8, &[if d.ancho_indice.bytes() == 2 { 1 } else { 2 }]);
    // Triángulos, una vez, desde el primer índice; la cuenta lo pone a andar.
    e.d(0x260, &[4, 1, 0, d.cuenta]);
}

impl Drop for Lienzo {
    fn drop(&mut self) {
        while !self.fondos.is_empty() {
            if self.quitar_fondo(0).is_err() {
                break;
            }
        }
        let mut e = self.espacio.borrow_mut();
        if let Some(b) = &self.color {
            let _ = e.desmapear(COLOR, b.largo());
        }
        let _ = e.desmapear(TABLAS, self.tablas.largo());
    }
}
