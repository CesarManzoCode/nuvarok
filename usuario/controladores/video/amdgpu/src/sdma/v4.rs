//! Motor de copias SDMA 4.1.2.

use crate::gpu::anillo::{AnilloMotor, CAMPANA_SDMA0, LARGO};
use crate::gfx::v9::grafico::anillo_responde;
use crate::gpu::registros::*;
use crate::interfaz::{R, Registros};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const LECTURA_EN_MEMORIA: u32 = 1 << 12;

pub fn parar(regs: &dyn Registros) {
    SDMA_ANILLO_CONTROL.cambiar(regs, 1, 0);
    SDMA_IB_CONTROL.cambiar(regs, 1, 0);
    SDMA_CONTROL.cambiar(regs, 1 << 18, 0);
    SDMA_PROCESADOR.cambiar(regs, 1, 1);
    regs.pausa_us(50);
}

pub fn arrancar(regs: &dyn Registros, anillo: &AnilloMotor) -> R<String> {
    parar(regs);
    anillo.vaciar();
    aplicar_dorados(regs, DORADOS_SDMA);
    // Sus campanas: sin este rango, el puente se las manda al CP.
    RANGO_CAMPANA_SDMA0.cambiar(regs, RANGO_CAMPANA_MASCARA, CAMPANA_SDMA0 << 2 | 4 << 16);

    SDMA_PROCESADOR.cambiar(regs, 1, 0);
    // Turnos entre colas, avisos por interrupción y traducción de direcciones.
    const CONTROL: u32 = 1 << 18 | 1 << 1 | 1;
    SDMA_CONTROL.cambiar(regs, CONTROL, CONTROL);
    SDMA_TRADUCCION_PLAZO.escribir(regs, 0x0080_0080);
    SDMA_ESPERA_SEMAFORO.escribir(regs, 0);

    let control = (LARGO / 4).ilog2() << 1 | LECTURA_EN_MEMORIA;
    SDMA_ANILLO_CONTROL.cambiar(regs, 0x7f | LECTURA_EN_MEMORIA, control);
    for r in [SDMA_ANILLO_LECTURA, SDMA_ANILLO_LECTURA_ALTA, SDMA_ANILLO_ESCRITURA, SDMA_ANILLO_ESCRITURA_ALTA] {
        r.escribir(regs, 0);
    }
    let (lectura, escritura) = (anillo.direccion_lectura(), anillo.direccion_escritura());
    SDMA_ANILLO_LECTURA_DIR_ALTA.escribir(regs, (lectura >> 32) as u32);
    SDMA_ANILLO_LECTURA_DIR_BAJA.escribir(regs, lectura as u32 & !3);
    SDMA_ANILLO_BASE.escribir(regs, (anillo.direccion() >> 8) as u32);
    SDMA_ANILLO_BASE_ALTA.escribir(regs, (anillo.direccion() >> 40) as u32);

    // Mientras este bit esté en 1, el motor no toma un puntero a medio escribir.
    SDMA_PUNTERO_MENOR.escribir(regs, 1);
    SDMA_CAMPANA.cambiar(regs, 1 << 28, 1 << 28);
    SDMA_CAMPANA_INDICE.cambiar(regs, CAMPANA_INDICE, CAMPANA_SDMA0 << 2);
    SDMA_ANILLO_ESCRITURA.escribir(regs, 0);
    SDMA_ANILLO_ESCRITURA_ALTA.escribir(regs, 0);
    SDMA_PUNTERO_MENOR.escribir(regs, 0);

    SDMA_ANILLO_ESCRITURA_DIR_BAJA.escribir(regs, escritura as u32);
    SDMA_ANILLO_ESCRITURA_DIR_ALTA.escribir(regs, (escritura >> 32) as u32);
    // Los punteros llegan por campana: no hace falta que sondee la memoria.
    SDMA_ANILLO_SONDEO.cambiar(regs, 1 << 2, 0);
    SDMA_ANILLO_CONTROL.cambiar(regs, 1, 1);
    SDMA_IB_CONTROL.cambiar(regs, 1, 1);

    let valla = anillo.enviar_directo(Vec::new())?;
    anillo_responde(anillo, valla)?;
    Ok(format!("SDMA en marcha (valla {})", valla.0))
}
