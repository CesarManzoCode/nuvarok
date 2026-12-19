//! Decodificación mínima de escrituras a MMIO del invitado.
//!
//! Para entregar una escritura atrapada como paquete sin detener al
//! procesador virtual, el núcleo necesita el valor escrito y el largo de la
//! instrucción. Con los bytes que deja la decodificación asistida (manual
//! AMD64, vol. 2, 15.8.4) se reconocen solo las formas de `MOV` a memoria que
//! usan los manejadores de aparatos:
//!
//! - `88 /r` y `89 /r`: `MOV r/m, reg`.
//! - `C6 /0 ib` y `C7 /0 iw/id`: `MOV r/m, imm`.
//!
//! con los prefijos 66, 67, de segmento y REX. Cualquier otra instrucción
//! (también con LOCK, que en `MOV` es #UD, o con REP) devuelve `None` y la
//! salida va al usuario, que la emula.

/// Escritura decodificada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Escritura {
    /// Bytes escritos: 1, 2, 4 u 8.
    pub tamano: u8,
    /// Valor escrito (solo los bytes bajos según `tamano`).
    pub valor: u64,
    /// Largo de la instrucción en bytes.
    pub largo: u8,
}

/// Modo del código del invitado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    /// Modo largo de 64 bits (EFER.LMA y CS.L).
    Bits64,
    /// Protegido o compatibilidad con CS.D = 1.
    Bits32,
    /// Real, virtual 8086 o protegido con CS.D = 0.
    Bits16,
}

/// Registros generales del invitado en el orden de la codificación x86
/// (rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15).
pub type Registros = [u64; 16];

fn mascara(tamano: u8) -> u64 {
    match tamano {
        1 => 0xFF,
        2 => 0xFFFF,
        4 => 0xFFFF_FFFF,
        _ => u64::MAX,
    }
}

/// Decodifica `bytes[..cantidad]` como una escritura `MOV` a memoria.
pub fn escritura(bytes: &[u8], cantidad: usize, modo: Modo, registros: &Registros) -> Option<Escritura> {
    let bytes = bytes.get(..cantidad.min(15))?;
    let mut i = 0usize;
    let mut prefijo_operando = false;
    let mut prefijo_direccion = false;
    let mut rex: u8 = 0;

    // Prefijos (REX solo en 64 bits y justo antes del código de operación).
    loop {
        let b = *bytes.get(i)?;
        match b {
            0x66 => prefijo_operando = true,
            0x67 => prefijo_direccion = true,
            0x26 | 0x2E | 0x36 | 0x3E | 0x64 | 0x65 => {}
            0x40..=0x4F if modo == Modo::Bits64 => {
                rex = b;
                i += 1;
                break;
            }
            _ => break,
        }
        i += 1;
    }

    let rex_w = rex & 0x08 != 0;
    let rex_r = rex & 0x04 != 0;

    let operacion = *bytes.get(i)?;
    i += 1;
    let tamano_operando: u8 = match modo {
        Modo::Bits64 if rex_w => 8,
        Modo::Bits64 | Modo::Bits32 => {
            if prefijo_operando {
                2
            } else {
                4
            }
        }
        Modo::Bits16 => {
            if prefijo_operando {
                4
            } else {
                2
            }
        }
    };
    let (tamano, inmediato) = match operacion {
        0x88 => (1, 0),
        0x89 => (tamano_operando, 0),
        0xC6 => (1, 1),
        0xC7 => (tamano_operando, if tamano_operando == 2 { 2 } else { 4 }),
        _ => return None,
    };

    let modrm = *bytes.get(i)?;
    i += 1;
    let md = modrm >> 6;
    let reg = (modrm >> 3) & 7;
    let rm = modrm & 7;
    if md == 3 {
        // Registro a registro: no es un acceso a memoria.
        return None;
    }
    if (operacion == 0xC6 || operacion == 0xC7) && reg != 0 {
        return None;
    }

    // Largo de la dirección efectiva.
    let direccion_16 = match modo {
        Modo::Bits64 => false,
        Modo::Bits32 => prefijo_direccion,
        Modo::Bits16 => !prefijo_direccion,
    };
    let desplazamiento = if direccion_16 {
        match md {
            0 if rm == 6 => 2,
            0 => 0,
            1 => 1,
            _ => 2,
        }
    } else {
        let mut d = match md {
            0 if rm == 5 => 4,
            0 => 0,
            1 => 1,
            _ => 4,
        };
        if rm == 4 {
            let sib = *bytes.get(i)?;
            i += 1;
            if md == 0 && sib & 7 == 5 {
                d = 4;
            }
        }
        d
    };
    i += desplazamiento;

    let valor = if inmediato == 0 {
        let numero = usize::from(reg) + if rex_r { 8 } else { 0 };
        if tamano == 1 && rex == 0 && (4..8).contains(&numero) {
            // Sin REX, los registros 4..7 de 8 bits son AH, CH, DH y BH.
            (registros[numero - 4] >> 8) & 0xFF
        } else {
            registros[numero] & mascara(tamano)
        }
    } else {
        let datos = bytes.get(i..i + inmediato)?;
        i += inmediato;
        let mut crudo = [0u8; 8];
        crudo[..inmediato].copy_from_slice(datos);
        let v = u64::from_le_bytes(crudo);
        let v = if inmediato == 4 && tamano == 8 { (v as u32 as i32 as i64) as u64 } else { v };
        v & mascara(tamano)
    };

    if i > bytes.len() {
        return None;
    }
    Some(Escritura { tamano, valor, largo: i as u8 })
}
