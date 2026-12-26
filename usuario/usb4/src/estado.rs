//! Lo que se muestra del dominio.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use crate::dominio::Dominio;
use crate::red::CuentasRed;
use crate::topologia::Permiso;

/// Un aparato conectado.
#[derive(Clone, Debug)]
pub struct EstadoAparato {
    pub uuid: [u8; 16],
    pub ruta: u64,
    pub marca: String,
    pub nombre: String,
    /// Versión de USB4, o 0 si es Thunderbolt.
    pub usb4: u8,
    /// Generación de Thunderbolt (4 en USB4).
    pub generacion: u8,
    pub permiso: Permiso,
    /// Gigabits por segundo de cada carril.
    pub velocidad: u8,
    pub nvm: Option<(u32, u32)>,
}

/// Otro equipo conectado.
#[derive(Clone, Debug)]
pub struct EstadoEquipo {
    pub numero: u32,
    pub uuid: Option<[u8; 16]>,
    pub marca: String,
    pub nombre: String,
    /// Las cuentas de su red, si hay.
    pub red: Option<CuentasRed>,
}

impl Dominio {
    pub fn aparatos(&self) -> Vec<EstadoAparato> {
        self.topo
            .todos()
            .filter(|(_, x)| x.ruta != 0)
            .map(|(_, x)| EstadoAparato {
                uuid: x.uuid,
                ruta: x.ruta,
                marca: x.marca.clone(),
                nombre: x.nombre.clone(),
                usb4: x.usb4,
                generacion: x.generacion,
                permiso: x.permiso,
                velocidad: x.velocidad,
                nvm: x.nvm,
            })
            .collect()
    }

    pub fn otros_equipos(&self) -> Vec<EstadoEquipo> {
        self.equipos
            .iter()
            .map(|(q, x)| EstadoEquipo {
                numero: *q,
                uuid: x.uuid,
                marca: x.marca.clone(),
                nombre: x.nombre.clone(),
                red: x.red.as_ref().map(|r| r.cuentas),
            })
            .collect()
    }

    /// Todo lo que se sabe, en líneas. No le pregunta nada al hardware.
    pub fn describir(&self) -> String {
        let mut t = String::new();
        // Escribir en un `String` no falla.
        let _ = self.escribir_estado(&mut t);
        t
    }

    fn escribir_estado(&self, t: &mut String) -> core::fmt::Result {
        let i = &self.info;
        writeln!(t, "{} {:04x}:{:04x}, USB4 {:#x}, {} anillos", i.chip, i.fabricante, i.dispositivo, i.version, i.anillos)?;
        let quien = if self.firmware.is_some() { "el firmware del chip" } else { "el sistema" };
        writeln!(t, "conexiones: las administra {}; túneles permitidos: {}", quien, self.permitidos)?;
        let aislado = if self.opciones.aislado { "la IOMMU lo aísla" } else { "sin aislar por la IOMMU" };
        writeln!(t, "autorización: {:?}, {}", self.opciones.politica, aislado)?;
        for (e, x) in self.topo.todos() {
            let clase = if x.es_usb4() { format!("USB4 v{}", x.usb4) } else { format!("Thunderbolt {}", x.generacion) };
            writeln!(t, "{}: {}, {:04x}:{:04x} revisión {}", x.titulo(), clase, x.fabricante, x.dispositivo, x.revision)?;
            if let Some((a, b)) = x.nvm {
                writeln!(t, "  NVM {:x}.{:x}", a, b)?;
            }
            if x.ruta != 0 {
                writeln!(t, "  enlace: {}, estados CL {:#05b}, reloj {:?}", Dominio::describir_enlace(x), x.clx, x.tmu)?;
                writeln!(t, "  PCIe: {:?}", x.permiso)?;
            }
            for r in crate::retimers::describir(x) {
                writeln!(t, "  {}", r)?;
            }
            for a in self.topo.puertos(e) {
                let y = self.topo.ad(a);
                if !y.deshabilitado {
                    writeln!(t, "  adaptador {}: {}, {} búferes", a.p, y.nombre(), y.creditos)?;
                }
            }
        }
        for u in self.tuneles.values() {
            writeln!(t, "túnel {}: {:?}", self.describir_tunel(u), u.estado)?;
        }
        for x in self.equipos.values() {
            writeln!(t, "{} ({:04x}:{:04x}): {:?}", x.titulo(), x.fabricante, x.dispositivo, x.paso)?;
            if let Some(r) = &x.red {
                writeln!(t, "  red {}: {:?}", if r.conectada { "en marcha" } else { "sin enlace" }, r.cuentas)?;
            }
        }
        let c = self.control.cuentas;
        writeln!(
            t,
            "control: {} pedidos, {} repetidos, {} vencidos, {} paquetes rotos, {} avisos perdidos",
            c.pedidos, c.repetidos, c.vencidos, c.rotos, c.perdidos
        )
    }

    /// Lo que dice el controlador del NHI de sí mismo.
    pub fn describir_nhi(&mut self) -> String {
        self.control.nhi().describir()
    }

    pub fn diario_nhi(&mut self) -> Vec<String> {
        self.control.nhi().diario()
    }
}
