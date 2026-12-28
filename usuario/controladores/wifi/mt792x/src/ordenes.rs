//! Los cuerpos de las órdenes al MCU (formato connac2). Solo arman bytes.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, CanalPermitido, Edca, limite};
use mediatek_wifi::bytes::Escritor;

/// Identificadores de las órdenes.
pub mod id {
    pub const EXT_CANAL: u8 = 0x08;
    pub const EXT_EFUSE_BUFFER: u8 = 0x21;
    pub const EXT_PROTECCION: u8 = 0x3e;
    pub const EXT_MAC: u8 = 0x46;
    pub const EXT_RUTA_RX: u8 = 0x4e;
    pub const UNI_APARATO: u16 = 0x01;
    pub const UNI_BSS: u16 = 0x02;
    pub const UNI_ESTACION: u16 = 0x03;
    pub const UNI_FISGON: u16 = 0x24;
    pub const UNI_PERMANECER: u16 = 0x27;
    pub const CE_BUSCAR: u8 = 0x03;
    pub const CE_FILTRO: u8 = 0x0a;
    pub const CE_CANALES: u8 = 0x0f;
    pub const CE_CONECTADO: u8 = 0x16;
    pub const CE_SIN_CONEXION: u8 = 0x17;
    pub const CE_CANCELAR_BUSQUEDA: u8 = 0x1b;
    pub const CE_EDCA: u8 = 0x1d;
    pub const CE_CAPACIDADES: u8 = 0x8a;
    pub const CE_TABLA_DEL_PAIS: u8 = 0x5c;
    pub const CE_POTENCIA_POR_TASA: u8 = 0x5d;
}

/// Tipos de conexión (`conn_type`).
pub const CONEXION_DE_ESTACION: u32 = 1 << 0 | 1 << 16;
pub const CONEXION_DE_PUNTO: u32 = 1 << 1 | 1 << 16;

/// El código de ancho del MCU.
pub fn ancho_mcu(a: Ancho) -> u8 {
    match a {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M160 => 3,
        Ancho::M80Mas80 => 6,
        Ancho::M320 => 7,
    }
}

/// El centro (en número de canal) de todo el ancho y el del segundo trozo.
pub fn centros(c: &Canal) -> (u8, u8) {
    let numero = |mhz: u16| controlador::familias::wifi::numero_de(mhz).unwrap_or(0);
    // El centro de un canal ancho no es el de uno de 20: se cuenta desde la base.
    let de_centro = |mhz: u16| match c.banda {
        Banda::G2 => numero(mhz),
        Banda::G5 => (mhz.saturating_sub(5000) / 5) as u8,
        Banda::G6 => (mhz.saturating_sub(5950) / 5) as u8,
    };
    let segundo = if c.centro2 != 0 { de_centro(c.centro2) } else { 0 };
    let primero = if c.banda == Banda::G2 {
        // En 2,4 GHz el 40 queda dos canales al lado del primario.
        let p = c.numero();
        match c.ancho {
            Ancho::M40 if c.secundario_arriba() => p.saturating_add(2),
            Ancho::M40 => p.saturating_sub(2),
            _ => p,
        }
    } else {
        de_centro(c.centro)
    };
    (primero, segundo)
}

/// Dónde queda el secundario respecto del primario: 0, 1 arriba o 3 abajo.
pub fn lado(c: &Canal) -> u8 {
    let (centro, _) = centros(c);
    match c.numero().cmp(&centro) {
        core::cmp::Ordering::Less => 1,
        core::cmp::Ordering::Greater => 3,
        core::cmp::Ordering::Equal => 0,
    }
}

/// La banda como la numera la configuración del canal (2,4, 5 y 6 GHz).
fn banda_rlm(b: Banda) -> u8 {
    match b {
        Banda::G2 => 0,
        Banda::G5 => 1,
        Banda::G6 => 3,
    }
}

