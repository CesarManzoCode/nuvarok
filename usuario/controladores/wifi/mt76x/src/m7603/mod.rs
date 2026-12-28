//! MT7603 (PCIe, 2,4 GHz, 802.11n de hasta dos antenas). Su MAC no es el de los
//! MT76x2: lleva tabla de estaciones propia (WTBL), descriptores de envío y de
//! recepción propios, y un MCU que carga su firmware y fija canal y potencia.

mod bus;
mod control;
mod hw;
mod regs;
mod tramas;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::wifi::{
    Acceso, Baliza, Banda, Canal, Contadores, ControladorWifi, Enlace, Enviada, Estacion, Evento, Mac, Modo, Novedades, Region, Tasa, limite,
    recibida,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};
use mediatek_wifi::bytes::{Escritor, le32};
use mediatek_wifi::recorrido::{Recorrido, baliza_con_tim};
use mediatek_wifi::reloj::Reloj;
use mediatek_wifi::registros::{Bus, esperar};
use mediatek_wifi::trama::{self, Cabecera};
use mediatek_wifi::tasas;

use self::bus::{COLA_BALIZA, COLA_CAB, COLA_GESTION, TROZO_FW, Tarjeta, ext, orden};
use self::regs as r;
use crate::chip::ahora;

const FIRMWARE_E1: &str = "mt7603_e1.bin";
const FIRMWARE_E2: &str = "mt7603_e2.bin";
/// Donde se carga el firmware.
const DIRECCION_FW: u32 = 0x10_0000;
const AVISO_SEGUIR: u32 = 3;
pub const ESTACIONES: usize = 32;
const PERIODO_NS: i64 = 1_000_000_000;
const MAX_REARRANQUES: u32 = 3;
/// Periodos con envíos pendientes y el anillo quieto para darlo por colgado.
const PERIODOS_COLGADO: u8 = 3;
/// Tramas de grupo que se guardan para después de la baliza.
const MAX_GRUPO: usize = 8;

/// Los campos de la EEPROM que el firmware quiere tener a mano.
const CAMPOS_EEPROM: [(u16, u16); 31] = [
    (0x35, 1),
    (0x36, 2),
    (0x48, 1),
    (0x50, 1),
    (0x53, 3),
    (0x56, 6),
    (0x5c, 6),
    (0xa0, 14),
    (0xc0, 6),
    (0xc6, 8),
    (0xce, 2),
    (0xd0, 6),
    (0xd6, 1),
    (0xf4, 4),
    (0x24, 2),
    (0x34, 1),
    (0x39, 1),
    (0x3b, 1),
    (0x42, 2),
    (0x9e, 2),
    (0xf2, 1),
    (0xf8, 2),
    (0xfa, 1),
    (0x12e, 1),
    (0x130, 2),
    (0x132, 2),
    (0x134, 2),
    (0x136, 2),
    (0x138, 2),
    (0x13a, 2),
    (0x13c, 4),
];

pub(crate) struct Vif {
    id: u8,
    modo: Modo,
    mac: Mac,
    /// El índice de interfaz del MAC.
    propia: u8,
    enlace: Enlace,
    contexto: Option<u8>,
    baliza: Option<Baliza>,
    tim: [u8; 251],
}

pub(crate) struct Par {
    fila: u8,
    datos: Estacion,
    senal: i8,
    tasa_rx: Option<Tasa>,
    tasa_tx: Option<Tasa>,
    ultima: i64,
    reintentos: u64,
    fallidas: u64,
    secuencia: [u16; 8],
    /// Ventana de agregación por TID (0: sin agregar).
    ventanas: [u16; 8],
    /// Los TID en que se acordó juntar en A-MSDU al enviarle.
    pub junta: u8,
}

/// Una clave puesta y su número de paquete.
pub(crate) struct Anotada {
    fila: u8,
    indice: u8,
    pn: u64,
}

