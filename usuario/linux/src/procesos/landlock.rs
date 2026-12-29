//! Landlock: un programa se quita a sí mismo, y a lo que nazca de él, el acceso
//! a archivos, puertos, enchufes y señales que no haya dejado en sus reglas.
//!
//! Las reglas se juntan en un [`Conjunto`] (un descriptor). `restrict_self` hace
//! de él una [`Capa`] más del [`Dominio`] del hilo, que nunca cambia: solo se
//! le agregan capas. Algo se permite si lo permiten todas.
//!
//! Una regla sobre un directorio vale para lo que esté debajo, se llegue por el
//! montaje que se llegue; sobre otra cosa, solo para ella.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::Ordering;

use biblioteca::sinc::Mutex;

use crate::archivo::{Abierto, Archivo, Estado, modo, o};
use crate::archivos::memoria_temporal;
use crate::archivos::montajes::{DISCO, Montaje};
use crate::archivos::rutas::{self, Lugar, debajo_de, hijo};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::eventos::base;
use crate::hilo::Hilo;
use crate::proceso::Proceso;
use crate::red::{Comun, af, tipo};
use crate::usuario;

/// La versión que se anuncia: todo lo que ella tiene se cumple aquí.
const VERSION: i64 = 11;
/// Los fallos de otras versiones que aquí no están (1 a 5).
const CORREGIDOS: i64 = 0b1_1111;
/// Capas de un dominio como mucho.
const MAX_CAPAS: usize = 16;
const PUEDE_ADMINISTRAR: u32 = 21;

/// `LANDLOCK_ACCESS_FS_*`.
pub mod en_archivo {
    pub const EJECUTAR: u64 = 1 << 0;
    pub const ESCRIBIR: u64 = 1 << 1;
    pub const LEER: u64 = 1 << 2;
    pub const LEER_DIRECTORIO: u64 = 1 << 3;
    pub const QUITAR_DIRECTORIO: u64 = 1 << 4;
    pub const QUITAR_ARCHIVO: u64 = 1 << 5;
    pub const CREAR_CARACTERES: u64 = 1 << 6;
    pub const CREAR_DIRECTORIO: u64 = 1 << 7;
    pub const CREAR_ARCHIVO: u64 = 1 << 8;
    pub const CREAR_ENCHUFE: u64 = 1 << 9;
    pub const CREAR_TUBERIA: u64 = 1 << 10;
    pub const CREAR_BLOQUES: u64 = 1 << 11;
    pub const CREAR_ENLACE: u64 = 1 << 12;
    pub const CAMBIAR_DE_DIRECTORIO: u64 = 1 << 13;
    pub const TRUNCAR: u64 = 1 << 14;
    pub const CONTROLAR: u64 = 1 << 15;
    pub const CONECTAR_ENCHUFE: u64 = 1 << 16;
    pub const TODOS: u64 = (1 << 17) - 1;
    /// Los que tienen sentido en algo que no es un directorio.
    pub const DE_ARCHIVO: u64 = EJECUTAR | ESCRIBIR | LEER | TRUNCAR | CONTROLAR | CONECTAR_ENCHUFE;
}

/// `LANDLOCK_ACCESS_NET_*`.
mod en_red {
    pub const LIGAR_TCP: u64 = 1 << 0;
    pub const CONECTAR_TCP: u64 = 1 << 1;
    pub const LIGAR_UDP: u64 = 1 << 2;
    pub const ENVIAR_UDP: u64 = 1 << 3;
    pub const TODOS: u64 = (1 << 4) - 1;
}

/// `LANDLOCK_SCOPE_*`.
mod ambito {
    pub const ENCHUFE_ABSTRACTO: u64 = 1 << 0;
    pub const SENAL: u64 = 1 << 1;
    pub const TODOS: u64 = (1 << 2) - 1;
}

// ---------------------------------------------------------------------------
// Reglas y dominios
// ---------------------------------------------------------------------------

/// Lo que una regla permite sobre algo del árbol. Su lugar lo sostiene: sigue
/// siendo lo mismo aunque lo renombren.
struct Regla {
    lugar: Mutex<Lugar>,
    /// `(aparato, nodo)`.
    identidad: (u64, u64),
    directorio: bool,
    derechos: u64,
}

#[derive(Clone, Default)]
struct Reglas {
    archivos: Vec<Arc<Regla>>,
    /// Puerto y lo que se permite con él.
    puertos: Vec<(u16, u64)>,
}

/// Lo que se restringe; lo que no está aquí queda como siempre.
#[derive(Clone, Copy, Default)]
struct Manejados {
    archivos: u64,
    red: u64,
    ambitos: u64,
}

