//! La red paravirtual de Xen (netfront): dos anillos compartidos con el dorso,
//! páginas concedidas para enviar y recibir por copia y un puerto de sucesos.
//! Los datos del protocolo, en I-084. Declaración:
//! `docs/declaraciones/ctl-red-xen-netfront.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::xen::AparatoXen;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Novedades, Reanudacion, Red, Suma, Trama,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};
use nv::Memoria;
use nv::interfaz::{Paquete, mapeo};

use xen_anillo::Anillo;

controlador::modulo! {
    nombre: "ctl-red-xen-netfront",
    familia: Red,
    reglas: &[Regla::otro("xen", "vif")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_PUERTO: u32 = 0;
const AVISO_DORSO: u32 = 1;
const PAGINA: usize = 4096;
const ENTRADAS: u32 = 256;
const BUFERES: usize = ENTRADAS as usize;
const PEDIDO_DE_ENVIO: usize = 12;
const PEDIDO_DE_RECEPCION: usize = 8;
const PLAZO_US: u64 = 10_000_000;
const PRESUPUESTO: usize = 256;
const MAX_RECIBIDAS: usize = 4096;
const MAX_TRAMA: usize = 0xffff;
const MTU_MINIMO: u16 = 68;
const MTU_MAXIMO: u16 = 9000;

/// Estados de XenBus.
const INICIANDO: u32 = 1;
const ESPERANDO: u32 = 2;
const CONECTADO: u32 = 4;
const CERRANDO: u32 = 5;
const CERRADO: u32 = 6;

const ENVIO_SIN_SUMA: u16 = 1 << 0;
const ENVIO_COMPROBADO: u16 = 1 << 1;
const ENVIO_SIGUE: u16 = 1 << 2;
const ENVIO_CON_EXTRA: u16 = 1 << 3;
const RECIBO_COMPROBADO: u16 = 1 << 0;
const RECIBO_SIN_SUMA: u16 = 1 << 1;
const RECIBO_SIGUE: u16 = 1 << 2;
const RECIBO_CON_EXTRA: u16 = 1 << 3;
const EXTRA_DE_SEGMENTAR: u8 = 1;
const HAY_OTRO_EXTRA: u8 = 1;
const SIN_RESPUESTA: i16 = 1;

/// Memoria propia que se le concede al dorso.
struct Area {
    memoria: Memoria,
    direccion: usize,
    largo: usize,
}

impl Area {
    fn nueva(largo: usize) -> Result<Area, Fallo> {
        let memoria = Memoria::crear(largo as u64).con("MemoriaCrear de un búfer de red")?;
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear")?;
        Ok(Area { memoria, direccion, largo })
    }

    fn escribir(&self, en: usize, datos: &[u8]) -> bool {
        if en.checked_add(datos.len()).is_none_or(|f| f > self.largo) {
            return false;
        }
        // SEGURIDAD: dentro del mapeo propio, y `datos` es otra memoria.
        unsafe { core::ptr::copy_nonoverlapping(datos.as_ptr(), (self.direccion + en) as *mut u8, datos.len()) };
        true
    }

    fn agregar_a(&self, en: usize, largo: usize, destino: &mut Vec<u8>) -> bool {
        if en.checked_add(largo).is_none_or(|f| f > self.largo) || destino.try_reserve(largo).is_err() {
            return false;
        }
        let desde = destino.len();
        destino.resize(desde + largo, 0);
        // SEGURIDAD: dentro del mapeo propio; se copia antes de mirarlo.
        unsafe { core::ptr::copy_nonoverlapping((self.direccion + en) as *const u8, destino[desde..].as_mut_ptr(), largo) };
        true
    }
}

/// Las cuatro zonas concedidas.
struct Areas {
    anillo_de_envio: Area,
    anillo_de_recibo: Area,
    envio: Area,
    recibo: Area,
}

impl Areas {
    fn nuevas() -> Result<Areas, Fallo> {
        Ok(Areas {
            anillo_de_envio: Area::nueva(PAGINA)?,
            anillo_de_recibo: Area::nueva(PAGINA)?,
            envio: Area::nueva(BUFERES * PAGINA)?,
            recibo: Area::nueva(BUFERES * PAGINA)?,
        })
    }
}

/// Lo que hay mientras está conectado.
struct Marcha {
    tx: Anillo,
    rx: Anillo,
    puerto: u32,
    ref_envio: Vec<u32>,
    ref_recibo: Vec<u32>,
    concedidas: Vec<u32>,
    /// Búferes de envío que no tiene el dorso.
    libres: Vec<u16>,
    ocupado: [bool; BUFERES],
    armado: Armado,
}

/// La trama que se está juntando.
#[derive(Default)]
struct Armado {
    datos: Vec<u8>,
    comprobada: bool,
    extras: bool,
    sigue: bool,
    rota: bool,
    empezada: bool,
}

#[derive(Default)]
struct Cuenta {
    rx_tramas: u64,
    rx_bytes: u64,
    rx_errores: u64,
    rx_perdidas: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    avisos: u64,
}

/// Lo que ofrece el dorso.
#[derive(Clone, Copy, Default)]
struct Ofrece {
    varias_entradas: bool,
    suma: bool,
    segmentar: bool,
}

struct Modulo {
    aparato: Box<dyn AparatoXen>,
    avisos: Avisos,
    areas: Areas,
    /// Quedó memoria que el dorso todavía ve: la próxima vez, otra.
    sucias: bool,
    marcha: Option<Marcha>,
    ofrece: Ofrece,
    mac: [u8; 6],
    mtu: u16,
    enlace: EstadoEnlace,
    recibidas: VecDeque<Trama>,
    cuenta: Cuenta,
    suspendido: bool,
    ausente: bool,
    diario: Diario,
}

fn leer_mac(texto: &str) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    let mut partes = texto.trim().split(':');
    for b in &mut mac {
        *b = u8::from_str_radix(partes.next()?, 16).ok()?;
    }
    (partes.next().is_none() && mac[0] & 1 == 0 && mac != [0; 6]).then_some(mac)
}

impl Modulo {
    fn estado_del_dorso(&self) -> Result<u32, Fallo> {
        Ok(self.aparato.leer_dorso("state")?.and_then(|v| v.trim().parse().ok()).unwrap_or(0))
    }

    fn dorso_dice(&self, clave: &str) -> Result<bool, Fallo> {
        Ok(self.aparato.leer_dorso(clave)?.is_some_and(|v| v.trim() == "1"))
    }

    fn esperar_dorso(&self, que: &str, quiere: &[u32]) -> Result<(), Fallo> {
        espera::exigir(que, PLAZO_US, || self.estado_del_dorso().is_ok_and(|e| quiere.contains(&e)))
    }

    fn poner_estado(&self, estado: u32) -> Result<(), Fallo> {
        self.aparato.escribir(&[("state", format!("{}", estado).as_str())])
    }

    fn conceder(&mut self, memoria: Zona, todas: &mut Vec<u32>) -> Result<Vec<u32>, Fallo> {
        let (area, solo_lectura) = match memoria {
            Zona::AnilloDeEnvio => (&self.areas.anillo_de_envio, false),
            Zona::AnilloDeRecibo => (&self.areas.anillo_de_recibo, false),
            Zona::Envio => (&self.areas.envio, true),
            Zona::Recibo => (&self.areas.recibo, false),
        };
        let referencias = self.aparato.conceder(&area.memoria, area.largo, solo_lectura)?;
        todas.extend_from_slice(&referencias);
        if referencias.len() != area.largo / PAGINA {
            return Err(Fallo::protocolo("los buses de Xen concedieron otra cantidad de páginas"));
        }
        Ok(referencias)
    }

    fn conectar(&mut self) -> Result<(), Fallo> {
        if self.sucias {
            self.areas = Areas::nuevas()?;
            self.sucias = false;
        }
        // Un dorso que quedó conectado de antes se cierra primero.
        if matches!(self.estado_del_dorso()?, CONECTADO | CERRANDO) {
            self.cerrar()?;
        }
        if self.estado_del_dorso()? != ESPERANDO {
            self.poner_estado(INICIANDO)?;
            self.esperar_dorso("que el dorso de Xen espere la conexión", &[ESPERANDO])?;
        }
        let mac = match self.aparato.leer("mac")? {
            Some(m) => m,
            None => self.aparato.leer_dorso("mac")?.ok_or_else(|| Fallo::protocolo("la red de Xen no tiene MAC"))?,
        };
        self.mac = leer_mac(&mac).ok_or_else(|| Fallo::protocolo(format!("MAC de Xen sin sentido: {}", mac)))?;
        if !self.dorso_dice("feature-rx-copy")? {
            return Err(Fallo::no_soportado("un dorso de red que no recibe por copia"));
        }
        let varias_entradas = self.dorso_dice("feature-sg")?;
        let suma = !self.dorso_dice("feature-no-csum-offload")? && self.dorso_dice("feature-ipv6-csum-offload")?;
        let segmentar =
            suma && varias_entradas && self.dorso_dice("feature-gso-tcpv4")? && self.dorso_dice("feature-gso-tcpv6")?;
        self.ofrece = Ofrece { varias_entradas, suma, segmentar };
        if !varias_entradas {
            self.mtu = self.mtu.min(1500);
        }

        let mut concedidas = Vec::new();
        let puesto = self.abrir(&mut concedidas);
        if puesto.is_err()
            && self.marcha.is_none()
            && !concedidas.is_empty()
            && let Err(f) = self.aparato.revocar(&concedidas)
        {
            self.sucias = true;
            self.diario.avisar(format!("{}", f));
        }
        puesto?;
        self.esperar_dorso("que el dorso de Xen conecte", &[CONECTADO])?;
        self.enlace = self.leer_enlace();
        self.diario.anotar(format!("conectado al dorso: {}", self.describir()));
        Ok(())
    }

    /// Concede, abre el puerto, publica las claves y llena la recepción.
    fn abrir(&mut self, concedidas: &mut Vec<u32>) -> Result<(), Fallo> {
        // SEGURIDAD: páginas propias mapeadas; 64 + 256 entradas caben en una.
        let (tx, rx) = unsafe {
            (
                Anillo::nuevo(self.areas.anillo_de_envio.direccion, PEDIDO_DE_ENVIO, ENTRADAS),
                Anillo::nuevo(self.areas.anillo_de_recibo.direccion, PEDIDO_DE_RECEPCION, ENTRADAS),
            )
        };
        let a_envio = self.conceder(Zona::AnilloDeEnvio, concedidas)?;
        let a_recibo = self.conceder(Zona::AnilloDeRecibo, concedidas)?;
        let ref_envio = self.conceder(Zona::Envio, concedidas)?;
        let ref_recibo = self.conceder(Zona::Recibo, concedidas)?;
        let puerto = self.aparato.abrir_puerto(&self.avisos, AVISO_PUERTO)?;
        let (r_tx, r_rx, r_puerto) =
            (format!("{}", a_envio[0]), format!("{}", a_recibo[0]), format!("{}", puerto));
        let mut marcha = Marcha {
            tx,
            rx,
            puerto,
            ref_envio,
            ref_recibo,
            concedidas: concedidas.clone(),
            libres: (0..BUFERES as u16).rev().collect(),
            ocupado: [false; BUFERES],
            armado: Armado::default(),
        };
        llenar(&mut marcha);
        marcha.rx.publicar();
        let escrito = self.aparato.escribir(&[
            ("tx-ring-ref", r_tx.as_str()),
            ("rx-ring-ref", r_rx.as_str()),
            ("event-channel", r_puerto.as_str()),
            ("request-rx-copy", "1"),
            ("feature-rx-notify", "1"),
            ("feature-sg", "1"),
            ("feature-no-csum-offload", "0"),
            ("feature-ipv6-csum-offload", "1"),
            ("state", "4"),
        ]);
        // Desde aquí el dorso puede estar usando las páginas.
        self.marcha = Some(marcha);
        escrito?;
        self.aparato.vigilar(&self.avisos, AVISO_DORSO)?;
        self.aparato.notificar(puerto)
    }

    /// El cierre de XenBus, por los dos lados.
    fn cerrar(&self) -> Result<(), Fallo> {
        self.poner_estado(CERRANDO)?;
        self.esperar_dorso("que el dorso de Xen cierre", &[CERRANDO, CERRADO])?;
        self.poner_estado(CERRADO)?;
        self.esperar_dorso("que el dorso de Xen quede cerrado", &[CERRADO, ESPERANDO])
    }

    fn desconectar(&mut self) {
        let Some(m) = self.marcha.take() else {
            return;
        };
        self.enlace = EstadoEnlace::default();
        if !self.aparato.retirado()
            && let Err(f) = self.cerrar()
        {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = self.aparato.cerrar_puerto(m.puerto) {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = self.aparato.revocar(&m.concedidas) {
            self.sucias = true;
            self.diario.avisar(format!("{}", f));
        }
    }

    fn leer_enlace(&self) -> EstadoEnlace {
        let arriba = self.marcha.is_some()
            && self.estado_del_dorso().is_ok_and(|e| e == CONECTADO)
            && !self.aparato.leer_dorso("carrier").is_ok_and(|v| v.is_some_and(|v| v.trim() == "0"));
        EstadoEnlace { arriba, velocidad: 0, duplex: 0 }
    }

    /// Recupera los búferes de los envíos terminados.
    fn recoger_enviadas(&mut self) -> Result<(), Fallo> {
        let Some(m) = self.marcha.as_mut() else {
            return Ok(());
        };
        loop {
            let mut hay = m.tx.pendientes()?;
            if hay == 0 {
                let en_vuelo = m.tx.puestos.wrapping_sub(m.tx.vistas);
                if !m.tx.esperar(en_vuelo / 2 + 1) {
                    return Ok(());
                }
                hay = m.tx.pendientes()?;
            }
            for _ in 0..hay {
                let r = m.tx.sacar::<8>();
                let id = u16::from_le_bytes([r[0], r[1]]);
                let estado = i16::from_le_bytes([r[2], r[3]]);
                if estado == SIN_RESPUESTA {
                    continue;
                }
                if let Some(o) = m.ocupado.get_mut(usize::from(id))
                    && *o
                {
                    *o = false;
                    m.libres.push(id);
                }
                if estado < 0 {
                    self.cuenta.tx_errores = self.cuenta.tx_errores.saturating_add(1);
                }
            }
        }
    }

    fn recibir(&mut self) -> Result<(), Fallo> {
        let Some(m) = self.marcha.as_mut() else {
            return Ok(());
        };
        let mut vueltas = 0;
        while vueltas < MAX_RECIBIDAS && self.recibidas.len() < MAX_RECIBIDAS {
            if m.rx.pendientes()? == 0 && !m.rx.esperar(1) {
                break;
            }
            vueltas += 1;
            // Las respuestas llegan en el orden de los pedidos.
            let bufer = (m.rx.vistas % ENTRADAS) as usize;
            let r = m.rx.sacar::<8>();
            let a = &mut m.armado;
            if a.extras {
                a.extras = r[1] & HAY_OTRO_EXTRA != 0;
            } else {
                let desde = usize::from(u16::from_le_bytes([r[2], r[3]]));
                let banderas = u16::from_le_bytes([r[4], r[5]]);
                let estado = i16::from_le_bytes([r[6], r[7]]);
                if !a.empezada {
                    a.empezada = true;
                    a.comprobada = banderas & (RECIBO_COMPROBADO | RECIBO_SIN_SUMA) != 0;
                    a.extras = banderas & RECIBO_CON_EXTRA != 0;
                }
                a.sigue = banderas & RECIBO_SIGUE != 0;
                let cabe = usize::try_from(estado)
                    .is_ok_and(|l| desde + l <= PAGINA && a.datos.len() + l <= MAX_TRAMA);
                a.rota |= !cabe || !self.areas.recibo.agregar_a(bufer * PAGINA + desde, estado.max(0) as usize, &mut a.datos);
            }
            if !a.extras && !a.sigue {
                let trama = core::mem::take(a);
                if trama.rota || trama.datos.len() < 14 {
                    self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
                } else {
                    self.cuenta.rx_tramas = self.cuenta.rx_tramas.saturating_add(1);
                    self.cuenta.rx_bytes = self.cuenta.rx_bytes.saturating_add(trama.datos.len() as u64);
                    let suma = if trama.comprobada { Suma::Bien } else { Suma::SinComprobar };
                    self.recibidas.push_back(Trama { datos: trama.datos, suma, vlan: None, cola: 0 });
                }
            }
        }
        llenar(m);
        if m.rx.publicar() {
            self.aparato.notificar(m.puerto)?;
        }
        Ok(())
    }

    /// El dorso cambió de estado sin que se lo pidieran.
    fn dorso_cambio(&mut self) -> Result<(), Fallo> {
        if self.aparato.retirado() {
            self.ausente = true;
            self.desconectar();
            return Ok(());
        }
        match self.estado_del_dorso()? {
            CERRANDO | CERRADO if self.marcha.is_some() => {
                self.diario.avisar("el dorso de Xen cerró la conexión");
                self.desconectar();
                Ok(())
            }
            ESPERANDO if self.marcha.is_none() => self.conectar(),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy)]
enum Zona {
    AnilloDeEnvio,
    AnilloDeRecibo,
    Envio,
    Recibo,
}

/// Pone un búfer de recepción en cada entrada libre; falta publicarlos.
fn llenar(m: &mut Marcha) {
    while m.rx.libres() > 0 {
        let i = (m.rx.puestos % ENTRADAS) as u16;
        let Some(&referencia) = m.ref_recibo.get(usize::from(i)) else {
            break;
        };
        let mut pedido = [0u8; PEDIDO_DE_RECEPCION];
        pedido[..2].copy_from_slice(&i.to_le_bytes());
        pedido[4..].copy_from_slice(&referencia.to_le_bytes());
        m.rx.poner(&pedido);
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let libres = self.marcha.as_ref().map_or(0, |m| m.libres.len());
        format!(
            "red de Xen: dorso en el dominio {}, MTU {}, {} búferes de envío libres{}{}{}",
            self.aparato.dorso(),
            self.mtu,
            libres,
            if self.ofrece.suma { ", sumas" } else { "" },
            if self.ofrece.segmentar { ", segmentación" } else { "" },
            if self.marcha.is_some() { "" } else { ", sin conectar" },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.desconectar();
        self.suspendido = true;
        alloc::vec![String::from("red de Xen cerrada")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.recibidas.len();
        self.recibidas.clear();
        self.conectar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("red de Xen conectada de nuevo")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from("red paravirtual de Xen")
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.aparato.retirado() {
            self.ausente = true;
            self.desconectar();
            return Some(self.enlace);
        }
        let ahora = self.leer_enlace();
        (ahora != self.enlace).then(|| {
            self.enlace = ahora;
            ahora
        })
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        if self.suspendido || self.ausente {
            return Novedades::default();
        }
        let antes = self.enlace;
        if numero == AVISO_DORSO {
            if let Err(f) = self.dorso_cambio() {
                self.diario.avisar(format!("{}", f));
            }
        } else {
            self.cuenta.avisos = self.cuenta.avisos.saturating_add(1);
        }
        if let Err(f) = self.recibir().and_then(|_| self.recoger_enviadas()) {
            self.diario.avisar(format!("la conexión con el dorso se corta: {}", f));
            self.desconectar();
        }
        let cuantas = self.recibidas.len().min(PRESUPUESTO);
        let tramas = self.recibidas.drain(..cuantas).collect();
        if !self.recibidas.is_empty()
            && let Err(f) = self.avisos.avisar(AVISO_PUERTO, [0; 4])
        {
            self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
        }
        let enlace = (self.enlace != antes).then_some(self.enlace);
        Novedades { tramas, enlace }
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido || self.marcha.is_none() {
            return Err(ErrorTx::Suspendido);
        }
        let largo = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { MAX_TRAMA } else { usize::from(self.mtu) + 18 };
        if largo < 14 || largo > maximo {
            return Err(ErrorTx::Medida);
        }
        if envio.vlan.is_some()
            || (envio.suma.is_some() && !self.ofrece.suma)
            || (envio.segmentar.is_some() && (!self.ofrece.segmentar || envio.suma.is_none()))
        {
            return Err(ErrorTx::NoSoportado);
        }
        if let Err(f) = self.recoger_enviadas() {
            self.diario.avisar(format!("{}", f));
            return Err(ErrorTx::Ausente);
        }
        let Some(m) = self.marcha.as_mut() else {
            return Err(ErrorTx::Suspendido);
        };
        let paginas = largo.div_ceil(PAGINA);
        let entradas = paginas + usize::from(envio.segmentar.is_some());
        if (m.tx.libres() as usize) < entradas || m.libres.len() < paginas {
            m.tx.esperar(1);
            return Err(ErrorTx::ColaLlena);
        }
        for (i, trozo) in envio.datos.chunks(PAGINA).enumerate() {
            let Some(id) = m.libres.pop() else {
                return Err(ErrorTx::ColaLlena);
            };
            let Some(&referencia) = m.ref_envio.get(usize::from(id)) else {
                return Err(ErrorTx::Ausente);
            };
            self.areas.envio.escribir(usize::from(id) * PAGINA, trozo);
            m.ocupado[usize::from(id) % BUFERES] = true;
            let mut banderas = if i + 1 < paginas { ENVIO_SIGUE } else { 0 };
            if i == 0 {
                if envio.suma.is_some() {
                    banderas |= ENVIO_SIN_SUMA | ENVIO_COMPROBADO;
                }
                if envio.segmentar.is_some() {
                    banderas |= ENVIO_CON_EXTRA;
                }
            }
            // El primer pedido lleva el largo de toda la trama.
            let medida = if i == 0 { largo } else { trozo.len() } as u16;
            let mut pedido = [0u8; PEDIDO_DE_ENVIO];
            pedido[..4].copy_from_slice(&referencia.to_le_bytes());
            pedido[6..8].copy_from_slice(&banderas.to_le_bytes());
            pedido[8..10].copy_from_slice(&id.to_le_bytes());
            pedido[10..].copy_from_slice(&medida.to_le_bytes());
            m.tx.poner(&pedido);
            if i == 0
                && let (Some(mss), Some(suma)) = (envio.segmentar, envio.suma)
            {
                let mut extra = [0u8; PEDIDO_DE_ENVIO];
                extra[0] = EXTRA_DE_SEGMENTAR;
                extra[2..4].copy_from_slice(&mss.to_le_bytes());
                extra[4] = if suma.ipv6 { 2 } else { 1 };
                m.tx.poner(&extra);
            }
        }
        if m.tx.publicar()
            && let Err(f) = self.aparato.notificar(m.puerto)
        {
            self.diario.avisar(format!("{}", f));
            return Err(ErrorTx::Ausente);
        }
        self.cuenta.tx_tramas = self.cuenta.tx_tramas.saturating_add(1);
        self.cuenta.tx_bytes = self.cuenta.tx_bytes.saturating_add(largo as u64);
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: if self.ofrece.varias_entradas { MTU_MAXIMO } else { 1500 },
            suma_envio: self.ofrece.suma,
            suma_recepcion: true,
            segmentacion: if self.ofrece.segmentar { MAX_TRAMA as u32 } else { 0 },
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let c = &self.cuenta;
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: c.rx_errores,
            rx_perdidas: c.rx_perdidas,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores,
            interrupciones: c.avisos,
            otros: Vec::new(),
        }
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if mtu < MTU_MINIMO || mtu > self.capacidades().mtu_maximo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU {} no cabe en la red de Xen", mtu)));
        }
        self.mtu = mtu;
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let canal = match aparato {
        AparatoModulo::Otro { conexion, .. } => *conexion
            .downcast::<nv::Canal>()
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "la conexión de Xen no es un canal"))?,
        _ => return Err(Fallo::no_soportado("este controlador solo maneja la red de Xen")),
    };
    let mut modulo = Modulo {
        aparato: Box::new(controlador::remoto::xen::Cliente::nuevo(canal)?),
        avisos,
        areas: Areas::nuevas()?,
        sucias: false,
        marcha: None,
        ofrece: Ofrece::default(),
        mac: [0; 6],
        mtu: 1500,
        enlace: EstadoEnlace::default(),
        recibidas: VecDeque::new(),
        cuenta: Cuenta::default(),
        suspendido: false,
        ausente: false,
        diario,
    };
    if let Err(f) = modulo.conectar() {
        modulo.desconectar();
        return Err(f);
    }
    Ok(Box::new(modulo))
}
