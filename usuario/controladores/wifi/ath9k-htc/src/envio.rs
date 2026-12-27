//! Lo que el firmware entiende: interfaces (VAP), nodos, tasas, la cabecera de
//! cada trama enviada, su estado y el estado de las recibidas.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use atheros_hal::ath9::desc::{Recibida, clave};
use atheros_hal::trama;
use biblioteca::tiempo::Instante;
use controlador::Fallo;
use controlador::familias::wifi::{
    Ancho, Cifrado, Contadores, Enviada, Envio, ErrorTx, Estacion, Mac, Modo, Novedades, TASAS_LEGADAS, Tasa,
};

use crate::ESTADO_RX;
use crate::enlace::{EstadoTx, Transporte};

pub const NODOS: usize = 8;
/// Tramas en el firmware a la vez; cada una se reconoce por su número.
const RANURAS: usize = 64;
/// Grupos que esperan la baliza DTIM.
const GRUPOS: usize = 32;
const MAXIMA: usize = 4000;
/// Una trama sin respuesta en este tiempo se da por perdida.
const PLAZO_MS: u64 = 3_000;

const TIPO_AGREGADA: u8 = 1;
const TIPO_NORMAL: u8 = 2;
const CON_CTS: u32 = 1;
const CON_RTS: u32 = 2;

/// Lo que el firmware sabe de un nodo, y lo que se mide de él.
#[derive(Clone)]
pub struct Nodo {
    pub interfaz: u8,
    pub mac: Mac,
    /// `None` en el nodo propio de una interfaz.
    pub estacion: Option<u16>,
    ht: Option<[u8; 26]>,
    tasas: u16,
    ancho_40: bool,
    /// TID de los que ya se avisó al firmware, y los que ya pueden agregar.
    avisados: u8,
    agregados: u8,
    pub senal: i8,
    pub tasa_tx: Option<Tasa>,
    pub tasa_rx: Option<Tasa>,
    pub fallidas: u64,
    pub oida: Instante,
}

impl Nodo {
    pub fn propio(interfaz: u8, mac: Mac) -> Nodo {
        Nodo {
            interfaz,
            mac,
            estacion: None,
            ht: None,
            tasas: 0,
            ancho_40: false,
            avisados: 0,
            agregados: 0,
            senal: 0,
            tasa_tx: None,
            tasa_rx: None,
            fallidas: 0,
            oida: Instante::ahora(),
        }
    }

    pub fn actualizar(&mut self, e: &Estacion) {
        self.interfaz = e.interfaz;
        let Some(enlace) = e.enlaces.first() else {
            self.mac = e.mac;
            return;
        };
        self.mac = enlace.mac;
        self.ht = enlace.ht;
        self.tasas = enlace.tasas;
        self.ancho_40 = enlace.ancho.mhz() >= 40;
    }

    pub fn agrega(&self, tid: u8) -> bool {
        tid < 8 && self.agregados & (1 << tid) != 0
    }

    pub fn avisado(&self, tid: u8) -> bool {
        tid < 8 && self.avisados & (1 << tid) != 0
    }

    pub fn fijar_agregado(&mut self, tid: u8, si: bool) {
        if tid < 8 {
            self.agregados = self.agregados & !(1 << tid) | u8::from(si) << tid;
        }
    }

    pub fn fijar_avisado(&mut self, tid: u8, si: bool) {
        if tid < 8 {
            self.avisados = self.avisados & !(1 << tid) | u8::from(si) << tid;
        }
    }

    /// Los TID avisados, para volver a decírselos a un firmware recién subido.
    pub fn tids_avisados(&self) -> impl Iterator<Item = u8> + use<> {
        let avisados = self.avisados;
        (0..8u8).filter(move |t| avisados & (1 << t) != 0)
    }
}

#[derive(Default)]
pub struct Nodos([Option<Nodo>; NODOS]);

impl Nodos {
    pub fn ocupar(&mut self, nodo: Nodo) -> Option<u8> {
        let i = self.0.iter().position(Option::is_none)?;
        self.0[i] = Some(nodo);
        Some(i as u8)
    }

    pub fn liberar(&mut self, i: u8) {
        if let Some(n) = self.0.get_mut(usize::from(i)) {
            *n = None;
        }
    }

