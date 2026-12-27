//! El firmware de la tarjeta: reinicio según la generación y la versión que
//! trae, MAC, velocidades, estado del enlace y despertar.

use controlador::familias::red::{Despertar, EstadoEnlace, velocidades};
use controlador::pci::Registros;
use controlador::{Fallo, espera};

use crate::regs::*;

/// Velocidades como se le piden al firmware, en cualquiera de sus formas.
const TASAS: [(u32, u32); 6] = [
    (velocidades::M10, 10),
    (velocidades::M100, 100),
    (velocidades::G1, 1000),
    (velocidades::G2_5, 2500),
    (velocidades::G5, 5000),
    (velocidades::G10, 10_000),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    /// Primera generación con firmware 1.x.
    Fw1,
    /// Primera generación con firmware 2.x o 3.x.
    Fw2,
    /// AQC113 y familia: memoria compartida.
    A2,
}

#[derive(Clone, Copy)]
pub struct Firmware {
    pub tipo: Tipo,
    pub version: u32,
    /// Revisión del silicio de primera generación: 1 (A0), 2 (B0) o 0xA (B1).
    pub revision: u8,
    /// Primer filtro ART que le toca al sistema (segunda generación).
    pub art_base: usize,
    mbox: u32,
}

impl Firmware {
    pub fn texto(&self) -> alloc::string::String {
        alloc::format!("firmware {}.{}.{}", self.version >> 24, self.version >> 16 & 0xff, self.version & 0xffff)
    }

    pub fn a2(&self) -> bool {
        self.tipo == Tipo::A2
    }
}

fn reinicio_global(r: &Registros) {
    r.cambiar32(RX_SYSCONTROL, RESET_DIS, 0);
    r.cambiar32(TX_SYSCONTROL, RESET_DIS, 0);
    r.cambiar32(FW_MPI_RESETCTRL, RESET_DIS, 0);
    r.cambiar32(FW_SOFTRESET, SOFTRESET_DIS, SOFTRESET_RESET);
}

/// Reinicio con cargador en ROM (hay firmware en la memoria de la tarjeta).
fn reinicio_rbl(r: &Registros) -> Result<(), Fallo> {
    r.escribir32(GLB_CTL2, 0x40e1);
    r.escribir32(CPU_SEM0, 1);
    r.escribir32(MBOXIF_POWER_GATING, 0);
    r.escribir32(FW_BOOT_EXIT, 0xdead);
    reinicio_global(r);
    r.escribir32(GLB_CTL2, 0x40e0);
    let mut estado = 0;
    espera::exigir("que termine el cargador del firmware", 10_000_000, || {
        estado = r.leer32(FW_BOOT_EXIT) & 0xffff;
        estado != 0 && estado != 0xdead
    })?;
    match estado {
        0xabba => Ok(()),
        0xf1a7 => Err(Fallo::no_soportado("una tarjeta sin firmware propio (arranque desde el equipo)")),
        _ => Err(Fallo::protocolo(alloc::format!("el cargador del firmware falló con {:#06x}", estado))),
    }
}

/// Reinicio de las revisiones sin cargador en ROM.
fn reinicio_flb(r: &Registros) -> Result<(), Fallo> {
    r.escribir32(GLB_CTL2, 0x40e1);
    espera::pausa_ms(50);
    r.escribir32(NVR_PROVISIONING2, 0x00a0);
    r.escribir32(NVR_INTERFACE1, 0x009f);
    r.escribir32(NVR_INTERFACE1, 0x809f);
    espera::pausa_ms(50);
    r.cambiar32(FW_SOFTRESET, SOFTRESET_DIS, SOFTRESET_RESET);
    r.escribir32(GLB_CTL2, 0x80e0);
    r.escribir32(MBOXIF_POWER_GATING, 0);
    r.escribir32(GENERAL_PROVISIONING9, 1);
    espera::pausa_ms(50);
    r.escribir32(GLB_CTL2, 0x1_80e0);
    espera::exigir("que arranque el firmware", 1_000_000, || r.leer32(DAISY_CHAIN) & 0x10 != 0)?;
    r.escribir32(GLB_CTL2, 0x80e0);
    espera::pausa_ms(50);
    r.escribir32(CPU_SEM0, 1);
    reinicio_global(r);
    espera::exigir("que vuelva el firmware", 10_000_000, || r.leer32(FW_VERSION) != 0)
}

