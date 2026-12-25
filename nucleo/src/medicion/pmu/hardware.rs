//! Los contadores que tiene cada CPU y qué evento va en cuál.
//!
//! [I-062](../../../../docs/investigacion/externa/I-062.md), sección 6.
//!
//! - **AMD**: cuatro contadores en las familias 0Fh y 10h a 14h; seis, con sus
//!   registros propios, desde la 15h (CPUID 0x80000001 ECX bit 23); con la
//!   versión 2 (CPUID 0x80000022) los enciende además un registro global.
//! - **Intel**: la PMU arquitectural (CPUID 0xA): generales, que toman
//!   cualquier evento, y fijos, que cuentan uno solo. Un evento que tiene
//!   contador fijo va en él y deja libre un general. Los núcleos con
//!   `PERF_METRICS` reparten sus ranuras de emisión por porcentajes.
//!
//! En un procesador híbrido cada tipo de núcleo tiene los suyos: por eso todo
//! esto es por CPU, y un conjunto de hilo se reparte de nuevo cada vez que se
//! carga. Un evento sin sentido en un tipo de núcleo no cuenta ahí.

use comun::llamadas::evento_generico as generico;

use crate::cpu::caracteristicas;
use crate::cpu::msr;
use crate::cpu::registros::{self, cpuid, leer_msr};

use super::CONTADORES;

const BIT_USR: u64 = 1 << 16;
const BIT_OS: u64 = 1 << 17;
const BIT_EN: u64 = 1 << 22;
/// Bits de un evento que los programas pueden fijar: evento, máscara, `USR`,
/// `OS`, flanco, `INV` y `CNTMASK`; lo demás, según el fabricante.
const MASCARA_COMUN: u64 = ((1 << 19) - 1) | (0x1FF << 23);
/// En AMD, además, los bits altos del evento (35:32) y `HG_ONLY`.
const MASCARA_AMD: u64 = ((1 << 19) - 1) | (0x1FFF << 23) | (3 << 40);
/// Los bits que cambian qué se cuenta y un contador fijo no tiene.
const MODIFICADORES: u64 = 1 << 18 | 0x1FF << 23;

// AMD.
const AMD_CONTROL: u32 = 0xC001_0200;
const AMD_CONTADOR: u32 = 0xC001_0201;
const AMD_CONTROL_VIEJO: u32 = 0xC001_0000;
const AMD_CONTADOR_VIEJO: u32 = 0xC001_0004;
const AMD_CONTROL_GLOBAL: u32 = 0xC000_0301;

// Intel.
const INTEL_CONTADOR: u32 = 0xC1;
const INTEL_CONTROL: u32 = 0x186;
const INTEL_FIJO: u32 = 0x309;
const INTEL_METRICAS: u32 = 0x329;
const INTEL_CAPACIDADES: u32 = 0x345;
const INTEL_CONTROL_FIJOS: u32 = 0x38D;
const INTEL_CONTROL_GLOBAL: u32 = 0x38F;
/// Contadores generales con registros en el lugar clásico.
const MAX_GENERALES: u32 = 8;
/// El contador fijo de ranuras, base de los porcentajes.
const FIJO_RANURAS: u8 = 3;
/// En el control global: primer contador fijo y `PERF_METRICS`.
const GLOBAL_FIJOS: u32 = 32;
const GLOBAL_METRICAS: u64 = 1 << 48;

/// Dónde cuenta un evento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Puesto {
    /// Esta CPU no puede contarlo.
    Nada,
    /// Contador general y su registro de control.
    General(u8, u64),
    /// Contador fijo, con `OS` (bit 0) y `USR` (bit 1).
    Fijo(u8, u8),
    /// Uno de los porcentajes de `PERF_METRICS`.
    Porcentaje(u8),
}

/// Los contadores de una CPU.
pub struct Hardware {
    amd: bool,
    /// Primer registro de control y de cuenta, y distancia entre uno y otro.
    control: u32,
    contador: u32,
    paso: u32,
    generales: u32,
    /// Bit n: existe el contador fijo n.
    fijos: u32,
    mascara_general: u64,
    mascara_fijo: u64,
    /// Un registro global enciende los contadores.
    global: bool,
    porcentajes: bool,
    /// Código de cada evento genérico (0: esta CPU no lo cuenta).
    genericos: [u64; generico::CANTIDAD],
}

