//! Las órdenes del motor de video. VCN 1 a 3 decodifican por un anillo de
//! escrituras de registros (paquetes PKT0); desde VCN 4 hay una cola única
//! cuyos trabajos son búferes de órdenes. En las dos la terminación escribe un
//! número en una palabra de memoria, que se mira por sondeo.

use alloc::vec::Vec;

use super::generacion::Generacion;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{limpiar, poner32, sacar32};
use crate::interfaz::{Bufer, R};

/// Palabras del anillo; las dos clases lo llenan con trabajos mucho menores.
pub const PALABRAS: u32 = 1024;
/// Lo que ocupa la memoria del anillo, en bytes.
pub const BYTES: u32 = PALABRAS * 4;

/// Órdenes del anillo de decodificación; desde VCN 2 llevan el bit del que las
/// manda.
const DEL_CONTROLADOR: u32 = 0x8000_0000;
const VALLA: u32 = 0x0;
const AVISO: u32 = 0x1;
const EMPIEZA: u32 = 0xa;
const TERMINA: u32 = 0xb;
/// Búfer de órdenes con su espacio de direcciones, el 0.
const IB_CON_ESPACIO: u32 = 0x102;
/// Órdenes del anillo de codificación de VCN 1 a 3.
const COD_FIN: u32 = 0x1;
const COD_IB: u32 = 0x2;
const COD_VALLA: u32 = 0x3;
/// Órdenes de la cola.
const COLA_FIN: u32 = 0x1;
const COLA_IB: u32 = 0x2;
const COLA_VALLA: u32 = 0x3;
const COLA_AVISO: u32 = 0x4;

/// Paquete de la cola única: qué motor lee el búfer de órdenes.
const INFO_DEL_MOTOR: u32 = 0x3000_0001;
const MOTOR_DECODIFICA: u32 = 0x3;
const MOTOR_CODIFICA: u32 = 0x2;
/// Paquete con los búferes de un cuadro, y su largo en palabras.
const BUFERES_DE_CUADRO: u32 = 0x1;
const CAMPOS_DE_BUFERES: usize = 33;

/// Qué es cada búfer que se le entrega al motor para un cuadro.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Clase {
    Sesion,
    Mensaje,
    Referencias,
    Contexto,
    Escalado,
    Probabilidades,
    Retorno,
    Flujo,
    Destino,
}

impl Clase {
    /// El número de orden del anillo.
    fn orden(self) -> u32 {
        match self {
            Clase::Mensaje => 0x0,
            Clase::Referencias => 0x1,
            Clase::Destino => 0x2,
            Clase::Retorno => 0x3,
            Clase::Probabilidades => 0x4,
            Clase::Sesion => 0x5,
            Clase::Flujo => 0x100,
            Clase::Escalado => 0x204,
            Clase::Contexto => 0x206,
        }
    }

    /// Su bit en la lista de búferes que acompañan a un cuadro.
    pub fn bit(self) -> u32 {
        self.campo().0
    }

    /// En la cola única: su bit en la palabra de los que van y la palabra de
    /// su dirección alta (la baja es la siguiente).
    fn campo(self) -> (u32, usize) {
        match self {
            Clase::Mensaje => (0x1, 1),
            Clase::Referencias => (0x2, 3),
            Clase::Destino => (0x8, 5),
            Clase::Sesion => (0x10_0000, 7),
            Clase::Flujo => (0x4, 9),
            Clase::Contexto => (0x800, 11),
            Clase::Retorno => (0x10, 13),
            Clase::Probabilidades => (0x1000, 17),
            Clase::Escalado => (0x200, 21),
        }
    }
}

/// Los registros que escribe el anillo de decodificación, como los ve él.
#[derive(Clone, Copy)]
pub struct Internos {
    dato0: u32,
    dato1: u32,
    orden: u32,
    arrancar: u32,
    contexto: u32,
    nada: u32,
}

