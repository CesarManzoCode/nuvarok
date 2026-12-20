//! Consola del núcleo: texto sobre el framebuffer temprano y puerto serie.
//!
//! Una sola ruta de salida para todo el núcleo (I-007): las celdas viven en un
//! búfer estático, la pantalla es solo destino y nada usa memoria dinámica.
//! Las dos primeras filas pertenecen a la barra de mediciones y no se
//! desplazan; el texto corre por debajo, continuando desde donde lo dejó el
//! cargador.
//!
//! Todo el uso de `comun::texto` está en este archivo, para que un cambio en
//! ese módulo se corrija en un solo lugar.

pub mod serie;

use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use comun::arranque::{InfoArranque, Pantalla};
pub use comun::texto::Color;
use comun::texto::{Celda, Consola, Lienzo, escala_del_cargador};

use crate::opciones;
use crate::sinc::Candado;

use serie::Serie;

/// Filas reservadas arriba para la barra de mediciones.
pub const FILAS_BARRA: usize = 2;
/// Ancho y alto de un glifo sin escalar.
const ANCHO_GLIFO: usize = 8;
const ALTO_GLIFO: usize = 16;
/// Celdas que caben en 1920×1080 con escala 1 (240 columnas × 67 filas).
const MAX_CELDAS: usize = 240 * 67;
/// Mayor escala que se prueba al ajustar pantallas grandes al búfer.
const ESCALA_MAXIMA: usize = comun::texto::ESCALA_MAXIMA;

/// Crea un color a partir de sus componentes.
pub fn rgb(rojo: u8, verde: u8, azul: u8) -> Color {
    Color(rojo, verde, azul)
}

// ---------------------------------------------------------------------------
// Búfer estático de celdas
// ---------------------------------------------------------------------------

struct AlmacenCeldas(UnsafeCell<[Celda; MAX_CELDAS]>);

// SEGURIDAD: el contenido solo se entrega una vez, como `&'static mut`, a la
// consola global (ver `tomar_celdas`); nadie más lo toca.
unsafe impl Sync for AlmacenCeldas {}

static CELDAS: AlmacenCeldas = AlmacenCeldas(UnsafeCell::new([Celda::vacia(Color::TEXTO, Color::FONDO); MAX_CELDAS]));
static CELDAS_TOMADAS: AtomicBool = AtomicBool::new(false);

/// Entrega las primeras `cantidad` celdas, una sola vez en la vida del núcleo.
fn tomar_celdas(cantidad: usize) -> Option<&'static mut [Celda]> {
    if cantidad > MAX_CELDAS || CELDAS_TOMADAS.swap(true, Ordering::AcqRel) {
        return None;
    }
    // SEGURIDAD: el `swap` de arriba garantiza que esta es la única vez que se
    // crea una referencia mutable al almacén, y vive para siempre.
    let todas: &'static mut [Celda; MAX_CELDAS] = unsafe { &mut *CELDAS.0.get() };
    Some(&mut todas[..cantidad])
}

// ---------------------------------------------------------------------------
// Estado global
// ---------------------------------------------------------------------------

struct Estado {
    pantalla: Option<Consola<'static>>,
    /// Framebuffer que entregó el firmware, para darlo a un programa.
    firmware: Option<Pantalla>,
    /// Un programa tomó la pantalla: la consola guarda el texto en sus celdas
    /// sin dibujarlo, sigue por el puerto serie y el registro, y vuelve a
    /// dibujar cuando el programa la suelta o para la pantalla de fallos.
    cedida: bool,
    columnas: usize,
    filas: usize,
    serie: Serie,
}

// SEGURIDAD: `Consola` guarda un puntero al framebuffer y al búfer de celdas;
// ambos son globales y todo acceso pasa por el candado de `CONSOLA`.
unsafe impl Send for Estado {}

impl Estado {
    const VACIO: Estado = Estado {
        pantalla: None,
        firmware: None,
        cedida: false,
        columnas: 0,
        filas: 0,
        serie: Serie::AUSENTE,
    };
}

impl fmt::Write for Estado {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        if let Some(pantalla) = self.pantalla.as_mut() {
            // Cedida, la consola está oculta: el texto queda en las celdas.
            let _ = pantalla.write_str(texto);
        }
        self.serie.enviar(texto.as_bytes());
        Ok(())
    }
}

static CONSOLA: Candado<Estado> = Candado::new(Estado::VACIO);

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

