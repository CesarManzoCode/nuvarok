//! El VMMDev de VirtualBox: dice quién es el huésped, pone la hora y presta la
//! memoria que el anfitrión pide. Apagar llega por el ACPI, no por aquí. Los
//! datos, en I-084. Declaración: `docs/declaraciones/ctl-buses-vbox.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod vmmdev;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use comun_globo::{Globo, PAGINAS_POR_BLOQUE};
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Con, Contexto, Fallo, Regla};
use nv::Aparato;
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::manija::Temporizador;
use nv::tiempo::{Duracion, plazo_en};

use vmmdev::Vmmdev;

controlador::modulo! {
    nombre: "ctl-buses-vbox",
    familia: Buses,
    reglas: &[Regla::pci(0x80ee, 0xcafe)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_RELOJ: u32 = 0;
const PERIODO_S: u64 = 1;
const VUELTAS_POR_HORA: u32 = 60;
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
    vmmdev: Vmmdev,
    globo: Globo,
    reloj: Temporizador,
    vueltas: u32,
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

/// Lo que hay que decir al empezar y al despertar.
fn presentarse(vmmdev: &mut Vmmdev) -> Result<(), Fallo> {
    let mut c = [0u8; 8];
    c[0..4].copy_from_slice(&VERSION_DE_INTERFAZ.to_le_bytes());
    c[4..8].copy_from_slice(&SISTEMA_DESCONOCIDO.to_le_bytes());
    vmmdev.pedir(vmmdev::INFORMACION, &mut c)?;
    // Ningún suceso: se pregunta cada segundo y no se pide la interrupción.
    let mut filtro = [0u8; 8];
    filtro[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    vmmdev.pedir(vmmdev::FILTRO_DE_SUCESOS, &mut filtro)?;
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
    fn armar_reloj(&mut self) {
        if let Err(e) = self.reloj.armar(plazo_en(Duracion::desde_s(PERIODO_S)), 100_000_000) {
            self.diario.avisar(format!("TemporizadorArmar: {} ({:?})", e.nombre(), e));
        }
    }

    /// Acerca el globo a la meta, en bloques de 1 MiB.
    fn inflar(&mut self) -> Result<(), Fallo> {
        let mut c = [0u8; 12];
        c[8..12].copy_from_slice(&CAMBIO_DE_GLOBO.to_le_bytes());
        self.vmmdev.pedir(vmmdev::META_DEL_GLOBO, &mut c)?;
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
                self.vmmdev.pedir(vmmdev::CAMBIAR_GLOBO, &mut pedido)?;
                self.globo.guardar(bloque);
            } else if self.globo.paginas() > meta {
                let Some(bloque) = self.globo.sacar() else {
                    break;
                };
                let mut pedido = cambio_de_globo(bloque.marcos(), false);
                if let Err(f) = self.vmmdev.pedir(vmmdev::CAMBIAR_GLOBO, &mut pedido) {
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
        if let Err(f) = informar_estado(&mut self.vmmdev, INACTIVO) {
            self.diario.avisar(format!("{}", f));
        }
        alloc::vec![String::from("VMMDev quieto")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        presentarse(&mut self.vmmdev)?;
        let mut notas = Vec::new();
        if let Err(f) = ajustar_hora(&mut self.vmmdev) {
            notas.push(format!("hora: {}", f));
        }
        self.armar_reloj();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        Vec::new()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if numero != AVISO_RELOJ || self.suspendido {
            return Vec::new();
        }
        if let Err(f) = self.inflar() {
            self.diario.avisar(format!("globo: {}", f));
        }
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas.is_multiple_of(VUELTAS_POR_HORA)
            && let Err(f) = ajustar_hora(&mut self.vmmdev)
        {
            self.diario.avisar(format!("hora: {}", f));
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
    let mut vmmdev = Vmmdev::nuevo(puertos, &Dma::de(dominio, 32))?;
    presentarse(&mut vmmdev)?;
    if let Err(f) = ajustar_hora(&mut vmmdev) {
        diario.avisar(format!("hora: {}", f));
    }
    let reloj = Temporizador::crear().con("TemporizadorCrear")?;
    avisos.observar(AVISO_RELOJ, reloj.manija(), senales::VENCIDO, modo_espera::ACTIVIDAD)?;
    let globo = Globo::nuevo(64)?;
    let mut modulo = Modulo { _aparato: aparato, vmmdev, globo, reloj, vueltas: 0, suspendido: false, diario };
    modulo.armar_reloj();
    Ok(Box::new(modulo))
}
