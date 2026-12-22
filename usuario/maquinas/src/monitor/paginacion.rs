//! Traducción de una dirección lineal del invitado recorriendo sus tablas de
//! páginas (sin paginación, 32 bits, PAE, 4 y 5 niveles), como lo haría su
//! procesador, con los bits de accedida y sucia.

use biblioteca::interfaz::virtualizacion::SistemaInvitado;

use crate::plataforma::memoria::Ram;

const CR0_WP: u64 = 1 << 16;
const CR0_PG: u64 = 1 << 31;
const CR4_PSE: u64 = 1 << 4;
const CR4_PAE: u64 = 1 << 5;
const CR4_LA57: u64 = 1 << 12;
pub const EFER_LMA: u64 = 1 << 10;

const PRESENTE: u64 = 1;
const ESCRITURA: u64 = 1 << 1;
const USUARIO: u64 = 1 << 2;
const ACCEDIDA: u64 = 1 << 5;
const SUCIA: u64 = 1 << 6;
const GRANDE: u64 = 1 << 7;
const SIN_EJECUTAR: u64 = 1 << 63;
const FISICA: u64 = 0x000F_FFFF_FFFF_F000;

/// Por qué no se pudo traducir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinTraduccion {
    /// #PF del invitado con este código de error.
    Fallo(u32),
    /// Una tabla de páginas está fuera de la memoria.
    Tabla(u64),
}

struct Recorrido {
    /// Permisos acumulados de todos los niveles.
    permisos: u64,
    sin_ejecutar: bool,
    /// Entradas usadas, para marcarlas si el acceso vale.
    entradas: [u64; 5],
    cantidad: usize,
}

/// La dirección física del invitado de `lineal`.
pub fn traducir(ram: &Ram, s: &SistemaInvitado, lineal: u64, escritura: bool, ejecucion: bool) -> Result<u64, SinTraduccion> {
    if s.cr0 & CR0_PG == 0 {
        return Ok(lineal & 0xFFFF_FFFF);
    }
    let usuario = s.cpl == 3;
    let codigo = (u32::from(escritura) << 1) | (u32::from(usuario) << 2) | (u32::from(ejecucion) << 4);
    let ancha = s.efer & EFER_LMA != 0 || s.cr4 & CR4_PAE != 0;
    let mut r = Recorrido { permisos: ESCRITURA | USUARIO, sin_ejecutar: false, entradas: [0; 5], cantidad: 0 };

    // (tabla actual, desplazamiento en bits del índice de este nivel)
    let (mut tabla, mut bits) = if s.efer & EFER_LMA != 0 {
        (s.cr3 & FISICA, if s.cr4 & CR4_LA57 != 0 { 48 } else { 39 })
    } else if ancha {
        // PAE: las cuatro entradas del directorio de punteros no llevan
        // permisos ni bits de accedida.
        let d = (s.cr3 & 0xFFFF_FFE0) + ((lineal >> 30) & 3) * 8;
        let e = ram.leer_u64(d).map_err(|_| SinTraduccion::Tabla(d))?;
        if e & PRESENTE == 0 {
            return Err(SinTraduccion::Fallo(codigo));
        }
        (e & FISICA, 21)
    } else {
        (s.cr3 & 0xFFFF_F000, 22)
    };
    let por_nivel = if ancha { 9 } else { 10 };

    let fisica = loop {
        let indice = (lineal >> bits) & ((1 << por_nivel) - 1);
        let d = tabla + indice * if ancha { 8 } else { 4 };
        let e = if ancha { ram.leer_u64(d) } else { ram.leer_u32(d).map(u64::from) }.map_err(|_| SinTraduccion::Tabla(d))?;
        if e & PRESENTE == 0 {
            return Err(SinTraduccion::Fallo(codigo));
        }
        r.permisos &= e;
        r.sin_ejecutar |= ancha && e & SIN_EJECUTAR != 0;
        r.entradas[r.cantidad] = d;
        r.cantidad += 1;
        let grande = e & GRANDE != 0
            && (bits == 21 || (bits == 30 && ancha) || (bits == 22 && !ancha && s.cr4 & CR4_PSE != 0));
        if bits == 12 || grande {
            let resto = (1u64 << bits) - 1;
            let base = if !ancha && grande {
                // PSE de 36 bits: los bits 13 a 20 son los 32 a 39.
                (e & 0xFFC0_0000) | ((e & 0x001F_E000) << 19)
            } else {
                e & FISICA & !resto
            };
            break base | (lineal & resto);
        }
        tabla = e & if ancha { FISICA } else { 0xFFFF_F000 };
        bits -= por_nivel;
    };

    let prohibido = (usuario && r.permisos & USUARIO == 0)
        || (escritura && r.permisos & ESCRITURA == 0 && (usuario || s.cr0 & CR0_WP != 0))
        || (ejecucion && r.sin_ejecutar);
    if prohibido {
        return Err(SinTraduccion::Fallo(codigo | 1));
    }
    for (i, &d) in r.entradas[..r.cantidad].iter().enumerate() {
        let bits = ACCEDIDA | if escritura && i + 1 == r.cantidad { SUCIA } else { 0 };
        ram.marcar(d, bits, ancha).map_err(|_| SinTraduccion::Tabla(d))?;
    }
    Ok(fisica)
}
