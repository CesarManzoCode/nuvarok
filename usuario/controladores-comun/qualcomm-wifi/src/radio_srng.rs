//! Los chips con anillos SRNG (ath11k y ath12k) como radio de la familia
//! `wifi`: el arranque del firmware (MHI, QMI, motores de copia, HTC, WMI y los
//! anillos HTT), las órdenes y lo que llega. Cada módulo pone los datos de sus
//! chips (`Equipo`), su encendido (`Hardware`) y su camino de datos (`Datos`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    AccionBa, Ahorro, Ancho, Baliza, Banda, Buscar, Canal, CanalChip, CanalPermitido, Capacidades, CapacidadesBanda, Cifrado,
    Combinacion, Contadores, Edca, Enlace, ErrorTx, Mac, Modo, Ocupacion, Reanudacion, Region, Reparto as RepartoFamilia, TASAS_LEGADAS,
    Trama, descarga, limite, mhz_de, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Vectores, dma};
use controlador::{Causa, Con, Fallo, Firmware, espera};
use crate::archivos;
use crate::ce_srng::{Forma as FormaCe, RegistrosCe, Tubo};
use crate::htc::{Htc, SERVICIO_HTT, SERVICIO_WMI_CONTROL};
use crate::htt;
use crate::le::{Armado, o16, o32};
use crate::mac::{Asociacion, Instalacion, Radio, Suceso};
use crate::mhi::{Forma as FormaMhi, Mhi};
use crate::pcie;
use crate::srng::{Punteros, Ventana};
use crate::wlfw::{Forma as FormaWlfw, Wlfw};
use crate::wmi::{
    self, Arranque, ArranqueMlo, Asociado, Aviso, Basico, Busqueda, CanalFw, Companero, EhtBanda, Extendido, Generacion, Orden, ParMlo, Perfil, PorBanda, RadioEht,
    Recursos, Reparto, Sabe,
    canal_bandera, modo as modo_fisico, par_bandera, servicio, tasa_bandera,
};

/// Cuándo se le da aparte la calibración del aparato.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Calibracion {
    /// Solo si el dato de la placa no es un ELF (que ya la lleva).
    ConPlacaBinaria,
    Siempre,
    Nunca,
}

/// Lo que distingue a un chip.
pub struct Equipo {
    pub nombre: &'static str,
    pub carpeta: &'static str,
    /// Las marcas de `firmware-2.bin` y de `board-2.bin`.
    pub marca_firmware: &'static str,
    pub marca_placa: &'static str,
    pub generacion: Generacion,
    pub perfil: Perfil,
    /// Motores de copia del equipo y entradas `(salida, entrada)` de cada uno.
    pub ce: &'static [RegistrosCe],
    /// Números de anillo del primer motor: de salida, de llegada y de estado.
    pub ids_ce: (u16, u16, u16),
    /// Desde qué número los anillos los lleva el firmware.
    pub primer_lmac: u16,
    /// El número del anillo de enlaces libres.
    pub anillo_enlaces: u16,
    pub motores: &'static [(u32, u32)],
    /// Motores por los que llega algo, los de WMI y HTT y los que no avisan.
    pub ce_llegadas: &'static [usize],
    pub ce_wmi: usize,
    pub ce_htt: usize,
    pub ce_sin_aviso: &'static [usize],
    /// Lo que se le dice al firmware por QMI.
    pub instancia: u32,
    pub modo_memoria: u8,
    pub plataforma: u8,
    pub funciones: u64,
    pub direccion_bdf: u64,
    pub presta_caldb: bool,
    pub calibracion: Calibracion,
    /// Los metadatos de envío de la segunda versión.
    pub metadatos_v2: bool,
    pub largo_placa: usize,
    pub aviso_listo: &'static [u16],
    pub ini: bool,
    pub motores_fw: &'static [[u32; 5]],
    pub servicios: &'static [[u32; 3]],
    pub preguntar_phy: bool,
    /// Pares multienlace; 0 si con el chip no se usan varios enlaces.
    pub pares_mlo: u16,
    /// Sirve de monitor.
    pub monitor: bool,
    /// Canales, elementos y plazo del MHI.
    pub mhi: (u32, usize, u32),
    pub ventanas_fijas: bool,
    /// Una sola radio para todas las bandas.
    pub un_radio: bool,
    /// Sus dos MAC trabajan a la vez, una en cada banda.
    pub dos_bandas: bool,
    /// El firmware lleva el ahorro completo del chip en reposo.
    pub reposo: bool,
    /// El firmware busca la base regulatoria.
    pub base_regulatoria: bool,
    /// El país se cambia en marcha (si no, solo se dice al principio).
    pub pais_actual: bool,
    /// El firmware usa créditos en el extremo de WMI.
    pub creditos: bool,
}

