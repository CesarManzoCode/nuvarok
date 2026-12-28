//! Módulo de los Atheros 802.11n por USB con firmware `ath9k_htc`: AR9271 y
//! AR7010 con AR9280 o AR9287. El equipo lleva el chip con `atheros-hal`, por
//! órdenes al firmware; el firmware mueve las tramas, agrega y elige la tasa.
//! Fuentes: I-096.

#![no_std]
#![no_main]

extern crate alloc;

mod enlace;
mod envio;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use atheros_hal::acceso::Regs;
use atheros_hal::ath9::comun::{self, Llaves, Oido, Pedido};
use atheros_hal::ath9::desc::Recibida;
use atheros_hal::ath9::mac::ParametrosCola;
use atheros_hal::ath9::{Ath9, ModoMac};
use atheros_hal::baliza::Armado;
use atheros_hal::canal::CanalAth;
use biblioteca::interfaz::{Paquete, modo_espera, senales};
use biblioteca::manija::Temporizador;
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::wifi::{
    AccionBa, Acceso, Baliza, Canal, Capacidades, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Evento, Filtro, Formato, Interfaz, Interruptor, Mac, MedidasEstacion, Modo, Novedades, Region,
    Trama, UsoClave, Wifi, cambio, descarga,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::firmware::Firmware;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla};

use enlace::{AVISO_REG, AVISO_RX, AVISO_TX, Aviso, Registros, Transporte, orden};
use envio::{Cuadro, Envios, Nodo, Nodos};

const AVISO_RETIRO: u32 = 4;
const AVISO_RELOJ: u32 = 5;
const PASO_MS: u64 = 100;
/// Balizas seguidas sin salir para darlo por atascado.
const BALIZAS_ATASCADAS: u32 = 9;
/// Lo que mide el estado que el firmware pone delante de cada trama recibida.
const ESTADO_RX: usize = 40;
/// El firmware admite dos interfaces y ocho nodos.
const INTERFACES: usize = 2;
/// Causa que hay que habilitar para que el firmware avise las balizas.
const INT_SWBA: u32 = 0x0001_0000;

const FIRMWARE_9271: [&str; 2] = ["ath9k_htc/htc_9271-1.4.0.fw", "ath9k_htc/htc_9271.fw"];
const FIRMWARE_7010: [&str; 2] = ["ath9k_htc/htc_7010-1.4.0.fw", "ath9k_htc/htc_7010.fw"];
/// `dato` de las reglas de los AR7010.
const ES_7010: u64 = 1;

const fn r9271(v: u16, p: u16) -> Regla {
    Regla::usb(v, p)
}
const fn r7010(v: u16, p: u16) -> Regla {
    Regla::usb(v, p).dato(ES_7010)
}

controlador::modulo! {
    nombre: "ctl-wifi-ath9k-htc",
    familia: Wifi,
    reglas: &[
        r9271(0x0cf3, 0x9271),
        r9271(0x0cf3, 0x1006),
        r9271(0x0846, 0x9030), // Netgear N150
        r9271(0x07b8, 0x9271), // Altai WA1011N-GU
        r9271(0x07d1, 0x3a10), // D-Link Wireless 150
        r9271(0x13d3, 0x3327),
        r9271(0x13d3, 0x3328),
        r9271(0x13d3, 0x3346),
        r9271(0x13d3, 0x3348),
        r9271(0x13d3, 0x3349),
        r9271(0x13d3, 0x3350),
        r9271(0x04ca, 0x4605), // Liteon
        r9271(0x040d, 0x3801), // VIA
        r9271(0x0cf3, 0xb003), // Ubiquiti WifiStation Ext
        r9271(0x0cf3, 0xb002), // Ubiquiti WifiStation
        r9271(0x057c, 0x8403), // AVM FRITZ!WLAN 11N v2
        r9271(0x0471, 0x209e), // Philips PTA01
        r9271(0x1eda, 0x2315), // AirTies
        r7010(0x0cf3, 0x7015), // AR7010 + AR9287
        r7010(0x0cf3, 0x7010), // AR7010 + AR9280
        r7010(0x0846, 0x9018), // Netgear WNDA3200
        r7010(0x083a, 0xa704), // SMC
        r7010(0x0411, 0x017f), // Sony UWA-BR100
        r7010(0x0411, 0x0197), // Buffalo WLI-UV-AG300P
        r7010(0x04da, 0x3904),
        r7010(0x0930, 0x0a08), // Toshiba WLM-20U2
    ],
    firmware: &[
        "ath9k_htc/htc_9271-1.4.0.fw",
        "ath9k_htc/htc_9271.fw",
        "ath9k_htc/htc_7010-1.4.0.fw",
        "ath9k_htc/htc_7010.fw",
    ],
    iniciar: iniciar,
}

struct Puesta {
    interfaz: Interfaz,
    vap: u8,
    /// El nodo propio de la interfaz: por él salen las tramas sin estación.
    nodo: u8,
}

struct Modulo {
    t: Arc<Mutex<Transporte>>,
    ah: Ath9,
    avisos: Avisos,
    reloj: Temporizador,
    firmware: Firmware,
    ar7010: bool,
    diario: Diario,
    caps: Capacidades,
    fabrica: Mac,
    cadenas: (u8, u8),
    version: String,

