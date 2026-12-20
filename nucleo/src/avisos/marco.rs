//! Marco de aviso: armado en la pila del programa y vuelta con `AvisoVolver`.
//!
//! Zona protegida: este archivo decide qué registros ve un manejador y con
//! qué estado vuelve el programa; un error aquí deja correr a un programa con
//! registros o estado vectorial que no eligió.
//!
//! Disposición en la pila (direcciones crecientes):
//!
//! ```text
//! rsp nuevo = base - 8   -> 0 (dirección de retorno: volver sin AvisoVolver falla)
//! base (alineada a 64)   -> MarcoAviso (256 bytes)
//! base + 256             -> área XSAVE (tamano_vectorial bytes, alineada a 64)
//! ```
//!
//! La pila es la alterna si el hilo la configuró y no está ya en ella; si no,
//! la propia, debajo de los 128 bytes de la zona roja de la convención de
//! System V. El manejador recibe `rdi = base`, RFLAGS limpias y el estado
//! vectorial inicial.

use alloc::sync::Arc;
use core::mem::{offset_of, size_of};

use comun::arranque::disposicion::USUARIO_INICIO;
use comun::llamadas::{Error, MarcoAviso, MotivoAviso, RegistrosGenerales, TESTIGO_AVISO_PILA_SOMBRA, motivo_fallo};

use super::{Excepcion, Manejador, bases_actuales, fijar_bases_actuales, validar_bases};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::entradas::banderas_seguras;
use crate::cpu::fpu::{self, AreaVectorial};
use crate::cpu::pila_sombra;
use crate::llamadas::usuario::{self, Plano};
use crate::tareas::Hilo;

/// Bytes del marco sin el área vectorial.
pub const TAMANO_MARCO: u64 = 256;
/// Zona roja de la convención de System V: el código puede usarla sin mover `rsp`.
const ZONA_ROJA: u64 = 128;
/// Vector de fallo de página.
const VECTOR_FALLO_PAGINA: u8 = 14;
/// Código de error de un fallo de página de usuario al escribir.
const CODIGO_ESCRITURA_USUARIO: u64 = 0b110;

/// Copia de `MarcoAviso` con el motivo como número: cualquier patrón de bits
/// es válido, así que se puede leer de usuario.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct MarcoPlano {
    motivo: u32,
    numero: u32,
    dato: u64,
    direccion: u64,
    remitente: u64,
    mascara_anterior: u64,
    registros: RegistrosGenerales,
    tamano_vectorial: u32,
    _relleno: u32,
    _relleno2: [u64; 6],
}

// SEGURIDAD: `repr(C)` formado solo por enteros y `RegistrosGenerales`
// (enteros), sin relleno implícito (lo comprueban las aserciones de abajo).
unsafe impl Plano for MarcoPlano {}

const _: () = {
    assert!(size_of::<MarcoPlano>() == size_of::<MarcoAviso>());
    assert!(size_of::<MarcoPlano>() as u64 == TAMANO_MARCO);
    assert!(offset_of!(MarcoPlano, motivo) == offset_of!(MarcoAviso, motivo));
    assert!(offset_of!(MarcoPlano, numero) == offset_of!(MarcoAviso, numero));
    assert!(offset_of!(MarcoPlano, dato) == offset_of!(MarcoAviso, dato));
    assert!(offset_of!(MarcoPlano, direccion) == offset_of!(MarcoAviso, direccion));
    assert!(offset_of!(MarcoPlano, remitente) == offset_of!(MarcoAviso, remitente));
    assert!(offset_of!(MarcoPlano, mascara_anterior) == offset_of!(MarcoAviso, mascara_anterior));
    assert!(offset_of!(MarcoPlano, registros) == offset_of!(MarcoAviso, registros));
    assert!(offset_of!(MarcoPlano, tamano_vectorial) == offset_of!(MarcoAviso, tamano_vectorial));
    assert!(offset_of!(MarcoPlano, _relleno2) == 208);
};

/// Bytes del área vectorial en el marco (redondeado a 64).
pub fn tamano_vectorial() -> u64 {
    (fpu::tamano_area() as u64).div_ceil(64) * 64
}

