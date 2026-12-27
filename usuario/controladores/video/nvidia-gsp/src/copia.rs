//! Las operaciones 2D del servicio: rellenos y copias con el motor de copia, y
//! mezclar, escalar y convertir con el motor 2D. Van todas por un canal, así
//! que terminan en el orden en que se pidieron.

use alloc::format;
use alloc::rc::Rc;
use core::cell::RefCell;

use controlador::familias::video::{Formato, Que2d, Zona2d, operaciones};
use controlador::pci::dma::Tramo;
use controlador::{Causa, Fallo};

use crate::cola::{Canal, Compartido, Motores, PLAZO_US, Pedido, Tanda};
use crate::graficos::{COPIA, Contexto, DOS_D, Graficos};
use crate::memoria::{BuferVideo, GRANDE, PAGINA, Video};
use crate::mmu::{Clase, Espacio, Permisos};
use crate::rm::Rm;

/// La memoria de video entera se ve desde aquí, y la del sistema desde lo
/// segundo: el motor 2D nombra las direcciones con 40 bits.
pub const VIDEO: u64 = 1 << 38;
pub const SISTEMA: u64 = 1 << 39;
/// Dónde va el anillo del canal.
const ANILLO: u64 = 0x20_0000;

/// Una superficie como la ve el motor.
#[derive(Clone, Copy, Debug)]
pub struct Hoja {
    pub va: u64,
    /// Hasta dónde llega su búfer.
    pub largo: u64,
    pub paso: u32,
    pub ancho: u32,
    pub alto: u32,
    pub formato: Formato,
}

impl Hoja {
    fn en(&self, x: u32, y: u32) -> u64 {
        self.va + u64::from(y) * u64::from(self.paso) + u64::from(x) * u64::from(self.formato.bytes())
    }

    fn revisar(&self, z: &Zona2d, que: &str) -> Result<(), Fallo> {
        let cabe = |desde: u32, largo: u32, lado: u32| largo > 0 && desde.checked_add(largo).is_some_and(|f| f <= lado);
        let entra = u64::from(self.paso) * u64::from(self.alto) <= self.largo && u64::from(self.ancho) * u64::from(self.formato.bytes()) <= u64::from(self.paso);
        if !entra || !cabe(z.x, z.ancho, self.ancho) || !cabe(z.y, z.alto, self.alto) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{}: {:?} se sale de {:?}", que, z, self)));
        }
        Ok(())
    }
}

/// El formato como lo llama el motor 2D.
fn formato_2d(f: Formato) -> Option<u32> {
    Some(match f {
        Formato::Rgb565 => 0xe8,
        Formato::Xrgb8888 => 0xe6,
        Formato::Argb8888 => 0xcf,
        Formato::Xbgr8888 => 0xf9,
        Formato::Abgr8888 => 0xd5,
        Formato::Xrgb2101010 | Formato::Argb2101010 => 0xdf,
        Formato::Xbgr2101010 | Formato::Abgr2101010 => 0xd1,
        Formato::Abgr16161616F => 0xca,
        Formato::Xbgr16161616F => 0xce,
        _ => return None,
    })
}

/// Formatos sin alfa que el motor 2D lee como si lo tuvieran.
fn alfa_ajeno(f: Formato) -> bool {
    matches!(f, Formato::Xrgb2101010 | Formato::Xbgr2101010)
}

fn con_alfa(f: Formato) -> bool {
    matches!(f, Formato::Argb8888 | Formato::Abgr8888 | Formato::Argb2101010 | Formato::Abgr2101010 | Formato::Abgr16161616F)
}

enum Medio {
    /// El de gráficos, con el motor 2D y el de copia que lo acompaña.
    Completo(Contexto),
    /// Solo el motor de copia.
    Suelto(Canal),
}

pub struct Operador {
    medio: Medio,
    espacio: Compartido,
    video: Rc<Video>,
    /// Lo que se copia sobre sí mismo pasa por aquí.
    intermedio: Option<BuferVideo>,
    /// Las vallas de los operadores anteriores: las de este empiezan después.
    antes: u64,
}

