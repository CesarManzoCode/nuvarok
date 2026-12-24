//! Las órdenes de Linux, que corre `linux`, y las distribuciones.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ancla::{Ancla, proteccion};
use entorno::distribuciones::{Avance, Distribuciones, Situacion, renglon_de_paso};
use entorno::linux::{Aviso, Final, Linux, Peticion, Trabajo};
use entorno::llamar::{Fallo, R};
use entorno::sesion;
use nv::interfaz::senales;
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error};

use crate::ayuda;
use crate::consola::CORTADO;
use crate::shell::{Es, Hecho, Shell};

const SENAL_INTERRUPCION: i32 = 2;

/// Una shell que acaba mal antes de esto no llegó a servir.
const ARRANQUE_DE_SHELL: Duracion = Duracion::desde_s(2);

/// `\n` también vuelve al principio, como espera el intérprete; en la de Linux
/// solo baja.
const MODO_NUVAROK: &str = "\x1b[20h";
const MODO_LINUX: &str = "\x1b[20l";

/// `a` como se escribe para que el intérprete la lea entera y sin sustituir nada.
fn citar(a: &str) -> String {
    if !a.is_empty() && a.chars().all(|c| c.is_alphanumeric() || "_-./:=@,+%".contains(c)) {
        return String::from(a);
    }
    format!("'{}'", a.replace('\'', "'\\''"))
}

impl Shell {
    /// Pide algo a `linux`; si murió, le pide a `sistema` la que la reemplaza.
    fn con_linux<T>(&mut self, pedir: impl Fn(&Linux) -> R<T>) -> R<T> {
        if let Some(l) = &self.linux {
            match pedir(l) {
                Err(f) if f.error == Error::ParCerrado => {}
                r => return r,
            }
        }
        let nueva = Linux::nuevo(self.sistema.canal(sesion::LINUX)?);
        pedir(self.linux.insert(nueva))
    }

    fn con_distribuciones<T>(&mut self, pedir: impl Fn(&Distribuciones) -> R<T>) -> R<T> {
        if let Some(d) = &self.distribuciones {
            match pedir(d) {
                Err(f) if f.error == Error::ParCerrado => {}
                r => return r,
            }
        }
        let nueva = Distribuciones::nuevo(self.sistema.canal(sesion::DISTRIBUCIONES)?);
        pedir(self.distribuciones.insert(nueva))
    }

    /// Lo que no es una orden: un programa de Nuvarok o una orden de Linux.
    pub fn desconocida(&mut self, a: &[String], es: &mut Es) -> Hecho {
        let Some((nombre, args)) = a.split_first() else { return Ok(()) };
        let programas = self.sistema.programas().map_err(|f| format!("{}", f))?;
        if programas.iter().any(|p| p == nombre || p.strip_suffix(".elf") == Some(nombre)) {
            return self.lanzar(nombre, args, false, es);
        }
        // Una ruta a un programa de Linux, o un nombre que alguna distribución
        // tiene.
        let esta = if nombre.contains('/') {
            let ruta = self.ruta(nombre);
            Ok(self.fs().atributos(&ruta).is_ok())
        } else {
            match self.con_linux(|l| l.buscar("", nombre)) {
                Ok(_) => Ok(true),
                Err(f) if f.error == Error::NoEncontrado => Ok(false),
                Err(f) => Err(f),
            }
        };
        match esta {
            Ok(true) => self.correr_linux("", a, None, es),
            Ok(false) => Err(self.no_hay()),
            Err(f) => Err(format!("no hay tal orden en Nuvarok y no se pudo buscar en Linux: {}", f)),
        }
    }

    fn no_hay(&mut self) -> String {
        let mut texto = String::from("no hay tal orden ni programa");
        if let Ok(catalogo) = self.con_distribuciones(Distribuciones::catalogo)
            && !catalogo.iter().any(|d| d.situacion == Situacion::Lista)
        {
            texto.push_str(
                "\n  No hay ninguna distribución de Linux instalada: «distribuciones» dice cuáles hay y\n  «distribuciones instalar <id>» instala una.",
            );
            let elegida = self.configuracion.leer("linux.distribucion").unwrap_or_default();
            if !elegida.is_empty() {
                texto.push_str(&format!(" La elegida: «distribuciones instalar {}».", elegida));
            }
        }
        texto
    }

    pub fn orden_linux(&mut self, args: &[String], es: &mut Es) -> Hecho {
        match args.split_first() {
            Some((distribucion, orden)) if !orden.is_empty() => self.correr_linux(distribucion, orden, None, es),
            _ => Err(String::from("uso: linux <distribucion> <orden…>")),
        }
    }

