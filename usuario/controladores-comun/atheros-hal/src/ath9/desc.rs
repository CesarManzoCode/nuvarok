//! Los descriptores de envío y recepción de PCI: los de AR5416 a AR9287 (una
//! lista enlazada) y los de AR9003 (colas EDMA con anillo de estado). Se arman y
//! se leen como palabras de 32 bits en el orden de la memoria.
//!
//! Por USB los descriptores los arma el firmware: ahí no se usa esto.

use crate::acceso::{campo, sm};
use crate::tasas;
use controlador::familias::wifi::{Ancho, Tasa};

/// Palabras de un descriptor de envío y de recepción de AR9002 y anteriores.
pub const PALABRAS_TX_9002: usize = 24;
pub const PALABRAS_RX_9002: usize = 13;
/// Palabras de un descriptor de envío, de una entrada del anillo de estado y del
/// estado que precede a cada trama recibida en AR9003.
pub const PALABRAS_TX_9003: usize = 32;
pub const PALABRAS_ESTADO_9003: usize = 9;
pub const PALABRAS_RX_9003: usize = 12;

// Control de envío (iguales en las dos familias, en distinta posición).
const LARGO_TRAMA: u32 = 0x0000_0fff;
const POTENCIA: u32 = 0x003f_0000;
const RTS: u32 = 0x0040_0000;
const LIMPIAR_DESTINO: u32 = 0x0100_0000;
const PEDIR_INTERRUPCION: u32 = 0x2000_0000;
const DESTINO_VALIDO: u32 = 0x4000_0000;
const CTS: u32 = 0x8000_0000;
const DESTINO: u32 = 0x000f_e000;
const TIPO_TRAMA: u32 = 0x00f0_0000;
const SIN_ACUSE: u32 = 0x0100_0000;
const MAS_AGREGADO: u32 = 0x2000_0000;
const ES_AGREGADO: u32 = 0x4000_0000;
const DURACION_SOLA: u32 = 0x0000_8000;
const LARGO_AGREGADO: u32 = 0x0000_ffff;
const DELIMITADORES: u32 = 0x03fc_0000;
const TIPO_CLAVE: u32 = 0x0c00_0000;
const LDPC: u32 = 0x8000_0000;
const TASA_RTS: u32 = 0x0ff0_0000;

// AR9003.
const ID_DESC: u32 = 0xffff_0000;
const ID_ATHEROS: u32 = 0x168c;
const ES_CONTROL: u32 = 0x0000_4000;
const ES_TX: u32 = 0x0000_8000;
const COLA: u32 = 0x0000_0f00;
const LARGO_BUFFER: u32 = 0x0fff_0000;
const SIN_SONDEO: u32 = 0x2000_0000;

/// El tipo de trama que el chip quiere saber.
pub mod trama {
    pub const NORMAL: u32 = 0;
    pub const ATIM: u32 = 1;
    pub const PSPOLL: u32 = 2;
    pub const BALIZA: u32 = 3;
    pub const RESPUESTA_SONDA: u32 = 4;
}

/// El cifrado que pide el descriptor.
pub mod clave {
    pub const CLARO: u32 = 0;
    pub const WEP: u32 = 1;
    pub const AES: u32 = 2;
    pub const TKIP: u32 = 3;
}

/// Una de las cuatro series de reintentos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Serie {
    /// Código de velocidad.
    pub tasa: u8,
    /// 0: la serie no se usa.
    pub intentos: u8,
    pub ht40: bool,
    pub gi_corto: bool,
    /// Lleva RTS o CTS delante.
    pub protegida: bool,
    /// Cadenas con que sale.
    pub cadenas: u8,
    /// Microsegundos en el aire.
    pub duracion_us: u32,
}

/// El lugar de una trama en un agregado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Agregado {
    #[default]
    No,
    /// Con los bytes de todo el agregado.
    Primera { total: u16, delimitadores: u8 },
    Media { delimitadores: u8 },
    Ultima,
}

/// Lo que se le dice al chip de una trama de un solo buffer.
#[derive(Clone, Copy, Debug, Default)]
pub struct Envio {
    /// Dirección del siguiente descriptor, o 0.
    pub siguiente: u32,
    pub buffer: u32,
    pub largo_buffer: u16,
    /// Lo que sale al aire: la trama, lo que el chip agrega al cifrar y el FCS.
    pub largo_trama: u16,
    pub tipo: u32,
    pub tipo_clave: u32,
    pub entrada_clave: Option<u8>,
    pub series: [Serie; 4],
    pub tasa_rts: u8,
    pub rts: bool,
    pub cts: bool,
    pub sin_acuse: bool,
    pub interrumpir: bool,
    /// El chip escribe el campo de duración (no en los `PS-Poll`).
    pub duracion_del_chip: bool,
    pub ldpc: bool,
    /// Tope de potencia en medios dBm.
    pub potencia: u8,
    pub agregado: Agregado,
    /// Cola por la que sale.
    pub cola: u8,
}

