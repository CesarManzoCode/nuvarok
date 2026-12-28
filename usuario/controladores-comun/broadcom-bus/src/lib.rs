//! Lo común de los chips de Broadcom: el plano de fondo por dentro. Reconoce el
//! chip, recorre sus núcleos, los apaga y reinicia, mide su memoria y deja
//! listo el procesador para recibir firmware. El mismo código sirve por PCIe y
//! por SDIO; lo que cambia es `Placa`.

#![no_std]

extern crate alloc;

pub mod nvram;
pub mod sprom;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::espera;

/// El plano de fondo del chip visto desde el equipo: palabras de 32 bits en
/// direcciones de 32 bits.
pub trait Placa {
    fn leer32(&self, direccion: u32) -> Result<u32, Fallo>;
    fn escribir32(&self, direccion: u32, valor: u32) -> Result<(), Fallo>;
    /// Lo que el bus hace antes de soltar el procesador: dejar el vector de
    /// arranque donde el chip lo busca. Un vector 0 no se escribe.
    fn activar(&self, vector: u32) -> Result<(), Fallo>;
}

/// Dirección del núcleo común (ChipCommon), donde empieza la enumeración.
pub const COMUN: u32 = 0x1800_0000;

/// Identificadores de núcleo.
pub mod nucleo {
    pub const COMUN: u16 = 0x800;
    pub const MEMORIA: u16 = 0x80E;
    pub const RADIO: u16 = 0x812;
    pub const PCIE: u16 = 0x820;
    pub const PMU: u16 = 0x827;
    pub const SDIO: u16 = 0x829;
    pub const ARM_CM3: u16 = 0x82A;
    pub const PCIE2: u16 = 0x83C;
    pub const ARM_CR4: u16 = 0x83E;
    pub const GCI: u16 = 0x840;
    pub const ARM_CA7: u16 = 0x847;
    pub const MEMORIA_SISTEMA: u16 = 0x849;
}

/// Registros de ChipCommon que usan los buses.
pub mod comun {
    pub const IDENTIDAD: u32 = 0x000;
    pub const CAPACIDADES: u32 = 0x004;
    pub const ESTADO_OTP: u32 = 0x010;
    pub const CHIPCONTROL_DIR: u32 = 0x028;
    pub const PERRO: u32 = 0x080;
    pub const CAPACIDADES_EXT: u32 = 0x0AC;
    pub const ENUMERACION: u32 = 0x0FC;
    pub const SROM_CONTROL: u32 = 0x190;
    pub const PMU_CONTROL: u32 = 0x600;
    pub const PMU_CAPACIDADES: u32 = 0x604;
    pub const SPROM: u32 = 0x800;
}

// Envoltura AI de cada núcleo.
const IOCTL: u32 = 0x408;
const IOCTL_RELOJ: u32 = 0x0001;
const IOCTL_FORZAR: u32 = 0x0002;
const IOST: u32 = 0x500;
const RESET: u32 = 0x800;
const EN_RESET: u32 = 0x0001;

// Bits propios del núcleo en IOCTL.
const ARM_PARADO: u32 = 0x0020;
const RADIO_FASE: u32 = 0x0004;
const RADIO_RESET: u32 = 0x0008;

// Núcleos SB: el BCM4329 y las tarjetas antiguas con la radio en el equipo.
const SB_IMSTATE: u32 = 0xF90;
const SB_TMSLOW: u32 = 0xF98;
const SB_TMSHIGH: u32 = 0xF9C;
const SB_IDLOW: u32 = 0xFF8;
const SB_IDHIGH: u32 = 0xFFC;
const TMSLOW_RESET: u32 = 0x0000_0001;
const TMSLOW_RECHAZA: u32 = 0x0000_0002;
const TMSLOW_RELOJ: u32 = 0x0001_0000;
const TMSLOW_FORZAR: u32 = 0x0002_0000;
const TMSHIGH_SERR: u32 = 0x0000_0001;
const TMSHIGH_OCUPADO: u32 = 0x0000_0004;
const IMSTATE_ERRORES: u32 = 0x0006_0000;
const IMSTATE_OCUPADO: u32 = 0x0180_0000;
const IMSTATE_RECHAZA: u32 = 0x0200_0000;
const IDLOW_INICIADOR: u32 = 0x0000_0080;

