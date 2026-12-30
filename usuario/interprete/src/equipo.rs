//! La configuración, el super sudo, los programas y el equipo.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ancla::proteccion;
use entorno::configuracion::{CARPETA, carpeta_personal};
use entorno::pantallas::{Equipo, ModoVisto, grafica, monitor};
use entorno::sistema::energia;

use crate::archivos_ordenes::{nv_fecha, tamano};
use crate::shell::{Es, Hecho, Shell};

fn nombres(mascara: u32) -> String {
    let v: Vec<&str> = proteccion::NOMBRES.iter().filter(|p| mascara & p.0 != 0).map(|p| p.1).collect();
    if v.is_empty() { String::from("ninguna") } else { v.join(", ") }
}

/// `-06:00` en segundos.
fn zona(texto: &str) -> Option<i64> {
    let (signo, resto) = match texto.split_at_checked(1)? {
        ("+", r) => (1, r),
        ("-", r) => (-1, r),
        _ => return None,
    };
    let (h, m) = resto.split_once(':')?;
    Some(signo * (h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60))
}

impl Shell {
    /// Segundos que la zona elegida lleva a la hora universal.
    pub fn desfase(&self) -> i64 {
        self.configuracion.leer("hora.zona").ok().and_then(|z| zona(&z)).unwrap_or(0)
    }

    pub fn orden_teclado(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args[..] {
            [] => {
                let puesta = self.configuracion.leer("teclado.distribucion").map_err(|f| f.to_string())?;
                self.linea(es, &puesta);
            }
            ["lista"] | ["lista", _] => {
                let buscado = args.get(1).map_or_else(String::new, |t| t.to_lowercase());
                let mut hubo = false;
                for (nombre, descripcion) in teclado::catalogo() {
                    if nombre.to_lowercase().contains(&buscado) || descripcion.to_lowercase().contains(&buscado) {
                        hubo = true;
                        self.linea(es, &format!("{:<28} {}", nombre, descripcion));
                    }
                }
                if !hubo {
                    return Err(format!("ninguna distribución dice «{}» (las descripciones están en inglés)", buscado));
                }
            }
            ["poner", nombre] => {
                if !teclado::existe(nombre) {
                    return Err(format!("no hay una distribución «{}»: «teclado lista» las da", nombre));
                }
                self.configuracion.fijar("teclado.distribucion", nombre, Some(&self.ancla)).map_err(|f| f.to_string())?;
                self.configuracion.quitar("teclado.activa", Some(&self.ancla)).map_err(|f| f.to_string())?;
            }
            _ => return Err(String::from("ver «ayuda teclado»")),
        }
        Ok(())
    }

    /// El suyo si lo tiene con ese nombre; si no, el de la máquina.
    fn archivo_de_configuracion(&self, nombre: &str) -> String {
        let nombre = nombre.strip_suffix(".txt").unwrap_or(nombre);
        let suyo = format!("{}/{}.txt", carpeta_personal(&self.persona), nombre);
        if self.fs().atributos(&suyo).is_ok() { suyo } else { format!("{}/{}.txt", CARPETA, nombre) }
    }

    /// Lo que se puede editar, para elegir.
    fn archivos_de_configuracion(&self) -> Result<String, String> {
        let mut s = String::from("diga cuál: configuracion editar <archivo>\n");
        for carpeta in [carpeta_personal(&self.persona), String::from(CARPETA)] {
            let Ok(entradas) = self.fs().directorio(&carpeta) else { continue };
            let mut nombres: Vec<String> = entradas.iter().map(|e| e.nombre_texto()).filter(|n| n.ends_with(".txt")).collect();
            nombres.sort();
            s.push_str(&format!("{}: {}\n", carpeta, nombres.join(" ")));
        }
        Ok(s)
    }

