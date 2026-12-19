//! Manijas y objetos: tipos, derechos, duplicar, reemplazar, cerrar,
//! propiedades.

use alloc::format;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, derechos, senales};
use nv::llamada;
use nv::{Canal, Error, Evento, Hilo, Proceso};

use crate::apoyo::plazo_ms;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("manijas y objetos");
    informe.probar("ManijaInfo/Duplicar (derechos reducidos)", derechos_reducidos);
    informe.probar("ManijaReemplazar y ManijaCerrar", reemplazar_y_cerrar);
    informe.probar("Propiedades (NOMBRE, ID) de hilo y proceso", propiedades);
}

fn derechos_reducidos() -> R {
    let evento = Evento::crear().en("EventoCrear")?;
    let info = evento.info().en("ManijaInfo")?;
    exigir(info.tipo == TipoObjeto::Evento, || {
        format!("el evento dice ser {:?}", info.tipo)
    })?;
    let solo_esperar = evento
        .duplicar(derechos::ESPERAR | derechos::LEER_PROPIEDADES)
        .en("ManijaDuplicar")?;
    match solo_esperar.senalar(0, senales::SENALADO) {
        Err(Error::SinDerechos) => {}
        otro => {
            return Err(Falla::texto(format!(
                "señalar con una manija sin SENALAR devolvió {:?} y debía ser SinDerechos",
                otro
            )));
        }
    }
    let info2 = solo_esperar.info().en("ManijaInfo(reducida)")?;
    exigir(info2.id == info.id, || "dos manijas del mismo objeto con distinto id".into())?;
    let ampliar = solo_esperar.duplicar(derechos::ESPERAR | derechos::SENALAR);
    exigir(ampliar.is_err(), || {
        "se pudo duplicar una manija con más derechos de los que tenía".into()
    })?;
    // Una manija con ESPERAR sí puede esperar.
    evento.activar().en("ObjetoSenalar")?;
    let obs = solo_esperar
        .esperar(senales::SENALADO, plazo_ms(100))
        .en("ObjetoEsperar")?;
    exigir(obs & senales::SENALADO != 0, || "no vio SENALADO".into())?;
    Ok(dice(
        "evento duplicado con ESPERAR; señalar con ella se rechaza y ampliar derechos también",
        format!(
            "id {}, derechos originales {:#x}, reducidos {:#x}",
            info.id, info.derechos, info2.derechos
        ),
    ))
}

fn reemplazar_y_cerrar() -> R {
    let evento = Evento::crear().en("EventoCrear")?;
    let mut copia = evento.duplicar_igual().en("ManijaDuplicar")?;
    copia.reemplazar(derechos::ESPERAR).en("ManijaReemplazar")?;
    let info = copia.info().en("ManijaInfo")?;
    exigir(info.derechos & derechos::SENALAR == 0, || {
        format!("tras reemplazar quedaron los derechos {:#x}", info.derechos)
    })?;
    let bruta = copia.soltar_sin_cerrar();
    llamada::manija_cerrar(bruta).en("ManijaCerrar")?;
    match llamada::manija_info(bruta) {
        Err(Error::ManijaInvalida) => {}
        otro => {
            return Err(Falla::texto(format!(
                "una manija cerrada respondió {:?} y debía ser ManijaInvalida",
                otro.map(|i| i.id)
            )));
        }
    }
    match llamada::manija_cerrar(bruta) {
        Err(Error::ManijaInvalida) => {}
        otro => {
            return Err(Falla::texto(format!(
                "cerrar dos veces devolvió {:?}",
                otro
            )));
        }
    }
    match llamada::manija_info(0) {
        Err(Error::ManijaInvalida) => {}
        otro => {
            return Err(Falla::texto(format!(
                "la manija 0 respondió {:?}",
                otro.map(|i| i.id)
            )));
        }
    }
    let como_canal = Canal::desde_manija(evento.duplicar_igual().en("ManijaDuplicar")?);
    match como_canal.leer() {
        Err(Error::TipoIncorrecto) => {}
        otro => {
            return Err(Falla::texto(format!(
                "leer un canal con la manija de un evento devolvió {:?}",
                otro.map(|m| m.datos.len())
            )));
        }
    }
    Ok(dice(
        "reemplazar con menos derechos, cerrar dos veces, manija 0 y tipo equivocado",
        "ManijaInvalida y TipoIncorrecto donde corresponden",
    ))
}

fn propiedades() -> R {
    let hilo = Hilo::actual().en("HiloActual")?;
    let proceso = Proceso::actual().en("ProcesoActual")?;
    let id_hilo = hilo.id().en("propiedad ID del hilo")?;
    let id_proceso = proceso.id().en("propiedad ID del proceso")?;
    let nombre_hilo = hilo.nombre().en("propiedad NOMBRE del hilo")?;
    let nombre_proceso = proceso.nombre().en("propiedad NOMBRE del proceso")?;
    let info = hilo.info().en("ManijaInfo(hilo)")?;
    exigir(info.tipo == TipoObjeto::Hilo && info.id_relacionado != 0, || {
        format!(
            "ManijaInfo del hilo dice tipo {:?}, id {} y relacionado {}",
            info.tipo, info.id, info.id_relacionado
        )
    })?;
    exigir(id_hilo != id_proceso || id_hilo != 0, || "ids en cero".into())?;
    Ok(dice(
        "HiloActual y ProcesoActual con sus propiedades",
        format!(
            "proceso «{}» id {}, hilo «{}» id {}",
            nombre_proceso, id_proceso, nombre_hilo, id_hilo
        ),
    ))
}
