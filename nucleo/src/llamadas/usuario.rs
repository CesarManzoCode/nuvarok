//! Acceso tipado a la memoria de usuario desde las llamadas.
//!
//! Ninguna parte del núcleo desreferencia un puntero de usuario: todo pasa por
//! aquí, que valida el rango (mitad baja, sin desborde) y copia con la tabla de
//! recuperación de `cpu::usuario`, de modo que una dirección mala o no mapeada
//! se convierte en `Error::DireccionInvalida` en vez de un fallo del núcleo.
//!
//! Las estructuras se copian enteras una sola vez y se validan sobre la copia,
//! así otro hilo del programa no puede cambiarlas a mitad de la validación.
//! Nunca se llama con un `Candado` tomado: copiar puede provocar un fallo de
//! página que duerma al hilo esperando a un paginador.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::{MaybeUninit, size_of};

use comun::llamadas::Error;

use crate::cpu::usuario as bajo;

/// Datos que se pueden leer de usuario byte a byte: cualquier patrón de bits
/// es un valor válido del tipo.
///
/// # Seguridad
/// Solo se implementa para tipos `repr(C)` formados únicamente por enteros
/// (sin `bool`, `char`, enumeraciones ni referencias).
pub unsafe trait Plano: Copy {}

// SEGURIDAD: enteros: todo patrón de bits es válido.
unsafe impl Plano for u8 {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for u16 {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for u32 {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for u64 {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for i32 {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for i64 {}
// SEGURIDAD: arreglos de enteros.
unsafe impl<T: Plano, const N: usize> Plano for [T; N] {}

macro_rules! plano {
    ($($t:ty),* $(,)?) => {
        $(
            // SEGURIDAD: estructura `repr(C)` de `comun::llamadas` formada solo
            // por enteros y arreglos de enteros.
            unsafe impl Plano for $t {}
        )*
    };
}

plano!(
    comun::llamadas::RegistrosGenerales,
    comun::llamadas::InfoProcesador,
    comun::llamadas::AtaqueProcesador,
    comun::llamadas::RegistrosDepuracion,
    comun::llamadas::ElementoEspera,
    comun::llamadas::Paquete,
    comun::llamadas::LlamadaCanal,
    comun::llamadas::ManijaEnMensaje,
    comun::llamadas::ArgumentosProceso,
    comun::llamadas::InfoProceso,
    comun::llamadas::InfoHilo,
    comun::llamadas::InfoGrupo,
    comun::llamadas::InfoRegion,
    comun::llamadas::MensajeExcepcion,
    comun::llamadas::InfoAparato,
    comun::llamadas::InfoBar,
    comun::llamadas::InfoRanura,
    comun::llamadas::InfoBarRedimensionable,
    comun::llamadas::InfoFuncionesVirtuales,
    comun::llamadas::PlataformaInterrupcion,
    comun::llamadas::InfoPantalla,
    comun::llamadas::Suspension,
    comun::llamadas::PoliticaFrecuencia,
    comun::llamadas::InfoEnergia,
    comun::llamadas::LimitePotencia,
    comun::llamadas::MedicionEnergia,
    comun::llamadas::ResidenciasEnergia,
    comun::llamadas::EnlaceAspm,
    comun::llamadas::PeticionHibernacion,
    comun::llamadas::InfoHibernacion,
    comun::llamadas::MedicionesCpu,
    comun::llamadas::MedicionesSistema,
    comun::llamadas::ConfigContadores,
    comun::llamadas::PruebaDepurador,
    comun::llamadas::SalidaInvitado,
    comun::llamadas::MensajeInicial,
    comun::llamadas::ManijaInicial,
    comun::llamadas::GuidEfi,
    comun::llamadas::NombreVariableEfi,
    comun::llamadas::InfoVariablesEfi,
    comun::llamadas::ProgramaCargado,
    comun::llamadas::ContadoresErrores,
    comun::llamadas::ContadorCanal,
    comun::llamadas::EstadoAer,
    comun::llamadas::EventoSeguridad,
    comun::llamadas::InfoSeguridad,
    comun::llamadas::InfoPilaSombra,
    comun::llamadas::PedidoRespaldo,
    comun::llamadas::ResultadoRespaldo,
    comun::llamadas::InfoRespaldo,
    comun::llamadas::PoliticaRespaldo,
    comun::aparatos_acpi::InfoAparatoAcpi,
    comun::aparatos_acpi::PedidoEvaluar,
    comun::aparatos_acpi::CambioGpio,
    comun::aparatos_acpi::InfoReposoActivo,
);

/// Largo máximo de un texto que se acepta de usuario (nombres, rutas ACPI…).
pub const MAX_TEXTO: usize = 4096;
/// Largo máximo de un bloque de bytes que se copia de una vez a memoria del núcleo.
pub const MAX_BLOQUE: usize = 1 << 20;

fn rango(direccion: u64, largo: usize) -> Result<(), Error> {
    if largo == 0 || bajo::rango_de_usuario(direccion, largo) {
        Ok(())
    } else {
        Err(Error::DireccionInvalida)
    }
}

/// Lee un valor de usuario.
pub fn leer<T: Plano>(direccion: u64) -> Result<T, Error> {
    if direccion % core::mem::align_of::<T>() as u64 != 0 {
        return Err(Error::DireccionInvalida);
    }
    rango(direccion, size_of::<T>())?;
    let mut valor = MaybeUninit::<T>::uninit();
    // SEGURIDAD: el destino es un `MaybeUninit<T>` propio de `size_of::<T>()`
    // bytes; el rango de origen se validó arriba y la copia se recupera de
    // cualquier fallo. `T: Plano` garantiza que cualquier contenido copiado es
    // un `T` válido.
    unsafe {
        bajo::copiar_desde_usuario(valor.as_mut_ptr().cast(), direccion, size_of::<T>())
            .map_err(|()| Error::DireccionInvalida)?;
        Ok(valor.assume_init())
    }
}

/// Escribe un valor en usuario.
pub fn escribir<T: Plano>(direccion: u64, valor: &T) -> Result<(), Error> {
    if direccion % core::mem::align_of::<T>() as u64 != 0 {
        return Err(Error::DireccionInvalida);
    }
    rango(direccion, size_of::<T>())?;
    // SEGURIDAD: el origen es una referencia válida de `size_of::<T>()` bytes
    // y el destino se validó como de usuario; la copia se recupera de fallos.
    unsafe {
        bajo::copiar_a_usuario(direccion, (valor as *const T).cast(), size_of::<T>())
            .map_err(|()| Error::DireccionInvalida)
    }
}

/// Lee `cantidad` valores consecutivos de usuario a un vector del núcleo.
pub fn leer_arreglo<T: Plano>(direccion: u64, cantidad: usize) -> Result<Vec<T>, Error> {
    let bytes = cantidad.checked_mul(size_of::<T>()).ok_or(Error::FueraDeRango)?;
    if bytes > MAX_BLOQUE {
        return Err(Error::FueraDeRango);
    }
    if direccion % core::mem::align_of::<T>() as u64 != 0 {
        return Err(Error::DireccionInvalida);
    }
    rango(direccion, bytes)?;
    let mut v: Vec<T> = Vec::new();
    v.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    if bytes > 0 {
        // SEGURIDAD: `v` tiene capacidad para `cantidad` elementos; el rango de
        // usuario se validó; tras copiar todos los bytes, los `cantidad`
        // elementos están inicializados porque `T: Plano`.
        unsafe {
            bajo::copiar_desde_usuario(v.as_mut_ptr().cast(), direccion, bytes)
                .map_err(|()| Error::DireccionInvalida)?;
            v.set_len(cantidad);
        }
    }
    Ok(v)
}

/// Escribe un arreglo del núcleo en usuario.
pub fn escribir_arreglo<T: Plano>(direccion: u64, valores: &[T]) -> Result<(), Error> {
    let bytes = core::mem::size_of_val(valores);
    if bytes == 0 {
        return Ok(());
    }
    if direccion % core::mem::align_of::<T>() as u64 != 0 {
        return Err(Error::DireccionInvalida);
    }
    rango(direccion, bytes)?;
    // SEGURIDAD: el origen es un slice válido de `bytes` bytes; el destino se
    // validó como de usuario y la copia se recupera de fallos.
    unsafe {
        bajo::copiar_a_usuario(direccion, valores.as_ptr().cast(), bytes)
            .map_err(|()| Error::DireccionInvalida)
    }
}

/// Lee bytes de usuario.
pub fn leer_bytes(direccion: u64, largo: usize) -> Result<Vec<u8>, Error> {
    leer_arreglo::<u8>(direccion, largo)
}

/// Lee bytes de usuario a un búfer del núcleo ya reservado.
pub fn leer_en(direccion: u64, destino: &mut [u8]) -> Result<(), Error> {
    if destino.is_empty() {
        return Ok(());
    }
    rango(direccion, destino.len())?;
    // SEGURIDAD: el destino es un slice mutable válido; el origen se validó.
    unsafe {
        bajo::copiar_desde_usuario(destino.as_mut_ptr(), direccion, destino.len())
            .map_err(|()| Error::DireccionInvalida)
    }
}

/// Escribe bytes en usuario.
pub fn escribir_bytes(direccion: u64, origen: &[u8]) -> Result<(), Error> {
    escribir_arreglo::<u8>(direccion, origen)
}

/// Lee un texto UTF-8 de usuario (puntero y largo, sin terminador).
pub fn leer_texto(direccion: u64, largo: usize) -> Result<String, Error> {
    if largo > MAX_TEXTO {
        return Err(Error::FueraDeRango);
    }
    let bytes = leer_bytes(direccion, largo)?;
    String::from_utf8(bytes).map_err(|_| Error::ArgumentoInvalido)
}

/// Pone a cero un rango de usuario.
pub fn poner_cero(direccion: u64, largo: usize) -> Result<(), Error> {
    if largo == 0 {
        return Ok(());
    }
    rango(direccion, largo)?;
    bajo::poner_cero_usuario(direccion, largo).map_err(|()| Error::DireccionInvalida)
}

/// Lee un `u32` de usuario (alineado a 4), para futex.
pub fn leer_u32(direccion: u64) -> Result<u32, Error> {
    if direccion % 4 != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    bajo::leer_u32_usuario(direccion).map_err(|()| Error::DireccionInvalida)
}

/// Compara e intercambia un `u32` de usuario de forma atómica. Devuelve el
/// valor que había.
pub fn comparar_intercambiar_u32(direccion: u64, esperado: u32, nuevo: u32) -> Result<u32, Error> {
    if direccion % 4 != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    bajo::comparar_intercambiar_u32_usuario(direccion, esperado, nuevo).map_err(|()| Error::DireccionInvalida)
}
