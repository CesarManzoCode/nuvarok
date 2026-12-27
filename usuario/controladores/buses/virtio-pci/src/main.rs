//! El transporte virtio sobre PCI (virtio 1.3, 4.1): moderno (capacidades de
//! fabricante), de transición y antiguo (puertos en el BAR 0). Ofrece el aparato
//! como `AparatoVirtio`; el controlador de su tipo (red, video, globo…) lo toma
//! del administrador.
//!
//! No reinicia el aparato al arrancar: una gráfica virtio conserva la pantalla
//! del firmware hasta que su controlador la toma.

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
use comun_buses::puertos::de_bar;
use controlador::avisos::Avisos;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::virtio::{AparatoVirtio, ColaVirtio};
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};
use nv::Aparato;
use nv::interfaz::{ModoInterrupcion, Paquete};
use nv::manija::Interrupcion;
use nv::sinc::Mutex;

controlador::modulo! {
    nombre: "ctl-buses-virtio-pci",
    familia: Buses,
    reglas: &[Regla::pci_mascara(0x1AF4, 0x1000, 0xFF80)],
    firmware: &[],
    iniciar: iniciar,
}

/// Tipos de estructura de las capacidades virtio (4.1.4).
const CAP_COMUN: u8 = 1;
const CAP_AVISAR: u8 = 2;
const CAP_ISR: u8 = 3;
const CAP_APARATO: u8 = 4;
const CAPACIDAD_MSIX: u8 = 0x11;

/// `struct virtio_pci_common_cfg` (4.1.4.3).
mod comun {
    pub const SELECCION_OFRECE: usize = 0;
    pub const OFRECE: usize = 4;
    pub const SELECCION_ACEPTA: usize = 8;
    pub const ACEPTA: usize = 12;
    pub const VECTOR_CONFIG: usize = 16;
    pub const COLAS: usize = 18;
    pub const ESTADO: usize = 20;
    pub const GENERACION: usize = 21;
    pub const SELECCION_COLA: usize = 22;
    pub const TAMANO: usize = 24;
    pub const VECTOR_COLA: usize = 26;
    pub const ACTIVAR: usize = 28;
    pub const DESPLAZAMIENTO_AVISO: usize = 30;
    pub const DESCRIPTORES: usize = 32;
    pub const DISPONIBLES: usize = 40;
    pub const USADOS: usize = 48;
    pub const REINICIO_DE_COLA: usize = 58;
    /// Hasta `queue_device`; con `queue_reset` son 60.
    pub const MINIMO: usize = 56;
}

/// La disposición antigua, en el BAR 0 de puertos (4.1.4.10).
mod antiguo {
    pub const OFRECE: u16 = 0;
    pub const ACEPTA: u16 = 4;
    pub const DIRECCION: u16 = 8;
    pub const TAMANO: u16 = 12;
    pub const SELECCION: u16 = 14;
    pub const AVISAR: u16 = 16;
    pub const ESTADO: u16 = 18;
    pub const ISR: u16 = 19;
    pub const VECTOR_CONFIG: u16 = 20;
    pub const VECTOR_COLA: u16 = 22;
    /// Donde empieza la configuración propia, sin y con MSI-X.
    pub const CONFIG: u16 = 20;
    pub const CONFIG_CON_MSIX: u16 = 24;
}

mod estado {
    pub const RECONOCIDO: u8 = 1;
    pub const CONDUCTOR: u8 = 2;
    pub const EN_MARCHA: u8 = 4;
    pub const ACUERDO: u8 = 8;
    pub const PIDE_REINICIO: u8 = 64;
    pub const FALLO: u8 = 128;
}

const F_VERSION_1: u64 = 1 << 32;
const F_PLATAFORMA: u64 = 1 << 33;
const F_REINICIO_DE_COLA: u64 = 1 << 40;
const SIN_VECTOR: u16 = 0xFFFF;
const MAX_VECTORES: u32 = 64;
const MAX_COLAS: u16 = 256;
const PLAZO_US: u64 = 1_000_000;

