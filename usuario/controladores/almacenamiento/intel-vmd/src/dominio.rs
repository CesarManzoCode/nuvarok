//! El dominio PCI que hay detrás de un VMD: su configuración está en el BAR 0
//! (como ECAM) y lo que el firmware asignó a cada función cae en los BAR 2 y 4.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::espera;
use controlador::pci::{Capacidades, Registros};
use controlador::{Con, Fallo};

const VMCAP: u32 = 0x40;
const VMCONFIG: u32 = 0x44;
/// Con el bit puesto, el VMD deja de remapear las MSI de sus hijos.
const SIN_REMAPEO: u16 = 0x2;
const CLASE_NVME: u32 = 0x01_0802;

/// Otra manija al mismo aparato.
pub fn otra(vmd: &Aparato) -> Result<Aparato, Fallo> {
    Ok(Aparato::desde_manija(vmd.duplicar_igual().con("duplicar la manija del VMD")?))
}

/// Deja el VMD con el remapeo encendido y dice en qué bus empieza su dominio.
pub fn preparar(vmd: &Aparato) -> Result<u8, Fallo> {
    let c = Capacidades::de(vmd);
    let mut primero = 0;
    let config = c.leer16(VMCONFIG)?;
    if c.leer16(VMCAP)? & 1 != 0 {
        primero = match config >> 8 & 3 {
            0 => 0,
            1 => 0x80,
            // 2: E0. 3: dos buses raíz, E0 y E1, dentro de la misma ventana.
            _ => 0xe0,
        };
    }
    c.escribir16(VMCONFIG, config & !SIN_REMAPEO)?;
    vmd.bus_maestro(true).con("AparatoBusMaestro")?;
    Ok(primero)
}

/// El espacio de configuración de una función del dominio.
pub struct Funcion {
    /// La ventana va antes que el mapeo del que sale.
    r: Registros,
    _entero: Registros,
    pub desplazamiento: usize,
}

impl Funcion {
    pub fn abrir(vmd: &Aparato, desplazamiento: usize) -> Result<Funcion, Fallo> {
        let entero = Registros::bar(vmd, 0, desplazamiento + 4096)?;
        // SEGURIDAD: la ventana vive en la misma estructura que su mapeo.
        let r = unsafe { entero.parte(desplazamiento, 4096) };
        Ok(Funcion { r, _entero: entero, desplazamiento })
    }

    pub fn leer32(&self, d: usize) -> u32 {
        self.r.leer32(d)
    }
    pub fn leer16(&self, d: usize) -> u16 {
        self.r.leer16(d)
    }
    pub fn escribir32(&self, d: usize, v: u32) {
        self.r.escribir32(d, v);
    }
    pub fn escribir16(&self, d: usize, v: u16) {
        self.r.escribir16(d, v);
    }

    pub fn ausente(&self) -> bool {
        self.leer32(0) == u32::MAX
    }

    /// Dónde empieza la capacidad `id`.
    pub fn capacidad(&self, id: u8) -> Option<usize> {
        if self.leer16(0x06) & 0x10 == 0 {
            return None;
        }
        let mut p = usize::from(self.leer16(0x34) & 0xfc);
        for _ in 0..48 {
            if p < 0x40 {
                return None;
            }
            let v = self.leer16(p);
            if v as u8 == id {
                return Some(p);
            }
            p = usize::from(v >> 8 & 0xfc);
        }
        None
    }

    /// Memoria y bus maestro, que el firmware puede haber dejado apagados.
    pub fn habilitar(&self) {
        let v = self.leer16(0x04);
        self.escribir16(0x04, v | 0x6);
    }
}

/// Lo que se guarda de una función para reponerla tras dormir.
pub struct Guardado {
    funcion: Funcion,
    cabecera: [u32; 16],
}

impl Guardado {
    pub fn de(funcion: Funcion) -> Guardado {
        let mut cabecera = [0; 16];
        for (i, c) in cabecera.iter_mut().enumerate() {
            *c = funcion.leer32(i * 4);
        }
        Guardado { funcion, cabecera }
    }

    pub fn reponer(&self) {
        // Primero los rangos y al final la orden, que los enciende.
        for i in (3..16).rev() {
            self.funcion.escribir32(i * 4, self.cabecera[i]);
        }
        self.funcion.escribir16(0x04, self.cabecera[1] as u16);
        espera::pausa_us(100);
    }
}

/// Recorre el dominio: enciende los puentes y devuelve dónde hay NVMe, y la
/// configuración guardada de cada función, en orden de bus.
pub fn recorrer(vmd: &Aparato, primero: u8) -> Result<(Vec<usize>, Vec<Guardado>), Fallo> {
    let cfg = Registros::bar(vmd, 0, 1 << 20)?;
    let buses = (cfg.largo() >> 20).min(256 - usize::from(primero));
    let mut nvme = Vec::new();
    let mut guardado = Vec::new();
    for bus in 0..buses {
        for aparato in 0..32 {
            for funcion in 0..8 {
                let d = (bus << 20) | (aparato << 15) | (funcion << 12);
                if cfg.leer32(d) == u32::MAX {
                    if funcion == 0 {
                        break;
                    }
                    continue;
                }
                let tipo = cfg.leer32(d + 0x0c) >> 16 & 0xff;
                let f = Funcion::abrir(vmd, d)?;
                if tipo & 0x7f == 1 {
                    f.habilitar();
                    guardado.push(Guardado::de(f));
                } else if cfg.leer32(d + 0x08) >> 8 == CLASE_NVME {
                    nvme.push(d);
                    guardado.push(Guardado::de(f));
                }
                if funcion == 0 && tipo & 0x80 == 0 {
                    break;
                }
            }
        }
    }
    if nvme.is_empty() {
        return Err(Fallo::protocolo(format!(
            "VMD: no hay NVMe en {} buses desde el {:#04x} (si los puentes no los configuró el firmware, no se ven)",
            buses, primero
        )));
    }
    Ok((nvme, guardado))
}
