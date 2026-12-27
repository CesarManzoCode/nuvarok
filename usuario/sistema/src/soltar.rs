//! Lo que una pieza del equipo pide soltar o comprobar antes de actuar (la base
//! de un portátil que se separa, el cambio de gráfica): se atiende en un hilo
//! aparte, se contesta con lo que siga en uso y eso mismo se muestra.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::discos::Origen;
use biblioteca as nv;
use buses::plataforma::protocolo::{Aviso, Cliente as Plataforma, leer_aviso};
use controlador::familias::plataforma::{Novedad, Orden, Soltar};
use entorno::pantallas::{Equipo, Grafica, grafica, monitor};
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, eprintln};

use crate::base::{self, Base};
use crate::plataforma_teclas;

/// Lo que se insiste en desmontar lo que un programa está por soltar.
const INTENTOS_DE_DESMONTAR: u32 = 20;

struct Soltador {
    archivos: archivos::Cliente,
    video: Option<video::cliente::Cliente>,
    /// El disco desde el que arrancó Nuvarok.
    arranque: Option<Origen>,
}

/// Empieza a escuchar, si `inicio` dio la conexión con `buses`: pide otra suya,
/// con su propia suscripción. De los avisos solo atiende lo que se pide soltar;
/// las teclas son de `plataforma_teclas`.
pub fn vigilar(base: &Base, archivos: &archivos::Cliente) {
    let Some(primera) = &base.buses else { return };
    let canal = match base::conectar_sin_esperar(primera) {
        Ok(c) => c,
        Err(t) => {
            eprintln!("sistema: no se soltará nada antes de separar una base o cambiar de gráfica: {}", t);
            return;
        }
    };
    let propia = match crate::levantar::conexion_archivos(archivos) {
        Ok(c) => archivos::Cliente::nuevo(c),
        Err(t) => {
            eprintln!("sistema: no se soltará nada antes de separar una base o cambiar de gráfica: {}", t);
            return;
        }
    };
    let video = base.video.as_ref().and_then(|v| v.conectar().ok());
    let s = Soltador { archivos: propia, video, arranque: base.arranque };
    if let Err(e) = nv::hilo::lanzar("soltar equipo", move || {
        s.atender(canal);
        0
    }) {
        eprintln!("sistema: crear el hilo que suelta el equipo: {} ({:?})", e.nombre(), e);
    }
}

fn es_integrada(g: &Grafica) -> bool {
    g.nombre.contains("Intel")
}

/// La gráfica de ese tipo que está en marcha.
fn en_marcha(e: &Equipo, integrada: bool) -> Option<&Grafica> {
    e.graficas.iter().find(|g| es_integrada(g) == integrada && g.es & grafica::EN_MARCHA != 0)
}

impl Soltador {
    fn conectar(canal: &Canal) -> Result<(Plataforma, Canal), String> {
        let plataforma = plataforma_teclas::familia(canal)?;
        let avisos = plataforma.suscribir().map_err(|f| format!("{}", f))?;
        Ok((plataforma, avisos))
    }

    fn atender(&self, canal: Canal) {
        let (plataforma, avisos) = match Self::conectar(&canal) {
            Ok(x) => x,
            Err(t) => {
                eprintln!("sistema: sin avisos del equipo: {}", t);
                return;
            }
        };
        loop {
            let m = match avisos.esperar_mensaje(PLAZO_INFINITO) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("sistema: se cortaron los avisos del equipo: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            match leer_aviso(&m.datos) {
                Ok(Aviso::Parte(parte, Novedad::PideSoltar(que))) => {
                    let en_uso = self.soltar(que);
                    for t in &en_uso {
                        eprintln!("sistema: {}", t);
                    }
                    if let Err(f) = plataforma.ordenar(parte, &Orden::Soltado(en_uso)) {
                        eprintln!("sistema: contestar al equipo: {}", f);
                    }
                }
                Ok(Aviso::Parte(_, Novedad::Fallo(t))) => eprintln!("sistema: {}", t),
                // Un aviso que no se entiende ya lo dice `plataforma_teclas`.
                Ok(_) | Err(_) => {}
            }
        }
    }

