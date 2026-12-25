//! Enumeración del árbol PCI Express.
//!
//! Se recorre cada bus raíz (el primer bus de cada región de la MCFG y el
//! `_BBN` de cada puente raíz del espacio de nombres ACPI) y, desde él, cada
//! puente PCI a PCI hacia abajo. De cada función se leen sus identificadores,
//! capacidades y BAR (medidos con la decodificación apagada).
//!
//! Lo que dejó el firmware se respeta: números de bus, ventanas de los puentes
//! y direcciones de los BAR. Solo se completa lo que falta:
//! - un puente sin números de bus recibe un bus libre dentro del rango de su
//!   padre (si lo hay);
//! - un BAR sin dirección recibe un lugar libre, alineado a su tamaño, dentro
//!   de la ventana del puente del que cuelga. Lo que no entre así (y lo del
//!   bus raíz) lo reparte después `caliente` con el `_CRS` del anfitrión.
//!
//! Lo que se conecta después del arranque lo recorre `enumerar_bajo`: ahí los
//! números de bus los reparte el núcleo.
//!
//! El INTx de cada función se resuelve con el `_PRT` de su bus; si el bus no
//! tiene `_PRT`, se sube por los puentes rotando el pin (`(pin + dispositivo)
//! mod 4`) hasta un bus que lo tenga.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::ecam;
use super::pci::{self, Bar, Direccion, Funcion, Identidad, LineaIntx, Tamano, TipoBar, cap_ext, comando, pcie, reg};
use super::registro::{self, Vista};
use super::reparto::{self, leer_direccion_bar};
use crate::acpi::aml::{self, RutaPci, Valor};
use crate::acpi::{Disparo, Polaridad};

/// Profundidad máxima de puentes (una topología con ciclo no cuelga al núcleo).
const PROFUNDIDAD_MAXIMA: u32 = 32;

/// `EISAID("PNP0A03")` y `EISAID("PNP0A08")`: puente raíz PCI y PCI Express.
const EISA_PUENTE_RAIZ: [u64; 2] = [0x030A_D041, 0x080A_D041];
const TEXTO_PUENTE_RAIZ: [&str; 2] = ["PNP0A03", "PNP0A08"];

/// Bit de `Control del aparato 2` que reenvía funciones ARI.
const REENVIO_ARI: u16 = 1 << 5;

/// Buses de un segmento (bit por bus).
type MapaBuses = [u64; 4];

struct Enumerador {
    funciones: Vec<Funcion>,
    /// Buses ya recorridos.
    visitados: BTreeMap<u16, MapaBuses>,
    /// Buses que algún puente ya tiene en su rango.
    reservados: BTreeMap<u16, MapaBuses>,
    /// Puentes sin números de bus, para la segunda pasada.
    pendientes: Vec<usize>,
    /// `_PRT` ya leídos.
    rutas: BTreeMap<(u16, u8), Vec<RutaPci>>,
}

fn tiene(mapa: &BTreeMap<u16, MapaBuses>, segmento: u16, bus: u8) -> bool {
    mapa.get(&segmento).is_some_and(|m| m[usize::from(bus) / 64] & (1 << (bus % 64)) != 0)
}

fn poner(mapa: &mut BTreeMap<u16, MapaBuses>, segmento: u16, bus: u8) {
    let m = mapa.entry(segmento).or_insert([0; 4]);
    m[usize::from(bus) / 64] |= 1 << (bus % 64);
}

/// Enumera todos los aparatos. Devuelve las funciones en el orden del
/// recorrido (cada puente antes de lo que cuelga de él).
pub(super) fn enumerar() -> Vec<Funcion> {
    let mut e = Enumerador {
        funciones: Vec::new(),
        visitados: BTreeMap::new(),
        reservados: BTreeMap::new(),
        pendientes: Vec::new(),
        rutas: BTreeMap::new(),
    };
    let regiones: Vec<(u16, u8, u8)> = ecam::regiones().collect();
    for &(segmento, inicio, _) in &regiones {
        e.recorrer_bus(segmento, inicio, None, 0);
    }
    for (segmento, bus) in raices_acpi() {
        let cubierto = regiones.iter().any(|&(s, i, f)| s == segmento && i <= bus && bus <= f);
        if !cubierto {
            crate::aviso!(
                "pci: el puente raíz del bus {:04x}:{:02x} no está en ninguna región ECAM de la MCFG; no se recorre",
                segmento,
                bus
            );
            continue;
        }
        e.recorrer_bus(segmento, bus, None, 0);
    }
    e.numerar_pendientes(&regiones);
    e.asignar_bars();
    e.rutear_intx();
    e.funciones
}

