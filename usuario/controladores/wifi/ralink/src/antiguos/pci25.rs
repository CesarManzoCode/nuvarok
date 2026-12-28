//! RT2400 (RT2460) y RT2500 (RT2560) por PCI y CardBus: registros CSR, cuatro
//! anillos de descriptores (datos, prioritario, ATIM y baliza) y uno de llegada.
//! Los dos comparten casi todo; donde no, manda `es_2400`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Acceso, Banda, CanalChip, CapacidadesBanda, Edca, Enviada, ErrorTx, Mac, TASAS_LEGADAS, Tasa, Trama, limite, mhz_de, recibida,
};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Aparato, Coherente, Dma, Vectores};
use controlador::{Avisos, Con, Fallo};
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar, hubo};

use super::tablas::{self, Canal};
use super::{
    Circuito, Erp, Filtrado, Llegada, Salida, Sincronia, campo, leer_93cx6, mac_de_eeprom, palabra, plcp, tasa_recibida,
};

const CSR0: u32 = 0x00;
const CSR1: u32 = 0x04;
const CSR3: u32 = 0x0c;
const CSR5: u32 = 0x14;
const CSR7: u32 = 0x1c;
const CSR8: u32 = 0x20;
const CSR9: u32 = 0x24;
const CSR11: u32 = 0x2c;
const CSR12: u32 = 0x30;
const CSR14: u32 = 0x38;
const CSR18: u32 = 0x48;
const CSR19: u32 = 0x4c;
const CSR21: u32 = 0x54;
const TXCSR0: u32 = 0x60;
const TXCSR1: u32 = 0x64;
const TXCSR2: u32 = 0x68;
const TXCSR3: u32 = 0x6c;
const TXCSR4: u32 = 0x70;
const TXCSR5: u32 = 0x74;
const TXCSR6: u32 = 0x78;
const RXCSR0: u32 = 0x80;
const RXCSR1: u32 = 0x84;
const RXCSR2: u32 = 0x88;
const PCICSR: u32 = 0x8c;
const RXCSR3: u32 = 0x90;
const TXCSR8: u32 = 0x98;
/// En el RT2400 ese mismo registro es `ARCSR0`.
const ARCSR0: u32 = 0x98;
const ARCSR1: u32 = 0x9c;
const CNT0: u32 = 0xa0;
const CNT3: u32 = 0xb8;
const CNT4: u32 = 0xbc;
const PWRCSR0: u32 = 0xc4;
const PSCSR0: u32 = 0xc8;
const PWRCSR1: u32 = 0xd8;
const TIMECSR: u32 = 0xdc;
const MACCSR0: u32 = 0xe0;
const MACCSR1: u32 = 0xe4;
const RALINKCSR: u32 = 0xe8;
const BBPCSR: u32 = 0xf0;
const RFCSR: u32 = 0xf4;
const TXACKCSR0: u32 = 0x110;
const GPIOCSR: u32 = 0x120;
const BCNCSR1: u32 = 0x130;
const MACCSR2: u32 = 0x134;
const TESTCSR: u32 = 0x138;
const ARCSR2: u32 = 0x13c;
const ARTCSR0: u32 = 0x14c;
const BBPCSR1: u32 = 0x15c;

/// Causas de `CSR7` que se atienden: los tres anillos de envío y la llegada.
const CAUSAS: u32 = 1 << 3 | 1 << 4 | 1 << 5 | 1 << 6;

/// Estados de energía de `PWRCSR1`.
const DORMIDO: u32 = 1;
const DESPIERTO: u32 = 3;

/// Entradas de los anillos de datos y de llegada, y de ATIM.
const ENTRADAS: usize = 32;
const ENTRADAS_ATIM: usize = 8;
/// Bytes de cada búfer; `CSR9` los cuenta de a 128.
const TAM: usize = 2432;

/// Bit 0 de la palabra 0 de un descriptor: lo tiene el chip.
const DEL_CHIP: u32 = 1;

/// Lo que se recuerda de cada entrada en vuelo.
#[derive(Clone, Copy, Default)]
struct Vuelo {
    marca: u32,
    estacion: Option<u16>,
    x100k: u16,
    acuse: bool,
}

struct Anillo {
    d: Coherente,
    b: Coherente,
    n: usize,
    /// Bytes de cada descriptor.
    paso: usize,
    cabeza: usize,
    cola: usize,
    vuelos: Vec<Vuelo>,
}

