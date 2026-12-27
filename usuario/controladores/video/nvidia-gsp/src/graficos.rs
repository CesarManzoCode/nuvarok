//! El motor de gráficos: la memoria que guarda el estado de cada contexto y el
//! canal con todas sus clases. El estado inicial lo arma el RM una vez, con un
//! canal de prueba que se suelta enseguida.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use controlador::Fallo;

use crate::cola::{Canal, Compartido, Motores, PLAZO_US, Pedido, Tanda, Tipo};
use crate::datos::Datos;
use crate::memoria::{BuferVideo, GRANDE, PAGINA, Video};
use crate::mmu::{Espacio, Permisos};
use crate::rm::{Cliente, Rm};

/// En qué subcanal va cada clase.
pub const DIBUJO: u32 = 0;
pub const COMPUTO: u32 = 1;
pub const EN_LINEA: u32 = 2;
pub const DOS_D: u32 = 3;
pub const COPIA: u32 = 4;

/// Dónde va el estado en cada espacio: los motores lo nombran con 40 bits.
pub const ESTADO: u64 = FIN_ESTADO - (4 << 30);
pub const FIN_ESTADO: u64 = 1 << 40;

mod pieza {
    pub const PRINCIPAL: u16 = 0;
    pub const PARCHES: u16 = 2;
    pub const PAQUETES: u16 = 3;
    pub const PAGINAS: u16 = 4;
    pub const ATRIBUTOS: u16 = 5;
    pub const VERTICES: u16 = 6;
    pub const SUCESOS: u16 = 9;
    pub const ACCESOS: u16 = 0xa;
    pub const ACCESOS_LIBRES: u16 = 0xb;
}

/// Una parte del estado.
#[derive(Clone, Copy, Debug)]
struct Pieza {
    cual: u16,
    largo: u64,
    alineacion: u64,
    /// Una para todos los contextos.
    comun: bool,
    /// La llena el RM.
    inicial: bool,
    solo_leer: bool,
}

/// Qué entrada de la tabla del RM es cada pieza, y si es común, inicial o de
/// solo lectura.
const TABLA: [(usize, u16, bool, bool, bool); 8] = [
    (0x00, pieza::PRINCIPAL, false, true, false),
    (0x10, pieza::PARCHES, false, true, false),
    (0x11, pieza::PAQUETES, true, false, false),
    (0x12, pieza::PAGINAS, true, false, false),
    (0x13, pieza::ATRIBUTOS, true, false, false),
    (0x14, pieza::VERTICES, true, false, false),
    (0x17, pieza::SUCESOS, true, true, false),
    (0x18, pieza::ACCESOS, true, true, true),
];

/// Un canal de gráficos con su estado. El canal se suelta antes que la memoria.
pub struct Contexto {
    pub canal: Canal,
    memoria: Vec<Rc<BuferVideo>>,
    con_copia: bool,
}

pub struct Graficos {
    rm: Rc<Rm>,
    video: Rc<Video>,
    motores: Rc<Motores>,
    piezas: Vec<Pieza>,
    comunes: BTreeMap<u16, Rc<BuferVideo>>,
    /// En las Turing grandes, el contexto con que el RM limpia la memoria del motor.
    limpiador: Option<Contexto>,
}

fn leer_piezas(rm: &Rm) -> Result<Vec<Pieza>, Fallo> {
    let d = rm.interno(0x2080_0a32, &Datos::nuevos(0x680)).map_err(|f| f.en("el tamaño del estado de gráficos"))?;
    let mut piezas = Vec::new();
    for (entrada, cual, comun, inicial, solo_leer) in TABLA {
        let mut largo = u64::from(d.n32(entrada * 8));
        if largo == 0 {
            continue;
        }
        if cual == pieza::PRINCIPAL {
            // Detrás van los encabezados de los subcontextos.
            largo = largo.next_multiple_of(PAGINA) + 64 * PAGINA;
        }
        let alineacion = match cual {
            pieza::ATRIBUTOS => largo.next_power_of_two().max(PAGINA),
            _ if largo >= GRANDE => GRANDE,
            _ if largo >= 0x1_0000 => 0x1_0000,
            _ => PAGINA,
        };
        let p = Pieza { cual, largo, alineacion, comun, inicial, solo_leer };
        piezas.push(p);
        if cual == pieza::ACCESOS {
            piezas.push(Pieza { cual: pieza::ACCESOS_LIBRES, ..p });
        }
    }
    if !piezas.iter().any(|p| p.cual == pieza::PRINCIPAL) {
        return Err(Fallo::protocolo("el RM no dice cuánto mide el estado de gráficos"));
    }
    Ok(piezas)
}

impl Graficos {
    pub fn nuevo(rm: &Rc<Rm>, video: &Rc<Video>, motores: &Rc<Motores>) -> Result<Graficos, Fallo> {
        let piezas = leer_piezas(rm)?;
        let mut g = Graficos { rm: rm.clone(), video: video.clone(), motores: motores.clone(), piezas, comunes: BTreeMap::new(), limpiador: None };
        let primero = g.preparar(None, true).map_err(|f| f.en("el estado inicial de gráficos"))?;
        // El RM ya se quedó con una copia de lo que armó.
        drop(primero);
        if matches!(rm.b.chip.numero, 0x162 | 0x164 | 0x166) {
            let c = g.preparar(None, false).map_err(|f| f.en("el contexto que limpia"))?;
            c.canal.cliente().sub(0x2080_0a46, &Datos::nuevos(1)).map_err(|f| f.en("el contexto que limpia"))?;
            g.limpiador = Some(c);
        }
        Ok(g)
    }