/// La banda como la numeran la búsqueda, la permanencia y el monitor.
pub fn banda_radio(b: Banda) -> u8 {
    match b {
        Banda::G2 => 1,
        Banda::G5 => 2,
        Banda::G6 => 3,
    }
}

// --- Interfaz propia (DEV_INFO y BSS_INFO) ------------------------------------

pub fn aparato(omac: u8, activo: bool, mac: &[u8; 6]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(omac).u8(0).le16(0);
    e.tlv(0, |e| {
        e.u8(u8::from(activo)).u8(0).bytes(mac);
    });
    e.fin()
}

/// Lo que describe un BSS en su TLV básico.
#[derive(Clone, Copy, Default)]
pub struct Bss {
    pub indice: u8,
    pub activo: bool,
    pub conexion: u32,
    /// 0 conectado, 1 sin conexión.
    pub estado: u8,
    pub bssid: [u8; 6],
    /// La fila de la tabla con la que salen las de grupo y la de la estación.
    pub fila: u16,
    pub intervalo: u16,
    pub dtim: u8,
    pub modos: u8,
    pub tipos_phy: u16,
    pub modo_6ghz: u8,
    /// `Some`: agrega el TLV de calidad de servicio.
    pub qos: Option<bool>,
}

pub fn bss(b: &Bss) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(b.indice).ceros(3);
    e.tlv(0, |e| {
        // El índice del BSS es también el de la MAC propia y el del conjunto WMM.
        e.u8(u8::from(b.activo)).u8(b.indice).u8(b.indice).u8(0);
        e.le32(b.conexion).u8(b.estado).u8(b.indice % 4).bytes(&b.bssid);
        e.le16(b.fila).le16(b.intervalo).u8(b.dtim).u8(b.modos);
        e.le16(b.fila).le16(b.tipos_phy).u8(b.modo_6ghz).u8(0);
    });
    if let Some(q) = b.qos {
        e.tlv(15, |e| {
            e.u8(u8::from(q)).ceros(3);
        });
    }
    e.fin()
}

/// Los parámetros HE del BSS y su color.
pub fn bss_he(indice: u8, mapa: u16, ancho160: bool, color: u8, rts: u16) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(5, |e| {
        let rts = if rts == 0 { 1023 } else { rts };
        e.le16(rts).u8(4).u8(0);
        e.le16(mapa).le16(if ancho160 { mapa } else { 0 }).le16(0).ceros(2);
    });
    e.tlv(4, |e| {
        e.u8(u8::from(color != 0)).u8(color).ceros(2);
    });
    e.fin()
}

/// El canal en que trabaja un BSS.
pub fn bss_canal(indice: u8, c: &Canal, flujos: u8) -> Vec<u8> {
    let (centro, centro2) = centros(c);
    let ancho = ancho_mcu(c.ancho);
    let mascara = (1u8 << flujos.min(7)).wrapping_sub(1);
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(2, |e| {
        e.u8(c.numero()).u8(centro).u8(centro2).u8(ancho).u8(flujos).u8(mascara).u8(1);
        e.u8(if ancho == 0 { 0 } else { 4 }).u8(lado(c)).u8(banda_rlm(c.banda)).ceros(2);
    });
    e.fin()
}

/// El ahorro de energía del BSS de estación (lo lleva el firmware).
pub fn bss_ahorro(indice: u8, activo: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(21, |e| {
        e.u8(if activo { 2 } else { 0 }).ceros(3);
    });
    e.fin()
}

/// La baliza que manda el firmware: descriptor y trama, hasta 512 bytes.
pub fn bss_baliza(indice: u8, paquete: &[u8], tim: u16) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(7, |e| {
        let largo = paquete.len().min(512) as u16;
        e.le16(tim).le16(0).le16(0).u8(1).u8(0).le16(largo).fijo(paquete, 512);
    });
    e.fin()
}

pub fn conectado(indice: u8, dtim: u8, aid: u16, intervalo: u16) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).u8(dtim).le16(aid).le16(intervalo).le16(0).ceros(4);
    e.fin()
}

