//! El estado del controlador: arranque, firmware, búsqueda (hecha por el
//! equipo), recepción, estados de envío y lo periódico.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Ancho, Baliza, Banda, Canal, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion, Evento, Mac, Modo,
    Novedades, Region, Reparto, descarga, limite, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::reloj::Reloj;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::tablas::direccion;
use mediatek_wifi::trama::Cabecera;
use mediatek_wifi::{aire, trama};

use crate::eeprom::{Eeprom, LeerEeprom, Recepcion, leer_efuse};
use crate::mac;
use crate::medio::Medio;
use crate::phy::Calibracion;
use crate::radar;
use crate::regs as r;
use crate::x0::Estado0;

pub const AVISO_SEGUIR: u32 = 3;
/// Estaciones a la vez.
pub const ESTACIONES: u16 = 32;
/// No entregar FCS mala, errores de PHY, otras redes ni tramas de control.
pub const FILTRO: u32 = 0x0001_5f97;
const PARCHE: &str = "mediatek/mt7662_rom_patch.bin";
const FIRMWARE: &str = "mediatek/mt7662.bin";
const FIRMWARE_7610E: &str = "mediatek/mt7610e.bin";
const FIRMWARE_7610U: &str = "mediatek/mt7610u.bin";
const FIRMWARE_7650E: &str = "mediatek/mt7650e.bin";
/// Cada cuánto se ajustan ganancia y potencia.
const PERIODO_NS: i64 = 1_000_000_000;
const MAX_REARRANQUES: u32 = 3;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub mac: Mac,
    /// El índice de BSS del chip.
    pub bss: u8,
    pub enlace: Enlace,
    pub contexto: Option<u8>,
    pub baliza: Option<Baliza>,
    pub tim: [u8; 251],
}

pub struct Par {
    pub fila: u8,
    pub datos: Estacion,
    pub senal: i8,
    pub tasa_rx: Option<controlador::familias::wifi::Tasa>,
    pub tasa_tx: Option<controlador::familias::wifi::Tasa>,
    pub ultima: i64,
    pub reintentos: u64,
    pub fallidas: u64,
    /// La última secuencia enviada de cada TID.
    pub secuencia: [u16; 8],
    /// Ventana de agregación por TID (0: sin agregar).
    pub ventanas: [u8; 8],
    /// Los TID en que se acordó juntar en A-MSDU al enviarle.
    pub junta: u8,
}

pub struct Chip<M: Medio> {
    pub m: M,
    pub avisos: Avisos,
    pub diario: Diario,
    firmware: Firmware,
    pub chip: u16,
    pub rev: u16,
    /// Es un MT76x0: una antena y otra radio.
    pub cero: bool,
    pub c0: Estado0,
    pub ee: Eeprom,
    pub mac: Mac,
    pub cal: Calibracion,
    pub rx: Recepcion,
    pub potencia_actual: i8,
    pub region: Option<Region>,
    pub encendida: bool,
    pub suspendida: bool,
    /// Lo que el MAC descarta al recibir.
    pub filtro: u32,
    pub perdido: Option<String>,
    pub vifs: Vec<Vif>,
    pub pares: Vec<Par>,
    pub contextos: Vec<(u8, Canal)>,
    /// El canal en el que está la radio.
    pub canal: Option<Canal>,
    pub recorrido: Option<Recorrido>,
    /// Canal retenido: interfaz y hasta cuándo.
    pub permanencia: Option<(u8, i64)>,
    marcas: [Option<(u32, Option<u16>)>; 256],
    siguiente_marca: u8,
    pub eventos: Vec<Evento>,
    pub cuentas: Contadores,
    proximo_ajuste: i64,
    rearranques: u32,
    /// El canal que se vigila por radares.
    pub vigia: Option<radar::Vigia>,
    reloj: Reloj,
}