    pub fn ordenes_configuracion(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let c = &self.configuracion;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let salida = match args[..] {
            ["leer", clave] => format!("{}\n", c.leer(clave).map_err(|f| f.to_string())?),
            ["todo"] | ["todo", _] => {
                let seccion = args.get(1).map(|s| format!("{}.", s));
                let todo = c.todo().map_err(|f| f.to_string())?;
                let s: String = todo
                    .iter()
                    .filter(|p| seccion.as_ref().is_none_or(|s| p.0.starts_with(s)))
                    .map(|p| format!("{} = {}\n", p.0, p.1))
                    .collect();
                if s.is_empty() {
                    return Err(String::from("no hay claves con esa sección"));
                }
                s
            }
            ["fijar", clave, ref valor @ ..] => {
                c.fijar(clave, &valor.join(" "), Some(&self.ancla)).map_err(|f| f.to_string())?;
                self.problemas_vigentes()?
            }
            ["quitar", clave] => {
                c.quitar(clave, Some(&self.ancla)).map_err(|f| f.to_string())?;
                self.problemas_vigentes()?
            }
            ["aplicar"] => {
                let p = c.aplicar(Some(&self.ancla)).map_err(|f| f.to_string())?;
                if p.is_empty() { String::from("aplicada, sin problemas\n") } else { format!("{}\n", p.join("\n")) }
            }
            ["problemas"] => {
                let p = self.problemas_vigentes()?;
                if p.is_empty() { String::from("sin problemas\n") } else { p }
            }
            ["guia"] | ["guía"] => c.guia("").map_err(|f| f.to_string())?,
            ["guia", tema] | ["guía", tema] => c.guia(tema).map_err(|f| f.to_string())?,
            ["editar"] => self.archivos_de_configuracion()?,
            ["editar", nombre] => {
                let ruta = self.archivo_de_configuracion(nombre);
                if self.editar(&ruta)? {
                    let p = self.configuracion.aplicar(Some(&self.ancla)).map_err(|f| f.to_string())?;
                    if p.is_empty() { String::from("aplicada, sin problemas\n") } else { format!("{}\n", p.join("\n")) }
                } else {
                    String::new()
                }
            }
            _ => return Err(String::from("uso: configuracion leer|todo|fijar|quitar|aplicar|problemas|guia|editar [archivo] (ver «ayuda configuracion»)")),
        };
        self.di(es, &salida);
        Ok(())
    }

    fn problemas_vigentes(&self) -> Result<String, String> {
        let p = self.configuracion.problemas().map_err(|f| f.to_string())?;
        Ok(p.iter().map(|l| format!("{}\n", l)).collect())
    }

    pub fn super_sudo(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args[..] {
            [] | ["estado"] => {
                let e = self.ancla.estado().map_err(|f| f.to_string())?;
                self.linea(es, &format!("super sudo: {}", if e.definido { "definido" } else { "sin definir («super-sudo definir»)" }));
                self.linea(es, &format!("protecciones puestas: {}", nombres(e.puestas)));
                self.linea(es, &format!("levantadas en esta sesión: {}", nombres(e.levantadas)));
                if e.levantadas != 0 && e.vence_ns != 0 {
                    let quedan = e.vence_ns.saturating_sub(nv::tiempo::monotonico().max(0) as u64) / 1_000_000_000;
                    self.linea(es, &format!("vuelven en {} min {} s", quedan / 60, quedan % 60));
                }
            }
            ["definir"] => {
                let clave = self.consola.clave_nueva("super sudo nuevo")?;
                self.ancla.definir(&clave.0).map_err(|f| f.to_string())?;
                self.linea(es, "super sudo definido");
            }
            ["cambiar"] => {
                let vieja = self.consola.clave("super sudo actual: ")?;
                let nueva = self.consola.clave_nueva("super sudo nuevo")?;
                self.ancla.cambiar(&vieja.0, &nueva.0).map_err(|f| f.to_string())?;
                self.linea(es, "super sudo cambiado");
            }
            ["levantar", ref resto @ ..] => {
                let (mut mascara, mut minutos) = (0, None);
                for a in resto {
                    if let Ok(n) = a.parse::<u32>() {
                        minutos = Some(n);
                    } else if *a == "todo" {
                        mascara = proteccion::TODAS;
                    } else {
                        let p = proteccion::NOMBRES.iter().find(|p| p.1 == *a);
                        mascara |= p.ok_or_else(|| format!("«{}» no es una protección: todo, {}", a, nombres(proteccion::TODAS)))?.0;
                    }
                }
                if mascara == 0 {
                    mascara = proteccion::TODAS;
                }
                let minutos = minutos.unwrap_or_else(|| self.configuracion.entero("ancla.minutos").map_or(15, |m| m.clamp(0, i64::from(u32::MAX)) as u32));
                self.levantar_llave(mascara, minutos)?;
                self.refrescar_llave();
                let cuanto = if minutos == 0 { String::from("hasta «super-sudo bajar»") } else { format!("por {} min", minutos) };
                self.linea(es, &format!("levantado {}: {}", cuanto, nombres(mascara)));
            }
            ["bajar"] => {
                self.ancla.bajar().map_err(|f| f.to_string())?;
                self.refrescar_llave();
                self.linea(es, "protecciones puestas");
            }
            // Con `super-sudo orden…` no se llega aquí: lo hace quien corre el renglón.
            _ => return Err(String::from("ver «ayuda super-sudo»")),
        }
        Ok(())
    }

