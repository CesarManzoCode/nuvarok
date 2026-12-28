//! Los servicios de VMware: hora, memoria prestada (globo), apagado, puntero
//! absoluto y mensajería, por la puerta trasera, y el socket por VMCI, el
//! aparato que toda máquina de VMware tiene y con el que se carga. Los datos, en I-084. Declaración:
//! `docs/declaraciones/ctl-buses-vmware.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod canales;
mod globo;
mod mensajes;
mod puerta;
mod puntero;
mod vmci;
mod vsock;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Vectores};
use controlador::{Avisos, Con, Contexto, Fallo, Regla};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::manija::Temporizador;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, plazo_en};

use canales::{AVISO_CAMBIO, Compartido};
use globo::Prestada;
use mensajes::{Canal, TCLO};
use vsock::{Enchufe, PUERTO, Puerto};

controlador::modulo! {
    nombre: "ctl-buses-vmware",
    familia: Buses,
    reglas: &[Regla::pci(0x15ad, 0x0740)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_RELOJ: u32 = 0;
/// La interrupción de VMCI (el 1 es `AVISO_CAMBIO`).
const AVISO_VMCI: u32 = 2;
const PERIODO_MS: u64 = 1000;
/// Con alguien usando la mensajería: sus pedidos no esperan un segundo.
const PERIODO_MENSAJES_MS: u64 = 100;
/// Con el puntero en uso, moviéndose y quieto.
const PERIODO_PUNTERO_MS: u64 = 10;
const PERIODO_PUNTERO_QUIETO_MS: u64 = 50;
/// Mientras el anfitrión copia archivos (pedidos `f` seguidos): cada cuánto se
/// mira y cuánto dura eso desde el último.
const PERIODO_COPIA_MS: u64 = 10;
const DURA_LA_COPIA_MS: u64 = 1000;
/// Lo que se espera la respuesta a un pedido `f` antes de decir que no.
const PLAZO_RESPUESTA_MS: u64 = 3000;
/// Cada cuánto se ajusta la hora.
const HORA_CADA_MS: u64 = 60_000;
/// Los pedidos que se le pasan a quien usa la mensajería, contestando que sí.
const DE_LA_MENSAJERIA: [&[u8]; 6] =
    [b"Resolution_Set", b"DisplayTopology_Set", b"dnd.transport", b"copypaste.transport", b"Set_Option", b"f"];
/// La diferencia desde la que se cambia la hora de pared.
const UMBRAL_DE_HORA_NS: u64 = 1_000_000_000;
/// Lo que se le dice al anfitrión al abrir: que la versión la maneja el propio
/// sistema y que se puede apagar y reiniciar por aquí.
const PRESENTACION: [&[u8]; 3] = [
    b"tools.set.version 2147483647\0",
    b"tools.capability.statechange ",
    b"tools.capability.softpowerop_retry ",
];

struct Modulo {
    /// Se guardan para que el temporizador siga observado.
    _avisos: Avisos,
    reloj: Temporizador,
    /// El canal por el que el anfitrión pide cosas.
    pedidos: Option<Canal>,
    /// La respuesta al último pedido, que va antes de recoger el siguiente.
    respuesta: Vec<u8>,
    /// Cuánto lleva esperando respuesta un pedido `f`.
    esperando: Option<u64>,
    /// Lo que queda de ritmo rápido por una copia en curso.
    copiando_ms: u64,
    globo: Option<Prestada>,
    compartido: Arc<Mutex<Compartido>>,
    socket: Option<Socket>,
    periodo_ms: u64,
    /// Lo que falta para las tareas de cada segundo y de cada minuto.
    sin_segundo: u64,
    sin_hora: u64,
    puntero_movido: bool,
    suspendido: bool,
    diario: Diario,
}

/// El socket sobre VMCI, que necesita el aparato.
struct Socket {
    enchufe: Arc<Mutex<Enchufe>>,
    vectores: Vectores,
    ofrecido: bool,
    /// Mientras viva, los puertos y la memoria del aparato siguen siendo de aquí.
    _aparato: nv::Aparato,
}

impl Socket {
    fn abrir(aparato: nv::Aparato, avisos: &Avisos) -> Result<Socket, Fallo> {
        aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        // Con páginas de 32 bits, VMCI direcciona 44.
        let dma = Dma::nuevo(&aparato, 44)?;
        let registros = vmci::Vmci::nuevo(&aparato)?;
        let vectores = Vectores::pedir(&aparato, avisos, AVISO_VMCI, 1, 1)?;
        let enchufe = Arc::new(Mutex::new(Enchufe::nuevo(registros, dma)?));
        Ok(Socket { enchufe, vectores, ofrecido: false, _aparato: aparato })
    }
}

fn presentarse(diario: &mut Diario) {
    for mensaje in PRESENTACION {
        if let Err(f) = mensajes::pedir(mensaje) {
            diario.anotar(format!("{}", f));
        }
    }
}

fn ajustar_hora() -> Result<bool, Fallo> {
    nv::anfitrion::fijar_hora(puerta::hora()?, UMBRAL_DE_HORA_NS).con("Anfitrion (hora)")
}

/// El pedido de apagar o reiniciar: se confirma y se pide a quien decide la
/// energía.
fn cambiar_de_estado(reiniciar: bool) -> Result<(), Fallo> {
    // 1 apagar y 2 reiniciar en la numeración de VMware.
    let numero = if reiniciar { 2 } else { 1 };
    mensajes::pedir(format!("tools.os.statechange.status 1 {}\0", numero).as_bytes())?;
    nv::anfitrion::pedir_apagado(reiniciar).con("Anfitrion (apagado)")
}

impl Modulo {
    fn armar_reloj(&mut self) {
        let c = self.compartido.tomar();
        self.periodo_ms = match (c.raton_activo, c.hay_quien()) {
            (true, _) if self.puntero_movido => PERIODO_PUNTERO_MS,
            (true, _) => PERIODO_PUNTERO_QUIETO_MS,
            (false, true) => PERIODO_MENSAJES_MS,
            _ => PERIODO_MS,
        };
        if self.copiando_ms > 0 {
            self.periodo_ms = self.periodo_ms.min(PERIODO_COPIA_MS);
        }
        drop(c);
        if let Err(e) = self.reloj.armar(plazo_en(Duracion::desde_ms(self.periodo_ms)), self.periodo_ms * 100_000) {
            self.diario.avisar(format!("TemporizadorArmar: {} ({:?})", e.nombre(), e));
        }
    }

    /// Lo que pide el anfitrión y lo que se le contesta; `None` si la respuesta
    /// la dará después quien usa la mensajería.
    fn contestar(&mut self, pedido: &[u8]) -> Option<&'static str> {
        let nombre = pedido.split(|&b| b == b' ' || b == 0).next().unwrap_or_default();
        if nombre == b"f" && self.compartido.tomar().hay_quien() {
            self.compartido.tomar().respuesta = None;
            self.esperando = Some(0);
            self.copiando_ms = DURA_LA_COPIA_MS;
            self.pasar(pedido);
            return None;
        }
        Some(match nombre {
            b"reset" => "OK ATR toolbox",
            b"ping" => "OK ",
            b"Capabilities_Register" => {
                presentarse(&mut self.diario);
                // Quien usa la mensajería anuncia también lo suyo.
                self.pasar(pedido);
                "OK "
            }
            b"OS_Halt" | b"OS_Reboot" => match cambiar_de_estado(nombre == b"OS_Reboot") {
                Ok(()) => "OK ",
                Err(f) => {
                    self.diario.avisar(format!("{}", f));
                    "ERROR "
                }
            },
            _ if DE_LA_MENSAJERIA.contains(&nombre) && self.compartido.tomar().hay_quien() => {
                self.pasar(pedido);
                "OK "
            }
            _ => "ERROR Unknown command",
        })
    }

    fn pasar(&mut self, pedido: &[u8]) {
        if let Err(f) = self.compartido.tomar().entregar(pedido.to_vec()) {
            self.diario.avisar(format!("mensajería: {}", f));
        }
    }

    fn atender_pedidos(&mut self) -> Result<(), Fallo> {
        if self.pedidos.is_none() {
            self.pedidos = Some(Canal::abrir(TCLO)?);
            self.respuesta.clear();
            self.esperando = None;
        }
        if let Some(lleva) = self.esperando {
            let dada = self.compartido.tomar().respuesta.take();
            match dada {
                Some(r) => {
                    self.respuesta = b"OK ".to_vec();
                    self.respuesta.extend_from_slice(&r);
                }
                None if lleva < PLAZO_RESPUESTA_MS => return Ok(()),
                None => {
                    self.diario.avisar(String::from("nadie contestó un pedido de copia del anfitrión"));
                    self.respuesta = b"ERROR ".to_vec();
                }
            }
            self.esperando = None;
        }
        let Some(canal) = &self.pedidos else {
            return Ok(());
        };
        canal.mandar(&self.respuesta)?;
        let llegado = canal.recibir()?;
        self.respuesta = match llegado {
            Some(p) => self.contestar(&p).map_or_else(Vec::new, |r| r.as_bytes().to_vec()),
            None => Vec::new(),
        };
        Ok(())
    }

    fn vuelta(&mut self) {
        let movido = self.compartido.tomar().leer_raton();
        match movido {
            Ok(m) => self.puntero_movido = m,
            Err(f) => self.diario.avisar(format!("puntero: {}", f)),
        }
        self.sin_segundo += self.periodo_ms;
        self.sin_hora += self.periodo_ms;
        self.copiando_ms = self.copiando_ms.saturating_sub(self.periodo_ms);
        self.esperando = self.esperando.map(|t| t + self.periodo_ms);
        let segundo = self.sin_segundo >= PERIODO_MS;
        // Los pedidos del anfitrión, cada segundo o más seguido si alguien los usa.
        // El candado se suelta aquí: contestar lo vuelve a tomar.
        let hay_quien = self.compartido.tomar().hay_quien();
        if (segundo || self.copiando_ms > 0 || hay_quien && self.sin_segundo % PERIODO_MENSAJES_MS < self.periodo_ms)
            && let Err(f) = self.atender_pedidos()
        {
            // El canal se pierde al migrar o suspender la máquina: otro.
            self.pedidos = None;
            self.diario.anotar(format!("canal de pedidos: {}", f));
        }
        if segundo {
            self.sin_segundo = 0;
            if let Some(g) = &mut self.globo
                && let Err(f) = g.vuelta()
            {
                self.diario.avisar(format!("globo: {}", f));
            }
        }
        if self.sin_hora >= HORA_CADA_MS {
            self.sin_hora = 0;
            if let Err(f) = ajustar_hora() {
                self.diario.avisar(format!("hora: {}", f));
            }
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!(
            "servicios de VMware: {} páginas prestadas, pedidos del anfitrión {}",
            self.globo.as_ref().map_or(0, Prestada::paginas),
            if self.pedidos.is_some() { "abiertos" } else { "cerrados" },
        ) + &self.socket.as_ref().map_or_else(String::new, |s| format!("; {}", s.enchufe.tomar().describir()))
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        self.suspendido = true;
        self.reloj.cancelar().ok();
        self.pedidos = None;
        if let Some(s) = &self.socket
            && let Err(f) = s.enchufe.tomar().detener()
        {
            self.diario.avisar(format!("socket: {}", f));
        }
        alloc::vec![String::from("servicios de VMware quietos")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        let mut notas = Vec::new();
        if let Some(g) = &mut self.globo {
            g.empezar()?;
        }
        if let Err(f) = ajustar_hora() {
            notas.push(format!("hora: {}", f));
        }
        presentarse(&mut self.diario);
        if let Some(s) = &self.socket
            && let Err(f) = s.enchufe.tomar().arrancar()
        {
            notas.push(format!("socket: {}", f));
        }
        if let Err(f) = self.compartido.tomar().despertar() {
            notas.push(format!("puntero: {}", f));
        }
        self.armar_reloj();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        let canales = canales::ofrecidos(&self.compartido);
        let mut ofrecidos: Vec<_> =
            canales.into_iter().map(|(lugar, c)| (String::from(lugar), Ofrecido::Anfitrion(c))).collect();
        if let Some(s) = &mut self.socket
            && !s.ofrecido
        {
            s.ofrecido = true;
            ofrecidos.push((format!("vsock{}", PUERTO), Ofrecido::Serie(Puerto::caja(&s.enchufe))));
        }
        ofrecidos
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if numero == AVISO_RELOJ && !self.suspendido {
            self.vuelta();
            self.armar_reloj();
        } else if numero == AVISO_VMCI && !self.suspendido {
            if let Some(s) = &self.socket {
                if let Err(f) = s.enchufe.tomar().interrupcion(s.vectores.es_linea()) {
                    self.diario.avisar(format!("socket: {}", f));
                }
                if let Err(f) = s.vectores.confirmar(0) {
                    self.diario.avisar(format!("socket: {}", f));
                }
            }
        } else if numero == AVISO_CAMBIO && !self.suspendido {
            // Con la respuesta lista, sale ya y se recoge el pedido siguiente.
            let lista = self.compartido.tomar().respuesta.is_some();
            if lista
                && self.esperando.is_some()
                && let Err(f) = self.atender_pedidos()
            {
                self.pedidos = None;
                self.diario.anotar(format!("canal de pedidos: {}", f));
            }
            self.puntero_movido = false;
            self.armar_reloj();
        }
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    if puerta::orden(puerta::VERSION)?.b != puerta::MAGIA {
        return Err(Fallo::no_soportado("la puerta trasera de VMware no contesta"));
    }
    let reloj = Temporizador::crear().con("TemporizadorCrear")?;
    avisos.observar(AVISO_RELOJ, reloj.manija(), senales::VENCIDO, modo_espera::ACTIVIDAD)?;
    if let Err(f) = ajustar_hora() {
        diario.avisar(format!("hora: {}", f));
    }
    let globo = match Prestada::nueva() {
        Ok(g) => Some(g),
        Err(f) => {
            diario.avisar(format!("sin globo de memoria: {}", f));
            None
        }
    };
    presentarse(&mut diario);
    let compartido = Arc::new(Mutex::new(Compartido::nuevo(avisos.duplicar()?)));
    let socket = match Socket::abrir(aparato, &avisos) {
        Ok(s) => Some(s),
        Err(f) => {
            diario.avisar(format!("sin socket de VMware: {}", f));
            None
        }
    };
    let mut modulo = Modulo {
        _avisos: avisos,
        reloj,
        pedidos: None,
        respuesta: Vec::new(),
        esperando: None,
        copiando_ms: 0,
        globo,
        compartido,
        socket,
        periodo_ms: PERIODO_MS,
        sin_segundo: 0,
        sin_hora: 0,
        puntero_movido: false,
        suspendido: false,
        diario,
    };
    modulo.armar_reloj();
    Ok(Box::new(modulo))
}
