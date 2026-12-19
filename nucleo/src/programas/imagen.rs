//! Validación del ELF de un programa y su plan de carga.
//!
//! Se acepta solo lo que Nuvarok sabe cargar entero (convención «Arranque de
//! hilos y programas» de `comun::llamadas`): un ELF x86-64 independiente de su
//! posición (`ET_DYN`, static-pie) cuya imagen empieza en la dirección 0, sin
//! intérprete ni bibliotecas dinámicas, con segmentos `PT_LOAD` alineados a
//! página, en orden y sin compartir páginas, ninguno escribible y ejecutable a
//! la vez (W^X), con la entrada dentro de un segmento ejecutable y solo
//! reubicaciones `R_X86_64_RELATIVE` que caen dentro de un segmento. Todo se
//! comprueba antes de crear nada: si el plan sale, la carga solo puede fallar
//! por falta de memoria.
//!
//! Las reubicaciones se leen de donde las lee un cargador en ejecución: las
//! tablas `DT_RELA` y `DT_JMPREL` de `PT_DYNAMIC`. Sin `PT_DYNAMIC`, de las
//! secciones `SHT_RELA` cargables. Las formas que no se aplican (`DT_REL`,
//! `DT_RELR`) se rechazan en vez de ignorarse: una tabla ignorada dejaría
//! punteros sin reubicar.

use alloc::vec::Vec;
use core::fmt;

use comun::elf::{CabeceraPrograma, Elf, PT_DYNAMIC, PT_LOAD, R_X86_64_RELATIVE, Rela};
use comun::llamadas::{Error, mapeo};

use crate::memoria::{PAGINA, alinear_abajo, alinear_arriba};

/// Segmento que pide un intérprete dinámico.
const PT_INTERP: u32 = 3;
/// Rango que queda de solo lectura después de reubicar.
const PT_GNU_RELRO: u32 = 0x6474_e552;

// Etiquetas de la sección dinámica.
const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_PLTRELSZ: u64 = 2;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_REL: u64 = 17;
const DT_RELSZ: u64 = 18;
const DT_PLTREL: u64 = 20;
const DT_JMPREL: u64 = 23;
const DT_RELRSZ: u64 = 35;
const DT_RELR: u64 = 36;

/// Bytes de una entrada de la sección dinámica.
const TAMANO_DINAMICA: usize = 16;
/// Bytes de una reubicación con sumando (`Elf64_Rela`).
const TAMANO_RELA: usize = 24;

/// Mayor alineación de segmento que se acepta.
pub(super) const ALINEACION_MAXIMA: u64 = 1 << 30;
/// Mayor imagen que se acepta (la biblioteca de usuario supone que la entrada
/// está a menos de 1 GiB de la base).
pub(super) const TAMANO_MAXIMO_IMAGEN: u64 = 1 << 30;

/// Registra por qué un programa no se puede cargar y devuelve el error.
pub(super) fn invalido(nombre: &str, motivo: fmt::Arguments<'_>) -> Error {
    crate::error!("programas: «{nombre}» no se puede cargar: {motivo}");
    Error::FormatoInvalido
}

/// Un segmento `PT_LOAD` del plan. Las direcciones son relativas a la base de
/// carga (la imagen empieza en 0).
pub(super) struct Segmento<'a> {
    /// Primera página del segmento.
    pub(super) inicio: u64,
    /// Fin de su última página (exclusivo).
    pub(super) fin: u64,
    /// Dirección virtual del segmento (`p_vaddr`).
    pub(super) direccion: u64,
    /// Fin de su contenido en memoria (`p_vaddr + p_memsz`).
    pub(super) fin_memoria: u64,
    /// Bytes del archivo que lo llenan (`p_filesz`); el resto queda en cero.
    pub(super) contenido: &'a [u8],
    /// `mapeo::LEER`, `ESCRIBIR`, `EJECUTAR`; 0 si el segmento no tiene acceso.
    pub(super) permisos: u32,
}

impl Segmento<'_> {
    /// Bytes que ocupa en páginas enteras (tamaño de su objeto de memoria).
    pub(super) fn largo(&self) -> u64 {
        self.fin - self.inicio
    }

    /// Dónde empieza el contenido dentro de su objeto de memoria.
    pub(super) fn desplazamiento_contenido(&self) -> u64 {
        self.direccion - self.inicio
    }
}