    /// Las gráficas y los monitores; con `cual`, los modos de ese.
    fn pantallas(&mut self, e: &Equipo, cual: Option<&str>, es: &mut Es) -> Hecho {
        let modo = |m: &ModoVisto| format!("{}x{}@{}", m.0, m.1, (m.2 + 500) / 1000);
        if let Some(cual) = cual {
            let m = e.monitores.iter().find(|m| entorno::pantallas::nombra(cual, &m.aparato, &m.nombre));
            let m = m.ok_or_else(|| format!("no hay un monitor «{}» (ver «pantallas»)", cual))?;
            if m.modos.is_empty() {
                return Err(format!("«{}» no tiene monitor o no se pudieron leer sus modos", cual));
            }
            m.modos.iter().for_each(|x| self.linea(es, &modo(x)));
            return Ok(());
        }
        for g in &e.graficas {
            let estado = match g.es {
                x if x & grafica::PRINCIPAL != 0 => "principal",
                x if x & grafica::EN_MARCHA != 0 => "en marcha",
                x if x & grafica::APAGADA != 0 => "con el consumo al mínimo",
                _ => "sin controlador",
            };
            let mut s = format!("gráfica {}: {}, {}", g.aparato, g.nombre, estado);
            if let Some(t) = g.temperatura {
                s.push_str(&format!(", {} °C", t / 1000));
            }
            if let Some(p) = g.potencia_mw {
                s.push_str(&format!(", {}.{} W", p / 1000, p % 1000 / 100));
            }
            if g.codecs != (0, 0) {
                s.push_str(&format!(", lee {} formatos de video y escribe {}", g.codecs.0, g.codecs.1));
            }
            self.linea(es, &s);
        }
        for m in &e.monitores {
            let como = match m.es {
                x if x & monitor::ENCENDIDO != 0 => modo(&m.modo),
                x if x & monitor::CONECTADO != 0 => String::from("apagado"),
                _ => String::from("sin monitor"),
            };
            let principal = if m.es & monitor::PRINCIPAL != 0 { ", principal" } else { "" };
            self.linea(es, &format!("{}: {}{} ({})", e.nombre_para_configurar(m), como, principal, m.aparato));
        }
        Ok(())
    }

