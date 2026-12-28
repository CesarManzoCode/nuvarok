//! El gmux de los MacBook Pro con dos gráficas (`APP000B`): brillo de la
//! pantalla, cuál de las dos gráficas la maneja y la corriente de la dedicada.
//! Se habla por puertos, directos o por índice, o en memoria, según el modelo.
//! Antes de cambiar de gráfica o apagar la dedicada se le pide al sistema que
//! compruebe que la pantalla queda atendida, y tras cambiarla que haya imagen;
//! si no, se vuelve a la anterior. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso};
use controlador::familias::plataforma::{
    Brillo, Clase, ControladorPlataforma, Lectura, Novedad, Orden, Plataforma, Respuesta, Soltar, Suceso,
};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Contexto, Fallo, Regla, espera};
use marcas::{Equipo, Partes, fuera, no_admite, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-apple-gmux",
    familia: Plataforma,
    reglas: &[Regla::acpi("APP000B")],
    firmware: &[],
    iniciar: iniciar,
}

const VERSION: u16 = 0x04;
const PANTALLA: u16 = 0x10;
const CANAL_DDC: u16 = 0x28;
const EXTERNA: u16 = 0x40;
const CORRIENTE: u16 = 0x50;
const BRILLO_MAXIMO: u16 = 0x70;
const BRILLO: u16 = 0x74;
const MASCARA_BRILLO: u32 = 0x00ff_ffff;
// Por índice.
const VALOR: u16 = 0xc2;
const PEDIR: u16 = 0xd0;
const MANDAR: u16 = 0xd4;
const VUELTAS: u32 = 200;
const PAUSA_US: u64 = 100;
const PLAZO_NS: i64 = 100_000_000;
// En memoria: el registro y la orden; el dato va al principio.
const MEM_REGISTRO: usize = 0x0e;
const MEM_ORDEN: usize = 0x0f;
const MEM_LEER: u8 = 0x00;
const MEM_ESCRIBIR: u8 = 0x40;
/// El ACPI declara 8 bytes, pero se usan 16.
const MEM_LARGO: usize = 16;
/// Con el de memoria el brillo llega hasta aquí.
const MEM_BRILLO_MAXIMO: u32 = 0xffff;
/// Lo que se espera la respuesta del sistema, y lo que se deja a la gráfica de
/// destino para dar imagen antes de preguntar.
const PLAZO_DE_RESPUESTA_NS: i64 = 15_000_000_000;
const ESPERA_DE_IMAGEN_NS: i64 = 3_000_000_000;

#[derive(Clone, Copy)]
enum Clave {
    Brillo,
    Integrada,
    Apagada,
}

enum Acceso {
    Puertos { puertos: Box<dyn PuertosEs>, por_indice: bool },
    Memoria(Registros),
}

/// Lo que se hará, o se está comprobando, con el sistema.
#[derive(Clone, Copy)]
enum Cambio {
    /// Pasar la pantalla a una gráfica.
    Pantalla { integrada: bool },
    Apagar,
    /// Ya cambiada: falta ver que haya imagen.
    Comprobar { integrada: bool },
}

struct Pendiente {
    cambio: Cambio,
    /// Cuándo se hace la pregunta, si aún no se hizo.
    preguntar: Option<i64>,
    plazo: i64,
}

struct Gmux {
    acpi: Box<dyn AparatoAcpi>,
    acceso: Acceso,
    pendiente: Option<Pendiente>,
    por_decir: Vec<Suceso>,
    maximo: u32,
    partes: Partes<Clave>,
    /// Como se la dejó: el aparato no lo dice.
    apagada: bool,
}

impl Gmux {
    /// Espera a que el bit 0 del puerto de mandar sea `puesto`.
    fn esperar(puertos: &dyn PuertosEs, puesto: bool) -> Result<(), Fallo> {
        let plazo = monotonico().saturating_add(PLAZO_NS);
        for _ in 0..VUELTAS {
            if (puertos.leer8(MANDAR)? & 1 != 0) == puesto {
                if puesto {
                    puertos.leer8(PEDIR)?;
                }
                return Ok(());
            }
            if !puesto {
                puertos.leer8(PEDIR)?;
            }
            if monotonico() >= plazo {
                break;
            }
            espera::pausa_us(PAUSA_US);
        }
        Err(Fallo::plazo("el gmux"))
    }

