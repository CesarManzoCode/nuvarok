//! Los codificadores de salida (SOR): energía, reloj, enlace DisplayPort,
//! HDMI y el sonido que va por el cable.
//!
//! Cada SOR tiene dos enlaces, A y B; uno doble usa los dos. Registros: I-091.

use alloc::format;

use controlador::Fallo;
use controlador::espera;
use controlador::pci::mmio::Registros;

use crate::bios::salidas::Niveles;
use crate::chip::{Chip, Familia};

/// Los enlaces de una salida, como los dice la DCB.
pub const ENLACE_A: u8 = 1;
pub const ENLACE_B: u8 = 2;

/// Un SOR y el enlace que se usa de él.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sor {
    pub id: u8,
    /// 1 el A, 2 el B, 3 los dos.
    pub enlace: u8,
}

impl Sor {
    fn base(self) -> usize {
        usize::from(self.id) * 0x800
    }

    /// Los registros por enlace: los del B van 0x80 más arriba.
    fn base_enlace(self) -> usize {
        self.base() + usize::from(self.enlace == ENLACE_B) * 0x80
    }

    /// Enciende el SOR (datos y sincronismos).
    pub fn encender(self, regs: &Registros) -> Result<(), Fallo> {
        let base = self.base();
        let quieto = || {
            espera::bits("el SOR no termina de cambiar de energía", 2_000_000, 0x8000_0000, 0, || {
                regs.leer32(0x61_c004 + base)
            })
        };
        quieto()?;
        regs.cambiar32(0x61_c004 + base, 0x8000_0001, 0x8000_0001);
        quieto()?;
        espera::bits("el SOR no enciende", 2_000_000, 0x1000_0000, 0, || regs.leer32(0x61_c030 + base))?;
        Ok(())
    }

    /// El reloj del SOR para TMDS; `rapido` es por encima de 340 MHz (HDMI 2.0).
    pub fn reloj_tmds(self, regs: &Registros, rapido: bool) {
        let base = self.base();
        let velocidad = if rapido { 0x14 } else { 0x0a };
        regs.cambiar32(0x61_2300 + base, 0x007c_0000, velocidad << 18);
        let div1 = u32::from(self.enlace == 3);
        let div2 = u32::from(self.enlace == 3 || rapido);
        regs.cambiar32(0x61_2300 + base, 0x0000_0707, div2 << 8 | div1);
    }

    // --- DisplayPort ----------------------------------------------------------------------

    /// Cantidad de carriles, velocidad (código de 0,27 GHz), si va en MST y con
    /// el entramado mejorado.
    pub fn dp_enlace(self, regs: &Registros, carriles: u8, velocidad: u8, mst: bool, mejorado: bool) {
        regs.cambiar32(0x61_2300 + self.base(), 0x007c_0000, u32::from(velocidad) << 18);
        let mut control = ((1u32 << carriles.min(4)) - 1) << 16;
        if mst {
            control |= 0x4000_0000;
        }
        if mejorado {
            control |= 0x0000_4000;
        }
        regs.cambiar32(0x61_c10c + self.base_enlace(), 0x401f_4000, control);
    }

    /// El orden de los carriles del hardware respecto de los del cable.
    fn carril(chip: &Chip, n: u8) -> u32 {
        const KEPLER: [u32; 4] = [2, 1, 0, 3];
        match chip.familia {
            Familia::Kepler => KEPLER[usize::from(n & 3)],
            _ => u32::from(n & 3),
        }
    }

    /// Enciende los carriles.
    pub fn dp_energia(self, regs: &Registros, chip: &Chip, carriles: u8) -> Result<(), Fallo> {
        let mascara = (0..carriles.min(4)).fold(0u32, |m, n| m | 1 << Sor::carril(chip, n));
        regs.cambiar32(0x61_c130 + self.base_enlace(), 0x0000_000f, mascara);
        let base = self.base();
        regs.cambiar32(0x61_c034 + base, 0x8000_0000, 0x8000_0000);
        espera::bits("los carriles DisplayPort no encienden", 2_000_000, 0x8000_0000, 0, || {
            regs.leer32(0x61_c034 + base)
        })?;
        Ok(())
    }

