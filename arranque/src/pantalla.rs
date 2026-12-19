//! Pantalla del cargador: elección del modo gráfico, consola de texto y mensajes.
//!
//! La consola es `comun::texto::Consola` sobre el framebuffer de GOP, la misma
//! pieza que usan el núcleo y el pánico. Hasta que existe, y si no hay modo
//! gráfico utilizable, los mensajes salen por la salida de texto del firmware.
//! El cargador corre en un solo hilo: el estado de la pantalla es global.

use crate::cpu;
use crate::fallo::{Causa, Fallo};
use crate::uefi::*;
use comun::arranque::{EstadoConsola, FormatoPixel, Pantalla};
use comun::texto::{escala_del_cargador, Celda, Color, Consola, Lienzo};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::ptr::null_mut;

/// Cajón de estado global de un cargador de un solo hilo.
struct Global<T>(UnsafeCell<T>);

// SEGURIDAD: el cargador no crea más hilos ni atiende interrupciones que
// toquen este estado; solo se usa desde el hilo del firmware.
unsafe impl<T> Sync for Global<T> {}

struct EstadoPantalla {
    consola: Option<Consola<'static>>,
    pantalla: Option<Pantalla>,
    escala: usize,
    /// Tabla del sistema para escribir por la salida de texto del firmware
    /// mientras no hay consola; nula tras salir de los servicios de arranque.
    sistema: *mut TablaSistema,
}

static ESTADO: Global<EstadoPantalla> =
    Global(UnsafeCell::new(EstadoPantalla { consola: None, pantalla: None, escala: 1, sistema: null_mut() }));

fn estado() -> &'static mut EstadoPantalla {
    // SEGURIDAD: un solo hilo (ver `Global`) y ninguna función de este módulo
    // conserva la referencia mientras llama a otra que la vuelva a pedir: las
    // rutinas de impresión no pueden entrar en pánico por sí mismas.
    unsafe { &mut *ESTADO.0.get() }
}

/// Registra la tabla del sistema para poder escribir antes de tener consola.
pub fn registrar_sistema(sistema: *mut TablaSistema) {
    estado().sistema = sistema;
}

/// Tras salir de los servicios de arranque la salida del firmware ya no existe.
pub fn firmware_terminado() {
    estado().sistema = null_mut();
}

/// Datos de la pantalla elegida, si ya hay consola.
pub fn datos_pantalla() -> Option<Pantalla> {
    estado().pantalla
}

/// Estado actual del cursor de la consola.
pub fn estado_consola() -> EstadoConsola {
    match estado().consola.as_ref() {
        Some(consola) => consola.estado(),
        None => EstadoConsola::default(),
    }
}

/// Escala con la que dibuja la consola del cargador.
pub fn escala() -> usize {
    estado().escala
}

// ---------------------------------------------------------------------------
// Impresión
// ---------------------------------------------------------------------------

/// Escribe con formato en la consola (o, sin ella, por el firmware).
pub fn imprimir(argumentos: fmt::Arguments<'_>) {
    let e = estado();
    match e.consola.as_mut() {
        Some(consola) => {
            let _ = consola.write_fmt(argumentos);
        }
        None => {
            if !e.sistema.is_null() {
                let mut salida = SalidaFirmware::nueva(e.sistema);
                let _ = salida.write_fmt(argumentos);
                salida.vaciar();
            }
        }
    }
}

/// Escritor sobre la salida de texto del firmware: convierte a UTF-16, cambia
/// `\n` por `\r\n` y descarta las secuencias de color.
struct SalidaFirmware {
    sistema: *mut TablaSistema,
    buffer: [u16; 128],
    usado: usize,
    en_secuencia: bool,
}

impl SalidaFirmware {
    fn nueva(sistema: *mut TablaSistema) -> SalidaFirmware {
        SalidaFirmware { sistema, buffer: [0; 128], usado: 0, en_secuencia: false }
    }

    fn poner(&mut self, unidad: u16) {
        if self.usado + 2 >= self.buffer.len() {
            self.vaciar();
        }
        self.buffer[self.usado] = unidad;
        self.usado += 1;
    }

    fn vaciar(&mut self) {
        if self.usado == 0 {
            return;
        }
        self.buffer[self.usado] = 0;
        self.usado = 0;
        // SEGURIDAD: `sistema` lo entregó el firmware y sigue vigente mientras no
        // se llame a `firmware_terminado`; `buffer` termina en 0.
        unsafe {
            let tabla = &*self.sistema;
            if !tabla.salida.is_null() {
                let _ = ((*tabla.salida).escribir)(tabla.salida, self.buffer.as_ptr());
            }
        }
    }
}

