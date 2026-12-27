//! El controlador de plataforma de un Super I/O: cada módulo pone un `Monitor`
//! (cómo se leen sus sensores, se mandan sus ventiladores y se arma su
//! vigilante) y esto hace lo demás.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::PuertosEs;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Magnitud, Mando, Orden, OrdenVigilante, Parte, Rescate, Respuesta, Sensor, Ventilador,
    Vigilante,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};

/// Los registros del monitor: un índice y detrás el dato.
pub struct Indexado {
    pub puertos: Box<dyn PuertosEs>,
    /// El puerto del índice, para el rescate.
    pub base: u16,
}

impl Indexado {
    pub fn leer(&self, registro: u8) -> Result<u8, Fallo> {
        self.puertos.escribir8(0, registro)?;
        self.puertos.leer8(1)
    }

    pub fn escribir(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(0, registro)?;
        self.puertos.escribir8(1, valor)
    }

    /// Las dos escrituras de `registro = valor`, para el rescate.
    pub fn rescate(&self, registro: u8, valor: u8) -> [Rescate; 2] {
        [Rescate::Puerto { puerto: self.base, valor: registro }, Rescate::Puerto { puerto: self.base.wrapping_add(1), valor }]
    }
}

/// Una parte de sensores o ventiladores, en la numeración de su monitor.
#[derive(Clone, Debug)]
pub struct Canal {
    pub clase: Clase,
    pub nombre: String,
}

impl Canal {
    pub fn sensor(nombre: impl Into<String>) -> Canal {
        Canal { clase: Clase::Sensor, nombre: nombre.into() }
    }

    pub fn ventilador(nombre: impl Into<String>) -> Canal {
        Canal { clase: Clase::Ventilador, nombre: nombre.into() }
    }
}

/// Lo que mide un canal de sensor.
pub fn lectura(magnitud: Magnitud, valor: Option<i64>) -> Lectura {
    Lectura::Sensor(Sensor { magnitud, valor, ..Sensor::default() })
}

/// Lo que hay de un ventilador: su giro, el ciclo (de 0 a 255) y si lo manda el
/// sistema.
pub fn ventilador(rpm: Option<u32>, ciclo: u8, manual: bool) -> Lectura {
    let porciento = ((u32::from(ciclo) * 100 + 127) / 255) as u8;
    Lectura::Ventilador(Ventilador { rpm, porciento: Some(porciento), encendido: ciclo != 0, manual, niveles: Vec::new() })
}

/// De 0 a 100 a 0..255.
pub fn ciclo(porciento: u8) -> u8 {
    ((u32::from(porciento.min(100)) * 255 + 50) / 100) as u8
}

pub trait Monitor: Send {
    fn chip(&self) -> String;
    /// Los sensores y ventiladores; vacío si el monitor no se puede tocar.
    fn canales(&self) -> Vec<Canal>;
    fn leer(&mut self, canal: usize) -> Result<Lectura, Fallo>;
    /// Pone un ventilador en manual con ese porcentaje, o lo devuelve como
    /// estaba al arrancar.
    fn mandar(&mut self, canal: usize, mando: Mando) -> Result<(), Fallo>;
    /// El plazo mínimo y máximo del vigilante, si tiene.
    fn plazos(&self) -> Option<(u32, u32)>;
    /// Lo que se lee del vigilante.
    fn vigilante(&mut self) -> Result<Vigilante, Fallo>;
    /// Arma, late o para. Devuelve el plazo que quedó puesto.
    fn ordenar_vigilante(&mut self, orden: OrdenVigilante) -> Result<u32, Fallo>;
    /// Tras despertar: deja el chip como lo necesita.
    fn reponer(&mut self) -> Result<Vec<String>, Fallo>;
    /// Lo que devuelve los ventiladores al firmware si el proceso muere.
    fn rescate(&self) -> Vec<Rescate>;
    /// `false` si el chip dejó de contestar.
    fn presente(&self) -> bool;
}

