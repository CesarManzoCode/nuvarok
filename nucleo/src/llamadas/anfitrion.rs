//! `Anfitrion` y `AnfitrionObjetos`: lo que un controlador de modo usuario de
//! una máquina virtual pide y solo puede hacer el núcleo (`anfitriones`). Las
//! dos piden un recurso `Anfitrion`.

use alloc::sync::Arc;

use comun::llamadas::{Cache, Error, TipoRecurso, derechos, objetos_anfitrion, operacion_anfitrion};

use super::objetos::{agregar_manija, proceso_actual};
use super::usuario;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::anfitriones::{self, Tipo, hyperv, vmware, xen};
use crate::aparatos::{DominioDma, InterrupcionUsuario};
use crate::cpu::MarcoInterrupcion;
use crate::memoria::{DirFisica, ObjetoMemoria};
use crate::objetos::Objeto;
use crate::objetos::recurso;

fn exigir(manija: u64) -> Result<(), Error> {
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    recurso::exigir(manija, TipoRecurso::Anfitrion)?;
    if anfitriones::tipo() == Tipo::Ninguno {
        return Err(Error::NoSoportado);
    }
    Ok(())
}

fn puerto_de(valor: u64) -> Result<u32, Error> {
    a_u32(valor)
}

/// `Anfitrion(recurso, operacion, a, b, c) -> según la operación`.
pub fn anfitrion(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, operacion, a, b, c, _] = argumentos(marco);
    exigir(manija)?;
    match operacion {
        operacion_anfitrion::PEDIR_APAGADO => {
            if a > 1 {
                return Err(Error::ArgumentoInvalido);
            }
            crate::energia::eventos::anfitrion_pide(a == 1);
            Ok(Salida::NADA)
        }
        operacion_anfitrion::HORA => {
            let ns = i64::try_from(a).map_err(|_| Error::FueraDeRango)?;
            if b != 0 && ns.abs_diff(crate::reloj::pared()) <= b {
                return Ok(Salida::uno(0));
            }
            crate::reloj::fijar_pared(ns)?;
            Ok(Salida::uno(1))
        }
        operacion_anfitrion::MEMORIA => {
            let memoria = crate::memoria::estadisticas();
            match a {
                0 => Ok(Salida::uno(memoria.total)),
                1 => Ok(Salida::uno(memoria.libre)),
                _ => Err(Error::ArgumentoInvalido),
            }
        }
        operacion_anfitrion::HYPERV_LLAMAR => {
            let largo = a_largo(c)?;
            if largo > hyperv::MAX_ENTRADA {
                return Err(Error::FueraDeRango);
            }
            let datos = usuario::leer_bytes(b, largo)?;
            Ok(Salida::uno(hyperv::llamar(a_u32(a)?, &datos)?))
        }
        operacion_anfitrion::HYPERV_FIN_MENSAJE => hyperv::fin_de_mensaje().map(|()| Salida::NADA),
        operacion_anfitrion::XEN_NOTIFICAR => xen::notificar(puerto_de(a)?).map(|()| Salida::NADA),
        operacion_anfitrion::XEN_CERRAR => xen::cerrar(puerto_de(a)?).map(|()| Salida::NADA),
        operacion_anfitrion::XEN_PRESTAR => {
            let manija = a_u32(a).map_err(|_| Error::ManijaInvalida)?;
            let memoria = proceso_actual()?.manijas().obtener_como::<ObjetoMemoria>(manija, derechos::ESCRIBIR)?;
            // Solo RAM corriente del programa: nunca memoria de aparatos.
            if !memoria.es_anonima() {
                return Err(Error::ArgumentoInvalido);
            }
            let fijacion = memoria.fijar(0, memoria.tamano())?;
            Ok(Salida::uno(xen::prestar(fijacion)?))
        }
        operacion_anfitrion::XEN_RECUPERAR => xen::recuperar(a).map(|()| Salida::NADA),
        operacion_anfitrion::VMWARE_PUERTA => {
            let mut registros: [u32; 6] = usuario::leer(a)?;
            vmware::puerta(&mut registros)?;
            usuario::escribir(a, &registros)?;
            Ok(Salida::NADA)
        }
        _ => Err(Error::ArgumentoInvalido),
    }
}

/// Memoria que arma el núcleo sobre páginas que el anfitrión usa y que no se
/// liberan.
fn memoria_del_anfitrion(base: DirFisica, paginas: u64) -> Arc<dyn Objeto> {
    ObjetoMemoria::nueva_fisica_nucleo(base, paginas, Cache::Normal, false)
}

fn objeto(i: Arc<InterrupcionUsuario>) -> Arc<dyn Objeto> {
    i
}

/// `AnfitrionObjetos(recurso, operacion, a, *[u32; 4]) -> valor`.
pub fn anfitrion_objetos(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, operacion, a, salida, ..] = argumentos(marco);
    exigir(manija)?;
    let mut manijas = [0u32; 4];
    // La salida se comprueba antes de crear nada.
    usuario::escribir(salida, &manijas)?;
    let (objetos, valor): ([Option<Arc<dyn Objeto>>; 4], u64) = match operacion {
        objetos_anfitrion::DOMINIO => {
            let dominio: Arc<dyn Objeto> = DominioDma::directo()?;
            ([Some(dominio), None, None, None], 0)
        }
        objetos_anfitrion::HYPERV => {
            let s = hyperv::iniciar()?;
            (
                [
                    Some(objeto(s.interrupcion)),
                    Some(memoria_del_anfitrion(s.mensajes, 1)),
                    Some(memoria_del_anfitrion(s.sucesos, 1)),
                    None,
                ],
                u64::from(s.vp),
            )
        }
        objetos_anfitrion::XEN => {
            xen::iniciar()?;
            ([None, None, None, None], 0)
        }
        objetos_anfitrion::XEN_PUERTO => {
            let remoto = u16::try_from(a).map_err(|_| Error::ArgumentoInvalido)?;
            let (i, puerto) = xen::abrir_puerto(remoto)?;
            ([Some(objeto(i)), None, None, None], u64::from(puerto))
        }
        objetos_anfitrion::XEN_ALMACEN => {
            let (pagina, i, puerto) = xen::almacen()?;
            ([Some(memoria_del_anfitrion(pagina, 1)), Some(objeto(i)), None, None], u64::from(puerto))
        }
        objetos_anfitrion::XEN_TABLA => {
            let (base, marcos) = xen::tabla(a_largo(a)?)?;
            ([Some(memoria_del_anfitrion(base, marcos as u64)), None, None, None], marcos as u64)
        }
        _ => return Err(Error::ArgumentoInvalido),
    };
    for (lugar, objeto) in manijas.iter_mut().zip(objetos) {
        if let Some(objeto) = objeto {
            *lugar = agregar_manija(objeto)?;
        }
    }
    usuario::escribir(salida, &manijas)?;
    Ok(Salida::uno(valor))
}
