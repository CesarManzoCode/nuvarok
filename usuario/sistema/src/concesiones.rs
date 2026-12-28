//! Las conexiones que solo valen con el super sudo: la entera con `buses`, la
//! entera de los módems, la de `red` y la del dueño con `camara`. El derecho es de la sesión, no del
//! programa: se comprueba con su conexión con `ancla`, que entrega un canal que
//! cierra en cuanto el super sudo se baja, vence o la sesión se va, y entonces
//! se le quita lo dado a quien lo tenga (`REVOCAR` en el servicio).

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use entorno::ancla::proteccion;
use entorno::llamar::Fallo;
use entorno::servidor::Servidor;
use entorno::sesion;
use nv::interfaz::senales;
use nv::{Canal, Error, println};

use crate::base;
use crate::estado::Estado;

/// Las que se llevan a la vez como mucho; al pasarlo se quita la más vieja.
const TOPE: usize = 32;

/// El servicio que la dio y al que se le quita.
#[derive(Clone, Copy)]
enum De {
    Red,
    Buses,
    Camara,
}

/// Una conexión dada por un rato.
pub struct Concesion {
    /// La clave con que se vigila `_vigia`.
    pub clave: u64,
    pub sesion: u32,
    /// Con la que el servicio la conoce.
    marca: u32,
    de: De,
    /// El canal de `ancla`: se observa hasta que lo cierre.
    _vigia: Canal,
}

fn sin_servicio(que: &str) -> Fallo {
    Fallo::nuevo(Error::NoEncontrado, format!("no hay {}", que))
}

impl Estado {
    /// `nombre`: `BUSES_ENTERO`, `MODEM_ENTERO`, `CAMARA_ENTERO` o `RED`.
    pub(crate) fn canal_concedido(&mut self, s: &mut Servidor, sesion: u32, nombre: &str) -> Result<Canal, Fallo> {
        let ancla = self.sesion(sesion).and_then(|x| x.ancla.as_ref()).ok_or_else(|| {
            Fallo::nuevo(Error::SinDerechos, "la sesión no tiene ancla: no hay con qué comprobar el super sudo")
        })?;
        let vigia = ancla.vigia(proteccion::APARATOS)?;
        if self.concesiones.len() >= TOPE
            && let Some(vieja) = self.concesiones.first().map(|c| c.clave)
        {
            self.revocar(s, vieja);
        }
        self.marca = self.marca.wrapping_add(1).max(1);
        let marca = self.marca;
        let clave = self.clave();
        s.observar(&vigia, clave, senales::LEGIBLE | senales::PAR_CERRADO)
            .map_err(|e| Fallo::nuevo(e, "no se pudo vigilar el super sudo"))?;
        let canal = self.dar(nombre, marca);
        match &canal {
            Ok(_) => {
                let de = match nombre {
                    sesion::RED => De::Red,
                    sesion::CAMARA_ENTERO => De::Camara,
                    _ => De::Buses,
                };
                self.concesiones.push(Concesion { clave, sesion, marca, de, _vigia: vigia });
            }
            Err(_) => {
                let _ = s.puerto.cancelar_espera(clave);
            }
        }
        canal
    }

    fn dar(&mut self, nombre: &str, marca: u32) -> Result<Canal, Fallo> {
        if nombre == sesion::RED {
            let red = self.base.red.as_ref().ok_or_else(|| sin_servicio("red"))?;
            return red.conectar_canal_marcado(marca).map_err(|e| sin_servicio(&format!("otra conexión con red ({})", e.nombre())));
        }
        if nombre == sesion::CAMARA_ENTERO {
            let primera = self.camara_primera().ok_or_else(|| sin_servicio("camara"))?;
            return primera
                .encargar_conexion_marcada(marca)
                .map_err(|f| sin_servicio(&format!("otra conexión con camara ({})", f.texto)));
        }
        let buses = self.base.buses.as_ref().ok_or_else(|| sin_servicio("buses"))?;
        if nombre == sesion::MODEM_ENTERO {
            return modem::mando::desde_buses(buses, Some(marca))
                .map_err(|e| sin_servicio(&format!("otra conexión con los módems ({})", e.nombre())));
        }
        let (nuestro, suyo) = base::par().map_err(|t| sin_servicio(&t))?;
        a_buses(buses, buses::protocolo::operacion::CONECTAR, &format!("={}", marca), Some(suyo))
            .map_err(|t| sin_servicio(&t))?;
        Ok(nuestro)
    }

    /// Quita la que se vigila con `clave`; `false` si no es de ninguna.
    pub(crate) fn revocar(&mut self, s: &mut Servidor, clave: u64) -> bool {
        let Some(i) = self.concesiones.iter().position(|c| c.clave == clave) else { return false };
        let c = self.concesiones.remove(i);
        let _ = s.puerto.cancelar_espera(clave);
        let hecho = match c.de {
            De::Red => self.base.red.as_ref().map_or(Ok(()), |r| r.revocar(c.marca).map_err(|e| String::from(e.nombre()))),
            De::Buses => {
                let texto = format!("{}", c.marca);
                self.base.buses.as_ref().map_or(Ok(()), |b| a_buses(b, buses::protocolo::operacion::REVOCAR, &texto, None))
            }
            De::Camara => self.camara_primera().map_or(Ok(()), |p| p.encargar_revocar(c.marca).map_err(|f| f.texto)),
        };
        if let Err(t) = hecho {
            println!("sistema: NO se pudo quitar una conexión que pedía el super sudo: {}", t);
        }
        true
    }

    /// Las de una sesión que se cierra, o todas.
    pub(crate) fn revocar_de(&mut self, s: &mut Servidor, sesion: Option<u32>) {
        while let Some(clave) = self.concesiones.iter().find(|c| sesion.is_none_or(|x| c.sesion == x)).map(|c| c.clave) {
            self.revocar(s, clave);
        }
    }
}

/// Un pedido por la primera conexión con `buses`, sin esperar respuesta.
pub fn a_buses(buses: &Canal, operacion: u32, texto: &str, adjunto: Option<Canal>) -> Result<(), String> {
    // Las respuestas de las veces anteriores.
    while buses.leer().is_ok() {}
    let pedido = buses::protocolo::sin_esperar(operacion, texto);
    match adjunto {
        Some(c) => buses.escribir_moviendo(&pedido, alloc::vec![c.en_manija()]).map_err(|e| e.error),
        None => buses.escribir(&pedido),
    }
    .map_err(|e| format!("buses: {} ({:?})", e.nombre(), e))
}