pub struct Chip {
    pub(crate) m: Tarjeta,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
    rev: u16,
    ee: Vec<u8>,
    mac: Mac,
    /// Cadenas de radio: 1 o 3.
    antenas: u8,
    correccion_rssi: [i8; 2],
    region: Option<Region>,
    encendida: bool,
    suspendida: bool,
    perdido: Option<String>,
    /// Lo que el MAC descarta al recibir.
    rfcr: u32,
    ranura: u32,
    /// Los valores de recepción de fábrica y el umbral puesto (0: fábrica).
    agc: (u32, u32),
    sensibilidad: i32,
    vifs: Vec<Vif>,
    pares: Vec<Par>,
    claves: Vec<Anotada>,
    contextos: Vec<(u8, Canal)>,
    canal: Option<Canal>,
    recorrido: Option<Recorrido>,
    permanencia: Option<(u8, i64)>,
    /// Interfaces que balizan, un bit cada una, y su intervalo.
    balizan: u8,
    intervalo: u16,
    /// Tramas de grupo que esperan a la baliza: fila y trama armada.
    grupo: VecDeque<(u8, Vec<u8>)>,
    marcas: [Option<(u32, Option<u16>)>; 256],
    siguiente_marca: u8,
    eventos: Vec<Evento>,
    cuentas: Contadores,
    proximo: i64,
    /// Lo que quedaba por enviar y cuántos periodos lleva igual.
    quieto: (usize, u8),
    rearranques: u32,
    reloj: Reloj,
}

fn le16_de(d: &[u8], o: usize) -> u16 {
    mediatek_wifi::bytes::le16(d, o).unwrap_or(0)
}

/// Un valor de potencia de la EEPROM: válido, signo y magnitud.
fn con_signo(v: u8) -> i8 {
    if v & 0x80 == 0 {
        return 0;
    }
    let m = (v & 0x3f) as i8;
    if v & 0x40 != 0 { m } else { -m }
}

impl Chip {
    fn nuevo(m: Tarjeta, avisos: Avisos, diario: Diario, firmware: Firmware) -> Chip {
        Chip {
            m,
            avisos,
            diario,
            firmware,
            rev: 0,
            ee: Vec::new(),
            mac: [0; 6],
            antenas: 3,
            correccion_rssi: [0; 2],
            region: None,
            encendida: false,
            suspendida: false,
            perdido: None,
            rfcr: 0,
            ranura: 9,
            agc: (0, 0),
            sensibilidad: 0,
            vifs: Vec::new(),
            pares: Vec::new(),
            claves: Vec::new(),
            contextos: Vec::new(),
            canal: None,
            recorrido: None,
            permanencia: None,
            balizan: 0,
            intervalo: 100,
            grupo: VecDeque::new(),
            marcas: [None; 256],
            siguiente_marca: 1,
            eventos: Vec::new(),
            cuentas: Contadores::default(),
            proximo: 0,
            quieto: (0, 0),
            rearranques: 0,
            reloj: Reloj::nuevo(),
        }
    }

    fn e(&self, o: usize) -> u8 {
        self.ee.get(o).copied().unwrap_or(0)
    }

    fn resumen(&mut self) -> String {
        format!(
            "MT7603 rev {:#06x}: TOP_MISC2 {:#010x}, GLO_CFG {:#010x}, interrupciones {:#010x}",
            self.rev,
            self.m.pcie.leer(r::TOP_MISC2),
            self.m.pcie.leer(r::GLO_CFG),
            self.m.pcie.leer(r::INT_SOURCE)
        )
    }

    // --- Arranque ---------------------------------------------------------------------

