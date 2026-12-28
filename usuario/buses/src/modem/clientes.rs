//! Las conexiones de los programas (`modem::mando`): sus peticiones se atienden
//! en el hilo de los módems.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{CONECTAR, borrar};
use modem::esim::ISD_R;
use modem::mando::{leer_apn, operacion, pin};
use modem::{Clase, ErrorModem};
use nv::canal::ManijaRecibida;
use nv::interfaz::{TipoObjeto, modo_espera, senales};
use nv::{Canal, Error, Puerto, eprintln};

use super::aparato::Aparato;
use super::guardado::Guardado;
use super::nucleo::{CLAVES_CLIENTE, Nucleo};
use super::ordenes;

/// Programas conectados a la vez como mucho.
const TOPE: usize = 64;

struct Conectado {
    clave: u64,
    canal: Canal,
    /// Sin lo que cambia el PIN o la eSIM.
    limitado: bool,
    marca: Option<u32>,
}

#[derive(Default)]
pub struct Clientes {
    lista: Vec<Conectado>,
    siguiente: u64,
}

type Fallo = (Error, String);

fn mal(e: Error) -> Fallo {
    (e, String::from("la petición no se entiende"))
}

fn de_modem(e: ErrorModem) -> Fallo {
    let clase = match e.clase {
        Clase::NoSoportado => Error::NoSoportado,
        Clase::Plazo => Error::PlazoVencido,
        Clase::Argumento | Clase::Formato => Error::FormatoInvalido,
        Clase::Ausente => Error::NoEncontrado,
        Clase::Rechazado | Clase::Pin => Error::SinDerechos,
    };
    (clase, e.texto)
}

/// Vuelve a esperar lo que mande; se deja de mirar mientras hay algo por
/// atender, para no girar en vacío durante una orden larga.
fn esperar(puerto: &Puerto, clave: u64, canal: &Canal) -> bool {
    match puerto.observar(canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("modem: no se pudo observar a un programa: {} ({:?})", e.nombre(), e);
            false
        }
    }
}

