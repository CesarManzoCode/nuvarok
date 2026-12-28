//! Registros del motor gráfico que usa esta parte: bloque, segmento y
//! desplazamiento dentro del segmento. Las bases de los segmentos las pone
//! `Registros` con la tabla de descubrimiento del aparato. Las máscaras van ya
//! desplazadas.

use crate::interfaz::{Bloque, Bufer, R, Registros};
use core::sync::atomic::{Ordering, fence};

/// Un registro con su lugar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reg(pub Bloque, pub usize, pub u32);

impl Reg {
    /// El registro que está `n` palabras más allá.
    pub const fn mas(self, n: u32) -> Reg {
        Reg(self.0, self.1, self.2 + n)
    }

    pub fn leer(self, regs: &dyn Registros) -> u32 {
        regs.leer(self.0, self.1, self.2)
    }

    pub fn escribir(self, regs: &dyn Registros, valor: u32) {
        regs.escribir(self.0, self.1, self.2, valor);
    }

    pub fn cambiar(self, regs: &dyn Registros, mascara: u32, valor: u32) {
        regs.cambiar(self.0, self.1, self.2, mascara, valor);
    }

    pub fn esperar(self, regs: &dyn Registros, que: &str, mascara: u32, valor: u32, plazo_us: u64) -> R<u32> {
        regs.esperar(que, self.0, self.1, self.2, mascara, valor, plazo_us)
    }
}

const fn gc0(r: u32) -> Reg {
    Reg(Bloque::Gc, 0, r)
}
const fn gc1(r: u32) -> Reg {
    Reg(Bloque::Gc, 1, r)
}
const fn sdma(r: u32) -> Reg {
    Reg(Bloque::Sdma0, 0, r)
}
const fn ih(r: u32) -> Reg {
    Reg(Bloque::Osssys, 0, r)
}
const fn nbif(r: u32) -> Reg {
    Reg(Bloque::Nbif, 2, r)
}

// --- Puente con el bus (NBIF) y lectura de la memoria de video por el procesador (HDP) ---

/// Página que el manejador de interrupciones lee para ordenar sus escrituras (dirección >> 8).
pub const INTERRUPCION_PAGINA: Reg = nbif(0xf2);
pub const INTERRUPCION_CONTROL: Reg = nbif(0xf1);
/// Lectura de orden forzada por IH_DUMMY_RD_EN (bit 0) y pedidos sin espionaje (bit 3).
pub const INTERRUPCION_LECTURA_O_SIN_ESPIONAJE: u32 = 0x9;
pub const CAMPANAS_ABIERTAS: Reg = nbif(0xc0);
pub const RANGO_CAMPANA_IH: Reg = nbif(0x1d2);
pub const RANGO_CAMPANA_SDMA0: Reg = nbif(0x1d0);
/// Primera campana (bits 2 a 11) y cuántas (16 a 20).
pub const RANGO_CAMPANA_MASCARA: u32 = 0x001f_0ffc;
/// Escribir 0 lleva a la memoria lo que el procesador dejó en el HDP.
pub const HDP_VACIAR: Reg = nbif(0xf7);
/// Ajuste de la función 6 que el NBIF 2.5 exige con el bit 23 apagado.
pub const NBIF_AJUSTE_FUNCION6: Reg = Reg(Bloque::Nbif, 5, 0xd304);

const fn hdp(r: u32) -> Reg {
    Reg(Bloque::Hdp, 0, r)
}
pub const HDP_INVALIDAR_LECTURAS: Reg = hdp(0xd1);
pub const HDP_VARIOS: Reg = hdp(0xd3);
pub const HDP_BASE: Reg = hdp(0x40);
pub const HDP_BASE_ALTA: Reg = hdp(0x42);

// --- Interrupciones (OSSSYS) ---

pub const IH_CONTROL: Reg = ih(0x80);
pub const IH_BASE: Reg = ih(0x81);
pub const IH_BASE_ALTA: Reg = ih(0x82);
pub const IH_LECTURA: Reg = ih(0x83);
pub const IH_ESCRITURA: Reg = ih(0x84);
pub const IH_ESCRITURA_DIR_ALTA: Reg = ih(0x85);
pub const IH_ESCRITURA_DIR_BAJA: Reg = ih(0x86);
pub const IH_CAMPANA: Reg = ih(0x87);
pub const IH_ESTADO: Reg = ih(0xc2);
pub const IH_AJUSTES: Reg = ih(0x18c);