/// El espacio donde trabaja lo propio del módulo: toda la memoria de video.
pub fn espacio_propio(rm: &Rc<Rm>, video: &Rc<Video>) -> Result<Compartido, Fallo> {
    let mut e = Espacio::nuevo(rm, video)?;
    let total = (video.total & !(PAGINA - 1)) as usize;
    e.mapear(VIDEO, &[Tramo { bus: 0, largo: total }], Clase::Video, Permisos { escribir: true, privado: false })?;
    Ok(Rc::new(RefCell::new(e)))
}

impl Operador {
    pub fn nuevo(
        rm: &Rc<Rm>,
        video: &Rc<Video>,
        motores: &Rc<Motores>,
        graficos: Option<&mut Graficos>,
        espacio: &Compartido,
        antes: u64,
    ) -> Result<Operador, Fallo> {
        let medio = match graficos {
            Some(g) => Medio::Completo(g.abrir(espacio, ANILLO, false)?),
            None => {
                let motor = motores.copia_suelta().ok_or_else(|| Fallo::no_soportado("esta gráfica no tiene un motor de copia aparte"))?;
                let c = Canal::nuevo(rm, video, motores, espacio, &Pedido { motor, va: Some(ANILLO), privado: false })?;
                let clase = rm.b.chip.clases.copia;
                c.crear(clase, &Canal::de_copia(&motor))?;
                let mut t = Tanda::nueva();
                t.poner(COPIA, 0, &[clase]);
                let marca = c.mandar(&t.palabras)?;
                c.esperar(marca, PLAZO_US).map_err(|f| f.en("la primera tanda de copias"))?;
                Medio::Suelto(c)
            }
        };
        let o = Operador { medio, espacio: espacio.clone(), video: video.clone(), intermedio: None, antes };
        if let Medio::Completo(_) = &o.medio {
            let mut t = Tanda::nueva();
            // Siempre dibuja, copia el origen, sin recorte ni color clave.
            t.poner(DOS_D, 0x26c, &[1]);
            t.poner(DOS_D, 0x2ac, &[3]);
            t.poner(DOS_D, 0x290, &[0]);
            t.poner(DOS_D, 0x29c, &[0]);
            t.poner(DOS_D, 0x260, &[0]);
            t.poner(DOS_D, 0x884, &[0x3f, 1]);
            let marca = o.canal().mandar(&t.palabras)?;
            o.canal().esperar(marca, PLAZO_US).map_err(|f| f.en("preparar el motor 2D"))?;
        }
        Ok(o)
    }

    pub fn canal(&self) -> &Canal {
        match &self.medio {
            Medio::Completo(c) => &c.canal,
            Medio::Suelto(c) => c,
        }
    }

    pub fn espacio(&self) -> &Compartido {
        &self.espacio
    }

    fn copia(&self) -> bool {
        match &self.medio {
            Medio::Completo(c) => c.con_copia(),
            Medio::Suelto(_) => true,
        }
    }

    /// Bits de `operaciones`.
    pub fn sabe(&self) -> u32 {
        let copia = if self.copia() { operaciones::LLENAR | operaciones::COPIAR } else { 0 };
        let dos_d = if matches!(self.medio, Medio::Completo(_)) { operaciones::MEZCLAR | operaciones::ESCALAR | operaciones::CONVERTIR } else { 0 };
        copia | dos_d
    }

    /// La última valla que dio.
    pub fn ultima(&self) -> u64 {
        self.antes + self.canal().ultima()
    }

    pub fn esperar(&self, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        if valla <= self.antes {
            return Ok(());
        }
        self.canal().esperar(valla - self.antes, plazo_us)
    }

    fn mandar(&self, mut t: Tanda) -> Result<u64, Fallo> {
        // El motor que sigue lee lo que este escribió.
        t.quieto();
        self.canal().mandar(&t.palabras).map(|m| self.antes + m)
    }

