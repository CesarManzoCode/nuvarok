//! Canales isócronos de LE (volumen 4, parte E): grupos CIG/CIS para audio
//! punto a punto, grupos BIG para difusión y sus datos por HCI.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::datos::{Lector, juntar};
use crate::hci::{Clase, Hci, evento, orden};

const CREAR_SINCRONIA_BIG: u16 = 0x206b;
const TERMINAR_SINCRONIA_BIG: u16 = 0x206c;
const BIG_SINCRONIZADO: u8 = 0x1d;

#[derive(Clone, Copy, Debug, Default)]
pub struct ParamCis {
    pub cis_id: u8,
    /// SDU más grande del central al periférico y al revés.
    pub sdu_ida: u16,
    pub sdu_vuelta: u16,
    pub phy_ida: u8,
    pub phy_vuelta: u8,
    pub reenvios_ida: u8,
    pub reenvios_vuelta: u8,
}

#[derive(Clone, Debug, Default)]
pub struct ParamCig {
    pub cig_id: u8,
    /// Microsegundos entre SDU.
    pub intervalo_ida: u32,
    pub intervalo_vuelta: u32,
    pub exactitud_reloj: u8,
    pub empaquetado: u8,
    pub tramado: u8,
    /// Milisegundos de latencia de transporte.
    pub latencia_ida: u16,
    pub latencia_vuelta: u16,
    pub cis: Vec<ParamCis>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ParamBig {
    pub big: u8,
    /// El conjunto de anuncios periódicos que lo anuncia.
    pub anuncio: u8,
    pub cuantos: u8,
    pub intervalo: u32,
    pub sdu: u16,
    pub latencia: u16,
    pub reenvios: u8,
    pub phy: u8,
    pub empaquetado: u8,
    pub tramado: u8,
    /// El código de difusión, si va cifrado.
    pub codigo: Option<[u8; 16]>,
}

#[derive(Debug)]
pub enum EventoIso {
    /// El controlador creó el grupo y dio los enlaces de sus CIS.
    Cig { cig_id: u8, enlaces: Vec<u16> },
    /// Un central pide un CIS sobre un enlace.
    Pedido { acl: u16, cis: u16, cig_id: u8, cis_id: u8 },
    /// Hay CIS: latencias en µs, PDU más grandes e intervalo en unidades de
    /// 1,25 ms.
    Establecido { cis: u16, latencia_ida: u32, latencia_vuelta: u32, pdu_ida: u16, pdu_vuelta: u16, intervalo: u16 },
    Difundiendo { big: u8, bis: Vec<u16> },
    Sincronizado { big: u8, bis: Vec<u16> },
    Cerrado { cis: u16, motivo: u8 },
    Fallo { que: &'static str, estado: u8 },
    Sdu { enlace: u16, secuencia: u16, marca: Option<u32>, estado: u8, datos: Vec<u8> },
}

struct Armando {
    largo: usize,
    secuencia: u16,
    marca: Option<u32>,
    estado: u8,
    datos: Vec<u8>,
}

/// Los enlaces isócronos abiertos y las SDU a medio armar.
#[derive(Default)]
pub struct Iso {
    enlaces: BTreeMap<u16, Option<Armando>>,
    /// Los que pidió el central y todavía no se establecen.
    pedidos: BTreeMap<u16, u16>,
    big_propio: Option<u8>,
}

fn tres(v: u32) -> [u8; 3] {
    let [a, b, c, _] = v.to_le_bytes();
    [a, b, c]
}

fn handles(l: &mut Lector) -> Vec<u16> {
    let n = l.u8().unwrap_or(0);
    (0..n).map_while(|_| l.u16()).map(|h| h & 0x0fff).collect()
}

impl Iso {
    pub fn olvidar_todo(&mut self) {
        self.enlaces.clear();
        self.pedidos.clear();
    }

    pub fn es(&self, enlace: u16) -> bool {
        self.enlaces.contains_key(&enlace)
    }

    fn abrir(&mut self, hci: &mut Hci, enlace: u16) {
        hci.abrir_enlace(enlace, Clase::Iso);
        self.enlaces.insert(enlace, None);
    }

