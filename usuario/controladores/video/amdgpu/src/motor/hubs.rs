//! Los dos concentradores de memoria (GFXHUB y MMHUB) de Vega a RDNA 4. Hacen
//! lo mismo que los de Renoir (`gmc::v9::concentrador`), con los registros en
//! otro lugar: `Sitio` dice dónde. El orden es el de AMD, igual en todos.

use super::perfil::{Gen, Perfil, Version};
use crate::gmc::v9::concentrador::{Vaciado, Video};
use crate::gpu::generacion::{Mapa, Parte};
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Falla, R, Registros};
use alloc::format;
use alloc::string::String;

/// Dónde está cada grupo de registros de un concentrador.
#[derive(Clone, Copy)]
struct Sitio {
    segmento: usize,
    /// MC_VM_FB_LOCATION_BASE; detrás van el tope, el AGP, la apertura y la L1.
    video: u32,
    /// MC_VM_FB_OFFSET; detrás, la página de lo que cae fuera.
    fisica: u32,
    /// VM_L2_CNTL; detrás, los controles 2 y 3 y el estado.
    l2: u32,
    l2_4: u32,
    /// Los GFX9 no lo tienen.
    l2_5: Option<u32>,
    /// VM_L2_PROTECTION_FAULT_CNTL; detrás, el control 2.
    fallo: u32,
    estado: u32,
    descarte: u32,
    identidad: u32,
    contexto: u32,
    base: u32,
    /// VM_INVALIDATE_ENG0_SEM.
    semaforo: u32,
    /// VM_L2_BANK_SELECT_RESERVED_CID2.
    banco: u32,
}

macro_rules! sitio {
    ($seg:literal, $video:literal, $fisica:literal, $l2:literal, $l24:literal, $l25:expr, $fallo:literal, $estado:literal,
     $descarte:literal, $identidad:literal, $contexto:literal, $base:literal, $semaforo:literal, $banco:literal) => {
        Sitio {
            segmento: $seg,
            video: $video,
            fisica: $fisica,
            l2: $l2,
            l2_4: $l24,
            l2_5: $l25,
            fallo: $fallo,
            estado: $estado,
            descarte: $descarte,
            identidad: $identidad,
            contexto: $contexto,
            base: $base,
            semaforo: $semaforo,
            banco: $banco,
        }
    };
}

const GFX_9_0: Sitio = sitio!(0, 0x980, 0x96b, 0x840, 0x857, None, 0x847, 0x84b, 0x84e, 0x851, 0x880, 0x8eb, 0x891, 0x85a);
const GFX_10_1: Sitio = sitio!(0, 0x1720, 0x170b, 0x15e0, 0x15f8, Some(0x1601), 0x15e8, 0x15ec, 0x15ef, 0x15f2, 0x1620, 0x168b, 0x1631, 0x15fb);
const GFX_10_3: Sitio = sitio!(0, 0x16fc, 0x16e7, 0x15bc, 0x15d4, Some(0x15dc), 0x15c4, 0x15c8, 0x15cb, 0x15ce, 0x15fc, 0x1667, 0x160d, 0x15d7);
const GFX_11_0: Sitio = sitio!(0, 0x1678, 0x15a7, 0x15bc, 0x15d4, Some(0x15da), 0x15c4, 0x15c8, 0x15cb, 0x15ce, 0x1688, 0x16f3, 0x1699, 0x15d7);
const GFX_11_0_3: Sitio = sitio!(0, 0x1688, 0x15a7, 0x15c0, 0x15d8, Some(0x15de), 0x15c8, 0x15cc, 0x15cf, 0x15d2, 0x1698, 0x1703, 0x16a9, 0x15db);
const GFX_11_5: Sitio = sitio!(0, 0x167c, 0x15a7, 0x15c0, 0x15d8, Some(0x15de), 0x15c8, 0x15cc, 0x15cf, 0x15d2, 0x168c, 0x16f7, 0x169d, 0x15db);
const GFX_12: Sitio = sitio!(0, 0x1614, 0x15a7, 0x15c4, 0x15dd, Some(0x15e3), 0x15cc, 0x15d0, 0x15d4, 0x15d7, 0x1624, 0x168f, 0x1635, 0x15e0);
const MM_1_0: Sitio = sitio!(0, 0x82c, 0x817, 0x680, 0x697, None, 0x687, 0x68b, 0x68e, 0x691, 0x6c0, 0x72b, 0x6d1, 0x69a);
const MM_2_0_0: Sitio = sitio!(0, 0x86c, 0x857, 0x680, 0x698, Some(0x6a1), 0x688, 0x68c, 0x68f, 0x692, 0x6c0, 0x72b, 0x6d1, 0x69b);
const MM_2_3_0: Sitio = sitio!(1, 0x8ec, 0x8d7, 0x700, 0x718, Some(0x720), 0x708, 0x70c, 0x70f, 0x712, 0x740, 0x940, 0xa00, 0x71b);
const MM_3_0_0: Sitio = sitio!(0, 0x8ec, 0x8d7, 0x700, 0x718, Some(0x71e), 0x708, 0x70c, 0x70f, 0x712, 0x740, 0x7ab, 0x751, 0x71b);
const MM_3_0_1: Sitio = sitio!(1, 0x8ec, 0x8d7, 0x700, 0x718, Some(0x71e), 0x708, 0x70c, 0x70f, 0x712, 0x740, 0x7ab, 0x751, 0x71b);
const MM_3_0_2: Sitio = sitio!(0, 0x86c, 0x857, 0x680, 0x698, Some(0x69e), 0x688, 0x68c, 0x68f, 0x692, 0x6c0, 0x72b, 0x6d1, 0x69b);
const MM_3_3_0: Sitio = sitio!(1, 0x9ec, 0x9d7, 0x800, 0x818, Some(0x81e), 0x808, 0x80c, 0x80f, 0x812, 0x840, 0x8ab, 0x851, 0x81b);
const MM_4_1_0: Sitio = sitio!(0, 0x554, 0x4c7, 0x4e4, 0x4fd, Some(0x503), 0x4ec, 0x4f0, 0x4f4, 0x4f7, 0x564, 0x5cf, 0x575, 0x500);

