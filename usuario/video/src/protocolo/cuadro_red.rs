//! Un `dibujo::Cuadro` como palabras, para `DIBUJAR`: campo a campo, en el
//! orden de las estructuras; los opcionales con un 0 o un 1 delante y las listas
//! con su largo. Las direcciones son del espacio de la conexión; quien lee no
//! se fía de nada: `dibujo` comprueba cada memoria que el cuadro toca.

use alloc::format;
use alloc::vec::Vec;

use crate::dibujo::{
    AnchoIndice, Borde, Comparacion, Cuadro, Descarte, Filtro, Llamada, Mezcla, Profundidad, Programa, Propios,
    Rectangulo, Recurso, Sombreado, Textura, ValorRecurso, Ventana, Zona,
};
use crate::interfaz::{Falla, FormatoPixel, R, Superficie};

use super::formato;

/// Dibujos y recursos que caben en un mensaje.
const MAX_LISTA: usize = 1024;

struct Escritor(Vec<u32>);

impl Escritor {
    fn u(&mut self, v: u32) {
        self.0.push(v);
    }
    fn u64(&mut self, v: u64) {
        self.u(v as u32);
        self.u((v >> 32) as u32);
    }
    fn f(&mut self, v: f32) {
        self.u(v.to_bits());
    }
    fn opcional<T>(&mut self, v: &Option<T>, escribir: impl FnOnce(&mut Escritor, &T)) {
        self.u(u32::from(v.is_some()));
        if let Some(v) = v {
            escribir(self, v);
        }
    }
    fn superficie(&mut self, s: &Superficie) {
        self.u64(s.direccion);
        self.u(s.ancho);
        self.u(s.alto);
        self.u(s.paso);
        self.u(match s.formato {
            FormatoPixel::Xrgb8888 => formato::XRGB8888,
            FormatoPixel::Argb8888 => formato::ARGB8888,
            FormatoPixel::Xrgb2101010 => formato::XRGB2101010,
        });
    }
    fn zona(&mut self, z: &Zona) {
        self.u64(z.direccion);
        self.u64(z.largo);
    }
    fn filtro(&mut self, f: Filtro) {
        self.u(match f {
            Filtro::Vecino => 0,
            Filtro::Bilineal => 1,
        });
    }
    fn borde(&mut self, b: Borde) {
        self.u(match b {
            Borde::Repetir => 0,
            Borde::Espejo => 1,
            Borde::Estirar => 2,
        });
    }
    fn textura(&mut self, t: &Textura) {
        self.superficie(&t.superficie);
        self.filtro(t.filtro);
        self.borde(t.borde);
    }
    fn programa(&mut self, p: &Programa) {
        self.u64(p.direccion);
        self.u(p.largo);
        self.u(u32::from(p.escalares));
        self.u(u32::from(p.vectoriales));
        self.u(u32::from(p.parametros));
        self.u(p.entradas);
        self.u(u32::from(p.descarta));
    }
    fn llamada(&mut self, l: &Llamada) {
        self.zona(&l.vertices);
        self.zona(&l.indices);
        self.u(match l.ancho_indice {
            AnchoIndice::Bits16 => 16,
            AnchoIndice::Bits32 => 32,
        });
        self.u(l.cuenta);
        match &l.sombreado {
            Sombreado::Color => self.u(0),
            Sombreado::Textura(t) => {
                self.u(1);
                self.textura(t);
            }
            Sombreado::TexturaAlfa(t) => {
                self.u(2);
                self.textura(t);
            }
            Sombreado::Propios(p) => {
                self.u(3);
                self.programa(&p.vertices);
                self.programa(&p.pixeles);
                self.u(p.paso_vertices);
                self.opcional(&p.textura, Escritor::textura);
                self.u(p.recursos.len() as u32);
                for r in &p.recursos {
                    self.u(r.desplazamiento);
                    match &r.valor {
                        ValorRecurso::Bufer { zona, paso } => {
                            self.u(0);
                            self.zona(zona);
                            self.u(*paso);
                        }
                        ValorRecurso::Textura(s) => {
                            self.u(1);
                            self.superficie(s);
                        }
                        ValorRecurso::Muestreador { filtro, borde } => {
                            self.u(2);
                            self.filtro(*filtro);
                            self.borde(*borde);
                        }
                        ValorRecurso::Direccion(z) => {
                            self.u(3);
                            self.zona(z);
                        }
                        ValorRecurso::Constantes(c) => {
                            self.u(4);
                            self.u(c.len() as u32);
                            c.iter().for_each(|&v| self.u(v));
                        }
                    }
                }
            }
        }
        l.matriz.iter().for_each(|&v| self.f(v));
        l.color.iter().for_each(|&v| self.f(v));
        self.u(match l.mezcla {
            Mezcla::Ninguna => 0,
            Mezcla::Premultiplicada => 1,
            Mezcla::Recta => 2,
            Mezcla::Suma => 3,
        });
        self.opcional(&l.prueba, |e, c| {
            e.u(match c {
                Comparacion::Nunca => 0,
                Comparacion::Menor => 1,
                Comparacion::Igual => 2,
                Comparacion::MenorIgual => 3,
                Comparacion::Mayor => 4,
                Comparacion::Distinto => 5,
                Comparacion::MayorIgual => 6,
                Comparacion::Siempre => 7,
            })
        });
        self.u(u32::from(l.escribir_z));
        self.u(u32::from(l.escribir_color));
        self.u(match l.descarte {
            Descarte::Ninguno => 0,
            Descarte::Frontales => 1,
            Descarte::Traseras => 2,
        });
        self.opcional(&l.ventana, |e, v| {
            [v.x, v.y, v.ancho, v.alto, v.z_cerca, v.z_lejos].iter().for_each(|&x| e.f(x));
        });
        self.opcional(&l.recorte, |e, r| {
            [r.x, r.y, r.ancho, r.alto].iter().for_each(|&x| e.u(x));
        });
    }
}

