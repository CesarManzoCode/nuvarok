//! PCI virtual: el puente anfitrión con su configuración (puertos 0xCF8/0xCFC
//! y ECAM) y las funciones de su único bus, con BAR de memoria que el invitado
//! puede mover, lista de capacidades, MSI-X e INTx. No sabe de virtio: un
//! aparato se le entrega como `Dispositivo`.
//!
//! Candados: el de una función nunca se tiene mientras se llama a su
//! dispositivo, así que un dispositivo puede levantar interrupciones desde
//! dentro de su propio candado. `Linea`, `Mensajes` y `Bus` no deben volver a
//! entrar a la función desde esas llamadas.

use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;

use crate::Maquina;
use crate::interfaz::{AparatoVirtual, Bus, EspacioBus, Linea, Mensajes};
use crate::plataforma::mapa;

/// Primer puerto del mecanismo de configuración: dirección en 0xCF8 y datos en 0xCFC.
pub const PUERTO_DIRECCION: u64 = 0xCF8;
/// Bytes de la ventana ECAM de un bus: 256 funciones de 4096 bytes.
pub const LARGO_ECAM: u64 = 1 << 20;
/// Fabricante y aparato del puente anfitrión.
pub const PUENTE_FABRICANTE: u16 = 0x1B36;
pub const PUENTE_APARATO: u16 = 0x0008;

/// Registros y bits de la cabecera de configuración.
pub mod registro {
    pub const FABRICANTE: usize = 0x00;
    pub const APARATO: usize = 0x02;
    pub const ORDEN: usize = 0x04;
    pub const ESTADO: usize = 0x06;
    pub const REVISION: usize = 0x08;
    pub const TIPO_CABECERA: usize = 0x0E;
    pub const BAR0: usize = 0x10;
    pub const SUBFABRICANTE: usize = 0x2C;
    pub const SUBSISTEMA: usize = 0x2E;
    pub const CAPACIDADES: usize = 0x34;
    pub const LINEA_INTERRUPCION: usize = 0x3C;
    pub const PIN_INTERRUPCION: usize = 0x3D;

    pub const ORDEN_IO: u16 = 1 << 0;
    pub const ORDEN_MEMORIA: u16 = 1 << 1;
    pub const ORDEN_MAESTRO: u16 = 1 << 2;
    pub const ORDEN_SIN_INTX: u16 = 1 << 10;
    pub const ESTADO_INTX: u16 = 1 << 3;
    pub const ESTADO_CAPACIDADES: u16 = 1 << 4;

    /// Identificadores de capacidad.
    pub const CAP_DEL_FABRICANTE: u8 = 0x09;
    pub const CAP_MSIX: u8 = 0x11;

    pub const MSIX_ENMASCARADO: u16 = 1 << 14;
    pub const MSIX_ACTIVO: u16 = 1 << 15;
}

/// Lo que identifica a una función.
#[derive(Clone, Copy, Debug)]
pub struct Identidad {
    pub fabricante: u16,
    pub aparato: u16,
    pub revision: u8,
    /// Clase, subclase e interfaz en los 24 bits bajos.
    pub clase: u32,
    pub subfabricante: u16,
    pub subsistema: u16,
}

/// Un BAR de memoria. El largo es una potencia de dos de al menos 16.
#[derive(Clone, Copy, Debug)]
pub struct DefBar {
    pub indice: u8,
    pub largo: u64,
    /// Ocupa dos registros (`indice` e `indice + 1`).
    pub de_64: bool,
}

/// Una capacidad propia del dispositivo: `cuerpo` es lo que sigue a los bytes
/// de identificador y siguiente; `mascara` dice qué bits puede escribir el
/// invitado (vacía: ninguno).
#[derive(Clone, Debug)]
pub struct Capacidad {
    pub id: u8,
    pub cuerpo: Vec<u8>,
    pub mascara: Vec<u8>,
}

