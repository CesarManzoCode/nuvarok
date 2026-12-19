//! Lectura de archivos ELF64 little-endian para x86_64, sin memoria dinámica.
//!
//! `Elf::leer` valida de una vez todas las tablas contra el tamaño del archivo
//! (cabecera, cabeceras de programa y de sección, contenido de cada sección y
//! de cada segmento cargable). Después de eso ningún acceso puede salirse del
//! archivo; aun así cada lectura vuelve a comprobar sus límites y devuelve
//! `None` en vez de entrar en pánico.

use core::fmt;

pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;
pub const PT_TLS: u32 = 7;

pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

pub const SHT_SYMTAB: u32 = 2;
pub const SHT_STRTAB: u32 = 3;
pub const SHT_RELA: u32 = 4;
pub const SHT_NOBITS: u32 = 8;
pub const SHF_ALLOC: u64 = 2;

pub const STT_OBJECT: u8 = 1;
pub const STT_FUNC: u8 = 2;

/// Reubicación relativa de x86_64: valor = base + sumando.
pub const R_X86_64_RELATIVE: u32 = 8;

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const TAMANO_CABECERA: usize = 64;
const TAMANO_PROGRAMA: usize = 56;
const TAMANO_SECCION: usize = 64;
const TAMANO_SIMBOLO: usize = 24;
const TAMANO_RELA: usize = 24;
const PAGINA: u64 = 4096;

/// Por qué se rechazó un archivo ELF.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorElf {
    /// El archivo es más corto que la cabecera.
    Corto,
    /// No empieza con `\x7fELF`.
    Magia,
    /// No es de 64 bits.
    No64Bits,
    /// No es little-endian.
    NoLittleEndian,
    /// La versión del formato no es 1.
    Version,
    /// No es para x86_64.
    NoEsX86_64,
    /// No es ejecutable ni independiente de su posición.
    TipoNoSoportado,
    /// La tabla de cabeceras de programa no cabe en el archivo o tiene tamaño de entrada erróneo.
    TablaProgramas,
    /// La tabla de cabeceras de sección no cabe en el archivo o tiene tamaño de entrada erróneo.
    TablaSecciones,
    /// El contenido de un segmento o de una sección queda fuera del archivo.
    ContenidoFuera,
    /// Un segmento cargable es incoherente (tamaño en archivo mayor que en memoria,
    /// direcciones que desbordan o alineación inválida).
    SegmentoInvalido,
    /// No tiene ningún segmento PT_LOAD.
    SinSegmentos,
    /// La tabla de reubicaciones tiene un tamaño que no es múltiplo de la entrada.
    Reubicaciones,
    /// La tabla de símbolos está mal formada.
    Simbolos,
    /// El punto de entrada no cae dentro de la imagen.
    EntradaFuera,
}

impl fmt::Display for ErrorElf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorElf::Corto => "ELF más corto que su cabecera",
            ErrorElf::Magia => "ELF sin la firma 7f 45 4c 46",
            ErrorElf::No64Bits => "ELF que no es de 64 bits",
            ErrorElf::NoLittleEndian => "ELF que no es little-endian",
            ErrorElf::Version => "ELF con versión distinta de 1",
            ErrorElf::NoEsX86_64 => "ELF que no es para x86_64",
            ErrorElf::TipoNoSoportado => "ELF que no es ejecutable ni independiente de su posición",
            ErrorElf::TablaProgramas => "tabla de cabeceras de programa fuera del archivo o mal formada",
            ErrorElf::TablaSecciones => "tabla de cabeceras de sección fuera del archivo o mal formada",
            ErrorElf::ContenidoFuera => "contenido de un segmento o sección fuera del archivo",
            ErrorElf::SegmentoInvalido => "segmento cargable incoherente",
            ErrorElf::SinSegmentos => "ELF sin segmentos cargables",
            ErrorElf::Reubicaciones => "tabla de reubicaciones mal formada",
            ErrorElf::Simbolos => "tabla de símbolos mal formada",
            ErrorElf::EntradaFuera => "punto de entrada fuera de la imagen",
        })
    }
}

