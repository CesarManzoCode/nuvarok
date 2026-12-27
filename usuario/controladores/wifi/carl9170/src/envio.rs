//! El envío: el descriptor que entiende el firmware, la memoria del chip por
//! bloques, la agregación y el estado de cada trama (I-096).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use atheros_hal::trama;
use biblioteca::tiempo::Instante;
use controlador::Fallo;
use controlador::familias::wifi::{
    Cifrado, Enviada, Envio, ErrorTx, Intento, Novedades, TASAS_LEGADAS, Tasa,
};

use crate::enlace::Transporte;
use crate::phy::Potencias;

/// Superdescriptor del firmware y descriptor del MAC.
const CABECERAS: usize = 32;
/// Tasas que admite cada trama.
const SERIES: usize = 4;
/// Tramas de un agregado, como mucho.
const AGREGADO: usize = 30;
/// Tramas que esperan lugar o compañeras para agregarse, por cola.
const EN_ESPERA: usize = 64;
const PLAZO_MS: u64 = 2_500;
/// Con una trama atascada tanto tiempo, el chip está colgado.
const ATASCO_MS: u64 = 5_500;

const MAC_PROTEGE_RTS: u16 = 0x0001;
const MAC_PROTEGE_CTS: u16 = 0x0002;
const MAC_SIN_ACUSE: u16 = 0x0004;
const MAC_BACKOFF: u16 = 0x0008;
const MAC_AGREGADA: u16 = 0x0020;
const MAC_RC4: u16 = 0x0040;
const MAC_AES: u16 = 0x00c0;
const MAC_DURACION: u16 = 0x0200;
const MAC_PEDIR_BA: u16 = 0x4000;

const PHY_OFDM: u32 = 1;
const PHY_HT: u32 = 2;
const PHY_40: u32 = 2 << 3;
const PHY_GI_CORTO: u32 = 1 << 31;

const DENSIDAD_NUEVA: u8 = 0x20;
const FACTOR_NUEVO: u8 = 0x40;
const CON_TSF: u8 = 0x40;
const TRAS_BALIZA: u8 = 0x80;

/// Lo que fija el canal y el chip para la modulación de cada trama.
pub struct Modulacion {
    pub es_5g: bool,
    pub potencias: Potencias,
    pub limite: u8,
    pub dos_cadenas: bool,
}

/// El código de la tasa en `phy_control` y su potencia.
fn tasa_phy(t: Tasa, m: &Modulacion) -> u32 {
    let (mut phy, codigo, potencia, dos) = match t {
        Tasa::Legado { x100k, .. } => {
            let i = TASAS_LEGADAS.iter().position(|&v| v == x100k).unwrap_or(if m.es_5g { 4 } else { 0 });
            if i < 4 && !m.es_5g {
                (0, i as u32, m.potencias.cck[i], true)
            } else {
                let i = i.max(4) - 4;
                const CODIGOS: [u32; 8] = [0xb, 0xf, 0xa, 0xe, 0x9, 0xd, 0x8, 0xc];
                let tabla = if m.es_5g { &m.potencias.ofdm_5g } else { &m.potencias.ofdm };
                // Las cuatro primeras comparten potencia; 36, 48 y 54 tienen la suya.
                let p = tabla[i.saturating_sub(4)];
                // A 36M o más, una sola cadena.
                (PHY_OFDM, CODIGOS[i], p, i < 5)
            }
        }
        Tasa::Ht { mcs, ancho, gi_corto, .. } => {
            let mcs = mcs.min(15);
            let i = usize::from(mcs & 7);
            let (mut phy, p) = if ancho.mhz() >= 40 {
                // Medio dBm de más en HT40, como el chip fue calibrado.
                (PHY_HT | PHY_40, m.potencias.ht40[i].saturating_add(2))
            } else {
                (PHY_HT, m.potencias.ht20[i])
            };
            // Recorte de los bordes de banda.
            phy |= u32::from(mcs & 7) << 6;
            if gi_corto {
                phy |= PHY_GI_CORTO;
            }
            (phy, u32::from(mcs), p, true)
        }
        _ => (PHY_OFDM, 0xb, m.potencias.ofdm[0], true),
    };
    let cadenas: u32 = if m.dos_cadenas && dos { 5 } else { 1 };
    phy |= u32::from(potencia.min(m.limite) & 0x3f) << 9;
    phy | cadenas << 15 | codigo << 18
}