    pub fn llenar(&self, d: &Hoja, z: &Zona2d, color: u32) -> Result<u64, Fallo> {
        d.revisar(z, "llenar")?;
        let tamano = match d.formato.bytes() {
            1 if !d.formato.con_croma() => 0,
            2 if !d.formato.con_croma() && d.formato == Formato::Rgb565 => 1,
            4 => 3,
            _ => return Err(Fallo::no_soportado(&format!("llenar una superficie {:?}", d.formato))),
        };
        self.copiador()?;
        let mut t = Tanda::nueva();
        // Cada punto es el color fijo A.
        t.poner(COPIA, 0x700, &[color]);
        t.poner(COPIA, 0x708, &[4 | 4 << 4 | 4 << 8 | 4 << 12 | tamano << 16]);
        t.direccion(COPIA, 0x408, d.en(z.x, z.y));
        t.poner(COPIA, 0x414, &[d.paso, z.ancho, z.alto]);
        t.poner(COPIA, 0x300, &[LANZAR | 1 << 10]);
        self.mandar(t)
    }

    /// Bytes tal cual, también para lo que no tiene forma.
    pub fn copiar_bytes(&self, destino: u64, origen: u64, largo: u32) -> Result<u64, Fallo> {
        self.copiador()?;
        let mut t = Tanda::nueva();
        poner_copia(&mut t, (origen, largo), (destino, largo), (largo, 1));
        self.mandar(t)
    }

    fn copiador(&self) -> Result<(), Fallo> {
        if self.copia() { Ok(()) } else { Err(Fallo::no_soportado("el motor de copia de los gráficos no está")) }
    }

    pub fn copiar(&mut self, o: &Hoja, desde: &Zona2d, d: &Hoja, x: u32, y: u32) -> Result<u64, Fallo> {
        let hasta = Zona2d { x, y, ..*desde };
        o.revisar(desde, "copiar de")?;
        d.revisar(&hasta, "copiar a")?;
        if o.formato.bytes() != d.formato.bytes() || o.formato.con_croma() || d.formato.con_croma() {
            return Err(Fallo::no_soportado(&format!("copiar de {:?} a {:?}", o.formato, d.formato)));
        }
        self.copiador()?;
        let ancho = desde.ancho * o.formato.bytes();
        let (de, a) = (o.en(desde.x, desde.y), d.en(x, y));
        let mut t = Tanda::nueva();
        let ultima = |paso: u32| u64::from(desde.alto - 1) * u64::from(paso) + u64::from(ancho);
        if de < a + ultima(d.paso) && a < de + ultima(o.paso) {
            // Se pisan: el motor no cuida el orden, así que va en dos pasos.
            let paso = ancho.next_multiple_of(256);
            let hace_falta = u64::from(paso) * u64::from(desde.alto);
            if self.intermedio.as_ref().is_none_or(|b| b.largo() < hace_falta) {
                // El de antes puede estar en uso todavía.
                self.canal().esperar(self.canal().ultima(), PLAZO_US)?;
                self.intermedio = None;
                self.intermedio = Some(self.video.reservar_oculta(hace_falta, PAGINA)?);
            }
            let medio = self.intermedio.as_ref().map_or(0, |b| VIDEO + b.inicio());
            poner_copia(&mut t, (de, o.paso), (medio, paso), (ancho, desde.alto));
            t.quieto();
            poner_copia(&mut t, (medio, paso), (a, d.paso), (ancho, desde.alto));
        } else {
            poner_copia(&mut t, (de, o.paso), (a, d.paso), (ancho, desde.alto));
        }
        self.mandar(t)
    }