/// Cabecera de programa (segmento).
#[derive(Clone, Copy, Debug)]
pub struct CabeceraPrograma {
    pub tipo: u32,
    pub banderas: u32,
    pub desplazamiento: u64,
    pub direccion_virtual: u64,
    pub direccion_fisica: u64,
    pub tamano_archivo: u64,
    pub tamano_memoria: u64,
    pub alineacion: u64,
}

impl CabeceraPrograma {
    pub fn es_legible(&self) -> bool {
        self.banderas & PF_R != 0
    }
    pub fn es_escribible(&self) -> bool {
        self.banderas & PF_W != 0
    }
    pub fn es_ejecutable(&self) -> bool {
        self.banderas & PF_X != 0
    }
}

/// Cabecera de sección.
#[derive(Clone, Copy, Debug)]
pub struct CabeceraSeccion {
    pub nombre: u32,
    pub tipo: u32,
    pub banderas: u64,
    pub direccion: u64,
    pub desplazamiento: u64,
    pub tamano: u64,
    pub enlace: u32,
    pub informacion: u32,
    pub alineacion: u64,
    pub tamano_entrada: u64,
}

/// Una reubicación con sumando explícito (`.rela.dyn`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rela {
    pub desplazamiento: u64,
    pub tipo: u32,
    pub simbolo: u32,
    pub sumando: i64,
}

fn leer_u16(datos: &[u8], pos: usize) -> Option<u16> {
    let fin = pos.checked_add(2)?;
    Some(u16::from_le_bytes(datos.get(pos..fin)?.try_into().ok()?))
}

fn leer_u32(datos: &[u8], pos: usize) -> Option<u32> {
    let fin = pos.checked_add(4)?;
    Some(u32::from_le_bytes(datos.get(pos..fin)?.try_into().ok()?))
}

fn leer_u64(datos: &[u8], pos: usize) -> Option<u64> {
    let fin = pos.checked_add(8)?;
    Some(u64::from_le_bytes(datos.get(pos..fin)?.try_into().ok()?))
}

fn a_usize(valor: u64) -> Option<usize> {
    usize::try_from(valor).ok()
}

fn alinear_abajo(valor: u64) -> u64 {
    valor & !(PAGINA - 1)
}

fn alinear_arriba(valor: u64) -> Option<u64> {
    Some(valor.checked_add(PAGINA - 1)? & !(PAGINA - 1))
}

/// Un archivo ELF validado.
#[derive(Clone, Copy)]
pub struct Elf<'a> {
    datos: &'a [u8],
    tipo: u16,
    entrada: u64,
    programas_desplazamiento: usize,
    programas_cantidad: usize,
    secciones_desplazamiento: usize,
    secciones_cantidad: usize,
    indice_nombres: usize,
    minimo: u64,
    maximo: u64,
}

