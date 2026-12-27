//! Las Sony VAIO anteriores, por su aparato SPIC (`SNY6001`): teclas, tapa y
//! las radios que se pueden mandar. Es un aparato de puertos que hay que
//! configurar con `_SRS` y que avisa por interrupción. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::tiempo::monotonico;
use controlador::avisos::Avisos;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso, Valor};
use controlador::buses::concesion::{Concesion, Embebido};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, Mando, Novedad, Orden, Plataforma, Rescate, Respuesta, Suceso, Tecla, Ventilador,
};
use controlador::modulo::Diario;
use controlador::remoto::acpi::recursos_de;
use controlador::{AparatoModulo, Causa, Contexto, Fallo, Regla, espera};
use marcas::{Equipo, Partes, fuera, no_admite, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-sony-spic",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", "SNY6001"), Regla::acpi("SNY6001")],
    firmware: &[],
    iniciar: iniciar,
}

const IRQ: u32 = 1;
/// Del primer puerto: órdenes y estado.
const MANDO: u16 = 4;
const OCUPADO: u8 = 2;
/// Sin un segundo rango, dónde se lee de qué es el suceso.
const CLASE_DE_SUCESO: u16 = 0x12;
const PLAZO_NS: i64 = 100_000_000;
const BLUETOOTH: u8 = 0x96;
const RED_MOVIL: u8 = 0xb0;
/// En el controlador embebido: la velocidad del ventilador, de 0 a 255.
const VENTILADOR: u8 = 0x93;

#[derive(Clone, Copy)]
enum De {
    Tapa,
    Tecla,
    Volumen,
    Brillo,
    Radio,
    /// Sueltas, ranura de tarjetas y batería: nada que avisar.
    Nada,
}

/// Qué bits de la clase pide, qué códigos son y de qué.
type Grupo = (u8, &'static [u8], De);

const FUNCION: &[u8] = &[
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x21, 0x22, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36,
];
const CAPTURA: &[u8] = &[0x05, 0x07];
const RUEDA: &[u8] = &[0x01, 0x02, 0x03, 0x1d, 0x1e, 0x1f, 0x40, 0x41, 0x42, 0x43, 0x5d, 0x5e, 0x5f];
const PROGRAMABLES: &[u8] = &[0x01, 0x02, 0x04, 0x20];
const LUPA: &[u8] = &[0x04, 0x10, 0x20, 0x39];

/// Las de dos rangos de puertos.
const PRIMERAS: &[Grupo] = &[
    (0x30, &[0x50, 0x51], De::Tapa),
    (0x60, CAPTURA, De::Tecla),
    (0x10, RUEDA, De::Tecla),
    (0x20, FUNCION, De::Tecla),
    (0x30, &[0x55, 0x59, 0x5a], De::Radio),
    (0x40, PROGRAMABLES, De::Tecla),
];
const POSTERIORES: &[Grupo] = &[
    (0x38, &[0x50, 0x51], De::Tapa),
    (0x31, &[0x55, 0x59, 0x5a], De::Radio),
    (0x31, &[0x53, 0x54], De::Nada),
    (0x31, PROGRAMABLES, De::Tecla),
    (0x61, CAPTURA, De::Tecla),
    (0x41, &[0x20, 0x30], De::Nada),
    (0x21, FUNCION, De::Tecla),
    (0x21, &[0x39, 0x3b], De::Tecla),
    (0x11, RUEDA, De::Tecla),
    (0x20, &[0x3a], De::Tecla),
    (0x08, PROGRAMABLES, De::Tecla),
    (0x05, &[0x01, 0x02], De::Volumen),
    (0x05, &[0x80], De::Brillo),
    (0x05, LUPA, De::Tecla),
    (0x05, CAPTURA, De::Tecla),
];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Tapa,
    Radio(u8),
    Ventilador,
}

struct Spic {
    acpi: Box<dyn AparatoAcpi>,
    puertos: Box<dyn PuertosEs>,
    /// Solo en las primeras: de ahí se lee la clase del suceso.
    segundos: Option<Box<dyn PuertosEs>>,
    irq: Interrupcion,
    partes: Partes<Clave>,
    abierta: bool,
    /// Lo mandado a cada radio: no se puede preguntar.
    mandado: Vec<(u8, bool)>,
    /// El controlador embebido y lo que tenía el ventilador al empezar, que es
    /// lo que se le devuelve.
    ventilador: Option<(Box<dyn Embebido>, u8)>,
}

impl Spic {
    fn esperar(&self) -> Result<(), Fallo> {
        let plazo = monotonico().saturating_add(PLAZO_NS);
        while self.puertos.leer8(MANDO)? & OCUPADO != 0 {
            if monotonico() >= plazo {
                return Err(Fallo::plazo("el SPIC sigue ocupado"));
            }
            espera::pausa_us(10);
        }
        Ok(())
    }

    fn orden(&self, orden: u8) -> Result<u8, Fallo> {
        self.esperar()?;
        self.puertos.escribir8(MANDO, orden)?;
        self.puertos.leer8(MANDO)?;
        self.puertos.leer8(0)
    }

