//! Lectura de la parte dinámica de un ELF x86-64, sin tocar memoria fuera del
//! archivo.
//!
//! `Imagen::leer` valida el archivo entero de una vez (con `comun::elf::Elf`
//! para las cabeceras) y ubica cada tabla de `PT_DYNAMIC` dentro del archivo:
//! las direcciones de la sección dinámica se traducen al desplazamiento en el
//! archivo con los segmentos `PT_LOAD`. Después, toda lectura vuelve a
//! comprobar sus límites y devuelve `None` en vez de salirse.
//!
//! Lo que se rechaza en vez de cargarse a medias, con el motivo exacto:
//! segmentos escribibles y ejecutables a la vez (W^X) o que comparten página,
//! más de un `PT_DYNAMIC`, `PT_TLS` o `PT_GNU_RELRO`, texto reubicable
//! (`DT_TEXTREL`, `DF_TEXTREL`), reubicaciones sin sumando (`DT_REL`, que
//! x86-64 no usa), tablas con tamaño de entrada distinto del de x86-64 y
//! tablas que no caen dentro del archivo.
//!
//! Formatos: ELF genérico (gABI) y el suplemento de x86-64 (psABI). Las
//! versiones de símbolos (`DT_VERSYM`) no se usan: un nombre se resuelve por
//! nombre, la primera definición en el orden de búsqueda.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::elf::{CabeceraPrograma, Elf, PT_DYNAMIC, PT_LOAD, PT_TLS, Rela};

/// Segmento con el nombre del intérprete.
pub const PT_INTERP: u32 = 3;
/// Rango que queda de solo lectura después de reubicar.
pub const PT_GNU_RELRO: u32 = 0x6474_e552;

// Etiquetas de la sección dinámica (gABI y extensiones de las herramientas).
const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_STRSZ: u64 = 10;
const DT_SYMENT: u64 = 11;
const DT_INIT: u64 = 12;
const DT_FINI: u64 = 13;
const DT_SONAME: u64 = 14;
const DT_SYMBOLIC: u64 = 16;
const DT_REL: u64 = 17;
const DT_RELSZ: u64 = 18;
const DT_PLTREL: u64 = 20;
const DT_TEXTREL: u64 = 22;
const DT_JMPREL: u64 = 23;
const DT_INIT_ARRAY: u64 = 25;
const DT_FINI_ARRAY: u64 = 26;
const DT_INIT_ARRAYSZ: u64 = 27;
const DT_FINI_ARRAYSZ: u64 = 28;
const DT_FLAGS: u64 = 30;
const DT_PREINIT_ARRAY: u64 = 32;
const DT_PREINIT_ARRAYSZ: u64 = 33;
const DT_RELRSZ: u64 = 35;
const DT_RELR: u64 = 36;
const DT_RELRENT: u64 = 37;
const DT_GNU_HASH: u64 = 0x6fff_fef5;

const DF_SYMBOLIC: u64 = 0x2;
const DF_TEXTREL: u64 = 0x4;

/// Tipos de reubicación de x86-64 que entiende el cargador (psABI).
pub mod reubicacion {
    pub const NINGUNA: u32 = 0;
    /// S + A (64 bits).
    pub const R64: u32 = 1;
    /// Copia el contenido del símbolo desde la biblioteca que lo define.
    pub const COPIA: u32 = 5;
    /// S (entrada de la GOT).
    pub const GLOB_DAT: u32 = 6;
    /// S (entrada de la GOT de la PLT).
    pub const JUMP_SLOT: u32 = 7;
    /// B + A.
    pub const RELATIVA: u32 = 8;
    /// S + A truncado a 32 bits sin signo.
    pub const R32: u32 = 10;
    /// S + A truncado a 32 bits con signo.
    pub const R32S: u32 = 11;
    /// Número del módulo de TLS del símbolo.
    pub const DTPMOD64: u32 = 16;
    /// Desplazamiento del símbolo dentro del bloque de TLS de su módulo.
    pub const DTPOFF64: u32 = 17;
    /// Desplazamiento del símbolo respecto del puntero de hilo (64 bits).
    pub const TPOFF64: u32 = 18;
    /// Desplazamiento del símbolo respecto del puntero de hilo (32 bits con signo).
    pub const TPOFF32: u32 = 23;
    /// Llama a la función en B + A y guarda lo que devuelve.
    pub const IRELATIVA: u32 = 37;

