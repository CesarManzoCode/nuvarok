//! El cable de HID sobre SPI. Una lectura es código, dirección de tres bytes y
//! un 0xFF, y después los datos; una escritura, código, dirección e informe en
//! múltiplos de cuatro. Cada entrada son una cabecera (versión, largo y
//! sincronía) y un cuerpo (clase, largo, número y contenido).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::acpi::Valor;
use controlador::buses::spi::{AparatoSpi, Tramo};
use controlador::familias::entrada::Reanudacion;
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, espera};
use hid::{Llegada, TipoInforme, Transporte};

pub const AVISO: u32 = 1;
pub const PLAZO_MS: u32 = 100;
pub const RESPUESTA_MS: u64 = 1000;
pub const CONSULTA_MS: u64 = 10;
/// Informes seguidos que se sacan de una vez.
pub const SEGUIDOS: usize = 32;
/// El `_DSM` de HID sobre SPI, en su revisión 2.
pub const GUID: Option<[u8; 16]> = biblioteca::acpi::uuid("6e2ac436-0fcf-41af-a265-b32a220dcfab");
const REVISION: u64 = 2;

const DATOS: u8 = 1;
const RESPUESTA_REINICIO: u8 = 3;
const RESPUESTA_FEATURE: u8 = 5;
const DESCRIPTOR_APARATO: u8 = 7;
const DESCRIPTOR_INFORMES: u8 = 8;
const RESPUESTA_PONER: u8 = 9;
const RESPUESTA_SALIDA: u8 = 10;
const RESPUESTA_ENTRADA: u8 = 11;

const PEDIR_APARATO: u8 = 1;
const PEDIR_INFORMES: u8 = 2;
const PONER_FEATURE: u8 = 3;
const PEDIR_FEATURE: u8 = 4;
const SALIDA: u8 = 5;
const PEDIR_ENTRADA: u8 = 6;
const ORDEN: u8 = 7;
const ORDEN_ENERGIA: u8 = 1;
const ENCENDIDO: u8 = 1;
const DORMIDO: u8 = 2;

/// Lo que interesa del descriptor del aparato.
pub struct Identidad {
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
}

/// Dónde y con qué códigos se habla.
struct Registros {
    cabecera: u32,
    cuerpo: u32,
    salida: u32,
    leer: u8,
    escribir: u8,
}

struct Informe {
    clase: u8,
    id: u8,
    contenido: Vec<u8>,
}

pub struct Spi {
    aparato: Box<dyn AparatoSpi>,
    r: Registros,
    ruta: String,
    con_interrupcion: bool,
    /// Entradas que llegaron mientras se esperaba una respuesta.
    pendientes: VecDeque<Vec<u8>>,
    /// Lo que va llegando de un cuerpo partido.
    partes: Vec<u8>,
    plazo: Option<Instante>,
    dormido: bool,
}

fn parametro(aparato: &dyn AparatoSpi, funcion: u64) -> Result<Valor, Fallo> {
    let (Some(a), Some(guid)) = (aparato.acpi(), GUID) else {
        return Err(Fallo::no_soportado("un aparato HID por SPI que el ACPI no describe"));
    };
    a.dsm(guid, REVISION, funcion, Valor::Paquete(Vec::new())).map_err(|f| f.en(&format!("la función {} del _DSM", funcion)))
}

fn entero(aparato: &dyn AparatoSpi, funcion: u64) -> Result<u32, Fallo> {
    match parametro(aparato, funcion)? {
        Valor::Entero(n) => u32::try_from(n).map_err(|_| Fallo::protocolo("una dirección del _DSM no cabe")),
        _ => Err(Fallo::protocolo(format!("la función {} del _DSM no dio un número", funcion))),
    }
}

/// Un código de operación, que viene como bytes.
fn codigo(aparato: &dyn AparatoSpi, funcion: u64) -> Result<u8, Fallo> {
    match parametro(aparato, funcion)? {
        Valor::Bytes(b) => b.first().copied().ok_or_else(|| Fallo::protocolo("un código de SPI vacío")),
        Valor::Entero(n) => Ok(n as u8),
        _ => Err(Fallo::protocolo(format!("la función {} del _DSM no dio un código", funcion))),
    }
}

fn direccion(codigo: u8, d: u32) -> [u8; 4] {
    let d = d.to_be_bytes();
    [codigo, d[1], d[2], d[3]]
}

