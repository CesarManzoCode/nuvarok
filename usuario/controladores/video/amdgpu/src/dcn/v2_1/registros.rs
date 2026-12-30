//! Direcciones y campos del motor de pantalla DCN 2.1. Cada dirección es el
//! desplazamiento dentro de su segmento; la base la pone `Registros` con la
//! tabla de descubrimiento. Lo que se repite por instancia lleva su paso.

use crate::dcn::generacion::Generacion;
pub use crate::dcn::tabla::Sitio;
use crate::dcn::vista::TAL_CUAL;
use crate::interfaz::{Bloque, Registros, R};

/// Una `Falla` con su texto armado.
macro_rules! falla {
    ($($t:tt)*) => { crate::interfaz::Falla::nueva(alloc::format!($($t)*)) };
}
pub(super) use falla;

/// Segmento de los relojes de pantalla (DCCG).
pub const SEG_RELOJES: usize = 1;
/// Segmento del resto del motor de pantalla.
pub const SEG_PANTALLA: usize = 2;

/// Acceso corto a los registros de pantalla: `l`, `e`, `c` para el segmento
/// general y `lr`, `er`, `cr` para el de los relojes, con las direcciones de
/// DCN 2.1 en todas las versiones; `lx`, `ex`, `cx` para los que la 2.1 no
/// tiene (`generacion`).
#[derive(Clone, Copy)]
pub struct Puerto<'a> {
    pub regs: &'a dyn Registros,
    pub g: &'a Generacion,
}

impl<'a> Puerto<'a> {
    pub fn nuevo(regs: &'a dyn Registros) -> Puerto<'a> {
        Puerto { regs, g: regs.generacion() }
    }
    pub fn l(&self, r: u32) -> u32 {
        self.regs.leer(Bloque::Dmu, SEG_PANTALLA, r)
    }
    pub fn e(&self, r: u32, v: u32) {
        self.regs.escribir(Bloque::Dmu, SEG_PANTALLA, r, v);
    }
    pub fn c(&self, r: u32, mascara: u32, v: u32) {
        self.regs.cambiar(Bloque::Dmu, SEG_PANTALLA, r, mascara, v);
    }
    pub fn lr(&self, r: u32) -> u32 {
        self.regs.leer(Bloque::Dmu, SEG_RELOJES, r)
    }
    pub fn er(&self, r: u32, v: u32) {
        self.regs.escribir(Bloque::Dmu, SEG_RELOJES, r, v);
    }
    pub fn cr(&self, r: u32, mascara: u32, v: u32) {
        self.regs.cambiar(Bloque::Dmu, SEG_RELOJES, r, mascara, v);
    }
    /// El registro `mas` después de `s` en la instancia `i`.
    pub fn lx(&self, s: Sitio, mas: u32, i: usize) -> u32 {
        self.regs.leer(Bloque::Dmu, usize::from(s.0) | TAL_CUAL, s.1 + mas + s.2 * i as u32)
    }
    pub fn ex(&self, s: Sitio, mas: u32, i: usize, v: u32) {
        self.regs.escribir(Bloque::Dmu, usize::from(s.0) | TAL_CUAL, s.1 + mas + s.2 * i as u32, v);
    }
    pub fn cx(&self, s: Sitio, mas: u32, i: usize, mascara: u32, v: u32) {
        self.ex(s, mas, i, self.lx(s, mas, i) & !mascara | v & mascara);
    }
    pub fn esperax(&self, que: &str, s: Sitio, mas: u32, i: usize, mascara: u32, v: u32, plazo_us: u64) -> R<u32> {
        self.regs.esperar(que, Bloque::Dmu, usize::from(s.0) | TAL_CUAL, s.1 + mas + s.2 * i as u32, mascara, v, plazo_us)
    }
    /// Las tuberías que este chip tiene, con sus tiempos y su ajuste final.
    pub fn tuberias(&self) -> impl Iterator<Item = usize> + use<'a> {
        let g = self.g;
        (0..g.tuberias).filter(move |&i| g.sirve(i))
    }
    pub fn codificadores(&self) -> core::ops::Range<usize> {
        0..self.g.codificadores
    }
    pub fn espera(&self, que: &str, r: u32, mascara: u32, v: u32, plazo_us: u64) -> R<u32> {
        self.regs.esperar(que, Bloque::Dmu, SEG_PANTALLA, r, mascara, v, plazo_us)
    }
    pub fn pausa(&self, us: u64) {
        self.regs.pausa_us(us);
    }
    pub fn descansar(&self, pasado: u64) {
        self.regs.descansar(pasado);
    }
    pub fn dormir(&self, us: u64) {
        self.regs.dormir_us(us);
    }
    pub fn ahora_ns(&self) -> u64 {
        self.regs.ahora_ns()
    }
}

