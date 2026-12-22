//! virtio 1.2 sobre PCI (solo el formato moderno): las capacidades, la
//! configuración común, los avisos, el registro de interrupción, la
//! negociación de características, el reinicio (del aparato y de una cola) y
//! las interrupciones por MSI-X o INTx. Cada tipo de aparato es un `Modelo`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;

use crate::interfaz::MemoriaInvitado;
use crate::pci::{Capacidad, DefBar, Dispositivo, ErrorPci, Funcion, Identidad, Puente, registro};

use super::Falla;
use super::cola::{Cadena, Cola};

pub const FABRICANTE: u16 = 0x1AF4;
/// El identificador PCI de un aparato moderno es este más su tipo.
pub const APARATO_BASE: u16 = 0x1040;

/// Bits del registro de estado.
pub mod estado {
    pub const RECONOCIDO: u8 = 1;
    pub const CONDUCTOR: u8 = 2;
    pub const CONDUCTOR_LISTO: u8 = 4;
    pub const CARACTERISTICAS_LISTAS: u8 = 8;
    pub const NECESITA_REINICIO: u8 = 0x40;
    pub const FALLADO: u8 = 0x80;
}

/// Características que ofrece el transporte o las colas.
pub mod caracteristica {
    pub const INDIRECTOS: u64 = 1 << 28;
    pub const INDICE_EVENTO: u64 = 1 << 29;
    pub const VERSION_1: u64 = 1 << 32;
    pub const COLA_EMPAQUETADA: u64 = 1 << 34;
    pub const REINICIO_DE_COLA: u64 = 1 << 40;
}

/// Sin vector de MSI-X.
pub const SIN_VECTOR: u16 = 0xFFFF;

/// Disposición del BAR 0.
pub const BAR_REGISTROS: u8 = 0;
pub const BAR_MSIX: u8 = 1;
pub const DESDE_COMUN: u64 = 0x0000;
pub const DESDE_ISR: u64 = 0x1000;
pub const DESDE_APARATO: u64 = 0x2000;
pub const DESDE_AVISOS: u64 = 0x3000;
pub const LARGO_BAR: u64 = 0x4000;
pub const PASO_AVISO: u32 = 4;
const LARGO_COMUN: u32 = 0x3C;

const ISR_COLA: u8 = 1;
const ISR_CONFIGURACION: u8 = 2;

/// Lo que un modelo deja para hacer con su candado ya suelto (mandar tramas a
/// otra máquina, por ejemplo).
pub type Pendiente = Box<dyn FnOnce() + Send>;

/// Dónde se anotan las causas de los fallos de un aparato.
pub type Registro = Arc<dyn Fn(&str) + Send + Sync>;

/// Un tipo de aparato virtio.
pub trait Modelo: Send + 'static {
    /// Número de tipo de virtio.
    fn tipo(&self) -> u16;
    fn nombre(&self) -> &'static str;
    /// Clase PCI.
    fn clase(&self) -> u32;
    /// Características propias del tipo (las del transporte se agregan solas).
    fn caracteristicas(&self) -> u64;
    fn numero_colas(&self) -> u16;
    fn tamano_cola(&self, _cola: u16) -> u16 {
        256
    }
    /// La configuración propia tal como está ahora.
    fn configuracion(&self) -> Vec<u8>;
    fn escribir_configuracion(&mut self, _desde: usize, _datos: &[u8]) {}
    /// El conductor terminó de prepararse.
    fn activar(&mut self, _caracteristicas: u64) {}
    fn reiniciar(&mut self) {}
    /// Una cola se reinició sola: lo que se hubiera sacado de ella se olvida.
    fn cola_reiniciada(&mut self, _cola: u16) {}
    /// Atiende una cola avisada.
    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla>;
    /// Lo que quedó por hacer fuera del candado.
    fn pendiente(&mut self) -> Option<Pendiente> {
        None
    }
}

#[derive(Debug)]
struct EstadoCola {
    tamano: u16,
    maximo: u16,
    vector: u16,
    areas: [u64; 3],
    cola: Option<Cola>,
}

impl EstadoCola {
    fn nueva(maximo: u16) -> EstadoCola {
        EstadoCola { tamano: maximo, maximo, vector: SIN_VECTOR, areas: [0; 3], cola: None }
    }
}

