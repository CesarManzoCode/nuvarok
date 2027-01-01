//! El sistema de archivos en memoria del servicio: directorios, archivos,
//! enlaces duros y simbólicos, aparatos, tuberías y enchufes con nombre,
//! permisos, dueños, tiempos y huecos. Sirve de raíz del árbol de nombres y de
//! sistema temporal (`origen::TEMPORAL`).
//!
//! Implementa [`SistemaArchivos`] como cualquier formato del disco, con todas
//! las capacidades: el árbol de nombres no lo trata distinto. No comprueba
//! permisos de usuario (eso lo hace el árbol de nombres antes de llamarlo),
//! pero guarda dueño, grupo y los doce bits de permisos de cada nodo.
//!
//! - **Contenido**: páginas de 4096 bytes en un mapa disperso; lo que no tiene
//!   página lee ceros (huecos). Las páginas que pasan del final del archivo
//!   están siempre en ceros (al truncar se ponen en ceros las que quedan a
//!   medias), de modo que crecer no necesita tocarlas.
//! - **Directorios**: cada entrada tiene un número de secuencia que crece y
//!   nunca se reutiliza; la posición de lectura de un directorio es ese
//!   número más 2 (`0` = `.`, `1` = `..`). Por eso una posición sigue valiendo
//!   aunque se creen o borren entradas entre dos lecturas, como pide el
//!   contrato.
//! - **Huérfanos**: un nodo sin enlaces se queda en la tabla (datos incluidos)
//!   hasta `liberar`; mientras, `enlazar` puede volver a darle nombre.
//! - **Límite**: `limite_bytes` acota páginas de datos y destinos de enlaces
//!   simbólicos; al llegar, `escribir` escribe lo que cabe y después da
//!   `SinEspacio`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use comun::archivos::{
    Aparato, Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, Etiqueta, InfoVolumen,
    LecturaDirectorio, MAX_ENLACE_SIMBOLICO, MAX_NOMBRE, Nodo, NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos,
    Tiempo, TipoNodo, comprobar_nombre,
};

/// Bytes de una página de datos.
pub const PAGINA: usize = 4096;

/// Enlaces duros (o subdirectorios) como mucho de un nodo.
const MAX_ENLACES: u32 = 65_000;

/// Bytes de atributos extendidos como mucho por nodo.
const MAX_EXTENDIDOS: usize = 128 * 1024;

/// Límite predeterminado de datos: 256 MiB.
pub const LIMITE_PREDETERMINADO: u64 = 256 * 1024 * 1024;

type Pagina = Box<[u8; PAGINA]>;

fn pagina_en_ceros() -> Pagina {
    Box::new([0u8; PAGINA])
}

enum Contenido {
    Archivo { tamano: u64, paginas: BTreeMap<u64, Pagina> },
    Directorio {
        padre: Nodo,
        /// Número de secuencia que tendrá la próxima entrada.
        siguiente: u64,
        entradas: BTreeMap<u64, (Vec<u8>, Nodo)>,
        indice: BTreeMap<Vec<u8>, u64>,
    },
    Simbolico(Vec<u8>),
    Nada,
}

struct NodoMem {
    tipo: TipoNodo,
    permisos: Permisos,
    dueno: u32,
    grupo: u32,
    enlaces: u32,
    aparato: Option<Aparato>,
    acceso: Tiempo,
    modificacion: Tiempo,
    cambio: Tiempo,
    creacion: Tiempo,
    contenido: Contenido,
    extendidos: BTreeMap<Vec<u8>, Vec<u8>>,
}

/// El sistema de archivos en memoria.
pub struct MemFs {
    nodos: BTreeMap<Nodo, NodoMem>,
    siguiente: Nodo,
    hora: Tiempo,
    limite_bytes: u64,
    bytes_usados: u64,
    solo_lectura: bool,
    sin_acceso: bool,
}

const RAIZ: Nodo = 1;

