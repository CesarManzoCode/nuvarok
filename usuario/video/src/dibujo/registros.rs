//! Registros del motor gráfico (GC 9.3) que usa el dibujo, por su dirección en
//! palabras de 32 bits en el espacio de los paquetes PM4, y los valores de sus
//! campos.

/// Principio de cada familia: los paquetes `SET_*` llevan la distancia a él.
pub const BASE_SOMBREADO: u32 = 0x2C00;
pub const BASE_CONTEXTO: u32 = 0xA000;
pub const BASE_USUARIO: u32 = 0xC000;
/// Uno pasado el último de cada familia.
pub const FIN_SOMBREADO: u32 = 0x3000;
pub const FIN_CONTEXTO: u32 = 0xA400;
pub const FIN_USUARIO: u32 = 0x10000;

// Sombreado (SH).
pub const PIXELES_RECURSOS3: u32 = 0x2C07;
pub const PIXELES_CODIGO: u32 = 0x2C08;
pub const PIXELES_RECURSOS1: u32 = 0x2C0A;
pub const PIXELES_RECURSOS2: u32 = 0x2C0B;
pub const PIXELES_DATOS: u32 = 0x2C0C;
pub const VERTICES_RECURSOS3: u32 = 0x2C46;
pub const VERTICES_CODIGO: u32 = 0x2C48;
pub const VERTICES_RECURSOS1: u32 = 0x2C4A;
pub const VERTICES_RECURSOS2: u32 = 0x2C4B;
pub const VERTICES_DATOS: u32 = 0x2C4C;
/// Registros de datos de usuario de cada etapa gráfica.
pub const DATOS_POR_ETAPA: u32 = 32;
pub const COMPUTO_INICIO: u32 = 0x2E04;
pub const COMPUTO_HILOS: u32 = 0x2E07;
pub const COMPUTO_CODIGO: u32 = 0x2E0C;
pub const COMPUTO_RECURSOS1: u32 = 0x2E12;
pub const COMPUTO_RECURSOS2: u32 = 0x2E13;
pub const COMPUTO_LIMITES: u32 = 0x2E15;
pub const COMPUTO_UNIDADES_FIN: u32 = 0x2E1A;
pub const COMPUTO_DATOS: u32 = 0x2E40;
pub const COMPUTO_DATOS_CUENTA: u32 = 16;

// Contexto.
pub const DB_ANULACION: u32 = 0xA003;
pub const DB_TAMANO: u32 = 0xA007;
pub const DB_Z_INFO: u32 = 0xA00E;
pub const DB_CONTROL_DFSM: u32 = 0xA018;
pub const DB_Z_INFO2: u32 = 0xA01A;
pub const SC_VENTANA_FIN: u32 = 0xA082;
pub const CB_MASCARA_DESTINO: u32 = 0xA08E;
pub const CB_MASCARA_SOMBREADOR: u32 = 0xA08F;
pub const SC_RECORTE0: u32 = 0xA094;
pub const SC_REPARTO_FORZADO: u32 = 0xA0D7;
pub const CB_CONTROL_DCC: u32 = 0xA109;
pub const CL_VENTANA: u32 = 0xA10F;
pub const SPI_ENTRADA_PIXEL0: u32 = 0xA191;
pub const SPI_SALIDA_VERTICES: u32 = 0xA1B1;
pub const SPI_ENTRADAS_PIXEL: u32 = 0xA1B3;
pub const SPI_INTERPOLACION: u32 = 0xA1B5;
pub const SPI_CONTROL_PIXEL: u32 = 0xA1B6;
pub const SPI_BARICENTRICAS: u32 = 0xA1B8;
pub const SPI_FORMATO_POSICION: u32 = 0xA1C3;
pub const SPI_FORMATO_Z: u32 = 0xA1C4;
pub const CB_MEZCLA0: u32 = 0xA1E0;
pub const CB_PASO0: u32 = 0xA1E8;
pub const DB_CONTROL_PROFUNDIDAD: u32 = 0xA200;
pub const DB_CONTROL_SOMBREADOR: u32 = 0xA203;
pub const CL_RECORTE: u32 = 0xA204;
pub const SU_MODO: u32 = 0xA205;
pub const CL_TRANSFORMACION: u32 = 0xA206;
pub const SU_FILTRO_PRIMITIVAS: u32 = 0xA20B;
pub const SC_MODO0: u32 = 0xA292;
pub const VGT_REPETIDAS0: u32 = 0xA2A8;
pub const VGT_ELEMENTO_ANILLO: u32 = 0xA2AB;
pub const WD_AJUSTES: u32 = 0xA2A0;
pub const VGT_ETAPAS: u32 = 0xA2D5;
pub const SU_VERTICE: u32 = 0xA2F9;
pub const SC_CONSERVADOR: u32 = 0xA313;
pub const CB_COLOR0: u32 = 0xA318;

