//! Formato de lo que graba la opción de arranque `medir`: los registros que
//! entrega el núcleo (`MedicionLeer`), las notas de los programas
//! (`MedicionAnotar`) y los trozos que `inicio` guarda en la memoria USB y lee
//! `herramientas/leer-mediciones`. Todo little endian; las estructuras de
//! `comun::llamadas` van tal como están en memoria.
//!
//! # Trozos
//! Van uno tras otro desde el principio de la zona, cada uno desde un múltiplo
//! de `ALINEACION`: una `CabeceraTrozo` y su contenido, que son secciones
//! `[tipo u32][largo u32][datos]`. La cadena acaba donde la cabecera no vale o
//! la secuencia no crece. Las pilas se definen una sola vez por sesión (`PILAS`)
//! y después se nombran por su número (`CUENTAS`).

/// Palabras de un registro del núcleo.
pub const PALABRAS: usize = 32;
pub const BYTES_REGISTRO: usize = PALABRAS * 8;
/// Palabras antes de las direcciones (o de los bytes): instante, metadatos,
/// proceso, hilo y valor.
pub const CABECERA: usize = 5;
/// Direcciones que caben en un registro.
pub const MAX_CADENA: usize = PALABRAS - CABECERA;
/// Bytes que caben en una nota.
pub const MAX_NOTA: usize = MAX_CADENA * 8;

/// Qué es un registro.
pub mod clase {
    /// La función que corría al tomar la muestra y quién la llamó. hilo y valor
    /// llevan lo que contó el procesador desde la muestra anterior de esa CPU
    /// (`Procesador`).
    pub const MUESTRA: u8 = 1;
    /// Un hilo volvió de dormir: valor = cuánto durmió, en ns; la cadena dice
    /// dónde.
    pub const ESPERA: u8 = 2;
    /// Lo que anotó un programa: hilo = clave, valor y bytes suyos.
    pub const NOTA: u8 = 3;
    /// Un programa cargado: valor = su base; los bytes, su nombre.
    pub const PROGRAMA: u8 = 4;
    /// Una CPU giró esperando un candado del núcleo: valor = ns; la cadena dice
    /// quién lo pedía.
    pub const CANDADO: u8 = 5;
}

/// Qué se interrumpió en una muestra.
pub mod modo {
    pub const NUCLEO: u8 = 0;
    pub const USUARIO: u8 = 1;
    /// Código de un huésped (un programa de Linux): solo va su dirección.
    pub const HUESPED: u8 = 2;
}

/// La palabra de metadatos de un registro.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub clase: u8,
    pub modo: u8,
    /// Direcciones del núcleo, que van primero.
    pub nucleo: u8,
    /// Direcciones del programa, después de las del núcleo.
    pub usuario: u8,
    pub cpu: u16,
    /// Bytes de una nota o de un nombre.
    pub largo: u16,
}

impl Meta {
    pub const fn palabra(self) -> u64 {
        self.clase as u64
            | (self.modo as u64) << 8
            | (self.nucleo as u64) << 16
            | (self.usuario as u64) << 24
            | (self.cpu as u64) << 32
            | (self.largo as u64) << 48
    }

    pub const fn de(p: u64) -> Meta {
        Meta {
            clase: p as u8,
            modo: (p >> 8) as u8,
            nucleo: (p >> 16) as u8,
            usuario: (p >> 24) as u8,
            cpu: (p >> 32) as u16,
            largo: (p >> 48) as u16,
        }
    }
}

/// Lo que contó una CPU entre dos muestras. Con el hilo y el valor de una
/// muestra, que lo llevan apretado: cada cuenta se queda en su máximo si no cabe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Procesador {
    pub ciclos: u64,
    pub instrucciones: u64,
    /// Lo que no estaba en la caché L2.
    pub fallos_l2: u64,
    /// Direcciones que no estaban en el TLB de datos y hubo que buscar en las tablas.
    pub fallos_tlb: u64,
    /// Saltos mal adivinados.
    pub saltos: u64,
}

impl Procesador {
    pub fn palabras(&self) -> (u64, u64) {
        let (de32, de22, de21) = (|v: u64| v.min((1 << 32) - 1), |v: u64| v.min((1 << 22) - 1), |v: u64| v.min((1 << 21) - 1));
        (
            de22(self.fallos_l2) | de21(self.fallos_tlb) << 22 | de21(self.saltos) << 43,
            de32(self.ciclos) | de32(self.instrucciones) << 32,
        )
    }

