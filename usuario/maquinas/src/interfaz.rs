//! Lo que comparten las piezas del monitor de máquinas virtuales: cómo ve un
//! aparato virtual la memoria del invitado, sus interrupciones y sus accesos.
//! La plataforma (`plataforma`: APIC, IOAPIC, PIC, PIT, RTC, serie, ACPI,
//! procesadores) implementa `MemoriaInvitado`, `Linea` y `Mensajes`; los
//! aparatos (`pci`, `virtio`) implementan `AparatoVirtual` y usan los otros.

use alloc::sync::Arc;

/// Un acceso a la memoria del invitado fuera de lo que tiene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FueraDeMemoria {
    pub direccion: u64,
    pub largo: u64,
}

/// La memoria física del invitado vista desde el monitor. Todo acceso se
/// comprueba: una dirección puesta por el invitado nunca sale de su memoria.
/// El invitado puede cambiar los bytes en cualquier momento: quien lee un
/// descriptor lo copia una vez y decide sobre la copia.
pub trait MemoriaInvitado: Send + Sync {
    fn leer(&self, direccion: u64, destino: &mut [u8]) -> Result<(), FueraDeMemoria>;
    fn escribir(&self, direccion: u64, origen: &[u8]) -> Result<(), FueraDeMemoria>;
    /// Lectura atómica de 16 bits con orden de adquisición (índices de colas).
    fn leer_u16_adquirir(&self, direccion: u64) -> Result<u16, FueraDeMemoria>;
    /// Escritura atómica de 16 bits con orden de liberación.
    fn escribir_u16_liberar(&self, direccion: u64, valor: u16) -> Result<(), FueraDeMemoria>;
    /// Barrera completa entre escribir un índice y leer la supresión de avisos.
    fn barrera(&self);
}

/// Una línea de interrupción por nivel (INTx de PCI, IRQ de la plataforma).
pub trait Linea: Send + Sync {
    fn nivel(&self, alto: bool);
}

/// Entrega de un mensaje MSI o MSI-X al APIC virtual.
pub trait Mensajes: Send + Sync {
    fn enviar(&self, direccion: u64, dato: u32);
}

/// Un aparato virtual en un rango de MMIO o de puertos. `desplazamiento` es
/// relativo al inicio del rango; el largo es 1, 2, 4 u 8. Una lectura que el
/// aparato no define da todos unos. Se llama desde el hilo de cualquier
/// procesador virtual, así que el estado va con su propio candado.
pub trait AparatoVirtual: Send + Sync {
    fn nombre(&self) -> &str;
    fn leer(&self, desplazamiento: u64, datos: &mut [u8]);
    fn escribir(&self, desplazamiento: u64, datos: &[u8]);
    /// La máquina virtual se reinicia (RESET de la placa): el aparato vuelve a
    /// su estado de encendido. Se llama con todos los procesadores virtuales
    /// detenidos, una vez por cada rango que el aparato tenga en el bus.
    fn reiniciar(&self) {}
}

/// En qué espacio está un rango del bus de la máquina virtual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EspacioBus {
    Mmio,
    Puertos,
}

/// El bus de la máquina virtual: qué aparato atiende cada rango. Lo implementa
/// la plataforma; el puente PCI lo usa para mover los BAR que el invitado
/// reprograma.
pub trait Bus: Send + Sync {
    /// `false` si el rango se pisa con otro.
    fn agregar(&self, espacio: EspacioBus, base: u64, largo: u64, aparato: Arc<dyn AparatoVirtual>) -> bool;
    /// Quita el rango que empieza en `base`.
    fn quitar(&self, espacio: EspacioBus, base: u64) -> bool;
}
