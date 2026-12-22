//! FAT como sistema de archivos del servicio `archivos`: la adaptación de
//! [`Fat`] a la interfaz `comun::archivos::SistemaArchivos`, que trabaja por
//! número de nodo y por nombres de una sola componente.
//!
//! La API de rutas de [`Fat`] queda intacta; esto es una capa encima que
//! cumple el contrato de montaje de `comun::archivos` con los nombres
//! `Volumen`, `reconocer`, `montar` y `Volumen::en_aparato`.
//!
//! # Números de nodo
//! FAT no tiene números de nodo: una entrada de directorio es su nombre y su
//! lugar, y renombrarla la mueve de ranura. El volumen inventa los números
//! con dos tablas (número → ruta absoluta y ruta → número), con la raíz en
//! [`NODO_RAIZ`] (1) y los demás desde 2, en orden de aparición y **sin
//! reutilizar jamás un número** mientras el volumen esté montado: un número
//! que dejó de existir da `NodoInvalido`, nunca otro archivo. Las rutas se
//! guardan con el nombre real de cada entrada (el que devuelve el
//! directorio), así que buscar `LEEME.TXT` y `leeme.txt` da el mismo nodo.
//! `renombrar` reescribe por prefijo las rutas de todo lo que cuelga de lo
//! movido, de modo que los nodos abiertos de un directorio que se mueve
//! siguen siendo los mismos. Las tablas crecen con lo que se mira (un
//! renglón por nombre distinto visto); no se olvida nada salvo lo que se
//! borra.
//!
//! # Posiciones de directorio
//! `0` es `.`, `1` es `..` y la posición de una entrada es `2 +` el número de
//! la **ranura corta** de la entrada dentro del directorio (cada ranura mide
//! 32 bytes y los directorios nunca se encogen ni cambian el orden de sus
//! ranuras). Una entrada no se mueve de ranura mientras exista, así que crear
//! o borrar otras no cambia las posiciones de las que ya estaban: no se
//! repite ninguna ni se salta ninguna que existiera al empezar. Una entrada
//! nueva puede caer en una ranura libre anterior a la posición actual y no
//! aparecer en ese recorrido, lo que el contrato permite (no existía al
//! empezar). Renombrar una entrada es borrarla e insertarla de nuevo, así que
//! puede aparecer otra vez.
//!
//! # Lo que FAT no guarda
//! Dueños, grupos, permisos, enlaces duros ni simbólicos, nodos de aparato,
//! tuberías ni enchufes: los atributos devuelven dueño 0, grupo 0 y permisos
//! `0o777` (el árbol de nombres pone lo que diga el montaje, porque
//! `Capacidades::PERMISOS` y `DUENOS` faltan), y cambiarlos a otra cosa da
//! `NoSoportado`. El tiempo de acceso y el de cambio de nodo no existen: se
//! presentan iguales al de modificación y pedir otro valor da `NoSoportado`.
//!
//! # Hora
//! El formato no tiene reloj: `poner_hora` guarda la hora en un contador
//! compartido por todos los volúmenes FAT del programa y el reloj de cada
//! [`Fat`] la lee de ahí. Sin hora puesta se usa [`Fecha::ORIGEN`]. FAT no
//! guarda zona horaria: la hora se toma y se entrega como UTC. Las fechas
//! llegan a segundos pares y de 1980 a 2107.
//!
//! # Renombrar sobre un destino que existe
//! FAT no reemplaza al renombrar; aquí sí, y de forma atómica
//! (`RENOMBRAR_ATOMICO`): se comprueba todo lo que puede fallar (tipos,
//! directorio no vacío, directorio dentro de sí) y se llama a
//! `Fat::reemplazar`, que cambia la entrada del destino por los datos del
//! origen y borra la del origen en un solo sector si caben en el mismo, y si
//! no, en pasos marcados que el montaje con escritura termina o deshace. Una
//! caída no deja ni dos nombres para lo mismo ni ninguno.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicI64, Ordering};

use comun::archivos::{
    Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, Etiqueta, InfoVolumen, LecturaDirectorio, Nodo,
    NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos, Tiempo, TipoNodo, comprobar_nombre,
};

use crate::volumen::TipoFat;
use crate::{AparatoBloques, Dir, ErrorFat, Fat, Fecha, Geometria, Objetivo, Revision, TAMANO_MAXIMO};