/// Registro de la instancia `i`. La DCN 2.1 tiene cuatro tuberías y cinco
/// conectores; las instancias que otras versiones tienen de más no caben en
/// sus direcciones y van marcadas en los bits 31:24, que `dcn::vista` entiende.
pub const fn inst(base: u32, paso: u32, i: usize) -> u32 {
    // Lo anterior al HUBP, los pares de I2C y las patas van en fila con sitio
    // para seis.
    let en_fila = base < HUBP_FORMATO || matches!(base, I2C_CONTROL..=I2C_DATO | PATA_SECUENCIA..=PATA_AUX_MODO);
    let caben = if base < I2C_CONTROL { 4 } else { 5 };
    if en_fila || i < caben { base + paso * i as u32 } else { base | (i as u32) << 24 }
}

// ---- Relojes (segmento 1) ----
pub const DISPCLK_DIVISOR: u32 = 0x64;
pub const VGA_CONTROLES: [u32; 4] = [0x0c, 0x0e, 0x38, 0x39];
/// Reloj de píxel de cada OTG: origen, y DTO del reloj de referencia de DP.
pub const PASO_RELOJ_OTG: u32 = 4;
pub const RELOJ_PIXEL: u32 = 0x80;
pub const DTO_FASE: u32 = 0x81;
pub const DTO_MODULO: u32 = 0x82;
pub const DTO_HABILITADO: u32 = 1 << 4;
/// Base de tiempo del cristal: divisor en 14:8 (MHz del cristal con base de 1 µs).
pub const BASE_MICROSEGUNDO: u32 = 0x7b;
/// Cómo sube y baja DISPCLK, y de dónde sale el reloj de referencia.
pub const CAMBIO_DISPCLK: u32 = 0x71;
pub const REFERENCIA: u32 = 0x49;
pub const DPPCLK_DTO: u32 = 0x99;
pub const DPPCLK_DTO_CONTROL: u32 = 0xb6;

// ---- Energía ----
pub const DOMINIO_CONFIG: u32 = 0x80;
pub const DOMINIO_ESTADO: u32 = 0x81;
pub const PETICION_IP: u32 = 0xb2;

// ---- HUBBUB: memoria y arbitraje ----
pub const FB_BASE: u32 = 0x493;
pub const FB_TOPE: u32 = 0x494;
pub const ARB_PEDIDOS_DF: u32 = 0x505;
pub const ARB_SATURACION: u32 = 0x506;
pub const ARB_ESTADO_DRAM: u32 = 0x508;
/// Marcas del juego A; los juegos B, C y D siguen con paso 5.
pub const MARCA_URGENTE: u32 = 0x509;
pub const MARCA_ENTRAR_REFRESCO: u32 = 0x50b;
pub const MARCA_SALIR_REFRESCO: u32 = 0x50c;
pub const MARCA_CAMBIO_DRAM: u32 = 0x50d;
pub const PASO_MARCAS: u32 = 5;
/// Fracción de ancho de banda urgente, nominal y en cambio inmediato; paso 2 por juego.
pub const FRACCION_URGENTE: u32 = 0x53f;
/// Divisor (3:0) y encendido (12) de la base de tiempo del lector.
pub const BASE_HUBBUB: u32 = 0x51f;

