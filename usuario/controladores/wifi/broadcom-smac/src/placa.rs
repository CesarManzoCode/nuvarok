//! La tarjeta vista desde el equipo: la ventana de 4 KiB del BAR 0 (que por
//! defecto mira al núcleo 802.11), el espacio de configuración (cristal y reloj)
//! y lo que hay que tocar de los demás núcleos para que el 802.11 funcione:
//! ChipCommon (relojes, patillas) y el puente PCI o PCIe (interrupciones).

use core::cell::Cell;

use biblioteca::Aparato;

use broadcom_bus::{Chip, Nucleo, Placa, nucleo};
use controlador::pci::capacidades::id;
use controlador::pci::{Capacidades, Registros};
use controlador::{Fallo, espera};

/// Registro de configuración que mueve la ventana.
const CFG_VENTANA: u32 = 0x80;
/// Vectores de interrupción de los puentes nuevos (PCIe o PCI revisión 6+).
const CFG_MASCARA_IRQ: u32 = 0x94;
const CFG_GPIO_ENTRADA: u32 = 0xB0;
const CFG_GPIO_SALIDA: u32 = 0xB4;
const CFG_GPIO_HABILITA: u32 = 0xB8;
const GPIO_CRISTAL: u32 = 0x40;
const GPIO_PLL: u32 = 0x80;

/// Donde la SPROM aparece en el BAR 0, fuera de la ventana.
pub const SPROM_EN_BAR: usize = 0x1000;

// Registros de estado de cada núcleo SB.
pub const SB_TPSFLAG: u32 = 0xF18;
const SB_INTVEC: u32 = 0xF94;
pub const SB_TMSLOW: u32 = 0xF98;
pub const SB_TMSHIGH: u32 = 0xF9C;
pub const SB_IMCFGLO: u32 = 0xFA8;

// Puentes.
pub const PCI: u16 = 0x804;
const SBTOPCI2: u32 = 0x108;
const SBTOPCI2_ADELANTAR: u32 = 0x04;
const SBTOPCI2_RAFAGA: u32 = 0x08;
const SBTOPCI2_LEER_VARIAS: u32 = 0x20;
const PCIE_DIRECCION: u32 = 0x130;
const PCIE_DATO: u32 = 0x134;

// ChipCommon.
const CC_CAPACIDAD_ENERGIA: u32 = 1 << 18;
const CC_CAPACIDAD_PMU: u32 = 1 << 28;
const CC_CHIPCONTROL: u32 = 0x028;
const PMU_CONTROL: u32 = 0x600;
const PMU_CAPACIDADES: u32 = 0x604;
const PMU_RECURSOS_MINIMOS: u32 = 0x618;
const PMU_RECURSOS_MAXIMOS: u32 = 0x61C;
const PMU_CHIPCTL_DIRECCION: u32 = 0x650;
const PMU_CHIPCTL_DATO: u32 = 0x654;
const PMU_SIN_ILP: u32 = 0x0000_0200;
const CC_GPIO_CONTROL: u32 = 0x06C;
const CC_PLL_ENCENDER: u32 = 0x0B0;
const CC_FREF_ELEGIR: u32 = 0x0B4;
const CC_RELOJ_LENTO: u32 = 0x0B8;
const CC_RELOJ_SISTEMA: u32 = 0x0C0;
const LENTO_FUENTE: u32 = 0x07;
const LENTO_FUENTE_CRISTAL: u32 = 0x01;
const LENTO_FORZAR: u32 = 0x800;
const LENTO_IGNORAR_PLL: u32 = 0x1000;
const LENTO_CRISTAL_SOLO: u32 = 0x2000;

pub struct Tarjeta {
    pub aparato: Aparato,
    /// Todo el BAR 0: la ventana en 0 y la SPROM en `SPROM_EN_BAR`.
    pub regs: Registros,
    base: Cell<u32>,
    /// La del núcleo 802.11, donde la ventana vuelve siempre.
    casa: Cell<u32>,
    pub pcie: bool,
    /// Bus AI: no hay patillas de cristal en la configuración.
    ai: Cell<bool>,
}

