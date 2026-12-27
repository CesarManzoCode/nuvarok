//! Lo que la parte gráfica necesita antes de recibir órdenes: valores de
//! fábrica, direccionado de memoria, modos de mosaico, reparto del rasterizado
//! entre los bloques de salida presentes, apertura de memoria de cada contexto
//! y aislamiento del GDS (`gfx_v{6,7,8}_0.c`, `constants_init` y `setup_rb`).
//! Los datos están en `fabrica_datos`.

use controlador::Fallo;

use crate::chip::{Chip, Dce, Familia};
use crate::fabrica_datos as datos;
use crate::memoria::Gmc;
use crate::mmio::Mmio;

const GRBM_CNTL: u32 = 0x2000;
const GB_ADDR_CONFIG: u32 = 0x263e;
const HDP_ADDR_CONFIG: u32 = 0x0bd2;
const DMIF_ADDR_CONFIG: u32 = 0x02f5;
const DMA_TILING_CONFIG: u32 = 0x342e;
/// Del primer motor DMA al segundo.
const DMA1: u32 = 0x200;
const MC_ARB_RAMCFG: u32 = 0x09d8;
const GB_TILE_MODE0: u32 = 0x2644;
const GB_MACROTILE_MODE0: u32 = 0x2664;
const CC_RB_BACKEND_DISABLE: u32 = 0x263d;
const GC_USER_RB_BACKEND_DISABLE: u32 = 0x26df;
pub const PA_SC_RASTER_CONFIG: u32 = 0xa0d4;
const PA_SC_RASTER_CONFIG_1: u32 = 0xa0d5;
const SRBM_GFX_CNTL: u32 = 0x0391;
const SH_MEM_BASES: u32 = 0x230a;
const SH_MEM_APE1_BASE: u32 = 0x230b;
const SH_MEM_APE1_LIMIT: u32 = 0x230c;
const SH_MEM_CONFIG: u32 = 0x230d;
const SH_STATIC_MEM_CONFIG: u32 = 0x2581;
const GDS_VMID0_BASE: u32 = 0x3300;
const GDS_GWS_VMID0: u32 = 0x3320;
const GDS_OA_VMID0: u32 = 0x3330;

/// Todos los bloques, arreglos e instancias a la vez.
pub const A_TODOS: u32 = 1 << 29 | 1 << 30 | 1 << 31;

/// Cuántos bloques tiene el chip.
#[derive(Clone, Copy, Debug)]
pub struct Configuracion {
    /// Motores de sombreadores.
    pub motores: u32,
    pub arreglos_por_motor: u32,
    pub salidas_por_motor: u32,
    /// Cola de primitivas de atrás del rasterizador.
    cola_de_atras: u32,
    /// El valor de fábrica de `GB_ADDR_CONFIG`.
    direccionado: u32,
}

/// `del_bios`: motores, arreglos y salidas que dice la tabla `GFX_Info`, que es
/// la fuente en Polaris.
pub fn configuracion(chip: Chip, del_bios: Option<(u32, u32, u32)>) -> Result<Configuracion, Fallo> {
    const BONAIRE: u32 = 0x1201_0001;
    const TONGA: u32 = 0x2201_1003;
    const CARRIZO: u32 = 0x2201_0001;
    let (motores, arreglos_por_motor, salidas_por_motor, cola_de_atras, direccionado) = match chip {
        Chip::Tahiti => (2, 2, 4, 0x100, 0x1201_1003),
        Chip::Pitcairn => (2, 2, 4, 0x100, 0x1201_1003),
        Chip::Verde => (1, 2, 4, 0x40, 0x1201_0002),
        Chip::Oland => (1, 1, 2, 0x40, 0x1201_0002),
        Chip::Hainan => (1, 1, 1, 0x40, 0x0201_0001),
        Chip::Bonaire => (2, 1, 2, 0x100, BONAIRE),
        Chip::Hawaii => (4, 1, 4, 0x100, 0x1201_1003),
        Chip::Kaveri => (1, 1, 2, 0x100, BONAIRE),
        Chip::Kabini | Chip::Mullins => (1, 1, 1, 0x100, BONAIRE),
        Chip::Topaz => (1, 1, 2, 0x100, 0x2201_0001),
        Chip::Fiji => (4, 1, 4, 0x100, TONGA),
        Chip::Tonga => (4, 1, 2, 0x100, TONGA),
        Chip::Carrizo => (1, 1, 2, 0x100, CARRIZO),
        Chip::Stoney => (1, 1, 1, 0x100, CARRIZO),
        Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM => {
            let Some((se, sh, rb)) = del_bios else {
                return Err(Fallo::protocolo("el BIOS no trae la tabla GFX_Info, que dice cuántos bloques hay"));
            };
            if !matches!(se, 1 | 2 | 4) || !matches!(sh, 1 | 2) || !(1..=4).contains(&rb) {
                return Err(Fallo::protocolo(alloc::format!("GFX_Info imposible: {se} motores, {sh} arreglos, {rb} salidas")));
            }
            let direccionado = if matches!(chip, Chip::Polaris11 | Chip::Polaris12) { 0x2201_1002 } else { TONGA };
            (se, sh, rb, 0x100, direccionado)
        }
    };
    Ok(Configuracion { motores, arreglos_por_motor, salidas_por_motor, cola_de_atras, direccionado })
}

