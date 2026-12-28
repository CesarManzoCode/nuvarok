//! La MMU propia del IPU6: tablas de dos niveles que traducen las direcciones
//! que usa el bloque a las direcciones de bus. Lo que no está mapeado cae en
//! una página de descarte, porque el DMA lee por adelantado.

use alloc::vec::Vec;

use controlador::pci::dma::Tramo;
use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Causa, Fallo};

const PAGINA: usize = 4096;
const ENTRADAS: usize = 1024;

const INVALIDAR: usize = 0x00;
const TABLA: usize = 0x04;
const INFO: usize = 0x08;
const INFO_IOSF: u32 = 1 << 9;

/// Una de las unidades de traducción de un subsistema.
pub struct Unidad {
    base: usize,
    info: u32,
    /// Bloques que reserva cada flujo del primer nivel.
    l1: &'static [u8],
    /// Cuántos flujos del segundo nivel (de 2 bloques cada uno).
    l2: usize,
    registro_l2: usize,
}

const fn unidad(base: usize, info: u32, l1: &'static [u8], l2: usize, registro_l2: usize) -> Unidad {
    Unidad { base, info, l1, l2, registro_l2 }
}

const REGISTRO_L1: usize = 0x0c;

pub const ENTRADA: [Unidad; 3] = [
    unidad(0x2e0000, INFO_IOSF, &[3, 8, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1], 16, 0x4c),
    unidad(0x2e0500, 0, &[2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 4], 16, 0x4c),
    unidad(0x2e0a00, 0, &[], 0, 0x4c),
];

/// La del procesador de imagen: solo se usa para que el firmware se autentique.
pub const PROCESO: [Unidad; 4] = [
    unidad(0x1b0000, INFO_IOSF, &[2; 16], 16, 0x4c),
    unidad(
        0x1b0700,
        0,
        &[1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 10, 5, 4, 14, 6, 4, 14, 6, 4, 8, 4, 2, 1, 1, 1, 1, 14],
        32,
        0x8c,
    ),
    unidad(0x1b0e00, 0, &[1, 4, 4, 4, 4, 16, 8, 4, 32, 16, 16, 2, 2, 2, 1, 12], 16, 0x4c),
    unidad(0x1b1500, 0, &[], 0, 0x4c),
];

pub struct Mmu {
    unidades: &'static [Unidad],
    raiz: Coherente,
    descarte: Coherente,
    /// La tabla a la que apuntan las entradas sin hoja: vive mientras la raíz.
    _vacia: Coherente,
    hojas: Vec<Option<Coherente>>,
    siguiente: u32,
}

fn marco(bus: u64) -> u32 {
    (bus >> 12) as u32
}

fn llenar(tabla: &Coherente, valor: u32) {
    for i in 0..ENTRADAS {
        tabla.escribir(i * 4, valor);
    }
    tabla.vaciar_cache(0, PAGINA);
}

impl Mmu {
    pub fn nueva(dma: &Dma, unidades: &'static [Unidad]) -> Result<Mmu, Fallo> {
        let descarte = dma.coherente(PAGINA)?;
        let vacia = dma.coherente(PAGINA)?;
        llenar(&vacia, marco(descarte.bus()));
        let raiz = dma.coherente(PAGINA)?;
        llenar(&raiz, marco(vacia.bus()));
        let mut hojas = Vec::new();
        hojas.resize_with(ENTRADAS, || None);
        // Desde 16 MiB: un puntero nulo o pequeño no cae en nada mapeado.
        Ok(Mmu { unidades, raiz, descarte, _vacia: vacia, hojas, siguiente: 0x0100_0000 })
    }

    /// El marco de la tabla raíz, para quien pone las unidades por su cuenta.
    pub fn raiz(&self) -> u32 {
        marco(self.raiz.bus())
    }