pub fn sin_conexion(indice: u8) -> Vec<u8> {
    alloc::vec![indice, 0, 0, 0]
}

/// Los parámetros EDCA de las cuatro categorías, por `Acceso`.
pub fn edca(indice: u8, qos: bool, e4: &[Edca; 4]) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    // El lugar de cada categoría en la orden: vídeo, voz, normal y fondo.
    for acceso in [2usize, 3, 1, 0] {
        let p = e4[acceso];
        e.le16(p.cw_min).le16(p.cw_max).le16(p.txop).le16(u16::from(p.aifsn));
        e.u8(0).u8(u8::from(p.admision));
    }
    e.u8(indice).u8(u8::from(qos)).u8(indice % 4).u8(0);
    e.fin()
}

// --- Estaciones (STA_REC) -----------------------------------------------------

/// Arma un `STA_REC`: la cabecera y los TLV, llevando la cuenta.
pub struct Ficha {
    e: Escritor,
    n: u16,
}

impl Ficha {
    /// `muar`: la MAC propia, o 0xe para la fila de la propia interfaz.
    pub fn nueva(bss: u8, fila: u16, muar: u8) -> Ficha {
        let mut e = Escritor::nuevo();
        e.u8(bss).u8(fila as u8).le16(0).u8(1).u8(muar).u8((fila >> 8) as u8).u8(0);
        Ficha { e, n: 0 }
    }

    pub fn tlv(&mut self, etiqueta: u16, f: impl FnOnce(&mut Escritor)) {
        self.e.tlv(etiqueta, f);
        self.n = self.n.saturating_add(1);
    }

    /// El TLV de la tabla (`WTBL`), con los suyos dentro. `operacion`: 1 borrar
    /// y poner, 2 cambiar.
    pub fn tabla(&mut self, fila: u16, operacion: u8, f: impl FnOnce(&mut Ficha)) {
        let mut dentro = Ficha { e: Escritor::nuevo(), n: 0 };
        dentro.e.u8(fila as u8).u8(operacion).le16(0).u8((fila >> 8) as u8).ceros(3);
        f(&mut dentro);
        let cuerpo = dentro.fin();
        self.tlv(13, |e| {
            e.bytes(&cuerpo);
        });
    }

    pub fn fin(mut self) -> Vec<u8> {
        self.e.fijar_le16(2, self.n);
        self.e.fin()
    }
}

/// Una clave como la quiere el MCU. `cifrado` es su código.
pub struct ClaveMcu<'a> {
    pub cifrado: u8,
    pub indice: u8,
    pub clave: &'a [u8],
}

pub fn clave(f: &mut Ficha, poner: Option<&ClaveMcu<'_>>) {
    f.tlv(17, |e| match poner {
        Some(c) => {
            e.u8(0).u8(1).ceros(2);
            e.u8(c.cifrado).u8(36).u8(c.indice).u8(c.clave.len().min(32) as u8).fijo(c.clave, 32);
        }
        None => {
            e.u8(1).u8(0).ceros(2);
        }
    });
}

// --- Búsqueda y permanencia ---------------------------------------------------

pub struct Busqueda<'a> {
    pub secuencia: u8,
    pub bss: u8,
    pub nombres: &'a [Vec<u8>],
    /// Frecuencias, a lo sumo 64.
    pub canales: &'a [u16],
    pub ies: &'a [u8],
    pub bssid: [u8; 6],
    /// Con la que preguntar si no es la propia.
    pub mac_al_azar: Option<[u8; 6]>,
}

fn canal_de_lista(e: &mut Escritor, mhz: u16) {
    let banda = Banda::de_mhz(mhz).map(banda_radio).unwrap_or(1);
    e.u8(banda).u8(controlador::familias::wifi::numero_de(mhz).unwrap_or(0));
}

