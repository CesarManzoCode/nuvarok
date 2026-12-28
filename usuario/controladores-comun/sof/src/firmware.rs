//! Las imágenes de firmware SOF (`.ri`): la del IPC 3 (manifiesto extendido
//! «XMan» y bloques «Reef») y la del IPC 4 (manifiesto «$AE1» y la tabla de
//! módulos). Cómo entran en el DSP lo decide la plataforma.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::bytes::{Lector, u32_en};

const MAGIA_XMAN: u32 = 0x6e61_4d58;
const MAGIA_AE1: u32 = 0x3145_4124;
const FIRMA_REEF: &[u8; 4] = b"Reef";

/// Tipos de bloque de la imagen «Reef».
pub const BLOQUE_IRAM: u32 = 1;
pub const BLOQUE_DRAM: u32 = 2;
pub const BLOQUE_SRAM: u32 = 3;

/// Un trozo que la plataforma copia a la memoria del DSP.
#[derive(Clone, Copy, Debug)]
pub struct Bloque<'a> {
    pub tipo: u32,
    pub desplazamiento: u32,
    pub datos: &'a [u8],
}

/// `SOF_IPC_EXT_WINDOW` y `SOF_EXT_MAN_ELEM_WINDOW`.
const VENTANAS: u32 = 1;
/// Lo que mide `struct sof_ipc_fw_ready`: detrás van sus datos añadidos.
const LARGO_FW_LISTO: usize = 108;

/// Una zona de la memoria compartida que declara un firmware del IPC 3.
#[derive(Clone, Copy, Debug)]
pub struct Ventana {
    /// `SOF_IPC_REGION_*`: 0 hacia el DSP, 1 desde él, 3 depuración, 4 flujos.
    pub region: u32,
    pub id: u32,
    pub desde: u32,
    pub largo: u32,
}

/// Un `struct sof_ipc_window`: cabecera de 12 bytes, la cuenta y las ventanas.
fn ventanas(e: &[u8]) -> Vec<Ventana> {
    (0..u32_en(e, 12).min(8) as usize)
        .map(|i| 16 + 24 * i)
        .filter(|&en| en + 24 <= e.len())
        .map(|en| Ventana { region: u32_en(e, en + 4), id: u32_en(e, en + 8), largo: u32_en(e, en + 16), desde: u32_en(e, en + 20) })
        .collect()
}

/// Las ventanas de los datos añadidos a un `FW_READY`.
pub fn ventanas_fw_listo(m: &[u8]) -> Vec<Ventana> {
    let mut en = LARGO_FW_LISTO;
    for _ in 0..16 {
        let (largo, orden, tipo) = (u32_en(m, en) as usize, u32_en(m, en + 4), u32_en(m, en + 8));
        if orden != crate::ipc3::GLB_FW_LISTO || largo < 12 {
            break;
        }
        let Some(e) = m.get(en..en.saturating_add(largo)) else { break };
        if tipo == VENTANAS {
            return ventanas(e);
        }
        en += largo;
    }
    Vec::new()
}

/// Las ventanas del manifiesto extendido que encabeza un `.ri`.
pub fn ventanas_manifiesto(archivo: &[u8]) -> Vec<Ventana> {
    if u32_en(archivo, 0) != MAGIA_XMAN {
        return Vec::new();
    }
    let total = (u32_en(archivo, 4) as usize).min(archivo.len());
    let mut en = u32_en(archivo, 8) as usize;
    while en + 8 <= total {
        let (tipo, largo) = (u32_en(archivo, en), u32_en(archivo, en + 4) as usize);
        if largo < 8 {
            break;
        }
        if tipo == VENTANAS {
            return archivo.get(en + 8..en.saturating_add(largo).min(total)).map_or(Vec::new(), ventanas);
        }
        en = en.saturating_add(largo);
    }
    Vec::new()
}

/// Una imagen del IPC 3.
pub struct Imagen3<'a> {
    /// Sin el manifiesto extendido: lo que se entrega a la ROM.
    pub cuerpo: &'a [u8],
}

impl<'a> Imagen3<'a> {
    pub fn leer(archivo: &'a [u8]) -> Result<Imagen3<'a>, Fallo> {
        let mut cuerpo = archivo;
        if u32_en(archivo, 0) == MAGIA_XMAN {
            let largo = u32_en(archivo, 4) as usize;
            cuerpo = archivo
                .get(largo..)
                .ok_or_else(|| Fallo::protocolo(format!("manifiesto extendido de {} bytes en un archivo de {}", largo, archivo.len())))?;
        }
        if cuerpo.len() < 16 {
            return Err(Fallo::protocolo("el firmware es demasiado corto"));
        }
        Ok(Imagen3 { cuerpo })
    }

    /// Los bloques de una imagen «Reef», para las plataformas que los copian.
    pub fn bloques(&self) -> Result<Vec<Bloque<'a>>, Fallo> {
        let mut l = Lector(self.cuerpo);
        if l.tomar(4)? != FIRMA_REEF {
            return Err(Fallo::protocolo("el firmware no tiene la firma «Reef»"));
        }
        let largo = l.u32()?;
        let modulos = l.u32()?;
        let _abi = l.u32()?;
        if largo as usize != l.largo() {
            return Err(Fallo::protocolo(format!("el firmware dice {} bytes y trae {}", largo, l.largo())));
        }
        let mut bloques = Vec::new();
        for _ in 0..modulos {
            let _tipo = l.u32()?;
            let largo = l.u32()? as usize;
            let cuantos = l.u32()?;
            let mut m = Lector(l.tomar(largo)?);
            for _ in 0..cuantos {
                let tipo = m.u32()?;
                let n = m.u32()? as usize;
                let desplazamiento = m.u32()?;
                let datos = m.tomar(n)?;
                if n == 0 || tipo == 0 || tipo > BLOQUE_SRAM {
                    continue;
                }
                if n % 4 != 0 {
                    return Err(Fallo::protocolo(format!("bloque de firmware de {} bytes", n)));
                }
                bloques.push(Bloque { tipo, desplazamiento, datos });
            }
        }
        Ok(bloques)
    }
}

