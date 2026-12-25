//! Nodos de memoria (NUMA): qué memoria y qué procesadores están juntos, a qué
//! distancia queda cada nodo de los demás, y la política con que un hilo o un
//! objeto de memoria elige de dónde sale su memoria.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 5.
//!
//! # De dónde sale
//! - **SRAT**: a qué dominio de proximidad pertenece cada rango de memoria y
//!   cada ID del APIC. Los dominios se numeran aquí de 0 en adelante (nodos).
//! - **SLIT**: distancia entre dominios (10 = el propio). Sin ella, o si es
//!   absurda, se deducen de las latencias de la **HMAT**; sin ninguna, 10 y 20.
//! - **HMAT**: latencia y ancho de banda de cada iniciador a cada memoria.
//! - **MSCT**: cuántos dominios y cuánta memoria puede llegar a haber.
//!
//! # Costo en una máquina de un nodo
//! `varios()` es una lectura; mientras sea falso, todo es del nodo 0 y ninguna
//! otra función de aquí se consulta en los caminos de memoria.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::{EscrituraUnica, PAGINA, fisica};
use crate::acpi::tablas::{leer_u8, leer_u16, leer_u32, leer_u64, tabla};
use crate::cpu::percpu::MAX_CPUS;

/// Máximo de nodos. Los 56 bits bajos de una `Politica` son la máscara de nodos.
pub const MAX_NODOS: usize = 56;
/// Máximo de rangos de memoria de la SRAT, ya fusionados.
const MAX_RANGOS: usize = 256;
/// Distancia de un nodo a sí mismo (la fija ACPI).
pub const DISTANCIA_PROPIA: u8 = 10;
/// Distancia supuesta entre dos nodos de los que nadie dice nada.
const DISTANCIA_SUPUESTA: u8 = 20;

#[derive(Clone, Copy)]
struct Rango {
    /// Primer marco y el que sigue al último.
    desde: u64,
    hasta: u64,
    nodo: u8,
}

struct Tabla {
    /// Dominio de proximidad de cada nodo.
    dominios: [u32; MAX_NODOS],
    cantidad: usize,
    rangos: [Rango; MAX_RANGOS],
    cantidad_rangos: usize,
    distancias: [[u8; MAX_NODOS]; MAX_NODOS],
    /// Para cada nodo, todos los nodos del más cercano al más lejano.
    orden: [[u8; MAX_NODOS]; MAX_NODOS],
    /// Lectura desde el nodo de la fila a la memoria del nodo de la columna:
    /// latencia en ns y ancho de banda en MB/s (0 = la HMAT no lo dice).
    latencia_ns: [[u32; MAX_NODOS]; MAX_NODOS],
    ancho_mbs: [[u32; MAX_NODOS]; MAX_NODOS],
}

static TABLA: EscrituraUnica<Tabla> = EscrituraUnica::new(Tabla {
    dominios: [0; MAX_NODOS],
    cantidad: 0,
    rangos: [Rango { desde: 0, hasta: 0, nodo: 0 }; MAX_RANGOS],
    cantidad_rangos: 0,
    distancias: [[0; MAX_NODOS]; MAX_NODOS],
    orden: [[0; MAX_NODOS]; MAX_NODOS],
    latencia_ns: [[0; MAX_NODOS]; MAX_NODOS],
    ancho_mbs: [[0; MAX_NODOS]; MAX_NODOS],
});

/// Hay más de un nodo. Se enciende una vez, en el arranque, antes de que haya
/// otra CPU en marcha.
static VARIOS: AtomicBool = AtomicBool::new(false);
static NODO_DE_CPU: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(0) }; MAX_CPUS];

/// Hay más de un nodo de memoria.
#[inline]
pub fn varios() -> bool {
    VARIOS.load(Ordering::Relaxed)
}

fn publicada() -> Option<&'static Tabla> {
    if varios() { TABLA.leer() } else { None }
}

/// Cantidad de nodos (1 si la máquina no los tiene).
pub fn cantidad() -> usize {
    publicada().map_or(1, |t| t.cantidad)
}

