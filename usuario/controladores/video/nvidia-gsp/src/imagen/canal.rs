//! Los canales de la pantalla: una cola de órdenes en memoria del sistema que
//! el motor de pantalla lee solo, y el del puntero, que se escribe directo.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;

use controlador::pci::dma::{Coherente, barrera};
use controlador::{Causa, Fallo, espera};

use crate::datos::Datos;
use crate::rm::Cliente;

const LARGO: usize = 0x1000;
/// Palabras que se usan: la última es para volver al principio.
const PALABRAS: u32 = LARGO as u32 / 4 - 1;
/// Distancia que se guarda con lo que el motor está leyendo.
const DISTANCIA: u32 = 5;
const PLAZO_US: u64 = 2_000_000;

const SALTO: u32 = 1 << 29;

const PEDIDO_COLA: u32 = 0x2080_0a58;
const EN_SISTEMA: u32 = 1;
const COHERENTE: u32 = 3;

/// Dónde está cada clase de canal en los registros, y su número para la tabla de nombres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cual {
    Nucleo,
    Ventana(u32),
    /// La posición de una ventana, que se cambia aparte.
    Posicion(u32),
    Cursor(u32),
}

impl Cual {
    fn registros(self) -> usize {
        match self {
            Cual::Nucleo => 0x68_0000,
            Cual::Ventana(n) => 0x69_0000 + n as usize * 0x1000,
            Cual::Posicion(n) => 0x6b_0000 + n as usize * 0x1000,
            Cual::Cursor(n) => 0x6d_8000 + n as usize * 0x1000,
        }
    }

    pub fn numero(self) -> u32 {
        match self {
            Cual::Nucleo => 0,
            Cual::Ventana(n) => 1 + n,
            Cual::Posicion(n) => 33 + n,
            Cual::Cursor(n) => 73 + n,
        }
    }

    fn instancia(self) -> u32 {
        match self {
            Cual::Nucleo => 0,
            Cual::Ventana(n) | Cual::Posicion(n) | Cual::Cursor(n) => n,
        }
    }
}

/// Le dice al RM dónde está la cola de un canal; el del puntero no tiene.
fn entregar(c: &Cliente, clase: u32, cual: Cual, cola: Option<&Coherente>) -> Result<(), Fallo> {
    let mut p = Datos::nuevos(0x38);
    if let Some(m) = cola {
        p.p32(0, EN_SISTEMA);
        p.p64(8, m.bus());
        p.p64(0x10, LARGO as u64 - 1);
        p.p32(0x18, 1);
        p.p8(0x24, 1);
        p.p32(0x28, COHERENTE);
    }
    p.p32(0x1c, clase);
    p.p32(0x20, cual.instancia());
    p.p32(0x30, 1);
    c.rm.interno(PEDIDO_COLA, &p).map_err(|f| f.en(&format!("la cola del canal {:?} de la pantalla", cual))).map(|_| ())
}

pub struct Canal {
    cliente: Rc<Cliente>,
    objeto: u32,
    cual: Cual,
    cola: Coherente,
    /// Dónde se escribe, y hasta dónde sabe el motor, en palabras.
    escrito: u32,
    mandado: u32,
    /// Un fallo deja el canal sin uso: lo que siga no tendría sentido.
    roto: Option<Fallo>,
}

impl Canal {
    pub fn nuevo(cliente: &Rc<Cliente>, raiz: u32, clase: u32, cual: Cual) -> Result<Canal, Fallo> {
        let cola = cliente.rm.b.dma.coherente(LARGO)?;
        entregar(cliente, clase, cual, Some(&cola))?;
        let objeto = clase << 16 | cual.instancia();
        let p = Datos::nuevos(0x28).con(&[(0, cual.instancia()), (0x20, 1)]);
        cliente.crear(raiz, objeto, clase, &p).map_err(|f| f.en(&format!("el canal {:?} de la pantalla", cual)))?;
        Ok(Canal { cliente: cliente.clone(), objeto, cual, cola, escrito: 0, mandado: 0, roto: None })
    }

    pub fn numero(&self) -> u32 {
        self.cual.numero()
    }

    /// Por dónde va el motor, en palabras; el registro cuenta bytes.
    fn leido(&self) -> u32 {
        self.cliente.rm.b.r.leer32(self.cual.registros() + 4) / 4
    }

