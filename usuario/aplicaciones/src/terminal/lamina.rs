//! La memoria de la ventana. La terminal dibuja en ella directamente: así
//! conserva la transparencia y repinta solo los renglones que cambiaron.

use biblioteca as nv;
use dibujo::Rect;
use entorno::ventanas::{Escritorio, Ventana};
use nv::interfaz::mapeo;
use nv::{Error, Memoria};

pub struct Lamina {
    memoria: Memoria,
    direccion: usize,
    bytes: usize,
    pub ancho: u32,
    pub alto: u32,
    /// El escritorio todavía no la tiene.
    nueva: bool,
}

impl Lamina {
    pub fn nueva(ancho: u32, alto: u32) -> Result<Lamina, Error> {
        let bytes = (ancho as usize).checked_mul(alto as usize).and_then(|n| n.checked_mul(4)).ok_or(Error::FueraDeRango)?;
        let bytes = bytes.max(4).next_multiple_of(nv::memoria::TAMANO_PAGINA);
        let bruta = nv::llamada::memoria_crear(bytes as u64, 0)?;
        // SEGURIDAD: la manija la acaba de crear el núcleo para este proceso.
        let memoria = unsafe { Memoria::desde_bruto(bruta) };
        let direccion = nv::memoria::mapear(&memoria, 0, bytes, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Lamina { memoria, direccion, bytes, ancho, alto, nueva: true })
    }

    pub fn pixeles(&mut self) -> &mut [u32] {
        // SEGURIDAD: el mapeo es propio, alineado a página, de al menos
        // `ancho * alto * 4` bytes y vive lo que `self`. El escritorio solo lo
        // lee mientras este programa espera la respuesta de `PRESENTAR`.
        unsafe { core::slice::from_raw_parts_mut(self.direccion as *mut u32, self.ancho as usize * self.alto as usize) }
    }

    /// Presenta `sucio`.
    pub fn presentar(&mut self, esc: &Escritorio, v: &Ventana, sucio: Rect) -> Result<(), entorno::llamar::Fallo> {
        let sucio = sucio.cruzar(&Rect::nuevo(0, 0, self.ancho as i32, self.alto as i32));
        if sucio.vacio() && !self.nueva {
            return Ok(());
        }
        let cambio = [sucio.x as u32, sucio.y as u32, sucio.ancho as u32, sucio.alto as u32];
        esc.presentar(v, self.nueva.then_some(&self.memoria), self.ancho, self.alto, cambio)?;
        self.nueva = false;
        Ok(())
    }
}

impl Drop for Lamina {
    fn drop(&mut self) {
        // SEGURIDAD: solo `pixeles` presta el mapeo y ese préstamo ya terminó.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.bytes) };
    }
}
