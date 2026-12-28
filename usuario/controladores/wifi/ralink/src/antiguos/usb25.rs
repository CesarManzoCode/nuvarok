//! RT2570 por USB (el RT2500 en USB): registros de 16 bits por pedidos de control,
//! una salida bulk para todo y una entrada donde cada lectura trae una trama con
//! su descriptor de 16 bytes detrás. No hay aviso de cómo salió cada envío.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Banda, CanalChip, CapacidadesBanda, Enviada, ErrorTx, Mac, TASAS_LEGADAS, Tasa, Trama, limite, mhz_de, recibida,
};
use controlador::buses::usb::AparatoUsb;
use controlador::{Avisos, Con, Fallo};
use mediatek_wifi::bytes;
use mediatek_wifi::usb::Usb;

use super::tablas::{self, Canal};
use super::{
    Circuito, Erp, Filtrado, Llegada, Salida, Sincronia, Tasador, mac_de_eeprom, palabra, plcp, tasa_recibida,
};

/// Pedidos de fabricante.
const MODO: u8 = 1;
const ESCRIBIR_UNO: u8 = 2;
const ESCRIBIR: u8 = 6;
const LEER: u8 = 7;
const LEER_EEPROM: u8 = 9;
const PARAR_RX: u8 = 12;

const MAC_CSR0: u16 = 0x0400;
const MAC_CSR1: u16 = 0x0402;
const MAC_CSR2: u16 = 0x0404;
const MAC_CSR5: u16 = 0x040a;
const MAC_CSR8: u16 = 0x0410;
const MAC_CSR9: u16 = 0x0412;
const MAC_CSR10: u16 = 0x0414;
const MAC_CSR11: u16 = 0x0416;
const MAC_CSR12: u16 = 0x0418;
const MAC_CSR13: u16 = 0x041a;
const MAC_CSR14: u16 = 0x041c;
const MAC_CSR15: u16 = 0x041e;
const MAC_CSR16: u16 = 0x0420;
const MAC_CSR17: u16 = 0x0422;
const MAC_CSR18: u16 = 0x0424;
const MAC_CSR22: u16 = 0x042c;
const TXRX_CSR0: u16 = 0x0440;
const TXRX_CSR1: u16 = 0x0442;
const TXRX_CSR2: u16 = 0x0444;
const TXRX_CSR5: u16 = 0x044a;
const TXRX_CSR10: u16 = 0x0454;
const TXRX_CSR11: u16 = 0x0456;
const TXRX_CSR18: u16 = 0x0464;
const TXRX_CSR19: u16 = 0x0466;
const TXRX_CSR20: u16 = 0x0468;
const TXRX_CSR21: u16 = 0x046a;
const PHY_CSR2: u16 = 0x04c4;
const PHY_CSR4: u16 = 0x04c8;
const PHY_CSR5: u16 = 0x04ca;
const PHY_CSR6: u16 = 0x04cc;
const PHY_CSR7: u16 = 0x04ce;
const PHY_CSR8: u16 = 0x04d0;
const PHY_CSR9: u16 = 0x04d2;
const PHY_CSR10: u16 = 0x04d4;

/// Estados de energía de `MAC_CSR17`.
const DORMIDO: u16 = 1;
const DESPIERTO: u16 = 3;
const DORMIDO: u16 = 1;
/// Autodespertar: retardo tras la baliza en TU (7:0), balizas que se salta
/// (14:8) y activo (15).
const MAC_CSR18: u16 = 0x0424;

/// Bytes de la EEPROM y de un descriptor de envío y de llegada.
const EEPROM: usize = 0x6e;
const TXD: usize = 20;
const RXD: usize = 16;
/// La trama más larga y el tamaño de cada lectura.
const TAM: usize = 2432;
const LECTURA: usize = 4096;

const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;

/// Lo que se recuerda de cada transferencia en vuelo, en orden.
#[derive(Clone, Copy, Default)]
struct Vuelo {
    marca: u32,
    estacion: Option<u16>,
    x100k: u16,
}

pub struct Chip {
    usb: Usb,
    eeprom: Vec<u8>,
    mac: Mac,
    rf: u16,
    revision: u16,
    vuelos: VecDeque<Vuelo>,
    tasador: Tasador,
    esperando: u8,
    encendida: bool,
}

