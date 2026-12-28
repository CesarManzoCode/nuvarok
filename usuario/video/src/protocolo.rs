//! Lo que viaja entre el servicio `video` y sus clientes.
//!
//! Por un canal con el servicio, con `CanalLlamar`. Cada petición empieza con
//! `Peticion` (operación y un identificador: conector, superficie o búfer
//! según la operación) seguida de su cuerpo; cada respuesta con `Respuesta`
//! (`estado` = 0 o `-(Error)`), `texto_largo` bytes de texto UTF-8 (la causa
//! completa de un error o un trozo del informe) y sus datos.
//!
//! | Operación | Cuerpo de la petición | Respuesta |
//! |---|---|---|
//! | `INFORME` | `a` = desde (byte) | `total` = bytes del informe; texto del trozo |
//! | `CONECTORES` | — | `cantidad` × `ConectorRed` |
//! | `EDID` | `id` = conector | los bytes del EDID |
//! | `MODOS` | `id` = conector | `cantidad` × `ModoRed` (el preferido marcado) |
//! | `ESTADO` | — | `EstadoRed` |
//! | `TOMAR` | — | la conexión queda dueña de la pantalla (`Ocupado` si es otra) |
//! | `SOLTAR` | — | se restaura lo que dejó el firmware |
//! | `FIJAR_MODO` | `id` = conector, `CuerpoModo` | `valor` = superficie visible |
//! | `CREAR_SUPERFICIE` | `CuerpoSuperficie`; `id` = gráfica + 1 (0: aquella con la que trabaja la conexión) | `SuperficieRed` y la manija de su memoria |
//! | `DESTRUIR` | `id` = superficie o búfer | — (`Ocupado` si se está mostrando) |
//! | `MOSTRAR` | `id` = superficie, `a` = 1 en vsync | `a` = instante |
//! | `PLANO` | `id` = superficie (0 apaga), `CuerpoPlano` | — |
//! | `CURSOR` | `id` = superficie (0 apaga), `a` = x del punto, `b` = y del punto | — |
//! | `MOVER_CURSOR` | `a` = x, `b` = y (pueden ser negativos) | — |
//! | `GAMA` | 768 × `u16` (rojo, verde, azul), o nada para la identidad | — |
//! | `ESPERAR_VSYNC` | — | `a` = instante del vsync |
//! | `APAGAR` | — | apaga la salida (la enciende otra vez `FIJAR_MODO`) |
//! | `SUSCRIBIR` | `a` = máscara de `evento::*` y una manija de canal (copia) | un `EventoVideo` por mensaje |
//! | `COPIAR`, `LLENAR`, `MEZCLAR`, `ESCALAR`, `CONVERTIR` | `CuerpoCopia` | `a` = valla, `valor` = motor (0: la aceleración) |
//! | `ESPERAR_VALLA` | `id` = motor, más (gráfica + 1) << 16 si no es la de la conexión, `a` = valla, `b` = plazo en ms | — |
//! | `CREAR_BUFER` | `a` = bytes, `b` = 1 si en memoria del sistema, `id` como en `CREAR_SUPERFICIE` | `SuperficieRed` y su manija |
//! | `MAPEAR` | `id` = búfer, `a` = dirección, `b` = `permiso::*` | en el espacio de la conexión |
//! | `DESMAPEAR` | `a` = dirección, `b` = bytes | — |
//! | `ENVIAR` | `id` = motor, las palabras de las órdenes | `a` = trabajo |
//! | `DIBUJAR` | un `Cuadro` (`cuadro_red`) | `a` = trabajo |
//! | `ESPERAR_TRABAJO` | `a` = trabajo | su resultado (la falla completa) |
//! | `ABRIR_ESPACIO` | — | el espacio propio en la gráfica (también se abre solo al mapear o mandar) |
//! | `CERRAR_ESPACIO` | — | lo suelta con sus mapas y trabajos |
//! | `ESTADO_TRABAJO` | `a` = trabajo | sin esperar: `valor` 1 si terminó, 0 si sigue; si falló, el error |
//! | `AUDIO` | — | `AudioRed`, el ELD y los descriptores de 3 bytes |
//! | `PROBAR` | `a` = `parte::*` o 0 (todas) | texto: una línea «parte · nombre · bien|FALLO: …» por comprobación |
//! | `ENERGIA` | — | 40 bytes de `biblioteca::energia::InformeEnergia` |
//! | `CONECTAR` | una manija de canal (copia); `a` = 1: con mando, que puede `PUERTA_ISP` y `AJUSTAR_GRAFICAS` (solo lo da una que ya lo tenga) | ese canal queda como otra conexión |
//! | `PUERTA_SONIDO` | una manija de canal (pide una conexión con mando) | por ese canal, el audio de las gráficas para `sonido` (`controlador::remoto::audio_grafica`); `NoSoportado` si ninguna lo necesita |
//! | `PUERTA_ISP` | una manija de canal (pide una conexión con mando) | por ese canal, el ISP de cámara de la gráfica (`controlador::remoto::isp`); `NoSoportado` si ninguna lo ofrece |
//!
//! Todo lo anterior trabaja con la gráfica principal y con una pantalla, la que
//! sigue el núcleo; lo de varias gráficas y varias pantallas está en `varias`.
//!
//! Lo que una conexión crea (superficies, búferes, su espacio en la gráfica,
//! su suscripción) es suyo: al cerrarse se suelta todo, y si era la dueña de
//! la pantalla se restaura lo que dejó el firmware.