    pub fn crear_cig(hci: &mut Hci, p: &ParamCig) {
        let mut d = juntar(&[
            &[p.cig_id],
            &tres(p.intervalo_ida),
            &tres(p.intervalo_vuelta),
            &[p.exactitud_reloj, p.empaquetado, p.tramado],
            &p.latencia_ida.to_le_bytes(),
            &p.latencia_vuelta.to_le_bytes(),
            &[p.cis.len().min(31) as u8],
        ]);
        for c in p.cis.iter().take(31) {
            d.push(c.cis_id);
            d.extend_from_slice(&c.sdu_ida.to_le_bytes());
            d.extend_from_slice(&c.sdu_vuelta.to_le_bytes());
            d.extend_from_slice(&[c.phy_ida, c.phy_vuelta, c.reenvios_ida, c.reenvios_vuelta]);
        }
        hci.mandar(orden::LE_SET_CIG_PARAMETERS, &d);
    }

    /// Crea los CIS: pares `(cis, acl)`.
    pub fn crear_cis(&mut self, hci: &mut Hci, pares: &[(u16, u16)]) {
        let mut d = Vec::from([pares.len().min(31) as u8]);
        for &(cis, acl) in pares.iter().take(31) {
            d.extend_from_slice(&cis.to_le_bytes());
            d.extend_from_slice(&acl.to_le_bytes());
            self.pedidos.insert(cis, acl);
        }
        hci.mandar(orden::LE_CREATE_CIS, &d);
    }

    pub fn aceptar(&mut self, hci: &mut Hci, cis: u16) {
        hci.mandar(orden::LE_ACCEPT_CIS, &cis.to_le_bytes());
    }

    pub fn rechazar(&mut self, hci: &mut Hci, cis: u16, motivo: u8) {
        self.pedidos.remove(&cis);
        hci.mandar(orden::LE_REJECT_CIS, &juntar(&[&cis.to_le_bytes(), &[motivo]]));
    }

    pub fn quitar_cig(hci: &mut Hci, cig_id: u8) {
        hci.mandar(orden::LE_REMOVE_CIG, &[cig_id]);
    }

    pub fn crear_big(&mut self, hci: &mut Hci, p: &ParamBig) {
        let codigo = p.codigo.unwrap_or_default();
        let d = juntar(&[
            &[p.big, p.anuncio, p.cuantos],
            &tres(p.intervalo),
            &p.sdu.to_le_bytes(),
            &p.latencia.to_le_bytes(),
            &[p.reenvios, p.phy, p.empaquetado, p.tramado, u8::from(p.codigo.is_some())],
            &codigo,
        ]);
        self.big_propio = Some(p.big);
        hci.mandar(orden::LE_CREATE_BIG, &d);
    }

    pub fn terminar_big(&mut self, hci: &mut Hci, big: u8, motivo: u8) {
        self.big_propio = None;
        hci.mandar(orden::LE_TERMINATE_BIG, &[big, motivo]);
    }

    /// Se sincroniza a una difusión ajena, ya sincronizado a sus anuncios
    /// periódicos (`sincronia`). `plazo` en unidades de 10 ms.
    pub fn sincronizar_big(
        hci: &mut Hci,
        big: u8,
        sincronia: u16,
        codigo: Option<[u8; 16]>,
        plazo: u16,
        bis: &[u8],
    ) {
        let c = codigo.unwrap_or_default();
        let mut d = juntar(&[
            &[big],
            &sincronia.to_le_bytes(),
            &[u8::from(codigo.is_some())],
            &c,
            &[0],
            &plazo.to_le_bytes(),
            &[bis.len().min(31) as u8],
        ]);
        d.extend(bis.iter().take(31));
        hci.mandar(CREAR_SINCRONIA_BIG, &d);
    }

    pub fn dejar_big(hci: &mut Hci, big: u8) {
        hci.mandar(TERMINAR_SINCRONIA_BIG, &[big]);
    }

    /// Pone o quita la ruta de datos por HCI de un CIS o BIS. `salida`: del
    /// controlador al anfitrión. `codec` son los 5 bytes del identificador.
    pub fn ruta(hci: &mut Hci, enlace: u16, salida: bool, codec: [u8; 5], retardo_us: u32, ajustes: &[u8]) {
        let n = ajustes.len().min(200);
        let d = juntar(&[
            &enlace.to_le_bytes(),
            &[u8::from(salida), 0],
            &codec,
            &tres(retardo_us),
            &[n as u8],
            &ajustes[..n],
        ]);
        hci.mandar(orden::LE_SETUP_ISO_PATH, &d);
    }

    /// El estado y los handles que devolvió `LE_Set_CIG_Parameters`.
    pub fn cig_creado(&mut self, datos: &[u8]) -> EventoIso {
        let mut l = Lector::nuevo(datos);
        let estado = l.u8().unwrap_or(0x1f);
        if estado != 0 {
            return EventoIso::Fallo { que: "crear el grupo isócrono", estado };
        }
        let cig_id = l.u8().unwrap_or(0);
        let n = l.u8().unwrap_or(0);
        let enlaces = (0..n).map_while(|_| l.u16()).map(|h| h & 0x0fff).collect();
        EventoIso::Cig { cig_id, enlaces }
    }