impl Envio {
    fn palabra_intentos(&self) -> u32 {
        let mut p = if self.duracion_del_chip { DURACION_SOLA } else { 0 };
        for (i, s) in self.series.iter().enumerate() {
            p |= u32::from(s.intentos.min(15)) << (16 + 4 * i);
        }
        p
    }

    fn palabra_tasas(&self) -> u32 {
        u32::from_le_bytes(self.series.map(|s| s.tasa))
    }

    /// Duraciones de las series `a` y `a + 1`.
    fn palabra_duraciones(&self, a: usize) -> u32 {
        let media = |s: &Serie| s.duracion_us.min(0x7fff) | u32::from(s.protegida) << 15;
        media(&self.series[a & 3]) | media(&self.series[(a + 1) & 3]) << 16
    }

    fn palabra_series(&self) -> u32 {
        let mut p = sm(self.tasa_rts.into(), TASA_RTS);
        for (i, s) in self.series.iter().enumerate() {
            let i = i as u32;
            p |= (u32::from(s.ht40) | u32::from(s.gi_corto) << 1 | u32::from(s.cadenas & 7) << 2) << (5 * i);
        }
        p
    }

    fn control_largo(&self) -> u32 {
        u32::from(self.largo_trama) & LARGO_TRAMA
            | sm(self.potencia.min(63).into(), POTENCIA)
            | if self.entrada_clave.is_some() { DESTINO_VALIDO } else { 0 }
            | if self.rts { RTS } else if self.cts { CTS } else { 0 }
    }

    fn control_destino(&self) -> u32 {
        self.entrada_clave.map_or(0, |e| sm(e.into(), DESTINO))
            | sm(self.tipo, TIPO_TRAMA)
            | if self.sin_acuse { SIN_ACUSE } else { 0 }
            | match self.agregado {
                Agregado::No => 0,
                Agregado::Primera { .. } | Agregado::Media { .. } => ES_AGREGADO | MAS_AGREGADO,
                Agregado::Ultima => ES_AGREGADO,
            }
    }

    fn control_agregado(&self) -> u32 {
        match self.agregado {
            Agregado::Primera { total, delimitadores } => {
                sm(total.into(), LARGO_AGREGADO) | sm(delimitadores.into(), DELIMITADORES)
            }
            Agregado::Media { delimitadores } => sm(delimitadores.into(), DELIMITADORES),
            _ => 0,
        }
    }

    /// Solo la trama suelta y la primera de un agregado llevan las series de
    /// reintentos; las demás salen con las de la primera.
    fn lleva_series(&self) -> bool {
        matches!(self.agregado, Agregado::No | Agregado::Primera { .. })
    }

    /// El descriptor de AR5416 a AR9287.
    pub fn para_9002(&self) -> [u32; PALABRAS_TX_9002] {
        let mut d = [0u32; PALABRAS_TX_9002];
        d[0] = self.siguiente;
        d[1] = self.buffer;
        d[2] = self.control_largo() | if self.interrumpir { PEDIR_INTERRUPCION } else { 0 } | LIMPIAR_DESTINO;
        d[3] = u32::from(self.largo_buffer) & LARGO_TRAMA | self.control_destino();
        d[8] = sm(self.tipo_clave, TIPO_CLAVE) | self.control_agregado();
        if self.lleva_series() {
            d[4] = self.palabra_intentos();
            d[5] = self.palabra_tasas();
            d[6] = self.palabra_duraciones(0);
            d[7] = self.palabra_duraciones(2);
            d[9] = self.palabra_series();
            let potencia = sm(self.potencia.min(63).into(), 0x3f00_0000);
            d[11] = potencia;
            d[12] = potencia;
            d[13] = potencia;
        }
        d
    }

