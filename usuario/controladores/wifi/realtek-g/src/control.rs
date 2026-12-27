//! El controlador de los 802.11b/g: pone en marcha el MAC y la radio y hace lo
//! que pide el servicio. El cifrado lo hace el servicio y las tasas también.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::espera::pausa_us;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::*;
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;

use crate::bus::{Acuse, Clase, Pedido, Recibida, Tarjeta};
use crate::eeprom::Eeprom;
use crate::radio::{self, Fabrica, Radio, anaparam, configurando, ms};
use crate::regs as r;

/// Reintentos de las tramas de gestión.
const REINTENTOS: u8 = 6;
const SIFS_US: u32 = 10;
/// Las cuatro tasas CCK; las ocho siguientes son OFDM.
const CCK: u16 = 0x000f;

struct Peer {
    id: u16,
    mac: Mac,
    /// Señal media en dBm, multiplicada por 8; 0 si no llegó nada.
    senal: i32,
    tasa_tx: Option<Tasa>,
    tasa_rx: Option<Tasa>,
    reintentos: u64,
    fallidas: u64,
    visto: u64,
}

pub struct Rtl818x {
    t: Box<dyn Tarjeta>,
    clase: Clase,
    nombre: &'static str,
    radio: Radio,
    fabrica: Fabrica,
    direccion: Mac,
    diario: Diario,
    encendida: bool,
    interfaz: Option<Interfaz>,
    monitor: Option<u8>,
    canal: Option<(u8, Canal)>,
    enlace: Option<Enlace>,
    peers: Vec<Peer>,
    filtro: Filtro,
    recorriendo: bool,
    contadores: Contadores,
    reloj: u64,
    lleno: bool,
    /// RX_CONF sin lo que depende del momento.
    recepcion: u32,
    ranura: u32,
    /// AIFSN por cola del chip (voz, video, normal, fondo).
    aifsn: [u8; 4],
}

fn numero_de_tasa(t: Tasa) -> u8 {
    let x = match t {
        Tasa::Legado { x100k, .. } => x100k,
        // Una tasa de 802.11n no existe en estos chips: la más alta.
        _ => 540,
    };
    TASAS_LEGADAS.iter().position(|&v| v == x).unwrap_or(0) as u8
}

/// Lo que ocupa en el aire una trama de `bytes` (con FCS), en µs.
fn en_aire(bytes: u32, tasa: u8, corto: bool) -> u32 {
    let x100k = u32::from(TASAS_LEGADAS[usize::from(tasa.min(11))]);
    if tasa < 4 {
        let preambulo = if corto && tasa != 0 { 96 } else { 192 };
        preambulo + (bytes * 80).div_ceil(x100k)
    } else {
        // Preámbulo y SIGNAL, símbolos de 4 µs y la extensión de 2,4 GHz.
        let por_simbolo = x100k * 4 / 10;
        20 + 4 * (16 + 8 * bytes + 6).div_ceil(por_simbolo) + 6
    }
}

/// La tasa con que se contesta un acuse a una trama enviada a `tasa`.
fn tasa_de_respuesta(tasa: u8) -> u8 {
    match tasa {
        0..=3 => 0,
        // 24, 12 y 6 Mbit/s son las obligatorias.
        8.. => 8,
        6 | 7 => 6,
        _ => 4,
    }
}

/// CWmin o CWmax como exponente.
fn exponente(cw: u16) -> u32 {
    16 - cw.leading_zeros()
}

fn comprobar_direccion(mac: &Mac) -> Result<(), Fallo> {
    if mac[0] & 1 != 0 || *mac == [0; 6] {
        return Err(Fallo::protocolo("la memoria de fábrica no trae una dirección válida"));
    }
    Ok(())
}

impl Rtl818x {
    /// Una 8180 u 8185 PCI.
    pub fn pci(t: Box<dyn Tarjeta>, diario: Diario) -> Result<Rtl818x, Fallo> {
        let conf = t.leer32(r::TX_CONF);
        if let Some(f) = t.tomar_error() {
            return Err(f.en("identificar el chip"));
        }
        let (clase, nombre) = match (conf & r::TX_CONF_VERSION) >> 25 {
            2 => (Clase::R8180, "RTL8180"),
            3 => (Clase::R8180, "RTL8180 F"),
            4 => (Clase::R8185, "RTL8185"),
            5 => (Clase::R8185, "RTL8185 D"),
            6 => return Err(Fallo::no_soportado("el 8187SE (todavía)")),
            v => return Err(Fallo::protocolo(format!("versión de chip desconocida ({})", v))),
        };
        let mut fabrica = Fabrica::nueva();
        t.escribir8(r::EEPROM_CMD, r::EEPROM_PROGRAMAR);
        pausa_us(10);
        let memoria = Eeprom::nueva(t.as_ref());
        let tipo_radio = memoria.leer(0x06) & 0xff;
        fabrica.umbral_portadora = (memoria.leer(0x17) >> 8) as u8;
        let direccion = memoria.direccion();
        for i in 0..7u8 {
            let cck = memoria.leer(0x10 + i).to_le_bytes();
            let ofdm = if clase == Clase::R8180 { [0, 0] } else { memoria.leer(0x20 + i).to_le_bytes() };
            let k = usize::from(i) * 2;
            fabrica.potencia[k] = u16::from_le_bytes([cck[0], ofdm[0]]);
            fabrica.potencia[k + 1] = u16::from_le_bytes([cck[1], ofdm[1]]);
        }
        if clase == Clase::R8180 {
            fabrica.anaparam = u32::from(memoria.leer(0x0d)) | (u32::from(memoria.leer(0x0e)) << 16);
            fabrica.parametros_rf = memoria.leer(0x19);
        }
        t.escribir8(r::EEPROM_CMD, r::EEPROM_NORMAL);
        comprobar_direccion(&direccion)?;
        let radio = match tipo_radio {
            3 => Radio::Sa2400,
            4 => Radio::Max2820,
            5 => Radio::Grf5101,
            9 => {
                if radio::es_z2(t.as_ref(), &fabrica) {
                    Radio::R8225z2Pci
                } else {
                    Radio::R8225Pci
                }
            }
            1 => return Err(Fallo::no_soportado("la radio de Intersil")),
            2 => return Err(Fallo::no_soportado("la radio de RFMD")),
            10 => return Err(Fallo::no_soportado("la radio RTL8255")),
            v => return Err(Fallo::protocolo(format!("radio desconocida ({})", v))),
        };
        Ok(Rtl818x::nueva(t, clase, nombre, radio, fabrica, direccion, diario))
    }

