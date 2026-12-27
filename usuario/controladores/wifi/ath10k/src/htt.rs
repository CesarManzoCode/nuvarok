//! El camino de datos (HTT) de ath10k: el anillo de recepción que llena el
//! firmware, el envío de tramas y los avisos que devuelve.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma};
use controlador::familias::wifi::{Tasa, Trama, recibida};
use qualcomm_wifi::le::{Armado, o16, o32, poner16, poner32};

use crate::fw::{HTT_10_1, HTT_10_4, HTT_TLV};

/// Tipos de mensaje del equipo.
const PEDIR_VERSION: u8 = 0x0;
const ENVIAR: u8 = 0x1;
const CONFIGURAR_ANILLO: u8 = 0x2;
const CONFIGURAR_AGREGACION: u8 = 0x5;
const BANCO_FRAGMENTOS: u8 = 0x6;
const ENVIAR_GESTION: u8 = 0x7;

/// Tipos de trama de un envío.
pub const TRAMA_NATIVA: u8 = 1;
pub const TRAMA_GESTION: u8 = 3;

const ANILLO: usize = 1024;
/// Buffers puestos a la vez: por debajo de la mitad del anillo.
const PUESTOS: usize = 511;
const BUFFERS: usize = 768;
const BUFFER: usize = 2048;
const POR_BLOQUE: usize = 64;
/// Envíos en curso.
const ENVIOS: usize = 256;
const CABECERA_ENVIO: usize = 32;
const DESCRIPTOR_EXTENDIDO: usize = 64;

/// Disposición del descriptor de recepción (en bytes, desde el inicio).
mod desc {
    pub const ATENCION: usize = 4;
    pub const FRAGMENTOS: usize = 8;
    pub const MPDU_INICIO: usize = 12;
    pub const MSDU_INICIO: usize = 24;
    pub const MSDU_FIN: usize = 40;
    pub const MSDU_FIN_INFO1: usize = 72;
    pub const MPDU_FIN: usize = 80;
    pub const PPDU_INICIO: usize = 84;
    pub const PPDU_FIN: usize = 124;
    pub const CABECERA: usize = 236;
    pub const CARGA: usize = 300;
}

const ATENCION_DESCIFRADO_MAL: u32 = 1 << 29;
const ATENCION_FCS_MAL: u32 = 1 << 30;
const ATENCION_MIC_MAL: u32 = 1 << 28;
const ATENCION_LARGO_MAL: u32 = 1 << 27 | 1 << 17;
const ATENCION_LISTO: u32 = 1 << 31;
const SIN_CIFRADO: u32 = 7;
const TKIP_WPA: u32 = 4;
const ULTIMO_MSDU: u32 = 1 << 15;
const RUIDO: i32 = -95;

struct Envio {
    marca: u32,
    ocupado: bool,
}

pub enum AvisoHtt {
    Version { mayor: u8, menor: u8 },
    /// (marca, se confirmó) de las tramas que pidieron aviso.
    Enviadas(Vec<(u32, bool)>),
    /// Créditos que el firmware da (o quita) al HTT, por USB y SDIO.
    Creditos(i32),
    Nada,
}

struct Anillo {
    direcciones: Coherente,
    /// Índice que publica el equipo y lee el firmware.
    indice: Coherente,
    bloques: Vec<Coherente>,
    en_ranura: Vec<u16>,
    libres: Vec<u16>,
    puestos: usize,
    leer: usize,
    poner: usize,
}

pub struct Htt {
    version: u32,
    /// Con descriptores de fragmentos en un banco (99x0, 9984 y 9888).
    continuos: bool,
    relleno_l3: bool,
    anillo: Anillo,
    datos: Coherente,
    cabeceras: Coherente,
    extendidos: Coherente,
    envios: Vec<Envio>,
    ultimo: usize,
    pub descartadas: u64,
}