impl<M: Medio + LeerEeprom> Chip<M> {
    pub fn nuevo(m: M, avisos: Avisos, diario: Diario, firmware: Firmware) -> Chip<M> {
        Chip {
            m,
            avisos,
            diario,
            firmware,
            chip: 0,
            rev: 0,
            cero: false,
            c0: Estado0::default(),
            ee: Eeprom(Vec::new()),
            mac: [0; 6],
            cal: Calibracion::default(),
            rx: Recepcion::default(),
            potencia_actual: 0,
            region: None,
            encendida: false,
            suspendida: false,
            filtro: FILTRO,
            perdido: None,
            vifs: Vec::new(),
            pares: Vec::new(),
            contextos: Vec::new(),
            canal: None,
            recorrido: None,
            permanencia: None,
            marcas: [None; 256],
            siguiente_marca: 1,
            eventos: Vec::new(),
            cuentas: Contadores::default(),
            proximo_ajuste: 0,
            rearranques: 0,
            vigia: None,
            reloj: Reloj::nuevo(),
        }
    }

    fn esperar_mac(&mut self) -> Result<(), Fallo> {
        let m = &mut self.m;
        if controlador::espera::hasta(3_000_000, || !matches!(m.leer(0x1000), 0 | u32::MAX)) {
            Ok(())
        } else {
            Err(Fallo::nuevo(controlador::Causa::PlazoVencido, "el MAC no responde"))
        }
    }

    /// Enciende la radio: reinicio, dominio del MAC y circuitos de RF.
    fn energia(&mut self) -> Result<(), Fallo> {
        let m = &mut self.m;
        let mut v = m.leer(r::WLAN_FUN_CTRL) & !r::WLAN_FUN_CTRL_FRC_WL_ANT_SEL;
        if v & r::WLAN_FUN_CTRL_WLAN_EN != 0 {
            m.escribir(r::WLAN_FUN_CTRL, v | r::WLAN_FUN_CTRL_WLAN_RESET_RF);
            controlador::espera::pausa_us(20);
            v &= !r::WLAN_FUN_CTRL_WLAN_RESET_RF;
        }
        m.escribir(r::WLAN_FUN_CTRL, v);
        controlador::espera::pausa_us(20);
        m.escribir(r::WLAN_FUN_CTRL, v | r::WLAN_FUN_CTRL_WLAN_EN | r::WLAN_FUN_CTRL_WLAN_CLK_EN);
        controlador::espera::pausa_us(20);

        // Los registros CFG: el dominio de energía WLAN (0x148) y la RF (0x130).
        let cambiar = |m: &mut M, registro: u32, quitar: u32, poner: u32| {
            let v = m.cfg_leer(registro);
            m.cfg_escribir(registro, v & !quitar | poner);
        };
        cambiar(m, 0x148, 0, 1);
        let listo = 1 | 1 << 12 | 1 << 13;
        let _ = controlador::espera::hasta(1000, || m.cfg_leer(0x148) & listo == listo);
        cambiar(m, 0x148, 0x7f << 16, 0);
        controlador::espera::pausa_us(10);
        cambiar(m, 0x148, 0xf << 24, 0);
        controlador::espera::pausa_us(10);
        cambiar(m, 0x148, 0, 0xf << 24);
        cambiar(m, 0x148, 0xfff, 0);
        // AD/DA, función WLAN y fuera del reinicio del BBP.
        cambiar(m, 0x1204, 1 << 3, 0);
        cambiar(m, 0x80, 0, 1);
        cambiar(m, 0x64, 1 << 18, 0);
        for unidad in 0..2 {
            let s = unidad * 8;
            cambiar(m, 0x130, 0, 1 << s);
            controlador::espera::pausa_us(15);
            cambiar(m, 0x130, 0, (1 << 1 | 1 << 3 | 1 << 4 | 1 << 5) << s);
            controlador::espera::pausa_us(15);
            cambiar(m, 0x130, (1 << 2) << s, 0);
            controlador::espera::pausa_us(15);
            cambiar(m, 0x130, 0, 1 | 1 << 16);
            controlador::espera::pausa_us(1);
            cambiar(m, 0x1c, 0xff, 0x30);
            m.cfg_escribir(0x14, 0x484f);
            controlador::espera::pausa_us(1);
            cambiar(m, 0x130, 0, 1 << 17);
            controlador::espera::pausa_us(150);
            cambiar(m, 0x130, 1 << 16, 0);
            controlador::espera::pausa_us(60);
            cambiar(m, 0x14c, 0, 1 << 19 | 1 << 20);
            m.poner(0x530, 0xf);
        }
        self.esperar_mac()
    }

