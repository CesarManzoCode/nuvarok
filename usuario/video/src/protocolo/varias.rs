//! Varias gráficas y varias pantallas a la vez.
//!
//! Una gráfica se nombra con el número que da `GRAFICAS`, y una pantalla con el
//! de su gráfica y el de su conector. Quien tomó la pantalla (`TOMAR`) es dueño
//! de todas, sean de la gráfica que sean.
//!
//! | Operación | Cuerpo de la petición | Respuesta |
//! |---|---|---|
//! | `GRAFICAS` | — | `cantidad` × `GraficaRed` |
//! | `PANTALLAS` | — | `cantidad` × `PantallaRed`, las de todas las gráficas en marcha |
//! | `EDID_DE` | `id` = conector, `a` = gráfica | los bytes del EDID |
//! | `MODOS_DE` | `id` = conector, `a` = gráfica | `cantidad` × `ModoRed` |
//! | `CAMBIAR` | `id` = `cuando::*`, `a` = marca, `b` = 1 solo comprueba; las palabras de `cambio_red` | todo o nada |
//! | `MOVER_CURSOR_DE` | `id` = conector, `a` = gráfica, `b` = x en los 32 bits bajos, y en los altos | — |
//! | `VSYNC_DE` | `id` = conector, `a` = gráfica, `b` = 1 si quiere `evento::CUADRO` | `NoSoportado` si no hay interrupción |
//! | `BRILLO` | `id` = conector, `a` = gráfica, `b` = 0..=65535, o más para solo leer | `valor` = el que quedó |
//! | `TRABAJAR_EN` | `id` = gráfica | sus superficies, espacio, trabajos y códecs serán de ella |
//! | `IMPORTAR` | `id` = superficie propia, `a` = gráfica | `SuperficieRed` de la misma memoria en la otra gráfica, y su manija |
//! | `MEDIDAS` | `id` = gráfica | `cantidad` × `MedidaRed` |
//! | `PERFIL` | `id` = gráfica, `a` = `perfil::*` | — |
//! | `AJUSTAR_GRAFICAS` | las palabras de `AjustesGrafica`; pide una conexión con mando | texto: lo que alguna gráfica no pudo |
//! | `REINICIAR` | `id` = gráfica | la reinicia; lo que se veía se repone |
//! | `CORRIENTE` | `id` = gráfica, `a` = 1 encender, 0 apagar | — (`Ocupado` si algo la usa) |
//! | `PRINCIPAL` | `id` = gráfica, o `u32::MAX` para que elija el servicio | — (`Ocupado` si alguien usa la actual) |
//! | `CODECS` | — | `cantidad` × `CodecRed`, de todas las gráficas |
//! | `ABRIR_CODEC` | `CuerpoCodec` y la manija de una memoria, la cinta | `valor` = códec |
//! | `CERRAR_CODEC` | `id` = códec | — |
//! | `DECODIFICAR` | `id` = códec, `a` = desde, `b` = bytes en la cinta; superficie de destino y las de referencia, un `u32` cada una | `a` = trabajo |
//! | `CODIFICAR` | `id` = códec, `CuerpoCodificar` | `a` = trabajo |
//! | `TOMAR_CODIFICADO` | `id` = códec, `a` = trabajo, `b` = dónde dejarlo en la cinta | `valor` = bytes, `a` = 1 si es un cuadro clave |
//!
//! La cinta es memoria de quien pide, para que el flujo no viaje por el canal.

use alloc::vec::Vec;
use core::mem::size_of;

use administrador::Plano;
use controlador::familias::video::Ventilacion;

use super::{LARGO_NOMBRE, ModoRed, Rectangulo};

/// La gráfica «ninguna»: la pantalla que dejó el firmware.
pub const HEREDADA: u32 = u32::MAX - 1;

/// `CAMBIAR`: cuándo entra.
pub mod cuando {
    pub const AHORA: u32 = 0;
    pub const EN_VSYNC: u32 = 1;
    /// Sin esperar: `evento::ENTRO` lo dice. Solo con `puede::CON_AVISO`.
    pub const CON_AVISO: u32 = 2;
    /// Solo con `puede::INMEDIATO`.
    pub const INMEDIATO: u32 = 3;
}

pub mod estado_grafica {
    /// No arrancó o se perdió.
    pub const SIN_CONTROLADOR: u32 = 0;
    pub const ARRANCANDO: u32 = 1;
    pub const EN_MARCHA: u32 = 2;
    /// Con poca corriente (`CORRIENTE`).
    pub const APAGADA: u32 = 3;
}

/// Bits de `GraficaRed::puede`.
pub mod puede {
    pub const VSYNC: u32 = 1 << 0;
    pub const CON_AVISO: u32 = 1 << 1;
    pub const INMEDIATO: u32 = 1 << 2;
    pub const MATRIZ: u32 = 1 << 3;
    pub const VARIABLE: u32 = 1 << 4;
    pub const HDR: u32 = 1 << 5;
    pub const SONIDO: u32 = 1 << 6;
    pub const MST: u32 = 1 << 7;
    pub const MUESTRA_SISTEMA: u32 = 1 << 8;
    pub const IMPORTA: u32 = 1 << 9;
    pub const DIBUJA: u32 = 1 << 10;
}