/// Lo que cada módulo sabe de sus chips.
pub trait Hardware: Sync {
    fn equipo(&'static self) -> &'static Equipo;
    /// Reinicio global; `encender` además prepara el enlace.
    fn reiniciar(&self, v: &mut Ventana, encender: bool) -> Result<(), Fallo>;
    /// El camino de datos, con sus anillos ya puestos.
    fn datos(&'static self, dma: &Dma, v: &mut Ventana, p: &Punteros, msi: (u64, u32)) -> Result<Box<dyn Datos>, Fallo>;
}

/// A quién va una trama que se envía.
#[derive(Clone, Copy, Default)]
pub struct Destino {
    pub vdev: u8,
    pub radio: u32,
    /// La interfaz es una estación: todo va por su punto de acceso, cuyos datos
    /// de búsqueda siguen.
    pub estacion: bool,
    pub indice: u16,
    pub marca: u16,
}

#[derive(Default, Clone, Copy)]
pub struct Cuentas {
    pub rx_tramas: u64,
    pub rx_bytes: u64,
    pub rx_errores: u64,
    pub rx_fragmentos: u64,
    pub tx_tramas: u64,
    pub tx_bytes: u64,
    pub tx_sin_acuse: u64,
}

/// El camino de datos de una generación de chips.
pub trait Datos: Send {
    /// Los mensajes HTT con que se le presentan sus anillos al firmware.
    fn mensajes_htt(&self, p: &Punteros, msi: (u64, u32)) -> Vec<Vec<u8>>;
    /// Un vdev nuevo, o que se va (`None`).
    fn vdev(&mut self, _v: &mut Ventana, _vdev: u8, _modo: Option<Modo>) {}
    /// Pone o quita el modo monitor; los mensajes HTT que hay que mandar.
    fn monitor(&mut self, _si: bool) -> Vec<Vec<u8>> {
        Vec::new()
    }
    fn lugar(&self, p: &Punteros) -> bool;
    /// Manda una trama «native wifi»; `false` si no hay lugar.
    fn enviar(&mut self, v: &mut Ventana, p: &Punteros, trama: &[u8], tid: u8, destino: &Destino, marca: u32) -> bool;
    /// Vacía los anillos de llegada; `mhz` es el canal actual.
    fn atender(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, a: &mut Vec<Suceso>);
    /// Las colas de reordenamiento de un par nuevo: (TID, dirección).
    #[allow(clippy::too_many_arguments)]
    fn crear_colas(
        &mut self,
        dma: &Dma,
        v: &mut Ventana,
        p: &Punteros,
        vdev: u8,
        mac: Mac,
        par: u16,
        diario: &mut Diario,
    ) -> Result<Vec<(u8, u64)>, Fallo>;
    /// Cambia la ventana de un TID. Devuelve la dirección de su cola si hay
    /// que contársela al firmware.
    #[allow(clippy::too_many_arguments)]
    fn ventana(
        &mut self,
        v: &mut Ventana,
        p: &Punteros,
        vdev: u8,
        mac: Mac,
        tid: u8,
        ventana: u16,
        secuencia: Option<u16>,
    ) -> Result<Option<u64>, Fallo>;
    /// Que se compruebe (o no) el número de paquete de lo dirigido.
    fn numerar(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo>;
    fn borrar_colas(&mut self, v: &mut Ventana, p: &Punteros, vdev: u8, mac: Mac);
    /// Que un par de otro enlace use las colas de `con`; `None` si no se puede.
    fn compartir_colas(&mut self, _vdev: u8, _mac: Mac, _con_vdev: u8, _con: Mac) -> Option<Vec<(u8, u64)>> {
        None
    }
    fn estado(&self, p: &Punteros) -> String;
    fn cuentas(&self) -> Cuentas;
}

const PLAZO_US: u64 = 5_000_000;
const PLAZO_ORDEN_US: u64 = 3_000_000;
const MAX_VDEVS: usize = 4;
/// Tramas de gestión en manos del firmware.
const GESTIONES: usize = 16;
const BUFFER_GESTION: usize = 2048;
const MAX_BALIZA: usize = 1800;
const CANALES_POR_ORDEN: usize = 40;
/// El motor por el que sale el control del HTC.
const CE_CONTROL: usize = 0;
/// Parámetros de la radio.
mod de_radio {
    pub const CADENAS_TX: u32 = 0x1;
    pub const CADENAS_RX: u32 = 0x2;
    pub const POTENCIA_2G: u32 = 0x3;
    pub const POTENCIA_5G: u32 = 0x4;
    pub const ANCHO_DINAMICO: u32 = 0xa;
    pub const PMF_QOS: u32 = 0x22;
    pub const ARP_SIN_PRIORIDAD: u32 = 0x23;
    pub const REPOSO: u32 = 0x2c;
    pub const MULTIDIFUSION_MALLA: u32 = 0x8f;
}
/// Parámetros de un vdev.
mod de_vdev {
    pub const INTERVALO_BALIZA: u32 = 0x3;
    pub const RANURA: u32 = 0x7;
    pub const PREAMBULO: u32 = 0x8;
    pub const DTIM: u32 = 0xd;
    pub const CLAVE_POR_OMISION: u32 = 0x21;
    pub const FLUJOS: u32 = 0x22;
    pub const ENCAPSULADO_ENVIO: u32 = 0x30;
    pub const ENCAPSULADO_LLEGADA: u32 = 0x5b;
    /// El valor «wifi nativo» de los dos encapsulados.
    pub const NATIVO: u32 = 1;
}
/// Parámetros de un par.
const PAR_REPARTO: u32 = 0x13;
/// Por dispersión, al primer anillo de llegada.
const REPARTO_POR_DISPERSION: u32 = 3;

const TIPO_AP: u32 = 1;
const TIPO_ESTACION: u32 = 2;
const TIPO_MONITOR: u32 = 4;

const CANALES_2G: [u8; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
const CANALES_5G: [u8; 28] =
    [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165, 169, 173, 177];

struct Par {
    vdev: u8,
    mac: Mac,
    /// El número que le da el firmware al darlo de alta.
    id: Option<u16>,
    marca: u16,
    par_hw: u16,
}

#[derive(Default)]
struct Vdev {
    usado: bool,
    modo: Modo,
    mac: Mac,
    bssid: Mac,
    canal: Canal,
    enlace: Enlace,
    mlo: Option<DeEnlace>,
}

/// Un vdev que es un enlace de una conexión de varios.
#[derive(Clone, Copy)]
struct DeEnlace {
    mld: Mac,
    enlace: u8,
    principal: bool,
    /// El orden en que se le dio de alta en la conexión.
    logico: u8,
}

/// Lo que se espera mientras se atiende todo lo demás.
#[derive(Default)]
struct Esperado {
    control: Vec<Vec<u8>>,
    basico: Option<Basico>,
    extendido: Option<Extendido>,
    extendido2: Option<Vec<RadioEht>>,
    listo: Option<(Mac, u32)>,
    version: Option<(u8, u8)>,
    vdev: Option<(u32, u32)>,
    borrado: Option<Mac>,
}

pub struct RadioSrng {
    aparato: Aparato,
    dma: Dma,
    v: Ventana,
    punteros: Punteros,
    hw: &'static dyn Hardware,
    eq: &'static Equipo,
    firmware: Firmware,
    identidad: (u16, u16, u16, u16),
    diario: Diario,
    /// La interrupción: viva mientras viva la radio.
    _vectores: Vectores,
    msi: (u64, u32),
    mhi: Option<Mhi>,
    wlfw: Wlfw,
    /// El firmware recibió la orden de ponerse en marcha.
    en_marcha: bool,
    tubos: Vec<Tubo>,
    htc: Htc,
    extremo_wmi: u8,
    extremo_htt: u8,
    dp: Option<Box<dyn Datos>>,
    sabe: Sabe,
    basico: Basico,
    /// El identificador de la radio en las órdenes.
    radio: u32,
    dos: Option<PorBanda>,
    cinco: Option<PorBanda>,
    /// Lo de EHT del modo de radio elegido, y si en 6 GHz llega a 320 MHz.
    eht: Option<RadioEht>,
    eht_320: bool,
    /// El número que el chip da a la radio para los enlaces.
    radio_hw: u32,
    /// Frecuencias que cubre el chip: (desde, hasta) en 2,4 y en 5/6 GHz.
    rango_2g: (u32, u32),
    rango_5g: (u32, u32),
    cadenas_tx: u8,
    cadenas_rx: u8,
    mac: Mac,
    vdevs: [Vdev; MAX_VDEVS],
    pares: Vec<Par>,
    region: Vec<CanalPermitido>,
    pais: [u8; 2],
    cola: Vec<Suceso>,
    esperado: Esperado,
    gestiones: Option<Coherente>,
    gestion_marca: [Option<u32>; GESTIONES],
    lleno: bool,
    corriendo: bool,
    caidas: u32,
    /// La región de radares que dijo el firmware.
    region_radar: u32,
    cuentas: Contadores,
}

/// El orden con que se prefiere cada modo de reparto de radios (menor primero).
fn prioridad(modo: u32) -> u32 {
    match modo {
        // Las dos bandas a la vez y además dos de 5 GHz; las dos a la vez; una
        // u otra; dos de 5 GHz; pasivo; una sola.
        4 => 0,
        1 => 1,
        5 => 2,
        3 => 3,
        2 => 4,
        0 => 5,
        _ => 6,
    }
}

/// El modo de 802.11be de un canal; `None` si no hay (80+80).
fn modo_eht(banda: Banda, ancho: Ancho) -> Option<u32> {
    Some(match (banda == Banda::G2, ancho) {
        (true, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::EHT20_2,
        (true, _) => modo_fisico::EHT40_2,
        (false, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::EHT20,
        (false, Ancho::M40) => modo_fisico::EHT40,
        (false, Ancho::M80) => modo_fisico::EHT80,
        (false, Ancho::M160) => modo_fisico::EHT160,
        (false, Ancho::M320) => modo_fisico::EHT320,
        (false, Ancho::M80Mas80) => return None,
    })
}

/// Los trozos de 20 MHz de `canal` que se usan, según los que el `EHT Operation`
/// de la red da por apagados (bit a bit desde el borde de abajo).
fn perforado(operacion: &[u8], canal: &Canal) -> u32 {
    // {parámetros, MCS básicos (4), control, centro 0, centro 1, apagados (2)}.
    let (Some(&parametros), Some(info)) = (operacion.first(), operacion.get(5..10)) else { return u32::MAX };
    if parametros & 0x03 != 0x03 {
        return u32::MAX;
    }
    let ancho_red: u16 = match info[0] & 7 {
        0 => 20,
        1 => 40,
        2 => 80,
        3 => 160,
        4 => 320,
        _ => return u32::MAX,
    };
    let numero = if ancho_red >= 160 { info[2] } else { info[1] };
    let Some(centro_red) = mhz_de(canal.banda, numero) else { return u32::MAX };
    let ancho = canal.ancho.mhz().max(20);
    let centro = if canal.centro == 0 { canal.primario } else { canal.centro };
    let (abajo_red, abajo) = (centro_red.saturating_sub(ancho_red / 2), centro.saturating_sub(ancho / 2));
    let desde = u32::from(abajo.saturating_sub(abajo_red) / 20);
    let trozos = u32::from(ancho / 20).min(16);
    let apagados = u32::from(u16::from_le_bytes([info[3], info[4]])).checked_shr(desde).unwrap_or(0) & ((1 << trozos) - 1);
    !apagados
}

/// Lo de EHT de un par, sobre lo que ya se puso de HE. Devuelve los flujos.
#[allow(clippy::too_many_arguments)]
fn par_eht(p: &mut Asociado, eht: &[u8], he: &[u8], ancho: Ancho, dos: bool, es_punto: bool, propio: &EhtBanda, limite: u8) -> Option<u32> {
    let fijo = eht.first_chunk::<11>()?;
    let anchos = *he.get(6)?;
    let mut palabras = [0u8; 12];
    palabras[..9].copy_from_slice(&fijo[2..]);
    // El MCS 15 solo si lo admiten los dos.
    palabras[6] &= !0x78 | propio.phy[1].to_le_bytes()[2];
    // Los grupos de MCS: 0-7, 8-9, 10-11 y 12-13.
    let juego = |m: [u8; 4]| {
        let nibble = |b: u8, envio: bool| u32::from((if envio { b >> 4 } else { b & 0x0f }).min(limite));
        let todo = |envio: bool| (0..4).fold(0u32, |w, i| w | nibble(m[i], envio) << (4 * i));
        (todo(false), todo(true))
    };
    // Con 80 MHz o más van tres octetos: 0-9, 10-11 y 12-13.
    let tres = |d: usize| eht.get(d..d + 3).map(|m| juego([m[0], m[0], m[1], m[2]]));
    let mut juegos = Vec::new();
    let solo20 = if dos { anchos & 0x02 == 0 } else { anchos & 0x1c == 0 };
    // `es_punto`: el punto somos nosotros y el par es una estación.
    if solo20 && es_punto {
        let m = eht.get(11..15)?;
        juegos.push(juego([m[0], m[1], m[2], m[3]]));
    } else {
        juegos.push(tres(11)?);
        let mut d = 14;
        if !dos && anchos & 0x08 != 0 {
            if ancho >= Ancho::M80Mas80 {
                juegos.push(tres(d)?);
            }
            d += 3;
        }
        if ancho == Ancho::M320 && fijo[2] & 0x02 != 0 {
            juegos.push(tres(d)?);
        }
    }
    let flujos = juegos.iter().flat_map(|j| (0..4).map(move |i| j.0 >> (4 * i) & 0xf)).max().unwrap_or(0);
    p.eht_mac = [u32::from(u16::from_le_bytes([fijo[0], fijo[1]])), 0];
    p.eht_phy = [o32(&palabras, 0), o32(&palabras, 4), o32(&palabras, 8)];
    p.eht_mcs = juegos;
    p.banderas_ext = 1 | u32::from(ancho == Ancho::M320) << 1;
    Some(flujos)
}

/// Las categorías con U-APSD como las pide el firmware: entrega y disparo de
/// cada una.
fn uapsd_firmware(uapsd: u8) -> u32 {
    // Bit 0 voz, 1 video, 2 fondo, 3 normal; el firmware las numera al revés.
    let mut m = 0;
    for (bit, desde) in [(0u8, 6u32), (1, 4), (2, 2), (3, 0)] {
        if uapsd & (1 << bit) != 0 {
            m |= 0x3 << desde;
        }
    }
    m
}

impl RadioSrng {
    #[allow(clippy::too_many_arguments)]
    pub fn nuevo(
        aparato: Aparato,
        v: Ventana,
        hw: &'static dyn Hardware,
        vectores: Vectores,
        firmware: Firmware,
        identidad: (u16, u16, u16, u16),
        diario: Diario,
    ) -> Result<RadioSrng, Fallo> {
        let msi = pcie::aviso_msi(&aparato)?;
        // El firmware y los anillos viven en los primeros 4 GiB.
        let dma = Dma::nuevo(&aparato, 32)?;
        let punteros = Punteros::nuevos(&dma, hw.equipo().primer_lmac, hw.equipo().anillo_enlaces)?;
        let mut a = RadioSrng {
            aparato,
            dma,
            v,
            punteros,
            hw,
            eq: hw.equipo(),
            firmware,
            identidad,
            diario,
            _vectores: vectores,
            msi,
            mhi: None,
            wlfw: Wlfw::default(),
            en_marcha: false,
            tubos: Vec::new(),
            htc: Htc::nuevo(false),
            extremo_wmi: 0,
            extremo_htt: 0,
            dp: None,
            sabe: Sabe::default(),
            basico: Basico::default(),
            radio: 0,
            dos: None,
            cinco: None,
            eht: None,
            eht_320: false,
            radio_hw: 0,
            rango_2g: (0, 0),
            rango_5g: (0, 0),
            cadenas_tx: 1,
            cadenas_rx: 1,
            mac: [0; 6],
            vdevs: Default::default(),
            pares: Vec::new(),
            region: Vec::new(),
            pais: *b"00",
            cola: Vec::new(),
            esperado: Esperado::default(),
            gestiones: None,
            gestion_marca: [None; GESTIONES],
            lleno: false,
            corriendo: false,
            caidas: 0,
            region_radar: 0,
            cuentas: Contadores::default(),
        };
        a.arrancar()?;
        Ok(a)
    }

    // --- Arranque y parada ------------------------------------------------------------------------

    fn arrancar(&mut self) -> Result<(), Fallo> {
        let r = self.arrancar_de_verdad();
        if let Err(f) = &r {
            let estado = self.estado_texto();
            self.diario.avisar(format!("no arrancó: {} ({})", f, estado));
            let _ = self.detener();
        }
        r
    }

    fn estado_texto(&mut self) -> String {
        let mut s = match &self.mhi {
            Some(m) => m.estado_texto(&mut self.v),
            None => String::from("sin MHI"),
        };
        if let Some(dp) = &self.dp {
            s.push_str("; ");
            s.push_str(&dp.estado(&self.punteros));
        }
        s
    }

    /// Un archivo de la carpeta del chip.
    fn archivo(&self, nombre: &str) -> Result<Vec<u8>, Fallo> {
        self.firmware.leer(&format!("{}/{}", self.eq.carpeta, nombre))
    }

    /// La imagen principal y la del M3, de `firmware-2.bin` o sueltas.
    fn imagenes(&mut self) -> Result<(Vec<u8>, Vec<u8>), Fallo> {
        if let Ok(d) = self.archivo("firmware-2.bin") {
            let f = archivos::de_firmware2(&d, self.eq.marca_firmware)?;
            if let (Some(amss), Some(m3)) = (f.amss, f.m3) {
                self.diario.anotar("firmware de firmware-2.bin");
                return Ok((amss.to_vec(), m3.to_vec()));
            }
        }
        Ok((self.archivo("amss.bin")?, self.archivo("m3.bin")?))
    }

    /// El dato de la placa (o la base regulatoria) de `board-2.bin`, o el
    /// archivo suelto.
    fn de_placa(&mut self, tipo: u32, suelto: &str) -> Result<Vec<u8>, Fallo> {
        let o = &self.wlfw.objetivo;
        let nombres = archivos::nombres_de_placa("pci", self.identidad, o.chip_id, o.placa_id);
        let marca = self.eq.marca_placa;
        let de_conjunto = self.archivo("board-2.bin").and_then(|d| {
            let (nombre, dato) = archivos::de_board2(&d, marca, tipo, &nombres)?;
            Ok((nombre, dato.to_vec()))
        });
        match de_conjunto {
            Ok((nombre, dato)) => {
                self.diario.anotar(format!("dato de placa «{}» ({} bytes)", nombre, dato.len()));
                Ok(dato)
            }
            Err(f) => match self.archivo(suelto) {
                Ok(d) => {
                    self.diario.anotar(format!("{}; se usa {}", f, suelto));
                    Ok(d)
                }
                Err(_) => Err(f),
            },
        }
    }

    fn arrancar_de_verdad(&mut self) -> Result<(), Fallo> {
        let (amss, m3) = self.imagenes()?;
        self.punteros.poner_cero();
        self.hw.reiniciar(&mut self.v, true)?;
        pcie::sin_ahorro(&self.aparato)?;
        self.aparato.bus_maestro(true).con("bus maestro")?;
        let (canales_max, elementos, espera_ms) = self.eq.mhi;
        let mut mhi = Mhi::nuevo(&self.dma, FormaMhi { canales_max, elementos, espera_ms })?;
        let encendido = mhi.encender(&mut self.v, &self.dma, &amss);
        self.mhi = Some(mhi);
        encendido?;
        if self.eq.ventanas_fijas {
            self.v.con_ventanas_fijas();
        }
        self.cargar(&m3)?;
        self.motores()?;
        self.dp = Some(self.hw.datos(&self.dma, &mut self.v, &self.punteros, self.msi)?);
        self.conectar_servicios()?;
        self.iniciar_wmi()?;
        self.iniciar_htt()?;
        self.iniciar_radio()?;
        self.corriendo = true;
        Ok(())
    }

    /// Lo que se le da al firmware por QMI hasta ponerlo en marcha.
    fn cargar(&mut self, m3: &[u8]) -> Result<(), Fallo> {
        let eq = self.eq;
        let forma = FormaWlfw {
            instancia: eq.instancia,
            aviso_listo: eq.aviso_listo,
            modo_memoria: eq.modo_memoria,
            con_m3: true,
            plataforma: eq.plataforma,
            funciones: eq.funciones,
            direccion_bdf: eq.direccion_bdf,
            presta_caldb: eq.presta_caldb,
            largo_placa: eq.largo_placa,
            ini: eq.ini,
            motores: eq.motores_fw,
            servicios: eq.servicios,
            preguntar_phy: eq.preguntar_phy,
            pares_mlo: eq.pares_mlo,
        };
        let Some(mut mhi) = self.mhi.take() else { return Err(Fallo::protocolo("sin MHI")) };
        let r = self.cargar_con(&mut mhi, m3, &forma);
        self.mhi = Some(mhi);
        r
    }

    fn cargar_con(&mut self, mhi: &mut Mhi, m3: &[u8], forma: &FormaWlfw<'_>) -> Result<(), Fallo> {
        self.wlfw.conectar(mhi, &mut self.v, &self.dma, forma, &mut self.diario)?;
        if self.eq.base_regulatoria {
            match self.de_placa(1, "regdb.bin") {
                Ok(d) => self.wlfw.bajar_placa(mhi, &mut self.v, &d, 4)?,
                Err(f) => self.diario.avisar(format!("sin base regulatoria: {}", f)),
            }
        }
        let mut placa = self.de_placa(0, "board.bin")?;
        placa.truncate(self.eq.largo_placa);
        let elf = placa.starts_with(b"\x7fELF");
        self.wlfw.bajar_placa(mhi, &mut self.v, &placa, u8::from(elf))?;
        let calibrar = match self.eq.calibracion {
            Calibracion::ConPlacaBinaria => !elf,
            Calibracion::Siempre => true,
            Calibracion::Nunca => false,
        };
        if calibrar {
            // La calibración de este aparato va aparte.
            if self.wlfw.objetivo.eeprom {
                self.wlfw.bajar_placa(mhi, &mut self.v, &[0; 64], 3)?;
            } else {
                match self.archivo("caldata.bin") {
                    Ok(mut cal) => {
                        cal.truncate(self.eq.largo_placa);
                        self.wlfw.bajar_placa(mhi, &mut self.v, &cal, 2)?;
                    }
                    Err(f) if self.eq.calibracion == Calibracion::Siempre => self.diario.avisar(format!("sin calibración: {}", f)),
                    Err(f) => return Err(f),
                }
            }
        }
        self.wlfw.m3(mhi, &mut self.v, &self.dma, Some(m3), forma)?;
        self.wlfw.poner_en_marcha(mhi, &mut self.v, forma)?;
        self.en_marcha = true;
        Ok(())
    }

    /// Los motores de copia del equipo.
    fn motores(&mut self) -> Result<(), Fallo> {
        self.tubos.clear();
        for (i, (&registros, &(salidas, entradas))) in self.eq.ce.iter().zip(self.eq.motores).enumerate() {
            let forma = FormaCe { ids: self.eq.ids_ce, numero: i as u8, registros, salidas, entradas, sin_aviso: self.eq.ce_sin_aviso.contains(&i) };
            self.tubos.push(Tubo::nuevo(&self.dma, &mut self.v, &self.punteros, &forma, Some(self.msi))?);
        }
        Ok(())
    }

    fn control(&mut self, que: &str) -> Result<Vec<u8>, Fallo> {
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            !self.esperado.control.is_empty()
        }) {
            let estado = self.estado_texto();
            return Err(Fallo::plazo(&format!("{} ({})", que, estado)));
        }
        Ok(self.esperado.control.remove(0))
    }

    fn conectar(&mut self, servicio: u16, creditos: u16, sin_flujo: bool) -> Result<u8, Fallo> {
        let m = self.htc.pedir_servicio(servicio, creditos, sin_flujo)?;
        self.enviar_por(CE_CONTROL, &m, 0)?;
        let r = self.control("la conexión de un servicio HTC")?;
        self.htc.leer_conectado(&r, servicio, creditos)
    }

    fn conectar_servicios(&mut self) -> Result<(), Fallo> {
        self.htc = Htc::nuevo(false);
        self.esperado = Esperado::default();
        let listo = self.control("el «listo» del HTC")?;
        self.htc.leer_listo(&listo)?;
        let creditos = if self.eq.creditos { self.htc.listo.creditos } else { 0 };
        self.extremo_htt = self.conectar(SERVICIO_HTT, 0, true)?;
        self.extremo_wmi = self.conectar(SERVICIO_WMI_CONTROL, creditos, !self.eq.creditos)?;
        let m = self.htc.completar(true, 0)?;
        self.enviar_por(CE_CONTROL, &m, 0)
    }

    fn iniciar_wmi(&mut self) -> Result<(), Fallo> {
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            let segundo = self.eq.generacion == Generacion::Eht && self.sabe.tiene(servicio::EXTENDIDO2);
            self.esperado.basico.is_some() && self.esperado.extendido.is_some() && (!segundo || self.esperado.extendido2.is_some())
        }) {
            return Err(Fallo::plazo("el aviso de servicio listo del WMI"));
        }
        self.basico = self.esperado.basico.take().unwrap_or_default();
        let extendido = self.esperado.extendido.take().unwrap_or_default();
        let segundo = self.esperado.extendido2.take().unwrap_or_default();
        let reparto = self.elegir_radios(&extendido, &segundo)?;
        let recursos = Recursos::de(self.eq.perfil, self.eq.generacion, u32::from(self.cadenas_tx.max(self.cadenas_rx)));
        self.esperado.listo = None;
        self.orden(wmi::iniciar(&recursos, reparto.as_ref()))?;
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            self.esperado.listo.is_some()
        }) {
            return Err(Fallo::plazo("que el firmware acepte la configuración (WMI listo)"));
        }
        let (mac, estado) = self.esperado.listo.take().unwrap_or_default();
        if estado != 0 {
            return Err(Fallo::protocolo(format!("el firmware rechazó la configuración (estado {:#x})", estado)));
        }
        self.mac = mac;
        if self.eq.dos_bandas {
            self.orden(wmi::modo_de_radio(1))?;
        }
        Ok(())
    }

