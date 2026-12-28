//! Memoria que lee y escribe el aparato.
//!
//! Cada aparato tiene su dominio en la IOMMU: solo alcanza lo que se fija en él,
//! en la dirección de bus que devuelve el núcleo, que no tiene por qué ser la
//! física. `Dma` lo guarda y reparte:
//! - `coherente`: contigua y en cero. Para anillos y para lo que quepa en un
//!   bloque. Las direcciones de un bloque van seguidas.
//! - `tramos`: memoria grande sin exigir que sea contigua, con la lista de
//!   tramos seguidos que ve el aparato (listas dispersas).
//!
//! En x86-64 el DMA de PCIe ve la caché del procesador: no hay que vaciarla.
//! Sí importa el orden: `publicar` antes de darle al aparato lo escrito y
//! `recoger` después de ver que terminó. Un aparato que no espía la caché (audio
//! con ese atributo) necesita además `vaciar_cache`.

use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::asm;
use core::ptr;
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use nv::interfaz::{CONTIGUA_BAJA, CONTIGUA_BAJA_2G, FIJAR_CONTIGUO, mapeo};
use nv::{Aparato, DominioDma, Fijacion, Memoria};

use crate::fallo::{Causa, Con, Fallo};

const PAGINA: usize = 4096;

/// El dominio DMA de un aparato.
#[derive(Clone)]
pub struct Dma {
    dominio: Arc<DominioDma>,
    /// Bits de dirección que sabe usar el aparato.
    bits: u32,
}

fn a_paginas(largo: usize) -> Result<usize, Fallo> {
    if largo == 0 {
        return Err(Fallo::nuevo(Causa::Argumento, "se pidieron 0 bytes de memoria DMA"));
    }
    largo
        .checked_next_multiple_of(PAGINA)
        .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} bytes de memoria DMA", largo)))
}

impl Dma {
    /// `bits`: cuántos bits de dirección admite el aparato (32, 48, 64…). Lo que
    /// el núcleo entregue más arriba se rechaza en vez de truncarse.
    pub fn nuevo(aparato: &Aparato, bits: u32) -> Result<Dma, Fallo> {
        Ok(Dma { dominio: Arc::new(aparato.dominio_dma().con("AparatoDominioDma")?), bits })
    }

    /// Sobre un dominio que otro servicio entregó (`remoto::virtio`).
    pub fn de(dominio: DominioDma, bits: u32) -> Dma {
        Dma { dominio: Arc::new(dominio), bits }
    }

    pub fn bits(&self) -> u32 {
        self.bits
    }

    pub fn dominio(&self) -> &DominioDma {
        &self.dominio
    }

    /// Sin IOMMU la dirección de bus es la física: al aparato que no llega a toda
    /// la memoria se le pide por debajo de 4 GiB, y al de 31 bits por debajo de
    /// 2 GiB.
    fn zona(&self) -> u32 {
        match self.bits {
            31 => CONTIGUA_BAJA_2G,
            ..40 => CONTIGUA_BAJA,
            _ => 0,
        }
    }