    fn arrancar(&mut self) -> Result<(), Fallo> {
        let id = self.m.pcie.leer(r::HW_CHIPID);
        if matches!(id, 0 | u32::MAX) {
            return Err(Fallo::ausente("leer la versión del chip"));
        }
        self.rev = (self.m.pcie.leer(r::HW_REV) & 0xff) as u16;
        self.diario.anotar(format!("MT7603 revisión {:#06x}", self.rev));
        let nombre = if self.rev < 0x10 { FIRMWARE_E1 } else { FIRMWARE_E2 };
        let firmware = self.firmware.leer(nombre)?;
        self.m.pcie.escribir(r::INT_MASK, 0);
        self.m.pcie.escribir(r::INT_SOURCE, u32::MAX);
        self.leer_eeprom()?;

        self.m.parar_dma();
        self.m.preparar_anillos();
        self.m.pcie.escribir(r::GLO_CFG, 0x5200_0850);
        hw::andar_mac(&mut self.m.pcie);
        esperar(&mut self.m.pcie, "que se calme el DMA", 100_000, r::GLO_CFG, r::GLO_TX_BUSY | r::GLO_RX_BUSY, 0)?;
        self.m.pcie.poner(r::GLO_CFG, r::GLO_TX_EN | r::GLO_RX_EN | r::GLO_RAFAGA | r::GLO_ESCRITURA_HECHA);
        self.rfcr = self.m.pcie.leer(r::RFCR);
        for i in 0..u32::from(hw::FILAS) {
            self.m.pcie.escribir(r::PSE_RTA, r::PSE_RTA_OCUPADO | r::PSE_RTA_ESCRIBIR | i << 8);
            esperar(&mut self.m.pcie, "las colas de las estaciones", 5_000, r::PSE_RTA, r::PSE_RTA_OCUPADO, 0)?;
        }
        self.cargar_firmware(&firmware).map_err(|f| f.en("cargar el firmware"))?;
        hw::planificador(&mut self.m.pcie, self.rev >= 0x10);
        self.mandar_eeprom().map_err(|f| f.en("pasar la EEPROM al MCU"))?;
        hw::iniciar_phy(&mut self.m.pcie, self.antenas);
        self.agc = (self.m.pcie.leer(r::AGC0), self.m.pcie.leer(r::AGC3));
        self.sensibilidad = 0;
        hw::iniciar_mac(&mut self.m.pcie);
        direccion_propia(&mut self.m.pcie, &self.mac);
        hw::parar_mac(&mut self.m.pcie);
        self.m.pcie.escribir(r::INT_SOURCE, u32::MAX);
        self.m.pcie.escribir(r::INT_MASK, r::INT_RX | r::INT_TX | r::INT_MAC3);
        let _ = self.m.vectores.confirmar(0);
        Ok(())
    }

    fn leer_eeprom(&mut self) -> Result<(), Fallo> {
        self.ee = hw::leer_efuse(&mut self.m)?;
        let id = le16_de(&self.ee, 0);
        if !matches!(id, 0x7603 | 0x7600 | 0x7592 | 0x7628) {
            self.diario.avisar(format!("la EEPROM dice ser de un {:#06x}", id));
        }
        let mac = mediatek_wifi::bytes::mac_en(&self.ee, 4).unwrap_or([0; 6]);
        if mac == [0; 6] || mac == [0xff; 6] || trama::es_grupo(&mac) {
            return Err(Fallo::protocolo("la EEPROM no tiene una dirección MAC válida"));
        }
        self.mac = mac;
        let cadenas = self.e(0x34);
        self.antenas = if cadenas & 0xf == 1 || cadenas >> 4 == 1 { 1 } else { 3 };
        self.correccion_rssi = [self.e(0x46) as i8, self.e(0x47) as i8];
        Ok(())
    }

    fn cargar_firmware(&mut self, fw: &[u8]) -> Result<(), Fallo> {
        // Al final del archivo: versión, fecha y largo de la imagen.
        let pie = fw.len().checked_sub(29).ok_or_else(|| Fallo::protocolo("el firmware está truncado"))?;
        let largo = le32(fw, pie + 25).unwrap_or(0) as usize;
        let imagen = fw.get(..largo.saturating_add(4)).filter(|_| largo > 0).ok_or_else(|| Fallo::protocolo("el largo del firmware no cuadra"))?;
        self.diario.anotar(format!("firmware {}", String::from_utf8_lossy(&fw[pie..pie + 25])));
        self.m.pcie.escribir(r::ROM_ARRANQUE, 5);
        self.m.pcie.escribir(r::ROM_ARRANQUE, 5);
        controlador::espera::pausa_us(1);
        // El planificador, de paso mientras no haya firmware.
        self.m.pcie.cambiar(r::SCH_4, r::SCH_4_FORCE_QID, r::SCH_4_BYPASS | 5);
        self.m.en_marcha = false;
        if self.m.pcie.leer(r::TOP_MISC2) & 2 == 0 {
            esperar(&mut self.m.pcie, "la ROM del chip", 500_000, r::TOP_MISC2, 3, 1)?;
            let mut e = Escritor::nuevo();
            e.le32(DIRECCION_FW).le32(imagen.len() as u32).le32(1 << 31);
            self.m.mcu(orden::DIRECCION_Y_LARGO, 0, &e.fin(), true)?;
            for trozo in imagen.chunks(TROZO_FW) {
                self.m.mcu(orden::TROZO_FW, 0, trozo, false)?;
            }
            let mut e = Escritor::nuevo();
            e.le32(1).le32(DIRECCION_FW);
            self.m.mcu(orden::ARRANCAR_FW, 0, &e.fin(), true)?;
            esperar(&mut self.m.pcie, "que arranque el firmware", 500_000, r::TOP_MISC2, 2, 2)?;
        } else {
            self.diario.anotar("el firmware ya estaba en marcha");
        }
        self.m.pcie.quitar(r::SCH_4, r::SCH_4_FORCE_QID | r::SCH_4_BYPASS);
        self.m.pcie.poner(r::SCH_4, r::SCH_4_RESET);
        self.m.pcie.quitar(r::SCH_4, r::SCH_4_RESET);
        self.m.en_marcha = true;
        Ok(())
    }

