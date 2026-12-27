//! La orden `huella` (registrar, listar, borrar, activar) y el super sudo con
//! el dedo, con la clave siempre a mano.

use alloc::format;
use alloc::string::{String, ToString};

use biblioteca as nv;
use entorno::ancla::huella;
use nv::Error;
use nv::tiempo::Duracion;
use usuarios::PasoHuella;

use crate::shell::{Es, Hecho, Shell};

const ENTRE_PREGUNTAS_MS: u64 = 200;

impl Shell {
    /// Levanta con el dedo si la persona lo permitió; si no, o si falla, con la
    /// clave.
    pub fn levantar_llave(&mut self, mascara: u32, minutos: u32) -> Result<(), String> {
        if self.levantar_con_dedo(mascara, minutos)? {
            return Ok(());
        }
        let clave = self.consola.clave("clave del super sudo: ")?;
        self.ancla.levantar(mascara, minutos, &clave.0).map_err(|f| f.to_string())
    }

    /// `false`: hay que pedir la clave.
    fn levantar_con_dedo(&mut self, mascara: u32, minutos: u32) -> Result<bool, String> {
        if self.consola.terminal.is_none() {
            return Ok(false);
        }
        if let Err(f) = self.ancla.huella_levantar(mascara, minutos) {
            // Sin haberlo permitido no hay nada que decir.
            if f.error != Error::NoEncontrado {
                self.aviso(&format!("sin huella: {}", f));
            }
            return Ok(false);
        }
        self.consola.escribir("ponga el dedo en el lector (Enter: escribir la clave)\n");
        let mut dicho = String::new();
        loop {
            if let Err(cortado) = self.consola.seguir() {
                let _ = self.ancla.huella_cancelar();
                return Err(cortado);
            }
            if self.consola.entrar_pulsado() {
                let _ = self.ancla.huella_cancelar();
                return Ok(false);
            }
            match self.ancla.huella_estado() {
                Ok((huella::LEVANTADO, _)) => return Ok(true),
                Ok((huella::ESPERA, texto)) => {
                    if texto != dicho && !dicho.is_empty() {
                        self.consola.escribir(&format!("{}\n", texto));
                    }
                    dicho = texto;
                }
                Ok((_, texto)) => {
                    self.aviso(&format!("el dedo no sirvió: {}", texto));
                    return Ok(false);
                }
                Err(f) => {
                    self.aviso(&format!("sin huella: {}", f));
                    return Ok(false);
                }
            }
            nv::hilo::dormir(Duracion::desde_ms(ENTRE_PREGUNTAS_MS));
        }
    }

    pub fn orden_huella(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let args: alloc::vec::Vec<&str> = args.iter().map(String::as_str).collect();
        match args[..] {
            [] | ["listar"] => self.listar_huellas("", es),
            ["listar", cuenta] => self.listar_huellas(cuenta, es),
            ["registrar", etiqueta] => self.registrar_huella(etiqueta, "", es),
            ["registrar", etiqueta, cuenta] => self.registrar_huella(etiqueta, cuenta, es),
            ["borrar", numero] => self.borrar_huella(numero, "", es),
            ["borrar", numero, cuenta] => self.borrar_huella(numero, cuenta, es),
            ["entrar", si @ ("si" | "no")] => {
                let clave = self.consola.clave("su contraseña: ")?;
                self.propias().huella_activar(si == "si", &clave.0).map_err(|e| e.to_string())?;
                self.linea(es, if si == "si" { "puede entrar con huella; la contraseña sigue valiendo" } else { "ya no se entra con huella" });
                Ok(())
            }
            ["super-sudo", "si"] => {
                let clave = self.consola.clave("clave del super sudo: ")?;
                self.ancla.huella_super_sudo(true, &clave.0).map_err(|f| f.to_string())?;
                self.linea(es, "sus huellas de ahora sirven para el super sudo; la clave sigue valiendo");
                Ok(())
            }
            ["super-sudo", "no"] => {
                self.ancla.huella_super_sudo(false, &[]).map_err(|f| f.to_string())?;
                self.linea(es, "el super sudo pide la clave");
                Ok(())
            }
            _ => Err(String::from("ver «ayuda huella»")),
        }
    }

    /// Las de otra cuenta van por la conexión del dueño (con `super-sudo`).
    fn de_quien(&self, cuenta: &str) -> alloc::rc::Rc<usuarios::Cliente> {
        if cuenta.is_empty() { self.propias() } else { self.cuentas() }
    }

    fn listar_huellas(&mut self, cuenta: &str, es: &mut Es) -> Hecho {
        let (activa, huellas) = self.de_quien(cuenta).huella_listar(cuenta).map_err(|e| e.to_string())?;
        if huellas.is_empty() {
            self.linea(es, "no hay huellas registradas");
            return Ok(());
        }
        for (id, nombre, sudo) in huellas {
            let marca = if sudo { "  super sudo" } else { "" };
            self.linea(es, &format!("{:>4}  {}{}", id, nombre, marca));
        }
        self.linea(es, if activa { "se puede entrar con ellas" } else { "no se entra con ellas («huella entrar si»)" });
        Ok(())
    }

    fn registrar_huella(&mut self, etiqueta: &str, cuenta: &str, es: &mut Es) -> Hecho {
        let c = self.de_quien(cuenta);
        // El dueño no tiene que dar contraseña.
        let dueno = c.yo().map_err(|e| e.to_string())?.dueno;
        let clave = if dueno { None } else { Some(self.consola.clave("su contraseña: ")?) };
        let contrasena = clave.as_ref().map_or(&[][..], |k| k.0.as_slice());
        c.huella_inscribir(cuenta, etiqueta, contrasena).map_err(|e| e.to_string())?;
        let mut dicho = String::new();
        loop {
            if let Err(cortado) = self.consola.seguir() {
                let _ = c.huella_cancelar();
                return Err(cortado);
            }
            let (estado, _) = c.huella_estado().map_err(|e| e.to_string())?;
            let texto = match estado.paso {
                PasoHuella::Inscrita => {
                    self.linea(es, "huella registrada");
                    return Ok(());
                }
                PasoHuella::Fallo | PasoHuella::NoCoincide => return Err(estado.texto),
                PasoHuella::PonerDedo => format!("ponga el dedo ({} de {})", estado.hechas, estado.total),
                PasoHuella::QuitarDedo => String::from("quite el dedo"),
                PasoHuella::Repetir => estado.texto,
                _ => String::new(),
            };
            if !texto.is_empty() && texto != dicho {
                self.consola.escribir(&format!("{}\n", texto));
                dicho = texto;
            }
            nv::hilo::dormir(Duracion::desde_ms(ENTRE_PREGUNTAS_MS));
        }
    }

    fn borrar_huella(&mut self, numero: &str, cuenta: &str, es: &mut Es) -> Hecho {
        let id = numero.parse::<u32>().map_err(|_| format!("«{}» no es un número de huella (ver «huella listar»)", numero))?;
        let aviso = self.de_quien(cuenta).huella_borrar(cuenta, id).map_err(|e| e.to_string())?;
        self.linea(es, if aviso.is_empty() { "huella borrada" } else { &aviso });
        Ok(())
    }
}
