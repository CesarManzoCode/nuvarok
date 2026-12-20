//! Fallo de un programa: lo que se muestra cuando una excepción de modo
//! usuario no tiene quien la atienda y el proceso termina (D-035).
//!
//! No usa la pantalla de fallo del núcleo: el sistema sigue. Se muestra en la
//! consola, de una sola vez para que no se mezcle con otras CPU, y una línea
//! resumen queda en el registro. Contiene el nombre del proceso y del hilo, la
//! excepción con su nombre y explicación, el código de error decodificado, la
//! dirección y qué región es, los registros, los bytes de código en `rip`, el
//! contenido de la pila y la cadena de llamadas del programa. Si el programa
//! registró su archivo ELF con `ProcesoSimbolos`, la cadena lleva los nombres
//! de sus funciones.
//!
//! Los símbolos y la pila se leen sin tomar ningún candado de larga duración:
//! el candado de `simbolos` se suelta antes de leer el ELF, porque leer puede
//! esperar a un paginador.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::{self, Write};

use comun::arranque::disposicion::{USUARIO_FIN, USUARIO_INICIO};
use comun::elf::Elf;

use super::texto;
use crate::avisos::Excepcion;
use crate::cpu::entradas::MarcoInterrupcion;
use crate::cpu::{percpu, registros};
use crate::tareas::{self, Hilo};

/// Mayor ELF de programa que se carga para simbolizar.
const MAX_ELF: u64 = 32 << 20;
/// Marcos de la cadena de llamadas del programa.
const MAX_CADENA: usize = 32;
/// Palabras de pila que se muestran.
const PALABRAS_PILA: usize = 16;
/// Mayor tamaño del bloque de texto.
const MAX_BLOQUE: usize = 32 * 1024;

/// Texto que crece sin abortar si falta memoria: al llegar al tope o al no
/// poder crecer, deja de agregar y lo marca.
struct Bloque {
    texto: String,
    completo: bool,
}

impl fmt::Write for Bloque {
    fn write_str(&mut self, nuevo: &str) -> fmt::Result {
        if !self.completo || self.texto.len() + nuevo.len() > MAX_BLOQUE || self.texto.try_reserve(nuevo.len()).is_err() {
            self.completo = false;
            return Err(fmt::Error);
        }
        self.texto.push_str(nuevo);
        Ok(())
    }
}

/// Imagen ELF de un programa, leída de la memoria donde lo registró
/// `ProcesoSimbolos`.
struct ElfPrograma {
    datos: Vec<u8>,
    base: u64,
    tamano_imagen: u64,
}

impl ElfPrograma {
    fn cargar(hilo: &Arc<Hilo>) -> Option<ElfPrograma> {
        let (memoria, desplazamiento, largo, base) = {
            let guarda = hilo.proceso().simbolos().lock();
            let simbolos = guarda.as_ref()?;
            (simbolos.memoria.clone(), simbolos.desplazamiento, simbolos.largo, simbolos.base)
        };
        if largo == 0 || largo > MAX_ELF {
            return None;
        }
        let largo = usize::try_from(largo).ok()?;
        let mut datos: Vec<u8> = Vec::new();
        datos.try_reserve_exact(largo).ok()?;
        datos.resize(largo, 0);
        memoria.leer(desplazamiento, &mut datos).ok()?;
        let tamano_imagen = Elf::leer(&datos).ok()?.tamano_imagen();
        Some(ElfPrograma { datos, base, tamano_imagen })
    }

    /// `true` si `direccion` está dentro de la imagen cargada del programa.
    fn contiene(&self, direccion: u64) -> bool {
        direccion >= self.base && direccion - self.base < self.tamano_imagen
    }

    /// Escribe `nombre+0xdesplazamiento` o, si no hay símbolo, `imagen+0xdesplazamiento`.
    fn escribir_simbolo(&self, w: &mut dyn Write, direccion: u64) -> fmt::Result {
        if !self.contiene(direccion) {
            return Ok(());
        }
        let relativa = direccion - self.base;
        if let Ok(elf) = Elf::leer(&self.datos) {
            if let Some((nombre, dentro)) = elf.simbolo_en(relativa) {
                comun::nombres::escribir_legible(nombre, w)?;
                return write!(w, "+{dentro:#x}");
            }
        }
        write!(w, "imagen+{relativa:#x}")
    }
}

/// Lee `destino.len()` bytes del espacio del programa, empezando en `direccion`.
fn leer_usuario(hilo: &Arc<Hilo>, direccion: u64, destino: &mut [u8]) -> bool {
    let largo = destino.len() as u64;
    if direccion < USUARIO_INICIO || direccion.checked_add(largo).is_none_or(|fin| fin > USUARIO_FIN) {
        return false;
    }
    let es_actual = tareas::hilo_actual_opcional().is_some_and(|actual| Arc::ptr_eq(&actual, hilo));
    if es_actual {
        crate::llamadas::usuario::leer_en(direccion, destino).is_ok()
    } else {
        hilo.proceso().espacio().leer(direccion, destino).is_ok()
    }
}

