//! Registros del ACP, como desplazamientos en el BAR 0. Los que cambian de
//! sitio entre generaciones están en `chip`.

// --- Traducción de direcciones del DMA (ATU) ----------------------------------------------
pub const ATU_PAGINA_GRUPO_1: usize = 0x0c00;
pub const ATU_BASE_GRUPO_1: usize = 0x0c04;
pub const ATU_CTRL: usize = 0x0c40;
/// El grupo de SoundWire: su tabla empieza `SDW_TABLA` bytes dentro de la de
/// los demás y se ve en otra ventana.
pub const ATU_PAGINA_GRUPO_2: usize = 0x0c0c;
pub const ATU_BASE_GRUPO_2: usize = 0x0c08;
pub const SDW_TABLA: usize = 0x400;
pub const VENTANA_DMA_2: u32 = 0x0480_0000;
/// Páginas de 4 KiB en `ATU_PAGINA_GRUPO_*`.
pub const ATU_PAGINAS_4K: u32 = 0x2;
/// La base de un grupo y la mitad alta de cada entrada llevan este bit.
pub const ATU_VALIDA: u32 = 1 << 31;
/// Donde empieza, para el DMA del ACP, lo que traduce la tabla.
pub const VENTANA_DMA: u32 = 0x0400_0000;

// --- Control --------------------------------------------------------------------------------
pub const SOFT_RESET: usize = 0x1000;
/// El reinicio terminó.
pub const SOFT_RESET_HECHO: u32 = 0x0001_0001;
pub const CONTROL: usize = 0x1004;
/// Apagado de relojes del DSP (6.3 y 7.x).
pub const ZSC_DSP_CTRL: usize = 0x1014;
/// Permiso de despertar al equipo (7.x).
pub const PME_EN: usize = 0x1400;

/// La tabla de traducción vive en los registros de trabajo.
pub const SCRATCH_0: usize = 0x1_0000;

// --- TDM / I²S ------------------------------------------------------------------------------
/// Bit 0 de `IRER` e `ITER`: el sentido anda.
pub const TDM_ANDA: u32 = 1;
/// Bit 1 de `IRER` e `ITER`: tramas TDM según `*FRMT`.
pub const TDM_MODO: u32 = 1 << 1;
/// Bits 3..5: ancho de la muestra.
pub const TDM_ANCHO: u32 = 0x38;
pub const TDM_ANCHO_16: u32 = 0x2 << 3;
pub const TDM_ANCHO_32: u32 = 0x5 << 3;
/// `MSTRCLKGEN`: el ACP pone los relojes. Bits 2..: relojes de bit por trama;
/// después, el divisor del reloj de bit.
pub const RELOJ_AMO: u32 = 1;

// --- Micrófonos digitales (PDM) -------------------------------------------------------------
pub const PDM_ENABLE: usize = 0x2c04;
pub const PDM_DMA_ENABLE: usize = 0x2c08;
/// El DMA de PDM está en marcha.
pub const PDM_DMA_ANDANDO: u32 = 0x2;
pub const PDM_RING_ADDR: usize = 0x2c0c;
pub const PDM_RING_SIZE: usize = 0x2c10;
pub const PDM_POS_ALTA: usize = 0x2c18;
pub const PDM_POS_BAJA: usize = 0x2c1c;
pub const PDM_WATERMARK: usize = 0x2c20;
pub const PDM_FIFO_FLUSH: usize = 0x2c24;
/// 0, 1 o 2: dos, cuatro o seis canales.
pub const PDM_CANALES: usize = 0x2c28;
pub const PDM_DIEZMADO: usize = 0x2c2c;
/// Diezmado por 64.
pub const PDM_DIEZMADO_64: u32 = 0x2;
/// Bits 3..4: ganancia.
pub const PDM_MISC: usize = 0x2c5c;
pub const PDM_GANANCIA: u32 = 0x18;
pub const PDM_RELOJ: usize = 0x2c60;
pub const PDM_RELOJ_NORMAL: u32 = 0x7;

// --- Un sentido de un enlace I²S, desde su base ---------------------------------------------
pub const DMA_ANILLO_DIR: usize = 0x00;
pub const DMA_ANILLO_LARGO: usize = 0x04;
pub const DMA_FIFO_DIR: usize = 0x0c;
pub const DMA_FIFO_LARGO: usize = 0x10;
pub const DMA_RAFAGA: usize = 0x14;
pub const DMA_POS_ALTA: usize = 0x18;
pub const DMA_POS_BAJA: usize = 0x1c;
pub const DMA_MARCA: usize = 0x20;