/// Lo que se entrega en un marco.
#[derive(Clone, Copy, Debug)]
pub(super) struct Entrega {
    pub motivo: MotivoAviso,
    pub numero: u32,
    pub dato: u64,
    pub direccion: u64,
    pub remitente: u64,
    /// Máscara mientras corre el manejador.
    pub mascara_nueva: u64,
}

/// Motivo de aviso de una excepción.
pub(super) fn motivo_de(excepcion: &Excepcion) -> MotivoAviso {
    match excepcion.motivo_fallo {
        motivo_fallo::SIN_MEMORIA => MotivoAviso::SinMemoria,
        motivo_fallo::PAGINADOR => MotivoAviso::PaginadorFallo,
        _ => MotivoAviso::Excepcion,
    }
}

/// Arma un marco de aviso en la pila del hilo actual y deja `marco` listo
/// para entrar al manejador. Si falla, `marco` y la máscara no cambian.
pub(super) fn armar(
    hilo: &Arc<Hilo>,
    marco: &mut MarcoInterrupcion,
    manejador: Manejador,
    entrega: Entrega,
) -> Result<(), Error> {
    let avisos = hilo.avisos();
    let tamano_vectorial = tamano_vectorial();
    let total = TAMANO_MARCO + tamano_vectorial;
    let alterna = manejador.pila != 0;
    let en_alterna = alterna && marco.rsp >= manejador.pila && marco.rsp - manejador.pila < manejador.tamano_pila;
    let tope = if alterna && !en_alterna {
        manejador.pila + manejador.tamano_pila
    } else {
        marco.rsp.checked_sub(ZONA_ROJA).ok_or(Error::DireccionInvalida)?
    };
    let base = tope.checked_sub(total).ok_or(Error::DireccionInvalida)? & !63;
    let rsp_nuevo = base.checked_sub(8).ok_or(Error::DireccionInvalida)?;
    if rsp_nuevo < USUARIO_INICIO || (alterna && !en_alterna && rsp_nuevo < manejador.pila) {
        return Err(Error::DireccionInvalida);
    }

    let mut area = AreaVectorial::nueva()?;
    area.guardar();
    let (fs_base, gs_base) = bases_actuales();
    let plano = MarcoPlano {
        motivo: entrega.motivo as u32,
        numero: entrega.numero,
        dato: entrega.dato,
        direccion: entrega.direccion,
        remitente: entrega.remitente,
        mascara_anterior: avisos.mascara(),
        registros: marco.a_registros(fs_base, gs_base),
        tamano_vectorial: tamano_vectorial as u32,
        _relleno: 0,
        _relleno2: [0; 6],
    };
    usuario::escribir(base, &plano)?;
    usuario::escribir_bytes(base + TAMANO_MARCO, area.bytes())?;
    usuario::escribir(rsp_nuevo, &0u64)?;
    // Pila sombra de usuario (I-022): un testigo de aviso debajo del puntero
    // actual; `AvisoVolver` solo vuelve si lo encuentra intacto arriba de
    // todo (el manejador, equilibrado, deja el puntero en él). Así un marco
    // de aviso falsificado no puede volver a cualquier lado con otra pila sombra.
    let testigo = if hilo.cet().activa() {
        let ssp = pila_sombra::leer_pl3();
        let direccion = ssp.checked_sub(8).ok_or(Error::DireccionInvalida)?;
        pila_sombra::escribir_usuario(direccion, ssp | TESTIGO_AVISO_PILA_SOMBRA)?;
        Some(direccion)
    } else {
        None
    };

    // El manejador empieza con el estado vectorial inicial.
    area.reiniciar();
    area.restaurar();
    avisos.fijar_mascara(entrega.mascara_nueva);
    if let Some(direccion) = testigo {
        // SEGURIDAD: hilo actual; el testigo quedó escrito en su pila sombra.
        unsafe { pila_sombra::fijar_pl3(direccion) };
    }
    marco.rip = manejador.entrada;
    marco.rsp = rsp_nuevo;
    marco.rdi = base;
    marco.rflags = banderas_seguras(0);
    Ok(())
}