    pub fn equipo(&mut self, orden: &str, args: &[String], es: &mut Es) -> Hecho {
        match orden {
            "programas" => {
                let mut p = self.sistema.programas().map_err(|f| f.to_string())?;
                p.sort();
                p.iter().for_each(|n| self.linea(es, n));
            }
            "lanzar" => {
                let (aparte, resto) = match args.split_first() {
                    Some((p, r)) if p == "--aparte" => (true, r),
                    _ => (false, args),
                };
                let (programa, argumentos) = resto.split_first().ok_or("uso: lanzar [--aparte] programa [argumentos…]")?;
                return self.lanzar(programa, argumentos, aparte, es);
            }
            "instalar" => return self.lanzar("instalador.elf", args, false, es),
            "actualizar" => {
                let mut todos = alloc::vec![String::from(entorno::sistema::ACTUALIZAR)];
                todos.extend(args.iter().map(|a| self.ruta(a)));
                return self.lanzar("instalador.elf", &todos, false, es);
            }
            "procesos" => {
                let p = self.sistema.procesos().map_err(|f| f.to_string())?;
                self.linea(es, &format!("{:>6} {:>12} {:>10} nombre", "id", "memoria", "tiempo"));
                for p in p {
                    let s = format!("{:>6} {:>12} {:>8} s {}", p.id, tamano(p.memoria), p.tiempo_ns / 1_000_000_000, p.nombre);
                    self.linea(es, &s);
                }
            }
            "terminar" => {
                if args.is_empty() {
                    return Err(String::from("uso: terminar <id>"));
                }
                for a in args {
                    match a.parse() {
                        Ok(id) => {
                            if let Err(f) = self.sistema.terminar(id) {
                                self.error(es, &format!("{}: {}", a, f));
                            }
                        }
                        Err(_) => self.error(es, &format!("«{}» no es un id (ver «procesos»)", a)),
                    }
                }
            }
            "estado" => {
                let e = self.sistema.estado().map_err(|f| f.to_string())?;
                let s = e.encendido_ns / 1_000_000_000;
                self.linea(es, &format!("{}@{}: {}", e.persona, e.maquina, if e.instalado { "instalado en disco" } else { "todo en memoria (sin instalar)" }));
                self.linea(es, &format!("encendido: {} d {:02}:{:02}:{:02}", s / 86400, s / 3600 % 24, s / 60 % 60, s % 60));
                self.linea(es, &format!("memoria: {} libres de {}", tamano(e.memoria_libre), tamano(e.memoria_total)));
                self.linea(es, &format!("procesadores: {} al {}.{} %", e.cpus, e.uso_milesimas / 10, e.uso_milesimas % 10));
                self.linea(es, &format!("procesos: {}, hilos: {}", e.procesos, e.hilos));
                self.linea(es, &format!("video: {}", if e.hay_video { "sí" } else { "no" }));
            }
            "pantallas" => {
                let e = self.sistema.pantallas().map_err(|f| f.to_string())?;
                self.pantallas(&e, args.first().map(String::as_str), es)?;
            }
            "fecha" => {
                let ahora = nv::tiempo::pared() / 1_000_000_000;
                let desfase = self.desfase();
                let signo = if desfase < 0 { '-' } else { '+' };
                let d = desfase.unsigned_abs();
                let s = format!("{} (UTC{}{:02}:{:02})", nv_fecha(ahora.saturating_add(desfase)), signo, d / 3600, d / 60 % 60);
                self.linea(es, &s);
            }
            "apagar" => return self.energia(energia::APAGAR),
            "reiniciar" => return self.energia(energia::REINICIAR),
            "suspender" => return self.energia(energia::SUSPENDER),
            "salir" => {
                self.salir = true;
                // En una ventana del escritorio solo se cierra esta terminal.
                if self.desde_linux || self.escritorio.is_some() {
                    return Ok(());
                }
                return self.sistema.salir().map_err(|f| f.to_string());
            }
            "escritorio" if !args.is_empty() => return self.orden_escritorio(args, es),
            "escritorio" => {
                // Dentro del escritorio, la misma orden sale de él.
                match self.escritorio.as_ref().map(|e| e.salir()) {
                    Some(Err(f)) if f.error == nv::Error::ParCerrado => {}
                    Some(r) => return r.map_err(|f| f.to_string()),
                    None => {}
                }
                return self.sistema.escritorio().map_err(|f| f.to_string());
            }
            "bloquear" => return self.sistema.bloquear().map_err(|f| f.to_string()),
            "limpiar" => self.consola.escribir("\x1b[2J"),
            otra => return Err(format!("«{}» está en la ayuda y no se atiende", otra)),
        }
        Ok(())
    }
}
