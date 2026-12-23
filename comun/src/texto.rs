//! Dibujo de texto sobre un framebuffer lineal.
//!
//! Lo usan el cargador, el núcleo y la pantalla de pánico, así que no usa
//! memoria dinámica ni candados: el dueño entrega el búfer de celdas y el
//! framebuffer. La verdad del texto está en las celdas (memoria normal); el
//! framebuffer es solo destino y nunca se lee. Todo el `unsafe` se reduce a
//! escribir píxeles dentro de los límites comprobados del framebuffer.
//!
//! # Caracteres de control y secuencias
//! `\n` baja y vuelve al inicio del renglón, `\r` vuelve al inicio, `\t` llena
//! con espacios hasta la siguiente parada y `\x08` va una columna atrás sin
//! borrar. Secuencias, siempre dentro de la región:
//! - `ESC [ n ; n m`: 0 reiniciar, 1 brillante (los ocho colores normales de
//!   frente se ven con su par brillante), 7 y 27 colores invertidos o no,
//!   30–37 y 90–97 color de frente (normales y brillantes), 40–47 y 100–107
//!   color de fondo, 39 y 49 colores predeterminados;
//! - `ESC [ f ; c H`: va a la fila y columna (desde 1); `ESC [ n A`, `B`, `C` y
//!   `D`: n lugares arriba, abajo, a la derecha y a la izquierda;
//! - `ESC [ J`: borra del cursor al final de la región; `ESC [ 2 J`: borra la
//!   región y va al inicio; `ESC [ K`: borra del cursor al fin del renglón;
//! - `ESC [ ? 25 h` y `ESC [ ? 25 l`: muestra y oculta el cursor (nace oculto).
//!
//! Cualquier otro parámetro o secuencia se ignora entera. Una secuencia puede
//! llegar partida en varias escrituras.

use crate::arranque::{EstadoConsola, FormatoPixel, Pantalla};
use crate::fuente::{self, ALTO, ANCHO};
use core::fmt;

/// Escala máxima admitida (cada píxel del glifo se dibuja de `escala`×`escala`).
pub const ESCALA_MAXIMA: usize = 4;
/// Separación de las paradas del tabulador, en columnas.
pub const TABULADOR: usize = 8;
/// Ancho mínimo en píxeles desde el que el cargador usa escala 2.
const ANCHO_ESCALA_DOBLE: usize = 2560;

/// Escala de la consola del cargador para una pantalla del ancho dado. El
/// núcleo la usa para convertir el `EstadoConsola` que recibe.
pub fn escala_del_cargador(ancho: usize) -> usize {
    if ancho >= ANCHO_ESCALA_DOBLE { 2 } else { 1 }
}

/// Color RGB de 8 bits por canal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    pub const NEGRO: Color = Color(0, 0, 0);
    pub const ROJO: Color = Color(170, 0, 0);
    pub const VERDE: Color = Color(0, 170, 0);
    pub const MARRON: Color = Color(170, 85, 0);
    pub const AZUL: Color = Color(0, 0, 170);
    pub const MAGENTA: Color = Color(170, 0, 170);
    pub const CIAN: Color = Color(0, 170, 170);
    pub const GRIS_CLARO: Color = Color(204, 204, 204);
    pub const GRIS: Color = Color(85, 85, 85);
    pub const ROJO_CLARO: Color = Color(255, 85, 85);
    pub const VERDE_CLARO: Color = Color(85, 255, 85);
    pub const AMARILLO: Color = Color(255, 255, 85);
    pub const AZUL_CLARO: Color = Color(85, 85, 255);
    pub const MAGENTA_CLARO: Color = Color(255, 85, 255);
    pub const CIAN_CLARO: Color = Color(85, 255, 255);
    pub const BLANCO: Color = Color(255, 255, 255);

    /// Paleta de 16 colores en el orden de ANSI: 0–7 normales, 8–15 brillantes.
    pub const PALETA: [Color; 16] = [
        Color::NEGRO,
        Color::ROJO,
        Color::VERDE,
        Color::MARRON,
        Color::AZUL,
        Color::MAGENTA,
        Color::CIAN,
        Color::GRIS_CLARO,
        Color::GRIS,
        Color::ROJO_CLARO,
        Color::VERDE_CLARO,
        Color::AMARILLO,
        Color::AZUL_CLARO,
        Color::MAGENTA_CLARO,
        Color::CIAN_CLARO,
        Color::BLANCO,
    ];

    /// Color de frente predeterminado de la consola.
    pub const TEXTO: Color = Color::GRIS_CLARO;
    /// Color de fondo predeterminado de la consola.
    pub const FONDO: Color = Color::NEGRO;
}

/// Errores al armar un lienzo o una consola.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorTexto {
    /// La dirección del framebuffer es nula o no está alineada a 4 bytes.
    DireccionInvalida,
    /// La pantalla tiene tamaño cero, líneas más cortas que su ancho o máscaras vacías.
    PantallaInvalida,
    /// La escala no está entre 1 y `ESCALA_MAXIMA`.
    EscalaInvalida,
    /// La región pedida no cabe en la pantalla o no tiene filas.
    RegionInvalida,
    /// El búfer de celdas es más chico que el necesario.
    BufferCorto,
}