    /// Elige el modo de reparto y anota lo que puede cada banda.
    fn elegir_radios(&mut self, x: &Extendido, x2: &[RadioEht]) -> Result<Option<Reparto>, Fallo> {
        let Some(&(modo, mapa)) = x.modos.iter().min_by_key(|m| prioridad(m.0)) else {
            return Err(Fallo::protocolo("el firmware no anuncia ningún modo de radio"));
        };
        self.dos = None;
        self.cinco = None;
        self.rango_2g = (0, 0);
        self.rango_5g = (0, 0);
        let mut radio = None;
        for r in x.radios.iter().filter(|r| r.modo == modo && r.phy < 32 && mapa & (1 << r.phy) != 0) {
            // Con varias radios separadas se usa la primera.
            if !self.eq.un_radio && radio.is_some() {
                continue;
            }
            radio = Some(r.radio);
            let f = x.frecuencias.iter().find(|f| f.phy == r.phy).copied().unwrap_or_default();
            if r.bandas & 1 != 0 && self.dos.is_none() {
                self.dos = Some(r.dos);
                self.rango_2g = (f.desde_2g, f.hasta_2g);
            }
            if r.bandas & 2 != 0 && self.cinco.is_none() {
                self.cinco = Some(r.cinco);
                self.rango_5g = (f.desde_5g, f.hasta_5g);
            }
        }
        let Some(radio) = radio else {
            return Err(Fallo::protocolo(format!("el modo de radio {} no trae capacidades (mapa {:#x})", modo, mapa)));
        };
        let Some(banda) = self.cinco.or(self.dos) else {
            return Err(Fallo::protocolo("la radio no anuncia ninguna banda"));
        };
        let todas = (1u32 << self.basico.cadenas.clamp(1, 8)) - 1;
        let cadenas = |mascara: u32| (if mascara == 0 { todas } else { mascara }).count_ones().min(8) as u8;
        self.cadenas_tx = cadenas(banda.cadenas_tx);
        self.cadenas_rx = cadenas(banda.cadenas_rx);
        self.radio = if self.eq.un_radio { 0 } else { radio };
        self.radio_hw = x.radios.iter().find(|r| r.modo == modo && r.radio == radio).map_or(0, |r| r.radio_hw);
        self.eht = x2.iter().find(|r| r.modo == modo && r.radio == radio).or_else(|| x2.iter().find(|r| r.modo == modo)).copied();
        // Los 320 MHz pueden venir solo en el modo de una radio (0).
        self.eht_320 = x2.iter().any(|r| (r.modo == 0 || r.modo == modo) && r.cinco.phy[0] & 0x02 != 0);
        if self.eq.un_radio {
            return Ok(None);
        }
        let desde = if self.dos.is_some() { self.rango_2g.0 } else { self.rango_5g.0 };
        let hasta = if self.cinco.is_some() { self.rango_5g.1 } else { self.rango_2g.1 };
        Ok(Some(Reparto { modo, bandas: alloc::vec![(radio, desde, hasta)] }))
    }

