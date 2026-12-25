//! Tiempo: reloj monotónico, hora de pared, instantes, duraciones y calendario.
//!
//! La lectura del reloj no entra al núcleo: usa la `PaginaTiempo` que el núcleo
//! publica de solo lectura en cada proceso y el contador `rdtsc`, con el
//! protocolo de secuencia (se repite la lectura mientras la secuencia sea
//! impar o cambie). Si el TSC no es confiable (`tsc_confiable == 0`) o la
//! página no está disponible, se usan `RelojMonotonico` y `RelojPared`.

use core::arch::asm;
use core::fmt;
use core::ops::{Add, AddAssign, Sub, SubAssign};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering, fence};

use comun::llamadas::{self as interfaz, PaginaTiempo};

use crate::compartido::estaticos;
use crate::llamada;

/// Valor de `Propios::pagina` mientras no se ha intentado obtener la página.
const SIN_INTENTAR: usize = 0;
/// Valor de `Propios::pagina` si el núcleo no dio la página.
const NO_DISPONIBLE: usize = usize::MAX;

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    /// Dirección de la página de tiempo (o uno de los dos valores especiales).
    pagina: AtomicUsize,
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios { pagina: AtomicUsize::new(SIN_INTENTAR) }
    }
}

/// Dirección guardada de la página.
#[inline(always)]
fn guardada() -> &'static AtomicUsize {
    &estaticos().tiempo.pagina
}

/// Registra la dirección de la página de tiempo que trae el mensaje inicial.
pub(crate) fn fijar_pagina(direccion: usize) {
    if direccion != 0 {
        guardada().store(direccion, Ordering::Release);
    }
}

/// La página de tiempo de este proceso, si el núcleo la da. Si todavía no se
/// conoce su dirección, la pide al núcleo (y cierra la manija sobrante).
#[inline]
pub fn pagina() -> Option<&'static PaginaTiempo> {
    let direccion = match guardada().load(Ordering::Acquire) {
        SIN_INTENTAR => pedir_pagina(),
        conocida => conocida,
    };
    if direccion == NO_DISPONIBLE {
        return None;
    }
    // SEGURIDAD: el núcleo mapea la página de tiempo de solo lectura durante
    // toda la vida del proceso; nunca se escribe desde aquí y los campos que
    // el núcleo actualiza se leen con lecturas volátiles (`Muestra::leer`).
    Some(unsafe { &*(direccion as *const PaginaTiempo) })
}

/// Pide la página al núcleo la primera vez; devuelve el valor que quedó guardado.
#[cold]
fn pedir_pagina() -> usize {
    let direccion = match llamada::pagina_tiempo() {
        Ok((dir, manija)) => {
            // La página ya está mapeada: la manija de memoria no hace falta.
            let _ = llamada::manija_cerrar(manija);
            if dir == 0 { NO_DISPONIBLE } else { dir }
        }
        Err(_) => NO_DISPONIBLE,
    };
    guardada().store(direccion, Ordering::Release);
    direccion
}

/// Contador de tiempo del procesador, ordenado respecto de las lecturas anteriores.
#[inline(always)]
fn leer_tsc() -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: el núcleo permite `rdtsc` en modo usuario (ver `PaginaTiempo`);
    // `lfence` evita que se adelante a las lecturas de la página.
    unsafe {
        asm!(
            "lfence",
            "rdtsc",
            out("eax") bajo,
            out("edx") alto,
            options(nostack),
        );
    }
    (u64::from(alto) << 32) | u64::from(bajo)
}

/// Copia consistente de la página de tiempo junto con una lectura del TSC.
struct Muestra {
    tsc: u64,
    tsc_base: u64,
    ns_base: u64,
    multiplicador: u64,
    desplazamiento: u32,
    desplazamiento_pared_ns: i64,
}

impl Muestra {
    /// Lee la página con el protocolo de secuencia. `None` si el TSC no es
    /// confiable, sin leer nada más.
    #[inline]
    fn leer(pagina: &PaginaTiempo) -> Option<Muestra> {
        let p: *const PaginaTiempo = pagina;
        loop {
            // SEGURIDAD: `p` apunta a la página de tiempo, mapeada y alineada
            // (viene de una referencia); se lee con lecturas volátiles porque
            // el núcleo la modifica en cualquier momento.
            let antes = unsafe { ptr::read_volatile(&raw const (*p).secuencia) };
            fence(Ordering::Acquire);
            // Entre las dos lecturas de la secuencia: un «sí» solo vale si no cambió.
            // SEGURIDAD: igual que arriba.
            if unsafe { ptr::read_volatile(&raw const (*p).tsc_confiable) } == 0 {
                return None;
            }
            if antes & 1 != 0 {
                core::hint::spin_loop();
                continue;
            }
            let tsc = leer_tsc();
            // SEGURIDAD: igual que arriba.
            let (tsc_base, ns_base, multiplicador, desplazamiento, pared) = unsafe {
                (
                    ptr::read_volatile(&raw const (*p).tsc_base),
                    ptr::read_volatile(&raw const (*p).ns_base),
                    ptr::read_volatile(&raw const (*p).multiplicador),
                    ptr::read_volatile(&raw const (*p).desplazamiento),
                    ptr::read_volatile(&raw const (*p).desplazamiento_pared_ns),
                )
            };
            fence(Ordering::Acquire);
            // SEGURIDAD: igual que arriba.
            let despues = unsafe { ptr::read_volatile(&raw const (*p).secuencia) };
            if antes != despues {
                core::hint::spin_loop();
                continue;
            }
            return Some(Muestra {
                tsc,
                tsc_base,
                ns_base,
                multiplicador,
                desplazamiento,
                desplazamiento_pared_ns: pared,
            });
        }
    }

