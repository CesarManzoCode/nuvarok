//! El WMI de ath10k en sus tres idiomas: el de etiquetas (TLV, 6174 y 9377),
//! el 10.2.4 (988x) y el 10.4 (99x0, 9984 y 9888). Aquí se arman las órdenes y
//! se leen los avisos; no se habla con el chip.

use alloc::vec::Vec;

use controlador::familias::wifi::Mac;
use qualcomm_wifi::le::{Armado, o32};
use qualcomm_wifi::tlv;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialecto {
    Tlv,
    DiezDos,
    DiezCuatro,
}

/// Una orden: identificador y cuerpo (sin la cabecera WMI).
pub struct Orden {
    pub id: u32,
    pub datos: Vec<u8>,
}

/// Identificadores de orden de cada idioma.
struct Ids {
    iniciar: u32,
    buscar: u32,
    parar_busqueda: u32,
    canales: u32,
    region: u32,
    ajuste_radio: u32,
    vdev_crear: u32,
    vdev_borrar: u32,
    vdev_arrancar: u32,
    vdev_rearrancar: u32,
    vdev_subir: u32,
    vdev_parar: u32,
    vdev_bajar: u32,
    vdev_ajuste: u32,
    clave: u32,
    par_crear: u32,
    par_borrar: u32,
    par_vaciar: u32,
    par_ajuste: u32,
    par_asociar: u32,
    enviar_baliza: u32,
    ahorro_modo: u32,
    ahorro_ajuste: u32,
    ahorro_par: u32,
    edca: u32,
    suspender: u32,
}

const TLV: Ids = Ids {
    iniciar: 0x1,
    buscar: 0x3001,
    parar_busqueda: 0x3002,
    canales: 0x3003,
    region: 0x4001,
    ajuste_radio: 0x4003,
    vdev_crear: 0x5001,
    vdev_borrar: 0x5002,
    vdev_arrancar: 0x5003,
    vdev_rearrancar: 0x5004,
    vdev_subir: 0x5005,
    vdev_parar: 0x5006,
    vdev_bajar: 0x5007,
    vdev_ajuste: 0x5008,
    clave: 0x5009,
    par_crear: 0x6001,
    par_borrar: 0x6002,
    par_vaciar: 0x6003,
    par_ajuste: 0x6004,
    par_asociar: 0x6005,
    enviar_baliza: 0x7002,
    ahorro_modo: 0x9001,
    ahorro_ajuste: 0x9002,
    ahorro_par: 0xe001,
    edca: 0x500d,
    suspender: 0x11001,
};

const DIEZ_DOS: Ids = Ids {
    iniciar: 0xa000,
    buscar: 0x9000,
    parar_busqueda: 0x9001,
    canales: 0x9002,
    region: 0x9004,
    ajuste_radio: 0x9006,
    vdev_crear: 0x9010,
    vdev_borrar: 0x9011,
    vdev_arrancar: 0x9012,
    vdev_rearrancar: 0x9013,
    vdev_subir: 0x9014,
    vdev_parar: 0x9015,
    vdev_bajar: 0x9016,
    vdev_ajuste: 0x9019,
    clave: 0x901a,
    par_crear: 0x901c,
    par_borrar: 0x901d,
    par_vaciar: 0x901e,
    par_ajuste: 0x901f,
    par_asociar: 0x9020,
    enviar_baliza: 0x9057,
    ahorro_modo: 0x9030,
    ahorro_ajuste: 0x9031,
    ahorro_par: 0x9043,
    edca: 0x9009,
    suspender: 0x904b,
};

const DIEZ_CUATRO: Ids = Ids {
    iniciar: 0xa000,
    buscar: 0x9000,
    parar_busqueda: 0x9001,
    canales: 0x9002,
    region: 0x9006,
    ajuste_radio: 0x9008,
    vdev_crear: 0x9013,
    vdev_borrar: 0x9014,
    vdev_arrancar: 0x9015,
    vdev_rearrancar: 0x9016,
    vdev_subir: 0x9017,
    vdev_parar: 0x9018,
    vdev_bajar: 0x9019,
    vdev_ajuste: 0x901c,
    clave: 0x901d,
    par_crear: 0x9022,
    par_borrar: 0x9023,
    par_vaciar: 0x9024,
    par_ajuste: 0x9025,
    par_asociar: 0x9026,
    enviar_baliza: 0x902d,
    ahorro_modo: 0x9039,
    ahorro_ajuste: 0x903a,
    ahorro_par: 0x904d,
    edca: 0x900b,
    suspender: 0x9055,
};

