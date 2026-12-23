//! Lo que toda distribución recién puesta necesita para correr aquí: nombres,
//! red, idioma, hora, y ningún servicio que arranque solo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use red::cliente::{Cliente as Red, texto_ip};
use red::protocolo::familia;
use red::trama6::texto_ip6;

use crate::arbol::Arbol;
use crate::fuentes::R;

/// Lo de la configuración de Nuvarok que se copia.
pub struct Ajustes {
    pub equipo: String,
    /// La diferencia con UTC, como `-06:00`.
    pub zona: String,
}

fn servidores(red: &Red) -> String {
    let mut t = String::from("# Escrito por Nuvarok con los servidores de la red.\n");
    for s in red.dns_ip().unwrap_or_default() {
        let [a, b, c, d, ..] = s.direccion;
        if s.familia == familia::IPV4 {
            t.push_str(&format!("nameserver {}\n", texto_ip(&[a, b, c, d])));
        } else if s.direccion[0] != 0xfe {
            // Las de enlace local piden decir la interfaz, que aquí no se nombra.
            t.push_str(&format!("nameserver {}\n", texto_ip6(&s.direccion)));
        }
    }
    t
}

/// `±hh:mm` en segundos al este de UTC.
fn desfase(zona: &str) -> Option<i32> {
    let signo = match zona.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (h, m) = zona.get(1..)?.split_once(':')?;
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    ((0..=14).contains(&h) && (0..60).contains(&m)).then_some(signo * (h * 3600 + m * 60))
}

/// Un archivo de zona (TZif, RFC 8536) con una diferencia fija.
fn zona_fija(segundos: i32) -> Vec<u8> {
    let (signo, menos) = if segundos < 0 { ('-', "") } else { ('+', "-") };
    let (h, m) = (segundos.unsigned_abs() / 3600, segundos.unsigned_abs() / 60 % 60);
    let abreviatura = format!("{}{:02}{:02}", signo, h, m);
    let mut bloque = Vec::from(*b"TZif2");
    bloque.extend_from_slice(&[0; 15]);
    // Cuentas: ut, estándar, saltos, cambios, tipos y letras.
    for n in [0u32, 0, 0, 0, 1, abreviatura.len() as u32 + 1] {
        bloque.extend_from_slice(&n.to_be_bytes());
    }
    bloque.extend_from_slice(&segundos.to_be_bytes());
    bloque.extend_from_slice(&[0, 0]);
    bloque.extend_from_slice(abreviatura.as_bytes());
    bloque.push(0);
    let mut todo = bloque.clone();
    todo.extend_from_slice(&bloque);
    // La regla en el formato de `TZ`, con el signo al revés.
    todo.extend_from_slice(format!("\n<{}>{}{}:{:02}\n", abreviatura, menos, h, m).as_bytes());
    todo
}

fn poner_zona(arbol: &mut Arbol<'_>, zona: &str) -> R<()> {
    let segundos = desfase(zona).unwrap_or(0);
    // Las zonas `Etc/GMT±N` tienen el signo al revés.
    let nombre = match segundos {
        0 => Some(String::from("Etc/UTC")),
        s if s % 3600 == 0 => Some(format!("Etc/GMT{:+}", -s / 3600)),
        _ => None,
    };
    match nombre {
        Some(n) if arbol.existe(&format!("usr/share/zoneinfo/{}", n)) => {
            arbol.quitar("etc/localtime")?;
            arbol.enlace_si_falta("etc/localtime", &format!("../usr/share/zoneinfo/{}", n))?;
            arbol.escribir("etc/timezone", format!("{}\n", n).as_bytes(), 0o644)
        }
        _ => arbol.escribir("etc/localtime", &zona_fija(segundos), 0o644),
    }
}

pub fn poner(arbol: &mut Arbol<'_>, red: &Red, a: &Ajustes) -> R<()> {
    arbol.escribir("etc/resolv.conf", servidores(red).as_bytes(), 0o644)?;
    let hosts = format!("127.0.0.1\tlocalhost\n::1\tlocalhost ip6-localhost ip6-loopback\n127.0.1.1\t{}\n", a.equipo);
    arbol.escribir("etc/hosts", hosts.as_bytes(), 0o644)?;
    arbol.escribir("etc/hostname", format!("{}\n", a.equipo).as_bytes(), 0o644)?;
    // C.UTF-8 existe en todas sin generar nada.
    arbol.escribir("etc/locale.conf", b"LANG=C.UTF-8\n", 0o644)?;
    if arbol.existe("etc/default") {
        arbol.escribir("etc/default/locale", b"LANG=C.UTF-8\n", 0o644)?;
    }
    poner_zona(arbol, &a.zona)?;
    // Los enlaces de `*.wants` son lo que arrancaría solo.
    for base in ["etc/systemd/system", "etc/systemd/user"] {
        for carpeta in arbol.hijos(base) {
            if !carpeta.ends_with(".wants") {
                continue;
            }
            let carpeta = format!("{}/{}", base, carpeta);
            for unidad in arbol.hijos(&carpeta) {
                arbol.quitar(&format!("{}/{}", carpeta, unidad))?;
            }
        }
    }
    Ok(())
}