/// El nodo de la raíz del volumen.
pub const NODO_RAIZ: Nodo = 1;

/// Hora actual que dio el árbol de nombres, en segundos desde 1970 (UTC);
/// `i64::MIN` mientras no haya dado ninguna.
static HORA: AtomicI64 = AtomicI64::new(i64::MIN);

/// Lo más que mide un nombre de FAT, en unidades UTF-16.
const UNIDADES_MAXIMAS: usize = 255;
/// Lo más que mide un nombre de FAT convertido a UTF-8 (cada unidad UTF-16 da
/// a lo sumo tres bytes).
const NOMBRE_MAXIMO_UTF8: u32 = 765;

// ---------------------------------------------------------------------------
// Fechas
// ---------------------------------------------------------------------------

/// Días desde 1970-01-01 del día civil dado (calendario gregoriano).
fn dias_desde_civil(anio: i64, mes: i64, dia: i64) -> i64 {
    let a = if mes <= 2 { anio - 1 } else { anio };
    let era = a.div_euclid(400);
    let anio_era = a - era * 400;
    let mes_marzo = (mes + 9) % 12;
    let dia_anio = (153 * mes_marzo + 2) / 5 + dia - 1;
    let dia_era = anio_era * 365 + anio_era / 4 - anio_era / 100 + dia_anio;
    era * 146_097 + dia_era - 719_468
}

/// Año, mes y día civil de los días desde 1970-01-01.
fn civil_desde_dias(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let dia_era = z - era * 146_097;
    let anio_era = (dia_era - dia_era / 1460 + dia_era / 36_524 - dia_era / 146_096) / 365;
    let dia_anio = dia_era - (365 * anio_era + anio_era / 4 - anio_era / 100);
    let mes_marzo = (5 * dia_anio + 2) / 153;
    let dia = dia_anio - (153 * mes_marzo + 2) / 5 + 1;
    let mes = if mes_marzo < 10 { mes_marzo + 3 } else { mes_marzo - 9 };
    let anio = anio_era + era * 400 + if mes <= 2 { 1 } else { 0 };
    (anio, mes, dia)
}

/// La fecha de FAT que corresponde a un instante (UTC), acotada a lo que FAT
/// puede guardar.
fn fecha_de_tiempo(t: Tiempo) -> Fecha {
    const PRIMER_DIA: i64 = 3652; // 1980-01-01
    let dias = t.segundos.div_euclid(86_400);
    if dias < PRIMER_DIA {
        return Fecha::ORIGEN;
    }
    let resto = t.segundos.rem_euclid(86_400);
    let (anio, mes, dia) = civil_desde_dias(dias);
    if anio > 2107 {
        return Fecha { anio: 2107, mes: 12, dia: 31, hora: 23, minuto: 59, segundo: 58 };
    }
    Fecha {
        anio: anio as u16,
        mes: mes as u8,
        dia: dia as u8,
        hora: (resto / 3600) as u8,
        minuto: (resto % 3600 / 60) as u8,
        segundo: (resto % 60) as u8,
    }
}

/// El instante (UTC) de una fecha de FAT.
fn tiempo_de_fecha(f: Fecha) -> Tiempo {
    let dias = dias_desde_civil(i64::from(f.anio), i64::from(f.mes.clamp(1, 12)), i64::from(f.dia.clamp(1, 31)));
    let segundos = dias * 86_400 + i64::from(f.hora) * 3600 + i64::from(f.minuto) * 60 + i64::from(f.segundo);
    Tiempo::de_segundos(segundos)
}

/// El reloj que se instala en cada [`Fat`]: lee la hora que dio `poner_hora`.
fn reloj_global() -> Fecha {
    let s = HORA.load(Ordering::Relaxed);
    if s == i64::MIN { Fecha::ORIGEN } else { fecha_de_tiempo(Tiempo::de_segundos(s)) }
}

// ---------------------------------------------------------------------------
// Errores
// ---------------------------------------------------------------------------

