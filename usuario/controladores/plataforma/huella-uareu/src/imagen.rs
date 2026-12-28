//! La imagen: una cabecera de 64 bytes (líneas, número de clave y hasta quince
//! bloques) y las líneas. Los bloques cifrados se abren con un generador cuya
//! clave guarda el sensor, mezclada con una semilla del equipo.

use alloc::vec::Vec;

use controlador::Fallo;
use huella::Imagen;
use lector_huella::Enlace;

use crate::{REG_CLAVE, REG_INDICE_CLAVE, UareU, azar};

const ANCHO: usize = 384;
const ALTO: usize = 290;
const CABECERA: usize = 64;
pub const LARGO: usize = CABECERA + ANCHO * ALTO;
const BLOQUES: usize = 15;
const INICIO_BLOQUES: usize = 16;
/// Varianza de dos líneas sumadas sobre la que la imagen está cifrada.
const CIFRADA: i64 = 5000;

const CAMBIA_CLAVE: u8 = 0x80;
const SIN_AVANZAR_CLAVE: u8 = 0x04;
const BLOQUE_CIFRADO: u8 = 0x02;
const SIN_LINEAS: u8 = 0x01;

fn avanzar(clave: u32) -> u32 {
    let mut bit = clave & 0x9248_144d;
    for corrimiento in [16, 8, 4, 2, 1] {
        bit ^= bit << corrimiento;
    }
    (bit & 0x8000_0000) | (clave >> 1)
}

/// Descifra en su lugar; cada byte sale del siguiente.
fn abrir(datos: &mut [u8], mut clave: u32) -> u32 {
    let n = datos.len();
    for i in 0..n.saturating_sub(1) {
        let mascara = [4, 8, 11, 14, 18, 21, 24, 29]
            .iter()
            .enumerate()
            .fold(0u8, |m, (j, &b)| m | ((((clave >> b) & 1) as u8) << j));
        clave = avanzar(clave);
        datos[i] = datos[i + 1] ^ mascara;
    }
    if let Some(u) = datos.last_mut() {
        *u = 0;
    }
    avanzar(clave)
}

/// `(banderas, líneas)` del bloque `i`.
fn bloque(cabecera: &[u8], i: usize) -> (u8, usize) {
    (cabecera[INICIO_BLOQUES + 2 * i], usize::from(cabecera[INICIO_BLOQUES + 2 * i + 1]))
}

/// Si las dos primeras líneas presentes parecen ruido.
fn cifrada(cabecera: &[u8], lineas: &[u8]) -> bool {
    let presentes: usize =
        (0..BLOQUES).map(|i| bloque(cabecera, i)).filter(|(f, _)| f & SIN_LINEAS == 0).map(|(_, n)| n).sum();
    if presentes < 2 || lineas.len() < 2 * ANCHO {
        return false;
    }
    let sumas: Vec<i64> = (0..ANCHO).map(|i| i64::from(lineas[i]) + i64::from(lineas[ANCHO + i])).collect();
    let media = sumas.iter().sum::<i64>() / ANCHO as i64;
    sumas.iter().map(|s| (s - media) * (s - media)).sum::<i64>() / ANCHO as i64 >= CIFRADA
}

fn descifrar(e: &Enlace, cabecera: &mut [u8], lineas: &mut [u8], total: usize) -> Result<(), Fallo> {
    let (mut hechas, mut i) = (0, 0);
    let mut numero = cabecera[6];
    'clave: loop {
        let semilla = azar()?;
        let s = semilla.to_le_bytes();
        UareU::escribir(e, REG_INDICE_CLAVE, &[numero, s[0], s[1], s[2], s[3]])?;
        let k = UareU::leer(e, REG_CLAVE, 4)?;
        let mut clave = u32::from_le_bytes([k[0], k[1], k[2], k[3]]) ^ semilla;
        while i < BLOQUES && hechas < total {
            let (banderas, n) = bloque(cabecera, i);
            if n == 0 {
                break;
            }
            if hechas + n > total {
                return Err(Fallo::protocolo("los bloques de la imagen pasan de sus líneas"));
            }
            if banderas & CAMBIA_CLAVE != 0 {
                cabecera[INICIO_BLOQUES + 2 * i] &= !CAMBIA_CLAVE;
                numero = numero.wrapping_add(1);
                continue 'clave;
            }
            let trozo = &mut lineas[hechas * ANCHO..(hechas + n) * ANCHO];
            match banderas & (SIN_AVANZAR_CLAVE | BLOQUE_CIFRADO) {
                BLOQUE_CIFRADO => clave = abrir(trozo, clave),
                0 => clave = (0..trozo.len()).fold(clave, |c, _| avanzar(c)),
                _ => {}
            }
            if banderas & SIN_LINEAS == 0 {
                hechas += n;
            }
            i += 1;
        }
        return Ok(());
    }
}

/// `None` si la imagen llegó corta: se toma otra.
pub fn armar(e: &Enlace, mut cruda: Vec<u8>) -> Result<Option<Imagen>, Fallo> {
    if cruda.len() < CABECERA {
        return Ok(None);
    }
    let total = usize::from(u16::from_le_bytes([cruda[4], cruda[5]]));
    if total == 0 || total >= ALTO || cruda.len() < CABECERA + total * ANCHO {
        return Ok(None);
    }
    let (cabecera, lineas) = cruda.split_at_mut(CABECERA);
    let lineas = &mut lineas[..total * ANCHO];
    if cifrada(cabecera, lineas) {
        descifrar(e, cabecera, lineas, total)?;
    }
    let mut puntos = Vec::with_capacity(ANCHO * ALTO);
    let mut desde = 0;
    for i in 0..BLOQUES {
        let (banderas, n) = bloque(cabecera, i);
        if n == 0 || desde >= total {
            break;
        }
        let trozo = lineas.get(desde * ANCHO..(desde + n) * ANCHO);
        let trozo = trozo.ok_or_else(|| Fallo::protocolo("un bloque de la imagen pasa de sus líneas"))?;
        if puntos.len() + trozo.len() > ANCHO * ALTO {
            return Err(Fallo::protocolo("los bloques de la imagen pasan de su alto"));
        }
        puntos.extend_from_slice(trozo);
        // Un bloque ausente repite lo que sigue y no consume líneas.
        if banderas & SIN_LINEAS == 0 {
            desde += n;
        }
    }
    puntos.resize(ANCHO * ALTO, 0);
    Ok(Some(Imagen::nueva(ANCHO, ALTO, puntos)))
}
