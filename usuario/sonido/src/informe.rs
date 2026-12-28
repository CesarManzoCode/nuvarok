//! El informe de texto: controladores, códecs, widgets, pines con su
//! conexión, rutas y flujos, tal como están ahora.

use alloc::format;
use alloc::string::String;
use core::fmt::Write;

use crate::servicio::{Servicio, conexion_de};
use sonido::conexion;

/// El bit de las direcciones de lo que no es PCI (`EntradaAparato::direccion`).
const NO_PCI: u32 = 1 << 31;

/// Las líneas de `texto` con `sangria` delante.
fn sangrar(t: &mut String, sangria: &str, texto: &str) {
    for l in texto.lines() {
        let _ = writeln!(t, "{}{}", sangria, l);
    }
}

pub fn generar(s: &Servicio) -> String {
    let mut t = String::new();
    let _ = writeln!(
        t,
        "sonido: {} controlador(es) tomado(s), {} códec(s), {} salida(s), {} entrada(s), {} flujo(s) de salida y {} de captura",
        s.tarjetas.iter().filter(|c| c.puesta()).count(),
        s.tarjetas.iter().map(|c| c.codecs.iter().flatten().count()).sum::<usize>(),
        s.salidas.iter().filter(|x| !x.retirada).count(),
        s.entradas.iter().filter(|x| !x.retirada).count(),
        s.flujos.len(),
        s.lectores.len()
    );
    for l in s.informe_grafica() {
        let _ = writeln!(t, "{}", l);
    }
    for c in &s.candidatos {
        let _ = writeln!(t, "candidato: {}", c);
    }
    for (i, c) in s.tarjetas.iter().enumerate() {
        let Some(m) = c.mando() else { continue };
        // Fuera de PCI no hay identificadores ni dirección que mostrar.
        if c.direccion & NO_PCI == 0 {
            let _ = writeln!(t, "controlador {} «{}» {} {:04x}:{:04x} ({}):", i, c.nombre, c.ruta, c.ids.0, c.ids.1, direccion(c.direccion));
        } else {
            let _ = writeln!(t, "controlador {} «{}» {}:", i, c.nombre, c.ruta);
        }
        let _ = writeln!(t, "  módulo «{}»", c.modulo);
        sangrar(&mut t, "  ", &m.describir());
        for l in m.diario() {
            sangrar(&mut t, "  arranque: ", &l);
        }
        for k in c.codecs.iter().flatten() {
            if let Some(k) = k.ver() {
                sangrar(&mut t, "  ", &k.describir());
                for l in k.diario() {
                    sangrar(&mut t, "    arranque: ", &l);
                }
            }
        }
    }
    for sa in s.salidas.iter().filter(|x| !x.retirada) {
        let mut detalle = sa.punto.detalle.lines();
        let _ = writeln!(
            t,
            "salida {} «{}» ({}): códec {}, {}, conexión {}, volumen {} %{}{}{}{}",
            sa.id,
            sa.nombre,
            sonido::tipo_salida::nombre(sa.tipo()),
            sa.punto.codec,
            detalle.next().unwrap_or(""),
            conexion::nombre(conexion_de(sa.punto.presencia)),
            sa.volumen,
            match sa.decimas_db {
                Some(d) => format!(" ({}{}.{} dB)", if d < 0 { "-" } else { "" }, d.abs() / 10, d.abs() % 10),
                None => String::new(),
            },
            if sa.punto.utilizable { "" } else { " · NO UTILIZABLE" },
            if s.flujos.iter().any(|f| f.salida == sa.id as usize) { " · en uso" } else { "" },
            if s.predeterminada == Some(sa.id as usize) { " · PREDETERMINADA" } else { "" }
        );
        for l in detalle {
            let _ = writeln!(t, "    {}", l);
        }
        if !sa.punto.aviso.is_empty() {
            let _ = writeln!(t, "    aviso: {}", sa.punto.aviso);
        }
    }
    for e in s.entradas.iter().filter(|x| !x.retirada) {
        let _ = writeln!(
            t,
            "entrada {} «{}» ({}): {}, conexión {}, volumen {} %{}{}",
            e.id,
            e.nombre,
            sonido::tipo_entrada::nombre(e.tipo()),
            e.punto.detalle,
            conexion::nombre(conexion_de(e.punto.presencia)),
            e.volumen,
            if e.punto.aviso.is_empty() { "" } else { " · " },
            e.punto.aviso
        );
    }
    for m in &s.mezclas {
        let _ = writeln!(
            t,
            "mezcla de la salida {}: {} Hz, {} bits, {} canales; {}",
            m.salida,
            m.formato.frecuencia,
            m.formato.bits,
            m.formato.canales,
            s.tarjetas[m.tarjeta].mando().map(|c| c.describir_flujo(m.flujo)).unwrap_or_default()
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
        let _ = writeln!(
            t,
            "captura de la entrada {}: {} Hz, {} bits, {} canales; {}",
            c.entrada,
            c.formato.frecuencia,
            c.formato.bits,
            c.formato.canales,
            s.tarjetas[c.tarjeta].mando().map(|k| k.describir_flujo(c.flujo)).unwrap_or_default()
        );
    }
    for l in &s.lectores {
        let _ = writeln!(
            t,
            "flujo {} de captura de la entrada {}: {} Hz, {} bits, {} canales; capturados {} bytes, entregados {}, perdidos {}",
            l.id, l.entrada, l.formato.frecuencia, l.formato.bits, l.formato.canales, l.capturados, l.entregados, l.perdidos
        );
    }
    for p in s.puertos_midi.iter().filter(|p| !p.retirado) {
        let _ = writeln!(
            t,
            "puerto MIDI {} «{}»:{}{}{}",
            p.id,
            p.nombre,
            if p.entrada { " entrada" } else { "" },
            if p.salida { " salida" } else { "" },
            if s.abiertos_midi.iter().any(|a| a.puerto == p.id) { " · abierto" } else { "" }
        );
    }
    for r in &s.registro_energia {
        let _ = writeln!(t, "energía: {}", r);
    }
    for f in &s.fallos {
        let _ = writeln!(t, "FALLO: {}", f);
    }
    for f in s.sin_controlador() {
        let _ = writeln!(t, "FALLO: {}", f);
    }
    t
}

fn direccion(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}
