//! Las ventanas de la pantalla: cada una lee una superficie de la memoria de
//! video y la pone sobre su cabeza. Su posición va por un canal aparte.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;

use controlador::familias::video::{Colorimetria, EnPantalla, Formato, MezclaPlano, Zona2d};
use controlador::{Causa, Fallo, espera};

use crate::chip::{ClasesPantalla, Generacion};
use crate::imagen::canal::{Canal, Cual};
use crate::imagen::curva::{self, Curva};
use crate::imagen::instancia;
use crate::imagen::nucleo::directa;
use crate::memoria::BuferVideo;
use crate::rm::Cliente;

/// Una superficie lineal en memoria de video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Imagen {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    pub formato: Formato,
}

impl Imagen {
    /// Dónde empieza el segundo plano.
    fn croma(&self) -> u64 {
        self.direccion + u64::from(self.paso) * u64::from(self.alto)
    }
}

/// El número de cada formato que puede mostrar una ventana.
pub fn codigo(f: Formato) -> Option<u32> {
    Some(match f {
        Formato::Rgb565 => 0xe8,
        Formato::Xrgb8888 => 0xe6,
        Formato::Argb8888 => 0xcf,
        Formato::Xbgr8888 => 0xf9,
        Formato::Abgr8888 => 0xd5,
        Formato::Xrgb2101010 | Formato::Argb2101010 => 0xdf,
        Formato::Xbgr2101010 | Formato::Abgr2101010 => 0xd1,
        Formato::Yuyv => 0x28,
        Formato::Uyvy => 0x29,
        Formato::Nv12 => 0x38,
        Formato::P010 => 0x58,
        Formato::P012 => 0x78,
        Formato::Abgr16161616F | Formato::Xbgr16161616F => 0xca,
        _ => return None,
    })
}

pub fn es_ycc(f: Formato) -> bool {
    matches!(f, Formato::Yuyv | Formato::Uyvy) || f.con_croma()
}

/// Cómo se pone una imagen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Puesta {
    pub imagen: Imagen,
    pub origen: Zona2d,
    pub destino: EnPantalla,
    pub alfa: u8,
    pub mezcla: MezclaPlano,
    pub completo: bool,
    /// Lejos o cerca de quien mira: 0 es lo de más cerca.
    pub fondo: u8,
    /// Los coeficientes de un YCbCr.
    pub colorimetria: Colorimetria,
    /// Girada 180°; solo desde Ampere.
    pub volteada: bool,
}

/// Cuánto achica o agranda una ventana; 0x400 es el tamaño igual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Escala {
    pub h: u32,
    pub v: u32,
    pub agranda: bool,
    /// Lo que se lee de una línea, si escala.
    pub puntos: u32,
}

impl Escala {
    pub const IGUAL: Escala = Escala { h: 0x400, v: 0x400, agranda: false, puntos: 0 };

    pub fn de(origen: (u32, u32), destino: (u32, u32)) -> Escala {
        if origen == destino {
            return Escala::IGUAL;
        }
        // Lo que entra por cada punto que sale, hacia arriba y nunca menos de 1.
        let factor = |entra: u32, sale: u32| (u64::from(entra) * 1024).div_ceil(u64::from(sale.max(1))).clamp(1024, 0xffff) as u32;
        let h = factor(origen.0, destino.0);
        // Turing pide 8 de más, y Ampere 14 más 8.
        let puntos = ((u64::from(origen.0) + 14) * u64::from(h)).div_ceil(1024).saturating_add(8).min(0x7fff) as u32;
        Escala { h, v: factor(origen.1, destino.1), agranda: destino.0 > origen.0 || destino.1 > origen.1, puntos }
    }

    /// La que alcanza para las dos.
    pub fn junta(self, otra: Escala) -> Escala {
        Escala { h: self.h.max(otra.h), v: self.v.max(otra.v), agranda: self.agranda || otra.agranda, puntos: self.puntos.max(otra.puntos) }
    }
}

/// Cuándo entra un cambio de ventana.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entrada {
    Blanqueo,
    Inmediata,
}

