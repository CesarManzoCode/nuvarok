//! La prueba de `inicio`: levanta los servicios en memoria, abre una sesión
//! del dueño y dice cómo quedó. No toca la consola, la configuración de la
//! máquina ni ningún disco.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::Escritor;
use nv::Canal;
use nv::interfaz::senales;
use nv::tiempo::{Duracion, plazo_en};

use crate::base::{self, Base};
use crate::levantar::{self, Para};
use crate::sesion::{self, Pedido, Sesion};

/// El intérprete con `-c`: recibe la sesión entera, corre una asignación (no
/// escribe nada) y sale. `sistema` no le contesta: su canal va sin nadie.
fn correr_interprete(base: &Base, s: &Sesion) -> Result<String, String> {
    let argumentos = [String::from("-c"), String::from("x=1")];
    let pedido = Pedido { programa: "interprete.elf", argumentos: &argumentos, adjuntos: Vec::new(), ancla_de: None };
    let (proceso, _) = sesion::lanzar(base, s, pedido, base::muerto()?)?;
    proceso
        .esperar(senales::TERMINADO, plazo_en(Duracion::desde_s(15)))
        .map_err(|e| format!("el intérprete no terminó: {} ({:?})", e.nombre(), e))?;
    match proceso.codigo_salida() {
        Ok(0) => Ok(String::from("interprete -c terminó con código 0")),
        Ok(c) => Err(format!("interprete -c terminó con código {}", c)),
        Err(e) => Err(format!("sin código de salida: {}", e.nombre())),
    }
}

pub fn correr(base: &Base, archivos: &archivos::Cliente, canal: &Canal) -> i64 {
    let mut lineas = Vec::new();
    let mut mal = 0;
    let mut m = levantar::levantar(base, archivos, Para::Prueba);
    for a in core::mem::take(&mut m.avisos) {
        mal += 1;
        lineas.push(format!("FALLO {}", a));
    }
    let mut anotar = |que: &str, r: Result<String, String>| match r {
        Ok(t) => lineas.push(format!("bien  {}: {}", que, t)),
        Err(t) => {
            mal += 1;
            lineas.push(format!("FALLO {}: {}", que, t));
        }
    };
    if base.programa(entorno::distribuciones::NOMBRE_ARCHIVO).is_some() {
        // Se levanta cuando alguien lo pide, no con los demás.
        let catalogo = levantar::lanzar_distribuciones(base, &m, archivos).and_then(|lanzado| {
            let (primera, _) = m.distribuciones.insert(lanzado);
            let d = entorno::distribuciones::Distribuciones::nuevo(base::conectar_sin_esperar(primera)?);
            d.catalogo().map(|v| format!("{} distribuciones en el catálogo", v.len())).map_err(|f| format!("{}", f))
        });
        anotar("distribuciones contesta", catalogo);
    }
    let dueno = match &m.usuarios {
        Some(u) => levantar::sesion_dueno(u, archivos),
        None => Err(String::from("usuarios no corre")),
    };
    match dueno {
        Ok((u, entrada)) => {
            let mut avisos = Vec::new();
            match Sesion::abrir(1, base, &m, u, &entrada.info, entrada.archivos, &mut avisos) {
                Ok(s) => {
                    anotar("sesión del dueño", if avisos.is_empty() { Ok(s.persona.clone()) } else { Err(avisos.join("; ")) });
                    if let Some(a) = &s.ancla {
                        anotar(
                            "ancla reconoce a la persona",
                            a.estado().map(|e| format!("«{}», super sudo definido: {}", e.persona, e.definido)).map_err(|f| format!("{}", f)),
                        );
                    }
                    if let Some(c) = &s.configuracion {
                        anotar("configuracion contesta", c.leer("sistema.nombre").map_err(|f| format!("{}", f)));
                    }
                    anotar("un programa de la sesión arranca y termina", correr_interprete(base, &s));
                    s.cerrar();
                }
                Err(t) => anotar("sesión del dueño", Err(t)),
            }
        }
        Err(t) => anotar("sesión del dueño", Err(t)),
    }
    // Nada se escribió en ningún disco: no hay que vaciar ninguno.
    m.ancla = None;
    for a in levantar::soltar(m, archivos) {
        mal += 1;
        lineas.push(format!("FALLO {}", a));
    }
    let mut e = Escritor::default();
    e.textos(&lineas);
    if let Err(x) = canal.escribir(&e.0) {
        nv::println!("sistema: no se pudo dar el resultado de la prueba: {}", x.nombre());
        return 1;
    }
    mal
}
