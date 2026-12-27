//! El video comprimido para los clientes. Cada códec trabaja en la gráfica y en
//! el espacio de su conexión, y toma y deja los bytes en una memoria que da el
//! cliente, la cinta. Cuando ninguna gráfica sabe una norma, el servicio lo dice:
//! hacerlo por programa es cosa del cliente (`video::codec`).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::{Codificar, Decodificar, PedidoCodec, Tasa, Zona2d};
use nv::{Error, Memoria};

use super::Servicio;
use super::peticiones::Fallo;
use crate::protocolo::formato;
use crate::protocolo::varias::{CodecRed, CuerpoCodec, CuerpoCodificar, norma, tasa};

/// Lo que puede medir un cuadro comprimido.
const MAX_CUADRO: u64 = 64 << 20;
const MAX_REFERENCIAS: usize = 16;

pub struct Codec {
    pub duena: u64,
    pub grafica: u32,
    /// Su número en el módulo.
    numero: u32,
    codifica: bool,
    cinta: Memoria,
    largo: u64,
}

impl Servicio {
    /// Lo que sabe cada gráfica en marcha.
    pub fn lista_codecs(&mut self) -> Vec<CodecRed> {
        let mut lista = Vec::new();
        for grafica in self.en_marcha() {
            let Ok(c) = self.controlador_de(grafica) else { continue };
            lista.extend(c.capacidades().codecs.iter().map(|c| CodecRed {
                grafica,
                norma: norma::numero(c.norma),
                codifica: u32::from(c.codifica),
                ancho_maximo: c.ancho_maximo,
                alto_maximo: c.alto_maximo,
                bits: u32::from(c.bits),
            }));
        }
        lista
    }

    pub fn abrir_codec(&mut self, clave: u64, c: CuerpoCodec, cinta: Memoria) -> Result<u32, Fallo> {
        let norma = norma::de(c.norma).ok_or_else(|| Fallo::argumento(format!("norma {} desconocida", c.norma)))?;
        let formato = formato::de(c.formato).ok_or_else(|| Fallo::argumento(format!("formato {} desconocido", c.formato)))?;
        let codifica = c.codifica != 0;
        if c.ancho == 0 || c.alto == 0 || c.referencias as usize > MAX_REFERENCIAS {
            return Err(Fallo::argumento(format!("códec de {}×{} con {} referencias", c.ancho, c.alto, c.referencias)));
        }
        let tasa = match c.tasa {
            tasa::NINGUNA => None,
            tasa::FIJA => Some(Tasa::Fija {
                cuantizador: u8::try_from(c.tasa_a).map_err(|_| Fallo::argumento(format!("cuantizador {}", c.tasa_a)))?,
            }),
            tasa::CONSTANTE => Some(Tasa::Constante { bits_por_segundo: c.tasa_a }),
            tasa::VARIABLE => Some(Tasa::Variable { bits_por_segundo: c.tasa_a, maximo: c.tasa_b }),
            otra => return Err(Fallo::argumento(format!("tasa {} desconocida", otra))),
        };
        let grafica = self.grafica_de(clave);
        let bits = formato.bits();
        let sabe = self.controlador_de(grafica)?.capacidades().codecs.iter().any(|x| {
            x.norma == norma && x.codifica == codifica && x.ancho_maximo >= c.ancho && x.alto_maximo >= c.alto && x.bits >= bits
        });
        if !sabe {
            return Err(Fallo::nuevo(
                Error::NoSoportado,
                format!(
                    "la gráfica {} no {} {:?} de {}×{} y {} bits: ver CODECS, o hacerlo por programa",
                    grafica,
                    if codifica { "codifica" } else { "decodifica" },
                    norma,
                    c.ancho,
                    c.alto,
                    bits
                ),
            ));
        }
        let largo = cinta.tamano().map_err(|e| Fallo::nucleo("MemoriaTamano de la cinta", e))?;
        let (grafica, cliente) = self.cliente_dibujo(clave)?;
        let pedido = PedidoCodec {
            norma,
            codifica,
            ancho: c.ancho,
            alto: c.alto,
            formato,
            referencias: c.referencias as u8,
            tasa,
        };
        let numero = self.controlador_de(grafica)?.abrir_codec(cliente, &pedido)?;
        let id = self.siguiente_codec;
        self.siguiente_codec = id.wrapping_add(1);
        self.codecs.insert(id, Codec { duena: clave, grafica, numero, codifica, cinta, largo });
        Ok(id)
    }

    /// El códec de la conexión, si es de los que hacen eso.
    fn codec(&self, clave: u64, id: u32, codifica: Option<bool>) -> Result<&Codec, Fallo> {
        let c = self
            .codecs
            .get(&id)
            .filter(|c| c.duena == clave)
            .ok_or_else(|| Fallo::argumento(format!("la conexión no tiene el códec {}", id)))?;
        if codifica.is_some_and(|x| x != c.codifica) {
            let hace = if c.codifica { "codifica" } else { "decodifica" };
            return Err(Fallo::argumento(format!("el códec {} {}", id, hace)));
        }
        Ok(c)
    }