fn reiniciar_a1(r: &Registros) -> Result<Firmware, Fallo> {
    let mut salida = 0;
    espera::exigir("que el chip salga del encendido", 1_000_000, || {
        salida = r.leer32(FW_BOOT_EXIT);
        r.leer32(DAISY_CHAIN) != 0x0600_0000 || salida != 0
    })?;
    if salida != 0 {
        reinicio_rbl(r)?;
    } else {
        reinicio_flb(r)?;
    }
    espera::exigir("leer la versión del firmware", 10_000_000, || r.leer32(FW_VERSION) != 0)?;
    let version = r.leer32(FW_VERSION);
    let tipo = match version >> 24 {
        1 => Tipo::Fw1,
        2 | 3 => Tipo::Fw2,
        v => return Err(Fallo::no_soportado(&alloc::format!("el firmware {}.x", v))),
    };
    if version < 0x0105_0006 {
        return Err(Fallo::no_soportado("un firmware anterior al 1.5.6"));
    }
    let revision = (r.leer32(HW_REVISION) & 0xf) as u8;
    if !matches!(revision, 1 | 2 | 0xa) {
        return Err(Fallo::no_soportado(&alloc::format!("la revisión de silicio {:#x}", revision)));
    }
    if tipo == Tipo::Fw1 {
        if r.leer32(FW1X_INIT2) == 0 {
            let semilla = (biblioteca::tiempo::monotonico() as u32) & 0xfefe_fefe | 0x0202_0202;
            r.escribir32(FW1X_INIT2, semilla);
        }
        r.escribir32(FW1X_INIT1, 0);
    }
    let mut mbox = 0;
    espera::exigir("que el firmware publique su buzón", 100_000, || {
        mbox = r.leer32(MBOX_DIR);
        mbox != 0
    })?;
    Ok(Firmware { tipo, version, revision, art_base: 0, mbox })
}

/// Lee un bloque de la zona de salida sin que cambie a mitad.
fn leer_compartida(r: &Registros, desde: usize) -> Result<u32, Fallo> {
    let mut valor = 0;
    espera::exigir("leer el estado del firmware", 100_000, || {
        let antes = r.leer32(A2_OUT_TRANSACCION);
        if antes & 0xffff != antes >> 16 {
            return false;
        }
        valor = r.leer32(desde);
        r.leer32(A2_OUT_TRANSACCION) == antes
    })?;
    Ok(valor)
}

fn confirmar_a2(r: &Registros) -> Result<(), Fallo> {
    r.escribir32(A2_HOST_FIN_W, 1);
    espera::exigir("que el firmware acuse el cambio", 10_000_000, || r.leer32(A2_HOST_FIN_R) & 1 == 0)
}

fn reiniciar_a2(r: &Registros) -> Result<Firmware, Fallo> {
    r.escribir32(A2_HOST_REQ_CLR, 1);
    r.escribir32(A2_BOOT, 1);
    espera::exigir("que empiece a arrancar el firmware", 2_000_000, || {
        let v = r.leer32(A2_BOOT);
        v & A2_BOOT_EMPEZO != 0 && v != u32::MAX
    })?;
    espera::exigir("que termine de arrancar el firmware", 20_000_000, || {
        r.leer32(A2_BOOT) & (A2_BOOT_FALLO | A2_BOOT_LISTO) != 0 || r.leer32(A2_HOST_REQ) & 1 != 0
    })?;
    if r.leer32(A2_BOOT) & A2_BOOT_FALLO != 0 {
        return Err(Fallo::protocolo("el firmware no arrancó"));
    }
    if r.leer32(A2_HOST_REQ) & 1 != 0 {
        return Err(Fallo::no_soportado("una tarjeta que pide el firmware al equipo"));
    }
    let v = leer_compartida(r, A2_OUT_VERSION)?;
    let version = (v & 0xff) << 24 | (v >> 8 & 0xff) << 16 | v >> 16;
    let art_base = (leer_compartida(r, A2_OUT_FILTROS3)? >> 16 & 0xff) as usize * 8;
    Ok(Firmware { tipo: Tipo::A2, version, revision: 0, art_base, mbox: 0 })
}