/// `GRBM_GFX_INDEX`: a quién van las escrituras siguientes.
fn indice_grbm(familia: Familia) -> u32 {
    if familia == Familia::Si { 0x200b } else { 0xc200 }
}

/// El tamaño de fila de la memoria, en el formato de `GB_ADDR_CONFIG` (0: 1 KiB,
/// 1: 2 KiB, 2: 4 KiB). En las gráficas integradas se toma 1 KiB.
fn fila(m: &Mmio, chip: Chip) -> u32 {
    if chip.integrada() {
        return 0;
    }
    let columnas = m.leer(MC_ARB_RAMCFG) >> 6 & 3;
    let kib = ((4u32 << (8 + columnas)) / 1024).min(4);
    match kib {
        1 => 0,
        2 => 1,
        _ => 2,
    }
}

fn valores_de_fabrica(m: &Mmio, chip: Chip) {
    m.escribir(indice_grbm(chip.familia()), A_TODOS);
    for tabla in datos::fabrica(chip) {
        for &(registro, quitar, poner) in *tabla {
            if quitar == u32::MAX {
                m.escribir(registro, poner);
            } else {
                m.cambiar(registro, quitar, poner);
            }
        }
    }
}

fn modos_de_mosaico(m: &Mmio, chip: Chip, fila: u32) {
    let mosaico = datos::mosaico(chip);
    // `ADDR_SURF_TILE_SPLIT_1KB` es 4; 2 y 4 KiB siguen.
    let corte = (4 + fila) << datos::TILE_SPLIT;
    for (n, &modo) in mosaico.modos.iter().enumerate() {
        let valor = if mosaico.con_fila & 1 << n != 0 { modo | corte } else { modo };
        m.escribir(GB_TILE_MODE0 + n as u32, valor);
    }
    if chip.familia() != Familia::Si {
        for (n, &modo) in mosaico.macro_modos.iter().enumerate() {
            m.escribir(GB_MACROTILE_MODE0 + n as u32, modo);
        }
    }
}

