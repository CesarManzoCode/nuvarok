//! El reparto de las conexiones de datos sobre un solo par de tubos. Dos
//! dibujos, según diga el equipo: «ligero» (un paquete por bloque, ADGH) o
//! agrupado (bloques ADB con tablas ADTH). Las órdenes abren cada sesión.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

const ADGH: u32 = 0x4847_4441;
const ADBH: u32 = 0x4842_4441;
const ADTH: u32 = 0x4854_4441;
const ACBH: u32 = 0x4842_4341;
const CMDH: u32 = 0x4844_4d43;
const QLTH: u32 = 0x4854_4c51;
const FCTH: u32 = 0x4854_4346;

const ABRIR: u32 = 1;
const ABRIR_RESPUESTA: u32 = 2;
const CONTROL_FLUJO: u32 = 5;

pub const SESIONES: usize = 8;
/// El relleno delante de cada paquete que se pide en la bajada.
const RELLENO: usize = 16;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Estado {
    #[default]
    Cerrada,
    Pedida,
    Abierta,
}

#[derive(Clone, Copy, Default)]
struct Sesion {
    estado: Estado,
    relleno_subida: usize,
    frenada: bool,
    creditos: i64,
}

#[derive(Default)]
pub struct Mux {
    pub agrupa: bool,
    pub por_creditos: bool,
    sesiones: [Sesion; SESIONES],
    transaccion: u32,
    secuencia_datos: u16,
    secuencia_ordenes: u16,
    /// Órdenes y avisos por mandar.
    pub salida: VecDeque<Vec<u8>>,
}

fn u16_en(d: &[u8], en: usize) -> Option<u16> {
    d.get(en..en.checked_add(2)?)?.try_into().ok().map(u16::from_le_bytes)
}