    /// `sudo orden…`: root de la distribución, con la contraseña de la persona
    /// (D-058). Lo protegido de Nuvarok es del super sudo.
    pub fn sudo(&mut self, args: &[String], es: &mut Es) -> Hecho {
        const USO: &str = "uso: sudo <orden de Linux…> | sudo linux <distribucion> <orden…>";
        let (distribucion, orden) = match args {
            [linux, distribucion, orden @ ..] if linux == "linux" => (distribucion.as_str(), orden),
            _ => ("", args),
        };
        let Some(nombre) = orden.first().filter(|n| !n.starts_with('-')) else { return Err(String::from(USO)) };
        if !nombre.contains('/')
            && let Err(f) = self.con_linux(|l| l.buscar(distribucion, nombre))
        {
            if distribucion.is_empty() && ayuda::ficha(nombre).is_some() {
                return Err(format!(
                    "«{}» es de Nuvarok, y «sudo» manda solo dentro de las distribuciones de Linux; lo protegido de Nuvarok se abre con «super-sudo {}»",
                    nombre,
                    orden.join(" ")
                ));
            }
            return Err(if f.error == Error::NoEncontrado && distribucion.is_empty() { self.no_hay() } else { format!("{}", f) });
        }
        let estado = self.ancla.estado().map_err(|f| f.to_string())?;
        // Con el super sudo levantado ya es root.
        if estado.abiertas() & proteccion::SISTEMA != 0 {
            return self.correr_linux(distribucion, orden, None, es);
        }
        let pregunta =
            if estado.dueno { String::from("clave del super sudo: ") } else { format!("contraseña de {}: ", estado.persona) };
        let clave = self.consola.clave(&pregunta)?;
        // Una conexión para esta orden: al soltarla se acaba el sudo.
        let ancla = self.ancla.conectar().map_err(|f| format!("otra conexión con ancla: {}", f))?;
        ancla.sudo(&clave.0).map_err(|f| f.to_string())?;
        drop(clave);
        self.correr_linux(distribucion, orden, Some(ancla), es)
    }

    /// Corre una orden de Linux prestándole la terminal, el ancla (`con`, o una
    /// conexión nueva) y el escritorio, y espera su final.
    fn correr_linux(&mut self, distribucion: &str, argumentos: &[String], con: Option<Ancla>, es: &mut Es) -> Hecho {
        if es.entrada.is_some() {
            return Err(String::from("los programas no reciben «|» ni «<»; solo las órdenes del intérprete"));
        }
        let orden = argumentos.first().cloned().unwrap_or_default();
        match self.trabajo_linux(distribucion, argumentos, con, es.salida.as_mut())? {
            Final::Codigo(0) => Ok(()),
            Final::Senal(SENAL_INTERRUPCION) => {
                self.consola.cortar();
                Err(String::from(CORTADO))
            }
            f @ Final::Codigo(_) => Err(format!("«{}» terminó con código {}", orden, f.como_codigo())),
            f @ Final::Senal(s) => Err(format!("«{}» terminó por la señal {} (código {})", orden, s, f.como_codigo())),
        }
    }

    /// La terminal de Linux de la persona. `false` si no se pudo abrir o acabó mal
    /// nada más empezar: entonces queda la de Nuvarok.
    pub fn terminal_de_linux(&mut self) -> bool {
        if self.escritorio.is_none() {
            self.consola.escribir("La terminal de Nuvarok se abre con «nuvarok»; «nuvarok escritorio» entra al escritorio.\n");
        }
        let empezo = Instante::ahora();
        let como = match self.trabajo_linux("", &[], None, None) {
            Ok(Final::Codigo(0)) => return true,
            Ok(_) if Instante::ahora().duracion_desde(empezo) > ARRANQUE_DE_SHELL => return true,
            Ok(f) => format!("terminó con código {}", f.como_codigo()),
            Err(t) => t,
        };
        self.aviso(&format!("la terminal de Linux no se pudo usar: {}\nEsta es la de Nuvarok.", como));
        false
    }

    /// `nuvarok [orden…]` desde un programa de Linux.
    fn atender_peticion(&mut self, p: Peticion) {
        self.consola.escribir(MODO_NUVAROK);
        if !p.directorio.is_empty() && self.fs().atributos(&p.directorio).is_ok() {
            self.dir = p.directorio.clone();
        }
        let antes = core::mem::replace(&mut self.desde_linux, true);
        let bien = if p.orden.is_empty() {
            self.consola.escribir("Nuvarok. «ayuda» dice las órdenes; «salir» vuelve a Linux.\n");
            self.conversar();
            true
        } else {
            let partes: Vec<String> = p.orden.iter().map(|a| citar(a)).collect();
            self.correr(&partes.join(" "))
        };
        self.salir = false;
        self.desde_linux = antes;
        self.consola.escribir(MODO_LINUX);
        p.contestar(u32::from(!bien));
    }

