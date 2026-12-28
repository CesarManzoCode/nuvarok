//! El mensaje que dice al motor qué hacer: una cabecera con un índice de sus
//! partes y detrás cada una (abrir la sesión, un cuadro o cerrarla). El
//! desplazamiento de cada campo es el de las estructuras de AMD
//! (`ac_vcn_dec.h`, ver I-124).

use alloc::vec::Vec;

const CABECERA: usize = 40;
const INDICE: usize = 16;
/// La parte común de un cuadro.
const COMUN: usize = 188;
/// La cabecera sin índice, la de cerrar.
const CABECERA_SOLA: usize = 24;

const ABRIR: u32 = 0;
const CUADRO: u32 = 1;
const CERRAR: u32 = 2;
/// Clases de parte en el índice.
const PARTE_ABRIR: u32 = 0x1;
const PARTE_CUADRO: u32 = 0x2;

/// Una estructura del firmware que se llena por desplazamientos.
pub struct Datos(pub Vec<u8>);

impl Datos {
    pub fn nuevos(largo: usize) -> Datos {
        Datos(alloc::vec![0; largo])
    }

    /// Lo que no cabe no se escribe: los desplazamientos son constantes.
    pub fn bytes(&mut self, en: usize, valor: &[u8]) {
        if let Some(d) = en.checked_add(valor.len()).and_then(|fin| self.0.get_mut(en..fin)) {
            d.copy_from_slice(valor);
        }
    }

    pub fn u8(&mut self, en: usize, valor: u32) {
        self.bytes(en, &[valor as u8]);
    }

    pub fn u16(&mut self, en: usize, valor: u32) {
        self.bytes(en, &(valor as u16).to_le_bytes());
    }

    pub fn u32(&mut self, en: usize, valor: u32) {
        self.bytes(en, &valor.to_le_bytes());
    }
}

fn cabecera(d: &mut Datos, largo_cabecera: usize, total: usize, partes: u32, clase: u32, sesion: u32, numero: u32) {
    for (en, v) in [largo_cabecera as u32, total as u32, partes, clase, sesion, numero].into_iter().enumerate() {
        d.u32(en * 4, v);
    }
}

fn indice(d: &mut Datos, en: usize, clase: u32, desde: usize, largo: usize) {
    d.u32(en, clase);
    d.u32(en + 4, desde as u32);
    d.u32(en + 8, largo as u32);
}

/// Abrir una sesión de `tipo` (la norma) de `ancho`×`alto`.
pub fn abrir(sesion: u32, tipo: u32, ancho: u32, alto: u32) -> Vec<u8> {
    let total = CABECERA + 16;
    let mut d = Datos::nuevos(total);
    cabecera(&mut d, CABECERA, total, 1, ABRIR, sesion, 0);
    indice(&mut d, CABECERA_SOLA, PARTE_ABRIR, CABECERA, 16);
    d.u32(CABECERA, tipo);
    d.u32(CABECERA + 8, ancho);
    d.u32(CABECERA + 12, alto);
    d.0
}

pub fn cerrar(sesion: u32) -> Vec<u8> {
    let mut d = Datos::nuevos(CABECERA_SOLA);
    cabecera(&mut d, CABECERA_SOLA, CABECERA_SOLA, 0, CERRAR, sesion, 0);
    d.0
}

/// Los mensajes de UVD, de un solo bloque: cabecera de 16 bytes y el cuerpo.
const UVD_LARGO: usize = 3556;
/// Dónde empieza la parte de la norma dentro del mensaje de un cuadro.
const UVD_NORMA: usize = 224;

fn uvd(clase: u32, sesion: u32) -> Datos {
    let mut d = Datos::nuevos(UVD_LARGO);
    d.u32(0, UVD_LARGO as u32);
    d.u32(4, clase);
    d.u32(8, sesion);
    d
}

