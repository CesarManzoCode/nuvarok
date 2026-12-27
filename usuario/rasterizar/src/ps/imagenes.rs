//! `image`, `imagemask` y `colorimage` (capítulo 4.10): las muestras salen de un
//! procedimiento, de una cadena o de un archivo, seguidas o una por componente.

use alloc::vec::Vec;

use super::graficos::Espacio;
use super::objetos::{Clave, Obj};
use super::{Fallo, Hecho, Interprete};
use crate::camino::Matriz;
use crate::imagen::{Imagen, pixeles, reservar};
use crate::lienzo::Mezcla;

struct Pedido {
    ancho: u32,
    alto: u32,
    bits: u32,
    matriz: Matriz,
    fuentes: Vec<Obj>,
    espacio: Espacio,
    componentes: usize,
    descodificar: Vec<f64>,
    /// `imagemask`: el valor de la muestra que pinta.
    mascara: bool,
}

fn rango() -> Fallo {
    Fallo::Error("rangecheck")
}

impl Interprete<'_> {
    fn matriz_de_imagen(o: &Obj) -> Result<Matriz, Fallo> {
        match Self::numeros_de(o)?[..] {
            [a, b, c, d, e, f] => Ok(Matriz::nueva(a, b, c, d, e, f)),
            _ => Err(rango()),
        }
    }

    fn pedido_de_dicc(&mut self, mascara: bool) -> Result<Pedido, Fallo> {
        let d = self.un_dicc()?;
        let de = |k: &str| d.borrow().mapa.get(&Clave::Nombre(k.into())).cloned();
        let numero = |k: &str| de(k).and_then(|o| o.numero()).ok_or(Fallo::Error("undefined"));
        let (ancho, alto) = (numero("Width")? as u32, numero("Height")? as u32);
        let bits = if mascara { 1 } else { numero("BitsPerComponent")? as u32 };
        let matriz = Self::matriz_de_imagen(&de("ImageMatrix").ok_or(Fallo::Error("undefined"))?)?;
        let fuentes = match (de("MultipleDataSources"), de("DataSource")) {
            (Some(Obj::Logico(true)), Some(Obj::Lista(a, _))) => a.copia(),
            (_, Some(o)) => alloc::vec![o],
            _ => return Err(Fallo::Error("undefined")),
        };
        let espacio = if mascara { Espacio::Gris } else { self.g.espacio.clone() };
        let componentes = espacio.componentes();
        let descodificar = match de("Decode") {
            Some(o) => Self::numeros_de(&o)?,
            None => Vec::new(),
        };
        // Las imágenes con máscara propia (`ImageType` 3 y 4) no se leen.
        if de("ImageType").and_then(|o| o.numero()).is_some_and(|t| t != 1.0) {
            self.avisar("una imagen de PostScript con máscara propia, que no se dibuja");
            return Err(Fallo::Error("typecheck"));
        }
        Ok(Pedido { ancho, alto, bits, matriz, fuentes, espacio, componentes, descodificar, mascara })
    }

    fn pedido(&mut self, mascara: bool) -> Result<Pedido, Fallo> {
        if matches!(self.pila.last(), Some(Obj::Dicc(_))) {
            return self.pedido_de_dicc(mascara);
        }
        let fuente = self.sacar()?;
        let matriz = Self::matriz_de_imagen(&self.sacar()?)?;
        let (bits, polaridad) = if mascara { (1, self.logico()?) } else { (self.natural()? as u32, false) };
        let alto = self.natural()? as u32;
        let ancho = self.natural()? as u32;
        let descodificar = match (mascara, polaridad) {
            (false, _) => Vec::new(),
            (true, true) => alloc::vec![1.0, 0.0],
            (true, false) => alloc::vec![0.0, 1.0],
        };
        let fuentes = alloc::vec![fuente];
        Ok(Pedido { ancho, alto, bits, matriz, fuentes, espacio: Espacio::Gris, componentes: 1, descodificar, mascara })
    }

    fn pedido_de_color(&mut self) -> Result<Pedido, Fallo> {
        let componentes = self.natural()?;
        let varias = self.logico()?;
        let espacio = match componentes {
            1 => Espacio::Gris,
            3 => Espacio::Rgb,
            4 => Espacio::Cmyk,
            _ => return Err(rango()),
        };
        let mut fuentes = Vec::new();
        for _ in 0..if varias { componentes } else { 1 } {
            fuentes.push(self.sacar()?);
        }
        fuentes.reverse();
        let matriz = Self::matriz_de_imagen(&self.sacar()?)?;
        let bits = self.natural()? as u32;
        let alto = self.natural()? as u32;
        let ancho = self.natural()? as u32;
        Ok(Pedido { ancho, alto, bits, matriz, fuentes, espacio, componentes, descodificar: Vec::new(), mascara: false })
    }

    /// El siguiente trozo de una fuente de datos; vacío si se acabó.
    fn trozo(&mut self, fuente: &Obj, quieren: usize) -> Result<Vec<u8>, Fallo> {
        match fuente {
            Obj::Archivo(f, _) => f.leer(quieren).map_err(Fallo::Grave),
            // Una cadena se repite entera.
            Obj::Cadena(c, false) => Ok(c.copia()),
            proc => {
                let base = self.pila.len();
                self.llamar(proc.clone())?;
                if self.pila.len() <= base {
                    return Err(Fallo::Error("stackunderflow"));
                }
                match self.sacar()? {
                    Obj::Cadena(c, _) => Ok(c.copia()),
                    Obj::Archivo(f, _) => f.leer(quieren).map_err(Fallo::Grave),
                    _ => Err(Fallo::Error("typecheck")),
                }
            }
        }
    }

    fn muestras(&mut self, fuentes: &[Obj], largo: usize) -> Result<Vec<Vec<u8>>, Fallo> {
        let mut planos: Vec<Vec<u8>> = Vec::new();
        for _ in fuentes {
            let mut v = Vec::new();
            v.try_reserve_exact(largo).map_err(|_| Fallo::Error("VMerror"))?;
            planos.push(v);
        }
        let mut quedan = true;
        while quedan && planos.iter().any(|p| p.len() < largo) {
            for (fuente, plano) in fuentes.iter().zip(&mut planos) {
                let falta = largo - plano.len();
                if falta == 0 {
                    continue;
                }
                let t = self.trozo(fuente, falta)?;
                if t.is_empty() {
                    quedan = false;
                    break;
                }
                plano.extend_from_slice(&t[..t.len().min(falta)]);
            }
        }
        // Si se corta, lo que falta queda a cero.
        for p in &mut planos {
            p.resize(largo, 0);
        }
        Ok(planos)
    }

    fn pintar_imagen(&mut self, p: Pedido) -> Hecho {
        if !matches!(p.bits, 1 | 2 | 4 | 8 | 12 | 16) {
            return Err(rango());
        }
        let n = pixeles(p.ancho, p.alto).map_err(|_| rango())?;
        let k = p.componentes.clamp(1, 8);
        let bits = p.bits as usize;
        let separadas = p.fuentes.len() > 1;
        if separadas && p.fuentes.len() != k {
            return Err(rango());
        }
        let por_fila = (p.ancho as usize * if separadas { 1 } else { k } * bits).div_ceil(8);
        let largo = por_fila.checked_mul(p.alto as usize).filter(|&l| l <= 1 << 29).ok_or_else(rango)?;
        self.gastar(largo / 4)?;
        let planos = self.muestras(&p.fuentes, largo)?;
        let muestra = |x: usize, y: usize, c: usize| -> u32 {
            let (plano, en) = if separadas { (c, x) } else { (0, x * k + c) };
            let desde = y * por_fila * 8 + en * bits;
            (desde..desde + bits)
                .fold(0, |v, i| v << 1 | planos[plano].get(i / 8).map_or(0, |b| u32::from(b >> (7 - i % 8)) & 1))
        };
        let maximo = (1u32 << p.bits) - 1;
        let descodificar = if p.descodificar.len() >= 2 * k {
            p.descodificar.clone()
        } else if matches!(p.espacio, Espacio::Indexado { .. }) {
            alloc::vec![0.0, f64::from(maximo)]
        } else {
            [0.0, 1.0].repeat(k)
        };
        let valor = |c: usize, v: u32| {
            descodificar[2 * c] + f64::from(v) / f64::from(maximo) * (descodificar[2 * c + 1] - descodificar[2 * c])
        };
        let gris = !p.mascara && matches!(p.espacio, Espacio::Gris);
        let mut img = Imagen::nueva(p.ancho, p.alto, if gris { 1 } else { 3 }).map_err(Fallo::Grave)?;
        let (w, h) = (p.ancho as usize, p.alto as usize);
        if p.mascara {
            let mut alfa = reservar(n).map_err(Fallo::Grave)?;
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    alfa[i] = if valor(0, muestra(x, y, 0)) < 0.5 { 255 } else { 0 };
                    img.datos[i * 3..i * 3 + 3].copy_from_slice(&self.g.rgb);
                }
            }
            img.alfa = Some(alfa);
        } else {
            let tabla: Vec<[u8; 3]> = if k == 1 && maximo <= 255 {
                (0..=maximo).map(|v| self.color_de(&p.espacio, &[valor(0, v)])).collect::<Result<_, _>>()?
            } else {
                Vec::new()
            };
            let mut anterior = ([u32::MAX; 8], [0u8; 3]);
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    let mut actual = [0u32; 8];
                    for (c, v) in actual.iter_mut().enumerate().take(k) {
                        *v = muestra(x, y, c);
                    }
                    let color = if !tabla.is_empty() {
                        tabla[actual[0].min(maximo) as usize]
                    } else if actual == anterior.0 {
                        anterior.1
                    } else {
                        let comps: Vec<f64> = (0..k).map(|c| valor(c, actual[c])).collect();
                        let color = self.color_de(&p.espacio, &comps)?;
                        anterior = (actual, color);
                        color
                    };
                    if gris {
                        img.datos[i] = color[0];
                    } else {
                        img.datos[i * 3..i * 3 + 3].copy_from_slice(&color);
                    }
                }
            }
        }
        // La matriz lleva del usuario a la imagen.
        let inversa = p.matriz.inversa().ok_or(Fallo::Error("undefinedresult"))?;
        let m = inversa.luego(&self.g.ctm);
        self.destino.lienzo.imagen(&img, m, 255, Mezcla::Normal, &self.g.recorte);
        self.pintada = true;
        Ok(())
    }

    pub(super) fn de_imagenes(&mut self, n: &'static str) -> Option<Hecho> {
        let pedido = match n {
            "image" => self.pedido(false),
            "imagemask" => self.pedido(true),
            "colorimage" => self.pedido_de_color(),
            _ => return None,
        };
        Some(pedido.and_then(|p| self.pintar_imagen(p)))
    }
}
