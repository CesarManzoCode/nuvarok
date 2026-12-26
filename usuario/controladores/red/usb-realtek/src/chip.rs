//! El RTL815x en marcha: descriptores, enlace, filtros, VLAN, contadores,
//! despertar por red y reposo. Los RTL8157 y 8159 usan descriptores de 16
//! bytes; los demás, de 24 al recibir y 8 al enviar.

use red_usb::preludio::*;

use controlador::buses::usb::Velocidad;
use controlador::familias::red::SumaEnvio;
use controlador::firmware::Firmware;

use crate::firmware::{self, Parche};
use crate::inicio::{self, *};
use crate::ocp::{BYTES_SEIS, Ocp, PLA, USB};

const MII: u16 = 0xa400;
const MULTIGIGA: u16 = 0xa5d4;
const CUENTAS: u16 = 0xe890;

const R_2500: u16 = 0x0080;
const R_5000: u16 = 0x0100;
const R_10000: u16 = 0x1000;

const DESPIERTA_ENLACE: u16 = 0x0010;
const DESPIERTA_MAGICO: u16 = 0x0001;

pub struct Rtl815x {
    puntos: Puntos,
    generacion: Gen,
    ver: u16,
    nombre: &'static str,
    velocidad_usb: Velocidad,
    mac: [u8; 6],
    mtu: u16,
    rcr: u32,
    tabla: [u8; 8],
    /// Las VLAN que se entregan, si el chip quita la etiqueta.
    vlan: Option<Vec<u16>>,
    despertar: Despertar,
    parche: Option<Parche>,
}

struct Phy<'a, 'b>(&'a Ocp<'b>);

impl mii::Mii for Phy<'_, '_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        let v = self.0.phy_leer(MII + 2 * u16::from(reg));
        self.0.estado("leer el PHY")?;
        Ok(v)
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        self.0.phy_poner(MII + 2 * u16::from(reg), valor);
        self.0.estado("escribir el PHY")
    }
}