// --- Procesador de seguridad (MP0) y de energía (MP1) ---

const fn mp0(r: u32) -> Reg {
    Reg(Bloque::Mp0, 0, r)
}
const fn mp1(r: u32) -> Reg {
    Reg(Bloque::Mp1, 0, r)
}
pub const PSP_ORDEN: Reg = mp0(0x80);
pub const PSP_ESCRITURA: Reg = mp0(0x83);
pub const PSP_ANILLO_BAJA: Reg = mp0(0x85);
pub const PSP_ANILLO_ALTA: Reg = mp0(0x86);
pub const PSP_ANILLO_LARGO: Reg = mp0(0x87);
/// Distinto de cero cuando el sistema del PSP está en marcha.
pub const PSP_SISTEMA_VIVO: Reg = mp0(0x91);

pub const SMU_MENSAJE: Reg = mp1(0x282);
pub const SMU_ARGUMENTO: Reg = mp1(0x292);
pub const SMU_RESPUESTA: Reg = mp1(0x29a);
/// Segundo buzón de la SMU, el de los relojes de la pantalla.
pub const SMU_PANTALLA_MENSAJE: Reg = mp1(0x283);
pub const SMU_PANTALLA_ARGUMENTO: Reg = mp1(0x293);
pub const SMU_PANTALLA_RESPUESTA: Reg = mp1(0x29b);
/// Bits 1 y 2: en qué paso del apagado automático (GFXOFF) está el motor gráfico.
pub const GFXOFF_ESTADO: Reg = Reg(Bloque::Smuio, 0, 0xc8);

// --- Motor gráfico: estado, selección y configuración ---

pub const GRBM_CONTROL: Reg = gc0(0x0);
pub const GRBM_ESTADO2: Reg = gc0(0x2);
pub const GRBM_ESTADO: Reg = gc0(0x4);
pub const GRBM_ESTADO_SE0: Reg = gc0(0x5);
pub const GRBM_REINICIO: Reg = gc0(0x8);
/// Qué cola (tubería, microprocesador, VMID, cola) atienden los registros con copia por cola.
pub const GRBM_COLA: Reg = gc0(0x22);
/// Qué motor de sombreado y qué unidad atienden los registros con copia por unidad.
pub const GRBM_UNIDAD: Reg = gc1(0x2200);
pub const GRBM_UNIDAD_TODAS: u32 = 0xe000_0000;
pub const RB_APAGADOS_FABRICA: Reg = gc0(0x63d);
pub const RB_APAGADOS_AJUSTE: Reg = gc0(0x6df);
pub const CU_APAGADAS_FABRICA: Reg = gc0(0x26f);
pub const CU_APAGADAS_AJUSTE: Reg = gc0(0x270);
pub const REPARTO_DIRECCIONES: Reg = gc0(0x63e);
pub const SOMBREADOR_MEMORIA: Reg = gc0(0x30d);
pub const SOMBREADOR_VENTANAS: Reg = gc0(0x30a);
pub const GDS_BASE: Reg = gc0(0x1300);
pub const GWS_VMID: Reg = gc0(0x1320);
pub const OA_VMID: Reg = gc0(0x1330);
pub const SQ_ORDEN: Reg = gc0(0x37b);

// --- RLC ---