fn palabra(bytes: &[u8], desde: usize) -> u64 {
    let mut octetos = [0u8; 8];
    octetos.copy_from_slice(&bytes[desde..desde + 8]);
    u64::from_le_bytes(octetos)
}

fn escribir_region(w: &mut dyn Write, direccion: u64, elf: Option<&ElfPrograma>) -> fmt::Result {
    if direccion < 0x1000 {
        write!(w, "puntero nulo + {direccion:#x}")
    } else if direccion < USUARIO_INICIO {
        w.write_str("zona baja nunca mapeada (bajo 64 KiB)")
    } else if direccion >= USUARIO_FIN {
        w.write_str("dirección del núcleo o no canónica: un programa no puede usarla")
    } else if let Some(elf) = elf.filter(|e| e.contiene(direccion)) {
        write!(w, "imagen del programa, base + {:#x}", direccion - elf.base)
    } else {
        w.write_str("espacio de usuario")
    }
}

/// Escribe `direccion` y, si hay símbolos, su nombre.
fn escribir_direccion(w: &mut dyn Write, direccion: u64, elf: Option<&ElfPrograma>) -> fmt::Result {
    write!(w, "{direccion:#018x}")?;
    if let Some(elf) = elf.filter(|e| e.contiene(direccion)) {
        w.write_str("  ")?;
        elf.escribir_simbolo(w, direccion)?;
    }
    Ok(())
}

fn componer(
    b: &mut Bloque,
    hilo: &Arc<Hilo>,
    marco: &MarcoInterrupcion,
    excepcion: &Excepcion,
    elf: Option<&ElfPrograma>,
) -> fmt::Result {
    let proceso = hilo.proceso();
    let vector = u64::from(excepcion.vector);
    let info = texto::excepcion(vector);

    writeln!(b, "\x1b[91m== FALLO DE PROGRAMA ==\x1b[0m")?;
    writeln!(
        b,
        "programa: proceso {} «{}» · hilo {} «{}» · CPU {}",
        proceso.id(),
        proceso.nombre(),
        hilo.id(),
        hilo.nombre(),
        percpu::id_para_candado()
    )?;
    writeln!(b, "excepción: {} (vector {}) {}", info.sigla, vector, info.nombre)?;
    writeln!(b, "  {}", info.explicacion)?;
    if info.con_codigo {
        write!(b, "código de error: ")?;
        match vector {
            14 => texto::escribir_codigo_pf(b, excepcion.codigo)?,
            21 => texto::escribir_codigo_cp(b, excepcion.codigo)?,
            10..=13 => texto::escribir_codigo_selector(b, excepcion.codigo)?,
            _ => write!(b, "{:#x}", excepcion.codigo)?,
        }
        writeln!(b)?;
    }
    if vector == 21 {
        let info = hilo.cet().info(core::ptr::eq(Arc::as_ptr(hilo), crate::tareas::hilo_actual_crudo()));
        writeln!(
            b,
            "pila sombra de usuario: puntero {:#018x} en la región {:#x}..{:#x}",
            info.ssp,
            info.base,
            info.base + info.tamano
        )?;
    }
    if vector == 14 {
        write!(b, "dirección del fallo: {:#018x} → ", excepcion.direccion)?;
        escribir_region(b, excepcion.direccion, elf)?;
        writeln!(b)?;
        if let Some(explicacion) = texto::interpretar_fallo_pagina(excepcion.codigo, excepcion.direccion, true) {
            writeln!(b, "  {explicacion}")?;
        }
    }
    if excepcion.motivo_fallo != 0 {
        writeln!(b, "motivo interno del fallo de página: {:#x}", excepcion.motivo_fallo)?;
    }
    write!(b, "rip = ")?;
    escribir_direccion(b, marco.rip, elf)?;
    writeln!(b)?;
    if elf.is_none() {
        writeln!(b, "  (el programa no registró su ELF con ProcesoSimbolos: la cadena lleva solo direcciones)")?;
    }

    // Registros.
    writeln!(b, "rax={:#018x} rbx={:#018x} rcx={:#018x} rdx={:#018x}", marco.rax, marco.rbx, marco.rcx, marco.rdx)?;
    writeln!(b, "rsi={:#018x} rdi={:#018x} rbp={:#018x} rsp={:#018x}", marco.rsi, marco.rdi, marco.rbp, marco.rsp)?;
    writeln!(b, "r8 ={:#018x} r9 ={:#018x} r10={:#018x} r11={:#018x}", marco.r8, marco.r9, marco.r10, marco.r11)?;
    writeln!(b, "r12={:#018x} r13={:#018x} r14={:#018x} r15={:#018x}", marco.r12, marco.r13, marco.r14, marco.r15)?;
    write!(b, "rflags = ")?;
    texto::escribir_rflags(b, marco.rflags)?;
    writeln!(b)?;
    let es_actual = tareas::hilo_actual_opcional().is_some_and(|actual| Arc::ptr_eq(&actual, hilo));
    if es_actual {
        writeln!(
            b,
            "fs_base={:#018x} gs_base={:#018x}",
            registros::leer_msr(registros::msr::FS_BASE),
            registros::leer_msr(registros::msr::KERNEL_GS_BASE)
        )?;
    }

    // Bytes de código en rip.
    let mut antes = [0u8; 8];
    let mut despues = [0u8; 16];
    let hay_antes = leer_usuario(hilo, marco.rip.wrapping_sub(8), &mut antes);
    let hay_despues = leer_usuario(hilo, marco.rip, &mut despues);
    write!(b, "código en rip:")?;
    if hay_despues {
        if hay_antes {
            for byte in antes {
                write!(b, " {byte:02x}")?;
            }
        }
        write!(b, " {{{:02x}}}", despues[0])?;
        for byte in &despues[1..] {
            write!(b, " {byte:02x}")?;
        }
        writeln!(b)?;
    } else {
        writeln!(b, " (rip no legible: no está mapeado en el espacio del programa)")?;
    }

    // Pila.
    let mut pila = [0u8; PALABRAS_PILA * 8];
    writeln!(b, "pila desde rsp:")?;
    if leer_usuario(hilo, marco.rsp, &mut pila) {
        for fila in 0..PALABRAS_PILA / 4 {
            write!(b, "  +{:#05x}:", fila * 32)?;
            for columna in 0..4 {
                write!(b, " {:#018x}", palabra(&pila, (fila * 4 + columna) * 8))?;
            }
            writeln!(b)?;
        }
    } else {
        writeln!(b, "  (pila no legible)")?;
    }

    // Cadena de llamadas por punteros de marco.
    writeln!(b, "cadena de llamadas (por rbp; puede ser corta si el programa no mantiene punteros de marco):")?;
    write!(b, "  #0 ")?;
    escribir_direccion(b, marco.rip, elf)?;
    writeln!(b)?;
    let mut rbp = marco.rbp;
    let mut minimo = marco.rsp;
    let mut motivo = "profundidad máxima";
    for indice in 1..MAX_CADENA {
        if rbp == 0 {
            motivo = "fin de cadena (rbp 0)";
            break;
        }
        if rbp & 7 != 0 || rbp < USUARIO_INICIO || rbp.checked_add(16).is_none_or(|fin| fin > USUARIO_FIN) {
            motivo = "rbp no es un marco válido del programa";
            break;
        }
        if rbp < minimo {
            motivo = "el marco no está más arriba que el anterior";
            break;
        }
        let mut par = [0u8; 16];
        if !leer_usuario(hilo, rbp, &mut par) {
            motivo = "la pila del programa no se pudo leer";
            break;
        }
        let siguiente = palabra(&par, 0);
        let retorno = palabra(&par, 8);
        if retorno == 0 {
            motivo = "fin de cadena (retorno 0)";
            break;
        }
        if retorno < USUARIO_INICIO || retorno >= USUARIO_FIN {
            motivo = "retorno fuera del espacio de usuario";
            break;
        }
        write!(b, "  #{indice} ")?;
        escribir_direccion(b, retorno, elf)?;
        writeln!(b)?;
        minimo = rbp + 16;
        if siguiente == 0 {
            motivo = "fin de cadena (rbp 0)";
            break;
        }
        rbp = siguiente;
    }
    writeln!(b, "  fin: {motivo}")
}

