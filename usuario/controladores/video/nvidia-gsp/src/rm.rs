//! Los objetos del RM, que vive en el GSP: crearlos, darles órdenes y
//! soltarlos. Lo que cuelga de un cliente se va con él.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use biblioteca::Error;
use controlador::{Causa, Fallo};

use crate::base::Base;
use crate::datos::Datos;
use crate::rpc::{Evento, Rpc, estado, evento, funcion};

const CLASE_CLIENTE: u32 = 0;
const CLASE_APARATO: u32 = 0x80;
const CLASE_SUBAPARATO: u32 = 0x2080;
const CLASE_EVENTO: u32 = 0x7e;

const CLIENTE: u32 = 0xc1d0_0000;
const APARATO: u32 = 0xde1d_0000;
const SUBAPARATO: u32 = 0x5d1d_0000;

/// El aviso lo recibe quien habla con el GSP, y no un proceso suyo.
const EVENTO_RM: u32 = 0x0400_0000;

/// Los objetos con que el propio RM se maneja: sirven para órdenes internas.
#[derive(Clone, Copy, Debug, Default)]
pub struct Internos {
    pub cliente: u32,
    pub aparato: u32,
    pub subaparato: u32,
}

pub struct Rm {
    pub b: Base,
    pub rpc: RefCell<Rpc>,
    pub internos: Cell<Internos>,
    clientes: Cell<u32>,
}

impl Rm {
    pub fn nuevo(b: Base) -> Result<Rm, Fallo> {
        let rpc = RefCell::new(Rpc::nuevo(&b)?);
        Ok(Rm { b, rpc, internos: Cell::new(Internos::default()), clientes: Cell::new(0) })
    }

    pub fn recoger(&self) -> Result<Vec<Evento>, Fallo> {
        self.rpc.borrow_mut().recoger(&self.b)
    }

    /// `true` si se dejó de hablar con el GSP.
    pub fn muerto(&self) -> bool {
        self.rpc.borrow().muerto.is_some()
    }

    pub fn crear(&self, cliente: u32, padre: u32, objeto: u32, clase: u32, parametros: &Datos) -> Result<Datos, Fallo> {
        const PARAMETROS: usize = 0x20;
        let mut m = Datos::nuevos(PARAMETROS).con(&[
            (0x00, cliente),
            (0x04, padre),
            (0x08, objeto),
            (0x0c, clase),
            (0x14, parametros.largo() as u32),
        ]);
        m.0.extend_from_slice(&parametros.0);
        let mut r = self.rpc.borrow_mut().pedir(&self.b, funcion::CREAR, &m.0, PARAMETROS)?;
        let e = r.n32(0x10);
        if e != 0 {
            return Err(rechazo(e, &format!("crear el objeto {:#x} de clase {:#x}", objeto, clase)));
        }
        r.0.drain(..PARAMETROS);
        r.0.resize(parametros.largo(), 0);
        Ok(r)
    }

    pub fn soltar(&self, cliente: u32, objeto: u32) -> Result<(), Fallo> {
        let m = Datos::nuevos(0x10).con(&[(0, cliente), (8, objeto)]);
        let r = self.rpc.borrow_mut().pedir(&self.b, funcion::SOLTAR, &m.0, 0x10)?;
        match r.n32(0xc) {
            0 => Ok(()),
            e => Err(rechazo(e, &format!("soltar el objeto {:#x}", objeto))),
        }
    }

    /// Da la orden y devuelve el estado y los parámetros, aunque haya fallado:
    /// hay órdenes que dicen en ellos cuánto esperar para repetirla.
    pub fn control_bruto(&self, cliente: u32, objeto: u32, orden: u32, parametros: &Datos) -> Result<(u32, Datos), Fallo> {
        const PARAMETROS: usize = 0x18;
        let mut m =
            Datos::nuevos(PARAMETROS).con(&[(0x00, cliente), (0x04, objeto), (0x08, orden), (0x10, parametros.largo() as u32)]);
        m.0.extend_from_slice(&parametros.0);
        let largo = m.largo();
        let mut r = self.rpc.borrow_mut().pedir(&self.b, funcion::CONTROL, &m.0, largo).map_err(|f| f.en(&format!("la orden {:#010x}", orden)))?;
        let e = r.n32(0x0c);
        r.0.drain(..PARAMETROS);
        r.0.truncate(parametros.largo());
        Ok((e, r))
    }

