//! La memoria que lee el controlador, siempre por debajo de 4 GiB (el `Dma` de
//! 32 bits rechaza lo que quede arriba en vez de recortarlo).
//!
//! `Pozo`: descriptores de tamaño fijo (QH, TD, ED…). `Bufer`: los datos de una
//! transferencia como lista de páginas, propios o fijados por quien llama.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::{Coherente, Dma, Tramo};
use controlador::{Causa, Fallo};

pub const PAGINA: usize = 4096;

/// Un descriptor de un `Pozo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desc(u32);

/// Bloques de un mismo tamaño que no cruzan una página.
pub struct Pozo {
    dma: Dma,
    tam: usize,
    paginas: Vec<Coherente>,
    libres: Vec<u32>,
    maximo: usize,
}

impl Pozo {
    /// `tam`: potencia de dos entre 16 y 4096. `maximo`: páginas como mucho.
    pub fn nuevo(dma: &Dma, tam: usize, maximo: usize) -> Pozo {
        let tam = tam.clamp(16, PAGINA).next_power_of_two();
        Pozo { dma: dma.clone(), tam, paginas: Vec::new(), libres: Vec::new(), maximo }
    }

    fn por_pagina(&self) -> usize {
        PAGINA / self.tam
    }

    /// Cuántos se pueden tomar todavía.
    pub fn disponibles(&self) -> usize {
        self.libres.len() + self.maximo.saturating_sub(self.paginas.len()) * self.por_pagina()
    }

    /// Un bloque en cero. `Causa::Lleno` al llegar al máximo.
    pub fn tomar(&mut self) -> Result<Desc, Fallo> {
        if self.libres.is_empty() {
            if self.paginas.len() >= self.maximo {
                return Err(Fallo::nuevo(Causa::Lleno, format!("no quedan descriptores de {} bytes", self.tam)));
            }
            let pagina = self.dma.coherente(PAGINA)?;
            let primero = (self.paginas.len() * self.por_pagina()) as u32;
            self.paginas.push(pagina);
            self.libres.extend((0..self.por_pagina() as u32).rev().map(|i| primero + i));
        }
        let Some(i) = self.libres.pop() else {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores"));
        };
        let d = Desc(i);
        self.limpiar(d);
        Ok(d)
    }

    pub fn soltar(&mut self, d: Desc) {
        self.libres.push(d.0);
    }

    fn lugar(&self, d: Desc) -> (&Coherente, usize) {
        let i = d.0 as usize;
        (&self.paginas[i / self.por_pagina()], i % self.por_pagina() * self.tam)
    }

    pub fn bus(&self, d: Desc) -> u32 {
        let (pagina, desde) = self.lugar(d);
        pagina.bus_en(desde) as u32
    }

    /// El descriptor que empieza en esa dirección de bus.
    pub fn por_bus(&self, bus: u32) -> Option<Desc> {
        let base = u64::from(bus) & !(PAGINA as u64 - 1);
        let n = self.paginas.iter().position(|p| p.bus() == base)?;
        let desde = (u64::from(bus) - base) as usize;
        (desde % self.tam == 0).then(|| Desc((n * self.por_pagina() + desde / self.tam) as u32))
    }

    /// La palabra `palabra` (de 32 bits).
    #[track_caller]
    pub fn leer(&self, d: Desc, palabra: usize) -> u32 {
        let (pagina, desde) = self.lugar(d);
        pagina.leer32(desde + palabra * 4)
    }

    #[track_caller]
    pub fn poner(&self, d: Desc, palabra: usize, valor: u32) {
        let (pagina, desde) = self.lugar(d);
        pagina.escribir(desde + palabra * 4, valor);
    }

    pub fn limpiar(&self, d: Desc) {
        let (pagina, desde) = self.lugar(d);
        pagina.poner_cero(desde, self.tam);
    }
}

/// Los datos de una transferencia: páginas que empiezan alineadas, en orden.
pub struct Bufer {
    /// Vacío si la memoria es de quien llama.
    trozos: Vec<Coherente>,
    paginas: Vec<u32>,
    largo: usize,
}

