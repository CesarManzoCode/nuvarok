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
use crate::sinc::{Candado, GuardaCandado};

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
    /// El framebuffer del firmware como lo dejó el cargador: a él se vuelve.
    lienzo_firmware: Option<Lienzo>,
    /// La superficie que se está mostrando cuando la consola todavía no pasó a
    /// ella (`PantallaCambiar`): se adopta justo antes de dibujar, así los
    /// cambios de superficie de un programa no recortan el texto guardado.
    pendiente: Option<Lienzo>,
    /// La escala de texto pedida con la opción `escala`.
    escala_pedida: usize,
    /// Framebuffer que entregó el firmware, para darlo a un programa.
    firmware: Option<Pantalla>,
    /// Un programa tomó la pantalla: la consola guarda el texto en sus celdas
    /// sin dibujarlo, sigue por el puerto serie y el registro, y vuelve a
    /// dibujar cuando el programa la suelta o para la pantalla de fallos.
    cedida: bool,
    /// Hilo que escribió lo último (0 = el núcleo).
    ultimo: u64,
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
        lienzo_firmware: None,
        pendiente: None,
        escala_pedida: 1,
        firmware: None,
        cedida: false,
        ultimo: 0,
        columnas: 0,
        filas: 0,
        serie: Serie::AUSENTE,
    };
}

impl Estado {
    fn intercalar(&mut self, texto: &str) {
        if let Some(pantalla) = self.pantalla.as_mut() {
            pantalla.intercalar(texto);
        }
        self.a_la_serie(texto);
    }

    fn a_la_serie(&mut self, texto: &str) {
        if !SERIE_RESERVADA.load(Ordering::Acquire) {
            self.serie.enviar(texto.as_bytes());
            SERIE_PRESENTE.store(self.serie.activo(), Ordering::Release);
        }
    }
}

impl fmt::Write for Estado {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        if let Some(pantalla) = self.pantalla.as_mut() {
            // Cedida, la consola está oculta: el texto queda en las celdas.
            let _ = pantalla.write_str(texto);
        }
        self.a_la_serie(texto);
        Ok(())
    }
}

static CONSOLA: Candado<Estado> = Candado::new(Estado::VACIO);

/// COM1 quedó activo (copia sin candado de `Estado::serie`, para quien lee o
/// escribe bytes crudos: el depurador del núcleo).
static SERIE_PRESENTE: AtomicBool = AtomicBool::new(false);
/// El puerto serie lo usa el depurador remoto: la consola deja de escribir en
/// él (la pantalla y el registro siguen). La pantalla de fallos lo recupera.
static SERIE_RESERVADA: AtomicBool = AtomicBool::new(false);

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
        SERIE_PRESENTE.store(estado.serie.activo(), Ordering::Release);
    }

    let pantalla = info.pantalla;
    if pantalla.fisica != 0 && pantalla.tamano != 0 {
        estado.firmware = Some(pantalla);
    }
    if info.pantalla_virtual == 0 || pantalla.ancho == 0 || pantalla.alto == 0 {
        return;
    }

    let escala_pedida = if opciones::opcion_numero("escala") == Some(2) { 2 } else { 1 };
    estado.escala_pedida = escala_pedida;
    let ancho = pantalla.ancho as usize;
    let alto = pantalla.alto as usize;
    let Some((escala, columnas, filas)) = geometria(ancho, alto, escala_pedida) else {
        return;
    };

    // Todo el almacén: otra superficie puede pedir una rejilla más grande.
    let Some(celdas) = tomar_celdas(MAX_CELDAS) else {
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
    estado.lienzo_firmware = Some(lienzo);
    estado.pantalla = Some(consola);
    // La barra empieza limpia, en colores neutros.
    limpiar_barra(&mut estado);
}

/// Escala, columnas y filas de la rejilla para una pantalla de `ancho` por
/// `alto` píxeles: la escala pedida y, si la pantalla es tan grande que no cabe
/// en el búfer de celdas, la menor escala mayor que sí cabe. `None` si no hay
/// lugar para la barra y una fila de texto.
fn geometria(ancho: usize, alto: usize, escala_pedida: usize) -> Option<(usize, usize, usize)> {
    let dimensiones = |escala: usize| (ancho / (ANCHO_GLIFO * escala), alto / (ALTO_GLIFO * escala));
    let mut escala = escala_pedida.clamp(1, ESCALA_MAXIMA);
    loop {
        let (columnas, filas) = dimensiones(escala);
        if columnas * filas <= MAX_CELDAS || escala >= ESCALA_MAXIMA {
            break;
        }
        escala += 1;
    }
    let (columnas, filas) = dimensiones(escala);
    (columnas != 0 && filas > FILAS_BARRA && columnas * filas <= MAX_CELDAS).then_some((escala, columnas, filas))
}

