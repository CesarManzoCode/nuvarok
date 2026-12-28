//! Aquantia AQC111 (y los AX88179 con ella, AQC112): USB 3.0 a 5 Gbit/s, con
//! sumas, TSO, VLAN, jumbo y varias tramas por transferencia recibida.

use red_usb::preludio::*;

const MAC_REG: u8 = 0x01;
const MAC_DE_FABRICA: u8 = 0x20;
const CONFIG_DESPERTAR: u8 = 0x60;
const PHY_ORDENES: u8 = 0x61;

const RX_CTL: u16 = 0x0b;
const HUECO: u16 = 0x0d;
const DIRECCION: u16 = 0x10;
const TABLA: u16 = 0x16;
const MEDIO: u16 = 0x22;
const MONITOR: u16 = 0x24;
const PHY_ENERGIA: u16 = 0x26;
const VLAN_DIR: u16 = 0x2a;
const VLAN_CTL: u16 = 0x2b;
const VLAN_DATO: u16 = 0x2c;
const RX_COLA: u16 = 0x2e;
const RX_SUMA: u16 = 0x34;
const TX_SUMA: u16 = 0x35;
const INT_MASCARA: u16 = 0x41;
const DMA_RX: u16 = 0x43;
const DMA_TX: u16 = 0x46;
const AGUA: u16 = 0x54;
const ARC: u16 = 0x9e;
const SWP: u16 = 0xb1;
const PAUSA_TX: u16 = 0xb2;
const RUTA_MAC: u16 = 0xb7;
const SALIDA_CTL: u16 = 0xb9;
const VERSION: u16 = 0xda;

const RX_IPE: u16 = 0x200;
const RX_MARCHA: u16 = 0x80;
const RX_TRAMA_DESPERTAR: u16 = 0x40;
const RX_AP: u16 = 0x20;
const RX_TABLA: u16 = 0x10;
const RX_DIFUSION: u16 = 0x08;
const RX_TODOS_GRUPOS: u16 = 0x02;
const RX_PROMISCUO: u16 = 0x01;
const M_XGMII: u16 = 0x01;
const M_COMPLETO: u16 = 0x02;
const M_PAUSAS: u16 = 0x30;
const M_JUMBO: u16 = 0x40;
const M_RECIBIR: u16 = 0x100;
const VLAN_ESCRIBIR: u8 = 0x01;
const VLAN_VSO: u8 = 0x10;
const VLAN_FILTRAR: u8 = 0x20;
/// IP, TCP y UDP, también sobre IPv6.
const SUMAS: u8 = 0x67;

const PHY_PAUSAS: u32 = 1 << 16 | 1 << 17;
const PHY_AHORRO: u32 = 1 << 18;
const PHY_ENCENDIDO: u32 = 1 << 19;
const PHY_DESPERTAR: u32 = 1 << 20;
/// Bajar de velocidad si el cable no da, con 3 intentos.
const PHY_BAJAR: u32 = 1 << 21 | 3 << 24;

const TX_QUITAR_RELLENO: u64 = 1 << 28;
const TX_VLAN: u64 = 1 << 29;

const RX_MAL_IP_L4: u64 = 0x03;
const RX_CON_VLAN: u64 = 1 << 10;
const RX_BIEN: u64 = 1 << 11;
const RX_TIRAR: u64 = 1 << 31;

const MTU_MAXIMO: u16 = 16334;
const BUFER_RX: usize = 62 * 1024;

pub struct Aqc111 {
    puntos: Puntos,
    mac: [u8; 6],
    version: [u8; 3],
    super_velocidad: bool,
    completa: bool,
    mtu: u16,
    /// Los bits de filtro de RX_CTL.
    filtro: u16,
    grupos: [u8; 8],
    vlan: Option<Vec<u16>>,
    /// Velocidades que se anuncian.
    anuncio: u32,
    /// Lo que dijo la última interrupción: enlace y código de velocidad.
    estado: Option<(bool, u8)>,
    enlace: EstadoEnlace,
    magico: bool,
}

fn leer(usb: &Usb, reg: u16, b: &mut [u8]) -> Result<(), Fallo> {
    let n = b.len() as u16;
    usb.leer_fab(MAC_REG, reg, n, b)
}

fn escribir(usb: &Usb, reg: u16, b: &[u8]) -> Result<(), Fallo> {
    usb.escribir_fab(MAC_REG, reg, b.len() as u16, b)
}

fn byte(usb: &Usb, reg: u16, v: u8) -> Result<(), Fallo> {
    escribir(usb, reg, &[v])
}

