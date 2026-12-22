//! El arranque por pasos: cada uno deja su resultado en el informe y ninguno
//! arrastra a los que no dependen de él. Si el motor gráfico no arranca, la
//! pantalla funciona igual, y al revés.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAparatos, EntradaAparato};
use biblioteca as nv;
use nv::interfaz::ModoInterrupcion;
use nv::manija::Interrupcion;
use nv::{Aparato, Puerto, Recurso};

use super::enlace::{Pantalla, SinMotores};
use crate::aceleracion::Aceleracion;
use crate::atom::Atom;
use crate::base::aparato;
use crate::base::descubrimiento::Tabla;
use crate::base::memoria::{BuferVideo, Memorias, Vram};
use crate::base::registros::{Mmio, TODOS};
use crate::base::{Con, Mapa, bios};
use crate::dibujo::Dibujo;
use crate::gpu::Gpu;
use crate::gpu::gart::Gart;
use crate::interfaz::{Falla, Microcodigo, R, Registros};
use crate::{PREFIJO_MICROCODIGO, SUFIJO_MICROCODIGO};

/// Lo que el firmware tiene al principio de la memoria de video aunque no
/// quepa en la imagen encendida (la del VGA y sus datos).
const RESERVA_INICIAL: u64 = 16 << 20;
/// Sin saber dónde está la imagen encendida, se aparta esto del principio.
const RESERVA_A_CIEGAS: u64 = 64 << 20;
/// Lo del final: la tabla de descubrimiento y la zona del procesador de
/// seguridad.
const RESERVA_FINAL: u64 = 16 << 20;

/// Los resultados de cada etapa, en el orden en que se hicieron.
#[derive(Default)]
pub struct Etapas(Vec<(String, R<String>)>);

impl Etapas {
    /// Anota una etapa y devuelve su valor si salió bien.
    pub fn anotar<T>(&mut self, nombre: &str, resultado: R<(T, String)>) -> Option<T> {
        match resultado {
            Ok((v, detalle)) => {
                self.0.push((String::from(nombre), Ok(detalle)));
                Some(v)
            }
            Err(e) => {
                nv::eprintln!("video: {}: {}", nombre, e);
                self.0.push((String::from(nombre), Err(e)));
                None
            }
        }
    }

    /// Anota el resultado de algo que no devuelve valor.
    pub fn resultado(&mut self, nombre: &str, resultado: R<String>) {
        self.anotar(nombre, resultado.map(|d| ((), d)));
    }

    pub fn informe(&self, salida: &mut String) {
        for (nombre, r) in &self.0 {
            match r {
                Ok(d) => salida.push_str(&format!("bien {}: {}\n", nombre, d)),
                Err(e) => salida.push_str(&format!("FALLO {}: {}\n", nombre, e)),
            }
        }
    }
}

/// La gráfica tomada y lo que arrancó de ella.
pub struct Equipo {
    pub regs: Rc<Mmio>,
    pub memorias: Memorias,
    pub bios: Vec<u8>,
    pub atom: Option<Atom>,
    pub pantalla: Option<Pantalla>,
    pub motores: Option<Gpu>,
    pub aceleracion: Option<Aceleracion>,
    pub dibujo: Option<Dibujo>,
    pub interrupcion: Option<Interrupcion>,
    /// Para arrancar el motor otra vez si se pierde la memoria de video.
    pub microcodigo: Vec<Microcodigo>,
    /// Una página de memoria de video: al despertar dice si se conservó.
    pub testigo: Option<BuferVideo>,
    _aparato: Aparato,
}

fn elegir(aparatos: &ClienteAparatos) -> R<(Aparato, EntradaAparato)> {
    let (lista, _) = aparatos.listar().con("LISTAR del administrador")?;
    let entrada = lista
        .iter()
        .find(|e| crate::usa(e))
        .copied()
        .ok_or_else(|| Falla::nueva("el administrador no conoce ninguna gráfica AMD (clase 03, fabricante 1002)"))?;
    let aparato = aparatos.obtener(entrada.nombre()).con(&format!("OBTENER «{}»", entrada.nombre()))?;
    Ok((aparato, entrada))
}