/// Contador fijo que cuenta el evento `codigo` (evento y máscara).
fn fijo_de(codigo: u64) -> Option<u8> {
    match codigo {
        0x00C0 => Some(0),
        0x003C => Some(1),
        // Códigos sin contador general: ciclos de referencia y ranuras.
        0x0300 => Some(2),
        0x0400 => Some(FIJO_RANURAS),
        _ => None,
    }
}

impl Hardware {
    /// Los contadores de la CPU que ejecuta, o `None` si no tiene.
    pub fn detectar() -> Option<Hardware> {
        let c = caracteristicas::caracteristicas();
        if c.es_amd() {
            Hardware::de_amd(c.familia, c.modelo, c.hoja_extendida_maxima)
        } else if &c.fabricante == b"GenuineIntel" && c.hoja_maxima >= 0xA {
            Hardware::de_intel(c.modelo, c.hoja_maxima)
        } else {
            None
        }
    }

    fn de_amd(familia: u32, modelo: u32, hoja_maxima: u32) -> Option<Hardware> {
        if familia < 0x0F {
            return None;
        }
        let extendida = cpuid(0x8000_0001, 0).ecx & (1 << 23) != 0;
        let mut generales = if extendida { 6 } else { 4 };
        let mut global = false;
        if hoja_maxima >= 0x8000_0022 {
            let hoja = cpuid(0x8000_0022, 0);
            if hoja.eax & 1 != 0 {
                global = true;
                generales = (hoja.ebx & 0xF).min(16);
            }
        }
        let zen1 = familia == 0x17 && modelo < 0x30;
        let zen4 = familia >= 0x1A || (familia == 0x19 && matches!(modelo, 0x10..=0x1F | 0x60..=0xAF));
        let mut genericos = [0; generico::CANTIDAD];
        genericos[generico::CICLOS] = 0x0076;
        genericos[generico::INSTRUCCIONES] = 0x00C0;
        genericos[generico::SALTOS] = 0x00C2;
        genericos[generico::SALTOS_FALLADOS] = 0x00C3;
        if familia < 0x17 {
            genericos[generico::REFERENCIAS_CACHE] = 0x077D;
            genericos[generico::FALLOS_CACHE] = 0x077E;
            genericos[generico::ESPERA_FRENTE] = 0x00D0;
            genericos[generico::ESPERA_FONDO] = 0x00D1;
        } else {
            genericos[generico::REFERENCIAS_CACHE] = 0xFF60;
            genericos[generico::FALLOS_CACHE] = 0x0964;
            genericos[generico::ESPERA_FRENTE] = if zen1 { 0x0287 } else { 0x00A9 };
            if zen1 {
                genericos[generico::ESPERA_FONDO] = 0x0187;
            }
            if zen4 {
                genericos[generico::CICLOS_REFERENCIA] = 0x1_0000_0120;
            }
        }
        Some(Hardware {
            amd: true,
            control: if extendida { AMD_CONTROL } else { AMD_CONTROL_VIEJO },
            contador: if extendida { AMD_CONTADOR } else { AMD_CONTADOR_VIEJO },
            paso: if extendida { 2 } else { 1 },
            generales,
            fijos: 0,
            mascara_general: (1 << 48) - 1,
            mascara_fijo: 0,
            global,
            porcentajes: false,
            genericos,
        })
    }

