//! El anfitrión DesignWare I²C (`DW_apb_i2c`) como maestro: tiempos, FIFO,
//! transferencias de varios tramos, abortos y recuperación del bus.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_buses::espera::{Plazo, Senal};
use controlador::buses::i2c::Tramo;
use controlador::espera::{self, pausa_us};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

const CON: usize = 0x00;
const TAR: usize = 0x04;
const DATA_CMD: usize = 0x10;
const SS_HCNT: usize = 0x14;
const SS_LCNT: usize = 0x18;
const FS_HCNT: usize = 0x1c;
const FS_LCNT: usize = 0x20;
const HS_HCNT: usize = 0x24;
const HS_LCNT: usize = 0x28;
const INTR_STAT: usize = 0x2c;
const INTR_MASK: usize = 0x30;
const RAW_INTR_STAT: usize = 0x34;
const RX_TL: usize = 0x38;
const TX_TL: usize = 0x3c;
const CLR_INTR: usize = 0x40;
const CLR_TX_ABRT: usize = 0x54;
const CLR_STOP_DET: usize = 0x60;
const ENABLE: usize = 0x6c;
const STATUS: usize = 0x70;
const TXFLR: usize = 0x74;
const RXFLR: usize = 0x78;
const SDA_HOLD: usize = 0x7c;
const TX_ABRT_SOURCE: usize = 0x80;
const ENABLE_STATUS: usize = 0x9c;
const COMP_PARAM_1: usize = 0xf4;
const COMP_VERSION: usize = 0xf8;
const COMP_TYPE: usize = 0xfc;
/// Bytes de registros que hacen falta.
pub const LARGO: usize = 0x100;
const TIPO_DESIGNWARE: u32 = 0x4457_0140;
/// Desde la 1.11a existe `IC_SDA_HOLD`.
const VERSION_CON_SDA_HOLD: u32 = 0x3131_312a;

const CON_MAESTRO: u32 = 1;
const CON_ESTANDAR: u32 = 1 << 1;
const CON_RAPIDO: u32 = 2 << 1;
const CON_ALTO: u32 = 3 << 1;
const CON_10_BITS: u32 = 1 << 4;
const CON_REINICIO: u32 = 1 << 5;
const CON_SIN_ESCLAVO: u32 = 1 << 6;
const CON_LIMPIAR_BUS: u32 = 1 << 11;
const TAR_10_BITS: u32 = 1 << 12;
const CMD_LEER: u32 = 1 << 8;
const CMD_PARADA: u32 = 1 << 9;
const CMD_REINICIO: u32 = 1 << 10;
const IRQ_RX_LLENA: u32 = 1 << 2;
const IRQ_TX_VACIA: u32 = 1 << 4;
const IRQ_ABORTO: u32 = 1 << 6;
const IRQ_PARADA: u32 = 1 << 9;
const HABILITADO: u32 = 1;
const ABORTAR: u32 = 1 << 1;
const DESATASCAR: u32 = 1 << 3;
const ACTIVO: u32 = 1;
const SDA_ATASCADA: u32 = 1 << 11;

const ABORTOS: [&str; 17] = [
    "nadie contestó a la dirección de 7 bits",
    "nadie contestó al primer byte de la dirección de 10 bits",
    "nadie contestó al segundo byte de la dirección de 10 bits",
    "el aparato no aceptó un byte",
    "nadie contestó a la llamada general",
    "lectura de una llamada general",
    "código de alta velocidad contestado",
    "START byte contestado",
    "alta velocidad sin reinicio",
    "START byte sin reinicio",
    "lectura de 10 bits sin reinicio",
    "maestro apagado",
    "se perdió el arbitraje",
    "vaciado de la FIFO de esclavo",
    "arbitraje perdido como esclavo",
    "lectura con datos pendientes de esclavo",
    "aborto pedido por el software",
];
const SIN_RESPUESTA: u32 = 0x1f;
const ARBITRAJE: u32 = 1 << 12;