impl MemFs {
    /// Un sistema nuevo con su raíz (dueño, grupo y permisos dados) y un
    /// límite de `limite_bytes` de datos (0 = el predeterminado).
    pub fn nuevo(limite_bytes: u64, dueno: u32, grupo: u32, permisos_raiz: Permisos, hora: Tiempo) -> MemFs {
        let limite_bytes = if limite_bytes == 0 { LIMITE_PREDETERMINADO } else { limite_bytes };
        let mut nodos = BTreeMap::new();
        nodos.insert(
            RAIZ,
            NodoMem {
                tipo: TipoNodo::Directorio,
                permisos: Permisos::desde_bits(permisos_raiz.bits()),
                dueno,
                grupo,
                enlaces: 2,
                aparato: None,
                acceso: hora,
                modificacion: hora,
                cambio: hora,
                creacion: hora,
                extendidos: BTreeMap::new(),
                contenido: Contenido::Directorio {
                    padre: RAIZ,
                    siguiente: 0,
                    entradas: BTreeMap::new(),
                    indice: BTreeMap::new(),
                },
            },
        );
        MemFs { nodos, siguiente: RAIZ + 1, hora, limite_bytes, bytes_usados: 0, solo_lectura: false, sin_acceso: false }
    }

    /// Como `nuevo`, con las opciones de montaje (solo lectura y acceso).
    pub fn con_opciones(mut self, opciones: OpcionesMontaje) -> MemFs {
        self.solo_lectura = opciones.solo_lectura;
        self.sin_acceso = opciones.no_actualizar_acceso;
        self
    }

    /// Bytes de datos que usa ahora.
    pub fn bytes_usados(&self) -> u64 {
        self.bytes_usados
    }

    /// Nodos que hay (con los huérfanos que esperan `liberar`).
    pub fn cantidad_nodos(&self) -> usize {
        self.nodos.len()
    }

    fn nodo(&self, n: Nodo) -> Result<&NodoMem, ErrorArchivos> {
        self.nodos.get(&n).ok_or(ErrorArchivos::NodoInvalido)
    }

    fn nodo_mut(&mut self, n: Nodo) -> Result<&mut NodoMem, ErrorArchivos> {
        self.nodos.get_mut(&n).ok_or(ErrorArchivos::NodoInvalido)
    }

    fn modificable(&self) -> Result<(), ErrorArchivos> {
        if self.solo_lectura { Err(ErrorArchivos::SoloLectura) } else { Ok(()) }
    }

    fn atributos_de(&self, n: Nodo) -> Result<Atributos, ErrorArchivos> {
        let m = self.nodo(n)?;
        let (tamano, bloques) = match &m.contenido {
            Contenido::Archivo { tamano, paginas } => (*tamano, paginas.len() as u64 * (PAGINA as u64 / 512)),
            Contenido::Directorio { entradas, .. } => (entradas.len() as u64 * 32, 0),
            Contenido::Simbolico(d) => (d.len() as u64, 0),
            Contenido::Nada => (0, 0),
        };
        Ok(Atributos {
            nodo: n,
            tipo: m.tipo,
            permisos: m.permisos,
            dueno: m.dueno,
            grupo: m.grupo,
            tamano,
            enlaces: m.enlaces,
            bloques,
            aparato: m.aparato,
            acceso: m.acceso,
            modificacion: m.modificacion,
            cambio: m.cambio,
            creacion: m.creacion,
        })
    }

    /// El directorio `n` (error `NoEsDirectorio` si no lo es).
    fn directorio(&self, n: Nodo) -> Result<&NodoMem, ErrorArchivos> {
        let m = self.nodo(n)?;
        if m.tipo != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        Ok(m)
    }

    fn buscar_en(&self, dir: Nodo, nombre: &[u8]) -> Result<Option<Nodo>, ErrorArchivos> {
        match &self.directorio(dir)?.contenido {
            Contenido::Directorio { indice, entradas, .. } => Ok(indice.get(nombre).map(|s| entradas[s].1)),
            _ => Err(ErrorArchivos::NoEsDirectorio),
        }
    }

    fn insertar_entrada(&mut self, dir: Nodo, nombre: &[u8], nodo: Nodo) {
        let hora = self.hora;
        let d = self.nodos.get_mut(&dir).expect("el directorio se comprobó antes");
        if let Contenido::Directorio { siguiente, entradas, indice, .. } = &mut d.contenido {
            let seq = *siguiente;
            *siguiente += 1;
            entradas.insert(seq, (nombre.to_vec(), nodo));
            indice.insert(nombre.to_vec(), seq);
        }
        d.modificacion = hora;
        d.cambio = hora;
    }

