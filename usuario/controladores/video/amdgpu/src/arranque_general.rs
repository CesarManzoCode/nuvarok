//! El arranque de las gráficas que no son Renoir ni Cezanne: se reconocen por
//! sus bloques, se toma la imagen que dejó el firmware y se preparan los
//! búferes y las medidas. No carga microcódigo ni enciende el motor gráfico:
//! las operaciones 2D van por el procesador y el dibujo contesta que no está.
//!
//! Hasta tener reconocido el chip no se escribe nada en el aparato, así que
//! con uno desconocido la imagen básica del firmware sigue.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::{Aparato, Recurso};

use crate::arranque::{Equipo, Etapas, apartar};
use crate::base::memoria::{Memorias, Vram};
use crate::base::registros::Mmio;
use crate::base::chips::Version;
use crate::base::{Mapa, aparato, bios, chips};
use crate::dcn::vista::Vista;
use crate::enlace::{Pantalla, SinMotores};
use crate::gfx::v9::aceleracion::Aceleracion;
use crate::interfaz::{Bloque, Falla};
use crate::smu::energia::Energia;

/// Identificador del bloque de pantalla en la tabla de descubrimiento.
const PANTALLA: u16 = 271;
/// Identificador del bloque de video en la tabla de descubrimiento.
const VIDEO: u16 = 12;

/// Lo que la tabla del chip dice para el video comprimido.
pub struct DelVideo {
    /// La versión del motor, si el chip lo trae entero.
    pub motor: Option<Version>,
    pub graficos: Version,
}

/// Lo del final de la memoria de video que se deja para el firmware: la tabla
/// de descubrimiento y las zonas de sus procesadores. Lo que ocupan de verdad
/// solo lo dice su microcódigo, que aquí no se carga.
const FINAL_DEL_FIRMWARE: u64 = 64 << 20;

