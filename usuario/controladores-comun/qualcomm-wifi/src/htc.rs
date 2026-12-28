//! HTC (*Host Target Communications*): la capa con que se le habla al firmware
//! sobre cualquier bus. Reparte en extremos (WMI, HTT…) y lleva la cuenta de
//! créditos. Sirve para ath6kl (cabecera de 6 bytes) y ath10k/11k/12k (de 8).

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::le::{Armado, o16, u8_en};

/// Servicios: `grupo << 8 | índice`.
pub const SERVICIO_WMI_CONTROL: u16 = 0x100;
pub const SERVICIO_WMI_DATOS_BE: u16 = 0x101;
pub const SERVICIO_WMI_DATOS_BK: u16 = 0x102;
pub const SERVICIO_WMI_DATOS_VI: u16 = 0x103;
pub const SERVICIO_WMI_DATOS_VO: u16 = 0x104;
pub const SERVICIO_HTT: u16 = 0x300;
pub const SERVICIO_PRUEBA: u16 = 0xfe00;

const MSG_LISTO: u16 = 1;
const MSG_CONECTAR: u16 = 2;
const MSG_CONECTADO: u16 = 3;
const MSG_LISTO_EQUIPO: u16 = 4;
const MSG_LISTO_EQUIPO_EXT: u16 = 5;

const BANDERA_ACTUALIZAR_CREDITOS: u8 = 0x01;
const BANDERA_COLA: u8 = 0x02;

const REGISTRO_CREDITOS: u8 = 1;

/// Extremos que puede haber.
const MAX_EXTREMOS: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
pub struct Extremo {
    pub servicio: u16,
    pub mensaje_max: u16,
    pub creditos: u16,
    secuencia: u8,
}

/// Lo que trae un mensaje recibido.
pub struct Recibido<'a> {
    pub extremo: u8,
    /// Sin cabecera ni cola de registros.
    pub datos: &'a [u8],
}

/// Lo que dijo el firmware al estar listo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Listo {
    pub creditos: u16,
    pub largo_credito: u16,
    pub max_extremos: u8,
}

pub struct Htc {
    /// 6 en ath6kl, 8 en los demás.
    cabecera: usize,
    extremos: [Extremo; MAX_EXTREMOS],
    pub listo: Listo,
}

impl Htc {
    /// `corta`: la variante de ath6kl.
    pub fn nuevo(corta: bool) -> Htc {
        let mut extremos = [Extremo::default(); MAX_EXTREMOS];
        // El 0 es el de control.
        extremos[0].mensaje_max = 256;
        Htc { cabecera: if corta { 6 } else { 8 }, extremos, listo: Listo::default() }
    }

    pub fn largo_cabecera(&self) -> usize {
        self.cabecera
    }

    pub fn extremo(&self, n: u8) -> Option<&Extremo> {
        self.extremos.get(usize::from(n))
    }

    /// Bytes de un mensaje con su cabecera para `datos` de largo.
    pub fn largo_de(&self, datos: usize) -> usize {
        datos.saturating_add(self.cabecera)
    }

    /// Cuántos créditos gasta un mensaje de `datos` bytes.
    pub fn costo(&self, datos: usize) -> u16 {
        let c = usize::from(self.listo.largo_credito.max(1));
        u16::try_from(self.largo_de(datos).div_ceil(c)).unwrap_or(u16::MAX)
    }

    /// Arma el mensaje para `extremo` y le descuenta los créditos (`Lleno` si no
    /// alcanzan). Con `pedir`, se le pide al firmware que los devuelva pronto.
    pub fn armar(&mut self, extremo: u8, datos: &[u8], sin_creditos: bool) -> Result<Vec<u8>, Fallo> {
        let costo = self.costo(datos.len());
        let cabecera = self.cabecera;
        let e = self.extremos.get_mut(usize::from(extremo)).filter(|e| extremo == 0 || e.servicio != 0).ok_or_else(|| {
            Fallo::protocolo(format!("HTC: el extremo {} no está conectado", extremo))
        })?;
        let mut pedir = false;
        if !sin_creditos && extremo != 0 {
            if e.creditos < costo {
                return Err(Fallo::nuevo(
                    controlador::fallo::Causa::Lleno,
                    format!("HTC: el extremo {} tiene {} créditos y hacen falta {}", extremo, e.creditos, costo),
                ));
            }
            e.creditos -= costo;
            // Que devuelva los créditos antes de quedarse sin ninguno.
            pedir = e.creditos < costo.saturating_mul(2);
        }
        let largo = u16::try_from(datos.len()).map_err(|_| Fallo::protocolo("HTC: mensaje de más de 64 KiB"))?;
        let mut m = Armado::nuevo();
        m.u8(extremo).u8(if pedir { BANDERA_ACTUALIZAR_CREDITOS } else { 0 }).u16(largo);
        m.u8(0).u8(e.secuencia);
        e.secuencia = e.secuencia.wrapping_add(1);
        if cabecera == 8 {
            m.u16(0);
        }
        m.bytes(datos);
        Ok(m.0)
    }

    /// Devuelve créditos gastados por un mensaje que no llegó a salir.
    pub fn devolver(&mut self, extremo: u8, creditos: u16) {
        if let Some(e) = self.extremos.get_mut(usize::from(extremo)) {
            e.creditos = e.creditos.saturating_add(creditos);
        }
    }