/// Si la consola puede escribir en una pantalla de ese tamaño.
pub fn cabe_texto(ancho: u32, alto: u32) -> bool {
    geometria(ancho as usize, alto as usize, 1).is_some()
}

/// Pasa la consola a la superficie pendiente, si hay una.
fn adoptar(estado: &mut Estado) {
    let Some(lienzo) = estado.pendiente.take() else {
        return;
    };
    let Some((escala, columnas, filas)) = geometria(lienzo.ancho(), lienzo.alto(), estado.escala_pedida) else {
        return;
    };
    let Some(pantalla) = estado.pantalla.as_mut() else {
        return;
    };
    if pantalla.cambiar_lienzo(lienzo, escala, FILAS_BARRA, filas - FILAS_BARRA).is_ok() {
        estado.columnas = columnas;
        estado.filas = filas;
        if !estado.cedida {
            limpiar_barra(estado);
        }
    }
}

/// Desde ahora se ve otra superficie (`PantallaCambiar`): la consola y la
/// pantalla de fallos dibujan en ella. `nueva` es su lienzo, ya mapeado en el
/// núcleo para siempre; `None` es volver a la que dejó el firmware. `false` si
/// el núcleo no tiene pantalla.
pub fn cambiar_superficie(nueva: Option<Lienzo>) -> bool {
    let mut estado = CONSOLA.lock();
    let Some(lienzo) = nueva.or(estado.lienzo_firmware) else {
        return false;
    };
    if estado.pantalla.is_none() {
        return false;
    }
    estado.pendiente = Some(lienzo);
    if !estado.cedida {
        adoptar(&mut estado);
    }
    true
}

/// Columnas y filas totales de la rejilla (incluida la barra), si hay pantalla.
pub fn dimensiones() -> Option<(usize, usize)> {
    let estado = CONSOLA.lock();
    estado.pantalla.as_ref().map(|_| (estado.columnas, estado.filas))
}

