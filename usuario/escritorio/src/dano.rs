//! Lo que cambió desde el último cuadro, en rectángulos que no se pisan.

use alloc::vec::Vec;

use dibujo::Rect;

/// Con más rectángulos que estos se juntan todos en uno.
const MAXIMO: usize = 12;

#[derive(Clone, Debug, Default)]
pub struct Danos {
    zonas: Vec<Rect>,
    limite: Rect,
}

fn area(r: &Rect) -> i64 {
    i64::from(r.ancho) * i64::from(r.alto)
}

impl Danos {
    pub fn nuevos(ancho: i32, alto: i32) -> Danos {
        Danos { zonas: Vec::with_capacity(MAXIMO + 1), limite: Rect::nuevo(0, 0, ancho, alto) }
    }

    pub fn zonas(&self) -> &[Rect] {
        &self.zonas
    }

    pub fn vacio(&self) -> bool {
        self.zonas.is_empty()
    }

    pub fn limpiar(&mut self) {
        self.zonas.clear();
    }

    pub fn todo(&mut self) {
        self.zonas.clear();
        self.zonas.push(self.limite);
    }

    pub fn agregar(&mut self, r: Rect) {
        let mut r = r.cruzar(&self.limite);
        if r.vacio() {
            return;
        }
        // Se junta con lo que pise (o casi): dibujar dos veces cuesta más.
        let mut i = 0;
        while i < self.zonas.len() {
            let z = self.zonas[i];
            let junto = r.unir(&z);
            if !r.cruzar(&z).vacio() || area(&junto) <= area(&r) + area(&z) {
                r = junto;
                self.zonas.swap_remove(i);
                i = 0;
            } else {
                i += 1;
            }
        }
        self.zonas.push(r);
        if self.zonas.len() > MAXIMO {
            let junto = self.zonas.iter().fold(Rect::default(), |a, b| a.unir(b));
            self.zonas.clear();
            self.zonas.push(junto);
        }
    }

    pub fn sumar(&mut self, otros: &Danos) {
        for z in &otros.zonas {
            self.agregar(*z);
        }
    }

    pub fn toca(&self, r: Rect) -> bool {
        self.zonas.iter().any(|z| !z.cruzar(&r).vacio())
    }
}
