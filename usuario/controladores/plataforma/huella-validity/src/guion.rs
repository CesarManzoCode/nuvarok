//! Las secuencias fijas de un sensor. Cada paso es `clase, punto, largo (u32)`
//! y, si es un envío, sus bytes.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use lector_huella::Enlace;

const ENVIAR: u8 = 0;
const RECIBIR: u8 = 1;
/// Recibir y exigir `00 00`.
const RECIBIR_BIEN: u8 = 2;
/// Recibir; si no llega, se vuelve a pedir tras el paso siguiente.
const RECIBIR_ANTES: u8 = 3;

/// Corre un guion y devuelve lo último recibido. Con `tolerar`, una respuesta
/// que no llega no corta la secuencia.
pub async fn correr(e: &Enlace, guion: &[u8], plazo: u32, tolerar: bool) -> Result<Vec<u8>, Fallo> {
    let mut resto = guion;
    let mut ultimo = Vec::new();
    let mut pendiente: Option<(u8, usize)> = None;
    let mut paso = 0u32;
    while let [clase, punto, a, b, c, d, cola @ ..] = resto {
        let (clase, punto) = (*clase, *punto);
        let largo = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
        resto = cola;
        paso += 1;
        if clase == ENVIAR {
            let Some((datos, cola)) = resto.split_at_checked(largo) else {
                return Err(Fallo::protocolo("secuencia del sensor cortada"));
            };
            e.escribir(punto, datos).map_err(|f| f.en(&format!("paso {} de la secuencia", paso)))?;
            resto = cola;
            continue;
        }
        match e.leer(punto, largo, plazo).await {
            Ok(v) => {
                if clase == RECIBIR_BIEN && v != [0, 0] {
                    return Err(Fallo::protocolo(format!("el sensor contestó {:02x?} en el paso {}", &v[..v.len().min(8)], paso)));
                }
                ultimo = v;
            }
            Err(f) if f.causa == Causa::PlazoVencido && clase == RECIBIR_ANTES => pendiente = Some((punto, largo)),
            Err(f) if f.causa == Causa::PlazoVencido && tolerar => {}
            Err(f) => return Err(f.en(&format!("paso {} de la secuencia", paso))),
        }
        if clase != RECIBIR_ANTES
            && let Some((punto, largo)) = pendiente.take()
        {
            match e.leer(punto, largo, plazo).await {
                Ok(v) => ultimo = v,
                Err(f) if f.causa == Causa::PlazoVencido && tolerar => {}
                Err(f) => return Err(f),
            }
        }
    }
    Ok(ultimo)
}

/// Saca lo que haya quedado en un punto de entrada.
pub async fn vaciar(e: &Enlace, punto: u8, largo: usize, plazo: u32) -> Result<(), Fallo> {
    for _ in 0..64 {
        match e.leer(punto, largo, plazo).await {
            Ok(v) if !v.is_empty() => {}
            Ok(_) => break,
            Err(f) if f.causa == Causa::PlazoVencido => break,
            Err(f) => return Err(f),
        }
    }
    Ok(())
}
