//! Lo común de los módulos de plataforma de cada marca. Un módulo escribe un
//! `Equipo` (qué partes tiene, cómo se leen y se ordenan) y `Marca` pone lo que
//! todos hacen igual: el trait de la familia, el diario, la descripción y
//! volver a mandar al despertar lo que el usuario había fijado, porque el
//! firmware puede olvidarlo al dormir.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::AparatoModulo;
use controlador::buses::concesion::{AcpiConcedido, Concesion, EquipoConcedido};
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::plataforma::{
    Brillo, Clase, ControladorPlataforma, IdParte, Lectura, Magnitud, Novedad, Orden, Parte, Perfil, Perfiles, Rescate, Respuesta, Sensor,
    Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::familias::plataforma::Hijo;
use controlador::remoto::hid::PedidoHid;
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};

/// El número de aviso con que los módulos piden los `Notify` de su aparato.
pub const AVISO: u32 = 0;

/// Las partes de un equipo, cada una con la clave con que su módulo la conoce.
/// Su número es su posición.
pub struct Partes<C: Copy> {
    lista: Vec<(Parte, C)>,
}

impl<C: Copy> Default for Partes<C> {
    fn default() -> Self {
        Partes { lista: Vec::new() }
    }
}

impl<C: Copy> Partes<C> {
    pub fn agregar(&mut self, clase: Clase, nombre: impl Into<String>, clave: C) -> IdParte {
        self.agregar_con_ruta(clase, nombre, String::new(), clave)
    }

    pub fn agregar_con_ruta(&mut self, clase: Clase, nombre: impl Into<String>, ruta: String, clave: C) -> IdParte {
        let id = self.lista.len().min(usize::from(u16::MAX)) as IdParte;
        self.lista.push((Parte { id, clase, nombre: nombre.into(), ruta }, clave));
        id
    }

    pub fn clave(&self, id: IdParte) -> Option<C> {
        self.lista.get(usize::from(id)).map(|p| p.1)
    }

    /// La primera parte de esa clase: a ella se cargan las teclas y los avisos.
    pub fn primera(&self, clase: Clase) -> Option<IdParte> {
        self.lista.iter().find(|p| p.0.clase == clase).map(|p| p.0.id)
    }

    pub fn cuantas(&self) -> IdParte {
        self.lista.len().min(usize::from(u16::MAX)) as IdParte
    }

    pub fn vacia(&self) -> bool {
        self.lista.is_empty()
    }
}

/// Un equipo de una marca.
pub trait Equipo: Send + 'static {
    /// Con qué el módulo distingue sus partes.
    type Clave: Copy + Send + 'static;

    fn partes(&self) -> &Partes<Self::Clave>;

    /// Lo que se dice de él, en líneas.
    fn describir(&self) -> String;

    fn leer(&mut self, clave: Self::Clave) -> Result<Lectura, Fallo>;

    fn ordenar(&mut self, _clave: Self::Clave, _orden: &Orden) -> Result<Respuesta, Fallo> {
        Err(no_admite())
    }

    /// Llegó el aviso `AVISO` u otro que el módulo pidió.
    fn atender(&mut self, _numero: u32, _paquete: &Paquete, _diario: &mut Diario) -> Vec<Suceso> {
        Vec::new()
    }

    /// Antes de dormir: apagar los sucesos del firmware.
    fn dormir(&mut self, _diario: &mut Diario) {}

    /// Al despertar, antes de reponer lo fijado: volver a encender los sucesos.
    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        Ok(())
    }

    fn proximo_plazo(&self) -> i64 {
        i64::MAX
    }

    fn vencer(&mut self, _diario: &mut Diario) -> Vec<Suceso> {
        Vec::new()
    }

    fn rescate(&self) -> Vec<Rescate> {
        Vec::new()
    }

    /// Los aparatos que publica para otros servicios.
    fn hijos(&mut self) -> Vec<Hijo> {
        Vec::new()
    }

    fn hijo_pedir(&mut self, _hijo: u16, _pedido: &PedidoHid) -> Result<Vec<u8>, Fallo> {
        Err(no_admite())
    }

    fn hijo_informes(&mut self) -> Vec<(u16, Vec<u8>)> {
        Vec::new()
    }

    /// Si lo fijado en esta parte se vuelve a mandar al despertar. Lo que es
    /// una acción y no un estado, no.
    fn se_repone(&self, _clave: Self::Clave) -> bool {
        true
    }
}

