//! Los programas de X11: la personalidad escucha donde escucharía un servidor
//! de X y, con la primera conexión, arranca el Xwayland de la distribución como
//! cliente del servidor de Wayland. Su gestor de ventanas está en `gestor`.

mod cable;
mod gestor;
mod seleccion;
mod xim;

pub use xim::NOMBRE as METODO_DE_ENTRADA;

use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use entorno::ventanas::Suceso;
use nv::eprintln;

use biblioteca as nv;

use super::servidor::{Cliente, Servidor};
use super::tubos::{Escritura, Recibido};
use crate::archivo::{Abierto, o};
use crate::espera::{Avisable, ev};
use crate::mundo::{self, Mundo};
use crate::proceso::{Proceso, Situacion, TABLA};
use crate::procesos::nacer::{self, Primero};
use crate::red::{self, Escucha};
use crate::senales::{Info, num};
use crate::sistema::{Limites, identidad, limite};

use gestor::Gestor;

const PROGRAMA: &str = "/usr/bin/Xwayland";
/// Números de pantalla que se prueban.
const PANTALLAS: u32 = 32;

/// La distribución trae Xwayland.
pub fn disponible(mundo: &Mundo) -> bool {
    crate::aplicaciones::resolver(&mundo.raiz, PROGRAMA).is_some()
}

/// Los sockets de `DISPLAY=:numero`, que viven lo que el servidor: Xwayland
/// recibe los mismos cada vez que arranca.
pub struct Escuchas {
    pub numero: u32,
    mundo: String,
    /// El de la ruta y el abstracto, con el descriptor que se le da a Xwayland.
    sockets: [(Escucha, Arc<Abierto>); 2],
}

/// Escucha en el primer número de pantalla libre.
pub fn abrir(mundo: &Mundo) -> Option<Escuchas> {
    for numero in 0..PANTALLAS {
        let ruta = format!("/tmp/.X11-unix/X{}", numero);
        let Ok(con_ruta) = red::escuchar_interno(mundo, ruta.as_bytes()) else { continue };
        let Ok(abstracta) = red::unix::escuchar_abstracto(mundo, ruta.as_bytes()) else { continue };
        let sockets = [con_ruta, abstracta].map(|e| {
            let a = e.abierto();
            (e, a)
        });
        // El candado dice de quién es: la personalidad, que es el proceso 1.
        mundo::superponer_texto(mundo, &format!("/tmp/.X{}-lock", numero), format!("{:>10}\n", 1));
        return Some(Escuchas { numero, mundo: mundo.nombre.clone(), sockets });
    }
    eprintln!("linux: x11: no hay ningún número de pantalla libre");
    None
}

/// El Xwayland que corre.
struct Marcha {
    proceso: Arc<Proceso>,
    /// Lo anotado en `proceso.cambio`.
    vigia: u64,
    /// Lo que escribe en `-displayfd` cuando está listo.
    listo: Arc<Recibido>,
    gestor: Gestor,
}

pub struct X11 {
    escuchas: Escuchas,
    /// Lo anotado en las colas de los dos sockets.
    anotadas: Option<[u64; 2]>,
    marcha: Option<Marcha>,
}

impl X11 {
    pub fn nuevo(escuchas: Escuchas) -> X11 {
        X11 { escuchas, anotadas: None, marcha: None }
    }

    fn hay_conexion(&self) -> bool {
        self.escuchas.sockets.iter().any(|s| s.0.hay_pendientes())
    }

    /// Cierra lo que espera: si Xwayland no puede arrancar, que no se quede
    /// colgado ni lo vuelva a arrancar sin parar.
    fn despedir(&mut self) {
        for (e, _) in &self.escuchas.sockets {
            while e.aceptar().is_some() {}
        }
    }

    fn arrancar(&mut self, s: &mut Servidor) {
        match self.lanzar(s) {
            Ok(m) => self.marcha = Some(m),
            Err(texto) => {
                eprintln!("linux: x11: no se pudo arrancar Xwayland: {}", texto);
                self.despedir();
            }
        }
    }