struct Moderno {
    general: Registros,
    largo_general: usize,
    avisar: Registros,
    multiplicador: u32,
    isr: Registros,
    config: Option<Registros>,
}

enum Acceso {
    Moderno(Moderno),
    Antiguo(Box<dyn PuertosEs>),
}

#[derive(Clone, Copy)]
struct Activa {
    cola: u16,
    vector: Option<u16>,
    /// Dónde se escribe el aviso de la cola (moderno).
    aviso: usize,
}

struct Dispositivo {
    aparato: Aparato,
    acceso: Acceso,
    tipo: u32,
    colas: u16,
    /// Vectores MSI-X que se usan; 0, por la línea INTx.
    msix: u32,
    vectores: Vec<Option<Interrupcion>>,
    linea: Option<Interrupcion>,
    config_vinculada: bool,
    activas: Vec<Activa>,
    aceptadas: u64,
}

impl Dispositivo {
    fn leer_estado(&self) -> u8 {
        match &self.acceso {
            Acceso::Moderno(m) => m.general.leer8(comun::ESTADO),
            Acceso::Antiguo(p) => p.leer8(antiguo::ESTADO).unwrap_or(0xFF),
        }
    }

    fn poner_estado(&self, valor: u8) -> Result<(), Fallo> {
        match &self.acceso {
            Acceso::Moderno(m) => m.general.escribir8(comun::ESTADO, valor),
            Acceso::Antiguo(p) => p.escribir8(antiguo::ESTADO, valor)?,
        }
        Ok(())
    }

    fn ofrece(&self) -> u64 {
        match &self.acceso {
            Acceso::Moderno(m) => {
                m.general.escribir32(comun::SELECCION_OFRECE, 0);
                let baja = m.general.leer32(comun::OFRECE);
                m.general.escribir32(comun::SELECCION_OFRECE, 1);
                u64::from(baja) | u64::from(m.general.leer32(comun::OFRECE)) << 32
            }
            Acceso::Antiguo(p) => u64::from(p.leer32(antiguo::OFRECE).unwrap_or(0)),
        }
    }

    fn msix_encendido(&self) -> bool {
        let c = Capacidades::de(&self.aparato);
        matches!(c.buscar(CAPACIDAD_MSIX), Ok(Some(p)) if c.leer16(p + 2).is_ok_and(|v| v & 0x8000 != 0))
    }

    /// El vector de una cola: propio si alcanzan; si no, comparten el último.
    /// El 0 es el de la configuración.
    fn vector_de(&self, cola: u16) -> u16 {
        if self.msix <= 1 { 0 } else { u32::from(cola).saturating_add(1).min(self.msix - 1) as u16 }
    }

    /// Crea y ata al aviso la interrupción del vector (o la línea) si no lo está.
    /// Una ya atada sigue con su aviso: quien comparte vector revisa todo.
    fn asegurar_interrupcion(&mut self, vector: u16, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        if self.msix == 0 {
            if self.linea.is_none() {
                let irq = self.aparato.interrupcion(ModoInterrupcion::Linea, 0).con("AparatoInterrupcion(INTx)")?;
                avisos.vincular(aviso, &irq)?;
                self.linea = Some(irq);
            }
            return Ok(());
        }
        let lugar = self.vectores.get_mut(usize::from(vector)).ok_or_else(|| Fallo::protocolo("vector virtio fuera de rango"))?;
        if lugar.is_none() {
            let irq = self.aparato.interrupcion(ModoInterrupcion::MsiX, u32::from(vector)).con("AparatoInterrupcion(MSI-X)")?;
            avisos.vincular(aviso, &irq)?;
            *lugar = Some(irq);
        }
        Ok(())
    }

