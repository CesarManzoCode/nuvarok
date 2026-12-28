//! Nombres sacados de las fuentes: llamadas del núcleo, operaciones de cada
//! servicio y llamadas de Linux.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use comun::medicion::{LINUX_FALLO, OPERACIONES, cuenta};

/// Dónde está el protocolo de cada servicio. Los que faltan salen con número.
const PROTOCOLOS: [(&str, &str); 18] = [
    ("administrador", "usuario/administrador/src/lib.rs"),
    ("ancla", "usuario/entorno/src/ancla.rs"),
    ("archivos", "usuario/archivos-cliente/src/protocolo.rs"),
    ("capas", "usuario/capas/src/lib.rs"),
    ("configuracion", "usuario/entorno/src/configuracion.rs"),
    ("disco", "usuario/disco/src/lib.rs"),
    ("distribuciones", "usuario/entorno/src/distribuciones.rs"),
    ("escritorio", "usuario/entorno/src/ventanas.rs"),
    ("hibernar", "usuario/hibernar/src/lib.rs"),
    ("hora", "usuario/hora/src/protocolo.rs"),
    ("linux", "usuario/entorno/src/linux.rs"),
    ("politica-energia", "usuario/politica-energia/src/protocolo.rs"),
    ("red", "usuario/red/src/protocolo.rs"),
    ("respaldo", "usuario/respaldo/src/lib.rs"),
    ("sistema", "usuario/entorno/src/sistema.rs"),
    ("sonido", "usuario/sonido/src/lib.rs"),
    ("usb", "usuario/usb/src/lib.rs"),
    ("usuarios", "usuario/usuarios/src/protocolo.rs"),
];
const VIDEO: (&str, &str) = ("video", "usuario/video/src/protocolo.rs");

pub fn raiz() -> PathBuf {
    let aqui = Path::new(env!("CARGO_MANIFEST_DIR"));
    aqui.ancestors().nth(2).unwrap_or(aqui).to_path_buf()
}

pub struct Nombres {
    llamadas: HashMap<u32, String>,
    operaciones: HashMap<(String, u32), String>,
    linux: HashMap<u32, String>,
}

fn numero(texto: &str) -> Option<u32> {
    let t = texto.trim().trim_end_matches([';', ',']);
    match t.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => t.parse().ok(),
    }
}

impl Nombres {
    pub fn leer() -> Nombres {
        let texto = |ruta: &str| fs::read_to_string(raiz().join(ruta)).unwrap_or_default();
        let mut llamadas = HashMap::new();
        let fuente = texto("comun/src/llamadas.rs");
        let enumerado = fuente.split_once("pub enum Llamada {").map_or("", |x| x.1);
        for l in enumerado.lines().take_while(|l| *l != "}") {
            if let Some((nombre, n)) = l.split_once(" = ").and_then(|(a, b)| Some((a.trim(), numero(b)?))) {
                llamadas.insert(n, nombre.to_string());
            }
        }
        let mut operaciones = HashMap::new();
        for (servicio, ruta) in PROTOCOLOS.into_iter().chain([VIDEO]) {
            let fuente = texto(ruta);
            for abre in ["pub mod operacion {", "pub mod orden {"] {
                let Some((_, dentro)) = fuente.split_once(abre) else { continue };
                for l in dentro.lines().take_while(|l| *l != "}") {
                    if let Some((nombre, n)) = l
                        .trim()
                        .strip_prefix("pub const ")
                        .and_then(|l| l.split_once(": u32 = "))
                        .and_then(|(a, b)| Some((a, numero(b)?)))
                    {
                        operaciones.insert((servicio.to_string(), n), nombre.to_string());
                    }
                }
            }
        }
        let mut linux = HashMap::new();
        for l in fs::read_to_string("/usr/include/asm/unistd_64.h").unwrap_or_default().lines() {
            if let Some((nombre, n)) = l.strip_prefix("#define __NR_").and_then(|l| l.split_once(' ')).and_then(|(a, b)| Some((a, numero(b)?))) {
                linux.insert(n, nombre.to_string());
            }
        }
        linux.insert(LINUX_FALLO as u32, "(traer memoria)".into());
        Nombres { llamadas, operaciones, linux }
    }

    pub fn cuenta(&self, lugar: u32) -> String {
        match lugar as usize {
            cuenta::FALLO_USUARIO => "(fallo de página de un programa)".into(),
            cuenta::FALLO_NUCLEO => "(fallo de página del núcleo al copiar)".into(),
            cuenta::CANDADO => "(girar por un candado tomado)".into(),
            cuenta::VACIADO_TLB => "(vaciar el TLB de otras CPU)".into(),
            n if n >= cuenta::VECTORES => format!("(interrupción {:#04x})", n - cuenta::VECTORES),
            _ => self.llamadas.get(&lugar).cloned().unwrap_or_else(|| format!("llamada {lugar}")),
        }
    }

    pub fn operacion(&self, servicio: &str, n: u32) -> String {
        if n as usize == OPERACIONES - 1 {
            return "otras".into();
        }
        self.operaciones.get(&(servicio.to_string(), n)).cloned().unwrap_or_else(|| format!("operación {n}"))
    }

    pub fn linux(&self, n: u32) -> String {
        self.linux.get(&n).cloned().unwrap_or_else(|| format!("llamada {n}"))
    }
}