impl Spi {
    /// Reinicia el aparato y lee sus dos descriptores.
    pub fn abrir(
        aparato: Box<dyn AparatoSpi>,
        avisos: Avisos,
        ruta: String,
        diario: &mut Diario,
    ) -> Result<(Spi, Vec<u8>, Identidad), Fallo> {
        let a = aparato.as_ref();
        let r = Registros {
            cabecera: entero(a, 1)?,
            cuerpo: entero(a, 2)?,
            salida: entero(a, 3)?,
            leer: codigo(a, 4)?,
            escribir: codigo(a, 5)?,
        };
        let modo = entero(a, 6).unwrap_or(0);
        diario.anotar(format!(
            "cabecera {:#x}, cuerpo {:#x}, salida {:#x}, códigos {:#04x}/{:#04x}, modo de hilos {:#x}",
            r.cabecera, r.cuerpo, r.salida, r.leer, r.escribir, modo
        ));
        let con_interrupcion = match aparato.vincular_interrupcion(&avisos, AVISO) {
            Ok(()) => true,
            Err(f) => {
                diario.avisar(format!("sin interrupción, se consulta: {}", f));
                false
            }
        };
        let mut spi =
            Spi { aparato, r, ruta, con_interrupcion, pendientes: VecDeque::new(), partes: Vec::new(), plazo: None, dormido: false };
        spi.reiniciar()?;

        spi.escribir(PEDIR_APARATO, 0, &[])?;
        let d = spi.esperar(DESCRIPTOR_APARATO).map_err(|f| f.en("el descriptor del aparato"))?.contenido;
        if d.len() < 24 {
            return Err(Fallo::protocolo(format!("el descriptor del aparato mide {} bytes", d.len())));
        }
        let le = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
        if le(2) != 0x0300 {
            return Err(Fallo::no_soportado("esta versión de HID sobre SPI (solo la 3.0)"));
        }
        let largo = usize::from(le(4));
        let identidad = Identidad { fabricante: le(12), producto: le(14), version: le(16) };

        spi.escribir(PEDIR_INFORMES, 0, &[])?;
        let mut descriptor = spi.esperar(DESCRIPTOR_INFORMES).map_err(|f| f.en("el descriptor de informes"))?.contenido;
        if descriptor.len() < largo {
            return Err(Fallo::protocolo(format!("el descriptor de informes llegó en {} de {} bytes", descriptor.len(), largo)));
        }
        descriptor.truncate(largo);
        Ok((spi, descriptor, identidad))
    }

    /// Lo reinicia por el ACPI y espera a que lo diga.
    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.pendientes.clear();
        self.partes.clear();
        if let Some(a) = self.aparato.acpi().filter(|a| a.tiene("_RST")) {
            a.evaluar("_RST", &[])?;
        }
        self.esperar(RESPUESTA_REINICIO).map_err(|f| f.en("la respuesta al reinicio"))?;
        Ok(())
    }

    fn leer_en(&self, donde: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        let d = direccion(self.r.leer, donde);
        let aprobacion = [d[0], d[1], d[2], d[3], 0xff];
        self.aparato.transferir(&mut [Tramo::Escribir(&aprobacion), Tramo::Leer(destino)], PLAZO_MS)
    }

    fn escribir(&self, clase: u8, id: u8, contenido: &[u8]) -> Result<(), Fallo> {
        let largo = u16::try_from(contenido.len()).map_err(|_| Fallo::protocolo("un informe de salida demasiado largo"))?;
        let mut b = direccion(self.r.escribir, self.r.salida).to_vec();
        b.push(clase);
        b.extend_from_slice(&largo.to_le_bytes());
        b.push(id);
        b.extend_from_slice(contenido);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        self.aparato.transferir(&mut [Tramo::Escribir(&b)], PLAZO_MS)
    }

    /// Lee una entrada si la hay entera; `None` si no hay nada o falta otra
    /// parte.
    fn recibir(&mut self) -> Result<Option<Informe>, Fallo> {
        let mut c = [0u8; 4];
        self.leer_en(self.r.cabecera, &mut c)?;
        let c = u32::from_le_bytes(c);
        // Sin la sincronía no había nada que leer.
        if c >> 24 != 0x5a || c & 0x0f != 3 {
            return Ok(None);
        }
        let largo = ((c >> 8) & 0x3fff) as usize * 4;
        if largo == 0 || largo > self.aparato.maximo() || self.partes.len().saturating_add(largo) > 0x2_0000 {
            self.partes.clear();
            return Err(Fallo::protocolo(format!("una entrada de {} bytes", largo)));
        }
        let mut cuerpo = vec![0u8; largo];
        self.leer_en(self.r.cuerpo, &mut cuerpo)?;
        self.partes.extend_from_slice(&cuerpo);
        if c & 1 << 22 == 0 {
            return Ok(None);
        }
        let b = core::mem::take(&mut self.partes);
        let contenido = b.get(1..3).map(|l| usize::from(u16::from_le_bytes([l[0], l[1]])));
        let (Some(n), Some(&clase), Some(&id)) = (contenido, b.first(), b.get(3)) else {
            return Err(Fallo::protocolo("una entrada sin cabecera de cuerpo"));
        };
        let Some(contenido) = b.get(4..4 + n) else {
            return Err(Fallo::protocolo("una entrada más corta de lo que dice"));
        };
        Ok(Some(Informe { clase, id, contenido: contenido.to_vec() }))
    }

    /// El informe de entrada como lo quiere la biblioteca: con su número delante.
    fn entero(i: Informe) -> Vec<u8> {
        let mut b = Vec::with_capacity(i.contenido.len() + 1);
        if i.id != 0 {
            b.push(i.id);
        }
        b.extend_from_slice(&i.contenido);
        b
    }

    /// Espera una respuesta de esa clase, guardando las entradas que lleguen.
    fn esperar(&mut self, clase: u8) -> Result<Informe, Fallo> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(RESPUESTA_MS));
        loop {
            match self.recibir()? {
                Some(i) if i.clase == clase => return Ok(i),
                Some(i) if i.clase == DATOS => {
                    if self.pendientes.len() < SEGUIDOS {
                        self.pendientes.push_back(Spi::entero(i));
                    }
                }
                Some(_) => {}
                None => {
                    if Instante::ahora() >= limite {
                        return Err(Fallo::protocolo("el aparato no contestó a tiempo"));
                    }
                    espera::pausa_ms(1);
                }
            }
        }
    }

    fn sacar(&mut self) -> Llegada {
        let mut llegada = Llegada::default();
        llegada.informes.extend(self.pendientes.drain(..));
        for _ in 0..SEGUIDOS {
            match self.recibir() {
                Ok(Some(i)) if i.clase == DATOS => llegada.informes.push(Spi::entero(i)),
                // Se reinició solo: hay que volver a prepararlo.
                Ok(Some(i)) if i.clase == RESPUESTA_REINICIO => llegada.reiniciado = true,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(f) => {
                    llegada.notas.push(format!("entrada: {}", f));
                    break;
                }
            }
            // Con consulta se lee una vez; con interrupción, lo que haya.
            if !self.con_interrupcion {
                break;
            }
        }
        llegada
    }

    fn energia(&mut self, estado: u8) -> Result<(), Fallo> {
        self.escribir(ORDEN, ORDEN_ENERGIA, &[estado])
    }
}

