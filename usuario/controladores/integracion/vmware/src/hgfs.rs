//! Las carpetas compartidas de VMware: el protocolo HGFS en su versión 3, que
//! viaja como pedidos `f ` por la mensajería. Los nombres van como componentes
//! separadas por ceros; la raíz (vacía) lista las carpetas compartidas, y cada
//! una es un directorio.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun::archivos::{
    Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, InfoVolumen, LecturaDirectorio,
    MAX_ENLACE_SIMBOLICO, Nodo, NodoNuevo, Permisos, SistemaArchivos, Tiempo, TipoNodo,
};
use comun_rutas::{RAIZ, Rutas, padre_de, unir};
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::remoto::anfitrion::Cliente;

/// La operación `PEDIR` de la mensajería.
const PEDIR: u32 = 1;
/// `HGFS_OP_*_V3`.
const ABRIR: u32 = 24;
const LEER: u32 = 25;
const ESCRIBIR: u32 = 26;
const CERRAR: u32 = 27;
const BUSCAR: u32 = 28;
const SIGUIENTE: u32 = 29;
const SOLTAR_BUSQUEDA: u32 = 30;
const ATRIBUTOS: u32 = 31;
const PONER_ATRIBUTOS: u32 = 32;
const CREAR_DIRECTORIO: u32 = 33;
const BORRAR: u32 = 34;
const BORRAR_DIRECTORIO: u32 = 35;
const RENOMBRAR: u32 = 36;
const VOLUMEN: u32 = 37;
const ENLACE: u32 = 38;

/// `HgfsStatus`.
const EXISTE_NO: u32 = 1;
const MANIJA_INVALIDA: u32 = 2;
const NO_PERMITIDO: u32 = 3;
const EXISTE: u32 = 4;
const NO_DIRECTORIO: u32 = 5;
const NO_VACIO: u32 = 6;
const SIN_ACCESO: u32 = 8;
const NOMBRE_INVALIDO: u32 = 9;
const COMPARTIDO: u32 = 11;
const SIN_ESPACIO: u32 = 12;
const SIN_SOPORTE: u32 = 13;
const NOMBRE_LARGO: u32 = 14;
const ARGUMENTO: u32 = 15;
const OTRO_APARATO: u32 = 16;

/// `HgfsOpenMode` y `HgfsOpenFlags`.
const SOLO_LEER: u32 = 0;
const LEER_Y_ESCRIBIR: u32 = 2;
const EXISTENTE: u32 = 0;
const CREAR_NUEVO: u32 = 3;
/// `HGFS_OPEN_VALID_*`: modo, banderas, permisos del dueño, grupo y otros, y
/// el nombre.
const ABRIR_VALIDO: u64 = 1 | 2 | 8 | 16 | 32 | 1 << 11;
/// `HGFS_CREATE_DIR_VALID_*`: los tres permisos y el nombre.
const DIRECTORIO_VALIDO: u64 = 2 | 4 | 8 | 16;
/// `HGFS_ATTR_VALID_*`.
const V_TAMANO: u64 = 1 << 1;
const V_ACCESO: u64 = 1 << 3;
const V_ESCRITURA: u64 = 1 << 4;
const V_CAMBIO: u64 = 1 << 5;
const V_DUENO: u64 = 1 << 7;
const V_GRUPO: u64 = 1 << 8;
const V_OTROS: u64 = 1 << 9;
/// `HGFS_ATTR_HINT_SET_*`: usar la hora que va, no la del anfitrión.
const PONER_ACCESO: u64 = 1;
const PONER_ESCRITURA: u64 = 2;

/// `HGFS_FILE_TYPE_*`.
const DIRECTORIO: u32 = 1;
const ENLACE_SIMBOLICO: u32 = 2;

/// Lo que mide un `HgfsAttrV2`.
const ATTR: usize = 104;
/// Los FILETIME cuentan de a 100 ns desde 1601.
const EPOCA_UNIX: u64 = 116_444_736_000_000_000;
const TROZO: usize = 32 * 1024;
const MAX_ENTRADAS: u32 = 65536;
const ABIERTOS: usize = 16;

pub type Canal = Arc<Mutex<Cliente>>;

fn roto(texto: &'static str) -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto, numero: 0 }
}

