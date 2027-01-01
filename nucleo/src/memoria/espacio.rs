//! Espacios de direcciones de usuario.
//!
//! Un `Espacio` es la mitad baja de las tablas de páginas de un proceso:
//! regiones ordenadas por dirección, cada una con un objeto de memoria, un
//! desplazamiento en él, permisos y opciones. Las tablas se llenan por
//! demanda en los fallos de página (`fallo`); las regiones son la verdad.
//!
//! # Zonas
//! Las regiones viven en zonas (`Zona`), cada una con su cerrojo de regiones,
//! su cerrojo de tablas y su raíz:
//! - **Única:** proceso normal. Una zona con todo `[USUARIO_INICIO,
//!   USUARIO_FIN)` y una raíz U.
//! - **Huésped** (procesos con huésped, I-011 sección 7): la zona principal
//!   cubre las ranuras del PML4 de la zona huésped y tiene dos raíces: U
//!   (núcleo + anfitriona + huésped, la que corre el código anfitrión) y G
//!   (núcleo + huésped, la que corre el código huésped). Las tablas de nivel 3
//!   de la zona huésped son de G y U las apunta.
//! - **Anfitriona:** el resto del espacio de un proceso con huésped, con su
//!   propia raíz R_A (nunca se carga en CR3) dueña de sus tablas de nivel 3.
//!   Cada U de los espacios que la usan apunta esas tablas; con
//!   `PROCESO_ANFITRION_COMPARTIDO` varios procesos comparten la misma zona
//!   anfitriona (mismas regiones, mismas tablas) y un cambio en ella vacía el
//!   TLB de todos.
//!
//! Las entradas del PML4 de la mitad baja se crean por demanda y nunca se
//! quitan (las tablas de nivel 3 pueden estar compartidas); los niveles de
//! abajo sí se podan al desmapear.
//!
//! # Regiones en un vector ordenado
//! Las regiones de una zona van en un `Vec` ordenado por dirección con
//! búsqueda binaria, no en un `BTreeMap`: insertar en un `BTreeMap` reserva
//! memoria sin poder fallar, y un programa que crea regiones sin parar haría
//! entrar en pánico al núcleo. Con el vector, cada inserción reserva antes
//! con `try_reserve` y falla con `SinMemoria`; hay como mucho
//! `MAX_REGIONES` por zona.
//!
//! # Fallos concurrentes con cambios de regiones
//! Un fallo copia lo que necesita de la región con el cerrojo de regiones,
//! lo suelta, resuelve la página con el cerrojo del objeto y la instala con
//! el cerrojo de tablas solo si la `secuencia` de la zona no cambió. Quien
//! quita o restringe regiones sube la secuencia antes de tocar las tablas.
//!
//! # Orden de candados
//! `Zona::regiones` → cerrojo del objeto (hijo → raíz paginada) →
//! `Zona::tablas` (anfitriona antes que principal) → candados giratorios.
//! El vaciado de TLB (con IPI) se hace con cerrojos tomados pero ningún
//! candado giratorio. Soltar una `Zona` no toma cerrojos de objetos vivos.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};

use comun::arranque::disposicion::{HUESPED_FIN, USUARIO_FIN, USUARIO_INICIO};
use comun::llamadas::{Cache, Error, InfoRegion, OperacionMemoria, TipoObjeto, derechos, mapeo, proteccion_base};

use super::objeto::{Acceso, Espera, Falta, ObjetoMemoria, PaginaLista, RegistroMapeo, VECINAS, preferencia};
use super::paginas::{Permisos, TablaPaginas, bits, raiz_nucleo};
use super::respaldo::{self, Paciencia};
use super::tlb::LoteTlb;
use super::{DirFisica, DirVirtual, PAGINA, alinear_abajo, alinear_arriba, cpu_actual, pcid};
use crate::cpu::MascaraCpus;
use crate::objetos::{Objeto, Senales};
use crate::sinc::{CandadoLectura, Cerrojo, Una};

/// Separación mínima entre una región que ubica el núcleo y sus vecinas.
const GUARDA: u64 = PAGINA;
/// Regiones como mucho por zona. El vector lleno mide lo mismo que el bloque
/// más grande que da el montón (ver `Region`): con más no podría crecer.
const MAX_REGIONES: usize = 65536;
/// Direcciones de futex compartidos que se pueden registrar por zona.
const MAX_FUTEX_COMPARTIDOS: usize = 4096;
/// Intentos de ubicar una región al azar antes de buscar el primer hueco.
const INTENTOS_AZAR: u32 = 64;
/// Bytes que cubre una entrada del PML4.
const RANURA: u64 = 1 << 39;
/// Entradas de la mitad baja del PML4.
const RANURAS_BAJAS: usize = 256;
/// Bytes como mucho que copia `leer`/`escribir` por tramo (sin cerrojos).
const TRAMO_COPIA: u64 = 64 * PAGINA;

/// Identificadores de espacio para PCID (`pcid::ID_NUCLEO` = 0 queda para el núcleo).
static SIGUIENTE_ID_RAIZ: AtomicU64 = AtomicU64::new(1);

fn nuevo_id_raiz() -> u64 {
    SIGUIENTE_ID_RAIZ.fetch_add(1, Ordering::Relaxed)
}

/// Qué hacer con las entradas de las tablas que ven páginas de un objeto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AccionTablas {
    Quitar,
    SoloLectura,
}

// ---------------------------------------------------------------------------
// Rangos a vaciar
// ---------------------------------------------------------------------------

const MAX_RANGOS: usize = 8;

/// Rangos a invalidar del TLB, para repartirlos en un lote por cada raíz.
struct Rangos {
    lista: [(u64, u64); MAX_RANGOS],
    cantidad: usize,
    todo: bool,
}

impl Rangos {
    const fn nuevo() -> Rangos {
        Rangos { lista: [(0, 0); MAX_RANGOS], cantidad: 0, todo: false }
    }

    fn agregar(&mut self, a: u64, b: u64) {
        if a >= b || self.todo {
            return;
        }
        for r in &mut self.lista[..self.cantidad] {
            if a <= r.1 && r.0 <= b {
                *r = (r.0.min(a), r.1.max(b));
                return;
            }
        }
        if self.cantidad == MAX_RANGOS {
            self.todo = true;
            return;
        }
        self.lista[self.cantidad] = (a, b);
        self.cantidad += 1;
    }

    fn esta_vacio(&self) -> bool {
        self.cantidad == 0 && !self.todo
    }

    fn a_lote(&self, lote: &mut LoteTlb) {
        if self.todo {
            lote.agregar_rango(DirVirtual(0), DirVirtual(USUARIO_FIN));
            return;
        }
        for &(a, b) in &self.lista[..self.cantidad] {
            lote.agregar_rango(DirVirtual(a), DirVirtual(b));
        }
    }
}

// ---------------------------------------------------------------------------
// Regiones
// ---------------------------------------------------------------------------

/// Una región mapeada. Mide 64 bytes para que `MAX_REGIONES` quepan en un
/// bloque del montón (E-238); por eso los permisos van en un byte.
struct Region {
    inicio: u64,
    largo: u64,
    /// `mapeo::CRECE_ABAJO` y las demás opciones con que se mapeó.
    opciones: u32,
    /// `mapeo::LEER/ESCRIBIR/EJECUTAR` actuales.
    permisos: PermisosRegion,
    /// Lo más que se puede pedir (de los derechos de la manija de memoria).
    maximos: PermisosRegion,
    /// El objeto tal como se mapeó (puede ser una rebanada).
    memoria: Arc<ObjetoMemoria>,
    /// Desplazamiento en `memoria` de `inicio`.
    desplazamiento: u64,
    /// Página de la raíz de `memoria` que está en `inicio`.
    pagina_raiz: u64,
    registro: RegistroMapeo,
}

const _: () = assert!(size_of::<Region>() == 64);

/// `mapeo::PERMISOS` en un byte.
#[derive(Clone, Copy)]
struct PermisosRegion(u8);

const _: () = assert!(mapeo::PERMISOS <= u8::MAX as u32);

impl PermisosRegion {
    fn nuevos(permisos: u32) -> PermisosRegion {
        PermisosRegion((permisos & mapeo::PERMISOS) as u8)
    }

    fn valor(self) -> u32 {
        u32::from(self.0)
    }
}

impl Region {
    fn fin(&self) -> u64 {
        self.inicio + self.largo
    }

    fn raiz(&self) -> &Arc<ObjetoMemoria> {
        self.registro.raiz()
    }

    fn paginas(&self) -> u64 {
        self.largo / PAGINA
    }
}

/// Índice de la región que contiene `dir`.
fn buscar(regiones: &[Region], dir: u64) -> Option<usize> {
    let i = regiones.partition_point(|r| r.fin() <= dir);
    (i < regiones.len() && regiones[i].inicio <= dir).then_some(i)
}

/// Índice de la primera región que termina después de `dir`.
fn primera_desde(regiones: &[Region], dir: u64) -> usize {
    regiones.partition_point(|r| r.fin() <= dir)
}

/// Indica si `[a, b)` no toca ninguna región.
fn libre(regiones: &[Region], a: u64, b: u64) -> bool {
    let i = primera_desde(regiones, a);
    i == regiones.len() || regiones[i].inicio >= b
}

/// Opción interna de región (no es de `mapeo::*` ni la puede pedir un
/// programa): la región es la pila sombra de usuario de un hilo. Sus páginas
/// se instalan como pila sombra (`Permisos::PILA_SOMBRA`) y solo las
/// resuelven los accesos de pila sombra o las lecturas.
pub const OPCION_PILA_SOMBRA: u32 = 1 << 31;

