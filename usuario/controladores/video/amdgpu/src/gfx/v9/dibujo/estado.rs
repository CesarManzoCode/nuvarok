//! Estado de la tubería gráfica de GFX9; el de RDNA está en `rdna::estado` y se
//! llega a él por aquí. Cada lista de órdenes lo pone entero:
//! ninguna depende de lo que dejó la anterior ni del estado de limpieza que el
//! manejador haya cargado al arrancar el motor.

use super::pm4::{self, Ordenes, alta, baja};
use super::rdna::{self, Rdna};
use super::recursos::Zona;
use super::registros::*;
use crate::interfaz::{FormatoPixel, Superficie};

/// Vaciado e invalidación de las cachés de los sombreadores y de la L2 antes de
/// empezar: lo que el procesador escribió se lee nuevo.
const TOMAR_TODO: u32 = 1 << 18 | 1 << 22 | 1 << 23 | 1 << 27 | 1 << 29;

fn tomar_memoria(o: &mut Ordenes, computo: bool) {
    let cuerpo = [TOMAR_TODO, 0xFFFF_FFFF, 0xFF_FFFF, 0, 0, 10];
    if computo {
        o.paquete_computo(pm4::TOMAR_MEMORIA, &cuerpo);
    } else {
        o.paquete(pm4::TOMAR_MEMORIA, &cuerpo);
    }
}

/// Todas las ondas que caben, para una etapa.
pub const TODAS_LAS_ONDAS: u32 = 0x3F << 16;
/// Todas las unidades de cómputo y todas las ondas para una etapa.
const TODAS_LAS_UNIDADES: u32 = 0xFFFF | TODAS_LAS_ONDAS;

/// Lo que el estado depende de cuánto trae el chip.
#[derive(Clone, Copy, Debug)]
pub struct Forma {
    /// Motores de sombreado.
    pub motores: u32,
    /// Tuberías de la memoria de video.
    pub tuberias: u32,
    /// En RDNA, su tubería; lo demás de aquí es de GFX9.
    pub rdna: Option<Rdna>,
}

impl Default for Forma {
    /// Renoir y Cezanne.
    fn default() -> Forma {
        Forma { motores: 1, tuberias: 4, rdna: None }
    }
}

/// Registros de mezcla, profundidad y caras de un dibujo.
pub struct SalidaColor {
    pub mezcla: u32,
    pub mascara: u32,
    pub control_color: u32,
    pub profundidad: u32,
    pub control_sombreador: u32,
    pub caras: u32,
}

