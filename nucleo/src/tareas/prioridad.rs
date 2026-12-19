//! Clases de planificación, prioridades y pesos (I-010, secciones 3 y 4).
//!
//! - Tiempo real (FIFO y rotativo): 64 niveles fijos; el mayor gana. La
//!   interfaz recibe 1..=99 y se reparte de forma monótona sobre los 64
//!   niveles (`nivel = (valor − 1) · 63 / 98`).
//! - Normal y Lotes: reparto proporcional con EEVDF. El peso sale de la
//!   amabilidad (−20..=19) con razón 1.25 por nivel y 1024 en el nivel 0:
//!   `w(n) = 1024 · 4ⁿ / 5ⁿ` para n ≥ 0 y `1024 · 5⁻ⁿ / 4⁻ⁿ` para n < 0, con
//!   enteros exactos y redondeo, calculado al compilar.
//! - Inactivo: solo corre cuando no hay nada más.
//!
//! `Prioridad` ordena todo lo que se puede comparar entre hilos (para la
//! herencia de prioridad y el orden de las colas de espera): primero la banda
//! (tiempo real > justo > inactivo), después el nivel de tiempo real y por
//! último el peso.

use comun::llamadas::{ClasePlanificacion, Error};

/// Niveles de tiempo real.
pub const NIVELES_TIEMPO_REAL: usize = 64;
/// Peso del nivel de amabilidad 0.
pub const PESO_BASE: u64 = 1024;
pub const AMABILIDAD_MINIMA: i32 = -20;
pub const AMABILIDAD_MAXIMA: i32 = 19;
/// Prioridades de tiempo real que acepta la interfaz.
pub const PRIORIDAD_TR_MINIMA: i32 = 1;
pub const PRIORIDAD_TR_MAXIMA: i32 = 99;

/// Rebanada base de la clase Normal (I-010: 3 ms con 12 CPU).
pub const REBANADA_NORMAL_NS: u64 = 3_000_000;
/// Rebanada de Lotes (4 veces la base, sin preferencia al despertar).
pub const REBANADA_LOTES_NS: u64 = 12_000_000;
/// Turno de la clase rotativa de tiempo real.
pub const REBANADA_ROTATIVA_NS: u64 = 100_000_000;
/// Rango de rebanada que un hilo puede pedir.
pub const REBANADA_MINIMA_NS: u64 = 100_000;
pub const REBANADA_MAXIMA_NS: u64 = 100_000_000;

/// Límites del peso efectivo (con el factor de los grupos): el inverso
/// `2³² / w` nunca vale menos de 16 y el tiempo virtual no pierde rango.
pub const PESO_MINIMO: u64 = 2;
pub const PESO_MAXIMO: u64 = 1 << 28;

/// Peso de los hilos de la clase Inactivo entre sí.
pub const PESO_CLASE_INACTIVO: u64 = PESO_BASE;

const fn potencia(base: u64, exponente: u32) -> u64 {
    let mut resultado = 1u64;
    let mut i = 0;
    while i < exponente {
        resultado *= base;
        i += 1;
    }
    resultado
}

const fn calcular_pesos() -> [u32; 40] {
    let mut tabla = [0u32; 40];
    let mut i = 0;
    while i < 40 {
        let n = i as i32 + AMABILIDAD_MINIMA;
        let (numerador, denominador) = if n >= 0 {
            (PESO_BASE * potencia(4, n as u32), potencia(5, n as u32))
        } else {
            (PESO_BASE * potencia(5, (-n) as u32), potencia(4, (-n) as u32))
        };
        tabla[i] = ((numerador + denominador / 2) / denominador) as u32;
        i += 1;
    }
    tabla
}

/// Peso por amabilidad, índice `amabilidad + 20`.
pub const PESOS: [u32; 40] = calcular_pesos();

const _: () = {
    assert!(PESOS[20] == 1024, "prioridad: el peso de la amabilidad 0 debe ser 1024");
    assert!(PESOS[39] == 15, "prioridad: el peso de la amabilidad 19 debe ser 15");
};

/// Peso de una amabilidad (fuera de rango se recorta).
pub fn peso_de_amabilidad(amabilidad: i32) -> u64 {
    let indice = amabilidad.clamp(AMABILIDAD_MINIMA, AMABILIDAD_MAXIMA) - AMABILIDAD_MINIMA;
    u64::from(PESOS[indice as usize])
}