impl<'a> Elf<'a> {
    /// Valida `datos` y devuelve el lector, o dice por qué no se puede usar.
    pub fn leer(datos: &'a [u8]) -> Result<Elf<'a>, ErrorElf> {
        if datos.len() < TAMANO_CABECERA {
            return Err(ErrorElf::Corto);
        }
        if datos[0..4] != [0x7f, b'E', b'L', b'F'] {
            return Err(ErrorElf::Magia);
        }
        if datos[4] != 2 {
            return Err(ErrorElf::No64Bits);
        }
        if datos[5] != 1 {
            return Err(ErrorElf::NoLittleEndian);
        }
        if datos[6] != 1 {
            return Err(ErrorElf::Version);
        }
        let tipo = leer_u16(datos, 16).ok_or(ErrorElf::Corto)?;
        let maquina = leer_u16(datos, 18).ok_or(ErrorElf::Corto)?;
        if maquina != EM_X86_64 {
            return Err(ErrorElf::NoEsX86_64);
        }
        if tipo != ET_EXEC && tipo != ET_DYN {
            return Err(ErrorElf::TipoNoSoportado);
        }
        let entrada = leer_u64(datos, 24).ok_or(ErrorElf::Corto)?;
        let ph_desp = leer_u64(datos, 32).ok_or(ErrorElf::Corto)?;
        let sh_desp = leer_u64(datos, 40).ok_or(ErrorElf::Corto)?;
        let ph_tam = leer_u16(datos, 54).ok_or(ErrorElf::Corto)? as usize;
        let ph_num = leer_u16(datos, 56).ok_or(ErrorElf::Corto)? as usize;
        let sh_tam = leer_u16(datos, 58).ok_or(ErrorElf::Corto)? as usize;
        let sh_num = leer_u16(datos, 60).ok_or(ErrorElf::Corto)? as usize;
        let sh_nombres = leer_u16(datos, 62).ok_or(ErrorElf::Corto)? as usize;

        if ph_num > 0 && ph_tam != TAMANO_PROGRAMA {
            return Err(ErrorElf::TablaProgramas);
        }
        if sh_num > 0 && sh_tam != TAMANO_SECCION {
            return Err(ErrorElf::TablaSecciones);
        }
        let ph_desp = a_usize(ph_desp).ok_or(ErrorElf::TablaProgramas)?;
        let sh_desp = a_usize(sh_desp).ok_or(ErrorElf::TablaSecciones)?;
        let ph_bytes = ph_num.checked_mul(TAMANO_PROGRAMA).ok_or(ErrorElf::TablaProgramas)?;
        let sh_bytes = sh_num.checked_mul(TAMANO_SECCION).ok_or(ErrorElf::TablaSecciones)?;
        if ph_num > 0 && ph_desp.checked_add(ph_bytes).map_or(true, |fin| fin > datos.len()) {
            return Err(ErrorElf::TablaProgramas);
        }
        if sh_num > 0 && sh_desp.checked_add(sh_bytes).map_or(true, |fin| fin > datos.len()) {
            return Err(ErrorElf::TablaSecciones);
        }
        if sh_num > 0 && sh_nombres >= sh_num {
            return Err(ErrorElf::TablaSecciones);
        }

        let mut elf = Elf {
            datos,
            tipo,
            entrada,
            programas_desplazamiento: ph_desp,
            programas_cantidad: ph_num,
            secciones_desplazamiento: sh_desp,
            secciones_cantidad: sh_num,
            indice_nombres: sh_nombres,
            minimo: 0,
            maximo: 0,
        };

        // Segmentos: contenido dentro del archivo y extensión de la imagen.
        let mut minimo = u64::MAX;
        let mut maximo = 0u64;
        for programa in elf.programas() {
            if programa.tipo != PT_LOAD {
                continue;
            }
            if programa.tamano_archivo > programa.tamano_memoria {
                return Err(ErrorElf::SegmentoInvalido);
            }
            if programa.alineacion > 1 && !programa.alineacion.is_power_of_two() {
                return Err(ErrorElf::SegmentoInvalido);
            }
            let fin_virtual = programa
                .direccion_virtual
                .checked_add(programa.tamano_memoria)
                .ok_or(ErrorElf::SegmentoInvalido)?;
            if elf.contenido_programa(&programa).is_none() {
                return Err(ErrorElf::ContenidoFuera);
            }
            minimo = minimo.min(programa.direccion_virtual);
            maximo = maximo.max(fin_virtual);
        }
        if minimo == u64::MAX || maximo <= minimo {
            return Err(ErrorElf::SinSegmentos);
        }
        elf.minimo = alinear_abajo(minimo);
        elf.maximo = alinear_arriba(maximo).ok_or(ErrorElf::SegmentoInvalido)?;
        if elf.entrada < elf.minimo || elf.entrada >= elf.maximo {
            return Err(ErrorElf::EntradaFuera);
        }

        // Secciones: contenido dentro del archivo y tablas con entradas enteras.
        for seccion in elf.secciones() {
            if seccion.tipo == SHT_NOBITS {
                continue;
            }
            if elf.contenido_seccion(&seccion).is_none() {
                return Err(ErrorElf::ContenidoFuera);
            }
            if seccion.tipo == SHT_RELA && seccion.banderas & SHF_ALLOC != 0 {
                if seccion.tamano_entrada != TAMANO_RELA as u64 || seccion.tamano % TAMANO_RELA as u64 != 0 {
                    return Err(ErrorElf::Reubicaciones);
                }
            }
            if seccion.tipo == SHT_SYMTAB {
                if seccion.tamano_entrada != TAMANO_SIMBOLO as u64 || seccion.tamano % TAMANO_SIMBOLO as u64 != 0 {
                    return Err(ErrorElf::Simbolos);
                }
                let cadenas = elf.seccion(seccion.enlace as usize).ok_or(ErrorElf::Simbolos)?;
                if cadenas.tipo != SHT_STRTAB || elf.contenido_seccion(&cadenas).is_none() {
                    return Err(ErrorElf::Simbolos);
                }
            }
        }
        Ok(elf)
    }

    /// Los bytes del archivo completo.
    pub fn datos(&self) -> &'a [u8] {
        self.datos
    }