    pub fn de(hilo: u64, valor: u64) -> Procesador {
        Procesador {
            ciclos: valor & 0xffff_ffff,
            instrucciones: valor >> 32,
            fallos_l2: hilo & ((1 << 22) - 1),
            fallos_tlb: hilo >> 22 & ((1 << 21) - 1),
            saltos: hilo >> 43,
        }
    }
}

/// Lugares de las cuentas del núcleo (`MedicionLlamadas`): primero las
/// llamadas por su número y después estos.
pub mod cuenta {
    use crate::llamadas::CANTIDAD_LLAMADAS;

    /// Fallos de página de los programas, con lo que esperaron.
    pub const FALLO_USUARIO: usize = CANTIDAD_LLAMADAS;
    /// Fallos de página del núcleo al copiar de un programa o hacia él.
    pub const FALLO_NUCLEO: usize = CANTIDAD_LLAMADAS + 1;
    /// Candados del núcleo que estaban tomados, con lo que se giró.
    pub const CANDADO: usize = CANTIDAD_LLAMADAS + 2;
    /// Vaciados del TLB en otras CPU, con la espera a que acabaran.
    pub const VACIADO_TLB: usize = CANTIDAD_LLAMADAS + 3;
    /// Interrupciones, por vector.
    pub const VECTORES: usize = CANTIDAD_LLAMADAS + 8;
    pub const TOTAL: usize = VECTORES + 256;
}

/// Entre muestra y muestra, en ns. No es un divisor de los periodos del sistema,
/// para no caer siempre en el mismo punto de lo que se repite.
pub const PERIODO_NS: u32 = 1_999_993;

/// Claves de las notas.
pub mod nota {
    /// Una orden a un aparato USB: valor = ns; `u8` operación (0 leer, 1
    /// escribir, 2 vaciar), `u32` aparato, `u64` bloque, `u32` bloques, `u32`
    /// bytes por bloque.
    pub const USB_ORDEN: u32 = 1;
    /// Tabla de lo que atiende un proceso, desde que lee cada petición hasta que
    /// la contesta: lugar = servicio × `OPERACIONES` + operación. El servicio 0
    /// es el propio programa; los demás, los que dice `SERVICIO_NOMBRE`.
    pub const SERVICIO: u32 = 2;
    /// Tabla de las llamadas de Linux (`LINUX_FALLO` = traer memoria).
    pub const LINUX: u32 = 3;
    /// Una llamada de Linux larga que no es de esperar: valor = ns; `u32`
    /// llamada, `u32` proceso de Linux y el programa.
    pub const LINUX_LARGA: u32 = 4;
    /// Un proceso de Linux empieza en este proceso del núcleo: valor = su
    /// número; los bytes, el programa.
    pub const LINUX_PROGRAMA: u32 = 5;
    /// Un cuadro del escritorio: valor = ns; `u32` ns componiendo, `u32` ns
    /// mostrando.
    pub const CUADRO: u32 = 6;
    /// El escritorio lanza un programa; los bytes, su nombre.
    pub const LANZAR: u32 = 7;
    /// Se creó una ventana: valor = su número; los bytes, su título.
    pub const VENTANA: u32 = 8;
    /// La ventana mostró algo por primera vez.
    pub const PRIMER_CUADRO: u32 = 9;
    /// Un momento del uso; los bytes dicen cuál.
    pub const HITO: u32 = 10;
    /// Un contador propio de un servicio: valor = lo que lleva; los bytes, su
    /// nombre.
    pub const CONTADOR: u32 = 11;
    /// Páginas que `archivos` trajo para lo mapeado: valor = ns.
    pub const PAGINADOR: u32 = 12;
    /// Un servicio que corre junto con otros en este proceso: valor = su número
    /// en la tabla `SERVICIO`; los bytes, su nombre.
    pub const SERVICIO_NOMBRE: u32 = 13;
}

/// Lugares de cada servicio en la tabla `nota::SERVICIO`; en el último van las
/// operaciones que no caben.
pub const OPERACIONES: usize = 128;
/// Servicios distintos que se separan en un proceso.
pub const SERVICIOS: usize = 8;

/// Lugar de `nota::LINUX` para lo que tarda en traerse la memoria.
pub const LINUX_FALLO: usize = 511;

