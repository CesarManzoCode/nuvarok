//! Lo que cambia entre fabricantes en los bancos de machine check: qué exige
//! cada error, cómo se llama cada banco y cómo se leen sus códigos.
//!
//! Intel (SDM vol. 3B, caps. 16 y 17, I-061): con `MCG_CAP` bit 24 (SER) los
//! bits 56 (S) y 55 (AR) de `STATUS` separan los no corregidos: sin S, solo
//! avisa que un dato se dañó y nadie lo ha usado; con S y sin AR, se puede
//! seguir y conviene apartar la memoria; con los dos, la instrucción no puede
//! seguir sin ese dato. `MISC` bits 8:6 dicen qué clase de dirección trae `ADDR`
//! (2 = física) y 5:0 su bit menos significativo válido.

use core::fmt::{self, Write};

use super::mca::{ST_ADDRV, ST_EN, ST_MISCV, ST_OVER, ST_PCC, ST_UC};
use crate::cpu::caracteristicas;

/// `MCG_CAP`: hay recuperación por software (SER).
pub(crate) const CAP_SER: u64 = 1 << 24;
const ST_AVISADO: u64 = 1 << 56;
const ST_ACCION: u64 = 1 << 55;
/// Códigos de los errores que se pueden recuperar: el programa leyó un dato o
/// buscó una instrucción en memoria dañada.
const LECTURA_DE_DATO: u64 = 0x134;
const LECTURA_DE_INSTRUCCION: u64 = 0x150;

/// Lo que exige un error de un Intel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gravedad {
    Corregido,
    /// No corregido que nadie ha usado y que no dispara #MC.
    SinUsar,
    /// Dispara #MC pero se puede seguir.
    Seguible,
    /// La instrucción en curso no puede seguir sin el dato perdido.
    DatoPerdido,
    Fatal(&'static str),
}

/// Clasifica el `STATUS` de un Intel. `ser`: `MCG_CAP` anuncia `CAP_SER`.
pub(crate) fn gravedad_intel(status: u64, ser: bool) -> Gravedad {
    if status & ST_UC == 0 {
        return Gravedad::Corregido;
    }
    if status & ST_PCC != 0 {
        return Gravedad::Fatal("PCC: el contexto del procesador está dañado y no se puede seguir");
    }
    if !ser {
        return if status & ST_EN != 0 { Gravedad::Fatal("UC: error no corregido") } else { Gravedad::SinUsar };
    }
    match (status & ST_AVISADO != 0, status & ST_ACCION != 0) {
        (false, _) => Gravedad::SinUsar,
        (true, false) => Gravedad::Seguible,
        (true, true) if status & ST_OVER != 0 => {
            Gravedad::Fatal("hubo más de un error no corregido en el banco y se perdió cuál era el primero")
        }
        (true, true) if matches!(status & 0xEFFF, LECTURA_DE_DATO | LECTURA_DE_INSTRUCCION) => Gravedad::DatoPerdido,
        (true, true) => Gravedad::Fatal("el error exige una acción que no se conoce"),
    }
}

/// Página física del error de un Intel, si el banco la da como dirección física.
pub(crate) fn pagina_intel(status: u64, addr: u64, misc: u64) -> Option<u64> {
    let hay = status & ST_ADDRV != 0 && status & ST_MISCV != 0 && (misc >> 6) & 7 == 2;
    let bits = caracteristicas().bits_fisicos.clamp(32, 52);
    hay.then_some(addr & ((1 << bits) - 1) & !0xFFF)
}

/// Errores que los procesadores anotan sin que haya pasado nada.
pub(super) fn es_falso(banco: usize, status: u64, ipid: u64) -> bool {
    let c = caracteristicas();
    if c.es_intel() {
        // Erratas HSD131, HSM142, HSW131, BDM48 y SKX37: paridad interna
        // corregida en el banco 0.
        return c.familia == 6
            && matches!(c.modelo, 0x3C | 0x3D | 0x45 | 0x46 | 0x55)
            && banco == 0
            && status & 0xA000_0000_FFFF_FFFF == 0x8000_0000_000F_0005;
    }
    // Antes de Zen, el puente norte anota cada fallo de la tabla de la GART.
    if c.sigue_a_amd() && c.familia < 0x17 {
        return banco == 4 && (status >> 16) & 0x1F == 5;
    }
    // Errata 1114, Zen y Zen+ (modelos 10h a 2Fh): coincidencia múltiple en el BTB L1.
    c.es_amd()
        && c.familia == 0x17
        && matches!(c.modelo, 0x10..=0x2F)
        && es_busqueda_de_instrucciones(ipid)
        && (status >> 16) & 0x3F == 10
}

/// El banco es de búsqueda de instrucciones (SMCA).
pub(super) fn es_busqueda_de_instrucciones(ipid: u64) -> bool {
    (ipid >> 32) & 0xFFF == 0xB0 && ipid >> 48 == 1
}

/// Qué bloque del procesador informa el banco.
pub(crate) fn nombre_banco(banco: u8, ipid: u64) -> &'static str {
    let c = caracteristicas();
    if ipid != 0 {
        return crate::fallos::nombre_bloque(ipid);
    }
    if !c.sigue_a_amd() || c.familia >= 0x17 {
        return "el procesador";
    }
    match banco {
        0 => "caché de datos (DC)",
        1 => "caché de instrucciones (IC)",
        2 => "unidad de bus y caché L2 (BU)",
        3 => "carga y almacenamiento (LS)",
        4 => "puente norte (NB): memoria, L3 y enlaces",
        5 => "ejecución (EX)",
        6 => "punto flotante (FP)",
        _ => "bloque desconocido",
    }
}

/// Tipo de error según los 16 bits bajos de `STATUS`, con los que son solo de
/// Intel; los comunes los dice `fallos::escribir_codigo_error`.
pub(crate) fn escribir_codigo(w: &mut dyn Write, codigo: u16) -> fmt::Result {
    if !caracteristicas().es_intel() {
        return crate::fallos::escribir_codigo_error(w, codigo);
    }
    // Bit 12: el banco deja de contar los repetidos; no es parte del código.
    let codigo = codigo & 0xEFFF;
    let memoria = |w: &mut dyn Write, quien: &str| {
        let operacion = match (codigo >> 4) & 7 {
            0 => "petición genérica",
            1 => "lectura",
            2 => "escritura",
            3 => "dirección u orden",
            4 => "repaso de la memoria",
            _ => "operación reservada",
        };
        write!(w, "{quien}: {operacion}")?;
        match codigo & 0xF {
            0xF => w.write_str(", canal desconocido"),
            canal => write!(w, ", canal {canal}"),
        }
    };
    match codigo {
        0x0005 => w.write_str("paridad interna"),
        0x0006 => w.write_str("el modo SMM ejecutó código de fuera de su memoria"),
        0x0400 => w.write_str("temporizador interno: el procesador dejó de avanzar"),
        0x0E0B => w.write_str("error de E/S"),
        0x000C..=0x000F => write!(w, "caché, nivel {}", codigo & 3),
        c if c & 0xFF80 == 0x0080 => memoria(w, "controlador de memoria"),
        c if c & 0xFF80 == 0x0280 => memoria(w, "memoria que hace de caché de otra"),
        c if c & 0xFC00 == 0x0400 => w.write_str("interno sin clasificar"),
        _ => crate::fallos::escribir_codigo_error(w, codigo),
    }
}
