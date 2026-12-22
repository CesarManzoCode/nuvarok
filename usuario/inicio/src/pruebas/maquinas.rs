//! Máquinas virtuales con aparatos virtuales.

use crate::ctx::Ctx;
use crate::informe::Informe;

pub fn ejecutar(informe: &mut Informe, _ctx: &Ctx) {
    informe.seccion("aparatos virtuales: PCI y virtio");
    crate::pruebas::maquinas_virtio::ejecutar(informe);
}