    envios: Envios,
    nodos: Nodos,
    llaves: Llaves,
    balizas: Armado,

    interfaces: Vec<Puesta>,
    contextos: Vec<(u8, CanalAth)>,
    ligadas: Vec<(u8, u8)>,
    bssid: Mac,
    aid: u16,
    colas_edca: [Option<ParametrosCola>; 4],
    filtro: Filtro,
    buscando: bool,
    region: Option<Region>,
    potencia_pedida: Option<i8>,
    rts: Option<u16>,
    eventos: Vec<Evento>,
    contadores: Contadores,
    balizas_perdidas: u32,
    ampdu: u32,
    encendida: bool,
    dormida_en: Option<CanalAth>,
    ultimo_problema: Option<String>,
}

/// Sube el firmware, conecta sus servicios y comprueba su versión.
fn arrancar_firmware(t: &Arc<Mutex<Transporte>>, firmware: &Firmware, ar7010: bool) -> Result<String, Fallo> {
    let nombres: &[&str] = if ar7010 { &FIRMWARE_7010 } else { &FIRMWARE_9271 };
    let (nombre, imagen) = firmware.primero(nombres)?;
    let mut t = t.tomar();
    t.subir(&imagen, ar7010)?;
    t.conectar(ar7010)?;
    let v = t.wmi(orden::VERSION, &[])?;
    let Some(&[a, b, c, d]) = v.get(..4) else {
        return Err(Fallo::protocolo("el firmware no dijo su versión"));
    };
    let (mayor, menor) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    if mayor != 1 || menor < 3 {
        return Err(Fallo::no_soportado(&format!("el firmware {} es de la versión {}.{}, hace falta 1.3 o más", nombre, mayor, menor)));
    }
    Ok(format!("{} {}.{}", nombre, mayor, menor))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, firmware, .. } = contexto;
    let usb = aparato.usb()?;
    let producto = usb.producto();
    let ar7010 = dato == ES_7010;
    if let Err(f) = usb.avisar_retiro(&avisos, AVISO_RETIRO) {
        diario.avisar(format!("no se sabrá enseguida si se desenchufa: {}", f));
    }
    let t = Arc::new(Mutex::new(Transporte::nuevo(usb, avisos.duplicar()?)?));
    let version = arrancar_firmware(&t, &firmware, ar7010)?;
    diario.anotar(format!("firmware {}", version));
    let mut ah = Ath9::nuevo(Regs::nuevo(Box::new(Registros(t.clone()))), true, producto)?;
    let mut caps = comun::capacidades(&ah);
    caps.descarga |= descarga::TASA;
    caps.ventana_rx = 64;
    caps.ventana_tx = 64;
    // Ocho nodos, dos de ellos de las interfaces.
    caps.max_estaciones = (envio::NODOS - INTERFACES) as u16;
    for n in core::mem::take(&mut ah.notas) {
        diario.avisar(n);
    }
    diario.anotar(format!("{}, MAC {:02x?}", ah.nombre(), ah.mac));
    ah.apagar();
    let reloj = Temporizador::crear().map_err(|e| Fallo::sistema("crear el temporizador", e))?;
    let fabrica = ah.mac;
    let cadenas = (ah.caps.tx, ah.caps.rx);
    Ok(Box::new(Modulo {
        t,
        ah,
        avisos,
        reloj,
        firmware,
        ar7010,
        diario,
        caps,
        fabrica,
        cadenas,
        version,
        envios: Envios::default(),
        nodos: Nodos::default(),
        llaves: Llaves::default(),
        balizas: Armado::default(),
        interfaces: Vec::new(),
        contextos: Vec::new(),
        ligadas: Vec::new(),
        bssid: [0; 6],
        aid: 0,
        colas_edca: [None; 4],
        filtro: Filtro::default(),
        buscando: false,
        region: None,
        potencia_pedida: None,
        rts: None,
        eventos: Vec::new(),
        contadores: Contadores::default(),
        balizas_perdidas: 0,
        ampdu: 0,
        encendida: false,
        dormida_en: None,
        ultimo_problema: None,
    }))
}

impl Modulo {
    fn problema(&mut self, que: &str, f: Fallo) {
        let texto = format!("{}: {}", que, f.texto);
        if self.ultimo_problema.as_ref() != Some(&texto) {
            self.diario.avisar(texto.clone());
            self.ultimo_problema = Some(texto);
        }
    }

    fn se_fue(&self) -> bool {
        self.t.tomar().ausente
    }

    /// Una orden al firmware cuya respuesta no importa; el fallo se anota.
    fn ordenar(&mut self, numero: u16, datos: &[u8]) -> bool {
        let r = self.t.tomar().wmi(numero, datos);
        match r {
            Ok(_) => true,
            Err(f) => {
                self.problema("una orden al firmware", f);
                false
            }
        }
    }

    fn pasar_notas(&mut self) {
        for n in core::mem::take(&mut self.ah.notas) {
            self.diario.avisar(n);
        }
    }

    fn es_5g(&self) -> bool {
        self.ah.canal.is_some_and(|c| c.es_5g())
    }

