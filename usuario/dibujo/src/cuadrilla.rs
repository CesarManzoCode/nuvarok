//! Los hilos que ayudan a dibujar: quien reparte trabaja también y no vuelve
//! hasta que todo está hecho. Se crean la primera vez que hacen falta y luego
//! duermen; sin ellos, o si ya están ocupados, el trabajo lo hace quien llama.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicUsize, Ordering};

use biblioteca::hilo;
use biblioteca::sinc::{Condvar, Mutex, Una};

/// Los que hay, contando a quien reparte.
const MAXIMO: usize = 16;
/// Con menos elementos, despertar a los demás cuesta más que hacerlo.
const POCOS: usize = 24 * 1024;
const PILA: usize = 256 * 1024;

#[derive(Clone, Copy)]
struct Encargo(*const (dyn Fn(usize) + Sync));

// SEGURIDAD: apunta a algo `Sync` que vive hasta que `repartir` vuelve, y no
// vuelve mientras quede alguien dentro.
unsafe impl Send for Encargo {}

struct Estado {
    turno: u64,
    encargo: Option<Encargo>,
    partes: usize,
    /// Cuántos están en el encargo.
    dentro: usize,
}

struct Cuadrilla {
    estado: Mutex<Estado>,
    hay: Condvar,
    fin: Condvar,
    siguiente: AtomicUsize,
    /// La tiene quien reparte.
    libre: Mutex<()>,
}

static CUADRILLA: Una<Option<&'static Cuadrilla>> = Una::new();

/// Los procesadores lógicos de la máquina, según el propio procesador.
fn procesadores() -> usize {
    use core::arch::x86_64::__cpuid_count;
    if __cpuid_count(0, 0).eax >= 0xb {
        let n = (__cpuid_count(0xb, 1).ebx & 0xffff) as usize;
        if n != 0 {
            return n;
        }
    }
    (__cpuid_count(1, 0).ebx >> 16 & 0xff).max(1) as usize
}

fn cuadrilla() -> Option<&'static Cuadrilla> {
    *CUADRILLA.obtener_o_iniciar(|| {
        // Quedan procesadores para los programas que se están dibujando.
        let ayudantes = (procesadores() * 2 / 3).min(MAXIMO).saturating_sub(1);
        if ayudantes == 0 {
            return None;
        }
        let c: &'static Cuadrilla = Box::leak(Box::new(Cuadrilla {
            estado: Mutex::new(Estado { turno: 0, encargo: None, partes: 0, dentro: 0 }),
            hay: Condvar::new(),
            fin: Condvar::new(),
            siguiente: AtomicUsize::new(0),
            libre: Mutex::new(()),
        }));
        let mut hay = false;
        for _ in 0..ayudantes {
            let trabajar = Box::new(move || c.trabajar());
            match hilo::crear("dibujo", PILA, trabajar) {
                Ok(h) => {
                    h.desprender();
                    hay = true;
                }
                Err(_) => break,
            }
        }
        hay.then_some(c)
    })
}

impl Cuadrilla {
    fn trabajar(&self) -> i64 {
        let mut visto = 0;
        let mut e = self.estado.tomar();
        loop {
            match e.encargo {
                Some(encargo) if e.turno != visto => {
                    visto = e.turno;
                    e.dentro += 1;
                    let partes = e.partes;
                    drop(e);
                    // SEGURIDAD: `dentro` cuenta a este hilo, así que `repartir`
                    // no ha vuelto y el encargo vive.
                    self.hacer(partes, unsafe { &*encargo.0 });
                    e = self.estado.tomar();
                    e.dentro -= 1;
                    if e.dentro == 0 {
                        self.fin.avisar_uno();
                    }
                }
                _ => e = self.hay.esperar(e),
            }
        }
    }

    fn hacer(&self, partes: usize, f: &(dyn Fn(usize) + Sync)) {
        loop {
            let i = self.siguiente.fetch_add(1, Ordering::Relaxed);
            if i >= partes {
                return;
            }
            f(i);
        }
    }
}

/// Llama a `f` una vez con cada número de 0 a `partes`, en cualquier orden y a
/// la vez desde varios hilos.
pub fn repartir(partes: usize, f: &(dyn Fn(usize) + Sync)) {
    let c = if partes > 1 { cuadrilla() } else { None };
    // Repartido dentro de un reparto, o desde otro hilo a la vez: aquí mismo.
    let Some((c, _suya)) = c.and_then(|c| c.libre.intentar_tomar().map(|g| (c, g))) else {
        return (0..partes).for_each(f);
    };
    // SEGURIDAD: solo se alarga la vida del puntero; lo que dice `Encargo`.
    let encargo = Encargo(unsafe {
        core::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), *const (dyn Fn(usize) + Sync + 'static)>(f)
    });
    {
        let mut e = c.estado.tomar();
        c.siguiente.store(0, Ordering::Relaxed);
        e.turno += 1;
        (e.encargo, e.partes) = (Some(encargo), partes);
    }
    c.hay.avisar_todos();
    c.hacer(partes, f);
    // Nadie más entra, y se espera a los que siguen en su parte.
    let mut e = c.estado.tomar();
    e.encargo = None;
    while e.dentro != 0 {
        e = c.fin.esperar(e);
    }
}

/// Algo que varios hilos van a leer a la vez.
pub struct Prestado<T>(T);

// SEGURIDAD: lo promete quien lo crea.
unsafe impl<T> Sync for Prestado<T> {}

impl<T> Prestado<T> {
    /// # Seguridad
    /// Mientras se reparte, nadie puede cambiar nada de lo que se alcance desde
    /// aquí: tampoco clonar o soltar un `Rc`, ni tomar un `RefCell`.
    pub unsafe fn nuevo(v: T) -> Prestado<T> {
        Prestado(v)
    }

    pub fn ver(&self) -> &T {
        &self.0
    }
}

/// Reparte `datos` en tiras de `largo` elementos (la última puede ser menor) y
/// llama a `f` con el número de cada una y la tira.
pub fn por_tiras<T: Send>(datos: &mut [T], largo: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let (largo, total) = (largo.max(1), datos.len());
    if total < POCOS {
        return datos.chunks_mut(largo).enumerate().for_each(|(i, t)| f(i, t));
    }
    // SEGURIDAD: cada número se da una vez y sus tiras no se pisan.
    let base = unsafe { Prestado::nuevo(datos.as_mut_ptr()) };
    repartir(total.div_ceil(largo), &|i| {
        let desde = i * largo;
        let n = largo.min(total - desde);
        // SEGURIDAD: `[desde, desde + n)` está dentro de `datos` y es solo suya.
        f(i, unsafe { core::slice::from_raw_parts_mut(base.ver().add(desde), n) })
    });
}