use core::mem::size_of;

use administrador::Plano;

use crate::interfaz::Modo;

pub mod cambio_red;
pub mod cuadro_red;
pub mod varias;

pub mod operacion {
    pub const INFORME: u32 = 1;
    pub const CONECTORES: u32 = 2;
    pub const EDID: u32 = 3;
    pub const MODOS: u32 = 4;
    pub const ESTADO: u32 = 5;
    pub const TOMAR: u32 = 6;
    pub const SOLTAR: u32 = 7;
    pub const FIJAR_MODO: u32 = 8;
    pub const CREAR_SUPERFICIE: u32 = 9;
    pub const DESTRUIR: u32 = 10;
    pub const MOSTRAR: u32 = 11;
    pub const PLANO: u32 = 12;
    pub const CURSOR: u32 = 13;
    pub const MOVER_CURSOR: u32 = 14;
    pub const GAMA: u32 = 15;
    pub const ESPERAR_VSYNC: u32 = 16;
    pub const APAGAR: u32 = 17;
    pub const SUSCRIBIR: u32 = 18;
    pub const COPIAR: u32 = 19;
    pub const LLENAR: u32 = 20;
    pub const MEZCLAR: u32 = 21;
    pub const ESCALAR: u32 = 22;
    pub const CONVERTIR: u32 = 23;
    pub const ESPERAR_VALLA: u32 = 24;
    pub const CREAR_BUFER: u32 = 25;
    pub const MAPEAR: u32 = 26;
    pub const DESMAPEAR: u32 = 27;
    pub const ENVIAR: u32 = 28;
    pub const AUDIO: u32 = 29;
    pub const PROBAR: u32 = 30;
    pub const ENERGIA: u32 = 31;
    pub const CONECTAR: u32 = 32;
    pub const DIBUJAR: u32 = 33;
    pub const ESPERAR_TRABAJO: u32 = 34;
    pub const ABRIR_ESPACIO: u32 = 35;
    pub const CERRAR_ESPACIO: u32 = 36;
    pub const ESTADO_TRABAJO: u32 = 37;
    // Varias gráficas y varias pantallas (`varias`).
    pub const GRAFICAS: u32 = 38;
    pub const PANTALLAS: u32 = 39;
    pub const EDID_DE: u32 = 40;
    pub const MODOS_DE: u32 = 41;
    pub const CAMBIAR: u32 = 42;
    pub const MOVER_CURSOR_DE: u32 = 43;
    pub const VSYNC_DE: u32 = 44;
    pub const BRILLO: u32 = 45;
    pub const TRABAJAR_EN: u32 = 46;
    pub const IMPORTAR: u32 = 47;
    pub const MEDIDAS: u32 = 48;
    pub const PERFIL: u32 = 49;
    pub const REINICIAR: u32 = 50;
    pub const CORRIENTE: u32 = 51;
    pub const PRINCIPAL: u32 = 52;
    pub const CODECS: u32 = 53;
    pub const ABRIR_CODEC: u32 = 54;
    pub const CERRAR_CODEC: u32 = 55;
    pub const DECODIFICAR: u32 = 56;
    pub const CODIFICAR: u32 = 57;
    pub const TOMAR_CODIFICADO: u32 = 58;
    pub const AJUSTAR_GRAFICAS: u32 = 59;
    pub const PUERTA_ISP: u32 = 60;
    pub const PUERTA_SONIDO: u32 = 61;
}