/// Un núcleo del chip.
#[derive(Clone, Copy, Debug)]
pub struct Nucleo {
    pub id: u16,
    pub rev: u8,
    pub base: u32,
    envoltura: u32,
}

/// Lo que dice el chip de sí mismo y lo que hay dentro.
pub struct Chip {
    pub id: u32,
    pub rev: u8,
    /// Cierto si el plano de fondo es el antiguo (SB).
    pub sb: bool,
    pub capacidades: u32,
    nucleos: Vec<Nucleo>,
    /// Dirección de la memoria donde se carga el firmware.
    pub rambase: u32,
    pub ramsize: u32,
    /// Parte de la memoria que se conserva dormido (SOCRAM).
    pub retenida: u32,
}

/// El nombre de un chip como lo escribe Broadcom: los numerados en decimal.
pub fn nombre_de_chip(id: u32) -> String {
    if id > 0xA000 || id < 0x4000 { format!("BCM{}", id) } else { format!("BCM{:x}", id) }
}

impl Chip {
    /// Lee la identidad y enumera los núcleos.
    pub fn reconocer(placa: &dyn Placa) -> Result<Chip, Fallo> {
        let identidad = placa.leer32(COMUN + comun::IDENTIDAD)?;
        if identidad == 0xFFFF_FFFF || identidad == 0 {
            return Err(Fallo::ausente(&format!("el chip no contesta: identidad {identidad:#010x}")));
        }
        let mut chip = Chip {
            id: identidad & 0xFFFF,
            rev: ((identidad >> 16) & 0xF) as u8,
            sb: identidad >> 28 == 0,
            capacidades: placa.leer32(COMUN + comun::CAPACIDADES)?,
            nucleos: Vec::new(),
            rambase: 0,
            ramsize: 0,
            retenida: 0,
        };
        if chip.sb {
            if chip.id == 0x4329 {
                chip.fijos_4329(placa)?;
            } else {
                chip.recorrer_sb(placa, identidad)?;
            }
        } else {
            let tabla = placa.leer32(COMUN + comun::ENUMERACION)?;
            chip.enumerar(placa, tabla)?;
        }
        if chip.nucleo(nucleo::COMUN).is_none() {
            return Err(Fallo::protocolo(format!("{}: la enumeración no trae ChipCommon", chip.nombre())));
        }
        Ok(chip)
    }

    pub fn nombre(&self) -> String {
        nombre_de_chip(self.id)
    }

    pub fn nucleo(&self, id: u16) -> Option<Nucleo> {
        self.nucleos.iter().copied().find(|n| n.id == id)
    }

    pub fn nucleos(&self) -> &[Nucleo] {
        &self.nucleos
    }

    fn exigir_nucleo(&self, id: u16) -> Result<Nucleo, Fallo> {
        self.nucleo(id)
            .ok_or_else(|| Fallo::protocolo(format!("{}: no tiene el núcleo {:#x}", self.nombre(), id)))
    }

    /// El núcleo de la PMU: propio en los chips nuevos, ChipCommon en el resto.
    pub fn pmu(&self, placa: &dyn Placa) -> Result<Nucleo, Fallo> {
        let cc = self.exigir_nucleo(nucleo::COMUN)?;
        if cc.rev >= 35 && placa.leer32(cc.base + comun::CAPACIDADES_EXT)? & 0x40 != 0 {
            return self.exigir_nucleo(nucleo::PMU);
        }
        Ok(cc)
    }

    fn fijos_4329(&mut self, placa: &dyn Placa) -> Result<(), Fallo> {
        for (id, base) in [
            (nucleo::COMUN, COMUN),
            (nucleo::SDIO, 0x1801_1000),
            (nucleo::MEMORIA, 0x1800_3000),
            (nucleo::ARM_CM3, 0x1800_2000),
            (nucleo::RADIO, 0x1800_1000),
        ] {
            let alta = placa.leer32(base + SB_IDHIGH)?;
            let rev = ((alta & 0x7000) >> 8 | alta & 0xF) as u8;
            self.nucleos.push(Nucleo { id, rev, base, envoltura: 0 });
        }
        Ok(())
    }