    /// El descriptor de AR9003; las interrupciones salen del anillo de estado.
    pub fn para_9003(&self) -> [u32; PALABRAS_TX_9003] {
        let mut d = [0u32; PALABRAS_TX_9003];
        // El último campo es el tamaño del descriptor en palabras menos uno.
        d[0] = sm(ID_ATHEROS, ID_DESC) | ES_TX | ES_CONTROL | sm(self.cola.into(), COLA) | 0x17;
        d[1] = self.siguiente;
        d[2] = self.buffer;
        d[3] = sm(self.largo_buffer.into(), LARGO_BUFFER);
        d[10] = suma_de_punteros(&d);
        d[11] = self.control_largo() | LIMPIAR_DESTINO;
        d[12] = self.control_destino();
        d[17] = sm(self.tipo_clave, TIPO_CLAVE) | self.control_agregado() | if self.ldpc { LDPC } else { 0 };
        if self.lleva_series() {
            d[13] = self.palabra_intentos();
            d[14] = self.palabra_tasas();
            d[15] = self.palabra_duraciones(0);
            d[16] = self.palabra_duraciones(2);
            d[18] = self.palabra_series();
            d[19] = SIN_SONDEO;
            let potencia = sm(self.potencia.min(63).into(), 0x3f00_0000);
            d[20] = potencia;
            d[21] = potencia;
            d[22] = potencia;
        }
        d
    }

    /// AR9462 y AR9565 usan un descriptor una palabra más largo.
    pub fn alargar(d: &mut [u32; PALABRAS_TX_9003]) {
        d[0] = d[0] & !0xff | 0x18;
        d[10] = suma_de_punteros(d);
    }
}

/// La suma con que AR9003 comprueba la primera parte del descriptor.
fn suma_de_punteros(d: &[u32; PALABRAS_TX_9003]) -> u32 {
    let suma = d[..10].iter().fold(0u32, |s, &v| s.wrapping_add(v));
    (suma & 0xffff).wrapping_add(suma >> 16) & 0xffff
}

/// Cómo terminó un envío.
#[derive(Clone, Copy, Debug, Default)]
pub struct Estado {
    pub acusada: bool,
    pub sin_reintentos: bool,
    /// El chip la descartó porque la estación estaba detenida.
    pub filtrada: bool,
    /// La FIFO se quedó sin datos.
    pub sin_datos: bool,
    pub descriptor_malo: bool,
    /// La serie con que salió la última vez.
    pub serie: u8,
    /// Intentos fallidos de datos y de RTS en esa serie.
    pub fallos_datos: u8,
    pub fallos_rts: u8,
    /// Mapa del `BlockAck` y la secuencia desde la que cuenta.
    pub bloque: Option<u64>,
    pub secuencia: u16,
}

const ACUSADA: u32 = 0x0000_0001;
const SIN_REINTENTOS: u32 = 0x0000_0002;
const FIFO_VACIA: u32 = 0x0000_0004;
const FILTRADA: u32 = 0x0000_0008;
const FALLOS_RTS: u32 = 0x0000_00f0;
const FALLOS_DATOS: u32 = 0x0000_0f00;
const DELIMITADOR_SIN_DATOS: u32 = 0x0001_0000;
const DATOS_SIN_DATOS: u32 = 0x0002_0000;
const CONFIGURACION_MALA: u32 = 0x0004_0000;
const HECHO: u32 = 0x0000_0001;
const SECUENCIA: u32 = 0x0000_1ffe;
const SERIE_FINAL: u32 = 0x0060_0000;
const HAY_BLOQUE: u32 = 0x4000_0000;

fn estado_comun(e: &mut Estado, causas: u32) {
    e.sin_reintentos = causas & SIN_REINTENTOS != 0;
    e.filtrada = causas & FILTRADA != 0;
    e.sin_datos = causas & (FIFO_VACIA | DATOS_SIN_DATOS | DELIMITADOR_SIN_DATOS) != 0;
    e.descriptor_malo = causas & CONFIGURACION_MALA != 0;
    e.fallos_rts = campo(causas, FALLOS_RTS) as u8;
    e.fallos_datos = campo(causas, FALLOS_DATOS) as u8;
}

/// El estado escrito en el último descriptor de una trama (AR9002). `None` si el
/// chip no ha terminado.
pub fn estado_9002(d: &[u32; PALABRAS_TX_9002]) -> Option<Estado> {
    let fin = d[23];
    if fin & HECHO == 0 {
        return None;
    }
    let mut e = Estado { serie: campo(fin, SERIE_FINAL) as u8, secuencia: campo(fin, SECUENCIA) as u16, ..Estado::default() };
    if d[14] & HAY_BLOQUE != 0 {
        e.bloque = Some(u64::from(d[17]) | u64::from(d[18]) << 32);
    }
    estado_comun(&mut e, d[15]);
    e.acusada = d[15] & ACUSADA != 0;
    Some(e)
}