pub const RLC_CONTROL: Reg = gc1(0x4c00);
pub const RLC_ESTADO: Reg = gc1(0x4c04);
pub const RLC_MODO_SEGURO: Reg = gc1(0x4c05);
pub const RLC_ESTADO_GPM: Reg = gc1(0x4c40);
pub const RLC_RELOJ_GRUESO: Reg = gc1(0x4c49);
pub const RLC_RELOJ_GRUESO_3D: Reg = gc1(0x4cc5);
/// Qué compuertas finas de reloj quedan sin usar.
pub const RLC_RELOJ_FINO: Reg = gc1(0x4c48);
pub const RLC_RELOJ: Reg = gc1(0x5b31);
pub const RLC_SUENO_MEMORIA: Reg = gc1(0x4c06);
pub const RLC_APAGADO: Reg = gc1(0x4c43);
pub const RLC_SERIE_CU_OCUPADA: Reg = gc1(0x4c61);
pub const RLC_SERIE_RESTO_OCUPADA: Reg = gc1(0x4c62);
pub const RLC_MEDICION: Reg = gc1(0x4c71);
pub const RLC_GUARDAR_CONTROL: Reg = gc1(0x4c80);
pub const RLC_ESTADO_LIMPIO_BAJA: Reg = gc1(0x4ca2);
pub const RLC_ESTADO_LIMPIO_ALTA: Reg = gc1(0x4ca3);
pub const RLC_ESTADO_LIMPIO_LARGO: Reg = gc1(0x4ca4);

// --- CP de gráficos ---

