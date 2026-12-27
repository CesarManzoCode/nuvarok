//! Video comprimido para un programa: por la gráfica si alguna sabe la norma, y
//! si no por un códec escrito en el programa.
//!
//! Los dos cumplen `Decodificador` o `Codificador`, y quien los usa no los
//! distingue. Aquí no hay ningún códec por programa: quien tenga uno lo da como
//! `PorPrograma`, y sin ninguno que sirva `abrir_*` lo dice.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::{Error, Memoria};

use crate::cliente::{Cliente, ErrorVideo, Res, Superficie};
use crate::interfaz::{Formato, Norma, Tasa};
use crate::protocolo::varias::{CuerpoCodec, CuerpoCodificar, norma, tasa};
use crate::protocolo::{Rectangulo, formato};

/// Lo que se quiere abrir.
#[derive(Clone, Copy, Debug)]
pub struct Pedido {
    pub norma: Norma,
    pub ancho: u32,
    pub alto: u32,
    pub formato: Formato,
    /// Cuadros de referencia, como mucho 16.
    pub referencias: u8,
    /// Solo al codificar.
    pub tasa: Option<Tasa>,
}

/// Lee un flujo cuadro por cuadro.
pub trait Decodificador {
    /// `datos` son los de un cuadro con las cabeceras que lo preceden;
    /// `referencias`, las superficies que otro cuadro todavía puede necesitar.
    /// Al volver, `destino` ya tiene la imagen.
    fn decodificar(&mut self, datos: &[u8], destino: &Superficie, referencias: &[&Superficie]) -> Res<()>;
}

/// Escribe un flujo cuadro por cuadro.
pub trait Codificador {
    /// Los bytes del cuadro y si se puede empezar a leer desde él.
    fn codificar(&mut self, origen: &Superficie, clave: bool) -> Res<(Vec<u8>, bool)>;
}

/// Un códec que corre en el procesador.
pub trait PorPrograma {
    fn decodificador(&self, pedido: &Pedido) -> Option<Box<dyn Decodificador>>;
    fn codificador(&self, pedido: &Pedido) -> Option<Box<dyn Codificador>>;
}

fn nadie(pedido: &Pedido, que: &str) -> ErrorVideo {
    ErrorVideo {
        error: Error::NoSoportado,
        texto: format!(
            "{} {:?} de {}×{}: ninguna gráfica sabe y no hay un códec por programa",
            que, pedido.norma, pedido.ancho, pedido.alto
        ),
    }
}

/// La gráfica que sabe hacerlo. Prefiere aquella con la que trabaja `cliente`,
/// que es la primera de la lista si no se eligió otra.
fn grafica_para(cliente: &Cliente, p: &Pedido, codifica: bool) -> Res<Option<u32>> {
    let lista = cliente.codecs()?;
    Ok(lista
        .iter()
        .find(|c| {
            c.norma == norma::numero(p.norma)
                && (c.codifica != 0) == codifica
                && c.ancho_maximo >= p.ancho
                && c.alto_maximo >= p.alto
                && c.bits >= u32::from(p.formato.bits())
        })
        .map(|c| c.grafica))
}

/// Un códec de la gráfica, con su propia conexión: su espacio y su cinta no se
/// mezclan con los del programa.
pub struct PorGrafica {
    cliente: Cliente,
    codec: u32,
    cinta: Memoria,
    largo: u64,
}

impl PorGrafica {
    /// Las superficies de los cuadros se crean con `cliente`.
    fn abrir(cliente: Cliente, grafica: u32, p: &Pedido, codifica: bool) -> Res<PorGrafica> {
        cliente.trabajar_en(grafica)?;
        // Un cuadro comprimido no mide más que sin comprimir.
        let largo = (u64::from(p.ancho) * u64::from(p.alto) * 4).max(1 << 20).next_multiple_of(4096);
        let cinta = Memoria::crear(largo)?;
        let (clase, a, b) = match p.tasa {
            None => (tasa::NINGUNA, 0, 0),
            Some(Tasa::Fija { cuantizador }) => (tasa::FIJA, u32::from(cuantizador), 0),
            Some(Tasa::Constante { bits_por_segundo }) => (tasa::CONSTANTE, bits_por_segundo, 0),
            Some(Tasa::Variable { bits_por_segundo, maximo }) => (tasa::VARIABLE, bits_por_segundo, maximo),
        };
        let cuerpo = CuerpoCodec {
            norma: norma::numero(p.norma),
            codifica: u32::from(codifica),
            ancho: p.ancho,
            alto: p.alto,
            formato: formato::numero(p.formato),
            referencias: u32::from(p.referencias),
            tasa: clase,
            tasa_a: a,
            tasa_b: b,
            _relleno: 0,
        };
        let codec = cliente.abrir_codec(&cuerpo, &cinta)?;
        Ok(PorGrafica { cliente, codec, cinta, largo })
    }