impl Clientes {
    pub fn agregar(&mut self, puerto: &Puerto, canal: Canal, limitado: bool, marca: Option<u32>) {
        if self.lista.len() >= TOPE {
            return eprintln!("modem: hay {} programas conectados; no se acepta otro", TOPE);
        }
        let clave = CLAVES_CLIENTE + self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1);
        if esperar(puerto, clave, &canal) {
            self.lista.push(Conectado { clave, canal, limitado, marca });
        }
    }

    /// Cierra las de esa marca.
    pub fn revocar(&mut self, puerto: &Puerto, marca: u32) {
        self.lista.retain(|c| {
            let va = c.marca == Some(marca);
            if va {
                let _ = puerto.cancelar_espera(c.clave);
            }
            !va
        });
    }

    /// Atiende una petición de la conexión de `clave`.
    pub fn atender(&mut self, clave: u64, aparatos: &mut [Aparato], nucleo: &Rc<RefCell<Nucleo>>, guardado: &Rc<RefCell<Guardado>>) {
        let Some(i) = self.lista.iter().position(|c| c.clave == clave) else { return };
        let (limitado, marca) = (self.lista[i].limitado, self.lista[i].marca);
        let peticion = self.lista[i].canal.leer_peticion();
        let mut p = match peticion {
            Ok(p) => p,
            Err(Error::DebeEsperar | Error::FormatoInvalido | Error::Interrumpido) => {
                esperar(&nucleo.borrow().puerto, clave, &self.lista[i].canal);
                return;
            }
            Err(_) => {
                self.lista.remove(i);
                return;
            }
        };
        let mut l = Lector(&p.datos);
        let op = l.u32();
        let mut nueva = None;
        // Solo se espera por lo que escriba esta petición.
        guardado.borrow().despues(|_| {});
        let resultado = match op {
            Ok(CONECTAR) => match p.manijas.pop() {
                Some(ManijaRecibida { manija, tipo: Some(TipoObjeto::Canal), .. }) => {
                    nueva = Some(Canal::desde_manija(manija));
                    Ok(Escritor::default())
                }
                _ => Err(mal(Error::TipoIncorrecto)),
            },
            Ok(op) => contestar(aparatos, nucleo, op, &mut l, limitado),
            Err(e) => Err(mal(e)),
        };
        // Pudo traer un PIN o la clave de un APN.
        borrar(&mut p.datos);
        let mut respuesta = Vec::new();
        match resultado {
            Ok(e) => {
                respuesta.extend_from_slice(&0i32.to_le_bytes());
                respuesta.extend_from_slice(&e.0);
            }
            Err((e, texto)) => {
                respuesta.extend_from_slice(&(-(e as i64) as i32).to_le_bytes());
                respuesta.extend_from_slice(texto.as_bytes());
            }
        }
        // Lo que mandó a guardar se contesta cuando está en su sitio. Si ya
        // cerró, la próxima lectura lo dice.
        let id = p.id;
        let guardado = guardado.borrow();
        let copia = if guardado.escribio() { self.lista[i].canal.duplicar_igual().ok().map(Canal::desde_manija) } else { None };
        match copia {
            Some(c) => guardado.despues(move |fallo| {
                let mut respuesta = respuesta;
                // Lo que no se guardó no se contesta como hecho.
                if let Some(t) = fallo
                    && respuesta.starts_with(&0i32.to_le_bytes())
                {
                    respuesta = (-(Error::Hardware as i64) as i32).to_le_bytes().to_vec();
                    respuesta.extend_from_slice(format!("no se guardó: {t}").as_bytes());
                }
                let _ = c.responder(id, &respuesta);
            }),
            None => {
                let _ = self.lista[i].canal.responder(id, &respuesta);
            }
        }
        if !esperar(&nucleo.borrow().puerto, clave, &self.lista[i].canal) {
            self.lista.remove(i);
        }
        if let Some(c) = nueva {
            self.agregar(&nucleo.borrow().puerto, c, limitado, marca);
        }
    }
}

fn cual<'a>(aparatos: &'a mut [Aparato], l: &mut Lector<'_>) -> Result<&'a mut Aparato, Fallo> {
    let nombre = l.texto().map_err(mal)?;
    aparatos.iter_mut().find(|a| a.nombre == nombre).ok_or_else(|| (Error::NoEncontrado, format!("«{}» ya no está", nombre)))
}

fn sesion(l: &mut Lector<'_>) -> Result<u8, Fallo> {
    u8::try_from(l.u32().map_err(mal)?).map_err(|_| mal(Error::FormatoInvalido))
}

fn sin_derecho() -> Fallo {
    (Error::SinDerechos, String::from("cambiar el PIN o la eSIM pide el super sudo: «super-sudo modem …» desde el intérprete"))
}