/// Máscara con todos los nodos que hay.
pub fn todos() -> u64 {
    (1u64 << cantidad()) - 1
}

/// Nodo del marco `pfn`; 0 si la SRAT no lo nombra.
#[inline]
pub fn de_pfn(pfn: u64) -> usize {
    match publicada() {
        Some(t) => t.de_pfn(pfn),
        None => 0,
    }
}

/// Primer marco, después de `pfn`, que puede ser de otro nodo.
pub(super) fn fin_de_tramo(pfn: u64) -> u64 {
    let Some(t) = publicada() else { return u64::MAX };
    let i = t.rangos().partition_point(|r| r.hasta <= pfn);
    match t.rangos().get(i) {
        Some(r) if pfn >= r.desde => r.hasta,
        Some(r) => r.desde,
        None => u64::MAX,
    }
}

/// Nodo de la CPU `cpu`.
#[inline]
pub fn de_cpu(cpu: usize) -> usize {
    if !varios() {
        return 0;
    }
    NODO_DE_CPU.get(cpu).map_or(0, |n| usize::from(n.load(Ordering::Relaxed)))
}

/// Distancia de `a` a `b` como la da ACPI (10 = el mismo).
pub fn distancia(a: usize, b: usize) -> u8 {
    match publicada().and_then(|t| t.distancias.get(a)?.get(b).copied()) {
        Some(d) => d,
        None => DISTANCIA_PROPIA,
    }
}

/// Latencia de lectura en ns y ancho de banda en MB/s desde `a` a la memoria
/// de `b`; 0 lo que la HMAT no diga.
pub fn rendimiento(a: usize, b: usize) -> (u32, u32) {
    publicada()
        .and_then(|t| Some((*t.latencia_ns.get(a)?.get(b)?, *t.ancho_mbs.get(a)?.get(b)?)))
        .unwrap_or((0, 0))
}

/// Dominio de proximidad de ACPI del nodo `nodo`.
pub fn dominio(nodo: usize) -> u32 {
    publicada().and_then(|t| t.dominios.get(nodo).copied()).unwrap_or(0)
}

/// Los nodos, del más cercano a `nodo` al más lejano (él mismo primero).
pub(super) fn por_cercania(nodo: usize) -> &'static [u8] {
    match publicada() {
        Some(t) => t.orden.get(nodo).and_then(|o| o.get(..t.cantidad)).unwrap_or(&[0]),
        None => &[0],
    }
}

/// Nodo del procesador con ese ID del APIC, según la SRAT; 0 si no lo nombra.
pub fn de_apic(id: u32) -> usize {
    let Some(t) = publicada() else { return 0 };
    let Some(srat) = tabla(*b"SRAT", 0) else { return 0 };
    let mut nodo = 0;
    recorrer_srat(srat, |e| {
        if let Entrada::Procesador { apic, dominio } = e
            && apic == id
            && let Some(n) = t.nodo_de(dominio)
        {
            nodo = n;
        }
    });
    nodo
}

