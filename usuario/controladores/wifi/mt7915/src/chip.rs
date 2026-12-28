//! El estado del controlador: arranque del chip, memoria de fábrica, radios,
//! búsqueda por programa y lo que llega del aparato.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::manija::Temporizador;
use controlador::familias::wifi::{
    Acceso, Ancho, Baliza, Banda, Canal, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion,
    EstadoEstacion, Evento, Filtro, Mac, Modo, Novedades, Region, Reparto, TASAS_LEGADAS, Tasa, descarga, limite, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};
use mediatek_wifi::connac::{self, COLA_GESTION, paquete};
use mediatek_wifi::mcu::{self, CABECERA_EVENTO, Generacion, Mcu, Orden, PLAZO, PLAZO_ARRANQUE, cmd};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::{aire, bytes, tasas, trama};

use crate::ordenes::{self, id};
use crate::radar::{self, Vigilante};
use crate::regs;
use crate::tarjeta::{Salida, Tarjeta};

/// Interfaces propias a la vez.
pub const INTERFACES: usize = 4;
/// Estaciones a la vez.
pub const ESTACIONES: u16 = 64;
/// El aviso con el que el controlador se llama a sí mismo.
const AVISO_SEGUIR: u32 = 3;
/// El de su temporizador (canales de una búsqueda y permanencias).
const AVISO_RELOJ: u32 = 4;
/// Trozos en que se descarga el firmware.
const TROZO: usize = 4096;
/// Arranques seguidos del firmware antes de dar el chip por perdido.
const MAX_REARRANQUES: u32 = 3;
/// Umbral de RTS de fábrica.
const UMBRAL_RTS: u32 = 0x92b;
/// Orden al procesador del chip para que vuelva a su código de ROM.
const REINICIAR_MCU: u8 = 0x04;
/// Tamaño de la memoria de calibración de cada chip.
const CALIBRACION_7915: usize = 3584;
const CALIBRACION_7916: usize = 4096;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

/// Los archivos de firmware: parche de ROM, procesador de la radio (WM) y el
/// auxiliar (WA).
fn firmware_de(chip: u16) -> [&'static str; 3] {
    if chip == 0x7915 {
        ["mediatek/mt7915_rom_patch.bin", "mediatek/mt7915_wm.bin", "mediatek/mt7915_wa.bin"]
    } else {
        ["mediatek/mt7916_rom_patch.bin", "mediatek/mt7916_wm.bin", "mediatek/mt7916_wa.bin"]
    }
}

/// Una radio del chip: una banda de MAC con sus antenas.
#[derive(Clone, Copy)]
pub struct Radio {
    pub g2: bool,
    pub g5: bool,
    pub g6: bool,
    /// Cadenas de antena conectadas.
    pub cadenas: u8,
    /// Flujos espaciales.
    pub flujos: u8,
    /// Flujos en 160 MHz; 0 si no llega a ese ancho.
    pub flujos160: u8,
    pub canal: Option<Canal>,
}

impl Radio {
    pub fn sirve(&self, banda: Banda) -> bool {
        match banda {
            Banda::G2 => self.g2,
            Banda::G5 => self.g5,
            Banda::G6 => self.g6,
        }
    }

    pub fn mascara(&self) -> u8 {
        (1u8 << self.cadenas.clamp(1, 4)) - 1
    }
}

/// Lo que la memoria de fábrica dice del equipo.
struct Fabrica {
    mac: Mac,
    radios: [Option<Radio>; 2],
}