    fn orden_con(&self, orden: u8, dato: u8) -> Result<u8, Fallo> {
        self.esperar()?;
        self.puertos.escribir8(MANDO, orden)?;
        self.esperar()?;
        self.puertos.escribir8(0, dato)?;
        self.puertos.leer8(0)
    }

    fn encender(&self) -> Result<(), Fallo> {
        self.orden(0x82)?;
        self.orden_con(0x81, 0xff)?;
        self.orden(0x82)?;
        Ok(())
    }

    fn leer_suceso(&mut self) -> Result<Option<Suceso>, Fallo> {
        let codigo = self.puertos.leer8(0)?;
        let clase = match &self.segundos {
            Some(p) => p.leer8(0)?,
            None => self.puertos.leer8(CLASE_DE_SUCESO)?,
        };
        if codigo == 0 || codigo == 0xff {
            return Ok(None);
        }
        let tabla = if self.segundos.is_some() { PRIMERAS } else { POSTERIORES };
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let Some((_, _, de)) = tabla.iter().find(|g| clase & g.0 == g.0 && g.1.contains(&codigo)) else {
            // Hay equipos que piden esto y mandan otro suceso con el dato.
            if clase & 0x31 == 0x31 {
                match codigo {
                    0x5c | 0x5f => return self.orden(0xa0).map(|_| None),
                    0x61 => return self.orden(0xb3).map(|_| None),
                    _ => {}
                }
            }
            return Ok(Some(suceso(teclas, Novedad::Tecla(Tecla::Otra(u32::from(codigo))))));
        };
        Ok(match de {
            De::Tapa => {
                self.abierta = codigo == 0x50;
                let parte = self.partes.primera(Clase::Tapa).unwrap_or(0);
                Some(suceso(parte, Novedad::Tapa { abierta: self.abierta }))
            }
            De::Volumen => {
                let t = if codigo == 0x01 { Tecla::SubirVolumen } else { Tecla::BajarVolumen };
                Some(suceso(teclas, Novedad::Tecla(t)))
            }
            De::Brillo => Some(suceso(teclas, Novedad::CiclarBrillo)),
            De::Radio => Some(suceso(teclas, Novedad::Tecla(Tecla::ModoAvion))),
            De::Tecla => Some(suceso(teclas, Novedad::Tecla(Tecla::Otra(u32::from(codigo))))),
            De::Nada => None,
        })
    }
}

impl Equipo for Spic {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        alloc::format!("VAIO por su SPIC en {}\n", self.acpi.ruta())
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Tapa => Lectura::Tapa(self.abierta),
            Clave::Ventilador => {
                let (ec, al_empezar) = self.ventilador.as_ref().ok_or_else(no_admite)?;
                let v = ec.leer(VENTILADOR)?;
                Lectura::Ventilador(Ventilador {
                    rpm: None,
                    porciento: Some((u16::from(v) * 100 / 255) as u8),
                    encendido: v != 0,
                    manual: v != *al_empezar,
                    niveles: Vec::new(),
                })
            }
            Clave::Radio(orden) => match self.mandado.iter().find(|m| m.0 == orden) {
                Some(m) => Lectura::Interruptor(m.1),
                None => return Err(Fallo::nuevo(Causa::NoSoportado, "el equipo no dice cómo está; se puede mandar")),
            },
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Radio(cual), Orden::Interruptor(si)) => {
                if cual != BLUETOOTH && cual != RED_MOVIL {
                    return Err(fuera("radio"));
                }
                self.orden_con(cual, u8::from(*si))?;
                self.orden(0x82)?;
                self.mandado.retain(|m| m.0 != cual);
                self.mandado.push((cual, *si));
            }
            (Clave::Ventilador, Orden::Ventilador(mando)) => {
                let (ec, al_empezar) = self.ventilador.as_ref().ok_or_else(no_admite)?;
                let v = match mando {
                    // Pararlo del todo no se ofrece.
                    Mando::Fijo(0) => return Err(fuera("velocidad del ventilador (de 1 a 100)")),
                    Mando::Fijo(p) => (u16::from((*p).min(100)) * 255 / 100) as u8,
                    Mando::Firmware => *al_empezar,
                };
                ec.escribir(VENTILADOR, v)?;
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != IRQ {
            return Vec::new();
        }
        let leido = self.leer_suceso();
        if let Err(e) = self.irq.confirmar() {
            diario.avisar(alloc::format!("interrupción del SPIC: {:?}", e));
        }
        match leido {
            Ok(s) => s.into_iter().collect(),
            Err(f) => {
                diario.avisar(alloc::format!("suceso del SPIC: {}", f));
                Vec::new()
            }
        }
    }

    fn rescate(&self) -> Vec<Rescate> {
        self.ventilador.iter().map(|(_, v)| Rescate::Embebido { direccion: VENTILADOR, valor: *v }).collect()
    }

    fn dormir(&mut self, diario: &mut Diario) {
        if self.acpi.tiene("_DIS")
            && let Err(f) = self.acpi.evaluar("_DIS", &[])
        {
            diario.avisar(alloc::format!("_DIS: {}", f));
        }
    }

    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        configurar(self.acpi.as_ref(), true)?;
        self.encender()
    }
}