    /// Nanosegundos monotónicos de la muestra.
    fn monotonico(&self) -> i64 {
        let transcurrido = u128::from(self.tsc.saturating_sub(self.tsc_base));
        let desplazado =
            (transcurrido * u128::from(self.multiplicador)) >> self.desplazamiento.min(127);
        let ns = u128::from(self.ns_base).saturating_add(desplazado);
        i64::try_from(ns).unwrap_or(i64::MAX)
    }
}

/// Nanosegundos monotónicos desde el arranque.
pub fn monotonico() -> i64 {
    if let Some(muestra) = pagina().and_then(Muestra::leer) {
        return muestra.monotonico();
    }
    llamada::reloj_monotonico().unwrap_or(0)
}

/// `true` si los relojes se leen de la página de tiempo (TSC confiable);
/// `false` si cada lectura es una llamada al núcleo.
pub fn por_pagina() -> bool {
    pagina().and_then(Muestra::leer).is_some()
}

/// Nanosegundos desde 1970-01-01 00:00:00 UTC.
pub fn pared() -> i64 {
    if let Some(muestra) = pagina().and_then(Muestra::leer) {
        return muestra
            .monotonico()
            .saturating_add(muestra.desplazamiento_pared_ns);
    }
    llamada::reloj_pared().unwrap_or(0)
}

/// Frecuencia del TSC en hercios según la página de tiempo (0 si no se sabe).
pub fn frecuencia_tsc_hz() -> u64 {
    match pagina() {
        // SEGURIDAD: página de tiempo mapeada y alineada; lectura volátil de un
        // campo que el núcleo puede actualizar.
        Some(p) => unsafe { ptr::read_volatile(&raw const p.frecuencia_tsc_hz) },
        None => 0,
    }
}

// ---------------------------------------------------------------------------
// Duraciones e instantes
// ---------------------------------------------------------------------------

/// Duración en nanosegundos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duracion {
    ns: u64,
}

impl Duracion {
    pub const CERO: Duracion = Duracion { ns: 0 };
    pub const MAXIMA: Duracion = Duracion { ns: u64::MAX };

    pub const fn desde_ns(ns: u64) -> Duracion {
        Duracion { ns }
    }

    pub const fn desde_us(us: u64) -> Duracion {
        Duracion {
            ns: us.saturating_mul(1_000),
        }
    }

    pub const fn desde_ms(ms: u64) -> Duracion {
        Duracion {
            ns: ms.saturating_mul(1_000_000),
        }
    }

    pub const fn desde_s(s: u64) -> Duracion {
        Duracion {
            ns: s.saturating_mul(1_000_000_000),
        }
    }

    pub const fn como_ns(self) -> u64 {
        self.ns
    }

    pub const fn como_us(self) -> u64 {
        self.ns / 1_000
    }

    pub const fn como_ms(self) -> u64 {
        self.ns / 1_000_000
    }

    pub const fn como_s(self) -> u64 {
        self.ns / 1_000_000_000
    }

    pub const fn suma_saturada(self, otra: Duracion) -> Duracion {
        Duracion {
            ns: self.ns.saturating_add(otra.ns),
        }
    }

    pub const fn resta_saturada(self, otra: Duracion) -> Duracion {
        Duracion {
            ns: self.ns.saturating_sub(otra.ns),
        }
    }

    pub const fn es_cero(self) -> bool {
        self.ns == 0
    }
}

impl Add for Duracion {
    type Output = Duracion;
    fn add(self, otra: Duracion) -> Duracion {
        self.suma_saturada(otra)
    }
}

impl AddAssign for Duracion {
    fn add_assign(&mut self, otra: Duracion) {
        *self = self.suma_saturada(otra);
    }
}

impl Sub for Duracion {
    type Output = Duracion;
    fn sub(self, otra: Duracion) -> Duracion {
        self.resta_saturada(otra)
    }
}

