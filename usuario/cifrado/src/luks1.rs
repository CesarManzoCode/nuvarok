//! La cabecera LUKS1 (592 bytes en el principio del aparato), solo para abrir.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::ranura::{Descripcion, Kdf, Resumen};
use crate::{ErrorCifrado, algoritmo, campo_texto, leer_bytes};

const LARGO: usize = 592;
const RANURA_ACTIVA: u32 = 0x00ac_71f3;

pub(crate) struct Luks1 {
    pub(crate) uuid: String,
    pub(crate) cifrado: String,
    pub(crate) largo_clave: usize,
    /// Byte donde empiezan los datos.
    pub(crate) inicio: u64,
    pub(crate) resumen: Resumen,
    pub(crate) ranuras: Vec<Descripcion>,
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

impl Luks1 {
    pub(crate) fn leer<A: AparatoBloques + ?Sized>(ap: &mut A) -> Result<Luks1, ErrorCifrado> {
        let mut b = [0u8; LARGO];
        leer_bytes(ap, 0, &mut b)?;
        let mala = |t: String| ErrorCifrado::Cabecera(t);
        let cifrado = format!("{}-{}", campo_texto(&b[8..40]), campo_texto(&b[40..72]));
        let alg = algoritmo(&campo_texto(&b[72..104]))?;
        let inicio = u64::from(be32(&b, 104)) * 512;
        let largo_clave = be32(&b, 108) as usize;
        if !(16..=64).contains(&largo_clave) || inicio < LARGO as u64 {
            return Err(mala(format!("clave de {} bytes y datos en el byte {}", largo_clave, inicio)));
        }
        let mut ranuras = Vec::new();
        for n in 0..8 {
            let o = 208 + 48 * n;
            if be32(&b, o) != RANURA_ACTIVA {
                continue;
            }
            let desde = u64::from(be32(&b, o + 40)) * 512;
            let franjas = be32(&b, o + 44) as usize;
            let cabe = franjas >= 2
                && franjas <= 65536
                && desde >= LARGO as u64
                && desde + ((largo_clave * franjas) as u64) <= inicio;
            if !cabe {
                return Err(mala(format!("el material de la ranura {} no está entre la cabecera y los datos", n)));
            }
            ranuras.push(Descripcion {
                numero: n as u32,
                kdf: Kdf::Pbkdf2 { alg, iteraciones: be32(&b, o + 4) },
                sal: b[o + 8..o + 40].to_vec(),
                desde,
                cifrado: cifrado.clone(),
                largo_clave_zona: largo_clave,
                largo_clave,
                franjas,
                alg_franjas: alg,
            });
        }
        Ok(Luks1 {
            uuid: campo_texto(&b[168..208]),
            cifrado,
            largo_clave,
            inicio,
            resumen: Resumen { alg, sal: b[132..164].to_vec(), iteraciones: be32(&b, 164), valor: b[112..132].to_vec() },
            ranuras,
        })
    }
}
