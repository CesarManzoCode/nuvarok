//! Lo que se le entrega a la aceleración: imágenes sobre búferes, con sus
//! límites comprobados al construirlas. De aquí en adelante nadie puede
//! nombrar una dirección que no esté dentro de un búfer.

use alloc::format;

use crate::interfaz::{Bufer, Clase, Falla, FormatoPixel, R, Superficie};

/// Ancho y alto máximos de una imagen.
pub const LADO_MAXIMO: u32 = 16384;
/// Paso máximo de una línea, en bytes.
pub const PASO_MAXIMO: u32 = 65536;

/// Un rectángulo en píxeles. Puede salirse de la imagen: se recorta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub ancho: u32,
    pub alto: u32,
}

impl Rect {
    pub const fn nuevo(x: i32, y: i32, ancho: u32, alto: u32) -> Rect {
        Rect { x, y, ancho, alto }
    }

    pub fn vacio(&self) -> bool {
        self.ancho == 0 || self.alto == 0
    }

    /// Lo que está en los dos; vacío si no se tocan.
    pub fn cortar(&self, otro: &Rect) -> Rect {
        let x0 = i64::from(self.x).max(i64::from(otro.x));
        let y0 = i64::from(self.y).max(i64::from(otro.y));
        let x1 = (i64::from(self.x) + i64::from(self.ancho)).min(i64::from(otro.x) + i64::from(otro.ancho));
        let y1 = (i64::from(self.y) + i64::from(self.alto)).min(i64::from(otro.y) + i64::from(otro.alto));
        if x1 <= x0 || y1 <= y0 {
            return Rect::default();
        }
        Rect {
            x: x0 as i32,
            y: y0 as i32,
            ancho: (x1 - x0) as u32,
            alto: (y1 - y0) as u32,
        }
    }
}

/// Una ventana ya comprobada de una imagen: lo que ven los dos caminos.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plano {
    /// Dirección del primer byte en el espacio de la gráfica.
    pub gpu: u64,
    /// El mismo byte visto por este proceso.
    pub cpu: *mut u8,
    pub paso: u32,
    /// Bytes desde el primero hasta el último que se puede tocar, incluido.
    pub largo: u64,
    /// Está en la memoria de video (leerla con el procesador es lento).
    pub video: bool,
}

impl Plano {
    /// Los dos planos pueden compartir bytes.
    pub fn pisa(&self, otro: &Plano) -> bool {
        self.gpu < otro.gpu + otro.largo && otro.gpu < self.gpu + self.largo
    }
}

/// Una imagen lineal de 32 bits por píxel dentro de un búfer.
#[derive(Clone, Copy)]
pub struct Imagen<'a> {
    bufer: &'a dyn Bufer,
    desde: usize,
    ancho: u32,
    alto: u32,
    paso: u32,
    formato: FormatoPixel,
    recorte: Rect,
}

fn comprobar_paso(paso: u32, fila: u64) -> R<()> {
    if paso % 256 != 0 || u64::from(paso) < fila || paso > PASO_MAXIMO {
        return Err(Falla::nueva(format!(
            "paso de {} bytes no válido: debe ser múltiplo de 256, de {} a {}",
            paso, fila, PASO_MAXIMO
        )));
    }
    Ok(())
}

fn comprobar_lados(ancho: u32, alto: u32) -> R<()> {
    if ancho == 0 || alto == 0 || ancho > LADO_MAXIMO || alto > LADO_MAXIMO {
        return Err(Falla::nueva(format!("tamaño {}×{} no válido (de 1 a {} por lado)", ancho, alto, LADO_MAXIMO)));
    }
    Ok(())
}

/// `desde + (alto-1)*paso + fila` no se sale del búfer.
fn comprobar_cabe(que: &str, bufer: &dyn Bufer, desde: usize, paso: u32, alto: u32, fila: u64) -> R<()> {
    let fin = (desde as u64)
        .checked_add(u64::from(alto - 1) * u64::from(paso) + fila);
    match fin {
        Some(fin) if fin <= bufer.largo() as u64 => Ok(()),
        _ => Err(Falla::nueva(format!(
            "{} se sale de su búfer: empieza en {:#x}, {} filas de {} bytes cada {} bytes, y el búfer tiene {:#x}",
            que,
            desde,
            alto,
            fila,
            paso,
            bufer.largo()
        ))),
    }
}