impl Bufer {
    pub fn vacio() -> Bufer {
        Bufer { trozos: Vec::new(), paginas: Vec::new(), largo: 0 }
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    /// Dirección de bus del byte `d`; 0 fuera del búfer.
    pub fn bus(&self, d: usize) -> u32 {
        self.paginas.get(d / PAGINA).map_or(0, |p| p + (d % PAGINA) as u32)
    }

    /// Cada trozo con la parte de `[desde, desde + largo)` que le toca.
    fn recorrer(&self, desde: usize, largo: usize, mut f: impl FnMut(&Coherente, usize, usize, usize)) {
        let (mut base, mut hecho) = (0usize, 0usize);
        for t in &self.trozos {
            let en = desde + hecho;
            if hecho < largo && en < base + t.largo() {
                let n = (base + t.largo() - en).min(largo - hecho);
                f(t, en - base, hecho, n);
                hecho += n;
            }
            base += t.largo();
        }
    }

    pub fn copiar_a(&self, desde: usize, datos: &[u8]) {
        self.recorrer(desde, datos.len(), |t, en, hecho, n| t.copiar_a(en, &datos[hecho..hecho + n]));
    }

    pub fn copiar_de(&self, desde: usize, destino: &mut [u8]) {
        self.recorrer(desde, destino.len(), |t, en, hecho, n| t.copiar_de(en, &mut destino[hecho..hecho + n]));
    }

    pub fn poner_cero(&self) {
        for t in &self.trozos {
            t.poner_cero(0, t.largo());
        }
    }
}

/// Tamaños que se guardan para volver a usar, y cuántos de cada uno: las
/// transferencias de interrupción se vuelven a encolar sin parar.
const CLASES: [(usize, usize); 3] = [(4096, 16), (16384, 8), (65536, 4)];

pub struct Reserva {
    dma: Dma,
    libres: [Vec<Coherente>; 3],
}

impl Reserva {
    pub fn nueva(dma: &Dma) -> Reserva {
        Reserva { dma: dma.clone(), libres: [Vec::new(), Vec::new(), Vec::new()] }
    }

    fn trozo(&mut self, largo: usize) -> Result<Coherente, Fallo> {
        if let Some(i) = CLASES.iter().position(|&(t, _)| largo <= t) {
            if let Some(c) = self.libres[i].pop() {
                return Ok(c);
            }
            return self.dma.coherente(CLASES[i].0);
        }
        self.dma.coherente(largo)
    }

    /// Memoria propia para `largo` bytes. Con `contiguo`, seguida en el bus;
    /// sin él, seguida de a 64 KiB.
    pub fn tomar(&mut self, largo: usize, contiguo: bool) -> Result<Bufer, Fallo> {
        let mut b = Bufer { trozos: Vec::new(), paginas: Vec::new(), largo };
        let mut queda = largo;
        while queda != 0 {
            let n = if contiguo { queda } else { queda.min(CLASES[2].0) };
            let trozo = self.trozo(n)?;
            for p in (0..trozo.largo()).step_by(PAGINA) {
                b.paginas.push(trozo.bus_en(p) as u32);
            }
            queda -= n;
            b.trozos.push(trozo);
        }
        Ok(b)
    }

    /// La memoria que fijó quien llama (`Datos::Fijados`).
    pub fn fijados(&self, tramos: &[Tramo], largo: usize) -> Result<Bufer, Fallo> {
        let mal = |texto| Fallo::nuevo(Causa::Argumento, texto);
        let mut b = Bufer { trozos: Vec::new(), paginas: Vec::new(), largo };
        let mut visto = 0usize;
        for t in tramos {
            if visto >= largo {
                break;
            }
            if visto % PAGINA != 0 || t.bus % PAGINA as u64 != 0 {
                return Err(mal(format!("un tramo fijado empieza en {:#x}, que no sigue por páginas enteras", t.bus)));
            }
            if t.bus.saturating_add(t.largo as u64) > 1 << 32 {
                return Err(mal(format!("un tramo fijado en {:#x} pasa de los 32 bits", t.bus)));
            }
            let n = t.largo.min(largo - visto);
            for p in (0..n).step_by(PAGINA) {
                b.paginas.push((t.bus + p as u64) as u32);
            }
            visto += n;
        }
        if visto < largo {
            return Err(mal(format!("los tramos fijados suman {} bytes y la transferencia es de {}", visto, largo)));
        }
        Ok(b)
    }

    pub fn devolver(&mut self, b: Bufer) {
        for t in b.trozos {
            if let Some(i) = CLASES.iter().position(|&(n, _)| t.largo() == n)
                && self.libres[i].len() < CLASES[i].1
            {
                self.libres[i].push(t);
            }
        }
    }
}