    pub fn ver(&self, i: u8) -> Option<&Nodo> {
        self.0.get(usize::from(i))?.as_ref()
    }

    pub fn ver_mut(&mut self, i: u8) -> Option<&mut Nodo> {
        self.0.get_mut(usize::from(i))?.as_mut()
    }

    pub fn de_estacion(&self, id: u16) -> Option<u8> {
        self.0.iter().position(|n| n.as_ref().is_some_and(|n| n.estacion == Some(id))).map(|i| i as u8)
    }

    /// La estación con esa dirección.
    pub fn buscar(&mut self, mac: &Mac) -> Option<&mut Nodo> {
        self.0.iter_mut().flatten().find(|n| n.estacion.is_some() && n.mac == *mac)
    }

    pub fn de_estaciones(&self) -> Vec<u8> {
        (0..NODOS as u8).filter(|&i| self.ver(i).is_some_and(|n| n.estacion.is_some())).collect()
    }

    pub fn ids(&self) -> Vec<u16> {
        self.0.iter().flatten().filter_map(|n| n.estacion).collect()
    }

    pub fn de_interfaz(&self, interfaz: u8) -> Vec<u16> {
        self.0.iter().flatten().filter(|n| n.interfaz == interfaz).filter_map(|n| n.estacion).collect()
    }
}

/// `struct ath9k_htc_target_vif`.
pub fn vap(indice: u8, modo: Modo, mac: &Mac) -> [u8; 12] {
    let mut d = [0u8; 12];
    d[0] = indice;
    d[1] = match modo {
        Modo::Estacion => 1,
        Modo::PuntoAcceso => 6,
        Modo::Monitor => 8,
    };
    d[2..8].copy_from_slice(mac);
    // Umbral de RTS: el firmware no lo usa, decide el equipo en cada trama.
    d[9..11].copy_from_slice(&2304u16.to_be_bytes());
    d
}

/// `struct ath9k_htc_target_sta`.
fn nodo_firmware(mac: &Mac, bssid: &Mac, indice: u8, vap: u8, propio: bool, maximo: u16) -> [u8; 22] {
    let mut d = [0u8; 22];
    d[0..6].copy_from_slice(mac);
    d[6..12].copy_from_slice(bssid);
    d[12] = indice;
    d[13] = vap;
    d[14] = u8::from(propio);
    d[19..21].copy_from_slice(&maximo.to_be_bytes());
    d
}

pub fn nodo_propio(indice: u8, vap: u8, mac: &Mac) -> [u8; 22] {
    nodo_firmware(mac, &[0; 6], indice, vap, true, u16::MAX)
}

pub fn nodo_estacion(indice: u8, vap: u8, nodo: &Nodo, bssid: &Mac) -> [u8; 22] {
    let factor = nodo.ht.map_or(0, |h| h[2] & 3);
    let maximo = (1u32 << (13 + factor)).min(u32::from(u16::MAX)) as u16;
    nodo_firmware(&nodo.mac, bssid, indice, vap, false, maximo)
}

/// `struct ath9k_htc_target_rate`: con qué puede elegir el firmware.
pub fn tasas(indice: u8, nodo: &Nodo, es_5g: bool, canal_40: bool) -> [u8; 72] {
    const HT: u32 = 0x08;
    const DOS_FLUJOS: u32 = 0x01;
    const CUARENTA: u32 = 0x02;
    const GI_CORTO: u32 = 0x04;
    const STBC: u32 = 0x20;
    let mut d = [0u8; 72];
    d[0] = indice;
    // Es nueva: la tabla se arma desde cero.
    d[1] = 1;
    // Las legadas, en unidades de 500 kbit/s.
    let mut n = 0;
    for (i, &t) in TASAS_LEGADAS.iter().enumerate() {
        if nodo.tasas & (1 << i) != 0 && (!es_5g || i >= 4) && n < 30 {
            d[9 + n] = (t / 5) as u8;
            n += 1;
        }
    }
    d[8] = n as u8;
    let mut banderas = 0;
    if let Some(ht) = &nodo.ht {
        let capacidades = u16::from_le_bytes([ht[0], ht[1]]);
        let mascara = &ht[3..13];
        let mut n = 0;
        for mcs in 0..77usize {
            if mascara[mcs / 8] & (1 << (mcs % 8)) != 0 && n < 30 {
                d[40 + n] = mcs as u8;
                n += 1;
            }
        }
        d[39] = n as u8;
        let ancho_40 = canal_40 && nodo.ancho_40 && capacidades & 0x0002 != 0;
        banderas = HT;
        if capacidades & 0x0300 != 0 {
            banderas |= STBC;
        }
        if mascara[1] != 0 {
            banderas |= DOS_FLUJOS;
        }
        if ancho_40 {
            banderas |= CUARENTA;
        }
        if capacidades & if ancho_40 { 0x0040 } else { 0x0020 } != 0 {
            banderas |= GI_CORTO;
        }
    }
    d[4..8].copy_from_slice(&banderas.to_be_bytes());
    d
}

