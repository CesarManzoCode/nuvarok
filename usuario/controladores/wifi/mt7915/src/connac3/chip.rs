//! El estado del controlador del MT7996 y parientes: arranque, radios,
//! descriptores, búsqueda por programa y lo que llega del aparato.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::manija::Temporizador;
use controlador::familias::wifi::{
    Acceso, Ancho, Baliza, Banda, Canal, Capacidades, CapacidadesBanda, Cifrado, Combinacion, Contadores, Enlace, Enviada, Estacion,
    EstadoEstacion, Evento, Filtro, Interfaz, Mac, Modo, Novedades, Region, Reparto, TASAS_LEGADAS, Tasa, descarga, limite, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};
use mediatek_wifi::connac::{self, COLA_BALIZA, COLA_GESTION, paquete};
use mediatek_wifi::connac3;
use mediatek_wifi::mcu::{self, Generacion, Mcu, Orden, PLAZO, cmd, destino};
use mediatek_wifi::recorrido::Recorrido;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::{aire, bytes, tasas, trama};

use super::eeprom;
use crate::radar::{self, Vigilante};
use super::ordenes::{self, id};
use super::regs::{self, Variante};
use super::tarjeta::{Salida, Tarjeta};

/// Interfaces propias a la vez.
pub const INTERFACES: usize = 4;
/// Estaciones a la vez.
pub const ESTACIONES: u16 = 64;
/// Bandas de MAC que puede tener un chip.
pub const RADIOS: usize = 3;
/// La primera fila de las tasas de arranque en la tabla de tasas fijas; las
/// doce ocupan una de cada dos.
pub const TABLA_DE_TASAS: u8 = 31;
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
/// Filas de la tabla que el firmware duplica.
const DUPLICADAS: u16 = 80;

pub fn ahora() -> i64 {
    biblioteca::tiempo::monotonico()
}

/// La placa según sus integrados de radio; decide el firmware.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    /// MT7996 de 4+4+4 antenas y de 2+3+3.
    T444,
    T233,
    /// MT7992 de 2+3, 2+4 y 4+4.
    T23,
    T24,
    T44,
    T7990,
}

impl Tipo {
    pub fn de(v: Variante, gpio: u32) -> Tipo {
        match v {
            Variante::Mt7996 if gpio & 1 << 19 != 0 => Tipo::T233,
            Variante::Mt7996 => Tipo::T444,
            Variante::Mt7992 if gpio & 1 << 15 != 0 => Tipo::T23,
            Variante::Mt7992 if gpio & 3 << 16 != 0 => Tipo::T44,
            Variante::Mt7992 => Tipo::T24,
            Variante::Mt7990 => Tipo::T7990,
        }
    }
}

/// Dónde están los amplificadores: dentro del integrado de radio, fuera o
/// mezclados; decide la calibración de referencia.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fem {
    Interno,
    Externo,
    Mixto,
}

/// Los archivos de firmware de una placa.
struct Archivos {
    parche: &'static str,
    wm: &'static str,
    /// El DSP y el procesador de datos (WA), donde los hay.
    datos: Option<(&'static str, &'static str)>,
}

fn archivos(tipo: Tipo) -> Result<Archivos, Fallo> {
    macro_rules! a {
        ($c:literal, $s:literal, $dsp:literal) => {
            Archivos {
                parche: concat!("mediatek/mt7996/", $c, "_rom_patch", $s, ".bin"),
                wm: concat!("mediatek/mt7996/", $c, "_wm", $s, ".bin"),
                datos: Some((
                    concat!("mediatek/mt7996/", $c, "_dsp", $dsp, ".bin"),
                    concat!("mediatek/mt7996/", $c, "_wa", $s, ".bin"),
                )),
            }
        };
    }
    Ok(match tipo {
        Tipo::T444 => a!("mt7996", "", ""),
        // La de 2+3+3 usa el DSP de la otra.
        Tipo::T233 => a!("mt7996", "_233", ""),
        Tipo::T44 => a!("mt7992", "", ""),
        Tipo::T23 => a!("mt7992", "_23", "_23"),
        Tipo::T24 => return Err(Fallo::no_soportado("el MT7992 2x4: linux-firmware no trae sus archivos mt7992_*_24.bin")),
        Tipo::T7990 => Archivos {
            parche: "mediatek/mt7996/mt7990_rom_patch.bin",
            wm: "mediatek/mt7996/mt7990_wm.bin",
            datos: None,
        },
    })
}

