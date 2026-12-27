//! Los mensajes del firmware (AIE2): sus operaciones, sus cuerpos como palabras
//! de 32 bits y los estados con que contesta.

use alloc::vec;
use alloc::vec::Vec;

pub const CREAR_CONTEXTO: u32 = 0x2;
pub const DESTRUIR_CONTEXTO: u32 = 0x3;
pub const EJECUTAR_CADENA_CF: u32 = 0x12;
pub const EJECUTAR_CADENA_DPU: u32 = 0x13;
pub const EJECUTAR_CADENA_NPU: u32 = 0x18;
pub const CONFIGURAR_UNIDADES: u32 = 0x11;
pub const DATOS_AIE: u32 = 0xE;
pub const VERSION_AIE: u32 = 0xF;
pub const SUSPENDER: u32 = 0x101;
pub const REANUDAR: u32 = 0x102;
pub const PASID_GESTION: u32 = 0x103;
pub const MAPEAR_MONTON: u32 = 0x106;
pub const VERSION_FIRMWARE: u32 = 0x108;
pub const AJUSTAR: u32 = 0x10A;
pub const ANOTAR_AVISOS: u32 = 0x10C;
pub const PROPIEDAD: u32 = 0x113;

pub const UNIDADES_MAXIMAS: usize = 32;

fn partes(v: u64) -> [u32; 2] {
    [v as u32, (v >> 32) as u32]
}

/// Un contexto en `columnas` columnas desde `primera`; `sobran` son las de la
/// partición que no pidió. Sin PASID: direcciona por el dominio del aparato.
pub fn crear_contexto(primera: u32, columnas: u32, sobran: u32, prioridad: u32) -> [u32; 7] {
    let donde = (primera & 0xff) | (columnas & 0xff) << 8 | (sobran & 0xff) << 16;
    // Un solo par de colas.
    [1, donde, 1, 0, 0, 0, prioridad]
}

pub fn mapear_monton(contexto: u32, direccion: u64, bytes: u64) -> [u32; 5] {
    let ([dl, dh], [bl, bh]) = (partes(direccion), partes(bytes));
    [contexto, dl, dh, bl, bh]
}

/// Una unidad: su configuración (dirección en el montón, en bloques de 32 KiB)
/// y su función.
pub fn configurar_unidades(unidades: &[(u64, u8)]) -> Vec<u32> {
    let mut m = vec![0u32; 1 + UNIDADES_MAXIMAS];
    m[0] = unidades.len().min(UNIDADES_MAXIMAS) as u32;
    for (hueco, (direccion, funcion)) in m[1..].iter_mut().zip(unidades) {
        *hueco = (((direccion >> 15) & 0x1_ffff) as u32) | u32::from(*funcion) << 17;
    }
    m
}

pub fn ajustar(tipo: u32, valor: u64) -> [u32; 3] {
    let [l, h] = partes(valor);
    [tipo, l, h]
}

pub fn anotar_avisos(direccion: u64, bytes: u32) -> [u32; 3] {
    let [l, h] = partes(direccion);
    [l, h, bytes]
}

/// Cuota de tiempo de todos los contextos, en µs.
pub fn cuota(us: u32) -> [u32; 5] {
    [0, 0xff, 0, us, 0]
}

/// Lo que se ejecuta en una unidad.
pub struct Orden<'a> {
    pub unidad: u32,
    /// Dirección y bytes del programa; `None` para una unidad de flujo de control.
    pub programa: Option<(u64, u32)>,
    pub argumentos: &'a [u32],
}

pub const ARGUMENTOS_CF: usize = 19;
pub const ARGUMENTOS_DPU: usize = 34;
pub const ARGUMENTOS_NPU: usize = 26;

/// La ranura de una cadena de una orden: su operación y sus palabras. `npu`: el
/// firmware usa el formato común (`ORDEN_NPU`).
pub fn ranura(o: &Orden<'_>, npu: bool) -> Option<(u32, Vec<u32>)> {
    let n = u32::try_from(o.argumentos.len()).ok()?;
    let maximo = match (npu, o.programa) {
        (_, None) => ARGUMENTOS_CF,
        (false, Some(_)) => ARGUMENTOS_DPU,
        (true, Some(_)) => ARGUMENTOS_NPU,
    };
    if o.argumentos.len() > maximo {
        return None;
    }
    let (operacion, mut m) = if npu {
        // Tipo, programa, áreas de guardar y restaurar (ninguna), sus tamaños,
        // propiedades, unidad y argumentos.
        let (tipo, direccion, bytes) = o.programa.map_or((1, 0, 0), |(d, b)| (2, d, b));
        let [dl, dh] = partes(direccion);
        (EJECUTAR_CADENA_NPU, vec![tipo, dl, dh, 0, 0, 0, 0, bytes, 0, 0, 0, o.unidad, n])
    } else {
        match o.programa {
            Some((direccion, bytes)) => {
                let [dl, dh] = partes(direccion);
                (EJECUTAR_CADENA_DPU, vec![dl, dh, bytes, 0, o.unidad, n])
            }
            None => (EJECUTAR_CADENA_CF, vec![o.unidad, n]),
        }
    };
    m.extend_from_slice(o.argumentos);
    Some((operacion, m))
}

/// El pedido que apunta a una cadena en el montón.
pub fn cadena(direccion: u64, bytes: u32, npu: bool) -> Vec<u32> {
    let [l, h] = partes(direccion);
    if npu { vec![0, 0, l, h, bytes, 1] } else { vec![l, h, bytes, 1] }
}

pub fn nombre_estado(e: u32) -> &'static str {
    match e {
        0 => "bien",
        0x100_0001 => "saturación en el arreglo",
        0x100_0002 => "error de coma flotante",
        0x100_0003 => "error de flujo entre casillas",
        0x100_0004 => "acceso inválido",
        0x100_0005 => "error de bus",
        0x100_0006 => "instrucción inválida",
        0x100_0007 => "error de memoria (ECC)",
        0x100_0008 => "error de candado",
        0x100_0009 => "error de DMA",
        0x100_000a => "error de paridad",
        0x100_000b => "error de configuración de energía",
        0x200_0006 => "el firmware está ocupado",
        0x200_0007 => "hay programas activos",
        0x300_0002 => "instrucción de programa inválida",
        0x300_0003 => "no se pudo cargar la configuración de la unidad",
        0x400_0001 => "búfer de entrada inválido",
        0x400_0002 => "orden inválida",
        0x400_0003 => "parámetro inválido",
        0x400_0006 => "operación inválida",
        _ => "error del firmware",
    }
}