    pub fn cerrar_codec(&mut self, clave: u64, id: u32) -> Result<(), Fallo> {
        self.codec(clave, id, None)?;
        match self.codecs.remove(&id) {
            Some(c) => Ok(self.controlador_de(c.grafica)?.cerrar_codec(c.numero)?),
            None => Ok(()),
        }
    }

    pub fn cerrar_codecs(&mut self, clave: u64) {
        let suyos: Vec<u32> = self.codecs.iter().filter(|(_, c)| c.duena == clave).map(|(id, _)| *id).collect();
        for id in suyos {
            if let Err(f) = self.cerrar_codec(clave, id) {
                self.anotar(format!("FALLO al cerrar un códec: {}", f.texto));
            }
        }
    }

    /// `superficies`: la de destino y las que todavía son referencia.
    pub fn decodificar(&mut self, clave: u64, id: u32, desde: u64, bytes: u64, superficies: &[u32]) -> Result<u64, Fallo> {
        let c = self.codec(clave, id, Some(false))?;
        let (grafica, numero) = (c.grafica, c.numero);
        if bytes == 0 || bytes > MAX_CUADRO || desde.checked_add(bytes).is_none_or(|fin| fin > c.largo) {
            return Err(Fallo::argumento(format!("{} bytes desde {} no están en una cinta de {}", bytes, desde, c.largo)));
        }
        let Some((destino, referencias)) = superficies.split_first().filter(|(_, r)| r.len() <= MAX_REFERENCIAS) else {
            return Err(Fallo::argumento(String::from("decodificar lleva un destino y hasta 16 referencias")));
        };
        let destino = self.superficie_en(clave, *destino, grafica)?;
        let referencias = referencias.iter().map(|&r| self.superficie_en(clave, r, grafica)).collect::<Result<Vec<u32>, Fallo>>()?;
        // Una copia: el módulo lee las cabeceras, y el cliente puede escribir la cinta mientras.
        let mut datos = vec![0u8; bytes as usize];
        self.codec(clave, id, None)?.cinta.leer(desde, &mut datos).map_err(|e| Fallo::nucleo("MemoriaLeer de la cinta", e))?;
        let cuadro = Decodificar { datos: &datos, destino, referencias: &referencias };
        let trabajo = self.controlador_de(grafica)?.decodificar(numero, &cuadro)?;
        self.anotar_trabajo(clave, trabajo);
        Ok(trabajo)
    }

    pub fn codificar(&mut self, clave: u64, id: u32, c: CuerpoCodificar) -> Result<u64, Fallo> {
        let codec = self.codec(clave, id, Some(true))?;
        let (grafica, numero) = (codec.grafica, codec.numero);
        let origen = self.superficie_en(clave, c.origen, grafica)?;
        let s = self.superficie(clave, c.origen)?.datos;
        let cabe = |de: u32, largo: u32, total: u32| largo != 0 && de.checked_add(largo).is_some_and(|fin| fin <= total);
        if !cabe(c.zona.x, c.zona.ancho, s.ancho) || !cabe(c.zona.y, c.zona.alto, s.alto) {
            return Err(Fallo::argumento(format!("la zona {:?} no está en una superficie de {}×{}", c.zona, s.ancho, s.alto)));
        }
        let zona = Zona2d { x: c.zona.x, y: c.zona.y, ancho: c.zona.ancho, alto: c.zona.alto };
        let trabajo = self.controlador_de(grafica)?.codificar(numero, &Codificar { origen, zona, clave: c.clave != 0 })?;
        self.anotar_trabajo(clave, trabajo);
        Ok(trabajo)
    }

    /// Deja en la cinta, desde `en`, un cuadro ya codificado: cuántos bytes son
    /// y si es clave.
    pub fn tomar_codificado(&mut self, clave: u64, id: u32, trabajo: u64, en: u64) -> Result<(u64, bool), Fallo> {
        let c = self.codec(clave, id, Some(true))?;
        let (grafica, numero, largo) = (c.grafica, c.numero, c.largo);
        self.exigir_trabajo(clave, trabajo)?;
        let hecho = self.controlador_de(grafica)?.tomar_codificado(numero, trabajo)?;
        let bytes = hecho.datos.len() as u64;
        if en.checked_add(bytes).is_none_or(|fin| fin > largo) {
            return Err(Fallo::nuevo(Error::BuferChico, format!("el cuadro mide {} bytes y no cabe desde {} en la cinta de {}", bytes, en, largo)));
        }
        self.codec(clave, id, None)?.cinta.escribir(en, &hecho.datos).map_err(|e| Fallo::nucleo("MemoriaEscribir en la cinta", e))?;
        Ok((bytes, hecho.clave))
    }
}
