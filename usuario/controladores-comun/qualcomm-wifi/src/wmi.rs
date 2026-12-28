//! WMI de ath11k y ath12k: órdenes y avisos, todo en TLV.
//!
//! Los números de orden y de aviso son los mismos en las dos generaciones; lo
//! que cambia en WiFi 7 son campos añadidos al final de algunas órdenes.

use alloc::vec::Vec;

use controlador::familias::wifi::Mac;

use crate::le::{Armado, o32};
use crate::tlv::{self, ARREGLO_BYTES, ARREGLO_ESTRUCTURAS, ARREGLO_FIJAS, ARREGLO_U32, Tlv};

/// La generación del firmware.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Generacion {
    /// ath11k (WiFi 6).
    He,
    /// ath12k (WiFi 7).
    Eht,
}

/// Una orden: su número y los TLV que la siguen.
pub struct Orden {
    pub id: u32,
    pub datos: Vec<u8>,
}

mod orden {
    pub const INICIAR: u32 = 0x1;
    pub const BUSCAR: u32 = 0x3001;
    pub const PARAR_BUSQUEDA: u32 = 0x3002;
    pub const CANALES: u32 = 0x3003;
    pub const MODO_DE_RADIO: u32 = 0x401e;
    pub const RADIO_AJUSTE: u32 = 0x4003;
    pub const VDEV_CREAR: u32 = 0x5001;
    pub const VDEV_BORRAR: u32 = 0x5002;
    pub const VDEV_ARRANCAR: u32 = 0x5003;
    pub const VDEV_REARRANCAR: u32 = 0x5004;
    pub const VDEV_SUBIR: u32 = 0x5005;
    pub const VDEV_PARAR: u32 = 0x5006;
    pub const VDEV_BAJAR: u32 = 0x5007;
    pub const VDEV_AJUSTE: u32 = 0x5008;
    pub const CLAVE: u32 = 0x5009;
    pub const EDCA: u32 = 0x500d;
    pub const PAR_CREAR: u32 = 0x6001;
    pub const PAR_BORRAR: u32 = 0x6002;
    pub const PAR_VACIAR: u32 = 0x6003;
    pub const PAR_AJUSTE: u32 = 0x6004;
    pub const PAR_ASOCIAR: u32 = 0x6005;
    pub const REORDENAR: u32 = 0x6013;
    pub const PLANTILLA_BALIZA: u32 = 0x7003;
    pub const GESTION: u32 = 0x7008;
    pub const AHORRO_MODO: u32 = 0x9001;
    pub const AHORRO_AJUSTE: u32 = 0x9002;
    pub const SUSPENDER: u32 = 0x11001;
    pub const REANUDAR: u32 = 0x11002;
    pub const PAIS_ACTUAL: u32 = 0x3a001;
    pub const PAIS_INICIAL: u32 = 0x3a004;
    pub const DETECTAR_RADAR: u32 = 0xa005;
    pub const ENLACES_ACTIVOS: u32 = 0x4_8001;
}

mod aviso {
    pub const SERVICIO_LISTO: u32 = 0x1;
    pub const LISTO: u32 = 0x2;
    pub const SERVICIOS: u32 = 0x3;
    pub const BUSQUEDA: u32 = 0x3001;
    pub const CANAL: u32 = 0x4002;
    pub const SERVICIO_EXTENDIDO: u32 = 0x4009;
    pub const SERVICIO_EXTENDIDO2: u32 = 0x4022;
    pub const VDEV_ARRANCADO: u32 = 0x5001;
    pub const VDEV_PARADO: u32 = 0x5002;
    pub const VDEV_BORRADO: u32 = 0x5006;
    pub const EXPULSADA: u32 = 0x6001;
    pub const PAR_ASOCIADO: u32 = 0x6006;
    pub const PAR_BORRADO: u32 = 0x6007;
    pub const GESTION: u32 = 0x7001;
    pub const GESTION_ENVIADA: u32 = 0x7006;
    pub const REGION: u32 = 0x3a001;
    pub const RADAR: u32 = 0xa001;
}

/// Las etiquetas TLV.
mod e {
    pub const DETECTAR_RADAR: u16 = 0x250;
    pub const RADAR: u16 = 0x254;
    pub const INICIAR: u16 = 0x4a;
    pub const RECURSOS: u16 = 0x4b;
    pub const BUSCAR: u16 = 0x4d;
    pub const PARAR_BUSQUEDA: u16 = 0x4e;
    pub const CANALES: u16 = 0x4f;
    pub const CANAL: u16 = 0x50;
    pub const RADIO_AJUSTE: u16 = 0x52;
    pub const VDEV_CREAR: u16 = 0x56;
    pub const VDEV_BORRAR: u16 = 0x57;
    pub const VDEV_ARRANCAR: u16 = 0x58;
    pub const VDEV_SUBIR: u16 = 0x5c;
    pub const VDEV_PARAR: u16 = 0x5d;
    pub const VDEV_BAJAR: u16 = 0x5e;
    pub const VDEV_AJUSTE: u16 = 0x5f;
    pub const CLAVE: u16 = 0x60;
    pub const PAR_CREAR: u16 = 0x61;
    pub const PAR_BORRAR: u16 = 0x62;
    pub const PAR_VACIAR: u16 = 0x63;
    pub const PAR_AJUSTE: u16 = 0x64;
    pub const PAR_ASOCIAR: u16 = 0x65;
    pub const TASAS_VHT: u16 = 0x66;
    pub const PLANTILLA_BALIZA: u16 = 0x67;
    pub const INFO_BALIZA: u16 = 0x69;
    pub const AHORRO_MODO: u16 = 0x6c;
    pub const AHORRO_AJUSTE: u16 = 0x6d;
    pub const SUSPENDER: u16 = 0x73;
    pub const REANUDAR: u16 = 0x74;
    pub const EDCA: u16 = 0xc7;
    pub const FLUJOS: u16 = 0x19b;
    pub const GESTION: u16 = 0x1a6;
    pub const REORDENAR: u16 = 0x225;
    pub const PAIS_ACTUAL: u16 = 0x25f;
    pub const TASAS_HE: u16 = 0x285;
    pub const PAIS_INICIAL: u16 = 0x287;
    pub const MODO_FISICO: u16 = 0x203;
    pub const BANDA_A_MAC: u16 = 0x24b;

