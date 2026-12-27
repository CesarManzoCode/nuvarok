//! Las HP por los dos bloques WMI de su BIOS: teclas, tapa de la cámara y modo
//! tableta por sucesos; perfil térmico (Spectre, Envy y demás que lo ofrecen) y
//! ventiladores (Omen y Victus). Los perfiles de Omen y Victus cambian de números
//! según la placa (`juego`). Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod juego;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, Mando, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla, Ventilador,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, bytes, codigo_de, giro, le32, no_admite, perfiles, suceso};
use wmi::Wmi;

const SUCESOS: &str = "95F24279-4D7B-4334-9387-ACCDC67EF61C";
const BIOS: &str = "5FB7F034-2C63-45E9-BE91-3D44E2C707E4";

controlador::modulo! {
    nombre: "ctl-plataforma-hp",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", BIOS), Regla::otro("acpi-concedido", SUCESOS)],
    firmware: &[],
    iniciar: iniciar,
}

const FIRMA: u32 = 0x5543_4553;
// Órdenes.
const LEER: u32 = 1;
const ESCRIBIR: u32 = 2;
const DE_JUEGO: u32 = 0x20008;
// Consultas.
const HARDWARE: u32 = 0x04;
const TECLA_PULSADA: u32 = 0x0c;
const PERFIL_TERMICO: u32 = 0x4c;
const RADIOS: u32 = 0x05;
/// Cada radio con su número.
const DE_RADIO: [(u32, &str); 3] = [(0, "wifi"), (1, "bluetooth"), (2, "red móvil")];
const CUANTOS_VENTILADORES: u32 = 0x10;
const GIRO: u32 = 0x11;
const GIRO_POSTERIOR: u32 = 0x2d;
const AL_MAXIMO: u32 = 0x26;
const FIJAR_AL_MAXIMO: u32 = 0x27;
const BIT_TABLETA: u32 = 0x04;

const DE_PERFIL: [(Perfil, u32); 4] =
    [(Perfil::Rendimiento, 0), (Perfil::Equilibrado, 1), (Perfil::Fresco, 2), (Perfil::Silencioso, 3)];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Perfil,
    Giro(u8),
    Maximo,
    Radio(u32),
}

struct Hp {
    wmi: Wmi,
    partes: Partes<Clave>,
    tableta: Option<bool>,
    al_maximo: bool,
    juego: Option<juego::Juego>,
}