    fn lanzar(&mut self, s: &mut Servidor) -> Result<Marcha, String> {
        let mundo = mundo::obtener(&self.escuchas.mundo).map_err(|e| format!("la distribución no está: {}", e.nombre()))?;
        let par = || red::unix::par_interno().map_err(|e| format!("no se pudo crear un socket: {}", e.nombre()));
        let (wayland, suyo_wayland) = par()?;
        let (conexion, suyo_gestor) = par()?;
        let listo = Recibido::nuevo(s.timbre.clone());
        let aviso = Abierto::nuevo(Arc::new(Escritura(listo.clone())), o::SOLO_ESCRIBIR, None);

        let descriptores = crate::servicio::descriptores(None).map_err(|e| format!("sin descriptores: {}", e.nombre()))?;
        let tope = Limites::default().0[limite::DESCRIPTORES].0;
        let poner = |a: Arc<Abierto>| {
            descriptores.poner(a, false, 3, tope).map_err(|e| format!("sin descriptores: {}", e.nombre()))
        };
        let ruta = poner(self.escuchas.sockets[0].1.clone())?;
        let abstracto = poner(self.escuchas.sockets[1].1.clone())?;
        let gestor_fd = poner(suyo_gestor)?;
        let aviso_fd = poner(aviso)?;
        let wayland_fd = poner(suyo_wayland)?;

        let pantalla = format!(":{}", self.escuchas.numero);
        let numeros = [ruta, abstracto, gestor_fd, aviso_fd].map(|n| format!("{}", n));
        // Sin `-auth`: deja entrar a las conexiones locales, que son las de la
        // persona. Sin aceleración, `-shm`.
        let argumentos: Vec<Vec<u8>> = [
            "Xwayland", &pantalla, "-rootless", "-shm", "-listenfd", &numeros[0], "-listenfd", &numeros[1], "-wm",
            &numeros[2], "-displayfd", &numeros[3],
        ]
        .iter()
        .map(|a| a.as_bytes().to_vec())
        .collect();
        let uid = crate::contexto::contexto().persona.uid;
        let entorno = [
            String::from("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
            format!("XDG_RUNTIME_DIR=/run/user/{}", uid),
            format!("LANG={}", mundo.idioma),
            String::from("LIBGL_ALWAYS_SOFTWARE=1"),
            format!("WAYLAND_SOCKET={}", wayland_fd),
        ];
        let proceso = nacer::primero(Primero {
            mundo: mundo.clone(),
            credenciales: identidad::de_la_persona(),
            descriptores,
            terminal: None,
            programa: PROGRAMA.as_bytes().to_vec(),
            directorio: b"/".to_vec(),
            argumentos,
            entorno: entorno.into_iter().map(String::into_bytes).collect(),
        })
        .map_err(|(e, texto)| format!("{} ({})", texto, e.nombre()))?;

        let fuerte: Arc<dyn Avisable> = s.timbre.clone();
        let vigia = proceso.cambio.anotar(ev::TODOS, Arc::downgrade(&fuerte));
        let cliente = s.adoptar(wayland, proceso.pid);
        let gestor = Gestor::nuevo(conexion, cliente, s.avisable());
        Ok(Marcha { proceso, vigia, listo, gestor })
    }

    /// Xwayland terminó (o rompió el protocolo): se olvida todo lo suyo.
    fn soltar(&mut self, s: &mut Servidor, m: Marcha) {
        m.proceso.cambio.quitar(m.vigia);
        if TABLA.proceso(m.proceso.pid).is_some_and(|q| Arc::ptr_eq(&q, &m.proceso)) && m.proceso.es_zombi() {
            TABLA.quitar(m.proceso.pid);
        }
        let cliente = m.gestor.cliente;
        m.gestor.cerrar();
        s.con_cliente(cliente, |_, c| c.muerto = true);
        s.olvidar_seleccion_de_x();
        // Nunca llegó a estar listo: relanzarlo para quien ya esperaba daría
        // lo mismo.
        if m.listo.datos.tomar().is_empty() {
            self.despedir();
        }
    }

    /// `true` si quedó algo por leer.
    fn atender(&mut self, s: &mut Servidor) -> bool {
        if self.anotadas.is_none() {
            let avisable: Weak<dyn Avisable> = s.avisable();
            self.anotadas = Some([0, 1].map(|i| self.escuchas.sockets[i].0.cola().anotar(ev::LECTURA, avisable.clone())));
        }
        if let Some(mut m) = self.marcha.take() {
            let situacion = *m.proceso.situacion.tomar();
            if let Situacion::Zombi(estado) = situacion {
                if estado != 0 {
                    eprintln!("linux: x11: Xwayland terminó con estado {:#x}", estado);
                }
                self.soltar(s, m);
            } else {
                match m.gestor.atender(s) {
                    Ok(queda) => {
                        self.marcha = Some(m);
                        return queda;
                    }
                    Err(que) => {
                        eprintln!("linux: x11: {}: se termina Xwayland", que);
                        // Si ya había terminado, no hay a quién.
                        let _ = crate::senales::a_proceso(&m.proceso, Info::del_sistema(num::KILL));
                        // Se suelta cuando haya terminado; hasta entonces el
                        // gestor ya no lee.
                        m.gestor.romper();
                        self.marcha = Some(m);
                        return false;
                    }
                }
            }
        }
        if self.marcha.is_none() && self.hay_conexion() {
            self.arrancar(s);
            return self.marcha.is_some();
        }
        false
    }
}

impl Servidor {
    /// Lo de X en cada vuelta del servidor.
    pub fn atender_x11(&mut self) -> bool {
        if self.x11.is_none() {
            let llegadas = self.llegada_x11.tomar().take();
            self.x11 = llegadas.map(X11::nuevo);
        }
        let Some(mut x) = self.x11.take() else { return false };
        let queda = x.atender(self);
        self.x11 = Some(x);
        queda
    }

    /// El cliente de Wayland que es Xwayland.
    pub fn es_xwayland(&self, cliente: u64) -> bool {
        self.x11.as_ref().and_then(|x| x.marcha.as_ref()).is_some_and(|m| m.gestor.cliente == cliente)
    }

    /// Lo que el escritorio dice de una ventana de X, además de lo común.
    /// `true` si ya quedó atendido.
    pub fn suceso_x11(&mut self, c: &mut Cliente, ventana: usize, suceso: &Suceso) -> bool {
        if !self.es_xwayland(c.id) {
            return false;
        }
        let Some(mut x) = self.x11.take() else { return false };
        let mut atendido = false;
        if let Some(m) = &mut x.marcha
            && let Some(v) = self.ventanas.get(ventana)
        {
            let superficie = v.superficie;
            atendido = m.gestor.suceso_del_escritorio(self, superficie, suceso);
        }
        self.x11 = Some(x);
        atendido
    }
}