    fn quitar_entrada(&mut self, dir: Nodo, nombre: &[u8]) {
        let hora = self.hora;
        let d = self.nodos.get_mut(&dir).expect("el directorio se comprobó antes");
        if let Contenido::Directorio { entradas, indice, .. } = &mut d.contenido {
            if let Some(seq) = indice.remove(nombre) {
                entradas.remove(&seq);
            }
        }
        d.modificacion = hora;
        d.cambio = hora;
    }

    fn nuevo_nodo(&mut self, tipo: TipoNodo, permisos: Permisos, dueno: u32, grupo: u32, contenido: Contenido) -> Nodo {
        let n = self.siguiente;
        self.siguiente += 1;
        let h = self.hora;
        self.nodos.insert(
            n,
            NodoMem {
                tipo,
                permisos: Permisos::desde_bits(permisos.bits()),
                dueno,
                grupo,
                enlaces: 1,
                aparato: None,
                acceso: h,
                modificacion: h,
                cambio: h,
                creacion: h,
                extendidos: BTreeMap::new(),
                contenido,
            },
        );
        n
    }

    /// Libera los datos de un nodo que se va (cuenta de bytes).
    fn bytes_de(m: &NodoMem) -> u64 {
        match &m.contenido {
            Contenido::Archivo { paginas, .. } => paginas.len() as u64 * PAGINA as u64,
            Contenido::Simbolico(d) => d.len() as u64,
            _ => 0,
        }
    }

    fn truncar_archivo(&mut self, n: Nodo, nuevo: u64) -> Result<(), ErrorArchivos> {
        let hora = self.hora;
        let liberado;
        {
            let m = self.nodo_mut(n)?;
            match (&mut m.contenido, m.tipo) {
                (Contenido::Archivo { tamano, paginas }, _) => {
                    let antes = paginas.len() as u64;
                    if nuevo < *tamano {
                        let ultima_entera = nuevo.div_ceil(PAGINA as u64);
                        let quitar: Vec<u64> = paginas.range(ultima_entera..).map(|(k, _)| *k).collect();
                        for k in quitar {
                            paginas.remove(&k);
                        }
                        let resto = (nuevo % PAGINA as u64) as usize;
                        if resto != 0 {
                            if let Some(p) = paginas.get_mut(&(nuevo / PAGINA as u64)) {
                                p[resto..].fill(0);
                            }
                        }
                    }
                    *tamano = nuevo;
                    liberado = antes - paginas.len() as u64;
                }
                (_, TipoNodo::Directorio) => return Err(ErrorArchivos::EsDirectorio),
                _ => return Err(ErrorArchivos::ArgumentoInvalido),
            }
            m.modificacion = hora;
            m.cambio = hora;
        }
        self.bytes_usados -= liberado * PAGINA as u64;
        Ok(())
    }

    /// Quita un hijo `nombre` de `dir` y devuelve el desenlace.
    fn desenlace_de(&mut self, nodo: Nodo, es_dir: bool) -> Desenlace {
        let hora = self.hora;
        let m = self.nodos.get_mut(&nodo).expect("existe");
        if es_dir {
            m.enlaces = 0;
        } else {
            m.enlaces = m.enlaces.saturating_sub(1);
        }
        m.cambio = hora;
        Desenlace { nodo, enlaces_restantes: m.enlaces }
    }
}

