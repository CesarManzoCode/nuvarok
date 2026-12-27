//! Llamadas al núcleo: la puerta única desde modo usuario.
//!
//! `cpu::llamada_sistema` arma un `MarcoInterrupcion` con los registros del
//! programa y llama a `despachar`. El número de llamada está en `rax` y los
//! argumentos en `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9` (ver
//! `comun::llamadas`). Cada llamada tiene un manejador con la firma
//! `Manejador`, escrito en el módulo de su dominio.

pub mod acpi;
pub mod ancla;
pub mod anfitrion;
pub mod aparatos;
pub mod avisos;
pub mod comunicacion;
pub mod depuracion;
pub mod despacho;
pub mod efi;
pub mod energia;
pub mod estadisticas;
pub mod errores;
pub mod medicion;
pub mod memoria;
pub mod objetos;
pub mod procesador;
pub mod respaldo;
pub mod seguridad;
pub mod tareas;
pub mod tiempo;
pub mod usuario;
pub mod virtualizacion;

pub use despacho::despachar;

use core::arch::asm;

use comun::llamadas::Error;

use crate::cpu::MarcoInterrupcion;

/// Lo que devuelve un manejador cuando la llamada termina bien.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Salida {
    /// Valores para `rax` y `rdx`.
    Valores(u64, u64),
    /// El manejador ya dejó el marco como debe volver a usuario (restauró un
    /// estado completo, salió del modo huésped, cambió de hilo…): el despacho
    /// no toca `rax` ni `rdx`.
    MarcoCambiado,
}

impl Salida {
    /// Sin valor útil: `rax = 0`.
    pub const NADA: Salida = Salida::Valores(0, 0);

    pub const fn uno(valor: u64) -> Salida {
        Salida::Valores(valor, 0)
    }

    pub const fn dos(rax: u64, rdx: u64) -> Salida {
        Salida::Valores(rax, rdx)
    }
}

/// Resultado de un manejador.
pub type Resultado = Result<Salida, Error>;

/// Manejador de una llamada.
pub type Manejador = fn(&mut MarcoInterrupcion) -> Resultado;

/// Los seis argumentos de la llamada, en orden.
#[inline]
pub fn argumentos(marco: &MarcoInterrupcion) -> [u64; 6] {
    [marco.rdi, marco.rsi, marco.rdx, marco.r10, marco.r8, marco.r9]
}

/// Convierte un argumento en `u32`, o error si no cabe.
#[inline]
pub fn a_u32(valor: u64) -> Result<u32, Error> {
    u32::try_from(valor).map_err(|_| Error::ArgumentoInvalido)
}

/// Convierte un argumento en `usize` (largo), o error si no cabe.
#[inline]
pub fn a_largo(valor: u64) -> Result<usize, Error> {
    usize::try_from(valor).map_err(|_| Error::ArgumentoInvalido)
}

/// Devuelve `indice` si es menor que `largo` y 0 si no, sin un salto que el
/// procesador pueda predecir mal: un índice que viene de un programa y ya se
/// comprobó contra `largo` se pasa por aquí antes de usarlo para leer memoria,
/// para que una ejecución especulativa con un índice fuera de rango lea el
/// elemento 0 y no memoria ajena.
#[inline(always)]
pub fn acotar_indice(indice: usize, largo: usize) -> usize {
    let mascara: usize;
    // SEGURIDAD: solo compara dos registros y arma una máscara en un tercero
    // (`cmp` deja CF = 1 si `indice < largo` sin signo; `sbb m, m` da todos
    // los bits en 1 con CF y 0 sin él). No toca memoria ni la pila; cambia las
    // banderas, que `asm!` da por perdidas salvo `preserves_flags`.
    unsafe {
        asm!(
            "cmp {indice}, {largo}",
            "sbb {mascara}, {mascara}",
            indice = in(reg) indice,
            largo = in(reg) largo,
            mascara = out(reg) mascara,
            options(pure, nomem, nostack),
        );
    }
    indice & mascara
}

/// Deja el resultado en el marco con la convención de la interfaz.
#[inline]
pub fn dejar_resultado(marco: &mut MarcoInterrupcion, numero: u64, resultado: Resultado) {
    match resultado {
        Ok(Salida::Valores(rax, rdx)) if (rax as i64) < 0 => {
            // Un valor de éxito con el bit 63 se leería como error: es un
            // error del núcleo (el valor debía ir en `rdx`). Se muestra y la
            // llamada devuelve `Interno` en vez de un valor falso.
            crate::aviso!(
                "llamadas: la llamada {} devolvió {:#x} en rax, que se lee como error; vuelve Interno",
                numero,
                rax
            );
            marco.rax = (-(Error::Interno as i64)) as u64;
            marco.rdx = rdx;
        }
        Ok(Salida::Valores(rax, rdx)) => {
            marco.rax = rax;
            marco.rdx = rdx;
        }
        Ok(Salida::MarcoCambiado) => {}
        Err(error) => {
            // `rdx` queda como lo dejó el manejador: la interfaz solo le da
            // sentido tras un error en `BuferChico` (tamaño necesario), y el
            // manejador que lo devuelve escribe `marco.rdx` antes de fallar.
            marco.rax = (-(error as i64)) as u64;
        }
    }
}
