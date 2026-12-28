//! Las carpetas compartidas (`VBoxSharedFolders`). El servicio trabaja con
//! rutas, así que cada nodo es la ruta que tiene dentro de la carpeta; las
//! cadenas van en UTF-8 y con `/`. La carpeta se monta en el anfitrión al
//! primer uso y otra vez si los clientes se pierden.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun::archivos::{
    Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, InfoVolumen, LecturaDirectorio,
    MAX_ENLACE_SIMBOLICO, Nodo, NodoNuevo, Permisos, SistemaArchivos, Tiempo, TipoNodo,
};
use controlador::Fallo;

use crate::hgcm::{Hgcm, P, Respuesta};

/// `SHFL_FN_*`.
const CONSULTAR_CARPETAS: u32 = 1;
const NOMBRE_DE_CARPETA: u32 = 2;
const CREAR: u32 = 3;
const CERRAR: u32 = 4;
const LEER: u32 = 5;
const ESCRIBIR: u32 = 6;
const LISTAR: u32 = 8;
const INFORMACION: u32 = 9;
const QUITAR: u32 = 11;
const DESMONTAR: u32 = 13;
const RENOMBRAR: u32 = 14;
const USAR_UTF8: u32 = 16;
const MONTAR: u32 = 17;
const LEER_ENLACE: u32 = 18;
const ENLACE_SIMBOLICO: u32 = 19;
const USAR_ENLACES: u32 = 20;
const DATOS_DE_CARPETA: u32 = 21;

/// `SHFL_CF_*`.
const SOLO_MIRAR: u32 = 0x0000_0001;
const ES_DIRECTORIO: u32 = 0x0000_0004;
const FALLA_SI_EXISTE: u32 = 0x0000_0010;
const FALLA_SI_NO_EXISTE: u32 = 0x0000_0100;
const PARA_LEER: u32 = 0x0000_1000;
const PARA_ESCRIBIR: u32 = 0x0000_2000;
const PARA_ATRIBUTOS: u32 = 0x0002_0000;
/// `SHFLCREATERESULT`.
const CAMINO_NO_ESTA: u32 = 1;
const ARCHIVO_NO_ESTA: u32 = 2;
const YA_ESTA: u32 = 3;

const QUITAR_ARCHIVO: u32 = 1;
const QUITAR_DIRECTORIO: u32 = 2;
const QUITAR_ENLACE: u32 = 4;
const RENOMBRAR_ARCHIVO: u32 = 1;
const RENOMBRAR_DIRECTORIO: u32 = 2;
const REEMPLAZANDO: u32 = 4;
const PONER: u32 = 1;
const TAMANO: u32 = 4;
const ARCHIVO: u32 = 8;
const VOLUMEN: u32 = 0x10;
const ESCRIBIBLE: u64 = 1;
const PEDIR_CAMINOS: u64 = 1 << 1;
const BORRADA: u32 = 2;
/// `VERR_NO_MORE_FILES`.
const NO_HAY_MAS: i32 = -201;

/// `SHFLFSOBJINFO` y `SHFLCREATEPARMS`.
const INFO: usize = 92;
const CREACION: usize = 108;
const NIL: u64 = u64::MAX;
const TROZO: usize = 64 * 1024;
const MAX_RUTA: usize = 4096;
const MAX_CARPETAS: usize = 64;
const MAX_ENTRADAS: usize = 65536;
const ABIERTOS: usize = 16;
const RAIZ: Nodo = 1;

const S_IFMT: u32 = 0o170000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;
const S_IFDIR: u32 = 0o040000;

fn roto(texto: &'static str) -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto, numero: 0 }
}

/// Los códigos de VirtualBox como errores de archivos.
fn traducir(codigo: i32) -> ErrorArchivos {
    match codigo {
        -102 | -103 => ErrorArchivos::NoExiste,
        -105 => ErrorArchivos::YaExiste,
        -38 => ErrorArchivos::SinPermiso,
        -125 => ErrorArchivos::DirectorioNoVacio,
        -126 => ErrorArchivos::NoEsDirectorio,
        -127 => ErrorArchivos::EsDirectorio,
        -152 => ErrorArchivos::SinEspacio,
        -113 => ErrorArchivos::SoloLectura,
        -120 => ErrorArchivos::NombreLargo,
        -104 => ErrorArchivos::NombreInvalido,
        -114 => ErrorArchivos::Ocupado,
        -37 => ErrorArchivos::NoSoportado,
        -2 => ErrorArchivos::ArgumentoInvalido,
        c => ErrorArchivos::Corrupto { texto: "VirtualBox: la carpeta compartida dio un error", numero: c.unsigned_abs().into() },
    }
}