/// En el MMHUB 2.3 los registros de cada contexto y de cada motor de
/// invalidación van juntos, de ocho en ocho.
const PASO_JUNTO: u32 = 8;
const CONTEXTOS_SEPARADOS: u32 = 0x20;
const MOTORES_SEPARADOS: u32 = 0x12;

/// El motor de invalidación del procesador; ninguno más lo usa.
const MOTOR: u32 = 17;
const MOTORES: u32 = 18;
const PLAZO_SEMAFORO_US: u64 = 10_000;
const PLAZO_VACIADO_US: u64 = 100_000;

// Desde `video`.
const TOPE: u32 = 1;
const AGP_HASTA: u32 = 2;
const AGP_DESDE: u32 = 3;
const AGP_BASE: u32 = 4;
const APERTURA_DESDE: u32 = 5;
const APERTURA_HASTA: u32 = 6;
const L1: u32 = 7;

/// L2_CNTL: caché encendida y modo de identidad 1 del contexto 1.
const L2_BITS: u32 = 0x1 | 0x2 | 0x100 | 0x800 | 0x4_0000 | 0x18_0000 | 0x3e0_0000;
const L2_VALOR: u32 = 0x1 | 1 << 19;
const L2_FRAGMENTOS: u32 = 1 << 1;
const L2_FUERA_AL_SISTEMA: u32 = 1 << 11;
/// Los valores de reinicio de los controles 3 a 5, ya con BANK_SELECT 9 y
/// fragmento grande 6; sin pedidos físicos; y sin fragmento chico.
const L2_3: u32 = (0x8010_0007 & !0x3f & !0xf_8000) | 9 | 6 << 15;
/// El GFXHUB del RDNA 3 y el del 4 traen además este bit.
const L2_3_EXTRA: u32 = 1 << 17;
const L2_4: u32 = 0xc1 & !0xc0;
const L2_5: u32 = 0x3fe0 & !0x1f;
const FALLOS_DESVIADOS: u32 = 0x1ffc;
/// CNTL2: reintento mientras una página se mueve, y aviso de los reintentos.
const FALLO_REINTENTO_AL_MOVER: u32 = 1 << 18;
const FALLO_AVISAR_REINTENTO: u32 = 1 << 19;

#[derive(Clone, Copy)]
pub struct Hub {
    parte: Parte,
    s: Sitio,
    gen_: Gen,
    /// Los contextos y los motores van juntos (MMHUB 2.3).
    junto: bool,
    /// En el MMHUB 4.1 y el GFXHUB 12 los campos del contexto corren un bit.
    corrido: bool,
    reintenta: bool,
    /// La confirmación se pierde sin el semáforo si el bloque entra en ahorro.
    con_semaforo: bool,
    /// La última página de la apertura falla si no se le suma una (Raven 2).
    apertura_de_mas: bool,
    l2_3: u32,
    /// El MMHUB 3.3 tiene un segundo lector de tablas y separa a la pantalla.
    con_saw: bool,
}

