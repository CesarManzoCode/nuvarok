//! Las opciones de arranque de UEFI (`Boot####` y `BootOrder`) como bytes, sin
//! tocar el firmware.

use alloc::string::String;
use alloc::vec::Vec;

/// `LOAD_OPTION_ACTIVE`.
const ACTIVA: u32 = 1;
/// Nodos de una ruta de aparato: (tipo, subtipo).
const NODO_PARTICION: (u8, u8) = (4, 1);
const NODO_ARCHIVO: (u8, u8) = (4, 4);
const NODO_FIN: (u8, u8) = (0x7F, 0xFF);
const LARGO_PARTICION: usize = 42;
/// Firma de la partición: su GUID, en una tabla GPT.
const FORMATO_GPT: u8 = 2;
const FIRMA_GUID: u8 = 2;

/// Dónde está el archivo que se arranca.
pub struct Lugar<'a> {
    /// Número de la partición, contando desde 1.
    pub numero: u32,
    pub primero: u64,
    pub cantidad: u64,
    pub unica: [u8; 16],
    /// Con `\`, desde la raíz de la partición.
    pub ruta: &'a str,
}

fn utf16(texto: &str) -> Vec<u8> {
    texto.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn nodo(v: &mut Vec<u8>, tipo: (u8, u8), datos: &[u8]) {
    v.extend_from_slice(&[tipo.0, tipo.1]);
    v.extend_from_slice(&(datos.len() as u16 + 4).to_le_bytes());
    v.extend_from_slice(datos);
}

/// El contenido de un `Boot####` activo.
pub fn opcion(nombre: &str, lugar: &Lugar<'_>) -> Vec<u8> {
    let mut particion = Vec::with_capacity(LARGO_PARTICION - 4);
    particion.extend_from_slice(&lugar.numero.to_le_bytes());
    particion.extend_from_slice(&lugar.primero.to_le_bytes());
    particion.extend_from_slice(&lugar.cantidad.to_le_bytes());
    particion.extend_from_slice(&lugar.unica);
    particion.extend_from_slice(&[FORMATO_GPT, FIRMA_GUID]);
    let mut ruta = Vec::new();
    nodo(&mut ruta, NODO_PARTICION, &particion);
    nodo(&mut ruta, NODO_ARCHIVO, &utf16(lugar.ruta));
    nodo(&mut ruta, NODO_FIN, &[]);

    let mut v = Vec::new();
    v.extend_from_slice(&ACTIVA.to_le_bytes());
    v.extend_from_slice(&(ruta.len() as u16).to_le_bytes());
    v.extend_from_slice(&utf16(nombre));
    v.extend_from_slice(&ruta);
    v
}

/// Si ese `Boot####` arranca `ruta` de la partición `unica`.
pub fn apunta_a(opcion: &[u8], unica: &[u8; 16], ruta: &str) -> bool {
    let Some(resto) = opcion.get(6..) else { return false };
    let Some(fin) = resto.chunks_exact(2).position(|u| u == [0, 0]) else { return false };
    let mut resto = &resto[2 * (fin + 1)..];
    let mut en_ella = false;
    while let [tipo, subtipo, a, b, ..] = *resto {
        let largo = usize::from(u16::from_le_bytes([a, b]));
        let Some(datos) = resto.get(4..largo) else { return false };
        match (tipo, subtipo) {
            NODO_PARTICION if largo >= LARGO_PARTICION => en_ella = datos[20..36] == unica[..],
            NODO_ARCHIVO if en_ella => {
                let letras = datos.chunks_exact(2).map(|u| u16::from_le_bytes([u[0], u[1]])).take_while(|&u| u != 0);
                let suya: String = char::decode_utf16(letras).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
                return suya.eq_ignore_ascii_case(ruta);
            }
            NODO_FIN => return false,
            _ => {}
        }
        resto = &resto[largo..];
    }
    false
}

/// El número de una variable `Boot####`.
pub fn numero(nombre: &str) -> Option<u16> {
    let n = nombre.strip_prefix("Boot").filter(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_hexdigit()))?;
    u16::from_str_radix(n, 16).ok()
}

/// `BootOrder` con `numero` puesto: el primero si va `delante`; si no, donde
/// esté o al final.
pub fn orden(actual: &[u8], numero: u16, delante: bool) -> Vec<u8> {
    let mut v: Vec<u16> = actual.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    if delante {
        v.retain(|n| *n != numero);
        v.insert(0, numero);
    } else if !v.contains(&numero) {
        v.push(numero);
    }
    v.into_iter().flat_map(u16::to_le_bytes).collect()
}