    pub const SERVICIO_LISTO: u16 = 0x20;
    pub const LISTO: u16 = 0x23;
    pub const BUSQUEDA: u16 = 0x24;
    pub const OCUPACION: u16 = 0x26;
    pub const VDEV_ARRANCADO: u16 = 0x28;
    pub const VDEV_PARADO: u16 = 0x29;
    pub const EXPULSADA: u16 = 0x2b;
    pub const CABECERA_GESTION: u16 = 0x2c;
    pub const GESTION_ENVIADA: u16 = 0x1a7;
    pub const PAR_ASOCIADO: u16 = 0x1b2;
    pub const VDEV_BORRADO: u16 = 0x1c2;
    pub const PAR_BORRADO: u16 = 0x1c3;
    pub const CAPACIDADES_MAC_PHY: u16 = 0x210;
    pub const MODO_DE_RADIO: u16 = 0x211;
    pub const CAPACIDADES_HAL: u16 = 0x213;
    pub const CAPACIDADES_EHT: u16 = 0x36f;
    pub const ENLACES_ACTIVOS: u16 = 0x3be;
    pub const COMPANERO_DE_ARRANQUE: u16 = 0x3c7;
    pub const COMPANERO_DE_PAR: u16 = 0x3c8;
    pub const MLO_PAR: u16 = 0x3d0;
    pub const MLO_PAR_NUEVO: u16 = 0x3d5;
    pub const MLO_ARRANQUE: u16 = 0x3d6;
    pub const MLO_VDEV: u16 = 0x3d7;
    pub const SERVICIOS: u16 = 0x22f;
    pub const REGION: u16 = 0x261;
}

/// Servicios que anuncia el firmware.
pub mod servicio {
    pub const BALIZA_EN_FIRMWARE: u32 = 0;
    pub const BUSQUEDA_EN_FIRMWARE: u32 = 1;
    pub const GESTION_POR_WMI: u32 = 0x4c;
    pub const ONCE_AX: u32 = 0x62;
    /// Hay un segundo aviso de capacidades, con las de EHT.
    pub const EXTENDIDO2: u32 = 0xdc;
    pub const ONCE_BE: u32 = 0x121;
}

/// El mapa de servicios, hasta los 384 que hay.
#[derive(Clone, Copy, Default)]
pub struct Sabe([u32; 12]);

impl Sabe {
    fn poner(&mut self, n: u32) {
        if let Some(w) = self.0.get_mut((n / 32) as usize) {
            *w |= 1 << (n % 32);
        }
    }

    pub fn tiene(&self, n: u32) -> bool {
        self.0.get((n / 32) as usize).is_some_and(|w| w & 1 << (n % 32) != 0)
    }

    pub fn unir(&mut self, otro: &Sabe) {
        for (a, b) in self.0.iter_mut().zip(otro.0) {
            *a |= b;
        }
    }
}

/// Los 72 campos de la configuración de recursos, en su orden.
#[derive(Clone, Copy)]
pub struct Recursos(pub [u32; 72]);

/// Lo que depende del chip al repartir recursos.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Perfil {
    /// Un equipo: QCA6390, WCN6855 y WCN7850.
    Portatil,
    /// Una tarjeta de punto de acceso: QCN9074.
    Punto,
    /// QCN9274.
    PuntoEht,
}

impl Recursos {
    pub fn de(perfil: Perfil, generacion: Generacion, cadenas: u32) -> Recursos {
        let mascara = (1u32 << cadenas.min(8)) - 1;
        let mut r = [0u32; 72];
        let mut pon = |i: usize, v: u32| {
            if let Some(c) = r.get_mut(i) {
                *c = v;
            }
        };
        // Claves por par, holgura del árbol de direcciones, cadenas y plazos.
        pon(4, 2);
        pon(6, 16);
        pon(7, mascara);
        pon(8, mascara);
        for (i, v) in [(9, 100), (10, 100), (11, 100), (12, 40)] {
            pon(i, v);
        }
        // Se entrega en «wifi nativo»; búsquedas y ofertas en marcha.
        pon(13, 1);
        pon(14, 4);
        pon(15, 3);
        pon(16, 3);
        pon(17, 8);
        pon(21, 1024);
        match perfil {
            Perfil::Portatil => {
                let eht = generacion == Generacion::Eht;
                pon(0, 4);
                pon(1, 16);
                pon(2, 3);
                pon(3, 3);
                pon(5, 32);
                pon(27, 2);
                pon(28, 0x400);
                pon(29, 0xa);
                pon(30, 1);
                pon(31, 8);
                pon(32, 2);
                pon(33, 0x20);
                pon(34, 0x16);
                // Con canales de ocupación de 64 bits.
                pon(43, 0x20 | if eht { 0x4_0000 } else { 0 });
                pon(53, 1);
                if eht {
                    pon(56, 1);
                    pon(67, 0x200 | 0x4_0000);
                } else {
                    pon(67, 0x200);
                }
            }
            Perfil::Punto | Perfil::PuntoEht => {
                let punto = perfil == Perfil::Punto;
                // QCN9274 no pide TID; sus números son los del reparto reducido.
                let (vdevs, pares, tids) = if punto { (8, 136, 312) } else { (9, 137, 0) };
                pon(0, vdevs);
                pon(1, pares);
                pon(2, 4);
                pon(3, 4);
                pon(5, tids);
                pon(18, 12);
                pon(19, 64);
                pon(20, 2);
                pon(22, 32);
                pon(23, 1);
                pon(25, 1);
                pon(27, 3);
                pon(28, 2500);
                pon(32, 16 + 1);
                pon(43, 0x20 | 0x4_0000);
                pon(56, if punto { 1 } else { 0x32 });
                pon(58, 1);
                pon(59, 1000);
                pon(67, 0x200 | if punto { 0 } else { 0x4_0000 });
                pon(70, 1);
                pon(71, 8);
            }
        }
        Recursos(r)
    }

    pub fn vdevs(&self) -> u32 {
        self.0[0]
    }

    pub fn pares(&self) -> u32 {
        self.0[1]
    }
}

/// El reparto de bandas entre las MAC, para los chips con varias.
pub struct Reparto {
    pub modo: u32,
    /// (identificador de radio, primera y última frecuencia).
    pub bandas: Vec<(u32, u32, u32)>,
}

/// Los modos de la capa física.
pub mod modo {
    pub const A: u32 = 0x0;
    pub const G: u32 = 0x1;
    pub const B: u32 = 0x2;
    pub const HT20_5: u32 = 0x4;
    pub const HT20_2: u32 = 0x5;
    pub const HT40_5: u32 = 0x6;
    pub const HT40_2: u32 = 0x7;
    pub const VHT20: u32 = 0x8;
    pub const VHT40: u32 = 0x9;
    pub const VHT80: u32 = 0xa;
    pub const VHT20_2: u32 = 0xb;
    pub const VHT40_2: u32 = 0xc;
    pub const VHT80_80: u32 = 0xe;
    pub const VHT160: u32 = 0xf;
    pub const HE20: u32 = 0x10;
    pub const HE40: u32 = 0x11;
    pub const HE80: u32 = 0x12;
    pub const HE80_80: u32 = 0x13;
    pub const HE160: u32 = 0x14;
    pub const HE20_2: u32 = 0x15;
    pub const HE40_2: u32 = 0x16;
    pub const HE80_2: u32 = 0x17;
    pub const EHT20: u32 = 0x18;
    pub const EHT40: u32 = 0x19;
    pub const EHT80: u32 = 0x1a;
    pub const EHT160: u32 = 0x1c;
    pub const EHT320: u32 = 0x1e;
    pub const EHT20_2: u32 = 0x1f;
    pub const EHT40_2: u32 = 0x20;
}