pub fn uvd_abrir(sesion: u32, tipo: u32, ancho: u32, alto: u32) -> Vec<u8> {
    let mut d = uvd(ABRIR, sesion);
    d.u32(16, tipo);
    d.u32(28, ancho);
    d.u32(32, alto);
    d.0
}

pub fn uvd_cerrar(sesion: u32) -> Vec<u8> {
    uvd(CERRAR, sesion).0
}

/// Un cuadro para UVD. `norma` es la parte común con VCN, ya recortada.
pub fn uvd_cuadro(sesion: u32, c: &Cuadro, norma: &[u8]) -> Vec<u8> {
    let mut d = uvd(CUADRO, sesion);
    for (en, v) in [
        (16, c.tipo),
        // decode_flags
        (20, 1),
        (24, c.ancho),
        (28, c.alto),
        (36, c.referencias),
        // El contexto del firmware (dpb_reserved).
        (44, c.contexto),
        (52, c.paso_referencias),
        (88, c.largo_flujo),
        (112, c.paso_salida),
        (136, c.color_salida),
        // El paso del color.
        (152, c.paso_salida / 2),
    ] {
        d.u32(en, v);
    }
    d.bytes(UVD_NORMA, norma);
    // extension_support
    d.u8(3296, 1);
    d.0
}

/// Lo común a todo cuadro: medidas y disposición de las imágenes.
pub struct Cuadro {
    pub tipo: u32,
    pub ancho: u32,
    pub alto: u32,
    pub largo_flujo: u32,
    /// Bytes de la memoria de referencias, de la salida y del contexto.
    pub referencias: u32,
    pub salida: u32,
    pub contexto: u32,
    pub sesion: u32,
    /// Paso (en píxeles) y alto de las referencias internas, y el paso de su color.
    pub paso_referencias: u32,
    pub alto_referencias: u32,
    pub paso_color_referencias: u32,
    pub mosaico_referencias: u32,
    /// Cómo se direcciona la memoria (depende de la generación).
    pub direccionado: u32,
    /// Paso de la salida en píxeles y dónde empieza su color.
    pub paso_salida: u32,
    pub color_salida: u32,
    /// Desde VCN 3.
    pub mif: bool,
}

/// Un cuadro: lo común y la parte de su norma, de clase `parte`.
pub fn cuadro(sesion: u32, numero: u32, c: &Cuadro, parte: u32, norma: &[u8]) -> Vec<u8> {
    let comun = CABECERA + INDICE;
    let de_norma = comun + COMUN;
    let total = de_norma + norma.len();
    let mut d = Datos::nuevos(total);
    cabecera(&mut d, CABECERA, total, 2, CUADRO, sesion, numero);
    indice(&mut d, CABECERA_SOLA, PARTE_CUADRO, comun, COMUN);
    indice(&mut d, CABECERA, parte, de_norma, norma.len());
    for (en, v) in [
        (0, c.tipo),
        (8, c.ancho),
        (12, c.alto),
        (16, c.largo_flujo),
        (20, c.referencias),
        (24, c.salida),
        (36, c.contexto),
        (40, c.sesion),
        // Los búferes que acompañan al mensaje, sin el de la sesión.
        (68, 0),
        (72, c.paso_referencias),
        (76, c.alto_referencias),
        (84, c.mosaico_referencias),
        (88, c.direccionado),
        (100, c.paso_salida),
        (104, c.paso_salida / 2),
        (116, c.direccionado),
        (144, c.color_salida),
        (160, u32::from(c.mif)),
        (164, c.paso_color_referencias),
    ] {
        d.u32(comun + en, v);
    }
    d.bytes(de_norma, norma);
    d.0
}

/// Pone en el cuadro qué búferes lo acompañan (`decode_buffer_flags`).
pub fn marcar_buferes(mensaje: &mut [u8], bits: u32) {
    if let Some(d) = mensaje.get_mut(CABECERA + INDICE + 68..CABECERA + INDICE + 72) {
        d.copy_from_slice(&bits.to_le_bytes());
    }
}