/// El reparto entre las salidas que quedaron: las que la fábrica apagó no
/// pueden recibir píxeles.
fn rasterizado(m: &Mmio, chip: Chip, c: &Configuracion) {
    let familia = chip.familia();
    let indice = indice_grbm(familia);
    let por_arreglo = (c.salidas_por_motor / c.arreglos_por_motor).max(1);
    let mut presentes = 0u32;
    for motor in 0..c.motores {
        for arreglo in 0..c.arreglos_por_motor {
            m.escribir(indice, 1 << 30 | motor << 16 | arreglo << 8);
            let apagadas = (m.leer(CC_RB_BACKEND_DISABLE) | m.leer(GC_USER_RB_BACKEND_DISABLE)) >> 16;
            let quedan = !apagadas & ((1 << por_arreglo) - 1);
            presentes |= quedan << ((motor * c.arreglos_por_motor + arreglo) * por_arreglo);
        }
    }
    m.escribir(indice, A_TODOS);

    let (config, mut config_1) = datos::rasterizado(chip);
    let total = (c.salidas_por_motor * c.motores).min(16);
    if presentes == 0 || presentes.count_ones() >= total {
        m.escribir(PA_SC_RASTER_CONFIG, config);
        if familia != Familia::Si {
            m.escribir(PA_SC_RASTER_CONFIG_1, config_1);
        }
        return;
    }
    let motores = c.motores.max(1);
    let por_motor = (total / motores).max(1);
    let por_empaquetador = (por_motor / c.arreglos_por_motor.max(1)).clamp(1, 2);
    let salidas_de = |motor: u32| ((1u32 << por_motor) - 1) << (motor * por_motor) & presentes;
    // Los pares de motores (solo con cuatro).
    if motores > 2 {
        let primero = salidas_de(0) | salidas_de(1);
        let segundo = salidas_de(2) | salidas_de(3);
        if primero == 0 || segundo == 0 {
            config_1 &= !3;
            config_1 |= if primero == 0 { 3 } else { 0 };
        }
    }
    for motor in 0..motores {
        let mut v = config;
        let par = motor / 2 * 2;
        if motores > 1 && (salidas_de(par) == 0 || salidas_de(par + 1) == 0) {
            v &= !(3 << 24);
            v |= if salidas_de(par) == 0 { 3 << 24 } else { 0 };
        }
        let empaquetador_0 = (((1u32 << por_empaquetador) - 1) << (motor * por_motor)) & presentes;
        let empaquetador_1 = (((1u32 << por_empaquetador) - 1) << (motor * por_motor + por_empaquetador)) & presentes;
        if por_motor > 2 && (empaquetador_0 == 0 || empaquetador_1 == 0) {
            v &= !(3 << 8);
            v |= if empaquetador_0 == 0 { 3 << 8 } else { 0 };
        }
        // Las dos salidas de cada empaquetador.
        let par_de_salidas = |v: &mut u32, desde: u32, campo: u32| {
            let primera = 1u32 << desde & presentes;
            let segunda = 2u32 << desde & presentes;
            if primera == 0 || segunda == 0 {
                *v &= !(3 << campo);
                *v |= if primera == 0 { 3 << campo } else { 0 };
            }
        };
        if por_motor >= 2 {
            par_de_salidas(&mut v, motor * por_motor, 0);
        }
        if por_motor > 2 {
            par_de_salidas(&mut v, motor * por_motor + por_empaquetador, 2);
        }
        m.escribir(indice, 1 << 29 | 1 << 30 | motor << 16);
        m.escribir(PA_SC_RASTER_CONFIG, v);
        if familia != Familia::Si {
            m.escribir(PA_SC_RASTER_CONFIG_1, config_1);
        }
    }
    m.escribir(indice, A_TODOS);
}

/// La apertura de memoria de los 16 contextos (Sea Islands en adelante):
/// accesos sin alinear, sin segunda apertura, y sin caché para los programas.
/// Ningún contexto de programa alcanza el GDS.
fn contextos(m: &Mmio, familia: Familia) {
    // Los campos se corrieron un bit en Volcanic Islands; `MTYPE` 1 es sin
    // caché y 3 sin caché ni coherencia.
    let (alinear, tipo, tipo_de_apertura) = if familia == Familia::Vi { (3 << 3, 5, 8) } else { (3 << 2, 4, 7) };
    for vmid in 0..16u32 {
        m.escribir(SRBM_GFX_CNTL, vmid << 4);
        let del_contexto = if vmid == 0 && familia == Familia::Vi { 3 } else { 1 };
        m.escribir(SH_MEM_CONFIG, alinear | del_contexto << tipo | 3 << tipo_de_apertura);
        m.escribir(SH_MEM_APE1_BASE, 1);
        m.escribir(SH_MEM_APE1_LIMIT, 0);
        m.escribir(SH_MEM_BASES, 0);
    }
    m.escribir(SRBM_GFX_CNTL, 0);
    for vmid in 1..16u32 {
        m.escribir(GDS_VMID0_BASE + 2 * vmid, 0);
        m.escribir(GDS_VMID0_BASE + 2 * vmid + 1, 0);
        m.escribir(GDS_GWS_VMID0 + vmid, 0);
        m.escribir(GDS_OA_VMID0 + vmid, 0);
    }
}

