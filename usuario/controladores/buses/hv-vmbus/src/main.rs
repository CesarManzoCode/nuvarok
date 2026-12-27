//! VMBus de Hyper-V: ofrece cada canal de aparato (red, video, disco, teclado…)
//! y atiende él mismo los servicios de integración y la memoria dinámica. Los
//! datos del protocolo, en I-084. Declaración:
//! `docs/declaraciones/ctl-buses-hv-vmbus.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod anillo;
mod bus;
mod canal;
mod globo;
mod servicios;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::sinc::Mutex;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Con, Contexto, Fallo, Regla};
use nv::interfaz::{modo_espera, senales};
use nv::manija::Temporizador;
use nv::tiempo::{Duracion, plazo_en};

use bus::{Bus, Cambio, Compartido};
use canal::Canal;
use globo::Memoria;
use servicios::{Integracion, MEMORIA_DINAMICA, Servicio};

controlador::modulo! {
    nombre: "ctl-buses-hv-vmbus",
    familia: Buses,
    reglas: &[Regla::acpi("VMBUS"), Regla::acpi("VMBus")],
    firmware: &[],
    iniciar: iniciar,
}

/// El aviso de la interrupción del SynIC.
const AVISO_SYNIC: u32 = 0;
/// El de cada dos segundos.
const AVISO_RELOJ: u32 = 1;
/// El de la memoria dinámica y, desde aquí, uno por servicio abierto.
const AVISO_MEMORIA: u32 = 2;
const PERIODO_S: u64 = 2;

struct Modulo {
    bus: Compartido,
    avisos: Avisos,
    interrupcion: Interrupcion,
    reloj: Temporizador,
    servicios: Vec<Integracion>,
    memoria: Option<Memoria>,
    /// Canales publicados, por instancia.
    publicados: Vec<[u8; 16]>,
    siguiente_aviso: u32,
    diario: Diario,
}

