//! Los formatos de LE Audio: registros PAC (PACS 1.0.2), extremos de audio y
//! sus operaciones (ASCS 1.0.1), los ajustes de BAP 1.0.2, la estructura BASE
//! de una difusión y la clave de un conjunto coordinado (CSIS 1.0).

use alloc::vec::Vec;

use cripto::cmac::cmac;

/// LC3 (Coding Format de los números asignados) sin nada de fabricante.
pub const CODEC_LC3: [u8; 5] = [0x06, 0, 0, 0, 0];
/// Contextos de audio.
pub mod contexto {
    pub const SIN_DECIR: u16 = 0x0001;
    pub const CONVERSACION: u16 = 0x0002;
    pub const MEDIOS: u16 = 0x0004;
}
/// Lugares de audio.
pub const IZQUIERDA: u32 = 0x0000_0001;
pub const DERECHA: u32 = 0x0000_0002;
/// El retardo de presentación de todos los ajustes de BAP.
pub const RETARDO_US: u32 = 40_000;

/// Estados de un extremo (ASE).
pub mod estado {
    pub const LIBRE: u8 = 0;
    pub const CODEC: u8 = 1;
    pub const QOS: u8 = 2;
    pub const HABILITANDO: u8 = 3;
}

/// Operaciones del punto de control de ASCS.
pub mod operacion {
    pub const CODEC: u8 = 0x01;
    pub const QOS: u8 = 0x02;
    pub const HABILITAR: u8 = 0x03;
    pub const LISTO_PARA_RECIBIR: u8 = 0x04;
    pub const SOLTAR: u8 = 0x08;
}

pub fn nombre_de_operacion(op: u8) -> &'static str {
    match op {
        operacion::CODEC => "configurar el códec",
        operacion::QOS => "configurar la calidad",
        operacion::HABILITAR => "habilitar",
        operacion::LISTO_PARA_RECIBIR => "empezar a recibir",
        operacion::SOLTAR => "soltar",
        _ => "operación",
    }
}

/// Recorre estructuras largo-tipo-valor.
pub fn ltv(datos: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut resto = datos;
    core::iter::from_fn(move || {
        let (&largo, cola) = resto.split_first()?;
        let (campo, sigue) = cola.split_at_checked(usize::from(largo))?;
        resto = sigue;
        let (&tipo, valor) = campo.split_first()?;
        Some((tipo, valor))
    })
}

pub fn poner_ltv(v: &mut Vec<u8>, tipo: u8, valor: &[u8]) {
    v.push(valor.len() as u8 + 1);
    v.push(tipo);
    v.extend_from_slice(valor);
}

fn le16(b: &[u8]) -> u16 {
    b.first_chunk::<2>().map_or(0, |b| u16::from_le_bytes(*b))
}

pub fn le24(b: &[u8]) -> u32 {
    b.first_chunk::<3>().map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], 0]))
}

pub fn le32(b: &[u8]) -> u32 {
    b.first_chunk::<4>().map_or(0, |b| u32::from_le_bytes(*b))
}

/// Lo que un registro PAC dice que se admite con LC3.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capacidad {
    /// Bit 2: 16 kHz; 4: 24; 5: 32; 7: 48.
    frecuencias: u16,
    /// Bit 1: tramas de 10 ms.
    duraciones: u8,
    /// Bit 0: un canal; 1: dos.
    canales: u8,
    octetos: (u16, u16),
}

/// Los registros LC3 de una característica PAC.
pub fn leer_pac(datos: &[u8]) -> Vec<Capacidad> {
    let mut v = Vec::new();
    let Some((&n, mut resto)) = datos.split_first() else { return v };
    for _ in 0..n {
        let Some((codec, cola)) = resto.split_at_checked(5) else { break };
        let Some((&largo, cola)) = cola.split_first() else { break };
        let Some((caps, cola)) = cola.split_at_checked(usize::from(largo)) else { break };
        let Some((&metadatos, cola)) = cola.split_first() else { break };
        resto = cola.get(usize::from(metadatos)..).unwrap_or(&[]);
        if codec != CODEC_LC3 {
            continue;
        }
        let mut c = Capacidad { canales: 1, ..Capacidad::default() };
        for (tipo, valor) in ltv(caps) {
            match tipo {
                1 => c.frecuencias = le16(valor),
                2 => c.duraciones = valor.first().copied().unwrap_or(0),
                3 => c.canales = valor.first().copied().unwrap_or(1),
                4 if valor.len() >= 4 => c.octetos = (le16(valor), le16(&valor[2..])),
                _ => {}
            }
        }
        v.push(c);
    }
    v
}