/// Banderas de la palabra de información de un canal.
pub mod canal_bandera {
    pub const HT40_ARRIBA: u32 = 1 << 6;
    pub const PASIVO: u32 = 1 << 7;
    pub const ADHOC: u32 = 1 << 8;
    pub const RADAR: u32 = 1 << 10;
    pub const HT: u32 = 1 << 11;
    pub const VHT: u32 = 1 << 12;
    pub const HE: u32 = 1 << 17;
    pub const EHT: u32 = 1 << 21;
}

/// Un canal como se lo describe al firmware.
#[derive(Clone, Copy, Default)]
pub struct CanalFw {
    pub mhz: u16,
    pub centro: u16,
    pub centro2: u16,
    pub modo: u32,
    pub banderas: u32,
    /// En medios dBm.
    pub potencia: u8,
}

impl CanalFw {
    fn poner(&self, t: &mut Tlv) {
        t.con(e::CANAL, |a| {
            a.u32(u32::from(self.mhz)).u32(u32::from(self.centro)).u32(u32::from(self.centro2));
            a.u32(self.modo | self.banderas);
            // {mínima, máxima, reglamentaria, clase} y {antena, máxima de envío}.
            a.u8(0).u8(self.potencia).u8(self.potencia).u8(0);
            a.u8(0).u8(self.potencia).u16(0);
        });
    }
}

/// Con qué se arranca un vdev.
pub struct Arranque<'a> {
    pub vdev: u32,
    pub canal: CanalFw,
    pub intervalo: u32,
    pub dtim: u32,
    pub ssid: &'a [u8],
    pub oculto: bool,
    pub pmf: bool,
    /// Flujos preferidos.
    pub flujos: u32,
    pub regulacion: u32,
    pub he_ops: u32,
    pub eht_ops: u32,
    pub perforado: u32,
    /// El vdev es un enlace de una conexión de varios.
    pub mlo: Option<ArranqueMlo>,
}

/// Lo de varios enlaces al arrancar un vdev.
pub struct ArranqueMlo {
    /// El enlace por el que se asocia.
    pub principal: bool,
    /// El número del enlace.
    pub enlace: u32,
    /// Los otros enlaces ya arrancados.
    pub companeros: Vec<Companero>,
}

/// Otro enlace de la misma conexión.
#[derive(Clone, Copy)]
pub struct Companero {
    pub vdev: u32,
    /// El número que el chip da a la radio en que está.
    pub radio_hw: u32,
    /// La dirección propia en él.
    pub mac: Mac,
    pub enlace: u32,
    /// El orden en que se le dio de alta en la conexión.
    pub logico: u32,
    pub principal: bool,
}

/// Lo de varios enlaces al asociar un par.
pub struct ParMlo {
    /// La dirección común del otro.
    pub mld: Mac,
    pub principal: bool,
    pub logico: u32,
    pub enlace: u32,
    pub companeros: Vec<Companero>,
}

/// Banderas de asociación.
pub mod par_bandera {
    pub const AUTORIZADO: u32 = 0x1;
    pub const QOS: u32 = 0x2;
    pub const FALTA_4_VIAS: u32 = 0x4;
    pub const FALTA_2_VIAS: u32 = 0x10;
    pub const HE: u32 = 0x400;
    pub const APSD: u32 = 0x800;
    pub const MIMO_PS_DINAMICO: u32 = 0x2_0000;
    pub const MIMO_PS_FIJO: u32 = 0x4_0000;
    pub const MIMO_PS_NO: u32 = 0x20_0000;
    pub const HT: u32 = 0x1000;
    pub const ANCHO_40: u32 = 0x2000;
    pub const STBC: u32 = 0x8000;
    pub const LDPC: u32 = 0x1_0000;
    pub const VHT: u32 = 0x200_0000;
    pub const ANCHO_80: u32 = 0x400_0000;
    pub const PMF: u32 = 0x800_0000;
    pub const ANCHO_160: u32 = 0x4000_0000;
}

/// Capacidades para el control de tasa.
pub mod tasa_bandera {
    pub const DOS_FLUJOS: u32 = 0x1;
    pub const ANCHO_40: u32 = 0x2;
    pub const GUARDA_CORTA: u32 = 0x4;
    pub const HT: u32 = 0x8;
    pub const STBC_TX: u32 = 0x20;
    pub const STBC_RX_DESDE: u32 = 6;
    pub const TRES_FLUJOS: u32 = 0x200;
    pub const UAPSD: u32 = 0x400;
}

/// Con qué se asocia un par.
#[derive(Default)]
pub struct Asociado {
    pub vdev: u32,
    /// Con 160 MHz, los flujos que se reciben a ese ancho; 0 si no.
    pub anchos_flujos: u32,
    pub mac: Mac,
    pub aid: u32,
    pub banderas: u32,
    pub capacidades: u32,
    pub escucha: u32,
    pub ht: u32,
    pub max_mpdu: u32,
    /// En microsegundos.
    pub densidad: u32,
    pub tasas_capacidad: u32,
    /// En unidades de 500 kbit/s, con el bit 7 en las CCK.
    pub legadas: Vec<u8>,
    pub mcs: Vec<u8>,
    pub flujos: u32,
    pub vht: u32,
    pub modo: u32,
    pub vht_rx_max: u32,
    pub vht_rx_mapa: u32,
    pub vht_tx_max: u32,
    pub vht_tx_mapa: u32,
    pub he_mac: [u32; 2],
    pub he_phy: [u32; 3],
    /// (recepción, envío) por cada ancho: hasta 80, 160 y 80+80.
    pub he_mcs: Vec<(u32, u32)>,
    pub he_ops: u32,
    pub he_6ghz: u32,
    pub eht_mac: [u32; 2],
    pub eht_phy: [u32; 3],
    /// (recepción, envío) por cada ancho: hasta 80, 160 y 320.
    pub eht_mcs: Vec<(u32, u32)>,
    /// Bit 0 EHT, bit 1 320 MHz.
    pub banderas_ext: u32,
    /// Los trozos de 20 MHz que se usan (EHT).
    pub perforado: u32,
    pub mlo: Option<ParMlo>,
}

/// Qué buscar.
pub struct Busqueda<'a> {
    pub vdev: u32,
    pub canales: &'a [u16],
    pub nombres: &'a [Vec<u8>],
    pub bssid: Mac,
    pub mac: Mac,
    pub extra: &'a [u8],
    pub activa_ms: u32,
    pub pasiva_ms: u32,
}

/// Los identificadores que el equipo pone a sus búsquedas.
const ID_BUSQUEDA: u32 = 0xa000;
const PETICION_BUSQUEDA: u32 = 0xa001;
/// Lo que de una trama de gestión viaja dentro de la orden; el resto lo lee el
/// firmware de la memoria.
pub const GESTION_EN_ORDEN: usize = 64;

