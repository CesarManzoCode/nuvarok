//! El camino de datos por un bus de mensajes (USB y SDIO, «alta latencia»): la
//! trama viaja dentro del mensaje HTT y lo recibido llega igual, sin anillos.

use alloc::vec::Vec;

use controlador::familias::wifi::{Trama, recibida};
use qualcomm_wifi::le::{Armado, o16, o32, u8_en};

use crate::htt::{AvisoHtt, TRAMA_GESTION};

const PEDIR_VERSION: u8 = 0x0;
const ENVIAR: u8 = 0x1;
const CONFIGURAR_ANILLO: u8 = 0x2;
const CONFIGURAR_AGREGACION: u8 = 0x5;

/// Envíos en curso que esperan confirmación.
const ENVIOS: usize = 64;
const RUIDO: i32 = -95;
/// Dónde empiezan los rangos de MPDU en una indicación: tras la cabecera, el
/// PPDU, el prefijo y el descriptor del firmware.
const RANGOS: usize = 52;

// Estados de un rango que se aceptan. «Sin autorizar» solo deja pasar el saludo
// de claves, que la pila ya filtra.
const ESTADO_BIEN: u8 = 1;
const ESTADO_SIN_AUTORIZAR: u8 = 6;
const ESTADO_MICHAEL_MAL: u8 = 9;

struct Envio {
    marca: u32,
    ocupado: bool,
}

pub struct Alta {
    envios: Vec<Envio>,
    ultimo: usize,
    pub descartadas: u64,
}

impl Default for Alta {
    fn default() -> Alta {
        Alta { envios: (0..ENVIOS).map(|_| Envio { marca: 0, ocupado: false }).collect(), ultimo: 0, descartadas: 0 }
    }
}

impl Alta {
    pub fn pedir_version() -> Vec<u8> {
        alloc::vec![PEDIR_VERSION, 0, 0, 0]
    }

    /// El firmware pide un anillo aunque no lo use: solo importa qué tramas
    /// entregar.
    pub fn configurar_anillo() -> Vec<u8> {
        let mut a = Armado::nuevo();
        a.u8(CONFIGURAR_ANILLO).u8(1).u16(0);
        a.u32(0).u32(0).u16(128).u16(2048);
        // La carga de cada MSDU, propias y de grupo.
        a.u16(1 << 1 | 1 << 10 | 1 << 11).u16(0).ceros(20);
        a.0
    }

    pub fn configurar_agregacion() -> Vec<u8> {
        alloc::vec![CONFIGURAR_AGREGACION, 64, 3]
    }

    pub fn hay_lugar(&self) -> bool {
        self.envios.iter().any(|e| !e.ocupado)
    }

    fn reservar(&mut self, marca: u32) -> Option<usize> {
        for i in 0..ENVIOS {
            let n = (self.ultimo + 1 + i) % ENVIOS;
            let e = self.envios.get_mut(n)?;
            if !e.ocupado {
                e.ocupado = true;
                e.marca = marca;
                self.ultimo = n;
                return Some(n);
            }
        }
        None
    }

    pub fn soltar(&mut self, id: usize) {
        if let Some(e) = self.envios.get_mut(id) {
            e.ocupado = false;
        }
    }

    /// El mensaje de una trama. Si `al_escribir`, el firmware la da por enviada
    /// sin confirmarla (salvo las de gestión), y no se reserva identificador.
    #[allow(clippy::too_many_arguments)]
    pub fn enviar(&mut self, trama: &[u8], vdev: u8, tid: u8, tipo: u8, cifrar: bool, marca: u32, al_escribir: bool) -> Option<(Option<usize>, Vec<u8>)> {
        let largo = u16::try_from(trama.len()).ok()?;
        let espera = !al_escribir || tipo == TRAMA_GESTION;
        let id = if espera { Some(self.reservar(marca)?) } else { None };
        // Con la cabecera 802.11 puesta.
        let mut banderas0 = 1 | tipo << 5;
        if !cifrar {
            banderas0 |= 1 << 2;
        }
        // vdev, TID y «confirmación aplazada»; con confirmaciones reducidas, la
        // de gestión la pide expresamente.
        let mut banderas1 = u16::from(vdev & 0x3f) | u16::from(tid & 0x1f) << 6 | 1 << 11;
        if al_escribir && espera {
            banderas1 |= 1 << 15;
        }
        let mut a = Armado::nuevo();
        a.u8(ENVIAR).u8(banderas0).u16(banderas1).u16(largo).u16(id.unwrap_or(0) as u16);
        // Sin fragmentos aparte y sin indicar el par.
        a.u32(0).u32(0xffff);
        a.bytes(trama);
        Some((id, a.0))
    }

    fn completar(&mut self, id: usize, bien: bool, v: &mut Vec<(u32, bool)>) {
        let Some(e) = self.envios.get_mut(id) else { return };
        if !e.ocupado {
            return;
        }
        e.ocupado = false;
        if e.marca != 0 {
            v.push((e.marca, bien));
        }
    }