/// Inverso `2³² / w` para convertir tiempo real en tiempo virtual sin dividir.
pub fn inverso(peso: u64) -> u64 {
    (1u64 << 32) / peso.clamp(PESO_MINIMO, PESO_MAXIMO)
}

/// Tiempo virtual de `ns` nanosegundos para un hilo de inverso `inv`:
/// `ns · 1024 / w = (ns · 2³²/w) >> 22`.
#[inline]
pub fn a_virtual(ns: u64, inv: u64) -> u64 {
    let v = (u128::from(ns) * u128::from(inv)) >> 22;
    u64::try_from(v).unwrap_or(u64::MAX >> 2)
}

/// Nanosegundos que equivalen a `dv` de tiempo virtual para el peso `peso`.
#[inline]
pub fn a_real(dv: u64, peso: u64) -> u64 {
    let ns = (u128::from(dv) * u128::from(peso)) >> 10;
    u64::try_from(ns).unwrap_or(u64::MAX)
}

/// Nivel interno (0..64) de una prioridad de tiempo real de la interfaz.
pub fn nivel_de_prioridad(valor: i32) -> u8 {
    let valor = valor.clamp(PRIORIDAD_TR_MINIMA, PRIORIDAD_TR_MAXIMA);
    ((valor - PRIORIDAD_TR_MINIMA) * (NIVELES_TIEMPO_REAL as i32 - 1) / (PRIORIDAD_TR_MAXIMA - PRIORIDAD_TR_MINIMA)) as u8
}

/// Clase de planificación de un hilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    TiempoRealFifo,
    TiempoRealRotativo,
    Normal,
    Lotes,
    Inactivo,
}

impl Clase {
    pub fn desde_interfaz(valor: u32) -> Result<Clase, Error> {
        Ok(match valor {
            v if v == ClasePlanificacion::TiempoRealFifo as u32 => Clase::TiempoRealFifo,
            v if v == ClasePlanificacion::TiempoRealRotativo as u32 => Clase::TiempoRealRotativo,
            v if v == ClasePlanificacion::Normal as u32 => Clase::Normal,
            v if v == ClasePlanificacion::Lotes as u32 => Clase::Lotes,
            v if v == ClasePlanificacion::Inactivo as u32 => Clase::Inactivo,
            _ => return Err(Error::ArgumentoInvalido),
        })
    }

    pub fn a_interfaz(self) -> u32 {
        match self {
            Clase::TiempoRealFifo => ClasePlanificacion::TiempoRealFifo as u32,
            Clase::TiempoRealRotativo => ClasePlanificacion::TiempoRealRotativo as u32,
            Clase::Normal => ClasePlanificacion::Normal as u32,
            Clase::Lotes => ClasePlanificacion::Lotes as u32,
            Clase::Inactivo => ClasePlanificacion::Inactivo as u32,
        }
    }

    pub fn es_tiempo_real(self) -> bool {
        matches!(self, Clase::TiempoRealFifo | Clase::TiempoRealRotativo)
    }
}

/// Lo que un hilo pidió para sí (o lo que le fijó quien tiene su manija).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parametros {
    pub clase: Clase,
    /// Prioridad de tiempo real (1..=99) o amabilidad (−20..=19) según la clase.
    pub valor: i32,
    /// Rebanada pedida en ns (Normal y Lotes; en rotativo, el turno).
    pub rebanada_ns: u64,
}

impl Parametros {
    pub const POR_DEFECTO: Parametros = Parametros { clase: Clase::Normal, valor: 0, rebanada_ns: REBANADA_NORMAL_NS };