/// El estado de 40 bytes que precede a cada trama (`struct ath_htc_rx_status`),
/// con su marca de tiempo y la trama.
pub fn estado_rx(carga: &[u8]) -> Option<(Recibida, u64, Vec<u8>)> {
    let e = carga.get(..ESTADO_RX)?;
    let trama = carga.get(ESTADO_RX..)?;
    let tsf = u64::from_be_bytes(e.get(..8)?.try_into().ok()?);
    let largo = u16::from_be_bytes([e[8], e[9]]);
    let (estado, entrada, mas) = (e[10], e[19], e[22]);
    if usize::from(largo) != trama.len() || largo < 10 || mas != 0 || entrada >= 128 && entrada != 0xff {
        return None;
    }
    let cadenas = |desde: usize| [e[desde] as i8, e[desde + 1] as i8, e[desde + 2] as i8];
    let r = Recibida {
        largo,
        sigue: false,
        tsf: tsf as u32,
        rssi: Some(e[12] as i8).filter(|&s| s != i8::MIN),
        rssi_cadena: cadenas(13),
        rssi_extension: cadenas(16),
        tasa: e[20],
        ht40: e[26] & 0x08 != 0,
        gi_corto: e[26] & 0x04 != 0,
        bien: estado == 0,
        crc_mal: estado & 0x01 != 0,
        error_fisico: (estado & 0x02 != 0).then_some(e[11]),
        descifrado_mal: estado & 0x08 != 0,
        michael_mal: estado & 0x10 != 0,
        sin_clave: estado & 0x20 != 0,
        entrada_clave: (entrada != 0xff).then_some(entrada),
        agregada: e[23] != 0,
        quedan_en_agregado: e[24] != 0,
        antena: 0,
    };
    Some((r, tsf, trama.to_vec()))
}

/// Una trama por mandar, ya resuelta contra lo que hay puesto.
pub struct Cuadro<'a, 'b> {
    pub envio: &'a Envio<'b>,
    pub vap: u8,
    pub nodo: u8,
    /// La entrada de la caché y su cifrado.
    pub clave: Option<(u8, Cifrado)>,
    pub agregada: bool,
    pub rts: bool,
    pub cts: bool,
}

/// Lo que hay que recordar de una trama para informar de ella.
struct Meta {
    marca: u32,
    estacion: Option<u16>,
    largo: usize,
    sin_acuse: bool,
}

struct Ranura {
    punto: u8,
    meta: Meta,
    desde: Instante,
}

/// Una trama de grupo ya armada, a falta del número de ranura.
struct Guardada {
    carga: Vec<u8>,
    /// Dónde va el número.
    donde: usize,
    meta: Meta,
}

pub struct Envios {
    ranuras: [Option<Ranura>; RANURAS],
    grupos: VecDeque<Guardada>,
    /// Informes de lo que se descartó sin respuesta del firmware.
    por_informar: Vec<Enviada>,
    llena: bool,
    pub tramas: u64,
    pub bytes: u64,
    pub sin_respuesta: u64,
}

impl Default for Envios {
    fn default() -> Envios {
        Envios {
            ranuras: [const { None }; RANURAS],
            grupos: VecDeque::new(),
            por_informar: Vec::new(),
            llena: false,
            tramas: 0,
            bytes: 0,
            sin_respuesta: 0,
        }
    }
}

impl Envios {
    fn libre(&self) -> Option<usize> {
        self.ranuras.iter().position(Option::is_none)
    }