impl fmt::Display for ErrorTexto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorTexto::DireccionInvalida => "dirección del framebuffer inválida",
            ErrorTexto::PantallaInvalida => "datos de pantalla inválidos",
            ErrorTexto::EscalaInvalida => "escala de texto inválida",
            ErrorTexto::RegionInvalida => "región de la consola fuera de la pantalla",
            ErrorTexto::BufferCorto => "búfer de celdas demasiado corto",
        })
    }
}

/// Framebuffer lineal de 32 bits por píxel con su geometría.
#[derive(Clone, Copy)]
pub struct Lienzo {
    base: *mut u32,
    ancho: usize,
    alto: usize,
    pixeles_por_linea: usize,
    formato: FormatoPixel,
    mascaras: [u32; 4],
}

// SEGURIDAD: un `Lienzo` solo guarda la dirección de un framebuffer, que no
// pertenece a ningún hilo en particular; escribir desde otro hilo solo puede
// mezclar píxeles, nunca romper la memoria.
unsafe impl Send for Lienzo {}

impl Lienzo {
    /// Arma un lienzo sobre el framebuffer descrito por `pantalla`, que está
    /// mapeado en la dirección virtual `direccion`.
    ///
    /// # Seguridad
    /// `direccion` debe apuntar a `pantalla.tamano` bytes mapeados con permiso
    /// de escritura, que sigan válidos mientras exista el lienzo (o una copia).
    pub unsafe fn nuevo(pantalla: &Pantalla, direccion: *mut u8) -> Result<Lienzo, ErrorTexto> {
        if direccion.is_null() || (direccion as usize) % 4 != 0 {
            return Err(ErrorTexto::DireccionInvalida);
        }
        let ancho = pantalla.ancho as usize;
        let alto = pantalla.alto as usize;
        let por_linea = pantalla.pixeles_por_linea as usize;
        if ancho == 0 || alto == 0 || por_linea < ancho {
            return Err(ErrorTexto::PantallaInvalida);
        }
        if pantalla.formato == FormatoPixel::Mascaras
            && (pantalla.mascaras[0] == 0 || pantalla.mascaras[1] == 0 || pantalla.mascaras[2] == 0)
        {
            return Err(ErrorTexto::PantallaInvalida);
        }
        // Cuántas líneas caben en el tamaño dado: la última solo necesita `ancho` píxeles.
        let bytes_ancho = ancho * 4;
        let tamano = usize::try_from(pantalla.tamano).unwrap_or(usize::MAX);
        if tamano < bytes_ancho {
            return Err(ErrorTexto::PantallaInvalida);
        }
        let lineas = (tamano - bytes_ancho) / (por_linea * 4) + 1;
        Ok(Lienzo {
            base: direccion as *mut u32,
            ancho,
            alto: alto.min(lineas),
            pixeles_por_linea: por_linea,
            formato: pantalla.formato,
            mascaras: pantalla.mascaras,
        })
    }

    pub fn ancho(&self) -> usize {
        self.ancho
    }

    pub fn alto(&self) -> usize {
        self.alto
    }

    /// Convierte un color RGB al valor de píxel del formato de la pantalla.
    pub fn convertir(&self, color: Color) -> u32 {
        let Color(r, g, b) = color;
        match self.formato {
            FormatoPixel::RojoVerdeAzul => r as u32 | (g as u32) << 8 | (b as u32) << 16,
            FormatoPixel::AzulVerdeRojo => b as u32 | (g as u32) << 8 | (r as u32) << 16,
            FormatoPixel::Mascaras => {
                componer(r, self.mascaras[0])
                    | componer(g, self.mascaras[1])
                    | componer(b, self.mascaras[2])
            }
        }
    }

    /// Escribe una tira de píxeles en la fila `y` desde la columna `x`,
    /// recortada a los límites de la pantalla.
    fn escribir_tramo(&self, x: usize, y: usize, valores: &[u32]) {
        if x >= self.ancho || y >= self.alto {
            return;
        }
        let cantidad = valores.len().min(self.ancho - x);
        let inicio = y * self.pixeles_por_linea + x;
        for (i, &valor) in valores.iter().take(cantidad).enumerate() {
            // SEGURIDAD: x + i < ancho e y < alto, y `nuevo` comprobó que
            // (alto - 1) * pixeles_por_linea + ancho píxeles caben en el
            // framebuffer, así que `inicio + i` queda dentro de él.
            unsafe { self.base.add(inicio + i).write_volatile(valor) };
        }
    }

    /// Rellena `cantidad` píxeles de la fila `y` desde `x` con un mismo valor.
    fn rellenar_tramo(&self, x: usize, y: usize, cantidad: usize, valor: u32) {
        if x >= self.ancho || y >= self.alto {
            return;
        }
        let cantidad = cantidad.min(self.ancho - x);
        let inicio = y * self.pixeles_por_linea + x;
        for i in 0..cantidad {
            // SEGURIDAD: igual que en `escribir_tramo`: x + i < ancho e y < alto.
            unsafe { self.base.add(inicio + i).write_volatile(valor) };
        }
    }