    fn modo_mac(&self) -> ModoMac {
        if self.interfaces.iter().any(|i| i.interfaz.modo == Modo::PuntoAcceso) {
            ModoMac::PuntoAcceso
        } else if !self.interfaces.is_empty() && self.interfaces.iter().all(|i| i.interfaz.modo == Modo::Monitor) {
            ModoMac::Monitor
        } else {
            ModoMac::Estacion
        }
    }

    fn aplicar_modo(&mut self) {
        let propias: Vec<Mac> =
            self.interfaces.iter().filter(|i| i.interfaz.modo != Modo::Monitor).map(|i| i.interfaz.mac).collect();
        let principal = self
            .interfaces
            .iter()
            .find(|i| i.interfaz.modo == Modo::Estacion)
            .map(|i| i.interfaz.mac)
            .or_else(|| propias.first().copied())
            .unwrap_or(self.fabrica);
        let modo = self.modo_mac();
        self.ah.mac = principal;
        self.ah.mascara_bssid = comun::mascara_de(&propias);
        self.ah.bssid = if modo == ModoMac::PuntoAcceso && self.bssid == [0; 6] { principal } else { self.bssid };
        self.ah.aid = self.aid;
        if !self.encendida {
            return;
        }
        self.ah.fijar_modo(modo);
        self.ah.escribir_direccion();
        self.ah.escribir_bssid();
        self.aplicar_filtro();
    }

    fn aplicar_filtro(&mut self) {
        if !self.encendida {
            return;
        }
        let pedido = Pedido {
            filtro: &self.filtro,
            modo: self.modo_mac(),
            varias: self.interfaces.len() > 1,
            buscando: self.buscando,
            radar: false,
            ht: self.ah.canal.is_some_and(|c| c.ht),
        };
        let bits = comun::filtro(&self.ah, &pedido);
        self.ah.fijar_filtro(bits);
        self.ah.filtro_de_grupos(u32::MAX, u32::MAX);
    }

    fn aplicar_potencia(&mut self) {
        let Some(c) = self.ah.canal else { return };
        let limite = comun::limite_de_canal(self.region.as_ref(), c.mhz, self.potencia_pedida);
        if let Err(f) = self.ah.fijar_limite_potencia(limite) {
            self.problema("poner la potencia", f);
        }
    }

    /// Después de cada reinicio del chip: la recepción, el modo del firmware y
    /// las balizas.
    fn despues_de_reiniciar(&mut self) {
        for (q, p) in self.colas_edca.into_iter().enumerate() {
            if let Some(p) = p {
                self.ah.fijar_cola(q as u32, p);
            }
        }
        self.ordenar(orden::RECIBIR, &[]);
        self.ah.arrancar_recepcion();
        self.aplicar_modo();
        // 1: 11ng; 0: 11na.
        let modo: u16 = if self.es_5g() { 0 } else { 1 };
        self.ordenar(orden::MODO, &modo.to_be_bytes());
        match self.balizas.activa().map(|b| b.intervalo) {
            Some(intervalo) => {
                self.ah.iniciar_balizas(intervalo);
                self.ordenar(orden::CON_INTERRUPCIONES, &INT_SWBA.to_be_bytes());
            }
            None => {
                self.ordenar(orden::CON_INTERRUPCIONES, &[]);
            }
        }
        let fallo = self.t.tomar().tomar_fallo();
        if let Some(f) = fallo {
            self.problema("preparar el chip", f);
        }
    }

    fn reiniciar_en(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.ah.limite_potencia = comun::limite_de_canal(self.region.as_ref(), canal.mhz, self.potencia_pedida);
        self.ah.radar_region = 0;
        let hecho = self.ah.reiniciar(canal);
        self.pasar_notas();
        hecho?;
        self.ah.r.comprobar()
    }

    /// Cambia de canal: el firmware suelta sus colas y el equipo reinicia el chip.
    fn sintonizar(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.ordenar(orden::SIN_INTERRUPCIONES, &[]);
        self.ordenar(orden::VACIAR_COLAS, &[]);
        self.ordenar(orden::NO_RECIBIR, &[]);
        // Lo que el firmware tenía ya no va a salir.
        let perdidas = self.envios.tirar();
        self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(perdidas as u64);
        self.reiniciar_en(canal)?;
        self.llaves.reponer(&mut self.ah);
        self.despues_de_reiniciar();
        Ok(())
    }

