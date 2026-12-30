//! Lo que el escritorio anota de cada cuadro mientras se mide (`nota::CUADRO`): en qué
//! se fue, qué se pintó, por qué y cuánto tardó en verse lo que lo pidió. Sin medir,
//! cada punto cuesta una lectura de memoria.

use alloc::format;
use alloc::vec::Vec;
use core::panic::Location;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::medir::{self, Cuadro, Tabla, nota, parte, pasaba, pintado, vuelta};
use dibujo::Rect;
use dibujo::cuadrilla;

use crate::compositor::Compositor;
use crate::dano::Danos;

/// Lo que se pidió hace más que esto no es lo que se ve en el cuadro.
const VIEJO: i64 = 1_000_000_000;

/// Reparte el tiempo entre `parte::*`: cada vez cuenta desde la anterior.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cronometro {
    /// 0 = no se mide.
    desde: i64,
    partes: [u64; parte::TOTAL],
}

impl Cronometro {
    pub fn empezar() -> Cronometro {
        Cronometro { desde: medir::ahora(), ..Cronometro::default() }
    }

    pub fn parte(&mut self, cual: usize) {
        if let Some(ns) = medir::desde(self.desde) {
            self.partes[cual] += ns;
            self.desde += ns as i64;
        }
    }
}

/// ns de cada `pintado::*` en el cuadro que se está pintando, entre todos los hilos.
static PINTADO: [AtomicU64; pintado::TOTAL] = [const { AtomicU64::new(0) }; pintado::TOTAL];

/// Corre `f` y le cuenta a `que` lo que tarde.
#[inline]
pub fn pintando<R>(que: usize, f: impl FnOnce() -> R) -> R {
    let desde = medir::ahora();
    let r = f();
    if let Some(ns) = medir::desde(desde) {
        PINTADO[que].fetch_add(ns, Ordering::Relaxed);
    }
    r
}

static VUELTA: Tabla<{ vuelta::TOTAL }> = Tabla::nueva(nota::VUELTA);
/// Lo que tarda en recibirse lo que dibuja cada ventana, por su número.
static PRESENTADO: Tabla<512> = Tabla::nueva(nota::PRESENTADO);

/// Las partes de una vuelta del escritorio.
pub struct Vuelta(i64);

impl Vuelta {
    pub fn empezar() -> Vuelta {
        Vuelta(medir::ahora())
    }

    pub fn parte(&mut self, cual: usize) {
        if let Some(ns) = medir::desde(self.0) {
            VUELTA.sumar(cual, ns);
            self.0 += ns as i64;
        }
    }
}

/// Lo que se sabe entre un cuadro y el siguiente.
#[derive(Default)]
pub struct Medida {
    /// La grabación en la que ya se dijeron las ventanas y la configuración.
    pub sesion: u32,
    /// Lo más viejo que no se ha visto: un suceso de teclado o ratón, y lo que entregó un
    /// programa. 0 = nada.
    entrada: i64,
    presentado: i64,
    /// Las barras o los widgets cambiaron algo.
    pub barras: bool,
    /// Al hacer el último cuadro algo seguía moviéndose.
    pub seguia: bool,
}

impl Medida {
    /// Llegó un suceso de teclado o ratón, que el servicio recibió en `instante_ns`.
    pub fn entro(&mut self, instante_ns: u64) {
        let ahora = medir::ahora();
        // Si lo de antes no cambió nada a la vista, ya no se le espera.
        if ahora != 0 && (self.entrada == 0 || ahora - self.entrada > VIEJO) {
            self.entrada = i64::try_from(instante_ns).ok().filter(|i| *i != 0 && *i <= ahora).unwrap_or(ahora);
        }
    }

    /// La ventana entregó algo nuevo, que empezó a recibirse en `desde`.
    pub fn presento(&mut self, ventana: u32, desde: i64) {
        if let Some(ns) = medir::desde(desde) {
            PRESENTADO.sumar(ventana as usize % 512, ns);
            if self.presentado == 0 {
                self.presentado = desde;
            }
        }
    }

    /// Lo que había por verse ya va en un cuadro.
    pub fn visto(&mut self) {
        (self.entrada, self.presentado, self.barras) = (0, 0, false);
    }