    /// Un 8187 u 8187B USB; `es_b` según su identificador.
    pub fn usb(t: Box<dyn Tarjeta>, es_b: bool, diario: Diario) -> Result<Rtl818x, Fallo> {
        let mut es_b = es_b;
        let mut fabrica = Fabrica::nueva();
        t.escribir8(r::EEPROM_CMD, r::EEPROM_CONFIGURAR);
        pausa_us(10);
        if let Some(f) = t.tomar_error() {
            return Err(f.en("identificar el chip"));
        }
        let memoria = Eeprom::nueva(t.as_ref());
        let direccion = memoria.direccion();
        // Las palabras de potencia: dos canales en cada una.
        let mut bytes = Vec::with_capacity(14);
        for palabra in [0x16u8, 0x17, 0x18, 0x3d, 0x3e] {
            bytes.extend_from_slice(&memoria.leer(palabra).to_le_bytes());
        }
        fabrica.potencia_base = memoria.leer(0x05);
        let pagina = t.leer8(r::PGSELECT) & !1;
        t.escribir8(r::PGSELECT, pagina | 1);
        fabrica.revision_asic = t.leer8(0xfe) & 0x3;
        t.escribir8(r::PGSELECT, pagina);
        let nombre;
        if !es_b {
            match (t.leer32(r::TX_CONF) & r::TX_CONF_VERSION) >> 25 {
                6 => {
                    nombre = "RTL8187B (primeras)";
                    es_b = true;
                    fabrica.rev_b = true;
                }
                5 => nombre = "RTL8187 D",
                _ => nombre = "RTL8187 B",
            }
        } else {
            let rev = t.leer8(0xe1);
            fabrica.rev_b = !matches!(rev, 1 | 2);
            nombre = match rev {
                1 => "RTL8187B revisión D",
                2 => "RTL8187B revisión E",
                _ => "RTL8187B revisión B",
            };
        }
        if es_b {
            for palabra in [0x1bu8, 0x0a] {
                bytes.push(memoria.leer(palabra).to_le_bytes()[0]);
            }
            bytes.extend_from_slice(&memoria.leer(0x1c).to_le_bytes());
        } else {
            for palabra in [0x1bu8, 0x1c] {
                bytes.extend_from_slice(&memoria.leer(palabra).to_le_bytes());
            }
        }
        t.escribir8(r::EEPROM_CMD, r::EEPROM_NORMAL);
        for (p, &b) in fabrica.potencia.iter_mut().zip(bytes.iter()) {
            *p = u16::from(b);
        }
        if let Some(f) = t.tomar_error() {
            return Err(f.en("leer la memoria de fábrica"));
        }
        comprobar_direccion(&direccion)?;
        let (clase, radio) = if es_b {
            (Clase::R8187B, Radio::R8225z2B)
        } else if radio::es_z2(t.as_ref(), &fabrica) {
            (Clase::R8187, Radio::R8225z2Usb)
        } else {
            (Clase::R8187, Radio::R8225Usb)
        };
        Ok(Rtl818x::nueva(t, clase, nombre, radio, fabrica, direccion, diario))
    }

    fn nueva(
        t: Box<dyn Tarjeta>,
        clase: Clase,
        nombre: &'static str,
        radio: Radio,
        fabrica: Fabrica,
        direccion: Mac,
        mut diario: Diario,
    ) -> Rtl818x {
        diario.anotar(format!("{} con radio {}", nombre, radio.nombre()));
        Rtl818x {
            t,
            clase,
            nombre,
            radio,
            fabrica,
            direccion,
            diario,
            encendida: false,
            interfaz: None,
            monitor: None,
            canal: None,
            enlace: None,
            peers: Vec::new(),
            filtro: Filtro::default(),
            recorriendo: false,
            contadores: Contadores::default(),
            reloj: 0,
            lleno: false,
            recepcion: 0,
            ranura: 20,
            aifsn: [2, 2, 7, 3],
        }
    }

    fn es_pci(&self) -> bool {
        matches!(self.clase, Clase::R8180 | Clase::R8185)
    }

    /// Pone los bits de `pone` y quita los de `quita` en un registro de 8 bits.
    fn m8(&self, registro: u16, quita: u8, pone: u8) {
        let v = self.t.leer8(registro);
        self.t.escribir8(registro, (v & !quita) | pone);
    }

    // --- Encendido ----------------------------------------------------------------

    fn iniciar_pci(&mut self) -> Result<(), Fallo> {
        let t = self.t.as_ref();
        t.escribir8(r::CMD, 0);
        let _ = t.leer8(r::CMD);
        ms(10);
        t.escribir16(r::INT_MASK, 0);
        let _ = t.leer8(r::CMD);
        t.escribir8(r::CMD, r::CMD_REINICIAR);
        let _ = t.leer8(r::CMD);
        ms(200);
        if t.leer8(r::CMD) & r::CMD_REINICIAR != 0 {
            return Err(Fallo::nuevo(Causa::PlazoVencido, String::from("el chip no terminó de reiniciarse")));
        }
        t.escribir8(r::EEPROM_CMD, r::EEPROM_CARGAR);
        let _ = t.leer8(r::CMD);
        ms(200);
        // En CardBus se avisa la interrupción por el registro de eventos.
        if t.leer8(r::CONFIG3) & (1 << 3) != 0 {
            self.m8(r::CONFIG3, 0, 1 << 1);
            let femr = t.leer16(r::FEMR);
            t.escribir16(r::FEMR, femr | (1 << 15) | (1 << 14) | (1 << 4));
        }
        t.escribir8(r::MSR, 0);
        if self.clase == Clase::R8180 {
            anaparam(t, Some(self.fabrica.anaparam), None, None);
        }
        self.t.anunciar_anillos();
        let t = self.t.as_ref();
        let vieja = self.clase == Clase::R8180;
        configurando(t, || {
            self.m8(r::CONFIG2, 1 << 3, 0);
            if !vieja {
                self.m8(r::CONFIG2, 0, 1 << 4);
            }
        });
        t.escribir32(r::INT_TIMEOUT, 0);
        if vieja {
            t.escribir8(r::SECURITY, 0);
            t.escribir8(r::PHY_DELAY, 0x6);
            t.escribir8(r::CARRIER_SENSE_COUNTER, 0x4c);
        } else {
            t.escribir8(r::WPA_CONF, 0);
            t.escribir8(r::RATE_FALLBACK, 0);
            self.m8(r::GP_ENABLE, 1 << 6, 0);
            configurando(t, || self.m8(r::CONFIG3, 0, 1 << 2));
            // Según cuánto deje ver el BAR, directo o por la página 1.
            if t.alcanza(0x1ff) {
                t.escribir8(0x1ff, 0x35);
            } else {
                let pagina = t.leer8(r::PGSELECT) & !1;
                t.escribir8(r::PGSELECT, pagina | 1);
                t.escribir8(0xff, 0x35);
                t.escribir8(r::PGSELECT, pagina);
            }
        }
        t.escribir8(r::TX_DMA_POLLING, (1 << 1) | (1 << 2));
        self.radio.iniciar(self.t.as_ref(), &self.fabrica, &mut self.diario);
        self.tasas_basicas(if vieja { 0x3 } else { 0x1f3 });
        Ok(())
    }

