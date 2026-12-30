//! Sistema de archivos FAT (FAT12, FAT16 y FAT32, con nombres largos) en modo
//! usuario, sobre cualquier aparato de bloques (`comun::bloques`).
//!
//! Lee, crea, escribe, trunca, renombra, mueve y borra archivos y
//! directorios. No guarda escrituras en memoria: cada operación queda escrita
//! en el aparato al volver, y `sincronizar` escribe FSInfo y pide al aparato
//! que vacíe lo suyo. Guarda para no releerlos un tramo de la FAT, cadenas de
//! clústeres ya recorridas y directorios ya interpretados.
//!
//! Las rutas usan `/` como separador, empiezan o no con `/`, y no admiten los
//! componentes `.` ni `..` (resolverlos es del árbol de nombres de encima).
//! Los nombres se comparan sin distinguir mayúsculas, como en FAT; se busca
//! tanto por nombre largo como por nombre corto.
//!
//! Además de esa API por rutas, `archivos` adapta el volumen a la interfaz
//! `comun::archivos::SistemaArchivos` (por número de nodo) que usa el servicio
//! `archivos`: `reconocer`, `montar` y `Volumen`.

#![no_std]

extern crate alloc;

pub mod archivos;
mod formato;
pub mod nombres;
pub mod volumen;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

pub use comun::bloques::{AparatoBloques, DiscoMemoria, ErrorBloques};
pub use archivos::{NODO_RAIZ, Volumen, montar, reconocer};
pub use formato::formatear;
pub use volumen::{Geometria, TipoFat};

/// Bits de atributo de una entrada.
pub mod atributo {
    pub const SOLO_LECTURA: u8 = 0x01;
    pub const OCULTO: u8 = 0x02;
    pub const SISTEMA: u8 = 0x04;
    pub const ETIQUETA: u8 = 0x08;
    pub const DIRECTORIO: u8 = 0x10;
    pub const ARCHIVO: u8 = 0x20;
    /// Combinación que marca una entrada de nombre largo.
    pub const NOMBRE_LARGO: u8 = 0x0F;
}

/// Lo más que puede medir un archivo en FAT.
pub const TAMANO_MAXIMO: u64 = u32::MAX as u64;
/// Bytes de la FAT que se traen de una vez.
const BYTES_VENTANA_FAT: u32 = 32 * 1024;
/// Lo más que se pide al aparato en una sola lectura o escritura.
const BYTES_PEDIDO: u64 = 128 * 1024;
/// Cadenas y directorios que se recuerdan de cada clase; al llenarse se tiran
/// todos.
const RECORDADOS: usize = 32;
/// Lo más que puede tener un directorio, en entradas de 32 bytes.
const RANURAS_MAXIMAS: usize = 65536;
/// Marcas de un reemplazo por renombrado a medias (`Fat::reemplazar`), en el
/// byte 12 de la entrada corta («NT reservado»: DOS y Windows solo ponen ahí
/// los bits 0x08 y 0x10, de minúsculas). La del origen dice que va a ser
/// reemplazado sobre otro; la del destino, que ya tiene los datos del origen.
const MARCA_ORIGEN: u8 = 0x80;
const MARCA_DESTINO: u8 = 0x40;

/// Por qué falló una operación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorFat {
    /// El aparato de bloques falló.
    Aparato(ErrorBloques),
    /// El volumen no es un FAT válido; dice qué regla no cumple.
    Formato(&'static str),
    NoEncontrado,
    YaExiste,
    NoEsDirectorio,
    EsDirectorio,
    DirectorioNoVacio,
    /// Nombre vacío, `.`, `..`, con caracteres prohibidos, terminado en punto
    /// o espacio, de más de 255 unidades UTF-16, o la raíz donde no se puede.
    NombreInvalido,
    /// No quedan clústeres libres.
    SinEspacio,
    /// El directorio no admite más entradas (raíz fija de FAT12/16, 65536
    /// entradas, o se acabaron los nombres cortos con cola).
    DirectorioLleno,
    /// El archivo pasaría de 4 GiB menos 1 byte.
    ArchivoDemasiadoGrande,
    /// Una cadena de clústeres sale del volumen, se corta, se cierra sobre sí
    /// misma o es más corta que el tamaño del archivo; lleva el clúster donde
    /// se vio.
    CadenaRota(u32),
    /// Se quiso mover un directorio dentro de sí mismo.
    DentroDeSiMismo,
    /// El aparato es de solo lectura.
    SoloLectura,
}

impl ErrorFat {
    pub fn nombre(&self) -> &'static str {
        match self {
            ErrorFat::Aparato(_) => "fallo del aparato de bloques",
            ErrorFat::Formato(_) => "no es un volumen FAT válido",
            ErrorFat::NoEncontrado => "no existe",
            ErrorFat::YaExiste => "ya existe",
            ErrorFat::NoEsDirectorio => "no es un directorio",
            ErrorFat::EsDirectorio => "es un directorio",
            ErrorFat::DirectorioNoVacio => "el directorio no está vacío",
            ErrorFat::NombreInvalido => "nombre inválido",
            ErrorFat::SinEspacio => "no queda espacio",
            ErrorFat::DirectorioLleno => "el directorio está lleno",
            ErrorFat::ArchivoDemasiadoGrande => "el archivo pasaría de 4 GiB",
            ErrorFat::CadenaRota(_) => "cadena de clústeres rota",
            ErrorFat::DentroDeSiMismo => "un directorio no puede ir dentro de sí mismo",
            ErrorFat::SoloLectura => "el aparato es de solo lectura",
        }
    }
}

impl fmt::Display for ErrorFat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorFat::Aparato(e) => write!(f, "{}: {:?}", self.nombre(), e),
            ErrorFat::Formato(m) => write!(f, "{}: {}", self.nombre(), m),
            ErrorFat::CadenaRota(c) => write!(f, "{} en el clúster {}", self.nombre(), c),
            _ => f.write_str(self.nombre()),
        }
    }
}

impl From<ErrorBloques> for ErrorFat {
    fn from(e: ErrorBloques) -> ErrorFat {
        match e {
            ErrorBloques::SoloLectura => ErrorFat::SoloLectura,
            otro => ErrorFat::Aparato(otro),
        }
    }
}

type R<T> = Result<T, ErrorFat>;

/// Fecha y hora como las guarda FAT (de 1980 a 2107, segundos pares).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fecha {
    pub anio: u16,
    pub mes: u8,
    pub dia: u8,
    pub hora: u8,
    pub minuto: u8,
    pub segundo: u8,
}

impl Fecha {
    /// 1980-01-01 00:00:00, la que se pone si no hay reloj.
    pub const ORIGEN: Fecha = Fecha { anio: 1980, mes: 1, dia: 1, hora: 0, minuto: 0, segundo: 0 };

    /// (fecha, hora, centésimas sobre los segundos pares).
    fn a_fat(self) -> (u16, u16, u8) {
        let anio = self.anio.clamp(1980, 2107) - 1980;
        let mes = self.mes.clamp(1, 12) as u16;
        let dia = self.dia.clamp(1, 31) as u16;
        let fecha = anio << 9 | mes << 5 | dia;
        let hora = (self.hora.min(23) as u16) << 11 | (self.minuto.min(59) as u16) << 5 | (self.segundo.min(59) / 2) as u16;
        (fecha, hora, (self.segundo.min(59) % 2) * 100)
    }

    fn de_fat(fecha: u16, hora: u16) -> Fecha {
        Fecha {
            anio: 1980 + (fecha >> 9),
            mes: ((fecha >> 5) & 0x0F) as u8,
            dia: (fecha & 0x1F) as u8,
            hora: (hora >> 11) as u8,
            minuto: ((hora >> 5) & 0x3F) as u8,
            segundo: ((hora & 0x1F) * 2) as u8,
        }
    }
}

impl fmt::Display for Fecha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.anio, self.mes, self.dia, self.hora, self.minuto, self.segundo
        )
    }
}

/// Lo que se sabe de una entrada de directorio.
#[derive(Clone, Debug)]
pub struct Entrada {
    /// El nombre largo, o el corto si no tiene largo.
    pub nombre: String,
    /// El nombre corto 8.3.
    pub nombre_corto: String,
    pub atributos: u8,
    pub tamano: u32,
    pub primer_cluster: u32,
    pub creado: Fecha,
    pub modificado: Fecha,
}

impl Entrada {
    pub fn es_directorio(&self) -> bool {
        self.atributos & atributo::DIRECTORIO != 0
    }
}

/// Resultado de recorrer todo el volumen comparando directorios y FAT.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Revision {
    pub archivos: u32,
    pub directorios: u32,
    /// Clústeres alcanzados desde algún directorio.
    pub clusteres_en_uso: u32,
    /// Clústeres no libres en la FAT (sin contar los marcados malos).
    pub clusteres_ocupados: u32,
    pub clusteres_libres: u32,
    pub clusteres_malos: u32,
    /// Ocupados en la FAT que ningún directorio alcanza.
    pub perdidos: u32,
    /// Clústeres alcanzados por más de una cadena.
    pub cruzados: u32,
    /// Archivos cuya cadena no tiene los clústeres que pide su tamaño.
    pub largos_incoherentes: u32,
    /// Cadenas que salen del volumen, se cortan o se cierran sobre sí.
    pub cadenas_rotas: u32,
}