/// Toma la gráfica y lo que se pueda usar de ella. `None` si no se reconoce o
/// si no hay forma de mostrar nada: entonces la imagen queda como estaba.
pub fn arrancar(etapas: &mut Etapas, aparato: Aparato, memoria_fisica: Option<&Recurso>) -> Option<(Equipo, DelVideo)> {
    let aparato::Abierto { aparato, identidad, bar0, registros, campanas } = etapas.anotar(
        "aparato",
        aparato::abrir(aparato).map(|abierto| {
            let detalle = format!(
                "{}; {} MiB del BAR 0, BAR 5 de {} KiB",
                aparato::describir(&abierto.identidad),
                abierto.bar0.largo() >> 20,
                abierto.registros.largo() >> 10
            );
            (abierto, detalle)
        }),
    )?;
    let mut regs = Mmio::nuevo(registros, campanas);
    let tabla = etapas.anotar(
        "bloques del chip",
        chips::tabla(&regs, &bar0, identidad.aparato).map(|t| {
            let detalle = format!("por {}; {} bloques", t.origen, t.ips.len());
            (t, detalle)
        }),
    )?;
    let gc = tabla.version(Bloque::Gc);
    let chip = etapas.anotar(
        "chip",
        gc.and_then(chips::reconocer)
            .map(|c| (c, format!("{}, gráficos {:?}", c.nombre, gc.unwrap_or_default())))
            .ok_or_else(|| Falla::nueva(format!("no soportado: una gráfica con el bloque de gráficos {:?}", gc))),
    )?;
    regs.fijar_bases(tabla.bases());
    let video = DelVideo {
        motor: tabla.version(Bloque::Vcn).filter(|_| !tabla.cosechado(VIDEO, 0)),
        graficos: gc.unwrap_or_default(),
    };

    // La ROM se lee antes de poner la vista, que toma para sí el SMUIO.
    let rom = tabla.version(Bloque::Smuio).and_then(chips::registros_rom).filter(|_| !chip.integrada);
    let bios::Bios { rom, mut atom, origen } = etapas.anotar(
        "BIOS de video",
        bios::leer_general(&aparato, &identidad, &regs, rom, &bar0, memoria_fisica).map(|b| (b, String::from("leído"))),
    )?;
    etapas.resultado("BIOS de video, origen", Ok(format!("«{}» de la {}", atom.nombre(), origen)));

    let dmu = tabla.version(Bloque::Dmu).filter(|_| !tabla.cosechado(PANTALLA, 0));
    let vista = etapas.anotar(
        "motor de pantalla",
        match dmu {
            Some(v) => Vista::de(v)
                .map(|x| {
                    let detalle = x.describir();
                    (x, detalle)
                })
                .ok_or_else(|| Falla::nueva(format!("no soportado: un motor de pantalla {:?}", v))),
            None => Err(Falla::nueva("este chip no tiene motor de pantalla")),
        },
    )?;
    let con_cursor = vista.con_cursor();
    regs.poner_vista(vista);
    let regs = Rc::new(regs);

    let bar0: Rc<Mapa> = Rc::new(bar0);
    let mmhub = tabla.version(Bloque::Mmhub);
    let vram = etapas.anotar(
        "memoria de video",
        match mmhub.and_then(chips::registro_base_video) {
            Some(registro) => Vram::con_base_en(&regs, registro, bar0, tabla.video).map(|v| {
                let detalle = format!("{} MiB en {:#x}, {} visibles", v.total >> 20, v.base, v.visible >> 20);
                (v, detalle)
            }),
            None => Err(Falla::nueva(format!("no soportado: un concentrador de memoria {:?}", mmhub))),
        },
    )?;

    let pantalla = etapas.anotar(
        "pantalla",
        Pantalla::tomar_del_firmware(&*regs, &mut atom, con_cursor).and_then(|p| match p.estado_actual() {
            Some((m, s)) => {
                let detalle = format!("el firmware muestra {}×{} desde {:#x}; se usa ese modo", m.ancho, m.alto, s.direccion);
                Ok((p, detalle))
            }
            // Encender una salida apagada pide poner un modo, que aquí no se puede.
            None => Err(Falla::nueva("el firmware no dejó ninguna salida encendida, y en esta generación no se sabe encender otra")),
        }),
    )?;
    let detalle = apartar(&vram, Some(&atom), Some(&pantalla));
    vram.apartar(vram.total.saturating_sub(FINAL_DEL_FIRMWARE), FINAL_DEL_FIRMWARE, "lo del firmware al final de la memoria");
    etapas.resultado("reservas de la memoria de video", Ok(detalle));
    let memorias = Memorias::nueva(vram, regs.clone());
    let memorias = if chips::hdp_invalida(&tabla) { memorias } else { memorias.sin_invalidar() };
    let testigo = etapas.anotar(
        "testigo de la memoria de video",
        memorias.reservar_video(4096, 4096).map(|t| (t, String::from("para saber al despertar si se conservó"))),
    );
    let energia = etapas.anotar(
        "medidas",
        tabla
            .version(Bloque::Mp1)
            .ok_or_else(|| Falla::nueva("la tabla no nombra el procesador de energía"))
            .and_then(|v| Energia::nueva(&*regs, &memorias, v, gc.unwrap_or_default())),
    );
    let aceleracion = etapas.anotar(
        "aceleración",
        Aceleracion::nueva(&SinMotores, &memorias).map(|a| (a, String::from("por el procesador"))),
    );
    etapas.resultado(
        "motor gráfico",
        Err(Falla::nueva(format!("no soportado en {}: sin colas de copia, dibujo ni video por la gráfica", chip.nombre))),
    );
    let equipo = Equipo {
        regs,
        memorias,
        bios: rom,
        atom: Some(atom),
        pantalla: Some(pantalla),
        motores: None,
        aceleracion,
        dibujo: None,
        interrupcion: None,
        microcodigo: Vec::new(),
        testigo,
        aparato,
        chip,
        energia,
    };
    Some((equipo, video))
}