impl Anillo {
    fn donde(&self, b: usize) -> Option<(&Coherente, usize)> {
        Some((self.bloques.get(b / POR_BLOQUE)?, (b % POR_BLOQUE) * BUFFER))
    }

    fn llenar(&mut self) {
        let mut algo = false;
        while self.puestos < PUESTOS {
            let Some(b) = self.libres.pop() else { break };
            let Some((bloque, d)) = self.donde(usize::from(b)) else { break };
            bloque.escribir(d + desc::ATENCION, 0u32);
            let bus = bloque.bus() as u32 + d as u32;
            self.direcciones.escribir(self.poner * 4, bus);
            if let Some(r) = self.en_ranura.get_mut(self.poner) {
                *r = b;
            }
            self.poner = (self.poner + 1) % ANILLO;
            self.puestos += 1;
            algo = true;
        }
        if algo {
            publicar();
            self.indice.escribir(0, self.poner as u32);
        }
    }

    /// El siguiente buffer en el orden del anillo.
    fn siguiente(&mut self) -> Option<u16> {
        if self.puestos == 0 {
            return None;
        }
        let b = *self.en_ranura.get(self.leer)?;
        self.leer = (self.leer + 1) % ANILLO;
        self.puestos -= 1;
        Some(b)
    }

    /// El buffer de una dirección de bus (indicaciones en orden).
    fn de_bus(&mut self, bus: u32) -> Option<u16> {
        for (n, bloque) in self.bloques.iter().enumerate() {
            let d = bus.wrapping_sub(bloque.bus() as u32) as usize;
            if d < POR_BLOQUE * BUFFER && d % BUFFER == 0 {
                self.puestos = self.puestos.saturating_sub(1);
                return u16::try_from(n * POR_BLOQUE + d / BUFFER).ok();
            }
        }
        None
    }

    /// Copia el buffer y lo deja libre.
    fn tomar(&mut self, b: u16) -> Option<Vec<u8>> {
        let (bloque, d) = self.donde(usize::from(b))?;
        recoger();
        let mut v = vec![0u8; BUFFER];
        bloque.copiar_de(d, &mut v);
        self.libres.push(b);
        Some(v)
    }
}

impl Htt {
    pub fn nuevo(dma: &Dma, version: u32, continuos: bool, relleno_l3: bool) -> Result<Htt, Fallo> {
        if !matches!(version, HTT_10_1 | HTT_TLV | HTT_10_4) {
            return Err(Fallo::no_soportado(&format!("la versión {} del camino de datos del firmware", version)));
        }
        let direcciones = dma.coherente(ANILLO * 4)?;
        let indice = dma.coherente(64)?;
        let mut bloques = Vec::new();
        for _ in 0..BUFFERS / POR_BLOQUE {
            bloques.push(dma.coherente(POR_BLOQUE * BUFFER)?);
        }
        let datos = dma.coherente(ENVIOS * BUFFER)?;
        let cabeceras = dma.coherente(ENVIOS * CABECERA_ENVIO)?;
        let extendidos = dma.coherente(ENVIOS * DESCRIPTOR_EXTENDIDO)?;
        let anillo = Anillo {
            direcciones,
            indice,
            bloques,
            en_ranura: vec![0; ANILLO],
            libres: (0..BUFFERS as u16).rev().collect(),
            puestos: 0,
            leer: 0,
            poner: 0,
        };
        let envios = (0..ENVIOS).map(|_| Envio { marca: 0, ocupado: false }).collect();
        Ok(Htt { version, continuos, relleno_l3, anillo, datos, cabeceras, extendidos, envios, ultimo: 0, descartadas: 0 })
    }

    pub fn llenar(&mut self) {
        self.anillo.llenar();
    }

    pub fn pedir_version(&self) -> Vec<u8> {
        vec![PEDIR_VERSION, 0, 0, 0]
    }

