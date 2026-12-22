//! Servicio de video (gráfica Radeon en modo usuario).

use biblioteca::Inicio;

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use crate::ctx::Ctx;
use crate::informe::Informe;

/// Lo que queda vivo de esta sección (lo usa la de sonido para el audio HDMI).
pub struct Prueba {}

pub fn ejecutar(
    _informe: &mut Informe,
    _ctx: &Ctx,
    _inicio: &Inicio,
    _administrador: Option<&Administrador>,
    _manejadores: &mut Manejadores,
) -> Option<Prueba> {
    None
}