impl SistemaArchivos for MemFs {
    fn raiz(&self) -> Nodo {
        RAIZ
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades::ENLACES_DUROS
            | Capacidades::ENLACES_SIMBOLICOS
            | Capacidades::PERMISOS
            | Capacidades::DUENOS
            | Capacidades::MAYUSCULAS
            | Capacidades::TIEMPO_CREACION
            | Capacidades::TIEMPO_ACCESO
            | Capacidades::TIEMPOS_FINOS
            | Capacidades::APARATOS
            | Capacidades::TUBERIAS
            | Capacidades::ENCHUFES
            | Capacidades::BORRAR_ABIERTOS
            | Capacidades::REVIVIR_HUERFANOS
            | Capacidades::HUECOS
            | Capacidades::RENOMBRAR_ATOMICO
            | Capacidades::PRESERVA_MAYUSCULAS
            | Capacidades::BITS_ESPECIALES
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let total = self.limite_bytes / PAGINA as u64;
        let usados = self.bytes_usados.div_ceil(PAGINA as u64);
        let libres = total.saturating_sub(usados);
        Ok(InfoVolumen {
            formato: "memoria",
            tamano_bloque: PAGINA as u32,
            bloques_totales: total,
            bloques_libres: libres,
            bloques_disponibles: libres,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: MAX_NOMBRE as u32,
            tamano_maximo_archivo: i64::MAX as u64,
            solo_lectura: self.solo_lectura,
            identificador: None,
            etiqueta: Some(Etiqueta::nueva(b"memoria")),
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, ahora: Tiempo) {
        self.hora = ahora;
    }

    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        Ok(())
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        let d = self.directorio(directorio)?;
        if nombre == b"." {
            return Ok(directorio);
        }
        if nombre == b".." {
            return match &d.contenido {
                Contenido::Directorio { padre, .. } => Ok(*padre),
                _ => Err(ErrorArchivos::NoEsDirectorio),
            };
        }
        if nombre.is_empty() || nombre.len() > MAX_NOMBRE {
            return Err(if nombre.is_empty() { ErrorArchivos::NombreInvalido } else { ErrorArchivos::NombreLargo });
        }
        self.buscar_en(directorio, nombre)?.ok_or(ErrorArchivos::NoExiste)
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        self.atributos_de(nodo)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        match &self.nodo(nodo)?.contenido {
            Contenido::Simbolico(d) => {
                let n = d.len().min(destino.len());
                destino[..n].copy_from_slice(&d[..n]);
                Ok(d.len())
            }
            _ => Err(ErrorArchivos::ArgumentoInvalido),
        }
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        self.directorio(directorio)?;
        let padre = match &self.nodos[&directorio].contenido {
            Contenido::Directorio { padre, .. } => *padre,
            _ => return Err(ErrorArchivos::NoEsDirectorio),
        };
        let mut entregadas = 0u32;
        let mut p = posicion;
        if p == 0 {
            if !entrega(EntradaDirectorio { nodo: directorio, tipo: TipoNodo::Directorio, nombre: b"." }) {
                return Ok(LecturaDirectorio { siguiente: 0, termino: false, entregadas });
            }
            entregadas += 1;
            p = 1;
        }
        if p == 1 {
            if !entrega(EntradaDirectorio { nodo: padre, tipo: TipoNodo::Directorio, nombre: b".." }) {
                return Ok(LecturaDirectorio { siguiente: 1, termino: false, entregadas });
            }
            entregadas += 1;
            p = 2;
        }
        let desde = p - 2;
        let entradas = match &self.nodos[&directorio].contenido {
            Contenido::Directorio { entradas, .. } => entradas,
            _ => return Err(ErrorArchivos::NoEsDirectorio),
        };
        for (seq, (nombre, nodo)) in entradas.range(desde..) {
            let tipo = self.nodos.get(nodo).map(|m| m.tipo).unwrap_or(TipoNodo::Archivo);
            if !entrega(EntradaDirectorio { nodo: *nodo, tipo, nombre }) {
                return Ok(LecturaDirectorio { siguiente: seq + 2, termino: false, entregadas });
            }
            entregadas += 1;
            p = seq + 3;
        }
        Ok(LecturaDirectorio { siguiente: p, termino: true, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let sin_acceso = self.sin_acceso || self.solo_lectura;
        let hora = self.hora;
        let m = self.nodo_mut(nodo)?;
        match (&m.contenido, m.tipo) {
            (Contenido::Archivo { tamano, paginas }, _) => {
                if posicion >= *tamano || destino.is_empty() {
                    return Ok(0);
                }
                let n = (destino.len() as u64).min(*tamano - posicion) as usize;
                let mut hecho = 0usize;
                while hecho < n {
                    let pos = posicion + hecho as u64;
                    let pagina = pos / PAGINA as u64;
                    let dentro = (pos % PAGINA as u64) as usize;
                    let trozo = (PAGINA - dentro).min(n - hecho);
                    match paginas.get(&pagina) {
                        Some(p) => destino[hecho..hecho + trozo].copy_from_slice(&p[dentro..dentro + trozo]),
                        None => destino[hecho..hecho + trozo].fill(0),
                    }
                    hecho += trozo;
                }
                if !sin_acceso {
                    m.acceso = hora;
                }
                Ok(n)
            }
            (_, TipoNodo::Directorio) => Err(ErrorArchivos::EsDirectorio),
            _ => Err(ErrorArchivos::ArgumentoInvalido),
        }
    }

    fn datos_desde(&mut self, nodo: Nodo, desde: u64) -> Result<Option<(u64, u64)>, ErrorArchivos> {
        match &self.nodo_mut(nodo)?.contenido {
            Contenido::Archivo { tamano, paginas } => {
                let pagina = PAGINA as u64;
                let Some((&n, _)) = paginas.range(desde / pagina..).next() else { return Ok(None) };
                let a = (n * pagina).max(desde);
                Ok((a < *tamano).then(|| (a, ((n + 1) * pagina).min(*tamano))))
            }
            _ => Err(ErrorArchivos::ArgumentoInvalido),
        }
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        self.modificable()?;
        let hora = self.hora;
        let limite = self.limite_bytes;
        let mut usados = self.bytes_usados;
        let m = self.nodos.get_mut(&nodo).ok_or(ErrorArchivos::NodoInvalido)?;
        let (tamano, paginas) = match (&mut m.contenido, m.tipo) {
            (Contenido::Archivo { tamano, paginas }, _) => (tamano, paginas),
            (_, TipoNodo::Directorio) => return Err(ErrorArchivos::EsDirectorio),
            _ => return Err(ErrorArchivos::ArgumentoInvalido),
        };
        if origen.is_empty() {
            return Ok(0);
        }
        let fin = posicion.checked_add(origen.len() as u64).ok_or(ErrorArchivos::ArchivoGrande)?;
        if fin > i64::MAX as u64 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        let mut hecho = 0usize;
        while hecho < origen.len() {
            let pos = posicion + hecho as u64;
            let pagina = pos / PAGINA as u64;
            let dentro = (pos % PAGINA as u64) as usize;
            let trozo = (PAGINA - dentro).min(origen.len() - hecho);
            if !paginas.contains_key(&pagina) {
                if usados + PAGINA as u64 > limite {
                    break;
                }
                paginas.insert(pagina, pagina_en_ceros());
                usados += PAGINA as u64;
            }
            let p = paginas.get_mut(&pagina).expect("recién puesta");
            p[dentro..dentro + trozo].copy_from_slice(&origen[hecho..hecho + trozo]);
            hecho += trozo;
        }
        self.bytes_usados = usados;
        if hecho == 0 {
            return Err(ErrorArchivos::SinEspacio);
        }
        let nuevo_fin = posicion + hecho as u64;
        if nuevo_fin > *tamano {
            *tamano = nuevo_fin;
        }
        m.modificacion = hora;
        m.cambio = hora;
        Ok(hecho)
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos> {
        self.modificable()?;
        if tamano > i64::MAX as u64 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        self.truncar_archivo(nodo, tamano)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        self.modificable()?;
        self.nodo(nodo)?;
        for t in [cambios.acceso, cambios.modificacion, cambios.cambio, cambios.creacion].into_iter().flatten() {
            if !t.es_valido() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
        }
        if let Some(t) = cambios.tamano {
            if t > i64::MAX as u64 {
                return Err(ErrorArchivos::ArchivoGrande);
            }
            match self.nodo(nodo)?.tipo {
                TipoNodo::Archivo => {}
                TipoNodo::Directorio => return Err(ErrorArchivos::EsDirectorio),
                _ => return Err(ErrorArchivos::ArgumentoInvalido),
            }
        }
        let hora = self.hora;
        if let Some(t) = cambios.tamano {
            self.truncar_archivo(nodo, t)?;
        }
        let m = self.nodo_mut(nodo)?;
        if let Some(p) = cambios.permisos {
            m.permisos = Permisos::desde_bits(p.bits());
        }
        if let Some(d) = cambios.dueno {
            m.dueno = d;
        }
        if let Some(g) = cambios.grupo {
            m.grupo = g;
        }
        if let Some(t) = cambios.acceso {
            m.acceso = t;
        }
        if let Some(t) = cambios.modificacion {
            m.modificacion = t;
        }
        if let Some(t) = cambios.creacion {
            m.creacion = t;
        }
        m.cambio = cambios.cambio.unwrap_or(hora);
        self.atributos_de(nodo)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        self.modificable()?;
        self.directorio(directorio)?;
        comprobar_nombre(nombre)?;
        if nuevo.tipo == TipoNodo::EnlaceSimbolico {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if nuevo.tipo.es_aparato() != nuevo.aparato.is_some() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if self.buscar_en(directorio, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let contenido = match nuevo.tipo {
            TipoNodo::Archivo => Contenido::Archivo { tamano: 0, paginas: BTreeMap::new() },
            TipoNodo::Directorio => {
                if self.nodo(directorio)?.enlaces >= MAX_ENLACES {
                    return Err(ErrorArchivos::DemasiadosEnlaces);
                }
                Contenido::Directorio {
                    padre: directorio,
                    siguiente: 0,
                    entradas: BTreeMap::new(),
                    indice: BTreeMap::new(),
                }
            }
            _ => Contenido::Nada,
        };
        let n = self.nuevo_nodo(nuevo.tipo, nuevo.permisos, nuevo.dueno, nuevo.grupo, contenido);
        if let Some(m) = self.nodos.get_mut(&n) {
            m.aparato = nuevo.aparato;
            if nuevo.tipo == TipoNodo::Directorio {
                m.enlaces = 2;
            }
        }
        self.insertar_entrada(directorio, nombre, n);
        if nuevo.tipo == TipoNodo::Directorio {
            self.nodo_mut(directorio)?.enlaces += 1;
        }
        Ok(n)
    }

    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        dueno: u32,
        grupo: u32,
    ) -> Result<Nodo, ErrorArchivos> {
        self.modificable()?;
        self.directorio(directorio)?;
        comprobar_nombre(nombre)?;
        if destino.is_empty() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if destino.len() > MAX_ENLACE_SIMBOLICO {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        if self.buscar_en(directorio, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        if self.bytes_usados + destino.len() as u64 > self.limite_bytes {
            return Err(ErrorArchivos::SinEspacio);
        }
        let n = self.nuevo_nodo(TipoNodo::EnlaceSimbolico, Permisos::RWX, dueno, grupo, Contenido::Simbolico(destino.to_vec()));
        self.bytes_usados += destino.len() as u64;
        self.insertar_entrada(directorio, nombre, n);
        Ok(n)
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.modificable()?;
        self.directorio(directorio)?;
        comprobar_nombre(nombre)?;
        let m = self.nodo(nodo)?;
        if m.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if m.enlaces >= MAX_ENLACES {
            return Err(ErrorArchivos::DemasiadosEnlaces);
        }
        if self.buscar_en(directorio, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let hora = self.hora;
        let m = self.nodo_mut(nodo)?;
        m.enlaces += 1;
        m.cambio = hora;
        self.insertar_entrada(directorio, nombre, nodo);
        Ok(())
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.modificable()?;
        self.directorio(directorio)?;
        comprobar_nombre(nombre)?;
        let n = self.buscar_en(directorio, nombre)?.ok_or(ErrorArchivos::NoExiste)?;
        if self.nodo(n)?.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio);
        }
        self.quitar_entrada(directorio, nombre);
        Ok(self.desenlace_de(n, false))
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.modificable()?;
        self.directorio(directorio)?;
        comprobar_nombre(nombre)?;
        let n = self.buscar_en(directorio, nombre)?.ok_or(ErrorArchivos::NoExiste)?;
        match &self.nodo(n)?.contenido {
            Contenido::Directorio { entradas, .. } => {
                if !entradas.is_empty() {
                    return Err(ErrorArchivos::DirectorioNoVacio);
                }
            }
            _ => return Err(ErrorArchivos::NoEsDirectorio),
        }
        self.quitar_entrada(directorio, nombre);
        let d = self.nodo_mut(directorio)?;
        d.enlaces = d.enlaces.saturating_sub(1);
        Ok(self.desenlace_de(n, true))
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> Result<Option<Desenlace>, ErrorArchivos> {
        self.modificable()?;
        self.directorio(directorio_origen)?;
        self.directorio(directorio_destino)?;
        comprobar_nombre(nombre_origen)?;
        comprobar_nombre(nombre_destino)?;
        let origen = self.buscar_en(directorio_origen, nombre_origen)?.ok_or(ErrorArchivos::NoExiste)?;
        let destino = self.buscar_en(directorio_destino, nombre_destino)?;
        if directorio_origen == directorio_destino && nombre_origen == nombre_destino {
            return Ok(None);
        }
        if destino == Some(origen) {
            // Dos nombres del mismo nodo: no hace nada.
            return Ok(None);
        }
        let origen_es_dir = self.nodo(origen)?.tipo == TipoNodo::Directorio;
        if let Some(d) = destino {
            let destino_es_dir = self.nodo(d)?.tipo == TipoNodo::Directorio;
            match (origen_es_dir, destino_es_dir) {
                (true, false) => return Err(ErrorArchivos::NoEsDirectorio),
                (false, true) => return Err(ErrorArchivos::EsDirectorio),
                (true, true) => {
                    if let Contenido::Directorio { entradas, .. } = &self.nodo(d)?.contenido {
                        if !entradas.is_empty() {
                            return Err(ErrorArchivos::DirectorioNoVacio);
                        }
                    }
                }
                (false, false) => {}
            }
        }
        if origen_es_dir {
            // No se puede meter un directorio dentro de sí ni de sus
            // descendientes: se sube desde el destino hasta la raíz.
            let mut actual = directorio_destino;
            loop {
                if actual == origen {
                    return Err(ErrorArchivos::ArgumentoInvalido);
                }
                let padre = match &self.nodo(actual)?.contenido {
                    Contenido::Directorio { padre, .. } => *padre,
                    _ => break,
                };
                if padre == actual {
                    break;
                }
                actual = padre;
            }
            if directorio_origen != directorio_destino && self.nodo(directorio_destino)?.enlaces >= MAX_ENLACES {
                return Err(ErrorArchivos::DemasiadosEnlaces);
            }
        }
        let mut reemplazado = None;
        if let Some(d) = destino {
            self.quitar_entrada(directorio_destino, nombre_destino);
            let era_dir = self.nodo(d)?.tipo == TipoNodo::Directorio;
            if era_dir {
                let p = self.nodo_mut(directorio_destino)?;
                p.enlaces = p.enlaces.saturating_sub(1);
            }
            reemplazado = Some(self.desenlace_de(d, era_dir));
        }
        self.quitar_entrada(directorio_origen, nombre_origen);
        self.insertar_entrada(directorio_destino, nombre_destino, origen);
        let hora = self.hora;
        if origen_es_dir && directorio_origen != directorio_destino {
            if let Contenido::Directorio { padre, .. } = &mut self.nodo_mut(origen)?.contenido {
                *padre = directorio_destino;
            }
            let o = self.nodo_mut(directorio_origen)?;
            o.enlaces = o.enlaces.saturating_sub(1);
            self.nodo_mut(directorio_destino)?.enlaces += 1;
        }
        self.nodo_mut(origen)?.cambio = hora;
        Ok(reemplazado)
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        let m = self.nodo(nodo)?;
        if m.enlaces != 0 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let bytes = MemFs::bytes_de(m);
        self.nodos.remove(&nodo);
        self.bytes_usados -= bytes;
        Ok(())
    }

    fn listar_extendidos(&mut self, nodo: Nodo, entrega: &mut dyn FnMut(&[u8])) -> Result<(), ErrorArchivos> {
        for nombre in self.nodo(nodo)?.extendidos.keys() {
            entrega(nombre);
        }
        Ok(())
    }

    fn leer_extendido(&mut self, nodo: Nodo, nombre: &[u8], destino: &mut [u8]) -> Result<Option<usize>, ErrorArchivos> {
        Ok(self.nodo(nodo)?.extendidos.get(nombre).map(|v| {
            let cabe = v.len().min(destino.len());
            destino[..cabe].copy_from_slice(&v[..cabe]);
            v.len()
        }))
    }

    fn fijar_extendido(&mut self, nodo: Nodo, nombre: &[u8], valor: Option<&[u8]>) -> Result<(), ErrorArchivos> {
        self.modificable()?;
        let hora = self.hora;
        let m = self.nodo_mut(nodo)?;
        match valor {
            Some(v) => {
                let otros: usize = m.extendidos.iter().filter(|(n, _)| n.as_slice() != nombre).map(|(n, v)| n.len() + v.len()).sum();
                if otros + nombre.len() + v.len() > MAX_EXTENDIDOS {
                    return Err(ErrorArchivos::SinEspacio);
                }
                m.extendidos.insert(nombre.to_vec(), v.to_vec());
            }
            None => {
                m.extendidos.remove(nombre).ok_or(ErrorArchivos::NoExiste)?;
            }
        }
        m.cambio = hora;
        Ok(())
    }
}