/// Anota el nodo de la CPU que ejecuta. En cada CPU, antes de su primera reserva
/// en lo posible: hasta entonces se la trata como del nodo 0.
pub(super) fn registrar_esta_cpu() {
    if !varios() {
        return;
    }
    let cpu = crate::cpu::percpu::actual();
    let nodo = de_apic(cpu.id_apic());
    if let Some(celda) = NODO_DE_CPU.get(crate::cpu::percpu::indice()) {
        celda.store(nodo as u8, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Política
// ---------------------------------------------------------------------------

/// De dónde sale la memoria de un hilo o de un objeto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Politica {
    /// Del nodo de la CPU que la pide y, si se agotó, del más cercano.
    Cercana,
    /// De los nodos de la máscara mientras tengan; después, del más cercano.
    Preferir(u64),
    /// Solo de los nodos de la máscara.
    Atar(u64),
    /// Una página de cada nodo de la máscara, por turnos.
    Intercalar(u64),
}

const BITS_NODOS: u64 = (1 << MAX_NODOS) - 1;

impl Politica {
    /// Forma de una palabra: modo en los 8 bits altos, nodos en los demás.
    pub fn a_bits(self) -> u64 {
        match self {
            Politica::Cercana => 0,
            Politica::Preferir(m) => 1 << MAX_NODOS | m & BITS_NODOS,
            Politica::Atar(m) => 2 << MAX_NODOS | m & BITS_NODOS,
            Politica::Intercalar(m) => 3 << MAX_NODOS | m & BITS_NODOS,
        }
    }

    pub fn de_bits(bits: u64) -> Politica {
        let nodos = bits & BITS_NODOS;
        match bits >> MAX_NODOS {
            1 => Politica::Preferir(nodos),
            2 => Politica::Atar(nodos),
            3 => Politica::Intercalar(nodos),
            _ => Politica::Cercana,
        }
    }

    /// Arma una política pedida desde fuera: `modo` 0..=3 en el orden de las
    /// variantes. Los nodos que no existen no se aceptan.
    pub fn nueva(modo: u32, nodos: u64) -> Result<Politica, Error> {
        if modo == 0 {
            return if nodos == 0 { Ok(Politica::Cercana) } else { Err(Error::ArgumentoInvalido) };
        }
        if modo > 3 || nodos == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        if nodos & !todos() != 0 {
            return Err(Error::FueraDeRango);
        }
        Ok(Politica::de_bits(u64::from(modo) << MAX_NODOS | nodos))
    }
}

/// Política guardada en una palabra, para leerla sin candado.
pub struct PoliticaAtomica(AtomicU64);

impl PoliticaAtomica {
    pub const fn nueva() -> PoliticaAtomica {
        PoliticaAtomica(AtomicU64::new(0))
    }

    pub fn leer(&self) -> Politica {
        Politica::de_bits(self.0.load(Ordering::Relaxed))
    }

    pub fn poner(&self, politica: Politica) {
        self.0.store(politica.a_bits(), Ordering::Relaxed);
    }
}

/// El nodo que toca a la página `turno` de una memoria intercalada.
pub(super) fn turno_de(nodos: u64, turno: u64) -> usize {
    let cuantos = u64::from(nodos.count_ones());
    if cuantos == 0 {
        return 0;
    }
    let mut resto = nodos;
    for _ in 0..turno % cuantos {
        resto &= resto - 1;
    }
    resto.trailing_zeros() as usize
}

// ---------------------------------------------------------------------------
// SRAT
// ---------------------------------------------------------------------------

enum Entrada {
    Procesador { apic: u32, dominio: u32 },
    Memoria { base: u64, largo: u64, dominio: u32 },
}

/// Recorre las entradas habilitadas de la SRAT.
fn recorrer_srat(srat: &[u8], mut f: impl FnMut(Entrada)) {
    /// Cabecera de ACPI (36) y 12 bytes reservados.
    const PRIMERA: usize = 48;
    // Hasta la revisión 1 el dominio es de un byte y los demás no se definen.
    let dominio_ancho = leer_u8(srat, 8) >= 2;
    let mut p = PRIMERA;
    while let Some(e) = srat.get(p..) {
        let largo = usize::from(leer_u8(e, 1));
        if e.len() < 2 || largo < 2 || largo > e.len() {
            break;
        }
        let e = &e[..largo];
        match leer_u8(e, 0) {
            // Procesador con ID de APIC de 8 bits.
            0 if largo >= 16 && leer_u32(e, 4) & 1 != 0 => {
                let mut dominio = u32::from(leer_u8(e, 2));
                if dominio_ancho {
                    dominio |= u32::from(leer_u8(e, 9)) << 8 | u32::from(leer_u16(e, 10)) << 16;
                }
                f(Entrada::Procesador { apic: u32::from(leer_u8(e, 3)), dominio });
            }
            // Memoria.
            1 if largo >= 40 && leer_u32(e, 28) & 1 != 0 => {
                let dominio = if dominio_ancho { leer_u32(e, 2) } else { leer_u32(e, 2) & 0xFF };
                f(Entrada::Memoria { base: leer_u64(e, 8), largo: leer_u64(e, 16), dominio });
            }
            // Procesador con ID de x2APIC.
            2 if largo >= 24 && leer_u32(e, 12) & 1 != 0 => {
                f(Entrada::Procesador { apic: leer_u32(e, 8), dominio: leer_u32(e, 4) });
            }
            _ => {}
        }
        p += largo;
    }
}

impl Tabla {
    fn rangos(&self) -> &[Rango] {
        &self.rangos[..self.cantidad_rangos]
    }

    fn de_pfn(&self, pfn: u64) -> usize {
        let i = self.rangos().partition_point(|r| r.hasta <= pfn);
        match self.rangos().get(i) {
            Some(r) if pfn >= r.desde => usize::from(r.nodo),
            _ => 0,
        }
    }

    fn nodo_de(&self, dominio: u32) -> Option<usize> {
        self.dominios[..self.cantidad].iter().position(|&d| d == dominio)
    }

    fn agregar_dominio(&mut self, dominio: u32) -> Result<(), &'static str> {
        if self.nodo_de(dominio).is_some() {
            return Ok(());
        }
        if self.cantidad == MAX_NODOS {
            return Err("la SRAT nombra más dominios de los que se administran");
        }
        // En orden de dominio: así el nodo 0 es el dominio menor.
        let i = self.dominios[..self.cantidad].partition_point(|&d| d < dominio);
        self.dominios.copy_within(i..self.cantidad, i + 1);
        self.dominios[i] = dominio;
        self.cantidad += 1;
        Ok(())
    }

    fn agregar_rango(&mut self, base: u64, largo: u64, nodo: usize) -> Result<(), &'static str> {
        let fin = base.checked_add(largo).ok_or("la SRAT tiene un rango de memoria que se desborda")?;
        // Un marco partido entre dos dominios no es de ninguno de los dos.
        let (desde, hasta) = (base.div_ceil(PAGINA), fin / PAGINA);
        if desde >= hasta {
            return Ok(());
        }
        let i = self.rangos().partition_point(|r| r.desde < desde);
        let choca = |r: &Rango| r.desde < hasta && desde < r.hasta && usize::from(r.nodo) != nodo;
        if self.rangos().iter().any(choca) {
            return Err("la SRAT da la misma memoria a dos dominios");
        }
        if self.cantidad_rangos == MAX_RANGOS {
            return Err("la SRAT tiene más rangos de memoria de los que se administran");
        }
        self.rangos.copy_within(i..self.cantidad_rangos, i + 1);
        self.rangos[i] = Rango { desde, hasta, nodo: nodo as u8 };
        self.cantidad_rangos += 1;
        // Los que se tocan o se pisan (del mismo nodo) quedan en uno.
        let mut n = 0;
        for j in 1..self.cantidad_rangos {
            let r = self.rangos[j];
            let previo = &mut self.rangos[n];
            if r.nodo == previo.nodo && r.desde <= previo.hasta {
                previo.hasta = previo.hasta.max(r.hasta);
            } else {
                n += 1;
                self.rangos[n] = r;
            }
        }
        self.cantidad_rangos = n + 1;
        Ok(())
    }

    fn leer_srat(&mut self, srat: &[u8]) -> Result<(), &'static str> {
        let mut resultado = Ok(());
        // Primero los dominios (su número de nodo cambia al insertar) y después
        // los rangos.
        recorrer_srat(srat, |e| {
            let (Entrada::Procesador { dominio, .. } | Entrada::Memoria { dominio, .. }) = e;
            if resultado.is_ok() {
                resultado = self.agregar_dominio(dominio);
            }
        });
        resultado?;
        recorrer_srat(srat, |e| {
            if let Entrada::Memoria { base, largo, dominio } = e
                && resultado.is_ok()
                && let Some(nodo) = self.nodo_de(dominio)
            {
                resultado = self.agregar_rango(base, largo, nodo);
            }
        });
        resultado
    }

    /// Distancias de la SLIT. `false` si no hay o no sirve.
    fn leer_slit(&mut self) -> bool {
        const PRIMERA: usize = 44;
        let Some(slit) = tabla(*b"SLIT", 0) else { return false };
        let lado = leer_u64(slit, 36);
        let cabe = |n: usize| n.checked_mul(n).and_then(|t| t.checked_add(PRIMERA)).is_some_and(|fin| fin <= slit.len());
        let Some(lado) = usize::try_from(lado).ok().filter(|&n| n != 0 && cabe(n)) else {
            crate::error!("memoria: la SLIT dice {lado} dominios y mide {} bytes; no se usa", slit.len());
            return false;
        };
        for a in 0..self.cantidad {
            for b in 0..self.cantidad {
                let (da, db) = (self.dominios[a] as usize, self.dominios[b] as usize);
                if da >= lado || db >= lado {
                    crate::aviso!("memoria: la SLIT no llega al dominio {}; no se usa", da.max(db));
                    return false;
                }
                let d = leer_u8(slit, PRIMERA + da * lado + db);
                // 10 es solo para el propio dominio; 255, «sin camino».
                if (a == b) != (d == DISTANCIA_PROPIA) || d < DISTANCIA_PROPIA {
                    crate::aviso!("memoria: la SLIT da {d} entre los dominios {da} y {db}; no se usa");
                    return false;
                }
                self.distancias[a][b] = d;
            }
        }
        true
    }

    /// Latencias y anchos de banda de la HMAT (estructuras de tipo 1).
    fn leer_hmat(&mut self) {
        /// Cabecera de ACPI y 4 bytes reservados.
        const PRIMERA: usize = 40;
        const LISTAS: usize = 32;
        let Some(hmat) = tabla(*b"HMAT", 0) else { return };
        let revision = leer_u8(hmat, 8);
        let mut p = PRIMERA;
        while let Some(e) = hmat.get(p..).filter(|e| e.len() >= 8) {
            let largo = leer_u32(e, 4) as usize;
            if largo < 8 || largo > e.len() {
                crate::aviso!("memoria: la HMAT tiene una estructura de {largo} bytes en {p}; se deja de leer");
                break;
            }
            let e = &e[..largo];
            p += largo;
            // Tipo 1, jerarquía 0 (la memoria misma, no una caché de memoria).
            if leer_u16(e, 0) != 1 || leer_u8(e, 8) & 0xF != 0 {
                continue;
            }
            // 0 y 1: latencia de acceso y de lectura; 3 y 4: ancho de banda.
            let es_latencia = match leer_u8(e, 9) {
                0 | 1 => true,
                3 | 4 => false,
                _ => continue,
            };
            let (origenes, destinos) = (leer_u32(e, 12) as usize, leer_u32(e, 16) as usize);
            let unidad = leer_u64(e, 24);
            let fin = origenes
                .checked_add(destinos)
                .and_then(|l| l.checked_mul(4))
                .and_then(|l| l.checked_add(LISTAS))
                .zip(origenes.checked_mul(destinos).and_then(|c| c.checked_mul(2)));
            let Some((celdas, _)) = fin.filter(|&(l, c)| l.checked_add(c).is_some_and(|f| f <= largo)) else {
                crate::aviso!("memoria: la HMAT dice {origenes}×{destinos} valores en {largo} bytes; se saltan");
                continue;
            };
            for o in 0..origenes {
                let Some(a) = self.nodo_de(leer_u32(e, LISTAS + 4 * o)) else { continue };
                for d in 0..destinos {
                    let Some(b) = self.nodo_de(leer_u32(e, LISTAS + 4 * (origenes + d))) else { continue };
                    let crudo = leer_u16(e, celdas + 2 * (o * destinos + d));
                    let valor = normalizar(crudo, unidad, revision, es_latencia);
                    let tabla = if es_latencia { &mut self.latencia_ns } else { &mut self.ancho_mbs };
                    if valor != 0 {
                        tabla[a][b] = valor;
                    }
                }
            }
        }
    }

    /// Distancias a partir de las latencias, cuando no hay SLIT que sirva.
    fn deducir_distancias(&mut self) {
        for a in 0..self.cantidad {
            let propia = self.latencia_ns[a][a];
            for b in 0..self.cantidad {
                let otra = self.latencia_ns[a][b];
                self.distancias[a][b] = if a == b {
                    DISTANCIA_PROPIA
                } else if propia == 0 || otra == 0 {
                    DISTANCIA_SUPUESTA
                } else {
                    let d = u64::from(otra) * u64::from(DISTANCIA_PROPIA) / u64::from(propia);
                    d.clamp(u64::from(DISTANCIA_PROPIA) + 1, 254) as u8
                };
            }
        }
    }

    fn ordenar(&mut self) {
        for a in 0..self.cantidad {
            let distancias = self.distancias[a];
            let orden = &mut self.orden[a][..self.cantidad];
            for (i, o) in orden.iter_mut().enumerate() {
                *o = i as u8;
            }
            // A igual distancia, cada nodo empieza por el que le sigue: así dos
            // nodos agotados no cargan los dos al mismo vecino.
            let total = self.cantidad;
            orden.sort_unstable_by_key(|&b| {
                let b = usize::from(b);
                (if a == b { 0 } else { distancias[b] }, (b + total - a) % total)
            });
        }
    }
}