impl Enumerador {
    fn recorrer_bus(&mut self, segmento: u16, bus: u8, padre: Option<usize>, profundidad: u32) {
        if profundidad > PROFUNDIDAD_MAXIMA {
            crate::error!(
                "pci: más de {} puentes encadenados al llegar al bus {:04x}:{:02x}; no se sigue",
                PROFUNDIDAD_MAXIMA,
                segmento,
                bus
            );
            return;
        }
        if tiene(&self.visitados, segmento, bus) {
            return;
        }
        poner(&mut self.visitados, segmento, bus);
        poner(&mut self.reservados, segmento, bus);
        if let Err(e) = ecam::mapear_bus(segmento, bus) {
            crate::error!("pci: no se pudo mapear la configuración del bus {:04x}:{:02x}: {:?}", segmento, bus, e);
            return;
        }
        // Con reenvío ARI en el puente, las 256 funciones del aparato 0 ocupan
        // los números de aparato y función del bus: se miran todas.
        let ari = padre.is_some_and(|p| {
            reenvia_ari(&self.funciones[p])
        });
        for dispositivo in 0..32u8 {
            let cero = Direccion::nueva(segmento, bus, dispositivo, 0);
            let presente = existe(cero);
            if !presente && !ari {
                continue;
            }
            let cantidad = if ari || ecam::leer8(cero, reg::TIPO_CABECERA) & 0x80 != 0 { 8 } else { 1 };
            for funcion in 0..cantidad {
                let d = Direccion::nueva(segmento, bus, dispositivo, funcion);
                if existe(d) {
                    self.agregar(d, padre, profundidad);
                }
            }
        }
    }

    fn agregar(&mut self, d: Direccion, padre: Option<usize>, profundidad: u32) {
        let indice = self.funciones.len();
        if self.funciones.try_reserve(1).is_err() {
            crate::error!("pci: sin memoria para registrar {}; se omite", d);
            return;
        }
        let f = leer_funcion(d, padre, indice);
        let es_puente = f.es_puente();
        self.funciones.push(f);
        if !es_puente {
            return;
        }
        let secundario = ecam::leer8(d, reg::BUS_SECUNDARIO);
        let subordinado = ecam::leer8(d, reg::BUS_SUBORDINADO);
        if secundario > d.bus && subordinado >= secundario {
            for b in secundario..=subordinado {
                poner(&mut self.reservados, d.segmento, b);
            }
            self.funciones[indice].fijar_buses(Some((secundario, subordinado)));
            if ecam::mapear_bus(d.segmento, secundario).is_err() {
                crate::aviso!(
                    "pci: el puente {} da al bus {:02x}, fuera de las regiones ECAM; no se recorre",
                    d,
                    secundario
                );
                return;
            }
            self.recorrer_bus(d.segmento, secundario, Some(indice), profundidad + 1);
        } else {
            self.pendientes.push(indice);
        }
    }

