//! Un ENA entero: arranque, colas, sucesos, vigilancia, reinicio y apagado.
//!
//! El vector MSI-X 0 es el de gestión (sucesos) y el i+1 el del par de colas i,
//! que comparten sus dos anillos de terminaciones.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::familias::Reanudacion;
use controlador::familias::red::{
    Capacidades, Contadores, Envio, ErrorTx, EstadoEnlace, Novedades, velocidades,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Causa, Fallo};
use rednube::{Cabeceras, Red, Reinicios, TRAMAS_POR_VUELTA};

use crate::admin::{self, Admin, Orden, Suceso, car, op};
use crate::cola::{self, ColaRx, ColaTx, Llq, Meta, Pedido};
use crate::regs::{self, Regs, motivo};

/// Pares de colas que se usan como mucho: el servicio atiende con un solo hilo.
const MAX_PARES: u32 = 4;
const ENTRADAS: u32 = 1024;
const ENTRADAS_MINIMAS: u32 = 64;
/// Latido del aparato si no da su propio plazo.
const PLAZO_LATIDO_MS: u64 = 6000;
/// Permitir la interrupción, con las esperas para juntar avisos de recepción y envío.
const DESTAPAR: u32 = 1 << 30 | 50 << 15 | 20;
const SQ_ENVIO: u8 = 1 << 5;
const SQ_RECEPCION: u8 = 2 << 5;
const EN_EQUIPO: u8 = 1;
const EN_APARATO: u8 = 3;
/// Capacidad: motivos de reinicio de más de 4 bits.
const CAP_MOTIVOS: u32 = 1 << 3;

/// Lo que el aparato dice de sí mismo.
#[derive(Clone, Copy)]
struct Info {
    mac: [u8; 6],
    mtu_maximo: u16,
    soportadas: u32,
    capacidades: u32,
    pares: u32,
    entradas_tx: u16,
    entradas_rx: u16,
    descargas_tx: u32,
    descargas_rx: u32,
    llq: Option<Llq>,
}

impl Info {
    fn tiene(&self, caracteristica: u8) -> bool {
        self.soportadas & 1 << caracteristica != 0
    }
}

struct Par {
    tx: ColaTx,
    rx: ColaRx,
}

/// Lo que existe mientras el aparato está en marcha.
struct Activo {
    admin: Admin,
    /// Lo que se le contó del equipo; el aparato lo puede volver a leer.
    anfitrion: Option<Coherente>,
    pares: Vec<Par>,
    ultimo_latido: i64,
    plazo_latido: Option<i64>,
}

#[derive(Default)]
struct Cuentas {
    rx_tramas: u64,
    rx_bytes: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    interrupciones: u64,
}

pub struct Ena {
    aparato: Aparato,
    avisos: Avisos,
    pub diario: Diario,
    regs: Regs,
    /// El BAR 2: donde van las colas de baja latencia.
    memoria_bar: Option<Registros>,
    dma: Dma,
    funcion_virtual: bool,
    vectores: Option<Vectores>,
    activo: Option<Activo>,
    info: Option<Info>,
    pares: u16,
    mtu: u16,
    pub enlace: EstadoEnlace,
    dicho: EstadoEnlace,
    cuentas: Cuentas,
    /// Las del aparato: bytes y tramas enviados y recibidos, y perdidas.
    del_aparato: [u64; 7],
    perdidas_latido: u64,
    reinicios: Reinicios,
    vueltas: u32,
    pub ausente: bool,
    suspendido: bool,
}

fn potencia(n: u32) -> u32 {
    if n == 0 { 0 } else { 1 << n.ilog2() }
}

fn dentro(registros: usize, en: u32) -> Result<usize, Fallo> {
    let en = en as usize;
    if en % 4 != 0 || en.checked_add(4).is_none_or(|fin| fin > registros) {
        return Err(Fallo::protocolo(format!("el aparato dio el registro {:#x} fuera de su BAR de {:#x} bytes", en, registros)));
    }
    Ok(en)
}

fn crear_cq(admin: &mut Admin, regs: &Regs, cq: &mut cola::Cq, ancho: usize, entradas: u16, vector: u32) -> Result<(), Fallo> {
    let orden = Orden::nueva(op::CREAR_CQ)
        // Con interrupción.
        .u8(4, 1 << 5)
        .u8(5, (ancho / 4) as u8)
        .u16(6, entradas)
        .u32(8, vector)
        .direccion(12, cq.memoria.bus());
    let r = admin.ejecutar(regs, orden, "crear un anillo de terminaciones")?;
    cq.idx = r.u16(0);
    cq.destapar = dentro(regs.mmio().largo(), r.u32(12))?;
    Ok(())
}

