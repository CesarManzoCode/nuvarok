//! Las colas de la consola virtio, sus mensajes de control y los puertos serie.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun_virtio::{Cola, Trozo, config32, negociar};
use controlador::avisos::Avisos;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::buses::serie::{Lineas, ModoSerie, Paridad, PuertoSerie};
use controlador::buses::virtio::AparatoVirtio;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

const F_MULTIPUERTO: u64 = 1 << 1;
const CFG_MAXIMO: usize = 4;
const MAX_PUERTOS: u32 = 16;

/// Mensajes de control (5.3.6.2).
const APARATO_LISTO: u16 = 0;
const PUERTO_NUEVO: u16 = 1;
const PUERTO_QUITADO: u16 = 2;
const PUERTO_LISTO: u16 = 3;
const PUERTO_DE_CONSOLA: u16 = 4;
const PUERTO_ABIERTO: u16 = 6;
const PUERTO_NOMBRE: u16 = 7;

const AVISO_CONTROL: u32 = 1;
const AVISO_PUERTO: u32 = 16;
const BUFERES: usize = 8;
const BUFER: usize = 1024;
/// Lo que se guarda sin leer; después se dejan de devolver búferes.
const MAX_SIN_LEER: usize = 64 * 1024;
const PLAZO_CONTROL_US: u64 = 500_000;
/// El puerto del agente de SPICE: no se ofrece como serie sino como servicio
/// del anfitrión.
const NOMBRE_SPICE: &str = "com.redhat.spice.0";

/// Un par de colas con su memoria.
struct Canal {
    rx: Cola,
    memoria_rx: Coherente,
    tx: Cola,
    memoria_tx: Coherente,
    enviando: bool,
    retenidos: Vec<u32>,
}

impl Canal {
    fn nuevo(aparato: &dyn AparatoVirtio, dma: &Dma, rasgos: u64, numero_rx: u16, avisos: &Avisos, aviso: u32) -> Result<Canal, Fallo> {
        let rx = Cola::crear(aparato, dma, numero_rx, rasgos, 16)?;
        rx.activar(aparato, avisos, aviso)?;
        let mut tx = Cola::crear(aparato, dma, numero_rx + 1, rasgos, 4)?;
        tx.activar(aparato, avisos, aviso)?;
        tx.callar();
        let memoria_rx = dma.coherente(BUFERES * BUFER)?;
        let memoria_tx = dma.coherente(4096)?;
        Ok(Canal { rx, memoria_rx, tx, memoria_tx, enviando: false, retenidos: (0..BUFERES as u32).collect() })
    }

    /// Devuelve al aparato los búferes retenidos.
    fn reponer(&mut self, aparato: &dyn AparatoVirtio) {
        while let Some(&i) = self.retenidos.last() {
            let trozo = Trozo { bus: self.memoria_rx.bus_en(i as usize * BUFER), largo: BUFER as u32, escribe: true };
            if self.rx.poner(&[trozo], i).is_err() {
                break;
            }
            self.retenidos.pop();
        }
        self.rx.avisar_si_hace_falta(aparato);
    }

    /// El siguiente búfer recibido; queda retenido hasta `reponer`.
    fn recibir(&mut self) -> Option<Vec<u8>> {
        let u = loop {
            match self.rx.usado() {
                Some(u) => break u,
                None if self.rx.pedir_avisos() => continue,
                None => return None,
            }
        };
        let inicio = u.ficha as usize * BUFER;
        if inicio + BUFER > self.memoria_rx.largo() {
            return None;
        }
        let mut datos = alloc::vec![0u8; (u.largo as usize).min(BUFER)];
        self.memoria_rx.copiar_de(inicio, &mut datos);
        self.retenidos.push(u.ficha);
        Some(datos)
    }

    /// Manda un trozo de hasta una página y espera a que salga.
    fn mandar(&mut self, aparato: &dyn AparatoVirtio, datos: &[u8], plazo_us: u64) -> Result<(), Fallo> {
        if self.enviando {
            // Un envío anterior venció: hasta que salga no se puede reusar la memoria.
            espera::exigir("el envío anterior de la consola virtio", plazo_us, || self.tx.usado().is_some())?;
            self.enviando = false;
        }
        self.memoria_tx.copiar_a(0, datos);
        let trozo = Trozo { bus: self.memoria_tx.bus(), largo: datos.len() as u32, escribe: false };
        self.tx.poner(&[trozo], 0)?;
        self.enviando = true;
        self.tx.avisar_si_hace_falta(aparato);
        espera::exigir("que la consola virtio tome los datos", plazo_us, || self.tx.usado().is_some())?;
        self.enviando = false;
        Ok(())
    }
}