impl Chip {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Chip, Fallo> {
        let usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 1, 1)?;
        let mut chip = Chip {
            usb,
            eeprom: vec![0u8; EEPROM],
            mac: [0; 6],
            rf: 0,
            revision: 0,
            vuelos: VecDeque::new(),
            tasador: Tasador::default(),
            esperando: 0,
            encendida: false,
        };
        let id = chip.leer_exacto(MAC_CSR0).con("identificar el chip")?;
        if id & 0xfff0 != 0 || id & 0xf == 0 {
            return Err(Fallo::no_soportado(&format!("un chip {:#06x} con los identificadores de un RT2570", id)));
        }
        chip.revision = id;
        let mut eeprom = vec![0u8; EEPROM];
        let n = chip.usb.control_leer(LEER_EEPROM, 0, 0, 0, &mut eeprom).con("leer la EEPROM")?;
        if n != EEPROM {
            return Err(Fallo::protocolo(format!("la EEPROM dio {} de {} bytes", n, EEPROM)));
        }
        chip.eeprom = eeprom;
        chip.mac = mac_de_eeprom(&chip.eeprom)?;
        chip.rf = palabra(&chip.eeprom, 0x0b) >> 11;
        if !matches!(chip.rf, 0..=3 | 5 | 0x10) {
            return Err(Fallo::no_soportado(&format!("la radio {:#06x} de un RT2570", chip.rf)));
        }
        Ok(chip)
    }

    fn leer_exacto(&mut self, registro: u16) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        let n = self.usb.control_leer(LEER, 0, 0, registro, &mut b)?;
        if n != 2 {
            return Err(Fallo::protocolo(format!("el registro {:#06x} dio {} bytes", registro, n)));
        }
        Ok(u16::from_le_bytes(b))
    }

    /// Todo unos si el pedido falla.
    fn leer(&mut self, registro: u16) -> u16 {
        if self.usb.ausente() {
            return u16::MAX;
        }
        self.leer_exacto(registro).unwrap_or(u16::MAX)
    }

    /// Un fallo queda anotado en la capa USB.
    fn escribir_bytes(&mut self, registro: u16, datos: &[u8]) {
        if !self.usb.ausente() {
            let _ = self.usb.control_escribir(ESCRIBIR, 0, 0, registro, datos);
        }
    }

    fn escribir(&mut self, registro: u16, v: u16) {
        self.escribir_bytes(registro, &v.to_le_bytes());
    }

    fn cambiar(&mut self, registro: u16, quitar: u16, poner: u16) {
        let v = self.leer(registro) & !quitar | poner;
        self.escribir(registro, v);
    }

    fn pedido(&mut self, pedido: u8, valor: u16, indice: u16) -> Result<(), Fallo> {
        self.usb.control_escribir(pedido, 0, valor, indice, &[])
    }

    fn libre(&mut self, registro: u16, bit: u16) -> bool {
        (0..20).any(|_| {
            let libre = self.leer(registro) & bit == 0;
            if !libre {
                controlador::espera::pausa_us(100);
            }
            libre
        })
    }

    fn bbp_escribir(&mut self, palabra: u8, valor: u8) {
        if self.libre(PHY_CSR8, 1) {
            self.escribir(PHY_CSR7, u16::from(valor) | u16::from(palabra) << 8);
        }
    }

    fn bbp_leer(&mut self, palabra: u8) -> u8 {
        if !self.libre(PHY_CSR8, 1) {
            return 0xff;
        }
        self.escribir(PHY_CSR7, u16::from(palabra) << 8 | 0x8000);
        if !self.libre(PHY_CSR8, 1) {
            return 0xff;
        }
        self.leer(PHY_CSR7) as u8
    }

    fn rf_escribir(&mut self, valor: u32) {
        if self.libre(PHY_CSR10, 0x8000) {
            self.escribir(PHY_CSR9, valor as u16);
            // Los bits altos, 20 en total, y ocupado.
            self.escribir(PHY_CSR10, (valor >> 16) as u16 & 0xff | 20 << 8 | 0x8000);
        }
    }

    fn energia(&mut self, estado: u16) -> Result<(), Fallo> {
        let v = estado << 1 | estado << 3 | u16::from(estado != DESPIERTO) << 9;
        self.escribir(MAC_CSR17, v);
        self.escribir(MAC_CSR17, v | 1);
        for _ in 0..20 {
            let r = self.leer(MAC_CSR17);
            if r >> 5 & 3 == estado && r >> 7 & 3 == estado {
                return Ok(());
            }
            self.escribir(MAC_CSR17, v | 1);
            controlador::espera::pausa_ms(30);
        }
        Err(Fallo::plazo("que la radio cambie de estado de energía"))
    }

    fn registros(&mut self) -> Result<(), Fallo> {
        self.pedido(MODO, 4, 1).con("poner el chip en prueba")?;
        self.pedido(ESCRIBIR_UNO, 0x00f0, 0x0308).con("preparar el USB del chip")?;
        self.cambiar(TXRX_CSR2, 0, 1);
        self.escribir(MAC_CSR13, 0x1111);
        self.escribir(MAC_CSR14, 0x1e11);
        // Reiniciar el MAC y el BBP.
        self.cambiar(MAC_CSR1, 0x04, 0x03);
        self.cambiar(MAC_CSR1, 0x07, 0);
        // Los registros del BBP que el chip escribe solo al enviar.
        for (n, v) in [0x8c8du16, 0x8b8a, 0x8687, 0x0085].into_iter().enumerate() {
            self.escribir(TXRX_CSR5 + 2 * n as u16, v);
        }
        self.cambiar(TXRX_CSR19, 0x1f, 0);
        self.escribir(TXRX_CSR21, 0xe78f);
        self.escribir(MAC_CSR9, 0xff1d);
        self.energia(DESPIERTO)?;
        self.cambiar(MAC_CSR1, 0x07, 0x04);
        if self.revision >= 3 {
            self.cambiar(PHY_CSR2, 0x0002, 0);
        } else {
            self.escribir(PHY_CSR2, 0x0002 | 0x3000);
        }
        self.escribir(MAC_CSR11, 0x0002);
        self.escribir(MAC_CSR22, 0x0053);
        self.escribir(MAC_CSR15, 0x01ee);
        self.escribir(MAC_CSR16, 0);
        self.cambiar(MAC_CSR8, 0x0fff, TAM as u16);
        // Sin cifrado en el chip; el IV iría tras la cabecera de 24 bytes.
        self.cambiar(TXRX_CSR0, 0x1fff, 24 << 3);
        self.cambiar(MAC_CSR18, 0x00ff, 90);
        self.cambiar(PHY_CSR4, 0, 1);
        self.cambiar(TXRX_CSR1, 0, 0x8000);
        Ok(())
    }

    fn arrancar_bbp(&mut self) -> Result<(), Fallo> {
        let listo = controlador::espera::hasta(100_000, || !matches!(self.bbp_leer(0), 0 | 0xff));
        if !listo {
            return Err(Fallo::plazo("que conteste el BBP"));
        }
        for &(r, v) in tablas::BBP_2570 {
            self.bbp_escribir(r, v);
        }
        for i in 0x0e..0x1e {
            let p = palabra(&self.eeprom, i);
            if p != 0 && p != 0xffff {
                self.bbp_escribir((p >> 8) as u8, p as u8);
            }
        }
        // Los ajustes finos del receptor que se calibraron en fábrica.
        for (registro, donde, alto, omision) in [(24u8, 0x31usize, false, 0x40u8), (25, 0x32, false, 0x40), (61, 0x33, false, 0x60), (17, 0x34, true, 0x40)] {
            let p = palabra(&self.eeprom, donde);
            let v = if p == 0xffff {
                omision
            } else if alto {
                (p >> 8) as u8
            } else {
                p as u8
            };
            self.bbp_escribir(registro, v);
        }
        Ok(())
    }

    /// Las antenas que dice la EEPROM: 1 la A, 2 la B, 3 las dos.
    fn antenas(&mut self) {
        let p = palabra(&self.eeprom, 0x0b);
        let valor = |a: u16| match a {
            1 => 0u8,
            3 => 1,
            _ => 2,
        };
        let (tx, rx) = (valor(p >> 2 & 3), valor(p >> 4 & 3));
        let mut r2 = self.bbp_leer(2) & !0x03 | tx;
        let mut r14 = self.bbp_leer(14) & !0x03 | rx;
        // RF2525E y RF5222 invierten las componentes.
        let invertida = self.rf == 5 || self.rf == 0x10;
        if invertida {
            r2 |= 0x04;
        }
        if self.rf == 5 {
            r14 &= !0x04;
        }
        let phy = u16::from(tx) | u16::from(invertida) << 2;
        self.bbp_escribir(2, r2);
        self.bbp_escribir(14, r14);
        self.cambiar(PHY_CSR5, 0x0007, phy);
        self.cambiar(PHY_CSR6, 0x0007, phy);
    }

    fn canales(&self) -> &'static [Canal] {
        match self.rf {
            0 => tablas::RF2522,
            1 => tablas::RF2523,
            2 => tablas::RF2524,
            3 => tablas::RF2525,
            5 => tablas::RF2525E,
            _ => tablas::RF5222,
        }
    }

    /// El descriptor y la trama, con el largo que pide el punto bulk.
    fn armar(&self, s: &Salida<'_>, tasa: usize) -> Vec<u8> {
        let mut largo = (TXD + s.trama.len()).next_multiple_of(2);
        if largo % 64 == 0 {
            largo += 2;
        }
        let p = plcp(s.trama.len(), tasa, s.preambulo_corto);
        let exponente = |v: u16| (u32::from(v.saturating_add(1)).max(2).ilog2()).min(15);
        // Reintentos, acuse, hora, OFDM, número del chip y largo.
        let w0 = u32::from(s.acuse) * 7 << 4
            | u32::from(s.acuse) << 9
            | u32::from(s.hora) << 10
            | u32::from(p.ofdm) << 11
            | u32::from(s.hora) << 12
            | (s.trama.len() as u32) << 16;
        let w1 = u32::from(s.edca.aifsn.min(3)) << 6 | exponente(s.edca.cw_min) << 8 | exponente(s.edca.cw_max) << 12;
        let mut v = Vec::with_capacity(largo);
        v.extend_from_slice(&w0.to_le_bytes());
        v.extend_from_slice(&w1.to_le_bytes());
        v.extend_from_slice(&[p.senal, p.servicio, p.bajo, p.alto]);
        v.resize(TXD, 0);
        v.extend_from_slice(s.trama);
        v.resize(largo, 0);
        v
    }

    fn encolar(&mut self, datos: Vec<u8>, v: Vuelo) -> bool {
        let bien = self.usb.enviar(0, datos);
        if bien {
            self.vuelos.push_back(v);
        }
        bien
    }

    fn parar_baliza(&mut self) {
        // TSF, TBTT y generación de balizas.
        self.cambiar(TXRX_CSR19, 1 | 1 << 3 | 1 << 4, 0);
    }

    /// Una lectura: la trama y, al final, su descriptor.
    fn llegada(&mut self, d: &[u8], l: &mut Llegada) {
        let Some(corte) = d.len().checked_sub(RXD) else { return };
        let (Some(w0), Some(w1)) = (bytes::le32(d, corte), bytes::le32(d, corte + 4)) else { return };
        let largo = (w0 >> 16 & 0x0fff) as usize;
        // Error de PLCP, o un largo que no cabe en lo leído.
        if w0 & 1 << 7 != 0 || largo < 10 || largo > corte {
            l.errores = l.errores.saturating_add(1);
            return;
        }
        let corrige = palabra(&self.eeprom, 0x36) as u8;
        let resta = i32::from(if corrige == 0xff { 120 } else { corrige });
        let senal = (i32::from(w1 as u8) - resta).clamp(-127, 0) as i8;
        let datos = d[..largo].to_vec();
        if w0 & 1 << 5 == 0 {
            self.tasador.oida(&datos, senal);
        }
        l.tramas.push(Trama {
            tasa: tasa_recibida((w1 >> 8) as u8, w0 & 1 << 6 != 0, true),
            senal,
            marcas: if w0 & 1 << 5 != 0 { recibida::FCS_MAL } else { 0 },
            datos,
            ..Trama::default()
        });
    }
}