impl Placa for Tarjeta {
    fn leer32(&self, direccion: u32) -> Result<u32, Fallo> {
        self.mover(direccion & !0xFFF)?;
        Ok(self.regs.leer32((direccion & 0xFFC) as usize))
    }

    fn escribir32(&self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        self.mover(direccion & !0xFFF)?;
        self.regs.escribir32((direccion & 0xFFC) as usize, valor);
        Ok(())
    }

    fn activar(&self, _vector: u32) -> Result<(), Fallo> {
        Ok(())
    }
}

impl Tarjeta {
    pub fn nueva(aparato: Aparato) -> Result<Tarjeta, Fallo> {
        let capacidades = Capacidades::de(&aparato);
        // Una tarjeta dormida no contesta en su memoria.
        capacidades.despertar()?;
        let pcie = capacidades.buscar(id::PCIE)?.is_some();
        // Los últimos 4 KiB de un BAR de 8 KiB llevan la SPROM.
        let regs = Registros::bar(&aparato, 0, 0x2000)?;
        Ok(Tarjeta { aparato, regs, base: Cell::new(u32::MAX), casa: Cell::new(u32::MAX), pcie, ai: Cell::new(false) })
    }

    /// Se vio que el chip es de bus AI: en él esos registros de la
    /// configuración son otra cosa y no se tocan.
    pub fn es_ai(&self) {
        self.ai.set(true);
    }

    fn mover(&self, base: u32) -> Result<(), Fallo> {
        if self.base.get() == base {
            return Ok(());
        }
        self.aparato
            .config_escribir(CFG_VENTANA, 4, u64::from(base))
            .map_err(|e| Fallo::sistema("mover la ventana del BAR 0", e))?;
        // Que la escritura haya llegado antes del primer acceso por la ventana.
        let leida = self.configuracion(CFG_VENTANA)?;
        if leida != base {
            return Err(Fallo::protocolo(alloc::format!("la ventana del BAR 0 quedó en {leida:#x} y se pidió {base:#x}")));
        }
        self.base.set(base);
        Ok(())
    }

    /// La ventana queda en el núcleo 802.11: desde aquí `regs` son los suyos.
    pub fn poner_casa(&self, base: u32) -> Result<(), Fallo> {
        self.casa.set(base);
        self.mover(base)
    }

    pub fn volver(&self) -> Result<(), Fallo> {
        match self.casa.get() {
            u32::MAX => Ok(()),
            casa => self.mover(casa),
        }
    }

    /// Lee un registro de otro núcleo y deja la ventana donde estaba.
    pub fn de_nucleo(&self, n: Nucleo, d: u32) -> Result<u32, Fallo> {
        let leido = self.leer32(n.base.wrapping_add(d));
        self.volver()?;
        leido
    }

    pub fn a_nucleo(&self, n: Nucleo, d: u32, valor: u32) -> Result<(), Fallo> {
        let escrito = self.escribir32(n.base.wrapping_add(d), valor);
        self.volver()?;
        escrito
    }

    pub fn configuracion(&self, d: u32) -> Result<u32, Fallo> {
        let v = self.aparato.config_leer(d, 4).map_err(|e| Fallo::sistema("leer la configuración PCI", e))?;
        Ok(v as u32)
    }

    fn configurar(&self, d: u32, valor: u32) -> Result<(), Fallo> {
        self.aparato.config_escribir(d, 4, u64::from(valor)).map_err(|e| Fallo::sistema("escribir la configuración PCI", e))
    }

    /// Tras dormir, el puente perdió su ventana: se vuelve a poner.
    pub fn olvidar_ventana(&self) -> Result<(), Fallo> {
        self.base.set(u32::MAX);
        self.volver()
    }

    /// Enciende o apaga el cristal y el PLL de la tarjeta.
    pub fn cristal(&self, encender: bool) -> Result<(), Fallo> {
        if self.ai.get() {
            return Ok(());
        }
        let entrada = self.configuracion(CFG_GPIO_ENTRADA)?;
        let mut salida = self.configuracion(CFG_GPIO_SALIDA)?;
        let habilita = self.configuracion(CFG_GPIO_HABILITA)? | GPIO_CRISTAL | GPIO_PLL;
        if encender {
            if entrada & GPIO_CRISTAL == 0 {
                salida |= GPIO_CRISTAL | GPIO_PLL;
                self.configurar(CFG_GPIO_SALIDA, salida)?;
                self.configurar(CFG_GPIO_HABILITA, habilita)?;
                espera::pausa_ms(1);
                salida &= !GPIO_PLL;
                self.configurar(CFG_GPIO_SALIDA, salida)?;
                espera::pausa_ms(5);
            }
        } else {
            salida &= !GPIO_CRISTAL;
            salida |= GPIO_PLL;
            self.configurar(CFG_GPIO_SALIDA, salida)?;
            self.configurar(CFG_GPIO_HABILITA, habilita)?;
        }
        Ok(())
    }
}