fn corta() -> ErrorArchivos {
    roto("HGFS: el anfitrión contestó corto")
}

fn traducir(estado: u32) -> ErrorArchivos {
    match estado {
        EXISTE_NO => ErrorArchivos::NoExiste,
        MANIJA_INVALIDA => ErrorArchivos::NodoInvalido,
        NO_PERMITIDO => ErrorArchivos::NoPermitido,
        EXISTE => ErrorArchivos::YaExiste,
        NO_DIRECTORIO => ErrorArchivos::NoEsDirectorio,
        NO_VACIO => ErrorArchivos::DirectorioNoVacio,
        SIN_ACCESO => ErrorArchivos::SinPermiso,
        NOMBRE_INVALIDO => ErrorArchivos::NombreInvalido,
        COMPARTIDO => ErrorArchivos::Ocupado,
        SIN_ESPACIO => ErrorArchivos::SinEspacio,
        SIN_SOPORTE => ErrorArchivos::NoSoportado,
        NOMBRE_LARGO => ErrorArchivos::NombreLargo,
        ARGUMENTO => ErrorArchivos::ArgumentoInvalido,
        OTRO_APARATO => ErrorArchivos::CruceDeVolumenes,
        n => ErrorArchivos::Corrupto { texto: "HGFS: el anfitrión dio un error", numero: n.into() },
    }
}

fn u32_en(d: &[u8], en: usize) -> Result<u32, ErrorArchivos> {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).ok_or_else(corta)
}

fn u64_en(d: &[u8], en: usize) -> Result<u64, ErrorArchivos> {
    d.get(en..en + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).ok_or_else(corta)
}

/// Un pedido en armado.
#[derive(Default)]
struct Cuerpo(Vec<u8>);

impl Cuerpo {
    fn u8(mut self, v: u8) -> Cuerpo {
        self.0.push(v);
        self
    }