    fn largo_maximo(&self, cola: u16) -> Result<u16, Fallo> {
        match &self.acceso {
            Acceso::Moderno(m) => {
                m.general.escribir16(comun::SELECCION_COLA, cola);
                Ok(m.general.leer16(comun::TAMANO))
            }
            Acceso::Antiguo(p) => {
                p.escribir16(antiguo::SELECCION, cola)?;
                p.leer16(antiguo::TAMANO)
            }
        }
    }

    fn activar(&mut self, cola: u16, d: ColaVirtio, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let vector = if self.msix == 0 { None } else { Some(self.vector_de(cola)) };
        self.asegurar_interrupcion(vector.unwrap_or(0), avisos, aviso)?;
        let mut notificar = 0usize;
        match &self.acceso {
            Acceso::Moderno(m) => {
                let g = &m.general;
                g.escribir16(comun::SELECCION_COLA, cola);
                g.escribir16(comun::TAMANO, d.cantidad);
                g.escribir64_partido(comun::DESCRIPTORES, d.descriptores);
                g.escribir64_partido(comun::DISPONIBLES, d.disponibles);
                g.escribir64_partido(comun::USADOS, d.usados);
                if let Some(v) = vector {
                    g.escribir16(comun::VECTOR_COLA, v);
                    if g.leer16(comun::VECTOR_COLA) != v {
                        return Err(Fallo::nuevo(Causa::Rechazado, format!("el aparato no admite el vector {} para la cola {}", v, cola)));
                    }
                }
                let lugar = u64::from(g.leer16(comun::DESPLAZAMIENTO_AVISO)) * u64::from(m.multiplicador);
                notificar = usize::try_from(lugar)
                    .ok()
                    .filter(|n| n % 2 == 0 && n.checked_add(2).is_some_and(|fin| fin <= m.avisar.largo()))
                    .ok_or_else(|| Fallo::protocolo(format!("el aviso de la cola {} queda fuera: {:#x}", cola, lugar)))?;
                g.escribir16(comun::ACTIVAR, 1);
            }
            Acceso::Antiguo(p) => {
                // El antiguo solo recibe la dirección del principio: las partes
                // tienen que estar donde las calcula él (2.7.2).
                let n = u64::from(d.cantidad);
                let disponibles = d.descriptores.saturating_add(16 * n);
                let usados = disponibles.saturating_add(6 + 2 * n).next_multiple_of(4096);
                if d.descriptores % 4096 != 0 || d.disponibles != disponibles || d.usados != usados {
                    return Err(Fallo::nuevo(Causa::Argumento, "la cola no tiene la disposición de los aparatos antiguos"));
                }
                let pagina = u32::try_from(d.descriptores / 4096)
                    .map_err(|_| Fallo::nuevo(Causa::NoSoportado, "la cola queda más arriba de lo que llega el aparato antiguo"))?;
                p.escribir16(antiguo::SELECCION, cola)?;
                if let Some(v) = vector {
                    p.escribir16(antiguo::VECTOR_COLA, v)?;
                    if p.leer16(antiguo::VECTOR_COLA)? != v {
                        return Err(Fallo::nuevo(Causa::Rechazado, format!("el aparato no admite el vector {} para la cola {}", v, cola)));
                    }
                }
                p.escribir32(antiguo::DIRECCION, pagina)?;
            }
        }
        self.activas.retain(|a| a.cola != cola);
        self.activas.push(Activa { cola, vector, aviso: notificar });
        Ok(())
    }

    fn confirmar(&self, cola: u16) -> Result<(), Fallo> {
        if self.msix == 0 {
            // Leer el estado de interrupción baja la línea (4.1.4.5).
            match &self.acceso {
                Acceso::Moderno(m) => {
                    let _ = m.isr.leer8(0);
                }
                Acceso::Antiguo(p) => {
                    let _ = p.leer8(antiguo::ISR)?;
                }
            }
            return match &self.linea {
                Some(irq) => irq.confirmar().con("InterrupcionConfirmar"),
                None => Ok(()),
            };
        }
        let vector = self.activas.iter().find(|a| a.cola == cola).and_then(|a| a.vector);
        let de_config = (self.config_vinculada && vector != Some(0)).then_some(0);
        for v in [vector, de_config].into_iter().flatten() {
            if let Some(Some(irq)) = self.vectores.get(usize::from(v)) {
                irq.confirmar().con("InterrupcionConfirmar")?;
            }
        }
        Ok(())
    }

