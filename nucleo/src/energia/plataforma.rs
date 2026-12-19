//! Estado de la plataforma que se pierde en S3 y que energía vuelve a dejar
//! como estaba: las entradas de los IOAPIC y lo que registran otras piezas
//! como participantes de la suspensión.
//!
//! # IOAPIC
//! Al despertar, cada IOAPIC vuelve a su estado de encendido (todas las
//! líneas enmascaradas, sin destino). Energía mapea cada IOAPIC de la MADT
//! (sin caché), y al suspender copia todas sus entradas de redirección y su
//! registro de identificación; al despertar las escribe de nuevo (primero la
//! parte alta, después la baja, como `cpu::ioapic`). Las dos cosas corren en
//! la CPU de arranque con las demás estacionadas y las interrupciones
//! apagadas: nadie más toca los IOAPIC en ese momento.
//!
//! # Participantes
//! Una pieza con estado de hardware que se pierde en S3 (IOMMU, un aparato
//! que el núcleo maneja) se registra con `registrar_participante`. Sus dos
//! funciones corren en la CPU de arranque, con las interrupciones apagadas y
//! las demás CPU estacionadas: no pueden dormir, tomar cerrojos ni pedir
//! llamadas remotas. Antes de suspender corren en orden inverso al de
//! registro; al despertar, en orden de registro.

use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::{Cache, Error};

use crate::sinc::{Candado, Una};

const DESPLAZ_INDICE: usize = 0x00;
const DESPLAZ_DATO: usize = 0x10;
const LARGO_VENTANA: usize = 0x100;
const REG_ID: u32 = 0x00;
const REG_VERSION: u32 = 0x01;
const REG_REDIRECCION: u32 = 0x10;
const BIT_MASCARA: u32 = 1 << 16;

/// Un IOAPIC y la copia de su estado.
struct IoApic {
    base: usize,
    entradas: u32,
}

impl IoApic {
    fn leer(&self, registro: u32) -> u32 {
        // SEGURIDAD: `base` es la ventana de registros del IOAPIC mapeada sin
        // caché; ÍNDICE y DATO son de 32 bits alineados. Solo se usa con las
        // demás CPU estacionadas (o, en `iniciar`, antes de que nadie más
        // programe este IOAPIC fuera de `cpu::ioapic`, que se leen igual).
        unsafe {
            write_volatile((self.base + DESPLAZ_INDICE) as *mut u32, registro);
            read_volatile((self.base + DESPLAZ_DATO) as *const u32)
        }
    }

    fn escribir(&self, registro: u32, valor: u32) {
        // SEGURIDAD: igual que en `leer`.
        unsafe {
            write_volatile((self.base + DESPLAZ_INDICE) as *mut u32, registro);
            write_volatile((self.base + DESPLAZ_DATO) as *mut u32, valor);
        }
    }
}

/// Copia: por IOAPIC, su ID y sus entradas (baja, alta).
struct Copia {
    ids: Vec<u32>,
    entradas: Vec<Vec<(u32, u32)>>,
}

static IOAPICS: Una<Vec<IoApic>> = Una::new();
static COPIA: Candado<Copia> = Candado::new(Copia { ids: Vec::new(), entradas: Vec::new() });

/// Una pieza que guarda y repone su estado de hardware alrededor de S3.
pub struct Participante {
    pub nombre: &'static str,
    /// Antes de suspender. Un error cancela la suspensión.
    pub antes_de_suspender: fn() -> Result<(), Error>,
    /// Al despertar. Un error es un fallo del núcleo (el hardware quedó a medias).
    pub al_despertar: fn() -> Result<(), Error>,
}

static PARTICIPANTES: Candado<Vec<&'static Participante>> = Candado::new(Vec::new());

/// Registra un participante de la suspensión. Cualquier pieza, en su inicio.
pub fn registrar_participante(participante: &'static Participante) -> Result<(), Error> {
    let mut lista = PARTICIPANTES.lock();
    if lista.iter().any(|p| core::ptr::eq(*p, participante)) {
        return Err(Error::YaExiste);
    }
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    lista.push(participante);
    Ok(())
}