    /// Da un bus libre a cada puente que el firmware dejó sin números.
    fn numerar_pendientes(&mut self, regiones: &[(u16, u8, u8)]) {
        while let Some(p) = self.pendientes.pop() {
            let d = self.funciones[p].direccion;
            let (minimo, maximo) = match self.funciones[p].padre {
                Some(q) => match self.funciones[q].buses_puente() {
                    Some((sec, sub)) => (sec, sub),
                    None => continue,
                },
                None => match regiones.iter().find(|&&(s, i, f)| s == d.segmento && i <= d.bus && d.bus <= f) {
                    Some(&(_, i, f)) => (i, f),
                    None => continue,
                },
            };
            let libre = (minimo..=maximo).find(|&b| b > d.bus && !tiene(&self.reservados, d.segmento, b));
            let Some(bus) = libre else {
                crate::aviso!(
                    "pci: el puente {} no tiene números de bus y no queda ninguno libre en {:02x}..={:02x}; lo que cuelga de él no se ve",
                    d,
                    minimo,
                    maximo
                );
                continue;
            };
            let latencia = ecam::leer8(d, reg::BUS_SUBORDINADO + 1);
            ecam::escribir32(
                d,
                reg::BUS_PRIMARIO,
                u32::from(d.bus) | (u32::from(bus) << 8) | (u32::from(bus) << 16) | (u32::from(latencia) << 24),
            );
            if ecam::leer8(d, reg::BUS_SECUNDARIO) != bus {
                crate::error!("pci: el puente {} no aceptó el bus secundario {:02x}", d, bus);
                continue;
            }
            crate::info!("pci: el puente {} no tenía números de bus; recibe el bus {:02x}", d, bus);
            poner(&mut self.reservados, d.segmento, bus);
            self.funciones[p].fijar_buses(Some((bus, bus)));
            let profundidad = self.profundidad(p);
            self.recorrer_bus(d.segmento, bus, Some(p), profundidad + 1);
        }
    }

    fn profundidad(&self, mut i: usize) -> u32 {
        let mut n = 0;
        while let Some(p) = self.funciones[i].padre {
            n += 1;
            i = p;
        }
        n
    }

    /// Asigna los BAR que el firmware dejó sin dirección.
    fn asignar_bars(&mut self) {
        for i in 0..self.funciones.len() {
            for k in 0..self.funciones[i].cantidad_bars() {
                let bar = self.funciones[i].bars()[k];
                if bar.tamano == 0 || bar.direccion != 0 || matches!(bar.tipo, TipoBar::Ninguno | TipoBar::Superior) {
                    continue;
                }
                let d = self.funciones[i].direccion;
                let Some(p) = self.funciones[i].padre else {
                    crate::aviso!(
                        "pci: {} BAR{} ({}) sin dirección en un bus raíz; se reparte después, con la ventana del puente del anfitrión",
                        d,
                        k,
                        Tamano(bar.tamano)
                    );
                    continue;
                };
                match reparto::lugar_en_ventana(Vista { base: 0, nuevas: &self.funciones }, p, &bar) {
                    Some(direccion) => {
                        let nuevo = Bar { direccion, ..bar };
                        pci::escribir_bar(d, k, &nuevo);
                        let leida = leer_direccion_bar(d, k, bar.tipo);
                        if leida != direccion {
                            crate::error!(
                                "pci: {} BAR{}: se escribió {:#x} y se lee {:#x}; queda sin asignar",
                                d,
                                k,
                                direccion,
                                leida
                            );
                            pci::escribir_bar(d, k, &Bar { direccion: 0, ..bar });
                            continue;
                        }
                        self.funciones[i].fijar_direccion_bar(k, direccion);
                        crate::info!("pci: {} BAR{} asignado en {:#x} ({})", d, k, direccion, Tamano(bar.tamano));
                    }
                    None => crate::aviso!(
                        "pci: {} BAR{} ({}) sin dirección y sin lugar en la ventana del puente {}; se intenta después agrandándola",
                        d,
                        k,
                        Tamano(bar.tamano),
                        self.funciones[p].direccion
                    ),
                }
            }
        }
    }

    /// Resuelve la línea del IOAPIC del INTx de cada función.
    fn rutear_intx(&mut self) {
        for i in 0..self.funciones.len() {
            let intx = linea_intx(Vista { base: 0, nuevas: &self.funciones }, i, &mut self.rutas);
            self.funciones[i].intx = intx;
        }
    }
}

/// Con reenvío ARI en el puente, las funciones del aparato 0 usan también los
/// números de aparato.
pub(super) fn reenvia_ari(puente: &Funcion) -> bool {
    puente.caps.pcie.is_some_and(|o| puente.leer16(o + pcie::CONTROL_APARATO_2) & REENVIO_ARI != 0)
}

