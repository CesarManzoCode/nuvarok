//! Excepciones de procesos hijos: canales de proceso, de grupo, de hilo y de
//! depurador; resolver, continuar en otra instrucción y terminar. Al final,
//! un fallo que nadie atiende, para ver la pantalla de fallo del núcleo.

use alloc::format;

use biblioteca as nv;
use nv::canal::EventoExcepcion;
use nv::tiempo::Instante;
use nv::{Canal, Error};

use crate::apoyo::plazo_ms;
use crate::ctx::Ctx;
use crate::hijos::{BASE_CODIGO, Hijo};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("excepciones");
    informe.probar("Excepciones del hijo: división entre cero y acceso nulo", || {
        proceso_resuelve(ctx)
    });
    informe.probar("Excepción del hijo: terminarlo desde el canal", || terminar_en_canal(ctx));
    informe.probar("Canal de excepciones del grupo", || canal_de_grupo(ctx));
    informe.probar("Canal de excepciones del hilo", || canal_de_hilo(ctx));
    informe.probar("Canal del depurador (primera y segunda oportunidad)", || depurador(ctx));
}

fn esperar(canal: &Canal) -> Result<EventoExcepcion, Falla> {
    canal.esperar_excepcion(plazo_ms(3000)).en("CanalLeer(excepción)")
}

/// Cambia el `rip` del hilo detenido y marca la excepción resuelta.
fn continuar_en(evento: EventoExcepcion, rip: u64) -> Result<(), Falla> {
    let mut registros = evento.hilo.leer_registros().en("HiloLeerEstado")?;
    registros.rip = rip;
    evento.hilo.escribir_registros(&registros).en("HiloEscribirEstado")?;
    evento.excepcion.resolver().en("ObjetoEscribirPropiedad(RESUELTA)")?;
    drop(evento);
    Ok(())
}

fn proceso_resuelve(ctx: &Ctx) -> R {
    let programa = programas::excepciones();
    let hijo = Hijo::crear(ctx.grupo()?, "excepciones", 0, &programa.codigo)?;
    let canal = hijo.proceso.canal_excepciones(false).en("ProcesoCanalExcepciones")?;
    hijo.iniciar()?;
    let inicio = Instante::ahora();
    let primera = esperar(&canal)?;
    let latencia = inicio.transcurrido();
    let m = primera.mensaje;
    exigir(m.vector == 0, || format!("el primer vector es {} y debía ser 0 (#DE)", m.vector))?;
    exigir(m.registros.rip == BASE_CODIGO + 4, || {
        format!("la división falló en {:#x} y debía fallar en {:#x}", m.registros.rip, BASE_CODIGO + 4)
    })?;
    let id_hilo = hijo.hilo.id().en("propiedad ID")?;
    exigir(m.id_hilo == id_hilo, || {
        format!("la excepción dice hilo {} y el hilo del hijo es {}", m.id_hilo, id_hilo)
    })?;
    continuar_en(primera, BASE_CODIGO + programa.tras_division)?;
    let segunda = esperar(&canal)?;
    let m2 = segunda.mensaje;
    exigir(m2.vector == 14, || format!("el segundo vector es {} y debía ser 14 (#PF)", m2.vector))?;
    exigir(m2.direccion == 0, || format!("el fallo de página fue en {:#x} y debía ser en 0", m2.direccion))?;
    exigir(m2.registros.rip == BASE_CODIGO + programa.tras_division, || {
        format!("el acceso nulo falló en {:#x}", m2.registros.rip)
    })?;
    let error = m2.codigo_error;
    continuar_en(segunda, BASE_CODIGO + programa.tras_acceso)?;
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || format!("el hijo salió con {} y debía salir con 0", codigo))?;
    Ok(dice(
        "un hijo divide entre cero y lee la dirección 0; el padre salta cada instrucción",
        format!(
            "#DE (vector 0, rip {:#x}) en {} y #PF (vector 14, dirección 0, error {:#x}); el hijo siguió y salió con 0",
            m.registros.rip, latencia, error
        ),
    ))
}

fn terminar_en_canal(ctx: &Ctx) -> R {
    let hijo = Hijo::crear(ctx.grupo()?, "terminado", 0, &programas::acceso_nulo())?;
    let canal = hijo.proceso.canal_excepciones(false).en("ProcesoCanalExcepciones")?;
    hijo.iniciar()?;
    let evento = esperar(&canal)?;
    let vector = evento.mensaje.vector;
    let direccion = evento.mensaje.direccion;
    exigir(vector == 14 && direccion == 0, || {
        format!("la excepción es el vector {} en {:#x}", vector, direccion)
    })?;
    hijo.proceso.terminar(33).en("ProcesoTerminar")?;
    drop(evento);
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 33, || format!("el hijo terminado con 33 salió con {}", codigo))?;
    Ok(dice(
        "un hijo lee la dirección 0; el padre ve la excepción y lo termina con 33",
        format!("vector {} en la dirección {:#x}, salida 33", vector, direccion),
    ))
}