    /// En el plano de fondo antiguo (SB) los núcleos van seguidos cada 4 KiB
    /// y cada uno dice quién es en su registro más alto.
    fn recorrer_sb(&mut self, placa: &dyn Placa, identidad: u32) -> Result<(), Fallo> {
        let nucleo_en = |i: u32| -> Result<Nucleo, Fallo> {
            let base = COMUN + i * 0x1000;
            let alta = placa.leer32(base + SB_IDHIGH)?;
            let id = ((alta & 0x8FF0) >> 4) as u16;
            let rev = ((alta & 0x7000) >> 8 | alta & 0xF) as u8;
            Ok(Nucleo { id, rev, base, envoltura: 0 })
        };
        let primero = nucleo_en(0)?;
        if primero.id != nucleo::COMUN {
            return Err(Fallo::no_soportado("un chip sin ChipCommon como primer núcleo"));
        }
        // Desde la revisión 4 ChipCommon dice cuántos hay; antes, por chip.
        let cuantos = match (primero.rev >= 4, (identidad >> 24) & 0xF, self.id) {
            (true, n, _) if n != 0 => n,
            (_, _, 0x4306) => 6,
            (_, _, 0x4301 | 0x4307) => 5,
            _ => return Err(Fallo::no_soportado(&format!("{}: no dice cuántos núcleos tiene", self.nombre()))),
        };
        for i in 0..cuantos {
            self.nucleos.push(nucleo_en(i)?);
        }
        Ok(())
    }

    /// Recorre la tabla de enumeración AI: por cada núcleo, su descripción y
    /// las direcciones de sus puertos y envolturas.
    fn enumerar(&mut self, placa: &dyn Placa, tabla: u32) -> Result<(), Fallo> {
        const VALIDA: u32 = 1;
        const COMPONENTE: u32 = 0x1;
        const FIN: u32 = 0xF;
        let mut lector = Tabla { placa, direccion: tabla, leidas: 0 };
        loop {
            let (valor, tipo) = lector.siguiente()?;
            if tipo == FIN {
                return Ok(());
            }
            if valor & VALIDA == 0 || tipo != COMPONENTE {
                continue;
            }
            let id = ((valor & 0x000F_FF00) >> 8) as u16;
            let (segunda, tipo) = lector.siguiente()?;
            if tipo != COMPONENTE {
                return Err(Fallo::protocolo(format!(
                    "enumeración: al núcleo {id:#x} le falta su segunda palabra ({segunda:#010x})"
                )));
            }
            let puertos = (segunda & 0x00F8_0000) >> 19;
            let maestros = (segunda & 0x0007_C000) >> 14;
            let rev = (segunda >> 24) as u8;
            if maestros + puertos == 0 && id != nucleo::PMU && id != nucleo::GCI {
                continue;
            }
            // Un núcleo sin direcciones que usar se salta: el bucle de fuera
            // ignora sus descriptores hasta el siguiente componente.
            if let Some((base, envoltura)) = lector.direcciones()? {
                if self.nucleos.len() < 32 {
                    self.nucleos.push(Nucleo { id, rev, base, envoltura });
                }
            }
        }
    }

    /// Si el núcleo está encendido y fuera de reset.
    pub fn activo(&self, placa: &dyn Placa, n: Nucleo) -> Result<bool, Fallo> {
        if self.sb {
            let estado = placa.leer32(n.base + SB_TMSLOW)?;
            let mira = TMSLOW_RESET | TMSLOW_RECHAZA | IMSTATE_RECHAZA | TMSLOW_RELOJ;
            return Ok(estado & mira == TMSLOW_RELOJ);
        }
        let ioctl = placa.leer32(n.envoltura + IOCTL)?;
        let reset = placa.leer32(n.envoltura + RESET)?;
        Ok(ioctl & (IOCTL_FORZAR | IOCTL_RELOJ) == IOCTL_RELOJ && reset & EN_RESET == 0)
    }

    /// Los bits propios del núcleo (IOCTL: reloj, forzar y los que cada uno
    /// define). En el plano de fondo antiguo son la mitad alta de TMSLOW.
    pub fn marcas(&self, placa: &dyn Placa, n: Nucleo) -> Result<u32, Fallo> {
        if self.sb {
            return Ok(placa.leer32(n.base + SB_TMSLOW)? >> 16);
        }
        placa.leer32(n.envoltura + IOCTL)
    }