    fn u32(mut self, v: u32) -> Cuerpo {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn u64(mut self, v: u64) -> Cuerpo {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn crudo(mut self, v: &[u8]) -> Cuerpo {
        self.0.extend_from_slice(v);
        self
    }

    /// Un `HgfsFileNameV3` por nombre, distinguiendo mayúsculas.
    fn nombre(self, ruta: &str) -> Cuerpo {
        let componentes: Vec<u8> = ruta.bytes().map(|b| if b == b'/' { 0 } else { b }).collect();
        self.u32(componentes.len() as u32).u32(0).u32(1).u32(0).crudo(&componentes).u8(0)
    }
}

/// Un pedido y su respuesta, sin la cabecera.
pub fn pedir(canal: &Canal, operacion: u32, cuerpo: &[u8]) -> Result<Vec<u8>, ErrorArchivos> {
    let mut m = Vec::with_capacity(10 + cuerpo.len());
    m.extend_from_slice(b"f ");
    m.extend_from_slice(&1u32.to_le_bytes());
    m.extend_from_slice(&operacion.to_le_bytes());
    m.extend_from_slice(cuerpo);
    let r = canal
        .tomar()
        .pedir(PEDIR, &m)
        .map_err(|_| roto("HGFS: no se pudo hablar con VMware"))?;
    let Some(paquete) = r.strip_prefix(b"1 ") else {
        return Err(roto("HGFS: VMware no atiende carpetas compartidas"));
    };
    match u32_en(paquete, 4)? {
        0 => Ok(paquete.get(8..).unwrap_or_default().to_vec()),
        e => Err(traducir(e)),
    }
}

fn tiempo(filetime: u64) -> Tiempo {
    let d = filetime.saturating_sub(EPOCA_UNIX);
    Tiempo { segundos: (d / 10_000_000) as i64, nanosegundos: (d % 10_000_000) as u32 * 100 }
}

fn a_filetime(t: Tiempo) -> u64 {
    u64::try_from(t.segundos)
        .unwrap_or(0)
        .saturating_mul(10_000_000)
        .saturating_add(u64::from(t.nanosegundos / 100))
        .saturating_add(EPOCA_UNIX)
}

fn tipo_de(tipo: u32) -> TipoNodo {
    match tipo {
        DIRECTORIO => TipoNodo::Directorio,
        ENLACE_SIMBOLICO => TipoNodo::EnlaceSimbolico,
        _ => TipoNodo::Archivo,
    }
}

/// Un `HgfsAttrV2` como atributos.
fn atributos_de(d: &[u8], nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
    let tipo = tipo_de(u32_en(d, 8)?);
    let tamano = u64_en(d, 12)?;
    let permiso = |en: usize| u16::from(d.get(en).copied().unwrap_or(0) & 7);
    let mut permisos = (permiso(53) << 6) | (permiso(54) << 3) | permiso(55);
    // Un anfitrión Windows no dice permisos.
    if permisos == 0 {
        permisos = if tipo == TipoNodo::Directorio { 0o755 } else { 0o644 };
    }
    let cambio = tiempo(u64_en(d, 44)?);
    Ok(Atributos {
        nodo,
        tipo,
        permisos: Permisos::desde_bits(permisos),
        dueno: 0,
        grupo: 0,
        tamano,
        enlaces: 1,
        bloques: tamano.div_ceil(512),
        aparato: None,
        acceso: tiempo(u64_en(d, 28)?),
        modificacion: tiempo(u64_en(d, 36)?),
        cambio,
        creacion: tiempo(u64_en(d, 20)?),
    })
}

/// Lee un directorio entero: nombre y tipo de cada entrada.
pub fn listar(canal: &Canal, ruta: &str) -> Result<Vec<(String, TipoNodo)>, ErrorArchivos> {
    let r = pedir(canal, BUSCAR, &Cuerpo::default().u64(0).nombre(ruta).0)?;
    let busqueda = u32_en(&r, 0)?;
    let mut entradas = Vec::new();
    let mut resultado = Ok(());
    for i in 0..MAX_ENTRADAS {
        let cuerpo = Cuerpo::default().u32(busqueda).u32(i).u32(0).u64(0).0;
        let leida = pedir(canal, SIGUIENTE, &cuerpo).and_then(|r| {
            if u64_en(&r, 0)? == 0 {
                return Ok(None);
            }
            // La entrada: el salto a la otra, los atributos y el nombre.
            let largo = u32_en(&r, 124)? as usize;
            if largo == 0 {
                return Ok(None);
            }
            let nombre = r.get(140..140 + largo).ok_or_else(corta)?;
            Ok(Some((String::from_utf8_lossy(nombre).into_owned(), tipo_de(u32_en(&r, 28)?))))
        });
        match leida {
            Ok(None) => break,
            Ok(Some((n, t))) => {
                if n != "." && n != ".." && !n.is_empty() && !n.contains(['/', '\0']) {
                    entradas.push((n, t));
                }
            }
            Err(e) => {
                resultado = Err(e);
                break;
            }
        }
    }
    // Si no se puede soltar, el anfitrión la suelta con la sesión.
    let _ = pedir(canal, SOLTAR_BUSQUEDA, &Cuerpo::default().u32(busqueda).u64(0).0);
    resultado.map(|()| entradas)
}

struct Abierto {
    ruta: String,
    manija: u32,
    escribe: bool,
}

/// Una carpeta compartida.
pub struct SistemaHgfs {
    canal: Canal,
    /// El nombre de la carpeta, que es la primera componente de cada ruta.
    carpeta: String,
    rutas: Rutas,
    abiertos: Vec<Abierto>,
    lista: Option<(Nodo, Vec<(String, TipoNodo)>)>,
}

impl SistemaHgfs {
    pub fn nuevo(canal: Canal, carpeta: &str) -> SistemaHgfs {
        SistemaHgfs { canal, carpeta: String::from(carpeta), rutas: Rutas::nuevo(), abiertos: Vec::new(), lista: None }
    }

    /// La ruta en el anfitrión de una de dentro de la carpeta.
    fn alla(&self, ruta: &str) -> String {
        if ruta.is_empty() { self.carpeta.clone() } else { unir(&self.carpeta, ruta) }
    }

    fn pedir(&self, operacion: u32, cuerpo: Cuerpo) -> Result<Vec<u8>, ErrorArchivos> {
        pedir(&self.canal, operacion, &cuerpo.0)
    }

    fn hijo(&self, directorio: Nodo, nombre: &[u8]) -> Result<String, ErrorArchivos> {
        self.rutas.hijo(directorio, nombre, &['\\'])
    }

    /// Los `HgfsAttrV2` de `ruta`.
    fn mirar(&self, ruta: &str) -> Result<Vec<u8>, ErrorArchivos> {
        let cuerpo = Cuerpo::default().u64(0).u64(0).nombre(&self.alla(ruta));
        let r = self.pedir(ATRIBUTOS, cuerpo)?;
        r.get(..ATTR).map(<[u8]>::to_vec).ok_or_else(corta)
    }

    fn cerrar(&self, manija: u32) {
        // Si no se puede, el anfitrión la cierra con la sesión.
        let _ = self.pedir(CERRAR, Cuerpo::default().u32(manija).u64(0));
    }

    fn abrir_alla(&self, ruta: &str, modo: u32, banderas: u32, permisos: u16) -> Result<u32, ErrorArchivos> {
        let (d, g, o) = ((permisos >> 6) as u8 & 7, (permisos >> 3) as u8 & 7, permisos as u8 & 7);
        let cuerpo = Cuerpo::default()
            .u64(ABRIR_VALIDO)
            .u32(modo)
            .u32(banderas)
            .u8(0)
            .u8(d)
            .u8(g)
            .u8(o)
            .u64(0)
            .u64(0)
            .u32(0)
            .u32(0)
            .u32(0)
            .u64(0)
            .u64(0)
            .nombre(&self.alla(ruta));
        u32_en(&self.pedir(ABRIR, cuerpo)?, 0)
    }

    fn abrir(&mut self, ruta: &str, escribir: bool) -> Result<u32, ErrorArchivos> {
        if let Some(a) = self.abiertos.iter().find(|a| a.ruta == ruta && (a.escribe || !escribir)) {
            return Ok(a.manija);
        }
        let (manija, escribe) = match self.abrir_alla(ruta, LEER_Y_ESCRIBIR, EXISTENTE, 0o600) {
            Ok(m) => (m, true),
            Err(_) if !escribir => (self.abrir_alla(ruta, SOLO_LEER, EXISTENTE, 0o400)?, false),
            Err(e) => return Err(e),
        };
        if self.abiertos.len() >= ABIERTOS {
            let viejo = self.abiertos.remove(0);
            self.cerrar(viejo.manija);
        }
        self.abiertos.push(Abierto { ruta: String::from(ruta), manija, escribe });
        Ok(manija)
    }

    fn soltar_todo(&mut self) {
        for a in core::mem::take(&mut self.abiertos) {
            self.cerrar(a.manija);
        }
    }

    /// Pone atributos por nombre; `attr` va con su máscara.
    fn poner(&self, ruta: &str, pistas: u64, attr: &[u8]) -> Result<(), ErrorArchivos> {
        let cuerpo = Cuerpo::default().u64(pistas).crudo(attr).u64(0).nombre(&self.alla(ruta));
        self.pedir(PONER_ATRIBUTOS, cuerpo).map(drop)
    }

    fn quitar(&mut self, directorio: Nodo, nombre: &[u8], es_directorio: bool) -> Result<Desenlace, ErrorArchivos> {
        let ruta = self.hijo(directorio, nombre)?;
        let tipo = tipo_de(u32_en(&self.mirar(&ruta)?, 8)?);
        match (es_directorio, tipo == TipoNodo::Directorio) {
            (true, false) => return Err(ErrorArchivos::NoEsDirectorio),
            (false, true) => return Err(ErrorArchivos::EsDirectorio),
            _ => {}
        }
        // Un anfitrión Windows no borra lo que está abierto.
        self.soltar_todo();
        let cuerpo = Cuerpo::default().u64(0).u64(0).nombre(&self.alla(&ruta));
        self.pedir(if es_directorio { BORRAR_DIRECTORIO } else { BORRAR }, cuerpo)?;
        self.lista = None;
        Ok(Desenlace { nodo: self.rutas.quitar(&ruta), enlaces_restantes: 0 })
    }
}

impl Drop for SistemaHgfs {
    fn drop(&mut self) {
        self.soltar_todo();
    }
}

impl SistemaArchivos for SistemaHgfs {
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
        let cuerpo = Cuerpo::default().u64(0).nombre(&self.carpeta);
        let r = self.pedir(VOLUMEN, cuerpo)?;
        const BLOQUE: u64 = 4096;
        let libres = u64_en(&r, 0)? / BLOQUE;
        Ok(InfoVolumen {
            formato: "hgfs",
            tamano_bloque: BLOQUE as u32,
            bloques_totales: u64_en(&r, 8)? / BLOQUE,
            bloques_libres: libres,
            bloques_disponibles: libres,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: 255,
            tamano_maximo_archivo: i64::MAX as u64,
            solo_lectura: false,
            identificador: None,
            etiqueta: None,
        })
    }

    /// Lo que no se deja escribir lo dice el anfitrión en cada operación.
    fn solo_lectura(&self) -> bool {
        false
    }

    fn poner_hora(&mut self, _ahora: Tiempo) {}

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
                let ruta = self.rutas.ruta(directorio)?;
                Ok(self.rutas.anotar(padre_de(&ruta)))
            }
            _ => {
                let ruta = self.hijo(directorio, nombre)?;
                self.mirar(&ruta)?;
                Ok(self.rutas.anotar(&ruta))
            }
        }
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        let ruta = self.rutas.ruta(nodo)?;
        atributos_de(&self.mirar(&ruta)?, nodo)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let ruta = self.rutas.ruta(nodo)?;
        let cuerpo = Cuerpo::default().u64(0).u64(0).nombre(&self.alla(&ruta));
        let r = self.pedir(ATRIBUTOS, cuerpo)?;
        // Tras los atributos y una reserva, el nombre del destino.
        let largo = u32_en(&r, ATTR + 8)? as usize;
        let d = r.get(ATTR + 24..ATTR + 24 + largo).ok_or_else(corta)?;
        for (a, &b) in destino.iter_mut().zip(d) {
            *a = if b == 0 { b'/' } else { b };
        }
        Ok(largo)
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let ruta = self.rutas.ruta(directorio)?;
        let entradas = match self.lista.take() {
            Some((n, e)) if n == directorio && posicion > 0 => e,
            _ => listar(&self.canal, &self.alla(&ruta))?,
        };
        let mut posicion = posicion;
        let mut entregadas = 0;
        let mut termino = false;
        loop {
            let (nodo, tipo, nombre): (Nodo, TipoNodo, &[u8]) = match posicion {
                0 => (directorio, TipoNodo::Directorio, b"."),
                1 => (self.rutas.anotar(padre_de(&ruta)), TipoNodo::Directorio, b".."),
                n => {
                    let Some((nombre, tipo)) = usize::try_from(n - 2).ok().and_then(|i| entradas.get(i)) else {
                        termino = true;
                        break;
                    };
                    (self.rutas.anotar(&unir(&ruta, nombre)), *tipo, nombre.as_bytes())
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
        let ruta = self.rutas.ruta(nodo)?;
        let manija = self.abrir(&ruta, false)?;
        let mut hecho = 0;
        for trozo in destino.chunks_mut(TROZO) {
            let en = posicion.saturating_add(hecho as u64);
            let cuerpo = Cuerpo::default().u32(manija).u64(en).u32(trozo.len() as u32).u64(0);
            let r = match self.pedir(LEER, cuerpo) {
                Ok(r) => r,
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            let d = r.get(12..).unwrap_or_default();
            let n = (u32_en(&r, 0)? as usize).min(d.len()).min(trozo.len());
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
        let ruta = self.rutas.ruta(nodo)?;
        let manija = self.abrir(&ruta, true)?;
        let mut hecho = 0;
        for trozo in origen.chunks(TROZO) {
            let en = posicion.saturating_add(hecho as u64);
            let cuerpo = Cuerpo::default().u32(manija).u8(0).u64(en).u32(trozo.len() as u32).u64(0).crudo(trozo);
            let n = match self.pedir(ESCRIBIR, cuerpo).and_then(|r| u32_en(&r, 0)) {
                Ok(n) => (n as usize).min(trozo.len()),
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
        let ruta = self.rutas.ruta(nodo)?;
        let mut attr = [0u8; ATTR];
        attr[0..8].copy_from_slice(&V_TAMANO.to_le_bytes());
        attr[12..20].copy_from_slice(&tamano.to_le_bytes());
        self.poner(&ruta, 0, &attr)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        if cambios.creacion.is_some() || cambios.dueno.is_some_and(|d| d != 0) || cambios.grupo.is_some_and(|g| g != 0) {
            return Err(ErrorArchivos::NoSoportado);
        }
        let ruta = self.rutas.ruta(nodo)?;
        let mut attr = [0u8; ATTR];
        let (mut valido, mut pistas) = (0u64, 0u64);
        if let Some(t) = cambios.tamano {
            valido |= V_TAMANO;
            attr[12..20].copy_from_slice(&t.to_le_bytes());
        }
        if let Some(t) = cambios.acceso {
            valido |= V_ACCESO;
            pistas |= PONER_ACCESO;
            attr[28..36].copy_from_slice(&a_filetime(t).to_le_bytes());
        }
        if let Some(t) = cambios.modificacion {
            valido |= V_ESCRITURA;
            pistas |= PONER_ESCRITURA;
            attr[36..44].copy_from_slice(&a_filetime(t).to_le_bytes());
        }
        if let Some(t) = cambios.cambio {
            valido |= V_CAMBIO;
            attr[44..52].copy_from_slice(&a_filetime(t).to_le_bytes());
        }
        if let Some(p) = cambios.permisos {
            valido |= V_DUENO | V_GRUPO | V_OTROS;
            attr[53] = (p.0 >> 6) as u8 & 7;
            attr[54] = (p.0 >> 3) as u8 & 7;
            attr[55] = p.0 as u8 & 7;
        }
        if valido != 0 {
            attr[0..8].copy_from_slice(&valido.to_le_bytes());
            self.poner(&ruta, pistas, &attr)?;
        }
        self.atributos(nodo)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        let ruta = self.hijo(directorio, nombre)?;
        let p = nuevo.permisos.0;
        match nuevo.tipo {
            TipoNodo::Directorio => {
                let cuerpo = Cuerpo::default()
                    .u64(DIRECTORIO_VALIDO)
                    .u8(0)
                    .u8((p >> 6) as u8 & 7)
                    .u8((p >> 3) as u8 & 7)
                    .u8(p as u8 & 7)
                    .u64(0)
                    .nombre(&self.alla(&ruta));
                self.pedir(CREAR_DIRECTORIO, cuerpo)?;
            }
            TipoNodo::Archivo => {
                let manija = self.abrir_alla(&ruta, LEER_Y_ESCRIBIR, CREAR_NUEVO, p)?;
                self.cerrar(manija);
            }
            _ => return Err(ErrorArchivos::NoSoportado),
        }
        self.lista = None;
        Ok(self.rutas.anotar(&ruta))
    }

    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        _dueno: u32,
        _grupo: u32,
    ) -> Result<Nodo, ErrorArchivos> {
        let ruta = self.hijo(directorio, nombre)?;
        let destino = core::str::from_utf8(destino).map_err(|_| ErrorArchivos::NombreInvalido)?;
        if destino.is_empty() || destino.len() > MAX_ENLACE_SIMBOLICO.min(comun_rutas::MAX_RUTA) || destino.contains('\0') {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        let cuerpo = Cuerpo::default().u64(0).nombre(&self.alla(&ruta)).nombre(destino);
        self.pedir(ENLACE, cuerpo)?;
        self.lista = None;
        Ok(self.rutas.anotar(&ruta))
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
        let de = self.hijo(directorio_origen, nombre_origen)?;
        let a = self.hijo(directorio_destino, nombre_destino)?;
        let es_directorio = tipo_de(u32_en(&self.mirar(&de)?, 8)?) == TipoNodo::Directorio;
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
        self.soltar_todo();
        let cuerpo = Cuerpo::default().u64(0).u64(0).nombre(&self.alla(&de)).nombre(&self.alla(&a));
        self.pedir(RENOMBRAR, cuerpo)?;
        let desenlace = pisado.then(|| Desenlace { nodo: self.rutas.quitar(&a), enlaces_restantes: 0 });
        self.rutas.mover(&de, &a);
        self.lista = None;
        Ok(desenlace)
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.rutas.olvidar(nodo);
        Ok(())
    }
}
