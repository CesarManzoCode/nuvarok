//! Los buses de Xen: XenStore, los permisos y los canales de sucesos, y cada
//! aparato paravirtual que hay en `device/`. Los datos, en I-084. Declaración:
//! `docs/declaraciones/ctl-buses-xen.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod almacen;
mod aparato;
mod globo;
mod permisos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::sinc::Mutex;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla};
use nv::interfaz::{Paquete, mapeo};
use nv::manija::Interrupcion;

use almacen::Almacen;
use aparato::Aparato;
use permisos::Permisos;

controlador::modulo! {
    nombre: "ctl-buses-xen",
    familia: Buses,
    reglas: &[Regla::pci(0x5853, 0x0001), Regla::pci(0x5853, 0x0002)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_ALMACEN: u32 = 0;
/// El último aviso que se puede usar para un puerto.
const MAX_AVISO: u32 = 250;
const MARCOS_DE_PERMISOS: usize = 8;
/// La marca de la vigilancia de `device`.
const MARCA_APARATOS: &str = "device";
/// Por aquí pide el anfitrión apagar o reiniciar.
const ORDEN_DE_APAGADO: &str = "control/shutdown";
const MARCA_APAGADO: &str = "apagado";

struct Puerto {
    puerto: u32,
    propio: u32,
    interrupcion: Interrupcion,
    cliente: Avisos,
    aviso: u32,
}

/// El estado de un dorso que un controlador mira.
pub struct Vigia {
    pub lugar: String,
    pub ruta: String,
    pub avisos: Avisos,
    pub aviso: u32,
}

/// Lo compartido entre el módulo y los aparatos que ofrece.
pub struct Nucleo {
    almacen: Almacen,
    permisos: Permisos,
    dma: Dma,
    /// Los avisos del módulo.
    avisos: Avisos,
    interrupcion: Interrupcion,
    puertos: Vec<Puerto>,
    vigias: Vec<Vigia>,
    retirados: Vec<String>,
}

impl Nucleo {
    /// Si quedaron sucesos de XenStore por repartir, que los reparta el módulo.
    fn despertar(&self) {
        if !self.almacen.sucesos.is_empty()
            && let Err(f) = self.avisos.avisar(AVISO_ALMACEN, [0; 4])
        {
            nv::eprintln!("xen: {}", f);
        }
    }

    fn abrir_puerto(&mut self, dorso: u16, cliente: Avisos, aviso: u32) -> Result<u32, Fallo> {
        let propio = (AVISO_ALMACEN + 1..=MAX_AVISO)
            .find(|n| self.puertos.iter().all(|p| p.propio != *n))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "demasiados puertos de Xen abiertos"))?;
        let (interrupcion, puerto) = nv::anfitrion::xen_puerto(dorso).con("Anfitrion (puerto de Xen)")?;
        if let Err(f) = self.avisos.vincular(propio, &interrupcion) {
            nv::anfitrion::xen_cerrar(puerto).con("Anfitrion (cerrar el puerto)")?;
            return Err(f);
        }
        self.puertos.push(Puerto { puerto, propio, interrupcion, cliente, aviso });
        Ok(puerto)
    }

    fn cerrar_puerto(&mut self, puerto: u32) -> Result<(), Fallo> {
        let i = self.puertos.iter().position(|p| p.puerto == puerto);
        let i = i.ok_or_else(|| Fallo::ausente("el puerto de Xen"))?;
        self.puertos.swap_remove(i);
        nv::anfitrion::xen_cerrar(puerto).con("Anfitrion (cerrar el puerto)")
    }
}

/// El anillo de XenStore y la tabla de permisos, puestos en el núcleo.
fn abrir_xen() -> Result<(Almacen, Interrupcion, Permisos), Fallo> {
    nv::anfitrion::xen_iniciar().con("Anfitrion (Xen)")?;
    let (pagina, interrupcion, puerto) = nv::anfitrion::xen_almacen().con("Anfitrion (XenStore)")?;
    let permisos_de_mapeo = mapeo::LEER | mapeo::ESCRIBIR;
    let pagina = nv::memoria::mapear(&pagina, 0, 4096, permisos_de_mapeo).con("EspacioMapear de XenStore")?;
    let (tabla, marcos) = nv::anfitrion::xen_tabla(MARCOS_DE_PERMISOS).con("Anfitrion (tabla de permisos)")?;
    let tabla = nv::memoria::mapear(&tabla, 0, marcos * 4096, permisos_de_mapeo).con("EspacioMapear de los permisos")?;
    // SEGURIDAD: los dos mapeos recién hechos, que no se desmapean.
    let (almacen, permisos) = unsafe { (Almacen::nuevo(pagina, puerto), Permisos::nuevos(tabla, marcos)) };
    Ok((almacen, interrupcion, permisos))
}

