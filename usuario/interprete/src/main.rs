//! El intérprete de órdenes de Nuvarok (`interprete.elf`). Sin argumentos
//! atiende la terminal; con `-c <texto>` corre ese renglón y sale.
//! Declaración: `docs/declaraciones/interprete.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod archivos_ordenes;
mod ayuda;
mod consola;
mod editor;
mod equipo;
mod gestion;
mod linux;
mod shell;

use biblioteca as nv;
use entorno::Sesion;

use shell::Shell;

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    let sesion = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return entorno::sesion::falta("interprete", cual),
    };
    let argumentos = sesion.argumentos.clone();
    let mut shell = Shell::nuevo(sesion);
    match argumentos.iter().position(|a| a == "-c") {
        Some(i) => match argumentos.get(i + 1) {
            Some(texto) => i64::from(!shell.correr(texto)),
            None => {
                shell.aviso("interprete: tras -c va el texto con las órdenes");
                2
            }
        },
        None if shell.consola.terminal.is_none() => {
            nv::eprintln!("interprete: sin terminal solo corre con -c <texto>");
            2
        }
        None => {
            // El primer mensaje de la terminal es su tamaño.
            let _ = shell.consola.seguir();
            shell.consola.escribir("Nuvarok. «ayuda» dice las órdenes; «escritorio» entra al escritorio.\n");
            while !shell.salir {
                let (indicador, ancho) = shell.indicador();
                let Some(renglon) = shell.consola.renglon(&indicador, ancho, &|s| shell.completa(s)) else { break };
                shell.correr(&renglon);
            }
            0
        }
    }
}
