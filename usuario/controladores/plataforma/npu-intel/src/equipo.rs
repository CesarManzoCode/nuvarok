//! La NPU vista por sus registros: encenderla, apagarla, arrancar su procesador,
//! sus interrupciones, la cola de IPC y los timbres. Dos juegos de registros: el
//! «buttress» (BAR4: frecuencia, reinicio y energía) y el de la IP (BAR0).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

/// Generación de la IP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gen {
    /// Meteor Lake y Arrow Lake.
    V37,
    /// Lunar Lake.
    V40,
    /// Panther Lake y Wildcat Lake.
    V50,
}

impl Gen {
    pub fn nombre(self) -> &'static str {
        match self {
            Gen::V37 => "37xx",
            Gen::V40 => "40xx",
            Gen::V50 => "50xx",
        }
    }
}

/// Dónde está cada registro del buttress en una de sus dos versiones.
struct Botonera {
    estado_irq: usize,
    mascara_local: usize,
    mascara_global: usize,
    punto0: usize,
    punto1: usize,
    punto2: usize,
    punto_orden: usize,
    estado: usize,
    reinicio_ip: usize,
    d0i3: usize,
    telemetria_desde: usize,
    telemetria_largo: usize,
    telemetria_activa: usize,
    fusible_min: usize,
    fusible_max: usize,
    frecuencia: usize,
}

/// Meteor Lake.
const BOTONERA_MTL: Botonera = Botonera {
    estado_irq: 0x04,
    mascara_local: 0x30,
    mascara_global: 0x34,
    punto0: 0x08,
    punto1: 0x0c,
    punto2: 0x10,
    punto_orden: 0x14,
    estado: 0x44,
    reinicio_ip: 0x50,
    d0i3: 0x60,
    telemetria_desde: 0x80,
    telemetria_largo: 0x84,
    telemetria_activa: 0x88,
    fusible_min: 0x24,
    fusible_max: 0x28,
    frecuencia: 0x1c,
};

/// Lunar Lake en adelante.
const BOTONERA_LNL: Botonera = Botonera {
    estado_irq: 0x00,
    mascara_local: 0x04,
    mascara_global: 0x08,
    punto0: 0x130,
    punto1: 0x134,
    punto2: 0x138,
    punto_orden: 0x13c,
    estado: 0x154,
    reinicio_ip: 0x160,
    d0i3: 0x164,
    telemetria_desde: 0x168,
    telemetria_largo: 0x16c,
    telemetria_activa: 0x170,
    fusible_min: 0x174,
    fusible_max: 0x178,
    frecuencia: 0x148,
};

const MTL_ESTADO_PLL: usize = 0x40;
const MTL_ATS_LOG: usize = 0xa0;
const MTL_ATS_BORRAR: usize = 0xa8;
const MTL_UFI_LOG: usize = 0xb0;
const MTL_UFI_BORRAR: usize = 0xb4;
/// Fallos de los que hay que recuperarse: ATS y UFI.
const MTL_IRQ: u32 = 1 << 1 | 1 << 2;
const LNL_ATS_LOG1: usize = 0x10;
const LNL_ATS_LOG2: usize = 0x14;
const LNL_ATS_BORRAR: usize = 0x18;
const LNL_CFI0: (usize, usize) = (0x1c, 0x20);
const LNL_CFI1: (usize, usize) = (0x40, 0x44);
const LNL_IMR0: (usize, usize, usize) = (0x48, 0x4c, 0x50);
const LNL_IMR1: (usize, usize, usize) = (0x58, 0x5c, 0x60);
const LNL_PESOS: (usize, u32) = (0x54, 0xf711_f711);
const LNL_PESOS_ATS: (usize, u32) = (0x24, 0x0000_f711);
const LNL_CDYN: usize = 0x14c;
const LNL_FUSIBLE_TEJAS: usize = 0x150;
/// ATS, CFI0, CFI1, IMR0 e IMR1. La de pedidos de potencia (bit 6) no se pide.
const LNL_IRQ: u32 = 0b11_1110;

