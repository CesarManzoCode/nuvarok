//! Despachos de cómputo en paquetes PM4, de GFX9 a GFX12. Cada despacho pone todo su
//! estado (no depende de lo que dejara nadie) y termina con una barrera, así
//! que las tareas de un lote se ven entre sí en orden.

use super::Ordenes;
use super::plan::{Muestreo, TRANSPUESTO, Tarea};
use super::sombreadores::Sombreador;
use crate::motor::paquetes::tomar_memoria;
use crate::motor::perfil::Gen;

const TIPO3: u32 = 3 << 30;
/// El paquete es de cómputo (importa en el anillo de gráficos).
const DE_COMPUTO: u32 = 1 << 1;
const DESPACHAR_DIRECTO: u32 = 0x15;
const ESCRIBIR_DATOS: u32 = 0x37;
const ESCRIBIR_EVENTO: u32 = 0x46;
const ADQUIRIR_MEMORIA: u32 = 0x58;
const PONER_REG_SH: u32 = 0x76;

// Desplazamientos dentro del espacio de registros SH (desde 0x2c00).
const COMPUTE_START_X: u32 = 0x204;
const COMPUTE_NUM_THREAD_X: u32 = 0x207;
const COMPUTE_PGM_LO: u32 = 0x20c;
const COMPUTE_PGM_RSRC1: u32 = 0x212;
const COMPUTE_RESOURCE_LIMITS: u32 = 0x215;
const COMPUTE_STATIC_THREAD_MGMT_SE0: u32 = 0x216;
const COMPUTE_TMPRING_SIZE: u32 = 0x218;
const COMPUTE_USER_DATA_0: u32 = 0x240;
const COMPUTE_STATIC_THREAD_MGMT_SE2: u32 = 0x219;
// Desde RDNA 1.
const COMPUTE_USER_ACCUM_0: u32 = 0x224;
const COMPUTE_PGM_RSRC3: u32 = 0x228;
const COMPUTE_DISPATCH_TUNNEL: u32 = 0x27d;
// Desde RDNA 3.
const COMPUTE_STATIC_THREAD_MGMT_SE4: u32 = 0x22b;
const COMPUTE_DISPATCH_INTERLEAVE: u32 = 0x22f;
/// Hilos seguidos que van a un mismo motor de sombreado.
const REPARTO: u32 = 64;

/// Grupos de 8×8 hilos en todos los sombreadores.
const LADO_GRUPO: u32 = 8;
/// Iniciador del despacho: sombreador de cómputo, desde (0, 0, 0).
const INICIADOR: u32 = 1 | 1 << 2;
/// Modo de coma flotante, `DX10_CLAMP` e `IEEE_MODE` de `PGM_RSRC1`.
const MODOS: u32 = 0xc0 << 12 | 1 << 21 | 1 << 23;
/// `PGM_RSRC2`: llegan los grupos X e Y y el hilo en X e Y.
const GRUPOS_E_HILOS: u32 = 1 << 7 | 1 << 8 | 1 << 11;
/// Evento `CS_PARTIAL_FLUSH` (tipo 7, índice 4): esperar a los sombreadores.
const ESPERAR_COMPUTO: u32 = 7 | 4 << 8;
/// `CP_COHER_CNTL`: escribir e invalidar L2 e invalidar L1, constantes e
/// instrucciones.
const COHERENCIA: u32 = 1 << 18 | 1 << 22 | 1 << 23 | 1 << 27 | 1 << 29;
/// `WRITE_DATA` a memoria esperando la confirmación.
const A_MEMORIA_CONFIRMADO: u32 = 5 << 8 | 1 << 20;
/// Formato de un descriptor de búfer sin tipo: XYZW, 32 bits en coma flotante.
const FORMATO_BUFER: u32 = 0x0002_7fac;
/// Lo mismo en RDNA: el formato va en un solo campo y se dice que el límite se
/// mide en bytes. RDNA 1 y 2 llevan además `RESOURCE_LEVEL`.
const FORMATO_RDNA: u32 = 0xfac | 22 << 12 | 3 << 28;
const NIVEL_RDNA: u32 = 1 << 24;
/// `MEM_ORDERED` de `PGM_RSRC1`: las lecturas se cuentan en orden.
const EN_ORDEN: u32 = 1 << 30;

/// El IB de cómputo se rellena a múltiplos de 256 palabras con NOP.
pub const RELLENO_IB: usize = 256;
pub const NOP: u32 = 0xffff_1000;

