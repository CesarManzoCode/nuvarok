//! AX88178A, AX88179 y AX88179A/B. Los dos últimos se ponen en su modo
//! compatible, con los mismos formatos de transferencia que el AX88179.

use red_usb::preludio::*;

const MAC: u8 = 0x01;
const PHY: u8 = 0x02;
const EEPROM: u8 = 0x04;
const MODO_FW: u8 = 0x08;
const DIR_PHY: u16 = 3;

const ENLACE_USB: u16 = 0x02;
const RX_CTL: u16 = 0x0b;
const NODO: u16 = 0x10;
const MULTIDIFUSION: u16 = 0x16;
const MEDIO: u16 = 0x22;
const MONITOR: u16 = 0x24;
const ALIMENTACION: u16 = 0x26;
const RAFAGA_RX: u16 = 0x2e;
const RELOJ: u16 = 0x33;
const SUMA_RX: u16 = 0x34;
const SUMA_TX: u16 = 0x35;
const PAUSA_ALTA: u16 = 0x55;
const PAUSA_BAJA: u16 = 0x54;

const RX_PROMISCUO: u16 = 0x0001;
const RX_TODOS_GRUPOS: u16 = 0x0002;
const RX_DIFUSION: u16 = 0x0008;
const RX_TABLA: u16 = 0x0010;
const RX_DIRIGIDOS: u16 = 0x0020;
const RX_EN_MARCHA: u16 = 0x0080;
const RX_TIRAR_CRC: u16 = 0x0100;
const RX_ALINEAR_IP: u16 = 0x0200;

const M_GIGA: u16 = 0x0001;
const M_COMPLETO: u16 = 0x0002;
const M_125MHZ: u16 = 0x0008;
const M_PAUSAS: u16 = 0x0030;
const M_RECIBIR: u16 = 0x0100;
const M_100: u16 = 0x0200;
const M_JUMBO: u16 = 0x8040;

/// Registro de estado del PHY con la velocidad resuelta.
const PHYSR: u8 = 0x11;
const PAGINA_PHY: u8 = 0x1f;

/// Temporizador y tamaño de las ráfagas de recepción, según la velocidad del
/// USB y la del enlace.
const RAFAGAS: [[u8; 5]; 4] =
    [[7, 0x4f, 0, 0x12, 0xff], [7, 0x20, 3, 0x16, 0xff], [7, 0xae, 7, 0x18, 0xff], [7, 0xcc, 0x4c, 0x18, 8]];
/// Cabe la mayor de las ráfagas (1024 × (0x18 + 2)).
const BUFER_RX: usize = 26 * 1024;
const TOPE_TSO: u32 = 32 * 1024;

pub struct Ax179 {
    puntos: Puntos,
    mac: [u8; 6],
    /// `true` en AX88179A/B (versión 2 o más).
    nuevo: bool,
    rx_ctl: u16,
    mtu: u16,
    monitor: u8,
}

struct Phy<'a>(&'a Usb);

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        self.0.leer_fab(PHY, DIR_PHY, u16::from(reg), &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        self.0.escribir_fab(PHY, DIR_PHY, u16::from(reg), &valor.to_le_bytes())
    }
}

/// Un registro del MAC: el pedido lleva el registro y el largo.
fn escribir(usb: &Usb, reg: u16, datos: &[u8]) -> Result<(), Fallo> {
    usb.escribir_fab(MAC, reg, datos.len() as u16, datos)
}

fn escribir16(usb: &Usb, reg: u16, v: u16) -> Result<(), Fallo> {
    escribir(usb, reg, &v.to_le_bytes())
}

