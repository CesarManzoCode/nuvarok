//! Atributos extendidos: los guarda el formato; aquí se decide quién puede
//! verlos y cambiarlos, según el espacio del nombre:
//! - `user.`: como el contenido (leer, escribir), solo en archivos y
//!   directorios.
//! - `trusted.`: solo quien tiene todos los permisos.
//! - `security.`: lo lee cualquiera que llegue al nodo; lo cambia quien tiene
//!   todos los permisos.
//! - `system.`: lo cambia el dueño del nodo.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{Acceso, Atributos, ErrorArchivos, TipoNodo, permite};

use crate::codec::{Escritor, Lector};
use crate::estado::{Ctx, Fallo, Salida, Ubicacion};
use crate::protocolo::{MAX_DATOS, Peticion, abrir, extendido};
use crate::servicio::Servicio;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Espacio {
    Usuario,
    Confiable,
    Seguridad,
    Sistema,
}

fn espacio_de(nombre: &[u8]) -> Result<Espacio, ErrorArchivos> {
    for (prefijo, espacio) in [
        (&b"user."[..], Espacio::Usuario),
        (b"trusted.", Espacio::Confiable),
        (b"security.", Espacio::Seguridad),
        (b"system.", Espacio::Sistema),
    ] {
        if nombre.len() > prefijo.len() && nombre.starts_with(prefijo) {
            return Ok(espacio);
        }
    }
    Err(ErrorArchivos::NoSoportado)
}

impl Servicio {
    /// El nodo de una operación de atributos extendidos: el de la ruta, o con
    /// la ruta vacía el propio archivo abierto.
    fn nodo_de_extendido(&mut self, c: &Ctx, p: &Peticion, ruta: &[u8]) -> Result<(Ubicacion, Atributos), Fallo> {
        self.contexto = Servicio::texto_ruta(ruta);
        let u = if ruta.is_empty() && p.manija != 0 {
            self.conexiones
                .get(&c.clave)
                .and_then(|x| x.archivos.get(&p.manija))
                .ok_or(biblioteca::Error::ManijaInvalida)?
                .ubicacion
        } else {
            let base = self.base_de(c, p.manija)?;
            self.resolver(c, base, ruta, p.opciones & abrir::NO_SEGUIR == 0)?
        };
        let a = self.atributos_en(u)?;
        Ok((u, a))
    }

    fn formato_de(&mut self, u: Ubicacion) -> Result<&mut dyn comun::archivos::SistemaArchivos, ErrorArchivos> {
        let vid = self.montajes.get(&u.montaje).ok_or(ErrorArchivos::NodoInvalido)?.volumen;
        let h = self.hora;
        let fs = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?.volumen.como_sistema();
        fs.poner_hora(h);
        Ok(fs)
    }

    pub(crate) fn op_leer_extendido(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        let nombre = l.trozo()?.to_vec();
        let (u, a) = self.nodo_de_extendido(c, p, &ruta)?;
        match espacio_de(&nombre)? {
            Espacio::Usuario if !permite(&a, &c.para(u.montaje), Acceso::LEER) => {
                return Err(ErrorArchivos::SinPermiso.into());
            }
            // Para quien no puede, no existe.
            Espacio::Confiable if !c.para(u.montaje).todos_los_permisos => return Ok(Salida::vacia()),
            _ => {}
        }
        let mut valor = vec![0u8; MAX_DATOS];
        match self.formato_de(u)?.leer_extendido(u.nodo, &nombre, &mut valor)? {
            Some(largo) if largo > valor.len() => Err(ErrorArchivos::ArgumentoInvalido.into()),
            Some(largo) => {
                valor.truncate(largo);
                let mut s = Salida::con_cuerpo(valor);
                s.respuesta.a = 1;
                Ok(s)
            }
            None => Ok(Salida::vacia()),
        }
    }

    pub(crate) fn op_fijar_extendido(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        let nombre = l.trozo()?.to_vec();
        let valor: Option<Vec<u8>> = if l.u8()? != 0 { Some(l.trozo()?.to_vec()) } else { None };
        let (u, a) = self.nodo_de_extendido(c, p, &ruta)?;
        let todos = c.para(u.montaje).todos_los_permisos;
        let puede = match espacio_de(&nombre)? {
            Espacio::Usuario => {
                let admite = matches!(a.tipo, TipoNodo::Archivo | TipoNodo::Directorio);
                if admite && !permite(&a, &c.para(u.montaje), Acceso::ESCRIBIR) {
                    return Err(ErrorArchivos::SinPermiso.into());
                }
                admite
            }
            Espacio::Confiable | Espacio::Seguridad => todos,
            Espacio::Sistema => todos || a.dueno == c.para(u.montaje).usuario,
        };
        if !puede {
            return Err(ErrorArchivos::NoPermitido.into());
        }
        if valor.as_ref().is_some_and(|v| v.len() > MAX_DATOS) {
            return Err(ErrorArchivos::SinEspacio.into());
        }
        self.comprobar_escritura(u.montaje)?;
        let fs = self.formato_de(u)?;
        fs.poner_credencial(Some(c.para(u.montaje)));
        let estaba = fs.leer_extendido(u.nodo, &nombre, &mut [])?.is_some();
        let mut s = Salida::vacia();
        s.respuesta.a = u64::from(estaba);
        if estaba && p.opciones & extendido::CREAR != 0 {
            return Err(ErrorArchivos::YaExiste.into());
        }
        if !estaba && (valor.is_none() || p.opciones & extendido::REEMPLAZAR != 0) {
            return Ok(s);
        }
        fs.fijar_extendido(u.nodo, &nombre, valor.as_deref())?;
        Ok(s)
    }

    pub(crate) fn op_listar_extendidos(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let ruta = l.trozo()?.to_vec();
        let (u, _) = self.nodo_de_extendido(c, p, &ruta)?;
        let todos = c.para(u.montaje).todos_los_permisos;
        let mut e = Escritor::nuevo();
        let mut cantidad = 0u32;
        let mut sobra = false;
        self.formato_de(u)?.listar_extendidos(u.nodo, &mut |nombre| {
            if !todos && nombre.starts_with(b"trusted.") {
                return;
            }
            if e.largo() + 4 + nombre.len() > MAX_DATOS {
                sobra = true;
                return;
            }
            e.trozo(nombre);
            cantidad += 1;
        })?;
        if sobra {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        let mut s = Salida::con_cuerpo(e.en_bytes());
        s.respuesta.cantidad = cantidad;
        Ok(s)
    }
}
