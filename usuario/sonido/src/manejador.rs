//! El servicio de sonido como función de biblioteca.
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.

use administrador::Cliente as ClienteAparatos;
use biblioteca as nv;
use nv::interfaz::{PLAZO_INFINITO, paquete};
use crate::servicio::CLAVE_ENERGIA;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, eprintln};

use crate::servicio::Servicio;

/// Corre el servicio de sonido en el hilo que lo llama: pide a `aparatos` (una
/// conexión con el administrador de aparatos) cada controlador de audio y
/// atiende a los clientes por `canal` (su primera conexión). No vuelve
/// mientras el servicio viva. Si no puede arrancar o el puerto falla, lo
/// escribe completo en pantalla y devuelve `-(Error)`.
pub fn servir(canal: Canal, aparatos: Canal) -> i64 {
    match Servicio::iniciar(ClienteAparatos::nuevo(aparatos), canal) {
        Ok(mut s) => atender(&mut s),
        Err((que, e)) => {
            eprintln!("sonido: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

/// El bucle del servicio. No vuelve salvo que el puerto falle.
fn atender(s: &mut Servicio) -> i64 {
    loop {
        // Con flujos corriendo se mezcla y se captura cada 5 ms; sin
        // interrupción en algún controlador, se sondea cada 100 ms.
        let plazo = if s.hay_flujos_corriendo() {
            Instante::ahora().mas(Duracion::desde_ms(5)).plazo()
        } else if s.hay_controlador_sin_interrupcion() {
            Instante::ahora().mas(Duracion::desde_ms(100)).plazo()
        } else {
            PLAZO_INFINITO
        };
        nv::canal::vaciar_buzones(&s.puerto, crate::servicio::CLAVE_SALIDA, s.suscriptores.iter_mut());
        match s.puerto.esperar_varios(64, plazo) {
            Ok(paquetes) => {
                for p in paquetes {
                    match p.tipo {
                        paquete::INTERRUPCION if (1..16).contains(&p.clave) => s.atender_controlador(p.clave as usize - 1, true),
                        paquete::SENAL if p.clave == CLAVE_ENERGIA => s.atender_energia(),
                        paquete::SENAL => s.atender_conexion(p.clave),
                        _ => {}
                    }
                }
            }
            Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(e) => {
                eprintln!("sonido: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                return -(e as i64);
            }
        }
        for i in 0..s.controladores.len() {
            if s.controladores[i].irq.is_none() {
                s.atender_controlador(i, false);
            }
        }
        s.servir_flujos();
    }
}
