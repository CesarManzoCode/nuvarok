//! Reparto de direcciones a los BAR y a las ventanas de los puentes.
//!
//! Lo que el firmware ya repartió no se mueve. Un BAR sin dirección recibe un
//! hueco en la ventana del puente del que cuelga; si no hay, la ventana se
//! agranda: hacia arriba o hacia abajo sin mover lo que tiene dentro, o, si
//! no tiene nada, se busca entera en otro lugar, subiendo por los puentes
//! hasta la ventana del puente del anfitrión (`_CRS`). Un puente nuevo con
//! ranura de conexión en caliente y sin nada debajo recibe ventanas de reserva.
//!
//! De la ventana del anfitrión se descarta todo lo que algo más usa: el mapa
//! de memoria del firmware, el ECAM, la zona de los APIC y los recursos de los
//! demás aparatos de ACPI. También lo que todavía tiene mapeado el dueño de un
//! aparato que ya se fue.
//!
//! Se usa con la topología tomada, en un hilo (evalúa AML: duerme).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::ecam;
use super::pci::{self, Bar, Direccion, Funcion, Tamano, TipoBar, pcie, reg};
use super::registro::Vista;
use crate::acpi::aml::{self, recursos::Recurso};
use crate::memoria::{PAGINA, alinear_abajo, alinear_arriba};
use crate::sinc::Una;

/// Inicio y último byte.
pub(super) type Rango = (u64, u64);

const MIB: u64 = 1 << 20;
const CUATRO_GIB: u64 = 1 << 32;
/// Reserva de memoria, en cada clase, de una ranura vacía.
const RESERVA_RANURA: u64 = 2 * MIB;
/// IOAPIC, HPET, APIC local y firmware: nunca se reparte.
const ZONA_CHIPSET: Rango = (0xFEC0_0000, 0xFFFF_FFFF);

fn solapan(a: Rango, b: Rango) -> bool {
    a.0 <= b.1 && b.0 <= a.1
}

fn contiene(a: Rango, b: Rango) -> bool {
    a.0 <= b.0 && b.1 <= a.1
}

/// Ventana de un puente (y clase de un BAR).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Clase {
    Memoria,
    Precargable,
    Es,
}

const CLASES: [Clase; 3] = [Clase::Precargable, Clase::Memoria, Clase::Es];

impl Clase {
    pub fn de(bar: &Bar) -> Clase {
        match bar.tipo {
            TipoBar::Es => Clase::Es,
            _ if bar.precargable => Clase::Precargable,
            _ => Clase::Memoria,
        }
    }

    fn grano(self) -> u64 {
        if self == Clase::Es { 0x1000 } else { MIB }
    }

    /// Ventanas en las que puede ir, de la preferida a la otra.
    fn donde(self) -> &'static [Clase] {
        match self {
            Clase::Memoria => &[Clase::Memoria],
            Clase::Precargable => &[Clase::Precargable, Clase::Memoria],
            Clase::Es => &[Clase::Es],
        }
    }

    fn nombre(self) -> &'static str {
        match self {
            Clase::Memoria => "memoria",
            Clase::Precargable => "memoria precargable",
            Clase::Es => "E/S",
        }
    }
}

/// Ventanas de un puente: (base, límite) inclusivos, solo las abiertas.
#[derive(Clone, Copy, Default)]
pub(super) struct Ventanas {
    pub es: Option<Rango>,
    pub memoria: Option<Rango>,
    pub precargable: Option<Rango>,
}