    /// Mezclar, escalar y convertir.
    pub fn pasar(&self, que: Que2d, o: &Hoja, desde: &Zona2d, d: &Hoja, hasta: &Zona2d) -> Result<u64, Fallo> {
        if !matches!(self.medio, Medio::Completo(_)) {
            return Err(Fallo::no_soportado("el motor 2D no está"));
        }
        o.revisar(desde, "el origen")?;
        d.revisar(hasta, "el destino")?;
        let no = || Fallo::no_soportado(&format!("{:?} de {:?} a {:?}", que, o.formato, d.formato));
        let (de, a) = (formato_2d(o.formato).ok_or_else(no)?, formato_2d(d.formato).ok_or_else(no)?);
        // Copia el origen, o lo mezcla premultiplicado con una opacidad de todos.
        let (operacion, alfa, filtro) = match que {
            Que2d::Mezclar { alfa } => (6, u32::from(alfa), false),
            Que2d::Escalar { bilineal } => (3, 0xff, bilineal),
            Que2d::Convertir => (3, 0xff, false),
            _ => return Err(no()),
        };
        if alfa_ajeno(o.formato) && (operacion == 6 || con_alfa(d.formato)) {
            return Err(no());
        }
        if !matches!(que, Que2d::Escalar { .. }) && (desde.ancho, desde.alto) != (hasta.ancho, hasta.alto) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{:?} de {:?} a {:?}: miden distinto", que, desde, hasta)));
        }
        let mut t = Tanda::nueva();
        for (base, h, formato) in [(0x200, d, a), (0x230, o, de)] {
            t.poner(DOS_D, base, &[formato, 1]);
            t.poner(DOS_D, base + 0x14, &[h.paso, h.ancho, h.alto, (h.va >> 32) as u32, h.va as u32]);
        }
        // Lo que se leyó antes de esa memoria ya no vale.
        t.poner(DOS_D, 0x240, &[2]);
        t.poner(DOS_D, 0x2a8, &[alfa * 0x0101_0101, operacion]);
        // Desde el centro de cada punto.
        t.poner(DOS_D, 0x88c, &[u32::from(filtro) << 4]);
        t.poner(DOS_D, 0x8b0, &[hasta.x, hasta.y, hasta.ancho, hasta.alto]);
        let razon = |de: u32, a: u32| (u64::from(de) << 32) / u64::from(a);
        let (u, v) = (razon(desde.ancho, hasta.ancho), razon(desde.alto, hasta.alto));
        t.poner(DOS_D, 0x8c0, &[u as u32, (u >> 32) as u32, v as u32, (v >> 32) as u32]);
        // El último dato lo pone a andar.
        t.poner(DOS_D, 0x8d0, &[0, desde.x, 0, desde.y]);
        t.poner(DOS_D, 0x228, &[1]);
        self.mandar(t)
    }
}

/// Termina lo anterior, vacía al terminar, y todo es lineal y de varias filas.
const LANZAR: u32 = 2 | 1 << 2 | 1 << 7 | 1 << 8 | 1 << 9;

/// Una copia lineal de (dirección, paso) a (dirección, paso) de tantos bytes por fila.
fn poner_copia(t: &mut Tanda, de: (u64, u32), a: (u64, u32), (ancho, alto): (u32, u32)) {
    t.direccion(COPIA, 0x400, de.0);
    t.direccion(COPIA, 0x408, a.0);
    t.poner(COPIA, 0x410, &[de.1, a.1, ancho, alto]);
    t.poner(COPIA, 0x300, &[LANZAR]);
}

/// Los lugares del espacio propio para la memoria del sistema.
#[derive(Default)]
pub struct Lugares {
    tomados: alloc::collections::BTreeMap<u64, u64>,
}

impl Lugares {
    pub fn tomar(&mut self, largo: u64) -> Result<u64, Fallo> {
        let largo = largo.next_multiple_of(GRANDE);
        let mut va = SISTEMA;
        for (&desde, &n) in &self.tomados {
            if va + largo <= desde {
                break;
            }
            va = desde + n;
        }
        if va + largo > crate::graficos::ESTADO {
            return Err(Fallo::nuevo(Causa::Lleno, "no queda lugar en el espacio de la gráfica"));
        }
        self.tomados.insert(va, largo);
        Ok(va)
    }

    pub fn soltar(&mut self, va: u64) {
        self.tomados.remove(&va);
    }
}