    /// Nombre de un tipo para los mensajes.
    pub fn nombre(tipo: u32) -> &'static str {
        match tipo {
            NINGUNA => "R_X86_64_NONE",
            R64 => "R_X86_64_64",
            2 => "R_X86_64_PC32",
            4 => "R_X86_64_PLT32",
            COPIA => "R_X86_64_COPY",
            GLOB_DAT => "R_X86_64_GLOB_DAT",
            JUMP_SLOT => "R_X86_64_JUMP_SLOT",
            RELATIVA => "R_X86_64_RELATIVE",
            R32 => "R_X86_64_32",
            R32S => "R_X86_64_32S",
            DTPMOD64 => "R_X86_64_DTPMOD64",
            DTPOFF64 => "R_X86_64_DTPOFF64",
            TPOFF64 => "R_X86_64_TPOFF64",
            TPOFF32 => "R_X86_64_TPOFF32",
            IRELATIVA => "R_X86_64_IRELATIVE",
            _ => "desconocida",
        }
    }
}

/// Tipos, uniones y visibilidades de símbolo.
pub mod simbolo {
    pub const STT_NOTYPE: u8 = 0;
    pub const STT_OBJECT: u8 = 1;
    pub const STT_FUNC: u8 = 2;
    pub const STT_SECTION: u8 = 3;
    pub const STT_FILE: u8 = 4;
    pub const STT_TLS: u8 = 6;
    /// Función indirecta: el valor es un resolvedor que devuelve la dirección.
    pub const STT_GNU_IFUNC: u8 = 10;

    pub const STB_LOCAL: u8 = 0;
    pub const STB_GLOBAL: u8 = 1;
    pub const STB_WEAK: u8 = 2;
    pub const STB_GNU_UNIQUE: u8 = 10;

    pub const STV_DEFAULT: u8 = 0;
    pub const STV_PROTECTED: u8 = 3;

    pub const SHN_UNDEF: u16 = 0;
}

const TAMANO_DINAMICA: usize = 16;
const TAMANO_SIMBOLO: u64 = 24;
const TAMANO_RELA: u64 = 24;
const PAGINA: u64 = 4096;

/// Por qué no se puede cargar un archivo, con el detalle completo.
#[derive(Debug, Clone)]
pub struct Rechazo(pub String);

impl core::fmt::Display for Rechazo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

fn rechazo(motivo: String) -> Rechazo {
    Rechazo(motivo)
}

fn leer_u32(datos: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_le_bytes(datos.get(pos..pos.checked_add(4)?)?.try_into().ok()?))
}

fn leer_u64(datos: &[u8], pos: usize) -> Option<u64> {
    Some(u64::from_le_bytes(datos.get(pos..pos.checked_add(8)?)?.try_into().ok()?))
}

fn cadena(tabla: &[u8], desplazamiento: u64) -> Option<&str> {
    let resto = tabla.get(usize::try_from(desplazamiento).ok()?..)?;
    let largo = resto.iter().position(|&b| b == 0)?;
    core::str::from_utf8(&resto[..largo]).ok()
}

/// Un símbolo de la tabla dinámica (`Elf64_Sym`).
#[derive(Clone, Copy, Debug)]
pub struct Simbolo {
    pub nombre: u32,
    pub informacion: u8,
    pub otro: u8,
    pub seccion: u16,
    pub valor: u64,
    pub tamano: u64,
}

impl Simbolo {
    pub fn tipo(&self) -> u8 {
        self.informacion & 0xf
    }
    pub fn union(&self) -> u8 {
        self.informacion >> 4
    }
    pub fn visibilidad(&self) -> u8 {
        self.otro & 0x3
    }
    pub fn definido(&self) -> bool {
        self.seccion != simbolo::SHN_UNDEF
    }
    /// ¿Lo puede usar otro módulo? Definido, global o débil, visible y que
    /// nombre algo (no una sección ni un archivo).
    pub fn exportado(&self) -> bool {
        self.definido()
            && matches!(self.union(), simbolo::STB_GLOBAL | simbolo::STB_WEAK | simbolo::STB_GNU_UNIQUE)
            && matches!(self.visibilidad(), simbolo::STV_DEFAULT | simbolo::STV_PROTECTED)
            && !matches!(self.tipo(), simbolo::STT_SECTION | simbolo::STT_FILE)
    }
}