impl Rtl815x {
    pub fn iniciar(usb: &Usb, firmware: &Firmware, diario: &mut Diario) -> Result<Rtl815x, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let r = Ocp::nuevo(usb, false);
        let ver = r.leer16(PLA, PLA_TCR1) & 0x7cf0;
        r.estado("leer la versión del chip")?;
        let Some(&(_, generacion, nombre)) = VERSIONES.iter().find(|v| v.0 == ver) else {
            return Err(Fallo::no_soportado(&format!("la versión de RTL815x {:#06x}, que no se conoce", ver)));
        };
        let parche = firmware::nombre(ver).and_then(|n| match firmware.leer(n).and_then(|d| Parche::nuevo(n, d)) {
            Ok(p) => Some(p),
            Err(f) => {
                diario.avisar(format!("sin parche, el chip sigue con su código de fábrica: {}", f));
                None
            }
        });
        let mut chip = Rtl815x {
            puntos,
            generacion,
            ver,
            nombre,
            velocidad_usb: usb.aparato.velocidad(),
            mac: [0; 6],
            mtu: 1500,
            rcr: 0x0000_000e,
            tabla: [0xff; 8],
            vlan: None,
            despertar: Despertar::default(),
            parche,
        };
        let r = Ocp::nuevo(usb, generacion.nueva());
        inicio::iniciar(&r, generacion, ver, chip.velocidad_usb)?;
        // La del 8152 0x4c00 está en el registro activo; las demás, en la copia
        // que deja la fábrica.
        let mut m = [0u8; 8];
        r.leer_bloque(PLA, if ver == 0x4c00 { PLA_IDR } else { PLA_BACKUP }, &mut m);
        let leida = if r.estado("leer la MAC").is_ok() { seis(&m, 0) } else { None };
        chip.mac = mac_o_azar(leida, diario);
        chip.parchar(&r, diario);
        chip.programar(&r)?;
        chip.anunciar(&r, Negociar::Todo)?;
        if let Some(p) = &chip.parche {
            diario.anotar(format!("parche {} {}", p.nombre, p.version()));
        }
        Ok(chip)
    }

    fn parchar(&mut self, r: &Ocp, diario: &mut Diario) {
        let Some(p) = &self.parche else { return };
        inicio::aldps(r, self.generacion, false);
        if let Err(f) = r.estado("apagar el ahorro del PHY").and_then(|()| p.aplicar(r, self.ver)) {
            diario.avisar(format!("aplicar el parche: {}", f));
        }
        inicio::aldps(r, self.generacion, true);
    }

    fn trama_maxima(&self) -> u16 {
        // Cabecera, etiqueta y CRC.
        self.mtu.saturating_add(14 + 4 + 4)
    }

    fn bufer_rx(&self) -> usize {
        if self.generacion == Gen::G8152 { 16 * 1024 } else { 32 * 1024 }
    }

    fn bufer_tx(&self) -> usize {
        if self.generacion.rapida() { 32 * 1024 } else { 16 * 1024 }
    }

    /// Memorias, MAC, filtros y corte de las transferencias de recepción.
    fn programar(&self, r: &Ocp) -> Result<(), Fallo> {
        inicio::memorias(r, self.generacion, self.ver, self.velocidad_usb, self.trama_maxima())?;
        self.poner_mac(r, self.mac);
        self.poner_vlan(r);
        if self.generacion != Gen::G8152 {
            self.cortar_recepcion(r);
        }
        // Reinicia el filtro de paquetes.
        r.bits16(PLA, 0xc0b4, 0x0001, 0);
        r.bits16(PLA, 0xc0b4, 0, 0x0001);
        self.poner_filtro(r);
        r.bits8(PLA, PLA_CR, 0, CR_EMISOR_RECEPTOR);
        self.avisar_recepcion(r);
        r.bits16(PLA, PLA_MISC_1, RXDY_CERRADO, 0);
        r.estado("programar el MAC")
    }

    /// Cuándo entrega el chip una transferencia sin llenarla.
    fn cortar_recepcion(&self, r: &Ocp) {
        if matches!(self.generacion, Gen::G8156B | Gen::G8157 | Gen::G8159) {
            r.bits16(USB, 0xd4ee, 0x01ff, 0);
        }
        let (descriptor, paso) = if self.generacion.nueva() { (16, 16) } else { (24, 8) };
        let libre = (self.bufer_rx() as u32).saturating_sub(u32::from(self.trama_maxima()) + descriptor + paso);
        if self.generacion == Gen::G8153 {
            r.poner16(USB, 0xd42e, (libre / 4) as u16);
            let ns: u32 = match self.velocidad_usb {
                Velocidad::Super | Velocidad::SuperPlus => 85_000,
                Velocidad::Alta => 250_000,
                _ => 524_280,
            };
            r.poner16(USB, 0xd42c, (ns / 8).min(0xffff) as u16);
        } else {
            r.poner16(USB, 0xd42e, (libre / paso) as u16);
            r.poner16(USB, 0xd42c, if self.generacion == Gen::G8153B { 158 } else { 80 });
            r.poner16(USB, 0xd432, 1875);
            if self.velocidad_usb == Velocidad::Alta {
                r.bits16(USB, 0xb45e, 0x000f, 0x0001);
            }
        }
        if self.ver == 0x7420 {
            r.bits16(PLA, 0xe0ce, 0, 0x0040);
        }
        if self.ver == 0x6010 || self.generacion == Gen::G8156B {
            r.bits16(USB, 0xd4e8, 0x0002, 0);
            espera::pausa_ms(1);
            r.bits16(USB, 0xd4e8, 0, 0x0002);
        }
    }

    fn avisar_recepcion(&self, r: &Ocp) {
        if !matches!(self.generacion, Gen::G8152 | Gen::G8153) {
            r.poner8(USB, 0xd437, 0x03);
        }
    }

    fn poner_mac(&self, r: &Ocp, mac: [u8; 6]) {
        let mut b = [0u8; 8];
        b[..6].copy_from_slice(&mac);
        r.poner8(PLA, PLA_CRWECR, 0xc0);
        r.escribir_bloque(PLA, PLA_IDR, BYTES_SEIS, &b);
        r.poner8(PLA, PLA_CRWECR, 0x00);
    }

    fn poner_vlan(&self, r: &Ocp) {
        let quitar = self.vlan.is_some();
        if self.generacion.rapida() {
            r.bits16(PLA, PLA_RCR1, 0x00c0, if quitar { 0x00c0 } else { 0 });
        } else {
            r.bits16(PLA, PLA_CPCR, 0x0040, if quitar { 0x0040 } else { 0 });
        }
    }

    fn poner_filtro(&self, r: &Ocp) {
        r.escribir_bloque(PLA, 0xcd00, 0x00ff, &self.tabla);
        r.bits32(PLA, PLA_RCR, RCR_ACEPTA, self.rcr);
    }

    /// Anuncia las velocidades y (re)negocia.
    fn anunciar(&self, r: &Ocp, como: Negociar) -> Result<(), Fallo> {
        // El 8153D (0x7420) no tiene 2.5 Gbit/s.
        if self.generacion.rapida() && self.ver != 0x7420 {
            let pide = match como {
                Negociar::Solo(v) => v,
                Negociar::Todo => self.velocidades(),
                Negociar::Fijo(..) => 0,
            };
            let mut v = 0;
            if pide & velocidades::G2_5 != 0 {
                v |= R_2500;
            }
            if pide & velocidades::G5 != 0 && self.generacion.nueva() {
                v |= R_5000;
            }
            if pide & velocidades::G10 != 0 && self.generacion == Gen::G8159 {
                v |= R_10000;
            }
            r.phy_bits(MULTIGIGA, R_2500 | R_5000 | R_10000, v);
            r.estado("anunciar las velocidades de 2.5 Gbit/s en adelante")?;
        }
        mii::negociar(&mut Phy(r), como, true)
    }

    fn velocidades(&self) -> u32 {
        let mut v = velocidades::M10 | velocidades::M100;
        if self.generacion != Gen::G8152 {
            v |= velocidades::G1;
        }
        if self.generacion.rapida() && self.ver != 0x7420 {
            v |= velocidades::G2_5;
        }
        if self.generacion.nueva() {
            v |= velocidades::G5;
        }
        if self.generacion == Gen::G8159 {
            v |= velocidades::G10;
        }
        v
    }

    /// Deja el chip recibiendo por su cuenta, para que reconozca el paquete que
    /// despierta.
    fn fuera_de_banda(&self, r: &Ocp) -> Result<(), Fallo> {
        if self.generacion.rapida() {
            r.bits16(PLA, 0xe0cc, 0, 0x4000);
        }
        r.bits16(USB, 0xcfd8, 0x0001, 0);
        r.bits16(USB, 0xb460, 0x0001, 0);
        inicio::aldps(r, self.generacion, false);
        r.bits8(PLA, 0xe84f, 0x80, 0);
        if self.generacion.rapida() {
            r.poner16(PLA, 0xc0a2, 64 / 16);
            r.poner16(PLA, 0xc0a6, 1024 / 16);
            r.poner16(PLA, 0xc0aa, 4096 / 16);
        } else {
            r.poner32(PLA, 0xc0a0, 0x0180_0003);
            r.poner32(PLA, 0xc0a4, 0x0000_004a);
            r.poner32(PLA, 0xc0a8, 0x0000_005a);
        }
        r.bits32(PLA, PLA_RCR, RCR_ACEPTA, 0);
        r.bits16(PLA, PLA_MISC_1, 0, RXDY_CERRADO);
        inicio::apagar_mac(r, self.generacion)?;
        if !self.generacion.rapida() {
            inicio::esperar_lista(r)?;
            r.bits16(PLA, 0xe8de, 0, 0x8000);
            inicio::esperar_lista(r)?;
        }
        r.poner16(PLA, PLA_RMS, 1522);
        r.bits16(PLA, 0xd1a0, 0, 0x0001);
        r.bits8(PLA, 0xe84f, 0, 0x80 | 0x01);
        if self.generacion.rapida() {
            r.bits16(PLA, 0xe8de, 0, 0x4000);
        }
        r.bits16(PLA, PLA_MISC_1, RXDY_CERRADO, 0);
        r.bits32(PLA, PLA_RCR, 0, 0x0000_000e);
        inicio::aldps(r, self.generacion, true);
        r.estado("dejar el chip escuchando")
    }

    fn armar_despertar(&self, r: &Ocp, que: Despertar) -> Result<(), Fallo> {
        r.poner8(PLA, PLA_CRWECR, 0xc0);
        r.bits16(PLA, PLA_CONFIG34, DESPIERTA_ENLACE, if que.enlace { DESPIERTA_ENLACE } else { 0 });
        // Sin despertar por unidifusión, multidifusión ni difusión.
        r.bits16(PLA, PLA_CONFIG5, 0x0070, 0);
        r.poner8(PLA, PLA_CRWECR, 0x00);
        r.bits16(PLA, PLA_CFG_WOL, DESPIERTA_MAGICO, if que.magico { DESPIERTA_MAGICO } else { 0 });
        r.estado("armar el despertar por red")
    }
}