/// Lo que hay que saber de quién recibe un agregado.
#[derive(Clone, Copy, Default)]
pub struct Agregado {
    pub densidad: u8,
    pub factor: u8,
}

/// Una trama ya armada, a falta del número de bloque.
struct Trama {
    datos: Vec<u8>,
    cola: u8,
    marca: u32,
    estacion: Option<u16>,
    largo: usize,
    sin_acuse: bool,
    agregada: bool,
    grupo: bool,
    /// Lleva puesto el bit de ahorro de energía.
    anuncia_sueno: bool,
    series: [Intento; SERIES],
    n_series: usize,
    /// Si es un BlockAckReq: a quién va y qué pide, para reconocer la respuesta.
    bar: Option<([u8; 6], u16, u16)>,
}

impl Trama {
    fn informe(&self, acusada: bool, rix: usize, veces: u8) -> Option<Enviada> {
        let rix = rix.min(self.n_series.saturating_sub(1));
        let antes: u32 = self.series[..rix].iter().map(|s| u32::from(s.veces)).sum();
        (self.marca != 0 || self.estacion.is_some()).then_some(Enviada {
            marca: self.marca,
            estacion: self.estacion,
            acusada: acusada && !self.sin_acuse,
            dormia: false,
            tasa: (self.n_series > 0).then(|| self.series[rix].tasa),
            intentos: (antes + u32::from(veces)).min(255) as u8,
            tramas: 0,
            acusadas: 0,
        })
    }
}

struct EnVuelo {
    trama: Trama,
    bloques: usize,
    desde: Instante,
    ba_visto: bool,
}

/// Lo que se sabe de una trama a enviar además de sus datos.
pub struct Cuadro<'a, 'b> {
    pub envio: &'a Envio<'b>,
    pub vif: u8,
    pub cifrado: Option<Cifrado>,
    pub agregado: Option<Agregado>,
    pub rts: bool,
    pub cts: bool,
}

pub struct Envios {
    largo_bloque: usize,
    libres: usize,
    /// Por número de bloque menos uno (el 0 es del firmware).
    vuelo: Vec<Option<EnVuelo>>,
    /// Lo que espera bloques o a que salga el agregado anterior, por cola.
    espera: [VecDeque<Trama>; 4],
    /// Informes de lo que se descartó sin respuesta del firmware.
    por_informar: Vec<Enviada>,
    llena: u8,
    densidad: Option<u8>,
    factor: Option<u8>,
    pub tramas: u64,
    pub bytes: u64,
    pub errores: u64,
    pub sin_respuesta: u64,
    /// Si el último anuncio de sueño enviado llegó; lo recoge quien lo duerme.
    pub sueno: Option<bool>,
}

impl Envios {
    pub fn nuevos(bloques: usize, largo_bloque: usize) -> Envios {
        Envios {
            largo_bloque: largo_bloque.max(64),
            libres: bloques,
            vuelo: (0..bloques.min(254)).map(|_| None).collect(),
            espera: core::array::from_fn(|_| VecDeque::new()),
            por_informar: Vec::new(),
            llena: 0,
            densidad: None,
            factor: None,
            tramas: 0,
            bytes: 0,
            errores: 0,
            sin_respuesta: 0,
            sueno: None,
        }
    }

