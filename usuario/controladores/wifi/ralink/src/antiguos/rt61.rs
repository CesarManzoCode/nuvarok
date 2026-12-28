//! RT2561 y RT2661 por PCI: un microcontrolador 8051 con firmware, cuatro anillos
//! de envío (uno por categoría) con los datos en búfer aparte, uno de llegada,
//! cómo salió cada envío en `STA_CSR4` y las balizas en la memoria del chip.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{
    Acceso, Banda, CanalChip, CapacidadesBanda, Edca, Enviada, ErrorTx, Mac, TASAS_LEGADAS, Tasa, Trama, limite, mhz_de, recibida,
};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Aparato, Dma, Vectores};
use controlador::{Avisos, Con, Fallo, Firmware};
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar, hubo};

use super::anillo::{Anillo, DEL_CHIP, ENTRADAS, TAM, Vuelo, identidad};
use super::tablas::{self, Canal};
use super::{
    Circuito, Erp, Filtrado, Llegada, Salida, Sincronia, campo, firmware_bueno, leer_93cx6, mac_de_eeprom, palabra, plcp,
    tasa_recibida,
};

const HOST_CMD: u32 = 0x0008;
const MCU_CNTL: u32 = 0x000c;
const SOFT_RESET: u32 = 0x0010;
const MCU_INT_SOURCE: u32 = 0x0014;
const MCU_INT_MASK: u32 = 0x0018;
const H2M_MAILBOX: u32 = 0x2100;
const M2H_CMD_DONE: u32 = 0x2104;
const HW_BEACON: u32 = 0x2c00;
const MAC_CSR0: u32 = 0x3000;
const MAC_CSR1: u32 = 0x3004;
const MAC_CSR2: u32 = 0x3008;
const MAC_CSR4: u32 = 0x3010;
const MAC_CSR6: u32 = 0x3018;
const MAC_CSR8: u32 = 0x3020;
const MAC_CSR9: u32 = 0x3024;
const MAC_CSR10: u32 = 0x3028;
const MAC_CSR12: u32 = 0x3030;
const MAC_CSR13: u32 = 0x3034;
const TXRX_CSR0: u32 = 0x3040;
const TXRX_CSR1: u32 = 0x3044;
const TXRX_CSR4: u32 = 0x3050;
const TXRX_CSR5: u32 = 0x3054;
const TXRX_CSR7: u32 = 0x305c;
const TXRX_CSR9: u32 = 0x3064;
const TXRX_CSR10: u32 = 0x3068;
const TXRX_CSR15: u32 = 0x307c;
const PHY_CSR0: u32 = 0x3080;
const PHY_CSR1: u32 = 0x3084;
const PHY_CSR3: u32 = 0x308c;
const PHY_CSR4: u32 = 0x3090;
const PHY_CSR5: u32 = 0x3094;
const SEC_CSR0: u32 = 0x30a0;
const SEC_CSR1: u32 = 0x30a4;
const SEC_CSR5: u32 = 0x30b4;
const STA_CSR0: u32 = 0x30c0;
const STA_CSR4: u32 = 0x30d0;
const AC0_BASE: u32 = 0x3400;
const TX_RING_CSR0: u32 = 0x3418;
const TX_RING_CSR1: u32 = 0x341c;
const TX_DMA_DST: u32 = 0x342c;
const TX_CNTL: u32 = 0x3430;
const LOAD_TX_RING: u32 = 0x3434;
const RX_BASE: u32 = 0x3450;
const RX_RING_CSR: u32 = 0x3454;
const RX_CNTL: u32 = 0x3458;
const PCI_CFG: u32 = 0x3460;
const E2PROM: u32 = 0x3470;
const AC_TXOP: u32 = 0x3474;
const INT_SOURCE: u32 = 0x3468;
const INT_MASK: u32 = 0x346c;
const AIFSN: u32 = 0x3420;
const CWMIN: u32 = 0x3424;
const CWMAX: u32 = 0x3428;
const TEST_MODE: u32 = 0x3484;
const FIRMWARE: u32 = 0x4000;

/// Causas de `INT_SOURCE`: terminó un envío o llegó algo.
const CAUSAS: u32 = 0x3;

/// Bytes de un descriptor (16 palabras).
const DESCRIPTOR: usize = 64;
/// Lo que ocupa el descriptor de una baliza en la memoria del chip.
const TXINFO: usize = 24;
const LARGO_FIRMWARE: usize = 8192;