/// Una entrada del anillo de estado de AR9003: la cola y el estado. `None` si
/// está vacía; `Err` si no es de envío.
pub fn estado_9003(d: &[u32; PALABRAS_ESTADO_9003]) -> Option<Result<(u8, Estado), ()>> {
    let fin = d[8];
    if fin & HECHO == 0 {
        return None;
    }
    if campo(d[0], ID_DESC) != ID_ATHEROS || d[0] & ES_TX == 0 {
        return Some(Err(()));
    }
    let mut e = Estado { serie: campo(fin, SERIE_FINAL) as u8, secuencia: campo(fin, SECUENCIA) as u16, ..Estado::default() };
    if d[2] & HAY_BLOQUE != 0 {
        e.bloque = Some(u64::from(d[5]) | u64::from(d[6]) << 32);
    }
    estado_comun(&mut e, d[3]);
    e.acusada = !e.sin_reintentos && !e.filtrada && !e.sin_datos && !e.descriptor_malo;
    Some(Ok((campo(d[0], COLA) as u8, e)))
}

/// Lo que dice el chip de una trama recibida.
#[derive(Clone, Copy, Debug, Default)]
pub struct Recibida {
    /// Bytes en el buffer, con el FCS.
    pub largo: u16,
    /// La trama sigue en el buffer siguiente.
    pub sigue: bool,
    /// 32 bits bajos del reloj al llegar.
    pub tsf: u32,
    /// Sobre el ruido de fondo, en dB; `None` si no es de fiar.
    pub rssi: Option<i8>,
    pub rssi_cadena: [i8; 3],
    /// Lo mismo, en el canal de extensión.
    pub rssi_extension: [i8; 3],
    pub tasa: u8,
    pub ht40: bool,
    pub gi_corto: bool,
    pub bien: bool,
    pub crc_mal: bool,
    pub error_fisico: Option<u8>,
    pub descifrado_mal: bool,
    pub michael_mal: bool,
    /// No había clave para ella.
    pub sin_clave: bool,
    /// La entrada de la caché con que se descifró.
    pub entrada_clave: Option<u8>,
    pub agregada: bool,
    pub quedan_en_agregado: bool,
    /// La antena de recepción que la oyó.
    pub antena: u8,
}

const RX_HECHO: u32 = 0x0000_0001;
const RX_BIEN: u32 = 0x0000_0002;
const RX_CRC: u32 = 0x0000_0004;
const RX_DESCIFRADO: u32 = 0x0000_0008;
const RX_FISICO: u32 = 0x0000_0010;
const RX_MICHAEL: u32 = 0x0000_0020;
const RX_HAY_CLAVE: u32 = 0x0000_0100;
const RX_CLAVE: u32 = 0x0000_fe00;
const RX_CODIGO_FISICO: u32 = 0x0000_ff00;
const RX_QUEDAN: u32 = 0x0001_0000;
const RX_AGREGADA: u32 = 0x0002_0000;
const RX_DELIMITADOR_POSTERIOR: u32 = 0x0004_0000;
const RX_SIN_CLAVE: u32 = 0x8000_0000;
const RX_LARGO: u32 = 0x0000_0fff;
const RX_SIGUE: u32 = 0x0000_1000;
const RX_GI_CORTO: u32 = 0x0000_0001;
const RX_40: u32 = 0x0000_0002;

fn estado_rx(r: &mut Recibida, s: u32) {
    r.bien = s & RX_BIEN != 0;
    if !r.bien {
        if s & RX_FISICO != 0 {
            r.error_fisico = Some(campo(s, RX_CODIGO_FISICO) as u8);
        } else if s & RX_CRC != 0 {
            r.crc_mal = true;
        } else if s & RX_DESCIFRADO != 0 {
            r.descifrado_mal = true;
        } else if s & RX_MICHAEL != 0 {
            r.michael_mal = true;
        }
    }
    if s & RX_HAY_CLAVE != 0 {
        r.entrada_clave = Some(campo(s, RX_CLAVE) as u8);
    }
    r.quedan_en_agregado = s & RX_QUEDAN != 0;
    r.agregada = s & RX_AGREGADA != 0;
    r.sin_clave = s & RX_SIN_CLAVE != 0;
    // Con el delimitador siguiente roto los RSSI no valen.
    if s & RX_DELIMITADOR_POSTERIOR != 0 {
        r.rssi = None;
    }
}