/// Lee la configuración de radios de la calibración (`conf`: los 16 bytes
/// desde 0x190).
fn radios_de(chip: u16, dbdc: bool, conf: &[u8]) -> [Option<Radio>; 2] {
    let byte = |i: usize| conf.get(i).copied().unwrap_or(0);
    let mut radios = [None, None];
    for (b, lugar) in radios.iter_mut().enumerate().take(if dbdc { 2 } else { 1 }) {
        let (cadenas, flujos, flujos160, g2, g5, g6) = if chip == 0x7915 {
            let mut camino = byte(0) & 7;
            if camino == 0 || camino > 4 {
                camino = 4;
            }
            let (camino, maximo) = if dbdc { (camino.min(2), 2) } else { (camino, 4) };
            let flujos = if dbdc { byte(3) >> (4 * b) & 3 } else { camino };
            let flujos = if flujos == 0 { maximo } else { flujos.min(maximo) };
            let mut sel = byte(b) >> 6;
            if sel == 0 && dbdc {
                sel = if b == 0 { 2 } else { 1 };
            }
            // 1: 5 GHz; 2: 2,4 GHz; si no, las dos.
            // El MT7915 da 160 MHz con la mitad de los flujos y sin dos bandas
            // a la vez.
            let flujos = flujos.min(camino);
            (camino, flujos, if dbdc { 0 } else { flujos / 2 }, sel != 1, sel != 2, false)
        } else {
            let mut camino = byte(b) & 7;
            if camino == 0 || camino > 4 {
                camino = 4;
            }
            let flujos = byte(2 + b) >> 5;
            let flujos = if flujos == 0 { 2 } else { flujos.min(2) };
            // 0: 2,4 GHz; 1: 5 GHz; 2: 6 GHz; 3: 5 y 6 GHz.
            let sel = byte(b) >> 6;
            let flujos = flujos.min(camino);
            (camino, flujos, flujos, sel == 0, sel == 1 || sel == 3, sel == 2 || sel == 3)
        };
        *lugar = Some(Radio { g2, g5, g6, cadenas, flujos, flujos160, canal: None });
    }
    radios
}

/// Una interfaz propia; su lugar en `vifs` es el índice que conoce el chip.
pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub mac: Mac,
    pub enlace: Enlace,
    /// El contexto de canal al que está ligada.
    pub contexto: Option<u8>,
    /// La radio donde está puesto su BSS.
    pub radio: u8,
    /// El código del cifrado de grupo.
    pub cifrado: u8,
    /// El BSS está puesto en el firmware.
    pub bss: bool,
    pub baliza: Option<Baliza>,
    /// Los AID con tramas esperando, un bit por cada uno.
    pub tim: [u8; 251],
}

/// Otra estación puesta.
pub struct Par {
    pub fila: u16,
    pub datos: Estacion,
    pub estado: EstadoEstacion,
    /// Está en la tabla del chip (desde que se asocia).
    pub puesta: bool,
    pub senal: i8,
    pub tasa_rx: Option<Tasa>,
    pub tasa_tx: Option<Tasa>,
    pub ultima: i64,
    pub fallidas: u64,
    /// La última secuencia enviada de cada TID.
    pub secuencia: [u16; 8],
    /// Los TID en que se acordó juntar en A-MSDU al enviarle.
    pub junta: u8,
}

pub struct Chip {
    pub t: Tarjeta,
    pub mcu: Mcu,
    pub avisos: Avisos,
    pub diario: Diario,
    firmware: Firmware,
    reloj: Option<Temporizador>,
    pub mac: Mac,
    pub radios: [Option<Radio>; 2],
    pub region: Option<Region>,
    pub encendida: bool,
    pub suspendida: bool,
    pub vifs: [Option<Vif>; INTERFACES],
    pub pares: Vec<Par>,
    pub contextos: Vec<(u8, Canal)>,
    pub recorrido: Option<Recorrido>,
    /// La interfaz que sonda en la búsqueda.
    pub busca: usize,
    /// Interfaz y hasta cuándo se retiene un canal.
    pub permanencia: Option<(u8, i64)>,
    /// Qué pide recibir el servicio además de lo propio.
    pub filtro: Filtro,
    /// El umbral de RTS.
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
    /// Por qué se dejó de intentar.
    pub perdido: Option<String>,
}

impl Chip {
    pub fn nuevo(t: Tarjeta, avisos: Avisos, diario: Diario, firmware: Firmware) -> Chip {
        Chip {
            t,
            mcu: Mcu::nuevo(Generacion::Connac2),
            avisos,
            diario,
            firmware,
            reloj: Temporizador::crear().ok(),
            mac: [0; 6],
            radios: [None, None],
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
            siguiente_marca: 3,
            eventos: Vec::new(),
            vigia: None,
            cuentas: Contadores::default(),
            rearrancar: None,
            rearranques: 0,
            perdido: None,
        }
    }

    // --- Órdenes ------------------------------------------------------------------

    /// Una orden extendida que el MCU contesta.
    pub fn ext(&mut self, orden: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.pedir(&mut self.t, Orden::Ext(orden), cuerpo, PLAZO).map(|_| ())
    }

    /// Una consulta extendida: devuelve el cuerpo de la respuesta.
    fn consultar(&mut self, orden: u8, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        let r = self.mcu.pedir(&mut self.t, Orden::ExtConsulta(orden), cuerpo, PLAZO)?;
        Ok(r.get(CABECERA_EVENTO..).unwrap_or(&[]).to_vec())
    }

