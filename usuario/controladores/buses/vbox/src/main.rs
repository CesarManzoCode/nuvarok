//! El VMMDev de VirtualBox: dice quién es el huésped, pone la hora, presta la
//! memoria que el anfitrión pide, atiende su interrupción y ofrece el puntero
//! absoluto y las llamadas de HGCM. Apagar llega por el ACPI, no por aquí. Los
//! datos, en I-084. Declaración: `docs/declaraciones/ctl-buses-vbox.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod canales;
mod hgcm;
mod vmmdev;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use comun_globo::{Globo, PAGINAS_POR_BLOQUE};
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Con, Contexto, Fallo, Regla};
use nv::Aparato;
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::manija::Temporizador;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, plazo_en};

use canales::Compartido;
use vmmdev::Vmmdev;

controlador::modulo! {
    nombre: "ctl-buses-vbox",
    familia: Buses,
    reglas: &[Regla::pci(0x80ee, 0xcafe)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_RELOJ: u32 = 0;
const AVISO_INTERRUPCION: u32 = 1;
const PERIODO_MS: u64 = 1000;
/// Sin interrupción, con el puntero en uso.
const PERIODO_SIN_INTERRUPCION_MS: u64 = 20;
/// `hay sucesos` en la memoria del aparato (BAR 1).
const HAY_SUCESOS: usize = 8;
const SUCESO_HGCM: u32 = 1 << 1;
const SUCESO_RATON: u32 = 1 << 9;
/// Decirle que aquí se ve lo que se le pinta: así manda los tamaños.
const PANTALLA_ADAPTABLE: u32 = 1 << 2;
const HORA_CADA_MS: u64 = 60_000;
const UMBRAL_DE_HORA_NS: u64 = 1_000_000_000;
/// La versión de la interfaz que se habla y un sistema de 64 bits no conocido.
const VERSION_DE_INTERFAZ: u32 = 0x0001_0004;
const SISTEMA_DESCONOCIDO: u32 = 0x100;
const CONTROLADOR_DEL_HUESPED: u32 = 20;
const ACTIVO: u32 = 50;
const INACTIVO: u32 = 0;
/// El suceso de cambio del globo, al pedir su meta.
const CAMBIO_DE_GLOBO: u32 = 1 << 6;
/// Bloques de 1 MiB por vuelta.
const BLOQUES_POR_VUELTA: u32 = 16;

struct Modulo {
    /// Mientras viva, sus puertos siguen habilitados.
    _aparato: Aparato,
    compartido: Arc<Mutex<Compartido>>,
    interrupcion: Option<(Vectores, Registros)>,
    globo: Globo,
    reloj: Temporizador,
    /// Milisegundos desde el último ajuste de hora.
    sin_ajustar: u64,
    periodo_ms: u64,
    suspendido: bool,
    diario: Diario,
}

fn palabra(v: &[u8], en: usize) -> u32 {
    v.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn informar_estado(vmmdev: &mut Vmmdev, estado: u32) -> Result<(), Fallo> {
    let mut c = [0u8; 12];
    c[0..4].copy_from_slice(&CONTROLADOR_DEL_HUESPED.to_le_bytes());
    c[4..8].copy_from_slice(&estado.to_le_bytes());
    vmmdev.pedir(vmmdev::ESTADO, &mut c)
}

fn capacidades(vmmdev: &mut Vmmdev, poner: u32, quitar: u32) -> Result<(), Fallo> {
    let mut c = [0u8; 8];
    c[0..4].copy_from_slice(&poner.to_le_bytes());
    c[4..8].copy_from_slice(&quitar.to_le_bytes());
    vmmdev.pedir(vmmdev::CAPACIDADES, &mut c)
}

/// Lo que hay que decir al empezar y al despertar. `sucesos`: los que
/// interrumpen.
fn presentarse(vmmdev: &mut Vmmdev, sucesos: u32) -> Result<(), Fallo> {
    let mut c = [0u8; 8];
    c[0..4].copy_from_slice(&VERSION_DE_INTERFAZ.to_le_bytes());
    c[4..8].copy_from_slice(&SISTEMA_DESCONOCIDO.to_le_bytes());
    vmmdev.pedir(vmmdev::INFORMACION, &mut c)?;
    let mut filtro = [0u8; 8];
    filtro[0..4].copy_from_slice(&sucesos.to_le_bytes());
    filtro[4..8].copy_from_slice(&(!sucesos).to_le_bytes());
    vmmdev.pedir(vmmdev::FILTRO_DE_SUCESOS, &mut filtro)?;
    capacidades(vmmdev, PANTALLA_ADAPTABLE, 0)?;
    informar_estado(vmmdev, ACTIVO)
}

fn ajustar_hora(vmmdev: &mut Vmmdev) -> Result<(), Fallo> {
    let mut c = [0u8; 8];
    vmmdev.pedir(vmmdev::HORA, &mut c)?;
    let ns = u64::from_le_bytes(c).checked_mul(1_000_000);
    let ns = ns.ok_or_else(|| Fallo::protocolo("VirtualBox dio una hora sin sentido"))?;
    nv::anfitrion::fijar_hora(ns, UMBRAL_DE_HORA_NS).con("Anfitrion (hora)").map(drop)
}

/// El cuerpo del pedido que presta (`prestar`) o recupera un bloque.
fn cambio_de_globo(marcos: impl Iterator<Item = u64>, prestar: bool) -> Vec<u8> {
    let mut c = Vec::with_capacity(8 + PAGINAS_POR_BLOQUE * 8);
    c.extend_from_slice(&(PAGINAS_POR_BLOQUE as u32).to_le_bytes());
    c.extend_from_slice(&u32::from(prestar).to_le_bytes());
    for marco in marcos.take(PAGINAS_POR_BLOQUE) {
        c.extend_from_slice(&(marco * comun_globo::PAGINA).to_le_bytes());
    }
    c
}

impl Modulo {
    fn sucesos(&self) -> u32 {
        if self.interrupcion.is_some() { SUCESO_HGCM | SUCESO_RATON | CAMBIO_DE_GLOBO } else { 0 }
    }

    fn armar_reloj(&mut self) {
        let activo = self.interrupcion.is_none() && self.compartido.tomar().raton_activo;
        self.periodo_ms = if activo { PERIODO_SIN_INTERRUPCION_MS } else { PERIODO_MS };
        if let Err(e) = self.reloj.armar(plazo_en(Duracion::desde_ms(self.periodo_ms)), self.periodo_ms * 100_000) {
            self.diario.avisar(format!("TemporizadorArmar: {} ({:?})", e.nombre(), e));
        }
    }

    /// Reconoce los sucesos que levantaron la interrupción y los atiende.
    fn interrumpido(&mut self) -> Result<(), Fallo> {
        let Some((vectores, memoria)) = &self.interrupcion else { return Ok(()) };
        let mut sucesos = 0;
        if memoria.leer8(HAY_SUCESOS) != 0 {
            let mut c = [0u8; 4];
            self.compartido.tomar().vmmdev.pedir(vmmdev::ACUSAR_SUCESOS, &mut c)?;
            sucesos = u32::from_le_bytes(c);
        }
        vectores.confirmar(0)?;
        if sucesos & SUCESO_RATON != 0 {
            self.compartido.tomar().leer_raton()?;
        }
        if sucesos & SUCESO_HGCM != 0 {
            self.compartido.tomar().recoger_llamadas()?;
        }
        if sucesos & CAMBIO_DE_GLOBO != 0 {
            self.inflar()?;
        }
        Ok(())
    }

    /// Acerca el globo a la meta, en bloques de 1 MiB.
    fn inflar(&mut self) -> Result<(), Fallo> {
        let compartido = Arc::clone(&self.compartido);
        let mut guarda = compartido.tomar();
        let vmmdev = &mut guarda.vmmdev;
        let mut c = [0u8; 12];
        c[8..12].copy_from_slice(&CAMBIO_DE_GLOBO.to_le_bytes());
        vmmdev.pedir(vmmdev::META_DEL_GLOBO, &mut c)?;
        let (meta, total) = (palabra(&c, 0), palabra(&c, 4));
        if meta > total {
            return Err(Fallo::protocolo(format!("VirtualBox pide prestar {} MiB de {}", meta, total)));
        }
        let meta = meta as usize * PAGINAS_POR_BLOQUE;
        for _ in 0..BLOQUES_POR_VUELTA {
            if self.globo.paginas() < meta {
                let Some(bloque) = self.globo.reservar(PAGINAS_POR_BLOQUE) else {
                    break;
                };
                // Solo se prestan bloques enteros.
                if bloque.paginas() != PAGINAS_POR_BLOQUE {
                    break;
                }
                let mut pedido = cambio_de_globo(bloque.marcos(), true);
                vmmdev.pedir(vmmdev::CAMBIAR_GLOBO, &mut pedido)?;
                self.globo.guardar(bloque);
            } else if self.globo.paginas() > meta {
                let Some(bloque) = self.globo.sacar() else {
                    break;
                };
                let mut pedido = cambio_de_globo(bloque.marcos(), false);
                if let Err(f) = vmmdev.pedir(vmmdev::CAMBIAR_GLOBO, &mut pedido) {
                    // VirtualBox lo sigue teniendo: no se puede usar.
                    self.globo.guardar(bloque);
                    return Err(f);
                }
            } else {
                break;
            }
        }
        Ok(())
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!("VMMDev de VirtualBox: {} MiB prestados", self.globo.paginas() / PAGINAS_POR_BLOQUE)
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
        let mut c = self.compartido.tomar();
        if let Err(f) = c.suspender() {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = capacidades(&mut c.vmmdev, 0, PANTALLA_ADAPTABLE) {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = informar_estado(&mut c.vmmdev, INACTIVO) {
            self.diario.avisar(format!("{}", f));
        }
        drop(c);
        alloc::vec![String::from("VMMDev quieto")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        let sucesos = self.sucesos();
        let mut notas = Vec::new();
        {
            let mut c = self.compartido.tomar();
            presentarse(&mut c.vmmdev, sucesos)?;
            c.despertar()?;
            if let Err(f) = ajustar_hora(&mut c.vmmdev) {
                notas.push(format!("hora: {}", f));
            }
        }
        self.armar_reloj();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        let canales = canales::ofrecidos(&self.compartido);
        canales.into_iter().map(|(lugar, c)| (String::from(lugar), Ofrecido::Anfitrion(c))).collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if self.suspendido {
            return Vec::new();
        }
        if numero == AVISO_INTERRUPCION {
            if let Err(f) = self.interrumpido() {
                self.diario.avisar(format!("VMMDev: {}", f));
            }
            return Vec::new();
        }
        if numero != AVISO_RELOJ {
            return Vec::new();
        }
        let vueltas = {
            let mut c = self.compartido.tomar();
            let r = c.recoger_llamadas().and_then(|()| c.leer_raton());
            if let Err(f) = r {
                self.diario.avisar(format!("VMMDev: {}", f));
            }
            self.sin_ajustar = self.sin_ajustar.saturating_add(self.periodo_ms);
            self.sin_ajustar >= HORA_CADA_MS
        };
        // El globo se mira cada segundo aunque el reloj vaya más seguido.
        if (self.sin_ajustar % PERIODO_MS < self.periodo_ms)
            && let Err(f) = self.inflar()
        {
            self.diario.avisar(format!("globo: {}", f));
        }
        if vueltas {
            self.sin_ajustar = 0;
            if let Err(f) = ajustar_hora(&mut self.compartido.tomar().vmmdev) {
                self.diario.avisar(format!("hora: {}", f));
            }
        }
        self.armar_reloj();
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    // El BAR 0 es de puertos; pedirlo los habilita.
    let (memoria, largo) = aparato.bar(0).con("AparatoBar(0)")?;
    if memoria.is_some() {
        return Err(Fallo::nuevo(Causa::NoSoportado, "este VMMDev no tiene sus pedidos en puertos de E/S"));
    }
    let base = aparato.config_leer(0x10, 4).con("AparatoConfigLeer")? as u32 & !3;
    let base = u16::try_from(base).map_err(|_| Fallo::protocolo("el BAR 0 de VMMDev no es un puerto"))?;
    // SEGURIDAD: el núcleo los habilitó con `bar` y `_aparato` los mantiene.
    let puertos = unsafe { Puertos::habilitados(base, largo.min(16) as u16, Box::new(())) };
    let dominio = nv::anfitrion::dominio_directo().con("el dominio de DMA sin traducción")?;
    let dma = Dma::de(dominio, 32);
    let mut vmmdev = Vmmdev::nuevo(puertos, &dma)?;
    // Sin interrupción todo sigue funcionando, preguntando cada tanto.
    let interrupcion = Registros::bar(&aparato, 1, HAY_SUCESOS + 4)
        .and_then(|memoria| Ok((Vectores::pedir(&aparato, &avisos, AVISO_INTERRUPCION, 1, 1)?, memoria)));
    let interrupcion = match interrupcion {
        Ok(i) => Some(i),
        Err(f) => {
            diario.avisar(format!("sin la interrupción del VMMDev: {}", f));
            None
        }
    };
    let sucesos = if interrupcion.is_some() { SUCESO_HGCM | SUCESO_RATON | CAMBIO_DE_GLOBO } else { 0 };
    presentarse(&mut vmmdev, sucesos)?;
    if let Err(f) = ajustar_hora(&mut vmmdev) {
        diario.avisar(format!("hora: {}", f));
    }
    let reloj = Temporizador::crear().con("TemporizadorCrear")?;
    avisos.observar(AVISO_RELOJ, reloj.manija(), senales::VENCIDO, modo_espera::ACTIVIDAD)?;
    let globo = Globo::nuevo(64)?;
    let compartido = Arc::new(Mutex::new(Compartido::nuevo(vmmdev, dma)));
    let mut modulo = Modulo {
        _aparato: aparato,
        compartido,
        interrupcion,
        globo,
        reloj,
        sin_ajustar: 0,
        periodo_ms: PERIODO_MS,
        suspendido: false,
        diario,
    };
    modulo.armar_reloj();
    Ok(Box::new(modulo))
}