    /// Corre un trabajo de Linux en esta terminal y espera su final; sin
    /// argumentos, la shell de la persona.
    fn trabajo_linux(
        &mut self,
        distribucion: &str,
        argumentos: &[String],
        con: Option<Ancla>,
        mut salida: Option<&mut Vec<u8>>,
    ) -> Result<Final, String> {
        let orden = argumentos.first().map_or("la terminal", String::as_str);
        let (columnas, filas) = self.consola.tamano();
        let trabajo = Trabajo {
            distribucion: String::from(distribucion),
            nuvarok: self.consola.terminal.is_some() && salida.is_none(),
            argumentos: argumentos.to_vec(),
            entorno: self.entorno_orden.clone(),
            directorio: self.dir.clone(),
            terminal: Some((columnas as u32, filas as u32)),
            ..Trabajo::default()
        };
        let terminal = match self.consola.terminal {
            Some(_) => Some(Canal::crear().map_err(|e| String::from(e.nombre()))?),
            None => None,
        };
        // Lo levantado pasa a la conexión nueva: con él, el programa es root.
        let ancla = match con {
            Some(a) => Some(a),
            None => {
                let nueva = self.ancla.conectar().map_err(|f| format!("otra conexión con ancla: {}", f));
                nueva.map_err(|t| self.aviso(&t)).ok()
            }
        };
        let escritorio = self.escritorio.as_ref().and_then(|e| e.0.conectar_canal().ok());
        let en_marcha = self
            .con_linux(|l| {
                let suya = terminal.as_ref().map(|t| &t.1);
                l.ejecutar(&trabajo, suya, ancla.as_ref().map(|a| a.0.canal()), escritorio.as_ref())
            })
            .map_err(|f| format!("no se pudo correr «{}»: {}", orden, f))?;
        let mia = terminal.map(|(mio, _)| mio);
        loop {
            if let Some(mio) = &mia {
                let fin = (en_marcha.0.manija(), senales::LEGIBLE | senales::PAR_CERRADO);
                self.consola.atender(mio, fin, None, salida.as_deref_mut())?;
            }
            match en_marcha.siguiente() {
                Ok(Aviso::Final(f)) => return Ok(f),
                Ok(Aviso::Nuvarok(p)) => self.atender_peticion(p),
                Err(e) => return Err(format!("linux se fue sin decir cómo terminó «{}»: {}", orden, e.nombre())),
            }
        }
    }

    pub fn orden_distribuciones(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args[..] {
            [] | ["lista"] => {
                for d in self.con_distribuciones(Distribuciones::catalogo).map_err(|f| format!("{}", f))? {
                    let como = match d.situacion {
                        Situacion::SinInstalar => "",
                        Situacion::Lista => "instalada",
                        Situacion::EnCurso => "en curso",
                        Situacion::AMedias => "a medias",
                    };
                    let s = format!("{:<8} {:<18} {:<8} {:<10} {}", d.id, d.nombre, d.gestor, como, d.descripcion);
                    self.linea(es, &s);
                }
                Ok(())
            }
            ["instalar", id] => self.trabajo_de_distribucion(id, false, es),
            ["quitar", id] => {
                self.consola.confirmar(&format!("Se quita «{}» con todo lo instalado en ella.", id))?;
                self.trabajo_de_distribucion(id, true, es)
            }
            _ => Err(String::from("ver «ayuda distribuciones»")),
        }
    }

    fn trabajo_de_distribucion(&mut self, id: &str, quitar: bool, es: &mut Es) -> Hecho {
        let ancla = self.ancla.conectar().map_err(|f| format!("otra conexión con ancla: {}", f))?;
        let en_curso = if quitar {
            self.con_distribuciones(|d| d.quitar(id, &ancla))
        } else {
            // La que la estrena al terminar.
            let linux = self.con_linux(Linux::conectar).map_err(|f| format!("no hay quien la estrene: {}", f))?;
            self.con_distribuciones(|d| d.instalar(id, &ancla, &linux))
        }
        .map_err(|f: Fallo| format!("{}", f))?;
        let mut anterior = String::new();
        loop {
            if self.consola.seguir().is_err() {
                self.consola.escribir("\n");
                self.linea(es, "sigue en segundo plano; «distribuciones» dice cómo va");
                return Err(String::from(CORTADO));
            }
            match en_curso.siguiente(plazo_en(Duracion::desde_ms(200))) {
                Ok(Avance::Paso { texto, hecho, total }) => {
                    // Cada paso en su renglón; su avance se escribe encima.
                    if es.salida.is_none() {
                        if !anterior.is_empty() && anterior != texto {
                            self.consola.escribir("\n");
                        }
                        self.consola.escribir(&format!("\r{}\x1b[K", renglon_de_paso(&texto, hecho, total)));
                        anterior = texto;
                    }
                }
                Ok(fin) => {
                    if !anterior.is_empty() {
                        self.consola.escribir("\n");
                    }
                    // Que las órdenes nuevas se encuentren enseguida.
                    if let Err(f) = self.con_linux(Linux::releer) {
                        self.aviso(&format!("linux no volvió a leer las distribuciones: {}", f));
                    }
                    return match fin {
                        Avance::Fallo(t) => Err(t),
                        Avance::SinEstrenar(t) => Err(format!(
                            "quedó instalada, pero sin estrenar: {}\nSe vuelve a intentar con «sudo true», en esta terminal de Nuvarok.",
                            t
                        )),
                        _ => {
                            self.linea(es, if quitar { "quitada" } else { "instalada, estrenada y probada" });
                            Ok(())
                        }
                    };
                }
                Err(Error::PlazoVencido | Error::Interrumpido) => {}
                Err(e) => return Err(format!("se perdió el avance: {}", e.nombre())),
            }
        }
    }
}
