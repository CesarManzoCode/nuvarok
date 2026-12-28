//! Lo que llega del firmware: las tramas, con lo que el chip dice de ellas, y sus
//! avisos, cada uno a quien le toca.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::wifi::{Banda, Evento, Modo, Tasa, Trama, mhz_de, recibida};
use intel_wifi::tasas::del_chip;
use intel_wifi::{Familia, Paq, en8, en16, en32, en64};

use crate::chip::Chip;
use crate::envio::Cabeza;

/// La palabra de estado de cada trama.
mod estado {
    pub const FCS_BIEN: u32 = 1;
    pub const SIN_DESBORDE: u32 = 2;
    pub const CON_ESTACION: u32 = 4;
    pub const CLAVE_BUENA: u32 = 8;
    pub const ICV_BIEN: u32 = 0x20;
    pub const MIC_BIEN: u32 = 0x40;
    pub const TTAK_BIEN: u32 = 0x80;
    pub const REPETIDA: u32 = 0x80;
    pub const CIFRADO: u32 = 7 << 8;
    pub const WEP: u32 = 1 << 8;
    pub const CCM: u32 = 2 << 8;
    pub const TKIP: u32 = 3 << 8;
    pub const EXTENDIDO: u32 = 4 << 8;
    pub const GCM: u32 = 5 << 8;
    pub const DESCONOCIDO: u32 = 7 << 8;
}

/// Balizas seguidas sin oír para dar por perdido al punto, si además hace seis que
/// no llega nada suyo.
const SIN_BALIZAS: u32 = 19;
const SIN_NADA: u32 = 6;

/// Lo que dice el chip de una trama, de cualquier generación.
pub struct Llegada<'a> {
    pub datos: &'a [u8],
    pub estado: u32,
    /// Bytes de relleno tras la cabecera y el IV.
    pub relleno: usize,
    /// Los que sobran al final: FCS y, según el cifrado, MIC.
    pub sobra: usize,
    pub banda: Banda,
    pub canal: u8,
    pub energia: [u8; 2],
    pub tasa: Option<Tasa>,
    pub tsf: u64,
    /// El reloj del chip al empezar a llegar.
    pub reloj: u32,
    pub ampdu: bool,
    /// Es parte de un A-MSDU que separó el chip, y si es la última.
    pub parte: Option<bool>,
}

/// Qué queda del cifrado que hizo el chip.
struct Descifrada {
    marcas: u32,
    /// Bytes del MIC y del ICV que siguen al final.
    final_: usize,
    iv: usize,
}

impl Chip {
    /// Reparte lo recibido, hasta unas `max` tramas. Dice si quedó algo.
    pub fn recoger_todo(&mut self, max: usize) -> bool {
        while self.aire.tramas.len() < max {
            let Some(p) = self.t.recoger() else { return false };
            self.repartir(p);
        }
        self.t.hay_recibidos()
    }