    fn preparar(puertos: &dyn PuertosEs, registro: u16) -> Result<(), Fallo> {
        Self::esperar(puertos, false)?;
        puertos.escribir8(PEDIR, registro as u8)?;
        Self::esperar(puertos, true)
    }

    fn confirmar(puertos: &dyn PuertosEs, registro: u16) -> Result<(), Fallo> {
        Self::esperar(puertos, false)?;
        puertos.escribir8(MANDAR, registro as u8)?;
        Self::esperar(puertos, true)
    }

    /// El de memoria deja la orden a 0 cuando acabó.
    fn esperar_memoria(r: &Registros) -> Result<(), Fallo> {
        for _ in 0..VUELTAS {
            if r.leer8(MEM_ORDEN) == 0 {
                return Ok(());
            }
            espera::pausa_us(PAUSA_US);
        }
        Err(Fallo::plazo("el gmux en memoria"))
    }

    fn pedir_memoria(r: &Registros, registro: u16, orden: u8) -> Result<(), Fallo> {
        r.escribir8(MEM_REGISTRO, registro as u8);
        r.escribir8(MEM_ORDEN, orden);
        Self::esperar_memoria(r)
    }

    fn leer8(&self, registro: u16) -> Result<u8, Fallo> {
        match &self.acceso {
            Acceso::Puertos { puertos, por_indice: false } => puertos.leer8(registro),
            Acceso::Puertos { puertos, .. } => {
                Self::preparar(puertos.as_ref(), registro)?;
                puertos.leer8(VALOR)
            }
            Acceso::Memoria(r) => {
                Self::esperar_memoria(r)?;
                Self::pedir_memoria(r, registro, MEM_LEER | 1)?;
                Ok(r.leer8(0))
            }
        }
    }

    fn leer32(&self, registro: u16) -> Result<u32, Fallo> {
        match &self.acceso {
            Acceso::Puertos { puertos, por_indice: false } => puertos.leer32(registro),
            Acceso::Puertos { puertos, .. } => {
                Self::preparar(puertos.as_ref(), registro)?;
                puertos.leer32(VALOR)
            }
            Acceso::Memoria(r) => {
                Self::esperar_memoria(r)?;
                Self::pedir_memoria(r, registro, MEM_LEER | 4)?;
                // En memoria van con el byte alto primero.
                Ok(u32::from_be(r.leer32(0)))
            }
        }
    }

    fn escribir8(&self, registro: u16, valor: u8) -> Result<(), Fallo> {
        match &self.acceso {
            Acceso::Puertos { puertos, por_indice: false } => puertos.escribir8(registro, valor),
            Acceso::Puertos { puertos, .. } => {
                puertos.escribir8(VALOR, valor)?;
                Self::confirmar(puertos.as_ref(), registro)
            }
            Acceso::Memoria(r) => {
                Self::esperar_memoria(r)?;
                r.escribir8(0, valor);
                Self::pedir_memoria(r, registro, MEM_ESCRIBIR | 1)
            }
        }
    }

    fn escribir32(&self, registro: u16, valor: u32) -> Result<(), Fallo> {
        match &self.acceso {
            Acceso::Puertos { puertos, por_indice: false } => puertos.escribir32(registro, valor),
            Acceso::Puertos { puertos, .. } => {
                for (i, b) in (0..4u16).zip(valor.to_le_bytes()) {
                    puertos.escribir8(VALOR + i, b)?;
                }
                Self::confirmar(puertos.as_ref(), registro)
            }
            Acceso::Memoria(r) => {
                r.escribir32(0, valor.to_be());
                Self::pedir_memoria(r, registro, MEM_ESCRIBIR | 4)
            }
        }
    }

    /// Pone la pantalla (y la salida externa) en una gráfica.
    fn poner_pantalla(&self, integrada: bool) -> Result<(), Fallo> {
        // El canal de identificación primero; la salida externa va con él.
        self.escribir8(CANAL_DDC, if integrada { 1 } else { 2 })?;
        self.escribir8(PANTALLA, if integrada { 2 } else { 3 })?;
        self.escribir8(EXTERNA, if integrada { 2 } else { 3 })
    }

    fn poner_corriente(&mut self, apagada: bool) -> Result<(), Fallo> {
        self.escribir8(CORRIENTE, 1)?;
        self.escribir8(CORRIENTE, if apagada { 0 } else { 3 })?;
        self.apagada = apagada;
        Ok(())
    }

