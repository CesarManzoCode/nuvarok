//! Abrir y lanzar programas, los de Linux, sus consolas y su final.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use biblioteca as nv;
use entorno::linux::{Aplicacion, Linux};
use entorno::llamar::R;
use entorno::servidor::Servidor;
use entorno::ventanas::NOMBRE_APLICACIONES;
use entorno::sesion;
use nv::interfaz::{modo_espera, senales};
use nv::{Canal, Error};
use crate::atajos::Accion;
use crate::consola::Consola;
use crate::gestor::Nueva;
use crate::paneles::Entrada;

use super::mando::estreno_de;
use super::{CLAVE_LINUX, CLAVE_CONSOLA, CLAVE_ESCRIBIR, CLAVE_PROCESO, MAXIMO_VENTANAS, ESPERA_LINUX, SIN_APLICACIONES, Programa, CualMenu, Escritorio, ahora, despertar_con};

pub(super) fn entrada_de_linux(a: Aplicacion) -> Entrada {
    Entrada {
        texto: a.nombre.clone(),
        distribucion: Some(a.distribucion.clone()),
        accion: Accion::Linux { nombre: a.nombre, distribucion: a.distribucion, argumentos: a.argumentos, en_terminal: a.en_terminal },
    }
}

impl Escritorio {
    pub(super) fn abrir(&mut self, s: &mut Servidor, nombre: &str) {
        if let Err(f) = self.lanzar(s, nombre) {
            self.aviso(&format!("No se pudo abrir «{}»", nombre), &f.to_string());
        }
    }

    pub(super) fn lanzar(&mut self, s: &mut Servidor, nombre: &str) -> R<()> {
        let de_ventana = matches!(nombre, "terminal" | "archivos" | "editor" | "monitor" | "pantallas" | "distribuciones" | "wifi" | "camara" | "modem" | "impresoras" | "bluetooth" | "huellas" | "raid");
        let con_punto = format!("{}.elf", nombre);
        let (archivo, argumentos): (&str, &[&str]) = if de_ventana {
            (NOMBRE_APLICACIONES, &[nombre])
        } else if nombre.ends_with(".elf") {
            (nombre, &[])
        } else {
            (&con_punto, &[])
        };
        self.lanzar_programa(s, nombre, archivo, argumentos, !de_ventana)
    }

    /// `nombre` es el de su ventana de terminal y el de sus avisos.
    pub(super) fn lanzar_programa(&mut self, s: &mut Servidor, nombre: &str, archivo: &str, argumentos: &[&str], con_terminal: bool) -> R<()> {
        nv::medir::anotar(nv::medir::nota::LANZAR, 0, nombre.as_bytes());
        let desde = ahora();
        let (nuestro, suyo) = Canal::crear()?;
        let terminal = if con_terminal { Some(Canal::crear()?) } else { None };
        let mut canales = alloc::vec![(sesion::ESCRITORIO, &suyo)];
        if let Some((_, suya)) = &terminal {
            canales.push((sesion::TERMINAL, suya));
        }
        let proceso = self.sesion.sistema.lanzar(archivo, argumentos, &canales)?;
        let id = self.siguiente_programa;
        self.siguiente_programa += 1;
        let conexion = s.agregar(nuestro)?;
        self.conexiones.push((conexion, id));
        // Sin esto solo se pierde el aviso de con qué código terminó.
        let _ = s.puerto.observar(&proceso, CLAVE_PROCESO + u64::from(id), senales::TERMINADO, modo_espera::UNA_VEZ);
        if let Some((nuestra, _)) = terminal {
            // Lo que escriba una orden sin ventana tampoco abre una.
            let aparte = argumentos.first() == Some(if archivo == NOMBRE_APLICACIONES { &"linux" } else { &"-c" });
            let consola = Consola::nueva(nuestra, String::from(nombre), aparte);
            s.observar(&consola.canal, CLAVE_CONSOLA + u64::from(id), senales::LEGIBLE | senales::PAR_CERRADO)?;
            self.consolas.push((id, consola));
        }
        self.programas.push(Programa { id, nombre: String::from(nombre), proceso, desde });
        Ok(())
    }

