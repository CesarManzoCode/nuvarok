//! Los puertos MIDI de las tarjetas: los bytes del protocolo MIDI pasan tal
//! cual. Varias conexiones pueden abrir el mismo puerto; cada una recibe todo
//! lo que llegue, hasta `MAX_COLA` bytes sin leer.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nv::Error;
use sonido::{MAX_BYTES_ESCRITURA, MAX_BYTES_LECTURA, PuertoMidiInfo, poner_texto};

use biblioteca as nv;

use crate::fallo::Fallo;
use crate::servicio::Servicio;

/// Bytes recibidos sin leer que se guardan por conexión; lo más viejo se pierde.
const MAX_COLA: usize = 4096;

/// Un puerto de una tarjeta, con el número que ve un cliente.
pub struct PuertoSrv {
    pub id: u32,
    pub tarjeta: usize,
    pub puerto: u32,
    pub nombre: String,
    pub entrada: bool,
    pub salida: bool,
    pub ump: bool,
    pub retirado: bool,
}

/// Un puerto abierto por una conexión.
pub struct AbiertoMidi {
    pub id: u32,
    pub dueno: u64,
    /// `PuertoSrv::id`.
    pub puerto: u32,
    cola: VecDeque<u8>,
}

impl Servicio {
    pub fn tomar_puertos_midi(&mut self, ci: usize) {
        let Some(m) = self.tarjetas[ci].mando() else { return };
        for p in m.puertos_midi() {
            let id = self.puertos_midi.len() as u32;
            let nombre = format!("{}: {}", self.tarjetas[ci].nombre, p.nombre);
            self.puertos_midi.push(PuertoSrv { id, tarjeta: ci, puerto: p.id, nombre, entrada: p.entrada, salida: p.salida, ump: p.ump, retirado: false });
        }
    }

    pub fn retirar_midi(&mut self, ci: usize) {
        for p in self.puertos_midi.iter_mut().filter(|p| p.tarjeta == ci) {
            p.retirado = true;
        }
    }

    pub fn info_midi(&self) -> Vec<PuertoMidiInfo> {
        self.puertos_midi
            .iter()
            .filter(|p| !p.retirado)
            .map(|p| {
                let mut i = PuertoMidiInfo { id: p.id, entrada: u8::from(p.entrada), salida: u8::from(p.salida), ump: u8::from(p.ump), ..PuertoMidiInfo::default() };
                poner_texto(&mut i.nombre, &p.nombre);
                i
            })
            .collect()
    }

    fn puerto_midi(&self, id: u32) -> Result<(usize, u32), Fallo> {
        self.puertos_midi
            .get(id as usize)
            .filter(|p| !p.retirado)
            .map(|p| (p.tarjeta, p.puerto))
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay puerto MIDI {}", id)))
    }

    fn abierto_midi(&self, id: u32, dueno: u64) -> Result<usize, Fallo> {
        let i = self
            .abiertos_midi
            .iter()
            .position(|a| a.id == id)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay puerto MIDI abierto {}", id)))?;
        if self.abiertos_midi[i].dueno != dueno {
            return Err(Fallo::nuevo(Error::SinDerechos, format!("el puerto abierto {} es de otra conexión", id)));
        }
        Ok(i)
    }

    pub fn abrir_midi(&mut self, puerto: u32, dueno: u64) -> Result<u32, Fallo> {
        let (ci, p) = self.puerto_midi(puerto)?;
        if !self.abiertos_midi.iter().any(|a| a.puerto == puerto) {
            let m = self.tarjetas[ci]
                .mando_mut()
                .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "el controlador de ese puerto ya no está"))?;
            m.abrir_midi(p)?;
        }
        let id = self.siguiente_flujo;
        self.siguiente_flujo += 1;
        self.abiertos_midi.push(AbiertoMidi { id, dueno, puerto, cola: VecDeque::new() });
        Ok(id)
    }

    /// Devuelve cuántos bytes aceptó el aparato.
    pub fn escribir_midi(&mut self, id: u32, dueno: u64, datos: &[u8]) -> Result<usize, Fallo> {
        let i = self.abierto_midi(id, dueno)?;
        if datos.len() > MAX_BYTES_ESCRITURA {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("{} bytes MIDI en una petición; el máximo es {}", datos.len(), MAX_BYTES_ESCRITURA)));
        }
        let (ci, p) = self.puerto_midi(self.abiertos_midi[i].puerto)?;
        let m = self.tarjetas[ci]
            .mando_mut()
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "el controlador de ese puerto ya no está"))?;
        Ok(m.enviar_midi(p, datos)?)
    }

    pub fn leer_midi(&mut self, id: u32, dueno: u64, maximo: usize) -> Result<Vec<u8>, Fallo> {
        let i = self.abierto_midi(id, dueno)?;
        let cola = &mut self.abiertos_midi[i].cola;
        let n = cola.len().min(maximo).min(MAX_BYTES_LECTURA);
        Ok(cola.drain(..n).collect())
    }

    /// Cierra el puerto abierto `id`, si lo es.
    pub fn cerrar_midi(&mut self, id: u32, dueno: u64) -> Result<(), Fallo> {
        let i = self.abierto_midi(id, dueno)?;
        let a = self.abiertos_midi.remove(i);
        self.soltar_midi(a.puerto);
        Ok(())
    }

    pub fn cerrar_midi_de(&mut self, dueno: u64) {
        let suyos: Vec<u32> = self.abiertos_midi.iter().filter(|a| a.dueno == dueno).map(|a| a.puerto).collect();
        self.abiertos_midi.retain(|a| a.dueno != dueno);
        for p in suyos {
            self.soltar_midi(p);
        }
    }

    /// El puerto se cierra en la tarjeta cuando nadie lo tiene abierto.
    fn soltar_midi(&mut self, puerto: u32) {
        if self.en_reposo || self.abiertos_midi.iter().any(|a| a.puerto == puerto) {
            return;
        }
        if let Ok((ci, p)) = self.puerto_midi(puerto)
            && let Some(m) = self.tarjetas[ci].mando_mut()
        {
            m.cerrar_midi(p);
        }
    }

    /// La tarjeta `ci` avisó que llegó algo a su puerto `puerto`.
    pub fn recibir_midi(&mut self, ci: usize, puerto: u32) {
        let Some(id) = self.puertos_midi.iter().find(|p| !p.retirado && p.tarjeta == ci && p.puerto == puerto).map(|p| p.id) else {
            return;
        };
        let Some(m) = self.tarjetas[ci].mando_mut() else { return };
        let mut bytes = Vec::new();
        if let Err(f) = m.recibir_midi(puerto, &mut bytes) {
            let texto = format!("{}: MIDI: {}", self.tarjetas[ci].nombre, f);
            self.anotar_fallo(texto);
            return;
        }
        for a in self.abiertos_midi.iter_mut().filter(|a| a.puerto == id) {
            a.cola.extend(&bytes);
            let sobran = a.cola.len().saturating_sub(MAX_COLA);
            a.cola.drain(..sobran);
        }
    }
}
