//! Lo que hay que saber de una trama para pedirle al chip que la sume o la
//! parta.

use controlador::familias::red::{Envio, ErrorTx};

/// Las descargas de una trama, ya comprobadas contra su contenido.
#[derive(Clone, Copy, Debug)]
pub struct Descarga {
    /// Largo de la cabecera Ethernet (14, o 18 si ya trae etiqueta).
    pub l2: usize,
    /// Largo de la cabecera IP.
    pub l3: usize,
    /// Largo de la cabecera TCP o UDP (solo importa al partir).
    pub l4: usize,
    pub ipv6: bool,
    pub tcp: bool,
    /// Bytes de datos por segmento, si hay que partirla.
    pub mss: Option<u16>,
}

impl Descarga {
    pub fn cabeceras(&self) -> usize {
        self.l2 + self.l3 + self.l4
    }
}

/// Lo que todos los chips de estas familias admiten como MSS.
pub const MSS_MINIMO: u16 = 64;
pub const MSS_MAXIMO: u16 = 9668;
/// La trama más larga que se admite para partir.
pub const MAX_SEGMENTAR: usize = 65535;

/// Traduce lo que pide `envio` a lo que necesitan los descriptores. `None`: no
/// pide ni suma ni partirla.
pub fn descarga(envio: &Envio<'_>) -> Result<Option<Descarga>, ErrorTx> {
    let Some(suma) = envio.suma else {
        return if envio.segmentar.is_some() { Err(ErrorTx::NoSoportado) } else { Ok(None) };
    };
    let datos = envio.datos;
    let tipo = palabra(datos, 12).ok_or(ErrorTx::Medida)?;
    let l2 = if tipo == 0x8100 || tipo == 0x88a8 { 18 } else { 14 };
    let desde = usize::from(suma.desde);
    let l3 = desde.checked_sub(l2).ok_or(ErrorTx::NoSoportado)?;
    // Los campos de largo de los descriptores: hasta 254 bytes de IP, en
    // múltiplos de 4.
    if l3 < if suma.ipv6 { 40 } else { 20 } || l3 > 508 || l3 % 4 != 0 {
        return Err(ErrorTx::NoSoportado);
    }
    let (tcp, corrimiento) = match suma.protocolo {
        6 => (true, 16),
        17 => (false, 6),
        _ => return Err(ErrorTx::NoSoportado),
    };
    if usize::from(suma.lugar) != desde + corrimiento || usize::from(suma.lugar) + 2 > datos.len() {
        return Err(ErrorTx::NoSoportado);
    }
    let mut d = Descarga { l2, l3, l4: if tcp { 20 } else { 8 }, ipv6: suma.ipv6, tcp, mss: None };
    if let Some(mss) = envio.segmentar {
        if !tcp || !(MSS_MINIMO..=MSS_MAXIMO).contains(&mss) || datos.len() > MAX_SEGMENTAR {
            return Err(ErrorTx::NoSoportado);
        }
        let doff = datos.get(desde + 12).ok_or(ErrorTx::Medida)? >> 4;
        d.l4 = usize::from(doff) * 4;
        // El largo de la cabecera TCP va en 4 bits de palabras de 4 bytes.
        if d.l4 < 20 || d.cabeceras() >= datos.len() {
            return Err(ErrorTx::NoSoportado);
        }
        d.mss = Some(mss);
    }
    Ok(Some(d))
}

fn palabra(datos: &[u8], d: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*datos.get(d)?, *datos.get(d + 1)?]))
}

/// Deja las cabeceras de una trama que se va a partir como las quiere el chip:
/// sin largo total (IPv4) o de carga (IPv6), sin la suma de IPv4, y con la suma
/// de la seudocabecera **sin el largo** en el campo de TCP. `cabeceras` es una
/// copia del principio de la trama.
pub fn preparar_segmentacion(cabeceras: &mut [u8], d: &Descarga) {
    let ip = d.l2;
    let mut suma: u32 = 6;
    let direcciones = if d.ipv6 {
        poner(cabeceras, ip + 4, 0);
        ip + 8..ip + 40
    } else {
        poner(cabeceras, ip + 2, 0);
        poner(cabeceras, ip + 10, 0);
        ip + 12..ip + 20
    };
    if let Some(t) = cabeceras.get(direcciones) {
        for p in t.chunks_exact(2) {
            suma = suma.wrapping_add(u32::from(u16::from_be_bytes([p[0], p[1]])));
        }
    }
    while suma >> 16 != 0 {
        suma = (suma & 0xffff) + (suma >> 16);
    }
    poner(cabeceras, ip + d.l3 + 16, suma as u16);
}

fn poner(b: &mut [u8], d: usize, v: u16) {
    if let Some(t) = b.get_mut(d..d + 2) {
        t.copy_from_slice(&v.to_be_bytes());
    }
}
