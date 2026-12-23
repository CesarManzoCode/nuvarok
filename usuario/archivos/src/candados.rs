//! Candados de tramos de archivo entre quienes comparten un volumen. No obligan
//! a leer ni a escribir: solo se niegan unos a otros. Quien los pide es su
//! conexión y un archivo abierto suyo; lo que pide reemplaza a lo que tenía,
//! así que el partir y unir tramos es cosa del cliente. Se sueltan al cerrar.

use alloc::vec::Vec;

use biblioteca::Error;
use comun::archivos::ErrorArchivos;

use crate::codec::Lector;
use crate::estado::{Candado, Ctx, Fallo, Salida};
use crate::protocolo::{Peticion, candado};
use crate::servicio::Servicio;

impl Servicio {
    pub(crate) fn op_bloquear(&mut self, c: &Ctx, p: &Peticion, l: &mut Lector<'_>) -> Result<Salida, Fallo> {
        let u = self
            .conexiones
            .get(&c.clave)
            .and_then(|x| x.archivos.get(&p.manija))
            .ok_or(Error::ManijaInvalida)?;
        let nodo = (u.volumen, u.ubicacion.nodo);
        let clase = p.opciones & candado::CLASE;
        if clase != candado::TRAMOS && clase != candado::ENTERO {
            return Err(Error::ArgumentoInvalido.into());
        }
        let cantidad = l.u32()? as usize;
        if cantidad > candado::MAXIMO {
            return Err(Error::ArgumentoInvalido.into());
        }
        let mut pedidos = Vec::with_capacity(cantidad);
        for _ in 0..cantidad {
            let (desde, hasta, exclusivo) = (l.u64()?, l.u64()?, l.u8()? != 0);
            if desde > hasta {
                return Err(Error::ArgumentoInvalido.into());
            }
            pedidos.push(Candado { conexion: c.clave, manija: p.manija, clase, desde, hasta, exclusivo });
        }
        let ajeno = |x: &&Candado| x.clase == clase && (x.conexion, x.manija) != (c.clave, p.manija);
        let choque = self.candados.get(&nodo).and_then(|hay| {
            hay.iter()
                .filter(ajeno)
                .find(|x| pedidos.iter().any(|n| (n.exclusivo || x.exclusivo) && n.desde <= x.hasta && x.desde <= n.hasta))
                .copied()
        });
        if p.opciones & candado::PROBAR != 0 {
            let mut s = Salida::vacia();
            if let Some(x) = choque {
                s.respuesta.a = x.desde;
                s.respuesta.b = x.hasta;
                s.respuesta.cantidad = if x.exclusivo { 2 } else { 1 };
            }
            return Ok(s);
        }
        if choque.is_some() {
            return Err(ErrorArchivos::Ocupado.into());
        }
        let hay = self.candados.entry(nodo).or_default();
        hay.retain(|x| x.clase != clase || (x.conexion, x.manija) != (c.clave, p.manija));
        hay.append(&mut pedidos);
        if hay.is_empty() {
            self.candados.remove(&nodo);
        }
        Ok(Salida::vacia())
    }

    /// Los candados de una conexión: los de un archivo que se cierra, o todos.
    pub(crate) fn soltar_candados(&mut self, conexion: u64, manija: Option<u32>) {
        if self.candados.is_empty() {
            return;
        }
        self.candados.retain(|_, hay| {
            hay.retain(|x| x.conexion != conexion || manija.is_some_and(|m| m != x.manija));
            !hay.is_empty()
        });
    }
}