    /// Dónde empieza la configuración propia en los puertos del antiguo: cambia
    /// al encender MSI-X.
    fn base_config(&self) -> u16 {
        if self.msix_encendido() { antiguo::CONFIG_CON_MSIX } else { antiguo::CONFIG }
    }

    fn cabe_en_config(&self, d: usize, largo: usize) -> Result<(), Fallo> {
        let hay = match &self.acceso {
            Acceso::Moderno(m) => m.config.as_ref().map_or(0, Registros::largo),
            Acceso::Antiguo(p) => usize::from(p.largo().saturating_sub(self.base_config())),
        };
        if d.checked_add(largo).is_none_or(|fin| fin > hay) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la configuración mide {} bytes: no hay {} en {}", hay, largo, d)));
        }
        Ok(())
    }

    /// Una pasada por la configuración, con accesos del ancho de cada campo.
    fn leer_campos(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        self.cabe_en_config(d, destino.len())?;
        match &self.acceso {
            Acceso::Moderno(m) => {
                let r = m.config.as_ref().ok_or_else(|| Fallo::no_soportado("la configuración del aparato"))?;
                match destino.len() {
                    2 if d % 2 == 0 => destino.copy_from_slice(&r.leer16(d).to_le_bytes()),
                    4 if d % 4 == 0 => destino.copy_from_slice(&r.leer32(d).to_le_bytes()),
                    8 if d % 4 == 0 => destino.copy_from_slice(&r.leer64_partido(d).to_le_bytes()),
                    _ => destino.iter_mut().enumerate().for_each(|(i, b)| *b = r.leer8(d + i)),
                }
            }
            Acceso::Antiguo(p) => {
                let base = usize::from(self.base_config()) + d;
                for (i, b) in destino.iter_mut().enumerate() {
                    let en = u16::try_from(base + i).map_err(|_| Fallo::protocolo("configuración virtio fuera de los puertos"))?;
                    *b = p.leer8(en)?;
                }
            }
        }
        Ok(())
    }

    fn leer_config(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        self.cabe_en_config(d, destino.len())?;
        let mut otra = vec![0u8; destino.len()];
        for _ in 0..16 {
            match &self.acceso {
                Acceso::Moderno(m) => {
                    let antes = m.general.leer8(comun::GENERACION);
                    self.leer_campos(d, destino)?;
                    if m.general.leer8(comun::GENERACION) == antes {
                        return Ok(());
                    }
                }
                // Sin generación: dos lecturas iguales (2.5.4).
                Acceso::Antiguo(_) => {
                    self.leer_campos(d, destino)?;
                    self.leer_campos(d, &mut otra)?;
                    if otra == destino {
                        return Ok(());
                    }
                }
            }
        }
        Err(Fallo::plazo("que la configuración virtio deje de cambiar"))
    }

    fn escribir_config(&self, d: usize, datos: &[u8]) -> Result<(), Fallo> {
        self.cabe_en_config(d, datos.len())?;
        match &self.acceso {
            Acceso::Moderno(m) => {
                let r = m.config.as_ref().ok_or_else(|| Fallo::no_soportado("la configuración del aparato"))?;
                match *datos {
                    [a, b] if d % 2 == 0 => r.escribir16(d, u16::from_le_bytes([a, b])),
                    [a, b, c, e] if d % 4 == 0 => r.escribir32(d, u32::from_le_bytes([a, b, c, e])),
                    _ => datos.iter().enumerate().for_each(|(i, &b)| r.escribir8(d + i, b)),
                }
            }
            Acceso::Antiguo(p) => {
                let base = usize::from(self.base_config()) + d;
                for (i, &b) in datos.iter().enumerate() {
                    let en = u16::try_from(base + i).map_err(|_| Fallo::protocolo("configuración virtio fuera de los puertos"))?;
                    p.escribir8(en, b)?;
                }
            }
        }
        Ok(())
    }

    fn presente(&self) -> bool {
        self.aparato.config_leer(0, 2).is_ok_and(|v| v != 0xFFFF)
    }

    fn describir(&self) -> String {
        format!(
            "virtio de tipo {} por PCI ({}), {} colas, {}, estado {:#04x}, características aceptadas {:#x}",
            self.tipo,
            match self.acceso {
                Acceso::Moderno(_) => "moderno",
                Acceso::Antiguo(_) => "antiguo",
            },
            self.colas,
            if self.msix == 0 { String::from("línea INTx") } else { format!("{} vectores MSI-X", self.msix) },
            self.leer_estado(),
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
        let d = self.0.tomar();
        let bits = match d.acceso {
            Acceso::Moderno(_) => 64,
            Acceso::Antiguo(_) => 44,
        };
        // Sin `ACCESS_PLATFORM` el anfitrión usa las direcciones físicas del
        // huésped, sin pasar por la IOMMU. Fuera de una máquina virtual no hay
        // dominio directo y vale el del aparato.
        if d.ofrece() & F_PLATAFORMA == 0
            && let Ok(dominio) = nv::anfitrion::dominio_directo()
        {
            return Ok(Dma::de(dominio, bits));
        }
        Dma::nuevo(&d.aparato, bits)
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        let mut d = self.0.tomar();
        d.poner_estado(0)?;
        espera::exigir("que el aparato virtio se reinicie", PLAZO_US, || d.leer_estado() == 0)?;
        d.activas.clear();
        d.vectores.iter_mut().for_each(|v| *v = None);
        d.linea = None;
        d.config_vinculada = false;
        d.aceptadas = 0;
        d.poner_estado(estado::RECONOCIDO)?;
        d.poner_estado(estado::RECONOCIDO | estado::CONDUCTOR)
    }

    fn ofrece(&self) -> u64 {
        self.0.tomar().ofrece()
    }

    fn aceptar(&self, caracteristicas: u64) -> Result<(), Fallo> {
        let mut d = self.0.tomar();
        let ofrece = d.ofrece();
        let aceptadas = (caracteristicas | F_VERSION_1) & ofrece;
        match &d.acceso {
            Acceso::Moderno(m) => {
                m.general.escribir32(comun::SELECCION_ACEPTA, 0);
                m.general.escribir32(comun::ACEPTA, aceptadas as u32);
                m.general.escribir32(comun::SELECCION_ACEPTA, 1);
                m.general.escribir32(comun::ACEPTA, (aceptadas >> 32) as u32);
                d.poner_estado(estado::RECONOCIDO | estado::CONDUCTOR | estado::ACUERDO)?;
                if d.leer_estado() & estado::ACUERDO == 0 {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("el aparato no acepta las características {:#x}", aceptadas)));
                }
            }
            Acceso::Antiguo(p) => p.escribir32(antiguo::ACEPTA, aceptadas as u32)?,
        }
        d.aceptadas = aceptadas;
        Ok(())
    }

    fn colas(&self) -> u16 {
        self.0.tomar().colas
    }

    fn largo_maximo(&self, cola: u16) -> Result<u16, Fallo> {
        self.0.tomar().largo_maximo(cola)
    }

    fn activar_cola(&self, cola: u16, donde: ColaVirtio, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.0.tomar().activar(cola, donde, avisos, aviso)
    }

    fn reiniciar_cola(&self, cola: u16) -> Result<(), Fallo> {
        let mut d = self.0.tomar();
        match &d.acceso {
            Acceso::Moderno(m) if d.aceptadas & F_REINICIO_DE_COLA != 0 && m.largo_general > comun::REINICIO_DE_COLA + 1 => {
                m.general.escribir16(comun::SELECCION_COLA, cola);
                m.general.escribir16(comun::REINICIO_DE_COLA, 1);
                espera::exigir("que la cola virtio se reinicie", PLAZO_US, || m.general.leer16(comun::REINICIO_DE_COLA) == 0)?;
            }
            _ => return Err(Fallo::no_soportado("reiniciar una sola cola virtio")),
        }
        d.activas.retain(|a| a.cola != cola);
        Ok(())
    }

    fn confirmar(&self, cola: u16) -> Result<(), Fallo> {
        self.0.tomar().confirmar(cola)
    }

    fn avisar(&self, cola: u16) {
        let d = self.0.tomar();
        let Some(activa) = d.activas.iter().find(|a| a.cola == cola) else { return };
        match &d.acceso {
            Acceso::Moderno(m) => m.avisar.escribir16(activa.aviso, cola),
            // Si el aparato ya no está, la próxima lectura lo dice.
            Acceso::Antiguo(p) => {
                let _ = p.escribir16(antiguo::AVISAR, cola);
            }
        }
    }

    fn listo(&self) -> Result<(), Fallo> {
        let d = self.0.tomar();
        d.poner_estado(d.leer_estado() | estado::EN_MARCHA)?;
        let s = d.leer_estado();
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
        let mut d = self.0.tomar();
        d.asegurar_interrupcion(0, avisos, aviso)?;
        if d.msix == 0 {
            return Ok(());
        }
        let puesto = match &d.acceso {
            Acceso::Moderno(m) => {
                m.general.escribir16(comun::VECTOR_CONFIG, 0);
                m.general.leer16(comun::VECTOR_CONFIG)
            }
            Acceso::Antiguo(p) => {
                p.escribir16(antiguo::VECTOR_CONFIG, 0)?;
                p.leer16(antiguo::VECTOR_CONFIG)?
            }
        };
        if puesto == SIN_VECTOR {
            return Err(Fallo::nuevo(Causa::Rechazado, "el aparato no admite avisar los cambios de configuración"));
        }
        d.config_vinculada = true;
        Ok(())
    }

    fn necesita_reinicio(&self) -> bool {
        let s = self.0.tomar().leer_estado();
        s == 0xFF || s & estado::PIDE_REINICIO != 0
    }
}