    /// Lo que queda por poner en PCI cuando ya se atienden interrupciones.
    fn empezar_pci(&mut self) {
        let t = self.t.as_ref();
        t.escribir32(r::MAR, 0xffff_ffff);
        t.escribir32(r::MAR + 4, 0xffff_ffff);
        let mut rx = r::RX_CONF_SOLO_ERP
            | r::RX_CONF_AUTORESET_PHY
            | r::RX_CONF_GESTION
            | r::RX_CONF_DATOS
            | (7 << 8)
            | r::RX_CONF_DIFUSION
            | r::RX_CONF_GRUPO
            | r::RX_CONF_PROPIAS;
        if self.clase == Clase::R8185 {
            rx |= r::RX_CONF_CSDM1 | r::RX_CONF_CSDM2;
        } else {
            if self.fabrica.parametros_rf & (1 << 2) != 0 {
                rx |= r::RX_CONF_CSDM1;
            }
            if self.fabrica.parametros_rf & (1 << 3) != 0 {
                rx |= r::RX_CONF_CSDM2;
            }
        }
        self.recepcion = rx;
        t.escribir32(r::RX_CONF, rx);
        if self.clase != Clase::R8180 {
            self.m8(r::CW_CONF, r::CW_POR_TRAMA, r::CW_REINTENTOS_POR_TRAMA);
            self.m8(r::TX_AGC_CTL, r::TX_AGC_POR_TRAMA | r::TX_AGC_ANTENA_POR_TRAMA, r::TX_AGC_ANTENA_DEVUELTA);
            t.escribir8(0xec, 0x3f);
        }
        let mut tx = t.leer32(r::TX_CONF);
        tx |= (6 << 21) | r::TX_CONF_SIN_ICV;
        // La numeración la pone el servicio.
        tx &= !(r::TX_CONF_NUMERA | r::TX_CONF_DISCW | r::TX_CONF_SAT_HWPLCP);
        if self.clase != Clase::R8180 {
            tx &= !r::TX_CONF_PROBE_DTS;
        }
        t.escribir32(r::TX_CONF, tx);
        self.m8(r::CMD, 0, r::CMD_RECIBIR | r::CMD_ENVIAR);
    }

