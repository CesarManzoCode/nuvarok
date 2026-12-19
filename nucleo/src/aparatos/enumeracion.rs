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
//!   de la ventana del puente del que cuelga. En el bus raíz no se asigna: la
//!   ventana del puente del anfitrión no se conoce sin su `_CRS`.
//!
//! El INTx de cada función se resuelve con el `_PRT` de su bus; si el bus no
//! tiene `_PRT`, se sube por los puentes rotando el pin (`(pin + dispositivo)
//! mod 4`) hasta un bus que lo tenga.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::ecam;
use super::pci::{self, Bar, Direccion, Funcion, LineaIntx, Tamano, TipoBar, comando, pcie, reg};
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
            let puente = &self.funciones[p];
            puente.caps.pcie.is_some_and(|o| puente.leer16(o + pcie::CONTROL_APARATO_2) & REENVIO_ARI != 0)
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
        f.bars = pci::medir_bars(d, f.cantidad_bars());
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
        let indice = self.funciones.len();
        if self.funciones.try_reserve(1).is_err() {
            crate::error!("pci: sin memoria para registrar {}; se omite", d);
            return;
        }
        let es_puente = f.es_puente();
        self.funciones.push(f);
        if let Some(p) = padre {
            self.funciones[p].con_hijos = true;
        }
        if !es_puente {
            return;
        }
        let secundario = ecam::leer8(d, reg::BUS_SECUNDARIO);
        let subordinado = ecam::leer8(d, reg::BUS_SUBORDINADO);
        if secundario > d.bus && subordinado >= secundario {
            for b in secundario..=subordinado {
                poner(&mut self.reservados, d.segmento, b);
            }
            self.funciones[indice].buses_puente = Some((secundario, subordinado));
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
                Some(q) => match self.funciones[q].buses_puente {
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
            self.funciones[p].buses_puente = Some((bus, bus));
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
                let bar = self.funciones[i].bars[k];
                if bar.tamano == 0 || bar.direccion != 0 || matches!(bar.tipo, TipoBar::Ninguno | TipoBar::Superior) {
                    continue;
                }
                let d = self.funciones[i].direccion;
                let Some(p) = self.funciones[i].padre else {
                    crate::aviso!(
                        "pci: {} BAR{} ({}) sin dirección en un bus raíz; la ventana del puente del anfitrión no se conoce y queda sin asignar",
                        d,
                        k,
                        Tamano(bar.tamano)
                    );
                    continue;
                };
                match self.lugar_para(p, &bar) {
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
                        self.funciones[i].bars[k].direccion = direccion;
                        crate::info!("pci: {} BAR{} asignado en {:#x} ({})", d, k, direccion, Tamano(bar.tamano));
                    }
                    None => crate::aviso!(
                        "pci: {} BAR{} ({}) sin dirección y sin lugar en la ventana del puente {}; queda sin asignar",
                        d,
                        k,
                        Tamano(bar.tamano),
                        self.funciones[p].direccion
                    ),
                }
            }
        }
    }

    /// Dirección libre, alineada al tamaño, para `bar` en las ventanas del
    /// puente `p`.
    fn lugar_para(&self, p: usize, bar: &Bar) -> Option<u64> {
        let ventanas = Ventanas::de(&self.funciones[p]);
        let es = bar.tipo == TipoBar::Es;
        let mut candidatas: Vec<(u64, u64)> = Vec::new();
        if es {
            candidatas.extend(ventanas.es);
        } else {
            if bar.precargable {
                candidatas.extend(ventanas.precargable);
            }
            candidatas.extend(ventanas.memoria);
        }
        // Solo un BAR de 64 bits puede quedar sobre los 4 GiB.
        let limite_tipo = if bar.tipo == TipoBar::Memoria64 { u64::MAX } else { 0xFFFF_FFFF };
        // Lo ocupado en el bus secundario del puente: BAR de sus funciones y
        // ventanas de los puentes que cuelgan de él.
        let mut ocupado: Vec<(u64, u64)> = Vec::new();
        for f in self.funciones.iter().filter(|f| f.padre == Some(p)) {
            for b in &f.bars[..f.cantidad_bars()] {
                if b.asignado() && (b.tipo == TipoBar::Es) == es {
                    ocupado.push((b.direccion, b.direccion + (b.tamano - 1)));
                }
            }
            if f.es_puente() {
                let v = Ventanas::de(f);
                if es {
                    ocupado.extend(v.es);
                } else {
                    ocupado.extend(v.memoria);
                    ocupado.extend(v.precargable);
                }
            }
        }
        let tamano = bar.tamano;
        let alineacion = tamano.next_power_of_two().max(if es { 4 } else { 4096 });
        for (base, limite) in candidatas {
            let limite = limite.min(limite_tipo);
            let Some(mut a) = crate::memoria::alinear_arriba(base, alineacion) else {
                continue;
            };
            while a <= limite && limite - a >= tamano - 1 {
                let fin = a + (tamano - 1);
                match ocupado.iter().filter(|&&(o_ini, o_fin)| o_ini <= fin && a <= o_fin).map(|&(_, o_fin)| o_fin).max() {
                    None => return Some(a),
                    Some(o_fin) => match o_fin.checked_add(1).and_then(|s| crate::memoria::alinear_arriba(s, alineacion)) {
                        Some(siguiente) => a = siguiente,
                        None => break,
                    },
                }
            }
        }
        None
    }

    /// Resuelve la línea del IOAPIC del INTx de cada función.
    fn rutear_intx(&mut self) {
        for i in 0..self.funciones.len() {
            let f = &self.funciones[i];
            if f.pin == 0 {
                continue;
            }
            let segmento = f.direccion.segmento;
            let mut pin = f.pin - 1;
            let mut dispositivo = f.direccion.dispositivo;
            let mut bus = f.direccion.bus;
            let mut actual = i;
            let gsi = loop {
                let rutas = self
                    .rutas
                    .entry((segmento, bus))
                    .or_insert_with(|| aml::rutas_pci(segmento, bus));
                if !rutas.is_empty() {
                    break rutas.iter().find(|r| r.dispositivo == dispositivo && r.pin == pin).map(|r| r.gsi);
                }
                let Some(p) = self.funciones[actual].padre else {
                    break None;
                };
                pin = (pin + dispositivo) % 4;
                dispositivo = self.funciones[p].direccion.dispositivo;
                bus = self.funciones[p].direccion.bus;
                actual = p;
            };
            match gsi {
                Some(crudo) => self.funciones[i].intx = Some(linea_pci(crudo)),
                None => crate::aviso!(
                    "pci: {} usa INT{} pero ningún _PRT lo enruta; queda sin interrupción de línea",
                    self.funciones[i].direccion,
                    char::from(b'A' + self.funciones[i].pin - 1)
                ),
            }
        }
    }
}