/// Cumple lo que haya en `control/shutdown` y lo confirma borrándolo.
fn atender_apagado(almacen: &mut Almacen) -> Result<(), Fallo> {
    let reiniciar = match almacen.leer(ORDEN_DE_APAGADO)?.as_deref() {
        None | Some("") => return Ok(()),
        Some("poweroff") => false,
        Some("reboot") => true,
        Some(otra) => return Err(Fallo::no_soportado(&format!("el anfitrión pidió «{}», que no está escrito", otra))),
    };
    almacen.escribir(&[(String::from(ORDEN_DE_APAGADO), "")])?;
    nv::anfitrion::pedir_apagado(reiniciar).con("Anfitrion (pedir el apagado)")
}

/// Vigila la orden de apagado y dice cuáles se cumplen.
fn ofrecer_apagado(almacen: &mut Almacen) -> Result<(), Fallo> {
    almacen.vigilar(ORDEN_DE_APAGADO, MARCA_APAGADO)?;
    // Hay anfitriones que no dejan escribirlas: la orden llega igual.
    for clave in ["control/feature-poweroff", "control/feature-reboot"] {
        if let Err(f) = almacen.escribir(&[(String::from(clave), "1")]) {
            nv::eprintln!("xen: {}: {}", clave, f);
        }
    }
    Ok(())
}

struct Modulo {
    nucleo: Arc<Mutex<Nucleo>>,
    globo: globo::Prestamo,
    /// Los publicados, por lugar.
    publicados: Vec<String>,
    suspendido: bool,
    diario: Diario,
}

impl Modulo {
    /// Compara lo que hay en `device/` con lo publicado.
    fn mirar(&mut self) -> Vec<CambioBus> {
        let hay = {
            let mut n = self.nucleo.tomar();
            let mut hay = Vec::new();
            let listado = n.almacen.listar("device").and_then(|tipos| {
                for tipo in tipos.iter().filter(|t| *t != "suspend") {
                    for numero in n.almacen.listar(&format!("device/{}", tipo))? {
                        hay.push((tipo.clone(), numero));
                    }
                }
                Ok(())
            });
            if let Err(f) = listado {
                drop(n);
                self.diario.avisar(format!("no se pudo listar los aparatos de Xen: {}", f));
                return Vec::new();
            }
            hay
        };
        let mut cambios = Vec::new();
        let lugares: Vec<String> = hay.iter().map(|(t, n)| format!("{}/{}", t, n)).collect();
        let idos: Vec<String> = self.publicados.iter().filter(|p| !lugares.contains(p)).cloned().collect();
        for lugar in idos {
            self.publicados.retain(|p| *p != lugar);
            self.nucleo.tomar().retirados.push(lugar.clone());
            cambios.push(CambioBus::Retirado { lugar });
        }
        for ((tipo, numero), lugar) in hay.into_iter().zip(lugares) {
            if self.publicados.contains(&lugar) {
                continue;
            }
            match Aparato::nuevo(&self.nucleo, &tipo, &numero) {
                Ok(a) => {
                    self.nucleo.tomar().retirados.retain(|r| *r != lugar);
                    self.publicados.push(lugar.clone());
                    cambios.push(CambioBus::Nuevo { lugar, que: Ofrecido::Xen(Box::new(a)) });
                }
                // Todavía no está completo: se vuelve a mirar al cambiar.
                Err(f) => self.diario.anotar(format!("{}", f)),
            }
        }
        cambios
    }

