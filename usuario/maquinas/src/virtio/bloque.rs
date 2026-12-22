//! virtio-blk sobre un `AparatoBloques`: leer, escribir, vaciar, descartar,
//! escribir ceros, solo lectura e identificador. Los sectores del protocolo
//! son de 512 bytes; si el aparato de abajo tiene bloques más grandes, los
//! accesos que no los cubren enteros se leen, se cambian y se escriben.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::interfaz::MemoriaInvitado;

use super::cola::Cadena;
use super::transporte::{Colas, Modelo};
use super::Falla;

pub mod caracteristica {
    pub const TAMANO_MAXIMO: u64 = 1 << 1;
    pub const TRAMOS_MAXIMOS: u64 = 1 << 2;
    pub const SOLO_LECTURA: u64 = 1 << 5;
    pub const TAMANO_DE_BLOQUE: u64 = 1 << 6;
    pub const VACIAR: u64 = 1 << 9;
    pub const DESCARTAR: u64 = 1 << 13;
    pub const ESCRIBIR_CEROS: u64 = 1 << 14;
}

pub const TIPO_LEER: u32 = 0;
pub const TIPO_ESCRIBIR: u32 = 1;
pub const TIPO_VACIAR: u32 = 4;
pub const TIPO_IDENTIFICADOR: u32 = 8;
pub const TIPO_DESCARTAR: u32 = 11;
pub const TIPO_CEROS: u32 = 13;

pub const BIEN: u8 = 0;
pub const ERROR_DE_APARATO: u8 = 1;
pub const NO_ADMITIDA: u8 = 2;

const SECTOR: u64 = 512;
const LARGO_TRAMO: usize = 64 * 1024;
/// Sectores por segmento y segmentos de descartar y de escribir ceros.
const MAXIMO_SECTORES: u32 = 32768;
const MAXIMO_SEGMENTOS: u32 = 16;
const LARGO_IDENTIFICADOR: usize = 20;

pub struct Bloque {
    disco: Box<dyn AparatoBloques + Send>,
    identificador: [u8; LARGO_IDENTIFICADOR],
    /// El último error del aparato de abajo, con la petición que lo dio.
    ultimo_error: Option<String>,
}

impl Bloque {
    pub fn nuevo(disco: Box<dyn AparatoBloques + Send>, identificador: &str) -> Bloque {
        let mut id = [0u8; LARGO_IDENTIFICADOR];
        let n = identificador.len().min(LARGO_IDENTIFICADOR);
        id[..n].copy_from_slice(&identificador.as_bytes()[..n]);
        Bloque { disco, identificador: id, ultimo_error: None }
    }

    pub fn ultimo_error(&self) -> Option<&str> {
        self.ultimo_error.as_deref()
    }

    fn sectores(&self) -> u64 {
        self.disco.cantidad_bloques().saturating_mul(self.disco.tamano_bloque() as u64) / SECTOR
    }

    fn rango_valido(&self, sector: u64, bytes: u64) -> bool {
        bytes % SECTOR == 0 && sector.checked_add(bytes / SECTOR).is_some_and(|f| f <= self.sectores())
    }

    /// Lee o escribe `datos` a partir del byte `posicion` del disco.
    fn acceder(&mut self, posicion: u64, datos: &mut [u8], escribir: bool) -> Result<(), ErrorBloques> {
        let tamano = self.disco.tamano_bloque() as u64;
        let mut hecho = 0usize;
        while hecho < datos.len() {
            let p = posicion + hecho as u64;
            let bloque = p / tamano;
            let dentro = (p % tamano) as usize;
            let resto = datos.len() - hecho;
            if dentro == 0 && resto as u64 >= tamano {
                let n = resto - resto % tamano as usize;
                let trozo = &mut datos[hecho..hecho + n];
                if escribir {
                    self.disco.escribir(bloque, trozo)?;
                } else {
                    self.disco.leer(bloque, trozo)?;
                }
                hecho += n;
            } else {
                let n = resto.min(tamano as usize - dentro);
                let mut entero = vec![0u8; tamano as usize];
                self.disco.leer(bloque, &mut entero)?;
                if escribir {
                    entero[dentro..dentro + n].copy_from_slice(&datos[hecho..hecho + n]);
                    self.disco.escribir(bloque, &entero)?;
                } else {
                    datos[hecho..hecho + n].copy_from_slice(&entero[dentro..dentro + n]);
                }
                hecho += n;
            }
        }
        Ok(())
    }

