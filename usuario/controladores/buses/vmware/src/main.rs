//! Los servicios de VMware: hora, memoria prestada (globo) y apagado, por la
//! puerta trasera. Se carga con el aparato VMCI, que toda máquina de VMware
//! tiene. Los datos, en I-084. Declaración:
//! `docs/declaraciones/ctl-buses-vmware.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod globo;
mod mensajes;
mod puerta;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Con, Contexto, Fallo, Regla};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::manija::Temporizador;
use nv::tiempo::{Duracion, plazo_en};

use globo::Prestada;
use mensajes::{Canal, TCLO};

controlador::modulo! {
    nombre: "ctl-buses-vmware",
    familia: Buses,
    reglas: &[Regla::pci(0x15ad, 0x0740)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_RELOJ: u32 = 0;
const PERIODO_S: u64 = 1;
/// Cada cuántas vueltas se ajusta la hora.
const VUELTAS_POR_HORA: u32 = 60;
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
    globo: Option<Prestada>,
    vueltas: u32,
    suspendido: bool,
    diario: Diario,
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
        if let Err(e) = self.reloj.armar(plazo_en(Duracion::desde_s(PERIODO_S)), 100_000_000) {
            self.diario.avisar(format!("TemporizadorArmar: {} ({:?})", e.nombre(), e));
        }
    }

    /// Lo que pide el anfitrión y lo que se le contesta.
    fn contestar(&mut self, pedido: &[u8]) -> &'static str {
        let nombre = pedido.split(|&b| b == b' ' || b == 0).next().unwrap_or_default();
        match nombre {
            b"reset" => "OK ATR toolbox",
            b"ping" => "OK ",
            b"Capabilities_Register" => {
                presentarse(&mut self.diario);
                "OK "
            }
            b"OS_Halt" | b"OS_Reboot" => match cambiar_de_estado(nombre == b"OS_Reboot") {
                Ok(()) => "OK ",
                Err(f) => {
                    self.diario.avisar(format!("{}", f));
                    "ERROR "
                }
            },
            _ => "ERROR Unknown command",
        }
    }

    fn atender_pedidos(&mut self) -> Result<(), Fallo> {
        if self.pedidos.is_none() {
            self.pedidos = Some(Canal::abrir(TCLO)?);
            self.respuesta.clear();
        }
        let Some(canal) = &self.pedidos else {
            return Ok(());
        };
        canal.mandar(&self.respuesta)?;
        let llegado = canal.recibir()?;
        self.respuesta = match llegado {
            Some(p) => self.contestar(&p).as_bytes().to_vec(),
            None => Vec::new(),
        };
        Ok(())
    }

    fn vuelta(&mut self) {
        if let Err(f) = self.atender_pedidos() {
            // El canal se pierde al migrar o suspender la máquina: otro.
            self.pedidos = None;
            self.diario.anotar(format!("canal de pedidos: {}", f));
        }
        if let Some(g) = &mut self.globo
            && let Err(f) = g.vuelta()
        {
            self.diario.avisar(format!("globo: {}", f));
        }
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas.is_multiple_of(VUELTAS_POR_HORA)
            && let Err(f) = ajustar_hora()
        {
            self.diario.avisar(format!("hora: {}", f));
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!(
            "servicios de VMware: {} páginas prestadas, pedidos del anfitrión {}",
            self.globo.as_ref().map_or(0, Prestada::paginas),
            if self.pedidos.is_some() { "abiertos" } else { "cerrados" },
        )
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
        self.armar_reloj();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        Vec::new()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if numero == AVISO_RELOJ && !self.suspendido {
            self.vuelta();
            self.armar_reloj();
        }
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    // El aparato VMCI solo dice que es VMware: no se toca.
    aparato.pci()?;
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
    let mut modulo = Modulo { _avisos: avisos, reloj, pedidos: None, respuesta: Vec::new(), globo, vueltas: 0, suspendido: false, diario };
    modulo.armar_reloj();
    Ok(Box::new(modulo))
}