/// Lo que ChipCommon necesita y da.
pub struct Comun {
    nucleo: Option<Nucleo>,
    capacidades: u32,
    /// Microsegundos que tarda el cristal en estar listo.
    pub retardo: u16,
}

impl Comun {
    /// Ajusta el reloj de reposo del chip y deja el reloj rápido.
    pub fn nuevo(t: &Tarjeta, chip: &Chip) -> Result<Comun, Fallo> {
        let mut c = Comun { nucleo: chip.nucleo(nucleo::COMUN), capacidades: chip.capacidades, retardo: 0 };
        let Some(cc) = c.nucleo else { return Ok(c) };
        if chip.id == 0x4321 {
            let valor = match chip.rev {
                0 => Some(0x3A4),
                1 => Some(0xA4),
                _ => None,
            };
            if let Some(v) = valor {
                t.a_nucleo(cc, CC_CHIPCONTROL, v)?;
            }
        }
        if c.capacidades & CC_CAPACIDAD_ENERGIA != 0 {
            if cc.rev >= 10 {
                let v = t.de_nucleo(cc, CC_RELOJ_SISTEMA)?;
                t.a_nucleo(cc, CC_RELOJ_SISTEMA, (v & 0xFFFF) | 0x0004_0000)?;
            } else {
                let maxima = c.frecuencia_lenta(t, cc, true)?;
                t.a_nucleo(cc, CC_PLL_ENCENDER, (maxima.saturating_mul(150).saturating_add(999_999)) / 1_000_000)?;
                t.a_nucleo(cc, CC_FREF_ELEGIR, (maxima.saturating_mul(15).saturating_add(999_999)) / 1_000_000)?;
            }
        }
        c.reloj(t, true)?;
        c.retardo = if !chip.sb {
            retardo_con_pmu(chip.id)
        } else if c.capacidades & CC_CAPACIDAD_PMU != 0 {
            match chip.id {
                0x4312 | 0x4322 | 0x4328 => 7000,
                _ => 15000,
            }
        } else if c.capacidades & CC_CAPACIDAD_ENERGIA != 0 {
            let minima = c.frecuencia_lenta(t, cc, false)?.max(1);
            let encender = t.de_nucleo(cc, CC_PLL_ENCENDER)?;
            let us = (u64::from(encender).saturating_add(2) * 1_000_000).div_ceil(u64::from(minima));
            u16::try_from(us).unwrap_or(u16::MAX)
        } else {
            0
        };
        Ok(c)
    }

    /// El extremo (máximo o mínimo) del reloj lento, en Hz.
    fn frecuencia_lenta(&self, t: &Tarjeta, cc: Nucleo, maxima: bool) -> Result<u32, Fallo> {
        #[derive(Clone, Copy, PartialEq)]
        enum Fuente {
            Oscilador,
            Cristal,
            Pci,
        }
        let fuente = if cc.rev < 6 {
            if t.configuracion(CFG_GPIO_SALIDA)? & 0x10 != 0 { Fuente::Pci } else { Fuente::Cristal }
        } else if cc.rev < 10 {
            match t.de_nucleo(cc, CC_RELOJ_LENTO)? & LENTO_FUENTE {
                0 => Fuente::Oscilador,
                2 => Fuente::Pci,
                _ => Fuente::Cristal,
            }
        } else {
            Fuente::Cristal
        };
        let divisor = if cc.rev < 6 {
            if fuente == Fuente::Pci { 64 } else { 32 }
        } else if cc.rev < 10 {
            if fuente == Fuente::Oscilador { 1 } else { ((t.de_nucleo(cc, CC_RELOJ_LENTO)? >> 16) + 1) * 4 }
        } else {
            ((t.de_nucleo(cc, CC_RELOJ_SISTEMA)? >> 16) + 1) * 4
        };
        let limite = match (fuente, maxima) {
            (Fuente::Oscilador, true) => 43_000,
            (Fuente::Oscilador, false) => 25_000,
            (Fuente::Cristal, true) => 20_200_000,
            (Fuente::Cristal, false) => 19_800_000,
            (Fuente::Pci, true) => 34_000_000,
            (Fuente::Pci, false) => 25_000_000,
        };
        Ok(limite / divisor.max(1))
    }