    /// ¿Es independiente de su posición (ET_DYN)? Solo esos se pueden cargar en una base aleatoria.
    pub fn es_independiente(&self) -> bool {
        self.tipo == ET_DYN
    }

    /// Dirección virtual del punto de entrada tal como está en el archivo.
    pub fn punto_de_entrada(&self) -> u64 {
        self.entrada
    }

    /// Menor dirección virtual de los segmentos PT_LOAD, alineada hacia abajo a página.
    pub fn direccion_minima(&self) -> u64 {
        self.minimo
    }

    /// Bytes entre la menor y la mayor dirección virtual de los PT_LOAD,
    /// alineado a página.
    pub fn tamano_imagen(&self) -> u64 {
        self.maximo - self.minimo
    }

    /// Cabecera de programa número `indice`.
    pub fn programa(&self, indice: usize) -> Option<CabeceraPrograma> {
        if indice >= self.programas_cantidad {
            return None;
        }
        let p = self.programas_desplazamiento + indice * TAMANO_PROGRAMA;
        let d = self.datos;
        Some(CabeceraPrograma {
            tipo: leer_u32(d, p)?,
            banderas: leer_u32(d, p + 4)?,
            desplazamiento: leer_u64(d, p + 8)?,
            direccion_virtual: leer_u64(d, p + 16)?,
            direccion_fisica: leer_u64(d, p + 24)?,
            tamano_archivo: leer_u64(d, p + 32)?,
            tamano_memoria: leer_u64(d, p + 40)?,
            alineacion: leer_u64(d, p + 48)?,
        })
    }

