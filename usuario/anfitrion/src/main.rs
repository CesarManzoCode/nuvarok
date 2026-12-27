//! Anfitrión de manejadores de aparatos (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar` cuando dos o más manejadores
//! (`disco`, `usb`, `red`, `sonido`, `video`, `buses`, `camara`, `wifi`) manejan aparatos de un mismo grupo de
//! aislamiento de la IOMMU: el grupo tiene un solo dueño, así que todos corren
//! en este proceso, cada uno en su hilo, sobre el mismo código que corre cada
//! uno como programa propio. Qué recibe en su mensaje inicial y qué promete,
//! en la biblioteca del crate (`lib.rs`) y en `docs/declaraciones/anfitrion.md`.
//!
//! Para cada canal de servicio que llega abre, con `CONECTAR_MISMO_DUENO`, una
//! conexión propia con el administrador (las conexiones de un mismo anfitrión
//! cuentan como un solo dueño) y corre el manejador en un hilo con 1 MiB de
//! pila, igual que el hilo principal de un programa propio. El proceso vive
//! mientras viva algún manejador. Un manejador que termina lo dice completo
//! (cada servicio escribe su propio fallo); un pánico en cualquiera termina el
//! proceso entero, como en un programa propio.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAdministrador, EntradaAparato};
use anfitrion::{Asignador, Enlaces, MANEJADORES, NOMBRE_CANAL_ADMINISTRADOR, PREFIJO_ENLACE, Propios, indice_de};
use biblioteca as nv;
use controlador::catalogo::{self, Cliente as Catalogo};
use nv::hilo::{self, HiloUnido};
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Recurso, eprintln};

nv::programa!(principal);

/// Pila de cada hilo de manejador: la misma del hilo principal de un programa.
const PILA_MANEJADOR: usize = 1 << 20;