impl Write for SalidaFirmware {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        for c in texto.chars() {
            if self.en_secuencia {
                if c.is_ascii_alphabetic() {
                    self.en_secuencia = false;
                }
                continue;
            }
            match c {
                '\x1b' => self.en_secuencia = true,
                '\n' => {
                    self.poner('\r' as u16);
                    self.poner('\n' as u16);
                }
                c if (c as u32) < 0x10000 => self.poner(c as u16),
                _ => self.poner('?' as u16),
            }
        }
        Ok(())
    }
}

macro_rules! imprimir {
    ($($argumentos:tt)*) => {
        $crate::pantalla::imprimir(format_args!($($argumentos)*))
    };
}

macro_rules! imprimirln {
    () => {
        $crate::pantalla::imprimir(format_args!("\n"))
    };
    ($($argumentos:tt)*) => {
        $crate::pantalla::imprimir(format_args!("{}\n", format_args!($($argumentos)*)))
    };
}

/// Anuncia un paso que empieza; su resultado se escribe en la misma línea con
/// `hecho!` o `aviso!`, o el paso termina en `mostrar_fallo`.
macro_rules! paso {
    ($($argumentos:tt)*) => {{
        imprimir!("\x1b[96m*\x1b[0m ");
        imprimir!($($argumentos)*);
        imprimir!(" ... ");
    }};
}

macro_rules! hecho {
    () => {
        imprimirln!("\x1b[92mhecho\x1b[0m")
    };
    ($($argumentos:tt)*) => {
        imprimirln!("\x1b[92mhecho\x1b[0m ({})", format_args!($($argumentos)*))
    };
}

macro_rules! aviso {
    ($($argumentos:tt)*) => {
        imprimirln!("\x1b[93maviso\x1b[0m: {}", format_args!($($argumentos)*))
    };
}

/// Muestra un fallo completo en rojo y detiene la máquina sin reiniciar (D-035).
pub fn mostrar_fallo(fallo: &Fallo) -> ! {
    imprimirln!();
    imprimirln!("\x1b[91m=== EL CARGADOR FALLÓ ===\x1b[0m");
    imprimirln!("\x1b[91mPaso:  {}\x1b[0m", fallo.paso);
    imprimirln!("\x1b[91mCausa: {}\x1b[0m", fallo.causa);
    imprimirln!("\x1b[91mEl cargador se detiene aquí. No se reinicia.\x1b[0m");
    cpu::detener()
}

// ---------------------------------------------------------------------------
// Modo gráfico
// ---------------------------------------------------------------------------

/// Modo gráfico candidato.
#[derive(Clone, Copy)]
struct Candidato {
    indice: u32,
    es_1080: bool,
    area: u64,
}

impl Candidato {
    fn mejor_que(&self, otro: &Candidato) -> bool {
        (self.es_1080, self.area) > (otro.es_1080, otro.area)
    }
}

fn formato_utilizable(formato: u32) -> bool {
    formato <= 2
}

