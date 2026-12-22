//! El paquete NTP de 48 bytes (RFC 5905, 7.3), sus marcas de tiempo y las
//! comprobaciones que una respuesta tiene que pasar.

/// El puerto de NTP.
pub const PUERTO: u16 = 123;
/// Bytes de un paquete sin extensiones ni autenticador.
pub const LARGO: usize = 48;
/// Segundos entre 1900-01-01 (la época de NTP) y 1970-01-01.
const EPOCA_1970: u64 = 2_208_988_800;
const NS: i128 = 1_000_000_000;

pub const MODO_CLIENTE: u8 = 3;
pub const MODO_SERVIDOR: u8 = 4;
/// `li`: sin aviso, segundo que se agrega, segundo que se quita, sin sincronizar.
pub const LI_NINGUNO: u8 = 0;
pub const LI_AGREGAR: u8 = 1;
pub const LI_QUITAR: u8 = 2;
pub const LI_SIN_SINCRONIZAR: u8 = 3;
/// Distancia a la raíz a partir de la cual un servidor no sirve (MAXDIST).
pub const MAX_DISTANCIA_NS: i64 = 1_500_000_000;

/// Los campos de un paquete. Las marcas de tiempo son 32.32 desde 1900.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paquete {
    pub li: u8,
    pub version: u8,
    pub modo: u8,
    pub estrato: u8,
    pub sondeo: i8,
    pub precision: i8,
    /// 16.16 en segundos.
    pub retardo_raiz: u32,
    pub dispersion_raiz: u32,
    /// Identificador de la referencia; con estrato 0, el código de Kiss-o'-Death.
    pub referencia_id: [u8; 4],
    pub referencia: u64,
    pub origen: u64,
    pub recepcion: u64,
    pub transmision: u64,
}

impl Paquete {
    pub fn a_bytes(&self) -> [u8; LARGO] {
        let mut b = [0u8; LARGO];
        b[0] = ((self.li & 3) << 6) | ((self.version & 7) << 3) | (self.modo & 7);
        b[1] = self.estrato;
        b[2] = self.sondeo as u8;
        b[3] = self.precision as u8;
        b[4..8].copy_from_slice(&self.retardo_raiz.to_be_bytes());
        b[8..12].copy_from_slice(&self.dispersion_raiz.to_be_bytes());
        b[12..16].copy_from_slice(&self.referencia_id);
        b[16..24].copy_from_slice(&self.referencia.to_be_bytes());
        b[24..32].copy_from_slice(&self.origen.to_be_bytes());
        b[32..40].copy_from_slice(&self.recepcion.to_be_bytes());
        b[40..48].copy_from_slice(&self.transmision.to_be_bytes());
        b
    }

    /// `None` si faltan bytes. Lo que siga a los 48 (extensiones) se ignora.
    pub fn leer(b: &[u8]) -> Option<Paquete> {
        let b: &[u8; LARGO] = b.get(..LARGO)?.try_into().ok()?;
        let u32_en = |k: usize| u32::from_be_bytes([b[k], b[k + 1], b[k + 2], b[k + 3]]);
        let u64_en = |k: usize| (u64::from(u32_en(k)) << 32) | u64::from(u32_en(k + 4));
        Some(Paquete {
            li: b[0] >> 6,
            version: (b[0] >> 3) & 7,
            modo: b[0] & 7,
            estrato: b[1],
            sondeo: b[2] as i8,
            precision: b[3] as i8,
            retardo_raiz: u32_en(4),
            dispersion_raiz: u32_en(8),
            referencia_id: [b[12], b[13], b[14], b[15]],
            referencia: u64_en(16),
            origen: u64_en(24),
            recepcion: u64_en(32),
            transmision: u64_en(40),
        })
    }
}

/// La consulta: versión 4, modo cliente y nada más que `marca`, un número al
/// azar, en la marca de transmisión: el servidor la devuelve como origen. No se
/// envía la hora propia, que no hace falta y delata la máquina.
pub fn consulta(marca: u64) -> [u8; LARGO] {
    Paquete { version: 4, modo: MODO_CLIENTE, transmision: marca, ..Paquete::default() }.a_bytes()
}

/// Nanosegundos desde 1970 como marca NTP (se corta a la era).
pub fn marca_desde_ns(ns: i64) -> u64 {
    let total = i128::from(ns) + i128::from(EPOCA_1970) * NS;
    let segundos = total.div_euclid(NS) as u64;
    let fraccion = ((total.rem_euclid(NS) as u64) << 32) / 1_000_000_000;
    (segundos << 32) | fraccion
}

/// `a − b` en nanosegundos. Vale a través del cambio de era mientras las dos
/// marcas disten menos de 68 años.
pub fn diferencia_ns(a: u64, b: u64) -> i64 {
    ((i128::from(a.wrapping_sub(b) as i64) * NS) >> 32) as i64
}

/// Un valor 16.16 de segundos en nanosegundos.
pub fn corto_a_ns(valor: u32) -> i64 {
    ((u64::from(valor) * 1_000_000_000) >> 16) as i64
}

/// Nanosegundos como valor 16.16 de segundos.
pub fn ns_a_corto(ns: i64) -> u32 {
    ((i128::from(ns.max(0)) << 16) / NS).min(i128::from(u32::MAX)) as u32
}

/// Por qué no se usa una respuesta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rechazo {
    /// No es una respuesta de servidor de NTP 3 o 4.
    Formato,
    /// El origen no es la marca que se envió: es de otra consulta o falsa.
    Origen,
    /// Estrato 0: el servidor pide que no se le consulte así (con su código).
    Kod([u8; 4]),
    /// El servidor no está sincronizado.
    SinSincronizar,
    /// Su distancia a la raíz es demasiado grande para fiarse.
    Lejano,
}

/// Comprueba una respuesta a la consulta que llevaba `marca`. El origen se mira
/// antes que nada: lo que no lo trae no puede pedir ni siquiera un KoD.
pub fn validar(p: &Paquete, marca: u64) -> Result<(), Rechazo> {
    if p.modo != MODO_SERVIDOR || !(3..=4).contains(&p.version) {
        return Err(Rechazo::Formato);
    }
    if p.origen != marca {
        return Err(Rechazo::Origen);
    }
    if p.estrato == 0 {
        return Err(Rechazo::Kod(p.referencia_id));
    }
    if p.li == LI_SIN_SINCRONIZAR || p.estrato >= 16 || p.transmision == 0 || p.recepcion == 0 {
        return Err(Rechazo::SinSincronizar);
    }
    if corto_a_ns(p.retardo_raiz) / 2 + corto_a_ns(p.dispersion_raiz) >= MAX_DISTANCIA_NS {
        return Err(Rechazo::Lejano);
    }
    Ok(())
}
