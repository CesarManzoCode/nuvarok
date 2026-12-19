//! Cadena de llamadas del núcleo por punteros de marco (`rbp`).
//!
//! El núcleo se compila con `-C force-frame-pointers=yes`, así que cada
//! función guarda el `rbp` anterior en `[rbp]` y su dirección de retorno en
//! `[rbp + 8]`. El recorrido valida cada marco antes de leerlo (I-014, parte 3):
//!
//! - `rbp` alineado a 8 y dentro de una pila conocida (la del hilo, una pila
//!   IST, la de arranque u otra de la zona de pilas), con sitio para el marco;
//! - cada marco más arriba que el anterior (la pila crece hacia abajo), salvo
//!   al cambiar de pila;
//! - lectura con `region::leer_nucleo`, que nunca toca memoria sin mapear;
//! - la dirección de retorno dentro del texto del núcleo;
//! - profundidad máxima de `PROFUNDIDAD_MAXIMA` marcos.
//!
//! Cuando el retorno cae en la entrada de interrupciones (en ensamblador, que
//! no arma marco propio), justo encima está el `MarcoInterrupcion` guardado:
//! si es coherente (su `rbp` es el que seguía en la cadena) se inserta la marca
//! de la interrupción y la dirección interrumpida, y la cadena sigue por la
//! pila de la que se vino. Nada de esto pide memoria ni toma candados.

use core::mem::size_of;

use crate::cpu::entradas::{MarcoInterrupcion, es_canonica};
use crate::cpu::gdt::{SELECTOR_CODIGO_NUCLEO, SELECTOR_CODIGO_USUARIO};
use crate::cpu::percpu;

use super::region;

/// Marcos que se recorren como mucho.
pub const PROFUNDIDAD_MAXIMA: usize = 64;

/// Tamaño de cada pila IST (16 KiB, estáticas o de la zona del núcleo).
const TAMANO_IST: u64 = 16 * 1024;

/// Qué pila es una dirección.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClasePila {
    /// La pila del núcleo del hilo que corría en la CPU.
    Hilo,
    /// Pila IST `n` (0 doble fallo, 1 NMI, 2 machine check, 3 depuración).
    Ist(u8),
    /// La pila con que arrancó la CPU de arranque.
    Arranque,
    /// Otra pila de la zona del núcleo (de otro hilo o de arranque de otra CPU).
    Otra,
}

impl ClasePila {
    pub fn nombre(self) -> &'static str {
        match self {
            ClasePila::Hilo => "pila del hilo",
            ClasePila::Ist(0) => "pila IST del doble fallo",
            ClasePila::Ist(1) => "pila IST de la NMI",
            ClasePila::Ist(2) => "pila IST del machine check",
            ClasePila::Ist(_) => "pila IST de depuración",
            ClasePila::Arranque => "pila de arranque",
            ClasePila::Otra => "otra pila del núcleo",
        }
    }
}

/// Punto de partida del recorrido.
#[derive(Clone, Copy)]
pub struct Inicio {
    pub rip: u64,
    pub rsp: u64,
    pub rbp: u64,
    /// CPU a la que pertenecen las pilas (para reconocer sus pilas IST y la del hilo).
    pub cpu: usize,
}

/// Por qué terminó la cadena.
#[derive(Clone, Copy)]
pub enum Motivo {
    /// La cadena llegó a su fin normal (retorno 0 o `rbp` 0).
    FinDeCadena,
    /// `rbp` no está en ninguna pila conocida.
    FueraDeLasPilas(u64),
    /// `rbp` no está alineado a 8.
    Desalineado(u64),
    /// El marco no cabe en lo que queda de su pila.
    SeSaleDeLaPila(u64),
    /// El marco no está más arriba que el anterior: ciclo o pila dañada.
    NoCrece { anterior: u64, rbp: u64 },
    /// La memoria del marco no se puede leer.
    NoLegible(u64),
    /// La dirección de retorno no está en el texto del núcleo.
    RetornoFueraDelTexto(u64),
    /// Se llegó a la profundidad máxima.
    ProfundidadMaxima,
    /// La interrupción venía de modo usuario: la cadena del núcleo termina ahí.
    DesdeUsuario,
}

/// Un paso del recorrido.
pub enum Paso {
    /// Un marco de la cadena: número y dirección (la del primero es el `rip` de partida).
    Marco { indice: usize, rip: u64 },
    /// Se cruzó la entrada de una interrupción o excepción (vector, o 0x100 si fue `syscall`).
    Interrupcion { vector: u64 },
    /// La cadena pasó de una pila a otra.
    CambioPila { de: ClasePila, a: ClasePila },
    /// El recorrido terminó.
    Fin(Motivo),
}

/// Pila `(inicio, fin, clase)` que contiene `direccion` según las pilas de la CPU `cpu`.
fn rango_de(direccion: u64, cpu: usize) -> Option<(u64, u64, ClasePila)> {
    let datos = percpu::de(cpu);
    if let Some(datos) = datos {
        for indice in 0..4usize {
            let tope = datos.pila_ist(indice);
            if tope != 0 && direccion < tope && tope - direccion <= TAMANO_IST {
                return Some((tope - TAMANO_IST, tope, ClasePila::Ist(indice as u8)));
            }
        }
    }
    if let Some((inicio, fin)) = region::pila_arranque() {
        if direccion >= inicio && direccion < fin {
            return Some((inicio, fin, ClasePila::Arranque));
        }
    }
    let (inicio, fin) = region::extension_mapeada(direccion)?;
    let clase = match datos {
        Some(d) if d.pila_nucleo() == fin => ClasePila::Hilo,
        _ => ClasePila::Otra,
    };
    Some((inicio, fin, clase))
}

