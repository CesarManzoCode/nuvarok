//! La memoria de video (BAR0), los registros DISPI por puertos para la primera
//! pantalla y las órdenes HGSMI para cada una.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{self as nv, Recurso};
use controlador::buses::acpi::PuertosEs;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion, Suceso};
use controlador::{Causa, Con, Fallo};
use video_marco::dispi::{self, Registros};
use video_marco::{Bloque, Chip, Imagen, Mapeada, Vram, conector_virtual, encendida_virtual, modos_virtuales};

use crate::hgsmi::{self, Ordenes};

const PANTALLAS_MAXIMAS: usize = 64;

// Banderas de una pantalla.
const ACTIVA: u16 = 0x0001;
const APAGADA: u16 = 0x0002;

const PISTA_MAGIA: u32 = 0x0801_add9;
const PISTA_BYTES: usize = 32;

/// Índice en el puerto 0x1ce y dato en el 0x1cf.
struct Dispi(Box<dyn PuertosEs>);

impl Registros for Dispi {
    fn leer(&self, indice: u16) -> u16 {
        self.0.escribir16(0, indice).and_then(|()| self.0.leer16(1)).unwrap_or(u16::MAX)
    }

    fn escribir(&self, indice: u16, valor: u16) {
        // Los puertos ya están habilitados: no pueden fallar.
        let _ = self.0.escribir16(0, indice).and_then(|()| self.0.escribir16(1, valor));
    }
}

#[derive(Clone, Copy, Default)]
struct Pantalla {
    modo: Option<(u32, u32)>,
}

pub struct Vbox {
    aparato: nv::Aparato,
    dispi: Dispi,
    ordenes: Option<Ordenes>,
    vram: Vram,
    pantallas: Vec<Pantalla>,
    antes: dispi::Estado,
    /// Las últimas pistas vistas, para avisar cuando cambia la ventana.
    vistas: Option<Vec<Option<(u32, u32)>>>,
}