/// Permisos de hoja para una región con `permisos` (`mapeo::*`) y `opciones`.
fn permisos_hoja(permisos: u32, opciones: u32, escribible: bool) -> Permisos {
    if opciones & OPCION_PILA_SOMBRA != 0 {
        // Una página de pila sombra tiene que ser privada (escribible por el
        // objeto): la página de ceros compartida nunca es pila sombra.
        return if escribible {
            Permisos::PILA_SOMBRA | Permisos::USUARIO
        } else {
            Permisos::LEER | Permisos::USUARIO
        };
    }
    let mut p = Permisos::LEER | Permisos::USUARIO;
    if permisos & mapeo::ESCRIBIR != 0 && escribible {
        p |= Permisos::ESCRIBIR;
    }
    if permisos & mapeo::EJECUTAR != 0 {
        p |= Permisos::EJECUTAR;
    }
    p
}

/// Permisos máximos de una región según los derechos de la manija de memoria.
pub fn maximos_de_derechos(derechos_memoria: u32) -> u32 {
    let mut m = 0;
    if derechos_memoria & derechos::LEER != 0 {
        m |= mapeo::LEER;
    }
    if derechos_memoria & derechos::ESCRIBIR != 0 {
        m |= mapeo::ESCRIBIR;
    }
    if derechos_memoria & derechos::EJECUTAR != 0 {
        m |= mapeo::EJECUTAR;
    }
    m
}

/// Escribir y ejecutar a la vez.
const W_X: u32 = mapeo::ESCRIBIR | mapeo::EJECUTAR;

/// Si `permisos` pide escribir y ejecutar a la vez y el proceso que llama
/// tiene levantada esa protección (`AnclaLevantar`). Si no la tiene, la
/// negación queda en el registro de seguridad.
fn w_x_permitido(permisos: u32, direccion: u64, largo: u64) -> bool {
    if permisos & W_X != W_X {
        return false;
    }
    if crate::tareas::proceso_actual().is_some_and(|p| p.levantada(proteccion_base::W_X)) {
        return true;
    }
    crate::seguridad::registrar_w_x(u64::from(permisos), direccion, largo);
    false
}