impl Ax179 {
    pub fn iniciar(usb: &mut Usb, diario: &mut Diario) -> Result<Ax179, Fallo> {
        let version = usb.aparato.version();
        if usb.aparato.producto() == 0x1790 && version >= 0x0400 {
            return Err(Fallo::no_soportado("el AX88279 (2.5 Gbit/s), con sus descriptores propios"));
        }
        let numero = usb.aparato.interfaces().first().map_or(0, |i| i.numero);
        let (_, puntos) = usb.puntos_de(|i| i.numero == numero)?;
        let mut chip = Ax179 {
            puntos,
            mac: [0; 6],
            nuevo: usb.aparato.producto() == 0x1790 && version >= 0x0200,
            rx_ctl: RX_TIRAR_CRC | RX_ALINEAR_IP | RX_EN_MARCHA | RX_DIRIGIDOS | RX_TODOS_GRUPOS | RX_DIFUSION,
            mtu: 1500,
            monitor: 0,
        };
        chip.encender(usb)?;
        let mut m = [0u8; 6];
        let leida = usb.leer_fab(MAC, NODO, 6, &mut m).is_ok().then_some(m);
        chip.mac = mac_o_azar(leida, diario);
        chip.programar(usb)?;
        chip.apagar_eee(usb)?;
        mii::negociar(&mut Phy(usb), Negociar::Todo, true)?;
        // La palabra 0x43 de la EEPROM solo dice si el chip se desconecta sin
        // cable; se anota.
        let mut w = [0u8; 2];
        if usb.leer_fab(EEPROM, 0x43, 1, &mut w).is_ok() {
            diario.anotar(format!("versión {:#06x}, EEPROM 0x43 = {:#06x}", version, u16::from_le_bytes(w)));
        }
        Ok(chip)
    }

    fn encender(&self, usb: &Usb) -> Result<(), Fallo> {
        if self.nuevo {
            // Modo de compatibilidad con el AX88179.
            usb.escribir_fab(MODO_FW, 0, 1, &[0])?;
        }
        escribir16(usb, ALIMENTACION, 0)?;
        escribir16(usb, ALIMENTACION, 0x0020)?;
        espera::pausa_ms(500);
        escribir(usb, RELOJ, &[0x03])?;
        espera::pausa_ms(200);
        Ok(())
    }

    fn programar(&mut self, usb: &Usb) -> Result<(), Fallo> {
        usb.escribir_fab(MAC, NODO, 6, &self.mac)?;
        escribir(usb, RAFAGA_RX, &RAFAGAS[0])?;
        escribir(usb, PAUSA_ALTA, &[0x34])?;
        escribir(usb, PAUSA_BAJA, &[0x52])?;
        // IPv4, TCP y UDP sobre IPv4 e IPv6.
        escribir(usb, SUMA_RX, &[0x67])?;
        escribir(usb, SUMA_TX, &[0x67])?;
        escribir16(usb, RX_CTL, self.rx_ctl)?;
        escribir(usb, MONITOR, &[0x40 | 0x20])?;
        escribir16(usb, MEDIO, M_RECIBIR | M_PAUSAS | M_COMPLETO | M_GIGA)
    }

    /// El ahorro EEE del PHY pierde tramas en este chip.
    fn apagar_eee(&self, usb: &Usb) -> Result<(), Fallo> {
        use mii::Mii;
        let mut p = Phy(usb);
        p.mii_escribir(PAGINA_PHY, 3)?;
        p.mii_escribir(0x19, 0x3246)?;
        p.mii_escribir(PAGINA_PHY, 0)
    }
}