impl Revision {
    /// Sin clústeres perdidos, cruzados, cadenas rotas ni largos incoherentes.
    pub fn sana(&self) -> bool {
        self.perdidos == 0 && self.cruzados == 0 && self.largos_incoherentes == 0 && self.cadenas_rotas == 0
    }
}

/// Un directorio: la raíz fija de FAT12/16 o una cadena de clústeres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    RaizFija,
    Cadena(u32),
}

/// Dónde está una entrada de 32 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pos {
    sector: u64,
    desplazamiento: usize,
}

/// Una entrada encontrada: su nombre, sus 32 bytes cortos y dónde están todas
/// sus ranuras (las largas y al final la corta).
#[derive(Clone)]
struct Hallada {
    nombre: String,
    crudo: [u8; 32],
    ranuras: Vec<Pos>,
}

impl Hallada {
    fn atributos(&self) -> u8 {
        self.crudo[11]
    }
    fn es_dir(&self) -> bool {
        self.atributos() & atributo::DIRECTORIO != 0
    }
    fn corto(&self) -> [u8; 11] {
        let mut c = [0u8; 11];
        c.copy_from_slice(&self.crudo[..11]);
        c
    }
    fn tamano(&self) -> u32 {
        leer32(&self.crudo, 28)
    }
    fn poner_tamano(&mut self, t: u32) {
        self.crudo[28..32].copy_from_slice(&t.to_le_bytes());
    }
}

