//! La VGA estándar de QEMU y Bochs: registros DISPI por el BAR 2 (o por los
//! puertos 0x1ce/0x1cf si no lo tiene) y la memoria de video en el BAR 0.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};
use pantalla::edid::Edid;
use video_marco::dispi::{self, Estado};
use video_marco::{Bloque, Chip, Imagen, Vram, conector_virtual, encendida_virtual, modos_virtuales};

/// El BAR 2 (QEMU desde 1.3): el EDID, los puertos VGA y los registros DISPI.
const MMIO_EDID: usize = 0x0000;
const MMIO_VGA: usize = 0x0400;
const MMIO_DISPI: usize = 0x0500;
const MMIO_QEXT: usize = 0x0600;
const LARGO_EDID: usize = 0x400;
/// Orden de bytes de la imagen (QEMU 2.2+, revisión 2).
const QEXT_ORDEN: usize = MMIO_QEXT + 4;
const PEQUENO: u32 = 0x1e1e_1e1e;

enum Acceso {
    Mmio(Registros),
    /// Índice en 0x1ce y dato en 0x1cf.
    Puertos(Box<dyn PuertosEs>),
}

impl dispi::Registros for Acceso {
    fn leer(&self, indice: u16) -> u16 {
        match self {
            Acceso::Mmio(r) => r.leer16(MMIO_DISPI + usize::from(indice) * 2),
            Acceso::Puertos(p) => p.escribir16(0, indice).and_then(|()| p.leer16(1)).unwrap_or(0xffff),
        }
    }

    fn escribir(&self, indice: u16, valor: u16) {
        match self {
            Acceso::Mmio(r) => r.escribir16(MMIO_DISPI + usize::from(indice) * 2, valor),
            // Los puertos ya están habilitados: no pueden fallar.
            Acceso::Puertos(p) => {
                let _ = p.escribir16(0, indice).and_then(|()| p.escribir16(1, valor));
            }
        }
    }
}

pub struct Estandar {
    acceso: Acceso,
    vram: Vram,
    id: u16,
    /// Lo que dejó el firmware.
    antes: Estado,
    edid: Option<Vec<u8>>,
    _aparato: nv::Aparato,
}

/// El EDID del BAR 2, si QEMU lo puso.
fn leer_edid(r: &Registros) -> Option<Vec<u8>> {
    let mut bytes = alloc::vec![0u8; 128];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = r.leer8(MMIO_EDID + i);
    }
    if bytes[..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
        return None;
    }
    let total = (usize::from(bytes[126]) + 1).saturating_mul(128).min(LARGO_EDID);
    for i in 128..total {
        bytes.push(r.leer8(MMIO_EDID + i));
    }
    Some(bytes)
}

impl Estandar {
    pub fn nueva(aparato: nv::Aparato, recursos: &[(String, nv::Recurso)]) -> Result<Estandar, Fallo> {
        let (_, _, revision) = video_marco::identidad_pci(&aparato)?;
        let mut edid = None;
        let acceso = match Registros::bar(&aparato, 2, 0x1000) {
            Ok(r) => {
                edid = leer_edid(&r);
                if revision >= 2 && r.leer32(MMIO_QEXT) >= 8 {
                    r.escribir32(QEXT_ORDEN, PEQUENO);
                }
                // Sin esto, la pantalla puede quedar en blanco (bit 5 del
                // índice de atributos, puertos 0x3da y 0x3c0).
                r.escribir8(MMIO_VGA + 0x02, 0x01);
                let _ = r.leer8(MMIO_VGA + 0x1a);
                r.escribir8(MMIO_VGA, 0x20);
                Acceso::Mmio(r)
            }
            Err(sin_bar) => Acceso::Puertos(video_marco::puertos::fijos(recursos, 0x1ce, 3).map_err(|f| {
                f.en(&format!("sin BAR 2 de registros ({})", sin_bar))
            })?),
        };
        let id = dispi::identificar(&acceso)?;
        let antes = dispi::leer_estado(&acceso);
        let video = u64::from(dispi::Registros::leer(&acceso, dispi::VIDEO_MEMORY_64K)) * 0x1_0000;
        let (_, bar0) = aparato.bar(0).map_err(|e| Fallo::sistema("AparatoBar(0)", e))?;
        let usable = if video == 0 { bar0 } else { video.min(bar0) };
        let ocupado = if antes.encendido & dispi::ENCENDIDO != 0 {
            dispi::inicio(&antes) + u64::from(antes.virtual_ancho.max(antes.ancho)) * u64::from(antes.bpp.div_ceil(8)) * u64::from(antes.alto)
        } else {
            0
        };
        let vram = Vram::de_bar(&aparato, 0, usable, ocupado)?;
        Ok(Estandar { acceso, vram, id, antes, edid, _aparato: aparato })
    }