fn plana(id: u32, etiqueta: u16, f: impl FnOnce(&mut Armado)) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(etiqueta, f);
    Orden { id, datos: t.terminar() }
}

fn relleno(v: &[u8]) -> Vec<u8> {
    let mut r = v.to_vec();
    r.resize(v.len().next_multiple_of(4), 0);
    r
}

pub fn iniciar(r: &Recursos, reparto: Option<&Reparto>) -> Orden {
    let mut t = Tlv::nuevo();
    // La versión de la interfaz del equipo va en cero: manda la del firmware.
    t.con(e::INICIAR, |a| {
        a.ceros(24).u32(0);
    });
    t.con(e::RECURSOS, |a| {
        for v in r.0 {
            a.u32(v);
        }
    });
    t.con(ARREGLO_ESTRUCTURAS, |_| {});
    if let Some(p) = reparto {
        t.con(e::MODO_FISICO, |a| {
            a.u32(0).u32(p.modo).u32(p.bandas.len() as u32);
        });
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            for &(radio, desde, hasta) in &p.bandas {
                a.u32(u32::from(e::BANDA_A_MAC) << 16 | 12).u32(radio).u32(desde).u32(hasta);
            }
        });
    }
    Orden { id: orden::INICIAR, datos: t.terminar() }
}

pub fn ajuste_radio(radio: u32, que: u32, valor: u32) -> Orden {
    plana(orden::RADIO_AJUSTE, e::RADIO_AJUSTE, |a| {
        a.u32(radio).u32(que).u32(valor);
    })
}

/// `cadenas` son las de (envío, recepción).
/// `mld`: la dirección común si el vdev es un enlace de varios.
pub fn vdev_crear(g: Generacion, vdev: u32, tipo: u32, mac: Mac, radio: u32, cadenas: (u32, u32), mld: Option<Mac>) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(e::VDEV_CREAR, |a| {
        // {vdev, tipo, subtipo, mac, juegos de flujos, radio, mbssid×2}.
        a.u32(vdev).u32(tipo).u32(0).mac(&mac).u32(2).u32(radio).u32(0).u32(0);
        if g == Generacion::Eht {
            a.u32(0).u32(0);
        }
    });
    t.con(ARREGLO_ESTRUCTURAS, |a| {
        for banda in 0..2 {
            a.u32(u32::from(e::FLUJOS) << 16 | 12).u32(banda).u32(cadenas.0).u32(cadenas.1);
        }
    });
    if let Some(mld) = mld {
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            a.u32(u32::from(e::MLO_VDEV) << 16 | 8).mac(&mld);
        });
    }
    Orden { id: orden::VDEV_CREAR, datos: t.terminar() }
}

pub fn vdev_borrar(vdev: u32) -> Orden {
    plana(orden::VDEV_BORRAR, e::VDEV_BORRAR, |a| {
        a.u32(vdev);
    })
}

pub fn vdev_parar(vdev: u32) -> Orden {
    plana(orden::VDEV_PARAR, e::VDEV_PARAR, |a| {
        a.u32(vdev);
    })
}

pub fn vdev_bajar(vdev: u32) -> Orden {
    plana(orden::VDEV_BAJAR, e::VDEV_BAJAR, |a| {
        a.u32(vdev);
    })
}

pub fn vdev_subir(vdev: u32, aid: u32, bssid: Mac) -> Orden {
    plana(orden::VDEV_SUBIR, e::VDEV_SUBIR, |a| {
        a.u32(vdev).u32(aid).mac(&bssid).mac(&[0; 6]).u32(0).u32(0);
    })
}

pub fn vdev_arrancar(g: Generacion, v: &Arranque<'_>, reinicio: bool) -> Orden {
    let mut t = Tlv::nuevo();
    let ssid = v.ssid.get(..v.ssid.len().min(32)).unwrap_or_default();
    // Siempre se recibe LDPC.
    let mut banderas = 0x8;
    if !reinicio {
        banderas |= u32::from(v.oculto) | u32::from(v.pmf) << 1;
    }
    t.con(e::VDEV_ARRANCAR, |a| {
        a.u32(v.vdev).u32(0).u32(v.intervalo).u32(v.dtim).u32(banderas);
        if reinicio {
            a.u32(0).ceros(32);
        } else {
            a.u32(ssid.len() as u32).fijo(ssid, 32);
        }
        // {tasa y potencia de baliza, NoA, sin acuse, flujos tx y rx, he, CAC,
        // regulación, tasa mínima, mbssid×2}.
        a.u32(0).u32(0).u32(0).u32(0).u32(v.flujos).u32(v.flujos);
        a.u32(v.he_ops).u32(0).u32(v.regulacion).u32(0).u32(0).u32(0);
        if g == Generacion::Eht {
            a.u32(v.eht_ops).u32(v.perforado);
        }
    });
    v.canal.poner(&mut t);
    // Los periodos de ausencia de P2P: ninguno.
    t.con(ARREGLO_ESTRUCTURAS, |_| {});
    // Al rearrancar, el firmware conserva lo de los enlaces.
    if let Some(m) = v.mlo.as_ref().filter(|_| !reinicio) {
        // Encendido, enlace añadido y con número; el de la asociación, activo.
        let principal = u32::from(m.principal);
        let banderas = 1 | principal << 1 | 1 << 8 | principal << 17 | 1 << 18;
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            a.u32(u32::from(e::MLO_ARRANQUE) << 16 | 8).u32(banderas).u32(m.enlace);
        });
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            for c in &m.companeros {
                a.u32(u32::from(e::COMPANERO_DE_ARRANQUE) << 16 | 24);
                a.u32(c.vdev).u32(c.radio_hw).mac(&c.mac).u32(1 << 19).u32(c.enlace);
            }
        });
    }
    Orden { id: if reinicio { orden::VDEV_REARRANCAR } else { orden::VDEV_ARRANCAR }, datos: t.terminar() }
}

/// Que de estos vdevs de un aparato de varios enlaces quede uno inactivo, a
/// elección del firmware (por una conexión nueva).
pub fn limitar_enlaces(vdevs: &[u32]) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(e::ENLACES_ACTIVOS, |a| {
        // {modo: cuántos inactivos, motivo, sin números de enlace, MLD, control}.
        a.u32(4).u32(1).u32(0).mac(&[0; 6]).u32(0);
    });
    let cuantos = vdevs.len().saturating_sub(1) as u32;
    t.con(ARREGLO_ESTRUCTURAS, |a| {
        a.u32(16).u32(cuantos).u32(0).u32(0).u32(0);
    });
    let mapa = vdevs.iter().fold(0u32, |m, &v| m | 1u32.checked_shl(v).unwrap_or(0));
    t.u32s(&[mapa]);
    for _ in 0..3 {
        t.u32s(&[]);
    }
    t.con(ARREGLO_ESTRUCTURAS, |_| {});
    Orden { id: orden::ENLACES_ACTIVOS, datos: t.terminar() }
}