impl Hp {
    /// Una consulta a la BIOS. `salida` es cuántos bytes se esperan de vuelta.
    fn consulta(&self, orden: u32, consulta: u32, entrada: &[u8], salida: usize) -> Result<Vec<u8>, Fallo> {
        // El número de método dice el tamaño de la respuesta.
        let metodo = match salida {
            0 => 1,
            1..=4 => 2,
            5..=128 => 3,
            129..=1024 => 4,
            _ => 5,
        };
        let mut b = vec![0u8; 16 + entrada.len().max(128)];
        let cabecera = [FIRMA, orden, consulta, entrada.len() as u32];
        for (destino, valor) in b.iter_mut().zip(cabecera.iter().flat_map(|v| v.to_le_bytes())) {
            *destino = valor;
        }
        for (destino, valor) in b.iter_mut().skip(16).zip(entrada) {
            *destino = *valor;
        }
        let r = bytes(self.wmi.llamar(BIOS, 0, metodo, &b)?)?;
        let codigo = le32(&r, 4).ok_or_else(|| Fallo::protocolo("respuesta de la BIOS de HP corta"))?;
        match codigo {
            0 => {
                let mut datos: Vec<u8> = r.into_iter().skip(8).take(salida).collect();
                datos.resize(salida, 0);
                Ok(datos)
            }
            3 | 4 => Err(Fallo::no_soportado(&format!("la BIOS no conoce la consulta {:#x}", consulta))),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("la BIOS contestó {:#x} a la consulta {:#x}", otro, consulta))),
        }
    }

    fn leer_entero(&self, consulta: u32) -> Result<u32, Fallo> {
        let r = self.consulta(LEER, consulta, &[0; 4], 4)?;
        le32(&r, 0).ok_or_else(|| Fallo::protocolo("respuesta corta"))
    }

    fn como_tableta(&self) -> Result<bool, Fallo> {
        Ok(self.leer_entero(HARDWARE)? & BIT_TABLETA != 0)
    }

    fn fijar_maximo(&mut self, si: bool) -> Result<(), Fallo> {
        self.consulta(DE_JUEGO, FIJAR_AL_MAXIMO, &u32::from(si).to_le_bytes(), 0)?;
        self.al_maximo = si;
        Ok(())
    }

    fn tecla(&self, codigo: u32) -> Option<Novedad> {
        Some(match codigo {
            0x02 => Novedad::SubirBrillo,
            0x03 => Novedad::BajarBrillo,
            0x270 => Novedad::Tecla(Tecla::SilencioMicrofono),
            0x21a9 | 0x121a9 => Novedad::Tecla(Tecla::PanelTactil),
            0x216a => Novedad::Tecla(Tecla::Ajustes),
            // Bloqueos y luz del teclado: ya hechos por el firmware.
            0x21a4 | 0x121a4 | 0x21ab | 0x121ab | 0x30021aa | 0x33221aa | 0x36421aa => return None,
            otro => Novedad::Tecla(Tecla::Otra(otro)),
        })
    }

    fn suceso_de(&mut self, id: u32, dato: u32, diario: &mut Diario) -> Vec<Suceso> {
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let que = match id {
            // La base: puede haber cambiado el modo tableta.
            0x01 => match self.como_tableta() {
                Ok(t) if self.tableta != Some(t) => {
                    self.tableta = Some(t);
                    Some(Novedad::Tecla(Tecla::ModoTableta(t)))
                }
                _ => None,
            },
            // La tecla Omen puede traer su código en el propio suceso.
            0x1d if dato != 0 => self.tecla(dato),
            0x04 | 0x1d => match self.leer_entero(TECLA_PULSADA) {
                Ok(c) => self.tecla(c),
                Err(f) => {
                    diario.avisar(format!("tecla: {}", f));
                    None
                }
            },
            0x05 => Some(Novedad::Tecla(Tecla::ModoAvion)),
            0x1a => Some(Novedad::Tecla(Tecla::Camara)),
            0x1b => Some(Novedad::Tecla(Tecla::Perfil)),
            _ => None,
        };
        que.map(|q| suceso(teclas, q)).into_iter().collect()
    }
}

