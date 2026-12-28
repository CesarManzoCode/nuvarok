//! Lo que se fijó y sobrevive al reinicio: los ajustes del servicio y los de
//! cada aparato, en un archivo que solo lee el sistema. Un aparato se reconoce
//! por su fabricante, producto, conexión y nombre: dos iguales comparten.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos_cliente::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use controlador::Fallo;
use controlador::familias::entrada::{Ajuste, ControladorEntrada, InfoAparato};
use nv::{Canal, Error, eprintln, hilo};

use crate::servicio::Servicio;
use crate::{ajuste, operacion};

const CARPETA: &str = "/sistema/entrada";
const ARCHIVO: &str = "/sistema/entrada/ajustes";
const NUEVO: &str = "/sistema/entrada/ajustes.nuevo";
/// Ajustes de aparatos que se guardan como mucho: el texto cabe en un mensaje.
const MAX_GUARDADOS: usize = 256;
const MAX_NOMBRE: usize = 64;

#[derive(Default)]
pub struct Recuerdo {
    /// `clave` → `valor` de `CONFIGURAR`, solo lo que alguien fijó.
    config: BTreeMap<String, String>,
    /// (aparato, operación, cuál) → valor.
    aparatos: BTreeMap<(String, u32, u32), u32>,
    /// Por donde va el texto al hilo que lo escribe; `None` sin almacén.
    escritor: Option<Canal>,
}

impl Recuerdo {
    fn texto(&self) -> String {
        let mut t = String::new();
        for (c, v) in &self.config {
            t.push_str(&format!("c {}={}\n", c, v));
        }
        for ((aparato, que, cual), valor) in &self.aparatos {
            t.push_str(&format!("a {} {} {} {}\n", que, cual, valor, aparato));
        }
        t
    }

    /// Junta lo leído; lo fijado antes de leer vale más. Cuenta lo que no entiende.
    fn juntar(&mut self, texto: &str) -> usize {
        let mut malas = 0;
        for l in texto.lines().filter(|l| !l.is_empty()) {
            if let Some((c, v)) = l.strip_prefix("c ").and_then(|r| r.split_once('=')) {
                self.config.entry(c.to_string()).or_insert_with(|| v.to_string());
                continue;
            }
            let mut p = l.strip_prefix("a ").unwrap_or_default().splitn(4, ' ');
            let mut numero = || p.next().and_then(|n| n.parse::<u32>().ok());
            match (numero(), numero(), numero(), p.next()) {
                (Some(que), Some(cual), Some(valor), Some(aparato)) if self.aparatos.len() < MAX_GUARDADOS => {
                    self.aparatos.entry((aparato.to_string(), que, cual)).or_insert(valor);
                }
                _ => malas += 1,
            }
        }
        malas
    }

    fn escribir(&self) {
        if let Some(c) = &self.escritor
            && let Err(e) = c.escribir(self.texto().as_bytes())
        {
            eprintln!("entrada: no se pudo mandar a guardar los ajustes: {} ({:?})", e.nombre(), e);
        }
    }
}

fn clave(i: &InfoAparato) -> String {
    let nombre: String = i.nombre.chars().filter(|c| !c.is_control()).take(MAX_NOMBRE).collect();
    format!("{:04x}:{:04x}:{} {}", i.fabricante, i.producto, i.conexion as u8, nombre)
}

/// El `Ajuste` de un `ajuste::*` y su valor.
pub fn ajuste_de(cual: u32, valor: u32) -> Option<Ajuste> {
    let v = valor.min(u32::from(u16::MAX)) as u16;
    Some(match cual {
        ajuste::FRECUENCIA => Ajuste::Frecuencia(v),
        ajuste::RESOLUCION => Ajuste::Resolucion(v),
        ajuste::SUPERFICIE => Ajuste::Superficie(v != 0),
        ajuste::BOTONES => Ajuste::Botones(v != 0),
        ajuste::EMPAREJAR => Ajuste::Emparejar(v),
        ajuste::DESEMPAREJAR => Ajuste::Desemparejar,
        ajuste::GIRO => Ajuste::Giro(v),
        ajuste::EMBRAGUE => Ajuste::Embrague(v),
        _ => return None,
    })
}

/// Pide al controlador una de las órdenes que se recuerdan.
pub fn cumplir(c: &mut dyn ControladorEntrada, local: u16, que: u32, cual: u32, valor: u32) -> Result<(), Fallo> {
    match que {
        operacion::AJUSTAR => match ajuste_de(cual, valor) {
            Some(a) => c.ajustar(local, a),
            None => Err(Fallo::no_soportado("ese ajuste")),
        },
        operacion::GANANCIA => c.fijar_ganancia(local, valor.min(u32::from(u16::MAX)) as u16),
        operacion::DESPERTAR => c.permitir_despertar(valor != 0),
        operacion::COLOR => {
            let [_, rojo, verde, azul] = valor.to_be_bytes();
            c.fijar_color(local, cual.min(u32::from(u8::MAX)) as u8, [rojo, verde, azul])
        }
        _ => Err(Fallo::no_soportado("esa orden")),
    }
}

fn guardar(a: &Archivos, datos: &[u8]) -> Result<(), String> {
    for d in ["/sistema", CARPETA] {
        match a.crear_directorio(d, 0o700) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", d, e)),
            _ => {}
        }
    }
    a.escribir_archivo(NUEVO, datos, 0o600).map_err(|e| format!("escribir {}: {}", NUEVO, e))?;
    a.vaciar_todo().map_err(|e| format!("llevar {} al medio: {}", NUEVO, e))?;
    a.renombrar(NUEVO, ARCHIVO).map_err(|e| format!("poner {}: {}", ARCHIVO, e))
}

