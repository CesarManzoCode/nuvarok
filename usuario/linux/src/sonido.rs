//! `/dev/snd`: el sonido de los programas de Linux. La personalidad es una
//! tarjeta de ALSA cuyos flujos suenan y se graban por el servicio `sonido`,
//! así que alsa-lib y los servidores de sonido de la distribución funcionan
//! sin cambios. Declaración: `docs/declaraciones/linux-pantalla.md`.

mod control;
mod parametros;
mod pcm;
mod reloj;

pub use pcm::Informe;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use biblioteca as nv;
use nv::sinc::{Mutex, Una};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, eprintln};
use sonido::Cliente;

use crate::archivo::{Archivo, modo};
use crate::archivos::virtuales::{self, AbrirAparato, Aparato};
use crate::contexto::contexto;
use crate::hilo::Timbre;

/// Nombre corto y largo de la tarjeta, como los ve ALSA.
pub const NOMBRE: &str = "Nuvarok";
pub const DESCRIPCION: &str = "Sonido de Nuvarok";
/// Subdispositivos que se anuncian en cada sentido (todos se mezclan).
pub const SUBDISPOSITIVOS: u32 = 8;

static TARJETA: Una<&'static Tarjeta> = Una::new();

/// Hay tarjeta (la sesión tiene servicio de sonido y arrancó).
pub fn hay() -> bool {
    TARJETA.obtener().is_some()
}

fn vivos(t: &Tarjeta) -> Vec<Arc<pcm::Pcm>> {
    let mut f = t.flujos.tomar();
    f.retain(|p| p.strong_count() != 0);
    f.iter().filter_map(Weak::upgrade).collect()
}

/// Cómo está el flujo abierto en un subdispositivo; `None` = cerrado.
pub fn informe(captura: bool, subdispositivo: u32) -> Option<Informe> {
    let t = TARJETA.obtener()?;
    // La lista se suelta antes de mirar el flujo: cada uno tiene su candado.
    let flujos = vivos(t);
    flujos.iter().find(|p| p.es(captura, subdispositivo)).map(|p| p.informe_de_proc())
}

/// La única tarjeta: la conexión con el servicio y lo que está abierto.
pub struct Tarjeta {
    cliente: Cliente,
    flujos: Mutex<Vec<Weak<pcm::Pcm>>>,
    controles: Mutex<Vec<Weak<control::Control>>>,
    /// Despierta al hilo que mueve las muestras.
    timbre: Timbre,
}

/// Instante monotónico como `struct timespec`.
fn marca() -> [u64; 2] {
    let ns = Instante::ahora().como_ns().max(0) as u64;
    [ns / 1_000_000_000, ns % 1_000_000_000]
}

/// Copia `texto` en un campo de C, terminado en 0.
fn poner_texto(campo: &mut [u8], texto: &str) {
    let n = texto.len().min(campo.len().saturating_sub(1));
    campo.fill(0);
    campo[..n].copy_from_slice(&texto.as_bytes()[..n]);
}

/// Mueve las muestras de los flujos en marcha.
fn mover(t: &'static Tarjeta) {
    loop {
        t.timbre.limpiar();
        let mut activos = false;
        for p in vivos(t) {
            activos |= p.paso();
        }
        t.timbre.dormir(activos.then(|| Instante::ahora().mas(Duracion::desde_ms(5))));
    }
}

fn aparato(ruta: &str, menor: u32, abrir: AbrirAparato) {
    virtuales::registrar(Aparato {
        ruta: String::from(ruta),
        modo: modo::CARACTERES | 0o666,
        grupo: 0,
        // El mayor de ALSA y los menores de la tarjeta 0.
        mayor: 116,
        menor,
        abrir,
    });
}

/// Registra los aparatos de `/dev/snd` si hay servicio de sonido. Al arrancar.
pub fn arrancar() {
    let Some(canal) = &contexto().sonido else { return };
    // Una conexión propia: los flujos son de ella.
    let canal = match canal.duplicar_igual() {
        Ok(m) => Canal::desde_manija(m),
        Err(e) => {
            eprintln!("linux: sonido: no se pudo duplicar el canal del servicio: {}", e.nombre());
            return;
        }
    };
    let cliente = match Cliente::nuevo(canal).conectar() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("linux: sonido: no se pudo conectar con el servicio: {}", e);
            return;
        }
    };
    let t: &'static Tarjeta = Box::leak(Box::new(Tarjeta {
        cliente,
        flujos: Mutex::new(Vec::new()),
        controles: Mutex::new(Vec::new()),
        timbre: Timbre::nuevo(),
    }));
    match nv::hilo::crear(
        "sonido",
        128 * 1024,
        Box::new(move || {
            mover(t);
            0
        }),
    ) {
        Ok(h) => h.desprender(),
        Err(e) => {
            eprintln!("linux: sonido: no se pudo crear el hilo: {}", e.nombre());
            return;
        }
    }
    for (ruta, menor, captura) in [("snd/pcmC0D0p", 16, false), ("snd/pcmC0D0c", 24, true)] {
        aparato(
            ruta,
            menor,
            Box::new(move |h, banderas| {
                let p = pcm::Pcm::nuevo(t, captura, banderas, h.proceso.pid)?;
                // El primer subdispositivo libre, con la lista tomada.
                let abiertos = vivos(t);
                let mut flujos = t.flujos.tomar();
                let libre = (0..).find(|n| !abiertos.iter().any(|o| o.es(captura, *n))).unwrap_or(0);
                p.fijar_subdispositivo(libre);
                flujos.push(Arc::downgrade(&p));
                drop(flujos);
                Ok(p as Arc<dyn Archivo>)
            }),
        );
    }
    aparato(
        "snd/controlC0",
        0,
        Box::new(move |_h, _banderas| {
            let c = control::Control::nuevo(t);
            let mut v = t.controles.tomar();
            v.retain(|c| c.strong_count() != 0);
            v.push(Arc::downgrade(&c));
            Ok(c as Arc<dyn Archivo>)
        }),
    );
    aparato("snd/timer", 33, Box::new(|_h, _banderas| Ok(reloj::Reloj::nuevo()? as Arc<dyn Archivo>)));
    // Una segunda llamada no cambia la que ya está.
    let _ = TARJETA.iniciar(t);
}
