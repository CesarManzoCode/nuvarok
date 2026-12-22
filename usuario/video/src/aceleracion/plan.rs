//! Las operaciones que se piden y las tareas en que quedan: recortadas,
//! comprobadas y con el muestreo en coma fija ya calculado. Los tres motores
//! (procesador, copias y cómputo) ejecutan las mismas tareas.

use alloc::format;
use alloc::vec::Vec;

use super::imagen::{Imagen, LADO_MAXIMO, Nv12, Plano, Rect};
use crate::interfaz::{Falla, FormatoPixel, R};

/// Cómo se toman los píxeles del origen al cambiar de tamaño.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filtro {
    #[default]
    Vecino,
    Bilineal,
}

/// Giro en el sentido del reloj.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Giro {
    #[default]
    Ninguno,
    Grados90,
    Grados180,
    Grados270,
}

/// Cómo se coloca el origen en el destino: primero se gira y después se
/// refleja de izquierda a derecha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orientacion {
    pub giro: Giro,
    pub espejo: bool,
}

/// Matriz y rango de una imagen YUV.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Matriz {
    #[default]
    Bt601Limitado,
    Bt709Limitado,
    Bt601Completo,
    Bt709Completo,
}

impl Matriz {
    /// (negro de Y, ky, k de V en R, k de U en G, k de V en G, k de U en B),
    /// los coeficientes en Q16. El sombreador lleva los mismos.
    pub(crate) fn coeficientes(self) -> [i32; 6] {
        match self {
            Matriz::Bt601Limitado => [16, 76309, 104597, 25675, 53279, 132201],
            Matriz::Bt709Limitado => [16, 76309, 117489, 13975, 34925, 138438],
            Matriz::Bt601Completo => [0, 65536, 91881, 22553, 46802, 116130],
            Matriz::Bt709Completo => [0, 65536, 103206, 12276, 30679, 121609],
        }
    }
}

/// Lleva `zona_origen` a `zona` del destino: con escala, giro, cambio de
/// formato, alfa global y mezcla.
#[derive(Clone, Copy)]
pub struct Composicion<'a> {
    pub destino: Imagen<'a>,
    /// Puede salirse del destino: se recorta sin que cambie la escala.
    pub zona: Rect,
    pub origen: Imagen<'a>,
    /// Debe estar entera dentro del origen.
    pub zona_origen: Rect,
    pub filtro: Filtro,
    pub orientacion: Orientacion,
    /// Alfa global: 255 deja el origen como está.
    pub alfa: u8,
    /// Mezclar sobre lo que hay (alfa premultiplicado) en vez de reemplazarlo.
    pub mezclar: bool,
}

/// Convierte NV12 a RGB, con escala y giro.
#[derive(Clone, Copy)]
pub struct ConversionNv12<'a> {
    pub destino: Imagen<'a>,
    pub zona: Rect,
    pub origen: Nv12<'a>,
    /// Dentro del origen y con `x` e `y` pares.
    pub zona_origen: Rect,
    pub matriz: Matriz,
    pub filtro: Filtro,
    pub orientacion: Orientacion,
}

