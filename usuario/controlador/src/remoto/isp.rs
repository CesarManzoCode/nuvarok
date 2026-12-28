//! La puerta al ISP4 de una gráfica AMD (`PuertaIsp`), por un canal entre el
//! servicio `video` y el de `camara`. El canal no es una conexión de video: por
//! él solo pasan los registros de la ventana del ISP, la memoria que pone quien
//! lo usa y su encendido. La memoria viaja por su manija, sin copiarse.

use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::{Adjunto, ManijaRecibida};
use nv::interfaz::TipoObjeto;
use nv::{Canal, Memoria};

use super::{Enlace, Escritor, Lector, PLAZO_CORTO_MS, PRIMERA_ORDEN, codigo_causa, orden_desconocida};
use crate::fallo::{Causa, Con, Fallo};
use crate::familias::camara::{PuertaIsp, REGISTROS_ISP};

const LEER: u32 = PRIMERA_ORDEN;
const ESCRIBIR: u32 = PRIMERA_ORDEN + 1;
const MAPEAR: u32 = PRIMERA_ORDEN + 2;
const DESMAPEAR: u32 = PRIMERA_ORDEN + 3;
const ENCENDER: u32 = PRIMERA_ORDEN + 4;
const APAGAR: u32 = PRIMERA_ORDEN + 5;

/// Cargar el firmware por el PSP y dar corriente puede tardar segundos.
const PLAZO_ENCENDER_MS: u32 = 12_000;
/// Registros en una lectura.
const MAX_VARIOS: usize = 8;
/// Lo que se deja poner en la GTT: por trozo, en total y en cuántos.
const MAX_MAPA: u64 = 128 << 20;
const MAX_TOTAL: u64 = 384 << 20;
const MAX_MAPAS: usize = 64;

// --- El lado de `camara` --------------------------------------------------------------------

#[derive(Clone)]
pub struct Cliente {
    enlace: Arc<Enlace>,
}

impl Cliente {
    /// No habla todavía: quien da el canal puede no estar listo.
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { enlace: Arc::new(Enlace::nuevo(canal)) }
    }
}

impl PuertaIsp for Cliente {
    fn leer(&self, registro: u32) -> Result<u32, Fallo> {
        let mut v = [0];
        self.leer_varios(&[registro], &mut v)?;
        Ok(v[0])
    }

    fn leer_varios(&self, registros: &[u32], valores: &mut [u32]) -> Result<(), Fallo> {
        for (registros, valores) in registros.chunks(MAX_VARIOS).zip(valores.chunks_mut(MAX_VARIOS)) {
            let mut p = Escritor::nuevo();
            p.u8(registros.len() as u8);
            for r in registros {
                p.u32(*r);
            }
            let respuesta = self.enlace.pedir(LEER, &p, PLAZO_CORTO_MS)?;
            let mut l = respuesta.lector();
            for v in valores {
                *v = l.u32()?;
            }
        }
        Ok(())
    }

    fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(registro).u32(valor);
        self.enlace.pedir(ESCRIBIR, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn mapear(&mut self, memoria: &Memoria, largo: usize) -> Result<u64, Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(largo as u64);
        let respuesta = self.enlace.pedir_con(MAPEAR, &p, &[Adjunto::igual(memoria)], PLAZO_ENCENDER_MS)?;
        respuesta.lector().u64()
    }

    fn desmapear(&mut self, direccion: u64) {
        let mut p = Escritor::nuevo();
        p.u64(direccion);
        // Si falla, el canal se cerrará y el otro lado lo suelta todo.
        let _ = self.enlace.pedir(DESMAPEAR, &p, PLAZO_CORTO_MS);
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.enlace.pedir(ENCENDER, &Escritor::nuevo(), PLAZO_ENCENDER_MS).map(drop)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.enlace.pedir(APAGAR, &Escritor::nuevo(), PLAZO_ENCENDER_MS).map(drop)
    }
}

// --- El lado de `video` ---------------------------------------------------------------------

/// Lo que un canal tiene puesto en el ISP. Cada petición se atiende con la
/// puerta de la gráfica que se tenga en ese momento.
#[derive(Default)]
pub struct Servidor {
    encendido: bool,
    /// Lo puesto en la GTT: dirección, largo y la memoria, que se conserva
    /// mientras el ISP pueda tocarla.
    mapas: Vec<(u64, u64, Memoria)>,
}

/// La respuesta de una petición que no se atendió.
pub fn rechazar(f: &Fallo) -> Vec<u8> {
    let (codigo, error) = codigo_causa(f.causa);
    let mut e = Escritor::nuevo();
    e.u32(codigo).u32(error as u32).texto(&f.texto);
    e.terminar()
}

