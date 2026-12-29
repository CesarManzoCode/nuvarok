//! Las órdenes al firmware (H2C): cabecera de ocho bytes con categoría, clase,
//! función y número de secuencia, detrás del descriptor del bus.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use realtek_wifi::{Regs, Via};

use crate::chip::{Chip, Parametros};
use crate::transporte::Bus;

/// Las órdenes del MAC y las de las partes de radio y banda base.
pub const CATEGORIA_MAC: u32 = 1;
pub const CATEGORIA_EXTERNA: u32 = 2;

const TIPO_H2C: u32 = 13;
const TIPO_FIRMWARE: u32 = 14;
/// El largo que cabe en el campo de la cabecera.
const LARGO_MAXIMO: usize = 0x3fff - 8;

/// Pone delante el descriptor de la cola de órdenes.
pub fn con_descriptor(r: &Regs<Bus>, par: &Parametros, carga: &[u8], es_firmware: bool) -> Vec<u8> {
    if par.chip.es_be() {
        // Descriptor corto de 24 bytes: el largo y la clase de paquete (13,
        // orden; 14, parte de la imagen). Los BE solo van por PCIe.
        let tipo: u32 = if es_firmware { 14 } else { 13 };
        let mut p = alloc::vec![0u8; 24];
        if let Some(b) = p.get_mut(..4) {
            b.copy_from_slice(&((carga.len() as u32 & 0x3fff) | tipo << 24).to_le_bytes());
        }
        p.extend_from_slice(carga);
        return p;
    }
    let largo_desc = if par.orden_corta { 16 } else { 24 };
    let mut largo = carga.len();
    // Por USB, una transferencia múltiplo de 512 bytes no se termina sola.
    let relleno = if r.via() == Via::Usb && (largo + largo_desc) % 512 == 0 { 4 } else { 0 };
    largo += relleno;
    let mut p = alloc::vec![0u8; largo_desc];
    let palabras: [(usize, u32); 2] = if par.orden_corta {
        let tipo = if es_firmware { TIPO_FIRMWARE } else { TIPO_H2C };
        [(0, largo as u32 | tipo << 24), (4, 0)]
    } else {
        // Canal 12 y, para las partes de la imagen, la marca de carga.
        [(0, 12 << 16 | u32::from(es_firmware) << 20), (8, largo as u32)]
    };
    for (i, v) in palabras {
        if let Some(b) = p.get_mut(i..i + 4) {
            b.copy_from_slice(&v.to_le_bytes());
        }
    }
    p.extend_from_slice(carga);
    p.resize(p.len() + relleno, 0);
    p
}

/// Los números de secuencia de las órdenes, y los contadores de las que van
/// por registros.
#[derive(Default)]
pub struct Ordenes {
    secuencia: u8,
    por_registros: u8,
    contestadas: u8,
    /// El firmware en marcha confirma por registros la salida del ahorro y la
    /// red la recoge sola.
    pub confirma_ahorro: bool,
}

/// Desde qué firmware cada chip confirma por registros que salió del ahorro.
/// El 8922D lo atiende aparte, junto a lo demás de despertar.
pub fn confirma_ahorro(chip: Chip, version: u32) -> bool {
    let desde = match chip {
        Chip::R8852b | Chip::R8852bt => 0x001d_7f00,
        Chip::R8852c => 0x001b_8000,
        Chip::R8922a => 0x0023_4c00,
        _ => return false,
    };
    version >= desde
}

/// Los registros por los que se habla con el firmware.
fn registros(chip: Chip) -> u32 {
    if chip == Chip::R8852c || chip.es_be() { 0x7140 } else { 0x8140 }
}

/// Qué orden es.
#[derive(Clone, Copy)]
pub struct Orden {
    pub categoria: u32,
    pub clase: u32,
    pub funcion: u32,
    /// Pedir el acuse de que se terminó de ejecutar.
    pub acuse_al_terminar: bool,
}