/// Las colas de un aparato mientras un modelo las atiende.
pub struct Colas<'a> {
    pub memoria: &'a dyn MemoriaInvitado,
    /// Las características negociadas.
    pub caracteristicas: u64,
    colas: &'a mut [EstadoCola],
    /// El aparato puede tocar la memoria: conductor listo, sin fallos y
    /// maestro del bus.
    activo: bool,
    cambio_configuracion: bool,
    repetir: Vec<u16>,
}

impl Colas<'_> {
    pub fn activo(&self) -> bool {
        self.activo
    }

    /// La cola `n`, si está activada y el aparato puede usarla.
    pub fn cola(&mut self, n: u16) -> Option<&mut Cola> {
        if !self.activo {
            return None;
        }
        self.colas.get_mut(usize::from(n))?.cola.as_mut()
    }

    /// La configuración propia cambió: se le avisa al conductor.
    pub fn avisar_configuracion(&mut self) {
        self.cambio_configuracion = true;
    }

    /// Atiende todo lo que haya en la cola `n`: `f` hace cada petición y
    /// devuelve cuántos bytes escribió. Si el conductor sigue agregando, deja
    /// el resto para otra pasada.
    pub fn vaciar_cola(
        &mut self,
        n: u16,
        mut f: impl FnMut(&dyn MemoriaInvitado, &Cadena) -> Result<u32, Falla>,
    ) -> Result<(), Falla> {
        let memoria = self.memoria;
        let Some(cola) = self.cola(n) else { return Ok(()) };
        let mut quedan = 4 * u32::from(cola.tamano());
        loop {
            cola.silenciar(memoria, true)?;
            while quedan > 0 {
                let Some(cadena) = cola.sacar(memoria)? else { break };
                let escritos = f(memoria, &cadena)?;
                cola.completar(memoria, cadena, escritos)?;
                quedan -= 1;
            }
            cola.silenciar(memoria, false)?;
            if !cola.hay_pendientes(memoria)? {
                return Ok(());
            }
            if quedan == 0 {
                self.repetir.push(n);
                return Ok(());
            }
        }
    }
}

struct Interior<M> {
    modelo: M,
    estado: u8,
    seleccion_aparato: u32,
    seleccion_conductor: u32,
    conductor: u64,
    negociadas: u64,
    vector_configuracion: u16,
    seleccion_cola: u16,
    generacion: u8,
    colas: Vec<EstadoCola>,
    isr: u8,
    causa: Option<String>,
}

/// Un aparato virtio en el bus PCI.
pub struct Transporte<M: Modelo> {
    interior: Mutex<Interior<M>>,
    funcion: Mutex<Weak<Funcion>>,
    memoria: Arc<dyn MemoriaInvitado>,
    registro: Registro,
    detenido: AtomicBool,
}

/// Lo que sale de una pasada con el candado.
struct Resto {
    pendiente: Option<Pendiente>,
    repetir: Vec<u16>,
}

impl<M: Modelo> Transporte<M> {
    /// Un registro que escribe las causas en la consola.
    pub fn registro_en_consola() -> Registro {
        Arc::new(|t: &str| nv::eprintln!("virtio: {}", t))
    }

    pub fn nuevo(modelo: M, memoria: Arc<dyn MemoriaInvitado>, registro: Registro) -> Arc<Transporte<M>> {
        let colas = (0..modelo.numero_colas()).map(|n| EstadoCola::nueva(modelo.tamano_cola(n))).collect();
        Arc::new(Transporte {
            interior: Mutex::new(Interior {
                modelo,
                estado: 0,
                seleccion_aparato: 0,
                seleccion_conductor: 0,
                conductor: 0,
                negociadas: 0,
                vector_configuracion: SIN_VECTOR,
                seleccion_cola: 0,
                generacion: 0,
                colas,
                isr: 0,
                causa: None,
            }),
            funcion: Mutex::new(Weak::new()),
            memoria,
            registro,
            detenido: AtomicBool::new(false),
        })
    }