/// Lee una función: identificadores, capacidades y BAR (medidos).
fn leer_funcion(d: Direccion, padre: Option<usize>, indice: usize) -> Funcion {
    let mut f = Funcion::nueva(d);
    f.fabricante = ecam::leer16(d, reg::FABRICANTE);
    f.aparato = ecam::leer16(d, reg::APARATO);
    f.revision = ecam::leer8(d, reg::REVISION);
    f.interfaz = ecam::leer8(d, reg::INTERFAZ);
    f.subclase = ecam::leer8(d, reg::SUBCLASE);
    f.clase = ecam::leer8(d, reg::CLASE);
    let cabecera = ecam::leer8(d, reg::TIPO_CABECERA);
    f.tipo_cabecera = cabecera & 0x7F;
    f.multifuncion = cabecera & 0x80 != 0;
    f.padre = padre;
    f.caps = pci::leer_capacidades(d);
    f.fijar_bars(pci::medir_bars(d, f.cantidad_bars()));
    if f.tipo_cabecera == 0 {
        f.subsistema_fabricante = ecam::leer16(d, reg::SUBSISTEMA_FABRICANTE);
        f.subsistema = ecam::leer16(d, reg::SUBSISTEMA);
    }
    let pin = ecam::leer8(d, reg::PIN_INTERRUPCION);
    f.pin = if (1..=4).contains(&pin) { pin } else { 0 };
    if !f.es_puente() {
        // Ningún INTx corre hasta que el aparato se entregue: nadie en el
        // núcleo lo atiende y una línea por nivel sin dueño no se apaga.
        f.modificar16(reg::COMANDO, 0, comando::SIN_INTX);
    }
    f.indice = indice;
    f.identidad = Identidad::leer(d);
    f
}

/// Línea del IOAPIC del INTx de la función `i`: el `_PRT` de su bus o, si no
/// tiene, el del primer puente hacia arriba que lo tenga, rotando el pin.
fn linea_intx(v: Vista<'_>, i: usize, rutas: &mut BTreeMap<(u16, u8), Vec<RutaPci>>) -> Option<LineaIntx> {
    let f = v.obtener(i)?;
    if f.pin == 0 {
        return None;
    }
    let segmento = f.direccion.segmento;
    let mut pin = f.pin - 1;
    let mut actual = f;
    let gsi = loop {
        let Direccion { bus, dispositivo, .. } = actual.direccion;
        let del_bus = rutas.entry((segmento, bus)).or_insert_with(|| aml::rutas_pci(segmento, bus));
        if !del_bus.is_empty() {
            break del_bus.iter().find(|r| r.dispositivo == dispositivo && r.pin == pin).map(|r| r.gsi);
        }
        let Some(p) = actual.padre.and_then(|p| v.obtener(p)) else {
            break None;
        };
        pin = (pin + dispositivo) % 4;
        actual = p;
    };
    if gsi.is_none() {
        crate::aviso!(
            "pci: {} usa INT{} pero ningún _PRT lo enruta; queda sin interrupción de línea",
            f.direccion,
            char::from(b'A' + f.pin - 1)
        );
    }
    gsi.map(linea_pci)
}

// --- Después del arranque -----------------------------------------------------------------

/// Espera a que levante el enlace de un puerto nuevo con algo conectado.
const PLAZO_ENLACE_NS: u64 = 1_000_000_000;
/// Espera entre el enlace activo y el primer acceso a lo de abajo (PCIe 6.6.1).
const ESPERA_TRAS_ENLACE_NS: u64 = 100_000_000;
/// Cuánto se espera a que un aparato recién alimentado responda.
pub(super) const PLAZO_RESPUESTA_NS: u64 = 5_000_000_000;
const PASO_NS: u64 = 10_000_000;

/// Espera a que la función 0 del aparato 0 de un bus responda (mientras
/// pide reintento no cuenta como respuesta). Duerme.
pub(super) fn esperar_respuesta(d: Direccion, plazo_ns: u64) -> bool {
    let mut esperado = 0;
    loop {
        if existe(d) {
            return true;
        }
        if esperado >= plazo_ns {
            return false;
        }
        crate::tareas::espera::dormir_ns(PASO_NS);
        esperado += PASO_NS;
    }
}