    /// Qué se manda: 0 nada de entrenamiento, 1 a 4 el patrón.
    pub fn dp_patron(self, regs: &Registros, chip: &Chip, patron: u8) -> Result<(), Fallo> {
        let datos = match patron {
            0 => 0x1010_1010,
            1 => 0x0101_0101,
            2 => 0x0202_0202,
            3 => 0x0303_0303,
            4 if chip.familia > Familia::Kepler => 0x1b1b_1b1b,
            _ => return Err(Fallo::no_soportado(&format!("el patrón DisplayPort {patron} en este chip"))),
        };
        let registro = if chip.familia > Familia::Kepler && self.enlace & ENLACE_A == 0 { 0x61_c12c } else { 0x61_c110 };
        regs.cambiar32(registro + self.base(), 0x1f1f_1f1f, datos);
        Ok(())
    }

    /// El ajuste eléctrico del carril `n` del cable, con lo que dice el VBIOS.
    pub fn dp_ajuste(self, regs: &Registros, chip: &Chip, n: u8, niveles: &Niveles) {
        let base = self.base_enlace();
        let corrimiento = Sor::carril(chip, n) * 8;
        let campo = 0xffu32 << corrimiento;
        // En Maxwell 2 en adelante el impulso del transmisor es de 4 bits.
        let (impulso, mascara) = if chip.familia >= Familia::Maxwell2 {
            (u32::from(niveles.transmisor & 0x0f), 0x0000_0f00)
        } else {
            (u32::from(niveles.transmisor), 0x0000_ff00)
        };
        let corriente = regs.leer32(0x61_c118 + base) & !campo;
        let preenfasis = regs.leer32(0x61_c120 + base) & !campo;
        let mut pu = regs.leer32(0x61_c130 + base);
        // Vale el mayor impulso de los carriles en uso.
        if (pu & mascara) < impulso << 8 || n == 0 {
            pu = (pu & !mascara) | impulso << 8;
        }
        regs.escribir32(0x61_c118 + base, corriente | u32::from(niveles.corriente) << corrimiento);
        regs.escribir32(0x61_c120 + base, preenfasis | u32::from(niveles.preenfasis) << corrimiento);
        regs.escribir32(0x61_c130 + base, pu);
        let post = regs.leer32(0x61_c13c + base) & !campo;
        regs.escribir32(0x61_c13c + base, post | u32::from(niveles.post_cursor) << corrimiento);
    }

    // --- HDMI -----------------------------------------------------------------------------

    /// Desde Maxwell 2: la codificación por encima de 340 MHz.
    pub fn scdc(self, regs: &Registros, chip: &Chip, rapido: bool, mezclar: bool, mezclar_lento: bool) {
        if chip.familia < Familia::Maxwell2 {
            return;
        }
        let mut control = 0u32;
        if mezclar {
            if rapido {
                control |= 0x02;
            }
            if rapido || mezclar_lento {
                control |= 0x01;
            }
        }
        regs.cambiar32(0x61_c5bc + self.base(), 0x0000_0003, control);
    }
}

// --- La salida analógica ----------------------------------------------------------------------

/// Enciende el DAC `dac` (datos y sincronismos) o lo apaga.
pub fn dac_energia(regs: &Registros, dac: u8, si: bool) -> Result<(), Fallo> {
    let registro = 0x61_a004 + usize::from(dac) * 0x800;
    let quieto = || {
        espera::bits("el DAC no termina de cambiar de energía", 2_000_000, 0x8000_0000, 0, || regs.leer32(registro))
    };
    quieto()?;
    regs.cambiar32(registro, 0xc000_0055, if si { 0x8000_0000 } else { 0x8000_0055 });
    quieto()?;
    Ok(())
}

