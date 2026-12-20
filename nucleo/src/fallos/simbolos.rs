//! Tabla de símbolos del núcleo, leída del ELF que entrega el cargador.
//!
//! Al iniciar se arma un índice ordenado por dirección con las funciones y los
//! objetos con tamaño de `.symtab`; la búsqueda es una bisección sobre ese
//! índice y no pide memoria, así que sirve dentro de un fallo. El archivo ELF
//! (`InfoArranque.nucleo_elf_fisica`) lo retiene el integrador con
//! `memoria::retener_rango` para que siga vivo: aquí solo se lee.
//!
//! Las direcciones del archivo empiezan en 0 (el núcleo es independiente de su
//! posición); en ejecución el cargador lo pone en `InfoArranque.nucleo_virtual`,
//! que se resta antes de buscar.

use alloc::vec::Vec;
use core::fmt::{self, Write};

use comun::arranque::InfoArranque;
use comun::elf::{Elf, SHT_SYMTAB, STT_FUNC, STT_OBJECT};
use comun::llamadas::Error;

use crate::memoria::{self, DirFisica};
use crate::sinc::Una;

/// Tamaño de una entrada de `.symtab` en ELF64.
const TAMANO_SIMBOLO: usize = 24;
/// Cuántos símbolos anteriores se miran, como mucho, buscando uno que contenga la dirección.
const CANDIDATOS: usize = 8;

/// Un símbolo del índice.
#[derive(Clone, Copy)]
struct Simbolo {
    /// Dirección en el archivo (sin la base de carga).
    valor: u64,
    tamano: u32,
    /// Desplazamiento del nombre en la tabla de cadenas.
    nombre: u32,
}

struct Tabla {
    simbolos: Vec<Simbolo>,
    cadenas: &'static [u8],
    base: u64,
}

static TABLA: Una<Tabla> = Una::new();

fn u32_en(bytes: &[u8], desplazamiento: usize) -> Option<u32> {
    let trozo = bytes.get(desplazamiento..desplazamiento.checked_add(4)?)?;
    Some(u32::from_le_bytes(trozo.try_into().ok()?))
}

fn u64_en(bytes: &[u8], desplazamiento: usize) -> Option<u64> {
    let trozo = bytes.get(desplazamiento..desplazamiento.checked_add(8)?)?;
    Some(u64::from_le_bytes(trozo.try_into().ok()?))
}

/// Arma el índice de símbolos con el ELF del núcleo. Devuelve cuántos símbolos
/// quedaron. Se llama una sola vez, con el montón ya funcionando.
pub fn iniciar(info: &InfoArranque) -> Result<usize, Error> {
    if info.nucleo_elf_fisica == 0 || info.nucleo_elf_tamano == 0 {
        return Err(Error::NoEncontrado);
    }
    let fisica = DirFisica(info.nucleo_elf_fisica);
    if !memoria::esta_en_mapa_directo(fisica, info.nucleo_elf_tamano) {
        return Err(Error::DireccionInvalida);
    }
    let largo = usize::try_from(info.nucleo_elf_tamano).map_err(|_| Error::DireccionInvalida)?;
    // SEGURIDAD: el rango es RAM del mapa directo (comprobado arriba) con el ELF
    // que dejó el cargador; el integrador lo retiene con `retener_rango`, así
    // que nunca se libera ni se reescribe.
    let datos: &'static [u8] = unsafe { core::slice::from_raw_parts(memoria::fisica_a_virtual(fisica), largo) };
    let elf = Elf::leer(datos).map_err(|_| Error::FormatoInvalido)?;
    let tabla = elf.secciones().find(|s| s.tipo == SHT_SYMTAB).ok_or(Error::NoEncontrado)?;
    let entradas = elf.contenido_seccion(&tabla).ok_or(Error::FormatoInvalido)?;
    let cadenas_seccion = elf.seccion(tabla.enlace as usize).ok_or(Error::FormatoInvalido)?;
    let cadenas = elf.contenido_seccion(&cadenas_seccion).ok_or(Error::FormatoInvalido)?;

    let mut simbolos: Vec<Simbolo> = Vec::new();
    simbolos.try_reserve_exact(entradas.len() / TAMANO_SIMBOLO).map_err(|_| Error::SinMemoria)?;
    for entrada in entradas.chunks_exact(TAMANO_SIMBOLO) {
        let (Some(nombre), Some(valor), Some(tamano)) = (u32_en(entrada, 0), u64_en(entrada, 8), u64_en(entrada, 16))
        else {
            continue;
        };
        let tipo = entrada[4] & 0xF;
        let indice_seccion = u16::from_le_bytes([entrada[6], entrada[7]]);
        if (tipo != STT_FUNC && tipo != STT_OBJECT) || tamano == 0 || nombre == 0 || indice_seccion == 0 {
            continue;
        }
        simbolos.push(Simbolo { valor, tamano: u32::try_from(tamano).unwrap_or(u32::MAX), nombre });
    }
    simbolos.sort_unstable_by_key(|s| s.valor);
    let cantidad = simbolos.len();
    let nuevo = Tabla { simbolos, cadenas, base: info.nucleo_virtual };
    TABLA.iniciar(nuevo).map_err(|_| Error::YaExiste)?;
    Ok(cantidad)
}