/// El aparato del ACPI con su concesión, para los módulos que se eligen por
/// `acpi-concedido`.
pub fn concedido(aparato: AparatoModulo) -> Result<AcpiConcedido, Fallo> {
    match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == "acpi-concedido" => conexion
            .downcast::<AcpiConcedido>()
            .map(|c| *c)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "«acpi-concedido» sin el aparato concedido")),
        _ => Err(Fallo::nuevo(Causa::Argumento, "se esperaba el aparato del ACPI con concesión")),
    }
}

/// La concesión del equipo mismo, para los que se eligen por su fabricante.
pub fn del_equipo(aparato: AparatoModulo) -> Result<EquipoConcedido, Fallo> {
    match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == "equipo" => conexion
            .downcast::<EquipoConcedido>()
            .map(|c| *c)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "«equipo» sin su concesión")),
        _ => Err(Fallo::nuevo(Causa::Argumento, "se esperaba el equipo con su concesión")),
    }
}

/// Lo que dice el SMBIOS de un equipo con concesión.
pub fn equipo_smbios(concesion: &dyn Concesion) -> Result<controlador::smbios::Equipo, Fallo> {
    Ok(controlador::smbios::leer(&concesion.smbios()?))
}

/// El controlador de la familia para un `Equipo`.
pub struct Marca<E: Equipo> {
    equipo: E,
    diario: Diario,
    /// Lo último que se mandó bien a cada parte, para reponerlo.
    fijado: Vec<(IdParte, Orden)>,
}

/// Arma el controlador. Sin ninguna parte no hay nada que manejar.
pub fn controlador<E: Equipo>(mut equipo: E, mut diario: Diario) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    if equipo.partes().vacia() && equipo.hijos().is_empty() {
        let mut t = String::from("ninguna de sus funciones contestó");
        for l in diario.lineas() {
            t.push('\n');
            t.push_str(l);
        }
        return Err(Fallo::nuevo(Causa::NoSoportado, t));
    }
    diario.anotar(format!("{} partes", equipo.partes().lista.len()));
    Ok(Box::new(Marca { equipo, diario, fijado: Vec::new() }))
}

/// Si la orden deja algo que el firmware puede perder al dormir. Los
/// ventiladores no: el servicio los devuelve al firmware y los vuelve a pedir.
fn se_repone(orden: &Orden) -> bool {
    matches!(orden, Orden::Brillo(_) | Orden::Luces(_) | Orden::Perfil(_) | Orden::LimiteCarga { .. } | Orden::Interruptor(_))
}

impl<E: Equipo> Comun for Marca<E> {
    fn describir(&self) -> String {
        self.equipo.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        self.equipo.dormir(&mut self.diario);
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.equipo.despertar(&mut self.diario)?;
        let mut notas = Vec::new();
        for (parte, orden) in &self.fijado {
            let Some(clave) = self.equipo.partes().clave(*parte) else { continue };
            if let Err(f) = self.equipo.ordenar(clave, orden) {
                let linea = format!("no se pudo reponer {:?}: {}", orden, f);
                self.diario.avisar(linea.clone());
                notas.push(linea);
            }
        }
        Ok(Reanudacion { notas, ..Reanudacion::default() })
    }
}

impl<E: Equipo> ControladorPlataforma for Marca<E> {
    fn partes(&self) -> Vec<Parte> {
        self.equipo.partes().lista.iter().map(|p| p.0.clone()).collect()
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let clave = self.equipo.partes().clave(parte).ok_or_else(|| sin_parte(parte))?;
        self.equipo.leer(clave)
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let clave = self.equipo.partes().clave(parte).ok_or_else(|| sin_parte(parte))?;
        let respuesta = self.equipo.ordenar(clave, &orden)?;
        if se_repone(&orden) && self.equipo.se_repone(clave) {
            self.fijado.retain(|(p, o)| *p != parte || core::mem::discriminant(o) != core::mem::discriminant(&orden));
            self.fijado.push((parte, orden));
        }
        Ok(respuesta)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        let sucesos = self.equipo.atender(numero, paquete, &mut self.diario);
        // Lo que el usuario cambia con una tecla manda sobre lo que había fijado.
        for s in &sucesos {
            if s.que == Novedad::Cambio {
                self.fijado.retain(|(p, _)| *p != s.parte);
            }
        }
        sucesos
    }

    fn proximo_plazo(&self) -> i64 {
        self.equipo.proximo_plazo()
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let sucesos = self.equipo.vencer(&mut self.diario);
        // Lo que se deshizo solo ya no se repone.
        for s in &sucesos {
            if s.que == Novedad::Cambio {
                self.fijado.retain(|(p, _)| *p != s.parte);
            }
        }
        sucesos
    }