/// Eventos a los suscriptores (bits de la máscara y `EventoVideo::tipo`).
pub mod evento {
    /// Se conectó o desconectó un monitor: `a` = conector, `b` = 1 si quedó conectado.
    pub const CONEXION: u32 = 1 << 0;
    /// Empezó un cuadro: `b` = instante.
    pub const VSYNC: u32 = 1 << 1;
    /// La gráfica se volvió a iniciar tras dormir; `a` = 1 si se perdió el
    /// contenido de la memoria de video (hay que volver a dibujar).
    pub const RECUPERADO: u32 = 1 << 2;

    // Los de abajo llegan como `varias::EventoPantalla`.

    /// Un cambio pedido con aviso ya está a la vista: `dato` = su marca.
    pub const ENTRO: u32 = 1 << 3;
    /// Se conectó (`dato` = 1) o desconectó (0) un monitor de cualquier gráfica.
    pub const PANTALLAS: u32 = 1 << 4;
    /// Empezó un cuadro en una pantalla con `VSYNC_DE`.
    pub const CUADRO: u32 = 1 << 5;
    /// Una gráfica apareció, se fue, se apagó o cambió la principal: `dato` =
    /// `varias::estado_grafica::*`.
    pub const GRAFICAS: u32 = 1 << 6;
    /// Una gráfica se colgó y volvió: `dato` = 1 si perdió su memoria.
    pub const RECUPERADA: u32 = 1 << 7;

    pub const DE_PANTALLA: u32 = ENTRO | PANTALLAS | CUADRO | GRAFICAS | RECUPERADA;
}

/// `ConectorRed::tipo`.
pub mod tipo_conector {
    pub const HDMI: u32 = 1;
    pub const DISPLAYPORT: u32 = 2;
    pub const DVI: u32 = 3;
    pub const PANEL: u32 = 4;
    pub const VGA: u32 = 5;
    pub const OTRO: u32 = 6;

    pub fn nombre(t: u32) -> &'static str {
        match t {
            HDMI => "HDMI",
            DISPLAYPORT => "DisplayPort",
            DVI => "DVI",
            PANEL => "panel",
            VGA => "VGA",
            _ => "otro",
        }
    }
}

/// Permisos de `MAPEAR` en el espacio de la conexión.
pub mod permiso {
    pub const ESCRIBIR: u64 = 1 << 0;
    pub const EJECUTAR: u64 = 1 << 1;
}

/// Motores de la gráfica, como viajan.
pub mod motor {
    pub const GRAFICOS: u32 = 1;
    pub const COMPUTO: u32 = 2;
    pub const COPIAS: u32 = 3;
}

/// Partes para `PROBAR`.
pub mod parte {
    pub const TODAS: u64 = 0;
    pub const ATOM: u64 = 1;
    pub const EDID: u64 = 2;
    pub const PANTALLA: u64 = 3;
    pub const GPU: u64 = 4;
    pub const ACELERACION: u64 = 5;
    pub const DIBUJO: u64 = 6;
}

/// Formatos como viajan (`Formato`).
pub mod formato {
    use controlador::familias::video::Formato;

    pub const XRGB8888: u32 = 1;
    pub const ARGB8888: u32 = 2;
    pub const XRGB2101010: u32 = 3;

