//! Cumple las teclas especiales que tocan la máquina: volumen, micrófono,
//! brillo y modo avión. En su hilo: un servicio que tarde no detiene la consola.
//! Lo que dura se deja en la configuración, que es quien lo aplica y recuerda.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::Configuracion;
use nv::interfaz::PLAZO_INFINITO;
use nv::{Canal, println};
use teclado::Accion;

use crate::base::{self, Base};

const VOLUMEN: u32 = 1;
const SILENCIO: u32 = 2;
const MICROFONO: u32 = 3;
const BRILLO: u32 = 4;
const AVION: u32 = 5;
const LUZ_TECLADO: u32 = 6;

fn codigo(a: &Accion) -> Option<(u32, i32)> {
    Some(match a {
        Accion::Volumen(n) => (VOLUMEN, *n),
        Accion::Silencio => (SILENCIO, 0),
        Accion::Microfono => (MICROFONO, 0),
        Accion::Brillo(n) => (BRILLO, *n),
        Accion::Avion => (AVION, 0),
        Accion::LuzTeclado(n) => (LUZ_TECLADO, *n),
        _ => return None,
    })
}

struct Ejecutor {
    configuracion: Configuracion,
    sonido: Option<sonido::Cliente>,
    /// El volumen que tenía cada entrada antes de callar el micrófono.
    microfonos: Vec<(u32, u32)>,
}

impl Ejecutor {
    fn cambiar(&self, clave: &str, paso: i32, menor: i64, mayor: i64) -> Result<(), String> {
        let v = self.configuracion.entero(clave).map_err(|f| f.to_string())?;
        let v = v.saturating_add(i64::from(paso)).clamp(menor, mayor);
        self.configuracion.fijar(clave, &v.to_string(), None).map_err(|f| f.to_string())
    }

    fn alternar(&self, clave: &str) -> Result<(), String> {
        let v = self.configuracion.si(clave).map_err(|f| f.to_string())?;
        self.configuracion.fijar(clave, if v { "no" } else { "si" }, None).map_err(|f| f.to_string())
    }

    fn microfono(&mut self) -> Result<(), String> {
        let s = self.sonido.as_ref().ok_or_else(|| String::from("no hay servicio de sonido"))?;
        let fallo = |e: sonido::ErrorSonido| format!("micrófono: {:?}", e);
        if self.microfonos.is_empty() {
            for x in s.entradas().map_err(fallo)? {
                self.microfonos.push((x.id, u32::from(x.volumen)));
                s.volumen_entrada(x.id, 0).map_err(fallo)?;
            }
            println!("\nsistema: micrófono callado");
        } else {
            for (id, v) in core::mem::take(&mut self.microfonos) {
                s.volumen_entrada(id, v).map_err(fallo)?;
            }
            println!("\nsistema: micrófono abierto");
        }
        Ok(())
    }

    fn hacer(&mut self, que: u32, n: i32) -> Result<(), String> {
        match que {
            VOLUMEN => {
                self.cambiar("sonido.volumen", n, 0, 100)?;
                // Subir o bajar el volumen quita el silencio.
                self.configuracion.fijar("sonido.silencio", "no", None).map_err(|f| f.to_string())
            }
            SILENCIO => self.alternar("sonido.silencio"),
            MICROFONO => self.microfono(),
            BRILLO => self.cambiar("pantalla.brillo", n, 10, 100),
            // Hoy el único radio con interruptor propio es Bluetooth.
            AVION => self.alternar("bluetooth.encendido"),
            LUZ_TECLADO => Err(String::from("la luz del teclado todavía no se maneja desde las teclas")),
            _ => Ok(()),
        }
    }
}

/// El lado de la consola.
pub struct Teclas(Canal);

impl Teclas {
    pub fn lanzar(base: &Base, configuracion: Configuracion) -> Result<Teclas, String> {
        let (nuestro, suyo) = base::par()?;
        let mut e = Ejecutor {
            configuracion,
            sonido: base.sonido.as_ref().and_then(|c| c.conectar().ok()),
            microfonos: Vec::new(),
        };
        nv::hilo::lanzar("teclas", move || {
            while let Ok(m) = suyo.esperar_mensaje(PLAZO_INFINITO) {
                let mut l = Lector(&m.datos);
                let (Ok(que), Ok(n)) = (l.u32(), l.u32()) else { continue };
                if let Err(t) = e.hacer(que, n as i32) {
                    println!("\nsistema: tecla especial: {}", t);
                }
            }
            0i64
        })
        .map_err(|e| format!("crear el hilo: {}", e.nombre()))?;
        Ok(Teclas(nuestro))
    }

    /// Sin esperar: con el hilo atrasado, la pulsación de más se pierde.
    pub fn hacer(&self, a: &Accion) {
        let Some((que, n)) = codigo(a) else { return };
        let mut e = Escritor::default();
        e.u32(que).u32(n as u32);
        let _ = self.0.escribir(&e.0);
    }
}
