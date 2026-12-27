//! Las LG por el aparato `LGEX0820` del ACPI: `WMAB`/`WMBB` leen y fijan los
//! ajustes, y las teclas llegan como avisos cuyo código da `_WED`. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, aviso, bytes, codigo_de, entero, fuera, le32, metodo, niveles, no_admite, perfiles, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-lg",
    familia: Plataforma,
    reglas: &[Regla::acpi("LGEX0820")],
    firmware: &[],
    iniciar: iniciar,
}

const OBTENER: u64 = 1;
const FIJAR: u64 = 2;
const LUZ: u64 = 0x400;
const CARGA: u64 = 0x61;
const CARGA_NUEVA: u32 = 0x10c;
const VENTILADOR: u64 = 0x33;
const BLOQUEO_FN: u64 = 0x407;
const MODO_LECTURA: u64 = 0xbf;
/// Va por `WMBB`.
const CARGA_POR_USB: u32 = 0x10b;
/// `OREP`: quedarse con los sucesos.
const INTERCEPTAR: u64 = 4;
/// El tope de la batería cuidada.
const CUIDADO: u8 = 80;
// La palabra de la luz: nivel en los bits 0-4, modo en 5-6, «escrito» en 7 y
// una marca fija en 8-15.
const LUZ_ESCRITA: u64 = 1 << 7;
const LUZ_ENCENDIDA: u64 = 1 << 5;
const MARCA_DE_LUZ: u64 = 0x05;

const DE_VENTILADOR: [(Perfil, u32); 3] = [(Perfil::Equilibrado, 0), (Perfil::Silencioso, 1), (Perfil::Rendimiento, 2)];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    /// Si va por `WMBB`, como en los modelos nuevos.
    Limite(bool),
    LuzTeclado,
    Perfil,
    /// Un ajuste de `WMAB` de sí o no.
    Ajuste(u64),
    CargaPorUsb,
}

struct Lg {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
}

impl Lg {
    fn wmab(&self, cual: u64, operacion: u64, valor: u64) -> Result<Valor, Fallo> {
        self.acpi.evaluar("WMAB", &[Valor::Entero(cual), Valor::Entero(operacion), Valor::Entero(valor)])
    }

    fn obtener(&self, cual: u64) -> Result<u64, Fallo> {
        match self.wmab(cual, OBTENER, 0)? {
            Valor::Entero(n) => Ok(n),
            v => {
                // Valor y estado.
                let b = bytes(v)?;
                match (le32(&b, 0), le32(&b, 4)) {
                    (Some(n), Some(0)) if b.len() == 8 => Ok(u64::from(n)),
                    _ => Err(Fallo::protocolo(format!("WMAB rechazó {:#x}", cual))),
                }
            }
        }
    }

    fn wmbb(&self, cual: u32, operacion: u32, valor: u32) -> Result<Valor, Fallo> {
        let mut b = vec![0u8; 32];
        for (en, v) in [(0usize, cual), (4, operacion), (16, valor)] {
            for (destino, x) in b.iter_mut().skip(en).zip(v.to_le_bytes()) {
                *destino = x;
            }
        }
        self.acpi.evaluar("WMBB", &[Valor::Entero(0), Valor::Entero(1), Valor::Bytes(b)])
    }

    /// Un sí o no de `WMBB`: va en el byte 0x10 de la respuesta.
    fn byte_de_wmbb(&self, cual: u32) -> Result<u8, Fallo> {
        let b = bytes(self.wmbb(cual, OBTENER as u32, 0)?)?;
        b.get(0x10).copied().ok_or_else(|| Fallo::protocolo("respuesta WMBB corta"))
    }

    fn limite(&self, nueva: bool) -> Result<u8, Fallo> {
        let v = if nueva {
            u64::from(self.byte_de_wmbb(CARGA_NUEVA)?)
        } else {
            self.obtener(CARGA)?
        };
        match u8::try_from(v) {
            Ok(n @ (CUIDADO | 100)) => Ok(n),
            _ => Err(Fallo::no_soportado(&format!("límite de carga desconocido: {}", v))),
        }
    }

    fn nivel(&self) -> Result<u32, Fallo> {
        let v = self.obtener(LUZ)?;
        if (v >> 8) & 0xff != MARCA_DE_LUZ {
            return Err(Fallo::no_soportado("sin luz de teclado"));
        }
        if (v >> 5) & 3 == 0 {
            return Ok(0);
        }
        Ok(match v & 0x1f {
            4 => 2,
            2 => 1,
            _ => 0,
        })
    }

    fn fijar_nivel(&self, nivel: u32) -> Result<(), Fallo> {
        let palabra = match nivel {
            0 => LUZ_ESCRITA,
            1 => LUZ_ESCRITA | LUZ_ENCENDIDA | 2,
            2 => LUZ_ESCRITA | LUZ_ENCENDIDA | 4,
            _ => return Err(fuera("nivel de la luz del teclado")),
        };
        self.wmab(LUZ, FIJAR, palabra).map(drop)
    }

    fn interceptar(&self, si: bool) -> Result<(), Fallo> {
        if !self.acpi.tiene("OREP") {
            return Ok(());
        }
        match metodo(self.acpi.as_ref(), "OREP", &[INTERCEPTAR, u64::from(si)])? {
            0 => Ok(()),
            n => Err(Fallo::protocolo(format!("OREP contestó {}", n))),
        }
    }