    fn reiniciar_usb(&self) -> Result<(), Fallo> {
        let t = self.t.as_ref();
        let v = t.leer8(r::CMD) & (1 << 1);
        t.escribir8(r::CMD, v | r::CMD_REINICIAR);
        if !(0..10).any(|_| {
            ms(2);
            t.leer8(r::CMD) & r::CMD_REINICIAR == 0
        }) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, String::from("el chip no terminó de reiniciarse")));
        }
        t.escribir8(r::EEPROM_CMD, r::EEPROM_CARGAR);
        if !(0..10).any(|_| {
            ms(4);
            t.leer8(r::EEPROM_CMD) & r::EEPROM_CONFIGURAR == 0
        }) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, String::from("el chip no terminó de cargar su memoria de fábrica")));
        }
        Ok(())
    }

    fn analogico_usb(&self, encendido: bool) {
        let t = self.t.as_ref();
        if self.clase == Clase::R8187B {
            let (uno, dos) = if encendido { (0x4509_0658, 0x727f_3f52) } else { (0x5548_0658, 0x7200_3f50) };
            anaparam(t, Some(uno), Some(dos), Some(0));
        } else {
            let (uno, dos) = if encendido { (0xa000_0a59, 0x860c_7312) } else { (0xa00b_eb59, 0x840d_ec11) };
            anaparam(t, Some(uno), Some(dos), None);
        }
    }

    fn iniciar_8187(&mut self) -> Result<(), Fallo> {
        self.analogico_usb(true);
        let t = self.t.as_ref();
        t.escribir16(r::INT_MASK, 0);
        ms(200);
        for v in [0x10, 0x11, 0x00] {
            t.escribir8_usb(0xfe18, v);
        }
        ms(200);
        self.reiniciar_usb()?;
        self.analogico_usb(true);
        let t = self.t.as_ref();
        t.escribir16(r::RF_PINS_SELECT, 0);
        t.escribir8(r::GPIO0, 0);
        t.escribir16(r::RF_PINS_SELECT, 4 << 8);
        t.escribir8(r::GPIO0, 1);
        t.escribir8(r::GP_ENABLE, 0);
        configurando(t, || {
            t.escribir16(0xf4, 0xffff);
            self.m8(r::CONFIG1, 0xc0, 0x80);
        });
        t.escribir32(r::INT_TIMEOUT, 0);
        t.escribir8(r::WPA_CONF, 0);
        t.escribir8(r::RATE_FALLBACK, 0);
        t.escribir8(r::RESP_RATE, 8 << 4);
        t.escribir16(r::BRSR, 0x01f3);
        t.escribir16(r::RF_PINS_SELECT, 0);
        t.escribir8(r::GPIO0, 0);
        let v = t.leer8_usb(0xfe53);
        t.escribir8_usb(0xfe53, v | (1 << 7));
        t.escribir16(r::RF_PINS_SELECT, 4 << 8);
        t.escribir8(r::GPIO0, 0x20);
        t.escribir8(r::GP_ENABLE, 0);
        t.escribir16(r::RF_PINS_OUTPUT, 0x80);
        t.escribir16(r::RF_PINS_SELECT, 0x80);
        t.escribir16(r::RF_PINS_ENABLE, 0x80);
        ms(100);
        t.escribir32(r::RF_TIMING, 0x000a_8008);
        t.escribir16(r::BRSR, 0xffff);
        t.escribir32(r::RF_PARA, 0x0010_0044);
        configurando(t, || t.escribir8(r::CONFIG3, 0x44));
        t.escribir16(r::RF_PINS_ENABLE, 0x1ff7);
        ms(100);
        self.radio.iniciar(self.t.as_ref(), &self.fabrica, &mut self.diario);
        let t = self.t.as_ref();
        t.escribir16(r::BRSR, 0x01f3);
        let pagina = t.leer8(r::PGSELECT) & !1;
        t.escribir8(r::PGSELECT, pagina | 1);
        t.escribir16(0xfe, 0x10);
        t.escribir8(0xfc, 0x80);
        t.escribir8(0xff, 0x60);
        t.escribir8(r::PGSELECT, pagina);
        Ok(())
    }

    fn iniciar_8187b(&mut self) -> Result<(), Fallo> {
        self.analogico_usb(true);
        let t = self.t.as_ref();
        t.escribir8(0x61, 0x10);
        let v = t.leer8(0x62);
        t.escribir8(0x62, v & !(1 << 5));
        t.escribir8(0x62, v | (1 << 5));
        self.reiniciar_usb()?;
        self.analogico_usb(true);
        let t = self.t.as_ref();
        t.escribir16(0x34, 0x0fff);
        self.m8(r::CW_CONF, 0, r::CW_REINTENTOS_POR_TRAMA);
        t.escribir16_pagina(0xe0, 1, 0x0fff);
        t.escribir8_pagina(0xe2, 1, 0);
        t.escribir16_pagina(0xd4, 1, 0xffff);
        configurando(t, || self.m8(r::CONFIG1, 0xc0, 0x80));
        t.escribir8(r::WPA_CONF, 0);
        for &(registro, valor, pagina) in crate::tablas::MAC_8187B.iter() {
            t.escribir8_pagina(u16::from(registro), pagina, valor);
        }
        t.escribir16(r::TID_AC_MAP, 0xfa50);
        t.escribir16(r::INT_MIG, 0);
        t.escribir32_pagina(0xf0, 1, 0);
        t.escribir32_pagina(0xf4, 1, 0);
        t.escribir8_pagina(0xf8, 1, 0);
        t.escribir32(r::RF_TIMING, 0x0000_4001);
        t.escribir16_pagina(0x72, 2, 0x569a);
        t.escribir16(r::RF_PINS_OUTPUT, 0x0480);
        t.escribir16(r::RF_PINS_SELECT, 0x2488);
        t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
        ms(100);
        self.radio.iniciar(self.t.as_ref(), &self.fabrica, &mut self.diario);
        let t = self.t.as_ref();
        t.escribir8(r::CMD, r::CMD_ENVIAR | r::CMD_RECIBIR);
        t.escribir16(r::INT_MASK, 0xffff);
        for (registro, v) in [(0xfe41, 0xf4), (0xfe40, 0x00), (0xfe42, 0x00), (0xfe42, 0x01), (0xfe40, 0x0f), (0xfe42, 0x00), (0xfe42, 0x01)] {
            t.escribir8_usb(registro, v);
        }
        self.m8(0xdb, 0, 1 << 2);
        for (registro, v) in [(0x72, 0x59fa), (0x74, 0x59d2), (0x76, 0x59d2), (0x78, 0x19fa), (0x7a, 0x19fa), (0x7c, 0x00d0)] {
            t.escribir16_pagina(registro, 3, v);
        }
        t.escribir8(0x61, 0);
        t.escribir8_pagina(0x80, 1, 0x0f);
        t.escribir8_pagina(0x83, 1, 0x03);
        t.escribir8(0xda, 0x10);
        t.escribir8_pagina(0x4d, 2, 0x08);
        t.escribir32(r::HSSI_PARA, 0x0600_321b);
        t.escribir16_pagina(0xec, 1, 0x0800);
        t.escribir8(r::ACM_CONTROL, 0);
        t.escribir8(r::MSR, r::MSR_EDCA);
        self.ranura = 9;
        self.aifsn = [2, 2, 7, 3];
        Ok(())
    }

    fn empezar_usb(&mut self) {
        let t = self.t.as_ref();
        let mut rx = r::RX_CONF_SOLO_ERP
            | r::RX_CONF_AUTORESET_PHY
            | r::RX_CONF_BSSID
            | r::RX_CONF_GESTION
            | r::RX_CONF_DATOS
            | (7 << 13)
            | (7 << 10)
            | r::RX_CONF_DIFUSION
            | r::RX_CONF_PROPIAS;
        if self.clase == Clase::R8187B {
            self.recepcion = rx;
            t.escribir32(r::RX_CONF, rx);
            self.m8(r::TX_AGC_CTL, 0x07, 0);
            t.escribir32(
                r::TX_CONF,
                r::TX_CONF_NUMERA | r::TX_CONF_DISREQQSIZE | (7 << 8) | 7 | (7 << 21),
            );
        } else {
            t.escribir16(r::INT_MASK, 0xffff);
            t.escribir32(r::MAR, 0xffff_ffff);
            t.escribir32(r::MAR + 4, 0xffff_ffff);
            // Sin el modo monitor el 8187 no entrega las tramas de grupo.
            rx |= r::RX_CONF_MONITOR;
            self.recepcion = rx;
            t.escribir32(r::RX_CONF, rx);
            self.m8(r::CW_CONF, r::CW_POR_TRAMA, r::CW_REINTENTOS_POR_TRAMA);
            self.m8(r::TX_AGC_CTL, 0x07, 0);
            t.escribir32(r::TX_CONF, r::TX_CONF_CW_MIN | (7 << 21) | r::TX_CONF_SIN_ICV);
            self.m8(r::CMD, 0, r::CMD_ENVIAR | r::CMD_RECIBIR);
        }
    }

    fn arrancar_chip(&mut self) -> Result<(), Fallo> {
        match self.clase {
            Clase::R8180 | Clase::R8185 => self.iniciar_pci()?,
            Clase::R8187 => self.iniciar_8187()?,
            Clase::R8187B => self.iniciar_8187b()?,
        }
        self.escribir_direccion(&self.direccion);
        self.t.arrancar(self.clase)?;
        if self.es_pci() {
            self.empezar_pci();
        } else {
            self.empezar_usb();
        }
        self.sintonizar(1);
        match self.t.tomar_error() {
            Some(f) => Err(f.en("terminar de encender")),
            None => Ok(()),
        }
    }

    fn parar_chip(&mut self) {
        self.t.escribir16(r::INT_MASK, 0);
        self.m8(r::CMD, r::CMD_ENVIAR | r::CMD_RECIBIR, 0);
        self.radio.parar(self.t.as_ref(), &self.fabrica);
        if !self.es_pci() {
            self.analogico_usb(false);
        }
        let t = self.t.as_ref();
        configurando(t, || self.m8(r::CONFIG4, 0, r::CONFIG4_VCOOFF));
        self.t.parar();
        let _ = self.t.tomar_error();
    }

    fn detener(&mut self) {
        if !self.encendida {
            return;
        }
        self.parar_chip();
        self.encendida = false;
        self.olvidar();
    }

    /// Lo puesto por el servicio se pierde al apagar.
    fn olvidar(&mut self) {
        self.interfaz = None;
        self.monitor = None;
        self.canal = None;
        self.enlace = None;
        self.peers.clear();
        self.filtro = Filtro::default();
        self.recorriendo = false;
        self.lleno = false;
    }

    fn exigir_encendida(&self) -> Result<(), Fallo> {
        if self.encendida {
            Ok(())
        } else {
            Err(Fallo::protocolo("la radio está apagada"))
        }
    }

    // --- Ajustes ------------------------------------------------------------------

    fn escribir_direccion(&self, mac: &Mac) {
        let t = self.t.as_ref();
        configurando(t, || {
            if t.es_pci() {
                t.escribir32(r::MAC, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
                t.escribir16(r::MAC + 4, u16::from_le_bytes([mac[4], mac[5]]));
            } else {
                for (i, &b) in (0u16..).zip(mac.iter()) {
                    t.escribir8(r::MAC + i, b);
                }
            }
        });
    }

    fn escribir_bssid(&self, b: &Mac) {
        if self.es_pci() {
            self.t.escribir16(r::BSSID, u16::from_le_bytes([b[0], b[1]]));
            self.t.escribir32(r::BSSID + 2, u32::from_le_bytes([b[2], b[3], b[4], b[5]]));
        } else {
            for (i, &v) in (0u16..).zip(b.iter()) {
                self.t.escribir8(r::BSSID + i, v);
            }
        }
    }

    fn sintonizar(&mut self, numero: u8) {
        if self.es_pci() {
            self.radio.canal(self.t.as_ref(), &self.fabrica, numero);
            return;
        }
        // Lazo en el MAC mientras cambia la radio, para que no salga nada.
        let t = self.t.as_ref();
        let conf = t.leer32(r::TX_CONF);
        t.escribir32(r::TX_CONF, conf | r::TX_CONF_LAZO_MAC);
        self.radio.canal(t, &self.fabrica, numero);
        ms(10);
        t.escribir32(r::TX_CONF, conf);
        t.escribir16(r::ATIM_WND, 2);
        t.escribir16(r::ATIMTR_INTERVAL, 100);
        t.escribir16(r::BEACON_INTERVAL, 100);
        t.escribir16(r::BEACON_INTERVAL_TIME, 100);
    }

    fn filtro_de_recepcion(&self) {
        let mut rx = self.recepcion;
        if self.monitor.is_some() {
            rx |= r::RX_CONF_MONITOR | r::RX_CONF_CONTROL;
        }
        if self.filtro.ajenas || self.filtro.otras_balizas || self.recorriendo {
            rx |= r::RX_CONF_MONITOR;
        }
        if self.filtro.control {
            rx |= r::RX_CONF_CONTROL;
        }
        if self.filtro.fcs_mal {
            rx |= r::RX_CONF_FCS;
        }
        self.t.escribir32(r::RX_CONF, rx);
    }

    fn tasas_basicas(&self, mascara: u16) {
        let vieja = self.clase == Clase::R8180;
        let mascara = if mascara == 0 { if vieja { 0x3 } else { 0x1f3 } } else { mascara & 0x0fff };
        let mayor = 15 - mascara.leading_zeros() as u16;
        match self.clase {
            Clase::R8180 => {
                let v = self.t.leer16(r::BRSR);
                self.t.escribir16(r::BRSR, (v & !3) | mayor.min(3));
            }
            Clase::R8185 => {
                // Si solo hay CCK, las respuestas también pueden ir en OFDM baja.
                let respuestas = if mascara & CCK == mascara { mascara | 0x150 } else { mascara };
                let alta = 15 - respuestas.leading_zeros() as u16;
                let baja = respuestas.trailing_zeros() as u16;
                self.t.escribir16(r::BRSR, mascara);
                self.t.escribir8(r::RESP_RATE, ((alta << 4) | baja) as u8);
            }
            _ => {}
        }
    }

    /// Tiempos de ranura y de espera según la red.
    fn erp(&mut self, ranura_corta: bool, preambulo_corto: bool) {
        self.ranura = if ranura_corta { 9 } else { 20 };
        let t = self.t.as_ref();
        let ranura = self.ranura as u8;
        match self.clase {
            Clase::R8180 => {}
            Clase::R8185 => {
                let difs = SIFS_US + 2 * self.ranura;
                // SIFS más DIFS más un acuse a 1 Mbit/s.
                let eifs = SIFS_US + difs + en_aire(14, 0, false);
                t.escribir8(r::SLOT, ranura);
                t.escribir8(r::SIFS, 0x22);
                t.escribir8(r::DIFS, difs as u8);
                t.escribir8(r::CARRIER_SENSE_COUNTER, eifs.div_ceil(4).min(255) as u8);
                t.escribir8(r::EIFS, (eifs - difs).div_ceil(4).min(255) as u8);
            }
            Clase::R8187 => {
                let difs: u8 = if ranura_corta { 0x14 } else { 0x24 };
                t.escribir8(r::SIFS, 0x22);
                t.escribir8(r::SLOT, ranura);
                t.escribir8(r::DIFS, difs);
                t.escribir8(r::EIFS, 91 - difs);
            }
            Clase::R8187B => {
                let (difs, eifs): (u8, u8) = if ranura_corta { (0x1c, 0x53) } else { (0x32, 0x5b) };
                t.escribir8(r::SIFS, 0x22);
                t.escribir8(r::SLOT, ranura);
                t.escribir8(r::DIFS, difs);
                t.escribir8(r::BRSR + 1, eifs);
                let espera = 112 + 48 + u32::from(difs) + if preambulo_corto { 72 } else { 144 };
                t.escribir8(r::CARRIER_SENSE_COUNTER, espera.div_ceil(4).min(255) as u8);
                for (cola, &registro) in r::AC_8187B.iter().enumerate() {
                    let aifs = u32::from(self.aifsn[cola]) * self.ranura + SIFS_US;
                    t.escribir8(registro, aifs.min(255) as u8);
                }
            }
        }
    }

    fn poner_edca(&mut self, edca: &[Edca; 4]) {
        if self.clase == Clase::R8187B {
            // El chip cuenta las colas de voz a fondo; el servicio, al revés.
            for (cola, q) in edca.iter().rev().enumerate() {
                self.aifsn[cola] = q.aifsn;
                let aifs = (u32::from(q.aifsn) * self.ranura + SIFS_US).min(255);
                let v = (u32::from(q.txop) << 16) | (exponente(q.cw_max) << 12) | (exponente(q.cw_min) << 8) | aifs;
                if let Some(&registro) = r::AC_8187B.get(cola) {
                    self.t.escribir32(registro, v);
                }
            }
        } else if self.clase != Clase::R8180 {
            let q = &edca[Acceso::Normal as usize];
            let v = (exponente(q.cw_min) | (exponente(q.cw_max) << 4)) as u8;
            self.t.escribir8(r::CW_VAL, v);
        }
    }

    // --- Recepción y acuses -------------------------------------------------------

    fn senal(&self, x: &Recibida) -> i8 {
        let v = match self.clase {
            Clase::R8180 => return self.radio.senal_8180(x.agc, x.sq),
            Clase::R8185 => {
                if x.tasa > 3 {
                    -i32::from(x.agc.clamp(25, 90)) - 9
                } else {
                    -i32::from(x.agc.clamp(30, 95))
                }
            }
            Clase::R8187 => -4 - ((27 * i32::from(x.agc)) >> 6),
            Clase::R8187B => 14 - i32::from(x.agc) / 2,
        };
        v.clamp(-127, 0) as i8
    }

    fn recoger(&mut self, recibidas: Vec<Recibida>, acuses: Vec<Acuse>, n: &mut Novedades) {
        let mhz = self.canal.as_ref().map_or(0, |(_, c)| c.primario);
        let interfaz = self.monitor.or(self.interfaz.as_ref().map(|i| i.id));
        let fcs_mal = self.filtro.fcs_mal || self.monitor.is_some();
        for mut x in recibidas {
            if x.fcs_mal {
                self.contadores.rx_errores = self.contadores.rx_errores.saturating_add(1);
                if !fcs_mal {
                    continue;
                }
            }
            if x.datos.len() < 14 {
                continue;
            }
            let senal = self.senal(&x);
            // El chip entrega la trama con su FCS.
            x.datos.truncate(x.datos.len() - 4);
            let tasa = TASAS_LEGADAS
                .get(usize::from(x.tasa))
                .map(|&x100k| Tasa::Legado { x100k, preambulo_corto: x.preambulo_corto });
            self.contadores.rx_tramas = self.contadores.rx_tramas.wrapping_add(1);
            self.contadores.rx_bytes = self.contadores.rx_bytes.wrapping_add(x.datos.len() as u64);
            if let Some(origen) = x.datos.get(10..16)
                && let Some(p) = self.peers.iter_mut().find(|p| p.mac == origen)
            {
                p.visto = self.reloj;
                p.tasa_rx = tasa.or(p.tasa_rx);
                let s = i32::from(senal) * 8;
                p.senal = if p.senal == 0 { s } else { p.senal + (s - p.senal) / 8 };
            }
            n.tramas.push(Trama {
                datos: x.datos,
                mhz,
                senal,
                tasa,
                marcas: if x.fcs_mal { recibida::FCS_MAL } else { 0 },
                tsf: x.tsf,
                interfaz,
                ..Trama::default()
            });
        }
        for a in acuses {
            if !a.acusada {
                self.contadores.tx_errores = self.contadores.tx_errores.saturating_add(1);
            }
            if let Some(p) = a.estacion.and_then(|id| self.peers.iter_mut().find(|p| p.id == id)) {
                p.reintentos = p.reintentos.saturating_add(u64::from(a.intentos.saturating_sub(1)));
                if !a.acusada {
                    p.fallidas = p.fallidas.saturating_add(1);
                }
            }
            n.enviadas.push(Enviada {
                marca: a.marca,
                estacion: a.estacion,
                acusada: a.acusada,
                dormia: false,
                tasa: a.tasa,
                intentos: a.intentos,
                tramas: 1,
                acusadas: u16::from(a.acusada),
            });
        }
    }
}

