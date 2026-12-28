//! La carpeta como sistema de archivos: cada operación es uno o varios pedidos
//! FUSE. Los números de nodo son los del anfitrión, y valen mientras dure la
//! sesión en que se dieron.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun::archivos::{
    Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, InfoVolumen, LecturaDirectorio,
    MAX_ENLACE_SIMBOLICO, Nodo, NodoNuevo, Permisos, SistemaArchivos, Tiempo, TipoNodo,
};

use crate::sesion::{Fuse, TROZO, corta, op, sin_respuesta};

const RAIZ: Nodo = 1;
/// Cuántos archivos se dejan abiertos en el anfitrión.
const ABIERTOS: usize = 16;
const LEER_ESCRIBIR: u32 = 2;
const SOLO_LEER: u32 = 0;
/// Posiciones de directorio propias: toca «..», y toca lo primero del anfitrión.
const EN_PADRE: u64 = u64::MAX - 1;
const EN_PRIMERA: u64 = u64::MAX - 2;

const S_IFMT: u32 = 0o170000;
const S_IFSOCK: u32 = 0o140000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;
const S_IFBLK: u32 = 0o060000;
const S_IFDIR: u32 = 0o040000;
const S_IFCHR: u32 = 0o020000;
const S_IFIFO: u32 = 0o010000;

/// `FATTR_*`.
mod cambia {
    pub const MODO: u32 = 1 << 0;
    pub const DUENO: u32 = 1 << 1;
    pub const GRUPO: u32 = 1 << 2;
    pub const TAMANO: u32 = 1 << 3;
    pub const ACCESO: u32 = 1 << 4;
    pub const MODIFICACION: u32 = 1 << 5;
    pub const CAMBIO: u32 = 1 << 10;
}

fn u32_de(d: &[u8], en: usize) -> Result<u32, ErrorArchivos> {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).ok_or_else(corta)
}

fn u64_de(d: &[u8], en: usize) -> Result<u64, ErrorArchivos> {
    d.get(en..en + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).ok_or_else(corta)
}

/// Campos de 4 y de 8 bytes en un bloque de `N`.
fn armar<const N: usize>(cuatro: &[(usize, u32)], ocho: &[(usize, u64)]) -> [u8; N] {
    let mut b = [0u8; N];
    for &(en, v) in cuatro {
        if let Some(d) = b.get_mut(en..en + 4) {
            d.copy_from_slice(&v.to_le_bytes());
        }
    }
    for &(en, v) in ocho {
        if let Some(d) = b.get_mut(en..en + 8) {
            d.copy_from_slice(&v.to_le_bytes());
        }
    }
    b
}

fn tipo_de(modo: u32) -> TipoNodo {
    match modo & S_IFMT {
        S_IFDIR => TipoNodo::Directorio,
        S_IFLNK => TipoNodo::EnlaceSimbolico,
        S_IFIFO => TipoNodo::Tuberia,
        S_IFSOCK => TipoNodo::Enchufe,
        // Los aparatos del anfitrión no son aparatos de aquí.
        S_IFBLK | S_IFCHR => TipoNodo::Archivo,
        _ => TipoNodo::Archivo,
    }
}

/// Un `fuse_attr` que empieza en `en`.
fn atributos_de(d: &[u8], en: usize, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
    let tiempo = |segundos: usize, nanos: usize| -> Result<Tiempo, ErrorArchivos> {
        Ok(Tiempo { segundos: u64_de(d, en + segundos)? as i64, nanosegundos: u32_de(d, en + nanos)?.min(999_999_999) })
    };
    let modo = u32_de(d, en + 60)?;
    let cambio = tiempo(40, 56)?;
    Ok(Atributos {
        nodo,
        tipo: tipo_de(modo),
        permisos: Permisos::desde_bits((modo & 0o7777) as u16),
        dueno: u32_de(d, en + 68)?,
        grupo: u32_de(d, en + 72)?,
        tamano: u64_de(d, en + 8)?,
        enlaces: u32_de(d, en + 64)?.max(1),
        bloques: u64_de(d, en + 16)?,
        aparato: None,
        acceso: tiempo(24, 48)?,
        modificacion: tiempo(32, 52)?,
        cambio,
        creacion: cambio,
    })
}

