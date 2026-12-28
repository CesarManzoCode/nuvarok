//! El estado del controlador connac1: arranque, memoria de fábrica, MAC, canal,
//! búsqueda por programa y lo que llega del chip. Las tasas las elige el
//! servicio: el chip no tiene control de tasas propio.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::manija::Temporizador;
use controlador::familias::wifi::{
    Acceso, Ancho, Baliza, Banda, Canal, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion,
    EstadoEstacion, Evento, Filtro, Mac, Modo, Novedades, Region, Reparto, descarga, limite, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware, espera};
use mediatek_wifi::mcu::{self, Generacion, Mcu, Orden, PLAZO, PLAZO_ARRANQUE};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::{aire, bytes, trama};

use super::mac::{self, COLA_GESTION};
use super::ordenes::{self, id};
use super::regs::{self as r};
use super::enlace::Enlace as Conexion;
use super::tarjeta::{self, DatosEnvio};
use super::firmware;
use crate::ordenes as comunes;
use crate::radar::{self, Vigilante};

pub const INTERFACES: usize = 4;
/// El aviso con el que el controlador se llama a sí mismo.
const AVISO_SEGUIR: u32 = 3;
/// El de su temporizador (canales de una búsqueda y permanencias).
const AVISO_RELOJ: u32 = 4;
const MAX_REARRANQUES: u32 = 3;
const UMBRAL_RTS: u32 = 0x92b;
/// Órdenes: ahorro, canal, ruta de recepción, MAC, RTS, aparato, registro de
/// estación y BSS, calibración.
const ENERGIA: u8 = 0x07;
const CANAL: u8 = 0x08;
const CALIBRACION: u8 = 0x21;
pub const ESTACION: u8 = 0x25;
pub const BSS: u8 = 0x26;
const APARATO: u8 = 0x2a;
pub const PROTECCION: u8 = 0x3e;
const MAC: u8 = 0x46;
const RUTA_RX: u8 = 0x4e;
/// Volver al código de ROM.
const REINICIAR_FIRMWARE: u8 = 0xef;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

fn archivos(chip: u16) -> &'static [&'static str] {
    if chip == 0x7663 {
        &["mediatek/mt7663pr2h_rebb.bin", "mediatek/mt7663_n9_rebb.bin"]
    } else {
        &["mediatek/mt7615_rom_patch.bin", "mediatek/mt7615_n9.bin", "mediatek/mt7615_cr4.bin"]
    }
}

/// Una interfaz propia; su lugar en `vifs` es el que conoce el chip.
pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub mac: Mac,
    pub enlace: Enlace,
    pub contexto: Option<u8>,
    /// El BSS está puesto en el firmware.
    pub bss: bool,
    pub baliza: Option<Baliza>,
    /// Los AID con tramas esperando, un bit por cada uno.
    pub tim: [u8; 251],
    /// La estación cifra con WEP: la clave va también en la fila del punto y por
    /// ella salen las tramas para él.
    pub wep: bool,
}

impl Vif {
    /// El grupo de colas: el punto y el monitor usan el primero.
    pub fn wmm(&self) -> u8 {
        u8::from(self.modo == Modo::Estacion)
    }
}

/// Otra estación puesta.
pub struct Par {
    pub fila: u16,
    pub datos: Estacion,
    pub estado: EstadoEstacion,
    /// Está en la tabla del chip (desde que se asocia).
    pub puesta: bool,
    pub senal: i8,
    pub tasa_rx: Option<controlador::familias::wifi::Tasa>,
    pub tasa_tx: Option<controlador::familias::wifi::Tasa>,
    pub ultima: i64,
    pub fallidas: u64,
    pub reintentos: u64,
    /// La cadena de tasas que tiene su fila: número y ancho de cada una.
    pub cadena: Option<[(u16, u8); 4]>,
    /// La última secuencia enviada de cada TID.
    pub secuencia: [u16; 8],
    /// Los TID en que se acordó juntar en A-MSDU al enviarle.
    pub junta: u8,
}

pub struct Chip {
    pub t: Conexion,
    pub mcu: Mcu,
    pub avisos: Avisos,
    pub diario: Diario,
    firmware: Firmware,
    reloj: Option<Temporizador>,
    pub mac: Mac,
    /// Cadenas de antena y bandas que dice la memoria de fábrica.
    pub cadenas: u8,
    pub g2: bool,
    pub g5: bool,
    pub canal: Option<Canal>,
    pub region: Option<Region>,
    pub encendida: bool,
    pub suspendida: bool,
    pub vifs: [Option<Vif>; INTERFACES],
    pub pares: Vec<Par>,
    pub contextos: Vec<(u8, Canal)>,
    pub recorrido: Option<Recorrido>,
    pub busca: usize,
    pub permanencia: Option<(u8, i64)>,
    pub filtro: Filtro,
    pub rts: u32,
    /// Los envíos de los que se pidió el estado: su marca y su estación.
    marcas: [Option<(u32, Option<u16>)>; 128],
    siguiente_marca: u8,
    pub eventos: Vec<Evento>,
    /// El canal que se vigila por radares.
    pub vigia: Option<radar::Vigia>,
    pub cuentas: Contadores,
    pub rearrancar: Option<String>,
    rearranques: u32,
    pub perdido: Option<String>,
}

impl Chip {
    pub fn nuevo(t: Conexion, avisos: Avisos, diario: Diario, firmware: Firmware) -> Chip {
        Chip {
            t,
            mcu: Mcu::nuevo(Generacion::Connac1),
            avisos,
            diario,
            firmware,
            reloj: Temporizador::crear().ok(),
            mac: [0; 6],
            cadenas: 1,
            g2: true,
            g5: true,
            canal: None,
            region: None,
            encendida: false,
            suspendida: false,
            vifs: [None, None, None, None],
            pares: Vec::new(),
            contextos: Vec::new(),
            recorrido: None,
            busca: 0,
            permanencia: None,
            filtro: Filtro::default(),
            rts: UMBRAL_RTS,
            marcas: [None; 128],
            siguiente_marca: 1,
            eventos: Vec::new(),
            vigia: None,
            cuentas: Contadores::default(),
            rearrancar: None,
            rearranques: 0,
            perdido: None,
        }
    }

