//! Lo que cambió desde el último cuadro, en rectángulos que no se pisan.

use alloc::vec::Vec;
use core::panic::Location;

use biblioteca::medir;
use dibujo::Rect;

/// Con más rectángulos que estos se juntan todos en uno.
const MAXIMO: usize = 48;

/// Los cambios de una sola cosa que se recuerdan aparte.
const SUYOS: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct Danos {
    zonas: Vec<Rect>,
    /// De ellas, lo que puede venir de cualquier parte.
    de_todos: Vec<Rect>,
    /// Y lo que cambió dentro de una ventana, una capa o una hija: solo lo notan
    /// las que están encima.
    suyos: Vec<(u64, Rect)>,
    limite: Rect,
    /// Mientras se mide: cuándo cambió lo primero (0 = nada) y dónde del código se dijo
    /// lo más grande, con su área.
    desde: i64,
    motivo: Option<(&'static Location<'static>, i64)>,
}

fn area(r: &Rect) -> i64 {
    i64::from(r.ancho) * i64::from(r.alto)
}

/// Mete `r` entre `zonas`, junto con lo que pise.
fn juntar(zonas: &mut Vec<Rect>, mut r: Rect) {
    // Se junta con lo que pise (o casi): dibujar dos veces cuesta más.
    let mut i = 0;
    while i < zonas.len() {
        let z = zonas[i];
        let junto = r.unir(&z);
        if !r.cruzar(&z).vacio() || area(&junto) <= area(&r) + area(&z) {
            r = junto;
            zonas.swap_remove(i);
            i = 0;
        } else {
            i += 1;
        }
    }
    zonas.push(r);
    if zonas.len() > MAXIMO {
        let junto = zonas.iter().fold(Rect::default(), |a, b| a.unir(b));
        zonas.clear();
        zonas.push(junto);
    }
}

impl Danos {
    pub fn nuevos(ancho: i32, alto: i32) -> Danos {
        Danos { limite: Rect::nuevo(0, 0, ancho, alto), ..Danos::default() }
    }

    pub fn zonas(&self) -> &[Rect] {
        &self.zonas
    }

    pub fn vacio(&self) -> bool {
        self.zonas.is_empty()
    }

    pub fn limpiar(&mut self) {
        self.vaciar();
        (self.desde, self.motivo) = (0, None);
    }

    fn vaciar(&mut self) {
        self.zonas.clear();
        self.de_todos.clear();
        self.suyos.clear();
    }

    /// Cuándo cambió lo primero que hay, si se mide.
    pub fn desde(&self) -> i64 {
        self.desde
    }

    /// Dónde se dijo que había cambiado lo más grande de lo que hay, si se mide.
    pub fn motivo(&self) -> Option<&'static Location<'static>> {
        self.motivo.map(|m| m.0)
    }

    fn apuntar(&mut self, quien: &'static Location<'static>, r: &Rect) {
        let ahora = medir::ahora();
        if ahora == 0 {
            return;
        }
        if self.desde == 0 {
            self.desde = ahora;
        }
        let area = area(r);
        if self.motivo.is_none_or(|m| area > m.1) {
            self.motivo = Some((quien, area));
        }
    }

    #[track_caller]
    pub fn todo(&mut self) {
        let limite = self.limite;
        self.apuntar(Location::caller(), &limite);
        self.vaciar();
        self.zonas.push(self.limite);
        self.de_todos.push(self.limite);
    }

    #[track_caller]
    pub fn agregar(&mut self, r: Rect) {
        let r = r.cruzar(&self.limite);
        if !r.vacio() {
            self.apuntar(Location::caller(), &r);
            juntar(&mut self.zonas, r);
            juntar(&mut self.de_todos, r);
        }
    }

    /// Como `agregar`, para algo que cambió solo dentro de `id`.
    #[track_caller]
    pub fn agregar_de(&mut self, id: u64, r: Rect) {
        let r = r.cruzar(&self.limite);
        if r.vacio() {
            return;
        }
        self.apuntar(Location::caller(), &r);
        if self.suyos.len() >= SUYOS {
            return self.agregar(r);
        }
        juntar(&mut self.zonas, r);
        self.suyos.push((id, r));
    }

    /// Junta lo que hay que copiar; de quién es ya no importa.
    pub fn sumar(&mut self, otros: &Danos) {
        for z in &otros.zonas {
            juntar(&mut self.zonas, *z);
        }
    }

    /// Si cambió algo en `r` de lo que está `debajo`, o no se sabe de quién es.
    pub fn toca(&self, r: Rect, debajo: impl Fn(u64) -> bool) -> bool {
        self.de_todos.iter().any(|z| !z.cruzar(&r).vacio())
            || self.suyos.iter().any(|(id, z)| !z.cruzar(&r).vacio() && debajo(*id))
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

    // Con `for`: en una función sin nombre se perdería quién llama.
    #[track_caller]
    pub fn todo(&mut self) {
        self.principal.todo();
        for o in &mut self.otras {
            o.1.todo();
        }
    }

    #[track_caller]
    pub fn agregar(&mut self, r: Rect) {
        self.principal.agregar(r);
        for (lugar, d) in &mut self.otras {
            d.agregar(Rect::nuevo(r.x - lugar.x, r.y - lugar.y, r.ancho, r.alto));
        }
    }

    /// Lo que cambió solo dentro de esa ventana, capa o hija.
    #[track_caller]
    pub fn agregar_de(&mut self, id: u64, r: Rect) {
        self.principal.agregar_de(id, r);
        for (lugar, d) in &mut self.otras {
            d.agregar_de(id, Rect::nuevo(r.x - lugar.x, r.y - lugar.y, r.ancho, r.alto));
        }
    }

    /// Dónde están las demás pantallas; quedan enteras por dibujar.
    pub fn poner_otras(&mut self, lugares: &[Rect]) {
        self.otras = lugares.iter().map(|r| (*r, Danos::nuevos(r.ancho, r.alto))).collect();
        self.otras.iter_mut().for_each(|o| o.1.todo());
    }
}