    /// Reparte los sucesos de XenStore; `true` si cambió la lista de aparatos.
    fn repartir(&mut self) -> bool {
        let mut n = self.nucleo.tomar();
        if let Err(f) = n.almacen.recoger() {
            drop(n);
            self.diario.avisar(format!("XenStore: {}", f));
            return false;
        }
        let mut aparatos = false;
        let mut memoria = false;
        let mut fallos = Vec::new();
        for (_, marca) in core::mem::take(&mut n.almacen.sucesos) {
            if marca == MARCA_APAGADO {
                if let Err(f) = atender_apagado(&mut n.almacen) {
                    fallos.push(f);
                }
            } else if marca == MARCA_APARATOS {
                aparatos = true;
            } else if marca == globo::MARCA {
                memoria = true;
            } else if let Some(v) = n.vigias.iter().find(|v| v.lugar == marca)
                && let Err(f) = v.avisos.avisar(v.aviso, [0; 4])
            {
                fallos.push(f);
            }
        }
        if memoria && let Err(f) = self.globo.ajustar(&mut n.almacen) {
            fallos.push(f);
        }
        drop(n);
        for f in fallos {
            self.diario.avisar(format!("XenStore: {}", f));
        }
        aparatos
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let n = self.nucleo.tomar();
        format!(
            "Xen: {} aparatos ({}), {} puertos de sucesos, {}",
            self.publicados.len(),
            self.publicados.join(", "),
            n.puertos.len(),
            self.globo.describir()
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
        alloc::vec![String::from("Xen quieto")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut n = self.nucleo.tomar();
        // El núcleo cierra todos los puertos al volver a empezar.
        let (mut almacen, interrupcion, mut permisos) = abrir_xen()?;
        permisos.olvidar();
        n.avisos.vincular(AVISO_ALMACEN, &interrupcion)?;
        // Las vigilancias se van con la máquina.
        almacen.vigilar("device", MARCA_APARATOS)?;
        almacen.vigilar(globo::OBJETIVO, globo::MARCA)?;
        ofrecer_apagado(&mut almacen)?;
        for v in &n.vigias {
            almacen.vigilar(&v.ruta, &v.lugar)?;
        }
        (n.almacen, n.interrupcion, n.permisos) = (almacen, interrupcion, permisos);
        n.puertos.clear();
        drop(n);
        self.suspendido = false;
        let notas = alloc::vec![String::from("XenStore de nuevo")];
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        self.mirar()
            .into_iter()
            .filter_map(|c| match c {
                CambioBus::Nuevo { lugar, que } => Some((lugar, que)),
                CambioBus::Retirado { .. } => None,
            })
            .collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if self.suspendido {
            return Vec::new();
        }
        let mut fallo = None;
        if numero != AVISO_ALMACEN {
            let n = self.nucleo.tomar();
            if let Some(p) = n.puertos.iter().find(|p| p.propio == numero) {
                if let Err(f) = p.cliente.avisar(p.aviso, [0; 4]) {
                    fallo = Some(format!("no se pudo avisar de un puerto: {}", f));
                }
                if let Err(e) = p.interrupcion.confirmar() {
                    fallo = Some(format!("InterrupcionConfirmar: {} ({:?})", e.nombre(), e));
                }
            }
        }
        if let Some(f) = fallo {
            self.diario.avisar(f);
        }
        let cambios = if self.repartir() { self.mirar() } else { Vec::new() };
        if numero == AVISO_ALMACEN
            && let Err(e) = self.nucleo.tomar().interrupcion.confirmar()
        {
            self.diario.avisar(format!("InterrupcionConfirmar: {} ({:?})", e.nombre(), e));
        }
        cambios
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    // El aparato de plataforma solo dice que es Xen: no se toca.
    aparato.pci()?;
    let dominio = nv::anfitrion::dominio_directo().con("el dominio de DMA sin traducción")?;
    let (mut almacen, interrupcion, permisos) = abrir_xen()?;
    avisos.vincular(AVISO_ALMACEN, &interrupcion)?;
    almacen.vigilar("device", MARCA_APARATOS)?;
    almacen.vigilar(globo::OBJETIVO, globo::MARCA)?;
    ofrecer_apagado(&mut almacen)?;
    let nucleo = Nucleo {
        almacen,
        permisos,
        dma: Dma::de(dominio, 64),
        avisos,
        interrupcion,
        puertos: Vec::new(),
        vigias: Vec::new(),
        retirados: Vec::new(),
    };
    let nucleo = Arc::new(Mutex::new(nucleo));
    Ok(Box::new(Modulo { nucleo, globo: globo::Prestamo::default(), publicados: Vec::new(), suspendido: false, diario }))
}
