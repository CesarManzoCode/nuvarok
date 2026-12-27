//! Las gráficas y los monitores que hay, como los pide `sistema::orden::PANTALLAS`.

use alloc::string::String;
use alloc::vec::Vec;

use entorno::llamar::{Fallo, R};
use entorno::pantallas::{Equipo, Grafica, Monitor, ModoVisto, grafica, monitor};
use video::cliente::{Cliente, ErrorVideo};
use video::protocolo::varias::{es, estado_grafica};

/// Modos que se cuentan de cada monitor como mucho.
const MAXIMO_MODOS: usize = 64;

fn fallo(e: ErrorVideo) -> Fallo {
    Fallo { error: e.error, texto: if e.texto.is_empty() { String::new() } else { alloc::format!("video: {}", e.texto) } }
}

fn bits(pares: &[(bool, u32)]) -> u32 {
    pares.iter().filter(|p| p.0).fold(0u32, |a, p| a | p.1)
}

/// El preferido primero y los demás de mayor a menor, sin repetir.
fn modos(video: &Cliente, de: u32, conector: u32) -> Vec<ModoVisto> {
    let mut lista = video.modos_de(de, conector).unwrap_or_default();
    lista.retain(|m| !m.entrelazado);
    lista.sort_by_key(|m| (!m.preferido, u64::MAX - u64::from(m.ancho) * u64::from(m.alto), u32::MAX - m.milihertz()));
    let mut vistos: Vec<ModoVisto> = Vec::new();
    for m in lista {
        let v = (m.ancho, m.alto, m.milihertz());
        // 59,94 y 60 se piden igual.
        if !vistos.iter().any(|x| (x.0, x.1) == (v.0, v.1) && x.2.abs_diff(v.2) < 500) && vistos.len() < MAXIMO_MODOS {
            vistos.push(v);
        }
    }
    vistos
}

pub fn equipo(video: &Cliente) -> R<Equipo> {
    let graficas = video.graficas().map_err(fallo)?;
    let codecs = video.codecs().unwrap_or_default();
    let mut e = Equipo::default();
    for g in &graficas {
        let medidas = if g.estado == estado_grafica::EN_MARCHA { video.medidas(g.id).ok() } else { None };
        let cuantos = |codifica: u32| codecs.iter().filter(|c| c.grafica == g.id && c.codifica == codifica).count() as u32;
        e.graficas.push(Grafica {
            aparato: String::from(g.aparato()),
            nombre: String::from(g.nombre()),
            es: bits(&[
                (g.principal != 0, grafica::PRINCIPAL),
                (g.estado == estado_grafica::EN_MARCHA, grafica::EN_MARCHA),
                (g.estado == estado_grafica::APAGADA, grafica::APAGADA),
            ]),
            temperatura: medidas.as_ref().and_then(|m| m.temperatura()),
            potencia_mw: medidas.as_ref().and_then(|m| m.potencia_mw()),
            codecs: (cuantos(0), cuantos(1)),
        });
    }
    for p in video.pantallas().map_err(fallo)? {
        let conectado = p.es(es::CONECTADA);
        e.monitores.push(Monitor {
            nombre: String::from(p.nombre()),
            aparato: graficas.iter().find(|g| g.id == p.grafica).map(|g| String::from(g.aparato())).unwrap_or_default(),
            es: bits(&[
                (conectado, monitor::CONECTADO),
                (p.es(es::ENCENDIDA), monitor::ENCENDIDO),
                (p.es(es::INTERNA), monitor::INTERNO),
                (p.es(es::CON_BRILLO), monitor::CON_BRILLO),
                (p.es(es::DEL_NUCLEO), monitor::PRINCIPAL),
            ]),
            modo: match video::interfaz::Modo::from(&p.modo) {
                m if m.ancho == 0 => (0, 0, 0),
                m => (m.ancho, m.alto, m.milihertz()),
            },
            modos: if conectado { modos(video, p.grafica, p.conector) } else { Vec::new() },
        });
    }
    Ok(e)
}