    fn mandar_eeprom(&mut self) -> Result<(), Fallo> {
        let mut datos = Escritor::nuevo();
        let mut n = 0u16;
        for (desde, cuantos) in CAMPOS_EEPROM {
            for a in desde..desde + cuantos {
                datos.le16(a).u8(self.e(usize::from(a))).u8(0);
                n += 1;
            }
        }
        let mut e = Escritor::nuevo();
        e.u8(1).u8((n - 1) as u8).le16(0);
        let d = datos.fin();
        e.bytes(&d).ceros((255 * 4usize).saturating_sub(d.len()));
        self.m.mcu(orden::EXTENDIDA, ext::EEPROM, &e.fin(), true)
    }

    // --- Canal y potencia -------------------------------------------------------------

    fn permitido(&self, mhz: u16) -> Option<(i8, u16)> {
        match &self.region {
            Some(reg) => reg.canales.iter().find(|c| c.mhz == mhz).map(|c| (c.potencia_max, c.limites)),
            None => Some((20, 0)),
        }
    }

    fn solo_escuchar(&self, canal: &Canal) -> bool {
        self.permitido(canal.primario).is_none_or(|(_, l)| l & (limite::SOLO_ESCUCHAR | limite::APAGADO) != 0)
    }

    /// La potencia por cadena en medios dBm: lo de la placa y lo de la región.
    fn potencia(&self, canal: &Canal) -> i8 {
        let externa = self.e(0x35) & 2 != 0;
        let mut objetivo = self.e(0x58) & 0x7f;
        let otro = self.e(0xf2);
        if externa && otro != 0 && otro != 0xff {
            objetivo = otro & 0x7f;
        }
        let objetivo = if objetivo & 0x40 != 0 { -((objetivo & 0x3f) as i16) } else { i16::from(objetivo) };
        let mayor = (0..14).map(|i| i16::from(con_signo(self.e(0xa0 + i)))).max().unwrap_or(0).max(0);
        let placa = objetivo + mayor;
        let dbm = mediatek_wifi::aire::tope(self.region.as_ref(), canal);
        // Con dos cadenas cada una lleva 3 dB menos.
        let region = i16::from(dbm) * 2 - if self.antenas == 3 { 6 } else { 0 };
        placa.min(region).clamp(-64, 63) as i8
    }