    fn de_intel(modelo: u32, hoja_maxima: u32) -> Option<Hardware> {
        let hoja = cpuid(0xA, 0);
        let version = hoja.eax & 0xFF;
        let mut generales = (hoja.eax >> 8) & 0xFF;
        let ancho = (hoja.eax >> 16) & 0xFF;
        if version == 0 || generales == 0 || !(32..=63).contains(&ancho) {
            return None;
        }
        let cuantos_fijos = hoja.edx & 0x1F;
        let ancho_fijo = (hoja.edx >> 5) & 0xFF;
        let mut fijos = 0;
        if version >= 2 && (32..=63).contains(&ancho_fijo) {
            fijos = ((1u64 << cuantos_fijos) - 1) as u32;
            if version >= 5 {
                fijos |= hoja.ecx;
            }
        }
        // La hoja 0x23 dice los de este núcleo en los híbridos nuevos.
        if hoja_maxima >= 0x23 && cpuid(0x23, 0).eax & (1 << 1) != 0 {
            let propios = cpuid(0x23, 1);
            // Se usan los seguidos desde el primero.
            generales = propios.eax.trailing_ones();
            fijos = propios.ebx;
        }
        // CPUID 1 ECX bit 15: hay registro de capacidades de la PMU.
        let porcentajes = fijos & (1 << FIJO_RANURAS) != 0
            && cpuid(1, 0).ecx & (1 << 15) != 0
            && msr::leer_aqui(INTEL_CAPACIDADES).is_some_and(|v| v & (1 << 15) != 0);

        let mut genericos = [0; generico::CANTIDAD];
        // EBX: bit n puesto = el evento arquitectural n no existe.
        let existen = (hoja.eax >> 24) & 0xFF;
        for (n, codigo, evento) in [
            (0, 0x003C, generico::CICLOS),
            (1, 0x00C0, generico::INSTRUCCIONES),
            (3, 0x4F2E, generico::REFERENCIAS_CACHE),
            (4, 0x412E, generico::FALLOS_CACHE),
            (5, 0x00C4, generico::SALTOS),
            (6, 0x00C5, generico::SALTOS_FALLADOS),
        ] {
            if n < existen && hoja.ebx & (1 << n) == 0 {
                genericos[evento] = codigo;
            }
        }
        if fijos & (1 << 2) != 0 {
            genericos[generico::CICLOS_REFERENCIA] = 0x0300;
        }
        if fijos & (1 << FIJO_RANURAS) != 0 {
            genericos[generico::RANURAS] = 0x0400;
        }
        let eficiente = hoja_maxima < 0x1A || cpuid(0x1A, 0).eax >> 24 != 0x40;
        if !porcentajes && eficiente {
            // Los núcleos de eficiencia cuentan sus ranuras por evento.
            let [retiradas, mala, frente, fondo] = match modelo {
                0x86 | 0x96 | 0x9C => [0x00C2, 0x0673, 0x0071, 0x0074],
                0x97 | 0x9A | 0xB7 | 0xBA | 0xBE | 0xBF => [0x00C2, 0x0073, 0x0071, 0x0074],
                0xAA | 0xAC | 0xAF | 0xB5 | 0xB6 => [0x0072, 0x0073, 0x0071, 0x0074],
                0xBD | 0xC6 => [0x02C2, 0x0073, 0x019C, 0x02A4],
                _ => [0; 4],
            };
            genericos[generico::RANURAS_RETIRADAS] = retiradas;
            genericos[generico::RANURAS_MAL_ADIVINADAS] = mala;
            genericos[generico::RANURAS_ESPERA_FRENTE] = frente;
            genericos[generico::RANURAS_ESPERA_FONDO] = fondo;
        }
        Some(Hardware {
            amd: false,
            control: INTEL_CONTROL,
            contador: INTEL_CONTADOR,
            paso: 1,
            generales: generales.min(MAX_GENERALES),
            fijos,
            mascara_general: (1 << ancho) - 1,
            mascara_fijo: if fijos == 0 { 0 } else { (1 << ancho_fijo) - 1 },
            global: version >= 2,
            porcentajes,
            genericos,
        })
    }

    /// Contadores generales, fijos y de porcentaje de esta CPU.
    pub fn cantidades(&self) -> (u32, u32, bool) {
        (self.generales, self.fijos.count_ones(), self.porcentajes)
    }

    /// `true` si `evento` tiene una forma válida para esta CPU.
    pub fn admite(&self, evento: u64) -> bool {
        if evento & generico::MARCA != 0 {
            let numero = evento & !(generico::MARCA | BIT_USR | BIT_OS);
            return numero < generico::CANTIDAD as u64;
        }
        evento & !(if self.amd { MASCARA_AMD } else { MASCARA_COMUN }) == 0
    }

