//! El estado del controlador: arranque, búsqueda (hecha por el equipo),
//! recepción, estados de envío y lo periódico.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Banda, Canal, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion, Evento, Mac, Modo,
    Novedades, Region, Reparto, TASAS_LEGADAS, Tasa, limite, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::reloj::Reloj;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::tablas::{MEDIATEK, direccion};
use mediatek_wifi::trama::{Cabecera, es_grupo, gestion};
use mediatek_wifi::aire;

use crate::bus::{INFO_80211, INFO_EDCA, INFO_SIN_IV, Llave};
use crate::eeprom::Fabrica;
use crate::mac;
use crate::phy::Fisica;
use crate::regs as r;
use crate::tablas;

pub const AVISO_SEGUIR: u32 = 3;
pub const ESTACIONES: u16 = 8;
const FIRMWARE: &str = "mediatek/mt7601u.bin";
/// No entregar FCS mala, errores de PHY, otras redes ni tramas de control.
pub const FILTRO: u32 = 0x0001_7f97;
/// La fila de grupo de la única interfaz asociable.
pub const FILA_DE_GRUPO: u8 = 126;
const SEGUNDO: i64 = 1_000_000_000;
const MAX_REARRANQUES: u32 = 3;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub enlace: Enlace,
    pub contexto: Option<u8>,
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

pub struct Chip {
    pub m: Llave,
    pub avisos: Avisos,
    pub diario: Diario,
    firmware: Firmware,
    pub ee: Fabrica,
    pub f: Fisica,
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
    /// El canal en el que está la radio.
    pub canal: Option<Canal>,
    pub recorrido: Option<Recorrido>,
    /// Canal retenido: interfaz y hasta cuándo.
    pub permanencia: Option<(u8, i64)>,
    marcas: [Option<(u32, Option<u16>)>; 16],
    siguiente_marca: u8,
    pub eventos: Vec<Evento>,
    pub cuentas: Contadores,
    proximo_ajuste: i64,
    proxima_calibracion: i64,
    proximo_cristal: i64,
    /// Desvío y modulación de la última baliza de la red propia.
    desvio: Option<(i8, u8)>,
    rearranques: u32,
    reloj: Reloj,
}

impl Chip {
    pub fn nuevo(m: Llave, avisos: Avisos, diario: Diario, firmware: Firmware) -> Chip {
        Chip {
            m,
            avisos,
            diario,
            firmware,
            ee: Fabrica::default(),
            f: Fisica::default(),
            mac: [0; 6],
            region: None,
            encendida: false,
            suspendida: false,
            perdido: None,
            filtro: FILTRO,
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
            proxima_calibracion: 0,
            proximo_cristal: 0,
            desvio: None,
            rearranques: 0,
            reloj: Reloj::nuevo(),
        }
    }