impl Equipo for Hp {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let mut t = String::from("HP por WMI\n");
        if let Some(si) = self.tableta {
            t.push_str(&format!("modo tableta: {}\n", if si { "sí" } else { "no" }));
        }
        t
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Radio(n) => Lectura::Interruptor(self.leer_entero(RADIOS)? & (0x200 << (n * 8)) != 0),
            // Los bits de arriba traen banderas.
            Clave::Perfil => match &self.juego {
                Some(j) => j.leer(self)?,
                None => perfiles(&DE_PERFIL, self.leer_entero(PERFIL_TERMICO)? & 0xff),
            },
            Clave::Giro(n) if self.juego.as_ref().is_some_and(juego::Juego::es_posterior) => {
                // En cientos, uno por ventilador.
                let r = self.consulta(DE_JUEGO, GIRO_POSTERIOR, &[0], 128)?;
                giro(u64::from(r.get(usize::from(n)).copied().unwrap_or(0)) * 100)
            }
            Clave::Giro(n) => {
                let r = self.consulta(DE_JUEGO, GIRO, &[n], 4)?;
                let alto = r.get(2).copied().unwrap_or(0);
                let bajo = r.get(3).copied().unwrap_or(0);
                giro(u64::from(u16::from_be_bytes([alto, bajo])))
            }
            Clave::Maximo => {
                let r = self.consulta(DE_JUEGO, AL_MAXIMO, &[], 4)?;
                let si = le32(&r, 0).unwrap_or(0) != 0;
                Lectura::Ventilador(Ventilador {
                    rpm: None,
                    porciento: si.then_some(100),
                    encendido: true,
                    manual: si,
                    niveles: vec![100],
                })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Radio(n), Orden::Interruptor(si)) => {
                let pedido: u32 = (1 << (n + 8)) | (u32::from(*si) << n);
                self.consulta(ESCRIBIR, RADIOS, &pedido.to_le_bytes(), 0)?;
            }
            (Clave::Perfil, Orden::Perfil(p)) if self.juego.is_some() => {
                let Some(mut j) = self.juego.take() else { return Err(no_admite()) };
                let r = j.fijar(self, *p);
                self.juego = Some(j);
                r?;
            }
            (Clave::Perfil, Orden::Perfil(p)) => {
                let codigo = codigo_de(&DE_PERFIL, *p)?;
                self.consulta(ESCRIBIR, PERFIL_TERMICO, &codigo.to_le_bytes(), 0)?;
            }
            // Solo «al máximo» o lo que mande el firmware: nunca menos.
            (Clave::Maximo, Orden::Ventilador(Mando::Fijo(100))) => self.fijar_maximo(true)?,
            (Clave::Maximo, Orden::Ventilador(Mando::Firmware)) => self.fijar_maximo(false)?,
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        let datos = s.datos.map(bytes).and_then(Result::ok).unwrap_or_default();
        // Según la versión del ACPI, el dato va en el cuarto u octavo byte.
        let dato = match datos.len() {
            8 => le32(&datos, 4),
            16 => le32(&datos, 8),
            n => {
                diario.avisar(format!("suceso de {} bytes", n));
                None
            }
        };
        match (le32(&datos, 0), dato) {
            (Some(id), Some(d)) => self.suceso_de(id, d, diario),
            _ => Vec::new(),
        }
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
        if self.al_maximo {
            self.fijar_maximo(true)?;
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let concedido = marcas::concedido(aparato)?;
    let mut h = Hp { wmi: Wmi::nuevo(concedido.aparato)?, partes: Partes::default(), tableta: None, al_maximo: false, juego: None };
    let con_bios = h.wmi.tiene(BIOS);
    if h.wmi.tiene(SUCESOS) {
        match h.wmi.avisar(&avisos, AVISO) {
            Ok(()) => {
                h.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
                h.despertar(&mut diario)?;
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    if con_bios {
        h.tableta = h.como_tableta().ok();
        // La placa dice si es una Omen o una Victus.
        match marcas::equipo_smbios(concedido.concesion.as_ref()) {
            Ok(e) => match concedido.concesion.embebido().and_then(|ec| juego::buscar(&h, &e.placa, ec)) {
                Ok(j) => h.juego = j,
                Err(f) => diario.avisar(format!("perfiles de la placa {}: {}", e.placa, f)),
            },
            Err(f) => diario.anotar(format!("no se sabe qué placa es: {}", f)),
        }
        match h.leer_entero(RADIOS) {
            Ok(hay) => {
                for (n, nombre) in DE_RADIO {
                    if hay & (1 << n) != 0 {
                        h.partes.agregar(Clase::Interruptor, nombre, Clave::Radio(n));
                    }
                }
            }
            Err(f) => diario.anotar(format!("radios: {}", f)),
        }
        match h.leer_entero(PERFIL_TERMICO) {
            _ if h.juego.is_some() => {
                h.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
            }
            Ok(v) if v & 0xff <= 3 => {
                h.partes.agregar(Clase::Perfil, "perfil térmico", Clave::Perfil);
            }
            Ok(v) => diario.anotar(format!("perfil térmico desconocido: {:#x}", v)),
            Err(f) => diario.anotar(format!("perfil térmico: {}", f)),
        }
        match h.consulta(DE_JUEGO, CUANTOS_VENTILADORES, &[0], 4) {
            Ok(r) => {
                let cuantos = r.first().copied().unwrap_or(0).min(4);
                for n in 0..cuantos {
                    h.partes.agregar(Clase::Sensor, format!("ventilador {}", n + 1), Clave::Giro(n));
                }
                if cuantos != 0 && h.consulta(DE_JUEGO, AL_MAXIMO, &[], 4).is_ok() {
                    h.partes.agregar(Clase::Ventilador, "ventiladores al máximo", Clave::Maximo);
                }
            }
            Err(f) => diario.anotar(format!("ventiladores: {}", f)),
        }
    }
    marcas::controlador(h, diario)
}