    fn repartir(&mut self, p: Paq) {
        let d = &p.datos;
        // El grupo 1 es el 0 con cabecera ancha.
        match (if p.grupo <= 1 { 0 } else { p.grupo }, p.orden) {
            (0, 0xc1) if self.m.mac.rfh() => self.trama_nueva(&p),
            (0, 0xc1) => self.trama_vieja(&p),
            (0, 0xc0) => {
                self.fisica = p.datos;
                self.ampdu = self.ampdu.wrapping_add(1).max(1);
            }
            (0, 0x1c) => self.aviso_envio(&p),
            (0, 0xc5) => self.aviso_lote(&p),
            (0, 0xc2) => self.aviso_ventana(&p),
            (5, 0xf7) => self.aviso_tasa(&p),
            (5, 0xfd) => self.aviso_sueno(&p),
            (0, 0x9e) => self.aviso_fin_servicio(&p),
            (5, 0xf3) => self.aviso_emlsr(&p),
            (3, 0xf7) => {
                if let Some((i, _)) = self.de_enlace(en8(d, 0)) {
                    self.volver_a_uno(i, &format!("el firmware no pudo cambiar de enlace ({:#x})", en32(d, 8)));
                }
            }
            (0, 0x0f) => self.fin_busqueda(&p),
            (0, 0x6d) => self.fin_busqueda_vieja(&p),
            (6, 0xfb) => self.aviso_ocupacion(&p),
            (3, 0xfb) => self.aviso_reserva(&p),
            (0, 0x2a) => self.aviso_tiempo_viejo(&p),
            (0, 0xa2) | (3, 0xf6) => self.aviso_balizas(&p),
            (0, 0x90) => self.aviso_baliza_enviada(&p),
            (3, 0xff) => self.aviso_cambio(&p),
            (3, 0xf9) => self.diario.avisar(format!("el firmware no pudo cambiar de canal en el enlace {} ({:#x})", en32(d, 0), en32(d, 4))),
            (0, 0xc9) => self.aviso_pais(&p),
            (0, 0xce) => self.aviso_bluetooth(en32(d, 32) != 0),
            (9, 0xff) => self.aviso_bluetooth(d.iter().any(|b| *b != 0)),
            (5, 0xf6) => self.aviso_antenas(en32(d, 0)),
            (4, 0xfe) => self.aviso_calor(&p),
            (4, 0xff) | (0, 0xdd) => self.aviso_temperatura(&p),
            (0, 0x02) => self.diario.avisar(format!(
                "el firmware no entendió la orden {:#04x}: error {:#x}, dato {:#x}",
                en8(d, 4),
                en32(d, 0),
                en32(d, 8)
            )),
            // Lo demás son medidas y partes de lo que no se pidió.
            _ => {}
        }
    }

    // --- Tramas ---------------------------------------------------------------------------

    /// La trama con su descripción delante, de 9000 en adelante.
    fn trama_nueva(&mut self, p: &Paq) {
        let d = &p.datos;
        let tercera = self.m.mac.familia >= Familia::Ax210;
        let largo = usize::from(en16(d, 0));
        let desde = if tercera { 64 } else { 48 };
        let Some(datos) = d.get(desde..desde + largo) else {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            self.diario.anotar(format!("trama de {} bytes en un paquete de {}", largo, d.len()));
            return;
        };
        let (m1, m2, info) = (en8(d, 2), en8(d, 3), en16(d, 5));
        let canal = en8(d, if tercera { 42 } else { 34 });
        let banda = if self.u.api(59) || self.siete() {
            match en8(d, 7) >> 6 {
                0 => Banda::G5,
                1 => Banda::G2,
                _ => Banda::G6,
            }
        } else if canal > 14 {
            Banda::G5
        } else {
            Banda::G2
        };
        let en_grupo = info & 0x20 != 0;
        let giro = info & 0x40 != 0;
        if en_grupo && self.ampdu_bit != Some(giro) {
            self.ampdu_bit = Some(giro);
            self.ampdu = self.ampdu.wrapping_add(1).max(1);
        }
        let l = Llegada {
            datos,
            estado: en32(d, 12),
            relleno: if m2 & 0x20 != 0 { 2 } else { 0 },
            sobra: usize::from(m1 >> 4) * 2,
            banda,
            canal,
            energia: if tercera { [en8(d, 40), en8(d, 41)] } else { [en8(d, 32), en8(d, 33)] },
            tasa: del_chip(en32(d, if tercera { 36 } else { 28 }), self.escrita),
            tsf: if info & 0x100 != 0 { 0 } else { en64(d, if tercera { 48 } else { 40 }) },
            reloj: en32(d, if tercera { 44 } else { 36 }),
            ampdu: en_grupo,
            parte: (m2 & 0x40 != 0).then_some(en8(d, 4) & 0x80 != 0),
        };
        self.entregar(l);
    }

