//! D-Bus: el bus de la máquina y el de la sesión, que en Linux arranca systemd.
//! La personalidad escucha en los dos y, con la primera conexión, arranca el
//! `dbus-daemon` de la distribución y le da el socket, como hace systemd.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use biblioteca as nv;
use nv::eprintln;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::archivo::Abierto;
use crate::contexto::contexto;
use crate::espera::{Avisable, ev};
use crate::hilo::Timbre;
use crate::mundo::{self, Mundo};
use crate::proceso::{Proceso, Situacion, TABLA};
use crate::procesos::nacer::{self, Primero};
use crate::red::{self, Escucha};
use crate::sistema::{Limites, identidad, limite};

const PROGRAMA: &str = "/usr/bin/dbus-daemon";
const DE_LA_MAQUINA: &str = "/run/dbus/system_bus_socket";
/// La configuración del bus de la máquina.
const CONFIGURACION: &str = "/run/dbus/nuvarok.conf";
/// Si dura menos, no se vuelve a arrancar para quien ya esperaba.
const DURA_POCO: Duracion = Duracion::desde_s(5);

/// Las reglas de `system.conf`, sin lo que pide root o systemd: cambiar de
/// usuario y arrancar servicios de la máquina.
const REGLAS: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>system</type>
  <auth>EXTERNAL</auth>
  <listen>systemd:</listen>
  <policy context="default">
    <allow user="*"/>
    <deny own="*"/>
    <deny send_type="method_call"/>
    <allow send_type="signal"/>
    <allow send_requested_reply="true" send_type="method_return"/>
    <allow send_requested_reply="true" send_type="error"/>
    <allow receive_type="method_call"/>
    <allow receive_type="method_return"/>
    <allow receive_type="error"/>
    <allow receive_type="signal"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Introspectable"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Properties"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Containers1"/>
    <deny send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus" send_member="UpdateActivationEnvironment"/>
    <deny send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Debug.Stats"/>
    <deny send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.systemd1.Activator"/>
  </policy>
  <policy user="root">
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Monitoring"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Debug.Stats"/>
  </policy>
  <includedir>/usr/share/dbus-1/system.d</includedir>
  <includedir>/etc/dbus-1/system.d</includedir>
  <include ignore_missing="yes">/etc/dbus-1/system-local.conf</include>
</busconfig>
"#;

struct Marcha {
    proceso: Arc<Proceso>,
    /// Lo anotado en `proceso.cambio`.
    vigia: u64,
    desde: Instante,
}

struct Bus {
    opciones: &'static [&'static str],
    escucha: Escucha,
    /// El mismo socket, para el demonio: cada uno que arranca recibe este.
    socket: Arc<Abierto>,
    marcha: Option<Marcha>,
}

/// Los de una distribución.
struct Buses {
    mundo: Weak<Mundo>,
    timbre: Arc<Timbre>,
    /// Con lo que arrancan, para los servicios que el bus lance.
    entorno: Arc<Mutex<Vec<(String, String)>>>,
}

static BUSES: Mutex<Vec<Buses>> = Mutex::new(Vec::new());

/// Escucha en los buses de `mundo`, si trae `dbus-daemon`, y devuelve la
/// variable con que los programas de la persona encuentran el de la sesión.
/// `entorno` es el de quien se lanza.
pub fn preparar(mundo: &Arc<Mundo>, entorno: &[(String, String)]) -> Option<String> {
    let de_la_sesion = format!("/run/user/{}/bus", contexto().persona.uid);
    let variable = format!("DBUS_SESSION_BUS_ADDRESS=unix:path={}", de_la_sesion);
    let mut v = BUSES.tomar();
    // El hilo de una distribución que ya no está termina al despertar.
    v.retain(|b| {
        let vive = b.mundo.strong_count() != 0;
        if !vive {
            b.timbre.tocar();
        }
        vive
    });
    if let Some(b) = v.iter().find(|b| core::ptr::eq(b.mundo.as_ptr(), Arc::as_ptr(mundo))) {
        // Quien trae pantalla sabe más que quien no.
        let trae_pantalla = |e: &[(String, String)]| e.iter().any(|x| x.0 == "WAYLAND_DISPLAY");
        let mut guardado = b.entorno.tomar();
        if trae_pantalla(entorno) || !trae_pantalla(&guardado) {
            *guardado = entorno.to_vec();
        }
        return Some(variable);
    }
    crate::aplicaciones::resolver(&mundo.raiz, PROGRAMA)?;
    let abrir = |ruta: &str, opciones: &'static [&'static str]| match red::escuchar_interno(mundo, ruta.as_bytes()) {
        Ok(escucha) => {
            let socket = escucha.abierto();
            Some(Bus { opciones, escucha, socket, marcha: None })
        }
        Err(e) => {
            eprintln!("linux: dbus: no se pudo escuchar en {}: {}", ruta, e.nombre());
            None
        }
    };
    let sesion = abrir(&de_la_sesion, &["--session", "--address=systemd:", "--nofork", "--nopidfile"])?;
    let maquina = abrir(DE_LA_MAQUINA, &["--config-file=/run/dbus/nuvarok.conf", "--nofork", "--nopidfile"]);
    mundo::superponer_texto(mundo, CONFIGURACION, String::from(REGLAS));
    let buses: Vec<Bus> = [Some(sesion), maquina].into_iter().flatten().collect();
    let timbre = Arc::new(Timbre::nuevo());
    let compartido = Arc::new(Mutex::new(entorno.to_vec()));
    let (suyo, su_timbre, su_entorno) = (Arc::downgrade(mundo), timbre.clone(), compartido.clone());
    let hilo = nv::hilo::crear(
        "dbus",
        256 * 1024,
        Box::new(move || {
            correr(buses, &suyo, &su_timbre, &su_entorno);
            0
        }),
    );
    match hilo {
        Ok(h) => h.desprender(),
        Err(e) => {
            eprintln!("linux: dbus: no se pudo crear el hilo: {}", e.nombre());
            return None;
        }
    }
    v.push(Buses { mundo: Arc::downgrade(mundo), timbre, entorno: compartido });
    Some(variable)
}

