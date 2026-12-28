//! De lo que pide el servicio al descriptor de envío: la cola, la tasa, la
//! agregación y el cifrado de cada trama.

use controlador::familias::wifi::{Acceso, Ancho, Envio, ErrorTx, Formato, TASAS_LEGADAS, Tasa};
use realtek_wifi::Via;
use realtek_wifi::trama::{Cabecera, CONTROL, DATOS};

use crate::chip::Chip;
use crate::descriptor::{self, COLA_ALTA, COLA_GESTION, COLA_GESTION_1, Descriptor, Sellado};

/// Lo que se sabe de quien recibe la trama.
#[derive(Clone, Copy, Default)]
pub struct Destino {
    pub macid: u8,
    pub puerto: u8,
    /// La tasa obligatoria más baja de la red, como la numera el chip.
    pub tasa_baja: u16,
    /// (tramas por agregado menos una, densidad mínima), si hay acuerdo.
    pub agregar: Option<(u8, u8)>,
    pub stbc: bool,
    pub ldpc: bool,
    pub cifrado: Option<Sellado>,
    /// La banda del MAC por la que sale cuando el enlace es fijo.
    pub banda: u8,
    pub mld: bool,
    pub enlace_fijo: bool,
}

/// La tasa como la numera el chip y el ancho con que se envía.
pub fn codigo_de_tasa(t: Tasa) -> Option<(u16, u8)> {
    let ancho = |a: Ancho| match a {
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M160 => 3,
        _ => 0,
    };
    let flujo = |flujos: u8, mcs: u8| u16::from(flujos.saturating_sub(1) & 0x7) << 4 | u16::from(mcs & 0x0f);
    Some(match t {
        Tasa::Legado { x100k, .. } => (TASAS_LEGADAS.iter().position(|&v| v == x100k)? as u16, 0),
        Tasa::Ht { mcs, ancho: a, .. } => (0x80 + u16::from(mcs & 0x1f), ancho(a)),
        Tasa::Vht { mcs, flujos, ancho: a, .. } => (0x100 + flujo(flujos, mcs), ancho(a)),
        Tasa::He { mcs, flujos, ancho: a, .. } => (0x180 + flujo(flujos, mcs), ancho(a)),
        Tasa::Eht { .. } => return None,
    })
}

/// El tipo de la carga de una trama de datos en claro, mirando también detrás de
/// la cabecera de cifrado que haya puesto el servicio (WEP, CCMP o GCMP, TKIP).
fn es_eapol(trama: &[u8], cabecera: usize) -> bool {
    [0usize, 4, 8].iter().any(|h| {
        trama.get(cabecera + h..cabecera + h + 8) == Some(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e][..])
    })
}

pub fn preparar(envio: &Envio<'_>, chip: Chip, via: Via, destino: &Destino) -> Result<Descriptor, ErrorTx> {
    if envio.formato != Formato::Dot11 {
        return Err(ErrorTx::NoSoportado);
    }
    let cab = Cabecera::de(envio.datos).ok_or(ErrorTx::Medida)?;
    if envio.datos.len() > 2352 {
        return Err(ErrorTx::Medida);
    }
    let pedida = envio.tasas.first().and_then(|i| codigo_de_tasa(i.tasa));
    let mut d = Descriptor {
        macid: destino.macid,
        puerto: destino.puerto,
        largo: envio.datos.len() as u16,
        secuencia: if cab.tipo == CONTROL { 0 } else { cab.secuencia },
        individual: !cab.de_grupo(),
        tasa_minima: destino.tasa_baja,
        cifrado: destino.cifrado,
        intentos: envio.sin_acuse.then_some(1),
        mld: destino.mld,
        // La gestión va siempre por el enlace que se le dice.
        enlace_fijo: destino.enlace_fijo || cab.tipo != DATOS,
        ..Descriptor::default()
    };
    if cab.tipo == DATOS {
        let tid = envio.tid.or(cab.tid).unwrap_or(match envio.acceso {
            Acceso::Fondo => 1,
            Acceso::Normal => 0,
            Acceso::Video => 5,
            Acceso::Voz => 6,
        });
        d.cola = if envio.tras_dtim { COLA_ALTA } else { descriptor::cola_de_tid(tid) };
        d.indicador_tid = descriptor::indicador_de_tid(tid);
        d.cabecera = cab.largo as u8;
        d.stbc = destino.stbc;
        d.ldpc = destino.ldpc;
        if es_eapol(envio.datos, cab.largo) {
            // La negociación de claves va sola y sin juntarse.
            d.cortar = true;
        } else if envio.agregable {
            d.agregar = destino.agregar;
        }
        if let Some((tasa, ancho)) = pedida {
            d.tasa = Some(tasa);
            d.ancho = ancho;
        }
    } else {
        let gestion = if destino.banda == 1 { COLA_GESTION_1 } else { COLA_GESTION };
        d.cola = if envio.tras_dtim { COLA_ALTA } else { gestion };
        d.numera_el_chip = cab.tipo != CONTROL;
        let (tasa, ancho) = pedida.unwrap_or((destino.tasa_baja, 0));
        d.tasa = Some(tasa);
        d.ancho = ancho;
        d.sin_bajar = true;
        // Solo el 8852C cifra la gestión con la cabecera puesta por él.
        if chip == Chip::R8852c && d.cifrado.is_some() {
            d.cabecera = cab.largo as u8;
        }
    }
    d.canal = descriptor::canal_de(chip, via, d.cola);
    Ok(d)
}