/// El firmware busca radares por su cuenta y avisa.
pub fn detectar_radar(radio: u32) -> Orden {
    plana(orden::DETECTAR_RADAR, e::DETECTAR_RADAR, |a| {
        a.u32(radio);
    })
}

pub fn vdev_ajuste(vdev: u32, que: u32, valor: u32) -> Orden {
    plana(orden::VDEV_AJUSTE, e::VDEV_AJUSTE, |a| {
        a.u32(vdev).u32(que).u32(valor);
    })
}

/// (cwmin, cwmax, aifs, txop, acm) para BE, BK, VI y VO.
pub fn edca(vdev: u32, edca: &[(u32, u32, u32, u32, u32); 4]) -> Orden {
    plana(orden::EDCA, e::EDCA, |a| {
        a.u32(vdev);
        for &(cwmin, cwmax, aifs, txop, acm) in edca {
            a.u32(u32::from(e::EDCA) << 16 | 24);
            a.u32(cwmin).u32(cwmax).u32(aifs).u32(txop).u32(acm).u32(0);
        }
        a.u32(0);
    })
}

pub fn par_crear(g: Generacion, vdev: u32, mac: Mac, tipo: u32, mlo: bool) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(e::PAR_CREAR, |a| {
        a.u32(vdev).mac(&mac).u32(tipo);
        if g == Generacion::Eht {
            a.u32(0).u32(0).u32(0);
        }
    });
    if g == Generacion::Eht {
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            a.u32(u32::from(e::MLO_PAR_NUEVO) << 16 | 4).u32(u32::from(mlo));
        });
    }
    Orden { id: orden::PAR_CREAR, datos: t.terminar() }
}

pub fn par_borrar(vdev: u32, mac: Mac) -> Orden {
    plana(orden::PAR_BORRAR, e::PAR_BORRAR, |a| {
        a.u32(vdev).mac(&mac);
    })
}

pub fn par_vaciar(vdev: u32, mac: Mac, tids: u32) -> Orden {
    plana(orden::PAR_VACIAR, e::PAR_VACIAR, |a| {
        a.u32(vdev).mac(&mac).u32(tids);
    })
}

pub fn par_ajuste(vdev: u32, mac: Mac, que: u32, valor: u32) -> Orden {
    plana(orden::PAR_AJUSTE, e::PAR_AJUSTE, |a| {
        a.u32(vdev).mac(&mac).u32(que).u32(valor);
    })
}

pub fn par_asociar(g: Generacion, p: &Asociado) -> Orden {
    let mut t = Tlv::nuevo();
    let eht = g == Generacion::Eht;
    t.con(e::PAR_ASOCIAR, |a| {
        a.mac(&p.mac).u32(p.vdev).u32(1).u32(p.aid).u32(p.banderas).u32(p.capacidades);
        a.u32(p.escucha).u32(p.ht).u32(p.max_mpdu).u32(p.densidad).u32(p.tasas_capacidad);
        a.u32(p.flujos).u32(p.vht).u32(p.modo);
        // Información HT sin usar y cuántas tasas de cada clase.
        a.u32(0).u32(0).u32(p.legadas.len() as u32).u32(p.mcs.len() as u32);
        // Sin corrección de flujos por ancho ni umbrales de PPE.
        a.u32(p.anchos_flujos).ceros(40);
        a.u32(p.he_mac[0]).u32(p.he_ops);
        for w in p.he_phy {
            a.u32(w);
        }
        a.u32(p.he_mcs.len() as u32).u32(p.he_mac[1]).u32(0).u32(0).u32(p.he_6ghz);
        if eht {
            // {clase de estación, inactividad, autenticación, banderas, perforado}.
            a.u32(0).u32(0).u32(0).u32(p.banderas_ext).u32(p.perforado);
            a.u32(p.eht_mac[0]).u32(p.eht_mac[1]);
            for w in p.eht_phy {
                a.u32(w);
            }
            a.u32(0).ceros(40);
        }
    });
    t.bytes(&relleno(&p.legadas));
    t.bytes(&relleno(&p.mcs));
    t.con(e::TASAS_VHT, |a| {
        a.u32(p.vht_rx_max).u32(p.vht_rx_mapa).u32(p.vht_tx_max).u32(p.vht_tx_mapa).u32(0);
    });
    t.con(ARREGLO_ESTRUCTURAS, |a| {
        for &(rx, tx) in &p.he_mcs {
            a.u32(u32::from(e::TASAS_HE) << 16 | 8).u32(rx).u32(tx);
        }
    });
    if eht {
        // En orden: los enlaces, las tasas EHT, los compañeros, el reparto de
        // TID, el modo de operación y las colas propias de gestión (3).
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            if let Some(m) = &p.mlo {
                // Encendido y con orden; el de la asociación, además, principal.
                let principal = u32::from(m.principal);
                a.u32(u32::from(e::MLO_PAR) << 16 | 36).u32(1 | principal << 1 | principal << 2 | 1 << 3).mac(&m.mld);
                // Sin identificador de par (lo pone el firmware) ni EMLSR.
                a.u32(m.logico).u32(0).u32(m.enlace).u32(0).u32(0).u32(0);
            }
        });
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            for &(rx, tx) in &p.eht_mcs {
                a.u32(u32::from(ETIQUETA_TASAS_EHT) << 16 | 8).u32(rx).u32(tx);
            }
        });
        t.con(ARREGLO_ESTRUCTURAS, |a| {
            for c in p.mlo.iter().flat_map(|m| &m.companeros) {
                let principal = u32::from(c.principal);
                a.u32(u32::from(e::COMPANERO_DE_PAR) << 16 | 16).u32(c.vdev).u32(c.radio_hw);
                a.u32(1 | principal << 1 | principal << 2 | 1 << 3).u32(c.logico);
            }
        });
        for _ in 0..5 {
            t.con(ARREGLO_ESTRUCTURAS, |_| {});
        }
    }
    Orden { id: orden::PAR_ASOCIAR, datos: t.terminar() }
}

const ETIQUETA_TASAS_EHT: u16 = 0x3c4;

/// Le dice al firmware dónde está la cola de reordenamiento de un TID.
pub fn reordenar(vdev: u32, mac: Mac, tid: u32, cola: u64, ventana: u32) -> Orden {
    plana(orden::REORDENAR, e::REORDENAR, |a| {
        a.u32(vdev).mac(&mac).u32(tid).u32(cola as u32).u32((cola >> 32) as u32);
        a.u32(tid).u32(1).u32(ventana);
    })
}