fn generales(m: &Mmio, chip: Chip, c: &Configuracion) {
    let familia = chip.familia();
    // `PA_SC_FIFO_SIZE`: adelante, atrás, Z jerárquica y Z temprana.
    m.escribir(0x22f3, 0x20 | c.cola_de_atras << 6 | 0x30 << 15 | 0x130 << 23);
    m.escribir(0x244f, 4); // SPI_CONFIG_CNTL_1: VTX_DONE_DELAY
    m.escribir(0x2300, 0); // SQ_CONFIG
    m.escribir(0x22c9, 4095 | 255 << 16); // PA_SC_FORCE_EOV_MAX_CNTS
    m.escribir(0x2231, 2 | 3 << 6); // VGT_CACHE_INVALIDATION
    m.escribir(0x2235, 16); // VGT_GS_VERTEX_REUSE
    m.escribir(0x2285, 1 | 3 << 1); // PA_CL_ENHANCE
    match familia {
        Familia::Si => {
            m.escribir(0x21d8, 0x16 | 0x2b << 8); // CP_QUEUE_THRESHOLDS
            m.escribir(0x21d9, 0x30 | 0x60 << 8); // CP_MEQ_THRESHOLDS
            m.escribir(0x225d, 1); // VGT_NUM_INSTANCES
            m.escribir(0x21ff, 0); // CP_PERFMON_CNTL
            m.escribir(0x22c4, 0); // PA_SC_LINE_STIPPLE_STATE
        }
        Familia::Ci | Familia::Vi => {
            m.escribir(0xc24d, 1); // VGT_NUM_INSTANCES
            m.escribir(0xd808, 0); // CP_PERFMON_CNTL
            m.escribir(0xc281, 0); // PA_SC_LINE_STIPPLE_STATE
            // SPI_ARB_PRIORITY: el mismo orden en los cuatro grupos.
            m.cambiar(0x31c0, 0xfff, 2 | 2 << 3 | 2 << 6 | 2 << 9);
            // Disposición del espacio privado de los sombreadores.
            m.escribir(SH_STATIC_MEM_CONFIG, 1 | 1 << 1 | 3 << 3);
        }
    }
    if familia == Familia::Ci {
        m.escribir(0x21d9, 0x30 | 0x60 << 8); // CP_MEQ_THRESHOLDS
        m.escribir(0x2418, 0x20); // SX_DEBUG_1
        m.escribir(0x2542, 0x1_0000); // TA_CNTL_AUX
        m.cambiar(0x2440, 0, 0x0300_0000); // SPI_CONFIG_CNTL
        m.escribir(0x260c, 0); // DB_DEBUG
        m.cambiar(0x260d, 0xf00f_ffff, 0x400); // DB_DEBUG2
        m.cambiar(0x260e, 0x0002_021c, 0x0002_0200); // DB_DEBUG3
        m.cambiar(0x2684, 0x1_0000, 0x1_8208); // CB_HW_CONTROL
        m.escribir(0x22fc, 1); // PA_SC_ENHANCE
    }
}

/// Pone los valores de fábrica y deja la parte gráfica lista para encender sus
/// colas. Con ellas detenidas. Sin `c` (no se sabe cuántos bloques hay) solo van
/// los de fábrica.
pub fn preparar(gmc: &Gmc, chip: Chip, c: Option<&Configuracion>) {
    let (m, familia) = (&gmc.mmio, chip.familia());
    valores_de_fabrica(m, chip);
    m.escribir(indice_grbm(familia), A_TODOS);
    m.escribir(GRBM_CNTL, 0xff);
    let Some(c) = c else { return };

    let fila = fila(m, chip);
    let mut direccionado = c.direccionado & !(3 << 28) | fila << 28;
    if familia == Familia::Si {
        direccionado &= !(3 << 12);
        if c.motores == 2 {
            direccionado |= 1 << 12;
        }
    }
    m.escribir(GB_ADDR_CONFIG, direccionado);
    m.escribir(HDP_ADDR_CONFIG, direccionado);
    // `DMIF_ADDR_CALC` cambió de lugar en DCE 10.
    if let Some(dce) = chip.dce() {
        m.escribir(if dce >= Dce::V10 { 0x0303 } else { 0x0300 }, direccionado);
    }
    if familia == Familia::Si {
        m.escribir(DMIF_ADDR_CONFIG, direccionado);
        m.escribir(DMA_TILING_CONFIG, direccionado);
        m.escribir(DMA_TILING_CONFIG + DMA1, direccionado);
    }
    modos_de_mosaico(m, chip, fila);
    rasterizado(m, chip, c);
    generales(m, chip, c);
    if familia != Familia::Si {
        contextos(m, familia);
    }
    m.escribir(indice_grbm(familia), A_TODOS);
}

/// El reparto que quedó en el primer motor, que es el que va en el estado
/// limpio.
pub fn reparto(gmc: &Gmc, chip: Chip) -> (u32, u32) {
    let (m, familia) = (&gmc.mmio, chip.familia());
    let indice = indice_grbm(familia);
    m.escribir(indice, 1 << 30);
    let valores =
        (m.leer(PA_SC_RASTER_CONFIG), if familia == Familia::Si { 0 } else { m.leer(PA_SC_RASTER_CONFIG_1) });
    m.escribir(indice, A_TODOS);
    valores
}