impl ControladorWifi for Rtl818x {
    fn chip(&self) -> String {
        format!("Realtek {} con radio {}", self.nombre, self.radio.nombre())
    }

    fn mac(&self) -> Mac {
        self.direccion
    }

    fn capacidades(&self) -> Capacidades {
        let canales = (1..=14u8)
            .filter_map(|c| mhz_de(Banda::G2, c))
            .map(|mhz| CanalChip { mhz, potencia_max: 20, limites: 0 })
            .collect();
        Capacidades {
            reparto: Reparto::Equipo,
            sabe: sabe::MONITOR | sabe::INYECTAR,
            bandas: alloc::vec![CapacidadesBanda {
                banda: Banda::G2,
                canales,
                // El 8180 solo tiene 802.11b.
                tasas: if self.clase == Clase::R8180 { CCK } else { 0x0fff },
                ..CapacidadesBanda::default()
            }],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 }],
            antenas_tx: 1,
            antenas_rx: 1,
            intentos_tasa: 1,
            mtu_maximo: 2304,
            max_estaciones: 1,
            ..Capacidades::default()
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendida {
            return Ok(());
        }
        match self.arrancar_chip() {
            Ok(()) => {
                self.encendida = true;
                self.filtro_de_recepcion();
                Ok(())
            }
            Err(f) => {
                self.diario.avisar(format!("no se pudo encender: {}", f));
                self.parar_chip();
                Err(f)
            }
        }
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.detener();
        Ok(())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if !self.encendida {
            return n;
        }
        self.contadores.interrupciones = self.contadores.interrupciones.wrapping_add(1);
        let (mut rx, mut acuses) = (Vec::new(), Vec::new());
        self.t.atender(numero, paquete, &mut rx, &mut acuses);
        self.recoger(rx, acuses, &mut n);
        if self.lleno && self.t.hay_lugar() {
            self.lleno = false;
            n.hay_lugar = 0x0f;
        }
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if !self.encendida || self.t.ausente() {
            return n;
        }
        self.reloj = self.reloj.wrapping_add(1);
        let (mut rx, mut acuses) = (Vec::new(), Vec::new());
        self.t.revisar(&mut rx, &mut acuses);
        self.recoger(rx, acuses, &mut n);
        if let Some(f) = self.t.tomar_error() {
            self.diario.avisar(format!("el transporte falló: {}", f));
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if !self.encendida {
            return Err(ErrorTx::Suspendido);
        }
        if self.t.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if envio.formato != Formato::Dot11 || envio.clave.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let d = envio.datos;
        if d.len() < 10 || d.len() > 2346 {
            return Err(ErrorTx::Medida);
        }
        let tipo = (d[0] >> 2) & 3;
        let gestion = tipo == 0;
        let grupo = d[4] & 1 != 0;
        let sin_acuse = envio.sin_acuse || grupo;
        let intento = envio.tasas.first();
        let basicas = self.enlace.as_ref().map_or(0, |e| e.tasas_basicas);
        let baja = if basicas == 0 { 0 } else { basicas.trailing_zeros().min(11) as u8 };
        let mut tasa = intento.map_or(baja, |i| numero_de_tasa(i.tasa));
        if self.clase == Clase::R8180 {
            tasa = tasa.min(3);
        }
        let corto = self.enlace.as_ref().is_some_and(|e| e.preambulo_corto);
        let bytes = d.len() as u32 + 4;
        let aire = en_aire(bytes, tasa, corto);
        let acuse = SIFS_US + en_aire(14, tasa_de_respuesta(tasa), corto);
        // La protección: CTS a uno mismo en redes con estaciones 802.11b, o RTS
        // si lo pide la tasa elegida.
        let proteger = tasa >= 4 && !sin_acuse && self.enlace.as_ref().is_some_and(|e| e.proteger_erp);
        let (rts, cts_propio) = if proteger || intento.is_some_and(|i| i.cts) {
            (Some(3), true)
        } else if intento.is_some_and(|i| i.rts) && !sin_acuse {
            (Some(baja.min(tasa)), false)
        } else {
            (None, false)
        };
        let duracion_rts = match rts {
            Some(_) if cts_propio => SIFS_US + aire + if sin_acuse { 0 } else { acuse },
            Some(t) => SIFS_US + en_aire(14, t, corto) + SIFS_US + aire + acuse,
            None => 0,
        };
        let reintentos = if sin_acuse {
            0
        } else {
            intento.map_or(REINTENTOS, |i| i.veces.max(1) - 1).min(15)
        };
        // El acceso: 0 voz, 1 video, 2 normal, 3 fondo.
        let cola = 3 - envio.acceso as u8;
        let pedido = Pedido {
            tasa,
            rts,
            cts_propio,
            duracion_rts: duracion_rts.min(u32::from(u16::MAX)) as u16,
            duracion: (SIFS_US + aire).min(u32::from(u16::MAX)) as u16,
            reintentos,
            mas_fragmentos: d[1] & 0x04 != 0,
            cola,
            gestion,
            sin_acuse,
            marca: envio.marca,
            estacion: envio.estacion,
            tasa_pedida: intento.map(|i| i.tasa),
        };
        // La duración de la cabecera la pone quien manda.
        let mut trama = d.to_vec();
        if tipo != 1 && trama.get(2..4) == Some(&[0u8, 0][..]) && !grupo {
            let dur = (acuse.min(u32::from(u16::MAX)) as u16).to_le_bytes();
            trama[2..4].copy_from_slice(&dur);
        }
        let resultado = self.t.enviar(&pedido, &trama);
        match &resultado {
            Ok(()) => {
                self.contadores.tx_tramas = self.contadores.tx_tramas.wrapping_add(1);
                self.contadores.tx_bytes = self.contadores.tx_bytes.wrapping_add(d.len() as u64);
                if let Some(p) = envio.estacion.and_then(|id| self.peers.iter_mut().find(|p| p.id == id))
                    && let Some(i) = intento
                {
                    p.tasa_tx = Some(i.tasa);
                }
            }
            Err(ErrorTx::ColaLlena) => self.lleno = true,
            Err(_) => self.contadores.tx_errores = self.contadores.tx_errores.saturating_add(1),
        }
        resultado
    }

