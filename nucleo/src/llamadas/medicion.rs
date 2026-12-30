//! Llamadas de mediciones, contadores de rendimiento, trazas y la prueba del
//! depurador del núcleo.
//!
//! Todas exigen un recurso `Mediciones` (el raíz o uno derivado de ese tipo).
//! Los contadores de rendimiento son un objeto con manija: `ContadoresLeer`
//! pide el derecho `LEER` y `ContadoresControlar` el derecho `ESCRIBIR`; medir
//! a un hilo exige además el derecho `DEPURAR` sobre su manija.

use alloc::sync::Arc;
use alloc::vec::Vec;

use comun::llamadas::{ConfigContadores, Error, TipoRecurso, derechos};
use comun::medicion::orden;

use super::{Resultado, Salida, a_largo, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::percpu;
use crate::medicion::pmu::CONTADORES;
use crate::medicion::{self, Contadores, muestreo, traza};
use crate::objetos::Objeto;
use crate::objetos::recurso::exigir;
use crate::tareas::{self, Hilo};

/// Más bytes de eventos de traza que se entregan en una sola llamada.
const MAX_BYTES_TRAZA: usize = 64 * 1024;

/// `MedicionesCpu(recurso, cpu, *MedicionesCpu) -> 0`.
pub fn mediciones_cpu(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, cpu, destino, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let cpu = a_largo(cpu)?;
    if cpu >= percpu::cantidad() {
        return Err(Error::FueraDeRango);
    }
    let medidas = medicion::mediciones_cpu(cpu).ok_or(Error::FueraDeRango)?;
    usuario::escribir(destino, &medidas)?;
    Ok(Salida::NADA)
}

/// `MedicionesSistema(recurso, *MedicionesSistema) -> 0`.
pub fn mediciones_sistema(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, destino, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    usuario::escribir(destino, &medicion::mediciones_sistema())?;
    Ok(Salida::NADA)
}

/// `ContadoresCrear(recurso, *ConfigContadores) -> manija`.
pub fn contadores_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, direccion, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let config: ConfigContadores = usuario::leer(direccion)?;
    let cantidad = a_largo(u64::from(config.cantidad))?;
    if cantidad == 0 || cantidad > CONTADORES {
        return Err(Error::ArgumentoInvalido);
    }
    let proceso = tareas::proceso_actual().ok_or(Error::Interno)?;
    let (cpu, hilo_id) = if config.hilo != 0 {
        let hilo = proceso.manijas().obtener_como::<Hilo>(config.hilo, derechos::DEPURAR)?;
        (0, Some(hilo.id()))
    } else {
        (a_largo(u64::from(config.cpu))?, None)
    };
    let conjunto = Contadores::crear(cpu, hilo_id, &config.eventos[..cantidad])?;
    let objeto: Arc<dyn Objeto> = conjunto.clone();
    match proceso.manijas().agregar(objeto, conjunto.derechos_por_defecto()) {
        Ok(manija) => Ok(Salida::uno(u64::from(manija))),
        Err(error) => {
            // Nunca tuvo manija: se saca del registro como al cerrar la última.
            conjunto.al_cerrar_ultima_manija();
            Err(error)
        }
    }
}

/// `ContadoresLeer(contadores, *valores, cantidad) -> 0`; `rdx` = valores escritos.
/// Con `cantidad` menor que los contadores del conjunto falla con `BuferChico` y deja
/// en `rdx` cuántos hacen falta.
pub fn contadores_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, destino, cantidad, ..] = argumentos(marco);
    let proceso = tareas::proceso_actual().ok_or(Error::Interno)?;
    let conjunto = proceso.manijas().obtener_como::<Contadores>(a_u32(manija)?, derechos::LEER)?;
    let pedidos = a_largo(cantidad)?;
    if pedidos < conjunto.cantidad() {
        marco.rdx = conjunto.cantidad() as u64;
        return Err(Error::BuferChico);
    }
    let mut valores = [0u64; CONTADORES];
    let escritos = conjunto.leer(&mut valores)?;
    usuario::escribir_arreglo(destino, &valores[..escritos])?;
    Ok(Salida::dos(0, escritos as u64))
}

/// `ContadoresControlar(contadores, habilitar) -> 0` (`habilitar` es 0 o 1).
pub fn contadores_controlar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, habilitar, ..] = argumentos(marco);
    let habilitar = match habilitar {
        0 => false,
        1 => true,
        _ => return Err(Error::ArgumentoInvalido),
    };
    let proceso = tareas::proceso_actual().ok_or(Error::Interno)?;
    let conjunto = proceso.manijas().obtener_como::<Contadores>(a_u32(manija)?, derechos::ESCRIBIR)?;
    conjunto.controlar(habilitar)?;
    Ok(Salida::NADA)
}