    fn armar(&mut self, c: &Cuadro, m: &Modulacion) -> Result<Trama, ErrorTx> {
        let e = c.envio;
        let d = e.datos;
        if trama::largo_cabecera(d).is_none() || d.len() > 4000 || e.tasas.is_empty() {
            return Err(ErrorTx::Medida);
        }
        let grupo = d.get(4).is_some_and(|b| b & 1 != 0);
        let sin_acuse = e.sin_acuse || grupo;
        let cola = e.acceso as u8;
        let agregada = c.agregado.is_some() && matches!(e.tasas[0].tasa, Tasa::Ht { .. });

        let mut series = [Intento { tasa: e.tasas[0].tasa, veces: 0, rts: false, cts: false }; SERIES];
        let n_series = e.tasas.len().min(SERIES);
        for (s, t) in series.iter_mut().zip(e.tasas) {
            *s = *t;
            s.veces = t.veces.clamp(1, 7);
        }
        // El firmware aplica la protección de la primera desde el descriptor del
        // MAC y la de las demás desde `ri`.
        let proteccion = |i: usize, s: &Intento| -> u16 {
            if sin_acuse {
                0
            } else if s.rts || i == 0 && c.rts {
                MAC_PROTEGE_RTS
            } else if s.cts || i == 0 && c.cts {
                MAC_PROTEGE_CTS
            } else {
                0
            }
        };

        let mut mac = MAC_DURACION | MAC_BACKOFF | (u16::from(cola) << 10) & 0x0c00;
        if sin_acuse {
            mac |= MAC_SIN_ACUSE;
        }
        let icv = match c.cifrado {
            None => 0,
            Some(Cifrado::Ccmp128) => {
                mac |= MAC_AES;
                8
            }
            Some(_) => {
                mac |= MAC_RC4;
                4
            }
        };
        if agregada {
            mac |= MAC_AGREGADA;
        }
        mac |= proteccion(0, &series[0]);

        let largo = CABECERAS + d.len();
        let mut m_t = Vec::with_capacity(largo);
        m_t.extend_from_slice(&(largo as u16).to_le_bytes());
        // rix, cnt y número de bloque (se pone al salir).
        m_t.extend_from_slice(&[0, 0, 0]);
        let mut agregado = 0u8;
        if let Some(a) = c.agregado.filter(|_| agregada) {
            // El chip cuenta la separación entre MPDU distinto de la norma.
            let densidad = if a.densidad == 0 { 0 } else { 7 };
            agregado = densidad & 0x7 | (a.factor.min(1) << 3);
        }
        m_t.push(agregado);
        let mut varios = cola | (c.vif << 3) & 0x38;
        if e.tras_dtim {
            varios |= TRAS_BALIZA;
        }
        // Las respuestas a sondas llevan el TSF de la salida.
        if trama::tipo(d) == trama::TIPO_GESTION && trama::subtipo(d) == 5 {
            varios |= CON_TSF;
        }
        m_t.extend_from_slice(&[varios, 0]);
        for i in 0..SERIES {
            let mut ri = 0;
            if i < n_series {
                ri = series[i].veces | (proteccion(i, &series[i]) as u8) << 3;
                if agregada && matches!(series[i].tasa, Tasa::Ht { .. }) {
                    ri |= 0x20;
                }
            }
            m_t.push(ri);
        }
        for i in 1..SERIES {
            let phy = if i < n_series { tasa_phy(series[i].tasa, m) } else { 0 };
            m_t.extend_from_slice(&phy.to_le_bytes());
        }
        m_t.extend_from_slice(&((d.len() + icv + 4) as u16).to_le_bytes());
        m_t.extend_from_slice(&mac.to_le_bytes());
        m_t.extend_from_slice(&tasa_phy(series[0].tasa, m).to_le_bytes());
        m_t.extend_from_slice(d);

        // BlockAckReq: subtipo 8 de control, con TID y secuencia inicial.
        let bar = (trama::tipo(d) == trama::TIPO_CONTROL && trama::subtipo(d) == 8 && d.len() >= 20).then(|| {
            let ra = core::array::from_fn(|i| d[4 + i]);
            (ra, u16::from_le_bytes([d[16], d[17]]) >> 12, u16::from_le_bytes([d[18], d[19]]))
        });
        Ok(Trama {
            datos: m_t,
            cola,
            marca: e.marca,
            estacion: e.estacion,
            largo: d.len(),
            sin_acuse,
            agregada,
            grupo: e.tras_dtim,
            anuncia_sueno: !grupo && d.first().is_some_and(|b| b & 0x0c == 0x08) && d.get(1).is_some_and(|b| b & 0x10 != 0),
            series,
            n_series,
            bar,
        })
    }

    fn bloques_de(&self, t: &Trama) -> usize {
        t.datos.len().div_ceil(self.largo_bloque)
    }