/// La instancia como la escribe Hyper-V, para nombrar lo publicado.
fn nombrar(g: [u8; 16]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u32::from_le_bytes([g[0], g[1], g[2], g[3]]),
        u16::from_le_bytes([g[4], g[5]]),
        u16::from_le_bytes([g[6], g[7]]),
        g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

impl Modulo {
    fn armar_reloj(&mut self) {
        let plazo = plazo_en(Duracion::desde_s(PERIODO_S));
        if let Err(e) = self.reloj.armar(plazo, 100_000_000) {
            self.diario.avisar(format!("TemporizadorArmar: {} ({:?})", e.nombre(), e));
        }
    }

    /// Abre lo propio y devuelve lo que hay que publicar o retirar.
    fn atender_cambios(&mut self) -> Vec<CambioBus> {
        let cambios = core::mem::take(&mut self.bus.tomar().cambios);
        let mut salida = Vec::new();
        for cambio in cambios {
            match cambio {
                Cambio::Nueva { instancia, subindice: 0 } => {
                    if let Some(c) = self.aparecio(instancia) {
                        salida.push(c);
                    }
                }
                Cambio::Retirada { instancia, subindice: 0 } => {
                    self.servicios.retain(|s| s.instancia != instancia);
                    if let Some(i) = self.publicados.iter().position(|p| *p == instancia) {
                        self.publicados.swap_remove(i);
                        salida.push(CambioBus::Retirado { lugar: nombrar(instancia) });
                    }
                }
                // Los subcanales los pide el dueño del canal.
                _ => {}
            }
        }
        salida
    }

    /// Un canal nuevo: si es un servicio se abre aquí; si no, se publica.
    fn aparecio(&mut self, instancia: [u8; 16]) -> Option<CambioBus> {
        let tipo = self.bus.tomar().canal(instancia, 0).map(|c| c.tipo)?;
        let servicio = Servicio::de(tipo);
        if servicio.is_some() || tipo == MEMORIA_DINAMICA {
            if let Err(f) = self.abrir_propio(instancia, servicio) {
                let nombre = servicio.map_or("memoria dinámica", Servicio::nombre);
                self.diario.avisar(format!("no se pudo abrir {}: {}", nombre, f));
            }
            return None;
        }
        match Canal::nuevo(&self.bus, instancia, 0) {
            Ok(c) => {
                if !self.publicados.contains(&instancia) {
                    self.publicados.push(instancia);
                }
                Some(CambioBus::Nuevo { lugar: nombrar(instancia), que: Ofrecido::Vmbus(Box::new(c)) })
            }
            Err(f) => {
                self.diario.avisar(format!("no se pudo ofrecer un canal: {}", f));
                None
            }
        }
    }

    fn abrir_propio(&mut self, instancia: [u8; 16], servicio: Option<Servicio>) -> Result<(), Fallo> {
        let canal = Canal::nuevo(&self.bus, instancia, 0)?;
        match servicio {
            Some(que) => {
                self.servicios.retain(|s| s.que != que);
                let aviso = self.siguiente_aviso;
                self.siguiente_aviso = if aviso >= 30 { AVISO_MEMORIA + 1 } else { aviso + 1 };
                self.servicios.push(Integracion::abrir(que, instancia, canal, &self.avisos, aviso)?);
            }
            None => self.memoria = Some(Memoria::nueva(canal, &self.avisos, AVISO_MEMORIA)?),
        }
        Ok(())
    }

    /// Atiende lo propio que tenga algo (o todo, sin decir cuál).
    fn atender_propios(&mut self) {
        for s in &mut self.servicios {
            if let Err(f) = s.atender() {
                let f = s.explicar(f);
                self.diario.avisar(format!("{}", f));
            }
        }
        if let Some(m) = &mut self.memoria
            && let Err(f) = m.atender()
        {
            self.diario.avisar(format!("memoria dinámica: {}", f));
        }
    }

    fn conectar(&mut self) -> Result<(), Fallo> {
        bus::conectar(&self.bus)?;
        let version = self.bus.tomar().version;
        self.diario.anotar(format!("VMBus {}.{}", version >> 16, version & 0xFFFF));
        Ok(())
    }

    fn cerrar_todo(&mut self) {
        for mut s in core::mem::take(&mut self.servicios) {
            if let Err(f) = s.cerrar() {
                self.diario.avisar(format!("{}", f));
            }
        }
        if let Some(m) = self.memoria.take()
            && let Err(f) = m.cerrar()
        {
            self.diario.avisar(format!("memoria dinámica: {}", f));
        }
        if let Err(f) = self.bus.tomar().desconectar() {
            self.diario.avisar(format!("no se pudo desconectar VMBus: {}", f));
        }
    }

    fn pasar_notas(&mut self) {
        let notas = core::mem::take(&mut self.bus.tomar().notas);
        for n in notas {
            self.diario.avisar(n);
        }
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.cerrar_todo();
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let (version, canales) = {
            let b = self.bus.tomar();
            (b.version, b.canales.iter().filter(|c| !c.retirado).count())
        };
        let mut t = format!("Hyper-V VMBus {}.{}, {} canales", version >> 16, version & 0xFFFF, canales);
        for s in &self.servicios {
            t.push_str(&format!("\n  {}", s.describir()));
        }
        if let Some(m) = &self.memoria {
            t.push_str(&format!("\n  {}", m.describir()));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        self.reloj.cancelar().ok();
        self.cerrar_todo();
        self.pasar_notas();
        alloc::vec![String::from("VMBus desconectado")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El SynIC y la página de hiperllamadas hay que ponerlos de nuevo.
        let interrupcion = self.bus.tomar().preparar_synic()?;
        self.avisos.vincular(AVISO_SYNIC, &interrupcion)?;
        self.interrupcion = interrupcion;
        for c in &mut self.bus.tomar().canales {
            // Lo que no vuelva a ofrecerse queda retirado.
            c.retirado = true;
        }
        self.conectar()?;
        {
            let mut b = self.bus.tomar();
            // Lo publicado sigue publicado: solo cuenta lo que no estaba (los
            // servicios se abren de nuevo así) y lo que ya no está.
            let publicados = &self.publicados;
            b.cambios.retain(|c| !matches!(c, Cambio::Nueva { instancia, .. } if publicados.contains(instancia)));
            for &instancia in publicados {
                if b.canal(instancia, 0).is_none_or(|c| c.retirado) {
                    b.cambios.push(Cambio::Retirada { instancia, subindice: 0 });
                }
            }
        }
        self.armar_reloj();
        self.pasar_notas();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        let salida = self.atender_cambios();
        self.pasar_notas();
        salida
            .into_iter()
            .filter_map(|c| match c {
                CambioBus::Nuevo { lugar, que } => Some((lugar, que)),
                CambioBus::Retirado { .. } => None,
            })
            .collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        match numero {
            AVISO_SYNIC => {
                {
                    let mut b = self.bus.tomar();
                    b.drenar();
                    b.sucesos();
                }
                if let Err(e) = self.interrupcion.confirmar() {
                    self.diario.avisar(format!("InterrupcionConfirmar: {} ({:?})", e.nombre(), e));
                }
            }
            AVISO_RELOJ => {
                if let Some(m) = &mut self.memoria
                    && let Err(f) = m.informar()
                {
                    self.diario.avisar(format!("memoria dinámica: {}", f));
                }
                // Lo que se haya perdido de una interrupción se recoge aquí.
                {
                    let mut b = self.bus.tomar();
                    b.drenar();
                    b.sucesos();
                }
                self.atender_propios();
                self.armar_reloj();
            }
            _ => self.atender_propios(),
        }
        let cambios = self.atender_cambios();
        self.pasar_notas();
        cambios
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let mut bus = Bus::nuevo(aparato.acpi()?)?;
    let interrupcion = bus.preparar_synic()?;
    avisos.vincular(AVISO_SYNIC, &interrupcion)?;
    let reloj = Temporizador::crear().con("TemporizadorCrear")?;
    avisos.observar(AVISO_RELOJ, reloj.manija(), senales::VENCIDO, modo_espera::ACTIVIDAD)?;
    let mut modulo = Modulo {
        bus: Arc::new(Mutex::new(bus)),
        avisos,
        interrupcion,
        reloj,
        servicios: Vec::new(),
        memoria: None,
        publicados: Vec::new(),
        siguiente_aviso: AVISO_MEMORIA + 1,
        diario,
    };
    modulo.conectar()?;
    modulo.armar_reloj();
    Ok(Box::new(modulo))
}