impl SubAssign for Duracion {
    fn sub_assign(&mut self, otra: Duracion) {
        *self = self.resta_saturada(otra);
    }
}

impl fmt::Display for Duracion {
    /// Escribe la duración con la unidad más grande que la deja en forma
    /// legible: `1 s 250 ms`, `3 ms 20 us`, `850 ns`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.ns / 1_000_000_000;
        let resto = self.ns % 1_000_000_000;
        if s > 0 {
            write!(f, "{} s {} ms", s, resto / 1_000_000)
        } else if resto >= 1_000_000 {
            write!(f, "{} ms {} us", resto / 1_000_000, (resto / 1_000) % 1_000)
        } else if resto >= 1_000 {
            write!(f, "{} us {} ns", resto / 1_000, resto % 1_000)
        } else {
            write!(f, "{} ns", resto)
        }
    }
}

/// Instante del reloj monotónico (nanosegundos desde el arranque).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instante {
    ns: i64,
}

impl Instante {
    /// Instante que nunca llega (el plazo infinito del núcleo).
    pub const INFINITO: Instante = Instante {
        ns: interfaz::PLAZO_INFINITO,
    };

    /// El instante actual.
    pub fn ahora() -> Instante {
        Instante { ns: monotonico() }
    }

    pub const fn desde_ns(ns: i64) -> Instante {
        Instante { ns }
    }

    pub const fn como_ns(self) -> i64 {
        self.ns
    }

    /// Como plazo para las llamadas al núcleo.
    pub const fn plazo(self) -> interfaz::Instante {
        self.ns
    }

    /// Tiempo transcurrido desde este instante (cero si está en el futuro).
    pub fn transcurrido(self) -> Duracion {
        Instante::ahora().duracion_desde(self)
    }

    /// Duración desde `antes` hasta este instante (cero si `antes` es posterior).
    pub fn duracion_desde(self, antes: Instante) -> Duracion {
        Duracion {
            ns: self.ns.saturating_sub(antes.ns).max(0) as u64,
        }
    }

    /// `true` si el instante ya pasó.
    pub fn vencido(self) -> bool {
        self != Instante::INFINITO && self.ns <= monotonico()
    }

    /// Suma una duración sin pasarse de `INFINITO`.
    pub fn mas(self, d: Duracion) -> Instante {
        if self == Instante::INFINITO {
            return self;
        }
        let ns = i64::try_from(d.ns).map_or(i64::MAX, |v| self.ns.saturating_add(v));
        Instante { ns }
    }
}

impl Add<Duracion> for Instante {
    type Output = Instante;
    fn add(self, d: Duracion) -> Instante {
        self.mas(d)
    }
}

impl AddAssign<Duracion> for Instante {
    fn add_assign(&mut self, d: Duracion) {
        *self = self.mas(d);
    }
}

impl Sub<Duracion> for Instante {
    type Output = Instante;
    fn sub(self, d: Duracion) -> Instante {
        let ns = i64::try_from(d.ns).map_or(i64::MIN, |v| self.ns.saturating_sub(v));
        Instante { ns }
    }
}

impl Sub<Instante> for Instante {
    type Output = Duracion;
    fn sub(self, antes: Instante) -> Duracion {
        self.duracion_desde(antes)
    }
}

/// Plazo (para las llamadas al núcleo) que vence dentro de `d`.
pub fn plazo_en(d: Duracion) -> interfaz::Instante {
    Instante::ahora().mas(d).plazo()
}

// ---------------------------------------------------------------------------
// Calendario gregoriano
// ---------------------------------------------------------------------------

const NS_POR_S: i64 = 1_000_000_000;
const S_POR_DIA: i64 = 86_400;

/// Fecha y hora en UTC según el calendario gregoriano proléptico.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FechaHora {
    pub anio: i32,
    /// 1..=12
    pub mes: u8,
    /// 1..=31
    pub dia: u8,
    pub hora: u8,
    pub minuto: u8,
    pub segundo: u8,
    pub nanosegundo: u32,
}

/// Días desde 1970-01-01 hasta la fecha civil (algoritmo de Howard Hinnant).
const fn dias_desde_civil(anio: i64, mes: i64, dia: i64) -> i64 {
    let a = if mes <= 2 { anio - 1 } else { anio };
    let era = a.div_euclid(400);
    let anio_de_era = a - era * 400;
    let mes_ajustado = if mes > 2 { mes - 3 } else { mes + 9 };
    let dia_del_anio = (153 * mes_ajustado + 2) / 5 + dia - 1;
    let dia_de_era = anio_de_era * 365 + anio_de_era / 4 - anio_de_era / 100 + dia_del_anio;
    era * 146_097 + dia_de_era - 719_468
}

