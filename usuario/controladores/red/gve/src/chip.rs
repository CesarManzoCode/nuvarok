//! Un gVNIC entero: arranque, colas, interrupciones, reinicio y apagado.
//!
//! Cada par de colas i usa dos bloques de aviso: el i para envío y el n+i para
//! recepción (n = pares); el 2n es el de gestión (enlace y pedido de reinicio).
//! El vector MSI-X de cada bloque es su número.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::familias::Reanudacion;
use controlador::familias::red::{Capacidades, Contadores, Envio, ErrorTx, EstadoEnlace, Novedades, velocidades};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Fallo};
use rednube::{Reinicios, TRAMAS_POR_VUELTA};

use crate::admin::{self, Descripcion, Formato, Orden, Ordenes, op};
use crate::{dqo, gqi};

/// Pares de colas que se usan como mucho: el servicio atiende con un solo hilo.
const MAX_PARES: u32 = 4;
const PASO_IRQ: usize = 64;
const SIN_LISTA: u32 = u32::MAX;
const GQI_IRQ_ACUSE: u32 = 1 << 31;
const GQI_IRQ_TAPAR: u32 = 1 << 30;
const GQI_IRQ_SUCESO: u32 = 1 << 29;
const DQO_IRQ_ACTIVAR: u32 = 1 << 0;
const DQO_IRQ_SIN_CAMBIAR: u32 = 3 << 3;
/// Cabeceras, etiquetas y relleno que puede sumar una trama al MTU.
const EXTRA: usize = 64;

enum Tx {
    Gqi(gqi::Tx),
    Dqo(dqo::Tx),
}

enum Rx {
    Gqi(gqi::Rx),
    Dqo(dqo::Rx),
}

impl Tx {
    fn pendientes(&self) -> usize {
        match self {
            Tx::Gqi(t) => t.pendientes(),
            Tx::Dqo(t) => t.pendientes(),
        }
    }
}

struct Par {
    tx: Tx,
    rx: Rx,
    /// Donde el aparato escribe el timbre y el contador de cada cola.
    recursos_tx: Coherente,
    recursos_rx: Coherente,
    timbre_tx: usize,
    timbre_rx: usize,
    irq_tx: usize,
    irq_rx: usize,
    contador_tx: usize,
}

/// Lo que existe mientras el aparato está en marcha.
struct Activo {
    ordenes: Ordenes,
    contadores: Option<Coherente>,
    irqs: Option<Coherente>,
    pares: Vec<Par>,
    tipos: dqo::Tipos,
    listas: Vec<u32>,
    tx_creadas: u32,
    rx_creadas: u32,
    recursos: bool,
}

#[derive(Default)]
struct Cuentas {
    rx_tramas: u64,
    rx_bytes: u64,
    rx_errores: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    interrupciones: u64,
}

pub struct Gve {
    aparato: Aparato,
    avisos: Avisos,
    pub diario: Diario,
    regs: Registros,
    timbres: Registros,
    dma: Dma,
    vectores: Option<Vectores>,
    activo: Option<Activo>,
    desc: Option<Descripcion>,
    pares: u16,
    mtu: u16,
    pub enlace: EstadoEnlace,
    cuentas: Cuentas,
    reinicios: Reinicios,
    pub ausente: bool,
    suspendido: bool,
}

/// Lee el índice de timbre que dejó el aparato y lo comprueba contra el BAR.
fn timbre(m: &Coherente, en: usize, largo_bar: usize) -> Result<usize, Fallo> {
    let indice = u32::from_be(m.leer32(en)) as usize;
    indice
        .checked_mul(4)
        .filter(|d| d.checked_add(4).is_some_and(|fin| fin <= largo_bar))
        .ok_or_else(|| Fallo::protocolo(format!("el aparato dio el timbre {} fuera del BAR de {:#x} bytes", indice, largo_bar)))
}

