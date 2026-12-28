//! El estado del controlador: encendido, canal, búsqueda (hecha por el
//! equipo), recepción, estados de envío y lo periódico.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Acceso, Baliza, Banda, Canal, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion, Evento, Mac, Modo,
    Novedades, Region, Reparto, TASAS_LEGADAS, Tasa, limite, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::reloj::Reloj;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::tablas::escribir_bytes;
use mediatek_wifi::trama::es_grupo;
use mediatek_wifi::{aire, tasas};

use crate::chip::{Chip, RF2020, RT2860, RT2872, RT3593, RT5592};
use crate::mac;
use crate::radio::{POTENCIA_MAXIMA, Sintonia};
use crate::regs as r;
use crate::siesta::{AVISO_SIESTA, Siesta, Toca};

pub const AVISO_SEGUIR: u32 = 3;
pub const ESTACIONES: u16 = 32;
/// La primera fila de estación: las 32 de antes guardan las claves de grupo.
pub const PRIMERA_FILA: u8 = 33;
/// La fila de «ninguna estación».
pub const SIN_FILA: u8 = 0xff;
const SEGUNDO: i64 = 1_000_000_000;
const MAX_REARRANQUES: u32 = 3;
/// La memoria de la primera baliza y de las tres que no se usan.
const BALIZA_MAXIMA: usize = 0x800;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub mac: Mac,
    pub enlace: Enlace,
    pub contexto: Option<u8>,
    pub baliza: Option<Baliza>,
    pub tim: [u8; 251],
}

pub struct Par {
    pub fila: u8,
    pub datos: Estacion,
    pub senal: i8,
    pub tasa_rx: Option<Tasa>,
    pub tasa_tx: Option<Tasa>,
    pub ultima: i64,
    pub fallidas: u64,
    /// La última secuencia enviada de cada TID.
    pub secuencia: [u16; 8],
    /// Ventana de agregación por TID (0: sin agregar).
    pub ventanas: [u8; 8],
    /// Los TID en que se acordó juntar en A-MSDU al enviarle.
    pub junta: u8,
}

pub struct Ralink {
    pub chip: Chip,
    pub avisos: Avisos,
    pub diario: Diario,
    firmware: Firmware,
    pub mac: Mac,
    pub region: Option<Region>,
    pub encendida: bool,
    pub suspendida: bool,
    pub perdido: Option<String>,
    /// Lo que el MAC descarta al recibir.
    pub filtro: u32,
    pub vifs: Vec<Vif>,
    pub pares: Vec<Par>,
    pub contextos: Vec<(u8, Canal)>,
    /// El canal en el que está la radio y cómo se sintonizó.
    pub canal: Option<(Canal, Sintonia)>,
    pub recorrido: Option<Recorrido>,
    /// Canal retenido: interfaz y hasta cuándo.
    pub permanencia: Option<(u8, i64)>,
    marcas: [Option<(u32, Option<u16>)>; 16],
    siguiente_marca: u8,
    pub eventos: Vec<Evento>,
    pub cuentas: Contadores,
    proximo_ajuste: i64,
    proximo_oscilador: i64,
    rearranques: u32,
    pub siesta: Siesta,
    /// Lo que dijo la última baliza del punto, por aplicar.
    toca: Toca,
    /// La radio estaba encendida al suspender.
    pub al_despertar: bool,
    reloj: Reloj,
}

impl Ralink {
    pub fn nuevo(chip: Chip, avisos: Avisos, diario: Diario, firmware: Firmware) -> Result<Ralink, Fallo> {
        let mac = chip.ee.mac();
        if mac == [0; 6] || es_grupo(&mac) {
            return Err(Fallo::protocolo("la memoria de fábrica no tiene una dirección MAC válida"));
        }
        let siesta = Siesta::nueva(&avisos)?;
        Ok(Ralink {
            siesta,
            toca: Toca::Nada,
            chip,
            avisos,
            diario,
            firmware,
            mac,
            region: None,
            encendida: false,
            suspendida: false,
            perdido: None,
            filtro: r::FILTRO_NORMAL,
            vifs: Vec::new(),
            pares: Vec::new(),
            contextos: Vec::new(),
            canal: None,
            recorrido: None,
            permanencia: None,
            marcas: [None; 16],
            siguiente_marca: 1,
            eventos: Vec::new(),
            cuentas: Contadores::default(),
            proximo_ajuste: 0,
            proximo_oscilador: 0,
            rearranques: 0,
            al_despertar: false,
            reloj: Reloj::nuevo(),
        })
    }

