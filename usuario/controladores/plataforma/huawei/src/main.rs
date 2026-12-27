//! Las Huawei MateBook y Honor MagicBook por WMI: un solo método («HWMI») recibe
//! 64 bits y devuelve 256 bytes cuyo primero es el resultado. Límite de carga,
//! luz del teclado y teclas por sucesos. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::Valor;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::buses::concesion::Concesion;
use controlador::{AparatoModulo, Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, bytes, entero, fuera, niveles, no_admite, suceso};
use wmi::Wmi;

const METODO: &str = "ABBC0F5B-8EA1-11D1-A000-C90629100000";
const SUCESOS: &str = "ABBC0F5C-8EA1-11D1-A000-C90629100000";
const SUCESOS_VIEJOS: &str = "59142400-C6A3-40FA-BADB-8A2652834100";
const TECLA_VIEJA: &str = "39142400-C6A3-40FA-BADB-8A2652834100";

controlador::modulo! {
    nombre: "ctl-plataforma-huawei",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", METODO), Regla::otro("wmi", METODO), Regla::otro("wmi", SUCESOS), Regla::otro("wmi", SUCESOS_VIEJOS)],
    firmware: &[],
    iniciar: iniciar,
}

const LEER_CARGA: u64 = 0x1103;
const FIJAR_CARGA: u64 = 0x1003;
const LEER_LUZ: u64 = 0x0602;
const FIJAR_LUZ: u64 = 0x0702;
const LEER_BLOQUEO_FN: u64 = 0x0604;
const FIJAR_BLOQUEO_FN: u64 = 0x0704;
/// El firmware guarda el nivel de la luz multiplicado por dos.
const PASO: u8 = 2;
const NIVEL_MAXIMO: u32 = 2;
/// Los modelos nuevos traen el bloqueo de Fn en dos métodos de la raíz: 0 en
/// el primer byte es que fue bien; el estado, 1 quitado y 2 puesto.
const LEER_FN_ACPI: &str = "GFRS";
const FIJAR_FN_ACPI: &str = "SFRS";

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Limite,
    LuzTeclado,
    BloqueoFn,
}

struct Huawei {
    wmi: Wmi,
    partes: Partes<Clave>,
    concesion: Option<Box<dyn Concesion>>,
    /// El bloqueo de Fn va por los métodos de la raíz.
    fn_por_acpi: bool,
}

impl Huawei {
    /// Los 256 bytes de la respuesta, como vengan.
    fn una_vez(&self, orden: u64) -> Result<Vec<u8>, Fallo> {
        match self.wmi.llamar(METODO, 0, 1, &orden.to_le_bytes())? {
            // Un búfer de 0x104 con cuatro bytes delante, o un paquete de dos.
            Valor::Paquete(p) => match p.into_iter().nth(1) {
                Some(v) => bytes(v),
                None => Err(Fallo::protocolo("paquete HWMI incompleto")),
            },
            v => {
                let b = bytes(v)?;
                match b.get(4..) {
                    Some(resto) if b.len() == 0x104 => Ok(resto.to_vec()),
                    _ => Err(Fallo::protocolo(format!("HWMI devolvió {} bytes", b.len()))),
                }
            }
        }
    }

    fn pedir(&self, orden: u64) -> Result<Vec<u8>, Fallo> {
        let mut r = self.una_vez(orden)?;
        // Hay equipos que solo cumplen a la segunda.
        if r.first() != Some(&0) {
            r = self.una_vez(orden)?;
        }
        match r.first() {
            Some(0) => Ok(r),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("HWMI {:#x}: resultado {:?}", orden & 0xffff, otro))),
        }
    }

    /// Inicio y final de la carga: los dos últimos bytes distintos de cero.
    fn limite(&self) -> Result<(u8, u8), Fallo> {
        // El resultado no se mira: hay equipos que lo dan mal en esta consulta.
        let r = self.una_vez(LEER_CARGA)?;
        let ultimo = r.iter().rposition(|v| *v != 0).unwrap_or(0).max(2);
        match (r.get(ultimo - 1), r.get(ultimo)) {
            (Some(&i), Some(&f)) if i <= 100 && f <= 100 => Ok((i, f)),
            _ => Err(Fallo::protocolo("límites de carga fuera de lo posible")),
        }
    }

    fn fijar_limite(&self, inicio: u8, fin: u8) -> Result<(), Fallo> {
        self.pedir(FIJAR_CARGA | (u64::from(inicio) << 16) | (u64::from(fin) << 24)).map(drop)
    }

    /// 1 quitado y 2 puesto, en el primer byte distinto de cero.
    fn bloqueo_fn(&self) -> Result<bool, Fallo> {
        if let Some(c) = self.concesion.as_ref().filter(|_| self.fn_por_acpi) {
            return match c.metodo_raiz(LEER_FN_ACPI, 0)?.as_slice() {
                [0, 1, ..] => Ok(false),
                [0, 2, ..] => Ok(true),
                otro => Err(Fallo::protocolo(format!("GFRS contestó {:?}", otro.get(..2)))),
            };
        }
        // Tampoco aquí se mira el resultado.
        let r = self.una_vez(LEER_BLOQUEO_FN)?;
        match r.iter().skip(1).find(|v| **v != 0) {
            Some(1) => Ok(false),
            Some(2) => Ok(true),
            otro => Err(Fallo::no_soportado(&format!("un bloqueo de Fn que contesta {:?}", otro))),
        }
    }

    fn nivel(&self) -> Result<u32, Fallo> {
        let crudo = self.pedir(LEER_LUZ)?.get(2).copied().ok_or_else(|| Fallo::protocolo("respuesta corta"))?;
        let nivel = u32::from(crudo / PASO);
        if crudo % PASO != 0 || nivel > NIVEL_MAXIMO {
            return Err(Fallo::no_soportado("la luz del teclado no contesta un nivel"));
        }
        Ok(nivel)
    }

    fn suceso_de(&self, codigo: u64) -> Option<Suceso> {
        let que = match codigo {
            0x281 => Novedad::BajarBrillo,
            0x282 => Novedad::SubirBrillo,
            0x284 => Novedad::Tecla(Tecla::Silencio),
            0x285 => Novedad::Tecla(Tecla::BajarVolumen),
            0x286 => Novedad::Tecla(Tecla::SubirVolumen),
            0x287 => Novedad::Tecla(Tecla::SilencioMicrofono),
            0x288 => Novedad::Tecla(Tecla::Camara),
            0x289 => Novedad::Tecla(Tecla::ModoAvion),
            0x28a => Novedad::Tecla(Tecla::Ajustes),
            0x28b | 0x28e => Novedad::Tecla(Tecla::Otra(codigo as u32)),
            0x293..=0x295 => return self.partes.primera(Clase::LuzTeclado).map(|p| suceso(p, Novedad::Cambio)),
            _ => return None,
        };
        Some(suceso(self.partes.primera(Clase::Teclas)?, que))
    }
}