    /// El banco de descriptores de fragmentos, en los chips que lo usan.
    pub fn banco(&self) -> Option<Vec<u8>> {
        if !self.continuos {
            return None;
        }
        let mut a = Armado::default();
        a.u8(BANCO_FRAGMENTOS).u8(0).u8(1).u8(DESCRIPTOR_EXTENDIDO as u8);
        a.u32(self.extendidos.bus() as u32).ceros(12);
        a.u16(0).u16(ENVIOS as u16 - 1).ceros(12);
        // Sin estado de colas compartido.
        a.u32(0).u16(0).u16(0).u8(0).u8(0).u16(0);
        Some(a.0)
    }

    pub fn configurar_anillo(&mut self) -> Vec<u8> {
        self.anillo.llenar();
        let mut a = Armado::default();
        a.u8(CONFIGURAR_ANILLO).u8(1).u16(0);
        a.u32(self.anillo.indice.bus() as u32).u32(self.anillo.direcciones.bus() as u32);
        // Todo el descriptor y toda trama: propias, de grupo, de gestión,
        // de control, nulas y datos de la capa física.
        a.u16(ANILLO as u16).u16(BUFFER as u16).u16(0xffff).u16(self.anillo.poner as u16);
        for b in [
            desc::CABECERA,
            desc::CARGA,
            desc::PPDU_INICIO,
            desc::PPDU_FIN,
            desc::MPDU_INICIO,
            desc::MPDU_FIN,
            desc::MSDU_INICIO,
            desc::MSDU_FIN,
            desc::ATENCION,
            desc::FRAGMENTOS,
        ] {
            a.u16((b / 4) as u16);
        }
        a.0
    }

    pub fn configurar_agregacion(&self) -> Vec<u8> {
        vec![CONFIGURAR_AGREGACION, 64, 3]
    }

    pub fn hay_lugar(&self) -> bool {
        self.envios.iter().any(|e| !e.ocupado)
    }

    fn reservar(&mut self, marca: u32) -> Option<usize> {
        for i in 0..ENVIOS {
            let n = (self.ultimo + 1 + i) % ENVIOS;
            let e = self.envios.get_mut(n)?;
            if !e.ocupado {
                e.ocupado = true;
                e.marca = marca;
                self.ultimo = n;
                return Some(n);
            }
        }
        None
    }

    /// Deshace una reserva que no llegó a enviarse.
    pub fn soltar(&mut self, id: usize) {
        if let Some(e) = self.envios.get_mut(id) {
            e.ocupado = false;
        }
    }

