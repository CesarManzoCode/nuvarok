//! Lo que hay encendido, como datos: el plan de un cambio es otra lista igual,
//! y llevar el hardware de una lista a la otra es lo que hace `salidas`.

use alloc::vec::Vec;

use controlador::familias::video::{Gama, Modo, TipoSenal};
use pantalla::enlace::Enlace;

use crate::marcas::Trozo;
use crate::planos::Plano;

#[derive(Clone, Copy, Debug)]
pub struct PlanoPuesto {
    /// El búfer que muestra; `None`, la imagen del firmware.
    pub bufer: Option<u32>,
    pub plano: Plano,
}

#[derive(Clone, Copy, Debug)]
pub struct Puntero {
    pub bufer: u32,
    pub direccion: u64,
    pub lado: u32,
    pub punta: (u32, u32),
}

#[derive(Clone)]
pub struct Pantalla {
    pub conector: u32,
    pub puerto: u8,
    pub tuberia: u8,
    /// Base de los registros del transcodificador (el de eDP va aparte).
    pub trans: u32,
    pub senal: TipoSenal,
    /// Los tiempos del cable.
    pub modo: Modo,
    /// Lo que entra en la tubería; menor que el modo, se escala (panel fijo).
    pub origen: (u32, u32),
    pub primario: Option<PlanoPuesto>,
    pub superpuesto: Option<PlanoPuesto>,
    pub puntero: Option<Puntero>,
    pub puntero_en: (i32, i32),
    pub gama: Option<Gama>,
    /// Su parte del búfer de datos de la pantalla.
    pub parte: Trozo,
    pub enlace: Option<Enlace>,
    /// Apagada en negro: el puerto no sabe volver a arrancar si se apaga.
    pub en_negro: bool,
}

impl Pantalla {
    /// Si el paso de `self` a `otra` no cambia nada de lo que sale por el cable.
    pub fn mismo_cable(&self, otra: &Pantalla) -> bool {
        self.puerto == otra.puerto
            && self.tuberia == otra.tuberia
            && self.trans == otra.trans
            && self.senal == otra.senal
            && mismos_tiempos(&self.modo, &otra.modo)
    }

    pub fn planos(&self) -> Vec<(u8, Option<PlanoPuesto>)> {
        alloc::vec![(0, self.primario), (1, self.superpuesto)]
    }
}

/// Los mismos tiempos, con un reloj a menos del 0,5 % (el que se midió del
/// firmware no es exacto).
pub fn mismos_tiempos(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.h_total, a.v_total, a.h_sinc_inicio, a.h_sinc_fin, a.v_sinc_inicio, a.v_sinc_fin)
        == (b.ancho, b.alto, b.h_total, b.v_total, b.h_sinc_inicio, b.h_sinc_fin, b.v_sinc_inicio, b.v_sinc_fin)
        && a.reloj_khz.abs_diff(b.reloj_khz) <= a.reloj_khz / 200
}
