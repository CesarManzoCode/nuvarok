//! De dónde salen los búferes: un tramo de la memoria de video (un BAR) o
//! memoria del sistema.

use alloc::format;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Causa, Con, Fallo};
use nv::interfaz::{CLON_REBANADA, Cache, mapeo};
use nv::{Aparato, Memoria};

const PAGINA: u64 = 4096;

/// Una memoria mapeada en este proceso; se quita al soltarla.
pub struct Mapeada {
    direccion: usize,
    largo: usize,
}

impl Mapeada {
    pub fn nueva(memoria: &Memoria, desde: u64, largo: usize) -> Result<Mapeada, Fallo> {
        let direccion = nv::memoria::mapear(memoria, desde, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear")?;
        Ok(Mapeada { direccion, largo })
    }

    pub fn direccion(&self) -> usize {
        self.direccion
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    /// Copia `datos` en `desde`, recortado a lo que cabe.
    pub fn escribir(&self, desde: usize, datos: &[u8]) {
        let Some(queda) = self.largo.checked_sub(desde) else { return };
        let n = datos.len().min(queda);
        // SEGURIDAD: `desde + n` cae dentro del mapeo propio.
        unsafe { core::ptr::copy_nonoverlapping(datos.as_ptr(), (self.direccion + desde) as *mut u8, n) };
    }

    /// Lee a `destino` desde `desde`; lo que no cabe queda en cero.
    pub fn leer(&self, desde: usize, destino: &mut [u8]) {
        destino.fill(0);
        let Some(queda) = self.largo.checked_sub(desde) else { return };
        let n = destino.len().min(queda);
        // SEGURIDAD: `desde + n` cae dentro del mapeo propio.
        unsafe { core::ptr::copy_nonoverlapping((self.direccion + desde) as *const u8, destino.as_mut_ptr(), n) };
    }

    pub fn cero(&self, desde: usize, largo: usize) {
        let Some(queda) = self.largo.checked_sub(desde) else { return };
        // SEGURIDAD: el rango cae dentro del mapeo propio.
        unsafe { core::ptr::write_bytes((self.direccion + desde) as *mut u8, 0, largo.min(queda)) };
    }
}

impl Drop for Mapeada {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de esta estructura y nadie guarda punteros a él
        // después de soltarla.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Un búfer ya reservado.
pub struct Bloque {
    /// La rebanada que se le entrega a quien lo pidió.
    pub memoria: Memoria,
    /// Mapeado en este proceso, desde su comienzo.
    pub mapa: Mapeada,
    pub largo: u64,
    /// Dónde está dentro de la memoria de video; `None`, en memoria del sistema.
    pub vram: Option<u64>,
    /// Lo que el chip necesite para nombrarlo (un recurso, un identificador).
    pub propio: u32,
}

/// Memoria del sistema en cero.
pub fn de_sistema(bytes: u64) -> Result<Bloque, Fallo> {
    let largo = pagina(bytes)?;
    let memoria = Memoria::crear(largo).con(&format!("MemoriaCrear({} bytes)", largo))?;
    let mapa = Mapeada::nueva(&memoria, 0, largo as usize)?;
    let suya = memoria.clonar(CLON_REBANADA, 0, largo).con("MemoriaClonar")?;
    Ok(Bloque { memoria: suya, mapa, largo, vram: None, propio: 0 })
}

fn pagina(bytes: u64) -> Result<u64, Fallo> {
    if bytes == 0 || bytes > 1 << 31 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("búfer de {} bytes: va de 1 byte a 2 GiB", bytes)));
    }
    Ok(bytes.next_multiple_of(PAGINA))
}

/// La memoria de video visible: un BAR entero y lo que queda libre de él. El
/// principio se deja para la imagen del firmware, que no se toca.
pub struct Vram {
    memoria: Memoria,
    largo: u64,
    reservado: u64,
    /// Tramos libres (desde, largo), en orden y sin tocarse.
    libres: Vec<(u64, u64)>,
}

impl Vram {
    /// Del BAR `numero`, del que solo se usan `usable` bytes como mucho, dejando
    /// libres de búferes los primeros `reservado`.
    pub fn de_bar(aparato: &Aparato, numero: u32, usable: u64, reservado: u64) -> Result<Vram, Fallo> {
        let (memoria, tamano) = aparato.bar(numero).con(&format!("AparatoBar({})", numero))?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo(format!("el BAR {} es de puertos de E/S y no de memoria", numero)))?;
        // Sin combinar escrituras funciona igual, solo más lento.
        let _ = memoria.cache(Cache::CombinarEscrituras);
        Ok(Vram::de(memoria, tamano.min(usable), reservado))
    }

    /// De una memoria ya obtenida.
    pub fn de(memoria: Memoria, largo: u64, reservado: u64) -> Vram {
        let largo = largo & !(PAGINA - 1);
        let reservado = reservado.min(largo).next_multiple_of(PAGINA).min(largo);
        let libres = if largo > reservado { alloc::vec![(reservado, largo - reservado)] } else { Vec::new() };
        Vram { memoria, largo, reservado, libres }
    }

    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    pub fn total(&self) -> u64 {
        self.largo
    }

    pub fn libre(&self) -> u64 {
        self.libres.iter().map(|t| t.1).fold(0, u64::saturating_add)
    }

    pub fn reservado(&self) -> u64 {
        self.reservado
    }

    pub fn reservar(&mut self, bytes: u64) -> Result<Bloque, Fallo> {
        let largo = pagina(bytes)?;
        let Some(i) = self.libres.iter().position(|t| t.1 >= largo) else {
            return Err(Fallo::nuevo(
                Causa::Sistema(nv::Error::SinMemoria),
                format!("no quedan {} bytes seguidos de memoria de video ({} libres de {})", largo, self.libre(), self.largo),
            ));
        };
        let desde = self.libres[i].0;
        let mapa = Mapeada::nueva(&self.memoria, desde, largo as usize)?;
        let suya = self.memoria.clonar(CLON_REBANADA, desde, largo).con("MemoriaClonar")?;
        mapa.cero(0, largo as usize);
        if self.libres[i].1 == largo {
            self.libres.remove(i);
        } else {
            self.libres[i] = (desde + largo, self.libres[i].1 - largo);
        }
        Ok(Bloque { memoria: suya, mapa, largo, vram: Some(desde), propio: 0 })
    }

    /// Devuelve un tramo y lo junta con los vecinos.
    pub fn soltar(&mut self, desde: u64, largo: u64) {
        let i = self.libres.partition_point(|t| t.0 < desde);
        self.libres.insert(i, (desde, largo));
        let mut juntos: Vec<(u64, u64)> = Vec::with_capacity(self.libres.len());
        for &(d, l) in &self.libres {
            match juntos.last_mut() {
                Some(u) if u.0.saturating_add(u.1) >= d => u.1 = u.1.max(d.saturating_add(l).saturating_sub(u.0)),
                _ => juntos.push((d, l)),
            }
        }
        self.libres = juntos;
    }

    pub fn soltar_bloque(&mut self, b: &Bloque) {
        if let Some(desde) = b.vram {
            self.soltar(desde, b.largo);
        }
    }
}
