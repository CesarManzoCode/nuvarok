//! El texto de un códec para el informe: grupos, widgets y pines.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use controlador::familias::sonido::{FRECUENCIAS, PROFUNDIDADES, Presencia};

use crate::codec::{Amp, Codec, Widget};
use crate::verbos::tipo_widget;

fn lista<T: core::fmt::Display>(mascara: u32, valores: &[T]) -> String {
    let mut t = String::new();
    for (i, v) in valores.iter().enumerate() {
        if mascara & (1 << i) != 0 {
            if !t.is_empty() {
                t.push(' ');
            }
            let _ = write!(t, "{}", v);
        }
    }
    t
}

fn amp_texto(nombre: &str, a: &Amp) -> String {
    if !a.presente {
        return String::new();
    }
    format!(
        " · amp {}: 0 dB en {}, {} pasos de {}.{} dB{}",
        nombre,
        a.desplazamiento(),
        a.pasos(),
        a.paso_cuartos_db() / 4,
        (a.paso_cuartos_db() % 4) * 25,
        if a.puede_silenciar() { ", silenciable" } else { "" }
    )
}

fn ubicacion(u: u8) -> &'static str {
    match u & 0x30 {
        0x00 => "externa",
        0x10 => "interna",
        0x20 => "otro chasis",
        _ => "otra",
    }
}

pub fn presencia(p: Presencia) -> &'static str {
    match p {
        Presencia::Desconectado => "desconectada",
        Presencia::Conectado => "conectada",
        Presencia::Fijo => "fija",
        Presencia::NoDetectable => "no detectable",
    }
}

fn widget_linea(w: &Widget) -> String {
    let mut t = format!("    widget {:#04x} {}", w.nid, tipo_widget::nombre(w.tipo));
    match (&w.pin, &w.conversor) {
        (Some(p), _) => {
            let _ = write!(
                t,
                ": caps {:#010x}, config {:#010x} (conectividad {}, dispositivo {}, ubicación {}, conector {}, color {}, asociación {}.{}){}{}{}{}",
                p.caps,
                p.config,
                match p.conectividad() {
                    0 => "jack",
                    1 => "ninguna",
                    2 => "fija",
                    _ => "jack y fija",
                },
                p.dispositivo(),
                ubicacion(p.ubicacion()),
                p.tipo_conexion(),
                p.color(),
                p.asociacion(),
                p.secuencia(),
                if p.puede_salir() { " · salida" } else { "" },
                if p.puede_entrar() { " · entrada" } else { "" },
                if p.detecta_presencia() { " · detecta presencia" } else { "" },
                if p.es_hdmi_dp() { " · HDMI/DP" } else { "" },
            );
        }
        (None, Some(c)) => {
            let _ = write!(
                t,
                ": {} canales, {}, frecuencias [{}] Hz, profundidades [{}] bits, formatos {:#x}",
                w.canales(),
                if w.es_digital() { "digital" } else { "analógico" },
                lista(c.frecuencias, &FRECUENCIAS),
                lista(c.profundidades, &PROFUNDIDADES),
                c.formatos
            );
        }
        _ => {
            let _ = write!(t, ": caps {:#010x}", w.caps);
        }
    }
    if !w.conexiones.is_empty() {
        let c: Vec<String> = w.conexiones.iter().map(|n| format!("{:#04x}", n)).collect();
        let _ = write!(t, " · conexiones [{}]", c.join(" "));
    }
    t.push_str(&amp_texto("entrada", &w.amp_entrada));
    t.push_str(&amp_texto("salida", &w.amp_salida));
    t
}

/// `estado`: lo que se sabe del pin `nid` (presencia y lo que dijo su sensor).
pub fn describir(k: &Codec, subsistema: u32, estado: impl Fn(u16) -> Option<(Presencia, Option<u32>)>) -> String {
    let grupos: Vec<String> = k.grupos.iter().map(|(n, ty)| format!("{:#04x} tipo {}", n, ty)).collect();
    let mut t = String::new();
    let _ = writeln!(
        t,
        "códec {}: vendedor {}, subsistema {:#010x}, revisión {:#010x}, grupos de función [{}], {} widgets de audio",
        k.direccion,
        k.nombre_vendedor(),
        subsistema,
        k.revision,
        grupos.join(", "),
        k.widgets.len()
    );
    for a in &k.avisos {
        let _ = writeln!(t, "    aviso: {}", a);
    }
    for w in &k.widgets {
        let mut linea = widget_linea(w);
        if w.tipo == tipo_widget::PIN
            && let Some((con, crudo)) = estado(w.nid)
        {
            let _ = write!(linea, " · CONEXIÓN {}", presencia(con));
            if let Some(z) = crudo {
                let _ = write!(linea, " (sensor {:#010x})", z);
            }
        }
        let _ = writeln!(t, "{}", linea);
    }
    t
}