/// Dispersión de nombres de las tablas `DT_HASH` (gABI).
pub fn dispersion_elf(nombre: &str) -> u32 {
    let mut h: u32 = 0;
    for &b in nombre.as_bytes() {
        h = (h << 4).wrapping_add(u32::from(b));
        let g = h & 0xf000_0000;
        if g != 0 {
            h ^= g >> 24;
        }
        h &= !g;
    }
    h
}

/// Dispersión de nombres de las tablas `DT_GNU_HASH`.
pub fn dispersion_gnu(nombre: &str) -> u32 {
    let mut h: u32 = 5381;
    for &b in nombre.as_bytes() {
        h = h.wrapping_mul(33).wrapping_add(u32::from(b));
    }
    h
}

/// Un rango de direcciones de la imagen (sin la base de carga).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rango {
    pub direccion: u64,
    pub largo: u64,
}

/// Lo que dice `PT_DYNAMIC`, con cada tabla ya ubicada en el archivo.
pub struct Dinamica<'a> {
    /// `DT_NEEDED`, en orden.
    pub necesarias: Vec<&'a str>,
    /// `DT_SONAME`.
    pub soname: Option<&'a str>,
    simbolos: &'a [u8],
    cadenas: &'a [u8],
    hash: Option<&'a [u8]>,
    gnu_hash: Option<&'a [u8]>,
    rela: &'a [u8],
    jmprel: &'a [u8],
    relr: &'a [u8],
    /// `DT_INIT` y `DT_FINI`.
    pub init: Option<u64>,
    pub fini: Option<u64>,
    /// `DT_PREINIT_ARRAY`, `DT_INIT_ARRAY` y `DT_FINI_ARRAY` (dirección y
    /// cantidad de punteros).
    pub preinit_array: Option<Rango>,
    pub init_array: Option<Rango>,
    pub fini_array: Option<Rango>,
    /// `DT_SYMBOLIC` o `DF_SYMBOLIC`: los símbolos propios se buscan primero
    /// en el propio módulo.
    pub simbolica: bool,
}

impl<'a> Dinamica<'a> {
    /// Símbolo número `indice` de la tabla dinámica.
    pub fn simbolo(&self, indice: u32) -> Option<Simbolo> {
        let p = usize::try_from(u64::from(indice).checked_mul(TAMANO_SIMBOLO)?).ok()?;
        let d = self.simbolos;
        Some(Simbolo {
            nombre: leer_u32(d, p)?,
            informacion: *d.get(p + 4)?,
            otro: *d.get(p + 5)?,
            seccion: u16::from_le_bytes(d.get(p + 6..p + 8)?.try_into().ok()?),
            valor: leer_u64(d, p + 8)?,
            tamano: leer_u64(d, p + 16)?,
        })
    }

