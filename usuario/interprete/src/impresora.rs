//! Imprimir y escanear: lo que el intérprete le pide al servicio `impresion`,
//! que arranca con el primer pedido.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use archivos::protocolo::{MAX_DATOS, abrir};
use biblioteca as nv;
use entorno::sesion;
use impresion::Cliente;
use nv::tiempo::Duracion;

use crate::shell::{Es, Hecho, Shell};

/// Lo más que se lee de un documento para imprimirlo.
const MAX_DOCUMENTO: usize = 256 * 1024 * 1024;
/// Cada cuánto se pregunta cómo va un escaneo.
const PAUSA: Duracion = Duracion::desde_ms(500);

/// La extensión de lo que entrega un escáner.
fn extension(tipo: &str) -> &'static str {
    match tipo {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/tiff" => "tif",
        "application/pdf" => "pdf",
        "image/x-portable-graymap" => "pgm",
        "image/x-portable-pixmap" => "ppm",
        "image/x-portable-bitmap" => "pbm",
        "image/x-portable-anymap" => "pnm",
        "image/bmp" => "bmp",
        _ => "dat",
    }
}

/// `destino` con el número de la página, si son varias, y la extensión de su tipo
/// si no la trae.
fn nombre_de_pagina(destino: &str, tipo: &str, pagina: usize, paginas: usize) -> String {
    let archivo = destino.rsplit('/').next().unwrap_or(destino);
    let (base, ext) = match archivo.rsplit_once('.') {
        Some((antes, ext)) if !antes.is_empty() => (destino.strip_suffix(ext).and_then(|d| d.strip_suffix('.')).unwrap_or(destino), ext),
        _ => (destino, extension(tipo)),
    };
    if paginas > 1 { format!("{}-{}.{}", base, pagina.saturating_add(1), ext) } else { format!("{}.{}", base, ext) }
}

impl Shell {
    fn impresion(&mut self) -> Result<Cliente, String> {
        let canal = self.sistema.canal(sesion::IMPRESION).map_err(|f| format!("{}", f))?;
        Ok(Cliente::nuevo(canal))
    }

    fn mostrar(&mut self, es: &mut Es, texto: &str) {
        self.di(es, texto);
        if !texto.ends_with('\n') {
            self.di(es, "\n");
        }
    }

    /// `impresora <orden…>`: las órdenes del servicio tal cual («ayuda» las lista).
    pub fn orden_impresora(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let c = self.impresion()?;
        let respuesta = c.orden(&args.join(" "))?;
        self.mostrar(es, &respuesta);
        Ok(())
    }

    pub fn orden_imprimir(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let mut impresora = "-";
        let mut opciones = String::new();
        let mut archivos = Vec::new();
        for a in args {
            match a.split_once('=') {
                Some(("impresora", v)) => impresora = v,
                Some(_) => {
                    opciones.push_str(a);
                    opciones.push(' ');
                }
                None => archivos.push(a.as_str()),
            }
        }
        let c = self.impresion()?;
        if archivos.is_empty() {
            let datos = es.entrada.take().ok_or("diga qué archivo, o páselo con «|» o «<»")?;
            let trabajo = c.imprimir(&format!("{} {}", impresora, opciones), &datos)?;
            self.mostrar(es, &format!("trabajo {} en la cola", trabajo));
            return Ok(());
        }
        for pedido in archivos {
            let datos = self.documento(pedido)?;
            let titulo = pedido.rsplit('/').next().unwrap_or(pedido).replace(['\n', '\r'], " ");
            // El título va al final: llega hasta el fin de la orden.
            let trabajo = c.imprimir(&format!("{} {}titulo={}", impresora, opciones, titulo), &datos)?;
            self.mostrar(es, &format!("{}: trabajo {} en la cola", pedido, trabajo));
        }
        Ok(())
    }