/// Un ajuste de códec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ajuste {
    pub frecuencia: u32,
    /// Por canal y trama.
    pub octetos: u16,
}

/// Los de BAP con tramas de 10 ms, del mejor al más modesto: ajuste, valor de
/// frecuencia en la configuración y bit en las capacidades.
const AJUSTES: [(u32, u16, u8, u8); 5] =
    [(48_000, 120, 0x08, 7), (48_000, 100, 0x08, 7), (32_000, 80, 0x06, 5), (24_000, 60, 0x05, 4), (16_000, 40, 0x03, 2)];

fn codigo_de_frecuencia(f: u32) -> u8 {
    AJUSTES.iter().find(|a| a.0 == f).map_or(0x08, |a| a.2)
}

/// Cuántos canales por extremo admite con ese ajuste, si lo admite.
fn admite(caps: &[Capacidad], a: &(u32, u16, u8, u8)) -> Option<u8> {
    let &(_, octetos, _, bit) = a;
    let c = caps.iter().find(|c| {
        c.frecuencias & (1 << bit) != 0 && c.duraciones & 0x02 != 0 && c.octetos.0 <= octetos && octetos <= c.octetos.1
    })?;
    Some(if c.canales & 0x02 != 0 { 2 } else { 1 })
}

/// El mejor ajuste que admiten todos, sin pasar de `tope` hercios, y cuántos
/// canales por extremo.
pub fn elegir(todos: &[&[Capacidad]], tope: u32) -> Option<(Ajuste, u8)> {
    AJUSTES.iter().filter(|a| a.0 <= tope).find_map(|a| {
        let canales = todos.iter().map(|caps| admite(caps, a)).try_fold(2u8, |m, c| c.map(|c| m.min(c)))?;
        (!todos.is_empty()).then_some((Ajuste { frecuencia: a.0, octetos: a.1 }, canales))
    })
}

/// La configuración de códec (LTV) de un extremo o de un BIS.
pub fn configuracion(a: Ajuste, lugar: u32) -> Vec<u8> {
    let mut v = Vec::new();
    poner_ltv(&mut v, 1, &[codigo_de_frecuencia(a.frecuencia)]);
    poner_ltv(&mut v, 2, &[1]);
    if lugar != 0 {
        poner_ltv(&mut v, 3, &lugar.to_le_bytes());
    }
    poner_ltv(&mut v, 4, &a.octetos.to_le_bytes());
    v
}

/// Lo que dice una configuración de códec.
#[derive(Clone, Copy, Debug, Default)]
pub struct Configurado {
    pub frecuencia: u32,
    pub diez_ms: bool,
    pub octetos: u16,
    pub lugar: u32,
    /// Tramas por canal en cada SDU.
    pub bloques: u8,
}

impl Configurado {
    /// Suma lo que diga `datos` (lo de un BIS pisa lo de su grupo).
    pub fn leer(&mut self, datos: &[u8]) {
        for (tipo, valor) in ltv(datos) {
            match tipo {
                1 => {
                    let c = valor.first().copied().unwrap_or(0);
                    self.frecuencia = AJUSTES.iter().find(|a| a.2 == c).map_or(0, |a| a.0);
                }
                2 => self.diez_ms = valor.first() == Some(&1),
                3 => self.lugar = le32(valor),
                4 => self.octetos = le16(valor),
                5 => self.bloques = valor.first().copied().unwrap_or(1),
                _ => {}
            }
        }
    }

    pub fn canales(&self) -> usize {
        (self.lugar.count_ones() as usize).max(1)
    }
}

/// Cómo se piden los enlaces: los ajustes de calidad de BAP.
#[derive(Clone, Copy, Debug)]
pub struct Calidad {
    pub reenvios: u8,
    pub latencia_ms: u16,
}

/// Baja latencia (`_1`, para conversar) o alta fiabilidad (`_2`, para oír).
pub fn calidad(a: Ajuste, conversando: bool) -> Calidad {
    let alta = a.frecuencia == 48_000;
    if conversando {
        Calidad { reenvios: if alta { 5 } else { 2 }, latencia_ms: if alta { 20 } else { 10 } }
    } else {
        Calidad { reenvios: 13, latencia_ms: if a.octetos >= 120 { 100 } else { 95 } }
    }
}

/// Las mismas para una difusión (tabla 6.4, alta fiabilidad).
pub fn calidad_de_difusion(a: Ajuste) -> Calidad {
    Calidad { reenvios: 4, latencia_ms: if a.frecuencia == 48_000 { 65 } else { 60 } }
}

/// El valor de una característica de extremo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ase {
    pub id: u8,
    pub estado: u8,
    /// Con el códec configurado, lo que prefiere el otro.
    pub preferencias: Option<Preferencias>,
}