    fn fallo(&mut self, que: &str, sector: u64, e: ErrorBloques) -> u8 {
        self.ultimo_error = Some(format!("{} en el sector {}: {:?}", que, sector, e));
        ERROR_DE_APARATO
    }

    /// Lee `largo` bytes del disco a la parte escribible de la cadena.
    fn leer(&mut self, m: &dyn MemoriaInvitado, c: &Cadena, sector: u64, largo: u64) -> Result<u8, Falla> {
        if !self.rango_valido(sector, largo) {
            self.ultimo_error = Some(format!("lectura de {} bytes en el sector {} fuera del disco", largo, sector));
            return Ok(ERROR_DE_APARATO);
        }
        let mut memoria = vec![0u8; (largo as usize).min(LARGO_TRAMO)];
        let mut hecho = 0u64;
        while hecho < largo {
            let n = ((largo - hecho) as usize).min(LARGO_TRAMO);
            if let Err(e) = self.acceder(sector * SECTOR + hecho, &mut memoria[..n], false) {
                return Ok(self.fallo("leer", sector, e));
            }
            c.escribir(m, hecho, &memoria[..n])?;
            hecho += n as u64;
        }
        Ok(BIEN)
    }

    fn escribir(&mut self, m: &dyn MemoriaInvitado, c: &Cadena, sector: u64, largo: u64) -> Result<u8, Falla> {
        if self.disco.solo_lectura() || !self.rango_valido(sector, largo) {
            self.ultimo_error = Some(format!("escritura rechazada: {} bytes en el sector {}", largo, sector));
            return Ok(ERROR_DE_APARATO);
        }
        let mut memoria = vec![0u8; (largo as usize).min(LARGO_TRAMO)];
        let mut hecho = 0u64;
        while hecho < largo {
            let n = ((largo - hecho) as usize).min(LARGO_TRAMO);
            c.leer_exacto(m, 16 + hecho, &mut memoria[..n])?;
            if let Err(e) = self.acceder(sector * SECTOR + hecho, &mut memoria[..n], true) {
                return Ok(self.fallo("escribir", sector, e));
            }
            hecho += n as u64;
        }
        Ok(BIEN)
    }

    /// Descartar y escribir ceros: una lista de segmentos (sector, cantidad,
    /// banderas).
    fn segmentos(&mut self, m: &dyn MemoriaInvitado, c: &Cadena, ceros: bool) -> Result<u8, Falla> {
        let largo = c.largo_lectura() - 16;
        if largo == 0 || largo % 16 != 0 || largo / 16 > u64::from(MAXIMO_SEGMENTOS) {
            return Ok(NO_ADMITIDA);
        }
        if self.disco.solo_lectura() {
            return Ok(ERROR_DE_APARATO);
        }
        let mut lista = vec![0u8; largo as usize];
        c.leer_exacto(m, 16, &mut lista)?;
        for s in lista.chunks_exact(16) {
            let sector = u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
            let cantidad = u32::from_le_bytes([s[8], s[9], s[10], s[11]]);
            let banderas = u32::from_le_bytes([s[12], s[13], s[14], s[15]]);
            // El único bit (desasignar) solo vale al escribir ceros.
            if banderas & !u32::from(ceros) != 0 || cantidad > MAXIMO_SECTORES {
                return Ok(NO_ADMITIDA);
            }
            let bytes = u64::from(cantidad) * SECTOR;
            if !self.rango_valido(sector, bytes) {
                self.ultimo_error = Some(format!("segmento de {} sectores en el {} fuera del disco", cantidad, sector));
                return Ok(ERROR_DE_APARATO);
            }
            // Descartar deja el contenido sin definir: es un consejo que el
            // aparato de abajo no necesita, así que no cambia nada.
            if ceros {
                let mut cero = vec![0u8; (bytes as usize).min(LARGO_TRAMO)];
                let mut hecho = 0u64;
                while hecho < bytes {
                    let n = ((bytes - hecho) as usize).min(LARGO_TRAMO);
                    if let Err(e) = self.acceder(sector * SECTOR + hecho, &mut cero[..n], true) {
                        return Ok(self.fallo("escribir ceros", sector, e));
                    }
                    hecho += n as u64;
                }
            }
        }
        Ok(BIEN)
    }