    fn rescate(&self) -> Vec<Rescate> {
        self.equipo.rescate()
    }

    fn hijos(&mut self) -> Vec<Hijo> {
        self.equipo.hijos()
    }

    fn hijo_pedir(&mut self, hijo: u16, pedido: &PedidoHid) -> Result<Vec<u8>, Fallo> {
        self.equipo.hijo_pedir(hijo, pedido)
    }

    fn hijo_informes(&mut self) -> Vec<(u16, Vec<u8>)> {
        self.equipo.hijo_informes()
    }
}

fn sin_parte(parte: IdParte) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("no hay una parte {}", parte))
}

/// Una orden que la parte no admite.
pub fn no_admite() -> Fallo {
    Fallo::no_soportado("esa orden en esta parte")
}

/// Un valor que no está entre los admitidos.
pub fn fuera(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("{}: fuera de lo que admite el aparato", que))
}

// --- Lecturas ----------------------------------------------------------------------------------

/// El entero de 32 bits en `en` de un búfer del firmware.
pub fn le32(b: &[u8], en: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(en..en.checked_add(4)?)?.try_into().ok()?))
}

pub fn le16(b: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(en..en.checked_add(2)?)?.try_into().ok()?))
}

/// Las palabras de 32 bits seguidas, como búfer de entrada de un método.
pub fn palabras(p: &[u32]) -> Vec<u8> {
    p.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// El entero de un valor del firmware: el entero mismo o los primeros bytes (ocho
/// como mucho) de un búfer.
pub fn entero(v: &Valor) -> Result<u64, Fallo> {
    match v {
        Valor::Entero(n) => Ok(*n),
        Valor::Bytes(b) if !b.is_empty() => Ok(b.iter().take(8).rev().fold(0, |a, &x| (a << 8) | u64::from(x))),
        otro => Err(Fallo::protocolo(format!("se esperaba un entero y vino {:?}", otro))),
    }
}

pub fn bytes(v: Valor) -> Result<Vec<u8>, Fallo> {
    match v {
        Valor::Bytes(b) => Ok(b),
        otro => Err(Fallo::protocolo(format!("se esperaba un búfer y vino {:?}", otro))),
    }
}

/// Evalúa un método con enteros y espera un entero.
pub fn metodo(acpi: &dyn AparatoAcpi, nombre: &str, argumentos: &[u64]) -> Result<u64, Fallo> {
    let argumentos: Vec<Valor> = argumentos.iter().map(|&n| Valor::Entero(n)).collect();
    entero(&acpi.evaluar(nombre, &argumentos)?)
}

/// El número de un `Notify`.
pub fn aviso(paquete: &Paquete) -> u32 {
    (paquete.datos[0] & 0xff) as u32
}

pub fn suceso(parte: IdParte, que: Novedad) -> Suceso {
    Suceso { parte, que }
}

pub fn sensor(magnitud: Magnitud, valor: i64) -> Lectura {
    Lectura::Sensor(Sensor { magnitud, valor: Some(valor), ..Sensor::default() })
}

pub fn temperatura_c(grados: i64) -> Lectura {
    sensor(Magnitud::Temperatura, grados.saturating_mul(1000))
}

pub fn giro(rpm: u64) -> Lectura {
    sensor(Magnitud::Giro, i64::try_from(rpm).unwrap_or(i64::MAX))
}

/// Un brillo de niveles seguidos, de 0 a `maximo`.
pub fn niveles(actual: u32, maximo: u32) -> Lectura {
    let niveles: Vec<u32> = (0..=maximo.min(255)).collect();
    Lectura::Brillo(Brillo { actual, niveles, ..Brillo::default() })
}

/// Perfiles de una tabla (perfil, código del firmware).
pub fn perfiles(tabla: &[(Perfil, u32)], codigo: u32) -> Lectura {
    let actual = tabla.iter().find(|p| p.1 == codigo).map_or(Perfil::Personalizado, |p| p.0);
    Lectura::Perfiles(Perfiles { disponibles: tabla.iter().map(|p| p.0).collect(), actual })
}

/// El código de un perfil en la tabla.
pub fn codigo_de(tabla: &[(Perfil, u32)], perfil: Perfil) -> Result<u32, Fallo> {
    tabla.iter().find(|p| p.0 == perfil).map(|p| p.1).ok_or_else(|| fuera("perfil"))
}