impl Equipo for Huawei {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "Huawei por WMI\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::BloqueoFn => Lectura::Interruptor(self.bloqueo_fn()?),
            Clave::LuzTeclado => niveles(self.nivel()?, NIVEL_MAXIMO),
            Clave::Limite => {
                let (inicio, fin) = self.limite()?;
                // Sin protección se lee 0 y 0.
                let fin = if fin == 0 { 100 } else { fin };
                Lectura::LimiteCarga(LimiteCarga { inicio: Some(inicio), fin: Some(fin), finales: Vec::new() })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::BloqueoFn, Orden::Interruptor(si)) => {
                let estado = (u64::from(*si) + 1) << 16;
                match self.concesion.as_ref().filter(|_| self.fn_por_acpi) {
                    Some(c) => {
                        if c.metodo_raiz(FIJAR_FN_ACPI, estado)?.first() != Some(&0) {
                            return Err(Fallo::nuevo(Causa::Rechazado, "SFRS no aceptó el cambio"));
                        }
                    }
                    None => drop(self.pedir(FIJAR_BLOQUEO_FN | estado)?),
                }
            }
            (Clave::LuzTeclado, Orden::Brillo(n)) => {
                if *n > NIVEL_MAXIMO {
                    return Err(fuera("nivel de la luz del teclado"));
                }
                self.pedir(FIJAR_LUZ | (u64::from(*n as u8 * PASO) << 16))?;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio, fin: Some(f) }) => {
                let i = match inicio {
                    Some(i) => *i,
                    None => self.limite()?.0.min(f.saturating_sub(5)),
                };
                if *f > 100 || i > *f {
                    return Err(fuera("límite de carga"));
                }
                self.fijar_limite(i, *f)?;
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("falta el final de la carga")),
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        let mut codigo = s.datos.as_ref().and_then(|d| entero(d).ok());
        // La interfaz vieja solo avisa: la tecla se consulta aparte.
        if codigo == Some(0x80) {
            codigo = match self.wmi.consultar(TECLA_VIEJA, 0).and_then(|v| entero(&v)) {
                Ok(c) => Some(c),
                Err(f) => {
                    diario.avisar(format!("tecla: {}", f));
                    None
                }
            };
        }
        codigo.and_then(|c| self.suceso_de(c)).into_iter().collect()
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for f in self.wmi.activar_todos(false) {
            diario.avisar(format!("sucesos: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        for f in self.wmi.activar_todos(true) {
            diario.avisar(format!("sucesos: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let (acpi, concesion) = match aparato {
        AparatoModulo::Otro { .. } => {
            let c = marcas::concedido(aparato)?;
            (c.aparato, Some(c.concesion))
        }
        otro => (otro.acpi()?, None),
    };
    let mut h = Huawei { wmi: Wmi::nuevo(acpi)?, partes: Partes::default(), concesion, fn_por_acpi: false };
    // Si el equipo no tiene el método, se sigue por WMI.
    h.fn_por_acpi = h.concesion.as_ref().is_some_and(|c| match c.metodo_raiz(LEER_FN_ACPI, 0) {
        Ok(_) => true,
        Err(f) => {
            if f.causa != Causa::Ausente {
                diario.avisar(format!("GFRS: {}", f));
            }
            false
        }
    });
    if h.wmi.tiene(SUCESOS) || h.wmi.tiene(SUCESOS_VIEJOS) {
        match h.wmi.avisar(&avisos, AVISO) {
            Ok(()) => {
                h.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
                h.despertar(&mut diario)?;
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    if h.wmi.tiene(METODO) {
        match h.limite() {
            Ok(_) => {
                h.partes.agregar(Clase::LimiteCarga, "límites de carga", Clave::Limite);
            }
            Err(f) => diario.anotar(format!("límite de carga: {}", f)),
        }
        match h.bloqueo_fn() {
            Ok(_) => {
                h.partes.agregar(Clase::Interruptor, "bloqueo de Fn", Clave::BloqueoFn);
            }
            Err(f) => diario.anotar(format!("bloqueo de Fn: {}", f)),
        }
        match h.nivel() {
            Ok(_) => {
                h.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
            }
            Err(f) => diario.anotar(format!("luz del teclado: {}", f)),
        }
    }
    marcas::controlador(h, diario)
}
