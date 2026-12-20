//! Llamada de programas: `ProgramaCargar`, la carga de un programa ELF desde
//! un objeto de memoria con el mismo cargador que arranca `inicio`
//! (`crate::programas`).
//!
//! Derechos: `ADMINISTRAR` sobre el grupo donde nace el proceso y `LEER`
//! sobre la memoria con el ELF; las manijas que se entregan, los mismos que
//! en `CanalEscribir` (`TRANSFERIR`, y `DUPLICAR` si se duplican).

use alloc::vec::Vec;

use comun::llamadas::{
    ArgumentosPrograma, Error, MAX_BYTES_PROGRAMA, MAX_MANIJAS_PROGRAMA, ManijaEnMensaje, derechos,
};

use super::objetos::{agregar_manija, con_manijas, proceso_actual};
use super::usuario;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::memoria::ObjetoMemoria;
use crate::objetos::Objeto;
use crate::tareas::{Grupo, MAX_NOMBRE};

fn obtener<T: Objeto>(valor: u64, derechos_requeridos: u32) -> Result<alloc::sync::Arc<T>, Error> {
    let manija = a_u32(valor).map_err(|_| Error::ManijaInvalida)?;
    con_manijas(|tabla| tabla.obtener_como::<T>(manija, derechos_requeridos))
}

/// `ProgramaCargar(grupo, *ArgumentosPrograma) -> manija proceso`.
///
/// Todo lo que viene del llamador se lee y se comprueba antes de cargar
/// nada; las manijas a entregar se sacan de su tabla solo cuando el ELF ya
/// se validó y el proceso está armado. La manija del proceso entra en la
/// tabla del llamador antes de arrancar su hilo: si no cabe, el programa no
/// llega a correr.
pub fn programa_cargar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [grupo, direccion, ..] = argumentos(marco);
    let grupo = obtener::<Grupo>(grupo, derechos::ADMINISTRAR)?;
    let args: ArgumentosPrograma = usuario::leer(direccion)?;
    if args._relleno != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let largo_nombre = a_largo(args.largo_nombre)?;
    if largo_nombre == 0 || largo_nombre > MAX_NOMBRE {
        return Err(Error::ArgumentoInvalido);
    }
    let nombre = usuario::leer_texto(args.nombre, largo_nombre)?;
    let cantidad = a_largo(args.cantidad_manijas)?;
    if cantidad > MAX_MANIJAS_PROGRAMA {
        return Err(Error::FueraDeRango);
    }
    let pedidas: Vec<ManijaEnMensaje> = usuario::leer_arreglo(args.manijas, cantidad)?;

    let memoria = obtener::<ObjetoMemoria>(u64::from(args.memoria), derechos::LEER)?;
    if args.largo == 0 || args.largo > MAX_BYTES_PROGRAMA {
        return Err(Error::FueraDeRango);
    }
    let fin = args.desplazamiento.checked_add(args.largo).ok_or(Error::FueraDeRango)?;
    if fin > memoria.tamano() {
        return Err(Error::FueraDeRango);
    }
    // `largo <= MAX_BYTES_PROGRAMA`, que cabe en `usize`.
    let largo = args.largo as usize;
    let mut datos: Vec<u8> = Vec::new();
    datos.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    datos.resize(largo, 0);
    memoria.leer(args.desplazamiento, &mut datos)?;
    drop(memoria);

    let llamador = proceso_actual()?;
    let mut manija_proceso = None;
    let resultado = crate::programas::cargar(
        &datos,
        &nombre,
        &grupo,
        || llamador.manijas().sacar_para_mensaje(&pedidas, &[]),
        |proceso| {
            manija_proceso = Some(agregar_manija(proceso.clone())?);
            Ok(())
        },
    );
    match (resultado, manija_proceso) {
        (Ok(_), Some(manija)) => Ok(Salida::uno(u64::from(manija))),
        (Ok(_), None) => {
            crate::error!("programas: «{nombre}» arrancó sin que su manija quedara en la tabla de quien lo cargó");
            Err(Error::Interno)
        }
        (Err(error), manija) => {
            // El proceso no arrancó (o se terminó al fallar su arranque): su
            // manija, si alcanzó a entrar, se quita de la tabla.
            if let Some(manija) = manija {
                let quitada = con_manijas(|tabla| tabla.quitar(manija));
                drop(quitada);
            }
            Err(error)
        }
    }
}