#[derive(Default)]
struct Estado {
    vivo: bool,
    ofrecido: bool,
    consola: bool,
    abierto: bool,
    nombre: String,
    recibido: VecDeque<u8>,
    lector: Option<(Avisos, u32)>,
}

pub enum Cambio {
    Nuevo(usize),
    Retirado(usize),
}

pub struct Consola {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    multipuerto: bool,
    control: Option<Canal>,
    canales: Vec<Canal>,
    puertos: Vec<Estado>,
    cambios: Vec<Cambio>,
}

impl Consola {
    pub fn nueva(aparato: Box<dyn AparatoVirtio>, avisos: Avisos) -> Result<Consola, Fallo> {
        let dma = aparato.dma()?;
        let mut c = Consola {
            aparato,
            dma,
            avisos,
            multipuerto: false,
            control: None,
            canales: Vec::new(),
            puertos: Vec::new(),
            cambios: Vec::new(),
        };
        c.arrancar()?;
        Ok(c)
    }

    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let rasgos = negociar(aparato, F_MULTIPUERTO, 0)?;
        self.control = None;
        self.canales.clear();
        self.multipuerto = rasgos & F_MULTIPUERTO != 0;
        let cantidad = if self.multipuerto { config32(aparato, CFG_MAXIMO)?.clamp(1, MAX_PUERTOS) } else { 1 };
        for id in 0..cantidad {
            // El puerto 0 usa las colas 0 y 1; el 2 y el 3 son de control.
            let numero = if id == 0 { 0 } else { 2 * id as u16 + 2 };
            self.canales.push(Canal::nuevo(aparato, &self.dma, rasgos, numero, &self.avisos, AVISO_PUERTO + id)?);
        }
        if self.multipuerto {
            self.control = Some(Canal::nuevo(aparato, &self.dma, rasgos, 2, &self.avisos, AVISO_CONTROL)?);
        }
        self.puertos.resize_with(cantidad as usize, Estado::default);
        aparato.listo()?;
        for c in self.canales.iter_mut().chain(&mut self.control) {
            c.reponer(aparato);
        }
        if self.multipuerto {
            self.decir(0, APARATO_LISTO, 1)?;
            // Lo que el anfitrión contesta enseguida entra en `ofrecer`.
            let limite = self.esperar_puertos();
            self.atender_control(limite)?;
        } else if let Some(p) = self.puertos.first_mut() {
            p.vivo = true;
            p.abierto = true;
        }
        Ok(())
    }

    /// Espera un momento el primer mensaje de control; devuelve cuántos atender.
    fn esperar_puertos(&mut self) -> usize {
        if let Some(c) = &mut self.control {
            espera::hasta(100_000, || c.rx.hay_usados());
        }
        64
    }

    pub fn detener(&mut self) -> Result<(), Fallo> {
        let r = self.aparato.reiniciar();
        self.control = None;
        self.canales.clear();
        for p in &mut self.puertos {
            p.abierto = false;
        }
        r
    }

    pub fn ausente(&self) -> bool {
        !self.canales.is_empty() && self.aparato.necesita_reinicio()
    }

    fn decir(&mut self, id: u32, suceso: u16, valor: u16) -> Result<(), Fallo> {
        let Some(c) = &mut self.control else { return Ok(()) };
        let mut mensaje = [0u8; 8];
        mensaje[0..4].copy_from_slice(&id.to_le_bytes());
        mensaje[4..6].copy_from_slice(&suceso.to_le_bytes());
        mensaje[6..8].copy_from_slice(&valor.to_le_bytes());
        c.mandar(&*self.aparato, &mensaje, PLAZO_CONTROL_US)
    }

    fn atender_control(&mut self, maximo: usize) -> Result<(), Fallo> {
        for _ in 0..maximo {
            let Some(mensaje) = self.control.as_mut().and_then(Canal::recibir) else { break };
            if let Some(c) = &mut self.control {
                c.reponer(&*self.aparato);
            }
            let Some((cabeza, resto)) = mensaje.split_first_chunk::<8>() else { continue };
            let id = u32::from_le_bytes([cabeza[0], cabeza[1], cabeza[2], cabeza[3]]);
            let suceso = u16::from_le_bytes([cabeza[4], cabeza[5]]);
            let valor = u16::from_le_bytes([cabeza[6], cabeza[7]]);
            let n = id as usize;
            let hay = n < self.puertos.len();
            match suceso {
                PUERTO_NUEVO => {
                    self.decir(id, PUERTO_LISTO, u16::from(hay))?;
                    if let Some(p) = self.puertos.get_mut(n) {
                        p.vivo = true;
                        self.decir(id, PUERTO_ABIERTO, 1)?;
                        if let Some(p) = self.puertos.get_mut(n)
                            && !p.ofrecido
                        {
                            p.ofrecido = true;
                            self.cambios.push(Cambio::Nuevo(n));
                        }
                    }
                }
                PUERTO_QUITADO => {
                    if let Some(p) = self.puertos.get_mut(n) {
                        p.vivo = false;
                        p.abierto = false;
                        p.recibido.clear();
                        if p.ofrecido {
                            p.ofrecido = false;
                            self.cambios.push(Cambio::Retirado(n));
                        }
                    }
                }
                PUERTO_DE_CONSOLA if hay => {
                    if let Some(p) = self.puertos.get_mut(n) {
                        p.consola = true;
                    }
                    self.decir(id, PUERTO_ABIERTO, 1)?;
                }
                PUERTO_ABIERTO => {
                    if let Some(p) = self.puertos.get_mut(n) {
                        p.abierto = valor == 1;
                    }
                }
                PUERTO_NOMBRE => {
                    if let Some(p) = self.puertos.get_mut(n) {
                        let largo = resto.iter().position(|&b| b == 0).unwrap_or(resto.len()).min(128);
                        p.nombre = String::from_utf8_lossy(&resto[..largo]).into_owned();
                        // El nombre llega después de anunciado: se vuelve a
                        // ofrecer como lo que es.
                        if p.nombre == NOMBRE_SPICE && p.ofrecido {
                            self.cambios.push(Cambio::Retirado(n));
                            self.cambios.push(Cambio::Nuevo(n));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Los puertos que hay al empezar y todavía no se ofrecieron.
    pub fn por_ofrecer(&mut self) -> Vec<usize> {
        if !self.multipuerto {
            if let Some(p) = self.puertos.first_mut()
                && !p.ofrecido
            {
                p.ofrecido = true;
                return alloc::vec![0];
            }
            return Vec::new();
        }
        // Lo que ya llegó por control; lo que llegue después sale de `atender`.
        let mut nuevos = Vec::new();
        for c in core::mem::take(&mut self.cambios) {
            if let Cambio::Nuevo(n) = c
                && !nuevos.contains(&n)
            {
                nuevos.push(n);
            }
        }
        nuevos
    }

    /// Si el puerto `n` es el del agente de SPICE.
    pub fn es_spice(&self, n: usize) -> bool {
        self.puertos.get(n).is_some_and(|p| p.nombre == NOMBRE_SPICE)
    }

    /// Deja de avisar a quien leía el puerto `n`.
    fn soltar_lector(&mut self, n: usize) {
        if let Some(p) = self.puertos.get_mut(n) {
            p.lector = None;
        }
    }

    fn recibir_puerto(&mut self, n: usize) {
        let (Some(c), Some(p)) = (self.canales.get_mut(n), self.puertos.get_mut(n)) else { return };
        let estaba_vacio = p.recibido.is_empty();
        while p.recibido.len() < MAX_SIN_LEER {
            let Some(datos) = c.recibir() else { break };
            p.recibido.extend(datos);
            c.reponer(&*self.aparato);
        }
        if estaba_vacio
            && !p.recibido.is_empty()
            && let Some((avisos, aviso)) = &p.lector
            && avisos.avisar(*aviso, [0; 4]).is_err()
        {
            p.lector = None;
        }
    }

    pub fn atender(&mut self, numero: u32) -> Result<Vec<Cambio>, Fallo> {
        if self.canales.is_empty() {
            return Ok(Vec::new());
        }
        self.atender_control(64)?;
        // Con pocos vectores las colas comparten aviso: se miran todos.
        for n in 0..self.canales.len() {
            self.recibir_puerto(n);
        }
        let cola = match numero {
            AVISO_CONTROL => 2,
            n if n > AVISO_PUERTO && n < AVISO_PUERTO + MAX_PUERTOS => (2 * (n - AVISO_PUERTO) + 2) as u16,
            _ => 0,
        };
        self.aparato.confirmar(cola)?;
        Ok(core::mem::take(&mut self.cambios))
    }

    pub fn describir(&self) -> String {
        let mut t = format!("consola virtio{}", if self.multipuerto { ", varios puertos" } else { "" });
        for (n, p) in self.puertos.iter().enumerate().filter(|(_, p)| p.vivo) {
            t.push_str(&format!(
                "\npuerto {} {}{}: {}, {} bytes sin leer",
                n,
                p.nombre,
                if p.consola { " (consola)" } else { "" },
                if p.abierto { "abierto" } else { "cerrado" },
                p.recibido.len()
            ));
        }
        t
    }
}

/// Un puerto, para quien lo use.
pub struct Puerto {
    consola: Arc<Mutex<Consola>>,
    id: usize,
}

impl Puerto {
    pub fn nuevo(consola: Arc<Mutex<Consola>>, id: usize) -> Puerto {
        Puerto { consola, id }
    }

    fn vivo<R>(&self, f: impl FnOnce(&mut Consola, usize) -> Result<R, Fallo>) -> Result<R, Fallo> {
        let mut c = self.consola.tomar();
        if !c.puertos.get(self.id).is_some_and(|p| p.vivo) {
            return Err(Fallo::ausente("el puerto de la consola virtio"));
        }
        f(&mut c, self.id)
    }
}

/// El puerto del agente de SPICE como servicio del anfitrión: bytes en las dos
/// direcciones; el protocolo del agente lo lleva quien lo usa.
pub struct Spice(pub Puerto);

/// La única operación: mandar la carga por el puerto.
const MANDAR: u32 = 1;
/// Lo que entrega como mucho cada suceso.
const TANDA: usize = 32 * 1024;
const PLAZO_SPICE_MS: u32 = 2000;

impl CanalAnfitrion for Spice {
    fn tipo(&self) -> String {
        String::from("spice")
    }

    fn pedir(&mut self, operacion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        match operacion {
            MANDAR => self.0.escribir(carga, PLAZO_SPICE_MS).map(|()| Vec::new()),
            _ => Err(Fallo::no_soportado("esa operación en el puerto de SPICE")),
        }
    }

    fn vigilar(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.0.avisar_lectura(avisos, aviso)
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        let mut datos = alloc::vec![0u8; TANDA];
        let n = self.0.leer(&mut datos)?;
        datos.truncate(n);
        Ok((n > 0).then_some(datos))
    }

    fn soltar(&mut self) {
        let mut c = self.0.consola.tomar();
        c.soltar_lector(self.0.id);
    }
}

impl PuertoSerie for Puerto {
    fn modo(&self) -> ModoSerie {
        // No hay línea física: cualquier modo da lo mismo.
        ModoSerie { baudios: 115_200, bits: 8, paridad: Paridad::Ninguna, paradas: 1, flujo: false }
    }

    fn fijar_modo(&mut self, _modo: ModoSerie) -> Result<(), Fallo> {
        Ok(())
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.vivo(|c, n| {
            if !c.puertos[n].abierto {
                return Err(Fallo::nuevo(Causa::Rechazado, "el anfitrión no tiene abierto el puerto"));
            }
            let canal = c.canales.get_mut(n).ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "la consola virtio está quieta"))?;
            for parte in datos.chunks(4096) {
                canal.mandar(&*c.aparato, parte, u64::from(plazo_ms) * 1000)?;
            }
            Ok(())
        })
    }

    fn leer(&self, destino: &mut [u8]) -> Result<usize, Fallo> {
        self.vivo(|c, n| {
            let p = &mut c.puertos[n];
            let largo = destino.len().min(p.recibido.len());
            for (d, b) in destino.iter_mut().zip(p.recibido.drain(..largo)) {
                *d = b;
            }
            // Con lugar otra vez, se sigue recibiendo.
            c.recibir_puerto(n);
            Ok(largo)
        })
    }

    fn avisar_lectura(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let avisos = avisos.duplicar()?;
        self.vivo(|c, n| {
            let p = &mut c.puertos[n];
            if !p.recibido.is_empty() {
                avisos.avisar(aviso, [0; 4])?;
            }
            p.lector = Some((avisos, aviso));
            Ok(())
        })
    }

    fn vaciar(&self) -> Result<(), Fallo> {
        self.vivo(|c, n| {
            c.puertos[n].recibido.clear();
            c.recibir_puerto(n);
            c.puertos[n].recibido.clear();
            Ok(())
        })
    }

    fn fijar_dtr_rts(&self, dtr: bool, _rts: bool) -> Result<(), Fallo> {
        self.vivo(|c, n| c.decir(n as u32, PUERTO_ABIERTO, u16::from(dtr)))
    }

    fn lineas(&self) -> Result<Lineas, Fallo> {
        self.vivo(|c, n| {
            let abierto = c.puertos[n].abierto;
            Ok(Lineas { cts: abierto, dsr: abierto, ri: false, cd: abierto })
        })
    }

    fn corte(&self, _ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el corte de línea en una consola virtio"))
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        None
    }
}