    /// Los créditos que el firmware retira.
    pub fn quitar(&mut self, extremo: u8, creditos: u16) {
        if let Some(e) = self.extremos.get_mut(usize::from(extremo)) {
            e.creditos = e.creditos.saturating_sub(creditos);
        }
    }

    /// Lee la cabecera y la cola de un mensaje recibido; suma los créditos que
    /// devuelva. `None` si no queda ningún dato.
    pub fn recibir<'a>(&mut self, m: &'a [u8]) -> Result<Option<Recibido<'a>>, Fallo> {
        let extremo = u8_en(m, 0).unwrap_or(0);
        let banderas = u8_en(m, 1).unwrap_or(0);
        let largo = usize::from(o16(m, 2));
        let fin = self.cabecera.checked_add(largo).filter(|&f| f <= m.len()).ok_or_else(|| {
            Fallo::protocolo(format!("HTC: un mensaje de {} bytes dice {} de datos", m.len(), largo))
        })?;
        let mut datos = &m[self.cabecera..fin];
        if banderas & BANDERA_COLA != 0 {
            let cola = usize::from(u8_en(m, 4).unwrap_or(0));
            let corte = datos.len().checked_sub(cola).ok_or_else(|| {
                Fallo::protocolo(format!("HTC: cola de {} bytes en un mensaje de {}", cola, datos.len()))
            })?;
            self.registros(&datos[corte..]);
            datos = &datos[..corte];
        }
        if datos.is_empty() {
            return Ok(None);
        }
        Ok(Some(Recibido { extremo, datos }))
    }

    /// Los registros de la cola: solo importan los créditos.
    fn registros(&mut self, mut r: &[u8]) {
        let cabecera = if self.cabecera == 8 { 4 } else { 2 };
        let informe = if self.cabecera == 8 { 4 } else { 2 };
        while r.len() >= cabecera {
            let id = r[0];
            let largo = usize::from(r[1]);
            let Some(cuerpo) = r.get(cabecera..cabecera + largo) else { return };
            if id == REGISTRO_CREDITOS {
                for c in cuerpo.chunks_exact(informe) {
                    self.devolver(c[0], u16::from(c[1]));
                }
            }
            r = &r[cabecera + largo..];
        }
    }

    /// El mensaje «listo» del firmware (datos del extremo 0).
    pub fn leer_listo(&mut self, m: &[u8]) -> Result<(), Fallo> {
        if o16(m, 0) != MSG_LISTO || m.len() < 7 {
            return Err(Fallo::protocolo(format!("HTC: se esperaba «listo» y llegó el mensaje {} de {} bytes", o16(m, 0), m.len())));
        }
        self.listo = Listo { creditos: o16(m, 2), largo_credito: o16(m, 4), max_extremos: m[6] };
        if self.listo.largo_credito == 0 || self.listo.creditos == 0 {
            return Err(Fallo::protocolo(format!(
                "HTC: el firmware ofrece {} créditos de {} bytes",
                self.listo.creditos, self.listo.largo_credito
            )));
        }
        Ok(())
    }

    /// El pedido de conexión con `servicio`. Con `sin_flujo`, sin créditos.
    pub fn pedir_servicio(&mut self, servicio: u16, asignados: u16, sin_flujo: bool) -> Result<Vec<u8>, Fallo> {
        let mut banderas = 0u16;
        if sin_flujo {
            banderas |= 1 << 3;
        }
        banderas |= asignados.min(0xff) << 8;
        let mut m = Armado::nuevo();
        m.u16(MSG_CONECTAR).u16(servicio).u16(banderas).u16(0);
        self.armar(0, &m.0, true)
    }

    /// La contestación a `pedir_servicio`: devuelve el extremo que asignó.
    pub fn leer_conectado(&mut self, m: &[u8], servicio: u16, asignados: u16) -> Result<u8, Fallo> {
        if o16(m, 0) != MSG_CONECTADO || m.len() < 8 {
            return Err(Fallo::protocolo(format!("HTC: se esperaba la conexión del servicio {:#x} y llegó el mensaje {}", servicio, o16(m, 0))));
        }
        let (quien, estado, extremo) = (o16(m, 2), m[4], m[5]);
        if quien != servicio || estado != 0 {
            return Err(Fallo::protocolo(format!("HTC: el firmware rechazó el servicio {:#x} (servicio {:#x}, estado {})", servicio, quien, estado)));
        }
        let e = self
            .extremos
            .get_mut(usize::from(extremo))
            .filter(|_| extremo != 0)
            .ok_or_else(|| Fallo::protocolo(format!("HTC: extremo {} para el servicio {:#x}", extremo, servicio)))?;
        *e = Extremo { servicio, mensaje_max: o16(m, 6), creditos: asignados, secuencia: 0 };
        Ok(extremo)
    }

    /// El aviso de que el equipo terminó de conectar. Con `extendido`, el que
    /// lleva banderas (ath10k/11k/12k con firmware nuevo, y ath6kl ≥ 2.1).
    pub fn completar(&mut self, extendido: bool, banderas: u32) -> Result<Vec<u8>, Fallo> {
        let mut m = Armado::nuevo();
        if extendido {
            m.u16(MSG_LISTO_EQUIPO_EXT);
            if self.cabecera == 8 {
                m.u16(0);
            }
            m.u32(banderas).u8(0).ceros(3);
        } else {
            m.u16(MSG_LISTO_EQUIPO);
        }
        self.armar(0, &m.0, true)
    }
}
