//! Paquetes que arma el propio anillo alrededor de los trabajos: PM4 para
//! gráficos y cómputo, y los del SDMA.

use alloc::vec::Vec;

/// Paquete PM4 de tipo 3: `cuerpo` va detrás de la cabecera.
pub fn pm4(v: &mut Vec<u32>, orden: u32, cuerpo: &[u32]) {
    v.push(3 << 30 | (cuerpo.len() as u32 - 1) << 16 | orden << 8);
    v.extend_from_slice(cuerpo);
}

/// Relleno PM4 de una sola palabra.
pub const PM4_NADA: u32 = 0xffff_1000;

const BASE_DE_TABLA: u32 = 0x11;
const LIMPIAR_ESTADO: u32 = 0x12;
const CONTROL_CONTEXTO: u32 = 0x28;
const ESCRIBIR_DATO: u32 = 0x37;
const ESPERAR_VALOR: u32 = 0x3c;
const CORRER_IB: u32 = 0x3f;
const PFP_ESPERA_ME: u32 = 0x42;
const SOLTAR_MEMORIA: u32 = 0x49;
const PREAMBULO: u32 = 0x4a;
const TOMAR_MEMORIA: u32 = 0x58;
const REGISTROS_CONTEXTO: u32 = 0x69;
const REGISTROS_GENERALES: u32 = 0x79;
const CAMBIAR_BUFER: u32 = 0x8b;

const MEMORIA: u32 = 1 << 4;
const IGUAL: u32 = 3;
const MOTOR_PFP: u32 = 1 << 8;

/// Espera a que la palabra en `direccion` valga `valor`.
pub fn pm4_esperar(v: &mut Vec<u32>, direccion: u64, valor: u32, grafico: bool) {
    let motor = if grafico { MOTOR_PFP } else { 0 };
    pm4(v, ESPERAR_VALOR, &[IGUAL | MEMORIA | motor, direccion as u32, (direccion >> 32) as u32, valor, u32::MAX, 4]);
}

/// Descarta lo que las cachés de sombreadores y de texturas tengan de antes.
pub fn pm4_tomar_memoria(v: &mut Vec<u32>) {
    // Instrucciones, constantes, L2 (con su escritura pendiente) y L1.
    let cuales = 1 << 29 | 1 << 27 | 1 << 23 | 1 << 22 | 1 << 18;
    pm4(v, TOMAR_MEMORIA, &[cuales, u32::MAX, 0xff_ffff, 0, 0, 0xa]);
}

/// Carga del estado de contexto al empezar un trabajo de gráficos: ningún
/// cliente hereda los registros del anterior.
pub fn pm4_contexto(v: &mut Vec<u32>) {
    pm4(v, CONTROL_CONTEXTO, &[0x8000_0000 | 0x0100_0000 | 0x1_0002 | 0x8001, 0]);
}

pub fn pm4_ib(v: &mut Vec<u32>, ib: u64, palabras: u32, vmid: u32, grafico: bool) {
    let valido = if grafico { 0 } else { 1 << 23 };
    pm4(v, CORRER_IB, &[ib as u32 & !3, (ib >> 32) as u32 & 0xffff, palabras | valido | vmid << 24]);
}

/// Al terminar todo lo anterior: vacía las cachés a la memoria, escribe
/// `valor` y avisa por interrupción.
pub fn pm4_valla(v: &mut Vec<u32>, direccion: u64, valor: u64) {
    /// Vaciar e invalidar las cachés, como suceso de fin de tubería.
    const SUCESO: u32 = 0x14 | 5 << 8;
    const CACHES: u32 = 1 << 15 | 1 << 16 | 1 << 17 | 1 << 21;
    const DATO_DE_64: u32 = 2 << 29;
    const AVISAR_TRAS_ESCRIBIR: u32 = 2 << 24;
    pm4(
        v,
        SOLTAR_MEMORIA,
        &[
            SUCESO | CACHES,
            DATO_DE_64 | AVISAR_TRAS_ESCRIBIR,
            direccion as u32,
            (direccion >> 32) as u32,
            valor as u32,
            (valor >> 32) as u32,
            0,
        ],
    );
}