pub struct Controlador<M: Monitor + 'static> {
    monitor: M,
    canales: Vec<Canal>,
    /// Los que el sistema tiene en manual.
    mandados: Vec<(usize, u8)>,
    /// El plazo del vigilante armado.
    armado: Option<u32>,
    diario: Diario,
}

impl<M: Monitor + 'static> Controlador<M> {
    pub fn nuevo(monitor: M, diario: Diario) -> Box<dyn ControladorPlataforma> {
        let canales = monitor.canales();
        Box::new(Controlador { monitor, canales, mandados: Vec::new(), armado: None, diario })
    }

    fn parte_vigilante(&self) -> Option<usize> {
        self.monitor.plazos().map(|_| self.canales.len())
    }

    fn soltar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for (canal, _) in &self.mandados {
            if let Err(f) = self.monitor.mandar(*canal, Mando::Firmware) {
                notas.push(format!("el ventilador {} no volvió al firmware: {}", canal, f));
            }
        }
        if self.armado.is_some()
            && let Err(f) = self.monitor.ordenar_vigilante(OrdenVigilante::Parar)
        {
            notas.push(format!("no se pudo parar el vigilante: {}", f));
        }
        notas
    }
}

impl<M: Monitor + 'static> Drop for Controlador<M> {
    fn drop(&mut self) {
        for nota in self.soltar() {
            self.diario.avisar(nota);
        }
    }
}

impl<M: Monitor + 'static> Comun for Controlador<M> {
    fn describir(&self) -> String {
        format!(
            "{}: {} sensores y ventiladores, vigilante {}\n",
            self.monitor.chip(),
            self.canales.len(),
            match (self.monitor.plazos(), self.armado) {
                (None, _) => String::from("no hay"),
                (Some(_), Some(s)) => format!("armado a {} s", s),
                (Some(_), None) => String::from("parado"),
            }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        !self.monitor.presente()
    }

    fn suspender(&mut self) -> Vec<String> {
        // Lo mandado se recuerda para reponerlo.
        self.soltar()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = self.monitor.reponer()?;
        // Los ventiladores los vuelve a mandar el servicio.
        self.mandados.clear();
        if let Some(s) = self.armado {
            self.monitor.ordenar_vigilante(OrdenVigilante::Armar(s))?;
            notas.push(format!("vigilante armado otra vez a {} s", s));
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl<M: Monitor + 'static> ControladorPlataforma for Controlador<M> {
    fn partes(&self) -> Vec<Parte> {
        let mut partes: Vec<Parte> = self
            .canales
            .iter()
            .enumerate()
            .map(|(i, c)| Parte { id: i as IdParte, clase: c.clase, nombre: c.nombre.clone(), ruta: String::new() })
            .collect();
        if let Some(i) = self.parte_vigilante() {
            partes.push(Parte { id: i as IdParte, clase: Clase::Vigilante, nombre: format!("vigilante de {}", self.monitor.chip()), ruta: String::new() });
        }
        partes
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let i = usize::from(parte);
        if Some(i) == self.parte_vigilante() {
            return Ok(Lectura::Vigilante(self.monitor.vigilante()?));
        }
        if i >= self.canales.len() {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        }
        self.monitor.leer(i)
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let i = usize::from(parte);
        match orden {
            Orden::Vigilante(o) if Some(i) == self.parte_vigilante() => {
                let puesto = self.monitor.ordenar_vigilante(o)?;
                match o {
                    OrdenVigilante::Armar(_) => self.armado = Some(puesto),
                    OrdenVigilante::Parar => self.armado = None,
                    OrdenVigilante::Latir => {}
                }
                Ok(Respuesta::Hecho)
            }
            Orden::Ventilador(m) if self.canales.get(i).is_some_and(|c| c.clase == Clase::Ventilador) => {
                self.monitor.mandar(i, m)?;
                self.mandados.retain(|x| x.0 != i);
                if let Mando::Fijo(p) = m {
                    self.mandados.push((i, p));
                }
                Ok(Respuesta::Hecho)
            }
            _ => Err(Fallo::no_soportado("esa orden en esa parte de un Super I/O")),
        }
    }

    fn rescate(&self) -> Vec<Rescate> {
        self.monitor.rescate()
    }
}