    /// Rellena un rectángulo de píxeles, recortado a la pantalla.
    pub fn rellenar(&self, x: usize, y: usize, ancho: usize, alto: usize, color: Color) {
        let valor = self.convertir(color);
        for fila in y..y.saturating_add(alto).min(self.alto) {
            self.rellenar_tramo(x, fila, ancho, valor);
        }
    }

    /// Dibuja el glifo de `c` con su esquina superior izquierda en (`x`, `y`),
    /// ampliado `escala` veces.
    pub fn dibujar_glifo(&self, x: usize, y: usize, c: char, escala: usize, frente: Color, fondo: Color) {
        let escala = escala.clamp(1, ESCALA_MAXIMA);
        let valor_frente = self.convertir(frente);
        let valor_fondo = self.convertir(fondo);
        let glifo = fuente::glifo(c);
        let mut fila_pixeles = [0u32; ANCHO * ESCALA_MAXIMA];
        for (gy, &bits) in glifo.iter().enumerate() {
            for gx in 0..ANCHO {
                let valor = if bits & (0x80 >> gx) != 0 { valor_frente } else { valor_fondo };
                for sx in 0..escala {
                    fila_pixeles[gx * escala + sx] = valor;
                }
            }
            for sy in 0..escala {
                self.escribir_tramo(x, y + gy * escala + sy, &fila_pixeles[..ANCHO * escala]);
            }
        }
    }

    /// Vacía los búferes de escritura de la CPU: las escrituras ya son visibles
    /// en la pantalla cuando vuelve.
    pub fn sincronizar(&self) {
        #[cfg(target_arch = "x86_64")]
        // SEGURIDAD: `sfence` no toca memoria ni registros; solo ordena las
        // escrituras pendientes.
        unsafe {
            core::arch::asm!("sfence", options(nostack, preserves_flags));
        };
    }
}

/// Coloca un valor de 8 bits en el campo que describe `mascara`.
fn componer(valor: u8, mascara: u32) -> u32 {
    if mascara == 0 {
        return 0;
    }
    let desplazamiento = mascara.trailing_zeros();
    let bits = (mascara >> desplazamiento).trailing_ones();
    let maximo = (1u64 << bits) - 1;
    let escalado = (valor as u64 * maximo / 255) as u32;
    (escalado << desplazamiento) & mascara
}

/// Una celda de la rejilla de texto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Celda {
    pub caracter: char,
    pub frente: Color,
    pub fondo: Color,
}

impl Celda {
    /// Celda vacía con los colores dados.
    pub const fn vacia(frente: Color, fondo: Color) -> Celda {
        Celda { caracter: ' ', frente, fondo }
    }

    /// Dos celdas se ven igual en pantalla.
    fn igual_a_la_vista(&self, otra: &Celda) -> bool {
        if self.caracter == ' ' && otra.caracter == ' ' {
            self.fondo == otra.fondo
        } else {
            self == otra
        }
    }
}

/// Un texto sin sus secuencias `ESC [ …` ni sus caracteres de control (salvo
/// `\t`), para guardarlo donde nadie las interpreta. De una secuencia partida
/// entre dos textos queda la segunda parte.
#[derive(Clone, Copy)]
pub struct SinSecuencias<'a>(pub &'a str);

impl<'a> SinSecuencias<'a> {
    fn trozos(self) -> impl Iterator<Item = &'a str> {
        self.0
            .split('\x1b')
            .enumerate()
            .map(|(i, trozo)| match trozo.strip_prefix('[') {
                Some(resto) if i > 0 => match resto.find(|c: char| ('\u{40}'..='\u{7e}').contains(&c)) {
                    Some(fin) => &resto[fin + 1..],
                    None => "",
                },
                _ => trozo,
            })
            .flat_map(|trozo| trozo.split(|c: char| c.is_control() && c != '\t'))
            .filter(|trozo| !trozo.is_empty())
    }

    /// Indica si no queda nada que mostrar.
    pub fn esta_vacio(&self) -> bool {
        self.trozos().next().is_none()
    }
}

impl fmt::Display for SinSecuencias<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.trozos().try_for_each(|trozo| f.write_str(trozo))
    }
}

const MAX_PARAMETROS: usize = 8;

#[derive(Clone, Copy)]
enum Analizador {
    Normal,
    Escape,
    Parametros,
}

/// Consola de texto sobre una región de filas del lienzo.
///
/// Las filas y columnas de sus métodos se cuentan desde la esquina superior
/// izquierda de la región; solo `estado()` y `reconstruir()` usan filas de
/// pantalla completa.
pub struct Consola<'a> {
    lienzo: Lienzo,
    celdas: &'a mut [Celda],
    escala: usize,
    columnas: usize,
    fila_inicial: usize,
    filas: usize,
    fila: usize,
    columna: usize,
    /// Primera y última fila de lo escrito desde el último salto de línea.
    renglon: (usize, usize),
    frente: Color,
    fondo: Color,
    frente_predeterminado: Color,
    fondo_predeterminado: Color,
    analizador: Analizador,
    parametros: [u16; MAX_PARAMETROS],
    cantidad_parametros: usize,
    parametro_actual: u16,
    hay_parametro: bool,
    /// La secuencia empezó con `?`.
    privada: bool,
    /// La secuencia tiene algo que no se conoce: se consume sin aplicarla.
    desconocida: bool,
    brillante: bool,
    invertido: bool,
    cursor_visible: bool,
    /// Celda (fila, columna) donde está dibujado el cursor. `dibujar` la pinta
    /// con los colores al revés; las celdas nunca lo guardan.
    cursor: Option<(usize, usize)>,
    /// Mientras sea `true` el texto se guarda en las celdas pero no se dibuja
    /// (la pantalla la tiene otro dueño).
    oculta: bool,
}