pub fn pm4_escribir(v: &mut Vec<u32>, direccion: u64, valor: u32) {
    /// Destino memoria (5) y esperar la confirmación.
    const CONTROL: u32 = 5 << 8 | 1 << 20;
    pm4(v, ESCRIBIR_DATO, &[CONTROL, direccion as u32, (direccion >> 32) as u32, valor]);
}

/// Corre un hilo de cómputo con el programa en `codigo` (múltiplo de 256) y
/// espera a que termine. Sirve en los anillos de gráficos y de cómputo.
pub fn pm4_despachar(v: &mut Vec<u32>, codigo: u64) {
    const REGISTROS_SOMBREADO: u32 = 0x76;
    const DESPACHAR: u32 = 0x15;
    const SUCESO: u32 = 0x46;
    /// En la cabecera: el paquete es de cómputo.
    const DE_COMPUTO: u32 = 1 << 1;
    /// Coma flotante con denormales de 16 y 64 bits, y NaN recortado a cero.
    const RECURSOS: u32 = 0xc0 << 12 | 1 << 21;
    const TODAS: u32 = u32::MAX;
    pm4(v, REGISTROS_SOMBREADO, &[0x204, 0, 0, 0]);
    pm4(v, REGISTROS_SOMBREADO, &[0x207, 1, 1, 1]);
    pm4(v, REGISTROS_SOMBREADO, &[0x20c, (codigo >> 8) as u32, (codigo >> 40) as u32]);
    pm4(v, REGISTROS_SOMBREADO, &[0x212, RECURSOS, 0]);
    pm4(v, REGISTROS_SOMBREADO, &[0x215, 0, TODAS, TODAS, 0, TODAS, TODAS]);
    // Encendido, desde el hilo cero.
    let despacho = v.len();
    pm4(v, DESPACHAR, &[1, 1, 1, 1 | 1 << 2]);
    v[despacho] |= DE_COMPUTO;
    let espera = v.len();
    pm4(v, SUCESO, &[7 | 4 << 8]);
    v[espera] |= DE_COMPUTO;
}

pub fn pm4_sincronizar_pfp(v: &mut Vec<u32>) {
    pm4(v, PFP_ESPERA_ME, &[0]);
}

pub fn pm4_cambiar_bufer(v: &mut Vec<u32>) {
    pm4(v, CAMBIAR_BUFER, &[0]);
}

/// Tramos de registros de contexto (primero y cuántos) que tiene GFX9; los
/// huecos no existen y no se escriben.
const CONTEXTO: [(usize, usize); 8] =
    [(0x000, 212), (0x0d6, 282), (0x1f5, 4), (0x200, 157), (0x2a0, 2), (0x2a3, 1), (0x2a5, 66), (0x2f5, 155)];

/// Valor inicial de un registro de contexto; los que no salen aquí, cero.
fn contexto_inicial(registro: usize) -> u32 {
    const UNO: u32 = 0x3f80_0000;
    const SIN_LIMITE: u32 = 0x4000_4000;
    const SIN_DESPLAZAR: u32 = 0x8000_0000;
    match registro {
        // Recortes: de pantalla, de ventana y los cuatro rectángulos.
        0x00d | 0x082 | 0x085 | 0x087 | 0x089 | 0x08b => SIN_LIMITE,
        0x081 => SIN_DESPLAZAR,
        0x083 => 0xffff,
        0x08c => 0xaa99_aaaa,
        0x08e | 0x08f => u32::MAX,
        // Recorte genérico y los de los 16 puertos de vista: esquina y tope.
        0x090 | 0x094..=0x0b3 if registro % 2 == 0 => SIN_DESPLAZAR,
        0x091 | 0x094..=0x0b3 => SIN_LIMITE,
        // Profundidad máxima de cada puerto de vista.
        0x0b4..=0x0d3 if registro % 2 == 1 => UNO,
        0x10c | 0x10d => 0x0100_0000,
        0x1b6 => 2,
        0x204 => 0x9_0000,
        0x205 => 4,
        0x295 => 0x100,
        0x296 => 0x80,
        0x297 => 2,
        0x2f7 => 0x1000,
        0x2f9 => 5,
        // Márgenes de recorte y de descarte.
        0x2fa..=0x2fd => UNO,
        // Máscaras de muestras.
        0x30e | 0x30f => u32::MAX,
        0x311 => 3,
        0x316 => 0x1e,
        0x317 => 0x20,
        _ => 0,
    }
}