/// El que llevan las tres variantes, por su identificador PCI.
fn archivo(producto: u16) -> Result<&'static str, Fallo> {
    match producto {
        0x0301 => Ok("rt2561s.bin"),
        0x0302 => Ok("rt2561.bin"),
        0x0401 => Ok("rt2661.bin"),
        _ => Err(Fallo::no_soportado(&format!("el Ralink {:04x}", producto))),
    }
}

pub struct Chip {
    pcie: Pcie,
    vectores: Vectores,
    firmware: Vec<u8>,
    eeprom: Vec<u8>,
    mac: Mac,
    producto: u16,
    rf: u16,
    revision: u32,
    /// Por categoría, en el orden del chip: voz, video, normal y de fondo.
    tx: [Anillo; 4],
    rx: Anillo,
    esperando: u8,
    encendida: bool,
    banda: Banda,
    /// La del canal en que está, en las unidades del chip.
    potencia: u8,
}

/// La cola del chip de cada categoría.
fn cola_de(a: Acceso) -> usize {
    3 - (a as usize).min(3)
}

impl Chip {
    pub fn abrir(aparato: Aparato, avisos: &Avisos, firmware: &Firmware) -> Result<Chip, Fallo> {
        let mut pcie = Pcie::abrir(aparato, 0x6000, identidad)?;
        let (_, producto, _) = pcie.identidad()?;
        let nombre = archivo(producto)?;
        let datos = firmware.leer(nombre)?;
        firmware_bueno(&datos, LARGO_FIRMWARE, nombre)?;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1).con("pedir la interrupción")?;
        let dma = Dma::nuevo(&pcie.aparato, 32).con("preparar el DMA")?;
        pcie.escribir(INT_MASK, u32::MAX);
        pcie.escribir(SOFT_RESET, 0x07);
        let mut eeprom = vec![0u8; 0x100];
        leer_93cx6(&mut pcie, E2PROM, &mut eeprom)?;
        let mac = mac_de_eeprom(&eeprom)?;
        let antenas = palabra(&eeprom, 0x10);
        // Sin grabar, la radio de doble banda.
        let rf = if antenas == 0xffff { 1 } else { antenas >> 11 };
        if !(1..=4).contains(&rf) {
            return Err(Fallo::no_soportado(&format!("la radio {:#04x} de un RT2561/2661", rf)));
        }
        pcie.poner(MAC_CSR13, 1 << 13);
        let revision = pcie.leer(MAC_CSR0);
        let anillo = |n: usize| Anillo::nuevo(&dma, n, DESCRIPTOR);
        Ok(Chip {
            tx: [anillo(ENTRADAS)?, anillo(ENTRADAS)?, anillo(ENTRADAS)?, anillo(ENTRADAS)?],
            rx: anillo(ENTRADAS)?,
            pcie,
            vectores,
            firmware: datos,
            eeprom,
            mac,
            producto,
            rf,
            revision,
            esperando: 0,
            encendida: false,
            banda: Banda::G2,
            potencia: 24,
        })
    }

    fn campo_de(&mut self, registro: u32, desde: u32, n: u32, v: u32) {
        let mascara = (u32::MAX >> (32 - n)) << desde;
        self.pcie.cambiar(registro, mascara, v << desde & mascara);
    }

    /// Una palabra de la EEPROM; las opciones sin grabar valen cero.
    fn opcion(&self, n: usize) -> u16 {
        match palabra(&self.eeprom, n) {
            0xffff => 0,
            v => v,
        }
    }

    /// Las antenas: tipo de placa, cuántas y cuál usar por omisión.
    fn antenas_grabadas(&self) -> u16 {
        match palabra(&self.eeprom, 0x10) {
            // Dos antenas y la B en las dos direcciones.
            0xffff => 2 | 2 << 2 | 2 << 4 | 1 << 11,
            v => v,
        }
    }

    fn bbp_libre(&mut self) -> bool {
        hubo(&mut self.pcie, 10_000, PHY_CSR3, 1 << 16, 0)
    }

    fn bbp_escribir(&mut self, palabra: u8, valor: u8) {
        if self.bbp_libre() {
            self.pcie.escribir(PHY_CSR3, u32::from(valor) | u32::from(palabra) << 8 | 1 << 16);
        }
    }

    fn bbp_leer(&mut self, palabra: u8) -> u8 {
        if !self.bbp_libre() {
            return 0xff;
        }
        self.pcie.escribir(PHY_CSR3, u32::from(palabra) << 8 | 1 << 15 | 1 << 16);
        if !self.bbp_libre() {
            return 0xff;
        }
        self.pcie.leer(PHY_CSR3) as u8
    }

    fn rf_escribir(&mut self, valor: u32) {
        if hubo(&mut self.pcie, 10_000, PHY_CSR4, 1 << 31, 0) {
            self.pcie.escribir(PHY_CSR4, valor & 0x00ff_ffff | 21 << 24 | 1 << 31);
        }
    }

    fn energia(&mut self, despierto: bool) -> Result<(), Fallo> {
        let v = self.pcie.leer(MAC_CSR12) & !0x06 | u32::from(!despierto) << 1 | u32::from(despierto) << 2;
        self.pcie.escribir(MAC_CSR12, v);
        for _ in 0..100 {
            if (self.pcie.leer(MAC_CSR12) >> 3 & 1 != 0) == despierto {
                return Ok(());
            }
            self.pcie.escribir(MAC_CSR12, v);
            controlador::espera::pausa_ms(10);
        }
        Err(Fallo::plazo("que la radio cambie de estado de energía"))
    }

    fn reiniciar_mac(&mut self) {
        self.pcie.escribir(MAC_CSR1, 0x03);
        self.pcie.cambiar(MAC_CSR1, 0x03, 0);
        // El equipo está listo.
        self.pcie.poner(MAC_CSR1, 0x04);
    }

    fn cargar_firmware(&mut self) -> Result<(), Fallo> {
        let estable = controlador::espera::hasta(100_000, || self.pcie.leer(MAC_CSR0) != 0);
        if !estable {
            return Err(Fallo::plazo("que el RT2561/2661 quede estable"));
        }
        self.pcie.escribir(MCU_CNTL, 0x02);
        self.pcie.escribir(M2H_CMD_DONE, u32::MAX);
        self.pcie.escribir(H2M_MAILBOX, 0);
        self.pcie.escribir(HOST_CMD, 0);
        // Con el 8051 detenido, escribir su memoria de programa.
        self.pcie.escribir(MCU_CNTL, 0x03);
        self.pcie.escribir_bloque(FIRMWARE, &self.firmware);
        self.pcie.escribir(MCU_CNTL, 0x02);
        self.pcie.escribir(MCU_CNTL, 0);
        esperar(&mut self.pcie, "que arranque el firmware", 100_000, MCU_CNTL, 0x04, 0x04)?;
        controlador::espera::pausa_ms(1);
        self.reiniciar_mac();
        Ok(())
    }

    fn preparar_colas(&mut self) {
        for a in &mut self.tx {
            a.vaciar();
        }
        self.rx.vaciar();
        for i in 0..self.rx.n {
            let dir = self.rx.bufer(i);
            self.rx.escribir(i, 5, dir);
            publicar();
            self.rx.escribir(i, 0, DEL_CHIP);
        }
        let n = ENTRADAS as u32;
        self.pcie.escribir(TX_RING_CSR0, n | n << 8 | n << 16 | n << 24);
        self.campo_de(TX_RING_CSR1, 16, 6, DESCRIPTOR as u32 / 4);
        for (c, a) in self.tx.iter().enumerate() {
            self.pcie.escribir(AC0_BASE + 4 * c as u32, a.base());
        }
        // Entradas, palabras de cada descriptor y cuántas devuelve el chip.
        self.pcie.cambiar(RX_RING_CSR, 0x0007_3fff, n | (DESCRIPTOR as u32 / 4) << 8 | 4 << 16);
        self.pcie.escribir(RX_BASE, self.rx.base());
        // Los cuatro van a la memoria de envío del MAC.
        self.pcie.cambiar(TX_DMA_DST, 0xff, 0xaa);
        self.pcie.poner(LOAD_TX_RING, 0x0f);
        self.pcie.poner(RX_CNTL, 0x02);
    }

    fn registros(&mut self) -> Result<(), Fallo> {
        // Números de secuencia del equipo, recibir y no enviar sin esperar.
        self.pcie.cambiar(TXRX_CSR0, 1 << 16 | 1 << 26, 1 << 15);
        for (n, ids) in [[47u32, 30, 42, 30], [13, 12, 11, 10], [7, 6, 5, 0]].into_iter().enumerate() {
            // Los registros del BBP que el chip escribe solo al enviar.
            let v = ids.iter().enumerate().fold(0, |v, (k, &id)| v | if id != 0 { (id | 0x80) << (8 * k) } else { 0 });
            self.pcie.escribir(TXRX_CSR1 + 4 * n as u32, v);
        }
        // Cuánto dura un acuse a cada tasa OFDM.
        self.pcie.escribir(TXRX_CSR7, 59 | 53 << 8 | 49 << 16 | 46 << 24);
        self.pcie.escribir(TXRX_CSR7 + 4, 44 | 42 << 8 | 42 << 16 | 42 << 24);
        self.pcie.cambiar(TXRX_CSR9, 0x001f_ffff, 0);
        self.pcie.escribir(TXRX_CSR15, 0x0f);
        self.pcie.escribir(MAC_CSR6, 0x0fff);
        self.pcie.quitar(MAC_CSR9, 1 << 16);
        self.pcie.escribir(MAC_CSR10, 0x071c);
        self.energia(true)?;
        self.pcie.escribir(MAC_CSR13, 0xe000);
        for r in [SEC_CSR0, SEC_CSR1, SEC_CSR5] {
            self.pcie.escribir(r, 0);
        }
        self.pcie.escribir(PHY_CSR1, 0x0000_23b0);
        self.pcie.escribir(PHY_CSR5, 0x060a_100c);
        self.pcie.escribir(PHY_CSR5 + 4, 0x0008_0606);
        self.pcie.escribir(PHY_CSR5 + 8, 0x0000_0a08);
        self.pcie.escribir(PCI_CFG, 0x28ca_4404);
        self.pcie.escribir(TEST_MODE, 0x200);
        self.pcie.escribir(M2H_CMD_DONE, u32::MAX);
        for n in 0..4 {
            self.pcie.escribir(HW_BEACON + 0x100 * n, 0);
        }
        // Poner a cero las cuentas.
        for n in 0..3 {
            self.pcie.leer(STA_CSR0 + 4 * n);
        }
        self.reiniciar_mac();
        Ok(())
    }

    fn arrancar_bbp(&mut self) -> Result<(), Fallo> {
        let listo = controlador::espera::hasta(10_000, || !matches!(self.bbp_leer(0), 0 | 0xff));
        if !listo {
            return Err(Fallo::plazo("que conteste el BBP"));
        }
        for &(r, v) in tablas::BBP_61 {
            self.bbp_escribir(r, v);
        }
        for i in 0x13..0x23 {
            let p = palabra(&self.eeprom, i);
            if p != 0 && p != 0xffff {
                self.bbp_escribir((p >> 8) as u8, p as u8);
            }
        }
        Ok(())
    }

    /// El selector de antenas para la banda en que está (la placa decide cómo).
    fn antenas(&mut self) {
        let grabadas = self.antenas_grabadas();
        let cinco = self.banda == Banda::G5;
        let nic = self.opcion(0x11);
        let amplificador = usize::from(nic & if cinco { 1 << 6 } else { 1 << 4 } != 0);
        let tabla = if cinco { &tablas::ANTENA_A } else { &tablas::ANTENA_BG };
        for &(r, v) in tabla {
            self.bbp_escribir(r, v[amplificador]);
        }
        // Qué amplificador de potencia se enciende.
        self.pcie.cambiar(PHY_CSR0, 3 << 16, if cinco { 1 << 17 } else { 1 << 16 });

        // La de recibir: 1 la A, 2 la B, 3 (o sin elegir) las dos.
        let doble = grabadas & 3 == 2;
        let una_sola_2529 = self.rf == 4 && !doble;
        let rx = match grabadas >> 4 & 3 {
            _ if una_sola_2529 && nic & 1 != 0 => 2,
            _ if una_sola_2529 => 1 + (nic >> 2 & 1),
            0 => 2,
            v => v,
        };
        let mut r3 = self.bbp_leer(3);
        let mut r4 = self.bbp_leer(4);
        let mut r77 = self.bbp_leer(77);
        // Control de antena (bits 0 y 1) y fin de trama (bit 5).
        let control = |r4: u8, c: u8| r4 & !0x03 | c;
        let fin = |r4: u8, f: bool| r4 & !0x20 | u8::from(f) << 5;
        let de_77 = |r77: u8, a: u8| r77 & !0x03 | a;
        match self.rf {
            // RF5225 y RF5325.
            1 | 2 => {
                r3 = r3 & !0x01 | u8::from(self.rf == 2);
                match rx {
                    3 => r4 = fin(control(r4, 2), !cinco),
                    a => {
                        r4 = fin(control(r4, 1), false);
                        r77 = de_77(r77, if (a == 1) != cinco { 3 } else { 0 });
                    }
                }
            }
            // RF2527, y RF2529 con dos antenas.
            _ if !una_sola_2529 => {
                r3 = r3 & !0x01 | u8::from(self.rf == 4);
                r4 = fin(r4, grabadas & 1 << 6 == 0);
                match rx {
                    3 => r4 = control(r4, 2),
                    a => {
                        r4 = control(r4, 1);
                        r77 = de_77(r77, if a == 1 { 3 } else { 0 });
                    }
                }
            }
            // RF2529 de una antena: la elige por dos patas del chip.
            _ => {
                r4 = control(r4, 1);
                let a = rx == 1;
                r77 = de_77(r77, if a { 0 } else { 3 });
                let patas = if a { 1 << 3 } else { 1 << 4 };
                self.pcie.cambiar(MAC_CSR13, 1 << 3 | 1 << 4 | 1 << 11 | 1 << 12, patas);
            }
        }
        self.bbp_escribir(77, r77);
        self.bbp_escribir(3, r3);
        self.bbp_escribir(4, r4);
    }

    /// La tabla de canales, según la secuencia de RF que anote la EEPROM.
    fn canales(&self) -> &'static [Canal] {
        if self.opcion(0x2f) & 0x0300 != 0 { tablas::RF61_SECUENCIA } else { tablas::RF61 }
    }

    fn potencia_grabada(&self, numero: u8) -> u8 {
        // Un byte por canal: los 14 de 2.4 GHz y, aparte, los de 5 GHz en orden.
        let donde = if numero <= 14 {
            0x23 * 2 + usize::from(numero.saturating_sub(1))
        } else {
            0x31 * 2 + tablas::RF61.iter().filter(|c| c.0 > 14 && c.0 < numero).count()
        };
        match self.eeprom.get(donde).copied() {
            Some(v) if v <= 31 => v,
            _ => 24,
        }
    }

    fn lna_resta(&self) -> i32 {
        let cinco = self.banda == Banda::G5;
        let externo = self.opcion(0x11) & if cinco { 1 << 6 } else { 1 << 4 } != 0;
        let v = self.opcion(if cinco { 0x4e } else { 0x4d }) as u8 as i8;
        let corrige = if (-10..=10).contains(&v) { i32::from(v) } else { 0 };
        if externo { 14 - corrige } else { -corrige }
    }

    fn senal(&self, w1: u32) -> i8 {
        let lna = campo(w1, 13, 2);
        let mut resta = self.lna_resta()
            + match lna {
                3 => 90,
                2 => 74,
                1 => 64,
                _ => return -95,
            };
        if self.banda == Banda::G5 && lna >= 2 {
            resta += 10;
        }
        (campo(w1, 8, 5) as i32 * 2 - resta).clamp(-127, 0) as i8
    }

    /// Cómo salieron los envíos: el chip los cuenta de a uno en `STA_CSR4`.
    fn terminados(&mut self, l: &mut Llegada) {
        for _ in 0..4 * ENTRADAS {
            let r = self.pcie.leer(STA_CSR4);
            if r == u32::MAX || r & 1 == 0 {
                break;
            }
            let cola = campo(r, 13, 3) as usize;
            let entrada = campo(r, 8, 5) as usize;
            let Some(a) = self.tx.get_mut(cola) else { continue };
            // Un aviso de una entrada que no está en vuelo no dice nada.
            if entrada >= a.n || (entrada + a.n - a.cola) % a.n >= a.en_uso() {
                continue;
            }
            // Las anteriores salieron y su aviso se perdió.
            while a.cola != entrada {
                let v = a.vuelos[a.cola];
                cerrar(l, v, false, 1);
                a.escribir(a.cola, 0, 0);
                a.cola = (a.cola + 1) % a.n;
            }
            let v = a.vuelos[entrada];
            let bien = campo(r, 1, 3) == 0;
            cerrar(l, v, bien, campo(r, 4, 4) as u8 + 1);
            if !bien {
                l.errores = l.errores.saturating_add(1);
            }
            a.escribir(entrada, 0, 0);
            a.cola = (entrada + 1) % a.n;
        }
        for acceso in Acceso::TODOS {
            if self.esperando & (1 << acceso as u8) != 0 && self.tx[cola_de(acceso)].libres() > 4 {
                l.hay_lugar |= 1 << acceso as u8;
            }
        }
        self.esperando &= !l.hay_lugar;
    }

    fn llegadas(&mut self, l: &mut Llegada) {
        for _ in 0..self.rx.n {
            let i = self.rx.cola;
            let w0 = self.rx.leer(i, 0);
            if w0 & DEL_CHIP != 0 {
                break;
            }
            recoger();
            let w1 = self.rx.leer(i, 1);
            let largo = campo(w0, 16, 12) as usize;
            if (10..=TAM).contains(&largo) {
                let mut datos = vec![0u8; largo];
                self.rx.b.copiar_de(i * TAM, &mut datos);
                l.tramas.push(Trama {
                    datos,
                    senal: self.senal(w1),
                    tasa: tasa_recibida(w1 as u8, w0 & 1 << 7 != 0, true),
                    marcas: if w0 & 1 << 6 != 0 { recibida::FCS_MAL } else { 0 },
                    ..Trama::default()
                });
            } else {
                l.errores = l.errores.saturating_add(1);
            }
            let dir = self.rx.bufer(i);
            self.rx.escribir(i, 5, dir);
            publicar();
            self.rx.escribir(i, 0, DEL_CHIP);
            self.rx.cola = (i + 1) % self.rx.n;
        }
    }

    /// Las palabras 0 a 5 de un descriptor de envío, sin darlo todavía al chip.
    fn palabras(s: &Salida<'_>, cola: u32, entrada: u32, potencia: u32) -> [u32; 6] {
        let p = plcp(s.trama.len(), s.tasa, s.preambulo_corto);
        let exponente = |v: u16| (u32::from(v.saturating_add(1)).max(2).ilog2()).min(15);
        let w0 = DEL_CHIP
            | 2
            | u32::from(s.acuse) << 3
            | u32::from(s.hora) << 4
            | u32::from(p.ofdm) << 5
            | (s.trama.len() as u32) << 16;
        let w1 = cola
            | u32::from(s.edca.aifsn.min(15)) << 4
            | exponente(s.edca.cw_min) << 8
            | exponente(s.edca.cw_max) << 12
            // El número de secuencia del chip y un solo búfer.
            | u32::from(s.hora) << 28
            | 1 << 29;
        let w2 = u32::from(p.senal) | u32::from(p.servicio) << 8 | u32::from(p.bajo) << 16 | u32::from(p.alto) << 24;
        // Qué entrada era, para reconocer su aviso; potencia; avisar al terminar.
        let w5 = entrada << 8 | cola << 13 | potencia << 16 | 1 << 24;
        [w0, w1, w2, 0, 0, w5]
    }

    fn parar_baliza(&mut self) {
        // TSF, TBTT y generación de balizas.
        self.pcie.quitar(TXRX_CSR9, 1 << 16 | 1 << 19 | 1 << 20);
        self.pcie.escribir(HW_BEACON, 0);
    }
}