fn correr(mut buses: Vec<Bus>, mundo: &Weak<Mundo>, timbre: &Arc<Timbre>, entorno: &Mutex<Vec<(String, String)>>) {
    let fuerte: Arc<dyn Avisable> = timbre.clone();
    let avisable = Arc::downgrade(&fuerte);
    for b in &buses {
        b.escucha.cola().anotar(ev::LECTURA, avisable.clone());
    }
    loop {
        // Se limpia antes de mirar: lo que llegue después vuelve a tocarlo.
        timbre.limpiar();
        let Some(m) = mundo.upgrade() else { return };
        for b in &mut buses {
            b.atender(&m, &avisable, entorno);
        }
        drop(m);
        timbre.dormir(None);
    }
}

impl Bus {
    fn atender(&mut self, mundo: &Arc<Mundo>, avisable: &Weak<dyn Avisable>, entorno: &Mutex<Vec<(String, String)>>) {
        if let Some(m) = &self.marcha {
            let Situacion::Zombi(estado) = *m.proceso.situacion.tomar() else { return };
            m.proceso.cambio.quitar(m.vigia);
            if TABLA.proceso(m.proceso.pid).is_some_and(|q| Arc::ptr_eq(&q, &m.proceso)) {
                TABLA.quitar(m.proceso.pid);
            }
            if estado != 0 {
                eprintln!("linux: dbus: {} {} terminó con estado {:#x}", PROGRAMA, self.opciones[0], estado);
            }
            // Arrancarlo otra vez para los mismos daría lo mismo.
            if m.desde.transcurrido() < DURA_POCO {
                self.despedir();
            }
            self.marcha = None;
        }
        if !self.escucha.hay_pendientes() {
            return;
        }
        let entorno = entorno.tomar().clone();
        match self.lanzar(mundo, &entorno) {
            Ok(proceso) => {
                let vigia = proceso.cambio.anotar(ev::TODOS, avisable.clone());
                // Pudo terminar antes de anotarse: se vuelve a mirar.
                if proceso.es_zombi()
                    && let Some(a) = avisable.upgrade()
                {
                    a.avisar(ev::TODOS);
                }
                self.marcha = Some(Marcha { proceso, vigia, desde: Instante::ahora() });
                if self.opciones[0] == "--session" {
                    crate::avisos::conectar(&self.escucha, mundo);
                }
            }
            Err(texto) => {
                eprintln!("linux: dbus: no se pudo arrancar {} {}: {}", PROGRAMA, self.opciones[0], texto);
                self.despedir();
            }
        }
    }

    /// Cierra a quien espera, para que no se quede colgado.
    fn despedir(&self) {
        while self.escucha.aceptar().is_some() {}
    }

    fn lanzar(&self, mundo: &Arc<Mundo>, entorno: &[(String, String)]) -> Result<Arc<Proceso>, String> {
        let descriptores = crate::servicio::descriptores(None).map_err(|e| format!("sin descriptores: {}", e.nombre()))?;
        let tope = Limites::default().0[limite::DESCRIPTORES].0;
        // El 3, que es donde se busca.
        descriptores.poner(self.socket.clone(), false, 3, tope).map_err(|e| format!("sin descriptores: {}", e.nombre()))?;
        // `LISTEN_PID` tiene que ser el suyo, y `exec` conserva el del intérprete.
        let guion = ["sh", "-c", "export LISTEN_PID=$$; exec \"$0\" \"$@\"", PROGRAMA];
        let mut variables: Vec<Vec<u8>> = entorno
            .iter()
            .filter(|(n, _)| !n.starts_with("LISTEN_") && n != "PWD")
            .map(|(n, v)| format!("{}={}", n, v).into_bytes())
            .collect();
        variables.push(b"LISTEN_FDS=1".to_vec());
        nacer::primero(Primero {
            mundo: mundo.clone(),
            credenciales: identidad::de_la_persona(),
            descriptores,
            terminal: None,
            programa: b"/bin/sh".to_vec(),
            directorio: b"/".to_vec(),
            argumentos: guion.iter().chain(self.opciones).map(|a| a.as_bytes().to_vec()).collect(),
            entorno: variables,
        })
        .map_err(|(e, texto)| format!("{} ({})", texto, e.nombre()))
    }
}