    /// Un evento LE de los canales isócronos; `None` si no lo es.
    pub fn evento_le(&mut self, hci: &mut Hci, sub: u8, datos: &[u8]) -> Option<EventoIso> {
        let mut l = Lector::nuevo(datos);
        match sub {
            evento::le::CIS_REQUEST => {
                let (acl, cis, cig_id, cis_id) = (l.u16()?, l.u16()?, l.u8()?, l.u8()?);
                self.pedidos.insert(cis, acl);
                Some(EventoIso::Pedido { acl, cis, cig_id, cis_id })
            }
            evento::le::CIS_ESTABLISHED => {
                let estado = l.u8()?;
                let cis = l.u16()? & 0x0fff;
                self.pedidos.remove(&cis);
                if estado != 0 {
                    return Some(EventoIso::Fallo { que: "establecer el canal isócrono", estado });
                }
                l.bytes(6)?;
                let (latencia_ida, latencia_vuelta) = (l.u24()?, l.u24()?);
                l.bytes(7)?;
                let (pdu_ida, pdu_vuelta, intervalo) = (l.u16()?, l.u16()?, l.u16()?);
                self.abrir(hci, cis);
                Some(EventoIso::Establecido { cis, latencia_ida, latencia_vuelta, pdu_ida, pdu_vuelta, intervalo })
            }
            evento::le::CREATE_BIG_COMPLETE => {
                let (estado, big) = (l.u8()?, l.u8()?);
                if estado != 0 {
                    return Some(EventoIso::Fallo { que: "difundir", estado });
                }
                l.bytes(15)?;
                let bis = handles(&mut l);
                for &b in &bis {
                    self.abrir(hci, b);
                }
                Some(EventoIso::Difundiendo { big, bis })
            }
            BIG_SINCRONIZADO => {
                let (estado, big) = (l.u8()?, l.u8()?);
                if estado != 0 {
                    return Some(EventoIso::Fallo { que: "sincronizarse a la difusión", estado });
                }
                l.bytes(11)?;
                let bis = handles(&mut l);
                for &b in &bis {
                    self.abrir(hci, b);
                }
                Some(EventoIso::Sincronizado { big, bis })
            }
            _ => None,
        }
    }

    pub fn desconectado(&mut self, hci: &mut Hci, enlace: u16, motivo: u8) -> Option<EventoIso> {
        self.enlaces.remove(&enlace)?;
        hci.cerrar_enlace(enlace);
        Some(EventoIso::Cerrado { cis: enlace, motivo })
    }

    /// Da por cerrado un BIS: al terminar un BIG no hay aviso de desconexión.
    pub fn olvidar(&mut self, hci: &mut Hci, enlace: u16) {
        if self.enlaces.remove(&enlace).is_some() {
            hci.cerrar_enlace(enlace);
        }
    }

    /// Un paquete de datos isócronos; devuelve la SDU cuando está entera.
    pub fn recibir(&mut self, datos: &[u8]) -> Option<EventoIso> {
        let mut l = Lector::nuevo(datos);
        let cabeza = l.u16()?;
        let largo = usize::from(l.u16()? & 0x3fff);
        let (enlace, marca_pb, con_hora) = (cabeza & 0x0fff, cabeza >> 12 & 3, cabeza & 0x4000 != 0);
        let mut l = Lector::nuevo(l.bytes(largo)?);
        let lugar = self.enlaces.get_mut(&enlace)?;
        // 0: primer trozo; 1: sigue; 2: entera; 3: último.
        if marca_pb == 0 || marca_pb == 2 {
            let marca = if con_hora { Some(l.u32()?) } else { None };
            let secuencia = l.u16()?;
            let info = l.u16()?;
            *lugar = Some(Armando {
                largo: usize::from(info & 0x0fff),
                secuencia,
                marca,
                estado: (info >> 14) as u8,
                datos: l.resto().to_vec(),
            });
        } else {
            let a = lugar.as_mut()?;
            if a.datos.len() + l.quedan() > a.largo {
                *lugar = None;
                return None;
            }
            a.datos.extend_from_slice(l.resto());
        }
        if marca_pb < 2 {
            return None;
        }
        let a = lugar.take()?;
        (a.datos.len() == a.largo).then_some(EventoIso::Sdu {
            enlace,
            secuencia: a.secuencia,
            marca: a.marca,
            estado: a.estado,
            datos: a.datos,
        })
    }
}