/// Estado limpio: lo usan el RLC, al volver de un ahorro, y el CP al arrancar.
pub fn pm4_estado_limpio(v: &mut Vec<u32>) {
    pm4(v, PREAMBULO, &[2 << 28]);
    pm4(v, CONTROL_CONTEXTO, &[0x8000_0000, 0x8000_0000]);
    for (desde, cuantos) in CONTEXTO {
        let mut cuerpo = Vec::from([desde as u32]);
        cuerpo.extend((desde..desde + cuantos).map(contexto_inicial));
        pm4(v, REGISTROS_CONTEXTO, &cuerpo);
    }
    pm4(v, PREAMBULO, &[3 << 28]);
    pm4(v, LIMPIAR_ESTADO, &[0]);
}

/// Lo primero que corre el CP de gráficos.
pub fn pm4_arranque(v: &mut Vec<u32>) {
    pm4_estado_limpio(v);
    // Reparto de la memoria interna entre el motor de constantes y el de dibujo.
    pm4(v, BASE_DE_TABLA, &[3, 0x8000, 0x8000]);
    // Tipo de índice, en 16 bits (registro general 0x243, por su índice 2).
    pm4(v, REGISTROS_GENERALES, &[2 << 28 | 0x243, 0]);
}

const SDMA_IB: u32 = 4;
const SDMA_VALLA: u32 = 5;
const SDMA_AVISO: u32 = 6;
const SDMA_ESCRIBIR: u32 = 2;
const SDMA_COPIAR: u32 = 1;

/// IB del SDMA. `puesto` es la palabra del anillo donde empezará `v`: el
/// paquete mide 6 y debe terminar en un múltiplo de 8.
pub fn sdma_ib(v: &mut Vec<u32>, puesto: u64, ib: u64, palabras: u32, vmid: u32) {
    while (puesto + v.len() as u64) % 8 != 2 {
        v.push(0);
    }
    v.extend_from_slice(&[SDMA_IB | vmid << 16, ib as u32, (ib >> 32) as u32, palabras, 0, 0]);
}

pub fn sdma_valla(v: &mut Vec<u32>, direccion: u64, valor: u64) {
    // La mitad alta primero: quien lee nunca ve la baja nueva con la alta vieja.
    for (d, x) in [(direccion + 4, (valor >> 32) as u32), (direccion, valor as u32)] {
        v.extend_from_slice(&[SDMA_VALLA, d as u32, (d >> 32) as u32, x]);
    }
    v.extend_from_slice(&[SDMA_AVISO, 0]);
}

pub fn sdma_escribir(v: &mut Vec<u32>, direccion: u64, valor: u32) {
    v.extend_from_slice(&[SDMA_ESCRIBIR, direccion as u32, (direccion >> 32) as u32, 0, valor]);
}

pub fn sdma_copiar(v: &mut Vec<u32>, origen: u64, destino: u64, largo: u32) {
    v.extend_from_slice(&[
        SDMA_COPIAR,
        largo - 1,
        0,
        origen as u32,
        (origen >> 32) as u32,
        destino as u32,
        (destino >> 32) as u32,
    ]);
}
