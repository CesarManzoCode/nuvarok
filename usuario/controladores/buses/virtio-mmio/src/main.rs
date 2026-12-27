//! El transporte virtio sobre memoria (virtio 1.3, 4.2), de las máquinas
//! virtuales sin PCI: el ACPI las describe como `LNRO0005`. Versiones 2 y 3, y
//! la 1 antigua. Ofrece el aparato como `AparatoVirtio`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::virtio::{AparatoVirtio, ColaVirtio};
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::pci::{Dma, Registros};
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};
use nv::interfaz::Paquete;
use nv::manija::Interrupcion;
use nv::sinc::Mutex;

controlador::modulo! {
    nombre: "ctl-buses-virtio-mmio",
    familia: Buses,
    reglas: &[Regla::acpi("LNRO0005")],
    firmware: &[],
    iniciar: iniciar,
}

const MAGIA: usize = 0x000;
const VERSION: usize = 0x004;
const IDENTIFICADOR: usize = 0x008;
const OFRECE: usize = 0x010;
const SELECCION_OFRECE: usize = 0x014;
const ACEPTA: usize = 0x020;
const SELECCION_ACEPTA: usize = 0x024;
/// Solo la versión 1.
const TAMANO_DE_PAGINA: usize = 0x028;
const SELECCION_COLA: usize = 0x030;
const TAMANO_MAXIMO: usize = 0x034;
const TAMANO: usize = 0x038;
/// Solo la versión 1.
const ALINEACION: usize = 0x03c;
/// Solo la versión 1.
const PAGINA_DE_COLA: usize = 0x040;
const COLA_LISTA: usize = 0x044;
const AVISAR: usize = 0x050;
const INTERRUPCION: usize = 0x060;
const ATENDIDA: usize = 0x064;
const ESTADO: usize = 0x070;
const DESCRIPTORES: usize = 0x080;
const DISPONIBLES: usize = 0x090;
const USADOS: usize = 0x0a0;
const REINICIO_DE_COLA: usize = 0x0c0;
const GENERACION: usize = 0x0fc;
const CONFIG: usize = 0x100;

const VIRT: u32 = 0x7472_6976;
const PAGINA: u64 = 4096;

mod estado {
    pub const RECONOCIDO: u32 = 1;
    pub const CONDUCTOR: u32 = 2;
    pub const EN_MARCHA: u32 = 4;
    pub const ACUERDO: u32 = 8;
    pub const PIDE_REINICIO: u32 = 64;
    pub const FALLO: u32 = 128;
}

const F_VERSION_1: u64 = 1 << 32;
const F_REINICIO_DE_COLA: u64 = 1 << 40;
const MAX_COLAS: u16 = 256;
const PLAZO_US: u64 = 1_000_000;

struct Dispositivo {
    acpi: Box<dyn AparatoAcpi>,
    regs: Registros,
    version: u32,
    tipo: u32,
    colas: u16,
    /// La interrupción, atada al primer aviso que la pidió.
    linea: Option<Interrupcion>,
    aceptadas: u64,
}

impl Dispositivo {
    fn presente(&self) -> bool {
        self.regs.leer32(MAGIA) == VIRT
    }

    fn ofrece(&self) -> u64 {
        self.regs.escribir32(SELECCION_OFRECE, 0);
        let baja = self.regs.leer32(OFRECE);
        // La versión 1 solo tiene las primeras 32 que entiende el antiguo.
        if self.version == 1 {
            return u64::from(baja);
        }
        self.regs.escribir32(SELECCION_OFRECE, 1);
        u64::from(baja) | u64::from(self.regs.leer32(OFRECE)) << 32
    }