fn octetos_rssi(v: u32) -> [i8; 3] {
    let b = v.to_le_bytes();
    [b[0] as i8, b[1] as i8, b[2] as i8]
}

/// El estado de un descriptor de recepción de AR9002. `None` si sigue vacío.
pub fn recibida_9002(d: &[u32; PALABRAS_RX_9002]) -> Option<Recibida> {
    let fin = d[12];
    if fin & RX_HECHO == 0 {
        return None;
    }
    let mut r = Recibida {
        largo: (d[5] & RX_LARGO) as u16,
        sigue: d[5] & RX_SIGUE != 0,
        tsf: d[6],
        rssi: Some((d[8] >> 24) as u8 as i8),
        rssi_cadena: octetos_rssi(d[4]),
        rssi_extension: octetos_rssi(d[8]),
        tasa: (d[4] >> 24) as u8,
        gi_corto: d[7] & RX_GI_CORTO != 0,
        ht40: d[7] & RX_40 != 0,
        antena: (d[7] >> 8 & 0x7) as u8,
        ..Recibida::default()
    };
    estado_rx(&mut r, fin);
    Some(r)
}

/// El estado con que AR9003 encabeza el buffer de una trama. `None` si el chip
/// aún no lo escribió.
pub fn recibida_9003(d: &[u32; PALABRAS_RX_9003]) -> Option<Recibida> {
    let fin = d[11];
    if fin & RX_HECHO == 0 || campo(d[0], ID_DESC) != ID_ATHEROS || d[0] & (ES_TX | ES_CONTROL) != 0 {
        return None;
    }
    let mut r = Recibida {
        largo: (d[2] & RX_LARGO) as u16,
        sigue: d[2] & RX_SIGUE != 0,
        tsf: d[3],
        rssi: Some((d[5] >> 24) as u8 as i8),
        rssi_cadena: octetos_rssi(d[1]),
        rssi_extension: octetos_rssi(d[5]),
        tasa: (d[1] >> 24) as u8,
        gi_corto: d[4] & RX_GI_CORTO != 0,
        ht40: d[4] & RX_40 != 0,
        antena: (d[4] >> 8 & 0x7) as u8,
        ..Recibida::default()
    };
    estado_rx(&mut r, fin);
    Some(r)
}

/// Los dos campos de control de un descriptor de recepción de AR9002: la lista
/// sigue en `siguiente` y el buffer tiene `largo` bytes.
pub fn para_recibir_9002(siguiente: u32, buffer: u32, largo: u16) -> [u32; PALABRAS_RX_9002] {
    let mut d = [0u32; PALABRAS_RX_9002];
    d[0] = siguiente;
    d[1] = buffer;
    // Pedir interrupción y el tamaño.
    d[3] = 0x0000_2000 | u32::from(largo) & RX_LARGO;
    d
}

/// La velocidad de una trama recibida.
pub fn tasa_de(r: &Recibida) -> Option<Tasa> {
    tasas::de_codigo(r.tasa, r.ht40, r.gi_corto)
}

/// Microsegundos en el aire de `largo` bytes con el código `tasa`, como los
/// quiere el descriptor.
pub fn duracion(tasa: u8, largo: usize, ht40: bool, gi_corto: bool) -> u32 {
    let Some(t) = tasas::de_codigo(tasa, ht40, gi_corto) else { return 0 };
    match t {
        Tasa::Legado { x100k, preambulo_corto } if tasas::es_cck(x100k) => {
            let preambulo: u32 = if preambulo_corto { (144 + 48) / 2 } else { 144 + 48 };
            let bits = (largo.min(1 << 20) as u32) * 8;
            10 + preambulo + bits * 10 / u32::from(x100k.max(10))
        }
        Tasa::Legado { x100k, .. } => {
            let por_simbolo = (u32::from(x100k) * 4 / 10).max(1);
            16 + 20 + 4 * ((largo.min(1 << 20) as u32) * 8 + 22).div_ceil(por_simbolo)
        }
        Tasa::Ht { mcs, ancho, gi_corto } => {
            let (bps, flujos) = tasas::ht(mcs, if ht40 { Ancho::M40 } else { ancho });
            let simbolos = ((largo.min(1 << 20) as u32) * 8 + 22).div_ceil(bps.max(1));
            let datos = if gi_corto { (simbolos * 18 + 4) / 5 } else { simbolos * 4 };
            32 + 4 * flujos + datos
        }
        _ => 0,
    }
}