impl Ena {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario) -> Result<Ena, Fallo> {
        let config = controlador::pci::Capacidades::de(&aparato);
        config.despertar()?;
        let funcion_virtual = config.leer16(2)? & 0xfff0 == 0xec20;
        // El bit 0 de la revisión apaga la lectura sin lectura de bus.
        let sin_lectura = config.leer8(8)? & 1 == 0;
        let mmio = Registros::bar(&aparato, 0, regs::LARGO)?;
        let caps = mmio.leer32(regs::CAPS);
        let bits = caps >> 8 & 0xff;
        if caps == u32::MAX || !(32..=48).contains(&bits) {
            return Err(Fallo::protocolo(format!("el aparato dice tener capacidades {:#x}", caps)));
        }
        let dma = Dma::nuevo(&aparato, bits)?;
        let respuesta = dma.coherente(4096)?;
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("encender el bus maestro", e))?;
        let memoria_bar = Registros::bar(&aparato, 2, 4096).ok();
        let mut e = Ena {
            aparato,
            avisos,
            diario,
            regs: Regs::nuevos(mmio, respuesta, sin_lectura),
            memoria_bar,
            dma,
            funcion_virtual,
            vectores: None,
            activo: None,
            info: None,
            pares: 1,
            mtu: 1500,
            enlace: EstadoEnlace::default(),
            dicho: EstadoEnlace::default(),
            cuentas: Cuentas::default(),
            del_aparato: [0; 7],
            perdidas_latido: 0,
            reinicios: Reinicios::default(),
            vueltas: 0,
            ausente: false,
            suspendido: false,
        };
        e.levantar()?;
        e.dicho = e.enlace;
        Ok(e)
    }

    fn extendidos(&self) -> bool {
        self.info.is_some_and(|i| i.capacidades & CAP_MOTIVOS != 0)
    }

    fn levantar(&mut self) -> Result<(), Fallo> {
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("encender el bus maestro", e))?;
        let plazo = self.regs.reiniciar(motivo::NORMAL, self.extendidos())?;
        let version = self.regs.leer(regs::VERSION_CONTROLADOR);
        // La menor admitida es la 0.0.1.
        if version == u32::MAX || version & 0x00ff_ffff == 0 {
            return Err(Fallo::protocolo(format!("versión de controladora {:#x} no admitida", version)));
        }
        let mut activo = Activo {
            admin: Admin::nueva(&self.regs, &self.dma, plazo)?,
            anfitrion: None,
            pares: Vec::new(),
            ultimo_latido: monotonico(),
            plazo_latido: None,
        };
        let resultado = self.montar(&mut activo);
        self.activo = Some(activo);
        if let Err(f) = resultado {
            self.apagar(motivo::ESTADO_INVALIDO, false);
            return Err(f);
        }
        // El aparato dice el enlace al darle la cola de sucesos.
        controlador::espera::hasta(500_000, || {
            self.sucesos();
            self.enlace.arriba
        });
        Ok(())
    }

    fn montar(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        if let Err(f) = self.contar_del_equipo(a) {
            self.diario.anotar(format!("datos del equipo (se sigue sin darlos): {}", f));
        }
        let mut info = self.preguntar(&mut a.admin)?;

        let r = a.admin.leer(&self.regs, car::SUCESOS, 0, None, "leer los sucesos que admite")?;
        let grupos = admin::GRUPOS & r.u32(0);
        a.admin.ejecutar(&self.regs, Orden::fijar(car::SUCESOS).u32(24, grupos), "pedir los sucesos")?;
        if grupos & admin::GRUPO_LATIDO != 0 {
            let mut ms = PLAZO_LATIDO_MS;
            if info.tiene(car::PISTAS) {
                match a.admin.leer(&self.regs, car::PISTAS, 0, None, "leer los plazos sugeridos") {
                    Ok(r) if r.u16(2) != 0 => ms = u64::from(r.u16(2)),
                    Ok(_) => {}
                    Err(f) => self.diario.anotar(format!("plazos sugeridos: {}", f)),
                }
            }
            // 0xFFFF: sin plazo.
            a.plazo_latido = (ms != 0xffff).then(|| ms.saturating_mul(1_000_000) as i64);
        }

        match self.configurar_llq(&mut a.admin, &info) {
            Ok(Some((llq, entradas))) => (info.llq, info.entradas_tx) = (Some(llq), entradas),
            Ok(None) => {}
            Err(f) => self.diario.avisar(format!("sin cola de baja latencia: {}", f)),
        }
        self.info = Some(info);

        let pares = self.pedir_vectores(info.pares)?;
        self.pares = pares;
        for i in 0..pares {
            let par = self.crear_par(&mut a.admin, &info, u32::from(i))?;
            a.pares.push(par);
        }
        if pares > 1
            && let Err(f) = self.configurar_rss(a, &info)
        {
            self.diario.avisar(format!("no se pudo configurar RSS (queda el del aparato): {}", f));
        }
        self.decir_mtu(&mut a.admin, &info, self.mtu)?;

        a.admin.activar_avisos(&self.regs);
        a.ultimo_latido = monotonico();
        for par in &mut a.pares {
            if let Some(v) = par.rx.llenar()? {
                self.regs.escribir(par.rx.timbre, v);
            }
            self.regs.escribir(par.tx.cq.destapar, DESTAPAR);
        }
        Ok(())
    }

    fn contar_del_equipo(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        let m = self.dma.coherente(4096)?;
        m.copiar_a(4, b"Nuvarok");
        // Versión del controlador, de la especificación (2.0) y lo que se sabe
        // hacer: desplazamiento de recepción y clave de RSS propia.
        m.escribir(172, 1u32);
        m.escribir(184, 0x0200u16);
        m.escribir(188, MAX_PARES as u16);
        m.escribir(192, 1u32 << 1 | 1 << 4);
        dma::publicar();
        let orden = Orden::fijar(car::ANFITRION).direccion(20, m.bus());
        a.anfitrion = Some(m);
        a.admin.ejecutar(&self.regs, orden, "dar los datos del equipo")?;
        Ok(())
    }

    fn preguntar(&mut self, admin: &mut Admin) -> Result<Info, Fallo> {
        let r = admin.leer(&self.regs, car::ATRIBUTOS, 0, None, "leer los atributos")?;
        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = r.u8(24 + i);
        }
        if !rednube::mac_valida(&mac) {
            mac = rednube::mac_al_azar();
            self.diario.avisar("el aparato no dio una dirección válida: se usa una al azar");
        }
        let mut info = Info {
            mac,
            mtu_maximo: r.u32(32).min(u32::from(u16::MAX)) as u16,
            soportadas: r.u32(8),
            capacidades: r.u32(12),
            pares: 0,
            entradas_tx: 0,
            entradas_rx: 0,
            descargas_tx: 0,
            descargas_rx: 0,
            llq: None,
        };
        // (colas SQ y CQ de envío y recepción, profundidades).
        let (colas, tx, rx) = if info.tiene(car::COLAS_EXT) {
            let r = admin.leer(&self.regs, car::COLAS_EXT, 1, None, "leer los topes de colas")?;
            let colas = r.u32(4).min(r.u32(8)).min(r.u32(12)).min(r.u32(16));
            (colas, r.u32(20).min(r.u32(24)), r.u32(28).min(r.u32(32)))
        } else {
            let r = admin.leer(&self.regs, car::COLAS, 0, None, "leer los topes de colas")?;
            let d = r.u32(4).min(r.u32(12));
            (r.u32(0).min(r.u32(8)), d, d)
        };
        let (tx, rx) = (potencia(tx.min(ENTRADAS)), potencia(rx.min(ENTRADAS)));
        if colas == 0 || tx < ENTRADAS_MINIMAS || rx < ENTRADAS_MINIMAS {
            return Err(Fallo::protocolo(format!("el aparato ofrece {} colas de {} y {} entradas", colas, tx, rx)));
        }
        info.pares = colas.min(MAX_PARES);
        (info.entradas_tx, info.entradas_rx) = (tx as u16, rx as u16);

        let r = admin.leer(&self.regs, car::DESCARGAS, 0, None, "leer las descargas")?;
        info.descargas_tx = r.u32(0);
        info.descargas_rx = r.u32(8);
        Ok(info)
    }

    /// Pone las colas de envío en memoria del aparato, si puede: cómo quedan y
    /// cuántas entradas tienen.
    fn configurar_llq(&mut self, admin: &mut Admin, info: &Info) -> Result<Option<(Llq, u16)>, Fallo> {
        let Some(bar) = self.memoria_bar.as_ref().map(Registros::largo) else { return Ok(None) };
        if !info.tiene(car::LLQ) {
            return Ok(None);
        }
        let r = admin.leer(&self.regs, car::LLQ, 1, None, "leer la cola de baja latencia")?;
        // Cabecera dentro de la línea de descriptores.
        if r.u32(0) == 0 || r.u16(8) & 1 == 0 {
            return Ok(None);
        }
        let (tamanos, recomendado) = (r.u16(12), r.u8(25));
        let (codigo, linea): (u16, usize) = if recomendado == 4 && tamanos & 4 != 0 {
            (4, 256)
        } else if tamanos & 1 != 0 {
            (1, 128)
        } else if tamanos & 2 != 0 {
            (2, 192)
        } else if tamanos & 4 != 0 {
            (4, 256)
        } else {
            return Ok(None);
        };
        // Descriptores antes de la cabecera: el valor es también su bit.
        let Some(antes) = [2u16, 1, 4, 8].into_iter().find(|&n| r.u16(16) & n != 0) else { return Ok(None) };
        let (paso, por_linea): (u16, usize) = if r.u16(20) & 2 != 0 {
            (2, linea / 16)
        } else if r.u16(20) & 1 != 0 {
            (1, 1)
        } else {
            return Ok(None);
        };
        let modos = r.u16(28) & 3;
        let llq = Llq { linea, antes: usize::from(antes), por_linea, sin_cache_meta: modos & 1 != 0 };
        if llq.cabecera() == 0 {
            return Ok(None);
        }
        // Un envío puede ocupar dos líneas: con menos entre timbres no sirve.
        if modos & 2 != 0 && usize::from(r.u16(30)) / linea < 2 {
            return Ok(None);
        }
        let mut tope = r.u32(4);
        if linea == 256 {
            tope = if r.u16(26) != 0 { u32::from(r.u16(26)) } else { tope / 2 };
        }
        let entradas = potencia(tope.min(u32::from(info.entradas_tx)));
        if entradas < ENTRADAS_MINIMAS
            || entradas as usize * linea * info.pares as usize > bar
        {
            return Ok(None);
        }
        let orden = Orden::fijar(car::LLQ).u16(30, 1).u16(34, codigo).u16(38, antes).u16(42, paso).u16(48, modos);
        admin.ejecutar(&self.regs, orden, "configurar la cola de baja latencia")?;
        Ok(Some((llq, entradas as u16)))
    }

    fn pedir_vectores(&mut self, quiere: u32) -> Result<u16, Fallo> {
        if let Some(v) = &self.vectores {
            return Ok(v.cantidad().saturating_sub(1).min(quiere).max(1) as u16);
        }
        let hay = self
            .aparato
            .capacidad_interrupciones(ModoInterrupcion::MsiX)
            .map_err(|e| Fallo::sistema("contar los vectores MSI-X", e))?;
        let n = quiere.min(hay.saturating_sub(1)).max(1);
        let v = Vectores::pedir_de(&self.aparato, &self.avisos, 0, n + 1, 2, &[ModoInterrupcion::MsiX])?;
        let n = v.cantidad().saturating_sub(1).min(n);
        self.vectores = Some(v);
        Ok(n as u16)
    }

    fn crear_par(&mut self, admin: &mut Admin, info: &Info, i: u32) -> Result<Par, Fallo> {
        let largo = self.regs.mmio().largo();
        let entradas_tx = info.entradas_tx;
        let mut tx = ColaTx::nueva(&self.dma, entradas_tx, info.llq)?;
        let mut rx = ColaRx::nueva(&self.dma, info.entradas_rx)?;
        crear_cq(admin, &self.regs, &mut tx.cq, cola::TERMINADA_TX, entradas_tx, i + 1)?;
        let mut orden = Orden::nueva(op::CREAR_SQ)
            .u8(4, SQ_ENVIO)
            .u8(6, if info.llq.is_some() { EN_APARATO } else { EN_EQUIPO })
            .u8(7, 1)
            .u16(8, tx.cq.idx)
            .u16(10, entradas_tx);
        if let Some(bus) = tx.bus_anillo() {
            orden = orden.direccion(12, bus);
        }
        let r = admin.ejecutar(&self.regs, orden, "crear una cola de envío")?;
        tx.sq = r.u16(0);
        tx.timbre = dentro(largo, r.u32(4))?;
        if let Some(llq) = info.llq {
            let desde = r.u32(8) as usize;
            let fin = desde.checked_add(usize::from(entradas_tx) * llq.linea);
            let bar = self.memoria_bar.as_ref().map_or(0, Registros::largo);
            if desde % 8 != 0 || fin.is_none_or(|f| f > bar) {
                return Err(Fallo::protocolo(format!("el aparato puso la cola en {:#x} de un BAR de {:#x} bytes", desde, bar)));
            }
            tx.desde_llq = desde;
        }

        crear_cq(admin, &self.regs, &mut rx.cq, cola::TERMINADA_RX, info.entradas_rx, i + 1)?;
        let orden = Orden::nueva(op::CREAR_SQ)
            .u8(4, SQ_RECEPCION)
            .u8(6, EN_EQUIPO)
            .u8(7, 1)
            .u16(8, rx.cq.idx)
            .u16(10, info.entradas_rx)
            .direccion(12, rx.anillo.bus());
        let r = admin.ejecutar(&self.regs, orden, "crear una cola de recepción")?;
        rx.sq = r.u16(0);
        rx.timbre = dentro(largo, r.u32(4))?;
        Ok(Par { tx, rx })
    }

    fn configurar_rss(&mut self, a: &mut Activo, info: &Info) -> Result<(), Fallo> {
        if !info.tiene(car::RSS_TABLA) {
            return Err(Fallo::no_soportado("la tabla de reparto"));
        }
        let r = a.admin.leer(&self.regs, car::RSS_TABLA, 1, None, "leer la tabla de reparto")?;
        let (minimo, maximo) = (r.u16(0), r.u16(2).min(16));
        let log = 7u16.max(minimo).min(maximo);
        let entradas = 1usize << log;
        let tabla = self.dma.coherente(entradas * 4)?;
        for (i, cola) in rednube::indireccion(entradas, self.pares).into_iter().enumerate() {
            // Cada entrada nombra la cola de recepción por su número de SQ.
            let sq = a.pares.get(usize::from(cola)).map_or(0, |p| p.rx.sq);
            tabla.escribir(i * 4, u32::from(sq));
        }
        dma::publicar();
        let orden = Orden::fijar(car::RSS_TABLA).con_memoria(tabla.bus(), entradas as u32 * 4).u16(24, log).u32(28, u32::MAX);
        a.admin.ejecutar(&self.regs, orden, "dar la tabla de reparto")?;

        if info.tiene(car::RSS_FUNCION) {
            let clave = self.dma.coherente(48)?;
            let memoria = Some((clave.bus(), 48));
            let r = a.admin.leer(&self.regs, car::RSS_FUNCION, 0, memoria, "leer la función de reparto")?;
            // Toeplitz es la función 1.
            if r.u32(0) & 1 << 1 != 0 {
                clave.escribir(0, 10u32);
                clave.escribir(4, 0u32);
                // El aparato quiere los bytes de la clave del último al primero.
                let mut al_reves = rednube::CLAVE_RSS;
                al_reves.reverse();
                clave.copiar_a(8, &al_reves);
                dma::publicar();
                let orden = Orden::fijar(car::RSS_FUNCION).con_memoria(clave.bus(), 48).u32(24, 1 << 1).u32(28, 0);
                a.admin.ejecutar(&self.regs, orden, "fijar la función de reparto")?;
            }
        }
        if info.tiene(car::RSS_ENTRADA) {
            let campos = self.dma.coherente(256)?;
            let memoria = Some((campos.bus(), 256));
            let r = a.admin.leer(&self.regs, car::RSS_ENTRADA, 0, memoria, "leer los campos del reparto")?;
            let orden_de_campos = r.u16(0) & (1 << 1 | 1 << 2);
            // TCP y UDP: direcciones y puertos; IP sola: direcciones; lo demás: las MAC.
            let pedidos: [u16; 8] = [0x3c, 0x3c, 0x3c, 0x3c, 0x0c, 0x0c, 0x0c, 0x03];
            for (i, pedido) in pedidos.into_iter().enumerate() {
                let admite = campos.leer32(i * 4) as u16;
                campos.escribir(64 + i * 4, u32::from(pedido & admite));
            }
            dma::publicar();
            let orden = Orden::fijar(car::RSS_ENTRADA).con_memoria(campos.bus(), 256).u16(22, orden_de_campos);
            a.admin.ejecutar(&self.regs, orden, "fijar los campos del reparto")?;
        }
        Ok(())
    }

    fn decir_mtu(&mut self, admin: &mut Admin, info: &Info, mtu: u16) -> Result<(), Fallo> {
        if !info.tiene(car::MTU) {
            return if mtu == 1500 { Ok(()) } else { Err(Fallo::no_soportado("cambiar el MTU")) };
        }
        admin.ejecutar(&self.regs, Orden::fijar(car::MTU).u32(20, u32::from(mtu)), "fijar el MTU")?;
        Ok(())
    }

    /// Deja el aparato quieto y suelta las colas. Con `con_ordenes` se las
    /// devuelve antes una por una.
    fn apagar(&mut self, causa: u32, con_ordenes: bool) {
        let extendidos = self.extendidos();
        let mut activo = self.activo.take();
        if let Some(a) = &mut activo
            && !self.ausente
        {
            if con_ordenes && !a.admin.rota {
                if let Err(f) = Self::devolver(a, &self.regs) {
                    self.diario.anotar(format!("al apagar: {}", f));
                }
            }
            if let Err(f) = self.regs.reiniciar(causa, extendidos) {
                self.diario.avisar(format!("al apagar: {}", f));
            }
        }
        // La memoria de las colas se suelta con el bus maestro apagado.
        let _ = self.aparato.bus_maestro(false);
        drop(activo);
        self.enlace = EstadoEnlace::default();
    }

    fn devolver(a: &mut Activo, regs: &Regs) -> Result<(), Fallo> {
        for par in &a.pares {
            for (sq, sentido, cq) in [(par.tx.sq, SQ_ENVIO, par.tx.cq.idx), (par.rx.sq, SQ_RECEPCION, par.rx.cq.idx)] {
                let orden = Orden::nueva(op::DESTRUIR_SQ).u16(4, sq).u8(6, sentido);
                a.admin.ejecutar(regs, orden, "destruir una cola")?;
                a.admin.ejecutar(regs, Orden::nueva(op::DESTRUIR_CQ).u16(4, cq), "destruir un anillo de terminaciones")?;
            }
        }
        Ok(())
    }

    fn reiniciar(&mut self, causa: u32, texto: &str) {
        self.diario.avisar(format!("se reinicia el aparato: {}", texto));
        if !self.reinicios.permitir(monotonico()) {
            self.diario.avisar("demasiados reinicios seguidos: se da por perdido");
            self.apagar(causa, false);
            self.ausente = true;
            return;
        }
        self.apagar(causa, false);
        if let Err(f) = self.levantar() {
            self.diario.avisar(format!("no volvió a arrancar: {}", f));
            self.ausente = true;
        }
    }

    /// Lee los sucesos que dejó el aparato.
    fn sucesos(&mut self) {
        let Some(a) = &mut self.activo else { return };
        let mut pide_reinicio = false;
        let mut enlace = None;
        let mut hubo = false;
        for _ in 0..32 {
            let Some(s) = a.admin.suceso() else { break };
            hubo = true;
            match s {
                Suceso::Enlace(arriba) => enlace = Some(arriba),
                Suceso::Latido { perdidas_rx, desbordes, .. } => {
                    a.ultimo_latido = monotonico();
                    self.perdidas_latido = perdidas_rx.saturating_add(desbordes);
                }
                Suceso::PideReinicio => pide_reinicio = true,
                Suceso::Otro { grupo, sindrome } => {
                    self.diario.anotar(format!("suceso del grupo {} con síndrome {}", grupo, sindrome))
                }
            }
        }
        if hubo {
            a.admin.acusar_sucesos(&self.regs);
        }
        if let Some(arriba) = enlace {
            let (mut velocidad, mut duplex) = (0, 0);
            if arriba && self.info.is_some_and(|i| i.tiene(car::ENLACE)) {
                match a.admin.leer(&self.regs, car::ENLACE, 0, None, "leer el enlace") {
                    Ok(r) => (velocidad, duplex) = (r.u32(0), if r.u32(8) & 2 != 0 { 2 } else { 1 }),
                    Err(f) => self.diario.anotar(format!("enlace: {}", f)),
                }
            }
            self.enlace = EstadoEnlace { arriba, velocidad, duplex };
        }
        if pide_reinicio {
            self.reiniciar(motivo::LO_PIDE_EL_APARATO, "lo pidió el aparato");
        }
    }

    fn cambio(&mut self) -> Option<EstadoEnlace> {
        (self.enlace != self.dicho).then(|| {
            self.dicho = self.enlace;
            self.enlace
        })
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        if self.suspendido || self.ausente {
            return novedades;
        }
        if numero == 0 {
            self.sucesos();
            novedades.enlace = self.cambio();
        } else {
            let i = numero.wrapping_sub(1);
            let mut fallo = None;
            if let Some(par) = self.activo.as_mut().and_then(|a| a.pares.get_mut(i as usize)) {
                let recogido = par.tx.recoger().and_then(|()| par.rx.recoger(i as u16, TRAMAS_POR_VUELTA, &mut novedades.tramas));
                if let Err(m) = recogido {
                    fallo = Some(m);
                } else {
                    match par.rx.llenar() {
                        Ok(Some(v)) => self.regs.escribir(par.rx.timbre, v),
                        Ok(None) => {}
                        Err(f) => self.diario.avisar(format!("no se pudo rellenar la recepción: {}", f)),
                    }
                    self.regs.escribir(par.tx.cq.destapar, DESTAPAR);
                    dma::barrera();
                    if (par.rx.hay_trabajo() || par.tx.hay_terminadas())
                        && let Err(f) = self.avisos.avisar(numero, [0; 4])
                    {
                        self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
                    }
                }
            }
            if let Some(m) = fallo {
                self.reiniciar(m, "dejó una terminación imposible");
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

    fn sin_aparato(&self) -> bool {
        matches!(controlador::pci::Capacidades::de(&self.aparato).leer16(0), Ok(0xffff))
    }

    /// Cada segundo: retiro, sucesos, latido, colas colgadas y contadores.
    pub fn revisar(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.sin_aparato() {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return self.cambio();
        }
        self.sucesos();
        let estado = self.regs.leer(regs::DEV_STS);
        let ahora = monotonico();
        let mut falla: Option<(u32, &str)> = None;
        if estado == u32::MAX {
            falla = Some((motivo::ORDEN_SIN_RESPUESTA, "dejó de contestar sus registros"));
        } else if estado & regs::STS_FATAL != 0 {
            falla = Some((motivo::GENERICO, "declaró un error fatal"));
        }
        if let Some(a) = &mut self.activo {
            if a.admin.rota {
                falla = Some((motivo::ORDEN_SIN_RESPUESTA, "una orden quedó sin respuesta"));
            }
            if a.plazo_latido.is_some_and(|p| ahora.saturating_sub(a.ultimo_latido) > p) {
                falla = Some((motivo::SIN_LATIDO, "dejó de dar señales de vida"));
            }
            for (i, par) in a.pares.iter_mut().enumerate() {
                if let Err(m) = par.tx.recoger() {
                    falla = Some((m, "terminó un envío que no tenía"));
                }
                if par.tx.vigia.colgada(par.tx.hechos, par.tx.pendientes() != 0, ahora) {
                    falla = Some((motivo::ENVIO_SIN_TERMINAR, "una cola de envío dejó de avanzar"));
                }
                // Por si se perdió la interrupción.
                if par.rx.hay_trabajo() {
                    let _ = self.avisos.avisar(i as u32 + 1, [0; 4]);
                }
            }
        }
        if let Some((causa, texto)) = falla {
            self.reiniciar(causa, texto);
        }
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas % 5 == 1
            && let Some(a) = &mut self.activo
        {
            // Tipo 0: las básicas.
            match a.admin.ejecutar(&self.regs, Orden::nueva(op::LEER_ESTADISTICAS).u8(16, 0), "leer los contadores") {
                Ok(r) => {
                    for (i, c) in self.del_aparato.iter_mut().enumerate() {
                        *c = r.u64(i * 8);
                    }
                }
                Err(f) => self.diario.anotar(format!("contadores: {}", f)),
            }
        }
        self.cambio()
    }

    /// Traduce lo que pide `envio` a los campos del descriptor.
    fn pedido(&self, envio: &Envio<'_>, c: &Cabeceras) -> Result<Pedido, ErrorTx> {
        let Some(suma) = envio.suma else { return Ok(Pedido::default()) };
        let descargas = self.info.map_or(0, |i| i.descargas_tx);
        let (l3, ipv6) = match c.red {
            Red::Ipv4 => (8u32, false),
            Red::Ipv6 => (11, true),
            Red::Otra => return Err(ErrorTx::NoSoportado),
        };
        let (l4, lugar) = match c.protocolo {
            6 => (12u32, 16),
            17 => (13, 6),
            _ => return Err(ErrorTx::NoSoportado),
        };
        if c.protocolo != suma.protocolo || usize::from(suma.desde) != c.l4 || usize::from(suma.lugar) != c.l4 + lugar {
            return Err(ErrorTx::NoSoportado);
        }
        // Con la suma parcial el aparato parte de la seudocabecera ya puesta; con
        // la entera la calcula él.
        let parcial_bit = if ipv6 { 3 } else { 1 };
        let parcial = descargas & 1 << parcial_bit != 0;
        if !parcial && descargas & 1 << (parcial_bit + 1) == 0 {
            return Err(ErrorTx::NoSoportado);
        }
        let tso = envio.segmentar.is_some();
        if tso && descargas & 1 << (if ipv6 { 6 } else { 5 }) == 0 {
            return Err(ErrorTx::NoSoportado);
        }
        let (Ok(desde_l3), Ok(largo_l3)) = (u8::try_from(c.l3), u8::try_from(c.l4.saturating_sub(c.l3))) else {
            return Err(ErrorTx::NoSoportado);
        };
        let sin_fragmentar = ipv6 || envio.datos.get(c.l3 + 6).is_some_and(|b| b & 0x40 != 0);
        let control = l3
            | u32::from(sin_fragmentar) << 4
            | u32::from(tso) << 7
            | l4 << 8
            | u32::from(tso && !ipv6) << 13
            | 1 << 14
            | u32::from(parcial) << 17;
        let mut pedido = Pedido {
            descarga: true,
            meta: Meta { mss: 0, largo_l3, desde_l3, palabras_l4: 0 },
            control,
            cabeceras: Vec::new(),
        };
        if let Some(mss) = envio.segmentar {
            pedido.meta.mss = mss.min(0x3fff);
            pedido.meta.palabras_l4 = (c.datos.saturating_sub(c.l4) / 4) as u8;
            if parcial && let Some(d) = envio.datos.get(..c.datos) {
                pedido.cabeceras = d.to_vec();
                rednube::seudocabecera_sin_largo(&mut pedido.cabeceras, c);
            }
        }
        Ok(pedido)
    }

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente || self.activo.is_none() {
            return Err(ErrorTx::Ausente);
        }
        let c = rednube::revisar_envio(envio, &self.capacidades(), self.mtu)?;
        let pedido = self.pedido(envio, &c)?;
        let bar = self.memoria_bar.as_ref();
        let Some(par) = self.activo.as_mut().and_then(|a| a.pares.get_mut(usize::from(envio.cola))) else {
            return Err(ErrorTx::NoSoportado);
        };
        if let Err(m) = par.tx.recoger() {
            self.reiniciar(m, "terminó un envío que no tenía");
            return Err(ErrorTx::ColaLlena);
        }
        match par.tx.enviar(envio.datos, &pedido, bar) {
            Ok(v) => {
                self.regs.escribir(par.tx.timbre, v);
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
        self.info.map_or([0; 6], |i| i.mac)
    }

    pub fn chip(&self) -> String {
        format!("Amazon ENA{}", if self.funcion_virtual { " (función virtual)" } else { "" })
    }

    pub fn capacidades(&self) -> Capacidades {
        let Some(i) = self.info else { return Capacidades::default() };
        let velocidades = match self.enlace.velocidad {
            1000 => velocidades::G1,
            2500 => velocidades::G2_5,
            5000 => velocidades::G5,
            10000 => velocidades::G10,
            25000 => velocidades::G25,
            40000 => velocidades::G40,
            50000 => velocidades::G50,
            100_000 => velocidades::G100,
            200_000 => velocidades::G200,
            400_000 => velocidades::G400,
            _ => 0,
        };
        Capacidades {
            mtu_maximo: i.mtu_maximo,
            colas_envio: self.pares,
            colas_recepcion: self.pares,
            // Sumas TCP y UDP de IPv4 (parcial o entera).
            suma_envio: i.descargas_tx & (1 << 1 | 1 << 2) != 0,
            suma_recepcion: i.descargas_rx & (1 << 1 | 1 << 2) != 0,
            segmentacion: if i.descargas_tx & (1 << 5 | 1 << 6) != 0 { 65535 } else { 0 },
            velocidades,
            ..Capacidades::default()
        }
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let Some(info) = self.info else { return Err(Fallo::ausente("fijar el MTU")) };
        if !(128..=info.mtu_maximo).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("MTU {} fuera de 128..{}", mtu, info.mtu_maximo)));
        }
        let Some(mut a) = self.activo.take() else { return Err(Fallo::ausente("fijar el MTU")) };
        let resultado = self.decir_mtu(&mut a.admin, &info, mtu);
        self.activo = Some(a);
        resultado?;
        self.mtu = mtu;
        Ok(())
    }

    pub fn contadores(&self) -> Contadores {
        let c = &self.cuentas;
        let (mut errores, mut sumas) = (0u64, 0u64);
        if let Some(a) = &self.activo {
            for par in &a.pares {
                errores = errores.saturating_add(par.rx.errores);
                sumas = sumas.saturating_add(par.rx.sumas_malas);
            }
        }
        let [_, tx_tramas, _, rx_tramas, rx_perdidas, tx_perdidas, desbordes] = self.del_aparato;
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: errores,
            rx_perdidas: rx_perdidas.saturating_add(desbordes).max(self.perdidas_latido),
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores,
            interrupciones: c.interrupciones,
            otros: alloc::vec![
                (String::from("reinicios"), self.reinicios.total),
                (String::from("sumas recibidas malas"), sumas),
                (String::from("tramas enviadas según el aparato"), tx_tramas),
                (String::from("tramas recibidas según el aparato"), rx_tramas),
                (String::from("envíos descartados por el aparato"), tx_perdidas),
            ],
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
        if let Some(i) = self.info {
            t.push_str(&format!(
                "envío de {} entradas en {}, recepción de {}; descargas {:#x} y {:#x}\n",
                i.entradas_tx,
                if i.llq.is_some() { "memoria del aparato (LLQ)" } else { "memoria del equipo" },
                i.entradas_rx,
                i.descargas_tx,
                i.descargas_rx
            ));
        }
        if !self.suspendido && !self.ausente {
            t.push_str(&format!("estado del aparato {:#010x}\n", self.regs.leer(regs::DEV_STS)));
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
        self.apagar(motivo::APAGADO, true);
        self.suspendido = true;
        self.dicho = self.enlace;
        alloc::vec![format!("aparato reiniciado y bus maestro apagado; {} envíos sin confirmar", perdidas)]
    }

    pub fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        // La tabla MSI-X no sobrevive a la suspensión: se pide de nuevo.
        self.vectores = None;
        self.levantar()?;
        self.dicho = self.enlace;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("colas creadas de nuevo")] })
    }
}

impl Drop for Ena {
    fn drop(&mut self) {
        self.apagar(motivo::APAGADO, true);
    }
}
