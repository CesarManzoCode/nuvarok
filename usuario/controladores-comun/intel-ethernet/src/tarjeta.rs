//! La parte de la familia `red` que no depende del chip: colas, avisos, filtro,
//! MTU, contadores, detección de cuelgue, reinicio por niveles, dormir y
//! desconexión. Cada módulo pone su `Chip` y devuelve una `Tarjeta`.
//!
//! Los vectores: el 0 es de lo demás (enlace, administración) y los siguientes,
//! uno por par de colas. Con uno solo, todo va en él.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Trama,
};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Vectores};
use controlador::{Avisos, Fallo};

use crate::colas::{ColaRx, ColaTx, DESCRIPTORES, FormatoRx, FormatoTx};
use crate::mac_texto;

/// El aviso con que se sigue recogiendo lo que no cupo de una vez.
pub const AVISO_SEGUIR: u32 = 128;
/// Tramas por aviso atendido.
const TOPE_RX: usize = 256;
/// Pares de colas como mucho: un solo hilo las atiende.
pub const MAX_COLAS: u16 = 4;
/// Lo que tarda una cola de envío sin avanzar en darse por colgada.
const PLAZO_CUELGUE_NS: i64 = 5_000_000_000;
/// Con otro reinicio en este plazo, se sube de nivel.
const PLAZO_ESCALADA_NS: i64 = 60_000_000_000;
/// Lo más grande que se admite tras la cabecera Ethernet.
pub const MTU_MAXIMO: u16 = 9700;

/// Cuánto hay que reiniciar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Nivel {
    /// Las colas y lo que se les programa.
    Colas,
    /// La función PCI entera.
    Funcion,
    /// El chip entero (afecta a los demás puertos).
    Global,
}

/// Lo que se le programa al chip y sobrevive a un reinicio.
#[derive(Clone, Debug)]
pub struct Config {
    pub mac: [u8; 6],
    pub mtu: u16,
    pub filtro: Filtro,
    /// `None`: las etiquetas quedan en los datos.
    pub vlans: Option<Vec<u16>>,
    pub negociar: Negociar,
    pub despertar: Despertar,
}

impl Config {
    /// La trama más larga con este MTU: cabecera, dos etiquetas y CRC.
    pub fn trama_maxima(&self) -> u32 {
        u32::from(self.mtu) + 14 + 8 + 4
    }
}

/// Lo que pasó según las causas de la interrupción o la revisión de cada segundo.
#[derive(Default)]
pub struct Sucesos {
    pub enlace: bool,
    pub reiniciar: Option<(Nivel, String)>,
    /// La dirección que asignó quien manda (funciones virtuales).
    pub mac: Option<[u8; 6]>,
}

/// Lo que el chip necesita de las colas para programarse.
pub struct Anillos {
    /// Dirección de bus del anillo de cada cola.
    pub tx: Vec<u64>,
    pub rx: Vec<u64>,
    pub vectores: u32,
}

impl Anillos {
    pub fn colas(&self) -> u16 {
        self.tx.len() as u16
    }

    pub fn entradas(&self) -> u32 {
        DESCRIPTORES as u32
    }

    /// El vector que atiende el par de colas `cola`.
    pub fn vector(&self, cola: u16) -> u32 {
        vector_de(cola, self.vectores)
    }
}

fn vector_de(cola: u16, vectores: u32) -> u32 {
    if vectores > 1 { 1 + u32::from(cola) % (vectores - 1) } else { 0 }
}