/// El puerto `f` tiene algo enchufado: espera el enlace y a que responda.
fn esperar_enlace(f: &Funcion, bus: u8) {
    let Some(o) = f.caps.pcie else { return };
    if !matches!(f.caps.tipo_puerto, 0x4 | 0x6) {
        return;
    }
    use super::ranuras::reg_ranura as r;
    if f.leer32(o + pcie::CAP_ENLACE) & r::INFORMA_ENLACE != 0 {
        let con_ranura = f.leer16(o + pcie::CAPACIDADES) & r::RANURA_IMPLEMENTADA != 0;
        if con_ranura && f.leer16(o + r::ESTADO) & r::HAY_TARJETA == 0 {
            return;
        }
        let mut esperado = 0;
        while f.leer16(o + pcie::ESTADO_ENLACE) & r::ENLACE_ACTIVO == 0 {
            if esperado >= PLAZO_ENLACE_NS {
                return;
            }
            crate::tareas::espera::dormir_ns(PASO_NS);
            esperado += PASO_NS;
        }
    }
    crate::tareas::espera::dormir_ns(ESPERA_TRAS_ENLACE_NS);
    if ecam::mapear_bus(f.direccion.segmento, bus).is_ok() {
        esperar_respuesta(Direccion::nueva(f.direccion.segmento, bus, 0, 0), PLAZO_ENLACE_NS);
    }
}

/// Lo que se va encontrando debajo de un puente ya publicado.
struct Tardia {
    base: usize,
    nuevas: Vec<Funcion>,
}

/// Recorre el bus `bus`, que cuelga de `padre`, y todo lo que haya debajo;
/// devuelve las funciones que no están en el registro, con los índices que
/// les tocan al publicarlas. `libres` son los números de bus que se pueden
/// repartir a los puentes nuevos. Duerme.
pub(super) fn enumerar_bajo(segmento: u16, bus: u8, padre: Option<usize>, libres: (u16, u16)) -> Vec<Funcion> {
    let mut t = Tardia { base: registro::publicadas(), nuevas: Vec::new() };
    preparar_ari(padre, segmento, bus);
    t.recorrer(segmento, bus, padre, libres, 0);
    let mut rutas = BTreeMap::new();
    for k in 0..t.nuevas.len() {
        let intx = linea_intx(Vista { base: t.base, nuevas: &t.nuevas }, t.base + k, &mut rutas);
        t.nuevas[k].intx = intx;
    }
    t.nuevas
}

/// En el bus `bus` hay algún puente que no está en el registro.
pub(super) fn hay_puente_nuevo(segmento: u16, bus: u8) -> bool {
    ecam::mapear_bus(segmento, bus).is_ok()
        && (0..32).any(|a| {
            (0..8).any(|f| {
                let d = Direccion::nueva(segmento, bus, a, f);
                (f == 0 || ecam::leer8(Direccion::nueva(segmento, bus, a, 0), reg::TIPO_CABECERA) & 0x80 != 0)
                    && existe(d)
                    && registro::en(d).is_none()
                    && ecam::leer8(d, reg::TIPO_CABECERA) & 0x7F == 1
            })
        })
}

/// Reenvío ARI del puerto según lo que tiene enchufado: solo si el puerto lo
/// admite y el aparato tiene la capacidad. Con algo ya publicado no se toca.
fn preparar_ari(padre: Option<usize>, segmento: u16, bus: u8) {
    const ADMITE_ARI: u32 = 1 << 5;
    let Some(p) = padre.and_then(registro::funcion) else { return };
    let Some(o) = p.caps.pcie else { return };
    if !matches!(p.caps.tipo_puerto, 0x4 | 0x6) || super::funciones().any(|f| f.padre == padre) {
        return;
    }
    let mut con_ari = false;
    pci::recorrer_extendidas(Direccion::nueva(segmento, bus, 0, 0), |id, _| con_ari |= id == cap_ext::ARI);
    if con_ari && p.leer32(o + pcie::CAP_APARATO_2) & ADMITE_ARI != 0 {
        p.modificar16(o + pcie::CONTROL_APARATO_2, 0, REENVIO_ARI);
    } else {
        p.modificar16(o + pcie::CONTROL_APARATO_2, REENVIO_ARI, 0);
    }
}

