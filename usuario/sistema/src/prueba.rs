//! La prueba de `inicio`: levanta los servicios en memoria, abre una sesión
//! del dueño y dice cómo quedó. No toca la consola, la configuración de la
//! máquina ni ningún disco.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::Escritor;
use nv::Canal;

use crate::base::Base;
use crate::levantar;
use crate::sesion::Sesion;

pub fn correr(base: &Base, archivos: &archivos::Cliente, canal: &Canal) -> i64 {
    let mut lineas = Vec::new();
    let mut mal = 0;
    let mut m = levantar::levantar(base, archivos, false);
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
                    s.cerrar();
                }
                Err(t) => anotar("sesión del dueño", Err(t)),
            }
        }
        Err(t) => anotar("sesión del dueño", Err(t)),
    }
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
