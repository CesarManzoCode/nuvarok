//! Un reemplazo mínimo de `biblioteca` para correr la sección de pruebas de
//! NTFS de `inicio` fuera de Nuvarok (ver `Cargo.toml`).

/// Los errores del núcleo que la sección nombra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoEncontrado,
    Otro,
}

impl Error {
    pub fn nombre(&self) -> &'static str {
        match self {
            Error::NoEncontrado => "no encontrado",
            Error::Otro => "otro",
        }
    }
}

/// Un objeto de memoria con el contenido de un archivo del paquete de arranque.
pub struct Memoria {
    bytes: Vec<u8>,
}

impl Memoria {
    pub fn tamano(&self) -> Result<u64, Error> {
        Ok(self.bytes.len() as u64)
    }

    pub fn leer(&self, desde: u64, destino: &mut [u8]) -> Result<(), Error> {
        let d = desde as usize;
        match self.bytes.get(d..d + destino.len()) {
            Some(b) => {
                destino.copy_from_slice(b);
                Ok(())
            }
            None => Err(Error::Otro),
        }
    }
}

/// El paquete de arranque: nombres en minúsculas y su contenido.
pub struct Inicio {
    programas: Vec<(String, Memoria)>,
}

impl Inicio {
    pub fn con(programas: Vec<(String, Vec<u8>)>) -> Inicio {
        Inicio { programas: programas.into_iter().map(|(n, b)| (n, Memoria { bytes: b })).collect() }
    }

    pub fn programas(&self) -> impl Iterator<Item = (&str, &Memoria)> {
        self.programas.iter().map(|(n, m)| (n.as_str(), m))
    }
}
