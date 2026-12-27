//! Las Toshiba y dynabook por su aparato `TOS*` del ACPI: un método (`GHCI` o
//! `SPFC`) de seis registros da el giro del ventilador y el límite de carga;
//! las teclas se piden con `INFO` cuando llega el aviso. La luz del teclado y la
//! interfaz SCI no se ofrecen. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod bluetooth;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, aviso, entero, fuera, giro, metodo, no_admite, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-toshiba",
    familia: Plataforma,
    reglas: &[Regla::acpi("TOS6200"), Regla::acpi("TOS6207"), Regla::acpi("TOS6208"), Regla::acpi("TOS1900"), Regla::acpi("TOS6205")],
    firmware: &[],
    iniciar: iniciar,
}

const LEER: u64 = 0xfe00;
const ESCRIBIR: u64 = 0xff00;
// Registros.
const AVISOS_DE_TECLAS: u64 = 0x1e;
const GIRO: u64 = 0x45;
const CARGA: u64 = 0xba;
// La interfaz de configuración (SCI): se abre, se usa y se cierra.
const SCI_ABRIR: u64 = 0xf100;
const SCI_CERRAR: u64 = 0xf200;
const SCI_LEER: u64 = 0xf300;
const SCI_FIJAR: u64 = 0xf400;
const ILUMINACION: u64 = 0x14e;
const PANEL_TACTIL: u64 = 0x50e;
/// Las radios: aquí solo se manda la de la red móvil.
const RADIOS: u64 = 0x56;
const RADIOS_INTERRUPTOR: u64 = 0x1;
const HAY_RED_MOVIL: u64 = 0x3;
const RED_MOVIL: u64 = 0x2000;
const RED_MOVIL_CORRIENTE: u64 = 0x4000;
// Códigos de respuesta.
const BIEN: [u64; 2] = [0, 1];
const NO_HAY: u64 = 0x8000;
const AUN_NO: u64 = 0x8d20;
/// El tope que nombra el modo de cuidado de la batería.
const CUIDADO: u8 = 80;

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Giro,
    Limite,
    /// Un registro de la SCI de sí o no.
    Sci(u64),
    RedMovil,
}

struct Toshiba {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
    metodo: &'static str,
    /// Lo último que se mandó: la radio no se puede leer.
    red_movil: Option<bool>,
}

impl Toshiba {
    /// Los seis registros que devuelve el método.
    fn tci(&self, entrada: [u64; 6]) -> Result<[u64; 6], Fallo> {
        let argumentos = entrada.map(Valor::Entero);
        let Valor::Paquete(p) = self.acpi.evaluar(self.metodo, &argumentos)? else {
            return Err(Fallo::protocolo(format!("{} no devolvió un paquete", self.metodo)));
        };
        let mut salida = [0u64; 6];
        for (destino, v) in salida.iter_mut().zip(&p) {
            *destino = entero(v)?;
        }
        Ok(salida)
    }

    fn comprobar(codigo: u64, que: &str) -> Result<(), Fallo> {
        if BIEN.contains(&codigo) {
            Ok(())
        } else if codigo == NO_HAY {
            Err(Fallo::no_soportado(que))
        } else {
            Err(Fallo::nuevo(Causa::Rechazado, format!("{}: el equipo contestó {:#x}", que, codigo)))
        }
    }

    fn sci(&self, operacion: u64, registro: u64, valor: u64) -> Result<u64, Fallo> {
        // Si ya estaba abierta o no hace falta abrirla, lo dirá la orden.
        self.tci([SCI_ABRIR, 0, 0, 0, 0, 0])?;
        let r = self.tci([operacion, registro, valor, 0, 0, 0]);
        self.tci([SCI_CERRAR, 0, 0, 0, 0, 0])?;
        let r = r?;
        Self::comprobar(r[0], "registro de configuración")?;
        Ok(r[2])
    }

    fn hay_red_movil(&self) -> Result<bool, Fallo> {
        let r = self.tci([LEER, RADIOS, 0, HAY_RED_MOVIL, 0, 0])?;
        Ok(r[0] == 0 && r[2] == RED_MOVIL)
    }

