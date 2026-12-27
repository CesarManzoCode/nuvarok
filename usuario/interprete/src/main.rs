//! El intérprete de órdenes de Nuvarok (`interprete.elf`). Sin argumentos
//! atiende la terminal (la de Linux, si es la personalidad elegida); con `-c <texto>` corre ese renglón y sale.
//! Declaración: `docs/declaraciones/interprete.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod archivos_ordenes;
mod ayuda;
mod orden_bluetooth;
mod consola;
mod editor;
mod entrada_ordenes;
mod equipo;
mod gestion;
mod impresora;
mod linux;
mod perifericos_ordenes;
mod shell;
mod modem_ordenes;
mod unidades_ordenes;
mod wifi_ordenes;
mod camara_ordenes;

use biblioteca as nv;
use entorno::Sesion;

use shell::Shell;

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    // La da `sistema` al lanzar el intérprete, para descargar perfiles eSIM.
    let red = entorno::sesion::tomar_canal(&mut inicio, entorno::sesion::RED).map(red::cliente::Cliente::nuevo);
    if let Err(t) = teclado::cargar(inicio.programas_con_indice()) {
        nv::eprintln!("{}", t);
    }
    let sesion = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return entorno::sesion::falta("interprete", cual),
    };
    let argumentos = sesion.argumentos.clone();
    let mut shell = Shell::nuevo(sesion);
    shell.red = red;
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
            // Con la personalidad de Linux y una distribución, la terminal es la
            // de Linux; esta se abre con «nuvarok», o si la otra no arranca.
            if shell.linux.is_some() && shell.terminal_de_linux() {
                return 0;
            }
            shell.consola.escribir("Nuvarok. «ayuda» dice las órdenes; «escritorio» entra al escritorio.\n");
            shell.conversar();
            0
        }
    }
}