// De usuario (UCONFIG).
pub const VGT_PRIMITIVA: u32 = 0xC242;
pub const VGT_TIPO_INDICE: u32 = 0xC243;
pub const VGT_INDICE_MAXIMO: u32 = 0xC248;
pub const VGT_REPETICIONES: u32 = 0xC24D;
pub const IA_GRUPOS: u32 = 0xC258;
pub const VGT_BASE_REPETICION: u32 = 0xC25A;
pub const SU_PUNTEADO: u32 = 0xC280;

/// Tramos de contexto que tienen valor de limpieza: el principio y cuántos.
/// Los huecos entre ellos son registros que disparan trabajo o que solo pone el
/// manejador al arrancar el motor.
pub const TRAMOS_CONTEXTO: [(u32, u32); 8] = [
    (0xA000, 212),
    (0xA0D6, 282),
    (0xA1F5, 4),
    (0xA200, 157),
    (WD_AJUSTES, 2),
    (0xA2A3, 1),
    (0xA2A5, 66),
    (0xA2F5, 155),
];

/// Valor de limpieza de un registro de contexto (cero en casi todos).
pub fn limpio(registro: u32) -> u32 {
    const ESQUINA: u32 = 0x4000_4000;
    const SIN_DESPLAZAR: u32 = 0x8000_0000;
    const UNO: u32 = 0x3F80_0000;
    match registro {
        0xA00D | 0xA082 | 0xA085 | 0xA087 | 0xA089 | 0xA08B | 0xA091 => ESQUINA,
        0xA081 | 0xA090 => SIN_DESPLAZAR,
        0xA083 => 0xFFFF,
        // Regla de bordes: arriba y a la izquierda.
        0xA08C => 0xAA99_AAAA,
        CB_MASCARA_DESTINO | CB_MASCARA_SOMBREADOR => 0xFFFF_FFFF,
        // Recortes de las 16 ventanas y sus límites de profundidad, en parejas.
        0xA094..=0xA0B3 => {
            if registro & 1 == 0 {
                SIN_DESPLAZAR
            } else {
                ESQUINA
            }
        }
        0xA0B4..=0xA0D3 => {
            if registro & 1 == 0 {
                0
            } else {
                UNO
            }
        }
        0xA10C | 0xA10D => 0x0100_0000,
        SPI_CONTROL_PIXEL => 2,
        CL_RECORTE => 0x0009_0000,
        SU_MODO => 4,
        0xA295 => 0x100,
        0xA296 => 0x80,
        0xA297 => 2,
        0xA2F7 => 0x1000,
        SU_VERTICE => 5,
        0xA2FA..=0xA2FD => UNO,
        0xA30E | 0xA30F => 0xFFFF_FFFF,
        // Sin agrupar por casillas, con el recorrido clásico.
        0xA311 => 3,
        0xA316 => 0x1E,
        0xA317 => 0x20,
        _ => 0,
    }
}