/// Mapea los IOAPIC y reserva la memoria de la copia. Una vez, en `energia::iniciar`.
pub fn iniciar() -> Result<(), Error> {
    if IOAPICS.esta_iniciada() {
        return Ok(());
    }
    let mut ioapics = Vec::new();
    for io in crate::acpi::madt::ioapics() {
        let base = crate::acpi::tablas::mapear(io.direccion, LARGO_VENTANA, Cache::SinCache)?;
        let mut apic = IoApic { base, entradas: 0 };
        apic.entradas = ((apic.leer(REG_VERSION) >> 16) & 0xFF) + 1;
        ioapics.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        ioapics.push(apic);
    }
    let mut ids = Vec::new();
    ids.try_reserve(ioapics.len()).map_err(|_| Error::SinMemoria)?;
    let mut entradas = Vec::new();
    entradas.try_reserve(ioapics.len()).map_err(|_| Error::SinMemoria)?;
    for io in &ioapics {
        let mut lista = Vec::new();
        lista.try_reserve(io.entradas as usize).map_err(|_| Error::SinMemoria)?;
        entradas.push(lista);
    }
    {
        let mut copia = COPIA.lock();
        copia.ids = ids;
        copia.entradas = entradas;
    }
    let _ = IOAPICS.iniciar(ioapics);
    Ok(())
}

/// Copia el estado de los IOAPIC (no pide memoria).
pub fn guardar_ioapics() {
    let Some(ioapics) = IOAPICS.intentar_obtener() else { return };
    let mut copia = COPIA.lock();
    copia.ids.clear();
    for (io, entradas) in ioapics.iter().zip(copia.entradas.iter_mut()) {
        entradas.clear();
        for pin in 0..io.entradas {
            let bajo = io.leer(REG_REDIRECCION + 2 * pin);
            let alto = io.leer(REG_REDIRECCION + 2 * pin + 1);
            entradas.push((bajo, alto));
        }
    }
    for io in ioapics {
        copia.ids.push(io.leer(REG_ID));
    }
}

/// Vuelve a escribir el estado copiado por `guardar_ioapics`.
pub fn restaurar_ioapics() {
    let Some(ioapics) = IOAPICS.intentar_obtener() else { return };
    let copia = COPIA.lock();
    for (i, (io, entradas)) in ioapics.iter().zip(copia.entradas.iter()).enumerate() {
        if let Some(id) = copia.ids.get(i) {
            io.escribir(REG_ID, *id);
        }
        // Primero todas enmascaradas, después cada una con su valor: ninguna
        // línea se abre con un destino a medias.
        for (pin, (bajo, alto)) in entradas.iter().enumerate() {
            let pin = pin as u32;
            io.escribir(REG_REDIRECCION + 2 * pin, bajo | BIT_MASCARA);
            io.escribir(REG_REDIRECCION + 2 * pin + 1, *alto);
            io.escribir(REG_REDIRECCION + 2 * pin, *bajo);
        }
    }
}

/// Corre `antes_de_suspender` de los participantes (en orden inverso). Si uno
/// falla, corre `al_despertar` de los que ya habían guardado y devuelve el
/// nombre del que falló con su error.
pub fn participantes_antes() -> Result<(), (&'static str, Error)> {
    let lista = PARTICIPANTES.lock();
    for (i, p) in lista.iter().enumerate().rev() {
        if let Err(e) = (p.antes_de_suspender)() {
            for ya in &lista[i + 1..] {
                if let Err(e2) = (ya.al_despertar)() {
                    panic!("energía: «{}» no pudo reponer su estado tras cancelar la suspensión: {:?}", ya.nombre, e2);
                }
            }
            return Err((p.nombre, e));
        }
    }
    Ok(())
}

/// Corre `al_despertar` de los participantes, en orden de registro. Un error
/// es un fallo del núcleo: se muestra completo.
pub fn participantes_al_despertar() {
    let lista = PARTICIPANTES.lock();
    for p in lista.iter() {
        if let Err(e) = (p.al_despertar)() {
            panic!("energía: «{}» no pudo reponer su estado al despertar de S3: {:?}", p.nombre, e);
        }
    }
}