/// Una radio del chip: una banda de MAC con sus antenas.
#[derive(Clone, Copy)]
pub struct Radio {
    pub banda: Banda,
    /// Cadenas de envío.
    pub cadenas: u8,
    /// Máscara de las de recepción.
    pub recepcion: u8,
    /// Flujos espaciales.
    pub flujos: u8,
    pub canal: Option<Canal>,
}

impl Radio {
    pub fn mascara(&self) -> u8 {
        (1u8 << self.flujos.clamp(1, 4)) - 1
    }
}

/// Las radios que dice la calibración, recortadas a lo que el chip permite
/// (`capacidad`: lo grabado, o 0).
fn radios_de(v: Variante, e: &[u8], capacidad: u32) -> [Option<Radio>; RADIOS] {
    let mut radios = [None; RADIOS];
    for (b, lugar) in radios.iter_mut().enumerate().take(v.bandas()) {
        let banda = match eeprom::banda_de_radio(e, b) {
            1 => Banda::G2,
            2 => Banda::G5,
            3 => Banda::G6,
            _ => continue,
        };
        let (mut camino, mut recepcion, mut flujos) = eeprom::rutas(e, b);
        if capacidad != 0 {
            let de = |desde: usize| (capacidad >> (desde + 3 * b) & 7) as u8;
            flujos = flujos.min(de(1));
            camino = camino.min(de(10));
            recepcion = recepcion.min(de(19));
        }
        if camino == 0 || camino > 5 {
            camino = 5;
        }
        if flujos == 0 || flujos > 4 {
            flujos = 4;
        }
        let flujos = flujos.min(camino);
        // Una antena de recepción más que las de envío.
        let extra = u8::from(recepcion != camino);
        let mascara = (1u8 << camino) - 1 | extra << camino;
        *lugar = Some(Radio { banda, cadenas: camino, recepcion: mascara, flujos, canal: None });
    }
    radios
}

/// Cómo mandar una trama por la radio.
pub struct Descriptor<'a> {
    pub envio: connac::Envio,
    pub trama: &'a [u8],
}

/// Una interfaz propia; su lugar en `vifs` es su número de BSS.
pub struct Vif {
    pub id: u8,
    pub modo: Modo,
    pub mac: Mac,
    pub enlace: Enlace,
    /// El contexto de canal al que está ligada.
    pub contexto: Option<u8>,
    /// La radio donde está puesto su BSS.
    pub radio: u8,
    /// La posición de su MAC en el chip.
    pub omac: u8,
    /// El código del cifrado de grupo.
    pub cifrado: u8,
    /// El BSS está puesto en el firmware.
    pub bss: bool,
    pub baliza: Option<Baliza>,
    /// Los AID con tramas esperando, un bit por cada uno.
    pub tim: [u8; 251],
    /// La dirección del MLD, si es un enlace de una conexión de varios, y su número.
    pub mld: Option<Mac>,
    pub enlace_id: u8,
}

