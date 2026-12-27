//! Lo que se hace si el proceso muere con algo en manos del sistema (un
//! ventilador en manual): `Rescate` de cada controlador, dejado listo de antemano
//! en huecos fijos. El manejador de pánico no puede reservar memoria ni tomar un
//! `Mutex`. Un fallo de memoria del proceso no pasa por aquí.

use core::arch::asm;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use biblioteca as nv;
use controlador::familias::plataforma::Rescate;
use nv::Recurso;
use nv::acpi::{AparatoAcpi, operacion_ec};

const HUECOS: usize = 32;
const NOMBRE: usize = 16;
const ARGUMENTOS: usize = 32;
const ACPI: u8 = 1;
const PUERTO: u8 = 2;
const EMBEBIDO: u8 = 3;
/// Lo que espera un método en el rescate.
const PLAZO_NS: u64 = 500_000_000;

struct Hueco {
    /// 0: libre. Se escribe lo último.
    clase: AtomicU8,
    /// De qué equipo es.
    equipo: AtomicU32,
    manija: AtomicU64,
    nombre: [AtomicU8; NOMBRE],
    largo: AtomicU8,
    argumentos: [AtomicU8; ARGUMENTOS],
    largo_argumentos: AtomicU8,
    puerto: AtomicU16,
    valor: AtomicU8,
}

static HUECOS_DE: [Hueco; HUECOS] = [const {
    Hueco {
        clase: AtomicU8::new(0),
        equipo: AtomicU32::new(0),
        manija: AtomicU64::new(0),
        nombre: [const { AtomicU8::new(0) }; NOMBRE],
        largo: AtomicU8::new(0),
        argumentos: [const { AtomicU8::new(0) }; ARGUMENTOS],
        largo_argumentos: AtomicU8::new(0),
        puerto: AtomicU16::new(0),
        valor: AtomicU8::new(0),
    }
}; HUECOS];

/// Registra el rescate de `equipo`. `aparato` tiene que vivir hasta `quitar`.
/// `false` si alguno no se puede dejar listo.
/// `acpi`: el recurso con que se alcanza el controlador embebido; tiene que vivir
/// mientras viva el proceso.
pub fn registrar(equipo: u32, rescates: &[Rescate], aparato: Option<&AparatoAcpi>, acpi: Option<&Recurso>) -> bool {
    nv::panico::al_morir(rescatar);
    let mut todos = true;
    for r in rescates {
        let Some(h) = HUECOS_DE.iter().find(|h| h.clase.load(Ordering::Acquire) == 0) else { return false };
        h.equipo.store(equipo, Ordering::Relaxed);
        match r {
            Rescate::Acpi { metodo, argumentos } => {
                let serie = super::protocolo::argumentos_acpi(argumentos);
                let (Some(a), Some(serie)) = (aparato, serie) else {
                    todos = false;
                    continue;
                };
                if metodo.len() > NOMBRE || serie.len() > ARGUMENTOS {
                    todos = false;
                    continue;
                }
                h.manija.store(a.entrega().en_bruto() as u64, Ordering::Relaxed);
                for (d, b) in h.nombre.iter().zip(metodo.bytes()) {
                    d.store(b, Ordering::Relaxed);
                }
                h.largo.store(metodo.len() as u8, Ordering::Relaxed);
                for (d, b) in h.argumentos.iter().zip(&serie) {
                    d.store(*b, Ordering::Relaxed);
                }
                h.largo_argumentos.store(serie.len() as u8, Ordering::Relaxed);
                h.clase.store(ACPI, Ordering::Release);
            }
            Rescate::Puerto { puerto, valor } => {
                h.puerto.store(*puerto, Ordering::Relaxed);
                h.valor.store(*valor, Ordering::Relaxed);
                h.clase.store(PUERTO, Ordering::Release);
            }
            Rescate::Embebido { direccion, valor } => {
                let Some(acpi) = acpi else {
                    todos = false;
                    continue;
                };
                h.manija.store(acpi.en_bruto() as u64, Ordering::Relaxed);
                h.puerto.store(u16::from(*direccion), Ordering::Relaxed);
                h.valor.store(*valor, Ordering::Relaxed);
                h.clase.store(EMBEBIDO, Ordering::Release);
            }
        }
    }
    todos
}

pub fn quitar(equipo: u32) {
    for h in &HUECOS_DE {
        if h.equipo.load(Ordering::Relaxed) == equipo {
            h.clase.store(0, Ordering::Release);
        }
    }
}

fn rescatar() {
    for h in &HUECOS_DE {
        match h.clase.load(Ordering::Acquire) {
            ACPI => {
                let mut nombre = [0u8; NOMBRE];
                for (d, o) in nombre.iter_mut().zip(&h.nombre) {
                    *d = o.load(Ordering::Relaxed);
                }
                let mut argumentos = [0u8; ARGUMENTOS];
                for (d, o) in argumentos.iter_mut().zip(&h.argumentos) {
                    *d = o.load(Ordering::Relaxed);
                }
                let nombre = nombre.get(..usize::from(h.largo.load(Ordering::Relaxed))).unwrap_or(&[]);
                let argumentos = argumentos.get(..usize::from(h.largo_argumentos.load(Ordering::Relaxed))).unwrap_or(&[]);
                if let Ok(nombre) = core::str::from_utf8(nombre) {
                    let mut resultado = [0u8; 64];
                    // No queda a quién contarle que falló.
                    let _ = nv::llamada::acpi_aparato_evaluar(
                        h.manija.load(Ordering::Relaxed) as nv::llamada::Bruta,
                        nombre,
                        Some(argumentos),
                        &mut resultado,
                        PLAZO_NS,
                    );
                }
            }
            PUERTO => {
                // SEGURIDAD: el controlador que lo pidió tiene el puerto habilitado
                // en este proceso mientras está registrado.
                unsafe {
                    asm!("out dx, al", in("dx") h.puerto.load(Ordering::Relaxed), in("al") h.valor.load(Ordering::Relaxed),
                        options(nomem, nostack, preserves_flags));
                }
            }
            EMBEBIDO => {
                let _ = nv::llamada::acpi_ec(
                    h.manija.load(Ordering::Relaxed) as nv::llamada::Bruta,
                    operacion_ec::ESCRIBIR,
                    h.puerto.load(Ordering::Relaxed) as u8,
                    h.valor.load(Ordering::Relaxed),
                    0,
                );
            }
            _ => {}
        }
    }
}