    /// Manda al chip una trama ya armada si hay memoria; si no, la devuelve.
    fn lanzar(&mut self, t: &mut Transporte, mut tr: Trama, ultima: bool) -> Result<Option<Trama>, Fallo> {
        let bloques = self.bloques_de(&tr);
        let Some(libre) = self.vuelo.iter().position(Option::is_none).filter(|_| bloques <= self.libres) else {
            return Ok(Some(tr));
        };
        if let Some(o) = tr.datos.get_mut(4) {
            *o = (libre + 1) as u8;
        }
        if tr.agregada {
            // Se avisa al firmware cuando cambian la separación o el tope.
            if let Some(a) = tr.datos.get_mut(5) {
                let (densidad, factor) = (*a & 0x07, *a & 0x18);
                if self.densidad != Some(densidad) {
                    self.densidad = Some(densidad);
                    *a |= DENSIDAD_NUEVA;
                }
                if self.factor != Some(factor) {
                    self.factor = Some(factor);
                    *a |= FACTOR_NUEVO;
                }
            }
            // La última del agregado pide el BlockAck.
            if ultima && let Some(o) = tr.datos.get_mut(27) {
                *o |= (MAC_PEDIR_BA >> 8) as u8;
            }
        }
        t.enviar(&tr.datos)?;
        self.libres -= bloques;
        self.vuelo[libre] = Some(EnVuelo { trama: tr, bloques, desde: Instante::ahora(), ba_visto: false });
        Ok(None)
    }

    fn agregados_en_vuelo(&self, cola: u8) -> bool {
        self.vuelo.iter().flatten().any(|v| v.trama.agregada && v.trama.cola == cola)
    }

    /// Saca lo que espera en una cola mientras haya memoria.
    pub fn despachar(&mut self, t: &mut Transporte, cola: u8) -> Result<(), Fallo> {
        let Some(q) = self.espera.get(usize::from(cola)) else { return Ok(()) };
        // Un agregado sale entero cuando el anterior terminó, o al juntarse.
        let primero_agregado = q.front().is_some_and(|x| x.agregada);
        if primero_agregado && q.len() < AGREGADO && self.agregados_en_vuelo(cola) {
            return Ok(());
        }
        let mut en_agregado = 0;
        while let Some(tr) = self.espera[usize::from(cola)].pop_front() {
            let siguiente_agregada = self.espera[usize::from(cola)].front().is_some_and(|x| x.agregada);
            // Sin memoria para la que sigue, esta cierra el agregado.
            let cabe_otra = self.espera[usize::from(cola)]
                .front()
                .is_some_and(|x| self.bloques_de(x) + self.bloques_de(&tr) <= self.libres);
            en_agregado = if tr.agregada { en_agregado + 1 } else { 0 };
            let ultima = !siguiente_agregada || !cabe_otra || en_agregado >= AGREGADO;
            if ultima {
                en_agregado = 0;
            }
            if let Some(vuelve) = self.lanzar(t, tr, ultima)? {
                self.espera[usize::from(cola)].push_front(vuelve);
                break;
            }
        }
        Ok(())
    }

    pub fn mandar(&mut self, t: &mut Transporte, c: &Cuadro, m: &Modulacion) -> Result<(), ErrorTx> {
        let tr = self.armar(c, m)?;
        let cola = usize::from(tr.cola.min(3));
        if self.espera[cola].len() >= EN_ESPERA {
            self.llena |= 1 << cola;
            return Err(ErrorTx::ColaLlena);
        }
        self.espera[cola].push_back(tr);
        self.despachar(t, cola as u8).map_err(|_| ErrorTx::Ausente)
    }

    pub fn hay_grupos(&self) -> bool {
        self.vuelo.iter().flatten().any(|v| v.trama.grupo)
    }

    fn soltar(&mut self, i: usize) -> Option<EnVuelo> {
        let v = self.vuelo.get_mut(i)?.take()?;
        self.libres += v.bloques;
        Some(v)
    }

    fn hay_lugar(&mut self, n: &mut Novedades) {
        for q in 0..4 {
            if self.llena & (1 << q) != 0 && self.espera[q].len() <= EN_ESPERA / 2 {
                self.llena &= !(1 << q);
                n.hay_lugar |= 1 << q;
            }
        }
    }