fn microcodigo(archivos: &[(String, nv::Memoria)]) -> R<Vec<Microcodigo>> {
    let mut lista = Vec::new();
    for (archivo, memoria) in archivos {
        let nombre = archivo.strip_prefix(PREFIJO_MICROCODIGO).and_then(|n| n.strip_suffix(SUFIJO_MICROCODIGO));
        let Some(nombre) = nombre else { continue };
        let tamano = memoria.tamano().con(&format!("MemoriaTamano de {}", archivo))?;
        let mut datos = alloc::vec![0u8; tamano as usize];
        memoria.leer(0, &mut datos).con(&format!("MemoriaLeer de {}", archivo))?;
        lista.push(Microcodigo { nombre: String::from(nombre), datos });
    }
    if lista.is_empty() {
        return Err(Falla::nueva("el paquete de arranque no trae microcódigo gpu-*.bin"));
    }
    Ok(lista)
}

/// Aparta de la memoria de video lo que el firmware usa.
fn apartar(vram: &Vram, atom: Option<&Atom>, pantalla: Option<&Pantalla>) -> String {
    let mut detalle = String::new();
    match pantalla.and_then(|p| p.estado_actual()) {
        Some((_, s)) => {
            let fin = vram.desplazamiento(s.direccion).map_or(RESERVA_INICIAL, |d| d + u64::from(s.paso) * u64::from(s.alto));
            vram.apartar(0, fin.max(RESERVA_INICIAL), "lo del firmware, con la imagen encendida");
            detalle.push_str(&format!("imagen del firmware en {:#x}; ", s.direccion));
        }
        None => {
            vram.apartar(0, RESERVA_A_CIEGAS, "sin saber dónde está la imagen encendida");
            detalle.push_str("sin estado de la pantalla: se aparta el principio; ");
        }
    }
    match atom.map(Atom::firmware) {
        Some(Ok(f)) => {
            if let Some(r) = f.reserva {
                vram.apartar(r.inicio, r.largo, "lo que el BIOS dice que usa el firmware");
            }
            if f.reserva_manejador != 0 {
                vram.apartar(
                    vram.total.saturating_sub(RESERVA_FINAL + f.reserva_manejador),
                    f.reserva_manejador,
                    "lo que el BIOS pide apartar para él",
                );
            }
        }
        Some(Err(e)) => detalle.push_str(&format!("sin las reservas del BIOS ({}); ", e)),
        None => {}
    }
    vram.apartar(vram.total.saturating_sub(RESERVA_FINAL), RESERVA_FINAL, "tabla de descubrimiento y procesador de seguridad");
    detalle.push_str(&format!("{} MiB libres de {} visibles", vram.libre() >> 20, vram.visible >> 20));
    detalle
}