impl Internos {
    /// `base` es la del segmento 1 del bloque, que VCN 1 usa en el anillo.
    pub fn de(generacion: Generacion, base: u32) -> Internos {
        match generacion {
            Generacion::Uvd7 | Generacion::V1 => Internos {
                dato0: base + 0x3c4,
                dato1: base + 0x3c5,
                orden: base + 0x3c3,
                arrancar: base + 0x3c6,
                contexto: base + 0x5bd,
                nada: base + 0x3ff,
            },
            Generacion::V2 => {
                Internos { dato0: 0x504, dato1: 0x505, orden: 0x503, arrancar: 0x506, contexto: 0x1fd, nada: 0x53f }
            }
            _ => Internos { dato0: 0x10, dato1: 0x11, orden: 0x0f, arrancar: 0x26d, contexto: 0x27, nada: 0x29 },
        }
    }
}

fn paquete(a: &mut Vec<u32>, registro: u32, valor: u32) {
    a.push(registro & 0xffff);
    a.push(valor);
}

/// Antepone a unas órdenes de codificar lo que la cola única pide: el motor
/// que las lee y el largo en bytes de todo el búfer.
pub fn para_la_cola(ordenes: &[u32]) -> Vec<u32> {
    let mut ib = alloc::vec![0x10, INFO_DEL_MOTOR, MOTOR_CODIFICA, 0];
    ib.extend_from_slice(ordenes);
    ib[3] = ib.len() as u32 * 4;
    ib
}

/// El búfer de órdenes de un cuadro para la cola única.
fn ordenes_de_cola(buferes: &[(Clase, u64)]) -> Vec<u32> {
    let mut campos = [0u32; CAMPOS_DE_BUFERES];
    for &(clase, direccion) in buferes {
        let (bit, i) = clase.campo();
        campos[0] |= bit;
        campos[i] = (direccion >> 32) as u32;
        campos[i + 1] = direccion as u32;
    }
    // Cabecera: el motor y el largo en bytes del búfer entero.
    let mut ib = alloc::vec![0x10, INFO_DEL_MOTOR, MOTOR_DECODIFICA, 0];
    ib.extend([(CAMPOS_DE_BUFERES as u32 + 2) * 4, BUFERES_DE_CUADRO]);
    ib.extend(campos);
    ib[3] = ib.len() as u32 * 4;
    ib
}

pub struct Anillo {
    memoria: BuferVideo,
    /// La palabra donde el motor deja el número del trabajo hecho.
    valla: BuferVideo,
    /// El búfer de órdenes de la cola única.
    ib: BuferVideo,
    escrito: u32,
    numero: u32,
}

impl Anillo {
    pub fn nuevo(memorias: &Memorias) -> R<Anillo> {
        Ok(Anillo {
            memoria: memorias.reservar_video(BYTES as usize, 4096)?,
            valla: memorias.reservar_video(4096, 4096)?,
            ib: memorias.reservar_video(4096, 4096)?,
            escrito: 0,
            numero: 0,
        })
    }

    pub fn direccion(&self) -> u64 {
        self.memoria.direccion()
    }

    /// Al programar otra vez el anillo, sus punteros vuelven a `desde`.
    pub fn reiniciar(&mut self, desde: u32) {
        limpiar(&self.memoria, 0, self.memoria.largo());
        poner32(&self.valla, 0, 0);
        self.escrito = desde % PALABRAS;
        self.numero = 0;
    }

    fn escribir(&mut self, palabras: &[u32]) {
        for p in palabras {
            poner32(&self.memoria, self.escrito as usize * 4, *p);
            self.escrito = (self.escrito + 1) % PALABRAS;
        }
    }

    fn siguiente(&mut self) -> u32 {
        self.numero = self.numero.wrapping_add(1).max(1);
        self.numero
    }

