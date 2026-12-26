//! Calibraciones que el chip hace al arrancar: la del oscilador (LC) y la del
//! desbalance entre las ramas I y Q de cada camino. La segunda emite tonos y
//! mide el resultado; se repite hasta tres veces y solo se aplica si dos
//! medidas coinciden.

use controlador::espera::pausa_ms;
use controlador::fallo::Fallo;

use crate::bus::{Bus, m32};
use crate::chip::{self, Chip, Variante};
use crate::h2c::H2c;
use crate::regs as r;
use crate::rf::{self, Camino};

/// Lo que mide cada pasada: envío y recepción de A, y envío y recepción de B.
type Medida = [u32; 8];

const ADDA: [u16; 16] = [
    r::FPGA0_XCD_SWITCH_CTRL,
    r::BLUETOOTH,
    r::RX_WAIT_CCA,
    r::TX_CCK_RFON,
    r::TX_CCK_BBON,
    r::TX_OFDM_RFON,
    r::TX_OFDM_BBON,
    r::TX_TO_RX,
    r::TX_TO_TX,
    r::RX_CCK,
    r::RX_OFDM,
    r::RX_WAIT_RIFS,
    r::RX_TO_RX,
    r::STANDBY,
    r::SLEEP,
    r::PMPD_ANAEN,
];
const MAC: [u16; 4] = [r::TXPAUSE, r::BEACON_CTRL, r::BEACON_CTRL_1, r::GPIO_MUXCFG];
/// Cuánto pueden diferir dos medidas para darse por iguales.
const TOLERANCIA: i32 = 5;

struct Calibracion<'a> {
    bus: &'a dyn Bus,
    v: &'a Variante,
    adda: [u32; 16],
    mac: [u32; 4],
    bb: [u32; 9],
    ganancia_a: u32,
    ganancia_b: u32,
    conmutador_bb: u32,
    conmutador_rf: u32,
    /// Si la banda base ya estaba en modo de acceso PI.
    pi: bool,
}

fn campo(v: u32) -> u32 {
    (v >> 16) & 0x3ff
}

/// Un tono de envío salió bien si no hay marca de fallo ni valores de relleno.
fn envio_bien(eac: u32, marca: u32, antes: u32, despues: u32) -> bool {
    eac & marca == 0 && campo(antes) != 0x142 && campo(despues) != 0x42
}

fn recepcion_bien(eac: u32, marca: u32, antes: u32, despues: u32) -> bool {
    eac & marca == 0 && campo(antes) != 0x132 && campo(despues) != 0x36
}

/// Valores de 10 bits con signo.
fn con_signo(v: u32) -> i32 {
    ((v << 22) as i32) >> 22
}