/// Lo propio de cada chip. Se llama siempre desde un solo hilo.
pub trait Chip: Send + 'static {
    type Tx: FormatoTx;
    type Rx: FormatoRx;

    fn nombre(&self) -> String;
    fn capacidades(&self) -> Capacidades;
    fn colas_maximas(&self) -> u16;
    /// Reinicia al nivel pedido y lo programa todo, con las colas habilitadas y
    /// las interrupciones encendidas. No escribe las colas de recepción: eso lo
    /// hace quien llama, con `cola_rx`, al volver.
    fn arrancar(&mut self, anillos: &Anillos, config: &Config, nivel: Nivel, diario: &mut Diario) -> Result<(), Fallo>;
    /// Detiene DMA e interrupciones. Idempotente; no toca un aparato ausente.
    fn parar(&mut self, diario: &mut Diario);
    fn ausente(&self) -> bool;
    fn cola_tx(&self, cola: u16, cabeza: u32);
    fn cola_rx(&self, cola: u16, ultimo: u32);
    /// El vector 0: reconoce las causas y atiende la administración.
    fn sucesos(&mut self, diario: &mut Diario) -> Sucesos;
    fn habilitar(&mut self, vector: u32);
    fn enlace(&mut self, diario: &mut Diario) -> EstadoEnlace;
    /// Cada segundo: lo que haya que mirar sin interrupción.
    fn periodico(&mut self, diario: &mut Diario) -> Sucesos {
        let _ = diario;
        Sucesos::default()
    }
    /// Programa la MAC, el filtro y las VLAN de `config`.
    fn filtrar(&mut self, config: &Config, diario: &mut Diario) -> Result<(), Fallo>;
    fn negociar(&mut self, como: Negociar, diario: &mut Diario) -> Result<(), Fallo> {
        let _ = diario;
        match como {
            Negociar::Todo => Ok(()),
            _ => Err(Fallo::no_soportado("elegir la velocidad del enlace")),
        }
    }
    /// Suma a `c` los errores que cuenta el chip.
    fn contar(&mut self, c: &mut Contadores);
    /// Deja preparado el despertar tras `parar`.
    fn preparar_despertar(&mut self, que: Despertar) -> Result<(), Fallo> {
        let _ = que;
        Err(Fallo::no_soportado("despertar al equipo"))
    }
    /// Al soltar el controlador, después de `parar`.
    fn soltar(&mut self) {}
    fn describir(&self) -> String;
}

pub struct Tarjeta<C: Chip> {
    chip: C,
    vectores: Vectores,
    tx: Vec<ColaTx<C::Tx>>,
    rx: Vec<ColaRx<C::Rx>>,
    avisos: Avisos,
    aparato: Aparato,
    diario: Diario,
    config: Config,
    enlace: EstadoEnlace,
    contadores: Contadores,
    suspendido: bool,
    ausente: bool,
    reinicios: u32,
    ultimo_reinicio: (i64, Nivel),
}

/// Pide las interrupciones, reserva las colas y arranca el chip. El bus maestro
/// ya tiene que estar encendido (el chip se identificó con él).
pub fn arrancar<C: Chip>(
    mut chip: C,
    aparato: Aparato,
    avisos: Avisos,
    mut diario: Diario,
    dma: &Dma,
    mac: [u8; 6],
) -> Result<Box<Tarjeta<C>>, Fallo> {
    let quieren = chip.colas_maximas().clamp(1, MAX_COLAS);
    let vectores = Vectores::pedir(&aparato, &avisos, 0, u32::from(quieren) + 1, 1)?;
    let colas = if vectores.cantidad() > 1 { quieren.min((vectores.cantidad() - 1) as u16) } else { 1 };
    let mut tx = Vec::new();
    let mut rx = Vec::new();
    for _ in 0..colas {
        tx.push(ColaTx::<C::Tx>::nueva(dma)?);
        rx.push(ColaRx::<C::Rx>::nueva(dma)?);
    }
    diario.anotar(format!("{} pares de colas, {} vectores {}", colas, vectores.cantidad(), vectores.nombre()));
    let config = Config {
        mac,
        mtu: 1500,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        vlans: None,
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
    };
    let anillos = anillos_de(&tx, &rx, vectores.cantidad());
    if let Err(f) = chip.arrancar(&anillos, &config, Nivel::Funcion, &mut diario) {
        chip.parar(&mut diario);
        chip.soltar();
        let _ = aparato.bus_maestro(false);
        let pasos = diario.lineas().join("\n");
        return Err(f.en(&format!("al arrancar {}\n{}\n", chip.nombre(), pasos)));
    }
    let mut t = Box::new(Tarjeta {
        chip,
        vectores,
        tx,
        rx,
        avisos,
        aparato,
        diario,
        config,
        enlace: EstadoEnlace::default(),
        contadores: Contadores::default(),
        suspendido: false,
        ausente: false,
        reinicios: 0,
        ultimo_reinicio: (0, Nivel::Colas),
    });
    t.llenar_recepcion();
    t.enlace = t.chip.enlace(&mut t.diario);
    t.diario.anotar(format!("MAC {}; {}", mac_texto(&t.config.mac), t.enlace.texto()));
    Ok(t)
}