    fn fijar_potencia(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let p = self.potencia(canal) as u8;
        let ancho = canal.ancho.mhz() == 40;
        let numero = canal.numero();
        let centro = match (ancho, canal.secundario_arriba()) {
            (false, _) => numero,
            (true, true) => numero.saturating_add(2),
            (true, false) => numero.saturating_sub(2),
        };
        let cadenas = self.antenas.count_ones() as u8;
        let mut e = Escritor::nuevo();
        e.u8(numero).u8(centro).u8(u8::from(ancho)).u8(cadenas).u8(cadenas).ceros(7).bytes(&[p; 21]).ceros(3);
        self.m.mcu(orden::EXTENDIDA, ext::CAMBIAR_CANAL, &e.fin(), true)?;
        // La compensación de potencia, de la EEPROM.
        let mut e = Escritor::nuevo();
        e.u8(numero).u8(self.e(0x37)).u8(self.e(0x36)).u8(self.e(0x58)).u8(self.e(0x5e));
        for i in 0..14 {
            e.u8(self.e(0xa0 + i));
        }
        e.u8(self.e(0x50));
        for o in [0x59, 0x5a, 0x5b, 0x5f, 0x60, 0x61] {
            e.u8(self.e(o));
        }
        for i in 0..17 {
            e.u8(self.e(0xc6 + i));
        }
        e.u8(0);
        self.m.mcu(orden::EXTENDIDA, ext::POTENCIA, &e.fin(), true)
    }

    fn sintonizar(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let balizan = self.balizan;
        if balizan != 0 {
            hw::reloj_de_balizas(&mut self.m.pcie, 0, 0);
        }
        hw::parar_mac(&mut self.m.pcie);
        self.m.pcie.cambiar(r::AGG_BWCR, 3 << 2, u32::from(canal.ancho.mhz() == 40) << 2);
        let resultado = self.fijar_potencia(canal);
        if resultado.is_ok() {
            // El índice del canal en la banda, desde 0.
            let indice = u32::from(canal.numero().saturating_sub(1));
            self.m.pcie.escribir(r::CH_FREQ, indice << 1);
            hw::tiempos(&mut self.m.pcie, self.ranura);
        }
        if self.encendida {
            hw::andar_mac(&mut self.m.pcie);
        }
        self.m.pcie.quitar(r::MIB_CTL, 1 << 31);
        self.m.pcie.poner(r::MIB_CTL, 7 << 14 | 7 << 11);
        let _ = self.m.pcie.leer(r::MIB_STAT_CCA);
        hw::reiniciar_cuenta_cca(&mut self.m.pcie);
        hw::energia_detectada(&mut self.m.pcie);
        if balizan != 0 {
            hw::reloj_de_balizas(&mut self.m.pcie, balizan, self.intervalo);
        }
        self.canal = Some(*canal);
        resultado.map_err(|f| f.en(&format!("cambiar al canal {}", canal.numero())))
    }