    fn asegurar_interrupcion(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        if self.linea.is_some() {
            return Ok(());
        }
        let irq = comun_buses::acpi::interrupcion(&*self.acpi)?
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("{}: su _CRS no declara interrupción", self.acpi.ruta())))?;
        avisos.vincular(aviso, &irq)?;
        self.linea = Some(irq);
        Ok(())
    }

    fn largo_maximo(&self, cola: u16) -> u16 {
        self.regs.escribir32(SELECCION_COLA, u32::from(cola));
        self.regs.leer32(TAMANO_MAXIMO).min(0x8000) as u16
    }

    fn activar(&self, cola: u16, d: ColaVirtio) -> Result<(), Fallo> {
        self.regs.escribir32(SELECCION_COLA, u32::from(cola));
        let ocupada = if self.version == 1 { self.regs.leer32(PAGINA_DE_COLA) } else { self.regs.leer32(COLA_LISTA) };
        if ocupada != 0 {
            return Err(Fallo::protocolo(format!("la cola {} del aparato virtio ya está en uso", cola)));
        }
        self.regs.escribir32(TAMANO, u32::from(d.cantidad));
        if self.version == 1 {
            let n = u64::from(d.cantidad);
            let disponibles = d.descriptores.saturating_add(16 * n);
            let usados = disponibles.saturating_add(6 + 2 * n).next_multiple_of(PAGINA);
            if d.descriptores % PAGINA != 0 || d.disponibles != disponibles || d.usados != usados {
                return Err(Fallo::nuevo(Causa::Argumento, "la cola no tiene la disposición de los aparatos antiguos"));
            }
            let pagina = u32::try_from(d.descriptores / PAGINA)
                .map_err(|_| Fallo::nuevo(Causa::NoSoportado, "la cola queda más arriba de lo que llega el aparato antiguo"))?;
            self.regs.escribir32(ALINEACION, PAGINA as u32);
            self.regs.escribir32(PAGINA_DE_COLA, pagina);
        } else {
            for (registro, valor) in [(DESCRIPTORES, d.descriptores), (DISPONIBLES, d.disponibles), (USADOS, d.usados)] {
                self.regs.escribir32(registro, valor as u32);
                self.regs.escribir32(registro + 4, (valor >> 32) as u32);
            }
            self.regs.escribir32(COLA_LISTA, 1);
        }
        Ok(())
    }

    fn cabe_en_config(&self, d: usize, largo: usize) -> Result<usize, Fallo> {
        let hay = self.regs.largo().saturating_sub(CONFIG);
        if d.checked_add(largo).is_none_or(|fin| fin > hay) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la configuración mide hasta {} bytes: no hay {} en {}", hay, largo, d)));
        }
        Ok(CONFIG + d)
    }

    /// Una pasada por la configuración, con accesos del ancho de cada campo.
    fn leer_campos(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        let en = self.cabe_en_config(d, destino.len())?;
        match destino.len() {
            2 if en % 2 == 0 => destino.copy_from_slice(&self.regs.leer16(en).to_le_bytes()),
            4 if en % 4 == 0 => destino.copy_from_slice(&self.regs.leer32(en).to_le_bytes()),
            8 if en % 4 == 0 => destino.copy_from_slice(&self.regs.leer64_partido(en).to_le_bytes()),
            _ => destino.iter_mut().enumerate().for_each(|(i, b)| *b = self.regs.leer8(en + i)),
        }
        Ok(())
    }

    fn leer_config(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        let mut otra = vec![0u8; destino.len()];
        for _ in 0..16 {
            if self.version == 1 {
                self.leer_campos(d, destino)?;
                self.leer_campos(d, &mut otra)?;
                if otra == destino {
                    return Ok(());
                }
            } else {
                let antes = self.regs.leer32(GENERACION);
                self.leer_campos(d, destino)?;
                if self.regs.leer32(GENERACION) == antes {
                    return Ok(());
                }
            }
        }
        Err(Fallo::plazo("que la configuración virtio deje de cambiar"))
    }

    fn escribir_config(&self, d: usize, datos: &[u8]) -> Result<(), Fallo> {
        let en = self.cabe_en_config(d, datos.len())?;
        match *datos {
            [a, b] if en % 2 == 0 => self.regs.escribir16(en, u16::from_le_bytes([a, b])),
            [a, b, c, e] if en % 4 == 0 => self.regs.escribir32(en, u32::from_le_bytes([a, b, c, e])),
            _ => datos.iter().enumerate().for_each(|(i, &b)| self.regs.escribir8(en + i, b)),
        }
        Ok(())
    }

    fn describir(&self) -> String {
        format!(
            "virtio de tipo {} en memoria ({}, versión {}), {} colas, estado {:#04x}, características aceptadas {:#x}",
            self.tipo,
            self.acpi.ruta(),
            self.version,
            self.colas,
            self.regs.leer32(ESTADO),
            self.aceptadas
        )
    }
}