    /// Qué hizo el chip con el cifrado de una trama; `None`: hay que tirarla.
    fn descifrada(&self, l: &Llegada, c: Cabeza) -> Option<Descifrada> {
        let nada = Descifrada { marcas: 0, final_: 0, iv: 0 };
        let como = l.estado & estado::CIFRADO;
        let protegida = c.control & 0x4000 != 0;
        if !protegida {
            // De la gestión en claro solo juzga las balizas protegidas.
            if como == 0 || !c.gestion() || c.subtipo() != 8 || !self.nuevo() {
                return Some(nada);
            }
            let bien = estado::CLAVE_BUENA | estado::MIC_BIEN;
            return (l.estado & bien == bien && l.estado & estado::REPETIDA == 0).then_some(Descifrada { marcas: recibida::DESCIFRADA, ..nada });
        }
        // Con el FCS quitado, ¿se llevó también el MIC?
        let quito = l.sobra > 4;
        match como {
            0 => Some(nada),
            estado::CCM | estado::GCM => (l.estado & estado::MIC_BIEN != 0).then_some(if self.m.mac.rfh() {
                Descifrada { marcas: recibida::DESCIFRADA | recibida::SIN_FINAL, final_: 0, iv: 8 }
            } else {
                Descifrada { marcas: recibida::DESCIFRADA, final_: 0, iv: 8 }
            }),
            estado::EXTENDIDO => (l.estado & estado::MIC_BIEN != 0).then_some(Descifrada { marcas: recibida::DESCIFRADA, final_: 0, iv: 8 }),
            estado::TKIP => {
                // Sin la clave de esta fase no la pudo abrir: la abre el servicio.
                if !self.u.api(41) && !self.siete() && l.estado & estado::TTAK_BIEN == 0 {
                    return Some(nada);
                }
                if l.estado & estado::ICV_BIEN == 0 {
                    return None;
                }
                if !self.nuevo() {
                    // Michael lo comprueba el servicio.
                    return Some(Descifrada { marcas: recibida::DESCIFRADA | if quito { recibida::SIN_FINAL } else { 0 }, final_: 0, iv: 8 });
                }
                let michael = if l.estado & estado::MIC_BIEN != 0 { recibida::MICHAEL_BIEN } else { recibida::MICHAEL_MAL };
                Some(Descifrada { marcas: recibida::DESCIFRADA | recibida::SIN_FINAL | michael, final_: if quito { 0 } else { 12 }, iv: 8 })
            }
            estado::WEP => (l.estado & estado::ICV_BIEN != 0)
                .then_some(Descifrada { marcas: recibida::DESCIFRADA | if quito { recibida::SIN_FINAL } else { 0 }, final_: 0, iv: 4 }),
            // No supo con qué: dentro de una agregación no vale la pena seguir.
            estado::DESCONOCIDO if l.ampdu && !self.hay_monitor() => None,
            _ => Some(nada),
        }
    }

    pub fn hay_monitor(&self) -> bool {
        self.interfaces.iter().any(|i| i.i.modo == Modo::Monitor)
    }