    fn suceso_de(&self, codigo: u64) -> Option<Suceso> {
        let que = match codigo {
            0x70 => Tecla::Ajustes,
            0x74 => Tecla::PanelTactil,
            0x0f07_0002 => Tecla::Ajustes,
            0x3001_0051 => Tecla::Perfil,
            0x4002_0000 => Tecla::Camara,
            0x4002_0001 => Tecla::SilencioMicrofono,
            0x0f02_0000 => Tecla::Otra(codigo as u32),
            // El firmware ya cambió la luz.
            0x1000_0000 => return self.partes.primera(Clase::LuzTeclado).map(|p| suceso(p, Novedad::Cambio)),
            // Teclas que ya atiende el ACPI o que no hacen nada.
            _ => return None,
        };
        Some(suceso(self.partes.primera(Clase::Teclas)?, Novedad::Tecla(que)))
    }
}

impl Equipo for Lg {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("LG por {}\n", self.acpi.ruta())
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Ajuste(cual) => Lectura::Interruptor(self.obtener(cual)? != 0),
            Clave::CargaPorUsb => Lectura::Interruptor(self.byte_de_wmbb(CARGA_POR_USB)? != 0),
            Clave::LuzTeclado => niveles(self.nivel()?, 2),
            Clave::Perfil => perfiles(&DE_VENTILADOR, (self.obtener(VENTILADOR)? & 3) as u32),
            Clave::Limite(nueva) => {
                let fin = Some(self.limite(nueva)?);
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin, finales: vec![CUIDADO, 100] })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::LuzTeclado, Orden::Brillo(n)) => self.fijar_nivel(*n)?,
            (Clave::Ajuste(cual), Orden::Interruptor(si)) => {
                self.wmab(cual, FIJAR, u64::from(*si))?;
            }
            (Clave::CargaPorUsb, Orden::Interruptor(si)) => {
                self.wmbb(CARGA_POR_USB, FIJAR as u32, u32::from(*si))?;
            }
            (Clave::Perfil, Orden::Perfil(p)) => {
                let modo = u64::from(codigo_de(&DE_VENTILADOR, *p)?);
                // El modo va repetido en los bits 0-1 y 4-5.
                self.wmab(VENTILADOR, FIJAR, modo | (modo << 4))?;
            }
            (Clave::Limite(nueva), Orden::LimiteCarga { inicio: None, fin: Some(f) }) if *f == CUIDADO || *f == 100 => {
                if nueva {
                    self.wmbb(CARGA_NUEVA, FIJAR as u32, u32::from(*f))?;
                } else {
                    self.wmab(CARGA, FIJAR, u64::from(*f))?;
                }
            }
            (Clave::Limite(_), Orden::LimiteCarga { .. }) => return Err(fuera("límite de carga (80 o 100)")),
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let n = aviso(paquete);
        // 0x80 teclas, 0x82 varios; el modo tableta (0x50, 0x51) lo da otro aparato.
        if n != 0x80 && n != 0x82 {
            return Vec::new();
        }
        match self.acpi.evaluar("_WED", &[Valor::Entero(u64::from(n))]).and_then(|v| entero(&v)) {
            Ok(c) => self.suceso_de(c).into_iter().collect(),
            Err(f) => {
                diario.avisar(format!("_WED: {}", f));
                Vec::new()
            }
        }
    }

    fn dormir(&mut self, diario: &mut Diario) {
        if let Err(f) = self.interceptar(false) {
            diario.avisar(format!("OREP: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if self.partes.primera(Clase::Teclas).is_some()
            && let Err(f) = self.interceptar(true)
        {
            diario.avisar(format!("OREP: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut l = Lg { acpi: aparato.acpi()?, partes: Partes::default() };
    if l.acpi.tiene("_WED") {
        match l.acpi.avisar_notificaciones(&avisos, AVISO).and_then(|()| l.interceptar(true)) {
            Ok(()) => {
                l.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    if l.acpi.tiene("WMAB") {
        if l.nivel().is_ok() {
            l.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
        }
        if l.obtener(VENTILADOR).is_ok_and(|v| v & 3 <= 2) {
            l.partes.agregar(Clase::Perfil, "modo de ventilador", Clave::Perfil);
        }
    }
    if l.acpi.tiene("WMAB") {
        for (cual, nombre) in [(BLOQUEO_FN, "bloqueo de Fn"), (MODO_LECTURA, "modo de lectura de la pantalla")] {
            if l.obtener(cual).is_ok_and(|v| v <= 1) {
                l.partes.agregar(Clase::Interruptor, nombre, Clave::Ajuste(cual));
            }
        }
    }
    if l.acpi.tiene("WMBB") && l.byte_de_wmbb(CARGA_POR_USB).is_ok_and(|v| v <= 1) {
        l.partes.agregar(Clase::Interruptor, "carga por USB con el equipo apagado", Clave::CargaPorUsb);
    }
    // Los modelos viejos contestan por `WMAB` y los nuevos por `WMBB`.
    let por = [(false, "WMAB"), (true, "WMBB")].into_iter().find(|(nueva, m)| l.acpi.tiene(m) && l.limite(*nueva).is_ok());
    if let Some((nueva, _)) = por {
        l.partes.agregar(Clase::LimiteCarga, "cuidado de la batería", Clave::Limite(nueva));
    }
    marcas::controlador(l, diario)
}