    fn poner_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        match i.modo {
            Modo::Monitor => self.monitor = Some(i.id),
            Modo::PuntoAcceso => return Err(Fallo::no_soportado("ser punto de acceso")),
            Modo::Estacion => {
                if self.interfaz.as_ref().is_some_and(|a| a.id != i.id) {
                    return Err(Fallo::no_soportado("dos interfaces a la vez"));
                }
                self.escribir_direccion(&i.mac);
                self.interfaz = Some(*i);
            }
        }
        self.filtro_de_recepcion();
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if self.monitor == Some(id) {
            self.monitor = None;
        }
        if self.interfaz.as_ref().is_some_and(|i| i.id == id) {
            let edca = if self.clase == Clase::R8187B { r::MSR_EDCA } else { 0 };
            self.t.escribir8(r::MSR, edca | r::MSR_SIN_ENLACE);
            self.interfaz = None;
            self.enlace = None;
            self.peers.clear();
        }
        self.filtro_de_recepcion();
        Ok(())
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if canal.banda != Banda::G2 || !matches!(canal.ancho, Ancho::M20SinHt | Ancho::M20) {
            return Err(Fallo::no_soportado("ese canal: solo 2,4 GHz a 20 MHz"));
        }
        let numero = canal.numero();
        if !(1..=14).contains(&numero) {
            return Err(Fallo::protocolo(format!("no hay canal en {} MHz", canal.primario)));
        }
        self.sintonizar(numero);
        self.canal = Some((id, *canal));
        match self.t.tomar_error() {
            Some(f) => Err(f.en("cambiar de canal")),
            None => Ok(()),
        }
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        if self.canal.as_ref().is_some_and(|(i, _)| *i == id) {
            self.canal = None;
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, _interfaz: u8, _enlace: u8, _contexto: Option<u8>) -> Result<(), Fallo> {
        // Hay un solo canal: toda interfaz está en él.
        Ok(())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        if self.encendida {
            self.recorriendo = si;
            self.filtro_de_recepcion();
        }
    }