// ---- HUBP: lee la superficie de la memoria ----
pub const PASO_HUBP: u32 = 0xdc;
pub const HUBP_FORMATO: u32 = 0x5e5;
pub const HUBP_DISPOSICION: u32 = 0x5e6;
pub const HUBP_MOSAICO: u32 = 0x5e7;
pub const HUBP_VISTA_INICIO: u32 = 0x5e9;
pub const HUBP_VISTA_TAMANO: u32 = 0x5ea;
pub const HUBP_VISTA2_INICIO: u32 = 0x5ed;
pub const HUBP_VISTA2_TAMANO: u32 = 0x5ee;
pub const HUBP_PEDIDOS: u32 = 0x5f1;
pub const HUBP_PEDIDOS_C: u32 = 0x5f2;
pub const HUBP_CONTROL: u32 = 0x5f3;
pub const HUBP_RELOJ: u32 = 0x5f4;
pub const HUBP_AJUSTE_DB: u32 = 0x5f6;
pub const HUBP_AJUSTE: u32 = 0x5f7;
pub const HUBP_PASO: u32 = 0x607;
pub const HUBP_VMID: u32 = 0x609;
pub const HUBP_DIR_BAJA: u32 = 0x60a;
pub const HUBP_DIR_ALTA: u32 = 0x60b;
pub const HUBP_SUPERFICIE: u32 = 0x61a;
pub const HUBP_CAMBIO: u32 = 0x61b;
pub const HUBP_EXPANSION: u32 = 0x62c;
pub const HUBP_QOS: u32 = 0x62d;
pub const HUBP_TTU_GLOBAL: u32 = 0x62e;
pub const HUBP_TTU0: u32 = 0x62f;
pub const HUBP_TTU1: u32 = 0x630;
pub const HUBP_TTU_CURSOR0: u32 = 0x633;
pub const HUBP_TTU_CURSOR1: u32 = 0x634;
pub const HUBP_APERTURA_BAJA: u32 = 0x637;
pub const HUBP_APERTURA_ALTA: u32 = 0x638;
pub const HUBP_TLB: u32 = 0x645;
pub const HUBP_BORRADO0: u32 = 0x646;
pub const HUBP_BORRADO1: u32 = 0x647;
pub const HUBP_LINEA_DESTINO: u32 = 0x648;
pub const HUBP_TRAS_ESCALADOR: u32 = 0x649;
pub const HUBP_ANTICIPO: u32 = 0x64a;
pub const HUBP_ANTICIPO_C: u32 = 0x64b;
pub const HUBP_VBLANK0: u32 = 0x64c;
pub const HUBP_VBLANK1: u32 = 0x64d;
pub const HUBP_VBLANK3: u32 = 0x64f;
pub const HUBP_FLIP0: u32 = 0x651;
pub const HUBP_FLIP1: u32 = 0x652;
pub const HUBP_FLIP2: u32 = 0x653;
pub const HUBP_NOM0: u32 = 0x654;
pub const HUBP_NOM1: u32 = 0x655;
pub const HUBP_NOM4: u32 = 0x658;
pub const HUBP_NOM5: u32 = 0x659;
pub const HUBP_ENTREGA_PREVIA: u32 = 0x65c;
pub const HUBP_ENTREGA: u32 = 0x65d;
pub const HUBP_CURSOR_AJUSTE: u32 = 0x65e;
pub const HUBP_FRECUENCIAS: u32 = 0x65f;
pub const HUBP_LIMITE_DRQ: u32 = 0x660;
pub const HUBP_RETORNO: u32 = 0x66c;
pub const CURSOR_CONTROL: u32 = 0x678;
pub const CURSOR_DIR_BAJA: u32 = 0x679;
pub const CURSOR_DIR_ALTA: u32 = 0x67a;
pub const CURSOR_TAMANO: u32 = 0x67b;
pub const CURSOR_POSICION: u32 = 0x67c;
pub const CURSOR_PUNTA: u32 = 0x67d;
pub const CURSOR_DESTINO: u32 = 0x67f;

pub const HUBP_BORRAR: u32 = 1 << 0;
pub const HUBP_SIN_PEDIDOS: u32 = 1 << 1;
pub const HUBP_APAGADO: u32 = 1 << 2;
pub const HUBP_VREADY_TRAS_SINC: u32 = 1 << 8;
pub const HUBP_TTU_APAGADO: u32 = 1 << 12;
pub const HUBP_AGOTADO: u32 = 7 << 28;
pub const HUBP_AGOTADO_LIMPIAR: u32 = 1 << 31;
pub const CAMBIO_INMEDIATO: u32 = 1 << 1;
pub const CAMBIO_PENDIENTE: u32 = 1 << 8;

