//! El segundo aparato del ACPI (`PNP0F13` y parecidos) solo tiene la
//! interrupción 12: no abre puertos ni ofrece aparatos, avisa al que tiene el
//! 8042, que es el mismo módulo y lee de los dos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::sinc::Mutex;
use controlador::buses::acpi::{AparatoAcpi, Recurso};
use controlador::familias::Comun;
use controlador::familias::entrada::{Cambios, ControladorEntrada, InfoAparato, Reanudacion, Salida};
use controlador::{Avisos, Fallo};

/// Con este número llega al controlador principal.
pub const AVISO_RATON: u32 = 2;
/// Con este, que ya se conocen los identificadores del puntero.
pub const AVISO_IDENTIFICADORES: u32 = 3;
/// Con este, la interrupción a esta parte.
const AVISO_PROPIO: u32 = 1;

/// Los avisos del controlador principal, cuando está en marcha.
pub static PRINCIPAL: Mutex<Option<Avisos>> = Mutex::new(None);
/// Cuántos de estos hay: sin ninguno, el principal consulta el puerto auxiliar.
pub static FUENTES: AtomicUsize = AtomicUsize::new(0);
/// Los identificadores del puntero según el firmware: solo los ve esta parte, y
/// algunos paneles no se reconocen de otra manera.
pub static IDENTIFICADORES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// El fabricante y el nombre del equipo según su SMBIOS, cuando `buses` los
/// publica.
pub static EQUIPO: Mutex<Option<(String, String)>> = Mutex::new(None);

pub struct Irq12 {
    _aparato: alloc::boxed::Box<dyn AparatoAcpi>,
    interrupcion: Interrupcion,
}

impl Irq12 {
    pub fn nuevo(aparato: alloc::boxed::Box<dyn AparatoAcpi>, avisos: &Avisos) -> Result<Irq12, Fallo> {
        let recursos = aparato.recursos()?;
        let Some(n) = recursos.iter().position(|r| matches!(r, Recurso::Interrupcion { .. })) else {
            return Err(Fallo::no_soportado("el aparato del ratón PS/2 no declara su interrupción"));
        };
        let interrupcion = aparato.interrupcion(n)?;
        avisos.vincular(AVISO_PROPIO, &interrupcion)?;
        {
            let mut ids = IDENTIFICADORES.tomar();
            for id in core::iter::once(aparato.hid()).chain(aparato.cid()) {
                if !id.is_empty() && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        // Si el principal ya arrancó, que vuelva a mirar el puntero con ellos.
        if let Some(principal) = PRINCIPAL.tomar().as_ref() {
            let _ = principal.avisar(AVISO_IDENTIFICADORES, [0; 4]);
        }
        FUENTES.fetch_add(1, Ordering::Relaxed);
        Ok(Irq12 { _aparato: aparato, interrupcion })
    }
}

impl Comun for Irq12 {
    fn describir(&self) -> String {
        format!("interrupción del puerto auxiliar PS/2 de {}", self._aparato.ruta())
    }

    fn diario(&self) -> Vec<String> {
        Vec::new()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let _ = self.interrupcion.confirmar();
        Ok(Reanudacion::default())
    }
}

impl ControladorEntrada for Irq12 {
    fn aparatos(&self) -> Vec<InfoAparato> {
        Vec::new()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, _salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if let Some(principal) = PRINCIPAL.tomar().as_ref()
            && let Err(f) = principal.avisar(AVISO_RATON, [0; 4])
        {
            cambios.notas.push(format!("no se avisó del ratón: {}", f));
        }
        if let Err(e) = self.interrupcion.confirmar() {
            cambios.notas.push(format!("no se confirmó la interrupción 12: {}", e.nombre()));
        }
        cambios
    }
}

impl Drop for Irq12 {
    fn drop(&mut self) {
        FUENTES.fetch_sub(1, Ordering::Relaxed);
    }
}