pub const CP_CONTROL: Reg = gc0(0x1b6);
/// Detenidos CE, PFP y ME, en reinicio sus tuberías e inválidas sus cachés de instrucciones.
pub const CP_DETENIDO: u32 = 0x153f_0150;
pub const CP_ESTADO: Reg = gc0(0x1a0);
pub const CP_OCUPADO: Reg = gc0(0x19f);
pub const CP_ATASCO1: Reg = gc0(0x19d);
pub const CP_ATASCO2: Reg = gc0(0x19e);
pub const CP_ATASCO3: Reg = gc0(0x19c);
pub const CP_CPF_ESTADO: Reg = gc0(0x87);
pub const CP_CPF_OCUPADO: Reg = gc0(0x88);
pub const CP_CPF_ATASCO: Reg = gc0(0x89);
/// Compuertas de reloj del buscador de órdenes (CPF) y del procesador de cómputo (CPC).
pub const CPF_RELOJ: Reg = gc1(0x50b1);
pub const CPC_RELOJ: Reg = gc1(0x50b2);
/// En los dos: el reloj sigue corriendo aunque la pieza esté ociosa.
pub const RELOJ_SIN_COMPUERTAS: u32 = 0xe0ff_0000;
pub const CP_CPC_ESTADO: Reg = gc0(0x84);
pub const CP_CPC_OCUPADO: Reg = gc0(0x85);
pub const CP_CPC_ATASCO: Reg = gc0(0x86);
pub const CP_IB_BASE_BAJA: Reg = gc1(0x20cc);
pub const CP_IB_BASE_ALTA: Reg = gc1(0x20cd);
pub const CP_IB_LARGO: Reg = gc1(0x20ce);
pub const CP_ESPERA_ESCRITURA: Reg = gc0(0x1c1);
pub const CP_ANILLO_LECTURA: Reg = gc0(0x1c0);
pub const CP_ANILLO_BASE: Reg = gc0(0x1040);
pub const CP_ANILLO_CONTROL: Reg = gc0(0x1041);
pub const CP_ANILLO_LECTURA_DIR_BAJA: Reg = gc0(0x1043);
pub const CP_ANILLO_LECTURA_DIR_ALTA: Reg = gc0(0x1044);
pub const CP_ANILLO_ESCRITURA_DIR_BAJA: Reg = gc0(0x1046);
pub const CP_ANILLO_ESCRITURA_DIR_ALTA: Reg = gc0(0x1047);
pub const CP_APARATO: Reg = gc0(0x104b);
pub const CP_ANILLO_VMID: Reg = gc0(0x1051);
pub const CP_ANILLO_ESCRITURA: Reg = gc0(0x1054);
pub const CP_ANILLO_ESCRITURA_ALTA: Reg = gc0(0x1055);
pub const CP_ANILLO_CAMPANA: Reg = gc0(0x1059);
pub const CP_CAMPANA_DESDE: Reg = gc0(0x105a);
pub const CP_CAMPANA_HASTA: Reg = gc0(0x105b);
pub const CP_INTERRUPCIONES: Reg = gc0(0x106a);
/// Traducción de direcciones del CP de gráficos y del de cómputo: si vieron un
/// fallo o un reintento, y si se detuvieron por un fallo sin reintento.
pub const CPG_TRADUCCION_ESTADO: Reg = gc0(0x11b4);
pub const CPC_TRADUCCION_ESTADO: Reg = gc0(0x11b5);
pub const CPF_TRADUCCION_ESTADO: Reg = gc0(0x11b6);
pub const CPG_TRADUCCION_ERROR: Reg = gc0(0x105e);
pub const CPC_TRADUCCION_ERROR: Reg = gc0(0x105f);
/// Por dónde va el microcódigo de cada procesador de órdenes.
pub const PFP_INSTRUCCION: Reg = gc0(0x1a5);
pub const ME_INSTRUCCION: Reg = gc0(0x1a6);
pub const MEC_INSTRUCCION: Reg = gc0(0x1a8);
pub const CP_CONTEXTOS: Reg = gc0(0x10ae);
// Ajustes que pone el firmware de la máquina y se conservan (`foto`).
pub const CPC_SINCRONIA_RELOJ: Reg = gc0(0x1036);
pub const CPG_TRADUCCION_CONTROL: Reg = gc0(0x103c);
pub const CPC_TRADUCCION_CONTROL: Reg = gc0(0x103d);
pub const CPF_TRADUCCION_CONTROL: Reg = gc0(0x103e);
pub const CP_ENERGIA: Reg = gc0(0x1078);
pub const CP_SUENO_MEMORIA: Reg = gc0(0x1079);
pub const CP_AJUSTES: Reg = gc0(0x107f);
pub const CPF_AJUSTES: Reg = gc0(0x1080);
/// Umbrales de las memorias donde el buscador (CPF) deja lo que trae.
pub const CP_UMBRALES_BUSQUEDA: Reg = gc0(0x1bc);
pub const CP_UMBRALES_ORDENES: Reg = gc0(0x1bd);
pub const CP_UMBRALES_BUSQUEDA1: Reg = gc0(0x1d5);
pub const CP_UMBRALES_BUSQUEDA2: Reg = gc0(0x1d6);
pub const CP_UMBRALES_ESTADO: Reg = gc0(0x1d7);
pub const CP_UMBRALES_COLAS: Reg = gc0(0x1d8);
pub const CP_UMBRALES_ME: Reg = gc0(0x1d9);
pub const MEC_SONDEO_COLAS: Reg = gc0(0x1084);
pub const CP_ESPERAS1: Reg = gc0(0x10af);
pub const CP_ESPERAS2: Reg = gc0(0x10b0);
pub const SPI_PRIORIDAD: Reg = gc0(0x11c0);
pub const SPI_REPARTO_COMPUTO: Reg = gc0(0x11c9);
pub const SPI_AJUSTES: Reg = gc1(0x2440);
pub const SPI_AJUSTES1: Reg = gc1(0x2441);
pub const SPI_AJUSTES2: Reg = gc1(0x2442);
pub const SQ_AJUSTES: Reg = gc0(0x300);
pub const TCP_AJUSTES: Reg = gc0(0xb05);
pub const CP_ANILLO_BASE_ALTA: Reg = gc0(0x10b1);
/// Campo de índice de campana, en los registros del CP y del SDMA (índice << 2).
pub const CAMPANA_INDICE: u32 = 0x0fff_fffc;
pub const CP_CAMPANA_ACTIVA: u32 = 1 << 30;

// --- CP de cómputo (MEC) ---