struct Lector<'a> {
    palabras: &'a [u32],
    en: usize,
}

impl Lector<'_> {
    fn u(&mut self) -> R<u32> {
        let v = self.palabras.get(self.en).copied().ok_or_else(|| Falla::nueva(format!("cuadro cortado en la palabra {}", self.en)))?;
        self.en += 1;
        Ok(v)
    }
    fn u64(&mut self) -> R<u64> {
        Ok(u64::from(self.u()?) | u64::from(self.u()?) << 32)
    }
    fn f(&mut self) -> R<f32> {
        Ok(f32::from_bits(self.u()?))
    }
    fn si(&mut self) -> R<bool> {
        match self.u()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(self.mal("un sí o no", v)),
        }
    }
    fn mal(&self, que: &str, valor: u32) -> Falla {
        Falla::nueva(format!("cuadro: {} en la palabra {} vale {}", que, self.en - 1, valor))
    }
    fn corto<T: TryFrom<u32>>(&mut self, que: &str) -> R<T> {
        let v = self.u()?;
        T::try_from(v).map_err(|_| self.mal(que, v))
    }
    fn lista(&mut self, que: &str) -> R<usize> {
        let n = self.u()?;
        if n as usize > MAX_LISTA {
            return Err(self.mal(que, n));
        }
        Ok(n as usize)
    }
    fn opcional<T>(&mut self, leer: impl FnOnce(&mut Self) -> R<T>) -> R<Option<T>> {
        Ok(if self.si()? { Some(leer(self)?) } else { None })
    }
    fn superficie(&mut self) -> R<Superficie> {
        let direccion = self.u64()?;
        let ancho = self.u()?;
        let alto = self.u()?;
        let paso = self.u()?;
        let formato = match self.u()? {
            formato::XRGB8888 => FormatoPixel::Xrgb8888,
            formato::ARGB8888 => FormatoPixel::Argb8888,
            formato::XRGB2101010 => FormatoPixel::Xrgb2101010,
            v => return Err(self.mal("el formato", v)),
        };
        Ok(Superficie { direccion, ancho, alto, paso, formato })
    }
    fn zona(&mut self) -> R<Zona> {
        Ok(Zona { direccion: self.u64()?, largo: self.u64()? })
    }
    fn filtro(&mut self) -> R<Filtro> {
        match self.u()? {
            0 => Ok(Filtro::Vecino),
            1 => Ok(Filtro::Bilineal),
            v => Err(self.mal("el filtro", v)),
        }
    }
    fn borde(&mut self) -> R<Borde> {
        match self.u()? {
            0 => Ok(Borde::Repetir),
            1 => Ok(Borde::Espejo),
            2 => Ok(Borde::Estirar),
            v => Err(self.mal("el borde", v)),
        }
    }
    fn textura(&mut self) -> R<Textura> {
        Ok(Textura { superficie: self.superficie()?, filtro: self.filtro()?, borde: self.borde()? })
    }
    fn programa(&mut self) -> R<Programa> {
        Ok(Programa {
            direccion: self.u64()?,
            largo: self.u()?,
            escalares: self.corto("los registros escalares")?,
            vectoriales: self.corto("los registros vectoriales")?,
            parametros: self.corto("los parámetros")?,
            entradas: self.u()?,
            descarta: self.si()?,
        })
    }
    fn valor(&mut self) -> R<ValorRecurso> {
        Ok(match self.u()? {
            0 => ValorRecurso::Bufer { zona: self.zona()?, paso: self.u()? },
            1 => ValorRecurso::Textura(self.superficie()?),
            2 => ValorRecurso::Muestreador { filtro: self.filtro()?, borde: self.borde()? },
            3 => ValorRecurso::Direccion(self.zona()?),
            4 => {
                let n = self.lista("el número de constantes")?;
                ValorRecurso::Constantes((0..n).map(|_| self.u()).collect::<R<Vec<u32>>>()?)
            }
            v => return Err(self.mal("el tipo de recurso", v)),
        })
    }
    fn llamada(&mut self) -> R<Llamada> {
        let vertices = self.zona()?;
        let indices = self.zona()?;
        let ancho_indice = match self.u()? {
            16 => AnchoIndice::Bits16,
            32 => AnchoIndice::Bits32,
            v => return Err(self.mal("el ancho de índice", v)),
        };
        let cuenta = self.u()?;
        let sombreado = match self.u()? {
            0 => Sombreado::Color,
            1 => Sombreado::Textura(self.textura()?),
            2 => Sombreado::TexturaAlfa(self.textura()?),
            3 => {
                let vertices = self.programa()?;
                let pixeles = self.programa()?;
                let paso_vertices = self.u()?;
                let textura = self.opcional(Lector::textura)?;
                let n = self.lista("el número de recursos")?;
                let mut recursos = Vec::with_capacity(n);
                for _ in 0..n {
                    recursos.push(Recurso { desplazamiento: self.u()?, valor: self.valor()? });
                }
                Sombreado::Propios(Propios { vertices, pixeles, paso_vertices, textura, recursos })
            }
            v => return Err(self.mal("el sombreado", v)),
        };
        let mut matriz = [0.0; 16];
        for m in &mut matriz {
            *m = self.f()?;
        }
        let mut color = [0.0; 4];
        for c in &mut color {
            *c = self.f()?;
        }
        let mezcla = match self.u()? {
            0 => Mezcla::Ninguna,
            1 => Mezcla::Premultiplicada,
            2 => Mezcla::Recta,
            3 => Mezcla::Suma,
            v => return Err(self.mal("la mezcla", v)),
        };
        let prueba = self.opcional(|l| {
            Ok(match l.u()? {
                0 => Comparacion::Nunca,
                1 => Comparacion::Menor,
                2 => Comparacion::Igual,
                3 => Comparacion::MenorIgual,
                4 => Comparacion::Mayor,
                5 => Comparacion::Distinto,
                6 => Comparacion::MayorIgual,
                7 => Comparacion::Siempre,
                v => return Err(l.mal("la comparación", v)),
            })
        })?;
        let escribir_z = self.si()?;
        let escribir_color = self.si()?;
        let descarte = match self.u()? {
            0 => Descarte::Ninguno,
            1 => Descarte::Frontales,
            2 => Descarte::Traseras,
            v => return Err(self.mal("el descarte", v)),
        };
        let ventana = self.opcional(|l| {
            Ok(Ventana { x: l.f()?, y: l.f()?, ancho: l.f()?, alto: l.f()?, z_cerca: l.f()?, z_lejos: l.f()? })
        })?;
        let recorte = self.opcional(|l| Ok(Rectangulo { x: l.u()?, y: l.u()?, ancho: l.u()?, alto: l.u()? }))?;
        Ok(Llamada {
            vertices,
            indices,
            ancho_indice,
            cuenta,
            sombreado,
            matriz,
            color,
            mezcla,
            prueba,
            escribir_z,
            escribir_color,
            descarte,
            ventana,
            recorte,
        })
    }
}