    /// Nombre de un símbolo.
    pub fn nombre(&self, simbolo: &Simbolo) -> Option<&'a str> {
        cadena(self.cadenas, u64::from(simbolo.nombre))
    }

    /// Busca una definición exportada de `nombre` en este módulo con sus
    /// tablas de dispersión (`DT_GNU_HASH` si está, si no `DT_HASH`).
    pub fn buscar(&self, nombre: &str, gnu: u32, elf: u32) -> Option<Simbolo> {
        if let Some(tabla) = self.gnu_hash {
            return self.buscar_gnu(tabla, nombre, gnu);
        }
        if let Some(tabla) = self.hash {
            return self.buscar_elf(tabla, nombre, elf);
        }
        None
    }

    fn coincide(&self, indice: u32, nombre: &str) -> Option<Simbolo> {
        let s = self.simbolo(indice)?;
        if s.exportado() && self.nombre(&s) == Some(nombre) { Some(s) } else { None }
    }

    fn buscar_elf(&self, tabla: &[u8], nombre: &str, h: u32) -> Option<Simbolo> {
        let cubetas = leer_u32(tabla, 0)?;
        let cadenas = leer_u32(tabla, 4)?;
        if cubetas == 0 {
            return None;
        }
        let mut indice = leer_u32(tabla, 8 + 4 * (h % cubetas) as usize)?;
        let base_cadena = 8 + 4 * cubetas as usize;
        // Cada vuelta avanza por la cadena; a lo sumo `cadenas` vueltas (una
        // tabla mal hecha con un ciclo no cuelga al cargador).
        let mut vueltas = 0u32;
        while indice != 0 && vueltas <= cadenas {
            if let Some(s) = self.coincide(indice, nombre) {
                return Some(s);
            }
            if indice >= cadenas {
                return None;
            }
            indice = leer_u32(tabla, base_cadena + 4 * indice as usize)?;
            vueltas += 1;
        }
        None
    }

    fn buscar_gnu(&self, tabla: &[u8], nombre: &str, h1: u32) -> Option<Simbolo> {
        let cubetas = leer_u32(tabla, 0)?;
        let primero = leer_u32(tabla, 4)?;
        let palabras_filtro = leer_u32(tabla, 8)?;
        let corrimiento = leer_u32(tabla, 12)?;
        if cubetas == 0 || palabras_filtro == 0 {
            return None;
        }
        // Filtro de Bloom: dos bits por nombre en una palabra de 64.
        let palabra = (h1 / 64) % palabras_filtro;
        let filtro = leer_u64(tabla, 16 + 8 * palabra as usize)?;
        let mascara = (1u64 << (h1 % 64)) | (1u64 << ((h1 >> (corrimiento % 32)) % 64));
        if filtro & mascara != mascara {
            return None;
        }
        let base_cubetas = 16 + 8 * palabras_filtro as usize;
        let base_cadenas = base_cubetas + 4 * cubetas as usize;
        let mut indice = leer_u32(tabla, base_cubetas + 4 * (h1 % cubetas) as usize)?;
        if indice < primero {
            return None;
        }
        loop {
            let h2 = leer_u32(tabla, base_cadenas + 4 * (indice - primero) as usize)?;
            if (h1 | 1) == (h2 | 1)
                && let Some(s) = self.coincide(indice, nombre)
            {
                return Some(s);
            }
            if h2 & 1 != 0 {
                return None;
            }
            indice = indice.checked_add(1)?;
        }
    }

    /// Reubicaciones con sumando: primero `DT_RELA`, después `DT_JMPREL`.
    pub fn reubicaciones(&self) -> impl Iterator<Item = Rela> + '_ {
        self.rela.chunks_exact(TAMANO_RELA as usize).chain(self.jmprel.chunks_exact(TAMANO_RELA as usize)).map(
            |entrada| {
                // `chunks_exact` garantiza 24 bytes.
                let informacion = leer_u64(entrada, 8).unwrap_or(0);
                Rela {
                    desplazamiento: leer_u64(entrada, 0).unwrap_or(0),
                    tipo: informacion as u32,
                    simbolo: (informacion >> 32) as u32,
                    sumando: leer_u64(entrada, 16).unwrap_or(0) as i64,
                }
            },
        )
    }

    /// Direcciones (sin base) que pide reubicar la tabla compacta `DT_RELR`:
    /// cada una es una relativa (base + lo que ya dice la palabra).
    pub fn relativas_compactas(&self) -> Vec<u64> {
        let mut direcciones = Vec::new();
        let mut siguiente = 0u64;
        for entrada in self.relr.chunks_exact(8) {
            let valor = u64::from_le_bytes([
                entrada[0], entrada[1], entrada[2], entrada[3], entrada[4], entrada[5], entrada[6], entrada[7],
            ]);
            if valor & 1 == 0 {
                direcciones.push(valor);
                siguiente = valor.wrapping_add(8);
            } else {
                let mut mapa = valor >> 1;
                let mut direccion = siguiente;
                while mapa != 0 {
                    if mapa & 1 != 0 {
                        direcciones.push(direccion);
                    }
                    mapa >>= 1;
                    direccion = direccion.wrapping_add(8);
                }
                siguiente = siguiente.wrapping_add(63 * 8);
            }
        }
        direcciones
    }

    /// Cantidad de reubicaciones (con sumando y compactas).
    pub fn cantidad_reubicaciones(&self) -> usize {
        (self.rela.len() + self.jmprel.len()) / TAMANO_RELA as usize + self.relr.len() / 8
    }
}

