//! Dibujo de triángulos con sombreadores por la cola gráfica.
//!
//! - `cuadro`: qué memoria toca un cuadro y su traducción a paquetes.
//! - `estado`: el estado de la tubería.
//! - `recursos`: los descriptores que leen los sombreadores.
//! - `sombreadores` y `codigo`: los incluidos y la descripción de los propios.
//!
//! `Servicio` es el dibujo del propio módulo (mezclar, escalar y convertir de las
//! operaciones 2D), en el contexto 0; el de los programas va en `clientes`.

mod codigo;
pub mod cuadro;
mod estado;
mod recursos;
mod sombreadores;

use alloc::format;
use alloc::vec;

use controlador::familias::video::cuadro::{
    AnchoIndice, Borde, Cuadro, Filtro, LARGO_VERTICE, Llamada, Mezcla, Rectangulo, Sombreado, Textura, Vertice, Zona,
};
use controlador::familias::video::Superficie;
use controlador::{Causa, Fallo, pci::dma};

use crate::chip::Chip;
use crate::memoria::{Bloque, Gmc};
use crate::motores::{Cola, Motores};
use crate::pm4;

/// Cuántos dibujos del servicio puede haber en vuelo, y lo que ocupa cada uno:
/// los vértices, las tablas y las órdenes.
const RANURAS: usize = 4;
const RANURA: usize = 16 << 10;
const DATOS: usize = 256;

/// Un rectángulo de una superficie sobre otra.
#[derive(Clone, Copy)]
pub struct Trazado {
    pub destino: Superficie,
    pub origen: Superficie,
    /// La parte del origen que se lee.
    pub desde: Rectangulo,
    /// Dónde cae en el destino.
    pub hasta: Rectangulo,
    pub filtro: Filtro,
    pub mezcla: Mezcla,
    /// Opacidad global, de 0 a 1.
    pub alfa: f32,
}

pub struct Servicio {
    chip: Chip,
    /// La página de los sombreadores incluidos; los programas la mapean.
    incluidos: Bloque,
    ranuras: Bloque,
    /// La tanda que usa cada ranura.
    tandas: [Option<u32>; RANURAS],
    siguiente: usize,
}

fn escribir(bloque: &Bloque, desde: usize, palabras: &[u32]) -> Result<(), Fallo> {
    let Some(t) = bloque.tramos() else {
        return Err(Fallo::protocolo("la memoria de dibujo no es del sistema"));
    };
    for (n, &palabra) in palabras.iter().enumerate() {
        t.escribir::<u32>(desde + n * 4, palabra);
    }
    Ok(())
}

impl Servicio {
    pub fn nuevo(gmc: &mut Gmc, chip: Chip) -> Result<Servicio, Fallo> {
        let incluidos = gmc.reservar_sistema(sombreadores::LARGO_INCLUIDOS as u64)?;
        escribir(&incluidos, 0, &sombreadores::pagina(chip.familia()))?;
        let ranuras = gmc.reservar_sistema((RANURAS * RANURA) as u64)?;
        dma::publicar();
        Ok(Servicio { chip, incluidos, ranuras, tandas: [None; RANURAS], siguiente: 0 })
    }

    /// Dónde está la página de los incluidos para el bus, para mapearla en los
    /// espacios de los programas.
    pub fn bus_de_incluidos(&self) -> Option<u64> {
        self.incluidos.tramos()?.bus_en(0)
    }

    /// La cola gráfica se reinició: nada de lo mandado sigue en vuelo.
    pub fn olvidar(&mut self) {
        self.tandas = [None; RANURAS];
    }

    /// Manda el trazado y da su tanda en la cola gráfica.
    pub fn trazar(&mut self, gmc: &Gmc, motores: &mut Motores, t: &Trazado) -> Result<u32, Fallo> {
        let n = self.siguiente;
        if let Some(tanda) = self.tandas[n] {
            motores.esperar(gmc, Cola::Grafica, tanda, Cola::Grafica.plazo_us())?;
            self.tandas[n] = None;
        }
        let en = n * RANURA;
        let base = self.ranuras.direccion + en as u64;

        // Dos triángulos: las esquinas en el destino (de -1 a 1) y en la textura
        // (de 0 a 1).
        let (ancho, alto) = (t.destino.ancho as f32, t.destino.alto as f32);
        let (w, h) = (t.origen.ancho as f32, t.origen.alto as f32);
        let esquina = |derecha: u32, abajo: u32| {
            let x = (t.hasta.x + derecha * t.hasta.ancho) as f32;
            let y = (t.hasta.y + abajo * t.hasta.alto) as f32;
            let u = (t.desde.x + derecha * t.desde.ancho) as f32;
            let v = (t.desde.y + abajo * t.desde.alto) as f32;
            Vertice { posicion: [2.0 * x / ancho - 1.0, 2.0 * y / alto - 1.0, 0.0, 1.0], color: [1.0; 4], textura: [u / w, v / h] }
        };
        let mut datos = vec![0u32; DATOS / 4];
        for (i, (x, y)) in [(0, 0), (1, 0), (0, 1), (1, 1)].into_iter().enumerate() {
            for (destino, palabra) in datos.iter_mut().skip(i * 10).zip(esquina(x, y).palabras()) {
                *destino = palabra;
            }
        }
        const VERTICES: usize = 4 * LARGO_VERTICE as usize;
        // Índices 0, 1, 2 y 2, 1, 3, de 16 bits.
        for (destino, palabra) in datos.iter_mut().skip(VERTICES / 4).zip([1 << 16, 2 | 2 << 16, 1 | 3 << 16]) {
            *destino = palabra;
        }

        let mut d = Llamada::nueva(
            Zona::nueva(base, VERTICES as u64),
            Zona::nueva(base + VERTICES as u64, 12),
            AnchoIndice::Bits16,
            6,
            Sombreado::TexturaAlfa(Textura { superficie: t.origen, filtro: t.filtro, borde: Borde::Estirar }),
        );
        d.color = [t.alfa; 4];
        d.mezcla = t.mezcla;
        d.recorte = Some(t.hasta);
        let cuadro = Cuadro { destino: t.destino, profundidad: None, limpiar: None, limpiar_z: None, dibujos: vec![d] };
        cuadro::usos(&cuadro)?;

        let tablas_en = base + DATOS as u64;
        let mut c = cuadro::componer(&cuadro, self.chip, self.incluidos.direccion, tablas_en)?;
        let ordenes_en = DATOS + (c.tablas.len() * 4).next_multiple_of(256);
        c.ordenes.resize(c.ordenes.len().next_multiple_of(8), pm4::nada(self.chip.familia()));
        if ordenes_en + c.ordenes.len() * 4 > RANURA {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el trazado ocupa {} palabras", c.ordenes.len())));
        }
        escribir(&self.ranuras, en, &datos)?;
        escribir(&self.ranuras, en + DATOS, &c.tablas)?;
        escribir(&self.ranuras, en + ordenes_en, &c.ordenes)?;
        dma::publicar();
        gmc.vaciar_hdp();
        let tanda = motores.lanzar(gmc, Cola::Grafica, base + ordenes_en as u64, c.ordenes.len() as u32, 0)?;
        self.tandas[n] = Some(tanda);
        self.siguiente = (n + 1) % RANURAS;
        Ok(tanda)
    }
}