    /// Lo que sigue en uso y lo impide; nada si se puede seguir.
    fn soltar(&self, que: Soltar) -> Vec<String> {
        let equipo = self.video.as_ref().map(|v| crate::monitores::equipo(v).map_err(|f| format!("preguntar a video: {}", f.texto)));
        match (que, equipo) {
            (Soltar::Base, equipo) => {
                let mut en_uso = match equipo {
                    Some(Ok(e)) => monitores_de_otra(&e, true),
                    Some(Err(t)) => vec![t],
                    None => Vec::new(),
                };
                // Si ya no se puede separar, no se desmonta nada.
                if en_uso.is_empty() {
                    en_uso = self.desmontar_usb();
                }
                en_uso
            }
            (_, None) => vec![String::from("no hay servicio de video para comprobar la pantalla")],
            (_, Some(Err(t))) => vec![t],
            (Soltar::Grafica { integrada }, Some(Ok(e))) => {
                if !e.graficas.iter().any(es_integrada) {
                    return vec![String::from("no se sabe cuál de las gráficas es la integrada")];
                }
                if en_marcha(&e, integrada).is_none() {
                    return vec![format!("la gráfica {} no está en marcha", nombre_de(integrada))];
                }
                monitores_de_otra(&e, integrada)
            }
            (Soltar::Imagen { integrada }, Some(Ok(e))) => {
                let hay = en_marcha(&e, integrada).is_some_and(|g| {
                    let interna = monitor::INTERNO | monitor::ENCENDIDO;
                    e.monitores.iter().any(|m| m.aparato == g.aparato && m.es & interna == interna)
                });
                if hay {
                    Vec::new()
                } else {
                    vec![format!("la pantalla interna no tiene imagen en la gráfica {}", nombre_de(integrada))]
                }
            }
        }
    }

    /// Desmonta lo que está en discos USB (lo de una base lo está). Con
    /// archivos abiertos en alguno, o si alguno es el disco del que arrancó el
    /// sistema, no se toca ninguno.
    fn desmontar_usb(&self) -> Vec<String> {
        if let Err(e) = self.archivos.vaciar_todo() {
            return vec![format!("llevar al disco lo pendiente: {}", e)];
        }
        let mut montajes = match self.archivos.montajes() {
            Ok(m) => m,
            Err(e) => return vec![format!("listar lo montado: {}", e)],
        };
        montajes.retain(|m| m.disco.as_ref().is_some_and(|d| matches!(d.origen, Origen::Usb(_))));
        // Sin saber cuál es el de arranque, podría ser cualquiera de ellos.
        if self.arranque.is_none() && !montajes.is_empty() {
            return vec![String::from("no se sabe desde qué disco arrancó el sistema: se cancela, no se desmonta ningún disco USB")];
        }
        let de_arranque: Vec<String> = montajes
            .iter()
            .filter(|m| m.disco.as_ref().is_some_and(|d| Some(d.origen) == self.arranque))
            .map(|m| format!("{} está en el disco desde el que arrancó el sistema: se cancela, ese disco no se desmonta", m.punto))
            .collect();
        if !de_arranque.is_empty() {
            return de_arranque;
        }
        let abiertos: Vec<String> = montajes
            .iter()
            .filter(|m| m.abiertos > 0)
            .map(|m| format!("{} tiene {} archivos abiertos", m.punto, m.abiertos))
            .collect();
        if !abiertos.is_empty() {
            return abiertos;
        }
        // Lo último montado puede estar dentro de lo anterior.
        montajes.sort_by_key(|m| core::cmp::Reverse(m.id));
        let mut quedan = Vec::new();
        for m in montajes {
            let mut hecho = self.archivos.desmontar_id(m.id, false);
            for _ in 0..INTENTOS_DE_DESMONTAR {
                if hecho.is_ok() {
                    break;
                }
                let _ = nv::llamada::dormir(plazo_en(Duracion::desde_ms(100)));
                hecho = self.archivos.desmontar_id(m.id, false);
            }
            if let Err(e) = hecho {
                quedan.push(format!("desmontar {}: {}", m.punto, e));
            }
        }
        quedan
    }
}

fn nombre_de(integrada: bool) -> &'static str {
    if integrada { "integrada" } else { "dedicada" }
}

/// Los monitores encendidos que no son el interno y cuelgan de la gráfica que
/// no es la de destino.
fn monitores_de_otra(e: &Equipo, integrada: bool) -> Vec<String> {
    e.monitores
        .iter()
        .filter(|m| m.es & monitor::ENCENDIDO != 0 && m.es & monitor::INTERNO == 0)
        .filter_map(|m| e.graficas.iter().find(|g| g.aparato == m.aparato).map(|g| (m, g)))
        .filter(|(_, g)| es_integrada(g) != integrada)
        .map(|(m, g)| format!("el monitor {} está en uso en {}", m.nombre, g.nombre))
        .collect()
}
