//! El camino a un NVMe de dentro del VMD: sus registros por la ventana de
//! memoria, el DMA con el dominio del VMD y sus MSI-X remapeadas.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use controlador::espera;
use controlador::familias::almacenamiento::Aviso;
use controlador::pci::{Dma, Registros};
use controlador::{Con, Fallo};
use nvme::Enlace;

use crate::dominio::{Funcion, Guardado, otra};

const CAP_ENERGIA: u8 = 0x01;
const CAP_PCIE: u8 = 0x10;
const CAP_MSIX: u8 = 0x11;

/// Una dirección física de una BAR del VMD y cuánto mide.
struct Ventana {
    numero: u32,
    base: u64,
    largo: u64,
}

fn ventana(vmd: &Aparato, direccion: u64, largo: usize) -> Result<Ventana, Fallo> {
    for numero in [2u32, 4] {
        let d = 0x10 + 4 * numero;
        let bajo = vmd.config_leer(d, 4).con("config del VMD")?;
        let alto = if bajo & 4 != 0 { vmd.config_leer(d + 4, 4).con("config del VMD")? } else { 0 };
        let base = bajo & !0xf | alto << 32;
        let (_, tamano) = vmd.bar(numero).con(&format!("AparatoBar({})", numero))?;
        if direccion >= base && direccion - base + largo as u64 <= tamano {
            return Ok(Ventana { numero, base, largo: tamano });
        }
    }
    Err(Fallo::protocolo(format!("VMD: la dirección {:#x} no cae en sus ventanas de memoria", direccion)))
}

/// Mapea `largo` bytes desde la dirección física `direccion`.
fn mapear(vmd: &Aparato, direccion: u64, largo: usize) -> Result<(Registros, Registros), Fallo> {
    let v = ventana(vmd, direccion, largo)?;
    let entera = Registros::bar(vmd, v.numero, v.largo as usize)?;
    // SEGURIDAD: se devuelven juntas y la parte se suelta antes (ver `EnlaceVmd`).
    let parte = unsafe { entera.parte((direccion - v.base) as usize, largo) };
    Ok((parte, entera))
}

/// La dirección de la BAR `n` de la función hija.
fn bar_de(f: &Funcion, n: usize) -> u64 {
    let bajo = f.leer32(0x10 + 4 * n);
    let alto = if bajo & 4 != 0 && n < 5 { f.leer32(0x14 + 4 * n) } else { 0 };
    u64::from(bajo & !0xf) | u64::from(alto) << 32
}

pub struct EnlaceVmd {
    // Las partes van antes que los mapeos de los que salen.
    registros: Registros,
    tabla: Registros,
    _memoria: (Registros, Registros),
    funcion: Funcion,
    guardado: Guardado,
    dma: Dma,
    /// La entrada de la tabla del VMD; 0 si no hay interrupciones.
    vector: u32,
}

impl EnlaceVmd {
    pub fn nuevo(vmd: &Aparato, desplazamiento: usize, dma: Dma, vector: u32) -> Result<EnlaceVmd, Fallo> {
        let vmd = otra(vmd)?;
        let funcion = Funcion::abrir(&vmd, desplazamiento)?;
        funcion.habilitar();
        // Hasta los timbres de la cola de administración y de una de E/S.
        let (registros, de_registros) = mapear(&vmd, bar_de(&funcion, 0), 0x2000)?;
        let cap = funcion.capacidad(CAP_MSIX).ok_or_else(|| Fallo::no_soportado("un NVMe sin MSI-X dentro del VMD"))?;
        let donde = funcion.leer32(cap + 4);
        let direccion = bar_de(&funcion, (donde & 7) as usize) + u64::from(donde & !7);
        let (tabla, de_tabla) = mapear(&vmd, direccion, 16)?;
        let guardado = Guardado::de(Funcion::abrir(&vmd, desplazamiento)?);
        Ok(EnlaceVmd { registros, tabla, _memoria: (de_registros, de_tabla), funcion, guardado, dma, vector })
    }

