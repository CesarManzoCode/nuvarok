//! Zstandard en flujo (RFC 8878), sin diccionarios. La descompresión de cada
//! bloque es la de `compresion::zstd`; aquí se guarda la ventana y se
//! comprueban el tamaño y la suma de cada marco.

use alloc::vec::Vec;

use compresion::xxhash::Xxhash64;
use compresion::zstd::{BLOQUE_MAXIMO, Cabecera, EstadoMarco, FIRMA, bloque_comprimido};

use crate::fuente::Fuente;
use crate::{Error, Leer};

/// La ventana que se admite si no se dice otra.
pub const VENTANA_POR_DEFECTO: u64 = 128 << 20;
/// La mayor que se puede pedir.
pub const VENTANA_MAXIMA: u64 = 2 << 30;

struct Marco {
    estado: EstadoMarco,
    ventana: usize,
    contenido: Option<u64>,
    producido: u64,
    suma: Option<Xxhash64>,
}

pub struct Zstd<L: Leer> {
    fuente: Fuente<L>,
    tope: u64,
    /// La ventana del marco en curso y, al final, lo que falta por entregar.
    historia: Vec<u8>,
    entregado: usize,
    marco: Option<Marco>,
    bloque: Vec<u8>,
    hubo_marco: bool,
    fin: bool,
}

impl<L: Leer> Zstd<L> {
    pub fn nuevo(origen: L) -> Zstd<L> {
        Zstd::con_ventana_maxima(origen, VENTANA_POR_DEFECTO)
    }

    /// Admite ventanas de hasta `tope` bytes (y nunca de más de 2 GiB). La
    /// memoria se pide según se va produciendo, no por lo que declare el marco.
    pub fn con_ventana_maxima(origen: L, tope: u64) -> Zstd<L> {
        Zstd {
            fuente: Fuente::nueva(origen),
            tope: tope.min(VENTANA_MAXIMA),
            historia: Vec::new(),
            entregado: 0,
            marco: None,
            bloque: Vec::new(),
            hubo_marco: false,
            fin: false,
        }
    }

    fn empezar_marco(&mut self) -> Result<(), Error> {
        if self.fuente.terminada()? {
            if !self.hubo_marco {
                return Err(Error::Datos("zstd: no hay ningún marco"));
            }
            self.fin = true;
            return Ok(());
        }
        if self.hubo_marco && self.fuente.mirar()? == Some(0) {
            self.fuente.solo_ceros()?;
            self.fin = true;
            return Ok(());
        }
        let firma = u32::from_le_bytes(self.fuente.tomar()?);
        if firma & 0xffff_fff0 == 0x184d_2a50 {
            let n = u32::from_le_bytes(self.fuente.tomar()?);
            self.hubo_marco = true;
            return self.fuente.saltar(u64::from(n));
        }
        if firma != FIRMA {
            return Err(Error::Datos("zstd: falta la firma del marco"));
        }
        let mut cabecera = [0u8; 16];
        cabecera[0] = self.fuente.byte_obligado()?;
        let largo = Cabecera::largo(cabecera[0]);
        let destino = cabecera.get_mut(..largo).ok_or(Error::Datos("zstd: cabecera de marco inválida"))?;
        self.fuente.leer_exacto(&mut destino[1..])?;
        let c = Cabecera::leer(destino).map_err(Error::Datos)?;
        if c.ventana > self.tope {
            return Err(Error::Limite("zstd: la ventana del marco es mayor que la admitida"));
        }
        let ventana = usize::try_from(c.ventana).map_err(|_| Error::Memoria)?;
        self.historia.clear();
        self.entregado = 0;
        self.marco = Some(Marco {
            estado: EstadoMarco::nuevo(),
            ventana,
            contenido: c.contenido,
            producido: 0,
            suma: c.con_suma.then(|| Xxhash64::nuevo(0)),
        });
        self.hubo_marco = true;
        Ok(())
    }

    /// Descomprime el bloque que sigue; todo lo anterior ya se entregó.
    fn avanzar(&mut self) -> Result<(), Error> {
        let Some(marco) = self.marco.as_mut() else { return self.empezar_marco() };
        let ventana = marco.ventana;
        let bloque_maximo = ventana.min(BLOQUE_MAXIMO);
        // Se recorta de tanto en tanto, para no copiar la ventana en cada bloque.
        if self.historia.len() > ventana.saturating_add((ventana / 4).max(1 << 18)) {
            self.historia.drain(..self.historia.len() - ventana);
        }
        self.entregado = self.historia.len();
        self.historia.try_reserve(BLOQUE_MAXIMO).map_err(|_| Error::Memoria)?;
        let c: [u8; 3] = self.fuente.tomar()?;
        let cab = usize::from(c[0]) | usize::from(c[1]) << 8 | usize::from(c[2]) << 16;
        let (ultimo, tipo, tamano) = (cab & 1 == 1, (cab >> 1) & 3, cab >> 3);
        let antes = self.historia.len();
        if tamano > bloque_maximo {
            return Err(Error::Datos("zstd: bloque más grande de lo que admite su marco"));
        }
        match tipo {
            0 => {
                self.historia.resize(antes + tamano, 0);
                self.fuente.leer_exacto(&mut self.historia[antes..])?;
            }
            1 => {
                let b = self.fuente.byte_obligado()?;
                self.historia.resize(antes + tamano, b);
            }
            2 => {
                self.fuente.tomar_en(&mut self.bloque, tamano)?;
                bloque_comprimido(&self.bloque, &mut marco.estado, &mut self.historia, 0, ventana, antes + bloque_maximo)
                    .map_err(Error::Datos)?;
            }
            _ => return Err(Error::Datos("zstd: bloque de tipo reservado")),
        }
        let nuevo = &self.historia[antes..];
        marco.producido += nuevo.len() as u64;
        if marco.contenido.is_some_and(|n| marco.producido > n || (ultimo && marco.producido != n)) {
            return Err(Error::Datos("zstd: el marco no produjo el tamaño que declara"));
        }
        if let Some(suma) = &mut marco.suma {
            suma.agregar(nuevo);
        }
        if ultimo {
            if let Some(suma) = &marco.suma {
                if suma.terminar() as u32 != u32::from_le_bytes(self.fuente.tomar()?) {
                    return Err(Error::Datos("zstd: la suma xxhash64 del contenido no coincide"));
                }
            }
            self.marco = None;
        }
        Ok(())
    }
}

impl<L: Leer> Leer for Zstd<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        if destino.is_empty() {
            return Ok(0);
        }
        while self.entregado == self.historia.len() {
            if self.fin {
                return Ok(0);
            }
            self.avanzar()?;
        }
        let n = destino.len().min(self.historia.len() - self.entregado);
        destino[..n].copy_from_slice(&self.historia[self.entregado..self.entregado + n]);
        self.entregado += n;
        Ok(n)
    }
}
