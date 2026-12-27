//! El lápiz de los paneles que no lo calculan: mandan la señal de las antenas
//! alrededor de donde está, y de su forma, su fase y su frecuencia salen la
//! posición, la inclinación, los botones y la presión.

use controlador::familias::entrada::Lapiz;

use super::{Medidas, X_MAXIMA, Y_MAXIMA, le32, mates};

const COMPONENTES: usize = 9;
const CENTRO: usize = COMPONENTES / 2;
/// Bytes de una fila: frecuencia, magnitud, parte real e imaginaria y cuatro
/// índices (el primero, la antena del componente 0).
const FILA: usize = 48;
const CABECERA: usize = 12;
const FILAS_PRESION: usize = 6;

const POSICION: u8 = 0x06;
const POSICION_2: u8 = 0x07;
const BOTON: u8 = 0x09;
const BINARIA_2: u8 = 0x0a;
const PRESION: u8 = 0x0b;

/// Umbrales de señal.
const AMPLITUD_MINIMA: f64 = 50.0;
const POSICION_MINIMA: u32 = 2000;
const EXPONENTE: f64 = -0.7;
const BOTON_MINIMO: u32 = 1000;
const FRECUENCIA_MINIMA: u64 = 10_000;
const INCLINACION_MINIMA: u32 = 10_000;
const BINARIA_MINIMA: u64 = 50_000;
/// Distancia entre los dos emisores del lápiz, en centésimas de milímetro.
const ENTRE_EMISORES: f64 = 600.0;

#[derive(Clone, Copy)]
struct Fila<'a>(&'a [u8]);

impl Fila<'_> {
    fn magnitud(self) -> u32 {
        le32(self.0, 4)
    }

    fn corto(self, p: usize) -> i32 {
        self.0.get(p..p + 2).map_or(0, |v| i32::from(i16::from_le_bytes([v[0], v[1]])))
    }

    fn real(self, i: usize) -> i32 {
        self.corto(8 + 2 * i)
    }

    fn imaginaria(self, i: usize) -> i32 {
        self.corto(26 + 2 * i)
    }

    fn primera(self) -> f64 {
        self.0.get(44).map_or(0.0, |&b| f64::from(b as i8))
    }
}

/// Una ventana: las filas de un eje y las del otro.
struct Ventana<'a> {
    x: &'a [u8],
    y: &'a [u8],
}

impl<'a> Ventana<'a> {
    fn filas(&self) -> usize {
        self.x.len() / FILA
    }

    fn x(&self, i: usize) -> Option<Fila<'a>> {
        self.x.get(i * FILA..(i + 1) * FILA).map(Fila)
    }

    fn y(&self, i: usize) -> Option<Fila<'a>> {
        self.y.get(i * FILA..(i + 1) * FILA).map(Fila)
    }

    /// La suma de las magnitudes de los dos ejes en una fila.
    fn magnitud(&self, i: usize) -> u64 {
        self.x(i).zip(self.y(i)).map_or(0, |(x, y)| u64::from(x.magnitud()) + u64::from(y.magnitud()))
    }
}

/// La posición en un eje, en antenas: una parábola sobre las tres componentes
/// centrales, alineadas en fase con la mayor.
fn en_eje(f: Fila<'_>) -> Option<f64> {
    let mut mayor = CENTRO;
    let (mut desde, mut hasta) = (-0.5, 0.5);
    // Fuera de la pantalla las componentes vienen en cero.
    if f.real(mayor - 1) == 0 && f.imaginaria(mayor - 1) == 0 {
        mayor += 1;
        desde = -1.0;
    } else if f.real(mayor + 1) == 0 && f.imaginaria(mayor + 1) == 0 {
        mayor -= 1;
        hasta = 1.0;
    }
    let (r, i) = (f64::from(f.real(mayor)), f64::from(f.imaginaria(mayor)));
    let amplitud = mates::raiz(r * r + i * i);
    if amplitud < AMPLITUD_MINIMA {
        return None;
    }
    let proyectada = |k: usize| r / amplitud * f64::from(f.real(k)) + i / amplitud * f64::from(f.imaginaria(k));
    let tres = [proyectada(mayor - 1), amplitud, proyectada(mayor + 1)];
    if tres.iter().any(|&v| v <= 0.0) {
        return None;
    }
    let [a, b, c] = tres.map(|v| mates::potencia(v, EXPONENTE));
    if a + c <= 2.0 * b {
        return None;
    }
    let d = (a - c) / (2.0 * (a - 2.0 * b + c));
    Some(f.primera() + mayor as f64 + d.clamp(desde, hasta))
}