/// Un ELF validado para el cargador dinámico.
pub struct Imagen<'a> {
    pub elf: Elf<'a>,
    /// `true` si es `ET_DYN` (se carga en cualquier base); `false` si es
    /// `ET_EXEC` (va en las direcciones que dice el archivo).
    pub independiente: bool,
    /// `PT_INTERP`.
    pub interprete: Option<&'a str>,
    /// Segmentos `PT_LOAD` con memoria, en orden.
    pub cargables: Vec<CabeceraPrograma>,
    /// `PT_TLS`.
    pub tls: Option<CabeceraPrograma>,
    /// Páginas enteras de `PT_GNU_RELRO` (sin base).
    pub relro: Option<Rango>,
    /// Primera página y fin de la última (sin base).
    pub inicio: u64,
    pub fin: u64,
    /// Mayor alineación de los segmentos (al menos una página).
    pub alineacion: u64,
    /// La parte dinámica, si hay `PT_DYNAMIC`.
    pub dinamica: Option<Dinamica<'a>>,
}

fn abajo(v: u64) -> u64 {
    v & !(PAGINA - 1)
}

fn arriba(v: u64) -> Option<u64> {
    Some(v.checked_add(PAGINA - 1)? & !(PAGINA - 1))
}

/// Bytes del archivo que respaldan `[direccion, direccion + largo)` de la
/// imagen. `largo = None`: hasta el final del contenido de ese segmento.
fn en_archivo<'a>(
    datos: &'a [u8],
    cargables: &[CabeceraPrograma],
    direccion: u64,
    largo: Option<u64>,
) -> Option<&'a [u8]> {
    for p in cargables {
        let fin = p.direccion_virtual.checked_add(p.tamano_archivo)?;
        if direccion < p.direccion_virtual || direccion >= fin {
            continue;
        }
        let disponible = fin - direccion;
        let largo = largo.unwrap_or(disponible);
        if largo > disponible {
            return None;
        }
        let desde = usize::try_from(p.desplazamiento.checked_add(direccion - p.direccion_virtual)?).ok()?;
        let hasta = desde.checked_add(usize::try_from(largo).ok()?)?;
        return datos.get(desde..hasta);
    }
    // Una tabla vacía no necesita estar en ningún segmento.
    if largo == Some(0) { Some(&[]) } else { None }
}

