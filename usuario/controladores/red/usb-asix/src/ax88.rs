//! AX88172, AX88178 y AX88772/A/B (USB 2.0). Los dos últimos anteponen a cada
//! trama una cabecera con su largo; el AX88772B además comprueba y escribe las
//! sumas.

use red_usb::preludio::*;

use crate::{AX172, AX178, AX772};

const SW_MII: u8 = 0x06;
const LEER_MII: u8 = 0x07;
const ESCRIBIR_MII: u8 = 0x08;
const ESTADO_FABRICA: u8 = 0x09;
const HW_MII: u8 = 0x0a;
const LEER_EEPROM: u8 = 0x0b;
const PERMITIR_EEPROM: u8 = 0x0d;
const PROHIBIR_EEPROM: u8 = 0x0e;
const ESCRIBIR_RX_CTL: u8 = 0x10;
const ESCRIBIR_IPG: u8 = 0x12;
const LEER_MAC: u8 = 0x13;
const ESCRIBIR_MAC: u8 = 0x14;
const TABLA_MULTIDIFUSION: u8 = 0x16;
const LEER_MAC_172: u8 = 0x17;
const ESCRIBIR_MAC_172: u8 = 0x18;
const LEER_PHY: u8 = 0x19;
const ESCRIBIR_MEDIO: u8 = 0x1b;
const ESCRIBIR_MONITOR: u8 = 0x1d;
const GPIO: u8 = 0x1f;
const REINICIO: u8 = 0x20;
const ELEGIR_PHY: u8 = 0x22;
const RAFAGA_772B: u8 = 0x2a;
const SUMA_RX_772B: u8 = 0x2c;
const SUMA_TX_772B: u8 = 0x2e;

const PRL: u16 = 0x08;
const IPRL: u16 = 0x20;
const IPPD: u16 = 0x40;

const RX_PROMISCUO: u16 = 0x0001;
const RX_TODOS_GRUPOS: u16 = 0x0002;
const RX_DIFUSION: u16 = 0x0008;
const RX_TABLA: u16 = 0x0010;
const RX_EN_MARCHA: u16 = 0x0080;
/// En AX88178, ráfagas de 16 KiB.
const RX_178_16K: u16 = 0x0300;
/// En AX88772B con sumas: cabecera de tipo 1, con la IP alineada.
const RX_772B_CABECERA: u16 = 0x0100 | 0x0200;

const M_GM: u16 = 0x0001;
const M_FD: u16 = 0x0002;
const M_AC: u16 = 0x0004;
const M_ENCK: u16 = 0x0008;
const M_PAUSAS: u16 = 0x0030;
const M_JFE: u16 = 0x0040;
const M_RE: u16 = 0x0100;
const M_PS: u16 = 0x0200;

/// El AX88772 con su PHY dentro.
const PHY_INTERNO: u8 = 0x10;

pub struct Ax88 {
    familia: u64,
    /// Los bits 4 a 6 de la revisión en la familia 772: 0x00, 0x10 (A), 0x20 (B).
    version: u8,
    phy: u8,
    puntos: Puntos,
    mac: [u8; 6],
    rx_ctl: u16,
    gpio: u32,
    /// Modo de PHY y de luces de la EEPROM del AX88178.
    modo_phy: u16,
    monitor: u8,
    /// Lo que quedó de una trama partida entre dos transferencias.
    resto: Vec<u8>,
}

/// El PHY visto por MII, mientras dura el préstamo del aparato.
struct Phy<'a> {
    usb: &'a Usb,
    dir: u8,
}

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        self.usb.escribir_fab(SW_MII, 0, 0, &[])?;
        let mut b = [0u8; 2];
        let r = self.usb.leer_fab(LEER_MII, u16::from(self.dir), u16::from(reg), &mut b);
        self.usb.escribir_fab(HW_MII, 0, 0, &[])?;
        r.map(|()| u16::from_le_bytes(b))
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        self.usb.escribir_fab(SW_MII, 0, 0, &[])?;
        let r = self.usb.escribir_fab(ESCRIBIR_MII, u16::from(self.dir), u16::from(reg), &valor.to_le_bytes());
        self.usb.escribir_fab(HW_MII, 0, 0, &[])?;
        r
    }
}

