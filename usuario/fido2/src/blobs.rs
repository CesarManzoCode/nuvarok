//! Los blobs grandes (authenticatorLargeBlobs): el arreglo que guarda la llave
//! y, dentro de él, el dato de cada credencial, cifrado con su `largeBlobKey`.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use cripto::gcm::Gcm;

use crate::cbor::{self, Valor};
use crate::ctap2::{Informacion, mapa, pedir};
use crate::pin::Permiso;
use crate::{LlaveFido, PLAZO_MS, PLAZO_TOQUE_MS, azar};

const BLOBS: u8 = 0x0c;
/// Lo que mide el mensaje de una llave que no lo dice.
const MENSAJE_POR_OMISION: u64 = 1024;
/// Lo que ocupa envolver un trozo.
const ENVOLTURA: u64 = 64;
/// La suma que cierra el arreglo.
const SUMA: usize = 16;
/// La marca de GCM.
const MARCA: usize = 16;
/// Ningún arreglo ni dato descomprimido pasa de esto.
const TOPE: usize = 1024 * 1024;

fn trozo(info: &Informacion) -> usize {
    info.mensaje_maximo.unwrap_or(MENSAJE_POR_OMISION).saturating_sub(ENVOLTURA).clamp(64, TOPE as u64) as usize
}

fn suma(d: &[u8]) -> [u8; SUMA] {
    let h = cripto::sha256(d);
    let mut s = [0; SUMA];
    s.copy_from_slice(&h[..SUMA]);
    s
}

/// Los elementos del arreglo. Uno con la suma mal se tiene por vacío, como
/// manda CTAP.
pub fn leer_arreglo(llave: &dyn LlaveFido, info: &Informacion) -> Result<Vec<Valor>, Fallo> {
    if info.opcion("largeBlobs") != Some(true) {
        return Err(Fallo::no_soportado("blobs grandes en una llave que no los tiene"));
    }
    let pedido = trozo(info);
    let mut todo: Vec<u8> = Vec::new();
    loop {
        let m = mapa(alloc::vec![(1, Some(Valor::Entero(pedido as i64))), (3, Some(Valor::Entero(todo.len() as i64)))]);
        let r = pedir(llave, BLOBS, Some(&m), PLAZO_MS)?;
        let parte = r.clave(1).and_then(Valor::como_bytes).ok_or_else(|| Fallo::protocolo("la llave no mandó el arreglo de blobs"))?;
        todo.extend_from_slice(parte);
        if parte.len() < pedido {
            break;
        }
        if todo.len() > TOPE {
            return Err(Fallo::protocolo("el arreglo de blobs no termina"));
        }
    }
    let Some((cuerpo, marca)) = todo.len().checked_sub(SUMA).and_then(|n| todo.split_at_checked(n)) else {
        return Ok(Vec::new());
    };
    if marca != &suma(cuerpo)[..] {
        return Ok(Vec::new());
    }
    let (arreglo, _) = cbor::leer(cuerpo)?;
    Ok(arreglo.lista().ok_or_else(|| Fallo::protocolo("el arreglo de blobs no es un arreglo"))?.to_vec())
}

/// Reescribe el arreglo entero. Con PIN o huella puestos pide el permiso
/// `para::BLOBS`.
pub fn escribir_arreglo(llave: &dyn LlaveFido, info: &Informacion, permiso: Option<&Permiso>, elementos: Vec<Valor>) -> Result<(), Fallo> {
    let mut todo = Valor::Lista(elementos).codificar();
    let s = suma(&todo);
    todo.extend_from_slice(&s);
    let maximo = info.blobs_maximo.unwrap_or(1024);
    if todo.len() as u64 > maximo {
        return Err(Fallo::nuevo(Causa::Lleno, format!("los blobs miden {} bytes y la llave guarda {}", todo.len(), maximo)));
    }
    let cada = trozo(info);
    for (i, parte) in todo.chunks(cada).enumerate() {
        let desde = i.saturating_mul(cada);
        // Se autoriza: 32 bytes 0xff, la orden, cero, el desplazamiento y el
        // resumen del trozo.
        let firma = permiso.map(|p| {
            let mut firmado = alloc::vec![0xff; 32];
            firmado.extend_from_slice(&[BLOBS, 0x00]);
            firmado.extend_from_slice(&(desde as u32).to_le_bytes());
            firmado.extend_from_slice(&cripto::sha256(parte));
            p.autorizar(&firmado)
        });
        let m = mapa(alloc::vec![
            (2, Some(Valor::bytes(parte))),
            (3, Some(Valor::Entero(desde as i64))),
            (4, (desde == 0).then_some(Valor::Entero(todo.len() as i64))),
            (5, firma.map(Valor::Bytes)),
            (6, permiso.map(|p| Valor::Entero(p.protocolo()))),
        ]);
        pedir(llave, BLOBS, Some(&m), PLAZO_TOQUE_MS)?;
    }
    Ok(())
}