impl Anillo {
    fn nuevo(dma: &Dma, n: usize, paso: usize) -> Result<Anillo, Fallo> {
        Ok(Anillo { d: dma.coherente(n * paso)?, b: dma.coherente(n * TAM)?, n, paso, cabeza: 0, cola: 0, vuelos: vec![Vuelo::default(); n] })
    }

    fn leer(&self, i: usize, palabra: usize) -> u32 {
        self.d.leer32(i * self.paso + palabra * 4)
    }

    fn escribir(&self, i: usize, palabra: usize, v: u32) {
        self.d.escribir::<u32>(i * self.paso + palabra * 4, v);
    }

    fn base(&self) -> u32 {
        self.d.bus() as u32
    }

    fn bufer(&self, i: usize) -> u32 {
        self.b.bus_en(i * TAM) as u32
    }

    fn vaciar(&mut self) {
        for i in 0..self.n {
            for p in 0..self.paso / 4 {
                self.escribir(i, p, 0);
            }
            self.vuelos[i] = Vuelo::default();
        }
        self.cabeza = 0;
        self.cola = 0;
    }

    fn en_uso(&self) -> usize {
        (self.cabeza + self.n - self.cola) % self.n
    }

    fn libres(&self) -> usize {
        self.n - 1 - self.en_uso()
    }
}

pub struct Chip {
    pcie: Pcie,
    vectores: Vectores,
    es_2400: bool,
    eeprom: Vec<u8>,
    mac: Mac,
    rf: u16,
    revision: u16,
    /// 0 prioritario (voz y video), 1 el resto.
    tx: [Anillo; 2],
    atim: Anillo,
    baliza: Anillo,
    rx: Anillo,
    esperando: u8,
    encendida: bool,
    banda: Banda,
}

fn identidad(_r: &controlador::pci::Registros, registro: u32) -> Option<usize> {
    Some(registro as usize)
}