pub struct Ventana {
    canal: Canal,
    posicion: Canal,
    directo: bool,
    cual: u32,
    avisos: Rc<BuferVideo>,
    /// Lugar del aviso del último cambio; se alterna entre dos.
    aviso: usize,
    identidad: Rc<Curva>,
    pub puesta: Option<Puesta>,
    /// Alguna vez se volteó: desde entonces el sentido se escribe siempre.
    sentido: bool,
    /// Lo escrito y todavía no actualizado toca la posición.
    mueve: bool,
}

/// Lo que ocupa el aviso de cada cambio.
const AVISO: usize = 0x10;

impl Ventana {
    pub fn nueva(c: &Rc<Cliente>, clases: &ClasesPantalla, cual: u32, avisos: &Rc<BuferVideo>, identidad: &Rc<Curva>) -> Result<Ventana, Fallo> {
        let raiz = clases.raiz << 16;
        Ok(Ventana {
            canal: Canal::nuevo(c, raiz, clases.ventana, Cual::Ventana(cual))?,
            posicion: Canal::nuevo(c, raiz, clases.inmediato, Cual::Posicion(cual))?,
            directo: c.rm.b.chip.generacion >= Generacion::Gb20x,
            cual,
            avisos: avisos.clone(),
            aviso: 0,
            identidad: identidad.clone(),
            puesta: None,
            sentido: false,
            mueve: false,
        })
    }

    pub fn numero(&self) -> u32 {
        self.canal.numero()
    }

    fn lugar(&self) -> usize {
        // Los primeros 0x100 son del núcleo.
        0x100 + (self.cual as usize * 2 + self.aviso) * AVISO
    }

