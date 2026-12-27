//! Los manejadores que solo se lanzan si hay un aparato para ellos
//! (`Cuando::ConAparato`): los que hacen falta al encender y los que hagan falta
//! después, cuando aparezca su aparato.
//!
//! Un manejador que ya corre se entera de los aparatos nuevos por su cuenta: se
//! suscribe al administrador.
//!
//! Los `Cuando::ConAparatoOPedido` se lanzan además cuando un cliente les habla
//! (`a_pedido`).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Cliente, Suscripcion};
use anfitrion::{Cuando, MANEJADORES};
use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{PLAZO_INFINITO, evento_aparato, senales};
use nv::sinc::Mutex;
use nv::{Canal, Error, eprintln, hilo};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla};
use crate::pruebas::administrador::Prueba as Administrador;
use crate::pruebas::manejadores::Manejadores;

const PILA: usize = 256 * 1024;

/// Empieza a lanzarlos en un hilo aparte. Devuelve el reparto, que hay que
/// conservar.
pub fn empezar(ctx: &Ctx, programas: &[ProgramaInicial], administrador: &Administrador, m: Manejadores) -> Arc<Mutex<Manejadores>> {
    let m = Arc::new(Mutex::new(m));
    if MANEJADORES.iter().any(|x| x.cuando != Cuando::Siempre)
        && let Err(f) = vigilar(ctx, programas, administrador, &m)
    {
        eprintln!("inicio: no se lanzarán los manejadores que solo corren con un aparato: {}", f);
    }
    m
}

/// Una copia de los archivos con que se lanzan.
fn sus_archivos(programas: &[ProgramaInicial]) -> Result<Vec<ProgramaInicial>, Falla> {
    let suyo = |nombre: &str| {
        nombre == anfitrion::ARCHIVO
            || MANEJADORES.iter().any(|m| m.cuando != Cuando::Siempre && (m.archivo == nombre || (m.archivos)(nombre)))
    };
    let mut copias = Vec::new();
    for p in programas.iter().filter(|p| suyo(&p.nombre)) {
        let memoria = nv::Memoria::desde_manija(p.memoria.manija().duplicar_igual().en("ManijaDuplicar")?);
        copias.push(ProgramaInicial { nombre: String::from(p.nombre.as_str()), indice: p.indice, memoria });
    }
    Ok(copias)
}

/// La conexión con un manejador que se lanza cuando alguien le habla: se espera en
/// un hilo aparte a que por ella llegue el primer pedido.
pub fn a_pedido(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: &Administrador,
    m: &Arc<Mutex<Manejadores>>,
    nombre: &'static str,
) -> Result<Canal, Falla> {
    let ctx = ctx.duplicar()?;
    let programas = sus_archivos(programas)?;
    let cliente = Cliente::nuevo(administrador.conexion_para_otro()?);
    let (nuestro, aviso) = m.tomar().a_pedido(nombre)?;
    let m = Arc::clone(m);
    let cuerpo = move || -> i64 {
        match aviso.esperar(senales::LEGIBLE | senales::PAR_CERRADO, PLAZO_INFINITO) {
            Ok(s) if s & senales::LEGIBLE != 0 => {
                if let Err(f) = m.tomar().lanzar_pedido(&ctx, &programas, &cliente, nombre) {
                    eprintln!("inicio: lanzar «{}», que un programa pidió: {}", nombre, f);
                }
            }
            // Nadie más tiene el otro extremo: no habrá pedidos.
            Ok(_) => {}
            Err(e) => eprintln!("inicio: no se puede esperar un pedido para «{}»: {} ({:?})", nombre, e.nombre(), e),
        }
        0
    };
    hilo::crear(nombre, PILA, Box::new(cuerpo)).map(drop).en("HiloCrear")?;
    Ok(nuestro)
}

fn vigilar(ctx: &Ctx, programas: &[ProgramaInicial], administrador: &Administrador, m: &Arc<Mutex<Manejadores>>) -> Result<(), Falla> {
    let ctx = ctx.duplicar()?;
    let programas = sus_archivos(programas)?;
    let cliente = Cliente::nuevo(administrador.conexion_para_otro()?);
    // Antes de la primera lista: lo que aparezca entretanto llega como aviso.
    let avisos = cliente.suscribir().en("administrador: SUSCRIBIR")?;
    let m = Arc::clone(m);
    let cuerpo = move || -> i64 {
        lanzar_y_esperar(&ctx, &programas, &cliente, &avisos, &m);
        0
    };
    // Al soltarlo queda desprendido.
    hilo::crear("aparatos nuevos", PILA, Box::new(cuerpo)).map(drop).en("HiloCrear")
}

fn lanzar_y_esperar(ctx: &Ctx, programas: &[ProgramaInicial], cliente: &Cliente, avisos: &Suscripcion, m: &Mutex<Manejadores>) {
    loop {
        match cliente.listar() {
            Ok((lista, _)) => {
                for f in m.tomar().lanzar_con_aparato(ctx, programas, cliente, &lista) {
                    eprintln!("inicio: {}", f);
                }
            }
            Err(e) => eprintln!("inicio: no se pudo pedir la lista de aparatos: {} ({:?})", e.nombre(), e),
        }
        loop {
            match avisos.esperar(PLAZO_INFINITO) {
                // Que uno se vaya o se entregue no pide lanzar nada.
                Ok(e) if matches!(e.evento, evento_aparato::RETIRADO | evento_aparato::ENTREGADO | evento_aparato::SOLTADO) => {}
                Ok(_) => break,
                Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("inicio: se perdieron los avisos de aparatos: {} ({:?}); los manejadores de los que aparezcan no se lanzarán", e.nombre(), e);
                    return;
                }
            }
        }
    }
}