// Registros de la IP (BAR0).
const HOST_CLK_EN_40: usize = 0x80;
const HOST_CLK_SET_37: usize = 0x84;
const HOST_RST_EN_40: usize = 0x90;
const HOST_RST_SET_37: usize = 0x94;
const HOST_RST_CLR_37: usize = 0x98;
const HOST_VERSION: usize = 0x108;
const HOST_NOC_QREQN: usize = 0x154;
const HOST_NOC_QACCEPTN: usize = 0x158;
const HOST_NOC_QDENY: usize = 0x15c;
const TOP_NOC_QREQN: usize = 0x160;
const TOP_NOC_QACCEPTN: usize = 0x164;
const TOP_NOC_QDENY: usize = 0x168;
const FW_SOC_IRQ_EN: usize = 0x170;
const ICB_ESTADO_0: usize = 0x10210;
const ICB_BORRAR_0: usize = 0x10220;
const ICB_ACTIVAR_0: usize = 0x10240;
const IPC_LEER: usize = 0x200f4;
const IPC_ESTADO: usize = 0x200fc;
const AON_AISLAR: usize = 0x30020;
const AON_ISLA: usize = 0x30024;
const AON_GOTEO: usize = 0x30028;
const AON_ISLA_ESTADO: usize = 0x3002c;
const AON_ISLA_POST: usize = 0x30068;
const AON_ISLA_DEMORA: usize = 0x3006c;
const AON_GEN_OCIO: usize = 0x30200;
const AON_DPU_ACTIVA: usize = 0x30204;
const VERIFICACION_40: usize = 0x40040;
const CARGA_37: usize = 0x41040;
const TCU_PTW: usize = 0x36_0000;
const TBU_SSIDV: usize = 0x36_0004;
const CPU_NOC_QREQN_40: usize = 0x101_0030;
const CPU_NOC_QACCEPTN_40: usize = 0x101_0034;
const CPU_NOC_QDENY_40: usize = 0x101_0038;
const VEC_37: usize = 0x601_0040;
/// Contador libre de 64 bits con que la NPU fecha.
const PERF_37: usize = 0x602_9000;
const PERF_40: usize = 0x102_9008;

/// Bytes que se le piden a cada BAR: hasta el último registro que se toca (los
/// timbres, que en la 37xx están más arriba).
pub fn minimo_ip(generacion: Gen) -> usize {
    if generacion == Gen::V37 { 0x640_0000 } else { 0x140_0000 }
}
pub const MINIMO_BUTTRESS: usize = 0x180;

/// Perro guardián del procesador de la NPU: (seguro, cuenta, activar, general).
const PERRO_37: (usize, usize, usize, usize) = (0x602_00a8, 0x602_009c, 0x602_00a4, 0x602_1008);
const PERRO_40: (usize, usize, usize, usize) = (0x102_00a8, 0x102_009c, 0x102_00a4, 0x102_1008);
const PERRO_LLAVE: u32 = 0xf1d0_dead;

const IRQ_IPC: u32 = 1 << 4;
const IRQ_MMU_EVENTOS: u32 = 1 << 5;
const IRQ_MMU_SYNC: u32 = 1 << 6;
const IRQ_MMU_ERROR: u32 = 1 << 7;
const IRQ_CORTAFUEGOS: u32 = 1 << 8;
const IRQ_PERRO_MSS: u32 = 1 << 30;
const IRQ_PERRO_NCE: u32 = 1 << 31;
const IRQ_0: u32 = IRQ_IPC | IRQ_MMU_EVENTOS | IRQ_MMU_SYNC | IRQ_MMU_ERROR | IRQ_CORTAFUEGOS | IRQ_PERRO_MSS | IRQ_PERRO_NCE;
const IRQ_1: u32 = 0b111;

const RELOJES: u32 = 1 << 1 | 1 << 10 | 1 << 11;
const ISLA: u32 = 1 << 3;
/// Plazos (µs).
const PLAZO_PUNTO: u64 = 1_500_000;
const PLAZO_D0I3: u64 = 150_000;
const PLAZO_ISLA: u64 = 5_000;
const PLAZO_NOC: u64 = 1_000;
const EPP: u32 = 0x80;
const CDYN: u32 = 0x80;
/// Reloj de referencia del PLL (MHz).
const REFERENCIA: u32 = 50;