    /// Lugar para `cuantas` palabras seguidas.
    fn lugar(&mut self, cuantas: u32) -> Result<(), Fallo> {
        if cuantas >= PALABRAS {
            return Err(Fallo::nuevo(Causa::Argumento, "demasiadas órdenes juntas para la pantalla"));
        }
        if self.escrito + cuantas >= PALABRAS {
            // El motor no nota un puesto igual a lo leído: que salga del principio.
            if self.leido() == 0 {
                if self.mandado == 0 {
                    self.mandar_hasta(self.escrito);
                }
                if !espera::hasta(PLAZO_US, || self.leido() > 0) {
                    return Err(self.trabado());
                }
            }
            self.cola.escribir(self.escrito as usize * 4, SALTO);
            self.escrito = 0;
            self.mandar_hasta(0);
        }
        let hay = |leido: u32| if leido > self.escrito { (leido - self.escrito).saturating_sub(DISTANCIA) } else { PALABRAS - self.escrito };
        if espera::hasta(PLAZO_US, || hay(self.leido()) >= cuantas) { Ok(()) } else { Err(self.trabado()) }
    }

    fn trabado(&self) -> Fallo {
        let b = &self.cliente.rm.b;
        let excepcion = 0x61_1020 + self.numero() as usize * 12;
        Fallo::plazo(&format!(
            "el canal {:?} de la pantalla no avanza: va por la palabra {} de {}; excepción {:#010x} {:#010x} {:#x}",
            self.cual,
            self.leido(),
            self.mandado,
            b.r.leer32(excepcion),
            b.r.leer32(excepcion + 4),
            b.r.leer32(excepcion + 8)
        ))
    }

    fn mandar_hasta(&mut self, donde: u32) {
        barrera();
        self.cliente.rm.b.r.escribir32(self.cual.registros(), donde * 4);
        self.mandado = donde;
    }

    /// Escribe valores en métodos seguidos desde `metodo`.
    pub fn poner(&mut self, metodo: u32, valores: &[u32]) {
        if self.roto.is_some() {
            return;
        }
        let largo = valores.len() as u32;
        if let Err(f) = self.lugar(largo + 1) {
            self.roto = Some(f);
            return;
        }
        let mut d = self.escrito as usize * 4;
        self.cola.escribir(d, largo << 18 | metodo);
        for v in valores {
            d += 4;
            self.cola.escribir(d, *v);
        }
        self.escrito += largo + 1;
    }

    /// Le da al motor lo escrito.
    pub fn mandar(&mut self) -> Result<(), Fallo> {
        if let Some(f) = &self.roto {
            return Err(f.clone());
        }
        if self.escrito != self.mandado {
            self.mandar_hasta(self.escrito);
        }
        Ok(())
    }

    /// Espera a que el motor haya leído todo.
    pub fn leyo_todo(&self) -> Result<(), Fallo> {
        if espera::hasta(PLAZO_US, || self.leido() == self.mandado) { Ok(()) } else { Err(self.trabado()) }
    }

    pub fn describir(&self) -> String {
        format!(
            "{:?}: escrito {}, mandado {}, leído {}{}",
            self.cual,
            self.escrito,
            self.mandado,
            self.leido(),
            self.roto.as_ref().map_or(String::new(), |f| format!(", roto: {}", f))
        )
    }
}

impl Drop for Canal {
    fn drop(&mut self) {
        if !self.cliente.rm.muerto() {
            // Antes de soltar la cola el motor tiene que dejar de leerla.
            let _ = self.cliente.soltar(self.objeto);
        }
    }
}

/// El canal del puntero de una cabeza.
pub struct Cursor {
    cliente: Rc<Cliente>,
    objeto: u32,
    base: usize,
}

impl Cursor {
    pub fn nuevo(cliente: &Rc<Cliente>, raiz: u32, clase: u32, cabeza: u32) -> Result<Cursor, Fallo> {
        let cual = Cual::Cursor(cabeza);
        entregar(cliente, clase, cual, None)?;
        let objeto = clase << 16 | cabeza;
        cliente
            .crear(raiz, objeto, clase, &Datos::nuevos(0x10).con(&[(0, cabeza)]))
            .map_err(|f| f.en(&format!("el canal {:?} de la pantalla", cual)))?;
        Ok(Cursor { cliente: cliente.clone(), objeto, base: cual.registros() })
    }

    /// Pone la punta en (`x`, `y`); entra en el acto.
    pub fn mover(&self, x: i32, y: i32) -> Result<(), Fallo> {
        let r = &self.cliente.rm.b.r;
        // Lugares libres para órdenes.
        if !espera::hasta(100_000, || r.leer32(self.base + 8) & 0x3f >= 4) {
            return Err(Fallo::plazo("que el puntero acepte órdenes"));
        }
        let corto = |v: i32| v.clamp(-0x8000, 0x7fff) as u32 & 0xffff;
        r.escribir32(self.base + 0x208, corto(y) << 16 | corto(x));
        r.escribir32(self.base + 0x200, 1);
        Ok(())
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        if !self.cliente.rm.muerto() {
            let _ = self.cliente.soltar(self.objeto);
        }
    }
}