impl From<ErrorFat> for ErrorArchivos {
    /// Cada error de FAT con el suyo de la interfaz; los de formato y de
    /// cadena rota conservan el detalle (D-035).
    fn from(e: ErrorFat) -> ErrorArchivos {
        match e {
            ErrorFat::Aparato(b) => ErrorArchivos::Bloques(b),
            ErrorFat::Formato(texto) => ErrorArchivos::Corrupto { texto, numero: 0 },
            ErrorFat::NoEncontrado => ErrorArchivos::NoExiste,
            ErrorFat::YaExiste => ErrorArchivos::YaExiste,
            ErrorFat::NoEsDirectorio => ErrorArchivos::NoEsDirectorio,
            ErrorFat::EsDirectorio => ErrorArchivos::EsDirectorio,
            ErrorFat::DirectorioNoVacio => ErrorArchivos::DirectorioNoVacio,
            ErrorFat::NombreInvalido => ErrorArchivos::NombreInvalido,
            ErrorFat::SinEspacio => ErrorArchivos::SinEspacio,
            ErrorFat::DirectorioLleno => ErrorArchivos::SinNodos,
            ErrorFat::ArchivoDemasiadoGrande => ErrorArchivos::ArchivoGrande,
            ErrorFat::CadenaRota(c) => ErrorArchivos::Corrupto { texto: "cadena de clústeres rota", numero: u64::from(c) },
            ErrorFat::DentroDeSiMismo => ErrorArchivos::ArgumentoInvalido,
            ErrorFat::SoloLectura => ErrorArchivos::SoloLectura,
        }
    }
}

type R<T> = Result<T, ErrorArchivos>;

// ---------------------------------------------------------------------------
// Contrato de montaje
// ---------------------------------------------------------------------------

/// Si el aparato tiene un volumen FAT. Solo lee el bloque 0 y no deja nada
/// cambiado; ante cualquier duda o error de lectura dice `false`.
pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool {
    let tamano = aparato.tamano_bloque();
    let bloques = aparato.cantidad_bloques();
    if tamano < 512 || bloques == 0 {
        return false;
    }
    let mut sector = vec![0u8; tamano];
    if aparato.leer(0, &mut sector).is_err() {
        return false;
    }
    Geometria::leer(&sector, tamano, bloques).is_ok()
}

/// Monta el volumen FAT del aparato. Con `opciones.solo_lectura`, o con un
/// aparato de solo lectura, no escribe nada en él (ni FSInfo al desmontar).
pub fn montar<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> R<Volumen<B>> {
    let aparato_solo_lectura = aparato.solo_lectura();
    let solo_lectura = opciones.solo_lectura || aparato_solo_lectura;
    let motivo = if !opciones.solo_lectura && aparato_solo_lectura {
        Some(String::from("el aparato de bloques es de solo lectura"))
    } else {
        None
    };
    let mut fat = Fat::montar(aparato)?;
    fat.poner_reloj(reloj_global);
    let mut avisos = Vec::new();
    if !solo_lectura {
        let reparados = fat.abrir_escritura()?;
        if reparados > 0 {
            avisos.push(format!(
                "una caída dejó {} reemplazos por renombrado a medias y se terminaron o se deshicieron al montar",
                reparados
            ));
        }
    }
    let mut volumen = Volumen {
        fat,
        solo_lectura,
        motivo,
        avisos,
        rutas: BTreeMap::new(),
        nodos: BTreeMap::new(),
        siguiente: NODO_RAIZ + 1,
    };
    volumen.rutas.insert(NODO_RAIZ, String::new());
    volumen.nodos.insert(String::new(), NODO_RAIZ);
    Ok(volumen)
}

/// Un volumen FAT montado, visto por números de nodo. Ver el comentario del
/// módulo.
pub struct Volumen<B: AparatoBloques> {
    fat: Fat<B>,
    solo_lectura: bool,
    /// Por qué está de solo lectura un volumen que se pidió con escritura.
    motivo: Option<String>,
    /// Lo que hizo al montar (reemplazos a medias terminados).
    avisos: Vec<String>,
    /// Número de nodo → ruta absoluta sin `/` inicial (la raíz es la vacía).
    rutas: BTreeMap<Nodo, String>,
    /// Ruta absoluta → número de nodo.
    nodos: BTreeMap<String, Nodo>,
    /// El próximo número libre; solo crece.
    siguiente: Nodo,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Sincroniza (FSInfo y vaciado del aparato) y devuelve el aparato. Si la
    /// sincronización falla el aparato se devuelve igual, con lo que alcanzó
    /// a quedar escrito; use [`Volumen::desmontar`] para enterarse del
    /// fallo.
    pub fn en_aparato(self) -> B {
        match self.desmontar() {
            Ok(aparato) => aparato,
            Err((_, aparato)) => aparato,
        }
    }