/// `cifrado` en los códigos del firmware; con `clave` vacía la borra.
#[allow(clippy::too_many_arguments)]
pub fn clave(vdev: u32, mac: Mac, indice: u32, de_grupo: bool, cifrado: u32, clave: &[u8], mic: u32, rsc: u64) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(e::CLAVE, |a| {
        a.u32(vdev).mac(&mac).u32(indice).u32(u32::from(de_grupo)).u32(cifrado);
        a.u64(rsc).u64(0).u64(0).ceros(32);
        a.u32(clave.len() as u32).u32(mic).u32(mic).u32(0).u32(0);
    });
    t.bytes(&relleno(clave));
    Orden { id: orden::CLAVE, datos: t.terminar() }
}

pub fn buscar(b: &Busqueda<'_>) -> Orden {
    let pasiva = b.nombres.is_empty();
    let canales: Vec<u32> = b.canales.iter().map(|&f| u32::from(f)).collect();
    let nombres: Vec<&[u8]> = b.nombres.iter().take(16).map(|n| n.get(..n.len().min(32)).unwrap_or_default()).collect();
    let destino = if b.bssid == [0; 6] { [0xff; 6] } else { b.bssid };
    let azar = b.mac != [0; 6];
    // Estadística de canal, tasas CCK y OFDM, y sonda a todos o pasiva.
    let mut banderas = 0x10 | 0x4 | 0x8 | if pasiva { 0x1 } else { 0x2 };
    if azar {
        banderas |= 0x1000;
    }
    let mut t = Tlv::nuevo();
    t.con(e::BUSCAR, |a| {
        a.u32(ID_BUSQUEDA).u32(PETICION_BUSQUEDA).u32(b.vdev).u32(1);
        // Empezó, terminó, canal propio, canal ajeno y descartada.
        a.u32(0x1 | 0x2 | 0x4 | 0x8 | 0x10);
        a.u32(b.activa_ms).u32(b.pasiva_ms).u32(50).u32(500).u32(0).u32(0).u32(0);
        a.u32(20_000).u32(5).u32(banderas).u32(0);
        a.u32(canales.len() as u32).u32(1).u32(nombres.len() as u32).u32(b.extra.len() as u32).u32(0);
        a.mac(&b.mac).mac(&if azar { [0xff; 6] } else { [0; 6] });
        // Máscara de elementos, OUI, banderas extendidas y tiempos por banda.
        a.ceros(32).u32(0).u32(0).u32(0).u32(40).u32(30).u32(0);
    });
    t.u32s(&canales);
    t.con(ARREGLO_FIJAS, |a| {
        for n in &nombres {
            a.u32(n.len() as u32).fijo(n, 32);
        }
    });
    t.con(ARREGLO_FIJAS, |a| {
        a.mac(&destino);
    });
    t.con(ARREGLO_BYTES, |a| {
        a.bytes(b.extra);
    });
    Orden { id: orden::BUSCAR, datos: t.terminar() }
}

pub fn parar_busqueda(vdev: u32, radio: u32) -> Orden {
    plana(orden::PARAR_BUSQUEDA, e::PARAR_BUSQUEDA, |a| {
        // {petición, búsqueda, «solo esta», vdev, radio}.
        a.u32(PETICION_BUSQUEDA).u32(ID_BUSQUEDA).u32(0).u32(vdev).u32(radio);
    })
}

/// Los canales permitidos; `anexa` cuando no es el primer mensaje.
pub fn canales(radio: u32, lista: &[CanalFw], anexa: bool) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(e::CANALES, |a| {
        a.u32(lista.len() as u32).u32(u32::from(anexa)).u32(radio);
    });
    let mut dentro = Tlv::nuevo();
    for c in lista {
        c.poner(&mut dentro);
    }
    t.con(ARREGLO_ESTRUCTURAS, |a| {
        a.bytes(&dentro.terminar());
    });
    Orden { id: orden::CANALES, datos: t.terminar() }
}

fn alfa2(a: [u8; 2]) -> u32 {
    u32::from_le_bytes([a[0], a[1], 0, 0])
}

/// Cambia cómo se reparten las radios entre las bandas (1: las dos a la vez).
pub fn modo_de_radio(modo: u32) -> Orden {
    plana(orden::MODO_DE_RADIO, e::MODO_FISICO, |a| {
        // Para todo el chip, sin reparto de bandas.
        a.u32(0).u32(modo).u32(0);
    })
}

pub fn pais_inicial(radio: u32, pais: [u8; 2]) -> Orden {
    plana(orden::PAIS_INICIAL, e::PAIS_INICIAL, |a| {
        // Por letras del país.
        a.u32(radio).u32(0).u32(alfa2(pais));
    })
}

pub fn pais_actual(radio: u32, pais: [u8; 2]) -> Orden {
    plana(orden::PAIS_ACTUAL, e::PAIS_ACTUAL, |a| {
        a.u32(radio).u32(alfa2(pais));
    })
}

pub fn ahorro_modo(vdev: u32, activo: bool) -> Orden {
    plana(orden::AHORRO_MODO, e::AHORRO_MODO, |a| {
        a.u32(vdev).u32(u32::from(activo));
    })
}

pub fn ahorro_ajuste(vdev: u32, que: u32, valor: u32) -> Orden {
    plana(orden::AHORRO_AJUSTE, e::AHORRO_AJUSTE, |a| {
        a.u32(vdev).u32(que).u32(valor);
    })
}

/// `cortar` pide además apagar las interrupciones.
pub fn suspender(radio: u32, cortar: bool) -> Orden {
    plana(orden::SUSPENDER, e::SUSPENDER, |a| {
        a.u32(radio).u32(u32::from(cortar));
    })
}

pub fn reanudar(radio: u32) -> Orden {
    plana(orden::REANUDAR, e::REANUDAR, |a| {
        a.u32(radio);
    })
}

/// El firmware manda las balizas a partir de esta plantilla y lleva el TIM.
pub fn plantilla_baliza(vdev: u32, tim: u32, baliza: &[u8]) -> Orden {
    let mut t = Tlv::nuevo();
    t.con(e::PLANTILLA_BALIZA, |a| {
        // {vdev, dónde va el TIM, largo, cambio de canal×3, mbssid, ESP,
        // cambio de color×2, MU-EDCA, funciones, EMA}.
        a.u32(vdev).u32(tim).u32(baliza.len() as u32).ceros(36);
    });
    t.con(e::INFO_BALIZA, |a| {
        a.u32(0).u32(0);
    });
    t.bytes(&relleno(baliza));
    Orden { id: orden::PLANTILLA_BALIZA, datos: t.terminar() }
}

/// `bus` es donde está la trama entera.
pub fn gestion(vdev: u32, descriptor: u32, mhz: u32, bus: u64, trama: &[u8]) -> Orden {
    let dentro = trama.get(..trama.len().min(GESTION_EN_ORDEN)).unwrap_or_default();
    let mut t = Tlv::nuevo();
    t.con(e::GESTION, |a| {
        a.u32(vdev).u32(descriptor).u32(mhz).u32(bus as u32).u32((bus >> 32) as u32);
        a.u32(trama.len() as u32).u32(dentro.len() as u32).u32(0);
    });
    t.con(ARREGLO_BYTES, |a| {
        a.bytes(dentro);
    });
    Orden { id: orden::GESTION, datos: t.terminar() }
}