impl Chip {
    pub fn abrir(aparato: Aparato, avisos: &Avisos) -> Result<Chip, Fallo> {
        let mut pcie = Pcie::abrir(aparato, 0x14c, identidad)?;
        let (_, producto, _) = pcie.identidad()?;
        let es_2400 = producto == 0x0101;
        if !es_2400 {
            // Sus registros llegan hasta `BBPCSR1`.
            if pcie.leer(BBPCSR1) == u32::MAX {
                return Err(Fallo::protocolo("el RT2500 no muestra sus registros"));
            }
        }
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1).con("pedir la interrupción")?;
        let dma = Dma::nuevo(&pcie.aparato, 32).con("preparar el DMA")?;
        let paso = if es_2400 { 32 } else { 44 };
        let mut eeprom = vec![0u8; if es_2400 { 0x100 } else { 0x200 }];
        pcie.escribir(CSR8, u32::MAX);
        leer_93cx6(&mut pcie, CSR21, &mut eeprom)?;
        let mac = mac_de_eeprom(&eeprom)?;
        // La palabra de antenas dice también qué radio hay.
        let antenas = palabra(&eeprom, if es_2400 { 0x0b } else { 0x10 });
        let rf = if es_2400 { antenas >> 6 & 1 } else { antenas >> 11 };
        if !es_2400 && !matches!(rf, 0..=4 | 0x10) {
            return Err(Fallo::no_soportado(&format!("la radio {:#06x} de un RT2500", rf)));
        }
        let revision = pcie.leer(CSR0) as u16;
        let mut chip = Chip {
            tx: [Anillo::nuevo(&dma, ENTRADAS, paso)?, Anillo::nuevo(&dma, ENTRADAS, paso)?],
            atim: Anillo::nuevo(&dma, ENTRADAS_ATIM, paso)?,
            baliza: Anillo::nuevo(&dma, 2, paso)?,
            rx: Anillo::nuevo(&dma, ENTRADAS, paso)?,
            pcie,
            vectores,
            es_2400,
            eeprom,
            mac,
            rf,
            revision,
            esperando: 0,
            encendida: false,
            banda: Banda::G2,
        };
        chip.pcie.poner(GPIOCSR, 1 << 8);
        Ok(chip)
    }

    fn campo_de(&mut self, registro: u32, desde: u32, n: u32, v: u32) {
        let mascara = (u32::MAX >> (32 - n)) << desde;
        self.pcie.cambiar(registro, mascara, v << desde & mascara);
    }

    fn bbp_libre(&mut self) -> bool {
        hubo(&mut self.pcie, 10_000, BBPCSR, 1 << 15, 0)
    }

    fn bbp_escribir(&mut self, palabra: u8, valor: u8) {
        if self.bbp_libre() {
            self.pcie.escribir(BBPCSR, u32::from(valor) | u32::from(palabra) << 8 | 1 << 15 | 1 << 16);
        }
    }

    fn bbp_leer(&mut self, palabra: u8) -> u8 {
        if !self.bbp_libre() {
            return 0xff;
        }
        self.pcie.escribir(BBPCSR, u32::from(palabra) << 8 | 1 << 15);
        if !self.bbp_libre() {
            return 0xff;
        }
        self.pcie.leer(BBPCSR) as u8
    }

    fn rf_escribir(&mut self, valor: u32) {
        if hubo(&mut self.pcie, 10_000, RFCSR, 1 << 31, 0) {
            // 20 bits por el primer bus serie.
            self.pcie.escribir(RFCSR, valor & 0x00ff_ffff | 20 << 24 | 1 << 31);
        }
    }

    fn energia(&mut self, estado: u32) -> Result<(), Fallo> {
        let dormir = u32::from(estado != DESPIERTO);
        let v = self.pcie.leer(PWRCSR1) & !0x21f | 1 | estado << 1 | estado << 3 | dormir << 9;
        self.pcie.escribir(PWRCSR1, v);
        for _ in 0..100 {
            let r = self.pcie.leer(PWRCSR1);
            if campo(r, 5, 2) == estado && campo(r, 7, 2) == estado {
                return Ok(());
            }
            self.pcie.escribir(PWRCSR1, v);
            controlador::espera::pausa_ms(10);
        }
        Err(Fallo::plazo("que la radio cambie de estado de energía"))
    }

    fn preparar_colas(&mut self) {
        for a in [&mut self.tx[0], &mut self.tx[1], &mut self.atim, &mut self.baliza, &mut self.rx] {
            a.vaciar();
        }
        for i in 0..self.rx.n {
            if self.es_2400 {
                self.rx.escribir(i, 2, TAM as u32);
            }
            let dir = self.rx.bufer(i);
            self.rx.escribir(i, 1, dir);
            publicar();
            self.rx.escribir(i, 0, DEL_CHIP);
        }
        let v = self.tx[0].paso as u32 | (ENTRADAS as u32) << 8 | (ENTRADAS_ATIM as u32) << 16 | (ENTRADAS as u32) << 24;
        self.pcie.escribir(TXCSR2, v);
        self.pcie.escribir(TXCSR3, self.tx[1].base());
        self.pcie.escribir(TXCSR5, self.tx[0].base());
        self.pcie.escribir(TXCSR4, self.atim.base());
        self.pcie.escribir(TXCSR6, self.baliza.base());
        self.pcie.escribir(RXCSR1, self.rx.paso as u32 | (ENTRADAS as u32) << 8);
        self.pcie.escribir(RXCSR2, self.rx.base());
    }

    fn registros_2500(&mut self) -> Result<(), Fallo> {
        for (n, v) in [0x0002_0002u32, 2, 0x0002_0002, 2].into_iter().enumerate() {
            self.pcie.escribir(PSCSR0 + 4 * n as u32, v);
        }
        self.pcie.cambiar(TIMECSR, 0x7_ffff, 33 | 63 << 8);
        self.campo_de(CSR9, 7, 5, TAM as u32 / 128);
        self.pcie.quitar(CSR11, 1 << 13);
        self.pcie.cambiar(CSR14, 0xffff_ff7f, 0);
        self.pcie.escribir(CNT3, 0);
        // Los registros del BBP que el chip escribe solo al enviar.
        self.pcie.escribir(TXCSR8, 0x8a | 0x8b << 8 | 0x8d << 16 | 0x8c << 24);
        // Cuánto dura un acuse a cada tasa.
        self.pcie.escribir(ARTCSR0, 10 | 20 << 8 | 56 << 16 | 112 << 24);
        self.pcie.escribir(ARTCSR0 + 4, 45 | 37 << 8 | 33 << 16 | 29 << 24);
        self.pcie.escribir(ARTCSR0 + 8, 29 | 25 << 8 | 25 << 16 | 25 << 24);
        self.pcie.escribir(RXCSR3, (47 | 0x80) | (51 | 0x80) << 8 | (42 | 0x80) << 16 | (51 | 0x80) << 24);
        self.pcie.cambiar(PCICSR, 0x3ff, 3 << 3 | 1 << 5 | 1 << 7 | 1 << 8 | 1 << 9);
        self.pcie.escribir(PWRCSR0, 0x3f3b_3100);
        self.pcie.escribir(GPIOCSR, 0x0000_ff00);
        self.pcie.escribir(TESTCSR, 0x0000_00f0);
        self.energia(DESPIERTO)?;
        self.pcie.escribir(MACCSR0, 0x0021_3223);
        self.pcie.escribir(MACCSR1, 0x0023_5518);
        self.campo_de(MACCSR2, 0, 8, 64);
        self.pcie.escribir(RALINKCSR, 17 | 26 << 8 | 1 << 15 | 26 << 24 | 1 << 31);
        self.pcie.escribir(BBPCSR1, 0x8218_8200);
        self.pcie.escribir(TXACKCSR0, 0x0000_0020);
        Ok(())
    }

    fn registros_2400(&mut self) -> Result<(), Fallo> {
        for (n, v) in [0x0002_0002u32, 2, 0x0002_3f20, 2].into_iter().enumerate() {
            self.pcie.escribir(PSCSR0 + 4 * n as u32, v);
        }
        self.pcie.cambiar(TIMECSR, 0x7_ffff, 33 | 63 << 8);
        self.campo_de(CSR9, 7, 5, TAM as u32 / 128);
        self.pcie.cambiar(CSR14, 0xffff_ff7f, 0);
        self.pcie.escribir(CNT3, 0x3f08_0000);
        self.pcie.escribir(ARCSR0, 133 | 134 << 8 | 136 << 16 | 135 << 24);
        self.pcie.cambiar(RXCSR3, 0x00ff_ffff, (3 | 0x80) | (32 | 0x80) << 8 | (36 | 0x80) << 16);
        self.pcie.escribir(PWRCSR0, 0x3f3b_3100);
        self.energia(DESPIERTO)?;
        self.pcie.escribir(MACCSR0, 0x0021_7223);
        self.pcie.escribir(MACCSR1, 0x0023_5518);
        self.campo_de(MACCSR2, 0, 8, 64);
        self.pcie.escribir(RALINKCSR, 17 | 154 << 8 | 154 << 24);
        Ok(())
    }

    fn arrancar_bbp(&mut self) -> Result<(), Fallo> {
        let listo = controlador::espera::hasta(10_000, || !matches!(self.bbp_leer(0), 0 | 0xff));
        if !listo {
            return Err(Fallo::plazo("que conteste el BBP"));
        }
        let tabla = if self.es_2400 { tablas::BBP_2400 } else { tablas::BBP_2500 };
        for &(r, v) in tabla {
            self.bbp_escribir(r, v);
        }
        let (desde, cuantos) = if self.es_2400 { (0x0c, 7) } else { (0x13, 16) };
        for i in desde..desde + cuantos {
            let p = palabra(&self.eeprom, i);
            if p != 0 && p != 0xffff {
                self.bbp_escribir((p >> 8) as u8, p as u8);
            }
        }
        Ok(())
    }

    /// Las antenas que dice la EEPROM: 1 la A, 2 la B, 3 las dos.
    fn antenas(&mut self) {
        let p = palabra(&self.eeprom, if self.es_2400 { 0x0b } else { 0x10 });
        let (tx, rx) = (p >> 2 & 3, p >> 4 & 3);
        if self.es_2400 {
            // Sin preferencia, que elija el chip.
            let valor = |a: u16| match a {
                1 => 0u8,
                2 => 2,
                _ => 1,
            };
            let r1 = self.bbp_leer(1) & !0x03 | valor(tx);
            let r4 = self.bbp_leer(4) & !0x06 | valor(rx) << 1;
            self.bbp_escribir(4, r4);
            self.bbp_escribir(1, r1);
            return;
        }
        let valor = |a: u16| if a == 1 { 0u8 } else { 2 };
        let mut r2 = self.bbp_leer(2) & !0x03 | valor(tx);
        let mut r14 = self.bbp_leer(14) & !0x03 | valor(rx);
        let mut csr = self.pcie.leer(BBPCSR1) & !0x0007_0007 | u32::from(valor(tx)) | u32::from(valor(tx)) << 16;
        // RF2525E y RF5222 invierten las componentes.
        if self.rf == 4 || self.rf == 0x10 {
            r2 |= 0x04;
            csr |= 1 << 2 | 1 << 18;
            if self.rf == 4 {
                r14 &= !0x04;
            }
        }
        self.pcie.escribir(BBPCSR1, csr);
        self.bbp_escribir(14, r14);
        self.bbp_escribir(2, r2);
    }

    fn canales(&self) -> &'static [Canal] {
        if self.es_2400 {
            return tablas::RF242X;
        }
        match self.rf {
            0 => tablas::RF2522,
            1 => tablas::RF2523,
            2 => tablas::RF2524,
            3 => tablas::RF2525,
            4 => tablas::RF2525E,
            _ => tablas::RF5222,
        }
    }

    /// La potencia que la EEPROM calibró para ese canal de 2.4 GHz.
    fn potencia_grabada(&self, numero: u8) -> u8 {
        let desde = if self.es_2400 { 0x13 } else { 0x23 };
        let v = self.eeprom.get(desde * 2 + usize::from(numero.saturating_sub(1))).copied().unwrap_or(0xff);
        if self.es_2400 {
            v.clamp(31, 62) - 31
        } else if numero <= 14 && v <= 31 {
            v
        } else {
            24
        }
    }

    fn mascara_tasas(&self, banda: Banda) -> u16 {
        match banda {
            _ if self.es_2400 => 0x000f,
            Banda::G2 => 0x0fff,
            _ => 0x0ff0,
        }
    }

    /// Los envíos que el chip terminó, de los dos anillos.
    fn terminados(&mut self, l: &mut Llegada) {
        for a in &mut self.tx {
            while a.cola != a.cabeza {
                let i = a.cola;
                let w0 = a.leer(i, 0);
                if w0 & DEL_CHIP != 0 || w0 & 2 == 0 {
                    break;
                }
                let v = a.vuelos[i];
                // Resultado: 0 y 1 salió bien; 2, sin acuse tras todos los intentos.
                let bien = campo(w0, 2, 3) < 2;
                if v.marca != 0 || (v.acuse && v.estacion.is_some()) {
                    l.enviadas.push(Enviada {
                        marca: v.marca,
                        estacion: v.estacion,
                        acusada: bien && v.acuse,
                        dormia: false,
                        tasa: Some(Tasa::Legado { x100k: v.x100k, preambulo_corto: false }),
                        intentos: campo(w0, 5, 3) as u8 + 1,
                        tramas: 1,
                        acusadas: u16::from(bien),
                    });
                }
                if !bien {
                    l.errores = l.errores.saturating_add(1);
                }
                a.escribir(i, 0, 0);
                a.cola = (i + 1) % a.n;
            }
        }
        for acceso in Acceso::TODOS {
            if self.esperando & (1 << acceso as u8) != 0 && self.tx[anillo_de(acceso)].libres() > 4 {
                l.hay_lugar |= 1 << acceso as u8;
            }
        }
        self.esperando &= !l.hay_lugar;
    }

    fn llegadas(&mut self, l: &mut Llegada) {
        let corrige = self.eeprom.get(0x3e * 2).copied().filter(|v| *v != 0xff);
        let resta = i32::from(if self.es_2400 { 100 } else { corrige.unwrap_or(121) });
        for _ in 0..self.rx.n {
            let i = self.rx.cola;
            let w0 = self.rx.leer(i, 0);
            if w0 & DEL_CHIP != 0 {
                break;
            }
            recoger();
            let largo = if self.es_2400 { campo(w0, 16, 16) } else { campo(w0, 16, 12) } as usize;
            let (senal, rssi) = if self.es_2400 {
                (campo(self.rx.leer(i, 2), 24, 8), campo(self.rx.leer(i, 3), 0, 8))
            } else {
                let w2 = self.rx.leer(i, 2);
                (campo(w2, 0, 8), campo(w2, 8, 8))
            };
            // Error de PLCP: lo que sigue no es una trama.
            if w0 & 1 << 7 == 0 && (10..=TAM).contains(&largo) {
                let mut datos = vec![0u8; largo];
                self.rx.b.copiar_de(i * TAM, &mut datos);
                let ofdm = !self.es_2400 && w0 & 1 << 6 != 0;
                l.tramas.push(Trama {
                    datos,
                    senal: (rssi as i32 - resta).clamp(-127, 0) as i8,
                    // El RT2400 da el código del PLCP; el RT2500, en CCK, la tasa.
                    tasa: tasa_recibida(senal as u8, ofdm, !self.es_2400),
                    marcas: if w0 & 1 << 5 != 0 { recibida::FCS_MAL } else { 0 },
                    ..Trama::default()
                });
            } else {
                l.errores = l.errores.saturating_add(1);
            }
            if self.es_2400 {
                self.rx.escribir(i, 2, TAM as u32);
            }
            let dir = self.rx.bufer(i);
            self.rx.escribir(i, 1, dir);
            publicar();
            self.rx.escribir(i, 0, DEL_CHIP);
            self.rx.cola = (i + 1) % self.rx.n;
        }
    }

    /// Llena la entrada `i` de un anillo de envío y se la da al chip.
    fn poner(es_2400: bool, a: &Anillo, i: usize, s: &Salida<'_>) {
        let largo = s.trama.len() as u32;
        a.b.copiar_a(i * TAM, s.trama);
        let p = plcp(s.trama.len(), s.tasa, s.preambulo_corto);
        let (senal, servicio, bajo, alto) = (u32::from(p.senal), u32::from(p.servicio), u32::from(p.bajo), u32::from(p.alto));
        a.escribir(i, 1, a.bufer(i));
        // Acuse, hora y, en el RT2500, OFDM y «el cifrado no es del chip».
        let mut w0 = DEL_CHIP | 2 | u32::from(s.acuse) << 9 | u32::from(s.hora) << 10;
        if es_2400 {
            a.escribir(i, 2, largo | largo << 16);
            // Cada campo del PLCP dice en qué registro del BBP se escribe.
            a.escribir(i, 3, senal | 5 << 8 | 1 << 15 | servicio << 16 | 6 << 24 | 1 << 31);
            a.escribir(i, 4, bajo | 8 << 8 | 1 << 15 | alto << 16 | 7 << 24 | 1 << 31);
            for k in 5..8 {
                a.escribir(i, k, 0);
            }
        } else {
            // Exponentes de la ventana de contienda; el AIFS solo tiene 2 bits.
            let exponente = |v: u16| (u32::from(v.saturating_add(1)).max(2).ilog2()).min(15);
            let contienda = u32::from(s.edca.aifsn.min(3)) << 6 | exponente(s.edca.cw_min) << 8 | exponente(s.edca.cw_max) << 12;
            // La cabecera de 24 bytes: ahí iría el IV.
            a.escribir(i, 2, 24 | contienda);
            a.escribir(i, 3, senal | servicio << 8 | bajo << 16 | alto << 24);
            for k in 4..11 {
                a.escribir(i, k, 0);
            }
            w0 |= u32::from(p.ofdm) << 11 | 1 << 12 | largo << 16;
        }
        publicar();
        a.escribir(i, 0, w0);
    }

    fn parar_baliza(&mut self) {
        // TSF, TBTT y generación de balizas.
        self.pcie.quitar(CSR14, 1 | 1 << 3 | 1 << 6);
    }
}

