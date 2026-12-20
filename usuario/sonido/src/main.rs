//! Servicio de sonido (modo usuario): manejador de controladores Intel HD
//! Audio.
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con dos canales en su
//! mensaje inicial (`papel::CANAL`): `aparatos`, una conexión con el
//! administrador de aparatos, y `sonido`, su primera conexión con un cliente.
//! Pide al administrador cada controlador de audio (clase 0x04, subclase
//! 0x03), mapea sus registros, lo reinicia, arma CORB y RIRB por DMA con la
//! IOMMU, usa MSI o INTx, recorre cada códec, arma las rutas de salida y de
//! entrada con detección de conexión, y reproduce PCM por flujos de salida.
//!
//! # Lo que decide este servicio
//! - No toca nada que no sea un controlador de audio que el administrador le
//!   entregue.
//! - El volumen de cada salida arranca a la mitad del recorrido hasta 0 dB y
//!   nunca pasa de 0 dB.
//! - El audio por HDMI/DP depende del manejador de video, que está pausado
//!   (D-050): si no puede sonar, el servicio lo dice completo.
//!
//! No escribe en la consola salvo para mostrar un fallo (D-035).

#![no_std]
#![no_main]

extern crate alloc;

mod codec;
mod controlador;
mod fallo;
mod flujo;
mod hdmi;
mod informe;
mod memoria_dma;
mod peticiones;
mod registros;
mod ruta;
mod servicio;

use administrador::Cliente as ClienteAparatos;
use biblioteca as nv;
use nv::interfaz::{PLAZO_INFINITO, TipoObjeto, paquete, papel};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Inicio, eprintln};
use sonido::{NOMBRE_CANAL, NOMBRE_CANAL_APARATOS};

use servicio::Servicio;

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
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
        // Con flujos corriendo se mira su posición cada 10 ms; sin interrupción
        // en algún controlador, se sondea cada 100 ms.
        let plazo = if s.hay_flujos_corriendo() {
            Instante::ahora().mas(Duracion::desde_ms(10)).plazo()
        } else if s.hay_controlador_sin_interrupcion() {
            Instante::ahora().mas(Duracion::desde_ms(100)).plazo()
        } else {
            PLAZO_INFINITO
        };
        match s.puerto.esperar_varios(64, plazo) {
            Ok(paquetes) => {
                for p in paquetes {
                    match p.tipo {
                        paquete::INTERRUPCION if (1..16).contains(&p.clave) => s.atender_controlador(p.clave as usize - 1, true),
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