pub fn buscar(b: &Busqueda<'_>) -> Vec<u8> {
    let con_nombre: Vec<&Vec<u8>> = b.nombres.iter().filter(|n| !n.is_empty() && n.len() <= 32).take(4).collect();
    let comodin = b.nombres.iter().any(Vec::is_empty);
    let activa = !b.nombres.is_empty();
    let (primeros, resto) = b.canales.split_at(b.canales.len().min(32));
    let resto = &resto[..resto.len().min(32)];
    let mut e = Escritor::nuevo();
    e.u8(b.secuencia).u8(b.bss).u8(u8::from(activa));
    e.u8(if con_nombre.is_empty() { 1 } else { 1 << 2 });
    e.u8(con_nombre.len() as u8).u8(if activa { 2 } else { 0 });
    // Repartida entre las dos cadenas; y con la MAC al azar si se pide.
    e.u8(1 << 5 | u8::from(b.mac_al_azar.is_some())).u8(1);
    for i in 0..4 {
        let n: &[u8] = con_nombre.get(i).map(|n| n.as_slice()).unwrap_or(&[]);
        e.le32(n.len() as u32).fijo(n, 32);
    }
    // Tiempos en cero: los del firmware.
    e.le16(0).le16(0).le16(0);
    e.u8(4).u8(primeros.len() as u8);
    for i in 0..32 {
        match primeros.get(i) {
            Some(m) => canal_de_lista(&mut e, *m),
            None => {
                e.ceros(2);
            }
        }
    }
    let ies = &b.ies[..b.ies.len().min(600)];
    e.le16(ies.len() as u16).fijo(ies, 600);
    e.u8(resto.len() as u8).u8(0).le16(0);
    for i in 0..32 {
        match resto.get(i) {
            Some(m) => canal_de_lista(&mut e, *m),
            None => {
                e.ceros(2);
            }
        }
    }
    e.ceros(6 * 36);
    e.bytes(&b.bssid).bytes(&b.mac_al_azar.unwrap_or([0; 6])).ceros(63);
    // Solo los nombres dados, salvo que se pregunte también por todas.
    e.u8(u8::from(!con_nombre.is_empty() && !comodin));
    e.fin()
}

pub fn cancelar_busqueda(secuencia: u8) -> Vec<u8> {
    alloc::vec![secuencia, 0, 0, 0]
}

/// Pide quedarse en un canal `ms` milisegundos para unirse a una red.
pub fn permanecer(bss: u8, ficha: u8, c: &Canal, ms: u32) -> Vec<u8> {
    let (centro, centro2) = centros(c);
    let ancho = ancho_mcu(c.ancho);
    let secundario = if c.ancho.mhz() >= 40 { if c.secundario_arriba() { 1 } else { 3 } } else { 0 };
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(0, |e| {
        e.u8(bss).u8(ficha).u8(c.numero()).u8(secundario).u8(banda_radio(c.banda));
        e.u8(ancho).u8(centro).u8(centro2).u8(ancho).u8(centro).u8(centro2);
        // Motivo: unirse.
        e.u8(0).le32(ms).u8(0xff).ceros(3);
    });
    e.fin()
}

pub fn dejar_de_permanecer(bss: u8, ficha: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(1, |e| {
        e.u8(bss).u8(ficha).u8(0xff).ceros(5);
    });
    e.fin()
}

// --- Radio --------------------------------------------------------------------

pub fn mac(encender: bool) -> Vec<u8> {
    alloc::vec![u8::from(encender), 0, 0, 0]
}

pub fn umbral_rts(largo: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(1).u8(0).ceros(2).le32(largo).le32(2);
    e.fin()
}