/// La función existe si su identificador de fabricante no es todo unos ni cero.
fn existe(d: Direccion) -> bool {
    let fabricante = ecam::leer16(d, reg::FABRICANTE);
    fabricante != 0xFFFF && fabricante != 0
}

fn leer_direccion_bar(d: Direccion, k: usize, tipo: TipoBar) -> u64 {
    let registro = Funcion::registro_bar(k);
    let bajo = ecam::leer32(d, registro);
    match tipo {
        TipoBar::Es => u64::from(bajo & !0b11),
        TipoBar::Memoria64 => (u64::from(ecam::leer32(d, registro + 4)) << 32) | u64::from(bajo & !0xF),
        _ => u64::from(bajo & !0xF),
    }
}

/// Ventanas de un puente: (base, límite) inclusivos, solo las abiertas.
struct Ventanas {
    es: Option<(u64, u64)>,
    memoria: Option<(u64, u64)>,
    precargable: Option<(u64, u64)>,
}

impl Ventanas {
    fn de(p: &Funcion) -> Ventanas {
        if !p.es_puente() {
            return Ventanas { es: None, memoria: None, precargable: None };
        }
        let abierta = |base: u64, limite: u64| if base <= limite { Some((base, limite)) } else { None };

        let es_base = p.leer8(reg::ES_BASE);
        let es_limite = p.leer8(reg::ES_LIMITE);
        let es_32 = es_base & 0xF == 1;
        let (alta_base, alta_limite) = if es_32 {
            (u64::from(p.leer16(reg::ES_BASE_ALTA)) << 16, u64::from(p.leer16(reg::ES_LIMITE_ALTO)) << 16)
        } else {
            (0, 0)
        };
        let es = if es_base == 0 && es_limite == 0 {
            None
        } else {
            abierta(alta_base | (u64::from(es_base & 0xF0) << 8), alta_limite | (u64::from(es_limite & 0xF0) << 8) | 0xFFF)
        };

        let m_base = u64::from(p.leer16(reg::MEMORIA_BASE) & 0xFFF0) << 16;
        let m_limite = (u64::from(p.leer16(reg::MEMORIA_LIMITE) & 0xFFF0) << 16) | 0xF_FFFF;
        let memoria = abierta(m_base, m_limite);

        let pb = p.leer16(reg::PRECARGABLE_BASE);
        let pl = p.leer16(reg::PRECARGABLE_LIMITE);
        let p64 = pb & 0xF == 1;
        let (pba, pla) = if p64 {
            (u64::from(p.leer32(reg::PRECARGABLE_BASE_ALTA)) << 32, u64::from(p.leer32(reg::PRECARGABLE_LIMITE_ALTO)) << 32)
        } else {
            (0, 0)
        };
        let precargable = abierta(pba | (u64::from(pb & 0xFFF0) << 16), pla | (u64::from(pl & 0xFFF0) << 16) | 0xF_FFFF);

        Ventanas { es, memoria, precargable }
    }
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