pub const MEC_CONTROL: Reg = gc0(0x8d);
/// Detenidos ME1 y ME2, en reinicio sus tuberías e inválida su caché de instrucciones.
pub const MEC_DETENIDO: u32 = 0x503f_0010;
pub const MEC_CAMPANA_DESDE: Reg = gc0(0x105c);
pub const MEC_CAMPANA_HASTA: Reg = gc0(0x105d);
pub const MEC_SONDEO: Reg = gc0(0x1083);
pub const MEC_INTERRUPCIONES: Reg = gc0(0x1085);
pub const MEC_ESTADO_COLAS: Reg = gc0(0x10b8);
/// Últimas cabeceras de paquete que vio el MEC (una por lectura).
pub const MEC_CABECERAS: Reg = gc0(0x8e);
pub const MEC_INICIO: Reg = gc0(0x10a6);
pub const MEC_INICIO_INTERRUPCION: Reg = gc0(0x10ab);
pub const MEC_INTERRUPCIONES_NEGADAS: Reg = gc0(0x10bd);
pub const MEC_CODIGO_BASE: Reg = gc0(0x10b9);
pub const MEC_CODIGO_BASE_ALTA: Reg = gc0(0x10ba);
pub const MEC_CODIGO_CONTROL: Reg = gc0(0x10bb);
pub const MEC_PRIORIDAD_CUENTAS: Reg = gc0(0x1099);
pub const MEC_PRIORIDAD: Reg = gc0(0x109a);
/// Con copia por tubería: reparto de su memoria de órdenes, qué hace y cómo traduce.
pub const TUBERIA_REPARTO_COLA: Reg = gc0(0x1240);
/// Bits 0 a 4, en qué va la tubería (0, libre); 5 a 7, su cola; 8 a 15, colas con
/// trabajo; con el bit 31 toma como estado los bits 20 a 24.
pub const TUBERIA_ESTADO: Reg = gc0(0x1241);
/// Suelta en los sombreadores la cola elegida en `GRBM_COLA`.
pub const SPI_COLA_REINICIO: Reg = gc0(0x11db);
pub const TUBERIA_TRADUCCION: Reg = gc0(0x1242);
pub const COLA_MQD_BASE: Reg = gc0(0x1245);
pub const COLA_MQD_BASE_ALTA: Reg = gc0(0x1246);
pub const COLA_ACTIVA: Reg = gc0(0x1247);
pub const COLA_VMID: Reg = gc0(0x1248);
pub const COLA_PERSISTENTE: Reg = gc0(0x1249);
pub const COLA_TURNO: Reg = gc0(0x124c);
pub const COLA_BASE: Reg = gc0(0x124d);
pub const COLA_BASE_ALTA: Reg = gc0(0x124e);
pub const COLA_LECTURA: Reg = gc0(0x124f);
pub const COLA_LECTURA_DIR_BAJA: Reg = gc0(0x1250);
pub const COLA_LECTURA_DIR_ALTA: Reg = gc0(0x1251);
pub const COLA_ESCRITURA_DIR_BAJA: Reg = gc0(0x1252);
pub const COLA_ESCRITURA_DIR_ALTA: Reg = gc0(0x1253);
pub const COLA_CAMPANA: Reg = gc0(0x1254);
pub const COLA_CONTROL: Reg = gc0(0x1256);
pub const COLA_IB_CONTROL: Reg = gc0(0x125a);
pub const COLA_IQ_RELOJ: Reg = gc0(0x125b);
pub const COLA_SACAR: Reg = gc0(0x125d);
pub const COLA_ESTADO: Reg = gc0(0x1265);
pub const COLA_MQD_CONTROL: Reg = gc0(0x1267);
pub const COLA_ESTADO1: Reg = gc0(0x1268);
pub const COLA_EOP_BASE: Reg = gc0(0x126a);
pub const COLA_EOP_BASE_ALTA: Reg = gc0(0x126b);
pub const COLA_EOP_CONTROL: Reg = gc0(0x126c);
pub const COLA_EOP_LECTURA: Reg = gc0(0x126d);
pub const COLA_EOP_ESCRITURA: Reg = gc0(0x126e);
pub const COLA_EOP_SUCESOS: Reg = gc0(0x126f);
pub const COLA_EOP_ESCRITURA_MEMORIA: Reg = gc0(0x1279);
pub const COLA_ERROR: Reg = gc0(0x1278);
pub const COLA_ESCRITURA: Reg = gc0(0x127b);
pub const COLA_ESCRITURA_ALTA: Reg = gc0(0x127c);

// --- SDMA ---