    fn archivo(&self) -> &'static str {
        if self.chip.m.es_usb() {
            "rt2870.bin"
        } else if self.chip.rt == crate::chip::RT3290 {
            "rt3290.bin"
        } else {
            "rt2860.bin"
        }
    }

    pub fn cargar_firmware(&mut self) -> Result<(), Fallo> {
        let archivo = self.archivo();
        let datos = self.firmware.leer(archivo)?;
        self.chip.cargar_firmware(&datos).map_err(|f| f.en(&format!("cargar {}", archivo)))
    }

    /// Largos del TXWI y del RXWI.
    pub fn descriptores(&self) -> (usize, usize) {
        match self.chip.rt {
            RT5592 => (20, 24),
            RT3593 => (16, 20),
            _ => (16, 16),
        }
    }

    /// Firmware, MAC, BBP y radio: ya se puede recibir y enviar.
    pub fn encender_radio(&mut self) -> Result<(), Fallo> {
        self.cargar_firmware()?;
        let (txwi, rxwi) = self.descriptores();
        let mac = self.mac;
        self.chip.encender(&mac, txwi, rxwi)?;
        self.chip.m.escribir(r::RX_FILTER_CFG, self.filtro);
        self.encendida = true;
        let t = ahora();
        self.proximo_ajuste = t.saturating_add(SEGUNDO);
        self.proximo_oscilador = t.saturating_add(10 * SEGUNDO);
        if let Some(f) = Bus::fallo(&*self.chip.m) {
            self.diario.avisar(format!("hubo fallos del bus al encender: {}", f));
        }
        Ok(())
    }

    /// Levanta el chip si dormía entre balizas.
    pub fn despabilar(&mut self) {
        if self.siesta.despertar()
            && self.encendida
            && let Err(f) = self.chip.despertar()
        {
            self.diario.avisar(format!("{}", f));
        }
    }

    /// Si la trama es una baliza del punto al que se está asociado, qué hacer.
    fn mirar_baliza(&mut self, datos: &[u8]) {
        if datos.first() != Some(&0x80) || self.vifs.iter().any(|v| v.modo == Modo::Monitor) {
            return;
        }
        let Some(v) = self.vifs.iter().find(|v| v.modo == Modo::Estacion && v.enlace.asociado) else { return };
        if datos.get(16..22) == Some(&v.enlace.bssid[..]) {
            self.toca = self.siesta.baliza(datos, v.enlace.aid);
        }
    }

    /// Duerme o despierta el chip según la baliza.
    fn hacer_siesta(&mut self) {
        match core::mem::replace(&mut self.toca, Toca::Nada) {
            Toca::Nada => {}
            Toca::Despertar => self.despabilar(),
            Toca::Dormir(n) => {
                if self.recorrido.is_some() || self.permanencia.is_some() {
                    return;
                }
                let intervalo = self.vifs.iter().find(|v| v.modo == Modo::Estacion).map_or(100, |v| v.enlace.intervalo);
                match self.chip.dormir(n) {
                    Ok(()) => self.siesta.duerme(n, intervalo, !self.chip.m.es_usb()),
                    Err(f) => self.diario.avisar(format!("el chip no se durmió: {}", f)),
                }
            }
        }
    }

    pub fn apagar_radio(&mut self) {
        self.despabilar();
        self.siesta.olvidar();
        if self.encendida {
            self.chip.m.escribir(r::BCN_TIME_CFG, 0);
            self.chip.apagar();
        }
        self.encendida = false;
        self.canal = None;
    }

    // --- Canal y regulación -------------------------------------------------------

    fn permitido(&self, mhz: u16) -> Option<(i8, u16)> {
        match &self.region {
            Some(reg) => reg.canales.iter().find(|c| c.mhz == mhz).map(|c| (c.potencia_max, c.limites)),
            None => Some((POTENCIA_MAXIMA, 0)),
        }
    }

    pub fn solo_escuchar(&self, canal: &Canal) -> bool {
        self.permitido(canal.primario).is_none_or(|(_, l)| l & (limite::SOLO_ESCUCHAR | limite::APAGADO) != 0)
    }

    pub fn sintonizar(&mut self, canal: &Canal) -> Result<(), Fallo> {
        if canal.ancho.mhz() > 40 || canal.banda == Banda::G6 {
            return Err(Fallo::no_soportado("un canal de más de 40 MHz o de 6 GHz"));
        }
        let ancho40 = canal.ancho.mhz() == 40;
        let mhz = if ancho40 { canal.centro } else { canal.primario };
        let centro = controlador::familias::wifi::numero_de(mhz).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} MHz no es un canal", mhz)))?;
        let s = Sintonia {
            centro: u16::from(centro),
            ancho40,
            debajo: ancho40 && !canal.secundario_arriba(),
            // El menor de todo lo que ocupa el canal.
            region: canal.de_20_mhz().iter().map(|m| self.permitido(*m).map(|(p, _)| p).unwrap_or(0)).min().unwrap_or(0),
        };
        self.chip.sintonizar(&s)?;
        self.canal = Some((*canal, s));
        Ok(())
    }

    // --- Balizas ------------------------------------------------------------------

    pub fn parar_balizas(&mut self) {
        // Reloj TSF, TBTT y baliza apagados.
        self.chip.m.quitar(r::BCN_TIME_CFG, 0x001f_0000);
    }

    /// Escribe la baliza, con su TIM, en la memoria de balizas del chip.
    pub fn mandar_baliza(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(n) else { return Ok(()) };
        let Some(b) = &v.baliza else { return Ok(()) };
        let intervalo = b.intervalo;
        let t = mediatek_wifi::recorrido::baliza_con_tim(b, &v.tim);
        let cinco = self.canal.is_some_and(|(c, _)| c.banda != Banda::G2);
        let baja = tasas::mas_baja(v.enlace.tasas_basicas, cinco);
        let tasa = Tasa::Legado { x100k: TASAS_LEGADAS.get(baja).copied().unwrap_or(10), preambulo_corto: false };
        let e = mac::Envio {
            fila: SIN_FILA,
            tasa: mac::tasa_de_envio(&tasa, self.chip.tx),
            acuse: false,
            agregacion: None,
            numero: 0,
            txop: mac::TXOP_HT,
            marca_de_tiempo: true,
            numerar: true,
        };
        let (txwi, _) = self.descriptores();
        let mut p = mac::armar(&e, &t, txwi).ok_or_else(|| Fallo::protocolo("la baliza no es una trama 802.11"))?;
        p.resize(p.len().next_multiple_of(4), 0);
        if p.len() > BALIZA_MAXIMA {
            return Err(Fallo::no_soportado("una baliza de más de 2 KiB"));
        }
        // Que no salga a medio escribir.
        self.chip.m.quitar(r::BCN_TIME_CFG, 1 << 20);
        let base = r::HW_BEACON_BASE[0];
        self.chip.m.escribir_bloque(base, &p);
        // La posición en unidades de 64 bytes desde 0x4000.
        self.chip.m.escribir(r::BCN_OFFSET0, (base - 0x4000) / 64);
        self.chip.m.escribir(r::BCN_OFFSET1, 0);
        // Intervalo en 1/16 de TU, TSF de punto de acceso, TBTT y baliza.
        let v = u32::from(intervalo) << 4 | 1 << 16 | 3 << 17 | 1 << 19 | 1 << 20;
        self.chip.m.cambiar(r::BCN_TIME_CFG, 0x001f_ffff, v);
        Ok(())
    }

    /// La dirección que atiende la única interfaz asociable.
    pub fn poner_bssid(&mut self, bssid: &Mac) {
        let d = [bssid[0], bssid[1], bssid[2], bssid[3], bssid[4], bssid[5], 3, 0];
        escribir_bytes(&mut *self.chip.m, r::MAC_BSSID_DW0, &d);
    }

    // --- Capacidades --------------------------------------------------------------

    fn banda(&self, banda: Banda) -> CapacidadesBanda {
        let ht = (self.chip.rf != RF2020).then(|| {
            let mut e = aire::Ht { flujos: self.chip.rx, ancho40: true, ldpc: false, stbc_tx: false, amsdu_larga: false, densidad: 4 }.armar();
            // Con una sola cadena se reciben ráfagas de hasta 32 KiB.
            if self.chip.rx == 1 {
                e[2] = e[2] & !3 | 2;
            }
            e
        });
        CapacidadesBanda {
            banda,
            canales: aire::numeros(banda)
                .into_iter()
                .filter(|&n| n <= 14 || crate::eeprom::CANALES_5G.contains(&u16::from(n)) && banda == Banda::G5)
                .filter_map(|n| controlador::familias::wifi::mhz_de(banda, n))
                .map(|mhz| controlador::familias::wifi::CanalChip {
                    mhz,
                    potencia_max: POTENCIA_MAXIMA,
                    limites: if mhz == 2484 { limite::SIN_40_ABAJO | limite::SIN_40_ARRIBA } else { 0 },
                })
                .collect(),
            tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 },
            ht,
            vht: None,
            he: None,
            he_6ghz: None,
            eht: None,
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        let mut bandas = alloc::vec![self.banda(Banda::G2)];
        if self.chip.dos_bandas() {
            bandas.push(self.banda(Banda::G5));
        }
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: 0,
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR,
            bandas,
            cifrados: alloc::vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 1, total: 1, canales: 1 }],
            antenas_tx: self.chip.tx,
            antenas_rx: self.chip.rx,
            nombres_por_busqueda: 4,
            extra_busqueda: 300,
            ventana_rx: 64,
            ventana_tx: 64,
            intentos_tasa: 1,
            mtu_maximo: 2304,
            max_estaciones: ESTACIONES,
            ..Capacidades::default()
        }
    }

    // --- Búsqueda -----------------------------------------------------------------

    /// El siguiente canal de la búsqueda, o su fin.
    pub fn seguir_recorrido(&mut self) {
        let Some(mut rec) = self.recorrido.take() else { return };
        let Some((mhz, sondable)) = rec.canales.pop_front() else {
            self.terminar_recorrido(rec.que.interfaz, false);
            return;
        };
        let cabe = |c: &Canal| c.banda == Banda::G2 || (c.banda == Banda::G5 && self.chip.dos_bandas());
        let Some(canal) = Canal::de_20(mhz).filter(cabe) else {
            self.recorrido = Some(rec);
            self.avisarse();
            return;
        };
        if let Err(f) = self.sintonizar(&canal) {
            self.diario.avisar(format!("buscar en {} MHz: {}", mhz, f));
        }
        let activa = sondable && !rec.que.nombres.is_empty() && !self.solo_escuchar(&canal);
        if activa {
            let banda = self.banda(canal.banda);
            let base = if canal.banda == Banda::G2 { 0 } else { 4 };
            let tasa = Tasa::Legado { x100k: TASAS_LEGADAS[base], preambulo_corto: false };
            let (txwi, _) = self.descriptores();
            for nombre in rec.que.nombres.clone().iter().take(4) {
                let t = rec.sonda(self.mac, nombre, &banda);
                let e = mac::Envio {
                    fila: SIN_FILA,
                    tasa: mac::tasa_de_envio(&tasa, self.chip.tx),
                    acuse: false,
                    agregacion: None,
                    numero: 0,
                    txop: mac::TXOP_ESPERAR,
                    marca_de_tiempo: false,
                    numerar: false,
                };
                if let Some(p) = mac::armar(&e, &t, txwi)
                    && self.chip.m.transmitir(&p, Acceso::Voz, false).is_err()
                {
                    self.diario.anotar(format!("no salió una sonda en {} MHz", mhz));
                }
            }
        }
        let ms = if activa { rec.que.activa_ms.max(20) } else { rec.que.pasiva_ms.max(100) };
        rec.plazo = ahora().saturating_add(i64::from(ms) * 1_000_000);
        self.recorrido = Some(rec);
        self.programar_reloj();
    }

    pub fn terminar_recorrido(&mut self, interfaz: u8, cancelada: bool) {
        self.recorrido = None;
        self.volver_al_canal();
        self.eventos.push(Evento::FinBusqueda { interfaz, cancelada });
    }

    /// Vuelve al canal de la primera interfaz que tenga uno.
    pub fn volver_al_canal(&mut self) {
        let canal = self.vifs.iter().find_map(|v| v.contexto.and_then(|c| self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)));
        if let Some(c) = canal
            && let Err(f) = self.sintonizar(&c)
        {
            self.diario.avisar(format!("volver al canal: {}", f));
        }
    }

    // --- Lo que llega y lo que salió ----------------------------------------------

    /// El número de estado (1 a 15) con que volverá la marca; 0: no se pide.
    pub fn marcar(&mut self, marca: u32, estacion: Option<u16>) -> u8 {
        if marca == 0 {
            return 0;
        }
        let n = self.siguiente_marca;
        self.siguiente_marca = if n >= 15 { 1 } else { n + 1 };
        if let Some(m) = self.marcas.get_mut(usize::from(n)) {
            *m = Some((marca, estacion));
        }
        n
    }

    fn recibir(&mut self, d: &[u8], marcas_rxd: u32, n: &mut Novedades) {
        let (_, rxwi) = self.descriptores();
        let (correccion, lna) = match &self.canal {
            Some((_, s)) => (self.chip.ee.correccion_rssi(s.centro > 14), self.chip.ee.lna(s.centro)),
            None => ([0; 3], 0),
        };
        let Some(mut x) = mac::leer(d, marcas_rxd, rxwi, correccion, lna) else {
            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(1);
            return;
        };
        self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
        self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(x.trama.datos.len() as u64);
        if let Some((c, _)) = &self.canal {
            x.trama.mhz = c.primario;
        }
        if self.recorrido.is_some() {
            x.trama.marcas |= recibida::EN_BUSQUEDA;
        }
        self.mirar_baliza(&x.trama.datos);
        let direcciones = mediatek_wifi::trama::Cabecera::de(&x.trama.datos).map(|c| (c.direccion1(), c.direccion2()));
        let par = self.pares.iter_mut().find(|p| p.fila == x.fila || direcciones.is_some_and(|(_, de)| de == p.datos.mac));
        if let Some(p) = par {
            x.trama.estacion = Some(p.datos.id);
            x.trama.interfaz = Some(p.datos.interfaz);
            p.ultima = ahora();
            p.senal = if p.senal == 0 { x.trama.senal } else { ((i16::from(p.senal) * 7 + i16::from(x.trama.senal)) / 8) as i8 };
            p.tasa_rx = x.trama.tasa;
        } else if let Some((a, _)) = direcciones {
            x.trama.interfaz = self.vifs.iter().find(|v| v.mac == a).map(|v| v.id);
        }
        if let Some(v) = self.vifs.iter().find(|v| v.modo == Modo::Monitor) {
            x.trama.interfaz = Some(v.id);
        }
        n.tramas.push(x.trama);
    }

    /// Vacía la cola de estados de envío del chip.
    fn estados(&mut self, n: &mut Novedades) {
        for _ in 0..16 {
            if self.marcas.iter().all(Option::is_none) {
                break;
            }
            let Some(e) = mac::leer_estado(&mut *self.chip.m) else { break };
            let tasa = Some(mac::tasa_de(e.tasa));
            if let Some(p) = self.pares.iter_mut().find(|p| p.fila == e.fila) {
                p.tasa_tx = tasa;
                if !e.acusada {
                    p.fallidas = p.fallidas.saturating_add(1);
                }
            }
            let Some((marca, estacion)) = self.marcas.get_mut(usize::from(e.numero)).and_then(Option::take) else { continue };
            n.enviadas.push(Enviada { marca, estacion, acusada: e.acusada, tasa, intentos: 1, tramas: 1, acusadas: u16::from(e.acusada), ..Enviada::default() });
        }
    }

    pub fn avisarse(&self) {
        let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
    }

    /// Pide el aviso para lo primero que venza antes de la vigilancia.
    pub fn programar_reloj(&mut self) {
        let proximos = [self.recorrido.as_ref().map(|r| r.plazo), self.permanencia.map(|(_, t)| t)];
        if let Some(t) = proximos.into_iter().flatten().min()
            && !self.reloj.armar(&self.avisos, t)
        {
            self.diario.avisar("el temporizador no se pudo armar: la búsqueda va al paso de la vigilancia");
        }
    }

    pub fn recoger(&mut self, numero: u32) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida || self.perdido.is_some() {
            return n;
        }
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        if self.siesta.vencida(numero == AVISO_SIESTA) {
            self.despabilar();
        }
        if self.encendida {
            let llegada = self.chip.m.recoger(numero);
            for (d, marcas) in &llegada.tramas {
                self.recibir(d, *marcas, &mut n);
            }
            n.hay_lugar = llegada.hay_lugar;
            self.estados(&mut n);
            self.hacer_siesta();
            if llegada.quedan || self.chip.m.hay_pendientes() {
                self.avisarse();
            }
        }
        self.vigilar();
        self.programar_reloj();
        n.eventos = core::mem::take(&mut self.eventos);
        n
    }

    /// Lo que vence con el tiempo.
    fn vigilar(&mut self) {
        if !self.encendida {
            return;
        }
        let t = ahora();
        if self.recorrido.as_ref().is_some_and(|x| t >= x.plazo) {
            self.seguir_recorrido();
        }
        if let Some((interfaz, hasta)) = self.permanencia
            && t >= hasta
        {
            self.permanencia = None;
            self.volver_al_canal();
            self.eventos.push(Evento::FinProteccion { interfaz });
        }
        if t >= self.proximo_ajuste {
            self.proximo_ajuste = t.saturating_add(SEGUNDO);
            if !self.chip.m.presente() {
                self.perdido = Some(String::from("el adaptador ya no está"));
                return;
            }
            // Dormido no se le pregunta ni se le calibra.
            if self.siesta.dormido() {
                return;
            }
            let csr0 = if self.chip.rt == crate::chip::RT3290 && !self.chip.m.es_usb() { r::MAC_CSR0_3290 } else { r::MAC_CSR0 };
            if matches!(self.chip.m.leer(csr0), 0 | u32::MAX) {
                self.rearrancar(String::from("el MAC dejó de contestar"));
                return;
            }
            if self.recorrido.is_none()
                && let Some((_, s)) = self.canal
            {
                let senal = self.pares.iter().map(|p| p.senal).find(|s| *s != 0);
                if let Some(senal) = senal {
                    self.chip.ajustar_agc(&s, Some(senal));
                }
                if t >= self.proximo_oscilador {
                    self.proximo_oscilador = t.saturating_add(10 * SEGUNDO);
                    self.chip.calibrar_vco(&s);
                }
            }
        }
    }

    pub fn olvidar(&mut self) {
        self.siesta.olvidar();
        self.toca = Toca::Nada;
        self.vifs.clear();
        self.pares.clear();
        self.contextos.clear();
        self.canal = None;
        self.recorrido = None;
        self.permanencia = None;
        self.marcas = [None; 16];
        self.filtro = r::FILTRO_NORMAL;
        self.encendida = false;
    }

    fn rearrancar(&mut self, motivo: String) {
        let resumen = self.chip.m.resumen();
        self.diario.avisar(format!("{}; {}. Se reinicia el chip.", motivo, resumen));
        // El servicio no vuelve a encender tras un rearranque: se hace aquí.
        self.chip.m.detener_datos();
        self.olvidar();
        self.rearranques = self.rearranques.saturating_add(1);
        if self.rearranques > MAX_REARRANQUES {
            self.perdido = Some(format!("el chip se cayó {} veces; la última: {}", self.rearranques, motivo));
            return;
        }
        match self.encender_radio() {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => {
                self.diario.avisar(format!("no volvió a arrancar: {}", f));
                self.perdido = Some(format!("{}", f));
            }
        }
    }

    /// El largo de AMPDU que admiten todas las estaciones puestas.
    pub fn ajustar_largo_de_ampdu(&mut self) {
        let tope = if self.chip.m.es_usb() { 3 } else if matches!(self.chip.rt, RT2860 | RT2872) { 2 } else { 1 };
        let factor = self.pares.iter().filter_map(|p| p.datos.enlaces.first().and_then(|e| e.ht)).map(|h| u32::from(h[2] & 3)).min().unwrap_or(tope);
        self.chip.m.cambiar(r::MAX_LEN_CFG, 0x3000, factor.min(tope) << 12);
    }
}

impl Drop for Ralink {
    fn drop(&mut self) {
        self.apagar_radio();
    }
}