fn asociados(largo: u64) -> Vec<u8> {
    let mut a = b"blob".to_vec();
    a.extend_from_slice(&largo.to_le_bytes());
    a
}

/// Lo que guarda un elemento, si es de esta clave: el dato comprimido y el
/// largo que dice tener suelto.
fn abrir(elemento: &Valor, gcm: &Gcm) -> Option<(Vec<u8>, u64)> {
    let cifrado = elemento.clave(1)?.como_bytes()?;
    let nonce: &[u8; 12] = elemento.clave(2)?.como_bytes()?.try_into().ok()?;
    let largo = u64::try_from(elemento.clave(3)?.entero()?).ok()?;
    let (datos, marca) = cifrado.split_at_checked(cifrado.len().checked_sub(MARCA)?)?;
    let mut claro = datos.to_vec();
    gcm.descifrar(nonce, &asociados(largo), &mut claro, marca).then_some((claro, largo))
}

fn gcm(clave: &[u8]) -> Result<Gcm, Fallo> {
    if clave.len() != 32 {
        return Err(Fallo::protocolo("la clave del blob no mide 32 bytes"));
    }
    Gcm::nuevo(clave).map_err(|e| Fallo::protocolo(format!("clave del blob: {}", e)))
}

/// El dato de la credencial cuya `largeBlobKey` es `clave`.
pub fn leer(llave: &dyn LlaveFido, info: &Informacion, clave: &[u8]) -> Result<Option<Vec<u8>>, Fallo> {
    let g = gcm(clave)?;
    for elemento in leer_arreglo(llave, info)? {
        let Some((comprimido, largo)) = abrir(&elemento, &g) else {
            continue;
        };
        let largo = usize::try_from(largo).ok().filter(|&l| l <= TOPE);
        let largo = largo.ok_or_else(|| Fallo::protocolo("el blob dice medir demasiado"))?;
        let mut salida = Vec::new();
        compresion::zlib::inflar(&comprimido, &mut salida, largo).map_err(|e| Fallo::protocolo(format!("blob mal comprimido: {}", e)))?;
        if salida.len() != largo {
            return Err(Fallo::protocolo("el blob no mide lo que dice"));
        }
        return Ok(Some(salida));
    }
    Ok(None)
}

/// Deflate con bloques sin comprimir: flujo válido para cualquiera que lo lea.
fn deflar(datos: &[u8]) -> Vec<u8> {
    if datos.is_empty() {
        return alloc::vec![1, 0, 0, 0xff, 0xff];
    }
    let mut salida = Vec::new();
    let mut trozos = datos.chunks(0xffff).peekable();
    while let Some(t) = trozos.next() {
        salida.push(u8::from(trozos.peek().is_none()));
        let n = t.len() as u16;
        salida.extend_from_slice(&n.to_le_bytes());
        salida.extend_from_slice(&(!n).to_le_bytes());
        salida.extend_from_slice(t);
    }
    salida
}

/// Guarda, cambia o (con `None`) borra el dato de una credencial, sin tocar los
/// de las demás.
pub fn guardar(
    llave: &dyn LlaveFido,
    info: &Informacion,
    permiso: Option<&Permiso>,
    clave: &[u8],
    datos: Option<&[u8]>,
) -> Result<(), Fallo> {
    let g = gcm(clave)?;
    let mut elementos = leer_arreglo(llave, info)?;
    elementos.retain(|e| abrir(e, &g).is_none());
    if let Some(d) = datos {
        if d.len() > TOPE {
            return Err(Fallo::nuevo(Causa::Argumento, "el blob pasa de 1 MiB"));
        }
        let mut nonce = [0u8; 12];
        azar(&mut nonce)?;
        let mut cifrado = deflar(d);
        let marca = g.cifrar(&nonce, &asociados(d.len() as u64), &mut cifrado);
        cifrado.extend_from_slice(&marca);
        elementos.push(mapa(alloc::vec![
            (1, Some(Valor::Bytes(cifrado))),
            (2, Some(Valor::bytes(&nonce))),
            (3, Some(Valor::Entero(d.len() as i64))),
        ]));
    }
    escribir_arreglo(llave, info, permiso, elementos)
}

/// Quita los datos que ya no abre ninguna de las claves que siguen vivas.
pub fn limpiar(llave: &dyn LlaveFido, info: &Informacion, permiso: Option<&Permiso>, vivas: &[Vec<u8>]) -> Result<usize, Fallo> {
    let claves: Vec<Gcm> = vivas.iter().filter_map(|c| gcm(c).ok()).collect();
    let mut elementos = leer_arreglo(llave, info)?;
    let antes = elementos.len();
    elementos.retain(|e| claves.iter().any(|g| abrir(e, g).is_some()));
    let quitados = antes.saturating_sub(elementos.len());
    if quitados != 0 {
        escribir_arreglo(llave, info, permiso, elementos)?;
    }
    Ok(quitados)
}