/// Si la tabla ya está armada.
pub fn disponible() -> bool {
    TABLA.esta_iniciada()
}

/// Texto terminado en 0 que empieza en `desplazamiento` dentro de `cadenas`.
fn cadena(cadenas: &'static [u8], desplazamiento: u32) -> &'static str {
    let Some(resto) = cadenas.get(desplazamiento as usize..) else {
        return "?";
    };
    let Some(largo) = resto.iter().position(|&b| b == 0) else {
        return "?";
    };
    core::str::from_utf8(&resto[..largo]).unwrap_or("?")
}

/// Símbolo que contiene `direccion`: nombre crudo, desplazamiento dentro del
/// símbolo y tamaño del símbolo.
fn buscar(direccion: u64) -> Option<(&'static str, u64, u64)> {
    let tabla = TABLA.intentar_obtener()?;
    let relativa = direccion.checked_sub(tabla.base)?;
    let hasta = tabla.simbolos.partition_point(|s| s.valor <= relativa);
    for simbolo in tabla.simbolos[..hasta].iter().rev().take(CANDIDATOS) {
        let dentro = relativa - simbolo.valor;
        if dentro < u64::from(simbolo.tamano) {
            return Some((cadena(tabla.cadenas, simbolo.nombre), dentro, u64::from(simbolo.tamano)));
        }
    }
    None
}

/// Nombre (sin traducir) del símbolo que contiene `direccion` y desplazamiento
/// dentro de él. Sin memoria dinámica ni candados.
pub fn nombre_de(direccion: u64) -> Option<(&'static str, u64)> {
    buscar(direccion).map(|(nombre, dentro, _)| (nombre, dentro))
}

/// Escribe `nombre+0xdesplazamiento/0xtamano` con el nombre legible, o `?` si
/// la dirección no cae en ningún símbolo.
pub fn escribir_simbolo(w: &mut dyn Write, direccion: u64) -> fmt::Result {
    match buscar(direccion) {
        Some((nombre, dentro, tamano)) => {
            comun::nombres::escribir_legible(nombre, w)?;
            write!(w, "+{dentro:#x}/{tamano:#x}")
        }
        None => w.write_str("?"),
    }
}

/// Escribe solo el nombre legible del símbolo (sin desplazamiento), o `?`.
pub fn escribir_nombre(w: &mut dyn Write, direccion: u64) -> fmt::Result {
    match buscar(direccion) {
        Some((nombre, _, _)) => comun::nombres::escribir_legible(nombre, w),
        None => w.write_str("?"),
    }
}

/// `true` si el nombre crudo del símbolo de `direccion` es del propio camino de
/// fallos o del pánico (para saltarlos al principio de una cadena de llamadas).
pub fn es_interno(direccion: u64) -> bool {
    match buscar(direccion) {
        Some((nombre, _, _)) => {
            nombre.contains("fallos")
                || nombre.contains("panicking")
                || nombre.contains("rust_begin_unwind")
                || nombre.contains("capturar_contexto")
        }
        None => false,
    }
}

/// Compara un texto que se va escribiendo con uno esperado, sin guardarlo.
struct Comparador<'a> {
    esperado: &'a [u8],
    posicion: usize,
    distinto: bool,
}

impl Write for Comparador<'_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        let fin = self.posicion + texto.len();
        if self.distinto || self.esperado.get(self.posicion..fin) != Some(texto.as_bytes()) {
            self.distinto = true;
            // Cortar la traducción: ya no puede coincidir.
            return Err(fmt::Error);
        }
        self.posicion = fin;
        Ok(())
    }
}

/// Dirección en ejecución del símbolo cuyo nombre legible (o crudo) es
/// exactamente `nombre`. Recorre la tabla entera; sin memoria dinámica ni
/// candados. Para el depurador del núcleo (`b nucleo::tareas::ceder`).
pub fn direccion_de(nombre: &str) -> Option<u64> {
    let tabla = TABLA.intentar_obtener()?;
    for simbolo in tabla.simbolos.iter() {
        let crudo = cadena(tabla.cadenas, simbolo.nombre);
        let coincide = crudo == nombre || {
            let mut comparador = Comparador { esperado: nombre.as_bytes(), posicion: 0, distinto: false };
            comun::nombres::escribir_legible(crudo, &mut comparador).is_ok()
                && !comparador.distinto
                && comparador.posicion == nombre.len()
        };
        if coincide {
            return tabla.base.checked_add(simbolo.valor);
        }
    }
    None
}