/// Lo que dice `Servicio listo`.
#[derive(Clone, Copy, Default)]
pub struct Basico {
    pub cadenas: u32,
    pub ht: u32,
    pub vht: u32,
    pub vht_mcs: u32,
    pub potencia_min: u32,
    pub potencia_max: u32,
    pub peticiones_memoria: u32,
    pub sabe: Sabe,
}

/// Lo que un radio puede en una banda.
#[derive(Clone, Copy, Default)]
pub struct PorBanda {
    pub ht: u32,
    pub vht: u32,
    pub vht_mcs: u32,
    pub he_mac: u32,
    pub he_mac_extra: u32,
    pub he_mcs: u32,
    pub he_phy: [u32; 3],
    pub cadenas_tx: u32,
    pub cadenas_rx: u32,
}

/// Lo que el firmware dice de EHT en una banda.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct EhtBanda {
    pub mac: [u32; 2],
    pub phy: [u32; 3],
    /// Flujos por MCS: solo 20 MHz, hasta 80, 160 y 320.
    pub mcs: [u32; 4],
}

#[derive(Clone, Copy, Default)]
pub struct RadioEht {
    pub modo: u32,
    pub radio: u32,
    pub dos: EhtBanda,
    pub cinco: EhtBanda,
    /// El campo de capacidades MLD.
    pub mld: u32,
}

#[derive(Clone, Copy, Default)]
pub struct MacPhy {
    pub modo: u32,
    pub radio: u32,
    /// El número que el chip le da para los enlaces.
    pub radio_hw: u32,
    pub phy: u32,
    /// 1 es 2,4 GHz y 2 es 5 GHz.
    pub bandas: u32,
    pub dos: PorBanda,
    pub cinco: PorBanda,
}

#[derive(Clone, Copy, Default)]
pub struct Frecuencias {
    pub phy: u32,
    pub desde_2g: u32,
    pub hasta_2g: u32,
    pub desde_5g: u32,
    pub hasta_5g: u32,
}

#[derive(Default)]
pub struct Extendido {
    /// (modo, mapa de PHY).
    pub modos: Vec<(u32, u32)>,
    pub radios: Vec<MacPhy>,
    pub frecuencias: Vec<Frecuencias>,
}

/// Una regla regulatoria.
#[derive(Clone, Copy)]
pub struct Regla {
    pub desde: u16,
    pub hasta: u16,
    pub ancho: u16,
    /// En dBm.
    pub potencia: u8,
    pub banderas: u16,
}

pub enum Aviso {
    ServicioListo(Basico),
    Servicios(Sabe),
    Extendido(Extendido),
    Extendido2(Vec<RadioEht>),
    Listo { mac: Mac, estado: u32 },
    Busqueda { tipo: u32, motivo: u32, vdev: u32 },
    Canal { mhz: u32, banderas: u32, ruido: i32, ocupado: u32, ciclos: u32, mac_mhz: u32 },
    VdevArrancado { vdev: u32, estado: u32 },
    VdevParado { vdev: u32 },
    VdevBorrado { vdev: u32 },
    ParAsociado { vdev: u32, mac: Mac },
    ParBorrado { vdev: u32, mac: Mac },
    Expulsada { mac: Mac },
    Gestion { canal: u32, mhz: u32, snr: u32, tasa: u32, estado: u32, radio: u32, trama: Vec<u8> },
    GestionEnviada { descriptor: u32, estado: u32 },
    /// `radar`: la región de radares (0 ninguna, 1 FCC, 2 ETSI, 3 Japón).
    Region { pais: [u8; 2], estado: u32, radar: u32, reglas: Vec<Regla> },
    /// Se vio un radar.
    Radar { radio: u32, mhz: u16 },
    Otro(u32),
}

fn mac_de(d: &[u8], i: usize) -> Mac {
    d.get(i..i.saturating_add(6)).and_then(|s| s.try_into().ok()).unwrap_or_default()
}

/// Los elementos de los arreglos de estructuras que llevan esa etiqueta.
fn elementos<'a>(d: &'a [u8], etiqueta: u16) -> impl Iterator<Item = &'a [u8]> {
    tlv::recorrer(d)
        .filter(|t| t.0 == ARREGLO_ESTRUCTURAS)
        .flat_map(|t| tlv::recorrer(t.1))
        .filter(move |t| t.0 == etiqueta)
        .map(|t| t.1)
}

fn banda_de(v: &[u8], base: usize, phy: usize) -> PorBanda {
    let w = |i: usize| o32(v, i);
    // {ancho máximo, ht, vht, mcs vht, he, mcs he, cadenas tx y rx}.
    PorBanda {
        ht: w(base + 4),
        vht: w(base + 8),
        vht_mcs: w(base + 12),
        he_mac: w(base + 16),
        he_mac_extra: 0,
        he_mcs: w(base + 20),
        cadenas_tx: w(base + 24),
        cadenas_rx: w(base + 28),
        he_phy: [w(phy), w(phy + 4), w(phy + 8)],
    }
}

/// Reglas como mucho por aviso.
const MAX_REGLAS: usize = 64;