/// Un nombre como lo pide FUSE: con su cero al final.
fn con_cero(nombre: &[u8]) -> Result<Vec<u8>, ErrorArchivos> {
    if nombre.is_empty() || nombre.iter().any(|&c| c == 0 || c == b'/') {
        return Err(ErrorArchivos::NombreInvalido);
    }
    if nombre.len() > 1024 {
        return Err(ErrorArchivos::NombreLargo);
    }
    let mut v = Vec::with_capacity(nombre.len() + 1);
    v.extend_from_slice(nombre);
    v.push(0);
    Ok(v)
}

struct Abierto {
    nodo: Nodo,
    manija: u64,
    escribe: bool,
}

/// Lo que se sabe de un nodo que el anfitrión ya dio.
#[derive(Default)]
struct Visto {
    padre: Nodo,
    /// Cuántas veces lo dio: es lo que hay que devolver al olvidarlo.
    veces: u64,
}

pub struct SistemaFuse {
    fuse: Arc<Mutex<Fuse>>,
    epoca: u32,
    vistos: BTreeMap<Nodo, Visto>,
    abiertos: Vec<Abierto>,
}

impl SistemaFuse {
    pub fn nuevo(fuse: Arc<Mutex<Fuse>>) -> SistemaFuse {
        let epoca = fuse.tomar().epoca;
        SistemaFuse { fuse, epoca, vistos: BTreeMap::new(), abiertos: Vec::new() }
    }

    fn pedir_como(&self, quien: (u32, u32), operacion: u32, nodo: Nodo, partes: &[&[u8]]) -> Result<Vec<u8>, ErrorArchivos> {
        let mut fuse = self.fuse.tomar();
        if fuse.epoca != self.epoca {
            return Err(sin_respuesta());
        }
        fuse.pedir(operacion, nodo, quien, partes)
    }

    fn pedir(&self, operacion: u32, nodo: Nodo, partes: &[&[u8]]) -> Result<Vec<u8>, ErrorArchivos> {
        self.pedir_como((0, 0), operacion, nodo, partes)
    }

    /// Anota un `fuse_entry_out` y da el nodo y sus atributos.
    fn entrada(&mut self, directorio: Nodo, r: &[u8]) -> Result<Atributos, ErrorArchivos> {
        let nodo = u64_de(r, 0)?;
        if nodo == 0 {
            return Err(ErrorArchivos::NoExiste);
        }
        let visto = self.vistos.entry(nodo).or_default();
        visto.padre = directorio;
        visto.veces += 1;
        atributos_de(r, 40, nodo)
    }

    fn mirar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Atributos, ErrorArchivos> {
        let nombre = con_cero(nombre)?;
        let r = self.pedir(op::BUSCAR, directorio, &[&nombre])?;
        self.entrada(directorio, &r)
    }

    fn padre(&self, nodo: Nodo) -> Nodo {
        self.vistos.get(&nodo).map_or(RAIZ, |v| v.padre)
    }

    fn soltar(&self, a: &Abierto) {
        let datos: [u8; 24] = armar(&[], &[(0, a.manija)]);
        // Si no se puede soltar, el anfitrión lo suelta al acabar la sesión.
        let _ = self.pedir(op::SOLTAR, a.nodo, &[&datos]);
    }

    /// El archivo abierto en el anfitrión con que se lee o se escribe `nodo`.
    fn abrir(&mut self, nodo: Nodo, escribir: bool) -> Result<u64, ErrorArchivos> {
        if let Some(a) = self.abiertos.iter().find(|a| a.nodo == nodo && (a.escribe || !escribir)) {
            return Ok(a.manija);
        }
        let pedir = |s: &SistemaFuse, banderas: u32| -> Result<u64, ErrorArchivos> {
            let datos: [u8; 8] = armar(&[(0, banderas)], &[]);
            let r = s.pedir(op::ABRIR, nodo, &[&datos])?;
            u64_de(&r, 0)
        };
        let (manija, escribe) = match pedir(self, LEER_ESCRIBIR) {
            Ok(m) => (m, true),
            Err(_) if !escribir => (pedir(self, SOLO_LEER)?, false),
            Err(e) => return Err(e),
        };
        if self.abiertos.len() >= ABIERTOS {
            let viejo = self.abiertos.remove(0);
            self.soltar(&viejo);
        }
        self.abiertos.push(Abierto { nodo, manija, escribe });
        Ok(manija)
    }

    fn soltar_de(&mut self, nodo: Nodo) {
        while let Some(i) = self.abiertos.iter().position(|a| a.nodo == nodo) {
            let a = self.abiertos.remove(i);
            self.soltar(&a);
        }
    }

