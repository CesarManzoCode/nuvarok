//! La memoria de un programa: sus zonas (`mmap`), el montículo (`brk`) y el
//! proceso del núcleo que la tiene. Un `EspacioLinux` por espacio de
//! direcciones: lo comparten los hilos y los hijos de `vfork` y `CLONE_VM`.
//!
//! `Zonas` dice lo que el programa pidió; los mapeos del núcleo dicen lo que
//! puede tocar ahora mismo. No siempre coinciden: una zona privada de archivo
//! sin escribir mapea el archivo, lo que pasa del fin de un archivo no está
//! mapeado, y lo que pide escribir y ejecutar alterna. El fallo que sale de
//! esa diferencia lo resuelve `fallos`.
//!
//! Orden de candados: el turno de `pausa` → `paso` → `zonas`. Con `zonas` tomado no se toca la
//! memoria del programa ni se llama a un archivo.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use biblioteca as nv;
use nv::Error;
use nv::interfaz::{CLON_COPIA_AL_ESCRIBIR, OperacionMemoria, mapeo};
use nv::sinc::Mutex;

use crate::errno::{Errno, Res};
use crate::usuario;

pub mod fallos;
pub mod llamadas;
mod paso;
mod pausa;
pub mod zonas;

pub use llamadas::atender;
pub use zonas::Zonas;

use zonas::{MINIMA, Objeto, PAGINA, TOPE, Zona, clase, prot};

/// Página con que `barrera` obliga a las demás CPU a ponerse al día.
const PAGINA_BARRERA: u64 = usuario::PAGINAS_PROPIAS;
/// Página donde se corre aparte una instrucción (`paso`).
const PAGINA_APARTE: u64 = usuario::PAGINAS_PROPIAS + PAGINA;
/// Mapeos del núcleo de una misma zona a partir de los que se vuelve a juntar.
const MUCHOS_TROZOS: u32 = 2048;

pub struct EspacioLinux {
    /// Número propio, para las claves de futex.
    pub id: u64,
    pub proceso: nv::Proceso,
    pub espacio: nv::Espacio,
    pub zonas: Mutex<Zonas>,
    /// Dónde está el vDSO (0 = no hay).
    pub vdso: AtomicU64,
    /// Hilos de Linux que corren en él.
    usuarios: AtomicU32,
    /// `PR_SET_MDWE`: ninguna zona gana el permiso de ejecutar (bit 0), y los
    /// hijos no lo heredan (bit 1).
    pub sin_ganar_ejecucion: AtomicU32,
    /// `MEMBARRIER_CMD_REGISTER_*` pedidos.
    pub barreras: AtomicU32,
    /// Lo tiene quien corre una instrucción aparte o cambia una página que
    /// alterna entre escribir y ejecutar.
    paso: Mutex<Option<nv::Memoria>>,
    barrera: Mutex<Option<nv::Memoria>>,
    pausa: pausa::Pausa,
}

/// Dónde vive una palabra de futex: igual para todos los que ven la misma.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClaveFutex {
    Privada { espacio: u64, direccion: u64 },
    Compartida { memoria: u64, desplazamiento: u64 },
}

pub type Compartido = Arc<EspacioLinux>;

static SIGUIENTE: AtomicU64 = AtomicU64::new(1);

/// El error de una operación de memoria del núcleo.
pub fn error_de(e: Error) -> Errno {
    match e {
        Error::SinDerechos => Errno::EACCES,
        Error::Interrumpido => Errno::EINTR,
        // Sin memoria, sin lugar en las tablas o sin hueco.
        _ => Errno::ENOMEM,
    }
}

/// Permisos del núcleo de unos `PROT_*`. Escribir y ejecutar a la vez no
/// existe: empieza por escribir y alterna con los fallos.
fn permisos_nucleo(p: u32) -> u32 {
    if p & prot::TODO == 0 {
        0
    } else if p & prot::ESCRIBIR != 0 {
        mapeo::LEER | mapeo::ESCRIBIR
    } else if p & prot::EJECUTAR != 0 {
        mapeo::LEER | mapeo::EJECUTAR
    } else {
        mapeo::LEER
    }
}

