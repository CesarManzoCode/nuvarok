//! Lo que `ath9k` y `ath9k-htc` presentan igual al servicio: capacidades,
//! claves, filtro y potencia.

use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Banda, CabeceraClave, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Clave, Combinacion, Filtro, Formato,
    Modo, Region, Reparto, Trama, UsoClave, recibida, sabe,
};
use controlador::{Causa, Fallo};

use super::desc::{self, Recibida};
use super::{Ath9, ModoMac, mac};
use crate::claves::{self, tipo};
use crate::trama as ieee;

const CANALES_2G: [u16; 14] =
    [2412, 2417, 2422, 2427, 2432, 2437, 2442, 2447, 2452, 2457, 2462, 2467, 2472, 2484];
const CANALES_5G: [u16; 25] = [
    5180, 5200, 5220, 5240, 5260, 5280, 5300, 5320, 5500, 5520, 5540, 5560, 5580, 5600, 5620, 5640, 5660, 5680, 5700,
    5720, 5745, 5765, 5785, 5805, 5825,
];

/// Lo que dice el elemento `HT Capabilities` de este chip.
fn ht(ah: &Ath9) -> [u8; 26] {
    let v = &ah.v;
    let maximo = if v.es_9271() || v.es_9485() || v.es_9565() {
        1
    } else if v.es_9462() || !v.es_9003() {
        2
    } else {
        3
    };
    let flujos_tx = ah.caps.flujos_tx().min(maximo);
    let flujos_rx = ah.caps.flujos_rx().min(maximo);
    // 40 MHz, sin ahorro de antenas, GI corto en 40 y CCK en 40.
    let mut cap: u16 = 0x0002 | 0x000c | 0x0040 | 0x1000;
    if ah.caps.ldpc {
        cap |= 0x0001;
    }
    if ah.caps.gi_corto_20 {
        cap |= 0x0020;
    }
    if v.desde_9280() {
        if maximo >= 2 {
            cap |= 0x0080;
        }
        cap |= 1 << 8;
    }
    let mut e = [0u8; 26];
    e[..2].copy_from_slice(&cap.to_le_bytes());
    // A-MPDU de 64 KiB con 8 us entre subtramas.
    e[2] = 3 | 6 << 2;
    for i in 0..usize::from(flujos_rx) {
        e[3 + i] = 0xff;
    }
    // Conjunto de MCS de envío.
    let mut envio = 1u8;
    if flujos_tx != flujos_rx {
        envio |= 2 | (flujos_tx.saturating_sub(1)) << 2;
    }
    e[3 + 12] = envio;
    e
}

/// Las capacidades como estación o punto de acceso con el equipo llevando las
/// tramas. El que mueve las tramas completa `descarga`, `intentos_tasa` y las
/// ventanas.
pub fn capacidades(ah: &Ath9) -> Capacidades {
    let elemento = ah.caps.ht.then(|| ht(ah));
    let banda = |b: Banda, canales: &[u16], tasas: u16| CapacidadesBanda {
        banda: b,
        canales: canales.iter().map(|&mhz| CanalChip { mhz, potencia_max: 30, limites: 0 }).collect(),
        tasas,
        ht: elemento,
        vht: None,
        he: None,
        he_6ghz: None,
        eht: None,
    };
    let mut bandas = Vec::new();
    if ah.caps.g2 {
        bandas.push(banda(Banda::G2, &CANALES_2G, 0x0fff));
    }
    if ah.caps.g5 {
        bandas.push(banda(Banda::G5, &CANALES_5G, 0x0ff0));
    }
    let pais = crate::regulacion::pais(ah.eep.datos().dominio);
    Capacidades {
        reparto: Reparto::Equipo,
        sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR | sabe::FUERA_DE_CANAL | sabe::CAMBIO_CANAL,
        bandas,
        cifrados: vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
        combinaciones: vec![
            Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
            Combinacion { estaciones: 1, puntos: 1, total: 2, canales: 1 },
        ],
        antenas_tx: ah.caps.tx,
        antenas_rx: ah.caps.rx,
        mtu_maximo: 2304,
        max_estaciones: 64,
        pais: (pais != *b"00").then_some(pais),
        ..Capacidades::default()
    }
}

/// Una clave puesta, para poder quitarla y volver a escribirla tras un reinicio.
struct Puesta {
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
    entrada: usize,
    cifrado: u32,
    clave: Vec<u8>,
    mac: Option<[u8; 6]>,
    mic_rx: [u8; 8],
    mic_tx: [u8; 8],
}