// ---- DPP: formato, escalado y color ----
pub const PASO_DPP: u32 = 0x16b;
pub const DPP_CONTROL: u32 = 0xcc5;
pub const DPP_FORMATO: u32 = 0xccf;
pub const DPP_CONVERSION: u32 = 0xcd0;
pub const DPP_LLAVE: u32 = 0xcd7;
pub const DPP_ALFA_2BITS: u32 = 0xcdd;
pub const DPP_CURSOR: u32 = 0xce0;
pub const DPP_CURSOR_ESCALA: u32 = 0xce3;
pub const ESC_COEF_ELEGIR: u32 = 0xcea;
pub const ESC_COEF_DATO: u32 = 0xceb;
pub const ESC_MODO: u32 = 0xcec;
pub const ESC_TOMAS: u32 = 0xced;
pub const ESC_CONTROL: u32 = 0xcee;
pub const ESC_2TOMAS: u32 = 0xcef;
pub const ESC_REPLICA: u32 = 0xcf0;
pub const ESC_H_RAZON: u32 = 0xcf1;
pub const ESC_H_INICIO: u32 = 0xcf2;
pub const ESC_V_RAZON: u32 = 0xcf5;
pub const ESC_V_INICIO: u32 = 0xcf6;
pub const ESC_V_INICIO2: u32 = 0xcf7;
pub const ESC_NEGRO: u32 = 0xcfb;
pub const ESC_AUTO: u32 = 0xcfd;
pub const ESC_SOBRE_LR: u32 = 0xcfe;
pub const ESC_SOBRE_TB: u32 = 0xcff;
pub const ESC_DEST_INICIO: u32 = 0xd02;
pub const ESC_DEST_TAMANO: u32 = 0xd03;
pub const ESC_MPC_TAMANO: u32 = 0xd04;
pub const LB_FORMATO: u32 = 0xd05;
pub const LB_MEMORIA: u32 = 0xd06;
pub const COLOR_CONTROL: u32 = 0xd1a;
pub const COLOR_ICSC: u32 = 0xd1b;
pub const COLOR_GAMUT: u32 = 0xd28;
pub const COLOR_DGAM: u32 = 0xd37;
pub const COLOR_BLND: u32 = 0xd63;
pub const COLOR_HDR: u32 = 0xda1;
pub const COLOR_SHAPER: u32 = 0xda7;
pub const COLOR_3D: u32 = 0xde0;
/// Deshacer y rehacer el alfa premultiplicado y la curva de entrada (3.0 en
/// adelante).
pub const SIN_ALFA: Sitio = Sitio(2, 0xcde, PASO_DPP);
pub const ANTES_GAMA: Sitio = Sitio(2, 0xced, PASO_DPP);
pub const CON_ALFA: Sitio = Sitio(2, 0xcee, PASO_DPP);

// ---- MPC: mezcla de planos ----
pub const PASO_MPCC: u32 = 0x1b;
pub const MPCC_ARRIBA: u32 = 0x1271;
pub const MPCC_ABAJO: u32 = 0x1272;
pub const MPCC_OPP: u32 = 0x1273;
pub const MPCC_CONTROL: u32 = 0x1274;
pub const MPCC_ESTEREO: u32 = 0x1275;
pub const MPCC_CERROJO: u32 = 0x1276;
pub const MPCC_GANANCIA_ARRIBA: u32 = 0x1277;
pub const MPCC_GANANCIA_DENTRO: u32 = 0x1278;
pub const MPCC_GANANCIA_FUERA: u32 = 0x1279;
pub const MPCC_FONDO_R: u32 = 0x127a;
pub const MPCC_FONDO_G: u32 = 0x127b;
pub const MPCC_FONDO_B: u32 = 0x127c;
pub const MPCC_ENERGIA: u32 = 0x127d;
pub const MPCC_NADIE: u32 = 0xf;
/// Modo de `MPCC_CONTROL` (bits 1:0) que mezcla con lo de abajo; en los demás
/// `MPCC_ABAJO` no se usa y puede traer cualquier cosa.
pub const MPCC_MEZCLA: u32 = 3;
pub const PASO_CERROJO_CURSOR: u32 = 5;
pub const CERROJO_CURSOR: u32 = 0x1361;
pub const PASO_MPC_SALIDA: u32 = 4;
pub const MPC_SALIDA: u32 = 0x1385;
pub const MPC_DENORM: u32 = 0x1386;
pub const MPC_DENORM_G: u32 = 0x1387;
pub const MPC_DENORM_B: u32 = 0x1388;
pub const PASO_MPC_CSC: u32 = 0xd;
pub const MPC_CSC: u32 = 0x15b7;
/// Curva de salida de cada MPCC.
pub const PASO_OGAM: u32 = 0x41;
pub const OGAM_MODO: u32 = 0x13ae;
pub const OGAM_INDICE: u32 = 0x13af;
pub const OGAM_DATO: u32 = 0x13b0;
pub const OGAM_RAM: u32 = 0x13b1;
/// Primer registro de regiones de la RAM A; la RAM B empieza 0x1d después.
pub const OGAM_REGIONES: u32 = 0x13b2;
pub const OGAM_RAM_B: u32 = 0x1d;