    /// La conexión del códec: las superficies de sus cuadros se crean con ella.
    pub fn cliente(&self) -> &Cliente {
        &self.cliente
    }
}

impl Decodificador for PorGrafica {
    fn decodificar(&mut self, datos: &[u8], destino: &Superficie, referencias: &[&Superficie]) -> Res<()> {
        if datos.len() as u64 > self.largo {
            return Err(ErrorVideo {
                error: Error::ArgumentoInvalido,
                texto: format!("un cuadro de {} bytes no cabe en la cinta de {}", datos.len(), self.largo),
            });
        }
        self.cinta.escribir(0, datos)?;
        let referencias: Vec<u32> = referencias.iter().map(|s| s.id()).collect();
        let trabajo = self.cliente.decodificar(self.codec, 0, datos.len() as u64, destino.id(), &referencias)?;
        self.cliente.esperar_trabajo(trabajo)
    }
}

impl Codificador for PorGrafica {
    fn codificar(&mut self, origen: &Superficie, clave: bool) -> Res<(Vec<u8>, bool)> {
        let zona = Rectangulo { x: 0, y: 0, ancho: origen.datos.ancho, alto: origen.datos.alto };
        let cuerpo = CuerpoCodificar { origen: origen.id(), clave: u32::from(clave), zona };
        let trabajo = self.cliente.codificar(self.codec, &cuerpo)?;
        self.cliente.esperar_trabajo(trabajo)?;
        let (bytes, es_clave) = self.cliente.tomar_codificado(self.codec, trabajo, 0)?;
        if bytes > self.largo {
            return Err(ErrorVideo { error: Error::FormatoInvalido, texto: String::from("el cuadro mide más que la cinta") });
        }
        let mut datos = alloc::vec![0u8; bytes as usize];
        self.cinta.leer(0, &mut datos)?;
        Ok((datos, es_clave))
    }
}

/// Con qué quedó abierto.
pub enum Abierto<T: ?Sized> {
    /// Sus superficies se crean con `PorGrafica::cliente`.
    Grafica(PorGrafica),
    Programa(Box<T>),
}

fn por_grafica(cliente: &Cliente, p: &Pedido, codifica: bool) -> Res<Option<PorGrafica>> {
    match grafica_para(cliente, p, codifica)? {
        Some(g) => PorGrafica::abrir(cliente.conectar()?, g, p, codifica).map(Some),
        None => Ok(None),
    }
}

/// Un decodificador: el de la gráfica, y si no hay o no se pudo abrir, el
/// primero de `programas` que sepa.
pub fn abrir_decodificador(cliente: &Cliente, p: &Pedido, programas: &[&dyn PorPrograma]) -> Res<Abierto<dyn Decodificador>> {
    let falla = match por_grafica(cliente, p, false) {
        Ok(Some(g)) => return Ok(Abierto::Grafica(g)),
        Ok(None) => nadie(p, "decodificar"),
        Err(e) => e,
    };
    programas.iter().find_map(|x| x.decodificador(p)).map(Abierto::Programa).ok_or(falla)
}

/// Un codificador, con el mismo orden.
pub fn abrir_codificador(cliente: &Cliente, p: &Pedido, programas: &[&dyn PorPrograma]) -> Res<Abierto<dyn Codificador>> {
    let falla = match por_grafica(cliente, p, true) {
        Ok(Some(g)) => return Ok(Abierto::Grafica(g)),
        Ok(None) => nadie(p, "codificar"),
        Err(e) => e,
    };
    programas.iter().find_map(|x| x.codificador(p)).map(Abierto::Programa).ok_or(falla)
}