    /// Entrada 0: la dirección que el VMD traduce a su vector `vector`.
    fn programar(&self) -> Result<(), Fallo> {
        let cap = self.funcion.capacidad(CAP_MSIX).ok_or_else(|| Fallo::ausente("la capacidad MSI-X"))?;
        let control = self.funcion.leer16(cap + 2);
        self.funcion.escribir16(cap + 2, control | 0xc000);
        self.tabla.escribir32(0, 0xfee0_0000 | self.vector << 12);
        self.tabla.escribir32(4, 0);
        self.tabla.escribir32(8, 0);
        self.tabla.escribir32(12, 0);
        // Encendida y sin la máscara general.
        self.funcion.escribir16(cap + 2, control & !0x4000 | 0x8000);
        Ok(())
    }

    fn enlace(&self) -> Option<(u32, u32)> {
        let cap = self.funcion.capacidad(CAP_PCIE)?;
        let e = u32::from(self.funcion.leer16(cap + 0x12));
        Some((e & 0xf, e >> 4 & 0x3f))
    }
}

impl Enlace for EnlaceVmd {
    fn registros(&self) -> &Registros {
        &self.registros
    }

    fn dma(&self, _bits: u32) -> Result<Dma, Fallo> {
        Ok(self.dma.clone())
    }

    fn pedir_vectores(&mut self, _quiere: u32, _sin_msi: bool) -> Result<u32, Fallo> {
        if self.vector != 0 {
            self.programar()?;
        }
        Ok(1)
    }

    fn aviso(&self) -> Aviso {
        if self.vector != 0 { Aviso::from(ModoInterrupcion::MsiX) } else { Aviso::Sondeo }
    }

    // El vector del VMD lo confirma el grupo.
    fn confirmar(&self, _n: u32) -> Result<(), Fallo> {
        Ok(())
    }

    fn bus_maestro(&self, habilitar: bool) -> Result<(), Fallo> {
        let v = self.funcion.leer16(0x04);
        self.funcion.escribir16(0x04, if habilitar { v | 0x6 } else { v & !0x4 });
        Ok(())
    }

    fn esperar_quieto(&self) -> Result<(), Fallo> {
        let Some(cap) = self.funcion.capacidad(CAP_PCIE) else { return Ok(()) };
        // «Transacciones pendientes», en el estado del aparato.
        if espera::hasta(1_000_000, || self.funcion.leer16(cap + 0x0a) & 0x20 == 0) {
            Ok(())
        } else {
            Err(Fallo::plazo("el NVMe sigue con accesos a memoria pendientes"))
        }
    }

    fn despertar(&self) -> Result<(), Fallo> {
        if self.funcion.ausente() {
            return Err(Fallo::ausente("el NVMe de dentro del VMD"));
        }
        if let Some(cap) = self.funcion.capacidad(CAP_ENERGIA) {
            let v = self.funcion.leer16(cap + 4);
            if v & 3 != 0 {
                self.funcion.escribir16(cap + 4, v & !3);
                espera::pausa_ms(10);
            }
        }
        Ok(())
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let cap = self.funcion.capacidad(CAP_PCIE).ok_or_else(|| Fallo::no_soportado("reiniciar un NVMe sin capacidad PCIe"))?;
        if self.funcion.leer32(cap + 4) & 1 << 28 == 0 {
            return Err(Fallo::no_soportado("reiniciar un NVMe sin reinicio de función (FLR)"));
        }
        self.esperar_quieto()?;
        let control = self.funcion.leer16(cap + 8);
        self.funcion.escribir16(cap + 8, control | 0x8000);
        espera::pausa_ms(100);
        if !espera::hasta(1_000_000, || !self.funcion.ausente()) {
            return Err(Fallo::plazo("el NVMe no vuelve tras el reinicio"));
        }
        // El reinicio borra las direcciones y la orden.
        self.guardado.reponer();
        Ok(())
    }

    fn velocidad(&self) -> u32 {
        let Some((generacion, carriles)) = self.enlace() else { return 0 };
        let carril = match generacion {
            1 => 2_000,
            2 => 4_000,
            3 => 7_877,
            4 => 15_754,
            5 => 31_508,
            _ => 0,
        };
        carril * carriles
    }

    fn describir(&self) -> String {
        match self.enlace() {
            Some((g, c)) => format!("tras VMD, PCIe {}.0 x{}, vector {}", g, c, self.vector),
            None => format!("tras VMD, vector {}", self.vector),
        }
    }
}