    fn fijar_red_movil(&self, si: bool) -> Result<(), Fallo> {
        let r = self.tci([LEER, RADIOS, 0, RADIOS_INTERRUPTOR, 0, 0])?;
        Self::comprobar(r[0], "interruptor de las radios")?;
        if r[2] & 1 == 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor físico de las radios está apagado"));
        }
        for cual in [RED_MOVIL, RED_MOVIL_CORRIENTE] {
            let r = self.tci([ESCRIBIR, RADIOS, u64::from(si), cual, 0, 0])?;
            Self::comprobar(r[0], "red móvil")?;
        }
        Ok(())
    }

    fn giro(&self) -> Result<u64, Fallo> {
        let r = self.tci([LEER, GIRO, 0, 1, 0, 0])?;
        Self::comprobar(r[0], "giro del ventilador")?;
        Ok(r[2])
    }

    fn en_cuidado(&self) -> Result<bool, Fallo> {
        let mut r = self.tci([LEER, CARGA, 0, 0, 0, 1])?;
        // Hay equipos que al principio aún no tienen el dato.
        for _ in 0..2 {
            if r[0] != AUN_NO {
                break;
            }
            r = self.tci([LEER, CARGA, 0, 0, 0, 1])?;
        }
        Self::comprobar(r[0], "modo de carga")?;
        Ok(r[2] == 1)
    }

    fn preparar_teclas(&self) -> Result<(), Fallo> {
        self.acpi.evaluar("ENAB", &[])?;
        let r = self.tci([ESCRIBIR, AVISOS_DE_TECLAS, 0x09, 0, 0, 0])?;
        Self::comprobar(r[0], "avisos de teclas")
    }

    fn tecla(&self, codigo: u64) -> Option<Suceso> {
        let que = match codigo {
            0x101 => Novedad::Tecla(Tecla::Silencio),
            0x12c => Novedad::Tecla(Tecla::LuzTeclado),
            0x13d | 0x13e => Novedad::Tecla(Tecla::Suspender),
            0x13f => Novedad::Tecla(Tecla::CambiarPantalla),
            0x140 => Novedad::BajarBrillo,
            0x141 => Novedad::SubirBrillo,
            0x9e | 0x142 => Novedad::Tecla(Tecla::ModoAvion),
            0x143 => Novedad::Tecla(Tecla::PanelTactil),
            // Sin tecla, avisos de estado y la que no es tecla.
            0 | 0x100 | 0x0e00 | 0x1430 | 0x1501 | 0x1502 | 0x1abe | 0x1abf => return None,
            // Soltada.
            c if c < 0x100 && c & 0x80 != 0 => return None,
            otro => Novedad::Tecla(Tecla::Otra(otro as u32)),
        };
        Some(suceso(self.partes.primera(Clase::Teclas)?, que))
    }
}

impl Equipo for Toshiba {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("Toshiba por {} ({})\n", self.acpi.ruta(), self.metodo)
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::RedMovil => Lectura::Interruptor(
                self.red_movil.ok_or_else(|| Fallo::no_soportado("la radio no se puede leer antes de fijarla"))?,
            ),
            Clave::Sci(registro) => Lectura::Interruptor(self.sci(SCI_LEER, registro, 0)? != 0),
            Clave::Giro => giro(self.giro()?),
            Clave::Limite => {
                let fin = Some(if self.en_cuidado()? { CUIDADO } else { 100 });
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin, finales: alloc::vec![CUIDADO, 100] })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::RedMovil, Orden::Interruptor(si)) => {
                self.fijar_red_movil(*si)?;
                self.red_movil = Some(*si);
                Ok(Respuesta::Hecho)
            }
            (Clave::Sci(registro), Orden::Interruptor(si)) => {
                self.sci(SCI_FIJAR, registro, u64::from(*si))?;
                Ok(Respuesta::Hecho)
            }
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) if *f == CUIDADO || *f == 100 => {
                let r = self.tci([ESCRIBIR, CARGA, u64::from(*f == CUIDADO), 0, 0, 0])?;
                Self::comprobar(r[0], "modo de carga")?;
                Ok(Respuesta::Hecho)
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => Err(fuera("límite de carga (80 o 100)")),
            _ => Err(no_admite()),
        }
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        // El 0x80 son las teclas; lo demás lo cuentan la tapa y el térmico.
        if numero != AVISO || aviso(paquete) != 0x80 {
            return Vec::new();
        }
        match metodo(self.acpi.as_ref(), "INFO", &[]) {
            Ok(c) => self.tecla(c).into_iter().collect(),
            Err(f) => {
                diario.avisar(format!("INFO: {}", f));
                Vec::new()
            }
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if self.partes.primera(Clase::Teclas).is_some()
            && let Err(f) = self.preparar_teclas()
        {
            diario.avisar(format!("teclas: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    if acpi.hid() == "TOS6205" {
        return bluetooth::iniciar(acpi, diario);
    }
    let metodo = ["GHCI", "SPFC"]
        .into_iter()
        .find(|m| acpi.tiene(m))
        .ok_or_else(|| Fallo::no_soportado("sin método GHCI ni SPFC"))?;
    let mut t = Toshiba { acpi, partes: Partes::default(), metodo, red_movil: None };
    if t.acpi.tiene("INFO") {
        match t.preparar_teclas().and_then(|()| t.acpi.avisar_notificaciones(&avisos, AVISO)) {
            Ok(()) => {
                t.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    match t.giro() {
        Ok(_) => {
            t.partes.agregar(Clase::Sensor, "ventilador", Clave::Giro);
        }
        Err(f) => diario.anotar(format!("{}", f)),
    }
    match t.en_cuidado() {
        Ok(_) => {
            t.partes.agregar(Clase::LimiteCarga, "cuidado de la batería", Clave::Limite);
        }
        Err(f) => diario.anotar(format!("{}", f)),
    }
    for (registro, nombre) in [(ILUMINACION, "luces de adorno"), (PANEL_TACTIL, "panel táctil")] {
        if t.sci(SCI_LEER, registro, 0).is_ok() {
            t.partes.agregar(Clase::Interruptor, nombre, Clave::Sci(registro));
        }
    }
    if t.hay_red_movil().unwrap_or(false) {
        t.partes.agregar(Clase::Interruptor, "red móvil", Clave::RedMovil);
    }
    marcas::controlador(t, diario)
}