/// El hilo que escribe: el disco puede tardar y el servicio no espera por él.
fn escritor(a: Archivos, c: Canal) -> i64 {
    loop {
        let mut datos = match c.esperar_mensaje(nv::interfaz::PLAZO_INFINITO) {
            Ok(m) => m.datos,
            Err(Error::Interrumpido) => continue,
            Err(_) => return 0,
        };
        // Solo vale lo último.
        while let Ok(m) = c.leer() {
            datos = m.datos;
        }
        if let Err(t) = guardar(&a, &datos) {
            eprintln!("entrada: los ajustes no se guardaron: {}", t);
        }
    }
}

impl Servicio {
    /// Toma la conexión con `archivos`, lee lo guardado y lo aplica. Solo la
    /// primera vez: después nadie puede cambiar dónde se guarda.
    pub fn usar_almacen(&mut self, archivos: Canal) -> Result<(), (Error, String)> {
        if self.recuerdo.escritor.is_some() {
            return Err((Error::YaExiste, String::from("los ajustes ya tienen dónde guardarse")));
        }
        let a = Archivos::nuevo(archivos);
        let texto = match a.leer_todo(ARCHIVO) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.es(ErrorArchivos::NoExiste) => String::new(),
            Err(e) => {
                let t = format!("los ajustes guardados no se pudieron leer y no se tocan: {}", e);
                self.fallo(t.clone());
                return Err((Error::NoSoportado, t));
            }
        };
        let fijado_antes = !self.recuerdo.config.is_empty() || !self.recuerdo.aparatos.is_empty();
        let malas = self.recuerdo.juntar(&texto);
        if malas != 0 {
            self.fallo(format!("{} líneas de {} no se entienden", malas, ARCHIVO));
        }
        let (nuestro, suyo) = Canal::crear().map_err(|e| (e, String::from("sin canal para guardar")))?;
        hilo::lanzar("entrada-ajustes", move || escritor(a, suyo)).map_err(|e| (e, String::from("sin hilo para guardar")))?;
        self.recuerdo.escritor = Some(nuestro);
        let lineas: Vec<String> = self.recuerdo.config.iter().map(|(c, v)| format!("{}={}", c, v)).collect();
        for l in lineas {
            if let Err(t) = self.config.fijar(&l) {
                self.fallo(format!("{}: {}", ARCHIVO, t));
            }
        }
        self.girar_volantes();
        self.reponer_todos();
        if fijado_antes {
            self.recuerdo.escribir();
        }
        Ok(())
    }

    /// Anota un ajuste del servicio que ya se aceptó.
    pub fn recordar_config(&mut self, linea: &str) {
        let Some((c, v)) = linea.split_once('=') else { return };
        let (c, v) = (c.trim(), v.trim());
        // Lo último dicho vale: un giro para todos olvida el de cada volante.
        let mut cambio = false;
        if c == "volante.giro" {
            let antes = self.recuerdo.aparatos.len();
            self.recuerdo.aparatos.retain(|(_, que, cual), _| (*que, *cual) != (operacion::AJUSTAR, ajuste::GIRO));
            cambio = antes != self.recuerdo.aparatos.len();
        }
        if self.recuerdo.config.get(c).map(String::as_str) != Some(v) {
            self.recuerdo.config.insert(c.to_string(), v.to_string());
            cambio = true;
        }
        if cambio {
            self.recuerdo.escribir();
        }
    }

    /// Anota lo que un aparato ya aceptó. Emparejar y desemparejar son actos,
    /// no ajustes: el receptor los guarda él.
    pub fn recordar_de_aparato(&mut self, id: u32, que: u32, cual: u32, valor: u32) {
        if que == operacion::AJUSTAR && [ajuste::EMPAREJAR, ajuste::DESEMPAREJAR].contains(&cual) {
            return;
        }
        let Some(a) = self.aparatos.iter().find(|a| a.id == id) else { return };
        let k = (clave(&a.info), que, cual);
        if self.recuerdo.aparatos.get(&k) == Some(&valor) {
            return;
        }
        if !self.recuerdo.aparatos.contains_key(&k) && self.recuerdo.aparatos.len() >= MAX_GUARDADOS {
            self.fallo(format!("ya hay {} ajustes guardados: el nuevo dura hasta apagar", MAX_GUARDADOS));
            return;
        }
        self.recuerdo.aparatos.insert(k, valor);
        self.recuerdo.escribir();
    }

    /// Le pone a un aparato lo que tiene guardado.
    pub fn reponer(&mut self, id: u32) {
        let Some(a) = self.aparatos.iter().find(|a| a.id == id) else { return };
        let suyo = clave(&a.info);
        let guardados: Vec<(u32, u32, u32)> = self
            .recuerdo
            .aparatos
            .iter()
            .filter(|((aparato, _, _), _)| *aparato == suyo)
            .map(|((_, que, cual), valor)| (*que, *cual, *valor))
            .collect();
        for (que, cual, valor) in guardados {
            let Some((c, local)) = self.controlador_de(id) else { return };
            if let Err(f) = cumplir(&mut ***c, local, que, cual, valor) {
                self.fallo(format!("aparato {}: no tomó su ajuste guardado: {}", id, f));
            }
        }
    }

    pub fn reponer_todos(&mut self) {
        let ids: Vec<u32> = self.aparatos.iter().map(|a| a.id).collect();
        for id in ids {
            self.reponer(id);
        }
    }
}
