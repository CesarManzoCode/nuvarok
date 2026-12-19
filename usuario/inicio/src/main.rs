//! Primer programa de usuario de Nuvarok: ejercita en la máquina real cada
//! mecanismo del núcleo y escribe en pantalla una línea por prueba (qué
//! mecanismo, qué hizo, lo medido y «bien» o el error exacto). Ninguna falla
//! detiene las pruebas. Al final muestra el resumen y se queda escribiendo una
//! línea por segundo con el tiempo encendido y la memoria libre.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::consola::color;
use nv::tiempo::{Duracion, Instante};
use nv::{Inicio, println};

mod apoyo;
mod ctx;
mod ensamblador;
mod hijos;
mod informe;
mod programas;
mod pruebas;

use ctx::Ctx;
use informe::Informe;

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    println!(
        "{}Nuvarok · inicio · prueba de todos los mecanismos del núcleo{}",
        color::CIAN_VIVO,
        color::REINICIAR
    );
    let mut informe = Informe::nuevo();
    // Lo que dice el mensaje inicial se comprueba antes de tomar las manijas.
    pruebas::arranque::ejecutar(&mut informe, &inicio);
    let ctx = Ctx::nuevo(inicio.tomar_grupo_raiz(), inicio.tomar_recurso_raiz());

    pruebas::manijas::ejecutar(&mut informe);
    pruebas::tiempo::ejecutar(&mut informe);
    pruebas::memoria::ejecutar(&mut informe, &ctx);
    pruebas::tareas::ejecutar(&mut informe, &ctx);
    pruebas::sincronizacion::ejecutar(&mut informe, &ctx);
    pruebas::comunicacion::ejecutar(&mut informe);
    pruebas::avisos::ejecutar(&mut informe);
    pruebas::excepciones::ejecutar(&mut informe, &ctx);
    pruebas::huesped::ejecutar(&mut informe, &ctx);
    pruebas::plataforma::ejecutar(&mut informe, &ctx);
    pruebas::mediciones::ejecutar(&mut informe, &ctx);
    pruebas::virtualizacion::ejecutar(&mut informe, &ctx);
    // Los aparatos van al final: un acceso a puertos mal permitido mata el proceso.
    pruebas::aparatos::ejecutar(&mut informe, &ctx);

    informe.resumen();

    println!();
    println!(
        "{}== fallo no atendido =={}",
        color::CIAN_VIVO,
        color::REINICIAR
    );
    println!(
        "un hijo lee la dirección 0 sin que nadie atienda su excepción: el núcleo debe mostrar su pantalla de fallo"
    );
    match pruebas::excepciones::fallo_no_atendido(&ctx) {
        Ok(texto) => println!("{}{}{}", color::AMARILLO_VIVO, texto, color::REINICIAR),
        Err(falla) => println!(
            "{}FALLO: fallo no atendido: {}{}",
            color::ROJO_VIVO,
            falla,
            color::REINICIAR
        ),
    }
    vigilar(&ctx)
}

/// Escribe una línea por segundo, con cadencia fija: tiempo encendido y
/// memoria libre. No vuelve.
fn vigilar(ctx: &Ctx) -> ! {
    println!();
    let mut proximo = Instante::ahora();
    loop {
        proximo = proximo.mas(Duracion::desde_s(1));
        let medicion = match ctx.raiz() {
            Ok(raiz) => raiz
                .mediciones_sistema()
                .map_err(|e| informe::Falla::con_error("MedicionesSistema", e)),
            Err(falla) => Err(falla),
        };
        match medicion {
            Ok(m) => println!(
                "encendido {} · memoria libre {} de {} · {} procesos · {} hilos",
                Duracion::desde_ns(m.tiempo_encendido_ns),
                apoyo::mib(m.memoria_libre),
                apoyo::mib(m.memoria_total),
                m.procesos,
                m.hilos
            ),
            Err(falla) => println!("{}vigilante: {}{}", color::ROJO_VIVO, falla, color::REINICIAR),
        }
        // Un aviso o un error al dormir solo adelantan la siguiente línea.
        let _ = nv::llamada::dormir(proximo.plazo());
    }
}
