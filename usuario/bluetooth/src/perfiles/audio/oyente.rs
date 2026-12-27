//! Lo que manda un teléfono suena en la salida de la máquina. Un hilo aparte es
//! el único que llama al servicio `sonido`: el hilo del servicio no puede
//! esperarlo, porque `sonido` a su vez le pide cosas (el módulo de la tarjeta).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Canal;
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::{Duracion, plazo_en};
use sonido::{Cliente, FormatoPcm, PREDETERMINADA};

const PILA: usize = 256 * 1024;
/// Sin audio durante esto, se cierra el flujo.
const OCIOSO: Duracion = Duracion::desde_s(2);
const ESPERA_ESCRITURA: Duracion = Duracion::desde_ms(500);

pub struct Oyente {
    canal: Canal,
}

fn leer(datos: &[u8]) -> Option<(FormatoPcm, &[u8])> {
    let (cabeza, pcm) = datos.split_first_chunk::<5>()?;
    let frecuencia = u32::from_le_bytes([cabeza[0], cabeza[1], cabeza[2], cabeza[3]]);
    Some((FormatoPcm { frecuencia, bits: 16, canales: cabeza[4].into() }, pcm))
}

fn correr(sonido: Canal, entrada: Canal) -> i64 {
    let cliente = Cliente::nuevo(sonido);
    let mut pendiente = None;
    loop {
        let mensaje = match pendiente.take() {
            Some(m) => m,
            None => match entrada.esperar_mensaje(PLAZO_INFINITO) {
                Ok(m) => m,
                Err(_) => return 0,
            },
        };
        let Some((formato, pcm)) = leer(&mensaje.datos) else { continue };
        let flujo = match cliente.abrir(PREDETERMINADA, formato) {
            Ok(f) => f,
            Err(e) => {
                nv::eprintln!("bluetooth: no se puede oír lo que manda el teléfono: {}", e);
                // Sin salida de audio: se espera antes de volver a probar.
                nv::hilo::dormir(OCIOSO);
                while entrada.leer().is_ok() {}
                continue;
            }
        };
        let mut bien = flujo.escribir_todo(pcm, ESPERA_ESCRITURA).is_ok();
        while bien {
            match entrada.esperar_mensaje(plazo_en(OCIOSO)) {
                Ok(m) => match leer(&m.datos) {
                    Some((f, pcm)) if f == formato => bien = flujo.escribir_todo(pcm, ESPERA_ESCRITURA).is_ok(),
                    _ => {
                        pendiente = Some(m);
                        break;
                    }
                },
                Err(nv::Error::PlazoVencido) => break,
                Err(_) => return 0,
            }
        }
        let _ = flujo.cerrar();
    }
}

impl Oyente {
    pub fn nuevo(sonido: Canal) -> Result<Oyente, String> {
        let (nuestro, suyo) = Canal::crear().map_err(|e| String::from(e.nombre()))?;
        let cuerpo = move || correr(sonido, suyo);
        nv::hilo::crear("bluetooth audio", PILA, Box::new(cuerpo)).map(drop).map_err(|e| String::from(e.nombre()))?;
        Ok(Oyente { canal: nuestro })
    }

    /// Sin esperar: si el hilo va atrasado, se pierde.
    pub fn sonar(&self, frecuencia: u32, canales: u8, pcm: &[i16]) {
        let mut v = Vec::with_capacity(5 + pcm.len() * 2);
        v.extend_from_slice(&frecuencia.to_le_bytes());
        v.push(canales);
        for m in pcm {
            v.extend_from_slice(&m.to_le_bytes());
        }
        let _ = self.canal.escribir(&v);
    }
}