pub fn hub(p: &Perfil, parte: Parte) -> R<Hub> {
    let s = match parte {
        Parte::Grafico => match (p.gen_, p.gc) {
            (Gen::G9, _) => GFX_9_0,
            (Gen::G10, _) => GFX_10_1,
            (Gen::G103, _) => GFX_10_3,
            (Gen::G11, (11, 0, 3)) => GFX_11_0_3,
            (Gen::G11, (11, 5, _)) => GFX_11_5,
            (Gen::G11, _) => GFX_11_0,
            (Gen::G12, _) => GFX_12,
        },
        Parte::General => sitio_general(p.mmhub)
            .ok_or_else(|| Falla::nueva(format!("no soportado: concentrador de memoria {:?}", p.mmhub)))?,
    };
    let grafico = parte == Parte::Grafico;
    // El 11.0.3 y los 11.5 arrancan con el valor de todos los demás.
    let extra = grafico && (matches!(p.gc, (11, 0, 0..=2 | 4)) || p.gen_ == Gen::G12);
    Ok(Hub {
        parte,
        s,
        gen_: p.gen_,
        junto: !grafico && matches!(p.mmhub, (2, 3 | 4, _)),
        corrido: p.gen_ == Gen::G12,
        reintenta: p.reintenta(),
        con_semaforo: !grafico && !p.picasso(),
        apertura_de_mas: p.gc == (9, 2, 2),
        l2_3: L2_3 | if extra { L2_3_EXTRA } else { 0 },
        con_saw: !grafico && matches!(p.mmhub, (3, 3 | 4, _)),
    })
}

fn sitio_general(mmhub: Version) -> Option<Sitio> {
    Some(match mmhub {
        (9, 0..=4, _) => MM_1_0,
        (2, 0 | 1, _) => MM_2_0_0,
        (2, 3 | 4, _) => MM_2_3_0,
        (3, 0, 0) => MM_3_0_0,
        (3, 0, 1) => MM_3_0_1,
        (3, 0, 2) => MM_3_0_2,
        (3, 3 | 4, _) => MM_3_3_0,
        (4, 1, 0) => MM_4_1_0,
        _ => return None,
    })
}

/// De dónde se lee la base de la memoria de video en el espacio de la gráfica.
pub fn registro_base_video(mmhub: Version) -> Option<Reg> {
    sitio_general(mmhub).map(|s| Reg(Bloque::Mmhub, s.segmento, s.video))
}