/// Lo que la placa fija: reloj de entrada y tiempos de las líneas.
#[derive(Clone, Copy)]
pub struct Perfil {
    pub reloj_khz: u32,
    /// Sujeción de SDA; 0 deja la del firmware.
    pub sda_ns: u32,
    pub caida_sda_ns: u32,
    pub caida_scl_ns: u32,
}

/// Cuentas de SCL que da el ACPI (`SSCN`, `FMCN`, `FPCN`, `HSCN`): alto, bajo y
/// sujeción de SDA.
#[derive(Clone, Copy, Default)]
pub struct Tablas {
    pub estandar: Option<[u32; 3]>,
    pub rapido: Option<[u32; 3]>,
    pub rapido_mas: Option<[u32; 3]>,
    pub alto: Option<[u32; 3]>,
}

struct Cuentas {
    con: u32,
    alto: usize,
    bajo: usize,
    hcnt: u32,
    lcnt: u32,
    sda: u32,
}

pub struct Dw {
    regs: Registros,
    perfil: Perfil,
    tablas: Tablas,
    senal: Senal,
    tx_fondo: u32,
    rx_fondo: u32,
    version: u32,
    /// La sujeción de SDA que dejó el firmware.
    sda_firmware: u32,
    admite_alto: bool,
}

impl Dw {
    pub fn iniciar(regs: Registros, perfil: Perfil, tablas: Tablas, senal: Senal) -> Result<Dw, Fallo> {
        let tipo = regs.leer32(COMP_TYPE);
        if tipo != TIPO_DESIGNWARE {
            return Err(if tipo == u32::MAX {
                Fallo::ausente("el anfitrión I²C (¿sin energía?)")
            } else {
                Fallo::protocolo(format!("IC_COMP_TYPE = {:#010x}: no es un DesignWare I²C", tipo))
            });
        }
        let parametros = regs.leer32(COMP_PARAM_1);
        let version = regs.leer32(COMP_VERSION);
        let sda_firmware = if version >= VERSION_CON_SDA_HOLD { regs.leer32(SDA_HOLD) } else { 0 };
        let mut dw = Dw {
            regs,
            perfil,
            tablas,
            senal,
            tx_fondo: (parametros >> 16 & 0xff) + 1,
            rx_fondo: (parametros >> 8 & 0xff) + 1,
            version,
            sda_firmware,
            admite_alto: parametros >> 2 & 3 == 3,
        };
        if dw.tx_fondo < 2 || dw.rx_fondo < 2 {
            return Err(Fallo::protocolo(format!("IC_COMP_PARAM_1 = {:#010x}: FIFO imposibles", parametros)));
        }
        dw.apagar()?;
        dw.regs.escribir32(INTR_MASK, 0);
        dw.tx_fondo = dw.tx_fondo.min(256);
        dw.rx_fondo = dw.rx_fondo.min(256);
        Ok(dw)
    }

    pub fn describir(&self) -> String {
        format!(
            "DesignWare I²C versión {:#010x}, reloj {} kHz, FIFO {}/{}, alta velocidad {}, {}",
            self.version,
            self.perfil.reloj_khz,
            self.tx_fondo,
            self.rx_fondo,
            if self.admite_alto { "sí" } else { "no" },
            if self.senal.hay_interrupcion() { "con interrupción" } else { "por sondeo" }
        )
    }

    pub fn velocidad_maxima(&self) -> u32 {
        if self.admite_alto { 3_400_000 } else { 1_000_000 }
    }

