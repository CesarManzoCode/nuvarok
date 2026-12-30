//! Lo que falta cuando el instalador ya preparó el disco y los servicios
//! volvieron a levantarse sobre él: el super sudo, la persona y la llave de la
//! cuenta del dueño, que se escribe al final porque es lo que dice que la
//! instalación terminó.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use comun::archivos::{Cambios, ErrorArchivos, Permisos, TipoNodo};
use entorno::ancla::proteccion;
use entorno::configuracion;
use entorno::llamar::Fallo;
use entorno::sistema::Basico;
use nv::Error;
use usuarios::errores::ErrorUsuarios;
use usuarios::modelo::{NuevoUsuario, Sujeto};
use usuarios::protocolo::derechos;

use crate::levantar::{self, CLAVE_DUENO, DUENO, Maquina};

const GRUPO_CONFIGURACION: &str = "configuracion";

fn fallo(texto: String) -> Fallo {
    Fallo::nuevo(Error::ArgumentoInvalido, texto)
}

/// Que ya esté hecho no es un fallo: la instalación se puede repetir.
fn si_falta<T>(que: &str, r: Result<T, usuarios::ErrorServicio>) -> Result<(), Fallo> {
    match r {
        Ok(_) => Ok(()),
        Err(e) if e.es(ErrorUsuarios::YaExiste) => Ok(()),
        Err(e) => Err(fallo(format!("{}: {}", que, e))),
    }
}

/// Devuelve la sesión ya abierta de la persona.
pub fn instalar(
    m: &Maquina,
    archivos: &archivos::Cliente,
    datos: &Basico,
) -> Result<(usuarios::Cliente, usuarios::cliente::Entrada), Fallo> {
    let primera = m.usuarios.as_ref().ok_or_else(|| fallo(String::from("usuarios no corre")))?;
    let (dueno, _) = levantar::sesion_dueno(primera, archivos).map_err(fallo)?;

    let ancla = m.ancla.as_ref().ok_or_else(|| fallo(String::from("ancla no corre: no hay dónde definir el super sudo")))?;
    let llave = ancla.conectar()?;
    let testigo = dueno.testigo().map_err(|e| fallo(format!("usuarios no dio el testigo: {}", e)))?;
    llave.identificar(testigo.canal())?;
    if llave.estado()?.definido {
        llave.levantar(proteccion::TODAS, 1, &datos.super_sudo)?;
        llave.bajar()?;
    } else {
        llave.definir(&datos.super_sudo)?;
    }

    let nombre = datos.persona.as_str();
    let nuevo = NuevoUsuario {
        nombre: String::from(nombre),
        uid: None,
        gid: None,
        inicio: format!("/personas/{}", nombre),
        entrada: String::new(),
        completo: String::new(),
        bloqueado: false,
        cuenta_vence: 0,
        vigencia_dias: 0,
    };
    match dueno.alta_usuario(&nuevo, true) {
        Ok((_, aviso)) if !aviso.is_empty() => nv::println!("sistema: {}", aviso),
        r => si_falta("dar de alta a la persona", r)?,
    }
    // Si el directorio no quedó (la persona ya existía), se crea.
    if let Err(e) = archivos.crear_directorio(&nuevo.inicio, 0o700)
        && e.archivos() != Some(ErrorArchivos::YaExiste)
    {
        return Err(fallo(format!("crear {}: {}", nuevo.inicio, e)));
    }
    dueno.fijar_contrasena(nombre, &datos.contrasena).map_err(|e| fallo(format!("poner la contraseña: {}", e)))?;
    si_falta("crear el grupo configuracion", dueno.alta_grupo(GRUPO_CONFIGURACION, None))?;
    si_falta("meter a la persona en el grupo configuracion", dueno.agregar_miembro(GRUPO_CONFIGURACION, nombre))?;
    // El instalador escribió los archivos antes de que el grupo existiera.
    let gid = dueno.info_grupo(GRUPO_CONFIGURACION).map_err(|e| fallo(format!("mirar el grupo {}: {}", GRUPO_CONFIGURACION, e)))?.gid;
    let dar = |ruta: &str, permisos: u16| {
        let cambios = Cambios { grupo: Some(gid), permisos: Some(Permisos(permisos)), ..Cambios::NINGUNO };
        archivos.cambiar(ruta, &cambios, false).map_err(|e| fallo(format!("dar {} al grupo {}: {}", ruta, GRUPO_CONFIGURACION, e)))
    };
    let carpeta = configuracion::CARPETA;
    dar(carpeta, 0o775)?;
    for e in archivos.directorio(carpeta).map_err(|e| fallo(format!("mirar {}: {}", carpeta, e)))? {
        if e.tipo == TipoNodo::Archivo {
            dar(&format!("{}/{}", carpeta, e.nombre_texto()), 0o664)?;
        }
    }
    let sujeto = Sujeto::Usuario(String::from(nombre));
    for derecho in [derechos::APAGAR, derechos::MONTAR] {
        si_falta(derecho, dueno.dar_derecho(&sujeto, derecho))?;
    }

    // Se prueba a entrar antes de cerrar la instalación.
    let de_la_persona = primera.abrir_conexion().map_err(|e| fallo(format!("{}", e)))?.con_origen("consola");
    let entrada = de_la_persona.entrar(nombre, &datos.contrasena).map_err(|e| fallo(format!("entrar como {}: {}", nombre, e)))?;

    let mut azar = [0u8; 32];
    nv::llamada::azar_obtener(&mut azar).map_err(|e| fallo(format!("AzarObtener: {}", e.nombre())))?;
    let clave: String = azar.iter().map(|b| format!("{:02x}", b)).collect();
    let nueva = format!("{}.nueva", CLAVE_DUENO);
    archivos.escribir_archivo(&nueva, clave.as_bytes(), 0o600).map_err(|e| fallo(format!("escribir {}: {}", nueva, e)))?;
    archivos.renombrar(&nueva, CLAVE_DUENO).map_err(|e| fallo(format!("poner {}: {}", CLAVE_DUENO, e)))?;
    dueno.fijar_contrasena(DUENO, clave.as_bytes()).map_err(|e| fallo(format!("cerrar la cuenta del dueño: {}", e)))?;
    archivos.vaciar_todo().map_err(|e| fallo(format!("llevar la instalación al disco: {}", e)))?;
    Ok((de_la_persona, entrada))
}