fn principal(mut inicio: Inicio) -> i64 {
    // Una sola suscripción de energía para todo el proceso; cada manejador pide
    // su oyente (`biblioteca::energia`). Se toma antes que las demás manijas.
    if !nv::energia::iniciar_desde(&mut inicio) {
        eprintln!(
            "anfitrion: el mensaje inicial no trae el recurso de energía «{}» (papel::RECURSO): los manejadores no sabrán cuándo reanudar",
            nv::energia::NOMBRE_ENTREGA
        );
    }
    let mut administrador: Option<ClienteAdministrador> = None;
    let mut catalogo: Option<Arc<Catalogo>> = None;
    // (índice en la tabla, canal de servicio)
    let mut servicios: Vec<(usize, Canal)> = Vec::new();
    // Conexiones de los que son clientes de un servicio de otro proceso.
    let mut de_fuera: Vec<(usize, Canal)> = Vec::new();
    let mut recursos = Vec::new();
    for m in inicio.tomar_otras() {
        if m.papel == papel::RECURSO && m.tipo == Some(TipoObjeto::Recurso) {
            recursos.push((m.nombre, Recurso::desde_manija(m.manija)));
            continue;
        }
        if m.papel != papel::CANAL || m.tipo != Some(TipoObjeto::Canal) {
            eprintln!(
                "anfitrion: manija inicial sin uso (papel {}, nombre «{}», tipo {:?}): se cierra",
                m.papel, m.nombre, m.tipo
            );
            continue;
        }
        if m.nombre == NOMBRE_CANAL_ADMINISTRADOR {
            administrador = Some(ClienteAdministrador::nuevo(Canal::desde_manija(m.manija)));
        } else if m.nombre == catalogo::NOMBRE_CANAL {
            catalogo = Some(Arc::new(Catalogo::nuevo(Canal::desde_manija(m.manija))));
        } else if let Some(i) = m.nombre.strip_prefix(PREFIJO_ENLACE).and_then(indice_de) {
            de_fuera.push((i, Canal::desde_manija(m.manija)));
        } else if let Some(i) = indice_de(&m.nombre) {
            servicios.push((i, Canal::desde_manija(m.manija)));
        } else {
            eprintln!("anfitrion: el canal «{}» no es de ningún manejador que se sepa correr: se cierra", m.nombre);
        }
    }
    if servicios.is_empty() {
        eprintln!("anfitrion: el mensaje inicial no trae el canal de servicio de ningún manejador (papel::CANAL)");
        return -(Error::NoEncontrado as i64);
    }
    if administrador.is_none() {
        eprintln!(
            "anfitrion: el mensaje inicial no trae la conexión con el administrador de aparatos «{}» (papel::CANAL): los manejadores que la necesitan no arrancan",
            NOMBRE_CANAL_ADMINISTRADOR
        );
    }
    // Qué aparatos maneja el proceso entero: se lo dicen a cada manejador.
    let indices: Vec<usize> = servicios.iter().map(|(i, _)| *i).collect();
    let asignador = Asignador::nuevo(catalogo.clone());
    let propios: Propios = Arc::new(move |e: &EntradaAparato| indices.iter().any(|&i| asignador.maneja(i, e)));

    // Los manejadores que son clientes de otro que corre aquí mismo (`usb` de
    // `red`) reciben una conexión con él: un par de canales, un extremo para
    // el cliente y el otro para que el servidor lo atienda como una conexión más.
    let mut enlaces: Vec<Enlaces> = servicios.iter().map(|_| Enlaces::default()).collect();
    for k in 0..servicios.len() {
        let Some(servidor) = MANEJADORES[servicios[k].0].cliente_de else { continue };
        let Some(s) = servicios.iter().position(|(i, _)| MANEJADORES[*i].nombre == servidor) else {
            if let Some(n) = de_fuera.iter().position(|(i, _)| *i == servicios[k].0) {
                enlaces[k].servicio = Some(de_fuera.swap_remove(n).1);
            }
            continue;
        };
        match Canal::crear() {
            Ok((del_cliente, del_servidor)) => {
                enlaces[k].servicio = Some(del_cliente);
                enlaces[s].clientes.push(del_servidor);
            }
            Err(e) => eprintln!(
                "anfitrion: {}: no se pudo crear su conexión con «{}»: {} ({:?}); sigue sin ella",
                MANEJADORES[servicios[k].0].nombre,
                servidor,
                e.nombre(),
                e
            ),
        }
    }

    for (k, (i, _)) in servicios.iter().enumerate() {
        if !MANEJADORES[*i].familias.is_empty() {
            enlaces[k].catalogo = catalogo.clone();
        }
    }

    // Cada recurso y cada archivo van al manejador que los pide.
    for (nombre, recurso) in recursos {
        let pedido = servicios.iter().position(|(i, _)| MANEJADORES[*i].recursos.iter().any(|(_, n)| *n == nombre));
        match pedido {
            Some(k) => enlaces[k].recursos.push((nombre, recurso)),
            None => eprintln!("anfitrion: el recurso «{}» no lo pide ningún manejador de este proceso: se cierra", nombre),
        }
    }
    for p in inicio.tomar_programas() {
        match servicios.iter().position(|(i, _)| (MANEJADORES[*i].archivos)(&p.nombre)) {
            Some(k) => enlaces[k].archivos.push((p.nombre, p.memoria)),
            None => eprintln!("anfitrion: el archivo «{}» no lo pide ningún manejador de este proceso", p.nombre),
        }
    }

    let mut hilos: Vec<(&'static str, HiloUnido)> = Vec::new();
    for ((i, canal), enlaces) in servicios.into_iter().zip(enlaces) {
        let m = &MANEJADORES[i];
        // Una conexión propia por manejador, del mismo dueño que las demás.
        let conexion = match administrador.as_ref().map(|a| a.conectar_canal_mismo_dueno()) {
            Some(Ok(c)) => Some(c),
            Some(Err(e)) => {
                eprintln!(
                    "anfitrion: {}: no se pudo abrir su conexión con el administrador (CONECTAR_MISMO_DUENO): {} ({:?})",
                    m.nombre,
                    e.nombre(),
                    e
                );
                None
            }
            None => None,
        };
        let propios = Arc::clone(&propios);
        let (servir, nombre) = (m.servir, m.nombre);
        let correr = move || {
            nv::medir::servicio(nombre);
            servir(canal, conexion, propios, enlaces)
        };
        match hilo::crear(m.nombre, PILA_MANEJADOR, Box::new(correr)) {
            Ok(h) => hilos.push((m.nombre, h)),
            Err(e) => eprintln!("anfitrion: {}: no se pudo crear su hilo: {} ({:?})", m.nombre, e.nombre(), e),
        }
    }
    if hilos.is_empty() {
        eprintln!("anfitrion: ningún manejador pudo arrancar");
        return -(Error::SinMemoria as i64);
    }

    // El proceso vive mientras viva algún manejador.
    let mut codigo = 0i64;
    for (nombre, hilo) in hilos {
        match hilo.unir() {
            Ok(0) => eprintln!("anfitrion: {} terminó con código 0", nombre),
            Ok(c) => {
                eprintln!("anfitrion: {} terminó con código {}", nombre, c);
                if codigo == 0 {
                    codigo = c;
                }
            }
            Err(e) => {
                eprintln!("anfitrion: {}: no se pudo esperar su hilo: {} ({:?})", nombre, e.nombre(), e);
                if codigo == 0 {
                    codigo = -(e as i64);
                }
            }
        }
    }
    codigo
}