    fn rearrancar(&mut self, motivo: &str) {
        self.diario.avisar(format!("reinicio del chip: {}", motivo));
        self.balizas_perdidas = 0;
        let Some(c) = self.ah.canal else { return };
        match self.sintonizar(c) {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo: String::from(motivo) }),
            Err(f) => self.problema("reiniciar el chip", f),
        }
    }

    fn canal_pedido(&self) -> Option<CanalAth> {
        let es_punto = |l: &&(u8, u8)| {
            self.interfaces.iter().any(|i| i.interfaz.id == l.0 && i.interfaz.modo == Modo::PuntoAcceso)
        };
        let ligada = self.ligadas.iter().find(es_punto).or_else(|| self.ligadas.last())?;
        self.contextos.iter().find(|c| c.0 == ligada.1).map(|c| c.1)
    }

    fn seguir_contexto(&mut self) -> Result<(), Fallo> {
        match self.canal_pedido() {
            Some(c) if self.encendida && self.ah.canal != Some(c) => self.sintonizar(c),
            _ => Ok(()),
        }
    }

    fn programar_reloj(&mut self) {
        let plazo = Instante::ahora().mas(Duracion::desde_ms(PASO_MS)).plazo();
        if self.reloj.armar(plazo, 5_000_000).is_ok()
            && let Err(f) = self.avisos.observar(AVISO_RELOJ, self.reloj.manija(), senales::VENCIDO, modo_espera::UNA_VEZ)
        {
            self.problema("observar el temporizador", f);
        }
    }

    /// Enciende la radio en `canal`: el chip, la recepción y el firmware.
    fn prender_radio(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.ah.despertar()?;
        if self.ah.radio_apagada() == Some(true) {
            self.ah.dormir(false);
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor de la radio está apagado"));
        }
        self.t.tomar().llenar()?;
        self.ordenar(orden::DESCARTAR_RECIBIDO, &[]);
        self.reiniciar_en(canal)?;
        self.llaves.limpiar(&mut self.ah);
        self.llaves.reponer(&mut self.ah);
        self.encendida = true;
        self.ordenar(orden::INICIAR, &[]);
        self.despues_de_reiniciar();
        // Cuánto puede agregar el firmware: sin tope y sin convivencia BT.
        let mut tope = Vec::from(0xffffu32.to_be_bytes());
        tope.extend_from_slice(&[0xff, 0, self.ah.caps.tx, 0]);
        self.ordenar(orden::CAPACIDAD, &tope);
        self.programar_reloj();
        Ok(())
    }

    fn apagar_radio(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        let _ = self.reloj.cancelar();
        self.avisos.cancelar(AVISO_RELOJ);
        if !self.se_fue() {
            self.ordenar(orden::SIN_INTERRUPCIONES, &[]);
            self.ordenar(orden::VACIAR_COLAS, &[]);
            self.ordenar(orden::NO_RECIBIR, &[]);
            self.ah.apagar();
        }
        let perdidas = self.envios.tirar();
        self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(perdidas as u64);
    }

    fn canal_inicial(&self) -> Result<CanalAth, Fallo> {
        let mhz = if self.ah.caps.g2 { 2412 } else { 5180 };
        let canal = Canal::de_20(mhz).ok_or_else(|| Fallo::no_soportado("el primer canal de la tarjeta"))?;
        CanalAth::de(&canal)
    }

    /// Lo que el firmware sabe de una interfaz.
    fn poner_vap(&mut self, interfaz: &Interfaz, vap: u8, nodo: u8) -> Result<(), Fallo> {
        let orden_vap = envio::vap(vap, interfaz.modo, &interfaz.mac);
        let nodo_propio = envio::nodo_propio(nodo, vap, &interfaz.mac);
        let mut t = self.t.tomar();
        t.wmi(orden::VAP_PONER, &orden_vap).con("crear la interfaz en el firmware")?;
        if let Err(f) = t.wmi(orden::NODO_PONER, &nodo_propio) {
            let _ = t.wmi(orden::VAP_QUITAR, &orden_vap);
            return Err(f).con("crear el nodo de la interfaz");
        }
        Ok(())
    }

    fn quitar_vap(&mut self, p: &Puesta) {
        let orden_vap = envio::vap(p.vap, p.interfaz.modo, &p.interfaz.mac);
        self.ordenar(orden::VAP_QUITAR, &orden_vap);
        self.ordenar(orden::NODO_QUITAR, &[p.nodo]);
        self.nodos.liberar(p.nodo);
    }

    /// Crea en el firmware el nodo de una estación y le da sus tasas.
    fn poner_nodo(&mut self, indice: u8) {
        let Some(nodo) = self.nodos.ver(indice).cloned() else { return };
        let Some(p) = self.interfaces.iter().find(|p| p.interfaz.id == nodo.interfaz) else { return };
        let bssid = if p.interfaz.modo == Modo::PuntoAcceso { p.interfaz.mac } else { nodo.mac };
        let d = envio::nodo_estacion(indice, p.vap, &nodo, &bssid);
        self.ordenar(orden::NODO_PONER, &d);
        self.poner_tasas(indice);
    }

    /// El firmware elige la tasa: hay que decirle con cuáles puede.
    fn poner_tasas(&mut self, indice: u8) {
        let Some(nodo) = self.nodos.ver(indice) else { return };
        let ancho_40 = self.ah.canal.is_some_and(|c| c.es_40());
        let d = envio::tasas(indice, nodo, self.es_5g(), ancho_40);
        self.ordenar(orden::TASAS, &d);
    }

    fn sacar_estacion(&mut self, id: u16) {
        let Some(indice) = self.nodos.de_estacion(id) else { return };
        self.llaves.quitar_de_estacion(&mut self.ah, id);
        let perdidas = self.envios.tirar_de(id);
        self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(perdidas as u64);
        self.ordenar(orden::NODO_QUITAR, &[indice]);
        self.nodos.liberar(indice);
    }

    fn recibir(&mut self, cargas: Vec<Vec<u8>>, n: &mut Novedades) {
        let Some(canal) = self.ah.canal else { return };
        if cargas.is_empty() {
            return;
        }
        let ruido = self.ah.ruido();
        for carga in cargas {
            let Some((r, tsf, datos)) = envio::estado_rx(&carga) else {
                self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
                continue;
            };
            if r.error_fisico.is_some()
                || r.crc_mal && !self.filtro.fcs_mal
                || r.descifrado_mal && self.modo_mac() != ModoMac::Monitor
            {
                self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
                continue;
            }
            if let Some(t) = self.trama(&datos, &r, canal, ruido, tsf) {
                self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
                self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(t.datos.len() as u64);
                n.tramas.push(t);
            }
        }
    }

    fn trama(&mut self, d: &[u8], r: &Recibida, canal: CanalAth, ruido: i8, tsf: u64) -> Option<Trama> {
        let direccion = |desde: usize| -> Option<Mac> { d.get(desde..desde + 6).and_then(|m| m.try_into().ok()) };
        let (a1, a2) = (direccion(4)?, direccion(10));
        let senal = r.rssi.map_or(0, |s| s.saturating_add(ruido));
        let (mut id, mut interfaz) = (None, None);
        if let Some(nodo) = a2.and_then(|a| self.nodos.buscar(&a)) {
            (id, interfaz) = (nodo.estacion, Some(nodo.interfaz));
            nodo.oida = Instante::ahora();
            nodo.tasa_rx = atheros_hal::ath9::desc::tasa_de(r).or(nodo.tasa_rx);
            if senal != 0 {
                nodo.senal = if nodo.senal == 0 { senal } else { ((i16::from(nodo.senal) * 7 + i16::from(senal)) / 8) as i8 };
                self.ah.ani.rssi_baliza = r.rssi.map_or(self.ah.ani.rssi_baliza, |s| s.max(0) as u8);
            }
        }
        if interfaz.is_none() {
            interfaz = self
                .interfaces
                .iter()
                .find(|p| p.interfaz.mac == a1 && p.interfaz.modo != Modo::Monitor)
                .map(|p| p.interfaz.id);
        }
        if self.modo_mac() == ModoMac::Monitor {
            interfaz = self.interfaces.first().map(|p| p.interfaz.id);
        }
        let oido = Oido {
            mhz: canal.mhz,
            ruido,
            tsf,
            interfaz,
            estacion: id,
            buscando: self.buscando,
            ampdu: self.ampdu,
            gestion_descifrada: true,
        };
        if r.agregada && !r.quedan_en_agregado {
            self.ampdu = self.ampdu.wrapping_add(1);
        }
        comun::trama(d.to_vec(), r, &oido, &self.llaves)
    }

    /// Lo que el firmware avisó.
    fn avisos_del_firmware(&mut self, n: &mut Novedades) {
        // Cada vuelta saca uno: mandar una baliza puede dejar llegar más.
        for _ in 0..64 {
            let aviso = self.t.tomar().eventos.pop_front();
            let Some(aviso) = aviso else { break };
            match aviso {
                Aviso::Envios(estados) => {
                    let es_5g = self.es_5g();
                    for e in estados {
                        self.envios.estado(&e, es_5g, &mut self.nodos, &mut self.contadores, n);
                    }
                }
                Aviso::Baliza { pendiente } => {
                    if pendiente != 0 {
                        self.balizas_perdidas = self.balizas_perdidas.saturating_add(1);
                        if self.balizas_perdidas > BALIZAS_ATASCADAS {
                            self.rearrancar("las balizas se atascaron");
                        }
                    } else {
                        self.balizas_perdidas = 0;
                        self.mandar_baliza();
                    }
                }
                Aviso::Fatal => self.rearrancar("el firmware avisó un error grave"),
            }
        }
    }

    fn mandar_baliza(&mut self) {
        if !self.encendida {
            return;
        }
        let Some(b) = self.balizas.activa() else { return };
        let interfaz = b.interfaz;
        let Some(vap) = self.interfaces.iter().find(|p| p.interfaz.id == interfaz).map(|p| p.vap) else { return };
        let grupos = self.envios.hay_grupos();
        let Some(lista) = self.balizas.siguiente(grupos) else { return };
        let mut t = self.t.tomar();
        // Los grupos guardados salen detrás de la baliza DTIM.
        if lista.dtim {
            let punto = t.extremos.cab;
            if let Err(f) = self.envios.soltar_grupos(&mut t, punto) {
                drop(t);
                self.problema("mandar los grupos guardados", f);
                return;
            }
        }
        // Delante, el índice de la interfaz.
        let mut carga = Vec::with_capacity(4 + lista.trama.len());
        carga.extend_from_slice(&[vap, 0, 0, 0]);
        carga.extend_from_slice(&lista.trama);
        let punto = t.extremos.baliza;
        let r = t.enviar(punto, &carga);
        drop(t);
        if let Err(f) = r {
            self.problema("mandar la baliza", f);
        }
        if lista.cambiar {
            self.eventos.push(Evento::CuentaCumplida { interfaz, enlace: 0 });
        }
    }

    fn tic(&mut self, n: &mut Novedades) {
        if let Err(f) = self.ah.mantener() {
            self.problema("calibrar", f);
        }
        self.pasar_notas();
        let vencidas = self.envios.vencer(n);
        self.contadores.tx_errores = self.contadores.tx_errores.wrapping_add(vencidas as u64);
        // Por si un aviso de transferencia se perdió.
        let cargas = {
            let mut t = self.t.tomar();
            t.atender_reg();
            t.atender_tx();
            t.atender_rx()
        };
        self.recibir(cargas, n);
        self.programar_reloj();
    }

    fn entregar(&mut self, mut n: Novedades) -> Novedades {
        n.enviadas.append(&mut self.envios.informes());
        n.eventos.append(&mut self.eventos);
        n
    }

    /// Vuelve a crear en el firmware lo que tenía (tras suspender).
    fn recrear(&mut self) -> Result<(), Fallo> {
        let puestas: Vec<(Interfaz, u8, u8)> = self.interfaces.iter().map(|p| (p.interfaz, p.vap, p.nodo)).collect();
        for (interfaz, vap, nodo) in puestas {
            self.poner_vap(&interfaz, vap, nodo)?;
        }
        for indice in self.nodos.de_estaciones() {
            self.poner_nodo(indice);
            let Some(tids) = self.nodos.ver(indice).map(|n| n.tids_avisados()) else { continue };
            for tid in tids {
                self.ordenar(orden::AGREGAR, &[indice, tid, 1, 0]);
            }
        }
        Ok(())
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let canal = self.ah.canal.map_or_else(|| String::from("apagada"), |c| format!("{} MHz", c.mhz));
        format!("Atheros {} por USB ({}), {}", self.ah.nombre(), self.version, canal)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.se_fue()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let estaba = self.ah.canal.filter(|_| self.encendida);
        if estaba.is_some() {
            self.apagar_radio();
            self.ah.canal = None;
            self.dormida_en = estaba;
            notas.push(String::from("radio apagada"));
        }
        self.t.tomar().parar();
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El chip pudo quedarse sin corriente: el firmware se sube otra vez.
        self.version = arrancar_firmware(&self.t, &self.firmware, self.ar7010)?;
        self.ah.canal = None;
        self.recrear()?;
        let mut notas = Vec::from([format!("firmware subido otra vez ({})", self.version)]);
        if let Some(c) = self.dormida_en.take() {
            let canal = self.canal_pedido().unwrap_or(c);
            self.prender_radio(canal)?;
            notas.push(format!("radio encendida otra vez en {} MHz", canal.mhz));
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.apagar_radio();
        let mut t = self.t.tomar();
        t.parar();
        // Sin esto el chip sigue corriendo el firmware y no se puede volver a tomar.
        t.reiniciar_chip();
    }
}