    /// Empieza el cuadro de un monitor, tras `animado` ns moviendo lo que se anima.
    /// `pasaba`: los bits que ya se saben. `None` si no se mide.
    pub fn cuadro(&self, monitor: usize, animado: u64, danos: &Danos, pasaba: u32, periodo: u64) -> Option<EnVuelo> {
        let ahora = medir::ahora();
        if ahora == 0 {
            return None;
        }
        // De otra grabación o de algo que no cambió nada.
        let vale = |i: i64| if i != 0 && ahora - i <= VIEJO { i } else { 0 };
        let (entrada, presentado) = (vale(self.entrada), vale(self.presentado));
        let bit = |si: bool, bit: u32| if si { bit } else { 0 };
        let pasaba = pasaba
            | bit(self.barras, pasaba::BARRAS)
            | bit(self.seguia, pasaba::SEGUIDO)
            | bit(entrada != 0, pasaba::ENTRADA)
            | bit(presentado != 0, pasaba::PROGRAMA);
        // Lo que dejó el anterior de otro monitor no es de este.
        PINTADO.iter().for_each(|p| p.store(0, Ordering::Relaxed));
        cuadrilla::esperado();
        let mut c = Cuadro { monitor: monitor as u16, periodo: corto(periodo), pasaba, ..Cuadro::default() };
        c.partes[parte::ANIMAR] = corto(animado);
        Some(EnVuelo { desde: ahora - animado as i64, copiado: ahora, primero: danos.desde(), motivo: danos.motivo(), entrada, presentado, c })
    }
}

fn corto(ns: u64) -> u32 {
    u32::try_from(ns).unwrap_or(u32::MAX)
}

/// Un cuadro que todavía no está a la vista.
#[derive(Debug)]
pub struct EnVuelo {
    desde: i64,
    /// Desde cuándo se cuenta la parte que sigue.
    copiado: i64,
    /// Cuándo cambió lo primero de lo que trae.
    primero: i64,
    motivo: Option<&'static Location<'static>>,
    entrada: i64,
    presentado: i64,
    c: Cuadro,
}

impl EnVuelo {
    /// Ya está compuesto; sigue copiarlo.
    pub fn compuesto(&mut self, de: &Compositor, danos: &Danos, ventanas: usize) {
        let c = &mut self.c;
        for (a, b) in c.partes.iter_mut().zip(de.reloj.partes) {
            *a = a.saturating_add(corto(b));
        }
        for (a, b) in c.pintado.iter_mut().zip(&PINTADO) {
            *a = corto(b.swap(0, Ordering::Relaxed));
        }
        c.espera = corto(cuadrilla::esperado());
        let area = |r: &Rect| r.ancho.max(0) as u32 * r.alto.max(0) as u32;
        c.puntos = danos.zonas().iter().map(area).sum();
        c.pantalla = area(&de.pantalla());
        c.zonas = danos.zonas().len() as u16;
        c.ventanas = ventanas as u16;
        c.desenfoques = de.desenfoques;
        self.copiado = medir::ahora();
    }

    /// Ya está en la pantalla; falta que entre en el monitor.
    pub fn copiado(&mut self) {
        if let Some(ns) = medir::desde(self.copiado) {
            self.c.partes[parte::COPIAR] = corto(ns);
            self.copiado += ns as i64;
        }
    }

    /// Quedó a la vista. `ultimo`: cuándo quedó el anterior del mismo monitor.
    pub fn a_la_vista(mut self, ultimo: &mut i64) {
        let ahora = medir::ahora();
        if ahora == 0 {
            *ultimo = 0;
            return;
        }
        let entre = |desde: i64| if desde == 0 { 0 } else { corto(u64::try_from(ahora - desde).unwrap_or(0)) };
        let c = &mut self.c;
        c.partes[parte::MOSTRAR] = entre(self.copiado);
        (c.respuesta, c.de_programa, c.desde_anterior) = (entre(self.entrada), entre(self.presentado), entre(*ultimo));
        if *ultimo != 0 && self.primero != 0 && self.primero <= *ultimo {
            c.pasaba |= pasaba::SEGUIDO;
        }
        *ultimo = ahora;
        let mut bytes = Vec::from(c.en_bytes());
        if let Some(m) = self.motivo {
            let archivo = m.file().rsplit_once("src/").map_or(m.file(), |p| p.1);
            bytes.extend_from_slice(format!("{}:{}", archivo, m.line()).as_bytes());
        }
        medir::anotar(nota::CUADRO, u64::from(entre(self.desde)), &bytes);
    }
}
