//! RT2573 (RT2571) por USB: el MAC del RT2561 con los registros por pedidos de
//! control, firmware para su 8051, el descriptor de envío delante de cada trama y
//! el de llegada delante de cada lectura. No hay aviso de cómo salió cada envío.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Banda, CanalChip, CapacidadesBanda, Edca, Enviada, ErrorTx, Mac, TASAS_LEGADAS, Tasa, Trama, limite, mhz_de, recibida,
};
use controlador::buses::usb::AparatoUsb;
use controlador::{Avisos, Con, Fallo, Firmware};
use mediatek_wifi::bytes;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::usb::Usb;

use super::mac61::{self, Antena, MAC_CSR0, MAC_CSR10, MAC_CSR13, TXRX_CSR0, TXRX_CSR9, cola_de};
use super::tablas::{self, Canal};
use super::{
    Circuito, Erp, Filtrado, Llegada, Salida, Sincronia, Tasador, firmware_bueno, mac_de_eeprom, palabra, tasa_recibida,
};

/// Pedidos de fabricante.
const MODO: u8 = 1;
/// En el pedido `MODO`: dormir y despertar.
const DORMIR: u16 = 7;
const DESPERTAR: u16 = 9;
/// Autodespertar: retardo tras la baliza (7:0), balizas que se salta (14:8),
/// activo (15) y lo que tarda en despertar (19:16).
const MAC_CSR11: u32 = 0x302c;
const ESCRIBIR: u8 = 6;
const LEER: u8 = 7;
const LEER_EEPROM: u8 = 9;
const PARAR_RX: u8 = 12;
/// En el pedido `MODO`: arrancar el firmware cargado.
const ARRANCAR: u16 = 8;

const FIRMWARE: u32 = 0x0800;
const HW_BEACON: u32 = 0x2400;
const AIFSN: u32 = 0x0400;
const AC_TXOP: u32 = 0x040c;

const EEPROM: usize = 0x100;
const LARGO_FIRMWARE: usize = 2048;
/// Bytes de un descriptor de envío y de uno de llegada.
const DESCRIPTOR: usize = 24;
const TAM: usize = 2432;
const LECTURA: usize = 4096;
/// Lo que cabe por pedido de control al escribir un bloque.
const BLOQUE: usize = 64;

const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;

/// Los registros del chip, por pedidos de control.
struct Registros(Usb);

