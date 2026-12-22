//! La política: lo que el usuario puede decidir, con lo que hace un Linux
//! normal mientras no decida otra cosa.

use comun::llamadas::PoliticaRespaldo;

/// Qué hacer cuando la memoria es crítica (`Politica::accion_critica`).
pub mod accion {
    pub const NADA: u32 = 0;
    pub const AVISAR: u32 = 1;
    /// Avisar y, si sigue pasada la gracia, terminar al que más ocupa.
    pub const TERMINAR_MAYOR: u32 = 2;
}

/// Toda la política, tal como viaja por el canal.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Politica {
    /// Milésimas de memoria libre bajo las que el núcleo empieza a sacar páginas.
    pub empezar_milesimas: u32,
    /// Milésimas de memoria libre a las que deja de sacar.
    pub parar_milesimas: u32,
    /// 0..=200: cuánto se prefiere sacar anónimas.
    pub preferencia_anonimas: u32,
    pub maximo_en_vuelo: u32,
    /// Páginas vecinas que vuelven junto con la tocada.
    pub lectura_adelantada: u32,
    /// Límite de la memoria comprimida, en milésimas de la memoria total.
    pub limite_comprimida_milesimas: u32,
    /// Milésimas de ese límite desde las que lo frío pasa al aparato.
    pub descargar_desde_milesimas: u32,
    /// Milésimas a las que se deja de pasar.
    pub descargar_hasta_milesimas: u32,
    /// Una página que comprimida mide más que esto no entra en memoria.
    pub max_comprimido: u32,
    /// Milésimas de cada aparato reservadas para lo que descarga la memoria
    /// comprimida (vale para los almacenes que se agreguen después).
    pub reserva_descarga_milesimas: u32,
    /// Lo que lleva más de estos segundos en memoria comprimida pasa al
    /// aparato aunque sobre lugar; 0 = solo por el límite.
    pub descargar_inactivas_s: u32,
    /// Memoria crítica: milésimas de memoria libre más recuperable.
    pub critico_milesimas: u32,
    /// `accion::*`.
    pub accion_critica: u32,
    /// Cuánto se espera después de avisar o de terminar antes de terminar otro.
    pub gracia_ms: u32,
}

impl Default for Politica {
    fn default() -> Politica {
        Politica {
            empezar_milesimas: 60,
            parar_milesimas: 90,
            preferencia_anonimas: 60,
            maximo_en_vuelo: 32,
            lectura_adelantada: 7,
            limite_comprimida_milesimas: 200,
            descargar_desde_milesimas: 900,
            descargar_hasta_milesimas: 800,
            max_comprimido: 3072,
            reserva_descarga_milesimas: 500,
            descargar_inactivas_s: 0,
            critico_milesimas: 20,
            accion_critica: accion::TERMINAR_MAYOR,
            gracia_ms: 1000,
        }
    }
}

impl Politica {
    /// Qué campo no vale, si alguno.
    pub fn invalida(&self) -> Option<&'static str> {
        if self.empezar_milesimas > 1000 || self.parar_milesimas > 1000 || self.parar_milesimas < self.empezar_milesimas {
            Some("empezar_milesimas y parar_milesimas van de 0 a 1000 y parar no es menor que empezar")
        } else if self.preferencia_anonimas > 200 {
            Some("preferencia_anonimas va de 0 a 200")
        } else if self.maximo_en_vuelo == 0 {
            Some("maximo_en_vuelo es al menos 1")
        } else if self.limite_comprimida_milesimas > 1000 {
            Some("limite_comprimida_milesimas va de 0 a 1000")
        } else if self.descargar_desde_milesimas > 1000 || self.descargar_hasta_milesimas > self.descargar_desde_milesimas {
            Some("descargar_hasta_milesimas no pasa de descargar_desde_milesimas, ni este de 1000")
        } else if self.max_comprimido == 0 || self.max_comprimido > 4096 {
            Some("max_comprimido va de 1 a 4096")
        } else if self.reserva_descarga_milesimas > 900 {
            Some("reserva_descarga_milesimas va de 0 a 900")
        } else if self.critico_milesimas > 1000 || self.accion_critica > accion::TERMINAR_MAYOR {
            Some("critico_milesimas va de 0 a 1000 y accion_critica de 0 a 2")
        } else {
            None
        }
    }

    /// La parte que aplica el núcleo.
    pub fn del_nucleo(&self) -> PoliticaRespaldo {
        PoliticaRespaldo {
            empezar_milesimas: self.empezar_milesimas,
            parar_milesimas: self.parar_milesimas,
            preferencia_anonimas: self.preferencia_anonimas,
            maximo_en_vuelo: self.maximo_en_vuelo,
            lectura_adelantada: self.lectura_adelantada,
            _relleno: 0,
        }
    }
}
