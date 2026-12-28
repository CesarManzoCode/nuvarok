//! El estado del controlador y lo común de los dos buses: arranque del chip,
//! capacidades, búsqueda, permanencia en un canal y lo que llega del aparato.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{Interfaz, 
    Acceso, Baliza, Banda, Buscar, Canal, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion,
    EstadoEstacion, Evento, Mac, Modo, Novedades, Region, Reparto, Tasa, descarga, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};
use mediatek_wifi::connac::{self, paquete};
use mediatek_wifi::connac3;
use mediatek_wifi::mcu::{Generacion, Mcu, Orden, PLAZO, PLAZO_ARRANQUE, leer_evento};
use mediatek_wifi::registros::{esperar, hubo};
use mediatek_wifi::{aire, bytes, trama};

use crate::bus::{Transporte, es_siete};
use crate::ordenes::{self, id};
use crate::regs;

/// Interfaces propias a la vez.
pub const INTERFACES: usize = 4;
/// Las filas de la tabla: las 4 últimas de las 20 son de las interfaces.
const FILA_RESERVADA: u16 = 19;
/// Estaciones a la vez.
pub const ESTACIONES: u16 = 15;
/// El aviso con el que el controlador se llama a sí mismo.
const AVISO_SEGUIR: u32 = 3;
/// Trozos en que se descarga el firmware.
/// Plazo de una tanda de búsqueda antes de darla por perdida.
const PLAZO_BUSQUEDA_NS: i64 = 15_000_000_000;
/// Arranques seguidos del firmware antes de dar el chip por perdido.
const MAX_REARRANQUES: u32 = 3;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

/// Los archivos de firmware de cada chip: el parche de ROM y el de RAM.
fn firmware_de(chip: u16) -> Option<(&'static str, &'static str)> {
    Some(match chip {
        0x7961 => ("mediatek/WIFI_MT7961_patch_mcu_1_2_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7961_1.bin"),
        0x7920 => ("mediatek/WIFI_MT7961_patch_mcu_1a_2_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7961_1a.bin"),
        0x7922 => ("mediatek/WIFI_MT7922_patch_mcu_1_1_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7922_1.bin"),
        0x7902 => ("mediatek/WIFI_MT7902_patch_mcu_1_1_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7902_1.bin"),
        0x7925 => ("mediatek/mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin", "mediatek/mt7925/WIFI_RAM_CODE_MT7925_1_1.bin"),
        0x7927 => ("mediatek/mt7927/WIFI_MT6639_PATCH_MCU_2_1_hdr.bin", "mediatek/mt7927/WIFI_RAM_CODE_MT6639_2_1.bin"),
        _ => return None,
    })
}

/// Una interfaz propia; su lugar en `vifs` es el índice que conoce el chip.
pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub mac: Mac,
    pub enlace: Enlace,
    /// El contexto de canal al que está ligada.
    pub contexto: Option<u8>,
    /// El BSS está puesto en el firmware (asociada, o emitiendo).
    pub bss: bool,
    pub baliza: Option<Baliza>,
    /// El código de cifrado del BSS (solo lo pide el MT7925).
    pub cifrado: u8,
    /// Los AID con tramas esperando, un bit por cada uno.
    pub tim: [u8; 251],
    /// El número con que la conoce el chip como MAC propia.
    pub omac: u8,
    /// La radio del chip que la lleva: en el MT7927, 1 en 5 y 6 GHz.
    pub radio: u8,
    /// La dirección del MLD, si es un enlace de una conexión de varios, y su número.
    pub mld: Option<Mac>,
    pub enlace_id: u8,
    /// La estación cifra con WEP: la clave va también en la fila del punto y por
    /// ella salen las tramas para él.
    pub wep: bool,
}

/// Otra estación puesta.
pub struct Par {
    /// La interfaz del chip (índice en `vifs`) por la que habla con ella.
    pub bss: usize,
    pub fila: u16,
    pub datos: Estacion,
    pub estado: EstadoEstacion,
    pub senal: i8,
    pub tasa_rx: Option<Tasa>,
    pub tasa_tx: Option<Tasa>,
    pub ultima: i64,
    pub reintentos: u64,
    pub fallidas: u64,
    /// La última secuencia enviada de cada TID.
    pub secuencia: [u16; 8],
    /// Los TID en que se acordó juntar en A-MSDU al enviarle.
    pub junta: u8,
}

