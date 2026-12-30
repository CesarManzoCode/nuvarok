//! El bloqueo y lo que avisa `sistema`.

use biblioteca as nv;
use entorno::servidor::Servidor;
use entorno::bloqueo::Aviso as AvisoDeSistema;
use nv::Error;
use teclado::Accion as AccionDeTecla;
use crate::atajos::Accion;
use crate::cerrojo::Cerrojo;

use super::{CLAVE_BLOQUEO, Escritorio};

impl Escritorio {
    /// Lo que dice `sistema`: el bloqueo y las teclas de la máquina que le tocan.
    pub(super) fn oir_a_sistema(&mut self, s: &mut Servidor) {
        for _ in 0..64 {
            let Some(c) = &self.de_sistema else { return };
            let m = match c.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    // Sin `sistema` no hay quien abra: la pantalla queda como esté.
                    let _ = s.puerto.cancelar_espera(CLAVE_BLOQUEO);
                    self.de_sistema = None;
                    return;
                }
            };
            match AvisoDeSistema::leer(&m.datos) {
                Ok(AvisoDeSistema::Bloqueada { persona, puntos, mensaje }) => {
                    self.cerrojo = Some(Cerrojo { persona, puntos, mensaje });
                    self.teclado.sin_metodo(true);
                    self.cerrar_menu();
                    self.danos.todo();
                }
                Ok(AvisoDeSistema::Abierta { instante_ns }) => {
                    self.cerrojo = None;
                    self.abierta_ns = instante_ns;
                    self.teclado.sin_metodo(false);
                    self.danos.todo();
                }
                Ok(AvisoDeSistema::Accion(a)) => match teclado::Accion::leer(&a) {
                    Some(AccionDeTecla::Lanzador) if self.cerrojo.is_none() => self.ejecutar(s, Accion::Lanzador),
                    Some(AccionDeTecla::Abrir(n)) if self.cerrojo.is_none() => self.ejecutar(s, Accion::Abrir(n)),
                    _ => {}
                },
                Err(e) => nv::eprintln!("escritorio: aviso de sistema: {}", e.nombre()),
            }
        }
    }
}
