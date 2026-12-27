//! La red sintética de Hyper-V (netvsc), sobre un canal de VMBus: NVS para
//! acordar los búferes compartidos y RNDIS para hablar con el adaptador. Los
//! datos del protocolo, en I-084. Declaración:
//! `docs/declaraciones/ctl-red-hv-netvsc.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod protocolo;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::vmbus::{CanalVmbus, PaqueteVmbus};
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Filtro, Novedades, Reanudacion, Red, Suma, Trama,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};
use nv::Memoria;
use nv::interfaz::{Paquete, mapeo};

use protocolo as p;

/// f8615163-df3e-46c5-913f-f2d2f965ed0e, en el orden de memoria.
const RED_DE_HYPERV: [u8; 16] =
    [0x63, 0x51, 0x61, 0xf8, 0x3e, 0xdf, 0xc5, 0x46, 0x91, 0x3f, 0xf2, 0xd2, 0xf9, 0x65, 0xed, 0x0e];

controlador::modulo! {
    nombre: "ctl-red-hv-netvsc",
    familia: Red,
    reglas: &[Regla::vmbus(RED_DE_HYPERV)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO: u32 = 0;
const ANILLO: usize = 256 * 1024;
const BUFER_DE_RECEPCION: usize = 15 << 20;
const BUFER_DE_ENVIO: usize = 1 << 20;
const PLAZO_US: u64 = 5_000_000;
const COMPLETADO: u16 = 0xB;
const CON_RANGOS: u16 = 7;
const PRESUPUESTO: usize = 256;
const MAX_POR_VUELTA: usize = 1024;
const MAX_RECIBIDAS: usize = 4096;
const MTU_MINIMO: u16 = 68;
const MTU_MAXIMO: u16 = 9000;
/// Las transacciones de las cargas aparte y de los pedidos; las de las
/// secciones son su número.
const DE_CARGA: u64 = 1 << 32;
const DE_PEDIDO: u64 = 2 << 32;

/// Memoria propia que también ve el anfitrión.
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

    /// Una copia: lo que se lee lo puede estar cambiando el anfitrión.
    fn leer(&self, en: usize, largo: usize) -> Option<Vec<u8>> {
        if en.checked_add(largo).is_none_or(|f| f > self.largo) {
            return None;
        }
        let mut copia = alloc::vec![0u8; largo];
        // SEGURIDAD: igual.
        unsafe { core::ptr::copy_nonoverlapping((self.direccion + en) as *const u8, copia.as_mut_ptr(), largo) };
        Some(copia)
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        // SEGURIDAD: nada apunta al mapeo fuera de esta estructura. El objeto
        // sigue vivo en quien lo compartió mientras el anfitrión lo vea.
        if let Err(e) = unsafe { nv::memoria::desmapear(self.direccion, self.largo) } {
            nv::eprintln!("hv-netvsc: EspacioDesmapear: {} ({:?})", e.nombre(), e);
        }
    }
}

struct Marcha {
    version: u32,
    recepcion: Area,
    envio: Area,
    gpadl_recepcion: Option<u32>,
    gpadl_envio: Option<u32>,
    seccion: usize,
    libres: Vec<u32>,
    ocupadas: Vec<bool>,
}

#[derive(Clone, Copy, Default)]
struct Ayudas {
    suma: bool,
    /// Mayor segmento que parte el anfitrión; 0 si no.
    partir: u32,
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

struct Modulo {
    canal: Box<dyn CanalVmbus>,
    avisos: Avisos,
    marcha: Option<Marcha>,
    mac: [u8; 6],
    mtu: u16,
    filtro: u32,
    vlan: Option<Vec<u16>>,
    ayudas: Ayudas,
    enlace: EstadoEnlace,
    releer_enlace: bool,
    numero: u32,
    /// Transacción y respuesta del pedido de NVS en curso.
    espera_nvs: Option<u64>,
    respuesta_nvs: Option<Vec<u8>>,
    /// Lo mismo de RNDIS, por número de pedido.
    espera_rndis: Option<u32>,
    respuesta_rndis: Option<Vec<u8>>,
    recibidas: VecDeque<Trama>,
    suspendido: bool,
    ausente: bool,
    cuenta: Cuenta,
    diario: Diario,
}

/// Deja en IP lo que el anfitrión espera para partir: largo y suma de IP en cero
/// y en TCP la suma de la seudocabecera sin el largo.
fn preparar_para_partir(trama: &mut [u8], lugar: usize, ipv6: bool) -> Option<()> {
    let ip = if trama.get(12..14)? == [0x81, 0x00] { 18 } else { 14 };
    let direcciones = if ipv6 { trama.get(ip + 8..ip + 40)? } else { trama.get(ip + 12..ip + 20)? };
    // Protocolo TCP.
    let mut suma: u32 = 6;
    for par in direcciones.chunks_exact(2) {
        suma = suma.wrapping_add(u32::from(u16::from_be_bytes([par[0], par[1]])));
    }
    while suma >> 16 != 0 {
        suma = (suma & 0xFFFF) + (suma >> 16);
    }
    trama.get_mut(lugar..lugar.checked_add(2)?)?.copy_from_slice(&(suma as u16).to_be_bytes());
    if ipv6 {
        trama.get_mut(ip + 4..ip + 6)?.fill(0);
    } else {
        trama.get_mut(ip + 2..ip + 4)?.fill(0);
        trama.get_mut(ip + 10..ip + 12)?.fill(0);
    }
    Some(())
}

impl Modulo {
    fn siguiente(&mut self) -> u32 {
        self.numero = self.numero.wrapping_add(1) & 0xFFFF;
        self.numero
    }

    fn completar(&self, transaccion: u64) {
        let ack = p::nvs(p::NVS_RNDIS_RECIBIDO, &[p::NVS_BIEN]);
        for _ in 0..50 {
            match self.canal.completar(transaccion, &ack) {
                Err(f) if f.causa == Causa::Lleno => espera::pausa_us(100),
                Err(f) => {
                    nv::eprintln!("hv-netvsc: no se pudo devolver un búfer de recepción: {}", f);
                    return;
                }
                Ok(()) => return,
            }
        }
        nv::eprintln!("hv-netvsc: un búfer de recepción quedó sin devolver");
    }

    fn procesar(&mut self, paquete: PaqueteVmbus) {
        if paquete.tipo == COMPLETADO {
            if self.espera_nvs == Some(paquete.transaccion) {
                self.respuesta_nvs = Some(paquete.datos);
                return;
            }
            let estado = p::u32_de(&paquete.datos, 4);
            if p::u32_de(&paquete.datos, 0) == p::NVS_RNDIS_RECIBIDO && estado != p::NVS_BIEN {
                self.cuenta.tx_errores = self.cuenta.tx_errores.saturating_add(1);
            }
            if let Some(m) = &mut self.marcha
                && let Ok(i) = u32::try_from(paquete.transaccion)
                && let Some(ocupada) = m.ocupadas.get_mut(i as usize)
                && core::mem::take(ocupada)
            {
                m.libres.push(i);
            }
        } else if paquete.tipo == CON_RANGOS && paquete.conjunto == p::FIRMA_RECEPCION {
            for (desde, largo) in paquete.rangos {
                let Some(m) = &self.marcha else { break };
                match m.recepcion.leer(desde as usize, largo as usize) {
                    Some(mensaje) => self.mensaje_rndis(mensaje),
                    None => self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1),
                }
            }
            self.completar(paquete.transaccion);
        }
        // Las demás notas de NVS (VF de SR-IOV, tabla de envío) no se usan.
    }

    fn mensaje_rndis(&mut self, m: Vec<u8>) {
        match p::u32_de(&m, 0) {
            p::PAQUETE => self.trama_recibida(&m),
            p::ESTADO => match p::u32_de(&m, 8) {
                p::ESTADO_CONECTADO | p::ESTADO_DESCONECTADO | p::ESTADO_CAMBIO_DE_VELOCIDAD | p::ESTADO_CAMBIO_DE_RED => {
                    self.releer_enlace = true;
                }
                _ => {}
            },
            p::INICIALIZADO | p::CONSULTADO | p::FIJADO => {
                if self.espera_rndis == Some(p::u32_de(&m, 8)) {
                    self.respuesta_rndis = Some(m);
                }
            }
            otro => self.diario.anotar(format!("mensaje de RNDIS {:#x} sin atender", otro)),
        }
    }

    fn trama_recibida(&mut self, m: &[u8]) {
        let Some(r) = p::leer_paquete(m).filter(|r| r.datos.len() >= 14) else {
            self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
            return;
        };
        if self.recibidas.len() >= MAX_RECIBIDAS {
            self.cuenta.rx_perdidas = self.cuenta.rx_perdidas.saturating_add(1);
            return;
        }
        // Bien la de TCP o UDP y ninguna mal.
        let bien = r.suma.is_some_and(|s| s & 0x18 != 0 && s & 0x07 == 0);
        let mut datos = Vec::from(r.datos);
        let mut vlan = None;
        if let Some(tci) = r.vlan {
            match &self.vlan {
                Some(lista) if lista.contains(&(tci & 0xFFF)) => vlan = Some(tci),
                Some(_) => return,
                // Nadie pidió quitar etiquetas: vuelve a los datos.
                None => {
                    let [alto, bajo] = tci.to_be_bytes();
                    datos.splice(12..12, [0x81, 0x00, alto, bajo]);
                }
            }
        }
        self.cuenta.rx_tramas = self.cuenta.rx_tramas.saturating_add(1);
        self.cuenta.rx_bytes = self.cuenta.rx_bytes.saturating_add(datos.len() as u64);
        let suma = if bien { Suma::Bien } else { Suma::SinComprobar };
        self.recibidas.push_back(Trama { datos, suma, vlan, cola: 0 });
    }

    /// Procesa lo que haya en el canal.
    fn drenar(&mut self) -> Result<(), Fallo> {
        for _ in 0..MAX_POR_VUELTA {
            match self.canal.recibir()? {
                Some(paquete) => self.procesar(paquete),
                None => break,
            }
        }
        Ok(())
    }

    fn esperar(&mut self, que: &str, listo: fn(&Modulo) -> bool) -> Result<(), Fallo> {
        let mut fallo = None;
        let llego = espera::hasta(PLAZO_US, || match self.drenar() {
            Ok(()) => listo(self),
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        match fallo {
            Some(f) => Err(f),
            None if llego => Ok(()),
            None => Err(Fallo::plazo(que)),
        }
    }

    fn pedir_nvs(&mut self, mensaje: &[u8; p::NVS], se_espera: u32) -> Result<Vec<u8>, Fallo> {
        let id = DE_PEDIDO | u64::from(self.siguiente());
        (self.espera_nvs, self.respuesta_nvs) = (Some(id), None);
        self.canal.enviar(id, mensaje, true)?;
        let r = self.esperar("una respuesta de NVS", |m| m.respuesta_nvs.is_some());
        self.espera_nvs = None;
        r?;
        let respuesta = self.respuesta_nvs.take().unwrap_or_default();
        if p::u32_de(&respuesta, 0) != se_espera {
            return Err(Fallo::protocolo(format!(
                "NVS contestó {} donde se esperaba {}",
                p::u32_de(&respuesta, 0),
                se_espera
            )));
        }
        Ok(respuesta)
    }

    /// Manda un mensaje de RNDIS de control en páginas del canal.
    fn enviar_control(&mut self, mensaje: &[u8]) -> Result<(), Fallo> {
        let id = DE_CARGA | u64::from(self.siguiente());
        let nvs = p::nvs(p::NVS_RNDIS, &[p::RNDIS_DE_CONTROL, p::SIN_SECCION, 0]);
        self.canal.enviar_con_datos(id, &nvs, mensaje)
    }

    /// Un pedido de RNDIS y su respuesta, que tiene que ser de éxito.
    fn pedir_rndis(&mut self, pedido: u32, mensaje: Vec<u8>) -> Result<Vec<u8>, Fallo> {
        (self.espera_rndis, self.respuesta_rndis) = (Some(pedido), None);
        self.enviar_control(&mensaje)?;
        let r = self.esperar("una respuesta de RNDIS", |m| m.respuesta_rndis.is_some());
        self.espera_rndis = None;
        r?;
        let respuesta = self.respuesta_rndis.take().unwrap_or_default();
        match p::u32_de(&respuesta, 12) {
            0 => Ok(respuesta),
            e => Err(Fallo::nuevo(Causa::Rechazado, format!("RNDIS rechazó un pedido: {:#x}", e))),
        }
    }

    fn consultar(&mut self, oid: u32, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let pedido = self.siguiente() << 16;
        let r = self.pedir_rndis(pedido, p::consultar(pedido, oid, datos))?;
        Ok(Vec::from(p::respuesta(&r)))
    }

    fn fijar_oid(&mut self, oid: u32, datos: &[u8]) -> Result<(), Fallo> {
        let pedido = self.siguiente() << 16;
        self.pedir_rndis(pedido, p::fijar(pedido, oid, datos)).map(drop)
    }

    fn conectar_bufers(&mut self) -> Result<(), Fallo> {
        let Some(mut m) = self.marcha.take() else { return Ok(()) };
        let r = self.compartir_bufers(&mut m);
        self.marcha = Some(m);
        r
    }

    fn compartir_bufers(&mut self, m: &mut Marcha) -> Result<(), Fallo> {
        let gpadl = self.canal.compartir(&m.recepcion.memoria, m.recepcion.largo)?;
        m.gpadl_recepcion = Some(gpadl);
        // La firma va en los 16 bits bajos de la palabra que sigue al GPADL.
        let pedido = p::nvs(p::NVS_CONECTAR_RECEPCION, &[gpadl, u32::from(p::FIRMA_RECEPCION)]);
        let r = self.pedir_nvs(&pedido, p::NVS_RECEPCION_CONECTADA)?;
        if p::u32_de(&r, 4) != p::NVS_BIEN {
            return Err(Fallo::nuevo(Causa::Rechazado, "Hyper-V no aceptó el búfer de recepción"));
        }
        let gpadl = self.canal.compartir(&m.envio.memoria, m.envio.largo)?;
        m.gpadl_envio = Some(gpadl);
        let pedido = p::nvs(p::NVS_CONECTAR_ENVIO, &[gpadl, u32::from(p::FIRMA_ENVIO)]);
        let r = self.pedir_nvs(&pedido, p::NVS_ENVIO_CONECTADO)?;
        if p::u32_de(&r, 4) != p::NVS_BIEN {
            return Err(Fallo::nuevo(Causa::Rechazado, "Hyper-V no aceptó el búfer de envío"));
        }
        // Con secciones de tamaño imposible se manda todo en páginas aparte.
        let seccion = p::u32_de(&r, 8) as usize;
        if seccion >= 64 && seccion % 4 == 0 && seccion <= m.envio.largo {
            let cuantas = m.envio.largo / seccion;
            m.seccion = seccion;
            m.libres = (0..cuantas as u32).rev().collect();
            m.ocupadas = alloc::vec![false; cuantas];
        }
        Ok(())
    }

    /// Abre el canal y deja el adaptador listo para recibir.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.canal.abrir(ANILLO, ANILLO, &[], &self.avisos, AVISO)?;
        self.marcha = Some(Marcha {
            version: 0,
            recepcion: Area::nueva(BUFER_DE_RECEPCION)?,
            envio: Area::nueva(BUFER_DE_ENVIO)?,
            gpadl_recepcion: None,
            gpadl_envio: None,
            seccion: 0,
            libres: Vec::new(),
            ocupadas: Vec::new(),
        });

        let mut version = 0;
        for v in p::VERSIONES {
            let r = self.pedir_nvs(&p::nvs(p::NVS_INICIAR, &[v, v]), p::NVS_INICIADO)?;
            if p::u32_de(&r, 12) == p::NVS_BIEN {
                version = v;
                break;
            }
        }
        if version == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, "Hyper-V no acepta ninguna versión de NVS conocida"));
        }
        if let Some(m) = &mut self.marcha {
            m.version = version;
        }
        if version >= p::VERSION_2 {
            let configurar = p::configurar_ndis(u32::from(self.mtu) + 14, p::CAPACIDAD_VLAN);
            self.canal.enviar(0, &configurar, false)?;
        }
        let (mayor, menor) = if version <= p::VERSION_4 { (6, 1) } else { (6, 30) };
        self.canal.enviar(0, &p::nvs(p::NVS_INICIAR_NDIS, &[mayor, menor]), false)?;
        self.conectar_bufers()?;

        let pedido = self.siguiente() << 16;
        self.pedir_rndis(pedido, p::inicializar(pedido)).map_err(|f| f.en("RNDIS"))?;
        let mac = self.consultar(p::OID_MAC, &[])?;
        self.mac = mac.get(..6).and_then(|m| m.try_into().ok()).ok_or_else(|| Fallo::protocolo("RNDIS no dio la MAC"))?;
        let maxima = self.consultar(p::OID_TRAMA_MAXIMA, &[])?;
        if p::u32_de(&maxima, 0) < u32::from(self.mtu) {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("el conmutador de Hyper-V admite MTU {}", p::u32_de(&maxima, 0))));
        }
        self.ayudas = self.pedir_ayudas(menor >= 30);
        self.fijar_oid(p::OID_FILTRO, &self.filtro.to_le_bytes())?;
        self.leer_enlace();
        Ok(())
    }

    /// Pide las sumas y el partido de segmentos; lo que no dé, no se anuncia.
    fn pedir_ayudas(&mut self, nueva: bool) -> Ayudas {
        let mut ayudas = Ayudas::default();
        // Cabecera del objeto: tipo, revisión y largo.
        let (revision, largo) = if nueva { (3u8, 156u16) } else { (2, 144) };
        let mut consulta = alloc::vec![0u8; usize::from(largo)];
        consulta[0] = 0xA7;
        consulta[1] = revision;
        consulta[2..4].copy_from_slice(&largo.to_le_bytes());
        let mut partir = 0;
        let mut partir6 = false;
        match self.consultar(p::OID_AYUDAS_DEL_CHIP, &consulta) {
            // LSOv2 empieza en el byte 80: encapsulado, tope y mínimo de IPv4 e
            // IPv6 y las opciones de IPv6.
            Ok(r) if r.len() >= 108 => {
                if p::u32_de(&r, 80) & 2 != 0 {
                    partir = p::u32_de(&r, 84).min(65_535);
                    partir6 = p::u32_de(&r, 92) & 2 != 0 && p::u32_de(&r, 104) & 5 == 5;
                    if partir6 {
                        partir = partir.min(p::u32_de(&r, 96));
                    }
                }
            }
            Ok(r) => self.diario.anotar(format!("las ayudas del adaptador miden {} bytes", r.len())),
            Err(f) => self.diario.anotar(format!("no se supo qué ayudas tiene: {}", f)),
        }
        // Sumas de IPv4, TCP y UDP en los dos sentidos, y partir si sabe.
        let (revision, largo) = if nueva { (3u8, 28u16) } else { (2, 22) };
        let mut params = alloc::vec![0u8; usize::from(largo)];
        params[0] = 0x80;
        params[1] = revision;
        params[2..4].copy_from_slice(&largo.to_le_bytes());
        for campo in &mut params[4..9] {
            *campo = 4;
        }
        if partir != 0 {
            params[11] = 2;
            params[12] = if partir6 { 2 } else { 1 };
        }
        if nueva {
            // Sin juntar segmentos al recibir.
            params[22] = 1;
            params[23] = 1;
        }
        match self.fijar_oid(p::OID_FIJAR_AYUDAS, &params) {
            Ok(()) => {
                ayudas.suma = true;
                // Sin partir en IPv6 no se anuncia: la pila no distingue.
                ayudas.partir = if partir6 { partir } else { 0 };
            }
            Err(f) => self.diario.anotar(format!("sin sumas en el adaptador: {}", f)),
        }
        ayudas
    }

    fn leer_enlace(&mut self) -> Option<EstadoEnlace> {
        self.releer_enlace = false;
        let conexion = match self.consultar(p::OID_CONEXION, &[]) {
            Ok(r) => p::u32_de(&r, 0),
            Err(f) => {
                self.diario.avisar(format!("no se pudo leer el enlace: {}", f));
                return None;
            }
        };
        let mut estado = EstadoEnlace::default();
        if conexion == 0 {
            // En unidades de 100 bit/s.
            let velocidad = self.consultar(p::OID_VELOCIDAD, &[]).map_or(0, |r| p::u32_de(&r, 0) / 10_000);
            estado = EstadoEnlace { arriba: true, velocidad, duplex: 2 };
        }
        let cambio = estado != self.enlace;
        self.enlace = estado;
        cambio.then_some(estado)
    }

    /// Para el adaptador, suelta los búferes y cierra el canal.
    fn detener(&mut self) {
        let Some(m) = self.marcha.take() else { return };
        if !self.canal.retirado() {
            let pedido = self.siguiente() << 16;
            if let Err(f) = self.enviar_control(&p::parar(pedido)) {
                self.diario.avisar(format!("no se pudo parar RNDIS: {}", f));
            }
            let soltar = [
                (m.gpadl_recepcion, p::NVS_SOLTAR_RECEPCION, p::FIRMA_RECEPCION),
                (m.gpadl_envio, p::NVS_SOLTAR_ENVIO, p::FIRMA_ENVIO),
            ];
            for (gpadl, tipo, firma) in soltar {
                if gpadl.is_some()
                    && let Err(f) = self.canal.enviar(0, &p::nvs(tipo, &[u32::from(firma)]), false)
                {
                    self.diario.avisar(format!("no se pudo soltar un búfer: {}", f));
                }
            }
            for gpadl in [m.gpadl_recepcion, m.gpadl_envio].into_iter().flatten() {
                if let Err(f) = self.canal.dejar_de_compartir(gpadl) {
                    self.diario.avisar(format!("Hyper-V no soltó un búfer: {}", f));
                }
            }
        }
        if let Err(f) = self.canal.cerrar() {
            self.diario.avisar(format!("no se pudo cerrar el canal: {}", f));
        }
    }

    fn rearrancar(&mut self) -> Result<(), Fallo> {
        self.detener();
        let r = self.arrancar();
        if r.is_err() {
            self.detener();
        }
        r
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.detener();
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let (version, libres) = self.marcha.as_ref().map_or((0, 0), |m| (m.version, m.libres.len()));
        format!(
            "red de Hyper-V: {}, NVS {}.{}, MTU {}, {} secciones de envío libres, filtro {:#x}{}",
            self.enlace.texto(),
            version >> 16,
            version & 0xFFFF,
            self.mtu,
            libres,
            self.filtro,
            if self.suspendido { ", quieta" } else { "" }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.detener();
        self.suspendido = true;
        alloc::vec![String::from("red de Hyper-V cerrada")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.recibidas.len();
        self.recibidas.clear();
        self.rearrancar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("red de Hyper-V abierta de nuevo")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from("adaptador de red de Hyper-V")
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.canal.retirado() {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        if self.releer_enlace { self.leer_enlace() } else { None }
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        if self.suspendido || self.ausente || self.marcha.is_none() {
            return Novedades::default();
        }
        self.cuenta.avisos = self.cuenta.avisos.saturating_add(1);
        if let Err(f) = self.drenar() {
            self.diario.avisar(format!("no se pudo recibir: {}", f));
        }
        let cuantas = self.recibidas.len().min(PRESUPUESTO);
        let tramas = self.recibidas.drain(..cuantas).collect();
        if !self.recibidas.is_empty()
            && let Err(f) = self.avisos.avisar(AVISO, [0; 4])
        {
            self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
        }
        let enlace = if self.releer_enlace { self.leer_enlace() } else { None };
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
        let tope = match envio.segmentar {
            Some(_) => self.ayudas.partir as usize,
            None => usize::from(self.mtu) + 18,
        };
        if largo < 14 || largo > tope {
            return Err(if envio.segmentar.is_some() && self.ayudas.partir == 0 { ErrorTx::NoSoportado } else { ErrorTx::Medida });
        }
        let mut anotaciones = Vec::new();
        let mut copia = None;
        if let Some(tci) = envio.vlan {
            anotaciones.push((p::INFO_VLAN, p::anotacion_vlan(tci)));
        }
        if let Some(s) = envio.suma {
            let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
            let en_su_sitio = match s.protocolo {
                6 => lugar == desde + 16,
                17 => lugar == desde + 6,
                _ => false,
            };
            if !self.ayudas.suma || !en_su_sitio || desde > 0x3FF || lugar + 2 > largo {
                return Err(ErrorTx::NoSoportado);
            }
            let thoff = u32::from(s.desde);
            if let Some(mss) = envio.segmentar {
                if s.protocolo != 6 || mss == 0 {
                    return Err(ErrorTx::NoSoportado);
                }
                let mut datos = Vec::from(envio.datos);
                preparar_para_partir(&mut datos, lugar, s.ipv6).ok_or(ErrorTx::NoSoportado)?;
                copia = Some(datos);
                // LSOv2: tamaño de segmento, dónde empieza TCP y si es IPv6.
                let valor = u32::from(mss) | thoff << 20 | 1 << 30 | u32::from(s.ipv6) << 31;
                anotaciones.push((p::INFO_PARTIR, valor));
            } else {
                let version = if s.ipv6 { 2 } else { 1 };
                let protocolo = if s.protocolo == 6 { 4 } else { 8 };
                anotaciones.push((p::INFO_SUMA, version | protocolo | thoff << 16));
            }
        } else if envio.segmentar.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let mensaje = p::paquete(&anotaciones, copia.as_deref().unwrap_or(envio.datos));

        // Devuelve las secciones ya usadas antes de buscar una.
        if let Err(f) = self.drenar() {
            self.diario.avisar(format!("no se pudo recibir: {}", f));
        }
        if !self.recibidas.is_empty()
            && let Err(f) = self.avisos.avisar(AVISO, [0; 4])
        {
            self.diario.avisar(format!("{}", f));
        }
        let numero = self.siguiente();
        let Some(m) = &mut self.marcha else { return Err(ErrorTx::Suspendido) };
        let seccion = if mensaje.len() <= m.seccion { m.libres.pop() } else { None };
        let enviado = match seccion {
            Some(i) => {
                let cabe = m.envio.escribir(i as usize * m.seccion, &mensaje);
                let nvs = p::nvs(p::NVS_RNDIS, &[p::RNDIS_DE_DATOS, i, mensaje.len() as u32]);
                let r = if cabe {
                    self.canal.enviar(u64::from(i), &nvs, true)
                } else {
                    Err(Fallo::nuevo(Causa::Argumento, "la sección no cabe en el búfer de envío"))
                };
                match (&r, m.ocupadas.get_mut(i as usize)) {
                    (Ok(()), Some(o)) => *o = true,
                    _ => m.libres.push(i),
                }
                r
            }
            None => {
                let nvs = p::nvs(p::NVS_RNDIS, &[p::RNDIS_DE_DATOS, p::SIN_SECCION, 0]);
                self.canal.enviar_con_datos(DE_CARGA | u64::from(numero), &nvs, &mensaje)
            }
        };
        match enviado {
            Ok(()) => {
                self.cuenta.tx_tramas = self.cuenta.tx_tramas.saturating_add(1);
                self.cuenta.tx_bytes = self.cuenta.tx_bytes.saturating_add(largo as u64);
                Ok(())
            }
            Err(f) if f.causa == Causa::Lleno => Err(ErrorTx::ColaLlena),
            Err(f) => {
                self.cuenta.tx_errores = self.cuenta.tx_errores.saturating_add(1);
                self.diario.anotar(format!("no se pudo enviar: {}", f));
                Err(if f.causa == Causa::Ausente { ErrorTx::Ausente } else { ErrorTx::ColaLlena })
            }
        }
    }

    fn capacidades(&self) -> Capacidades {
        let version = self.marcha.as_ref().map_or(0, |m| m.version);
        Capacidades {
            mtu_maximo: if version >= p::VERSION_2 { MTU_MAXIMO } else { 1500 },
            suma_envio: self.ayudas.suma,
            suma_recepcion: self.ayudas.suma,
            segmentacion: self.ayudas.partir,
            vlan: version >= p::VERSION_2,
            filtro: true,
            promiscuo: true,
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
        let maximo = self.capacidades().mtu_maximo;
        if !(MTU_MINIMO..=maximo).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU {} no está entre {} y {}", mtu, MTU_MINIMO, maximo)));
        }
        let antes = self.mtu;
        self.mtu = mtu;
        if self.suspendido || mtu == antes {
            return Ok(());
        }
        // El MTU se acuerda al conectar: hay que conectar de nuevo.
        let r = self.rearrancar();
        if r.is_err() {
            self.mtu = antes;
            if let Err(f) = self.rearrancar() {
                self.diario.avisar(format!("la red no volvió: {}", f));
            }
        }
        r
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        let mut modo = p::FILTRO_PROPIAS | p::FILTRO_DIFUSION;
        // El anfitrión no filtra por lista de grupos ni por otras direcciones.
        if filtro.todos_los_grupos || !filtro.grupos.is_empty() {
            modo |= p::FILTRO_TODOS_LOS_GRUPOS;
        }
        if filtro.promiscuo || !filtro.direcciones.is_empty() {
            modo |= p::FILTRO_PROMISCUO;
        }
        self.filtro = modo;
        if self.suspendido || self.marcha.is_none() {
            return Ok(());
        }
        self.fijar_oid(p::OID_FILTRO, &modo.to_le_bytes())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(Vec::from);
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let mut modulo = Modulo {
        canal: aparato.vmbus()?,
        avisos,
        marcha: None,
        mac: [0; 6],
        mtu: 1500,
        filtro: p::FILTRO_PROPIAS | p::FILTRO_DIFUSION | p::FILTRO_TODOS_LOS_GRUPOS,
        vlan: None,
        ayudas: Ayudas::default(),
        enlace: EstadoEnlace::default(),
        releer_enlace: false,
        numero: 0,
        espera_nvs: None,
        respuesta_nvs: None,
        espera_rndis: None,
        respuesta_rndis: None,
        recibidas: VecDeque::new(),
        suspendido: false,
        ausente: false,
        cuenta: Cuenta::default(),
        diario,
    };
    modulo.arrancar()?;
    let descripcion = modulo.describir();
    modulo.diario.anotar(descripcion);
    Ok(Box::new(modulo))
}