fn registro(r: u32) -> Result<u32, Fallo> {
    if REGISTROS_ISP.contains(&r) && r.is_multiple_of(4) {
        Ok(r)
    } else {
        Err(Fallo::nuevo(Causa::Argumento, format!("el registro {r:#x} no es del ISP")))
    }
}

impl Servidor {
    /// Atiende una petición y devuelve los bytes de la respuesta.
    pub fn atender(&mut self, puerta: &mut dyn PuertaIsp, datos: &[u8], manijas: Vec<ManijaRecibida>) -> Vec<u8> {
        let mut respuesta = Escritor::nuevo();
        respuesta.u32(0).u32(0);
        match self.operar(puerta, datos, manijas, &mut respuesta) {
            Ok(()) => respuesta.terminar(),
            Err(f) => rechazar(&f),
        }
    }

    fn operar(
        &mut self,
        puerta: &mut dyn PuertaIsp,
        datos: &[u8],
        manijas: Vec<ManijaRecibida>,
        respuesta: &mut Escritor,
    ) -> Result<(), Fallo> {
        let mut p = Lector::nuevo(datos);
        let orden = p.u32()?;
        let apagado = || Fallo::nuevo(Causa::Suspendido, "el ISP está apagado");
        match orden {
            LEER => {
                let n = usize::from(p.u8()?);
                if !self.encendido {
                    return Err(apagado());
                }
                if n > MAX_VARIOS {
                    return Err(Fallo::protocolo(format!("{n} registros en una lectura")));
                }
                let mut registros = [0; MAX_VARIOS];
                let mut valores = [0; MAX_VARIOS];
                for r in &mut registros[..n] {
                    *r = registro(p.u32()?)?;
                }
                puerta.leer_varios(&registros[..n], &mut valores[..n])?;
                for v in &valores[..n] {
                    respuesta.u32(*v);
                }
            }
            ESCRIBIR => {
                let (r, v) = (registro(p.u32()?)?, p.u32()?);
                if !self.encendido {
                    return Err(apagado());
                }
                puerta.escribir(r, v)?;
            }
            MAPEAR => {
                let largo = p.u64()?;
                let total = self.mapas.iter().fold(largo, |t, m| t.saturating_add(m.1));
                if largo == 0 || largo > MAX_MAPA || total > MAX_TOTAL || self.mapas.len() >= MAX_MAPAS {
                    return Err(Fallo::nuevo(
                        Causa::Argumento,
                        format!("{largo} bytes en la GTT: sobra (ya van {} trozos)", self.mapas.len()),
                    ));
                }
                let manija = manijas.into_iter().find(|m| m.tipo == Some(TipoObjeto::Memoria));
                let manija = manija.ok_or_else(|| Fallo::protocolo("falta la memoria que poner en la GTT"))?;
                let memoria = Memoria::desde_manija(manija.manija);
                if memoria.tamano().con("MemoriaTamano")? < largo {
                    return Err(Fallo::protocolo("la memoria mide menos de lo que se dice"));
                }
                let direccion = puerta.mapear(&memoria, largo as usize)?;
                self.mapas.push((direccion, largo, memoria));
                respuesta.u64(direccion);
            }
            DESMAPEAR => {
                // Solo lo que este canal puso.
                let direccion = p.u64()?;
                if let Some(i) = self.mapas.iter().position(|m| m.0 == direccion) {
                    puerta.desmapear(direccion);
                    self.mapas.swap_remove(i);
                }
            }
            ENCENDER => {
                if !self.encendido {
                    puerta.encender()?;
                    self.encendido = true;
                }
            }
            APAGAR => {
                if self.encendido {
                    self.encendido = false;
                    puerta.apagar()?;
                }
            }
            otra => return Err(orden_desconocida(otra)),
        }
        Ok(())
    }

    /// El canal se cerró o la gráfica va a dormir: se apaga el ISP y después se
    /// suelta su memoria.
    pub fn cerrar(&mut self, puerta: &mut dyn PuertaIsp) -> Option<Fallo> {
        let mut fallo = None;
        if self.encendido {
            self.encendido = false;
            fallo = puerta.apagar().err();
        }
        // Si no se pudo apagar, el ISP puede seguir escribiendo: su memoria se
        // queda puesta.
        if fallo.is_none() {
            for (direccion, _, _) in self.mapas.drain(..) {
                puerta.desmapear(direccion);
            }
        }
        fallo
    }
}
