//! Números y estructuras de la virtualización que cruzan la frontera con los
//! programas: viven en `comun::llamadas::virtualizacion` (interfaz estable);
//! aquí se reexportan y se marcan como `Plano` para copiarlas desde y hacia
//! la memoria de los programas.

pub use comun::llamadas::virtualizacion::*;

use crate::llamadas::usuario::Plano;

// SEGURIDAD: todas son `repr(C)` formadas solo por enteros y arreglos de
// enteros (y `SegmentoInvitado`, también solo enteros); cualquier patrón de
// bits es un valor válido.
unsafe impl Plano for RegistrosInvitado {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for SegmentoInvitado {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for SistemaInvitado {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for ControlInvitado {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for EventosInvitado {}
// SEGURIDAD: igual que arriba.
unsafe impl Plano for DetalleSalida {}