struct Transporte(Arc<Mutex<Dispositivo>>);

impl AparatoVirtio for Transporte {
    fn tipo(&self) -> u32 {
        self.0.tomar().tipo
    }

    fn dma(&self) -> Result<Dma, Fallo> {
        // Sin PCI no hay IOMMU propia: el anfitrión usa las direcciones físicas.
        let bits = if self.0.tomar().version == 1 { 44 } else { 64 };
        Ok(Dma::de(nv::anfitrion::dominio_directo().con("el dominio de DMA sin traducción")?, bits))
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        let mut d = self.0.tomar();
        d.regs.escribir32(ESTADO, 0);
        espera::exigir("que el aparato virtio se reinicie", PLAZO_US, || d.regs.leer32(ESTADO) == 0)?;
        d.linea = None;
        d.aceptadas = 0;
        if d.version == 1 {
            d.regs.escribir32(TAMANO_DE_PAGINA, PAGINA as u32);
        }
        d.regs.escribir32(ESTADO, estado::RECONOCIDO);
        d.regs.escribir32(ESTADO, estado::RECONOCIDO | estado::CONDUCTOR);
        Ok(())
    }

    fn ofrece(&self) -> u64 {
        self.0.tomar().ofrece()
    }

    fn aceptar(&self, caracteristicas: u64) -> Result<(), Fallo> {
        let mut d = self.0.tomar();
        let aceptadas = (caracteristicas | F_VERSION_1) & d.ofrece();
        d.regs.escribir32(SELECCION_ACEPTA, 0);
        d.regs.escribir32(ACEPTA, aceptadas as u32);
        if d.version != 1 {
            d.regs.escribir32(SELECCION_ACEPTA, 1);
            d.regs.escribir32(ACEPTA, (aceptadas >> 32) as u32);
            d.regs.escribir32(ESTADO, estado::RECONOCIDO | estado::CONDUCTOR | estado::ACUERDO);
            if d.regs.leer32(ESTADO) & estado::ACUERDO == 0 {
                return Err(Fallo::nuevo(Causa::Rechazado, format!("el aparato no acepta las características {:#x}", aceptadas)));
            }
        }
        d.aceptadas = aceptadas;
        Ok(())
    }

    fn colas(&self) -> u16 {
        self.0.tomar().colas
    }

    fn largo_maximo(&self, cola: u16) -> Result<u16, Fallo> {
        Ok(self.0.tomar().largo_maximo(cola))
    }

    fn activar_cola(&self, cola: u16, donde: ColaVirtio, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let mut d = self.0.tomar();
        d.asegurar_interrupcion(avisos, aviso)?;
        d.activar(cola, donde)
    }

    fn reiniciar_cola(&self, cola: u16) -> Result<(), Fallo> {
        let d = self.0.tomar();
        if d.version == 1 || d.aceptadas & F_REINICIO_DE_COLA == 0 {
            return Err(Fallo::no_soportado("reiniciar una sola cola virtio"));
        }
        d.regs.escribir32(SELECCION_COLA, u32::from(cola));
        d.regs.escribir32(REINICIO_DE_COLA, 1);
        espera::exigir("que la cola virtio se reinicie", PLAZO_US, || {
            d.regs.leer32(REINICIO_DE_COLA) == 0 && d.regs.leer32(COLA_LISTA) == 0
        })
    }