/// De dónde salen las reubicaciones.
enum Fuente<'a> {
    /// Secciones `SHT_RELA` cargables (archivo sin `PT_DYNAMIC`).
    Secciones,
    /// Tablas `DT_RELA` y `DT_JMPREL`, ya ubicadas en el archivo.
    Dinamica([Option<&'a [u8]>; 2]),
}

/// Todo lo que hace falta para cargar un programa ya validado.
pub(super) struct Plan<'a> {
    elf: Elf<'a>,
    /// Segmentos `PT_LOAD` con contenido, en orden y sin compartir páginas.
    pub(super) segmentos: Vec<Segmento<'a>>,
    /// Punto de entrada, relativo a la base.
    pub(super) entrada: u64,
    /// Bytes de la imagen en páginas enteras, desde 0.
    pub(super) tamano_imagen: u64,
    /// La base de carga tiene que ser múltiplo de esto (la mayor alineación
    /// de los segmentos, al menos una página).
    pub(super) alineacion: u64,
    /// Páginas enteras que `PT_GNU_RELRO` deja de solo lectura tras reubicar.
    pub(super) relro: Option<(u64, u64)>,
    /// Cantidad de reubicaciones.
    pub(super) reubicaciones: u64,
    fuente: Fuente<'a>,
}

impl<'a> Plan<'a> {
    /// El archivo ELF completo.
    pub(super) fn datos(&self) -> &'a [u8] {
        self.elf.datos()
    }

    /// Llama a `f` con cada reubicación, en el orden del archivo.
    pub(super) fn recorrer_reubicaciones(&self, mut f: impl FnMut(Rela) -> Result<(), Error>) -> Result<(), Error> {
        match &self.fuente {
            Fuente::Secciones => {
                for rela in self.elf.reubicaciones() {
                    f(rela)?;
                }
            }
            Fuente::Dinamica(tablas) => {
                for tabla in tablas.iter().flatten() {
                    for entrada in tabla.chunks_exact(TAMANO_RELA) {
                        f(leer_rela(entrada).ok_or(Error::FormatoInvalido)?)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Segmento que contiene los 8 bytes de una reubicación en
    /// `desplazamiento` (dirección relativa a la base), y dónde caen dentro de
    /// su objeto de memoria.
    pub(super) fn ubicar(&self, desplazamiento: u64) -> Option<(usize, u64)> {
        let fin = desplazamiento.checked_add(8)?;
        let i = self.segmentos.partition_point(|s| s.inicio <= desplazamiento).checked_sub(1)?;
        let s = &self.segmentos[i];
        (s.direccion <= desplazamiento && fin <= s.fin_memoria).then(|| (i, desplazamiento - s.inicio))
    }
}

fn u64_en(bytes: &[u8], posicion: usize) -> Option<u64> {
    let fin = posicion.checked_add(8)?;
    Some(u64::from_le_bytes(bytes.get(posicion..fin)?.try_into().ok()?))
}

fn leer_rela(entrada: &[u8]) -> Option<Rela> {
    let informacion = u64_en(entrada, 8)?;
    Some(Rela {
        desplazamiento: u64_en(entrada, 0)?,
        tipo: informacion as u32,
        simbolo: (informacion >> 32) as u32,
        sumando: u64_en(entrada, 16)? as i64,
    })
}

/// Valida el ELF `elf` del programa `nombre` y arma su plan de carga.
pub(super) fn validar<'a>(elf: &Elf<'a>, nombre: &str) -> Result<Plan<'a>, Error> {
    if !elf.es_independiente() {
        return Err(invalido(
            nombre,
            format_args!("no es independiente de su posición (ET_DYN); todo programa se carga como static-pie en una base aleatoria"),
        ));
    }
    if elf.direccion_minima() != 0 {
        return Err(invalido(
            nombre,
            format_args!("su imagen empieza en {:#x} y no en la dirección 0", elf.direccion_minima()),
        ));
    }
    let tamano_imagen = elf.tamano_imagen();
    if tamano_imagen > TAMANO_MAXIMO_IMAGEN {
        return Err(invalido(
            nombre,
            format_args!("su imagen mide {tamano_imagen} bytes y el máximo es {TAMANO_MAXIMO_IMAGEN}"),
        ));
    }

    let mut segmentos: Vec<Segmento<'a>> = Vec::new();
    let mut alineacion = PAGINA;
    let mut dinamica: Option<CabeceraPrograma> = None;
    let mut relro: Option<CabeceraPrograma> = None;
    for (indice, cabecera) in elf.programas().enumerate() {
        match cabecera.tipo {
            PT_INTERP => {
                return Err(invalido(
                    nombre,
                    format_args!("pide un intérprete dinámico (PT_INTERP en la cabecera {indice}); debe enlazarse estático"),
                ));
            }
            PT_DYNAMIC => {
                if dinamica.replace(cabecera).is_some() {
                    return Err(invalido(nombre, format_args!("tiene más de un PT_DYNAMIC (otro en la cabecera {indice})")));
                }
            }
            PT_GNU_RELRO => {
                if relro.replace(cabecera).is_some() {
                    return Err(invalido(nombre, format_args!("tiene más de un PT_GNU_RELRO (otro en la cabecera {indice})")));
                }
            }
            PT_LOAD if cabecera.tamano_memoria > 0 => {
                let segmento = validar_segmento(elf, &cabecera, indice, nombre)?;
                if let Some(anterior) = segmentos.last()
                    && segmento.inicio < anterior.fin
                {
                    return Err(invalido(
                        nombre,
                        format_args!(
                            "el segmento de la cabecera {indice} ({:#x}..{:#x}) no va después del anterior ({:#x}..{:#x}) o comparte una página con él",
                            segmento.direccion, segmento.fin_memoria, anterior.direccion, anterior.fin_memoria
                        ),
                    ));
                }
                alineacion = alineacion.max(cabecera.alineacion);
                segmentos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                segmentos.push(segmento);
            }
            _ => {}
        }
    }
    if segmentos.is_empty() {
        return Err(invalido(nombre, format_args!("no tiene ningún segmento PT_LOAD con contenido")));
    }

    let entrada = elf.punto_de_entrada();
    let entrada_ejecutable = segmentos
        .iter()
        .any(|s| s.permisos & mapeo::EJECUTAR != 0 && s.direccion <= entrada && entrada < s.fin_memoria);
    if !entrada_ejecutable {
        return Err(invalido(
            nombre,
            format_args!("su punto de entrada {entrada:#x} no está dentro de un segmento ejecutable"),
        ));
    }

    let relro = match relro {
        None => None,
        Some(r) => {
            let Some(fin) = r.direccion_virtual.checked_add(r.tamano_memoria) else {
                return Err(invalido(nombre, format_args!("su PT_GNU_RELRO se pasa del espacio de direcciones")));
            };
            let Some(inicio) = alinear_arriba(r.direccion_virtual, PAGINA) else {
                return Err(invalido(nombre, format_args!("su PT_GNU_RELRO se pasa del espacio de direcciones")));
            };
            let fin = alinear_abajo(fin, PAGINA);
            (fin > inicio).then_some((inicio, fin))
        }
    };

    let fuente = match &dinamica {
        Some(cabecera) => Fuente::Dinamica(tablas_dinamicas(elf, cabecera, nombre)?),
        None => Fuente::Secciones,
    };

    let mut plan = Plan {
        elf: *elf,
        segmentos,
        entrada,
        tamano_imagen,
        alineacion,
        relro,
        reubicaciones: 0,
        fuente,
    };
    let mut cuenta = 0u64;
    plan.recorrer_reubicaciones(|rela| {
        let numero = cuenta;
        cuenta += 1;
        if rela.tipo != R_X86_64_RELATIVE || rela.simbolo != 0 {
            return Err(invalido(
                nombre,
                format_args!(
                    "la reubicación {numero} (en {:#x}) es de tipo {} con símbolo {}; solo se admite R_X86_64_RELATIVE sin símbolo",
                    rela.desplazamiento, rela.tipo, rela.simbolo
                ),
            ));
        }
        if plan.ubicar(rela.desplazamiento).is_none() {
            return Err(invalido(
                nombre,
                format_args!(
                    "la reubicación {numero} escribe en {:#x}..{:#x}, fuera de todo segmento cargable",
                    rela.desplazamiento,
                    rela.desplazamiento.saturating_add(8)
                ),
            ));
        }
        Ok(())
    })?;
    plan.reubicaciones = cuenta;
    Ok(plan)
}

/// Valida un `PT_LOAD` con contenido y lo convierte en un segmento del plan.
fn validar_segmento<'a>(elf: &Elf<'a>, cabecera: &CabeceraPrograma, indice: usize, nombre: &str) -> Result<Segmento<'a>, Error> {
    if cabecera.es_escribible() && cabecera.es_ejecutable() {
        return Err(invalido(
            nombre,
            format_args!(
                "el segmento de la cabecera {indice} (en {:#x}) es escribible y ejecutable a la vez; se rechaza por W^X",
                cabecera.direccion_virtual
            ),
        ));
    }
    let alineacion = cabecera.alineacion;
    if alineacion < PAGINA || !alineacion.is_power_of_two() || alineacion > ALINEACION_MAXIMA {
        return Err(invalido(
            nombre,
            format_args!(
                "el segmento de la cabecera {indice} tiene alineación {alineacion:#x}; se exige una potencia de 2 entre {PAGINA:#x} y {ALINEACION_MAXIMA:#x}"
            ),
        ));
    }
    if cabecera.direccion_virtual % alineacion != cabecera.desplazamiento % alineacion {
        return Err(invalido(
            nombre,
            format_args!(
                "el segmento de la cabecera {indice} no está alineado: dirección {:#x} y desplazamiento {:#x} difieren módulo {alineacion:#x}",
                cabecera.direccion_virtual, cabecera.desplazamiento
            ),
        ));
    }
    let fin_memoria = cabecera.direccion_virtual.checked_add(cabecera.tamano_memoria);
    let fin = fin_memoria.and_then(|f| alinear_arriba(f, PAGINA));
    let (Some(fin_memoria), Some(fin)) = (fin_memoria, fin) else {
        return Err(invalido(
            nombre,
            format_args!("el segmento de la cabecera {indice} se pasa del espacio de direcciones"),
        ));
    };
    let Some(contenido) = elf.contenido_programa(cabecera) else {
        return Err(invalido(
            nombre,
            format_args!("el contenido del segmento de la cabecera {indice} queda fuera del archivo"),
        ));
    };
    let mut permisos = 0;
    if cabecera.es_legible() || cabecera.es_escribible() || cabecera.es_ejecutable() {
        // El hardware no tiene escritura ni ejecución sin lectura.
        permisos |= mapeo::LEER;
    }
    if cabecera.es_escribible() {
        permisos |= mapeo::ESCRIBIR;
    }
    if cabecera.es_ejecutable() {
        permisos |= mapeo::EJECUTAR;
    }
    Ok(Segmento {
        inicio: alinear_abajo(cabecera.direccion_virtual, PAGINA),
        fin,
        direccion: cabecera.direccion_virtual,
        fin_memoria,
        contenido,
        permisos,
    })
}

