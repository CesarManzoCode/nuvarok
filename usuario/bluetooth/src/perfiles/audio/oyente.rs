//! Lo que manda un teléfono suena en la salida de la máquina, y en una llamada
//! el micrófono va hacia él. Son dos hilos aparte, los únicos que llaman al
//! servicio `sonido`: el hilo del servicio no puede esperarlo, porque `sonido`
//! a su vez le pide cosas (el módulo de la tarjeta).

use alloc::boxed::Box;
use alloc::format;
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

/// Cada cuánto se lee del micrófono.
const PASO_MICROFONO: Duracion = Duracion::desde_ms(10);

pub struct Oyente {
    canal: Canal,
    microfono: Canal,
    /// La frecuencia a la que se está grabando.
    grabando: Option<u32>,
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

/// `[frecuencia u32]` empieza a grabar; vacío, deja de hacerlo. De vuelta va el
/// PCM de 16 bits mono.
fn grabar(sonido: Canal, ordenes: Canal) -> i64 {
    let cliente = Cliente::nuevo(sonido);
    let frecuencia = |d: &[u8]| d.first_chunk::<4>().map(|b| u32::from_le_bytes(*b));
    loop {
        let Ok(m) = ordenes.esperar_mensaje(PLAZO_INFINITO) else { return 0 };
        let Some(f) = frecuencia(&m.datos) else { continue };
        let captura = match cliente.abrir_captura(PREDETERMINADA, FormatoPcm { frecuencia: f, bits: 16, canales: 1 }) {
            Ok(c) => c,
            Err(e) => {
                nv::eprintln!("bluetooth: no hay micrófono para el teléfono: {}", e);
                continue;
            }
        };
        loop {
            match ordenes.leer() {
                Ok(m) if frecuencia(&m.datos) != Some(f) => break,
                Ok(_) | Err(nv::Error::DebeEsperar) => {}
                Err(_) => return 0,
            }
            match captura.leer() {
                // Si el servicio va atrasado, se pierde.
                Ok(l) if !l.muestras.is_empty() => drop(ordenes.escribir(&l.muestras)),
                Ok(_) => {}
                Err(e) => {
                    nv::eprintln!("bluetooth: se cortó el micrófono: {}", e);
                    break;
                }
            }
            nv::hilo::dormir(PASO_MICROFONO);
        }
        let _ = captura.cerrar();
    }
}

fn hilo(nombre: &str, sonido: Canal, cuerpo: fn(Canal, Canal) -> i64) -> Result<Canal, String> {
    let (nuestro, suyo) = Canal::crear().map_err(|e| String::from(e.nombre()))?;
    let cierre = move || cuerpo(sonido, suyo);
    nv::hilo::crear(nombre, PILA, Box::new(cierre)).map(drop).map_err(|e| String::from(e.nombre()))?;
    Ok(nuestro)
}

impl Oyente {
    pub fn nuevo(sonido: Canal) -> Result<Oyente, String> {
        let cliente = Cliente::nuevo(sonido);
        let otro = cliente.conectar().map_err(|e| format!("{e}"))?.en_canal();
        Ok(Oyente {
            canal: hilo("bluetooth audio", cliente.en_canal(), correr)?,
            microfono: hilo("bluetooth microfono", otro, grabar)?,
            grabando: None,
        })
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

    /// Lo grabado desde la última vez, empezando a grabar si hace falta.
    pub fn grabado(&mut self, frecuencia: u32) -> Vec<i16> {
        if self.grabando != Some(frecuencia) {
            self.dejar_de_grabar();
            if self.microfono.escribir(&frecuencia.to_le_bytes()).is_ok() {
                self.grabando = Some(frecuencia);
            }
        }
        let mut v = Vec::new();
        while let Ok(m) = self.microfono.leer() {
            v.extend(m.datos.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
        }
        v
    }

    pub fn dejar_de_grabar(&mut self) {
        if self.grabando.take().is_some() {
            let _ = self.microfono.escribir(&[]);
        }
    }
}