    fn confirmar(&self, _cola: u16) -> Result<(), Fallo> {
        let d = self.0.tomar();
        let causas = d.regs.leer32(INTERRUPCION);
        if causas != 0 {
            d.regs.escribir32(ATENDIDA, causas);
        }
        match &d.linea {
            Some(irq) => irq.confirmar().con("InterrupcionConfirmar"),
            None => Ok(()),
        }
    }

    fn avisar(&self, cola: u16) {
        self.0.tomar().regs.escribir32(AVISAR, u32::from(cola));
    }

    fn listo(&self) -> Result<(), Fallo> {
        let d = self.0.tomar();
        d.regs.escribir32(ESTADO, d.regs.leer32(ESTADO) | estado::EN_MARCHA);
        let s = d.regs.leer32(ESTADO);
        if s & (estado::FALLO | estado::PIDE_REINICIO) != 0 {
            return Err(Fallo::protocolo(format!("el aparato virtio no arrancó: estado {:#04x}", s)));
        }
        Ok(())
    }

    fn leer_config(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        self.0.tomar().leer_config(d, destino)
    }

    fn escribir_config(&self, d: usize, datos: &[u8]) -> Result<(), Fallo> {
        self.0.tomar().escribir_config(d, datos)
    }

    fn avisar_config(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        // Una sola interrupción: si ya la tiene una cola, el cambio llega con ella.
        self.0.tomar().asegurar_interrupcion(avisos, aviso)
    }

    fn necesita_reinicio(&self) -> bool {
        let d = self.0.tomar();
        !d.presente() || d.regs.leer32(ESTADO) & estado::PIDE_REINICIO != 0
    }
}

struct Modulo {
    diario: Vec<String>,
    /// `None` en una ranura sin aparato.
    dispositivo: Option<Arc<Mutex<Dispositivo>>>,
    ofrecido: bool,
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if let Some(d) = &self.dispositivo {
            let d = d.tomar();
            if d.presente() {
                d.regs.escribir32(ESTADO, 0);
            }
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        match &self.dispositivo {
            Some(d) => d.tomar().describir(),
            None => String::from("una ranura virtio vacía"),
        }
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        self.dispositivo.as_ref().is_some_and(|d| !d.tomar().presente())
    }

    fn suspender(&mut self) -> Vec<String> {
        // Los controladores de los tipos, que duermen antes, lo dejan quieto.
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.ausente() {
            return Err(Fallo::ausente("el aparato virtio"));
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        match &self.dispositivo {
            Some(d) if !self.ofrecido => {
                self.ofrecido = true;
                vec![(String::from("0"), Ofrecido::Virtio(Box::new(Transporte(Arc::clone(d)))))]
            }
            _ => Vec::new(),
        }
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let regs = acpi.registros(0)?;
    if regs.largo() < CONFIG {
        return Err(Fallo::protocolo(format!("{}: sus registros miden {:#x} bytes", acpi.ruta(), regs.largo())));
    }
    if regs.leer32(MAGIA) != VIRT {
        return Err(Fallo::protocolo(format!("{}: no es un aparato virtio: {:#x}", acpi.ruta(), regs.leer32(MAGIA))));
    }
    let version = regs.leer32(VERSION);
    if !(1..=3).contains(&version) {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("{}: virtio en memoria versión {}", acpi.ruta(), version)));
    }
    let tipo = regs.leer32(IDENTIFICADOR);
    let dispositivo = if tipo == 0 {
        diario.anotar(format!("{}: ranura virtio vacía", nombre));
        None
    } else {
        let mut d = Dispositivo { acpi, regs, version, tipo, colas: 0, linea: None, aceptadas: 0 };
        while d.colas < MAX_COLAS && d.largo_maximo(d.colas) != 0 {
            d.colas += 1;
        }
        diario.anotar(format!("{}: {}", nombre, d.describir()));
        Some(Arc::new(Mutex::new(d)))
    };
    Ok(Box::new(Modulo { diario: diario.lineas().to_vec(), dispositivo, ofrecido: false }))
}