impl Ax88 {
    pub fn iniciar(usb: &Usb, familia: u64, gpio: u32, diario: &mut Diario) -> Result<Ax88, Fallo> {
        let numero = usb.aparato.interfaces().first().map_or(0, |i| i.numero);
        let (_, puntos) = usb.puntos_de(|i| i.numero == numero)?;
        let mut b = [0u8; 2];
        usb.leer_fab(LEER_PHY, 0, 0, &mut b)?;
        let mut version = 0;
        if familia == AX772 {
            let mut v = [0u8; 1];
            usb.leer_fab(ESTADO_FABRICA, 0, 0, &mut v)?;
            version = v[0] & 0x70;
        }
        let mut chip = Ax88 {
            familia,
            version,
            phy: b[1] & 0x1f,
            puntos,
            mac: [0; 6],
            rx_ctl: RX_EN_MARCHA | RX_DIFUSION | RX_TODOS_GRUPOS,
            gpio,
            modo_phy: 0,
            monitor: 0,
            resto: Vec::new(),
        };
        chip.encender(usb)?;
        let mut mac = [0u8; 6];
        let leida = usb.leer_fab(if familia == AX172 { LEER_MAC_172 } else { LEER_MAC }, 0, 0, &mut mac).is_ok();
        let mut leida = leida.then_some(mac).filter(mac_valida);
        // El AX88772B no la carga sola: está en la EEPROM desde la palabra 4.
        if leida.is_none() && familia == AX772 {
            for (i, par) in mac.chunks_exact_mut(2).enumerate() {
                let mut w = [0u8; 2];
                usb.leer_fab(LEER_EEPROM, 4 + i as u16, 0, &mut w)?;
                par.copy_from_slice(&w);
            }
            leida = Some(mac);
        }
        chip.mac = mac_o_azar(leida, diario);
        chip.programar(usb)?;
        chip.negociar_todo(usb, Negociar::Todo)?;
        diario.anotar(format!("PHY en la dirección {}, versión {:#04x}", chip.phy, version));
        Ok(chip)
    }

    fn es_b(&self) -> bool {
        self.familia == AX772 && self.version >= 0x20
    }

    fn orden(usb: &Usb, pedido: u8, valor: u16) -> Result<(), Fallo> {
        usb.escribir_fab(pedido, valor, 0, &[])
    }

    fn pin(usb: &Usb, valor: u16, ms: u64) -> Result<(), Fallo> {
        Self::orden(usb, GPIO, valor)?;
        espera::pausa_ms(ms);
        Ok(())
    }

    /// Alimentación y reinicio del MAC y del PHY, según la familia.
    fn encender(&mut self, usb: &Usb) -> Result<(), Fallo> {
        match self.familia {
            AX172 => {
                for i in (0..3).rev() {
                    Self::pin(usb, (self.gpio >> (i * 8)) as u16 & 0xff, 5)?;
                }
                Self::orden(usb, ESCRIBIR_RX_CTL, RX_EN_MARCHA)
            }
            AX178 => self.encender_178(usb),
            _ if self.version == 0 => {
                Self::pin(usb, 0x80 | 0x20 | 0x10, 5)?;
                let interno = self.phy == PHY_INTERNO;
                Self::orden(usb, ELEGIR_PHY, u16::from(interno))?;
                if interno {
                    Self::orden(usb, REINICIO, IPPD)?;
                    espera::pausa_ms(10);
                    Self::orden(usb, REINICIO, 0)?;
                    espera::pausa_ms(60);
                    Self::orden(usb, REINICIO, IPRL | PRL)?;
                } else {
                    Self::orden(usb, REINICIO, IPPD | PRL)?;
                }
                espera::pausa_ms(150);
                Ok(())
            }
            _ => {
                Self::pin(usb, 0x80, 5)?;
                Self::orden(usb, ELEGIR_PHY, u16::from(self.phy == PHY_INTERNO) | 0x10)?;
                espera::pausa_ms(10);
                for (que, ms) in [(IPPD | IPRL, 10), (IPRL, 160), (0, 0), (IPRL, 200)] {
                    Self::orden(usb, REINICIO, que)?;
                    espera::pausa_ms(ms);
                }
                Ok(())
            }
        }
    }