/// Lo que hay detrás de una función.
pub trait Dispositivo: Send + Sync {
    fn nombre(&self) -> String;
    /// Se llama una vez, con la función que lo representa en el bus.
    fn conectado(&self, funcion: Weak<Funcion>);
    fn leer_bar(&self, bar: u8, desplazamiento: u64, datos: &mut [u8]);
    fn escribir_bar(&self, bar: u8, desplazamiento: u64, datos: &[u8]);
    /// Después de una lectura de configuración, con una copia de la cabecera:
    /// permite capacidades cuyo contenido calcula el dispositivo.
    fn leer_configuracion(&self, _copia: &[u8; 256], _desde: usize, _datos: &mut [u8]) {}
    /// Después de una escritura de configuración, ya aplicada a la copia.
    fn escribir_configuracion(&self, _copia: &[u8; 256], _desde: usize, _datos: &[u8]) {}
    /// La máquina se reinicia: el dispositivo vuelve a su estado de encendido.
    fn reiniciar(&self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorPci {
    /// No quedan números de aparato en el bus.
    BusLleno,
    /// Un BAR mal formado o que se repite.
    BarInvalido,
    /// No queda lugar en la ventana de memoria para los BAR.
    SinEspacio,
    /// Las capacidades no caben en los 256 bytes de la cabecera.
    CapacidadesNoCaben,
    /// MSI-X admite de 1 a 2048 vectores.
    VectoresInvalidos,
    /// El bus de la máquina ya tiene ocupado el rango del puente.
    RangoOcupado,
}

/// Una línea INTx compartida por varias funciones: queda arriba mientras
/// alguna la tenga levantada.
struct LineaCompartida {
    linea: Arc<dyn Linea>,
    cuenta: Mutex<u32>,
}

impl LineaCompartida {
    fn cambiar(&self, sube: bool) {
        let mut cuenta = self.cuenta.tomar();
        if sube {
            *cuenta += 1;
            if *cuenta == 1 {
                self.linea.nivel(true);
            }
        } else if *cuenta > 0 {
            *cuenta -= 1;
            if *cuenta == 0 {
                self.linea.nivel(false);
            }
        }
    }
}

struct Msix {
    /// Desplazamiento de la capacidad en la cabecera.
    capacidad: usize,
    bar: u8,
    desplazamiento_pendientes: u64,
    /// Cuatro palabras por vector: dirección baja, alta, dato y control.
    tabla: Vec<u32>,
    pendientes: Vec<u64>,
}

struct Bar {
    definicion: DefBar,
    /// Dónde está puesto en el bus de la máquina.
    puesto: Option<u64>,
}

struct Interna {
    cabecera: [u8; 256],
    /// Como quedó al agregarla: a eso vuelve con el reinicio.
    inicial: [u8; 256],
    mascara: [u8; 256],
    bars: Vec<Bar>,
    msix: Option<Msix>,
    intx_pedida: bool,
    intx_arriba: bool,
    libre_capacidad: usize,
    ultima_capacidad: usize,
}

impl Interna {
    fn u16_en(&self, desde: usize) -> u16 {
        u16::from_le_bytes([self.cabecera[desde], self.cabecera[desde + 1]])
    }

    fn u32_en(&self, desde: usize) -> u32 {
        u32::from_le_bytes([self.cabecera[desde], self.cabecera[desde + 1], self.cabecera[desde + 2], self.cabecera[desde + 3]])
    }

    fn poner(&mut self, desde: usize, bytes: &[u8]) {
        self.cabecera[desde..desde + bytes.len()].copy_from_slice(bytes);
    }

    fn base_bar(&self, b: &DefBar) -> u64 {
        let desde = registro::BAR0 + 4 * usize::from(b.indice);
        let mut base = u64::from(self.u32_en(desde) & !0xF);
        if b.de_64 {
            base |= u64::from(self.u32_en(desde + 4)) << 32;
        }
        base
    }

    fn msix_control(&self) -> u16 {
        self.msix.as_ref().map_or(0, |m| self.u16_en(m.capacidad + 2))
    }

    fn agregar_capacidad(&mut self, id: u8, cuerpo: &[u8], mascara: &[u8]) -> Result<usize, ErrorPci> {
        let largo = (2 + cuerpo.len() + 3) & !3;
        let desde = self.libre_capacidad;
        if desde + largo > 256 {
            return Err(ErrorPci::CapacidadesNoCaben);
        }
        self.cabecera[desde] = id;
        self.cabecera[desde + 1] = 0;
        self.poner(desde + 2, cuerpo);
        self.mascara[desde + 2..desde + 2 + mascara.len().min(cuerpo.len())]
            .copy_from_slice(&mascara[..mascara.len().min(cuerpo.len())]);
        if self.ultima_capacidad == 0 {
            self.cabecera[registro::CAPACIDADES] = desde as u8;
            let estado = self.u16_en(registro::ESTADO) | registro::ESTADO_CAPACIDADES;
            self.poner(registro::ESTADO, &estado.to_le_bytes());
        } else {
            self.cabecera[self.ultima_capacidad + 1] = desde as u8;
        }
        self.ultima_capacidad = desde;
        self.libre_capacidad = desde + largo;
        Ok(desde)
    }
}

/// Una función del bus PCI virtual.
pub struct Funcion {
    nombre: String,
    /// Número de aparato (5 bits) y de función (3 bits).
    pub devfn: u8,
    interna: Mutex<Interna>,
    dispositivo: Option<Arc<dyn Dispositivo>>,
    bus: Arc<dyn Bus>,
    mensajes: Arc<dyn Mensajes>,
    linea: Arc<LineaCompartida>,
}

/// El rango de un BAR en el bus de la máquina.
struct RangoBar {
    nombre: String,
    funcion: Weak<Funcion>,
    bar: u8,
}

impl AparatoVirtual for RangoBar {
    fn nombre(&self) -> &str {
        &self.nombre
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        match self.funcion.upgrade() {
            Some(f) => f.leer_bar(self.bar, desplazamiento, datos),
            None => datos.fill(0xFF),
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        if let Some(f) = self.funcion.upgrade() {
            f.escribir_bar(self.bar, desplazamiento, datos);
        }
    }
}

impl Funcion {
    pub fn nombre(&self) -> &str {
        &self.nombre
    }

    /// Si el invitado le permitió ser maestro del bus (leer y escribir su
    /// memoria y mandar MSI).
    pub fn maestro(&self) -> bool {
        self.interna.tomar().u16_en(registro::ORDEN) & registro::ORDEN_MAESTRO != 0
    }

    pub fn msix_activo(&self) -> bool {
        self.interna.tomar().msix_control() & registro::MSIX_ACTIVO != 0
    }

    /// La línea INTx que le tocó (lo que dice el registro de línea).
    pub fn linea_interrupcion(&self) -> u8 {
        self.interna.tomar().cabecera[registro::LINEA_INTERRUPCION]
    }

    /// Dónde está puesto un BAR en el bus de la máquina, si lo está.
    pub fn base_de_bar(&self, indice: u8) -> Option<u64> {
        self.interna.tomar().bars.iter().find(|b| b.definicion.indice == indice).and_then(|b| b.puesto)
    }

    /// Manda el mensaje del vector. Si está enmascarado (o la función no es
    /// maestra) queda pendiente. Un vector fuera de la tabla se ignora.
    pub fn disparar(&self, vector: u16) {
        let mut i = self.interna.tomar();
        let control = i.msix_control();
        if control & registro::MSIX_ACTIVO == 0 {
            return;
        }
        let maestro = i.u16_en(registro::ORDEN) & registro::ORDEN_MAESTRO != 0;
        let Some(m) = i.msix.as_mut() else { return };
        let v = usize::from(vector);
        if v * 4 >= m.tabla.len() {
            return;
        }
        if !maestro || control & registro::MSIX_ENMASCARADO != 0 || m.tabla[v * 4 + 3] & 1 != 0 {
            m.pendientes[v / 64] |= 1 << (v % 64);
            return;
        }
        let direccion = u64::from(m.tabla[v * 4]) | u64::from(m.tabla[v * 4 + 1]) << 32;
        self.mensajes.enviar(direccion, m.tabla[v * 4 + 2]);
    }

    /// El dispositivo levanta o baja su interrupción INTx. No llega a la línea
    /// con MSI-X activo o con INTx apagada en el registro de orden.
    pub fn intx(&self, pedida: bool) {
        let mut i = self.interna.tomar();
        i.intx_pedida = pedida;
        self.ajustar_intx(&mut i);
    }

    fn ajustar_intx(&self, i: &mut Interna) {
        let mut estado = i.u16_en(registro::ESTADO) & !registro::ESTADO_INTX;
        if i.intx_pedida {
            estado |= registro::ESTADO_INTX;
        }
        i.poner(registro::ESTADO, &estado.to_le_bytes());
        let arriba = i.intx_pedida
            && i.u16_en(registro::ORDEN) & registro::ORDEN_SIN_INTX == 0
            && i.msix_control() & registro::MSIX_ACTIVO == 0;
        if arriba != i.intx_arriba {
            i.intx_arriba = arriba;
            self.linea.cambiar(arriba);
        }
    }

    fn entregar_pendientes(&self, i: &mut Interna) {
        let control = i.msix_control();
        let maestro = i.u16_en(registro::ORDEN) & registro::ORDEN_MAESTRO != 0;
        if !maestro || control & registro::MSIX_ACTIVO == 0 || control & registro::MSIX_ENMASCARADO != 0 {
            return;
        }
        let Some(m) = i.msix.as_mut() else { return };
        for v in 0..m.tabla.len() / 4 {
            if m.pendientes[v / 64] & 1 << (v % 64) != 0 && m.tabla[v * 4 + 3] & 1 == 0 {
                m.pendientes[v / 64] &= !(1 << (v % 64));
                let direccion = u64::from(m.tabla[v * 4]) | u64::from(m.tabla[v * 4 + 1]) << 32;
                self.mensajes.enviar(direccion, m.tabla[v * 4 + 2]);
            }
        }
    }

    /// Pone en el bus cada BAR donde dice su registro. Uno que se pisa con otro
    /// queda sin poner hasta que alguno cambie.
    fn reubicar(self: &Arc<Self>) {
        let mut i = self.interna.tomar();
        let memoria = i.u16_en(registro::ORDEN) & registro::ORDEN_MEMORIA != 0;
        for n in 0..i.bars.len() {
            let definicion = i.bars[n].definicion;
            let base = i.base_bar(&definicion);
            let debe = (memoria && base != 0 && base.checked_add(definicion.largo).is_some()).then_some(base);
            if i.bars[n].puesto == debe {
                continue;
            }
            if let Some(vieja) = i.bars[n].puesto.take() {
                self.bus.quitar(EspacioBus::Mmio, vieja);
            }
            if let Some(nueva) = debe {
                let rango = Arc::new(RangoBar {
                    nombre: format!("{} BAR{}", self.nombre, definicion.indice),
                    funcion: Arc::downgrade(self),
                    bar: definicion.indice,
                });
                if self.bus.agregar(EspacioBus::Mmio, nueva, definicion.largo, rango) {
                    i.bars[n].puesto = Some(nueva);
                }
            }
        }
    }

    fn retirar(&self) {
        let mut i = self.interna.tomar();
        for b in i.bars.iter_mut() {
            if let Some(base) = b.puesto.take() {
                self.bus.quitar(EspacioBus::Mmio, base);
            }
        }
        i.intx_pedida = false;
        self.ajustar_intx(&mut i);
    }

    /// RESET de la placa: la cabecera, los BAR, MSI-X, INTx y el dispositivo
    /// vuelven a como estaban al agregarla.
    fn reiniciar(self: &Arc<Self>) {
        if let Some(d) = &self.dispositivo {
            d.reiniciar();
        }
        {
            let mut i = self.interna.tomar();
            i.cabecera = i.inicial;
            if let Some(m) = i.msix.as_mut() {
                for (n, v) in m.tabla.iter_mut().enumerate() {
                    *v = u32::from(n % 4 == 3);
                }
                m.pendientes.fill(0);
            }
            i.intx_pedida = false;
            self.ajustar_intx(&mut i);
        }
        self.reubicar();
    }

    /// Lee la configuración (hasta el byte 4095; lo que no existe es cero).
    pub fn leer_configuracion(&self, desde: usize, datos: &mut [u8]) {
        let copia = self.interna.tomar().cabecera;
        for (k, d) in datos.iter_mut().enumerate() {
            *d = copia.get(desde + k).copied().unwrap_or(0);
        }
        if let Some(dispositivo) = &self.dispositivo {
            if desde < 256 {
                dispositivo.leer_configuracion(&copia, desde, datos);
            }
        }
    }

    /// Escribe la configuración respetando qué bits son escribibles.
    fn escribir_configuracion(self: &Arc<Self>, desde: usize, datos: &[u8]) {
        if desde >= 256 {
            return;
        }
        let copia = {
            let mut i = self.interna.tomar();
            for (k, &v) in datos.iter().enumerate() {
                let p = desde + k;
                if p < 256 {
                    i.cabecera[p] = (i.cabecera[p] & !i.mascara[p]) | (v & i.mascara[p]);
                }
            }
            self.ajustar_intx(&mut i);
            self.entregar_pendientes(&mut i);
            i.cabecera
        };
        if let Some(dispositivo) = &self.dispositivo {
            dispositivo.escribir_configuracion(&copia, desde, datos);
        }
    }

    fn leer_bar(&self, bar: u8, desplazamiento: u64, datos: &mut [u8]) {
        {
            let i = self.interna.tomar();
            if let Some(m) = i.msix.as_ref().filter(|m| m.bar == bar) {
                leer_msix(m, desplazamiento, datos);
                return;
            }
        }
        match &self.dispositivo {
            Some(d) => d.leer_bar(bar, desplazamiento, datos),
            None => datos.fill(0xFF),
        }
    }

    fn escribir_bar(&self, bar: u8, desplazamiento: u64, datos: &[u8]) {
        {
            let mut i = self.interna.tomar();
            if i.msix.as_ref().is_some_and(|m| m.bar == bar) {
                if let Some(m) = i.msix.as_mut() {
                    escribir_msix(m, desplazamiento, datos);
                }
                self.entregar_pendientes(&mut i);
                return;
            }
        }
        if let Some(d) = &self.dispositivo {
            d.escribir_bar(bar, desplazamiento, datos);
        }
    }

    /// Acceso a un BAR por fuera del bus (la ventana de una capacidad).
    pub fn acceder_bar(&self, bar: u8, desplazamiento: u64, datos: &mut [u8], escribir: bool) {
        let cabe = self.interna.tomar().bars.iter().any(|b| {
            b.definicion.indice == bar
                && desplazamiento.checked_add(datos.len() as u64).is_some_and(|f| f <= b.definicion.largo)
        });
        if !cabe {
            if !escribir {
                datos.fill(0xFF);
            }
        } else if escribir {
            self.escribir_bar(bar, desplazamiento, datos);
        } else {
            self.leer_bar(bar, desplazamiento, datos);
        }
    }
}

fn leer_msix(m: &Msix, desplazamiento: u64, datos: &mut [u8]) {
    for (k, d) in datos.iter_mut().enumerate() {
        let p = desplazamiento.saturating_add(k as u64);
        *d = if p < (m.tabla.len() * 4) as u64 {
            (m.tabla[p as usize / 4] >> (8 * (p % 4))) as u8
        } else if p >= m.desplazamiento_pendientes && p - m.desplazamiento_pendientes < (m.pendientes.len() * 8) as u64 {
            let q = p - m.desplazamiento_pendientes;
            (m.pendientes[q as usize / 8] >> (8 * (q % 8))) as u8
        } else {
            0
        };
    }
}

fn escribir_msix(m: &mut Msix, desplazamiento: u64, datos: &[u8]) {
    // La especificación pide accesos alineados de 4 u 8 bytes; los demás se ignoran.
    if desplazamiento % 4 != 0 || (datos.len() != 4 && datos.len() != 8) {
        return;
    }
    for (k, trozo) in datos.chunks_exact(4).enumerate() {
        let n = (desplazamiento / 4) as usize + k;
        if n < m.tabla.len() {
            let v = u32::from_le_bytes([trozo[0], trozo[1], trozo[2], trozo[3]]);
            m.tabla[n] = if n % 4 == 3 { v & 1 } else { v };
        }
    }
}

/// Qué pone el monitor al crear el puente.
pub struct ConfigPuente {
    /// Dónde va la ventana ECAM del bus 0; `None` para no ofrecerla.
    pub ecam: Option<u64>,
    /// Ventana de memoria donde el puente coloca los BAR antes de que el
    /// invitado arranque (base y largo).
    pub ventana: (u64, u64),
    /// Las cuatro líneas INTx y el número de IRQ de cada una.
    pub lineas: [(Arc<dyn Linea>, u8); 4],
}

struct Tabla {
    funciones: Vec<Arc<Funcion>>,
    /// Primera dirección libre de la ventana de memoria.
    libre: u64,
}

/// El puente anfitrión y su bus 0.
pub struct Puente {
    bus: Arc<dyn Bus>,
    mensajes: Arc<dyn Mensajes>,
    ecam: Option<u64>,
    fin_ventana: u64,
    lineas: Vec<(Arc<LineaCompartida>, u8)>,
    direccion: AtomicU32,
    tabla: Mutex<Tabla>,
}

struct PuertosPuente(Weak<Puente>);
struct EcamPuente(Weak<Puente>);

impl AparatoVirtual for PuertosPuente {
    fn nombre(&self) -> &str {
        "puertos de configuración PCI"
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        datos.fill(0xFF);
        let Some(p) = self.0.upgrade() else { return };
        let direccion = p.direccion.load(Ordering::Acquire);
        if desplazamiento == 0 && datos.len() == 4 {
            datos.copy_from_slice(&direccion.to_le_bytes());
        } else if (4..8).contains(&desplazamiento) && desplazamiento + datos.len() as u64 <= 8 {
            if let Some((f, registro)) = p.apuntada(direccion) {
                f.leer_configuracion(registro + desplazamiento as usize - 4, datos);
            }
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        let Some(p) = self.0.upgrade() else { return };
        if desplazamiento == 0 && datos.len() == 4 {
            let v = u32::from_le_bytes([datos[0], datos[1], datos[2], datos[3]]);
            p.direccion.store(v & 0x80FF_FFFC, Ordering::Release);
        } else if (4..8).contains(&desplazamiento) && desplazamiento + datos.len() as u64 <= 8 {
            if let Some((f, registro)) = p.apuntada(p.direccion.load(Ordering::Acquire)) {
                p.escribir(&f, registro + desplazamiento as usize - 4, datos);
            }
        }
    }

    // Los puertos están siempre en el bus: con ellos se reinicia todo una vez.
    fn reiniciar(&self) {
        if let Some(p) = self.0.upgrade() {
            p.reiniciar();
        }
    }
}

impl AparatoVirtual for EcamPuente {
    fn nombre(&self) -> &str {
        "ECAM"
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        datos.fill(0xFF);
        let Some(p) = self.0.upgrade() else { return };
        let registro = (desplazamiento & 0xFFF) as usize;
        if desplazamiento < LARGO_ECAM && registro + datos.len() <= 4096 {
            if let Some(f) = p.funcion((desplazamiento >> 12) as u8) {
                f.leer_configuracion(registro, datos);
            }
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        let Some(p) = self.0.upgrade() else { return };
        let registro = (desplazamiento & 0xFFF) as usize;
        if desplazamiento < LARGO_ECAM && registro + datos.len() <= 4096 {
            if let Some(f) = p.funcion((desplazamiento >> 12) as u8) {
                p.escribir(&f, registro, datos);
            }
        }
    }
}

impl Puente {
    /// Crea el puente, lo pone en el bus de la máquina (puertos y ECAM) y su
    /// propia función en 00:00.0.
    pub fn nuevo(bus: Arc<dyn Bus>, mensajes: Arc<dyn Mensajes>, config: ConfigPuente) -> Result<Arc<Puente>, ErrorPci> {
        let lineas = config
            .lineas
            .into_iter()
            .map(|(linea, irq)| (Arc::new(LineaCompartida { linea, cuenta: Mutex::new(0) }), irq))
            .collect();
        let (base, largo) = config.ventana;
        let puente = Arc::new(Puente {
            bus: bus.clone(),
            mensajes,
            ecam: config.ecam,
            fin_ventana: base.saturating_add(largo),
            lineas,
            direccion: AtomicU32::new(0),
            tabla: Mutex::new(Tabla { funciones: Vec::new(), libre: base }),
        });
        if !bus.agregar(EspacioBus::Puertos, PUERTO_DIRECCION, 8, Arc::new(PuertosPuente(Arc::downgrade(&puente)))) {
            return Err(ErrorPci::RangoOcupado);
        }
        if let Some(ecam) = config.ecam {
            if !bus.agregar(EspacioBus::Mmio, ecam, LARGO_ECAM, Arc::new(EcamPuente(Arc::downgrade(&puente)))) {
                bus.quitar(EspacioBus::Puertos, PUERTO_DIRECCION);
                return Err(ErrorPci::RangoOcupado);
            }
        }
        let propio = Identidad {
            fabricante: PUENTE_FABRICANTE,
            aparato: PUENTE_APARATO,
            revision: 0,
            clase: 0x06_00_00,
            subfabricante: PUENTE_FABRICANTE,
            subsistema: 0,
        };
        puente.crear(propio, None, &[], &[], None)?;
        Ok(puente)
    }

    /// Agrega un dispositivo en el primer número libre. Con `msix` (BAR y
    /// cantidad de vectores) el puente pone la capacidad y la tabla.
    pub fn agregar(
        &self,
        identidad: Identidad,
        dispositivo: Arc<dyn Dispositivo>,
        bars: &[DefBar],
        capacidades: &[Capacidad],
        msix: Option<(u8, u16)>,
    ) -> Result<Arc<Funcion>, ErrorPci> {
        self.crear(identidad, Some(dispositivo), bars, capacidades, msix)
    }

    fn crear(
        &self,
        identidad: Identidad,
        dispositivo: Option<Arc<dyn Dispositivo>>,
        bars: &[DefBar],
        capacidades: &[Capacidad],
        msix: Option<(u8, u16)>,
    ) -> Result<Arc<Funcion>, ErrorPci> {
        let mut tabla = self.tabla.tomar();
        let numero = tabla.funciones.len();
        if numero >= 32 {
            return Err(ErrorPci::BusLleno);
        }
        let devfn = (numero as u8) << 3;
        let mut i = Interna {
            cabecera: [0; 256],
            inicial: [0; 256],
            mascara: [0; 256],
            bars: Vec::new(),
            msix: None,
            intx_pedida: false,
            intx_arriba: false,
            libre_capacidad: 0x40,
            ultima_capacidad: 0,
        };
        i.poner(registro::FABRICANTE, &identidad.fabricante.to_le_bytes());
        i.poner(registro::APARATO, &identidad.aparato.to_le_bytes());
        let clase = identidad.clase.to_le_bytes();
        i.poner(registro::REVISION, &[identidad.revision, clase[0], clase[1], clase[2]]);
        i.poner(registro::SUBFABRICANTE, &identidad.subfabricante.to_le_bytes());
        i.poner(registro::SUBSISTEMA, &identidad.subsistema.to_le_bytes());
        // Tamaño de línea de caché y temporizador de latencia: el invitado los escribe y no hacen nada.
        i.mascara[0x0C] = 0xFF;
        i.mascara[0x0D] = 0xFF;
        let orden = registro::ORDEN_IO | registro::ORDEN_MEMORIA | registro::ORDEN_MAESTRO | registro::ORDEN_SIN_INTX;
        i.mascara[registro::ORDEN..registro::ORDEN + 2].copy_from_slice(&orden.to_le_bytes());
        let pin = numero % 4;
        let (linea, irq) = &self.lineas[pin];
        if dispositivo.is_some() {
            i.cabecera[registro::LINEA_INTERRUPCION] = *irq;
            i.mascara[registro::LINEA_INTERRUPCION] = 0xFF;
            i.cabecera[registro::PIN_INTERRUPCION] = 1;
        }

        for c in capacidades {
            i.agregar_capacidad(c.id, &c.cuerpo, &c.mascara)?;
        }
        let mut todos: Vec<DefBar> = bars.to_vec();
        if let Some((bar, vectores)) = msix {
            if vectores == 0 || vectores > 2048 {
                return Err(ErrorPci::VectoresInvalidos);
            }
            let largo_tabla = u64::from(vectores) * 16;
            let desplazamiento_pendientes = (largo_tabla + 0x7FF) & !0x7FF;
            let largo_bar = (desplazamiento_pendientes + 0x800).next_power_of_two().max(4096);
            let mut cuerpo = Vec::new();
            cuerpo.extend_from_slice(&(vectores - 1).to_le_bytes());
            cuerpo.extend_from_slice(&u32::from(bar).to_le_bytes());
            cuerpo.extend_from_slice(&(desplazamiento_pendientes as u32 | u32::from(bar)).to_le_bytes());
            let mascara = (registro::MSIX_ACTIVO | registro::MSIX_ENMASCARADO).to_le_bytes();
            let capacidad = i.agregar_capacidad(registro::CAP_MSIX, &cuerpo, &mascara)?;
            let mut lineas_tabla = vec![0u32; usize::from(vectores) * 4];
            for v in lineas_tabla.chunks_exact_mut(4) {
                v[3] = 1;
            }
            i.msix = Some(Msix {
                capacidad,
                bar,
                desplazamiento_pendientes,
                tabla: lineas_tabla,
                pendientes: vec![0; usize::from(vectores).div_ceil(64)],
            });
            todos.push(DefBar { indice: bar, largo: largo_bar, de_64: false });
        }
        let mut ocupados = [false; 6];
        for b in &todos {
            let registros = if b.de_64 { 2 } else { 1 };
            let primero = usize::from(b.indice);
            if b.largo < 16
                || !b.largo.is_power_of_two()
                || primero + registros > 6
                || ocupados[primero..primero + registros].iter().any(|&o| o)
                || (!b.de_64 && b.largo > 1 << 31)
            {
                return Err(ErrorPci::BarInvalido);
            }
            ocupados[primero..primero + registros].iter_mut().for_each(|o| *o = true);
            // Alineado a su propio tamaño y al menos a una página.
            let paso = b.largo.max(4096);
            let base = tabla.libre.checked_next_multiple_of(paso).ok_or(ErrorPci::SinEspacio)?;
            let fin = base.checked_add(paso).ok_or(ErrorPci::SinEspacio)?;
            if fin > self.fin_ventana || (!b.de_64 && fin > 1 << 32) {
                return Err(ErrorPci::SinEspacio);
            }
            tabla.libre = fin;
            let desde = registro::BAR0 + 4 * primero;
            // Escribir todos unos y releer da el tamaño: los bits bajo él no se escriben.
            let mascara = !(b.largo - 1);
            i.poner(desde, &(base as u32 | if b.de_64 { 0x4 } else { 0 }).to_le_bytes());
            i.mascara[desde..desde + 4].copy_from_slice(&((mascara as u32) & !0xF).to_le_bytes());
            if b.de_64 {
                i.poner(desde + 4, &((base >> 32) as u32).to_le_bytes());
                i.mascara[desde + 4..desde + 8].copy_from_slice(&((mascara >> 32) as u32).to_le_bytes());
            }
            i.bars.push(Bar { definicion: *b, puesto: None });
        }
        if !i.bars.is_empty() {
            // Como lo deja el firmware: la memoria decodificada y sin ser maestra.
            let orden = registro::ORDEN_MEMORIA.to_le_bytes();
            i.poner(registro::ORDEN, &orden);
        }

        i.inicial = i.cabecera;
        let nombre = dispositivo.as_ref().map_or_else(|| String::from("puente anfitrión"), |d| d.nombre());
        let funcion = Arc::new(Funcion {
            nombre,
            devfn,
            interna: Mutex::new(i),
            dispositivo: dispositivo.clone(),
            bus: self.bus.clone(),
            mensajes: self.mensajes.clone(),
            linea: linea.clone(),
        });
        tabla.funciones.push(funcion.clone());
        drop(tabla);
        funcion.reubicar();
        if let Some(d) = dispositivo {
            d.conectado(Arc::downgrade(&funcion));
        }
        Ok(funcion)
    }

    /// El puente sobre una máquina virtual, con la disposición de
    /// `plataforma::mapa`: ECAM, ventana de BAR y las cuatro líneas INTx.
    pub fn en_maquina(maquina: &Maquina) -> Result<Arc<Puente>, ErrorPci> {
        let lineas = core::array::from_fn(|p| {
            let gsi = mapa::GSI_PCI + p as u32;
            (maquina.linea(gsi), gsi as u8)
        });
        let config = ConfigPuente { ecam: Some(mapa::ECAM_BASE), ventana: (mapa::PCI_MMIO_BASE, mapa::PCI_MMIO_LARGO), lineas };
        Puente::nuevo(maquina.bus(), maquina.mensajes(), config)
    }

    /// RESET de la placa en el puente y en cada función.
    pub fn reiniciar(&self) {
        self.direccion.store(0, Ordering::Release);
        let funciones: Vec<Arc<Funcion>> = self.tabla.tomar().funciones.clone();
        for f in &funciones {
            f.reiniciar();
        }
        // Lo que no se pudo poner mientras otro ocupaba su rango.
        for f in &funciones {
            f.reubicar();
        }
    }

    /// La función en ese número de aparato y función.
    pub fn funcion(&self, devfn: u8) -> Option<Arc<Funcion>> {
        self.tabla.tomar().funciones.iter().find(|f| f.devfn == devfn).cloned()
    }

    fn apuntada(&self, direccion: u32) -> Option<(Arc<Funcion>, usize)> {
        if direccion & 0x8000_0000 == 0 || direccion >> 16 & 0xFF != 0 {
            return None;
        }
        Some((self.funcion((direccion >> 8) as u8)?, (direccion & 0xFC) as usize))
    }

    fn escribir(&self, funcion: &Arc<Funcion>, desde: usize, datos: &[u8]) {
        funcion.escribir_configuracion(desde, datos);
        // Un cambio puede dejar libre un rango que otro BAR esperaba.
        let toca_bar = desde < registro::BAR0 + 24 && desde + datos.len() > registro::BAR0;
        let toca_orden = desde < registro::ORDEN + 2 && desde + datos.len() > registro::ORDEN;
        if toca_bar || toca_orden {
            funcion.reubicar();
            let funciones: Vec<Arc<Funcion>> = self.tabla.tomar().funciones.clone();
            for f in funciones {
                f.reubicar();
            }
        }
    }

    /// Escribe la configuración de una función como lo haría el invitado.
    pub fn escribir_configuracion(&self, devfn: u8, desde: usize, datos: &[u8]) {
        if let Some(f) = self.funcion(devfn) {
            self.escribir(&f, desde, datos);
        }
    }

    /// La base de la ventana ECAM, para describirla en las tablas ACPI (MCFG).
    pub fn ecam(&self) -> Option<u64> {
        self.ecam
    }

    /// Quita del bus de la máquina todo lo que el puente puso.
    pub fn apagar(&self) {
        let funciones: Vec<Arc<Funcion>> = self.tabla.tomar().funciones.clone();
        for f in funciones {
            f.retirar();
        }
        self.bus.quitar(EspacioBus::Puertos, PUERTO_DIRECCION);
        if let Some(ecam) = self.ecam {
            self.bus.quitar(EspacioBus::Mmio, ecam);
        }
    }
}