    /// Un canal con su estado y la clase 3D, que es la que lo termina de armar.
    /// El `primero` reserva también lo común.
    fn preparar(&mut self, donde: Option<(&Compartido, u64, bool)>, primero: bool) -> Result<Contexto, Fallo> {
        let motor = self.motores.primero(Tipo::Graficos).ok_or_else(|| Fallo::no_soportado("esta gráfica no tiene motor de gráficos"))?;
        let (espacio, va, privado) = match donde {
            Some((e, va, privado)) => (e.clone(), Some(va), privado),
            None => (Rc::new(RefCell::new(Espacio::nuevo(&self.rm, &self.video)?)), None, primero),
        };
        let canal = Canal::nuevo(&self.rm, &self.video, &self.motores, &espacio, &Pedido { motor, va, privado })?;
        let mut c = Contexto { canal, memoria: Vec::new(), con_copia: false };
        self.entregar_estado(&espacio, &mut c, primero)?;
        c.canal.crear(self.rm.b.chip.clases.tres_d, &Datos::nuevos(0))?;
        Ok(c)
    }

    /// Reserva y mapea las piezas, y le dice al RM dónde están.
    fn entregar_estado(&mut self, espacio: &Compartido, c: &mut Contexto, primero: bool) -> Result<(), Fallo> {
        let mut p = Datos::nuevos(0x230);
        p.p32(0x00, 1);
        p.p32(0x0c, c.canal.cliente().h);
        p.p32(0x10, c.canal.objeto());
        let mut va = ESTADO;
        let mut cuantas = 0u32;
        for x in &self.piezas {
            let nueva = primero || !x.comun;
            // Solo el primero lleva el mapa de accesos que no se restringe.
            if !nueva && x.cual == pieza::ACCESOS_LIBRES {
                continue;
            }
            let bufer = match self.comunes.get(&x.cual).filter(|_| !nueva) {
                Some(b) => b.clone(),
                None => {
                    let alineacion = x.alineacion.min(GRANDE);
                    let b = if x.inicial { self.video.reservar(x.largo, alineacion)? } else { self.video.reservar_oculta(x.largo, alineacion)? };
                    Rc::new(b)
                }
            };
            let inicial = x.inicial && nueva;
            let sin_mapa = nueva && x.cual == pieza::ACCESOS;
            let e = 0x30 + cuantas as usize * 0x20;
            if !sin_mapa {
                va = va.next_multiple_of(x.alineacion);
                if va + bufer.largo() > FIN_ESTADO {
                    return Err(Fallo::protocolo(format!("el estado de gráficos no entra en su lugar: {:?}", self.piezas)));
                }
                espacio.borrow_mut().mapear_video(va, &bufer, Permisos { escribir: !x.solo_leer, privado: true })?;
                p.p64(e + 8, va);
                va += bufer.largo();
            }
            if inicial {
                p.p64(e, bufer.inicio());
                p.p64(e + 0x10, x.largo);
                // En la memoria de video.
                p.p32(e + 0x18, 4);
            }
            p.p16(e + 0x1c, x.cual);
            p.p8(e + 0x1e, u8::from(inicial));
            p.p8(e + 0x1f, u8::from(sin_mapa));
            cuantas += 1;
            if x.comun && primero {
                self.comunes.insert(x.cual, bufer.clone());
            }
            c.memoria.push(bufer);
        }
        p.p32(0x28, cuantas);
        self.video.asentar();
        c.canal.cliente().sub(0x2080_012b, &p).map_err(|f| f.en("entregar el estado de gráficos")).map(|_| ())
    }

    /// Un contexto completo en `espacio`, con su anillo en `va`.
    pub fn abrir(&mut self, espacio: &Compartido, va: u64, privado: bool) -> Result<Contexto, Fallo> {
        let mut c = self.preparar(Some((espacio, va, privado)), false)?;
        let k = self.rm.b.chip.clases;
        let mut t = Tanda::nueva();
        t.poner(DIBUJO, 0, &[k.tres_d]);
        for (subcanal, clase) in [(COMPUTO, k.computo), (EN_LINEA, k.en_linea), (DOS_D, k.dos_d)] {
            c.canal.crear(clase, &Datos::nuevos(0))?;
            t.poner(subcanal, 0, &[clase]);
        }
        if let Some(m) = self.motores.copia_de(c.canal.motor.lista) {
            c.canal.crear(k.copia, &Canal::de_copia(&m))?;
            t.poner(COPIA, 0, &[k.copia]);
            c.con_copia = true;
        }
        let marca = c.canal.mandar(&t.palabras)?;
        c.canal.esperar(marca, PLAZO_US).map_err(|f| f.en("la primera tanda de gráficos"))?;
        Ok(c)
    }
}

impl Contexto {
    /// Tiene un motor de copia en el mismo canal.
    pub fn con_copia(&self) -> bool {
        self.con_copia
    }
}

impl Drop for Graficos {
    fn drop(&mut self) {
        if let Some(c) = self.limpiador.take() {
            if !self.rm.muerto() {
                let mut p = Datos::nuevos(1);
                p.p8(0, 1);
                let _ = c.canal.cliente().control(Cliente::SUBAPARATO, 0x2080_0a46, &p);
            }
        }
    }
}