/// Toma la gráfica y arranca cada parte. Sin aparato, sin tabla o sin memoria
/// de video no hay equipo.
pub fn arrancar(
    etapas: &mut Etapas,
    aparatos: &ClienteAparatos,
    memoria_fisica: Option<&Recurso>,
    archivos: &[(String, nv::Memoria)],
    puerto: &Puerto,
    clave_interrupcion: u64,
) -> Option<Equipo> {
    let tomado = etapas.anotar(
        "aparato",
        elegir(aparatos).and_then(|(a, e)| {
            let abierto = aparato::abrir(a)?;
            let detalle = format!(
                "{} en {:#x} (grupo {}); BAR 0 de {} MiB, BAR 2 de {} KiB, BAR 5 de {} KiB",
                aparato::describir(&abierto.identidad),
                e.direccion,
                e.grupo,
                abierto.bar0.largo() >> 20,
                abierto.campanas.largo() >> 10,
                abierto.registros.largo() >> 10
            );
            Ok((abierto, detalle))
        }),
    )?;
    let aparato::Abierto { aparato, bar0, registros, campanas, .. } = tomado;
    let mut regs = Mmio::nuevo(registros, campanas);
    let tabla = etapas.anotar(
        "tabla de descubrimiento",
        Tabla::leer(&regs, &bar0).map(|t| {
            let bloques: Vec<String> = TODOS
                .iter()
                .filter_map(|&b| t.version(b).map(|v| format!("{:?} {}.{}.{}", b, v.0, v.1, v.2)))
                .collect();
            let detalle = format!("por {}; {} bloques: {}", t.origen, t.ips.len(), bloques.join(", "));
            (t, detalle)
        }),
    )?;
    regs.fijar_bases(tabla.bases());
    let regs = Rc::new(regs);

    let bios = etapas.anotar(
        "BIOS de video",
        bios::leer(&aparato, &bar0, memoria_fisica).map(|b| {
            let detalle = format!("«{}» de la {}", b.atom.nombre(), b.origen);
            (b, detalle)
        }),
    );
    let (rom, mut atom) = match bios {
        Some(b) => (b.rom, Some(b.atom)),
        None => (Vec::new(), None),
    };
    let bar0: Rc<Mapa> = Rc::new(bar0);
    let vram = etapas.anotar(
        "memoria de video",
        Vram::nueva(&regs, bar0, tabla.video).map(|v| {
            let detalle = format!("{} MiB en {:#x}", v.total >> 20, v.base);
            (v, detalle)
        }),
    )?;

    let pantalla = etapas.anotar(
        "pantalla",
        match atom.as_mut() {
            Some(atom) => Pantalla::tomar(&*regs, atom).map(|p| {
                let detalle = match p.estado_actual() {
                    Some((m, s)) => format!("el firmware muestra {}×{} desde {:#x}", m.ancho, m.alto, s.direccion),
                    None => match p.modo_actual() {
                        Some(m) => format!("el firmware muestra {}×{} con una imagen que no se sabe describir", m.ancho, m.alto),
                        None => String::from("el firmware no dejó ninguna salida encendida"),
                    },
                };
                (p, detalle)
            }),
            None => Err(Falla::nueva("sin BIOS de video no se puede programar la pantalla")),
        },
    );
    let detalle = apartar(&vram, atom.as_ref(), pantalla.as_ref());
    etapas.resultado("reservas de la memoria de video", Ok(detalle));
    let memorias = Memorias::nueva(vram, regs.clone());
    let testigo = etapas.anotar(
        "testigo de la memoria de video",
        memorias.reservar_video(4096, 4096).map(|t| (t, String::from("para saber al despertar si se conservó"))),
    );

    let dominio = etapas.anotar(
        "DMA y bus maestro",
        aparato::habilitar_dma(&aparato).map(|d| (d, String::from("dominio de DMA propio"))),
    );
    let gart = dominio.and_then(|d| {
        etapas.anotar("GART", memorias.iniciar_gart(d).map(|g| (g, String::from("memoria del sistema al alcance de la gráfica"))))
    });
    let interrupcion = etapas.anotar(
        "interrupción",
        aparato::interrupcion(&aparato, puerto, clave_interrupcion).map(|i| (i, format!("{:?}", ModoInterrupcion::Msi))),
    );
    let microcodigo = etapas.anotar("microcódigo", microcodigo(archivos).map(|m| {
        let detalle = format!("{} archivos", m.len());
        (m, detalle)
    }));
    let microcodigo = microcodigo.unwrap_or_default();
    let motores = etapas.anotar(
        "motor gráfico",
        match gart {
            Some(gart) if !microcodigo.is_empty() => {
                motor_grafico(&regs, gart, &memorias, &microcodigo).map(|m| (m, String::from("memoria reservada; sus etapas siguen")))
            }
            Some(_) => Err(Falla::nueva("sin microcódigo no arranca")),
            None => Err(Falla::nueva("sin la GART no arranca")),
        },
    );
    if let Some(m) = &motores {
        for (nombre, r) in m.etapas() {
            etapas.resultado(&format!("motor gráfico, {}", nombre), r);
        }
    }
    let aceleracion = etapas.anotar(
        "aceleración",
        match &motores {
            Some(m) => Aceleracion::nueva(m, &memorias),
            None => Aceleracion::nueva(&SinMotores, &memorias),
        }
        .map(|a| {
            let como = if motores.is_some() { "con la gráfica" } else { "por el procesador (sin motor gráfico)" };
            (a, String::from(como))
        }),
    );
    let dibujo = etapas.anotar(
        "dibujo",
        match &motores {
            Some(m) => Dibujo::nuevo(m, &memorias).map(|d| (d, String::from("sombreadores cargados"))),
            None => Err(Falla::nueva("sin motor gráfico no hay dibujo")),
        },
    );
    Some(Equipo {
        regs,
        memorias,
        bios: rom,
        atom,
        pantalla,
        motores,
        aceleracion,
        dibujo,
        interrupcion,
        microcodigo,
        testigo,
        _aparato: aparato,
    })
}

/// Arranca el motor gráfico sobre la GART ya encendida.
pub fn motor_grafico(regs: &Rc<Mmio>, gart: Rc<Gart>, memorias: &Memorias, microcodigo: &[Microcodigo]) -> R<Gpu> {
    let compartidos: Rc<dyn Registros> = regs.clone();
    Gpu::iniciar(compartidos, gart, memorias, microcodigo)
}