    /// Los pares (número, estado) de un aviso de envíos.
    pub fn estados(&mut self, t: &mut Transporte, datos: &[u8], n: &mut Novedades) -> Result<(), Fallo> {
        for par in datos.chunks_exact(2) {
            let (bloque, estado) = (par[0], par[1]);
            let cola = estado & 0x3;
            let i = usize::from(bloque).wrapping_sub(1);
            if !self.vuelo.get(i).and_then(Option::as_ref).is_some_and(|v| v.trama.cola == cola) {
                continue;
            }
            let Some(v) = self.soltar(i) else { continue };
            let acusada = estado & 0x80 != 0 || v.ba_visto;
            let rix = usize::from(estado >> 2 & 0x3);
            let veces = estado >> 4 & 0x7;
            if acusada || v.trama.sin_acuse {
                self.tramas = self.tramas.wrapping_add(1);
                self.bytes = self.bytes.wrapping_add(v.trama.largo as u64);
            } else {
                self.errores = self.errores.wrapping_add(1);
            }
            if v.trama.anuncia_sueno {
                self.sueno = Some(acusada);
            }
            n.enviadas.extend(v.trama.informe(acusada, rix, veces));
        }
        for cola in 0..4 {
            self.despachar(t, cola)?;
        }
        self.hay_lugar(n);
        Ok(())
    }

    /// Un BlockAck recibido contesta al BlockAckReq que está en vuelo.
    pub fn ver_ba(&mut self, d: &[u8]) {
        if d.len() < 20 || trama::tipo(d) != trama::TIPO_CONTROL || trama::subtipo(d) != 9 {
            return;
        }
        let de: [u8; 6] = core::array::from_fn(|i| d[10 + i]);
        let tid = u16::from_le_bytes([d[16], d[17]]) >> 12;
        let desde = u16::from_le_bytes([d[18], d[19]]);
        if let Some(v) = self.vuelo.iter_mut().flatten().find(|v| v.trama.bar == Some((de, tid, desde))) {
            v.ba_visto = true;
        }
    }

    /// Da por perdidas las que el firmware no contestó. `true`: hay una atascada.
    pub fn vencer(&mut self, t: &mut Transporte, n: &mut Novedades) -> Result<bool, Fallo> {
        let atascada = self.vuelo.iter().flatten().any(|v| v.desde.transcurrido().como_ms() > ATASCO_MS);
        for i in 0..self.vuelo.len() {
            let vieja = self.vuelo[i].as_ref().is_some_and(|v| v.desde.transcurrido().como_ms() > PLAZO_MS);
            if vieja && !atascada && let Some(v) = self.soltar(i) {
                self.sin_respuesta = self.sin_respuesta.wrapping_add(1);
                n.enviadas.extend(v.trama.informe(false, 0, 1));
            }
        }
        for cola in 0..4 {
            self.despachar(t, cola)?;
        }
        self.hay_lugar(n);
        Ok(atascada)
    }

    fn descartar(&mut self, cual: impl Fn(&Trama) -> bool) {
        for i in 0..self.vuelo.len() {
            if self.vuelo[i].as_ref().is_some_and(|v| cual(&v.trama))
                && let Some(v) = self.soltar(i)
            {
                self.por_informar.extend(v.trama.informe(false, 0, 0));
            }
        }
        for q in &mut self.espera {
            q.retain(|t| {
                let sale = cual(t);
                if sale {
                    self.por_informar.extend(t.informe(false, 0, 0));
                }
                !sale
            });
        }
    }

    /// Descarta todo lo pendiente (el chip se reinició).
    pub fn tirar(&mut self) {
        self.descartar(|_| true);
        self.llena = 0;
        self.densidad = None;
        self.factor = None;
    }

    /// Descarta lo que espera para una estación que se va. Lo que ya está en el
    /// chip termina solo.
    pub fn tirar_de(&mut self, estacion: u16) {
        for q in &mut self.espera {
            q.retain(|t| {
                let sale = t.estacion == Some(estacion);
                if sale {
                    self.por_informar.extend(t.informe(false, 0, 0));
                }
                !sale
            });
        }
    }

    pub fn informes(&mut self) -> Vec<Enviada> {
        core::mem::take(&mut self.por_informar)
    }

    pub fn quieto(&self) -> bool {
        self.espera.iter().all(VecDeque::is_empty) && self.vuelo.iter().all(Option::is_none)
    }
}