    // --- Arranque -----------------------------------------------------------------

    fn cargar(&mut self) -> Result<(), Fallo> {
        let [parche, wm, wa] = firmware_de(self.t.chip);
        // Se suelta el semáforo del parche por si quedó tomado, y el MCU vuelve
        // a su código de ROM.
        let _ = self.mcu.pedir(&mut self.t, Orden::Simple(cmd::PATCH_SEM_CONTROL), &[0; 4], PLAZO);
        self.mcu.mandar(&mut self.t, Orden::Simple(REINICIAR_MCU), &[1, 0, 0, 0])?;
        esperar(&mut self.t, "que el MCU pida el firmware", 1_000_000, regs::TOP_MISC, regs::FW_STATE, regs::FW_STATE_DESCARGA)?;
        let imagen = self.firmware.leer(parche)?;
        let texto = self.mcu.cargar_parche(&mut self.t, parche, &imagen, TROZO).map_err(|f| f.en("cargar el parche"))?;
        self.diario.anotar(texto);
        for (nombre, es_wa) in [(wm, false), (wa, true)] {
            let imagen = self.firmware.leer(nombre)?;
            let texto = self.mcu.cargar_ram(&mut self.t, nombre, &imagen, TROZO, es_wa).map_err(|f| f.en("cargar el firmware"))?;
            self.diario.anotar(texto);
        }
        esperar(&mut self.t, "que el firmware arranque", 1_000_000, regs::TOP_MISC, regs::FW_STATE, regs::FW_STATE_LISTO)?;
        Ok(())
    }

    /// Un bloque de 16 bytes de la memoria de fábrica; `None` si está vacío.
    fn efuse(&mut self, direccion: u32) -> Result<Option<[u8; 16]>, Fallo> {
        let r = self.consultar(id::EFUSE, &ordenes::leer_efuse(direccion))?;
        if bytes::le32(&r, 4).is_none_or(|v| v == 0) {
            return Ok(None);
        }
        Ok(r.get(8..24).and_then(|d| d.try_into().ok()))
    }

    /// Manda al firmware la calibración de la memoria de fábrica o, si está
    /// vacía, la del archivo de referencia.
    fn calibrar(&mut self) -> Result<Fabrica, Fallo> {
        let chip = self.t.chip;
        let dbdc = chip != 0x7915 || self.t.leer(regs::HW_BOUND) & regs::HW_BOUND_DBDC != 0;
        // La memoria guarda 0x7916 en el chip que PCI llama 0x7906.
        let esperado = if chip == 0x7915 { 0x7915u16 } else { 0x7916 };
        let libres = self.consultar(id::EFUSE_LIBRE, &ordenes::EFUSE_LIBRES).map_err(|f| f.en("mirar la memoria de fábrica"))?;
        let cabeza = if libres.first().is_some_and(|l| *l < 29) { self.efuse(0)? } else { None };
        let propia = cabeza.filter(|c| u16::from_le_bytes([c[0], c[1]]) == esperado);
        if let Some(cabeza) = propia {
            let conf = self.efuse(0x190)?.unwrap_or([0; 16]);
            self.mcu
                .pedir(&mut self.t, Orden::Ext(id::EFUSE_BUFFER), &ordenes::CALIBRACION_DEL_CHIP, PLAZO_ARRANQUE)
                .map_err(|f| f.en("cargar la calibración del chip"))?;
            return Ok(Fabrica { mac: bytes::mac_en(&cabeza, 4).unwrap_or([0; 6]), radios: radios_de(chip, dbdc, &conf) });
        }
        let nombre = match (chip, dbdc) {
            (0x7915, false) => "mediatek/mt7915_eeprom.bin",
            (0x7915, true) => "mediatek/mt7915_eeprom_dbdc.bin",
            _ => "mediatek/mt7916_eeprom.bin",
        };
        self.diario.avisar(format!("la memoria de fábrica del chip está vacía: se usa {}", nombre));
        let largo = if chip == 0x7915 { CALIBRACION_7915 } else { CALIBRACION_7916 };
        let archivo = self.firmware.leer(nombre)?;
        let datos = archivo.get(..largo).ok_or_else(|| Fallo::protocolo(format!("{} es más corto que {} bytes", nombre, largo)))?;
        let paginas = datos.len().div_ceil(1024);
        for (i, pagina) in datos.chunks(1024).enumerate() {
            let cuerpo = ordenes::calibracion(i as u8, paginas as u8, pagina);
            self.mcu
                .pedir(&mut self.t, Orden::Ext(id::EFUSE_BUFFER), &cuerpo, PLAZO_ARRANQUE)
                .map_err(|f| f.en("cargar la calibración de referencia"))?;
        }
        let conf = datos.get(0x190..0x1a0).unwrap_or(&[]);
        Ok(Fabrica { mac: bytes::mac_en(datos, 4).unwrap_or([0; 6]), radios: radios_de(chip, dbdc, conf) })
    }

