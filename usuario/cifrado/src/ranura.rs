//! De una frase a la clave del volumen: derivar la clave de la ranura,
//! descifrar su material, unir las franjas y comprobar el resultado; y al
//! revés para escribir una ranura.

use alloc::vec::Vec;

use comun::bloques::AparatoBloques;
use cripto::argon2::{self, Parametros};
use cripto::{Algoritmo, pbkdf2};

use crate::sectores::Sectores;
use crate::{ErrorCifrado, Secreto, af, escribir_bytes, leer_bytes};

/// Cómo se deriva la clave de una ranura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kdf {
    Argon2i(Parametros),
    Argon2id(Parametros),
    Pbkdf2 { alg: Algoritmo, iteraciones: u32 },
}

/// Una ranura tal como está en el disco, sea de LUKS1 o de LUKS2.
pub(crate) struct Descripcion {
    pub(crate) numero: u32,
    pub(crate) kdf: Kdf,
    pub(crate) sal: Vec<u8>,
    /// Byte del aparato donde está el material.
    pub(crate) desde: u64,
    /// Cómo está cifrado el material y con cuántos bytes de clave.
    pub(crate) cifrado: alloc::string::String,
    pub(crate) largo_clave_zona: usize,
    /// Bytes de la clave del volumen.
    pub(crate) largo_clave: usize,
    pub(crate) franjas: usize,
    pub(crate) alg_franjas: Algoritmo,
}

fn derivar(kdf: &Kdf, frase: &[u8], sal: &[u8], largo: usize) -> Result<Secreto, ErrorCifrado> {
    match kdf {
        Kdf::Pbkdf2 { alg, iteraciones } => {
            let mut s = Secreto::cero(largo);
            pbkdf2(*alg, frase, sal, *iteraciones, &mut s.0)?;
            Ok(s)
        }
        Kdf::Argon2id(p) => argon2::argon2id(frase, sal, &[], &[], p, largo).map(Secreto).map_err(ErrorCifrado::Argon2),
        Kdf::Argon2i(p) => argon2::argon2i(frase, sal, &[], &[], p, largo).map(Secreto).map_err(ErrorCifrado::Argon2),
    }
}

impl Descripcion {
    /// Bytes del material: las franjas, hasta completar sectores de 512.
    fn largo_material(&self) -> usize {
        (self.largo_clave * self.franjas).next_multiple_of(512)
    }

    /// La clave que sale de esta ranura con `frase`. Con otra frase sale otra
    /// cosa: hay que comprobarla contra el resumen del volumen.
    pub(crate) fn abrir<A: AparatoBloques + ?Sized>(&self, ap: &mut A, frase: &[u8]) -> Result<Secreto, ErrorCifrado> {
        let de_zona = derivar(&self.kdf, frase, &self.sal, self.largo_clave_zona)?;
        let cifrado = Sectores::nuevo(&self.cifrado, &de_zona.0)?;
        let mut material = Secreto::cero(self.largo_material());
        leer_bytes(ap, self.desde, &mut material.0)?;
        cifrado.procesar(0, 512, &mut material.0, false);
        Ok(af::unir(self.alg_franjas, &material.0, self.largo_clave, self.franjas))
    }

    /// Escribe el material que guarda `clave` bajo `frase`.
    pub(crate) fn escribir<A: AparatoBloques + ?Sized>(&self, ap: &mut A, frase: &[u8], clave: &[u8]) -> Result<(), ErrorCifrado> {
        let de_zona = derivar(&self.kdf, frase, &self.sal, self.largo_clave_zona)?;
        let cifrado = Sectores::nuevo(&self.cifrado, &de_zona.0)?;
        let mut material = Secreto::cero(self.largo_material());
        af::dividir(self.alg_franjas, clave, self.franjas, &mut material.0)?;
        cifrado.procesar(0, 512, &mut material.0, true);
        escribir_bytes(ap, self.desde, &material.0)
    }
}

/// El resumen con que se reconoce la clave correcta del volumen.
pub(crate) struct Resumen {
    pub(crate) alg: Algoritmo,
    pub(crate) sal: Vec<u8>,
    pub(crate) iteraciones: u32,
    pub(crate) valor: Vec<u8>,
}

impl Resumen {
    pub(crate) fn coincide(&self, clave: &[u8]) -> Result<bool, ErrorCifrado> {
        let mut calculado = Secreto::cero(self.valor.len());
        pbkdf2(self.alg, clave, &self.sal, self.iteraciones, &mut calculado.0)?;
        Ok(cripto::igual_constante(&calculado.0, &self.valor))
    }
}
