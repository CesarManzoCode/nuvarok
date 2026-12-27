//! Un aparato de Xen entre procesos.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::canal::Adjunto;
use biblioteca::interfaz::TipoObjeto;
use biblioteca::{Canal, Memoria};

use super::{
    Enlace, Escritor, Lector, Llegada, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Prestado, Salida, Servidor,
    orden_desconocida,
};
use crate::avisos::Avisos;
use crate::buses::xen::AparatoXen;
use crate::fallo::{Causa, Fallo};

const LEER: u32 = PRIMERA_ORDEN;
const ESCRIBIR: u32 = PRIMERA_ORDEN + 1;
const VIGILAR: u32 = PRIMERA_ORDEN + 2;
const CONCEDER: u32 = PRIMERA_ORDEN + 3;
const REVOCAR: u32 = PRIMERA_ORDEN + 4;
const ABRIR_PUERTO: u32 = PRIMERA_ORDEN + 5;
const NOTIFICAR: u32 = PRIMERA_ORDEN + 6;
const CERRAR_PUERTO: u32 = PRIMERA_ORDEN + 7;
const RETIRADO: u32 = PRIMERA_ORDEN + 8;
const PLAZO_LARGO_MS: u32 = 10_000;
/// Páginas y claves que caben en una petición.
const MAX_REFERENCIAS: usize = 1024;
const MAX_CLAVES: usize = 64;

/// El aparato, del lado de su controlador.
pub struct Cliente {
    enlace: Enlace,
    tipo: String,
    dorso: u16,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let mut l = r.lector();
        let (tipo, dorso) = (l.texto()?, l.u16()?);
        Ok(Cliente { enlace, tipo, dorso })
    }

    fn clave(&self, dorso: bool, clave: &str) -> Result<Option<String>, Fallo> {
        let mut p = Escritor::nuevo();
        p.logico(dorso).texto(clave);
        let r = self.enlace.pedir(LEER, &p, PLAZO_LARGO_MS)?;
        let mut l = r.lector();
        Ok(if l.logico()? { Some(l.texto()?) } else { None })
    }
}

impl AparatoXen for Cliente {
    fn tipo(&self) -> String {
        self.tipo.clone()
    }

    fn dorso(&self) -> u16 {
        self.dorso
    }

    fn leer(&self, clave: &str) -> Result<Option<String>, Fallo> {
        self.clave(false, clave)
    }

    fn leer_dorso(&self, clave: &str) -> Result<Option<String>, Fallo> {
        self.clave(true, clave)
    }

    fn escribir(&self, pares: &[(&str, &str)]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(pares.len() as u32);
        for (clave, valor) in pares {
            p.texto(clave).texto(valor);
        }
        self.enlace.pedir(ESCRIBIR, &p, PLAZO_LARGO_MS).map(drop)
    }

    fn vigilar(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.enlace.con_aviso(VIGILAR, &mut Escritor::nuevo(), avisos, aviso)
    }

    fn conceder(&mut self, memoria: &Memoria, largo: usize, solo_lectura: bool) -> Result<Vec<u32>, Fallo> {
        let mut p = Escritor::nuevo();
        p.u64(largo as u64).logico(solo_lectura);
        let r = self.enlace.pedir_con(CONCEDER, &p, &[Adjunto::igual(memoria)], PLAZO_LARGO_MS)?;
        let mut l = r.lector();
        leer_referencias(&mut l)
    }

    fn revocar(&mut self, referencias: &[u32]) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        poner_referencias(&mut p, referencias);
        self.enlace.pedir(REVOCAR, &p, PLAZO_LARGO_MS).map(drop)
    }

    fn abrir_puerto(&mut self, avisos: &Avisos, aviso: u32) -> Result<u32, Fallo> {
        self.enlace.pedir_con_aviso(ABRIR_PUERTO, &mut Escritor::nuevo(), avisos, aviso)?.lector().u32()
    }

    fn notificar(&self, puerto: u32) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(puerto);
        self.enlace.pedir(NOTIFICAR, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn cerrar_puerto(&mut self, puerto: u32) -> Result<(), Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(puerto);
        self.enlace.pedir(CERRAR_PUERTO, &p, PLAZO_LARGO_MS).map(drop)
    }

    fn retirado(&self) -> bool {
        let r = self.enlace.pedir(RETIRADO, &Escritor::nuevo(), PLAZO_CORTO_MS);
        r.and_then(|r| r.lector().logico()).unwrap_or(true)
    }
}