impl<'a> Imagen<'a> {
    /// Valida `datos` (el archivo completo; puede traer ceros de más al
    /// final) y ubica sus tablas. `nombre` solo se usa en los mensajes.
    pub fn leer(datos: &'a [u8], nombre: &str) -> Result<Imagen<'a>, Rechazo> {
        let elf = Elf::leer(datos).map_err(|e| rechazo(format!("«{nombre}» no es un ELF que se pueda cargar: {e}")))?;
        let mut interprete = None;
        let mut cargables: Vec<CabeceraPrograma> = Vec::new();
        let mut tls = None;
        let mut relro = None;
        let mut dinamico = None;
        for p in elf.programas() {
            match p.tipo {
                PT_LOAD if p.tamano_memoria > 0 => cargables.push(p),
                PT_INTERP => {
                    let bytes = elf.contenido_programa(&p).ok_or_else(|| {
                        rechazo(format!("«{nombre}»: PT_INTERP fuera del archivo"))
                    })?;
                    let sin_cero = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
                    let texto = core::str::from_utf8(sin_cero)
                        .map_err(|_| rechazo(format!("«{nombre}»: el nombre del intérprete no es UTF-8")))?;
                    interprete = Some(texto);
                }
                PT_TLS => {
                    if tls.replace(p).is_some() {
                        return Err(rechazo(format!("«{nombre}» tiene más de un PT_TLS")));
                    }
                }
                PT_GNU_RELRO => {
                    if relro.is_some() {
                        return Err(rechazo(format!("«{nombre}» tiene más de un PT_GNU_RELRO")));
                    }
                    // Solo las páginas enteras de adentro quedan de solo lectura.
                    let desde = arriba(p.direccion_virtual)
                        .ok_or_else(|| rechazo(format!("«{nombre}»: PT_GNU_RELRO desborda")))?;
                    let hasta = abajo(p.direccion_virtual.saturating_add(p.tamano_memoria));
                    relro = Some(Rango { direccion: desde, largo: hasta.saturating_sub(desde) });
                }
                PT_DYNAMIC => {
                    if dinamico.replace(p).is_some() {
                        return Err(rechazo(format!("«{nombre}» tiene más de un PT_DYNAMIC")));
                    }
                }
                _ => {}
            }
        }

        // Segmentos: W^X, en orden y sin compartir páginas.
        let mut alineacion = PAGINA;
        let mut fin_anterior = 0u64;
        for (i, p) in cargables.iter().enumerate() {
            if p.es_escribible() && p.es_ejecutable() {
                return Err(rechazo(format!(
                    "«{nombre}»: el segmento {:#x}..{:#x} es escribible y ejecutable a la vez (W^X)",
                    p.direccion_virtual,
                    p.direccion_virtual + p.tamano_memoria
                )));
            }
            if p.alineacion > alineacion {
                alineacion = p.alineacion;
            }
            let inicio = abajo(p.direccion_virtual);
            if i > 0 && inicio < fin_anterior {
                return Err(rechazo(format!(
                    "«{nombre}»: el segmento {:#x} comparte página con el anterior o está fuera de orden",
                    p.direccion_virtual
                )));
            }
            fin_anterior = arriba(p.direccion_virtual + p.tamano_memoria)
                .ok_or_else(|| rechazo(format!("«{nombre}»: un segmento desborda")))?;
        }
        if alineacion > 1 << 30 {
            return Err(rechazo(format!("«{nombre}»: alineación de segmento {alineacion:#x} (máximo 1 GiB)")));
        }

        let dinamica = match dinamico {
            Some(p) => Some(Self::leer_dinamica(&elf, &cargables, &p, nombre)?),
            None => None,
        };
        let primero = cargables.first().map(|p| abajo(p.direccion_virtual)).unwrap_or(0);
        Ok(Imagen {
            independiente: elf.es_independiente(),
            elf,
            interprete,
            cargables,
            tls,
            relro,
            inicio: primero,
            fin: fin_anterior,
            alineacion,
            dinamica,
        })
    }

    fn leer_dinamica(
        elf: &Elf<'a>,
        cargables: &[CabeceraPrograma],
        p: &CabeceraPrograma,
        nombre: &str,
    ) -> Result<Dinamica<'a>, Rechazo> {
        let datos = elf.datos();
        let tabla = elf
            .contenido_programa(p)
            .ok_or_else(|| rechazo(format!("«{nombre}»: PT_DYNAMIC fuera del archivo")))?;
        let mut valores: [Option<u64>; 38] = [None; 38];
        let mut necesarias_crudas: Vec<u64> = Vec::new();
        let mut gnu_hash = None;
        let mut flags = 0u64;
        let mut simbolica = false;
        for entrada in tabla.chunks_exact(TAMANO_DINAMICA) {
            let etiqueta = leer_u64(entrada, 0).unwrap_or(DT_NULL);
            let valor = leer_u64(entrada, 8).unwrap_or(0);
            match etiqueta {
                DT_NULL => break,
                DT_NEEDED => necesarias_crudas.push(valor),
                DT_GNU_HASH => gnu_hash = Some(valor),
                DT_FLAGS => flags = valor,
                DT_SYMBOLIC => simbolica = true,
                DT_TEXTREL => {
                    return Err(rechazo(format!(
                        "«{nombre}» pide reubicar su texto (DT_TEXTREL): no se escribe en un segmento ejecutable (W^X)"
                    )));
                }
                DT_REL | DT_RELSZ => {
                    return Err(rechazo(format!(
                        "«{nombre}» trae reubicaciones sin sumando (DT_REL), que x86-64 no usa y este cargador no aplica"
                    )));
                }
                e if (e as usize) < valores.len() => valores[e as usize] = Some(valor),
                _ => {}
            }
        }
        if flags & DF_TEXTREL != 0 {
            return Err(rechazo(format!("«{nombre}» pide reubicar su texto (DF_TEXTREL)")));
        }
        simbolica |= flags & DF_SYMBOLIC != 0;
        let valor = |etiqueta: u64| valores[etiqueta as usize];
        if let Some(t) = valor(DT_RELAENT)
            && t != TAMANO_RELA
        {
            return Err(rechazo(format!("«{nombre}»: DT_RELAENT = {t}, x86-64 usa {TAMANO_RELA}")));
        }
        if let Some(t) = valor(DT_SYMENT)
            && t != TAMANO_SIMBOLO
        {
            return Err(rechazo(format!("«{nombre}»: DT_SYMENT = {t}, x86-64 usa {TAMANO_SIMBOLO}")));
        }
        if let Some(t) = valor(DT_RELRENT)
            && t != 8
        {
            return Err(rechazo(format!("«{nombre}»: DT_RELRENT = {t}, x86-64 usa 8")));
        }
        if valor(DT_JMPREL).is_some()
            && let Some(clase) = valor(DT_PLTREL)
            && clase != DT_RELA
        {
            return Err(rechazo(format!("«{nombre}»: DT_PLTREL = {clase}, solo se aplican tablas con sumando (DT_RELA)")));
        }

        let ubicar = |que: &str, direccion: Option<u64>, largo: Option<u64>| -> Result<&'a [u8], Rechazo> {
            match direccion {
                None => Ok(&[]),
                Some(d) => en_archivo(datos, cargables, d, largo).ok_or_else(|| {
                    rechazo(format!("«{nombre}»: la tabla {que} ({d:#x}, {largo:?} bytes) no cae dentro del archivo"))
                }),
            }
        };
        let cadenas = ubicar("DT_STRTAB", valor(DT_STRTAB), Some(valor(DT_STRSZ).unwrap_or(0)))?;
        let simbolos = ubicar("DT_SYMTAB", valor(DT_SYMTAB), None)?;
        let hash = match valor(DT_HASH) {
            Some(d) => Some(ubicar("DT_HASH", Some(d), None)?),
            None => None,
        };
        let gnu = match gnu_hash {
            Some(d) => Some(ubicar("DT_GNU_HASH", Some(d), None)?),
            None => None,
        };
        let rela = ubicar("DT_RELA", valor(DT_RELA), Some(valor(DT_RELASZ).unwrap_or(0)))?;
        let jmprel = ubicar("DT_JMPREL", valor(DT_JMPREL), Some(valor(DT_PLTRELSZ).unwrap_or(0)))?;
        let relr = ubicar("DT_RELR", valor(DT_RELR), Some(valor(DT_RELRSZ).unwrap_or(0)))?;
        if rela.len() % TAMANO_RELA as usize != 0 || jmprel.len() % TAMANO_RELA as usize != 0 || relr.len() % 8 != 0 {
            return Err(rechazo(format!("«{nombre}»: una tabla de reubicaciones no tiene entradas enteras")));
        }
        let arreglo = |direccion: u64, tamano: u64| -> Option<Rango> {
            if direccion == 0 || tamano == 0 { None } else { Some(Rango { direccion, largo: tamano / 8 }) }
        };
        let mut necesarias = Vec::new();
        for desplazamiento in necesarias_crudas {
            let texto = cadena(cadenas, desplazamiento)
                .ok_or_else(|| rechazo(format!("«{nombre}»: un DT_NEEDED no es un nombre válido")))?;
            necesarias.push(texto);
        }
        let soname = match valor(DT_SONAME) {
            Some(d) => Some(cadena(cadenas, d).ok_or_else(|| rechazo(format!("«{nombre}»: DT_SONAME inválido")))?),
            None => None,
        };
        Ok(Dinamica {
            necesarias,
            soname,
            simbolos,
            cadenas,
            hash,
            gnu_hash: gnu,
            rela,
            jmprel,
            relr,
            init: valor(DT_INIT).filter(|&d| d != 0),
            fini: valor(DT_FINI).filter(|&d| d != 0),
            preinit_array: arreglo(valor(DT_PREINIT_ARRAY).unwrap_or(0), valor(DT_PREINIT_ARRAYSZ).unwrap_or(0)),
            init_array: arreglo(valor(DT_INIT_ARRAY).unwrap_or(0), valor(DT_INIT_ARRAYSZ).unwrap_or(0)),
            fini_array: arreglo(valor(DT_FINI_ARRAY).unwrap_or(0), valor(DT_FINI_ARRAYSZ).unwrap_or(0)),
            simbolica,
        })
    }

    /// Contenido del archivo de un segmento (`p_filesz` bytes).
    pub fn contenido(&self, p: &CabeceraPrograma) -> Option<&'a [u8]> {
        self.elf.contenido_programa(p)
    }

    /// Bytes de la imagen en páginas enteras.
    pub fn tamano(&self) -> u64 {
        self.fin - self.inicio
    }
}