/// Reinicia la tarjeta entera y su firmware.
pub fn reiniciar(r: &Registros, a2: bool) -> Result<Firmware, Fallo> {
    let f = if a2 { reiniciar_a2(r)? } else { reiniciar_a1(r)? };
    r.cambiar32(INTR_CTRL, INTR_CTRL_RESET_DIS, INTR_CTRL_RESET);
    espera::exigir("reiniciar las interrupciones", 100_000, || r.leer32(INTR_CTRL) & INTR_CTRL_RESET == 0)?;
    if f.a2() {
        r.cambiar32(A2_IN_LINK_CONTROL, 0xf, A2_MODO_ACTIVO);
        let mut politica = r.leer32(A2_IN_POLITICA);
        // Grupos, difusión y promiscuo: a la clase 0, y los dos primeros aceptados.
        politica &= !(0x007c_0000 | 0x0000_7c00 | 0x0000_007c);
        politica |= 0x0080_0000 | 0x0001_0000 | 0x0000_8000 | 0x0000_0100 | 0x0000_0080;
        r.escribir32(A2_IN_POLITICA, politica);
        confirmar_a2(r)?;
    }
    Ok(f)
}

/// Lee palabras de la memoria del firmware.
fn leer_memoria(r: &Registros, f: &Firmware, mut dir: u32, palabras: &mut [u32]) -> Result<(), Fallo> {
    espera::exigir("tomar la memoria del firmware", 100_000, || r.leer32(SEM_RAM) == 1)?;
    r.escribir32(FW_MBOX_ADDR, dir);
    let mut hecho = Ok(());
    for p in palabras.iter_mut() {
        r.cambiar32(FW_MBOX_CMD, 0, MBOX_LEER);
        hecho = if f.revision == 0xa {
            espera::exigir("leer la memoria del firmware", 10_000, || r.leer32(FW_MBOX_ADDR) != dir)
        } else {
            espera::exigir("leer la memoria del firmware", 10_000, || r.leer32(FW_MBOX_CMD) & MBOX_OCUPADO == 0)
        };
        if hecho.is_err() {
            break;
        }
        *p = r.leer32(FW_MBOX_VAL);
        dir = dir.wrapping_add(4);
    }
    r.escribir32(SEM_RAM, 1);
    hecho
}

/// Escribe en la zona de pedidos del firmware.
fn escribir_pedido(r: &Registros, f: &Firmware, dir: u32, palabras: &[u32]) -> Result<(), Fallo> {
    espera::exigir("tomar la memoria del firmware", 1_000_000, || r.leer32(SEM_RAM) == 1)?;
    let mut hecho = Ok(());
    if f.revision != 0xa {
        r.escribir32(FW_MBOX_ADDR, dir);
    }
    for (i, &p) in palabras.iter().enumerate() {
        hecho = if f.revision == 0xa {
            r.escribir32(B1_DATO, p);
            r.escribir32(B1_ORDEN, B1_AREA_CONFIG | (i as u32 * 4 & 0xffff));
            r.cambiar32(GLB_CTL2, 0, 1 << 1);
            espera::exigir("escribir la memoria del firmware", 10_000, || {
                r.leer32(B1_ORDEN) & 0xf000_0000 != B1_AREA_CONFIG
            })
        } else {
            r.escribir32(FW_MBOX_VAL, p);
            r.escribir32(FW_MBOX_CMD, MBOX_ESCRIBIR);
            espera::exigir("escribir la memoria del firmware", 10_000, || r.leer32(FW_MBOX_CMD) & MBOX_OCUPADO == 0)
        };
        if hecho.is_err() {
            break;
        }
    }
    r.escribir32(SEM_RAM, 1);
    hecho
}