/// Lo que el controlador sabe de una trama además de lo que anotó el chip.
pub struct Oido {
    pub mhz: u16,
    /// Ruido de fondo, en dBm.
    pub ruido: i8,
    pub tsf: u64,
    pub interfaz: Option<u8>,
    pub estacion: Option<u16>,
    pub buscando: bool,
    pub ampdu: u32,
    /// El chip descifra también las de gestión protegidas (AR9280 en adelante).
    pub gestion_descifrada: bool,
}

/// La trama que se entrega al servicio. `d` llega como la dejó el chip: con el
/// FCS y, si la cabecera no es múltiplo de 4, rellena.
pub fn trama(mut d: Vec<u8>, r: &Recibida, o: &Oido, llaves: &Llaves) -> Option<Trama> {
    if d.len() < 14 {
        return None;
    }
    d.truncate(d.len() - 4);
    ieee::desacolchar(&mut d);
    let cabecera = ieee::largo_cabecera(&d)?;
    let tipo = ieee::tipo(&d);
    let protegida = d.get(1).is_some_and(|b| b & 0x40 != 0);
    let fragmento = d.get(1).is_some_and(|b| b & 0x04 != 0) || d.get(22).is_some_and(|b| b & 0x0f != 0);
    let grupo = d.get(4).is_some_and(|b| b & 1 != 0);
    let mut duenio = r.entrada_clave.filter(|_| !r.sin_clave).and_then(|e| llaves.duenio(e));
    let mut marcas = 0;
    // Antes de AR9280 las de gestión protegidas llegan sin descifrar.
    if protegida && !r.descifrado_mal && !r.sin_clave && !(tipo == ieee::TIPO_GESTION && !o.gestion_descifrada) {
        // Las de grupo pueden venir sin entrada: vale el índice que traen.
        if duenio.is_none()
            && grupo
            && let (Some(octeto), Some(i)) = (d.get(cabecera + 3), o.interfaz)
            && let Some((entrada, _)) = llaves.para_enviar(i, None, octeto >> 6, false)
        {
            duenio = llaves.duenio(entrada);
        }
        if let Some(q) = duenio {
            marcas |= recibida::DESCIFRADA;
            let tkip = llaves
                .para_enviar(q.interfaz, q.estacion, q.indice, q.estacion.is_some())
                .is_some_and(|k| k.1 == Cifrado::Tkip);
            // En TKIP el chip comprueba y quita el MIC de Michael.
            if tkip && tipo == ieee::TIPO_DATOS && !fragmento && !r.michael_mal {
                marcas |= recibida::MICHAEL_BIEN;
            }
        }
    }
    if r.michael_mal {
        marcas |= recibida::MICHAEL_MAL;
    }
    if r.crc_mal {
        marcas |= recibida::FCS_MAL;
    }
    if r.agregada {
        marcas |= recibida::EN_AMPDU;
    }
    if o.buscando {
        marcas |= recibida::EN_BUSQUEDA;
    }
    let senal = r.rssi.map_or(0, |s| s.saturating_add(o.ruido));
    let mut senal_antena = [0i8; 4];
    for (s, c) in senal_antena.iter_mut().zip(r.rssi_cadena) {
        // -128: esa cadena no midió.
        if c != i8::MIN && r.rssi.is_some() {
            *s = c.saturating_add(o.ruido);
        }
    }
    Some(Trama {
        datos: d,
        formato: Formato::Dot11,
        interfaz: o.interfaz,
        enlace: None,
        estacion: o.estacion,
        mhz: o.mhz,
        senal,
        senal_antena,
        ruido: o.ruido,
        tasa: desc::tasa_de(r),
        marcas,
        pn: None,
        indice_clave: duenio.map(|q| q.indice),
        tid: None,
        tsf: o.tsf,
        ampdu: if r.agregada { o.ampdu } else { 0 },
    })
}

#[derive(Default)]
pub struct Llaves {
    cache: claves::Cache,
    puestas: Vec<Puesta>,
}

/// De quién es una entrada de la caché.
#[derive(Clone, Copy)]
pub struct Duenio {
    pub interfaz: u8,
    pub estacion: Option<u16>,
    pub indice: u8,
}

fn trozo8(d: &[u8], desde: usize) -> [u8; 8] {
    d.get(desde..desde + 8).and_then(|t| t.try_into().ok()).unwrap_or([0; 8])
}

impl Llaves {
    /// Deja vacía toda la caché (al encender: trae basura).
    pub fn vaciar(&mut self, ah: &mut Ath9) {
        for n in 0..claves::ENTRADAS {
            claves::borrar(&mut ah.r, n);
        }
        self.cache = claves::Cache::default();
        self.puestas.clear();
    }