/// Una `SHFLSTRING` con `bytes`.
fn cadena(bytes: &[u8]) -> Vec<u8> {
    let largo = bytes.len().min(u16::MAX as usize - 1);
    let mut v = Vec::with_capacity(largo + 5);
    v.extend_from_slice(&(largo as u16 + 1).to_le_bytes());
    v.extend_from_slice(&(largo as u16).to_le_bytes());
    v.extend_from_slice(bytes.get(..largo).unwrap_or_default());
    v.push(0);
    v
}

/// Un lugar de `cabe` bytes para que el anfitrión deje una `SHFLSTRING`.
fn lugar(cabe: u16) -> Vec<u8> {
    let mut v = alloc::vec![0u8; 4 + usize::from(cabe)];
    if let Some(d) = v.get_mut(..2) {
        d.copy_from_slice(&cabe.to_le_bytes());
    }
    v
}

fn texto_de(s: &[u8]) -> Option<&str> {
    let largo = usize::from(u16::from_le_bytes([*s.get(2)?, *s.get(3)?]));
    core::str::from_utf8(s.get(4..4 + largo)?).ok()
}

fn u16_en(d: &[u8], en: usize) -> u16 {
    d.get(en..en + 2).and_then(|b| b.try_into().ok()).map_or(0, u16::from_le_bytes)
}