    /// Deja el bloque quieto, abortando antes si quedó reteniendo el bus.
    pub fn apagar(&mut self) -> Result<(), Fallo> {
        let habilitado = self.regs.leer32(ENABLE);
        // MST_HOLD_TX_FIFO_EMPTY: el maestro espera datos con SCL baja.
        if self.regs.leer32(STATUS) & (1 << 7) != 0 {
            self.regs.escribir32(ENABLE, habilitado | HABILITADO);
            pausa_us(100);
            self.regs.escribir32(ENABLE, habilitado | HABILITADO | ABORTAR);
            let _ = espera::hasta(1000, || self.regs.leer32(ENABLE) & ABORTAR == 0);
        }
        self.regs.escribir32(ENABLE, 0);
        let apagado = espera::hasta(5000, || {
            if self.regs.leer32(ENABLE_STATUS) & 1 == 0 {
                return true;
            }
            self.regs.escribir32(ENABLE, 0);
            false
        });
        if !apagado {
            return Err(Fallo::plazo(&format!("apagar el anfitrión I²C (IC_STATUS = {:#x})", self.regs.leer32(STATUS))));
        }
        Ok(())
    }

    /// Ciclos del reloj de entrada en `ns`, redondeado.
    fn ciclos(&self, ns: u32) -> u32 {
        ((u64::from(self.perfil.reloj_khz) * u64::from(ns) + 500_000) / 1_000_000) as u32
    }

    /// Las cuentas para no pasar de `velocidad`.
    fn cuentas(&self, velocidad: u32) -> Cuentas {
        let caida_sda = if self.perfil.caida_sda_ns == 0 { 300 } else { self.perfil.caida_sda_ns };
        let caida_scl = if self.perfil.caida_scl_ns == 0 { 300 } else { self.perfil.caida_scl_ns };
        let alto_velocidad = velocidad > 1_000_000 && self.admite_alto;
        // (velocidad nominal, tHIGH, tLOW en ns, tabla del ACPI, CON, registros)
        let (nominal, t_alto, t_bajo, tabla, con, alto, bajo) = if alto_velocidad {
            (3_400_000, 60, 160, self.tablas.alto, CON_ALTO, HS_HCNT, HS_LCNT)
        } else if velocidad > 400_000 {
            (1_000_000, 260, 500, self.tablas.rapido_mas, CON_RAPIDO, FS_HCNT, FS_LCNT)
        } else if velocidad > 100_000 {
            (400_000, 600, 1300, self.tablas.rapido, CON_RAPIDO, FS_HCNT, FS_LCNT)
        } else {
            (100_000, 4000, 4700, self.tablas.estandar, CON_ESTANDAR, SS_HCNT, SS_LCNT)
        };
        let [mut hcnt, mut lcnt, sda] = tabla.unwrap_or([0; 3]);
        if hcnt == 0 || lcnt == 0 {
            // tHIGH + caída = HCNT + 3 ciclos; tLOW + caída = LCNT + 1.
            hcnt = self.ciclos(t_alto + caida_sda).saturating_sub(3);
            lcnt = self.ciclos(t_bajo + caida_scl).saturating_sub(1);
        }
        // Más lento que el modo: se estira el nivel bajo.
        if velocidad >= 1000 && velocidad < nominal {
            let extra = (self.perfil.reloj_khz * 1000 / velocidad).saturating_sub(self.perfil.reloj_khz * 1000 / nominal);
            lcnt = lcnt.saturating_add(extra);
        }
        Cuentas { con, alto, bajo, hcnt: hcnt.clamp(6, 0xffff), lcnt: lcnt.clamp(8, 0xffff), sda }
    }