pub const SDMA_CONTROL: Reg = sdma(0x1c);
pub const SDMA_ESPERA_SEMAFORO: Reg = sdma(0x21);
pub const SDMA_ESTADO: Reg = sdma(0x25);
pub const SDMA_ESTADO1: Reg = sdma(0x26);
pub const SDMA_ESTADO2: Reg = sdma(0x38);
pub const SDMA_PROCESADOR: Reg = sdma(0x2a);
pub const SDMA_TRADUCCION_PLAZO: Reg = sdma(0x47);
pub const SDMA_ANILLO_CONTROL: Reg = sdma(0x80);
pub const SDMA_ANILLO_BASE: Reg = sdma(0x81);
pub const SDMA_ANILLO_BASE_ALTA: Reg = sdma(0x82);
pub const SDMA_ANILLO_LECTURA: Reg = sdma(0x83);
pub const SDMA_ANILLO_LECTURA_ALTA: Reg = sdma(0x84);
pub const SDMA_ANILLO_ESCRITURA: Reg = sdma(0x85);
pub const SDMA_ANILLO_ESCRITURA_ALTA: Reg = sdma(0x86);
pub const SDMA_ANILLO_SONDEO: Reg = sdma(0x87);
pub const SDMA_ANILLO_LECTURA_DIR_ALTA: Reg = sdma(0x88);
pub const SDMA_ANILLO_LECTURA_DIR_BAJA: Reg = sdma(0x89);
pub const SDMA_IB_CONTROL: Reg = sdma(0x8a);
pub const SDMA_IB_LECTURA: Reg = sdma(0x8b);
pub const SDMA_IB_BASE_BAJA: Reg = sdma(0x8d);
pub const SDMA_IB_BASE_ALTA: Reg = sdma(0x8e);
pub const SDMA_IB_LARGO: Reg = sdma(0x8f);
pub const SDMA_CONTEXTO: Reg = sdma(0x91);
pub const SDMA_CAMPANA: Reg = sdma(0x92);
pub const SDMA_CAMPANA_INDICE: Reg = sdma(0xab);
pub const SDMA_ANILLO_ESCRITURA_DIR_ALTA: Reg = sdma(0xb2);
pub const SDMA_ANILLO_ESCRITURA_DIR_BAJA: Reg = sdma(0xb3);
pub const SDMA_PUNTERO_MENOR: Reg = sdma(0xb5);

/// Un valor de fábrica corregido: registro, bits que se fijan y su valor.
pub type Dorado = (Reg, u32, u32);

/// Valores que AMD da para el GC 9.3 (los de reinicio no son los correctos).
pub const DORADOS_GC: &[Dorado] = &[
    (gc0(0x680), 0xfffd_f3cf, 0x0001_4104),  // CB_HW_CONTROL
    (gc0(0x682), 0xff7f_ffff, 0x0a00_0000),  // CB_HW_CONTROL_2
    (gc0(0x60d), 0xf00f_ffff, 0x0000_0400),  // DB_DEBUG2
    (gc0(0x63e), 0xf3e7_77ff, 0x2400_0042),  // GB_ADDR_CONFIG
    (gc0(0x642), 0xf3e7_77ff, 0x2400_0042),  // GB_ADDR_CONFIG_READ
    (gc0(0x2fc), 0x3fff_ffff, 0x0000_0001),  // PA_SC_ENHANCE
    (gc0(0x2fd), 0xffff_ffff, 0x0404_0000),  // PA_SC_ENHANCE_1
    (gc1(0x2281), 0x0000_ff0f, 0x0000_0000), // PA_SC_LINE_STIPPLE_STATE
    (gc0(0x542), 0xffff_feef, 0x010b_0000),  // TA_CNTL_AUX
    (gc0(0xb04), 0xffff_ffff, 0x0000_0000),  // TCP_CHAN_STEER_HI
    (gc0(0xb03), 0xffff_ffff, 0x0000_3120),  // TCP_CHAN_STEER_LO
    (gc0(0x70c), 0xffff_ffff, 0x0000_cccc),  // GCEA_PROBE_MAP
];