    const TODOS: [(Formato, u32); 19] = [
        (Formato::Xrgb8888, XRGB8888),
        (Formato::Argb8888, ARGB8888),
        (Formato::Xrgb2101010, XRGB2101010),
        (Formato::C8, 4),
        (Formato::Rgb565, 5),
        (Formato::Rgb888, 6),
        (Formato::Xbgr8888, 7),
        (Formato::Abgr8888, 8),
        (Formato::Argb2101010, 9),
        (Formato::Xbgr2101010, 10),
        (Formato::Abgr2101010, 11),
        (Formato::Abgr16161616F, 12),
        (Formato::Xbgr16161616F, 13),
        (Formato::Yuyv, 14),
        (Formato::Uyvy, 15),
        (Formato::Nv12, 16),
        (Formato::P010, 17),
        (Formato::P012, 18),
        (Formato::P016, 19),
    ];

    pub fn numero(f: Formato) -> u32 {
        TODOS.iter().find(|t| t.0 == f).map_or(0, |t| t.1)
    }

    pub fn de(numero: u32) -> Option<Formato> {
        TODOS.iter().find(|t| t.1 == numero).map(|t| t.0)
    }
}

/// Las direcciones que una conexión puede usar en su espacio de la gráfica.
pub use controlador::familias::video::{FIN_CLIENTE, INICIO_CLIENTE};