impl Calibracion<'_> {
    fn registros_bb(&self) -> [u16; 9] {
        let ultimo = if matches!(self.v.chip, Chip::R8188E | Chip::R8192E) {
            r::CCK0_AFE_SETTING
        } else {
            r::FPGA0_RF_MODE
        };
        [
            r::OFDM0_TRX_PATH_ENABLE,
            r::OFDM0_TR_MUX_PAR,
            r::FPGA0_XCD_RF_SW_CTRL,
            r::CONFIG_ANT_A,
            r::CONFIG_ANT_B,
            r::FPGA0_XAB_RF_SW_CTRL,
            r::FPGA0_XA_RF_INT_OE,
            r::FPGA0_XB_RF_INT_OE,
            ultimo,
        ]
    }

    fn guardar(&mut self) {
        for (d, reg) in self.adda.iter_mut().zip(ADDA) {
            *d = self.bus.leer32(reg);
        }
        for (i, (d, reg)) in self.mac.iter_mut().zip(MAC).enumerate() {
            *d = if i < 3 { u32::from(self.bus.leer8(reg)) } else { self.bus.leer32(reg) };
        }
        let regs = self.registros_bb();
        for (d, reg) in self.bb.iter_mut().zip(regs) {
            *d = self.bus.leer32(reg);
        }
    }

    fn restaurar(&self) {
        for (v, reg) in self.adda.iter().zip(ADDA) {
            self.bus.escribir32(reg, *v);
        }
        for (i, (v, reg)) in self.mac.iter().zip(MAC).enumerate() {
            if i < 3 {
                self.bus.escribir8(reg, *v as u8);
            } else {
                self.bus.escribir32(reg, *v);
            }
        }
        for (v, reg) in self.bb.iter().zip(self.registros_bb()) {
            self.bus.escribir32(reg, *v);
        }
    }

    /// Guarda el estado en la primera pasada y enciende los conversores.
    fn entrar(&mut self, pasada: usize) {
        if pasada == 0 {
            self.guardar();
        }
        self.encender_adda(true);
    }

    fn encender_adda(&self, camino_a: bool) {
        let (uno, camino, dos_a, dos_b) = chip::adda(self.v.chip);
        let (primero, resto) = if self.v.tx == 1 {
            (uno, camino)
        } else if camino_a {
            (dos_a, dos_a)
        } else {
            (dos_b, dos_b)
        };
        self.bus.escribir32(ADDA[0], primero);
        for reg in ADDA.iter().skip(1) {
            self.bus.escribir32(*reg, resto);
        }
    }

    fn mac_en_calma(&self) {
        self.bus.escribir8(r::TXPAUSE, 0x3f);
        self.bus.escribir8(r::BEACON_CTRL, (self.mac[1] & !(1 << 3)) as u8);
        self.bus.escribir8(r::BEACON_CTRL_1, (self.mac[2] & !(1 << 3)) as u8);
        self.bus.escribir8(r::GPIO_MUXCFG, (self.mac[3] & !(1 << 5)) as u8);
    }

    fn modo_pi(&mut self, pasada: usize) {
        if pasada == 0 {
            self.pi = self.bus.leer32(r::FPGA0_XA_HSSI_PARM1) & r::FPGA0_HSSI_PARM1_PI != 0;
        }
        if !self.pi {
            self.bus.escribir32(r::FPGA0_XA_HSSI_PARM1, 0x0100_0100);
            self.bus.escribir32(r::FPGA0_XB_HSSI_PARM1, 0x0100_0100);
        }
    }

    fn salir_pi(&self) {
        if !self.pi {
            self.bus.escribir32(r::FPGA0_XA_HSSI_PARM1, 0x0100_0000);
            self.bus.escribir32(r::FPGA0_XB_HSSI_PARM1, 0x0100_0000);
        }
    }

    /// Entra o sale del modo de calibración de la banda base.
    fn modo_iqk(&self, dentro: bool) {
        m32(self.bus, r::FPGA0_IQK, 0xffff_ff00, if dentro { 0x8080_0000 } else { 0 });
    }

    fn caminos_de_calibracion(&self, tr_mux: u32, conmutador: u32) {
        self.bus.escribir32(r::OFDM0_TRX_PATH_ENABLE, 0x03a0_5600);
        self.bus.escribir32(r::OFDM0_TR_MUX_PAR, tr_mux);
        self.bus.escribir32(r::FPGA0_XCD_RF_SW_CTRL, conmutador);
    }

    /// Los amplificadores bajo mando de la banda base (bit 10 de las salidas).
    fn amplificadores(&self, pone: bool) {
        m32(self.bus, r::FPGA0_XAB_RF_SW_CTRL, 0, r::FPGA0_RF_PAPE | (r::FPGA0_RF_PAPE << r::FPGA0_RF_BD_CTRL_SHIFT));
        let (quita, bit) = if pone { (0, 1 << 10) } else { (1 << 10, 0) };
        m32(self.bus, r::FPGA0_XA_RF_INT_OE, quita, bit);
        m32(self.bus, r::FPGA0_XB_RF_INT_OE, quita, bit);
    }

    fn radio(&self, c: Camino, escrituras: &[(u32, u32)]) {
        for &(reg, v) in escrituras {
            rf::escribir(self.bus, self.v.chip, c, reg as u8, v);
        }
    }

    fn radio_poner(&self, c: Camino, reg: u32, bits: u32) {
        let v = rf::leer(self.bus, c, reg as u8);
        rf::escribir(self.bus, self.v.chip, c, reg as u8, v | bits);
    }

    fn escrituras(&self, lista: &[(u16, u32)]) {
        for &(reg, v) in lista {
            self.bus.escribir32(reg, v);
        }
    }

    fn disparar(&self, orden: u32, espera_ms: u64) {
        self.bus.escribir32(r::IQK_AGC_PTS, orden);
        self.bus.escribir32(r::IQK_AGC_PTS, 0xf800_0000);
        pausa_ms(espera_ms);
    }

    /// (marcas, potencia antes, potencia después) del envío de A.
    fn leer_envio_a(&self) -> (u32, u32, u32) {
        (
            self.bus.leer32(r::RX_POWER_AFTER_IQK_A_2),
            self.bus.leer32(r::TX_POWER_BEFORE_IQK_A),
            self.bus.leer32(r::TX_POWER_AFTER_IQK_A),
        )
    }

    fn leer_envio_b(&self) -> (u32, u32, u32) {
        (
            self.bus.leer32(r::RX_POWER_AFTER_IQK_A_2),
            self.bus.leer32(r::TX_POWER_BEFORE_IQK_B),
            self.bus.leer32(r::TX_POWER_AFTER_IQK_B),
        )
    }

    fn guardar_envio_a(&self, m: &mut Medida) {
        m[0] = campo(self.bus.leer32(r::TX_POWER_BEFORE_IQK_A));
        m[1] = campo(self.bus.leer32(r::TX_POWER_AFTER_IQK_A));
    }

    fn guardar_recepcion_a(&self, m: &mut Medida) {
        m[2] = campo(self.bus.leer32(r::RX_POWER_BEFORE_IQK_A_2));
        m[3] = campo(self.bus.leer32(r::RX_POWER_AFTER_IQK_A_2));
    }

    fn guardar_envio_b(&self, m: &mut Medida) {
        m[4] = campo(self.bus.leer32(r::TX_POWER_BEFORE_IQK_B));
        m[5] = campo(self.bus.leer32(r::TX_POWER_AFTER_IQK_B));
    }

    fn guardar_recepcion_b(&self, m: &mut Medida) {
        m[6] = campo(self.bus.leer32(r::RX_POWER_BEFORE_IQK_B_2));
        m[7] = campo(self.bus.leer32(r::RX_POWER_AFTER_IQK_B_2));
    }

    /// La pasada de los 8192C y 8723A: un tono mide envío y recepción a la vez.
    fn pasada_gen1(&mut self, t: usize, m: &mut Medida) {
        self.entrar(t);
        self.modo_pi(t);
        m32(self.bus, r::FPGA0_RF_MODE, r::FPGA_RF_MODE_CCK, 0);
        self.caminos_de_calibracion(0x0008_00e4, 0x2220_4000);
        self.amplificadores(false);
        let dos = self.v.tx > 1;
        if dos {
            self.bus.escribir32(r::FPGA0_XA_LSSI_PARM, 0x0001_0000);
            self.bus.escribir32(r::FPGA0_XB_LSSI_PARM, 0x0001_0000);
        }
        self.mac_en_calma();
        self.bus.escribir32(r::CONFIG_ANT_A, 0x0008_0000);
        if dos {
            self.bus.escribir32(r::CONFIG_ANT_B, 0x0008_0000);
        }
        self.escrituras(&[(r::FPGA0_IQK, 0x8080_0000), (r::TX_IQK, 0x0100_7c00), (r::RX_IQK, 0x0100_4800)]);
        for intento in 0..2 {
            self.escrituras(&[
                (r::TX_IQK_TONE_A, 0x1000_8c1f),
                (r::RX_IQK_TONE_A, 0x1000_8c1f),
                (r::TX_IQK_PI_A, 0x8214_0102),
                (r::RX_IQK_PI_A, if self.v.radios > 1 { 0x2816_0202 } else { 0x2816_0502 }),
            ]);
            if self.v.radios > 1 {
                self.escrituras(&[
                    (r::TX_IQK_TONE_B, 0x1000_8c22),
                    (r::RX_IQK_TONE_B, 0x1000_8c22),
                    (r::TX_IQK_PI_B, 0x8214_0102),
                    (r::RX_IQK_PI_B, 0x2816_0202),
                ]);
            }
            self.bus.escribir32(r::IQK_AGC_RSP, 0x0010_28d1);
            self.disparar(0xf900_0000, 1);
            let (eac, e94, e9c) = self.leer_envio_a();
            let ea4 = self.bus.leer32(r::RX_POWER_BEFORE_IQK_A_2);
            if envio_bien(eac, 1 << 28, e94, e9c) {
                // La segunda marca mira el propio registro de marcas.
                if recepcion_bien(eac, 1 << 27, ea4, eac) {
                    self.guardar_envio_a(m);
                    self.guardar_recepcion_a(m);
                    break;
                }
                if intento == 1 {
                    self.guardar_envio_a(m);
                }
            }
        }
        if dos {
            self.bus.escribir32(r::FPGA0_IQK, 0);
            self.bus.escribir32(r::FPGA0_XA_LSSI_PARM, 0x0001_0000);
            self.bus.escribir32(r::FPGA0_IQK, 0x8080_0000);
            self.encender_adda(false);
            for intento in 0..2 {
                self.bus.escribir32(r::IQK_AGC_CONT, 2);
                self.bus.escribir32(r::IQK_AGC_CONT, 0);
                pausa_ms(1);
                let (eac, eb4, ebc) = self.leer_envio_b();
                let ec4 = self.bus.leer32(r::RX_POWER_BEFORE_IQK_B_2);
                let ecc = self.bus.leer32(r::RX_POWER_AFTER_IQK_B_2);
                if envio_bien(eac, 1 << 31, eb4, ebc) {
                    if recepcion_bien(eac, 1 << 30, ec4, ecc) {
                        self.guardar_envio_b(m);
                        self.guardar_recepcion_b(m);
                        break;
                    }
                    if intento == 1 {
                        self.guardar_envio_b(m);
                    }
                }
            }
        }
        self.bus.escribir32(r::FPGA0_IQK, 0);
        if t > 0 {
            self.salir_pi();
            self.restaurar();
            self.bus.escribir32(r::FPGA0_XA_LSSI_PARM, 0x0003_2ed3);
            if dos {
                self.bus.escribir32(r::FPGA0_XB_LSSI_PARM, 0x0003_2ed3);
            }
            self.bus.escribir32(r::TX_IQK_TONE_A, 0x0100_8c00);
            self.bus.escribir32(r::RX_IQK_TONE_A, 0x0100_8c00);
        }
    }

    fn pasada_8188e(&mut self, t: usize, m: &mut Medida) {
        self.entrar(t);
        self.modo_pi(t);
        self.mac_en_calma();
        m32(self.bus, r::CCK0_AFE_SETTING, 0x0f00_0000, 0x0f00_0000);
        self.caminos_de_calibracion(0x0008_00e4, 0x2220_4000);
        self.amplificadores(false);
        self.bus.escribir32(r::CONFIG_ANT_A, 0x0f60_0000);
        self.modo_iqk(true);
        self.escrituras(&[(r::TX_IQK, 0x0100_7c00), (r::RX_IQK, 0x8100_4800)]);
        let mut envio = false;
        for _ in 0..2 {
            self.escrituras(&[
                (r::TX_IQK_TONE_A, 0x1000_8c1c),
                (r::RX_IQK_TONE_A, 0x3000_8c1c),
                (r::TX_IQK_PI_A, 0x8214_032a),
                (r::RX_IQK_PI_A, 0x2816_0000),
                (r::IQK_AGC_RSP, 0x0046_2911),
            ]);
            self.disparar(0xf900_0000, 10);
            let (eac, e94, e9c) = self.leer_envio_a();
            if envio_bien(eac, 1 << 28, e94, e9c) {
                self.guardar_envio_a(m);
                envio = true;
                break;
            }
        }
        if envio {
            for _ in 0..2 {
                if self.recepcion_8188e() {
                    self.guardar_recepcion_a(m);
                    break;
                }
            }
        }
        self.modo_iqk(false);
        if t > 0 {
            self.salir_pi();
            self.restaurar();
            self.bus.escribir32(r::FPGA0_XA_LSSI_PARM, 0x0003_2ed3);
            self.bus.escribir32(r::TX_IQK_TONE_A, 0x0100_8c00);
            self.bus.escribir32(r::RX_IQK_TONE_A, 0x0100_8c00);
        }
    }

    fn recepcion_8188e(&self) -> bool {
        let preparar = |g2: u32| {
            self.modo_iqk(false);
            self.radio(
                Camino::A,
                &[
                    (r::RF6052_REG_WE_LUT, 0x800a0),
                    (r::RF6052_REG_RCK_OS, 0x30000),
                    (r::RF6052_REG_TXPA_G1, 0x0000f),
                    (r::RF6052_REG_TXPA_G2, g2),
                ],
            );
            self.modo_iqk(true);
        };
        preparar(0xf117b);
        self.escrituras(&[
            (r::TX_IQK, 0x0100_7c00),
            (r::RX_IQK, 0x8100_4800),
            (r::TX_IQK_TONE_A, 0x1000_8c1c),
            (r::RX_IQK_TONE_A, 0x3000_8c1c),
            (r::TX_IQK_PI_A, 0x8216_0804),
            (r::RX_IQK_PI_A, 0x2816_0000),
            (r::IQK_AGC_RSP, 0x0046_a911),
        ]);
        self.disparar(0xf900_0000, 10);
        let (eac, e94, e9c) = self.leer_envio_a();
        if !envio_bien(eac, 1 << 28, e94, e9c) {
            return false;
        }
        self.bus.escribir32(r::TX_IQK, 0x8000_7c00 | (e94 & 0x03ff_0000) | campo(e9c));
        preparar(0xf7ffa);
        self.escrituras(&[
            (r::RX_IQK, 0x0100_4800),
            (r::TX_IQK_TONE_A, 0x3000_8c1c),
            (r::RX_IQK_TONE_A, 0x1000_8c1c),
            (r::TX_IQK_PI_A, 0x8216_0c05),
            (r::RX_IQK_PI_A, 0x2816_0c05),
            (r::IQK_AGC_RSP, 0x0046_a911),
        ]);
        self.disparar(0xf900_0000, 10);
        let eac = self.bus.leer32(r::RX_POWER_AFTER_IQK_A_2);
        let ea4 = self.bus.leer32(r::RX_POWER_BEFORE_IQK_A_2);
        recepcion_bien(eac, 1 << 27, ea4, eac)
    }

    fn pasada_8188f(&mut self, t: usize, m: &mut Medida) {
        let ganancia = self.bus.leer32(r::OFDM0_XA_AGC_CORE1);
        self.entrar(t);
        if t == 0 {
            self.pi = self.bus.leer32(r::FPGA0_XA_HSSI_PARM1) & r::FPGA0_HSSI_PARM1_PI != 0;
        }
        self.conmutador_bb = self.bus.leer32(r::S0S1_PATH_SWITCH);
        self.conmutador_rf = rf::leer(self.bus, Camino::A, r::RF6052_REG_S0S1 as u8);
        self.caminos_de_calibracion(0x0008_00e4, 0x2520_4000);
        m32(self.bus, r::TX_PTCL_CTRL, 0, 0x00ff_0000);
        self.modo_iqk(true);
        self.escrituras(&[(r::TX_IQK, 0x0100_7c00), (r::RX_IQK, 0x0100_4800)]);
        let preparar = |g2: u32, rck: u32, pad: u32| {
            self.modo_iqk(false);
            self.radio_poner(Camino::A, r::RF6052_REG_WE_LUT, 0x80000);
            self.radio(
                Camino::A,
                &[
                    (r::RF6052_REG_RCK_OS, rck),
                    (r::RF6052_REG_TXPA_G1, 0x0000f),
                    (r::RF6052_REG_TXPA_G2, g2),
                    (r::RF6052_REG_GAIN_CCA, 0x980),
                    (r::RF6052_REG_PAD_TXG, pad),
                ],
            );
            self.modo_iqk(true);
        };
        let terminar = || {
            self.modo_iqk(false);
            self.radio(Camino::A, &[(r::RF6052_REG_GAIN_CCA, 0x180)]);
        };
        let mut idac = 0;
        let mut envio = false;
        for _ in 0..2 {
            preparar(0x07ff7, 0x20000, 0x5102a);
            self.escrituras(&[
                (r::TX_IQK_TONE_A, 0x1800_8c1c),
                (r::RX_IQK_TONE_A, 0x3800_8c1c),
                (r::TX_IQK_PI_A, 0x8214_03ff),
                (r::RX_IQK_PI_A, 0x2816_0000),
                (r::IQK_AGC_RSP, 0x0046_2911),
            ]);
            self.disparar(0xf900_0000, 25);
            terminar();
            idac = rf::leer(self.bus, Camino::A, r::RF6052_REG_TXM_IDAC as u8);
            let (eac, e94, e9c) = self.leer_envio_a();
            if envio_bien(eac, 1 << 28, e94, e9c) {
                self.modo_iqk(false);
                self.guardar_envio_a(m);
                envio = true;
                break;
            }
        }
        if envio {
            for _ in 0..2 {
                preparar(0xf1173, 0x30000, 0x5102a);
                self.escrituras(&[
                    (r::TX_IQK, 0x0100_7c00),
                    (r::RX_IQK, 0x0100_4800),
                    (r::TX_IQK_TONE_A, 0x1000_8c1c),
                    (r::RX_IQK_TONE_A, 0x3000_8c1c),
                    (r::TX_IQK_PI_A, 0x8216_0fff),
                    (r::RX_IQK_PI_A, 0x2816_0000),
                    (r::IQK_AGC_RSP, 0x0046_2911),
                ]);
                self.disparar(0xf900_0000, 25);
                terminar();
                let (eac, e94, e9c) = self.leer_envio_a();
                if !envio_bien(eac, 1 << 28, e94, e9c) {
                    continue;
                }
                self.bus.escribir32(r::TX_IQK, 0x8000_7c00 | (e94 & 0x03ff_0000) | campo(e9c));
                preparar(0xf7ff2, 0x30000, 0x51000);
                self.escrituras(&[
                    (r::RX_IQK, 0x0100_4800),
                    (r::TX_IQK_TONE_A, 0x3000_8c1c),
                    (r::RX_IQK_TONE_A, 0x1000_8c1c),
                    (r::TX_IQK_PI_A, 0x8216_0000),
                    (r::RX_IQK_PI_A, 0x2816_13ff),
                    (r::IQK_AGC_RSP, 0x0046_a911),
                ]);
                self.disparar(0xf900_0000, 25);
                terminar();
                self.radio(Camino::A, &[(r::RF6052_REG_TXM_IDAC, idac)]);
                let eac = self.bus.leer32(r::RX_POWER_AFTER_IQK_A_2);
                let ea4 = self.bus.leer32(r::RX_POWER_BEFORE_IQK_A_2);
                if recepcion_bien(eac, 1 << 27, ea4, eac) {
                    self.guardar_recepcion_a(m);
                    break;
                }
            }
        }
        self.modo_iqk(false);
        if t > 0 {
            self.salir_pi();
            self.restaurar();
            self.bus.escribir32(r::S0S1_PATH_SWITCH, self.conmutador_bb);
            self.radio(Camino::A, &[(r::RF6052_REG_S0S1, self.conmutador_rf)]);
            m32(self.bus, r::OFDM0_XA_AGC_CORE1, 0xff, 0x50);
            m32(self.bus, r::OFDM0_XA_AGC_CORE1, 0xff, ganancia & 0xff);
            self.bus.escribir32(r::TX_IQK_TONE_A, 0x0100_8c00);
            self.bus.escribir32(r::RX_IQK_TONE_A, 0x0100_8c00);
        }
    }

    fn guardar_ganancias(&mut self) {
        self.ganancia_a = self.bus.leer32(r::OFDM0_XA_AGC_CORE1) & 0xff;
        self.ganancia_b = self.bus.leer32(r::OFDM0_XB_AGC_CORE1) & 0xff;
    }

    /// Devuelve las ganancias de recepción y deja los tonos en reposo.
    fn reponer_ganancias(&self) {
        m32(self.bus, r::OFDM0_XA_AGC_CORE1, 0xff, 0x50);
        m32(self.bus, r::OFDM0_XA_AGC_CORE1, 0xff, self.ganancia_a);
        if self.v.tx > 1 {
            m32(self.bus, r::OFDM0_XB_AGC_CORE1, 0xff, 0x50);
            m32(self.bus, r::OFDM0_XB_AGC_CORE1, 0xff, self.ganancia_b);
        }
        self.bus.escribir32(r::TX_IQK_TONE_A, 0x0100_8c00);
        self.bus.escribir32(r::RX_IQK_TONE_A, 0x0100_8c00);
    }

    fn pasada_8192e(&mut self, t: usize, m: &mut Medida) {
        self.guardar_ganancias();
        self.entrar(t);
        self.mac_en_calma();
        m32(self.bus, r::CCK0_AFE_SETTING, 0, 0x0f00_0000);
        self.caminos_de_calibracion(0x0008_00e4, 0x2220_8200);
        self.amplificadores(true);
        self.escrituras(&[(r::FPGA0_IQK, 0x8080_0000), (r::TX_IQK, 0x0100_7c00), (r::RX_IQK, 0x0100_4800)]);
        self.camino_8192e(Camino::A, m);
        if self.v.radios > 1 {
            self.bus.escribir32(r::FPGA0_IQK, 0);
            self.radio(Camino::A, &[(r::RF6052_REG_AC, 0x10000)]);
            self.bus.escribir32(r::FPGA0_IQK, 0x8080_0000);
            self.encender_adda(false);
            self.escrituras(&[(r::FPGA0_IQK, 0x8080_0000), (r::TX_IQK, 0x0100_7c00), (r::RX_IQK, 0x0100_4800)]);
            self.camino_8192e(Camino::B, m);
        }
        self.bus.escribir32(r::FPGA0_IQK, 0);
        if t > 0 {
            self.restaurar();
            self.reponer_ganancias();
        }
    }

    /// Envío y recepción de un camino del 8192E. El tono del camino que se mide
    /// va en sus registros y el otro queda en espera.
    fn camino_8192e(&self, c: Camino, m: &mut Medida) {
        let b = c == Camino::B;
        let otro = if b { Camino::A } else { Camino::B };
        let orden = if b { 0xfa00_0000 } else { 0xf900_0000 };
        let (marca_envio, marca_recepcion) = if b { (1 << 31, 1 << 30) } else { (1 << 28, 1 << 27) };
        let (pi_envio, pi_recepcion) =
            if b { (r::TX_IQK_PI_B, r::RX_IQK_PI_B) } else { (r::TX_IQK_PI_A, r::RX_IQK_PI_A) };
        let tonos = |envio_a: u32, recepcion_a: u32, envio_b: u32| {
            self.escrituras(&[
                (r::TX_IQK_TONE_A, envio_a),
                (r::RX_IQK_TONE_A, recepcion_a),
                (r::TX_IQK_TONE_B, envio_b),
                (r::RX_IQK_TONE_B, 0x3800_8c1c),
            ]);
        };
        let leer = || if b { self.leer_envio_b() } else { self.leer_envio_a() };
        let preparar = |cam: Camino, rck: u32, g2: u32| {
            self.radio(
                cam,
                &[
                    (r::RF6052_REG_WE_LUT, 0x800a0),
                    (r::RF6052_REG_RCK_OS, rck),
                    (r::RF6052_REG_TXPA_G1, 0x0000f),
                    (r::RF6052_REG_TXPA_G2, g2),
                ],
            );
        };
        let mut envio = false;
        for _ in 0..2 {
            self.bus.escribir32(r::FPGA0_IQK, 0);
            self.radio(c, &[(r::RF6052_REG_GAIN_CCA, 0x180)]);
            preparar(c, 0x20000, 0x07f77);
            self.bus.escribir32(r::FPGA0_IQK, 0x8080_0000);
            if b {
                tonos(0x3800_8c1c, 0x3800_8c1c, 0x1800_8c1c);
            } else {
                tonos(0x1800_8c1c, 0x3800_8c1c, 0x3800_8c1c);
            }
            self.escrituras(&[(pi_envio, 0x8214_0303), (pi_recepcion, 0x6816_0000), (r::IQK_AGC_RSP, 0x0046_2911)]);
            self.disparar(orden, if b { 1 } else { 10 });
            let (eac, antes, despues) = leer();
            if envio_bien(eac, marca_envio, antes, despues) {
                if b {
                    self.guardar_envio_b(m);
                } else {
                    self.guardar_envio_a(m);
                }
                envio = true;
                break;
            }
        }
        if !envio {
            return;
        }
        for _ in 0..2 {
            self.bus.escribir32(r::FPGA0_IQK, 0);
            preparar(c, 0x30000, 0xf1173);
            preparar(otro, 0x30000, 0xf1173);
            self.radio(c, &[(r::RF6052_REG_GAIN_CCA, 0x980), (r::RF6052_REG_PAD_TXG, 0x511e0)]);
            self.escrituras(&[(r::FPGA0_IQK, 0x8080_0000), (r::TX_IQK, 0x0100_7c00), (r::RX_IQK, 0x0100_4800)]);
            if b {
                tonos(0x3800_8c1c, 0x3800_8c1c, 0x1800_8c1c);
            } else {
                tonos(0x1800_8c1c, 0x3800_8c1c, 0x3800_8c1c);
            }
            self.escrituras(&[(pi_envio, 0x8216_031f), (pi_recepcion, 0x6816_031f), (r::IQK_AGC_RSP, 0x0046_a911)]);
            self.disparar(orden, 10);
            let (eac, antes, despues) = leer();
            if !envio_bien(eac, marca_envio, antes, despues) {
                self.bus.escribir32(r::FPGA0_IQK, 0);
                self.radio(c, &[(r::RF6052_REG_GAIN_CCA, 0x180)]);
                continue;
            }
            self.bus.escribir32(r::TX_IQK, 0x8000_7c00 | (antes & 0x03ff_0000) | campo(despues));
            self.bus.escribir32(r::FPGA0_IQK, 0);
            preparar(c, 0x30000, 0xf7ff2);
            preparar(otro, 0x30000, 0xf7ff2);
            self.radio(c, &[(r::RF6052_REG_GAIN_CCA, 0x980), (r::RF6052_REG_PAD_TXG, 0x510e0)]);
            self.escrituras(&[(r::FPGA0_IQK, 0x8080_0000), (r::RX_IQK, 0x0100_4800)]);
            if b {
                tonos(0x3800_8c1c, 0x3800_8c1c, 0x3800_8c1c);
                self.bus.escribir32(r::RX_IQK_TONE_B, 0x1800_8c1c);
            } else {
                tonos(0x3800_8c1c, 0x1800_8c1c, 0x3800_8c1c);
            }
            // La segunda medida se programa siempre en los registros de A.
            self.escrituras(&[
                (r::TX_IQK_PI_A, 0x8216_08ff),
                (r::RX_IQK_PI_A, 0x2816_08ff),
                (r::IQK_AGC_RSP, 0x0046_a891),
            ]);
            self.disparar(orden, 10);
            let eac = self.bus.leer32(r::RX_POWER_AFTER_IQK_A_2);
            let (antes, despues) = if b {
                (self.bus.leer32(r::RX_POWER_BEFORE_IQK_B_2), self.bus.leer32(r::RX_POWER_AFTER_IQK_B_2))
            } else {
                (self.bus.leer32(r::RX_POWER_BEFORE_IQK_A_2), eac)
            };
            self.bus.escribir32(r::FPGA0_IQK, 0);
            self.radio(c, &[(r::RF6052_REG_GAIN_CCA, 0x180)]);
            if recepcion_bien(eac, marca_recepcion, antes, despues) {
                if b {
                    self.guardar_recepcion_b(m);
                } else {
                    self.guardar_recepcion_a(m);
                }
                break;
            }
        }
    }

    fn pasada_8723b(&mut self, t: usize, m: &mut Medida) {
        self.guardar_ganancias();
        self.entrar(t);
        self.mac_en_calma();
        m32(self.bus, r::CCK0_AFE_SETTING, 0, 0x0f00_0000);
        self.caminos_de_calibracion(0x0008_00e4, 0x2220_4000);
        self.modo_iqk(false);
        self.radio_poner(Camino::A, r::RF6052_REG_WE_LUT, 0x80000);
        self.radio(
            Camino::A,
            &[(r::RF6052_REG_RCK_OS, 0x30000), (r::RF6052_REG_TXPA_G1, 0x0001f), (r::RF6052_REG_TXPA_G2, 0xf7fb7)],
        );
        self.radio_poner(Camino::A, r::RF6052_REG_UNKNOWN_ED, 0x20);
        self.radio(Camino::A, &[(r::RF6052_REG_UNKNOWN_43, 0x60fbd)]);
        let mut envio = false;
        for _ in 0..2 {
            if self.envio_8723b(0x20000, 0x0003f, 0xc7f87, 0x8214_03ea, 0x0046_2911).is_some() {
                self.modo_iqk(false);
                self.guardar_envio_a(m);
                envio = true;
                break;
            }
        }
        if envio {
            for _ in 0..2 {
                if self.recepcion_8723b() {
                    self.guardar_recepcion_a(m);
                    break;
                }
            }
        }
        self.modo_iqk(false);
        if t > 0 {
            self.restaurar();
            self.reponer_ganancias();
        }
    }

    /// Dispara un tono del 8723B apartando el conmutador de antena. Devuelve
    /// las dos potencias si la medida es creíble.
    fn envio_8723b(&self, rck: u32, g1: u32, g2: u32, pi_envio: u32, rsp: u32) -> Option<(u32, u32)> {
        let conmutador = self.bus.leer32(r::S0S1_PATH_SWITCH);
        self.modo_iqk(false);
        self.radio_poner(Camino::A, r::RF6052_REG_WE_LUT, 0x80000);
        self.radio(
            Camino::A,
            &[(r::RF6052_REG_RCK_OS, rck), (r::RF6052_REG_TXPA_G1, g1), (r::RF6052_REG_TXPA_G2, g2)],
        );
        self.escrituras(&[
            (r::TX_IQK, 0x0100_7c00),
            (r::RX_IQK, 0x0100_4800),
            (r::TX_IQK_TONE_A, 0x1800_8c1c),
            (r::RX_IQK_TONE_A, 0x3800_8c1c),
            (r::TX_IQK_TONE_B, 0x3800_8c1c),
            (r::RX_IQK_TONE_B, 0x3800_8c1c),
            (r::TX_IQK_PI_A, pi_envio),
            (r::RX_IQK_PI_A, 0x2811_0000),
            (r::TX_IQK_PI_B, 0x8211_0000),
            (r::RX_IQK_PI_B, 0x2811_0000),
            (r::IQK_AGC_RSP, rsp),
        ]);
        let (e94, e9c, eac) = self.tono_8723b(conmutador);
        self.creible_8723b(eac, 1 << 28, e94, e9c).then_some((e94, e9c))
    }

    fn tono_8723b(&self, conmutador: u32) -> (u32, u32, u32) {
        self.modo_iqk(true);
        self.bus.escribir32(r::S0S1_PATH_SWITCH, if self.v.radios > 1 { 0 } else { 0x280 });
        self.bus.escribir32(r::BT_CONTROL_8723BU, 0x800);
        self.disparar(0xf900_0000, 1);
        self.bus.escribir32(r::S0S1_PATH_SWITCH, conmutador);
        self.modo_iqk(false);
        let (eac, e94, e9c) = self.leer_envio_a();
        (e94, e9c, eac)
    }

    /// El 8723B exige además que la potencia caiga en su intervalo y que el
    /// desfase sea pequeño.
    fn creible_8723b(&self, eac: u32, marca: u32, antes: u32, despues: u32) -> bool {
        let mut desfase = campo(despues);
        if desfase & 0x200 != 0 {
            desfase = 0x400 - desfase;
        }
        envio_bien(eac, marca, antes, despues)
            && (antes & 0x03ff_0000) < 0x0110_0000
            && (antes & 0x03ff_0000) > 0x00f0_0000
            && desfase < 0xf
    }

    fn recepcion_8723b(&self) -> bool {
        let Some((e94, e9c)) = self.envio_8723b(0x30000, 0x0001f, 0xf7fb7, 0x8216_0ff0, 0x0046_a911) else {
            return false;
        };
        self.bus.escribir32(r::TX_IQK, 0x8000_7c00 | (e94 & 0x03ff_0000) | campo(e9c));
        let conmutador = self.bus.leer32(r::S0S1_PATH_SWITCH);
        self.modo_iqk(false);
        self.radio_poner(Camino::A, r::RF6052_REG_WE_LUT, 0x80000);
        self.radio(
            Camino::A,
            &[
                (r::RF6052_REG_RCK_OS, 0x30000),
                (r::RF6052_REG_TXPA_G1, 0x0001f),
                (r::RF6052_REG_TXPA_G2, 0xf7d77),
                (r::RF6052_REG_GAIN_CCA, 0xf80),
                (r::RF6052_REG_UNKNOWN_55, 0x4021f),
            ],
        );
        self.escrituras(&[
            (r::RX_IQK, 0x0100_4800),
            (r::TX_IQK_TONE_A, 0x3800_8c1c),
            (r::RX_IQK_TONE_A, 0x1800_8c1c),
            (r::TX_IQK_TONE_B, 0x3800_8c1c),
            (r::RX_IQK_TONE_B, 0x3800_8c1c),
            (r::TX_IQK_PI_A, 0x8211_0000),
            (r::RX_IQK_PI_A, 0x2816_001f),
            (r::TX_IQK_PI_B, 0x8211_0000),
            (r::RX_IQK_PI_B, 0x2811_0000),
            (r::IQK_AGC_RSP, 0x0046_a8d1),
        ]);
        let (_, _, eac) = self.tono_8723b(conmutador);
        let ea4 = self.bus.leer32(r::RX_POWER_BEFORE_IQK_A_2);
        self.radio(Camino::A, &[(r::RF6052_REG_GAIN_CCA, 0x780)]);
        let mut desfase = campo(eac);
        if desfase & 0x200 != 0 {
            desfase = 0x400 - desfase;
        }
        recepcion_bien(eac, 1 << 27, ea4, eac)
            && (ea4 & 0x03ff_0000) < 0x0110_0000
            && (ea4 & 0x03ff_0000) > 0x00f0_0000
            && desfase < 0xf
    }

    fn pasada(&mut self, t: usize, m: &mut Medida) {
        match self.v.chip {
            Chip::R8192C | Chip::R8723A => self.pasada_gen1(t, m),
            Chip::R8188E => self.pasada_8188e(t, m),
            Chip::R8188F => self.pasada_8188f(t, m),
            Chip::R8192E => self.pasada_8192e(t, m),
            Chip::R8723B => self.pasada_8723b(t, m),
        }
    }

    /// Si dos pasadas coinciden. Lo que coincida de forma parcial se guarda en
    /// `resto`, que sirve de último recurso.
    fn coinciden(&self, a: &Medida, b: &Medida, resto: &mut Medida) -> bool {
        let n = if self.v.tx > 1 { 8 } else { 4 };
        // Las generaciones nuevas comparan los términos de fase con signo.
        let con_fase = !matches!(self.v.chip, Chip::R8192C | Chip::R8723A | Chip::R8188E);
        let mut distintos = 0u32;
        let mut sustituto: [Option<&Medida>; 2] = [None, None];
        for i in 0..n {
            let valor = |m: &Medida| if con_fase && i & 1 == 1 { con_signo(m[i]) } else { m[i] as i32 };
            if (valor(a) - valor(b)).abs() <= TOLERANCIA {
                continue;
            }
            if (i == 2 || i == 6) && distintos == 0 {
                if a[i].wrapping_add(a[i + 1]) == 0 {
                    sustituto[i / 4] = Some(b);
                } else if b[i].wrapping_add(b[i + 1]) == 0 {
                    sustituto[i / 4] = Some(a);
                } else {
                    distintos |= 1 << i;
                }
            } else {
                distintos |= 1 << i;
            }
        }
        if distintos == 0 {
            for (k, s) in sustituto.iter().enumerate() {
                if let Some(s) = s {
                    for j in k * 4..k * 4 + 2 {
                        resto[j] = s[j];
                    }
                    return false;
                }
            }
            return true;
        }
        let paso = if con_fase { 2 } else { 4 };
        for desde in (0..n).step_by(paso) {
            let mascara = ((1u32 << paso) - 1) << desde;
            if distintos & mascara == 0 {
                resto[desde..desde + paso].copy_from_slice(&a[desde..desde + paso]);
            }
        }
        false
    }

    /// Escribe la corrección elegida en la banda base.
    fn aplicar(&self, m: &Medida, camino_b: bool) {
        let base = if camino_b { 4 } else { 0 };
        let (x, y, rx_i, rx_q) = (m[base], m[base + 1], m[base + 2], m[base + 3]);
        if x == 0 {
            return;
        }
        let (tx, afe, rx, b27, b29) = if camino_b {
            (r::OFDM0_XB_TX_IQ_IMBALANCE, r::OFDM0_XD_TX_AFE, r::OFDM0_XB_RX_IQ_IMBALANCE, 1u32 << 27, 1u32 << 25)
        } else {
            (r::OFDM0_XA_TX_IQ_IMBALANCE, r::OFDM0_XC_TX_AFE, r::OFDM0_XA_RX_IQ_IMBALANCE, 1u32 << 31, 1u32 << 29)
        };
        let anterior = self.bus.leer32(tx) >> 22;
        let producto = (con_signo(x) as u32).wrapping_mul(anterior);
        m32(self.bus, tx, 0x3ff, (producto >> 8) & 0x3ff);
        m32(self.bus, r::OFDM0_ENERGY_CCA_THRES, b27, if (producto >> 7) & 1 != 0 { b27 } else { 0 });
        let producto = (con_signo(y) as u32).wrapping_mul(anterior);
        let c = (producto >> 8) & 0x3ff;
        m32(self.bus, afe, 0xf000_0000, ((c & 0x3c0) >> 6) << 28);
        m32(self.bus, tx, 0x003f_0000, (c & 0x3f) << 16);
        m32(self.bus, r::OFDM0_ENERGY_CCA_THRES, b29, if (producto >> 7) & 1 != 0 { b29 } else { 0 });
        // Sin medida de recepción solo se corrige el envío.
        if rx_i == 0 {
            return;
        }
        m32(self.bus, rx, 0x3ff, rx_i & 0x3ff);
        m32(self.bus, rx, 0xfc00, (rx_q << 10) & 0xfc00);
        let alto = (rx_q >> 6) & 0xf;
        if camino_b {
            m32(self.bus, r::OFDM0_AGC_RSSI_TABLE, 0xf000, alto << 12);
        } else {
            m32(self.bus, r::OFDM0_RX_IQ_EXT_ANTA, 0xf000_0000, alto << 28);
        }
    }

    /// Repite las pasadas hasta que dos coincidan. Devuelve la medida elegida.
    fn medir(&mut self) -> Option<Medida> {
        let mut m = [[0u32; 8]; 3];
        let mut resto = [0u32; 8];
        if self.v.chip == Chip::R8188E {
            for i in [0, 2, 4, 6] {
                resto[i] = 0x100;
            }
        }
        for t in 0..3 {
            self.pasada(t, &mut m[t]);
            if t == 1 && self.coinciden(&m[0], &m[1], &mut resto) {
                return Some(m[0]);
            }
        }
        if self.coinciden(&m[0], &m[2], &mut resto) {
            return Some(m[0]);
        }
        if self.coinciden(&m[1], &m[2], &mut resto) {
            return Some(m[1]);
        }
        resto.iter().any(|&v| v != 0).then_some(resto)
    }
}