impl Bus for Registros {
    fn leer(&mut self, registro: u32) -> u32 {
        self.0.leer32(LEER, 0, registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        self.0.escribir32(ESCRIBIR, 0, registro, valor);
    }

    fn escribir_bloque(&mut self, registro: u32, datos: &[u8]) {
        for (n, trozo) in datos.chunks(BLOQUE).enumerate() {
            if self.0.ausente() {
                return;
            }
            // Un fallo queda anotado en la capa USB.
            let _ = self.0.control_escribir(ESCRIBIR, 0, 0, (registro as usize + n * BLOQUE) as u16, trozo);
        }
    }

    fn ausente(&self) -> bool {
        self.0.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.0.ultimo_fallo()
    }
}

/// Lo que se recuerda de cada transferencia en vuelo, en orden.
#[derive(Clone, Copy, Default)]
struct Vuelo {
    marca: u32,
    estacion: Option<u16>,
    x100k: u16,
}

pub struct Chip {
    r: Registros,
    firmware: Vec<u8>,
    eeprom: Vec<u8>,
    mac: Mac,
    rf: u16,
    revision: u32,
    vuelos: VecDeque<Vuelo>,
    tasador: Tasador,
    esperando: u8,
    encendida: bool,
    banda: Banda,
    potencia: u8,
}

impl Chip {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos, firmware: &Firmware) -> Result<Chip, Fallo> {
        let datos = firmware.leer("rt73.bin")?;
        firmware_bueno(&datos, LARGO_FIRMWARE, "rt73.bin")?;
        let mut usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 1, 1)?;
        let mut eeprom = vec![0u8; EEPROM];
        let n = usb.control_leer(LEER_EEPROM, 0, 0, 0, &mut eeprom).con("leer la EEPROM")?;
        if n != EEPROM {
            return Err(Fallo::protocolo(format!("la EEPROM dio {} de {} bytes", n, EEPROM)));
        }
        let mac = mac_de_eeprom(&eeprom)?;
        let mut r = Registros(usb);
        let id = r.leer(MAC_CSR0);
        if id == u32::MAX || id >> 4 & 0xffff != 0x2573 || id & 0xf == 0 {
            return Err(Fallo::no_soportado(&format!("un chip {:#010x} con los identificadores de un RT2573", id)));
        }
        let antenas = palabra(&eeprom, 0x10);
        let rf = if antenas == 0xffff { 1 } else { antenas >> 11 };
        if !(1..=4).contains(&rf) {
            return Err(Fallo::no_soportado(&format!("la radio {:#04x} de un RT2573", rf)));
        }
        Ok(Chip {
            r,
            firmware: datos,
            eeprom,
            mac,
            rf,
            revision: id,
            vuelos: VecDeque::new(),
            tasador: Tasador::default(),
            esperando: 0,
            encendida: false,
            banda: Banda::G2,
            potencia: 24,
        })
    }

    fn cargar_firmware(&mut self) -> Result<(), Fallo> {
        let estable = controlador::espera::hasta(100_000, || self.r.leer(MAC_CSR0) != 0);
        if !estable {
            return Err(Fallo::plazo("que el RT2573 quede estable"));
        }
        self.r.escribir_bloque(FIRMWARE, &self.firmware);
        self.r.0.control_escribir(MODO, 0, ARRANCAR, 0, &[]).con("arrancar el firmware")
    }

    fn registros(&mut self) -> Result<(), Fallo> {
        mac61::registros(&mut self.r, 0x0718)?;
        self.r.escribir(MAC_CSR13, 0x7f00);
        // Las radios RF5225 y RF2527 miden además por otra entrada.
        let rpi = u32::from(matches!(self.rf, 3 | 4)) << 16;
        self.r.escribir(mac61::PHY_CSR1, 0x0000_23b0 | rpi);
        self.r.escribir(mac61::PHY_CSR5, 0x0004_0a06);
        self.r.escribir(mac61::PHY_CSR6, 0x0008_0606);
        self.r.escribir(mac61::PHY_CSR7, 0x0000_0408);
        mac61::limpiar(&mut self.r, HW_BEACON);
        mac61::reiniciar(&mut self.r);
        Ok(())
    }

    fn externo(&self) -> bool {
        let nic = palabra(&self.eeprom, 0x11);
        nic != 0xffff && nic & 1 << 4 != 0
    }

    /// El selector de antenas para la banda en que está.
    fn antenas(&mut self) {
        let grabadas = match palabra(&self.eeprom, 0x10) {
            // Dos antenas y la B en las dos direcciones.
            0xffff => 2 | 2 << 2 | 2 << 4,
            v => v,
        };
        let cinco = self.banda == Banda::G5;
        let cuadro = grabadas & 1 << 6 != 0;
        let externo = self.externo();
        mac61::selector(&mut self.r, self.banda, externo);
        let rx = match grabadas >> 4 & 3 {
            0 => 2,
            v => v,
        };
        let mut a = Antena::leer(&mut self.r);
        a.multiple(false);
        // RF5226 y RF5225 llevan conmutador de dos bandas; RF2528 y RF2527, de una.
        if matches!(self.rf, 1 | 3) {
            if rx == 3 {
                a.control(2);
                a.fin_de_trama(!cuadro && !cinco);
            } else {
                a.control(1);
                a.fin_de_trama(false);
                a.fija(if (rx == 1) != cinco { 3 } else { 0 });
            }
        } else {
            a.fin_de_trama(!cuadro);
            if rx == 3 {
                a.control(2);
            } else {
                a.control(1);
                a.fija(if rx == 1 { 3 } else { 0 });
            }
        }
        a.escribir(&mut self.r);
    }

    fn canales(&self) -> &'static [Canal] {
        match self.rf {
            1 => tablas::RF5226,
            2 => tablas::RF2528,
            _ => tablas::RF5225_2527,
        }
    }

    /// Solo RF5226 y RF5225 llegan a 5 GHz.
    fn de_dos_bandas(&self) -> bool {
        matches!(self.rf, 1 | 3)
    }

    fn senal(&self, w1: u32) -> i8 {
        let cinco = self.banda == Banda::G5;
        let externo = self.externo();
        let extra = match (cinco, externo) {
            (false, _) => [0; 4],
            (true, true) => [0, 0, 10, 10],
            (true, false) => [0, 0, 8, 6],
        };
        mac61::senal(w1, mac61::resta_de_senal(&self.eeprom, self.banda, externo && !cinco), extra)
    }

    /// El descriptor y la trama.
    fn armar(&self, s: &Salida<'_>, tasa: usize) -> Vec<u8> {
        let s = Salida { tasa, ..*s };
        let [w0, w1, w2] = mac61::palabras(&s, cola_de(s.acceso) as u32);
        // Potencia y avisar al terminar de copiar.
        let w5 = u32::from(self.potencia) << 16 | 1 << 24;
        let mut v = Vec::with_capacity(DESCRIPTOR + s.trama.len() + 8);
        for w in [w0, w1, w2, 0, 0, w5] {
            v.extend_from_slice(&w.to_le_bytes());
        }
        v.extend_from_slice(s.trama);
        v.resize(v.len().next_multiple_of(4), 0);
        v
    }

    fn parar_baliza(&mut self) {
        mac61::parar_balizas(&mut self.r);
        self.r.escribir(HW_BEACON, 0);
    }

    /// Una lectura: el descriptor y, detrás, la trama.
    fn llegada(&mut self, d: &[u8], l: &mut Llegada) {
        let (Some(w0), Some(w1)) = (bytes::le32(d, 0), bytes::le32(d, 4)) else { return };
        let largo = (w0 >> 16 & 0x0fff) as usize;
        let Some(trama) = DESCRIPTOR.checked_add(largo).filter(|_| largo >= 10).and_then(|fin| d.get(DESCRIPTOR..fin)) else {
            l.errores = l.errores.saturating_add(1);
            return;
        };
        let senal = self.senal(w1);
        if w0 & 1 << 6 == 0 {
            self.tasador.oida(trama, senal);
        }
        l.tramas.push(Trama {
            datos: trama.to_vec(),
            senal,
            tasa: tasa_recibida(w1 as u8, w0 & 1 << 7 != 0, true),
            marcas: if w0 & 1 << 6 != 0 { recibida::FCS_MAL } else { 0 },
            ..Trama::default()
        });
    }
}

