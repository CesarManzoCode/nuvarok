//! Cumple las teclas especiales que tocan la máquina: volumen, micrófono,
//! brillo, luz del teclado, monitores y modo avión, y enciende los LED. En su hilo: un servicio que tarde no detiene la consola.
//! Lo que dura se deja en la configuración, que es quien lo aplica y recuerda.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::{Escritor, Lector};
use controlador::familias::entrada::{clase, luz};
use controlador::familias::plataforma::{Clase, Lectura, Orden, Perfil};
use entorno::configuracion::Configuracion;
use entorno::pantallas::{self, CLAVE_MONITORES, Preferencia, monitor};
use video::protocolo::varias::es;
use nv::interfaz::PLAZO_INFINITO;
use nv::{Canal, println};
use teclado::Accion;

use crate::base::{self, Base};
use crate::monitores;
use crate::plataforma_teclas::{Compartido, Equipo};

const VOLUMEN: u32 = 1;
const SILENCIO: u32 = 2;
const MICROFONO: u32 = 3;
const BRILLO: u32 = 4;
const AVION: u32 = 5;
const LUZ_TECLADO: u32 = 6;
const PANTALLA: u32 = 7;
const LUCES: u32 = 8;
const APAGAR_PANTALLA: u32 = 9;
const PANEL_TACTIL: u32 = 10;
const CAMARA: u32 = 11;
const PERFIL: u32 = 12;

fn codigo(a: &Accion) -> Option<(u32, i32)> {
    Some(match a {
        Accion::Volumen(n) => (VOLUMEN, *n),
        Accion::Silencio => (SILENCIO, 0),
        Accion::Microfono => (MICROFONO, 0),
        Accion::Brillo(n) => (BRILLO, *n),
        Accion::Avion => (AVION, 0),
        Accion::LuzTeclado(n) => (LUZ_TECLADO, *n),
        Accion::Pantalla => (PANTALLA, 0),
        Accion::ApagarPantalla => (APAGAR_PANTALLA, 0),
        Accion::PanelTactil => (PANEL_TACTIL, 0),
        Accion::Camara => (CAMARA, 0),
        Accion::Perfil => (PERFIL, 0),
        _ => return None,
    })
}

struct Ejecutor {
    configuracion: Configuracion,
    sonido: Option<sonido::Cliente>,
    /// El volumen que tenía cada entrada antes de callar el micrófono.
    microfonos: Vec<(u32, u32)>,
    video: Option<video::cliente::Cliente>,
    entrada: Option<::entrada::Cliente>,
    usb: Option<usb::Cliente>,
    equipo: Compartido,
    /// El brillo que tenía cada panel antes de apagarlo: (gráfica, conector,
    /// valor) y el del firmware (parte, valor).
    apagada: Option<(Vec<(u32, u32, u16)>, Option<(u32, u32)>)>,
    panel_apagado: bool,
    /// Lo que decía `camara.permiso` antes de negarla con la tecla.
    camara_antes: Option<String>,
}