pub struct Fase {
    pub canales: Vec<u16>,
    pub activa: bool,
    pub ies: Vec<u8>,
}

/// Una búsqueda en marcha, partida en tandas de un solo tipo.
pub struct Busqueda {
    pub interfaz: u8,
    pub bss: u8,
    pub fases: VecDeque<Fase>,
    pub nombres: Vec<Vec<u8>>,
    pub bssid: Mac,
    pub mac_al_azar: Option<Mac>,
    pub secuencia: u8,
    pub plazo: i64,
}

/// La radio retenida en un canal para una interfaz.
pub struct Permanencia {
    pub bss: u8,
    pub interfaz: u8,
    pub ficha: u8,
    pub plazo: i64,
}

pub struct Chip<T: Transporte> {
    pub t: T,
    /// Es un MT7925: otro idioma de MCU y otros descriptores.
    pub siete: bool,
    pub mcu: Mcu,
    pub avisos: Avisos,
    pub diario: Diario,
    firmware: Firmware,
    pub mac: Mac,
    pub flujos: u8,
    pub g2: bool,
    pub g5: bool,
    pub g6: bool,
    ancho160: bool,
    pub ldpc: bool,
    stbc: bool,
    pub region: Option<Region>,
    /// Las tablas de potencia por país del firmware.
    pub clc: Vec<Vec<u8>>,
    pub encendida: bool,
    pub suspendida: bool,
    pub vifs: [Option<Vif>; INTERFACES],
    /// La interfaz de varios enlaces: sus `vifs` nacen con cada enlace.
    pub varias: Option<Interfaz>,
    /// Contextos ya ligados a enlaces que aún no tienen interfaz del chip.
    pub esperan: Vec<(u8, u8)>,
    /// El firmware sabe unirse por varios enlaces.
    pub mlo: bool,
    pub pares: Vec<Par>,
    pub contextos: Vec<(u8, Canal)>,
    pub busqueda: Option<Busqueda>,
    secuencia_busqueda: u8,
    pub permanencia: Option<Permanencia>,
    pub ficha_permanencia: u8,
    /// Los envíos de los que se pidió el estado: su marca y su estación.
    marcas: [Option<(u32, Option<u16>)>; 128],
    siguiente_marca: u8,
    pub eventos: Vec<Evento>,
    pub cuentas: Contadores,
    pub rearrancar: Option<String>,
    rearranques: u32,
    /// Por qué se dejó de intentar.
    pub perdido: Option<String>,
}

impl<T: Transporte> Chip<T> {
    pub fn nuevo(t: T, avisos: Avisos, diario: Diario, firmware: Firmware) -> Chip<T> {
        let siete = es_siete(t.chip().0);
        Chip {
            t,
            siete,
            mcu: Mcu::nuevo(if siete { Generacion::Connac3 } else { Generacion::Connac2 }),
            avisos,
            diario,
            firmware,
            mac: [0; 6],
            flujos: 2,
            g2: true,
            g5: true,
            g6: false,
            ancho160: false,
            ldpc: false,
            stbc: false,
            region: None,
            clc: Vec::new(),
            encendida: false,
            suspendida: false,
            vifs: [None, None, None, None],
            varias: None,
            esperan: Vec::new(),
            mlo: false,
            pares: Vec::new(),
            contextos: Vec::new(),
            busqueda: None,
            secuencia_busqueda: 0,
            permanencia: None,
            ficha_permanencia: 0,
            marcas: [None; 128],
            siguiente_marca: 3,
            eventos: Vec::new(),
            cuentas: Contadores::default(),
            rearrancar: None,
            rearranques: 0,
            perdido: None,
        }
    }

    // --- Órdenes ------------------------------------------------------------------

    /// Una orden unificada que el MCU acusa.
    pub fn uni(&mut self, orden: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.uni(&mut self.t, orden, cuerpo)
    }

    /// Una extendida que el MCU contesta.
    pub fn ext(&mut self, orden: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.pedir(&mut self.t, Orden::Ext(orden), cuerpo, PLAZO).map(|_| ())
    }

    /// Una orden de la que no se espera respuesta.
    pub fn ce(&mut self, orden: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.mandar(&mut self.t, Orden::Ce(orden), cuerpo)
    }