    pub fn nombre(&self) -> &'static str {
        match self.t.chip() {
            0x7663 => "MediaTek MT7663",
            0x7611 => "MediaTek MT7611",
            _ => "MediaTek MT7615",
        }
    }

    fn es_7663(&self) -> bool {
        self.t.mapa().es_7663
    }

    // --- La tabla -----------------------------------------------------------------

    /// La última fila: a partir de ella hacia atrás van las de las interfaces.
    fn reservada(&self) -> u16 {
        if self.es_7663() { 31 } else { 127 }
    }

    pub fn fila_propia(&self, indice: usize) -> u16 {
        self.reservada() - indice as u16
    }

    /// Filas para estaciones: de la 1 a esta.
    pub fn estaciones(&self) -> u16 {
        self.reservada() - 16
    }

    /// Vacía los contadores de una fila.
    pub fn actualizar_fila(&mut self, fila: u16) {
        let registro = self.t.mapa().wtbl_off + r::WTBL_UPDATE;
        self.t.escribir(registro, u32::from(fila) | r::UPDATE_AIRE);
        let _ = hubo(&mut self.t, 5_000, registro, r::UPDATE_OCUPADO, 0);
    }

    // --- Órdenes ------------------------------------------------------------------

    /// Una orden extendida que el MCU contesta.
    pub fn ext(&mut self, orden: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.pedir(&mut self.t, Orden::Ext(orden), cuerpo, PLAZO).map(|_| ())
    }

    // --- Arranque -----------------------------------------------------------------

    fn cargar(&mut self) -> Result<(), Fallo> {
        let nombres = archivos(self.t.chip());
        if self.es_7663() {
            let estado = self.t.mapa().conn_on_misc;
            if self.t.leer(estado) & r::FW_N9_LISTO != 0 {
                self.mcu.mandar(&mut self.t, Orden::Simple(REINICIAR_FIRMWARE), &[])?;
                espera::exigir("que el firmware del MT7663 vuelva a su ROM", 1_000_000, || self.t.leer(estado) & r::FW_N9_LISTO == 0)?;
                self.t.tras_reinicio()?;
            }
        } else if self.t.leer(r::TOP_MISC2) & r::FW_ESTADO != r::FW_DESCARGA {
            self.mcu.mandar(&mut self.t, Orden::Simple(REINICIAR_FIRMWARE), &[])?;
            esperar(&mut self.t, "que el firmware del MT7615 vuelva a su ROM", 1_000_000, r::TOP_MISC2, r::FW_ESTADO, r::FW_DESCARGA)?;
        }
        let parche = self.firmware.leer(nombres[0])?;
        let direccion = if self.es_7663() { 0xd_c000 } else { 0x8_0000 };
        let texto = firmware::parche(&mut self.mcu, &mut self.t, nombres[0], &parche, direccion).map_err(|f| f.en("cargar el parche"))?;
        self.diario.anotar(texto);
        for (i, nombre) in nombres.iter().enumerate().skip(1) {
            let imagen = self.firmware.leer(nombre)?;
            let texto = if self.es_7663() {
                firmware::ram_7663(&mut self.mcu, &mut self.t, nombre, &imagen)
            } else {
                firmware::ram_7615(&mut self.mcu, &mut self.t, nombre, &imagen, i == 2)
            };
            self.diario.anotar(texto.map_err(|f| f.en("cargar el firmware"))?);
        }
        if self.es_7663() {
            let estado = self.t.mapa().conn_on_misc;
            esperar(&mut self.t, "que el firmware del MT7663 arranque", 1_500_000, estado, r::FW_N9_LISTO, r::FW_N9_LISTO)?;
        } else {
            esperar(&mut self.t, "que el firmware del MT7615 arranque", 500_000, r::TOP_MISC2, r::FW_ESTADO, r::FW_LISTO)?;
        }
        self.t.firmware_listo()
    }

    /// La memoria de fábrica entera, leída por sus registros.
    fn leer_efuse(&mut self) -> Result<Vec<u8>, Fallo> {
        let largo = if self.es_7663() { 1536 } else { 1024 };
        let base = self.t.mapa().efuse;
        let ctrl = base + r::EFUSE_CTRL;
        let mut datos = alloc::vec![0u8; largo];
        if self.t.leer(base + r::EFUSE_BASE_CTRL) & r::EFUSE_VACIA != 0 {
            return Err(Fallo::no_soportado("un equipo con la memoria de fábrica vacía: no hay calibración"));
        }
        for bloque in 0..largo / 16 {
            let mut v = self.t.leer(ctrl) & !(r::EFUSE_AIN | r::EFUSE_MODE);
            v |= (((bloque * 16) as u32) << 16) & r::EFUSE_AIN;
            self.t.escribir(ctrl, v | r::EFUSE_LEER);
            esperar(&mut self.t, "la lectura de la memoria de fábrica", 1_000, ctrl, r::EFUSE_LEER, 0)?;
            espera::pausa_us(2);
            let v = self.t.leer(ctrl);
            if v & r::EFUSE_AOUT == r::EFUSE_AOUT || v & r::EFUSE_VALIDA == 0 {
                continue;
            }
            for i in 0..4 {
                let palabra = self.t.leer(base + r::EFUSE_RDATA + i as u32 * 4);
                datos[bloque * 16 + i * 4..][..4].copy_from_slice(&palabra.to_le_bytes());
            }
        }
        Ok(datos)
    }

    /// Lee lo que dice la memoria de fábrica y manda la calibración.
    fn calibrar(&mut self) -> Result<(), Fallo> {
        let ee = self.leer_efuse()?;
        let byte = |i: usize| ee.get(i).copied().unwrap_or(0);
        self.mac = bytes::mac_en(&ee, 4).unwrap_or([0; 6]);
        let tres = self.t.leer(self.t.mapa().hw + r::HW_STRAP) & r::STRAP_TRES_CADENAS != 0;
        let (pedidas, maximo) = if self.es_7663() {
            (byte(0x1b0) & 7, 2)
        } else {
            (byte(0x34) >> 4, if tres { 3 } else { 4 })
        };
        self.cadenas = if pedidas == 0 || pedidas > maximo { maximo } else { pedidas };
        // 1: 5 GHz; 2: 2,4 GHz; si no, las dos.
        let bandas = if self.es_7663() { 0 } else { (byte(0x3e) >> 4) & 3 };
        self.g2 = bandas != 1 && self.t.chip() != 0x7611;
        self.g5 = bandas != 2 || self.t.chip() == 0x7611;
        let cuerpo = ordenes::calibracion(self.es_7663(), &ee);
        self.mcu
            .pedir(&mut self.t, Orden::Ext(CALIBRACION), &cuerpo, PLAZO_ARRANQUE)
            .map_err(|f| f.en("cargar la calibración"))?;
        Ok(())
    }

    /// Los registros del MAC que el firmware no pone.
    fn iniciar_mac(&mut self) -> Result<(), Fallo> {
        let m = self.t.mapa();
        let t = &mut self.t;
        t.poner(m.cfg + r::CFG_CCR, if m.es_7663 { r::CCR_BANDA0 } else { r::CCR_BANDA0 | r::CCR_BANDA1 });
        t.cambiar(m.tmac + r::TMAC_TRCR0, 0xf << 28, 2 << 30);
        // Final de ráfaga con OFDM de 24 y BAR con OFDM de 6.
        t.escribir(m.agg + r::AGG_ACR, 1 << 2 | 1 << 1 | 0x49 << 4 | 0x4b << 20);
        t.escribir(m.agg + r::AGG_ARUCR, 0x1111_2227);
        t.escribir(m.agg + r::AGG_ARDCR, 0x1111_1111);
        // Todo lo recibido al anfitrión y no al MCU.
        t.cambiar(m.wf_dma + r::DMA_RCFR0, r::RCFR0_TDLS | r::RCFR0_MCU_GESTION | 0xf << 24, 2 << 24 | 2 << 26);
        t.cambiar(m.tmac + r::TMAC_CTCR0, 0x3f | 0xf << 12, 0x3f | 3 << 12 | 1 << 17 | 1 << 18);
        t.poner(m.agg + r::AGG_SCR, 1 << 3);
        t.escribir(m.agg + r::AGG_ARCR, 2 << 8 | 1 << 16 | 1 << 19 | 4 << 20);
        t.poner(m.rmac + 0x3c4, 1 << 30);
        t.poner(m.rmac + 0x380, 1 << 30);
        // Tramas 802.11 enteras, sin informes de recepción sueltos.
        t.cambiar(m.wf_dma + r::DMA_DCR0, 0x3fff << 2 | 1 << 16 | 1 << 19, 3072 << 2 | 1 << 17);
        t.quitar(m.pf + r::PF_PFCR, 1 << 9);
        t.poner(m.mib + r::MIB_SCR0, 1 << 21);
        if m.es_7663 {
            t.escribir(m.agg + 0x160, 0x5c34_1c02);
            t.escribir(m.agg + 0x164, 0x7070_8040);
        }
        for fila in 0..=self.reservada() {
            self.actualizar_fila(fila);
        }
        self.ext(PROTECCION, &comunes::umbral_rts(0, self.rts))?;
        self.mcu
            .pedir(&mut self.t, Orden::Ext(id::WTBL), &ordenes::vaciar_tabla(), PLAZO)
            .map(|_| ())
    }

    /// Carga el firmware y deja el MAC configurado.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        self.t.preparar().map_err(|f| f.en("preparar el chip"))?;
        self.mcu.reiniciar();
        let revision = self.t.leer(self.t.mapa().hw + r::HW_REV) as u8;
        self.diario.anotar(format!("{} revisión {:#04x}", self.nombre(), revision));
        self.cargar()?;
        self.calibrar()?;
        if self.mac == [0; 6] || self.mac == [0xff; 6] || trama::es_grupo(&self.mac) {
            let t = ahora().to_le_bytes();
            self.mac = [0x02, t[0], t[1], t[2], t[3], t[4]];
            self.diario.avisar("la memoria de fábrica no tiene una MAC válida: se usa una local");
        }
        self.iniciar_mac()
    }

    // --- Radio --------------------------------------------------------------------

    pub fn sirve(&self, banda: Banda) -> bool {
        match banda {
            Banda::G2 => self.g2,
            Banda::G5 => self.g5,
            Banda::G6 => false,
        }
    }

    /// Potencia por cadena en medios dBm: la de la región menos lo que suman
    /// las antenas.
    fn potencia(&self, canal: &Canal) -> u8 {
        aire::por_cadena(aire::tope(self.region.as_ref(), canal), self.cadenas).max(0) as u8
    }

    fn tiempos(&mut self, canal: &Canal) {
        let m = self.t.mapa();
        let cinco = canal.banda != Banda::G2;
        let corta = cinco || self.vifs.iter().flatten().all(|v| v.enlace.ranura_corta);
        let ranura: u32 = if corta { 9 } else { 20 };
        let sifs: u32 = if cinco { 16 } else { 10 };
        let t = &mut self.t;
        t.poner(m.arb + r::ARB_SCR, r::ARB_TX0_RX0);
        t.escribir(m.tmac + r::TMAC_CDTR, 231 | 48 << 16);
        t.escribir(m.tmac + r::TMAC_ODTR, 60 | 28 << 16);
        t.escribir(m.tmac + r::TMAC_ICR0, 360 | 2 << 10 | sifs << 16 | ranura << 24);
        let fin: u32 = if ranura < 20 { 0x49 } else { 0x03 };
        t.cambiar(m.agg + r::AGG_ACR, 0xfff << 4, fin << 4);
        t.quitar(m.arb + r::ARB_SCR, r::ARB_TX0_RX0);
    }

    pub fn sintonizar(&mut self, canal: &Canal, motivo: u8) -> Result<(), Fallo> {
        if !self.sirve(canal.banda) {
            return Err(Fallo::no_soportado(&format!("el canal de {} MHz", canal.primario)));
        }
        let cuerpo = ordenes::canal(canal, self.es_7663(), self.cadenas, motivo, self.potencia(canal));
        self.ext(CANAL, &cuerpo).map_err(|f| f.en("cambiar de canal"))?;
        self.canal = Some(*canal);
        self.tiempos(canal);
        Ok(())
    }

    fn canal_de_fabrica(&self) -> Option<Canal> {
        Canal::de_20(if self.g2 { 2412 } else { 5180 })
    }

    pub fn encender_radio(&mut self) -> Result<(), Fallo> {
        self.ext(ENERGIA, &comunes::despierto(0))?;
        self.ext(MAC, &comunes::mac(0, true)).map_err(|f| f.en("encender el MAC"))?;
        self.ext(PROTECCION, &comunes::umbral_rts(0, self.rts))?;
        let canal = self.canal_de_fabrica().ok_or_else(|| Fallo::no_soportado("un equipo sin banda que servir"))?;
        let cuerpo = ordenes::canal(&canal, self.es_7663(), self.cadenas, ordenes::CAMBIO_NORMAL, self.potencia(&canal));
        self.ext(RUTA_RX, &cuerpo).map_err(|f| f.en("preparar la recepción"))?;
        self.sintonizar(&canal, ordenes::CAMBIO_NORMAL)?;
        self.ext(id::POTENCIA, &ordenes::potencia_por_tasa())?;
        self.encendida = true;
        self.aplicar_filtro();
        Ok(())
    }

    pub fn apagar_radio(&mut self) -> Result<(), Fallo> {
        if let Err(f) = self.dejar_de_vigilar() {
            self.diario.avisar(format!("parar el detector de radar: {}", f));
        }
        self.encendida = false;
        self.ext(MAC, &comunes::mac(0, false))
    }

    /// Qué tramas deja pasar la radio: un bit puesto las descarta.
    pub fn aplicar_filtro(&mut self) {
        let f = self.filtro;
        let monitor = self.vifs.iter().flatten().any(|v| v.modo == Modo::Monitor);
        let punto = self.vifs.iter().flatten().any(|v| v.modo == Modo::PuntoAcceso);
        let otra_mac = self.recorrido.as_ref().is_some_and(|x| x.que.mac != [0; 6]);
        let mut v = r::RFCR_STBC_MULTI | r::RFCR_CTL_NO_PEDIDO | r::RFCR_NDPA | r::RFCR_DUPLICADA;
        if !f.fcs_mal && !monitor {
            v |= r::RFCR_FCSFAIL;
        }
        if !f.control && !monitor {
            v |= r::RFCR_CTS | r::RFCR_RTS | r::RFCR_CTL_RSV | r::RFCR_REPORTE;
        }
        if !f.ajenas && !monitor && !otra_mac {
            v |= r::RFCR_OTRA_UC | r::RFCR_OTRO_TIM;
        }
        // El punto solo necesita las balizas vecinas si el servicio las pide.
        if !f.otras_balizas && !monitor && punto && self.recorrido.is_none() {
            v |= r::RFCR_OTRA_BALIZA;
        }
        if !f.sondas && !punto && !monitor {
            v |= r::RFCR_PROBEREQ;
        }
        let base = self.t.mapa().rmac;
        self.t.escribir(base + r::RFCR, v);
        if f.control || monitor {
            self.t.quitar(base + r::RFCR1, r::RFCR1_CONTROL);
        } else {
            self.t.poner(base + r::RFCR1, r::RFCR1_CONTROL);
        }
    }

    // --- Interfaz -----------------------------------------------------------------

    pub fn indice(&self, id_servicio: u8) -> Option<usize> {
        self.vifs.iter().position(|v| v.as_ref().is_some_and(|v| v.id == id_servicio))
    }

    pub fn canal_de(&self, indice: usize) -> Option<Canal> {
        let c = self.vifs.get(indice)?.as_ref()?.contexto?;
        self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)
    }

    pub fn poner_aparato(&mut self, indice: usize, mac: &Mac, activo: bool) -> Result<(), Fallo> {
        self.ext(APARATO, &comunes::aparato(indice as u8, 0, activo, mac))
    }

    pub fn propia_de(&self, indice: usize) -> Result<ordenes::Propia, Fallo> {
        let v = self.vifs.get(indice).and_then(Option::as_ref).ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, "no hay esa interfaz"))?;
        Ok(ordenes::Propia { indice: indice as u8, punto: v.modo == Modo::PuntoAcceso, bssid: v.enlace.bssid, aid: v.enlace.aid })
    }

    /// Pone (o actualiza) o quita el BSS de la interfaz, con su fila de grupo.
    pub fn poner_bss(&mut self, indice: usize, activo: bool) -> Result<(), Fallo> {
        let banda = self.canal_de(indice).or_else(|| self.canal_de_fabrica()).map(|c| c.banda).unwrap_or(Banda::G2);
        let propia_fila = self.fila_propia(indice);
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (punto, era, id_servicio, wmm, grupo_wmm) = (v.modo == Modo::PuntoAcceso, v.bss, v.id, v.wmm(), v.enlace.wmm);
        let fila = self
            .pares
            .iter()
            .find(|p| !punto && p.puesta && p.datos.interfaz == id_servicio)
            .map(|p| p.fila)
            .unwrap_or(propia_fila);
        let cuerpo = ordenes::bss(&ordenes::Bss {
            indice: indice as u8,
            activo,
            punto,
            bssid: v.enlace.bssid,
            fila,
            intervalo: if v.enlace.intervalo == 0 { 100 } else { v.enlace.intervalo },
            dtim: v.enlace.dtim.max(1),
            wmm,
            banda,
            vht: banda == Banda::G5,
        });
        let edca = v.enlace.edca;
        self.ext(BSS, &cuerpo).map_err(|f| f.en(if activo { "poner el BSS" } else { "quitar el BSS" }))?;
        if let Some(v) = self.vifs.get_mut(indice).and_then(Option::as_mut) {
            v.bss = activo;
        }
        let propia = self.propia_de(indice)?;
        if activo {
            // Solo al crearlo: reponer la fila borraría las claves de grupo.
            if !era {
                self.registrar(&propia, propia_fila, None, true).map_err(|f| f.en("registrar la fila de grupo"))?;
            }
            // Sin parámetros del punto se quedan los del chip.
            if grupo_wmm || edca.iter().any(|e| e.aifsn != 0) {
                self.poner_edca(indice)?;
            }
        } else if era {
            self.borrar(&propia, propia_fila, None)?;
        }
        Ok(())
    }

    /// Pone una fila en la tabla y su registro en el firmware.
    fn registrar(&mut self, p: &ordenes::Propia, fila: u16, otra: Option<&ordenes::Otra>, nueva: bool) -> Result<(), Fallo> {
        let registro = ordenes::estacion(p, fila, otra, ordenes::AUTORIZADA, nueva);
        let tabla = ordenes::fila(p, fila, otra, true);
        if self.es_7663() {
            self.ext(ESTACION, &ordenes::con_tabla(registro, &tabla))
        } else {
            self.ext(id::WTBL, &tabla)?;
            self.ext(ESTACION, &registro)
        }
    }

    pub fn borrar(&mut self, p: &ordenes::Propia, fila: u16, otra: Option<&ordenes::Otra>) -> Result<(), Fallo> {
        let registro = ordenes::estacion(p, fila, otra, ordenes::DESCONECTADA, false);
        let tabla = ordenes::fila(p, fila, otra, false);
        if self.es_7663() {
            self.ext(ESTACION, &ordenes::con_tabla(registro, &tabla))
        } else {
            self.ext(ESTACION, &registro)?;
            self.ext(id::WTBL, &tabla)
        }
    }

    pub fn poner_edca(&mut self, indice: usize) -> Result<(), Fallo> {
        let Some(v) = self.vifs.get(indice).and_then(Option::as_ref) else { return Ok(()) };
        let (edca, wmm) = (v.enlace.edca, v.wmm());
        for (acceso, p) in edca.iter().enumerate() {
            self.ext(id::EDCA, &ordenes::edca(wmm * 4 + acceso as u8, p))?;
        }
        Ok(())
    }

    /// Lleva al chip una estación: entra en la tabla al asociarse.
    pub fn mandar_estacion(&mut self, n: usize) -> Result<(), Fallo> {
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let indice = self.indice(par.datos.interfaz).ok_or_else(|| Fallo::nuevo(controlador::Causa::Argumento, "no hay esa interfaz"))?;
        let propia = self.propia_de(indice)?;
        let Some(par) = self.pares.get(n) else { return Ok(()) };
        let asociada = par.estado >= EstadoEstacion::Asociada;
        if !asociada && !par.puesta {
            return Ok(());
        }
        let Some(enlace) = par.datos.enlaces.first().cloned() else {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, "una estación sin ningún enlace"));
        };
        let (fila, puesta, aid, wmm) = (par.fila, par.puesta, par.datos.aid, par.datos.wmm);
        let otra = ordenes::Otra { mac: enlace.mac, aid, wmm, enlace: &enlace };
        if !asociada {
            self.borrar(&propia, fila, Some(&otra))?;
        } else if !puesta {
            self.registrar(&propia, fila, Some(&otra), true).map_err(|f| f.en("registrar la estación"))?;
        } else {
            // Solo el registro: reponer la fila borraría sus claves.
            self.ext(ESTACION, &ordenes::estacion(&propia, fila, Some(&otra), ordenes::AUTORIZADA, false))?;
        }
        if let Some(p) = self.pares.get_mut(n) {
            p.puesta = asociada;
        }
        if !propia.punto && puesta != asociada {
            self.poner_bss(indice, true)?;
        }
        Ok(())
    }

    pub fn soltar_estacion(&mut self, n: usize) -> Result<(), Fallo> {
        if n >= self.pares.len() {
            return Ok(());
        }
        let par = self.pares.remove(n);
        let Some(enlace) = par.datos.enlaces.first().filter(|_| par.puesta) else { return Ok(()) };
        let Some(indice) = self.indice(par.datos.interfaz) else { return Ok(()) };
        let propia = self.propia_de(indice)?;
        let otra = ordenes::Otra { mac: enlace.mac, aid: par.datos.aid, wmm: par.datos.wmm, enlace };
        let r = self.borrar(&propia, par.fila, Some(&otra));
        self.actualizar_fila(par.fila);
        r
    }

    /// Escribe la clave de una fila en la tabla (`None` la quita). El chip pone
    /// y quita la cabecera y los números de paquete.
    pub fn clave_en_fila(&mut self, fila: u16, material: Option<(u8, u8, &[u8; 32])>) -> Result<(), Fallo> {
        let m = self.t.mapa();
        let actualizar = m.wtbl_off + r::WTBL_UPDATE;
        let base = self.t.mapa().wtbl + u32::from(fila) * r::WTBL_FILA;
        esperar(&mut self.t, "que la tabla de estaciones esté libre", 5_000, actualizar, r::UPDATE_OCUPADO, 0)?;
        let (cifrado, indice, datos) = material.map_or((0, 0, &[0u8; 32]), |(c, i, d)| (c, i, d));
        self.t.cambiar(base + 8, r::W2_TIPO_CLAVE, u32::from(cifrado) << 4);
        for (i, palabra) in datos.chunks_exact(4).enumerate() {
            let v = u32::from_le_bytes([palabra[0], palabra[1], palabra[2], palabra[3]]);
            self.t.escribir(base + r::WTBL_CLAVE + i as u32 * 4, v);
        }
        let mut w0 = self.t.leer(base) & !(r::W0_INDICE_CLAVE | r::W0_CLAVE_RX);
        if material.is_some() {
            w0 |= r::W0_CLAVE_RX | u32::from(indice & 3) << 23;
        }
        let w1 = self.t.leer(base + 4);
        self.t.escribir(m.wtbl_on + r::WTBL_RICR0, w0);
        self.t.escribir(m.wtbl_on + r::WTBL_RICR1, w1);
        self.t.escribir(actualizar, u32::from(fila) | r::UPDATE_RXINFO);
        esperar(&mut self.t, "que la tabla tome la clave", 5_000, actualizar, r::UPDATE_OCUPADO, 0).map(|_| ())
    }

    /// Pone la cadena de tasas de una fila: el chip baja por ella al reintentar,
    /// dos veces en cada puesto. La primera va dos puestos (el de prueba y el
    /// suyo) y las demás, dos cada una.
    pub fn poner_tasas(&mut self, fila: u16, cadena: &[(u16, u8); 4]) -> Result<(), Fallo> {
        let m = self.t.mapa();
        let actualizar = m.wtbl_off + r::WTBL_UPDATE;
        let base = self.t.mapa().wtbl + u32::from(fila) * r::WTBL_FILA;
        esperar(&mut self.t, "que la tabla de estaciones esté libre", 5_000, actualizar, r::UPDATE_OCUPADO, 0)?;
        let [a, b, c, d] = cadena.map(|x| u64::from(x.0 & 0xfff));
        let ancho = u32::from(cadena[3].1);
        // El puesto en que el ancho deja de ser el de las primeras.
        let (mut cambio, mut antes) = (0u32, cadena[0].1);
        for (i, puesto) in [(1usize, 3u32), (2, 5), (3, 7)] {
            if antes != 0 {
                cambio = puesto;
                antes = cadena[i].1;
            }
        }
        // Ocho puestos de doce bits: prueba, primera, segunda dos veces, y así.
        let puestos = [a, a, b, b, c, c, d, d];
        let mut palabras = [0u32; 3];
        for (i, v) in puestos.into_iter().enumerate() {
            let bit = i * 12;
            let corrido = v << (bit % 32);
            if let Some(p) = palabras.get_mut(bit / 32) {
                *p |= corrido as u32;
            }
            if let Some(p) = palabras.get_mut(bit / 32 + 1) {
                *p |= (corrido >> 32) as u32;
            }
        }
        let w5 = self.t.leer(base + 5 * 4) & !r::W5_CUENTAS_Y_ANCHO;
        let w5 = w5 | ancho << 12 | if cambio > 0 { cambio - 1 } else { 7 } << 5;
        self.t.escribir(m.wtbl_on + r::WTBL_RIUCR0, w5);
        for (i, p) in palabras.into_iter().enumerate() {
            self.t.escribir(m.wtbl_on + r::WTBL_RIUCR0 + 4 + 4 * i as u32, p);
        }
        self.t.escribir(actualizar, u32::from(fila) | r::UPDATE_TASAS | r::UPDATE_CUENTA);
        self.t.cambiar(base + 27 * 4, 3 << 5, ancho << 5);
        esperar(&mut self.t, "que la tabla tome las tasas", 5_000, actualizar, r::UPDATE_OCUPADO, 0).map(|_| ())
    }

    // --- Envíos -------------------------------------------------------------------

    /// Pide el estado de un envío: devuelve el número con que volverá.
    pub fn marcar(&mut self, marca: u32, estacion: Option<u16>) -> u8 {
        if marca == 0 && estacion.is_none() {
            return 0;
        }
        let n = self.siguiente_marca;
        self.siguiente_marca = if n >= 127 { 1 } else { n + 1 };
        self.marcas[usize::from(n)] = Some((marca, estacion));
        n
    }

    /// Una sonda de la búsqueda.
    fn mandar_sonda(&mut self, indice: usize, banda: Banda, sonda: &[u8]) {
        let tasa = mac::tasa(banda, 0, None);
        let envio = mac::Envio {
            wcid: self.fila_propia(indice),
            omac: indice as u8,
            cola: COLA_GESTION,
            paquete: mac::PAQUETE_CT,
            protegida: false,
            bip: false,
            sin_acuse: true,
            agregable: false,
            tasa: Some((&tasa, 1)),
            cadena: 0,
            rts: false,
            ldpc: false,
            marca: 0,
        };
        let Some(txd) = mac::txd(&envio, sonda) else { return };
        // Si la cola está llena, la búsqueda sigue escuchando.
        let _ = self.t.transmitir(&txd, sonda, &DatosEnvio { acceso: Acceso::Voz, vif: indice as u8, gestion: true, cifrada: false });
    }

    // --- Capacidades --------------------------------------------------------------

    pub fn banda(&self, banda: Banda) -> CapacidadesBanda {
        let flujos = self.cadenas.clamp(1, 4);
        let ht = aire::Ht { flujos, ancho40: true, ldpc: true, stbc_tx: flujos > 1, amsdu_larga: false, densidad: 4 }.armar();
        let vht = (banda == Banda::G5)
            .then(|| aire::Vht { flujos, ancho160: false, ldpc: true, stbc_tx: flujos > 1, mpdu_larga: false, beamformee: false }.armar());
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
        let bandas = [Banda::G2, Banda::G5].into_iter().filter(|b| self.sirve(*b)).map(|b| self.banda(b)).collect();
        let antenas = (1u8 << self.cadenas.clamp(1, 4)) - 1;
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: if self.vigila_radar() { descarga::RADAR } else { 0 },
            radar_ancho_max: self.vigila_radar().then_some(Ancho::M80),
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR,
            bandas,
            cifrados: alloc::vec![
                Cifrado::Wep40,
                Cifrado::Wep104,
                Cifrado::Tkip,
                Cifrado::Ccmp128,
                Cifrado::Ccmp256,
                Cifrado::Gcmp128,
                Cifrado::Gcmp256,
            ],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 }],
            antenas_tx: antenas,
            antenas_rx: antenas,
            intentos_tasa: 4,
            nombres_por_busqueda: 4,
            extra_busqueda: 300,
            ventana_rx: 64,
            ventana_tx: 64,
            mtu_maximo: 2304,
            max_estaciones: self.estaciones(),
            ..Capacidades::default()
        }
    }

    // --- Reloj y búsqueda ---------------------------------------------------------

    pub fn armar_reloj(&mut self, plazo: i64) {
        let Some(reloj) = &self.reloj else { return };
        self.avisos.cancelar(AVISO_RELOJ);
        let r = reloj.armar(plazo, 1_000_000).is_ok()
            && self.avisos.observar(AVISO_RELOJ, reloj, senales::VENCIDO, modo_espera::UNA_VEZ).is_ok();
        if !r {
            self.diario.avisar("el temporizador no se pudo armar: la búsqueda va al paso de la vigilancia");
            self.reloj = None;
        }
    }

    fn solo_escuchar(&self, mhz: u16) -> bool {
        self.region.as_ref().is_some_and(|r| {
            r.canales.iter().find(|c| c.mhz == mhz).is_none_or(|c| c.limites & (limite::SOLO_ESCUCHAR | limite::APAGADO) != 0)
        })
    }

    pub fn seguir_recorrido(&mut self) {
        let Some(mut rec) = self.recorrido.take() else { return };
        let Some((mhz, sondable)) = rec.canales.pop_front() else {
            self.volver_al_canal();
            self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: false });
            return;
        };
        let Some(canal) = Canal::de_20(mhz).filter(|c| self.sirve(c.banda)) else {
            self.recorrido = Some(rec);
            self.avisarse();
            return;
        };
        if let Err(f) = self.sintonizar(&canal, ordenes::CAMBIO_BUSQUEDA) {
            self.diario.avisar(format!("buscar en {} MHz: {}", mhz, f));
            self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: true });
            self.volver_al_canal();
            return;
        }
        let activa = sondable && !rec.que.nombres.is_empty() && !self.solo_escuchar(mhz);
        if activa {
            let banda = self.banda(canal.banda);
            let indice = self.busca;
            let mac = self.vifs.get(indice).and_then(Option::as_ref).map(|v| v.mac).unwrap_or(self.mac);
            for nombre in rec.que.nombres.clone().iter().take(4) {
                let t = rec.sonda(mac, nombre, &banda);
                self.mandar_sonda(indice, canal.banda, &t);
            }
        }
        let ms = if activa { rec.que.activa_ms.max(20) } else { rec.que.pasiva_ms.max(100) };
        rec.plazo = ahora().saturating_add(i64::from(ms) * 1_000_000);
        self.armar_reloj(rec.plazo);
        self.recorrido = Some(rec);
    }

    pub fn detener_busqueda(&mut self, avisar: bool) {
        let Some(rec) = self.recorrido.take() else { return };
        self.volver_al_canal();
        if avisar {
            self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: true });
        }
    }

    pub fn volver_al_canal(&mut self) {
        self.aplicar_filtro();
        let canal = (0..self.vifs.len()).find_map(|i| self.canal_de(i));
        if let Some(c) = canal
            && let Err(f) = self.sintonizar(&c, ordenes::CAMBIO_NORMAL)
        {
            self.diario.avisar(format!("volver al canal: {}", f));
        }
    }

    pub fn dejar_de_permanecer(&mut self) {
        if let Some((interfaz, _)) = self.permanencia.take() {
            self.eventos.push(Evento::FinProteccion { interfaz });
            if self.recorrido.is_none() {
                self.volver_al_canal();
            }
        }
    }

    // --- Lo que llega -------------------------------------------------------------

    fn recibir(&mut self, p: &[u8], n: &mut Novedades) {
        let monitor = self.vifs.iter().flatten().find(|v| v.modo == Modo::Monitor).map(|v| v.id);
        let antenas = (1u8 << self.cadenas.clamp(1, 4)) - 1;
        let Some(mut rx) = mac::leer_trama(p, antenas, monitor.is_some()) else {
            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(1);
            return;
        };
        self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
        self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(rx.trama.datos.len() as u64);
        if self.recorrido.is_some() {
            rx.trama.marcas |= recibida::EN_BUSQUEDA;
        }
        let destino = trama::Cabecera::de(&rx.trama.datos).map(|c| (c.direccion1(), c.direccion2()));
        let par = self.pares.iter_mut().find(|x| x.fila == rx.wcid || destino.is_some_and(|(_, de)| de == x.datos.mac));
        if let Some(x) = par {
            rx.trama.estacion = Some(x.datos.id);
            rx.trama.interfaz = Some(x.datos.interfaz);
            x.ultima = ahora();
            if rx.trama.senal != 0 {
                x.senal = if x.senal == 0 { rx.trama.senal } else { ((i16::from(x.senal) * 7 + i16::from(rx.trama.senal)) / 8) as i8 };
            }
            if rx.trama.tasa.is_some() {
                x.tasa_rx = rx.trama.tasa;
            }
        } else if let Some((a, _)) = destino {
            rx.trama.interfaz = self.vifs.iter().flatten().find(|v| v.mac == a).map(|v| v.id);
        }
        if monitor.is_some() {
            rx.trama.interfaz = monitor;
        }
        n.tramas.push(rx.trama);
    }

    fn estados(&mut self, p: &[u8], n: &mut Novedades) {
        for e in mac::leer_estados(p) {
            let Some((marca, estacion)) = self.marcas.get_mut(usize::from(e.marca)).and_then(Option::take) else { continue };
            if let Some(x) = self.pares.iter_mut().find(|x| Some(x.datos.id) == estacion) {
                if e.tasa.is_some() {
                    x.tasa_tx = e.tasa;
                }
                x.reintentos = x.reintentos.saturating_add(u64::from(e.intentos.saturating_sub(1)));
                if !e.acusada {
                    x.fallidas = x.fallidas.saturating_add(1);
                }
            }
            n.enviadas.push(Enviada {
                marca,
                estacion,
                acusada: e.acusada,
                tasa: e.tasa,
                intentos: e.intentos.max(1),
                tramas: 1,
                acusadas: u16::from(e.acusada),
                ..Enviada::default()
            });
        }
    }

    /// Un evento del MCU sin pedir: de ellos solo importa el del radar.
    fn evento(&mut self, p: &[u8]) {
        let generacion = Generacion::Connac1;
        let Some(e) = mcu::leer_evento(generacion, p) else { return };
        if e.eid != radar::EVENTO_EXTENDIDO || e.ext != radar::EXTENDIDO_RADAR {
            return;
        }
        // La banda y si fue un pulso largo, de repetición constante o escalonada.
        let Some(r) = p.get(generacion.cabecera_evento()..generacion.cabecera_evento() + 4) else { return };
        if r[1..].iter().all(|x| *x == 0) {
            return;
        }
        if let Some(mhz) = self.radar_visto(r[0]) {
            self.eventos.push(Evento::Radar { mhz });
        }
    }

    /// El MT7663 no tiene detector de radar.
    fn vigila_radar(&self) -> bool {
        !self.es_7663() && self.sirve(Banda::G5)
    }

    fn procesar(&mut self, p: &[u8], n: &mut Novedades) {
        match tarjeta::clase(p) {
            Some(tarjeta::CLASE_EVENTO) => self.evento(p),
            Some(tarjeta::CLASE_DATOS | tarjeta::CLASE_DATOS_DEL_MCU) => self.recibir(p, n),
            Some(tarjeta::CLASE_ESTADO) => self.estados(p, n),
            // Los eventos sin pedir (registro, temperatura) no cambian nada.
            _ => {}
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
        let llegada = self.t.recoger();
        for p in &llegada.paquetes {
            self.procesar(p, &mut n);
        }
        // Los que llegaron mientras se esperaba la respuesta de una orden.
        for p in core::mem::take(&mut self.mcu.sueltos) {
            self.evento(&p);
        }
        n.hay_lugar = llegada.hay_lugar;
        if llegada.errores != 0 {
            self.rearrancar = Some(format!("el firmware dio el error {:#010x}", llegada.errores));
        }
        if self.mcu.sin_respuesta >= 3 && self.rearrancar.is_none() {
            self.rearrancar = Some(String::from("el MCU dejó de contestar"));
        }
        if self.t.presente() {
            if let Some(motivo) = self.rearrancar.take() {
                self.rearrancar_firmware(motivo);
            }
            self.vigilar();
        }
        n.eventos = core::mem::take(&mut self.eventos);
        n
    }

    /// Olvida todo lo puesto en el firmware (tras reiniciarlo).
    pub fn olvidar(&mut self) {
        self.vigia = None;
        self.vifs = [None, None, None, None];
        self.pares.clear();
        self.contextos.clear();
        self.recorrido = None;
        self.permanencia = None;
        self.marcas = [None; 128];
        self.canal = None;
        self.encendida = false;
    }

    fn rearrancar_firmware(&mut self, motivo: String) {
        self.diario.avisar(format!("{}; {}. Se reinicia el chip.", motivo, self.t.resumen()));
        let encendida = self.encendida;
        self.olvidar();
        self.eventos.clear();
        self.rearranques = self.rearranques.saturating_add(1);
        if self.rearranques > MAX_REARRANQUES {
            self.t.detener();
            self.perdido = Some(format!("el chip se cayó {} veces seguidas; la última: {}", self.rearranques, motivo));
            self.diario.avisar("se deja el chip apagado: sigue cayéndose");
            return;
        }
        match self.arrancar().and_then(|()| if encendida { self.encender_radio() } else { Ok(()) }) {
            Ok(()) => self.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => {
                self.diario.avisar(format!("no volvió a arrancar: {}", f));
                self.perdido = Some(format!("{}", f));
            }
        }
    }

    fn vigilar(&mut self) {
        let t = ahora();
        match self.repasar_radar(t) {
            Ok(Some(c)) => match self.sintonizar(&c, ordenes::CAMBIO_NORMAL) {
                Ok(()) => self.eventos.push(Evento::CanalLibre { mhz: c.primario }),
                Err(f) => self.diario.avisar(format!("volver al canal tras oír los radares: {}", f)),
            },
            Ok(None) => {}
            Err(f) => self.diario.avisar(format!("vigilar radares: {}", f)),
        }
        if self.permanencia.is_some_and(|(_, hasta)| t >= hasta) {
            self.dejar_de_permanecer();
        }
        if self.recorrido.as_ref().is_some_and(|x| t >= x.plazo) {
            self.seguir_recorrido();
        }
        if self.rearrancar.is_none() && self.mcu.sin_respuesta == 0 && self.encendida && self.cuentas.rx_tramas > 0 {
            self.rearranques = 0;
        }
    }
}

impl Vigilante for Chip {
    fn detector(&self) -> radar::Detector {
        radar::Detector::Mt7615
    }

    fn vigia(&mut self) -> &mut Option<radar::Vigia> {
        &mut self.vigia
    }

    fn region_de_radar(&self) -> u8 {
        self.region.as_ref().map_or(0, |r| r.radar)
    }

    fn orden_de_radar(&mut self, m: radar::Mando) -> Result<(), Fallo> {
        match m {
            radar::Mando::Extendida(orden, cuerpo) => self.ext(orden, &cuerpo),
            radar::Mando::Unificada(..) => Err(Fallo::no_soportado("esa orden del detector de radar")),
        }
    }

    fn canal_de_la_banda(&self, rdd: u8) -> Option<Canal> {
        self.canal.filter(|_| rdd == 0)
    }

    fn punto_con_radar(&self) -> Option<(u8, Canal)> {
        if !self.vigila_radar() {
            return None;
        }
        self.vifs.iter().enumerate().find_map(|(i, v)| {
            v.as_ref().filter(|v| v.modo == Modo::PuntoAcceso && v.bss)?;
            let c = self.canal_de(i).filter(|c| radar::pide_vigilar(self.region.as_ref(), c))?;
            Some((0, c))
        })
    }
}