/// Un módulo del firmware IPC 4.
#[derive(Clone, Copy, Debug)]
pub struct Modulo4 {
    pub id: u16,
    pub uuid: [u8; 16],
    pub nombre: [u8; 8],
    /// Instancias que admite.
    pub instancias: u16,
    /// Banderas del tipo (bajo retardo, configuración ampliada…).
    pub tipo: u32,
    cfg_desde: u16,
    cfg_cuantas: u16,
}

/// Una configuración de un módulo del manifiesto: ciclos por tanda según los
/// tamaños de sus búferes.
#[derive(Clone, Copy, Debug)]
struct Config4 {
    ibs: u32,
    obs: u32,
    cpc: u32,
}

/// Una imagen (o biblioteca) del IPC 4.
pub struct Imagen4<'a> {
    /// Sin el manifiesto extendido: lo que se entrega a la ROM.
    pub cuerpo: &'a [u8],
    pub nombre: String,
    pub version: (u16, u16, u16, u16),
    pub tabla: Tabla4,
}

/// La tabla de módulos del firmware, que sigue haciendo falta con él ya cargado.
#[derive(Clone, Default)]
pub struct Tabla4 {
    pub modulos: Vec<Modulo4>,
    configs: Vec<Config4>,
}

impl<'a> Imagen4<'a> {
    /// `cabecera` es el desplazamiento del manifiesto dentro del cuerpo: 0x2000,
    /// o 0x284 en cAVS 1.5.
    pub fn leer(archivo: &'a [u8], cabecera: usize) -> Result<Imagen4<'a>, Fallo> {
        if u32_en(archivo, 0) != MAGIA_AE1 {
            return Err(Fallo::protocolo(format!("magia del manifiesto IPC 4 inesperada: {:#010x}", u32_en(archivo, 0))));
        }
        let largo_ext = u32_en(archivo, 4) as usize;
        let cuerpo = archivo.get(largo_ext..).ok_or_else(|| Fallo::protocolo("el manifiesto extendido no cabe"))?;
        let en = cuerpo.get(cabecera..).ok_or_else(|| Fallo::protocolo("el manifiesto del firmware no cabe"))?;
        let mut l = Lector(en);
        let _id = l.u32()?;
        let largo_cab = l.u32()? as usize;
        let nombre = l.tomar(8)?;
        let _paginas = l.u32()?;
        let _banderas = l.u32()?;
        let _caracteristicas = l.u32()?;
        let version = (l.u16()?, l.u16()?, l.u16()?, l.u16()?);
        let cuantos = l.u32()? as usize;
        let resto = en.get(largo_cab..).ok_or_else(|| Fallo::protocolo("cabecera del firmware imposible"))?;
        let mut l = Lector(resto);
        let mut modulos = Vec::new();
        for _ in 0..cuantos.min(1024) {
            let e = l.tomar(116)?;
            let mut m = Lector(e);
            let _id = m.u32()?;
            let mut n = [0u8; 8];
            n.copy_from_slice(m.tomar(8)?);
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(m.tomar(16)?);
            let tipo = m.u32()?;
            // Hash y punto de entrada.
            m.saltar(32 + 4)?;
            let cfg_desde = m.u16()?;
            let cfg_cuantas = m.u16()?;
            m.saltar(4)?;
            let instancias = m.u16()?;
            modulos.push(Modulo4 { id: modulos.len() as u16, uuid, nombre: n, instancias, tipo, cfg_desde, cfg_cuantas });
        }
        let total: usize = modulos.iter().map(|m| usize::from(m.cfg_desde) + usize::from(m.cfg_cuantas)).max().unwrap_or(0);
        let mut configs = Vec::new();
        for _ in 0..total.min(4096) {
            // Si la tabla no está entera, se usa lo que haya.
            let Ok(e) = l.tomar(44) else { break };
            configs.push(Config4 { ibs: u32_en(e, 24), obs: u32_en(e, 28), cpc: u32_en(e, 36) });
        }
        let nombre = String::from_utf8_lossy(nombre).trim_end_matches('\0').into();
        Ok(Imagen4 { cuerpo, nombre, version, tabla: Tabla4 { modulos, configs } })
    }

}

impl Tabla4 {
    pub fn modulo(&self, uuid: &[u8; 16]) -> Option<&Modulo4> {
        self.modulos.iter().find(|m| &m.uuid == uuid)
    }

    /// Los ciclos por tanda que el manifiesto dice para esos búferes; 0 si no
    /// dice nada.
    pub fn cpc(&self, modulo: &Modulo4, ibs: u32, obs: u32) -> u32 {
        let desde = usize::from(modulo.cfg_desde);
        let hasta = desde + usize::from(modulo.cfg_cuantas);
        let Some(c) = self.configs.get(desde..hasta.min(self.configs.len())) else { return 0 };
        c.iter().find(|c| c.ibs == ibs && c.obs == obs).or_else(|| c.first()).map_or(0, |c| c.cpc)
    }
}