struct Modulo {
    nombre: String,
    diario: Vec<String>,
    dispositivo: Arc<Mutex<Dispositivo>>,
    ofrecido: bool,
}

impl Drop for Modulo {
    fn drop(&mut self) {
        let d = self.dispositivo.tomar();
        if d.presente() {
            if let Err(f) = d.poner_estado(0) {
                nv::eprintln!("{}: reiniciar el aparato: {}", self.nombre, f);
            }
            if let Err(e) = d.aparato.bus_maestro(false) {
                nv::eprintln!("{}: apagar el bus maestro: {} ({:?})", self.nombre, e.nombre(), e);
            }
        }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        self.dispositivo.tomar().describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        !self.dispositivo.tomar().presente()
    }

    fn suspender(&mut self) -> Vec<String> {
        // Los controladores de los tipos, que duermen antes, lo dejan quieto.
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let d = self.dispositivo.tomar();
        if !d.presente() {
            return Err(Fallo::ausente("el aparato virtio"));
        }
        d.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        if self.ofrecido {
            return Vec::new();
        }
        self.ofrecido = true;
        vec![(String::from("0"), Ofrecido::Virtio(Box::new(Transporte(Arc::clone(&self.dispositivo)))))]
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        Vec::new()
    }
}

/// Mapea la estructura de una capacidad. `None` si su BAR es de puertos.
fn estructura(aparato: &Aparato, bar: u8, desplazamiento: u32, largo: u32, alineada: u32) -> Result<Option<Registros>, Fallo> {
    if bar > 5 {
        return Ok(None);
    }
    let (memoria, tamano) = aparato.bar(u32::from(bar)).con(&format!("AparatoBar({})", bar))?;
    let Some(memoria) = memoria else { return Ok(None) };
    if largo == 0 || desplazamiento % alineada != 0 || u64::from(desplazamiento) + u64::from(largo) > tamano {
        return Err(Fallo::protocolo(format!("la estructura virtio {:#x}+{:#x} no cabe o está desalineada en el BAR {}", desplazamiento, largo, bar)));
    }
    // Las estructuras que se usan caben en una página; las de avisos, en 64 KiB.
    let largo = largo.min(0x1_0000);
    Registros::desde(memoria, desplazamiento as usize, largo as usize).map(Some)
}

