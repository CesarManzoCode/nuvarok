//! `sistema`: entra a Nuvarok cuando `inicio` termina. Levanta los servicios de
//! la sesión, atiende la consola de texto, lanza los programas, aplica la
//! configuración de la máquina y completa la instalación. El contrato con los
//! programas está en `entorno::sistema`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparatos;
mod aplicar;
mod base;
mod bloqueo;
mod concesiones;
mod estado;
mod instalar;
mod letras;
mod levantar;
mod monitores;
mod plataforma_teclas;
mod pantalla;
mod perro;
mod prueba;
mod sesion;
mod soltar;
mod teclas;

use alloc::vec::Vec;

use biblioteca as nv;
use entorno::servidor::Servidor;
use nv::interfaz::TipoRecurso;
use nv::{Inicio, Proceso, eprintln};

use crate::base::Base;

nv::programa!(principal);

/// El `archivos` de la sesión, con la raíz en memoria: la conexión que queda es
/// la del dueño de la máquina.
fn lanzar_archivos(base: &Base) -> Result<(archivos::Cliente, Proceso), alloc::string::String> {
    let (nuestro, suyo) = base::par()?;
    let mut entregas: Vec<_> = Vec::new();
    entregas.push(base::entrega(suyo, archivos::NOMBRE_CANAL));
    match base.entrega_recurso(TipoRecurso::Energia, nv::energia::NOMBRE_ENTREGA) {
        Ok(e) => entregas.push(e),
        Err(t) => eprintln!("sistema: archivos corre sin avisos de energía: {}", t),
    }
    match base.grupo.as_ref().map(|g| g.duplicar_igual()) {
        Some(Ok(manija)) => entregas.push(nv::lanzar::Entrega {
            manija,
            papel: nv::interfaz::papel::GRUPO_RAIZ,
            indice: 0,
            nombre: alloc::string::String::new(),
        }),
        _ => eprintln!("sistema: archivos corre sin el grupo raíz: no atenderá la presión de memoria"),
    }
    let grupo = base.grupo_hijo()?;
    let l = base.lanzar(&grupo, "archivos.elf", entregas)?;
    Ok((archivos::Cliente::nuevo(nuestro), l.proceso))
}

fn principal(mut inicio: Inicio) -> i64 {
    let base = Base::tomar(&mut inicio);
    if let Err(t) = teclado::cargar(&base.paquete) {
        eprintln!("sistema: {}", t);
    }
    let (archivos, _proceso) = match lanzar_archivos(&base) {
        Ok(x) => x,
        Err(t) => {
            eprintln!("sistema: sin el servicio de archivos no se puede entrar: {}", t);
            return 1;
        }
    };
    if let Some(canal) = &base.prueba {
        return prueba::correr(&base, &archivos, canal);
    }
    soltar::vigilar(&base, &archivos);
    let mut servidor = match Servidor::nuevo("sistema") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sistema: no se pudo crear el puerto: {} ({:?})", e.nombre(), e);
            return 1;
        }
    };
    // La primera conexión no la usa nadie: vive lo que viva este programa.
    let (primera, _nuestra) = match base::par() {
        Ok(x) => x,
        Err(t) => {
            eprintln!("sistema: {}", t);
            return 1;
        }
    };
    let mut estado = estado::Estado::nuevo(base, archivos);
    servidor.atender(primera, &mut estado)
}
