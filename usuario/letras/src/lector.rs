//! El lector de letras sobre el servicio `archivos`, para quien no tenga el suyo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos_cliente::Cliente;
use comun::archivos::TipoNodo;

use crate::Lector;

/// Lo más que mide un archivo que se lee entero.
const MAX_ARCHIVO: u64 = 128 << 20;

pub struct LectorArchivos {
    pub cliente: Cliente,
    /// La carpeta de la persona, lo que vale `~`.
    pub casa: String,
}

impl Lector for LectorArchivos {
    fn listar(&self, carpeta: &str) -> Vec<String> {
        let Ok(lista) = self.cliente.directorio(carpeta) else { return Vec::new() };
        lista
            .iter()
            .take(4096)
            .map(|e| {
                let nombre = e.nombre_texto();
                let tipo = match e.tipo {
                    TipoNodo::EnlaceSimbolico => {
                        self.cliente.atributos(&format!("{}/{}", carpeta, nombre)).map(|a| a.tipo).unwrap_or(e.tipo)
                    }
                    t => t,
                };
                if tipo == TipoNodo::Directorio { format!("{}/", nombre) } else { nombre }
            })
            .collect()
    }

    fn leer(&self, ruta: &str) -> Option<Vec<u8>> {
        if self.cliente.atributos(ruta).ok()?.tamano > MAX_ARCHIVO {
            return None;
        }
        self.cliente.leer_todo(ruta).ok()
    }

    fn tramo(&self, ruta: &str, desde: u64, largo: usize) -> Option<Vec<u8>> {
        let a = self.cliente.abrir_lectura(ruta).ok()?;
        let mut v = Vec::new();
        v.try_reserve_exact(largo).ok()?;
        v.resize(largo, 0);
        let n = a.leer_en(desde, &mut v).ok()?;
        v.truncate(n);
        Some(v)
    }

    fn casa(&self) -> String {
        self.casa.clone()
    }
}