fn moderno(aparato: &Aparato) -> Result<Option<Moderno>, Fallo> {
    let caps = Capacidades::de(aparato);
    let (mut general, mut avisar, mut isr, mut config) = (None, None, None, None);
    let mut largo_general = 0;
    let mut multiplicador = 0;
    let mut anterior = None;
    for _ in 0..48 {
        let Some(p) = caps.buscar_desde(0x09, anterior)? else { break };
        anterior = Some(p);
        let tipo = caps.leer8(p + 3)?;
        let bar = caps.leer8(p + 4)?;
        let desplazamiento = caps.leer32(p + 8)?;
        let largo = caps.leer32(p + 12)?;
        // La primera de cada tipo que se pueda usar manda.
        match tipo {
            CAP_COMUN if general.is_none() && largo as usize >= comun::MINIMO => {
                general = estructura(aparato, bar, desplazamiento, largo, 4)?;
                largo_general = largo as usize;
            }
            CAP_AVISAR if avisar.is_none() => {
                avisar = estructura(aparato, bar, desplazamiento, largo, 2)?;
                if avisar.is_some() {
                    multiplicador = caps.leer32(p + 16)?;
                }
            }
            CAP_ISR if isr.is_none() => isr = estructura(aparato, bar, desplazamiento, largo, 1)?,
            CAP_APARATO if config.is_none() => config = estructura(aparato, bar, desplazamiento, largo, 4)?,
            _ => {}
        }
    }
    match (general, avisar, isr) {
        (Some(general), Some(avisar), Some(isr)) => {
            Ok(Some(Moderno { general, largo_general, avisar, multiplicador, isr, config }))
        }
        _ => Ok(None),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let leer = |d: u32| aparato.config_leer(d, 2).con("AparatoConfigLeer").map(|v| v as u16);
    let numero = leer(0x02)?;
    // Moderno: 0x1040 + tipo. De transición: el tipo es el subsistema.
    let tipo = if numero >= 0x1040 { u32::from(numero - 0x1040) } else { u32::from(leer(0x2E)?) };
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let acceso = match moderno(&aparato)? {
        Some(m) => Acceso::Moderno(m),
        None if numero < 0x1040 => Acceso::Antiguo(de_bar(&aparato, 0, antiguo::CONFIG)?),
        None => return Err(Fallo::protocolo("un aparato virtio moderno sin sus estructuras en memoria")),
    };
    let msix = aparato.capacidad_interrupciones(ModoInterrupcion::MsiX).unwrap_or(0).min(MAX_VECTORES);
    let mut dispositivo = Dispositivo {
        aparato,
        acceso,
        tipo,
        colas: 0,
        msix,
        vectores: (0..msix).map(|_| None).collect(),
        linea: None,
        config_vinculada: false,
        activas: Vec::new(),
        aceptadas: 0,
    };
    dispositivo.colas = match &dispositivo.acceso {
        Acceso::Moderno(m) => m.general.leer16(comun::COLAS),
        Acceso::Antiguo(_) => {
            let mut n = 0;
            while n < MAX_COLAS && dispositivo.largo_maximo(n)? != 0 {
                n += 1;
            }
            n
        }
    };
    diario.anotar(format!("{}: {}", nombre, dispositivo.describir()));
    Ok(Box::new(Modulo {
        nombre,
        diario: diario.lineas().to_vec(),
        dispositivo: Arc::new(Mutex::new(dispositivo)),
        ofrecido: false,
    }))
}
