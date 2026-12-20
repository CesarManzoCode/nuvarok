//! Textos de los fallos: nombre y explicación de cada excepción del
//! procesador, y decodificación de códigos de error y registros.
//!
//! Todo escribe sobre un `core::fmt::Write` sin pedir memoria, para que sirva
//! también dentro de la pantalla de fallo del núcleo.

use core::fmt::{self, Write};

use crate::cpu::registros::{cr0, cr4, efer, rflags};

/// Lo que se sabe de una excepción del procesador.
#[derive(Clone, Copy)]
pub struct InfoExcepcion {
    pub sigla: &'static str,
    pub nombre: &'static str,
    pub explicacion: &'static str,
    /// El procesador empuja un código de error con esta excepción.
    pub con_codigo: bool,
}

const fn info(sigla: &'static str, nombre: &'static str, explicacion: &'static str, con_codigo: bool) -> InfoExcepcion {
    InfoExcepcion { sigla, nombre, explicacion, con_codigo }
}

/// Nombre y explicación de la excepción `vector`.
pub fn excepcion(vector: u64) -> InfoExcepcion {
    match vector {
        0 => info("#DE", "división por cero", "se dividió por cero o el cociente no cabe en el registro de destino", false),
        1 => info("#DB", "depuración", "paso a paso, punto de parada de hardware o dirección vigilada", false),
        2 => info("NMI", "interrupción no enmascarable", "aviso de hardware que no se puede ignorar (error de memoria o de bus, vigilante o parada)", false),
        3 => info("#BP", "punto de parada", "se ejecutó la instrucción int3", false),
        4 => info("#OF", "desborde", "se ejecutó into con la bandera OF encendida", false),
        5 => info("#BR", "rango excedido", "la instrucción bound halló un índice fuera de sus límites", false),
        6 => info("#UD", "instrucción no válida", "el procesador no reconoce o no permite la instrucción: código dañado o salto a datos", false),
        7 => info("#NM", "dispositivo no disponible", "se usó la FPU o una instrucción vectorial que está apagada", false),
        8 => info("#DF", "doble fallo", "ocurrió una excepción mientras se atendía otra y el procesador no pudo atender ninguna; suele ser un desborde de la pila del núcleo", true),
        9 => info("#CSO", "desborde de segmento del coprocesador", "excepción obsoleta que no debería ocurrir", false),
        10 => info("#TS", "TSS no válido", "el segmento de estado de tarea tiene un valor incorrecto", true),
        11 => info("#NP", "segmento ausente", "se cargó un segmento marcado como no presente", true),
        12 => info("#SS", "fallo de segmento de pila", "la pila usó una dirección no canónica o un segmento no presente", true),
        13 => info("#GP", "protección general", "instrucción privilegiada fuera del anillo 0, selector no válido, dirección no canónica o bit reservado en un registro", true),
        14 => info("#PF", "fallo de página", "se accedió a una dirección que no está mapeada o sin el permiso necesario", true),
        15 => info("#15", "vector reservado", "el procesador no define este vector", false),
        16 => info("#MF", "error de punto flotante x87", "una operación x87 produjo una excepción no enmascarada", false),
        17 => info("#AC", "alineación", "acceso desalineado con la comprobación de alineación encendida", true),
        18 => info("#MC", "machine check", "el hardware detectó un error que no pudo corregir (memoria, caché, bus o Infinity Fabric)", false),
        19 => info("#XM", "excepción SIMD", "una operación SSE o AVX produjo una excepción no enmascarada", false),
        20 => info("#VE", "excepción de virtualización", "una violación de las tablas anidadas se entregó al invitado", false),
        21 => info("#CP", "protección de flujo de control", "una instrucción de retorno o salto indirecto violó la pila sombra o las marcas de destino", true),
        28 => info("#HV", "inyección del hipervisor", "el hipervisor inyectó una excepción", false),
        29 => info("#VC", "comunicación con el monitor de máquinas virtuales", "un invitado con memoria cifrada necesita ayuda del monitor", true),
        30 => info("#SX", "seguridad", "el hipervisor o el procesador detectó una violación de seguridad", true),
        v if v < 32 => info("#??", "vector reservado", "el procesador no define este vector", false),
        0x100 => info("sys", "llamada al sistema", "el fallo ocurrió dentro de una llamada al sistema", false),
        _ => info("int", "interrupción", "interrupción externa o de un aparato", false),
    }
}