impl Hub {
    pub fn nombre(&self) -> &'static str {
        if self.parte == Parte::Grafico { "GFXHUB" } else { "MMHUB" }
    }

    fn reg(&self, r: u32) -> Reg {
        Reg(if self.parte == Parte::Grafico { Bloque::Gc } else { Bloque::Mmhub }, self.s.segmento, r)
    }

    fn par(&self, regs: &dyn Registros, r: u32, valor: u64) {
        self.reg(r).escribir(regs, valor as u32);
        self.reg(r + 1).escribir(regs, (valor >> 32) as u32);
    }

    /// Base (0), principio (1) y final (2) de las tablas de `vmid`.
    fn contexto(&self, vmid: u32, cual: u32) -> u32 {
        if self.junto {
            self.s.base + vmid * PASO_JUNTO + cual * 2
        } else {
            self.s.base + vmid * 2 + cual * CONTEXTOS_SEPARADOS
        }
    }

    /// Semáforo (0), pedido (1) y confirmación (2) de un motor de invalidación.
    fn motor(&self, motor: u32, cual: u32) -> Reg {
        self.reg(if self.junto {
            self.s.semaforo + motor * PASO_JUNTO + cual
        } else {
            self.s.semaforo + motor + cual * MOTORES_SEPARADOS
        })
    }

    fn rango(&self, motor: u32) -> u32 {
        if self.junto {
            self.s.semaforo + motor * PASO_JUNTO + 3
        } else {
            self.s.semaforo + 3 * MOTORES_SEPARADOS + motor * 2
        }
    }

    pub fn video(&self, regs: &dyn Registros) -> R<Video> {
        let base = self.reg(self.s.video).leer(regs);
        let tope = self.reg(self.s.video + TOPE).leer(regs);
        let fisica = self.reg(self.s.fisica).leer(regs);
        let v = Video {
            desde: u64::from(base & 0xff_ffff) << 24,
            hasta: u64::from(tope & 0xff_ffff) << 24 | 0xff_ffff,
            fisica: u64::from(fisica & 0xff_ffff) << 24,
        };
        if base == u32::MAX || tope == u32::MAX || v.hasta <= v.desde {
            return Err(Falla::nueva(format!(
                "{}: el firmware no dejó fijada la memoria de video (base {base:#x}, tope {tope:#x}, física {fisica:#x})",
                self.nombre()
            )));
        }
        Ok(v)
    }

    pub fn programar(&self, regs: &dyn Registros, m: &Mapa) -> R<()> {
        let (tabla, desde, hasta) = m.gart;
        let grafico = self.parte == Parte::Grafico;
        let v9 = self.gen_ == Gen::G9;
        self.fijar_tabla(regs, 0, tabla);
        self.par(regs, self.contexto(0, 1), desde >> 12);
        self.par(regs, self.contexto(0, 2), hasta >> 12);

        let mc = |r: u32| self.reg(self.s.video + r);
        mc(AGP_BASE).escribir(regs, 0);
        mc(AGP_DESDE).escribir(regs, 0xff_ffff);
        mc(AGP_HASTA).escribir(regs, 0);
        mc(APERTURA_DESDE).escribir(regs, (m.video.desde >> 18) as u32);
        mc(APERTURA_HASTA).escribir(regs, (m.video.hasta >> 18) as u32 + u32::from(self.apertura_de_mas));
        self.reg(self.s.fisica + 1).escribir(regs, (m.fuera >> 12) as u32);
        self.reg(self.s.fisica + 2).escribir(regs, (m.fuera >> 44) as u32);
        self.par(regs, self.s.descarte, m.descarte >> 12);
        let mut control2 = FALLO_REINTENTO_AL_MOVER;
        if grafico {
            control2 |= FALLO_AVISAR_REINTENTO;
        }
        self.reg(self.s.fallo + 1).cambiar(regs, control2, control2);

        // L1 encendida, modo de acceso 3, manejador avanzado y sin caché por
        // omisión; ATC solo en los GFX9.
        let tipo = if matches!(self.gen_, Gen::G9 | Gen::G12) { (0x1800, 3 << 11) } else { (0x3800, 3 << 11) };
        let atc = if v9 { 1 << 13 } else { 0 };
        mc(L1).cambiar(regs, 0x1 | 0x18 | 0x20 | 0x40 | 0x780 | tipo.0 | atc, 0x1 | 3 << 3 | 0x40 | tipo.1 | atc);
        let l2 = L2_VALOR | if v9 { L2_FRAGMENTOS } else { L2_FUERA_AL_SISTEMA };
        let bits = if v9 { L2_BITS & !L2_FUERA_AL_SISTEMA } else { L2_BITS };
        self.reg(self.s.l2).cambiar(regs, bits, l2);
        self.reg(self.s.l2 + 1).cambiar(regs, 3, 3);
        self.reg(self.s.l2 + 2).escribir(regs, self.l2_3);
        self.reg(self.s.l2_4).escribir(regs, L2_4);
        if let Some(r) = self.s.l2_5 {
            self.reg(r).escribir(regs, L2_5);
        }

        // Campos del contexto: encendido, niveles, tamaño de bloque,
        // reintentos y las catorce clases de fallo.
        let c = u32::from(self.corrido);
        let forma = 0x6 | 0x78 << c;
        let reintentos = 0x180 << c;
        let fallos = 0x7f_fe00 << c;
        let reintentar = if self.reintenta { 0x80 << c } else { 0 };
        let todos = 1 | forma | reintentos | fallos;
        self.reg(self.s.contexto).cambiar(regs, todos, 1 | fallos);
        self.par(regs, self.s.identidad, 0xf_ffff_ffff);
        self.par(regs, self.s.identidad + 2, 0);
        self.par(regs, self.s.identidad + 4, 0);
        for vmid in 1..16 {
            self.reg(self.s.contexto + vmid).cambiar(regs, todos, 1 | 3 << 1 | reintentar | fallos);
            self.par(regs, self.contexto(vmid, 1), 0);
            self.par(regs, self.contexto(vmid, 2), (1 << 36) - 1);
            self.quitar_tabla(regs, vmid);
        }
        for motor in 0..MOTORES {
            self.par(regs, self.rango(motor), 0x1f_ffff_ffff);
        }
        if self.con_saw {
            self.programar_saw(regs, m);
        }
        self.reg(self.s.fallo).cambiar(regs, FALLOS_DESVIADOS, FALLOS_DESVIADOS);
        self.vaciar(regs, 0, Vaciado::Ligero)
    }

    /// El segundo lector de tablas del MMHUB 3.3 y su aislamiento (TLS).
    fn programar_saw(&self, regs: &dyn Registros, m: &Mapa) {
        const BASE: u32 = 0x70a;
        const DESDE: u32 = 0x70c;
        const HASTA: u32 = 0x70e;
        const CONTROL: u32 = 0x708;
        const APAGADOS: u32 = 0x710;
        const CONTROL4: u32 = 0x707;
        let (tabla, desde, hasta) = m.gart;
        self.par(regs, BASE, tabla >> 12);
        self.par(regs, DESDE, desde >> 12);
        self.par(regs, HASTA, hasta >> 12);
        self.reg(CONTROL).cambiar(regs, 0x7, 1);
        // Solo el contexto 0, con sus tablas leídas por las cachés del procesador.
        self.reg(APAGADOS).escribir(regs, 0xfffe);
        self.reg(CONTROL4).cambiar(regs, 0x900, 0x900);
        for (r, valor) in [(0xa4, 0), (0x163, 3)] {
            self.reg(r).escribir(regs, valor);
        }
    }

    pub fn fijar_tabla(&self, regs: &dyn Registros, vmid: u32, fisica: u64) {
        self.par(regs, self.contexto(vmid, 0), fisica | 1);
    }

    pub fn quitar_tabla(&self, regs: &dyn Registros, vmid: u32) {
        self.par(regs, self.contexto(vmid, 0), 0);
    }

    pub fn vaciar(&self, regs: &dyn Registros, vmid: u32, modo: Vaciado) -> R<()> {
        let (semaforo, pedido, hecho) = (self.motor(MOTOR, 0), self.motor(MOTOR, 1), self.motor(MOTOR, 2));
        let tomado = if self.con_semaforo {
            semaforo.esperar(regs, "semáforo de invalidación", 1, 1, PLAZO_SEMAFORO_US)
        } else {
            Ok(1)
        };
        // Páginas y tres niveles de la L2, y páginas de la L1.
        let cuales = if self.gen_ == Gen::G9 { 0x1f << 18 } else { 0x1f << 19 };
        pedido.escribir(regs, 1 << vmid | (modo as u32) << 16 | cuales);
        if self.parte == Parte::Grafico && self.gen_ < Gen::G103 {
            // Sin esta lectura se vería la confirmación del pedido anterior.
            pedido.leer(regs);
        }
        let r = hecho.esperar(regs, "vaciado de la TLB", 1 << vmid, 1 << vmid, PLAZO_VACIADO_US);
        if self.con_semaforo {
            semaforo.escribir(regs, 0);
        }
        if self.parte == Parte::General && self.gen_ >= Gen::G11 {
            // Invalidación privada, que en estos va aparte.
            let banco = self.reg(self.s.banco);
            banco.cambiar(regs, 1 << 25, 1 << 25);
            banco.leer(regs);
        }
        match (r, tomado) {
            (Ok(_), _) => Ok(()),
            (Err(e), Ok(_)) => Err(Falla::nueva(format!("{} VMID {vmid}: {e}", self.nombre()))),
            (Err(e), Err(s)) => Err(Falla::nueva(format!("{} VMID {vmid}: {e}; antes, {s}", self.nombre()))),
        }
    }

    pub fn tomar_estado_fallo(&self, regs: &dyn Registros) -> u32 {
        let r = self.reg(self.s.estado);
        if self.parte == Parte::Grafico {
            // La primera lectura del GC tras un fallo puede venir atrasada.
            r.leer(regs);
        }
        let estado = r.leer(regs);
        self.reg(self.s.fallo).cambiar(regs, 1, 1);
        estado
    }

    pub fn informe(&self, regs: &dyn Registros) -> String {
        let l = |r: u32| self.reg(r).leer(regs);
        format!(
            "{}: L1 {:#x}, L2 {:#x} estado {:#x}, contexto 0 {:#x}, apertura {:#x}-{:#x}, fallo retenido {:#x}",
            self.nombre(),
            l(self.s.video + L1),
            l(self.s.l2),
            l(self.s.l2 + 3),
            l(self.s.contexto),
            u64::from(l(self.s.video + APERTURA_DESDE)) << 18,
            u64::from(l(self.s.video + APERTURA_HASTA)) << 18,
            l(self.s.estado)
        )
    }
}