/// Una operación de un lote.
#[derive(Clone, Copy)]
pub enum Operacion<'a> {
    /// `valor` va tal cual, en el formato del destino (ver `pixel`).
    Llenar { destino: Imagen<'a>, zona: Rect, valor: u32 },
    /// Copia `zona_origen` a `(x, y)`, recortando por los dos lados. Si los
    /// formatos difieren, convierte.
    Copiar {
        destino: Imagen<'a>,
        x: i32,
        y: i32,
        origen: Imagen<'a>,
        zona_origen: Rect,
    },
    Componer(Composicion<'a>),
    Nv12(ConversionNv12<'a>),
}

/// Un píxel de 8 bits por color (premultiplicado si lleva alfa) en `formato`.
pub fn pixel(formato: FormatoPixel, r: u8, g: u8, b: u8, a: u8) -> u32 {
    let (r, g, b, a) = (u32::from(r), u32::from(g), u32::from(b), u32::from(a));
    match formato {
        FormatoPixel::Xrgb8888 => 0xff00_0000 | r << 16 | g << 8 | b,
        FormatoPixel::Argb8888 => a << 24 | r << 16 | g << 8 | b,
        FormatoPixel::Xrgb2101010 => {
            let ampliar = |c: u32| c << 2 | c >> 6;
            0xc000_0000 | ampliar(r) << 20 | ampliar(g) << 10 | ampliar(b)
        }
    }
}

/// Banderas de `Composicion` tal como las lee el sombreador.
pub(crate) const TRANSPUESTO: u32 = 1 << 0;
pub(crate) const BILINEAL: u32 = 1 << 1;
pub(crate) const ORIGEN_10: u32 = 1 << 2;
pub(crate) const DESTINO_10: u32 = 1 << 3;
pub(crate) const ORIGEN_ALFA: u32 = 1 << 4;
pub(crate) const MEZCLAR: u32 = 1 << 5;
pub(crate) const DESTINO_ALFA: u32 = 1 << 6;

/// De dónde sale cada píxel: con `p, q = transpuesto ? (y, x) : (x, y)`, el
/// punto del origen es `(u0 + p*du, v0 + q*dv)` en 16.16.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Muestreo {
    pub u0: i32,
    pub v0: i32,
    pub du: i32,
    pub dv: i32,
    /// Último índice que se puede leer en cada sentido.
    pub limite_x: u32,
    pub limite_y: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Tarea {
    Llenar {
        destino: Plano,
        ancho: u32,
        alto: u32,
        valor: u32,
    },
    Copiar {
        origen: Plano,
        destino: Plano,
        ancho: u32,
        alto: u32,
    },
    Componer {
        origen: Plano,
        destino: Plano,
        ancho: u32,
        alto: u32,
        muestreo: Muestreo,
        banderas: u32,
        alfa: u8,
    },
    Nv12 {
        origen: Plano,
        /// Bytes del primero de Y al primero de UV.
        uv: u32,
        destino: Plano,
        ancho: u32,
        alto: u32,
        muestreo: Muestreo,
        matriz: Matriz,
        bilineal: bool,
        transpuesto: bool,
        destino_10: bool,
    },
}

impl Tarea {
    pub fn destino(&self) -> (&Plano, u32, u32) {
        match self {
            Tarea::Llenar { destino, ancho, alto, .. }
            | Tarea::Copiar { destino, ancho, alto, .. }
            | Tarea::Componer { destino, ancho, alto, .. }
            | Tarea::Nv12 { destino, ancho, alto, .. } => (destino, *ancho, *alto),
        }
    }

    /// Solo mueve palabras: la puede hacer el motor de copias.
    pub fn cruda(&self) -> bool {
        matches!(self, Tarea::Llenar { .. } | Tarea::Copiar { .. })
    }

    /// Lee algo que está en la memoria de video.
    pub fn lee_video(&self) -> bool {
        match self {
            Tarea::Llenar { .. } => false,
            Tarea::Copiar { origen, .. } | Tarea::Nv12 { origen, .. } => origen.video,
            Tarea::Componer { origen, destino, banderas, .. } => origen.video || (banderas & MEZCLAR != 0 && destino.video),
        }
    }
}

/// Un búfer intermedio para cuando el destino pisa el origen.
#[derive(Clone, Copy)]
pub(crate) struct Intermedio {
    pub gpu: u64,
    pub cpu: *mut u8,
}

/// Coordenada y paso de un eje que lleva `s` píxeles del origen a `d` del
/// destino, tomando los centros.
fn eje(s: u32, d: u32, invertido: bool, bilineal: bool) -> (i32, i32) {
    let paso = (i64::from(s) << 16) / i64::from(d);
    let inicio = paso / 2 - if bilineal { 0x8000 } else { 0 };
    if invertido {
        // La coordenada reflejada: la del origen al revés, exacta al píxel.
        let fin = (i64::from(s) << 16) - if bilineal { 0x1_0000 } else { 1 };
        ((fin - inicio) as i32, -paso as i32)
    } else {
        (inicio as i32, paso as i32)
    }
}

fn comprobar_zona(que: &str, zona: &Rect, dentro: &Rect) -> R<()> {
    if zona.vacio() || zona.cortar(dentro) != *zona {
        return Err(Falla::nueva(format!(
            "la zona de origen {}×{} en ({}, {}) de {} se sale de ({}, {}) {}×{}",
            zona.ancho, zona.alto, zona.x, zona.y, que, dentro.x, dentro.y, dentro.ancho, dentro.alto
        )));
    }
    Ok(())
}

/// Qué parte de `zona` cae en el destino y con qué muestreo.
struct Colocacion {
    visible: Rect,
    muestreo: Muestreo,
    transpuesto: bool,
}

fn colocar(destino: &Imagen, zona: &Rect, ancho_origen: u32, alto_origen: u32, o: Orientacion, filtro: Filtro) -> R<Option<Colocacion>> {
    if zona.ancho > LADO_MAXIMO * 16 || zona.alto > LADO_MAXIMO * 16 {
        return Err(Falla::nueva(format!("zona de destino de {}×{}: demasiado grande", zona.ancho, zona.alto)));
    }
    let visible = zona.cortar(&destino.zona());
    if visible.vacio() {
        return Ok(None);
    }
    let (transpuesto, mut invertir_u, mut invertir_v) = match o.giro {
        Giro::Ninguno => (false, false, false),
        Giro::Grados90 => (true, false, true),
        Giro::Grados180 => (false, true, true),
        Giro::Grados270 => (true, true, false),
    };
    if o.espejo {
        // El espejo es del eje horizontal del destino.
        if transpuesto {
            invertir_v = !invertir_v;
        } else {
            invertir_u = !invertir_u;
        }
    }
    let (largo_p, largo_q) = if transpuesto { (zona.alto, zona.ancho) } else { (zona.ancho, zona.alto) };
    let bilineal = filtro == Filtro::Bilineal;
    let (u0, du) = eje(ancho_origen, largo_p, invertir_u, bilineal);
    let (v0, dv) = eje(alto_origen, largo_q, invertir_v, bilineal);
    let (fuera_x, fuera_y) = (
        i64::from(visible.x) - i64::from(zona.x),
        i64::from(visible.y) - i64::from(zona.y),
    );
    let (fuera_p, fuera_q) = if transpuesto { (fuera_y, fuera_x) } else { (fuera_x, fuera_y) };
    Ok(Some(Colocacion {
        visible,
        muestreo: Muestreo {
            u0: (i64::from(u0) + fuera_p * i64::from(du)) as i32,
            v0: (i64::from(v0) + fuera_q * i64::from(dv)) as i32,
            du,
            dv,
            limite_x: ancho_origen - 1,
            limite_y: alto_origen - 1,
        },
        transpuesto,
    }))
}

/// Recorta una copia por el origen y por el destino: (desde, hacia), del
/// mismo tamaño.
fn recortar_copia(destino: &Imagen, x: i32, y: i32, origen: &Imagen, zona_origen: &Rect) -> (Rect, Rect) {
    let desde = zona_origen.cortar(&origen.zona());
    if desde.vacio() {
        return (Rect::default(), Rect::default());
    }
    let corrido_x = i64::from(x) + i64::from(desde.x) - i64::from(zona_origen.x);
    let corrido_y = i64::from(y) + i64::from(desde.y) - i64::from(zona_origen.y);
    let entero = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let pedido = Rect::nuevo(entero(corrido_x), entero(corrido_y), desde.ancho, desde.alto);
    let hacia = pedido.cortar(&destino.zona());
    if hacia.vacio() {
        return (Rect::default(), Rect::default());
    }
    let desde = Rect::nuevo(
        desde.x + (i64::from(hacia.x) - corrido_x) as i32,
        desde.y + (i64::from(hacia.y) - corrido_y) as i32,
        hacia.ancho,
        hacia.alto,
    );
    (desde, hacia)
}

fn paso_intermedio(ancho: u32) -> u32 {
    (ancho * 4).next_multiple_of(256)
}

/// Cuánto búfer intermedio necesita la operación (0 si no hay solape).
pub(crate) fn intermedio_necesario(op: &Operacion) -> usize {
    let (origen, destino, desde) = match op {
        Operacion::Copiar { destino, x, y, origen, zona_origen } => {
            let (desde, hacia) = recortar_copia(destino, *x, *y, origen, zona_origen);
            if desde.vacio() {
                return 0;
            }
            (origen.plano(&desde), destino.plano(&hacia), desde)
        }
        Operacion::Componer(c) => {
            let visible = c.zona.cortar(&c.destino.zona());
            if visible.vacio() || c.zona_origen.vacio() || c.zona_origen.cortar(&c.origen.zona()) != c.zona_origen {
                return 0;
            }
            (c.origen.plano(&c.zona_origen), c.destino.plano(&visible), c.zona_origen)
        }
        _ => return 0,
    };
    if origen.pisa(&destino) {
        paso_intermedio(desde.ancho) as usize * desde.alto as usize
    } else {
        0
    }
}

/// Si `origen` pisa `destino`, lo copia antes al intermedio y lee de ahí.
fn sin_solape(tareas: &mut Vec<Tarea>, origen: Plano, destino: &Plano, desde: &Rect, intermedio: Option<Intermedio>) -> R<Plano> {
    if !origen.pisa(destino) {
        return Ok(origen);
    }
    let Some(i) = intermedio else {
        return Err(Falla::nueva("el destino pisa el origen y no hay búfer intermedio"));
    };
    let paso = paso_intermedio(desde.ancho);
    let copia = Plano {
        gpu: i.gpu,
        cpu: i.cpu,
        paso,
        largo: u64::from(desde.alto - 1) * u64::from(paso) + u64::from(desde.ancho) * 4,
        video: true,
    };
    tareas.push(Tarea::Copiar {
        origen,
        destino: copia,
        ancho: desde.ancho,
        alto: desde.alto,
    });
    Ok(copia)
}

/// Agrega a `tareas` lo que hay que hacer para `op`.
pub(crate) fn planificar(op: &Operacion, tareas: &mut Vec<Tarea>, intermedio: Option<Intermedio>) -> R<()> {
    match *op {
        Operacion::Llenar { destino, zona, valor } => {
            let visible = zona.cortar(&destino.zona());
            if !visible.vacio() {
                tareas.push(Tarea::Llenar {
                    destino: destino.plano(&visible),
                    ancho: visible.ancho,
                    alto: visible.alto,
                    valor,
                });
            }
        }
        Operacion::Copiar { destino, x, y, origen, zona_origen } => {
            let (desde, hacia) = recortar_copia(&destino, x, y, &origen, &zona_origen);
            if desde.vacio() {
                return Ok(());
            }
            if origen.formato() != destino.formato() {
                return planificar(
                    &Operacion::Componer(Composicion {
                        destino,
                        zona: hacia,
                        origen,
                        zona_origen: desde,
                        filtro: Filtro::Vecino,
                        orientacion: Orientacion::default(),
                        alfa: 255,
                        mezclar: false,
                    }),
                    tareas,
                    intermedio,
                );
            }
            let salida = destino.plano(&hacia);
            let entrada = sin_solape(tareas, origen.plano(&desde), &salida, &desde, intermedio)?;
            tareas.push(Tarea::Copiar {
                origen: entrada,
                destino: salida,
                ancho: desde.ancho,
                alto: desde.alto,
            });
        }
        Operacion::Componer(c) => {
            comprobar_zona("la composición", &c.zona_origen, &c.origen.zona())?;
            let Some(colocacion) = colocar(&c.destino, &c.zona, c.zona_origen.ancho, c.zona_origen.alto, c.orientacion, c.filtro)? else {
                return Ok(());
            };
            let mut banderas = 0;
            let mut poner = |si: bool, bandera: u32| {
                if si {
                    banderas |= bandera;
                }
            };
            poner(colocacion.transpuesto, TRANSPUESTO);
            poner(c.filtro == Filtro::Bilineal, BILINEAL);
            poner(c.origen.formato() == FormatoPixel::Xrgb2101010, ORIGEN_10);
            poner(c.destino.formato() == FormatoPixel::Xrgb2101010, DESTINO_10);
            poner(c.origen.formato() == FormatoPixel::Argb8888, ORIGEN_ALFA);
            poner(c.mezclar, MEZCLAR);
            poner(c.destino.formato() == FormatoPixel::Argb8888, DESTINO_ALFA);
            let salida = c.destino.plano(&colocacion.visible);
            let entrada = sin_solape(tareas, c.origen.plano(&c.zona_origen), &salida, &c.zona_origen, intermedio)?;
            tareas.push(Tarea::Componer {
                origen: entrada,
                destino: salida,
                ancho: colocacion.visible.ancho,
                alto: colocacion.visible.alto,
                muestreo: colocacion.muestreo,
                banderas,
                alfa: c.alfa,
            });
        }
        Operacion::Nv12(n) => {
            let entera = Rect::nuevo(0, 0, n.origen.ancho(), n.origen.alto());
            comprobar_zona("la imagen NV12", &n.zona_origen, &entera)?;
            if n.zona_origen.x % 2 != 0 || n.zona_origen.y % 2 != 0 {
                return Err(Falla::nueva(format!(
                    "la zona NV12 empieza en ({}, {}): la crominancia exige posiciones pares",
                    n.zona_origen.x, n.zona_origen.y
                )));
            }
            let Some(colocacion) = colocar(&n.destino, &n.zona, n.zona_origen.ancho, n.zona_origen.alto, n.orientacion, n.filtro)? else {
                return Ok(());
            };
            let (origen, uv) = n.origen.plano(&n.zona_origen);
            let destino = n.destino.plano(&colocacion.visible);
            if origen.pisa(&destino) {
                return Err(Falla::nueva("el destino de la conversión pisa la imagen NV12 de origen"));
            }
            tareas.push(Tarea::Nv12 {
                origen,
                uv,
                destino,
                ancho: colocacion.visible.ancho,
                alto: colocacion.visible.alto,
                muestreo: colocacion.muestreo,
                matriz: n.matriz,
                bilineal: n.filtro == Filtro::Bilineal,
                transpuesto: colocacion.transpuesto,
                destino_10: n.destino.formato() == FormatoPixel::Xrgb2101010,
            });
        }
    }
    Ok(())
}