impl Tardia {
    /// Devuelve el último bus usado.
    fn recorrer(&mut self, segmento: u16, bus: u8, padre: Option<usize>, libres: (u16, u16), profundidad: u32) -> u8 {
        if profundidad > PROFUNDIDAD_MAXIMA {
            crate::error!("pci: más de {} puentes encadenados en el bus {:04x}:{:02x}; no se sigue", PROFUNDIDAD_MAXIMA, segmento, bus);
            return bus;
        }
        if let Err(e) = ecam::mapear_bus(segmento, bus) {
            crate::error!("pci: no se pudo mapear la configuración del bus {:04x}:{:02x}: {:?}", segmento, bus, e);
            return bus;
        }
        let vista = Vista { base: self.base, nuevas: &self.nuevas };
        let ari = padre.and_then(|p| vista.obtener(p)).is_some_and(reenvia_ari);
        let mut puentes: Vec<usize> = Vec::new();
        for dispositivo in 0..32u8 {
            let cero = Direccion::nueva(segmento, bus, dispositivo, 0);
            if !existe(cero) && !ari {
                continue;
            }
            let cantidad = if ari || ecam::leer8(cero, reg::TIPO_CABECERA) & 0x80 != 0 { 8 } else { 1 };
            for funcion in 0..cantidad {
                let d = Direccion::nueva(segmento, bus, dispositivo, funcion);
                if !existe(d) || registro::en(d).is_some() {
                    continue;
                }
                let indice = self.base + self.nuevas.len();
                if self.nuevas.try_reserve(1).is_err() {
                    crate::error!("pci: sin memoria para registrar {}; se omite", d);
                    continue;
                }
                let f = leer_funcion(d, padre, indice);
                if f.es_puente() {
                    puentes.push(indice);
                }
                self.nuevas.push(f);
            }
        }
        // Primero los puentes sin ranura, que usan lo justo; las ranuras se
        // reparten lo que queda, para lo que se les conecte.
        let (ranuras, fijos): (Vec<usize>, Vec<usize>) =
            puentes.into_iter().partition(|&i| reparto::es_ranura(&self.nuevas[i - self.base]));
        let (mut siguiente, fin) = libres;
        for i in fijos {
            if let Some(ultimo) = self.numerar(i, siguiente, fin, false, profundidad) {
                siguiente = u16::from(ultimo) + 1;
            }
        }
        let mut quedan = ranuras.len() as u16;
        for i in ranuras {
            let cada = (fin + 1).saturating_sub(siguiente) / quedan.max(1);
            quedan -= 1;
            if cada == 0 {
                crate::aviso!("pci: no quedan números de bus para la ranura {}", self.nuevas[i - self.base].direccion);
                continue;
            }
            if self.numerar(i, siguiente, siguiente + cada.saturating_sub(1), true, profundidad).is_some() {
                siguiente += cada;
            }
        }
        siguiente.saturating_sub(1).max(u16::from(bus)) as u8
    }

    /// Da al puente `i` los buses `desde..=hasta` y recorre lo de debajo. Sin
    /// `entero` le deja solo los que usó. Devuelve el último.
    fn numerar(&mut self, i: usize, desde: u16, hasta: u16, entero: bool, profundidad: u32) -> Option<u8> {
        let d = self.nuevas[i - self.base].direccion;
        if desde > hasta {
            crate::aviso!("pci: no quedan números de bus para el puente {}; lo que cuelga de él no se ve", d);
            return None;
        }
        let (Ok(secundario), Ok(ultimo)) = (u8::try_from(desde), u8::try_from(hasta)) else { return None };
        if !escribir_buses(&self.nuevas[i - self.base], secundario, ultimo) {
            return None;
        }
        let f = &self.nuevas[i - self.base];
        f.modificar16(reg::COMANDO, 0, comando::ES | comando::MEMORIA | comando::BUS_MAESTRO);
        esperar_enlace(f, secundario);
        let usado = self.recorrer(d.segmento, secundario, Some(i), (desde + 1, hasta), profundidad + 1);
        if entero {
            return Some(ultimo);
        }
        if usado != ultimo {
            escribir_buses(&self.nuevas[i - self.base], secundario, usado);
        }
        Some(usado)
    }
}

