//! Módulo de los Atheros 802.11n por PCI y PCIe: AR5416, AR9160, AR9280,
//! AR9285, AR9287, AR9380, AR9485, AR9580, AR9462 y QCA9565. El chip lo maneja
//! `atheros-hal`; aquí están las tramas y lo que pide el servicio. Fuentes: I-096.

#![no_std]
#![no_main]

extern crate alloc;

mod baliza;
mod envio;
mod recepcion;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use atheros_hal::acceso::{Pci, Regs};
use atheros_hal::ath9::comun::{self, Llaves, Pedido};
use atheros_hal::ath9::desc::{self, Recibida};
use atheros_hal::ath9::mac::ParametrosCola;
use atheros_hal::ath9::{Ath9, ModoMac};
use atheros_hal::canal::CanalAth;
use atheros_hal::radar::{Detector, Pulso, PulsoCrudo, pulsos_ath9};
use atheros_hal::trama as ieee;
use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete, modo_espera, senales};
use biblioteca::manija::Temporizador;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::wifi::{
    AccionBa, Baliza, Canal, Capacidades, Cifrado, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx,
    Estacion, EstadoEstacion, Evento, Filtro, Formato, Interfaz, Interruptor, Mac, MedidasEstacion, Modo, Novedades,
    Region, Tasa, Trama, UsoClave, Wifi, cambio, limite, recibida,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};

use baliza::Balizas;
use envio::{Destino, Envios, Medio, Resultado};
use recepcion::Recepcion;

const ATHEROS: u16 = 0x168c;