    /// Pone las tablas en las unidades, que se pierden al apagar el subsistema.
    pub fn encender(&self, regs: &Registros) {
        for u in self.unidades {
            regs.escribir32(u.base + TABLA, marco(self.raiz.bus()));
            regs.escribir32(u.base + INFO, u.info);
            let mut bloque = 0u32;
            for (i, largo) in u.l1.iter().enumerate() {
                regs.escribir32(u.base + REGISTRO_L1 + 4 * i, bloque);
                bloque = bloque.saturating_add(u32::from(*largo));
            }
            for i in 0..u.l2 {
                regs.escribir32(u.base + u.registro_l2 + 4 * i, 2 * i as u32);
            }
        }
        self.invalidar(regs);
    }

    pub fn invalidar(&self, regs: &Registros) {
        for u in self.unidades {
            regs.escribir32(u.base + INVALIDAR, u32::MAX);
        }
    }

    fn poner(&mut self, dma: &Dma, direccion: u32, valor: u32) -> Result<(), Fallo> {
        let raiz = (direccion >> 22) as usize;
        let hoja = (direccion >> 12) as usize % ENTRADAS;
        let Some(lugar) = self.hojas.get_mut(raiz) else {
            return Err(Fallo::nuevo(Causa::Argumento, "la dirección no cabe en la MMU del IPU6"));
        };
        if lugar.is_none() {
            let nueva = dma.coherente(PAGINA)?;
            llenar(&nueva, marco(self.descarte.bus()));
            self.raiz.escribir(raiz * 4, marco(nueva.bus()));
            self.raiz.vaciar_cache(raiz * 4, 4);
            *lugar = Some(nueva);
        }
        if let Some(t) = lugar {
            t.escribir(hoja * 4, valor);
            t.vaciar_cache(hoja * 4, 4);
        }
        Ok(())
    }

    /// Mapea los tramos seguidos y da la dirección que ve el IPU. Deja una
    /// página de descarte entre un mapeo y el siguiente.
    pub fn mapear(&mut self, dma: &Dma, tramos: &[Tramo]) -> Result<u32, Fallo> {
        let inicio = self.siguiente;
        let mut direccion = inicio;
        let lleno = || Fallo::nuevo(Causa::Lleno, "se acabaron las direcciones de la MMU del IPU6");
        for t in tramos {
            let mut d = 0;
            while d < t.largo {
                self.poner(dma, direccion, marco(t.bus.saturating_add(d as u64)))?;
                direccion = direccion.checked_add(PAGINA as u32).ok_or_else(lleno)?;
                d += PAGINA;
            }
        }
        self.siguiente = direccion.checked_add(PAGINA as u32).ok_or_else(lleno)?;
        Ok(inicio)
    }

    /// Como `mapear`, pero en una ventana aparte del reparto general: desde
    /// `*direccion` y sin pasar de `limite`. Deja `*direccion` donde acaba.
    pub fn mapear_en(&mut self, dma: &Dma, direccion: &mut u32, limite: u32, tramos: &[Tramo]) -> Result<u32, Fallo> {
        let largo = tramos.iter().fold(PAGINA as u64, |l, t| l.saturating_add(t.largo.next_multiple_of(PAGINA) as u64));
        if u64::from(*direccion).saturating_add(largo) > u64::from(limite) {
            return Err(Fallo::nuevo(Causa::Lleno, "los búferes no caben en la ventana de su flujo"));
        }
        let general = core::mem::replace(&mut self.siguiente, *direccion);
        let r = self.mapear(dma, tramos);
        *direccion = core::mem::replace(&mut self.siguiente, general);
        r
    }

    /// Deshace los mapeos de `desde` a `hasta`: vuelven a la página de descarte.
    pub fn quitar(&mut self, dma: &Dma, desde: u32, hasta: u32) {
        let descarte = marco(self.descarte.bus());
        let mut direccion = desde;
        while direccion < hasta {
            // Las hojas de este rango ya existen: no puede fallar.
            let _ = self.poner(dma, direccion, descarte);
            let Some(d) = direccion.checked_add(PAGINA as u32) else { break };
            direccion = d;
        }
    }
}
