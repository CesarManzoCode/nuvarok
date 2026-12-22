//! Conversión de muestras entre el formato de un cliente y el del aparato:
//! bits, canales, frecuencia y volumen. Por dentro las muestras son enteros de
//! 32 bits a escala completa.
//!
//! La frecuencia se convierte con un filtro pasabajos (seno cardinal con
//! ventana de Blackman-Harris) repartido en fases, con la posición llevada como
//! fracción exacta de las dos frecuencias para que no se desvíe.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use sonido::FormatoPcm;

/// Fases del filtro entre dos muestras de entrada (entre fases se interpola).
const FASES: usize = 128;
/// Muestras de entrada a cada lado del punto, sin bajar de frecuencia.
const MITAD_BASE: usize = 16;
const MITAD_MAXIMA: usize = 128;
/// Parte de la banda útil que deja pasar el filtro.
const CORTE: f64 = 0.92;

/// Posiciones de altavoz, en el orden en que un cliente intercala sus canales.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Posicion {
    FrenteIzq,
    FrenteDer,
    Centro,
    Grave,
    AtrasIzq,
    AtrasDer,
    LadoIzq,
    LadoDer,
}

fn orden_cliente(canales: usize) -> &'static [Posicion] {
    use Posicion::*;
    match canales {
        1 => &[Centro],
        2 => &[FrenteIzq, FrenteDer],
        3 => &[FrenteIzq, FrenteDer, Centro],
        4 => &[FrenteIzq, FrenteDer, AtrasIzq, AtrasDer],
        5 => &[FrenteIzq, FrenteDer, Centro, AtrasIzq, AtrasDer],
        6 => &[FrenteIzq, FrenteDer, Centro, Grave, AtrasIzq, AtrasDer],
        7 => &[FrenteIzq, FrenteDer, Centro, Grave, AtrasIzq, AtrasDer, Centro],
        _ => &[FrenteIzq, FrenteDer, Centro, Grave, AtrasIzq, AtrasDer, LadoIzq, LadoDer],
    }
}

/// El orden de las ranuras de HDMI/DP (CEA-861) para 6 y 8 canales pone el
/// grave antes que el centro; lo demás va como el cliente.
fn orden_aparato(canales: usize, hdmi: bool) -> &'static [Posicion] {
    use Posicion::*;
    match (canales, hdmi) {
        (6, true) => &[FrenteIzq, FrenteDer, Grave, Centro, AtrasIzq, AtrasDer],
        (8, true) => &[FrenteIzq, FrenteDer, Grave, Centro, AtrasIzq, AtrasDer, LadoIzq, LadoDer],
        _ => orden_cliente(canales),
    }
}

/// Coeficientes en 1/16384: cuánto de cada canal de entrada va a cada salida.
fn matriz(entrada: usize, salida: usize, hdmi: bool) -> Vec<i32> {
    const UNO: i32 = 16384;
    const MENOS3DB: i32 = 11585;
    let de = orden_cliente(entrada);
    let a = orden_aparato(salida, hdmi);
    let mut m = vec![0i32; entrada * salida];
    let mut poner = |o: usize, i: usize, v: i32| {
        if o < salida {
            m[o * entrada + i] += v;
        }
    };
    for (i, p) in de.iter().enumerate() {
        use Posicion::*;
        let buscar = |q: Posicion| a.iter().position(|&x| x == q);
        if entrada == 1 && salida > 1 {
            // Mono suena igual por las dos del frente.
            poner(0, i, UNO);
            poner(1, i, UNO);
            continue;
        }
        if let Some(o) = buscar(*p) {
            poner(o, i, UNO);
            continue;
        }
        if salida == 1 {
            let v = match p {
                FrenteIzq | FrenteDer => UNO / 2,
                Grave => 0,
                _ => MENOS3DB / 2,
            };
            poner(0, i, v);
            continue;
        }
        let (izq, der) = (buscar(FrenteIzq), buscar(FrenteDer));
        match p {
            Centro => {
                if let Some(o) = izq {
                    poner(o, i, MENOS3DB);
                }
                if let Some(o) = der {
                    poner(o, i, MENOS3DB);
                }
            }
            LadoIzq => match buscar(AtrasIzq) {
                Some(o) => poner(o, i, UNO),
                None => izq.into_iter().for_each(|o| poner(o, i, MENOS3DB)),
            },
            LadoDer => match buscar(AtrasDer) {
                Some(o) => poner(o, i, UNO),
                None => der.into_iter().for_each(|o| poner(o, i, MENOS3DB)),
            },
            AtrasIzq | FrenteIzq => izq.into_iter().for_each(|o| poner(o, i, MENOS3DB)),
            AtrasDer | FrenteDer => der.into_iter().for_each(|o| poner(o, i, MENOS3DB)),
            Grave => {}
        }
    }
    m
}