/// Escribe los números de bus de un puente y los anota. `false` si no los toma.
pub(super) fn escribir_buses(f: &Funcion, secundario: u8, subordinado: u8) -> bool {
    let latencia = f.leer8(reg::BUS_SUBORDINADO + 1);
    f.escribir32(
        reg::BUS_PRIMARIO,
        u32::from(f.direccion.bus) | (u32::from(secundario) << 8) | (u32::from(subordinado) << 16) | (u32::from(latencia) << 24),
    );
    if (f.leer8(reg::BUS_SECUNDARIO), f.leer8(reg::BUS_SUBORDINADO)) != (secundario, subordinado) {
        crate::error!("pci: el puente {} no aceptó los buses {:02x}..={:02x}", f.direccion, secundario, subordinado);
        return false;
    }
    f.fijar_buses(Some((secundario, subordinado)));
    true
}

/// La función existe si su identificador de fabricante no es todo unos ni
/// cero; 0x0001 es un aparato que todavía pide reintento.
pub(super) fn existe(d: Direccion) -> bool {
    !matches!(ecam::leer16(d, reg::FABRICANTE), 0xFFFF | 0x0000 | 0x0001)
}

/// GSI, disparo y polaridad de una entrada del `_PRT`. Un número menor que 16
/// es una IRQ de ISA que dio un aparato de enlace: se le aplican las
/// sobrescrituras de la MADT; lo que no dicen sigue la convención de PCI
/// (nivel, activa baja).
fn linea_pci(crudo: u32) -> LineaIntx {
    let mut linea = LineaIntx { gsi: crudo, nivel: true, baja: true };
    if crudo < 16 {
        let irq = crudo as u8;
        if let Some(s) = crate::acpi::madt::sobrescrituras().find(|s| s.bus == 0 && s.irq_origen == irq) {
            linea.gsi = s.gsi;
            linea.nivel = s.disparo != Disparo::Flanco;
            linea.baja = s.polaridad != Polaridad::Alta;
        }
    }
    linea
}

/// Segmento y primer bus de cada puente raíz del espacio de nombres ACPI.
fn raices_acpi() -> Vec<(u16, u8)> {
    let mut aparatos: Vec<String> = Vec::new();
    aml::recorrer(|ruta, tipo| {
        if tipo == aml::TipoObjeto::Dispositivo && aparatos.try_reserve(1).is_ok() {
            aparatos.push(String::from(ruta));
        }
    });
    let mut raices = Vec::new();
    for ruta in &aparatos {
        if !es_puente_raiz(ruta) {
            continue;
        }
        let segmento = entero(&format!("{}._SEG", ruta)).map_or(0, |s| (s & 0xFFFF) as u16);
        let bus = match entero(&format!("{}._BBN", ruta)) {
            Some(b) => (b & 0xFF) as u8,
            None => bus_de_crs(ruta).unwrap_or(0),
        };
        if !raices.contains(&(segmento, bus)) && raices.try_reserve(1).is_ok() {
            raices.push((segmento, bus));
        }
    }
    raices
}

fn entero(ruta: &str) -> Option<u64> {
    aml::evaluar(ruta, &[]).ok().and_then(|v| v.como_entero())
}

fn es_id_puente_raiz(v: &Valor) -> bool {
    match v {
        Valor::Entero(e) => EISA_PUENTE_RAIZ.contains(&(e & 0xFFFF_FFFF)),
        Valor::Cadena(s) => TEXTO_PUENTE_RAIZ.contains(&s.as_str()),
        Valor::Paquete(p) => p.iter().any(es_id_puente_raiz),
        _ => false,
    }
}

fn es_puente_raiz(ruta: &str) -> bool {
    ["_HID", "_CID"]
        .iter()
        .any(|nombre| aml::evaluar(&format!("{}.{}", ruta, nombre), &[]).is_ok_and(|v| es_id_puente_raiz(&v)))
}

/// Primer bus del rango de buses del `_CRS` de un puente raíz.
fn bus_de_crs(ruta: &str) -> Option<u8> {
    let crs = aml::evaluar(&format!("{}._CRS", ruta), &[]).ok()?;
    let bytes = crs.como_bufer()?;
    let recursos = aml::recursos::decodificar(bytes).ok()?;
    recursos.iter().find_map(|r| match r {
        aml::recursos::Recurso::Espacio(e) if e.tipo_recurso == 2 => Some((e.minimo & 0xFF) as u8),
        _ => None,
    })
}