/// Ajustes de vdev.
pub mod vdev_ajuste {
    pub const RTS: u32 = 0x1;
    pub const FRAGMENTACION: u32 = 0x2;
    pub const INTERVALO_BALIZA: u32 = 0x3;
    pub const ESCUCHA: u32 = 0x4;
    pub const RANURA: u32 = 0x7;
    pub const PREAMBULO: u32 = 0x8;
    pub const DTIM: u32 = 0xd;
}

/// Ajustes del radio.
pub mod radio_ajuste {
    pub const CADENAS_TX: u32 = 0x1;
    pub const CADENAS_RX: u32 = 0x2;
    pub const POTENCIA_2G: u32 = 0x3;
    pub const POTENCIA_5G: u32 = 0x4;
}

/// Ajustes de par.
pub mod par_ajuste {
    pub const AUTORIZADO: u32 = 0x3;
}

pub const TIPO_AP: u32 = 1;
pub const TIPO_ESTACION: u32 = 2;
pub const TIPO_MONITOR: u32 = 4;

/// Banderas de asociación.
pub mod par_bandera {
    pub const AUTORIZADO: u32 = 0x1;
    pub const QOS: u32 = 0x2;
    pub const FALTA_4_VIAS: u32 = 0x4;
    pub const APSD: u32 = 0x800;
    pub const HT: u32 = 0x1000;
    pub const ANCHO_40: u32 = 0x2000;
    pub const STBC: u32 = 0x8000;
    pub const LDPC: u32 = 0x1_0000;
    pub const VHT: u32 = 0x200_0000;
    pub const ANCHO_80: u32 = 0x400_0000;
    pub const VHT_2G: u32 = 0x800_0000;
    pub const PMF: u32 = 0x1000_0000;
    pub const ANCHO_160: u32 = 0x2000_0000;
    /// En el idioma TLV, la de PMF es otra y no existe la de VHT en 2,4 GHz.
    pub const PMF_TLV: u32 = 0x800_0000;
}

/// Banderas de canal.
pub mod canal_bandera {
    pub const HT40_ARRIBA: u32 = 0x40;
    pub const PASIVO: u32 = 0x80;
    pub const ADHOC: u32 = 0x100;
    pub const RADAR: u32 = 0x400;
    pub const HT: u32 = 0x800;
    pub const VHT: u32 = 0x1000;
}

/// Modos de la capa física.
pub mod modo_fisico {
    pub const A: u8 = 0x0;
    pub const G: u8 = 0x1;
    pub const B: u8 = 0x2;
    pub const HT20_5: u8 = 0x4;
    pub const HT20_2: u8 = 0x5;
    pub const HT40_5: u8 = 0x6;
    pub const HT40_2: u8 = 0x7;
    pub const VHT20: u8 = 0x8;
    pub const VHT40: u8 = 0x9;
    pub const VHT80: u8 = 0xa;
    pub const VHT20_2: u8 = 0xb;
    pub const VHT40_2: u8 = 0xc;
    pub const VHT80_80: u8 = 0xe;
    pub const VHT160: u8 = 0xf;
}

/// Un canal como se lo describe al firmware.
#[derive(Clone, Copy, Default)]
pub struct CanalFw {
    pub mhz: u16,
    pub centro: u16,
    pub centro2: u16,
    pub modo: u8,
    pub banderas: u32,
    /// En medios dBm.
    pub potencia: u8,
}

impl CanalFw {
    fn bytes(&self, a: &mut Armado) {
        a.u32(u32::from(self.mhz)).u32(u32::from(self.centro)).u32(u32::from(self.centro2));
        a.u32(u32::from(self.modo) | self.banderas);
        // {mínima, máxima, reglamentaria, clase} y {antena, máxima de envío}.
        a.u8(0).u8(self.potencia).u8(self.potencia).u8(0);
        a.u8(0).u8(self.potencia).u16(0);
    }
}

/// Con qué se asocia un par.
#[derive(Default)]
pub struct Asociado {
    pub vdev: u32,
    pub mac: Mac,
    pub aid: u32,
    pub banderas: u32,
    pub capacidades: u32,
    pub escucha: u32,
    pub ht: u32,
    pub max_mpdu: u32,
    pub densidad: u32,
    pub tasas_capacidad: u32,
    /// En unidades de 500 kbit/s, con el bit 7 en las CCK.
    pub legadas: Vec<u8>,
    pub mcs: Vec<u8>,
    pub flujos: u32,
    pub vht: u32,
    pub modo: u8,
    pub vht_rx_max: u32,
    pub vht_rx_mapa: u32,
    pub vht_tx_max: u32,
    pub vht_tx_mapa: u32,
}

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