    pub fn recibir(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) -> AvisoHtt {
        let Some(&tipo) = m.first() else { return AvisoHtt::Nada };
        match tipo {
            0x0 => AvisoHtt::Version { mayor: u8_en(m, 2).unwrap_or(0), menor: u8_en(m, 1).unwrap_or(0) },
            0x1 => {
                self.indicacion(m, mhz, tramas);
                AvisoHtt::Nada
            }
            0x7 => {
                let estado = u8_en(m, 1).unwrap_or(0) & 7;
                let n = usize::from(u8_en(m, 2).unwrap_or(0));
                let mut v = Vec::new();
                for i in 0..n {
                    if m.len() < 6 + 2 * i {
                        break;
                    }
                    self.completar(usize::from(o16(m, 4 + 2 * i)), estado == 0, &mut v);
                }
                AvisoHtt::Enviadas(v)
            }
            // Un fragmento: 16 bytes de aviso y dentro una indicación, con FCS.
            0xa => {
                if let Some(dentro) = m.len().checked_sub(4).and_then(|fin| m.get(16..fin)) {
                    self.fragmento(dentro, mhz, tramas);
                }
                AvisoHtt::Nada
            }
            0xe => {
                let mut v = Vec::new();
                self.completar(o32(m, 4) as usize, o32(m, 8) == 0, &mut v);
                AvisoHtt::Enviadas(v)
            }
            // Créditos del HTT: el signo en el bit 8 y la cuenta en los altos.
            0xf => {
                let palabra = o32(m, 0);
                let n = (palabra >> 16) as i32;
                AvisoHtt::Creditos(if palabra & 0x100 != 0 { -n } else { n })
            }
            _ => AvisoHtt::Nada,
        }
    }

    /// Lo común de una indicación: el descriptor, la trama y el estado. `None`
    /// si no trae trama.
    fn partes<'a>(m: &'a [u8]) -> Option<(&'a [u8], &'a [u8], u8)> {
        let rangos = usize::from(u8_en(m, 7)?);
        if rangos == 0 {
            return None;
        }
        // Bit 0 de la primera palabra del firmware: descartar.
        if u8_en(m, 48)? & 1 != 0 {
            return None;
        }
        let largo_descriptor = usize::from(u8_en(m, 50)?);
        let estado = u8_en(m, RANGOS + 1)?;
        let desde = RANGOS.checked_add(4 * rangos)?;
        let trama_desde = desde.checked_add(largo_descriptor)?;
        if largo_descriptor < 12 {
            return None;
        }
        Some((m.get(desde..trama_desde)?, m.get(trama_desde..)?, estado))
    }

    fn comun(m: &[u8], mhz: u16, datos: Vec<u8>) -> Trama {
        // Algunos firmware (SDIO) no miden la señal y ponen 0.
        let senal = match u8_en(m, 8) {
            Some(0) | None => 0,
            Some(v) => (RUIDO + i32::from(v)).clamp(-128, 0) as i8,
        };
        Trama { datos, mhz, senal, ruido: RUIDO as i8, ..Trama::default() }
    }

    fn fragmento(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) {
        let Some((descriptor, trama, _)) = Alta::partes(m) else { return };
        if trama.len() < 24 {
            self.descartadas += 1;
            return;
        }
        let mut t = Alta::comun(m, mhz, trama.to_vec());
        // Descifrada pero con su cabecera y su cola: las quita la pila, que lee
        // de ahí el número y la clave.
        if o32(descriptor, 0) & (1 << 12) != 0 {
            t.marcas |= recibida::DESCIFRADA;
        }
        tramas.push(t);
    }

    fn indicacion(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) {
        let Some((descriptor, trama, estado)) = Alta::partes(m) else { return };
        if !matches!(estado, ESTADO_BIEN | ESTADO_SIN_AUTORIZAR | ESTADO_MICHAEL_MAL) || trama.len() < 24 {
            self.descartadas += 1;
            return;
        }
        let tid = u8_en(m, 1).unwrap_or(0) & 0x1f;
        let mut datos = trama.to_vec();
        let mut marcas = 0;
        let mut pn = None;
        let mut indice_clave = None;
        // Llega descifrada y sin cabecera de cifrado ni MIC, con el bit de
        // protegida puesto. El número de paquete va en el descriptor y lo mira
        // la pila.
        if datos.get(1).is_some_and(|f| f & 0x40 != 0) {
            marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
            marcas |= if estado == ESTADO_MICHAEL_MAL { recibida::MICHAEL_MAL } else { recibida::MICHAEL_BIEN };
            let info = o32(descriptor, 0);
            indice_clave = Some(((info >> 17) & 0xff) as u8 >> 6);
            pn = Some(u64::from(o32(descriptor, 4)) | u64::from(o16(descriptor, 8)) << 32);
            if let Some(f) = datos.get_mut(1) {
                *f &= !0x40;
            }
        }
        reponer_qos(&mut datos, tid);
        let mut t = Alta::comun(m, mhz, datos);
        t.marcas = marcas;
        t.pn = pn;
        t.indice_clave = indice_clave;
        tramas.push(t);
    }
}

/// El firmware quita el campo de QoS: se repone con el TID para que cada uno
/// lleve su cuenta de números de paquete.
fn reponer_qos(t: &mut Vec<u8>, tid: u8) {
    let (Some(&fc0), Some(&fc1)) = (t.first(), t.get(1)) else { return };
    // Solo las de datos que no lo tengan.
    if fc0 & 0x8c != 0x08 || tid >= 16 {
        return;
    }
    let cabecera = if fc1 & 3 == 3 { 30 } else { 24 };
    if t.len() < cabecera {
        return;
    }
    if let Some(f) = t.get_mut(0) {
        *f |= 0x80;
    }
    t.splice(cabecera..cabecera, [tid, 0]);
}