/// Bits de `PantallaRed::es`.
pub mod es {
    pub const CONECTADA: u32 = 1 << 0;
    /// Muestra imagen ahora.
    pub const ENCENDIDA: u32 = 1 << 1;
    /// Panel fijo de la máquina.
    pub const INTERNA: u32 = 1 << 2;
    pub const CON_BRILLO: u32 = 1 << 3;
    /// La que sigue el núcleo: en ella sale su consola si algo cae.
    pub const DEL_NUCLEO: u32 = 1 << 4;
}

/// Lo que alguien fijó de la energía de las gráficas. Vale para todas las que
/// lo admitan; con todo de fábrica no se toca ninguna.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AjustesGrafica {
    pub ventilador: Ventilacion,
    /// Límite de consumo en W; `None`, el de fábrica.
    pub potencia: Option<u32>,
    /// Topes en MHz de los gráficos y de la memoria, en ese orden.
    pub relojes: [Option<(u32, u32)>; 2],
}

/// Puntos de una curva de ventilador que viajan como mucho.
pub const PUNTOS_DE_CURVA: usize = 16;

impl AjustesGrafica {
    /// Cómo se gobierna el ventilador, su por ciento, cuántos puntos y cada uno
    /// (temperatura y por ciento), la potencia y los dos topes; 0 es fábrica.
    pub fn palabras(&self) -> Vec<u32> {
        let mut p = Vec::new();
        match &self.ventilador {
            Ventilacion::Automatica => p.extend([0, 0, 0]),
            Ventilacion::Fija { porciento } => p.extend([1, u32::from(*porciento), 0]),
            Ventilacion::Curva(puntos) => {
                let n = puntos.len().min(PUNTOS_DE_CURVA);
                p.extend([2, 0, n as u32]);
                p.extend(puntos.iter().take(n).flat_map(|&(t, c)| [t as u32, u32::from(c)]));
            }
        }
        p.push(self.potencia.unwrap_or(0));
        p.extend(self.relojes.iter().flat_map(|r| {
            let (a, b) = r.unwrap_or((0, 0));
            [a, b]
        }));
        p
    }

    pub fn de_palabras(p: &[u32]) -> Option<AjustesGrafica> {
        let mut resto = p.iter().copied();
        let mut dar = || resto.next();
        let (clase, porciento, n) = (dar()?, dar()?, dar()? as usize);
        let porcentaje = |v: u32| u8::try_from(v).ok().filter(|v| *v <= 100);
        let ventilador = match clase {
            0 => Ventilacion::Automatica,
            1 => Ventilacion::Fija { porciento: porcentaje(porciento)? },
            2 if (1..=PUNTOS_DE_CURVA).contains(&n) => {
                let mut puntos = Vec::with_capacity(n);
                for _ in 0..n {
                    puntos.push((dar()? as i32, porcentaje(dar()?)?));
                }
                Ventilacion::Curva(puntos)
            }
            _ => return None,
        };
        let potencia = Some(dar()?).filter(|w| *w != 0);
        let mut relojes = [None; 2];
        for r in &mut relojes {
            let (a, b) = (dar()?, dar()?);
            *r = (b != 0).then_some((a, b));
        }
        dar().is_none().then_some(AjustesGrafica { ventilador, potencia, relojes })
    }
}

pub mod perfil {
    pub const AHORRO: u64 = 0;
    pub const AUTOMATICO: u64 = 1;
    pub const RENDIMIENTO: u64 = 2;
}

/// `MedidaRed::clase`, con su unidad.
pub mod medida {
    /// Milésimas de grado.
    pub const TEMPERATURA: u32 = 1;
    /// kHz.
    pub const RELOJ: u32 = 2;
    /// Vueltas por minuto.
    pub const VENTILADOR: u32 = 3;
    /// mW.
    pub const POTENCIA: u32 = 4;
    /// Milésimas.
    pub const USO: u32 = 5;
}

/// `CodecRed::norma`.
pub mod norma {
    use controlador::familias::video::Norma;

    const TODAS: [(Norma, u32); 10] = [
        (Norma::Mpeg2, 1),
        (Norma::Mpeg4, 2),
        (Norma::Vc1, 3),
        (Norma::H264, 4),
        (Norma::H265, 5),
        (Norma::H266, 6),
        (Norma::Vp8, 7),
        (Norma::Vp9, 8),
        (Norma::Av1, 9),
        (Norma::Jpeg, 10),
    ];

    pub fn numero(n: Norma) -> u32 {
        TODAS.iter().find(|t| t.0 == n).map_or(0, |t| t.1)
    }