/// Otra estación puesta.
pub struct Par {
    /// La interfaz del chip (índice en `vifs`) por la que habla con ella.
    pub bss: usize,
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
    pub firmware: Firmware,
    reloj: Option<Temporizador>,
    pub tipo: Tipo,
    pub fem: Fem,
    /// Ya se le cargó firmware alguna vez.
    cargado: bool,
    /// Filas de la tabla del chip.
    filas: u16,
    pub mac: Mac,
    pub radios: [Option<Radio>; RADIOS],
    pub region: Option<Region>,
    pub encendida: bool,
    pub suspendida: bool,
    pub vifs: [Option<Vif>; INTERFACES],
    /// La interfaz de varios enlaces: sus `vifs` nacen con cada enlace.
    pub varias: Option<Interfaz>,
    /// Contextos ya ligados a enlaces que aún no tienen interfaz del chip.
    pub esperan: Vec<(u8, u8)>,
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
        let v = t.variante;
        Chip {
            t,
            mcu: Mcu::nuevo(Generacion::Connac3),
            avisos,
            diario,
            firmware,
            reloj: Temporizador::crear().ok(),
            tipo: Tipo::de(v, 0),
            fem: Fem::Externo,
            cargado: false,
            filas: 0,
            mac: [0; 6],
            radios: [None; RADIOS],
            region: None,
            encendida: false,
            suspendida: false,
            vifs: [None, None, None, None],
            varias: None,
            esperan: Vec::new(),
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

    /// Una orden para el procesador de la radio, que la contesta.
    pub fn uni(&mut self, orden: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.uni(&mut self.t, orden, cuerpo)
    }

    /// Una orden para los dos procesadores (interfaces, estaciones y canal).
    pub fn a_ambos(&mut self, orden: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.mcu.uni_a(&mut self.t, orden, destino::AMBOS, cuerpo)
    }

    /// Un parámetro del procesador de datos (o del SDO que lo sustituye).
    fn parametro_de_datos(&mut self, cual: u32, valor: u32) -> Result<(), Fallo> {
        if self.t.variante == Variante::Mt7990 {
            let cuerpo = ordenes::parametro_sdo(cual, valor);
            self.mcu.mandar(&mut self.t, Orden::UniA(id::SDO, destino::DATOS), &cuerpo)
        } else {
            self.mcu.mandar(&mut self.t, Orden::Wa(ordenes::WA_FIJAR), &ordenes::parametro_wa(cual, valor))
        }
    }

    // --- Arranque -----------------------------------------------------------------

    fn cargar(&mut self) -> Result<(), Fallo> {
        let a = archivos(self.tipo)?;
        // Si ya corre un firmware, se le manda volver a su código de ROM.
        if self.t.leer(regs::TOP_MISC) & regs::FW_STATE != regs::FW_STATE_DESCARGA {
            self.mcu.mandar(&mut self.t, Orden::Uni(id::ENERGIA), &ordenes::APAGAR_MCU)?;
        }
        esperar(&mut self.t, "que el MCU pida el firmware", 1_000_000, regs::TOP_MISC, regs::FW_STATE, regs::FW_STATE_DESCARGA)?;
        // Se suelta el semáforo del parche por si quedó tomado.
        let _ = self.mcu.pedir(&mut self.t, Orden::Simple(cmd::PATCH_SEM_CONTROL), &[0; 4], PLAZO);
        let imagen = self.firmware.leer(a.parche)?;
        let texto = self.mcu.cargar_parche(&mut self.t, a.parche, &imagen, TROZO).map_err(|f| f.en("cargar el parche"))?;
        self.diario.anotar(texto);
        let imagen = self.firmware.leer(a.wm)?;
        let texto = self.mcu.cargar_ram(&mut self.t, a.wm, &imagen, TROZO, false).map_err(|f| f.en("cargar el firmware"))?;
        self.diario.anotar(texto);
        if let Some((dsp, wa)) = a.datos {
            let imagen = self.firmware.leer(dsp)?;
            let texto = self.mcu.cargar_dsp(&mut self.t, dsp, &imagen, TROZO).map_err(|f| f.en("cargar el DSP"))?;
            self.diario.anotar(texto);
            let imagen = self.firmware.leer(wa)?;
            let texto = self.mcu.cargar_ram(&mut self.t, wa, &imagen, TROZO, true).map_err(|f| f.en("cargar el firmware de datos"))?;
            self.diario.anotar(texto);
        }
        let listo = if a.datos.is_some() { regs::FW_STATE_LISTO } else { regs::FW_STATE_TRANSMITE };
        esperar(&mut self.t, "que el firmware arranque", 1_000_000, regs::TOP_MISC, regs::FW_STATE, listo)?;
        self.t.por_wa = a.datos.is_some();
        Ok(())
    }

    /// Lo que el chip dice que permite: antenas por banda y filas.
    fn capacidad_del_chip(&mut self) -> Result<u32, Fallo> {
        let r = self.mcu.pedir(&mut self.t, Orden::UniConsulta(id::CHIP), &ordenes::capacidades(), PLAZO)?;
        let cuerpo = r.get(Generacion::Connac3.cabecera_evento() + 4..).unwrap_or(&[]);
        let mut o = 0;
        while let (Some(etiqueta), Some(largo)) = (bytes::le16(cuerpo, o), bytes::le16(cuerpo, o + 2)) {
            let largo = usize::from(largo);
            if largo < 4 || o + largo > cuerpo.len() {
                break;
            }
            if etiqueta == 0x21
                && let Some(v) = bytes::le32(cuerpo, o + 4)
            {
                return Ok(v);
            }
            o += largo;
        }
        Ok(0)
    }

    /// Vacía los contadores y el estado de una fila de la tabla.
    pub fn actualizar_fila(&mut self, fila: u16) {
        let r = if self.t.variante == Variante::Mt7990 { regs::WTBL_UPDATE_7990 } else { regs::WTBL_UPDATE };
        self.t.cambiar(r, regs::WTBL_IDX, u32::from(fila) | regs::WTBL_LIMPIAR_ADM);
        let _ = hubo(&mut self.t, 5_000, r, regs::WTBL_OCUPADO, 0);
    }

    fn iniciar_mac(&mut self) -> Result<(), Fallo> {
        let v = self.t.variante;
        self.t.quitar(regs::MDP_DCR2, regs::MDP_TRANS_SHORT);
        // Sin reordenado por hardware y sin el camino de WED.
        for (etiqueta, valor) in [(2, 0), (4, 3), (5, 1)] {
            self.uni(id::RRO, &ordenes::rro(etiqueta, valor)).map_err(|f| f.en("fijar el reordenado"))?;
        }
        self.parametro_de_datos(ordenes::WA_FORMATO_HIF, ordenes::HIF_TXD_V2_1)?;
        for banda in 0..v.bandas() as u8 {
            let t = &mut self.t;
            t.escribir(regs::rmac(banda) + regs::RSVD0, regs::EIFS_CLR);
            t.quitar(regs::rmac(banda) + regs::MIB_AIRTIME1, 0xffff_0000);
            t.escribir(regs::rmac(banda) + regs::MIB_AIRTIME3, 0);
            t.escribir(regs::rmac(banda) + regs::MIB_AIRTIME4, 0);
            t.quitar(regs::wtbloff(banda) + regs::WTBLOFF_ACR, regs::ADM_BACKOFFTIME);
            t.cambiar(regs::rmac(banda) + regs::MIB_AIRTIME0, regs::MIB_AIRTIME0_CAMPOS, regs::MIB_ED_DESPLAZAMIENTO);
            t.cambiar(regs::wtbloff(banda) + regs::WTBLOFF_RSCR, regs::RSCR_RCPI_CAMPOS, regs::RSCR_RCPI_PARAM);
            t.poner(regs::agg(banda) + regs::AGG_ACR4, regs::AGG_PPDU_TXS2H);
            if v != Variante::Mt7996 {
                self.uni(id::BANDA, &ordenes::mapa_de_bssid(banda))?;
            }
        }
        for i in 0..TASAS_LEGADAS.len().min(12) {
            let (modo, indice) = tasas::legada(i);
            let cuerpo = ordenes::tasa_fija(TABLA_DE_TASAS + 2 * i as u8, u16::from(modo) << 6 | u16::from(indice));
            self.uni(id::TASA_FIJA, &cuerpo).map_err(|f| f.en("cargar la tabla de tasas"))?;
        }
        if v != Variante::Mt7990 {
            let reservadas = self.filas.saturating_sub(if v == Variante::Mt7996 { 64 } else { 32 });
            let interfaces = 19 * v.bandas() as u16;
            let base = (reservadas.saturating_sub(interfaces) + 1).min(0x400).saturating_sub(DUPLICADAS);
            self.uni(id::CHIP, &ordenes::filas_duplicadas(base, DUPLICADAS))?;
        }
        Ok(())
    }

    /// Reinicia la radio, carga el firmware y deja el MAC configurado.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let v = self.t.variante;
        self.t.preparar(self.cargado).map_err(|f| f.en("preparar el chip"))?;
        if v == Variante::Mt7992 {
            for banda in 0..2u32 {
                self.t.quitar(regs::AFE_PLL03 + banda * 0x1000, regs::AFE_PLL03_MSB_EN);
            }
        }
        self.mcu.reiniciar();
        self.mcu.parche_7996 = true;
        let gpio = self.t.leer(regs::PAD_GPIO);
        self.tipo = Tipo::de(v, gpio);
        let revision = self.t.leer(regs::HW_REV) as u8;
        self.diario.anotar(format!("{} revisión {:#04x}", self.nombre(), revision));
        self.cargar()?;
        self.cargado = true;
        self.t.pedir_interrupciones();
        let bandas: Vec<u8> = (0..v.bandas() as u8).collect();
        self.uni(id::AIRE, &ordenes::aire_de_recepcion(&bandas)).map_err(|f| f.en("contar el aire recibido"))?;
        if v != Variante::Mt7990 {
            // Sin descarte aleatorio en el procesador de datos.
            self.parametro_de_datos(ordenes::WA_DESCARTE, 0)?;
        }
        let capacidad = self.capacidad_del_chip().map_err(|f| f.en("preguntar las capacidades"))?;
        let e = self.calibrar()?;
        self.radios = radios_de(v, &e, capacidad);
        if !self.radios.iter().any(Option::is_some) {
            return Err(Fallo::protocolo("la calibración no dice qué bandas sirve el equipo"));
        }
        // Las filas de la tabla: grupos de 256 más las de grupo.
        let grupos = (capacidad >> 28) as u16;
        let grupos = if (2..=4).contains(&grupos) { grupos } else if v == Variante::Mt7996 { 4 } else { 2 };
        self.filas = grupos * 256 + if v == Variante::Mt7996 { 64 } else { 32 };
        self.mac = bytes::mac_en(&e, 4).unwrap_or([0; 6]);
        if self.mac == [0; 6] || trama::es_grupo(&self.mac) {
            // Una local, distinta en cada arranque.
            let t = ahora().to_le_bytes();
            self.mac = [0x02, t[0], t[1], t[2], t[3], t[4]];
            self.diario.avisar("la memoria de fábrica no tiene una MAC válida: se usa una local");
        }
        self.iniciar_mac()?;
        let linea = self.describir_radios();
        self.diario.anotar(linea);
        Ok(())
    }