/// Una fila de una nota de tabla: `u16` lugar, `u32` cuántas, `u64` ns en
/// total, `u64` la más larga.
pub const BYTES_FILA: usize = 22;

/// Dónde empieza y cuánto mide, en MiB, la zona dentro de la partición
/// NUVAROK-PRUEBAS.
pub const ZONA_DESDE_MIB: u64 = 64;
pub const ZONA_MIB: u64 = 168;

pub const ALINEACION: usize = 4096;
pub const FIRMA: [u8; 8] = *b"NVKMEDIR";
pub const VERSION: u32 = 1;

pub mod seccion {
    /// `i64` hora de pared en ns, `i64` instante monotónico, `u32` CPU, `u32`
    /// periodo de las muestras en ns, y por cada ejecutable del paquete: `u64`
    /// huella (de sus páginas enteras), `u8` largo del nombre y el nombre.
    pub const SESION: u32 = 1;
    /// `i64` desde, `i64` hasta, `u64` registros perdidos y `u64` pilas que no
    /// cupieron, desde el arranque; `MedicionesSistema` y una `MedicionesCpu`
    /// por CPU.
    pub const VENTANA: u32 = 2;
    /// `u32` número, `u8` clase, `u8` modo, `u8` direcciones del núcleo, `u8` del
    /// programa, `u64` proceso y las direcciones.
    pub const PILAS: u32 = 3;
    /// `u32` pila, `u32` cuántas y cinco `u64`: de una muestra, los campos de
    /// `Procesador`; de lo demás, ns en total y la más larga.
    pub const CUENTAS: u32 = 4;
    /// `i64` instante, `u64` proceso, `u32` clave, `u32` largo, `u64` valor y
    /// los bytes.
    pub const NOTAS: u32 = 5;
    /// `u64` proceso, `u64` base, `u32` largo y el nombre. El proceso 0 es el
    /// núcleo.
    pub const PROGRAMAS: u32 = 6;
    /// Las cuentas del núcleo (`cuenta`), acumuladas: `u32` lugar, `u64`
    /// cuántas, `u64` ns en total (con lo que durmieron).
    pub const LLAMADAS: u32 = 7;
    /// El árbol de estadísticas del núcleo, en texto: una línea `ruta valor`
    /// por nodo.
    pub const ESTADISTICAS: u32 = 8;
    /// Dónde se guarda esto: `u32` aparato USB, `u64` primer bloque, `u64`
    /// bloques. Las órdenes USB ahí son de la propia medición.
    pub const ZONA: u32 = 9;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CabeceraTrozo {
    pub secuencia: u32,
    /// Igual en todos los trozos de un arranque.
    pub sesion: u64,
    pub largo: u64,
    pub suma: u64,
}

impl CabeceraTrozo {
    pub const BYTES: usize = 40;

    pub fn en_bytes(&self) -> [u8; Self::BYTES] {
        let mut b = [0u8; Self::BYTES];
        b[..8].copy_from_slice(&FIRMA);
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[12..16].copy_from_slice(&self.secuencia.to_le_bytes());
        b[16..24].copy_from_slice(&self.sesion.to_le_bytes());
        b[24..32].copy_from_slice(&self.largo.to_le_bytes());
        b[32..40].copy_from_slice(&self.suma.to_le_bytes());
        b
    }

    /// `None` si ahí no empieza un trozo.
    pub fn de(b: &[u8]) -> Option<CabeceraTrozo> {
        let u64_en = |i: usize| b.get(i..i + 8).and_then(|t| t.try_into().ok()).map(u64::from_le_bytes);
        let u32_en = |i: usize| b.get(i..i + 4).and_then(|t| t.try_into().ok()).map(u32::from_le_bytes);
        if b.get(..8)? != FIRMA || u32_en(8)? != VERSION {
            return None;
        }
        Some(CabeceraTrozo { secuencia: u32_en(12)?, sesion: u64_en(16)?, largo: u64_en(24)?, suma: u64_en(32)? })
    }

    /// Bytes que ocupa el trozo entero en la zona.
    pub fn ocupa(&self) -> u64 {
        self.largo.saturating_add(Self::BYTES as u64).checked_next_multiple_of(ALINEACION as u64).unwrap_or(u64::MAX)
    }
}

pub const SUMA_INICIAL: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a de 64 bits; se encadena pasando la anterior.
pub fn sumar(mut suma: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        suma = (suma ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    suma
}