// ---- OPP: ajuste de bits y patrón negro ----
pub const PASO_OPP: u32 = 0x5a;
pub const FMT_LIMITE_R: u32 = 0x183c;
pub const FMT_EXPANSION: u32 = 0x183f;
pub const FMT_CONTROL: u32 = 0x1840;
pub const FMT_BITS: u32 = 0x1841;
pub const FMT_LIMITE: u32 = 0x1845;
pub const FMT_MAP420: u32 = 0x1847;
pub const DPG_CONTROL: u32 = 0x1854;
pub const DPG_TAMANO: u32 = 0x1856;
pub const DPG_ROJO: u32 = 0x1857;
pub const DPG_VERDE: u32 = 0x1858;
pub const DPG_AZUL: u32 = 0x1859;
pub const DPG_DESPLAZAMIENTO: u32 = 0x185a;
pub const OPPBUF: u32 = 0x1884;
pub const OPP_RELOJ: u32 = 0x188c;
/// Patrón de barras con los dos colores en negro: un cuadro negro entero.
pub const DPG_NEGRO: u32 = 1 | 4 << 4 | 1 << 12;

// ---- OPTC / OTG: los tiempos de la pantalla ----
pub const PASO_ODM: u32 = 0x10;
pub const OPTC_ENTRADA: u32 = 0x1aca;
pub const OPTC_ORIGEN: u32 = 0x1acb;
/// El mismo sin traducir: desde la 3.0 puede juntar cuatro partes.
pub const ORIGEN_CRUDO: Sitio = Sitio(2, 0x1acb, PASO_ODM);
pub const OPTC_RELOJ: u32 = 0x1acf;
pub const OPTC_MEMORIA: u32 = 0x1ad0;
pub const VTG_CONTROL: u32 = 0x528;
pub const VTG_ENCENDIDO: u32 = 1 << 31;
pub const PASO_OTG: u32 = 0x80;
pub const OTG_H_TOTAL: u32 = 0x1b2a;
pub const OTG_H_BORRADO: u32 = 0x1b2b;
pub const OTG_H_SINC: u32 = 0x1b2c;
pub const OTG_H_SINC_POL: u32 = 0x1b2d;
pub const OTG_H_DIV: u32 = 0x1b2e;
pub const OTG_V_TOTAL: u32 = 0x1b2f;
pub const OTG_V_TOTAL_MIN: u32 = 0x1b30;
pub const OTG_V_TOTAL_MAX: u32 = 0x1b31;
pub const OTG_V_TOTAL_CONTROL: u32 = 0x1b33;
pub const OTG_V_BORRADO: u32 = 0x1b36;
pub const OTG_V_SINC: u32 = 0x1b37;
pub const OTG_V_SINC_POL: u32 = 0x1b38;
pub const OTG_CONTROL: u32 = 0x1b41;
/// El disparo A: de dónde sale y cómo se da a mano.
pub const OTG_DISPARO: u32 = 0x1b39;
pub const OTG_DISPARO_A_MANO: u32 = 0x1b3a;
pub const OTG_BORRAR: u32 = 0x1b42;
pub const OTG_ENTRELAZADO: u32 = 0x1b44;
pub const OTG_POSICION: u32 = 0x1b4a;
pub const OTG_CUADROS: u32 = 0x1b4c;
pub const OTG_CRC: u32 = 0x1b68;
pub const OTG_CRC_X: u32 = 0x1b6a;
pub const OTG_CRC_Y: u32 = 0x1b6b;
pub const OTG_CRC_X2: u32 = 0x1b6c;
pub const OTG_CRC_Y2: u32 = 0x1b6d;
pub const OTG_CRC_RG: u32 = 0x1b6e;
pub const OTG_CRC_B: u32 = 0x1b6f;
pub const OTG_RELOJ: u32 = 0x1b86;
pub const OTG_VSTARTUP: u32 = 0x1b87;
pub const OTG_VUPDATE: u32 = 0x1b88;
pub const OTG_VREADY: u32 = 0x1b89;
pub const OTG_SINC_GLOBAL: u32 = 0x1b8a;
pub const OTG_CERROJO: u32 = 0x1b8b;
pub const OTG_GLOBAL0: u32 = 0x1b90;