    /// Valores del MAC, ajuste del cristal, dirección y tablas vacías.
    fn iniciar_mac(&mut self) -> Result<(), Fallo> {
        let cristal = self.ee.ajuste_cristal();
        let opcion = self.ee.opcion_cristal();
        let chip = self.chip;
        let m = &mut self.m;
        // Reiniciar la memoria de paquetes.
        let reinicio = r::PBF_SYS_CTRL_MCU_RESET | r::PBF_SYS_CTRL_DMA_RESET | r::PBF_SYS_CTRL_MAC_RESET | r::PBF_SYS_CTRL_PBF_RESET | r::PBF_SYS_CTRL_ASY_RESET;
        if !m.es_usb() {
            m.poner(r::PBF_SYS_CTRL, reinicio);
            m.quitar(r::PBF_SYS_CTRL, reinicio);
        }
        m.escribir(r::PBF_TX_MAX_PCNT, 0xefef_3f1f);
        m.escribir(r::PBF_RX_MAX_PCNT, 0xfebf);
        mac::valores_iniciales(m);
        let v = m.cfg_leer(r::XO_CTRL5);
        m.cfg_escribir(r::XO_CTRL5, v & !0x7f00 | cristal << 8);
        let v = m.cfg_leer(r::XO_CTRL6);
        m.cfg_escribir(r::XO_CTRL6, v | 0x7f00);
        match opcion {
            0 => m.escribir(r::XO_CTRL7, 0x5c1f_ee80),
            1 => m.escribir(r::XO_CTRL7, 0x5c1f_eed0),
            _ => {}
        }
        m.quitar(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_RESET_CSR | r::MAC_SYS_CTRL_RESET_BBP);
        if chip == 0x7612 {
            // Sin convivencia con Bluetooth: este chip no lo lleva.
            m.quitar(r::COEXCFG0, r::COEXCFG0_COEX_EN);
        }
        m.poner(r::EXT_CCA_CFG, 0xf000);
        m.quitar(r::TX_ALC_CFG_4, 1 << 31);
        m.escribir(r::RF_BYPASS_0, 0x0600_0000);
        m.escribir(r::RF_SETTING_0, 0x0880_0000);
        controlador::espera::pausa_us(5000);
        m.escribir(r::RF_BYPASS_0, 0);
        m.escribir(r::MCU_CLOCK_CTL, 0x1401);
        m.quitar(r::FCE_L2_STUFF, r::FCE_L2_STUFF_WR_MPDU_LEN_EN);
        for i in 0..8 {
            m.escribir(r::WCID_DROP_BASE + i * 4, 0);
        }
        self.vaciar_tablas();
        let m = &mut self.m;
        for i in 0..8u32 {
            m.escribir(r::MAC_APC_BSSID_BASE + i * 8, 0);
            m.escribir(r::MAC_APC_BSSID_BASE + i * 8 + 4, 0);
        }
        for _ in 0..16 {
            let _ = m.leer(r::TX_STAT_FIFO);
        }
        // Tiempo de espera del acuse y ciclos de microsegundo.
        m.cambiar(r::US_CYC_CFG, 0xff, 0x1e);
        m.cambiar(r::TX_TIMEOUT_CFG, 0xff00, 0x30 << 8);
        Ok(())
    }

    /// Sin estaciones ni claves en las tablas del chip.
    pub fn vaciar_tablas(&mut self) {
        let m = &mut self.m;
        for i in 0..=255u8 {
            mac::poner_fila(m, i, 0, &[0; 6]);
        }
        for bss in 0..16 {
            for k in 0..4 {
                mac::clave_compartida(m, bss, k, 0, &[0; 32]);
            }
        }
    }