controlador::modulo! {
    nombre: "ctl-wifi-ath9k",
    familia: Wifi,
    reglas: &[
        Regla::pci(ATHEROS, 0x0023), // AR5416 PCI
        Regla::pci(ATHEROS, 0x0024), // AR5416 PCIe
        Regla::pci(ATHEROS, 0x0027), // AR9160
        Regla::pci(ATHEROS, 0x0029), // AR9280 PCI
        Regla::pci(ATHEROS, 0x002a), // AR9280 PCIe
        Regla::pci(ATHEROS, 0x002b), // AR9285
        Regla::pci(ATHEROS, 0x002c), // AR2427
        Regla::pci(ATHEROS, 0x002d), // AR9227
        Regla::pci(ATHEROS, 0x002e), // AR9287
        Regla::pci(ATHEROS, 0x0030), // AR9380
        Regla::pci(ATHEROS, 0x0032), // AR9485
        Regla::pci(ATHEROS, 0x0033), // AR9580
        Regla::pci(ATHEROS, 0x0034), // AR9462
        Regla::pci(ATHEROS, 0x0036), // QCA9565
        Regla::pci(ATHEROS, 0x0037), // AR1111 / AR9485
    ],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_IRQ: u32 = 0;
const AVISO_RELOJ: u32 = 1;
/// Cada cuánto se calibra, se vigila el chip y se miran los plazos.
const PASO_MS: u64 = 100;
/// Vueltas de una interrupción antes de dejar paso.
const VUELTAS: u32 = 8;

/// El error físico con que llegan los pulsos de radar.
const FISICO_RADAR: u8 = 5;
const FISICO_RADAR_EXTENSION: u8 = 36;

struct DeEstacion {
    id: u16,
    interfaz: u8,
    mac: Mac,
    senal: i8,
    tasa_tx: Option<Tasa>,
    tasa_rx: Option<Tasa>,
    reintentos: u64,
    fallidas: u64,
    oida: Instante,
}

struct Modulo {
    ah: Ath9,
    aparato: Aparato,
    irq: Vectores,
    avisos: Avisos,
    reloj: Temporizador,
    diario: Diario,
    caps: Capacidades,
    fabrica: Mac,
    /// Las cadenas que tiene la tarjeta, aunque se usen menos.
    cadenas: (u8, u8),

    tx: Envios,
    rx: Recepcion,
    balizas: Balizas,
    llaves: Llaves,

    interfaces: Vec<Interfaz>,
    contextos: Vec<(u8, CanalAth)>,
    /// (interfaz, contexto) que está usando.
    ligadas: Vec<(u8, u8)>,
    estaciones: Vec<DeEstacion>,
    bssid: Mac,
    aid: u16,
    /// Tiempo de cada categoría, en microsegundos (0: sin tope).
    txop_us: [u32; 4],
    colas_edca: [Option<ParametrosCola>; 4],
    filtro: Filtro,
    buscando: bool,
    region: Option<Region>,
    potencia_pedida: Option<i8>,
    rts: Option<u16>,
    detector: Option<Detector>,
    /// Escucha previa de radares: hasta cuándo y en qué canal.
    escucha_radar: Option<(Instante, u16)>,
    eventos: Vec<Evento>,
    contadores: Contadores,
    ampdu: u32,
    encendida: bool,
    ausente: bool,
    /// El canal en que estaba al suspender, para volver a él.
    dormida_en: Option<CanalAth>,
    ultimo_problema: Option<String>,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let ids = aparato.config_leer(0, 4).map_err(|e| Fallo::sistema("leer los identificadores del aparato", e))?;
    let devid = (ids >> 16) as u16;
    let registros = Registros::bar(&aparato, 0, 0x1_0000)?;
    // El reintento del bus estorba al estado C3 del procesador (registro 0x41).
    if let Ok(v) = aparato.config_leer(0x40, 4)
        && v & 0xff00 != 0
    {
        aparato.config_escribir(0x40, 4, v & !0xff00).con("apagar el reintento del bus")?;
    }
    aparato.bus_maestro(true).con("ConfigBusMaestro")?;
    let mut ah = Ath9::nuevo(Regs::nuevo(Box::new(Pci(registros))), false, devid)?;
    ah.configurar_pcie();
    let ar9003 = ah.v.es_9003();
    let dma = Dma::nuevo(&aparato, 32)?;
    let tx = Envios::nuevo(&dma, ar9003)?;
    let rx = Recepcion::nueva(&dma, ar9003)?;
    let balizas = Balizas::nuevas(&dma)?;
    // La línea INTx, como el manejo de referencia: el chip la confirma entera.
    let irq = Vectores::pedir_de(&aparato, &avisos, AVISO_IRQ, 1, 1, &[ModoInterrupcion::Linea])?;
    let reloj = Temporizador::crear().map_err(|e| Fallo::sistema("crear el temporizador", e))?;
    let mut caps = comun::capacidades(&ah);
    caps.intentos_tasa = 4;
    caps.ventana_rx = 64;
    caps.ventana_tx = 64;
    caps.radar_ancho_max = Some(controlador::familias::wifi::Ancho::M40);
    for n in core::mem::take(&mut ah.notas) {
        diario.avisar(n);
    }
    diario.anotar(format!("{}, MAC {:02x?}", ah.nombre(), ah.mac));
    // La radio queda apagada hasta que el servicio la encienda.
    ah.apagar();
    let fabrica = ah.mac;
    let cadenas = (ah.caps.tx, ah.caps.rx);
    Ok(Box::new(Modulo {
        ah,
        aparato,
        irq,
        avisos,
        reloj,
        diario,
        caps,
        fabrica,
        cadenas,
        tx,
        rx,
        balizas,
        llaves: Llaves::default(),
        interfaces: Vec::new(),
        contextos: Vec::new(),
        ligadas: Vec::new(),
        estaciones: Vec::new(),
        bssid: [0; 6],
        aid: 0,
        txop_us: [0; 4],
        colas_edca: [None; 4],
        filtro: Filtro::default(),
        buscando: false,
        region: None,
        potencia_pedida: None,
        rts: None,
        detector: None,
        escucha_radar: None,
        eventos: Vec::new(),
        contadores: Contadores::default(),
        ampdu: 0,
        encendida: false,
        ausente: false,
        dormida_en: None,
        ultimo_problema: None,
    }))
}

impl Modulo {
    fn problema(&mut self, que: &str, f: Fallo) {
        let texto = format!("{}: {}", que, f.texto);
        // Un fallo que se repite cada vez no debe llenar el diario.
        if self.ultimo_problema.as_ref() != Some(&texto) {
            self.diario.avisar(texto.clone());
            self.ultimo_problema = Some(texto);
        }
    }

    fn pasar_notas(&mut self) {
        for n in core::mem::take(&mut self.ah.notas) {
            self.diario.avisar(n);
        }
    }

    fn medio(&self) -> Medio {
        let c = self.ah.canal;
        Medio { es_5g: c.is_some_and(|c| c.es_5g()), ht40: c.is_some_and(|c| c.es_40()) }
    }

    fn modo_mac(&self) -> ModoMac {
        if self.interfaces.iter().any(|i| i.modo == Modo::PuntoAcceso) {
            ModoMac::PuntoAcceso
        } else if !self.interfaces.is_empty() && self.interfaces.iter().all(|i| i.modo == Modo::Monitor) {
            ModoMac::Monitor
        } else {
            ModoMac::Estacion
        }
    }

    /// Modo, direcciones, BSSID y filtro según las interfaces puestas.
    fn aplicar_modo(&mut self) {
        let propias: Vec<Mac> =
            self.interfaces.iter().filter(|i| i.modo != Modo::Monitor).map(|i| i.mac).collect();
        let principal = self
            .interfaces
            .iter()
            .find(|i| i.modo == Modo::Estacion)
            .map(|i| i.mac)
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
            radar: self.detector.is_some(),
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

    /// Si en este canal hay que seguir oyendo radares.
    fn con_radar(&self, mhz: u16) -> bool {
        self.region.as_ref().is_some_and(|r| r.canales.iter().any(|c| c.mhz == mhz && c.limites & limite::RADAR != 0))
    }

    /// Para envío y recepción, reinicia el chip en `canal` y lo pone todo otra vez.
    fn sintonizar(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.ah.desactivar_interrupciones();
        if self.ah.canal.is_some() {
            // Lo que ya terminó no se vuelve a mandar.
            let mut r = Resultado::default();
            let medio = self.medio();
            self.tx.atender(&mut self.ah, medio, &mut r);
            if !self.ah.abortar_envio() {
                self.diario.anotar("el envío no se detuvo antes del cambio de canal");
            }
            if let Err(f) = self.ah.parar_recepcion() {
                self.problema("parar la recepción", f);
            }
        }
        // La potencia se calcula al reiniciar: el tope va antes.
        self.ah.limite_potencia = comun::limite_de_canal(self.region.as_ref(), canal.mhz, self.potencia_pedida);
        self.ah.radar_region = self.region.as_ref().map_or(0, |r| r.radar);
        let hecho = self.ah.cambiar_canal(canal);
        self.pasar_notas();
        hecho?;
        self.despues_de_reiniciar();
        Ok(())
    }

    fn despues_de_reiniciar(&mut self) {
        self.llaves.reponer(&mut self.ah);
        for (q, p) in self.colas_edca.into_iter().enumerate() {
            if let Some(p) = p {
                self.ah.fijar_cola(q as u32, p);
            }
        }
        self.tx.tras_reiniciar(&mut self.ah);
        self.rx.arrancar(&mut self.ah);
        if let Some(b) = self.balizas.armado.activa() {
            let intervalo = b.intervalo;
            self.ah.iniciar_balizas(intervalo);
        }
        self.aplicar_modo();
        let radar = self.ah.canal.is_some_and(|c| self.con_radar(c.mhz)) || self.escucha_radar.is_some();
        self.detector = if radar { self.region.as_ref().and_then(|r| Detector::nuevo(r.radar)) } else { None };
        if self.detector.is_some() {
            self.ah.detectar_radar(true);
            self.aplicar_filtro();
        }
        self.ah.activar_interrupciones();
        let medio = self.medio();
        self.tx.lanzar(&mut self.ah, medio, self.txop_us);
    }

    fn rearrancar(&mut self, motivo: String) {
        self.diario.avisar(format!("reinicio del chip: {}", motivo));
        let Some(c) = self.ah.canal else { return };
        match self.sintonizar(c) {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => self.problema("reiniciar el chip", f),
        }
    }

    /// El canal del contexto que usa alguna interfaz; el del punto de acceso
    /// manda.
    fn canal_pedido(&self) -> Option<CanalAth> {
        let es_punto =
            |l: &&(u8, u8)| self.interfaces.iter().any(|i| i.id == l.0 && i.modo == Modo::PuntoAcceso);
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

    fn informar(&mut self, r: Resultado, n: &mut Novedades) {
        for e in &r.enviadas {
            if let Some(d) = self.estaciones.iter_mut().find(|d| Some(d.id) == e.estacion) {
                d.tasa_tx = e.tasa.or(d.tasa_tx);
                d.reintentos = d.reintentos.wrapping_add(u64::from(e.intentos.saturating_sub(1)));
                if !e.acusada {
                    d.fallidas = d.fallidas.wrapping_add(1);
                }
            }
        }
        n.enviadas.extend(r.enviadas);
        n.hay_lugar |= r.hay_lugar;
    }

    fn pulso_de_radar(&mut self, datos: &[u8], r: &Recibida, tsf: u64) {
        let Some(c) = self.ah.canal else { return };
        let Some(detector) = &mut self.detector else { return };
        let crudo = PulsoCrudo {
            datos,
            rssi_control: r.rssi_cadena[0],
            rssi_extension: r.rssi_extension[0],
            ts_us: tsf,
            mhz: c.mhz,
            extension: c.extension,
            reloj_rapido: c.es_5g() && self.ah.caps.reloj_rapido,
        };
        let pulsos: [Option<Pulso>; 2] = pulsos_ath9(&crudo);
        for p in pulsos.into_iter().flatten() {
            if detector.pulso(&p) {
                self.diario.avisar(format!("radar en {} MHz", p.mhz));
                self.escucha_radar = None;
                self.eventos.push(Evento::Radar { mhz: c.mhz });
                return;
            }
        }
    }

    /// Las que el chip dejó en los buffers, como las quiere el servicio.
    fn recibir(&mut self, n: &mut Novedades) {
        let llegadas = self.rx.recoger(&mut self.ah);
        if llegadas.is_empty() {
            return;
        }
        let Some(canal) = self.ah.canal else { return };
        let ahora_tsf = self.ah.tsf();
        let ruido = self.ah.ruido();
        for (datos, r) in llegadas {
            // Los 32 bits altos son los de ahora, salvo que haya dado la vuelta.
            let mut tsf = ahora_tsf & !0xffff_ffff | u64::from(r.tsf);
            if tsf > ahora_tsf.saturating_add(0x8000_0000) {
                tsf = tsf.saturating_sub(1 << 32);
            }
            match r.error_fisico {
                Some(FISICO_RADAR | FISICO_RADAR_EXTENSION) => {
                    self.pulso_de_radar(&datos, &r, tsf);
                    continue;
                }
                Some(_) => {
                    self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
                    continue;
                }
                None => {}
            }
            if r.crc_mal && !self.filtro.fcs_mal || r.descifrado_mal && self.modo_mac() != ModoMac::Monitor {
                self.contadores.rx_errores = self.contadores.rx_errores.wrapping_add(1);
                continue;
            }
            if let Some(t) = self.trama(datos, &r, canal, ruido, tsf) {
                self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
                self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(t.datos.len() as u64);
                n.tramas.push(t);
            }
        }
    }

    fn trama(&mut self, mut d: Vec<u8>, r: &Recibida, canal: CanalAth, ruido: i8, tsf: u64) -> Option<Trama> {
        // El chip entrega con el FCS.
        if d.len() < 14 {
            return None;
        }
        d.truncate(d.len() - 4);
        ieee::desacolchar(&mut d);
        let cabecera = ieee::largo_cabecera(&d)?;
        let tipo = ieee::tipo(&d);
        let protegida = d.get(1).is_some_and(|b| b & 0x40 != 0);
        let fragmento = d.get(1).is_some_and(|b| b & 0x04 != 0) || d.get(22).is_some_and(|b| b & 0x0f != 0);
        let direccion = |desde: usize| -> Option<Mac> { d.get(desde..desde + 6).and_then(|m| m.try_into().ok()) };
        let (a1, a2) = (direccion(4)?, direccion(10));

        let estacion = a2.and_then(|a| self.estaciones.iter_mut().find(|e| e.mac == a));
        let mut duenio = r.entrada_clave.filter(|_| !r.sin_clave).and_then(|e| self.llaves.duenio(e));
        let senal = r.rssi.map_or(0, |s| s.saturating_add(ruido));
        let tasa = desc::tasa_de(r);
        let (mut id, mut interfaz) = (None, None);
        if let Some(e) = estacion {
            (id, interfaz) = (Some(e.id), Some(e.interfaz));
            e.oida = Instante::ahora();
            e.tasa_rx = tasa.or(e.tasa_rx);
            if senal != 0 {
                e.senal = if e.senal == 0 { senal } else { ((i16::from(e.senal) * 7 + i16::from(senal)) / 8) as i8 };
                self.ah.ani.rssi_baliza = r.rssi.map_or(self.ah.ani.rssi_baliza, |s| s.max(0) as u8);
            }
        }
        if interfaz.is_none() {
            interfaz = self.interfaces.iter().find(|i| i.mac == a1 && i.modo != Modo::Monitor).map(|i| i.id);
        }
        if self.modo_mac() == ModoMac::Monitor {
            interfaz = self.interfaces.first().map(|i| i.id);
        }

        let mut marcas = 0;
        // Antes de AR9280 las de gestión protegidas llegan sin descifrar.
        if protegida && !r.descifrado_mal && !r.sin_clave && !(tipo == ieee::TIPO_GESTION && !self.ah.v.desde_9280()) {
            // Las de grupo pueden venir sin entrada: vale el índice que traen.
            if duenio.is_none()
                && a1[0] & 1 != 0
                && let (Some(octeto), Some(i)) = (d.get(cabecera + 3), interfaz)
                && let Some((entrada, _)) = self.llaves.para_enviar(i, None, octeto >> 6, false)
            {
                duenio = self.llaves.duenio(entrada);
            }
            if let Some(q) = duenio {
                marcas |= recibida::DESCIFRADA;
                let tkip = self
                    .llaves
                    .para_enviar(q.interfaz, q.estacion, q.indice, q.estacion.is_some())
                    .is_some_and(|k| k.1 == Cifrado::Tkip);
                // En TKIP el chip comprueba y quita el MIC de Michael.
                if tkip && tipo == ieee::TIPO_DATOS && !fragmento && !r.michael_mal {
                    marcas |= recibida::MICHAEL_BIEN;
                }
            }
        }
        if r.michael_mal {
            marcas |= recibida::MICHAEL_MAL;
        }
        if r.crc_mal {
            marcas |= recibida::FCS_MAL;
        }
        if r.agregada {
            marcas |= recibida::EN_AMPDU;
        }
        if self.buscando {
            marcas |= recibida::EN_BUSQUEDA;
        }
        let ampdu = if r.agregada { self.ampdu } else { 0 };
        if r.agregada && !r.quedan_en_agregado {
            self.ampdu = self.ampdu.wrapping_add(1);
        }
        let mut senal_antena = [0i8; 4];
        for (s, c) in senal_antena.iter_mut().zip(r.rssi_cadena) {
            // -128: esa cadena no midió.
            if c != i8::MIN && r.rssi.is_some() {
                *s = c.saturating_add(ruido);
            }
        }
        Some(Trama {
            datos: d,
            formato: Formato::Dot11,
            interfaz,
            enlace: None,
            estacion: id,
            mhz: canal.mhz,
            senal,
            senal_antena,
            ruido,
            tasa,
            marcas,
            pn: None,
            indice_clave: duenio.map(|q| q.indice),
            tid: None,
            tsf,
            ampdu,
        })
    }

    fn mandar_baliza(&mut self) {
        let medio = self.medio();
        let grupos = self.tx.hay_en_cab();
        if self.balizas.mandar(&mut self.ah, grupos, medio.es_5g) {
            let interfaz = self.balizas.armado.activa().map_or(1, |b| b.interfaz);
            self.eventos.push(Evento::CuentaCumplida { interfaz, enlace: 0 });
        }
    }

    fn interrupcion(&mut self, n: &mut Novedades) {
        self.ah.desactivar_interrupciones();
        let mut reiniciar = None;
        for _ in 0..VUELTAS {
            let i = self.ah.leer_interrupciones();
            if !i.hay_algo() {
                break;
            }
            self.contadores.interrupciones = self.contadores.interrupciones.wrapping_add(1);
            if i.fatal() {
                reiniciar = Some(String::from("error del bus"));
                break;
            }
            if i.recibio() || i.recepcion_llena() {
                self.recibir(n);
            }
            if i.recepcion_llena() && !self.ah.v.es_9003() {
                match self.rx.rearrancar(&mut self.ah) {
                    Ok(()) => self.aplicar_filtro(),
                    Err(f) => self.problema("rearrancar la recepción", f),
                }
            }
            if i.envio_sin_datos() {
                self.ah.subir_disparo_tx();
            }
            if i.envio() || i.envio_sin_datos() {
                let mut r = Resultado::default();
                let medio = self.medio();
                self.tx.atender(&mut self.ah, medio, &mut r);
                self.informar(r, n);
            }
            if i.hora_de_baliza() {
                self.mandar_baliza();
            }
            if i.envio_atascado() && !self.ah.vivo() {
                reiniciar = Some(String::from("el envío se colgó"));
                break;
            }
        }
        let medio = self.medio();
        self.tx.lanzar(&mut self.ah, medio, self.txop_us);
        match reiniciar {
            Some(motivo) => self.rearrancar(motivo),
            None => self.ah.activar_interrupciones(),
        }
    }

    fn tic(&mut self, n: &mut Novedades) {
        if let Err(f) = self.ah.mantener() {
            self.problema("calibrar", f);
        }
        self.pasar_notas();
        // Por si una causa se perdió.
        let mut r = Resultado::default();
        let medio = self.medio();
        self.tx.atender(&mut self.ah, medio, &mut r);
        self.informar(r, n);
        self.recibir(n);
        self.tx.lanzar(&mut self.ah, medio, self.txop_us);
        if let Some(motivo) = self.tx.atascado() {
            self.rearrancar(motivo);
        }
        if let Some((hasta, mhz)) = self.escucha_radar
            && hasta.vencido()
        {
            self.escucha_radar = None;
            self.eventos.push(Evento::CanalLibre { mhz });
        }
        self.programar_reloj();
    }

    fn entregar(&mut self, mut n: Novedades) -> Novedades {
        n.eventos.append(&mut self.eventos);
        n
    }

    fn apagar_radio(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        let _ = self.reloj.cancelar();
        self.avisos.cancelar(AVISO_RELOJ);
        self.ah.desactivar_interrupciones();
        self.ah.parar_balizas();
        self.ah.abortar_envio();
        self.tx.tirar();
        if let Err(f) = self.ah.parar_recepcion() {
            self.problema("parar la recepción", f);
        }
        self.ah.apagar();
    }

    fn prender_radio(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.ah.despertar()?;
        if self.ah.radio_apagada() == Some(true) {
            self.ah.dormir(false);
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor de la radio está apagado"));
        }
        self.ah.limite_potencia = comun::limite_de_canal(self.region.as_ref(), canal.mhz, self.potencia_pedida);
        let hecho = self.ah.reiniciar(canal);
        self.pasar_notas();
        hecho?;
        // La caché de claves arranca con basura.
        self.llaves.vaciar(&mut self.ah);
        self.encendida = true;
        self.despues_de_reiniciar();
        self.programar_reloj();
        Ok(())
    }

    fn canal_inicial(&self) -> Result<CanalAth, Fallo> {
        let mhz = if self.ah.caps.g2 { 2412 } else { 5180 };
        let canal = Canal::de_20(mhz).ok_or_else(|| Fallo::no_soportado("el primer canal de la tarjeta"))?;
        CanalAth::de(&canal)
    }

    fn soltar_estaciones(&mut self, interfaz: u8) {
        let suyas: Vec<u16> = self.estaciones.iter().filter(|e| e.interfaz == interfaz).map(|e| e.id).collect();
        for id in suyas {
            self.llaves.quitar_de_estacion(&mut self.ah, id);
            self.tx.tirar_de(id);
        }
        self.estaciones.retain(|e| e.interfaz != interfaz);
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let canal = self.ah.canal.map_or_else(|| String::from("apagada"), |c| format!("{} MHz", c.mhz));
        format!("Atheros {}, {}", self.ah.nombre(), canal)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.encendida && !self.ausente {
            let perdidas = self.tx.tirar();
            let estaba = self.ah.canal;
            self.apagar_radio();
            self.dormida_en = estaba;
            notas.push(format!("radio apagada; {} tramas sin mandar descartadas", perdidas));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        self.aparato.bus_maestro(true).con("ConfigBusMaestro")?;
        if let Some(c) = self.dormida_en.take() {
            let canal = self.canal_pedido().unwrap_or(c);
            self.ah.despertar()?;
            let hecho = self.ah.reiniciar(canal);
            self.pasar_notas();
            hecho?;
            self.llaves.limpiar(&mut self.ah);
            self.encendida = true;
            self.despues_de_reiniciar();
            self.programar_reloj();
            notas.push(format!("radio encendida otra vez en {} MHz", canal.mhz));
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if !self.ausente {
            self.apagar_radio();
            let _ = self.aparato.bus_maestro(false);
        }
    }
}

impl ControladorWifi for Modulo {
    fn chip(&self) -> String {
        self.ah.nombre()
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
        self.interfaces.clear();
        self.contextos.clear();
        self.ligadas.clear();
        self.estaciones.clear();
        self.balizas.armado.fijar(None);
        self.bssid = [0; 6];
        self.aid = 0;
        self.escucha_radar = None;
        self.detector = None;
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        match numero {
            AVISO_IRQ => {
                if self.encendida && !self.ausente {
                    self.interrupcion(&mut n);
                }
                if let Err(f) = self.irq.confirmar(0) {
                    self.problema("confirmar la interrupción", f);
                }
            }
            AVISO_RELOJ => {
                if self.encendida && !self.ausente {
                    self.tic(&mut n);
                }
            }
            _ => {}
        }
        self.entregar(n)
    }

    fn revisar(&mut self) -> Novedades {
        let n = Novedades::default();
        if !self.encendida || self.ausente {
            return self.entregar(n);
        }
        if self.ah.r.leer(atheros_hal::ath9::regs::r::AR_SREV) == u32::MAX {
            self.ausente = true;
            self.encendida = false;
            self.diario.avisar("la tarjeta ya no contesta");
            return self.entregar(n);
        }
        self.ah.revisar_nav();
        if !self.ah.vivo() {
            self.rearrancar(String::from("la banda base o el MAC se colgaron"));
        }
        if self.ah.radio_apagada() == Some(true) {
            self.apagar_radio();
            self.eventos.push(Evento::Interruptor(Interruptor { apagada: true }));
        }
        let medio = self.medio();
        self.tx.lanzar(&mut self.ah, medio, self.txop_us);
        self.entregar(n)
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Dot11 {
            return Err(ErrorTx::NoSoportado);
        }
        let clave = match envio.clave {
            Some((indice, de_pareja)) => Some(
                self.llaves
                    .para_enviar(envio.interfaz, envio.estacion, indice, de_pareja)
                    .ok_or(ErrorTx::Desconocida)?,
            ),
            None => None,
        };
        // Por encima del umbral, todas las series van con RTS.
        let mut envio = *envio;
        let mut tasas = [controlador::familias::wifi::Intento::default(); 4];
        for (t, i) in tasas.iter_mut().zip(envio.tasas) {
            *t = *i;
            t.rts |= self.rts.is_some_and(|u| envio.datos.len() > usize::from(u));
        }
        envio.tasas = &tasas;
        self.tx.transmitir(&envio, clave)?;
        let medio = self.medio();
        self.tx.lanzar(&mut self.ah, medio, self.txop_us);
        Ok(())
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if interfaz.multienlace {
            return Err(Fallo::no_soportado("varios enlaces"));
        }
        self.interfaces.retain(|i| i.id != interfaz.id);
        self.interfaces.push(*interfaz);
        self.aplicar_modo();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.soltar_estaciones(id);
        self.llaves.quitar_de_interfaz(&mut self.ah, id);
        if self.balizas.armado.activa().is_some_and(|b| b.interfaz == id) {
            self.balizas.armado.fijar(None);
            self.ah.parar_balizas();
        }
        self.interfaces.retain(|i| i.id != id);
        self.ligadas.retain(|l| l.0 != id);
        if self.interfaces.iter().all(|i| i.modo != Modo::Estacion) {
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
        self.ah.radar_region = region.radar;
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
            Some(c) => self.sintonizar(c),
            None => Ok(()),
        }
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar al enviar"));
        }
        self.rts = rts;
        Ok(())
    }

    fn buscar_radar(&mut self, _interfaz: u8, canal: &Canal, ms: u32) -> Result<(), Fallo> {
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        let c = CanalAth::de(canal)?;
        if self.region.as_ref().and_then(|r| Detector::nuevo(r.radar)).is_none() {
            return Err(Fallo::no_soportado("buscar radares sin saber la región"));
        }
        self.escucha_radar = Some((Instante::ahora().mas(Duracion::desde_ms(u64::from(ms))), c.mhz));
        self.sintonizar(c)
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        self.encendida.then(|| self.ah.tsf())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        self.buscando = si;
        self.aplicar_filtro();
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        let es_estacion = self.interfaces.iter().any(|i| i.id == interfaz && i.modo == Modo::Estacion);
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
                self.txop_us[q] = p.txop_us;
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
        let enlace = estacion.enlaces.first();
        let direccion = enlace.map_or(estacion.mac, |e| e.mac);
        match self.estaciones.iter_mut().find(|e| e.id == estacion.id) {
            Some(e) => {
                e.mac = direccion;
                e.interfaz = estacion.interfaz;
            }
            None => self.estaciones.push(DeEstacion {
                id: estacion.id,
                interfaz: estacion.interfaz,
                mac: direccion,
                senal: 0,
                tasa_tx: None,
                tasa_rx: None,
                reintentos: 0,
                fallidas: 0,
                oida: Instante::ahora(),
            }),
        }
        let ht = enlace.and_then(|e| e.ht);
        let nuevo = Destino::nuevo(estacion.id, ht.map_or(0, |h| h[2]), ht.is_some_and(|h| h[0] & 1 != 0));
        match self.tx.destinos.iter_mut().find(|d| d.id == estacion.id) {
            // Las sesiones ya acordadas se conservan.
            Some(d) => *d = Destino { sesiones: d.sesiones, ..nuevo },
            None => self.tx.destinos.push(nuevo),
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.llaves.quitar_de_estacion(&mut self.ah, id);
        self.tx.tirar_de(id);
        self.estaciones.retain(|e| e.id != id);
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        if !self.encendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "la radio está apagada"));
        }
        let interfaz = self
            .interfaces
            .iter()
            .find(|i| i.id == clave.interfaz)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave es de una interfaz que no está"))?;
        let (modo, propia) = (interfaz.modo, interfaz.mac);
        let otra = clave.estacion.and_then(|id| self.estaciones.iter().find(|e| e.id == id).map(|e| e.mac));
        self.llaves.poner(&mut self.ah, clave, modo, propia, otra)
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.llaves.quitar(&mut self.ah, interfaz, estacion, indice);
        Ok(())
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        if !self.ah.caps.ht {
            return Err(Fallo::no_soportado("agregar tramas sin 802.11n"));
        }
        // El chip contesta los BlockAck solo; la numeración la lleva el servicio.
        self.tx.agregacion(estacion, tid, que)?;
        Ok(0)
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let e = self.estaciones.iter().find(|e| e.id == estacion)?;
        Some(MedidasEstacion {
            senal: e.senal,
            tasa_tx: e.tasa_tx,
            tasa_rx: e.tasa_rx,
            tx_reintentos: e.reintentos,
            tx_fallidas: e.fallidas,
            sin_actividad_ms: e.oida.transcurrido().como_ms().min(u64::from(u32::MAX)) as u32,
        })
    }

    fn vaciar(&mut self, _interfaz: u8, tirar: bool) {
        if !self.encendida {
            return;
        }
        if tirar {
            self.ah.abortar_envio();
            self.tx.tirar();
            return;
        }
        let limite = Instante::ahora();
        let medio = self.medio();
        while !self.tx.quieto() && limite.transcurrido().como_ms() < 200 {
            let mut r = Resultado::default();
            self.tx.atender(&mut self.ah, medio, &mut r);
            self.tx.lanzar(&mut self.ah, medio, self.txop_us);
            espera::pausa_us(200);
        }
    }

    fn fijar_baliza(&mut self, _interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        let relojes = self.balizas.armado.fijar(baliza);
        if !self.encendida || !relojes {
            return Ok(());
        }
        self.ah.desactivar_interrupciones();
        match baliza {
            Some(b) => {
                self.aplicar_modo();
                self.ah.iniciar_balizas(b.intervalo);
            }
            None => self.ah.parar_balizas(),
        }
        // La causa del aviso de baliza entra o sale de la máscara.
        let canal = self.ah.canal;
        match canal {
            Some(c) => self.sintonizar(c),
            None => {
                self.ah.activar_interrupciones();
                Ok(())
            }
        }
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.balizas.armado.tim(aid, hay);
        Ok(())
    }

    fn cambiar_canal(&mut self, interfaz: u8, _enlace: u8, _canal: &Canal, cuenta: u8, _callar: bool) -> Result<(), Fallo> {
        if self.balizas.armado.activa().is_some_and(|b| b.interfaz == interfaz) {
            self.balizas.armado.contar_cambio(cuenta);
            return Ok(());
        }
        // Como estación, el servicio cambia el contexto cuando toca.
        Err(Fallo::no_soportado("seguir por su cuenta un cambio de canal"))
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = *filtro;
        self.aplicar_filtro();
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        let t = &self.tx.cuentas;
        Contadores {
            tx_tramas: t.tramas,
            tx_bytes: t.bytes,
            tx_errores: t.errores,
            rx_perdidas: self.rx.desbordes,
            otros: alloc::vec![
                (String::from("tx sin acuse"), t.sin_acuse),
                (String::from("tx reintentos"), t.reintentos),
                (String::from("balizas perdidas"), self.balizas.perdidas),
            ],
            ..self.contadores.clone()
        }
    }

    fn interruptor(&mut self) -> Interruptor {
        if self.ausente {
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