impl Chip for Rtl815x {
    fn nombre(&self) -> String {
        format!("Realtek {}", self.nombre)
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: if self.generacion == Gen::G8152 { 1500 } else { 9000 },
            suma_envio: true,
            // El 8152 0x4c00 las comprueba mal.
            suma_recepcion: self.ver != 0x4c00,
            segmentacion: (self.bufer_tx() - 64) as u32,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.velocidades(),
            despierta_magico: true,
            despierta_enlace: true,
            ..Capacidades::default()
        }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: self.bufer_rx(), rx_en_vuelo: 4, tx: self.bufer_tx() }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        let (cabecera, paso) = if self.generacion.nueva() { (16, 16) } else { (8, 4) };
        let desde = bufer.len().next_multiple_of(paso);
        let largo = envio.datos.len();
        if !bufer.is_empty() && desde + cabecera + largo > self.bufer_tx() {
            return Ok(false);
        }
        // Primer y último trozo.
        let mut uno: u32 = 1 << 31 | 1 << 30 | (largo as u32 & 0x3ffff);
        let mut dos: u32 = 0;
        let mut copia = None;
        if let Some(mss) = envio.segmentar {
            let s = envio.suma.ok_or(ErrorTx::NoSoportado)?;
            if s.protocolo != 6 || mss == 0 || mss > 0x7ff || s.desde > 0x7f {
                return Err(ErrorTx::NoSoportado);
            }
            uno |= if s.ipv6 { 1 << 27 } else { 1 << 28 };
            uno |= u32::from(s.desde) << 18;
            dos |= u32::from(mss) << 17;
            copia = Some(seudo_sin_largo(envio.datos, &s).ok_or(ErrorTx::Medida)?);
        } else if let Some(s) = envio.suma {
            let tope = if self.generacion.nueva() { 0x3ff } else { 0x7ff };
            if s.desde > tope {
                return Err(ErrorTx::NoSoportado);
            }
            dos |= if s.ipv6 { 1 << 28 } else { 1 << 29 };
            dos |= if s.protocolo == 17 { 1 << 31 } else { 1 << 30 };
            dos |= u32::from(s.desde) << 17;
        }
        if let Some(v) = envio.vlan {
            dos |= 1 << 16 | u32::from(v.swap_bytes());
        }
        bufer.resize(desde, 0);
        bufer.extend_from_slice(&uno.to_le_bytes());
        bufer.extend_from_slice(&dos.to_le_bytes());
        if self.generacion.nueva() {
            bufer.extend_from_slice(&((largo as u32) << 4).to_le_bytes());
            bufer.extend_from_slice(&0xa800_0000u32.to_le_bytes());
        }
        bufer.extend_from_slice(copia.as_deref().unwrap_or(envio.datos));
        Ok(true)
    }

    fn desarmar(&mut self, datos: &[u8], recibo: &mut Recibo) {
        let nueva = self.generacion.nueva();
        let (cabecera, paso) = if nueva { (16, 16) } else { (24, 8) };
        let mut pos = 0usize;
        while let (Some(uno), Some(dos), Some(tres)) = (le32(datos, pos), le32(datos, pos + 4), le32(datos, pos + 8)) {
            let largo = if nueva { (uno >> 17) as usize } else { (uno & 0x7fff) as usize };
            // Con el CRC; cero es el relleno del final.
            if largo == 0 {
                break;
            }
            let inicio = pos + cabecera;
            let Some(trama) = datos.get(inicio..inicio + largo).and_then(|t| t.get(..largo.checked_sub(4)?)) else {
                recibo.errores += 1;
                break;
            };
            let (bien, vlan) = if nueva {
                let ip = tres & (1 << 14 | 1 << 15) != 0;
                let ip_mala = tres & (1 << 14) != 0 && tres & (1 << 26) != 0;
                let udp = tres & (1 << 11) != 0 && tres & (1 << 25) == 0;
                let tcp = tres & (1 << 10) != 0 && tres & (1 << 24) == 0;
                (ip && !ip_mala && (udp || tcp), (uno & 1 << 3 != 0).then(|| ((dos >> 16) as u16).swap_bytes()))
            } else {
                let ip = dos & (1 << 19 | 1 << 20) != 0;
                let ip_mala = dos & (1 << 19) != 0 && tres & (1 << 23) != 0;
                let udp = dos & (1 << 23) != 0 && tres & (1 << 22) == 0;
                let tcp = dos & (1 << 22) != 0 && tres & (1 << 21) == 0;
                (ip && !ip_mala && (udp || tcp), (dos & 1 << 16 != 0).then(|| (dos as u16).swap_bytes()))
            };
            let pasa = match (vlan, &self.vlan) {
                (Some(e), Some(lista)) => lista.contains(&(e & 0x0fff)),
                _ => true,
            };
            if pasa {
                recibo.entregar(trama, suma_si(bien && self.ver != 0x4c00), vlan);
            }
            pos = (inicio + largo).next_multiple_of(paso);
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        let e = r.leer16(PLA, PLA_PHYSTATUS);
        r.estado("leer el enlace (PHYSTATUS)")?;
        if e & 0x0002 == 0 {
            return Ok(EstadoEnlace::default());
        }
        let velocidad = match () {
            _ if e & 0x4000 != 0 => 10_000,
            _ if e & 0x1000 != 0 => 5000,
            _ if e & 0x0400 != 0 => 2500,
            _ if e & 0x0010 != 0 => 1000,
            _ if e & 0x0008 != 0 => 100,
            _ if e & 0x0004 != 0 => 10,
            _ => 0,
        };
        // Con el enlace arriba, el MAC tiene que estar en marcha.
        if r.leer8(PLA, PLA_CR) & CR_EMISOR_RECEPTOR != CR_EMISOR_RECEPTOR {
            r.bits8(PLA, PLA_CR, 0, CR_EMISOR_RECEPTOR);
            self.avisar_recepcion(&r);
            r.estado("poner en marcha el MAC")?;
        }
        Ok(EstadoEnlace { arriba: true, velocidad, duplex: if e & 0x0001 != 0 || velocidad > 1000 { 2 } else { 1 } })
    }

    fn contadores(&self, usb: &Usb, c: &mut Contadores) {
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        let mut b = [0u8; 64];
        r.leer_bloque(PLA, CUENTAS, &mut b);
        if r.estado("leer las cuentas del chip").is_err() {
            return;
        }
        let n = |en: usize, bytes: usize| -> u64 {
            b.get(en..en + bytes).map_or(0, |t| t.iter().rev().fold(0, |v, &x| v << 8 | u64::from(x)))
        };
        for (nombre, en, bytes) in [
            ("enviadas", 0, 8),
            ("recibidas", 8, 8),
            ("errores al enviar", 16, 8),
            ("errores al recibir", 24, 4),
            ("perdidas al recibir", 28, 2),
            ("errores de alineación", 30, 2),
            ("una colisión", 32, 4),
            ("varias colisiones", 36, 4),
            ("unidifusión recibida", 40, 8),
            ("difusión recibida", 48, 8),
            ("multidifusión recibida", 56, 4),
            ("envíos abortados", 60, 2),
            ("envíos sin datos a tiempo", 62, 2),
        ] {
            c.otros.push((format!("chip: {}", nombre), n(en, bytes)));
        }
    }

    fn describir(&self, _usb: &Usb) -> String {
        match &self.parche {
            Some(p) => format!("parche {} {}\n", p.nombre, p.version()),
            None => String::from("sin parche de rtl_nic\n"),
        }
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        self.poner_mac(&r, mac);
        r.estado("cambiar la MAC")?;
        self.mac = mac;
        Ok(())
    }

    fn fijar_mtu(&mut self, usb: &Usb, mtu: u16) -> Result<(), Fallo> {
        let anterior = self.mtu;
        self.mtu = mtu;
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        r.poner16(PLA, PLA_RMS, self.trama_maxima());
        if self.generacion != Gen::G8152 {
            self.cortar_recepcion(&r);
        }
        r.estado("cambiar el MTU").inspect_err(|_| self.mtu = anterior)
    }

    fn filtrar(&mut self, usb: &Usb, filtro: &Filtro) -> Result<(), Fallo> {
        // Propia, difusión y grupos de la tabla.
        let mut rcr = 0x0000_000e;
        let mut tabla = tabla64(&filtro.grupos, |m| crc32_be(m) >> 26);
        // El chip la quiere con los ocho bytes al revés.
        tabla.reverse();
        if filtro.todos_los_grupos {
            tabla = [0xff; 8];
        }
        // No hay sitio para más direcciones propias: se acepta todo.
        if filtro.promiscuo || !filtro.direcciones.is_empty() {
            rcr |= 0x0000_0001;
            tabla = [0xff; 8];
        }
        (self.rcr, self.tabla) = (rcr, tabla);
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        self.poner_filtro(&r);
        r.estado("poner el filtro")
    }

    fn filtrar_vlan(&mut self, usb: &Usb, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(|v| v.to_vec());
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        self.poner_vlan(&r);
        r.estado("cambiar la etiqueta de VLAN")
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        self.anunciar(&Ocp::nuevo(usb, self.generacion.nueva()), como)
    }

    fn despertar_con(&mut self, _usb: &Usb, que: Despertar) -> Result<(), Fallo> {
        self.despertar = que;
        Ok(())
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        let despierta = self.despertar.magico || self.despertar.enlace;
        self.armar_despertar(&r, self.despertar)?;
        if despierta {
            self.fuera_de_banda(&r)?;
        } else {
            self.detener(usb);
        }
        Ok(despierta)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        usb.exigir_configuracion(1)?;
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        inicio::iniciar(&r, self.generacion, self.ver, self.velocidad_usb)?;
        self.armar_despertar(&r, Despertar::default())?;
        if let Some(p) = &self.parche {
            inicio::aldps(&r, self.generacion, false);
            // Lo que no se pueda parchar deja el código de fábrica.
            let parchado = p.aplicar(&r, self.ver);
            inicio::aldps(&r, self.generacion, true);
            if parchado.is_err() {
                self.parche = None;
            }
        }
        self.programar(&r)?;
        self.anunciar(&r, Negociar::Todo)
    }

    fn detener(&mut self, usb: &Usb) {
        let r = Ocp::nuevo(usb, self.generacion.nueva());
        r.bits32(PLA, PLA_RCR, RCR_ACEPTA, 0);
        let _ = inicio::apagar_mac(&r, self.generacion);
    }
}

/// Para partir en segmentos, el chip quiere en el lugar de la suma la de la
/// seudocabecera sin el largo: se calcula de las direcciones de la trama.
fn seudo_sin_largo(trama: &[u8], s: &SumaEnvio) -> Option<Vec<u8>> {
    // La cabecera IP sigue a la Ethernet (con o sin etiqueta).
    let ip = if be16(trama, 12)? == 0x8100 { 18 } else { 14 };
    let direcciones = if s.ipv6 { trama.get(ip + 8..ip + 40)? } else { trama.get(ip + 12..ip + 20)? };
    let mut suma: u32 = u32::from(s.protocolo);
    for p in direcciones.chunks_exact(2) {
        suma = suma.wrapping_add(u32::from(u16::from_be_bytes([p[0], p[1]])));
    }
    while suma >> 16 != 0 {
        suma = (suma & 0xffff) + (suma >> 16);
    }
    let mut copia = trama.to_vec();
    copia.get_mut(usize::from(s.lugar)..usize::from(s.lugar) + 2)?.copy_from_slice(&(suma as u16).to_be_bytes());
    Some(copia)
}
