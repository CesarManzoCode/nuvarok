//! El cifrado que hace la propia unidad: SECURITY PROTOCOL IN y OUT, protocolo
//! 0x20 (cifrado de datos en cinta de SSC). La clave queda en la unidad hasta
//! que se quite, se apague o se saque la cinta según lo pedido.

use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::Ejecutor;

use crate::{Cinta, enviar, preguntar};

const PROTOCOLO: u8 = 0x20;
const CAPACIDADES: u16 = 0x0010;
const FIJAR: u16 = 0x0010;
const ESTADO: u16 = 0x0020;
const LARGO: usize = 8192;

fn orden(codigo: u8, pagina: u16, largo: u32) -> [u8; 12] {
    let [alto, bajo] = pagina.to_be_bytes();
    let l = largo.to_be_bytes();
    [codigo, PROTOCOLO, alto, bajo, 0, 0, l[0], l[1], l[2], l[3], 0, 0]
}

fn entrada(pagina: u16) -> [u8; 12] {
    orden(0xa2, pagina, LARGO as u32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    Apagado = 0,
    Cifrar = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descifrado {
    Apagado = 0,
    /// Entrega los bloques cifrados tal como están.
    Crudo = 1,
    Descifrar = 2,
    /// Lee tanto lo cifrado como lo que no.
    Mixto = 3,
}

#[derive(Clone, Copy, Debug)]
pub struct Algoritmo {
    pub indice: u8,
    /// Bytes de la clave.
    pub largo_clave: u16,
    pub cifra: bool,
    pub descifra: bool,
    /// Código del algoritmo (registro de IANA/T10).
    pub codigo: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoCifrado {
    pub modo_cifrado: u8,
    pub modo_descifrado: u8,
    pub algoritmo: u8,
    /// Cambia cada vez que cambia la clave.
    pub contador_clave: u32,
}

impl<E: Ejecutor> Cinta<E> {
    fn pagina_cifrado(&mut self, pagina: u16) -> Result<Vec<u8>, FalloOrden> {
        let b = preguntar(&mut self.ej, "SECURITY PROTOCOL IN", &entrada(pagina), LARGO)?;
        if b.len() < 4 || u16::from_be_bytes([b[0], b[1]]) != pagina {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "la página de cifrado no es la pedida"));
        }
        let fin = b.len().min(4 + usize::from(u16::from_be_bytes([b[2], b[3]])));
        Ok(b[..fin].to_vec())
    }

    /// Los algoritmos que tiene la unidad.
    pub fn algoritmos(&mut self) -> Result<Vec<Algoritmo>, FalloOrden> {
        let b = self.pagina_cifrado(CAPACIDADES)?;
        let mut lista = Vec::new();
        let mut d = 20;
        while d + 24 <= b.len() {
            let a = &b[d..d + 24];
            lista.push(Algoritmo {
                indice: a[0],
                largo_clave: u16::from_be_bytes([a[10], a[11]]),
                cifra: a[4] & 0x03 != 0,
                descifra: a[4] & 0x0c != 0,
                codigo: u32::from_be_bytes([a[20], a[21], a[22], a[23]]),
            });
            d += 4 + usize::from(u16::from_be_bytes([a[2], a[3]])).max(20);
        }
        Ok(lista)
    }

    pub fn estado_cifrado(&mut self) -> Result<EstadoCifrado, FalloOrden> {
        let b = self.pagina_cifrado(ESTADO)?;
        if b.len() < 12 {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el estado del cifrado vino corto"));
        }
        Ok(EstadoCifrado {
            modo_cifrado: b[5],
            modo_descifrado: b[6],
            algoritmo: b[7],
            contador_clave: u32::from_be_bytes([b[8], b[9], b[10], b[11]]),
        })
    }

    /// Pone la clave para todos los que usen la unidad. `nombre` (opcional)
    /// queda grabado junto a los datos para saber qué clave fue.
    pub fn cifrar(&mut self, algoritmo: &Algoritmo, clave: &[u8], nombre: &[u8], cifrar: Modo, descifrar: Descifrado) -> Result<(), FalloOrden> {
        let pide_clave = cifrar == Modo::Cifrar || matches!(descifrar, Descifrado::Descifrar | Descifrado::Mixto);
        if pide_clave && clave.len() != usize::from(algoritmo.largo_clave) {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la clave no mide lo que pide el algoritmo"));
        }
        if nombre.len() > 32 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "el nombre de la clave pasa de 32 bytes"));
        }
        let clave = if pide_clave { clave } else { &[] };
        let mut p = vec![0u8; 20];
        p[..2].copy_from_slice(&FIJAR.to_be_bytes());
        // Alcance 2: todos los nexos.
        p[4] = 2 << 5;
        // CEEM 1: sin comprobar el modo de cifrado externo, para poder leer lo de otros.
        p[5] = 1 << 6;
        p[6] = cifrar as u8;
        p[7] = descifrar as u8;
        p[8] = algoritmo.indice;
        p[18..20].copy_from_slice(&(clave.len() as u16).to_be_bytes());
        p.extend_from_slice(clave);
        if !nombre.is_empty() && cifrar == Modo::Cifrar {
            // Descriptor de datos sin autenticar (tipo 0).
            p.extend_from_slice(&[0, 0]);
            p.extend_from_slice(&(nombre.len() as u16).to_be_bytes());
            p.extend_from_slice(nombre);
        }
        let largo = (p.len() - 4) as u16;
        p[2..4].copy_from_slice(&largo.to_be_bytes());
        let r = enviar(&mut self.ej, "SECURITY PROTOCOL OUT", &orden(0xb5, FIJAR, p.len() as u32), &p);
        // La clave no se deja en memoria.
        p.fill(0);
        core::hint::black_box(&p);
        r
    }

    /// Quita la clave y deja la unidad sin cifrar.
    pub fn quitar_cifrado(&mut self, algoritmo: &Algoritmo) -> Result<(), FalloOrden> {
        self.cifrar(algoritmo, &[], &[], Modo::Apagado, Descifrado::Apagado)
    }
}