    fn peticion(&mut self, m: &dyn MemoriaInvitado, c: &Cadena) -> Result<u32, Falla> {
        let mut cabecera = [0u8; 16];
        c.leer_exacto(m, 0, &mut cabecera)?;
        let escribible = c.largo_escritura();
        if escribible == 0 {
            return Err(Falla::nueva("una petición de bloque sin byte de estado"));
        }
        let b = |p: usize| [cabecera[p], cabecera[p + 1], cabecera[p + 2], cabecera[p + 3]];
        let tipo = u32::from_le_bytes(b(0));
        let sector = u64::from(u32::from_le_bytes(b(8))) | u64::from(u32::from_le_bytes(b(12))) << 32;
        let datos_escribibles = escribible - 1;
        let mut escritos = 0u64;
        let estado = match tipo {
            TIPO_LEER => {
                let r = self.leer(m, c, sector, datos_escribibles)?;
                if r == BIEN {
                    escritos = datos_escribibles;
                }
                r
            }
            TIPO_ESCRIBIR => self.escribir(m, c, sector, c.largo_lectura() - 16)?,
            TIPO_VACIAR => match self.disco.vaciar() {
                Ok(()) => BIEN,
                Err(e) => self.fallo("vaciar", 0, e),
            },
            TIPO_IDENTIFICADOR => {
                let n = (datos_escribibles as usize).min(LARGO_IDENTIFICADOR);
                c.escribir(m, 0, &self.identificador[..n])?;
                escritos = n as u64;
                BIEN
            }
            TIPO_DESCARTAR => self.segmentos(m, c, false)?,
            TIPO_CEROS => self.segmentos(m, c, true)?,
            _ => NO_ADMITIDA,
        };
        c.escribir(m, datos_escribibles, &[estado])?;
        // Lo usado cuenta el byte de estado, que va al final.
        Ok(u32::try_from(escritos + 1).unwrap_or(u32::MAX))
    }
}

impl Modelo for Bloque {
    fn tipo(&self) -> u16 {
        2
    }

    fn nombre(&self) -> &'static str {
        "virtio-blk"
    }

    fn clase(&self) -> u32 {
        0x01_00_00
    }

    fn caracteristicas(&self) -> u64 {
        use caracteristica::*;
        let comunes = TAMANO_MAXIMO | TRAMOS_MAXIMOS | TAMANO_DE_BLOQUE | VACIAR;
        if self.disco.solo_lectura() {
            comunes | SOLO_LECTURA
        } else {
            comunes | DESCARTAR | ESCRIBIR_CEROS
        }
    }

    fn numero_colas(&self) -> u16 {
        1
    }

    fn configuracion(&self) -> Vec<u8> {
        let mut c = vec![0u8; 60];
        let mut poner = |p: usize, v: u32| c[p..p + 4].copy_from_slice(&v.to_le_bytes());
        let sectores = self.sectores();
        poner(0, sectores as u32);
        poner(4, (sectores >> 32) as u32);
        poner(8, 1 << 20); // size_max
        poner(12, 254); // seg_max: la cola de 256 menos cabecera y estado
        poner(20, self.disco.tamano_bloque() as u32);
        poner(36, MAXIMO_SECTORES); // max_discard_sectors
        poner(40, MAXIMO_SEGMENTOS);
        poner(44, (self.disco.tamano_bloque() as u64 / SECTOR) as u32);
        poner(48, MAXIMO_SECTORES); // max_write_zeroes_sectors
        poner(52, MAXIMO_SEGMENTOS);
        c
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        colas.vaciar_cola(cola, |m, c| self.peticion(m, c))
    }
}
