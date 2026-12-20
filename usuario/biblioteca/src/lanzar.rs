//! Arranque de un programa desde su ELF en memoria, con mensaje inicial.
//!
//! `lanzar` hace lo mismo que el núcleo con el primer programa, pero desde un
//! programa: `ProcesoCargar` arma el proceso con la imagen, la pila y la
//! página de tiempo; aquí se escribe el `MensajeInicial` con las manijas que
//! le tocan (su proceso, su hilo, su espacio y las que se le entregan), se le
//! da el extremo del canal con `ProcesoManijaDar` y se arranca su hilo con
//! `ProcesoIniciar` (`rdi` = canal, `rsi` = base), según la convención
//! «Arranque de hilos y programas» de `comun::llamadas`. El hijo, escrito con
//! `programa!`, recibe un `Inicio` como el de `inicio`.

use alloc::vec::Vec;
use core::mem::size_of;

use comun::llamadas::{
    ArgumentosCarga, MAX_MANIJAS_MENSAJE, ManijaInicial, MensajeInicial, VERSION_INTERFAZ,
    derechos, papel,
};

use crate::llamada::{self, Error};
use crate::manija::{Canal, Espacio, Grupo, Hilo, Manija, Memoria, Proceso};

/// Una manija que se entrega al programa en su mensaje inicial (se mueve).
#[derive(Debug)]
pub struct Entrega {
    pub manija: Manija,
    /// `papel::*`.
    pub papel: u32,
    pub indice: u32,
    /// Nombre (se recorta a 48 bytes sin partir un carácter).
    pub nombre: &'static str,
}

/// Un programa lanzado y corriendo.
#[derive(Debug)]
pub struct Lanzado {
    pub proceso: Proceso,
    pub hilo: Hilo,
    /// Base donde quedó su imagen.
    pub base: u64,
    /// Su punto de entrada.
    pub entrada: u64,
}

/// Manijas que pone siempre `lanzar`: proceso, hilo y espacio.
const MANIJAS_PROPIAS: usize = 3;

/// Carga `largo_elf` bytes de ELF de `elf` como proceso `nombre` en `grupo`,
/// le entrega `entregas` y lo arranca. Si algo falla después de crear el
/// proceso, el proceso se termina sin haber corrido (con el error, negativo,
/// como código) y las entregas se cierran.
pub fn lanzar(
    grupo: &Grupo,
    elf: &Memoria,
    largo_elf: u64,
    nombre: &str,
    entregas: Vec<Entrega>,
) -> Result<Lanzado, Error> {
    if entregas.len() + MANIJAS_PROPIAS > MAX_MANIJAS_MENSAJE {
        return Err(Error::ArgumentoInvalido);
    }
    let mut argumentos = ArgumentosCarga {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        largo_elf,
        ..ArgumentosCarga::default()
    };
    let (proceso, hilo) = llamada::proceso_cargar(grupo.en_bruto(), elf.en_bruto(), &mut argumentos)?;
    // SEGURIDAD: el núcleo acaba de crear estas tres manijas en este proceso
    // para esta carga y nadie más las conoce.
    let (proceso, hilo, espacio) = unsafe {
        (
            Proceso::desde_bruto(proceso),
            Hilo::desde_bruto(hilo),
            Espacio::desde_bruto(argumentos.espacio),
        )
    };
    match arrancar(&proceso, &hilo, espacio, &argumentos, nombre, entregas) {
        Ok(()) => Ok(Lanzado { proceso, hilo, base: argumentos.base, entrada: argumentos.entrada }),
        Err(error) => {
            let _ = proceso.terminar(-(error as i64));
            Err(error)
        }
    }
}

fn arrancar(
    proceso: &Proceso,
    hilo: &Hilo,
    espacio: Espacio,
    argumentos: &ArgumentosCarga,
    nombre: &str,
    entregas: Vec<Entrega>,
) -> Result<(), Error> {
    let mut descriptores: Vec<ManijaInicial> = Vec::with_capacity(entregas.len() + MANIJAS_PROPIAS);
    let mut manijas: Vec<Manija> = Vec::with_capacity(entregas.len() + MANIJAS_PROPIAS);
    descriptores.push(descriptor(papel::PROCESO_PROPIO, 0, nombre));
    manijas.push(proceso.duplicar(derechos::MISMOS)?);
    descriptores.push(descriptor(papel::HILO_PROPIO, 0, "principal"));
    manijas.push(hilo.duplicar(derechos::MISMOS)?);
    descriptores.push(descriptor(papel::ESPACIO_PROPIO, 0, ""));
    manijas.push(espacio.en_manija());
    for e in entregas {
        descriptores.push(descriptor(e.papel, e.indice, e.nombre));
        manijas.push(e.manija);
    }
    let bytes = mensaje(argumentos.pagina_tiempo, argumentos.base, &descriptores);

    let (nuestro, suyo) = Canal::crear()?;
    nuestro.escribir_moviendo(&bytes, manijas).map_err(|e| e.error)?;
    let canal_hijo = proceso
        .dar_manija(suyo.en_manija(), derechos::MISMOS)
        .map_err(|(e, _devuelta)| e)?;
    proceso.iniciar(hilo, argumentos.entrada, argumentos.pila, u64::from(canal_hijo), argumentos.base)?;
    // El hijo lee el mensaje y ve `PAR_CERRADO`.
    drop(nuestro);
    Ok(())
}

/// Descriptor con el nombre recortado a lo que cabe, sin partir un carácter.
fn descriptor(papel: u32, indice: u32, nombre: &str) -> ManijaInicial {
    let mut d = ManijaInicial {
        papel,
        indice,
        ..ManijaInicial::default()
    };
    let mut largo = nombre.len().min(d.nombre.len());
    while !nombre.is_char_boundary(largo) {
        largo -= 1;
    }
    d.nombre[..largo].copy_from_slice(&nombre.as_bytes()[..largo]);
    d
}

/// Bytes del mensaje inicial, campo por campo y en little endian, como los
/// arma el núcleo para el primer programa.
fn mensaje(pagina_tiempo: u64, base: u64, descriptores: &[ManijaInicial]) -> Vec<u8> {
    let largo = size_of::<MensajeInicial>() + descriptores.len() * size_of::<ManijaInicial>();
    let mut bytes = Vec::with_capacity(largo);
    bytes.extend_from_slice(&VERSION_INTERFAZ.to_le_bytes());
    bytes.extend_from_slice(&(descriptores.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&pagina_tiempo.to_le_bytes());
    bytes.extend_from_slice(&base.to_le_bytes());
    for d in descriptores {
        bytes.extend_from_slice(&d.papel.to_le_bytes());
        bytes.extend_from_slice(&d.indice.to_le_bytes());
        bytes.extend_from_slice(&d.nombre);
    }
    bytes
}

const _: () = {
    assert!(size_of::<MensajeInicial>() == 24, "lanzar: cambió el tamaño de MensajeInicial");
    assert!(size_of::<ManijaInicial>() == 56, "lanzar: cambió el tamaño de ManijaInicial");
};