    /// La dirección propia del chip y el modo de varios BSS.
    pub fn poner_direccion(&mut self, mac: Mac) {
        direccion(&mut self.m, &mac);
    }

    /// Carga el firmware y deja la radio configurada y apagada.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let v = self.m.leer(r::ASIC_VERSION);
        if matches!(v, 0 | u32::MAX) {
            return Err(Fallo::ausente("leer la versión del chip"));
        }
        self.chip = (v >> 16) as u16;
        self.rev = v as u16;
        self.cero = matches!(self.chip, 0x7610 | 0x7630 | 0x7650);
        if !self.cero && !matches!(self.chip, 0x7612 | 0x7632 | 0x7662 | 0x7602) {
            return Err(Fallo::no_soportado(&format!("el chip MediaTek {:04x} (no es de la familia MT76x0 ni MT76x2)", self.chip)));
        }
        self.diario.anotar(format!("MT{:04x} revisión {:#06x}", self.chip, self.rev));
        // El MT76x0 no lleva parche; por USB vale cualquiera de sus dos archivos.
        let (parche, firmware) = if !self.cero {
            (Some(self.firmware.leer(PARCHE)?), self.firmware.leer(FIRMWARE)?)
        } else if self.m.es_usb() {
            (None, self.firmware.leer(FIRMWARE_7610E).or_else(|_| self.firmware.leer(FIRMWARE_7610U))?)
        } else {
            (None, self.firmware.leer(if self.chip == 0x7610 { FIRMWARE_7610E } else { FIRMWARE_7650E })?)
        };
        self.m.detener();
        if self.cero {
            // Apagarlo antes: en un arranque en caliente el MCU no responde si no.
            self.energia0(false, false)?;
            self.energia0(true, true).map_err(|f| f.en("encender el chip"))?;
            self.esperar_mac()?;
            self.ee = Eeprom(leer_efuse(&mut self.m)?);
        } else {
            self.energia().map_err(|f| f.en("encender el chip"))?;
            self.ee = Eeprom(self.m.leer_eeprom_entera()?);
        }
        let mut mac = self.ee.mac();
        if mac == [0; 6] || mac == [0xff; 6] || trama::es_grupo(&mac) {
            return Err(Fallo::protocolo("la EEPROM no tiene una dirección MAC válida"));
        }
        // La dirección de fábrica es global: sin el bit de «local».
        mac[0] &= !2;
        self.mac = mac;
        match &parche {
            Some(p) => self.m.cargar(p, &firmware, self.rev, self.chip),
            None => self.m.cargar0(&firmware, self.chip),
        }
        .map_err(|f| f.en("cargar el firmware"))?;
        self.esperar_mac()?;
        if self.cero {
            self.m.abrir_dma()?;
            self.iniciar0()?;
            self.poner_direccion(mac);
            self.cal = Calibracion::default();
            return Ok(());
        }
        esperar(&mut self.m, "que se calme el DMA", 100_000, r::WPDMA_GLO_CFG, r::WPDMA_GLO_CFG_TX_DMA_BUSY | r::WPDMA_GLO_CFG_RX_DMA_BUSY, 0)?;
        self.iniciar_mac()?;
        self.poner_direccion(mac);
        self.m.abrir_dma()?;
        // Elegir la cola de órdenes y encender la radio.
        let mut e = mediatek_wifi::bytes::Escritor::nuevo();
        e.le32(1).le32(1);
        self.m.orden(1, &e.fin(), false)?;
        let mut e = mediatek_wifi::bytes::Escritor::nuevo();
        e.le32(0x31).le32(0);
        self.m.orden(20, &e.fin(), false)?;
        self.cal = Calibracion::default();
        self.cargar_cr().map_err(|f| f.en("cargar los registros de la placa"))?;
        // Las dos antenas.
        self.m.cambiar(crate::phy::bbp(0x2300, 0), 1 << 4, 1 << 3);
        self.m.poner(crate::phy::bbp(0x2700, 5), 3);
        Ok(())
    }

    /// Enciende el MAC: ya se puede recibir y enviar.
    pub fn encender_mac(&mut self) -> Result<(), Fallo> {
        let m = &mut self.m;
        for registro in [r::RX_STAT_0, r::RX_STAT_1, r::RX_STAT_2, r::TX_STA_0, r::TX_STA_1, r::TX_STA_2] {
            let _ = m.leer(registro);
        }
        m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_TX);
        m.escribir(r::RX_FILTR_CFG, self.filtro);
        m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_TX | r::MAC_SYS_CTRL_ENABLE_RX);
        self.encendida = true;
        self.proximo_ajuste = ahora().saturating_add(PERIODO_NS);
        Ok(())
    }

    pub fn apagar_mac(&mut self) {
        self.m.quitar(r::TXOP_CTRL_CFG, 1 << 20);
        let _ = hubo(&mut self.m, 100_000, r::MAC_STATUS, r::MAC_STATUS_TX, 0);
        self.m.quitar(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_TX | r::MAC_SYS_CTRL_ENABLE_RX);
        let _ = hubo(&mut self.m, 100_000, r::MAC_STATUS, r::MAC_STATUS_RX, 0);
        self.encendida = false;
    }

    /// Para lo que se hace con el MAC quieto: lo detiene y lo vuelve a soltar.
    pub fn sintonizar(&mut self, canal: &Canal, buscando: bool) -> Result<(), Fallo> {
        let estaba = self.encendida;
        if estaba {
            self.apagar_mac();
        }
        let r = self.poner_canal(canal, buscando);
        if estaba {
            self.encender_mac()?;
        }
        self.canal = Some(*canal);
        self.reponer_detector(canal);
        r
    }

    /// Pide el aviso para lo primero que venza antes de la vigilancia.
    pub fn programar_reloj(&mut self) {
        let proximos = [self.recorrido.as_ref().map(|r| r.plazo), self.permanencia.map(|(_, t)| t), self.plazo_de_radar()];
        if let Some(t) = proximos.into_iter().flatten().min()
            && !self.reloj.armar(&self.avisos, t)
        {
            self.diario.avisar("el temporizador no se pudo armar: la búsqueda va al paso de la vigilancia");
        }
    }

    pub fn flujos(&self) -> u8 {
        if self.cero { 1 } else { 2 }
    }

    /// El reparto entre antenas que lleva el descriptor de envío.
    pub fn cadenas(&self) -> u8 {
        if self.cero { 0 } else { 0x13 }
    }

    // --- Regulación ---------------------------------------------------------------

    fn permitido(&self, mhz: u16) -> Option<(i8, u16)> {
        match &self.region {
            Some(reg) => reg.canales.iter().find(|c| c.mhz == mhz).map(|c| (c.potencia_max, c.limites)),
            None => Some((20, 0)),
        }
    }

    /// El máximo del canal en medios dBm.
    pub fn limite(&self, canal: &Canal) -> i8 {
        let dbm = mediatek_wifi::aire::tope(self.region.as_ref(), canal);
        // Con dos antenas cada una lleva 3 dB menos.
        let reparto = if self.cero { 0 } else { 6 };
        (i16::from(dbm) * 2 - reparto).clamp(0, 63) as i8
    }

    pub fn solo_escuchar(&self, canal: &Canal) -> bool {
        self.permitido(canal.primario).is_none_or(|(_, l)| l & (limite::SOLO_ESCUCHAR | limite::APAGADO) != 0)
    }

    // --- Capacidades --------------------------------------------------------------

    fn banda(&self, banda: Banda) -> CapacidadesBanda {
        let flujos = self.flujos();
        let ldpc = !self.cero && self.rev >= 0x22;
        let ht = aire::Ht { flujos, ancho40: true, ldpc, stbc_tx: flujos > 1, amsdu_larga: false, densidad: 5 }.armar();
        let vht = (banda == Banda::G5).then(|| aire::Vht { flujos, ancho160: false, ldpc, stbc_tx: flujos > 1, mpdu_larga: false, beamformee: false }.armar());
        CapacidadesBanda {
            banda,
            canales: aire::canales(banda, 20),
            tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 },
            ht: Some(ht),
            vht,
            he: None,
            he_6ghz: None,
            eht: None,
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        let (g2, g5) = self.ee.bandas();
        // El MT7630 no tiene 5 GHz.
        let g5 = g5 && self.chip != 0x7630;
        let antenas = if self.cero { 1 } else { 3 };
        let bandas = [(g2, Banda::G2), (g5, Banda::G5)].into_iter().filter(|(si, _)| *si).map(|(_, b)| self.banda(b)).collect();
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: if self.detecta_radar() { descarga::RADAR } else { 0 },
            radar_ancho_max: self.detecta_radar().then_some(Ancho::M80),
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR,
            bandas,
            cifrados: alloc::vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 }],
            antenas_tx: antenas,
            antenas_rx: antenas,
            ventana_rx: 64,
            ventana_tx: 64,
            intentos_tasa: 1,
            nombres_por_busqueda: 4,
            extra_busqueda: 300,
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
            self.volver_al_canal();
            self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: false });
            return;
        };
        let Some(canal) = Canal::de_20(mhz) else {
            self.recorrido = Some(rec);
            self.avisarse();
            return;
        };
        if let Err(f) = self.sintonizar(&canal, true) {
            self.diario.avisar(format!("buscar en {} MHz: {}", mhz, f));
        }
        let activa = sondable && !rec.que.nombres.is_empty() && !self.solo_escuchar(&canal);
        if activa {
            let banda = self.banda(canal.banda);
            for nombre in rec.que.nombres.clone().iter().take(4) {
                let t = rec.sonda(self.mac, nombre, &banda);
                let tasa = controlador::familias::wifi::Tasa::Legado { x100k: if canal.banda == Banda::G2 { 10 } else { 60 }, preambulo_corto: false };
                let e = mac::Envio {
                    fila: mac::SIN_FILA,
                    tasa: mac::tasa_de_envio(&tasa, canal.banda),
                    acuse: false,
                    agregacion: None,
                    marca: 0,
                    baliza: false,
                    ldpc: false,
                    cadenas: self.cadenas(),
                };
                if let Some(p) = mac::armar(&e, &t) {
                    let info = crate::medio::INFO_80211 | crate::medio::INFO_EDCA | crate::medio::INFO_SIN_IV;
                    let _ = self.m.transmitir(&p, info, controlador::familias::wifi::Acceso::Voz);
                }
            }
        }
        let ms = if activa { rec.que.activa_ms.max(20) } else { rec.que.pasiva_ms.max(100) };
        rec.plazo = ahora().saturating_add(i64::from(ms) * 1_000_000);
        self.recorrido = Some(rec);
        self.programar_reloj();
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

    pub fn marcar(&mut self, marca: u32, estacion: Option<u16>) -> u8 {
        if marca == 0 {
            return 0;
        }
        let n = self.siguiente_marca;
        self.siguiente_marca = if n == 255 { 1 } else { n + 1 };
        self.marcas[usize::from(n)] = Some((marca, estacion));
        n
    }

    fn recibir(&mut self, d: &[u8], n: &mut Novedades) {
        let Some(mut x) = mac::leer(d, &self.rx, self.flujos()) else {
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
        let direcciones = Cabecera::de(&x.trama.datos).map(|c| (c.direccion1(), c.direccion2()));
        let monitor = self.vifs.iter().find(|v| v.modo == Modo::Monitor).map(|v| v.id);
        let par = self.pares.iter_mut().find(|p| p.fila == x.fila || direcciones.is_some_and(|(_, de)| de == p.datos.mac));
        if let Some(p) = par {
            x.trama.estacion = Some(p.datos.id);
            x.trama.interfaz = Some(p.datos.interfaz);
            p.ultima = ahora();
            if x.trama.senal != 0 {
                p.senal = if p.senal == 0 { x.trama.senal } else { ((i16::from(p.senal) * 7 + i16::from(x.trama.senal)) / 8) as i8 };
            }
            if x.trama.tasa.is_some() {
                p.tasa_rx = x.trama.tasa;
            }
        } else if let Some((a, _)) = direcciones {
            x.trama.interfaz = self.vifs.iter().find(|v| v.mac == a).map(|v| v.id);
        }
        if monitor.is_some() {
            x.trama.interfaz = monitor;
        }
        n.tramas.push(x.trama);
    }

    /// Vacía la cola de estados de envío del chip.
    fn estados(&mut self, n: &mut Novedades) {
        for _ in 0..32 {
            let Some(e) = mac::leer_estado(&mut self.m) else { break };
            let tasa = mac::tasa_de(e.tasa);
            if let Some(p) = self.pares.iter_mut().find(|p| p.fila == e.fila) {
                p.tasa_tx = tasa;
                p.reintentos = p.reintentos.saturating_add(u64::from(e.reintentos));
                if !e.acusada {
                    p.fallidas = p.fallidas.saturating_add(1);
                }
            }
            let Some((marca, estacion)) = self.marcas[usize::from(e.marca)].take() else { continue };
            n.enviadas.push(Enviada {
                marca,
                estacion,
                acusada: e.acusada,
                tasa,
                intentos: e.reintentos.saturating_add(1),
                tramas: 1,
                acusadas: u16::from(e.acusada),
                ..Enviada::default()
            });
        }
    }

    pub fn avisarse(&self) {
        let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
    }

    pub fn recoger(&mut self, numero: u32) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida || self.perdido.is_some() {
            return n;
        }
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        let llegada = self.m.recoger(numero);
        for d in &llegada.tramas {
            self.recibir(d, &mut n);
        }
        n.hay_lugar = llegada.hay_lugar;
        self.estados(&mut n);
        self.vigilar();
        self.programar_reloj();
        n.eventos = core::mem::take(&mut self.eventos);
        if llegada.quedan || self.m.hay_pendientes() {
            self.avisarse();
        }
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
        self.vigilar_radar(t);
        if t >= self.proximo_ajuste {
            self.proximo_ajuste = t.saturating_add(PERIODO_NS);
            if !self.m.presente() {
                return;
            }
            if self.m.leer(0x1000) == 0 {
                self.rearrancar(String::from("el MAC dejó de contestar"));
                return;
            }
            if self.recorrido.is_none()
                && let Some(c) = self.canal
            {
                let senal = self.pares.iter().map(|p| p.senal).filter(|s| *s != 0).min().unwrap_or(-75);
                if let Err(f) = self.mantener(&c, senal) {
                    self.rearrancar(format!("ajustar el canal: {}", f));
                } else if self.mirando() {
                    // El ajuste cambió la ganancia: el detector va detrás.
                    radar::ajustar_agc(&mut self.m, self.cero);
                }
            }
        }
    }

    pub fn olvidar(&mut self) {
        self.vifs.clear();
        self.pares.clear();
        self.contextos.clear();
        self.canal = None;
        self.recorrido = None;
        self.permanencia = None;
        self.marcas = [None; 256];
        self.vigia = None;
        self.filtro = FILTRO;
        self.encendida = false;
    }

    fn rearrancar(&mut self, motivo: String) {
        self.diario.avisar(format!("{}; {}. Se reinicia el chip.", motivo, self.m.resumen()));
        // El servicio no vuelve a encender tras un rearranque: se hace aquí.
        let encendida = self.encendida;
        self.olvidar();
        self.rearranques = self.rearranques.saturating_add(1);
        if self.rearranques > MAX_REARRANQUES {
            self.m.detener();
            self.perdido = Some(format!("el chip se cayó {} veces; la última: {}", self.rearranques, motivo));
            return;
        }
        match self.arrancar().and_then(|()| if encendida { self.encender_mac() } else { Ok(()) }) {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => {
                self.diario.avisar(format!("no volvió a arrancar: {}", f));
                self.perdido = Some(format!("{}", f));
            }
        }
    }
}
