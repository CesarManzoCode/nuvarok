//! Los chips que se manejan con tablas: cómo se reconocen, los pasos de
//! arranque, lo que enciende y apaga cada camino y dónde está su volumen. Lo que
//! no cabe en una tabla (relojes y formato del enlace I²S, detección de clavija,
//! firmware) va en funciones que la tabla nombra.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use controlador::familias::sonido::Enlace;
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::{Admite, Chip, Clavija, DefPunto, Entorno, Escala};

/// Un paso de una secuencia.
#[derive(Clone, Copy, Debug)]
pub enum Paso {
    /// Escribir `valor` en el registro.
    E(u32, u32),
    /// Cambiar los bits de la máscara: `(registro, máscara, valor)`.
    C(u32, u32, u32),
    /// Esperar tantos milisegundos.
    Ms(u64),
    /// Esperar a que `registro & máscara == valor`, con su plazo en ms.
    Hasta(u32, u32, u32, u64),
    /// Una tanda de `(registro, valor)`.
    T(&'static [(u32, u32)]),
    /// Un verbo HD Audio de 16 bits de carga por SoundWire (Realtek): la parte
    /// alta al registro y la baja a `(registro + 0x1000) | 0x80`.
    V(u32, u16),
    /// Un coeficiente privado Realtek: `(nodo, índice, valor)`.
    I(u8, u8, u16),
    /// Un control de 16 bits SoundWire (MBQ): `(registro, valor)`.
    M(u32, u16),
    /// Cambiar bits de un control de 16 bits: `(registro, máscara, valor)`.
    MC(u32, u16, u16),
}

pub fn verbo(a: &Acceso, registro: u32, valor: u16) -> Result<(), Fallo> {
    a.escribir(registro, u32::from(valor >> 8))?;
    a.escribir((registro + 0x1000) | 0x80, u32::from(valor & 0xff))
}

/// El bit de la dirección que lleva el byte alto de un control de 16 bits.
const MBQ: u32 = 1 << 13;

/// Primero el byte alto y después el bajo, que aplica los dos.
pub fn escribir16(a: &Acceso, registro: u32, valor: u16) -> Result<(), Fallo> {
    a.escribir(registro | MBQ, u32::from(valor >> 8))?;
    a.escribir(registro, u32::from(valor & 0xff))
}

/// Primero el byte bajo, cuya lectura retiene el alto.
pub fn leer16(a: &Acceso, registro: u32) -> Result<u16, Fallo> {
    let bajo = a.leer(registro)?;
    let alto = a.leer(registro | MBQ)?;
    Ok(((alto & 0xff) << 8 | (bajo & 0xff)) as u16)
}

pub fn correr(a: &Acceso, pasos: &[Paso]) -> Result<(), Fallo> {
    for p in pasos {
        match *p {
            Paso::E(r, v) => a.escribir(r, v)?,
            Paso::C(r, m, v) => a.cambiar(r, m, v)?,
            Paso::Ms(ms) => nv::hilo::dormir(Duracion::desde_ms(ms)),
            Paso::Hasta(r, m, v, ms) => {
                a.hasta("el chip no llega al estado esperado", r, m, v, ms)?;
            }
            Paso::T(t) => a.tanda(t)?,
            Paso::V(r, v) => verbo(a, r, v)?,
            Paso::I(nodo, indice, v) => {
                let nodo = u32::from(nodo);
                verbo(a, 0x7500 | nodo, u16::from(indice))?;
                verbo(a, 0x7400 | nodo, v)?;
            }
            Paso::M(r, v) => escribir16(a, r, v)?,
            Paso::MC(r, m, v) => {
                let antes = leer16(a, r)?;
                escribir16(a, r, (antes & !m) | (v & m))?;
            }
        }
    }
    Ok(())
}

/// El volumen de un camino: los campos que lo llevan y cómo cuentan.
pub struct Volumen {
    /// `(registro, máscara del campo ya desplazada)` por canal.
    pub campos: &'static [(u32, u32)],
    pub escala: Escala,
    /// Lo que silencia y lo que vuelve a sonar.
    pub mudo: &'static [Paso],
    pub suena: &'static [Paso],
    /// Cómo se escribe en los que no dejan cambiar un campo: recibe el valor de
    /// la escala y si va en silencio.
    pub escribir: Option<fn(&Acceso, u32, bool) -> Result<(), Fallo>>,
}

pub struct Camino {
    pub def: DefPunto,
    pub encender: &'static [Paso],
    pub apagar: &'static [Paso],
    pub volumen: Option<Volumen>,
}

/// Qué debe leerse en el chip para dar por buena su identidad.
pub struct Identidad {
    pub registro: u32,
    pub mascara: u32,
    pub valores: &'static [u32],
}

pub type Formato = fn(&Acceso, usize, &Enlace, &mut Entorno) -> Result<(), Fallo>;
pub type Detector = fn(&Acceso) -> Result<Clavija, Fallo>;
pub type Carga = fn(&Acceso, &mut Entorno) -> Result<(), Fallo>;

pub struct Tabla {
    pub nombre: &'static str,
    pub amplificador: bool,
    pub admite: Admite,
    /// `false` en los periféricos SoundWire sin máquina de preparación.
    pub prepara_puertos: bool,
    /// Vacío en los que no tienen registro de identidad.
    pub identidad: Option<Identidad>,
    pub arranque: &'static [Paso],
    pub caminos: &'static [Camino],
    pub formato: Option<Formato>,
    pub clavija: Option<Detector>,
    /// Firmware y calibración, tras los pasos de arranque.
    pub carga: Option<Carga>,
    pub apagado: &'static [Paso],
    pub informe: &'static [(&'static str, u32)],
}