/// Los que puede tener ahora una zona: la privada que todavía mapea el
/// archivo no se escribe.
fn permisos_zona(z: &Zona) -> u32 {
    if z.privada() && !z.propia { permisos_nucleo(z.permisos & !prot::ESCRIBIR) } else { permisos_nucleo(z.permisos) }
}

impl EspacioLinux {
    /// Uno vacío, en un proceso del núcleo propio.
    pub fn nuevo(nombre: &str) -> Res<EspacioLinux> {
        let anfitrion = nv::Proceso::actual().map_err(error_de)?;
        let grupo = &crate::contexto::contexto().grupo;
        let (proceso, espacio) =
            nv::Proceso::crear_huesped(grupo, nombre, &anfitrion, usuario::RANURAS).map_err(error_de)?;
        Ok(EspacioLinux {
            id: SIGUIENTE.fetch_add(1, Ordering::Relaxed),
            proceso,
            espacio,
            zonas: Mutex::new(Zonas::default()),
            vdso: AtomicU64::new(0),
            usuarios: AtomicU32::new(0),
            sin_ganar_ejecucion: AtomicU32::new(0),
            barreras: AtomicU32::new(0),
            paso: Mutex::new(None),
            barrera: Mutex::new(None),
            pausa: Default::default(),
        })
    }

    /// Copia para `fork`: lo privado se reparte con copia al escribir y lo
    /// compartido es lo mismo. Quien llama tiene detenido el programa (`detener`).
    pub fn copiar(&self, nombre: &str) -> Res<EspacioLinux> {
        let nuevo = EspacioLinux::nuevo(nombre)?;
        nuevo.vdso.store(self.vdso.load(Ordering::Relaxed), Ordering::Relaxed);
        let sin_ganar = self.sin_ganar_ejecucion.load(Ordering::Relaxed);
        nuevo.sin_ganar_ejecucion.store(if sin_ganar & 2 == 0 { sin_ganar } else { 0 }, Ordering::Relaxed);
        nuevo.barreras.store(self.barreras.load(Ordering::Relaxed), Ordering::Relaxed);
        let origen = self.zonas.tomar();
        {
            let mut destino = nuevo.zonas.tomar();
            *destino = origen.heredar();
            // Varias zonas pueden ser partes de un mismo objeto: se clona una vez.
            let mut clones: BTreeMap<u64, Arc<Objeto>> = BTreeMap::new();
            for z in origen.todas().filter(|z| !z.es(clase::SIN_HEREDAR)) {
                let mut z = z.clone();
                z.clase &= !clase::FIJADA;
                z.trozos = 1;
                if z.es(clase::VACIA_AL_HEREDAR) {
                    (z.objeto, z.desplazamiento) = Objeto::para_anonima(z.inicio, z.largo())?;
                } else if z.propia {
                    let objeto = match clones.get(&z.objeto.id) {
                        Some(c) => c.clone(),
                        None => {
                            let tamano = z.objeto.fin();
                            let c = z.objeto.memoria.clonar(CLON_COPIA_AL_ESCRIBIR, 0, tamano).map_err(error_de)?;
                            let c = Objeto::de(Arc::new(c), Some(tamano))?;
                            if z.objeto.movido() {
                                c.mover();
                            }
                            clones.insert(z.objeto.id, c.clone());
                            c
                        }
                    };
                    z.objeto = objeto;
                }
                nuevo.mapear_nucleo(&z)?;
                destino.agregar(z);
            }
        }
        Ok(nuevo)
    }

    /// Un hilo empieza a correr en él.
    pub fn entrar(&self) {
        self.usuarios.fetch_add(1, Ordering::SeqCst);
    }

    /// Un hilo deja de usarlo. Con el último se vacía ya, sin esperar a quien
    /// solo lo mira (`/proc`): su padre lo da por ido al recogerlo.
    pub fn salir(&self) {
        if self.usuarios.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        crate::eventos::al_soltar_espacio(self);
        let viejas = {
            let mut zonas = self.zonas.tomar();
            let viejas = core::mem::take(&mut *zonas);
            if let Err(e) = self.quitar_nucleo(MINIMA, TOPE) {
                nv::eprintln!("linux: no se pudo vaciar el espacio {}: {}", self.id, e.nombre());
            }
            viejas
        };
        // Soltar archivos puede llamar a otras partes.
        drop(viejas);
    }