impl Transporte for Spi {
    fn describir(&self) -> String {
        format!(
            "HID por SPI en {}, {}",
            self.ruta,
            if self.con_interrupcion { "con interrupción" } else { "consultado" }
        )
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let (orden, respuesta) = match tipo {
            TipoInforme::Caracteristica => (PEDIR_FEATURE, RESPUESTA_FEATURE),
            TipoInforme::Entrada => (PEDIR_ENTRADA, RESPUESTA_ENTRADA),
            TipoInforme::Salida => return Err(Fallo::no_soportado("pedir un informe de salida")),
        };
        self.escribir(orden, id, &[])?;
        let mut b = Spi::entero(self.esperar(respuesta)?);
        b.truncate(largo);
        Ok(b)
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        // El número va en la cabecera y no se repite en el contenido.
        let contenido = if id != 0 { datos.get(1..).unwrap_or(&[]) } else { datos };
        let (orden, respuesta) = match tipo {
            TipoInforme::Caracteristica => (PONER_FEATURE, RESPUESTA_PONER),
            TipoInforme::Salida => (SALIDA, RESPUESTA_SALIDA),
            TipoInforme::Entrada => return Err(Fallo::no_soportado("escribir un informe de entrada")),
        };
        self.escribir(orden, id, contenido)?;
        self.esperar(respuesta)?;
        Ok(())
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        if self.con_interrupcion {
            self.aparato.confirmar_interrupcion()?;
        } else {
            self.plazo = Some(Instante::ahora().mas(Duracion::desde_ms(CONSULTA_MS)));
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Llegada {
        if numero != AVISO || self.dormido {
            return Llegada::default();
        }
        let mut llegada = self.sacar();
        if let Err(f) = self.aparato.confirmar_interrupcion() {
            llegada.notas.push(format!("no se confirmó la interrupción: {}", f));
        }
        llegada
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        self.plazo
    }

    fn vencer(&mut self, ahora: Instante) -> Llegada {
        if self.plazo.is_none_or(|p| ahora < p) {
            return Llegada::default();
        }
        self.plazo = Some(ahora.mas(Duracion::desde_ms(CONSULTA_MS)));
        self.sacar()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        self.dormido = true;
        self.plazo = None;
        match self.energia(DORMIDO) {
            Ok(()) => Vec::new(),
            Err(f) => vec![format!("no pasó a dormir: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.energia(ENCENDIDO)?;
        self.dormido = false;
        self.empezar(0)?;
        Ok(Reanudacion::default())
    }
}