    /// Sincroniza y devuelve el aparato; si falla, el error y el aparato.
    pub fn desmontar(self) -> Result<B, (ErrorArchivos, B)> {
        let mut fat = self.fat;
        let resultado = if self.solo_lectura { Ok(()) } else { fat.cerrar() };
        match resultado {
            Ok(()) => Ok(fat.aparato),
            Err(e) => Err((ErrorArchivos::from(e), fat.aparato)),
        }
    }

    /// Por qué el volumen está de solo lectura, si se pidió con escritura y
    /// no pudo ser.
    pub fn motivo_solo_lectura(&self) -> Option<&str> {
        self.motivo.as_deref()
    }

    /// Lo que hizo al montar (por ejemplo, reemplazos por renombrado que una
    /// caída dejó a medias).
    pub fn avisos(&self) -> &[String] {
        &self.avisos
    }

    /// El volumen de rutas de debajo, solo para consultar (la geometría, el
    /// tipo, los clústeres libres según FSInfo…).
    pub fn fat(&self) -> &Fat<B> {
        &self.fat
    }

    /// Recorre todo el volumen y compara directorios y FAT (`Fat::comprobar`).
    pub fn comprobar(&mut self) -> R<Revision> {
        Ok(self.fat.comprobar()?)
    }

    // ---- Tablas de nodos ----

    fn ruta_de(&self, nodo: Nodo) -> R<String> {
        self.rutas.get(&nodo).cloned().ok_or(ErrorArchivos::NodoInvalido)
    }

    /// El número del nodo de `ruta`, creándolo si es la primera vez que se ve.
    fn nodo_de(&mut self, ruta: &str) -> Nodo {
        if let Some(&n) = self.nodos.get(ruta) {
            return n;
        }
        let n = self.siguiente;
        self.siguiente += 1;
        self.nodos.insert(String::from(ruta), n);
        self.rutas.insert(n, String::from(ruta));
        n
    }

    /// Quita de las tablas el nodo de `ruta`.
    fn olvidar(&mut self, ruta: &str) {
        if let Some(n) = self.nodos.remove(ruta) {
            self.rutas.remove(&n);
        }
    }

    /// Cambia el comienzo `de` por `a` en la ruta de todo lo que es `de` o
    /// cuelga de ello.
    fn reescribir(&mut self, de: &str, a: &str) {
        let afectados: Vec<(Nodo, String)> = self
            .rutas
            .iter()
            .filter(|(_, r)| r.as_str() == de || (r.starts_with(de) && r[de.len()..].starts_with('/')))
            .map(|(&n, r)| (n, r.clone()))
            .collect();
        for (n, vieja) in afectados {
            self.nodos.remove(&vieja);
            let nueva = format!("{}{}", a, &vieja[de.len()..]);
            self.nodos.insert(nueva.clone(), n);
            self.rutas.insert(n, nueva);
        }
    }

    fn modificable(&self) -> R<()> {
        if self.solo_lectura { Err(ErrorArchivos::SoloLectura) } else { Ok(()) }
    }

    /// El directorio `ruta` listo para buscar en él (`NoEsDirectorio` si es
    /// otra cosa).
    fn directorio(&mut self, ruta: &str) -> R<Dir> {
        Ok(self.fat.dir_de_ruta(ruta)?)
    }

    // ---- Atributos ----