/// La MAC de fábrica; `None` si la tarjeta no trae.
pub fn mac(r: &Registros, f: &Firmware) -> Result<Option<[u8; 6]>, Fallo> {
    let mut palabras = [0u32; 2];
    let bytes: [u8; 8] = if f.a2() {
        palabras = [r.leer32(A2_IN_MAC), r.leer32(A2_IN_MAC + 4)];
        let mut b = [0; 8];
        b[..4].copy_from_slice(&palabras[0].to_le_bytes());
        b[4..].copy_from_slice(&palabras[1].to_le_bytes());
        b
    } else {
        let efuse = r.leer32(if f.tipo == Tipo::Fw2 { FW2X_EFUSE } else { FW1X_EFUSE });
        if efuse == 0 {
            return Ok(None);
        }
        leer_memoria(r, f, efuse.wrapping_add(40 * 4), &mut palabras)?;
        let mut b = [0; 8];
        b[..4].copy_from_slice(&palabras[0].to_be_bytes());
        b[4..].copy_from_slice(&palabras[1].to_be_bytes());
        b
    };
    let mut m = [0; 6];
    m.copy_from_slice(&bytes[..6]);
    Ok((palabras != [0, 0]).then_some(m))
}

/// Pide las velocidades `que` (0: enlace caído) con o sin pausas.
pub fn pedir_enlace(r: &Registros, f: &Firmware, que: u32, pausas: bool) -> Result<(), Fallo> {
    let hay = |v: u32| que & v != 0;
    match f.tipo {
        Tipo::Fw1 => {
            let mut tasas = 0;
            for (v, bit) in [
                (velocidades::G10, 1),
                (velocidades::G5, 1 << 1 | 1 << 2),
                (velocidades::G2_5, 1 << 3),
                (velocidades::G1, 1 << 4),
                (velocidades::M100, 1 << 5),
            ] {
                if hay(v) {
                    tasas |= bit;
                }
            }
            let estado = if que == 0 { 0 } else { 2 };
            r.cambiar32(MPI_CONTROL, 0x00ff_00ff, tasas << 16 | estado);
        }
        Tipo::Fw2 => {
            let mut bajo = r.leer32(MPI_CONTROL) & !(1 << 5 | 0xf << 8);
            for (v, bit) in [
                (velocidades::M100, 5),
                (velocidades::G1, 8),
                (velocidades::G2_5, 9),
                (velocidades::G5, 10),
                (velocidades::G10, 11),
            ] {
                if hay(v) {
                    bajo |= 1 << bit;
                }
            }
            // Arriba: fuera EEE, caída de enlace y pausas; después las pausas.
            let eee = 1 << 1 | 1 << 5 | 0xf << 8;
            let mut alto = r.leer32(MPI_CONTROL_ALTO) & !(eee | 1 << 22 | 1 << 3 | 1 << 4);
            if pausas && que != 0 {
                alto |= 1 << 3 | 1 << 4;
            }
            r.escribir32(MPI_CONTROL, bajo);
            r.escribir32(MPI_CONTROL_ALTO, alto);
        }
        Tipo::A2 => {
            let mut v = r.leer32(A2_IN_LINK_OPTIONS) & !(0x7ff << 5 | 1 << 24 | 1 << 25 | 0x1f << 16 | 1);
            for (vel, bits) in [
                (velocidades::G10, 1 << 15),
                (velocidades::G5, 1 << 14 | 1 << 13),
                (velocidades::G2_5, 1 << 12 | 1 << 11),
                (velocidades::G1, 1 << 10 | 1 << 7),
                (velocidades::M100, 1 << 9 | 1 << 6),
                (velocidades::M10, 1 << 8 | 1 << 5),
            ] {
                if hay(vel) {
                    v |= bits;
                }
            }
            if pausas {
                v |= 1 << 24 | 1 << 25;
            }
            let modo = if que == 0 {
                A2_MODO_APAGADO
            } else {
                v |= 1;
                A2_MODO_ACTIVO
            };
            r.cambiar32(A2_IN_LINK_CONTROL, 0xf, modo);
            r.escribir32(A2_IN_LINK_OPTIONS, v);
            confirmar_a2(r)?;
        }
    }
    Ok(())
}

