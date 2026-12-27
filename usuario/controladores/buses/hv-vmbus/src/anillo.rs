//! El anillo de un canal en un sentido: una página con los índices y detrás los
//! bytes. Cada paquete va seguido de 8 bytes con donde empezaba. El anfitrión
//! escribe en los dos anillos: todo índice que se lee de ellos se comprueba.

use alloc::format;
use core::sync::atomic::{AtomicU32, Ordering, fence};

use controlador::{Causa, Fallo};

pub const PAGINA: usize = 4096;
/// Desplazamientos en la cabecera.
const ESCRITURA: usize = 0;
const LECTURA: usize = 4;
const MASCARA: usize = 8;
const PENDIENTE: usize = 12;
const RASGOS: usize = 64;
/// El emisor dice cuánto lugar espera.
const RASGO_PENDIENTE: u32 = 1;
/// La cola de cada paquete.
const COLA: usize = 8;

pub struct Anillo {
    base: usize,
    largo: usize,
}

impl Anillo {
    /// El anillo que empieza en `base` con `largo` bytes de datos tras su página.
    ///
    /// # Seguridad
    /// `base..base + PAGINA + largo` está mapeado para leer y escribir mientras
    /// el anillo exista, `base` está alineada a página y `largo` es múltiplo de
    /// página y no cero.
    pub unsafe fn en(base: usize, largo: usize) -> Anillo {
        Anillo { base, largo }
    }

    fn campo(&self, d: usize) -> &AtomicU32 {
        // SEGURIDAD: dentro de la página de cabecera y alineado; la comparten el
        // huésped y el anfitrión, por eso atómico.
        unsafe { AtomicU32::from_ptr((self.base + d) as *mut u32) }
    }

    fn indice(&self, d: usize) -> Result<usize, Fallo> {
        let v = self.campo(d).load(Ordering::Acquire) as usize;
        if v >= self.largo {
            return Err(Fallo::nuevo(Causa::Protocolo, format!("un anillo de VMBus quedó con el índice {:#x} de {:#x}", v, self.largo)));
        }
        Ok(v)
    }

    /// Lo que se le dice al otro lado al abrir: este emisor entiende la espera
    /// de lugar.
    pub fn anunciar(&self) {
        self.campo(RASGOS).store(RASGO_PENDIENTE, Ordering::Release);
    }

    fn copiar_a(&self, en: usize, datos: &[u8]) -> usize {
        let primero = datos.len().min(self.largo - en);
        let zona = (self.base + PAGINA) as *mut u8;
        // SEGURIDAD: `en < largo` y los dos tramos caen en los datos; `datos`
        // no es más largo que el anillo (lo comprueba quien escribe).
        unsafe {
            core::ptr::copy_nonoverlapping(datos.as_ptr(), zona.add(en), primero);
            core::ptr::copy_nonoverlapping(datos.as_ptr().add(primero), zona, datos.len() - primero);
        }
        (en + datos.len()) % self.largo
    }

    fn copiar_de(&self, en: usize, destino: &mut [u8]) {
        let primero = destino.len().min(self.largo - en);
        let zona = (self.base + PAGINA) as *const u8;
        let resto = destino.len() - primero;
        // SEGURIDAD: igual que al escribir; `destino` no pasa del anillo.
        unsafe {
            core::ptr::copy_nonoverlapping(zona.add(en), destino.as_mut_ptr(), primero);
            core::ptr::copy_nonoverlapping(zona, destino.as_mut_ptr().add(primero), resto);
        }
    }

    /// Escribe un paquete (sus partes seguidas, ya con un total múltiplo de 8).
    /// `true` si hay que avisar al anfitrión.
    pub fn escribir(&self, partes: &[&[u8]]) -> Result<bool, Fallo> {
        let total: usize = partes.iter().map(|p| p.len()).sum::<usize>() + COLA;
        let lectura = self.indice(LECTURA)?;
        let antes = self.indice(ESCRITURA)?;
        let libre = if antes >= lectura { self.largo - (antes - lectura) } else { lectura - antes };
        // Llenarlo del todo dejaría los índices iguales: se vería vacío.
        if libre <= total {
            return Err(Fallo::nuevo(Causa::Lleno, "el anillo del canal de VMBus está lleno"));
        }
        let mut en = antes;
        for p in partes {
            en = self.copiar_a(en, p);
        }
        let cola = (antes as u64) << 32;
        en = self.copiar_a(en, &cola.to_le_bytes());
        self.campo(ESCRITURA).store(en as u32, Ordering::Release);
        fence(Ordering::SeqCst);
        // Solo se avisa al pasar de vacío a con algo, y si quiere avisos.
        Ok(self.campo(MASCARA).load(Ordering::Acquire) == 0 && self.campo(LECTURA).load(Ordering::Acquire) as usize == antes)
    }

    /// Bytes sin leer.
    fn hay(&self) -> Result<usize, Fallo> {
        let escritura = self.indice(ESCRITURA)?;
        let lectura = self.indice(LECTURA)?;
        Ok((escritura + self.largo - lectura) % self.largo)
    }

    /// El próximo paquete entero en `destino` y si hay que avisar al anfitrión de
    /// que se hizo el lugar que esperaba; `None` si no hay.
    pub fn leer(&self, destino: &mut alloc::vec::Vec<u8>) -> Result<Option<bool>, Fallo> {
        let hay = self.hay()?;
        if hay < 16 + COLA {
            return Ok(None);
        }
        let lectura = self.indice(LECTURA)?;
        let mut cabecera = [0u8; 16];
        self.copiar_de(lectura, &mut cabecera);
        let corto = usize::from(u16::from_le_bytes([cabecera[2], cabecera[3]])) * 8;
        let entero = usize::from(u16::from_le_bytes([cabecera[4], cabecera[5]])) * 8;
        if corto < 16 || entero < corto || entero + COLA > hay {
            return Err(Fallo::protocolo(format!("un paquete de VMBus dice medir {} con cabecera de {} y hay {}", entero, corto, hay)));
        }
        destino.clear();
        destino.resize(entero, 0);
        self.copiar_de(lectura, destino);
        fence(Ordering::SeqCst);
        self.campo(LECTURA).store(((lectura + entero + COLA) % self.largo) as u32, Ordering::Release);
        fence(Ordering::SeqCst);
        let espera = self.campo(PENDIENTE).load(Ordering::Acquire) as usize;
        if self.campo(RASGOS).load(Ordering::Acquire) & RASGO_PENDIENTE == 0 || espera == 0 {
            return Ok(Some(false));
        }
        let libre = self.largo - self.hay()?;
        let ganado = entero + COLA;
        // Solo si este paquete fue el que abrió el lugar pedido.
        Ok(Some(libre > espera && libre.saturating_sub(ganado) <= espera))
    }
}