/// Lo que dicen las interrupciones pendientes.
#[derive(Default)]
pub struct Causas {
    /// Hay algo de IPC que leer.
    pub ipc: bool,
    pub mmu_eventos: bool,
    pub mmu_error: bool,
    /// Lo que se vio y obliga a reiniciar la NPU.
    pub graves: Vec<String>,
    pub notas: Vec<String>,
}

pub struct Equipo {
    pub generacion: Gen,
    pub ip: Registros,
    boton: Registros,
    pub dispositivo: u16,
    pub revision: u8,
    /// Qué tejas trae apagadas.
    pub tejas: u32,
    pub sku: u64,
    pub min: u32,
    pub pn: u32,
    pub max: u32,
}

impl Equipo {
    pub fn nuevo(generacion: Gen, ip: Registros, boton: Registros, dispositivo: u16, revision: u8) -> Result<Equipo, Fallo> {
        let mut e = Equipo { generacion, ip, boton, dispositivo, revision, tejas: 0, sku: 0, min: 0, pn: 0, max: 0 };
        let b = e.botonera();
        let fusible_min = e.boton.leer32(b.fusible_min);
        let fusible_max = e.boton.leer32(b.fusible_max);
        if fusible_min == u32::MAX && fusible_max == u32::MAX {
            return Err(Fallo::ausente("los registros del buttress"));
        }
        e.min = fusible_min & 0xff;
        e.pn = (fusible_min >> 8) & 0xff;
        e.max = fusible_max & 0xff;
        e.max = e.max.max(e.min);
        e.pn = e.pn.clamp(e.min, e.max);
        if generacion == Gen::V37 {
            e.sku = 0x3630;
        } else {
            let tejas = e.boton.leer32(LNL_FUSIBLE_TEJAS);
            if tejas & 1 == 0 {
                return Err(Fallo::protocolo(format!("el fusible de tejas no es válido ({:#010x})", tejas)));
            }
            e.tejas = (tejas >> 1) & 0x7f;
        }
        Ok(e)
    }

    fn mtl(&self) -> bool {
        self.generacion == Gen::V37
    }