/// Muestra el fallo completo de un programa en la consola y deja una línea en
/// el registro. El proceso ya fue (o va a ser) terminado por quien llama.
pub fn fallo_de_programa(hilo: &Arc<Hilo>, marco: &MarcoInterrupcion, excepcion: &Excepcion) {
    super::contaminar(super::contaminacion::FALLO_DE_PROGRAMA);
    let proceso = hilo.proceso();
    let vector = u64::from(excepcion.vector);
    crate::seguridad::registrar_para(
        comun::llamadas::evento_seguridad::FALLO_PROGRAMA,
        proceso.id(),
        hilo.id(),
        [vector, marco.rip, excepcion.direccion],
    );
    let info = texto::excepcion(vector);
    crate::error!(
        "programa: el proceso {} «{}» (hilo {} «{}») falló con {} ({}) en rip {:#x}, dirección {:#x}",
        proceso.id(),
        proceso.nombre(),
        hilo.id(),
        hilo.nombre(),
        info.sigla,
        info.nombre,
        marco.rip,
        excepcion.direccion
    );
    let elf = ElfPrograma::cargar(hilo);
    let mut bloque = Bloque { texto: String::new(), completo: true };
    if componer(&mut bloque, hilo, marco, excepcion, elf.as_ref()).is_err() {
        // Sin memoria o más largo de lo previsto: se muestra lo que alcanzó.
        crate::aviso!("programa: el informe del fallo quedó incompleto (sin memoria o demasiado largo)");
    }
    crate::consola::escribir(&bloque.texto);
}
