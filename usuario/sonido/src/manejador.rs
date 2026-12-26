//! El servicio de sonido como función de biblioteca.
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.

use alloc::sync::Arc;

use administrador::Cliente as ClienteAparatos;
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::catalogo;
use nv::interfaz::{PLAZO_INFINITO, Paquete, paquete};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, eprintln};

use crate::servicio::{
    CLAVE_APARATOS, CLAVE_COMPONENTES, CLAVE_ENERGIA, CLAVE_LISTO, CLAVE_RETIRO, CLAVE_SALIDA, Servicio,
};

/// Cuánto se espera al arrancar a que terminen de cargar los controladores
/// antes de atender a los clientes.
const PLAZO_ARRANQUE_S: u64 = 60;

/// Corre el servicio de sonido en el hilo que lo llama: pide a `aparatos` (una
/// conexión con el administrador de aparatos) cada controlador de audio, carga
/// sus módulos de `catalogo` y atiende a los clientes por `canal` (su primera
/// conexión). No vuelve mientras el servicio viva. Si no puede arrancar o el
/// puerto falla, lo escribe completo en pantalla y devuelve `-(Error)`.
pub fn servir(canal: Canal, aparatos: Canal, catalogo: Option<Arc<catalogo::Cliente>>) -> i64 {
    match Servicio::iniciar(ClienteAparatos::nuevo(aparatos), catalogo, canal) {
        Ok(mut s) => atender(&mut s),
        Err((que, e)) => {
            eprintln!("sonido: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

/// Un paquete del puerto a quien le toca.
fn despachar(s: &mut Servicio, p: &Paquete) {
    let c = p.clave;
    if c >= CLAVE_COMPONENTES {
        let desde = c - CLAVE_COMPONENTES;
        let por = u64::from(POR_APARATO);
        s.atender_componente((desde / por) as u32, (desde % por) as u32, p);
    } else if c >= CLAVE_RETIRO {
        if p.tipo == paquete::SENAL {
            s.atender_retiro((c - CLAVE_RETIRO) as usize);
        }
    } else if c == CLAVE_LISTO {
        s.atender_listos();
    } else if c == CLAVE_APARATOS {
        s.atender_aparatos();
    } else if p.tipo == paquete::SENAL && c == CLAVE_ENERGIA {
        s.atender_energia();
    } else if p.tipo == paquete::SENAL && c < CLAVE_SALIDA {
        s.atender_conexion(c);
    }
}

/// Antes de atender a los clientes: hasta que no quede ninguna carga en curso
/// o pase el plazo (lo que falte se une cuando llegue).
pub(crate) fn esperar_cargas(s: &mut Servicio) {
    let fin = Instante::ahora().mas(Duracion::desde_s(PLAZO_ARRANQUE_S));
    while !s.cargas.is_empty() && !fin.vencido() {
        match s.puerto.esperar_varios(64, fin.plazo()) {
            Ok(paquetes) => {
                for p in paquetes {
                    despachar(s, &p);
                }
            }
            Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(e) => {
                s.anotar_fallo(alloc::format!("PuertoEsperar falló mientras cargaban los controladores: {} ({:?})", e.nombre(), e));
                return;
            }
        }
    }
    if !s.cargas.is_empty() {
        s.anotar_fallo(alloc::format!("{} controladores siguen cargando tras {} s; se unen cuando terminen", s.cargas.len(), PLAZO_ARRANQUE_S));
    }
}

/// El bucle del servicio. No vuelve salvo que el puerto falle.
fn atender(s: &mut Servicio) -> i64 {
    loop {
        // Con flujos corriendo se mezcla y se captura cada 5 ms; sin
        // interrupción en alguna tarjeta, se sondea cada 100 ms.
        let plazo = if s.hay_flujos_corriendo() {
            Instante::ahora().mas(Duracion::desde_ms(5)).plazo()
        } else if s.hay_que_sondear() {
            Instante::ahora().mas(Duracion::desde_ms(100)).plazo()
        } else {
            s.proxima_revision.map_or(PLAZO_INFINITO, |i| i.plazo())
        };
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SALIDA, s.suscriptores.iter_mut());
        match s.puerto.esperar_varios(64, plazo) {
            Ok(paquetes) => {
                for p in paquetes {
                    despachar(s, &p);
                }
            }
            Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(e) => {
                eprintln!("sonido: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                return -(e as i64);
            }
        }
        if s.proxima_revision.is_some_and(|i| i.vencido()) {
            s.revisar_aparatos();
        }
        s.sondear();
        s.servir_flujos();
    }
}