    /// Programa dirección, velocidad y FIFO con el bloque apagado, y lo enciende.
    fn preparar(&mut self, direccion: u16, diez_bits: bool, velocidad: u32) -> Result<(), Fallo> {
        self.apagar()?;
        let c = self.cuentas(velocidad);
        self.regs.escribir32(c.alto, c.hcnt);
        self.regs.escribir32(c.bajo, c.lcnt);
        if c.con == CON_ALTO {
            // El código maestro de alta velocidad va a velocidad rápida.
            let rapido = self.cuentas(400_000);
            self.regs.escribir32(FS_HCNT, rapido.hcnt);
            self.regs.escribir32(FS_LCNT, rapido.lcnt);
        }
        if self.version >= VERSION_CON_SDA_HOLD {
            let sda = if c.sda != 0 {
                c.sda
            } else if self.perfil.sda_ns != 0 {
                self.ciclos(self.perfil.sda_ns) | self.sda_firmware & 0x00ff_0000
            } else {
                self.sda_firmware
            };
            if sda != 0 {
                self.regs.escribir32(SDA_HOLD, sda);
            }
        }
        let mut con = CON_MAESTRO | CON_SIN_ESCLAVO | CON_REINICIO | CON_LIMPIAR_BUS | c.con;
        let mut tar = u32::from(direccion);
        if diez_bits {
            con |= CON_10_BITS;
            tar |= TAR_10_BITS;
        }
        self.regs.escribir32(CON, con);
        self.regs.escribir32(TAR, tar);
        self.regs.escribir32(TX_TL, self.tx_fondo / 2);
        self.regs.escribir32(RX_TL, 0);
        self.regs.escribir32(INTR_MASK, 0);
        self.regs.escribir32(ENABLE, HABILITADO);
        let _ = self.regs.leer32(CLR_INTR);
        Ok(())
    }

    fn causa_de_aborto(&self, fuente: u32) -> Fallo {
        let causas: Vec<&str> =
            ABORTOS.iter().enumerate().filter(|(n, _)| fuente & (1 << n) != 0).map(|(_, t)| *t).collect();
        let causa = if fuente & SIN_RESPUESTA != 0 {
            Causa::Rechazado
        } else if fuente & ARBITRAJE != 0 {
            Causa::Lleno
        } else {
            Causa::Protocolo
        };
        Fallo::nuevo(causa, format!("I²C abortado (IC_TX_ABRT_SOURCE = {:#010x}): {}", fuente, causas.join(", ")))
    }

    pub fn transferir(&mut self, direccion: u16, diez_bits: bool, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        let total: usize = tramos
            .iter()
            .map(|t| match t {
                Tramo::Escribir(d) => d.len(),
                Tramo::Leer(d) => d.len(),
            })
            .sum();
        let vacio = tramos.iter().any(|t| matches!(t, Tramo::Escribir([])) || matches!(t, Tramo::Leer(d) if d.is_empty()));
        if total == 0 || vacio {
            return Err(Fallo::nuevo(Causa::NoSoportado, "DesignWare I²C no hace tramos sin bytes"));
        }
        if direccion > if diez_bits { 0x3ff } else { 0x7f } {
            return Err(Fallo::nuevo(Causa::Argumento, format!("dirección I²C {:#x} imposible", direccion)));
        }
        let plazo = Plazo::ms(plazo_ms);
        if !espera::hasta(plazo.restante_us().min(25_000), || self.regs.leer32(STATUS) & ACTIVO == 0) {
            self.recuperar()?;
        }
        self.preparar(direccion, diez_bits, velocidad)?;
        let resultado = self.mover(tramos, total, &plazo);
        self.regs.escribir32(INTR_MASK, 0);
        let _ = self.regs.leer32(CLR_INTR);
        self.senal.confirmar();
        let apagado = self.apagar();
        resultado.and(apagado)
    }

