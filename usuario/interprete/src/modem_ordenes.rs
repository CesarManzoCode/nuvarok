//! La orden `modem`. Casi todo lo hace la familia `modem` de `buses`, que
//! entiende la línea tal cual; aquí se piden los secretos sin que se vean y se
//! descargan los perfiles eSIM, que necesitan la red.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use entorno::sesion;
use modem::descarga::{self, RAICES_PUBLICAS};
use modem::mando::{Cliente, pin};

use crate::shell::{Es, Hecho, Shell};

impl Shell {
    fn modem_cliente(&self) -> Result<Cliente, String> {
        let canal = self.sistema.canal(sesion::MODEM).map_err(|f| format!("los módems no se alcanzan: {}", f))?;
        Ok(Cliente::nuevo(canal))
    }

    /// El módem nombrado o el primero.
    fn modem_cual(c: &Cliente, nombre: Option<&str>) -> Result<String, String> {
        if let Some(n) = nombre {
            return Ok(String::from(n));
        }
        let todos = c.estado().map_err(|f| f.texto)?;
        todos.into_iter().next().map(|m| m.nombre).ok_or_else(|| String::from("no hay módems celulares"))
    }

    fn modem_secreto(&mut self, pregunta: &str) -> Result<String, String> {
        let c = self.consola.secreto(pregunta, true)?;
        String::from_utf8(c.0.clone()).map_err(|_| String::from("eso no es texto"))
    }

    pub fn orden_modem(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let mut a: Vec<&str> = args.iter().map(String::as_str).collect();
        let nombre = a.first().filter(|x| x.starts_with("modem")).map(|x| x.to_string());
        if nombre.is_some() {
            a.remove(0);
        }
        let c = self.modem_cliente()?;
        match a[..] {
            ["pin"] => {
                let m = Self::modem_cual(&c, nombre.as_deref())?;
                let p = self.modem_secreto("PIN de la SIM: ")?;
                c.pin(&m, pin::INGRESAR, &p, "", false).map_err(|f| f.texto)?;
                self.linea(es, "PIN aceptado");
            }
            ["puk"] => {
                let m = Self::modem_cual(&c, nombre.as_deref())?;
                let puk = self.modem_secreto("PUK: ")?;
                let nuevo = self.modem_secreto("PIN nuevo: ")?;
                c.pin(&m, pin::DESBLOQUEAR, &puk, &nuevo, false).map_err(|f| f.texto)?;
                self.linea(es, "SIM desbloqueada");
            }
            ["esim", "descargar", codigo, ref resto @ ..] => {
                let (mut confirmacion, mut archivo) = (None, None);
                let mut r = resto.iter();
                while let Some(&o) = r.next() {
                    let v = r.next().copied().ok_or_else(|| format!("a {} le falta su valor", o))?;
                    match o {
                        "--confirmacion" => confirmacion = Some(v),
                        "--raices" => archivo = Some(v),
                        _ => return Err(format!("no hay una opción «{}»", o)),
                    }
                }
                let raices = match archivo {
                    Some(f) => {
                        let f = self.ruta(f);
                        self.fs().leer_todo(&f).map_err(|e| format!("{}: {}", f, e))?
                    }
                    None => RAICES_PUBLICAS.to_vec(),
                };
                let m = Self::modem_cual(&c, nombre.as_deref())?;
                let imei = c.estado().map_err(|f| f.texto)?.into_iter().find(|x| x.nombre == m).map(|x| x.imei).unwrap_or_default();
                let canal = self.sistema.canal(sesion::RED).map_err(|f| format!("la red no se alcanza: {}", f))?;
                let red = red::cliente::Cliente::nuevo(canal);
                let mut pasos = Vec::new();
                let mut tarjeta = c.tarjeta(&m);
                let r = descarga::descargar(&mut tarjeta, &red, codigo, confirmacion, &imei, &raices, &mut |p| {
                    pasos.push(String::from(p))
                });
                for p in pasos {
                    self.linea(es, &p);
                }
                let iccid = r.map_err(|e| e.texto)?;
                self.linea(es, &format!("perfil instalado: {} (se activa con «modem esim habilitar {}»)", iccid, iccid));
            }
            _ => {
                let mut linea = nombre.map(|n| format!("{} ", n)).unwrap_or_default();
                linea += &a.join(" ");
                let r = c.orden(&linea).map_err(|f| f.texto)?;
                self.linea(es, r.trim_end());
            }
        }
        Ok(())
    }
}
