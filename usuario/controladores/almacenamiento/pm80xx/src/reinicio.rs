//! Espera del firmware y reinicio suave, de las dos generaciones.

use alloc::format;

use controlador::Fallo;
use controlador::espera;

use crate::mpi::Mpi;
use crate::registros::msgu;

/// Espera a que el firmware esté listo.
pub fn esperar(m: &Mpi) -> Result<(), Fallo> {
    let leer = |d| m.leer(0, d);
    let listo = if m.tarjeta.spc {
        let (a, b) = (leer(msgu::SCRATCH_1), leer(msgu::SCRATCH_2));
        if a & 3 == 2 || b & 3 == 2 {
            return Err(Fallo::protocolo(format!("el firmware está en error: scratch {:08x} {:08x}, {:08x} {:08x}", a, b, leer(msgu::SCRATCH_0), leer(msgu::SCRATCH_3))));
        }
        espera::hasta(20_000_000, || leer(msgu::SCRATCH_1) & 3 == 3 && leer(msgu::SCRATCH_2) & 3 == 3)
    } else {
        // RAAE, ILA, IOP0 y, donde lo hay, IOP1.
        let mascara = 0x0c0f | if m.tarjeta.un_iop { 0 } else { 0x3000 };
        espera::hasta(30_000_000, || {
            let v = leer(msgu::SCRATCH_1);
            v != u32::MAX && v & mascara == mascara && v & 0x70 == 0
        })
    };
    if listo {
        Ok(())
    } else {
        Err(Fallo::protocolo(format!(
            "el firmware no quedó listo: scratch {:08x} {:08x} {:08x} {:08x}",
            leer(msgu::SCRATCH_0),
            leer(msgu::SCRATCH_1),
            leer(msgu::SCRATCH_2),
            leer(msgu::SCRATCH_3)
        )))
    }
}

/// Reinicia el chip y espera a su firmware. `caido`: no vale la pena pedirle
/// que suelte las colas.
pub fn suave(m: &mut Mpi, caido: bool) -> Result<(), Fallo> {
    m.callar();
    m.cerrar();
    if m.tarjeta.spc { suave_spc(m, caido) } else { suave_spcv(m, caido) }
}

fn suave_spcv(m: &mut Mpi, caido: bool) -> Result<(), Fallo> {
    if !caido
        && let Err(f) = m.desarmar()
        && m.leer(0, msgu::SCRATCH_1) & 0x70 != 0
    {
        return Err(f);
    }
    m.escribir(0, msgu::REINICIO_SUAVE, 1);
    espera::pausa_ms(500);
    let v = m.leer(0, msgu::REINICIO_SUAVE);
    if v & 0xc0 != 0x40 {
        return Err(Fallo::protocolo(format!("el reinicio suave no ocurrió: registro {:08x}, arranque {:08x}", v, m.leer(0, msgu::SCRATCH_1))));
    }
    esperar(m)
}

/// La secuencia de los SPC: se apagan las interrupciones internas, se paran los
/// bloques desde la memoria global y el registro de reinicio, y se vuelven a
/// levantar.
fn suave_spc(m: &mut Mpi, caido: bool) -> Result<(), Fallo> {
    const GSM_SM: u32 = 0x004f_0000;
    const RB6: u32 = 0x006a_0000;
    const MBIC_AAP1: u32 = 0x0006_0000;
    const MBIC_IOP: u32 = 0x0007_0000;
    const GSM: u32 = 0x0070_0000;
    const GPIO: u32 = 0x0009_0000;
    const ARRIBA: u32 = 0;
    const FIRMA: u32 = 0x252a_cbcd;
    const PARIDAD: [usize; 3] = [0x38, 0x40, 0x48];

    if matches!(m.tarjeta.aparato, 0x8081 | 0x0042) {
        m.correr_ventana(GSM_SM)?;
    }
    if !caido {
        // Si no suelta las colas, el reinicio las quita igual.
        let _ = m.desarmar();
    }
    if m.leer(0, msgu::SCRATCH_2) & 0x04 == 0 {
        m.correr_ventana(RB6)?;
        m.escribir(2, 0x80c0, 0x1234);
        m.escribir(2, 0x80c0, 0x1234);
        espera::pausa_ms(100);
        if m.leer(0, msgu::SCRATCH_2) & 0x04 == 0 {
            return Err(Fallo::protocolo(format!(
                "el firmware no se pone a disposición del reinicio: scratch {:08x} {:08x}",
                m.leer(0, msgu::SCRATCH_1),
                m.leer(0, msgu::SCRATCH_2)
            )));
        }
    }
    m.correr_ventana(MBIC_AAP1)?;
    m.escribir(2, 0x418, 0);
    m.correr_ventana(MBIC_IOP)?;
    m.escribir(2, 0x418, 0);
    // Interrupciones de PCIe: apagarlas y limpiar lo pendiente.
    for (habilitar, causa) in [(0x3040, 0x3044), (0x3048, 0x304c)] {
        m.escribir(1, habilitar, 0);
        let v = m.leer(1, causa);
        m.escribir(1, causa, v);
    }
    let alterna = m.leer(0, msgu::SCRATCH_1) & 0x04 ^ 0x04;
    m.escribir(0, msgu::HOST_SCRATCH_0, FIRMA);
    m.correr_ventana(GSM)?;
    let v = m.leer(2, 0);
    m.escribir(2, 0, v & !0x3b00);
    let paridad = PARIDAD.map(|d| m.leer(2, d));
    for d in PARIDAD {
        m.escribir(2, d, 0);
    }
    m.correr_ventana(GPIO)?;
    let v = m.leer(2, 0x10c);
    m.escribir(2, 0x10c, v & !0x3);
    m.correr_ventana(ARRIBA)?;
    // Bits del registro de reinicio: PCS de IOP y AAP1, BDMA y OSSP.
    let (pcs, motores) = (0x0000_0018, 0x0002_0001);
    let v = m.leer(2, 0);
    m.escribir(2, 0, v & !pcs);
    let v = m.leer(2, 0);
    m.escribir(2, 0, v & !motores);
    espera::pausa_ms(1);
    let v = m.leer(2, 0);
    m.escribir(2, 0, v | motores);
    espera::pausa_ms(1);
    m.correr_ventana(GSM)?;
    let v = m.leer(2, 0);
    m.escribir(2, 0, v | 0x3b00);
    for (d, v) in PARIDAD.into_iter().zip(paridad) {
        m.escribir(2, d, v);
    }
    m.correr_ventana(ARRIBA)?;
    let v = m.leer(2, 0);
    m.escribir(2, 0, v | pcs);
    if !espera::hasta(2_000_000, || m.leer(0, msgu::SCRATCH_1) & 0x04 == alterna) {
        return Err(Fallo::protocolo(format!("el chip no volvió del reinicio: scratch {:08x}", m.leer(0, msgu::SCRATCH_1))));
    }
    m.escribir(0, msgu::ODCR_SPC, u32::MAX);
    m.escribir(0, msgu::ODMR_SPC, 0);
    esperar(m)?;
    if matches!(m.tarjeta.aparato, 0x8081 | 0x0042) {
        m.correr_ventana(GSM_SM)?;
    }
    Ok(())
}