/// El identificador de búsqueda que lleva el prefijo de las del equipo.
const ID_BUSQUEDA: u32 = 0xa000;
const PETICION_BUSQUEDA: u32 = 0xa001;

fn mac8(a: &mut Armado, m: &Mac) {
    a.mac(m);
}

fn bytes_de_tasas(t: &[u8]) -> Vec<u8> {
    let mut v = t.to_vec();
    v.resize(t.len().next_multiple_of(4), 0);
    v
}

impl Dialecto {
    fn ids(self) -> &'static Ids {
        match self {
            Dialecto::Tlv => &TLV,
            Dialecto::DiezDos => &DIEZ_DOS,
            Dialecto::DiezCuatro => &DIEZ_CUATRO,
        }
    }

    /// Una orden de estructura plana; en TLV va envuelta en su etiqueta.
    fn plana(self, id: u32, etiqueta: u16, cuerpo: Armado) -> Orden {
        let datos = match self {
            Dialecto::Tlv => {
                let mut t = tlv::Tlv(Armado::default());
                t.con(etiqueta, |a| {
                    a.bytes(&cuerpo.0);
                });
                t.terminar()
            }
            _ => cuerpo.0,
        };
        Orden { id, datos }
    }

    pub fn vdev_crear(self, vdev: u32, tipo: u32, mac: Mac) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev).u32(tipo).u32(0);
        mac8(&mut a, &mac);
        self.plana(self.ids().vdev_crear, 0x56, a)
    }

    pub fn vdev_borrar(self, vdev: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        self.plana(self.ids().vdev_borrar, 0x57, a)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn vdev_arrancar(self, vdev: u32, canal: &CanalFw, reinicio: bool, intervalo: u32, dtim: u32, ssid: &[u8], oculto: bool, pmf: bool) -> Orden {
        let id = if reinicio { self.ids().vdev_rearrancar } else { self.ids().vdev_arrancar };
        let ssid = ssid.get(..ssid.len().min(32)).unwrap_or_default();
        let mut fijo = Armado::default();
        fijo.u32(vdev).u32(1).u32(intervalo).u32(dtim);
        fijo.u32(u32::from(oculto) | u32::from(pmf) << 1);
        fijo.u32(ssid.len() as u32).fijo(ssid, 32);
        // Tasa y potencia de las balizas, descriptores de ausencia y HW ACK.
        fijo.u32(0).u32(0).u32(0).u32(0);
        if self == Dialecto::Tlv {
            let mut t = tlv::Tlv(Armado::default());
            t.con(0x58, |a| {
                a.bytes(&fijo.0);
            });
            t.con(0x50, |a| canal.bytes(a));
            t.con(tlv::ARREGLO_ESTRUCTURAS, |_| {});
            Orden { id, datos: t.terminar() }
        } else {
            let mut a = Armado::default();
            canal.bytes(&mut a);
            a.bytes(&fijo.0);
            // Sitio de los dos descriptores de ausencia.
            a.ceros(2 * 16);
            Orden { id, datos: a.0 }
        }
    }

    pub fn vdev_parar(self, vdev: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        self.plana(self.ids().vdev_parar, 0x5d, a)
    }

    pub fn vdev_bajar(self, vdev: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        self.plana(self.ids().vdev_bajar, 0x5e, a)
    }

    pub fn vdev_subir(self, vdev: u32, aid: u32, bssid: Mac) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev).u32(aid);
        mac8(&mut a, &bssid);
        self.plana(self.ids().vdev_subir, 0x5c, a)
    }

    pub fn vdev_ajuste(self, vdev: u32, que: u32, valor: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev).u32(que).u32(valor);
        self.plana(self.ids().vdev_ajuste, 0x5f, a)
    }

    pub fn ajuste_radio(self, que: u32, valor: u32) -> Orden {
        let mut a = Armado::default();
        if self == Dialecto::Tlv {
            a.u32(0);
        }
        a.u32(que).u32(valor);
        self.plana(self.ids().ajuste_radio, 0x52, a)
    }

    /// `edca` en el orden del aire: BE, BK, VI, VO, cada uno
    /// (cwmin, cwmax, aifs, txop, admisión).
    pub fn edca(self, vdev: u32, edca: &[(u32, u32, u32, u32, u32); 4]) -> Orden {
        let mut a = Armado::default();
        if self == Dialecto::Tlv {
            a.u32(vdev);
        }
        for &(cwmin, cwmax, aifs, txop, acm) in edca {
            if self == Dialecto::Tlv {
                a.u32(0);
            }
            a.u32(cwmin).u32(cwmax).u32(aifs).u32(txop).u32(acm).u32(0);
        }
        self.plana(self.ids().edca, 0xc7, a)
    }

    pub fn par_crear(self, vdev: u32, mac: Mac) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        mac8(&mut a, &mac);
        a.u32(0);
        self.plana(self.ids().par_crear, 0x61, a)
    }

    pub fn par_borrar(self, vdev: u32, mac: Mac) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        mac8(&mut a, &mac);
        self.plana(self.ids().par_borrar, 0x62, a)
    }

    pub fn par_vaciar(self, vdev: u32, mac: Mac, tids: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        mac8(&mut a, &mac);
        a.u32(tids);
        self.plana(self.ids().par_vaciar, 0x63, a)
    }

    pub fn par_ajuste(self, vdev: u32, mac: Mac, que: u32, valor: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        mac8(&mut a, &mac);
        a.u32(que).u32(valor);
        self.plana(self.ids().par_ajuste, 0x64, a)
    }

    pub fn par_asociar(self, p: &Asociado) -> Orden {
        let legadas = bytes_de_tasas(&p.legadas);
        let mcs = bytes_de_tasas(&p.mcs);
        let mut a = Armado::default();
        mac8(&mut a, &p.mac);
        a.u32(p.vdev).u32(1).u32(p.aid).u32(p.banderas).u32(p.capacidades).u32(p.escucha);
        a.u32(p.ht).u32(p.max_mpdu).u32(p.densidad).u32(p.tasas_capacidad);
        if self == Dialecto::Tlv {
            a.u32(p.flujos).u32(p.vht).u32(u32::from(p.modo));
            // Información HT (sin usar) y cuántas tasas de cada clase.
            a.u32(0).u32(0).u32(p.legadas.len() as u32).u32(p.mcs.len() as u32);
            let mut t = tlv::Tlv(Armado::default());
            t.con(0x65, |x| {
                x.bytes(&a.0);
            });
            t.bytes(&legadas);
            t.bytes(&mcs);
            t.con(0x66, |x| {
                x.u32(p.vht_rx_max).u32(p.vht_rx_mapa).u32(p.vht_tx_max).u32(p.vht_tx_mapa);
            });
            return Orden { id: self.ids().par_asociar, datos: t.terminar() };
        }
        // Dos juegos de tasas de 16 bytes como mucho (128 tasas en el formato
        // del firmware: 33 palabras).
        const PALABRAS: usize = 33;
        for (n, bytes) in [(p.legadas.len(), &legadas), (p.mcs.len(), &mcs)] {
            a.u32(n as u32).fijo(bytes, PALABRAS * 4);
        }
        a.u32(p.flujos).u32(p.vht).u32(u32::from(p.modo));
        a.u32(p.vht_rx_max).u32(p.vht_rx_mapa).u32(p.vht_tx_max).u32(p.vht_tx_mapa);
        // Máximo MCS y flujos, y la corrección de flujos a 160 MHz.
        a.u32(0);
        if self == Dialecto::DiezCuatro {
            a.u32(0);
        }
        Orden { id: self.ids().par_asociar, datos: a.0 }
    }

    /// `cifrado` en los códigos del firmware; con `clave` vacía la borra.
    #[allow(clippy::too_many_arguments)]
    pub fn clave(self, vdev: u32, par: Mac, indice: u32, banderas: u32, cifrado: u32, clave: &[u8], mic: u32, rsc: u64) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        mac8(&mut a, &par);
        a.u32(indice).u32(banderas).u32(cifrado);
        a.u64(rsc).u64(0).u64(0);
        a.ceros(32);
        // El largo incluye las claves del MIC.
        a.u32(clave.len() as u32).u32(mic).u32(mic);
        let mut relleno = clave.to_vec();
        relleno.resize(clave.len().next_multiple_of(4), 0);
        let datos = if self == Dialecto::Tlv {
            let mut t = tlv::Tlv(Armado::default());
            t.con(0x60, |x| {
                x.bytes(&a.0);
            });
            t.bytes(&relleno);
            t.terminar()
        } else {
            a.bytes(&relleno);
            a.0
        };
        Orden { id: self.ids().clave, datos }
    }

    pub fn buscar(self, b: &Busqueda<'_>) -> Orden {
        let pasiva = b.nombres.is_empty();
        let mut c = Armado::default();
        c.u32(ID_BUSQUEDA).u32(PETICION_BUSQUEDA).u32(b.vdev).u32(1);
        // Empezó, terminó, canal propio, canal ajeno, salió de él y descartada.
        c.u32(0x1 | 0x2 | 0x4 | 0x8 | 0x100 | 0x10);
        c.u32(b.activa_ms).u32(b.pasiva_ms).u32(50).u32(500).u32(0).u32(0).u32(0);
        c.u32(20_000).u32(5);
        // Estadística de canal, tasas CCK y OFDM, y sonda a todos o pasiva.
        let mut banderas = 0x10 | 0x4 | 0x8 | if pasiva { 0x1 } else { 0x2 };
        if self == Dialecto::Tlv {
            // En TLV el bit de filtrar respuestas a sondas va invertido.
            banderas ^= 0x20;
        }
        if b.mac != [0; 6] {
            banderas |= 0x1000;
        }
        c.u32(banderas);
        let canales: Vec<u32> = b.canales.iter().map(|&f| u32::from(f)).collect();
        let nombres: Vec<&[u8]> = b.nombres.iter().take(16).map(|n| n.get(..n.len().min(32)).unwrap_or_default()).collect();
        let destino = if b.bssid == [0; 6] { [0xff; 6] } else { b.bssid };
        let datos = match self {
            Dialecto::Tlv => {
                // Ráfaga, cuántos canales, BSSID, nombres, extra, sondas y MAC.
                c.u32(0).u32(canales.len() as u32).u32(1).u32(nombres.len() as u32).u32(b.extra.len() as u32).u32(3);
                mac8(&mut c, &b.mac);
                mac8(&mut c, &if b.mac == [0; 6] { [0; 6] } else { [0xff; 6] });
                let mut t = tlv::Tlv(Armado::default());
                t.con(0x4d, |a| {
                    a.bytes(&c.0);
                });
                t.u32s(&canales);
                t.con(tlv::ARREGLO_FIJAS, |a| {
                    for n in &nombres {
                        a.u32(n.len() as u32).fijo(n, 32);
                    }
                });
                t.con(tlv::ARREGLO_FIJAS, |a| mac8(a, &destino));
                let mut extra = b.extra.to_vec();
                extra.resize(b.extra.len().next_multiple_of(4), 0);
                t.bytes(&extra);
                t.terminar()
            }
            _ => {
                if self == Dialecto::DiezCuatro {
                    c.u32(0);
                }
                c.u32(1).u32(canales.len() as u32);
                for f in &canales {
                    c.u32(*f);
                }
                if !nombres.is_empty() {
                    c.u32(2).u32(nombres.len() as u32);
                    for n in &nombres {
                        c.u32(n.len() as u32).fijo(n, 32);
                    }
                }
                c.u32(3).u32(1);
                mac8(&mut c, &destino);
                if !b.extra.is_empty() {
                    c.u32(4).u32(b.extra.len() as u32).bytes(b.extra).alinear(4);
                }
                c.0
            }
        };
        Orden { id: self.ids().buscar, datos }
    }

    pub fn parar_busqueda(self) -> Orden {
        let mut a = Armado::default();
        // {petición, búsqueda, «solo esta», vdev}.
        a.u32(PETICION_BUSQUEDA).u32(ID_BUSQUEDA).u32(0).u32(0);
        self.plana(self.ids().parar_busqueda, 0x4e, a)
    }

    pub fn canales(self, lista: &[CanalFw]) -> Orden {
        let mut a = Armado::default();
        a.u32(lista.len() as u32);
        let datos = if self == Dialecto::Tlv {
            let mut t = tlv::Tlv(Armado::default());
            t.con(0x4f, |x| {
                x.bytes(&a.0);
            });
            t.con(tlv::ARREGLO_ESTRUCTURAS, |x| {
                let mut interna = tlv::Tlv(Armado::default());
                for c in lista {
                    interna.con(0x50, |y| c.bytes(y));
                }
                x.bytes(&interna.terminar());
            });
            t.terminar()
        } else {
            for c in lista {
                c.bytes(&mut a);
            }
            a.0
        };
        Orden { id: self.ids().canales, datos }
    }

    /// `regdomain` es el de la EEPROM; `ctl` los límites de conformidad.
    pub fn region(self, regdomain: u32, regd2: u32, regd5: u32, ctl2: u32, ctl5: u32) -> Orden {
        let mut a = Armado::default();
        if self == Dialecto::Tlv {
            a.u32(0);
        }
        a.u32(regdomain).u32(regd2).u32(regd5).u32(ctl2).u32(ctl5);
        if self != Dialecto::Tlv {
            // Dominio de radar: sin buscar radares.
            a.u32(0);
        }
        self.plana(self.ids().region, 0x51, a)
    }

    pub fn ahorro_modo(self, vdev: u32, activo: bool) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev).u32(u32::from(activo));
        self.plana(self.ids().ahorro_modo, 0x6c, a)
    }

    pub fn ahorro_ajuste(self, vdev: u32, que: u32, valor: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev).u32(que).u32(valor);
        self.plana(self.ids().ahorro_ajuste, 0x6d, a)
    }

    pub fn ahorro_par(self, vdev: u32, mac: Mac, que: u32, valor: u32) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev);
        mac8(&mut a, &mac);
        a.u32(que).u32(valor);
        self.plana(self.ids().ahorro_par, 0x82, a)
    }

    pub fn suspender(self) -> Orden {
        let mut a = Armado::default();
        if self == Dialecto::Tlv {
            a.u32(0);
        }
        a.u32(0);
        self.plana(self.ids().suspender, 0x73, a)
    }

    /// La baliza de un firmware 10.x: se le entrega por DMA cuando la pide.
    pub fn enviar_baliza(self, vdev: u32, largo: u32, bus: u32, fc: u16, dtim: bool, grupo: bool) -> Orden {
        let mut a = Armado::default();
        a.u32(vdev).u32(largo).u32(bus).u32(0).u32(u32::from(fc));
        a.u32(u32::from(dtim) | u32::from(grupo) << 1).u32(0);
        Orden { id: self.ids().enviar_baliza, datos: a.0 }
    }

    /// Plantilla de baliza (TLV con descarga de balizas).
    pub fn plantilla_baliza(self, vdev: u32, desplazamiento_tim: u32, baliza: &[u8]) -> Orden {
        let mut t = tlv::Tlv(Armado::default());
        t.con(0x67, |a| {
            a.u32(vdev).u32(desplazamiento_tim).u32(baliza.len() as u32);
        });
        t.con(0x69, |a| {
            a.u32(0).u32(0);
        });
        let mut b = baliza.to_vec();
        b.resize(baliza.len().next_multiple_of(4), 0);
        t.bytes(&b);
        Orden { id: 0x7003, datos: t.terminar() }
    }

    /// Una trama de gestión por WMI (solo TLV): los primeros 64 bytes van dentro
    /// y el chip lee la trama entera por DMA.
    pub fn gestion(self, vdev: u32, descriptor: u32, mhz: u32, bus: u64, trama: &[u8]) -> Orden {
        let dentro = trama.len().min(64).next_multiple_of(4);
        let mut copia = trama.get(..trama.len().min(64)).unwrap_or_default().to_vec();
        copia.resize(dentro, 0);
        let mut t = tlv::Tlv(Armado::default());
        t.con(0x1a6, |a| {
            a.u32(vdev).u32(descriptor).u32(mhz).u64(bus).u32(trama.len() as u32).u32(dentro as u32);
        });
        t.bytes(&copia);
        Orden { id: 0x7008, datos: t.terminar() }
    }

    /// La orden de inicio, con la memoria que el firmware pidió al equipo.
    pub fn iniciar(self, r: &Recursos, trozos: &[(u32, u32, u32)]) -> Orden {
        let memoria = |a: &mut Armado| {
            for &(peticion, bus, largo) in trozos {
                a.u32(peticion).u32(bus).u32(largo);
            }
        };
        let id = self.ids().iniciar;
        let mut c = Armado::default();
        match self {
            Dialecto::Tlv => {
                let par = if r.reordena_todo { 4 } else { 0 };
                for v in [4, r.pares, par, par, 2, r.tids, r.saltos, 0x7, 0x7, 0x64, 0x64, 0x64, 0x28, 1, 4, 4, 4, 8, 0, 0, 0, 0x400, r.wds, 0, 0, 0, 0, 2, r.msdus, 2, 1, 0x20, 2, 5, 22, 6, 0, 1, 1, 0, 0, 0, 0] {
                    c.u32(v);
                }
                // El firmware puede confirmar juntas las tramas de gestión.
                c.u32(0x200);
                let mut t = tlv::Tlv(Armado::default());
                t.con(0x4a, |a| {
                    // Versión de la interfaz y su espacio de nombres.
                    a.u32(1 << 24).u32(53).u32(0x5f41_4351).u32(0x4c4d).u32(0).u32(0).u32(trozos.len() as u32);
                });
                t.con(0x4b, |a| {
                    a.bytes(&c.0);
                });
                t.con(tlv::ARREGLO_ESTRUCTURAS, |a| {
                    let mut interna = tlv::Tlv(Armado::default());
                    for &(peticion, bus, largo) in trozos {
                        interna.con(0x4c, |b| {
                            b.u32(peticion).u32(bus).u32(largo).u32(0);
                        });
                    }
                    a.bytes(&interna.terminar());
                });
                Orden { id, datos: t.terminar() }
            }
            Dialecto::DiezDos => {
                for v in [16, 144, 2, 256, 0x80, 0x7, 0x7, 0x64, 0x64, 0x64, 0x28, 1, 4, 2, 2, 8, 0, 0, 0, 0x400, 0x20, 0, 0, 1, 0, 0x590, 0] {
                    c.u32(v);
                }
                // Rasgos: recepción por lotes.
                c.u32(1 << 0);
                c.u32(trozos.len() as u32);
                memoria(&mut c);
                Orden { id, datos: c.0 }
            }
            Dialecto::DiezCuatro => {
                for v in [
                    16, r.pares, 0, 0, 0, 2, r.tids, 0x20, r.cadenas, r.cadenas, 0x64, 0x64, 0x64, 0x28, 1, 4, 3, 3, 8, 0, 0, 0, 0x400, 0x20, 1, 0, 1, 0, 3, r.msdus, 2, 0x10, 0, 0, 0, 0, 0, 1,
                    0, 0, 1, 0,
                ] {
                    c.u32(v);
                }
                c.u32(trozos.len() as u32);
                memoria(&mut c);
                Orden { id, datos: c.0 }
            }
        }
    }
}

