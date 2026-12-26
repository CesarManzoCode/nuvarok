//! Los dos concentradores de memoria: el del motor gráfico (GFXHUB, dentro del
//! GC) y el de los demás (MMHUB: pantalla, SDMA, PSP, interrupciones). Traducen
//! las direcciones de cada VMID con sus tablas y vacían su TLB. Tienen los
//! mismos registros, en otro lugar.

use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Falla, R, Registros};
use alloc::format;
use alloc::string::String;

/// Motor de invalidación que usa el procesador (0 a 17; ninguno más lo usa).
const MOTOR_INVALIDACION: u32 = 17;
const MOTORES_INVALIDACION: u32 = 18;
const PLAZO_SEMAFORO_US: u64 = 10_000;
const PLAZO_VACIADO_US: u64 = 100_000;

// Desplazamientos desde el primer registro de la caché de traducciones (L2).
const L2_CONTROL: u32 = 0x00;
const L2_CONTROL2: u32 = 0x01;
const L2_CONTROL3: u32 = 0x02;
const L2_ESTADO: u32 = 0x03;
const FALLO_CONTROL: u32 = 0x07;
const FALLO_CONTROL2: u32 = 0x08;
const FALLO_ESTADO: u32 = 0x0b;
const FALLO_PAGINA: u32 = 0x0e;
const IDENTIDAD_DESDE: u32 = 0x11;
const IDENTIDAD_HASTA: u32 = 0x13;
const IDENTIDAD_FISICA: u32 = 0x15;
const L2_CONTROL4: u32 = 0x17;
const CONTEXTO_CONTROL: u32 = 0x40;
const INVALIDAR_SEMAFORO: u32 = 0x51;
const INVALIDAR_PEDIDO: u32 = 0x63;
const INVALIDAR_HECHO: u32 = 0x75;
const INVALIDAR_RANGO: u32 = 0x87;
const CONTEXTO_BASE: u32 = 0xab;
const CONTEXTO_DESDE: u32 = 0xcb;
const CONTEXTO_HASTA: u32 = 0xeb;

// Desplazamientos desde MC_VM_FB_OFFSET.
const VIDEO_FISICA: u32 = 0x00;
const APERTURA_PAGINA: u32 = 0x01;
const VIDEO_DESDE: u32 = 0x15;
const VIDEO_HASTA: u32 = 0x16;
const AGP_HASTA: u32 = 0x17;
const AGP_DESDE: u32 = 0x18;
const AGP_BASE: u32 = 0x19;
const APERTURA_DESDE: u32 = 0x1a;
const APERTURA_HASTA: u32 = 0x1b;
const L1_CONTROL: u32 = 0x1c;

/// L1 encendida, modo de acceso 3 (la apertura del sistema va directa y lo
/// demás por tablas), manejador avanzado, sin caché por omisión y ATC.
const L1_BITS: u32 = 0x1 | 0x18 | 0x20 | 0x40 | 0x1800 | 0x2000;
const L1_VALOR: u32 = 0x1 | 3 << 3 | 0x40 | 3 << 11 | 0x2000;
/// Caché L2 y fragmentos encendidos; identidad del contexto 1 en modo 1.
const L2_BITS: u32 = 0x1 | 0x2 | 0x100 | 0x4_0000 | 0x18_0000 | 0x3e0_0000;
const L2_VALOR: u32 = 0x1 | 0x2 | 1 << 19;
/// Valor de reinicio con BANK_SELECT 9 y fragmento grande 6.
const L2_VALOR3: u32 = (0x8010_0007 & !0x3f & !0xf_8000) | 9 | 6 << 15;
/// Valor de reinicio con los pedidos de tablas sin dirección física.
const L2_VALOR4: u32 = 0xc1 & !0xc0;
/// Todo fallo se manda a la página de descarte en vez de detener al cliente.
const FALLOS_DESVIADOS: u32 = 0x1ffc;
const CONTEXTO_ENCENDIDO: u32 = 1;
const CONTEXTO_REINTENTOS: u32 = 0x180;
/// Un acceso sin página o sin permiso se repite hasta que la haya: en esta
/// familia, sin reintento el motor se queda colgado (E-206). La página la pone
/// `Espacios::desviar`.
const CONTEXTO_REINTENTAR: u32 = 0x80;
/// Reintento mientras una página se mueve, y aviso también de los reintentos.
const FALLOS_CON_REINTENTO: u32 = 1 << 18 | 1 << 19;
/// Interrupción y desvío a la página de descarte, por cada clase de fallo.
const CONTEXTO_FALLOS: u32 = 0x7f_fe00;
/// Tablas de cuatro niveles, con bloques de 512 páginas.
const CONTEXTO_NIVELES: u32 = 3 << 1;
const CONTEXTO_FORMA: u32 = 0x7e;

