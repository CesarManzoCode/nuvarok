//! Un controlador de GPIO de otro servicio. Es el único aparato que toman varios
//! a la vez: lo que tiene un solo dueño es cada línea.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::publicado::{codigo_bus, ruta_corta};
use administrador::{Cliente as Administrador, Obtenido};
use biblioteca::Canal;
use biblioteca::sinc::Mutex;

use super::acpi::FuenteGpio;
use super::{Enlace, Escritor, Lector, Llegada, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Salida, Servidor, orden_desconocida};
use crate::avisos::Avisos;
use crate::buses::gpio::{Disparo, Gpio, LineaGpio, Tiro};
use crate::fallo::{Causa, Con, Fallo};

const TOMAR: u32 = PRIMERA_ORDEN;
const SOLTAR: u32 = PRIMERA_ORDEN + 1;
const LEER: u32 = PRIMERA_ORDEN + 2;
const ESCRIBIR: u32 = PRIMERA_ORDEN + 3;
const ENTRADA: u32 = PRIMERA_ORDEN + 4;
const REBOTE: u32 = PRIMERA_ORDEN + 5;
const VINCULAR: u32 = PRIMERA_ORDEN + 6;
const CONFIRMAR: u32 = PRIMERA_ORDEN + 7;

/// Líneas que puede tener tomadas un cliente.
const MAX_LINEAS: usize = 4096;

/// La ruta con que se publica el controlador que está en `ruta_acpi`.
pub fn ruta_publicada(ruta_acpi: &str) -> String {
    ruta_corta(&format!("gpio:{}", super::acpi::normal(ruta_acpi)))
}

fn codigo_tiro(t: Tiro) -> u8 {
    match t {
        Tiro::Igual => 0,
        Tiro::Ninguno => 1,
        Tiro::Arriba => 2,
        Tiro::Abajo => 3,
    }
}

fn tiro_de(c: u8) -> Result<Tiro, Fallo> {
    Ok(match c {
        0 => Tiro::Igual,
        1 => Tiro::Ninguno,
        2 => Tiro::Arriba,
        3 => Tiro::Abajo,
        _ => return Err(Fallo::protocolo(format!("el tiro {} de una línea GPIO no existe", c))),
    })
}

fn codigo_disparo(d: Disparo) -> u8 {
    match d {
        Disparo::FlancoSubida => 0,
        Disparo::FlancoBajada => 1,
        Disparo::AmbosFlancos => 2,
        Disparo::NivelAlto => 3,
        Disparo::NivelBajo => 4,
    }
}

fn disparo_de(c: u8) -> Result<Disparo, Fallo> {
    Ok(match c {
        0 => Disparo::FlancoSubida,
        1 => Disparo::FlancoBajada,
        2 => Disparo::AmbosFlancos,
        3 => Disparo::NivelAlto,
        4 => Disparo::NivelBajo,
        _ => return Err(Fallo::protocolo(format!("el disparo {} de una línea GPIO no existe", c))),
    })
}

// --- Cliente -----------------------------------------------------------------------------

/// El controlador, del lado de quien usa sus líneas.
pub struct Cliente {
    enlace: Arc<Enlace>,
    nombre: String,
    cantidad: u32,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let enlace = Arc::new(Enlace::nuevo(canal));
        let r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let (nombre, cantidad) = (l.texto()?, l.u32()?);
        Ok(Cliente { enlace, nombre, cantidad })
    }
}

impl Gpio for Cliente {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn cantidad(&self) -> u32 {
        self.cantidad
    }

    fn tomar(&self, linea: u32) -> Result<Box<dyn LineaGpio>, Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(linea);
        self.enlace.pedir(TOMAR, &p, PLAZO_CORTO_MS)?;
        Ok(Box::new(Linea { enlace: self.enlace.clone(), linea }))
    }
}

struct Linea {
    enlace: Arc<Enlace>,
    linea: u32,
}

impl Linea {
    fn con(&self) -> Escritor {
        let mut p = Escritor::nuevo();
        p.u32(self.linea);
        p
    }

    fn mandar(&self, orden: u32, valor: u32) -> Result<(), Fallo> {
        let mut p = self.con();
        p.u32(valor);
        self.enlace.pedir(orden, &p, PLAZO_CORTO_MS).map(drop)
    }
}

impl LineaGpio for Linea {
    fn leer(&self) -> Result<bool, Fallo> {
        self.enlace.pedir(LEER, &self.con(), PLAZO_CORTO_MS)?.lector().logico()
    }

    fn escribir(&self, alto: bool) -> Result<(), Fallo> {
        self.mandar(ESCRIBIR, u32::from(alto))
    }

    fn entrada(&self, tiro: Tiro) -> Result<(), Fallo> {
        self.mandar(ENTRADA, u32::from(codigo_tiro(tiro)))
    }

    fn fijar_rebote(&self, us: u32) -> Result<(), Fallo> {
        self.mandar(REBOTE, us)
    }