impl<'a> Imagen<'a> {
    /// Una imagen que empieza `desde` bytes dentro de `bufer`.
    pub fn nueva(bufer: &'a dyn Bufer, desde: usize, ancho: u32, alto: u32, paso: u32, formato: FormatoPixel) -> R<Imagen<'a>> {
        comprobar_lados(ancho, alto)?;
        comprobar_paso(paso, u64::from(ancho) * 4)?;
        if desde % 4 != 0 {
            return Err(Falla::nueva(format!("la imagen empieza en {:#x}, que no es múltiplo de 4", desde)));
        }
        comprobar_cabe("la imagen", bufer, desde, paso, alto, u64::from(ancho) * 4)?;
        Ok(Imagen {
            bufer,
            desde,
            ancho,
            alto,
            paso,
            formato,
            recorte: Rect::nuevo(0, 0, ancho, alto),
        })
    }

    /// La superficie `s`, que debe estar entera dentro de `bufer`.
    pub fn de(bufer: &'a dyn Bufer, s: &Superficie) -> R<Imagen<'a>> {
        let base = bufer.direccion();
        let desde = s.direccion.checked_sub(base).filter(|d| *d < bufer.largo() as u64).ok_or_else(|| {
            Falla::nueva(format!(
                "la superficie en {:#x} no está en el búfer que va de {:#x} a {:#x}",
                s.direccion,
                base,
                base + bufer.largo() as u64
            ))
        })?;
        Imagen::nueva(bufer, desde as usize, s.ancho, s.alto, s.paso, s.formato)
    }

    /// La misma imagen, pero solo se escribe (o se lee) dentro de `zona`.
    pub fn recortada(mut self, zona: Rect) -> Imagen<'a> {
        self.recorte = self.recorte.cortar(&zona);
        self
    }

    pub fn ancho(&self) -> u32 {
        self.ancho
    }

    pub fn alto(&self) -> u32 {
        self.alto
    }

    pub fn paso(&self) -> u32 {
        self.paso
    }

    pub fn formato(&self) -> FormatoPixel {
        self.formato
    }

    /// Lo que se puede tocar de ella.
    pub fn zona(&self) -> Rect {
        self.recorte
    }

    pub fn superficie(&self) -> Superficie {
        Superficie {
            direccion: self.bufer.direccion() + self.desde as u64,
            ancho: self.ancho,
            alto: self.alto,
            paso: self.paso,
            formato: self.formato,
        }
    }

    /// La ventana `r`, que ya está dentro de `zona()` y no está vacía.
    pub(crate) fn plano(&self, r: &Rect) -> Plano {
        let inicio = self.desde + r.y as usize * self.paso as usize + r.x as usize * 4;
        Plano {
            gpu: self.bufer.direccion() + inicio as u64,
            cpu: self.bufer.puntero().wrapping_add(inicio),
            paso: self.paso,
            largo: u64::from(r.alto - 1) * u64::from(self.paso) + u64::from(r.ancho) * 4,
            video: self.bufer.clase() == Clase::Video,
        }
    }
}

/// Una imagen NV12: un plano de luminancia de un byte por píxel y, detrás en
/// el mismo búfer y con el mismo paso, un plano de pares U,V a media
/// resolución en los dos sentidos.
#[derive(Clone, Copy)]
pub struct Nv12<'a> {
    bufer: &'a dyn Bufer,
    y_desde: usize,
    uv_desde: usize,
    ancho: u32,
    alto: u32,
    paso: u32,
}

impl<'a> Nv12<'a> {
    pub fn nueva(bufer: &'a dyn Bufer, y_desde: usize, uv_desde: usize, ancho: u32, alto: u32, paso: u32) -> R<Nv12<'a>> {
        comprobar_lados(ancho, alto)?;
        let fila_uv = u64::from(ancho.div_ceil(2)) * 2;
        comprobar_paso(paso, fila_uv)?;
        if y_desde % 256 != 0 || uv_desde % 256 != 0 {
            return Err(Falla::nueva(format!(
                "los planos NV12 empiezan en {:#x} y {:#x}: deben ser múltiplos de 256",
                y_desde, uv_desde
            )));
        }
        comprobar_cabe("el plano Y", bufer, y_desde, paso, alto, u64::from(ancho))?;
        comprobar_cabe("el plano UV", bufer, uv_desde, paso, alto.div_ceil(2), fila_uv)?;
        if (uv_desde as u64) < y_desde as u64 + u64::from(paso) * u64::from(alto) {
            return Err(Falla::nueva(format!(
                "el plano UV ({:#x}) debe ir detrás del plano Y ({:#x}, {} filas de {})",
                uv_desde, y_desde, alto, paso
            )));
        }
        if (uv_desde - y_desde) as u64 >= 1 << 30 {
            return Err(Falla::nueva(format!("los planos NV12 están a {:#x} bytes uno del otro", uv_desde - y_desde)));
        }
        Ok(Nv12 {
            bufer,
            y_desde,
            uv_desde,
            ancho,
            alto,
            paso,
        })
    }

    pub fn ancho(&self) -> u32 {
        self.ancho
    }

    pub fn alto(&self) -> u32 {
        self.alto
    }

    /// La ventana `r` (dentro de la imagen, con `x` e `y` pares): el plano
    /// desde su primer byte de luminancia hasta el último de crominancia, y
    /// cuánto más allá empieza la crominancia.
    pub(crate) fn plano(&self, r: &Rect) -> (Plano, u32) {
        let paso = self.paso as usize;
        let y = self.y_desde + r.y as usize * paso + r.x as usize;
        let uv = self.uv_desde + (r.y as usize / 2) * paso + r.x as usize;
        let filas_uv = r.alto.div_ceil(2) as usize;
        let fin = uv + (filas_uv - 1) * paso + r.ancho.div_ceil(2) as usize * 2;
        let plano = Plano {
            gpu: self.bufer.direccion() + y as u64,
            cpu: self.bufer.puntero().wrapping_add(y),
            paso: self.paso,
            largo: (fin - y) as u64,
            video: self.bufer.clase() == Clase::Video,
        };
        (plano, (uv - y) as u32)
    }
}