    /// Arma la trama para el servicio.
    pub fn entregar(&mut self, l: Llegada) {
        let mala = l.estado & (estado::FCS_BIEN | estado::SIN_DESBORDE) != estado::FCS_BIEN | estado::SIN_DESBORDE;
        if mala {
            self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
            if !(self.filtro.fcs_mal && self.hay_monitor()) {
                return;
            }
        }
        let Some(c) = Cabeza::de(l.datos) else { return };
        let (d, buena) = match (mala, self.descifrada(&l, c)) {
            (true, _) => (Descifrada { marcas: recibida::FCS_MAL, final_: 0, iv: 0 }, false),
            (_, Some(d)) => (d, true),
            (_, None) => {
                self.cuenta.rx_errores = self.cuenta.rx_errores.wrapping_add(1);
                return;
            }
        };
        // El relleno va tras la cabecera y el IV; solo se conoce el IV si la abrió.
        let cabeza = c.largo + d.iv;
        let fin = l.datos.len().saturating_sub(if l.datos.len() - l.relleno.min(l.datos.len()) > l.sobra { l.sobra } else { 0 }).saturating_sub(d.final_);
        if fin < cabeza + l.relleno {
            return;
        }
        let mut datos = Vec::with_capacity(fin - l.relleno);
        datos.extend_from_slice(&l.datos[..cabeza]);
        datos.extend_from_slice(&l.datos[cabeza + l.relleno..fin]);
        let mut marcas = d.marcas;
        if self.nuevo() && self.interfaces.iter().any(|x| x.i.modo == Modo::PuntoAcceso) {
            // El `PS-Poll` lo contesta el firmware o llega como aviso.
            if c.control & 0xfc == 0xa4 && !self.hay_monitor() {
                return;
            }
            // En wifi 7 el firmware guarda lo de las que duermen: para el servicio
            // están siempre despiertas.
            if self.siete() && c.control & 0x300 == 0x100 && !self.hay_monitor()
                && let Some(b) = datos.get_mut(1)
            {
                *b &= !0x10;
            }
        }
        if let Some(ultima) = l.parte
            && c.datos()
            && c.tid.is_some()
        {
            // Ya viene separada: cada parte con su cabecera.
            if let Some(q) = datos.get_mut(if c.control & 0x300 == 0x300 { 30 } else { 24 }) {
                *q &= !0x80;
            }
            if self.m.mac.familia == Familia::S9000 {
                // Este entrega al revés las direcciones de dentro.
                if let Some(a) = datos.get_mut(16..22) {
                    a.reverse();
                }
                if c.control & 0x300 == 0x300
                    && let Some(a) = datos.get_mut(24..30)
                {
                    a.reverse();
                }
            }
            if !ultima {
                marcas |= recibida::PARTE_AMSDU;
            }
        }
        if l.ampdu {
            marcas |= recibida::EN_AMPDU;
        }
        let ahora = monotonico();
        let mhz = mhz_de(l.banda, l.canal).unwrap_or(0);
        let dbm = |e: u8| if e == 0 { 0 } else { (-i16::from(e)).max(-127) as i8 };
        let por_antena = [dbm(l.energia[0]), dbm(l.energia[1])];
        let senal = por_antena.into_iter().filter(|s| *s != 0).max().unwrap_or(0);

        let sta = (l.estado >> 24 & 0x1f) as u8;
        let mut k = if l.estado & estado::CON_ESTACION != 0 { self.de_fw(sta) } else { None };
        let mut enlace = k.and_then(|k| self.estaciones[k].fw.iter().find(|f| f.1 == sta).map(|f| f.0));
        if k.is_none()
            && let Some(de) = datos.get(10..16)
        {
            k = self.estaciones.iter().position(|s| s.e.mac == *de || s.e.enlaces.iter().any(|e| e.mac == *de));
            enlace = k.and_then(|k| self.estaciones[k].e.enlaces.iter().find(|e| e.mac == *de).map(|e| e.enlace));
        }
        let interfaz = k.map(|k| self.estaciones[k].e.interfaz);
        if let Some(k) = k.filter(|_| buena) {
            let s = &mut self.estaciones[k];
            s.ultima = ahora;
            if senal != 0 {
                // Un octavo de cada nueva: sigue los cambios sin saltar.
                s.m.senal = if s.m.senal == 0 { senal } else { ((i16::from(s.m.senal) * 7 + i16::from(senal)) / 8) as i8 };
            }
            if c.datos() {
                s.m.tasa_rx = l.tasa;
            }
            if let (Some(i), Some(e)) = (interfaz, enlace)
                && c.gestion()
                && c.subtipo() == 8
                && let Ok((i, e)) = self.donde(i, e)
            {
                self.interfaces[i].enlaces[e].senal = senal;
            }
        }
        if buena && !self.nuevo() {
            if c.gestion() && c.subtipo() == 8 {
                self.oir_baliza(&datos, l.reloj);
            } else if let Some(k) = k {
                self.mirar_sueno(k, c);
            }
        }
        if buena && self.nuevo() && c.gestion() && matches!(c.subtipo(), 5 | 8) {
            self.oir_dicho(&datos, l.banda);
        }
        if self.busca.is_some() {
            let propio = interfaz.zip(enlace).and_then(|(i, e)| self.donde(i, e).ok()).and_then(|(i, e)| self.canal_de(i, e));
            if propio.is_none_or(|p| p.primario != mhz) {
                marcas |= recibida::EN_BUSQUEDA;
            }
        }
        self.cuenta.rx_tramas = self.cuenta.rx_tramas.wrapping_add(1);
        self.cuenta.rx_bytes = self.cuenta.rx_bytes.wrapping_add(datos.len() as u64);
        self.aire.tramas.push(Trama {
            datos,
            interfaz,
            enlace,
            estacion: k.map(|k| self.estaciones[k].e.id),
            mhz,
            senal,
            senal_antena: [por_antena[0], por_antena[1], 0, 0],
            tasa: l.tasa,
            marcas,
            tsf: l.tsf,
            ampdu: if l.ampdu { self.ampdu } else { 0 },
            ..Trama::default()
        });
    }

