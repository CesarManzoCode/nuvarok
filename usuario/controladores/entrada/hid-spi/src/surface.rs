//! HID sobre SPI en la versión anterior a la norma, la de los Surface Pro X y
//! Laptop 3 (AMD): la dirección del descriptor la da el `_DSM` en su revisión
//! 1, las demás las dice el descriptor, y cada entrada son cuatro bytes de
//! cabecera y un cuerpo (largo, número y contenido).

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

use crate::transporte::{AVISO, CONSULTA_MS, GUID, Identidad, PLAZO_MS, RESPUESTA_MS, SEGUIDOS};

const REVISION: u64 = 1;
const LEER: u8 = 0x0b;
const ESCRIBIR: u8 = 0x02;
const CONSTANTE: u8 = 0xff;
const SINCRONIA: u8 = 0x5a;
const VERSION: u8 = 2;
/// Donde se lee antes de tener el descriptor.
const ENTRADA_INICIAL: u32 = 0x1000;

const DATOS: u8 = 1;
const RESPUESTA_REINICIO: u8 = 3;
const RESPUESTA_FEATURE: u8 = 5;
const DESCRIPTOR_APARATO: u8 = 7;
const DESCRIPTOR_INFORMES: u8 = 8;

const ORDEN: u8 = 0;
const PONER_FEATURE: u8 = 3;
const PEDIR_FEATURE: u8 = 4;
const SALIDA: u8 = 5;

struct Informe {
    clase: u8,
    id: u8,
    contenido: Vec<u8>,
}

pub struct Surface {
    aparato: Box<dyn AparatoSpi>,
    entrada: u32,
    salida: u32,
    ruta: String,
    con_interrupcion: bool,
    pendientes: VecDeque<Vec<u8>>,
    plazo: Option<Instante>,
    dormido: bool,
}

impl Surface {
    pub fn abrir(
        aparato: Box<dyn AparatoSpi>,
        avisos: Avisos,
        ruta: String,
        diario: &mut Diario,
    ) -> Result<(Surface, Vec<u8>, Identidad), Fallo> {
        let (Some(a), Some(guid)) = (aparato.acpi(), GUID) else {
            return Err(Fallo::no_soportado("un aparato HID por SPI que el ACPI no describe"));
        };
        let donde = match a.dsm(guid, REVISION, 1, Valor::Paquete(Vec::new())).map_err(|f| f.en("el _DSM del descriptor"))? {
            Valor::Entero(n) => u32::try_from(n).map_err(|_| Fallo::protocolo("la dirección del descriptor no cabe"))?,
            _ => return Err(Fallo::protocolo("el _DSM no dio la dirección del descriptor")),
        };
        let con_interrupcion = match aparato.vincular_interrupcion(&avisos, AVISO) {
            Ok(()) => true,
            Err(f) => {
                diario.avisar(format!("sin interrupción, se consulta: {}", f));
                false
            }
        };
        let mut s = Surface {
            aparato,
            entrada: ENTRADA_INICIAL,
            salida: 0,
            ruta,
            con_interrupcion,
            pendientes: VecDeque::new(),
            plazo: None,
            dormido: false,
        };
        if let Some(a) = s.aparato.acpi().filter(|a| a.tiene("_RST")) {
            a.evaluar("_RST", &[])?;
        }
        s.esperar(RESPUESTA_REINICIO).map_err(|f| f.en("la respuesta al reinicio"))?;

        // El pedido del descriptor es un cuerpo de ceros.
        s.mandar(donde, &[0; 4])?;
        let d = s.esperar(DESCRIPTOR_APARATO).map_err(|f| f.en("el descriptor del aparato"))?.contenido;
        if d.len() < 24 {
            return Err(Fallo::protocolo(format!("el descriptor del aparato mide {} bytes", d.len())));
        }
        let le = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
        let largo = usize::from(le(4));
        let informes = u32::from(le(6));
        s.entrada = u32::from(le(8));
        s.salida = u32::from(le(12));
        let identidad = Identidad { fabricante: le(18), producto: le(20), version: le(22) };

        s.escribir(informes, ORDEN, 0, &[])?;
        let mut descriptor = s.esperar(DESCRIPTOR_INFORMES).map_err(|f| f.en("el descriptor de informes"))?.contenido;
        if descriptor.len() < largo {
            diario.avisar(format!("el descriptor de informes llegó en {} de {} bytes", descriptor.len(), largo));
        }
        descriptor.truncate(largo);
        Ok((s, descriptor, identidad))
    }

    /// Una escritura: código, dirección, versión y largo del cuerpo, y el cuerpo
    /// (múltiplo de cuatro).
    fn mandar(&self, donde: u32, cuerpo: &[u8]) -> Result<(), Fallo> {
        let largo = cuerpo.len().next_multiple_of(4);
        if largo > 0x0fff || largo.saturating_add(6) > self.aparato.maximo() {
            return Err(Fallo::protocolo("un informe de salida demasiado largo"));
        }
        let d = donde.to_be_bytes();
        let mut b = vec![ESCRIBIR, d[1], d[2], d[3], VERSION | ((largo & 0x0f) << 4) as u8, (largo >> 4) as u8];
        b.extend_from_slice(cuerpo);
        b.resize(largo + 6, 0);
        self.aparato.transferir(&mut [Tramo::Escribir(&b)], PLAZO_MS)
    }