    fn iniciar_htt(&mut self) -> Result<(), Fallo> {
        self.esperado.version = None;
        self.mensaje_htt(&htt::pedir_version(self.eq.metadatos_v2))?;
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            self.esperado.version.is_some()
        }) {
            return Err(Fallo::plazo("la versión del camino de datos (HTT)"));
        }
        let (mayor, menor) = self.esperado.version.take().unwrap_or_default();
        self.diario.anotar(format!("HTT {}.{}", mayor, menor));
        // La versión mayor que hablan los 802.11ax y 802.11be.
        if mayor != 3 {
            return Err(Fallo::no_soportado(&format!("el HTT {}.{} del firmware", mayor, menor)));
        }
        let Some(dp) = &self.dp else { return Err(Fallo::protocolo("sin camino de datos")) };
        for m in dp.mensajes_htt(&self.punteros, self.msi) {
            self.mensaje_htt(&m)?;
        }
        Ok(())
    }

    /// Lo que se le ajusta a la radio antes de usarla.
    fn iniciar_radio(&mut self) -> Result<(), Fallo> {
        let ajustes = [
            (de_radio::PMF_QOS, 1),
            (de_radio::ANCHO_DINAMICO, 1),
            (de_radio::ARP_SIN_PRIORIDAD, 0),
            (de_radio::MULTIDIFUSION_MALLA, 1),
        ];
        for (que, valor) in ajustes {
            self.orden(wmi::ajuste_radio(self.radio, que, valor))?;
        }
        if self.eq.reposo {
            self.orden(wmi::ajuste_radio(self.radio, de_radio::REPOSO, 1))?;
        }
        self.orden(wmi::ajuste_radio(self.radio, de_radio::CADENAS_TX, (1 << self.cadenas_tx) - 1))?;
        self.orden(wmi::ajuste_radio(self.radio, de_radio::CADENAS_RX, (1 << self.cadenas_rx) - 1))?;
        self.orden(wmi::detectar_radar(self.radio))
    }

    fn detener(&mut self) -> Result<(), Fallo> {
        self.corriendo = false;
        if let Some(mhi) = &mut self.mhi {
            pcie::despertar(&mut self.v);
            if self.en_marcha
                && !mhi.caido()
                && let Err(f) = self.wlfw.apagar(mhi, &mut self.v)
            {
                self.diario.anotar(format!("al apagar el firmware: {}", f));
            }
            mhi.apagar(&mut self.v);
        }
        // El reinicio global corta toda escritura del chip: después se puede
        // devolver su memoria.
        let r = self.hw.reiniciar(&mut self.v, false);
        let r = r.and(self.aparato.bus_maestro(false).con("apagar el bus maestro"));
        self.en_marcha = false;
        self.mhi = None;
        self.dp = None;
        self.tubos.clear();
        self.wlfw = Wlfw::default();
        self.gestion_marca = [None; GESTIONES];
        self.lleno = false;
        self.cola.clear();
        self.vdevs = Default::default();
        self.pares.clear();
        r
    }

    /// Arranca de nuevo un firmware caído, dejando dicho por qué cayó.
    fn recuperar(&mut self, motivo: String) {
        self.caidas += 1;
        let estado = self.estado_texto();
        self.diario.avisar(format!("{}; se vuelve a arrancar (caída {}): {}", motivo, self.caidas, estado));
        let region = core::mem::take(&mut self.region);
        if let Err(f) = self.detener() {
            self.diario.avisar(format!("al detener el chip: {}", f));
        }
        if self.caidas > 3 {
            self.diario.avisar("demasiadas caídas: la radio queda apagada");
            return;
        }
        match self.arrancar() {
            Ok(()) => {
                self.region = region;
                if let Err(f) = self.aplicar_region() {
                    self.diario.avisar(format!("tras la caída, la región: {}", f));
                }
                self.cola.push(Suceso::Caido { motivo });
            }
            Err(f) => self.diario.avisar(format!("no volvió a arrancar: {}", f)),
        }
    }

    // --- Lo que se manda --------------------------------------------------------------------------

    /// Un mensaje por un motor de copia, esperando lugar.
    fn enviar_por(&mut self, ce: usize, m: &[u8], meta: u16) -> Result<(), Fallo> {
        let Some(tubo) = self.tubos.get_mut(ce) else { return Err(Fallo::protocolo("sin motores de copia")) };
        if !espera::hasta(PLAZO_ORDEN_US, || tubo.lugar(&self.punteros) > 0) {
            return Err(Fallo::plazo(&format!("lugar en el motor {} (el chip no consume lo enviado)", ce)));
        }
        if tubo.enviar(&mut self.v, &self.punteros, m, meta) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Argumento, format!("un mensaje de {} bytes no cabe en el motor {}", m.len(), ce)))
        }
    }

    fn mensaje_htt(&mut self, m: &[u8]) -> Result<(), Fallo> {
        let paquete = self.htc.armar(self.extremo_htt, m, true)?;
        self.enviar_por(self.eq.ce_htt, &paquete, u16::from(self.extremo_htt))
    }

    /// Manda una orden WMI, esperando créditos si no hay.
    fn orden(&mut self, o: Orden) -> Result<(), Fallo> {
        let mut m = Armado::default();
        m.u32(o.id).bytes(&o.datos);
        let sin_creditos = !self.eq.creditos;
        let mut paquete = None;
        let mut fallo = None;
        espera::hasta(PLAZO_ORDEN_US, || match self.htc.armar(self.extremo_wmi, &m.0, sin_creditos) {
            Ok(p) => {
                paquete = Some(p);
                true
            }
            Err(f) if f.causa == Causa::Lleno => {
                self.bombear();
                false
            }
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        if let Some(f) = fallo {
            return Err(f);
        }
        let Some(paquete) = paquete else {
            return Err(Fallo::plazo(&format!("créditos para la orden WMI {:#x}", o.id)));
        };
        self.enviar_por(self.eq.ce_wmi, &paquete, u16::from(self.extremo_wmi)).map_err(|e| e.en(&format!("orden WMI {:#x}", o.id)))
    }

    // --- Lo que llega -----------------------------------------------------------------------------

    /// Recoge todo lo que haya llegado.
    fn bombear(&mut self) {
        let mut llegados = Vec::new();
        for &ce in self.eq.ce_llegadas {
            if let Some(t) = self.tubos.get_mut(ce) {
                llegados.append(&mut t.recibir(&mut self.v, &self.punteros, 64));
            }
        }
        for m in llegados {
            let (extremo, datos) = match self.htc.recibir(&m) {
                Ok(Some(r)) => (r.extremo, r.datos),
                Ok(None) => continue,
                Err(f) => {
                    self.cuentas.rx_errores += 1;
                    self.diario.anotar(format!("{}", f));
                    continue;
                }
            };
            if extremo == 0 {
                self.esperado.control.push(datos.to_vec());
            } else if extremo == self.extremo_wmi {
                self.de_wmi(datos);
            } else if extremo == self.extremo_htt {
                self.de_htt(datos);
            }
        }
        let mhz = self.vdevs.iter().map(|v| v.canal.primario).find(|&m| m != 0).unwrap_or(0);
        if let Some(dp) = &mut self.dp {
            dp.atender(&mut self.v, &self.punteros, mhz, &mut self.cola);
        }
    }

    fn de_htt(&mut self, m: &[u8]) {
        match htt::leer(m) {
            Some(htt::Mensaje::Version { mayor, menor }) => self.esperado.version = Some((mayor, menor)),
            Some(htt::Mensaje::ParAlta { vdev, par, mac, marca, par_hw }) => {
                if let Some(p) = self.pares.iter_mut().find(|p| p.vdev == vdev && p.mac == mac) {
                    p.id = Some(par);
                    p.marca = marca;
                    p.par_hw = par_hw;
                }
            }
            Some(htt::Mensaje::ParBaja { par }) => {
                for p in self.pares.iter_mut().filter(|p| p.id == Some(par)) {
                    p.id = None;
                }
            }
            Some(htt::Mensaje::Otro(_)) | None => {}
        }
    }

    fn de_wmi(&mut self, m: &[u8]) {
        if m.len() < 4 {
            return;
        }
        match wmi::leer(o32(m, 0) & 0x00ff_ffff, &m[4..]) {
            Aviso::ServicioListo(b) => {
                self.sabe = b.sabe;
                self.esperado.basico = Some(b);
            }
            Aviso::Servicios(s) => self.sabe.unir(&s),
            Aviso::Extendido(x) => self.esperado.extendido = Some(x),
            Aviso::Listo { mac, estado } => self.esperado.listo = Some((mac, estado)),
            Aviso::VdevArrancado { vdev, estado } => self.esperado.vdev = Some((vdev, estado)),
            Aviso::ParBorrado { mac, .. } => self.esperado.borrado = Some(mac),
            Aviso::Busqueda { tipo, motivo, .. } => match tipo {
                // Terminada, o fallida al empezar o descartada.
                0x2 => self.cola.push(Suceso::FinBusqueda { cancelada: motivo == 1 }),
                0x40 | 0x10 => self.cola.push(Suceso::FinBusqueda { cancelada: true }),
                _ => {}
            },
            Aviso::Canal { mhz, banderas, ruido, ocupado, ciclos, mac_mhz } => {
                // El primer informe de cada canal trae las cuentas.
                if banderas == 0 && mac_mhz != 0 {
                    let por_ms = u64::from(mac_mhz) * 1000;
                    let o = Ocupacion {
                        mhz: mhz as u16,
                        ruido: ruido.clamp(-128, 0) as i8,
                        activo_ms: u64::from(ciclos) / por_ms,
                        ocupado_ms: u64::from(ocupado) / por_ms,
                        ..Ocupacion::default()
                    };
                    self.cola.push(Suceso::Ocupacion(o));
                }
            }
            Aviso::Expulsada { mac } => self.cola.push(Suceso::Expulsada { mac }),
            Aviso::Gestion { canal, mhz, snr, estado, trama, .. } => self.gestion_recibida(canal, mhz, snr, estado, trama),
            Aviso::GestionEnviada { descriptor, estado } => {
                if let Some(marca) = self.gestion_marca.get_mut(descriptor as usize).and_then(Option::take) {
                    if marca != 0 {
                        self.cola.push(Suceso::Enviada { marca, acusada: estado == 0 });
                    }
                    if self.lleno {
                        self.lleno = false;
                        self.cola.push(Suceso::HayLugar);
                    }
                }
            }
            Aviso::Region { pais, estado, radar, .. } => {
                if estado == 0 {
                    self.region_radar = radar;
                }
                // Solo si el firmware impone otro país que el pedido.
                if estado == 0 && pais != self.pais && pais != *b"00" && pais != [0; 2] {
                    self.cola.push(Suceso::Region { pais });
                }
            }
            Aviso::Radar { radio, mhz } => {
                if radio == self.radio {
                    self.cola.push(Suceso::Radar { mhz });
                }
            }
            Aviso::Extendido2(x) => self.esperado.extendido2 = Some(x),
            Aviso::VdevParado { .. } | Aviso::VdevBorrado { .. } | Aviso::ParAsociado { .. } | Aviso::Otro(_) => {}
        }
    }

    fn gestion_recibida(&mut self, canal: u32, mhz: u32, snr: u32, estado: u32, mut trama: Vec<u8>) {
        // CRC, descifrado o clave que falta.
        if estado & (0x1 | 0x8 | 0x20) != 0 || trama.len() < 24 {
            self.cuentas.rx_errores += 1;
            return;
        }
        let mut marcas = 0;
        if estado & 0x10 != 0 {
            marcas |= recibida::MICHAEL_MAL;
        }
        // Protegida y dirigida: ya viene descifrada. Acción, desautenticación y
        // desasociación conservan la cabecera y el MIC; las demás no.
        if trama[1] & 0x40 != 0 && trama[4] & 1 == 0 {
            marcas |= recibida::DESCIFRADA;
            if !matches!(trama[0] >> 4, 0xa | 0xc | 0xd) {
                marcas |= recibida::SIN_CABECERA | recibida::SIN_FINAL;
                trama[1] &= !0x40;
            }
        }
        let mhz = match u16::try_from(mhz) {
            Ok(m) if m != 0 => m,
            _ => {
                let banda = if canal <= 14 { Banda::G2 } else { Banda::G5 };
                u8::try_from(canal).ok().and_then(|n| mhz_de(banda, n)).unwrap_or(0)
            }
        };
        let senal = (snr.min(127) as i32 - 95).clamp(-128, 0) as i8;
        self.cuentas.rx_tramas += 1;
        self.cuentas.rx_bytes += trama.len() as u64;
        self.cola.push(Suceso::Trama(Trama { datos: trama, mhz, senal, ruido: -95, marcas, ..Trama::default() }));
    }

    // --- Canales y capacidades --------------------------------------------------------------------

    fn canal_fw(&self, c: &Canal) -> CanalFw {
        let permitido = self.region.iter().find(|p| p.mhz == c.primario);
        let modo = if c.banda == Banda::G2 {
            match c.ancho {
                Ancho::M20SinHt => modo_fisico::G,
                Ancho::M20 => modo_fisico::HE20_2,
                Ancho::M80 => modo_fisico::HE80_2,
                _ => modo_fisico::HE40_2,
            }
        } else {
            match c.ancho {
                Ancho::M20SinHt => modo_fisico::A,
                Ancho::M20 => modo_fisico::HE20,
                Ancho::M40 => modo_fisico::HE40,
                Ancho::M80 => modo_fisico::HE80,
                Ancho::M80Mas80 => modo_fisico::HE80_80,
                Ancho::M160 | Ancho::M320 => modo_fisico::HE160,
            }
        };
        let mut banderas = if c.banda == Banda::G6 { canal_bandera::HE } else { canal_bandera::HT | canal_bandera::VHT | canal_bandera::HE };
        // Con EHT los vdevs van siempre en un modo de 802.11be.
        let modo = if self.eht_de(c.banda).is_some() {
            banderas |= canal_bandera::EHT;
            modo_eht(c.banda, c.ancho).unwrap_or(modo)
        } else {
            modo
        };
        if c.ancho >= Ancho::M40 && c.secundario_arriba() {
            banderas |= canal_bandera::HT40_ARRIBA;
        }
        let limites = permitido.map_or(limite::SOLO_ESCUCHAR, |p| p.limites);
        if limites & limite::RADAR != 0 {
            banderas |= canal_bandera::RADAR | canal_bandera::PASIVO;
        }
        if limites & limite::SOLO_ESCUCHAR != 0 {
            banderas |= canal_bandera::PASIVO;
        } else {
            banderas |= canal_bandera::ADHOC;
        }
        let dbm = permitido.map_or(17, |p| p.potencia_max).clamp(0, 30) as u8;
        let mut centro = if c.centro == 0 { c.primario } else { c.centro };
        let mut centro2 = c.centro2;
        // El centro de la mitad del primario (80 o 160), y el del canal entero.
        let mitad = match modo {
            modo_fisico::HE160 | modo_fisico::EHT160 => 40,
            modo_fisico::EHT320 => 80,
            _ => 0,
        };
        if mitad != 0 {
            centro2 = centro;
            centro = if c.primario > centro { centro.saturating_add(mitad) } else { centro.saturating_sub(mitad) };
        }
        CanalFw { mhz: c.primario, centro, centro2, modo, banderas, potencia: dbm * 2 }
    }

    /// Le dice al firmware el país y los canales.
    fn aplicar_region(&mut self) -> Result<(), Fallo> {
        let lista: Vec<CanalFw> = self
            .region
            .iter()
            .filter(|p| p.limites & limite::APAGADO == 0 && self.cubre(p.mhz))
            .filter_map(|p| Canal::de_20(p.mhz))
            .map(|c| {
                let mut f = self.canal_fw(&c);
                f.modo = if c.banda == Banda::G2 { modo_fisico::HE20_2 } else { modo_fisico::HE20 };
                f
            })
            .collect();
        if lista.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "la región no deja ningún canal"));
        }
        if self.pais != *b"00" {
            let o = if self.eq.pais_actual {
                wmi::pais_actual(self.radio, self.pais)
            } else {
                wmi::pais_inicial(self.radio, self.pais)
            };
            self.orden(o)?;
        }
        for (i, trozo) in lista.chunks(CANALES_POR_ORDEN).enumerate() {
            self.orden(wmi::canales(self.radio, trozo, i > 0))?;
        }
        Ok(())
    }

    fn cubre(&self, mhz: u16) -> bool {
        let f = u32::from(mhz);
        let dentro = |r: (u32, u32)| r.0 <= f && f <= r.1;
        (self.dos.is_some() && dentro(self.rango_2g)) || (self.cinco.is_some() && dentro(self.rango_5g))
    }

    fn numeros(banda: Banda) -> Vec<u8> {
        match banda {
            Banda::G2 => CANALES_2G.to_vec(),
            Banda::G5 => CANALES_5G.to_vec(),
            Banda::G6 => (0..59u8).map(|i| 1 + 4 * i).collect(),
        }
    }

    fn region_por_omision(&self) -> Vec<CanalPermitido> {
        let mut v = Vec::new();
        for banda in Banda::TODAS {
            for n in Self::numeros(banda) {
                let Some(mhz) = mhz_de(banda, n).filter(|&m| self.cubre(m)) else { continue };
                // Sin país, en 2,4 GHz se emite del 1 al 11; lo demás se escucha.
                let limites = match banda {
                    Banda::G2 if n <= 11 => 0,
                    Banda::G5 if (52..=144).contains(&n) => limite::SOLO_ESCUCHAR | limite::RADAR,
                    _ => limite::SOLO_ESCUCHAR,
                };
                v.push(CanalPermitido { mhz, potencia_max: 20, limites });
            }
        }
        v
    }

    fn elemento_ht(&self, b: &PorBanda) -> Option<[u8; 26]> {
        let ht = b.ht;
        (ht & 0x1 != 0).then(|| {
            let mut e = [0u8; 26];
            // 20/40 MHz, DSSS en 40 y sin ahorro de antenas.
            let mut cap: u16 = 0x0002 | 0x1000 | 0x000c;
            if ht & 0x2 != 0 {
                cap |= 0x0020;
            }
            if ht & 0x800 != 0 {
                cap |= 0x0040;
            }
            if ht & 0x8 != 0 && self.cadenas_tx > 1 {
                cap |= 0x0080;
            }
            cap |= ((((ht & 0x30) >> 4) << 8) & 0x0300) as u16;
            if ht & 0x1000 != 0 {
                cap |= 0x0001;
            }
            if ht & 0x80 != 0 {
                cap |= 0x8000;
            }
            if b.vht & 0x3 != 0 {
                cap |= 0x0800;
            }
            e[..2].copy_from_slice(&cap.to_le_bytes());
            // A-MPDU de 64 KiB, sin separación mínima.
            e[2] = 3;
            for m in e[3..3 + usize::from(self.cadenas_rx.min(4))].iter_mut() {
                *m = 0xff;
            }
            e[15] = 0x01;
            e
        })
    }

    /// Un mapa de MCS con `valor` en los flujos que hay y «no» en los demás.
    fn mapa_mcs(flujos: u8, valor: u16) -> u16 {
        (0..8).fold(0u16, |m, i| m | (if i < flujos { valor } else { 3 }) << (2 * i))
    }

    fn elemento_vht(&self, b: &PorBanda) -> Option<[u8; 12]> {
        (b.vht != 0).then(|| {
            let mut e = [0u8; 12];
            // Sin conformado de haz: no se configura.
            let mut cap = b.vht & !(1 << 11 | 1 << 12 | 1 << 19 | 1 << 20);
            if self.cadenas_tx <= 1 {
                cap &= !(1 << 7);
            }
            e[..4].copy_from_slice(&cap.to_le_bytes());
            e[4..6].copy_from_slice(&Self::mapa_mcs(self.cadenas_rx, 2).to_le_bytes());
            e[8..10].copy_from_slice(&Self::mapa_mcs(self.cadenas_tx, 2).to_le_bytes());
            e
        })
    }

    fn elemento_he(&self, b: &PorBanda) -> Option<Vec<u8>> {
        if b.he_phy == [0; 3] && b.he_mac == 0 {
            return None;
        }
        let mut mac = [0u8; 6];
        mac[..4].copy_from_slice(&b.he_mac.to_le_bytes());
        mac[4..].copy_from_slice(&(b.he_mac_extra as u16).to_le_bytes());
        let mut palabras = [0u8; 12];
        for (i, w) in b.he_phy.iter().enumerate() {
            palabras[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let mut phy = [0u8; 11];
        phy.copy_from_slice(&palabras[..11]);
        // Sin TWT, sin conformado de haz y sin umbrales de PPE.
        mac[0] &= !0x06;
        mac[1] &= 0x0c;
        phy[3] &= !0x80;
        phy[4] &= !0x03;
        phy[5] = (phy[5] & !0x07) | (self.cadenas_tx.saturating_sub(1) & 0x07);
        phy[6] &= !0x80;
        // 1024-QAM en unidades de menos de 242 tonos.
        phy[9] |= 0x04;
        let mut e = Vec::with_capacity(29);
        e.extend_from_slice(&mac);
        e.extend_from_slice(&phy);
        let juegos = 1 + usize::from(phy[0] & 0x08 != 0) + usize::from(phy[0] & 0x10 != 0);
        for _ in 0..juegos {
            e.extend_from_slice(&Self::mapa_mcs(self.cadenas_rx, 2).to_le_bytes());
            e.extend_from_slice(&Self::mapa_mcs(self.cadenas_tx, 2).to_le_bytes());
        }
        Some(e)
    }

    /// El `HE 6 GHz Band Capabilities`, de lo que dice el VHT de la radio.
    fn capacidad_6ghz(b: &PorBanda) -> u16 {
        // Sin ahorro de antenas, y el largo de A-MPDU y de MPDU del VHT.
        let mut c = 3u16 << 9;
        c |= (((b.vht >> 23) & 7) as u16) << 3;
        c |= ((b.vht & 3) as u16) << 6;
        if b.vht & (1 << 28) != 0 {
            c |= 0x1000;
        }
        if b.vht & (1 << 29) != 0 {
            c |= 0x2000;
        }
        c
    }

    /// Lo de EHT del chip en una banda; `None` si no hay 802.11be.
    fn eht_de(&self, banda: Banda) -> Option<EhtBanda> {
        if self.eq.generacion != Generacion::Eht || !self.sabe.tiene(servicio::ONCE_BE) {
            return None;
        }
        let r = self.eht?;
        let b = if banda == Banda::G2 { r.dos } else { r.cinco };
        (b != EhtBanda::default()).then_some(b)
    }

    /// El `EHT Capabilities`: MAC (2), PHY (9) y los flujos por MCS y ancho.
    fn elemento_eht(&self, banda: Banda, he: &[u8]) -> Option<Vec<u8>> {
        let b = self.eht_de(banda)?;
        let mut mac = [0u8; 2];
        mac.copy_from_slice(&b.mac[0].to_le_bytes()[..2]);
        let mut palabras = [0u8; 12];
        for (i, w) in b.phy.iter().enumerate() {
            palabras[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let mut phy = [0u8; 9];
        phy.copy_from_slice(&palabras[..9]);
        // Sin EPCS, reparto de TXOP, TWT restringido ni descripción de SCS.
        mac[0] &= !(0x01 | 0x04 | 0x08 | 0x10 | 0x20);
        mac[1] &= !0x40;
        // 320 MHz, solo en 6 GHz.
        phy[0] &= !0x02;
        if banda == Banda::G6 && self.eht_320 {
            phy[0] |= 0x02;
        } else {
            phy[6] &= !0x40;
        }
        // Sin conformado de haz ni sus informes, igual que en HE.
        phy[0] &= !0xe0;
        phy[1] = 0;
        phy[2] = 0;
        phy[3] = 0;
        phy[4] &= !0xf1;
        phy[7] &= 0x01;
        // Sin umbrales de PPE: relleno de 16 µs para todo.
        if phy[5] & 0x08 != 0 {
            phy[5] = phy[5] & !0x38 | 0x20;
        }
        let mut e = Vec::with_capacity(20);
        e.extend_from_slice(&mac);
        e.extend_from_slice(&phy);
        let [solo20, hasta80, hasta160, hasta320] = b.mcs;
        let anchos = he.get(6).copied().unwrap_or(0);
        let tres = |e: &mut Vec<u8>, m: u32| e.extend_from_slice(&m.to_le_bytes()[..3]);
        if banda == Banda::G2 {
            if anchos & 0x02 != 0 {
                tres(&mut e, hasta80);
            } else {
                e.extend_from_slice(&solo20.to_le_bytes());
            }
        } else if anchos & 0x1c == 0 {
            e.extend_from_slice(&solo20.to_le_bytes());
        } else {
            tres(&mut e, hasta80);
            if anchos & 0x08 != 0 {
                tres(&mut e, hasta160);
            }
            if phy[0] & 0x02 != 0 {
                tres(&mut e, hasta320);
            }
        }
        Some(e)
    }

    fn capacidades_de_banda(&self, banda: Banda, b: &PorBanda) -> Option<CapacidadesBanda> {
        let max = self.basico.potencia_max.clamp(1, 30) as i8;
        let canales: Vec<CanalChip> = Self::numeros(banda)
            .into_iter()
            .filter_map(|n| mhz_de(banda, n))
            .filter(|&m| self.cubre(m))
            .map(|mhz| CanalChip { mhz, potencia_max: max, limites: 0 })
            .collect();
        if canales.is_empty() {
            return None;
        }
        let seis = banda == Banda::G6;
        Some(CapacidadesBanda {
            banda,
            canales,
            tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 },
            ht: if seis { None } else { self.elemento_ht(b) },
            vht: if banda == Banda::G5 { self.elemento_vht(b) } else { None },
            eht: self.elemento_he(b).and_then(|h| self.elemento_eht(banda, &h)),
            he: self.elemento_he(b),
            he_6ghz: seis.then(|| Self::capacidad_6ghz(b)),
            ..CapacidadesBanda::default()
        })
    }

    // --- Varios enlaces ---------------------------------------------------------------------------

    /// Con este firmware se puede unir uno por varios enlaces.
    fn varios_enlaces(&self) -> bool {
        self.eq.pares_mlo != 0 && self.wlfw.objetivo.mlo && self.eht_de(Banda::G5).is_some()
    }

    /// Los otros enlaces ya arrancados de la misma conexión que `vdev`.
    fn companeros(&self, vdev: u8) -> Vec<Companero> {
        let Some(mld) = self.vdevs.get(usize::from(vdev)).and_then(|v| v.mlo).map(|m| m.mld) else { return Vec::new() };
        let mut v = Vec::new();
        for (n, otro) in self.vdevs.iter().enumerate() {
            let Some(m) = otro.mlo.filter(|m| m.mld == mld) else { continue };
            if !otro.usado || otro.canal.primario == 0 || n == usize::from(vdev) {
                continue;
            }
            v.push(Companero {
                vdev: n as u32,
                radio_hw: self.radio_hw,
                mac: otro.mac,
                enlace: u32::from(m.enlace),
                logico: u32::from(m.logico),
                principal: m.principal,
            });
        }
        v
    }

    fn poner_vdev(&mut self, vdev: u8, modo: Modo, mac: Mac, mlo: Option<DeEnlace>) -> Result<(), Fallo> {
        let tipo = match modo {
            Modo::Estacion => TIPO_ESTACION,
            Modo::PuntoAcceso => TIPO_AP,
            Modo::Monitor if self.eq.monitor => TIPO_MONITOR,
            Modo::Monitor => return Err(Fallo::no_soportado("el modo monitor en este chip")),
        };
        let v = u32::from(vdev);
        let flujos = (u32::from(self.cadenas_tx), u32::from(self.cadenas_rx));
        self.orden(wmi::vdev_crear(self.eq.generacion, v, tipo, mac, self.radio, flujos, mlo.map(|m| m.mld)))?;
        if let Some(dp) = &mut self.dp {
            dp.vdev(&mut self.v, vdev, Some(modo));
        }
        if let Some(x) = self.vdevs.get_mut(usize::from(vdev)) {
            *x = Vdev { usado: true, modo, mac, mlo, ..Vdev::default() };
        }
        let ajustes = [
            (de_vdev::FLUJOS, flujos.0),
            (de_vdev::ENCAPSULADO_ENVIO, de_vdev::NATIVO),
            (de_vdev::ENCAPSULADO_LLEGADA, de_vdev::NATIVO),
        ];
        for (que, valor) in ajustes {
            self.orden(wmi::vdev_ajuste(v, que, valor))?;
        }
        if modo == Modo::Monitor {
            self.ver_todo(true)
        } else if modo == Modo::PuntoAcceso {
            // El par propio, para las tramas de grupo.
            self.crear_par(vdev, mac)
        } else {
            // Despertar siempre que haga falta y sin dormir hasta que se pida.
            for (que, valor) in [(0, 0), (1, 1), (2, 0)] {
                self.orden(wmi::ahorro_ajuste(v, que, valor))?;
            }
            self.orden(wmi::ahorro_modo(v, false))
        }
    }

    /// Que el MAC entregue todo lo que oye, o deje de hacerlo.
    fn ver_todo(&mut self, si: bool) -> Result<(), Fallo> {
        let Some(dp) = &mut self.dp else { return Ok(()) };
        for m in dp.monitor(si) {
            self.mensaje_htt(&m)?;
        }
        Ok(())
    }

    // --- Pares ------------------------------------------------------------------------------------

    /// A dónde van las tramas que envía una interfaz.
    fn destino(&self, vdev: u8) -> Destino {
        let mut d = Destino { vdev, radio: self.radio, ..Destino::default() };
        if let Some(v) = self.vdevs.get(usize::from(vdev)).filter(|v| v.modo == Modo::Estacion) {
            d.estacion = true;
            if let Some(p) = self.pares.iter().find(|p| p.vdev == vdev && p.mac == v.bssid) {
                (d.indice, d.marca) = (p.par_hw, p.marca);
            }
        }
        d
    }

    fn peticion_asociacion(&self, a: &Asociacion<'_>) -> Result<Asociado, Fallo> {
        let e = a.estacion;
        let Some(enlace) = e.enlaces.first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "la estación no trae lo que sabe hacer"));
        };
        let dos = a.canal.banda == Banda::G2;
        let mut p = Asociado {
            vdev: u32::from(a.vdev),
            mac: a.mac,
            aid: u32::from(a.aid),
            escucha: u32::from(a.intervalo_escucha.max(1)),
            flujos: 1,
            // Autorizado, o hasta que termine el saludo de claves.
            banderas: if a.autorizada { par_bandera::AUTORIZADO } else { par_bandera::FALTA_4_VIAS },
            ..Asociado::default()
        };
        if e.wmm {
            p.banderas |= par_bandera::QOS;
            if a.modo == Modo::PuntoAcceso && e.uapsd != 0 {
                p.banderas |= par_bandera::APSD;
                p.tasas_capacidad |= tasa_bandera::UAPSD;
            }
        }
        if e.gestion_protegida {
            p.banderas |= par_bandera::PMF;
        }
        for (i, &t) in TASAS_LEGADAS.iter().enumerate() {
            if enlace.tasas & (1 << i) != 0 {
                let cck = if i < 4 { 0x80 } else { 0 };
                p.legadas.push((t / 5) as u8 | cck);
            }
        }
        let ancho = enlace.ancho.min(a.canal.ancho);
        let flujos_propios = u32::from(self.cadenas_tx);
        let flujos_del_par = u32::from(enlace.flujos.max(1));
        let mut modo = match (dos, enlace.tasas & 0x0ff0 != 0) {
            (true, false) => modo_fisico::B,
            (true, true) => modo_fisico::G,
            (false, _) => modo_fisico::A,
        };
        if let Some(ht) = enlace.ht {
            let cap = o16(&ht, 0);
            p.banderas |= par_bandera::HT;
            p.ht = u32::from(cap);
            p.max_mpdu = (1u32 << (13 + (ht[2] & 3))) - 1;
            p.densidad = [0u32, 1, 1, 1, 2, 4, 8, 16][usize::from((ht[2] >> 2) & 7)];
            p.tasas_capacidad |= tasa_bandera::HT;
            p.banderas |= match (cap >> 2) & 3 {
                0 => par_bandera::MIMO_PS_FIJO,
                1 => par_bandera::MIMO_PS_DINAMICO,
                3 => par_bandera::MIMO_PS_NO,
                _ => 0,
            };
            if cap & 0x0001 != 0 {
                p.banderas |= par_bandera::LDPC;
            }
            if ancho >= Ancho::M40 {
                p.banderas |= par_bandera::ANCHO_40;
                p.tasas_capacidad |= tasa_bandera::ANCHO_40;
            }
            if cap & 0x0060 != 0 {
                p.tasas_capacidad |= tasa_bandera::GUARDA_CORTA;
            }
            if cap & 0x0080 != 0 {
                p.tasas_capacidad |= tasa_bandera::STBC_TX;
                p.banderas |= par_bandera::STBC;
            }
            if cap & 0x0300 != 0 {
                p.tasas_capacidad |= u32::from((cap & 0x0300) >> 8) << tasa_bandera::STBC_RX_DESDE;
                p.banderas |= par_bandera::STBC;
            }
            for i in 0..32u8 {
                if ht.get(3 + usize::from(i / 8)).is_some_and(|b| b & (1 << (i % 8)) != 0) {
                    p.mcs.push(i);
                }
            }
            let flujos = p.mcs.last().map_or(1, |m| u32::from(m / 8) + 1);
            // El firmware no admite un par HT sin ningún MCS: los obligatorios.
            if p.mcs.is_empty() {
                p.mcs.extend(0..8);
            }
            if flujos >= 3 {
                p.tasas_capacidad |= tasa_bandera::TRES_FLUJOS;
            } else if flujos == 2 {
                p.tasas_capacidad |= tasa_bandera::DOS_FLUJOS;
            }
            p.flujos = flujos.min(flujos_del_par).min(flujos_propios);
            modo = match (dos, ancho >= Ancho::M40) {
                (true, false) => modo_fisico::HT20_2,
                (true, true) => modo_fisico::HT40_2,
                (false, false) => modo_fisico::HT20_5,
                (false, true) => modo_fisico::HT40_5,
            };
        }
        // Los flujos que dice un mapa de MCS.
        let del_mapa = |mapa: u16| (0..8u32).filter(|i| (mapa >> (2 * i)) & 3 != 3).map(|i| i + 1).max().unwrap_or(1);
        if let Some(vht) = enlace.vht {
            let cap = o32(&vht, 0);
            p.banderas |= par_bandera::VHT;
            p.vht = cap;
            p.max_mpdu = p.max_mpdu.max((1u32 << (13 + ((cap >> 23) & 7))) - 1);
            if ancho == Ancho::M80 {
                p.banderas |= par_bandera::ANCHO_80;
            }
            if matches!(ancho, Ancho::M80Mas80 | Ancho::M160) {
                p.banderas |= par_bandera::ANCHO_160;
            }
            // El firmware mira desde su lado: lo que recibe es lo que el par
            // envía. Los MCS 10 y 11 no son de 802.11ac.
            p.vht_rx_mapa = u32::from(o16(&vht, 8)) | 1 << 24;
            p.vht_rx_max = u32::from(o16(&vht, 10));
            p.vht_tx_mapa = u32::from(o16(&vht, 4));
            p.vht_tx_max = u32::from(o16(&vht, 6));
            p.flujos = del_mapa(o16(&vht, 4)).min(flujos_del_par).min(flujos_propios);
            modo = match (dos, ancho) {
                (true, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::VHT20_2,
                (true, _) => modo_fisico::VHT40_2,
                (false, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::VHT20,
                (false, Ancho::M40) => modo_fisico::VHT40,
                (false, Ancho::M80) => modo_fisico::VHT80,
                (false, Ancho::M80Mas80) => modo_fisico::VHT80_80,
                (false, _) => modo_fisico::VHT160,
            };
        }
        if let Some(he) = enlace.he.as_deref().filter(|h| h.len() >= 21) {
            let mac = &he[..6];
            let phy = &he[6..17];
            p.banderas |= par_bandera::HE;
            p.he_mac = [o32(mac, 0), u32::from(o16(mac, 4))];
            let mut palabras = [0u8; 12];
            palabras[..11].copy_from_slice(phy);
            p.he_phy = [o32(&palabras, 0), o32(&palabras, 4), o32(&palabras, 8)];
            let v = self.vdevs.get(usize::from(a.vdev));
            p.he_ops = v.map_or(0, |v| o32(&v.enlace.operacion_he, 0) & 0x00ff_ffff);
            if a.canal.banda == Banda::G6 {
                p.he_6ghz = u32::from(enlace.he_6ghz.unwrap_or(0));
            }
            let exponente = u32::from((mac[3] >> 3) & 3);
            if exponente != 0 {
                if enlace.vht.is_some() {
                    p.max_mpdu = (1u32 << (20 + exponente)) - 1;
                } else if enlace.ht.is_some() {
                    p.max_mpdu = (1u32 << (16 + exponente)) - 1;
                }
            }
            // 80 MHz, 160 MHz y 80+80, según lo que declare el par.
            let mut juegos = 1;
            if phy[0] & 0x08 != 0 {
                juegos += 1;
                if phy[0] & 0x10 != 0 {
                    juegos += 1;
                }
            }
            let usados = match ancho {
                Ancho::M80Mas80 => juegos,
                Ancho::M160 | Ancho::M320 => juegos.min(2),
                _ => 1,
            };
            for i in 0..usados {
                let d = 17 + i * 4;
                if he.len() >= d + 4 {
                    p.he_mcs.push((u32::from(o16(he, d)), u32::from(o16(he, d + 2))));
                }
            }
            p.flujos = del_mapa(o16(he, 17)).min(flujos_del_par).min(flujos_propios);
            modo = match (dos, ancho) {
                (true, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::HE20_2,
                (true, Ancho::M40) => modo_fisico::HE40_2,
                (true, _) => modo_fisico::HE80_2,
                (false, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::HE20,
                (false, Ancho::M40) => modo_fisico::HE40,
                (false, Ancho::M80) => modo_fisico::HE80,
                (false, Ancho::M80Mas80) => modo_fisico::HE80_80,
                (false, _) => modo_fisico::HE160,
            };
        }
        // En 6 GHz no hay HT ni VHT que digan el ancho.
        if a.canal.banda == Banda::G6 {
            p.banderas |= match ancho {
                Ancho::M40 => par_bandera::ANCHO_40,
                Ancho::M80 => par_bandera::ANCHO_40 | par_bandera::ANCHO_80,
                Ancho::M80Mas80 | Ancho::M160 => par_bandera::ANCHO_40 | par_bandera::ANCHO_160,
                Ancho::M320 => par_bandera::ANCHO_40,
                _ => 0,
            };
        }
        if let (Some(eht), Some(he), Some(propio)) =
            (enlace.eht.as_deref(), enlace.he.as_deref().filter(|h| h.len() >= 21), self.eht_de(a.canal.banda))
        {
            let limite = self.cadenas_tx.max(1);
            if let Some(flujos) = par_eht(&mut p, eht, he, ancho, dos, a.modo == Modo::PuntoAcceso, &propio, limite) {
                if flujos != 0 {
                    p.flujos = flujos.min(flujos_del_par).min(flujos_propios);
                }
                modo = modo_eht(a.canal.banda, ancho).unwrap_or(modo);
                let operacion = self.vdevs.get(usize::from(a.vdev)).filter(|v| v.modo == Modo::Estacion);
                p.perforado = operacion.map_or(u32::MAX, |v| perforado(&v.enlace.operacion_eht, &a.canal));
            }
        }
        // Con 160 MHz (u 80+80, en otro campo) se dicen los flujos a ese ancho.
        if ancho >= Ancho::M80Mas80 && !dos && (enlace.vht.is_some() || enlace.he.is_some()) {
            let desde = if ancho == Ancho::M80Mas80 { 3 } else { 0 };
            p.anchos_flujos = 1 << 31 | ((p.flujos.clamp(1, 8) - 1) << desde);
        }
        p.modo = modo;
        p.mlo = self.vdevs.get(usize::from(a.vdev)).and_then(|v| v.mlo).map(|m| {
            ParMlo {
                // La común del otro; `a.mac` es la de este enlace.
                mld: a.estacion.mac,
                principal: m.principal,
                logico: u32::from(m.logico),
                enlace: u32::from(m.enlace),
                companeros: self.companeros(a.vdev),
            }
        });
        Ok(p)
    }
}

impl Radio for RadioSrng {
    fn describir(&self) -> String {
        let o = &self.wlfw.objetivo;
        format!(
            "{} por PCIe, firmware {}, placa {:#x}, {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            self.eq.nombre,
            if o.fw_texto.is_empty() { o.fw_version.to_string() } else { o.fw_texto.clone() },
            o.placa_id,
            self.mac[0],
            self.mac[1],
            self.mac[2],
            self.mac[3],
            self.mac[4],
            self.mac[5]
        )
    }

    fn chip(&self) -> String {
        String::from(self.eq.nombre)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.v.regs.ausente(0x38)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        let mut bandas = Vec::new();
        for (banda, b) in [(Banda::G2, self.dos), (Banda::G5, self.cinco), (Banda::G6, self.cinco)] {
            if let Some(c) = b.and_then(|b| self.capacidades_de_banda(banda, &b)) {
                bandas.push(c);
            }
        }
        let pares = if self.eq.perfil == Perfil::Portatil { 14 } else { 126 };
        Capacidades {
            reparto: RepartoFamilia::Equipo,
            descarga: descarga::BUSQUEDA
                | descarga::TASA
                | descarga::NUMERA
                | descarga::REORDENA
                | descarga::AHORRO
                | descarga::DUPLICADAS
                | descarga::RADAR,
            sabe: sabe::PUNTO_ACCESO
                | sabe::GESTION_PROTEGIDA
                | sabe::UAPSD
                | sabe::OCUPACION
                | sabe::AMSDU_EN_AMPDU
                | sabe::OWE
                | if self.varios_enlaces() { sabe::MULTIENLACE } else { 0 }
                | if self.eq.monitor { sabe::MONITOR } else { 0 },
            bandas,
            cifrados: alloc::vec![
                Cifrado::Wep40,
                Cifrado::Wep104,
                Cifrado::Tkip,
                Cifrado::Ccmp128,
                Cifrado::Ccmp256,
                Cifrado::Gcmp128,
                Cifrado::Gcmp256
            ],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 2, total: 3, canales: 1 }],
            antenas_tx: ((1u16 << self.cadenas_tx) - 1) as u8,
            antenas_rx: ((1u16 << self.cadenas_rx) - 1) as u8,
            nombres_por_busqueda: 16,
            extra_busqueda: 512,
            ventana_rx: 256,
            ventana_tx: 64,
            mtu_maximo: 1500,
            max_estaciones: pares,
            enlaces: if self.varios_enlaces() { 2 } else { 1 },
            // Dos enlaces a la vez, sin EMLSR.
            mld: u16::from(self.varios_enlaces()),
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        let mut otros = alloc::vec![(String::from("caídas del firmware"), u64::from(self.caidas))];
        if let Some(dp) = &self.dp {
            let d = dp.cuentas();
            c.rx_tramas += d.rx_tramas;
            c.rx_bytes += d.rx_bytes;
            c.rx_errores += d.rx_errores;
            c.tx_tramas += d.tx_tramas;
            c.tx_bytes += d.tx_bytes;
            c.tx_errores += d.tx_sin_acuse;
            otros.push((String::from("fragmentos recibidos"), d.rx_fragmentos));
        }
        c.otros = otros;
        c
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if !self.corriendo {
            self.caidas = 0;
            self.arrancar()?;
        }
        if self.region.is_empty() {
            self.region = self.region_por_omision();
        }
        self.aplicar_region()
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.detener()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, a: &mut Vec<Suceso>) {
        self.revisar(a);
    }

    fn revisar(&mut self, a: &mut Vec<Suceso>) {
        if self.corriendo && !self.ausente() {
            let mut caido = false;
            if let Some(mhi) = &mut self.mhi {
                mhi.atender(&mut self.v);
                caido = mhi.caido();
            }
            if caido {
                self.recuperar(String::from("el firmware se cayó"));
            } else {
                self.bombear();
                if self.lleno && self.dp.as_ref().is_some_and(|d| d.lugar(&self.punteros)) {
                    self.lleno = false;
                    self.cola.push(Suceso::HayLugar);
                }
            }
        }
        a.append(&mut self.cola);
    }

    fn region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.pais = region.pais;
        self.region = region.canales.clone();
        self.aplicar_region()
    }

    fn crear_vdev(&mut self, vdev: u8, modo: Modo, mac: Mac) -> Result<(), Fallo> {
        self.poner_vdev(vdev, modo, mac, None)
    }

    fn crear_vdev_de_enlace(&mut self, vdev: u8, mac: Mac, mld: Mac, enlace: u8, principal: bool) -> Result<(), Fallo> {
        if !self.varios_enlaces() {
            return Err(Fallo::no_soportado("varios enlaces con este chip"));
        }
        let otros = self.vdevs.iter().filter(|v| v.usado && v.mlo.is_some_and(|m| m.mld == mld)).count() as u8;
        self.poner_vdev(vdev, Modo::Estacion, mac, Some(DeEnlace { mld, enlace, principal, logico: otros }))
    }

    fn limitar_enlaces(&mut self, vdevs: &[u8]) -> Result<(), Fallo> {
        let v: Vec<u32> = vdevs.iter().map(|&n| u32::from(n)).collect();
        self.orden(wmi::limitar_enlaces(&v))
    }

    fn borrar_vdev(&mut self, vdev: u8) -> Result<(), Fallo> {
        let Some(v) = self.vdevs.get(usize::from(vdev)).filter(|v| v.usado) else { return Ok(()) };
        let era = v.modo;
        if era == Modo::PuntoAcceso {
            let mac = v.mac;
            self.borrar_par(vdev, mac)?;
        }
        if era == Modo::Monitor {
            self.ver_todo(false)?;
        }
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            *v = Vdev::default();
        }
        if let Some(dp) = &mut self.dp {
            dp.vdev(&mut self.v, vdev, None);
        }
        self.orden(wmi::vdev_borrar(u32::from(vdev)))
    }

    fn arrancar_vdev(&mut self, vdev: u8, canal: &Canal, reinicio: bool, enlace: &Enlace) -> Result<(), Fallo> {
        let f = self.canal_fw(canal);
        let perforado = match self.eht_de(canal.banda) {
            Some(_) => perforado(&enlace.operacion_eht, canal),
            None => 0,
        };
        let mlo = self.vdevs.get(usize::from(vdev)).and_then(|v| v.mlo).map(|m| ArranqueMlo {
            principal: m.principal,
            enlace: u32::from(m.enlace),
            companeros: self.companeros(vdev),
        });
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            v.canal = *canal;
            v.enlace = enlace.clone();
            v.bssid = enlace.bssid;
        }
        let o = wmi::vdev_arrancar(
            self.eq.generacion,
            &Arranque {
                vdev: u32::from(vdev),
                canal: f,
                intervalo: u32::from(enlace.intervalo.max(1)),
                dtim: u32::from(enlace.dtim.max(1)),
                ssid: &enlace.ssid,
                oculto: enlace.ssid_oculto,
                pmf: false,
                flujos: u32::from(self.cadenas_tx),
                regulacion: self.region_radar,
                he_ops: 0,
                eht_ops: 0,
                perforado,
                mlo,
            },
            reinicio,
        );
        self.esperado.vdev = None;
        self.orden(o)?;
        if !espera::hasta(PLAZO_ORDEN_US, || {
            self.bombear();
            self.esperado.vdev.is_some_and(|r| r.0 == u32::from(vdev))
        }) {
            return Err(Fallo::plazo(&format!("el arranque del vdev {} en {}", vdev, canal.texto())));
        }
        match self.esperado.vdev.take() {
            Some((_, 0)) | None => Ok(()),
            Some((_, e)) => Err(Fallo::protocolo(format!("el firmware no arrancó el vdev {} en {} (estado {})", vdev, canal.texto(), e))),
        }
    }

    fn parar_vdev(&mut self, vdev: u8) -> Result<(), Fallo> {
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            v.canal = Canal::default();
        }
        self.orden(wmi::vdev_parar(u32::from(vdev)))
    }

    fn subir_vdev(&mut self, vdev: u8, aid: u16, bssid: Mac) -> Result<(), Fallo> {
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            v.bssid = bssid;
        }
        self.orden(wmi::vdev_subir(u32::from(vdev), u32::from(aid), bssid))
    }

    fn bajar_vdev(&mut self, vdev: u8) -> Result<(), Fallo> {
        self.orden(wmi::vdev_bajar(u32::from(vdev)))
    }

    fn edca(&mut self, vdev: u8, edca: &[Edca; 4]) -> Result<(), Fallo> {
        // La familia los ordena BK, BE, VI, VO; el firmware, BE, BK, VI, VO.
        let p = |e: &Edca| (u32::from(e.cw_min), u32::from(e.cw_max), u32::from(e.aifsn), u32::from(e.txop), u32::from(e.admision));
        self.orden(wmi::edca(u32::from(vdev), &[p(&edca[1]), p(&edca[0]), p(&edca[2]), p(&edca[3])]))
    }

    fn ajustar_enlace(&mut self, vdev: u8, enlace: &Enlace) -> Result<(), Fallo> {
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            v.enlace = enlace.clone();
        }
        let v = u32::from(vdev);
        let ajustes = [
            (de_vdev::RANURA, if enlace.ranura_corta { 2 } else { 1 }),
            (de_vdev::PREAMBULO, if enlace.preambulo_corto { 2 } else { 1 }),
            (de_vdev::INTERVALO_BALIZA, u32::from(enlace.intervalo.max(1))),
            (de_vdev::DTIM, u32::from(enlace.dtim.max(1))),
        ];
        for (que, valor) in ajustes {
            self.orden(wmi::vdev_ajuste(v, que, valor))?;
        }
        Ok(())
    }

    fn crear_par(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo> {
        self.pares.retain(|p| !(p.vdev == vdev && p.mac == mac));
        self.pares.push(Par { vdev, mac, id: None, marca: 0, par_hw: 0 });
        let mld = self.vdevs.get(usize::from(vdev)).and_then(|v| v.mlo).map(|m| m.mld);
        self.orden(wmi::par_crear(self.eq.generacion, u32::from(vdev), mac, 0, mld.is_some()))?;
        if !espera::hasta(PLAZO_ORDEN_US, || {
            self.bombear();
            self.pares.iter().any(|p| p.vdev == vdev && p.mac == mac && p.id.is_some())
        }) {
            self.pares.retain(|p| !(p.vdev == vdev && p.mac == mac));
            return Err(Fallo::plazo("el alta del par en el firmware"));
        }
        self.orden(wmi::par_ajuste(u32::from(vdev), mac, PAR_REPARTO, REPARTO_POR_DISPERSION))?;
        let par = self.pares.iter().find(|p| p.vdev == vdev && p.mac == mac).and_then(|p| p.id).unwrap_or(0);
        // El par de otro enlace de la misma conexión comparte sus colas.
        let hermano = mld.and_then(|mld| {
            let de_ella = |n: u8| self.vdevs.get(usize::from(n)).and_then(|v| v.mlo).is_some_and(|m| m.mld == mld);
            self.pares.iter().find(|p| p.vdev != vdev && de_ella(p.vdev)).map(|p| (p.vdev, p.mac))
        });
        let Some(dp) = &mut self.dp else { return Err(Fallo::protocolo("sin camino de datos")) };
        let colas = match hermano.and_then(|(v_, m)| dp.compartir_colas(vdev, mac, v_, m)) {
            Some(c) => c,
            None => dp.crear_colas(&self.dma, &mut self.v, &self.punteros, vdev, mac, par, &mut self.diario)?,
        };
        for (tid, cola) in colas {
            self.orden(wmi::reordenar(u32::from(vdev), mac, u32::from(tid), cola, 1))?;
        }
        Ok(())
    }

    fn borrar_par(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo> {
        if let Some(dp) = &mut self.dp {
            dp.borrar_colas(&mut self.v, &self.punteros, vdev, mac);
        }
        self.esperado.borrado = None;
        self.orden(wmi::par_borrar(u32::from(vdev), mac))?;
        if !espera::hasta(PLAZO_ORDEN_US, || {
            self.bombear();
            self.esperado.borrado == Some(mac)
        }) {
            self.diario.anotar("el firmware no confirmó la baja de un par");
        }
        self.pares.retain(|p| !(p.vdev == vdev && p.mac == mac));
        Ok(())
    }

    fn asociar_par(&mut self, a: &Asociacion<'_>) -> Result<(), Fallo> {
        let p = self.peticion_asociacion(a)?;
        self.orden(wmi::par_asociar(self.eq.generacion, &p))
    }

    fn agregacion(&mut self, vdev: u8, mac: Mac, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let (ventana, secuencia) = match que {
            AccionBa::RecibirDesde { secuencia, ventana, .. } => (ventana, Some(secuencia)),
            AccionBa::DejarDeRecibir => (1, None),
            // La agregación al enviar la lleva el firmware por su cuenta.
            _ => return Err(Fallo::no_soportado("pedir la agregación al enviar: la hace el firmware")),
        };
        let Some(dp) = &mut self.dp else { return Err(Fallo::protocolo("sin camino de datos")) };
        if let Some(cola) = dp.ventana(&mut self.v, &self.punteros, vdev, mac, tid, ventana, secuencia)? {
            self.orden(wmi::reordenar(u32::from(vdev), mac, u32::from(tid), cola, u32::from(ventana.clamp(1, 256))))?;
        }
        Ok(0)
    }

    fn autorizar_par(&mut self, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        // Parámetro 3: puerto autorizado.
        self.orden(wmi::par_ajuste(u32::from(vdev), mac, 0x3, u32::from(si)))
    }

    fn instalar_clave(&mut self, k: &Instalacion<'_>) -> Result<(), Fallo> {
        let cifrado = match k.cifrado {
            _ if k.clave.is_empty() => 0,
            Cifrado::Wep40 | Cifrado::Wep104 => 1,
            Cifrado::Tkip => 2,
            Cifrado::Ccmp128 | Cifrado::Ccmp256 => 4,
            Cifrado::Gcmp128 | Cifrado::Gcmp256 => 9,
            _ => return Err(Fallo::no_soportado("ese cifrado en el chip")),
        };
        let mic = if k.cifrado == Cifrado::Tkip && !k.clave.is_empty() { 8 } else { 0 };
        self.orden(wmi::clave(u32::from(k.vdev), k.par, u32::from(k.indice), k.de_grupo, cifrado, k.clave, mic, k.rsc))?;
        let wep = matches!(k.cifrado, Cifrado::Wep40 | Cifrado::Wep104);
        if wep && k.para_enviar && !k.clave.is_empty() {
            self.orden(wmi::vdev_ajuste(u32::from(k.vdev), de_vdev::CLAVE_POR_OMISION, u32::from(k.indice)))?;
        }
        // El reordenador comprueba el número de paquete de lo dirigido.
        if !k.de_grupo
            && !wep
            && let Some(dp) = &mut self.dp
        {
            dp.numerar(&mut self.v, &self.punteros, k.vdev, k.par, !k.clave.is_empty())?;
        }
        Ok(())
    }

    fn vaciar(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo> {
        self.orden(wmi::par_vaciar(u32::from(vdev), mac, u32::MAX))
    }

    fn buscar(&mut self, vdev: u8, que: &Buscar) -> Result<(), Fallo> {
        let canales: Vec<u16> = que.canales.iter().map(|c| c.0).filter(|&m| self.cubre(m)).collect();
        if canales.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "ningún canal que el chip cubra"));
        }
        // Sin sondas si el servicio pide todos los canales a la escucha.
        let pasivos = que.canales.iter().all(|c| !c.1);
        let nombres = if pasivos { Vec::new() } else { que.nombres.clone() };
        let extra = que.extra.concat();
        let o = wmi::buscar(&Busqueda {
            vdev: u32::from(vdev),
            canales: &canales,
            nombres: &nombres,
            bssid: que.bssid,
            mac: que.mac,
            extra: &extra,
            activa_ms: u32::from(if que.activa_ms == 0 { 50 } else { que.activa_ms }),
            pasiva_ms: u32::from(if que.pasiva_ms == 0 { 150 } else { que.pasiva_ms }),
        });
        self.orden(o)
    }

    fn cancelar_busqueda(&mut self, vdev: u8) -> Result<(), Fallo> {
        self.orden(wmi::parar_busqueda(u32::from(vdev), self.radio))
    }

    fn ahorro(&mut self, vdev: u8, como: &Ahorro) -> Result<(), Fallo> {
        let v = u32::from(vdev);
        if como.activo {
            let ajustes = [
                (0, u32::from(como.uapsd != 0)),
                (1, 1),
                (3, u32::from(como.espera_ms.max(1))),
                (4, uapsd_firmware(como.uapsd)),
            ];
            for (que, valor) in ajustes {
                self.orden(wmi::ahorro_ajuste(v, que, valor))?;
            }
        }
        self.orden(wmi::ahorro_modo(v, como.activo))
    }

    fn potencia(&mut self, _vdev: u8, dbm: i8) -> Result<(), Fallo> {
        let medios = u32::from(dbm.clamp(0, 30) as u8) * 2;
        for que in [de_radio::POTENCIA_2G, de_radio::POTENCIA_5G] {
            self.orden(wmi::ajuste_radio(self.radio, que, medios))?;
        }
        Ok(())
    }

    fn antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        let tx = u16::from(tx) & ((1 << self.cadenas_tx) - 1);
        let rx = u16::from(rx) & ((1 << self.cadenas_rx) - 1);
        if tx == 0 || rx == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "hace falta al menos una antena para enviar y otra para recibir"));
        }
        self.orden(wmi::ajuste_radio(self.radio, de_radio::CADENAS_TX, u32::from(tx)))?;
        self.orden(wmi::ajuste_radio(self.radio, de_radio::CADENAS_RX, u32::from(rx)))
    }

    fn baliza(&mut self, vdev: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        // El firmware la manda desde la plantilla mientras el vdev esté arriba.
        let Some(b) = baliza else { return Ok(()) };
        let mut trama = b.cabeza.clone();
        // Un TIM vacío, que el firmware reescribe en cada envío.
        trama.extend_from_slice(&[5, 4, 0, b.dtim.max(1), 0, 0]);
        trama.extend_from_slice(&b.cola);
        if trama.len() > MAX_BALIZA {
            return Err(Fallo::nuevo(Causa::Argumento, "la baliza no cabe"));
        }
        self.orden(wmi::plantilla_baliza(u32::from(vdev), b.cabeza.len() as u32, &trama))
    }

    fn tim(&mut self, _vdev: u8, _aid: u16, _hay: bool) -> Result<(), Fallo> {
        // Lo lleva el firmware: sabe qué tiene guardado para cada estación.
        Ok(())
    }

    fn enviar_gestion(&mut self, vdev: u8, mhz: u16, trama: &[u8], marca: u32) -> Result<(), ErrorTx> {
        if !self.corriendo {
            return Err(ErrorTx::Suspendido);
        }
        if !self.sabe.tiene(servicio::GESTION_POR_WMI) {
            return Err(ErrorTx::NoSoportado);
        }
        if trama.len() > BUFFER_GESTION {
            return Err(ErrorTx::Medida);
        }
        let Some(i) = self.gestion_marca.iter().position(Option::is_none) else {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        };
        if self.gestiones.is_none() {
            self.gestiones = Some(self.dma.coherente(GESTIONES * BUFFER_GESTION).map_err(|_| ErrorTx::ColaLlena)?);
        }
        let Some(memoria) = &self.gestiones else { return Err(ErrorTx::ColaLlena) };
        memoria.copiar_a(i * BUFFER_GESTION, trama);
        dma::publicar();
        let bus = memoria.bus_en(i * BUFFER_GESTION);
        let o = wmi::gestion(u32::from(vdev), i as u32, u32::from(mhz), bus, trama);
        self.gestion_marca[i] = Some(marca);
        if let Err(f) = self.orden(o) {
            self.gestion_marca[i] = None;
            self.diario.anotar(format!("trama de gestión: {}", f));
            return Err(ErrorTx::Ausente);
        }
        self.cuentas.tx_tramas += 1;
        Ok(())
    }

    fn enviar_datos(&mut self, vdev: u8, trama: &[u8], tid: u8, _cifrar: bool, _de_grupo: bool, marca: u32) -> Result<(), ErrorTx> {
        if !self.corriendo {
            return Err(ErrorTx::Suspendido);
        }
        if trama.len() > 2048 {
            return Err(ErrorTx::Medida);
        }
        // El cifrado lo decide el chip por la clave puesta al destino.
        let destino = self.destino(vdev);
        let Some(dp) = &mut self.dp else { return Err(ErrorTx::Suspendido) };
        if dp.enviar(&mut self.v, &self.punteros, trama, tid, &destino, marca) {
            Ok(())
        } else {
            self.lleno = true;
            Err(ErrorTx::ColaLlena)
        }
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.corriendo
            && let Err(f) = self.orden(wmi::suspender(self.radio, true))
        {
            notas.push(format!("el firmware no aceptó suspenderse: {}", f));
        }
        if let Err(f) = self.detener() {
            notas.push(format!("al detener el chip: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El firmware se perdió con la suspensión: se toma el aparato de nuevo.
        Err(Fallo::nuevo(Causa::Suspendido, "el firmware se arranca de nuevo"))
    }
}