impl Circuito for Chip {
    fn dormir(&mut self, balizas: u8, intervalo: u16) -> Result<(), Fallo> {
        let v = u32::from(intervalo.saturating_sub(10).min(0xff)) | u32::from(balizas.clamp(1, 128) - 1) << 8 | 5 << 16;
        // Se apaga antes de encenderlo.
        self.r.escribir(MAC_CSR11, v);
        self.r.escribir(MAC_CSR11, v | 1 << 15);
        self.r.0.control_escribir(MODO, 0, DORMIR, 0, &[]).con("dormir el chip")
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        let v = self.r.leer(MAC_CSR11);
        self.r.escribir(MAC_CSR11, v & !0x000f_ffff);
        self.r.0.control_escribir(MODO, 0, DESPERTAR, 0, &[]).con("despertar el chip")
    }

    fn despierta_solo(&self) -> bool {
        false
    }

    fn nombre(&self) -> String {
        format!("RT2573 rev. {}, radio {}, USB", self.revision & 0xf, self.rf)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn bandas(&self) -> Vec<CapacidadesBanda> {
        let bandas: &[Banda] = if self.de_dos_bandas() { &[Banda::G2, Banda::G5] } else { &[Banda::G2] };
        bandas
            .iter()
            .map(|&banda| {
                let canales = self
                    .canales()
                    .iter()
                    .filter(|c| (c.0 > 14) == (banda == Banda::G5))
                    .filter_map(|c| {
                        Some(CanalChip { mhz: mhz_de(banda, c.0)?, potencia_max: 20, limites: limite::SIN_HE | limite::SIN_EHT })
                    })
                    .collect();
                let tasas = if banda == Banda::G2 { 0x0fff } else { 0x0ff0 };
                CapacidadesBanda { banda, canales, tasas, ..CapacidadesBanda::default() }
            })
            .collect()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.r.0.cancelar_todo();
        self.vuelos.clear();
        self.cargar_firmware()?;
        self.registros()?;
        mac61::arrancar_bbp(&mut self.r, tablas::BBP_73, &self.eeprom)?;
        self.banda = Banda::G2;
        self.antenas();
        if let Some(f) = self.r.0.ultimo_fallo().filter(|_| self.r.0.ausente()) {
            return Err(Fallo::ausente(&f));
        }
        self.r.0.escuchar(1, 4, LECTURA);
        self.encendida = true;
        self.esperando = 0;
        Ok(())
    }

    fn apagar(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        self.r.poner(TXRX_CSR0, 1 << 16);
        self.parar_baliza();
        self.r.escribir(MAC_CSR10, 0x1818);
        self.r.escribir(TXRX_CSR9, 0);
        // Si algo falla ya no hay a quién decírselo: el fallo queda en la capa USB.
        let _ = self.r.0.control_escribir(PARAR_RX, 0, 0, 0, &[]);
        let _ = mac61::energia(&mut self.r, false);
        self.r.0.cancelar_todo();
        self.vuelos.clear();
    }

    fn sintonizar(&mut self, banda: Banda, numero: u8, dbm: i8) -> Result<(), Fallo> {
        let Some(&(_, canal)) = self.canales().iter().find(|c| c.0 == numero) else {
            return Err(Fallo::no_soportado(&format!("el canal {} en esta radio", numero)));
        };
        if banda != self.banda {
            self.banda = banda;
            self.antenas();
        }
        self.potencia = mac61::potencia(&self.eeprom, numero).min(dbm.clamp(0, 31) as u8);
        // Las radios RF5225 y RF2527 toman un bit más por registro.
        let ancha = matches!(self.rf, 3 | 4);
        let r3 = mac61::bbp_leer(&mut self.r, 3) & !0x01 | u8::from(!ancha);
        mac61::bbp_escribir(&mut self.r, 3, r3);
        mac61::bbp_escribir(&mut self.r, 94, 6);
        let canal = mac61::ajustar(&self.eeprom, canal, self.potencia);
        mac61::sintetizar(&mut self.r, 20 + u32::from(ancha), canal, 0);
        controlador::espera::pausa_us(10);
        Ok(())
    }

    fn direccion(&mut self, m: &Mac) {
        mac61::direccion(&mut self.r, m);
    }

    fn bssid(&mut self, m: &Mac) {
        mac61::bssid(&mut self.r, m);
    }

    fn sincronizar(&mut self, como: Sincronia) {
        mac61::sincronizar(&mut self.r, como);
    }

    fn erp(&mut self, e: &Erp) {
        mac61::erp(&mut self.r, e);
    }

    fn edca(&mut self, e: &[Edca; 4]) {
        mac61::edca(&mut self.r, e, AIFSN, AC_TXOP);
    }

    fn filtrar(&mut self, f: &Filtrado) {
        mac61::filtrar(&mut self.r, f);
    }

    fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx> {
        if s.trama.len() > TAM || s.trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        if self.r.0.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if !self.r.0.hay_lugar(0) {
            self.esperando |= 1 << s.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let tasa = if s.acuse { self.tasador.tasa(s.trama, s.tasa) } else { s.tasa };
        let mut datos = self.armar(s, tasa);
        // El punto bulk no puede terminar en un paquete entero.
        if datos.len() % 64 == 0 {
            datos.extend_from_slice(&[0; 4]);
        }
        let v = Vuelo { marca: s.marca, estacion: s.estacion, x100k: TASAS_LEGADAS.get(tasa).copied().unwrap_or(10) };
        if !self.r.0.enviar(0, datos) {
            return Err(ErrorTx::ColaLlena);
        }
        self.vuelos.push_back(v);
        Ok(())
    }

    fn baliza(&mut self, b: Option<&Salida<'_>>) -> Result<(), Fallo> {
        self.parar_baliza();
        let Some(s) = b else { return Ok(()) };
        if DESCRIPTOR + s.trama.len().next_multiple_of(4) > 0x100 {
            return Err(Fallo::protocolo(format!("una baliza de {} bytes no cabe en los 232 del chip", s.trama.len())));
        }
        let memoria = self.armar(s, s.tasa);
        self.r.escribir_bloque(HW_BEACON, &memoria);
        mac61::repetir_balizas(&mut self.r);
        Ok(())
    }

    fn recoger(&mut self, _numero: u32) -> Llegada {
        let mut l = Llegada::default();
        for (_, d) in self.r.0.recibidos() {
            if self.encendida {
                self.llegada(&d, &mut l);
            }
        }
        for _ in self.r.0.recoger_envios() {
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
        if self.esperando != 0 && self.r.0.hay_lugar(0) {
            l.hay_lugar = self.esperando;
            self.esperando = 0;
        }
        l
    }

    fn ausente(&self) -> bool {
        self.r.0.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.r.0.ultimo_fallo()
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        self.apagar();
    }
}