impl Ventanas {
    pub fn de(p: &Funcion) -> Ventanas {
        if !p.es_puente() {
            return Ventanas::default();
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

    pub fn clase(&self, c: Clase) -> Option<Rango> {
        match c {
            Clase::Es => self.es,
            Clase::Memoria => self.memoria,
            Clase::Precargable => self.precargable,
        }
    }

    /// Vuelve a poner las que se movieron a otro lugar. Una que solo creció se
    /// deja: por ella puede estar pasando algo en uso.
    pub fn reponer_movidas(&self, p: &Funcion) {
        let actuales = Ventanas::de(p);
        for c in CLASES {
            if let Some(v) = self.clase(c)
                && !actuales.clase(c).is_some_and(|a| contiene(a, v))
            {
                poner_ventana(p, c, Some(v));
            }
        }
    }

    /// Vuelve a escribir las tres ventanas.
    pub fn reponer(&self, p: &Funcion) {
        for c in CLASES {
            poner_ventana(p, c, self.clase(c));
        }
    }
}

/// La ventana precargable del puente es de 64 bits.
fn precargable_64(p: &Funcion) -> bool {
    p.leer16(reg::PRECARGABLE_BASE) & 0xF == 1
}

/// Escribe una ventana (`None` = cerrada). Primero la cierra, salvo que solo
/// se agrande por un extremo con los mismos bits altos: lo que ya pasa por
/// ella no se corta. Devuelve si quedó como se pidió (un puente puede no
/// tener esa ventana).
fn poner_ventana(p: &Funcion, c: Clase, nueva: Option<Rango>) -> bool {
    let vieja = Ventanas::de(p).clase(c);
    if vieja == nueva {
        return true;
    }
    let crece = matches!((vieja, nueva), (Some(v), Some(n)) if contiene(n, v) && v.0 >> 32 == n.0 >> 32 && v.1 >> 32 == n.1 >> 32);
    let (base, limite) = nueva.unwrap_or((u64::MAX, 0));
    match c {
        Clase::Es => {
            let (b, l) = (((base >> 8) & 0xF0) as u8, ((limite >> 8) & 0xF0) as u8);
            if !crece {
                p.escribir8(reg::ES_LIMITE, 0);
                p.escribir8(reg::ES_BASE, 0xF0);
                if p.leer8(reg::ES_BASE) & 0xF == 1 {
                    p.escribir16(reg::ES_BASE_ALTA, 0);
                    p.escribir16(reg::ES_LIMITE_ALTO, 0);
                }
            }
            p.escribir8(reg::ES_LIMITE, l);
            p.escribir8(reg::ES_BASE, b);
        }
        Clase::Memoria => {
            if !crece {
                p.escribir16(reg::MEMORIA_LIMITE, 0);
                p.escribir16(reg::MEMORIA_BASE, 0xFFF0);
            }
            p.escribir16(reg::MEMORIA_BASE, ((base >> 16) & 0xFFF0) as u16);
            p.escribir16(reg::MEMORIA_LIMITE, ((limite >> 16) & 0xFFF0) as u16);
        }
        Clase::Precargable => {
            if !crece {
                p.escribir16(reg::PRECARGABLE_LIMITE, 0);
                p.escribir16(reg::PRECARGABLE_BASE, 0xFFF0);
                if precargable_64(p) {
                    // Cerrada mientras cambian los bits altos.
                    p.escribir32(reg::PRECARGABLE_LIMITE_ALTO, 0);
                    p.escribir32(reg::PRECARGABLE_BASE_ALTA, if nueva.is_some() { (base >> 32) as u32 } else { u32::MAX });
                    p.escribir32(reg::PRECARGABLE_LIMITE_ALTO, (limite >> 32) as u32);
                }
            }
            p.escribir16(reg::PRECARGABLE_BASE, ((base >> 16) & 0xFFF0) as u16);
            p.escribir16(reg::PRECARGABLE_LIMITE, ((limite >> 16) & 0xFFF0) as u16);
        }
    }
    Ventanas::de(p).clase(c) == nueva
}

/// Primer hueco de `tam` bytes alineado a `alin`, sin pasar de `tope`.
fn hueco(ventanas: &[Rango], ocupado: &[Rango], tam: u64, alin: u64, tope: u64) -> Option<u64> {
    if tam == 0 {
        return None;
    }
    for &(base, limite) in ventanas {
        let limite = limite.min(tope);
        // La dirección 0 quiere decir «sin asignar».
        let Some(mut a) = alinear_arriba(base.max(1), alin) else {
            continue;
        };
        while a <= limite && limite - a >= tam - 1 {
            let fin = a + (tam - 1);
            match ocupado.iter().filter(|&&o| solapan(o, (a, fin))).map(|&(_, o_fin)| o_fin).max() {
                None => return Some(a),
                Some(o_fin) => match o_fin.checked_add(1).and_then(|s| alinear_arriba(s, alin)) {
                    Some(siguiente) => a = siguiente,
                    None => break,
                },
            }
        }
    }
    None
}

fn alineacion_de(bar: &Bar) -> u64 {
    bar.tamano.checked_next_power_of_two().unwrap_or(1 << 63).max(if bar.tipo == TipoBar::Es { 4 } else { PAGINA })
}

fn sin_asignar(b: &Bar) -> bool {
    b.tamano != 0 && b.direccion == 0 && !matches!(b.tipo, TipoBar::Ninguno | TipoBar::Superior)
}

/// Dirección para `bar` en las ventanas que ya tiene el puente `p`, sin
/// cambiar nada. Lo usa la enumeración del arranque.
pub(super) fn lugar_en_ventana(v: Vista<'_>, p: usize, bar: &Bar) -> Option<u64> {
    let r = Reparto::nuevo(v, Some(p), false);
    let clase = Clase::de(bar);
    let ocupado = r.ocupado(Some(p), clase == Clase::Es);
    // Solo un BAR de 64 bits puede quedar sobre los 4 GiB.
    let tope = if bar.tipo == TipoBar::Memoria64 { u64::MAX } else { CUATRO_GIB - 1 };
    let ventanas: Vec<Rango> = clase.donde().iter().filter_map(|&c| r.ventana(p, c)).collect();
    hueco(&ventanas, &ocupado, bar.tamano, alineacion_de(bar), tope)
}

/// Dirección que tiene ahora el registro del BAR.
pub(super) fn leer_direccion_bar(d: Direccion, k: usize, tipo: TipoBar) -> u64 {
    let registro = Funcion::registro_bar(k);
    let bajo = ecam::leer32(d, registro);
    match tipo {
        TipoBar::Es => u64::from(bajo & !0b11),
        TipoBar::Memoria64 => (u64::from(ecam::leer32(d, registro + 4)) << 32) | u64::from(bajo & !0xF),
        _ => u64::from(bajo & !0xF),
    }
}

/// Escribe la dirección del BAR `k`, comprueba que la aceptó y la anota.
pub(super) fn fijar_bar(f: &Funcion, k: usize, direccion: u64) -> bool {
    let Some(&bar) = f.bars().get(k) else { return false };
    pci::escribir_bar(f.direccion, k, &Bar { direccion, ..bar });
    let leida = leer_direccion_bar(f.direccion, k, bar.tipo);
    if leida != direccion {
        crate::error!("pci: {} BAR{}: se escribió {:#x} y se lee {:#x}; queda sin asignar", f.direccion, k, direccion, leida);
        pci::escribir_bar(f.direccion, k, &Bar { direccion: 0, ..bar });
        f.fijar_direccion_bar(k, 0);
        return false;
    }
    f.fijar_direccion_bar(k, direccion);
    true
}

/// Puente cuya ranura admite conexión en caliente.
pub(super) fn es_ranura(f: &Funcion) -> bool {
    use super::ranuras::reg_ranura as r;
    matches!(f.caps.tipo_puerto, 0x4 | 0x6)
        && f.caps.pcie.is_some_and(|o| {
            f.leer16(o + pcie::CAPACIDADES) & r::RANURA_IMPLEMENTADA != 0 && f.leer32(o + r::CAPACIDADES) & r::EN_CALIENTE != 0
        })
}

// --- Puentes del anfitrión -------------------------------------------------------------

/// Lo que un puente del anfitrión manda al bus PCI.
struct RaizPci {
    segmento: u16,
    bus: u8,
    bus_fin: u8,
    memoria: Vec<Rango>,
    es: Vec<Rango>,
}

struct Anfitrion {
    raices: Vec<RaizPci>,
    prohibido: Vec<Rango>,
    prohibido_es: Vec<Rango>,
}

static ANFITRION: Una<Anfitrion> = Una::new();

/// Lee los `_CRS` la primera vez que hacen falta. Evalúa AML: duerme.
fn anfitrion() -> Option<&'static Anfitrion> {
    if !ANFITRION.esta_iniciada() {
        let _ = ANFITRION.iniciar(leer_anfitrion());
    }
    ANFITRION.intentar_obtener()
}

fn recursos_de(ruta: &str) -> Vec<Recurso> {
    let metodo = format!("{}._CRS", ruta);
    let leidos = aml::evaluar(&metodo, &[]).and_then(|v| match v.como_bufer() {
        Some(b) => aml::recursos::decodificar(b),
        None => Ok(Vec::new()),
    });
    match leidos {
        Ok(r) => r,
        Err(e) => {
            crate::aviso!("pci: no se pudo leer {}: {}", metodo, e);
            Vec::new()
        }
    }
}

fn leer_anfitrion() -> Anfitrion {
    let mut raices = Vec::new();
    let puentes = aml::puentes_raiz();
    for p in &puentes {
        let mut r = RaizPci { segmento: p.segmento, bus: p.bus, bus_fin: u8::MAX, memoria: Vec::new(), es: Vec::new() };
        for recurso in recursos_de(&p.ruta) {
            // Bit 0 de las banderas: el puente lo consume él mismo.
            let Recurso::Espacio(e) = recurso else { continue };
            if e.banderas_generales & 1 != 0 || e.largo == 0 {
                continue;
            }
            let Some(fin) = e.minimo.checked_add(e.largo - 1) else { continue };
            if e.tipo_recurso != 2 && e.traduccion != 0 {
                crate::aviso!(
                    "pci: {} traduce la ventana {:#x}..={:#x} (+{:#x}); no se reparte nada en ella",
                    p.ruta,
                    e.minimo,
                    fin,
                    e.traduccion
                );
                continue;
            }
            match e.tipo_recurso {
                0 => r.memoria.push((e.minimo, fin)),
                1 => r.es.push((e.minimo, fin.min(0xFFFF))),
                2 => r.bus_fin = fin.min(255) as u8,
                _ => {}
            }
        }
        crate::info!(
            "pci: {} (buses {:04x}:{:02x}..={:02x}): {} ventanas de memoria y {} de E/S",
            p.ruta,
            r.segmento,
            r.bus,
            r.bus_fin,
            r.memoria.len(),
            r.es.len()
        );
        raices.push(r);
    }

    let mut prohibido: Vec<Rango> = alloc::vec![(0, MIB - 1), ZONA_CHIPSET];
    // Puertos de aparatos de la placa y de ISA.
    let mut prohibido_es: Vec<Rango> = alloc::vec![(0, 0xFFF)];
    if let Some(mapa) = crate::memoria::mapa() {
        prohibido.extend(mapa.regiones().iter().filter(|r| r.paginas != 0).map(|r| (r.inicio, r.fin().saturating_sub(1))));
    }
    prohibido.extend_from_slice(super::iommu::registros_fisicos());
    for r in crate::acpi::otras::regiones_ecam() {
        let inicio = r.base.saturating_add(u64::from(r.bus_inicio) << 20);
        prohibido.push((inicio, r.base.saturating_add(((u64::from(r.bus_fin) + 1) << 20) - 1)));
    }
    let mut rutas: Vec<String> = Vec::new();
    aml::recorrer(|ruta, _| {
        if let Some(aparato) = ruta.strip_suffix("._CRS")
            && !puentes.iter().any(|p| p.ruta == aparato)
        {
            rutas.push(String::from(aparato));
        }
    });
    let mut memoria = |inicio: u64, largo: u64| {
        if largo != 0 {
            prohibido.push((inicio, inicio.saturating_add(largo - 1)));
        }
    };
    for ruta in &rutas {
        for recurso in recursos_de(ruta) {
            match recurso {
                Recurso::Memoria32Fija { base, largo, .. } => memoria(u64::from(base), u64::from(largo)),
                Recurso::Memoria32 { minimo, largo, .. } | Recurso::Memoria24 { minimo, largo, .. } => {
                    memoria(u64::from(minimo), u64::from(largo));
                }
                Recurso::Espacio(e) if e.tipo_recurso == 0 => memoria(e.minimo, e.largo),
                Recurso::Espacio(e) if e.tipo_recurso == 1 && e.largo != 0 => {
                    prohibido_es.push((e.minimo, e.minimo.saturating_add(e.largo - 1)));
                }
                Recurso::Es { minimo, largo, .. } if largo != 0 => {
                    prohibido_es.push((u64::from(minimo), u64::from(minimo) + u64::from(largo) - 1));
                }
                Recurso::EsFija { base, largo } if largo != 0 => {
                    prohibido_es.push((u64::from(base), u64::from(base) + u64::from(largo) - 1));
                }
                _ => {}
            }
        }
    }
    Anfitrion { raices, prohibido, prohibido_es }
}

/// Último bus del puente del anfitrión que lleva al bus `bus`.
pub(super) fn ultimo_bus(segmento: u16, bus: u8) -> u8 {
    let region = ecam::regiones().find(|&(s, i, f)| s == segmento && i <= bus && bus <= f).map_or(bus, |r| r.2);
    let raiz = anfitrion().and_then(|a| {
        // Con varios puentes del anfitrión, el siguiente empieza donde este termina.
        let siguiente = a.raices.iter().filter(|r| r.segmento == segmento && r.bus > bus).map(|r| r.bus - 1).min();
        let propio = a.raices.iter().find(|r| r.segmento == segmento && r.bus <= bus && bus <= r.bus_fin).map(|r| r.bus_fin);
        siguiente.into_iter().chain(propio).min()
    });
    raiz.map_or(region, |b| b.min(region)).max(bus)
}

// --- Reparto ---------------------------------------------------------------------------------

pub(super) struct Reparto<'a> {
    v: Vista<'a>,
    /// Segmento y bus raíz de la rama.
    raiz: Option<(u16, u8)>,
    /// Se reparte también a funciones marcadas en reinicio (las marcó quien llama).
    marcadas: bool,
    /// Rangos ya prometidos que ninguna función tiene anotados todavía.
    pub reservado: Vec<Rango>,
    /// Puentes y funciones a los que se les cambió algo.
    pub tocados: Vec<usize>,
}