    fn configurar_enlace(&mut self, interfaz: u8, e: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        if self.interfaz.as_ref().is_none_or(|i| i.id != interfaz) {
            return Err(Fallo::protocolo("esa interfaz no está puesta"));
        }
        self.enlace = Some(e.clone());
        if cambios & (cambio::BSSID | cambio::ASOCIADO) != 0 {
            self.escribir_bssid(&e.bssid);
            let edca = if self.clase == Clase::R8187B { r::MSR_EDCA } else { 0 };
            let red = if e.bssid != [0; 6] && e.bssid[0] & 1 == 0 { r::MSR_INFRAESTRUCTURA } else { r::MSR_SIN_ENLACE };
            self.t.escribir8(r::MSR, edca | red);
        }
        if cambios & cambio::BALIZA != 0 && e.intervalo != 0 {
            self.t.escribir16(r::BEACON_INTERVAL, e.intervalo);
        }
        if cambios & cambio::TASAS != 0 {
            self.tasas_basicas(e.tasas_basicas);
        }
        if cambios & cambio::ERP != 0 {
            self.erp(e.ranura_corta, e.preambulo_corto);
        }
        if cambios & (cambio::EDCA | cambio::ERP) != 0 {
            self.poner_edca(&e.edca);
        }
        self.filtro_de_recepcion();
        match self.t.tomar_error() {
            Some(f) => Err(f.en("configurar el enlace")),
            None => Ok(()),
        }
    }