    fn volver_al_canal(&mut self) {
        let canal = self.vifs.iter().find_map(|v| v.contexto.and_then(|c| self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)));
        if let Some(c) = canal
            && let Err(f) = self.sintonizar(&c)
        {
            self.diario.avisar(format!("volver al canal: {}", f));
        }
    }

    // --- Búsqueda ---------------------------------------------------------------------

    fn avisarse(&self) {
        let _ = self.avisos.avisar(AVISO_SEGUIR, [0; 4]);
    }

    fn seguir_recorrido(&mut self) {
        let Some(mut rec) = self.recorrido.take() else { return };
        let Some((mhz, sondable)) = rec.canales.pop_front() else {
            self.volver_al_canal();
            self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: false });
            return;
        };
        let Some(canal) = Canal::de_20(mhz).filter(|c| c.banda == Banda::G2) else {
            self.recorrido = Some(rec);
            self.avisarse();
            return;
        };
        if let Err(f) = self.sintonizar(&canal) {
            self.diario.avisar(format!("buscar en {} MHz: {}", mhz, f));
        }
        let activa = sondable && !rec.que.nombres.is_empty() && !self.solo_escuchar(&canal);
        if activa {
            let banda = self.banda();
            let propia = self.vifs.iter().find(|v| v.id == rec.que.interfaz).map(|v| v.propia).unwrap_or(0);
            for nombre in rec.que.nombres.clone().iter().take(4) {
                let t = rec.sonda(self.mac, nombre, &banda);
                let e = tramas::Envio {
                    cola: COLA_GESTION as u8,
                    propia,
                    fila: hw::FILA_RESERVADA,
                    tid: 0,
                    protegida: false,
                    sin_acuse: true,
                    agregar: false,
                    intentos: 1,
                    tasa: (tasas::MODO_CCK as u16, 0, false),
                    pn: None,
                    marca: 0,
                };
                if let Some(p) = tramas::armar(&e, &t) {
                    self.encolar(COLA_GESTION, &p);
                }
            }
        }
        let ms = if activa { rec.que.activa_ms.max(20) } else { rec.que.pasiva_ms.max(100) };
        rec.plazo = ahora().saturating_add(i64::from(ms) * 1_000_000);
        self.recorrido = Some(rec);
        self.programar_reloj();
    }

    /// Pone una trama ya armada en una cola; `false` si no cabe.
    fn encolar(&mut self, cola: usize, p: &[u8]) -> bool {
        let n = &mut self.m;
        let (anillo, bus) = match cola {
            0..=3 => (&mut n.datos[cola], &mut n.pcie),
            COLA_BALIZA => (&mut n.baliza, &mut n.pcie),
            COLA_CAB => (&mut n.cab, &mut n.pcie),
            _ => (&mut n.gestion, &mut n.pcie),
        };
        anillo.recuperar(bus);
        let puesta = anillo.poner_datos(p);
        if puesta {
            anillo.empujar(bus);
        }
        puesta
    }

    // --- Balizas ----------------------------------------------------------------------

    /// Antes de cada TBTT: la baliza y después lo de grupo que esperaba.
    fn antes_de_la_baliza(&mut self) {
        self.m.pcie.escribir(r::ARB_CAB_FLUSH, 0x7fff_0001);
        let puntos: Vec<usize> = (0..self.vifs.len()).filter(|&n| self.balizan & 1 << self.vifs[n].propia != 0).collect();
        let cinco = false;
        for n in puntos {
            let Some(v) = self.vifs.get(n) else { continue };
            let Some(b) = &v.baliza else { continue };
            let trama = baliza_con_tim(b, &v.tim);
            let propia = v.propia;
            let baja = tasas::mas_baja(v.enlace.tasas_basicas, cinco);
            let (modo, indice) = tasas::legada(baja);
            if !hw::retirar_baliza(&mut self.m.pcie, propia) {
                self.diario.avisar("la baliza anterior no salió de la cola");
                continue;
            }
            let e = tramas::Envio {
                cola: COLA_BALIZA as u8,
                propia: if propia == 0 { 0 } else { propia | 0x10 },
                fila: hw::fila_de_interfaz(propia),
                tid: 0,
                protegida: false,
                sin_acuse: true,
                agregar: false,
                intentos: 0x1f,
                tasa: (u16::from(modo) << 6 | u16::from(indice), 0, false),
                pn: None,
                marca: 0,
            };
            if let Some(p) = tramas::armar(&e, &trama) {
                self.encolar(COLA_BALIZA, &p);
            }
        }
        // Cuántas de grupo tiene cada interfaz tras esta baliza.
        let mut cuantas = [0u32; hw::INTERFACES as usize];
        for _ in 0..MAX_GRUPO {
            let Some((propia, p)) = self.grupo.pop_front() else { break };
            if self.encolar(COLA_CAB, &p) {
                cuantas[usize::from(propia & 3)] += 1;
            }
        }
        if cuantas.iter().any(|c| *c > 0) {
            // Cuatro bits por interfaz: la 0 en el primero y las demás desde el 4.
            let v = cuantas.iter().enumerate().fold(0, |v, (i, c)| v | c.min(&15) << (if i == 0 { 0 } else { (i + 3) * 4 }));
            self.m.pcie.escribir(r::ARB_CAB_COUNT, v);
            self.m.pcie.escribir(r::ARB_CAB_START, 1 | 7 << 16);
        }
    }

    // --- Lo que llega -----------------------------------------------------------------

    fn marcar(&mut self, marca: u32, estacion: Option<u16>) -> u8 {
        if marca == 0 {
            return 0;
        }
        let n = self.siguiente_marca;
        self.siguiente_marca = if n == 255 { 1 } else { n + 1 };
        self.marcas[usize::from(n)] = Some((marca, estacion));
        n
    }

    fn entregar(&mut self, d: &[u8], n: &mut Novedades) {
        match tramas::tipo_de(d) {
            Some(tramas::TIPO_NORMAL) => self.recibir(d, n),
            Some(tramas::TIPO_TXS) => self.anotar_estados(d, n),
            _ => {}
        }
    }

    fn recibir(&mut self, d: &[u8], n: &mut Novedades) {
        let Some(mut x) = tramas::leer(d, &self.correccion_rssi, self.antenas) else {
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

    fn anotar_estados(&mut self, d: &[u8], n: &mut Novedades) {
        for e in tramas::estados(d) {
            if let Some(p) = self.pares.iter_mut().find(|p| p.fila == e.fila) {
                p.tasa_tx = e.tasa;
                p.reintentos = p.reintentos.saturating_add(u64::from(e.intentos.saturating_sub(1)));
                if !e.acusada {
                    p.fallidas = p.fallidas.saturating_add(1);
                }
            }
            let Some((marca, estacion)) = self.marcas[usize::from(e.marca)].take() else { continue };
            n.enviadas.push(Enviada {
                marca,
                estacion,
                acusada: e.acusada,
                tasa: e.tasa,
                intentos: e.intentos,
                tramas: 1,
                acusadas: u16::from(e.acusada),
                ..Enviada::default()
            });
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

    fn recoger(&mut self, numero: u32) -> Novedades {
        let mut n = Novedades::default();
        if self.suspendida || self.perdido.is_some() {
            return n;
        }
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        self.m.pcie.escribir(r::INT_MASK, 0);
        let causas = self.m.pcie.leer(r::INT_SOURCE);
        if causas == u32::MAX && !self.m.pcie.comprobar_presencia() {
            return n;
        }
        self.m.pcie.escribir(r::INT_SOURCE, causas);
        if causas & r::INT_MAC3 != 0 {
            let h = self.m.pcie.leer(r::HW_INT_STATUS_3);
            self.m.pcie.escribir(r::HW_INT_STATUS_3, h);
            if h & r::HW_INT3_PRE_TBTT0 != 0 && self.balizan != 0 && self.recorrido.is_none() {
                self.antes_de_la_baliza();
            }
        }
        let mut hay_lugar = 0;
        for (i, a) in self.m.datos.iter_mut().enumerate() {
            if a.recuperar(&mut self.m.pcie) > 0 {
                // Las colas del chip van fondo, normal, video, voz.
                hay_lugar |= 1 << Acceso::TODOS[i.min(3)] as u8;
            }
        }
        self.m.gestion.recuperar(&mut self.m.pcie);
        self.m.baliza.recuperar(&mut self.m.pcie);
        self.m.cab.recuperar(&mut self.m.pcie);
        self.m.vaciar_datos();
        self.m.vaciar_mcu();
        for _ in 0..256 {
            let Some(d) = self.m.pendientes.pop_front() else { break };
            self.entregar(&d, &mut n);
        }
        self.m.pcie.escribir(r::INT_MASK, r::INT_RX | r::INT_TX | r::INT_MAC3);
        let _ = self.m.vectores.confirmar(0);
        n.hay_lugar = hay_lugar;
        self.vigilar();
        self.programar_reloj();
        n.eventos = core::mem::take(&mut self.eventos);
        if !self.m.pendientes.is_empty() {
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
        if t < self.proximo {
            return;
        }
        self.proximo = t.saturating_add(PERIODO_NS);
        if !self.m.pcie.comprobar_presencia() {
            return;
        }
        if self.m.pcie.leer(r::HW_CHIPID) == 0 {
            self.rearrancar(String::from("el chip dejó de contestar"));
            return;
        }
        // Envíos que no avanzan.
        let pendientes = self.m.datos.iter().map(|a| a.en_uso()).sum::<usize>() + self.m.gestion.en_uso();
        for a in &mut self.m.datos {
            a.recuperar(&mut self.m.pcie);
        }
        self.m.gestion.recuperar(&mut self.m.pcie);
        let ahora_en_uso = self.m.datos.iter().map(|a| a.en_uso()).sum::<usize>() + self.m.gestion.en_uso();
        self.quieto = if ahora_en_uso > 0 && ahora_en_uso >= pendientes.max(self.quieto.0) {
            (ahora_en_uso, self.quieto.1.saturating_add(1))
        } else {
            (ahora_en_uso, 0)
        };
        if self.quieto.1 >= PERIODOS_COLGADO {
            self.rearrancar(format!("{} envíos sin salir", ahora_en_uso));
            return;
        }
        if self.recorrido.is_none() {
            self.ajustar_sensibilidad();
        }
    }

    /// Sube el umbral de recepción cuando hay muchas detecciones falsas.
    fn ajustar_sensibilidad(&mut self) {
        let falsas = hw::falsas_detecciones(&mut self.m.pcie);
        let minima = self.pares.iter().map(|p| p.senal).filter(|s| *s != 0).min();
        let antes = self.sensibilidad;
        match minima {
            None => self.sensibilidad = 0,
            Some(s) => {
                let tope = i32::from(s) - 15;
                if falsas > 600 && self.sensibilidad < -100 + 28 {
                    self.sensibilidad = if self.sensibilidad == 0 { -92 } else { self.sensibilidad + 2 };
                } else if falsas < 100 && self.sensibilidad != 0 {
                    self.sensibilidad -= 2;
                }
                if self.sensibilidad != 0 && self.sensibilidad > tope {
                    self.sensibilidad = tope;
                }
                if self.sensibilidad < -100 {
                    self.sensibilidad = 0;
                }
            }
        }
        if self.sensibilidad != antes {
            hw::sensibilidad(&mut self.m.pcie, self.sensibilidad, self.agc);
        }
    }

    fn olvidar(&mut self) {
        self.vifs.clear();
        self.pares.clear();
        self.claves.clear();
        self.contextos.clear();
        self.grupo.clear();
        self.canal = None;
        self.recorrido = None;
        self.permanencia = None;
        self.balizan = 0;
        self.marcas = [None; 256];
        self.quieto = (0, 0);
        self.encendida = false;
    }

    /// Deja el chip callado: MAC, DMA e interrupciones.
    fn detener(&mut self) {
        self.m.pcie.escribir(r::INT_MASK, 0);
        hw::reloj_de_balizas(&mut self.m.pcie, 0, 0);
        hw::parar_mac(&mut self.m.pcie);
        self.m.parar_dma();
    }

    /// Para el firmware: queda listo para recibir otro.
    fn parar_firmware(&mut self) -> Result<(), Fallo> {
        if !self.m.en_marcha {
            return Ok(());
        }
        let r = self.m.mcu(orden::REINICIAR_DESCARGA, 0, &[], true);
        self.m.en_marcha = false;
        r
    }

    fn encender_mac(&mut self) {
        self.m.pcie.escribir(r::RFCR, self.rfcr);
        hw::andar_mac(&mut self.m.pcie);
        self.encendida = true;
        self.proximo = ahora().saturating_add(PERIODO_NS);
    }

    fn rearrancar(&mut self, motivo: String) {
        let estado = self.resumen();
        self.diario.avisar(format!("{}; {}. Se reinicia el chip.", motivo, estado));
        let encendida = self.encendida;
        self.olvidar();
        self.rearranques = self.rearranques.saturating_add(1);
        if self.rearranques > MAX_REARRANQUES {
            self.detener();
            self.perdido = Some(format!("el chip se cayó {} veces; la última: {}", self.rearranques, motivo));
            return;
        }
        self.detener();
        if let Err(f) = self.parar_firmware() {
            self.diario.avisar(format!("parar el firmware: {}", f));
        }
        match self.arrancar() {
            Ok(()) => {
                if encendida {
                    self.encender_mac();
                }
                self.eventos.push(Evento::Rearrancado { motivo });
            }
            Err(f) => {
                self.diario.avisar(format!("no volvió a arrancar: {}", f));
                self.perdido = Some(format!("{}", f));
            }
        }
    }
}

/// La dirección de fábrica como la de la primera interfaz.
fn direccion_propia(b: &mut dyn Bus, mac: &Mac) {
    b.escribir(r::MAC_ADDR0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
    b.escribir(r::MAC_ADDR0 + 4, u32::from(u16::from_le_bytes([mac[4], mac[5]])) | r::VALIDA);
}

pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario, firmware: Firmware) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let m = Tarjeta::abrir(aparato, &avisos)?;
    let mut chip = Chip::nuevo(m, avisos, diario, firmware);
    if let Err(f) = chip.arrancar() {
        let donde = chip.resumen();
        chip.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}