    /// Los atributos de `nodo` desde lo que dice la entrada.
    fn atributos_de(&mut self, nodo: Nodo, ruta: &str) -> R<Atributos> {
        let e = match self.fat.info(ruta) {
            Ok(e) => e,
            Err(ErrorFat::NoEncontrado) => {
                // Lo que había se fue por otro camino: ya no hay tal nodo.
                self.olvidar(ruta);
                return Err(ErrorArchivos::NodoInvalido);
            }
            Err(e) => return Err(e.into()),
        };
        let es_dir = e.es_directorio();
        let bytes_sector = u64::from(self.fat.g.bytes_sector);
        let por_cluster = u64::from(self.fat.g.sectores_cluster) * bytes_sector / 512;
        let bloques = if !es_dir {
            u64::from(e.tamano).div_ceil(u64::from(self.fat.g.bytes_cluster())) * por_cluster
        } else if nodo == NODO_RAIZ && self.fat.g.tipo != TipoFat::Fat32 {
            // La raíz fija de FAT12/16 tiene sus sectores aparte.
            u64::from(self.fat.g.sectores_raiz) * bytes_sector / 512
        } else {
            self.fat.cadena(e.primer_cluster)?.len() as u64 * por_cluster
        };
        let modificacion = tiempo_de_fecha(e.modificado);
        let creacion = if nodo == NODO_RAIZ { modificacion } else { tiempo_de_fecha(e.creado) };
        Ok(Atributos {
            nodo,
            tipo: if es_dir { TipoNodo::Directorio } else { TipoNodo::Archivo },
            permisos: Permisos::RWX,
            dueno: 0,
            grupo: 0,
            tamano: if es_dir { 0 } else { u64::from(e.tamano) },
            enlaces: if es_dir { 2 } else { 1 },
            bloques,
            aparato: None,
            acceso: modificacion,
            modificacion,
            cambio: modificacion,
            creacion,
        })
    }
}

/// `directorio/nombre` como ruta absoluta sin `/` inicial.
fn unir(directorio: &str, nombre: &str) -> String {
    if directorio.is_empty() { String::from(nombre) } else { format!("{}/{}", directorio, nombre) }
}

/// La ruta del directorio que contiene a `ruta` (la raíz si no tiene `/`).
fn padre_de(ruta: &str) -> &str {
    match ruta.rfind('/') {
        Some(i) => &ruta[..i],
        None => "",
    }
}

/// Un nombre de la interfaz como texto de FAT: sin `/` ni NUL, UTF-8 válido y
/// de a lo más 255 unidades UTF-16.
fn texto(nombre: &[u8]) -> R<&str> {
    comprobar_nombre(nombre)?;
    let t = core::str::from_utf8(nombre).map_err(|_| ErrorArchivos::NombreInvalido)?;
    if t.encode_utf16().count() > UNIDADES_MAXIMAS {
        return Err(ErrorArchivos::NombreLargo);
    }
    Ok(t)
}

impl<B: AparatoBloques> SistemaArchivos for Volumen<B> {
    fn raiz(&self) -> Nodo {
        NODO_RAIZ
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades::PRESERVA_MAYUSCULAS | Capacidades::TIEMPO_CREACION | Capacidades::RENOMBRAR_ATOMICO
    }