    /// Escribe los bits propios sin reiniciar el núcleo.
    pub fn poner_marcas(&self, placa: &dyn Placa, n: Nucleo, marcas: u32) -> Result<(), Fallo> {
        let d = if self.sb {
            let v = placa.leer32(n.base + SB_TMSLOW)? & 0xFFFF;
            placa.escribir32(n.base + SB_TMSLOW, v | marcas << 16)?;
            n.base + SB_TMSLOW
        } else {
            placa.escribir32(n.envoltura + IOCTL, marcas)?;
            n.envoltura + IOCTL
        };
        placa.leer32(d)?;
        Ok(())
    }

    /// Lo que el núcleo dice de sí (IOST; en el plano antiguo, la mitad alta
    /// de TMSHIGH).
    pub fn estado(&self, placa: &dyn Placa, n: Nucleo) -> Result<u32, Fallo> {
        if self.sb {
            return Ok(placa.leer32(n.base + SB_TMSHIGH)? >> 16);
        }
        placa.leer32(n.envoltura + IOST)
    }

    /// Deja el núcleo en reset con los bits `en_reset` de su IOCTL.
    pub fn apagar(&self, placa: &dyn Placa, n: Nucleo, antes: u32, en_reset: u32) -> Result<(), Fallo> {
        if self.sb {
            return apagar_sb(placa, n);
        }
        if placa.leer32(n.envoltura + RESET)? & EN_RESET == 0 {
            placa.escribir32(n.envoltura + IOCTL, antes | IOCTL_FORZAR | IOCTL_RELOJ)?;
            placa.leer32(n.envoltura + IOCTL)?;
            placa.escribir32(n.envoltura + RESET, EN_RESET)?;
            espera::pausa_us(20);
            if !espera::hasta(300, || placa.leer32(n.envoltura + RESET).is_ok_and(|v| v == EN_RESET)) {
                return Err(Fallo::plazo(&format!("el núcleo {:#x} no entra en reset", n.id)));
            }
        }
        placa.escribir32(n.envoltura + IOCTL, en_reset | IOCTL_FORZAR | IOCTL_RELOJ)?;
        placa.leer32(n.envoltura + IOCTL)?;
        Ok(())
    }

    /// Reinicia el núcleo y lo deja corriendo con los bits `despues`.
    pub fn reiniciar(&self, placa: &dyn Placa, n: Nucleo, antes: u32, en_reset: u32, despues: u32) -> Result<(), Fallo> {
        if self.sb {
            apagar_sb(placa, n)?;
            return encender_sb(placa, n);
        }
        // Los chips con dos radios los reinician juntos.
        let hermano = if n.id == nucleo::RADIO {
            self.nucleos.iter().copied().filter(|o| o.id == nucleo::RADIO).nth(1)
        } else {
            None
        };
        let todos = [Some(n), hermano];
        for uno in todos.iter().flatten() {
            self.apagar(placa, *uno, antes, en_reset)?;
        }
        for uno in todos.iter().flatten() {
            let mut veces = 0;
            while placa.leer32(uno.envoltura + RESET)? & EN_RESET != 0 {
                if veces > 50 {
                    return Err(Fallo::plazo(&format!("el núcleo {:#x} no sale de reset", uno.id)));
                }
                placa.escribir32(uno.envoltura + RESET, 0)?;
                veces += 1;
                espera::pausa_us(50);
            }
        }
        for uno in todos.iter().flatten() {
            placa.escribir32(uno.envoltura + IOCTL, despues | IOCTL_RELOJ)?;
            placa.leer32(uno.envoltura + IOCTL)?;
        }
        Ok(())
    }

    /// El procesador que ejecuta el firmware.
    fn procesador(&self) -> Result<Nucleo, Fallo> {
        self.nucleo(nucleo::ARM_CR4)
            .or_else(|| self.nucleo(nucleo::ARM_CA7))
            .or_else(|| self.nucleo(nucleo::ARM_CM3))
            .ok_or_else(|| Fallo::protocolo(format!("{}: no tiene procesador ARM conocido", self.nombre())))
    }