/// Comprueba permisos pedidos contra los máximos: W^X (salvo `w_x`), y todo
/// mapeo accesible es legible (el hardware no tiene escritura ni ejecución
/// sin lectura).
fn validar_permisos(permisos: u32, maximos: u32, w_x: bool) -> Result<(), Error> {
    if permisos & !mapeo::PERMISOS != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if permisos & W_X == W_X && !w_x {
        return Err(Error::ArgumentoInvalido);
    }
    if permisos != 0 && maximos & mapeo::LEER == 0 {
        return Err(Error::SinDerechos);
    }
    if permisos & !maximos & (mapeo::ESCRIBIR | mapeo::EJECUTAR) != 0 {
        return Err(Error::SinDerechos);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Zonas
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClaseZona {
    Unica,
    Huesped,
    Anfitriona,
}

/// Tablas de una zona, bajo `Zona::tablas`.
struct Tablas {
    /// U (única o huésped) o R_A (anfitriona).
    raiz: TablaPaginas,
    /// G (solo la zona huésped).
    huesped: Option<TablaPaginas>,
    /// Anfitriona: zonas principales cuya U apunta sus tablas de nivel 3.
    miembros: Vec<Weak<Zona>>,
    /// La U de una zona huésped no es dueña de ninguna ranura del PML4.
    raiz_ajena: bool,
}

impl Drop for Tablas {
    fn drop(&mut self) {
        if self.raiz_ajena {
            // Las tablas de nivel 3 son de G o de R_A: se sueltan sin liberar.
            for i in 0..RANURAS_BAJAS {
                self.raiz.soltar_entrada_raiz(i);
            }
        }
    }
}

/// Una zona de un espacio. Ver la documentación del módulo.
pub(super) struct Zona {
    clase: ClaseZona,
    /// Tramos de direcciones donde puede haber regiones (el segundo puede ser vacío).
    tramos: [(u64, u64); 2],
    regiones: Cerrojo<Vec<Region>>,
    /// Sube antes de quitar o restringir entradas de las tablas.
    secuencia: AtomicU64,
    tablas: Cerrojo<Tablas>,
    /// Raíz U o R_A y su identificador de PCID.
    raiz: DirFisica,
    id: u64,
    /// Raíz G y su identificador (zona huésped).
    huesped: Option<(DirFisica, u64)>,
    /// CPU que tienen cargada U o G (zonas principales).
    mascara: MascaraCpus,
    /// Espacios excluidos del respaldo que usan esta zona (una anfitriona
    /// puede ser de varios): con alguno, lo mapeado en ella no sale.
    excluidos: AtomicU32,
    /// Espacios sin cerrar que la usan. El último que se cierra la vacía (E-241).
    usuarios: AtomicU32,
    /// Ya no la usa ningún proceso: no acepta regiones. Se pone y se mira con
    /// el cerrojo de regiones.
    cerrada: AtomicBool,
    /// Dirección de la página de tiempo, si vive en esta zona (0 = sin
    /// mapear): una sola para todos los que comparten una anfitriona.
    pagina_tiempo: AtomicU64,
    /// Direcciones registradas con `FutexCompartido`, en orden.
    futex_compartidos: CandadoLectura<Vec<u64>>,
    /// Cuántas hay, para no tomar el candado cuando no hay ninguna.
    cantidad_futex: AtomicU32,
}

impl Zona {
    fn nueva(clase: ClaseZona, tramos: [(u64, u64); 2]) -> Result<Arc<Zona>, Error> {
        let raiz = TablaPaginas::nueva_usuario()?;
        let huesped = if clase == ClaseZona::Huesped { Some(TablaPaginas::nueva_usuario()?) } else { None };
        let dir_raiz = raiz.raiz();
        let info_huesped = huesped.as_ref().map(|g| (g.raiz(), nuevo_id_raiz()));
        let tablas = Tablas { raiz, huesped, miembros: Vec::new(), raiz_ajena: clase == ClaseZona::Huesped };
        Ok(Arc::new(Zona {
            clase,
            tramos,
            regiones: Cerrojo::new(Vec::new()),
            secuencia: AtomicU64::new(0),
            tablas: Cerrojo::new(tablas),
            raiz: dir_raiz,
            id: nuevo_id_raiz(),
            huesped: info_huesped,
            mascara: MascaraCpus::vacia(),
            excluidos: AtomicU32::new(0),
            usuarios: AtomicU32::new(1),
            cerrada: AtomicBool::new(false),
            pagina_tiempo: AtomicU64::new(0),
            futex_compartidos: CandadoLectura::new(Vec::new()),
            cantidad_futex: AtomicU32::new(0),
        }))
    }

    /// Olvida los futex compartidos de `[a, b)`, que se está desmapeando.
    fn olvidar_futex(&self, a: u64, b: u64) {
        if self.cantidad_futex.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut lista = self.futex_compartidos.escribir();
        let (i, j) = (lista.partition_point(|&d| d < a), lista.partition_point(|&d| d < b));
        lista.drain(i..j);
        self.cantidad_futex.store(lista.len() as u32, Ordering::Release);
    }

    /// Indica si la usa algún proceso excluido del respaldo.
    pub(super) fn tiene_excluidos(&self) -> bool {
        self.excluidos.load(Ordering::Acquire) != 0
    }

    fn contiene(&self, a: u64, b: u64) -> bool {
        self.tramos.iter().any(|&(t0, t1)| t0 < t1 && a >= t0 && b <= t1)
    }

    fn toca(&self, a: u64, b: u64) -> bool {
        self.tramos.iter().any(|&(t0, t1)| t0 < t1 && a < t1 && t0 < b)
    }

    /// Crea la entrada del PML4 de `virt` si falta (y la refleja en las raíces
    /// que la comparten). Después se puede mapear por `Tablas::raiz`.
    fn asegurar_ranura(&self, t: &mut Tablas, virt: u64) -> Result<(), Error> {
        let ranura = (virt / RANURA) as usize;
        if t.raiz.entrada_raiz(ranura) != 0 {
            return Ok(());
        }
        match self.clase {
            ClaseZona::Unica => Ok(()),
            ClaseZona::Huesped => {
                let g = t.huesped.as_mut().expect("memoria: zona huésped sin raíz G");
                let e = g.preparar_entrada_raiz(ranura)?;
                // SEGURIDAD: la tabla de nivel 3 es de G, que vive en las mismas
                // `Tablas` que U; `Tablas::drop` suelta las ranuras de U antes
                // de que G se destruya.
                unsafe { t.raiz.compartir_entrada_raiz(ranura, e) };
                Ok(())
            }
            ClaseZona::Anfitriona => {
                let e = t.raiz.preparar_entrada_raiz(ranura)?;
                t.miembros.retain(|m| m.strong_count() > 0);
                for m in &t.miembros {
                    if let Some(zona) = m.upgrade() {
                        let mut tm = zona.tablas.lock();
                        // SEGURIDAD: la tabla de nivel 3 es de R_A (esta zona);
                        // la U del miembro es `raiz_ajena` y la suelta sin
                        // liberarla al destruirse.
                        unsafe { tm.raiz.compartir_entrada_raiz(ranura, e) };
                    }
                }
                Ok(())
            }
        }
    }

    /// Vacía `rangos` y lo de `lote` en todas las raíces que ven esta zona, y
    /// después libera los marcos de `lote`.
    fn vaciar(&self, t: &Tablas, rangos: &Rangos, mut lote: LoteTlb) {
        if rangos.esta_vacio() && lote.esta_vacio() {
            return;
        }
        rangos.a_lote(&mut lote);
        match self.clase {
            ClaseZona::Unica | ClaseZona::Huesped => {
                lote.ejecutar_espacios(&mut core::iter::once((self.raiz, self.id)).chain(self.huesped));
            }
            // R_A nunca se carga: solo la ven las raíces de los miembros.
            ClaseZona::Anfitriona => {
                let miembros = t.miembros.iter().filter_map(Weak::upgrade);
                lote.ejecutar_espacios(&mut miembros.map(|zona| (zona.raiz, zona.id)));
            }
        }
    }

    /// Quita o restringe las hojas de `[a, b)` (lo pide un objeto de memoria
    /// con su cerrojo tomado) y vacía el TLB antes de volver.
    pub(super) fn cambiar_entradas(&self, a: u64, b: u64, accion: AccionTablas) {
        let mut t = self.tablas.lock();
        let mut rangos = Rangos::nuevo();
        t.raiz.recorrer(DirVirtual(a), DirVirtual(b), &mut |v, entrada| {
            match accion {
                AccionTablas::Quitar => {
                    entrada.reemplazar(0);
                }
                AccionTablas::SoloLectura => {
                    if entrada.valor() & bits::ESCRIBIBLE == 0 {
                        return;
                    }
                    entrada.quitar_bits(bits::ESCRIBIBLE);
                }
            }
            rangos.agregar(v.0, v.0 + PAGINA);
        });
        self.vaciar(&*t, &rangos, LoteTlb::nuevo());
    }

    /// Limpia el bit ACCEDIDA de `virt` si traduce a `dir`; dice si estaba.
    /// No vacía el TLB: si el procesador no vuelve a ponerlo, la página
    /// parece sin uso y se recupera; el costo es un fallo más, no un error.
    pub(super) fn limpiar_accedida(&self, virt: u64, dir: DirFisica) -> bool {
        let mut t = self.tablas.lock();
        match t.raiz.entrada_mut(DirVirtual(virt)) {
            Some(e) if e.presente() && e.direccion() == dir => e.limpiar_accedida(),
            _ => false,
        }
    }

    /// Instala `fisica` en `virt` con `permisos`. Si ya había otra hoja la
    /// reemplaza; si es el mismo marco ajusta los permisos.
    fn instalar(&self, t: &mut Tablas, virt: u64, fisica: DirFisica, permisos: Permisos, cache: Cache) -> Result<(), Error> {
        self.asegurar_ranura(t, virt)?;
        let v = DirVirtual(virt);
        let actual = t.raiz.entrada_mut(v).filter(|e| e.presente()).map(|e| (e.direccion(), e.permisos()));
        let mut rangos = Rangos::nuevo();
        rangos.agregar(virt, virt + PAGINA);
        match actual {
            None => t.raiz.mapear(v, fisica, permisos, cache),
            Some((dir, antes)) if dir == fisica => {
                if antes == permisos {
                    return Ok(());
                }
                let restringe = (antes.contiene(Permisos::ESCRIBIR) && !permisos.contiene(Permisos::ESCRIBIR))
                    || (antes.contiene(Permisos::EJECUTAR) && !permisos.contiene(Permisos::EJECUTAR));
                t.raiz.proteger(v, permisos)?;
                // Ampliar no exige vaciar: el procesador vuelve a leer la
                // entrada al fallar por permisos.
                if restringe {
                    self.vaciar(t, &rangos, LoteTlb::nuevo());
                }
                Ok(())
            }
            Some(_) => {
                t.raiz.desmapear(v);
                self.vaciar(t, &rangos, LoteTlb::nuevo());
                t.raiz.mapear(v, fisica, permisos, cache)
            }
        }
    }

    /// Quita las hojas de `[a, b)`, poda tablas vacías y vacía el TLB. Si se
    /// quitó algo se vacía el rango entero: las tablas podadas pueden estar en
    /// las cachés de recorrido aunque no quedaran hojas. Sin hojas ni tablas
    /// quitadas no hay nada que vaciar: el procesador no guarda entradas no
    /// presentes, y quien quitó una presente ya vació antes de soltar `tablas`.
    fn limpiar_tablas(&self, a: u64, b: u64) {
        if a >= b {
            return;
        }
        let mut t = self.tablas.lock();
        let mut rangos = Rangos::nuevo();
        let mut vistas = 0u64;
        t.raiz.recorrer(DirVirtual(a), DirVirtual(b), &mut |_, entrada| {
            entrada.reemplazar(0);
            vistas += 1;
            if vistas % 512 == 0 {
                preferencia();
            }
        });
        let mut lote = LoteTlb::nuevo();
        t.raiz.liberar_tablas_vacias_bajo_raiz(DirVirtual(a), DirVirtual(b), &mut lote);
        if vistas > 0 || !lote.esta_vacio() {
            rangos.agregar(a, b);
        }
        self.vaciar(&*t, &rangos, lote);
    }

    /// Restringe las hojas de `[a, b)` a `permisos` (`mapeo::*`; 0 las quita).
    fn restringir_tablas(&self, a: u64, b: u64, permisos: u32) {
        let mut t = self.tablas.lock();
        let mut rangos = Rangos::nuevo();
        t.raiz.recorrer(DirVirtual(a), DirVirtual(b), &mut |v, entrada| {
            if permisos == 0 {
                entrada.reemplazar(0);
            } else {
                let e = entrada.valor();
                let quitar = if permisos & mapeo::ESCRIBIR == 0 { e & bits::ESCRIBIBLE } else { 0 };
                let poner = if permisos & mapeo::EJECUTAR == 0 { !e & bits::NO_EJECUTAR } else { 0 };
                if quitar == 0 && poner == 0 {
                    return;
                }
                if quitar != 0 {
                    entrada.quitar_bits(quitar);
                }
                if poner != 0 {
                    entrada.poner_bits(poner);
                }
            }
            rangos.agregar(v.0, v.0 + PAGINA);
        });
        self.vaciar(&*t, &rangos, LoteTlb::nuevo());
    }

    /// Parte la región que contiene `x` (si `x` cae dentro y no en su borde)
    /// en dos regiones iguales en todo lo demás.
    fn partir_en(self: &Arc<Self>, regiones: &mut Vec<Region>, x: u64) -> Result<(), Error> {
        let Some(i) = buscar(regiones, x) else {
            return Ok(());
        };
        if regiones[i].inicio == x {
            return Ok(());
        }
        if regiones.len() >= MAX_REGIONES {
            return Err(Error::SinRecursos);
        }
        regiones.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let r = &regiones[i];
        let corte = (x - r.inicio) / PAGINA;
        let registro = r.raiz().registrar_mapeo(self, x, r.pagina_raiz + corte, r.paginas() - corte)?;
        let nueva = Region {
            inicio: x,
            largo: r.fin() - x,
            permisos: r.permisos,
            maximos: r.maximos,
            opciones: r.opciones,
            memoria: r.memoria.clone(),
            desplazamiento: r.desplazamiento + corte * PAGINA,
            pagina_raiz: r.pagina_raiz + corte,
            registro,
        };
        let r = &mut regiones[i];
        r.largo = x - r.inicio;
        r.raiz().actualizar_mapeo(r.registro.id(), r.inicio, r.pagina_raiz, r.paginas());
        regiones.insert(i + 1, nueva);
        Ok(())
    }

    /// Quita las regiones de `[a, b)` (partiendo las de los bordes) y las
    /// devuelve para soltarlas sin cerrojos. Las tablas quedan limpias.
    fn quitar_rango(self: &Arc<Self>, regiones: &mut Vec<Region>, a: u64, b: u64) -> Result<Vec<Region>, Error> {
        self.partir_en(regiones, a)?;
        self.partir_en(regiones, b)?;
        let i = primera_desde(regiones, a);
        let mut j = i;
        while j < regiones.len() && regiones[j].inicio < b {
            j += 1;
        }
        let mut sacadas = Vec::new();
        sacadas.try_reserve_exact(j - i).map_err(|_| Error::SinMemoria)?;
        if i == j {
            return Ok(sacadas);
        }
        // Primero las tablas: mientras el objeto todavía tiene registrado el
        // mapeo, ninguna operación suya puede dejar una hoja vieja con permisos de más.
        self.secuencia.fetch_add(1, Ordering::AcqRel);
        self.limpiar_tablas(a, b);
        self.olvidar_futex(a, b);
        sacadas.extend(regiones.drain(i..j));
        Ok(sacadas)
    }

    /// Elige una dirección libre para `largo` bytes, al azar, con guardas.
    fn elegir_direccion(&self, regiones: &[Region], largo: u64, sugerencia: u64) -> Option<u64> {
        if sugerencia != 0 && sugerencia % PAGINA == 0 {
            if let Some(fin) = sugerencia.checked_add(largo)
                && self.contiene(sugerencia, fin)
                && libre(regiones, sugerencia.saturating_sub(GUARDA), fin.saturating_add(GUARDA))
            {
                return Some(sugerencia);
            }
        }
        let necesario = largo.checked_add(2 * GUARDA)?;
        let huecos: [u64; 2] = core::array::from_fn(|k| {
            let (t0, t1) = self.tramos[k];
            if t1 > t0 && t1 - t0 >= necesario { (t1 - t0 - necesario) / PAGINA + 1 } else { 0 }
        });
        let total = huecos[0] + huecos[1];
        if total == 0 {
            return None;
        }
        for _ in 0..INTENTOS_AZAR {
            let mut k = crate::azar::u64_aleatorio() % total;
            let tramo = if k < huecos[0] { 0 } else { 1 };
            if tramo == 1 {
                k -= huecos[0];
            }
            let a = self.tramos[tramo].0 + GUARDA + k * PAGINA;
            if libre(regiones, a - GUARDA, a + largo + GUARDA) {
                return Some(a);
            }
        }
        // Espacio fragmentado: primer hueco que alcance.
        for &(t0, t1) in &self.tramos {
            if t1 <= t0 {
                continue;
            }
            let mut cursor = t0;
            let mut i = primera_desde(regiones, t0);
            loop {
                let siguiente = if i < regiones.len() { regiones[i].inicio.min(t1) } else { t1 };
                if siguiente >= cursor && siguiente - cursor >= necesario {
                    return Some(cursor + GUARDA);
                }
                if i >= regiones.len() || regiones[i].inicio >= t1 {
                    break;
                }
                cursor = cursor.max(regiones[i].fin());
                i += 1;
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Espacio
// ---------------------------------------------------------------------------

/// Resultado de intentar resolver un fallo en un espacio.
pub(super) enum Resolucion {
    Resuelta,
    /// No hay región (o la zona no se ve desde la raíz cargada).
    NoMapeado,
    /// Hay región pero no permite el acceso.
    Permiso,
    /// Hay que esperar al paginador o al respaldo y reintentar.
    Esperar(Espera),
    SinMemoria(Error),
    Paginador(Error),
}

/// Acceso que provocó el fallo o que pide `Confirmar`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Pedido {
    Leer,
    Escribir,
    Ejecutar,
    /// Acceso de pila sombra (bit SS del código de error de #PF): solo lo
    /// resuelve una región de pila sombra.
    PilaSombra,
    /// Llenar según los permisos de la región.
    Confirmar,
}

/// Espacio de direcciones de un proceso. Ver la documentación del módulo.
pub struct Espacio {
    id: u64,
    senales: Senales,
    /// Zona única o zona huésped (dueña de U y G).
    principal: Arc<Zona>,
    /// Zona anfitriona (procesos con huésped).
    anfitriona: Option<Arc<Zona>>,
    /// Ranuras del PML4 de la zona huésped.
    ranuras_huesped: Option<(u32, u32)>,
    /// La zona anfitriona nació con otro espacio (`PROCESO_ANFITRION_COMPARTIDO`).
    anfitriona_ajena: bool,
    /// Ya soltó sus zonas (`cerrar`).
    cerrado: AtomicBool,
    /// Fallos de página atendidos en este espacio.
    fallos: AtomicU64,
    /// Proceso del que depende la memoria del sistema (paginadores, política):
    /// sus fallos pueden usar la reserva de emergencia.
    critico: AtomicBool,
    /// Sus páginas no salen a un respaldo. Lo comparten las memorias que creó.
    exclusion: Arc<AtomicBool>,
}

/// Tramos de la zona huésped y de la anfitriona para las ranuras `[i, f)`. Con
/// `i > f` dan la vuelta: la huésped es `[0, f)` e `[i, 256)` y la anfitriona
/// queda en medio.
fn tramos_huesped(ranuras: (u32, u32)) -> Result<([(u64, u64); 2], [(u64, u64); 2]), Error> {
    let (i, f) = if ranuras == (0, 0) { (0u64, HUESPED_FIN / RANURA) } else { (u64::from(ranuras.0), u64::from(ranuras.1)) };
    if i == f || i.max(f) > RANURAS_BAJAS as u64 {
        return Err(Error::ArgumentoInvalido);
    }
    let tramo = |a: u64, b: u64| {
        let (a, b) = ((a * RANURA).max(USUARIO_INICIO), b * RANURA);
        if a < b { (a, b) } else { (0, 0) }
    };
    let en_medio = [tramo(i.min(f), i.max(f)), (0, 0)];
    let a_los_lados = [tramo(0, i.min(f)), tramo(i.max(f), RANURAS_BAJAS as u64)];
    let (huesped, anfitriona) = if i < f { (en_medio, a_los_lados) } else { (a_los_lados, en_medio) };
    if [huesped, anfitriona].contains(&[(0, 0); 2]) {
        // Los dos códigos necesitan dónde vivir.
        return Err(Error::ArgumentoInvalido);
    }
    Ok((huesped, anfitriona))
}

/// Memoria de solo lectura con la página de tiempo (la misma para todos).
static MEMORIA_TIEMPO: Una<Arc<ObjetoMemoria>> = Una::new();

/// Memoria física de solo lectura con la página de tiempo del sistema.
pub fn memoria_pagina_tiempo() -> Arc<ObjetoMemoria> {
    MEMORIA_TIEMPO
        .obtener_o_iniciar(|| {
            ObjetoMemoria::nueva_fisica_nucleo(crate::reloj::pagina_tiempo::marco_fisico(), 1, Cache::Normal, true)
        })
        .clone()
}

impl Espacio {
    fn construir(
        principal: Arc<Zona>,
        anfitriona: Option<Arc<Zona>>,
        ranuras_huesped: Option<(u32, u32)>,
        anfitriona_ajena: bool,
    ) -> Arc<Espacio> {
        Arc::new(Espacio {
            id: crate::objetos::nuevo_id(),
            senales: Senales::new(0),
            principal,
            anfitriona,
            ranuras_huesped,
            anfitriona_ajena,
            cerrado: AtomicBool::new(false),
            fallos: AtomicU64::new(0),
            critico: AtomicBool::new(false),
            exclusion: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Espacio nuevo y vacío. Con `con_huesped = Some((inicio, fin))` tiene
    /// zona huésped en esas ranuras del PML4 (`(0, 0)` = la mitad baja del
    /// espacio de usuario; ver `tramos_huesped`) y una zona anfitriona propia.
    pub fn nuevo(con_huesped: Option<(u32, u32)>) -> Result<Arc<Espacio>, Error> {
        let Some(ranuras) = con_huesped else {
            let principal = Zona::nueva(ClaseZona::Unica, [(USUARIO_INICIO, USUARIO_FIN), (0, 0)])?;
            return Ok(Self::construir(principal, None, None, false));
        };
        let (huesped, anfitrion) = tramos_huesped(ranuras)?;
        let principal = Zona::nueva(ClaseZona::Huesped, huesped)?;
        let anfitriona = Zona::nueva(ClaseZona::Anfitriona, anfitrion)?;
        Self::unir(&anfitriona, &principal)?;
        Ok(Self::construir(principal, Some(anfitriona), Some(ranuras), false))
    }

    /// Espacio con zona huésped que comparte la zona anfitriona de `otro`
    /// (`PROCESO_ANFITRION_COMPARTIDO`). Las ranuras de la zona huésped deben
    /// ser las mismas que las de `otro`. `otro` puede estar cerrado si algún
    /// espacio sin cerrar usa esa zona; si no, `EstadoIncorrecto`.
    pub fn nuevo_con_anfitriona(ranuras: (u32, u32), otro: &Espacio) -> Result<Arc<Espacio>, Error> {
        let anfitriona = otro.anfitriona.clone().ok_or(Error::ArgumentoInvalido)?;
        let normalizar = |r: (u32, u32)| if r == (0, 0) { (0, (HUESPED_FIN / RANURA) as u32) } else { r };
        if otro.ranuras_huesped.map(normalizar) != Some(normalizar(ranuras)) {
            return Err(Error::ArgumentoInvalido);
        }
        let (huesped, _) = tramos_huesped(ranuras)?;
        let principal = Zona::nueva(ClaseZona::Huesped, huesped)?;
        Self::unir(&anfitriona, &principal)?;
        // En 0 ya la vació el último: no se vuelve a usar.
        anfitriona
            .usuarios
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| if n == 0 { None } else { n.checked_add(1) })
            .map_err(|_| Error::EstadoIncorrecto)?;
        Ok(Self::construir(principal, Some(anfitriona), Some(ranuras), true))
    }

    /// Hace que la U de `principal` apunte las tablas de `anfitriona`.
    fn unir(anfitriona: &Arc<Zona>, principal: &Arc<Zona>) -> Result<(), Error> {
        let mut ta = anfitriona.tablas.lock();
        ta.miembros.retain(|m| m.strong_count() > 0);
        ta.miembros.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        {
            let mut tp = principal.tablas.lock();
            for i in 0..RANURAS_BAJAS {
                let e = ta.raiz.entrada_raiz(i);
                if e & bits::PRESENTE != 0 {
                    // SEGURIDAD: la tabla de nivel 3 es de R_A; la U de la zona
                    // principal es `raiz_ajena` y no la libera.
                    unsafe { tp.raiz.compartir_entrada_raiz(i, e) };
                }
            }
        }
        ta.miembros.push(Arc::downgrade(principal));
        Ok(())
    }

    /// Indica si tiene zona huésped.
    pub fn tiene_huesped(&self) -> bool {
        self.principal.clase == ClaseZona::Huesped
    }

    /// Carga este espacio en la CPU actual: la raíz unificada U o, con
    /// `huesped`, la raíz huésped G. Con interrupciones apagadas.
    pub fn activar_en_esta_cpu(&self, huesped: bool) {
        let (raiz, id) = if huesped {
            self.principal.huesped.expect("memoria: se pidió la raíz huésped de un espacio sin zona huésped")
        } else {
            (self.principal.raiz, self.principal.id)
        };
        self.principal.mascara.poner(cpu_actual());
        // La CPU debe figurar en la máscara antes de que pueda usar las
        // tablas (pareja de la barrera de `LoteTlb::ejecutar_espacios`).
        fence(Ordering::SeqCst);
        pcid::cargar_espacio(raiz, id);
    }

    /// Deja de usar este espacio en la CPU actual. Si sigue cargado, carga la
    /// tabla del núcleo. Con interrupciones apagadas.
    pub fn desactivar_en_esta_cpu(&self) {
        let (_, id) = pcid::espacio_actual();
        let es_mio = id == self.principal.id || self.principal.huesped.is_some_and(|(_, g)| g == id);
        if es_mio {
            pcid::cargar_espacio(raiz_nucleo(), pcid::ID_NUCLEO);
        }
        self.principal.mascara.quitar(cpu_actual());
    }

    /// Zona donde está `dir`, si alguna.
    fn zona_de(&self, dir: u64) -> Option<&Arc<Zona>> {
        let fin = dir.checked_add(1)?;
        if self.principal.contiene(dir, fin) {
            return Some(&self.principal);
        }
        self.anfitriona.as_ref().filter(|z| z.contiene(dir, fin))
    }

    /// Zonas que tocan `[a, b)`.
    fn zonas_en(&self, a: u64, b: u64) -> impl Iterator<Item = &Arc<Zona>> {
        core::iter::once(&self.principal).chain(self.anfitriona.iter()).filter(move |z| z.toca(a, b))
    }

    /// Valida un rango de usuario alineado y devuelve su fin.
    fn rango(direccion: u64, largo: u64) -> Result<u64, Error> {
        if direccion % PAGINA != 0 || largo == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let largo = alinear_arriba(largo, PAGINA).ok_or(Error::FueraDeRango)?;
        let fin = direccion.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if direccion < USUARIO_INICIO || fin > USUARIO_FIN {
            return Err(Error::FueraDeRango);
        }
        Ok(fin)
    }

    // --- Mapear y desmapear -------------------------------------------------

    /// Mapea `[desplazamiento, desplazamiento + largo)` de `memoria` con
    /// `opciones` (`mapeo::*`) y devuelve la dirección. `derechos_memoria`
    /// son los de la manija de memoria (deciden los permisos máximos).
    pub fn mapear(
        &self,
        opciones: u32,
        direccion: u64,
        memoria: &Arc<ObjetoMemoria>,
        derechos_memoria: u32,
        desplazamiento: u64,
        largo: u64,
    ) -> Result<u64, Error> {
        let conocidas = mapeo::PERMISOS
            | mapeo::FIJA
            | mapeo::FIJA_REEMPLAZAR
            | mapeo::CONFIRMAR
            | mapeo::CRECE_ABAJO
            | mapeo::ZONA_HUESPED;
        if opciones & !conocidas != 0 || largo == 0 || desplazamiento % PAGINA != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let permisos = opciones & mapeo::PERMISOS;
        let maximos = maximos_de_derechos(derechos_memoria);
        validar_permisos(permisos, maximos, w_x_permitido(permisos, direccion, largo))?;
        let largo = alinear_arriba(largo, PAGINA).ok_or(Error::FueraDeRango)?;
        let fin_objeto = desplazamiento.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if fin_objeto > alinear_arriba(memoria.tamano(), PAGINA).ok_or(Error::FueraDeRango)? {
            return Err(Error::FueraDeRango);
        }
        let zona = if opciones & mapeo::ZONA_HUESPED != 0 {
            if !self.tiene_huesped() {
                return Err(Error::ArgumentoInvalido);
            }
            &self.principal
        } else {
            self.anfitriona.as_ref().unwrap_or(&self.principal)
        };
        let fija = opciones & (mapeo::FIJA | mapeo::FIJA_REEMPLAZAR) != 0;
        let inicio = self.mapear_en(zona, opciones, fija, direccion, memoria, maximos, desplazamiento, largo)?;
        if opciones & mapeo::CONFIRMAR != 0 && permisos != 0 {
            if let Err(e) = self.poblar(zona, inicio, inicio + largo) {
                // Lo pedido no se pudo confirmar: no queda a medias.
                let _ = self.desmapear(inicio, largo);
                return Err(e);
            }
        }
        Ok(inicio)
    }

    #[allow(clippy::too_many_arguments)]
    fn mapear_en(
        &self,
        zona: &Arc<Zona>,
        opciones: u32,
        fija: bool,
        direccion: u64,
        memoria: &Arc<ObjetoMemoria>,
        maximos: u32,
        desplazamiento: u64,
        largo: u64,
    ) -> Result<u64, Error> {
        let (raiz, base) = memoria.raiz_arc();
        let mut sacadas = Vec::new();
        let resultado = (|| -> Result<u64, Error> {
            let mut regiones = zona.regiones.lock();
            if zona.cerrada.load(Ordering::Acquire) {
                return Err(Error::EstadoIncorrecto);
            }
            if regiones.len() >= MAX_REGIONES {
                return Err(Error::SinRecursos);
            }
            let inicio = if fija {
                let fin = Self::rango(direccion, largo)?;
                if !zona.contiene(direccion, fin) {
                    return Err(Error::FueraDeRango);
                }
                if !libre(&regiones, direccion, fin) {
                    if opciones & mapeo::FIJA_REEMPLAZAR == 0 {
                        return Err(Error::YaExiste);
                    }
                    sacadas = zona.quitar_rango(&mut regiones, direccion, fin)?;
                }
                direccion
            } else {
                zona.elegir_direccion(&regiones, largo, direccion).ok_or(Error::SinMemoria)?
            };
            regiones.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            let pagina_raiz = base + desplazamiento / PAGINA;
            let registro = raiz.registrar_mapeo(zona, inicio, pagina_raiz, largo / PAGINA)?;
            let region = Region {
                inicio,
                largo,
                permisos: PermisosRegion::nuevos(opciones),
                maximos: PermisosRegion::nuevos(maximos),
                opciones: opciones & (mapeo::CRECE_ABAJO | mapeo::ZONA_HUESPED | OPCION_PILA_SOMBRA),
                memoria: memoria.clone(),
                desplazamiento,
                pagina_raiz,
                registro,
            };
            let i = primera_desde(&regiones, inicio);
            regiones.insert(i, region);
            Ok(inicio)
        })();
        // Lo reemplazado se suelta sin cerrojos, haya salido bien o no.
        soltar_regiones(sacadas);
        resultado
    }

    /// Quita los mapeos de `[direccion, direccion + largo)`.
    pub fn desmapear(&self, direccion: u64, largo: u64) -> Result<(), Error> {
        let fin = Self::rango(direccion, largo)?;
        for zona in self.zonas_en(direccion, fin) {
            let sacadas = {
                let mut regiones = zona.regiones.lock();
                zona.quitar_rango(&mut regiones, direccion, fin)?
            };
            soltar_regiones(sacadas);
        }
        Ok(())
    }

    /// Mapea `memoria` entera como pila sombra de usuario de un hilo (lo usa
    /// `tareas` al arrancar un hilo de usuario) en una dirección elegida por
    /// el espacio, con guardas a los lados. Las páginas se llenan por demanda
    /// con los accesos de pila sombra; el programa solo puede leerlas.
    pub fn mapear_pila_sombra(&self, memoria: &Arc<ObjetoMemoria>) -> Result<u64, Error> {
        let largo = alinear_arriba(memoria.tamano(), PAGINA).ok_or(Error::FueraDeRango)?;
        if largo == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let zona = self.anfitriona.as_ref().unwrap_or(&self.principal);
        memoria.raiz_y_base().0.no_sacar();
        self.mapear_en(zona, mapeo::LEER | OPCION_PILA_SOMBRA, false, 0, memoria, mapeo::LEER, 0, largo)
    }

    /// Quita la pila sombra de usuario que `mapear_pila_sombra` puso en
    /// `direccion`, solo si sigue ahí la misma (el programa pudo quitarla y
    /// mapear otra cosa en su lugar).
    pub fn desmapear_pila_sombra(&self, direccion: u64, memoria: &Arc<ObjetoMemoria>) {
        for zona in [Some(&self.principal), self.anfitriona.as_ref()].into_iter().flatten() {
            let sacadas = {
                let mut regiones = zona.regiones.lock();
                let Some(i) = buscar(&regiones, direccion) else {
                    continue;
                };
                let r = &regiones[i];
                if r.inicio != direccion || r.opciones & OPCION_PILA_SOMBRA == 0 || !Arc::ptr_eq(&r.memoria, memoria) {
                    continue;
                }
                let fin = r.fin();
                match zona.quitar_rango(&mut regiones, direccion, fin) {
                    Ok(sacadas) => sacadas,
                    Err(_) => continue,
                }
            };
            soltar_regiones(sacadas);
        }
    }

    /// Cambia los permisos de `[direccion, direccion + largo)`, que debe estar
    /// cubierto por regiones de una sola zona. Restringir actualiza las tablas
    /// enseguida; ampliar se aplica en el próximo fallo.
    pub fn proteger(&self, direccion: u64, largo: u64, permisos: u32) -> Result<(), Error> {
        let fin = Self::rango(direccion, largo)?;
        if permisos & !mapeo::PERMISOS != 0 {
            return Err(Error::ArgumentoInvalido);
        }
        let w_x = w_x_permitido(permisos, direccion, largo);
        let zona = self.zona_de(direccion).ok_or(Error::NoEncontrado)?;
        if !zona.contiene(direccion, fin) {
            return Err(Error::ArgumentoInvalido);
        }
        let mut regiones = zona.regiones.lock();
        // Todo cubierto y permitido antes de cambiar nada.
        let mut cursor = direccion;
        let mut i = primera_desde(&regiones, direccion);
        while cursor < fin {
            let r = regiones.get(i).filter(|r| r.inicio <= cursor).ok_or(Error::NoEncontrado)?;
            validar_permisos(permisos, r.maximos.valor(), w_x)?;
            cursor = r.fin();
            i += 1;
        }
        zona.partir_en(&mut regiones, direccion)?;
        zona.partir_en(&mut regiones, fin)?;
        let i = primera_desde(&regiones, direccion);
        let mut restringe = false;
        for r in regiones[i..].iter_mut().take_while(|r| r.inicio < fin) {
            if r.permisos.valor() & !permisos != 0 {
                restringe = true;
            }
            r.permisos = PermisosRegion::nuevos(permisos);
        }
        if restringe {
            zona.secuencia.fetch_add(1, Ordering::AcqRel);
            zona.restringir_tablas(direccion, fin, permisos);
        }
        Ok(())
    }

    /// Operación de `EspacioOperar` sobre `[direccion, direccion + largo)`,
    /// que debe estar cubierto por regiones.
    pub fn operar(&self, operacion: OperacionMemoria, direccion: u64, largo: u64) -> Result<(), Error> {
        let fin = Self::rango(direccion, largo)?;
        if operacion == OperacionMemoria::Confirmar {
            for zona in self.zonas_en(direccion, fin) {
                self.poblar(zona, direccion, fin)?;
            }
            return Ok(());
        }
        // Se juntan los tramos con el cerrojo y se operan sin él (las
        // operaciones de objetos pueden esperar al paginador).
        let mut tramos: Vec<(Arc<ObjetoMemoria>, u64, u64)> = Vec::new();
        let mut cubierto = 0u64;
        for zona in self.zonas_en(direccion, fin) {
            let regiones = zona.regiones.lock();
            let i = primera_desde(&regiones, direccion);
            for r in regiones[i..].iter().take_while(|r| r.inicio < fin) {
                let a = r.inicio.max(direccion);
                let b = r.fin().min(fin);
                let escribe = matches!(operacion, OperacionMemoria::Descartar | OperacionMemoria::Cero);
                if escribe && r.permisos.valor() & mapeo::ESCRIBIR == 0 {
                    return Err(Error::SinDerechos);
                }
                tramos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                tramos.push((r.memoria.clone(), r.desplazamiento + (a - r.inicio), b - a));
                cubierto += b - a;
            }
        }
        if cubierto != fin - direccion {
            return Err(Error::NoEncontrado);
        }
        for (memoria, desplazamiento, largo) in tramos {
            memoria.operar(operacion, desplazamiento, largo)?;
        }
        Ok(())
    }

    /// Llena las tablas de `[a, b)` según los permisos de cada región.
    fn poblar(&self, zona: &Arc<Zona>, a: u64, b: u64) -> Result<(), Error> {
        let mut dir = alinear_abajo(a, PAGINA);
        while dir < b {
            if !zona.contiene(dir, dir + PAGINA) {
                dir += PAGINA;
                continue;
            }
            let mut paciencia = Paciencia::nueva();
            loop {
                match self.resolver_en(zona, dir, Pedido::Confirmar, paciencia.usar_reserva()) {
                    Resolucion::Resuelta => break,
                    Resolucion::Esperar(espera) => espera.esperar(false)?,
                    Resolucion::NoMapeado => return Err(Error::NoEncontrado),
                    // Región sin acceso: nada que llenar.
                    Resolucion::Permiso => break,
                    Resolucion::SinMemoria(e) => {
                        if !paciencia.esperar(false)? {
                            return Err(e);
                        }
                    }
                    Resolucion::Paginador(e) => return Err(e),
                }
            }
            dir += PAGINA;
            if (dir / PAGINA) % 64 == 0 {
                preferencia();
            }
        }
        Ok(())
    }

    // --- Fallos -------------------------------------------------------------

    /// Resuelve un fallo de página en `dir`. `en_raiz_huesped`: la CPU tenía
    /// cargada la raíz G (la zona anfitriona no se ve).
    pub(super) fn resolver(&self, dir: u64, pedido: Pedido, en_raiz_huesped: bool, emergencia: bool) -> Resolucion {
        let Some(zona) = self.zona_de(dir) else {
            return Resolucion::NoMapeado;
        };
        if en_raiz_huesped && zona.clase == ClaseZona::Anfitriona {
            return Resolucion::NoMapeado;
        }
        self.resolver_en(zona, alinear_abajo(dir, PAGINA), pedido, emergencia)
    }

    fn resolver_en(&self, zona: &Arc<Zona>, dir: u64, pedido: Pedido, emergencia: bool) -> Resolucion {
        let (raiz, pagina, permisos, opciones, ventana, primera, secuencia) = {
            let mut regiones = zona.regiones.lock();
            let i = match buscar(&regiones, dir) {
                Some(i) => i,
                None => match self.crecer(zona, &mut regiones, dir) {
                    Some(i) => i,
                    None => return Resolucion::NoMapeado,
                },
            };
            let r = &regiones[i];
            let p = r.permisos.valor();
            let sombra = r.opciones & OPCION_PILA_SOMBRA != 0;
            let permitido = match pedido {
                Pedido::Leer | Pedido::Confirmar => p != 0,
                // En una pila sombra solo escribe el procesador (accesos de pila sombra).
                Pedido::Escribir => p & mapeo::ESCRIBIR != 0 && !sombra,
                Pedido::Ejecutar => p & mapeo::EJECUTAR != 0 && !sombra,
                Pedido::PilaSombra => sombra && p != 0,
            };
            if !permitido {
                return Resolucion::Permiso;
            }
            let pagina = r.pagina_raiz + (dir - r.inicio) / PAGINA;
            // Direcciones de alrededor que se pueden dejar puestas de paso. La
            // ventana está alineada: cabe en la misma tabla de nivel 1.
            // `Confirmar` va página por página y no las necesita.
            let ventana = if sombra || pedido == Pedido::Confirmar {
                (dir, dir)
            } else {
                let a = alinear_abajo(dir, VECINAS * PAGINA);
                (a.max(r.inicio), (a + VECINAS * PAGINA).min(r.fin()))
            };
            let primera = r.pagina_raiz + (ventana.0 - r.inicio) / PAGINA;
            (r.raiz().clone(), pagina, p, r.opciones, ventana, primera, zona.secuencia.load(Ordering::Acquire))
        };
        let acceso = match pedido {
            Pedido::Escribir => Acceso::Escribir,
            // La página de una pila sombra es siempre privada (ver `permisos_hoja`).
            _ if opciones & OPCION_PILA_SOMBRA != 0 => Acceso::Escribir,
            // Confirmar una región escribible de memoria anónima reserva sus
            // páginas; en una paginada solo las trae (escribir las ensuciaría).
            Pedido::Confirmar if permisos & mapeo::ESCRIBIR != 0 && !raiz.es_paginada() => Acceso::Escribir,
            _ => Acceso::Leer,
        };
        let cache = raiz.cache_de_mapeo();
        let mut instalar = |lista: PaginaLista, vecinas: &[(u64, PaginaLista)]| -> Result<(), Error> {
            let mut t = zona.tablas.lock();
            if zona.secuencia.load(Ordering::Acquire) != secuencia {
                // La región cambió mientras tanto: el acceso se repite y vuelve a fallar si hace falta.
                return Ok(());
            }
            zona.instalar(&mut t, dir, lista.fisica, permisos_hoja(permisos, opciones, lista.escribible), cache)?;
            if vecinas.is_empty() {
                return Ok(());
            }
            // Solo donde no hay hoja: así no hay nada que vaciar del TLB.
            let mut ocupadas = 0u64;
            t.raiz.recorrer(DirVirtual(ventana.0), DirVirtual(ventana.1), &mut |v, _| {
                ocupadas |= 1u64 << (v.0.saturating_sub(ventana.0) / PAGINA);
            });
            for &(vecina, lista) in vecinas {
                let k = vecina - primera;
                if ocupadas & (1u64 << k) == 0 {
                    let v = DirVirtual(ventana.0 + k * PAGINA);
                    // Si no se pudo, tocarla vuelve a fallar y se resuelve sola.
                    let _ = t.raiz.mapear(v, lista.fisica, permisos_hoja(permisos, opciones, lista.escribible), cache);
                }
            }
            Ok(())
        };
        let vecinas = primera..primera + (ventana.1 - ventana.0) / PAGINA;
        let compartidas = permisos & mapeo::ESCRIBIR == 0;
        match raiz.resolver_e_instalar(pagina, acceso, emergencia, vecinas, compartidas, &mut instalar) {
            Ok(()) => Resolucion::Resuelta,
            Err(Falta::Esperar(espera)) => Resolucion::Esperar(espera),
            Err(Falta::Memoria(e)) => Resolucion::SinMemoria(e),
            Err(Falta::Paginador(e)) => Resolucion::Paginador(e),
            Err(Falta::Fuera) => Resolucion::NoMapeado,
        }
    }

    /// Hace crecer hacia abajo la región `CRECE_ABAJO` de encima de `dir`
    /// hasta cubrirla, si el objeto tiene páginas debajo y queda una guarda
    /// con la región anterior. Devuelve el índice de la región.
    fn crecer(&self, zona: &Arc<Zona>, regiones: &mut [Region], dir: u64) -> Option<usize> {
        let i = primera_desde(regiones, dir);
        let r = regiones.get(i)?;
        if r.opciones & mapeo::CRECE_ABAJO == 0 || r.inicio <= dir {
            return None;
        }
        let extra = r.inicio - dir;
        if extra > r.desplazamiento || !zona.contiene(dir, r.inicio) {
            return None;
        }
        let piso = if i > 0 { regiones[i - 1].fin().checked_add(GUARDA)? } else { 0 };
        if dir < piso {
            return None;
        }
        let r = &mut regiones[i];
        let paginas = extra / PAGINA;
        r.inicio = dir;
        r.largo += extra;
        r.desplazamiento -= extra;
        r.pagina_raiz -= paginas;
        r.raiz().actualizar_mapeo(r.registro.id(), r.inicio, r.pagina_raiz, r.paginas());
        Some(i)
    }

    /// Cuenta un fallo de página de este espacio.
    pub(super) fn contar_fallo(&self) {
        self.fallos.fetch_add(1, Ordering::Relaxed);
    }

    /// Fallos de página atendidos en este espacio.
    pub fn fallos_de_pagina(&self) -> u64 {
        self.fallos.load(Ordering::Relaxed)
    }

    /// Marca el proceso como crítico para la memoria (paginador, respaldo o
    /// política): sus fallos pueden usar la reserva de emergencia, y sus
    /// páginas no salen a un respaldo porque traerlas podría depender de él.
    pub fn marcar_critico_memoria(self: &Arc<Self>) {
        if !self.critico.swap(true, Ordering::AcqRel) {
            self.poner_exclusion(true);
        }
    }

    pub fn es_critico_memoria(&self) -> bool {
        self.critico.load(Ordering::Acquire)
    }

    // --- Respaldo -----------------------------------------------------------

    /// `RespaldoExcluir`: las páginas del proceso dejan de salir a un
    /// respaldo (y las que están en uno vuelven) o vuelven a poder salir. Un
    /// proceso crítico para la memoria no puede dejar de estar excluido.
    pub fn excluir_de_respaldo(self: &Arc<Self>, excluir: bool) -> Result<(), Error> {
        if !excluir && self.es_critico_memoria() {
            return Err(Error::EstadoIncorrecto);
        }
        self.poner_exclusion(excluir);
        if !excluir && self.es_critico_memoria() {
            // Otro hilo lo volvió crítico entre la comprobación y el cambio.
            self.poner_exclusion(true);
            return Err(Error::EstadoIncorrecto);
        }
        Ok(())
    }

    fn poner_exclusion(self: &Arc<Self>, excluir: bool) {
        if self.exclusion.swap(excluir, Ordering::AcqRel) == excluir {
            return;
        }
        for zona in core::iter::once(&self.principal).chain(self.anfitriona.iter()) {
            if excluir {
                zona.excluidos.fetch_add(1, Ordering::AcqRel);
            } else {
                zona.excluidos.fetch_sub(1, Ordering::AcqRel);
            }
        }
        if excluir {
            respaldo::traer_despues(self);
        }
    }

    pub fn esta_excluido(&self) -> bool {
        self.exclusion.load(Ordering::Acquire)
    }

    /// La exclusión del proceso, que comparten las memorias que crea.
    pub(super) fn exclusion(&self) -> &Arc<AtomicBool> {
        &self.exclusion
    }

    /// Rangos de páginas de memorias anónimas mapeados en el espacio.
    fn tramos_anonimos(&self) -> Result<Vec<(Arc<ObjetoMemoria>, u64, u64)>, Error> {
        let mut tramos: Vec<(Arc<ObjetoMemoria>, u64, u64)> = Vec::new();
        for zona in core::iter::once(&self.principal).chain(self.anfitriona.iter()) {
            let regiones = zona.regiones.lock();
            tramos.try_reserve(regiones.len()).map_err(|_| Error::SinMemoria)?;
            for r in regiones.iter().filter(|r| r.raiz().es_anonima()) {
                tramos.push((r.raiz().clone(), r.pagina_raiz, r.pagina_raiz + r.paginas()));
            }
        }
        Ok(tramos)
    }

    /// Empieza a guardar hasta `maximo` páginas sin uso reciente. Devuelve
    /// cuántas y si se acabó el lugar.
    pub(super) fn expulsar(&self, maximo: u64) -> Result<(u64, bool), Error> {
        let mut pedidas = 0;
        for (raiz, desde, hasta) in self.tramos_anonimos()? {
            if pedidas >= maximo {
                break;
            }
            let (n, lleno) = raiz.expulsar(desde, hasta, maximo - pedidas);
            pedidas += n;
            if lleno {
                return Ok((pedidas, true));
            }
        }
        Ok((pedidas, false))
    }

    /// Pide de vuelta lo que el espacio tiene en un respaldo, sin esperar.
    /// Devuelve cuántas páginas falta que lleguen (0: ya no queda ninguna).
    pub(super) fn traer_guardadas(&self) -> Result<u64, Error> {
        let mut faltan = 0;
        for (raiz, desde, hasta) in self.tramos_anonimos()? {
            let (n, falta) = raiz.traer(desde, hasta, None, false);
            faltan += n;
            if falta.is_some() {
                break;
            }
        }
        Ok(faltan)
    }

    /// Páginas del espacio guardadas en el respaldo `almacen` (una página
    /// mapeada en dos regiones cuenta dos veces).
    pub(super) fn contar_guardadas(&self, almacen: u8) -> Result<u64, Error> {
        Ok(self.tramos_anonimos()?.iter().map(|(raiz, a, b)| raiz.guardadas_en(*a, *b, almacen)).sum())
    }

    /// Indica si `dir` cae en la zona anfitriona (que la raíz G no ve).
    pub(super) fn es_de_anfitriona(&self, dir: u64) -> bool {
        self.anfitriona.as_ref().is_some_and(|z| dir.checked_add(1).is_some_and(|f| z.contiene(dir, f)))
    }

    /// Identificador de PCID de la raíz G, si hay zona huésped.
    pub(super) fn id_raiz_huesped(&self) -> Option<u64> {
        self.principal.huesped.map(|(_, id)| id)
    }

    // --- Consultas ----------------------------------------------------------

    /// Región que contiene `direccion`.
    pub fn consultar(&self, direccion: u64) -> Result<InfoRegion, Error> {
        let zona = self.zona_de(direccion).ok_or(Error::NoEncontrado)?;
        let (raiz, info, desde, hasta) = {
            let regiones = zona.regiones.lock();
            let r = &regiones[buscar(&regiones, direccion).ok_or(Error::NoEncontrado)?];
            let info = InfoRegion {
                inicio: r.inicio,
                largo: r.largo,
                permisos: r.permisos.valor(),
                opciones: r.opciones,
                id_memoria: r.memoria.id(),
                desplazamiento: r.desplazamiento,
                residente: 0,
            };
            (r.raiz().clone(), info, r.pagina_raiz, r.pagina_raiz + r.paginas())
        };
        Ok(InfoRegion { residente: raiz.residentes_en(desde, hasta) * PAGINA, ..info })
    }

    /// Clave compartida para esperas rápidas en `direccion`: identificador
    /// del objeto raíz y desplazamiento en él.
    pub fn clave_compartida(&self, direccion: u64) -> Option<(u64, u64)> {
        let zona = self.zona_de(direccion)?;
        let regiones = zona.regiones.lock();
        let r = &regiones[buscar(&regiones, direccion)?];
        let desplazamiento = r.pagina_raiz * PAGINA + (direccion - r.inicio);
        Some((r.raiz().id(), desplazamiento))
    }

    /// Zona de `direccion`; para una fuera de todas, la principal.
    fn zona_o_principal(&self, direccion: u64) -> &Zona {
        self.zona_de(direccion).unwrap_or(&self.principal)
    }

    /// Identificador de la zona donde está `direccion`, que nunca se repite:
    /// los espacios que comparten zona anfitriona ven el mismo en ella.
    pub fn id_de_zona(&self, direccion: u64) -> u64 {
        self.zona_o_principal(direccion).id
    }

    /// Marca `direccion` como futex compartido entre procesos
    /// (`FutexCompartido`). La marca es de la zona y se va al desmapearla.
    pub fn registrar_futex_compartido(&self, direccion: u64) -> Result<(), Error> {
        let zona = self.zona_de(direccion).ok_or(Error::DireccionInvalida)?;
        // Con el cerrojo de regiones: no se desmapea entre mirar y registrar.
        let regiones = zona.regiones.lock();
        buscar(&regiones, direccion).ok_or(Error::DireccionInvalida)?;
        let mut lista = zona.futex_compartidos.escribir();
        if let Err(posicion) = lista.binary_search(&direccion) {
            if lista.len() >= MAX_FUTEX_COMPARTIDOS {
                return Err(Error::SinRecursos);
            }
            lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            lista.insert(posicion, direccion);
            zona.cantidad_futex.store(lista.len() as u32, Ordering::Release);
        }
        Ok(())
    }

    pub fn es_futex_compartido(&self, direccion: u64) -> bool {
        let zona = self.zona_o_principal(direccion);
        zona.cantidad_futex.load(Ordering::Acquire) != 0
            && zona.futex_compartidos.leer().binary_search(&direccion).is_ok()
    }

    /// Bytes residentes en las regiones del espacio (una página compartida
    /// por dos regiones cuenta dos veces). Una zona anfitriona compartida
    /// cuenta solo en el espacio que la creó.
    pub fn bytes_residentes(&self) -> Result<u64, Error> {
        let mut tramos: Vec<(Arc<ObjetoMemoria>, u64, u64)> = Vec::new();
        for zona in core::iter::once(&self.principal).chain(self.anfitriona.iter().filter(|_| !self.anfitriona_ajena)) {
            let regiones = zona.regiones.lock();
            tramos.try_reserve(regiones.len()).map_err(|_| Error::SinMemoria)?;
            for r in regiones.iter() {
                tramos.push((r.raiz().clone(), r.pagina_raiz, r.pagina_raiz + r.paginas()));
            }
        }
        Ok(tramos.iter().map(|(raiz, a, b)| raiz.residentes_en(*a, *b) * PAGINA).sum())
    }

    /// Bytes residentes de lo mapeado en `[a, b)`, contados como en `bytes_residentes`.
    pub fn residentes_entre(&self, a: u64, b: u64) -> Result<u64, Error> {
        let mut tramos: Vec<(Arc<ObjetoMemoria>, u64, u64)> = Vec::new();
        for zona in self.zonas_en(a, b) {
            let regiones = zona.regiones.lock();
            let en = regiones.partition_point(|r| r.fin() <= a)..regiones.partition_point(|r| r.inicio < b);
            tramos.try_reserve(en.len()).map_err(|_| Error::SinMemoria)?;
            for r in regiones.get(en).unwrap_or_default() {
                let desde = r.pagina_raiz + (a.max(r.inicio) - r.inicio) / PAGINA;
                let hasta = r.pagina_raiz + (b.min(r.fin()) - r.inicio).div_ceil(PAGINA);
                tramos.push((r.raiz().clone(), desde, hasta));
            }
        }
        Ok(tramos.iter().map(|(raiz, a, b)| raiz.residentes_en(*a, *b) * PAGINA).sum())
    }

    // --- Memoria de otro espacio --------------------------------------------

    /// Lee `destino.len()` bytes de `direccion` en este espacio, sin pasar
    /// por el espacio cargado (depuradores, arranque de hilos). Todo o error.
    pub fn leer(&self, direccion: u64, destino: &mut [u8]) -> Result<(), Error> {
        let largo = destino.len();
        if largo == 0 {
            return Ok(());
        }
        if self.leer_parcial(direccion, destino)? != largo {
            return Err(Error::DireccionInvalida);
        }
        Ok(())
    }

    /// Escribe `origen` en `direccion` de este espacio. Todo o error.
    pub fn escribir(&self, direccion: u64, origen: &[u8]) -> Result<(), Error> {
        if origen.is_empty() {
            return Ok(());
        }
        if self.escribir_parcial(direccion, origen)? != origen.len() {
            return Err(Error::DireccionInvalida);
        }
        Ok(())
    }

    /// Lee de `direccion` en este espacio. Devuelve los bytes leídos hasta el
    /// primer byte sin región legible; `NoEncontrado` si no pudo leer ninguno.
    pub fn leer_parcial(&self, direccion: u64, destino: &mut [u8]) -> Result<usize, Error> {
        self.copiar(direccion, destino.len() as u64, &mut |memoria, desplazamiento, hecho, n| {
            memoria.leer(desplazamiento, &mut destino[hecho..hecho + n])
        }, mapeo::LEER)
    }

    /// Escribe en `direccion` de este espacio. Solo en regiones cuya memoria
    /// se mapeó con derecho de escritura. Devuelve los bytes escritos.
    pub fn escribir_parcial(&self, direccion: u64, origen: &[u8]) -> Result<usize, Error> {
        self.copiar(direccion, origen.len() as u64, &mut |memoria, desplazamiento, hecho, n| {
            memoria.escribir(desplazamiento, &origen[hecho..hecho + n])
        }, mapeo::ESCRIBIR)
    }

    fn copiar(
        &self,
        direccion: u64,
        largo: u64,
        mover: &mut dyn FnMut(&ObjetoMemoria, u64, usize, usize) -> Result<(), Error>,
        requerido: u32,
    ) -> Result<usize, Error> {
        if largo == 0 {
            return Ok(0);
        }
        let fin = direccion.checked_add(largo).ok_or(Error::FueraDeRango)?;
        let mut cursor = direccion;
        while cursor < fin {
            let tramo = self.zona_de(cursor).and_then(|zona| {
                let regiones = zona.regiones.lock();
                let r = &regiones[buscar(&regiones, cursor)?];
                if r.maximos.valor() & requerido == 0 {
                    return None;
                }
                let n = (r.fin() - cursor).min(fin - cursor).min(TRAMO_COPIA);
                Some((r.memoria.clone(), r.desplazamiento + (cursor - r.inicio), n))
            });
            let Some((memoria, desplazamiento, n)) = tramo else {
                break;
            };
            let hecho = (cursor - direccion) as usize;
            if let Err(e) = mover(&*memoria, desplazamiento, hecho, n as usize) {
                if cursor == direccion {
                    return Err(e);
                }
                break;
            }
            cursor += n;
            preferencia();
        }
        if cursor == direccion {
            return Err(Error::NoEncontrado);
        }
        Ok((cursor - direccion) as usize)
    }

    // --- Página de tiempo ---------------------------------------------------

    /// Dirección de la página de tiempo de este proceso (solo lectura, en una
    /// dirección al azar). La mapea la primera vez; los que comparten zona
    /// anfitriona usan la misma.
    pub fn direccion_pagina_tiempo(&self) -> Result<u64, Error> {
        let zona = self.anfitriona.as_ref().unwrap_or(&self.principal);
        let actual = zona.pagina_tiempo.load(Ordering::Acquire);
        if actual != 0 {
            return Ok(actual);
        }
        let memoria = memoria_pagina_tiempo();
        let dir = self.mapear_en(zona, mapeo::LEER, false, 0, &memoria, mapeo::LEER, 0, PAGINA)?;
        match zona.pagina_tiempo.compare_exchange(0, dir, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(dir),
            Err(otra) => {
                // Otro hilo la mapeó a la vez: queda la suya.
                self.desmapear(dir, PAGINA)?;
                Ok(otra)
            }
        }
    }

    /// Indica si `[a, b)` no toca ninguna región.
    pub fn esta_libre(&self, a: u64, b: u64) -> bool {
        self.zonas_en(a, b).all(|zona| libre(&zona.regiones.lock(), a, b))
    }

    /// Suelta la memoria del espacio: quita todas sus regiones y no acepta
    /// más. La zona anfitriona solo la vacía el último espacio que la usa; los
    /// demás la siguen usando, también con las manijas de este. Lo llama el
    /// proceso al finalizar, cuando ya no corre ninguno de sus hilos; una CPU
    /// puede tenerlo todavía cargado (las raíces quedan hasta que se
    /// destruya). Toma cerrojos: desde un hilo y sin candados.
    pub fn cerrar(&self) {
        if self.cerrado.swap(true, Ordering::AcqRel) {
            return;
        }
        vaciar_zona(&self.principal);
        if let Some(anfitriona) = &self.anfitriona
            && anfitriona.usuarios.fetch_sub(1, Ordering::AcqRel) == 1
        {
            vaciar_zona(anfitriona);
        }
    }

    /// La raíz de sus tablas, para leerlas sin cargarlo.
    pub fn raiz(&self) -> DirFisica {
        self.principal.raiz
    }

    /// Tramos de direcciones donde vive el código del programa: los de la
    /// zona anfitriona o, sin huésped, todo el espacio de usuario. Alguno
    /// puede ser vacío.
    pub fn tramos_de_programa(&self) -> [(u64, u64); 2] {
        self.anfitriona.as_ref().unwrap_or(&self.principal).tramos
    }
}

/// Suelta regiones quitadas: borra sus mapeos de los objetos. Sin cerrojos tomados.
fn soltar_regiones(regiones: Vec<Region>) {
    for (k, r) in regiones.into_iter().enumerate() {
        r.raiz().quitar_mapeo(r.registro.id());
        drop(r);
        if k % 64 == 63 {
            preferencia();
        }
    }
}

/// Cierra una zona que deja de usarse y quita todas sus regiones: primero las
/// hojas de sus tramos (así las tablas se destruyen sin hojas), después los
/// mapeos de los objetos. Un fallo que ya había copiado su región no la
/// instala: la secuencia cambió.
fn vaciar_zona(zona: &Zona) {
    let regiones = {
        let mut regiones = zona.regiones.lock();
        zona.cerrada.store(true, Ordering::Release);
        core::mem::take(&mut *regiones)
    };
    zona.secuencia.fetch_add(1, Ordering::AcqRel);
    for &(t0, t1) in &zona.tramos {
        zona.limpiar_tablas(t0, t1);
    }
    soltar_regiones(regiones);
}

impl Drop for Espacio {
    fn drop(&mut self) {
        assert!(
            self.principal.mascara.esta_vacia(),
            "memoria: se destruyó el espacio {} mientras alguna CPU lo tenía cargado",
            self.id
        );
        // Las regiones se sueltan aquí (si el proceso no las soltó al
        // finalizar), sin cerrojos, y no en `Zona::drop` (que puede correr
        // dentro del cerrojo de un objeto).
        self.cerrar();
        if self.esta_excluido()
            && let Some(anfitriona) = &self.anfitriona
        {
            anfitriona.excluidos.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Objeto for Espacio {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Espacio
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::MAPEAR
            | derechos::ESPERAR
            | derechos::LEER_PROPIEDADES
    }
}
