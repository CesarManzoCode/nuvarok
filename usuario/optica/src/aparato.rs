//! El disco puesto como aparato de bloques de 2048 bytes, de solo lectura.

use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::Ejecutor;

use crate::{Optica, SECTOR};

/// `ErrorBloques::Aparato` lleva el número de la `ClaseFallo`; el fallo entero
/// queda en `ultimo`.
pub struct DiscoOptico<E: Ejecutor> {
    pub optica: Optica<E>,
    sectores: u64,
    pub ultimo: Option<FalloOrden>,
}

impl<E: Ejecutor> DiscoOptico<E> {
    pub fn nuevo(mut optica: Optica<E>) -> Result<DiscoOptico<E>, FalloOrden> {
        let medio = optica.medio()?;
        if medio.sectores == 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::SinMedio, "el disco no tiene datos grabados"));
        }
        Ok(DiscoOptico { optica, sectores: medio.sectores, ultimo: None })
    }
}

impl<E: Ejecutor> AparatoBloques for DiscoOptico<E> {
    fn tamano_bloque(&self) -> usize {
        SECTOR
    }

    fn cantidad_bloques(&self) -> u64 {
        self.sectores
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(SECTOR, self.sectores, bloque, destino.len())?;
        let lba = u32::try_from(bloque).map_err(|_| ErrorBloques::FueraDeRango { bloque, pedidos: 1, total: self.sectores })?;
        self.optica.leer(lba, destino).map_err(|f| {
            let codigo = f.clase as u64;
            self.ultimo = Some(f);
            ErrorBloques::Aparato(codigo)
        })
    }

    fn escribir(&mut self, _bloque: u64, _origen: &[u8]) -> Result<(), ErrorBloques> {
        Err(ErrorBloques::SoloLectura)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        true
    }
}