    /// Las de terminal van en la ventana de terminal; las demás abren sus
    /// ventanas, y lo que escriban va a una terminal aparte (`Consola::aparte`).
    pub(super) fn abrir_de_linux(&mut self, s: &mut Servidor, nombre: &str, distribucion: &str, orden: &[String], en_terminal: bool) {
        let mut argumentos = alloc::vec![if en_terminal { "terminal" } else { "linux" }, distribucion];
        argumentos.extend(orden.iter().map(String::as_str));
        if let Err(f) = self.lanzar_programa(s, nombre, NOMBRE_APLICACIONES, &argumentos, !en_terminal) {
            self.aviso(&format!("No se pudo abrir «{}»", nombre), &f.to_string());
        }
    }

    /// Pide las aplicaciones de las distribuciones instaladas: el menú no las espera,
    /// porque leerlas puede tardar lo que tarde el medio (E-307).
    pub(super) fn pedir_aplicaciones(&mut self) -> R<()> {
        if self.aplicaciones_pedidas.is_some() {
            return Ok(());
        }
        let pedidas = match self.sesion.linux.as_ref().map(|l| l.pedir_aplicaciones()) {
            Some(Err(f)) if f.error == Error::ParCerrado => None,
            r => r,
        };
        let p = match pedidas {
            Some(r) => r?,
            // La primera vez o si murió: `sistema` da la que la reemplaza.
            None => {
                let mut nueva = Linux::nuevo(self.sesion.sistema.canal(sesion::LINUX)?);
                nueva.0.espera = ESPERA_LINUX;
                self.sesion.linux.insert(nueva).pedir_aplicaciones()?
            }
        };
        self.aplicaciones_pedidas = Some((p, false));
        Ok(())
    }

    /// Si ya llegaron, las agrega al menú que las pidió, si sigue abierto.
    pub(super) fn recibir_aplicaciones(&mut self, s: &mut Servidor) {
        let Some((p, observadas)) = self.aplicaciones_pedidas else { return };
        let Some(l) = &self.sesion.linux else {
            self.aplicaciones_pedidas = None;
            return;
        };
        let Some(llegaron) = l.mirar_aplicaciones(&p) else {
            if !observadas {
                despertar_con(s, l.0.canal(), CLAVE_LINUX);
                self.aplicaciones_pedidas = Some((p, true));
            }
            return;
        };
        self.aplicaciones_pedidas = None;
        let _ = s.puerto.cancelar_espera(CLAVE_LINUX);
        let abierto = matches!(self.menu, Some((CualMenu::Lanzador, _)));
        match llegaron {
            Ok(aplicaciones) => {
                let nuevas: Vec<Entrada> = aplicaciones.into_iter().map(entrada_de_linux).collect();
                let pantalla = self.pantalla_del_menu();
                if let Some((CualMenu::Lanzador, m)) = &mut self.menu
                    && !nuevas.is_empty()
                {
                    m.agregar(&self.estilo, pantalla, nuevas);
                    self.danos.todo();
                }
            }
            // Murió antes de contestar: se le piden a la que la reemplaza.
            Err(f) if f.error == Error::ParCerrado && abierto => {
                self.sesion.linux = None;
                if let Err(f) = self.pedir_aplicaciones() {
                    self.aviso(SIN_APLICACIONES, &f.to_string());
                }
            }
            Err(f) if abierto => self.aviso(SIN_APLICACIONES, &f.to_string()),
            Err(_) => {}
        }
    }

    pub(super) fn termino(&mut self, id: u32) {
        let Some(i) = self.programas.iter().position(|p| p.id == id) else { return };
        let p = self.programas.remove(i);
        let codigo = p.proceso.codigo_salida();
        if let Some(i) = self.consolas.iter().position(|c| c.0 == id && c.1.ventana.is_none()) {
            let consola = &mut self.consolas[i].1;
            if codigo != Ok(0) && self.ultima_ventana < p.desde {
                // Falló al abrir: lo que dijo, o lo que llegue a decir, se muestra.
                (consola.aparte, consola.por_mostrar) = (false, true);
            } else if consola.cerrada {
                self.consolas.remove(i);
            }
        }
        match codigo {
            Ok(0) => {}
            Ok(codigo) => self.aviso(&p.nombre, &format!("terminó con el código {}", codigo)),
            Err(e) => self.aviso(&p.nombre, &format!("terminó y no se sabe cómo: {}", e.nombre())),
        }
    }