impl<'a> Consola<'a> {
    /// Columnas y filas que caben en toda la pantalla con la escala dada.
    pub fn dimensiones(lienzo: &Lienzo, escala: usize) -> (usize, usize) {
        let escala = escala.max(1);
        (lienzo.ancho() / (ANCHO * escala), lienzo.alto() / (ALTO * escala))
    }

    /// Celdas que necesita el búfer para una región de `filas` filas.
    pub fn celdas_necesarias(lienzo: &Lienzo, escala: usize, filas: usize) -> usize {
        Self::dimensiones(lienzo, escala).0 * filas
    }

    /// Arma una consola sobre las `filas` filas desde `fila_inicial` (contadas
    /// en filas de texto de pantalla completa). No dibuja nada: llame a
    /// `limpiar()` para pintar el fondo.
    pub fn nueva(
        lienzo: Lienzo,
        escala: usize,
        celdas: &'a mut [Celda],
        fila_inicial: usize,
        filas: usize,
    ) -> Result<Consola<'a>, ErrorTexto> {
        if escala == 0 || escala > ESCALA_MAXIMA {
            return Err(ErrorTexto::EscalaInvalida);
        }
        let (columnas, filas_pantalla) = Self::dimensiones(&lienzo, escala);
        let fin = fila_inicial.checked_add(filas).ok_or(ErrorTexto::RegionInvalida)?;
        if columnas == 0 || filas == 0 || fin > filas_pantalla {
            return Err(ErrorTexto::RegionInvalida);
        }
        let necesarias = columnas * filas;
        if celdas.len() < necesarias {
            return Err(ErrorTexto::BufferCorto);
        }
        let vacia = Celda::vacia(Color::TEXTO, Color::FONDO);
        for celda in celdas[..necesarias].iter_mut() {
            *celda = vacia;
        }
        Ok(Consola {
            lienzo,
            celdas,
            escala,
            columnas,
            fila_inicial,
            filas,
            fila: 0,
            columna: 0,
            renglon: (0, 0),
            frente: Color::TEXTO,
            fondo: Color::FONDO,
            frente_predeterminado: Color::TEXTO,
            fondo_predeterminado: Color::FONDO,
            analizador: Analizador::Normal,
            parametros: [0; MAX_PARAMETROS],
            cantidad_parametros: 0,
            parametro_actual: 0,
            hay_parametro: false,
            privada: false,
            desconocida: false,
            brillante: false,
            invertido: false,
            cursor_visible: false,
            cursor: None,
            oculta: false,
        })
    }

    /// Arma una consola sobre el mismo framebuffer que otra anterior, conservando
    /// el cursor (`estado`, en filas de pantalla de la escala `escala_anterior`).
    /// La pantalla no se toca, pero las celdas empiezan vacías: lo escrito antes
    /// sigue visible hasta que el texto nuevo, o un desplazamiento, lo cubra.
    pub fn reconstruir(
        lienzo: Lienzo,
        escala: usize,
        celdas: &'a mut [Celda],
        fila_inicial: usize,
        filas: usize,
        estado: EstadoConsola,
        escala_anterior: usize,
    ) -> Result<Consola<'a>, ErrorTexto> {
        let mut consola = Self::nueva(lienzo, escala, celdas, fila_inicial, filas)?;
        let escala_anterior = escala_anterior.clamp(1, ESCALA_MAXIMA);
        let y = (estado.fila as usize).saturating_mul(ALTO * escala_anterior);
        let x = (estado.columna as usize).saturating_mul(ANCHO * escala_anterior);
        let alto_celda = ALTO * escala;
        let ancho_celda = ANCHO * escala;
        let fila_pantalla = y.div_ceil(alto_celda);
        let columna = x.div_ceil(ancho_celda);
        consola.fila = fila_pantalla.saturating_sub(fila_inicial).min(filas - 1);
        consola.columna = columna.min(consola.columnas);
        consola.empezar_renglon();
        Ok(consola)
    }

    pub fn lienzo(&self) -> &Lienzo {
        &self.lienzo
    }

    pub fn columnas(&self) -> usize {
        self.columnas
    }

    pub fn filas(&self) -> usize {
        self.filas
    }

    pub fn escala(&self) -> usize {
        self.escala
    }

    /// Posición del cursor dentro de la región: (fila, columna).
    pub fn posicion(&self) -> (usize, usize) {
        (self.fila, self.columna)
    }

    /// Mueve el cursor dentro de la región (se recorta a sus límites).
    pub fn mover_cursor(&mut self, fila: usize, columna: usize) {
        self.quitar_cursor();
        self.fila = fila.min(self.filas - 1);
        self.columna = columna.min(self.columnas);
        self.empezar_renglon();
        self.poner_cursor();
    }

    fn empezar_renglon(&mut self) {
        self.renglon = (self.fila, self.fila);
    }

    /// Borra de la pantalla el cursor dibujado, si lo hay.
    fn quitar_cursor(&mut self) {
        if let Some((fila, columna)) = self.cursor.take() {
            self.dibujar(fila, columna);
        }
    }

    /// Dibuja el cursor donde se escribirá, si es visible. Con el renglón
    /// lleno se ve sobre la última columna.
    fn poner_cursor(&mut self) {
        if self.cursor_visible {
            let lugar = (self.fila, self.columna.min(self.columnas - 1));
            self.cursor = Some(lugar);
            self.dibujar(lugar.0, lugar.1);
        }
    }

    /// Estado del cursor en filas de pantalla completa, para reconstruir la
    /// consola en otro momento.
    pub fn estado(&self) -> EstadoConsola {
        EstadoConsola {
            fila: (self.fila_inicial + self.fila) as u32,
            columna: self.columna as u32,
        }
    }

    /// Colores con los que se escribe ahora.
    pub fn colores(&self) -> (Color, Color) {
        (self.frente, self.fondo)
    }

    /// Cambia los colores con los que se escribe ahora.
    pub fn establecer_colores(&mut self, frente: Color, fondo: Color) {
        self.frente = frente;
        self.fondo = fondo;
    }

    /// Cambia los colores predeterminados (a los que vuelve `ESC[0m`) y los usa ya.
    pub fn establecer_predeterminados(&mut self, frente: Color, fondo: Color) {
        self.frente_predeterminado = frente;
        self.fondo_predeterminado = fondo;
        self.frente = frente;
        self.fondo = fondo;
    }

    /// Pasa la consola a otro framebuffer (otra resolución, otro formato u otra
    /// dirección) sin perder lo escrito: conserva las últimas filas que caben
    /// hasta la del cursor y las columnas que caben. Si no está oculta, pinta
    /// toda la pantalla nueva con el fondo y redibuja. El búfer de celdas es el
    /// de siempre y tiene que alcanzar para la rejilla nueva.
    pub fn cambiar_lienzo(
        &mut self,
        lienzo: Lienzo,
        escala: usize,
        fila_inicial: usize,
        filas: usize,
    ) -> Result<(), ErrorTexto> {
        if escala == 0 || escala > ESCALA_MAXIMA {
            return Err(ErrorTexto::EscalaInvalida);
        }
        let (columnas, filas_pantalla) = Self::dimensiones(&lienzo, escala);
        let fin = fila_inicial.checked_add(filas).ok_or(ErrorTexto::RegionInvalida)?;
        if columnas == 0 || filas == 0 || fin > filas_pantalla {
            return Err(ErrorTexto::RegionInvalida);
        }
        if self.celdas.len() < columnas * filas {
            return Err(ErrorTexto::BufferCorto);
        }
        let desfase = (self.fila + 1).saturating_sub(filas);
        let quedan = (self.filas - desfase).min(filas);
        let comunes = self.columnas.min(columnas);
        // Primero se juntan las celdas que quedan (de arriba abajo: el destino
        // nunca pasa al origen) y después se abren al ancho nuevo (de abajo
        // arriba: el destino nunca queda antes del origen).
        for fila in 0..quedan {
            for columna in 0..comunes {
                self.celdas[fila * comunes + columna] = self.celdas[(fila + desfase) * self.columnas + columna];
            }
        }
        let vacia = Celda::vacia(self.frente_predeterminado, self.fondo_predeterminado);
        for fila in (0..quedan).rev() {
            for columna in (0..columnas).rev() {
                let celda = if columna < comunes { self.celdas[fila * comunes + columna] } else { vacia };
                self.celdas[fila * columnas + columna] = celda;
            }
        }
        for celda in self.celdas[quedan * columnas..filas * columnas].iter_mut() {
            *celda = vacia;
        }
        self.fila = (self.fila - desfase).min(filas - 1);
        let acomodar = |f: usize| f.saturating_sub(desfase).min(filas - 1);
        self.renglon = (acomodar(self.renglon.0), acomodar(self.renglon.1));
        self.columna = self.columna.min(columnas);
        self.columnas = columnas;
        self.filas = filas;
        self.fila_inicial = fila_inicial;
        self.escala = escala;
        self.lienzo = lienzo;
        self.cursor = self.cursor_visible.then(|| (self.fila, self.columna.min(columnas - 1)));
        if !self.oculta {
            self.redibujar_todo();
        }
        Ok(())
    }

    /// Pinta toda la pantalla (también los márgenes que la rejilla no cubre)
    /// con el fondo predeterminado y redibuja la región. No hace nada si está
    /// oculta.
    pub fn redibujar_todo(&self) {
        if self.oculta {
            return;
        }
        self.lienzo.rellenar(0, 0, self.lienzo.ancho(), self.lienzo.alto(), self.fondo_predeterminado);
        for fila in 0..self.filas {
            for columna in 0..self.columnas {
                self.dibujar(fila, columna);
            }
        }
        self.lienzo.sincronizar();
    }

    fn origen_y(&self) -> usize {
        self.fila_inicial * ALTO * self.escala
    }

    /// Deja de dibujar (`true`) o vuelve a dibujar (`false`). Mientras está
    /// oculta el texto sigue entrando a las celdas; al mostrarla de nuevo se
    /// redibuja la región entera desde ellas.
    pub fn ocultar(&mut self, oculta: bool) {
        let mostrar = self.oculta && !oculta;
        self.oculta = oculta;
        if mostrar {
            for fila in 0..self.filas {
                for columna in 0..self.columnas {
                    self.dibujar(fila, columna);
                }
            }
            self.lienzo.sincronizar();
        }
    }

    /// `true` mientras no dibuja.
    pub fn esta_oculta(&self) -> bool {
        self.oculta
    }

    fn dibujar(&self, fila: usize, columna: usize) {
        if self.oculta {
            return;
        }
        let mut celda = self.celdas[fila * self.columnas + columna];
        if self.cursor == Some((fila, columna)) {
            let Color(r, g, b) = celda.fondo;
            // Con frente y fondo iguales, al revés no se vería.
            let fondo = if celda.frente == celda.fondo { Color(!r, !g, !b) } else { celda.frente };
            (celda.frente, celda.fondo) = (celda.fondo, fondo);
        }
        self.lienzo.dibujar_glifo(
            columna * ANCHO * self.escala,
            self.origen_y() + fila * ALTO * self.escala,
            celda.caracter,
            self.escala,
            celda.frente,
            celda.fondo,
        );
    }

    /// Dibuja `texto` en una fila de la pantalla que está fuera de la región
    /// (por ejemplo, una barra fija arriba), en coordenadas de rejilla de toda
    /// la pantalla y con la escala de esta consola. No guarda celdas: quien
    /// dibuja ahí vuelve a dibujar la fila completa cada vez. Lo que caiga
    /// dentro de la región o fuera de la pantalla se descarta.
    pub fn escribir_fuera(&self, fila_pantalla: usize, columna: usize, texto: &str, frente: Color, fondo: Color) {
        if self.oculta {
            return;
        }
        if fila_pantalla >= self.fila_inicial && fila_pantalla < self.fila_inicial + self.filas {
            return;
        }
        let alto_celda = ALTO * self.escala;
        let y = fila_pantalla * alto_celda;
        if y + alto_celda > self.lienzo.alto() {
            return;
        }
        let mut columna = columna;
        for c in texto.chars() {
            if columna >= self.columnas {
                break;
            }
            let caracter = if c.is_control() { ' ' } else { c };
            self.lienzo
                .dibujar_glifo(columna * ANCHO * self.escala, y, caracter, self.escala, frente, fondo);
            columna += 1;
        }
    }

    /// Borra toda la región con el color de fondo actual y manda el cursor al inicio.
    pub fn limpiar(&mut self) {
        self.cursor = None;
        self.borrar(0, 0, self.filas, 0);
        self.fila = 0;
        self.columna = 0;
        self.empezar_renglon();
        self.poner_cursor();
        self.lienzo.sincronizar();
    }

    /// Borra con el fondo actual desde (`fila`, `columna`) hasta antes de
    /// (`fila_fin`, `columna_fin`), en orden de lectura. Pinta aunque las celdas
    /// ya estuvieran vacías: en la pantalla puede quedar texto que las celdas no
    /// tienen (el del cargador).
    fn borrar(&mut self, fila: usize, columna: usize, fila_fin: usize, columna_fin: usize) {
        let vacia = Celda::vacia(self.frente, self.fondo);
        let (ancho, alto) = (ANCHO * self.escala, ALTO * self.escala);
        for f in fila..self.filas.min(fila_fin + 1) {
            let desde = if f == fila { columna } else { 0 };
            let hasta = if f == fila_fin { columna_fin } else { self.columnas };
            if desde >= hasta {
                continue;
            }
            self.celdas[f * self.columnas + desde..f * self.columnas + hasta].fill(vacia);
            if !self.oculta {
                let y = self.origen_y() + f * alto;
                self.lienzo.rellenar(desde * ancho, y, (hasta - desde) * ancho, alto, self.fondo);
            }
        }
    }

    /// Escribe `texto` en una posición fija de la región sin mover el cursor y
    /// sin interpretar secuencias ni saltos: los caracteres de control se
    /// dibujan como espacio y lo que no cabe en la fila se descarta.
    pub fn escribir_en(&mut self, fila: usize, columna: usize, texto: &str, frente: Color, fondo: Color) {
        if fila >= self.filas {
            return;
        }
        let mut columna = columna;
        for c in texto.chars() {
            if columna >= self.columnas {
                break;
            }
            let caracter = if c.is_control() { ' ' } else { c };
            self.celdas[fila * self.columnas + columna] = Celda { caracter, frente, fondo };
            self.dibujar(fila, columna);
            columna += 1;
        }
        self.lienzo.sincronizar();
    }

    /// Sube la región una fila: mueve las celdas en memoria y redibuja solo las
    /// que cambian a la vista. Nunca lee el framebuffer.
    fn desplazar(&mut self) {
        let columnas = self.columnas;
        let en_blanco = Celda::vacia(self.frente, self.fondo);
        for fila in 0..self.filas {
            for columna in 0..columnas {
                let nueva = if fila + 1 < self.filas {
                    self.celdas[(fila + 1) * columnas + columna]
                } else {
                    en_blanco
                };
                let indice = fila * columnas + columna;
                let cambia = !self.celdas[indice].igual_a_la_vista(&nueva);
                self.celdas[indice] = nueva;
                if cambia {
                    self.dibujar(fila, columna);
                }
            }
        }
    }

    fn nueva_linea(&mut self) {
        self.columna = 0;
        if self.fila + 1 < self.filas {
            self.fila += 1;
        } else {
            self.desplazar();
            self.renglon = (self.renglon.0.saturating_sub(1), self.renglon.1.saturating_sub(1));
        }
    }

    /// Escribe `texto`, que termina en salto de línea, por encima de lo que
    /// alguien tenga a medio escribir (una pregunta, una orden): eso y el cursor
    /// quedan como estaban. Sin nada a medias, escribe como siempre.
    pub fn intercalar(&mut self, texto: &str) {
        if self.columna == 0 && self.renglon.0 == self.renglon.1 {
            let _ = fmt::Write::write_str(self, texto);
            return;
        }
        self.quitar_cursor();
        let hacen_falta: usize = texto.lines().map(|l| l.chars().count().div_ceil(self.columnas).max(1)).sum();
        let abajo = self.filas - 1 - self.renglon.1;
        self.bajar_renglon(hacen_falta.saturating_sub(self.renglon.0).min(abajo));
        if self.renglon.0 == 0 {
            // Lo que está a medias llena la pantalla: no hay dónde ponerlo aparte.
            self.poner_cursor();
            let _ = fmt::Write::write_str(self, texto);
            return;
        }
        let (fila, columna, renglon, filas) = (self.fila, self.columna, self.renglon, self.filas);
        let colores = (self.frente, self.fondo, self.brillante, self.invertido, self.cursor_visible);
        let lectura = (self.parametros, self.cantidad_parametros, self.parametro_actual, self.hay_parametro, self.privada, self.desconocida);
        let analizador = core::mem::replace(&mut self.analizador, Analizador::Normal);
        self.aplicar_color(0);
        // Por un momento la consola es solo lo de arriba: ahí se desplaza el
        // texto, y ninguna secuencia toca lo que está a medias.
        self.filas = renglon.0;
        self.fila = renglon.0 - 1;
        let (cuerpo, cola) = texto.rsplit_once('\n').unwrap_or((texto, ""));
        for c in core::iter::once('\n').chain(cuerpo.chars()).chain(cola.chars()) {
            self.procesar(c);
        }
        self.filas = filas;
        (self.fila, self.columna, self.renglon) = (fila, columna, renglon);
        (self.frente, self.fondo, self.brillante, self.invertido, self.cursor_visible) = colores;
        (self.parametros, self.cantidad_parametros, self.parametro_actual, self.hay_parametro, self.privada, self.desconocida) = lectura;
        self.analizador = analizador;
        self.poner_cursor();
        self.lienzo.sincronizar();
    }

    /// Baja `cuantas` filas lo que está a medias, con lo que tenga debajo.
    fn bajar_renglon(&mut self, cuantas: usize) {
        if cuantas == 0 {
            return;
        }
        let desde = self.renglon.0;
        let vacia = Celda::vacia(self.frente_predeterminado, self.fondo_predeterminado);
        for fila in (desde..self.filas).rev() {
            for columna in 0..self.columnas {
                let nueva = if fila >= desde + cuantas { self.celdas[(fila - cuantas) * self.columnas + columna] } else { vacia };
                self.celdas[fila * self.columnas + columna] = nueva;
                self.dibujar(fila, columna);
            }
        }
        self.fila += cuantas;
        self.renglon = (desde + cuantas, self.renglon.1 + cuantas);
    }

    fn poner(&mut self, caracter: char) {
        if self.columna >= self.columnas {
            self.nueva_linea();
        }
        let (frente, fondo) = self.colores_a_la_vista();
        self.celdas[self.fila * self.columnas + self.columna] = Celda { caracter, frente, fondo };
        self.dibujar(self.fila, self.columna);
        self.columna += 1;
        self.renglon.1 = self.renglon.1.max(self.fila);
    }

    /// Los colores elegidos con `brillante` e `invertido` ya aplicados.
    fn colores_a_la_vista(&self) -> (Color, Color) {
        let mut frente = self.frente;
        if self.brillante && let Some(i) = Color::PALETA[..8].iter().position(|c| *c == frente) {
            frente = Color::PALETA[i + 8];
        }
        if self.invertido { (self.fondo, frente) } else { (frente, self.fondo) }
    }

    fn aplicar_color(&mut self, parametro: u16) {
        match parametro {
            1 => self.brillante = true,
            7 => self.invertido = true,
            27 => self.invertido = false,
            0 => {
                self.brillante = false;
                self.invertido = false;
                self.frente = self.frente_predeterminado;
                self.fondo = self.fondo_predeterminado;
            }
            30..=37 => self.frente = Color::PALETA[(parametro - 30) as usize],
            39 => self.frente = self.frente_predeterminado,
            40..=47 => self.fondo = Color::PALETA[(parametro - 40) as usize],
            49 => self.fondo = self.fondo_predeterminado,
            90..=97 => self.frente = Color::PALETA[(parametro - 90) as usize + 8],
            100..=107 => self.fondo = Color::PALETA[(parametro - 100) as usize + 8],
            _ => {}
        }
    }

    fn guardar_parametro(&mut self) {
        if self.cantidad_parametros < MAX_PARAMETROS {
            self.parametros[self.cantidad_parametros] = self.parametro_actual;
            self.cantidad_parametros += 1;
        }
        self.parametro_actual = 0;
        self.hay_parametro = false;
    }

    /// Aplica la secuencia que termina en `letra`, con sus parámetros ya guardados.
    fn aplicar_secuencia(&mut self, letra: char) {
        let parametros = self.parametros;
        let dados = &parametros[..self.cantidad_parametros];
        let primero = dados.first().copied().unwrap_or(0);
        if self.privada {
            if primero == 25 && matches!(letra, 'h' | 'l') {
                // Se dibuja (o no) al terminar la escritura.
                self.cursor_visible = letra == 'h';
            }
            return;
        }
        let cantidad = usize::from(primero.max(1));
        let ultima = self.columnas - 1;
        match letra {
            'm' if dados.is_empty() => self.aplicar_color(0),
            'm' => dados.iter().for_each(|&p| self.aplicar_color(p)),
            'H' => {
                let columna = usize::from(dados.get(1).copied().unwrap_or(0).max(1));
                self.fila = (cantidad - 1).min(self.filas - 1);
                self.columna = (columna - 1).min(ultima);
                self.empezar_renglon();
            }
            // Dentro de lo que está a medias, sigue siendo el mismo renglón.
            'A' => {
                self.fila = self.fila.saturating_sub(cantidad);
                if self.fila < self.renglon.0 {
                    self.empezar_renglon();
                }
            }
            'B' => {
                self.fila = (self.fila + cantidad).min(self.filas - 1);
                if self.fila > self.renglon.1 {
                    self.empezar_renglon();
                }
            }
            'C' => self.columna = (self.columna + cantidad).min(ultima),
            'D' => self.columna = self.columna.saturating_sub(cantidad),
            'J' if primero == 0 => self.borrar(self.fila, self.columna, self.filas, 0),
            'J' if primero == 2 => {
                self.borrar(0, 0, self.filas, 0);
                self.fila = 0;
                self.columna = 0;
                self.empezar_renglon();
            }
            'K' if primero == 0 => self.borrar(self.fila, self.columna, self.fila, self.columnas),
            _ => {}
        }
    }

    fn procesar(&mut self, c: char) {
        match self.analizador {
            Analizador::Normal => match c {
                '\x1b' => self.analizador = Analizador::Escape,
                '\n' => {
                    self.nueva_linea();
                    self.empezar_renglon();
                }
                '\r' => self.columna = 0,
                '\t' => {
                    let siguiente = (self.columna / TABULADOR + 1) * TABULADOR;
                    while self.columna < siguiente.min(self.columnas) {
                        self.poner(' ');
                    }
                }
                '\x08' => self.columna = self.columna.saturating_sub(1),
                c if c.is_control() => {}
                c => self.poner(c),
            },
            Analizador::Escape => {
                if c == '[' {
                    self.analizador = Analizador::Parametros;
                    self.cantidad_parametros = 0;
                    self.parametro_actual = 0;
                    self.hay_parametro = false;
                    self.privada = false;
                    self.desconocida = false;
                } else {
                    self.analizador = Analizador::Normal;
                    self.procesar(c);
                }
            }
            Analizador::Parametros => match c {
                '0'..='9' => {
                    let digito = c as u16 - '0' as u16;
                    self.parametro_actual = self.parametro_actual.saturating_mul(10).saturating_add(digito);
                    self.hay_parametro = true;
                }
                ';' => self.guardar_parametro(),
                '?' if !self.hay_parametro && self.cantidad_parametros == 0 && !self.privada => self.privada = true,
                '\u{20}'..='\u{3f}' => self.desconocida = true,
                '\u{40}'..='\u{7e}' => {
                    if self.hay_parametro {
                        self.guardar_parametro();
                    }
                    self.analizador = Analizador::Normal;
                    if !self.desconocida {
                        self.aplicar_secuencia(c);
                    }
                }
                // Quedó cortada: lo que sigue es texto, u otra secuencia.
                _ => {
                    self.analizador = Analizador::Normal;
                    self.procesar(c);
                }
            },
        }
    }
}

impl fmt::Write for Consola<'_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        self.quitar_cursor();
        for c in texto.chars() {
            self.procesar(c);
        }
        self.poner_cursor();
        self.lienzo.sincronizar();
        Ok(())
    }
}