const RADIOS: [&str; 3] = ["wifi.encendido", "bluetooth.encendido", "modem.encendido"];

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
            println!("sistema: micrófono callado");
        } else {
            for (id, v) in core::mem::take(&mut self.microfonos) {
                s.volumen_entrada(id, v).map_err(fallo)?;
            }
            println!("sistema: micrófono abierto");
        }
        Ok(())
    }

    fn equipo(&self) -> Option<alloc::sync::Arc<Equipo>> {
        self.equipo.tomar().clone()
    }

    /// Sube o baja (o, con 0, apaga y enciende) la primera parte de esa clase.
    /// `false` si no hay ninguna.
    fn parte_de_brillo(&self, cual: Clase, n: i32) -> Result<bool, String> {
        let Some(e) = self.equipo() else { return Ok(false) };
        let partes = e.plataforma.listar().map_err(|f| f.to_string())?;
        let Some(p) = partes.iter().find(|p| p.clase == cual) else { return Ok(false) };
        let Lectura::Brillo(b) = e.plataforma.leer(p.id).map_err(|f| f.to_string())? else { return Ok(false) };
        let nuevo = match n {
            0 if b.actual == 0 => b.niveles.iter().copied().max(),
            0 => b.niveles.iter().copied().min(),
            _ => b.paso(n > 0),
        };
        let Some(nuevo) = nuevo else { return Ok(false) };
        e.plataforma.ordenar(p.id, &Orden::Brillo(nuevo)).map_err(|f| f.to_string())?;
        Ok(true)
    }

    /// El brillo de la gráfica si el panel lo tiene; si no, el del firmware; y si
    /// tampoco, el de `pantalla.brillo`, que se pone por programa.
    fn brillo(&mut self, paso: i32) -> Result<(), String> {
        let con_brillo: Vec<(u32, u32)> = self
            .video
            .as_ref()
            .and_then(|v| v.pantallas().ok())
            .map(|p| p.iter().filter(|p| p.es(es::CON_BRILLO)).map(|p| (p.grafica, p.conector)).collect())
            .unwrap_or_default();
        if con_brillo.is_empty() && self.parte_de_brillo(Clase::BrilloPantalla, paso)? {
            return Ok(());
        }
        self.cambiar("pantalla.brillo", paso, 10, 100)?;
        if let Some(v) = &self.video {
            let pct = self.configuracion.entero("pantalla.brillo").map_err(|f| f.to_string())?.clamp(1, 100);
            let valor = u16::try_from(pct.saturating_mul(65_535) / 100).unwrap_or(u16::MAX);
            for (g, c) in con_brillo {
                v.fijar_brillo(g, c, valor).map_err(|f| format!("brillo: {}", f.texto))?;
            }
        }
        Ok(())
    }

    /// Lo guarda en `radios.avion`; `modo_avion` hace que los radios le sigan.
    fn avion(&mut self) -> Result<(), String> {
        let entra = !self.configuracion.si("radios.avion").map_err(|f| f.to_string())?;
        let fijar = |clave: &str, valor: &str| self.configuracion.fijar(clave, valor, None).map_err(|f| f.to_string());
        if entra {
            let mut antes = Vec::new();
            for clave in RADIOS {
                let v = self.configuracion.leer(clave).map_err(|f| f.to_string())?;
                antes.push(format!("{clave}={v}"));
            }
            fijar("radios.avion_antes", &antes.join(","))?;
            fijar("radios.avion", "si")?;
            for clave in RADIOS {
                fijar(clave, "no")?;
            }
        } else {
            let antes = self.configuracion.leer("radios.avion_antes").map_err(|f| f.to_string())?;
            fijar("radios.avion", "no")?;
            for clave in RADIOS {
                let v = antes.split(',').filter_map(|p| p.split_once('=')).find(|p| p.0 == clave).map_or("si", |p| p.1);
                // «como_quedo» no encendería lo que se apagó al entrar.
                fijar(clave, if v == "como_quedo" { "si" } else { v })?;
            }
        }
        println!("sistema: modo avión {}", if entra { "puesto" } else { "quitado" });
        Ok(())
    }

    /// Con un panel y monitores aparte: todos, solo los de fuera, solo el panel.
    /// Sin panel o sin otros: todos y después cada uno solo.
    fn pantalla(&mut self) -> Result<(), String> {
        let v = self.video.as_ref().ok_or_else(|| String::from("no hay servicio de vídeo"))?;
        let equipo = monitores::equipo(v).map_err(|f| f.texto)?;
        let hay: Vec<(String, bool)> = equipo
            .monitores
            .iter()
            .filter(|m| m.es & monitor::CONECTADO != 0)
            .map(|m| (equipo.nombre_para_configurar(m), m.es & monitor::INTERNO != 0))
            .collect();
        if hay.len() < 2 {
            return Err(String::from("solo hay un monitor"));
        }
        let todos: Vec<bool> = hay.iter().map(|_| true).collect();
        let mut estados = alloc::vec![todos];
        if hay.iter().any(|m| m.1) && hay.iter().any(|m| !m.1) {
            estados.push(hay.iter().map(|m| !m.1).collect());
            estados.push(hay.iter().map(|m| m.1).collect());
        } else {
            estados.extend((0..hay.len()).map(|i| (0..hay.len()).map(|j| i == j).collect()));
        }
        let texto = self.configuracion.leer(CLAVE_MONITORES).map_err(|f| f.to_string())?;
        let mut lista = pantallas::leer(&texto)?;
        let ahora: Vec<bool> = hay.iter().map(|m| !lista.iter().any(|p| p.nombre == m.0 && p.apagado)).collect();
        let i = estados.iter().position(|e| *e == ahora).map_or(0, |i| (i + 1) % estados.len());
        for (m, encendido) in hay.iter().zip(estados.get(i).into_iter().flatten()) {
            match lista.iter_mut().find(|p| p.nombre == m.0) {
                Some(p) => p.apagado = !encendido,
                None if !encendido => lista.push(Preferencia { apagado: true, ..Preferencia::nueva(&m.0) }),
                None => {}
            }
        }
        self.configuracion.fijar(CLAVE_MONITORES, &pantallas::escribir(&lista), None).map_err(|f| f.to_string())
    }

    /// Apaga la luz de los paneles o la repone.
    fn apagar_pantalla(&mut self) -> Result<(), String> {
        if let Some((de_video, del_firmware)) = self.apagada.take() {
            if let Some(v) = &self.video {
                for (g, c, valor) in de_video {
                    v.fijar_brillo(g, c, valor).map_err(|f| format!("brillo: {}", f.texto))?;
                }
            }
            if let (Some((parte, valor)), Some(e)) = (del_firmware, self.equipo()) {
                e.plataforma.ordenar(parte, &Orden::Brillo(valor)).map_err(|f| f.to_string())?;
            }
            return Ok(());
        }
        let mut de_video = Vec::new();
        if let Some(v) = &self.video {
            for p in v.pantallas().map_err(|f| format!("video: {}", f.texto))? {
                if p.es(es::CON_BRILLO) {
                    let antes = v.brillo(p.grafica, p.conector).map_err(|f| format!("brillo: {}", f.texto))?;
                    v.fijar_brillo(p.grafica, p.conector, 0).map_err(|f| format!("brillo: {}", f.texto))?;
                    de_video.push((p.grafica, p.conector, antes));
                }
            }
        }
        let mut del_firmware = None;
        if de_video.is_empty()
            && let Some(e) = self.equipo()
        {
            let partes = e.plataforma.listar().map_err(|f| f.to_string())?;
            if let Some(p) = partes.iter().find(|p| p.clase == Clase::BrilloPantalla)
                && let Lectura::Brillo(b) = e.plataforma.leer(p.id).map_err(|f| f.to_string())?
                && let Some(minimo) = b.niveles.iter().copied().min()
            {
                e.plataforma.ordenar(p.id, &Orden::Brillo(minimo)).map_err(|f| f.to_string())?;
                del_firmware = Some((p.id, b.actual));
            }
        }
        if de_video.is_empty() && del_firmware.is_none() {
            return Err(String::from("ningún panel deja apagar su luz"));
        }
        self.apagada = Some((de_video, del_firmware));
        Ok(())
    }

    fn panel_tactil(&mut self) -> Result<(), String> {
        let e = self.entrada.as_ref().ok_or_else(|| String::from("no hay servicio de entrada"))?;
        let encender = self.panel_apagado;
        let aparatos = e.listar().map_err(|e| format!("entrada: LISTAR: {}", e.nombre()))?;
        let mut alguno = false;
        for a in aparatos.iter().filter(|a| a.clase & clase::PANEL != 0) {
            e.ajustar(a.id, ::entrada::ajuste::SUPERFICIE, u16::from(encender))
                .map_err(|x| format!("panel táctil: {} ({:?})", x.nombre(), x))?;
            alguno = true;
        }
        if !alguno {
            return Err(String::from("no hay panel táctil"));
        }
        self.panel_apagado = !encender;
        println!("sistema: panel táctil {}", if encender { "encendido" } else { "apagado" });
        Ok(())
    }

    fn camara(&mut self) -> Result<(), String> {
        let ahora = self.configuracion.leer("camara.permiso").map_err(|f| f.to_string())?;
        let (nuevo, antes) = match ahora.as_str() {
            "negar" => (self.camara_antes.take().filter(|v| v != "como_quedo").unwrap_or_else(|| String::from("permitir")), None),
            _ => (String::from("negar"), Some(ahora)),
        };
        self.configuracion.fijar("camara.permiso", &nuevo, None).map_err(|f| f.to_string())?;
        self.camara_antes = antes;
        println!("sistema: cámaras: {nuevo}");
        Ok(())
    }

    /// Pasa al perfil siguiente, en el procesador y en el firmware que lo tenga.
    fn perfil(&mut self) -> Result<(), String> {
        let nuevo = match self.configuracion.leer("energia.perfil").map_err(|f| f.to_string())?.as_str() {
            "ahorro" => "equilibrado",
            "equilibrado" => "rendimiento",
            _ => "ahorro",
        };
        self.configuracion.fijar("energia.perfil", nuevo, None).map_err(|f| f.to_string())?;
        println!("sistema: perfil {nuevo}");
        let Some(e) = self.equipo() else { return Ok(()) };
        let partes = e.plataforma.listar().map_err(|f| f.to_string())?;
        let Some(p) = partes.iter().find(|p| p.clase == Clase::Perfil) else { return Ok(()) };
        let Lectura::Perfiles(hay) = e.plataforma.leer(p.id).map_err(|f| f.to_string())? else { return Ok(()) };
        let sirven: &[Perfil] = match nuevo {
            "ahorro" => &[Perfil::BajoConsumo, Perfil::Silencioso, Perfil::Fresco],
            "rendimiento" => &[Perfil::Rendimiento, Perfil::EquilibradoRendimiento],
            _ => &[Perfil::Equilibrado],
        };
        if let Some(suyo) = sirven.iter().find(|s| hay.disponibles.contains(s)) {
            e.plataforma.ordenar(p.id, &Orden::Perfil(*suyo)).map_err(|f| f.to_string())?;
        }
        Ok(())
    }

    /// Los LED de todos los teclados, por `entrada` o, sin ella, por `usb`.
    fn luces(&mut self, mascara: u32) -> Result<(), String> {
        let mascara = mascara & (luz::BLOQ_NUM | luz::BLOQ_MAYUS);
        if let Some(e) = &self.entrada {
            let aparatos = e.listar().map_err(|e| format!("entrada: LISTAR: {}", e.nombre()))?;
            let mut fallo = None;
            for a in aparatos.iter().filter(|a| a.clase & clase::TECLADO != 0 && a.luces != 0) {
                if let Err(e) = e.fijar_luces(a.id, mascara) {
                    fallo = Some(format!("luces: {} ({:?})", e.nombre(), e));
                }
            }
            return fallo.map_or(Ok(()), Err);
        }
        match &self.usb {
            Some(u) => u.luces(0, mascara).map_err(|e| format!("usb: LUCES: {}", e.nombre())),
            None => Ok(()),
        }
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
            BRILLO => self.brillo(n),
            AVION => self.avion(),
            LUZ_TECLADO => match self.parte_de_brillo(Clase::LuzTeclado, n)? {
                true => Ok(()),
                false => Err(String::from("esta máquina no da la luz del teclado")),
            },
            PANTALLA => self.pantalla(),
            APAGAR_PANTALLA => self.apagar_pantalla(),
            PANEL_TACTIL => self.panel_tactil(),
            CAMARA => self.camara(),
            PERFIL => self.perfil(),
            LUCES => self.luces(n as u32),
            _ => Ok(()),
        }
    }
}

