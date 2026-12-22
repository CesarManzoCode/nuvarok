//! El informe de texto: controladores, códecs, widgets, pines con su
//! conexión, rutas y flujos, tal como están ahora.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use sonido::{FRECUENCIAS, PROFUNDIDADES, conexion};

use crate::codec::{Amp, Widget};
use crate::registros::tipo_widget;
use crate::servicio::Servicio;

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
                ": {} canales, {}{}, frecuencias [{}] Hz, profundidades [{}] bits, formatos {:#x}",
                w.canales(),
                if w.es_digital() { "digital" } else { "analógico" },
                "",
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

pub fn generar(s: &Servicio) -> String {
    let mut t = String::new();
    let _ = writeln!(
        t,
        "sonido: {} controlador(es) tomado(s), {} códec(s), {} salida(s), {} entrada(s), {} flujo(s) de salida y {} de captura",
        s.controladores.len(),
        s.codecs.len(),
        s.salidas.len(),
        s.entradas.len(),
        s.flujos.len(),
        s.lectores.len()
    );
    for c in &s.candidatos {
        let _ = writeln!(t, "candidato: {}", c);
    }
    for (i, c) in s.controladores.iter().enumerate() {
        let _ = writeln!(t, "controlador {} «{}» {} {:04x}:{:04x} ({}):", c.indice.max(i as u8), c.nombre, c.ruta, c.fabricante, c.dispositivo, direccion(c.direccion));
        let _ = writeln!(
            t,
            "  HDA {}.{}, GCAP {:#06x}: {} flujos de entrada, {} de salida, {} bidireccionales, DMA de 64 bits {}; BAR 0 de {} bytes",
            c.version.0, c.version.1, c.gcap, c.iss, c.oss, c.bss, if c.dma64 { "sí" } else { "no" }, c.bytes_registros
        );
        let _ = writeln!(
            t,
            "  interrupción: {} ({} recibidas); {} verbos enviados por {}, {} sin respuesta; códecs presentes (STATESTS) {:#06x}",
            c.nombre_irq(),
            c.interrupciones,
            c.verbos,
            if c.inmediato { "comando inmediato" } else { "CORB y RIRB" },
            c.verbos_sin_respuesta,
            c.codecs
        );
        for n in &c.notas {
            let _ = writeln!(t, "  nota: {}", n);
        }
        for (j, cs) in s.codecs.iter().enumerate().filter(|(_, x)| x.ctl == i) {
            let k = &cs.codec;
            let grupos: Vec<String> = k.grupos.iter().map(|(n, ty)| format!("{:#04x} tipo {}", n, ty)).collect();
            let _ = writeln!(
                t,
                "  códec {} (#{}): vendedor {}, revisión {:#010x}, grupos de función [{}], {} widgets de audio",
                k.direccion,
                j,
                k.nombre_vendedor(),
                k.revision,
                grupos.join(", "),
                k.widgets.len()
            );
            for a in &k.avisos {
                let _ = writeln!(t, "    aviso: {}", a);
            }
            for w in &k.widgets {
                let mut linea = widget_linea(w);
                if w.tipo == tipo_widget::PIN {
                    let mut estado = None;
                    for sa in s.salidas.iter().filter(|x| x.codec == j && x.pin == w.nid) {
                        estado = Some((sa.conexion, sa.sensor.map(|z| z.crudo)));
                    }
                    for e in s.entradas.iter().filter(|x| x.codec == j && x.ruta.pin == w.nid) {
                        estado = Some((e.conexion, e.sensor.map(|z| z.crudo)));
                    }
                    if let Some((con, crudo)) = estado {
                        let _ = write!(linea, " · CONEXIÓN {}", conexion::nombre(con));
                        if let Some(z) = crudo {
                            let _ = write!(linea, " (sensor {:#010x})", z);
                        }
                    }
                }
                let _ = writeln!(t, "{}", linea);
            }
        }
    }
    for sa in &s.salidas {
        let codec = &s.codecs[sa.codec].codec;
        let _ = writeln!(
            t,
            "salida {} «{}» ({}): códec {}, ruta {}, conexión {}, volumen {} %{}{}{}{}",
            sa.id,
            sa.nombre,
            sonido::tipo_salida::nombre(sa.tipo),
            codec.direccion,
            sa.ruta.nodos_texto(),
            conexion::nombre(sa.conexion),
            sa.volumen,
            match sa.decimas_db {
                Some(d) => format!(" ({}{}.{} dB)", if d < 0 { "-" } else { "" }, d.abs() / 10, d.abs() % 10),
                None => String::new(),
            },
            if sa.utilizable { "" } else { " · NO UTILIZABLE" },
            if s.flujos.iter().any(|f| f.salida == sa.id as usize) { " · en uso" } else { "" },
            if s.predeterminada == Some(sa.id as usize) { " · PREDETERMINADA" } else { "" }
        );
        if let Some(e) = &sa.eld {
            let _ = writeln!(t, "    ELD: {}", e.resumen());
        }
        if !sa.aviso.is_empty() {
            let _ = writeln!(t, "    aviso: {}", sa.aviso);
        }
    }
    for (i, e) in s.entradas.iter().enumerate() {
        let _ = writeln!(
            t,
            "entrada {} «{}» ({}): ruta {}, conexión {}, volumen {} %{}",
            i,
            e.nombre,
            sonido::tipo_entrada::nombre(e.tipo),
            e.ruta.nodos_texto(),
            conexion::nombre(e.conexion),
            e.volumen,
            match &e.armada {
                Ok(()) => String::new(),
                Err(m) => format!(" · sin armar: {}", m),
            }
        );
    }
    for m in &s.mezclas {
        let _ = writeln!(
            t,
            "mezcla de la salida {}: {} Hz, {} bits, {} canales; {}; {} vacíos del anillo",
            m.salida,
            m.formato.frecuencia,
            m.formato.bits,
            m.formato.canales,
            m.hw.descripcion(),
            m.hw.vacios
        );
    }
    for f in &s.flujos {
        let _ = writeln!(
            t,
            "flujo {} de la salida {}{}: {} Hz, {} bits, {} canales, volumen {} %; aceptados {} bytes, reproducidos {}, vacíos {}{}",
            f.id,
            f.salida,
            if f.destino == sonido::PREDETERMINADA { " (sigue a la predeterminada)" } else { "" },
            f.formato.frecuencia,
            f.formato.bits,
            f.formato.canales,
            f.volumen,
            f.aceptados,
            f.reproducidos,
            f.vacios,
            f.averia.as_ref().map(|a| format!(" · AVERIADO: {}", a)).unwrap_or_default()
        );
    }
    for c in &s.capturas {
        let _ = writeln!(t, "captura de la entrada {}: {} Hz, {} bits, {} canales; {}", c.entrada, c.formato.frecuencia, c.formato.bits, c.formato.canales, c.hw.descripcion());
    }
    for l in &s.lectores {
        let _ = writeln!(
            t,
            "flujo {} de captura de la entrada {}: {} Hz, {} bits, {} canales; capturados {} bytes, entregados {}, perdidos {}",
            l.id, l.entrada, l.formato.frecuencia, l.formato.bits, l.formato.canales, l.capturados, l.entregados, l.perdidos
        );
    }
    for r in &s.registro_energia {
        let _ = writeln!(t, "energía: {}", r);
    }
    for f in &s.fallos {
        let _ = writeln!(t, "FALLO: {}", f);
    }
    t
}

fn direccion(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}