    /// La cabecera del firmware y la trama; devuelve dónde va el número de ranura.
    fn armar(c: &Cuadro) -> Result<(Vec<u8>, usize, bool), ErrorTx> {
        let d = c.envio.datos;
        if trama::largo_cabecera(d).is_none() || d.len() > MAXIMA {
            return Err(ErrorTx::Medida);
        }
        let (tipo_clave, entrada) = match c.clave {
            None => (clave::CLARO, 0xff),
            Some((e, Cifrado::Wep40 | Cifrado::Wep104)) => (clave::WEP, e),
            Some((e, Cifrado::Tkip)) => (clave::TKIP, e),
            Some((e, _)) => (clave::AES, e),
        };
        let tid = c.envio.tid.unwrap_or(0);
        let datos = trama::tipo(d) == trama::TIPO_DATOS;
        let mut m = Vec::with_capacity(16 + d.len());
        let donde;
        if datos {
            let tipo = if c.agregada { TIPO_AGREGADA } else { TIPO_NORMAL };
            m.extend_from_slice(&[tipo, c.nodo, c.vap, tid]);
            let banderas = if c.rts { CON_RTS } else if c.cts { CON_CTS } else { 0 };
            m.extend_from_slice(&banderas.to_be_bytes());
            m.extend_from_slice(&[tipo_clave as u8, entrada]);
            donde = m.len();
            m.extend_from_slice(&[0, 0]);
        } else {
            m.extend_from_slice(&[c.nodo, c.vap, 0, 0, tipo_clave as u8, entrada]);
            donde = m.len();
            m.extend_from_slice(&[0, 0]);
        }
        let mut acolchada = Vec::with_capacity(d.len() + 2);
        trama::acolchar(d, &mut acolchada);
        m.extend_from_slice(&acolchada);
        Ok((m, donde, datos))
    }

    /// Manda una trama. `punto` es el de su categoría; las que no son de datos
    /// van por el de gestión.
    pub fn mandar(&mut self, t: &mut Transporte, c: &Cuadro, punto: u8, gestion: u8) -> Result<(), ErrorTx> {
        let (mut carga, donde, datos) = Self::armar(c)?;
        let e = c.envio;
        let grupo = e.datos.get(4).is_some_and(|b| b & 1 != 0);
        let meta = Meta { marca: e.marca, estacion: e.estacion, largo: e.datos.len(), sin_acuse: e.sin_acuse || grupo };
        if e.tras_dtim {
            if self.grupos.len() >= GRUPOS {
                return Err(ErrorTx::ColaLlena);
            }
            self.grupos.push_back(Guardada { carga, donde, meta });
            return Ok(());
        }
        let Some(ranura) = self.libre() else {
            self.llena = true;
            return Err(ErrorTx::ColaLlena);
        };
        let punto = if datos { punto } else { gestion };
        if let Some(o) = carga.get_mut(donde) {
            *o = ranura as u8;
        }
        t.enviar(punto, &carga).map_err(|_| ErrorTx::Ausente)?;
        self.ranuras[ranura] = Some(Ranura { punto, meta, desde: Instante::ahora() });
        Ok(())
    }

    pub fn hay_grupos(&self) -> bool {
        !self.grupos.is_empty()
    }

    /// Detrás de la baliza DTIM salen los grupos guardados.
    pub fn soltar_grupos(&mut self, t: &mut Transporte, punto: u8) -> Result<(), Fallo> {
        while let Some(ranura) = self.libre() {
            let Some(mut g) = self.grupos.pop_front() else { break };
            if let Some(o) = g.carga.get_mut(g.donde) {
                *o = ranura as u8;
            }
            t.enviar(punto, &g.carga)?;
            self.ranuras[ranura] = Some(Ranura { punto, meta: g.meta, desde: Instante::ahora() });
        }
        Ok(())
    }

    fn informe(meta: &Meta, acusada: bool, dormia: bool, tasa: Option<Tasa>) -> Option<Enviada> {
        (meta.marca != 0 || meta.estacion.is_some()).then_some(Enviada {
            marca: meta.marca,
            estacion: meta.estacion,
            acusada: acusada && !meta.sin_acuse,
            dormia,
            tasa,
            intentos: 1,
            tramas: 0,
            acusadas: 0,
        })
    }

