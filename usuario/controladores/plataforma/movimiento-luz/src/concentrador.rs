//! El concentrador de sensores HID (página de uso 0x20), por USB o I²C: cada
//! sensor es una colección con sus informes. Se pregunta con GET_REPORT, sin
//! esperar a que mande. Usos y unidades en I-117.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Magnitud, Parte, Sensor, Vector,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use hid::{Campo, Descriptor, TipoInforme, Transporte, informe};

const AUSENCIAS: u8 = 3;

// Sensores.
const PROXIMIDAD: u32 = 0x20_0011;
const LUZ: u32 = 0x20_0041;
const ACELEROMETRO: u32 = 0x20_0073;
const GIROSCOPO: u32 = 0x20_0076;
const BRUJULA: u32 = 0x20_0083;
// Sus datos.
const PRESENCIA: u32 = 0x20_04b1;
const ILUMINANCIA: u32 = 0x20_04d1;
const ACELERACION: [u32; 3] = [0x20_0453, 0x20_0454, 0x20_0455];
const GIRO: [u32; 3] = [0x20_0457, 0x20_0458, 0x20_0459];
const CAMPO: [u32; 3] = [0x20_0485, 0x20_0486, 0x20_0487];
// Selectores de las propiedades «aviso» y «energía».
const SIN_SUCESOS: u32 = 0x20_0840;
const CON_SUCESOS: u32 = 0x20_0841;
const PLENA: u32 = 0x20_0851;
const APAGADO: u32 = 0x20_0855;
// Unidades.
const METROS_POR_S2: u32 = 0x11e0;
const RADIANES_POR_S: u32 = 0x12f0;
const GAUSS: u32 = 0x01e1_f000;

struct SensorHid {
    coleccion: u16,
    nombre: &'static str,
    magnitud: Magnitud,
}

pub struct Concentrador {
    t: Box<dyn Transporte>,
    d: Descriptor,
    sensores: Vec<SensorHid>,
    ausencias: u8,
    diario: Diario,
}

/// Si `coleccion` es `raiz` o cuelga de ella.
fn dentro(d: &Descriptor, mut coleccion: u16, raiz: u16) -> bool {
    for _ in 0..32 {
        if coleccion == raiz {
            return true;
        }
        match d.colecciones.get(usize::from(coleccion)) {
            Some(c) if c.padre != coleccion => coleccion = c.padre,
            _ => break,
        }
    }
    false
}

