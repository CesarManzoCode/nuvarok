//! Órdenes del intérprete o de Linux que corren sin ventana y sin esperar, para
//! los módulos propios y los widgets.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use biblioteca as nv;
use entorno::servidor::Servidor;
use entorno::sesion;
use entorno::terminal::Entrada;
use nv::interfaz::senales;
use nv::{Canal, Error, Proceso};

use super::{CLAVE_ORDEN, Escritorio, ahora};

/// Las que corren a la vez como mucho.
const MAXIMO: usize = 24;
/// Lo que se guarda de la salida, y de un renglón.
const MAXIMO_SALIDA: usize = 32 * 1024;
/// Una que no es continua y tarda más se corta.
const PLAZO_NS: u64 = 60_000_000_000;

/// A quién le llega lo que la orden escribe.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Dueno {
    /// Un módulo de la barra (vacío: el listado de discos).
    Modulo(String),
    Widget(String),
}

struct EnOrden {
    clave: u64,
    dueno: Dueno,
    canal: Canal,
    proceso: Proceso,
    /// Cada renglón se entrega al llegar.
    sigue: bool,
    salida: Vec<u8>,
    desde: u64,
}

#[derive(Default)]
pub(super) struct Ordenes {
    lista: Vec<EnOrden>,
    siguiente: u64,
}

/// Sin secuencias de escape ni retornos.
fn limpio(bytes: &[u8]) -> String {
    let texto = String::from_utf8_lossy(bytes);
    let mut r = String::new();
    let mut letras = texto.chars();
    while let Some(c) = letras.next() {
        match c {
            '\x1b' => {
                if letras.next() == Some('[') {
                    letras.by_ref().find(|c| ('@'..='~').contains(c));
                }
            }
            '\n' | '\t' => r.push(c),
            c if c.is_control() => {}
            c => r.push(c),
        }
    }
    r
}

impl Escritorio {
    /// Corre `orden` sin ventana. Cada renglón (con `sigue`) o la salida entera
    /// llega a `dueno`. Con una suya corriendo no se lanza otra.
    pub(super) fn pedir_orden(&mut self, s: &mut Servidor, dueno: Dueno, orden: &str, sigue: bool) {
        if self.ordenes.lista.iter().any(|o| o.dueno == dueno) {
            return;
        }
        let hecho = if self.ordenes.lista.len() >= MAXIMO {
            Err(String::from("hay demasiadas órdenes corriendo"))
        } else {
            self.lanzar_orden(s, orden)
        };
        match hecho {
            Ok((clave, canal, proceso)) => {
                let desde = ahora();
                self.ordenes.lista.push(EnOrden { clave, dueno, canal, proceso, sigue, salida: Vec::new(), desde });
            }
            Err(t) => {
                nv::eprintln!("escritorio: «{}»: {}", orden, t);
                self.entregar(&dueno, "", true);
            }
        }
    }

    fn lanzar_orden(&mut self, s: &mut Servidor, orden: &str) -> Result<(u64, Canal, Proceso), String> {
        let (nuestro, suyo) = Canal::crear().map_err(|e| String::from(e.nombre()))?;
        // Una terminal ancha y larga: nada se parte.
        nuestro.escribir(&Entrada::Tamano(512, 1000).bytes()).map_err(|e| String::from(e.nombre()))?;
        let proceso = self
            .sesion
            .sistema
            .lanzar("interprete.elf", &["-c", orden], &[(sesion::TERMINAL, &suyo)])
            .map_err(|f| format!("{}", f))?;
        self.ordenes.siguiente += 1;
        let clave = CLAVE_ORDEN + self.ordenes.siguiente % 0x10_0000;
        s.observar(&nuestro, clave, senales::LEGIBLE | senales::PAR_CERRADO).map_err(|e| String::from(e.nombre()))?;
        Ok((clave, nuestro, proceso))
    }

    pub(super) fn atender_ordenes(&mut self, s: &mut Servidor) {
        let momento = ahora();
        let mut entregas: Vec<(Dueno, String, bool)> = Vec::new();
        for i in (0..self.ordenes.lista.len()).rev() {
            let o = &mut self.ordenes.lista[i];
            let mut cerrada = false;
            // Con tope por vuelta: una que no calla no detiene el escritorio.
            for _ in 0..64 {
                match o.canal.leer() {
                    Ok(m) => {
                        let cabe = MAXIMO_SALIDA.saturating_sub(o.salida.len());
                        o.salida.extend_from_slice(&m.datos[..m.datos.len().min(cabe)]);
                        if o.sigue {
                            let mut renglones = Vec::new();
                            while let Some(n) = o.salida.iter().position(|b| *b == b'\n') {
                                renglones.push(limpio(&o.salida.drain(..=n).take(n).collect::<Vec<u8>>()));
                            }
                            // Un renglón sin fin se descarta.
                            if o.salida.len() >= MAXIMO_SALIDA {
                                o.salida.clear();
                            }
                            entregas.extend(renglones.into_iter().map(|r| (o.dueno.clone(), r, false)));
                        }
                    }
                    Err(Error::DebeEsperar) => break,
                    Err(_) => {
                        cerrada = true;
                        break;
                    }
                }
            }
            if !cerrada && !o.sigue && momento.saturating_sub(o.desde) > PLAZO_NS {
                let _ = o.proceso.terminar(1);
                cerrada = true;
            }
            if cerrada {
                let o = self.ordenes.lista.remove(i);
                let _ = s.puerto.cancelar_espera(o.clave);
                let resto = limpio(&o.salida);
                entregas.push((o.dueno, String::from(resto.trim_end()), true));
            }
        }
        for (dueno, texto, terminada) in entregas {
            self.entregar(&dueno, &texto, terminada);
        }
    }

    fn entregar(&mut self, dueno: &Dueno, texto: &str, terminada: bool) {
        match dueno {
            Dueno::Modulo(nombre) => self.orden_contestada_en_modulo(nombre, texto, terminada),
            Dueno::Widget(nombre) => self.orden_contestada_en_panel(nombre, texto, terminada),
        }
    }

    /// Corta las de módulos que ya no están puestos.
    pub(super) fn cancelar_ordenes_de_modulos(&mut self, puestos: &[String]) {
        self.ordenes.lista.retain(|o| {
            let sigue = !matches!(&o.dueno, Dueno::Modulo(n) if !n.is_empty() && !puestos.contains(n));
            if !sigue {
                let _ = o.proceso.terminar(1);
            }
            sigue
        });
    }
}