    /// El cuerpo de salida: clase, largo (cuenta tres de más), número y datos.
    fn escribir(&self, donde: u32, clase: u8, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let largo = u16::try_from(datos.len().saturating_add(3))
            .map_err(|_| Fallo::protocolo("un informe de salida demasiado largo"))?;
        let [bajo, alto] = largo.to_le_bytes();
        let mut b = vec![clase, bajo, alto, id];
        b.extend_from_slice(datos);
        b.resize(usize::from(largo) + 4, 0);
        self.mandar(donde, &b)
    }

    fn leer(&self, destino: &mut [u8]) -> Result<(), Fallo> {
        let d = self.entrada.to_be_bytes();
        let pedido = [LEER, d[1], d[2], d[3], CONSTANTE];
        self.aparato.transferir(&mut [Tramo::Escribir(&pedido), Tramo::Leer(destino)], PLAZO_MS)
    }

    fn recibir(&mut self) -> Result<Option<Informe>, Fallo> {
        let mut c = [0u8; 4];
        self.leer(&mut c)?;
        // Sin la sincronía no había nada que leer.
        if c[3] != SINCRONIA || c[0] & 0x0f != VERSION {
            return Ok(None);
        }
        let largo = (usize::from(c[1] >> 4) | usize::from(c[2]) << 4) * 4;
        if largo < 3 || largo > self.aparato.maximo() {
            return Err(Fallo::protocolo(format!("una entrada de {} bytes", largo)));
        }
        let mut b = vec![0u8; largo];
        self.leer(&mut b)?;
        // El largo del cuerpo cuenta sus dos bytes y el número.
        let Some(n) = usize::from(u16::from_le_bytes([b[0], b[1]])).checked_sub(3) else {
            return Err(Fallo::protocolo("una entrada sin cabecera de cuerpo"));
        };
        let Some(contenido) = b.get(3..3 + n) else {
            return Err(Fallo::protocolo("una entrada más corta de lo que dice"));
        };
        Ok(Some(Informe { clase: c[0] >> 4, id: b[2], contenido: contenido.to_vec() }))
    }

    fn entero(i: Informe) -> Vec<u8> {
        let mut b = Vec::with_capacity(i.contenido.len() + 1);
        if i.id != 0 {
            b.push(i.id);
        }
        b.extend_from_slice(&i.contenido);
        b
    }

    fn esperar(&mut self, clase: u8) -> Result<Informe, Fallo> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(RESPUESTA_MS));
        loop {
            match self.recibir()? {
                Some(i) if i.clase == clase => return Ok(i),
                Some(i) if i.clase == DATOS && self.pendientes.len() < SEGUIDOS => {
                    self.pendientes.push_back(Surface::entero(i));
                }
                Some(_) => {}
                None => espera::pausa_ms(1),
            }
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo("el aparato no contestó a tiempo"));
            }
        }
    }

    fn sacar(&mut self) -> Llegada {
        let mut llegada = Llegada::default();
        llegada.informes.extend(self.pendientes.drain(..));
        for _ in 0..SEGUIDOS {
            match self.recibir() {
                Ok(Some(i)) if i.clase == DATOS => llegada.informes.push(Surface::entero(i)),
                Ok(Some(i)) if i.clase == RESPUESTA_REINICIO => llegada.reiniciado = true,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(f) => {
                    llegada.notas.push(format!("entrada: {}", f));
                    break;
                }
            }
            if !self.con_interrupcion {
                break;
            }
        }
        llegada
    }
}

impl Transporte for Surface {
    fn describir(&self) -> String {
        format!(
            "HID por SPI de Surface en {}, {}",
            self.ruta,
            if self.con_interrupcion { "con interrupción" } else { "consultado" }
        )
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        if tipo != TipoInforme::Caracteristica {
            return Err(Fallo::no_soportado("pedir ese informe a un Surface por SPI"));
        }
        self.escribir(self.salida, PEDIR_FEATURE, id, &[])?;
        let r = self.esperar(RESPUESTA_FEATURE)?;
        // La biblioteca quiere el número delante, venga o no en el contenido.
        let mut b = if id != 0 && r.contenido.first() == Some(&id) { r.contenido } else { Surface::entero(r) };
        b.truncate(largo);
        Ok(b)
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let contenido = if id != 0 { datos.get(1..).unwrap_or(&[]) } else { datos };
        match tipo {
            // Estos dos no esperan respuesta.
            TipoInforme::Caracteristica => self.escribir(self.salida, PONER_FEATURE, id, contenido),
            TipoInforme::Salida => self.escribir(self.salida, SALIDA, id, contenido),
            TipoInforme::Entrada => Err(Fallo::no_soportado("escribir un informe de entrada")),
        }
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
        // Este protocolo no tiene orden de energía: solo se deja de leer.
        self.dormido = true;
        self.plazo = None;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.dormido = false;
        self.empezar(0)?;
        Ok(Reanudacion::default())
    }
}