impl<'a> Reparto<'a> {
    /// Para repartir debajo de `p`; con `None`, en un bus raíz, que se dice con
    /// `en_raiz`.
    pub fn nuevo(v: Vista<'a>, p: Option<usize>, marcadas: bool) -> Reparto<'a> {
        let mut raiz = None;
        let mut actual = p;
        while let Some(f) = actual.and_then(|i| v.obtener(i)) {
            raiz = Some((f.direccion.segmento, f.direccion.bus));
            actual = f.padre;
        }
        Reparto { v, raiz, marcadas, reservado: Vec::new(), tocados: Vec::new() }
    }

    pub fn en_raiz(mut self, segmento: u16, bus: u8) -> Reparto<'a> {
        self.raiz.get_or_insert((segmento, bus));
        self
    }

    fn tocar(&mut self, i: usize) {
        if !self.tocados.contains(&i) {
            self.tocados.push(i);
        }
    }

    fn ventana(&self, p: usize, c: Clase) -> Option<Rango> {
        Ventanas::de(self.v.obtener(p)?).clase(c)
    }

    /// Lo que cuelga de `p`; de un bus raíz, solo del que se reparte.
    fn hijas(&self, p: Option<usize>) -> Vec<&'a Funcion> {
        self.v
            .hijas(p)
            .filter(|f| p.is_some() || self.raiz == Some((f.direccion.segmento, f.direccion.bus)))
            .collect()
    }

    /// Rangos ocupados en el bus de debajo de `p`.
    fn ocupado(&self, p: Option<usize>, es: bool) -> Vec<Rango> {
        let mut lista = if es { Vec::new() } else { self.reservado.clone() };
        for f in self.v.todas() {
            let ida = f.ida();
            if (ida && !f.estado.lock().bar_viva()) || (!ida && f.padre != p) {
                continue;
            }
            for b in &f.bars()[..f.cantidad_bars()] {
                if b.asignado() && (b.tipo == TipoBar::Es) == es {
                    lista.push((b.direccion, b.direccion.saturating_add(b.tamano - 1)));
                }
            }
            if ida || f.ausente() {
                continue;
            }
            if f.es_puente() {
                let v = Ventanas::de(f);
                if es {
                    lista.extend(v.es);
                } else {
                    lista.extend(v.memoria);
                    lista.extend(v.precargable);
                }
            }
            if !es && f.tipo_cabecera <= 1 && f.virtual_de.is_none() {
                // Una ROM que el firmware dejó encendida: su tamaño no se mide,
                // vale hasta donde permite su alineación (16 MiB como mucho).
                let rom = f.leer32(if f.es_puente() { reg::ROM_PUENTE } else { reg::ROM });
                let base = u64::from(rom & 0xFFFF_F800);
                if rom != u32::MAX && rom & 1 != 0 && base != 0 {
                    lista.push((base, base + (base & base.wrapping_neg()).min(16 * MIB) - 1));
                }
            }
        }
        if p.is_none()
            && let Some(a) = anfitrion()
        {
            lista.extend(if es { &a.prohibido_es } else { &a.prohibido });
        }
        lista
    }

    /// Ventanas del puente del anfitrión de esta rama.
    fn del_anfitrion(&self, es: bool) -> Vec<Rango> {
        let Some((segmento, bus)) = self.raiz else { return Vec::new() };
        let Some(r) = anfitrion().and_then(|a| {
            a.raices.iter().filter(|r| r.segmento == segmento && r.bus <= bus && bus <= r.bus_fin).max_by_key(|r| r.bus)
        }) else {
            return Vec::new();
        };
        if es { r.es.clone() } else { r.memoria.clone() }
    }

    /// Un lugar de `tam` bytes debajo de `p`, agrandando ventanas si hace
    /// falta. `alta`: puede quedar sobre los 4 GiB.
    pub fn conseguir(&mut self, p: Option<usize>, clase: Clase, tam: u64, alin: u64, alta: bool) -> Option<u64> {
        let es = clase == Clase::Es;
        let tope = if es { 0xFFFF } else if alta { u64::MAX } else { CUATRO_GIB - 1 };
        let ocupado = self.ocupado(p, es);
        let Some(i) = p else {
            let mut ventanas = self.del_anfitrion(es);
            // Lo que puede ir arriba deja abajo para los de 32 bits.
            ventanas.sort_unstable_by_key(|v| if alta { u64::MAX - v.0 } else { v.0 });
            return hueco(&ventanas, &ocupado, tam, alin, tope);
        };
        for &c in clase.donde() {
            if let Some(w) = self.ventana(i, c)
                && let Some(d) = hueco(&[w], &ocupado, tam, alin, tope)
            {
                return Some(d);
            }
        }
        clase.donde().iter().find_map(|&c| self.agrandar(i, c, tam, alin, alta, &ocupado))
    }

    /// Agranda (o mueve, si está vacía) la ventana `c` del puente `i` hasta
    /// que quepan `tam` bytes más; devuelve dónde.
    fn agrandar(&mut self, i: usize, c: Clase, tam: u64, alin: u64, alta: bool, ocupado: &[Rango]) -> Option<u64> {
        let f = self.v.obtener(i)?;
        let grano = c.grano();
        let vieja = self.ventana(i, c);
        let alta = alta && c == Clase::Precargable && precargable_64(f);
        if vieja.is_none_or(|w| !ocupado.iter().any(|&o| solapan(o, w))) {
            let minimo = alinear_arriba(tam, grano)?;
            let anterior = vieja.map_or(0, |w| w.1 - w.0 + 1);
            poner_ventana(f, c, None);
            for t in [minimo.max(anterior), minimo] {
                if let Some(d) = self.conseguir(f.padre, c, t, alin.max(grano), alta) {
                    if poner_ventana(f, c, Some((d, d + (t - 1)))) {
                        crate::info!("pci: ventana de {} de {}: {:#x}..={:#x}", c.nombre(), f.direccion, d, d + (t - 1));
                        self.tocar(i);
                        return Some(d);
                    }
                    break;
                }
            }
            poner_ventana(f, c, vieja);
            return None;
        }
        let w = vieja?;
        let tope = if c == Clase::Es { 0xFFFF } else if alta { u64::MAX } else { CUATRO_GIB - 1 };
        let arriba = || {
            let d = alinear_arriba(w.1.checked_add(1)?, alin)?;
            let fin = alinear_arriba(d.checked_add(tam)?, grano)? - 1;
            Some((d, (w.1 + 1, fin)))
        };
        let abajo = || {
            let d = alinear_abajo(w.0.checked_sub(tam)?, alin);
            let inicio = alinear_abajo(d, grano);
            (inicio != 0).then_some((d, (inicio, w.0 - 1)))
        };
        for (d, extra) in [arriba(), abajo()].into_iter().flatten() {
            if extra.1 <= tope && self.extender(i, c, w, extra) {
                return Some(d);
            }
        }
        None
    }

    /// Suma a la ventana `w` del puente `i` el rango `extra`, que la toca por
    /// un extremo. Nada de lo que tiene dentro se mueve ni deja de pasar.
    fn extender(&mut self, i: usize, c: Clase, w: Rango, extra: Rango) -> bool {
        let Some(f) = self.v.obtener(i) else { return false };
        let nueva = (w.0.min(extra.0), w.1.max(extra.1));
        if nueva.0 >> 32 != w.0 >> 32 || nueva.1 >> 32 != w.1 >> 32 {
            // Los bits altos no se cambian de una vez con los bajos.
            return false;
        }
        if !self.disponible(f.padre, c, extra) || !poner_ventana(f, c, Some(nueva)) {
            return false;
        }
        crate::info!("pci: ventana de {} de {} agrandada: {:#x}..={:#x}", c.nombre(), f.direccion, nueva.0, nueva.1);
        self.tocar(i);
        true
    }

    /// `r` está libre y pasa por `p` (agrandando sus ventanas si hace falta).
    pub fn disponible(&mut self, p: Option<usize>, clase: Clase, r: Rango) -> bool {
        let es = clase == Clase::Es;
        if self.ocupado(p, es).iter().any(|&o| solapan(o, r)) {
            return false;
        }
        let Some(i) = p else {
            return self.del_anfitrion(es).iter().any(|&w| contiene(w, r));
        };
        let donde = clase.donde();
        if donde.iter().any(|&c| self.ventana(i, c).is_some_and(|w| contiene(w, r))) {
            return true;
        }
        donde.iter().any(|&c| {
            let Some(w) = self.ventana(i, c) else { return false };
            let grano = c.grano();
            if r.0 >= w.0 && r.1 > w.1 && r.0 <= w.1.saturating_add(1) {
                let Some(fin) = alinear_arriba(r.1, grano) else { return false };
                let fin = if fin == r.1 { r.1 } else { fin - 1 };
                (c == Clase::Precargable || fin < CUATRO_GIB) && self.extender(i, c, w, (w.1 + 1, fin))
            } else if r.0 < w.0 && r.1 <= w.1 && r.1.saturating_add(1) >= w.0 {
                self.extender(i, c, w, (alinear_abajo(r.0, grano), w.0 - 1))
            } else {
                false
            }
        })
    }

    /// Nadie la usa: se le pueden escribir los BAR.
    fn libre(&self, f: &Funcion) -> bool {
        let est = f.estado.lock();
        !est.entregado && !est.retirado && (self.marcadas || !est.reiniciando)
    }

    /// Lo que falta repartir en el bus de debajo de `p`, de la alineación
    /// mayor a la menor: (función, BAR o ventana, tamaño, alineación).
    fn pendientes(&self, p: Option<usize>, clase: Clase) -> Vec<(&'a Funcion, Option<usize>, u64, u64)> {
        let mut lista = Vec::new();
        for f in self.hijas(p) {
            if f.virtual_de.is_some() || !self.libre(f) {
                continue;
            }
            for (k, b) in f.bars().iter().enumerate().take(f.cantidad_bars()) {
                if sin_asignar(b) && Clase::de(b) == clase {
                    lista.push((f, Some(k), b.tamano, alineacion_de(b)));
                }
            }
            if f.es_puente() && self.ventana(f.indice, clase).is_none() {
                let (tam, alin) = self.necesidad(Some(f.indice), clase);
                if tam != 0 {
                    lista.push((f, None, tam, alin));
                }
            }
        }
        lista.sort_by_key(|x| core::cmp::Reverse(x.3));
        lista
    }

    /// Tamaño y alineación de la ventana que pide lo que falta debajo de `p`.
    fn necesidad(&self, p: Option<usize>, clase: Clase) -> (u64, u64) {
        let mut total = 0u64;
        let mut mayor = clase.grano();
        for (_, _, tam, alin) in self.pendientes(p, clase) {
            mayor = mayor.max(alin);
            total = alinear_arriba(total, alin).unwrap_or(u64::MAX / 2).saturating_add(tam);
        }
        if total == 0
            && clase != Clase::Es
            && let Some(f) = p.and_then(|i| self.v.obtener(i))
            // Solo a una ranura que llegó ahora: las del arranque no se tocan.
            && f.indice >= self.v.base
            && es_ranura(f)
            && self.v.hijas(p).next().is_none()
        {
            total = RESERVA_RANURA;
        }
        (alinear_arriba(total, clase.grano()).unwrap_or(0), mayor)
    }

    /// Quita las direcciones que `f`, recién llegada, trae y no sirven donde
    /// está: fuera de la ventana de su puente o encima de algo. Antes que las
    /// de lo que cuelga de ella.
    pub fn revisar_nueva(&mut self, f: &Funcion) {
        for (k, b) in f.bars().iter().enumerate().take(f.cantidad_bars()) {
            if !b.asignado() {
                continue;
            }
            f.fijar_direccion_bar(k, 0);
            let rango = (b.direccion, b.direccion.saturating_add(b.tamano - 1));
            if self.cabe_ya(f.padre, Clase::de(b), rango) {
                f.fijar_direccion_bar(k, b.direccion);
            } else {
                pci::escribir_bar(f.direccion, k, &Bar { direccion: 0, ..*b });
            }
        }
        if !f.es_puente() {
            return;
        }
        for c in CLASES {
            let Some(w) = Ventanas::de(f).clase(c) else { continue };
            poner_ventana(f, c, None);
            if self.cabe_ya(f.padre, c, w) {
                poner_ventana(f, c, Some(w));
            }
        }
    }

    /// `r` está libre debajo de `p` y pasa por sus ventanas como están.
    fn cabe_ya(&self, p: Option<usize>, clase: Clase, r: Rango) -> bool {
        let es = clase == Clase::Es;
        if self.ocupado(p, es).iter().any(|&o| solapan(o, r)) {
            return false;
        }
        match p {
            Some(i) => clase.donde().iter().any(|&c| self.ventana(i, c).is_some_and(|w| contiene(w, r))),
            None => self.del_anfitrion(es).iter().any(|&w| contiene(w, r)),
        }
    }

    /// Reparte todo lo que falta debajo de `p`. Devuelve cuántos BAR de
    /// memoria quedaron sin lugar.
    pub fn repartir(&mut self, p: Option<usize>) -> usize {
        let mut faltan = self.repartir_bus(p);
        for h in self.hijas(p) {
            if h.es_puente() && !h.ausente() {
                faltan += self.repartir(Some(h.indice));
            }
        }
        faltan
    }

    /// Lo mismo, solo para lo que está en el bus de debajo de `p`.
    pub fn repartir_bus(&mut self, p: Option<usize>) -> usize {
        let mut faltan = 0;
        for clase in CLASES {
            if let Some(i) = p {
                // La ventana, de una vez, para todo lo que falta.
                let (tam, alin) = self.necesidad(p, clase);
                if tam != 0 {
                    let ocupado = self.ocupado(p, clase == Clase::Es);
                    let cabe = self.ventana(i, clase).is_some_and(|w| hueco(&[w], &ocupado, tam, alin, u64::MAX).is_some());
                    if !cabe {
                        let _ = self.agrandar(i, clase, tam, alin, true, &ocupado);
                    }
                }
            }
            for (f, bar, tam, alin) in self.pendientes(p, clase) {
                let bars = f.bars();
                let alta = match bar {
                    Some(k) => bars[k].tipo == TipoBar::Memoria64,
                    None => clase == Clase::Precargable && precargable_64(f),
                };
                let lugar = self.conseguir(p, clase, tam, alin, alta);
                match (lugar, bar) {
                    (Some(d), Some(k)) => {
                        // Con el estado tomado: nadie la recibe a medio cambiar.
                        let est = f.estado.lock();
                        if !est.entregado && fijar_bar(f, k, d) {
                            drop(est);
                            self.tocar(f.indice);
                            crate::info!("pci: {} BAR{} asignado en {:#x} ({})", f.direccion, k, d, Tamano(tam));
                        }
                    }
                    (Some(d), None) => {
                        if poner_ventana(f, clase, Some((d, d + (tam - 1)))) {
                            self.tocar(f.indice);
                        }
                    }
                    (None, Some(k)) if clase == Clase::Es => {
                        crate::info!("pci: {} BAR{} de E/S sin lugar; queda sin asignar", f.direccion, k);
                    }
                    (None, Some(k)) => {
                        faltan += 1;
                        crate::aviso!("pci: {} BAR{} ({}) sin lugar; queda sin asignar", f.direccion, k, Tamano(tam));
                    }
                    (None, None) => crate::info!(
                        "pci: sin lugar para la ventana de {} de {} ({})",
                        clase.nombre(),
                        f.direccion,
                        Tamano(tam)
                    ),
                }
            }
        }
        faltan
    }

    /// Quita la dirección a los BAR de la clase de `ejemplo` debajo del puente
    /// `p` y cierra esas ventanas, la suya incluida, para repartir de nuevo.
    pub fn soltar_rama(&mut self, p: usize, clase: Clase) {
        for f in self.v.todas() {
            if f.ida() || f.virtual_de.is_some() || !self.v.desciende(f.indice, p) {
                continue;
            }
            self.tocar(f.indice);
            if f.es_puente() {
                poner_ventana(f, clase, None);
            }
            if f.indice == p {
                continue;
            }
            for (k, b) in f.bars().iter().enumerate().take(f.cantidad_bars()) {
                if b.asignado() && Clase::de(b) == clase {
                    fijar_bar(f, k, 0);
                }
            }
        }
    }
}