    /// Escribe una imagen; entra con `actualizar`.
    pub fn poner(&mut self, p: &Puesta, entrada: Entrada) -> Result<(), Fallo> {
        let i = &p.imagen;
        let formato = codigo(i.formato).ok_or_else(|| Fallo::no_soportado(&format!("mostrar una superficie {:?}", i.formato)))?;
        if i.paso % 64 != 0 || i.direccion % 256 != 0 || i.croma() % 256 != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la pantalla no puede leer {:?}: está mal alineada", i)));
        }
        self.pedir_aviso();
        let planos = 1 + u32::from(i.formato.con_croma());
        for (n, d) in [i.direccion, i.croma()].into_iter().take(planos as usize).enumerate() {
            let n = n as u32 * 4;
            if self.directo {
                self.canal.poner(0x658 + n, &[(d >> 32) as u32]);
                self.canal.poner(0x670 + n, &[directa(d)]);
            } else {
                self.canal.poner(0x240 + n, &[instancia::VIDEO]);
                self.canal.poner(0x260 + n, &[(d >> 8) as u32]);
            }
        }
        // Uno por blanqueo, o en el acto.
        self.canal.poner(0x308, &[if entrada == Entrada::Inmediata { 1 << 4 } else { 1 }]);
        // Lineal: antes de Blackwell es un bit, y después lo dice la dirección.
        let paso = i.paso >> 6;
        self.canal.poner(0x224, &[i.alto << 16 | i.ancho, u32::from(!self.directo) << 4, formato, paso]);
        if planos == 2 {
            self.canal.poner(0x234, &[paso]);
        }
        let o = &p.origen;
        self.canal.poner(0x290, &[o.y << 16 | o.x & 0xffff]);
        self.canal.poner(0x298, &[o.alto << 16 | o.ancho]);
        self.canal.poner(0x2a4, &[p.destino.alto << 16 | p.destino.ancho]);
        // Sin escalar no se filtra; escalando, dos tomas en cada sentido.
        let escala = (o.ancho, o.alto) != (p.destino.ancho, p.destino.alto);
        self.canal.poner(0x2a8, &[if escala { 1 | 1 << 4 } else { 0 }]);
        self.sentido |= p.volteada;
        if self.sentido {
            // De derecha a izquierda y de abajo arriba.
            self.canal.poner(0x33c, &[if p.volteada { 3 } else { 0 }]);
        }
        let color = if es_ycc(i.formato) { curva::entrada_ycc(i.formato.bits(), p.completo, p.colorimetria) } else { curva::IDENTIDAD };
        self.canal.poner(0x400, &color);
        // La coma flotante ya es lo que las curvas de entrada producen.
        if matches!(i.formato, Formato::Abgr16161616F | Formato::Xbgr16161616F) {
            self.sin_curva();
        } else {
            self.curva();
        }
        self.mezcla(p);
        if self.puesta.is_none_or(|a| (a.destino.x, a.destino.y) != (p.destino.x, p.destino.y)) {
            let corto = |v: i32| v.clamp(-0x8000, 0x7fff) as u32 & 0xffff;
            self.posicion.poner(0x208, &[corto(p.destino.y) << 16 | corto(p.destino.x)]);
            self.mueve = true;
        }
        self.puesta = Some(*p);
        Ok(())
    }

    fn curva(&mut self) {
        let d = self.identidad.direccion();
        // Se entra con 10 bits y no se interpola.
        self.canal.poner(0x440, &[2 << 2 | curva::MEDIDA << 8]);
        if self.directo {
            self.canal.poner(0x688, &[(d >> 32) as u32, directa(d)]);
        } else {
            self.canal.poner(0x444, &[instancia::VIDEO, (d >> 8) as u32]);
        }
    }

    fn sin_curva(&mut self) {
        if self.directo {
            self.canal.poner(0x688, &[0, 0]);
        } else {
            self.canal.poner(0x444, &[0, 0]);
        }
    }

    fn mezcla(&mut self, p: &Puesta) {
        // Factores: 2 la opacidad, 5 por el alfa del punto, y 4 y 7 lo que falta para 1.
        let (arriba, abajo) = match p.mezcla {
            MezclaPlano::Ignorar => (2, 4),
            MezclaPlano::Premultiplicada => (2, 7),
            MezclaPlano::Recta => (5, 7),
        };
        self.canal.poner(
            0x2ec,
            &[
                u32::from(p.fondo) << 4,
                u32::from(p.alfa),
                arriba | arriba << 4 | abajo << 8 | abajo << 12,
                0xffff_0000,
                0xffff_0000,
                0xffff_0000,
                0xffff_0000,
            ],
        );
    }

    fn pedir_aviso(&mut self) {
        self.aviso ^= 1;
        let d = self.lugar();
        self.avisos.escribir32(d, 0);
        self.avisos.video().asentar();
        if self.directo {
            let en = self.avisos.inicio() + d as u64;
            self.canal.poner(0x650, &[(en >> 32) as u32, directa(en)]);
            self.canal.poner(0x220, &[0]);
        } else {
            self.canal.poner(0x21c, &[instancia::AVISOS]);
            self.canal.poner(0x220, &[(d as u32 >> 4) << 4]);
        }
    }

    /// Deja de leer memoria.
    pub fn quitar(&mut self) {
        self.canal.poner(0x308, &[0]);
        self.canal.poner(if self.directo { 0x670 } else { 0x240 }, &[0]);
        self.puesta = None;
    }

    /// Hace entrar lo escrito, junto con otras `ventanas`, los `cursores` y el núcleo.
    pub fn actualizar(&mut self, con_nucleo: bool, cursores: u32, ventanas: u32) -> Result<(), Fallo> {
        let mueve = core::mem::take(&mut self.mueve);
        self.canal.poner(0x370, &[u32::from(con_nucleo) | cursores << 1, ventanas]);
        self.canal.poner(0x200, &[1 | u32::from(mueve) << 12]);
        if mueve {
            self.posicion.poner(0x200, &[1 | 1 << 1]);
            self.posicion.mandar()?;
        }
        self.canal.mandar()
    }

    /// El último cambio ya se ve: la imagen anterior quedó libre.
    pub fn entro(&self) -> bool {
        self.puesta.is_none() || self.avisos.leer32(self.lugar()) >> 30 != 0
    }

    pub fn esperar(&self, plazo_us: u64) -> Result<(), Fallo> {
        if espera::hasta(plazo_us, || self.entro()) {
            return Ok(());
        }
        let f = Fallo::plazo(&format!("que la ventana {} muestre la imagen nueva", self.cual));
        Err(Fallo::nuevo(f.causa, format!("{}; {}", f.texto, self.canal.describir())))
    }

    pub fn leyo_todo(&self) -> Result<(), Fallo> {
        self.canal.leyo_todo()
    }

    pub fn describir(&self) -> String {
        format!("{}; {:?}", self.canal.describir(), self.puesta)
    }
}
