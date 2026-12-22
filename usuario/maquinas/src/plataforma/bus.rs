//! El bus de la PC virtual: qué aparato atiende cada rango de MMIO y de
//! puertos. Lo que nadie atiende se lee como todos unos y las escrituras se
//! pierden, como en una placa.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::sinc::Mutex;

use crate::interfaz::{AparatoVirtual, Bus, EspacioBus};

/// Rangos por dirección inicial: (largo, aparato).
type Rangos = BTreeMap<u64, (u64, Arc<dyn AparatoVirtual>)>;

#[derive(Default)]
pub struct BusVirtual {
    mmio: Mutex<Rangos>,
    puertos: Mutex<Rangos>,
    sin_aparato: AtomicU64,
}

impl BusVirtual {
    fn rangos(&self, espacio: EspacioBus) -> &Mutex<Rangos> {
        match espacio {
            EspacioBus::Mmio => &self.mmio,
            EspacioBus::Puertos => &self.puertos,
        }
    }

    /// El rango que contiene `direccion`. Se devuelve con el candado suelto: el
    /// aparato puede mover rangos (los BAR) mientras atiende.
    fn buscar(&self, espacio: EspacioBus, direccion: u64) -> Option<(u64, u64, Arc<dyn AparatoVirtual>)> {
        let rangos = self.rangos(espacio).tomar();
        let (&base, (largo, aparato)) = rangos.range(..=direccion).next_back()?;
        (direccion - base < *largo).then(|| (base, *largo, aparato.clone()))
    }

    /// Hay algo registrado que empieza en `base`.
    pub fn hay(&self, espacio: EspacioBus, base: u64) -> bool {
        self.buscar(espacio, base).is_some()
    }

    /// Accesos que no atendió nadie (para el volcado).
    pub fn accesos_sin_aparato(&self) -> u64 {
        self.sin_aparato.load(Ordering::Relaxed)
    }

    fn partido(&self, espacio: EspacioBus, direccion: u64, i: usize) -> Option<(u64, Arc<dyn AparatoVirtual>)> {
        let d = direccion.checked_add(i as u64)?;
        let (base, _, aparato) = self.buscar(espacio, d)?;
        Some((d - base, aparato))
    }

    /// Lectura de `datos.len()` bytes (1, 2, 4 u 8). Una que no cabe en un solo
    /// rango se parte byte a byte.
    pub fn leer(&self, espacio: EspacioBus, direccion: u64, datos: &mut [u8]) {
        if let Some((base, largo, aparato)) = self.buscar(espacio, direccion)
            && direccion - base + datos.len() as u64 <= largo
        {
            aparato.leer(direccion - base, datos);
            return;
        }
        datos.fill(0xFF);
        let mut alguno = false;
        for (i, byte) in datos.iter_mut().enumerate() {
            if let Some((d, aparato)) = self.partido(espacio, direccion, i) {
                aparato.leer(d, core::slice::from_mut(byte));
                alguno = true;
            }
        }
        if !alguno {
            self.sin_aparato.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn escribir(&self, espacio: EspacioBus, direccion: u64, datos: &[u8]) {
        if let Some((base, largo, aparato)) = self.buscar(espacio, direccion)
            && direccion - base + datos.len() as u64 <= largo
        {
            aparato.escribir(direccion - base, datos);
            return;
        }
        let mut alguno = false;
        for (i, byte) in datos.iter().enumerate() {
            if let Some((d, aparato)) = self.partido(espacio, direccion, i) {
                aparato.escribir(d, core::slice::from_ref(byte));
                alguno = true;
            }
        }
        if !alguno {
            self.sin_aparato.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn todos(&self) -> Vec<Arc<dyn AparatoVirtual>> {
        let mut todos: Vec<_> = self.mmio.tomar().values().map(|(_, a)| a.clone()).collect();
        todos.extend(self.puertos.tomar().values().map(|(_, a)| a.clone()));
        todos
    }

    /// RESET de la placa: cada aparato vuelve a su estado de encendido.
    pub fn reiniciar_aparatos(&self) {
        for aparato in self.todos() {
            aparato.reiniciar();
        }
    }

    /// Suelta todos los aparatos (los que guardan el bus formarían un ciclo).
    pub fn vaciar(&self) {
        let mmio = core::mem::take(&mut *self.mmio.tomar());
        let puertos = core::mem::take(&mut *self.puertos.tomar());
        drop((mmio, puertos));
    }
}

impl Bus for BusVirtual {
    fn agregar(&self, espacio: EspacioBus, base: u64, largo: u64, aparato: Arc<dyn AparatoVirtual>) -> bool {
        let Some(fin) = base.checked_add(largo) else {
            return false;
        };
        if largo == 0 || (espacio == EspacioBus::Puertos && fin > 0x1_0000) {
            return false;
        }
        let mut rangos = self.rangos(espacio).tomar();
        let pisa = rangos.range(..fin).next_back().is_some_and(|(&b, (l, _))| b + l > base);
        if pisa {
            return false;
        }
        rangos.insert(base, (largo, aparato));
        true
    }

    fn quitar(&self, espacio: EspacioBus, base: u64) -> bool {
        let quitado = self.rangos(espacio).tomar().remove(&base);
        quitado.is_some()
    }
}

/// Un aparato de puertos de un byte: los accesos más anchos se parten en bytes
/// en puertos seguidos, como en el bus ISA.
pub trait Isa: Send + Sync + 'static {
    fn leer_puerto(&self, puerto: u16) -> u8;
    fn escribir_puerto(&self, puerto: u16, valor: u8);
    fn reiniciar_isa(&self) {}
}

/// Un rango de puertos de un aparato `Isa` que empieza en `base`.
struct RangoIsa<T: Isa> {
    aparato: Arc<T>,
    base: u16,
    nombre: &'static str,
}

impl<T: Isa> AparatoVirtual for RangoIsa<T> {
    fn nombre(&self) -> &str {
        self.nombre
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        for (i, byte) in datos.iter_mut().enumerate() {
            *byte = self.aparato.leer_puerto(self.base.wrapping_add((desplazamiento as usize + i) as u16));
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        for (i, byte) in datos.iter().enumerate() {
            self.aparato.escribir_puerto(self.base.wrapping_add((desplazamiento as usize + i) as u16), *byte);
        }
    }

    fn reiniciar(&self) {
        self.aparato.reiniciar_isa();
    }
}

/// Registra `[base, base + largo)` de puertos para `aparato`.
pub fn agregar_isa<T: Isa>(bus: &BusVirtual, nombre: &'static str, base: u16, largo: u64, aparato: &Arc<T>) -> bool {
    bus.agregar(EspacioBus::Puertos, u64::from(base), largo, Arc::new(RangoIsa { aparato: aparato.clone(), base, nombre }))
}