/// Calibra I/Q. Devuelve si hubo una medida estable que aplicar.
pub(crate) fn calibrar_iq(bus: &dyn Bus, v: &Variante, h2c: &mut H2c) -> Result<bool, Fallo> {
    let bt = v.chip == Chip::R8723B;
    if bt {
        // Se avisa al Bluetooth de que la antena estará ocupada.
        h2c.enviar(bus, &[r::H2C_8723B_BT_WLAN_CALIBRATION as u8, 1])?;
    }
    let mut c = Calibracion {
        bus,
        v,
        adda: [0; 16],
        mac: [0; 4],
        bb: [0; 9],
        ganancia_a: 0,
        ganancia_b: 0,
        conmutador_bb: 0,
        conmutador_rf: 0,
        pi: false,
    };
    let control_bt = if bt { bus.leer32(r::BT_CONTROL_8723BU) } else { 0 };
    let conmutadores = (v.chip == Chip::R8188F)
        .then(|| (bus.leer32(r::S0S1_PATH_SWITCH), rf::leer(bus, Camino::A, r::RF6052_REG_S0S1 as u8)));
    let elegida = c.medir();
    if let Some(m) = &elegida {
        c.aplicar(m, false);
        if v.tx > 1 {
            c.aplicar(m, true);
        }
    }
    if let Some((bb, radio)) = conmutadores {
        bus.escribir32(r::S0S1_PATH_SWITCH, bb);
        c.radio(Camino::A, &[(r::RF6052_REG_S0S1, radio)]);
    }
    if bt {
        bus.escribir32(r::BT_CONTROL_8723BU, control_bt);
        c.radio_poner(Camino::A, r::RF6052_REG_WE_LUT, 0x80000);
        c.radio(
            Camino::A,
            &[(r::RF6052_REG_RCK_OS, 0x18000), (r::RF6052_REG_TXPA_G1, 0x0001f), (r::RF6052_REG_TXPA_G2, 0xe6177)],
        );
        c.radio_poner(Camino::A, r::RF6052_REG_UNKNOWN_ED, 0x20);
        c.radio(Camino::A, &[(r::RF6052_REG_UNKNOWN_43, 0x300bd)]);
        h2c.enviar(bus, &[r::H2C_8723B_BT_WLAN_CALIBRATION as u8, 0])?;
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("calibrar I/Q")),
        None => Ok(elegida.is_some()),
    }
}