/// Valores que AMD da para el SDMA 4.1.2.
pub const DORADOS_SDMA: &[Dorado] = &[
    (sdma(0x1d), 0xfe93_1f07, 0x0283_1f07),  // CHICKEN_BITS
    (sdma(0x1b), 0xffff_ffff, 0x3f00_0100),  // CLK_CTRL
    (sdma(0x1e), 0x0018_773f, 0x0000_0002),  // GB_ADDR_CONFIG
    (sdma(0x1f), 0x0018_773f, 0x0000_0002),  // GB_ADDR_CONFIG_READ
    (sdma(0x87), 0xffff_fff7, 0x0040_3000),  // GFX_RB_WPTR_POLL_CNTL
    (sdma(0x1a), 0x003f_ff07, 0x4000_0051),  // POWER_CNTL
    (sdma(0x147), 0xffff_fff7, 0x0040_3000), // RLC0_RB_WPTR_POLL_CNTL
    (sdma(0x1a7), 0xffff_fff7, 0x0040_3000), // RLC1_RB_WPTR_POLL_CNTL
    (sdma(0x48), 0x0000_03ff, 0x0000_03e0),  // UTCL1_PAGE
    (sdma(0x3d), 0xfc00_0000, 0x03fb_e1fe),  // UTCL1_WATERMK
];

pub fn aplicar_dorados(regs: &dyn Registros, lista: &[Dorado]) {
    for &(reg, mascara, valor) in lista {
        if mascara == u32::MAX {
            reg.escribir(regs, valor);
        } else {
            reg.cambiar(regs, mascara, valor);
        }
    }
}

/// Lleva a la memoria lo que el procesador escribió, en la de video y en la del sistema.
pub fn vaciar_hdp(regs: &dyn Registros) {
    // Vacía también los búferes de escritura combinada del procesador.
    fence(Ordering::SeqCst);
    HDP_VACIAR.escribir(regs, 0);
    HDP_VACIAR.leer(regs);
}

/// Descarta lo que el HDP leyó antes de que la gráfica escribiera.
pub fn invalidar_hdp(regs: &dyn Registros) {
    HDP_INVALIDAR_LECTURAS.escribir(regs, 1);
    HDP_INVALIDAR_LECTURAS.leer(regs);
    fence(Ordering::SeqCst);
}

fn lugar<T>(b: &dyn Bufer, desde: usize) -> *mut T {
    let t = core::mem::size_of::<T>();
    assert!(desde % t == 0 && desde + t <= b.largo(), "fuera del búfer: {desde:#x} de {:#x}", b.largo());
    // SAFETY: el desplazamiento cabe en el búfer, comprobado arriba.
    unsafe { b.puntero().add(desde).cast() }
}

pub fn poner32(b: &dyn Bufer, desde: usize, valor: u32) {
    // SAFETY: `lugar` da una dirección alineada y dentro del búfer.
    unsafe { lugar::<u32>(b, desde).write_volatile(valor) }
}

pub fn sacar32(b: &dyn Bufer, desde: usize) -> u32 {
    // SAFETY: `lugar` da una dirección alineada y dentro del búfer.
    unsafe { lugar::<u32>(b, desde).read_volatile() }
}

pub fn poner64(b: &dyn Bufer, desde: usize, valor: u64) {
    // SAFETY: `lugar` da una dirección alineada y dentro del búfer.
    unsafe { lugar::<u64>(b, desde).write_volatile(valor) }
}

pub fn sacar64(b: &dyn Bufer, desde: usize) -> u64 {
    // SAFETY: `lugar` da una dirección alineada y dentro del búfer.
    unsafe { lugar::<u64>(b, desde).read_volatile() }
}

/// Copia `datos` por palabras de 32 bits; el sobrante de la última va en cero.
pub fn poner_bytes(b: &dyn Bufer, desde: usize, datos: &[u8]) {
    for (i, trozo) in datos.chunks(4).enumerate() {
        let mut p = [0u8; 4];
        p[..trozo.len()].copy_from_slice(trozo);
        poner32(b, desde + i * 4, u32::from_le_bytes(p));
    }
}

pub fn limpiar(b: &dyn Bufer, desde: usize, largo: usize) {
    for i in (desde..desde + largo).step_by(4) {
        poner32(b, i, 0);
    }
}