    /// Lo pone en el bus PCI.
    pub fn conectar(self: &Arc<Self>, puente: &Puente) -> Result<Arc<Funcion>, ErrorPci> {
        let (tipo, clase, colas, largo_config) = {
            let i = self.interior.tomar();
            (i.modelo.tipo(), i.modelo.clase(), i.colas.len() as u16, i.modelo.configuracion().len() as u32)
        };
        let identidad = Identidad {
            fabricante: FABRICANTE,
            aparato: APARATO_BASE + tipo,
            revision: 1,
            clase,
            subfabricante: FABRICANTE,
            subsistema: 0x40 + tipo,
        };
        let capacidad = |tipo_config: u8, desde: u64, largo: u32, extra: &[u8]| {
            let mut cuerpo = Vec::new();
            cuerpo.extend_from_slice(&[(16 + extra.len()) as u8, tipo_config, BAR_REGISTROS, 0, 0, 0]);
            cuerpo.extend_from_slice(&(desde as u32).to_le_bytes());
            cuerpo.extend_from_slice(&largo.to_le_bytes());
            cuerpo.extend_from_slice(extra);
            Capacidad { id: registro::CAP_DEL_FABRICANTE, cuerpo, mascara: Vec::new() }
        };
        let mut capacidades = Vec::new();
        capacidades.push(capacidad(1, DESDE_COMUN, LARGO_COMUN, &[]));
        capacidades.push(capacidad(3, DESDE_ISR, 1, &[]));
        if largo_config > 0 {
            capacidades.push(capacidad(4, DESDE_APARATO, largo_config, &[]));
        }
        capacidades.push(capacidad(2, DESDE_AVISOS, u32::from(colas) * PASO_AVISO, &PASO_AVISO.to_le_bytes()));
        // La ventana de acceso por configuración: el conductor elige BAR,
        // desplazamiento y largo, y lee o escribe los 4 bytes de datos.
        let mut ventana = capacidad(5, 0, 0, &[0; 4]);
        // Desde el primer byte del cuerpo: cap_len, tipo, bar, id, relleno, desplazamiento, largo, datos.
        ventana.mascara = alloc::vec![0, 0, 0xFF, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        capacidades.push(ventana);
        let vectores = colas + 1;
        puente.agregar(
            identidad,
            self.clone(),
            &[DefBar { indice: BAR_REGISTROS, largo: LARGO_BAR, de_64: false }],
            &capacidades,
            Some((BAR_MSIX, vectores)),
        )
    }

    pub fn funcion(&self) -> Option<Arc<Funcion>> {
        self.funcion.tomar().upgrade()
    }

    /// La causa por la que el aparato pidió reinicio, si lo pidió.
    pub fn causa(&self) -> Option<String> {
        self.interior.tomar().causa.clone()
    }

    pub fn estado(&self) -> u8 {
        self.interior.tomar().estado
    }

    /// Lee el modelo (lo que mira el monitor).
    pub fn consultar<R>(&self, f: impl FnOnce(&M) -> R) -> R {
        f(&self.interior.tomar().modelo)
    }

    /// Corta las pasadas repetidas: se llama al apagar la máquina.
    pub fn detener(&self) {
        self.detenido.store(true, Ordering::Release);
    }

    /// Algo pasó del lado del anfitrión (llegó una trama, una tecla, un pedido
    /// de globo): `f` cambia el modelo y atiende las colas que haga falta.
    pub fn intervenir<R>(&self, f: impl FnOnce(&mut M, &mut Colas<'_>) -> Result<R, Falla>) -> Option<R> {
        let (salida, resto) = self.pasada(f);
        self.terminar(resto);
        salida
    }

    fn pasada<R>(&self, f: impl FnOnce(&mut M, &mut Colas<'_>) -> Result<R, Falla>) -> (Option<R>, Resto) {
        let funcion = self.funcion();
        let maestro = funcion.as_ref().is_some_and(|f| f.maestro());
        let mut guarda = self.interior.tomar();
        let i = &mut *guarda;
        let activo = maestro
            && i.estado & estado::CONDUCTOR_LISTO != 0
            && i.estado & (estado::NECESITA_REINICIO | estado::FALLADO) == 0;
        let mut colas = Colas {
            memoria: &*self.memoria,
            caracteristicas: i.negociadas,
            colas: &mut i.colas,
            activo,
            cambio_configuracion: false,
            repetir: Vec::new(),
        };
        let resultado = f(&mut i.modelo, &mut colas);
        let cambio = colas.cambio_configuracion;
        let repetir = core::mem::take(&mut colas.repetir);

        // Las interrupciones de lo completado, también de lo anterior a un fallo.
        let mut avisos = Vec::new();
        let mut falla_avisando = None;
        for c in i.colas.iter_mut() {
            let Some(cola) = c.cola.as_mut() else { continue };
            match cola.debe_avisar(&*self.memoria) {
                Ok(true) => avisos.push(c.vector),
                Ok(false) => {}
                Err(e) => falla_avisando = Some(e),
            }
        }
        if let Some(funcion) = &funcion {
            for vector in avisos {
                interrumpir(funcion, &mut i.isr, ISR_COLA, vector);
            }
        }
        let salida = match resultado {
            Ok(v) => Some(v),
            Err(falla) => {
                self.romper(i, funcion.as_deref(), falla);
                None
            }
        };
        if let Some(falla) = falla_avisando {
            self.romper(i, funcion.as_deref(), falla);
        }
        if cambio {
            self.cambio_de_configuracion(i, funcion.as_deref());
        }
        let pendiente = i.modelo.pendiente();
        (salida, Resto { pendiente, repetir })
    }

    fn terminar(&self, mut resto: Resto) {
        loop {
            if let Some(p) = resto.pendiente.take() {
                p();
            }
            if resto.repetir.is_empty() || self.detenido.load(Ordering::Acquire) {
                return;
            }
            let pendientes = core::mem::take(&mut resto.repetir);
            let (_, otro) = self.pasada(|m, colas| {
                for n in pendientes {
                    m.atender(n, colas)?;
                }
                Ok(())
            });
            resto = otro;
        }
    }

    fn avisada(&self, n: u16) {
        self.intervenir(|m, colas| if colas.cola(n).is_some() { m.atender(n, colas) } else { Ok(()) });
    }

    fn cambio_de_configuracion(&self, i: &mut Interior<M>, funcion: Option<&Funcion>) {
        i.generacion = i.generacion.wrapping_add(1);
        if i.estado & estado::CONDUCTOR_LISTO == 0 {
            return;
        }
        if let Some(funcion) = funcion {
            interrumpir(funcion, &mut i.isr, ISR_CONFIGURACION, i.vector_configuracion);
        }
    }

    /// El conductor hizo algo que no se puede atender: el aparato deja de
    /// trabajar, dice por qué y pide reinicio.
    fn romper(&self, i: &mut Interior<M>, funcion: Option<&Funcion>, falla: Falla) {
        if i.estado & estado::NECESITA_REINICIO != 0 {
            return;
        }
        let causa = format!("{}: {} (estado {:#x}, características {:#x})", i.modelo.nombre(), falla, i.estado, i.negociadas);
        (self.registro)(&causa);
        i.causa = Some(causa);
        i.estado |= estado::NECESITA_REINICIO;
        self.cambio_de_configuracion(i, funcion);
    }

    fn volver_a_nuevo(i: &mut Interior<M>, funcion: Option<&Funcion>) {
        i.estado = 0;
        i.seleccion_aparato = 0;
        i.seleccion_conductor = 0;
        i.conductor = 0;
        i.negociadas = 0;
        i.vector_configuracion = SIN_VECTOR;
        i.seleccion_cola = 0;
        i.isr = 0;
        i.causa = None;
        for c in i.colas.iter_mut() {
            *c = EstadoCola::nueva(c.maximo);
        }
        i.modelo.reiniciar();
        if let Some(f) = funcion {
            f.intx(false);
        }
    }

    fn ofrecidas(m: &M) -> u64 {
        m.caracteristicas()
            | caracteristica::INDIRECTOS
            | caracteristica::INDICE_EVENTO
            | caracteristica::VERSION_1
            | caracteristica::COLA_EMPAQUETADA
            | caracteristica::REINICIO_DE_COLA
    }

    fn comun(i: &Interior<M>) -> [u8; LARGO_COMUN as usize] {
        let mut r = [0u8; LARGO_COMUN as usize];
        let ofrecidas = Self::ofrecidas(&i.modelo);
        let mitad = |v: u64, cual: u32| match cual {
            0 => v as u32,
            1 => (v >> 32) as u32,
            _ => 0,
        };
        r[0x00..0x04].copy_from_slice(&i.seleccion_aparato.to_le_bytes());
        r[0x04..0x08].copy_from_slice(&mitad(ofrecidas, i.seleccion_aparato).to_le_bytes());
        r[0x08..0x0C].copy_from_slice(&i.seleccion_conductor.to_le_bytes());
        r[0x0C..0x10].copy_from_slice(&mitad(i.conductor, i.seleccion_conductor).to_le_bytes());
        r[0x10..0x12].copy_from_slice(&i.vector_configuracion.to_le_bytes());
        r[0x12..0x14].copy_from_slice(&(i.colas.len() as u16).to_le_bytes());
        r[0x14] = i.estado;
        r[0x15] = i.generacion;
        r[0x16..0x18].copy_from_slice(&i.seleccion_cola.to_le_bytes());
        match i.colas.get(usize::from(i.seleccion_cola)) {
            Some(c) => {
                r[0x18..0x1A].copy_from_slice(&c.tamano.to_le_bytes());
                r[0x1A..0x1C].copy_from_slice(&c.vector.to_le_bytes());
                r[0x1C..0x1E].copy_from_slice(&u16::from(c.cola.is_some()).to_le_bytes());
                r[0x1E..0x20].copy_from_slice(&i.seleccion_cola.to_le_bytes());
                for k in 0..3 {
                    r[0x20 + 8 * k..0x28 + 8 * k].copy_from_slice(&c.areas[k].to_le_bytes());
                }
            }
            // Una cola que no existe: tamaño 0 y sin vector.
            None => r[0x1A..0x1C].copy_from_slice(&SIN_VECTOR.to_le_bytes()),
        }
        r
    }

    fn escribir_comun(&self, desde: u64, datos: &[u8]) {
        if datos.len() > 8 {
            return;
        }
        let mut b = [0u8; 8];
        b[..datos.len()].copy_from_slice(datos);
        let v = u64::from_le_bytes(b);
        let funcion = self.funcion();
        let funcion = funcion.as_deref();
        let mut activar = false;
        {
            let mut guarda = self.interior.tomar();
            let i = &mut *guarda;
            let cual = usize::from(i.seleccion_cola);
            // Un vector que no está en la tabla se rechaza devolviendo "sin vector".
            let vectores = i.colas.len() as u16 + 1;
            let vector = |v: u64| if v < u64::from(vectores) { v as u16 } else { SIN_VECTOR };
            match (desde, datos.len()) {
                (0x00, 4) => i.seleccion_aparato = v as u32,
                (0x08, 4) => i.seleccion_conductor = v as u32,
                (0x0C, 4) => {
                    // Las características quedan fijas al aceptarlas.
                    if i.estado & estado::CARACTERISTICAS_LISTAS == 0 {
                        match i.seleccion_conductor {
                            0 => i.conductor = i.conductor & !0xFFFF_FFFF | v,
                            1 => i.conductor = i.conductor & 0xFFFF_FFFF | v << 32,
                            _ => {}
                        }
                    }
                }
                (0x10, 2) => i.vector_configuracion = vector(v),
                (0x14, 1) => {
                    let nuevo = v as u8;
                    if nuevo == 0 {
                        Self::volver_a_nuevo(i, funcion);
                        return;
                    }
                    let antes = i.estado;
                    let mut queda = nuevo & !estado::NECESITA_REINICIO | antes & estado::NECESITA_REINICIO;
                    if queda & estado::CARACTERISTICAS_LISTAS != 0 && antes & estado::CARACTERISTICAS_LISTAS == 0 {
                        let ofrecidas = Self::ofrecidas(&i.modelo);
                        if i.conductor & !ofrecidas == 0 && i.conductor & caracteristica::VERSION_1 != 0 {
                            i.negociadas = i.conductor;
                        } else {
                            queda &= !estado::CARACTERISTICAS_LISTAS;
                        }
                    }
                    i.estado = queda;
                    if queda & estado::CONDUCTOR_LISTO != 0 && antes & estado::CONDUCTOR_LISTO == 0 {
                        if queda & estado::CARACTERISTICAS_LISTAS == 0 {
                            let falla = Falla::nueva(format!(
                                "DRIVER_OK sin FEATURES_OK aceptado (pidió {:#x}, se ofrece {:#x})",
                                i.conductor,
                                Self::ofrecidas(&i.modelo)
                            ));
                            self.romper(i, funcion, falla);
                        } else {
                            i.modelo.activar(i.negociadas);
                            activar = true;
                        }
                    }
                }
                (0x16, 2) => i.seleccion_cola = v as u16,
                (0x18, 2) => {
                    if let Some(c) = i.colas.get_mut(cual).filter(|c| c.cola.is_none()) {
                        c.tamano = v as u16;
                    }
                }
                (0x1A, 2) => {
                    if let Some(c) = i.colas.get_mut(cual) {
                        c.vector = vector(v);
                    }
                }
                (0x1C, 2) => {
                    let negociadas = i.negociadas;
                    let Some(c) = i.colas.get_mut(cual) else { return };
                    if v == 1 && c.cola.is_none() {
                        let creada = if i.estado & estado::CARACTERISTICAS_LISTAS == 0 {
                            Err(Falla::nueva("se activó una cola antes de negociar las características"))
                        } else {
                            Cola::nueva(
                                &*self.memoria,
                                c.tamano,
                                c.maximo,
                                c.areas,
                                negociadas & caracteristica::COLA_EMPAQUETADA != 0,
                                negociadas & caracteristica::INDICE_EVENTO != 0,
                                negociadas & caracteristica::INDIRECTOS != 0,
                            )
                        };
                        match creada {
                            Ok(cola) => c.cola = Some(cola),
                            Err(e) => self.romper(i, funcion, Falla::nueva(format!("cola {}: {}", cual, e))),
                        }
                    }
                }
                (0x20..=0x37, 4 | 8) if desde % datos.len() as u64 == 0 => {
                    if let Some(c) = i.colas.get_mut(cual).filter(|c| c.cola.is_none()) {
                        let area = &mut c.areas[(desde - 0x20) as usize / 8];
                        match (datos.len(), desde % 8) {
                            (8, _) => *area = v,
                            (_, 0) => *area = *area & !0xFFFF_FFFF | v,
                            _ => *area = *area & 0xFFFF_FFFF | v << 32,
                        }
                    }
                }
                (0x3A, 2) => {
                    if v == 1 && i.negociadas & caracteristica::REINICIO_DE_COLA != 0 {
                        if let Some(c) = i.colas.get_mut(cual) {
                            *c = EstadoCola::nueva(c.maximo);
                            i.modelo.cola_reiniciada(cual as u16);
                        }
                    }
                }
                _ => {}
            }
        }
        if activar {
            // Lo que el conductor haya puesto y avisado antes de estar listo.
            let colas = self.interior.tomar().colas.len() as u16;
            for n in 0..colas {
                self.avisada(n);
            }
        }
    }
}

/// Interrumpe por MSI-X (con el vector dado) o, sin MSI-X, por INTx.
fn interrumpir(funcion: &Funcion, isr: &mut u8, bit: u8, vector: u16) {
    if funcion.msix_activo() {
        if vector != SIN_VECTOR {
            funcion.disparar(vector);
        }
    } else {
        *isr |= bit;
        funcion.intx(true);
    }
}

impl<M: Modelo> Dispositivo for Transporte<M> {
    fn nombre(&self) -> String {
        self.interior.tomar().modelo.nombre().to_string()
    }

    fn conectado(&self, funcion: Weak<Funcion>) {
        *self.funcion.tomar() = funcion;
    }

    fn reiniciar(&self) {
        let funcion = self.funcion();
        Self::volver_a_nuevo(&mut self.interior.tomar(), funcion.as_deref());
    }

    fn leer_bar(&self, bar: u8, desplazamiento: u64, datos: &mut [u8]) {
        datos.fill(0);
        if bar != BAR_REGISTROS {
            return;
        }
        let copiar = |origen: &[u8], desde: u64, datos: &mut [u8]| {
            for (k, d) in datos.iter_mut().enumerate() {
                *d = origen.get((desde as usize).saturating_add(k)).copied().unwrap_or(0);
            }
        };
        match desplazamiento {
            DESDE_COMUN..DESDE_ISR => copiar(&Self::comun(&self.interior.tomar()), desplazamiento, datos),
            // Leer el registro de interrupción la atiende: se borra y baja la línea.
            DESDE_ISR => {
                let funcion = self.funcion();
                let mut i = self.interior.tomar();
                if let Some(primero) = datos.first_mut() {
                    *primero = core::mem::take(&mut i.isr);
                }
                if let Some(f) = funcion {
                    f.intx(false);
                }
            }
            DESDE_APARATO..DESDE_AVISOS => {
                let config = self.interior.tomar().modelo.configuracion();
                copiar(&config, desplazamiento - DESDE_APARATO, datos);
            }
            _ => {}
        }
    }

    fn escribir_bar(&self, bar: u8, desplazamiento: u64, datos: &[u8]) {
        if bar != BAR_REGISTROS {
            return;
        }
        match desplazamiento {
            DESDE_COMUN..DESDE_ISR => self.escribir_comun(desplazamiento, datos),
            DESDE_APARATO..DESDE_AVISOS => {
                let desde = (desplazamiento - DESDE_APARATO) as usize;
                self.intervenir(|m, _| {
                    m.escribir_configuracion(desde, datos);
                    Ok(())
                });
            }
            DESDE_AVISOS..LARGO_BAR => {
                let n = (desplazamiento - DESDE_AVISOS) / u64::from(PASO_AVISO);
                if let Ok(n) = u16::try_from(n) {
                    self.avisada(n);
                }
            }
            _ => {}
        }
    }

    fn leer_configuracion(&self, copia: &[u8; 256], desde: usize, datos: &mut [u8]) {
        let Some((ventana, bar, desplazamiento, largo)) = ventana_de(copia) else { return };
        let datos_ventana = ventana + 16;
        if desde + datos.len() <= datos_ventana || desde >= datos_ventana + 4 {
            return;
        }
        let Some(funcion) = self.funcion() else { return };
        let mut valor = [0u8; 4];
        funcion.acceder_bar(bar, desplazamiento, &mut valor[..largo], false);
        for (k, d) in datos.iter_mut().enumerate() {
            if let Some(v) = (desde + k).checked_sub(datos_ventana).and_then(|p| valor.get(p)) {
                *d = *v;
            }
        }
    }

    fn escribir_configuracion(&self, copia: &[u8; 256], desde: usize, datos: &[u8]) {
        let Some((ventana, bar, desplazamiento, largo)) = ventana_de(copia) else { return };
        if desde != ventana + 16 || datos.len() < largo {
            return;
        }
        let Some(funcion) = self.funcion() else { return };
        let mut valor = [0u8; 4];
        valor[..largo].copy_from_slice(&datos[..largo]);
        funcion.acceder_bar(bar, desplazamiento, &mut valor[..largo], true);
    }
}

/// Busca la capacidad de la ventana (tipo 5) y da dónde está, el BAR, el
/// desplazamiento y el largo que eligió el conductor, si son válidos.
fn ventana_de(copia: &[u8; 256]) -> Option<(usize, u8, u64, usize)> {
    let mut p = usize::from(copia[registro::CAPACIDADES]);
    for _ in 0..48 {
        if p < 0x40 || p + 20 > 256 {
            return None;
        }
        if copia[p] == registro::CAP_DEL_FABRICANTE && copia[p + 3] == 5 {
            let desplazamiento = u32::from_le_bytes([copia[p + 8], copia[p + 9], copia[p + 10], copia[p + 11]]);
            let largo = u32::from_le_bytes([copia[p + 12], copia[p + 13], copia[p + 14], copia[p + 15]]);
            let valido = matches!(largo, 1 | 2 | 4) && desplazamiento % largo == 0;
            return valido.then_some((p, copia[p + 4], u64::from(desplazamiento), largo as usize));
        }
        p = usize::from(copia[p + 1]);
    }
    None
}