    fn asegurar_abierto(&self, a: &Abierto) -> Result<(), ErrorArchivos> {
        if !a.escribe {
            return Ok(());
        }
        let datos: [u8; 16] = armar(&[], &[(0, a.manija)]);
        self.pedir(op::ASEGURAR, a.nodo, &[&datos]).map(drop)
    }

    fn poner(&mut self, nodo: Nodo, valido: u32, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        let tiempo = |t: Option<Tiempo>| t.unwrap_or_default();
        let (acceso, modificacion, cambio) = (tiempo(cambios.acceso), tiempo(cambios.modificacion), tiempo(cambios.cambio));
        let datos: [u8; 88] = armar(
            &[
                (0, valido),
                (56, acceso.nanosegundos),
                (60, modificacion.nanosegundos),
                (64, cambio.nanosegundos),
                (68, cambios.permisos.map_or(0, |p| u32::from(p.0))),
                (76, cambios.dueno.unwrap_or(0)),
                (80, cambios.grupo.unwrap_or(0)),
            ],
            &[
                (16, cambios.tamano.unwrap_or(0)),
                (32, acceso.segundos as u64),
                (40, modificacion.segundos as u64),
                (48, cambio.segundos as u64),
            ],
        );
        let r = self.pedir(op::CAMBIAR, nodo, &[&datos])?;
        atributos_de(&r, 16, nodo)
    }

    /// El nombre que se va a quitar, para decir qué quedó.
    fn quitar(&mut self, operacion: u32, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        let antes = self.mirar(directorio, nombre)?;
        self.pedir(operacion, directorio, &[&con_cero(nombre)?])?;
        let quedan = if antes.tipo == TipoNodo::Directorio { 0 } else { antes.enlaces.saturating_sub(1) };
        Ok(Desenlace { nodo: antes.nodo, enlaces_restantes: quedan })
    }
}

impl Drop for SistemaFuse {
    fn drop(&mut self) {
        for a in core::mem::take(&mut self.abiertos) {
            self.soltar(&a);
        }
    }
}

impl SistemaArchivos for SistemaFuse {
    fn raiz(&self) -> Nodo {
        RAIZ
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades(
            Capacidades::ENLACES_DUROS.0
                | Capacidades::ENLACES_SIMBOLICOS.0
                | Capacidades::PERMISOS.0
                | Capacidades::DUENOS.0
                | Capacidades::MAYUSCULAS.0
                | Capacidades::PRESERVA_MAYUSCULAS.0
                | Capacidades::TIEMPO_ACCESO.0
                | Capacidades::TIEMPOS_FINOS.0
                | Capacidades::TUBERIAS.0
                | Capacidades::ENCHUFES.0
                | Capacidades::BORRAR_ABIERTOS.0
                | Capacidades::HUECOS.0
                | Capacidades::RENOMBRAR_ATOMICO.0
                | Capacidades::BITS_ESPECIALES.0,
        )
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let r = self.pedir(op::VOLUMEN, RAIZ, &[])?;
        // Las cuentas van en fragmentos (`frsize`); si no lo dice, en bloques.
        let bloque = Some(u32_de(&r, 48)?).filter(|f| *f != 0).unwrap_or(u32_de(&r, 40)?).max(512);
        Ok(InfoVolumen {
            formato: "virtiofs",
            tamano_bloque: bloque,
            bloques_totales: u64_de(&r, 0)?,
            bloques_libres: u64_de(&r, 8)?,
            bloques_disponibles: u64_de(&r, 16)?,
            nodos_totales: u64_de(&r, 24)?,
            nodos_libres: u64_de(&r, 32)?,
            nombre_maximo: u32_de(&r, 44)?.min(1024),
            tamano_maximo_archivo: i64::MAX as u64,
            solo_lectura: false,
            identificador: None,
            etiqueta: None,
        })
    }

    fn solo_lectura(&self) -> bool {
        false
    }