/// Dónde está la memoria de video en el espacio de la gráfica y en el físico.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Video {
    pub desde: u64,
    pub hasta: u64,
    /// Dirección física de su primer byte, la que llevan tablas y punteros a tablas.
    pub fisica: u64,
}

impl Video {
    pub fn contiene(&self, direccion: u64) -> bool {
        direccion >= self.desde && direccion <= self.hasta
    }

    pub fn a_fisica(&self, direccion: u64) -> u64 {
        direccion - self.desde + self.fisica
    }
}

/// Qué hacer con lo que el concentrador tenga en vuelo al vaciar la TLB.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Vaciado {
    /// Se agregaron páginas: basta con que se vuelvan a leer las tablas.
    Ligero = 0,
    /// Se quitaron páginas: espera además a que termine lo que ya las usaba.
    Completo = 2,
}

/// Un fallo de memoria con todo lo que dice el aparato.
#[derive(Clone, Debug)]
pub struct FalloMemoria {
    pub grafico: bool,
    pub direccion: u64,
    pub vmid: u32,
    pub cliente: u32,
    pub escritura: bool,
    pub ejecucion: bool,
    /// El aparato repite el acceso hasta que haya página.
    pub reintenta: bool,
    pub estado: u32,
    /// Por qué no se le pudo dar página, si no se pudo.
    pub sin_pagina: Option<String>,
    pub veces: u32,
}

impl FalloMemoria {
    pub fn texto(&self) -> String {
        let acceso = match (self.ejecucion, self.escritura) {
            (true, _) => "ejecución",
            (false, true) => "escritura",
            (false, false) => "lectura",
        };
        let e = self.estado;
        format!(
            "fallo de memoria en {}: {} de {:#x}, VMID {}, cliente {} ({}), permisos negados {:#x}, error de tablas {}, error de mapeo {}, más fallos {}, estado {:#010x}, {}, veces {}{}",
            if self.grafico { "GFXHUB" } else { "MMHUB" },
            acceso,
            self.direccion,
            self.vmid,
            self.cliente,
            nombre_cliente(self.grafico, self.cliente, e & 1 << 18 != 0),
            e >> 4 & 0xf,
            e >> 1 & 7,
            e >> 8 & 1,
            e & 1,
            e,
            if self.reintenta { "con reintento" } else { "sin reintento" },
            self.veces,
            self.sin_pagina.as_ref().map_or(String::new(), |p| format!(", y sin página que darle: {p}"))
        )
    }
}

fn nombre_cliente(grafico: bool, cliente: u32, escritura: bool) -> &'static str {
    if grafico {
        const NOMBRES: [&str; 13] =
            ["CB", "DB", "IA", "WD", "CPF", "CPC", "CPG", "RLC", "TCP", "SQC instrucciones", "SQC datos", "SQG", "PA"];
        return NOMBRES.get(cliente as usize).copied().unwrap_or("desconocido");
    }
    match (cliente, escritura) {
        (0, _) => "MP1",
        (1, _) => "MP0",
        (2, _) => "HDP",
        (3, true) => "XDP",
        (4, false) | (7, true) => "pantalla",
        (5, false) | (8, true) => "pantalla VGA",
        (6, true) => "depuración",
        (9, true) => "pantalla escritura",
        (13, false) => "UTCL2",
        (19, false) => "TLS",
        (26, _) => "OSS",
        (27, _) => "SDMA0",
        (28, _) => "VCN",
        (29, _) => "VCNU",
        (30, _) => "JPEG",
        _ => "desconocido",
    }
}

#[derive(Clone, Copy)]
pub struct Concentrador {
    grafico: bool,
    l2: Reg,
    mc: Reg,
}

pub const GRAFICO: Concentrador =
    Concentrador { grafico: true, l2: Reg(Bloque::Gc, 0, 0x840), mc: Reg(Bloque::Gc, 0, 0x96b) };
pub const GENERAL: Concentrador =
    Concentrador { grafico: false, l2: Reg(Bloque::Mmhub, 0, 0x680), mc: Reg(Bloque::Mmhub, 0, 0x817) };