pub const OTG_ENCENDIDO: u32 = 1 << 0;
pub const OTG_ENCENDIDO_AHORA: u32 = 1 << 16;
pub const OTG_OCUPADO: u32 = 1 << 16;
pub const OPTC_AGOTADO: u32 = 1 << 10;
pub const OPTC_AGOTADO_LIMPIAR: u32 = 1 << 12;

// ---- DIG: codificador HDMI y DP ----
pub const PASO_DIG: u32 = 0x100;
pub const DIG_FE: u32 = 0x2068;
pub const DIG_PATRON_RELOJ: u32 = 0x206b;
pub const HDMI_CONTROL: u32 = 0x2071;
pub const HDMI_VBI: u32 = 0x2075;
pub const HDMI_GENERICOS: u32 = 0x2078;
pub const HDMI_GC: u32 = 0x207b;
pub const HDMI_LINEA_23: u32 = 0x2086;
pub const HDMI_DB: u32 = 0x2088;
pub const AFMT_CABECERA: u32 = 0x208c;
pub const AFMT_DATOS: u32 = 0x208d;
pub const HDMI_LINEA_01: u32 = 0x2095;
pub const AFMT_VBI: u32 = 0x20ab;
pub const DIG_BE: u32 = 0x20af;
pub const DIG_BE_HABILITADO: u32 = 0x20b0;
pub const TMDS_BITS: u32 = 0x20da;
pub const AFMT_CONTROL: u32 = 0x20e6;
pub const AFMT_ACTUALIZAR: u32 = 0x20e7;

pub const DIG_REINICIAR_FIFO: u32 = 1 << 10;
/// Bit de `HDMI_VBI`: enviar el paquete de control general.
pub const HDMI_GC_ENVIAR: u32 = 1 << 4;

pub const DP_ENLACE: u32 = 0x2108;
pub const DP_PIXELES: u32 = 0x2109;
pub const DP_COLORIMETRIA: u32 = 0x210a;
pub const DP_CARRILES: u32 = 0x210b;
pub const DP_FLUJO: u32 = 0x210c;
pub const DP_FIFO: u32 = 0x210d;
pub const DP_MISC: u32 = 0x210e;
pub const DP_MODO_PANEL: u32 = 0x210f;
pub const DP_MN: u32 = 0x2110;
pub const DP_N: u32 = 0x2111;
pub const DP_M: u32 = 0x2112;
pub const DP_TRAMA: u32 = 0x2113;
pub const DP_FISICO: u32 = 0x2117;
pub const DP_PATRON: u32 = 0x2118;
pub const DP_PRBS: u32 = 0x211d;
pub const DP_ALEATORIO: u32 = 0x211e;
/// Qué paquetes van con el video de DisplayPort.
pub const DP_SECUNDARIOS: u32 = 0x212b;
/// Con varios monitores por el enlace: la parte de cada codificador y cuándo
/// entra, y en el transmisor de quién es cada ranura y el cambio con aviso.
pub const DP_RITMO: u32 = 0x2137;
/// Video comprimido: el codificador, el paquete con sus parámetros y el aviso.
pub const DP_COMPRIMIDO: u32 = 0x2152;
pub const DP_COMPRIMIDO_BYTES: u32 = 0x215c;
pub const DP_SECUNDARIOS2: u32 = 0x2153;
pub const DP_SECUNDARIOS6: u32 = 0x2157;
pub const DP_AVISO_VBID: u32 = 0x215a;
/// El origen de los tiempos, si le llega comprimido.
pub const OPTC_FORMATO: u32 = 0x1acc;
pub const OPTC_BYTES: u32 = 0x1acd;
pub const OPTC_ANCHO: u32 = 0x1ace;
/// Los compresores.
pub const PASO_COMPRESOR: u32 = 0x5c;
pub const COMPRESOR_CONTROL: u32 = 0x3000;
pub const COMPRESOR_DEPURAR: u32 = 0x3001;
pub const COMPRESOR_ENTRADA: u32 = 0x3005;
pub const COMPRESOR_CORTES: u32 = 0x300a;
pub const COMPRESOR_PPS: u32 = 0x300e;
pub const COMPRESOR_MEMORIA: u32 = 0x3025;
pub const COMPRESOR_DE_QUIEN: u32 = 0x1a64;
/// En el segmento de los relojes.
pub const COMPRESOR_DTO_CONTROL: u32 = 0xa7;
pub const DP_RITMO_ESTADO: u32 = 0x2139;
pub const DP_RANURAS: u32 = 0x213a;
pub const DP_RANURAS_CAMBIAR: u32 = 0x213d;
pub const DP_TIEMPOS1: u32 = 0x214c;
pub const DP_TIEMPOS2: u32 = 0x214d;
pub const DP_TIEMPOS3: u32 = 0x214e;
pub const DP_TIEMPOS4: u32 = 0x214f;
pub const DP_FLUJO_ENCENDIDO: u32 = 1 << 0;
pub const DP_FLUJO_ESTADO: u32 = 1 << 16;