/// Estado limpio de gráficos y de cómputo en el anillo de gráficos. `anillos` es
/// la memoria de `Rdna::largo_anillos`, donde los lleva.
pub fn limpiar_graficos(o: &mut Ordenes, forma: Forma, anillos: u64) {
    if let Some(r) = &forma.rdna {
        return rdna::estado::limpiar_graficos(o, r, anillos);
    }
    // Sin cargar ni guardar registros en memoria de sombra.
    o.paquete(pm4::CONTROL_CONTEXTO, &[1 << 31, 1 << 31]);
    tomar_memoria(o, false);
    for (primero, cuenta) in TRAMOS_CONTEXTO {
        o.contexto_con(primero, ValoresLimpios { registro: primero, fin: primero + cuenta });
    }

    o.contexto(DB_ANULACION, &[2 | 2 << 2 | 2 << 4]);
    o.contexto(DB_CONTROL_DFSM, &[2]);
    o.contexto(CB_CONTROL_DCC, &[1 << 1 | 4 << 2]);
    o.contexto(SPI_INTERPOLACION, &[1]);
    // Posición de píxel en la muestra; cara frontal en todos los bits.
    o.contexto(SPI_BARICENTRICAS, &[2 << 16 | 1 << 24]);
    // Recorte con profundidad de 0 a w y atributos lineales.
    o.contexto(CL_RECORTE, &[1 << 19 | 1 << 24]);
    // Escala y desplazamiento en los tres ejes; el vértice trae w.
    o.contexto(CL_TRANSFORMACION, &[0x3F | 1 << 10]);
    // Triángulos vacíos de píxeles fuera: el borde derecho y el de abajo no entran.
    o.contexto(SU_FILTRO_PRIMITIVAS, &[3 << 30, 1]);
    // Ventana con recorte propio, y los RB alternados por casilla. El segundo
    // es el recorrido de casillas para cuatro tuberías o más; con dos, la
    // cerca es menor.
    let casillas = if forma.tuberias == 2 { 0x0602_01A8 } else { 0x0602_01B8 };
    o.contexto(SC_MODO0, &[1 << 1 | 1 << 5, casillas]);
    o.contexto(VGT_REPETIDAS0, &[1]);
    o.contexto(VGT_ELEMENTO_ANILLO, &[1]);
    // Solo vértices y píxeles, con dos grupos de primitivas por onda.
    o.contexto(VGT_ETAPAS, &[2 << 15]);
    o.contexto(SC_CONSERVADOR, &[1 << 20]);

    o.usuario(VGT_INDICE_MAXIMO, &[u32::MAX, 0, 0, 0]);
    o.usuario(VGT_REPETICIONES, &[1]);
    o.usuario(VGT_BASE_REPETICION, &[0]);
    o.usuario(SU_PUNTEADO, &[0, 0]);
    o.usuario_indice(VGT_PRIMITIVA, 1, LISTA_TRIANGULOS);
    o.usuario_indice(VGT_TIPO_INDICE, 2, 0);
    // Grupos de 128 primitivas; cambio al fin del paquete. Con cuatro motores
    // de sombreado se reparte sin ese cambio y se corta al fin de la repetición.
    let cambio = if forma.motores > 2 { 1 << 19 } else { 1 << 20 };
    o.usuario_indice(IA_GRUPOS, 4, 127 | cambio | 1 << 21 | 1 << 22);

    const CEROS: [u32; DATOS_POR_ETAPA as usize] = [0; DATOS_POR_ETAPA as usize];
    o.sombreado(PIXELES_RECURSOS3, &[TODAS_LAS_UNIDADES]);
    o.sombreado(PIXELES_DATOS, &CEROS);
    // La segunda palabra es la reserva tardía de vértices, apagada.
    o.sombreado(VERTICES_RECURSOS3, &[TODAS_LAS_UNIDADES, 0]);
    o.sombreado(VERTICES_DATOS, &CEROS);
    registros_computo(o);
}

pub const LISTA_TRIANGULOS: u32 = 4;

struct ValoresLimpios {
    registro: u32,
    fin: u32,
}

impl Iterator for ValoresLimpios {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        if self.registro == self.fin {
            return None;
        }
        self.registro += 1;
        Some(limpio(self.registro - 1))
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = (self.fin - self.registro) as usize;
        (n, Some(n))
    }
}

impl ExactSizeIterator for ValoresLimpios {}

fn registros_computo(o: &mut Ordenes) {
    o.sombreado(COMPUTO_INICIO, &[0, 0, 0]);
    // Límites, unidades de los motores 0 y 1, memoria privada, unidades 2 y 3.
    o.sombreado(COMPUTO_LIMITES, &[0, u32::MAX, u32::MAX, 0, u32::MAX, u32::MAX]);
    o.sombreado(COMPUTO_DATOS, &[0; COMPUTO_DATOS_CUENTA as usize]);
}

/// Estado limpio en un anillo de cómputo.
pub fn limpiar_computo(o: &mut Ordenes, forma: Forma) {
    if let Some(r) = &forma.rdna {
        return rdna::estado::limpiar_computo(o, r);
    }
    tomar_memoria(o, true);
    registros_computo(o);
}

/// Lo último de una lista de gráficos: las etapas terminan y los búferes de
/// color y profundidad bajan a la L2. La valla del anillo hace el resto.
pub fn cerrar_graficos(o: &mut Ordenes, forma: Forma) {
    if forma.rdna.is_some() {
        return rdna::estado::cerrar_graficos(o);
    }
    o.paquete(pm4::EVENTO, &[pm4::EVENTO_FIN_COMPUTO | pm4::INDICE_ESPERA]);
    o.paquete(pm4::EVENTO, &[pm4::EVENTO_FIN_PIXELES | pm4::INDICE_ESPERA]);
    o.paquete(pm4::EVENTO, &[pm4::EVENTO_VACIAR_COLOR_Z]);
    o.rellenar();
}