/// El marco de interrupción guardado en `direccion`, si es coherente con la
/// cadena (su `rbp` es `rbp_guardado`, el que seguía en el marco de la función
/// que llamó al despacho).
fn marco_de_interrupcion(direccion: u64, rbp_guardado: u64) -> Option<MarcoInterrupcion> {
    let mut bytes = [0u8; size_of::<MarcoInterrupcion>()];
    if region::leer_nucleo(direccion, &mut bytes) != bytes.len() {
        return None;
    }
    // SEGURIDAD: `MarcoInterrupcion` es `repr(C)` y solo tiene enteros de 64 bits,
    // así que cualquier patrón de bytes es un valor válido; `bytes` tiene
    // exactamente su tamaño y se lee sin exigir alineación.
    let marco: MarcoInterrupcion = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
    let selector_valido = marco.cs == u64::from(SELECTOR_CODIGO_NUCLEO) || marco.cs == u64::from(SELECTOR_CODIGO_USUARIO);
    let coherente = marco.rbp == rbp_guardado
        && selector_valido
        && marco.rflags & 2 != 0
        && marco.vector <= 0x100
        && es_canonica(marco.rip);
    coherente.then_some(marco)
}

fn palabra(bytes: &[u8; 16], desde: usize) -> u64 {
    let mut octetos = [0u8; 8];
    octetos.copy_from_slice(&bytes[desde..desde + 8]);
    u64::from_le_bytes(octetos)
}

/// Recorre la cadena de llamadas desde `inicio`, hasta `maximo` marcos, y va
/// entregando cada paso a `f`. El primer paso es siempre el `rip` de partida.
pub fn recorrer(inicio: &Inicio, maximo: usize, f: &mut dyn FnMut(Paso)) {
    let maximo = maximo.min(PROFUNDIDAD_MAXIMA);
    if maximo == 0 {
        return;
    }
    f(Paso::Marco { indice: 0, rip: inicio.rip });
    let mut emitidos = 1usize;
    let mut rbp = inicio.rbp;
    // Un marco válido está en `minimo` o más arriba.
    let mut minimo = inicio.rsp;
    let mut actual = rango_de(inicio.rsp, inicio.cpu);

    while emitidos < maximo {
        if rbp == 0 {
            f(Paso::Fin(Motivo::FinDeCadena));
            return;
        }
        if rbp & 7 != 0 {
            f(Paso::Fin(Motivo::Desalineado(rbp)));
            return;
        }
        let dentro = matches!(actual, Some((a, b, _)) if rbp >= a && rbp < b);
        if !dentro {
            let Some(nuevo) = rango_de(rbp, inicio.cpu) else {
                f(Paso::Fin(Motivo::FueraDeLasPilas(rbp)));
                return;
            };
            if let Some((_, _, previa)) = actual {
                f(Paso::CambioPila { de: previa, a: nuevo.2 });
            }
            actual = Some(nuevo);
            minimo = 0;
        }
        let Some((_, fin_pila, _)) = actual else {
            f(Paso::Fin(Motivo::FueraDeLasPilas(rbp)));
            return;
        };
        if rbp.checked_add(16).is_none_or(|fin| fin > fin_pila) {
            f(Paso::Fin(Motivo::SeSaleDeLaPila(rbp)));
            return;
        }
        if rbp < minimo {
            f(Paso::Fin(Motivo::NoCrece { anterior: minimo, rbp }));
            return;
        }
        let mut par = [0u8; 16];
        if region::leer_nucleo(rbp, &mut par) != par.len() {
            f(Paso::Fin(Motivo::NoLegible(rbp)));
            return;
        }
        let siguiente = palabra(&par, 0);
        let retorno = palabra(&par, 8);
        if retorno == 0 {
            f(Paso::Fin(Motivo::FinDeCadena));
            return;
        }
        if !region::es_texto(retorno) {
            f(Paso::Fin(Motivo::RetornoFueraDelTexto(retorno)));
            return;
        }
        f(Paso::Marco { indice: emitidos, rip: retorno });
        emitidos += 1;

        if emitidos < maximo {
            if let Some(marco) = marco_de_interrupcion(rbp + 16, siguiente) {
                f(Paso::Interrupcion { vector: marco.vector });
                if marco.cs & 3 == 3 {
                    f(Paso::Fin(Motivo::DesdeUsuario));
                    return;
                }
                f(Paso::Marco { indice: emitidos, rip: marco.rip });
                emitidos += 1;
                rbp = marco.rbp;
                minimo = marco.rsp;
                continue;
            }
        }
        if siguiente == 0 {
            f(Paso::Fin(Motivo::FinDeCadena));
            return;
        }
        minimo = rbp + 16;
        rbp = siguiente;
    }
    f(Paso::Fin(Motivo::ProfundidadMaxima));
}