impl Chip for Ax179 {
    fn nombre(&self) -> String {
        String::from(match (self.nuevo, self.puntos.paquete) {
            (true, _) => "ASIX AX88179A/B",
            _ => "ASIX AX88179/178A",
        })
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: 4088,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: TOPE_TSO,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100 | velocidades::G1,
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: BUFER_RX, rx_en_vuelo: 6, tx: 0 }
    }

    /// Cabecera de 8 bytes: largo, y MSS de la segmentación y el aviso de
    /// relleno.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let largo = envio.datos.len();
        let mut segunda = u32::from(envio.segmentar.unwrap_or(0));
        if (largo + 8) % self.puntos.paquete == 0 {
            segunda |= 0x8000_8000;
        }
        bufer.extend_from_slice(&(largo as u32).to_le_bytes());
        bufer.extend_from_slice(&segunda.to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        Ok(true)
    }

    fn cerrar(&mut self, _bufer: &mut Vec<u8>) -> bool {
        false
    }

    /// Las tramas van alineadas a 8, con 2 bytes delante; al final, una tabla
    /// de 4 bytes por trama y una palabra con cuántas son y dónde empieza.
    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        let Some(fin) = b.len().checked_sub(4) else { return };
        let ultima = le32(b, fin).unwrap_or(0);
        let (cuantas, tabla) = (usize::from(ultima as u16), (ultima >> 16) as usize);
        if cuantas == 0 || tabla.saturating_add(cuantas * 4) > fin {
            recibo.errores += u64::from(cuantas != 0);
            return;
        }
        let mut d = 0;
        for i in 0..cuantas {
            let c = le32(b, tabla + 4 * i).unwrap_or(0);
            let largo = (c >> 16 & 0x1fff) as usize;
            // La de relleno.
            if largo == 0 {
                continue;
            }
            let Some(t) = b[..tabla].get(d..d + largo) else {
                recibo.errores += 1;
                return;
            };
            d += largo.next_multiple_of(8);
            // CRC mala o descartada.
            if c & 0xa000_0000 != 0 || largo < 16 {
                recibo.errores += 1;
                continue;
            }
            let tipo = c & 0x1c;
            let bien = c & 0x03 == 0 && (tipo == 4 || tipo == 16);
            recibo.entregar(&t[2..], suma_si(bien), None);
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        use mii::Mii;
        let s = Phy(usb).mii_leer(PHYSR)?;
        if s & 0x0400 == 0 {
            return Ok(EstadoEnlace::default());
        }
        let mut u = [0u8; 1];
        usb.leer_fab(MAC, ENLACE_USB, 1, &mut u)?;
        let (super_v, alta) = (u[0] & 0x04 != 0, u[0] & 0x02 != 0);
        let completo = s & 0x2000 != 0;
        let mut medio = M_RECIBIR | M_PAUSAS | if completo { M_COMPLETO } else { 0 };
        let (velocidad, rafaga) = match s & 0xc000 {
            0x8000 => {
                medio |= M_GIGA | M_125MHZ | if self.mtu > 1500 { M_JUMBO } else { 0 };
                (1000, if super_v { 0 } else if alta { 1 } else { 3 })
            }
            0x4000 => {
                medio |= M_100;
                (100, if super_v || alta { 2 } else { 3 })
            }
            _ => (10, 3),
        };
        // La recepción se vuelve a poner: tras caer el enlace queda atascada.
        escribir16(usb, RX_CTL, 0)?;
        escribir16(usb, RX_CTL, self.rx_ctl)?;
        escribir(usb, RAFAGA_RX, &RAFAGAS[rafaga])?;
        escribir16(usb, MEDIO, medio)?;
        Ok(EstadoEnlace { arriba: true, velocidad, duplex: if completo { 2 } else { 1 } })
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        usb.escribir_fab(MAC, NODO, 6, &self.mac)
    }

    fn fijar_mtu(&mut self, usb: &Usb, mtu: u16) -> Result<(), Fallo> {
        self.mtu = mtu;
        let mut m = [0u8; 2];
        usb.leer_fab(MAC, MEDIO, 2, &mut m)?;
        let m = u16::from_le_bytes(m);
        escribir16(usb, MEDIO, if mtu > 1500 { m | M_JUMBO } else { m & !M_JUMBO })
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = RX_TIRAR_CRC | RX_ALINEAR_IP | RX_EN_MARCHA | RX_DIRIGIDOS | RX_DIFUSION;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RX_PROMISCUO;
        }
        if f.todos_los_grupos || f.grupos.len() > 64 {
            v |= RX_TODOS_GRUPOS;
        } else if !f.grupos.is_empty() {
            usb.escribir_fab(MAC, MULTIDIFUSION, 8, &crate::tabla(&f.grupos))?;
            v |= RX_TABLA;
        }
        self.rx_ctl = v;
        escribir16(usb, RX_CTL, v)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(usb), como, true)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        self.monitor = if que.enlace { 0x02 } else { 0 } | if que.magico { 0x04 } else { 0 };
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        if self.monitor != 0 {
            escribir(usb, MONITOR, &[0x40 | 0x20 | self.monitor])?;
        }
        escribir16(usb, MEDIO, 0)?;
        escribir16(usb, ALIMENTACION, 0x0010 | 0x0020)?;
        escribir(usb, RELOJ, &[0])?;
        escribir16(usb, RX_CTL, 0)?;
        Ok(self.monitor != 0)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        self.encender(usb)?;
        self.programar(usb)?;
        self.apagar_eee(usb)?;
        mii::negociar(&mut Phy(usb), Negociar::Todo, true)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = escribir16(usb, RX_CTL, 0);
        let _ = escribir16(usb, MEDIO, 0);
    }
}