/// Entrega al manejador todos los avisos pendientes que la máscara permite.
/// Si un marco no se puede escribir (pila rota o llena), el hilo recibe un
/// fallo de página que no pasa por su propio manejador.
pub(super) fn entregar_pendientes(hilo: &Arc<Hilo>, marco: &mut MarcoInterrupcion) {
    let avisos = hilo.avisos();
    loop {
        let Some(manejador) = avisos.manejador() else {
            return;
        };
        let mascara = avisos.mascara();
        let Some((numero, dato, remitente)) = avisos.tomar(!mascara) else {
            return;
        };
        let entrega = Entrega {
            motivo: MotivoAviso::Aviso,
            numero,
            dato,
            direccion: 0,
            remitente,
            mascara_nueva: mascara | (1u64 << numero),
        };
        if let Err(error) = armar(hilo, marco, manejador, entrega) {
            let excepcion = Excepcion {
                vector: VECTOR_FALLO_PAGINA,
                codigo: CODIGO_ESCRITURA_USUARIO,
                direccion: marco.rsp,
                motivo_fallo: if error == Error::SinMemoria {
                    motivo_fallo::SIN_MEMORIA
                } else {
                    motivo_fallo::NO_MAPEADO
                },
            };
            super::excepciones::entregar(hilo, marco, excepcion, false);
            return;
        }
    }
}

/// `AvisoVolver`: restaura el estado guardado en el marco de `direccion`
/// (que el programa pudo modificar). Valida todo antes de cambiar nada.
pub(super) fn volver(hilo: &Arc<Hilo>, marco: &mut MarcoInterrupcion, direccion: u64) -> Result<(), Error> {
    let plano: MarcoPlano = usuario::leer(direccion)?;
    if u64::from(plano.tamano_vectorial) != tamano_vectorial() {
        return Err(Error::ArgumentoInvalido);
    }
    let inicio_area = direccion.checked_add(TAMANO_MARCO).ok_or(Error::DireccionInvalida)?;
    let bytes = usuario::leer_bytes(inicio_area, fpu::tamano_area())?;
    let mut area = AreaVectorial::nueva()?;
    area.cargar(&bytes)?;
    let registros = plano.registros;
    validar_bases(registros.fs_base, registros.gs_base)?;
    // Pila sombra: el testigo del aviso más interno está en el puntero (si el
    // manejador vuelve desde su entrada) o más arriba (si vuelve desde una
    // función que llamó). Se busca hacia arriba hasta el tope de la pila
    // sombra del hilo; las palabras de en medio son direcciones de retorno,
    // que nunca tienen el bit 63.
    let testigo = if hilo.cet().activa() {
        Some(buscar_testigo_aviso(pila_sombra::leer_pl3(), hilo.cet().fin())?)
    } else {
        None
    };
    // Todo validado: desde aquí nada falla.
    fijar_bases_actuales(registros.fs_base, registros.gs_base)?;
    area.restaurar();
    marco.desde_registros(&registros);
    hilo.avisos().fijar_mascara(plano.mascara_anterior);
    if let Some(ssp) = testigo {
        // El testigo se borra (no sirve dos veces) y la pila sombra vuelve
        // a donde estaba al entregar el aviso.
        let _ = pila_sombra::escribir_usuario(ssp, 0);
        // SEGURIDAD: hilo actual; `ssp + 8` es el puntero de antes del aviso.
        unsafe { pila_sombra::fijar_pl3(ssp + 8) };
    }
    Ok(())
}

/// Busca hacia arriba desde `ssp` (sin llegar a `fin`) el testigo de aviso de
/// la pila sombra de usuario: la palabra `x` que vale `(x + 8) |
/// TESTIGO_AVISO_PILA_SOMBRA`. `ArgumentoInvalido` si no está.
fn buscar_testigo_aviso(ssp: u64, fin: u64) -> Result<u64, Error> {
    let mut x = ssp & !7;
    while x + 8 <= fin {
        let valor: u64 = usuario::leer(x)?;
        if valor & TESTIGO_AVISO_PILA_SOMBRA != 0 {
            return if valor == (x + 8) | TESTIGO_AVISO_PILA_SOMBRA { Ok(x) } else { Err(Error::ArgumentoInvalido) };
        }
        x += 8;
    }
    Err(Error::ArgumentoInvalido)
}