/// Anota en `l` cómo terminó lo que había en una entrada.
fn cerrar(l: &mut Llegada, v: Vuelo, bien: bool, intentos: u8) {
    if v.marca != 0 || (v.acuse && v.estacion.is_some()) {
        l.enviadas.push(Enviada {
            marca: v.marca,
            estacion: v.estacion,
            acusada: bien && v.acuse,
            dormia: false,
            tasa: Some(Tasa::Legado { x100k: v.x100k, preambulo_corto: false }),
            intentos,
            tramas: 1,
            acusadas: u16::from(bien),
        });
    }
}

impl Circuito for Chip {
    fn nombre(&self) -> String {
        let chip = match self.producto {
            0x0301 => "RT2561S",
            0x0302 => "RT2561",
            _ => "RT2661",
        };
        format!("{} {:#010x}, radio {}, PCI", chip, self.revision, self.rf)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn bandas(&self) -> Vec<CapacidadesBanda> {
        // Solo los RF5225 y RF5325 llegan a 5 GHz.
        let bandas: &[Banda] = if self.rf <= 2 { &[Banda::G2, Banda::G5] } else { &[Banda::G2] };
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
        self.pcie.escribir(INT_MASK, u32::MAX);
        self.pcie.escribir(MCU_INT_MASK, u32::MAX);
        self.cargar_firmware()?;
        self.preparar_colas();
        self.registros()?;
        self.arrancar_bbp()?;
        self.banda = Banda::G2;
        self.antenas();
        self.pcie.poner(RX_CNTL, 0x01);
        self.encendida = true;
        self.esperando = 0;
        for r in [MCU_INT_SOURCE, INT_SOURCE] {
            let causas = self.pcie.leer(r);
            self.pcie.escribir(r, causas);
        }
        self.pcie.escribir(INT_MASK, !CAUSAS);
        let _ = self.vectores.confirmar(0);
        Ok(())
    }

    fn apagar(&mut self) {
        if !self.encendida {
            return;
        }
        self.encendida = false;
        self.pcie.escribir(INT_MASK, u32::MAX);
        self.pcie.poner(TXRX_CSR0, 1 << 16);
        // Abortar las cuatro colas y parar la llegada.
        self.pcie.escribir(TX_CNTL, 0x000f_0000);
        self.pcie.quitar(RX_CNTL, 0x01);
        self.parar_baliza();
        self.pcie.escribir(MAC_CSR10, 0x1818);
        // Si no llega a dormirse, igual quedó sin DMA ni interrupciones.
        let _ = self.energia(false);
    }

    fn sintonizar(&mut self, banda: Banda, numero: u8, dbm: i8) -> Result<(), Fallo> {
        let Some(&(_, [rf1, rf2, rf3, rf4])) = self.canales().iter().find(|c| c.0 == numero) else {
            return Err(Fallo::no_soportado(&format!("el canal {} en esta radio", numero)));
        };
        if banda != self.banda {
            self.banda = banda;
            self.antenas();
        }
        let potencia = self.potencia_grabada(numero).min(dbm.clamp(0, 31) as u8);
        self.potencia = potencia;
        let desvio = u32::from(palabra(&self.eeprom, 0x2f) & 0x00ff);
        let desvio = if desvio == 0xff { 0 } else { desvio & 0x3f };
        let rf3 = rf3 & !(0x1f << 9) | u32::from(potencia) << 9;
        let rf4 = rf4 & !(0x3f << 12) | desvio << 12;
        // Modo de varias antenas: todas las radios menos RF5225 y RF2527.
        let r3 = self.bbp_leer(3) & !0x01 | u8::from(!matches!(self.rf, 1 | 3));
        self.bbp_escribir(3, r3);
        self.bbp_escribir(94, 6);
        // La secuencia del sintetizador: con el bit 2 de RF3 apagado, puesto y apagado.
        for (bit, espera) in [(0, 200u32), (4, 200), (0, 1000)] {
            self.rf_escribir(rf1);
            self.rf_escribir(rf2);
            self.rf_escribir(rf3 & !4 | bit);
            self.rf_escribir(rf4);
            controlador::espera::pausa_us(espera);
        }
        Ok(())
    }

    fn direccion(&mut self, m: &Mac) {
        self.pcie.escribir(MAC_CSR2, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        // Que acepte como suyas las que van a su dirección entera.
        self.pcie.escribir(MAC_CSR2 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])) | 0xff << 16);
    }

    fn bssid(&mut self, m: &Mac) {
        self.pcie.escribir(MAC_CSR4, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        self.pcie.escribir(MAC_CSR4 + 4, u32::from(u16::from_le_bytes([m[4], m[5]])) | 3 << 16);
    }

    fn sincronizar(&mut self, como: Sincronia) {
        let seguir = u32::from(como != Sincronia::Ninguna);
        self.pcie.cambiar(TXRX_CSR9, 0x000f_0000, seguir << 16 | como.codigo() << 17 | seguir << 19);
    }

    fn erp(&mut self, e: &Erp) {
        // Plazo del acuse y desplazamiento del TSF.
        self.pcie.cambiar(TXRX_CSR0, 0x7fff, 0x32 | 24 << 9);
        self.pcie.cambiar(TXRX_CSR4, 1 << 18, 1 << 17 | u32::from(e.preambulo_corto) << 18);
        self.pcie.escribir(TXRX_CSR5, e.basicas);
        self.campo_de(TXRX_CSR9, 0, 16, u32::from(e.intervalo.clamp(1, 4095)) * 16);
        let ranura = if e.ranura_corta { 9 } else { 20 };
        let (sifs, difs) = (10, 10 + 2 * ranura);
        self.campo_de(MAC_CSR9, 0, 8, ranura);
        self.pcie.escribir(MAC_CSR8, sifs | 3 << 8 | (sifs + difs + 38 * 80 / 10) << 16);
        // Reintentos OFDM bajando de a una tasa; 4 de trama larga y 7 de corta.
        self.pcie.cambiar(TXRX_CSR4, 0xfff8_0000, 1 << 19 | 4 << 24 | 7 << 28);
    }

    fn edca(&mut self, e: &[Edca; 4]) {
        let (mut aifs, mut minimo, mut maximo) = (0, 0, 0);
        let exponente = |v: u16| (u32::from(v.saturating_add(1)).max(2).ilog2()).min(15);
        let mut txop = [0u32; 2];
        for acceso in Acceso::TODOS {
            let c = cola_de(acceso);
            let p = &e[acceso as usize];
            aifs |= u32::from(p.aifsn.min(15)) << (4 * c);
            minimo |= exponente(p.cw_min) << (4 * c);
            maximo |= exponente(p.cw_max) << (4 * c);
            txop[c / 2] |= u32::from(p.txop) << (16 * (c % 2));
        }
        self.pcie.escribir(AIFSN, aifs);
        self.pcie.escribir(CWMIN, minimo);
        self.pcie.escribir(CWMAX, maximo);
        self.pcie.escribir(AC_TXOP, txop[0]);
        self.pcie.escribir(AC_TXOP + 4, txop[1]);
    }

    fn filtrar(&mut self, f: &Filtrado) {
        let v = u32::from(!f.fcs_mal) << 17
            | u32::from(!f.fcs_mal) << 18
            | u32::from(!f.control) << 19
            | u32::from(!f.monitor) << 20
            | u32::from(!f.monitor && !f.punto) << 21
            | 1 << 22
            | u32::from(!f.grupos) << 23
            | u32::from(!f.monitor && !f.control) << 25;
        self.pcie.cambiar(TXRX_CSR0, 0x03ff_0000, v);
    }

    fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx> {
        if s.trama.len() > TAM || s.trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let c = cola_de(s.acceso);
        if self.tx[c].libres() == 0 {
            self.esperando |= 1 << s.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let i = self.tx[c].cabeza;
        let w = Chip::palabras(s, c as u32, i as u32, u32::from(self.potencia));
        let a = &mut self.tx[c];
        a.vuelos[i] =
            Vuelo { marca: s.marca, estacion: s.estacion, x100k: TASAS_LEGADAS.get(s.tasa).copied().unwrap_or(10), acuse: s.acuse };
        a.b.copiar_a(i * TAM, s.trama);
        for (p, v) in w.iter().enumerate().skip(1) {
            a.escribir(i, p, *v);
        }
        let dir = a.bufer(i);
        a.escribir(i, 6, dir);
        a.escribir(i, 11, s.trama.len() as u32);
        publicar();
        a.escribir(i, 0, w[0]);
        a.cabeza = (i + 1) % a.n;
        publicar();
        self.pcie.escribir(TX_CNTL, 1 << c);
        Ok(())
    }

    fn baliza(&mut self, b: Option<&Salida<'_>>) -> Result<(), Fallo> {
        self.parar_baliza();
        let Some(s) = b else { return Ok(()) };
        if TXINFO + s.trama.len().next_multiple_of(4) > 0x100 {
            return Err(Fallo::protocolo(format!("una baliza de {} bytes no cabe en los 232 del chip", s.trama.len())));
        }
        let mut memoria: Vec<u8> = Chip::palabras(s, 0, 0, u32::from(self.potencia)).iter().flat_map(|w| w.to_le_bytes()).collect();
        memoria.extend_from_slice(s.trama);
        self.pcie.escribir_bloque(HW_BEACON, &memoria);
        self.pcie.escribir(TXRX_CSR10, 0x0000_1008);
        self.pcie.poner(TXRX_CSR9, 1 << 16 | 1 << 19 | 1 << 20);
        Ok(())
    }

    fn recoger(&mut self, numero: u32) -> Llegada {
        let mut l = Llegada::default();
        if !self.encendida {
            return l;
        }
        self.pcie.escribir(INT_MASK, u32::MAX);
        let mcu = self.pcie.leer(MCU_INT_SOURCE);
        let causas = self.pcie.leer(INT_SOURCE);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return l;
        }
        self.pcie.escribir(MCU_INT_SOURCE, mcu);
        self.pcie.escribir(INT_SOURCE, causas);
        self.llegadas(&mut l);
        self.terminados(&mut l);
        self.pcie.escribir(INT_MASK, !CAUSAS);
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
        esperar(&mut self.pcie, "que el chip vuelva tras despertar", 1_000_000, MAC_CSR0, u32::MAX, self.revision)?;
        Ok(())
    }
}

impl Drop for Chip {
    fn drop(&mut self) {
        self.apagar();
        self.pcie.callar();
    }
}