    /// Para el procesador y la radio para poder escribir la memoria.
    pub fn preparar_carga(&self, placa: &dyn Placa) -> Result<(), Fallo> {
        let arm = self.procesador()?;
        let radio = self.exigir_nucleo(nucleo::RADIO)?;
        if arm.id == nucleo::ARM_CM3 {
            self.apagar(placa, arm, 0, 0)?;
            self.reiniciar(placa, radio, RADIO_RESET | RADIO_FASE, RADIO_FASE, RADIO_FASE)?;
            let memoria = self.exigir_nucleo(nucleo::MEMORIA)?;
            self.reiniciar(placa, memoria, 0, 0, 0)?;
            if self.id == 43430 || self.id == 43439 {
                // El banco 3 no se protege contra escritura.
                placa.escribir32(memoria.base + 0x10, 3)?;
                placa.escribir32(memoria.base + 0x44, 0)?;
            }
            return Ok(());
        }
        let parado = placa.leer32(arm.envoltura + IOCTL)? & ARM_PARADO;
        self.reiniciar(placa, arm, parado, ARM_PARADO, ARM_PARADO)?;
        self.apagar(placa, radio, RADIO_RESET | RADIO_FASE, RADIO_FASE)
    }

    /// Con el firmware ya en memoria, suelta el procesador.
    pub fn arrancar(&self, placa: &dyn Placa, vector: u32) -> Result<(), Fallo> {
        let arm = self.procesador()?;
        if arm.id == nucleo::ARM_CM3 {
            let memoria = self.exigir_nucleo(nucleo::MEMORIA)?;
            if !self.activo(placa, memoria)? {
                return Err(Fallo::protocolo("la memoria del chip quedó apagada antes de arrancar"));
            }
            placa.activar(0)?;
            return self.reiniciar(placa, arm, 0, 0, 0);
        }
        placa.activar(vector)?;
        self.reiniciar(placa, arm, ARM_PARADO, 0, 0)
    }

    /// Mide la memoria del chip. Se llama con el procesador parado.
    pub fn medir_ram(&mut self, placa: &dyn Placa) -> Result<(), Fallo> {
        let arm = self.nucleo(nucleo::ARM_CR4);
        let sistema = self.nucleo(nucleo::MEMORIA_SISTEMA);
        if let Some(arm) = arm {
            self.ramsize = tamano_tcm(placa, arm)?;
        } else if let Some(sistema) = sistema {
            self.ramsize = self.tamano_sistema(placa, sistema)?;
        } else {
            let memoria = self.exigir_nucleo(nucleo::MEMORIA)?;
            self.tamano_socram(placa, memoria)?;
        }
        if arm.is_some() || sistema.is_some() {
            self.rambase = self.base_tcm().ok_or_else(|| {
                Fallo::no_soportado(&format!("{}: no se conoce dónde empieza su memoria", self.nombre()))
            })?;
        }
        if self.ramsize == 0 || self.ramsize > 16 << 20 {
            return Err(Fallo::protocolo(format!(
                "{}: memoria medida imposible ({:#x} bytes)",
                self.nombre(),
                self.ramsize
            )));
        }
        Ok(())
    }

    fn base_tcm(&self) -> Option<u32> {
        Some(match self.id {
            0x4345 | 43454 => 0x19_8000,
            0x4335 | 0x4339 | 0x4350 | 0x4354 | 0x4356 | 43567 | 43569 | 43570 | 0x4358 | 43602 | 0x4371 => 0x18_0000,
            43465 | 43525 | 0x4365 | 0x4366 | 43664 | 43666 | 0x4388 => 0x20_0000,
            0x4355 | 0x4359 => {
                if self.rev < 9 {
                    0x18_0000
                } else {
                    0x16_0000
                }
            }
            0x4364 | 0x4373 => 0x16_0000,
            43751 | 43752 | 0x4377 => 0x17_0000,
            0x4378 => 0x35_2000,
            0x4387 => 0x74_0000,
            _ => return None,
        })
    }

    fn tamano_sistema(&self, placa: &dyn Placa, n: Nucleo) -> Result<u32, Fallo> {
        if !self.activo(placa, n)? {
            self.reiniciar(placa, n, 0, 0, 0)?;
        }
        let info = placa.leer32(n.base)?;
        let (rom, ram) = if n.rev >= 12 {
            ((info & 0xFF00_0000) >> 24, (info & 0x00FF_0000) >> 16)
        } else {
            ((info & 0x3E0) >> 5, info & 0x1F)
        };
        let mut total = 0u32;
        for banco in 0..ram {
            total = total.saturating_add(tamano_banco(placa, n, banco.saturating_add(rom))?.0);
        }
        Ok(total)
    }