fn leer16(usb: &Usb, reg: u16) -> Result<u16, Fallo> {
    let mut b = [0u8; 2];
    leer(usb, reg, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn escribir16(usb: &Usb, reg: u16, v: u16) -> Result<(), Fallo> {
    escribir(usb, reg, &v.to_le_bytes())
}

fn phy(usb: &Usb, v: u32) -> Result<(), Fallo> {
    usb.escribir_fab(PHY_ORDENES, 0, 0, &v.to_le_bytes())
}

impl Aqc111 {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Aqc111, Fallo> {
        use controlador::buses::usb::Velocidad;
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let mut mac = [0u8; 6];
        usb.leer_fab(MAC_DE_FABRICA, 0, 0, &mut mac)?;
        let mut version = [0u8; 3];
        for (i, v) in version.iter_mut().enumerate() {
            leer(usb, VERSION + i as u16, core::slice::from_mut(v))?;
        }
        version[0] &= 0x7f;
        let v = usb.aparato.velocidad();
        let super_velocidad = matches!(v, Velocidad::Super | Velocidad::SuperPlus);
        let todas = velocidades::M100 | velocidades::G1 | velocidades::G2_5 | velocidades::G5;
        let chip = Aqc111 {
            puntos,
            mac: mac_o_azar(Some(mac), diario),
            version,
            super_velocidad,
            completa: v == Velocidad::Completa,
            mtu: 1500,
            filtro: 0,
            grupos: [0; 8],
            vlan: None,
            anuncio: if super_velocidad { todas } else { velocidades::M100 | velocidades::G1 },
            estado: None,
            enlace: EstadoEnlace::default(),
            magico: false,
        };
        chip.encender(usb)?;
        diario.anotar(format!("firmware del PHY {}.{}.{}", version[0], version[1], version[2]));
        Ok(chip)
    }

    fn anunciar(&self, usb: &Usb) -> Result<(), Fallo> {
        let mut v = PHY_ENCENDIDO | PHY_PAUSAS | PHY_BAJAR;
        for (bit, orden) in [(velocidades::M100, 1), (velocidades::G1, 2), (velocidades::G2_5, 4), (velocidades::G5, 8)] {
            if self.anuncio & bit != 0 {
                v |= orden;
            }
        }
        phy(usb, v)
    }

    fn encender(&self, usb: &Usb) -> Result<(), Fallo> {
        phy(usb, PHY_ENCENDIDO)?;
        escribir(usb, DIRECCION, &self.mac)?;
        byte(usb, INT_MASCARA, 0xff)?;
        byte(usb, SWP, 0)?;
        let mut m = [0u8; 1];
        leer(usb, MONITOR, &mut m)?;
        byte(usb, MONITOR, m[0] & !0x1f)?;
        self.anunciar(usb)
    }

    /// La recepción, ya con enlace a `codigo`.
    fn marchar(&self, usb: &Usb, codigo: u8) -> Result<(), Fallo> {
        // Por velocidad: hueco, pausa que se reenvía y cómo agrupa la entrada.
        let (hueco, pausa, cien) = match codigo {
            0x0f => (0x05, [0x00, 0xf8, 0x07], false),
            0x13 => (0x00, [0x00, 0xfb, 0x04], true),
            _ => (0x00, [0x00, 0xf8, 0x07], false),
        };
        byte(usb, HUECO, hueco)?;
        escribir(usb, PAUSA_TX, &pausa)?;
        let cola: [u8; 5] = if self.mtu > 12500 {
            [7, 0x00, 0x01, 0x18, 0xff]
        } else if cien && !self.completa {
            [7, 0xa0, 0x00, 0x14, 0x00]
        } else {
            [7, 0x00, 0x01, 0x1e, 0xff]
        };
        escribir(usb, RX_COLA, &cola)?;
        let agua: u16 = match self.mtu {
            0..=4500 => 0x0810,
            4501..=9500 => 0x1020,
            9501..=12500 => 0x1420,
            _ => 0x1a20,
        };
        escribir16(usb, AGUA, agua)?;
        self.poner_vlan_ctl(usb)?;
        byte(usb, DMA_RX, 0)?;
        byte(usb, DMA_TX, 0)?;
        byte(usb, ARC, 0)?;
        escribir16(usb, RX_CTL, RX_IPE | RX_DIFUSION)?;
        byte(usb, RUTA_MAC, 1)?;
        byte(usb, SALIDA_CTL, 2)?;
        escribir16(usb, MEDIO, 0)?;
        escribir16(usb, MEDIO, M_XGMII | M_COMPLETO)?;
        byte(usb, RX_SUMA, SUMAS)?;
        byte(usb, TX_SUMA, SUMAS)?;
        self.poner_filtro(usb, false)?;
        let mut m = leer16(usb, MEDIO)?;
        if self.mtu > 1500 {
            m |= M_JUMBO;
        }
        escribir16(usb, MEDIO, m | M_RECIBIR | M_PAUSAS)?;
        self.poner_filtro(usb, true)
    }

    fn parar(&self, usb: &Usb) -> Result<(), Fallo> {
        let m = leer16(usb, MEDIO)?;
        escribir16(usb, MEDIO, m & !M_RECIBIR)?;
        escribir16(usb, RX_CTL, RX_IPE | RX_DIFUSION | self.filtro)?;
        // Vacía lo que quedó por salir.
        byte(usb, SALIDA_CTL, 1 | 2)?;
        byte(usb, SALIDA_CTL, 2)
    }

    fn poner_filtro(&self, usb: &Usb, en_marcha: bool) -> Result<(), Fallo> {
        if self.filtro & RX_TABLA != 0 {
            escribir(usb, TABLA, &self.grupos)?;
        }
        let marcha = if en_marcha { RX_MARCHA } else { 0 };
        escribir16(usb, RX_CTL, RX_IPE | RX_DIFUSION | self.filtro | marcha)
    }

    fn poner_vlan_ctl(&self, usb: &Usb) -> Result<(), Fallo> {
        byte(usb, VLAN_CTL, VLAN_VSO | if self.vlan.is_some() { VLAN_FILTRAR } else { 0 })
    }

    /// La tabla entera de VLAN: 256 palabras de 16 bits.
    fn escribir_vlan(&self, usb: &Usb) -> Result<(), Fallo> {
        let mut tabla = [0u16; 256];
        for &v in self.vlan.as_deref().unwrap_or(&[]) {
            if let Some(p) = tabla.get_mut(usize::from(v / 16)) {
                *p |= 1 << (v % 16);
            }
        }
        let ctl = VLAN_VSO | if self.vlan.is_some() { VLAN_FILTRAR } else { 0 };
        for (i, p) in tabla.iter().enumerate() {
            byte(usb, VLAN_DIR, i as u8)?;
            escribir16(usb, VLAN_DATO, *p)?;
            byte(usb, VLAN_CTL, ctl | VLAN_ESCRIBIR)?;
        }
        byte(usb, VLAN_CTL, ctl)
    }
}

impl Chip for Aqc111 {
    fn nombre(&self) -> String {
        String::from("Aquantia AQC111")
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        let rapidas = if self.super_velocidad { velocidades::G2_5 | velocidades::G5 } else { 0 };
        Capacidades {
            mtu_maximo: MTU_MAXIMO,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65535,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M100 | velocidades::G1 | rapidas,
            despierta_magico: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: BUFER_RX, rx_en_vuelo: 4, tx: 0 }
    }

    /// Descriptor de 8 bytes; la trama se rellena a 8.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        let largo = envio.datos.len();
        let mut d = largo as u64 & 0x001f_ffff;
        d |= u64::from(envio.segmentar.unwrap_or(0) & 0x7fff) << 32;
        if let Some(etiqueta) = envio.vlan {
            d |= TX_VLAN | u64::from(etiqueta) << 48;
        }
        let mut total = (largo + 8).next_multiple_of(8);
        if total % self.puntos.paquete == 0 {
            total += 8;
            d |= TX_QUITAR_RELLENO;
        }
        bufer.extend_from_slice(&d.to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        bufer.resize(total, 0);
        Ok(true)
    }

    fn cerrar(&mut self, _bufer: &mut Vec<u8>) -> bool {
        false
    }

    /// Las tramas a 8, con 2 bytes delante; detrás, un descriptor de 8 bytes
    /// por trama y una palabra con cuántas son y dónde empiezan.
    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        let palabra = |d: usize| b.get(d..d + 8).and_then(|p| p.first_chunk()).map(|p| u64::from_le_bytes(*p));
        let Some(fin) = b.len().checked_sub(8) else {
            recibo.errores += 1;
            return;
        };
        let resumen = palabra(fin).unwrap_or(0);
        let cuantas = (resumen & 0x1fff) as usize;
        let tabla = ((resumen & 0xffff_e000) >> 13) as usize;
        if cuantas == 0 || b.len().checked_sub((cuantas + 1) * 8) != Some(tabla) {
            recibo.errores += 1;
            return;
        }
        let mut d = 0;
        for i in 0..cuantas {
            let Some(p) = palabra(tabla + 8 * i) else { break };
            let largo = ((p >> 16) & 0x7fff) as usize;
            let Some(t) = b.get(..tabla).and_then(|t| t.get(d..d + largo)) else {
                recibo.errores += 1;
                return;
            };
            d += largo.next_multiple_of(8);
            if p & RX_TIRAR != 0 || p & RX_BIEN == 0 || largo < 16 {
                recibo.errores += 1;
                continue;
            }
            let tipo = p & 0x1c;
            let bien = p & RX_MAL_IP_L4 == 0 && (tipo == 0x04 || tipo == 0x10);
            let vlan = (p & RX_CON_VLAN != 0).then_some((p >> 32) as u16 & 0x0fff);
            recibo.entregar(t.get(2..).unwrap_or(&[]), suma_si(bien), vlan);
        }
    }

    /// El enlace solo se sabe por aquí: 8 bytes con enlace y velocidad.
    fn interrupcion(&mut self, _usb: &Usb, datos: &[u8]) -> bool {
        let Some(v) = le16(datos, 0) else { return false };
        let nuevo = (v & 0x8000 != 0, ((v & 0x7f00) >> 8) as u8);
        let cambio = self.estado != Some(nuevo);
        self.estado = Some(nuevo);
        cambio
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let Some((arriba, codigo)) = self.estado else { return Ok(self.enlace) };
        let velocidad = match codigo {
            0x0f => 5000,
            0x10 => 2500,
            0x11 => 1000,
            0x13 => 100,
            _ => 0,
        };
        let e = EstadoEnlace {
            arriba,
            velocidad: if arriba { velocidad } else { 0 },
            duplex: if arriba { 2 } else { 0 },
        };
        if e != self.enlace {
            if arriba {
                self.marchar(usb, codigo)?;
            } else {
                self.parar(usb)?;
            }
            self.enlace = e;
        }
        Ok(e)
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        escribir(usb, DIRECCION, &self.mac)
    }

    fn fijar_mtu(&mut self, usb: &Usb, mtu: u16) -> Result<(), Fallo> {
        self.mtu = mtu;
        match self.estado {
            Some((true, codigo)) => self.marchar(usb, codigo),
            _ => Ok(()),
        }
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = 0;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= RX_PROMISCUO;
        }
        if f.todos_los_grupos || f.grupos.len() > 64 {
            v |= RX_TODOS_GRUPOS;
        } else if !f.grupos.is_empty() {
            self.grupos = crate::tabla(&f.grupos);
            v |= RX_TABLA;
        }
        self.filtro = v;
        self.poner_filtro(usb, self.enlace.arriba)
    }

    fn filtrar_vlan(&mut self, usb: &Usb, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(<[u16]>::to_vec);
        self.escribir_vlan(usb)
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        let mias = self.capacidades().velocidades;
        self.anuncio = match como {
            Negociar::Todo => mias,
            Negociar::Solo(v) if v & mias != 0 => v & mias,
            _ => return Err(Fallo::no_soportado("esa velocidad en el AQC111 (solo se anuncian, no se fijan)")),
        };
        self.anunciar(usb)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        if que.enlace {
            return Err(Fallo::no_soportado("despertar por enlace en el AQC111"));
        }
        self.magico = que.magico;
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        let rx = leer16(usb, RX_CTL)? & !RX_MARCHA;
        escribir16(usb, RX_CTL, rx)?;
        let e = leer16(usb, PHY_ENERGIA)?;
        escribir16(usb, PHY_ENERGIA, e | 0x10)?;
        byte(usb, SALIDA_CTL, 2)?;
        let rx = rx & !(RX_TRAMA_DESPERTAR | RX_AP | RX_TABLA);
        escribir16(usb, RX_CTL, rx)?;
        byte(usb, RUTA_MAC, 0)?;
        let medio = leer16(usb, MEDIO)?;
        if !self.magico {
            phy(usb, PHY_ENCENDIDO | PHY_AHORRO)?;
            escribir16(usb, MEDIO, medio & !M_RECIBIR)?;
            return Ok(false);
        }
        // Dirección, banderas (2, paquete mágico) y 283 reservados.
        let mut c = [0u8; 290];
        c[..6].copy_from_slice(&self.mac);
        c[6] = 0x02;
        escribir16(usb, RX_CTL, rx | RX_DIFUSION | RX_MARCHA)?;
        byte(usb, INT_MASCARA, 0)?;
        byte(usb, DMA_RX, 0x80)?;
        byte(usb, RUTA_MAC, 1)?;
        byte(usb, RX_COLA, 7)?;
        byte(usb, RX_COLA + 1, 0)?;
        byte(usb, RX_COLA + 2, 0)?;
        byte(usb, RX_COLA + 3, 0xff)?;
        byte(usb, RX_COLA + 4, 0xff)?;
        escribir16(usb, MEDIO, medio | M_RECIBIR)?;
        usb.escribir_fab(CONFIG_DESPERTAR, 0, 0, &c)?;
        phy(usb, PHY_ENCENDIDO | PHY_PAUSAS | PHY_DESPERTAR)?;
        Ok(true)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        self.estado = None;
        self.enlace = EstadoEnlace::default();
        self.encender(usb)?;
        if self.vlan.is_some() {
            self.escribir_vlan(usb)?;
        }
        Ok(())
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = escribir16(usb, RX_CTL, 0);
        let _ = phy(usb, PHY_ENCENDIDO | PHY_AHORRO);
    }
}
