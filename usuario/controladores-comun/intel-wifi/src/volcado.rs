//! Lo que el firmware dejó escrito al fallar, entero (D-035).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::chip::Familia;
use crate::reg::*;
use crate::transporte::Transporte;

/// Dónde están los registros de errores, dentro del chip. Los dice el archivo del
/// firmware y los confirma su señal de vida; 0 es que no hay.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tablas {
    pub lmac: [u32; 2],
    pub umac: u32,
}

const LMAC: [&str; 38] = [
    "válido",
    "error",
    "estado TRM 0",
    "estado TRM 1",
    "salto 2",
    "interrupción 1",
    "interrupción 2",
    "dato 1",
    "dato 2",
    "dato 3",
    "hora de baliza",
    "TSF bajo",
    "TSF alto",
    "GP1",
    "GP2",
    "tipo de firmware",
    "versión mayor",
    "versión menor",
    "chip",
    "placa",
    "contador de programa",
    "marco",
    "pila",
    "última orden",
    "ISR 0",
    "ISR 1",
    "ISR 2",
    "ISR 3",
    "ISR 4",
    "número de la última orden",
    "espera",
    "L2P control",
    "L2P duración",
    "L2P MH",
    "L2P dirección",
    "relojes",
    "fecha de compilación",
    "FH",
];

const UMAC: [&str; 15] = [
    "válido",
    "error",
    "salto 1",
    "salto 2",
    "interrupción 1",
    "interrupción 2",
    "dato 1",
    "dato 2",
    "dato 3",
    "versión mayor",
    "versión menor",
    "marco",
    "pila",
    "última orden",
    "ISR",
];

fn nombre_error(id: u32) -> &'static str {
    match id & 0x0fff_ffff {
        0x34 => "se venció el vigilante",
        0x35 => "comprobación interna",
        0x37 => "versión del firmware que no va",
        0x38 => "orden mala",
        0x3c => "acción de datos",
        0x3d => "error fatal",
        0x46 => "error del bloque de radio (TRM)",
        0x4c => "interrupción del TRM",
        0x54 => "punto de parada",
        0x5c => "vigilante: recepción llena",
        0x64 => "vigilante: recepción llena y sin buffers",
        0x66 => "lo detuvo el equipo",
        0x7c => "punto de acción",
        0x84 => "interrupción desconocida",
        0x86 => "acción de instrucciones",
        _ => "comprobación avanzada",
    }
}

impl Transporte {
    /// Todo lo que se pueda leer de un fallo, en renglones.
    pub fn volcar(&mut self) -> Vec<String> {
        let mut v = Vec::new();
        if self.ausente || self.comprobar_presencia().is_err() {
            v.push(String::from("el chip ya no está en el bus"));
            return v;
        }
        v.push(format!(
            "chip {:#06x}, radio {:#010x}, GP_CNTRL {:#010x}, HW_IF_CONFIG {:#010x}, RESET {:#010x}, INT {:#010x}, FH_INT {:#010x}",
            self.id.revision,
            self.id.radio,
            self.r.leer32(GP_CNTRL),
            self.r.leer32(HW_IF_CONFIG),
            self.r.leer32(RESET),
            self.r.leer32(INT),
            self.r.leer32(FH_INT_STATUS)
        ));
        let t = self.tablas;
        for (quien, base, campos) in [("LMAC 1", t.lmac[0], &LMAC[..]), ("LMAC 2", t.lmac[1], &LMAC[..]), ("UMAC", t.umac, &UMAC[..])] {
            if base == 0 {
                continue;
            }
            match self.leer_memoria(base, campos.len()) {
                Ok(d) if d.first() == Some(&0) => v.push(format!("{}: sin error anotado", quien)),
                Ok(d) => {
                    let id = d.get(1).copied().unwrap_or(0);
                    let detalle: Vec<String> = campos.iter().zip(&d).map(|(c, n)| format!("{} {:#x}", c, n)).collect();
                    v.push(format!("{}: {:#010x}, {}; {}", quien, id, nombre_error(id), detalle.join(", ")));
                    if id & 0x0fff_ffff == 0x0100_70ed {
                        v.push(String::from("faltan los datos de la plataforma: el archivo .pnvm de este chip"));
                    }
                }
                Err(f) => v.push(format!("{}: {}", quien, f.texto)),
            }
        }
        if self.mac.familia >= Familia::S8000 {
            let nuevo = self.mac.familia >= Familia::S22000;
            let (a, b) = if nuevo { (UMAG_SB_CPU_1_STATUS, UMAG_SB_CPU_2_STATUS) } else { (SB_CPU_1_STATUS, SB_CPU_2_STATUS) };
            let leido = self.con_nic(|t| {
                let mut p = alloc::vec![
                    ("arranque seguro, procesador 1", t.umac(a)),
                    ("procesador 2", t.umac(b)),
                    ("PC del UMAC", t.umac(UREG_UMAC_PC)),
                    ("PC del LMAC", t.umac(UREG_LMAC1_PC)),
                    ("PC del LMAC 2", t.umac(UREG_LMAC2_PC)),
                    ("energía del LMAC", t.umac(if nuevo { WFPM_LMAC1_PD } else { WFPM_ARC1_PD })),
                    ("segundo aparato", t.umac(HPM_SECONDARY_STATE)),
                ];
                if nuevo {
                    p.push(("clave de arranque", t.umac(SB_MODIFY_CFG)));
                    p.extend(FSEQ.iter().map(|(q, d)| (*q, t.prph(*d))));
                }
                p
            });
            match leido {
                Ok(p) => v.push(p.iter().map(|(q, n)| format!("{} {:#x}", q, n)).collect::<Vec<_>>().join(", ")),
                Err(f) => v.push(f.texto),
            }
        }
        if self.mac.familia >= Familia::Bz {
            v.push(format!("FUNC_SCRATCH {:#010x}, IPC {:#010x}", self.r.leer32(FUNC_SCRATCH), self.r.leer32(IPC_STATE)));
        }
        v
    }
}
