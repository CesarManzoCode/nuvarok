//! Reserva de la memoria comprimida: clases de tamaño de 64 en 64 bytes, cada
//! una con sus tramos de 64 KiB mapeados del núcleo (I-040). Un tramo vacío se
//! desmapea, así que la memoria vuelve de verdad; y cuando los huecos de una
//! clase suman un tramo entero, los objetos del tramo más vacío se mudan a los
//! demás.

use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Error;
use biblioteca::memoria::Region;
use comun::llamadas::mapeo;

/// Bytes de un tramo.
pub const TRAMO: usize = 64 * 1024;
/// Diferencia entre una clase y la siguiente.
const PASO: usize = 64;
/// Clases: de 64 bytes a una página entera.
const CLASES: usize = 4096 / PASO;
/// Dueño de un hueco libre.
const LIBRE: u32 = u32::MAX;

/// Dónde está un objeto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sitio {
    clase: u8,
    tramo: u32,
    hueco: u16,
}

/// Un objeto que se mudó al compactar: quién es su dueño y dónde quedó.
pub type Mudanza = (u32, Sitio);

struct Tramo {
    region: Region,
    duenos: Vec<u32>,
    usados: usize,
}

#[derive(Default)]
struct Clase {
    tramos: Vec<Option<Tramo>>,
    libres: usize,
}

pub struct Reserva {
    clases: Vec<Clase>,
    tramos: usize,
}

const fn clase_de(largo: usize) -> usize {
    largo.div_ceil(PASO) - 1
}

const fn tamano_de(clase: usize) -> usize {
    (clase + 1) * PASO
}

impl Default for Reserva {
    fn default() -> Reserva {
        Reserva { clases: (0..CLASES).map(|_| Clase::default()).collect(), tramos: 0 }
    }
}

impl Reserva {
    /// Memoria que ocupan los tramos.
    pub fn bytes(&self) -> u64 {
        (self.tramos * TRAMO) as u64
    }

    /// Si un objeto de `largo` bytes cabe sin pasar de `limite` bytes.
    pub fn cabe(&self, largo: usize, limite: u64) -> bool {
        self.clases[clase_de(largo.max(1))].libres > 0 || self.bytes() + TRAMO as u64 <= limite
    }

    /// Guarda `datos` (de 1 a 4096 bytes) a nombre de `dueno`.
    pub fn guardar(&mut self, datos: &[u8], dueno: u32) -> Result<Sitio, Error> {
        if datos.is_empty() || datos.len() > 4096 {
            return Err(Error::ArgumentoInvalido);
        }
        let c = clase_de(datos.len());
        let tamano = tamano_de(c);
        if self.clases[c].libres == 0 {
            let region = Region::nueva(TRAMO, mapeo::LEER | mapeo::ESCRIBIR)?;
            let huecos = TRAMO / tamano;
            let nuevo = Tramo { region, duenos: vec![LIBRE; huecos], usados: 0 };
            let clase = &mut self.clases[c];
            match clase.tramos.iter().position(Option::is_none) {
                Some(i) => clase.tramos[i] = Some(nuevo),
                None => clase.tramos.push(Some(nuevo)),
            }
            clase.libres += huecos;
            self.tramos += 1;
        }
        let clase = &mut self.clases[c];
        // Primero el tramo más lleno con hueco: los demás se vacían antes.
        let i = clase
            .tramos
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.as_ref().filter(|t| t.usados < t.duenos.len()).map(|t| (i, t.usados)))
            .max_by_key(|&(_, usados)| usados)
            .map(|(i, _)| i)
            .ok_or(Error::Interno)?;
        let tramo = clase.tramos[i].as_mut().ok_or(Error::Interno)?;
        let hueco = tramo.duenos.iter().position(|&d| d == LIBRE).ok_or(Error::Interno)?;
        // SEGURIDAD: el hueco está entero dentro de la región del tramo (hay
        // `TRAMO / tamano` huecos), nadie más lo usa y `datos` cabe en él.
        unsafe {
            core::ptr::copy_nonoverlapping(datos.as_ptr(), tramo.region.como_ptr().add(hueco * tamano), datos.len());
        }
        tramo.duenos[hueco] = dueno;
        tramo.usados += 1;
        clase.libres -= 1;
        Ok(Sitio { clase: c as u8, tramo: i as u32, hueco: hueco as u16 })
    }

    /// Los `largo` bytes guardados en `sitio`; `None` si el sitio no vale.
    pub fn leer(&self, sitio: Sitio, largo: usize) -> Option<&[u8]> {
        let c = usize::from(sitio.clase);
        let tamano = tamano_de(c);
        let tramo = self.clases.get(c)?.tramos.get(sitio.tramo as usize)?.as_ref()?;
        let hueco = usize::from(sitio.hueco);
        if largo > tamano || *tramo.duenos.get(hueco)? == LIBRE {
            return None;
        }
        // SEGURIDAD: el hueco está dentro de la región, que vive mientras viva
        // el tramo, y `&self` impide que se escriba mientras exista la referencia.
        Some(unsafe { core::slice::from_raw_parts(tramo.region.como_ptr().add(hueco * tamano), largo) })
    }

    fn quitar(&mut self, sitio: Sitio) {
        let clase = &mut self.clases[usize::from(sitio.clase)];
        let Some(tramo) = clase.tramos.get_mut(sitio.tramo as usize).and_then(Option::as_mut) else { return };
        let Some(dueno) = tramo.duenos.get_mut(usize::from(sitio.hueco)) else { return };
        if *dueno == LIBRE {
            return;
        }
        *dueno = LIBRE;
        tramo.usados -= 1;
        clase.libres += 1;
        if tramo.usados == 0 {
            clase.libres -= tramo.duenos.len();
            clase.tramos[sitio.tramo as usize] = None;
            self.tramos -= 1;
        }
    }

    /// Libera el objeto de `sitio` y compacta su clase. Las mudanzas dicen qué
    /// sitios hay que actualizar.
    pub fn soltar(&mut self, sitio: Sitio, mudanzas: &mut Vec<Mudanza>) {
        self.quitar(sitio);
        let c = usize::from(sitio.clase);
        let huecos = TRAMO / tamano_de(c);
        if self.clases[c].libres < 2 * huecos {
            return;
        }
        let Some(victima) = self.clases[c]
            .tramos
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.as_ref().map(|t| (i, t.usados)))
            .min_by_key(|&(_, usados)| usados)
            .map(|(i, _)| i)
        else {
            return;
        };
        let Some(tramo) = self.clases[c].tramos[victima].take() else { return };
        self.clases[c].libres -= tramo.duenos.len() - tramo.usados;
        self.tramos -= 1;
        let tamano = tamano_de(c);
        for (hueco, &dueno) in tramo.duenos.iter().enumerate() {
            if dueno == LIBRE {
                continue;
            }
            // SEGURIDAD: el tramo se sacó de la lista y es solo nuestro; el
            // hueco está dentro de su región.
            let datos = unsafe { core::slice::from_raw_parts(tramo.region.como_ptr().add(hueco * tamano), tamano) };
            // Hay al menos un tramo entero de huecos en los demás: no se crea
            // otro tramo y no puede faltar memoria.
            if let Ok(nuevo) = self.guardar(datos, dueno) {
                mudanzas.push((dueno, nuevo));
            }
        }
    }
}