pub fn cerrar_computo(o: &mut Ordenes) {
    o.paquete_computo(pm4::EVENTO, &[pm4::EVENTO_FIN_COMPUTO | pm4::INDICE_ESPERA]);
    o.rellenar();
}

/// Superficie de color 0, lineal.
pub fn destino(o: &mut Ordenes, forma: Forma, s: &Superficie) {
    if let Some(r) = &forma.rdna {
        return rdna::estado::destino(o, r, s);
    }
    const DATOS_8888: u32 = 10;
    const DATOS_2_10_10_10: u32 = 9;
    let (datos, sin_alfa) = match s.formato {
        FormatoPixel::Xrgb8888 => (DATOS_8888, 1),
        FormatoPixel::Argb8888 => (DATOS_8888, 0),
        FormatoPixel::Xrgb2101010 => (DATOS_2_10_10_10, 1),
    };
    const AZUL_ABAJO: u32 = 1 << 11;
    const LIMITAR_MEZCLA: u32 = 1 << 15;
    const FLOTANTE_SIMPLE: u32 = 1 << 17;
    const DOS_DIMENSIONES: u32 = 1 << 28;
    const METADATOS_ALINEADOS: u32 = 3 << 30;
    let (lo, hi) = (baja(s.direccion >> 8), alta(s.direccion >> 8) & 0xFF);
    o.contexto(
        CB_COLOR0,
        &[
            lo,
            hi,
            (s.alto - 1) | (s.ancho - 1) << 14,
            0,
            datos << 2 | AZUL_ABAJO | LIMITAR_MEZCLA | FLOTANTE_SIMPLE,
            sin_alfa << 17 | DOS_DIMENSIONES | METADATOS_ALINEADOS,
            0,
            // CMASK y FMASK sin uso: apuntan a la propia superficie.
            lo,
            hi,
            lo,
            hi,
            0,
            0,
            0,
            0,
        ],
    );
    o.contexto(CB_PASO0, &[s.paso / 4 - 1]);
    let esquina = s.ancho | s.alto << 16;
    o.contexto(SC_VENTANA_FIN, &[esquina]);
}

/// Lado de una casilla de 64 KiB con 4 bytes por píxel.
pub const CASILLA: u32 = 128;
/// Bytes de una casilla, que es también la alineación de la profundidad.
pub const LARGO_CASILLA: u64 = 65536;

/// Superficie de profundidad de 32 bits en coma flotante, en casillas de 64 KiB
/// de orden Z (el motor no acepta profundidad lineal), sin datos comprimidos.
pub fn profundidad(o: &mut Ordenes, forma: Forma, zona: Zona, ancho: u32, alto: u32) {
    if let Some(r) = &forma.rdna {
        return rdna::estado::profundidad(o, r, zona, ancho, alto);
    }
    const Z32_FLOTANTE: u32 = 3;
    const CASILLAS_64K_Z: u32 = 8;
    /// Más precisión cerca del uno, que es el valor con que se suele limpiar.
    const PRECISION_EN_UNO: u32 = 1 << 31;
    let (lo, hi) = (baja(zona.direccion >> 8), alta(zona.direccion >> 8) & 0xFF);
    o.contexto(DB_TAMANO, &[(ancho - 1) | (alto - 1) << 16]);
    // Profundidad y plantilla: información, y bases de lectura y de escritura.
    o.contexto(DB_Z_INFO, &[Z32_FLOTANTE | CASILLAS_64K_Z << 4 | PRECISION_EN_UNO, 0, lo, hi, lo, hi, lo, hi, lo, hi]);
    o.contexto(DB_Z_INFO2, &[ancho.next_multiple_of(CASILLA) - 1, 0]);
}