impl Ordenes {
    pub fn mandar(&mut self, r: &mut Regs<Bus>, par: &Parametros, orden: Orden, carga: &[u8]) -> Result<(), Fallo> {
        if carga.len() > LARGO_MAXIMO {
            return Err(Fallo::protocolo(format!("una orden de {} bytes no cabe en su cabecera", carga.len())));
        }
        // Cada cuarta orden pide además acuse de recibo, como espera el
        // firmware de los chips AX.
        let recibo = self.secuencia % 4 == 0;
        let palabra0 = orden.categoria | orden.clase << 2 | orden.funcion << 8 | u32::from(self.secuencia) << 24;
        let palabra1 = (carga.len() as u32 + 8) | u32::from(recibo) << 14 | u32::from(orden.acuse_al_terminar) << 15;
        let mut p = Vec::with_capacity(8 + carga.len());
        p.extend_from_slice(&palabra0.to_le_bytes());
        p.extend_from_slice(&palabra1.to_le_bytes());
        p.extend_from_slice(carga);
        self.secuencia = self.secuencia.wrapping_add(1);
        let paquete = con_descriptor(r, par, &p, false);
        r.bus
            .mandar(paquete)
            .con(&format!("mandar la orden {:#x}/{:#x}/{:#x}", orden.categoria, orden.clase, orden.funcion))
    }

    /// Las órdenes cortas que no van por la cola sino por cuatro registros, y
    /// que el firmware contesta por otros cuatro.
    fn por_registros(
        &mut self,
        r: &mut Regs<Bus>,
        chip: Chip,
        funcion: u32,
        palabras: u32,
        datos: [u32; 2],
    ) -> Result<[u32; 4], Fallo> {
        let base = registros(chip);
        let manda = base + 0x20;
        r.esperar8("esperar a que el firmware atienda la orden anterior", 5_000, manda, 0xff, 0)?;
        // Cabecera: función y largo en palabras, en los primeros 16 bits.
        let palabra0 = (datos[0] & !0xffff) | funcion | palabras << 8;
        for (i, v) in [palabra0, datos[1], 0, 0].into_iter().enumerate() {
            r.e32(base + 4 * i as u32, v);
        }
        self.por_registros = self.por_registros.wrapping_add(1);
        r.poner_campo8(0x01f5, 0x0f, self.por_registros & 0x0f);
        r.e8(manda, 0x1);
        self.recoger(r, base, funcion)
    }

    /// Una contestación que el firmware deja en los registros sin que se le
    /// mandara orden por ellos; `funcion` es la que debe decir.
    pub fn contestacion(&mut self, r: &mut Regs<Bus>, chip: Chip, funcion: u32) -> Result<[u32; 4], Fallo> {
        let base = registros(chip);
        let vuelta = self.recoger(r, base, funcion)?;
        if vuelta[0] & 0x7f != funcion {
            return Err(Fallo::protocolo(format!("el firmware contestó {:#010x} en lugar de {funcion:#x}", vuelta[0])));
        }
        Ok(vuelta)
    }

    /// Le dice al procesador del chip que se quede con lo recibido (`si`) o que
    /// lo devuelva, para velar.
    pub fn recepcion_en_vela(&mut self, r: &mut Regs<Bus>, chip: Chip, si: bool) -> Result<(), Fallo> {
        let vuelta = self.por_registros(r, chip, 10, 2, [u32::from(si) << 16, 0])?;
        if vuelta[0] & 0x7f != 0xa {
            return Err(Fallo::protocolo(format!("el firmware no aceptó cambiar la recepción: {:#010x}", vuelta[0])));
        }
        Ok(())
    }

