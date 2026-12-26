//! TapeAlert (página de registro 0x2E) y la limpieza de cabezales.

use alloc::vec::Vec;

use controlador::familias::almacenamiento::FalloOrden;
use scsi::sentido::Sentido;
use scsi::{Ejecutor, cdb, datos};

use crate::{Cinta, preguntar};

const PAGINA: u8 = 0x2e;

/// Los nombres de las banderas 1 a 61.
#[rustfmt::skip]
const NOMBRES: [&str; 61] = [
    "avisos de lectura", "avisos de escritura", "error grave", "cinta dañada", "falló la lectura", "falló la escritura",
    "la cinta llegó al fin de su vida", "la cinta no es de calidad para datos", "cinta protegida contra escritura",
    "no se puede sacar la cinta", "hay puesta una cinta de limpieza", "formato de cinta no admitido",
    "falla mecánica recuperable del cartucho", "falla mecánica irrecuperable del cartucho", "falló la memoria del cartucho",
    "expulsión forzada", "formato de solo lectura", "directorio de la cinta dañado al cargar", "la cinta está por cumplir su vida",
    "hay que limpiar la unidad ya", "conviene limpiar la unidad", "cinta de limpieza agotada", "cinta de limpieza no válida",
    "hay que tensar la cinta", "error de la interfaz de doble puerto", "falla el ventilador", "falló la fuente de energía",
    "consumo fuera de lo normal", "la unidad necesita mantenimiento", "falla de hardware A", "falla de hardware B",
    "falla de la interfaz", "hay que expulsar la cinta", "falló la actualización del microcódigo", "humedad fuera de rango",
    "temperatura fuera de rango", "voltaje fuera de rango", "falla prevista de la unidad", "hay que hacer un diagnóstico",
    "reservada", "reservada", "reservada", "reservada", "reservada", "reservada", "reservada",
    "cifrado externo: fallan las comunicaciones", "cifrado externo: el servidor de claves dio error",
    "capacidad nativa reducida", "se perdieron estadísticas", "directorio de la cinta no válido al descargar",
    "falló escribir la zona de sistema", "falló leer la zona de sistema", "no está el comienzo de los datos",
    "falló la carga", "falló sin remedio la descarga", "falla de la interfaz de automatización", "falló el firmware",
    "WORM: no pasa la comprobación de integridad", "WORM: intentaron sobrescribir", "se violó la política de cifrado",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gravedad {
    Aviso,
    /// Hay riesgo para los datos o hay que actuar.
    Critica,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alerta {
    pub numero: u8,
    pub texto: &'static str,
    pub gravedad: Gravedad,
}

#[derive(Clone, Debug, Default)]
pub struct Alertas {
    pub activas: Vec<Alerta>,
}

impl Alertas {
    pub fn pide_limpieza(&self) -> bool {
        self.activas.iter().any(|a| matches!(a.numero, 0x14 | 0x15))
    }
}

impl<E: Ejecutor> Cinta<E> {
    /// Las banderas encendidas. Leerlas las apaga en la unidad.
    pub fn alertas(&mut self) -> Result<Alertas, FalloOrden> {
        let largo = 4 + 64 * 5;
        let b = preguntar(&mut self.ej, "TapeAlert", &cdb::registros(PAGINA, 0, largo as u16), largo)?;
        let activas = datos::parametros(&b, PAGINA)
            .into_iter()
            .filter(|(_, v)| v.first().is_some_and(|x| x & 1 != 0))
            .filter_map(|(n, _)| {
                let texto = *NOMBRES.get(usize::from(n).checked_sub(1)?)?;
                // Error grave, fallos de lectura o escritura y medio dañado.
                let critica = matches!(n, 3..=6 | 0x0c..=0x0f | 0x14 | 0x1e | 0x1f | 0x33..=0x3a);
                Some(Alerta { numero: n as u8, texto, gravedad: if critica { Gravedad::Critica } else { Gravedad::Aviso } })
            })
            .collect();
        Ok(Alertas { activas })
    }

    /// Si la unidad pide limpieza: por TapeAlert o por el sentido (00h/17h).
    pub fn necesita_limpieza(&mut self) -> Result<bool, FalloOrden> {
        let b = preguntar(&mut self.ej, "REQUEST SENSE", &cdb::pedir_sentido(false, 18), 18)?;
        if Sentido::leer(&b).is_some_and(|s| s.asc == 0x00 && s.ascq == 0x17) {
            return Ok(true);
        }
        Ok(self.alertas()?.pide_limpieza())
    }
}
