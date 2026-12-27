//! Los registros DISPI de Bochs (VBE), que entienden Bochs, la VGA estándar de
//! QEMU y la de VirtualBox. Cómo se llega a ellos (MMIO o puertos) lo pone quien
//! los usa.

use alloc::format;

use controlador::{Causa, Fallo};

pub const ID: u16 = 0x0;
pub const XRES: u16 = 0x1;
pub const YRES: u16 = 0x2;
pub const BPP: u16 = 0x3;
pub const ENABLE: u16 = 0x4;
pub const VIRT_WIDTH: u16 = 0x6;
pub const X_OFFSET: u16 = 0x8;
pub const Y_OFFSET: u16 = 0x9;
pub const VIDEO_MEMORY_64K: u16 = 0xa;

pub const ENCENDIDO: u16 = 0x01;
pub const LFB: u16 = 0x40;
/// Sin él, encender borra la memoria de video.
pub const SIN_BORRAR: u16 = 0x80;

/// El identificador va de `0xb0c0` a `0xb0c5`.
pub const ID_BASE: u16 = 0xb0c0;

/// Los límites de la interfaz.
pub const ANCHO_MAXIMO: u32 = 16000;
pub const ALTO_MAXIMO: u32 = 12000;

pub trait Registros {
    fn leer(&self, indice: u16) -> u16;
    fn escribir(&self, indice: u16, valor: u16);
}

/// Lo que hay puesto.
#[derive(Clone, Copy, Debug)]
pub struct Estado {
    pub ancho: u16,
    pub alto: u16,
    pub bpp: u16,
    pub encendido: u16,
    pub virtual_ancho: u16,
    pub x: u16,
    pub y: u16,
}

pub fn identificar(r: &dyn Registros) -> Result<u16, Fallo> {
    let id = r.leer(ID);
    if !(ID_BASE..=ID_BASE + 5).contains(&id) {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("el identificador DISPI es {:#06x}: no es una interfaz VBE de Bochs", id)));
    }
    Ok(id)
}

pub fn leer_estado(r: &dyn Registros) -> Estado {
    Estado {
        ancho: r.leer(XRES),
        alto: r.leer(YRES),
        bpp: r.leer(BPP),
        encendido: r.leer(ENABLE),
        virtual_ancho: r.leer(VIRT_WIDTH),
        x: r.leer(X_OFFSET),
        y: r.leer(Y_OFFSET),
    }
}

/// Dónde empieza la imagen que se ve, en bytes dentro de la memoria de video.
pub fn inicio(e: &Estado) -> u64 {
    let linea = u64::from(e.virtual_ancho.max(e.ancho)) * u64::from(e.bpp.div_ceil(8));
    u64::from(e.y) * linea + u64::from(e.x) * u64::from(e.bpp.div_ceil(8))
}

/// Si la imagen de `paso` bytes por línea que empieza en `desde` se puede
/// mostrar con un modo de `ancho`×`alto` en 32 bits.
pub fn comprobar(ancho: u32, alto: u32, paso: u32, desde: u64) -> Result<(), Fallo> {
    let no = |que: alloc::string::String| Err(Fallo::nuevo(Causa::Argumento, que));
    // La anchura y la anchura virtual son múltiplos de 8.
    if ancho == 0 || ancho % 8 != 0 || ancho > ANCHO_MAXIMO || alto == 0 || alto > ALTO_MAXIMO {
        return no(format!("modo {}×{}: la anchura va en múltiplos de 8 y hasta {}×{}", ancho, alto, ANCHO_MAXIMO, ALTO_MAXIMO));
    }
    if paso % 32 != 0 || paso / 4 > ANCHO_MAXIMO || desde % 4 != 0 || desde / u64::from(paso.max(1)) > u64::from(ALTO_MAXIMO) {
        return no(format!("la imagen en {:#x} con paso {} no se puede señalar con los desplazamientos DISPI", desde, paso));
    }
    Ok(())
}

/// Señala la imagen que se ve, sin cambiar de modo.
pub fn mostrar(r: &dyn Registros, paso: u32, desde: u64) {
    r.escribir(VIRT_WIDTH, (paso / 4) as u16);
    r.escribir(X_OFFSET, ((desde % u64::from(paso.max(1))) / 4) as u16);
    r.escribir(Y_OFFSET, (desde / u64::from(paso.max(1))) as u16);
}

/// Pone un modo de 32 bits que muestra la imagen en `desde`, y lo comprueba.
pub fn encender(r: &dyn Registros, ancho: u32, alto: u32, paso: u32, desde: u64) -> Result<(), Fallo> {
    comprobar(ancho, alto, paso, desde)?;
    r.escribir(ENABLE, 0);
    r.escribir(BPP, 32);
    r.escribir(XRES, ancho as u16);
    r.escribir(YRES, alto as u16);
    r.escribir(ENABLE, ENCENDIDO | LFB | SIN_BORRAR);
    // Encender vuelve la anchura virtual y los desplazamientos a cero.
    mostrar(r, paso, desde);
    let (a, h) = (u32::from(r.leer(XRES)), u32::from(r.leer(YRES)));
    if (a, h) != (ancho, alto) {
        return Err(Fallo::protocolo(format!("se pidió {}×{} y la gráfica quedó en {}×{}", ancho, alto, a, h)));
    }
    Ok(())
}

/// Deja los registros como estaban.
pub fn reponer(r: &dyn Registros, e: &Estado) {
    r.escribir(ENABLE, 0);
    r.escribir(BPP, e.bpp);
    r.escribir(XRES, e.ancho);
    r.escribir(YRES, e.alto);
    r.escribir(ENABLE, e.encendido | SIN_BORRAR);
    r.escribir(VIRT_WIDTH, e.virtual_ancho);
    r.escribir(X_OFFSET, e.x);
    r.escribir(Y_OFFSET, e.y);
}