impl Concentrador {
    pub fn nuevo(t: Box<dyn Transporte>, descriptor: &[u8], mut diario: Diario) -> Result<Concentrador, Fallo> {
        let d = Descriptor::analizar(descriptor)?;
        let sensores: Vec<SensorHid> = d
            .colecciones
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let (nombre, magnitud) = match c.uso {
                    PROXIMIDAD => ("presencia", Magnitud::Proximidad),
                    LUZ => ("luz ambiente", Magnitud::Iluminancia),
                    ACELEROMETRO => ("aceleración", Magnitud::Aceleracion),
                    GIROSCOPO => ("giro", Magnitud::VelocidadAngular),
                    BRUJULA => ("campo magnético", Magnitud::CampoMagnetico),
                    _ => return None,
                };
                Some(SensorHid { coleccion: u16::try_from(i).ok()?, nombre, magnitud })
            })
            .collect();
        if sensores.is_empty() {
            return Err(Fallo::no_soportado("un concentrador sin sensores de luz, presencia ni movimiento"));
        }
        diario.anotar(format!("concentrador de sensores HID: {} sensores", sensores.len()));
        let mut c = Concentrador { t, d, sensores, ausencias: 0, diario };
        c.energia(true)?;
        Ok(c)
    }

    /// Enciende o apaga los sensores en sus informes de característica.
    fn energia(&mut self, encender: bool) -> Result<(), Fallo> {
        let (estado, aviso) = if encender { (PLENA, CON_SUCESOS) } else { (APAGADO, SIN_SUCESOS) };
        let mut informes: Vec<u8> = Vec::new();
        for c in &self.d.campos {
            if c.tipo == TipoInforme::Caracteristica
                && self.sensores.iter().any(|s| dentro(&self.d, c.coleccion, s.coleccion))
                && (c.valor_de(estado).is_some() || c.valor_de(aviso).is_some())
                && !informes.contains(&c.id)
            {
                informes.push(c.id);
            }
        }
        for id in informes {
            let Some(vacio) = informe::vacio(&self.d, TipoInforme::Caracteristica, id) else { continue };
            let mut bytes = self.t.pedir(TipoInforme::Caracteristica, id, vacio.len())?;
            bytes.resize(vacio.len(), 0);
            if let (Some(primero), Some(&numero)) = (bytes.first_mut(), vacio.first())
                && self.d.numerados
            {
                *primero = numero;
            }
            let salto = usize::from(self.d.numerados);
            for c in self.d.campos.iter().filter(|c| c.tipo == TipoInforme::Caracteristica && c.id == id) {
                if let Some(v) = c.valor_de(estado).or_else(|| c.valor_de(aviso))
                    && let Some(cuerpo) = bytes.get_mut(salto..)
                {
                    informe::poner_valor(c, cuerpo, 0, v);
                }
            }
            self.t.poner(TipoInforme::Caracteristica, id, &bytes)?;
        }
        Ok(())
    }

    /// El campo de entrada de ese sensor con ese dato, y su lugar en él.
    fn campo(&self, sensor: u16, uso: u32) -> Option<(&Campo, u32)> {
        self.d
            .campos
            .iter()
            .filter(|c| c.tipo == TipoInforme::Entrada && dentro(&self.d, c.coleccion, sensor))
            .find_map(|c| c.elemento(uso).map(|i| (c, i)))
    }

    /// El valor crudo, su exponente y su unidad.
    fn dato(&mut self, sensor: u16, uso: u32) -> Result<(i64, i8, u32), Fallo> {
        let Some((campo, i)) = self.campo(sensor, uso) else {
            return Err(Fallo::no_soportado(&format!("el sensor no declara el dato {:#x}", uso)));
        };
        let (id, exponente, unidad) = (campo.id, campo.exponente, campo.unidad);
        let largo = informe::vacio(&self.d, TipoInforme::Entrada, id).map_or(0, |v| v.len());
        let bytes = match self.t.pedir(TipoInforme::Entrada, id, largo) {
            Ok(b) => b,
            Err(f) => {
                self.ausencias = self.ausencias.saturating_add(1);
                return Err(f.en("al pedir la lectura del sensor"));
            }
        };
        self.ausencias = 0;
        let leido = informe::cuerpo(&self.d, &bytes)
            .filter(|(llego, _)| *llego == id)
            .and_then(|(_, cuerpo)| self.campo(sensor, uso).and_then(|(c, _)| informe::valor(c, cuerpo, i)));
        match leido {
            Some(v) => Ok((i64::from(v), exponente, unidad)),
            None => Err(Fallo::protocolo(format!("el informe {} del sensor llegó corto o con otro número", id))),
        }
    }

    /// `crudo × 10^exponente × num / den`, sin desbordar.
    fn escalar(crudo: i64, exponente: i8, num: i64, den: i64) -> i64 {
        let potencia = 10i128.pow(u32::from(exponente.unsigned_abs().min(18)));
        let mut v = i128::from(crudo) * i128::from(num);
        let mut abajo = i128::from(den.max(1));
        if exponente >= 0 {
            v = v.saturating_mul(potencia);
        } else {
            abajo = abajo.saturating_mul(potencia);
        }
        (v / abajo).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    fn ejes(&mut self, sensor: u16, usos: [u32; 3], magnitud: Magnitud) -> Result<[i64; 3], Fallo> {
        let mut ejes = [0i64; 3];
        for (eje, uso) in ejes.iter_mut().zip(usos) {
            let (crudo, exponente, unidad) = self.dato(sensor, uso)?;
            // Sin unidad valen las de la norma: g, grados por segundo y miligauss.
            let (num, den) = match magnitud {
                Magnitud::Aceleracion if unidad == METROS_POR_S2 => (1000, 1),
                Magnitud::Aceleracion => (980_665, 100),
                Magnitud::VelocidadAngular if unidad == RADIANES_POR_S => (1000, 1),
                Magnitud::VelocidadAngular => (17_453_293, 1_000_000),
                _ if unidad == GAUSS => (100_000, 1),
                _ => (100, 1),
            };
            *eje = Self::escalar(crudo, exponente, num, den);
        }
        Ok(ejes)
    }
}

impl Drop for Concentrador {
    fn drop(&mut self) {
        if let Err(f) = self.energia(false) {
            self.diario.avisar(format!("no se apagaron los sensores: {}", f));
        }
    }
}

impl Comun for Concentrador {
    fn describir(&self) -> String {
        format!("concentrador de sensores HID, {}: {} sensores\n", self.t.describir(), self.sensores.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.t.ausente() || self.ausencias >= AUSENCIAS
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut lineas = match self.energia(false) {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no se apagaron los sensores: {}", f)],
        };
        lineas.extend(self.t.suspender(false));
        lineas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = self.t.reanudar()?;
        self.ausencias = 0;
        self.energia(true)?;
        Ok(r)
    }
}

impl ControladorPlataforma for Concentrador {
    fn partes(&self) -> Vec<Parte> {
        self.sensores
            .iter()
            .enumerate()
            .map(|(i, s)| Parte { id: i as IdParte, clase: Clase::Sensor, nombre: String::from(s.nombre), ruta: String::new() })
            .collect()
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let Some(&SensorHid { coleccion, magnitud, .. }) = self.sensores.get(usize::from(parte)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        let escalar = |valor| Lectura::Sensor(Sensor { magnitud, valor, ..Sensor::default() });
        Ok(match magnitud {
            Magnitud::Iluminancia => {
                let (crudo, exponente, _) = self.dato(coleccion, ILUMINANCIA)?;
                escalar(Some(Self::escalar(crudo, exponente, 1000, 1)))
            }
            // Solo dice si hay alguien: 0 si lo hay.
            Magnitud::Proximidad => escalar((self.dato(coleccion, PRESENCIA)?.0 != 0).then_some(0)),
            Magnitud::Aceleracion => Lectura::Vector(Vector { magnitud, ejes: self.ejes(coleccion, ACELERACION, magnitud)? }),
            Magnitud::VelocidadAngular => Lectura::Vector(Vector { magnitud, ejes: self.ejes(coleccion, GIRO, magnitud)? }),
            _ => Lectura::Vector(Vector { magnitud, ejes: self.ejes(coleccion, CAMPO, magnitud)? }),
        })
    }
}