fn u32_en(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn u64_en(d: &[u8], en: usize) -> u64 {
    d.get(en..en + 8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes)
}

fn poner(d: &mut [u8], en: usize, v: &[u8]) {
    if let Some(t) = d.get_mut(en..en + v.len()) {
        t.copy_from_slice(v);
    }
}

fn tiempo(nanos: u64) -> Tiempo {
    let n = nanos as i64;
    Tiempo { segundos: n.div_euclid(1_000_000_000), nanosegundos: n.rem_euclid(1_000_000_000) as u32 }
}

fn a_nanos(t: Tiempo) -> u64 {
    t.segundos.saturating_mul(1_000_000_000).saturating_add(i64::from(t.nanosegundos)) as u64
}

fn tipo_de(modo: u32) -> TipoNodo {
    match modo & S_IFMT {
        S_IFDIR => TipoNodo::Directorio,
        S_IFLNK => TipoNodo::EnlaceSimbolico,
        _ => TipoNodo::Archivo,
    }
}

/// Una `SHFLFSOBJINFO` como atributos.
fn atributos_de(info: &[u8], nodo: Nodo) -> Atributos {
    let modo = u32_en(info, 48);
    Atributos {
        nodo,
        tipo: tipo_de(modo),
        permisos: Permisos::desde_bits((modo & 0o7777) as u16),
        dueno: 0,
        grupo: 0,
        tamano: u64_en(info, 0),
        enlaces: 1,
        bloques: u64_en(info, 8).div_ceil(512),
        aparato: None,
        acceso: tiempo(u64_en(info, 16)),
        modificacion: tiempo(u64_en(info, 24)),
        cambio: tiempo(u64_en(info, 32)),
        creacion: tiempo(u64_en(info, 40)),
    }
}

/// Una carpeta que comparte el anfitrión.
pub struct Compartida {
    pub nombre: String,
    pub solo_lectura: bool,
}

/// El cliente del servicio, que comparten el módulo y las carpetas abiertas.
pub struct Servicio {
    h: Hgcm,
    cliente: Mutex<Option<(u32, u32)>>,
}

impl Servicio {
    pub fn nuevo(h: Hgcm) -> Servicio {
        Servicio { h, cliente: Mutex::new(None) }
    }

    /// El cliente que vale ahora, con la época en que se conectó.
    fn cliente(&self) -> Result<(u32, u32), Fallo> {
        let mut c = self.cliente.tomar();
        let epoca = self.h.epoca();
        if let Some((e, n)) = *c
            && e == epoca
        {
            return Ok((e, n));
        }
        let n = self.h.conectar("VBoxSharedFolders")?;
        self.h.llamar(n, USAR_UTF8, &[])?.bien("usar UTF-8 en las carpetas")?;
        // Sin esto los enlaces simbólicos se ven como su destino.
        let _ = self.h.llamar(n, USAR_ENLACES, &[])?;
        *c = Some((epoca, n));
        Ok((epoca, n))
    }

    /// Las carpetas, con el número de cada una.
    fn consultar(&self) -> Result<Vec<(u32, String)>, Fallo> {
        let (_, c) = self.cliente()?;
        let r = self
            .h
            .llamar(c, CONSULTAR_CARPETAS, &[P::E32(0), P::E32(MAX_CARPETAS as u32), P::Sale(MAX_CARPETAS * 8)])?
            .bien("ver las carpetas compartidas")?;
        let cuantas = (r.e32(1) as usize).min(MAX_CARPETAS);
        let mut v = Vec::new();
        for i in 0..cuantas {
            let (estado, numero) = (u32_en(r.datos(2), i * 8), u32_en(r.datos(2), i * 8 + 4));
            if estado == BORRADA {
                continue;
            }
            let pide = lugar(512);
            let r = self
                .h
                .llamar(c, NOMBRE_DE_CARPETA, &[P::E32(numero), P::Ambos(&pide)])?
                .bien("saber el nombre de una carpeta")?;
            if let Some(n) = texto_de(r.datos(1)) {
                v.push((numero, String::from(n)));
            }
        }
        Ok(v)
    }

    pub fn carpetas(&self) -> Result<Vec<Compartida>, Fallo> {
        let lista = self.consultar()?;
        let (_, c) = self.cliente()?;
        let mut v = Vec::new();
        for (numero, nombre) in lista {
            let (a, b) = (lugar(512), lugar(520));
            // Los anfitriones viejos no lo saben decir: se intenta escribir.
            let solo_lectura = self
                .h
                .llamar(c, DATOS_DE_CARPETA, &[P::E32(numero), P::Ambos(&a), P::Ambos(&b), P::E64(PEDIR_CAMINOS), P::E32(0)])
                .is_ok_and(|r| r.resultado >= 0 && r.e64(3) & ESCRIBIBLE == 0);
            v.push(Compartida { nombre, solo_lectura });
        }
        Ok(v)
    }
}

struct Abierto {
    ruta: String,
    manija: u64,
    escribe: bool,
}

pub struct SistemaShfl {
    servicio: Arc<Servicio>,
    nombre: String,
    solo_lectura: bool,
    /// Época, cliente y número de la carpeta montada en el anfitrión.
    montada: Option<(u32, u32, u32)>,
    rutas: BTreeMap<Nodo, String>,
    nodos: BTreeMap<String, Nodo>,
    siguiente: Nodo,
    abiertos: Vec<Abierto>,
    /// El último directorio leído, para seguir por donde iba.
    lista: Option<(Nodo, Vec<(String, TipoNodo)>)>,
}

impl SistemaShfl {
    pub fn nuevo(servicio: Arc<Servicio>, nombre: &str, solo_lectura: bool) -> Result<SistemaShfl, Fallo> {
        let mut s = SistemaShfl {
            servicio,
            nombre: String::from(nombre),
            solo_lectura,
            montada: None,
            rutas: BTreeMap::from([(RAIZ, String::new())]),
            nodos: BTreeMap::from([(String::new(), RAIZ)]),
            siguiente: RAIZ + 1,
            abiertos: Vec::new(),
            lista: None,
        };
        s.montar().map_err(|e| Fallo::protocolo(format!("no se pudo montar «{}»: {}", s.nombre, e)))?;
        Ok(s)
    }

    /// El cliente y el número de la carpeta, montándola si hace falta.
    fn montar(&mut self) -> Result<(u32, u32), ErrorArchivos> {
        let h = &self.servicio.h;
        if let Some((e, c, n)) = self.montada
            && e == h.epoca()
        {
            return Ok((c, n));
        }
        self.abiertos.clear();
        let fallo = |_| roto("VirtualBox: no se pudo llegar a las carpetas compartidas");
        let (epoca, c) = self.servicio.cliente().map_err(fallo)?;
        let nombre = cadena(self.nombre.as_bytes());
        let r = h
            .llamar(c, MONTAR, &[P::Entra(&nombre), P::E32(0), P::E32(u32::from(b'/')), P::E32(1)])
            .map_err(fallo)?;
        if r.resultado < 0 {
            return Err(traducir(r.resultado));
        }
        let n = r.e32(1);
        self.montada = Some((epoca, c, n));
        Ok((c, n))
    }

    /// Una llamada sobre la carpeta: su número va primero.
    fn pedir(&mut self, funcion: u32, resto: &[P<'_>]) -> Result<Respuesta, ErrorArchivos> {
        let (c, n) = self.montar()?;
        let mut p = alloc::vec![P::E32(n)];
        p.extend_from_slice(resto);
        let r = self
            .servicio
            .h
            .llamar(c, funcion, &p)
            .map_err(|_| roto("VirtualBox: la carpeta compartida no contesta"))?;
        if r.resultado < 0 {
            return Err(traducir(r.resultado));
        }
        Ok(r)
    }

    fn ruta(&self, nodo: Nodo) -> Result<&str, ErrorArchivos> {
        self.rutas.get(&nodo).map(String::as_str).ok_or(ErrorArchivos::NodoInvalido)
    }

    /// La ruta de `nombre` dentro de `directorio`, comprobada.
    fn hijo(&self, directorio: Nodo, nombre: &[u8]) -> Result<String, ErrorArchivos> {
        let nombre = core::str::from_utf8(nombre).map_err(|_| ErrorArchivos::NombreInvalido)?;
        if nombre.is_empty() || nombre == "." || nombre == ".." || nombre.contains(['/', '\0', '\\']) {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let d = self.ruta(directorio)?;
        let r = if d.is_empty() { String::from(nombre) } else { format!("{}/{}", d, nombre) };
        if r.len() > MAX_RUTA {
            return Err(ErrorArchivos::NombreLargo);
        }
        Ok(r)
    }

    /// Como la quiere el anfitrión, desde la raíz.
    fn del_anfitrion(ruta: &str) -> Vec<u8> {
        cadena(format!("/{}", ruta).as_bytes())
    }

    fn anotar(&mut self, ruta: &str) -> Nodo {
        if let Some(&n) = self.nodos.get(ruta) {
            return n;
        }
        let n = self.siguiente;
        self.siguiente += 1;
        self.nodos.insert(String::from(ruta), n);
        self.rutas.insert(n, String::from(ruta));
        n
    }

    fn quitar_nombre(&mut self, ruta: &str) {
        if let Some(n) = self.nodos.remove(ruta) {
            self.rutas.remove(&n);
        }
        self.lista = None;
    }

    /// Abre (o crea) `ruta`: la respuesta con su manija, su resultado y sus datos.
    fn crear_en(&mut self, ruta: &str, banderas: u32, modo: u32) -> Result<(u64, u32, Vec<u8>), ErrorArchivos> {
        let camino = Self::del_anfitrion(ruta);
        let mut datos = [0u8; CREACION];
        poner(&mut datos, 12, &banderas.to_le_bytes());
        poner(&mut datos, 16 + 48, &modo.to_le_bytes());
        // Sin atributos adicionales (`SHFLFSOBJATTRADD_NOTHING`).
        poner(&mut datos, 16 + 52, &1u32.to_le_bytes());
        let r = self.pedir(CREAR, &[P::Entra(&camino), P::Ambos(&datos)])?;
        let d = r.datos(2);
        if d.len() < CREACION {
            return Err(roto("VirtualBox: contestó corto al abrir"));
        }
        Ok((u64_en(d, 0), u32_en(d, 8), d.get(16..16 + INFO).unwrap_or_default().to_vec()))
    }

    fn mirar(&mut self, ruta: &str) -> Result<Vec<u8>, ErrorArchivos> {
        let (_, resultado, info) = self.crear_en(ruta, SOLO_MIRAR | FALLA_SI_NO_EXISTE, 0)?;
        match resultado {
            YA_ESTA => Ok(info),
            _ => Err(ErrorArchivos::NoExiste),
        }
    }

    fn cerrar(&mut self, manija: u64) {
        // Si no se puede, el anfitrión la cierra con el cliente.
        let _ = self.pedir(CERRAR, &[P::E64(manija)]);
    }

    fn abrir_existente(&mut self, ruta: &str, banderas: u32) -> Result<u64, ErrorArchivos> {
        let (manija, resultado, _) = self.crear_en(ruta, banderas | FALLA_SI_NO_EXISTE, 0)?;
        if manija != NIL {
            return Ok(manija);
        }
        Err(match resultado {
            CAMINO_NO_ESTA | ARCHIVO_NO_ESTA => ErrorArchivos::NoExiste,
            _ => ErrorArchivos::SinPermiso,
        })
    }

    /// El archivo abierto en el anfitrión con que se lee o se escribe `ruta`.
    fn abrir(&mut self, ruta: &str, escribir: bool) -> Result<u64, ErrorArchivos> {
        self.montar()?;
        if let Some(a) = self.abiertos.iter().find(|a| a.ruta == ruta && (a.escribe || !escribir)) {
            return Ok(a.manija);
        }
        if escribir && self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        let primero = if self.solo_lectura { PARA_LEER } else { PARA_LEER | PARA_ESCRIBIR };
        let (manija, escribe) = match self.abrir_existente(ruta, primero) {
            Ok(m) => (m, !self.solo_lectura),
            Err(_) if !escribir => (self.abrir_existente(ruta, PARA_LEER)?, false),
            Err(e) => return Err(e),
        };
        if self.abiertos.len() >= ABIERTOS {
            let viejo = self.abiertos.remove(0);
            self.cerrar(viejo.manija);
        }
        self.abiertos.push(Abierto { ruta: String::from(ruta), manija, escribe });
        Ok(manija)
    }

    /// Cierra lo abierto en `ruta`: un anfitrión Windows no borra ni mueve lo
    /// que está abierto.
    fn soltar_ruta(&mut self, ruta: &str) {
        while let Some(i) = self.abiertos.iter().position(|a| a.ruta == ruta) {
            let a = self.abiertos.remove(i);
            self.cerrar(a.manija);
        }
    }

    fn informar(&mut self, manija: u64, banderas: u32, datos: &[u8]) -> Result<Vec<u8>, ErrorArchivos> {
        let r = self.pedir(INFORMACION, &[P::E64(manija), P::E32(banderas), P::E32(datos.len() as u32), P::Ambos(datos)])?;
        Ok(r.datos(4).to_vec())
    }

    fn escribible(&self) -> Result<(), ErrorArchivos> {
        if self.solo_lectura { Err(ErrorArchivos::SoloLectura) } else { Ok(()) }
    }

    fn quitar(&mut self, directorio: Nodo, nombre: &[u8], es_directorio: bool) -> Result<Desenlace, ErrorArchivos> {
        self.escribible()?;
        let ruta = self.hijo(directorio, nombre)?;
        let tipo = tipo_de(u32_en(&self.mirar(&ruta)?, 48));
        match (es_directorio, tipo) {
            (true, TipoNodo::Directorio) => {}
            (true, _) => return Err(ErrorArchivos::NoEsDirectorio),
            (false, TipoNodo::Directorio) => return Err(ErrorArchivos::EsDirectorio),
            (false, _) => {}
        }
        let banderas = match tipo {
            TipoNodo::Directorio => QUITAR_DIRECTORIO,
            TipoNodo::EnlaceSimbolico => QUITAR_ARCHIVO | QUITAR_ENLACE,
            _ => QUITAR_ARCHIVO,
        };
        self.soltar_ruta(&ruta);
        let camino = Self::del_anfitrion(&ruta);
        self.pedir(QUITAR, &[P::Entra(&camino), P::E32(banderas)])?;
        let nodo = self.anotar(&ruta);
        self.quitar_nombre(&ruta);
        Ok(Desenlace { nodo, enlaces_restantes: 0 })
    }

    /// Lee el directorio entero.
    fn listar(&mut self, ruta: &str) -> Result<Vec<(String, TipoNodo)>, ErrorArchivos> {
        let manija = self.abrir_existente(ruta, ES_DIRECTORIO | PARA_LEER)?;
        let mut entradas = Vec::new();
        let resultado = loop {
            let r = self.pedir(
                LISTAR,
                &[P::E64(manija), P::E32(0), P::E32(TROZO as u32), P::Entra(&[]), P::Sale(TROZO), P::E32(0), P::E32(0)],
            );
            // No hay más: es el final, no un error.
            let r = match r {
                Ok(r) => r,
                Err(e) if e == traducir(NO_HAY_MAS) => break Ok(()),
                Err(e) => break Err(e),
            };
            let (usado, cuantas, d) = (r.e32(3) as usize, r.e32(7), r.datos(5));
            let d = d.get(..usado.min(d.len())).unwrap_or_default();
            let mut en = 0;
            for _ in 0..cuantas {
                let cabe = usize::from(u16_en(d, en + 122));
                let largo = usize::from(u16_en(d, en + 124));
                let Some(nombre) = d.get(en + 126..en + 126 + largo) else { break };
                if let Ok(n) = core::str::from_utf8(nombre)
                    && n != "."
                    && n != ".."
                    && !n.is_empty()
                    && !n.contains('/')
                {
                    entradas.push((String::from(n), tipo_de(u32_en(d, en + 48))));
                }
                en += 126 + cabe;
            }
            if cuantas == 0 {
                break Ok(());
            }
            if entradas.len() > MAX_ENTRADAS {
                break Err(roto("VirtualBox: un directorio con demasiadas entradas"));
            }
        };
        self.cerrar(manija);
        resultado.map(|()| entradas)
    }
}

impl Drop for SistemaShfl {
    fn drop(&mut self) {
        if self.montada.is_some_and(|(e, _, _)| e == self.servicio.h.epoca()) {
            for a in core::mem::take(&mut self.abiertos) {
                self.cerrar(a.manija);
            }
            let _ = self.pedir(DESMONTAR, &[]);
        }
    }
}

impl SistemaArchivos for SistemaShfl {
    fn raiz(&self) -> Nodo {
        RAIZ
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades(
            Capacidades::ENLACES_SIMBOLICOS.0
                | Capacidades::PERMISOS.0
                | Capacidades::MAYUSCULAS.0
                | Capacidades::PRESERVA_MAYUSCULAS.0
                | Capacidades::TIEMPO_ACCESO.0
                | Capacidades::TIEMPOS_FINOS.0,
        )
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let manija = self.abrir_existente("", ES_DIRECTORIO | PARA_LEER)?;
        let d = self.informar(manija, VOLUMEN, &[0u8; 40]);
        self.cerrar(manija);
        let d = d?;
        let bloque = u32_en(&d, 16).max(512);
        let libres = u64_en(&d, 8) / u64::from(bloque);
        Ok(InfoVolumen {
            formato: "vboxsf",
            tamano_bloque: bloque,
            bloques_totales: u64_en(&d, 0) / u64::from(bloque),
            bloques_libres: libres,
            bloques_disponibles: libres,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: u32_en(&d, 28).clamp(1, 1024),
            tamano_maximo_archivo: i64::MAX as u64,
            solo_lectura: self.solo_lectura,
            identificador: None,
            etiqueta: None,
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, _ahora: Tiempo) {}

    /// Cada escritura ya está en el anfitrión.
    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        Ok(())
    }

    fn asegurar(&mut self, _nodo: Nodo) -> Result<(), ErrorArchivos> {
        Ok(())
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        match nombre {
            b"." => Ok(directorio),
            b".." => {
                let ruta = self.ruta(directorio)?;
                let padre = String::from(ruta.rsplit_once('/').map_or("", |p| p.0));
                Ok(self.anotar(&padre))
            }
            _ => {
                let ruta = self.hijo(directorio, nombre)?;
                self.mirar(&ruta)?;
                Ok(self.anotar(&ruta))
            }
        }
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        let ruta = String::from(self.ruta(nodo)?);
        let info = self.mirar(&ruta)?;
        Ok(atributos_de(&info, nodo))
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let camino = Self::del_anfitrion(self.ruta(nodo)?);
        let r = self.pedir(LEER_ENLACE, &[P::Entra(&camino), P::Sale(MAX_RUTA)])?;
        let d = r.datos(2);
        let texto = d.split(|&b| b == 0).next().unwrap_or_default();
        for (a, b) in destino.iter_mut().zip(texto) {
            *a = *b;
        }
        Ok(texto.len())
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let ruta = String::from(self.ruta(directorio)?);
        let entradas = match self.lista.take() {
            Some((n, e)) if n == directorio && posicion > 0 => e,
            _ => self.listar(&ruta)?,
        };
        let mut posicion = posicion;
        let mut entregadas = 0;
        let mut termino = false;
        loop {
            let (nodo, tipo, nombre): (Nodo, TipoNodo, &[u8]) = match posicion {
                0 => (directorio, TipoNodo::Directorio, b"."),
                1 => {
                    let padre = String::from(ruta.rsplit_once('/').map_or("", |p| p.0));
                    (self.anotar(&padre), TipoNodo::Directorio, b"..")
                }
                n => {
                    let Some((nombre, tipo)) = usize::try_from(n - 2).ok().and_then(|i| entradas.get(i)) else {
                        termino = true;
                        break;
                    };
                    let hijo = if ruta.is_empty() { nombre.clone() } else { format!("{}/{}", ruta, nombre) };
                    (self.anotar(&hijo), *tipo, nombre.as_bytes())
                }
            };
            if !entrega(EntradaDirectorio { nodo, tipo, nombre }) {
                break;
            }
            entregadas += 1;
            posicion += 1;
        }
        self.lista = Some((directorio, entradas));
        Ok(LecturaDirectorio { siguiente: posicion, termino, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let ruta = String::from(self.ruta(nodo)?);
        let manija = self.abrir(&ruta, false)?;
        let mut hecho = 0;
        for trozo in destino.chunks_mut(TROZO) {
            let pide = trozo.len() as u32;
            let en = posicion.saturating_add(hecho as u64);
            let r = match self.pedir(LEER, &[P::E64(manija), P::E64(en), P::E32(pide), P::Sale(trozo.len())]) {
                Ok(r) => r,
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            let d = r.datos(4);
            let n = (r.e32(3) as usize).min(d.len()).min(trozo.len());
            for (a, b) in trozo.iter_mut().zip(d.iter().take(n)) {
                *a = *b;
            }
            hecho += n;
            if n < trozo.len() {
                break;
            }
        }
        Ok(hecho)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        let ruta = String::from(self.ruta(nodo)?);
        let manija = self.abrir(&ruta, true)?;
        let mut hecho = 0;
        for trozo in origen.chunks(TROZO) {
            let en = posicion.saturating_add(hecho as u64);
            let pide = trozo.len() as u32;
            let n = match self.pedir(ESCRIBIR, &[P::E64(manija), P::E64(en), P::E32(pide), P::Entra(trozo)]) {
                Ok(r) => (r.e32(3) as usize).min(trozo.len()),
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            hecho += n;
            if n < trozo.len() {
                break;
            }
        }
        Ok(hecho)
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos> {
        let ruta = String::from(self.ruta(nodo)?);
        let manija = self.abrir(&ruta, true)?;
        let mut info = [0u8; INFO];
        poner(&mut info, 0, &tamano.to_le_bytes());
        self.informar(manija, PONER | TAMANO, &info).map(drop)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        self.escribible()?;
        if cambios.creacion.is_some() || cambios.dueno.is_some_and(|d| d != 0) || cambios.grupo.is_some_and(|g| g != 0) {
            return Err(ErrorArchivos::NoSoportado);
        }
        if let Some(t) = cambios.tamano {
            self.truncar(nodo, t)?;
        }
        let tiempos = [cambios.acceso, cambios.modificacion, cambios.cambio];
        if cambios.permisos.is_some() || tiempos.iter().any(Option::is_some) {
            let ruta = String::from(self.ruta(nodo)?);
            let ahora = self.mirar(&ruta)?;
            let tipo = u32_en(&ahora, 48) & S_IFMT;
            let banderas = if tipo == S_IFDIR { PARA_ATRIBUTOS | ES_DIRECTORIO } else { PARA_ATRIBUTOS };
            let manija = self.abrir_existente(&ruta, banderas)?;
            let mut info = [0u8; INFO];
            // En cero, el anfitrión no toca ese dato.
            for (en, t) in [16, 24, 32].into_iter().zip(tiempos) {
                poner(&mut info, en, &t.map_or(0, a_nanos).to_le_bytes());
            }
            // El anfitrión solo cambia el modo de los archivos.
            if let Some(p) = cambios.permisos
                && tipo != S_IFDIR
            {
                poner(&mut info, 48, &(S_IFREG | u32::from(p.0)).to_le_bytes());
            }
            poner(&mut info, 52, &1u32.to_le_bytes());
            let puesto = self.informar(manija, PONER | ARCHIVO, &info);
            self.cerrar(manija);
            puesto?;
        }
        self.atributos(nodo)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        self.escribible()?;
        let ruta = self.hijo(directorio, nombre)?;
        let (tipo, extra) = match nuevo.tipo {
            TipoNodo::Directorio => (S_IFDIR, ES_DIRECTORIO),
            TipoNodo::Archivo => (S_IFREG, 0),
            _ => return Err(ErrorArchivos::NoSoportado),
        };
        let banderas = extra | FALLA_SI_EXISTE | PARA_LEER | PARA_ESCRIBIR;
        let (manija, resultado, _) = self.crear_en(&ruta, banderas, tipo | u32::from(nuevo.permisos.0))?;
        if manija == NIL {
            return Err(match resultado {
                YA_ESTA => ErrorArchivos::YaExiste,
                CAMINO_NO_ESTA => ErrorArchivos::NoExiste,
                _ => ErrorArchivos::SinPermiso,
            });
        }
        self.cerrar(manija);
        self.lista = None;
        Ok(self.anotar(&ruta))
    }

    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        _dueno: u32,
        _grupo: u32,
    ) -> Result<Nodo, ErrorArchivos> {
        self.escribible()?;
        let ruta = self.hijo(directorio, nombre)?;
        if destino.is_empty() || destino.len() > MAX_ENLACE_SIMBOLICO.min(MAX_RUTA) || destino.contains(&0) {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        let (nuevo, viejo) = (Self::del_anfitrion(&ruta), cadena(destino));
        self.pedir(ENLACE_SIMBOLICO, &[P::Entra(&nuevo), P::Entra(&viejo), P::Sale(INFO)])?;
        self.lista = None;
        Ok(self.anotar(&ruta))
    }

    fn enlazar(&mut self, _directorio: Nodo, _nombre: &[u8], _nodo: Nodo) -> Result<(), ErrorArchivos> {
        Err(ErrorArchivos::NoSoportado)
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.quitar(directorio, nombre, false)
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.quitar(directorio, nombre, true)
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> Result<Option<Desenlace>, ErrorArchivos> {
        self.escribible()?;
        let de = self.hijo(directorio_origen, nombre_origen)?;
        let a = self.hijo(directorio_destino, nombre_destino)?;
        let es_directorio = tipo_de(u32_en(&self.mirar(&de)?, 48)) == TipoNodo::Directorio;
        if de == a {
            return Ok(None);
        }
        if es_directorio && a.strip_prefix(&de).is_some_and(|r| r.starts_with('/')) {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let pisado = match self.mirar(&a) {
            Ok(_) => true,
            Err(ErrorArchivos::NoExiste) => false,
            Err(e) => return Err(e),
        };
        // Lo abierto debajo de lo que se mueve se cierra todo.
        for x in core::mem::take(&mut self.abiertos) {
            self.cerrar(x.manija);
        }
        let banderas = REEMPLAZANDO | if es_directorio { RENOMBRAR_DIRECTORIO } else { RENOMBRAR_ARCHIVO };
        let (origen, destino) = (Self::del_anfitrion(&de), Self::del_anfitrion(&a));
        self.pedir(RENOMBRAR, &[P::Entra(&origen), P::Entra(&destino), P::E32(banderas)])?;
        let desenlace = pisado.then(|| {
            let nodo = self.anotar(&a);
            self.quitar_nombre(&a);
            Desenlace { nodo, enlaces_restantes: 0 }
        });
        // El nodo movido, y lo que cuelga de él, conservan su número.
        let debajo = format!("{}/", de);
        let movidos: Vec<(String, Nodo)> = self
            .nodos
            .iter()
            .filter(|(r, _)| **r == de || r.starts_with(&debajo))
            .map(|(r, &n)| (r.clone(), n))
            .collect();
        for (vieja, n) in movidos {
            let nueva = format!("{}{}", a, vieja.get(de.len()..).unwrap_or_default());
            self.nodos.remove(&vieja);
            self.nodos.insert(nueva.clone(), n);
            self.rutas.insert(n, nueva);
        }
        self.lista = None;
        Ok(desenlace)
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        if nodo != RAIZ
            && let Some(ruta) = self.rutas.remove(&nodo)
        {
            self.nodos.remove(&ruta);
        }
        Ok(())
    }
}