/// Ganancia en 1/65536 de un volumen de 0 a 100: medio decibel por paso, 100
/// no atenúa y 0 calla.
pub fn ganancia(volumen: u32) -> i64 {
    if volumen == 0 {
        return 0;
    }
    // 10^(-0,5/20) en 1/2^32.
    const PASO: u64 = 4_054_710_589;
    let mut g: u64 = 1 << 32;
    for _ in volumen.min(100)..100 {
        g = ((u128::from(g) * u128::from(PASO)) >> 32) as u64;
    }
    (g >> 16) as i64
}

pub fn saturar(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Agrega a `destino` una muestra en el formato dado.
pub fn codificar(bits: u32, muestra: i32, destino: &mut Vec<u8>) {
    match bits {
        8 => destino.push(((muestra >> 24) + 128) as u8),
        16 => {
            let v = ((i64::from(muestra) + 0x8000) >> 16).min(i64::from(i16::MAX)) as i16;
            destino.extend_from_slice(&v.to_le_bytes());
        }
        20 => destino.extend_from_slice(&(muestra & !0xfff).to_le_bytes()),
        24 => destino.extend_from_slice(&(muestra & !0xff).to_le_bytes()),
        _ => destino.extend_from_slice(&muestra.to_le_bytes()),
    }
}

/// La muestra que empieza en `bytes` (que tiene al menos su tamaño).
fn decodificar(bits: u32, bytes: &[u8]) -> i32 {
    match bits {
        8 => (i32::from(bytes[0]) - 128) << 24,
        16 => i32::from(i16::from_le_bytes([bytes[0], bytes[1]])) << 16,
        _ => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

// --- Frecuencia ------------------------------------------------------------------------------

/// Seno, por serie de Taylor sobre el ángulo llevado a ±π/2.
fn seno(x: f64) -> f64 {
    use core::f64::consts::PI;
    let vueltas = x / (2.0 * PI);
    let k = (vueltas + if vueltas < 0.0 { -0.5 } else { 0.5 }) as i64;
    let mut a = x - (k as f64) * 2.0 * PI;
    if a > PI / 2.0 {
        a = PI - a;
    } else if a < -PI / 2.0 {
        a = -PI - a;
    }
    let a2 = a * a;
    let mut termino = a;
    let mut suma = a;
    for n in [2.0f64, 4.0, 6.0, 8.0, 10.0, 12.0] {
        termino *= -a2 / (n * (n + 1.0));
        suma += termino;
    }
    suma
}

fn coseno(x: f64) -> f64 {
    seno(x + core::f64::consts::FRAC_PI_2)
}

/// Ventana de Blackman-Harris en `u` de 0 a 1.
fn ventana(u: f64) -> f64 {
    let a = 2.0 * core::f64::consts::PI * u;
    0.35875 - 0.48829 * coseno(a) + 0.14128 * coseno(2.0 * a) - 0.01168 * coseno(3.0 * a)
}

struct Remuestreador {
    de: u64,
    a: u64,
    mitad: usize,
    /// `FASES + 1` filas de `2 * mitad` coeficientes en 1/2^24.
    filtro: Vec<i32>,
    /// Cuadros de entrada intercalados.
    historia: Vec<i32>,
    /// Cuadro de `historia` donde va el punto de salida.
    punto: usize,
    /// Fracción del punto, sobre `a`.
    resto: u64,
}

impl Remuestreador {
    fn nuevo(de: u32, a: u32, canales: usize) -> Remuestreador {
        let razon = de.div_ceil(a).max(1) as usize;
        let mitad = (MITAD_BASE * razon).min(MITAD_MAXIMA);
        let corte = if a < de { CORTE * f64::from(a) / f64::from(de) } else { CORTE };
        let largo = 2 * mitad;
        let mut filtro = Vec::with_capacity((FASES + 1) * largo);
        let mut fila = vec![0f64; largo];
        for fase in 0..=FASES {
            let f = fase as f64 / FASES as f64;
            let mut suma = 0.0;
            for (k, c) in fila.iter_mut().enumerate() {
                let t = (k as f64) - (mitad as f64 - 1.0) - f;
                let x = core::f64::consts::PI * corte * t;
                let sinc = if x > -1e-9 && x < 1e-9 { 1.0 } else { seno(x) / x };
                *c = corte * sinc * ventana((t + mitad as f64) / largo as f64);
                suma += *c;
            }
            // Cada fila suma 1 exacto: la continua no cambia de nivel.
            for c in &fila {
                let v = c / suma * f64::from(1 << 24);
                filtro.push((v + if v < 0.0 { -0.5 } else { 0.5 }) as i32);
            }
        }
        Remuestreador {
            de: u64::from(de),
            a: u64::from(a),
            mitad,
            filtro,
            // Ceros delante: la primera salida cae sobre la primera entrada.
            historia: vec![0; (mitad - 1) * canales],
            punto: mitad - 1,
            resto: 0,
        }
    }

    /// Cuántos cuadros de entrada faltan para poder dar el siguiente de salida.
    fn faltan(&self, canales: usize) -> usize {
        (self.punto + self.mitad + 1).saturating_sub(self.historia.len() / canales)
    }

    fn producir_cuadro(&mut self, canales: usize, salida: &mut Vec<i32>) {
        let posicion = self.resto * (FASES as u64) * 65536 / self.a;
        let fase = (posicion >> 16) as usize;
        let mezcla = (posicion & 0xffff) as i64;
        let largo = 2 * self.mitad;
        let (una, otra) = self.filtro[fase * largo..(fase + 2) * largo].split_at(largo);
        let primero = (self.punto + 1 - self.mitad) * canales;
        for c in 0..canales {
            let mut suma: i64 = 0;
            for k in 0..largo {
                let coef = i64::from(una[k]) + (((i64::from(otra[k]) - i64::from(una[k])) * mezcla) >> 16);
                suma += coef * i64::from(self.historia[primero + k * canales + c]);
            }
            salida.push(saturar(suma >> 24));
        }
        self.resto += self.de;
        self.punto += (self.resto / self.a) as usize;
        self.resto %= self.a;
    }

    /// Suelta la historia que ya no se vuelve a mirar.
    fn recortar(&mut self, canales: usize) {
        let sobran = (self.punto + 1).saturating_sub(self.mitad).min(self.historia.len() / canales);
        if sobran > 1024 {
            self.historia.drain(..sobran * canales);
            self.punto -= sobran;
        }
    }
}

// --- El convertidor de un flujo --------------------------------------------------------------

pub struct Convertidor {
    desde: FormatoPcm,
    canales: usize,
    matriz: Vec<i32>,
    remuestreo: Option<Remuestreador>,
    /// Ya se le puso la cola de silencio que saca lo último del filtro.
    vaciado: bool,
}

impl Convertidor {
    /// De `desde` a `canales` canales a `hz`; `hdmi`: orden de ranuras de HDMI/DP.
    pub fn nuevo(desde: FormatoPcm, hz: u32, canales: u32, hdmi: bool) -> Convertidor {
        let canales = canales as usize;
        Convertidor {
            desde,
            canales,
            matriz: matriz(desde.canales as usize, canales, hdmi),
            remuestreo: (desde.frecuencia != hz).then(|| Remuestreador::nuevo(desde.frecuencia, hz, canales)),
            vaciado: false,
        }
    }

    /// Saca de `cola` un cuadro de entrada y lo deja mezclado a los canales de salida.
    fn cuadro(&self, cola: &mut VecDeque<u8>, destino: &mut Vec<i32>) -> bool {
        let largo = self.desde.bytes_cuadro();
        if cola.len() < largo {
            return false;
        }
        let muestra = self.desde.bytes_muestra();
        let entradas = self.desde.canales as usize;
        let mut leidas = [0i32; 16];
        let mut bytes = [0u8; 4];
        for leida in leidas.iter_mut().take(entradas) {
            for (b, v) in bytes.iter_mut().zip(cola.drain(..muestra)) {
                *b = v;
            }
            *leida = decodificar(self.desde.bits, &bytes);
        }
        for o in 0..self.canales {
            let fila = &self.matriz[o * entradas..(o + 1) * entradas];
            let suma: i64 = fila.iter().zip(leidas.iter()).map(|(&m, &v)| i64::from(m) * i64::from(v)).sum();
            destino.push(saturar(suma >> 14));
        }
        true
    }

    /// Agrega a `salida` hasta `maximo` cuadros convertidos, sacando de `cola`
    /// lo que haga falta. Con `fin`, al acabarse la cola saca también lo que
    /// quedaba dentro del filtro. Devuelve los cuadros agregados.
    pub fn producir(&mut self, cola: &mut VecDeque<u8>, maximo: usize, fin: bool, salida: &mut Vec<i32>) -> usize {
        let mut hechos = 0;
        let Some(mut r) = self.remuestreo.take() else {
            while hechos < maximo && self.cuadro(cola, salida) {
                hechos += 1;
            }
            return hechos;
        };
        while hechos < maximo {
            let mut falta = r.faltan(self.canales);
            while falta > 0 && self.cuadro(cola, &mut r.historia) {
                falta -= 1;
            }
            if falta > 0 {
                if fin && !self.vaciado && cola.len() < self.desde.bytes_cuadro() {
                    r.historia.resize(r.historia.len() + r.mitad * self.canales, 0);
                    self.vaciado = true;
                    continue;
                }
                break;
            }
            r.producir_cuadro(self.canales, salida);
            hechos += 1;
        }
        r.recortar(self.canales);
        self.remuestreo = Some(r);
        hechos
    }

    /// Cuántos cuadros de salida se pueden dar ahora con `bytes` en la cola.
    pub fn disponibles(&self, bytes: usize) -> usize {
        let cuadros = bytes / self.desde.bytes_cuadro();
        let Some(r) = &self.remuestreo else { return cuadros };
        let hay = (r.historia.len() / self.canales + cuadros).saturating_sub(r.punto + r.mitad) as u64;
        ((hay * r.a).saturating_sub(r.resto) / r.de) as usize
    }

    /// Ya no queda nada que sacar (para un flujo que terminó de escribir).
    pub fn agotado(&self, bytes: usize) -> bool {
        bytes < self.desde.bytes_cuadro()
            && match &self.remuestreo {
                Some(r) => self.vaciado && r.faltan(self.canales) > 0,
                None => true,
            }
    }

    /// Después de `fin` llegaron más datos: la cola de silencio ya puesta queda
    /// en medio y habrá otra al volver a terminar.
    pub fn seguir(&mut self) {
        self.vaciado = false;
    }
}