fn cabecera(operacion: u32, cuerpo: usize) -> u32 {
    TIPO3 | ((cuerpo as u32 - 1) & 0x3fff) << 16 | operacion << 8 | DE_COMPUTO
}

fn registros(o: &mut Ordenes, primero: u32, valores: &[u32]) {
    o.poner(&[cabecera(PONER_REG_SH, valores.len() + 1), primero]);
    o.poner(valores);
}

/// RDNA o posterior: cambian las cachés y varios registros de cómputo.
fn rdna(gen_: Option<Gen>) -> Option<Gen> {
    gen_.filter(|g| *g != Gen::G9)
}

fn barrera(o: &mut Ordenes, gen_: Option<Gen>) {
    if rdna(gen_).is_some() {
        tomar_memoria(&mut o.palabras);
        return;
    }
    o.poner(&[
        cabecera(ADQUIRIR_MEMORIA, 6),
        COHERENCIA,
        0xffff_ffff,
        0x00ff_ffff,
        0,
        0,
        10,
    ]);
}

/// El comienzo de cada IB: cachés vacías y el estado fijo de cómputo.
pub(crate) fn preparar(o: &mut Ordenes, gen_: Option<Gen>) {
    barrera(o, gen_);
    registros(o, COMPUTE_START_X, &[0, 0, 0]);
    registros(o, COMPUTE_RESOURCE_LIMITS, &[0]);
    registros(o, COMPUTE_STATIC_THREAD_MGMT_SE0, &[0xffff_ffff, 0xffff_ffff]);
    registros(o, COMPUTE_TMPRING_SIZE, &[0]);
    // Los chips con más de dos motores de sombreado (Renoir y Cezanne tienen uno).
    if gen_.is_some() {
        registros(o, COMPUTE_STATIC_THREAD_MGMT_SE2, &[u32::MAX; 2]);
    }
    if let Some(g) = rdna(gen_) {
        registros(o, COMPUTE_USER_ACCUM_0, &[0; 4]);
        registros(o, COMPUTE_PGM_RSRC3, &[0]);
        registros(o, COMPUTE_DISPATCH_TUNNEL, &[0]);
        if g >= Gen::G11 {
            registros(o, COMPUTE_STATIC_THREAD_MGMT_SE4, &[u32::MAX; 4]);
            registros(o, COMPUTE_DISPATCH_INTERLEAVE, &[REPARTO]);
        }
    }
}

/// Descriptor de un búfer de `largo` bytes: la gráfica descarta por sí sola
/// lo que se salga.
fn descriptor(gen_: Option<Gen>, direccion: u64, largo: u64) -> [u32; 4] {
    let formato = match rdna(gen_) {
        None => FORMATO_BUFER,
        Some(Gen::G10 | Gen::G103) => FORMATO_RDNA | NIVEL_RDNA,
        Some(_) => FORMATO_RDNA,
    };
    [
        direccion as u32,
        (direccion >> 32) as u32 & 0xffff,
        largo as u32,
        formato,
    ]
}

fn despachar(o: &mut Ordenes, gen_: Option<Gen>, s: &Sombreador, codigo: u64, datos: &[u32], ancho: u32, alto: u32) {
    // VCC, XNACK_MASK y FLAT_SCRATCH van detrás de los que usa el código.
    let escalares = s.sgpr + 6;
    // En RDNA los escalares no se reparten; RDNA 4 dio otro uso a los bits de
    // coma flotante, que aquí no hace falta.
    let vectoriales = s.vgpr.div_ceil(4) - 1;
    let rsrc1 = match rdna(gen_) {
        None => vectoriales | (escalares.div_ceil(16) * 2 - 1) << 6 | MODOS,
        Some(Gen::G12) => vectoriales | 0xc0 << 12 | EN_ORDEN,
        Some(_) => vectoriales | MODOS | EN_ORDEN,
    };
    let rsrc2 = s.datos << 1 | GRUPOS_E_HILOS;
    registros(o, COMPUTE_PGM_LO, &[(codigo >> 8) as u32, (codigo >> 40) as u32]);
    registros(o, COMPUTE_PGM_RSRC1, &[rsrc1, rsrc2]);
    registros(o, COMPUTE_NUM_THREAD_X, &[LADO_GRUPO, LADO_GRUPO, 1]);
    registros(o, COMPUTE_USER_DATA_0, datos);
    o.poner(&[
        cabecera(DESPACHAR_DIRECTO, 4),
        ancho.div_ceil(LADO_GRUPO),
        alto.div_ceil(LADO_GRUPO),
        1,
        INICIADOR,
    ]);
    o.poner(&[cabecera(ESCRIBIR_EVENTO, 1), ESPERAR_COMPUTO]);
    barrera(o, gen_);
    o.fin_de_grupo();
}