/// Escribe los nombres de los bits de `valor` que están en `tabla`, separados
/// por espacios; si no hay ninguno escribe `ninguna`.
pub fn escribir_bits(w: &mut dyn Write, valor: u64, tabla: &[(u64, &str)]) -> fmt::Result {
    let mut alguno = false;
    for (mascara, nombre) in tabla {
        if valor & mascara != 0 {
            if alguno {
                w.write_str(" ")?;
            }
            w.write_str(nombre)?;
            alguno = true;
        }
    }
    if !alguno {
        w.write_str("ninguna")?;
    }
    Ok(())
}

/// Código de error de un fallo de página, con palabras.
pub fn escribir_codigo_pf(w: &mut dyn Write, codigo: u64) -> fmt::Result {
    write!(w, "{codigo:#06x} = ")?;
    w.write_str(if codigo & 1 != 0 { "violación de permisos (la página existe)" } else { "página no presente" })?;
    w.write_str(if codigo & 2 != 0 { " · escritura" } else { " · lectura" })?;
    w.write_str(if codigo & 4 != 0 { " · modo usuario" } else { " · modo núcleo" })?;
    if codigo & 8 != 0 {
        w.write_str(" · bit reservado en las tablas de páginas (tablas dañadas)")?;
    }
    if codigo & 16 != 0 {
        w.write_str(" · búsqueda de instrucción")?;
    }
    if codigo & 32 != 0 {
        w.write_str(" · clave de protección")?;
    }
    if codigo & 64 != 0 {
        w.write_str(" · pila sombra")?;
    }
    if codigo & 0x8000 != 0 {
        w.write_str(" · SGX")?;
    }
    Ok(())
}

/// Código de error de #CP (protección de flujo de control, vector 21): qué
/// comprobación de la pila sombra falló (I-022).
pub fn escribir_codigo_cp(w: &mut dyn Write, codigo: u64) -> fmt::Result {
    write!(w, "{codigo:#06x} = ")?;
    w.write_str(match codigo & 0x7FFF {
        1 => "NEAR-RET: un `ret` encontró en la pila sombra otra dirección de retorno (dirección de retorno pisada)",
        2 => "FAR-RET/IRET: un `iret` o `ret` lejano no coincide con el cs/rip/ssp guardados en la pila sombra",
        3 => "ENDBRANCH: salto indirecto a un destino sin ENDBR",
        4 => "RSTORSSP: el testigo de restauración no es válido",
        5 => "SETSSBSY: el testigo del supervisor no es válido o ya está ocupado",
        _ => "código de #CP desconocido",
    })?;
    if codigo & 0x8000 != 0 {
        w.write_str(" · en un enclave (ENCL)")?;
    }
    Ok(())
}

/// Código de error de #GP, #SS, #NP y #TS: el selector que lo causó.
pub fn escribir_codigo_selector(w: &mut dyn Write, codigo: u64) -> fmt::Result {
    if codigo == 0 {
        return w.write_str("0 = sin selector (instrucción privilegiada, dirección no canónica o valor no válido)");
    }
    let tabla = match (codigo >> 1) & 3 {
        0 => "GDT",
        1 | 3 => "IDT",
        _ => "LDT",
    };
    write!(
        w,
        "{codigo:#06x} = selector índice {} en la {tabla}{}",
        codigo >> 3,
        if codigo & 1 != 0 { " · causa externa al programa" } else { "" }
    )
}

/// RFLAGS con los nombres de las banderas encendidas y avisos de lo importante.
pub fn escribir_rflags(w: &mut dyn Write, valor: u64) -> fmt::Result {
    const BANDERAS: [(u64, &str); 16] = [
        (rflags::CF, "CF"),
        (rflags::PF, "PF"),
        (rflags::AF, "AF"),
        (rflags::ZF, "ZF"),
        (rflags::SF, "SF"),
        (rflags::TF, "TF"),
        (rflags::IF, "IF"),
        (rflags::DF, "DF"),
        (rflags::OF, "OF"),
        (rflags::NT, "NT"),
        (rflags::RF, "RF"),
        (rflags::VM, "VM"),
        (rflags::AC, "AC"),
        (rflags::VIF, "VIF"),
        (rflags::VIP, "VIP"),
        (rflags::ID, "ID"),
    ];
    write!(w, "{valor:#06x} [")?;
    let mut alguna = false;
    for (mascara, nombre) in BANDERAS {
        if valor & mascara != 0 {
            if alguna {
                w.write_str(" ")?;
            }
            w.write_str(nombre)?;
            alguna = true;
        }
    }
    if alguna {
        w.write_str(" ")?;
    }
    write!(w, "IOPL={}]", (valor & rflags::IOPL) >> 12)?;
    if valor & rflags::IF == 0 {
        w.write_str(" interrupciones apagadas")?;
    }
    if valor & rflags::DF != 0 {
        w.write_str(" ¡DF encendida: debe ser 0 al entrar a Rust!")?;
    }
    Ok(())
}