/// Lee la sección dinámica: rechaza lo que pide un cargador dinámico o
/// reubicaciones que no se aplican, y ubica en el archivo las tablas
/// `DT_RELA` y `DT_JMPREL`.
fn tablas_dinamicas<'a>(elf: &Elf<'a>, cabecera: &CabeceraPrograma, nombre: &str) -> Result<[Option<&'a [u8]>; 2], Error> {
    let Some(contenido) = elf.contenido_programa(cabecera) else {
        return Err(invalido(nombre, format_args!("su sección dinámica (PT_DYNAMIC) queda fuera del archivo")));
    };
    let mut rela = None;
    let mut relasz = None;
    let mut relaent = None;
    let mut jmprel = None;
    let mut pltrelsz = None;
    let mut pltrel = None;
    for entrada in contenido.chunks_exact(TAMANO_DINAMICA) {
        let (Some(etiqueta), Some(valor)) = (u64_en(entrada, 0), u64_en(entrada, 8)) else {
            return Err(invalido(nombre, format_args!("su sección dinámica está mal formada")));
        };
        match etiqueta {
            DT_NULL => break,
            DT_NEEDED => {
                return Err(invalido(
                    nombre,
                    format_args!("pide bibliotecas dinámicas (DT_NEEDED); debe enlazarse estático"),
                ));
            }
            DT_REL | DT_RELSZ if valor != 0 => {
                return Err(invalido(
                    nombre,
                    format_args!("trae reubicaciones sin sumando (DT_REL); solo se aplican tablas DT_RELA"),
                ));
            }
            DT_RELR | DT_RELRSZ if valor != 0 => {
                return Err(invalido(
                    nombre,
                    format_args!("trae reubicaciones empaquetadas (DT_RELR); debe enlazarse sin ellas"),
                ));
            }
            DT_RELA => rela = Some(valor),
            DT_RELASZ => relasz = Some(valor),
            DT_RELAENT => relaent = Some(valor),
            DT_JMPREL => jmprel = Some(valor),
            DT_PLTRELSZ => pltrelsz = Some(valor),
            DT_PLTREL => pltrel = Some(valor),
            _ => {}
        }
    }
    if let Some(tamano) = relaent
        && tamano != TAMANO_RELA as u64
    {
        return Err(invalido(
            nombre,
            format_args!("DT_RELAENT dice {tamano} bytes por reubicación y Elf64_Rela mide {TAMANO_RELA}"),
        ));
    }
    let principal = tabla_rela(elf, rela, relasz, "DT_RELA", nombre)?;
    let plt = match pltrelsz {
        None | Some(0) => None,
        Some(largo) => {
            if pltrel != Some(DT_RELA) {
                return Err(invalido(nombre, format_args!("su tabla DT_JMPREL no es de tipo DT_RELA")));
            }
            tabla_rela(elf, jmprel, Some(largo), "DT_JMPREL", nombre)?
        }
    };
    Ok([principal, plt])
}