    fn tamano_socram(&mut self, placa: &dyn Placa, n: Nucleo) -> Result<(), Fallo> {
        if !self.activo(placa, n)? {
            self.reiniciar(placa, n, 0, 0, 0)?;
        }
        let info = placa.leer32(n.base)?;
        let bancos = (info & 0xF0) >> 4;
        if n.rev <= 7 || n.rev == 12 {
            let banco = info & 0xF;
            let ultimo = (info & 0x00F0_0000) >> 20;
            let enteros = bancos.saturating_sub(u32::from(ultimo != 0));
            self.ramsize = enteros.saturating_mul(1 << (banco + 14));
            if ultimo != 0 {
                self.ramsize = self.ramsize.saturating_add(1 << (ultimo - 1 + 14));
            }
        } else {
            let mut cuantos = bancos;
            if n.rev >= 23 {
                cuantos += (info & 0x100) >> 8 << 4;
            }
            for banco in 0..cuantos {
                let (bytes, conserva) = tamano_banco(placa, n, banco)?;
                self.ramsize = self.ramsize.saturating_add(bytes);
                if conserva {
                    self.retenida = self.retenida.saturating_add(bytes);
                }
            }
        }
        match self.id {
            0x4334 if self.rev < 2 => self.retenida = 32 * 1024,
            43430 | 43439 => self.retenida = 64 * 1024,
            _ => {}
        }
        Ok(())
    }
}

/// Bytes de un banco y si se conserva dormido.
fn tamano_banco(placa: &dyn Placa, n: Nucleo, indice: u32) -> Result<(u32, bool), Fallo> {
    placa.escribir32(n.base + 0x10, indice)?;
    let info = placa.leer32(n.base + 0x40)?;
    Ok((((info & 0x7F) + 1) * 8192, info & 0x1_0000 != 0))
}

/// Suma los bancos de la memoria pegada a un Cortex-R4.
fn tamano_tcm(placa: &dyn Placa, arm: Nucleo) -> Result<u32, Fallo> {
    let capacidad = placa.leer32(arm.base + 0x04)?;
    let bancos = (capacidad & 0xF) + ((capacidad & 0xF0) >> 4);
    let mut total = 0u32;
    for indice in 0..bancos {
        placa.escribir32(arm.base + 0x40, indice)?;
        let info = placa.leer32(arm.base + 0x44)?;
        let mut unidad = 8192;
        if info & 0x200 != 0 {
            unidad >>= 3;
        }
        total = total.saturating_add(((info & 0x7F) + 1) * unidad);
    }
    Ok(total)
}

fn apagar_sb(placa: &dyn Placa, n: Nucleo) -> Result<(), Fallo> {
    let bajo = n.base + SB_TMSLOW;
    let valor = placa.leer32(bajo)?;
    if valor & TMSLOW_RESET != 0 {
        return Ok(());
    }
    if valor & TMSLOW_RELOJ != 0 {
        let iniciador = placa.leer32(n.base + SB_IDLOW)? & IDLOW_INICIADOR != 0;
        placa.escribir32(bajo, valor | TMSLOW_RECHAZA)?;
        placa.leer32(bajo)?;
        espera::pausa_us(1);
        if !espera::hasta(100_000, || placa.leer32(n.base + SB_TMSHIGH).is_ok_and(|v| v & TMSHIGH_OCUPADO == 0)) {
            return Err(Fallo::plazo(&format!("el núcleo {:#x} sigue ocupado", n.id)));
        }
        if iniciador {
            let estado = placa.leer32(n.base + SB_IMSTATE)?;
            placa.escribir32(n.base + SB_IMSTATE, estado | IMSTATE_RECHAZA)?;
            espera::pausa_us(1);
            if !espera::hasta(100_000, || placa.leer32(n.base + SB_IMSTATE).is_ok_and(|v| v & IMSTATE_OCUPADO == 0)) {
                return Err(Fallo::plazo(&format!("el iniciador del núcleo {:#x} sigue ocupado", n.id)));
            }
        }
        placa.escribir32(bajo, TMSLOW_FORZAR | TMSLOW_RELOJ | TMSLOW_RECHAZA | TMSLOW_RESET)?;
        placa.leer32(bajo)?;
        espera::pausa_us(10);
        if iniciador {
            let estado = placa.leer32(n.base + SB_IMSTATE)?;
            placa.escribir32(n.base + SB_IMSTATE, estado & !IMSTATE_RECHAZA)?;
        }
    }
    placa.escribir32(bajo, TMSLOW_RECHAZA | TMSLOW_RESET)?;
    espera::pausa_us(1);
    Ok(())
}