/// Lee un aviso; `d` es el mensaje sin la cabecera WMI.
pub fn leer(id: u32, d: &[u8]) -> Aviso {
    let cuerpo = |e: u16| tlv::buscar(d, e);
    match id {
        aviso::SERVICIO_LISTO => {
            let Some(v) = cuerpo(e::SERVICIO_LISTO) else { return Aviso::Otro(id) };
            let mut sabe = Sabe::default();
            if let Some(mapa) = cuerpo(ARREGLO_U32) {
                // Cuatro servicios en los bits bajos de cada palabra.
                for n in 0..128u32 {
                    if o32(mapa, (n / 4) as usize * 4) & 1 << (n % 4) != 0 {
                        sabe.poner(n);
                    }
                }
            }
            Aviso::ServicioListo(Basico {
                cadenas: o32(v, 36),
                ht: o32(v, 40),
                vht: o32(v, 44),
                vht_mcs: o32(v, 48),
                potencia_min: o32(v, 52),
                potencia_max: o32(v, 56),
                peticiones_memoria: o32(v, 72),
                sabe,
            })
        }
        aviso::SERVICIOS => {
            let mut sabe = Sabe::default();
            for (etiqueta, v) in tlv::recorrer(d) {
                // El primer tramo va de 128 a 255 (tras el desplazamiento) y el
                // segundo de 256 a 383.
                let (base, desde) = match etiqueta {
                    e::SERVICIOS => (128u32, 4),
                    ARREGLO_U32 => (256, 0),
                    _ => continue,
                };
                for n in 0..128u32 {
                    if o32(v, desde + (n / 32) as usize * 4) & 1 << (n % 32) != 0 {
                        sabe.poner(base + n);
                    }
                }
            }
            Aviso::Servicios(sabe)
        }
        aviso::SERVICIO_EXTENDIDO => {
            let mut x = Extendido::default();
            for v in elementos(d, e::MODO_DE_RADIO) {
                x.modos.push((o32(v, 0), o32(v, 4)));
            }
            for v in elementos(d, e::CAPACIDADES_MAC_PHY) {
                let mut r = MacPhy {
                    modo: o32(v, 0),
                    radio: o32(v, 4) & 0xffff,
                    radio_hw: o32(v, 4) >> 16,
                    phy: o32(v, 8),
                    bandas: o32(v, 16),
                    dos: banda_de(v, 24, 88),
                    cinco: banda_de(v, 56, 100),
                };
                r.dos.he_mac_extra = o32(v, 200);
                r.cinco.he_mac_extra = o32(v, 204);
                x.radios.push(r);
            }
            for v in elementos(d, e::CAPACIDADES_HAL) {
                x.frecuencias.push(Frecuencias {
                    phy: o32(v, 0),
                    desde_2g: o32(v, 24),
                    hasta_2g: o32(v, 28),
                    desde_5g: o32(v, 32),
                    hasta_5g: o32(v, 36),
                });
            }
            Aviso::Extendido(x)
        }
        aviso::SERVICIO_EXTENDIDO2 => {
            let mut radios = Vec::new();
            // {modo, identificadores, PHY, modos, MAC×2+2 sin usar, PHY×3 por
            // banda, umbrales PPE, interno, mapas de MCS, EML, MLD}.
            for v in elementos(d, e::CAPACIDADES_EHT).filter(|v| v.len() >= 180) {
                let w = |i: usize| o32(v, i);
                radios.push(RadioEht {
                    modo: w(0),
                    radio: w(4) & 0xffff,
                    dos: EhtBanda { mac: [w(16), w(20)], phy: [w(40), w(44), w(48)], mcs: [w(148), w(152), 0, 0] },
                    cinco: EhtBanda { mac: [w(24), w(28)], phy: [w(52), w(56), w(60)], mcs: [w(156), w(160), w(164), w(168)] },
                    mld: w(176),
                });
            }
            Aviso::Extendido2(radios)
        }
        aviso::LISTO => match cuerpo(e::LISTO) {
            // {versión (24), mac, estado, …}.
            Some(v) => Aviso::Listo { mac: mac_de(v, 24), estado: o32(v, 32) },
            None => Aviso::Otro(id),
        },
        aviso::BUSQUEDA => match cuerpo(e::BUSQUEDA) {
            Some(v) => Aviso::Busqueda { tipo: o32(v, 0), motivo: o32(v, 4), vdev: o32(v, 20) },
            None => Aviso::Otro(id),
        },
        aviso::CANAL => match cuerpo(e::OCUPACION) {
            Some(v) => Aviso::Canal {
                mhz: o32(v, 4),
                banderas: o32(v, 8),
                ruido: o32(v, 12) as i32,
                ocupado: o32(v, 16),
                ciclos: o32(v, 20),
                mac_mhz: o32(v, 48),
            },
            None => Aviso::Otro(id),
        },
        aviso::VDEV_ARRANCADO => match cuerpo(e::VDEV_ARRANCADO) {
            Some(v) => Aviso::VdevArrancado { vdev: o32(v, 0), estado: o32(v, 12) },
            None => Aviso::Otro(id),
        },
        aviso::VDEV_PARADO => match cuerpo(e::VDEV_PARADO) {
            Some(v) => Aviso::VdevParado { vdev: o32(v, 0) },
            None => Aviso::Otro(id),
        },
        aviso::VDEV_BORRADO => match cuerpo(e::VDEV_BORRADO) {
            Some(v) => Aviso::VdevBorrado { vdev: o32(v, 0) },
            None => Aviso::Otro(id),
        },
        aviso::PAR_ASOCIADO => match cuerpo(e::PAR_ASOCIADO) {
            Some(v) => Aviso::ParAsociado { vdev: o32(v, 0), mac: mac_de(v, 4) },
            None => Aviso::Otro(id),
        },
        aviso::PAR_BORRADO => match cuerpo(e::PAR_BORRADO) {
            Some(v) => Aviso::ParBorrado { vdev: o32(v, 0), mac: mac_de(v, 4) },
            None => Aviso::Otro(id),
        },
        aviso::EXPULSADA => match cuerpo(e::EXPULSADA) {
            Some(v) => Aviso::Expulsada { mac: mac_de(v, 0) },
            None => Aviso::Otro(id),
        },
        aviso::GESTION => match (cuerpo(e::CABECERA_GESTION), cuerpo(ARREGLO_BYTES)) {
            (Some(v), Some(trama)) => {
                let largo = (o32(v, 16) as usize).min(trama.len());
                Aviso::Gestion {
                    canal: o32(v, 0),
                    snr: o32(v, 4),
                    tasa: o32(v, 8),
                    estado: o32(v, 20),
                    radio: o32(v, 60),
                    mhz: o32(v, 64),
                    trama: trama.get(..largo).unwrap_or_default().to_vec(),
                }
            }
            _ => Aviso::Otro(id),
        },
        aviso::GESTION_ENVIADA => match cuerpo(e::GESTION_ENVIADA) {
            Some(v) => Aviso::GestionEnviada { descriptor: o32(v, 0), estado: o32(v, 4) },
            None => Aviso::Otro(id),
        },
        aviso::REGION => {
            let Some(v) = cuerpo(e::REGION) else { return Aviso::Otro(id) };
            // {estado, phy, país, phys, código, dominio, radar, mapa, anchos×4,
            // reglas de 2,4 y de 5 GHz}.
            let pais = o32(v, 8).to_le_bytes();
            let mut reglas = Vec::new();
            for (etiqueta, arreglo) in tlv::recorrer(d) {
                if etiqueta != ARREGLO_ESTRUCTURAS {
                    continue;
                }
                for (_, r) in tlv::recorrer(arreglo).take(MAX_REGLAS.saturating_sub(reglas.len())) {
                    let (f, p, b) = (o32(r, 0), o32(r, 4), o32(r, 8));
                    reglas.push(Regla {
                        desde: f as u16,
                        hasta: (f >> 16) as u16,
                        ancho: p as u16,
                        potencia: (p >> 16) as u8,
                        banderas: b as u16,
                    });
                }
            }
            Aviso::Region { pais: [pais[0], pais[1]], estado: o32(v, 0), radar: o32(v, 24), reglas }
        }
        // {radio, modo, frecuencia, ancho, …}.
        aviso::RADAR => match cuerpo(e::RADAR) {
            Some(v) => Aviso::Radar { radio: o32(v, 0), mhz: o32(v, 8) as u16 },
            None => Aviso::Otro(id),
        },
        _ => Aviso::Otro(id),
    }
}