    /// El suceso de la parte a la que toca un cambio.
    fn decir(&mut self, cambio: Cambio, que: Novedad) {
        let apagar = matches!(cambio, Cambio::Apagar);
        let parte = (0..self.partes.cuantas()).find(|i| match self.partes.clave(*i) {
            Some(Clave::Apagada) => apagar,
            Some(Clave::Integrada) => !apagar,
            _ => false,
        });
        if let Some(p) = parte {
            self.por_decir.push(suceso(p, que));
        }
    }

    fn pedir_al_sistema(&mut self, cambio: Cambio) -> Result<(), Fallo> {
        if self.pendiente.is_some() {
            return Err(Fallo::no_soportado("hay otro cambio de gráfica sin terminar"));
        }
        let ahora = monotonico();
        self.pendiente = Some(Pendiente { cambio, preguntar: Some(ahora), plazo: ahora.saturating_add(PLAZO_DE_RESPUESTA_NS) });
        Ok(())
    }

    /// Vuelve a la gráfica de antes y lo dice.
    fn deshacer(&mut self, integrada: bool, porque: &str) {
        let cambio = Cambio::Comprobar { integrada };
        let texto = match self.poner_pantalla(!integrada) {
            Ok(()) => format!("se volvió a la gráfica de antes: {}", porque),
            Err(f) => format!("{}; y no se pudo volver a la gráfica de antes: {}", porque, f),
        };
        self.decir(cambio, Novedad::Fallo(texto));
        self.decir(cambio, Novedad::Cambio);
    }

    fn soltado(&mut self, en_uso: &[String]) -> Result<(), Fallo> {
        let p = self.pendiente.take().filter(|p| p.preguntar.is_none());
        let p = p.ok_or_else(|| Fallo::no_soportado("no hay un cambio de gráfica esperando"))?;
        let porque = en_uso.join("; ");
        match p.cambio {
            Cambio::Pantalla { .. } | Cambio::Apagar if !en_uso.is_empty() => {
                self.decir(p.cambio, Novedad::Fallo(format!("no se cambia: {}", porque)));
            }
            Cambio::Pantalla { integrada } => {
                self.poner_pantalla(integrada)?;
                let ahora = monotonico();
                self.pendiente = Some(Pendiente {
                    cambio: Cambio::Comprobar { integrada },
                    preguntar: Some(ahora.saturating_add(ESPERA_DE_IMAGEN_NS)),
                    plazo: ahora.saturating_add(ESPERA_DE_IMAGEN_NS + PLAZO_DE_RESPUESTA_NS),
                });
                self.decir(p.cambio, Novedad::Cambio);
            }
            Cambio::Apagar => {
                self.poner_corriente(true)?;
                self.decir(p.cambio, Novedad::Cambio);
            }
            Cambio::Comprobar { integrada } => {
                if !en_uso.is_empty() {
                    self.deshacer(integrada, &porque);
                }
            }
        }
        Ok(())
    }

    fn integrada(&self) -> Result<bool, Fallo> {
        Ok(self.leer8(PANTALLA)? & 1 == 0)
    }
}

