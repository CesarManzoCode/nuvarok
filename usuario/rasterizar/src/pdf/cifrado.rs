//! El manejador de seguridad estándar (PDF 32000-1 §7.6), revisiones 2 a 4, con la
//! contraseña de usuario vacía: lo que basta para imprimir los documentos que solo
//! ponen permisos.

use alloc::string::String;
use alloc::vec::Vec;

use cripto::aes::Aes;
use cripto::md::md5;
use cripto::rc4::Rc4;

use super::objetos::{Dicc, Objeto};

/// La cadena de relleno del algoritmo 2.
const RELLENO: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00,
    0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cifra {
    Ninguna,
    Rc4,
    Aes,
}

pub struct Cifrado {
    clave: Vec<u8>,
    pub flujos: Cifra,
    pub cadenas: Cifra,
    pub metadatos: bool,
}

/// Prepara el descifrado desde el diccionario `Encrypt` y el primer identificador
/// del archivo.
pub fn preparar(d: &Dicc, id: &[u8]) -> Result<Cifrado, String> {
    let entero = |k: &str, def: i64| d.obtener(k).and_then(Objeto::entero).unwrap_or(def);
    if d.obtener("Filter").and_then(Objeto::nombre) != Some("Standard") {
        return Err(String::from("el PDF está cifrado con un manejador que no es el estándar"));
    }
    let (v, r) = (entero("V", 0), entero("R", 0));
    if !matches!(v, 1 | 2 | 4) || !(2..=4).contains(&r) {
        return Err(alloc::format!("cifrado de PDF V{v} R{r} sin soporte (solo RC4 y AES de 128 bits)"));
    }
    let largo = if r == 2 { 5 } else { (entero("Length", 40) / 8).clamp(5, 16) as usize };
    let o = d.obtener("O").and_then(Objeto::cadena).filter(|c| c.len() >= 32);
    let u = d.obtener("U").and_then(Objeto::cadena).filter(|c| c.len() >= 32);
    let (Some(o), Some(u)) = (o, u) else {
        return Err(String::from("el diccionario de cifrado del PDF está incompleto"));
    };
    let metadatos = !matches!(d.obtener("EncryptMetadata"), Some(Objeto::Logico(false)));
    let p = (entero("P", -1) as u32).to_le_bytes();
    // Algoritmo 2 con la contraseña vacía (el relleno entero).
    let sin: &[u8] = if r >= 4 && !metadatos { &[0xFF; 4] } else { &[] };
    let mut h = md5(&[&RELLENO, &o[..32], &p, id, sin]);
    if r >= 3 {
        for _ in 0..50 {
            h = md5(&[&h[..largo]]);
        }
    }
    let clave = h[..largo].to_vec();
    // Algoritmo 6: ¿es esa la contraseña de usuario?
    let buena = if r == 2 {
        let mut x = RELLENO;
        Rc4::nuevo(&clave).aplicar(&mut x);
        x[..] == u[..32]
    } else {
        let mut x = md5(&[&RELLENO, id]);
        for i in 0..20u8 {
            let k: Vec<u8> = clave.iter().map(|b| b ^ i).collect();
            Rc4::nuevo(&k).aplicar(&mut x);
        }
        x[..] == u[..16]
    };
    if !buena {
        return Err(String::from("el PDF pide contraseña para abrirse"));
    }
    let (flujos, cadenas) = if v == 4 {
        let filtros = d.obtener("CF").and_then(Objeto::dicc);
        let cual = |k: &str| -> Result<Cifra, String> {
            let nombre = d.obtener(k).and_then(Objeto::nombre).unwrap_or("Identity");
            if nombre == "Identity" {
                return Ok(Cifra::Ninguna);
            }
            match filtros.and_then(|f| f.obtener(nombre)).and_then(Objeto::dicc).and_then(|f| f.obtener("CFM")).and_then(Objeto::nombre)
            {
                Some("V2") => Ok(Cifra::Rc4),
                Some("AESV2") => Ok(Cifra::Aes),
                Some("None") | None => Ok(Cifra::Ninguna),
                Some(otro) => Err(alloc::format!("método de cifrado de PDF sin soporte: {otro}")),
            }
        };
        (cual("StmF")?, cual("StrF")?)
    } else {
        (Cifra::Rc4, Cifra::Rc4)
    };
    Ok(Cifrado { clave, flujos, cadenas, metadatos })
}

impl Cifrado {
    /// Algoritmo 1: descifra lo de un objeto.
    pub fn descifrar(&self, datos: &[u8], cifra: Cifra, numero: u32, generacion: u16) -> Vec<u8> {
        if cifra == Cifra::Ninguna {
            return datos.to_vec();
        }
        let sal: &[u8] = if cifra == Cifra::Aes { b"sAlT" } else { b"" };
        let h = md5(&[&self.clave, &numero.to_le_bytes()[..3], &generacion.to_le_bytes(), sal]);
        let clave = &h[..(self.clave.len() + 5).min(16)];
        if cifra == Cifra::Rc4 {
            let mut v = datos.to_vec();
            Rc4::nuevo(clave).aplicar(&mut v);
            return v;
        }
        // AES en CBC: los 16 primeros bytes son el vector inicial.
        let Ok(aes) = Aes::nuevo(clave) else { return Vec::new() };
        let mut bloques = datos.chunks_exact(16);
        let Some(primero) = bloques.next() else { return Vec::new() };
        let mut anterior = [0u8; 16];
        anterior.copy_from_slice(primero);
        let mut salida = Vec::with_capacity(datos.len());
        for b in bloques {
            let mut claro = [0u8; 16];
            claro.copy_from_slice(b);
            aes.descifrar_bloque(&mut claro);
            for (c, a) in claro.iter_mut().zip(anterior) {
                *c ^= a;
            }
            anterior.copy_from_slice(b);
            salida.extend_from_slice(&claro);
        }
        if let Some(&n) = salida.last()
            && (1..=16).contains(&n)
        {
            salida.truncate(salida.len().saturating_sub(usize::from(n)));
        }
        salida
    }
}