/// Prueba si hay un monitor en el DAC `dac` (la carga de sus 75 Ω), con el
/// valor de prueba `valor` de la placa. El DAC no tiene que estar en uso.
pub fn dac_carga(regs: &Registros, dac: u8, valor: u32) -> Result<bool, Fallo> {
    let d = usize::from(dac) * 0x800;
    let energia = 0x61_a004 + d;
    let quieto = || {
        espera::bits("el DAC no termina de cambiar de energía", 2_000_000, 0x8000_0000, 0, || regs.leer32(energia))
    };
    // Los estados de reposo (bits 16 a 23): encendido, sin datos ni sincronismo.
    let poner = |estado: u32| -> Result<(), Fallo> {
        quieto()?;
        regs.cambiar32(energia, 0xc055_0000, estado);
        quieto()?;
        Ok(())
    };
    poner(0x8015_0000)?;
    regs.escribir32(0x61_a00c + d, 0x0010_0000 | valor);
    espera::pausa_ms(10);
    let leido = regs.leer32(0x61_a00c + d);
    regs.escribir32(0x61_a00c + d, 0);
    poner(0x8055_0000)?;
    if leido & 0x8000_0000 == 0 {
        return Err(Fallo::plazo("el DAC no terminó la prueba de carga"));
    }
    // Un bit por color con carga.
    Ok(leido & 0x3800_0000 != 0)
}

// --- Por cabeza -------------------------------------------------------------------------------

/// Los registros de la cabeza que cambian entre NVDisplay y EVO.
struct Cabeza {
    /// Marca de agua del enlace DisplayPort.
    marca: usize,
    /// Símbolos en el blanqueo horizontal y vertical, para el sonido.
    simbolos: usize,
    audio_dp: usize,
    dispositivo: usize,
    hdmi: usize,
    infoframe: usize,
}

fn cabeza(volta: bool, h: u8) -> Cabeza {
    let d = usize::from(h) * 0x800;
    let p = usize::from(h) * 0x400;
    if volta {
        Cabeza {
            marca: 0x61_6550 + d,
            simbolos: 0x61_6568 + d,
            audio_dp: 0x61_6560 + d,
            dispositivo: 0x61_6528 + d,
            hdmi: 0x61_65c0 + d,
            infoframe: 0x6f_0000 + p,
        }
    } else {
        Cabeza {
            marca: 0x61_6610 + d,
            simbolos: 0x61_6620 + d,
            audio_dp: 0x61_6618 + d,
            dispositivo: 0x61_6548 + d,
            hdmi: 0x61_6798 + d,
            infoframe: 0x69_0000 + p,
        }
    }
}

/// La marca de agua y los símbolos de blanqueo del enlace DisplayPort.
pub fn dp_reparto(regs: &Registros, volta: bool, h: u8, marca: u8, h_simbolos: u16, v_simbolos: u32) {
    let c = cabeza(volta, h);
    regs.cambiar32(c.simbolos, 0x0000_ffff, u32::from(h_simbolos));
    regs.cambiar32(c.simbolos + 4, 0x00ff_ffff, v_simbolos & 0x00ff_ffff);
    let mascara = if volta { 0x0c00_003f } else { 0x0800_003f };
    regs.cambiar32(c.marca, mascara, 0x0800_0000 | u32::from(marca & 0x3f));
}

/// Las ranuras de MST de la cabeza, con su ancho pedido y el de esas ranuras.
/// El ACT sale solo en el cuadro siguiente.
pub fn dp_ranuras(regs: &Registros, volta: bool, h: u8, primera: u8, cuantas: u8, pbn: u16, alineado: u16) {
    let d = usize::from(h) * 0x800;
    let control = if volta { 0x61_6578 } else { 0x61_6588 } + d;
    regs.cambiar32(control, 0x0000_3f3f, u32::from(cuantas) << 8 | u32::from(primera));
    regs.escribir32(control + 4, u32::from(alineado) << 16 | u32::from(pbn));
}

/// El sonido por DisplayPort.
pub fn dp_sonido(regs: &Registros, volta: bool, h: u8, si: bool) -> Result<(), Fallo> {
    let registro = cabeza(volta, h).audio_dp;
    regs.cambiar32(registro, 0x8000_000d, 0x8000_0000 | u32::from(si));
    espera::bits("el sonido DisplayPort no toma el cambio", 2_000_000, 0x8000_0000, 0, || regs.leer32(registro))?;
    Ok(())
}