    pub fn de(numero: u32) -> Option<Norma> {
        TODAS.iter().find(|t| t.1 == numero).map(|t| t.0)
    }
}

/// `CuerpoCodec::tasa`.
pub mod tasa {
    /// La que elija el módulo.
    pub const NINGUNA: u32 = 0;
    /// `tasa_a` = cuantizador.
    pub const FIJA: u32 = 1;
    /// `tasa_a` = bits por segundo.
    pub const CONSTANTE: u32 = 2;
    /// `tasa_a` = bits por segundo, `tasa_b` = el máximo.
    pub const VARIABLE: u32 = 3;
}

/// Una gráfica y lo que sabe hacer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GraficaRed {
    pub id: u32,
    /// `estado_grafica::*`.
    pub estado: u32,
    /// 1 si es la principal.
    pub principal: u32,
    /// `puede::*`.
    pub puede: u32,
    /// Pantallas a la vez.
    pub pantallas: u32,
    pub superpuestos: u32,
    /// Lado máximo del puntero; 0 si lo dibuja el escritorio.
    pub cursor_ancho: u32,
    pub cursor_alto: u32,
    pub lado_maximo: u32,
    /// Entradas de la gama por color.
    pub gama: u32,
    /// Bits por color por el cable.
    pub bits: u32,
    /// `operaciones::*` de la familia.
    pub operaciones: u32,
    /// Un bit por `motor::*` que acepta órdenes.
    pub motores: u32,
    /// Un bit por `formato::*` que muestra el plano principal.
    pub formatos: u32,
    pub codecs: u32,
    pub _relleno: u32,
    /// Bytes de memoria: de video, visible, libre y del sistema.
    pub video: u64,
    pub visible: u64,
    pub video_libre: u64,
    pub sistema: u64,
    /// Su nombre en el administrador de aparatos.
    pub aparato: [u8; LARGO_NOMBRE],
    pub modulo: [u8; LARGO_NOMBRE],
    pub arquitectura: [u8; LARGO_NOMBRE],
    pub nombre: [[u8; LARGO_NOMBRE]; 3],
}

/// Un lugar donde puede haber un monitor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PantallaRed {
    pub grafica: u32,
    pub conector: u32,
    /// `tipo_conector::*`.
    pub tipo: u32,
    /// `es::*`.
    pub es: u32,
    /// Conector del que cuelga (DisplayPort MST), o `u32::MAX`.
    pub rama_de: u32,
    pub _relleno: u32,
    /// El que muestra; en ceros si está apagada.
    pub modo: ModoRed,
    pub nombre: [u8; LARGO_NOMBRE],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MedidaRed {
    /// `medida::*`.
    pub clase: u32,
    pub valor: i32,
    pub nombre: [u8; LARGO_NOMBRE],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CodecRed {
    pub grafica: u32,
    /// `norma::*`.
    pub norma: u32,
    /// 1 escribe, 0 lee.
    pub codifica: u32,
    pub ancho_maximo: u32,
    pub alto_maximo: u32,
    pub bits: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoCodec {
    pub norma: u32,
    pub codifica: u32,
    pub ancho: u32,
    pub alto: u32,
    /// `formato::*` de los cuadros.
    pub formato: u32,
    pub referencias: u32,
    /// `tasa::*`.
    pub tasa: u32,
    pub tasa_a: u32,
    pub tasa_b: u32,
    pub _relleno: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoCodificar {
    /// Superficie.
    pub origen: u32,
    /// Que se pueda empezar a leer desde él.
    pub clave: u32,
    pub zona: Rectangulo,
}

/// Lo que llega por los eventos de `evento::DE_PANTALLA`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EventoPantalla {
    pub tipo: u32,
    pub grafica: u32,
    /// `u32::MAX` si es de la gráfica entera.
    pub conector: u32,
    pub _relleno: u32,
    pub dato: u64,
    pub instante: i64,
}

const _: () = {
    assert!(size_of::<GraficaRed>() == 96 + 6 * LARGO_NOMBRE);
    assert!(size_of::<PantallaRed>() == 72 + LARGO_NOMBRE);
    assert!(size_of::<MedidaRed>() == 8 + LARGO_NOMBRE);
    assert!(size_of::<CodecRed>() == 24);
    assert!(size_of::<CuerpoCodec>() == 40);
    assert!(size_of::<CuerpoCodificar>() == 24);
    assert!(size_of::<EventoPantalla>() == 32);
};

// SEGURIDAD: todas son `repr(C)`, solo enteros y arreglos de enteros, con el
// relleno declarado (los tamaños de arriba lo comprueban).
unsafe impl Plano for GraficaRed {}
unsafe impl Plano for PantallaRed {}
unsafe impl Plano for MedidaRed {}
unsafe impl Plano for CodecRed {}
unsafe impl Plano for CuerpoCodec {}
unsafe impl Plano for CuerpoCodificar {}
unsafe impl Plano for EventoPantalla {}
