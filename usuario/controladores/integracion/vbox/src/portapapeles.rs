//! El portapapeles compartido (`VBoxSharedClipboard`), solo texto. Se pregunta
//! qué quiere el anfitrión con una llamada que queda pendiente hasta que haya
//! algo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::integracion::{MAX_TEXTO, Suceso};

use crate::hgcm::{Estado, Hgcm, P, Respuesta};

/// `VBOX_SHCL_GUEST_FN_*`.
const ESPERAR_MENSAJE: u32 = 1;
const DECIR_FORMATOS: u32 = 2;
const LEER_DATOS: u32 = 3;
const ESCRIBIR_DATOS: u32 = 4;
/// `VBOX_SHCL_HOST_MSG_*`.
const ADIOS: u32 = 1;
const QUIERE_DATOS: u32 = 2;
const HAY_FORMATOS: u32 = 3;
/// `VBOX_SHCL_FMT_UNICODETEXT`.
const TEXTO: u32 = 1;
/// El texto en UTF-16 mide como mucho el doble que en UTF-8, más los `\r`.
const TAMPON: usize = 4 * MAX_TEXTO + 2;
/// Mensajes seguidos que se atienden de una vez.
const SEGUIDOS: usize = 16;

pub struct Portapapeles {
    cliente: u32,
    espera: Option<u32>,
    /// Lo último que hubo de un lado o del otro.
    texto: String,
}

/// UTF-16 con cero final y `\r\n`, como lo quiere el anfitrión.
fn a_utf16(texto: &str) -> Vec<u8> {
    let mut v = Vec::new();
    let mut antes = 0u16;
    for u in texto.encode_utf16() {
        if u == u16::from(b'\n') && antes != u16::from(b'\r') {
            v.extend_from_slice(&u16::from(b'\r').to_le_bytes());
        }
        v.extend_from_slice(&u.to_le_bytes());
        antes = u;
    }
    v.extend_from_slice(&[0, 0]);
    v
}

fn de_utf16(datos: &[u8]) -> String {
    let unidades = datos.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0);
    let texto: String =
        char::decode_utf16(unidades).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    texto.replace("\r\n", "\n")
}

impl Portapapeles {
    pub fn abrir(h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<Portapapeles, Fallo> {
        let cliente = h.conectar("VBoxSharedClipboard")?;
        let mut p = Portapapeles { cliente, espera: None, texto: String::new() };
        p.esperar(h, sucesos);
        Ok(p)
    }

    /// Deja pendiente la pregunta, atendiendo lo que ya esté esperando.
    fn esperar(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) {
        for _ in 0..SEGUIDOS {
            match h.empezar(self.cliente, ESPERAR_MENSAJE, &[P::E32(0), P::E32(0)]) {
                Ok(Estado::Pendiente(ficha)) => {
                    self.espera = Some(ficha);
                    return;
                }
                Ok(Estado::Hecha(r)) => {
                    if !self.mensaje(h, r, sucesos) {
                        return;
                    }
                }
                Err(f) => {
                    sucesos.push(Suceso::Aviso(format!("portapapeles de VirtualBox: {}", f)));
                    return;
                }
            }
        }
        sucesos.push(Suceso::Aviso(String::from("portapapeles de VirtualBox: el anfitrión no deja de mandar; se suelta")));
    }

    /// `false` si no hay que seguir preguntando.
    fn mensaje(&mut self, h: &Hgcm, r: Respuesta, sucesos: &mut Vec<Suceso>) -> bool {
        if r.resultado < 0 {
            sucesos.push(Suceso::Aviso(format!("portapapeles de VirtualBox: dejó de atender (código {})", r.resultado)));
            return false;
        }
        let formatos = r.e32(1);
        let hecho = match r.e32(0) {
            ADIOS => return false,
            QUIERE_DATOS if formatos & TEXTO != 0 => self.mandar(h),
            HAY_FORMATOS if formatos & TEXTO != 0 => self.leer(h, sucesos),
            _ => Ok(()),
        };
        if let Err(f) = hecho {
            sucesos.push(Suceso::Aviso(format!("portapapeles de VirtualBox: {}", f)));
        }
        true
    }

    fn mandar(&self, h: &Hgcm) -> Result<(), Fallo> {
        let datos = a_utf16(&self.texto);
        h.llamar(self.cliente, ESCRIBIR_DATOS, &[P::E32(TEXTO), P::Entra(&datos)])?.bien("darle el portapapeles")?;
        Ok(())
    }

    fn leer(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        let r = h
            .llamar(self.cliente, LEER_DATOS, &[P::E32(TEXTO), P::Sale(TAMPON), P::E32(0)])?
            .bien("leer su portapapeles")?;
        let largo = r.e32(2) as usize;
        if largo > TAMPON {
            return Err(Fallo::no_soportado("un texto tan largo en el portapapeles"));
        }
        let datos = r.datos(1);
        let texto = de_utf16(datos.get(..largo.min(datos.len())).unwrap_or_default());
        if texto.len() > MAX_TEXTO {
            return Err(Fallo::no_soportado("un texto tan largo en el portapapeles"));
        }
        if !texto.is_empty() && texto != self.texto {
            self.texto = texto.clone();
            sucesos.push(Suceso::Texto(texto));
        }
        Ok(())
    }

    pub fn atender(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) {
        let Some(ficha) = self.espera else { return };
        let Some(r) = h.tomar(ficha) else { return };
        self.espera = None;
        match r {
            Ok(r) => {
                if self.mensaje(h, r, sucesos) {
                    self.esperar(h, sucesos);
                }
            }
            Err(f) => sucesos.push(Suceso::Aviso(format!("portapapeles de VirtualBox: {}", f))),
        }
    }

    pub fn copiar(&mut self, h: &Hgcm, texto: &str) -> Result<(), Fallo> {
        self.texto = String::from(texto);
        h.llamar(self.cliente, DECIR_FORMATOS, &[P::E32(TEXTO)])?.bien("ofrecerle el portapapeles")?;
        Ok(())
    }

    pub fn cerrar(self, h: &Hgcm) -> Result<(), Fallo> {
        if let Some(f) = self.espera {
            h.cancelar(f);
        }
        h.desconectar(self.cliente)
    }
}