/// Lo que cambia de un chip a otro en la orden de inicio.
pub struct Recursos {
    pub pares: u32,
    pub tids: u32,
    pub msdus: u32,
    pub saltos: u32,
    pub wds: u32,
    pub cadenas: u32,
    pub reordena_todo: bool,
}

/// Lo que anuncia el firmware al estar listo para configurarse.
#[derive(Default)]
pub struct Servicio {
    pub ht: u32,
    pub vht: u32,
    pub vht_mcs: u32,
    pub cadenas: u32,
    pub potencia_max: u32,
    pub regdomain: u32,
    pub mapa: Vec<u32>,
    /// (petición, tamaño de unidad, qué cuenta las unidades, unidades).
    pub memoria: Vec<(u32, u32, u32, u32)>,
}

impl Servicio {
    pub fn sabe(&self, bit: u32) -> bool {
        self.mapa.get(bit as usize / 32).is_some_and(|w| w & (1 << (bit % 32)) != 0)
    }
}

pub enum Aviso {
    ServicioListo(Servicio),
    Listo { mac: Mac, estado: u32 },
    Busqueda { tipo: u32, motivo: u32 },
    Canal { mhz: u32, banderas: u32, ruido: i32, ocupado: u32, ciclos: u32 },
    VdevArrancado { vdev: u32, estado: u32 },
    VdevParado { vdev: u32 },
    Expulsada { mac: Mac },
    Gestion { canal: u32, snr: u32, tasa: u32, estado: u32, trama: Vec<u8> },
    GestionEnviada { descriptor: u32, estado: u32 },
    Balizas { vdevs: u32 },
    Otro(u32),
}