fn canal_de_grupo(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    let canal = grupo.canal_excepciones().en("GrupoCanalExcepciones")?;
    let programa = programas::excepciones();
    let hijo = Hijo::crear(&grupo, "excepcion-grupo", 0, &programa.codigo)?;
    hijo.iniciar()?;
    let evento = esperar(&canal)?;
    let vector = evento.mensaje.vector;
    exigir(vector == 0, || format!("el canal del grupo recibió el vector {}", vector))?;
    continuar_en(evento, BASE_CODIGO + programa.tras_division)?;
    let segunda = esperar(&canal)?;
    exigir(segunda.mensaje.vector == 14, || {
        format!("la segunda excepción del grupo es el vector {}", segunda.mensaje.vector)
    })?;
    continuar_en(segunda, BASE_CODIGO + programa.tras_acceso)?;
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || format!("el hijo salió con {}", codigo))?;
    Ok(dice(
        "las excepciones de un hijo llegan al canal de su grupo",
        "#DE y #PF recibidas por el grupo, resueltas, y el hijo salió con 0",
    ))
}

fn canal_de_hilo(ctx: &Ctx) -> R {
    let programa = programas::excepciones();
    let hijo = Hijo::crear(ctx.grupo()?, "excepcion-hilo", 0, &programa.codigo)?;
    let canal_hilo = hijo.hilo.canal_excepciones().en("HiloCanalExcepciones")?;
    let canal_proceso = hijo.proceso.canal_excepciones(false).en("ProcesoCanalExcepciones")?;
    hijo.iniciar()?;
    let evento = esperar(&canal_hilo)?;
    exigir(evento.mensaje.vector == 0, || {
        format!("el canal del hilo recibió el vector {}", evento.mensaje.vector)
    })?;
    continuar_en(evento, BASE_CODIGO + programa.tras_division)?;
    let segunda = esperar(&canal_hilo)?;
    exigir(segunda.mensaje.vector == 14, || {
        format!("la segunda excepción es el vector {}", segunda.mensaje.vector)
    })?;
    continuar_en(segunda, BASE_CODIGO + programa.tras_acceso)?;
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || format!("el hijo salió con {}", codigo))?;
    let sobra = canal_proceso.leer();
    exigir(sobra.as_ref().err() == Some(&Error::DebeEsperar), || {
        "el canal del proceso recibió excepciones que el hilo ya había resuelto".into()
    })?;
    Ok(dice(
        "el hilo tiene su propio canal de excepciones, antes que el del proceso",
        "el canal del hilo recibió y resolvió las dos; el del proceso no vio nada",
    ))
}

fn depurador(ctx: &Ctx) -> R {
    let programa = programas::excepciones();
    let hijo = Hijo::crear(ctx.grupo()?, "depurado", 0, &programa.codigo)?;
    let canal_depurador = hijo.proceso.canal_excepciones(true).en("ProcesoCanalExcepciones(depurador)")?;
    let canal_proceso = hijo.proceso.canal_excepciones(false).en("ProcesoCanalExcepciones")?;
    hijo.iniciar()?;
    let primera = esperar(&canal_depurador)?;
    let oportunidad = primera.excepcion.oportunidad().en("propiedad OPORTUNIDAD")?;
    exigir(oportunidad == 1, || format!("el depurador vio la oportunidad {} y debía ser la 1", oportunidad))?;
    // El depurador no la resuelve: pasa al canal del proceso (declaración
    // avisos: depurador → hilo → proceso → grupos → depurador otra vez).
    drop(primera);
    let del_proceso = esperar(&canal_proceso)?;
    exigir(del_proceso.mensaje.vector == 0, || {
        format!("la excepción pasada al proceso es el vector {}", del_proceso.mensaje.vector)
    })?;
    let oportunidad_proceso = del_proceso.excepcion.oportunidad().en("propiedad OPORTUNIDAD")?;
    // El proceso tampoco la resuelve: vuelve al depurador como segunda oportunidad.
    drop(del_proceso);
    let segunda = esperar(&canal_depurador)?;
    let oportunidad2 = segunda.excepcion.oportunidad().en("propiedad OPORTUNIDAD")?;
    exigir(oportunidad2 == 2, || {
        format!(
            "el depurador vio otra vez la oportunidad {} y debía ser la 2 (el proceso la vio con {})",
            oportunidad2, oportunidad_proceso
        )
    })?;
    exigir(segunda.mensaje.vector == 0, || {
        format!("la segunda oportunidad del depurador es el vector {}", segunda.mensaje.vector)
    })?;
    continuar_en(segunda, BASE_CODIGO + programa.tras_division)?;
    // La siguiente excepción también pasa primero por el depurador, que ahora la resuelve.
    let tercera = esperar(&canal_depurador)?;
    exigir(tercera.mensaje.vector == 14, || {
        format!("la siguiente excepción es el vector {}", tercera.mensaje.vector)
    })?;
    continuar_en(tercera, BASE_CODIGO + programa.tras_acceso)?;
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || format!("el hijo salió con {}", codigo))?;
    Ok(dice(
        "el depurador ve la excepción primero (oportunidad 1), después el proceso, y si nadie la resuelve el depurador otra vez (oportunidad 2)",
        "el depurador y el proceso la dejaron pasar, el depurador la resolvió en la segunda oportunidad; la siguiente la resolvió en la primera",
    ))
}

/// Provoca en un hijo un fallo que nadie atiende (sin canal de excepciones en
/// su grupo): el núcleo debe mostrar su pantalla de fallo del programa y
/// terminarlo. Devuelve cómo terminó.
pub fn fallo_no_atendido(ctx: &Ctx) -> Result<alloc::string::String, Falla> {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    let hijo = Hijo::crear(&grupo, "sin-atender", 0, &programas::acceso_nulo())?;
    hijo.iniciar()?;
    let codigo = hijo.esperar_fin(5000)?;
    Ok(format!("el hijo sin nadie que atendiera su fallo terminó con el código {}", codigo))
}