fn anillos_de<T: FormatoTx, R: FormatoRx>(tx: &[ColaTx<T>], rx: &[ColaRx<R>], vectores: u32) -> Anillos {
    Anillos { tx: tx.iter().map(ColaTx::bus).collect(), rx: rx.iter().map(ColaRx::bus).collect(), vectores }
}

impl<C: Chip> Tarjeta<C> {
    fn llenar_recepcion(&mut self) {
        for q in 0..self.rx.len() {
            self.chip.cola_rx(q as u16, (DESCRIPTORES - 1) as u32);
        }
    }

    /// Para el chip, vacía las colas y lo vuelve a arrancar.
    fn reiniciar(&mut self, nivel: Nivel) -> Result<usize, Fallo> {
        self.chip.parar(&mut self.diario);
        let mut perdidas = 0;
        for t in &mut self.tx {
            perdidas += t.vaciar();
        }
        for r in &mut self.rx {
            r.armar();
        }
        self.contadores.tx_errores = self.contadores.tx_errores.saturating_add(perdidas as u64);
        let anillos = anillos_de(&self.tx, &self.rx, self.vectores.cantidad());
        self.chip.arrancar(&anillos, &self.config, nivel, &mut self.diario)?;
        self.llenar_recepcion();
        for v in 0..self.vectores.cantidad() {
            let _ = self.vectores.confirmar(v);
        }
        Ok(perdidas)
    }

    /// Reinicia por un fallo, subiendo de nivel si el anterior fue hace poco.
    fn recuperar(&mut self, mut nivel: Nivel, causa: &str) {
        let ahora = monotonico();
        let (cuando, anterior) = self.ultimo_reinicio;
        if cuando != 0 && ahora.saturating_sub(cuando) < PLAZO_ESCALADA_NS && nivel <= anterior {
            nivel = match anterior {
                Nivel::Colas => Nivel::Funcion,
                Nivel::Funcion | Nivel::Global => Nivel::Global,
            };
        }
        self.ultimo_reinicio = (ahora, nivel);
        self.reinicios = self.reinicios.saturating_add(1);
        self.diario.avisar(format!("{causa}: se reinicia ({nivel:?}), intento {}", self.reinicios));
        if let Err(f) = self.reiniciar(nivel) {
            self.diario.avisar(format!("el reinicio falló: {}", f.texto));
            self.ausente = true;
        }
    }

    fn atender_sucesos(&mut self, s: Sucesos) {
        if let Some(m) = s.mac {
            self.config.mac = m;
        }
        if let Some((nivel, causa)) = s.reiniciar {
            self.recuperar(nivel, &causa);
        }
    }

    /// El enlace, si cambió desde la última vez.
    fn mirar_enlace(&mut self) -> Option<EstadoEnlace> {
        let e = if self.ausente { EstadoEnlace::default() } else { self.chip.enlace(&mut self.diario) };
        (e != self.enlace).then(|| {
            self.enlace = e;
            self.diario.anotar(e.texto());
            e
        })
    }