    /// Un trabajo de VCN 1 a 3: los búferes se entregan escribiendo registros.
    /// `arrancar` lo da por completo al motor (los cuadros; no la sesión).
    /// `marcado`: si el trabajo lleva órdenes de empezar y terminar (VCN; UVD
    /// no las tiene).
    pub fn decodificacion(&mut self, r: Internos, kmd: bool, marcado: bool, buferes: &[(Clase, u64)], arrancar: bool) -> u32 {
        let marca = if kmd { DEL_CONTROLADOR } else { 0 };
        let numero = self.siguiente();
        let mut a = Vec::new();
        if marcado {
            paquete(&mut a, r.dato0, 0);
            paquete(&mut a, r.orden, marca | EMPIEZA << 1);
        }
        for &(clase, direccion) in buferes {
            paquete(&mut a, r.dato0, direccion as u32);
            paquete(&mut a, r.dato1, (direccion >> 32) as u32);
            paquete(&mut a, r.orden, clase.orden() << 1);
        }
        if arrancar {
            paquete(&mut a, r.arrancar, 1);
        }
        let valla = self.valla.direccion();
        paquete(&mut a, r.contexto, numero);
        paquete(&mut a, r.dato0, valla as u32);
        paquete(&mut a, r.dato1, (valla >> 32) as u32 & 0xff);
        paquete(&mut a, r.orden, marca | VALLA << 1);
        paquete(&mut a, r.dato0, 0);
        paquete(&mut a, r.dato1, 0);
        paquete(&mut a, r.orden, marca | AVISO << 1);
        if marcado {
            paquete(&mut a, r.orden, marca | TERMINA << 1);
        }
        // El anillo avanza de 16 en 16 palabras.
        while a.len() % 16 != 0 {
            paquete(&mut a, r.nada, 0);
        }
        self.escribir(&a);
        numero
    }

    /// Un trabajo de la cola única.
    pub fn cola(&mut self, buferes: &[(Clase, u64)]) -> u32 {
        let ib = ordenes_de_cola(buferes);
        for (i, p) in ib.iter().enumerate() {
            poner32(&self.ib, i * 4, *p);
        }
        self.cola_con(self.ib.direccion(), ib.len() as u32)
    }

    /// Un trabajo de la cola única con un búfer de órdenes ya escrito.
    pub fn cola_con(&mut self, ib_en: u64, largo: u32) -> u32 {
        let numero = self.siguiente();
        let valla = self.valla.direccion();
        let mut a = alloc::vec![
            COLA_IB,
            0,
            ib_en as u32,
            (ib_en >> 32) as u32,
            largo,
            COLA_VALLA,
            valla as u32,
            (valla >> 32) as u32,
            numero,
            COLA_AVISO,
            COLA_FIN,
        ];
        a.resize(a.len().next_multiple_of(64), 0);
        self.escribir(&a);
        numero
    }

    /// Un trabajo del anillo de codificación de VCN 1 a 3.
    pub fn codificacion(&mut self, ib_en: u64, largo: u32) -> u32 {
        self.anillo_de_codificar(COD_IB, ib_en, largo)
    }

    /// El mismo trabajo en los anillos del VCE y de UVD 7, que dicen con qué
    /// espacio de direcciones va el búfer.
    pub fn codificacion_con_espacio(&mut self, ib_en: u64, largo: u32) -> u32 {
        self.anillo_de_codificar(IB_CON_ESPACIO, ib_en, largo)
    }

    fn anillo_de_codificar(&mut self, orden: u32, ib_en: u64, largo: u32) -> u32 {
        let numero = self.siguiente();
        let valla = self.valla.direccion();
        let mut a = alloc::vec![
            orden,
            0,
            ib_en as u32,
            (ib_en >> 32) as u32,
            largo,
            COD_VALLA,
            valla as u32,
            (valla >> 32) as u32,
            numero,
            COD_FIN,
        ];
        // Ceros: no hacen nada.
        a.resize(a.len().next_multiple_of(64), 0);
        self.escribir(&a);
        numero
    }

    /// El puntero de escritura que se le avisa al motor.
    pub fn escritura(&self) -> u32 {
        self.escrito
    }

    /// El número del último trabajo hecho.
    pub fn hecho(&self) -> u32 {
        sacar32(&self.valla, 0)
    }
}