/// (páginas de la FIFO de envío, casillas de recepción, páginas que registra un par).
fn paginas_por_par(d: &Descripcion) -> (usize, usize, usize) {
    let fifo = (usize::from(d.entradas_tx) / 16).max(64);
    let mut rx = usize::from(d.entradas_rx);
    if d.formato == Formato::GqiQpl && d.paginas_rx != 0 {
        rx = rx.min(usize::from(d.paginas_rx));
    }
    // Las colas son potencias de dos.
    let rx = 1usize << rx.max(2).ilog2();
    (fifo, rx, if d.formato == Formato::GqiQpl { fifo + rx } else { 0 })
}

impl Gve {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario) -> Result<Gve, Fallo> {
        controlador::pci::Capacidades::de(&aparato).despertar()?;
        let regs = Registros::bar(&aparato, 0, admin::LARGO_REGISTROS)?;
        let timbres = Registros::bar(&aparato, 2, 4)?;
        // La dirección de la cola de órdenes es un número de página de 32 bits.
        let dma = Dma::nuevo(&aparato, 44)?;
        let mut g = Gve {
            aparato,
            avisos,
            diario,
            regs,
            timbres,
            dma,
            vectores: None,
            activo: None,
            desc: None,
            pares: 1,
            mtu: 1500,
            enlace: EstadoEnlace::default(),
            cuentas: Cuentas::default(),
            reinicios: Reinicios::default(),
            ausente: false,
            suspendido: false,
        };
        g.levantar()?;
        g.leer_enlace();
        Ok(g)
    }

    fn levantar(&mut self) -> Result<(), Fallo> {
        admin::reiniciar(&self.regs)?;
        let mut ordenes = Ordenes::nueva(&self.regs, &self.dma)?;
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("encender el bus maestro", e))?;
        if let Err(f) = admin::compatibilidad(&mut ordenes, &self.regs, &self.dma) {
            self.diario.anotar(format!("compatibilidad (se sigue igual): {}", f));
        }
        let desc = admin::describir(&mut ordenes, &self.regs, &self.dma)?;
        self.desc = Some(desc);
        self.diario.anotar(format!(
            "gVNIC {}: {} entradas de envío, {} de recepción, MTU máximo {}",
            desc.formato.nombre(),
            desc.entradas_tx,
            desc.entradas_rx,
            desc.mtu_maximo
        ));
        let pares = self.pedir_vectores(&desc)?;
        self.pares = pares;
        let mut activo = Activo {
            ordenes,
            contadores: None,
            irqs: None,
            pares: Vec::new(),
            tipos: Vec::new(),
            listas: Vec::new(),
            tx_creadas: 0,
            rx_creadas: 0,
            recursos: false,
        };
        let resultado = self.montar(&mut activo, &desc, pares);
        self.activo = Some(activo);
        if let Err(f) = resultado {
            self.apagar(true);
            return Err(f);
        }
        Ok(())
    }

    fn pedir_vectores(&mut self, d: &Descripcion) -> Result<u16, Fallo> {
        if let Some(v) = &self.vectores {
            return Ok(((v.cantidad() - 1) / 2).max(1) as u16);
        }
        let capacidad = self
            .aparato
            .capacidad_interrupciones(ModoInterrupcion::MsiX)
            .map_err(|e| Fallo::sistema("contar los vectores MSI-X", e))?;
        let mut n = admin::leer(&self.regs, admin::MAX_COLAS_TX)
            .min(admin::leer(&self.regs, admin::MAX_COLAS_RX))
            .min(u32::from(d.colas_por_defecto).max(1))
            .min(capacidad.saturating_sub(1) / 2)
            .clamp(1, MAX_PARES);
        let (_, _, paginas) = paginas_por_par(d);
        while n > 1 && u64::from(n) * paginas as u64 > d.max_paginas {
            n -= 1;
        }
        let v = Vectores::pedir_de(&self.aparato, &self.avisos, 0, 2 * n + 1, 2 * n + 1, &[ModoInterrupcion::MsiX])?;
        self.vectores = Some(v);
        Ok(n as u16)
    }

    fn montar(&mut self, a: &mut Activo, d: &Descripcion, pares: u16) -> Result<(), Fallo> {
        let n = usize::from(pares);
        let (paginas_fifo, entradas_rx, _) = paginas_por_par(d);
        let contadores = self.dma.coherente(usize::from(d.contadores) * 4)?;
        let irqs = self.dma.coherente(2 * n * PASO_IRQ)?;
        let orden = Orden::nueva(op::CONFIGURAR_RECURSOS)
            .u64(0, contadores.bus())
            .u64(8, irqs.bus())
            .u32(16, u32::from(d.contadores))
            .u32(20, 2 * n as u32)
            .u32(24, PASO_IRQ as u32)
            .u32(28, 0)
            .u8(32, d.formato.codigo());
        a.contadores = Some(contadores);
        a.irqs = Some(irqs);
        a.ordenes.ejecutar(&self.regs, orden, "configurar los recursos")?;
        a.recursos = true;

        if d.formato == Formato::DqoRda {
            let mem = self.dma.coherente(2048)?;
            let orden = Orden::nueva(op::MAPA_DE_TIPOS).u64(0, 2048).u64(8, mem.bus());
            a.ordenes.ejecutar(&self.regs, orden, "leer el mapa de tipos de paquete")?;
            let mut mapa = alloc::vec![0u8; 2048];
            mem.copiar_de(0, &mut mapa);
            a.tipos = mapa.chunks_exact(2).map(|p| (p[0], p[1])).collect();
        }

        let registradas = d.formato == Formato::GqiQpl;
        let maximo = usize::from(d.mtu_maximo) + EXTRA;
        let entradas_tx = usize::from(d.entradas_tx);
        for i in 0..pares {
            let (tx, rx) = match d.formato {
                Formato::DqoRda => (
                    Tx::Dqo(dqo::Tx::nueva(&self.dma, entradas_tx, entradas_tx)?),
                    Rx::Dqo(dqo::Rx::nueva(&self.dma, entradas_rx, entradas_rx, maximo)?),
                ),
                _ => (
                    Tx::Gqi(gqi::Tx::nueva(&self.dma, entradas_tx, paginas_fifo, registradas)?),
                    Rx::Gqi(gqi::Rx::nueva(&self.dma, entradas_rx, registradas, maximo)?),
                ),
            };
            a.pares.push(Par {
                tx,
                rx,
                recursos_tx: self.dma.coherente(64)?,
                recursos_rx: self.dma.coherente(64)?,
                timbre_tx: 0,
                timbre_rx: 0,
                irq_tx: 0,
                irq_rx: 0,
                contador_tx: usize::from(i),
            });
        }

        let max_tx = admin::leer(&self.regs, admin::MAX_COLAS_TX);
        for i in 0..n {
            if !registradas {
                break;
            }
            let Some(par) = a.pares.get(i) else { break };
            let listas = [
                (i as u32, match &par.tx {
                    Tx::Gqi(t) => t.paginas(),
                    Tx::Dqo(_) => None,
                }),
                (max_tx.wrapping_add(i as u32), match &par.rx {
                    Rx::Gqi(r) => r.paginas(),
                    Rx::Dqo(_) => None,
                }),
            ];
            for (id, paginas) in listas {
                let paginas = paginas.ok_or_else(|| Fallo::protocolo("una cola quedó sin sus páginas"))?;
                let mem = self.dma.coherente(paginas.len() * 8)?;
                for (k, p) in paginas.iter().enumerate() {
                    mem.escribir(k * 8, p.to_be());
                }
                dma::publicar();
                let orden = Orden::nueva(op::REGISTRAR_PAGINAS)
                    .u32(0, id)
                    .u32(4, paginas.len() as u32)
                    .u64(8, mem.bus())
                    .u64(16, gqi::PAGINA as u64);
                a.ordenes.ejecutar(&self.regs, orden, "registrar una lista de páginas")?;
                a.listas.push(id);
            }
        }

        for (i, par) in a.pares.iter().enumerate() {
            let i = i as u32;
            let lista = if registradas { max_tx.wrapping_add(i) } else { SIN_LISTA };
            let (anillo_desc, anillo_datos, bufs, largo_bufs) = match &par.rx {
                Rx::Gqi(r) => (r.anillo.bus(), r.datos.bus(), 0, 2048),
                Rx::Dqo(r) => (r.terminadas.bus(), r.libres.bus(), entradas_rx as u16, dqo::BUFER_RX as u16),
            };
            let orden = Orden::nueva(op::CREAR_RX)
                .u32(0, i)
                .u32(4, i)
                .u32(12, u32::from(pares) + i)
                .u64(16, par.recursos_rx.bus())
                .u64(24, anillo_desc)
                .u64(32, anillo_datos)
                .u32(40, lista)
                .u16(44, entradas_rx as u16)
                .u16(46, largo_bufs)
                .u16(48, bufs);
            a.ordenes.ejecutar(&self.regs, orden, "crear una cola de recepción")?;
            a.rx_creadas += 1;

            let (anillo, comp, entradas_comp) = match &par.tx {
                Tx::Gqi(t) => (t.anillo.bus(), 0, 0),
                Tx::Dqo(t) => (t.anillo.bus(), t.terminadas.bus(), d.entradas_tx),
            };
            let orden = Orden::nueva(op::CREAR_TX)
                .u32(0, i)
                .u64(8, par.recursos_tx.bus())
                .u64(16, anillo)
                .u32(24, if registradas { i } else { SIN_LISTA })
                .u32(28, i)
                .u64(32, comp)
                .u16(40, d.entradas_tx)
                .u16(42, entradas_comp);
            a.ordenes.ejecutar(&self.regs, orden, "crear una cola de envío")?;
            a.tx_creadas += 1;
        }

        dma::recoger();
        let largo_bar = self.timbres.largo();
        let Some(irqs) = &a.irqs else { return Err(Fallo::protocolo("faltan los índices de interrupción")) };
        for (i, par) in a.pares.iter_mut().enumerate() {
            par.timbre_tx = timbre(&par.recursos_tx, 0, largo_bar)?;
            par.timbre_rx = timbre(&par.recursos_rx, 0, largo_bar)?;
            par.irq_tx = timbre(irqs, i * PASO_IRQ, largo_bar)?;
            par.irq_rx = timbre(irqs, (n + i) * PASO_IRQ, largo_bar)?;
            par.contador_tx = u32::from_be(par.recursos_tx.leer32(4)) as usize;
            if par.contador_tx >= usize::from(d.contadores) {
                return Err(Fallo::protocolo(format!("el aparato dio el contador {} de {}", par.contador_tx, d.contadores)));
            }
        }

        a.ordenes
            .ejecutar(&self.regs, Orden::nueva(op::FIJAR_PARAMETRO).u32(0, 1).u64(8, u64::from(self.mtu)), "fijar el MTU")?;
        if d.rss_clave != 0 && d.rss_tabla != 0 && pares > 1 {
            if let Err(f) = self.configurar_rss(a, d, pares) {
                self.diario.avisar(format!("no se pudo configurar RSS (queda el del aparato): {}", f));
            }
        }

        for par in &mut a.pares {
            match &mut par.rx {
                Rx::Gqi(r) => self.timbres.escribir32(par.timbre_rx, r.llenos.to_be()),
                Rx::Dqo(r) => {
                    if let Some(v) = r.llenar() {
                        self.timbres.escribir32(par.timbre_rx, v);
                    }
                }
            }
            match d.formato {
                Formato::DqoRda => {
                    // El intervalo entre avisos va en unidades de 2 µs, desde el bit 5.
                    self.timbres.escribir32(par.irq_tx, DQO_IRQ_ACTIVAR | 25 << 5);
                    self.timbres.escribir32(par.irq_rx, DQO_IRQ_ACTIVAR | 10 << 5);
                }
                _ => {
                    self.timbres.escribir32(par.irq_tx, 0);
                    self.timbres.escribir32(par.irq_rx, 0);
                }
            }
        }
        // La versión del controlador se escribe byte a byte en el mismo registro.
        for b in b"Nuvarok\n" {
            self.regs.escribir8(admin::VERSION_CONTROLADOR, *b);
        }
        Ok(())
    }

    fn configurar_rss(&mut self, a: &mut Activo, d: &Descripcion, pares: u16) -> Result<(), Fallo> {
        let largo_clave = usize::from(d.rss_clave);
        let entradas = usize::from(d.rss_tabla);
        let clave = self.dma.coherente(largo_clave)?;
        let bytes: Vec<u8> = rednube::CLAVE_RSS.iter().copied().cycle().take(largo_clave).collect();
        clave.copiar_a(0, &bytes);
        let tabla = self.dma.coherente(entradas * 4)?;
        for (i, cola) in rednube::indireccion(entradas, pares).into_iter().enumerate() {
            tabla.escribir(i * 4, u32::from(cola).to_be());
        }
        dma::publicar();
        // Toeplitz sobre TCP y UDP de IPv4 e IPv6, y sobre IPv4 e IPv6 solos.
        let tipos: u16 = 1 << 0 | 1 << 1 | 1 << 2 | 1 << 4 | 1 << 6 | 1 << 7;
        let orden = Orden::nueva(op::CONFIGURAR_RSS)
            .u16(0, tipos)
            .u8(2, 1)
            .u16(4, d.rss_clave)
            .u16(6, d.rss_tabla)
            .u64(8, clave.bus())
            .u64(16, tabla.bus());
        a.ordenes.ejecutar(&self.regs, orden, "configurar RSS")
    }

    /// Deja el aparato quieto y suelta las colas. Con `con_ordenes` se las
    /// devuelve una por una antes del reinicio; sin él (aparato colgado) solo
    /// se reinicia.
    fn apagar(&mut self, con_ordenes: bool) {
        let Some(mut a) = self.activo.take() else {
            let _ = self.aparato.bus_maestro(false);
            return;
        };
        if !self.ausente {
            if con_ordenes && let Err(f) = Self::devolver(&mut a, &self.regs) {
                self.diario.anotar(format!("al apagar: {}", f));
            }
            if let Err(f) = admin::reiniciar(&self.regs) {
                self.diario.avisar(format!("al apagar: {}", f));
            }
        }
        let _ = self.aparato.bus_maestro(false);
        drop(a);
    }

    fn devolver(a: &mut Activo, regs: &Registros) -> Result<(), Fallo> {
        for i in 0..a.tx_creadas {
            a.ordenes.ejecutar(regs, Orden::nueva(op::DESTRUIR_TX).u32(0, i), "destruir una cola de envío")?;
        }
        for i in 0..a.rx_creadas {
            a.ordenes.ejecutar(regs, Orden::nueva(op::DESTRUIR_RX).u32(0, i), "destruir una cola de recepción")?;
        }
        for &id in &a.listas {
            a.ordenes.ejecutar(regs, Orden::nueva(op::SOLTAR_PAGINAS).u32(0, id), "soltar una lista de páginas")?;
        }
        if a.recursos {
            a.ordenes.ejecutar(regs, Orden::nueva(op::SOLTAR_RECURSOS), "soltar los recursos")?;
        }
        Ok(())
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.diario.avisar(format!("se reinicia el aparato: {}", motivo));
        if !self.reinicios.permitir(monotonico()) {
            self.diario.avisar("demasiados reinicios seguidos: se da por perdido");
            self.apagar(false);
            self.ausente = true;
            return;
        }
        self.apagar(false);
        if let Err(f) = self.levantar() {
            self.diario.avisar(format!("no volvió a arrancar: {}", f));
            self.ausente = true;
        }
    }

    /// Lee el estado del enlace; `Some` si cambió.
    fn leer_enlace(&mut self) -> Option<EstadoEnlace> {
        let arriba = self.activo.is_some() && admin::leer(&self.regs, admin::ESTADO_APARATO) & admin::ENLACE != 0;
        if arriba == self.enlace.arriba {
            return None;
        }
        let mut velocidad = 0;
        if arriba && let Some(a) = &mut self.activo {
            match admin::velocidad(&mut a.ordenes, &self.regs, &self.dma) {
                Ok(v) => velocidad = v,
                Err(f) => self.diario.anotar(format!("velocidad: {}", f)),
            }
        }
        self.enlace = EstadoEnlace { arriba, velocidad, duplex: if arriba { 2 } else { 0 } };
        Some(self.enlace)
    }

    /// Libera los envíos terminados de todas las colas.
    fn recoger_envios(&mut self) -> bool {
        let Some(a) = &mut self.activo else { return true };
        let mut bien = true;
        for par in &mut a.pares {
            match &mut par.tx {
                Tx::Gqi(t) => {
                    if let Some(c) = &a.contadores {
                        t.recoger(u32::from_be(c.leer32(par.contador_tx * 4)));
                    }
                }
                Tx::Dqo(t) => bien &= t.recoger(),
            }
        }
        bien
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        if self.suspendido || self.ausente {
            return novedades;
        }
        let n = u32::from(self.pares);
        if numero == 2 * n {
            let estado = admin::leer(&self.regs, admin::ESTADO_APARATO);
            if estado != u32::MAX && estado & admin::PIDE_REINICIO != 0 {
                self.reiniciar("lo pidió el aparato");
            }
            novedades.enlace = self.leer_enlace();
        } else {
            if !self.recoger_envios() {
                self.reiniciar("nombró un envío que no tenía");
                return novedades;
            }
            if let Some(a) = &mut self.activo {
                if numero < n
                    && let Some(par) = a.pares.get(numero as usize)
                {
                    match par.tx {
                        Tx::Gqi(_) => self.timbres.escribir32(par.irq_tx, (GQI_IRQ_ACUSE | GQI_IRQ_SUCESO).to_be()),
                        Tx::Dqo(_) => self.timbres.escribir32(par.irq_tx, DQO_IRQ_SIN_CAMBIAR | DQO_IRQ_ACTIVAR),
                    }
                }
                let cola = numero.wrapping_sub(n);
                if cola < n
                    && let Some(par) = a.pares.get_mut(cola as usize)
                {
                    let mut queda = false;
                    match &mut par.rx {
                        Rx::Gqi(r) => {
                            self.timbres.escribir32(par.irq_rx, GQI_IRQ_TAPAR.to_be());
                            if r.recoger(cola as u16, TRAMAS_POR_VUELTA, &mut novedades.tramas) {
                                self.timbres.escribir32(par.timbre_rx, r.llenos.to_be());
                            }
                            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(core::mem::take(&mut r.errores));
                            if !r.hay_trabajo() {
                                self.timbres.escribir32(par.irq_rx, (GQI_IRQ_ACUSE | GQI_IRQ_SUCESO).to_be());
                                dma::barrera();
                            }
                            queda |= r.hay_trabajo();
                        }
                        Rx::Dqo(r) => {
                            if let Some(v) = r.recoger(cola as u16, TRAMAS_POR_VUELTA, &a.tipos, &mut novedades.tramas) {
                                self.timbres.escribir32(par.timbre_rx, v);
                            }
                            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(core::mem::take(&mut r.errores));
                            if !r.hay_trabajo() {
                                self.timbres.escribir32(par.irq_rx, DQO_IRQ_SIN_CAMBIAR | DQO_IRQ_ACTIVAR);
                                dma::barrera();
                            }
                            queda |= r.hay_trabajo();
                        }
                    }
                    if queda && let Err(f) = self.avisos.avisar(numero, [0; 4]) {
                        self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
                    }
                }
            }
        }
        for t in &novedades.tramas {
            self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
            self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(t.datos.len() as u64);
        }
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(numero);
        }
        novedades
    }

    /// Cada segundo: retiro, pedido de reinicio, colas colgadas y enlace.
    pub fn revisar(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        let estado = admin::leer(&self.regs, admin::ESTADO_APARATO);
        if estado == u32::MAX && admin::leer(&self.regs, admin::MAX_COLAS_TX) == u32::MAX {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        if estado & admin::PIDE_REINICIO != 0 {
            self.reiniciar("lo pidió el aparato");
        }
        let bien = self.recoger_envios();
        let ahora = monotonico();
        let mut colgada = !bien;
        let n = u32::from(self.pares);
        if let Some(a) = &mut self.activo {
            for (i, par) in a.pares.iter_mut().enumerate() {
                let pendientes = par.tx.pendientes() != 0;
                colgada |= match &mut par.tx {
                    Tx::Gqi(t) => t.vigia.colgada(u64::from(t.hechas), pendientes, ahora),
                    Tx::Dqo(t) => t.vigia.colgada(t.hechos, pendientes, ahora),
                };
                // Por si se perdió el aviso de recepción.
                let hay = match &par.rx {
                    Rx::Gqi(r) => r.hay_trabajo(),
                    Rx::Dqo(r) => r.hay_trabajo(),
                };
                if hay {
                    let _ = self.avisos.avisar(n + i as u32, [0; 4]);
                }
            }
        }
        if colgada {
            self.reiniciar("una cola de envío dejó de avanzar");
        }
        self.leer_enlace()
    }

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente || self.activo.is_none() {
            return Err(ErrorTx::Ausente);
        }
        let c = rednube::revisar_envio(envio, &self.capacidades(), self.mtu)?;
        self.recoger_envios();
        let Some(par) = self.activo.as_mut().and_then(|a| a.pares.get_mut(usize::from(envio.cola))) else {
            return Err(ErrorTx::NoSoportado);
        };
        let resultado = match &mut par.tx {
            Tx::Gqi(t) => t.enviar(envio, &c).map(u32::to_be),
            Tx::Dqo(t) => t.enviar(envio, &c),
        };
        match resultado {
            Ok(v) => {
                self.timbres.escribir32(par.timbre_tx, v);
                self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
                self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(envio.datos.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.cuentas.tx_errores = self.cuentas.tx_errores.saturating_add(1);
                Err(e)
            }
        }
    }

    pub fn mac(&self) -> [u8; 6] {
        self.desc.map_or([0; 6], |d| d.mac)
    }

    pub fn chip(&self) -> String {
        format!("Google gVNIC ({})", self.desc.map_or("sin describir", |d| d.formato.nombre()))
    }

    pub fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: self.desc.map_or(1500, |d| d.mtu_maximo),
            colas_envio: self.pares,
            colas_recepcion: self.pares,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65535,
            velocidades: velocidades::G10 | velocidades::G25 | velocidades::G50 | velocidades::G100 | velocidades::G200,
            ..Capacidades::default()
        }
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let maximo = self.capacidades().mtu_maximo;
        if !(68..=maximo).contains(&mtu) {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, format!("MTU {} fuera de 68..{}", mtu, maximo)));
        }
        let Some(a) = &mut self.activo else { return Err(Fallo::ausente("fijar el MTU")) };
        a.ordenes.ejecutar(&self.regs, Orden::nueva(op::FIJAR_PARAMETRO).u32(0, 1).u64(8, u64::from(mtu)), "fijar el MTU")?;
        self.mtu = mtu;
        Ok(())
    }

    pub fn contadores(&self) -> Contadores {
        let c = &self.cuentas;
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: c.rx_errores,
            rx_perdidas: 0,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores,
            interrupciones: c.interrupciones,
            otros: alloc::vec![(String::from("reinicios"), self.reinicios.total)],
        }
    }

    pub fn describir(&self) -> String {
        let mut t = format!(
            "{}, {} pares de colas, MTU {}, MAC {}\n",
            self.chip(),
            self.pares,
            self.mtu,
            rednube::texto_mac(&self.mac())
        );
        if !self.suspendido && !self.ausente {
            t.push_str(&format!("estado del aparato {:#010x}\n", admin::leer(&self.regs, admin::ESTADO_APARATO)));
        }
        if let Some(a) = &self.activo {
            for (i, par) in a.pares.iter().enumerate() {
                t.push_str(&format!("cola {}: {} envíos pendientes\n", i, par.tx.pendientes()));
            }
        }
        t
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let perdidas: usize = self.activo.as_ref().map_or(0, |a| a.pares.iter().map(|p| p.tx.pendientes()).sum());
        self.apagar(true);
        self.suspendido = true;
        self.enlace = EstadoEnlace::default();
        alloc::vec![format!("aparato reiniciado y bus maestro apagado; {} envíos sin confirmar", perdidas)]
    }

    pub fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        // La tabla MSI-X no sobrevive a la suspensión: se pide de nuevo.
        self.vectores = None;
        self.levantar()?;
        self.leer_enlace();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("colas creadas de nuevo")] })
    }
}

impl Drop for Gve {
    fn drop(&mut self) {
        self.apagar(true);
    }
}