/// El cuadro como palabras.
pub fn codificar(c: &Cuadro) -> Vec<u32> {
    let mut e = Escritor(Vec::new());
    e.superficie(&c.destino);
    e.opcional(&c.profundidad, |e, p| e.u64(p.direccion));
    e.opcional(&c.limpiar, |e, l| l.iter().for_each(|&v| e.f(v)));
    e.opcional(&c.limpiar_z, |e, &z| e.f(z));
    e.u(c.dibujos.len() as u32);
    c.dibujos.iter().for_each(|l| e.llamada(l));
    e.0
}

/// El cuadro que hay en `palabras`, o qué está mal en ellas.
pub fn decodificar(palabras: &[u32]) -> R<Cuadro> {
    let mut l = Lector { palabras, en: 0 };
    let destino = l.superficie()?;
    let profundidad = l.opcional(|l| Ok(Profundidad { direccion: l.u64()? }))?;
    let limpiar = l.opcional(|l| Ok([l.f()?, l.f()?, l.f()?, l.f()?]))?;
    let limpiar_z = l.opcional(|l| l.f())?;
    let n = l.lista("el número de dibujos")?;
    let mut dibujos = Vec::new();
    for _ in 0..n {
        dibujos.push(l.llamada()?);
    }
    if l.en != palabras.len() {
        return Err(Falla::nueva(format!("cuadro: sobran {} palabras", palabras.len() - l.en)));
    }
    Ok(Cuadro { destino, profundidad, limpiar, limpiar_z, dibujos })
}