/// Elige de `_PRS` la primera alternativa y la pone. Con `siempre` se pone
/// aunque `_CRS` ya traiga recursos.
fn configurar(acpi: &dyn AparatoAcpi, siempre: bool) -> Result<(), Fallo> {
    let tiene = |r: &[Recurso]| {
        r.iter().any(|r| matches!(r, Recurso::Puertos { .. })) && r.iter().any(|r| matches!(r, Recurso::Interrupcion { .. }))
    };
    let actuales = acpi.recursos()?;
    if !siempre && tiene(&actuales) {
        return Ok(());
    }
    let elegidos = if tiene(&actuales) {
        actuales
    } else {
        let Valor::Bytes(posibles) = acpi.evaluar("_PRS", &[])? else {
            return Err(Fallo::protocolo("_PRS no es una plantilla de recursos"));
        };
        recursos_de(&acpi.ruta(), &posibles)?
    };
    // Descriptores de puertos (0x47), de interrupción (0x22) y el final (0x79).
    let mut plantilla = Vec::new();
    for (base, largo) in elegidos
        .iter()
        .filter_map(|r| match r {
            Recurso::Puertos { base, largo } => Some((*base, *largo)),
            _ => None,
        })
        // Con dos rangos, el segundo acompaña al primero; más son alternativas.
        .take(2)
    {
        let [bajo, alto] = base.to_le_bytes();
        plantilla.extend_from_slice(&[0x47, 1, bajo, alto, bajo, alto, 1, largo.min(255) as u8]);
    }
    let numero = elegidos
        .iter()
        .find_map(|r| match r {
            Recurso::Interrupcion { numero, .. } if *numero < 16 => Some(*numero),
            _ => None,
        })
        .ok_or_else(|| Fallo::protocolo("el SPIC no ofrece una interrupción"))?;
    let [bajo, alto] = (1u16 << numero).to_le_bytes();
    plantilla.extend_from_slice(&[0x22, bajo, alto, 0x79, 0]);
    acpi.asignar(&plantilla)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    match aparato {
        AparatoModulo::Otro { .. } => {
            let c = marcas::concedido(aparato)?;
            arrancar(c.aparato, Some(c.concesion.as_ref()), &avisos, diario)
        }
        otro => arrancar(otro.acpi()?, None, &avisos, diario),
    }
}

/// El controlador embebido y el valor de ahora del ventilador, solo si el
/// equipo es de Sony.
fn ventilador_de(concesion: &dyn Concesion) -> Result<(Box<dyn Embebido>, u8), Fallo> {
    let equipo = marcas::equipo_smbios(concesion)?;
    if !equipo.fabricante.starts_with("Sony") {
        return Err(Fallo::no_soportado(&alloc::format!("el ventilador en un equipo de «{}»", equipo.fabricante)));
    }
    let ec = concesion.embebido()?;
    let v = ec.leer(VENTILADOR)?;
    Ok((ec, v))
}

fn arrancar(
    acpi: Box<dyn AparatoAcpi>,
    concesion: Option<&dyn Concesion>,
    avisos: &Avisos,
    mut diario: Diario,
) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    configurar(acpi.as_ref(), false)?;
    let lista = acpi.recursos()?;
    let mut rangos = lista.iter().enumerate().filter(|(_, r)| matches!(r, Recurso::Puertos { .. })).map(|(n, _)| n);
    let primero = rangos.next().ok_or_else(|| Fallo::protocolo("el SPIC sin puertos"))?;
    let puertos = acpi.puertos(primero)?;
    let segundos = rangos.next().map(|n| acpi.puertos(n)).transpose()?;
    let linea = lista
        .iter()
        .position(|r| matches!(r, Recurso::Interrupcion { .. }))
        .ok_or_else(|| Fallo::protocolo("el SPIC sin interrupción"))?;
    let irq = acpi.interrupcion(linea)?;
    avisos.vincular(IRQ, &irq)?;
    let mut s = Spic { acpi, puertos, segundos, irq, partes: Partes::default(), abierta: true, mandado: Vec::new(), ventilador: None };
    s.encender()?;
    s.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
    s.partes.agregar(Clase::Tapa, "tapa", Clave::Tapa);
    for (orden, nombre) in [(BLUETOOTH, "bluetooth"), (RED_MOVIL, "red móvil")] {
        s.partes.agregar(Clase::Interruptor, nombre, Clave::Radio(orden));
    }
    if let Some(c) = concesion {
        match ventilador_de(c) {
            Ok(v) => {
                s.ventilador = Some(v);
                s.partes.agregar(Clase::Ventilador, "ventilador", Clave::Ventilador);
            }
            Err(f) => diario.anotar(alloc::format!("ventilador: {}", f)),
        }
    }
    marcas::controlador(s, diario)
}