/// La fila de más señal, afinada con sus dos vecinas, de 0 a 1.
fn frecuencia(v: &Ventana<'_>) -> Option<f64> {
    let mut mayor = (0..FILAS_PRESION).max_by_key(|&i| v.magnitud(i))?;
    if v.magnitud(mayor) < 2 * FRECUENCIA_MINIMA {
        return None;
    }
    let (mut desde, mut hasta) = (-0.5, 0.5);
    if mayor < 1 {
        (mayor, desde) = (1, -1.0);
    } else if mayor > FILAS_PRESION - 2 {
        (mayor, hasta) = (FILAS_PRESION - 2, 1.0);
    }
    // Todas las componentes de una fila van en fase: se suman.
    let mut suma = [(0i64, 0i64); 3];
    for (k, s) in suma.iter_mut().enumerate() {
        let (x, y) = (v.x(mayor + k - 1)?, v.y(mayor + k - 1)?);
        for j in 0..COMPONENTES {
            s.0 += i64::from(x.real(j) + y.real(j));
            s.1 += i64::from(x.imaginaria(j) + y.imaginaria(j));
        }
    }
    let (ra, rb) = ((suma[0].0 - suma[2].0) as f64, (2 * suma[1].0 - suma[0].0 - suma[2].0) as f64);
    let (ia, ib) = ((suma[0].1 - suma[2].1) as f64, (2 * suma[1].1 - suma[0].1 - suma[2].1) as f64);
    let abajo = rb * rb + ib * ib;
    if abajo == 0.0 {
        return None;
    }
    let d = ((ra * rb + ia * ib) / abajo).clamp(desde, hasta);
    Some((mayor as f64 + d) / (FILAS_PRESION - 1) as f64)
}

/// La fase de la señal de posición (suma de los dos centros).
fn fase(x: Fila<'_>, y: Fila<'_>) -> (i64, i64) {
    (i64::from(x.real(CENTRO) + y.real(CENTRO)), i64::from(x.imaginaria(CENTRO) + y.imaginaria(CENTRO)))
}

#[derive(Default)]
pub struct Antenas {
    /// Lo último que dijo la ficha de grupo: (cuenta, número, clase).
    anunciado: Option<(u32, u8, u8)>,
    /// El grupo y la fase de la última posición.
    grupo_posicion: Option<u32>,
    fase: (i64, i64),
    grupo_binaria: Option<u32>,
    boton_2: Option<bool>,
    contacto_2: Option<bool>,
    lapiz: Lapiz,
}

impl Antenas {
    /// La ficha que precede a una ventana: cuenta de grupo, número y clase.
    pub fn grupo(&mut self, b: &[u8]) {
        if let (Some(&numero), Some(&que)) = (b.get(4), b.get(5)) {
            self.anunciado = Some((le32(b, 0), numero, que));
        }
    }

    /// Reloj, cuántas filas, número, tres reservados, clase y dos más; después
    /// las filas de cada eje. Da el lápiz con cada ventana de posición.
    pub fn ventana(&mut self, b: &[u8], rejilla: (u32, u32), m: &Medidas) -> Option<Lapiz> {
        let (&filas, &numero, &que) = (b.get(4)?, b.get(5)?, b.get(9)?);
        let largo = usize::from(filas) * FILA;
        let v = Ventana { x: b.get(CABECERA..CABECERA + largo)?, y: b.get(CABECERA + largo..CABECERA + 2 * largo)? };
        let grupo = self.anunciado.filter(|g| g.1 == numero && g.2 == que).map(|g| g.0);
        match que {
            POSICION => {
                self.posicion(&v, grupo, rejilla, m);
                return Some(self.lapiz);
            }
            BOTON => self.boton(&v, grupo),
            PRESION if v.filas() >= FILAS_PRESION => {
                let presion = frecuencia(&v).map_or(0.0, |f| (1.0 - f).clamp(0.0, 1.0));
                self.lapiz.presion = (presion * 65535.0) as u16;
                self.lapiz.tocando = presion > 0.0 || self.contacto_2 == Some(true);
            }
            // En los lápices de segunda generación la fila que gana dice si toca
            // (2 o 3) y si el botón está apretado (4 o 5).
            POSICION_2 if v.filas() > 3 => {
                let (a, b) = (v.magnitud(2), v.magnitud(3));
                self.contacto_2 = (a >= 2 * BINARIA_MINIMA || b >= 2 * BINARIA_MINIMA).then_some(a < b);
            }
            BINARIA_2 if v.filas() > 5 && grupo.is_some() && self.grupo_binaria != grupo => {
                self.grupo_binaria = grupo;
                let (a, b) = (v.magnitud(4), v.magnitud(5));
                self.boton_2 = (a >= 2 * BINARIA_MINIMA || b >= 2 * BINARIA_MINIMA).then_some(a < b);
            }
            _ => {}
        }
        None
    }