fn encender_sb(placa: &dyn Placa, n: Nucleo) -> Result<(), Fallo> {
    let bajo = n.base + SB_TMSLOW;
    placa.escribir32(bajo, TMSLOW_FORZAR | TMSLOW_RELOJ | TMSLOW_RESET)?;
    placa.leer32(bajo)?;
    espera::pausa_us(1);
    if placa.leer32(n.base + SB_TMSHIGH)? & TMSHIGH_SERR != 0 {
        placa.escribir32(n.base + SB_TMSHIGH, 0)?;
    }
    let estado = placa.leer32(n.base + SB_IMSTATE)?;
    if estado & IMSTATE_ERRORES != 0 {
        placa.escribir32(n.base + SB_IMSTATE, estado & !IMSTATE_ERRORES)?;
    }
    placa.escribir32(bajo, TMSLOW_FORZAR | TMSLOW_RELOJ)?;
    placa.leer32(bajo)?;
    espera::pausa_us(1);
    placa.escribir32(bajo, TMSLOW_RELOJ)?;
    placa.leer32(bajo)?;
    espera::pausa_us(1);
    Ok(())
}

/// Cursor sobre la tabla de enumeración.
struct Tabla<'a> {
    placa: &'a dyn Placa,
    direccion: u32,
    leidas: u32,
}

impl Tabla<'_> {
    /// La palabra y su tipo (una dirección con la marca de 64 bits cuenta como
    /// dirección).
    fn siguiente(&mut self) -> Result<(u32, u32), Fallo> {
        self.leidas += 1;
        if self.leidas > 1024 {
            return Err(Fallo::protocolo("la tabla de enumeración no termina"));
        }
        let valor = self.placa.leer32(self.direccion)?;
        self.direccion = self.direccion.wrapping_add(4);
        let mut tipo = valor & 0xF;
        if tipo & !0x8 == 0x5 {
            tipo = 0x5;
        }
        Ok((valor, tipo))
    }

    fn atras(&mut self) {
        self.direccion = self.direccion.wrapping_sub(4);
    }

    /// Base de los registros y de la envoltura del componente en curso.
    fn direcciones(&mut self) -> Result<Option<(u32, u32)>, Fallo> {
        const COMPONENTE: u32 = 0x1;
        const PUERTO_MAESTRO: u32 = 0x3;
        const DIRECCION: u32 = 0x5;
        const DE_64: u32 = 0x8;
        let (_, primero) = self.siguiente()?;
        // Con puerto maestro las envolturas son de maestro (3); si no, de esclavo (2).
        let envolvente = match primero {
            PUERTO_MAESTRO => 3,
            DIRECCION => {
                self.atras();
                2
            }
            _ => {
                self.atras();
                return Ok(None);
            }
        };
        let mut base = 0;
        let mut envoltura = 0;
        while base == 0 || envoltura == 0 {
            let valor;
            loop {
                let (v, tipo) = self.siguiente()?;
                if tipo == DIRECCION {
                    valor = v;
                    break;
                }
                if tipo == COMPONENTE || tipo == 0xF {
                    self.atras();
                    return Ok((base != 0).then_some((base, envoltura)));
                }
            }
            if valor & DE_64 != 0 {
                self.siguiente()?;
            }
            let medida = (valor & 0x30) >> 4;
            if medida == 3 {
                let (descripcion, _) = self.siguiente()?;
                if descripcion & DE_64 != 0 {
                    self.siguiente()?;
                }
            }
            // Solo valen los trozos de 4 u 8 KiB.
            if medida != 0 && medida != 1 {
                continue;
            }
            let clase = (valor & 0xC0) >> 6;
            if base == 0 && clase == 0 {
                base = valor & 0xFFFF_F000;
            }
            if envoltura == 0 && clase == envolvente {
                envoltura = valor & 0xFFFF_F000;
            }
        }
        Ok(Some((base, envoltura)))
    }
}