/// `TrazaControlar(recurso, categorias) -> 0`: enciende exactamente esas categorías.
pub fn traza_controlar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, categorias, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    traza::controlar(categorias)?;
    Ok(Salida::NADA)
}

/// `TrazaLeer(recurso, cpu, *buf, largo) -> bytes`: entrega eventos de 32 bytes
/// (secuencia, TSC, metadatos, dato) de la CPU `cpu` desde donde quedó la última
/// lectura. Los eventos entregados no se vuelven a entregar aunque la copia al
/// programa falle.
pub fn traza_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, cpu, destino, largo, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let cpu = a_largo(cpu)?;
    if cpu >= percpu::cantidad() {
        return Err(Error::FueraDeRango);
    }
    let largo = a_largo(largo)?.min(MAX_BYTES_TRAZA);
    let largo = largo - largo % traza::BYTES_EVENTO;
    if largo == 0 {
        return Err(Error::BuferChico);
    }
    let mut bytes: Vec<u8> = Vec::new();
    bytes.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    bytes.resize(largo, 0);
    let escritos = traza::leer(cpu, &mut bytes)?;
    usuario::escribir_bytes(destino, &bytes[..escritos])?;
    Ok(Salida::uno(escritos as u64))
}

/// `DepuradorProbar(recurso, *PruebaDepurador) -> 0`: pone, dispara y quita en
/// esta CPU los puntos de parada del núcleo sobre la función y el dato de la
/// prueba (`depurador::probar`), sin detener la máquina.
pub fn depurador_probar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, destino, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let resultado = crate::depurador::probar()?;
    usuario::escribir(destino, &resultado)?;
    Ok(Salida::NADA)
}

/// `MedicionAnotar(clave, valor, *bytes, largo) -> 1` si se está grabando.
pub fn medicion_anotar(marco: &mut MarcoInterrupcion) -> Resultado {
    if !muestreo::activa() {
        return Ok(Salida::uno(0));
    }
    let [clave, valor, origen, largo, ..] = argumentos(marco);
    let clave = a_u32(clave)?;
    let largo = a_largo(largo)?;
    if largo > comun::medicion::MAX_NOTA {
        return Err(Error::ArgumentoInvalido);
    }
    // La clave 0 solo pregunta.
    if clave != 0 {
        let mut bytes = [0u8; comun::medicion::MAX_NOTA];
        usuario::leer_en(origen, &mut bytes[..largo])?;
        let proceso = tareas::proceso_actual().ok_or(Error::Interno)?;
        muestreo::nota(proceso.id(), clave, valor, &bytes[..largo]);
    }
    Ok(Salida::uno(1))
}

/// `MedicionLeer(recurso, cpu, *buf, largo) -> bytes`; `rdx` = registros perdidos.
pub fn medicion_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, cpu, destino, largo, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let cpu = a_largo(cpu)?;
    if cpu >= percpu::cantidad() {
        return Err(Error::FueraDeRango);
    }
    let largo = a_largo(largo)?.min(muestreo::MAX_LECTURA);
    let largo = largo - largo % comun::medicion::BYTES_REGISTRO;
    if largo == 0 {
        return Err(Error::BuferChico);
    }
    let mut bytes: Vec<u8> = Vec::new();
    bytes.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    let perdidos = muestreo::leer(cpu, largo, &mut bytes)?;
    usuario::escribir_bytes(destino, &bytes)?;
    Ok(Salida::dos(bytes.len() as u64, perdidos))
}

/// `MedicionEncender(recurso, que) -> número de la grabación, 0 si queda apagada`.
pub fn medicion_encender(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, que, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let sesion = match a_u32(que)? {
        orden::ENCENDER => muestreo::encender()?,
        orden::APAGAR => muestreo::apagar()?,
        orden::SOLTAR => muestreo::soltar()?,
        orden::LATIDO => muestreo::latido(true),
        orden::SIN_LATIDO => muestreo::latido(false),
        _ => return Err(Error::ArgumentoInvalido),
    };
    Ok(Salida::uno(u64::from(sesion)))
}

/// `MedicionLlamadas(recurso, *[u64; 2], cantidad) -> cantidad`.
pub fn medicion_llamadas(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, destino, cantidad, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Mediciones)?;
    let cantidad = a_largo(cantidad)?.min(comun::medicion::cuenta::TOTAL);
    let mut valores: Vec<u64> = Vec::new();
    valores.try_reserve_exact(cantidad * 2).map_err(|_| Error::SinMemoria)?;
    for i in 0..cantidad {
        valores.extend(muestreo::cuenta(i));
    }
    usuario::escribir_arreglo(destino, &valores)?;
    Ok(Salida::uno(cantidad as u64))
}