    fn levantar(&mut self) {
        self.lapiz = Lapiz { x: self.lapiz.x, y: self.lapiz.y, ..Lapiz::default() };
        (self.contacto_2, self.boton_2) = (None, None);
    }

    fn posicion(&mut self, v: &Ventana<'_>, grupo: Option<u32>, (columnas, filas): (u32, u32), m: &Medidas) {
        let (Some(x), Some(y)) = (v.x(0), v.y(0)) else { return self.levantar() };
        if v.filas() <= 1 || columnas < 2 || filas < 2 || x.magnitud() <= POSICION_MINIMA || y.magnitud() <= POSICION_MINIMA {
            return self.levantar();
        }
        let (Some(px), Some(py)) = (en_eje(x), en_eje(y)) else { return self.levantar() };
        self.grupo_posicion = grupo;
        self.fase = fase(x, y);
        let normal = |p: f64, celdas: u32, invertido: bool| {
            let p = p / f64::from(celdas - 1);
            if invertido { 1.0 - p } else { p }
        };
        let (nx, ny) = (normal(px, columnas, m.x_invertida), normal(py, filas, m.y_invertida));
        self.lapiz.cerca = true;
        self.lapiz.x = (nx.clamp(0.0, 1.0) * f64::from(X_MAXIMA)) as i32;
        self.lapiz.y = (ny.clamp(0.0, 1.0) * f64::from(Y_MAXIMA)) as i32;
        // El segundo emisor, algo más arriba del cuerpo, da la inclinación.
        if let (Some(x), Some(y)) = (v.x(1), v.y(1))
            && x.magnitud() > INCLINACION_MINIMA
            && y.magnitud() > INCLINACION_MINIMA
            && let (Some(sx), Some(sy)) = (en_eje(x), en_eje(y))
            && m.ancho != 0
            && m.alto != 0
        {
            let dx = (normal(sx, columnas, m.x_invertida) - nx) * f64::from(m.ancho) / ENTRE_EMISORES;
            let dy = (normal(sy, filas, m.y_invertida) - ny) * f64::from(m.alto) / ENTRE_EMISORES;
            let largo = mates::raiz(dx * dx + dy * dy).max(1.0);
            (self.lapiz.inclinacion_x, self.lapiz.inclinacion_y) = mates::de_componentes(dx / largo, dy / largo);
        }
    }

    fn boton(&mut self, v: &Ventana<'_>, grupo: Option<u32>) {
        // Sin ser del mismo grupo que la posición, la fase no dice nada.
        if grupo.is_none() || grupo != self.grupo_posicion {
            return;
        }
        let (Some(x), Some(y)) = (v.x(0), v.y(0)) else { return };
        let apretado = self.boton_2.unwrap_or(x.magnitud() > BOTON_MINIMO && y.magnitud() > BOTON_MINIMO);
        let (mut boton, mut goma) = (false, false);
        if apretado {
            // En fase con la posición es la goma; en contra, el botón.
            let f = fase(x, y);
            let producto = self.fase.0.saturating_mul(f.0).saturating_add(self.fase.1.saturating_mul(f.1));
            (boton, goma) = (producto < 0, producto > 0);
        }
        self.lapiz.botones = u8::from(boton);
        self.lapiz.borrador = goma;
    }
}