    /// Busca puesto para cada evento, en orden. Devuelve cuántos lo consiguieron.
    pub fn repartir(&self, eventos: &[u64], puestos: &mut [Puesto; CONTADORES]) -> usize {
        let mut siguiente = 0u32;
        let mut fijos_usados = 0u32;
        let mut puestos_dados = 0;
        for (puesto, &evento) in puestos.iter_mut().zip(eventos) {
            *puesto = self.puesto_para(evento, &mut siguiente, &mut fijos_usados);
            puestos_dados += usize::from(*puesto != Puesto::Nada);
        }
        puestos_dados
    }

    fn puesto_para(&self, evento: u64, siguiente: &mut u32, fijos_usados: &mut u32) -> Puesto {
        let mut modos = evento & (BIT_USR | BIT_OS);
        if modos == 0 {
            modos = BIT_USR | BIT_OS;
        }
        let codigo = if evento & generico::MARCA != 0 {
            let numero = (evento & !(generico::MARCA | BIT_USR | BIT_OS)) as usize;
            if self.porcentajes && (generico::RANURAS_RETIRADAS..=generico::RANURAS_ESPERA_FONDO).contains(&numero) {
                return Puesto::Porcentaje((numero - generico::RANURAS_RETIRADAS) as u8);
            }
            match self.genericos.get(numero) {
                Some(&codigo) if codigo != 0 => codigo,
                _ => return Puesto::Nada,
            }
        } else {
            evento & !(BIT_USR | BIT_OS)
        };
        if !self.amd && codigo & MODIFICADORES == 0 {
            let fijo = fijo_de(codigo & 0xFFFF);
            if let Some(n) = fijo.filter(|&n| self.fijos & (1 << n) != 0 && *fijos_usados & (1 << n) == 0) {
                *fijos_usados |= 1 << n;
                return Puesto::Fijo(n, u8::from(modos & BIT_OS != 0) | u8::from(modos & BIT_USR != 0) << 1);
            }
            if fijo.is_some_and(|n| n >= 2) {
                return Puesto::Nada;
            }
        }
        if *siguiente >= self.generales {
            return Puesto::Nada;
        }
        let n = *siguiente as u8;
        *siguiente += 1;
        Puesto::General(n, codigo | modos | BIT_EN)
    }

    fn control_de(&self, n: u8) -> u32 {
        self.control + self.paso * u32::from(n)
    }

    /// Lo que cuenta ahora el puesto, para restarlo después.
    #[inline]
    fn leer(&self, puesto: Puesto) -> u64 {
        match puesto {
            Puesto::General(n, _) => leer_msr(self.contador + self.paso * u32::from(n)) & self.mascara_general,
            Puesto::Fijo(n, _) => leer_msr(INTEL_FIJO + u32::from(n)) & self.mascara_fijo,
            Puesto::Porcentaje(_) | Puesto::Nada => 0,
        }
    }

    /// Programa los puestos en esta CPU, los pone a contar y deja en `base` de
    /// dónde parte cada uno. Interrupciones apagadas.
    pub fn cargar(&self, puestos: &[Puesto], base: &mut [u64; CONTADORES]) {
        let mut control_fijos = 0u64;
        let mut global = 0u64;
        for (puesto, base) in puestos.iter().zip(base.iter_mut()) {
            match *puesto {
                Puesto::General(n, control) => {
                    // SEGURIDAD: el contador existe (`repartir` no pasa de
                    // `generales`); se detiene antes de leer de dónde parte, y
                    // el control solo lleva bits permitidos y `EN`.
                    unsafe {
                        registros::escribir_msr(self.control_de(n), 0);
                        *base = self.leer(*puesto);
                        registros::escribir_msr(self.control_de(n), control);
                    }
                    global |= 1 << n;
                }
                Puesto::Fijo(n, modos) => {
                    *base = self.leer(*puesto);
                    control_fijos |= u64::from(modos) << (4 * u32::from(n));
                    global |= 1 << (GLOBAL_FIJOS + u32::from(n));
                }
                Puesto::Porcentaje(_) => {
                    *base = 0;
                    control_fijos |= 0b11 << (4 * u32::from(FIJO_RANURAS));
                    global |= GLOBAL_METRICAS | 1 << (GLOBAL_FIJOS + u32::from(FIJO_RANURAS));
                }
                Puesto::Nada => *base = 0,
            }
        }
        if global & GLOBAL_METRICAS != 0 {
            self.reiniciar_porcentajes();
        }
        // SEGURIDAD: los registros existen según lo detectado, y solo se
        // encienden contadores que existen.
        unsafe {
            if control_fijos != 0 {
                registros::escribir_msr(INTEL_CONTROL_FIJOS, control_fijos);
            }
            if self.global {
                registros::escribir_msr(if self.amd { AMD_CONTROL_GLOBAL } else { INTEL_CONTROL_GLOBAL }, global);
            }
        }
    }