/// Enciende el modo HDMI (con audio y paquetes), o lo apaga con `None`.
/// `paquetes` son los que caben en el blanqueo y `recambio`, el hueco para
/// cambiar de clave.
pub fn hdmi(regs: &Registros, volta: bool, h: u8, encender: Option<(u8, u8)>) {
    let c = cabeza(volta, h);
    let (gcp, audio, vsi) = (c.infoframe + 0xc0, c.infoframe + 0x80, c.infoframe + 0x100);
    let Some((paquetes, recambio)) = encender else {
        regs.cambiar32(c.hdmi, 0x4000_0000, 0);
        regs.cambiar32(vsi, 1, 0);
        if volta {
            regs.cambiar32(c.infoframe + 0x40, 1, 0);
        }
        regs.cambiar32(gcp, 1, 0);
        regs.cambiar32(c.infoframe, 1, 0);
        return;
    };
    // Paquete general de control.
    regs.cambiar32(gcp, 1, 0);
    regs.escribir32(gcp + 0x0c, 0x0000_0010);
    regs.cambiar32(gcp, 1, 1);
    // Regeneración del reloj de audio.
    regs.escribir32(audio, 0x8200_0000);
    let control = 0x4000_0000 | u32::from(paquetes & 0x1f) << 16 | u32::from(recambio & 0x7f);
    regs.cambiar32(c.hdmi, 0x401f_007f, control);
}

/// Bytes de un paquete de información empaquetados en las palabras del SOR.
fn empaquetar(paquete: &[u8]) -> (u32, [u32; 4]) {
    let byte = |i: usize| u32::from(paquete.get(i).copied().unwrap_or(0));
    let cabecera = byte(0) | byte(1) << 8 | byte(2) << 16;
    let bajo = |i: usize| byte(i) | byte(i + 1) << 8 | byte(i + 2) << 16 | byte(i + 3) << 24;
    let alto = |i: usize| byte(i) | byte(i + 1) << 8 | byte(i + 2) << 16;
    (cabecera, [bajo(3), alto(7), bajo(10), alto(14)])
}

/// El paquete AVI (tipo, versión, largo, suma y datos), o ninguno.
pub fn infoframe_avi(regs: &Registros, volta: bool, h: u8, paquete: Option<&[u8]>) {
    let base = cabeza(volta, h).infoframe;
    regs.cambiar32(base, 1, 0);
    let Some(p) = paquete else { return };
    let (cabecera, palabras) = empaquetar(p);
    regs.escribir32(base + 0x08, cabecera);
    for (i, v) in palabras.iter().enumerate() {
        regs.escribir32(base + 0x0c + i * 4, *v);
    }
    regs.cambiar32(base, 1, 1);
}

/// El paquete de fabricante (VSI), o ninguno.
pub fn infoframe_fabricante(regs: &Registros, volta: bool, h: u8, paquete: Option<&[u8]>) {
    let base = cabeza(volta, h).infoframe + 0x100;
    regs.cambiar32(base, 0x0001_0001, 0);
    let Some(p) = paquete else { return };
    let (cabecera, palabras) = empaquetar(p);
    regs.escribir32(base + 0x08, cabecera);
    regs.escribir32(base + 0x0c, palabras[0]);
    regs.escribir32(base + 0x10, palabras[1]);
    if volta {
        for i in 0..5 {
            regs.escribir32(base + 0x14 + i * 4, 0);
        }
    }
    regs.cambiar32(base, 1, 1);
}

/// El paquete genérico (metadatos de HDR), o ninguno. En NVDisplay tiene su
/// sitio; en EVO es el mismo del de fabricante, y no van los dos.
pub fn infoframe_generico(regs: &Registros, volta: bool, h: u8, paquete: Option<&[u8]>) {
    let base = cabeza(volta, h).infoframe + if volta { 0x40 } else { 0x100 };
    regs.cambiar32(base, 0x0001_0001, 0);
    let Some(p) = paquete else { return };
    let byte = |i: usize| u32::from(p.get(i).copied().unwrap_or(0));
    regs.escribir32(base + 0x08, byte(0) | byte(1) << 8 | byte(2) << 16);
    // Cuatro subpaquetes de 7 bytes, desde la suma de control.
    for n in 0..4usize {
        let i = 3 + n * 7;
        let bajo = byte(i) | byte(i + 1) << 8 | byte(i + 2) << 16 | byte(i + 3) << 24;
        let alto = byte(i + 4) | byte(i + 5) << 8 | byte(i + 6) << 16;
        regs.escribir32(base + 0x0c + n * 8, bajo);
        regs.escribir32(base + 0x10 + n * 8, alto);
    }
    regs.cambiar32(base, 1, 1);
}