    /// Las horas las pone el anfitrión.
    fn poner_hora(&mut self, _ahora: Tiempo) {}

    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        self.abiertos.iter().try_for_each(|a| self.asegurar_abierto(a))
    }

    fn asegurar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.abiertos.iter().filter(|a| a.nodo == nodo).try_for_each(|a| self.asegurar_abierto(a))
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        match nombre {
            b"." => Ok(directorio),
            b".." => Ok(self.padre(directorio)),
            _ => self.mirar(directorio, nombre).map(|a| a.nodo),
        }
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        let datos = [0u8; 16];
        let r = self.pedir(op::ATRIBUTOS, nodo, &[&datos])?;
        atributos_de(&r, 16, nodo)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let r = self.pedir(op::LEER_ENLACE, nodo, &[])?;
        for (d, o) in destino.iter_mut().zip(&r) {
            *d = *o;
        }
        Ok(r.len())
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let mut posicion = posicion;
        let mut entregadas = 0;
        let parar = |siguiente, entregadas| Ok(LecturaDirectorio { siguiente, termino: false, entregadas });
        if posicion == 0 {
            if !entrega(EntradaDirectorio { nodo: directorio, tipo: TipoNodo::Directorio, nombre: b"." }) {
                return parar(0, entregadas);
            }
            entregadas += 1;
            posicion = EN_PADRE;
        }
        if posicion == EN_PADRE {
            let padre = self.padre(directorio);
            if !entrega(EntradaDirectorio { nodo: padre, tipo: TipoNodo::Directorio, nombre: b".." }) {
                return parar(EN_PADRE, entregadas);
            }
            entregadas += 1;
            posicion = EN_PRIMERA;
        }
        let banderas: [u8; 8] = [0; 8];
        let abierto = self.pedir(op::ABRIR_DIRECTORIO, directorio, &[&banderas])?;
        let manija = u64_de(&abierto, 0)?;
        let mut desde = if posicion == EN_PRIMERA { 0 } else { posicion };
        let resultado = 'todo: loop {
            let pide: [u8; 40] = armar(&[(16, 4096)], &[(0, manija), (8, desde)]);
            let r = match self.pedir(op::LEER_DIRECTORIO, directorio, &[&pide]) {
                Ok(r) => r,
                Err(e) => break Err(e),
            };
            if r.is_empty() {
                break Ok(LecturaDirectorio { siguiente: posicion, termino: true, entregadas });
            }
            let mut en = 0;
            let antes = desde;
            while en < r.len() {
                let (Ok(sigue), Ok(largo)) = (u64_de(&r, en + 8), u32_de(&r, en + 16)) else { break 'todo Err(corta()) };
                let Some(nombre) = r.get(en + 24..en + 24 + largo as usize) else { break 'todo Err(corta()) };
                if nombre != b"." && nombre != b".." {
                    // Lo que se borró entretanto ya no está: se salta.
                    match self.mirar(directorio, nombre) {
                        Ok(a) => {
                            if !entrega(EntradaDirectorio { nodo: a.nodo, tipo: a.tipo, nombre }) {
                                break 'todo parar(posicion, entregadas);
                            }
                            entregadas += 1;
                        }
                        Err(ErrorArchivos::NoExiste | ErrorArchivos::NombreInvalido) => {}
                        Err(e) => break 'todo Err(e),
                    }
                }
                desde = sigue;
                posicion = sigue;
                en += (24 + largo as usize).next_multiple_of(8);
            }
            // Un anfitrión que no avanza no deja dando vueltas.
            if desde == antes {
                break Err(corta());
            }
        };
        let suelta: [u8; 24] = armar(&[], &[(0, manija)]);
        let _ = self.pedir(op::SOLTAR_DIRECTORIO, directorio, &[&suelta]);
        resultado
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let manija = self.abrir(nodo, false)?;
        let mut hecho = 0;
        for trozo in destino.chunks_mut(TROZO) {
            let pide: [u8; 40] = armar(&[(16, trozo.len() as u32)], &[(0, manija), (8, posicion.saturating_add(hecho as u64))]);
            let r = match self.pedir(op::LEER, nodo, &[&pide]) {
                Ok(r) => r,
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            let n = r.len().min(trozo.len());
            for (d, o) in trozo.iter_mut().zip(&r) {
                *d = *o;
            }
            hecho += n;
            if n < trozo.len() {
                break;
            }
        }
        Ok(hecho)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        let manija = self.abrir(nodo, true)?;
        let maximo = self.fuse.tomar().escritura();
        let mut hecho = 0;
        for trozo in origen.chunks(maximo) {
            let pide: [u8; 40] = armar(&[(16, trozo.len() as u32)], &[(0, manija), (8, posicion.saturating_add(hecho as u64))]);
            let n = match self.pedir(op::ESCRIBIR, nodo, &[&pide, trozo]).and_then(|r| u32_de(&r, 0)) {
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
        let cambios = Cambios { tamano: Some(tamano), ..Cambios::NINGUNO };
        self.poner(nodo, cambia::TAMANO, &cambios).map(drop)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        if cambios.creacion.is_some() {
            return Err(ErrorArchivos::NoSoportado);
        }
        let poner_cambio = cambios.cambio.is_some() && self.fuse.tomar().menor() >= 23;
        let mut valido = 0;
        for (hay, bit) in [
            (cambios.permisos.is_some(), cambia::MODO),
            (cambios.dueno.is_some(), cambia::DUENO),
            (cambios.grupo.is_some(), cambia::GRUPO),
            (cambios.tamano.is_some(), cambia::TAMANO),
            (cambios.acceso.is_some(), cambia::ACCESO),
            (cambios.modificacion.is_some(), cambia::MODIFICACION),
            (poner_cambio, cambia::CAMBIO),
        ] {
            if hay {
                valido |= bit;
            }
        }
        if valido == 0 {
            return self.atributos(nodo);
        }
        self.poner(nodo, valido, cambios)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        let nombre = con_cero(nombre)?;
        let modo = u32::from(nuevo.permisos.0);
        let quien = (nuevo.dueno, nuevo.grupo);
        let tipo = match nuevo.tipo {
            TipoNodo::Directorio => {
                let datos: [u8; 8] = armar(&[(0, modo)], &[]);
                let r = self.pedir_como(quien, op::DIRECTORIO, directorio, &[&datos, &nombre])?;
                return self.entrada(directorio, &r).map(|a| a.nodo);
            }
            TipoNodo::Archivo => S_IFREG,
            TipoNodo::Tuberia => S_IFIFO,
            TipoNodo::Enchufe => S_IFSOCK,
            _ => return Err(ErrorArchivos::NoSoportado),
        };
        let datos: [u8; 16] = armar(&[(0, tipo | modo)], &[]);
        let r = self.pedir_como(quien, op::NODO, directorio, &[&datos, &nombre])?;
        self.entrada(directorio, &r).map(|a| a.nodo)
    }

    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        dueno: u32,
        grupo: u32,
    ) -> Result<Nodo, ErrorArchivos> {
        let nombre = con_cero(nombre)?;
        if destino.is_empty() || destino.len() > MAX_ENLACE_SIMBOLICO || destino.contains(&0) {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        let r = self.pedir_como((dueno, grupo), op::ENLACE_SIMBOLICO, directorio, &[&nombre, destino, &[0]])?;
        self.entrada(directorio, &r).map(|a| a.nodo)
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos> {
        let nombre = con_cero(nombre)?;
        let datos = nodo.to_le_bytes();
        let r = self.pedir(op::ENLAZAR, directorio, &[&datos, &nombre])?;
        self.entrada(directorio, &r).map(drop)
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.quitar(op::BORRAR, directorio, nombre)
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.quitar(op::BORRAR_DIRECTORIO, directorio, nombre)
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> Result<Option<Desenlace>, ErrorArchivos> {
        let movido = self.mirar(directorio_origen, nombre_origen)?;
        let pisado = match self.mirar(directorio_destino, nombre_destino) {
            Ok(a) => Some(a),
            Err(ErrorArchivos::NoExiste) => None,
            Err(e) => return Err(e),
        };
        let datos = directorio_destino.to_le_bytes();
        let (de, a) = (con_cero(nombre_origen)?, con_cero(nombre_destino)?);
        self.pedir(op::RENOMBRAR, directorio_origen, &[&datos, &de, &a])?;
        if let Some(v) = self.vistos.get_mut(&movido.nodo) {
            v.padre = directorio_destino;
        }
        Ok(pisado.filter(|p| p.nodo != movido.nodo).map(|p| {
            let quedan = if p.tipo == TipoNodo::Directorio { 0 } else { p.enlaces.saturating_sub(1) };
            Desenlace { nodo: p.nodo, enlaces_restantes: quedan }
        }))
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.soltar_de(nodo);
        if let Some(v) = self.vistos.remove(&nodo) {
            let mut fuse = self.fuse.tomar();
            if fuse.epoca == self.epoca {
                fuse.olvidar(nodo, v.veces);
            }
        }
        Ok(())
    }
}