    /// Reloj rápido fijo (para arrancar) o que el chip lo baje cuando pueda.
    /// Solo lo gobiernan así las revisiones 6 a 9 sin PMU.
    pub fn reloj(&self, t: &Tarjeta, rapido: bool) -> Result<(), Fallo> {
        let Some(cc) = self.nucleo else { return Ok(()) };
        if self.capacidades & CC_CAPACIDAD_PMU != 0
            || self.capacidades & CC_CAPACIDAD_ENERGIA == 0
            || !(6..10).contains(&cc.rev)
        {
            return Ok(());
        }
        let mut v = t.de_nucleo(cc, CC_RELOJ_LENTO)?;
        if rapido {
            t.cristal(true)?;
            v &= !LENTO_FORZAR;
            v |= LENTO_IGNORAR_PLL;
            t.a_nucleo(cc, CC_RELOJ_LENTO, v)
        } else {
            v &= !(LENTO_FORZAR | LENTO_IGNORAR_PLL | LENTO_CRISTAL_SOLO);
            if v & LENTO_FUENTE != LENTO_FUENTE_CRISTAL {
                v |= LENTO_CRISTAL_SOLO;
            }
            t.a_nucleo(cc, CC_RELOJ_LENTO, v)
        }
    }
}

/// Deja el gestor de energía de un chip AI como necesita la Wi-Fi: recursos,
/// sin reloj lento en las esperas y los arreglos de cada chip.
pub fn iniciar_pmu(t: &Tarjeta, chip: &Chip) -> Result<(), Fallo> {
    // De las de plano de fondo antiguo, solo la BCM4312 lo necesita.
    if (chip.sb && chip.id != 0x4312) || chip.capacidades & CC_CAPACIDAD_PMU == 0 {
        return Ok(());
    }
    let Some(cc) = chip.nucleo(nucleo::COMUN) else { return Ok(()) };
    let rev = t.de_nucleo(cc, PMU_CAPACIDADES)? & 0xFF;
    let control = t.de_nucleo(cc, PMU_CONTROL)?;
    let control = if rev == 1 { control & !PMU_SIN_ILP } else { control | PMU_SIN_ILP };
    t.a_nucleo(cc, PMU_CONTROL, control)?;
    // Los registros de control del chip, por dirección y dato.
    let del_chip = |deja: u32, pone: u32| -> Result<(), Fallo> {
        t.a_nucleo(cc, PMU_CHIPCTL_DIRECCION, 0)?;
        t.de_nucleo(cc, PMU_CHIPCTL_DIRECCION)?;
        let v = t.de_nucleo(cc, PMU_CHIPCTL_DATO)?;
        t.a_nucleo(cc, PMU_CHIPCTL_DATO, (v & deja) | pone)
    };
    match chip.id {
        0x4312 => t.a_nucleo(cc, PMU_RECURSOS_MINIMOS, 0x0CBB)?,
        // BCM4331: sin las líneas del amplificador de fuera no transmite.
        0x4331 | 43431 => {
            let encapsulado = (t.de_nucleo(cc, 0)? >> 20) & 0xF;
            let mut v = t.de_nucleo(cc, CC_CHIPCONTROL)? | broadcom_bus::sprom::AMPLIFICADOR_4331;
            if encapsulado == 9 || encapsulado == 11 {
                v |= broadcom_bus::sprom::AMPLIFICADOR_4331_EN_PATILLAS;
            } else if chip.rev > 0 {
                v |= broadcom_bus::sprom::AMPLIFICADOR_4331_SEGUNDO;
            }
            t.a_nucleo(cc, CC_CHIPCONTROL, v)?;
        }
        0x4313 => {
            t.a_nucleo(cc, PMU_RECURSOS_MINIMOS, 0x200D)?;
            t.a_nucleo(cc, PMU_RECURSOS_MAXIMOS, 0xFFFF)?;
            espera::pausa_ms(2);
            del_chip(!0x7, 0x7)?;
        }
        // BCM43224 y 43421: más corriente en las patillas de los LED.
        43224 | 43421 => {
            if chip.rev == 0 {
                let v = t.de_nucleo(cc, CC_CHIPCONTROL)?;
                t.a_nucleo(cc, CC_CHIPCONTROL, v | 0x8000)?;
                del_chip(!0x00F0_00F0, 0x00F0_00F0)?;
            } else {
                del_chip(!0xF0, 0xF0)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Los microsegundos que tarda el reloj rápido, que la MAC necesita saber.
pub fn retardo_con_pmu(chip: u32) -> u16 {
    match chip {
        43224 | 43225 | 0x4313 | 0x4331 | 43431 => 3700,
        _ => 15_000,
    }
}

/// Las patillas generales: en ChipCommon o, sin él, en el puente PCI.
pub fn patillas(t: &Tarjeta, chip: &Chip, mascara: u32, valor: u32) -> Result<(), Fallo> {
    let Some(n) = chip.nucleo(nucleo::COMUN).or_else(|| chip.nucleo(PCI)) else { return Ok(()) };
    let v = t.de_nucleo(n, CC_GPIO_CONTROL)?;
    t.a_nucleo(n, CC_GPIO_CONTROL, (v & !mascara) | valor)
}

/// Deja pasar las interrupciones del núcleo 802.11 por el puente y le aplica
/// sus arreglos.
pub fn enrutar_interrupciones(t: &Tarjeta, chip: &Chip, radio: Nucleo) -> Result<(), Fallo> {
    let puente = chip.nucleo(nucleo::PCIE).or_else(|| chip.nucleo(PCI)).or_else(|| chip.nucleo(nucleo::PCIE2));
    let Some(puente) = puente else { return Ok(()) };
    let indice = chip.nucleos().iter().position(|n| n.base == radio.base).unwrap_or(0);
    let es_pcie = puente.id != PCI;
    if es_pcie || puente.rev >= 6 || !chip.sb {
        let v = t.configuracion(CFG_MASCARA_IRQ)?;
        let bit = 1u32.checked_shl(8 + indice as u32).unwrap_or(0);
        t.configurar(CFG_MASCARA_IRQ, v | bit)?;
    } else {
        let bandera = t.de_nucleo(radio, SB_TPSFLAG)? & 0x3F;
        let v = t.de_nucleo(puente, SB_INTVEC)?;
        t.a_nucleo(puente, SB_INTVEC, v | 1u32.checked_shl(bandera).unwrap_or(0))?;
    }
    if !chip.sb {
        return Ok(());
    }
    if !es_pcie {
        let mut v = t.de_nucleo(puente, SBTOPCI2)? | SBTOPCI2_ADELANTAR | SBTOPCI2_RAFAGA;
        if puente.rev >= 11 {
            v |= SBTOPCI2_LEER_VARIAS;
        }
        t.a_nucleo(puente, SBTOPCI2, v)?;
        if puente.rev < 5 {
            let v = (t.de_nucleo(puente, SB_IMCFGLO)? & !0x77) | 0x02 | (3 << 4);
            t.a_nucleo(puente, SB_IMCFGLO, v)?;
        }
    } else if puente.rev <= 1 {
        // Arreglos de las tramas TLP y DLLP de los primeros puentes PCIe.
        let indirecto = |d: u32, poner: u32| -> Result<(), Fallo> {
            t.a_nucleo(puente, PCIE_DIRECCION, d)?;
            let v = t.de_nucleo(puente, PCIE_DATO)?;
            t.a_nucleo(puente, PCIE_DIRECCION, d)?;
            t.a_nucleo(puente, PCIE_DATO, v | poner)
        };
        indirecto(0x04, 0x08)?;
        if puente.rev == 1 {
            indirecto(0x100, 0x40)?;
        }
    }
    Ok(())
}