    fn vincular(&self, disparo: Disparo, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let mut p = self.con();
        p.u8(codigo_disparo(disparo));
        self.enlace.con_aviso(VINCULAR, &mut p, avisos, aviso)
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.enlace.pedir(CONFIRMAR, &self.con(), PLAZO_CORTO_MS).map(drop)
    }
}

impl Drop for Linea {
    fn drop(&mut self) {
        // Si el otro lado ya no está, la línea también se soltó allá.
        let _ = self.enlace.pedir(SOLTAR, &self.con(), PLAZO_CORTO_MS);
    }
}

// --- Servidor ----------------------------------------------------------------------------

/// Atiende a un cliente con un controlador local. Sus líneas se sueltan con él.
pub struct Atendido {
    gpio: Arc<dyn Gpio>,
    lineas: Vec<(u32, Box<dyn LineaGpio>)>,
}

impl Atendido {
    pub fn nuevo(gpio: Arc<dyn Gpio>) -> Atendido {
        Atendido { gpio, lineas: Vec::new() }
    }

    fn linea(&self, numero: u32) -> Result<&dyn LineaGpio, Fallo> {
        let hallada = self.lineas.iter().find(|(n, _)| *n == numero);
        hallada.map(|(_, l)| &**l).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la línea {} no está tomada", numero)))
    }
}

impl Servidor for Atendido {
    fn cuenta(&self) -> bool {
        false
    }

    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        if orden == PRESENTAR {
            e.texto(&self.gpio.nombre()).u32(self.gpio.cantidad());
            return Ok(e.into());
        }
        let numero = p.u32()?;
        match orden {
            TOMAR => {
                if self.lineas.len() >= MAX_LINEAS || numero >= self.gpio.cantidad() {
                    return Err(Fallo::nuevo(Causa::Argumento, format!("la línea {} no existe en {}", numero, self.gpio.nombre())));
                }
                let linea = self.gpio.tomar(numero)?;
                self.lineas.push((numero, linea));
            }
            SOLTAR => self.lineas.retain(|(n, _)| *n != numero),
            LEER => {
                e.logico(self.linea(numero)?.leer()?);
            }
            ESCRIBIR => self.linea(numero)?.escribir(p.u32()? != 0)?,
            ENTRADA => self.linea(numero)?.entrada(tiro_de(p.u32()? as u8)?)?,
            REBOTE => self.linea(numero)?.fijar_rebote(p.u32()?)?,
            VINCULAR => {
                let disparo = disparo_de(p.u8()?)?;
                let avisos = llega.aviso(p)?;
                self.linea(numero)?.vincular(disparo, &avisos, 0)?;
            }
            CONFIRMAR => self.linea(numero)?.confirmar()?,
            _ => return Err(orden_desconocida(orden)),
        }
        Ok(e.into())
    }
}

// --- Por el administrador ------------------------------------------------------------------

/// Las líneas de cualquier controlador que esté publicado en el administrador.
pub struct PorAdministrador {
    administrador: Administrador,
    abiertos: Mutex<Vec<(String, Cliente)>>,
}

impl PorAdministrador {
    pub fn nuevo(administrador: Administrador) -> PorAdministrador {
        PorAdministrador { administrador, abiertos: Mutex::new(Vec::new()) }
    }

    fn abrir(&self, rutas: &[String]) -> Result<(String, Cliente), Fallo> {
        let (lista, _) = self.administrador.listar().con("administrador: LISTAR")?;
        for ruta in rutas {
            if let Some(e) = lista.iter().find(|e| e.bus == codigo_bus::GPIO && e.ruta() == ruta) {
                return match self.administrador.tomar(ruta).con(&format!("administrador: OBTENER {}", e.nombre()))? {
                    Obtenido::Remoto(canal) => Ok((ruta.clone(), Cliente::nuevo(canal)?)),
                    _ => Err(Fallo::protocolo(format!("«{}» no es un controlador de GPIO", ruta))),
                };
            }
        }
        // Puede estar por arrancar: el que pide lo intenta otra vez.
        Err(Fallo::sistema(
            &format!("nadie maneja todavía las líneas de {}", rutas.first().map_or("?", String::as_str)),
            biblioteca::Error::DebeEsperar,
        ))
    }
}

impl FuenteGpio for PorAdministrador {
    fn tomar(&self, controladores: &[String], linea: u32) -> Result<Box<dyn LineaGpio>, Fallo> {
        let rutas: Vec<String> = controladores.iter().map(|c| ruta_publicada(c)).collect();
        let mut abiertos = self.abiertos.tomar();
        if let Some(i) = abiertos.iter().position(|(r, _)| rutas.contains(r)) {
            match abiertos[i].1.tomar(linea) {
                // Quien lo manejaba se fue: se busca de nuevo.
                Err(f) if f.causa == Causa::Ausente => drop(abiertos.remove(i)),
                otro => return otro,
            }
        }
        let nuevo = self.abrir(&rutas)?;
        let tomada = nuevo.1.tomar(linea);
        abiertos.push(nuevo);
        tomada
    }
}