    fn recoger_cola(&mut self, q: usize, tramas: &mut Vec<Trama>) -> bool {
        let ahora = monotonico();
        if let Some(t) = self.tx.get_mut(q) {
            t.recoger(ahora);
        }
        let Some(r) = self.rx.get_mut(q) else { return false };
        let tope = TOPE_RX.saturating_sub(tramas.len());
        let antes = tramas.len();
        let hecho = r.recoger(q as u16, tope, tramas);
        self.contadores.rx_tramas = self.contadores.rx_tramas.saturating_add((tramas.len() - antes) as u64);
        self.contadores.rx_bytes = self.contadores.rx_bytes.saturating_add(hecho.bytes);
        self.contadores.rx_errores = self.contadores.rx_errores.saturating_add(hecho.errores);
        if let Some(u) = hecho.ultimo {
            self.chip.cola_rx(q as u16, u);
        }
        hecho.queda
    }
}

impl<C: Chip> Drop for Tarjeta<C> {
    fn drop(&mut self) {
        if !self.suspendido {
            self.chip.parar(&mut self.diario);
        }
        self.chip.soltar();
        let _ = self.aparato.bus_maestro(false);
    }
}

impl<C: Chip> Comun for Tarjeta<C> {
    fn describir(&self) -> String {
        let mut s = format!(
            "{}, MAC {}, MTU {}, {}\n{} colas, interrupción {}, {} reinicios\n",
            self.chip.nombre(),
            mac_texto(&self.config.mac),
            self.config.mtu,
            self.enlace.texto(),
            self.tx.len(),
            self.vectores.nombre(),
            self.reinicios
        );
        for (i, t) in self.tx.iter().enumerate() {
            let _ = writeln!(s, "cola {i}: siguiente envío {}", t.cabeza());
        }
        s.push_str(&self.chip.describir());
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.suspendido {
            return notas;
        }
        self.suspendido = true;
        self.chip.parar(&mut self.diario);
        notas.push(String::from("colas e interrupciones apagadas"));
        let d = self.config.despertar;
        if d.magico || d.enlace {
            match self.chip.preparar_despertar(d) {
                Ok(()) => notas.push(String::from("preparado para despertar al equipo")),
                Err(f) => notas.push(f.texto),
            }
        }
        match self.aparato.bus_maestro(false) {
            Ok(()) => notas.push(String::from("bus maestro apagado")),
            Err(e) => notas.push(format!("AparatoBusMaestro(false) falló: {}", e.nombre())),
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("al reanudar"));
        }
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro(true) al reanudar", e))?;
        // Dormir puede haber borrado cualquier registro: se toma de nuevo entero.
        let perdidas = self.reiniciar(Nivel::Funcion)?;
        self.suspendido = false;
        let _ = self.avisos.avisar(0, [0; 4]);
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("chip vuelto a programar")] })
    }
}

impl<C: Chip> ControladorRed for Tarjeta<C> {
    fn mac(&self) -> [u8; 6] {
        self.config.mac
    }