/// Bytes de texto por respuesta.
pub const MAX_TEXTO: usize = 12 * 1024;
/// Entradas de la tabla de gama (por color).
pub const ENTRADAS_GAMA: usize = 256;
pub const LARGO_NOMBRE: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Peticion {
    pub operacion: u32,
    pub id: u32,
    pub a: u64,
    pub b: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Respuesta {
    pub estado: i32,
    pub cantidad: u32,
    pub total: u32,
    pub texto_largo: u32,
    pub valor: u64,
    pub a: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ModoRed {
    pub ancho: u32,
    pub alto: u32,
    pub reloj_khz: u32,
    pub h_total: u32,
    pub h_sinc_inicio: u32,
    pub h_sinc_fin: u32,
    pub v_total: u32,
    pub v_sinc_inicio: u32,
    pub v_sinc_fin: u32,
    /// bit 0 H+, bit 1 V+, bit 2 entrelazado, bit 3 preferido.
    pub banderas: u32,
    pub vic: u32,
    pub _relleno: u32,
}

impl From<&Modo> for ModoRed {
    fn from(m: &Modo) -> ModoRed {
        ModoRed {
            ancho: m.ancho,
            alto: m.alto,
            reloj_khz: m.reloj_khz,
            h_total: m.h_total,
            h_sinc_inicio: m.h_sinc_inicio,
            h_sinc_fin: m.h_sinc_fin,
            v_total: m.v_total,
            v_sinc_inicio: m.v_sinc_inicio,
            v_sinc_fin: m.v_sinc_fin,
            banderas: u32::from(m.h_positivo)
                | u32::from(m.v_positivo) << 1
                | u32::from(m.entrelazado) << 2
                | u32::from(m.preferido) << 3,
            vic: u32::from(m.vic),
            _relleno: 0,
        }
    }
}

impl From<&ModoRed> for Modo {
    fn from(m: &ModoRed) -> Modo {
        Modo {
            ancho: m.ancho,
            alto: m.alto,
            reloj_khz: m.reloj_khz,
            h_total: m.h_total,
            h_sinc_inicio: m.h_sinc_inicio,
            h_sinc_fin: m.h_sinc_fin,
            v_total: m.v_total,
            v_sinc_inicio: m.v_sinc_inicio,
            v_sinc_fin: m.v_sinc_fin,
            h_positivo: m.banderas & 1 != 0,
            v_positivo: m.banderas & 2 != 0,
            entrelazado: m.banderas & 4 != 0,
            vic: m.vic as u8,
            preferido: m.banderas & 8 != 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ConectorRed {
    pub id: u32,
    /// `tipo_conector::*`.
    pub tipo: u32,
    pub conectado: u32,
    /// Muestra imagen ahora.
    pub activo: u32,
    pub nombre: [u8; LARGO_NOMBRE],
}

/// Lo que se ve ahora.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoRed {
    pub modo: ModoRed,
    /// Superficie visible de esta conexión (0 si es la del firmware o de otra).
    pub superficie: u32,
    /// 1 si esta conexión es la dueña, 2 si es otra, 0 si nadie.
    pub duena: u32,
    pub conector: u32,
    pub hdmi: u32,
    pub encendida: u32,
    pub _relleno: u32,
    /// Dirección de la superficie visible en el espacio de la gráfica.
    pub direccion: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoModo {
    pub modo: ModoRed,
    /// Superficie a mostrar con ese modo (0: el servicio crea una negra).
    pub superficie: u32,
    pub _relleno: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoSuperficie {
    pub ancho: u32,
    pub alto: u32,
    /// `formato::*`.
    pub formato: u32,
    /// 1: en memoria del sistema (no se puede mostrar); 0: en memoria de video.
    pub sistema: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SuperficieRed {
    pub id: u32,
    pub ancho: u32,
    pub alto: u32,
    /// Bytes de una línea a la siguiente.
    pub paso: u32,
    pub formato: u32,
    pub sistema: u32,
    pub bytes: u64,
    /// Dónde empieza en la memoria que viaja con la respuesta.
    pub desplazamiento: u64,
    /// Dirección en el espacio de la gráfica del manejador.
    pub direccion: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoPlano {
    pub x: i32,
    pub y: i32,
    pub ancho: u32,
    pub alto: u32,
    /// Opacidad de todo el plano, 0..=255.
    pub alfa: u32,
    pub _relleno: u32,
}

/// Un rectángulo de una superficie.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rectangulo {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// Una operación 2D: de `origen` a `destino` (`LLENAR` no usa el origen).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CuerpoCopia {
    pub origen: u32,
    pub destino: u32,
    pub rect_origen: Rectangulo,
    pub rect_destino: Rectangulo,
    /// `LLENAR`: el píxel en el formato del destino. `ESCALAR`: 1 bilineal,
    /// 0 vecino más próximo.
    pub color: u32,
    /// `MEZCLAR`: opacidad global 0..=255.
    pub alfa: u32,
}

/// La salida que puede sonar.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioRed {
    pub hay: u32,
    pub conector: u32,
    pub tipo: u32,
    pub reloj_khz: u32,
    pub eld_largo: u32,
    pub descriptores: u32,
    pub altavoces: u32,
    /// (video << 8 | audio) del EDID, o 0xffff_ffff si no lo trae.
    pub retraso: u32,
    pub fabricante: u32,
    pub producto: u32,
    /// Lo que pasó al encender el audio: 0 sin encender, 1 encendido, 2 falló.
    pub estado: u32,
    pub _relleno: u32,
    pub nombre: [u8; LARGO_NOMBRE],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EventoVideo {
    /// `evento::*`.
    pub tipo: u32,
    pub a: u32,
    pub b: u64,
}

const _: () = {
    assert!(size_of::<Peticion>() == 24);
    assert!(size_of::<Respuesta>() == 32);
    assert!(size_of::<ModoRed>() == 48);
    assert!(size_of::<ConectorRed>() == 16 + LARGO_NOMBRE);
    assert!(size_of::<EstadoRed>() == 80);
    assert!(size_of::<CuerpoModo>() == 56);
    assert!(size_of::<CuerpoSuperficie>() == 16);
    assert!(size_of::<SuperficieRed>() == 48);
    assert!(size_of::<CuerpoPlano>() == 24);
    assert!(size_of::<CuerpoCopia>() == 48);
    assert!(size_of::<AudioRed>() == 48 + LARGO_NOMBRE);
    assert!(size_of::<EventoVideo>() == 16);
};

// SEGURIDAD: todas son `repr(C)`, solo enteros y arreglos de enteros, con el
// relleno declarado (los tamaños de arriba lo comprueban).
unsafe impl Plano for Peticion {}
unsafe impl Plano for Respuesta {}
unsafe impl Plano for ModoRed {}
unsafe impl Plano for ConectorRed {}
unsafe impl Plano for EstadoRed {}
unsafe impl Plano for CuerpoModo {}
unsafe impl Plano for CuerpoSuperficie {}
unsafe impl Plano for SuperficieRed {}
unsafe impl Plano for CuerpoPlano {}
unsafe impl Plano for Rectangulo {}
unsafe impl Plano for CuerpoCopia {}
unsafe impl Plano for AudioRed {}
unsafe impl Plano for EventoVideo {}
