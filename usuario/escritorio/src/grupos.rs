//! Los grupos: varias ventanas en el lugar de una, con pestañas. Solo la activa
//! está en el acomodo; las demás esperan escondidas.

use alloc::vec::Vec;

use aspecto::Pintura;

use crate::reglas::AspectoDeVentana;

/// Los colores del borde de la que está en un grupo, activo e inactivo. Sin poner, los
/// de todas.
#[derive(Clone, Debug, Default)]
pub struct BordesDeGrupo {
    pub grupo: [Option<Pintura>; 2],
    pub bloqueado: [Option<Pintura>; 2],
}

impl BordesDeGrupo {
    /// Va debajo de lo que digan las reglas.
    pub fn poner(&self, en: &mut AspectoDeVentana, en_grupo: bool, bloqueado: bool) {
        if !en_grupo {
            return;
        }
        let cual = if bloqueado { &self.bloqueado } else { &self.grupo };
        for (suyo, color) in [(&mut en.borde_activo, &cual[0]), (&mut en.borde_inactivo, &cual[1])] {
            if color.is_some() {
                suyo.clone_from(color);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Grupo {
    pub id: u32,
    pub miembros: Vec<u32>,
    pub activa: usize,
    /// No entra ni sale nadie.
    pub bloqueado: bool,
}

impl Grupo {
    pub fn nuevo(id: u32, primera: u32) -> Grupo {
        Grupo { id, miembros: alloc::vec![primera], activa: 0, bloqueado: false }
    }

    pub fn actual(&self) -> u32 {
        self.miembros[self.activa.min(self.miembros.len() - 1)]
    }

    pub fn lugar(&self, ventana: u32) -> Option<usize> {
        self.miembros.iter().position(|m| *m == ventana)
    }

    /// Mete una detrás de la activa o al final; no la activa.
    pub fn meter(&mut self, ventana: u32, tras_la_actual: bool) {
        let i = if tras_la_actual { self.activa + 1 } else { self.miembros.len() };
        self.miembros.insert(i.min(self.miembros.len()), ventana);
    }

    /// Saca una; la activa pasa a ser la de al lado.
    pub fn sacar(&mut self, ventana: u32) {
        let Some(i) = self.lugar(ventana) else { return };
        self.miembros.remove(i);
        if self.activa > i || self.activa >= self.miembros.len() {
            self.activa = self.activa.saturating_sub(1);
        }
    }

    /// La pestaña que sigue o la anterior, dando la vuelta.
    pub fn junto(&self, atras: bool) -> usize {
        let n = self.miembros.len().max(1);
        (self.activa + if atras { n - 1 } else { 1 }) % n
    }

    /// La activa cambia de lugar con la que sigue o la anterior.
    pub fn recorrer(&mut self, atras: bool) {
        let otra = self.junto(atras);
        self.miembros.swap(self.activa, otra);
        self.activa = otra;
    }
}
