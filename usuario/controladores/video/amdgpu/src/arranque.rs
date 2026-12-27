//! El arranque por pasos: cada uno deja su resultado en el informe y ninguno
//! arrastra a los que no dependen de él. Si el motor gráfico no arranca, la
//! pantalla funciona igual, y al revés.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Avisos, Firmware};
use nv::interfaz::ModoInterrupcion;
use nv::manija::Interrupcion;
use nv::{Aparato, Recurso};

use crate::enlace::{Pantalla, SinMotores};
use crate::gfx::v9::aceleracion::Aceleracion;
use crate::atom::Atom;
use crate::base::aparato;
use crate::base::chips::Chip;
use crate::base::descubrimiento::Tabla;
use crate::base::memoria::{BuferVideo, Memorias, Vram};
use crate::base::registros::{Mmio, TODOS};
use crate::base::{Con, Mapa, bios, chips};
use crate::gfx::v9::dibujo::Dibujo;
use crate::arranque_general::General;
use crate::gpu::Gpu;
use crate::gmc::v9::gart::Gart;
use crate::interfaz::{Falla, Microcodigo, R, Registros};
use crate::motor::motores::Motores;
use crate::smu::energia::Energia;

/// Lo que el firmware tiene al principio de la memoria de video aunque no
/// quepa en la imagen encendida (la del VGA y sus datos).
const RESERVA_INICIAL: u64 = 16 << 20;
/// Sin saber dónde está la imagen encendida, se aparta esto del principio.
const RESERVA_A_CIEGAS: u64 = 64 << 20;
/// Lo del final: la tabla de descubrimiento y la zona del procesador de
/// seguridad.
const RESERVA_FINAL: u64 = 16 << 20;

/// Los archivos de Cezanne y Renoir: `amdgpu/<chip>_<nombre>.bin`.
const MICROCODIGO: [&str; 9] = ["asd", "ce", "dmcub", "me", "mec", "pfp", "rlc", "sdma", "ta"];
/// El único aviso que usa el módulo.
pub const AVISO_INTERRUPCION: u32 = 0;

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
    pub motores: Option<Motores>,
    pub aceleracion: Option<Aceleracion>,
    pub dibujo: Option<Dibujo>,
    pub interrupcion: Option<Interrupcion>,
    /// Para arrancar el motor otra vez si se pierde la memoria de video.
    pub microcodigo: Vec<Microcodigo>,
    /// Una página de memoria de video: al despertar dice si se conservó.
    pub testigo: Option<BuferVideo>,
    pub aparato: Aparato,
    pub chip: Chip,
    /// Lo de los motores que no son los de Renoir y Cezanne.
    pub general: Option<General>,
    /// Lo que mide sin los motores de Renoir y Cezanne; con ellos, miden ellos.
    pub energia: Option<Energia>,
}

/// El microcódigo que haya, sin esperar a un paquete que todavía no se pueda
/// leer: la imagen no depende de él. Lo que falte queda dicho.
fn microcodigo(firmware: &Firmware, chip: &str) -> R<(Vec<Microcodigo>, String)> {
    let mut lista = Vec::new();
    let mut faltan = String::new();
    for nombre in MICROCODIGO {
        match firmware.leer_ya(&format!("amdgpu/{}_{}.bin", chip, nombre)) {
            Ok(datos) => lista.push(Microcodigo { nombre: String::from(nombre), datos }),
            Err(f) => faltan.push_str(&format!("; {}", f)),
        }
    }
    if lista.is_empty() {
        return Err(Falla::nueva(format!("no hay ningún archivo de microcódigo{}", faltan)));
    }
    let detalle = format!("{} archivos{}", lista.len(), faltan);
    Ok((lista, detalle))
}

/// Aparta de la memoria de video lo que el firmware usa.
pub fn apartar(vram: &Vram, atom: Option<&Atom>, pantalla: Option<&Pantalla>) -> String {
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
    aparato: Aparato,
    memoria_fisica: Option<&Recurso>,
    firmware: &Firmware,
    avisos: &Avisos,
) -> Option<Equipo> {
    let tomado = etapas.anotar(
        "aparato",
        aparato::abrir(aparato).map(|abierto| {
            let detalle = format!(
                "{}; BAR 0 de {} MiB, BAR 2 de {} KiB, BAR 5 de {} KiB",
                aparato::describir(&abierto.identidad),
                abierto.bar0.largo() >> 20,
                abierto.campanas.largo() >> 10,
                abierto.registros.largo() >> 10
            );
            (abierto, detalle)
        }),
    )?;
    let chip = chips::prefijo_cezanne(tomado.identidad.aparato);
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
        avisos
            .clave(AVISO_INTERRUPCION)
            .map_err(Falla::from)
            .and_then(|clave| aparato::interrupcion(&aparato, avisos.puerto(), clave))
            .map(|i| (i, format!("{:?}", ModoInterrupcion::Msi))),
    );
    let microcodigo = etapas.anotar("microcódigo", microcodigo(firmware, chip));
    let microcodigo = microcodigo.unwrap_or_default();
    let motores = etapas.anotar(
        "motor gráfico",
        match gart {
            Some(gart) if !microcodigo.is_empty() => {
                motor_grafico(&regs, gart, &memorias, &microcodigo).map(|m| {
                    (Motores::Renoir(Box::new(m)), String::from("memoria reservada; sus etapas siguen"))
                })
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
        aparato,
        chip: Chip { nombre: "", integrada: true },
        general: None,
        energia: None,
    })
}

/// Arranca el motor gráfico sobre la GART ya encendida.
pub fn motor_grafico(regs: &Rc<Mmio>, gart: Rc<Gart>, memorias: &Memorias, microcodigo: &[Microcodigo]) -> R<Gpu> {
    let compartidos: Rc<dyn Registros> = regs.clone();
    Gpu::iniciar(compartidos, gart, memorias, microcodigo)
}