    /// Todas las cabeceras de programa, en orden.
    pub fn programas(&self) -> impl Iterator<Item = CabeceraPrograma> + '_ {
        (0..self.programas_cantidad).filter_map(move |i| self.programa(i))
    }

    /// Cabecera de sección número `indice`.
    pub fn seccion(&self, indice: usize) -> Option<CabeceraSeccion> {
        if indice >= self.secciones_cantidad {
            return None;
        }
        let p = self.secciones_desplazamiento + indice * TAMANO_SECCION;
        let d = self.datos;
        Some(CabeceraSeccion {
            nombre: leer_u32(d, p)?,
            tipo: leer_u32(d, p + 4)?,
            banderas: leer_u64(d, p + 8)?,
            direccion: leer_u64(d, p + 16)?,
            desplazamiento: leer_u64(d, p + 24)?,
            tamano: leer_u64(d, p + 32)?,
            enlace: leer_u32(d, p + 40)?,
            informacion: leer_u32(d, p + 44)?,
            alineacion: leer_u64(d, p + 48)?,
            tamano_entrada: leer_u64(d, p + 56)?,
        })
    }

    /// Todas las cabeceras de sección, en orden.
    pub fn secciones(&self) -> impl Iterator<Item = CabeceraSeccion> + '_ {
        (0..self.secciones_cantidad).filter_map(move |i| self.seccion(i))
    }

    /// Bytes del archivo que respaldan un segmento (`tamano_archivo`).
    pub fn contenido_programa(&self, programa: &CabeceraPrograma) -> Option<&'a [u8]> {
        let inicio = a_usize(programa.desplazamiento)?;
        let fin = inicio.checked_add(a_usize(programa.tamano_archivo)?)?;
        self.datos.get(inicio..fin)
    }

    /// Bytes de una sección (vacío para NOBITS).
    pub fn contenido_seccion(&self, seccion: &CabeceraSeccion) -> Option<&'a [u8]> {
        if seccion.tipo == SHT_NOBITS {
            return Some(&[]);
        }
        let inicio = a_usize(seccion.desplazamiento)?;
        let fin = inicio.checked_add(a_usize(seccion.tamano)?)?;
        self.datos.get(inicio..fin)
    }

    /// Texto terminado en 0 que empieza en `desplazamiento` dentro de `tabla`.
    fn cadena(tabla: &'a [u8], desplazamiento: usize) -> Option<&'a str> {
        let resto = tabla.get(desplazamiento..)?;
        let largo = resto.iter().position(|&b| b == 0)?;
        core::str::from_utf8(&resto[..largo]).ok()
    }

    /// Nombre de una sección, de la tabla de nombres del archivo.
    pub fn nombre_seccion(&self, seccion: &CabeceraSeccion) -> Option<&'a str> {
        let tabla = self.contenido_seccion(&self.seccion(self.indice_nombres)?)?;
        Self::cadena(tabla, seccion.nombre as usize)
    }

    /// Qué símbolo contiene `direccion` (dirección virtual como está en el
    /// archivo, sin sumar la base de carga). Recorre linealmente los símbolos
    /// de función y de objeto con tamaño y devuelve el nombre y el
    /// desplazamiento dentro del símbolo; si varios la contienen, el que
    /// empieza más cerca.
    pub fn simbolo_en(&self, direccion: u64) -> Option<(&'a str, u64)> {
        let tabla = self.secciones().find(|s| s.tipo == SHT_SYMTAB)?;
        let entradas = self.contenido_seccion(&tabla)?;
        let cadenas = self.contenido_seccion(&self.seccion(tabla.enlace as usize)?)?;
        let mut mejor: Option<(u32, u64)> = None;
        for entrada in entradas.chunks_exact(TAMANO_SIMBOLO) {
            let nombre = leer_u32(entrada, 0)?;
            let informacion = *entrada.get(4)?;
            let tipo = informacion & 0xf;
            if tipo != STT_FUNC && tipo != STT_OBJECT {
                continue;
            }
            let valor = leer_u64(entrada, 8)?;
            let tamano = leer_u64(entrada, 16)?;
            if tamano == 0 || direccion < valor || direccion - valor >= tamano {
                continue;
            }
            if mejor.map_or(true, |(_, v)| valor > v) {
                mejor = Some((nombre, valor));
            }
        }
        let (nombre, valor) = mejor?;
        let texto = Self::cadena(cadenas, nombre as usize).unwrap_or("?");
        Some((texto, direccion - valor))
    }

    /// Todas las reubicaciones de las secciones RELA que se cargan en memoria
    /// (`.rela.dyn`), una tras otra.
    pub fn reubicaciones(&self) -> Reubicaciones<'_, 'a> {
        Reubicaciones { elf: self, seccion: 0, entrada: 0 }
    }
}

/// Iterador de `Elf::reubicaciones`.
pub struct Reubicaciones<'e, 'a> {
    elf: &'e Elf<'a>,
    seccion: usize,
    entrada: usize,
}

impl Iterator for Reubicaciones<'_, '_> {
    type Item = Rela;

    fn next(&mut self) -> Option<Rela> {
        while self.seccion < self.elf.secciones_cantidad {
            let cabecera = self.elf.seccion(self.seccion)?;
            if cabecera.tipo == SHT_RELA && cabecera.banderas & SHF_ALLOC != 0 {
                let contenido = self.elf.contenido_seccion(&cabecera)?;
                let inicio = self.entrada * TAMANO_RELA;
                if let Some(bytes) = contenido.get(inicio..inicio + TAMANO_RELA) {
                    self.entrada += 1;
                    let informacion = leer_u64(bytes, 8)?;
                    return Some(Rela {
                        desplazamiento: leer_u64(bytes, 0)?,
                        tipo: informacion as u32,
                        simbolo: (informacion >> 32) as u32,
                        sumando: leer_u64(bytes, 16)? as i64,
                    });
                }
            }
            self.seccion += 1;
            self.entrada = 0;
        }
        None
    }
}
