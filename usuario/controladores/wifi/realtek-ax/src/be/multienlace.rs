//! Las órdenes del firmware para dos enlaces a la vez en el 8922A: avisarle
//! de la segunda banda, abrir y cerrar cada banda y declarar sus enlaces.

use controlador::espera;
use controlador::fallo::Fallo;

use crate::ordenes::{CATEGORIA_EXTERNA, Orden};
use crate::red::Firmware;

/// Las clases de orden.
const DESCARGA: u32 = 0x9;
const INFORMES: u32 = 0x8;
const ENLACES: u32 = 0x14;

/// Las colas de envío de una banda (acceso de los dos juegos, gestión, alta,
/// baliza, disparo y turnos) en la orden que la abre o la cierra.
const COLAS: u32 = 0x000f_ffff;

impl Firmware<'_> {
    /// Si la segunda banda está en uso.
    pub(crate) fn dos_bandas(&mut self, si: bool) -> Result<(), Fallo> {
        self.palabras(INFORMES, 0x5, true, &[u32::from(si)])
    }

    /// Abre o cierra la recepción, el envío y los informes de una banda.
    pub(crate) fn abrir_banda(&mut self, banda: u8, si: bool) -> Result<(), Fallo> {
        let si = u32::from(si);
        // Qué banda; recepción e informe por trama, con su máscara; las colas
        // con la suya; y los informes de canal y la detección de radares.
        let palabras = [
            1 << banda,
            si | si << 4 | 1 << 16 | 1 << 20,
            si * COLAS,
            COLAS,
            si | si << 1,
            0x3,
        ];
        self.palabras(DESCARGA, 0x34, true, &palabras)
    }

    /// Da de alta o de baja el enlace de un MACID en el reparto entre enlaces.
    pub(crate) fn declarar_enlace(&mut self, macid: u8, si: bool) -> Result<(), Fallo> {
        self.palabras(ENLACES, 0x8, false, &[u32::from(macid) | u32::from(si) << 16])?;
        // El firmware contesta cuando lo hizo; las órdenes siguientes ya
        // esperan su turno detrás de esta.
        espera::pausa_ms(1);
        Ok(())
    }

    /// Le dice de qué MACID llevar la cuenta de lo enviado (0xffff: de todos).
    pub(crate) fn seguir_envios(&mut self, macid: u16) -> Result<(), Fallo> {
        let orden = Orden { categoria: CATEGORIA_EXTERNA, clase: 0x1, funcion: 0x9, acuse_al_terminar: false };
        self.ordenes.mandar(self.r, self.par, orden, &u32::from(macid).to_le_bytes())
    }
}