    fn encender_178(&mut self, usb: &Usb) -> Result<(), Fallo> {
        Self::orden(usb, PERMITIR_EEPROM, 0)?;
        let mut b = [0u8; 2];
        usb.leer_fab(LEER_EEPROM, 0x17, 0, &mut b)?;
        Self::orden(usb, PROHIBIR_EEPROM, 0)?;
        self.modo_phy = u16::from_le_bytes(b);
        if self.modo_phy == 0xffff {
            self.modo_phy = 0;
        }
        // El PHY gigabit externo se alimenta por el GPIO1.
        Self::pin(usb, 0x80 | 0x08 | 0x04, 40)?;
        if self.modo_phy >> 8 != 1 {
            Self::pin(usb, 0x3c, 30)?;
            Self::pin(usb, 0x1c, 300)?;
            Self::pin(usb, 0x3c, 30)?;
        } else {
            Self::pin(usb, 0x04, 30)?;
            Self::pin(usb, 0x04 | 0x08, 30)?;
        }
        Self::orden(usb, ELEGIR_PHY, 0)?;
        Self::orden(usb, REINICIO, 0)?;
        espera::pausa_ms(150);
        Self::orden(usb, REINICIO, PRL | IPPD)?;
        espera::pausa_ms(150);
        Self::orden(usb, ESCRIBIR_RX_CTL, 0)?;
        let luces = self.modo_phy >> 8;
        let mut p = Phy { usb, dir: self.phy };
        use mii::Mii;
        match self.modo_phy & 0x7f {
            // Marvell: retardos de RGMII y luces.
            0x00 => {
                p.mii_escribir(0x14, 0x0082)?;
                if luces != 0 {
                    let v = p.mii_leer(0x18)?;
                    p.mii_escribir(0x18, (v & 0xf8ff) | 0x0101)?;
                }
            }
            // RTL8211CL.
            0x0c => {
                p.mii_escribir(0x1f, 0x0005)?;
                p.mii_escribir(0x0c, 0)?;
                let v = p.mii_leer(0x01)?;
                p.mii_escribir(0x01, v | 0x0080)?;
                p.mii_escribir(0x1f, 0)?;
                if luces == 12 {
                    p.mii_escribir(0x1f, 0x0002)?;
                    p.mii_escribir(0x1a, 0x00cb)?;
                    p.mii_escribir(0x1f, 0)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// MAC, filtro, sumas y recepción.
    fn programar(&mut self, usb: &Usb) -> Result<(), Fallo> {
        self.resto.clear();
        if self.familia == AX172 {
            usb.escribir_fab(ESCRIBIR_MAC_172, 0, 0, &self.mac)?;
        } else {
            usb.escribir_fab(ESCRIBIR_MAC, 0, 0, &self.mac)?;
        }
        if self.familia == AX772 {
            usb.escribir_fab(ESCRIBIR_IPG, 0x0c15, 0x12, &[])?;
        }
        if self.es_b() {
            usb.escribir_fab(RAFAGA_772B, 0x8000, 0x8001, &[])?;
            // IP, TCP y UDP (y en la recepción, además, ICMP e IGMP).
            Self::orden(usb, SUMA_TX_772B, 0x0007)?;
            Self::orden(usb, SUMA_RX_772B, 0x007b)?;
        }
        self.escribir_rx_ctl(usb)
    }

    fn escribir_rx_ctl(&self, usb: &Usb) -> Result<(), Fallo> {
        let mut v = self.rx_ctl;
        if self.familia == AX178 {
            v |= RX_178_16K;
        }
        if self.es_b() {
            v |= RX_772B_CABECERA;
        }
        Self::orden(usb, ESCRIBIR_RX_CTL, v)
    }

    fn negociar_todo(&self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy { usb, dir: self.phy }, como, self.familia == AX178)
    }

    fn medio(&self, e: EstadoEnlace) -> u16 {
        let completo = e.duplex == 2;
        if self.familia == AX172 {
            // TX, pausas y, si el enlace lo es, dúplex completo.
            return 0x04 | 0x10 | if completo { M_FD } else { 0 };
        }
        let mut m = M_AC | M_RE;
        if completo {
            m |= M_FD | M_PAUSAS;
        }
        if e.velocidad == 100 {
            m |= M_PS;
        }
        if self.familia == AX178 {
            m |= M_JFE | M_ENCK;
            if e.velocidad == 1000 {
                m |= M_GM;
            }
        }
        m
    }

    fn desarmar_con_cabecera(&mut self, datos: &[u8], recibo: &mut Recibo) {
        let mut todo = core::mem::take(&mut self.resto);
        todo.extend_from_slice(datos);
        let mut d = 0;
        while d < todo.len() {
            let Some(c) = le32(&todo, d) else { break };
            let largo = (c & 0x7ff) as usize;
            if c == 0xffff_0000 {
                d += 4;
                continue;
            }
            if largo != (!c >> 16 & 0x7ff) as usize {
                recibo.errores += 1;
                return;
            }
            let Some(t) = todo.get(d + 4..d + 4 + largo) else { break };
            recibo.simple(t);
            // Cada trama ocupa un número par de bytes.
            d += 4 + largo.next_multiple_of(2);
        }
        if d < todo.len() {
            todo.drain(..d);
            self.resto = todo;
        }
    }

    fn desarmar_con_sumas(&mut self, datos: &[u8], recibo: &mut Recibo) {
        let mut d = 0;
        while let (Some(c), Some(i), Some(estado)) = (le16(datos, d), le16(datos, d + 2), le16(datos, d + 4)) {
            let largo = usize::from(c & 0x07ff);
            if (c ^ i) & 0x07ff != 0x07ff {
                recibo.errores += 1;
                return;
            }
            let Some(t) = datos.get(d + 6..d + 6 + largo) else {
                recibo.errores += 1;
                return;
            };
            // IPv4 sin error de IP ni de transporte, y TCP o UDP.
            let tipo = estado & 0x1c00;
            let bien = estado & 0x2000 != 0 && estado & 0x0300 == 0 && (tipo == 0x1000 || tipo == 0x0400);
            recibo.entregar(t, suma_si(bien), None);
            d += (6 + largo).next_multiple_of(4);
        }
    }
}

impl Chip for Ax88 {
    fn nombre(&self) -> String {
        String::from(match (self.familia, self.version) {
            (AX172, _) => "ASIX AX88172",
            (AX178, _) => "ASIX AX88178",
            (_, 0x00) => "ASIX AX88772",
            (_, 0x10) => "ASIX AX88772A",
            _ => "ASIX AX88772B/C",
        })
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        let gigabit = if self.familia == AX178 { velocidades::G1 } else { 0 };
        Capacidades {
            suma_envio: self.es_b(),
            suma_recepcion: self.es_b(),
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | gigabit,
            despierta_magico: self.familia != AX172,
            despierta_enlace: self.familia != AX172,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        match self.familia {
            AX178 => Medidas { rx: 16 * 1024, rx_en_vuelo: 8, tx: 0 },
            _ => Medidas { rx: 2048, rx_en_vuelo: 24, tx: 0 },
        }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        if self.familia == AX172 {
            bufer.extend_from_slice(envio.datos);
            return Ok(true);
        }
        let largo = envio.datos.len() as u16;
        let mut primero = largo;
        if self.es_b() {
            primero |= if envio.suma.is_some() { 0x4000 } else { 0x8000 };
        }
        bufer.extend_from_slice(&primero.to_le_bytes());
        bufer.extend_from_slice(&(!largo).to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        if bufer.len() % self.puntos.paquete == 0 {
            bufer.extend_from_slice(&0xffff_0000u32.to_le_bytes());
        }
        Ok(true)
    }

    fn cerrar(&mut self, _bufer: &mut Vec<u8>) -> bool {
        self.familia == AX172
    }

    fn desarmar(&mut self, datos: &[u8], recibo: &mut Recibo) {
        if self.familia == AX172 {
            recibo.simple(datos);
        } else if self.es_b() {
            self.desarmar_con_sumas(datos, recibo);
        } else {
            self.desarmar_con_cabecera(datos, recibo);
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let e = mii::enlace(&mut Phy { usb, dir: self.phy }, self.familia == AX178)?;
        if e.arriba {
            Self::orden(usb, ESCRIBIR_MEDIO, self.medio(e))?;
        }
        Ok(e)
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        self.programar(usb)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = RX_EN_MARCHA | RX_DIFUSION;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RX_PROMISCUO;
        }
        if f.todos_los_grupos || f.grupos.len() > 64 {
            v |= RX_TODOS_GRUPOS;
        } else if !f.grupos.is_empty() {
            usb.escribir_fab(TABLA_MULTIDIFUSION, 0, 0, &crate::tabla(&f.grupos))?;
            v |= RX_TABLA;
        }
        self.rx_ctl = v;
        self.escribir_rx_ctl(usb)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        self.negociar_todo(usb, como)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        if self.familia == AX172 {
            return Err(Fallo::no_soportado("despertar con un AX88172"));
        }
        self.monitor = if que.enlace { 0x02 } else { 0 } | if que.magico { 0x04 } else { 0 };
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        if self.monitor != 0 {
            Self::orden(usb, ESCRIBIR_MONITOR, u16::from(self.monitor))?;
            return Ok(true);
        }
        self.detener(usb);
        Ok(false)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        if self.familia != AX172 {
            Self::orden(usb, ESCRIBIR_MONITOR, 0)?;
        }
        self.encender(usb)?;
        self.programar(usb)?;
        self.negociar_todo(usb, Negociar::Todo)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = Self::orden(usb, ESCRIBIR_RX_CTL, 0);
    }
}