/// Ubica en el archivo una tabla de reubicaciones dada por su dirección
/// virtual y su largo: tiene que estar entera dentro del contenido de un
/// `PT_LOAD`.
fn tabla_rela<'a>(
    elf: &Elf<'a>,
    direccion: Option<u64>,
    largo: Option<u64>,
    que: &str,
    nombre: &str,
) -> Result<Option<&'a [u8]>, Error> {
    let (direccion, largo) = match (direccion, largo) {
        (_, Some(0)) | (None, None) => return Ok(None),
        (Some(direccion), Some(largo)) => (direccion, largo),
        (Some(direccion), None) => {
            return Err(invalido(
                nombre,
                format_args!("la tabla {que} tiene dirección ({direccion:#x}) y no tiene tamaño"),
            ));
        }
        (None, Some(largo)) => {
            return Err(invalido(
                nombre,
                format_args!("la tabla {que} tiene tamaño ({largo} bytes) y no tiene dirección"),
            ));
        }
    };
    if largo % TAMANO_RELA as u64 != 0 {
        return Err(invalido(
            nombre,
            format_args!("la tabla {que} mide {largo} bytes, que no es múltiplo de {TAMANO_RELA}"),
        ));
    }
    let Some(fin) = direccion.checked_add(largo) else {
        return Err(invalido(nombre, format_args!("la tabla {que} se pasa del espacio de direcciones")));
    };
    for cabecera in elf.programas() {
        if cabecera.tipo != PT_LOAD
            || direccion < cabecera.direccion_virtual
            || fin > cabecera.direccion_virtual.saturating_add(cabecera.tamano_archivo)
        {
            continue;
        }
        let tabla = elf.contenido_programa(&cabecera).and_then(|contenido| {
            let desde = usize::try_from(direccion - cabecera.direccion_virtual).ok()?;
            let hasta = usize::try_from(fin - cabecera.direccion_virtual).ok()?;
            contenido.get(desde..hasta)
        });
        return match tabla {
            Some(tabla) => Ok(Some(tabla)),
            None => Err(invalido(nombre, format_args!("la tabla {que} queda fuera del archivo"))),
        };
    }
    Err(invalido(
        nombre,
        format_args!("la tabla {que} ({direccion:#x}, {largo} bytes) no está dentro del contenido de un segmento cargable"),
    ))
}