    fn estacion(&mut self, e: &Estacion, _estado: EstadoEstacion) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        match self.peers.iter_mut().find(|p| p.id == e.id) {
            Some(p) => p.mac = e.mac,
            None => {
                if !self.peers.is_empty() {
                    return Err(Fallo::protocolo("solo se lleva una estación"));
                }
                self.peers.push(Peer {
                    id: e.id,
                    mac: e.mac,
                    senal: 0,
                    tasa_tx: None,
                    tasa_rx: None,
                    reintentos: 0,
                    fallidas: 0,
                    visto: self.reloj,
                });
            }
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.peers.retain(|p| p.id != id);
        Ok(())
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let p = self.peers.iter().find(|p| p.id == estacion)?;
        Some(MedidasEstacion {
            senal: (p.senal / 8) as i8,
            tasa_tx: p.tasa_tx,
            tasa_rx: p.tasa_rx,
            tx_reintentos: p.reintentos,
            tx_fallidas: p.fallidas,
            sin_actividad_ms: self.reloj.saturating_sub(p.visto).saturating_mul(1000).min(u64::from(u32::MAX)) as u32,
        })
    }

    fn vaciar(&mut self, _interfaz: u8, _tirar: bool) {
        if !self.encendida {
            return;
        }
        for _ in 0..200 {
            if !self.t.en_vuelo() {
                break;
            }
            pausa_us(1000);
        }
    }

    fn tsf(&mut self, _interfaz: u8) -> Option<u64> {
        if !self.encendida {
            return None;
        }
        for _ in 0..3 {
            let alto = self.t.leer32(r::TSFT + 4);
            let bajo = self.t.leer32(r::TSFT);
            if self.t.leer32(r::TSFT + 4) == alto {
                return Some((u64::from(alto) << 32) | u64::from(bajo));
            }
        }
        None
    }

    fn filtrar(&mut self, f: &Filtro) -> Result<(), Fallo> {
        self.exigir_encendida()?;
        self.filtro = *f;
        self.filtro_de_recepcion();
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.contadores.clone();
        let (rx, tx) = self.t.errores();
        c.otros.push((String::from("errores del transporte al recibir"), rx));
        c.otros.push((String::from("errores del transporte al enviar"), tx));
        c
    }
}

impl Comun for Rtl818x {
    fn describir(&self) -> String {
        format!(
            "{}\ndirección {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\nradio {}, canal {}\nestaciones {}",
            ControladorWifi::chip(self),
            self.direccion[0],
            self.direccion[1],
            self.direccion[2],
            self.direccion[3],
            self.direccion[4],
            self.direccion[5],
            if self.encendida { "encendida" } else { "apagada" },
            self.canal.as_ref().map_or(0, |(_, c)| c.numero()),
            self.peers.len()
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.t.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let estaba = self.encendida;
        self.detener();
        if estaba { alloc::vec![String::from("radio apagada")] } else { Vec::new() }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El servicio vuelve a encender y a poner lo suyo.
        self.encendida = false;
        self.olvidar();
        let _ = self.t.tomar_error();
        let conf = self.t.leer32(r::TX_CONF);
        if self.t.ausente() || conf == 0xffff_ffff {
            return Err(Fallo::nuevo(Causa::Ausente, String::from("el chip no está tras reanudar")));
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}