/// El lado de la consola.
pub struct Teclas(Canal);

impl Teclas {
    pub fn lanzar(base: &Base, configuracion: Configuracion, equipo: Compartido) -> Result<Teclas, String> {
        let (nuestro, suyo) = base::par()?;
        let mut e = Ejecutor {
            configuracion,
            sonido: base.sonido.as_ref().and_then(|c| c.conectar().ok()),
            microfonos: Vec::new(),
            video: base.video.as_ref().and_then(|v| v.conectar().ok()),
            entrada: base.entrada.as_ref().and_then(|c| c.conectar_canal().ok()).map(::entrada::Cliente::nuevo),
            usb: base.usb.as_ref().and_then(|c| c.conectar().ok()),
            equipo,
            apagada: None,
            panel_apagado: false,
            camara_antes: None,
        };
        nv::hilo::lanzar("teclas", move || {
            while let Ok(m) = suyo.esperar_mensaje(PLAZO_INFINITO) {
                let mut l = Lector(&m.datos);
                let (Ok(que), Ok(n)) = (l.u32(), l.u32()) else { continue };
                if let Err(t) = e.hacer(que, n as i32) {
                    // Las luces siguen al estado del teclado: nadie las pidió con una tecla.
                    println!("sistema: {}{}", if que == LUCES { "" } else { "tecla especial: " }, t);
                }
            }
            0i64
        })
        .map_err(|e| format!("crear el hilo: {}", e.nombre()))?;
        Ok(Teclas(nuestro))
    }

    /// Los LED que deben quedar encendidos (`luz::*`).
    pub fn luces(&self, mascara: u32) {
        let mut e = Escritor::default();
        e.u32(LUCES).u32(mascara);
        let _ = self.0.escribir(&e.0);
    }

    /// Sin esperar: con el hilo atrasado, la pulsación de más se pierde.
    pub fn hacer(&self, a: &Accion) {
        let Some((que, n)) = codigo(a) else { return };
        let mut e = Escritor::default();
        e.u32(que).u32(n as u32);
        let _ = self.0.escribir(&e.0);
    }
}