/// Canal y cadenas de la radio. Con `numero_de_rx`, las de recepción van
/// contadas; si no, como máscara. `fuera`: es una visita corta.
pub fn canal_de_radio(c: &Canal, flujos: u8, numero_de_rx: bool, fuera: bool) -> Vec<u8> {
    let (centro, centro2) = centros(c);
    let mascara = (1u8 << flujos.min(7)).wrapping_sub(1);
    let rx = if numero_de_rx { flujos } else { mascara };
    let mut e = Escritor::nuevo();
    e.u8(c.numero()).u8(centro).u8(ancho_mcu(c.ancho)).u8(flujos).u8(rx);
    e.u8(if fuera { 9 } else { 0 }).u8(0).u8(if c.ancho == Ancho::M80Mas80 { centro2 } else { 0 });
    e.le16(0).u8(match c.banda {
        Banda::G2 => 0,
        Banda::G5 => 1,
        Banda::G6 => 2,
    });
    e.u8(0).le32(0).ceros(3).ceros(57);
    e.fin()
}

/// La lista de canales que permite la regla del país.
pub fn canales_permitidos(pais: [u8; 2], canales: &[CanalPermitido]) -> Vec<u8> {
    let de = |banda: Banda| -> Vec<&CanalPermitido> {
        canales.iter().filter(|c| Banda::de_mhz(c.mhz) == Some(banda) && c.limites & limite::APAGADO == 0).collect()
    };
    let bandas = [de(Banda::G2), de(Banda::G5), de(Banda::G6)];
    let mut e = Escritor::nuevo();
    e.bytes(&pais).ceros(2);
    // Anchos admitidos: 20 y 40 en 2,4 GHz; hasta 160 en las otras.
    e.u8(0).u8(3).u8(3).u8(0);
    for b in &bandas {
        e.u8(b.len().min(255) as u8);
    }
    e.u8(0);
    // Sus bits de `ieee80211_channel_flags`.
    let marcas = [
        (limite::SOLO_ESCUCHAR, 1u32 << 1),
        (limite::RADAR, 1 << 3),
        (limite::SIN_40_ARRIBA, 1 << 4),
        (limite::SIN_40_ABAJO, 1 << 5),
        (limite::SIN_80, 1 << 7),
        (limite::SIN_160, 1 << 8),
        (limite::SOLO_INTERIORES, 1 << 9),
        (limite::SIN_HE, 1 << 13),
    ];
    for b in &bandas {
        for c in b.iter().take(255) {
            let mut f = 0u32;
            for (limite, bit) in marcas {
                if c.limites & limite != 0 {
                    f |= bit;
                }
            }
            e.le16(u16::from(controlador::familias::wifi::numero_de(c.mhz).unwrap_or(0))).le16(0).le32(f);
        }
    }
    e.fin()
}

/// El filtro de recepción por marcas del firmware.
pub fn filtro(marcas: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4).u8(1).ceros(3).le32(marcas).le32(0).u8(0).ceros(51);
    e.fin()
}

pub fn fisgon(activar: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(0, |e| {
        e.u8(u8::from(activar)).ceros(3);
    });
    e.fin()
}

pub fn fisgon_en(c: &Canal, sin_malas: bool) -> Vec<u8> {
    let (centro, centro2) = centros(c);
    let ancho = match c.ancho {
        Ancho::M20SinHt | Ancho::M20 | Ancho::M40 => 0,
        Ancho::M80 => 1,
        Ancho::M160 => 2,
        Ancho::M80Mas80 => 3,
        Ancho::M320 => 6,
    };
    let mut e = Escritor::nuevo();
    e.ceros(4);
    e.tlv(1, |e| {
        e.le16(0).u8(banda_radio(c.banda)).u8(ancho).u8(c.numero()).u8(lado(c));
        e.u8(centro).u8(centro2).u8(u8::from(sin_malas)).ceros(3);
    });
    e.fin()
}

/// Que el firmware siga las balizas del punto (para dormir entre ellas).
pub fn bss_balizas(indice: u8, intervalo: u16, dtim: u8) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.u8(indice).ceros(3);
    e.tlv(22, |e| {
        e.le16(intervalo).u8(dtim).u8(0);
    });
    e.fin()
}