/// Un valor de la HMAT en ns o en MB/s; 0 si no dice nada. La revisión 1 da
/// décimas de ns y de MB/s; la 2, picosegundos y MB/s.
fn normalizar(crudo: u16, unidad: u64, revision: u8, es_latencia: bool) -> u32 {
    if crudo == 0 || crudo == 0xFFFF {
        return 0;
    }
    let valor = u64::from(crudo).saturating_mul(unidad);
    let valor = match (revision, es_latencia) {
        (0 | 1, _) => valor.div_ceil(10),
        (_, true) => valor.div_ceil(1000),
        (_, false) => valor,
    };
    u32::try_from(valor).unwrap_or(0)
}

/// Lee las tablas de ACPI y reparte la memoria física entre los nodos. Una vez,
/// en la CPU de arranque, con `acpi` ya iniciada y antes de arrancar otra CPU.
/// Con un solo nodo no cambia nada.
pub fn iniciar() {
    let Some(srat) = tabla(*b"SRAT", 0) else { return };
    let cantidad = {
        // SEGURIDAD: en el arranque, una sola CPU y antes de publicar; la
        // referencia muere al cerrar este bloque.
        let t = unsafe { TABLA.escribir() };
        if let Err(motivo) = t.leer_srat(srat) {
            crate::error!("memoria: {motivo}; toda la memoria se trata como de un nodo");
            return;
        }
        if t.cantidad < 2 {
            return;
        }
        t.leer_hmat();
        if !t.leer_slit() {
            t.deducir_distancias();
        }
        t.ordenar();
        t.cantidad
    };
    TABLA.publicar();
    fisica::repartir_en_nodos(|| VARIOS.store(true, Ordering::Release));
    registrar_esta_cpu();
    crate::info!("memoria: {cantidad} nodos");
    for nodo in 0..cantidad {
        let (total, libre) = fisica::memoria_de_nodo(nodo);
        crate::info!(
            "memoria: nodo {nodo} (dominio {}): {} MiB, {} MiB libres, distancias {:?}",
            dominio(nodo),
            total >> 20,
            libre >> 20,
            publicada().map_or(&[0u8; 0][..], |t| &t.distancias[nodo][..cantidad])
        );
    }
    let sin_nodo = fisica::paginas_fuera_de(|pfn| publicada().is_some_and(|t| t.cubre(pfn)), fin_de_tramo);
    if sin_nodo != 0 {
        crate::aviso!("memoria: la SRAT no nombra {} KiB de RAM; se tratan como del nodo 0", sin_nodo * PAGINA >> 10);
    }
    if let Some(msct) = tabla(*b"MSCT", 0) {
        crate::info!(
            "memoria: la placa admite {} dominios y direcciones físicas hasta {:#x} (MSCT)",
            u64::from(leer_u32(msct, 40)) + 1,
            leer_u64(msct, 48)
        );
    }
}

impl Tabla {
    fn cubre(&self, pfn: u64) -> bool {
        let i = self.rangos().partition_point(|r| r.hasta <= pfn);
        self.rangos().get(i).is_some_and(|r| pfn >= r.desde)
    }
}
