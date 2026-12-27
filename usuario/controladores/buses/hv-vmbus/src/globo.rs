//! La memoria dinámica de Hyper-V: cada dos segundos se le dice al anfitrión
//! cuánta memoria hay libre y en uso, y cuando pide se le presta o se le recupera
//! (el globo). No se admite agregar memoria en caliente.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use comun_globo::{Globo, PAGINA};
use controlador::buses::vmbus::{CanalVmbus, PaqueteVmbus};
use controlador::{Avisos, Causa, Fallo, espera};

const PEDIR_VERSION: u16 = 1;
const RESPUESTA_VERSION: u16 = 2;
const CAPACIDADES: u16 = 3;
const RESPUESTA_CAPACIDADES: u16 = 4;
const ESTADO: u16 = 5;
const INFLAR: u16 = 6;
const INFLADO: u16 = 7;
const DESINFLAR: u16 = 8;
const DESINFLADO: u16 = 9;
const AGREGAR_MEMORIA: u16 = 10;
const RESPUESTA_AGREGAR: u16 = 11;
/// De la más nueva a la más vieja (mayor en los 16 bits altos).
const VERSIONES: [u32; 3] = [2 << 16, 1 << 16, 3];
const PUEDE_GLOBO: u64 = 1;
/// Rangos por respuesta.
const POR_MENSAJE: usize = 128;
const ANILLO: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Paso {
    Version(usize),
    Capacidades,
    Listo,
    Rechazado,
}

pub struct Memoria {
    canal: crate::canal::Canal,
    globo: Globo,
    paso: Paso,
    transaccion: u32,
    pub pedidas: u64,
}

fn encabezar(tipo: u16, transaccion: u32, cuerpo: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(8 + cuerpo.len());
    m.extend_from_slice(&tipo.to_le_bytes());
    m.extend_from_slice(&((8 + cuerpo.len()) as u16).to_le_bytes());
    m.extend_from_slice(&transaccion.to_le_bytes());
    m.extend_from_slice(cuerpo);
    m
}