    /// Llena la FIFO de órdenes, vacía la de recepción y espera la parada.
    fn mover(&mut self, tramos: &mut [Tramo<'_>], total: usize, plazo: &Plazo) -> Result<(), Fallo> {
        // Posición del que escribe órdenes y del que recoge lo leído.
        let (mut tramo, mut byte, mut enviados) = (0usize, 0usize, 0usize);
        let (mut r_tramo, mut r_byte, mut pendientes) = (0usize, 0usize, 0u32);
        loop {
            let crudo = self.regs.leer32(RAW_INTR_STAT);
            if crudo == u32::MAX {
                return Err(Fallo::ausente("el anfitrión I²C"));
            }
            if crudo & IRQ_ABORTO != 0 {
                let fuente = self.regs.leer32(TX_ABRT_SOURCE);
                let _ = self.regs.leer32(CLR_TX_ABRT);
                return Err(self.causa_de_aborto(fuente));
            }
            let mut llegados = self.regs.leer32(RXFLR).min(pendientes);
            while llegados > 0 {
                let valor = self.regs.leer32(DATA_CMD) as u8;
                llegados -= 1;
                pendientes -= 1;
                loop {
                    match tramos.get_mut(r_tramo) {
                        Some(Tramo::Leer(d)) if r_byte < d.len() => {
                            if let Some(destino) = d.get_mut(r_byte) {
                                *destino = valor;
                            }
                            r_byte += 1;
                            break;
                        }
                        Some(_) => {
                            r_tramo += 1;
                            r_byte = 0;
                        }
                        None => return Err(Fallo::protocolo("el anfitrión I²C entregó bytes de más")),
                    }
                }
            }
            let mut libres = self.tx_fondo.saturating_sub(self.regs.leer32(TXFLR));
            while libres > 0 && enviados < total {
                let Some(actual) = tramos.get(tramo) else { break };
                let (largo, leer, dato) = match actual {
                    Tramo::Escribir(d) => (d.len(), false, d.get(byte).copied().unwrap_or(0)),
                    Tramo::Leer(d) => (d.len(), true, 0),
                };
                if byte >= largo {
                    tramo += 1;
                    byte = 0;
                    continue;
                }
                if leer && pendientes >= self.rx_fondo {
                    break;
                }
                let mut orden = if leer { CMD_LEER } else { u32::from(dato) };
                if byte == 0 && tramo > 0 {
                    orden |= CMD_REINICIO;
                }
                if enviados + 1 == total {
                    orden |= CMD_PARADA;
                }
                self.regs.escribir32(DATA_CMD, orden);
                pendientes += u32::from(leer);
                byte += 1;
                enviados += 1;
                libres -= 1;
            }
            if enviados == total
                && pendientes == 0
                && self.regs.leer32(RAW_INTR_STAT) & IRQ_PARADA != 0
                && self.regs.leer32(RAW_INTR_STAT) & IRQ_ABORTO == 0
            {
                let _ = self.regs.leer32(CLR_STOP_DET);
                return Ok(());
            }
            if plazo.vencido() {
                return Err(Fallo::plazo(&format!(
                    "transferencia I²C: {} de {} órdenes, {} lecturas pendientes, IC_STATUS = {:#x}",
                    enviados,
                    total,
                    pendientes,
                    self.regs.leer32(STATUS)
                )));
            }
            let mut mascara = IRQ_ABORTO | IRQ_PARADA;
            if enviados < total {
                mascara |= IRQ_TX_VACIA;
            }
            if pendientes > 0 {
                self.regs.escribir32(RX_TL, pendientes.min(self.rx_fondo / 2).saturating_sub(1));
                mascara |= IRQ_RX_LLENA;
            }
            self.regs.escribir32(INTR_MASK, mascara);
            self.senal.esperar(plazo);
            let _ = self.regs.leer32(INTR_STAT);
            self.regs.escribir32(INTR_MASK, 0);
            self.senal.confirmar();
        }
    }

    /// Si un aparato quedó sujetando SDA, los nueve pulsos de reloj del bloque.
    pub fn recuperar(&mut self) -> Result<(), Fallo> {
        self.apagar()?;
        self.regs.escribir32(CON, CON_MAESTRO | CON_SIN_ESCLAVO | CON_REINICIO | CON_LIMPIAR_BUS | CON_ESTANDAR);
        self.regs.escribir32(ENABLE, HABILITADO);
        self.regs.escribir32(ENABLE, HABILITADO | DESATASCAR);
        let termino = espera::hasta(25_000, || self.regs.leer32(ENABLE) & DESATASCAR == 0);
        let estado = self.regs.leer32(STATUS);
        self.apagar()?;
        if !termino || estado & SDA_ATASCADA != 0 {
            return Err(Fallo::nuevo(Causa::Protocolo, format!("el bus sigue atascado (IC_STATUS = {:#x})", estado)));
        }
        Ok(())
    }
}
