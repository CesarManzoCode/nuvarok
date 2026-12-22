//! Nombres cortos (8.3) y cuenta de enlaces de directorios.
//!
//! Windows le pone a cada archivo con nombre largo un segundo nombre, corto,
//! en la misma carpeta (`ARCHIV~1.TXT`), que es otro `$FILE_NAME` del mismo
//! archivo en el espacio de nombres DOS y otra entrada en el índice. Un
//! archivo cuyo nombre ya es un 8.3 en mayúsculas lleva un solo `$FILE_NAME`
//! en el espacio Win32+DOS.
//!
//! NTFS no dice en ningún lugar del disco si el volumen usa nombres cortos
//! (Windows lo decide por una opción del sistema). Aquí se decide al montar:
//! los usa si en la raíz hay algún nombre DOS, o si la raíz no tiene todavía
//! ningún archivo (un volumen recién formateado); si hay archivos y ninguno
//! tiene nombre corto, no se generan (como un volumen escrito por ntfs-3g).

use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::fichero::*;
use crate::formato::*;
use crate::indice::*;
use crate::texto;
use crate::volumen::{R, Volumen};

/// Cuántas entradas de la raíz se miran para decidir si hay nombres cortos.
const MAX_MIRADAS: usize = 2048;

fn permitido(c: u16) -> bool {
    c < 0x80 && {
        let b = c as u8;
        b.is_ascii_uppercase() || b.is_ascii_digit() || b"!#$%&'()-@^_`{}~".contains(&b)
    }
}

/// El nombre corto con la cola `~n` (o sin ella con `n == 0`), a partir del
/// nombre largo ya puesto en mayúsculas.
fn candidato(arriba: &[u16], n: u32) -> Vec<u16> {
    // Sin puntos ni espacios al principio.
    let ini = arriba.iter().position(|&c| c != b'.' as u16 && c != b' ' as u16).unwrap_or(arriba.len());
    let nombre = &arriba[ini..];
    let (base, ext) = match nombre.iter().rposition(|&c| c == b'.' as u16) {
        Some(p) => (&nombre[..p], &nombre[p + 1..]),
        None => (nombre, &nombre[0..0]),
    };
    let limpio = |s: &[u16]| -> Vec<u16> {
        s.iter()
            .filter(|&&c| c != b' ' as u16 && c != b'.' as u16)
            .map(|&c| if permitido(c) { c } else { b'_' as u16 })
            .collect()
    };
    let mut base = limpio(base);
    if base.is_empty() {
        base.push(b'_' as u16);
    }
    let ext: Vec<u16> = limpio(ext).into_iter().take(3).collect();
    let mut sal: Vec<u16> = Vec::new();
    if n == 0 {
        sal.extend(base.iter().take(8));
    } else {
        let cola: Vec<u16> = alloc::format!("~{}", n).encode_utf16().collect();
        let sitio = 8usize.saturating_sub(cola.len()).min(6);
        sal.extend(base.iter().take(sitio));
        sal.extend(cola);
    }
    if !ext.is_empty() {
        sal.push(b'.' as u16);
        sal.extend(ext);
    }
    sal
}

impl<B: AparatoBloques> Volumen<B> {
    /// Si el volumen genera nombres cortos al crear nombres largos.
    pub fn nombres_cortos(&self) -> bool {
        self.nombres_cortos
    }

    /// Fuerza que se generen o no nombres cortos (lo que se haya decidido al
    /// montar se puede cambiar).
    pub fn fijar_nombres_cortos(&mut self, si: bool) {
        self.nombres_cortos = si;
    }