    pub fn control(&self, cliente: u32, objeto: u32, orden: u32, parametros: &Datos) -> Result<Datos, Fallo> {
        let (e, r) = self.control_bruto(cliente, objeto, orden, parametros)?;
        if e != 0 {
            return Err(rechazo(e, &format!("la orden {:#010x}", orden)));
        }
        Ok(r)
    }

    /// Una orden interna, al subaparato del propio RM.
    pub fn interno(&self, orden: u32, parametros: &Datos) -> Result<Datos, Fallo> {
        let i = self.internos.get();
        self.control(i.cliente, i.subaparato, orden, parametros)
    }

    /// Después de reiniciar el GSP nadie conserva sus objetos.
    pub fn olvidar(&self) {
        self.clientes.set(0);
    }

    /// Un cliente con su aparato y su subaparato.
    pub fn cliente(self: &Rc<Rm>) -> Result<Cliente, Fallo> {
        let numero = self.clientes.get();
        self.clientes.set(numero.wrapping_add(1) & 0xffff);
        let h = CLIENTE | numero;
        let mut p = Datos::nuevos(0x78);
        p.p32(0, h);
        p.p32(4, u32::MAX);
        self.crear(h, h, h, CLASE_CLIENTE, &p).map_err(|f| f.en("crear un cliente del RM"))?;
        let c = Cliente { rm: self.clone(), h, vivo: Cell::new(true) };
        c.crear(h, APARATO, CLASE_APARATO, &Datos::nuevos(0x38).con(&[(4, h)]))?;
        c.crear(APARATO, SUBAPARATO, CLASE_SUBAPARATO, &Datos::nuevos(4))?;
        Ok(c)
    }
}

/// El fallo de un estado del RM.
pub fn rechazo(e: u32, que: &str) -> Fallo {
    let causa = match e {
        0x0f => Causa::Ausente,
        0x51 | 0x1a => Causa::Sistema(Error::SinMemoria),
        0x55 | 0x66 => Causa::Lleno,
        0x56 => Causa::NoSoportado,
        0x65 => Causa::PlazoVencido,
        _ => Causa::Rechazado,
    };
    Fallo::nuevo(causa, format!("{}: el RM contestó {}", que, estado(e)))
}

pub struct Cliente {
    pub rm: Rc<Rm>,
    pub h: u32,
    vivo: Cell<bool>,
}

impl Cliente {
    pub const APARATO: u32 = APARATO;
    pub const SUBAPARATO: u32 = SUBAPARATO;

    pub fn crear(&self, padre: u32, objeto: u32, clase: u32, parametros: &Datos) -> Result<Datos, Fallo> {
        self.rm.crear(self.h, padre, objeto, clase, parametros)
    }

    pub fn soltar(&self, objeto: u32) -> Result<(), Fallo> {
        self.rm.soltar(self.h, objeto)
    }

    pub fn control(&self, objeto: u32, orden: u32, parametros: &Datos) -> Result<Datos, Fallo> {
        self.rm.control(self.h, objeto, orden, parametros)
    }

    /// Una orden al subaparato (`0x2080xxxx`).
    pub fn sub(&self, orden: u32, parametros: &Datos) -> Result<Datos, Fallo> {
        self.control(SUBAPARATO, orden, parametros)
    }

    /// Pide que el GSP avise de `cual` con el objeto `h`.
    pub fn avisar(&self, h: u32, cual: u32) -> Result<(), Fallo> {
        let p = Datos::nuevos(0x18).con(&[(0, self.h), (8, CLASE_EVENTO), (0xc, EVENTO_RM | cual)]);
        self.crear(SUBAPARATO, h, CLASE_EVENTO, &p)?;
        // 2: que siga avisando después de la primera vez.
        self.sub(0x2080_0301, &Datos::nuevos(0x14).con(&[(0, cual), (4, 2)]))?;
        Ok(())
    }

    /// El GSP se reinició: el objeto ya no existe y no hay qué soltar.
    pub fn olvidar(&self) {
        self.vivo.set(false);
    }
}

impl Drop for Cliente {
    fn drop(&mut self) {
        if self.vivo.get() && !self.rm.muerto() {
            // Al soltar no hay a quién contarle; el RM lo limpia al descargarse.
            let _ = self.rm.soltar(self.h, self.h);
        }
    }
}

/// Un aviso de un objeto: de quién, cuál, y lo que trae.
pub fn aviso_de_objeto(e: &Evento) -> Option<(u32, u32, Datos)> {
    const DATOS: usize = 0x1d;
    if e.cual != evento::OBJETO || e.datos.largo() < 0x20 {
        return None;
    }
    Some((e.datos.n32(0), e.datos.n32(4), Datos(e.datos.0[DATOS..].to_vec())))
}