    fn alcanza(&self, bus: u64, largo: u64) -> Result<(), Fallo> {
        let ultimo = bus.saturating_add(largo.saturating_sub(1));
        if self.bits < 64 && ultimo >> self.bits != 0 {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("la memoria DMA quedó en {:#x} y el aparato solo llega a {} bits", ultimo, self.bits),
            ));
        }
        Ok(())
    }

    /// Un bloque contiguo en cero de al menos `largo` bytes, alineado a página.
    pub fn coherente(&self, largo: usize) -> Result<Coherente, Fallo> {
        let largo = a_paginas(largo)?;
        let memoria = Memoria::contigua(&self.dominio, largo as u64, self.zona()).con(&format!("MemoriaContigua({} bytes)", largo))?;
        let mut bus = [0u64; 1];
        let fijacion = self
            .dominio
            .fijar(&memoria, 0, largo as u64, mapeo::LEER | mapeo::ESCRIBIR, FIJAR_CONTIGUO, &mut bus)
            .con(&format!("DominioFijar({} bytes contiguos)", largo))?;
        self.alcanza(bus[0], largo as u64)?;
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear de la memoria DMA")?;
        Ok(Coherente { direccion, largo, bus: bus[0], _fijacion: fijacion, _memoria: memoria })
    }

    /// Fija memoria que ya existe (la de un cliente, por ejemplo) y da sus tramos.
    /// `permisos`: `mapeo::LEER` si el aparato la lee y `mapeo::ESCRIBIR` si la
    /// escribe. El rango va en páginas enteras.
    pub fn fijar(&self, memoria: &Memoria, desplazamiento: u64, largo: usize, permisos: u32) -> Result<Fijada, Fallo> {
        if desplazamiento % PAGINA as u64 != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la memoria DMA empieza en {:#x}, que no es una página", desplazamiento)));
        }
        let largo = a_paginas(largo)?;
        let mut paginas = Vec::new();
        paginas.try_reserve_exact(largo / PAGINA).map_err(|_| Fallo::sistema("la lista de páginas DMA", nv::Error::SinMemoria))?;
        paginas.resize(largo / PAGINA, 0u64);
        let fijacion = self
            .dominio
            .fijar(memoria, desplazamiento, largo as u64, permisos, 0, &mut paginas)
            .con(&format!("DominioFijar({} bytes)", largo))?;
        let mut tramos: Vec<Tramo> = Vec::new();
        for bus in paginas {
            self.alcanza(bus, PAGINA as u64)?;
            match tramos.last_mut() {
                Some(t) if t.bus.checked_add(t.largo as u64) == Some(bus) => t.largo += PAGINA,
                _ => tramos.push(Tramo { bus, largo: PAGINA }),
            }
        }
        Ok(Fijada { tramos, _fijacion: fijacion })
    }

    /// Memoria nueva en cero, sin exigir que sea contigua (a un aparato de
    /// menos de 40 bits se le da contigua, que es la que se puede pedir baja).
    pub fn tramos(&self, largo: usize) -> Result<Tramos, Fallo> {
        let largo = a_paginas(largo)?;
        let memoria = if self.zona() == 0 {
            Memoria::crear(largo as u64).con(&format!("MemoriaCrear({} bytes)", largo))?
        } else {
            Memoria::contigua(&self.dominio, largo as u64, self.zona()).con(&format!("MemoriaContigua({} bytes en memoria baja)", largo))?
        };
        let fijada = self.fijar(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear de la memoria DMA")?;
        Ok(Tramos { direccion, largo, fijada, memoria })
    }
}

/// Un trozo seguido en el bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tramo {
    pub bus: u64,
    pub largo: usize,
}

/// Parte la lista en trozos de `maximo` bytes como mucho que no crucen un
/// múltiplo de `frontera` (0 = da igual), que es como las piden los aparatos.
pub fn partir(tramos: &[Tramo], maximo: usize, frontera: u64) -> Vec<Tramo> {
    let maximo = maximo.max(1);
    let mut lista = Vec::new();
    for t in tramos {
        let (mut bus, mut queda) = (t.bus, t.largo);
        while queda != 0 {
            let mut n = queda.min(maximo);
            if frontera != 0 {
                n = n.min(usize::try_from(frontera - bus % frontera).unwrap_or(usize::MAX));
            }
            lista.push(Tramo { bus, largo: n });
            bus = bus.wrapping_add(n as u64);
            queda -= n;
        }
    }
    lista
}

/// Memoria ajena que el aparato alcanza mientras esto viva.
pub struct Fijada {
    tramos: Vec<Tramo>,
    _fijacion: Fijacion,
}

impl Fijada {
    pub fn tramos(&self) -> &[Tramo] {
        &self.tramos
    }
}

/// Un bloque contiguo compartido con el aparato.
pub struct Coherente {
    direccion: usize,
    largo: usize,
    bus: u64,
    _fijacion: Fijacion,
    _memoria: Memoria,
}

/// Memoria compartida con el aparato que no tiene por qué ser contigua.
pub struct Tramos {
    direccion: usize,
    largo: usize,
    fijada: Fijada,
    memoria: Memoria,
}

impl Coherente {
    /// Dirección de bus del comienzo.
    pub fn bus(&self) -> u64 {
        self.bus
    }

    /// La memoria, para compartirla con otro proceso.
    pub fn memoria(&self) -> &Memoria {
        &self._memoria
    }

    /// Dirección de bus del byte `d`.
    #[track_caller]
    pub fn bus_en(&self, d: usize) -> u64 {
        assert!(d <= self.largo, "{:#x} se sale de un bloque DMA de {:#x} bytes", d, self.largo);
        self.bus + d as u64
    }

    /// Dirección física de los `largo` bytes desde `d` (página entera), para lo
    /// que `aparato` lee sin pasar por la IOMMU.
    pub fn fisica_en(&self, aparato: &Aparato, d: usize, largo: usize) -> Result<u64, Fallo> {
        aparato.direccion_fisica(&self._memoria, d as u64, largo as u64).con("AparatoDireccionFisica")
    }
}

impl Tramos {
    pub fn tramos(&self) -> &[Tramo] {
        self.fijada.tramos()
    }

    /// Dirección de bus del byte `d`.
    pub fn bus_en(&self, mut d: usize) -> Option<u64> {
        for t in self.tramos() {
            if d < t.largo {
                return Some(t.bus + d as u64);
            }
            d -= t.largo;
        }
        None
    }

    /// La memoria, para compartirla con otro proceso.
    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }
}

