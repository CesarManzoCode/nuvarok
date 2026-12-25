//! Llamadas de energía: apagar, reiniciar, suspender, política de
//! frecuencia, ahorro de los enlaces PCIe, información y eventos. Todas piden
//! una manija de recurso con la parte `Energia`, salvo las de hibernación, que
//! piden la parte `Hibernacion`.

use alloc::vec::Vec;

use comun::llamadas::{
    EnlaceAspm, Error, InfoEnergia, InfoHibernacion, MAX_PROCESOS_HIBERNACION, PeticionHibernacion, LimitePotencia,
    MedicionEnergia, PoliticaFrecuencia, ResidenciaEnergia, ResidenciasEnergia, Suspension, TipoRecurso, derechos,
    operacion_energia,
};

use super::objetos::{agregar_manija, con_manijas};
use super::{Resultado, Salida, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::percpu;
use crate::energia;
use crate::objetos::recurso;

/// Exige que `manija` sea un recurso con la parte `Energia`.
fn exigir_energia(manija: u64) -> Result<(), Error> {
    recurso::exigir(a_u32(manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Energia)?;
    Ok(())
}

/// `EnergiaApagar(recurso)`: no vuelve si se apaga.
pub fn energia_apagar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let Err(e) = energia::apagar();
    Err(e)
}

/// `EnergiaReiniciar(recurso)`: no vuelve.
pub fn energia_reiniciar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    energia::reiniciar()
}

/// `EnergiaSuspender(recurso, *Suspension) -> 0` después de despertar.
pub fn energia_suspender(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, peticion, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let peticion: Suspension = usuario::leer(peticion)?;
    energia::suspender(peticion)?;
    Ok(Salida::NADA)
}

/// `EnergiaFrecuencia(recurso, *PoliticaFrecuencia) -> 0`.
pub fn energia_frecuencia(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, politica, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let politica: PoliticaFrecuencia = usuario::leer(politica)?;
    energia::fijar_politica(politica)?;
    Ok(Salida::NADA)
}

/// `EnergiaInfo(recurso, *InfoEnergia) -> 0`.
pub fn energia_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, destino, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let info: InfoEnergia = energia::info();
    usuario::escribir(destino, &info)?;
    Ok(Salida::NADA)
}

/// `EnergiaMediciones(recurso, operación, cpu, *dato) -> 0`.
pub fn energia_mediciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, operacion, cpu, dato, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let cpu = a_u32(cpu)? as usize;
    if percpu::de(cpu).is_none_or(|datos| !datos.en_linea()) {
        return Err(Error::FueraDeRango);
    }
    match operacion {
        operacion_energia::LEER => {
            let mut medida = energia::medir(cpu)?;
            if let Some(m) = crate::medicion::mediciones_cpu(cpu) {
                medida.frecuencia_mhz = m.frecuencia_mhz;
            }
            usuario::escribir::<MedicionEnergia>(dato, &medida)?;
        }
        operacion_energia::LIMITAR => {
            let limite: LimitePotencia = usuario::leer(dato)?;
            energia::limitar_potencia(cpu, &limite)?;
        }
        operacion_energia::RESIDENCIAS => {
            let mut todas = ResidenciasEnergia::default();
            for (destino, (nombre, ns)) in todas.estados.iter_mut().zip(energia::residencias(cpu)) {
                let mut r = ResidenciaEnergia { nombre: [0; 16], ns };
                for (a, b) in r.nombre.iter_mut().zip(nombre.bytes()) {
                    *a = b;
                }
                *destino = r;
                todas.cantidad += 1;
            }
            usuario::escribir(dato, &todas)?;
        }
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `EnergiaEventosObtener(recurso) -> manija` del evento con `senales::ENERGIA`.
pub fn energia_eventos_obtener(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let evento = energia::suscribir()?;
    let nueva = agregar_manija(evento)?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `EnergiaEventos(recurso) -> máscara` de `evento_energia` pendientes (los limpia).
pub fn energia_eventos(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    Ok(Salida::uno(u64::from(energia::leer_eventos()?)))
}

/// `EnergiaNotificaciones(recurso, puerto, clave)`: registra el puerto que recibe
/// las notificaciones del AML. Exige escribir en el puerto.
pub fn energia_notificaciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, puerto, clave, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let puerto = a_u32(puerto).map_err(|_| Error::ManijaInvalida)?;
    let puerto = con_manijas(|tabla| tabla.obtener_como::<crate::objetos::Puerto>(puerto, derechos::ESCRIBIR))?;
    energia::registrar_puerto_notificaciones(puerto, clave);
    Ok(Salida::NADA)
}

/// `EnergiaAspm(recurso, politica, *EnlaceAspm, capacidad) -> enlaces`.
pub fn energia_aspm(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, politica, destino, capacidad, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let politica = a_u32(politica)?;
    let capacidad = usize::try_from(capacidad).map_err(|_| Error::ArgumentoInvalido)?;
    let mut enlaces: Vec<EnlaceAspm> = Vec::new();
    let (cantidad, distinto) = crate::aparatos::aspm::aplicar(politica, &mut enlaces)?;
    let n = enlaces.len().min(capacidad);
    if n > 0 {
        usuario::escribir_arreglo(destino, &enlaces[..n])?;
    }
    if distinto {
        return Err(Error::Hardware);
    }
    Ok(Salida::uno(cantidad as u64))
}

/// Exige que `manija` sea un recurso con la parte `Hibernacion`.
fn exigir_hibernacion(manija: u64) -> Result<alloc::sync::Arc<recurso::Recurso>, Error> {
    recurso::exigir(a_u32(manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Hibernacion)
}

/// `HibernacionPreparar(recurso, *PeticionHibernacion, *InfoHibernacion) -> 0`.
pub fn hibernacion_preparar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, peticion, destino, ..] = argumentos(marco);
    let recurso = exigir_hibernacion(manija)?;
    let peticion: PeticionHibernacion = usuario::leer(peticion)?;
    let cantidad = peticion.cantidad_procesos as usize;
    if cantidad > MAX_PROCESOS_HIBERNACION {
        return Err(Error::ArgumentoInvalido);
    }
    let manijas: Vec<u32> = if cantidad == 0 { Vec::new() } else { usuario::leer_arreglo(peticion.procesos, cantidad)? };
    let mut quedan: Vec<u64> = Vec::new();
    quedan.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    for m in manijas {
        let p = con_manijas(|t| t.obtener_como::<crate::tareas::Proceso>(m, derechos::LEER))?;
        quedan.push(p.id());
    }
    let info: InfoHibernacion = energia::hibernacion::preparar(peticion.capacidad, &quedan, recurso)?;
    usuario::escribir(destino, &info)?;
    Ok(Salida::NADA)
}

/// `HibernacionLeer(recurso, desplazamiento, *buf, largo) -> bytes`.
pub fn hibernacion_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, desplazamiento, destino, largo, ..] = argumentos(marco);
    exigir_hibernacion(manija)?;
    let copiados = energia::hibernacion::leer(desplazamiento, largo, |trozo, posicion| {
        usuario::escribir_bytes(destino.wrapping_add(posicion), trozo)
    })?;
    Ok(Salida::uno(copiados))
}

/// `HibernacionTerminar(recurso, modo) -> 0`. `ENTRAR` y `APAGAR` no vuelven si funcionan.
pub fn hibernacion_terminar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, modo, ..] = argumentos(marco);
    exigir_hibernacion(manija)?;
    energia::hibernacion::terminar(a_u32(modo)?)?;
    Ok(Salida::NADA)
}