    fn chip(&self) -> String {
        self.chip.nombre()
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.chip.ausente() {
            self.ausente = true;
            self.diario.avisar("el aparato ya no responde");
            return self.mirar_enlace();
        }
        let s = self.chip.periodico(&mut self.diario);
        self.atender_sucesos(s);
        let ahora = monotonico();
        let mut colgada = None;
        for (q, t) in self.tx.iter_mut().enumerate() {
            t.recoger(ahora);
            if t.parada_hace(ahora) > PLAZO_CUELGUE_NS {
                colgada = Some(q);
            }
        }
        if let Some(q) = colgada
            && self.enlace.arriba
        {
            self.recuperar(Nivel::Colas, &format!("la cola de envío {q} no avanza"));
        }
        if !self.ausente {
            self.chip.contar(&mut self.contadores);
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendido || self.ausente {
            return n;
        }
        self.contadores.interrupciones = self.contadores.interrupciones.saturating_add(1);
        let vectores = self.vectores.cantidad();
        if numero == 0 {
            let s = self.chip.sucesos(&mut self.diario);
            let enlace = s.enlace;
            self.atender_sucesos(s);
            if enlace {
                n.enlace = self.mirar_enlace();
            }
        }
        let mut queda = false;
        for q in 0..self.rx.len() {
            if numero == 0 || numero == AVISO_SEGUIR || vector_de(q as u16, vectores) == numero {
                queda |= self.recoger_cola(q, &mut n.tramas);
            }
        }
        if queda {
            let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
        }
        if numero == AVISO_SEGUIR {
            for v in 0..vectores {
                self.chip.habilitar(v);
                let _ = self.vectores.confirmar(v);
            }
        } else if numero < vectores {
            self.chip.habilitar(numero);
            let _ = self.vectores.confirmar(numero);
        }
        n
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        let largo = envio.datos.len();
        let maximo = usize::from(self.config.mtu) + 18;
        if largo < 14 || (envio.segmentar.is_none() && largo > maximo) {
            return Err(ErrorTx::Medida);
        }
        if (envio.vlan.is_some() && !self.chip.capacidades().vlan)
            || envio.segmentar.is_some_and(|m| usize::from(m) + 58 > maximo)
        {
            return Err(ErrorTx::NoSoportado);
        }
        let q = usize::from(envio.cola) % self.tx.len().max(1);
        let Some(t) = self.tx.get_mut(q) else { return Err(ErrorTx::Ausente) };
        if let Err(e) = t.poner(envio, monotonico()) {
            if e == ErrorTx::ColaLlena {
                self.contadores.tx_errores = self.contadores.tx_errores.saturating_add(1);
            }
            return Err(e);
        }
        let cabeza = t.cabeza();
        self.chip.cola_tx(q as u16, cabeza);
        self.contadores.tx_tramas = self.contadores.tx_tramas.saturating_add(1);
        self.contadores.tx_bytes = self.contadores.tx_bytes.saturating_add(largo as u64);
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        let mut c = self.chip.capacidades();
        c.colas_envio = self.tx.len() as u16;
        c.colas_recepcion = self.rx.len() as u16;
        c
    }

    fn contadores(&self) -> Contadores {
        self.contadores.clone()
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !crate::mac_valida(&mac) {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "una MAC de grupo o de ceros"));
        }
        let antes = self.config.mac;
        self.config.mac = mac;
        if !self.suspendido
            && let Err(f) = self.chip.filtrar(&self.config, &mut self.diario)
        {
            self.config.mac = antes;
            return Err(f);
        }
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if mtu < 68 || mtu > self.chip.capacidades().mtu_maximo {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, format!("un MTU de {mtu}")));
        }
        self.config.mtu = mtu;
        if !self.suspendido && !self.ausente {
            self.reiniciar(Nivel::Colas)?;
        }
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.config.filtro = filtro.clone();
        if self.suspendido {
            return Ok(());
        }
        self.chip.filtrar(&self.config, &mut self.diario)
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        if !self.chip.capacidades().vlan {
            return Err(Fallo::no_soportado("las VLAN en el chip"));
        }
        self.config.vlans = vlan.map(|v| v.iter().copied().filter(|&i| i < 4096).collect());
        if self.suspendido {
            return Ok(());
        }
        self.chip.filtrar(&self.config, &mut self.diario)
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if self.suspendido {
            return Err(Fallo::nuevo(controlador::Causa::Suspendido, "el chip está quieto"));
        }
        self.chip.negociar(como, &mut self.diario)?;
        self.config.negociar = como;
        Ok(())
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        let c = self.chip.capacidades();
        if (que.magico && !c.despierta_magico) || (que.enlace && !c.despierta_enlace) {
            return Err(Fallo::no_soportado("despertar al equipo de esa forma"));
        }
        self.config.despertar = que;
        Ok(())
    }
}