macro_rules! accesos {
    ($tipo:ident) => {
        impl $tipo {
            pub fn largo(&self) -> usize {
                self.largo
            }

            /// Dirección en este proceso.
            pub fn direccion(&self) -> usize {
                self.direccion
            }

            #[track_caller]
            fn en(&self, d: usize, largo: usize, alineacion: usize) -> usize {
                assert!(
                    d.checked_add(largo).is_some_and(|fin| fin <= self.largo) && d % alineacion == 0,
                    "acceso de {} bytes en {:#x}, fuera o desalineado en {:#x} bytes de memoria DMA",
                    largo,
                    d,
                    self.largo
                );
                self.direccion + d
            }

            /// Lee un valor que el aparato puede estar escribiendo. `T` tiene que
            /// ser de enteros (`repr(C)`), para el que cualquier contenido valga.
            ///
            /// # Seguridad
            /// Cualquier combinación de bits tiene que ser un `T` válido.
            #[track_caller]
            pub unsafe fn leer<T: Copy>(&self, d: usize) -> T {
                // SEGURIDAD: `en` comprobó límites y alineación del mapeo propio;
                // que los bits valgan lo exige quien llama.
                unsafe { ptr::read_volatile(self.en(d, size_of::<T>(), align_of::<T>()) as *const T) }
            }

            /// Escribe un valor que el aparato puede estar leyendo.
            #[track_caller]
            pub fn escribir<T: Copy>(&self, d: usize, valor: T) {
                // SEGURIDAD: `en` comprobó límites y alineación del mapeo propio.
                unsafe { ptr::write_volatile(self.en(d, size_of::<T>(), align_of::<T>()) as *mut T, valor) }
            }

            #[track_caller]
            pub fn leer32(&self, d: usize) -> u32 {
                // SEGURIDAD: cualquier contenido es un `u32`.
                unsafe { self.leer(d) }
            }

            #[track_caller]
            pub fn leer64(&self, d: usize) -> u64 {
                // SEGURIDAD: cualquier contenido es un `u64`.
                unsafe { self.leer(d) }
            }

            /// Copia al bloque.
            #[track_caller]
            pub fn copiar_a(&self, d: usize, datos: &[u8]) {
                let destino = self.en(d, datos.len(), 1);
                // SEGURIDAD: el rango está dentro del mapeo propio y `datos` es
                // otra memoria.
                unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), destino as *mut u8, datos.len()) };
            }

            /// Copia del bloque. El aparato ya tiene que haber terminado de
            /// escribir ahí (`recoger`).
            #[track_caller]
            pub fn copiar_de(&self, d: usize, destino: &mut [u8]) {
                let origen = self.en(d, destino.len(), 1);
                // SEGURIDAD: el rango está dentro del mapeo propio y `destino` es
                // otra memoria.
                unsafe { ptr::copy_nonoverlapping(origen as *const u8, destino.as_mut_ptr(), destino.len()) };
            }

            #[track_caller]
            pub fn poner_cero(&self, d: usize, largo: usize) {
                let destino = self.en(d, largo, 1);
                // SEGURIDAD: el rango está dentro del mapeo propio.
                unsafe { ptr::write_bytes(destino as *mut u8, 0, largo) };
            }

            /// Saca de la caché del procesador un rango, para un aparato que no la ve.
            #[track_caller]
            pub fn vaciar_cache(&self, d: usize, largo: usize) {
                let desde = self.en(d, largo, 1);
                let mut linea = desde & !63;
                while linea < desde + largo {
                    // SEGURIDAD: `clflush` de una dirección mapeada propia: no
                    // cambia el contenido.
                    unsafe { asm!("clflush [{}]", in(reg) linea, options(nostack, preserves_flags)) };
                    linea += 64;
                }
                // SEGURIDAD: solo ordena accesos a memoria.
                unsafe { asm!("mfence", options(nostack, preserves_flags)) };
            }
        }

        impl Drop for $tipo {
            fn drop(&mut self) {
                // SEGURIDAD: el mapeo es propio y nadie más tiene su dirección.
                let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
            }
        }
    };
}

accesos!(Coherente);
accesos!(Tramos);

/// Lo escrito hasta aquí se ve antes que lo que se escriba después: va entre
/// llenar un descriptor y dárselo al aparato.
#[inline]
pub fn publicar() {
    fence(Ordering::Release);
}

/// Lo que se lea desde aquí se lee después de lo ya leído: va entre ver que el
/// aparato terminó y leer lo que dejó.
#[inline]
pub fn recoger() {
    fence(Ordering::Acquire);
}

/// Barrera completa: además, una escritura a memoria no se cruza con una lectura
/// posterior (mirar un índice que el aparato escribe tras publicar el propio).
#[inline]
pub fn barrera() {
    fence(Ordering::SeqCst);
}