/// Fecha civil (año, mes, día) de un número de días desde 1970-01-01.
const fn civil_desde_dias(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let dia_de_era = z - era * 146_097;
    let anio_de_era =
        (dia_de_era - dia_de_era / 1_460 + dia_de_era / 36_524 - dia_de_era / 146_096) / 365;
    let anio = anio_de_era + era * 400;
    let dia_del_anio = dia_de_era - (365 * anio_de_era + anio_de_era / 4 - anio_de_era / 100);
    let mes_ajustado = (5 * dia_del_anio + 2) / 153;
    let dia = dia_del_anio - (153 * mes_ajustado + 2) / 5 + 1;
    let mes = if mes_ajustado < 10 {
        mes_ajustado + 3
    } else {
        mes_ajustado - 9
    };
    (if mes <= 2 { anio + 1 } else { anio }, mes, dia)
}

/// `true` si el año es bisiesto.
pub const fn es_bisiesto(anio: i32) -> bool {
    (anio % 4 == 0 && anio % 100 != 0) || anio % 400 == 0
}

/// Días que tiene el mes (1..=12) del año; 0 si el mes no existe.
pub const fn dias_del_mes(anio: i32, mes: u8) -> u8 {
    match mes {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if es_bisiesto(anio) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

impl FechaHora {
    /// Convierte nanosegundos desde 1970-01-01 00:00:00 UTC (pueden ser
    /// negativos) en fecha y hora.
    pub const fn desde_ns(ns_desde_1970: i64) -> FechaHora {
        let segundos = ns_desde_1970.div_euclid(NS_POR_S);
        let nanosegundo = ns_desde_1970.rem_euclid(NS_POR_S) as u32;
        let dias = segundos.div_euclid(S_POR_DIA);
        let del_dia = segundos.rem_euclid(S_POR_DIA);
        let (anio, mes, dia) = civil_desde_dias(dias);
        FechaHora {
            anio: anio as i32,
            mes: mes as u8,
            dia: dia as u8,
            hora: (del_dia / 3_600) as u8,
            minuto: ((del_dia % 3_600) / 60) as u8,
            segundo: (del_dia % 60) as u8,
            nanosegundo,
        }
    }

    /// La hora de pared actual.
    pub fn ahora() -> FechaHora {
        FechaHora::desde_ns(pared())
    }

    /// Nanosegundos desde 1970-01-01 00:00:00 UTC; `None` si algún campo está
    /// fuera de rango o el resultado no cabe en 64 bits.
    pub const fn a_ns(&self) -> Option<i64> {
        if self.mes < 1
            || self.mes > 12
            || self.dia < 1
            || self.dia > dias_del_mes(self.anio, self.mes)
            || self.hora > 23
            || self.minuto > 59
            || self.segundo > 59
            || self.nanosegundo >= 1_000_000_000
        {
            return None;
        }
        let dias = dias_desde_civil(self.anio as i64, self.mes as i64, self.dia as i64);
        let segundos = dias * S_POR_DIA
            + self.hora as i64 * 3_600
            + self.minuto as i64 * 60
            + self.segundo as i64;
        match segundos.checked_mul(NS_POR_S) {
            Some(ns) => ns.checked_add(self.nanosegundo as i64),
            None => None,
        }
    }

    /// Día de la semana: 0 = lunes … 6 = domingo.
    pub const fn dia_de_la_semana(&self) -> u8 {
        let dias = dias_desde_civil(self.anio as i64, self.mes as i64, self.dia as i64);
        // 1970-01-01 fue jueves (3 si lunes es 0).
        (dias + 3).rem_euclid(7) as u8
    }

    /// Día del año: 1..=366.
    pub const fn dia_del_anio(&self) -> u16 {
        let inicio = dias_desde_civil(self.anio as i64, 1, 1);
        let actual = dias_desde_civil(self.anio as i64, self.mes as i64, self.dia as i64);
        (actual - inicio + 1) as u16
    }

    pub const fn nombre_del_mes(&self) -> &'static str {
        match self.mes {
            1 => "enero",
            2 => "febrero",
            3 => "marzo",
            4 => "abril",
            5 => "mayo",
            6 => "junio",
            7 => "julio",
            8 => "agosto",
            9 => "septiembre",
            10 => "octubre",
            11 => "noviembre",
            12 => "diciembre",
            _ => "mes inválido",
        }
    }

    pub const fn nombre_del_dia(&self) -> &'static str {
        match self.dia_de_la_semana() {
            0 => "lunes",
            1 => "martes",
            2 => "miércoles",
            3 => "jueves",
            4 => "viernes",
            5 => "sábado",
            _ => "domingo",
        }
    }
}

impl fmt::Display for FechaHora {
    /// Formato `AAAA-MM-DD HH:MM:SS UTC`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
            self.anio, self.mes, self.dia, self.hora, self.minuto, self.segundo
        )
    }
}
