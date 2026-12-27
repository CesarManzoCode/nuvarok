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

/// Lo que cambió en todas las pantallas, en coordenadas del plano.
#[derive(Clone, Debug, Default)]
pub struct DanosDelPlano {
    /// Los de la principal, cuya esquina es la del plano.
    pub principal: Danos,
    /// El lugar de cada una de las demás y sus daños, desde su esquina.
    pub otras: Vec<(Rect, Danos)>,
}

impl DanosDelPlano {
    pub fn nuevos(ancho: i32, alto: i32) -> DanosDelPlano {
        DanosDelPlano { principal: Danos::nuevos(ancho, alto), otras: Vec::new() }
    }

    pub fn vacio(&self) -> bool {
        self.principal.vacio() && self.otras.iter().all(|o| o.1.vacio())
    }

    pub fn todo(&mut self) {
        self.principal.todo();
        self.otras.iter_mut().for_each(|o| o.1.todo());
    }

    pub fn agregar(&mut self, r: Rect) {
        self.principal.agregar(r);
        for (lugar, d) in &mut self.otras {
            d.agregar(Rect::nuevo(r.x - lugar.x, r.y - lugar.y, r.ancho, r.alto));
        }
    }

    /// Dónde están las demás pantallas; quedan enteras por dibujar.
    pub fn poner_otras(&mut self, lugares: &[Rect]) {
        self.otras = lugares.iter().map(|r| (*r, Danos::nuevos(r.ancho, r.alto))).collect();
        self.otras.iter_mut().for_each(|o| o.1.todo());
    }
}
