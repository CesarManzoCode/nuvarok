//! El autorrefresco del panel (PSR) de Haswell y Broadwell: con la imagen
//! quieta el panel eDP se repinta solo y el procesador apaga la tubería y el
//! enlace. Registros y orden, de i915 (I-089).
//!
//! El servicio dibuja en los búferes sin avisar. El chip sale solo del reposo
//! cuando se escribe un registro de plano o de puntero, que es como llega cada
//! cuadro nuevo; para lo que se escriba sobre la imagen que ya se ve (una
//! consola, la pantalla de fallo del núcleo) no hay aviso, así que se deja el
//! tiempo máximo de reposo del propio chip, que lo saca y repinta: medio
//! segundo como mucho.

use controlador::Fallo;
use pantalla::canal_aux::{self, Aux};

use crate::chip::{Chip, Plataforma};
use crate::mmio::Mmio;

// Del monitor (DPCD).
const PSR_QUE_SABE: u32 = 0x070;
const PSR_CAPACIDADES: u32 = 0x071;
const PSR_CONFIGURAR: u32 = 0x170;
const ENERGIA: u32 = 0x600;
const RETARDO_DE_SINCRONIA: u32 = 0x2009;

// Del chip, a partir de SRD_CTL.
const CTL: usize = 0;
const ESTADO: usize = 0x40;
const AUX_CTL: usize = 0x10;
const AUX_DATOS: usize = 0x14;
const MASCARA: usize = 0x60;

const ENCENDER: u32 = 1 << 31;
/// Bit que el programa no puede tocar.
const DEL_CHIP: u32 = 1 << 29;
const ENLACE_VIVO: u32 = 1 << 27;
const COMPROBAR_CRC: u32 = 1 << 10;
const CON_PATRON_3: u32 = 1 << 11;
/// El reposo más largo, en octavos de segundo.
const REPOSO_OCTAVOS: u32 = 4;
const DESPERTAR_HPD: u32 = 1 << 25;
const DESPERTAR_MEMORIA: u32 = 1 << 26;
const DESPERTAR_OTRAS: u32 = 1 << 27;

/// Lo que se sabe del panel y de la placa para encenderlo.
#[derive(Clone, Copy, Debug)]
pub struct Ajustes {
    pub cuadros_quieto: u8,
    /// Sin entrenar al despertar (el enlace queda encendido).
    pub enlace_vivo: bool,
    /// Lo que el panel tarda en despertar, en microsegundos.
    pub tp1_us: u32,
    pub tp2_tp3_us: u32,
    pub patron3: bool,
}

pub fn registro(chip: &Chip) -> Option<usize> {
    match chip.plataforma {
        Plataforma::Haswell => Some(0x6_4800),
        // Broadwell lo tiene por transcodificador: el del eDP.
        Plataforma::Broadwell => Some(0x6_f800),
        _ => None,
    }
}

/// Si el panel sabe hacerlo, con cuántos cuadros quietos entra.
pub fn leer_panel(aux: &mut dyn Aux, a: &mut Ajustes) -> Result<bool, Fallo> {
    if canal_aux::leer_uno(aux, PSR_QUE_SABE)? == 0 {
        return Ok(false);
    }
    // Si el panel necesita entrenamiento al salir y la placa pide no hacerlo,
    // el enlace tiene que quedar encendido.
    if canal_aux::leer_uno(aux, PSR_CAPACIDADES)? & 1 == 0 && a.tp1_us == 0 && a.tp2_tp3_us == 0 {
        a.enlace_vivo = true;
    }
    let retardo = canal_aux::leer_uno(aux, RETARDO_DE_SINCRONIA).map_or(8, |v| v & 0xf);
    a.cuadros_quieto = a.cuadros_quieto.max(retardo.saturating_add(1)).clamp(6, 15);
    Ok(true)
}

/// El código de 2 bits de los tiempos de despertar.
fn codigo(us: u32) -> u32 {
    match us {
        0 => 3,
        1..=100 => 1,
        101..=500 => 0,
        _ => 2,
    }
}

/// Lo enciende. El enlace ya tiene que estar entrenado y la imagen a la vista.
pub fn encender(chip: &Chip, regs: &Mmio, aux: &mut dyn Aux, divisor_aux: u32, a: &Ajustes) -> Result<(), Fallo> {
    let Some(base) = registro(chip) else {
        return Err(Fallo::no_soportado("el autorrefresco del panel en este chip"));
    };
    let bdw = chip.plataforma == Plataforma::Broadwell;
    // Primero el panel.
    let config = 1 | if a.enlace_vivo { 2 } else { 0 } | if bdw { 4 } else { 0 };
    canal_aux::escribir(aux, PSR_CONFIGURAR, &[config])?;
    canal_aux::escribir(aux, ENERGIA, &[1])?;
    // El chip manda solo, al despertar, la escritura «monitor en D0»: cabecera
    // nativa de escritura en 0x600, un byte.
    regs.escribir(base + AUX_DATOS, u32::from_be_bytes([8 << 4, 0x06, 0x00, 0]));
    regs.escribir(base + AUX_DATOS + 4, u32::from_be_bytes([1, 0, 0, 0]));
    let plazo = u32::from(bdw);
    regs.escribir(base + AUX_CTL, plazo << 26 | 5 << 20 | 3 << 16 | (divisor_aux & 0x7ff));
    // Sin mascara de escrituras ni de puntero: cualquier cuadro nuevo lo saca.
    let mut mascara = DESPERTAR_HPD | DESPERTAR_MEMORIA;
    if bdw {
        mascara |= DESPERTAR_OTRAS;
    }
    regs.escribir(base + MASCARA, mascara);
    let mut v = ENCENDER | REPOSO_OCTAVOS << 20 | u32::from(a.cuadros_quieto) & 0xf;
    if a.enlace_vivo {
        v |= ENLACE_VIVO;
    }
    // Los dos tiempos de despertar no pueden faltar a la vez.
    let tp2 = if a.tp1_us == 0 && a.tp2_tp3_us == 0 { 100 } else { a.tp2_tp3_us };
    v |= codigo(a.tp1_us) << 4 | codigo(tp2) << 8;
    if a.patron3 {
        v |= CON_PATRON_3;
    }
    if bdw {
        v |= COMPROBAR_CRC;
    }
    regs.cambiar(base + CTL, !DEL_CHIP, v);
    regs.asentar(base + CTL);
    Ok(())
}

/// Lo apaga y espera que la tubería vuelva a mandar la imagen.
pub fn apagar(chip: &Chip, regs: &Mmio) -> Result<(), Fallo> {
    let Some(base) = registro(chip) else { return Ok(()) };
    if regs.leer(base + CTL) & ENCENDER == 0 {
        return Ok(());
    }
    regs.cambiar(base + CTL, ENCENDER, 0);
    regs.asentar(base + CTL);
    regs.esperar("que el panel salga del autorrefresco", base + ESTADO, 7 << 29, 0, 100_000)
}

/// El estado para el informe.
pub fn estado(chip: &Chip, regs: &Mmio) -> Option<u32> {
    registro(chip).map(|base| regs.leer(base + ESTADO) >> 29)
}