    fn botonera(&self) -> &'static Botonera {
        if self.mtl() { &BOTONERA_MTL } else { &BOTONERA_LNL }
    }

    /// Frecuencia del reloj principal según el pedido en curso, en MHz.
    pub fn megahercios(&self) -> u32 {
        let relacion = self.boton.leer32(self.botonera().frecuencia) & 0xffff;
        self.mhz(relacion)
    }

    pub fn mhz(&self, relacion: u32) -> u32 {
        let base = relacion.saturating_mul(REFERENCIA);
        if self.mtl() { base.saturating_mul(2) / 3 } else { base / 2 }
    }

    /// Frecuencia del reloj con que el firmware mide tiempos (0 en la 37xx).
    pub fn reloj_de_medida(&self) -> u32 {
        if self.mtl() { 0 } else { 38_400_000 }
    }

    pub fn telemetria(&self) -> (u32, u32, u32) {
        let b = self.botonera();
        (self.boton.leer32(b.telemetria_desde), self.boton.leer32(b.telemetria_largo), self.boton.leer32(b.telemetria_activa))
    }

    pub fn contador(&self) -> u64 {
        self.ip.leer64(if self.mtl() { PERF_37 } else { PERF_40 })
    }

    pub fn version(&self) -> u32 {
        self.ip.leer32(HOST_VERSION)
    }

    pub fn ocioso(&self) -> bool {
        let estado = self.boton.leer32(self.botonera().estado);
        estado & 0b11 == 0b11
    }

    /// Para diagnosticar: el estado de energía y de interrupciones.
    pub fn estado(&self) -> String {
        let b = self.botonera();
        format!(
            "buttress: estado {:#010x}, irq {:#010x}, d0i3 {:#x}; IP: icb {:#010x}, ipc {:#010x}",
            self.boton.leer32(b.estado),
            self.boton.leer32(b.estado_irq),
            self.boton.leer32(b.d0i3),
            self.ip.leer32(ICB_ESTADO_0),
            self.ip.leer32(IPC_ESTADO),
        )
    }

    // --- Energía --------------------------------------------------------------------------------

    fn esperar_boton(&self, que: &str, desde: usize, mascara: u32, esperado: u32, plazo: u64) -> Result<(), Fallo> {
        espera::bits(que, plazo, mascara, esperado, || self.boton.leer32(desde)).map(|_| ())
    }

    fn esperar_ip(&self, que: &str, desde: usize, mascara: u32, esperado: u32, plazo: u64) -> Result<(), Fallo> {
        espera::bits(que, plazo, mascara, esperado, || self.ip.leer32(desde)).map(|_| ())
    }

    /// Pide (o suelta) el punto de trabajo: frecuencias y tejas.
    fn punto_de_trabajo(&self, encender: bool) -> Result<(), Fallo> {
        let b = self.botonera();
        self.esperar_boton("que el buttress acepte el pedido anterior", b.punto_orden, 1, 0, PLAZO_PUNTO)?;
        let (objetivo, config, epp, cdyn) = if self.mtl() {
            // 2 tejas con relación 4:3.
            (if encender { self.pn } else { 0 }, if encender { 0x0202 } else { 0 }, EPP, 0)
        } else {
            (self.pn, 0, if encender { EPP } else { 0 }, if encender { CDYN } else { 0 })
        };
        self.boton.escribir32(b.punto0, self.min | self.max << 16);
        self.boton.escribir32(b.punto1, objetivo | epp << 16);
        self.boton.escribir32(b.punto2, config | cdyn << 16);
        self.boton.cambiar32(b.punto_orden, 0, 1);
        self.esperar_boton("que el buttress tome el punto de trabajo", b.punto_orden, 1, 0, PLAZO_PUNTO)?;
        let esperado = u32::from(encender);
        if self.mtl() {
            self.esperar_boton("que el PLL enganche", MTL_ESTADO_PLL, 1 << 1, esperado << 1, PLAZO_PUNTO)?;
        }
        self.esperar_boton("que la NPU quede lista", b.estado, 1, esperado, PLAZO_PUNTO)?;
        if !encender && !self.mtl() {
            self.esperar_boton("que CDYN baje", LNL_CDYN, 0xffff, 0, PLAZO_PUNTO)?;
        }
        Ok(())
    }

    fn d0i3(&self, entrar: bool) -> Result<(), Fallo> {
        let d = self.botonera().d0i3;
        self.esperar_boton("que termine la transición D0i3 anterior", d, 1, 0, PLAZO_D0I3)?;
        self.boton.cambiar32(d, 1 << 2, u32::from(entrar) << 2);
        self.esperar_boton("la transición D0i3", d, 1, 0, PLAZO_D0I3)
    }

    /// Que la IP no suelte su reloj (algunas revisiones fallan si lo hace).
    fn retener_reloj(&self) {
        self.boton.cambiar32(self.botonera().estado, 0, 1 << 12);
    }

    fn sin_cesion_de_reloj(&self) -> bool {
        self.generacion == Gen::V40 && self.revision < 4
    }

    fn reiniciar_ip(&self) -> Result<(), Fallo> {
        if !self.mtl() {
            self.retener_reloj();
        }
        let r = self.botonera().reinicio_ip;
        self.esperar_boton("que termine el reinicio anterior", r, 1, 0, PLAZO_D0I3)?;
        self.boton.cambiar32(r, 0, 1);
        self.esperar_boton("que la IP se reinicie", r, 1, 0, PLAZO_D0I3)
    }

    /// Reinicia la IP y suelta el punto de trabajo.
    pub fn reiniciar(&self) -> Result<(), Fallo> {
        let ip = self.reiniciar_ip().map_err(|f| f.en("reinicio de la IP"));
        let punto = self.punto_de_trabajo(false).map_err(|f| f.en("soltar el punto de trabajo"));
        ip.and(punto)
    }

    /// Reinicia y deja la NPU en D0i3.
    pub fn apagar(&self) -> Result<(), Fallo> {
        let reinicio = self.reiniciar();
        let dormir = self.d0i3(true).map_err(|f| f.en("entrar en D0i3"));
        espera::pausa_us(5);
        reinicio.and(dormir)
    }

    /// Enciende los dominios de la IP; después falta arrancar su procesador.
    pub fn encender(&self, avisos: &mut Vec<String>) -> Result<(), Fallo> {
        if self.mtl()
            && let Err(f) = self.punto_de_trabajo(false)
        {
            avisos.push(format!("no se pudo soltar el punto de trabajo anterior: {}", f));
        }
        if let Err(f) = self.d0i3(false) {
            avisos.push(format!("no se pudo salir de D0i3: {}", f));
        }
        self.punto_de_trabajo(true).map_err(|f| f.en("punto de trabajo"))?;
        if !self.mtl() {
            if self.sin_cesion_de_reloj() {
                self.retener_reloj();
            }
            // Reloj de medida por defecto.
            self.boton.cambiar32(self.botonera().estado, 1 << 11, 0);
        }
        self.preparar_host().map_err(|f| f.en("subsistema del host"))?;
        self.ip.cambiar32(AON_GEN_OCIO, 1, 0);
        if !self.mtl() {
            let e = self.botonera().estado;
            self.esperar_boton("que el reloj sea de la NPU", e, 1 << 6, 1 << 6, PLAZO_D0I3)?;
        }
        self.encender_dominio().map_err(|f| f.en("dominio de potencia"))?;
        self.ip.cambiar32(HOST_NOC_QREQN, 0, 1);
        self.esperar_ip("que el bus del host acepte", HOST_NOC_QACCEPTN, 1, 1, PLAZO_NOC)?;
        self.esperar_ip("que el bus del host no rechace", HOST_NOC_QDENY, 1, 0, PLAZO_NOC)?;
        if !self.mtl() {
            self.boton.escribir32(LNL_PESOS.0, LNL_PESOS.1);
            self.boton.escribir32(LNL_PESOS_ATS.0, LNL_PESOS_ATS.1);
        }
        let mascara = self.mascara_top();
        self.ip.cambiar32(TOP_NOC_QREQN, 0, mascara);
        self.esperar_ip("que el bus principal acepte", TOP_NOC_QACCEPTN, mascara, mascara, PLAZO_NOC)?;
        self.esperar_ip("que el bus principal no rechace", TOP_NOC_QDENY, mascara, 0, PLAZO_NOC)
    }

    /// Los dos canales del bus principal: control del procesador y caché L2.
    fn mascara_top(&self) -> u32 {
        if self.mtl() { 0b11 } else { 0b101 }
    }

    fn preparar_host(&self) -> Result<(), Fallo> {
        if self.mtl() {
            self.esperar_ip("que aparezca el BAR de la IP", HOST_RST_CLR_37, 1, 0, 100)?;
            self.ip.escribir32(HOST_RST_CLR_37, RELOJES);
        }
        self.esperar_ip("que el bus del host esté suelto", HOST_NOC_QREQN, 1, 0, PLAZO_NOC)?;
        self.esperar_ip("que el bus del host esté quieto", HOST_NOC_QACCEPTN, 1, 0, PLAZO_NOC)?;
        self.esperar_ip("que el bus del host no rechace", HOST_NOC_QDENY, 1, 0, PLAZO_NOC)
    }

    fn encender_dominio(&self) -> Result<(), Fallo> {
        if self.generacion == Gen::V50 {
            self.ip.escribir32(AON_ISLA_POST, 0);
            self.ip.escribir32(AON_ISLA_DEMORA, 3);
        }
        self.ip.cambiar32(AON_GOTEO, 0, ISLA);
        espera::pausa_us(1);
        self.ip.cambiar32(AON_ISLA, 0, ISLA);
        self.esperar_ip("que la isla de potencia encienda", AON_ISLA_ESTADO, ISLA, ISLA, PLAZO_ISLA)?;
        let mascara = self.mascara_top();
        self.esperar_ip("que el bus principal esté suelto", TOP_NOC_QREQN, mascara, 0, PLAZO_NOC)?;
        let (reloj, reinicio) = if self.mtl() { (HOST_CLK_SET_37, HOST_RST_SET_37) } else { (HOST_CLK_EN_40, HOST_RST_EN_40) };
        self.ip.cambiar32(reloj, 0, RELOJES);
        self.ip.cambiar32(AON_AISLAR, ISLA, 0);
        self.ip.cambiar32(reinicio, 0, RELOJES);
        if self.mtl() {
            self.ip.cambiar32(AON_DPU_ACTIVA, 0, 1);
        }
        Ok(())
    }

    // --- El procesador de la NPU ----------------------------------------------------------------

    /// Arranca el procesador en `entrada` (dirección de la NPU).
    pub fn arrancar(&self, entrada: u64) -> Result<(), Fallo> {
        // Los recorridos de la MMU no miran la caché del procesador: las tablas
        // se vacían a memoria al escribirlas.
        if self.mtl() {
            self.ip.cambiar32(TCU_PTW, 1 << 4, 1 << 3 | 1 << 5);
        } else {
            self.ip.cambiar32(TCU_PTW, 1 << 5, 1 << 3 | 1 << 4);
        }
        // Que los accesos lleven el contexto (SSID) a la MMU.
        self.ip.cambiar32(TBU_SSIDV, 0, if self.mtl() { 0b11_0011 } else { 0b11_1111 });
        if self.mtl() {
            let vector = self.ip.leer32(VEC_37) & !0xffff_fff0 | 1;
            self.ip.escribir32(VEC_37, vector);
            self.ip.escribir32(VEC_37, vector | 1 << 1);
            self.ip.escribir32(VEC_37, vector & !(1 << 1));
            let direccion = u32::try_from(entrada >> 9).map_err(|_| Fallo::protocolo(format!("el firmware entra en {:#x}, fuera de alcance", entrada)))?;
            self.ip.escribir32(CARGA_37, direccion);
            self.ip.escribir32(CARGA_37, direccion | 1);
        } else {
            self.ip.cambiar32(CPU_NOC_QREQN_40, 0, 1);
            self.esperar_ip("que el bus del procesador acepte", CPU_NOC_QACCEPTN_40, 1, 1, PLAZO_NOC)?;
            self.esperar_ip("que el bus del procesador no rechace", CPU_NOC_QDENY_40, 1, 0, PLAZO_NOC)?;
            self.ip.escribir64(VERIFICACION_40, entrada << 3);
            self.ip.cambiar32(VERIFICACION_40, 0, 1);
        }
        Ok(())
    }

    /// Apaga el perro guardián del procesador (cuando ya mordió).
    pub fn soltar_perro(&self) {
        let (seguro, cuenta, activar, general) = if self.mtl() { PERRO_37 } else { PERRO_40 };
        self.ip.escribir32(seguro, PERRO_LLAVE);
        self.ip.escribir32(cuenta, u32::MAX);
        self.ip.escribir32(seguro, PERRO_LLAVE);
        self.ip.escribir32(activar, 0);
        self.ip.cambiar32(general, 1 << 9, 0);
    }

    // --- Interrupciones -------------------------------------------------------------------------

    fn mascara_boton(&self) -> u32 {
        if self.mtl() { MTL_IRQ } else { LNL_IRQ }
    }

    pub fn irq_encender(&self) {
        let b = self.botonera();
        self.ip.escribir64(ICB_BORRAR_0, u64::from(IRQ_1) << 32 | u64::from(IRQ_0));
        self.ip.escribir32(FW_SOC_IRQ_EN, 0x7f);
        self.ip.escribir64(ICB_ACTIVAR_0, u64::from(IRQ_1) << 32 | u64::from(IRQ_0));
        self.boton.escribir32(b.mascara_local, !self.mascara_boton());
        self.boton.escribir32(b.mascara_global, 0);
    }

    pub fn irq_apagar(&self) {
        let b = self.botonera();
        self.boton.escribir32(b.mascara_global, 1);
        self.boton.escribir32(b.mascara_local, u32::MAX);
        self.ip.escribir64(ICB_ACTIVAR_0, 0);
        self.ip.escribir32(FW_SOC_IRQ_EN, 0);
    }

    /// Lee y borra lo pendiente. Las globales quedan cortadas hasta
    /// `irq_rearmar`, que hace que lo que quede vuelva a disparar.
    pub fn irq_leer(&self) -> Causas {
        let b = self.botonera();
        let mut c = Causas::default();
        self.boton.escribir32(b.mascara_global, 1);
        let crudo = self.boton.leer32(b.estado_irq);
        if crudo == u32::MAX {
            c.graves.push("el buttress ya no responde".into());
            return c;
        }
        let del_boton = crudo & self.mascara_boton();
        if del_boton != 0 {
            self.irq_boton(del_boton, &mut c);
            self.boton.escribir32(b.estado_irq, del_boton);
        }
        let ip = self.ip.leer32(ICB_ESTADO_0) & IRQ_0;
        if ip != 0 {
            self.ip.escribir32(ICB_BORRAR_0, ip);
        }
        c.ipc = ip & IRQ_IPC != 0;
        c.mmu_eventos = ip & IRQ_MMU_EVENTOS != 0;
        c.mmu_error = ip & IRQ_MMU_ERROR != 0;
        if ip & IRQ_PERRO_MSS != 0 {
            self.soltar_perro();
            c.graves.push("mordió el perro guardián del procesador de gestión (MSS)".into());
        }
        if ip & IRQ_PERRO_NCE != 0 {
            c.graves.push("mordió el perro guardián de los motores de cómputo (NCE)".into());
        }
        if ip & IRQ_CORTAFUEGOS != 0 {
            c.notas.push("el cortafuegos interno de la NPU rechazó un acceso".into());
        }
        c
    }

    fn irq_boton(&self, estado: u32, c: &mut Causas) {
        if self.mtl() {
            if estado & 1 << 1 != 0 {
                c.graves.push(format!("error ATS, registro {:#018x}", self.boton.leer64(MTL_ATS_LOG)));
                self.boton.escribir32(MTL_ATS_BORRAR, 1);
            }
            if estado & 1 << 2 != 0 {
                c.graves.push(format!("error UFI, registro {:#010x}", self.boton.leer32(MTL_UFI_LOG)));
                self.boton.escribir32(MTL_UFI_BORRAR, 1);
            }
            return;
        }
        if estado & 1 << 1 != 0 {
            let (a, b) = (self.boton.leer32(LNL_ATS_LOG1), self.boton.leer32(LNL_ATS_LOG2));
            c.graves.push(format!("error ATS, registros {:#010x} {:#010x}", a, b));
            self.boton.escribir32(LNL_ATS_BORRAR, 1);
        }
        for (bit, (log, borrar), que) in [(2, LNL_CFI0, "CFI0"), (3, LNL_CFI1, "CFI1")] {
            if estado & 1 << bit != 0 {
                c.graves.push(format!("error {}, registro {:#010x}", que, self.boton.leer32(log)));
                self.boton.escribir32(borrar, 1);
            }
        }
        for (bit, (bajo, alto, borrar), que) in [(4, LNL_IMR0, "CFI0"), (5, LNL_IMR1, "CFI1")] {
            if estado & 1 << bit != 0 {
                let (a, b) = (self.boton.leer32(bajo), self.boton.leer32(alto));
                c.graves.push(format!("acceso a memoria reservada por {}, {:#010x}{:08x}", que, b, a));
                self.boton.escribir32(borrar, 1);
            }
        }
    }

    pub fn irq_rearmar(&self) {
        self.boton.escribir32(self.botonera().mascara_global, 0);
    }

    // --- IPC y timbres --------------------------------------------------------------------------

    /// Mensajes que esperan en la cola de entrada.
    pub fn ipc_pendientes(&self) -> u32 {
        (self.ip.leer32(IPC_ESTADO) >> 16) & 0xff
    }

    /// Saca el siguiente: la dirección (de la NPU) de su cabecera.
    pub fn ipc_sacar(&self) -> u32 {
        self.ip.leer32(IPC_LEER)
    }

    pub fn ipc_enviar(&self, direccion: u32) {
        self.ip.escribir32(if self.mtl() { 0x602_00f0 } else { 0x102_00f0 }, direccion);
    }

    pub fn timbre(&self, numero: u32) {
        let base = if self.mtl() { 0x630_0000 } else { 0x130_0000 };
        self.ip.escribir32(base + (numero & 0xff) as usize * 0x1000, 1);
    }
}