    /// Prepara el envío de una trama. Devuelve el identificador, la cabecera
    /// (HTC incluido) y lo que se adelanta de la trama para clasificarla.
    #[allow(clippy::too_many_arguments)]
    pub fn enviar<'a>(&mut self, extremo: u8, trama: &'a [u8], vdev: u8, tid: u8, tipo: u8, cifrar: bool, marca: u32) -> Option<(usize, Vec<u8>, &'a [u8])> {
        if trama.len() > BUFFER {
            return None;
        }
        let id = self.reservar(marca)?;
        self.datos.copiar_a(id * BUFFER, trama);
        let bus = self.datos.bus() as u32 + (id * BUFFER) as u32;
        let adelanto = trama.len().min(52);
        let fragmentos = if tipo == TRAMA_GESTION {
            bus
        } else if self.continuos {
            let mut d = [0u8; DESCRIPTOR_EXTENDIDO];
            poner32(&mut d, 16, bus);
            poner16(&mut d, 20, trama.len() as u16);
            self.extendidos.copiar_a(id * DESCRIPTOR_EXTENDIDO, &d);
            self.extendidos.bus() as u32 + (id * DESCRIPTOR_EXTENDIDO) as u32
        } else {
            // La lista de fragmentos va tras la cabecera de este envío.
            let mut d = [0u8; 16];
            poner32(&mut d, 0, bus);
            poner32(&mut d, 4, trama.len() as u32);
            self.cabeceras.copiar_a(id * CABECERA_ENVIO + 16, &d);
            self.cabeceras.bus() as u32 + (id * CABECERA_ENVIO + 16) as u32
        };
        let mut a = Armado::default();
        // Cabecera HTC: extremo, banderas, largo y control.
        let largo = 1 + 15 + adelanto;
        a.u8(extremo).u8(0).u16(largo as u16).u32(0);
        let mut banderas0 = 1 | tipo << 5;
        if !cifrar {
            banderas0 |= 1 << 2;
        }
        // vdev, TID y «confirmación aplazada».
        let banderas1 = u16::from(vdev & 0x3f) | u16::from(tid & 0x1f) << 6 | 1 << 11;
        a.u8(ENVIAR).u8(banderas0).u16(banderas1).u16(trama.len() as u16).u16(id as u16);
        a.u32(fragmentos);
        // Par sin indicar y frecuencia del canal actual.
        a.u32(0xffff);
        publicar();
        Some((id, a.0, trama.get(..adelanto)?))
    }

    /// La trama de gestión por su propio mensaje (firmware 10.x de versión 2).
    pub fn enviar_gestion(&mut self, trama: &[u8], vdev: u8, marca: u32) -> Option<(usize, Vec<u8>)> {
        if trama.len() > BUFFER {
            return None;
        }
        let id = self.reservar(marca)?;
        self.datos.copiar_a(id * BUFFER, trama);
        let mut a = Armado::default();
        a.u8(ENVIAR_GESTION).ceros(3);
        a.u32(self.datos.bus() as u32 + (id * BUFFER) as u32).u32(id as u32).u32(trama.len() as u32).u32(u32::from(vdev));
        a.fijo(trama, 32).u32(0);
        publicar();
        Some((id, a.0))
    }

    fn completar(&mut self, id: usize, bien: bool, v: &mut Vec<(u32, bool)>) {
        let Some(e) = self.envios.get_mut(id) else { return };
        if !e.ocupado {
            return;
        }
        e.ocupado = false;
        if e.marca != 0 {
            v.push((e.marca, bien));
        }
    }

    /// Atiende un mensaje del firmware; las tramas recibidas van a `tramas`.
    pub fn recibir(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) -> AvisoHtt {
        let Some(&tipo) = m.first() else { return AvisoHtt::Nada };
        let gestion_enviada = if self.version == HTT_10_1 { 0x13 } else { 0xe };
        match tipo {
            0x0 => AvisoHtt::Version { mayor: m.get(2).copied().unwrap_or(0), menor: m.get(1).copied().unwrap_or(0) },
            0x1 => {
                self.indicacion(m, mhz, tramas);
                AvisoHtt::Nada
            }
            0x7 => {
                let estado = m.get(1).copied().unwrap_or(0) & 7;
                let n = usize::from(m.get(2).copied().unwrap_or(0));
                let mut v = Vec::new();
                for i in 0..n {
                    if m.len() < 6 + 2 * i {
                        break;
                    }
                    self.completar(usize::from(o16(m, 4 + 2 * i)), estado == 0, &mut v);
                }
                AvisoHtt::Enviadas(v)
            }
            // Trozos de una trama fragmentada: una sola agrupación.
            0xa => {
                self.agrupacion(mhz, tramas);
                self.anillo.llenar();
                AvisoHtt::Nada
            }
            t if t == gestion_enviada => {
                let mut v = Vec::new();
                self.completar(o32(m, 4) as usize, o32(m, 8) == 0, &mut v);
                AvisoHtt::Enviadas(v)
            }
            0x12 if self.version == HTT_TLV => {
                self.en_orden(m, mhz, tramas);
                AvisoHtt::Nada
            }
            _ => AvisoHtt::Nada,
        }
    }

    fn indicacion(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) {
        let info1 = o32(m, 4);
        let rangos = (info1 >> 24) as usize;
        let descriptores = usize::from(o16(m, 44));
        let inicio = 48 + descriptores.next_multiple_of(4);
        let mut total = 0usize;
        for i in 0..rangos {
            total += usize::from(m.get(inicio + 4 * i).copied().unwrap_or(0));
        }
        for _ in 0..total.min(PUESTOS) {
            if !self.agrupacion(mhz, tramas) {
                break;
            }
        }
        self.anillo.llenar();
    }

    /// Un MSDU con los buffers que encadene.
    fn msdu(&mut self, primero: u16) -> Option<(Vec<u8>, Vec<u8>)> {
        let b = self.anillo.tomar(primero)?;
        let descriptor = b.get(..desc::CARGA)?.to_vec();
        if o32(&descriptor, desc::ATENCION) & ATENCION_LISTO == 0 {
            return None;
        }
        let mut largo = (o32(&descriptor, desc::MSDU_INICIO) & 0x3fff) as usize;
        if o32(&descriptor, desc::ATENCION) & ATENCION_LARGO_MAL != 0 {
            largo = 0;
        }
        let relleno = if self.relleno_l3 { ((o32(&descriptor, desc::MSDU_FIN_INFO1) >> 10) & 7) as usize } else { 0 };
        let desde = desc::CARGA + relleno;
        let aqui = largo.min(BUFFER.saturating_sub(desde));
        let mut carga = b.get(desde..desde + aqui)?.to_vec();
        let mut queda = largo - aqui;
        for _ in 0..descriptor.get(desc::FRAGMENTOS + 2).copied().unwrap_or(0) {
            let b = self.anillo.siguiente()?;
            let trozo = self.anillo.tomar(b)?;
            let n = queda.min(BUFFER);
            carga.extend_from_slice(trozo.get(..n)?);
            queda -= n;
        }
        Some((descriptor, carga))
    }

    /// Los MSDU de un MPDU, en el orden del anillo.
    fn agrupacion(&mut self, mhz: u16, tramas: &mut Vec<Trama>) -> bool {
        let mut grupo = Vec::new();
        loop {
            let Some(b) = self.anillo.siguiente() else { break };
            let Some(m) = self.msdu(b) else {
                self.descartadas += 1;
                return false;
            };
            let ultimo = o32(&m.0, desc::MSDU_FIN + 16) & ULTIMO_MSDU != 0;
            grupo.push(m);
            if ultimo || grupo.len() > 64 {
                break;
            }
        }
        let algo = !grupo.is_empty();
        self.entregar(grupo, mhz, tramas);
        algo
    }

    fn en_orden(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) {
        let n = usize::from(o16(m, 6)).min(PUESTOS);
        let mut grupo = Vec::new();
        for i in 0..n {
            let d = 8 + 8 * i;
            if m.len() < d + 8 {
                break;
            }
            let Some(b) = self.anillo.de_bus(o32(m, d)) else {
                self.descartadas += 1;
                continue;
            };
            let Some(x) = self.msdu(b) else {
                self.descartadas += 1;
                grupo.clear();
                continue;
            };
            let ultimo = o32(&x.0, desc::MSDU_FIN + 16) & ULTIMO_MSDU != 0;
            grupo.push(x);
            if ultimo {
                self.entregar(core::mem::take(&mut grupo), mhz, tramas);
            }
        }
        self.entregar(grupo, mhz, tramas);
        self.anillo.llenar();
    }

    fn entregar(&mut self, grupo: Vec<(Vec<u8>, Vec<u8>)>, mhz: u16, tramas: &mut Vec<Trama>) {
        let Some(primero) = grupo.first() else { return };
        // La cabecera original, el estado y la señal vienen con el primero.
        let cabecera = primero.0.get(desc::CABECERA..desc::CARGA).unwrap_or_default().to_vec();
        let atencion = o32(&primero.0, desc::ATENCION);
        let cifrado = o32(&primero.0, desc::MPDU_INICIO) >> 28;
        let comun = senales(&primero.0, mhz);
        let n = grupo.len();
        for (i, (descriptor, carga)) in grupo.into_iter().enumerate() {
            let formato = (o32(&descriptor, desc::MSDU_INICIO + 8) >> 8) & 3;
            let mut marcas = 0;
            let ultimo_atencion = o32(&descriptor, desc::ATENCION);
            if (atencion | ultimo_atencion) & (ATENCION_FCS_MAL | ATENCION_DESCIFRADO_MAL | ATENCION_LARGO_MAL) != 0 {
                self.descartadas += 1;
                continue;
            }
            if cifrado != SIN_CIFRADO {
                marcas |= recibida::DESCIFRADA;
            }
            let datos = match formato {
                1 => {
                    if cifrado != SIN_CIFRADO {
                        marcas |= recibida::SIN_CABECERA | recibida::SIN_FINAL;
                    }
                    reconstruir(&cabecera, &carga)
                }
                // Sin quitar nada: trae todavía el FCS.
                0 => carga.len().checked_sub(4).map(|l| carga[..l].to_vec()),
                _ => None,
            };
            let Some(datos) = datos else {
                self.descartadas += 1;
                continue;
            };
            if cifrado == TKIP_WPA {
                marcas |= if (atencion | ultimo_atencion) & ATENCION_MIC_MAL != 0 { recibida::MICHAEL_MAL } else { recibida::MICHAEL_BIEN };
            }
            if i + 1 < n {
                marcas |= recibida::PARTE_AMSDU;
            }
            tramas.push(Trama { datos, marcas, ..comun.clone() });
        }
    }
}