/// Calibra el oscilador de la radio.
pub(crate) fn calibrar_lc(bus: &dyn Bus, v: &Variante) {
    let lstf = bus.leer32(r::OFDM1_LSTF);
    let continua = lstf & r::OFDM_LSTF_MASK != 0;
    let modo = r::RF6052_REG_MODE_AG as u8;
    let ac = r::RF6052_REG_AC as u8;
    let mut guardado = (0, 0);
    if continua {
        bus.escribir32(r::OFDM1_LSTF, lstf & !r::OFDM_LSTF_MASK);
    } else {
        bus.escribir8(r::TXPAUSE, 0xff);
    }
    if v.chip == Chip::R8188F {
        let actual = rf::leer(bus, Camino::A, modo);
        rf::escribir(bus, v.chip, Camino::A, modo, actual | 0x08000);
        for _ in 0..100 {
            if rf::leer(bus, Camino::A, modo) & 0x08000 == 0 {
                break;
            }
            pausa_ms(10);
        }
    } else {
        if continua {
            guardado.0 = rf::leer(bus, Camino::A, ac);
            rf::escribir(bus, v.chip, Camino::A, ac, (guardado.0 & 0x8ffff) | 0x10000);
            if v.tx > 1 {
                guardado.1 = rf::leer(bus, Camino::B, ac);
                rf::escribir(bus, v.chip, Camino::B, ac, (guardado.1 & 0x8ffff) | 0x10000);
            }
        }
        let s0s1 = r::RF6052_REG_S0S1 as u8;
        if v.chip == Chip::R8723B {
            rf::escribir(bus, v.chip, Camino::A, s0s1, 0xdfbe0);
        }
        let actual = rf::leer(bus, Camino::A, modo);
        rf::escribir(bus, v.chip, Camino::A, modo, actual | 0x08000);
        pausa_ms(100);
        if v.chip == Chip::R8723B {
            rf::escribir(bus, v.chip, Camino::A, s0s1, 0xdffe0);
        }
    }
    if continua {
        bus.escribir32(r::OFDM1_LSTF, lstf);
        if v.chip != Chip::R8188F {
            rf::escribir(bus, v.chip, Camino::A, ac, guardado.0);
            if v.tx > 1 {
                rf::escribir(bus, v.chip, Camino::B, ac, guardado.1);
            }
        }
    } else {
        bus.escribir8(r::TXPAUSE, 0);
    }
}