    /// La calibración de referencia de esta placa.
    pub fn archivo_de_referencia(&self) -> &'static str {
        let interno = self.fem == Fem::Interno;
        match (self.tipo, self.fem) {
            (Tipo::T444, _) if interno => "mediatek/mt7996/mt7996_eeprom_2i5i6i.bin",
            (Tipo::T444, _) => "mediatek/mt7996/mt7996_eeprom.bin",
            (Tipo::T233, _) if interno => "mediatek/mt7996/mt7996_eeprom_233_2i5i6i.bin",
            (Tipo::T233, _) => "mediatek/mt7996/mt7996_eeprom_233.bin",
            (Tipo::T23, _) if interno => "mediatek/mt7996/mt7992_eeprom_23_2i5i.bin",
            (Tipo::T23, _) => "mediatek/mt7996/mt7992_eeprom_23.bin",
            (Tipo::T24, _) => "mediatek/mt7996/mt7992_eeprom_24_2i5i.bin",
            (Tipo::T44, Fem::Interno) => "mediatek/mt7996/mt7992_eeprom_2i5i.bin",
            (Tipo::T44, Fem::Mixto) => "mediatek/mt7996/mt7992_eeprom_2i5e.bin",
            (Tipo::T44, Fem::Externo) => "mediatek/mt7996/mt7992_eeprom.bin",
            (Tipo::T7990, _) if interno => "mediatek/mt7996/mt7990_eeprom_2i5i.bin",
            (Tipo::T7990, _) => "mediatek/mt7996/mt7990_eeprom.bin",
        }
    }

    pub fn nombre(&self) -> &'static str {
        match self.t.variante {
            Variante::Mt7996 => "MediaTek MT7996",
            Variante::Mt7992 => "MediaTek MT7992",
            Variante::Mt7990 => "MediaTek MT7990",
        }
    }

    // --- Radios -------------------------------------------------------------------

    /// La primera radio que sirve la banda.
    pub fn radio_de(&self, banda: Banda) -> Option<u8> {
        self.radios.iter().position(|r| r.is_some_and(|r| r.banda == banda)).map(|i| i as u8)
    }

    pub fn radio(&self, n: u8) -> Option<Radio> {
        self.radios.get(usize::from(n)).copied().flatten()
    }

    fn mandar_canal(&mut self, etiqueta: u16, canal: &Canal, n: u8, motivo: u8) -> Result<(), Fallo> {
        let Some(radio) = self.radio(n) else { return Ok(()) };
        let cuerpo = ordenes::canal(etiqueta, canal, n, radio.cadenas, radio.recepcion, motivo);
        self.a_ambos(id::CANAL, &cuerpo).map_err(|f| f.en("cambiar de canal"))
    }

    /// Pone una radio en un canal.
    pub fn sintonizar(&mut self, canal: &Canal, motivo: u8) -> Result<u8, Fallo> {
        let n = self.radio_de(canal.banda).ok_or_else(|| Fallo::no_soportado(&format!("el canal de {} MHz", canal.primario)))?;
        self.mandar_canal(ordenes::CANAL_CONMUTAR, canal, n, motivo)?;
        self.mandar_canal(ordenes::CANAL_RECEPCION, canal, n, motivo)?;
        self.limitar_potencia(n, canal)?;
        if let Some(r) = self.radios.get_mut(usize::from(n)).and_then(Option::as_mut) {
            r.canal = Some(*canal);
        }
        Ok(n)
    }

    /// El tope del país para ese canal, tasa por tasa: el firmware saca lo
    /// menor entre esto y lo calibrado.
    pub fn limitar_potencia(&mut self, n: u8, canal: &Canal) -> Result<(), Fallo> {
        let Some(radio) = self.radio(n) else { return Ok(()) };
        let tope = aire::por_cadena(aire::tope(self.region.as_ref(), canal), radio.cadenas);
        self.uni(id::POTENCIA, &ordenes::limites_por_tasa(n, tope)).map_err(|f| f.en("poner el tope de potencia"))
    }

    pub fn encender_radio(&mut self) -> Result<(), Fallo> {
        self.uni(id::TRADUCCION_RX, &ordenes::sin_traduccion())?;
        for n in 0..RADIOS as u8 {
            let Some(radio) = self.radio(n) else { continue };
            self.uni(id::BANDA, &ordenes::umbral_rts(n, self.rts))?;
            self.uni(id::BANDA, &ordenes::radio(n, true)).map_err(|f| f.en("encender la radio"))?;
            let mhz = match radio.banda {
                Banda::G2 => 2412,
                Banda::G5 => 5180,
                Banda::G6 => 5955,
            };
            let Some(canal) = Canal::de_20(mhz) else { continue };
            self.mandar_canal(ordenes::CANAL_RECEPCION, &canal, n, ordenes::CAMBIO_NORMAL)?;
            self.uni(id::POTENCIA, &ordenes::activar_limites(n)).map_err(|f| f.en("activar el tope de potencia"))?;
            self.limitar_potencia(n, &canal)?;
            // Protección térmica: cuánto puede transmitir en cada nivel y a
            // qué temperaturas entra.
            for nivel in 0..4u8 {
                self.uni(id::TERMICO, &ordenes::ciclo_termico(n, nivel, 100 >> nivel))?;
            }
            self.uni(id::TERMICO, &ordenes::termico(n, false))?;
            self.uni(id::TERMICO, &ordenes::termico(n, true)).map_err(|f| f.en("activar la protección térmica"))?;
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
        let ajenas = regs::RF_OTRA_UNIDIFUSION | regs::RF_A3_MAC | regs::RF_A3_BSSID | regs::RF_OTRO_TIM;
        let control = regs::RF_CTS | regs::RF_RTS | regs::RF_CTL_RSV;
        let todos = ajenas | control | regs::RF_FCS;
        let mut descartar = 0;
        if !f.ajenas && !monitor && !otra_mac {
            descartar |= ajenas;
        }
        if !f.fcs_mal {
            descartar |= regs::RF_FCS;
        }
        if !f.control && !monitor {
            descartar |= control;
        }
        for n in 0..RADIOS as u8 {
            if self.radio(n).is_none() {
                continue;
            }
            let base = regs::rmac(n);
            self.t.cambiar(base + regs::RFCR, todos, descartar);
            if descartar & regs::RF_CTL_RSV != 0 {
                self.t.poner(base + regs::RFCR1, regs::RF1_CONTROL);
            } else {
                self.t.quitar(base + regs::RFCR1, regs::RF1_CONTROL);
            }
            if descartar & regs::RF_FCS == 0 {
                self.t.poner(base + regs::RFCR1, regs::RF1_TF_AJENAS);
            } else if descartar & regs::RF_OTRA_UNIDIFUSION == 0 {
                self.t.quitar(base + regs::RFCR1, regs::RF1_TF_AJENAS);
            }
        }
    }

    pub fn apagar_radio(&mut self) -> Result<(), Fallo> {
        if let Err(f) = self.dejar_de_vigilar() {
            self.diario.avisar(format!("parar el detector de radar: {}", f));
        }
        self.encendida = false;
        for n in 0..RADIOS as u8 {
            if self.radio(n).is_some() {
                self.uni(id::BANDA, &ordenes::radio(n, false))?;
            }
        }
        Ok(())
    }

    /// Olvida todo lo puesto en el firmware (tras reiniciarlo).
    pub fn olvidar(&mut self) {
        self.vigia = None;
        self.vifs = [None, None, None, None];
        self.varias = None;
        self.esperan.clear();
        self.pares.clear();
        self.contextos.clear();
        self.recorrido = None;
        self.permanencia = None;
        self.marcas = [None; 128];
        self.encendida = false;
    }

    // --- Capacidades --------------------------------------------------------------

    pub fn banda(&self, banda: Banda) -> CapacidadesBanda {
        let flujos = self.radio_de(banda).and_then(|n| self.radio(n)).map(|r| r.flujos).unwrap_or(1);
        let ancho160 = banda != Banda::G2;
        // En 6 GHz no hay HT ni VHT.
        let ht = (banda != Banda::G6)
            .then(|| aire::Ht { flujos, ancho40: true, ldpc: true, stbc_tx: flujos > 1, amsdu_larga: false, densidad: 5 }.armar());
        let vht = (banda == Banda::G5)
            .then(|| aire::Vht { flujos, ancho160, ldpc: true, stbc_tx: flujos > 1, mpdu_larga: false, beamformee: false }.armar());
        CapacidadesBanda {
            banda,
            canales: aire::canales(banda, 20),
            tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 },
            ht,
            vht,
            he: Some(aire::He { banda, flujos, ancho160 }.armar()),
            he_6ghz: (banda == Banda::G6).then(aire::he_6ghz),
            eht: Some(aire::Eht { banda, flujos, ancho160, ancho320: banda == Banda::G6 }.armar()),
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        let bandas = [Banda::G2, Banda::G5, Banda::G6].into_iter().filter(|b| self.radio_de(*b).is_some()).map(|b| self.banda(b)).collect();
        let flujos = self.radios.iter().flatten().map(|r| r.flujos).max().unwrap_or(1);
        let antenas = (1u8 << flujos.clamp(1, 4)) - 1;
        // Con dos o tres radios, un enlace en cada una a la vez.
        let radios = self.radios.iter().flatten().count().min(3) as u8;
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::TASA | if self.radio_de(Banda::G5).is_some() { descarga::RADAR } else { 0 },
            radar_ancho_max: self.radio_de(Banda::G5).is_some().then_some(Ancho::M160),
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | if radios > 1 { sabe::MULTIENLACE } else { 0 },
            enlaces: radios.max(1),
            // Enlaces simultáneos menos uno.
            mld: u16::from(radios.saturating_sub(1)),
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

    // --- Envíos -------------------------------------------------------------------

    /// La fila de grupo (y del BSS) de la interfaz de ese índice.
    pub fn fila_propia(&self, indice: usize) -> u16 {
        self.filas.saturating_sub(1 + indice as u16)
    }

    /// La posición en la tabla de tasas fijas para una trama de gestión o de
    /// grupo.
    pub fn tasa_fija(banda: Banda, basicas: u16, pedida: Option<&Tasa>) -> u16 {
        let posicion = match pedida {
            Some(Tasa::Legado { x100k, .. }) => TASAS_LEGADAS.iter().position(|t| t == x100k),
            _ => None,
        };
        let posicion = posicion.unwrap_or_else(|| tasas::mas_baja(basicas, banda != Banda::G2));
        u16::from(TABLA_DE_TASAS) + 2 * posicion.min(11) as u16
    }

    /// El descriptor de una trama, con lo que este chip cambia sobre el común.
    pub fn descriptor(&self, d: &Descriptor<'_>) -> Option<[u32; 16]> {
        let mut t = connac3::txd(&d.envio, d.trama)?;
        let c = trama::Cabecera::de(d.trama)?;
        let baliza = d.envio.cola == COLA_BALIZA;
        let grupo = trama::es_grupo(&c.direccion1());
        let eapol = c.es_datos() && d.trama.get(c.largo() + 6..c.largo() + 8) == Some(&[0x88, 0x8e]);
        if baliza {
            // Formato «para el firmware», sin ahorro y con todos los intentos.
            t[0] |= 3 << 23;
            t[3] |= 0x1f << 11;
        } else {
            t[3] |= 1 << 29;
        }
        t[6] |= 1 << 28;
        // La MAC no se traduce en las colas de gestión y baliza, ni en EAPOL.
        let sin_traducir = d.envio.cola >= COLA_GESTION || eapol || (c.es_datos() && grupo);
        if !sin_traducir {
            t[6] &= !(1 << 3);
        }
        if self.t.variante != Variante::Mt7996 {
            t[6] &= !(0x3f << 4);
            if !c.es_gestion() {
                t[6] |= 1 << 10;
            }
        }
        if t[1] & 1 << 31 != 0 {
            t[6] |= 1 << 25;
            t[3] |= 1 << 28;
        }
        if self.t.variante == Variante::Mt7990
            && c.es_gestion()
            && let Some(tid) = c.pide_agregar()
        {
            t[6] |= u32::from(tid & 7) << 8;
        }
        Some(t)
    }

    /// Una trama de gestión que arma el propio controlador.
    fn mandar_sonda(&mut self, indice: usize, banda: Banda, radio: u8, trama: &[u8]) {
        let antenas = self.radio(radio).map(|r| r.mascara()).unwrap_or(1);
        let omac = self.vifs.get(indice).and_then(Option::as_ref).map(|v| v.omac).unwrap_or(0);
        let envio = connac::Envio {
            wcid: self.fila_propia(indice),
            omac,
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
        let Some(txd) = self.descriptor(&Descriptor { envio, trama }) else { return };
        // Si la cola está llena, la búsqueda sigue escuchando.
        let _ = self.t.transmitir(&Salida {
            banda: radio,
            txd: &txd,
            trama,
            acceso: Acceso::Voz,
            bss: indice as u8,
            cifrada: false,
            gestion: true,
            estacion: None,
            agrega: None,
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
        self.marcas[usize::from(n & 127)] = Some((marca, estacion));
        n
    }

    fn recibir(&mut self, p: &[u8], n: &mut Novedades) {
        let monitor = self.vifs.iter().flatten().find(|v| v.modo == Modo::Monitor).map(|v| v.id);
        let antenas = self.radios.iter().flatten().map(|r| r.mascara()).max().unwrap_or(1);
        let Some(mut r) = connac3::leer_trama(p, antenas, monitor.is_some()) else {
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
        let par = self.pares.iter_mut().find(|x| {
            x.fila == r.wcid || destino.is_some_and(|(_, de)| de == x.datos.mac || x.datos.enlaces.first().is_some_and(|e| e.mac == de))
        });
        if let Some(x) = par {
            r.trama.estacion = Some(x.datos.id);
            r.trama.interfaz = Some(x.datos.interfaz);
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
        // Cuatro palabras de cabecera del paquete y doce por aviso.
        for e in connac3::leer_estados(p, 4, 12) {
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
        let generacion = Generacion::Connac3;
        let Some(e) = mcu::leer_evento(generacion, p) else { return };
        if e.eid != radar::UNIFICADO_RADAR || e.opcion & 4 == 0 {
            return;
        }
        // Cuatro bytes reservados y la cabecera de la etiqueta antes de la banda.
        let Some(&rdd) = p.get(generacion.cabecera_evento() + 8) else { return };
        if let Some(mhz) = self.radar_visto(rdd) {
            self.eventos.push(Evento::Radar { mhz });
        }
    }

    fn procesar(&mut self, p: &[u8], n: &mut Novedades) {
        match connac3::clase(p) {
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

    /// Las radios que hay, para el diario.
    pub fn describir_radios(&self) -> String {
        let mut v = String::new();
        for (n, r) in self.radios.iter().enumerate() {
            let Some(r) = r else { continue };
            let banda = match r.banda {
                Banda::G2 => "2,4",
                Banda::G5 => "5",
                Banda::G6 => "6",
            };
            v.push_str(&format!(" radio {}: {} GHz con {} antenas y {} flujos;", n, banda, r.cadenas, r.flujos));
        }
        v
    }
}

/// El detector que mira la radio `n`: la de la banda 2 usa el primero.
fn detector_de(n: u8) -> u8 {
    u8::from(n != 2)
}

impl Vigilante for Chip {
    fn detector(&self) -> radar::Detector {
        radar::Detector::Mt7996
    }

    fn vigia(&mut self) -> &mut Option<radar::Vigia> {
        &mut self.vigia
    }

    fn region_de_radar(&self) -> u8 {
        self.region.as_ref().map_or(0, |r| r.radar)
    }

    fn orden_de_radar(&mut self, m: radar::Mando) -> Result<(), Fallo> {
        match m {
            radar::Mando::Unificada(orden, cuerpo) => self.uni(orden, &cuerpo),
            radar::Mando::Extendida(..) => Err(Fallo::no_soportado("esa orden del detector de radar")),
        }
    }

    fn canal_de_la_banda(&self, rdd: u8) -> Option<Canal> {
        let n = self.radio_de(Banda::G5)?;
        self.radio(n).filter(|_| detector_de(n) == rdd).and_then(|r| r.canal)
    }

    fn punto_con_radar(&self) -> Option<(u8, Canal)> {
        self.vifs.iter().enumerate().find_map(|(i, v)| {
            let v = v.as_ref().filter(|v| v.modo == Modo::PuntoAcceso && v.bss)?;
            let c = self.canal_de(i).filter(|c| radar::pide_vigilar(self.region.as_ref(), c))?;
            Some((detector_de(v.radio), c))
        })
    }
}