// ---- Transmisor físico (RDPCS) ----
pub const PASO_FISICO: u32 = 0xd8;
/// Donde las tablas del BIOS dejan el resultado: byte 0, 0 = bien.
pub const FISICO_RESULTADO: u32 = 0x2937;
pub const FISICO_CONTROL6: u32 = 0x2946;
pub const FISICO_REF_DP: u32 = 1 << 19;
/// En un USB-C: los cuatro pares son de DisplayPort, y el modo alterno está quitado.
pub const FISICO_USBC_CUATRO: u32 = 1 << 16;
pub const FISICO_USBC_SIN_DP: u32 = 1 << 17;

// ---- Conectores ----
pub const PASO_HPD: u32 = 8;
pub const HPD_ESTADO: u32 = 0x1f14;
pub const HPD_CONTROL: u32 = 0x1f16;
/// Avisos por interrupción: el de presencia y el pulso corto con que llama un
/// monitor DisplayPort.
pub const HPD_AVISO: u32 = 0x1f15;
pub const HPD_PRESENTE: u32 = 1 << 1;

pub const PASO_AUX: u32 = 0x1c;
pub const AUX_CONTROL: u32 = 0x1f50;
pub const AUX_ORDEN: u32 = 0x1f51;
pub const AUX_ARBITRO: u32 = 0x1f52;
pub const AUX_INTERRUPCION: u32 = 0x1f53;
pub const AUX_ESTADO: u32 = 0x1f54;
pub const AUX_DATO: u32 = 0x1f56;
pub const AUX_TX: u32 = 0x1f59;
pub const AUX_RX: u32 = 0x1f5a;

pub const I2C_CONTROL: u32 = 0x1e98;
pub const I2C_ARBITRO: u32 = 0x1e99;
pub const I2C_ESTADO: u32 = 0x1e9b;
pub const PASO_I2C_LINEA: u32 = 2;
pub const I2C_VELOCIDAD: u32 = 0x1ea2;
pub const I2C_LINEA: u32 = 0x1ea3;
pub const I2C_TRANSACCION: u32 = 0x1eae;
pub const I2C_DATO: u32 = 0x1eb2;

pub const PASO_PATA_DDC: u32 = 4;
pub const PATA_DDC: u32 = 0x28d0;
pub const PATA_AUX_RX: u32 = 0x28ff;
pub const PATA_AUX_MODO: u32 = 0x291d;
/// Secuencia de energía del panel, la primera de las patas.
pub const PATA_SECUENCIA: u32 = 0x2883;
/// La pata que da el brillo: cuánto está encendida, su período y su cerrojo.
pub const BRILLO_CONTROL: u32 = 0x2888;
pub const BRILLO_PERIODO: u32 = 0x288a;
pub const BRILLO_CERROJO: u32 = 0x288b;