impl Equipo for Gmux {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let como = match self.acceso {
            Acceso::Puertos { por_indice: true, .. } => "por índice",
            Acceso::Puertos { .. } => "directo",
            Acceso::Memoria(_) => "en memoria",
        };
        format!("gmux {} en {}\n", como, self.acpi.ruta())
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Brillo => {
                let v = u64::from(self.leer32(BRILLO)? & MASCARA_BRILLO);
                let actual = (v * 100 + u64::from(self.maximo) / 2) / u64::from(self.maximo.max(1));
                let niveles: Vec<u32> = (0..=100).collect();
                Lectura::Brillo(Brillo { actual: actual.min(100) as u32, niveles, ..Brillo::default() })
            }
            Clave::Integrada => Lectura::Interruptor(self.integrada()?),
            Clave::Apagada => Lectura::Interruptor(self.apagada),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Brillo, Orden::Brillo(p)) => {
                if *p > 100 {
                    return Err(fuera("el brillo va de 0 a 100"));
                }
                let v = u64::from(*p) * u64::from(self.maximo) / 100;
                self.escribir32(BRILLO, v as u32)?;
            }
            (Clave::Integrada | Clave::Apagada, Orden::Soltado(en_uso)) => self.soltado(en_uso)?,
            (Clave::Integrada, Orden::Interruptor(si)) => {
                if !*si && self.apagada {
                    return Err(Fallo::no_soportado("la gráfica dedicada está apagada: primero hay que encenderla"));
                }
                if self.integrada()? != *si {
                    self.pedir_al_sistema(Cambio::Pantalla { integrada: *si })?;
                }
            }
            (Clave::Apagada, Orden::Interruptor(true)) => {
                if !self.integrada()? {
                    return Err(Fallo::no_soportado("la pantalla la maneja la gráfica dedicada"));
                }
                self.pedir_al_sistema(Cambio::Apagar)?;
            }
            (Clave::Apagada, Orden::Interruptor(false)) => self.poner_corriente(false)?,
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn proximo_plazo(&self) -> i64 {
        if !self.por_decir.is_empty() {
            return 0;
        }
        self.pendiente.as_ref().map_or(i64::MAX, |p| p.preguntar.unwrap_or(p.plazo))
    }

    fn vencer(&mut self, _diario: &mut Diario) -> Vec<Suceso> {
        let ahora = monotonico();
        if let Some(p) = &mut self.pendiente {
            if p.preguntar.is_some_and(|t| t <= ahora) {
                p.preguntar = None;
                let (cambio, que) = match p.cambio {
                    Cambio::Pantalla { integrada } => (p.cambio, Soltar::Grafica { integrada }),
                    Cambio::Apagar => (p.cambio, Soltar::Grafica { integrada: true }),
                    Cambio::Comprobar { integrada } => (p.cambio, Soltar::Imagen { integrada }),
                };
                self.decir(cambio, Novedad::PideSoltar(que));
            } else if p.preguntar.is_none() && p.plazo <= ahora {
                let cambio = p.cambio;
                self.pendiente = None;
                match cambio {
                    Cambio::Comprobar { integrada } => self.deshacer(integrada, "nadie confirmó que haya imagen"),
                    _ => self.decir(cambio, Novedad::Fallo("no se cambia: el sistema no comprobó la pantalla".into())),
                }
            }
        }
        core::mem::take(&mut self.por_decir)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let lista = acpi.recursos()?;
    let acceso = if let Some(n) = lista.iter().position(|r| matches!(r, Recurso::Puertos { .. })) {
        let puertos = acpi.puertos(n)?;
        let mut por_indice = false;
        // Sin versión en los puertos directos, es el de por índice, que
        // contesta a una firma.
        if (puertos.leer8(VERSION)?, puertos.leer8(VERSION + 1)?, puertos.leer8(VERSION + 2)?) == (0xff, 0xff, 0xff) {
            puertos.escribir8(0xcc, 0xaa)?;
            puertos.escribir8(0xcd, 0x55)?;
            puertos.escribir8(0xce, 0)?;
            if (puertos.leer8(0xcc)?, puertos.leer8(0xcd)?) != (0xaa, 0x55) {
                return Err(Fallo::no_soportado("no contesta ningún gmux conocido"));
            }
            por_indice = true;
        }
        Acceso::Puertos { puertos, por_indice }
    } else {
        let (n, base) = lista
            .iter()
            .enumerate()
            .find_map(|(n, r)| match r {
                Recurso::Memoria { base, .. } => Some((n, *base)),
                _ => None,
            })
            .ok_or_else(|| Fallo::protocolo("el gmux sin puertos ni memoria"))?;
        Acceso::Memoria(Registros::desde(acpi.memoria(n)?, (base & 0xfff) as usize, MEM_LARGO)?)
    };
    let mut g = Gmux {
        acpi,
        acceso,
        pendiente: None,
        por_decir: Vec::new(),
        maximo: 0,
        partes: Partes::default(),
        apagada: false,
    };
    g.maximo = match g.acceso {
        Acceso::Memoria(_) => MEM_BRILLO_MAXIMO,
        _ => g.leer32(BRILLO_MAXIMO)? & MASCARA_BRILLO,
    };
    if g.maximo != 0 {
        g.partes.agregar(Clase::BrilloPantalla, "brillo de la pantalla", Clave::Brillo);
    }
    g.partes.agregar(Clase::Interruptor, "gráfica integrada", Clave::Integrada);
    g.partes.agregar(Clase::Interruptor, "gráfica dedicada apagada", Clave::Apagada);
    marcas::controlador(g, diario)
}