/// Lo que comparten las tablas: nada declarado.
pub const BASE: Tabla = Tabla {
    nombre: "",
    amplificador: false,
    admite: crate::chip::CORRIENTES,
    prepara_puertos: true,
    identidad: None,
    arranque: &[],
    caminos: &[],
    formato: None,
    clavija: None,
    carga: None,
    apagado: &[],
    informe: &[],
};

pub struct PorTabla {
    tabla: &'static Tabla,
    puntos: alloc::vec::Vec<DefPunto>,
}

impl PorTabla {
    pub fn nuevo(tabla: &'static Tabla) -> PorTabla {
        PorTabla { tabla, puntos: tabla.caminos.iter().map(|c| c.def).collect() }
    }

    fn camino(&self, punto: usize) -> Result<&'static Camino, Fallo> {
        self.tabla.caminos.get(punto).ok_or_else(|| Fallo::protocolo(format!("el {} no tiene ese camino", self.tabla.nombre)))
    }
}

impl Chip for PorTabla {
    fn nombre(&self) -> String {
        String::from(self.tabla.nombre)
    }

    fn puntos(&self) -> &[DefPunto] {
        &self.puntos
    }

    fn es_amplificador(&self) -> bool {
        self.tabla.amplificador
    }

    fn admite(&self) -> Admite {
        self.tabla.admite
    }

    fn prepara_puertos(&self) -> bool {
        self.tabla.prepara_puertos
    }

    fn arrancar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        if let Some(i) = &self.tabla.identidad {
            let v = a.leer(i.registro).con("leer la identidad")?;
            if !i.valores.contains(&(v & i.mascara)) {
                return Err(Fallo::no_soportado(&format!(
                    "no es un {}: el registro {:#x} dice {:#x}",
                    self.tabla.nombre, i.registro, v
                )));
            }
        }
        correr(a, self.tabla.arranque).con("arranque")?;
        if let Some(carga) = self.tabla.carga {
            carga(a, e)?;
        }
        Ok(())
    }

    fn configurar(&mut self, a: &Acceso, punto: usize, enlace: &Enlace, e: &mut Entorno) -> Result<(), Fallo> {
        match self.tabla.formato {
            Some(f) => f(a, punto, enlace, e),
            None => Ok(()),
        }
    }

    fn activar(&mut self, a: &Acceso, punto: usize, si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        let c = self.camino(punto)?;
        correr(a, if si { c.encender } else { c.apagar })
    }

    fn volumen(&mut self, a: &Acceso, punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let Some(v) = &self.camino(punto)?.volumen else { return Ok(None) };
        let (crudo, decimas) = v.escala.crudo(volumen);
        if let Some(f) = v.escribir {
            f(a, crudo, silencio || volumen == 0)?;
        }
        for &(registro, mascara) in v.campos {
            a.cambiar(registro, mascara, (crudo << mascara.trailing_zeros().min(31)) & mascara)?;
        }
        correr(a, if silencio || volumen == 0 { v.mudo } else { v.suena })?;
        Ok((!v.campos.is_empty() || v.escribir.is_some()).then_some(decimas))
    }

    fn clavija(&mut self, a: &Acceso) -> Result<Option<Clavija>, Fallo> {
        match self.tabla.clavija {
            Some(f) => f(a).map(Some),
            None => Ok(None),
        }
    }

    fn apagar(&mut self, a: &Acceso) -> Result<(), Fallo> {
        correr(a, self.tabla.apagado)
    }

    fn registros_de_informe(&self) -> &[(&'static str, u32)] {
        self.tabla.informe
    }
}