fn pasos(destino: u32, origen: u32) -> u32 {
    destino >> 8 | (origen >> 8) << 16
}

fn colocacion(m: &Muestreo, ancho: u32, alto: u32) -> [u32; 6] {
    [
        m.u0 as u32,
        m.v0 as u32,
        m.du as u32,
        m.dv as u32,
        ancho | alto << 16,
        m.limite_x | m.limite_y << 16,
    ]
}

/// Dónde está cargado cada sombreador.
#[derive(Clone, Copy)]
pub(crate) struct Codigo {
    pub gen_: Option<Gen>,
    pub rellenar: u64,
    pub copiar: u64,
    pub componer: u64,
    pub nv12: u64,
}

/// El despacho de una tarea.
pub(crate) fn codificar(o: &mut Ordenes, codigo: &Codigo, tarea: &Tarea) {
    // Los datos de cada sombreador y lo que ocupa son iguales en todas las
    // generaciones; solo cambia el código cargado.
    use super::sombreadores as s;
    let g = codigo.gen_;
    let descriptor = |direccion, largo| descriptor(g, direccion, largo);
    match *tarea {
        Tarea::Llenar { ref destino, ancho, alto, valor } => {
            let mut datos = [0; 7];
            datos[..4].copy_from_slice(&descriptor(destino.gpu, destino.largo));
            datos[4..].copy_from_slice(&[valor, ancho | alto << 16, destino.paso]);
            despachar(o, g, &s::RELLENAR, codigo.rellenar, &datos, ancho, alto);
        }
        Tarea::Copiar { ref origen, ref destino, ancho, alto } => {
            let mut datos = [0; 11];
            datos[..4].copy_from_slice(&descriptor(origen.gpu, origen.largo));
            datos[4..8].copy_from_slice(&descriptor(destino.gpu, destino.largo));
            datos[8..].copy_from_slice(&[ancho | alto << 16, origen.paso, destino.paso]);
            despachar(o, g, &s::COPIAR, codigo.copiar, &datos, ancho, alto);
        }
        Tarea::Componer {
            ref origen,
            ref destino,
            ancho,
            alto,
            ref muestreo,
            banderas,
            alfa,
        } => {
            let mut datos = [0; 16];
            datos[..4].copy_from_slice(&descriptor(origen.gpu, origen.largo));
            datos[4..8].copy_from_slice(&descriptor(destino.gpu, destino.largo));
            datos[8..14].copy_from_slice(&colocacion(muestreo, ancho, alto));
            datos[14] = pasos(destino.paso, origen.paso);
            datos[15] = banderas | u32::from(alfa) << 24;
            despachar(o, g, &s::COMPONER, codigo.componer, &datos, ancho, alto);
        }
        Tarea::Nv12 {
            ref origen,
            uv,
            ref destino,
            ancho,
            alto,
            ref muestreo,
            matriz,
            bilineal,
            transpuesto,
            destino_10,
        } => {
            use super::plan::Matriz;
            let (bt709, completo) = match matriz {
                Matriz::Bt601Limitado => (0, 0),
                Matriz::Bt709Limitado => (1, 0),
                Matriz::Bt601Completo => (0, 1),
                Matriz::Bt709Completo => (1, 1),
            };
            let banderas = (u32::from(transpuesto) * TRANSPUESTO)
                | u32::from(bilineal) << 1
                | bt709 << 2
                | completo << 3
                | u32::from(destino_10) << 4;
            let mut datos = [0; 16];
            datos[..4].copy_from_slice(&descriptor(origen.gpu, origen.largo));
            datos[4..8].copy_from_slice(&descriptor(destino.gpu, destino.largo));
            datos[8..14].copy_from_slice(&colocacion(muestreo, ancho, alto));
            datos[14] = pasos(destino.paso, origen.paso);
            datos[15] = uv >> 8 | banderas << 24;
            despachar(o, g, &s::NV12, codigo.nv12, &datos, ancho, alto);
        }
    }
}

/// Escribe `valor` en `donde` cuando el procesador de órdenes llega aquí.
pub(crate) fn marca(o: &mut Ordenes, donde: u64, valor: u32) {
    o.poner(&[
        cabecera(ESCRIBIR_DATOS, 4),
        A_MEMORIA_CONFIRMADO,
        donde as u32,
        (donde >> 32) as u32,
        valor,
    ]);
    o.fin_de_grupo();
}
