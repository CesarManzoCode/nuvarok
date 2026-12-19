//! Medición de lo que se carga en el TPM 2.0 (EFI_TCG2_PROTOCOL), PCR 9.

use crate::uefi::*;

/// Registro de configuración de plataforma donde se extienden las mediciones.
const PCR_MEDIDO: u32 = 9;
/// Tipo de evento EV_IPL de TCG: lo que carga un cargador de arranque.
const EVENTO_IPL: u32 = 0x0000_000D;
/// Versión de la cabecera de evento de TCG2.
const VERSION_CABECERA_EVENTO: u16 = 1;
/// Bytes que ocupa la parte fija del evento (empaquetada): tamaño(4) +
/// tamaño de cabecera(4) + versión(2) + PCR(4) + tipo(4).
const FIJO_EVENTO: usize = 18;
const MAX_DESCRIPCION: usize = 48;

/// Protocolo de medición, si el firmware lo tiene.
pub struct Tpm {
    protocolo: *mut ProtocoloTcg2,
}

impl Tpm {
    /// Busca el protocolo; `None` si no hay TPM 2.0 con interfaz de firmware.
    pub fn buscar(firmware: &Firmware) -> Option<Tpm> {
        let protocolo = firmware.localizar_protocolo(&GUID_TCG2).ok()? as *mut ProtocoloTcg2;
        Some(Tpm { protocolo })
    }

    /// Mide `tamano` bytes en `fisica` y los extiende al PCR 9, con la
    /// descripción en el registro de eventos (se recorta a 48 bytes ASCII).
    pub fn medir(&self, fisica: u64, tamano: u64, descripcion: &str) -> Result<(), Estado> {
        let texto = descripcion.as_bytes();
        let largo = texto.len().min(MAX_DESCRIPCION);
        let total = FIJO_EVENTO + largo + 1;
        // La estructura de TCG2 está empaquetada; se arma byte a byte.
        let mut evento = [0u8; FIJO_EVENTO + MAX_DESCRIPCION + 1];
        evento[0..4].copy_from_slice(&(total as u32).to_le_bytes());
        evento[4..8].copy_from_slice(&14u32.to_le_bytes());
        evento[8..10].copy_from_slice(&VERSION_CABECERA_EVENTO.to_le_bytes());
        evento[10..14].copy_from_slice(&PCR_MEDIDO.to_le_bytes());
        evento[14..18].copy_from_slice(&EVENTO_IPL.to_le_bytes());
        evento[FIJO_EVENTO..FIJO_EVENTO + largo].copy_from_slice(&texto[..largo]);
        // SEGURIDAD: `protocolo` lo entregó el firmware y vale durante los servicios
        // de arranque; `fisica` y `tamano` describen un archivo ya leído en memoria
        // propia (identidad) y `evento` es un búfer local de `total` bytes.
        let e = unsafe { ((*self.protocolo).extender_evento)(self.protocolo, 0, fisica, tamano, evento.as_mut_ptr()) };
        resultado(e)
    }
}
