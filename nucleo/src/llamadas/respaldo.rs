//! Llamadas del respaldo de la memoria anónima (`Respaldo*`). El mecanismo
//! está en `memoria::respaldo`.
//!
//! `RespaldoCrear`, `RespaldoPolitica`, `RespaldoExpulsar` y `RespaldoExcluir`
//! piden el recurso `RespaldoMemoria` (o el raíz); las que usan la manija del
//! respaldo, `LEER | ESCRIBIR` (`RespaldoInfo`, `LEER_PROPIEDADES`). El puerto
//! pide `ESCRIBIR`, y el proceso o grupo que se nombra, `LEER_PROPIEDADES`: lo
//! que autoriza es el recurso.

use alloc::sync::Arc;

use comun::llamadas::{Error, PedidoRespaldo, PoliticaRespaldo, ResultadoRespaldo, TipoObjeto, TipoRecurso, derechos};

use super::usuario;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::usuario::rango_de_usuario;
use crate::memoria::PAGINA_USIZE;
use crate::memoria::respaldo::{self, Objetivo, Respaldo};
use crate::objetos::{Objeto, Puerto, como, recurso};
use crate::tareas::{self, Grupo, Proceso};

/// Pedidos o resultados por llamada como mucho.
const MAX_LOTE: usize = 1024;

fn proceso() -> Result<Arc<Proceso>, Error> {
    tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)
}

fn respaldo_con(manija: u64, requeridos: u32) -> Result<Arc<Respaldo>, Error> {
    proceso()?.manijas().obtener_como::<Respaldo>(a_u32(manija)?, requeridos)
}

/// Valida un lote: `cantidad` estructuras de `tamano` bytes en `arreglo` y una
/// página por cada una en `bufer`.
fn validar_lote(arreglo: u64, cantidad: u64, tamano: usize, bufer: u64, largo: u64) -> Result<usize, Error> {
    let cantidad = a_largo(cantidad)?;
    if cantidad > MAX_LOTE {
        return Err(Error::FueraDeRango);
    }
    let paginas = cantidad * PAGINA_USIZE;
    if a_largo(largo)? < paginas {
        return Err(Error::ArgumentoInvalido);
    }
    if cantidad != 0 && (!rango_de_usuario(arreglo, cantidad * tamano) || !rango_de_usuario(bufer, paginas)) {
        return Err(Error::DireccionInvalida);
    }
    Ok(cantidad)
}

/// `RespaldoCrear(recurso, puerto, clave, ranuras, prioridad) -> manija`. El
/// proceso pasa a ser crítico para la memoria: sus fallos pueden usar la
/// reserva de emergencia y sus páginas nunca salen.
pub fn respaldo_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, puerto, clave, ranuras, prioridad, _] = argumentos(marco);
    recurso::exigir(a_u32(r)?, TipoRecurso::RespaldoMemoria)?;
    let prioridad = a_u32(prioridad)?;
    let proceso = proceso()?;
    let puerto = proceso.manijas().obtener_como::<Puerto>(a_u32(puerto)?, derechos::ESCRIBIR)?;
    let respaldo = Respaldo::crear(&puerto, clave, ranuras, prioridad)?;
    let d = respaldo.derechos_por_defecto();
    match proceso.manijas().agregar(respaldo.clone(), d) {
        Ok(m) => {
            // Solo si se creó, porque no se deshace. Si en este instante ya
            // salía alguna página suya, marcarlo la trae de vuelta.
            proceso.espacio().marcar_critico_memoria();
            Ok(Salida::uno(u64::from(m)))
        }
        Err(e) => {
            // Nunca tuvo manija: nadie más lo va a cerrar.
            respaldo.al_cerrar_ultima_manija();
            Err(e)
        }
    }
}

/// `RespaldoTomar(respaldo, *PedidoRespaldo, cantidad, *buf, largo_buf) -> entregados`.
pub fn respaldo_tomar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, pedidos, cantidad, bufer, largo, _] = argumentos(marco);
    let respaldo = respaldo_con(r, derechos::LEER | derechos::ESCRIBIR)?;
    let cantidad = validar_lote(pedidos, cantidad, size_of::<PedidoRespaldo>(), bufer, largo)?;
    Ok(Salida::uno(respaldo.tomar(pedidos, cantidad, bufer)?))
}

/// `RespaldoCompletar(respaldo, *ResultadoRespaldo, cantidad, *buf, largo_buf) -> 0`.
pub fn respaldo_completar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, resultados, cantidad, bufer, largo, _] = argumentos(marco);
    let respaldo = respaldo_con(r, derechos::LEER | derechos::ESCRIBIR)?;
    let cantidad = validar_lote(resultados, cantidad, size_of::<ResultadoRespaldo>(), bufer, largo)?;
    respaldo.completar(resultados, cantidad, bufer)?;
    Ok(Salida::NADA)
}

/// `RespaldoInfo(respaldo, *InfoRespaldo) -> 0`.
pub fn respaldo_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, destino, ..] = argumentos(marco);
    let info = respaldo_con(r, derechos::LEER_PROPIEDADES)?.info()?;
    usuario::escribir(destino, &info)?;
    Ok(Salida::NADA)
}

/// `RespaldoRetirar(respaldo) -> 0`.
pub fn respaldo_retirar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, ..] = argumentos(marco);
    respaldo_con(r, derechos::LEER | derechos::ESCRIBIR)?.retirar()?;
    Ok(Salida::NADA)
}

/// `RespaldoPolitica(recurso, *PoliticaRespaldo) -> 0`.
pub fn respaldo_politica(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, politica, ..] = argumentos(marco);
    recurso::exigir(a_u32(r)?, TipoRecurso::RespaldoMemoria)?;
    let politica: PoliticaRespaldo = usuario::leer(politica)?;
    respaldo::fijar_politica(&politica)?;
    Ok(Salida::NADA)
}

/// `RespaldoExpulsar(recurso, objetivo, paginas) -> páginas que se pidió guardar`.
pub fn respaldo_expulsar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, objetivo, paginas, ..] = argumentos(marco);
    recurso::exigir(a_u32(r)?, TipoRecurso::RespaldoMemoria)?;
    let objetivo = if objetivo == 0 {
        Objetivo::Todos
    } else {
        let objeto = proceso()?.manijas().obtener_con(a_u32(objetivo)?, derechos::LEER_PROPIEDADES)?;
        match objeto.tipo() {
            TipoObjeto::Proceso => Objetivo::Proceso(como::<Proceso>(objeto)?.espacio().clone()),
            TipoObjeto::Grupo => Objetivo::Grupo(como::<Grupo>(objeto)?),
            _ => return Err(Error::TipoIncorrecto),
        }
    };
    Ok(Salida::uno(respaldo::expulsar(&objetivo, paginas)?))
}

/// `RespaldoExcluir(recurso, proceso, excluir) -> 0`.
pub fn respaldo_excluir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, p, excluir, ..] = argumentos(marco);
    recurso::exigir(a_u32(r)?, TipoRecurso::RespaldoMemoria)?;
    if excluir > 1 {
        return Err(Error::ArgumentoInvalido);
    }
    let objetivo = proceso()?.manijas().obtener_como::<Proceso>(a_u32(p)?, derechos::LEER_PROPIEDADES)?;
    objetivo.espacio().excluir_de_respaldo(excluir == 1)?;
    Ok(Salida::NADA)
}