fn contestar(aparatos: &mut [Aparato], nucleo: &Rc<RefCell<Nucleo>>, op: u32, l: &mut Lector<'_>, limitado: bool) -> Result<Escritor, Fallo> {
    let mut e = Escritor::default();
    match op {
        operacion::ESIM_ABRIR | operacion::ESIM_APDU | operacion::ESIM_CERRAR if limitado => return Err(sin_derecho()),
        operacion::ESTADO => {
            e.u32(aparatos.len() as u32);
            for a in aparatos {
                a.info().escribir(&mut e);
            }
        }
        operacion::ORDEN => {
            let linea = l.texto().map_err(mal)?;
            if limitado && ordenes::pide_derecho(aparatos, &linea) {
                return Err(sin_derecho());
            }
            e.texto(&ordenes::ejecutar(aparatos, nucleo, &linea));
        }
        operacion::PIN => {
            let a = cual(aparatos, l)?;
            let que = l.u32().map_err(mal)?;
            let (uno, otro) = (l.texto().map_err(mal)?, l.texto().map_err(mal)?);
            let recordar = l.u32().map_err(mal)? != 0;
            // Ingresarlo es usar la SIM; lo demás la cambia.
            let r = if limitado && que != pin::INGRESAR { Err(sin_derecho()) } else { a.pin(que, &uno, &otro, recordar).map_err(de_modem) };
            for t in [uno, otro] {
                borrar(&mut t.into_bytes());
            }
            e.texto(&r?);
        }
        operacion::CONECTAR => {
            let a = cual(aparatos, l)?;
            let n = sesion(l)?;
            let mut apn = leer_apn(l).map_err(mal)?;
            // Vacío del todo: el que se guardó.
            if apn.nombre.is_empty()
                && apn.usuario.is_empty()
                && let Some(g) = a.apn_guardado(n)
            {
                apn = g;
            }
            e.texto(&a.querer(n, apn).map_err(de_modem)?);
        }
        operacion::DESCONECTAR => {
            let a = cual(aparatos, l)?;
            a.dejar(sesion(l)?);
        }
        operacion::SMS_LISTAR => {
            let lista = cual(aparatos, l)?.mensajes().map_err(de_modem)?;
            e.u32(lista.len() as u32);
            for (indices, m) in lista {
                e.u32(indices.len() as u32);
                for i in indices {
                    e.u32(i);
                }
                e.texto(&m.numero).texto(&m.fecha).texto(&m.texto);
            }
        }
        operacion::SMS_ENVIAR => {
            let a = cual(aparatos, l)?;
            let (numero, texto) = (l.texto().map_err(mal)?, l.texto().map_err(mal)?);
            e.texto(&a.sms_mandar(&numero, &texto).map_err(de_modem)?);
        }
        operacion::SMS_BORRAR => {
            let a = cual(aparatos, l)?;
            for _ in 0..l.u32().map_err(mal)?.min(256) {
                let i = l.u32().map_err(mal)?;
                a.protocolo().map_err(de_modem)?.sms_borrar(i).map_err(de_modem)?;
            }
        }
        operacion::ESIM_ABRIR => {
            let a = cual(aparatos, l)?;
            if let Some(c) = a.canal_esim.take() {
                let _ = a.protocolo().map_err(de_modem)?.canal_cerrar(c);
            }
            let c = a.protocolo().map_err(de_modem)?.canal_abrir(&ISD_R).map_err(de_modem)?;
            a.canal_esim = Some(c);
            e.u32(u32::from(c));
        }
        operacion::ESIM_APDU => {
            let a = cual(aparatos, l)?;
            let canal = sesion(l)?;
            let mut apdu = l.trozo().map_err(mal)?.to_vec();
            if a.canal_esim != Some(canal) {
                return Err((Error::SinDerechos, String::from("ese canal de la tarjeta no está abierto")));
            }
            // Solo lo que ES10 usa, y siempre por el canal de la eUICC.
            let base = if canal < 4 { 0x80 | canal } else { 0xc0 | ((canal - 4) & 0x0f) };
            match apdu.get_mut(..2) {
                Some([clase, 0xe2 | 0xc0]) => *clase = base,
                _ => return Err((Error::SinDerechos, String::from("esa orden a la tarjeta no se admite"))),
            }
            let r = a.protocolo().map_err(de_modem)?.apdu(canal, &apdu).map_err(de_modem)?;
            e.trozo(&r);
        }
        operacion::ESIM_CERRAR => {
            let a = cual(aparatos, l)?;
            let canal = sesion(l)?;
            if a.canal_esim == Some(canal) {
                a.canal_esim = None;
                a.protocolo().map_err(de_modem)?.canal_cerrar(canal).map_err(de_modem)?;
            }
        }
        _ => return Err((Error::NoSoportado, format!("`modem` no tiene la operación {}", op))),
    }
    if e.0.len() > entorno::llamar::MAX_RESPUESTA {
        return Err((Error::FueraDeRango, String::from("la respuesta no cabe: borre mensajes")));
    }
    Ok(e)
}