/// CR0 con los nombres de sus bits.
pub fn escribir_cr0(w: &mut dyn Write, valor: u64) -> fmt::Result {
    write!(w, "{valor:#010x} [")?;
    escribir_bits(
        w,
        valor,
        &[
            (cr0::PE, "PE"),
            (cr0::MP, "MP"),
            (cr0::EM, "EM"),
            (cr0::TS, "TS"),
            (cr0::NE, "NE"),
            (cr0::WP, "WP"),
            (cr0::AM, "AM"),
            (cr0::PG, "PG"),
        ],
    )?;
    w.write_str("]")
}

/// CR4 con los nombres de sus bits.
pub fn escribir_cr4(w: &mut dyn Write, valor: u64) -> fmt::Result {
    write!(w, "{valor:#010x} [")?;
    escribir_bits(
        w,
        valor,
        &[
            (cr4::PAE, "PAE"),
            (cr4::PGE, "PGE"),
            (cr4::OSFXSR, "OSFXSR"),
            (cr4::OSXMMEXCPT, "OSXMMEXCPT"),
            (cr4::UMIP, "UMIP"),
            (cr4::FSGSBASE, "FSGSBASE"),
            (cr4::PCIDE, "PCIDE"),
            (cr4::OSXSAVE, "OSXSAVE"),
            (cr4::SMEP, "SMEP"),
            (cr4::SMAP, "SMAP"),
            (cr4::PKE, "PKE"),
            (cr4::CET, "CET"),
        ],
    )?;
    w.write_str("]")
}

/// EFER con los nombres de sus bits.
pub fn escribir_efer(w: &mut dyn Write, valor: u64) -> fmt::Result {
    write!(w, "{valor:#010x} [")?;
    escribir_bits(
        w,
        valor,
        &[(efer::SCE, "SCE"), (efer::LME, "LME"), (efer::LMA, "LMA"), (efer::NXE, "NXE"), (efer::SVME, "SVME")],
    )?;
    w.write_str("]")
}

/// Selector de segmento con su anillo.
pub fn escribir_selector(w: &mut dyn Write, nombre: &str, valor: u64) -> fmt::Result {
    write!(w, "{nombre}={:#06x} (anillo {})", valor & 0xFFFF, valor & 3)
}

/// Explicación de un fallo de página a partir de su código y la dirección.
/// Devuelve `None` si no hay nada útil que agregar.
pub fn interpretar_fallo_pagina(codigo: u64, direccion: u64, rip_es_usuario: bool) -> Option<&'static str> {
    let presente = codigo & 1 != 0;
    let escritura = codigo & 2 != 0;
    let usuario = codigo & 4 != 0 || rip_es_usuario;
    let instruccion = codigo & 16 != 0;
    let direccion_usuario = direccion < comun::arranque::disposicion::USUARIO_FIN;
    if codigo & 8 != 0 {
        return Some("las tablas de páginas tienen un bit reservado encendido: están dañadas");
    }
    if !presente && direccion < 0x1000 {
        return Some("desreferencia de un puntero nulo (o de un campo cercano a uno)");
    }
    if presente && instruccion && !usuario && direccion_usuario {
        return Some("el núcleo intentó ejecutar código de usuario (SMEP)");
    }
    if presente && !usuario && direccion_usuario {
        return Some("el núcleo tocó memoria de usuario fuera de las copias seguras (SMAP)");
    }
    if presente && instruccion {
        return Some("se intentó ejecutar una página sin permiso de ejecución (NX / W^X)");
    }
    if presente && escritura {
        return Some("escritura a una página de solo lectura (W^X o copia al escribir fallida)");
    }
    if !presente && instruccion {
        return Some("salto o retorno a una dirección sin código mapeado");
    }
    None
}