    /// El archivo entero.
    fn documento(&mut self, pedido: &str) -> Result<Vec<u8>, String> {
        let fs = self.fs();
        let ruta = self.ruta(pedido);
        let a = fs.abrir_lectura(&ruta).map_err(|e| format!("{}: {}", pedido, e))?;
        let mut trozo = vec![0u8; MAX_DATOS];
        let mut datos = Vec::new();
        loop {
            self.consola.seguir()?;
            match a.leer(&mut trozo).map_err(|e| format!("{}: {}", pedido, e))? {
                0 => return Ok(datos),
                n if datos.len().saturating_add(n) > MAX_DOCUMENTO => {
                    return Err(format!("{}: pasa de {} MiB", pedido, MAX_DOCUMENTO >> 20));
                }
                n => datos.extend_from_slice(trozo.get(..n).unwrap_or_default()),
            }
        }
    }

    pub fn orden_escanear(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let mut escaner = "-";
        let mut opciones = String::new();
        let mut destino = None;
        for a in args {
            match a.split_once('=') {
                Some(("escaner" | "escáner", v)) => escaner = v,
                Some(_) => {
                    opciones.push(' ');
                    opciones.push_str(a);
                }
                None if a == "vista_previa" => opciones.push_str(" vista_previa"),
                None if destino.is_none() => destino = Some(a.as_str()),
                None => return Err(format!("sobra «{}»: se escanea a un solo nombre", a)),
            }
        }
        let destino = destino.ok_or("uso: escanear destino [escaner=] [fuente=] [color=] [ppp=] [vista_previa]")?;
        let c = self.impresion()?;
        let respuesta = c.orden(&format!("escanear {}{}", escaner, opciones))?;
        let id: u32 = respuesta
            .split_whitespace()
            .find_map(|p| p.strip_prefix("escaneo="))
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| format!("respuesta sin número de escaneo: {}", respuesta))?;
        let detalle = loop {
            if let Err(cortado) = self.consola.seguir() {
                c.orden(&format!("descartar {}", id))?;
                return Err(cortado);
            }
            let detalle = c.orden(&format!("escaneo {}", id))?;
            if !detalle.lines().next().is_some_and(|l| l.ends_with("estado=escaneando")) {
                break detalle;
            }
            nv::hilo::dormir(PAUSA);
        };
        let guardado = self.guardar_escaneo(es, &c, id, destino, &detalle);
        c.orden(&format!("descartar {}", id))?;
        guardado?;
        match detalle.lines().next().and_then(|l| l.split_once("estado=fallado: ")) {
            Some((_, por_que)) => Err(por_que.to_string()),
            None => Ok(()),
        }
    }

    /// Escribe las páginas que lista `detalle`, también las que llegaron antes de
    /// un fallo.
    fn guardar_escaneo(&mut self, es: &mut Es, c: &Cliente, id: u32, destino: &str, detalle: &str) -> Hecho {
        let tipos: Vec<&str> = detalle
            .lines()
            .filter(|l| l.starts_with("pagina="))
            .filter_map(|l| l.split_whitespace().find_map(|p| p.strip_prefix("tipo=")))
            .collect();
        let fs = self.fs();
        for (k, tipo) in tipos.iter().enumerate() {
            let nombre = nombre_de_pagina(destino, tipo, k, tipos.len());
            let ruta = self.ruta(&nombre);
            let a = fs
                .abrir(&ruta, abrir::ESCRIBIR | abrir::CREAR | abrir::TRUNCAR, 0o644)
                .map_err(|e| format!("{}: {}", nombre, e))?;
            let pagina = u32::try_from(k).map_err(|_| String::from("demasiadas páginas"))?;
            let mut desde = 0u64;
            loop {
                self.consola.seguir()?;
                let trozo = c.leer_escaneo(id, pagina, desde)?;
                if trozo.is_empty() {
                    break;
                }
                let mut resto = &trozo[..];
                while !resto.is_empty() {
                    let hecho = a.escribir(resto).map_err(|e| format!("{}: {}", nombre, e))?;
                    if hecho == 0 {
                        return Err(format!("{}: no se pudo escribir más", nombre));
                    }
                    resto = resto.get(hecho..).unwrap_or_default();
                }
                desde = desde.saturating_add(trozo.len() as u64);
            }
            self.mostrar(es, &format!("{}: {} bytes", nombre, desde));
        }
        Ok(())
    }
}