fn leer16(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn leer32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Todas las ranuras de un directorio, en orden, y lo que se halló en ellas.
struct Listado {
    hallados: Vec<Hallada>,
    /// Cada ranura y si está libre.
    ranuras: Vec<(Pos, bool)>,
    etiqueta: Option<[u8; 11]>,
}

enum Objetivo {
    Raiz,
    Entrada { padre: Dir, h: Hallada },
}

/// Un volumen FAT montado sobre un aparato de bloques.
pub struct Fat<A: AparatoBloques> {
    aparato: A,
    g: Geometria,
    /// Sectores seguidos de la FAT activa: (índice del primero dentro de la
    /// FAT, bytes).
    cache_fat: Option<(u32, Vec<u8>)>,
    /// Del primero al último de esos sectores que falta escribir. Ninguna operación
    /// vuelve sin asentarlos (`asentar_fat`).
    fat_sucia: Option<(u32, u32)>,
    /// Cadenas ya recorridas, por su primer clúster. Se vacía al escribir la
    /// FAT (`fat_poner`).
    cadenas: BTreeMap<u32, Rc<Vec<u32>>>,
    /// Directorios ya interpretados, por su primer clúster (0 la raíz fija).
    /// Se vacía con cualquier escritura (`fat_poner`, `escribir_sector`).
    listados: BTreeMap<u32, Rc<Listado>>,
    /// Clústeres libres, si ya se contaron.
    libres: Option<u32>,
    /// Dónde empezar a buscar un clúster libre.
    proximo: u32,
    libres_fsinfo: Option<u32>,
    fsinfo_pendiente: bool,
    /// El bit «cerrado sin problemas» de la FAT se bajó al abrir para escribir
    /// y falta subirlo al cerrar (`abrir_escritura`, `cerrar`).
    marcado: bool,
    etiqueta: [u8; 11],
    reloj: Option<fn() -> Fecha>,
}

impl<A: AparatoBloques> Fat<A> {
    /// Lee el sector de arranque, valida la geometría y lee FSInfo y la
    /// etiqueta. No escribe nada.
    pub fn montar(mut aparato: A) -> R<Fat<A>> {
        let tamano = aparato.tamano_bloque();
        let bloques = aparato.cantidad_bloques();
        if tamano < 512 || bloques == 0 {
            return Err(ErrorFat::Formato("el aparato no tiene bloques de al menos 512 bytes"));
        }
        let mut sector = vec![0u8; tamano];
        aparato.leer(0, &mut sector)?;
        let g = Geometria::leer(&sector, tamano, bloques)?;
        let mut fat = Fat {
            aparato,
            proximo: 2,
            g,
            cache_fat: None,
            fat_sucia: None,
            cadenas: BTreeMap::new(),
            listados: BTreeMap::new(),
            libres: None,
            libres_fsinfo: None,
            fsinfo_pendiente: false,
            marcado: false,
            etiqueta: [b' '; 11],
            reloj: None,
        };
        fat.etiqueta = fat.g.etiqueta_bpb;
        if let Some(s) = fat.g.sector_fsinfo {
            fat.leer_sector(s, &mut sector)?;
            if fsinfo_valida(&sector) {
                let libres = leer32(&sector, 488);
                if libres <= fat.g.clusteres {
                    fat.libres_fsinfo = Some(libres);
                }
                let proximo = leer32(&sector, 492);
                if fat.g.es_cluster(proximo) {
                    fat.proximo = proximo;
                }
            }
        }
        let raiz = fat.raiz();
        let listado = fat.listar_dir(raiz)?;
        if let Some(e) = listado.etiqueta {
            fat.etiqueta = e;
        }
        Ok(fat)
    }

    /// Fija de dónde salen las fechas de lo que se crea o modifica. Sin reloj
    /// se pone `Fecha::ORIGEN`.
    pub fn poner_reloj(&mut self, reloj: fn() -> Fecha) {
        self.reloj = Some(reloj);
    }

    pub fn tipo(&self) -> TipoFat {
        self.g.tipo
    }

    pub fn geometria(&self) -> &Geometria {
        &self.g
    }

    /// La etiqueta del volumen (la del directorio raíz o la del sector de
    /// arranque), sin relleno.
    pub fn etiqueta(&self) -> String {
        let fin = self.etiqueta.iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
        self.etiqueta[..fin].iter().map(|&b| if b < 0x80 { b as char } else { '?' }).collect()
    }

    /// Clústeres libres según FSInfo al montar, si la había y era creíble.
    pub fn libres_segun_fsinfo(&self) -> Option<u32> {
        self.libres_fsinfo
    }

    /// Clústeres libres contados en la FAT (se cuentan una vez y luego se
    /// llevan al día).
    pub fn clusteres_libres(&mut self) -> R<u32> {
        if let Some(n) = self.libres {
            return Ok(n);
        }
        let mut n = 0;
        for c in 2..=self.g.ultimo_cluster() {
            if self.entrada_fat(c)? == 0 {
                n += 1;
            }
        }
        self.libres = Some(n);
        Ok(n)
    }

    /// Bytes libres.
    pub fn bytes_libres(&mut self) -> R<u64> {
        Ok(self.clusteres_libres()? as u64 * self.g.bytes_cluster() as u64)
    }

    /// El aparato de debajo.
    pub fn aparato(&self) -> &A {
        &self.aparato
    }

    /// Escribe FSInfo (FAT32) y vacía el aparato.
    pub fn sincronizar(&mut self) -> R<()> {
        if self.aparato.solo_lectura() {
            return Ok(());
        }
        self.asentar_fat()?;
        if self.fsinfo_pendiente {
            if let Some(s) = self.g.sector_fsinfo {
                let libres = self.clusteres_libres()?;
                let mut sector = vec![0u8; self.g.bytes_sector as usize];
                self.leer_sector(s, &mut sector)?;
                if fsinfo_valida(&sector) {
                    sector[488..492].copy_from_slice(&libres.to_le_bytes());
                    sector[492..496].copy_from_slice(&self.proximo.to_le_bytes());
                    self.escribir_sector(s, &sector)?;
                }
            }
            self.fsinfo_pendiente = false;
        }
        self.aparato.vaciar()?;
        Ok(())
    }

    /// Cierra y devuelve el aparato (`cerrar`).
    pub fn desmontar(mut self) -> R<A> {
        self.cerrar()?;
        Ok(self.aparato)
    }

    /// Lo que va antes de escribir en un volumen que se monta con escritura:
    /// termina los reemplazos por renombrado que una caída dejó a medias
    /// (`reemplazar`) y baja el bit «cerrado sin problemas» de la FAT16 y la
    /// FAT32 (bit 15 y bit 27 de la entrada 1 de la FAT), que `cerrar` vuelve a
    /// subir. Solo se busca lo que una caída dejó si el volumen no se cerró
    /// sin problemas; FAT12 no tiene ese bit y se revisa siempre (son pocos
    /// clústeres). Devuelve cuántos reemplazos terminó o deshizo.
    pub fn abrir_escritura(&mut self) -> R<u32> {
        self.modificable()?;
        let bit = self.bit_cerrado();
        let cerrado = bit != 0 && self.entrada_fat(1)? & bit != 0;
        let reparados = if cerrado { 0 } else { self.recuperar_reemplazos()? };
        if bit != 0 {
            let v = self.entrada_fat(1)?;
            if v & bit != 0 {
                self.poner_fat(1, v & !bit)?;
                self.aparato.vaciar()?;
            }
            self.marcado = true;
        }
        Ok(reparados)
    }

    /// Sube el bit «cerrado sin problemas» si `abrir_escritura` lo bajó, y
    /// sincroniza.
    pub fn cerrar(&mut self) -> R<()> {
        if self.marcado && !self.aparato.solo_lectura() {
            let bit = self.bit_cerrado();
            let v = self.entrada_fat(1)?;
            self.poner_fat(1, v | bit)?;
            self.marcado = false;
        }
        self.sincronizar()
    }

    /// El bit de la entrada 1 de la FAT que dice que el volumen se cerró sin
    /// problemas; 0 si el tipo no lo tiene.
    fn bit_cerrado(&self) -> u32 {
        match self.g.tipo {
            TipoFat::Fat12 => 0,
            TipoFat::Fat16 => 0x8000,
            TipoFat::Fat32 => 0x0800_0000,
        }
    }

    // ---- Consultas ----

    /// Las entradas de un directorio, sin `.` ni `..` ni la etiqueta.
    pub fn listar(&mut self, ruta: &str) -> R<Vec<Entrada>> {
        let d = self.dir_de_ruta(ruta)?;
        let listado = self.listar_dir(d)?;
        Ok(listado.hallados.iter().map(|h| self.entrada_de(h)).collect())
    }

    /// Lo que se sabe de una ruta. La raíz da una entrada de directorio sin
    /// nombre.
    pub fn info(&mut self, ruta: &str) -> R<Entrada> {
        match self.resolver(ruta)? {
            Objetivo::Raiz => Ok(Entrada {
                nombre: String::new(),
                nombre_corto: String::new(),
                atributos: atributo::DIRECTORIO,
                tamano: 0,
                primer_cluster: if self.g.tipo == TipoFat::Fat32 { self.g.cluster_raiz } else { 0 },
                creado: Fecha::ORIGEN,
                modificado: Fecha::ORIGEN,
            }),
            Objetivo::Entrada { h, .. } => Ok(self.entrada_de(&h)),
        }
    }

    /// Si la ruta existe.
    pub fn existe(&mut self, ruta: &str) -> R<bool> {
        match self.resolver(ruta) {
            Ok(_) => Ok(true),
            Err(ErrorFat::NoEncontrado) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Lee desde `desplazamiento`; devuelve cuántos bytes leyó (0 al final).
    pub fn leer(&mut self, ruta: &str, desplazamiento: u64, destino: &mut [u8]) -> R<usize> {
        let h = self.archivo(ruta)?;
        self.leer_datos(&h, desplazamiento, destino)
    }

    /// Lee el archivo entero.
    pub fn leer_todo(&mut self, ruta: &str) -> R<Vec<u8>> {
        let h = self.archivo(ruta)?;
        let mut datos = vec![0u8; h.tamano() as usize];
        let n = self.leer_datos(&h, 0, &mut datos)?;
        datos.truncate(n);
        Ok(datos)
    }

    // ---- Cambios ----

    /// Crea un archivo vacío. Falla si ya existe.
    pub fn crear_archivo(&mut self, ruta: &str) -> R<()> {
        self.modificable()?;
        self.crear_archivo_h(ruta).map(|_| ())
    }

    /// Crea un directorio vacío (con `.` y `..`). Falla si ya existe.
    pub fn crear_directorio(&mut self, ruta: &str) -> R<()> {
        self.modificable()?;
        let (padre, nombre) = self.resolver_padre(ruta)?;
        nombres::validar(&nombre).ok_or(ErrorFat::NombreInvalido)?;
        if self.buscar(padre, &nombre)?.is_some() {
            return Err(ErrorFat::YaExiste);
        }
        let c = self.asignar(None)?;
        let resultado = self.armar_directorio(c, padre).and_then(|_| {
            let corta = self.nueva_corta(atributo::DIRECTORIO, c);
            self.insertar(padre, &nombre, corta)
        });
        if let Err(e) = resultado {
            let _ = self.liberar(&[c]);
            return Err(e);
        }
        Ok(())
    }

    /// Escribe `datos` en `desplazamiento`, alargando el archivo si hace
    /// falta; lo que quede entre el final anterior y `desplazamiento` se
    /// llena con ceros.
    pub fn escribir(&mut self, ruta: &str, desplazamiento: u64, datos: &[u8]) -> R<()> {
        self.modificable()?;
        let mut h = self.archivo(ruta)?;
        self.escribir_datos(&mut h, desplazamiento, datos)
    }

    /// Deja el archivo con exactamente `datos`, creándolo si no existe.
    pub fn escribir_todo(&mut self, ruta: &str, datos: &[u8]) -> R<()> {
        self.modificable()?;
        let mut h = match self.archivo(ruta) {
            Ok(h) => {
                let mut h = h;
                self.truncar_h(&mut h, 0)?;
                h
            }
            Err(ErrorFat::NoEncontrado) => self.crear_archivo_h(ruta)?,
            Err(e) => return Err(e),
        };
        self.escribir_datos(&mut h, 0, datos)
    }

    /// Cambia el tamaño del archivo: corta y libera los clústeres de más, o
    /// alarga con ceros.
    pub fn truncar(&mut self, ruta: &str, largo: u64) -> R<()> {
        self.modificable()?;
        let mut h = self.archivo(ruta)?;
        self.truncar_h(&mut h, largo)
    }

    /// Renombra o mueve un archivo o directorio. El destino no debe existir,
    /// salvo que sea la misma entrada (cambio de mayúsculas). Un directorio
    /// movido apunta su `..` al padre nuevo.
    pub fn renombrar(&mut self, origen: &str, destino: &str) -> R<()> {
        self.modificable()?;
        let (padre_origen, h) = match self.resolver(origen)? {
            Objetivo::Raiz => return Err(ErrorFat::NombreInvalido),
            Objetivo::Entrada { padre, h } => (padre, h),
        };
        let (padre_destino, nombre) = self.resolver_padre(destino)?;
        nombres::validar(&nombre).ok_or(ErrorFat::NombreInvalido)?;
        let cluster = self.cluster_de(&h.crudo);
        if h.es_dir() && self.esta_dentro(padre_destino, cluster)? {
            return Err(ErrorFat::DentroDeSiMismo);
        }
        let misma = match self.buscar(padre_destino, &nombre)? {
            Some(otra) if otra.ranuras.last() == h.ranuras.last() => true,
            Some(_) => return Err(ErrorFat::YaExiste),
            None => false,
        };
        if misma {
            // Mismo nombre salvo mayúsculas: las ranuras que se liberan
            // alcanzan para el nombre nuevo, que mide lo mismo.
            self.borrar_ranuras(&h)?;
            self.insertar(padre_destino, &nombre, h.crudo)?;
        } else {
            self.insertar(padre_destino, &nombre, h.crudo)?;
            self.borrar_ranuras(&h)?;
        }
        if h.es_dir() && padre_origen != padre_destino {
            let s = self.g.sector_de(cluster);
            let mut sector = vec![0u8; self.g.bytes_sector as usize];
            self.leer_sector(s, &mut sector)?;
            if &sector[32..43] != b"..         " {
                return Err(ErrorFat::CadenaRota(cluster));
            }
            let arriba = self.cluster_de_dir(padre_destino);
            poner_cluster(&mut sector[32..64], arriba);
            self.escribir_sector(s, &sector)?;
        }
        Ok(())
    }

    /// Renombra `origen` **sobre** `destino`, que existe, de forma atómica: la
    /// entrada de `destino` pasa a ser el archivo (o directorio) de `origen` y
    /// la de `origen` desaparece, y una caída en medio no deja ni dos entradas
    /// ni ninguna de las dos. `destino` conserva sus ranuras y por tanto el
    /// nombre con que ya estaba escrito. Archivo sobre no directorio, o
    /// directorio sobre directorio vacío (`NoEsDirectorio`, `EsDirectorio`,
    /// `DirectorioNoVacio`); un directorio no puede ir dentro de sí
    /// (`DentroDeSiMismo`). Si `origen` y `destino` son la misma entrada no
    /// hace nada. Libera los clústeres que tenía `destino` y, si se movió un
    /// directorio a otro padre, corrige su `..`.
    ///
    /// Cómo se logra, porque FAT no tiene diario:
    /// - Si la entrada corta de `destino` y la de `origen` están en el mismo
    ///   sector (lo normal al renombrar dentro de un directorio), los dos
    ///   cambios se escriben en **un solo sector**: o están los dos o no
    ///   está ninguno.
    /// - Si no, se hace en pasos con una barrera (`vaciar`) entre cada uno,
    ///   dejando marcas en el byte 12 de las dos entradas (`MARCA_ORIGEN` y
    ///   `MARCA_DESTINO`) que dicen en qué paso se quedó una caída. Al montar
    ///   con escritura, `abrir_escritura` las encuentra, y termina el
    ///   reemplazo (si el destino ya tenía los datos del origen) o lo
    ///   deshace (si no), de modo que nadie ve el estado intermedio. Lo único
    ///   que una caída entre los pasos deja es el espacio del destino viejo
    ///   sin liberar (clústeres sin dueño, que `comprobar` cuenta).
    pub fn reemplazar(&mut self, origen: &str, destino: &str) -> R<()> {
        self.modificable()?;
        let (padre_o, ho) = match self.resolver(origen)? {
            Objetivo::Raiz => return Err(ErrorFat::NombreInvalido),
            Objetivo::Entrada { padre, h } => (padre, h),
        };
        let (padre_d, hd) = match self.resolver(destino)? {
            Objetivo::Raiz => return Err(ErrorFat::NombreInvalido),
            Objetivo::Entrada { padre, h } => (padre, h),
        };
        if ho.ranuras.last() == hd.ranuras.last() {
            return Ok(());
        }
        match (ho.es_dir(), hd.es_dir()) {
            (true, false) => return Err(ErrorFat::NoEsDirectorio),
            (false, true) => return Err(ErrorFat::EsDirectorio),
            (true, true) => {
                let sub = self.dir_de(&hd)?;
                if !self.listar_dir(sub)?.hallados.is_empty() {
                    return Err(ErrorFat::DirectorioNoVacio);
                }
            }
            (false, false) => {}
        }
        let cluster_o = self.cluster_de(&ho.crudo);
        if ho.es_dir() && self.esta_dentro(padre_d, cluster_o)? {
            return Err(ErrorFat::DentroDeSiMismo);
        }
        // Todo lo que puede fallar por lo que hay en el volumen, antes de escribir.
        let cluster_viejo = self.cluster_de(&hd.crudo);
        let cadena_vieja = self.cadena(cluster_viejo)?;
        let arriba = if ho.es_dir() && padre_o != padre_d {
            let s = self.g.sector_de(cluster_o);
            let mut sector = vec![0u8; self.g.bytes_sector as usize];
            self.leer_sector(s, &mut sector)?;
            if &sector[32..43] != b"..         " {
                return Err(ErrorFat::CadenaRota(cluster_o));
            }
            Some((s, sector))
        } else {
            None
        };
        // La entrada nueva del destino: su nombre y sus banderas de
        // minúsculas, con los atributos, fechas, clúster y tamaño del origen.
        let mut nueva = hd.crudo;
        nueva[11] = ho.crudo[11];
        nueva[13..32].copy_from_slice(&ho.crudo[13..32]);
        let pos_o = *ho.ranuras.last().expect("toda entrada tiene su ranura corta");
        let pos_d = *hd.ranuras.last().expect("toda entrada tiene su ranura corta");
        if pos_o.sector == pos_d.sector {
            let mut sector = vec![0u8; self.g.bytes_sector as usize];
            self.leer_sector(pos_d.sector, &mut sector)?;
            sector[pos_d.desplazamiento..pos_d.desplazamiento + 32].copy_from_slice(&nueva);
            for p in ho.ranuras.iter().filter(|p| p.sector == pos_d.sector) {
                sector[p.desplazamiento] = 0xE5;
            }
            self.escribir_sector(pos_d.sector, &sector)?;
        } else {
            let resultado = self.reemplazar_en_pasos(&ho, pos_d, nueva);
            if let Err(e) = resultado {
                // Un fallo del aparato en medio: se intenta dejar el volumen
                // como lo dejaría una caída que ya se revisó.
                let _ = self.recuperar_reemplazos();
                return Err(e);
            }
        }
        // Lo que sobra no cambia lo que se ve: las ranuras largas del origen
        // y el espacio del destino viejo.
        self.borrar_ranuras(&ho)?;
        self.liberar(&cadena_vieja)?;
        if let Some((s, mut sector)) = arriba {
            poner_cluster(&mut sector[32..64], self.cluster_de_dir(padre_d));
            self.escribir_sector(s, &sector)?;
        }
        Ok(())
    }

    /// Los pasos de `reemplazar` cuando las entradas no comparten sector.
    fn reemplazar_en_pasos(&mut self, ho: &Hallada, pos_d: Pos, nueva: [u8; 32]) -> R<()> {
        let pos_o = *ho.ranuras.last().expect("toda entrada tiene su ranura corta");
        let mut origen_marcado = ho.crudo;
        origen_marcado[12] |= MARCA_ORIGEN;
        let mut destino_marcado = nueva;
        destino_marcado[12] |= MARCA_DESTINO;
        // 1. El origen dice que va a ser reemplazado sobre otro.
        self.escribir_ranura(pos_o, &origen_marcado)?;
        self.aparato.vaciar()?;
        // 2. El destino pasa a tener los datos del origen (aquí hay dos
        //    entradas para lo mismo, y las marcas dicen cuál es cuál).
        self.escribir_ranura(pos_d, &destino_marcado)?;
        self.aparato.vaciar()?;
        // 3. El origen deja de existir (su entrada corta; las largas sueltas
        //    no se leen como nada y se borran después).
        let mut sector = vec![0u8; self.g.bytes_sector as usize];
        self.leer_sector(pos_o.sector, &mut sector)?;
        sector[pos_o.desplazamiento] = 0xE5;
        self.escribir_sector(pos_o.sector, &sector)?;
        self.aparato.vaciar()?;
        // 4. El destino sin marca.
        self.escribir_ranura(pos_d, &nueva)?;
        Ok(())
    }

    /// Busca las entradas con marca de un reemplazo a medias en todo el
    /// volumen y lo termina o lo deshace. Devuelve cuántos arregló.
    fn recuperar_reemplazos(&mut self) -> R<u32> {
        let mut vistos: BTreeSet<u32> = BTreeSet::new();
        let mut pendientes = vec![self.raiz()];
        let mut origenes: Vec<Hallada> = Vec::new();
        let mut destinos: Vec<Hallada> = Vec::new();
        while let Some(d) = pendientes.pop() {
            let listado = match self.listar_dir(d) {
                Ok(l) => l,
                Err(ErrorFat::CadenaRota(_)) => continue,
                Err(e) => return Err(e),
            };
            for h in &listado.hallados {
                if h.crudo[12] & MARCA_ORIGEN != 0 {
                    origenes.push(h.clone());
                } else if h.crudo[12] & MARCA_DESTINO != 0 {
                    destinos.push(h.clone());
                }
                if h.es_dir() {
                    let c = self.cluster_de(&h.crudo);
                    if self.g.es_cluster(c) && vistos.insert(c) {
                        pendientes.push(Dir::Cadena(c));
                    }
                }
            }
        }
        let mut arregladas = 0;
        for o in &origenes {
            let pareja = destinos.iter().position(|d| d.crudo[11] == o.crudo[11] && d.crudo[13..32] == o.crudo[13..32]);
            match pareja {
                Some(i) => {
                    // El destino ya tenía los datos: se termina.
                    let mut d = destinos.remove(i);
                    self.borrar_ranuras(o)?;
                    d.crudo[12] &= !MARCA_DESTINO;
                    self.escribir_corta(&d)?;
                }
                None => {
                    // El destino no llegó a cambiar: se deshace.
                    let mut o = o.clone();
                    o.crudo[12] &= !MARCA_ORIGEN;
                    self.escribir_corta(&o)?;
                }
            }
            arregladas += 1;
        }
        // Un destino sin origen: el origen ya se había borrado.
        for mut d in destinos {
            d.crudo[12] &= !MARCA_DESTINO;
            self.escribir_corta(&d)?;
            arregladas += 1;
        }
        if arregladas > 0 {
            self.aparato.vaciar()?;
        }
        Ok(arregladas)
    }

    /// Borra un archivo o un directorio vacío y libera sus clústeres.
    pub fn borrar(&mut self, ruta: &str) -> R<()> {
        self.modificable()?;
        let h = match self.resolver(ruta)? {
            Objetivo::Raiz => return Err(ErrorFat::NombreInvalido),
            Objetivo::Entrada { h, .. } => h,
        };
        let cluster = self.cluster_de(&h.crudo);
        if h.es_dir() {
            let d = self.dir_de(&h)?;
            if !self.listar_dir(d)?.hallados.is_empty() {
                return Err(ErrorFat::DirectorioNoVacio);
            }
        }
        let cadena = self.cadena(cluster)?;
        // Primero la entrada: si algo se corta en medio, quedan clústeres
        // perdidos y no una entrada que apunta a clústeres libres.
        self.borrar_ranuras(&h)?;
        self.liberar(&cadena)
    }

    /// Recorre todos los directorios y la FAT y dice si coinciden.
    pub fn comprobar(&mut self) -> R<Revision> {
        let mut r = Revision::default();
        let n = self.g.ultimo_cluster() as usize + 1;
        let mut alcanzado = vec![false; n];
        let mut pendientes: Vec<Dir> = Vec::new();
        let raiz = self.raiz();
        if let Dir::Cadena(c) = raiz {
            match self.cadena(c) {
                Ok(cadena) => {
                    for &x in cadena.iter() {
                        alcanzado[x as usize] = true;
                    }
                }
                Err(ErrorFat::CadenaRota(_)) => r.cadenas_rotas += 1,
                Err(e) => return Err(e),
            }
        }
        pendientes.push(raiz);
        while let Some(d) = pendientes.pop() {
            let listado = match self.listar_dir(d) {
                Ok(l) => l,
                Err(ErrorFat::CadenaRota(_)) => {
                    r.cadenas_rotas += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            for h in &listado.hallados {
                let c = self.cluster_de(&h.crudo);
                let cadena = match self.cadena(c) {
                    Ok(v) => v,
                    Err(ErrorFat::CadenaRota(_)) => {
                        r.cadenas_rotas += 1;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let ya_visto = cadena.first().is_some_and(|&x| alcanzado[x as usize]);
                for &x in cadena.iter() {
                    if alcanzado[x as usize] {
                        r.cruzados += 1;
                    } else {
                        alcanzado[x as usize] = true;
                    }
                }
                if h.es_dir() {
                    r.directorios += 1;
                    if c == 0 {
                        r.cadenas_rotas += 1;
                    } else if !ya_visto {
                        pendientes.push(Dir::Cadena(c));
                    }
                } else {
                    r.archivos += 1;
                    let esperados = (h.tamano() as u64).div_ceil(self.g.bytes_cluster() as u64);
                    if cadena.len() as u64 != esperados {
                        r.largos_incoherentes += 1;
                    }
                }
            }
        }
        let malo = self.g.fin_de_cadena() - 8;
        for c in 2..=self.g.ultimo_cluster() {
            let v = self.entrada_fat(c)?;
            if v == 0 {
                r.clusteres_libres += 1;
            } else if v == malo {
                r.clusteres_malos += 1;
            } else {
                r.clusteres_ocupados += 1;
                if !alcanzado[c as usize] {
                    r.perdidos += 1;
                }
            }
        }
        r.clusteres_en_uso = alcanzado.iter().filter(|&&x| x).count() as u32;
        Ok(r)
    }

    // ---- Sectores ----

    /// Lee los sectores seguidos que caben en `destino`, desde `s`.
    fn leer_sector(&mut self, s: u64, destino: &mut [u8]) -> R<()> {
        self.aparato.leer(s, destino)?;
        Ok(())
    }

    /// Escribe sectores seguidos desde `s`. Todo lo que no es la FAT pasa por
    /// aquí, así que aquí se olvidan los directorios interpretados.
    fn escribir_sector(&mut self, s: u64, origen: &[u8]) -> R<()> {
        self.listados.clear();
        self.aparato.escribir(s, origen)?;
        Ok(())
    }

    fn modificable(&self) -> R<()> {
        if self.aparato.solo_lectura() { Err(ErrorFat::SoloLectura) } else { Ok(()) }
    }

    // ---- FAT ----

    fn fat_inicio(&self, copia: u32) -> u64 {
        self.g.sectores_reservados as u64 + copia as u64 * self.g.sectores_fat as u64
    }

    /// Deja en la caché el sector `indice` de la FAT activa, junto con los que
    /// lo rodean, y devuelve dónde empieza dentro de ella.
    fn cargar_fat(&mut self, indice: u32) -> R<usize> {
        let bps = self.g.bytes_sector as usize;
        if let Some((primero, datos)) = &self.cache_fat
            && indice >= *primero
            && ((indice - primero) as usize) < datos.len() / bps
        {
            return Ok((indice - primero) as usize * bps);
        }
        self.asentar_fat()?;
        let por_ventana = (BYTES_VENTANA_FAT / self.g.bytes_sector).max(1);
        let mut primero = indice - indice % por_ventana;
        let cuantos = por_ventana.min(self.g.sectores_fat - primero);
        let mut datos = self.cache_fat.take().map(|(_, d)| d).unwrap_or_default();
        datos.resize(cuantos as usize * bps, 0);
        let base = self.fat_inicio(self.g.fat_activa.unwrap_or(0));
        let ventana = self.leer_sector(base + primero as u64, &mut datos);
        // Lo que todavía no llega no es un sector malo.
        if matches!(ventana, Err(ErrorFat::Aparato(ErrorBloques::Pendiente))) {
            return Err(ErrorBloques::Pendiente.into());
        }
        if ventana.is_err() {
            // Un sector malo del resto de la ventana no debe hacer fallar a
            // quien pidió otro: se lee solo el pedido.
            primero = indice;
            datos.truncate(bps);
            self.leer_sector(base + indice as u64, &mut datos)?;
        }
        self.cache_fat = Some((primero, datos));
        Ok((indice - primero) as usize * bps)
    }

    fn fat_byte(&mut self, desplazamiento: u64) -> R<u8> {
        let bps = self.g.bytes_sector as u64;
        let base = self.cargar_fat((desplazamiento / bps) as u32)?;
        let (_, datos) = self.cache_fat.as_ref().expect("caché de la FAT cargada");
        Ok(datos[base + (desplazamiento % bps) as usize])
    }

    /// Cambia bytes de la FAT en la caché; `asentar_fat` los lleva al aparato.
    fn fat_poner(&mut self, desplazamiento: u64, bytes: &[u8]) -> R<()> {
        self.cadenas.clear();
        self.listados.clear();
        let bps = self.g.bytes_sector as u64;
        let mut i = 0;
        while i < bytes.len() {
            let pos = desplazamiento + i as u64;
            let indice = (pos / bps) as u32;
            let base = self.cargar_fat(indice)?;
            let (_, datos) = self.cache_fat.as_mut().expect("caché de la FAT cargada");
            let mut p = (pos % bps) as usize;
            while i < bytes.len() && p < bps as usize {
                datos[base + p] = bytes[i];
                p += 1;
                i += 1;
            }
            let (a, b) = self.fat_sucia.unwrap_or((indice, indice));
            self.fat_sucia = Some((a.min(indice), b.max(indice)));
        }
        Ok(())
    }

    /// Escribe de una vez, en cada copia que se usa, lo que cambió de la FAT.
    fn asentar_fat(&mut self) -> R<()> {
        let (Some((a, b)), Some((primero, _))) = (self.fat_sucia, &self.cache_fat) else { return Ok(()) };
        let bps = self.g.bytes_sector as usize;
        let tramo = (a - primero) as usize * bps..(b + 1 - primero) as usize * bps;
        let (primera, fin) = match self.g.fat_activa {
            Some(n) => (n, n + 1),
            None => (0, self.g.cantidad_fats),
        };
        for copia in primera..fin {
            let s = self.fat_inicio(copia) + a as u64;
            let (_, datos) = self.cache_fat.as_ref().expect("caché de la FAT cargada");
            self.aparato.escribir(s, &datos[tramo.clone()])?;
        }
        self.fat_sucia = None;
        Ok(())
    }

    fn entrada_fat(&mut self, c: u32) -> R<u32> {
        match self.g.tipo {
            TipoFat::Fat12 => {
                let d = c as u64 + c as u64 / 2;
                let v = u16::from_le_bytes([self.fat_byte(d)?, self.fat_byte(d + 1)?]) as u32;
                Ok(if c & 1 == 1 { v >> 4 } else { v & 0xFFF })
            }
            TipoFat::Fat16 => {
                let d = c as u64 * 2;
                Ok(u16::from_le_bytes([self.fat_byte(d)?, self.fat_byte(d + 1)?]) as u32)
            }
            TipoFat::Fat32 => {
                let d = c as u64 * 4;
                let b = [self.fat_byte(d)?, self.fat_byte(d + 1)?, self.fat_byte(d + 2)?, self.fat_byte(d + 3)?];
                Ok(u32::from_le_bytes(b) & 0x0FFF_FFFF)
            }
        }
    }

    /// Cambia una entrada de la FAT y la deja escrita.
    fn poner_fat(&mut self, c: u32, v: u32) -> R<()> {
        self.apuntar_fat(c, v)?;
        self.asentar_fat()
    }

    /// Cambia una entrada de la FAT. Quien cambia muchas llama después a
    /// `asentar_fat`: una por una son dos escrituras cada una.
    fn apuntar_fat(&mut self, c: u32, v: u32) -> R<()> {
        match self.g.tipo {
            TipoFat::Fat12 => {
                let d = c as u64 + c as u64 / 2;
                let viejo = u16::from_le_bytes([self.fat_byte(d)?, self.fat_byte(d + 1)?]);
                let v = v as u16 & 0xFFF;
                let nuevo = if c & 1 == 1 { (viejo & 0x000F) | v << 4 } else { (viejo & 0xF000) | v };
                self.fat_poner(d, &nuevo.to_le_bytes())
            }
            TipoFat::Fat16 => self.fat_poner(c as u64 * 2, &(v as u16).to_le_bytes()),
            TipoFat::Fat32 => {
                let d = c as u64 * 4;
                // Los 4 bits altos de cada entrada de FAT32 se conservan.
                let alto = self.fat_byte(d + 3)? as u32 & 0xF0;
                let nuevo = (v & 0x0FFF_FFFF) | alto << 24;
                self.fat_poner(d, &nuevo.to_le_bytes())
            }
        }
    }

    /// La cadena que empieza en `primero` (vacía si es 0).
    fn cadena(&mut self, primero: u32) -> R<Rc<Vec<u32>>> {
        if let Some(cadena) = self.cadenas.get(&primero) {
            return Ok(cadena.clone());
        }
        let mut cadena = Vec::new();
        if primero == 0 {
            return Ok(Rc::new(cadena));
        }
        let mut c = primero;
        loop {
            if !self.g.es_cluster(c) || cadena.len() > self.g.clusteres as usize {
                return Err(ErrorFat::CadenaRota(c));
            }
            cadena.push(c);
            let v = self.entrada_fat(c)?;
            if self.g.es_fin(v) {
                let cadena = Rc::new(cadena);
                self.recordar_cadena(primero, cadena.clone());
                return Ok(cadena);
            }
            if !self.g.es_cluster(v) {
                return Err(ErrorFat::CadenaRota(c));
            }
            c = v;
        }
    }

    fn recordar_cadena(&mut self, primero: u32, cadena: Rc<Vec<u32>>) {
        if self.cadenas.len() >= RECORDADOS {
            self.cadenas.clear();
        }
        self.cadenas.insert(primero, cadena);
    }

    /// Toma un clúster libre, lo marca fin de cadena y lo engancha a `previo`.
    fn asignar(&mut self, previo: Option<u32>) -> R<u32> {
        let c = self.asignar_cadena(1)?[0];
        if let Some(p) = previo {
            self.poner_fat(p, c)?;
        }
        Ok(c)
    }

    /// Toma `cuantos` clústeres libres y los deja encadenados y escritos. Nada llega a
    /// ellos hasta que el llamador los engancha: un corte en medio solo los pierde.
    fn asignar_cadena(&mut self, cuantos: usize) -> R<Vec<u32>> {
        let mut nuevos: Vec<u32> = Vec::with_capacity(cuantos);
        let mut tomar = |yo: &mut Self| -> R<()> {
            while nuevos.len() < cuantos {
                let c = yo.tomar_cluster()?;
                let previo = nuevos.last().copied();
                nuevos.push(c);
                if let Some(p) = previo {
                    yo.apuntar_fat(p, c)?;
                }
            }
            yo.asentar_fat()
        };
        match tomar(self) {
            Ok(()) => Ok(nuevos),
            Err(e) => {
                // Lo recién tomado se devuelve.
                self.liberar(&nuevos)?;
                Err(e)
            }
        }
    }

    /// Un clúster libre, ya marcado fin de cadena; falta `asentar_fat`.
    fn tomar_cluster(&mut self) -> R<u32> {
        if self.libres == Some(0) {
            return Err(ErrorFat::SinEspacio);
        }
        let ultimo = self.g.ultimo_cluster();
        let mut c = if self.g.es_cluster(self.proximo) { self.proximo } else { 2 };
        for _ in 0..self.g.clusteres {
            if self.entrada_fat(c)? == 0 {
                let fin = self.g.fin_de_cadena();
                self.apuntar_fat(c, fin)?;
                if let Some(n) = self.libres.as_mut() {
                    *n -= 1;
                }
                self.proximo = if c == ultimo { 2 } else { c + 1 };
                self.fsinfo_pendiente = true;
                return Ok(c);
            }
            c = if c == ultimo { 2 } else { c + 1 };
        }
        self.libres = Some(0);
        Err(ErrorFat::SinEspacio)
    }

    /// Suelta esos clústeres. Si algo falla, los que ya se soltaron quedan escritos.
    fn liberar(&mut self, cuales: &[u32]) -> R<()> {
        let mut hecho = Ok(());
        for &c in cuales {
            hecho = self.apuntar_fat(c, 0);
            if hecho.is_err() {
                break;
            }
            if let Some(n) = self.libres.as_mut() {
                *n += 1;
            }
            self.fsinfo_pendiente = true;
        }
        let escrito = self.asentar_fat();
        hecho.and(escrito)
    }

    /// Deja la cadena con `quedan` clústeres y libera el resto. Si no queda
    /// ninguno, la entrada se queda sin primer clúster.
    fn recortar(&mut self, h: &mut Hallada, cadena: &[u32], quedan: usize) -> R<()> {
        if quedan >= cadena.len() {
            return Ok(());
        }
        if quedan == 0 {
            poner_cluster(&mut h.crudo, 0);
            self.escribir_corta(h)?;
        } else {
            let fin = self.g.fin_de_cadena();
            self.poner_fat(cadena[quedan - 1], fin)?;
        }
        self.liberar(&cadena[quedan..])
    }

    fn poner_en_cero(&mut self, c: u32) -> R<()> {
        let cero = vec![0u8; self.g.bytes_cluster() as usize];
        self.escribir_sector(self.g.sector_de(c), &cero)
    }

    // ---- Directorios ----

    fn raiz(&self) -> Dir {
        if self.g.tipo == TipoFat::Fat32 { Dir::Cadena(self.g.cluster_raiz) } else { Dir::RaizFija }
    }

    /// El directorio al que apunta un número de clúster de `..` (0 es la raíz).
    fn dir_de_cluster(&self, c: u32) -> Dir {
        if c == 0 { self.raiz() } else { Dir::Cadena(c) }
    }

    /// El número de clúster que se guarda para referirse a `d` (0 la raíz).
    fn cluster_de_dir(&self, d: Dir) -> u32 {
        match d {
            Dir::RaizFija => 0,
            Dir::Cadena(c) if self.g.tipo == TipoFat::Fat32 && c == self.g.cluster_raiz => 0,
            Dir::Cadena(c) => c,
        }
    }

    fn cluster_de(&self, e: &[u8]) -> u32 {
        let bajo = leer16(e, 26) as u32;
        let alto = if self.g.tipo == TipoFat::Fat32 { leer16(e, 20) as u32 } else { 0 };
        alto << 16 | bajo
    }

    fn dir_de(&self, h: &Hallada) -> R<Dir> {
        if !h.es_dir() {
            return Err(ErrorFat::NoEsDirectorio);
        }
        let c = self.cluster_de(&h.crudo);
        if !self.g.es_cluster(c) {
            return Err(ErrorFat::CadenaRota(c));
        }
        Ok(Dir::Cadena(c))
    }

    fn sectores_dir(&mut self, d: Dir) -> R<Vec<u64>> {
        match d {
            Dir::RaizFija => Ok((self.g.inicio_raiz..self.g.inicio_raiz + self.g.sectores_raiz as u64).collect()),
            Dir::Cadena(c) => {
                let mut sectores = Vec::new();
                for &x in self.cadena(c)?.iter() {
                    let s = self.g.sector_de(x);
                    sectores.extend(s..s + self.g.sectores_cluster as u64);
                }
                Ok(sectores)
            }
        }
    }

    fn listar_dir(&mut self, d: Dir) -> R<Rc<Listado>> {
        let clave = match d {
            Dir::RaizFija => 0,
            Dir::Cadena(c) => c,
        };
        if let Some(l) = self.listados.get(&clave) {
            return Ok(l.clone());
        }
        let l = Rc::new(self.leer_listado(d)?);
        if self.listados.len() >= RECORDADOS {
            self.listados.clear();
        }
        self.listados.insert(clave, l.clone());
        Ok(l)
    }

    fn leer_listado(&mut self, d: Dir) -> R<Listado> {
        let sectores = self.sectores_dir(d)?;
        let bps = self.g.bytes_sector as usize;
        let mut tramo = Vec::new();
        let mut l = Listado { hallados: Vec::new(), ranuras: Vec::new(), etiqueta: None };
        let mut fin = false;
        // Nombre largo en curso: partes por orden, suma, próximo orden esperado.
        let mut partes: Vec<[u16; 13]> = Vec::new();
        let mut pos_largas: Vec<Pos> = Vec::new();
        let mut suma_larga = 0u8;
        let mut esperado = 0u8;
        let por_pedido = (BYTES_PEDIDO as usize / bps).max(1);
        let mut i = 0;
        while i < sectores.len() {
            let mut j = i + 1;
            while j < sectores.len() && j - i < por_pedido && sectores[j] == sectores[j - 1] + 1 {
                j += 1;
            }
            tramo.resize((j - i) * bps, 0);
            self.leer_sector(sectores[i], &mut tramo)?;
            for (&s, sector) in sectores[i..j].iter().zip(tramo.chunks_exact(bps)) {
                for desplazamiento in (0..bps).step_by(32) {
                    let pos = Pos { sector: s, desplazamiento };
                    let mut e = [0u8; 32];
                    e.copy_from_slice(&sector[desplazamiento..desplazamiento + 32]);
                    if fin || e[0] == 0x00 {
                        fin = true;
                        l.ranuras.push((pos, true));
                        continue;
                    }
                    if e[0] == 0xE5 {
                        l.ranuras.push((pos, true));
                        partes.clear();
                        continue;
                    }
                    l.ranuras.push((pos, false));
                    if e[11] & 0x3F == atributo::NOMBRE_LARGO {
                        let orden = e[0] & 0x1F;
                        if e[0] & 0x40 != 0 && (1..=20).contains(&orden) {
                            partes = vec![[0u16; 13]; orden as usize];
                            partes[orden as usize - 1] = nombres::unidades_de(&e);
                            pos_largas = vec![pos];
                            suma_larga = e[13];
                            esperado = orden - 1;
                        } else if !partes.is_empty() && orden >= 1 && orden == esperado && e[13] == suma_larga {
                            partes[orden as usize - 1] = nombres::unidades_de(&e);
                            pos_largas.push(pos);
                            esperado -= 1;
                        } else {
                            partes.clear();
                        }
                        continue;
                    }
                    if e[11] & atributo::ETIQUETA != 0 {
                        let mut etiqueta = [0u8; 11];
                        etiqueta.copy_from_slice(&e[..11]);
                        l.etiqueta = Some(etiqueta);
                        partes.clear();
                        continue;
                    }
                    let mut corto = [0u8; 11];
                    corto.copy_from_slice(&e[..11]);
                    if corto[0] == b'.' {
                        partes.clear();
                        continue;
                    }
                    let mut ranuras = Vec::new();
                    let mut nombre = String::new();
                    if !partes.is_empty() && esperado == 0 && nombres::suma(&corto) == suma_larga {
                        let unidades = partes.iter().flatten().copied().take_while(|&u| u != 0);
                        nombre = char::decode_utf16(unidades).map(|r| r.unwrap_or('\u{FFFD}')).collect();
                        ranuras.extend_from_slice(&pos_largas);
                    }
                    if nombre.is_empty() {
                        nombre = nombres::corto_a_texto(&corto, e[12]);
                        ranuras.clear();
                    }
                    ranuras.push(pos);
                    partes.clear();
                    l.hallados.push(Hallada { nombre, crudo: e, ranuras });
                }
            }
            i = j;
        }
        Ok(l)
    }

    fn buscar(&mut self, d: Dir, nombre: &str) -> R<Option<Hallada>> {
        let l = self.listar_dir(d)?;
        Ok(l.hallados.iter().find(|h| coincide(h, nombre)).cloned())
    }

    fn componentes(ruta: &str) -> R<Vec<&str>> {
        let partes: Vec<&str> = ruta.split('/').filter(|p| !p.is_empty()).collect();
        if partes.iter().any(|&p| p == "." || p == "..") {
            return Err(ErrorFat::NombreInvalido);
        }
        Ok(partes)
    }

    fn recorrer(&mut self, componentes: &[&str]) -> R<Dir> {
        let mut d = self.raiz();
        for c in componentes {
            let h = self.buscar(d, c)?.ok_or(ErrorFat::NoEncontrado)?;
            d = self.dir_de(&h)?;
        }
        Ok(d)
    }

    fn resolver(&mut self, ruta: &str) -> R<Objetivo> {
        let partes = Self::componentes(ruta)?;
        let Some((ultimo, antes)) = partes.split_last() else {
            return Ok(Objetivo::Raiz);
        };
        let padre = self.recorrer(antes)?;
        let h = self.buscar(padre, ultimo)?.ok_or(ErrorFat::NoEncontrado)?;
        Ok(Objetivo::Entrada { padre, h })
    }

    fn resolver_padre(&mut self, ruta: &str) -> R<(Dir, String)> {
        let partes = Self::componentes(ruta)?;
        let (ultimo, antes) = partes.split_last().ok_or(ErrorFat::NombreInvalido)?;
        let padre = self.recorrer(antes)?;
        Ok((padre, String::from(*ultimo)))
    }

    fn dir_de_ruta(&mut self, ruta: &str) -> R<Dir> {
        match self.resolver(ruta)? {
            Objetivo::Raiz => Ok(self.raiz()),
            Objetivo::Entrada { h, .. } => self.dir_de(&h),
        }
    }

    fn archivo(&mut self, ruta: &str) -> R<Hallada> {
        match self.resolver(ruta)? {
            Objetivo::Raiz => Err(ErrorFat::EsDirectorio),
            Objetivo::Entrada { h, .. } if h.es_dir() => Err(ErrorFat::EsDirectorio),
            Objetivo::Entrada { h, .. } => Ok(h),
        }
    }

    /// Si `d` es el directorio de clúster `c` o está debajo de él.
    fn esta_dentro(&mut self, d: Dir, c: u32) -> R<bool> {
        let mut actual = d;
        let mut sector = vec![0u8; self.g.bytes_sector as usize];
        for _ in 0..=self.g.clusteres {
            let x = match actual {
                Dir::RaizFija => return Ok(false),
                Dir::Cadena(x) if x == c => return Ok(true),
                Dir::Cadena(_) if self.cluster_de_dir(actual) == 0 => return Ok(false),
                Dir::Cadena(x) => x,
            };
            self.leer_sector(self.g.sector_de(x), &mut sector)?;
            if &sector[32..43] != b"..         " {
                return Err(ErrorFat::CadenaRota(x));
            }
            actual = self.dir_de_cluster(self.cluster_de(&sector[32..64]));
        }
        Err(ErrorFat::CadenaRota(c))
    }

    fn ahora(&self) -> Fecha {
        self.reloj.map_or(Fecha::ORIGEN, |r| r())
    }

    /// Una entrada corta nueva con las fechas de ahora (el nombre lo pone
    /// `insertar`).
    fn nueva_corta(&self, atributos: u8, cluster: u32) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[11] = atributos;
        let (fecha, hora, centesimas) = self.ahora().a_fat();
        e[13] = centesimas;
        e[14..16].copy_from_slice(&hora.to_le_bytes());
        e[16..18].copy_from_slice(&fecha.to_le_bytes());
        e[18..20].copy_from_slice(&fecha.to_le_bytes());
        e[22..24].copy_from_slice(&hora.to_le_bytes());
        e[24..26].copy_from_slice(&fecha.to_le_bytes());
        poner_cluster(&mut e, cluster);
        e
    }

    /// Marca la entrada como modificada ahora.
    fn tocar(&self, e: &mut [u8; 32]) {
        let (fecha, hora, _) = self.ahora().a_fat();
        e[18..20].copy_from_slice(&fecha.to_le_bytes());
        e[22..24].copy_from_slice(&hora.to_le_bytes());
        e[24..26].copy_from_slice(&fecha.to_le_bytes());
        e[11] |= atributo::ARCHIVO;
    }

    /// Escribe `.` y `..` en el clúster nuevo de un directorio.
    fn armar_directorio(&mut self, c: u32, padre: Dir) -> R<()> {
        self.poner_en_cero(c)?;
        let mut sector = vec![0u8; self.g.bytes_sector as usize];
        let mut punto = self.nueva_corta(atributo::DIRECTORIO, c);
        punto[..11].copy_from_slice(b".          ");
        let arriba = self.cluster_de_dir(padre);
        let mut dos = self.nueva_corta(atributo::DIRECTORIO, arriba);
        dos[..11].copy_from_slice(b"..         ");
        sector[..32].copy_from_slice(&punto);
        sector[32..64].copy_from_slice(&dos);
        self.escribir_sector(self.g.sector_de(c), &sector)
    }

    fn escribir_ranura(&mut self, pos: Pos, e: &[u8; 32]) -> R<()> {
        let mut sector = vec![0u8; self.g.bytes_sector as usize];
        self.leer_sector(pos.sector, &mut sector)?;
        sector[pos.desplazamiento..pos.desplazamiento + 32].copy_from_slice(e);
        self.escribir_sector(pos.sector, &sector)
    }

    fn escribir_corta(&mut self, h: &Hallada) -> R<()> {
        let pos = *h.ranuras.last().expect("toda entrada tiene su ranura corta");
        self.escribir_ranura(pos, &h.crudo)
    }

    fn borrar_ranuras(&mut self, h: &Hallada) -> R<()> {
        let mut sector = vec![0u8; self.g.bytes_sector as usize];
        let mut cargado: Option<u64> = None;
        for &pos in &h.ranuras {
            if cargado != Some(pos.sector) {
                if let Some(s) = cargado {
                    self.escribir_sector(s, &sector)?;
                }
                self.leer_sector(pos.sector, &mut sector)?;
                cargado = Some(pos.sector);
            }
            sector[pos.desplazamiento] = 0xE5;
        }
        if let Some(s) = cargado {
            self.escribir_sector(s, &sector)?;
        }
        Ok(())
    }

    /// Pone una entrada nueva llamada `nombre` en `d`, con nombre corto
    /// propio y entradas largas si hace falta, y agranda el directorio si no
    /// hay ranuras libres seguidas.
    fn insertar(&mut self, d: Dir, nombre: &str, mut corta: [u8; 32]) -> R<Hallada> {
        let utf16 = nombres::validar(nombre).ok_or(ErrorFat::NombreInvalido)?;
        let mut l = self.listar_dir(d)?;
        if l.hallados.iter().any(|h| coincide(h, nombre)) {
            return Err(ErrorFat::YaExiste);
        }
        let corto_usado = |l: &Listado, c: &[u8; 11]| l.hallados.iter().any(|h| &h.corto() == c);
        let (corto, nt, largas) = match nombres::como_corto(nombre) {
            Some((c, nt)) if !corto_usado(&l, &c) => (c, nt, Vec::new()),
            _ => {
                let (base, nb, ext, _) = nombres::base_corta(nombre);
                let mut elegido = None;
                for n in 1..=999_999u32 {
                    let c = nombres::con_cola(&base, nb, &ext, n);
                    if !corto_usado(&l, &c) {
                        elegido = Some(c);
                        break;
                    }
                }
                let c = elegido.ok_or(ErrorFat::DirectorioLleno)?;
                (c, 0, nombres::armar_largas(&utf16, nombres::suma(&c)))
            }
        };
        corta[..11].copy_from_slice(&corto);
        corta[12] = nt;
        let necesarias = largas.len() + 1;
        let inicio = loop {
            if let Some(i) = ranuras_libres(&l.ranuras, necesarias) {
                break i;
            }
            let Dir::Cadena(primero) = d else {
                return Err(ErrorFat::DirectorioLleno);
            };
            let por_cluster = self.g.bytes_cluster() as usize / 32;
            if l.ranuras.len() + por_cluster > RANURAS_MAXIMAS {
                return Err(ErrorFat::DirectorioLleno);
            }
            let ultimo = *self.cadena(primero)?.last().expect("un directorio tiene al menos un clúster");
            let nuevo = self.asignar(Some(ultimo))?;
            self.poner_en_cero(nuevo)?;
            l = self.listar_dir(d)?;
        };
        let posiciones: Vec<Pos> = l.ranuras[inicio..inicio + necesarias].iter().map(|&(p, _)| p).collect();
        for (i, e) in largas.iter().enumerate() {
            self.escribir_ranura(posiciones[i], e)?;
        }
        self.escribir_ranura(posiciones[necesarias - 1], &corta)?;
        let nombre_final = if largas.is_empty() { nombres::corto_a_texto(&corto, nt) } else { String::from(nombre) };
        Ok(Hallada { nombre: nombre_final, crudo: corta, ranuras: posiciones })
    }

    fn crear_archivo_h(&mut self, ruta: &str) -> R<Hallada> {
        let (padre, nombre) = self.resolver_padre(ruta)?;
        let corta = self.nueva_corta(atributo::ARCHIVO, 0);
        self.insertar(padre, &nombre, corta)
    }

    fn entrada_de(&self, h: &Hallada) -> Entrada {
        let e = &h.crudo;
        Entrada {
            nombre: h.nombre.clone(),
            nombre_corto: nombres::corto_a_texto(&h.corto(), e[12]),
            atributos: e[11],
            tamano: h.tamano(),
            primer_cluster: self.cluster_de(e),
            creado: Fecha::de_fat(leer16(e, 16), leer16(e, 14)),
            modificado: Fecha::de_fat(leer16(e, 24), leer16(e, 22)),
        }
    }

    // ---- Datos de archivos ----

    fn leer_datos(&mut self, h: &Hallada, desplazamiento: u64, destino: &mut [u8]) -> R<usize> {
        let tamano = h.tamano() as u64;
        if desplazamiento >= tamano || destino.is_empty() {
            return Ok(0);
        }
        let n = (tamano - desplazamiento).min(destino.len() as u64) as usize;
        let primero = self.cluster_de(&h.crudo);
        let cadena = self.cadena(primero)?;
        let bc = self.g.bytes_cluster() as u64;
        if (cadena.len() as u64) < tamano.div_ceil(bc) {
            return Err(ErrorFat::CadenaRota(cadena.last().copied().unwrap_or(primero)));
        }
        let bps = self.g.bytes_sector as u64;
        let mut sector = vec![0u8; bps as usize];
        let mut hecho = 0usize;
        while hecho < n {
            let pos = desplazamiento + hecho as u64;
            let i = (pos / bc) as usize;
            let dentro = pos % bc;
            let s = self.g.sector_de(cadena[i]) + dentro / bps;
            let off = (dentro % bps) as usize;
            let cuanto = if off == 0 && n - hecho >= bps as usize {
                let cuanto = self.tramo_seguido(&cadena, pos, n - hecho);
                self.leer_sector(s, &mut destino[hecho..hecho + cuanto])?;
                cuanto
            } else {
                let cuanto = (bps as usize - off).min(n - hecho);
                self.leer_sector(s, &mut sector)?;
                destino[hecho..hecho + cuanto].copy_from_slice(&sector[off..off + cuanto]);
                cuanto
            };
            hecho += cuanto;
        }
        Ok(n)
    }

    fn escribir_datos(&mut self, h: &mut Hallada, desplazamiento: u64, datos: &[u8]) -> R<()> {
        if h.es_dir() {
            return Err(ErrorFat::EsDirectorio);
        }
        if datos.is_empty() {
            return Ok(());
        }
        let fin = desplazamiento.checked_add(datos.len() as u64).ok_or(ErrorFat::ArchivoDemasiadoGrande)?;
        if fin > TAMANO_MAXIMO {
            return Err(ErrorFat::ArchivoDemasiadoGrande);
        }
        let tamano = h.tamano() as u64;
        if desplazamiento > tamano {
            self.llenar_ceros(h, desplazamiento)?;
        }
        let bc = self.g.bytes_cluster() as u64;
        let primero = self.cluster_de(&h.crudo);
        let mut recorrida = self.cadena(primero)?;
        // Sin la copia recordada, alargarla no la duplica.
        self.cadenas.remove(&primero);
        let cadena = Rc::make_mut(&mut recorrida);
        let habia = cadena.len();
        let necesarios = fin.div_ceil(bc) as usize;
        if habia < necesarios {
            // Si no caben, el archivo queda como estaba.
            let nuevos = self.asignar_cadena(necesarios - habia)?;
            if let Some(&p) = cadena.last() {
                self.poner_fat(p, nuevos[0])?;
            }
            cadena.extend_from_slice(&nuevos);
        }
        if habia == 0 {
            poner_cluster(&mut h.crudo, cadena[0]);
        }
        let bps = self.g.bytes_sector as u64;
        let mut sector = vec![0u8; bps as usize];
        let mut hecho = 0usize;
        while hecho < datos.len() {
            let pos = desplazamiento + hecho as u64;
            let i = (pos / bc) as usize;
            let dentro = pos % bc;
            let s = self.g.sector_de(cadena[i]) + dentro / bps;
            let off = (dentro % bps) as usize;
            let cuanto = if off == 0 && datos.len() - hecho >= bps as usize {
                let cuanto = self.tramo_seguido(cadena, pos, datos.len() - hecho);
                self.escribir_sector(s, &datos[hecho..hecho + cuanto])?;
                cuanto
            } else {
                let cuanto = (bps as usize - off).min(datos.len() - hecho);
                self.leer_sector(s, &mut sector)?;
                sector[off..off + cuanto].copy_from_slice(&datos[hecho..hecho + cuanto]);
                self.escribir_sector(s, &sector)?;
                cuanto
            };
            hecho += cuanto;
        }
        let primer_cluster = cadena[0];
        self.recordar_cadena(primer_cluster, recorrida);
        if fin > h.tamano() as u64 {
            h.poner_tamano(fin as u32);
        }
        let mut crudo = h.crudo;
        self.tocar(&mut crudo);
        h.crudo = crudo;
        self.escribir_corta(h)
    }

    /// Cuántos bytes de sectores enteros, de los `quedan` que faltan desde la
    /// posición `pos` (al principio de un sector), están seguidos en el aparato.
    fn tramo_seguido(&self, cadena: &[u32], pos: u64, quedan: usize) -> usize {
        let bps = self.g.bytes_sector as u64;
        let bc = self.g.bytes_cluster() as u64;
        let quiere = (quedan as u64 / bps * bps).min(BYTES_PEDIDO);
        let mut i = (pos / bc) as usize;
        let mut largo = bc - pos % bc;
        while largo < quiere && i + 1 < cadena.len() && cadena[i + 1] == cadena[i] + 1 {
            largo += bc;
            i += 1;
        }
        largo.min(quiere) as usize
    }

    /// Alarga el archivo con ceros hasta `hasta`.
    fn llenar_ceros(&mut self, h: &mut Hallada, hasta: u64) -> R<()> {
        let ceros = vec![0u8; 4096];
        let mut actual = h.tamano() as u64;
        while actual < hasta {
            let n = (hasta - actual).min(ceros.len() as u64) as usize;
            self.escribir_datos(h, actual, &ceros[..n])?;
            actual += n as u64;
        }
        Ok(())
    }

    fn truncar_h(&mut self, h: &mut Hallada, largo: u64) -> R<()> {
        if largo > TAMANO_MAXIMO {
            return Err(ErrorFat::ArchivoDemasiadoGrande);
        }
        let tamano = h.tamano() as u64;
        if largo > tamano {
            return self.llenar_ceros(h, largo);
        }
        let primero = self.cluster_de(&h.crudo);
        let cadena = self.cadena(primero)?;
        let quedan = largo.div_ceil(self.g.bytes_cluster() as u64) as usize;
        h.poner_tamano(largo as u32);
        let mut crudo = h.crudo;
        self.tocar(&mut crudo);
        h.crudo = crudo;
        if quedan == 0 && !cadena.is_empty() {
            // `recortar` escribe la entrada sin clúster antes de liberar.
            self.recortar(h, &cadena, 0)
        } else {
            self.escribir_corta(h)?;
            self.recortar(h, &cadena, quedan)
        }
    }
}

fn fsinfo_valida(s: &[u8]) -> bool {
    s.len() >= 512 && leer32(s, 0) == 0x4161_5252 && leer32(s, 484) == 0x6141_7272 && leer32(s, 508) == 0xAA55_0000
}

fn poner_cluster(e: &mut [u8], c: u32) {
    e[20..22].copy_from_slice(&((c >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(c as u16).to_le_bytes());
}

fn coincide(h: &Hallada, nombre: &str) -> bool {
    nombres::iguales(&h.nombre, nombre) || nombres::iguales(&nombres::corto_a_texto(&h.corto(), 0), nombre)
}

/// Primera ranura de una serie de `n` libres seguidas.
fn ranuras_libres(ranuras: &[(Pos, bool)], n: usize) -> Option<usize> {
    let mut seguidas = 0;
    for (i, &(_, libre)) in ranuras.iter().enumerate() {
        if libre {
            seguidas += 1;
            if seguidas == n {
                return Some(i + 1 - n);
            }
        } else {
            seguidas = 0;
        }
    }
    None
}
