//! Varios NVMe vistos como un controlador. El número de cada unidad lleva de
//! qué aparato es: `MARCA | aparato << 24 | número propio`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, FalloOrden, IdUnidad, Novedades, Orden,
    Reanudacion, Terminada,
};
use controlador::pci::{Dma, Vectores};
use controlador::Fallo;
use nvme::Nvme;

/// Distingue estas unidades de las del chip que las contiene.
pub const MARCA: IdUnidad = 0x8000_0000;
const LOCAL: IdUnidad = 0x00ff_ffff;

struct Hijo {
    nvme: Nvme,
    /// El aviso del grupo por el que llega; `None` si se sondea.
    vector: Option<u32>,
    en_curso: u32,
}

pub struct Grupo {
    hijos: Vec<Hijo>,
    vectores: Option<Vectores>,
    novedades: Novedades,
}

fn afuera(hijo: usize, local: IdUnidad) -> IdUnidad {
    MARCA | (hijo as u32 & 0x7f) << 24 | local & LOCAL
}

impl Grupo {
    /// `vectores`: los del chip, que se confirman tras atender cada aviso.
    pub fn nuevo(vectores: Option<Vectores>) -> Grupo {
        Grupo { hijos: Vec::new(), vectores, novedades: Novedades::default() }
    }

    /// Suma un NVMe ya abierto.
    pub fn sumar(&mut self, nvme: Nvme, vector: Option<u32>) {
        self.hijos.push(Hijo { nvme, vector, en_curso: 0 });
        self.recoger(self.hijos.len() - 1);
    }

    pub fn vacio(&self) -> bool {
        self.hijos.is_empty()
    }

    /// Si la unidad es de este grupo.
    pub fn es_suya(id: IdUnidad) -> bool {
        id & MARCA != 0
    }

    fn hijo_de(&self, id: IdUnidad) -> Option<usize> {
        let i = (id >> 24 & 0x7f) as usize;
        (Grupo::es_suya(id) && i < self.hijos.len()).then_some(i)
    }

    /// Pasa lo que tenga el hijo, con los números de afuera.
    fn recoger(&mut self, i: usize) {
        let Some(h) = self.hijos.get_mut(i) else { return };
        let n = h.nvme.novedades();
        h.en_curso = h.en_curso.saturating_sub(n.terminadas.len() as u32);
        self.novedades.terminadas.extend(n.terminadas);
        for mut c in n.cambios {
            match &mut c {
                CambioUnidad::Nueva { id, info } | CambioUnidad::Cambio { id, info } => {
                    *id = afuera(i, *id);
                    info.lugar.puerto = i as u32;
                }
                CambioUnidad::Retirada { id, .. } => *id = afuera(i, *id),
            }
            self.novedades.cambios.push(c);
        }
    }
}

impl Comun for Grupo {
    fn describir(&self) -> String {
        let mut s = format!("{} NVMe escondidos", self.hijos.len());
        for (i, h) in self.hijos.iter().enumerate() {
            s.push_str(&format!("\n{}: {}", i, h.nvme.describir()));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        let mut lineas = Vec::new();
        for (i, h) in self.hijos.iter().enumerate() {
            lineas.extend(h.nvme.diario().into_iter().map(|l| format!("NVMe {}: {}", i, l)));
        }
        lineas
    }

    fn ausente(&self) -> bool {
        !self.hijos.is_empty() && self.hijos.iter().all(|h| h.nvme.ausente())
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.hijos.len() {
            notas.extend(self.hijos[i].nvme.suspender());
            self.recoger(i);
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut total = Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() };
        for i in 0..self.hijos.len() {
            match self.hijos[i].nvme.reanudar() {
                Ok(r) => {
                    total.retomado &= r.retomado;
                    total.perdidas += r.perdidas;
                    total.notas.extend(r.notas);
                }
                // Uno que no vuelve no deja sin los demás.
                Err(f) => {
                    total.retomado = false;
                    total.notas.push(format!("NVMe {}: no volvió: {}", i, f));
                }
            }
            self.recoger(i);
        }
        Ok(total)
    }
}

impl ControladorAlmacenamiento for Grupo {
    fn dma(&self) -> Option<Dma> {
        self.hijos.first().and_then(|h| h.nvme.dma())
    }

    fn encolar(&mut self, mut orden: Orden) -> Result<(), Orden> {
        let afuera = orden.unidad;
        let Some(i) = self.hijo_de(afuera) else {
            let f = FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está");
            self.novedades.terminadas.push(Terminada { id: orden.id, resultado: Err(f), datos: orden.datos });
            return Ok(());
        };
        orden.unidad = afuera & LOCAL;
        if let Err(mut o) = self.hijos[i].nvme.encolar(orden) {
            o.unidad = afuera;
            return Err(o);
        }
        self.hijos[i].en_curso += 1;
        self.recoger(i);
        Ok(())
    }

    fn empujar(&mut self) {
        for h in &mut self.hijos {
            h.nvme.empujar();
        }
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) {
        for i in 0..self.hijos.len() {
            if self.hijos[i].vector == Some(numero) {
                // Con un solo vector, para el NVMe es siempre el 0.
                self.hijos[i].nvme.atender(0, paquete);
                self.recoger(i);
            }
        }
        if let Some(v) = &self.vectores {
            // Uno que no se deja confirmar lo cubre el sondeo de `revisar`.
            let _ = v.confirmar(numero);
        }
    }

    fn revisar(&mut self) {
        for i in 0..self.hijos.len() {
            self.hijos[i].nvme.revisar();
            self.recoger(i);
        }
    }

    fn espera_ms(&self) -> u32 {
        let de_hijos = self.hijos.iter().map(|h| h.nvme.espera_ms()).min().unwrap_or(1000);
        // Sin interrupciones hay que mirar seguido mientras haya algo en vuelo.
        if self.hijos.iter().any(|h| h.vector.is_none() && h.en_curso > 0) { 1 } else { de_hijos }
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        let mut ultimo = Fallo::ausente("la orden");
        for i in 0..self.hijos.len() {
            match self.hijos[i].nvme.cancelar(id) {
                Ok(()) => {
                    self.recoger(i);
                    return Ok(());
                }
                Err(f) => ultimo = f,
            }
        }
        Err(ultimo)
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let i = self.hijo_de(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let r = self.hijos[i].nvme.reiniciar_unidad(id & LOCAL);
        self.recoger(i);
        r
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let i = self.hijo_de(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let r = self.hijos[i].nvme.ahorrar(id & LOCAL, cuanto);
        self.recoger(i);
        r
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        for i in 0..self.hijos.len() {
            self.hijos[i].nvme.buscar()?;
            self.recoger(i);
        }
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.hijo_de(id).map(|i| self.hijos[i].nvme.contadores(id & LOCAL)).unwrap_or_default()
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.hijo_de(id).map(|i| self.hijos[i].nvme.registro(id & LOCAL)).unwrap_or_default()
    }
}