    pub fn cuantos_lo_usan(&self) -> u32 {
        self.usuarios.load(Ordering::SeqCst)
    }

    /// Pone en el núcleo lo que se puede tocar de `z`, sobre lo que hubiera.
    fn mapear_nucleo(&self, z: &Zona) -> Res<()> {
        self.mapear_parte(z, z.inicio, z.fin)
    }

    fn mapear_parte(&self, z: &Zona, a: u64, b: u64) -> Res<()> {
        if !usuario::cabe(a, b) {
            return Err(Errno::ENOMEM);
        }
        let desde = z.en_objeto(a);
        let hay = z.objeto.fin().saturating_sub(desde).min(b - a);
        if hay != 0 {
            let opciones = permisos_zona(z) | mapeo::ZONA_HUESPED | mapeo::FIJA_REEMPLAZAR;
            // SEGURIDAD: es la zona del programa (`cabe`): nada de la personalidad vive
            // ahí, y lo que se reemplaza es de esta misma zona o ya se sacó.
            unsafe { self.espacio.mapear(opciones, a, &z.objeto.memoria, desde, hay) }.map_err(error_de)?;
        }
        if hay < b - a {
            self.quitar_nucleo(a + hay, b)?;
        }
        Ok(())
    }

    /// Quita lo del programa en `[a, b)`, que puede pasar por encima de la personalidad.
    fn quitar_nucleo(&self, a: u64, b: u64) -> Res<()> {
        for (piso, fin) in usuario::TRAMOS {
            let (i, f) = (a.max(piso).max(MINIMA), b.min(fin));
            if i < f {
                // SEGURIDAD: tramo del programa: la personalidad no guarda referencias a él.
                unsafe { self.espacio.desmapear(i, f - i) }.map_err(error_de)?;
            }
        }
        Ok(())
    }

    /// Pone los permisos de `z` en `[a, b)`, que es parte de ella.
    fn proteger_nucleo(&self, z: &Zona, a: u64, b: u64, permisos: u32) -> Res<()> {
        if !usuario::cabe(a, b) {
            return Err(Errno::ENOMEM);
        }
        // SEGURIDAD: zona del programa: la personalidad no guarda referencias a ella.
        match unsafe { self.espacio.proteger(a, b - a, permisos) } {
            Ok(()) => Ok(()),
            // Una parte no estaba mapeada (pasa del fin del archivo) o la zona
            // tiene demasiados pedazos: se mapea de nuevo entera.
            Err(Error::NoEncontrado) => self.mapear_parte(z, a, b),
            Err(Error::SinRecursos) => self.mapear_nucleo(z),
            Err(e) => Err(error_de(e)),
        }
    }

    /// Agrega una zona ya mapeada y, si el núcleo la tiene en demasiados
    /// pedazos, la vuelve a mapear de una vez.
    fn agregar(&self, zonas: &mut Zonas, z: Zona) {
        let inicio = zonas.agregar(z);
        let Some(z) = zonas.buscar(inicio).filter(|z| z.trozos > MUCHOS_TROZOS).cloned() else {
            return;
        };
        if self.mapear_nucleo(&z).is_ok() {
            // Contar otra vez desde uno; si no se pudo, lo que había sigue bien.
            zonas.cambiar(z.inicio, z.fin, |z| z.trozos = 1);
        }
    }

    /// Lo que se hace con una zona que ya salió del mapa y del núcleo.
    fn soltar(&self, zonas: &mut Zonas, mut z: Zona) {
        if z.es(clase::FIJADA) {
            // Una fijación que quede no deja vaciar las páginas; si no había, nada.
            let _ = z.objeto.memoria.operar(OperacionMemoria::Desbloquear, z.desplazamiento, self.con_objeto(&z));
        }
        // Si es lo último del objeto, se va con él.
        if z.propia && Arc::strong_count(&z.objeto) > 1 {
            let _ = z.objeto.memoria.operar(OperacionMemoria::Descartar, z.desplazamiento, self.con_objeto(&z));
        }
        zonas.por_soltar.extend(z.fuente.take());
    }