    /// Borra la caché del chip sin olvidar las claves puestas (al volver de
    /// suspender, antes de reponerlas).
    pub fn limpiar(&mut self, ah: &mut Ath9) {
        for n in 0..claves::ENTRADAS {
            claves::borrar(&mut ah.r, n);
        }
    }

    /// Las claves no sobreviven a todos los reinicios: se escriben otra vez.
    pub fn reponer(&mut self, ah: &mut Ath9) {
        for p in &self.puestas {
            claves::escribir(&mut ah.r, p.entrada, p.cifrado, &p.clave, p.mac, &p.mic_rx, &p.mic_tx, true);
        }
    }

    /// `modo` y `propia` son los de la interfaz; `otra`, la dirección de la
    /// estación si la clave es de pareja.
    pub fn poner(
        &mut self,
        ah: &mut Ath9,
        c: &Clave,
        modo: Modo,
        propia: [u8; 6],
        otra: Option<[u8; 6]>,
    ) -> Result<UsoClave, Fallo> {
        let cifrado = match c.cifrado {
            Cifrado::Wep40 => tipo::WEP40,
            Cifrado::Wep104 => tipo::WEP104,
            Cifrado::Tkip => tipo::TKIP,
            Cifrado::Ccmp128 => tipo::CCM,
            _ => return Err(Fallo::no_soportado("ese cifrado en el chip")),
        };
        let esperado = c.cifrado.largo_clave();
        if c.clave.len() < esperado || c.indice > 3 {
            return Err(Fallo::nuevo(Causa::Argumento, "la clave no tiene el largo o el índice que dice"));
        }
        let tkip = cifrado == tipo::TKIP;
        let punto = modo == Modo::PuntoAcceso;
        self.quitar(ah, c.interfaz, c.estacion, c.indice);
        let (entrada, mac) = match c.estacion {
            // De grupo como estación: la entrada es su índice.
            None if !punto => (usize::from(c.indice), None),
            None => {
                let mut grupo = propia;
                grupo[0] |= 1;
                (self.reservar(tkip)?, Some(grupo))
            }
            Some(_) => {
                let otra = otra.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave es de una estación desconocida"))?;
                if c.indice != 0 && !punto {
                    (usize::from(c.indice), Some(otra))
                } else {
                    (self.reservar(tkip)?, Some(otra))
                }
            }
        };
        self.cache.ocupar(entrada);
        // En TKIP: la temporal, la MIC del autenticador y la del suplicante.
        let (autenticador, suplicante) = (trozo8(&c.clave, 16), trozo8(&c.clave, 24));
        let (mic_rx, mic_tx) = match (punto, c.estacion) {
            (true, Some(_)) => (suplicante, autenticador),
            (true, None) => (autenticador, autenticador),
            (false, Some(_)) => (autenticador, suplicante),
            (false, None) => (autenticador, autenticador),
        };
        let clave = c.clave[..esperado.min(16)].to_vec();
        claves::escribir(&mut ah.r, entrada, cifrado, &clave, mac, &mic_rx, &mic_tx, true);
        self.puestas.push(Puesta {
            interfaz: c.interfaz,
            estacion: c.estacion,
            indice: c.indice,
            entrada,
            cifrado,
            clave,
            mac,
            mic_rx,
            mic_tx,
        });
        ah.r.comprobar()?;
        // El número de paquete y la cabecera los pone el equipo; el chip cifra y
        // agrega el ICV o el MIC. Michael también lo calcula el equipo.
        Ok(UsoClave { cabecera: CabeceraClave::Equipo, hueco_final: false, michael_equipo: tkip, gestion_equipo: true })
    }