    fn esperar_mac(&mut self) -> Result<(), Fallo> {
        let m = &mut self.m;
        if controlador::espera::hasta(3_000_000, || !matches!(m.leer(r::MAC_CSR0), 0 | u32::MAX)) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::PlazoVencido, "el MAC no responde"))
        }
    }

    /// Enciende o apaga el bloque Wi-Fi del chip.
    fn energia(&mut self, si: bool) {
        let mut v = self.m.leer(r::WLAN_FUN_CTRL);
        self.m.escribir(r::WLAN_FUN_CTRL, v);
        controlador::espera::pausa_us(20);
        if si {
            v |= r::WLAN_FUN_CTRL_WLAN_EN | r::WLAN_FUN_CTRL_WLAN_CLK_EN;
        } else {
            // El reloj se queda: sin él el aparato deja de contestar bien.
            v &= !r::WLAN_FUN_CTRL_WLAN_EN;
        }
        self.m.escribir(r::WLAN_FUN_CTRL, v);
        controlador::espera::pausa_us(20);
        if si && !hubo(&mut self.m, 4000, r::CMB_CTRL, r::CMB_CTRL_XTAL_RDY | r::CMB_CTRL_PLL_LD, r::CMB_CTRL_XTAL_RDY | r::CMB_CTRL_PLL_LD) {
            self.diario.avisar("el cristal o el PLL no dieron señal de listos");
        }
    }

    fn contadores_del_chip(&mut self) {
        for registro in [r::RX_STA_CNT0, r::RX_STA_CNT1, r::RX_STA_CNT2, r::TX_STA_CNT0, r::TX_STA_CNT1, r::TX_STA_CNT2] {
            let _ = self.m.leer(registro);
        }
    }

    /// Arranque completo: energía, firmware, MAC, BBP y radio.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let version = self.m.leer(r::ASIC_VERSION);
        if version >> 16 != 0x7601 {
            return Err(Fallo::no_soportado(&format!("el chip con versión {:#010x} (se esperaba un MT7601U)", version)));
        }
        self.diario.anotar(format!("MT7601U versión {:#010x}", version));
        let firmware = self.firmware.leer(FIRMWARE)?;
        self.m.detener();
        self.energia(true);
        self.esperar_mac()?;
        self.m.cargar(&firmware).map_err(|f| f.en("cargar el firmware"))?;
        let ocupado = r::WPDMA_GLO_CFG_TX_DMA_BUSY | r::WPDMA_GLO_CFG_RX_DMA_BUSY;
        esperar(&mut self.m, "que se calme el DMA", 100_000, r::WPDMA_GLO_CFG, ocupado, 0)?;
        self.esperar_mac()?;
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_RESET_CSR | r::MAC_SYS_CTRL_RESET_BBP);
        self.m.escribir(r::USB_DMA_CFG, 0);
        controlador::espera::pausa_us(1000);
        self.m.escribir(r::MAC_SYS_CTRL, 0);
        // Una trama por transferencia; se vacía lo que hubiera quedado.
        let dma = 0x80 | 28 << 8 | r::USB_DMA_CFG_RX_BULK_EN | r::USB_DMA_CFG_TX_BULK_EN;
        self.m.escribir(r::USB_DMA_CFG, dma);
        self.m.escribir(r::USB_DMA_CFG, dma | r::USB_DMA_CFG_UDMA_RX_WL_DROP);
        self.m.escribir(r::USB_DMA_CFG, dma);
        // La cola de órdenes que se usa.
        self.m.funcion(1, 1)?;
        self.m.abrir_rx();

        for (registro, valor) in tablas::MAC {
            self.m.escribir(registro, valor);
        }
        // 16 balizas de 512 bytes.
        for i in 0..4u32 {
            let base = i * 32;
            let v = base | (base + 8) << 8 | (base + 16) << 16 | (base + 24) << 24;
            self.m.escribir(r::BCN_OFFSET_BASE + i * 4, v);
        }
        self.m.escribir(r::AUX_CLK_CFG, 0);
        esperar(&mut self.m, "que el MAC quede quieto", 100_000, r::MAC_STATUS, r::MAC_STATUS_TX | r::MAC_STATUS_RX, 0)?;
        let listo = (0..20).any(|_| !matches!(self.m.bbp_leer(0), Ok(0 | 0xff) | Err(_)));
        if !listo {
            return Err(Fallo::nuevo(Causa::PlazoVencido, "el BBP no arrancó"));
        }
        self.m.bbp_tabla(&tablas::BBP)?;
        // Tabla de estaciones y claves vacías.
        for i in 0..128u32 {
            self.m.escribir(MEDIATEK.estaciones + i * 8, 0xffff_ffff);
            self.m.escribir(MEDIATEK.estaciones + i * 8 + 4, 0x00ff_ffff);
        }
        for i in 0..4 {
            self.m.escribir(MEDIATEK.modos[0] + i * 4, 0);
        }
        for i in 0..256u32 {
            self.m.escribir(MEDIATEK.atributos + i * 4, 1);
        }
        self.m.quitar(r::BEACON_TIME_CFG, 0x001f_0000);
        self.contadores_del_chip();
        self.m.cambiar(r::US_CYC_CFG, 0xff, 0x1e);
        self.m.escribir(r::TXOP_CTRL_CFG, 0x3f | 0x58 << 8);

        self.ee = Fabrica::leer(&mut self.m, &mut self.diario)?;
        let mac = self.ee.mac;
        if mac == [0; 6] || es_grupo(&mac) {
            return Err(Fallo::protocolo("el eFuse no tiene una dirección MAC válida"));
        }
        self.mac = mac;
        direccion(&mut self.m, &mac);
        // Las que la EEPROM no trae quedan con las del chip, leídas una vez.
        for (i, registro) in self.ee.registros.iter_mut().enumerate() {
            let direccion = r::TX_PWR_CFG_0 + i as u32 * 4;
            match registro {
                Some(v) => self.m.escribir(direccion, *v),
                None => *registro = Some(self.m.leer(direccion)),
            }
        }
        // Las potencias de HT con un flujo, repetidas donde el MAC las busca.
        let v = (self.m.leer(r::TX_PWR_CFG_1) & 0xff00) >> 8 | (self.m.leer(r::TX_PWR_CFG_2) & 0xff00) << 8;
        self.m.escribir(r::TX_PWR_CFG_7, v);
        let v = (self.m.leer(r::TX_PWR_CFG_4) & 0xff00) >> 8;
        self.m.escribir(r::TX_PWR_CFG_9, v);

        self.iniciar_radio().map_err(|f| f.en("calibrar la radio"))?;
        self.m.bbp_cambiar(3, 0x18, 0)?;
        self.m.bbp_cambiar(1, 0x18, 0)?;
        self.m.cambiar(r::TX_BAND_CFG, 1, 0);
        self.m.bbp_cambiar(3, 0x20, 0)?;
        if let Some(f) = Bus::fallo(&self.m) {
            self.diario.avisar(format!("hubo fallos de USB al arrancar: {}", f));
        }
        Ok(())
    }

    /// Enciende el MAC: ya se puede recibir y enviar.
    pub fn encender_mac(&mut self) -> Result<(), Fallo> {
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_TX);
        let ocupado = r::WPDMA_GLO_CFG_TX_DMA_BUSY | r::WPDMA_GLO_CFG_RX_DMA_BUSY;
        esperar(&mut self.m, "que se calme el DMA", 200_000, r::WPDMA_GLO_CFG, ocupado, 0)?;
        self.m.escribir(r::RX_FILTR_CFG, self.filtro);
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_TX | r::MAC_SYS_CTRL_ENABLE_RX);
        self.encendida = true;
        let t = ahora();
        self.proximo_ajuste = t.saturating_add(SEGUNDO);
        self.proxima_calibracion = t.saturating_add(4 * SEGUNDO);
        self.proximo_cristal = t.saturating_add(30 * SEGUNDO);
        Ok(())
    }

    /// Deja que salga lo pendiente y apaga el MAC.
    pub fn apagar_mac(&mut self) {
        self.m.quitar(r::BEACON_TIME_CFG, 0x001f_0000);
        let _ = hubo(&mut self.m, 100_000, r::USB_DMA_CFG, r::USB_DMA_CFG_TX_BUSY, 0);
        let m = &mut self.m;
        // Páginas todavía en las colas de envío.
        let _ = controlador::espera::hasta(200_000, || m.leer(0x0438) == 0 && m.leer(0x0a30) & 0xff == 0 && m.leer(0x0a34) & 0x00ff_00ff == 0);
        let _ = hubo(&mut self.m, 100_000, r::MAC_STATUS, r::MAC_STATUS_TX, 0);
        self.m.quitar(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_TX | r::MAC_SYS_CTRL_ENABLE_RX);
        let m = &mut self.m;
        let _ = controlador::espera::hasta(200_000, || m.leer(r::RXQ_STA) & 0x00ff_0000 == 0 && m.leer(0x0a30) == 0 && m.leer(0x0a34) == 0);
        let _ = hubo(&mut self.m, 100_000, r::MAC_STATUS, r::MAC_STATUS_RX, 0);
        self.encendida = false;
    }

    /// Apaga del todo la radio.
    pub fn parar(&mut self) {
        if self.encendida {
            self.apagar_mac();
        }
        self.m.detener();
        self.energia(false);
    }

    pub fn sintonizar(&mut self, canal: &Canal, buscando: bool) -> Result<(), Fallo> {
        self.poner_canal(canal, buscando)?;
        self.canal = Some(*canal);
        Ok(())
    }

    // --- Regulación ---------------------------------------------------------------

    fn permitido(&self, mhz: u16) -> Option<(i8, u16)> {
        match &self.region {
            Some(reg) => reg.canales.iter().find(|c| c.mhz == mhz).map(|c| (c.potencia_max, c.limites)),
            None => Some((20, 0)),
        }
    }

    /// La potencia de fábrica del canal sin pasar del máximo (medios dBm).
    pub fn limitar_potencia(&self, canal: &Canal, fabrica: u8) -> u8 {
        let dbm = mediatek_wifi::aire::tope(self.region.as_ref(), canal);
        fabrica.min((i16::from(dbm) * 2).clamp(0, 63) as u8)
    }

    pub fn solo_escuchar(&self, canal: &Canal) -> bool {
        self.permitido(canal.primario).is_none_or(|(_, l)| l & (limite::SOLO_ESCUCHAR | limite::APAGADO) != 0)
    }

    // --- Capacidades --------------------------------------------------------------

    pub fn banda(&self) -> CapacidadesBanda {
        CapacidadesBanda {
            banda: Banda::G2,
            canales: aire::canales(Banda::G2, 20),
            tasas: 0x0fff,
            ht: Some(aire::Ht { flujos: 1, ancho40: true, ldpc: false, stbc_tx: false, amsdu_larga: false, densidad: 4 }.armar()),
            vht: None,
            he: None,
            he_6ghz: None,
            eht: None,
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: 0,
            sabe: sabe::MONITOR,
            bandas: alloc::vec![self.banda()],
            cifrados: alloc::vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 }],
            antenas_tx: 1,
            antenas_rx: 1,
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
        let canal = Canal::de_20(mhz).filter(|c| c.banda == Banda::G2);
        let Some(canal) = canal else {
            self.recorrido = Some(rec);
            self.avisarse();
            return;
        };
        if let Err(f) = self.sintonizar(&canal, true) {
            self.diario.avisar(format!("buscar en {} MHz: {}", mhz, f));
        }
        let activa = sondable && !rec.que.nombres.is_empty() && !self.solo_escuchar(&canal);
        if activa {
            let banda = self.banda();
            for nombre in rec.que.nombres.clone().iter().take(4) {
                let t = rec.sonda(self.mac, nombre, &banda);
                let tasa = Tasa::Legado { x100k: TASAS_LEGADAS[0], preambulo_corto: false };
                let e = mac::Envio { fila: 0xff, tasa: mac::tasa_de_envio(&tasa), acuse: false, agregacion: None, numero: 0 };
                if let Some(p) = mac::armar(&e, &t) {
                    let _ = self.m.transmitir(&p, INFO_80211 | INFO_EDCA | INFO_SIN_IV, controlador::familias::wifi::Acceso::Voz);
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
        if let Err(f) = self.reponer_agc() {
            self.diario.avisar(format!("reponer la ganancia: {}", f));
        }
        self.volver_al_canal();
        self.eventos.push(Evento::FinBusqueda { interfaz, cancelada });
    }

    /// Vuelve al canal de la primera interfaz que tenga uno.
    pub fn volver_al_canal(&mut self) {
        let canal = self.vifs.iter().find_map(|v| v.contexto.and_then(|c| self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)));
        if let Some(c) = canal
            && let Err(f) = self.sintonizar(&c, false)
        {
            self.diario.avisar(format!("volver al canal: {}", f));
        }
    }

    // --- Lo que llega -------------------------------------------------------------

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

    fn recibir(&mut self, d: &[u8], n: &mut Novedades) {
        let Some(mut x) = mac::leer(d, &self.ee) else {
            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(1);
            return;
        };
        self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
        self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(x.trama.datos.len() as u64);
        if let Some(c) = &self.canal {
            x.trama.mhz = c.primario;
        }
        if self.recorrido.is_some() {
            x.trama.marcas |= recibida::EN_BUSQUEDA;
        }
        let cabecera = Cabecera::de(&x.trama.datos).map(|c| (c.direccion1(), c.direccion2(), c.es_gestion() && c.subtipo() == gestion::BALIZA));
        if let Some((_, de, true)) = cabecera
            && self.vifs.iter().any(|v| v.modo == Modo::Estacion && v.enlace.asociado && v.enlace.bssid == de)
        {
            self.desvio = Some((x.desvio, x.modo));
        }
        let par = self.pares.iter_mut().find(|p| p.fila == x.fila || cabecera.is_some_and(|(_, de, _)| de == p.datos.mac));
        if let Some(p) = par {
            x.trama.estacion = Some(p.datos.id);
            x.trama.interfaz = Some(p.datos.interfaz);
            p.ultima = ahora();
            p.senal = if p.senal == 0 { x.trama.senal } else { ((i16::from(p.senal) * 7 + i16::from(x.trama.senal)) / 8) as i8 };
            p.tasa_rx = x.trama.tasa;
        } else if cabecera.is_some_and(|(a, _, _)| a == self.mac) {
            x.trama.interfaz = self.vifs.iter().find(|v| v.modo == Modo::Estacion).map(|v| v.id);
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
            let Some(e) = mac::leer_estado(&mut self.m) else { break };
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

    /// Pide el aviso para lo primero que venza antes de la vigilancia.
    pub fn programar_reloj(&mut self) {
        let proximos = [self.recorrido.as_ref().map(|r| r.plazo), self.permanencia.map(|(_, t)| t)];
        if let Some(t) = proximos.into_iter().flatten().min()
            && !self.reloj.armar(&self.avisos, t)
        {
            self.diario.avisar("el temporizador no se pudo armar: la búsqueda va al paso de la vigilancia");
        }
    }

    pub fn avisarse(&self) {
        let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
    }

    pub fn recoger(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida || self.perdido.is_some() {
            return n;
        }
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        let llegada = self.m.recoger();
        for d in &llegada.tramas {
            self.recibir(d, &mut n);
        }
        n.hay_lugar = llegada.hay_lugar;
        self.estados(&mut n);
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
            self.eventos.push(Evento::FinProteccion { interfaz });
        }
        if t >= self.proximo_ajuste {
            self.proximo_ajuste = t.saturating_add(SEGUNDO);
            if Bus::ausente(&self.m) {
                return;
            }
            if self.m.leer(r::MAC_CSR0) == 0 {
                self.rearrancar(String::from("el MAC dejó de contestar"));
                return;
            }
            // Un atasco conocido del MAC: se reinicia su parte de control.
            let v = self.m.leer(0x10f4);
            if v != u32::MAX && v & 1 << 29 != 0 && v & (1 << 7 | 1 << 5) != 0 {
                self.diario.avisar(format!("el MAC se atascó ({:#010x}); se reinicia su control", v));
                self.m.poner(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_RESET_CSR);
                controlador::espera::pausa_us(10);
                self.m.quitar(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_RESET_CSR);
            }
        }
        if self.recorrido.is_some() {
            return;
        }
        if t >= self.proxima_calibracion {
            self.proxima_calibracion = t.saturating_add(4 * SEGUNDO);
            let senal = self.pares.iter().map(|p| p.senal).find(|s| *s != 0).unwrap_or(0);
            if let Err(f) = self.mantener(senal) {
                self.diario.avisar(format!("ajustar la radio: {}", f));
            }
        }
        if t >= self.proximo_cristal {
            let pronto = match self.desvio.take() {
                Some((d, modo)) => self.ajustar_cristal(d, modo).unwrap_or(false),
                None => false,
            };
            self.proximo_cristal = t.saturating_add(if pronto { SEGUNDO / 2 } else { 10 * SEGUNDO });
        }
    }

    pub fn olvidar(&mut self) {
        self.vifs.clear();
        self.pares.clear();
        self.contextos.clear();
        self.canal = None;
        self.recorrido = None;
        self.permanencia = None;
        self.marcas = [None; 16];
        self.filtro = FILTRO;
        self.desvio = None;
        self.encendida = false;
    }

    fn rearrancar(&mut self, motivo: String) {
        self.diario.avisar(format!("{}; {}. Se reinicia el chip.", motivo, self.m.resumen()));
        // El servicio no vuelve a encender tras un rearranque: se hace aquí.
        let encendida = self.encendida;
        self.olvidar();
        self.rearranques = self.rearranques.saturating_add(1);
        if self.rearranques > MAX_REARRANQUES {
            self.parar();
            self.perdido = Some(format!("el chip se cayó {} veces; la última: {}", self.rearranques, motivo));
            return;
        }
        self.energia(false);
        match self.arrancar().and_then(|()| if encendida { self.encender_mac() } else { Ok(()) }) {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => {
                self.diario.avisar(format!("no volvió a arrancar: {}", f));
                self.perdido = Some(format!("{}", f));
            }
        }
    }

    /// El largo de AMPDU que admiten todas las estaciones puestas.
    pub fn ajustar_largo_de_ampdu(&mut self) {
        let factor = self.pares.iter().filter_map(|p| p.datos.enlaces.first().and_then(|e| e.ht)).map(|h| h[2] & 3).min().unwrap_or(3);
        self.m.escribir(r::MAX_LEN_CFG, 0xa0fff | u32::from(factor) << 12);
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        self.parar();
    }
}