/// Inicia la consola sobre el framebuffer temprano y detecta COM1.
///
/// Lee las opciones `escala` y `serie` (hay que haber llamado antes a
/// `opciones::iniciar`). Si no hay pantalla utilizable, queda solo el puerto
/// serie. Una segunda llamada no hace nada.
pub fn iniciar(info: &InfoArranque) {
    let mut estado = CONSOLA.lock();
    if estado.pantalla.is_some() || estado.serie.activo() {
        return;
    }

    if opciones::opcion("serie") != Some("no") {
        estado.serie = Serie::iniciar();
    }

    let pantalla = info.pantalla;
    if pantalla.fisica != 0 && pantalla.tamano != 0 {
        estado.firmware = Some(pantalla);
    }
    if info.pantalla_virtual == 0 || pantalla.ancho == 0 || pantalla.alto == 0 {
        return;
    }

    // Escala pedida y, si la pantalla es tan grande que no cabe en el búfer
    // de celdas, la menor escala mayor que sí cabe.
    let mut escala: usize = if opciones::opcion_numero("escala") == Some(2) { 2 } else { 1 };
    let ancho = pantalla.ancho as usize;
    let alto = pantalla.alto as usize;
    let dimensiones = |escala: usize| (ancho / (ANCHO_GLIFO * escala), alto / (ALTO_GLIFO * escala));
    loop {
        let (columnas, filas) = dimensiones(escala);
        if columnas * filas <= MAX_CELDAS || escala >= ESCALA_MAXIMA {
            break;
        }
        escala += 1;
    }
    let (columnas, filas) = dimensiones(escala);
    // Hace falta al menos la barra y una fila de texto.
    if columnas == 0 || filas <= FILAS_BARRA || columnas * filas > MAX_CELDAS {
        return;
    }

    let Some(celdas) = tomar_celdas(columnas * filas) else {
        return;
    };

    // SEGURIDAD: el cargador mapeó el framebuffer completo (`pantalla.tamano`
    // bytes) en `pantalla_virtual` con escritura y caché WC, y ese mapeo es
    // parte de la mitad alta que el núcleo conserva para siempre.
    let lienzo = match unsafe { Lienzo::nuevo(&pantalla, info.pantalla_virtual as *mut u8) } {
        Ok(lienzo) => lienzo,
        Err(_) => return,
    };
    // Seguir justo donde quedó el cargador (que pudo usar otra escala).
    let escala_cargador = escala_del_cargador(ancho);
    let Ok(consola) = Consola::reconstruir(
        lienzo,
        escala,
        celdas,
        FILAS_BARRA,
        filas - FILAS_BARRA,
        info.consola,
        escala_cargador,
    ) else {
        return;
    };

    estado.columnas = columnas;
    estado.filas = filas;
    estado.pantalla = Some(consola);
    // La barra empieza limpia, en colores neutros.
    limpiar_barra(&mut estado);
}

/// Columnas y filas totales de la rejilla (incluida la barra), si hay pantalla.
pub fn dimensiones() -> Option<(usize, usize)> {
    let estado = CONSOLA.lock();
    estado.pantalla.as_ref().map(|_| (estado.columnas, estado.filas))
}

/// Si el puerto serie COM1 quedó activo.
pub fn serie_activa() -> bool {
    CONSOLA.lock().serie.activo()
}

/// El framebuffer que entregó el firmware (GOP), si hubo.
pub fn pantalla_firmware() -> Option<Pantalla> {
    CONSOLA.lock().firmware
}

/// Un programa tomó la pantalla (`PantallaObtener`): la consola deja de
/// dibujar en ella (la barra incluida); lo que se escribe queda en sus celdas
/// y sigue por el puerto serie y el registro. Vuelve a dibujar con
/// `recuperar_pantalla` o para la pantalla de fallos.
pub fn ceder_pantalla() {
    let ya = {
        let mut estado = CONSOLA.lock();
        let ya = core::mem::replace(&mut estado.cedida, true);
        if let Some(pantalla) = estado.pantalla.as_mut() {
            pantalla.ocultar(true);
        }
        ya
    };
    if !ya {
        crate::info!("consola: un programa tomó la pantalla; el núcleo sigue por el puerto serie y el registro");
    }
}

/// El programa soltó la pantalla: la consola la recupera y la redibuja
/// entera desde sus celdas, con lo escrito mientras no la tenía.
pub fn recuperar_pantalla() {
    let era = {
        let mut estado = CONSOLA.lock();
        let era = core::mem::replace(&mut estado.cedida, false);
        if let Some(pantalla) = estado.pantalla.as_mut() {
            pantalla.ocultar(false);
        }
        if era {
            limpiar_barra(&mut estado);
        }
        era
    };
    if era {
        crate::info!("consola: el programa soltó la pantalla; el núcleo vuelve a dibujar en ella");
    }
}