    // --- Arranque -----------------------------------------------------------------

    /// Reinicia la radio, carga el firmware y deja el MAC configurado.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let (chip, rev) = self.t.chip();
        let trozo = self.t.trozo();
        let Some((parche, ram)) = firmware_de(chip) else {
            return Err(Fallo::no_soportado(&format!("el MediaTek {:04x} (no es un MT7902, MT7920, MT7921, MT7922, MT7925 ni MT7927)", chip)));
        };
        self.t.preparar().map_err(|f| f.en("preparar el chip"))?;
        self.mcu.reiniciar();
        self.diario.anotar(format!("MT{:04x} revisión {:#04x}", chip, rev));
        let imagen = self.firmware.leer(parche)?;
        let texto = self.mcu.cargar_parche(&mut self.t, parche, &imagen, trozo).map_err(|f| f.en("cargar el parche"))?;
        self.diario.anotar(texto);
        self.t.tras_parche()?;
        let imagen = self.firmware.leer(ram)?;
        let texto = self.mcu.cargar_ram(&mut self.t, ram, &imagen, trozo, false).map_err(|f| f.en("cargar el firmware"))?;
        self.diario.anotar(texto);
        esperar(&mut self.t, "que el firmware arranque", 1_500_000, regs::CONN_ON_MISC, regs::MISC_FW_N9_RDY, regs::MISC_FW_N9_RDY)?;
        self.t.firmware_listo();
        self.preguntar_capacidades().map_err(|f| f.en("pedir las capacidades al firmware"))?;
        self.cargar_clc(&imagen).map_err(|f| f.en("leer las tablas del país"))?;
        // La calibración sale de la memoria del chip.
        if self.siete {
            self.w7_efuse()
        } else {
            self.mcu.pedir(&mut self.t, Orden::Ext(id::EXT_EFUSE_BUFFER), &[0, 1, 0, 0], PLAZO_ARRANQUE).map(|_| ())
        }
        .map_err(|f| f.en("cargar la calibración del chip"))?;
        if self.siete { self.w7_iniciar_mac(FILA_RESERVADA + 1)? } else { self.iniciar_mac()? }
        if chip == 0x7927 {
            self.w7_dos_radios().map_err(|f| f.en("repartir las dos radios"))?;
        }
        Ok(())
    }

    /// Un dato de la lista de capacidades.
    fn capacidad(&mut self, tipo: u32, dato: &[u8]) {
        match tipo {
            // Las páginas de envío (solo importan por SDIO).
            0 => self.t.recursos(dato),
            // La MAC.
            7 => {
                if let Some(m) = bytes::mac_en(dato, 0) {
                    self.mac = m;
                }
            }
            // Radio: flujos, códigos y bandas.
            8 if dato.len() >= 11 => {
                self.flujos = dato[4].clamp(1, 4);
                self.ldpc = dato[7] != 0;
                self.stbc = dato[8] != 0;
                self.g2 = dato[10] & 1 != 0;
                self.g5 = dato[10] & 2 != 0;
            }
            0x18 => self.g6 = dato.first().is_some_and(|v| *v != 0),
            // Capacidades del chip (MT7925): el bit 8 es el multienlace.
            0x20 if self.siete && dato.len() >= 8 => self.mlo = bytes::le32(dato, 0).is_some_and(|v| v & 1 << 8 != 0),
            _ => {}
        }
    }

    fn preguntar_capacidades(&mut self) -> Result<(), Fallo> {
        let cuerpo = if self.siete {
            self.w7_pedir_capacidades()?
        } else {
            let r = self.mcu.pedir(&mut self.t, Orden::Ce(id::CE_CAPACIDADES), &[], PLAZO)?;
            r.get(mediatek_wifi::mcu::CABECERA_EVENTO..).unwrap_or(&[]).to_vec()
        };
        let cuantos = bytes::le16(&cuerpo, 0).ok_or_else(|| Fallo::protocolo("respuesta de capacidades vacía"))?;
        let mut o = 4usize;
        for _ in 0..cuantos {
            // En el MT7925 la etiqueta y el largo (con la cabecera) son de 16
            // bits; en los demás, de 32 y sin ella.
            let (tipo, largo, cabecera) = if self.siete {
                let (Some(tipo), Some(largo)) = (bytes::le16(&cuerpo, o), bytes::le16(&cuerpo, o + 2)) else { break };
                let Some(dato) = largo.checked_sub(4) else { break };
                (u32::from(tipo), usize::from(dato), 4)
            } else {
                let (Some(tipo), Some(largo)) = (bytes::le32(&cuerpo, o), bytes::le32(&cuerpo, o + 4)) else { break };
                (tipo, largo as usize, 8)
            };
            o += cabecera;
            let Some(dato) = o.checked_add(largo).and_then(|fin| cuerpo.get(o..fin)) else { break };
            o += largo;
            self.capacidad(tipo, dato);
        }
        if self.mac == [0; 6] || trama::es_grupo(&self.mac) {
            return Err(Fallo::protocolo("el firmware no dio una dirección MAC válida"));
        }
        self.ancho160 = matches!(self.t.chip().0, 0x7922 | 0x7925 | 0x7927);
        Ok(())
    }

    pub fn limpiar_fila(&mut self, fila: u16) {
        if self.siete {
            return self.w7_limpiar_fila(fila);
        }
        mediatek_wifi::registros::Bus::escribir(&mut self.t, regs::WTBL_UPDATE, u32::from(fila) | regs::WTBL_ADM_COUNT_CLEAR);
        let _ = hubo(&mut self.t, 5_000, regs::WTBL_UPDATE, regs::WTBL_BUSY, 0);
    }

    fn iniciar_mac(&mut self) -> Result<(), Fallo> {
        use mediatek_wifi::registros::Bus;
        let t = &mut self.t;
        t.cambiar(regs::MDP_DCR1, regs::MAX_RX_LEN, 1536 << 3);
        // El chip separa las A-MSDU y entrega las tramas como 802.11.
        t.cambiar(regs::MDP_DCR0, regs::MDP_DCR0_RX_HDR_TRANS_EN, regs::MDP_DCR0_DAMSDU_EN);
        for fila in 0..=FILA_RESERVADA {
            self.limpiar_fila(fila);
        }
        let t = &mut self.t;
        t.cambiar(regs::TMAC_CTCR0, regs::CTCR0_REFTIME, 0x3f | regs::CTCR0_DDLMT_EN | regs::CTCR0_DDLMT_VHT_SMPDU_EN);
        t.poner(regs::RMAC_MIB_TIME0, regs::MIB_RXTIME_EN);
        t.poner(regs::RMAC_MIB_AIRTIME0, regs::MIB_RXTIME_EN);
        t.poner(regs::MIB_SCR1, regs::MIB_DUR_EN);
        t.cambiar(regs::DMA_DCR0, regs::MAX_RX_LEN | regs::DMA_DCR0_G5_EN, 1536 << 3);
        t.cambiar(regs::WTBLOFF_RSCR, regs::RSCR_RCPI_MODE | regs::RSCR_RCPI_PARAM, 3 << 24);
        self.ext(id::EXT_PROTECCION, &ordenes::umbral_rts(0x92b))
    }

    // --- Radio --------------------------------------------------------------------

    fn canales_del_chip(&self, banda: Banda) -> Vec<CanalChip> {
        aire::canales(banda, 20)
    }

    /// El país y los canales: la regla puesta, o todos los del chip.
    pub fn regla_de_canales(&self) -> ([u8; 2], Vec<controlador::familias::wifi::CanalPermitido>) {
        match &self.region {
            Some(r) => (r.pais, r.canales.clone()),
            None => {
                let todos = [(self.g2, Banda::G2), (self.g5, Banda::G5), (self.g6, Banda::G6)]
                    .into_iter()
                    .filter(|(hay, _)| *hay)
                    .flat_map(|(_, b)| self.canales_del_chip(b))
                    .map(|c| controlador::familias::wifi::CanalPermitido { mhz: c.mhz, potencia_max: c.potencia_max, limites: c.limites })
                    .collect();
                (*b"00", todos)
            }
        }
    }

    /// La regla del país entera: sus tablas, sus canales y el tope de cada
    /// tasa.
    pub fn mandar_canales(&mut self) -> Result<(), Fallo> {
        let (pais, lista) = self.regla_de_canales();
        self.mandar_clc(pais)?;
        if self.siete {
            self.w7_canales()?;
        } else {
            self.ce(id::CE_CANALES, &ordenes::canales_permitidos(pais, &lista))?;
        }
        self.mandar_potencias(pais)
    }

    pub fn encender_radio(&mut self) -> Result<(), Fallo> {
        if self.siete {
            // La radio ya está encendida: faltan la regla y el umbral de RTS.
            self.mandar_canales()?;
            self.w7_umbral_rts(0x92b)?;
            self.encendida = true;
            return Ok(());
        }
        self.ext(id::EXT_MAC, &ordenes::mac(true)).map_err(|f| f.en("encender el MAC"))?;
        self.mandar_canales()?;
        if let Some(c) = Canal::de_20(2412) {
            self.ext(id::EXT_RUTA_RX, &ordenes::canal_de_radio(&c, self.flujos, false, false)).map_err(|f| f.en("preparar la recepción"))?;
        }
        self.encendida = true;
        Ok(())
    }

    /// Olvida todo lo puesto en el firmware (tras reiniciarlo).
    pub fn olvidar(&mut self) {
        self.vifs = [None, None, None, None];
        self.varias = None;
        self.esperan.clear();
        self.pares.clear();
        self.contextos.clear();
        self.busqueda = None;
        self.permanencia = None;
        self.marcas = [None; 128];
        self.encendida = false;
    }

    // --- Capacidades --------------------------------------------------------------

    fn banda(&self, banda: Banda) -> CapacidadesBanda {
        let flujos = self.flujos;
        let ancho160 = self.ancho160 && banda != Banda::G2;
        let ht = (banda != Banda::G6).then(|| {
            aire::Ht { flujos, ancho40: true, ldpc: self.ldpc, stbc_tx: self.stbc, amsdu_larga: false, densidad: 5 }.armar()
        });
        let vht = (banda == Banda::G5)
            .then(|| aire::Vht { flujos, ancho160, ldpc: self.ldpc, stbc_tx: self.stbc, mpdu_larga: false, beamformee: false }.armar());
        CapacidadesBanda {
            banda,
            canales: self.canales_del_chip(banda),
            tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 },
            ht,
            vht,
            he: Some(aire::He { banda, flujos, ancho160 }.armar()),
            he_6ghz: (banda == Banda::G6).then(aire::he_6ghz),
            eht: self.siete.then(|| aire::Eht { banda, flujos, ancho160, ancho320: self.t.chip().0 == 0x7927 }.armar()),
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        let bandas = [(self.g2, Banda::G2), (self.g5, Banda::G5), (self.g6, Banda::G6)]
            .into_iter()
            .filter(|(hay, _)| *hay)
            .map(|(_, b)| self.banda(b))
            .collect();
        let antenas = (1u8 << self.flujos.min(7)) - 1;
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::BUSQUEDA | descarga::TASA | descarga::AHORRO,
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | if self.mlo { sabe::MULTIENLACE } else { 0 },
            // Dos enlaces, sin EMLSR (pediría tramas de cambio de modo).
            enlaces: if self.mlo { 2 } else { 1 },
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
            nombres_por_busqueda: 4,
            extra_busqueda: 300,
            ventana_rx: 64,
            ventana_tx: 64,
            mtu_maximo: 2304,
            max_estaciones: ESTACIONES,
            ..Capacidades::default()
        }
    }

    // --- Búsqueda -----------------------------------------------------------------

    /// Los elementos de la sonda de una banda: tasas, capacidades y lo que
    /// agrega el servicio.
    fn ies_de_sonda(&self, banda: Banda, extra: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        let b = self.banda(banda);
        if banda == Banda::G2 {
            v.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24, 50, 4, 0x30, 0x48, 0x60, 0x6c]);
        } else {
            v.extend_from_slice(&[1, 8, 0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]);
        }
        if let Some(ht) = b.ht {
            v.extend_from_slice(&[45, 26]);
            v.extend_from_slice(&ht);
        }
        if let Some(vht) = b.vht {
            v.extend_from_slice(&[191, 12]);
            v.extend_from_slice(&vht);
        }
        if let Some(he) = &b.he
            && he.len() < 255
        {
            v.extend_from_slice(&[255, he.len() as u8 + 1, 35]);
            v.extend_from_slice(he);
        }
        if let Some(c) = b.he_6ghz {
            v.extend_from_slice(&[255, 3, 59]);
            v.extend_from_slice(&c.to_le_bytes());
        }
        if v.len() + extra.len() <= 600 {
            v.extend_from_slice(extra);
        }
        v
    }

    pub fn empezar_busqueda(&mut self, que: &Buscar, bss: u8, mac_propia: Mac) -> Result<(), Fallo> {
        let mut fases = VecDeque::new();
        for (i, banda) in Banda::TODAS.into_iter().enumerate() {
            for activa in [true, false] {
                let canales: Vec<u16> = que
                    .canales
                    .iter()
                    .filter(|(mhz, sondable)| Banda::de_mhz(*mhz) == Some(banda) && (*sondable && !que.nombres.is_empty()) == activa)
                    .map(|(mhz, _)| *mhz)
                    .collect();
                for tanda in canales.chunks(64) {
                    let extra = que.extra.get(i).map(Vec::as_slice).unwrap_or(&[]);
                    fases.push_back(Fase { canales: tanda.to_vec(), activa, ies: if activa { self.ies_de_sonda(banda, extra) } else { Vec::new() } });
                }
            }
        }
        self.busqueda = Some(Busqueda {
            interfaz: que.interfaz,
            bss,
            fases,
            nombres: que.nombres.clone(),
            bssid: que.bssid,
            mac_al_azar: (que.mac != mac_propia && que.mac != [0; 6]).then_some(que.mac),
            secuencia: 0,
            plazo: 0,
        });
        self.seguir_busqueda()
    }

    /// Manda la tanda siguiente, o da la búsqueda por terminada.
    pub fn seguir_busqueda(&mut self) -> Result<(), Fallo> {
        let Some(mut b) = self.busqueda.take() else { return Ok(()) };
        let Some(fase) = b.fases.pop_front() else {
            self.eventos.push(Evento::FinBusqueda { interfaz: b.interfaz, cancelada: false });
            return Ok(());
        };
        self.secuencia_busqueda = (self.secuencia_busqueda + 1) & 0x7f;
        b.secuencia = self.secuencia_busqueda;
        b.plazo = ahora().saturating_add(PLAZO_BUSQUEDA_NS);
        let nombres: &[Vec<u8>] = if fase.activa { &b.nombres } else { &[] };
        let tanda = ordenes::Busqueda {
            secuencia: b.secuencia,
            bss: b.bss,
            nombres,
            canales: &fase.canales,
            ies: &fase.ies,
            bssid: b.bssid,
            mac_al_azar: b.mac_al_azar,
        };
        let r = if self.siete { self.w7_buscar(&tanda) } else { self.ce(id::CE_BUSCAR, &ordenes::buscar(&tanda)) };
        match r {
            Ok(()) => {
                self.busqueda = Some(b);
                Ok(())
            }
            Err(f) => {
                self.eventos.push(Evento::FinBusqueda { interfaz: b.interfaz, cancelada: true });
                Err(f.en("pedir la búsqueda"))
            }
        }
    }

    pub fn detener_busqueda(&mut self, avisar: bool) {
        let Some(b) = self.busqueda.take() else { return };
        let r = if self.siete {
            self.w7_cancelar_busqueda(b.secuencia, b.bss)
        } else {
            self.ce(id::CE_CANCELAR_BUSQUEDA, &ordenes::cancelar_busqueda(b.secuencia))
        };
        if let Err(f) = r {
            self.diario.avisar(format!("cancelar la búsqueda: {}", f));
        }
        if avisar {
            self.eventos.push(Evento::FinBusqueda { interfaz: b.interfaz, cancelada: true });
        }
    }

    // --- Permanencia --------------------------------------------------------------

    pub fn dejar_de_permanecer(&mut self) {
        let Some(p) = self.permanencia.take() else { return };
        let cuerpo = ordenes::dejar_de_permanecer(p.bss, p.ficha);
        if let Err(f) = self.mcu.mandar(&mut self.t, Orden::Uni(id::UNI_PERMANECER), &cuerpo) {
            self.diario.avisar(format!("soltar el canal: {}", f));
        }
        self.eventos.push(Evento::FinProteccion { interfaz: p.interfaz });
    }

    // --- Lo que llega -------------------------------------------------------------

    /// Pide el estado de un envío: devuelve el número con que volverá.
    pub fn marcar(&mut self, marca: u32, estacion: Option<u16>) -> u8 {
        if marca == 0 {
            return 0;
        }
        let n = self.siguiente_marca;
        self.siguiente_marca = if n >= 127 { 3 } else { n + 1 };
        self.marcas[usize::from(n)] = Some((marca, estacion));
        n
    }

    fn recibir(&mut self, p: &[u8], n: &mut Novedades) {
        let monitor = self.vifs.iter().flatten().find(|v| v.modo == Modo::Monitor).map(|v| v.id);
        let antenas = (1u8 << self.flujos.min(4)) - 1;
        let leer = if self.siete { connac3::leer_trama } else { connac::leer_trama };
        let Some(mut r) = leer(p, antenas, monitor.is_some()) else {
            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(1);
            return;
        };
        self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
        self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(r.trama.datos.len() as u64);
        if self.busqueda.is_some() {
            r.trama.marcas |= recibida::EN_BUSQUEDA;
        }
        let destino = trama::Cabecera::de(&r.trama.datos).map(|c| (c.direccion1(), c.direccion2()));
        // La fila de la tabla dice de quién es; si no, la dirección.
        let par = self.pares.iter_mut().find(|x| {
            x.fila == r.wcid || destino.is_some_and(|(_, de)| de == x.datos.mac || x.datos.enlaces.first().is_some_and(|e| e.mac == de))
        });
        if let Some(x) = par {
            r.trama.estacion = Some(x.datos.id);
            r.trama.interfaz = Some(x.datos.interfaz);
            // Con varios enlaces, de cuál llegó (por él se eligen las claves de grupo).
            if x.datos.multienlace {
                r.trama.enlace = x.datos.enlaces.first().map(|e| e.enlace);
            }
            x.ultima = ahora();
            if r.trama.senal != 0 {
                // Promedio móvil: la nueva pesa un octavo.
                x.senal = if x.senal == 0 { r.trama.senal } else { ((i16::from(x.senal) * 7 + i16::from(r.trama.senal)) / 8) as i8 };
            }
            if r.trama.tasa.is_some() {
                x.tasa_rx = r.trama.tasa;
            }
        } else if let Some((a, _)) = destino {
            r.trama.interfaz = self.vifs.iter().flatten().find(|v| v.mac == a || v.mld == Some(a)).map(|v| v.id);
        }
        if monitor.is_some() {
            r.trama.interfaz = monitor;
        }
        n.tramas.push(r.trama);
    }

    fn estados(&mut self, p: &[u8], n: &mut Novedades) {
        let estados = if self.siete { connac3::leer_estados(p, 2, 8) } else { connac::leer_estados(p) };
        for e in estados {
            if let Some(x) = self.pares.iter_mut().find(|x| x.fila == e.wcid) {
                if e.tasa.is_some() {
                    x.tasa_tx = e.tasa;
                }
                if !e.acusada {
                    x.fallidas = x.fallidas.saturating_add(1);
                }
            }
            let Some((marca, estacion)) = self.marcas.get_mut(usize::from(e.marca)).and_then(Option::take) else { continue };
            n.enviadas.push(Enviada { marca, estacion, acusada: e.acusada, tasa: e.tasa, intentos: 1, tramas: 1, acusadas: u16::from(e.acusada), ..Enviada::default() });
        }
    }

    fn evento(&mut self, p: &[u8]) {
        if self.siete {
            return self.w7_evento(p);
        }
        let Some(e) = leer_evento(Generacion::Connac2, p) else { return };
        let dato = |o: usize| bytes::byte(p, o);
        if e.opcion & 4 != 0 {
            match e.eid {
                // Concesión del canal pedido.
                0x27 if bytes::le16(p, 40) == Some(0) => {
                    if let Some(x) = &self.permanencia
                        && dato(44) == Some(x.bss)
                        && dato(45) == Some(x.ficha)
                    {
                        self.eventos.push(Evento::Protegido { interfaz: x.interfaz });
                    }
                }
                0x0e => self.tanda_terminada(),
                _ => {}
            }
            return;
        }
        match e.eid {
            0x0d => self.tanda_terminada(),
            // Se perdieron las balizas del punto.
            0x13 => {
                let v = dato(36).and_then(|i| self.vifs.get(usize::from(i))).and_then(Option::as_ref);
                if let Some(v) = v
                    && v.bss
                {
                    self.eventos.push(Evento::SinBalizas { interfaz: v.id, enlace: 0 });
                }
            }
            0xf0 => self.rearrancar = Some(String::from("el firmware volcó su memoria (se cayó)")),
            _ => {}
        }
    }

    pub fn tanda_terminada(&mut self) {
        if self.busqueda.is_some()
            && let Err(f) = self.seguir_busqueda()
        {
            self.diario.avisar(format!("seguir la búsqueda: {}", f));
        }
    }

    fn procesar(&mut self, p: &[u8], n: &mut Novedades) {
        let clase = if self.siete { connac3::clase(p) } else { connac::clase(p) };
        match clase {
            Some(paquete::DATOS | paquete::DATOS_DEL_MCU) => self.recibir(p, n),
            Some(paquete::ESTADO_ENVIO) => self.estados(p, n),
            Some(paquete::EVENTO) => self.evento(p),
            _ => {}
        }
    }

    pub(crate) fn avisarse(&self) {
        let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
    }

    /// Recoge lo que haya tras el aviso `numero`.
    pub fn recoger(&mut self, numero: u32) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida || self.perdido.is_some() {
            return n;
        }
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        let llegada = self.t.recoger(numero);
        for p in &llegada.paquetes {
            self.procesar(p, &mut n);
        }
        // Eventos llegados mientras se esperaba una respuesta.
        for p in core::mem::take(&mut self.mcu.sueltos) {
            self.evento(&p);
        }
        n.hay_lugar = llegada.hay_lugar;
        self.cuentas.tx_errores = self.cuentas.tx_errores.saturating_add(llegada.fallidas);
        if self.mcu.sin_respuesta >= 3 && self.rearrancar.is_none() {
            self.rearrancar = Some(String::from("el MCU dejó de contestar"));
        }
        if self.t.presente() {
            if let Some(motivo) = self.rearrancar.take() {
                self.rearrancar_firmware(motivo);
            }
        }
        n.eventos = core::mem::take(&mut self.eventos);
        if llegada.quedan || self.t.hay_pendientes() || !self.mcu.sueltos.is_empty() {
            self.avisarse();
        }
        n
    }

    /// Si quedó algo por entregar fuera de una interrupción, se llama a sí mismo.
    pub fn quedan_novedades(&self) {
        if self.t.hay_pendientes() || !self.eventos.is_empty() || !self.mcu.sueltos.is_empty() || self.rearrancar.is_some() {
            self.avisarse();
        }
    }

    fn rearrancar_firmware(&mut self, motivo: String) {
        self.diario.avisar(format!("{}; {}. Se reinicia el chip.", motivo, self.t.resumen()));
        // El servicio no vuelve a encender tras un rearranque: se hace aquí.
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

    /// Lo que vence con el tiempo.
    pub fn vigilar(&mut self) {
        let t = ahora();
        if self.permanencia.as_ref().is_some_and(|p| t >= p.plazo) {
            self.dejar_de_permanecer();
        }
        if self.busqueda.as_ref().is_some_and(|b| t >= b.plazo) {
            self.diario.avisar("el firmware no terminó la búsqueda a tiempo");
            self.detener_busqueda(true);
        }
        // Un rato sin caídas borra la cuenta.
        if self.rearrancar.is_none() && self.mcu.sin_respuesta == 0 && self.encendida && self.cuentas.rx_tramas > 0 {
            self.rearranques = 0;
        }
    }

    /// El índice (en el chip) de la interfaz `id` del servicio.
    pub fn indice(&self, id: u8) -> Option<usize> {
        self.vifs.iter().position(|v| v.as_ref().is_some_and(|v| v.id == id))
    }

    /// La fila de grupo de la interfaz de ese índice.
    pub fn fila_propia(indice: usize) -> u16 {
        FILA_RESERVADA.saturating_sub(indice as u16)
    }

    /// El canal de la interfaz, por su contexto.
    pub fn canal_de(&self, indice: usize) -> Option<Canal> {
        let c = self.vifs.get(indice)?.as_ref()?.contexto?;
        self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)
    }

    /// La cola del chip de un acceso en la interfaz.
    pub fn cola(indice: usize, acceso: Acceso) -> u8 {
        (indice as u8 % 4) * 4 + acceso as u8
    }
}
