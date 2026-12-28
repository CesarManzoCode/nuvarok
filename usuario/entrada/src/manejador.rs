//! El bucle del servicio. `servir` lo usan su programa propio y el `anfitrion`.

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::catalogo;
use controlador::gestor::Clave;
use nv::interfaz::{Paquete, paquete};
use nv::{Canal, Error, eprintln};

use crate::servicio::{CLAVE_ENERGIA, CLAVE_LEIDO, CLAVE_SALIDA, CLAVE_USB, Servicio};

/// Corre el servicio en el hilo que lo llama: atiende a sus clientes por
/// `canal`, toma de `aparatos` (una conexión con el administrador) cada aparato
/// de entrada y carga su módulo de `catalogo`, y junta con ellos lo que `usb`
/// avise. No vuelve mientras el servicio viva.
pub fn servir(canal: Canal, aparatos: Canal, usb: Option<Canal>, catalogo: Option<Arc<catalogo::Cliente>>) -> i64 {
    match Servicio::iniciar(aparatos, usb, catalogo, canal) {
        Ok(mut s) => atender(&mut s),
        Err((que, e)) => {
            eprintln!("entrada: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

fn despachar(s: &mut Servicio, p: &Paquete) {
    match s.gestor.clave(p.clave) {
        Clave::Aviso { id, numero } => s.aviso(id, numero, p),
        Clave::Propia => {
            let cambios = s.gestor.atender(p.clave);
            s.aplicar(cambios);
        }
        Clave::Ajena => match p.clave {
            CLAVE_ENERGIA if p.tipo == paquete::SENAL => s.atender_energia(),
            CLAVE_USB => s.atender_usb(),
            CLAVE_LEIDO => s.atender_leido(),
            // Solo despierta: los buzones se vacían antes de dormir.
            CLAVE_SALIDA => {}
            clave => s.atender_conexion(clave),
        },
    }
}

fn atender(s: &mut Servicio) -> i64 {
    loop {
        let plazo = s.proximo_plazo();
        let buzones = s.basicos.iter_mut().chain(s.completos.iter_mut()).map(|x| &mut x.buzon);
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SALIDA, buzones);
        match s.puerto.esperar_varios(64, plazo.plazo()) {
            Ok(paquetes) => {
                for p in paquetes {
                    despachar(s, &p);
                }
            }
            Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(e) => {
                eprintln!("entrada: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                return -(e as i64);
            }
        }
        s.vencer();
    }
}