/// Elige el modo de 1920×1080 si existe; si no, el de mayor resolución con
/// framebuffer lineal; si no se puede cambiar, deja el actual. Arma la consola.
pub fn iniciar(firmware: &Firmware) -> Result<(), Fallo> {
    const PASO: &str = "Pantalla";
    let gop = firmware
        .localizar_protocolo(&GUID_GRAFICOS)
        .map_err(|e| Fallo::nuevo(PASO, Causa::UefiEn("protocolo de gráficos (GOP) no disponible", e)))?
        as *mut ProtocoloGrafico;

    // SEGURIDAD: `gop` es la interfaz que entregó el firmware y vale mientras
    // duran los servicios de arranque.
    let (maximo, actual) = unsafe {
        let modo = &*(*gop).modo;
        (modo.maximo_modo, modo.modo)
    };

    let mut mejor: Option<Candidato> = None;
    for indice in 0..maximo {
        let mut tamano = 0usize;
        let mut info: *mut InfoModoGrafico = null_mut();
        // SEGURIDAD: llamada al protocolo con punteros locales válidos.
        let e = unsafe { ((*gop).consultar_modo)(gop, indice, &mut tamano, &mut info) };
        if e != EXITO || info.is_null() {
            continue;
        }
        // SEGURIDAD: el firmware entregó `info` válido; se copia y se libera.
        let (horizontal, vertical, formato, por_linea) = unsafe {
            let i = &*info;
            let datos = (i.horizontal, i.vertical, i.formato, i.pixeles_por_linea);
            firmware.liberar_pool(info as *mut _);
            datos
        };
        if !formato_utilizable(formato) || horizontal == 0 || vertical == 0 || por_linea < horizontal {
            continue;
        }
        let candidato = Candidato {
            indice,
            es_1080: horizontal == 1920 && vertical == 1080,
            area: horizontal as u64 * vertical as u64,
        };
        if mejor.as_ref().map_or(true, |m| candidato.mejor_que(m)) {
            mejor = Some(candidato);
        }
    }

    let mut cambio_fallido = None;
    if let Some(candidato) = mejor {
        if candidato.indice != actual {
            // SEGURIDAD: `candidato.indice` es un modo que `consultar_modo` aceptó.
            let e = unsafe { ((*gop).fijar_modo)(gop, candidato.indice) };
            if e != EXITO {
                cambio_fallido = Some(e);
            }
        }
    }

    // Se relee el modo vigente: `fijar_modo` cambia la base y los datos.
    // SEGURIDAD: `modo` e `info` los mantiene el firmware vivos mientras duran
    // los servicios de arranque.
    let (base, tamano_fb, formato, horizontal, vertical, por_linea, mascaras) = unsafe {
        let modo = &*(*gop).modo;
        if modo.info.is_null() {
            return Err(Fallo::mensaje(PASO, "el firmware no entregó datos del modo gráfico"));
        }
        let info = &*modo.info;
        (modo.base, modo.tamano, info.formato, info.horizontal, info.vertical, info.pixeles_por_linea, info.mascaras)
    };
    if !formato_utilizable(formato) || base == 0 || horizontal == 0 || vertical == 0 || por_linea < horizontal {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("el modo vigente no tiene framebuffer lineal (formato de píxel)", formato as u64),
        ));
    }

    let (formato_pixel, mascaras) = match formato {
        0 => (FormatoPixel::RojoVerdeAzul, [0x0000_00ff, 0x0000_ff00, 0x00ff_0000, 0xff00_0000]),
        1 => (FormatoPixel::AzulVerdeRojo, [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000]),
        _ => (FormatoPixel::Mascaras, mascaras),
    };
    let pantalla = Pantalla {
        fisica: base,
        tamano: tamano_fb as u64,
        ancho: horizontal,
        alto: vertical,
        pixeles_por_linea: por_linea,
        formato: formato_pixel,
        mascaras,
    };

    // SEGURIDAD: el firmware deja el framebuffer mapeado en identidad (dirección
    // física = virtual) y con permiso de escritura mientras duran los servicios.
    let lienzo = unsafe { Lienzo::nuevo(&pantalla, base as *mut u8) }
        .map_err(|e| Fallo::nuevo(PASO, Causa::Mensaje(texto_de_error(e))))?;
    let escala = escala_del_cargador(lienzo.ancho());
    let (columnas, filas) = Consola::dimensiones(&lienzo, escala);
    if columnas == 0 || filas == 0 {
        return Err(Fallo::mensaje(PASO, "la pantalla es demasiado chica para una celda de texto"));
    }
    let necesarias = columnas * filas;
    let bytes = necesarias * core::mem::size_of::<Celda>();
    let paginas = bytes.div_ceil(PAGINA as usize);
    let memoria = firmware
        .reservar_paginas(RESERVA_CUALQUIERA, MEM_CARGADOR_DATOS, paginas, 0)
        .map_err(|e| Fallo::nuevo(PASO, Causa::UefiEn("búfer de celdas de la consola", e)))?;
    // SEGURIDAD: `memoria` son `paginas` páginas propias, alineadas a 4096 (más
    // que el alineamiento de `Celda`), mapeadas en identidad. Se inicializan
    // todas las celdas antes de crear la rebanada y nadie más las toca.
    let celdas: &'static mut [Celda] = unsafe {
        let puntero = memoria as *mut Celda;
        for i in 0..necesarias {
            puntero.add(i).write(Celda::vacia(Color::TEXTO, Color::FONDO));
        }
        core::slice::from_raw_parts_mut(puntero, necesarias)
    };
    let mut consola = Consola::nueva(lienzo, escala, celdas, 0, filas)
        .map_err(|e| Fallo::nuevo(PASO, Causa::Mensaje(texto_de_error(e))))?;
    consola.limpiar();

    let e = estado();
    e.consola = Some(consola);
    e.pantalla = Some(pantalla);
    e.escala = escala;

    imprimirln!("\x1b[97mNuvarok — cargador\x1b[0m");
    imprimirln!();
    paso!("Pantalla");
    hecho!(
        "{}x{} píxeles, {} por línea, formato {}, escala {}, framebuffer en {:#x}",
        horizontal,
        vertical,
        por_linea,
        match formato_pixel {
            FormatoPixel::RojoVerdeAzul => "RGB",
            FormatoPixel::AzulVerdeRojo => "BGR",
            FormatoPixel::Mascaras => "máscaras",
        },
        escala,
        base
    );
    if let Some(e) = cambio_fallido {
        aviso!("no se pudo cambiar el modo gráfico ({}); se sigue con el actual", nombre_estado(e));
    }
    Ok(())
}

fn texto_de_error(error: comun::texto::ErrorTexto) -> &'static str {
    use comun::texto::ErrorTexto::*;
    match error {
        DireccionInvalida => "dirección del framebuffer inválida",
        PantallaInvalida => "datos de pantalla inválidos",
        EscalaInvalida => "escala de texto inválida",
        RegionInvalida => "región de la consola fuera de la pantalla",
        BufferCorto => "búfer de celdas demasiado corto",
    }
}
