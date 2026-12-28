//! El super sudo con huella. Solo valen las huellas que la cuenta marcó
//! sabiendo la llave; `usuarios` compara y aquí se levanta. La llave sigue
//! sirviendo siempre.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use entorno::ancla::{huella, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{Fallo, R};
use entorno::servidor::Contestacion;
use nv::tiempo::{Duracion, Instante};
use nv::{Error, eprintln};
use usuarios::PasoHuella;

use super::{Ajustes, Ancla, SISTEMA, nombres};

/// Una comprobación de dedo en curso: quién la pidió y qué levanta.
pub(super) struct Pedida {
    conexion: u64,
    sesion: u64,
    protecciones: u32,
    segundos: u64,
}

fn de_usuarios(que: &str, e: usuarios::ErrorServicio) -> Fallo {
    Fallo::nuevo(Error::SinDerechos, format!("{}: {}", que, e))
}

impl Ancla {
    /// La persona de esta conexión; las de `sistema` no tienen cuenta.
    fn cuenta_de_la_huella(&mut self, conexion: u64) -> R<(u64, String)> {
        let id = self.sesiones.de(conexion);
        if id == SISTEMA {
            let f = Fallo::nuevo(Error::SinDerechos, "esta conexión no habla por ninguna persona: no hay huella que comprobar");
            return Err(self.negar(conexion, f));
        }
        Ok((id, self.sesiones.sesion(id).persona.clone()))
    }

    /// Marca (con la llave) o desmarca las huellas de la persona para el super
    /// sudo.
    pub(super) fn huella_marcar(&mut self, conexion: u64, l: &mut Lector<'_>) -> R<Contestacion> {
        let si = l.u32()? != 0;
        let clave = l.trozo()?;
        let (_, persona) = self.cuenta_de_la_huella(conexion)?;
        if si {
            self.comprobar_llave(conexion, clave)?;
        }
        self.usuarios.huella_super_sudo(&persona, si).map_err(|e| de_usuarios("no se pudo cambiar", e))?;
        self.anotar(conexion, if si { "permitió el super sudo con su huella" } else { "quitó el super sudo con su huella" });
        Ok(Contestacion::default())
    }

    /// Las que estaban marcadas dejan de valer (la llave cambió).
    pub(super) fn huella_olvidar_todas(&mut self) {
        if let Err(e) = self.usuarios.huella_super_sudo("", false) {
            eprintln!("ancla: las huellas marcadas para el super sudo pueden seguir valiendo: {}", e);
        }
    }

    pub(super) fn huella_levantar(&mut self, conexion: u64, l: &mut Lector<'_>) -> R<Contestacion> {
        let (p, minutos) = (l.u32()?, l.u32()?);
        if p == 0 || p & !proteccion::TODAS != 0 {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("no hay protecciones {:#x} que levantar", p)));
        }
        let (sesion, persona) = self.cuenta_de_la_huella(conexion)?;
        if let Some(falta) = self.sesiones.sesion(sesion).espera_restante() {
            let f = Fallo::nuevo(
                Error::Ocupado,
                format!("demasiados intentos fallidos en esta sesión: espere {} s", falta.como_ms().div_ceil(1000)),
            );
            return Err(self.negar(conexion, f));
        }
        // `NoEncontrado`: no lo permitió, y quien pide pasa a la clave sin decir nada.
        self.usuarios.huella_comprobar(&persona).map_err(|e| {
            if e.es(usuarios::ErrorUsuarios::NoExiste) {
                Fallo::nuevo(Error::NoEncontrado, format!("«{}» no permitió el super sudo con huella", persona))
            } else {
                de_usuarios("no se puede comprobar el dedo", e)
            }
        })?;
        self.huella = Some(Pedida { conexion, sesion, protecciones: p, segundos: u64::from(minutos).saturating_mul(60) });
        Ok(Contestacion::default())
    }

    /// `u32` `huella::*` y texto de lo que pide el lector. Con `LEVANTADO` ya
    /// está levantado.
    pub(super) fn huella_estado(&mut self, conexion: u64) -> R<Contestacion> {
        if self.huella.as_ref().is_none_or(|p| p.conexion != conexion) {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, "no hay ningún dedo que comprobar para esta conexión"));
        }
        let (estado, _) = self.usuarios.huella_estado().map_err(|e| de_usuarios("no se pudo saber cómo va", e))?;
        let (que, texto) = match estado.paso {
            PasoHuella::Coincide => (huella::LEVANTADO, String::new()),
            PasoHuella::NoCoincide | PasoHuella::Fallo => (huella::NO, estado.texto),
            PasoHuella::PonerDedo | PasoHuella::Esperando => (huella::ESPERA, String::from("ponga el dedo en el lector")),
            PasoHuella::QuitarDedo => (huella::ESPERA, String::from("quite el dedo")),
            _ => (huella::ESPERA, estado.texto),
        };
        if que != huella::ESPERA
            && let Some(p) = self.huella.take()
        {
            if que == huella::LEVANTADO {
                let s = self.sesiones.sesion(p.sesion);
                s.clave_buena();
                s.levantadas |= p.protecciones;
                s.vence = if p.segundos == 0 { Instante::INFINITO } else { Instante::ahora().mas(Duracion::desde_s(p.segundos)) };
                self.anotar(conexion, &format!("levantó {} con su huella", nombres(p.protecciones)));
            } else {
                if estado.paso == PasoHuella::NoCoincide {
                    let Ajustes { intentos, espera_s, .. } = self.ajustes;
                    self.sesiones.sesion(p.sesion).clave_mala(intentos, espera_s);
                }
                let persona = self.persona(conexion);
                self.registro.negado(&persona, &texto);
            }
        }
        let mut e = Escritor::default();
        e.u32(que).texto(&texto);
        Ok(e.into())
    }

    /// Abandona la comprobación de esta conexión, si la tiene.
    pub(super) fn huella_cancelar(&mut self, conexion: u64) {
        if self.huella.as_ref().is_some_and(|p| p.conexion == conexion) {
            self.huella = None;
            if let Err(e) = self.usuarios.huella_cancelar() {
                eprintln!("ancla: no se pudo cancelar la lectura de huella: {}", e);
            }
        }
    }
}