    /// Suelta los archivos de las zonas que se quitaron, ya sin el candado:
    /// cerrar uno lo puede atender otra pieza.
    pub fn soltar_archivos(&self) {
        let idos = core::mem::take(&mut self.zonas.tomar().por_soltar);
        drop(idos);
    }

    /// Bytes de la zona que su objeto tiene de verdad.
    fn con_objeto(&self, z: &Zona) -> u64 {
        z.largo().min(z.objeto.fin().saturating_sub(z.desplazamiento))
    }

    /// Le da a la zona privada que empieza en `inicio` su copia del archivo.
    fn hacer_propia(&self, zonas: &mut Zonas, inicio: u64) -> Res<()> {
        let Some(mut z) = zonas.buscar(inicio).cloned() else {
            return Err(Errno::EFAULT);
        };
        let hay = self.con_objeto(&z);
        if hay == 0 {
            return Err(Errno::EFAULT);
        }
        // El clon se redondea a páginas; lo que se pide tiene que existir.
        let de_verdad = hay.min(z.objeto.tamano().saturating_sub(z.desplazamiento));
        let copia = z.objeto.memoria.clonar(CLON_COPIA_AL_ESCRIBIR, z.desplazamiento, de_verdad).map_err(error_de)?;
        z.objeto = Objeto::de(Arc::new(copia), Some(hay))?;
        z.desplazamiento = 0;
        z.propia = true;
        z.trozos = 1;
        self.mapear_nucleo(&z)?;
        zonas.cambiar(z.inicio, z.fin, |vieja| *vieja = z.clone());
        Ok(())
    }

    /// Al volver, todo hilo que corra este programa en otra CPU pasó por una
    /// barrera completa (`membarrier`): quitarle el permiso de escribir a una
    /// página recién escrita vacía el TLB de esas CPU y espera a que lo hagan.
    pub fn barrera(&self) -> Res<()> {
        let mut pagina = self.barrera.tomar();
        if pagina.is_none() {
            let m = nv::Memoria::crear(PAGINA).map_err(error_de)?;
            let opciones = mapeo::LEER | mapeo::ESCRIBIR | mapeo::ZONA_HUESPED | mapeo::FIJA_REEMPLAZAR;
            // SEGURIDAD: `PAGINA_BARRERA` es de la zona del programa y `Zonas`
            // nunca la reparte: no hay nada ahí.
            unsafe { self.espacio.mapear(opciones, PAGINA_BARRERA, &m, 0, PAGINA) }.map_err(error_de)?;
            *pagina = Some(m);
        }
        // SEGURIDAD: la página es de la zona huésped y se acaba de mapear con
        // escritura; no es del programa, así que no pasa por `usuario`.
        if unsafe { crate::procesos::copia::copiar(PAGINA_BARRERA as *mut u8, [1u8].as_ptr(), 1) } != 1 {
            return Err(Errno::ENOMEM);
        }
        // SEGURIDAD: la página es solo de esta función, con su candado tomado.
        unsafe {
            self.espacio.proteger(PAGINA_BARRERA, PAGINA, mapeo::LEER).map_err(error_de)?;
            self.espacio.proteger(PAGINA_BARRERA, PAGINA, mapeo::LEER | mapeo::ESCRIBIR).map_err(error_de)?;
        }
        core::sync::atomic::fence(Ordering::SeqCst);
        Ok(())
    }

    /// Quién usa este espacio, para lo que se le pregunta a un archivo.
    fn algun_hilo(&self) -> Option<Arc<crate::hilo::Hilo>> {
        crate::proceso::TABLA
            .todos()
            .iter()
            .flat_map(|p| p.hilos())
            .find(|h| core::ptr::eq(Arc::as_ptr(&h.memoria()), self))
    }
}

impl core::fmt::Debug for EspacioLinux {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&format!("EspacioLinux {}", self.id))
    }
}
