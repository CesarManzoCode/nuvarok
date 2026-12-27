//! Lo que hay encendido, como datos: el plan de un cambio es otra lista igual,
//! y llevar el hardware de una lista a la otra es lo que hace `salidas`.

use controlador::familias::video::{Colorimetria, Gama, MetadatosHdr, Modo, TipoSenal};
use pantalla::enlace::Enlace;

use crate::marcas::{PLANOS, Trozo};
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

/// Un flujo de un enlace MST: varios monitores por un puerto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlujoMst {
    /// Los puertos del concentrador hasta el monitor.
    pub camino: alloc::vec::Vec<u8>,
    /// Su número en el enlace (1 a 63).
    pub canal: u8,
    /// Las ranuras de tiempo que ocupa y la primera.
    pub ranuras: u8,
    pub desde: u8,
    pub pbn: u16,
    /// El transcodificador que lleva el enlace (el primer flujo).
    pub maestro: u32,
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
    /// Planos encima del principal, de abajo arriba.
    pub superpuestos: [Option<PlanoPuesto>; PLANOS - 1],
    pub puntero: Option<Puntero>,
    pub puntero_en: (i32, i32),
    pub gama: Option<Gama>,
    pub matriz: Option<[i64; 9]>,
    /// Bits por color en el cable: 8 o 10.
    pub bits: u8,
    pub colorimetria: Colorimetria,
    pub hdr: Option<MetadatosHdr>,
    /// Frecuencia variable: el blanqueo vertical se estira hasta que llega otra
    /// imagen. Entre estas líneas totales; `None`, fija.
    pub variable: Option<(u32, u32)>,
    /// Su parte del búfer de datos de la pantalla.
    pub parte: Trozo,
    pub enlace: Option<Enlace>,
    /// Si va por un concentrador MST.
    pub mst: Option<FlujoMst>,
    /// Si viaja comprimido (DSC).
    pub dsc: Option<crate::dsc::Compresion>,
    /// El autorrefresco puesto en el monitor.
    pub autorrefresco: Option<crate::psr::Tipo>,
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
            && self.bits == otra.bits
            && self.mst.as_ref().map(|f| &f.camino) == otra.mst.as_ref().map(|f| &f.camino)
    }

    /// Si cambia algo de lo que se le dice al monitor de cómo leer la imagen.
    pub fn mismo_color(&self, otra: &Pantalla) -> bool {
        self.colorimetria == otra.colorimetria && self.hdr == otra.hdr
    }

    /// Cada plano con su número, el principal primero.
    pub fn planos(&self) -> impl Iterator<Item = (u8, Option<PlanoPuesto>)> {
        core::iter::once(self.primario).chain(self.superpuestos).zip(0..).map(|(p, n)| (n, p))
    }

    /// Quita de todos los planos lo que no cumpla `queda`.
    pub fn filtrar_planos(&mut self, queda: impl Fn(&PlanoPuesto) -> bool) {
        self.primario = self.primario.filter(|x| queda(x));
        self.superpuestos = self.superpuestos.map(|p| p.filter(|x| queda(x)));
    }
}

/// Los mismos tiempos, con un reloj a menos del 0,5 % (el que se midió del
/// firmware no es exacto).
pub fn mismos_tiempos(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.h_total, a.v_total, a.h_sinc_inicio, a.h_sinc_fin, a.v_sinc_inicio, a.v_sinc_fin)
        == (b.ancho, b.alto, b.h_total, b.v_total, b.h_sinc_inicio, b.h_sinc_fin, b.v_sinc_inicio, b.v_sinc_fin)
        && a.reloj_khz.abs_diff(b.reloj_khz) <= a.reloj_khz / 200
}