    /// El firmware se queda los `BlockAckReq` y dice hasta dónde mover la ventana: se
    /// le da al servicio como el que habría llegado.
    fn aviso_ventana(&mut self, p: &Paq) {
        let (quien, que) = (en32(&p.datos, 0), en32(&p.datos, 4));
        let Some(k) = self.de_fw((quien >> 4 & 0x1f) as u8) else { return };
        let s = &self.estaciones[k];
        let enlace = s.fw.iter().find(|f| u32::from(f.1) == quien >> 4 & 0x1f).map(|f| f.0);
        let propia = self.inter(s.e.interfaz).map(|i| self.interfaces[i].i.mac).unwrap_or_default();
        let mut datos = Vec::from([0x84, 0, 0, 0]);
        datos.extend_from_slice(&propia);
        datos.extend_from_slice(&s.e.mac);
        datos.extend_from_slice(&((quien as u16 & 0xf) << 12 | 4).to_le_bytes());
        datos.extend_from_slice(&((que & 0xfff) as u16).wrapping_shl(4).to_le_bytes());
        let mhz = enlace.and_then(|e| self.donde(s.e.interfaz, e).ok()).and_then(|(i, e)| self.canal_de(i, e)).map_or(0, |c| c.primario);
        self.aire.tramas.push(Trama { datos, interfaz: Some(s.e.interfaz), enlace, estacion: Some(s.e.id), mhz, senal: s.m.senal, ..Trama::default() });
    }

    // --- Avisos --------------------------------------------------------------------------------

    /// Balizas perdidas.
    fn aviso_balizas(&mut self, p: &Paq) {
        let d = &p.datos;
        let (id, sin_nada, seguidas) = (en8(d, 0), en32(d, 4), en32(d, 8));
        let Some((i, e)) = self.de_enlace(id) else { return };
        if self.activos(i) > 1 {
            // En dos enlaces se tolera menos: uno solo recibe mejor.
            let otro = en32(d, 16);
            if seguidas >= 15 || seguidas >= 11 && otro >= 11 || seguidas >= 5 && otro >= 5 {
                self.volver_a_uno(i, "se perdían las balizas");
            }
            return;
        }
        if seguidas >= SIN_BALIZAS && sin_nada >= SIN_NADA {
            let (interfaz, enlace) = (self.interfaces[i].i.id, self.interfaces[i].enlaces[e].datos.id);
            self.evento(Evento::SinBalizas { interfaz, enlace });
        }
    }

    fn aviso_emlsr(&mut self, p: &Paq) {
        // Solo pide dejar los dos enlaces; entrar lo decide el servicio.
        if en32(&p.datos, 0) > 1 {
            return;
        }
        for i in 0..self.interfaces.len() {
            self.volver_a_uno(i, &format!("lo pidió el firmware ({:#x})", en32(&p.datos, 4)));
        }
    }

    /// Una estación del punto se durmió, despertó o pide lo guardado.
    fn aviso_sueno(&mut self, p: &Paq) {
        let Some(k) = self.de_fw(en8(&p.datos, 0)) else { return };
        let que = en8(&p.datos, 1);
        let estacion = self.estaciones[k].e.id;
        let dormida = que != 0;
        if self.estaciones[k].dormida != dormida {
            if !dormida && let Err(f) = self.despertar_vieja(k) {
                self.diario.avisar(format!("la estación {} despertó: {}", estacion, f));
            }
            self.estaciones[k].dormida = dormida;
            self.evento(Evento::Durmio { estacion, dormida });
        }
        if que > 2 || que == 2 && self.pide_servicio(k) {
            self.evento(Evento::PideGuardadas { estacion, uapsd: que == 2, tid: 0 });
        }
    }
}