    /// Vacía los contadores y el estado de una fila de la tabla.
    pub fn actualizar_fila(&mut self, fila: u16) {
        let r = self.t.mapa.wtbl_update;
        self.t.cambiar(r, regs::WTBL_IDX, u32::from(fila) | regs::WTBL_LIMPIAR_ADM);
        let _ = hubo(&mut self.t, 5_000, r, regs::WTBL_OCUPADO, 0);
    }

    fn iniciar_mac(&mut self) {
        let mapa = self.t.mapa;
        let t = &mut self.t;
        t.cambiar(regs::MDP_DCR1, regs::MDP_LARGO, mapa.mdp_largo << 3);
        if t.chip == 0x7915 {
            t.quitar(regs::PLE_HOST_RPT0, regs::PLE_TX_LATENCY);
        } else {
            t.quitar(regs::MDP_DCR2, regs::MDP_TRANS_SHORT);
        }
        // El chip separa las A-MSDU.
        t.poner(regs::MDP_DCR0, regs::MDP_DAMSDU_EN);
        for fila in 0..mapa.filas {
            self.actualizar_fila(fila);
        }
        let t = &mut self.t;
        for banda in 0..2u8 {
            let tmac = regs::tmac(banda) + mapa.tmac_ctcr0;
            t.cambiar(tmac, regs::CTCR0_REFTIME, 0x3f | regs::CTCR0_DDLMT);
            let desplazamiento = u32::from(banda) << 8;
            t.quitar(regs::MDP_BASE + mapa.mdp_bnrcfr0 + desplazamiento, regs::BNRCFR0_AL_MCU);
            t.quitar(regs::MDP_BASE + mapa.mdp_bnrcfr1 + desplazamiento, regs::BNRCFR1_AL_MCU);
            t.cambiar(regs::dma_mac(banda), regs::DMA_DCR0_LARGO | regs::DMA_DCR0_G5, 0x680 << 3);
            t.escribir(regs::rmac(banda) + regs::RMAC_RSVD0, regs::RMAC_EIFS_CLR);
        }
    }

