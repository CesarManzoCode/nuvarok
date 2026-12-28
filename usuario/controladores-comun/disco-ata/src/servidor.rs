//! El controlador que ve el servicio `disco`, sobre cualquier `Chip`. Cada orden
//! se hace entera dentro de `encolar`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, FalloOrden, IdUnidad,
    Novedades, Orden, Reanudacion, Terminada, TipoUnidad, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::Dma;

use crate::unidad::{Unidad, identificar, serie_de};
use crate::{Chip, Clase};

pub struct Servidor<C: Chip> {
    chip: C,
    diario: Diario,
    unidades: Vec<Unidad>,
    novedades: Novedades,
    siguiente: IdUnidad,
    /// Cuánto avanza el número de una unidad a la siguiente.
    paso: IdUnidad,
}

impl<C: Chip> Servidor<C> {
    /// Mira todos los puertos y anuncia lo que haya.
    pub fn nuevo(chip: C, diario: Diario) -> Servidor<C> {
        Servidor::numerado(chip, diario, 1, 1)
    }

    /// Como `nuevo`, con las unidades `primera`, `primera + paso`…
    pub fn numerado(chip: C, diario: Diario, primera: IdUnidad, paso: IdUnidad) -> Servidor<C> {
        let mut s = Servidor { chip, diario, unidades: Vec::new(), novedades: Novedades::default(), siguiente: primera.max(1), paso: paso.max(1) };
        for p in 0..s.chip.puertos() {
            s.mirar(p);
        }
        s
    }

    /// Compara lo que hay en el puerto con la unidad anunciada.
    fn mirar(&mut self, puerto: usize) {
        let clase = match self.chip.detectar(puerto) {
            Ok(c) => c,
            Err(f) => {
                self.diario.avisar(format!("puerto {}: no se pudo reconocer: {}", puerto, f));
                Clase::Nada
            }
        };
        if let Some(i) = self.unidades.iter().position(|u| u.puerto == puerto) {
            let misma = clase != Clase::Nada
                && clase == self.unidades[i].clase
                && identificar(&mut self.chip, puerto, clase).is_ok_and(|c| serie_de(&c) == self.unidades[i].serie);
            // El reinicio le quitó lo programado.
            if misma && self.unidades[i].reponer(&mut self.chip).is_ok() {
                return;
            }
            self.retirar(i, "se desenchufó o dejó de contestar");
        }
        if clase == Clase::Nada {
            return;
        }
        let id = self.siguiente;
        match Unidad::crear(&mut self.chip, puerto, clase, id) {
            Ok(u) => {
                self.siguiente = self.siguiente.saturating_add(self.paso);
                self.diario.anotar(format!("puerto {}: {} ({} sectores)", puerto, u.info.modelo, u.info.sectores));
                self.novedades.cambios.push(CambioUnidad::Nueva { id, info: Box::new(u.info.clone()) });
                self.unidades.push(u);
            }
            Err(f) => self.diario.avisar(format!("puerto {}: hay un aparato que no se pudo tomar: {}", puerto, f)),
        }
    }

    fn retirar(&mut self, i: usize, motivo: &str) {
        let u = self.unidades.remove(i);
        self.diario.anotar(format!("puerto {}: se retira {}: {}", u.puerto, u.info.modelo, motivo));
        self.novedades.cambios.push(CambioUnidad::Retirada { id: u.id, motivo: String::from(motivo) });
    }

    pub(crate) fn tiene(&self, id: IdUnidad) -> bool {
        self.indice(id).is_some()
    }

    pub(crate) fn avisar(&mut self, linea: String) {
        self.diario.avisar(linea);
    }

    fn indice(&self, id: IdUnidad) -> Option<usize> {
        self.unidades.iter().position(|u| u.id == id)
    }
}

impl<C: Chip> Comun for Servidor<C> {
    fn describir(&self) -> String {
        let mut s = self.chip.describir();
        for u in &self.unidades {
            s.push_str(&format!("\npuerto {}: {} serie {} ({:?}), {} órdenes, {} errores", u.puerto, u.info.modelo, u.info.serie, u.clase, u.contadores.ordenes, u.contadores.errores));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.chip.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for u in &mut self.unidades {
            match u.vaciar(&mut self.chip) {
                Ok(()) => notas.push(format!("puerto {}: caché en el disco", u.puerto)),
                Err(f) => notas.push(format!("puerto {}: no se pudo vaciar la caché: {}", u.puerto, f)),
            }
        }
        notas.extend(self.chip.suspender());
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let retomado = self.chip.reanudar()?;
        let mut notas = Vec::new();
        let mut i = 0;
        while i < self.unidades.len() {
            match self.unidades[i].reponer(&mut self.chip) {
                Ok(()) => {
                    notas.push(format!("puerto {}: repuesto", self.unidades[i].puerto));
                    i += 1;
                }
                Err(f) => {
                    notas.push(format!("puerto {}: {}", self.unidades[i].puerto, f));
                    self.retirar(i, "no volvió tras dormir");
                }
            }
        }
        // Lo que se enchufó mientras dormía.
        for p in 0..self.chip.puertos() {
            if !self.unidades.iter().any(|u| u.puerto == p) {
                self.mirar(p);
            }
        }
        Ok(Reanudacion { retomado, perdidas: 0, notas })
    }
}

impl<C: Chip> ControladorAlmacenamiento for Servidor<C> {
    fn dma(&self) -> Option<Dma> {
        None
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        let Orden { id, unidad, que, mut datos, plazo_ms } = orden;
        let resultado = match self.indice(unidad) {
            None => Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")),
            Some(i) => {
                let r = self.unidades[i].ejecutar(&mut self.chip, &que, &mut datos, plazo_ms);
                // Una cortada deja al aparato a medias: hay que reiniciarlo.
                if let Err(f) = &r
                    && matches!(f.clase, ClaseFallo::Plazo | ClaseFallo::Enlace | ClaseFallo::Ausente | ClaseFallo::Cancelada)
                    && !self.chip.corte().is_some_and(|c| c.termina())
                {
                    let puerto = self.unidades[i].puerto;
                    self.mirar(puerto);
                }
                r
            }
        };
        self.novedades.terminadas.push(Terminada { id, resultado, datos });
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {}

    fn revisar(&mut self) {
        if self.chip.ausente() {
            while !self.unidades.is_empty() {
                self.retirar(0, "el controlador ya no está");
            }
            return;
        }
        for p in self.chip.cambios() {
            self.mirar(p);
        }
        for u in &mut self.unidades {
            let removible = u.info.tipo == TipoUnidad::Optica || u.info.sabe(sabe::REMOVIBLE);
            if removible && u.revisar_medio(&mut self.chip) {
                self.novedades.cambios.push(CambioUnidad::Cambio { id: u.id, info: Box::new(u.info.clone()) });
            }
        }
    }

    fn espera_ms(&self) -> u32 {
        2000
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    fn atiende_suspendido(&self) -> bool {
        true
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let i = self.indice(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.unidades[i].reponer(&mut self.chip).map_err(|f| Fallo::protocolo(f.texto))
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let i = self.indice(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.unidades[i].ahorrar(&mut self.chip, cuanto).map_err(|f| Fallo::protocolo(f.texto))
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        for p in 0..self.chip.puertos() {
            self.mirar(p);
        }
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.indice(id).map(|i| self.unidades[i].contadores.clone()).unwrap_or_default()
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.indice(id).map(|i| self.unidades[i].registro.clone()).unwrap_or_default()
    }
}