    fn info_volumen(&mut self) -> R<InfoVolumen> {
        let libres = u64::from(self.fat.clusteres_libres()?);
        let etiqueta = self.fat.etiqueta();
        let identificador = {
            let mut id = [0u8; 16];
            id[..4].copy_from_slice(&self.fat.g.id_volumen.to_le_bytes());
            id
        };
        Ok(InfoVolumen {
            formato: match self.fat.g.tipo {
                TipoFat::Fat12 => "fat12",
                TipoFat::Fat16 => "fat16",
                TipoFat::Fat32 => "fat32",
            },
            tamano_bloque: self.fat.g.bytes_cluster(),
            bloques_totales: u64::from(self.fat.g.clusteres),
            bloques_libres: libres,
            bloques_disponibles: libres,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: NOMBRE_MAXIMO_UTF8,
            tamano_maximo_archivo: TAMANO_MAXIMO,
            solo_lectura: self.solo_lectura,
            identificador: Some(identificador),
            etiqueta: if etiqueta.is_empty() { None } else { Some(Etiqueta::nueva(etiqueta.as_bytes())) },
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, ahora: Tiempo) {
        HORA.store(ahora.segundos, Ordering::Relaxed);
    }

    fn vaciar(&mut self) -> R<()> {
        if self.solo_lectura {
            return Ok(());
        }
        Ok(self.fat.sincronizar()?)
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Nodo> {
        let ruta_dir = self.ruta_de(directorio)?;
        let d = self.directorio(&ruta_dir)?;
        if nombre == b"." {
            return Ok(directorio);
        }
        if nombre == b".." {
            return Ok(self.nodo_de(padre_de(&ruta_dir)));
        }
        comprobar_nombre(nombre)?;
        // Un nombre que no es UTF-8 no puede estar en un volumen FAT.
        let t = core::str::from_utf8(nombre).map_err(|_| ErrorArchivos::NoExiste)?;
        let h = self.fat.buscar(d, t)?.ok_or(ErrorArchivos::NoExiste)?;
        Ok(self.nodo_de(&unir(&ruta_dir, &h.nombre)))
    }

    fn atributos(&mut self, nodo: Nodo) -> R<Atributos> {
        let ruta = self.ruta_de(nodo)?;
        self.atributos_de(nodo, &ruta)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, _destino: &mut [u8]) -> R<usize> {
        self.ruta_de(nodo)?;
        Err(ErrorArchivos::ArgumentoInvalido)
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> R<LecturaDirectorio> {
        let ruta_dir = self.ruta_de(directorio)?;
        let d = self.directorio(&ruta_dir)?;
        let mut entregadas = 0u32;
        if posicion == 0 {
            let e = EntradaDirectorio { nodo: directorio, tipo: TipoNodo::Directorio, nombre: b"." };
            if !entrega(e) {
                return Ok(LecturaDirectorio { siguiente: 0, termino: false, entregadas });
            }
            entregadas += 1;
        }
        if posicion <= 1 {
            let padre = self.nodo_de(padre_de(&ruta_dir));
            let e = EntradaDirectorio { nodo: padre, tipo: TipoNodo::Directorio, nombre: b".." };
            if !entrega(e) {
                return Ok(LecturaDirectorio { siguiente: 1, termino: false, entregadas });
            }
            entregadas += 1;
        }
        let listado = self.fat.listar_dir(d)?;
        let final_ = 2 + listado.ranuras.len() as u64;
        // La ranura corta de cada entrada, en el orden del directorio.
        let mut cursor = 0usize;
        for h in &listado.hallados {
            let corta = *h.ranuras.last().expect("toda entrada tiene su ranura corta");
            while cursor < listado.ranuras.len() && listado.ranuras[cursor].0 != corta {
                cursor += 1;
            }
            let lugar = 2 + cursor as u64;
            if lugar < posicion {
                continue;
            }
            let nodo = self.nodo_de(&unir(&ruta_dir, &h.nombre));
            let tipo = if h.es_dir() { TipoNodo::Directorio } else { TipoNodo::Archivo };
            if !entrega(EntradaDirectorio { nodo, tipo, nombre: h.nombre.as_bytes() }) {
                return Ok(LecturaDirectorio { siguiente: lugar, termino: false, entregadas });
            }
            entregadas += 1;
        }
        Ok(LecturaDirectorio { siguiente: final_.max(posicion), termino: true, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> R<usize> {
        let ruta = self.ruta_de(nodo)?;
        Ok(self.fat.leer(&ruta, posicion, destino)?)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> R<usize> {
        let ruta = self.ruta_de(nodo)?;
        self.modificable()?;
        let fin = posicion.checked_add(origen.len() as u64).ok_or(ErrorArchivos::ArchivoGrande)?;
        if fin > TAMANO_MAXIMO {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        match self.fat.escribir(&ruta, posicion, origen) {
            Ok(()) => Ok(origen.len()),
            Err(ErrorFat::SinEspacio) => {
                // `Fat::escribir` deja el archivo como estaba; se escribe lo
                // que cabe en lo que ya tiene el archivo y en lo libre.
                let h = self.fat.archivo(&ruta)?;
                let primero = self.fat.cluster_de(&h.crudo);
                let en_cadena = self.fat.cadena(primero)?.len() as u64;
                let libres = u64::from(self.fat.clusteres_libres()?);
                let capacidad = (en_cadena + libres) * u64::from(self.fat.g.bytes_cluster());
                if posicion >= capacidad {
                    return Err(ErrorArchivos::SinEspacio);
                }
                let cabe = ((capacidad - posicion).min(origen.len() as u64)) as usize;
                self.fat.escribir(&ruta, posicion, &origen[..cabe])?;
                Ok(cabe)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> R<()> {
        let ruta = self.ruta_de(nodo)?;
        self.modificable()?;
        Ok(self.fat.truncar(&ruta, tamano)?)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> R<Atributos> {
        let ruta = self.ruta_de(nodo)?;
        self.modificable()?;
        let actual = self.atributos_de(nodo, &ruta)?;
        let es_dir = actual.tipo == TipoNodo::Directorio;
        // Primero se comprueba todo lo pedido; después se aplica.
        if cambios.permisos.is_some_and(|p| Permisos::desde_bits(p.0) != actual.permisos) {
            return Err(ErrorArchivos::NoSoportado);
        }
        if cambios.dueno.is_some_and(|d| d != actual.dueno) || cambios.grupo.is_some_and(|g| g != actual.grupo) {
            return Err(ErrorArchivos::NoSoportado);
        }
        if cambios.acceso.is_some_and(|t| t != actual.acceso) || cambios.cambio.is_some_and(|t| t != actual.cambio) {
            return Err(ErrorArchivos::NoSoportado);
        }
        for t in [cambios.modificacion, cambios.creacion].into_iter().flatten() {
            if !t.es_valido() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
        }
        let cambia_modificacion = cambios.modificacion.is_some_and(|t| t != actual.modificacion);
        let cambia_creacion = cambios.creacion.is_some_and(|t| t != actual.creacion);
        if (cambia_modificacion || cambia_creacion) && nodo == NODO_RAIZ {
            // La raíz no tiene entrada donde guardar fechas.
            return Err(ErrorArchivos::NoSoportado);
        }
        if cambios.tamano.is_some() && es_dir {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if let Some(t) = cambios.tamano {
            if t > TAMANO_MAXIMO {
                return Err(ErrorArchivos::ArchivoGrande);
            }
            if t != actual.tamano {
                self.fat.truncar(&ruta, t)?;
            }
        }
        if cambia_modificacion || cambia_creacion {
            let mut h = match self.fat.resolver(&ruta)? {
                Objetivo::Raiz => return Err(ErrorArchivos::NoSoportado),
                Objetivo::Entrada { h, .. } => h,
            };
            if let Some(t) = cambios.creacion.filter(|_| cambia_creacion) {
                let (fecha, hora, centesimas) = fecha_de_tiempo(t).a_fat();
                h.crudo[13] = centesimas;
                h.crudo[14..16].copy_from_slice(&hora.to_le_bytes());
                h.crudo[16..18].copy_from_slice(&fecha.to_le_bytes());
            }
            if let Some(t) = cambios.modificacion.filter(|_| cambia_modificacion) {
                let (fecha, hora, _) = fecha_de_tiempo(t).a_fat();
                h.crudo[22..24].copy_from_slice(&hora.to_le_bytes());
                h.crudo[24..26].copy_from_slice(&fecha.to_le_bytes());
            }
            self.fat.escribir_corta(&h)?;
        }
        self.atributos_de(nodo, &ruta)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> R<Nodo> {
        let ruta_dir = self.ruta_de(directorio)?;
        self.modificable()?;
        let t = texto(nombre)?;
        if !matches!(nuevo.tipo, TipoNodo::Archivo | TipoNodo::Directorio) {
            return Err(ErrorArchivos::NoSoportado);
        }
        let d = self.directorio(&ruta_dir)?;
        if self.fat.buscar(d, t)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let ruta = unir(&ruta_dir, t);
        if nuevo.tipo == TipoNodo::Directorio {
            self.fat.crear_directorio(&ruta)?;
        } else {
            self.fat.crear_archivo(&ruta)?;
        }
        // El nombre con que quedó guardado (puede diferir en mayúsculas del pedido
        // si cabe en un nombre corto).
        let real = self.fat.info(&ruta)?.nombre;
        Ok(self.nodo_de(&unir(&ruta_dir, &real)))
    }

    fn crear_simbolico(&mut self, directorio: Nodo, _nombre: &[u8], _destino: &[u8], _dueno: u32, _grupo: u32) -> R<Nodo> {
        self.ruta_de(directorio)?;
        self.modificable()?;
        Err(ErrorArchivos::NoSoportado)
    }

    fn enlazar(&mut self, directorio: Nodo, _nombre: &[u8], nodo: Nodo) -> R<()> {
        self.ruta_de(directorio)?;
        self.ruta_de(nodo)?;
        self.modificable()?;
        Err(ErrorArchivos::NoSoportado)
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Desenlace> {
        let ruta_dir = self.ruta_de(directorio)?;
        self.modificable()?;
        let t = texto(nombre)?;
        let d = self.directorio(&ruta_dir)?;
        let h = self.fat.buscar(d, t)?.ok_or(ErrorArchivos::NoExiste)?;
        if h.es_dir() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let ruta = unir(&ruta_dir, &h.nombre);
        self.fat.borrar(&ruta)?;
        let nodo = self.nodo_de(&ruta);
        self.olvidar(&ruta);
        Ok(Desenlace { nodo, enlaces_restantes: 0 })
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Desenlace> {
        let ruta_dir = self.ruta_de(directorio)?;
        self.modificable()?;
        let t = texto(nombre)?;
        let d = self.directorio(&ruta_dir)?;
        let h = self.fat.buscar(d, t)?.ok_or(ErrorArchivos::NoExiste)?;
        if !h.es_dir() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        let ruta = unir(&ruta_dir, &h.nombre);
        self.fat.borrar(&ruta)?;
        let nodo = self.nodo_de(&ruta);
        self.olvidar(&ruta);
        Ok(Desenlace { nodo, enlaces_restantes: 0 })
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> R<Option<Desenlace>> {
        let dir_o = self.ruta_de(directorio_origen)?;
        let dir_d = self.ruta_de(directorio_destino)?;
        self.modificable()?;
        let no = texto(nombre_origen)?;
        let nd = texto(nombre_destino)?;
        if crate::nombres::validar(nd).is_none() {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let d_o = self.directorio(&dir_o)?;
        let d_d = self.directorio(&dir_d)?;
        let h_o = self.fat.buscar(d_o, no)?.ok_or(ErrorArchivos::NoExiste)?;
        let ruta_o = unir(&dir_o, &h_o.nombre);
        let ruta_d = unir(&dir_d, nd);
        // Un directorio no puede ir dentro de sí ni de sus descendientes,
        // exista o no el destino: se comprueba antes de borrar nada.
        if h_o.es_dir() {
            let cluster = self.fat.cluster_de(&h_o.crudo);
            if self.fat.esta_dentro(d_d, cluster)? {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
        }
        let mut por_reemplazar: Option<String> = None;
        if let Some(h_d) = self.fat.buscar(d_d, nd)? {
            let misma = d_o == d_d && h_d.ranuras.last() == h_o.ranuras.last();
            if misma {
                if h_o.nombre == nd {
                    // El mismo nombre del mismo nodo: no hay nada que hacer.
                    return Ok(None);
                }
                // Solo cambian las mayúsculas: `Fat::renombrar` lo hace en su lugar.
            } else {
                match (h_o.es_dir(), h_d.es_dir()) {
                    (true, false) => return Err(ErrorArchivos::NoEsDirectorio),
                    (false, true) => return Err(ErrorArchivos::EsDirectorio),
                    (true, true) => {
                        let sub = self.fat.dir_de(&h_d)?;
                        if !self.fat.listar_dir(sub)?.hallados.is_empty() {
                            return Err(ErrorArchivos::DirectorioNoVacio);
                        }
                    }
                    (false, false) => {}
                }
                por_reemplazar = Some(unir(&dir_d, &h_d.nombre));
            }
        }
        let Some(ruta_existente) = por_reemplazar else {
            self.fat.renombrar(&ruta_o, &ruta_d)?;
            let real = self.fat.info(&ruta_d)?.nombre;
            self.reescribir(&ruta_o, &unir(&dir_d, &real));
            return Ok(None);
        };
        // El destino existe: se reemplaza en una sola operación atómica
        // (`Fat::reemplazar`) y el destino conserva sus ranuras y su nombre.
        let nodo = self.nodo_de(&ruta_existente);
        self.fat.reemplazar(&ruta_o, &ruta_existente)?;
        self.olvidar(&ruta_existente);
        self.reescribir(&ruta_o, &ruta_existente);
        Ok(Some(Desenlace { nodo, enlaces_restantes: 0 }))
    }

    fn liberar(&mut self, nodo: Nodo) -> R<()> {
        // FAT no conserva nodos huérfanos: al quitar el último nombre (borrar,
        // quitar un directorio o reemplazarlo al renombrar) sus clústeres ya
        // se liberaron, así que liberarlo después no tiene nada que hacer. Un
        // nodo que todavía tiene nombre no se puede liberar.
        if self.rutas.contains_key(&nodo) { Err(ErrorArchivos::ArgumentoInvalido) } else { Ok(()) }
    }
}
