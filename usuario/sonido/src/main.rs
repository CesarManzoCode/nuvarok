//! Servicio de sonido (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con tres canales en su
//! mensaje inicial (`papel::CANAL`): `aparatos`, una conexión con el
//! administrador de aparatos; `catalogo`, de donde salen los módulos de los
//! controladores, y `sonido`, su primera conexión con un cliente. Atiende desde
//! el principio; carga el módulo de cada controlador de audio y de cada códec,
//! arma sus salidas y entradas con detección de conexión, mezcla y reproduce
//! PCM y captura.
//!
//! # Lo que decide este servicio
//! - No toca nada que no sea un controlador de audio que el administrador le
//!   entregue: los de clase HD Audio y los que el catálogo tenga como `sonido`.
//! - El volumen de cada salida arranca a la mitad del recorrido hasta 0 dB y
//!   nunca pasa de 0 dB.
//! - El bloque de audio de la gráfica lo enciende el servicio de video (D-052);
//!   el de sonido ve la presencia por el aviso del pin o al pedir `REVISAR`, y
//!   si no puede sonar lo dice completo.
//! - La salida predeterminada son los audífonos al conectarlos; si no, el
//!   altavoz, la salida de línea, HDMI/DP y S/PDIF, en ese orden.
//!
//! Todo el servicio es `sonido::servir` (la biblioteca del crate); este
//! programa solo lee su mensaje inicial y lo llama. Si un grupo de aislamiento
//! lo comparte con otro manejador, lo corre el `anfitrion` en su lugar.
//!
//! No escribe en la consola salvo para mostrar un fallo (D-035).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::catalogo;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Recurso, eprintln};
use sonido::{NOMBRE_CANAL, NOMBRE_CANAL_APARATOS, RECURSOS, servir};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    // La suscripción a los eventos de energía (si el mensaje trae el recurso):
    // el servicio vuelve a tomar los controladores al reanudar.
    nv::energia::iniciar_desde(&mut inicio);
    let aparatos = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL_APARATOS)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("sonido: el mensaje inicial no trae el canal «{}» con el administrador de aparatos (papel::CANAL)", NOMBRE_CANAL_APARATOS);
            return -(Error::NoEncontrado as i64);
        }
    };
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("sonido: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    // Sin él no hay controladores, y el informe lo dice.
    let catalogo = match inicio.tomar_papel(papel::CANAL, Some(catalogo::NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Arc::new(catalogo::Cliente::nuevo(Canal::desde_manija(m.manija)))),
        _ => None,
    };
    let mut recursos = Vec::new();
    for (_, nombre) in RECURSOS {
        // Sin uno, los módulos que lo usan siguen sin lo que da.
        if let Some(m) = inicio.tomar_papel(papel::RECURSO, Some(nombre))
            && m.tipo == Some(TipoObjeto::Recurso)
        {
            recursos.push((m.nombre, Recurso::desde_manija(m.manija)));
        }
    }
    servir(canal, aparatos, catalogo, recursos, None)
}