    /// Recoge la confirmación de que `macid` salió del ahorro.
    pub fn confirmar_despertar(&mut self, r: &mut Regs<Bus>, chip: Chip, macid: u8) -> Result<(), Fallo> {
        let vuelta = self.contestacion(r, chip, 0xd).con("confirmar la salida del ahorro")?;
        if (vuelta[0] >> 16) != u32::from(macid) || vuelta[1] & 0xff != 0 {
            return Err(Fallo::protocolo(format!(
                "el firmware no salió del ahorro: contestó {:#010x} {:#010x}",
                vuelta[0], vuelta[1],
            )));
        }
        Ok(())
    }

    fn recoger(&mut self, r: &mut Regs<Bus>, base: u32, funcion: u32) -> Result<[u32; 4], Fallo> {
        let llega = base + 0x24;
        let plazo = if r.via() == Via::Usb { 4_000 } else { 1_000_000 };
        let contestada = espera::hasta(plazo, || r.l8(llega) != 0);
        r.comprobar("esperar la contestación del firmware")?;
        if !contestada {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el firmware no contestó a la orden {funcion:#x} por registros")));
        }
        let mut vuelta = [0u32; 4];
        for (i, v) in vuelta.iter_mut().enumerate() {
            *v = r.l32(base + 0x10 + 4 * i as u32);
        }
        r.e8(llega, 0);
        self.contestadas = self.contestadas.wrapping_add(1);
        r.poner_campo8(0x01f5, 0xf0, self.contestadas & 0x0f);
        r.comprobar("leer la contestación del firmware")?;
        Ok(vuelta)
    }

    /// Para o suelta las colas del planificador (`activas`, un bit por cola).
    pub fn colas_de_envio(&mut self, r: &mut Regs<Bus>, chip: Chip, activas: u16) -> Result<(), Fallo> {
        let vuelta = self.por_registros(r, chip, 5, 2, [u32::from(activas) << 16, 0xffff])?;
        // La contestación es el aviso de colas paradas.
        if vuelta[0] & 0x7f != 4 {
            return Err(Fallo::protocolo(format!("el firmware contestó {:#010x} al cambiar las colas de envío", vuelta[0])));
        }
        Ok(())
    }

    /// Las cadenas de envío y de recepción que tiene este ejemplar, según el
    /// firmware (0 donde no lo dice).
    pub fn cadenas(&mut self, r: &mut Regs<Bus>, chip: Chip) -> Result<(u8, u8), Fallo> {
        // Función 3 (qué trae el chip), primera parte.
        let vuelta = self.por_registros(r, chip, 3, 1, [0, 0])?;
        if vuelta[0] & 0x7f != 3 {
            return Err(Fallo::protocolo(format!("el firmware contestó {:#010x} al preguntar las cadenas", vuelta[0])));
        }
        Ok((vuelta[1] as u8, (vuelta[0] >> 16) as u8))
    }

    /// Si este ejemplar llega a 4096-QAM, según el firmware (802.11be). Lo que
    /// no sea 256 ni 1024 se toma por 4096.
    pub fn llega_a_4096(&mut self, r: &mut Regs<Bus>, chip: Chip) -> Result<bool, Fallo> {
        // Función 3 (qué trae el chip), segunda parte.
        let vuelta = self.por_registros(r, chip, 3, 1, [1 << 16, 0])?;
        if vuelta[0] & 0x7f != 0xc {
            return Err(Fallo::protocolo(format!("el firmware contestó {:#010x} al preguntar la modulación", vuelta[0])));
        }
        Ok(!matches!(vuelta[2] & 0xff, 1 | 2))
    }

    /// La primera orden que espera el firmware tras preparar el MAC: cómo quiere
    /// el equipo que reparta el trabajo que hace por su cuenta.
    pub fn ajustar_descarga(&mut self, r: &mut Regs<Bus>, par: &Parametros) -> Result<(), Fallo> {
        let orden = Orden { categoria: CATEGORIA_MAC, clase: 0x9, funcion: 0x14, acuse_al_terminar: true };
        self.mandar(r, par, orden, &[0x09, 0, 0, 0, 0x5e, 0, 0, 0])
    }
}