fn anillo_de(a: Acceso) -> usize {
    match a {
        Acceso::Voz | Acceso::Video => 0,
        _ => 1,
    }
}

impl Circuito for Chip {
    fn nombre(&self) -> String {
        format!("{} rev. {}, radio {:#06x}, PCI", if self.es_2400 { "RT2400" } else { "RT2500" }, self.revision, self.rf)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn bandas(&self) -> Vec<CapacidadesBanda> {
        let mut bandas = Vec::new();
        for banda in [Banda::G2, Banda::G5] {
            let canales: Vec<CanalChip> = self
                .canales()
                .iter()
                .filter(|c| (c.0 > 14) == (banda == Banda::G5))
                .filter_map(|c| {
                    Some(CanalChip { mhz: mhz_de(banda, c.0)?, potencia_max: 20, limites: limite::SIN_HE | limite::SIN_EHT })
                })
                .collect();
            if !canales.is_empty() {
                bandas.push(CapacidadesBanda { banda, canales, tasas: self.mascara_tasas(banda), ..CapacidadesBanda::default() });
            }
        }
        bandas
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.pcie.escribir(CSR8, u32::MAX);
        self.preparar_colas();
        if self.es_2400 {
            self.registros_2400()?;
        } else {
            self.registros_2500()?;
        }
        // Reiniciar el MAC y decirle que el equipo está listo.
        self.pcie.cambiar(CSR1, 7, 1);
        self.pcie.cambiar(CSR1, 5, 4);
        self.pcie.leer(CNT0);
        self.pcie.leer(CNT4);
        self.arrancar_bbp()?;
        self.antenas();
        // Reintentos: 4 de trama larga y 7 de corta.
        self.pcie.cambiar(CSR11, 0xffff_0000, 4 << 16 | 7 << 24);
        self.encendida = true;
        self.esperando = 0;
        let causas = self.pcie.leer(CSR7);
        self.pcie.escribir(CSR7, causas);
        self.pcie.escribir(CSR8, !CAUSAS);
        let _ = self.vectores.confirmar(0);
        Ok(())
    }

    fn apagar(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        self.pcie.escribir(CSR8, u32::MAX);
        self.pcie.poner(RXCSR0, 1);
        // Abortar los envíos.
        self.pcie.escribir(TXCSR0, 1 << 3);
        self.parar_baliza();
        // Si no llega a dormirse, igual quedó sin DMA ni interrupciones.
        let _ = self.energia(DORMIDO);
    }

    fn sintonizar(&mut self, banda: Banda, numero: u8, dbm: i8) -> Result<(), Fallo> {
        let Some(&(_, [mut rf1, mut rf2, mut rf3, rf4])) = self.canales().iter().find(|c| c.0 == numero) else {
            return Err(Fallo::no_soportado(&format!("el canal {} en esta radio", numero)));
        };
        self.banda = banda;
        let grabada = self.potencia_grabada(numero);
        let potencia = grabada.min(dbm.clamp(0, 31) as u8);
        if self.es_2400 {
            rf1 |= 1 << 17;
            rf3 |= 1 << 8;
            self.rf_escribir(rf1);
            self.rf_escribir(rf2);
            self.rf_escribir(rf3);
            // El RF2421 pide pasar antes por una frecuencia intermedia.
            if self.rf != 0 {
                self.rf_escribir(rf1);
                self.rf_escribir(0x000c_2a32);
                self.rf_escribir(rf3);
                controlador::espera::pausa_ms(1);
                self.rf_escribir(rf1);
                self.rf_escribir(rf2);
                self.rf_escribir(rf3);
                controlador::espera::pausa_ms(1);
                self.rf_escribir(rf1 & !(1 << 17));
                self.rf_escribir(rf3 & !(1 << 8));
            }
            self.bbp_escribir(3, 62 - (potencia.clamp(31, 62) - 31));
            return Ok(());
        }
        rf3 = rf3 & !(0x1f << 9) | u32::from(potencia) << 9 | 1 << 8;
        let es_2523 = self.rf == 1;
        if !es_2523 {
            rf1 |= 1 << 17;
        }
        if self.rf == 3 {
            self.rf_escribir(rf1);
            self.rf_escribir(tablas::RF2525_PREVIO.get(usize::from(numero.saturating_sub(1))).copied().unwrap_or(rf2));
            self.rf_escribir(rf3);
        }
        for v in [rf1, rf2, rf3] {
            self.rf_escribir(v);
        }
        if rf4 != 0 {
            self.rf_escribir(rf4);
        }
        // El filtro que pide Japón en el canal 14.
        self.bbp_escribir(70, 0x46 | u8::from(numero == 14) << 3);
        controlador::espera::pausa_ms(1);
        rf2 = rf3 & !(1 << 8);
        if !es_2523 {
            self.rf_escribir(rf1 & !(1 << 17));
        }
        self.rf_escribir(rf2);
        // Poner a cero la cuenta de errores que dejó el cambio.
        self.pcie.leer(CNT0);
        Ok(())
    }

    fn direccion(&mut self, m: &Mac) {
        self.pcie.escribir(CSR3, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        self.pcie.escribir(CSR3 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])));
    }

    fn bssid(&mut self, m: &Mac) {
        self.pcie.escribir(CSR5, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        self.pcie.escribir(CSR5 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])));
    }

    fn sincronizar(&mut self, como: Sincronia) {
        // Anticipo de la baliza: preámbulo y cabecera, en µs.
        let anticipo = 144 + 24 * 80 / 20;
        self.pcie.cambiar(BCNCSR1, if self.es_2400 { 0xffff } else { 0x000f_ffff }, anticipo | if self.es_2400 { 0 } else { 5 << 16 });
        self.campo_de(CSR14, 1, 2, como.codigo());
    }

    fn erp(&mut self, e: &Erp) {
        let corto = u32::from(e.preambulo_corto) << 3;
        let (plazo, consumo) = if self.es_2400 { (0x1ff, 0x13a) } else { (0x162, 0xa2) };
        // Plazo del acuse, desplazamiento del TSF y contestar solo.
        self.pcie.escribir(TXCSR1, plazo | consumo << 9 | 24 << 18 | 1 << 24);
        // El acuse a 1, 2, 5.5 y 11 Mb/s: código, servicio y µs.
        for (n, (servicio, us)) in [(0x04u32, 112u32), (0x04, 56), (0x04, 20), (0x84, 10)].into_iter().enumerate() {
            let senal = n as u32 | if n > 0 { corto } else { 0 };
            self.pcie.escribir(ARCSR2 + 4 * n as u32, senal | servicio << 8 | us << 16);
        }
        self.pcie.escribir(ARCSR1, e.basicas);
        let ranura = if e.ranura_corta { 9 } else { 20 };
        let (sifs, pifs) = (10, 10 + ranura);
        let difs = pifs + ranura;
        self.campo_de(CSR11, 8, 5, ranura);
        self.pcie.escribir(CSR18, sifs | pifs << 16);
        self.pcie.escribir(CSR19, difs | (sifs + difs + 38 * 80 / 10) << 16);
        let intervalo = u32::from(e.intervalo.clamp(1, 4095)) * 16;
        self.pcie.escribir(CSR12, intervalo | intervalo << 16);
    }

    fn edca(&mut self, e: &[Edca; 4]) {
        // El RT2400 tiene una sola ventana de contienda para todo.
        if self.es_2400 {
            let n = &e[Acceso::Normal as usize];
            let exponente = |v: u16| (u32::from(v.saturating_add(1)).max(2).ilog2()).min(15);
            self.pcie.cambiar(CSR11, 0xff, exponente(n.cw_min) | exponente(n.cw_max) << 4);
        }
    }

    fn filtrar(&mut self, f: &Filtrado) {
        let mut v = u32::from(!f.fcs_mal) << 1 | u32::from(!f.fcs_mal) << 2 | u32::from(!f.control) << 3;
        v |= u32::from(!f.monitor) << 4 | u32::from(!f.monitor && !f.punto) << 5 | 1 << 6;
        if !self.es_2400 {
            v |= u32::from(!f.grupos) << 9;
        }
        self.pcie.escribir(RXCSR0, v);
    }

    fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx> {
        if s.trama.len() > TAM || s.trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        if self.es_2400 && s.tasa > 3 {
            return Err(ErrorTx::NoSoportado);
        }
        let n = anillo_de(s.acceso);
        if self.tx[n].libres() == 0 {
            self.esperando |= 1 << s.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let i = self.tx[n].cabeza;
        self.tx[n].vuelos[i] =
            Vuelo { marca: s.marca, estacion: s.estacion, x100k: TASAS_LEGADAS.get(s.tasa).copied().unwrap_or(10), acuse: s.acuse };
        Chip::poner(self.es_2400, &self.tx[n], i, s);
        self.tx[n].cabeza = (i + 1) % self.tx[n].n;
        publicar();
        // Bit 0: el anillo de datos; bit 2: el prioritario.
        self.pcie.escribir(TXCSR0, if n == 0 { 1 << 2 } else { 1 });
        Ok(())
    }

    fn baliza(&mut self, b: Option<&Salida<'_>>) -> Result<(), Fallo> {
        self.parar_baliza();
        let Some(s) = b else { return Ok(()) };
        if s.trama.len() > TAM {
            return Err(Fallo::protocolo(format!("una baliza de {} bytes", s.trama.len())));
        }
        Chip::poner(self.es_2400, &self.baliza, 0, s);
        publicar();
        self.pcie.poner(CSR14, 1 | 1 << 3 | 1 << 6);
        Ok(())
    }

    fn recoger(&mut self, numero: u32) -> Llegada {
        let mut l = Llegada::default();
        if !self.encendida {
            return l;
        }
        self.pcie.escribir(CSR8, u32::MAX);
        let causas = self.pcie.leer(CSR7);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return l;
        }
        self.pcie.escribir(CSR7, causas);
        self.llegadas(&mut l);
        self.terminados(&mut l);
        self.pcie.escribir(CSR8, !CAUSAS);
        if numero == 0 {
            let _ = self.vectores.confirmar(0);
        }
        l
    }

    fn ausente(&self) -> bool {
        self.pcie.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.pcie.fallo()
    }

    fn despertar_bus(&mut self) -> Result<(), Fallo> {
        self.pcie.despertar()?;
        esperar(&mut self.pcie, "que el chip vuelva tras despertar", 1_000_000, CSR0, 0xffff, u32::from(self.revision))?;
        Ok(())
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        self.apagar();
        self.pcie.callar();
    }
}