impl ControladorWifi for Modulo {
    fn chip(&self) -> String {
        format!("{}, firmware {}", self.ah.nombre(), self.version)
    }

    fn mac(&self) -> Mac {
        self.fabrica
    }

    fn capacidades(&self) -> Capacidades {
        self.caps.clone()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendida {
            return Ok(());
        }
        let canal = self.canal_inicial()?;
        self.prender_radio(canal)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.apagar_radio();
        let puestas: Vec<Puesta> = self.interfaces.drain(..).collect();
        for id in self.nodos.ids() {
            self.sacar_estacion(id);
        }
        for p in &puestas {
            self.quitar_vap(p);
        }
        self.contextos.clear();
        self.ligadas.clear();
        self.balizas.fijar(None);
        self.bssid = [0; 6];
        self.aid = 0;
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        match numero {
            AVISO_REG => {
                self.t.tomar().atender_reg();
                self.avisos_del_firmware(&mut n);
            }
            AVISO_RX => {
                let cargas = self.t.tomar().atender_rx();
                self.recibir(cargas, &mut n);
                self.avisos_del_firmware(&mut n);
            }
            AVISO_TX => {
                self.t.tomar().atender_tx();
                self.avisos_del_firmware(&mut n);
            }
            AVISO_RELOJ => {
                if self.encendida && !self.se_fue() {
                    self.tic(&mut n);
                    self.avisos_del_firmware(&mut n);
                }
            }
            AVISO_RETIRO => {
                let mut t = self.t.tomar();
                let desenchufado = t.usb.ausente();
                t.ausente |= desenchufado;
            }
            _ => {}
        }
        self.entregar(n)
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.se_fue() {
            self.encendida = false;
            return self.entregar(n);
        }
        if self.encendida {
            self.avisos_del_firmware(&mut n);
            if !self.ah.vivo() {
                self.rearrancar("la banda base o el MAC se colgaron");
            }
            if self.ah.radio_apagada() == Some(true) {
                self.apagar_radio();
                self.eventos.push(Evento::Interruptor(Interruptor { apagada: true }));
            }
        }
        self.entregar(n)
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.se_fue() {
            return Err(ErrorTx::Ausente);
        }
        if !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        let p = self.interfaces.iter().find(|p| p.interfaz.id == envio.interfaz).ok_or(ErrorTx::Desconocida)?;
        let (vap, propio) = (p.vap, p.nodo);
        let nodo = match envio.estacion {
            Some(id) => self.nodos.de_estacion(id).ok_or(ErrorTx::Desconocida)?,
            None => propio,
        };
        let clave = match envio.clave {
            Some((indice, de_pareja)) => Some(
                self.llaves
                    .para_enviar(envio.interfaz, envio.estacion, indice, de_pareja)
                    .ok_or(ErrorTx::Desconocida)?,
            ),
            None => None,
        };
        let agregada = envio.agregable
            && envio.tid.is_some_and(|tid| self.nodos.ver(nodo).is_some_and(|n| n.agrega(tid)));
        let rts = self.rts.is_some_and(|u| envio.datos.len() > usize::from(u)) || envio.tasas.first().is_some_and(|t| t.rts);
        let cts = !rts && envio.tasas.first().is_some_and(|t| t.cts);
        let cuadro = Cuadro { envio, vap, nodo, clave, agregada, rts, cts };
        let mut t = self.t.tomar();
        let punto = match envio.acceso {
            Acceso::Fondo => t.extremos.bk,
            Acceso::Normal => t.extremos.be,
            Acceso::Video => t.extremos.vi,
            Acceso::Voz => t.extremos.vo,
        };
        let gestion = t.extremos.gestion;
        self.envios.mandar(&mut t, &cuadro, punto, gestion)
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if interfaz.multienlace {
            return Err(Fallo::no_soportado("varios enlaces"));
        }
        if let Some(i) = self.interfaces.iter().position(|p| p.interfaz.id == interfaz.id) {
            let p = self.interfaces.remove(i);
            self.quitar_vap(&p);
        }
        if self.interfaces.len() >= INTERFACES {
            return Err(Fallo::nuevo(Causa::Lleno, "el firmware admite dos interfaces"));
        }
        let vap = (0..INTERFACES as u8).find(|v| self.interfaces.iter().all(|p| p.vap != *v)).unwrap_or(0);
        let nodo = self
            .nodos
            .ocupar(Nodo::propio(interfaz.id, interfaz.mac))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan nodos en el firmware"))?;
        if let Err(f) = self.poner_vap(interfaz, vap, nodo) {
            self.nodos.liberar(nodo);
            return Err(f);
        }
        self.interfaces.push(Puesta { interfaz: *interfaz, vap, nodo });
        self.aplicar_modo();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        for estacion in self.nodos.de_interfaz(id) {
            self.sacar_estacion(estacion);
        }
        self.llaves.quitar_de_interfaz(&mut self.ah, id);
        if self.balizas.activa().is_some_and(|b| b.interfaz == id) {
            self.balizas.fijar(None);
            self.ah.parar_balizas();
        }
        if let Some(i) = self.interfaces.iter().position(|p| p.interfaz.id == id) {
            let p = self.interfaces.remove(i);
            self.quitar_vap(&p);
        }
        self.ligadas.retain(|l| l.0 != id);
        if self.interfaces.iter().all(|p| p.interfaz.modo != Modo::Estacion) {
            self.bssid = [0; 6];
            self.aid = 0;
        }
        self.aplicar_modo();
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        let c = CanalAth::de(canal)?;
        match self.contextos.iter_mut().find(|x| x.0 == id) {
            Some(x) => x.1 = c,
            None => self.contextos.push((id, c)),
        }
        self.seguir_contexto()
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|x| x.0 != id);
        self.ligadas.retain(|l| l.1 != id);
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        self.ligadas.retain(|l| l.0 != interfaz);
        if let Some(c) = contexto {
            if !self.contextos.iter().any(|x| x.0 == c) {
                return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un contexto {}", c)));
            }
            self.ligadas.push((interfaz, c));
        }
        self.seguir_contexto()
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.region = Some(region.clone());
        self.aplicar_potencia();
        Ok(())
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.potencia_pedida = Some(dbm);
        self.aplicar_potencia();
        Ok(())
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        let (tx, rx) = (tx & self.cadenas.0, rx & self.cadenas.1);
        if tx == 0 || rx == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "la tarjeta no tiene esas antenas"));
        }
        self.ah.caps.tx = tx;
        self.ah.caps.rx = rx;
        match self.ah.canal {
            Some(c) if self.encendida => self.sintonizar(c),
            _ => Ok(()),
        }
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar al enviar"));
        }
        self.rts = rts;
        Ok(())
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        self.encendida.then(|| self.ah.tsf())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        self.buscando = si;
        self.aplicar_filtro();
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        let es_estacion = self.interfaces.iter().any(|p| p.interfaz.id == interfaz && p.interfaz.modo == Modo::Estacion);
        if es_estacion && cambios & (cambio::BSSID | cambio::ASOCIADO) != 0 {
            self.bssid = enlace.bssid;
            self.aid = if enlace.asociado { enlace.aid } else { 0 };
            self.aplicar_modo();
        }
        if cambios & cambio::ERP != 0 {
            self.ah.ranura = if enlace.ranura_corta { 9 } else { 20 };
            if self.encendida {
                self.ah.ajustar_tiempos();
            }
        }
        if cambios & cambio::EDCA != 0 {
            for (q, e) in enlace.edca.iter().enumerate() {
                let p = ParametrosCola { aifs: e.aifsn, cwmin: e.cw_min, cwmax: e.cw_max, txop_us: u32::from(e.txop) * 32 };
                self.colas_edca[q] = Some(p);
                if self.encendida {
                    self.ah.fijar_cola(q as u32, p);
                }
            }
        }
        if cambios & cambio::POTENCIA != 0 && enlace.potencia > 0 {
            self.potencia_pedida = Some(enlace.potencia);
            self.aplicar_potencia();
        }
        Ok(())
    }

    fn estacion(&mut self, estacion: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        if !self.interfaces.iter().any(|p| p.interfaz.id == estacion.interfaz) {
            return Err(Fallo::nuevo(Causa::Argumento, "la estación es de una interfaz que no está"));
        }
        match self.nodos.de_estacion(estacion.id) {
            Some(indice) => {
                if let Some(nodo) = self.nodos.ver_mut(indice) {
                    nodo.actualizar(estacion);
                }
                self.poner_tasas(indice);
            }
            None => {
                let mut nodo = Nodo::propio(estacion.interfaz, estacion.mac);
                nodo.estacion = Some(estacion.id);
                nodo.actualizar(estacion);
                let indice = self
                    .nodos
                    .ocupar(nodo)
                    .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan nodos en el firmware"))?;
                self.poner_nodo(indice);
            }
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.sacar_estacion(id);
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        let p = self
            .interfaces
            .iter()
            .find(|p| p.interfaz.id == clave.interfaz)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave es de una interfaz que no está"))?;
        let (modo, propia) = (p.interfaz.modo, p.interfaz.mac);
        let otra = clave.estacion.and_then(|id| {
            let i = self.nodos.de_estacion(id)?;
            self.nodos.ver(i).map(|n| n.mac)
        });
        let uso = self.llaves.poner(&mut self.ah, clave, modo, propia, otra)?;
        self.ah.r.comprobar()?;
        Ok(uso)
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.llaves.quitar(&mut self.ah, interfaz, estacion, indice);
        self.ah.r.comprobar()
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        if tid >= 8 {
            return Err(Fallo::nuevo(Causa::Argumento, "ese TID no se agrega"));
        }
        let indice = self
            .nodos
            .de_estacion(estacion)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una estación {}", estacion)))?;
        let Some(nodo) = self.nodos.ver_mut(indice) else { return Ok(0) };
        let avisar = match que {
            AccionBa::PrepararEnvio => (!nodo.avisado(tid)).then_some(true),
            AccionBa::Enviar { .. } => {
                let avisar = !nodo.avisado(tid);
                nodo.fijar_agregado(tid, true);
                avisar.then_some(true)
            }
            AccionBa::DejarDeEnviar => {
                nodo.fijar_agregado(tid, false);
                Some(false)
            }
            _ => None,
        };
        if let Some(si) = avisar {
            nodo.fijar_avisado(tid, si);
            self.t
                .tomar()
                .wmi(orden::AGREGAR, &[indice, tid, u8::from(si), 0])
                .con("decirle al firmware que agregue")?;
        }
        Ok(0)
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let i = self.nodos.de_estacion(estacion)?;
        let n = self.nodos.ver(i)?;
        Some(MedidasEstacion {
            senal: n.senal,
            tasa_tx: n.tasa_tx,
            tasa_rx: n.tasa_rx,
            tx_reintentos: 0,
            tx_fallidas: n.fallidas,
            sin_actividad_ms: n.oida.transcurrido().como_ms().min(u64::from(u32::MAX)) as u32,
        })
    }

    fn vaciar(&mut self, _interfaz: u8, tirar: bool) {
        if !self.encendida {
            return;
        }
        if tirar {
            self.ordenar(orden::VACIAR_COLAS, &[]);
            self.envios.tirar();
            return;
        }
        let desde = Instante::ahora();
        let mut n = Novedades::default();
        while !self.envios.quieto() && desde.transcurrido().como_ms() < 200 && !self.se_fue() {
            {
                let mut t = self.t.tomar();
                t.atender_tx();
                t.atender_reg();
            }
            self.avisos_del_firmware(&mut n);
            controlador::espera::pausa_us(200);
        }
    }

    fn fijar_baliza(&mut self, _interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        if !self.balizas.fijar(baliza) || !self.encendida {
            return Ok(());
        }
        // Los relojes de baliza y su causa se ponen con el chip recién reiniciado.
        if baliza.is_none() {
            self.ah.parar_balizas();
        }
        match self.ah.canal {
            Some(c) => self.sintonizar(c),
            None => Ok(()),
        }
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.balizas.tim(aid, hay);
        Ok(())
    }

    fn cambiar_canal(&mut self, interfaz: u8, _enlace: u8, _canal: &Canal, cuenta: u8, _callar: bool) -> Result<(), Fallo> {
        if self.balizas.activa().is_some_and(|b| b.interfaz == interfaz) {
            self.balizas.contar_cambio(cuenta);
            return Ok(());
        }
        Err(Fallo::no_soportado("seguir por su cuenta un cambio de canal"))
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = *filtro;
        self.aplicar_filtro();
        self.ah.r.comprobar()
    }

    fn contadores(&self) -> Contadores {
        let t = self.t.tomar();
        Contadores {
            tx_tramas: self.envios.tramas,
            tx_bytes: self.envios.bytes,
            otros: alloc::vec![
                (String::from("errores de USB"), t.errores_usb),
                (String::from("envíos sin respuesta"), self.envios.sin_respuesta),
            ],
            ..self.contadores.clone()
        }
    }

    fn interruptor(&mut self) -> Interruptor {
        if self.se_fue() {
            return Interruptor::default();
        }
        if !self.encendida && self.ah.despertar().is_err() {
            return Interruptor::default();
        }
        let apagada = self.ah.radio_apagada() == Some(true);
        if !self.encendida {
            self.ah.dormir(false);
        }
        Interruptor { apagada }
    }
}