    /// Reinicia la radio, carga el firmware y deja el MAC configurado.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        self.t.preparar().map_err(|f| f.en("preparar el chip"))?;
        self.mcu.reiniciar();
        let revision = self.t.leer(regs::HW_REV) as u8;
        self.diario.anotar(format!("{} revisión {:#04x}", self.nombre(), revision));
        self.cargar()?;
        self.t.pedir_interrupciones();
        let fabrica = self.calibrar()?;
        self.radios = fabrica.radios;
        self.mac = fabrica.mac;
        if self.mac == [0; 6] || self.mac == [0xff; 6] || trama::es_grupo(&self.mac) {
            // Una local, distinta en cada arranque.
            let t = ahora().to_le_bytes();
            self.mac = [0x02, t[0], t[1], t[2], t[3], t[4]];
            self.diario.avisar("la memoria de fábrica no tiene una MAC válida: se usa una local");
        }
        if !self.radios.iter().flatten().any(|r| r.g2 || r.g5 || r.g6) {
            return Err(Fallo::no_soportado("un equipo sin ninguna banda en su memoria de fábrica"));
        }
        self.iniciar_mac();
        Ok(())
    }

    pub fn nombre(&self) -> &'static str {
        if self.t.chip == 0x7915 { "MediaTek MT7915" } else { "MediaTek MT7916" }
    }

    // --- Radios -------------------------------------------------------------------

    /// La primera radio que sirve la banda.
    pub fn radio_de(&self, banda: Banda) -> Option<u8> {
        self.radios.iter().position(|r| r.is_some_and(|r| r.sirve(banda))).map(|i| i as u8)
    }

    /// Pone una radio en un canal.
    pub fn sintonizar(&mut self, canal: &Canal, motivo: u8) -> Result<u8, Fallo> {
        let n = self.radio_de(canal.banda).ok_or_else(|| Fallo::no_soportado(&format!("el canal de {} MHz", canal.primario)))?;
        let Some(radio) = self.radios[usize::from(n & 1)] else { return Ok(n) };
        let cuerpo = ordenes::canal(canal, n, radio.cadenas, radio.cadenas, motivo);
        self.ext(id::CANAL, &cuerpo).map_err(|f| f.en("cambiar de canal"))?;
        self.limitar_potencia(n, canal)?;
        if let Some(r) = self.radios[usize::from(n & 1)].as_mut() {
            r.canal = Some(*canal);
        }
        Ok(n)
    }

    /// El firmware recorta el envío por niveles si el chip se calienta. Estas
    /// órdenes no se contestan.
    fn proteger_del_calor(&mut self, n: u8) -> Result<(), Fallo> {
        let orden = Orden::Ext(id::TERMICO);
        for nivel in 0..4u8 {
            self.mcu.mandar(&mut self.t, orden, &ordenes::ciclo_termico(n, nivel, 100 >> nivel))?;
        }
        self.mcu.mandar(&mut self.t, orden, &ordenes::sin_termico(n))?;
        self.mcu.mandar(&mut self.t, orden, &ordenes::termico(n))
    }

    /// El tope del país para ese canal, tasa por tasa: el firmware saca lo
    /// menor entre esto y lo calibrado.
    pub fn limitar_potencia(&mut self, n: u8, canal: &Canal) -> Result<(), Fallo> {
        let Some(radio) = self.radios[usize::from(n & 1)] else { return Ok(()) };
        let tope = aire::por_cadena(aire::tope(self.region.as_ref(), canal), radio.cadenas);
        self.ext(id::POTENCIA, &ordenes::limites_por_tasa(n, tope)).map_err(|f| f.en("poner el tope de potencia"))
    }

    pub fn encender_radio(&mut self) -> Result<(), Fallo> {
        self.ext(id::TRADUCCION_RX, &ordenes::sin_traduccion())?;
        for n in 0..2u8 {
            let Some(radio) = self.radios[usize::from(n)] else { continue };
            self.ext(id::ENERGIA, &ordenes::despierto(n))?;
            self.ext(id::MAC, &ordenes::mac(n, true)).map_err(|f| f.en("encender el MAC"))?;
            self.ext(id::PROTECCION, &ordenes::umbral_rts(n, self.rts))?;
            self.proteger_del_calor(n).map_err(|f| f.en("activar la protección térmica"))?;
            let de_partida = if radio.g2 {
                2412
            } else if radio.g5 {
                5180
            } else {
                5955
            };
            let Some(canal) = Canal::de_20(de_partida) else { continue };
            let cuerpo = ordenes::canal(&canal, n, radio.cadenas, radio.mascara(), ordenes::CAMBIO_NORMAL);
            self.ext(id::POTENCIA, &ordenes::activar_limites(n)).map_err(|f| f.en("activar el tope de potencia"))?;
            self.limitar_potencia(n, &canal)?;
            self.ext(id::RUTA_RX, &cuerpo).map_err(|f| f.en("preparar la recepción"))?;
        }
        self.encendida = true;
        self.aplicar_filtro();
        Ok(())
    }

    /// Qué tramas deja pasar cada radio: un bit puesto las descarta.
    pub fn aplicar_filtro(&mut self) {
        let f = self.filtro;
        let monitor = self.vifs.iter().flatten().any(|v| v.modo == Modo::Monitor);
        // Una búsqueda con otra MAC necesita oír lo que va a ella.
        let otra_mac = self.recorrido.as_ref().is_some_and(|r| r.que.mac != [0; 6]);
        let mut quitar = regs::RF_SIEMPRE;
        let mut poner = 0;
        if !f.ajenas {
            poner |= regs::RF_AJENAS;
        }
        if !f.fcs_mal {
            poner |= regs::RF_FCS;
        }
        if !f.control {
            poner |= regs::RF_CONTROL;
        }
        if !monitor && !otra_mac {
            poner |= regs::RF_OTRA_UNIDIFUSION;
        }
        quitar |= (regs::RF_AJENAS | regs::RF_FCS | regs::RF_CONTROL | regs::RF_OTRA_UNIDIFUSION) & !poner;
        for n in 0..2u8 {
            if self.radios[usize::from(n)].is_none() {
                continue;
            }
            let base = regs::rmac(n);
            self.t.cambiar(base + regs::RFCR, quitar, poner);
            if f.control {
                self.t.quitar(base + regs::RFCR1, regs::RF1_CONTROL);
            } else {
                self.t.poner(base + regs::RFCR1, regs::RF1_CONTROL);
            }
        }
    }

    pub fn apagar_radio(&mut self) -> Result<(), Fallo> {
        if let Err(f) = self.dejar_de_vigilar() {
            self.diario.avisar(format!("parar el detector de radar: {}", f));
        }
        self.encendida = false;
        for n in 0..2u8 {
            if self.radios[usize::from(n)].is_some() {
                self.ext(id::MAC, &ordenes::mac(n, false))?;
            }
        }
        Ok(())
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
        self.encendida = false;
    }

    // --- Capacidades --------------------------------------------------------------

    pub fn banda(&self, banda: Banda) -> CapacidadesBanda {
        let radio = self.radio_de(banda).and_then(|n| self.radios[usize::from(n & 1)]);
        let flujos = radio.map(|r| r.flujos).unwrap_or(1);
        let flujos160 = if banda == Banda::G2 { 0 } else { radio.map(|r| r.flujos160).unwrap_or(0) };
        let ht = (banda != Banda::G6)
            .then(|| aire::Ht { flujos, ancho40: true, ldpc: true, stbc_tx: true, amsdu_larga: false, densidad: 5 }.armar());
        // En VHT, 160 MHz solo si va con todos los flujos (el MT7915 lo da solo en HE).
        let vht = (banda == Banda::G5).then(|| {
            let ancho160 = flujos160 == flujos;
            aire::Vht { flujos, ancho160, ldpc: true, stbc_tx: true, mpdu_larga: false, beamformee: false }.armar()
        });
        let he = aire::He { banda, flujos, ancho160: flujos160 > 0 }.armar_con_160(flujos160);
        CapacidadesBanda {
            banda,
            canales: aire::canales(banda, 20),
            tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 },
            ht,
            vht,
            he: Some(he),
            he_6ghz: (banda == Banda::G6).then(aire::he_6ghz),
            eht: None,
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        let bandas = [Banda::G2, Banda::G5, Banda::G6].into_iter().filter(|b| self.radio_de(*b).is_some()).map(|b| self.banda(b)).collect();
        let cadenas = self.radios.iter().flatten().map(|r| r.cadenas).max().unwrap_or(1);
        let antenas = (1u8 << cadenas.clamp(1, 4)) - 1;
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::TASA | if self.radio_de(Banda::G5).is_some() { descarga::RADAR } else { 0 },
            radar_ancho_max: self.radio_de(Banda::G5).is_some().then_some(Ancho::M160),
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR,
            bandas,
            cifrados: alloc::vec![Cifrado::Tkip, Cifrado::Ccmp128, Cifrado::Ccmp256, Cifrado::Gcmp128, Cifrado::Gcmp256],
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

    // --- Reloj --------------------------------------------------------------------

    /// Pide un aviso para el instante `plazo`. Sin él, vale la vigilancia de
    /// cada segundo.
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

    // --- Envíos propios -----------------------------------------------------------

    /// La fila de grupo (y del BSS) de la interfaz de ese índice.
    pub fn fila_propia(&self, indice: usize) -> u16 {
        self.t.mapa.filas.saturating_sub(1 + indice as u16)
    }

    /// La tasa fija de una trama de gestión o de grupo.
    pub fn tasa_fija(banda: Banda, basicas: u16, pedida: Option<&Tasa>) -> u16 {
        let posicion = match pedida {
            Some(Tasa::Legado { x100k, .. }) => TASAS_LEGADAS.iter().position(|t| t == x100k),
            _ => None,
        };
        let (modo, indice) = tasas::legada(posicion.unwrap_or_else(|| tasas::mas_baja(basicas, banda != Banda::G2)));
        u16::from(modo) << 6 | u16::from(indice)
    }

    /// Una trama de gestión que arma el propio controlador.
    fn mandar_sonda(&mut self, indice: usize, banda: Banda, radio: u8, trama: &[u8]) {
        let antenas = self.radios[usize::from(radio & 1)].map(|r| r.mascara()).unwrap_or(1);
        let envio = connac::Envio {
            wcid: self.fila_propia(indice),
            omac: indice as u8,
            banda: radio,
            cola: COLA_GESTION,
            usb: false,
            protegida: false,
            bip: false,
            sin_acuse: true,
            tasa: Some(Self::tasa_fija(banda, 0, None)),
            antenas,
            marca: 0,
            numerada: true,
        };
        let Some(txd) = connac::txd(&envio, trama) else { return };
        // Si la cola está llena, la búsqueda sigue escuchando.
        let _ = self.t.transmitir(&Salida {
            banda: radio,
            txd: &txd,
            trama,
            acceso: Acceso::Voz,
            bss: indice as u8,
            cifrada: false,
            gestion: true,
        });
    }

    // --- Búsqueda y permanencia ---------------------------------------------------

    fn solo_escuchar(&self, mhz: u16) -> bool {
        self.region.as_ref().is_some_and(|r| {
            r.canales.iter().find(|c| c.mhz == mhz).is_none_or(|c| c.limites & (limite::SOLO_ESCUCHAR | limite::APAGADO) != 0)
        })
    }

    /// El siguiente canal de la búsqueda, o su fin.
    pub fn seguir_recorrido(&mut self) {
        let Some(mut rec) = self.recorrido.take() else { return };
        let Some((mhz, sondable)) = rec.canales.pop_front() else {
            self.volver_al_canal();
            self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: false });
            return;
        };
        let canal = Canal::de_20(mhz).filter(|c| self.radio_de(c.banda).is_some());
        let Some(canal) = canal else {
            self.recorrido = Some(rec);
            self.avisarse();
            return;
        };
        let radio = match self.sintonizar(&canal, ordenes::CAMBIO_BUSQUEDA) {
            Ok(r) => r,
            Err(f) => {
                self.diario.avisar(format!("buscar en {} MHz: {}", mhz, f));
                self.eventos.push(Evento::FinBusqueda { interfaz: rec.que.interfaz, cancelada: true });
                self.volver_al_canal();
                return;
            }
        };
        let activa = sondable && !rec.que.nombres.is_empty() && !self.solo_escuchar(mhz);
        if activa {
            let banda = self.banda(canal.banda);
            let indice = self.busca;
            let mac = self.vifs.get(indice).and_then(Option::as_ref).map(|v| v.mac).unwrap_or(self.mac);
            for nombre in rec.que.nombres.clone().iter().take(4) {
                let t = rec.sonda(mac, nombre, &banda);
                self.mandar_sonda(indice, canal.banda, radio, &t);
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

    /// Vuelve cada radio al canal de las interfaces que la usan.
    pub fn volver_al_canal(&mut self) {
        self.aplicar_filtro();
        for indice in 0..self.vifs.len() {
            if let Some(c) = self.canal_de(indice)
                && let Err(f) = self.sintonizar(&c, ordenes::CAMBIO_NORMAL)
            {
                self.diario.avisar(format!("volver al canal: {}", f));
            }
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
        let antenas = self.radios.iter().flatten().map(|r| r.mascara()).max().unwrap_or(1);
        let Some(mut r) = connac::leer_trama(p, antenas, monitor.is_some()) else {
            self.cuentas.rx_errores = self.cuentas.rx_errores.saturating_add(1);
            return;
        };
        self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
        self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(r.trama.datos.len() as u64);
        if self.recorrido.is_some() {
            r.trama.marcas |= recibida::EN_BUSQUEDA;
        }
        let destino = trama::Cabecera::de(&r.trama.datos).map(|c| (c.direccion1(), c.direccion2()));
        // La fila de la tabla dice de quién es; si no, la dirección.
        let par = self.pares.iter_mut().find(|x| x.fila == r.wcid || destino.is_some_and(|(_, de)| de == x.datos.mac));
        if let Some(x) = par {
            r.trama.estacion = Some(x.datos.id);
            r.trama.interfaz = Some(x.datos.interfaz);
            x.ultima = ahora();
            if r.trama.senal != 0 {
                // Promedio móvil: la nueva pesa un octavo.
                x.senal = if x.senal == 0 { r.trama.senal } else { ((i16::from(x.senal) * 7 + i16::from(r.trama.senal)) / 8) as i8 };
            }
            if r.trama.tasa.is_some() {
                x.tasa_rx = r.trama.tasa;
            }
        } else if let Some((a, _)) = destino {
            r.trama.interfaz = self.vifs.iter().flatten().find(|v| v.mac == a).map(|v| v.id);
        }
        if monitor.is_some() {
            r.trama.interfaz = monitor;
        }
        n.tramas.push(r.trama);
    }

    fn estados(&mut self, p: &[u8], n: &mut Novedades) {
        for e in connac::leer_estados(p) {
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

    /// Un evento del MCU sin pedir: de ellos solo importa el del radar.
    fn evento(&mut self, p: &[u8]) {
        let generacion = Generacion::Connac2;
        let Some(e) = mcu::leer_evento(generacion, p) else { return };
        if e.eid != radar::EVENTO_EXTENDIDO || e.ext != radar::EXTENDIDO_RADAR {
            return;
        }
        let Some(&rdd) = p.get(generacion.cabecera_evento()) else { return };
        if let Some(mhz) = self.radar_visto(rdd) {
            self.eventos.push(Evento::Radar { mhz });
        }
    }

    fn procesar(&mut self, p: &[u8], n: &mut Novedades) {
        match connac::clase(p) {
            Some(paquete::EVENTO) => self.evento(p),
            Some(paquete::DATOS | paquete::DATOS_DEL_MCU) => self.recibir(p, n),
            Some(paquete::ESTADO_ENVIO) => self.estados(p, n),
            // Los eventos sin pedir (registro y temperatura) no cambian nada.
            _ => {}
        }
    }

    pub fn avisarse(&self) {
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
        // Los que llegaron mientras se esperaba la respuesta de una orden.
        for p in core::mem::take(&mut self.mcu.sueltos) {
            self.evento(&p);
        }
        n.hay_lugar = llegada.hay_lugar;
        self.cuentas.tx_errores = self.cuentas.tx_errores.saturating_add(llegada.fallidas);
        if let Some(c) = llegada.grave {
            self.rearrancar = Some(format!("el firmware dio el error {:#010x}", c));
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
        if llegada.quedan || self.t.hay_pendientes() {
            self.avisarse();
        }
        n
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
    fn vigilar(&mut self) {
        let t = ahora();
        match self.repasar_radar(t) {
            Ok(Some(c)) => match self.sintonizar(&c, ordenes::CAMBIO_NORMAL) {
                Ok(_) => self.eventos.push(Evento::CanalLibre { mhz: c.primario }),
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
        // Un rato sin caídas borra la cuenta.
        if self.rearrancar.is_none() && self.mcu.sin_respuesta == 0 && self.encendida && self.cuentas.rx_tramas > 0 {
            self.rearranques = 0;
        }
    }

    /// El índice (en el chip) de la interfaz `id` del servicio.
    pub fn indice(&self, id: u8) -> Option<usize> {
        self.vifs.iter().position(|v| v.as_ref().is_some_and(|v| v.id == id))
    }

    /// El canal de la interfaz, por su contexto.
    pub fn canal_de(&self, indice: usize) -> Option<Canal> {
        let c = self.vifs.get(indice)?.as_ref()?.contexto?;
        self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)
    }

    /// El grupo de reparto de aire de una interfaz.
    pub fn grupo_de(&self, indice: usize, radio: u8) -> u32 {
        if self.t.chip == 0x7915 { indice as u32 % 16 } else { u32::from(radio) * 4 + indice as u32 % 4 }
    }

    /// Las radios que hay, para el diario.
    pub fn describir_radios(&self) -> String {
        let mut v = String::new();
        for (n, r) in self.radios.iter().enumerate() {
            let Some(r) = r else { continue };
            v.push_str(&format!(
                " radio {}: {}{}{}con {} antenas;",
                n,
                if r.g2 { "2,4 GHz " } else { "" },
                if r.g5 { "5 GHz " } else { "" },
                if r.g6 { "6 GHz " } else { "" },
                r.cadenas
            ));
        }
        v
    }
}

impl Vigilante for Chip {
    fn detector(&self) -> radar::Detector {
        radar::Detector::Mt7915 { antenas: self.t.chip == 0x7915, dos_radios: self.radios.iter().all(Option::is_some) }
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
        self.radios.get(usize::from(rdd)).copied().flatten().and_then(|r| r.canal)
    }

    fn punto_con_radar(&self) -> Option<(u8, Canal)> {
        self.vifs.iter().enumerate().find_map(|(i, v)| {
            let v = v.as_ref().filter(|v| v.modo == Modo::PuntoAcceso && v.bss)?;
            let c = self.canal_de(i).filter(|c| radar::pide_vigilar(self.region.as_ref(), c))?;
            Some((v.radio, c))
        })
    }
}