    fn reservar(&mut self, tkip: bool) -> Result<usize, Fallo> {
        self.cache.reservar(tkip).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "la caché de claves del chip está llena"))
    }

    pub fn quitar(&mut self, ah: &mut Ath9, interfaz: u8, estacion: Option<u16>, indice: u8) {
        self.quitar_si(ah, |p| p.interfaz == interfaz && p.estacion == estacion && p.indice == indice);
    }

    pub fn quitar_de_estacion(&mut self, ah: &mut Ath9, estacion: u16) {
        self.quitar_si(ah, |p| p.estacion == Some(estacion));
    }

    pub fn quitar_de_interfaz(&mut self, ah: &mut Ath9, interfaz: u8) {
        self.quitar_si(ah, |p| p.interfaz == interfaz);
    }

    fn quitar_si(&mut self, ah: &mut Ath9, cual: impl Fn(&Puesta) -> bool) {
        let mut i = 0;
        while i < self.puestas.len() {
            if !cual(&self.puestas[i]) {
                i += 1;
                continue;
            }
            let p = self.puestas.remove(i);
            claves::borrar(&mut ah.r, p.entrada);
            self.cache.liberar(p.entrada, p.cifrado == tipo::TKIP);
        }
    }

    /// La entrada con que se cifra un envío y su tipo.
    pub fn para_enviar(&self, interfaz: u8, estacion: Option<u16>, indice: u8, de_pareja: bool) -> Option<(u8, Cifrado)> {
        let estacion = if de_pareja { estacion } else { None };
        let p = self.puestas.iter().find(|p| p.interfaz == interfaz && p.estacion == estacion && p.indice == indice)?;
        let cifrado = match p.cifrado {
            tipo::WEP40 => Cifrado::Wep40,
            tipo::WEP104 => Cifrado::Wep104,
            tipo::TKIP => Cifrado::Tkip,
            _ => Cifrado::Ccmp128,
        };
        Some((p.entrada as u8, cifrado))
    }

    /// De quién es la entrada con que el chip descifró una trama.
    pub fn duenio(&self, entrada: u8) -> Option<Duenio> {
        self.puestas
            .iter()
            .find(|p| p.entrada == usize::from(entrada))
            .map(|p| Duenio { interfaz: p.interfaz, estacion: p.estacion, indice: p.indice })
    }
}

/// Lo que se pide al filtro del MAC.
pub struct Pedido<'a> {
    pub filtro: &'a Filtro,
    pub modo: ModoMac,
    /// Hay más de una interfaz.
    pub varias: bool,
    /// Buscando redes: entran las balizas ajenas.
    pub buscando: bool,
    pub radar: bool,
    pub ht: bool,
}

/// Los bits de `AR_RX_FILTER`.
pub fn filtro(ah: &Ath9, p: &Pedido) -> u32 {
    let mut bits = mac::FILTRO_UNICAST | mac::FILTRO_DIFUSION | mac::FILTRO_GRUPOS;
    if p.radar {
        bits |= mac::FILTRO_RADAR | mac::FILTRO_ERRORES_FISICOS;
    }
    if p.filtro.sondas || p.modo == ModoMac::PuntoAcceso {
        bits |= mac::FILTRO_SONDAS;
    }
    if p.modo == ModoMac::Monitor || p.filtro.ajenas {
        bits |= mac::FILTRO_PROMISCUO;
    }
    if p.filtro.control || p.modo == ModoMac::Monitor {
        bits |= mac::FILTRO_CONTROL;
    }
    if p.modo == ModoMac::Estacion && !p.varias && !p.buscando && !p.filtro.otras_balizas {
        bits |= mac::FILTRO_MI_BALIZA;
    } else {
        bits |= mac::FILTRO_BALIZAS;
    }
    if p.modo == ModoMac::PuntoAcceso {
        bits |= mac::FILTRO_PSPOLL;
    }
    if p.ht {
        bits |= mac::FILTRO_BAR;
    }
    // Con varias interfaces hay que ver lo de la red a la que se está unido
    // aunque el chip esté como punto de acceso.
    if p.varias || p.filtro.otras_balizas {
        if ah.v.mac <= super::version::V9160 {
            bits |= mac::FILTRO_PROMISCUO;
        }
        bits |= mac::FILTRO_TODO_GRUPO;
    }
    bits
}

/// La máscara de direcciones con que el chip reconoce como propias varias.
pub fn mascara_de(direcciones: &[[u8; 6]]) -> [u8; 6] {
    let mut mascara = [0xffu8; 6];
    if let Some((primera, otras)) = direcciones.split_first() {
        for d in otras {
            for i in 0..6 {
                mascara[i] &= !(primera[i] ^ d[i]);
            }
        }
    }
    mascara
}

/// Lo más que se puede transmitir en `mhz`, en medios dBm.
pub fn limite_de_canal(region: Option<&Region>, mhz: u16, pedida: Option<i8>) -> u8 {
    let de_region = region.and_then(|r| r.canales.iter().find(|c| c.mhz == mhz)).map_or(63, |c| {
        (i32::from(c.potencia_max).max(0) * 2).min(63) as u8
    });
    let de_quien = pedida.map_or(63, |p| (i32::from(p).max(0) * 2).min(63) as u8);
    de_region.min(de_quien)
}

impl Ath9 {
    /// Cambia el tope de potencia, en medios dBm, y lo aplica al canal puesto.
    pub fn fijar_limite_potencia(&mut self, limite: u8) -> Result<(), Fallo> {
        let limite = limite.min(63);
        if limite == self.limite_potencia {
            return Ok(());
        }
        self.limite_potencia = limite;
        match self.canal {
            Some(c) => self.poner_potencia(c),
            None => Ok(()),
        }
    }
}