    fn exigir(&self, conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    fn desde(imagen: &Imagen) -> Result<u64, Fallo> {
        imagen.vram.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la imagen no está en la memoria de video"))
    }
}

impl Chip for Estandar {
    fn nombre(&self) -> String {
        String::from("VGA estándar (Bochs/QEMU)")
    }

    fn describir(&self, texto: &mut String) {
        let e = dispi::leer_estado(&self.acceso);
        texto.push_str(&format!(
            "DISPI {:#06x} por {}; ahora {:?}; {} EDID\n",
            self.id,
            if matches!(self.acceso, Acceso::Mmio(_)) { "el BAR 2" } else { "puertos" },
            e,
            if self.edid.is_some() { "con" } else { "sin" },
        ));
    }

    fn paso(&self, ancho: u32, formato: Formato) -> u32 {
        // La anchura virtual va en píxeles y en múltiplos de 8.
        ancho.next_multiple_of(8).saturating_mul(formato.bytes())
    }

    fn formatos(&self) -> Vec<Formato> {
        alloc::vec![Formato::Xrgb8888, Formato::Argb8888]
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        self.vram.reservar(bytes)
    }

    fn soltar(&mut self, bloque: &Bloque) {
        self.vram.soltar_bloque(bloque);
    }

    fn vram(&self) -> Option<&Vram> {
        Some(&self.vram)
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![conector_virtual(0, true)])
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.exigir(conector)?;
        self.edid.clone().ok_or_else(|| Fallo::no_soportado("leer el EDID: esta VGA no lo da"))
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        self.exigir(conector)?;
        let preferido = self.edid.as_ref().and_then(|b| Edid::leer(b).ok()).and_then(|e| e.preferido()).map(|m| (m.ancho, m.alto));
        let mut modos = modos_virtuales((dispi::ANCHO_MAXIMO, dispi::ALTO_MAXIMO), self.vram.total(), preferido);
        modos.retain(|m| m.ancho % 8 == 0);
        Ok(Some(modos))
    }

    fn firmware(&self) -> Vec<Encendida> {
        if self.antes.encendido & dispi::ENCENDIDO == 0 {
            return Vec::new();
        }
        alloc::vec![encendida_virtual(0, u32::from(self.antes.ancho), u32::from(self.antes.alto))]
    }

    fn comprobar(&self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.exigir(conector)?;
        dispi::comprobar(modo.ancho, modo.alto, imagen.paso, Estandar::desde(imagen)?)
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.exigir(conector)?;
        dispi::encender(&self.acceso, modo.ancho, modo.alto, imagen.paso, Estandar::desde(imagen)?)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.exigir(conector)?;
        dispi::mostrar(&self.acceso, imagen.paso, Estandar::desde(imagen)?);
        Ok(())
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        self.exigir(conector)?;
        dispi::Registros::escribir(&self.acceso, dispi::ENABLE, 0);
        Ok(())
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        dispi::reponer(&self.acceso, &self.antes);
        Vec::new()
    }

    fn ausente(&self) -> bool {
        dispi::Registros::leer(&self.acceso, dispi::ID) == 0xffff
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        dispi::identificar(&self.acceso)?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("la VGA se volverá a programar")] })
    }
}