/// Columnas y filas de la región donde corre el texto (sin la barra), si hay
/// pantalla.
pub fn tamano_texto() -> Option<(usize, usize)> {
    CONSOLA.lock().pantalla.as_ref().map(|p| (p.columnas(), p.filas()))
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
        adoptar(&mut estado);
        if let Some(pantalla) = estado.pantalla.as_mut() {
            pantalla.ocultar(false);
            if era {
                // También los márgenes que dejó pintados el programa.
                pantalla.redibujar_todo();
            }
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

/// Un mensaje del núcleo, con su salto de línea al final: no se mezcla con lo
/// que un programa tenga a medio escribir (E-273).
pub fn mensaje(texto: &str) {
    CONSOLA.lock().intercalar(texto);
}

/// Lo que escribe el hilo `quien`. Una línea completa de uno no se mezcla con
/// lo que otro dejó a medias, aunque sean del mismo programa (E-433); `completa` lo dice quien llama.
pub fn escribir_de(quien: u64, texto: &str, completa: bool) {
    let mut estado = CONSOLA.lock();
    if completa && quien != estado.ultimo {
        estado.intercalar(texto);
    } else {
        estado.ultimo = quien;
        let _ = estado.write_str(texto);
    }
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
    if CONSOLA.try_lock().is_none() {
        // SEGURIDAD: se llama solo desde el pánico, con las demás CPU
        // detenidas; quien tenía el candado ya no volverá a ejecutarse, y esta
        // CPU será la única que escriba en la consola desde aquí.
        unsafe { CONSOLA.forzar_desbloqueo() };
    }
    // La pantalla de fallos mide la rejilla antes de limpiar: tiene que ser ya
    // la de la superficie que se está mostrando (D-035).
    adoptar(&mut CONSOLA.lock());
}

/// Limpia la pantalla con fondo azul oscuro y texto claro, y deja el cursor
/// arriba a la izquierda del área de texto, para la pantalla de pánico.
pub fn limpiar_para_panico() {
    let mut estado = CONSOLA.lock();
    // La pantalla de fallos se dibuja aunque un programa tuviera la pantalla.
    estado.cedida = false;
    adoptar(&mut estado);
    if let Some(pantalla) = estado.pantalla.as_mut() {
        pantalla.ocultar(false);
        // Sin el cursor que dejara un programa, y en colores ANSI estándar:
        // texto blanco brillante sobre fondo azul.
        let _ = pantalla.write_str("\x1b[?25l\x1b[0;97;44m");
        // Toda la pantalla, para que no quede nada de lo que se veía antes.
        let lienzo = *pantalla.lienzo();
        lienzo.rellenar(0, 0, lienzo.ancho(), lienzo.alto(), Color::AZUL);
        pantalla.limpiar();
    }
    // La pantalla de fallos sale también por el serie aunque el depurador
    // remoto lo tuviera (D-035).
    SERIE_RESERVADA.store(false, Ordering::Release);
    // Al puerto serie solo se le marca el límite, sin borrar el historial.
    estado.serie.enviar(b"\r\n");
}

// ---------------------------------------------------------------------------
// Para el depurador del núcleo
// ---------------------------------------------------------------------------

/// Si hay un COM1 activo para leer y escribir bytes crudos. Sin candado.
pub fn serie_presente() -> bool {
    SERIE_PRESENTE.load(Ordering::Acquire)
}

/// Reserva (o devuelve) el puerto serie para el depurador remoto: mientras
/// está reservado la consola no escribe en él.
pub fn reservar_serie(reservada: bool) {
    SERIE_RESERVADA.store(reservada, Ordering::Release);
}

/// Un byte recibido por COM1, si hay uno. Sin candado ni espera.
pub fn serie_recibir() -> Option<u8> {
    if !serie_presente() {
        return None;
    }
    serie::recibir()
}

/// Envía bytes crudos por COM1, sin convertir `\n` y sin candado. Si el
/// puerto se atasca se da por perdido (como en la consola).
pub fn serie_enviar_crudo(bytes: &[u8]) {
    if !serie_presente() {
        return;
    }
    if !serie::enviar_crudo(bytes) {
        SERIE_PRESENTE.store(false, Ordering::Release);
    }
}

/// La consola tomada por el depurador del núcleo durante una parada: escribe
/// en la pantalla (aunque un programa la tuviera) y en el serie si no está
/// reservado. Al soltarla, si un programa tenía la pantalla, se la devuelve.
pub struct ConsolaDepurador {
    guarda: GuardaCandado<'static, Estado>,
    cedida_antes: bool,
}

impl ConsolaDepurador {
    /// Escribe solo en la pantalla.
    pub fn escribir_pantalla(&mut self, texto: &str) {
        if let Some(pantalla) = self.guarda.pantalla.as_mut() {
            let _ = pantalla.write_str(texto);
        }
    }
}

impl fmt::Write for ConsolaDepurador {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        self.guarda.write_str(texto)
    }
}

impl Drop for ConsolaDepurador {
    fn drop(&mut self) {
        if self.cedida_antes {
            self.guarda.cedida = true;
            if let Some(pantalla) = self.guarda.pantalla.as_mut() {
                pantalla.ocultar(true);
            }
        }
    }
}

/// Toma la consola para el depurador, esperando hasta `espera_ns` a que se
/// suelte (medido con el TSC). Devuelve `None` si no se pudo: quien la tiene
/// es esta misma CPU (el punto de parada cayó dentro de la consola) o una CPU
/// que no la suelta; el depurador sigue entonces solo por el serie crudo.
pub fn tomar_para_depurador(espera_ns: u64) -> Option<ConsolaDepurador> {
    let yo = crate::cpu::percpu::id_para_candado();
    let inicio = crate::cpu::registros::leer_tsc();
    let limite = match crate::reloj::frecuencia_tsc() {
        0 => espera_ns.saturating_mul(3),
        _ => crate::reloj::ns_a_tsc(espera_ns),
    };
    loop {
        if let Some(mut guarda) = CONSOLA.try_lock() {
            let cedida_antes = core::mem::replace(&mut guarda.cedida, false);
            adoptar(&mut guarda);
            if cedida_antes && let Some(pantalla) = guarda.pantalla.as_mut() {
                pantalla.ocultar(false);
            }
            return Some(ConsolaDepurador { guarda, cedida_antes });
        }
        if CONSOLA.duena() == Some(yo) || crate::cpu::registros::leer_tsc().wrapping_sub(inicio) > limite {
            return None;
        }
        crate::cpu::registros::pausa();
    }
}