fn palabra(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

impl Memoria {
    pub fn nueva(mut canal: crate::canal::Canal, avisos: &Avisos, aviso: u32) -> Result<Memoria, Fallo> {
        // La dirección que entiende el anfitrión es la física.
        let globo = Globo::nuevo(64)?;
        canal.abrir(ANILLO, ANILLO, &[], avisos, aviso)?;
        let mut m = Memoria { canal, globo, paso: Paso::Version(0), transaccion: 0, pedidas: 0 };
        m.pedir_version(0)?;
        Ok(m)
    }

    fn mandar(&mut self, tipo: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        self.transaccion = self.transaccion.wrapping_add(1);
        let m = encabezar(tipo, self.transaccion, cuerpo);
        self.canal.enviar(0, &m, false)
    }

    /// Manda insistiendo mientras el anillo esté lleno.
    fn insistir(&mut self, tipo: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        let mut resultado = self.mandar(tipo, cuerpo);
        for _ in 0..50 {
            match &resultado {
                Err(f) if f.causa == Causa::Lleno => {
                    espera::pausa_ms(20);
                    resultado = self.mandar(tipo, cuerpo);
                }
                _ => break,
            }
        }
        resultado
    }

    fn pedir_version(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(&version) = VERSIONES.get(i) else {
            self.paso = Paso::Rechazado;
            return Err(Fallo::nuevo(Causa::NoSoportado, "Hyper-V no acepta ninguna versión conocida de memoria dinámica"));
        };
        self.paso = Paso::Version(i);
        let mut c = Vec::new();
        c.extend_from_slice(&version.to_le_bytes());
        // Último intento.
        c.extend_from_slice(&u32::from(i + 1 == VERSIONES.len()).to_le_bytes());
        self.mandar(PEDIR_VERSION, &c)
    }

    pub fn describir(&self) -> String {
        match self.paso {
            Paso::Listo => format!("memoria dinámica: {} páginas prestadas de {} pedidas", self.globo.paginas(), self.pedidas),
            Paso::Rechazado => String::from("memoria dinámica: rechazada por Hyper-V"),
            _ => String::from("memoria dinámica: negociando"),
        }
    }

    pub fn atender(&mut self) -> Result<(), Fallo> {
        while let Some(PaqueteVmbus { datos, .. }) = self.canal.recibir()? {
            let tipo = datos.get(0..2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
            let largo = datos.get(2..4).map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])));
            let Some(d) = datos.get(..largo).filter(|d| d.len() >= 8) else { continue };
            match (tipo, self.paso) {
                (RESPUESTA_VERSION, Paso::Version(i)) => {
                    if d.get(8).is_some_and(|b| b & 1 != 0) {
                        self.paso = Paso::Capacidades;
                        let mut c = Vec::new();
                        // Globo sí, agregar memoria no; sin mínimo ni máximo de páginas.
                        for v in [PUEDE_GLOBO, 0, u64::MAX] {
                            c.extend_from_slice(&v.to_le_bytes());
                        }
                        self.mandar(CAPACIDADES, &c)?;
                    } else {
                        self.pedir_version(i + 1)?;
                    }
                }
                (RESPUESTA_CAPACIDADES, Paso::Capacidades) => {
                    self.paso = if d.get(8).is_some_and(|b| b & 1 != 0) { Paso::Listo } else { Paso::Rechazado };
                    if self.paso == Paso::Rechazado {
                        return Err(Fallo::nuevo(Causa::Rechazado, "Hyper-V no aceptó las capacidades de memoria dinámica"));
                    }
                    self.informar()?;
                }
                (INFLAR, Paso::Listo) => self.inflar(palabra(d, 8))?,
                (DESINFLAR, Paso::Listo) => self.desinflar(d)?,
                (AGREGAR_MEMORIA, Paso::Listo) => {
                    // Ninguna página agregada y no reintentar.
                    self.mandar(RESPUESTA_AGREGAR, &[0; 8])?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// El informe de presión que el anfitrión espera a cada rato.
    pub fn informar(&mut self) -> Result<(), Fallo> {
        if self.paso != Paso::Listo {
            return Ok(());
        }
        let (total, libre) = nv::anfitrion::memoria().map_err(|e| Fallo::sistema("Anfitrion (memoria)", e))?;
        let mut c = Vec::new();
        // Libre, en uso (con lo prestado), archivo de paginación y libre en cero.
        for v in [libre / PAGINA, total.saturating_sub(libre) / PAGINA, 0, 0] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        c.extend_from_slice(&0u64.to_le_bytes());
        match self.mandar(ESTADO, &c) {
            // El próximo informe lo reemplaza.
            Err(f) if f.causa == Causa::Lleno => Ok(()),
            r => r,
        }
    }

    fn inflar(&mut self, paginas: u32) -> Result<(), Fallo> {
        self.pedidas = self.pedidas.saturating_add(u64::from(paginas));
        let mut faltan = paginas as usize;
        loop {
            let mut bloques = Vec::new();
            while bloques.len() < POR_MENSAJE && faltan > 0 {
                let Some(b) = self.globo.reservar(faltan) else {
                    faltan = 0;
                    break;
                };
                faltan = faltan.saturating_sub(b.paginas());
                bloques.push(b);
            }
            let hay_mas = faltan > 0;
            let mut c = Vec::new();
            c.extend_from_slice(&0u32.to_le_bytes());
            c.extend_from_slice(&(u32::from(hay_mas) | (bloques.len() as u32) << 1).to_le_bytes());
            for b in &bloques {
                let rango = (b.direccion_fisica() / PAGINA) | (b.paginas() as u64) << 40;
                c.extend_from_slice(&rango.to_le_bytes());
            }
            // Sin mandarlo, los bloques vuelven al soltarse.
            self.insistir(INFLADO, &c)?;
            for b in bloques {
                self.globo.guardar(b);
            }
            if !hay_mas {
                return Ok(());
            }
        }
    }

    fn desinflar(&mut self, d: &[u8]) -> Result<(), Fallo> {
        let hay_mas = palabra(d, 8) & 1 != 0;
        let cuantos = palabra(d, 12) as usize;
        for r in d.get(16..).unwrap_or_default().chunks_exact(8).take(cuantos) {
            let v = r.try_into().map_or(0, u64::from_le_bytes);
            self.globo.sacar_en(v & ((1 << 40) - 1), v >> 40);
        }
        if hay_mas { Ok(()) } else { self.insistir(DESINFLADO, &[]) }
    }

    /// Todo vuelve: solo con el canal ya cerrado.
    pub fn cerrar(mut self) -> Result<(), Fallo> {
        let r = self.canal.cerrar();
        match r {
            Ok(()) => self.globo.vaciar(),
            // El anfitrión puede seguir contando con ellas: no se devuelven.
            Err(_) => core::mem::forget(self.globo),
        }
        r
    }
}