impl Circuito for Chip {
    fn nombre(&self) -> String {
        format!("RT2570 rev. {}, radio {:#04x}, USB", self.revision, self.rf)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn bandas(&self) -> Vec<CapacidadesBanda> {
        [Banda::G2, Banda::G5]
            .into_iter()
            .filter_map(|banda| {
                let canales: Vec<CanalChip> = self
                    .canales()
                    .iter()
                    .filter(|c| (c.0 > 14) == (banda == Banda::G5))
                    .filter_map(|c| {
                        Some(CanalChip { mhz: mhz_de(banda, c.0)?, potencia_max: 20, limites: limite::SIN_HE | limite::SIN_EHT })
                    })
                    .collect();
                let tasas = if banda == Banda::G2 { 0x0fff } else { 0x0ff0 };
                (!canales.is_empty()).then(|| CapacidadesBanda { banda, canales, tasas, ..CapacidadesBanda::default() })
            })
            .collect()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.usb.cancelar_todo();
        self.vuelos.clear();
        self.registros()?;
        self.arrancar_bbp()?;
        self.antenas();
        if let Some(f) = self.usb.ultimo_fallo().filter(|_| self.usb.ausente()) {
            return Err(Fallo::ausente(&f));
        }
        self.usb.escuchar(1, 4, LECTURA);
        self.encendida = true;
        self.esperando = 0;
        Ok(())
    }

    fn apagar(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        self.cambiar(TXRX_CSR2, 0, 1);
        self.parar_baliza();
        self.escribir(MAC_CSR13, 0x2121);
        self.escribir(MAC_CSR14, 0x2121);
        self.escribir(TXRX_CSR19, 0);
        // Si algo falla ya no hay a quién decírselo: el fallo queda en la capa USB.
        let _ = self.pedido(PARAR_RX, 0, 0);
        let _ = self.energia(DORMIDO);
        self.usb.cancelar_todo();
        self.vuelos.clear();
    }

    fn sintonizar(&mut self, _banda: Banda, numero: u8, dbm: i8) -> Result<(), Fallo> {
        let Some(&(_, [rf1, rf2, rf3, rf4])) = self.canales().iter().find(|c| c.0 == numero) else {
            return Err(Fallo::no_soportado(&format!("el canal {} en esta radio", numero)));
        };
        let grabada = self.eeprom.get(0x1e * 2 + usize::from(numero.saturating_sub(1))).copied().unwrap_or(0xff);
        let grabada = if numero <= 14 && grabada <= 31 { grabada } else { 24 };
        let rf3 = rf3 & !(0x1f << 9) | u32::from(grabada.min(dbm.clamp(0, 31) as u8)) << 9;
        if self.rf == 5 {
            let previo = tablas::RF2525E_PREVIO.get(usize::from(numero.saturating_sub(1))).copied().unwrap_or(rf2);
            self.rf_escribir(previo);
            if rf4 != 0 {
                self.rf_escribir(rf4);
            }
        }
        for v in [rf1, rf2, rf3] {
            self.rf_escribir(v);
        }
        if rf4 != 0 {
            self.rf_escribir(rf4);
        }
        Ok(())
    }

    fn direccion(&mut self, m: &Mac) {
        self.escribir_bytes(MAC_CSR2, m);
    }

    fn bssid(&mut self, m: &Mac) {
        self.escribir_bytes(MAC_CSR5, m);
    }

    fn sincronizar(&mut self, como: Sincronia) {
        // Anticipo de la baliza (preámbulo y cabecera) en unidades de 64 µs.
        let anticipo = (144 + 24 * 80 / 20) >> 6;
        let ventana = if como == Sincronia::Estacion { 0 } else { 2 };
        self.escribir(TXRX_CSR20, anticipo | ventana << 13);
        self.cambiar(TXRX_CSR18, 0x000f, 0);
        self.cambiar(TXRX_CSR19, 0x06, (como.codigo() as u16) << 1);
    }

    fn erp(&mut self, e: &Erp) {
        self.cambiar(TXRX_CSR10, 0x0004, u16::from(e.preambulo_corto) << 2);
        self.escribir(TXRX_CSR11, e.basicas as u16);
        self.cambiar(TXRX_CSR18, 0xfff0, (e.intervalo.clamp(1, 1023) * 4) << 4);
        let ranura = if e.ranura_corta { 9 } else { 20 };
        let sifs = 10;
        self.escribir(MAC_CSR10, ranura);
        self.escribir(MAC_CSR11, sifs);
        self.escribir(MAC_CSR12, sifs + (sifs + 2 * ranura) + 38 * 80 / 10);
    }

    fn filtrar(&mut self, f: &Filtrado) {
        let mut v = u16::from(!f.fcs_mal) << 1 | u16::from(!f.fcs_mal) << 2 | u16::from(!f.control) << 3;
        v |= u16::from(!f.monitor) << 4 | u16::from(!f.monitor && !f.punto) << 5 | 1 << 6;
        self.escribir(TXRX_CSR2, v);
    }

    fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx> {
        if s.trama.len() > TAM || s.trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        if self.usb.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if !self.usb.hay_lugar(0) {
            self.esperando |= 1 << s.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let tasa = if s.acuse { self.tasador.tasa(s.trama, s.tasa) } else { s.tasa };
        let datos = self.armar(s, tasa);
        let v = Vuelo { marca: s.marca, estacion: s.estacion, x100k: TASAS_LEGADAS.get(tasa).copied().unwrap_or(10) };
        if !self.encolar(datos, v) {
            return Err(ErrorTx::ColaLlena);
        }
        Ok(())
    }

    fn baliza(&mut self, b: Option<&Salida<'_>>) -> Result<(), Fallo> {
        self.parar_baliza();
        let Some(s) = b else { return Ok(()) };
        if s.trama.len() > TAM {
            return Err(Fallo::protocolo(format!("una baliza de {} bytes", s.trama.len())));
        }
        let datos = self.armar(s, s.tasa);
        // El chip pide un byte suelto antes de la baliza.
        if !self.encolar(vec![0], Vuelo::default()) || !self.encolar(datos, Vuelo::default()) {
            return Err(Fallo::protocolo("no se pudo mandar la baliza al chip"));
        }
        let parada = self.leer(TXRX_CSR19) & !(1 << 4) | 1 | 1 << 3;
        // Encender la generación dos veces y media: así la toma.
        for v in [parada | 1 << 4, parada, parada | 1 << 4, parada, parada | 1 << 4] {
            self.escribir(TXRX_CSR19, v);
        }
        Ok(())
    }

    fn recoger(&mut self, _numero: u32) -> Llegada {
        let mut l = Llegada::default();
        for (_, d) in self.usb.recibidos() {
            if self.encendida {
                self.llegada(&d, &mut l);
            }
        }
        for _ in self.usb.recoger_envios() {
            let Some(v) = self.vuelos.pop_front() else { break };
            // Sin aviso del chip, «acusada» solo dice que se le entregó.
            if v.marca != 0 {
                l.enviadas.push(Enviada {
                    marca: v.marca,
                    estacion: v.estacion,
                    acusada: true,
                    dormia: false,
                    tasa: Some(Tasa::Legado { x100k: v.x100k, preambulo_corto: false }),
                    intentos: 1,
                    tramas: 1,
                    acusadas: 1,
                });
            }
        }
        if self.esperando != 0 && self.usb.hay_lugar(0) {
            l.hay_lugar = self.esperando;
            self.esperando = 0;
        }
        l
    }

    fn dormir(&mut self, balizas: u8, intervalo: u16) -> Result<(), Fallo> {
        let v = intervalo.saturating_sub(20).min(0xff) | u16::from(balizas.clamp(1, 128) - 1) << 8;
        self.escribir(MAC_CSR18, v);
        self.escribir(MAC_CSR18, v | 0x8000);
        self.energia(DORMIDO)
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        let v = self.leer(MAC_CSR18);
        self.escribir(MAC_CSR18, v & !0x8000);
        self.energia(DESPIERTO)
    }

    fn despierta_solo(&self) -> bool {
        false
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.usb.ultimo_fallo()
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        self.apagar();
    }
}
