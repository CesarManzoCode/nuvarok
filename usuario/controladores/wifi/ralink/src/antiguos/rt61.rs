//! RT2561 y RT2661 por PCI: un microcontrolador 8051 con firmware, cuatro anillos
//! de envío (uno por categoría) con los datos en búfer aparte, uno de llegada,
//! cómo salió cada envío en `STA_CSR4` y las balizas en la memoria del chip.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::wifi::{
    Acceso, Banda, CanalChip, CapacidadesBanda, Edca, Enviada, ErrorTx, Mac, TASAS_LEGADAS, Tasa, Trama, limite, mhz_de, recibida,
};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Dma, Vectores};
use controlador::{Avisos, Con, Fallo, Firmware};
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar, hubo};

use super::anillo::{Anillo, DEL_CHIP, ENTRADAS, TAM, Vuelo, identidad};
use super::mac61::{self, Antena, MAC_CSR0, MAC_CSR6, MAC_CSR10, MAC_CSR13, TXRX_CSR0, cola_de};
use super::tablas::{self, Canal};
use super::{
    Circuito, Erp, Filtrado, Llegada, Salida, Sincronia, campo, firmware_bueno, leer_93cx6, mac_de_eeprom, palabra,
    tasa_recibida,
};

const HOST_CMD: u32 = 0x0008;
const MCU_CNTL: u32 = 0x000c;
const SOFT_RESET: u32 = 0x0010;
const MCU_INT_SOURCE: u32 = 0x0014;
const MCU_INT_MASK: u32 = 0x0018;
const H2M_MAILBOX: u32 = 0x2100;
/// Autodespertar: retardo tras la baliza (7:0), balizas que se salta (14:8),
/// activo (15) y lo que tarda en despertar (19:16).
const MAC_CSR11: u32 = 0x302c;
const PCI_USEC: u32 = 0x001c;
const IO_CNTL: u32 = 0x3498;
const MCU_DORMIR: u8 = 0x30;
const MCU_DESPERTAR: u8 = 0x31;
const M2H_CMD_DONE: u32 = 0x2104;
const HW_BEACON: u32 = 0x2c00;
const STA_CSR4: u32 = 0x30d0;
const AC0_BASE: u32 = 0x3400;
const TX_RING_CSR0: u32 = 0x3418;
const TX_RING_CSR1: u32 = 0x341c;
const AIFSN: u32 = 0x3420;
const TX_DMA_DST: u32 = 0x342c;
const TX_CNTL: u32 = 0x3430;
const LOAD_TX_RING: u32 = 0x3434;
const RX_BASE: u32 = 0x3450;
const RX_RING_CSR: u32 = 0x3454;
const RX_CNTL: u32 = 0x3458;
const PCI_CFG: u32 = 0x3460;
const INT_SOURCE: u32 = 0x3468;
const INT_MASK: u32 = 0x346c;
const E2PROM: u32 = 0x3470;
const AC_TXOP: u32 = 0x3474;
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
        mac61::reiniciar(&mut self.pcie);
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
        mac61::registros(&mut self.pcie, 0x071c)?;
        self.pcie.escribir(MAC_CSR6, 0x0fff);
        self.pcie.escribir(MAC_CSR13, 0xe000);
        self.pcie.escribir(mac61::PHY_CSR1, 0x0000_23b0);
        self.pcie.escribir(mac61::PHY_CSR5, 0x060a_100c);
        self.pcie.escribir(mac61::PHY_CSR6, 0x0008_0606);
        self.pcie.escribir(mac61::PHY_CSR7, 0x0000_0a08);
        self.pcie.escribir(PCI_CFG, 0x28ca_4404);
        self.pcie.escribir(TEST_MODE, 0x200);
        self.pcie.escribir(M2H_CMD_DONE, u32::MAX);
        mac61::limpiar(&mut self.pcie, HW_BEACON);
        mac61::reiniciar(&mut self.pcie);
        Ok(())
    }

    /// El selector de antenas para la banda en que está (la placa decide cómo).
    fn antenas(&mut self) {
        let grabadas = self.antenas_grabadas();
        let cinco = self.banda == Banda::G5;
        let nic = self.opcion(0x11);
        let externo = nic & if cinco { 1 << 6 } else { 1 << 4 } != 0;
        mac61::selector(&mut self.pcie, self.banda, externo);

        // La de recibir: 1 la A, 2 la B, 3 (o sin elegir) las dos.
        let doble = grabadas & 3 == 2;
        let una_sola_2529 = self.rf == 4 && !doble;
        let rx = match grabadas >> 4 & 3 {
            _ if una_sola_2529 && nic & 1 != 0 => 2,
            _ if una_sola_2529 => 1 + (nic >> 2 & 1),
            0 => 2,
            v => v,
        };
        let mut a = Antena::leer(&mut self.pcie);
        match self.rf {
            // RF5225 y RF5325.
            1 | 2 => {
                a.multiple(self.rf == 2);
                if rx == 3 {
                    a.control(2);
                    a.fin_de_trama(!cinco);
                } else {
                    a.control(1);
                    a.fin_de_trama(false);
                    a.fija(if (rx == 1) != cinco { 3 } else { 0 });
                }
            }
            // RF2527, y RF2529 con dos antenas.
            _ if !una_sola_2529 => {
                a.multiple(self.rf == 4);
                a.fin_de_trama(grabadas & 1 << 6 == 0);
                if rx == 3 {
                    a.control(2);
                } else {
                    a.control(1);
                    a.fija(if rx == 1 { 3 } else { 0 });
                }
            }
            // RF2529 de una antena: la elige por dos patas del chip.
            _ => {
                a.control(1);
                a.fija(if rx == 1 { 0 } else { 3 });
                let patas = if rx == 1 { 1 << 3 } else { 1 << 4 };
                self.pcie.cambiar(MAC_CSR13, 1 << 3 | 1 << 4 | 1 << 11 | 1 << 12, patas);
            }
        }
        a.escribir(&mut self.pcie);
    }

    /// La tabla de canales, según la secuencia de RF que anote la EEPROM.
    fn canales(&self) -> &'static [Canal] {
        if self.opcion(0x2f) & 0x0300 != 0 { tablas::RF61_SECUENCIA } else { tablas::RF61 }
    }

    fn senal(&self, w1: u32) -> i8 {
        let cinco = self.banda == Banda::G5;
        let externo = self.opcion(0x11) & if cinco { 1 << 6 } else { 1 << 4 } != 0;
        let extra = if cinco { [0, 0, 10, 10] } else { [0; 4] };
        mac61::senal(w1, mac61::resta_de_senal(&self.eeprom, self.banda, externo), extra)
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

    /// Las palabras 0 a 5 de un descriptor de envío.
    fn palabras(s: &Salida<'_>, cola: u32, entrada: u32, potencia: u8) -> [u32; 6] {
        let [w0, w1, w2] = mac61::palabras(s, cola);
        // Qué entrada era, para reconocer su aviso; potencia; avisar al terminar.
        let w5 = entrada << 8 | cola << 13 | u32::from(potencia) << 16 | 1 << 24;
        // Del chip, y un solo búfer.
        [w0 | DEL_CHIP, w1 | 1 << 29, w2, 0, 0, w5]
    }

    fn parar_baliza(&mut self) {
        mac61::parar_balizas(&mut self.pcie);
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

impl Chip {
    /// Una orden al 8051: argumentos en cero y ficha sin respuesta.
    fn orden_mcu(&mut self, orden: u8) -> Result<(), Fallo> {
        // Está libre cuando el byte de dueño del buzón vuelve a cero.
        if !hubo(&mut self.pcie, 10_000, H2M_MAILBOX, 0xff00_0000, 0) {
            return Err(Fallo::plazo("que el MCU suelte su buzón"));
        }
        self.pcie.escribir(H2M_MAILBOX, 1 << 24 | 0xff << 16);
        self.pcie.escribir(HOST_CMD, u32::from(orden) | 0x80);
        Ok(())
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
        mac61::arrancar_bbp(&mut self.pcie, tablas::BBP_61, &self.eeprom)?;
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
        let _ = mac61::energia(&mut self.pcie, false);
    }

    fn sintonizar(&mut self, banda: Banda, numero: u8, dbm: i8) -> Result<(), Fallo> {
        let Some(&(_, [rf1, rf2, rf3, rf4])) = self.canales().iter().find(|c| c.0 == numero) else {
            return Err(Fallo::no_soportado(&format!("el canal {} en esta radio", numero)));
        };
        if banda != self.banda {
            self.banda = banda;
            self.antenas();
        }
        let potencia = mac61::potencia(&self.eeprom, numero).min(dbm.clamp(0, 31) as u8);
        self.potencia = potencia;
        // Modo de varias antenas: todas las radios menos RF5225 y RF2527.
        let r3 = mac61::bbp_leer(&mut self.pcie, 3) & !0x01 | u8::from(!matches!(self.rf, 1 | 3));
        mac61::bbp_escribir(&mut self.pcie, 3, r3);
        mac61::bbp_escribir(&mut self.pcie, 94, 6);
        let canal = mac61::ajustar(&self.eeprom, [rf1, rf2, rf3, rf4], potencia);
        mac61::sintetizar(&mut self.pcie, 21, canal, 300);
        controlador::espera::pausa_ms(1);
        Ok(())
    }

    fn direccion(&mut self, m: &Mac) {
        mac61::direccion(&mut self.pcie, m);
    }

    fn bssid(&mut self, m: &Mac) {
        mac61::bssid(&mut self.pcie, m);
    }

    fn sincronizar(&mut self, como: Sincronia) {
        mac61::sincronizar(&mut self.pcie, como);
    }

    fn erp(&mut self, e: &Erp) {
        mac61::erp(&mut self.pcie, e);
    }

    fn edca(&mut self, e: &[Edca; 4]) {
        mac61::edca(&mut self.pcie, e, AIFSN, AC_TXOP);
    }

    fn filtrar(&mut self, f: &Filtrado) {
        mac61::filtrar(&mut self.pcie, f);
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
        let w = Chip::palabras(s, c as u32, i as u32, self.potencia);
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
        let mut memoria: Vec<u8> = Chip::palabras(s, 0, 0, self.potencia).iter().flat_map(|w| w.to_le_bytes()).collect();
        memoria.extend_from_slice(s.trama);
        self.pcie.escribir_bloque(HW_BEACON, &memoria);
        mac61::repetir_balizas(&mut self.pcie);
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

    fn dormir(&mut self, balizas: u8, intervalo: u16) -> Result<(), Fallo> {
        let v = u32::from(intervalo.saturating_sub(10).min(0xff)) | u32::from(balizas.clamp(1, 128) - 1) << 8 | 5 << 16;
        // Se apaga antes de encenderlo.
        self.pcie.escribir(MAC_CSR11, v);
        self.pcie.escribir(MAC_CSR11, v | 1 << 15);
        self.pcie.escribir(SOFT_RESET, 0x05);
        self.pcie.escribir(IO_CNTL, 0x1c);
        self.pcie.escribir(PCI_USEC, 0x60);
        self.orden_mcu(MCU_DORMIR)
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        self.pcie.quitar(MAC_CSR11, 0x000f_ffff);
        self.pcie.escribir(SOFT_RESET, 0x07);
        self.pcie.escribir(IO_CNTL, 0x18);
        self.pcie.escribir(PCI_USEC, 0x20);
        self.orden_mcu(MCU_DESPERTAR)
    }

    fn despierta_solo(&self) -> bool {
        true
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