    /// Las ranuras y sus porcentajes solo tienen sentido contados desde cero
    /// juntos.
    fn reiniciar_porcentajes(&self) {
        // SEGURIDAD: los dos registros existen si hay `porcentajes`.
        unsafe {
            registros::escribir_msr(INTEL_FIJO + u32::from(FIJO_RANURAS), 0);
            registros::escribir_msr(INTEL_METRICAS, 0);
        }
    }

    /// Suma a `acumulado` lo contado desde `base`, y la corre hasta ahora.
    pub fn plegar(&self, puestos: &[Puesto], base: &mut [u64; CONTADORES], acumulado: &mut [u64; CONTADORES]) {
        let hay_porcentajes = puestos.iter().any(|p| matches!(p, Puesto::Porcentaje(_)));
        let (ranuras, reparto) = if hay_porcentajes {
            let leido = (leer_msr(INTEL_FIJO + u32::from(FIJO_RANURAS)) & self.mascara_fijo, leer_msr(INTEL_METRICAS));
            self.reiniciar_porcentajes();
            leido
        } else {
            (0, 0)
        };
        for ((puesto, base), acumulado) in puestos.iter().zip(base.iter_mut()).zip(acumulado.iter_mut()) {
            let diferencia = match *puesto {
                Puesto::Nada => continue,
                // Se acaba de poner en cero con sus porcentajes.
                Puesto::Fijo(FIJO_RANURAS, _) if hay_porcentajes => ranuras,
                Puesto::Porcentaje(n) => {
                    let parte = (reparto >> (8 * u32::from(n))) & 0xFF;
                    (u128::from(ranuras) * u128::from(parte) / 0xFF) as u64
                }
                Puesto::General(..) | Puesto::Fijo(..) => {
                    let mascara =
                        if matches!(puesto, Puesto::Fijo(..)) { self.mascara_fijo } else { self.mascara_general };
                    let actual = self.leer(*puesto);
                    let diferencia = actual.wrapping_sub(*base) & mascara;
                    *base = actual;
                    diferencia
                }
            };
            *acumulado = acumulado.wrapping_add(diferencia);
        }
    }

    /// Detiene los puestos en esta CPU.
    pub fn descargar(&self, puestos: &[Puesto]) {
        for puesto in puestos {
            if let Puesto::General(n, _) = *puesto {
                // SEGURIDAD: poner a 0 el control detiene el contador; 0 es válido.
                unsafe { registros::escribir_msr(self.control_de(n), 0) };
            }
        }
        self.apagar_comunes();
    }

    fn apagar_comunes(&self) {
        // SEGURIDAD: los registros existen según lo detectado; 0 lo detiene todo.
        unsafe {
            if self.fijos != 0 {
                registros::escribir_msr(INTEL_CONTROL_FIJOS, 0);
            }
            if self.global {
                registros::escribir_msr(if self.amd { AMD_CONTROL_GLOBAL } else { INTEL_CONTROL_GLOBAL }, 0);
            }
        }
    }

    /// Deja todo detenido (el firmware pudo dejarlo corriendo).
    pub fn detener_todo(&self) {
        for n in 0..self.generales as u8 {
            // SEGURIDAD: el contador existe; 0 lo detiene.
            unsafe { registros::escribir_msr(self.control_de(n), 0) };
        }
        self.apagar_comunes();
    }

    /// Lee el puesto sin acumular (para `muestreo`).
    #[inline]
    pub fn valor(&self, puesto: Puesto) -> u64 {
        self.leer(puesto)
    }
}