fn mac_de(d: &[u8], i: usize) -> Mac {
    d.get(i..i.saturating_add(6)).and_then(|s| s.try_into().ok()).unwrap_or_default()
}

/// Memoria pedida al equipo, como mucho estas peticiones.
const MAX_PETICIONES: u32 = 16;

fn peticiones(d: &[u8], desde: usize, n: u32) -> Vec<(u32, u32, u32, u32)> {
    let mut v = Vec::new();
    for i in 0..n.min(MAX_PETICIONES) as usize {
        let b = desde + i * 16;
        if d.len() < b + 16 {
            break;
        }
        v.push((o32(d, b), o32(d, b + 4), o32(d, b + 8), o32(d, b + 12)));
    }
    v
}

impl Dialecto {
    /// Lee un aviso; `d` es el mensaje sin la cabecera WMI. `extendido` dice que
    /// las tramas de gestión traen la señal por antena.
    pub fn leer(self, id: u32, d: &[u8], extendido: bool) -> Aviso {
        match self {
            Dialecto::Tlv => leer_tlv(id, d),
            _ => self.leer_10(id, d, extendido),
        }
    }

    fn leer_10(self, id: u32, d: &[u8], extendido: bool) -> Aviso {
        match id {
            0x8000 => {
                let p = |i: usize| o32(d, i * 4);
                // El 10.4 usa la forma «main», con un dato más al principio y
                // otro antes de las peticiones de memoria.
                let (salto, mas) = if self == Dialecto::DiezCuatro { (1, 1) } else { (0, 0) };
                let base = 36 + salto + mas;
                Aviso::ServicioListo(Servicio {
                    mapa: (0..16).map(|i| p(4 + salto + i)).collect(),
                    cadenas: p(20 + salto),
                    ht: p(21 + salto),
                    vht: p(22 + salto),
                    vht_mcs: p(23 + salto),
                    potencia_max: p(25 + salto),
                    regdomain: p(26 + salto),
                    memoria: peticiones(d, (base + 2) * 4, p(base + 1)),
                })
            }
            0x8001 => Aviso::Listo { mac: mac_de(d, 8), estado: o32(d, 16) },
            0x9000 => Aviso::Busqueda { tipo: o32(d, 0), motivo: o32(d, 4) },
            0x9004 => Aviso::VdevArrancado { vdev: o32(d, 0), estado: o32(d, 12) },
            0x9007 => Aviso::VdevParado { vdev: o32(d, 0) },
            0x9008 => Aviso::Expulsada { mac: mac_de(d, 0) },
            0x9009 => Aviso::Balizas { vdevs: o32(d, 0) },
            0x900b => {
                let (canal, snr, tasa, largo, estado, inicio) = if self == Dialecto::DiezCuatro {
                    (o32(d, 0), o32(d, 4), o32(d, 12), o32(d, 20), o32(d, 24), 28)
                } else {
                    (o32(d, 0), o32(d, 4), o32(d, 8), o32(d, 16), o32(d, 20), if extendido { 40 } else { 24 })
                };
                let fin = inicio + (largo as usize).min(d.len().saturating_sub(inicio));
                Aviso::Gestion { canal, snr, tasa, estado, trama: d.get(inicio..fin).unwrap_or_default().to_vec() }
            }
            0x900c => Aviso::Canal { mhz: o32(d, 4), banderas: o32(d, 8), ruido: o32(d, 12) as i32, ocupado: o32(d, 16), ciclos: o32(d, 20) },
            _ => Aviso::Otro(id),
        }
    }
}