/// Escribe texto en la pantalla y en el puerto serie.
pub fn escribir(texto: &str) {
    let mut estado = CONSOLA.lock();
    let _ = estado.write_str(texto);
}

/// Escribe texto con formato. No debe llamarse desde dentro de un `Display`
/// que se esté imprimiendo con esta misma consola (el candado no es recursivo).
pub fn escribir_fmt(argumentos: fmt::Arguments<'_>) {
    let mut estado = CONSOLA.lock();
    let _ = estado.write_fmt(argumentos);
}

/// Escribe `texto` en una fila de la barra (0 o 1) sin mover el cursor y
/// rellena el resto de la fila con el color de fondo. El texto se recorta al
/// ancho de la pantalla. Solo pantalla, nada al puerto serie.
///
/// Se llama desde un temporizador (contexto de interrupción): si la consola
/// está tomada (quizá por el mismo código que la interrupción cortó), no
/// dibuja y devuelve `false`; la barra se vuelve a dibujar en el siguiente
/// segundo.
pub fn barra_escribir(fila: usize, texto: &str, frente: Color, fondo: Color) -> bool {
    if fila >= FILAS_BARRA {
        return false;
    }
    let Some(mut estado) = CONSOLA.try_lock() else {
        return false;
    };
    if estado.cedida {
        return false;
    }
    let columnas = estado.columnas;
    let Some(pantalla) = estado.pantalla.as_mut() else {
        return false;
    };
    let fin = texto
        .char_indices()
        .nth(columnas)
        .map_or(texto.len(), |(posicion, _)| posicion);
    let visible = &texto[..fin];
    pantalla.escribir_fuera(fila, 0, visible, frente, fondo);

    // Relleno con espacios hasta el borde derecho.
    const ESPACIOS: &str = "                                ";
    let mut columna = visible.chars().count();
    while columna < columnas {
        let cuantas = (columnas - columna).min(ESPACIOS.len());
        pantalla.escribir_fuera(fila, columna, &ESPACIOS[..cuantas], frente, fondo);
        columna += cuantas;
    }
    true
}

fn limpiar_barra(estado: &mut Estado) {
    let columnas = estado.columnas;
    let Some(pantalla) = estado.pantalla.as_mut() else {
        return;
    };
    const ESPACIOS: &str = "                                ";
    let negro = rgb(0, 0, 0);
    let gris = rgb(200, 200, 200);
    for fila in 0..FILAS_BARRA {
        let mut columna = 0;
        while columna < columnas {
            let cuantas = (columnas - columna).min(ESPACIOS.len());
            pantalla.escribir_fuera(fila, columna, &ESPACIOS[..cuantas], gris, negro);
            columna += cuantas;
        }
    }
}

/// Toma la consola aunque otra CPU (ya detenida) la tuviera tomada.
///
/// Solo para el pánico, con las demás CPU detenidas. Si el candado está libre
/// no se toca; si está tomado, se fuerza su liberación. Lo que la CPU detenida
/// dejó a medias en pantalla puede verse mal, pero el estado de la consola es
/// de tamaño fijo y se puede seguir usando.
pub fn modo_panico() {
    if let Some(guarda) = CONSOLA.try_lock() {
        drop(guarda);
        return;
    }
    // SEGURIDAD: se llama solo desde el pánico, con las demás CPU detenidas;
    // quien tenía el candado ya no volverá a ejecutarse, y esta CPU será la
    // única que escriba en la consola desde aquí.
    unsafe { CONSOLA.forzar_desbloqueo() };
}

/// Limpia la pantalla con fondo azul oscuro y texto claro, y deja el cursor
/// arriba a la izquierda del área de texto, para la pantalla de pánico.
pub fn limpiar_para_panico() {
    let mut estado = CONSOLA.lock();
    // La pantalla de fallos se dibuja aunque un programa tuviera la pantalla.
    estado.cedida = false;
    if let Some(pantalla) = estado.pantalla.as_mut() {
        pantalla.ocultar(false);
        // Colores ANSI estándar: texto blanco brillante sobre fondo azul.
        let _ = pantalla.write_str("\x1b[0;97;44m");
        pantalla.limpiar();
    }
    // Al puerto serie solo se le marca el límite, sin borrar el historial.
    estado.serie.enviar(b"\r\n");
}
