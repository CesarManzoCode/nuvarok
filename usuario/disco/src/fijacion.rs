//! Los hilos que fijan la memoria de los clientes.
//!
//! `DominioFijar` sobre memoria ajena espera a que sus páginas estén: si salió
//! a un respaldo, o la provee un paginador, puede necesitar este mismo disco
//! ([E-150](../../../docs/errores/E-150.md)), o no llegar nunca. Por eso la
//! llamada no la hace el hilo del servicio: la hace uno de estos hilos, que le
//! devuelve la fijación hecha con un paquete de usuario en su puerto.
//!
//! Lo mismo vale para copiar esa memoria, que es lo que se hace cuando el
//! controlador no tiene DMA propio.
//!
//! Los hilos se crean cuando hay más trabajo que hilos libres (hasta
//! `MAX_HILOS`) y se reutilizan: uno detenido en una fijación que no termina
//! solo se gasta a sí mismo.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::sinc::{Condvar, Mutex};
use nv::{DominioDma, Error, Memoria, Puerto, eprintln, hilo};

use crate::motor::Fijada;

/// Hilos de fijación a la vez, contando los detenidos.
const MAX_HILOS: usize = 64;
const PILA_HILO: usize = 64 * 1024;

/// Algo que hacer con la memoria de un cliente.
pub struct Trabajo {
    /// Con qué número lo reconoce el servicio.
    pub numero: u64,
    pub que: Tarea,
}

pub enum Tarea {
    /// `largo` en bytes, múltiplo de página.
    Fijar { dominio: DominioDma, memoria: Memoria, desplazamiento: u64, largo: u64, permisos: u32 },
    /// Copiar de la memoria del cliente, y a ella.
    Traer { memoria: Memoria, desplazamiento: u64, largo: usize },
    Llevar { memoria: Memoria, desplazamiento: u64, datos: Vec<u8> },
}

/// Un trabajo terminado, bien o mal.
pub struct Listo {
    pub numero: u64,
    pub resultado: Result<Hecho, Error>,
}

pub enum Hecho {
    Fijada(Fijada),
    Traida(Vec<u8>),
    Llevada,
}

#[derive(Default)]
struct Estado {
    cola: VecDeque<Trabajo>,
    listos: Vec<Listo>,
    hilos: usize,
    libres: usize,
    cerrado: bool,
}

struct Compartido {
    /// El puerto del servicio.
    puerto: Arc<Puerto>,
    clave: u64,
    estado: Mutex<Estado>,
    hay: Condvar,
}

pub struct Fijadores {
    compartido: Arc<Compartido>,
}

impl Fijadores {
    /// `puerto` y `clave`: dónde avisar que hay fijaciones terminadas.
    pub fn nuevos(puerto: Arc<Puerto>, clave: u64) -> Fijadores {
        let compartido = Compartido { puerto, clave, estado: Mutex::new(Estado::default()), hay: Condvar::new() };
        Fijadores { compartido: Arc::new(compartido) }
    }

    /// Pone `trabajo` en la cola. Solo falla si no hay ningún hilo que lo pueda
    /// hacer; nunca fija en el hilo que llama.
    pub fn pedir(&self, trabajo: Trabajo) -> Result<(), Error> {
        let mut e = self.compartido.estado.tomar();
        e.cola.push_back(trabajo);
        if e.cola.len() > e.libres && e.hilos < MAX_HILOS {
            let compartido = self.compartido.clone();
            match hilo::crear("disco-fijar", PILA_HILO, Box::new(move || fijar(&compartido))) {
                Ok(h) => {
                    h.desprender();
                    e.hilos += 1;
                }
                Err(err) => {
                    eprintln!("disco: no se pudo crear un hilo de fijación ({} creados): {} ({:?})", e.hilos, err.nombre(), err);
                    if e.hilos == 0 {
                        e.cola.pop_back();
                        return Err(err);
                    }
                }
            }
        }
        drop(e);
        self.compartido.hay.avisar_uno();
        Ok(())
    }

    /// Quita de la cola los trabajos que nadie espera ya.
    pub fn cancelar(&self, numeros: &[u64]) {
        self.compartido.estado.tomar().cola.retain(|t| !numeros.contains(&t.numero));
    }

    /// Las fijaciones terminadas desde la última vez.
    pub fn recoger(&self) -> Vec<Listo> {
        core::mem::take(&mut self.compartido.estado.tomar().listos)
    }
}

/// El servicio termina: los hilos libres salen; no se espera a ninguno.
impl Drop for Fijadores {
    fn drop(&mut self) {
        let mut e = self.compartido.estado.tomar();
        e.cerrado = true;
        e.cola.clear();
        drop(e);
        self.compartido.hay.avisar_todos();
    }
}

fn fijar(c: &Compartido) -> i64 {
    let mut e = c.estado.tomar();
    loop {
        if e.cerrado {
            return 0;
        }
        let Some(t) = e.cola.pop_front() else {
            e.libres += 1;
            e = c.hay.esperar(e);
            e.libres -= 1;
            continue;
        };
        drop(e);
        let resultado = hacer(t.que);
        e = c.estado.tomar();
        e.listos.push(Listo { numero: t.numero, resultado });
        if let Err(err) = c.puerto.encolar_usuario(c.clave, [0; 4]) {
            eprintln!("disco: no se pudo avisar de una fijación terminada: {} ({:?})", err.nombre(), err);
        }
    }
}

fn hacer(que: Tarea) -> Result<Hecho, Error> {
    match que {
        Tarea::Fijar { dominio, memoria, desplazamiento, largo, permisos } => {
            let mut direcciones = alloc::vec![0u64; (largo / crate::servicio::PAGINA) as usize];
            dominio
                .fijar(&memoria, desplazamiento, largo, permisos, 0, &mut direcciones)
                .inspect_err(|err| {
                    eprintln!(
                        "disco: DominioFijar de la memoria del cliente ({} bytes desde {}): {} ({:?})",
                        largo,
                        desplazamiento,
                        err.nombre(),
                        err
                    );
                })
                .map(|fijacion| Hecho::Fijada(Fijada { fijacion, direcciones, memoria }))
        }
        Tarea::Traer { memoria, desplazamiento, largo } => {
            let mut datos = Vec::new();
            datos.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
            datos.resize(largo, 0);
            memoria.leer(desplazamiento, &mut datos)?;
            Ok(Hecho::Traida(datos))
        }
        Tarea::Llevar { memoria, desplazamiento, datos } => {
            memoria.escribir(desplazamiento, &datos)?;
            Ok(Hecho::Llevada)
        }
    }
}