    /// Valida y arma los parámetros de `HiloPrioridad`.
    pub fn desde_interfaz(clase: u32, valor: i64) -> Result<Parametros, Error> {
        let clase = Clase::desde_interfaz(clase)?;
        let valor = i32::try_from(valor).map_err(|_| Error::FueraDeRango)?;
        let rebanada_ns = match clase {
            Clase::TiempoRealFifo | Clase::TiempoRealRotativo => {
                if !(PRIORIDAD_TR_MINIMA..=PRIORIDAD_TR_MAXIMA).contains(&valor) {
                    return Err(Error::FueraDeRango);
                }
                REBANADA_ROTATIVA_NS
            }
            Clase::Normal | Clase::Lotes => {
                if !(AMABILIDAD_MINIMA..=AMABILIDAD_MAXIMA).contains(&valor) {
                    return Err(Error::FueraDeRango);
                }
                if clase == Clase::Lotes { REBANADA_LOTES_NS } else { REBANADA_NORMAL_NS }
            }
            Clase::Inactivo => REBANADA_NORMAL_NS,
        };
        let valor = if clase == Clase::Inactivo { 0 } else { valor };
        Ok(Parametros { clase, valor, rebanada_ns })
    }

    /// Prioridad propia, con el factor de peso de los grupos (`factor / 1024`).
    pub fn prioridad(&self, factor_grupo: u64) -> Prioridad {
        match self.clase {
            Clase::TiempoRealFifo | Clase::TiempoRealRotativo => {
                Prioridad { banda: Banda::TiempoReal, nivel: nivel_de_prioridad(self.valor), peso: 0 }
            }
            Clase::Normal | Clase::Lotes => {
                let peso = (peso_de_amabilidad(self.valor).saturating_mul(factor_grupo) >> 10)
                    .clamp(PESO_MINIMO, PESO_MAXIMO);
                Prioridad { banda: Banda::Justa, nivel: 0, peso: peso as u32 }
            }
            Clase::Inactivo => Prioridad { banda: Banda::Inactiva, nivel: 0, peso: PESO_CLASE_INACTIVO as u32 },
        }
    }
}

/// Banda de planificación (orden estricto entre bandas).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Banda {
    Inactiva = 0,
    Justa = 1,
    TiempoReal = 2,
}

/// Prioridad comparable entre hilos de cualquier clase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Prioridad {
    pub banda: Banda,
    /// Nivel de tiempo real (0..64); 0 en las otras bandas.
    pub nivel: u8,
    /// Peso efectivo en la banda justa; 0 en tiempo real.
    pub peso: u32,
}

impl Prioridad {
    pub const MINIMA: Prioridad = Prioridad { banda: Banda::Inactiva, nivel: 0, peso: 0 };

    pub fn codificar(self) -> u64 {
        ((self.banda as u64) << 40) | (u64::from(self.nivel) << 32) | u64::from(self.peso)
    }

    pub fn decodificar(valor: u64) -> Prioridad {
        let banda = match (valor >> 40) & 0xff {
            2 => Banda::TiempoReal,
            1 => Banda::Justa,
            _ => Banda::Inactiva,
        };
        Prioridad { banda, nivel: ((valor >> 32) & 0xff) as u8, peso: valor as u32 }
    }
}

/// Lo que usa la cola para un hilo: su prioridad efectiva (propia o
/// heredada) y cómo reparte su turno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Efectivos {
    pub prioridad: Prioridad,
    /// Rota entre iguales al agotar el turno (tiempo real rotativo).
    pub rotativo: bool,
    /// Sin preferencia al despertar (Lotes).
    pub lotes: bool,
    pub rebanada_ns: u64,
}

impl Efectivos {
    /// Parámetros propios combinados con la prioridad donada por herencia:
    /// si la donada es mayor, el hilo corre con ella (tiempo real heredado
    /// es FIFO; peso heredado sin el modo de lotes).
    pub fn calcular(base: &Parametros, factor_grupo: u64, donada: Option<Prioridad>) -> Efectivos {
        let propia = base.prioridad(factor_grupo);
        let rebanada_ns = base.rebanada_ns.clamp(REBANADA_MINIMA_NS, REBANADA_MAXIMA_NS);
        match donada {
            Some(d) if d > propia => Efectivos {
                prioridad: d,
                rotativo: false,
                lotes: false,
                rebanada_ns: if d.banda == Banda::TiempoReal { REBANADA_ROTATIVA_NS } else { rebanada_ns },
            },
            _ => Efectivos {
                prioridad: propia,
                rotativo: base.clase == Clase::TiempoRealRotativo,
                lotes: base.clase == Clase::Lotes,
                rebanada_ns,
            },
        }
    }
}