fn leer_tlv(id: u32, d: &[u8]) -> Aviso {
    let parte = |t: u16| tlv::buscar(d, t).unwrap_or_default();
    match id {
        0x1 => {
            let s = parte(0x20);
            let h = parte(0x21);
            let p = |i: usize| o32(s, i * 4);
            // {versión, abi (6), phy, fragmentos, cadenas, ht, vht, mcs,
            // potencias, sys, mínimo, baliza, memoria, canales, placa...}.
            let mapa = parte(tlv::ARREGLO_U32);
            let pedidos = parte(tlv::ARREGLO_ESTRUCTURAS);
            let mut memoria = Vec::new();
            for (_, m) in tlv::recorrer(pedidos).take(MAX_PETICIONES as usize) {
                memoria.push((o32(m, 0), o32(m, 4), o32(m, 8), o32(m, 12)));
            }
            Aviso::ServicioListo(Servicio {
                cadenas: p(9),
                ht: p(10),
                vht: p(11),
                vht_mcs: p(12),
                potencia_max: p(14),
                regdomain: o32(h, 0),
                mapa: mapa.chunks_exact(4).map(|c| o32(c, 0)).collect(),
                memoria,
            })
        }
        0x2 => {
            let s = parte(0x23);
            Aviso::Listo { mac: mac_de(s, 24), estado: o32(s, 32) }
        }
        0x3001 => {
            let s = parte(0x24);
            Aviso::Busqueda { tipo: o32(s, 0), motivo: o32(s, 4) }
        }
        0x4002 => {
            let s = parte(0x26);
            Aviso::Canal { mhz: o32(s, 4), banderas: o32(s, 8), ruido: o32(s, 12) as i32, ocupado: o32(s, 16), ciclos: o32(s, 20) }
        }
        0x5001 => {
            let s = parte(0x28);
            Aviso::VdevArrancado { vdev: o32(s, 0), estado: o32(s, 12) }
        }
        0x5002 => Aviso::VdevParado { vdev: o32(d, 4) },
        0x6001 => Aviso::Expulsada { mac: mac_de(parte(0x2b), 0) },
        0x7001 => {
            let h = parte(0x2c);
            let t = parte(tlv::ARREGLO_BYTES);
            let largo = (o32(h, 16) as usize).min(t.len());
            Aviso::Gestion {
                canal: o32(h, 0),
                snr: o32(h, 4),
                tasa: o32(h, 8),
                estado: o32(h, 20),
                trama: t.get(..largo).unwrap_or_default().to_vec(),
            }
        }
        0x7006 => {
            let s = parte(0x1a7);
            Aviso::GestionEnviada { descriptor: o32(s, 0), estado: o32(s, 4) }
        }
        _ => Aviso::Otro(id),
    }
}