    pub(super) fn atender_consolas(&mut self, s: &mut Servidor) {
        for i in (0..self.consolas.len()).rev() {
            let (programa, consola) = &mut self.consolas[i];
            let programa = *programa;
            let (cambio, cerrada) = consola.leer();
            if let (Some(id), Some(titulo)) = (consola.ventana, consola.rejilla.titulo_nuevo())
            {
                self.gestor.poner_titulo(id, String::from(titulo));
                self.danos.todo();
            }
            let mostrar = consola.escrita
                && (consola.por_mostrar || cambio && (!consola.aparte || self.estilo.mostrar_terminal));
            let nueva = mostrar && consola.ventana.is_none() && self.gestor.cuantas() < MAXIMO_VENTANAS;
            if nueva {
                let e = self.estilo.escala;
                let pedido = (80 * 8 * e, 25 * 16 * e);
                let (estreno, propias) = estreno_de(&mut self.mando.por_estrenar, programa);
                let nueva = Nueva { titulo: &consola.nombre, programa: &consola.nombre, pedido, estreno, propias, ..Nueva::default() };
                let id = self.gestor.crear_con(nueva, ahora());
                consola.ventana = Some(id);
                consola.por_mostrar = false;
                self.danos.todo();
            }
            if cerrada {
                let _ = s.puerto.cancelar_espera(CLAVE_CONSOLA + u64::from(programa));
                let _ = s.puerto.cancelar_espera(CLAVE_ESCRIBIR + u64::from(programa));
                // La del intérprete se cierra con él, como toda terminal.
                if consola.nombre == "interprete"
                    && let Some(id) = consola.ventana
                {
                    self.quitar_ventana(id, false);
                    continue;
                }
                if consola.escrita {
                    consola.rejilla.escribir("\n[el programa terminó]\n");
                }
            }
            if (cambio || cerrada || nueva) && consola.ventana.is_some() {
                self.pintar_consola(i);
            }
            // La que se quedó sin programa y sin ventana ya no hace nada; si falta
            // saber cómo terminó el suyo, lo decide `termino`.
            let c = &self.consolas[i].1;
            if c.cerrada && c.ventana.is_none() && !(c.por_mostrar && c.escrita) && !self.programas.iter().any(|p| p.id == programa) {
                self.consolas.remove(i);
            }
        }
    }

    /// Manda lo que no cupo en las terminales y pide despertar cuando haya lugar.
    pub(super) fn vaciar_consolas(&mut self, s: &mut Servidor) {
        for (programa, consola) in &mut self.consolas {
            if consola.vaciar() {
                let clave = CLAVE_ESCRIBIR + u64::from(*programa);
                // Una sola espera por terminal.
                let _ = s.puerto.cancelar_espera(clave);
                let senales = senales::ESCRIBIBLE | senales::PAR_CERRADO;
                let _ = s.puerto.observar(&consola.canal, clave, senales, modo_espera::UNA_VEZ);
            }
        }
    }

    pub(super) fn pintar_consola(&mut self, i: usize) {
        let consola = &mut self.consolas[i].1;
        let Some(id) = consola.ventana else { return };
        let Some((ancho, alto)) = self.gestor.tamano_cliente(id) else { return };
        let e = self.estilo.escala;
        let colores = (self.estilo.texto(), self.estilo.fondo(), self.estilo.tema().realce);
        consola.medir(ancho, alto, e);
        let Some(v) = self.gestor.ventana_mut(id) else { return };
        consola.pintar(&mut v.contenido, ancho, alto, e, colores);
        self.ensuciar_ventana(id);
    }

    pub(super) fn repintar_consolas(&mut self) {
        for i in 0..self.consolas.len() {
            self.pintar_consola(i);
        }
    }

    pub(super) fn consola_de(&self, ventana: u32) -> Option<usize> {
        self.consolas.iter().position(|c| c.1.ventana == Some(ventana))
    }

    pub(super) fn programa_de(&self, conexion: u64) -> Option<u32> {
        self.conexiones.iter().find(|c| c.0 == conexion).map(|c| c.1)
    }
}