    /// Decide al montar si el volumen usa nombres cortos.
    ///
    /// Es una decisión, no una comprobación: si la raíz no se puede leer, el
    /// volumen se monta igual (de solo lectura se puede ver lo demás) y no
    /// genera nombres cortos; el daño de la raíz lo dice quien la toque, y el
    /// montaje con escritura la lee antes de aceptar escribir.
    pub(crate) fn detectar_nombres_cortos(&mut self) -> R<()> {
        self.nombres_cortos = false;
        match self.mirar_nombres_cortos() {
            Ok(si) => self.nombres_cortos = si,
            Err(ErrorArchivos::Corrupto { .. }) | Err(ErrorArchivos::NodoInvalido) => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn mirar_nombres_cortos(&mut self) -> R<bool> {
        let raiz = self.cargar(REG_RAIZ)?;
        let ctx = self.ctx_indice(&raiz, &NOMBRE_I30)?;
        let mut rec = self.iniciar_recorrido(&raiz, &ctx, None)?;
        let mut miradas = 0usize;
        let mut de_usuario = false;
        let mut hay_dos = false;
        while miradas < MAX_MIRADAS {
            let bytes = match self.siguiente_entrada(&raiz, &ctx, &mut rec)? {
                Some(b) => b,
                None => break,
            };
            miradas += 1;
            let largo = l16(&bytes, 0xA) as usize;
            let n = match bytes.get(0x10..0x10 + largo).and_then(leer_nombre) {
                Some(n) => n,
                None => continue,
            };
            if n.espacio == ESPACIO_DOS {
                hay_dos = true;
                break;
            }
            let num = numero_de(l64(&bytes, 0));
            if num >= REG_PRIMER_USUARIO {
                de_usuario = true;
            }
        }
        Ok(hay_dos || !de_usuario)
    }

    /// El nombre corto que acompaña a `largo` (que no es ya un 8.3 en
    /// mayúsculas) en el directorio `dir`: el que no choca con nada que ya
    /// esté ahí.
    pub(crate) fn nombre_corto(&mut self, dir: &Fichero, largo: &[u16]) -> R<Vec<u16>> {
        let arriba: Vec<u16> = largo.iter().map(|&u| texto::mayuscula(&self.mayus, u)).collect();
        if texto::es_nombre_8_3(&arriba) {
            // Cabe en 8.3 con otras mayúsculas: el corto es el mismo en mayúsculas.
            return Ok(arriba);
        }
        for n in 1..=999_999u32 {
            let c = candidato(&arriba, n);
            if self.indice_buscar_nombre(dir, &c)?.is_none() {
                return Ok(c);
            }
        }
        Err(ErrorArchivos::YaExiste)
    }

    /// Los `$FILE_NAME` que lleva un archivo con el nombre `nombre` en `dir`:
    /// el nombre y, si el volumen usa nombres cortos y hace falta, su nombre
    /// corto a continuación. `reanalisis` es la etiqueta de reanálisis ya
    /// puesta en el archivo.
    pub(crate) fn nombres_de(&mut self, f: &Fichero, dir: &Fichero, nombre: &[u16]) -> R<Vec<NombreArchivo>> {
        let espacio = Self::espacio_para(nombre);
        let principal = self.nombre_para(f, referencia(dir.numero, dir.secuencia), nombre, espacio);
        let mut v = alloc::vec![principal.clone()];
        if self.nombres_cortos && espacio == ESPACIO_WIN32 {
            let corto = self.nombre_corto(dir, nombre)?;
            let mut c = principal;
            c.espacio = ESPACIO_DOS;
            c.nombre = corto;
            v.push(c);
        }
        Ok(v)
    }

    /// Agrega las entradas de `nombres` al índice de `dir`; si alguna falla,
    /// quita las que ya puso.
    pub(crate) fn insertar_nombres(&mut self, dir: &mut Fichero, f: &Fichero, nombres: &[NombreArchivo]) -> R<()> {
        let mut puestos: Vec<Vec<u8>> = Vec::new();
        for n in nombres {
            let clave = armar_nombre(n);
            let e = entrada_nombre(referencia(f.numero, f.secuencia), &clave);
            if let Err(err) = self.indice_insertar(dir, &NOMBRE_I30, e) {
                for k in puestos {
                    let _ = self.indice_quitar(dir, &NOMBRE_I30, &k, false);
                }
                return Err(err);
            }
            puestos.push(clave);
        }
        Ok(())
    }

    /// Cuántos subdirectorios tiene un directorio (los nombres cortos no se
    /// cuentan dos veces). Los del sistema (`$Extend`) no se cuentan: tampoco
    /// salen al leer el directorio ni al buscarlos.
    pub(crate) fn contar_subdirectorios(&mut self, f: &Fichero) -> R<u32> {
        let ctx = self.ctx_indice(f, &NOMBRE_I30)?;
        let mut rec = self.iniciar_recorrido(f, &ctx, None)?;
        let mut cuenta = 0u32;
        while let Some(bytes) = self.siguiente_entrada(f, &ctx, &mut rec)? {
            let largo = l16(&bytes, 0xA) as usize;
            if let Some(n) = bytes.get(0x10..0x10 + largo).and_then(leer_nombre) {
                let num = numero_de(l64(&bytes, 0));
                if n.espacio != ESPACIO_DOS && n.banderas & ARCH_DIRECTORIO_INDICE != 0 && num != f.numero && num >= REG_PRIMER_USUARIO {
                    cuenta = cuenta.saturating_add(1);
                }
            }
        }
        Ok(cuenta)
    }

    /// Los atributos de un nodo, con la cantidad de enlaces de un directorio
    /// como la pide la interfaz (2 y uno por cada subdirectorio), aunque NTFS no
    /// la guarde.
    pub(crate) fn atributos_completos(&mut self, f: &Fichero) -> R<comun::archivos::Atributos> {
        let mut a = self.atributos_de(f);
        if f.es_directorio() {
            a.enlaces = self.contar_subdirectorios(f)?.saturating_add(2);
        }
        Ok(a)
    }
}