/// Lo que dice el descriptor de la radio.
fn senales(d: &[u8], mhz: u16) -> Trama {
    let dbm = |v: u8| (RUIDO + i32::from(v)).clamp(-128, 0) as i8;
    let mut antenas = [0i8; 4];
    for (i, a) in antenas.iter_mut().enumerate() {
        match d.get(desc::PPDU_INICIO + 4 * i) {
            Some(&v) if v != 0x80 => *a = dbm(v),
            _ => {}
        }
    }
    Trama {
        mhz,
        senal: d.get(desc::PPDU_INICIO + 16).map_or(0, |&v| dbm(v)),
        senal_antena: antenas,
        ruido: RUIDO as i8,
        tasa: None::<Tasa>,
        tsf: u64::from(o32(d, desc::PPDU_FIN + 64)),
        ..Trama::default()
    }
}

/// Rehace la trama 802.11 a partir de la cabecera original y del MSDU en
/// «native wifi» (cabecera sin QoS con las direcciones de ese MSDU).
fn reconstruir(original: &[u8], nativa: &[u8]) -> Option<Vec<u8>> {
    let fc0 = *original.first()?;
    let fc1 = *original.get(1)?;
    let cuatro = fc1 & 3 == 3;
    let qos = fc0 & 0x8c == 0x88;
    let largo = 24 + if cuatro { 6 } else { 0 } + if qos { 2 } else { 0 } + if qos && fc1 & 0x80 != 0 { 4 } else { 0 };
    let mut t = original.get(..largo)?.to_vec();
    let n_fc1 = *nativa.get(1)?;
    let n_largo = if n_fc1 & 3 == 3 { 30 } else { 24 };
    if nativa.len() < n_largo {
        return None;
    }
    // Dónde van el destino y el origen según el sentido.
    let destino = if n_fc1 & 1 != 0 { 16 } else { 4 };
    let origen = match n_fc1 & 3 {
        3 => 24,
        2 => 16,
        _ => 10,
    };
    for d in [destino, origen] {
        t.get_mut(d..d + 6)?.copy_from_slice(nativa.get(d..d + 6)?);
    }
    if qos {
        // Ya no es parte de un A-MSDU.
        let q = if cuatro { 30 } else { 24 };
        *t.get_mut(q)? &= !0x80;
    }
    t.extend_from_slice(nativa.get(n_largo..)?);
    Some(t)
}