impl Concentrador {
    pub fn nombre(&self) -> &'static str {
        if self.grafico { "GFXHUB" } else { "MMHUB" }
    }

    pub fn video(&self, regs: &dyn Registros) -> R<Video> {
        let base = self.mc.mas(VIDEO_DESDE).leer(regs);
        let tope = self.mc.mas(VIDEO_HASTA).leer(regs);
        let fisica = self.mc.mas(VIDEO_FISICA).leer(regs);
        let v = Video {
            desde: u64::from(base & 0xff_ffff) << 24,
            hasta: u64::from(tope & 0xff_ffff) << 24 | 0xff_ffff,
            fisica: u64::from(fisica & 0xff_ffff) << 24,
        };
        if base == 0 || base == u32::MAX || v.hasta <= v.desde {
            return Err(Falla::nueva(format!(
                "{}: el firmware no dejó fijada la memoria de video (base {base:#x}, tope {tope:#x}, física {fisica:#x})",
                self.nombre()
            )));
        }
        Ok(v)
    }

    /// Programa aperturas, cachés, el contexto 0 (la GART) y los contextos de
    /// clientes, sin tabla. La apertura del sistema sigue cubriendo la memoria
    /// de video entera: por ahí lee la pantalla encendida. `fuera` (física, de
    /// video) recibe lo que cae fuera de las aperturas y `descarte` (de bus, del
    /// sistema) lo que falla al traducirse.
    // Zona protegida: el orden y la apertura (docs/declaraciones/video-gpu.md).
    pub fn programar(&self, regs: &dyn Registros, video: &Video, gart: (u64, u64, u64), fuera: u64, descarte: u64) -> R<()> {
        let (tabla, desde, hasta) = gart;
        self.fijar_tabla(regs, 0, tabla);
        self.par(regs, CONTEXTO_DESDE, desde >> 12);
        self.par(regs, CONTEXTO_HASTA, hasta >> 12);

        self.mc.mas(AGP_BASE).escribir(regs, 0);
        self.mc.mas(AGP_DESDE).escribir(regs, 0xff_ffff);
        self.mc.mas(AGP_HASTA).escribir(regs, 0);
        self.mc.mas(APERTURA_DESDE).escribir(regs, (video.desde >> 18) as u32);
        // Uno más que el final: esta familia falla en la última página si no.
        self.mc.mas(APERTURA_HASTA).escribir(regs, (video.hasta >> 18) as u32 + 1);
        self.mc.mas(APERTURA_PAGINA).escribir(regs, (fuera >> 12) as u32);
        self.mc.mas(APERTURA_PAGINA + 1).escribir(regs, (fuera >> 44) as u32);
        self.par(regs, FALLO_PAGINA, descarte >> 12);
        self.l2.mas(FALLO_CONTROL2).cambiar(regs, FALLOS_CON_REINTENTO, FALLOS_CON_REINTENTO);

        self.mc.mas(L1_CONTROL).cambiar(regs, L1_BITS, L1_VALOR);
        self.l2.mas(L2_CONTROL).cambiar(regs, L2_BITS, L2_VALOR);
        self.l2.mas(L2_CONTROL2).cambiar(regs, 3, 3);
        self.l2.mas(L2_CONTROL3).escribir(regs, L2_VALOR3);
        self.l2.mas(L2_CONTROL4).escribir(regs, L2_VALOR4);

        self.l2.mas(CONTEXTO_CONTROL).cambiar(
            regs,
            CONTEXTO_ENCENDIDO | CONTEXTO_FORMA | CONTEXTO_REINTENTOS | CONTEXTO_FALLOS,
            CONTEXTO_ENCENDIDO | CONTEXTO_FALLOS,
        );
        self.par(regs, IDENTIDAD_DESDE, 0xf_ffff_ffff);
        self.par(regs, IDENTIDAD_HASTA, 0);
        self.par(regs, IDENTIDAD_FISICA, 0);
        for vmid in 1..16 {
            self.l2.mas(CONTEXTO_CONTROL + vmid).cambiar(
                regs,
                CONTEXTO_ENCENDIDO | CONTEXTO_FORMA | CONTEXTO_REINTENTOS | CONTEXTO_FALLOS,
                CONTEXTO_ENCENDIDO | CONTEXTO_NIVELES | CONTEXTO_REINTENTAR | CONTEXTO_FALLOS,
            );
            self.par(regs, CONTEXTO_DESDE + 2 * vmid, 0);
            self.par(regs, CONTEXTO_HASTA + 2 * vmid, (1 << 36) - 1);
            self.quitar_tabla(regs, vmid);
        }
        for motor in 0..MOTORES_INVALIDACION {
            self.l2.mas(INVALIDAR_RANGO + 2 * motor).escribir(regs, u32::MAX);
            self.l2.mas(INVALIDAR_RANGO + 2 * motor + 1).escribir(regs, 0x1f);
        }
        self.l2.mas(FALLO_CONTROL).cambiar(regs, FALLOS_DESVIADOS, FALLOS_DESVIADOS);
        self.vaciar(regs, 0, Vaciado::Ligero)
    }

    /// Un valor de 64 bits en dos registros seguidos de la caché L2.
    fn par(&self, regs: &dyn Registros, r: u32, valor: u64) {
        self.l2.mas(r).escribir(regs, valor as u32);
        self.l2.mas(r + 1).escribir(regs, (valor >> 32) as u32);
    }

    /// Pone la tabla raíz de `vmid`, por su dirección física.
    pub fn fijar_tabla(&self, regs: &dyn Registros, vmid: u32, fisica: u64) {
        self.par(regs, CONTEXTO_BASE + 2 * vmid, fisica | 1);
    }

    /// Deja `vmid` sin tabla: todo lo que pida falla.
    pub fn quitar_tabla(&self, regs: &dyn Registros, vmid: u32) {
        self.par(regs, CONTEXTO_BASE + 2 * vmid, 0);
    }

    /// Vacía la TLB de `vmid` y espera la confirmación. En el MMHUB toma antes
    /// el semáforo del motor: sin él la confirmación se pierde si el bloque
    /// entra o sale de ahorro en medio.
    pub fn vaciar(&self, regs: &dyn Registros, vmid: u32, modo: Vaciado) -> R<()> {
        let semaforo = self.l2.mas(INVALIDAR_SEMAFORO + MOTOR_INVALIDACION);
        let pedido = self.l2.mas(INVALIDAR_PEDIDO + MOTOR_INVALIDACION);
        let hecho = self.l2.mas(INVALIDAR_HECHO + MOTOR_INVALIDACION);
        // Leerlo en 1 es tenerlo.
        let tomado = if self.grafico {
            Ok(1)
        } else {
            semaforo.esperar(regs, "semáforo de invalidación del MMHUB", 1, 1, PLAZO_SEMAFORO_US)
        };
        // Páginas y los tres niveles de tablas de L2, y las páginas de L1.
        pedido.escribir(regs, 1 << vmid | (modo as u32) << 16 | 0x1f << 18);
        if self.grafico {
            // Sin esta lectura se vería la confirmación del pedido anterior.
            pedido.leer(regs);
        }
        let r = hecho.esperar(regs, "vaciado de la TLB", 1 << vmid, 1 << vmid, PLAZO_VACIADO_US);
        if !self.grafico {
            semaforo.escribir(regs, 0);
        }
        match (r, tomado) {
            (Ok(_), _) => Ok(()),
            (Err(e), Ok(_)) => Err(Falla::nueva(format!("{} VMID {vmid}: {e}", self.nombre()))),
            (Err(e), Err(s)) => Err(Falla::nueva(format!("{} VMID {vmid}: {e}; antes, {s}", self.nombre()))),
        }
    }

    /// Lee el fallo retenido y suelta el registro para el siguiente.
    pub fn tomar_estado_fallo(&self, regs: &dyn Registros) -> u32 {
        if self.grafico {
            // La primera lectura del GC tras un fallo puede venir atrasada.
            self.l2.mas(FALLO_ESTADO).leer(regs);
        }
        let estado = self.l2.mas(FALLO_ESTADO).leer(regs);
        self.l2.mas(FALLO_CONTROL).cambiar(regs, 1, 1);
        estado
    }

    pub fn informe(&self, regs: &dyn Registros) -> String {
        format!(
            "{}: L1 {:#x}, L2 {:#x} estado {:#x}, contexto 0 {:#x}, apertura {:#x}-{:#x}, fallo retenido {:#x}",
            self.nombre(),
            self.mc.mas(L1_CONTROL).leer(regs),
            self.l2.mas(L2_CONTROL).leer(regs),
            self.l2.mas(L2_ESTADO).leer(regs),
            self.l2.mas(CONTEXTO_CONTROL).leer(regs),
            u64::from(self.mc.mas(APERTURA_DESDE).leer(regs)) << 18,
            u64::from(self.mc.mas(APERTURA_HASTA).leer(regs)) << 18,
            self.l2.mas(FALLO_ESTADO).leer(regs)
        )
    }
}