fn poner_referencias(p: &mut Escritor, referencias: &[u32]) {
    p.u32(referencias.len() as u32);
    for &r in referencias {
        p.u32(r);
    }
}

fn leer_referencias(l: &mut Lector<'_>) -> Result<Vec<u32>, Fallo> {
    let cuantas = l.u32()? as usize;
    if cuantas > MAX_REFERENCIAS {
        return Err(Fallo::nuevo(Causa::Argumento, "demasiadas concesiones de Xen de una vez"));
    }
    (0..cuantas).map(|_| l.u32()).collect()
}

/// Atiende al controlador de un aparato local.
pub struct Atendido {
    aparato: Prestado<Box<dyn AparatoXen>>,
    /// Lo que el cliente abrió y no cerró.
    puertos: Vec<u32>,
    concedidas: Vec<u32>,
}

impl Atendido {
    pub fn nuevo(aparato: Prestado<Box<dyn AparatoXen>>) -> Atendido {
        Atendido { aparato, puertos: Vec::new(), concedidas: Vec::new() }
    }
}

impl Drop for Atendido {
    fn drop(&mut self) {
        let mut a = self.aparato.tomar();
        for puerto in self.puertos.drain(..) {
            if let Err(f) = a.cerrar_puerto(puerto) {
                biblioteca::eprintln!("xen: no se cerró el puerto de un controlador que se fue: {}", f);
            }
        }
        if !self.concedidas.is_empty()
            && let Err(f) = a.revocar(&self.concedidas)
        {
            biblioteca::eprintln!("xen: el dorso todavía usa memoria de un controlador que se fue: {}", f);
        }
    }
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        let mut a = self.aparato.tomar();
        match orden {
            PRESENTAR => {
                e.texto(&a.tipo()).u16(a.dorso());
            }
            LEER => {
                let dorso = p.logico()?;
                let clave = p.texto()?;
                let valor = if dorso { a.leer_dorso(&clave)? } else { a.leer(&clave)? };
                e.logico(valor.is_some()).texto(&valor.unwrap_or_default());
            }
            ESCRIBIR => {
                let cuantos = p.u32()? as usize;
                if cuantos > MAX_CLAVES {
                    return Err(Fallo::nuevo(Causa::Argumento, "demasiadas claves de XenStore de una vez"));
                }
                let pares: Vec<(String, String)> = (0..cuantos).map(|_| Ok((p.texto()?, p.texto()?))).collect::<Result<_, Fallo>>()?;
                let pares: Vec<(&str, &str)> = pares.iter().map(|(c, v)| (c.as_str(), v.as_str())).collect();
                a.escribir(&pares)?;
            }
            VIGILAR => {
                let avisos = llega.aviso(p)?;
                a.vigilar(&avisos, 0)?;
            }
            CONCEDER => {
                let largo = usize::try_from(p.u64()?).map_err(|_| Fallo::protocolo("un largo imposible"))?;
                let solo_lectura = p.logico()?;
                let memoria = Memoria::desde_manija(llega.tomar(TipoObjeto::Memoria)?);
                let referencias = a.conceder(&memoria, largo, solo_lectura)?;
                self.concedidas.extend_from_slice(&referencias);
                poner_referencias(&mut e, &referencias);
            }
            REVOCAR => {
                let referencias = leer_referencias(p)?;
                a.revocar(&referencias)?;
                self.concedidas.retain(|r| !referencias.contains(r));
            }
            ABRIR_PUERTO => {
                let avisos = llega.aviso(p)?;
                let puerto = a.abrir_puerto(&avisos, 0)?;
                self.puertos.push(puerto);
                e.u32(puerto);
            }
            NOTIFICAR => a.notificar(p.u32()?)?,
            CERRAR_PUERTO => {
                let puerto = p.u32()?;
                a.cerrar_puerto(puerto)?;
                self.puertos.retain(|&x| x != puerto);
            }
            RETIRADO => {
                e.logico(a.retirado());
            }
            otra => return Err(orden_desconocida(otra)),
        }
        Ok(Salida { datos: e, manijas: Vec::new() })
    }
}