fn u32_en(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

fn mas32(d: &mut Vec<u8>, v: u32) {
    d.extend_from_slice(&v.to_le_bytes());
}

impl Mux {
    pub fn nuevo(agrupa: bool, por_creditos: bool) -> Mux {
        Mux { agrupa, por_creditos, ..Mux::default() }
    }

    fn orden(&mut self, tipo: u32, sesion: u8, transaccion: u32, parametros: &[u8]) {
        let mut d = Vec::new();
        if self.agrupa {
            // Cabecera del bloque de órdenes y una orden.
            let largo = 20 + parametros.len();
            mas32(&mut d, ACBH);
            d.extend_from_slice(&[0, 0]);
            d.extend_from_slice(&self.secuencia_ordenes.to_le_bytes());
            self.secuencia_ordenes = self.secuencia_ordenes.wrapping_add(1);
            mas32(&mut d, 16);
            mas32(&mut d, 16);
            mas32(&mut d, CMDH);
            d.extend_from_slice(&(largo as u16).to_le_bytes());
            d.extend_from_slice(&[sesion, 0]);
            mas32(&mut d, 0);
        } else {
            let largo = 16 + parametros.len();
            mas32(&mut d, CMDH);
            d.extend_from_slice(&(largo as u16).to_le_bytes());
            d.extend_from_slice(&[sesion, 0]);
        }
        mas32(&mut d, tipo);
        mas32(&mut d, transaccion);
        d.extend_from_slice(parametros);
        self.salida.push_back(d);
    }

    /// `true` si la sesión ya se puede usar; si no, la pide.
    pub fn abierta(&mut self, sesion: u8) -> bool {
        let Some(s) = self.sesiones.get_mut(usize::from(sesion)) else { return false };
        match s.estado {
            Estado::Abierta => true,
            Estado::Pedida => false,
            Estado::Cerrada => {
                s.estado = Estado::Pedida;
                let mut p = [0u8; 8];
                p[4] = RELLENO as u8;
                let t = self.transaccion;
                self.transaccion = t.wrapping_add(1);
                self.orden(ABRIR, sesion, t, &p);
                false
            }
        }
    }

    pub fn cerrar(&mut self) {
        self.sesiones = [Sesion::default(); SESIONES];
        self.salida.clear();
    }

    fn respuesta(&mut self, d: &[u8], en: usize, parametros: usize) {
        let (Some(tipo), Some(&sesion), Some(t)) = (
            u32_en(d, en + if self.agrupa { 12 } else { 8 }),
            d.get(en + 6),
            u32_en(d, en + if self.agrupa { 16 } else { 12 }),
        ) else {
            return;
        };
        let p = en + parametros;
        let largo = u16_en(d, en + 4).map_or(0, usize::from);
        match tipo {
            ABRIR_RESPUESTA => {
                if let Some(s) = self.sesiones.get_mut(usize::from(sesion)) {
                    if u32_en(d, p) == Some(0) {
                        s.estado = Estado::Abierta;
                        s.relleno_subida = u32_en(d, p + 8).unwrap_or(0).min(256) as usize;
                    } else {
                        s.estado = Estado::Cerrada;
                    }
                }
            }
            // Frenar (todo a unos) o soltar (cero).
            CONTROL_FLUJO | 6 if largo >= parametros + 4 => {
                if let Some(s) = self.sesiones.get_mut(usize::from(sesion)) {
                    s.frenada = u32_en(d, p) != Some(0);
                }
                self.orden(if self.agrupa { 7 } else { 6 }, sesion, t, &[]);
            }
            // Informe del enlace: se contesta que bien.
            7 if !self.agrupa => self.orden(8, sesion, t, &[0; 4]),
            8 if self.agrupa => self.orden(9, sesion, t, &[0; 4]),
            _ => {}
        }
    }

    /// Un bloque llegado por el tubo de datos.
    pub fn leer(&mut self, d: &[u8], paquetes: &mut Vec<(u8, Vec<u8>)>) {
        match u32_en(d, 0) {
            Some(ADGH) => {
                let (Some(largo), Some(&sesion)) = (u16_en(d, 4), d.get(6)) else { return };
                if let Some(p) = d.get(16..usize::from(largo)) {
                    paquetes.push((sesion, p.to_vec()));
                }
            }
            Some(ADBH) => {
                let mut tabla = u32_en(d, 12).unwrap_or(0) as usize;
                let mut anterior = 0;
                // Las tablas solo avanzan: así no hay vueltas.
                while tabla > anterior && tabla >= 16 && u32_en(d, tabla) == Some(ADTH) {
                    anterior = tabla;
                    let largo = u16_en(d, tabla + 4).map_or(0, usize::from);
                    let Some(&sesion) = d.get(tabla + 6) else { break };
                    for i in 0..largo.saturating_sub(16) / 8 {
                        let en = tabla + 16 + i * 8;
                        let (Some(donde), Some(n)) = (u32_en(d, en), u16_en(d, en + 4)) else { break };
                        let desde = (donde as usize).saturating_add(RELLENO);
                        let hasta = (donde as usize).saturating_add(usize::from(n));
                        if usize::from(sesion) < SESIONES
                            && let Some(p) = d.get(desde..hasta)
                            && !p.is_empty()
                        {
                            paquetes.push((sesion, p.to_vec()));
                        }
                    }
                    tabla = u32_en(d, tabla + 8).unwrap_or(0) as usize;
                }
            }
            Some(CMDH) => self.respuesta(d, 0, 16),
            Some(ACBH) => {
                let en = u32_en(d, 12).unwrap_or(0) as usize;
                if en >= 16 && en < d.len() {
                    self.respuesta(d, en, 20);
                }
            }
            // Créditos de envío.
            Some(FCTH) => {
                if let (Some(&sesion), Some(4), Some(bytes)) = (d.get(6), d.get(7), u32_en(d, 16))
                    && let Some(s) = self.sesiones.get_mut(usize::from(sesion))
                {
                    s.creditos = s.creditos.saturating_add(i64::from(bytes));
                }
            }
            _ => {}
        }
    }

    /// Un bloque con tantos paquetes como quepan en `medida`; dice cuántos.
    /// (vacío, 0) si ahora no se puede.
    pub fn armar(&mut self, sesion: u8, paquetes: &[&[u8]], medida: usize) -> (Vec<u8>, usize) {
        let Some(s) = self.sesiones.get(usize::from(sesion)).copied() else { return (Vec::new(), 0) };
        if s.estado != Estado::Abierta || s.frenada {
            return (Vec::new(), 0);
        }
        if self.por_creditos && s.creditos <= 0 {
            // Se le dice cuánto hay en cola para que dé créditos.
            let mut q = Vec::new();
            mas32(&mut q, QLTH);
            q.extend_from_slice(&20u16.to_le_bytes());
            q.extend_from_slice(&[sesion, 4]);
            q.extend_from_slice(&[0; 8]);
            mas32(&mut q, paquetes.len() as u32);
            if self.salida.len() < 4 {
                self.salida.push_back(q);
            }
            return (Vec::new(), 0);
        }
        // El relleno que pidió el equipo, descontado el que ya es cabecera.
        let relleno = if s.relleno_subida > RELLENO { s.relleno_subida - RELLENO } else { 0 };
        let mut d = Vec::new();
        let mut n = 0;
        let mut bytes = 0usize;
        if !self.agrupa {
            if let Some(p) = paquetes.first() {
                let largo = 16 + relleno + p.len();
                if largo <= medida {
                    mas32(&mut d, ADGH);
                    d.extend_from_slice(&(largo as u16).to_le_bytes());
                    d.extend_from_slice(&[sesion, 0]);
                    d.extend_from_slice(&[0; 8]);
                    d.resize(16 + relleno, 0);
                    d.extend_from_slice(p);
                    n = 1;
                    bytes = p.len();
                }
            }
        } else {
            let relleno = if s.relleno_subida > RELLENO { relleno } else { s.relleno_subida };
            mas32(&mut d, ADBH);
            d.extend_from_slice(&[0, 0]);
            d.extend_from_slice(&self.secuencia_datos.to_le_bytes());
            d.extend_from_slice(&[0; 8]);
            let mut entradas: Vec<(u32, u16)> = Vec::new();
            for p in paquetes.iter().take(64) {
                let alineado = (relleno + p.len()).next_multiple_of(4);
                if d.len() + alineado + 16 + 8 * (entradas.len() + 1) > medida {
                    break;
                }
                let en = d.len();
                d.resize(en + relleno, 0);
                d.extend_from_slice(p);
                d.resize(en + alineado, 0);
                entradas.push((en as u32, (relleno + p.len()) as u16));
                bytes += p.len();
            }
            n = entradas.len();
            if n > 0 {
                self.secuencia_datos = self.secuencia_datos.wrapping_add(1);
                let tabla = d.len();
                mas32(&mut d, ADTH);
                d.extend_from_slice(&((16 + 8 * n) as u16).to_le_bytes());
                d.extend_from_slice(&[sesion, 0]);
                d.extend_from_slice(&[0; 8]);
                for (donde, largo) in entradas {
                    mas32(&mut d, donde);
                    d.extend_from_slice(&largo.to_le_bytes());
                    d.extend_from_slice(&[0, 0]);
                }
                let total = d.len() as u32;
                if let Some(c) = d.get_mut(8..16) {
                    c[..4].copy_from_slice(&total.to_le_bytes());
                    c[4..].copy_from_slice(&(tabla as u32).to_le_bytes());
                }
            }
        }
        if n == 0 {
            return (Vec::new(), 0);
        }
        if let Some(s) = self.sesiones.get_mut(usize::from(sesion))
            && self.por_creditos
        {
            s.creditos = s.creditos.saturating_sub(bytes as i64);
        }
        (d, n)
    }
}