/// El paquete secundario de DisplayPort con los metadatos de HDR (cabecera y 32
/// bytes de datos), o ninguno. Solo NVDisplay: en EVO no hay registros
/// confirmados.
pub fn dp_paquete_hdr(regs: &Registros, h: u8, paquete: Option<([u8; 4], [u8; 32])>) {
    let base = 0x6f_0300 + usize::from(h) * 0x400;
    regs.cambiar32(base, 0x0000_0007, 0);
    let Some((cabecera, datos)) = paquete else { return };
    regs.escribir32(base + 0x04, u32::from_le_bytes(cabecera));
    for (i, p) in datos.chunks_exact(4).enumerate() {
        regs.escribir32(base + 0x08 + i * 4, p.iter().rev().fold(0, |v, &b| v << 8 | u32::from(b)));
    }
    regs.cambiar32(base, 0x0000_0001, 0x0000_0001);
}

// --- Sonido (el enlace con el códec HDA) -------------------------------------------------------

/// Le dice al códec de la gráfica que en la cabeza `h` del SOR `sor` hay una
/// pantalla con ese ELD, o que no hay ninguna.
pub fn hda_pantalla(regs: &Registros, volta: bool, sor: u8, h: u8, eld: Option<&[u8]>) {
    let desplazamiento = 0x30 * usize::from(sor) + usize::from(h) * 4;
    let presencia = 0x10_ec10 + desplazamiento;
    let Some(eld) = eld else {
        regs.cambiar32(presencia, 0x8000_0003, 0x8000_0000);
        return;
    };
    regs.cambiar32(cabeza(volta, h).dispositivo, 0x0000_0070, u32::from(h) << 4);
    regs.cambiar32(presencia, 0x8000_0001, 0x8000_0001);
    for i in 0..0x60u32 {
        let byte = eld.get(i as usize).copied().unwrap_or(0);
        regs.escribir32(0x10_ec00 + desplazamiento, i << 8 | u32::from(byte));
    }
    regs.cambiar32(presencia, 0x8000_0002, 0x8000_0002);
}

// --- El cruce entre salidas y SOR (Maxwell 2 en adelante) --------------------------------------

/// Qué SOR alimenta la salida de máscara `salida` por sus enlaces `enlaces`, y
/// por qué enlace del SOR.
pub fn ruta(regs: &Registros, chip: &Chip, salida: u8, enlaces: u8) -> Option<Sor> {
    if salida == 0 {
        return None;
    }
    let primero = salida.trailing_zeros();
    if chip.familia < Familia::Maxwell2 {
        // Sin cruce: el SOR n sirve a la salida de máscara 1 << n.
        return Some(Sor { id: primero as u8, enlace: enlaces.max(1) });
    }
    let mut sor = None;
    for s in 0..2u32 {
        if enlaces & (1 << s) == 0 {
            continue;
        }
        let v = regs.leer32(0x61_2308 + ((primero * 2 + s) as usize) * 0x80);
        let numero = (v & 0x0f) as u8;
        if numero == 0 {
            return None;
        }
        sor.get_or_insert(numero - 1);
    }
    Some(Sor { id: sor?, enlace: enlaces })
}

/// Manda el SOR a la salida `salida`, o la deja sin ninguno.
pub fn rutear(regs: &Registros, chip: &Chip, salida: u8, enlaces: u8, sor: Option<Sor>) {
    if chip.familia < Familia::Maxwell2 || salida == 0 {
        return;
    }
    let base = salida.trailing_zeros() as usize * 0x100;
    let numero = sor.map_or(0, |s| u32::from(s.id) + 1);
    let mut enlace = u32::from(sor.is_some_and(|s| s.enlace == ENLACE_B));
    if enlaces & ENLACE_A != 0 {
        regs.cambiar32(0x61_2308 + base, 0x1f, enlace << 4 | numero);
        enlace += 1;
    }
    if enlaces & ENLACE_B != 0 {
        regs.cambiar32(0x61_2388 + base, 0x1f, enlace << 4 | numero);
    }
}