/// `landlock_create_ruleset`.
struct Conjunto {
    manejados: Manejados,
    /// Lo que se pidió no anotar al negarlo. Aquí no se anota nada: solo decide
    /// qué banderas acepta `add_rule`.
    callados: Manejados,
    reglas: Mutex<Reglas>,
}

impl Archivo for Conjunto {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_sin_tipo(h))
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("[landlock-ruleset]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Un `restrict_self`: las reglas como estaban en ese momento.
struct Capa {
    manejados: Manejados,
    reglas: Reglas,
}

/// Las capas de un hilo, de la primera a la última. Cada capa es de un solo
/// `restrict_self`: quien la comparte desciende de quien la puso.
pub struct Dominio {
    capas: Vec<Arc<Capa>>,
}

impl Dominio {
    fn restringe_archivos(&self) -> bool {
        self.capas.iter().any(|c| c.manejados.archivos != 0)
    }

    /// `otro` está dentro de la capa `i` de este.
    fn dentro_de(&self, i: usize, otro: Option<&Dominio>) -> bool {
        otro.and_then(|o| o.capas.get(i)).is_some_and(|c| Arc::ptr_eq(c, &self.capas[i]))
    }

    /// Una capa le prohíbe `que` hacia `otro`, que está fuera de ella.
    fn aislado(&self, que: u64, otro: Option<&Dominio>) -> bool {
        self.capas.iter().enumerate().any(|(i, c)| c.manejados.ambitos & que != 0 && !self.dentro_de(i, otro))
    }
}

pub fn de(h: &Hilo) -> Option<Arc<Dominio>> {
    h.datos.dominio.tomar().clone()
}

/// El de `h`, si le restringe archivos.
pub fn de_archivos(h: &Hilo) -> Option<Arc<Dominio>> {
    de(h).filter(|d| d.restringe_archivos())
}

/// Un hilo nuevo sigue en el dominio de quien lo crea, que lo llama ya con él en
/// la lista de su proceso: si a la vez otro lo cambió para todos, se vuelve a
/// copiar.
pub fn heredar(padre: &Hilo, hijo: &Hilo) {
    loop {
        let d = de(padre);
        *hijo.datos.dominio.tomar() = d.clone();
        let ahora = de(padre);
        if d.as_ref().map(Arc::as_ptr) == ahora.as_ref().map(Arc::as_ptr) {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Dónde está algo y qué se le permite
// ---------------------------------------------------------------------------

/// Una parte del camino hacia la raíz, dentro de un solo montaje: la ruta por
/// dentro de su sistema y la de la raíz del montaje, donde termina.
struct Tramo {
    sistema: u32,
    ruta: Vec<u8>,
    raiz: Vec<u8>,
}

/// Lo que se comprueba: su camino hasta la raíz de su espacio, atravesando
/// los montajes, y quién es si no es un directorio.
struct Camino {
    tramos: Vec<Tramo>,
    identidad: Option<(u64, u64)>,
}

impl Camino {
    /// `None` si no está en el árbol (tuberías, `memfd`): eso no se restringe.
    fn nuevo(lugar: &Lugar, estado: Option<&Estado>) -> Option<Camino> {
        let mut lugar = lugar.clone();
        lugar.corregir();
        let mut m = lugar.montaje?;
        // Los del espacio donde está; lo que ya se desmontó solo tiene el suyo.
        let lista = m.conjunto.upgrade().map(|c| c.foto().0).unwrap_or_default();
        let mut ruta = lugar.ruta;
        let mut tramos = Vec::new();
        for _ in 0..=lista.len() {
            if let Some(dentro) = m.por_dentro(&ruta) {
                tramos.push(Tramo { sistema: m.sistema, ruta: dentro, raiz: m.dentro.clone() });
            }
            let Some(padre) = lista.iter().find(|x| x.id == m.padre && x.id != m.id) else { break };
            ruta = m.punto.clone();
            m = padre.clone();
        }
        let identidad = estado.filter(|e| !e.es(modo::DIRECTORIO)).map(|e| (e.aparato, e.nodo));
        Some(Camino { tramos, identidad })
    }

    fn debajo(&self, sistema: u32, ruta: &[u8]) -> bool {
        self.tramos.iter().any(|t| {
            t.sistema == sistema && debajo_de(&t.ruta, ruta).is_some() && debajo_de(ruta, &t.raiz).is_some()
        })
    }
}

/// Los archivos de ese montaje tienen número propio (los de `/proc`, `/sys` y
/// `/dev` se conocen por su ruta).
fn con_numeros(m: &Montaje) -> bool {
    m.sistema == DISCO || memoria_temporal::numero_de(&m.raiz).is_some()
}

impl Regla {
    /// Si alcanza a lo que está en `c`.
    fn alcanza(&self, h: &Hilo, c: &Camino) -> bool {
        let lugar = rutas::al_corriente(&self.lugar);
        let Some(m) = lugar.montaje.as_ref() else { return false };
        if !self.directorio {
            return match c.identidad {
                None => false,
                Some(i) if con_numeros(m) => i == self.identidad,
                Some(_) => c.tramos.first().is_some_and(|t| {
                    t.sistema == m.sistema && m.por_dentro(&lugar.ruta).is_some_and(|r| r == t.ruta)
                }),
            };
        }
        let debajo = |l: &Lugar| {
            l.montaje.as_ref().and_then(|m| Some((m.sistema, m.por_dentro(&l.ruta)?))).is_some_and(|(s, r)| c.debajo(s, &r))
        };
        // Quien va a permitir se pregunta dónde está: con su nombre pudo quedar
        // otro directorio.
        debajo(&lugar) && rutas::donde_esta(h, &lugar).is_some_and(|l| debajo(&l))
    }
}

impl Capa {
    /// De `pedidos`, los que esta capa le permite a `c`; lo que no maneja no lo
    /// quita, salvo cambiar de directorio, que siempre hay que permitirlo.
    fn permitidos(&self, h: &Hilo, c: &Camino, pedidos: u64) -> u64 {
        if self.manejados.archivos == 0 {
            return pedidos;
        }
        let maneja = self.manejados.archivos | en_archivo::CAMBIAR_DE_DIRECTORIO;
        let mut faltan = pedidos & maneja;
        for r in &self.reglas.archivos {
            if faltan == 0 {
                break;
            }
            if faltan & r.derechos != 0 && r.alcanza(h, c) {
                faltan &= !r.derechos;
            }
        }
        pedidos & !faltan
    }
}

impl Dominio {
    fn permitidos(&self, h: &Hilo, c: &Camino, pedidos: u64) -> u64 {
        self.capas.iter().fold(pedidos, |quedan, capa| if quedan == 0 { 0 } else { capa.permitidos(h, c, quedan) })
    }
}

/// `EACCES` si el dominio no permite todo lo pedido en `lugar`. `estado` es el
/// suyo; sin él, se trata como un directorio o algo que todavía no existe.
pub fn exigir(h: &Hilo, d: &Dominio, lugar: &Lugar, estado: Option<&Estado>, pedidos: u64) -> Res<()> {
    let Some(c) = Camino::nuevo(lugar, estado) else { return Ok(()) };
    if d.permitidos(h, &c, pedidos) == pedidos { Ok(()) } else { Err(Errno::EACCES) }
}

// ---------------------------------------------------------------------------
// Archivos
// ---------------------------------------------------------------------------

/// Lo que hay que tener para abrir algo así.
pub fn para_abrir(banderas: u32, directorio: bool) -> u64 {
    if directorio {
        return en_archivo::LEER_DIRECTORIO;
    }
    let mut v = match banderas & o::MODO {
        o::SOLO_LEER => en_archivo::LEER,
        o::SOLO_ESCRIBIR => en_archivo::ESCRIBIR,
        _ => en_archivo::LEER | en_archivo::ESCRIBIR,
    };
    if banderas & o::TRUNCAR != 0 {
        v |= en_archivo::TRUNCAR;
    }
    v
}

/// Anota en lo recién abierto lo que no se podrá hacer con él, lo tenga quien lo
/// tenga.
pub fn anotar(h: &Hilo, d: &Dominio, a: &Abierto, lugar: &Lugar, estado: Option<&Estado>) {
    const DESPUES: u64 = en_archivo::TRUNCAR | en_archivo::CONTROLAR;
    let Some(c) = Camino::nuevo(lugar, estado) else { return };
    a.negar(DESPUES & !d.permitidos(h, &c, DESPUES));
}

/// `ftruncate`.
pub fn al_truncar_abierto(a: &Abierto) -> Res<()> {
    if a.negados() & en_archivo::TRUNCAR != 0 { Err(Errno::EACCES) } else { Ok(()) }
}

/// `ioctl` sobre un aparato, menos lo que atiende el sistema de archivos.
pub fn al_controlar(h: &Hilo, a: &Abierto, orden: u32) -> Res<()> {
    if a.negados() & en_archivo::CONTROLAR == 0 {
        return Ok(());
    }
    let general = matches!(
        orden,
        // FIOCLEX, FIONCLEX, FIONBIO, FIOASYNC, FIOQSIZE, FIGETBSZ.
        0x5451 | 0x5450 | 0x5421 | 0x5452 | 0x5460 | 2
        // FIFREEZE, FITHAW, FS_IOC_FIEMAP, FS_IOC_GETFSUUID, FS_IOC_GETFSSYSFSPATH.
        | 0xC004_5877 | 0xC004_5878 | 0xC020_660B | 0x8011_1500 | 0x8081_1501
        // FICLONE, FICLONERANGE, FIDEDUPERANGE.
        | 0x4004_9409 | 0x4020_940D | 0xC018_9436
    );
    let e = a.archivo.estado(h)?;
    if !general && (e.es(modo::CARACTERES) || e.es(modo::BLOQUES)) { Err(Errno::EACCES) } else { Ok(()) }
}

fn para_crear(modo_de: u32) -> u64 {
    match modo_de & modo::TIPO {
        modo::DIRECTORIO => en_archivo::CREAR_DIRECTORIO,
        modo::ENLACE => en_archivo::CREAR_ENLACE,
        modo::SOCKET => en_archivo::CREAR_ENCHUFE,
        modo::TUBERIA => en_archivo::CREAR_TUBERIA,
        modo::CARACTERES => en_archivo::CREAR_CARACTERES,
        modo::BLOQUES => en_archivo::CREAR_BLOQUES,
        _ => en_archivo::CREAR_ARCHIVO,
    }
}

fn para_quitar(directorio: bool) -> u64 {
    if directorio { en_archivo::QUITAR_DIRECTORIO } else { en_archivo::QUITAR_ARCHIVO }
}

/// Crear `nombre` en `dir`, del tipo que dice `modo_de`.
pub fn al_crear(h: &Hilo, dir: &Lugar, nombre: &[u8], modo_de: u32) -> Res<()> {
    let Some(d) = de_archivos(h) else { return Ok(()) };
    if dir.nodo.buscar(h, nombre).is_ok() {
        return Err(Errno::EEXIST);
    }
    exigir(h, &d, dir, None, para_crear(modo_de))
}

/// Quitar `nombre` de `dir`.
pub fn al_quitar(h: &Hilo, dir: &Lugar, nombre: &[u8], directorio: bool) -> Res<()> {
    let Some(d) = de_archivos(h) else { return Ok(()) };
    dir.nodo.buscar(h, nombre)?;
    exigir(h, &d, dir, None, para_quitar(directorio))
}

/// Algo que cambia de directorio: dónde está, su estado y a cuál va.
struct Traslado<'a> {
    de: Lugar,
    estado: &'a Estado,
    a: &'a Lugar,
}

impl Traslado<'_> {
    /// En su directorio nuevo no puede ganar ningún permiso, en ninguna capa.
    fn gana(&self, h: &Hilo, d: &Dominio) -> bool {
        let cuales = if self.estado.es(modo::DIRECTORIO) { en_archivo::TODOS } else { en_archivo::DE_ARCHIVO };
        let (Some(aqui), Some(alla)) = (Camino::nuevo(&self.de, Some(self.estado)), Camino::nuevo(self.a, None)) else {
            return false;
        };
        d.capas.iter().filter(|c| c.manejados.archivos != 0).any(|c| {
            let cuales = cuales & c.manejados.archivos;
            let nuevos = c.permitidos(h, &alla, cuales);
            nuevos != 0 && c.permitidos(h, &aqui, nuevos) != nuevos
        })
    }
}

fn en(dir: &Lugar, nombre: &[u8], nodo: &Arc<dyn crate::archivo::Nodo>) -> Lugar {
    Lugar { nodo: nodo.clone(), ruta: hijo(&dir.ruta, nombre), ..dir.clone() }
}

fn mismo_directorio(a: &Lugar, b: &Lugar) -> bool {
    a.ruta == b.ruta && a.montaje.as_ref().map(|m| m.id) == b.montaje.as_ref().map(|m| m.id)
}

/// Comprueba los dos directorios de un cambio: `en_a` y `en_b` son lo que se
/// hace en cada uno. Lo que falte por hacer ahí es `EACCES`; lo demás, `EXDEV`,
/// con lo que los programas copian en vez de mover.
fn entre(h: &Hilo, d: &Dominio, a: (&Lugar, u64), b: (&Lugar, u64), traslados: &[Traslado<'_>]) -> Res<()> {
    if mismo_directorio(a.0, b.0) {
        return exigir(h, d, b.0, None, a.1 | b.1);
    }
    exigir(h, d, a.0, None, a.1)?;
    exigir(h, d, b.0, None, b.1)?;
    let cambiar = |l: &Lugar| exigir(h, d, l, None, en_archivo::CAMBIAR_DE_DIRECTORIO).map_err(|_| Errno::EXDEV);
    cambiar(a.0)?;
    cambiar(b.0)?;
    if traslados.iter().any(|t| t.gana(h, d)) { Err(Errno::EXDEV) } else { Ok(()) }
}

/// `rename`: el directorio y el nombre de antes y los de después.
pub fn al_renombrar(h: &Hilo, v: (&Lugar, &[u8]), n: (&Lugar, &[u8]), intercambiar: bool) -> Res<()> {
    let Some(d) = de_archivos(h) else { return Ok(()) };
    let nodo_v = v.0.nodo.buscar(h, v.1)?;
    let e_v = nodo_v.estado(h)?;
    let otro = match n.0.nodo.buscar(h, n.1) {
        Ok(x) => {
            let e = x.estado(h)?;
            Some((x, e))
        }
        Err(Errno::ENOENT) if !intercambiar => None,
        Err(e) => return Err(e),
    };
    let mut en_v = para_quitar(e_v.es(modo::DIRECTORIO));
    let mut en_n = para_crear(e_v.modo);
    let mut traslados = alloc::vec![Traslado { de: en(v.0, v.1, &nodo_v), estado: &e_v, a: n.0 }];
    if let Some((x, e)) = &otro {
        en_n |= para_quitar(e.es(modo::DIRECTORIO));
        if intercambiar {
            en_v |= para_crear(e.modo);
            traslados.push(Traslado { de: en(n.0, n.1, x), estado: e, a: v.0 });
        }
    }
    entre(h, &d, (v.0, en_v), (n.0, en_n), &traslados)
}

/// `link`: otro nombre en `dir` para lo que está en `origen`.
pub fn al_enlazar(h: &Hilo, origen: &Lugar, estado: &Estado, dir: &Lugar, nombre: &[u8]) -> Res<()> {
    let Some(d) = de_archivos(h) else { return Ok(()) };
    if dir.nodo.buscar(h, nombre).is_ok() {
        return Err(Errno::EEXIST);
    }
    let de = Lugar { ruta: rutas::padre(&origen.ruta).to_vec(), ..origen.clone() };
    let traslado = Traslado { de: origen.clone(), estado, a: dir };
    entre(h, &d, (&de, 0), (dir, para_crear(estado.modo)), &[traslado])
}

/// Truncar por la ruta.
pub fn al_truncar(h: &Hilo, lugar: &Lugar, estado: &Estado) -> Res<()> {
    match de_archivos(h) {
        Some(d) => exigir(h, &d, lugar, Some(estado), en_archivo::TRUNCAR),
        None => Ok(()),
    }
}

/// Un programa, o el intérprete que lo corre.
pub fn al_ejecutar(h: &Hilo, lugar: &Lugar, estado: &Estado) -> Res<()> {
    match de_archivos(h) {
        Some(d) => exigir(h, &d, lugar, Some(estado), en_archivo::EJECUTAR | en_archivo::LEER),
        None => Ok(()),
    }
}

/// Montar y desmontar cambiarían a qué alcanzan las reglas.
pub fn al_montar(h: &Hilo) -> Res<()> {
    if de_archivos(h).is_some() { Err(Errno::EPERM) } else { Ok(()) }
}

// ---------------------------------------------------------------------------
// Otros procesos
// ---------------------------------------------------------------------------

/// `h` puede mirar dentro de `otro`: está en su mismo dominio o en uno de más
/// adentro.
pub fn alcanza(h: &Hilo, otro: &Hilo) -> bool {
    if h.proceso.pid == otro.proceso.pid {
        return true;
    }
    contiene(de(h).as_deref(), de(otro).as_deref())
}

/// Como `alcanza`, a algo que no está en ningún dominio.
pub fn alcanza_fuera(h: &Hilo) -> bool {
    contiene(de(h).as_deref(), None)
}

fn contiene(d: Option<&Dominio>, otro: Option<&Dominio>) -> bool {
    d.is_none_or(|d| d.capas.is_empty() || d.dentro_de(d.capas.len() - 1, otro))
}

/// `h` puede mandarle señales a `otro`.
pub fn puede_avisar(h: &Hilo, otro: &Hilo) -> bool {
    h.proceso.pid == otro.proceso.pid || de(h).is_none_or(|d| !d.aislado(ambito::SENAL, de(otro).as_deref()))
}

/// Como `puede_avisar`, a algo que no está en ningún dominio.
pub fn puede_avisar_fuera(h: &Hilo) -> bool {
    de(h).is_none_or(|d| !d.aislado(ambito::SENAL, None))
}

// ---------------------------------------------------------------------------
// Enchufes y red
// ---------------------------------------------------------------------------

/// Hablarle al enchufe abstracto que creó alguien del dominio `otro`.
pub fn al_enchufe_abstracto(h: &Hilo, otro: Option<&Dominio>) -> Res<()> {
    match de(h) {
        Some(d) if d.aislado(ambito::ENCHUFE_ABSTRACTO, otro) => Err(Errno::EPERM),
        _ => Ok(()),
    }
}

/// Hablarle al enchufe que está en `lugar`: lo permite una regla, o que lo haya
/// creado alguien de dentro de la capa.
pub fn al_enchufe_en(h: &Hilo, lugar: &Lugar, estado: Option<&Estado>, otro: Option<&Dominio>) -> Res<()> {
    let Some(d) = de_archivos(h) else { return Ok(()) };
    let que = en_archivo::CONECTAR_ENCHUFE;
    let Some(c) = Camino::nuevo(lugar, estado) else { return Ok(()) };
    let negado = |(i, capa): (usize, &Arc<Capa>)| {
        capa.manejados.archivos & que != 0 && !d.dentro_de(i, otro) && capa.permitidos(h, &c, que) == 0
    };
    if d.capas.iter().enumerate().any(negado) { Err(Errno::EACCES) } else { Ok(()) }
}

fn exigir_puerto(d: &Dominio, puerto: u16, que: u64) -> Res<()> {
    let bien = d.capas.iter().all(|c| {
        let dados = c.reglas.puertos.iter().find(|p| p.0 == puerto).map_or(0, |p| p.1);
        que & c.manejados.red & !dados == 0
    });
    if bien { Ok(()) } else { Err(Errno::EACCES) }
}

/// Lo que hace un socket, si es de los que llevan puerto: ligar y salir.
fn derechos_de(c: &Comun) -> Option<(u64, u64)> {
    match (c.dominio, c.tipo, c.protocolo) {
        (af::INET | af::INET6, tipo::FLUJO, 6) => Some((en_red::LIGAR_TCP, en_red::CONECTAR_TCP)),
        (af::INET | af::INET6, tipo::DATAGRAMA, 17) => Some((en_red::LIGAR_UDP, en_red::ENVIAR_UDP)),
        _ => None,
    }
}

/// El puerto de una `sockaddr`; `None` si no lleva (eso lo contesta el socket).
fn puerto_de(dir: &[u8]) -> Option<u16> {
    let familia = i32::from(u16::from_le_bytes([*dir.first()?, *dir.get(1)?]));
    let entera = match familia {
        af::INET => dir.len() >= 16,
        af::INET6 => dir.len() >= 24,
        _ => false,
    };
    entera.then(|| u16::from_be_bytes([dir[2], dir[3]]))
}

/// `bind`.
pub fn al_ligar(h: &Hilo, c: &Comun, dir: &[u8]) -> Res<()> {
    let (Some(d), Some((ligar, _)), Some(puerto)) = (de(h), derechos_de(c), puerto_de(dir)) else { return Ok(()) };
    exigir_puerto(&d, puerto, ligar)
}

/// `connect`, o un datagrama con destino. `propio` es la dirección del socket:
/// uno de datagramas sin puerto lo toma al salir, como si lo ligara al 0.
pub fn al_salir(h: &Hilo, c: &Comun, dir: &[u8], propio: impl FnOnce() -> Vec<u8>) -> Res<()> {
    let (Some(d), Some((ligar, salir)), Some(puerto)) = (de(h), derechos_de(c), puerto_de(dir)) else { return Ok(()) };
    exigir_puerto(&d, puerto, salir)?;
    if c.tipo == tipo::DATAGRAMA && puerto_de(&propio()).unwrap_or(0) == 0 {
        exigir_puerto(&d, 0, ligar)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Las llamadas
// ---------------------------------------------------------------------------

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    match n {
        444 => crear(h, a[0], a[1], a[2] as u32),
        445 => agregar(h, a[0] as i32, a[1] as u32, a[2], a[3] as u32),
        446 => restringir(h, a[0] as i32, a[1] as u32),
        _ => Err(Errno::ENOSYS),
    }
}

/// `landlock_create_ruleset(atributos, tamano, banderas)`.
fn crear(h: &Hilo, dir: u64, tamano: u64, banderas: u32) -> Res {
    const DECIR_VERSION: u32 = 1;
    const DECIR_CORREGIDOS: u32 = 2;
    const PALABRAS: usize = 6;
    if banderas != 0 {
        return match banderas {
            _ if dir != 0 || tamano != 0 => Err(Errno::EINVAL),
            DECIR_VERSION => Ok(VERSION),
            DECIR_CORREGIDOS => Ok(CORREGIDOS),
            _ => Err(Errno::EINVAL),
        };
    }
    if dir == 0 {
        return Err(Errno::EFAULT);
    }
    if tamano < 8 {
        return Err(Errno::EINVAL);
    }
    if tamano > 4096 {
        return Err(Errno::E2BIG);
    }
    let mut crudo = alloc::vec![0u8; (tamano as usize).max(PALABRAS * 8)];
    usuario::leer_bytes(dir, &mut crudo[..tamano as usize])?;
    // Lo que esta versión no conoce tiene que venir en cero.
    if crudo[PALABRAS * 8..].iter().any(|b| *b != 0) {
        return Err(Errno::E2BIG);
    }
    let mut v = [0u64; PALABRAS];
    for (v, b) in v.iter_mut().zip(crudo.chunks_exact(8)) {
        *v = u64::from_le_bytes(b.try_into().unwrap_or_default());
    }
    let manejados = Manejados { archivos: v[0], red: v[1], ambitos: v[2] };
    let callados = Manejados { archivos: v[3], red: v[4], ambitos: v[5] };
    if manejados.archivos & !en_archivo::TODOS != 0
        || manejados.red & !en_red::TODOS != 0
        || manejados.ambitos & !ambito::TODOS != 0
        || callados.archivos & !manejados.archivos != 0
        || callados.red & !manejados.red != 0
        || callados.ambitos & !manejados.ambitos != 0
    {
        return Err(Errno::EINVAL);
    }
    if manejados.archivos | manejados.red | manejados.ambitos == 0 {
        return Err(Errno::ENOMSG);
    }
    let conjunto = Conjunto { manejados, callados, reglas: Mutex::new(Reglas::default()) };
    base::poner(h, Arc::new(conjunto), o::LEER_ESCRIBIR, o::CERRAR_AL_EJECUTAR)
}

fn conjunto_de(a: &Abierto) -> Res<&Conjunto> {
    a.archivo.como_cualquiera().downcast_ref::<Conjunto>().ok_or(Errno::EBADFD)
}

/// `landlock_add_rule(conjunto, tipo, atributos, banderas)`.
fn agregar(h: &Hilo, fd: i32, clase: u32, dir: u64, banderas: u32) -> Res {
    const CALLADA: u32 = 1;
    const DEBAJO_DE_RUTA: u32 = 1;
    const PUERTO: u32 = 2;
    if banderas & !CALLADA != 0 {
        return Err(Errno::EINVAL);
    }
    let abierto = base::abierto(h, fd)?;
    let c = conjunto_de(&abierto)?;
    if !abierto.puede_escribir() {
        return Err(Errno::EPERM);
    }
    let callada = banderas & CALLADA != 0;
    // Lo común a las dos clases: qué se maneja y qué se puede callar de ella.
    let comprobar = |derechos: u64, manejados: u64, callados: u64| {
        if derechos == 0 && !callada {
            return Err(Errno::ENOMSG);
        }
        if derechos & !manejados != 0 || callada && callados == 0 { Err(Errno::EINVAL) } else { Ok(()) }
    };
    match clase {
        DEBAJO_DE_RUTA => {
            // Empaquetada: 8 bytes de derechos y 4 del descriptor.
            let [bajo, alto, descriptor] = usuario::leer::<[u32; 3]>(dir)?;
            let derechos = u64::from(bajo) | u64::from(alto) << 32;
            comprobar(derechos, c.manejados.archivos, c.callados.archivos)?;
            let (lugar, estado) = del_arbol(h, descriptor as i32)?;
            let directorio = estado.es(modo::DIRECTORIO);
            if !directorio && derechos & !en_archivo::DE_ARCHIVO != 0 {
                return Err(Errno::EINVAL);
            }
            if derechos != 0 {
                poner_regla(c, lugar, &estado, directorio, derechos)?;
            }
        }
        PUERTO => {
            let [derechos, puerto] = usuario::leer::<[u64; 2]>(dir)?;
            comprobar(derechos, c.manejados.red, c.callados.red)?;
            let puerto = u16::try_from(puerto).map_err(|_| Errno::EINVAL)?;
            let mut r = c.reglas.tomar();
            match r.puertos.iter_mut().find(|p| p.0 == puerto) {
                Some(p) => p.1 |= derechos,
                None => {
                    r.puertos.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
                    r.puertos.push((puerto, derechos));
                }
            }
        }
        _ => return Err(Errno::EINVAL),
    }
    Ok(0)
}

/// Lo que nombra un descriptor (también de `O_PATH`), si está en el árbol.
fn del_arbol(h: &Hilo, fd: i32) -> Res<(Lugar, Estado)> {
    let a = h.descriptores().obtener(fd)?;
    let lugar = a.lugar().filter(|l| l.montaje.is_some()).ok_or(Errno::EBADFD)?;
    let lugar = rutas::sostener(h, &lugar)?;
    let estado = a.archivo.estado(h)?;
    Ok((lugar, estado))
}

fn poner_regla(c: &Conjunto, lugar: Lugar, e: &Estado, directorio: bool, derechos: u64) -> Res<()> {
    let sistema = |l: &Lugar| l.montaje.as_ref().map(|m| (m.sistema, m.por_dentro(&l.ruta)));
    let suyo = sistema(&lugar);
    let identidad = (e.aparato, e.nodo);
    let nueva = |lugar: Lugar, derechos: u64| Arc::new(Regla { lugar: Mutex::new(lugar), identidad, directorio, derechos });
    // Lo que se reemplaza se suelta sin el candado: puede cerrar algo.
    let _vieja = {
        let mut r = c.reglas.tomar();
        // Otra sobre lo mismo se le suma.
        let misma = r.archivos.iter().position(|x| x.identidad == identidad && sistema(&x.lugar.tomar()) == suyo);
        match misma {
            Some(i) => {
                let junta = nueva(lugar, derechos | r.archivos[i].derechos);
                Some(core::mem::replace(&mut r.archivos[i], junta))
            }
            None => {
                r.archivos.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
                r.archivos.push(nueva(lugar, derechos));
                None
            }
        }
    };
    Ok(())
}

/// `landlock_restrict_self(conjunto, banderas)`.
fn restringir(h: &Hilo, fd: i32, banderas: u32) -> Res {
    /// Qué se anota al negar algo; aquí no se anota nada.
    const ANOTAR: u32 = 0b111;
    const CALLAR_LOS_DE_DENTRO: u32 = 4;
    const EN_TODOS: u32 = 8;
    const SIN_PRIVILEGIOS_NUEVOS: u32 = 16;
    let p = &h.proceso;
    if banderas & SIN_PRIVILEGIOS_NUEVOS == 0
        && !p.no_privilegios_nuevos.load(Ordering::SeqCst)
        && !h.credenciales().puede_en_su_espacio(PUEDE_ADMINISTRAR)
    {
        return Err(Errno::EPERM);
    }
    if banderas & !(ANOTAR | EN_TODOS | SIN_PRIVILEGIOS_NUEVOS) != 0 {
        return Err(Errno::EINVAL);
    }
    let viejo = de(h);
    let nuevo = if fd == -1 && banderas & !EN_TODOS == CALLAR_LOS_DE_DENTRO {
        viejo.clone()
    } else {
        let abierto = base::abierto(h, fd)?;
        let c = conjunto_de(&abierto)?;
        if !abierto.puede_leer() {
            return Err(Errno::EPERM);
        }
        let mut capas = viejo.as_ref().map_or_else(Vec::new, |d| d.capas.clone());
        if capas.len() >= MAX_CAPAS {
            return Err(Errno::E2BIG);
        }
        let reglas = c.reglas.tomar().clone();
        capas.push(Arc::new(Capa { manejados: c.manejados, reglas }));
        Some(Arc::new(Dominio { capas }))
    };
    if banderas & SIN_PRIVILEGIOS_NUEVOS != 0 {
        p.no_privilegios_nuevos.store(true, Ordering::SeqCst);
    }
    poner(h, nuevo.clone());
    if banderas & EN_TODOS != 0 {
        en_todos(h, p, &nuevo);
    }
    Ok(0)
}

fn poner(h: &Hilo, d: Option<Arc<Dominio>>) {
    let viejo = core::mem::replace(&mut *h.datos.dominio.tomar(), d);
    // Sin el candado: puede cerrar lo que sostenían sus reglas.
    drop(viejo);
}

fn en_todos(h: &Hilo, p: &Proceso, d: &Option<Arc<Dominio>>) {
    for otro in p.hilos().iter().filter(|x| x.tid != h.tid) {
        poner(otro, d.clone());
    }
}
