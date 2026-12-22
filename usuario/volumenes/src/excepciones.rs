//! El almacén persistente de excepciones de una instantánea clásica, el que
//! usan `lvcreate -s` y `dm-snapshot`: en el bloque 0 la cabecera; después,
//! áreas de un bloque con pares (bloque del origen, bloque del almacén), cada
//! una seguida de los bloques que anota. Un par con destino 0 termina la
//! lista.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ErrorVolumenes;
use crate::formato::{le32, le64, pon32, pon64};

const MAGIA: u32 = 0x7041_6e53;

/// Un rango de bytes donde se lee y escribe (un volumen lógico).
pub trait Tramo {
    fn bytes(&mut self) -> u64;
    fn leer(&mut self, pos: u64, destino: &mut [u8]) -> Result<(), ErrorVolumenes>;
    fn escribir(&mut self, pos: u64, origen: &[u8]) -> Result<(), ErrorVolumenes>;
    fn vaciar(&mut self) -> Result<(), ErrorVolumenes>;
}

pub struct Excepciones {
    /// Bytes de cada bloque.
    pub bloque: u64,
    pub valida: bool,
    /// Bloque del origen → bloque del almacén.
    pub mapa: BTreeMap<u64, u64>,
    /// Los pares en el orden en que están en el disco.
    orden: Vec<(u64, u64)>,
    siguiente: u64,
    total: u64,
}

impl Excepciones {
    fn por_area(&self) -> u64 {
        self.bloque / 16
    }

    fn area(&self, i: u64) -> u64 {
        1 + i * (self.por_area() + 1)
    }

    fn saltar(&self, b: u64) -> u64 {
        if b % (self.por_area() + 1) == 1 { b + 1 } else { b }
    }

    /// Porcentaje del almacén ya usado.
    pub fn lleno(&self) -> u8 {
        (self.siguiente * 100 / self.total.max(1)).min(100) as u8
    }

    pub fn usados(&self) -> u64 {
        self.siguiente
    }

    pub fn cambiar_tamano(&mut self, bytes: u64) {
        self.total = bytes / self.bloque;
    }

    /// Prepara un almacén vacío y válido.
    pub fn preparar(t: &mut dyn Tramo, bloque: u64) -> Result<(), ErrorVolumenes> {
        t.escribir(bloque, &vec![0u8; bloque as usize])?;
        let mut c = vec![0u8; bloque as usize];
        pon32(&mut c, 0, MAGIA);
        pon32(&mut c, 4, 1);
        pon32(&mut c, 8, 1);
        pon32(&mut c, 12, (bloque / 512) as u32);
        t.escribir(0, &c)?;
        t.vaciar()
    }

    pub fn cargar(t: &mut dyn Tramo, bloque: u64) -> Result<Excepciones, ErrorVolumenes> {
        let mut c = [0u8; 16];
        t.leer(0, &mut c)?;
        if le32(&c, 0) != MAGIA || le32(&c, 8) != 1 || u64::from(le32(&c, 12)) * 512 != bloque || bloque < 4096 {
            return Err(ErrorVolumenes::Formato(format!(
                "almacén de excepciones: marca {:#010x}, versión {}, bloque de {} sectores (los metadatos dicen {})",
                le32(&c, 0),
                le32(&c, 8),
                le32(&c, 12),
                bloque / 512
            )));
        }
        let mut e = Excepciones {
            bloque,
            valida: le32(&c, 4) != 0,
            mapa: BTreeMap::new(),
            orden: Vec::new(),
            siguiente: 2,
            total: t.bytes() / bloque,
        };
        let mut v = vec![0u8; bloque as usize];
        let mut mayor = 1;
        'areas: for i in 0.. {
            if e.area(i) >= e.total {
                break;
            }
            t.leer(e.area(i) * bloque, &mut v)?;
            for k in 0..e.por_area() as usize {
                let (viejo, nuevo) = (le64(&v, k * 16), le64(&v, k * 16 + 8));
                if nuevo == 0 {
                    break 'areas;
                }
                if nuevo >= e.total {
                    return Err(ErrorVolumenes::Formato(format!(
                        "almacén de excepciones: el bloque {} del origen apunta al {} de {}",
                        viejo, nuevo, e.total
                    )));
                }
                e.orden.push((viejo, nuevo));
                e.mapa.insert(viejo, nuevo);
                mayor = mayor.max(nuevo);
            }
        }
        e.siguiente = e.saltar(mayor + 1);
        Ok(e)
    }

    /// Un bloque libre del almacén; `None` si está lleno.
    pub fn reservar(&mut self) -> Option<u64> {
        let b = self.siguiente;
        // La anotación que llena un área exige que quepa la siguiente, que
        // `dm-snapshot` pone a cero: sin ese sitio el almacén está lleno.
        let anotados = self.orden.len() as u64 + 1;
        if b >= self.total || (anotados % self.por_area() == 0 && self.area(anotados / self.por_area()) >= self.total) {
            return None;
        }
        self.siguiente = self.saltar(b + 1);
        Some(b)
    }

    /// Anota un par. Los datos del bloque nuevo ya deben estar en el medio.
    pub fn anotar(&mut self, t: &mut dyn Tramo, viejo: u64, nuevo: u64) -> Result<(), ErrorVolumenes> {
        let n = self.orden.len() as u64;
        let (area, k) = (n / self.por_area(), n % self.por_area());
        // Antes de llenar un área, la siguiente tiene que terminar la lista.
        if k == self.por_area() - 1 {
            t.escribir(self.area(area + 1) * self.bloque, &vec![0u8; self.bloque as usize])?;
            t.vaciar()?;
        }
        let mut par = [0u8; 16];
        pon64(&mut par, 0, viejo);
        pon64(&mut par, 8, nuevo);
        t.escribir(self.area(area) * self.bloque + k * 16, &par)?;
        t.vaciar()?;
        self.orden.push((viejo, nuevo));
        self.mapa.insert(viejo, nuevo);
        Ok(())
    }

    /// Los últimos `n` pares.
    pub fn ultimos(&self, n: usize) -> Vec<(u64, u64)> {
        self.orden[self.orden.len().saturating_sub(n)..].to_vec()
    }

    /// Borra los últimos `n` pares, del final hacia atrás (la unión).
    pub fn quitar_ultimos(&mut self, t: &mut dyn Tramo, n: usize) -> Result<(), ErrorVolumenes> {
        for _ in 0..n {
            let Some((viejo, _)) = self.orden.pop() else { break };
            let i = self.orden.len() as u64;
            let pos = self.area(i / self.por_area()) * self.bloque + (i % self.por_area()) * 16;
            t.escribir(pos, &[0u8; 16])?;
            self.mapa.remove(&viejo);
        }
        t.vaciar()
    }

    /// Marca la instantánea como inválida (se llenó).
    pub fn invalidar(&mut self, t: &mut dyn Tramo) -> Result<(), ErrorVolumenes> {
        self.valida = false;
        t.escribir(4, &0u32.to_le_bytes())?;
        t.vaciar()
    }

    pub fn motivo(nombre: &str) -> ErrorVolumenes {
        ErrorVolumenes::Invalida(String::from(nombre))
    }
}