impl Vbox {
    pub fn nueva(aparato: nv::Aparato, recursos: &[(String, Recurso)]) -> Result<Vbox, Fallo> {
        video_marco::habilitar_memoria(&aparato)?;
        // El dato DISPI está en el puerto impar, de 16 bits: la base es 0x1ce.
        let dispi = Dispi(video_marco::puertos::fijos(recursos, 0x1ce, 3)?);
        let id = dispi.leer(dispi::ID);
        let (memoria, tamano) = aparato.bar(0).con("AparatoBar de la memoria de video")?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el BAR 0 no es de memoria"))?;
        let total = tamano.min(u64::from(u32::MAX)) & !0xffff;
        if total < 2 * hgsmi::BYTES {
            return Err(Fallo::protocolo(format!("{} bytes de memoria de video", total)));
        }
        let antes = dispi::leer_estado(&dispi);
        // Las órdenes HGSMI son lo que da las pantallas; si no contesta se
        // sigue con la primera sola, por DISPI.
        let desde = total - hgsmi::BYTES;
        let ordenes = Ordenes {
            zona: Mapeada::nueva(&memoria, desde, hgsmi::BYTES as usize)?,
            desde: desde as u32,
            puerto: video_marco::puertos::fijos(recursos, 0x3d0, 4)?,
        };
        let mut pregunta = [0u8; 8];
        pregunta[0..4].copy_from_slice(&hgsmi::CONFIG_PANTALLAS.to_le_bytes());
        pregunta[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let respuesta = ordenes.mandar(hgsmi::CONSULTAR_CONFIGURACION, &pregunta)?;
        let cuantas = palabra(&respuesta, 4);
        let (ordenes, cuantas) = match cuantas {
            1.. if cuantas != u32::MAX => (Some(ordenes), (cuantas as usize).min(PANTALLAS_MAXIMAS)),
            _ => (None, 1),
        };
        if ordenes.is_none() && !(0xb0c0..=0xbe02).contains(&id) {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("ni HGSMI ni DISPI contestan (identificador {:#06x})", id)));
        }
        let vram = Vram::de_bar(&aparato, 0, desde, 0)?;
        Ok(Vbox { aparato, dispi, ordenes, vram, pantallas: alloc::vec![Pantalla::default(); cuantas], antes, vistas: None })
    }

    fn indice(&self, conector: u32) -> Result<usize, Fallo> {
        let i = conector as usize;
        if i < self.pantallas.len() { Ok(i) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    /// Las pistas del anfitrión: por cada pantalla, si está puesta y su tamaño.
    fn pistas(&self) -> Option<Vec<Option<(u32, u32)>>> {
        let ordenes = self.ordenes.as_ref()?;
        let n = self.pantallas.len();
        let mut pregunta = alloc::vec![0u8; 8 + n * PISTA_BYTES];
        pregunta[0..2].copy_from_slice(&(n as u16).to_le_bytes());
        pregunta[2..4].copy_from_slice(&(PISTA_BYTES as u16).to_le_bytes());
        // Un código negativo: si sigue así, el anfitrión no la atendió.
        pregunta[4..8].copy_from_slice(&(-1i32).to_le_bytes());
        let respuesta = ordenes.mandar(hgsmi::PISTAS_DE_MODO, &pregunta).ok()?;
        if (palabra(&respuesta, 4) as i32) < 0 {
            return None;
        }
        Some(
            respuesta
                .get(8..)?
                .chunks_exact(PISTA_BYTES)
                .map(|p| (palabra(p, 0) == PISTA_MAGIA && palabra(p, 28) != 0).then(|| (palabra(p, 4) & 0x8fff, palabra(p, 8) & 0x8fff)))
                .collect(),
        )
    }

    fn informar(&self, i: usize, ancho: u32, alto: u32, paso: u32, desde: u64, banderas: u16) -> Result<(), Fallo> {
        let Some(ordenes) = &self.ordenes else { return Ok(()) };
        // Las pantallas van una al lado de la otra.
        let origen: u32 = self.pantallas.iter().take(i).filter_map(|p| p.modo).map(|m| m.0).sum();
        let mut d = [0u8; 32];
        for (n, v) in [i as u32, origen, 0, desde as u32, paso, ancho, alto].into_iter().enumerate() {
            d[n * 4..n * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        d[28..30].copy_from_slice(&32u16.to_le_bytes());
        d[30..32].copy_from_slice(&banderas.to_le_bytes());
        ordenes.mandar(hgsmi::PANTALLA, &d).map(drop)
    }

    fn desde_de(imagen: &Imagen) -> Result<u64, Fallo> {
        imagen.vram.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la imagen no está en la memoria de video"))
    }
}

fn palabra(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

impl Chip for Vbox {
    fn nombre(&self) -> String {
        String::from(if self.ordenes.is_some() { "VirtualBox VBoxVGA/VBoxSVGA" } else { "VirtualBox (solo DISPI)" })
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!("{} pantallas; {} bytes de video\n", self.pantallas.len(), self.vram.total()));
    }

    fn pantallas(&self) -> u32 {
        self.pantallas.len() as u32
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
        let pistas = self.pistas();
        Ok((0..self.pantallas.len())
            .map(|i| {
                let conectada = match &pistas {
                    Some(p) => i == 0 || p.get(i).is_some_and(Option::is_some),
                    None => i == 0,
                };
                conector_virtual(i as u32, conectada)
            })
            .collect())
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        let i = self.indice(conector)?;
        let pedido = self.pistas().and_then(|p| p.get(i).copied().flatten());
        let preferido = pedido.map(|(a, h)| (a & !7, h));
        Ok(Some(modos_virtuales((dispi::ANCHO_MAXIMO, dispi::ALTO_MAXIMO), self.vram.total(), preferido)))
    }

    /// El anfitrión no avisa que cambió su ventana: se le pregunta.
    fn vigilar(&mut self) -> Vec<Suceso> {
        let Some(ahora) = self.pistas() else { return Vec::new() };
        if self.vistas.as_ref() == Some(&ahora) {
            return Vec::new();
        }
        match self.vistas.replace(ahora) {
            None => Vec::new(),
            Some(_) => alloc::vec![Suceso::Conectores],
        }
    }

    fn firmware(&self) -> Vec<Encendida> {
        let a = self.antes;
        if a.encendido & dispi::ENCENDIDO == 0 {
            return Vec::new();
        }
        alloc::vec![encendida_virtual(0, u32::from(a.ancho), u32::from(a.alto))]
    }

    fn comprobar(&self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        let desde = Vbox::desde_de(imagen)?;
        if i == 0 {
            return dispi::comprobar(modo.ancho, modo.alto, imagen.paso, desde);
        }
        if modo.ancho == 0 || modo.alto == 0 || modo.ancho > dispi::ANCHO_MAXIMO || modo.alto > dispi::ALTO_MAXIMO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("modo {}×{}", modo.ancho, modo.alto)));
        }
        Ok(())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        let i = self.indice(conector)?;
        let desde = Vbox::desde_de(imagen)?;
        if i == 0 {
            dispi::encender(&self.dispi, modo.ancho, modo.alto, imagen.paso, desde)?;
        }
        if let Some(p) = self.pantallas.get_mut(i) {
            p.modo = Some((modo.ancho, modo.alto));
        }
        self.informar(i, modo.ancho, modo.alto, imagen.paso, desde, ACTIVA)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        let desde = Vbox::desde_de(imagen)?;
        let Some((ancho, alto)) = self.pantallas.get(i).and_then(|p| p.modo) else { return Ok(()) };
        if i == 0 {
            dispi::mostrar(&self.dispi, imagen.paso, desde);
        }
        self.informar(i, ancho, alto, imagen.paso, desde, ACTIVA)
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        if let Some(p) = self.pantallas.get_mut(i) {
            p.modo = None;
        }
        if i == 0 && self.ordenes.is_none() {
            self.dispi.escribir(dispi::ENABLE, 0);
        }
        self.informar(i, 0, 0, 0, 0, ACTIVA | APAGADA)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        for i in 1..self.pantallas.len() {
            if self.pantallas.get(i).is_some_and(|p| p.modo.is_some()) {
                fallos.extend(self.informar(i, 0, 0, 0, 0, ACTIVA | APAGADA).err());
            }
        }
        dispi::reponer(&self.dispi, &self.antes);
        let a = self.antes;
        let paso = u32::from(a.virtual_ancho.max(a.ancho)) * 4;
        fallos.extend(self.informar(0, a.ancho.into(), a.alto.into(), paso, dispi::inicio(&a), ACTIVA).err());
        self.pantallas.iter_mut().for_each(|p| p.modo = None);
        fallos
    }

    fn ausente(&self) -> bool {
        self.dispi.leer(dispi::ID) == u16::MAX
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        video_marco::habilitar_memoria(&self.aparato)?;
        self.pantallas.iter_mut().for_each(|p| p.modo = None);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("las pantallas se volverán a programar")] })
    }
}