    fn hay_lugar(&mut self, n: &mut Novedades) {
        let libres = self.ranuras.iter().filter(|r| r.is_none()).count();
        if self.llena && libres >= RANURAS / 4 {
            self.llena = false;
            n.hay_lugar |= 0x0f;
        }
    }

    /// El firmware dice cómo terminó una.
    pub fn estado(
        &mut self,
        e: &EstadoTx,
        es_5g: bool,
        nodos: &mut crate::envio::Nodos,
        contadores: &mut Contadores,
        n: &mut Novedades,
    ) {
        let Some(hueco) = self.ranuras.get_mut(usize::from(e.cookie)) else { return };
        if !hueco.as_ref().is_some_and(|r| r.punto == e.punto) {
            return;
        }
        let Some(r) = hueco.take() else { return };
        let acusada = e.banderas & 0x01 != 0;
        let filtrada = e.banderas & 0x02 != 0;
        let tasa = if e.banderas & 0x08 != 0 {
            let ancho = if e.banderas & 0x10 != 0 { Ancho::M40 } else { Ancho::M20 };
            Some(Tasa::Ht { mcs: e.tasa, ancho, gi_corto: e.banderas & 0x20 != 0 })
        } else {
            // En 5 GHz la cuenta empieza en las OFDM.
            let i = usize::from(e.tasa) + if es_5g { 4 } else { 0 };
            TASAS_LEGADAS.get(i).map(|&x100k| Tasa::Legado { x100k, preambulo_corto: false })
        };
        if acusada || r.meta.sin_acuse {
            self.tramas = self.tramas.wrapping_add(1);
            self.bytes = self.bytes.wrapping_add(r.meta.largo as u64);
        } else {
            contadores.tx_errores = contadores.tx_errores.wrapping_add(1);
        }
        if let Some(i) = r.meta.estacion.and_then(|id| nodos.de_estacion(id))
            && let Some(nodo) = nodos.ver_mut(i)
        {
            nodo.tasa_tx = tasa;
            if !acusada && !r.meta.sin_acuse {
                nodo.fallidas = nodo.fallidas.wrapping_add(1);
            }
        }
        n.enviadas.extend(Self::informe(&r.meta, acusada, filtrada, tasa));
        self.hay_lugar(n);
    }

    /// Da por perdidas las que el firmware no contestó; devuelve cuántas.
    pub fn vencer(&mut self, n: &mut Novedades) -> usize {
        let mut cuantas = 0;
        for hueco in &mut self.ranuras {
            if hueco.as_ref().is_some_and(|r| r.desde.transcurrido().como_ms() > PLAZO_MS)
                && let Some(r) = hueco.take()
            {
                cuantas += 1;
                n.enviadas.extend(Self::informe(&r.meta, false, false, None));
            }
        }
        self.sin_respuesta = self.sin_respuesta.wrapping_add(cuantas as u64);
        self.hay_lugar(n);
        cuantas
    }

    /// Descarta todo lo pendiente; devuelve cuántas tramas eran.
    pub fn tirar(&mut self) -> usize {
        let mut cuantas = 0;
        for hueco in &mut self.ranuras {
            if let Some(r) = hueco.take() {
                cuantas += 1;
                self.por_informar.extend(Self::informe(&r.meta, false, false, None));
            }
        }
        for g in self.grupos.drain(..) {
            cuantas += 1;
            self.por_informar.extend(Self::informe(&g.meta, false, false, None));
        }
        self.llena = false;
        cuantas
    }

    pub fn tirar_de(&mut self, estacion: u16) -> usize {
        let mut cuantas = 0;
        for hueco in &mut self.ranuras {
            if hueco.as_ref().is_some_and(|r| r.meta.estacion == Some(estacion))
                && let Some(r) = hueco.take()
            {
                cuantas += 1;
                self.por_informar.extend(Self::informe(&r.meta, false, false, None));
            }
        }
        cuantas
    }

    pub fn informes(&mut self) -> Vec<Enviada> {
        core::mem::take(&mut self.por_informar)
    }

    pub fn quieto(&self) -> bool {
        self.grupos.is_empty() && self.ranuras.iter().all(Option::is_none)
    }
}