pub fn enlace(r: &Registros, f: &Firmware) -> EstadoEnlace {
    let (megas, duplex) = match f.tipo {
        Tipo::Fw1 => {
            let tasa = r.leer32(FW1X_ESTADO) >> 16 & 0xff;
            let megas = match tasa {
                1 => 10_000,
                2 | 4 => 5000,
                8 => 2500,
                0x10 => 1000,
                0x20 => 100,
                _ => 0,
            };
            (megas, 2)
        }
        Tipo::Fw2 => {
            let v = r.leer32(FW2X_ESTADO);
            let megas = [(11, 10_000), (10, 5000), (9, 2500), (8, 1000), (5, 100)]
                .into_iter()
                .find(|&(bit, _)| v & 1 << bit != 0)
                .map_or(0, |(_, m)| m);
            (megas, 2)
        }
        Tipo::A2 => {
            let v = r.leer32(A2_OUT_ENLACE);
            let tasa = (v >> 4 & 0xf) as usize;
            let megas = tasa.checked_sub(1).and_then(|i| TASAS.get(i)).map_or(0, |t| t.1);
            (megas, if v & 1 << 11 != 0 { 2 } else { 1 })
        }
    };
    if megas == 0 || r.leer32(FW_VERSION) == u32::MAX {
        return EstadoEnlace::default();
    }
    EstadoEnlace { arriba: true, velocidad: megas, duplex }
}

/// Deja al firmware esperando lo que se pidió, con el equipo dormido.
pub fn armar_despertar(r: &Registros, f: &Firmware, mac: &[u8; 6], que: Despertar) -> Result<(), Fallo> {
    match f.tipo {
        Tipo::Fw1 => Err(Fallo::no_soportado("despertar por red con firmware 1.x")),
        Tipo::Fw2 => {
            let mut bits = 0;
            if que.enlace {
                r.escribir32(MPI_CONTROL_ALTO, 1 << 22);
                espera::exigir("que caiga el enlace", 100_000, || r.leer32(FW2X_ESTADO_ALTO) & 1 << 22 != 0)?;
                bits |= 1 << 16;
            }
            if que.magico {
                bits |= 1 << 23 | 1 << 24;
                let dir = r.leer32(MPI_RPC_DIR);
                if dir == 0 {
                    return Err(Fallo::protocolo("el firmware no publica su zona de pedidos"));
                }
                espera::exigir("que el firmware termine el pedido anterior", 100_000_000, || {
                    r.leer32(RPC_CONTROL) & 0xffff == r.leer32(RPC_ESTADO) & 0xffff
                })?;
                // Mensaje de 88 bytes: identificador, versión, largo (84) y la MAC.
                let mut pedido = [0u32; 22];
                pedido[2] = 84;
                pedido[3] = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
                pedido[4] = u32::from(u16::from_le_bytes([mac[4], mac[5]]));
                escribir_pedido(r, f, dir, &pedido)?;
                let turno = r.leer32(RPC_CONTROL).wrapping_add(1) & 0xffff;
                r.escribir32(RPC_CONTROL, turno | 88 << 16);
            }
            r.escribir32(MPI_CONTROL_ALTO, bits);
            Ok(())
        }
        Tipo::A2 => {
            let mut wol = 0;
            if que.magico {
                wol |= 1;
            }
            if que.enlace {
                wol |= 1 << 2;
            }
            r.escribir32(A2_IN_MAC, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
            r.escribir32(A2_IN_MAC + 4, u32::from(u16::from_le_bytes([mac[4], mac[5]])));
            for (i, v) in [wol, 0, 0, 0].into_iter().enumerate() {
                r.escribir32(A2_IN_WOL + i * 4, v);
            }
            r.cambiar32(A2_IN_LINK_CONTROL, 0xf, A2_MODO_DORMIDO);
            confirmar_a2(r)
        }
    }
}