#[derive(Clone, Copy, Debug)]
pub struct Preferencias {
    pub con_tramas: bool,
    pub phy: u8,
    pub latencia_maxima: u16,
    pub retardo: (u32, u32),
}

pub fn leer_ase(datos: &[u8]) -> Option<Ase> {
    let (&id, &estado) = (datos.first()?, datos.get(1)?);
    let preferencias = (estado == estado::CODEC)
        .then(|| datos.get(2..17))
        .flatten()
        .map(|p| Preferencias {
            con_tramas: p[0] == 1,
            phy: p[1],
            latencia_maxima: le16(&p[3..]),
            retardo: (le24(&p[5..]), le24(&p[8..])),
        });
    Some(Ase { id, estado, preferencias })
}

/// El metadato con los contextos de un flujo.
pub fn metadatos(contextos: u16) -> Vec<u8> {
    let mut v = Vec::new();
    poner_ltv(&mut v, 2, &contextos.to_le_bytes());
    v
}

fn s1(m: &[u8]) -> Option<[u8; 16]> {
    cmac(&[0; 16], &[m]).ok()
}

/// Descifra la clave de un conjunto (`sdf` de CSIS) con la clave del vínculo.
/// Todo en el orden del aire.
pub fn descifrar_sirk(ltk: &[u8; 16], cifrada: &[u8; 16]) -> Option<[u8; 16]> {
    let mut k = *ltk;
    k.reverse();
    let t = cmac(&s1(b"SIRKenc")?, &[&k]).ok()?;
    let mascara = cmac(&t, &[b"csis"]).ok()?;
    let mut sirk = *cifrada;
    sirk.reverse();
    for (b, m) in sirk.iter_mut().zip(mascara) {
        *b ^= m;
    }
    sirk.reverse();
    Some(sirk)
}

/// Un canal de una difusión.
#[derive(Clone, Copy, Debug)]
pub struct Bis {
    pub indice: u8,
    pub config: Configurado,
}

fn tomar<'a>(resto: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = resto.split_at_checked(n)?;
    *resto = b;
    Some(a)
}

/// La estructura BASE: el retardo y los BIS de cada subgrupo que usa LC3.
pub fn leer_base(datos: &[u8]) -> Option<(u32, Vec<Vec<Bis>>)> {
    let retardo = le24(datos.get(..3)?);
    let grupos = *datos.get(3)?;
    let mut resto = datos.get(4..)?;
    let mut v = Vec::new();
    for _ in 0..grupos {
        let n = *tomar(&mut resto, 1)?.first()?;
        let codec = tomar(&mut resto, 5)?;
        let largo = *tomar(&mut resto, 1)?.first()?;
        let mut comun = Configurado { bloques: 1, ..Configurado::default() };
        comun.leer(tomar(&mut resto, usize::from(largo))?);
        let metadatos = *tomar(&mut resto, 1)?.first()?;
        tomar(&mut resto, usize::from(metadatos))?;
        let mut bis = Vec::new();
        for _ in 0..n {
            let indice = *tomar(&mut resto, 1)?.first()?;
            let largo = *tomar(&mut resto, 1)?.first()?;
            let mut config = comun;
            config.leer(tomar(&mut resto, usize::from(largo))?);
            bis.push(Bis { indice, config });
        }
        if codec == CODEC_LC3 {
            v.push(bis);
        }
    }
    Some((retardo, v))
}

/// La BASE de una difusión estéreo: un subgrupo con dos BIS.
pub fn armar_base(a: Ajuste) -> Vec<u8> {
    let [r0, r1, r2, _] = RETARDO_US.to_le_bytes();
    // Retardo, un subgrupo, dos BIS.
    let mut v = Vec::from([r0, r1, r2, 1, 2]);
    v.extend_from_slice(&CODEC_LC3);
    let comun = configuracion(a, 0);
    v.push(comun.len() as u8);
    v.extend(comun);
    let m = metadatos(contexto::MEDIOS);
    v.push(m.len() as u8);
    v.extend(m);
    for (indice, lugar) in [(1, IZQUIERDA), (2, DERECHA)] {
        let mut propio = Vec::new();
        poner_ltv(&mut propio, 3, &lugar.to_le_bytes());
        v.push(indice);
        v.push(propio.len() as u8);
        v.extend(propio);
    }
    v
}

/// Los datos de anuncio «Service Data - 16-bit UUID» de un servicio.
pub fn datos_de_servicio(v: &mut Vec<u8>, servicio: u16, datos: &[u8]) {
    let mut c = Vec::from(servicio.to_le_bytes());
    c.extend_from_slice(datos);
    poner_ltv(v, 0x16, &c);
}
