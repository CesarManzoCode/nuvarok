//! `AF_INET` y `AF_INET6` en un espacio de red aparte: no hay interfaces, así
//! que nada sale ni llega.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use super::mensajes::{Envio, Recibido};
use super::{Comun, Protocolo, af, bloquear, tipo};
use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::Hilo;
use crate::usuario::{Destino, Origen};

struct Aislado {
    comun: Arc<Comun>,
    escucha: AtomicBool,
}

pub(crate) fn crear(dominio: i32, clase: i32, protocolo: i32, uid: u32, gid: u32) -> Res<Box<dyn Protocolo>> {
    let protocolo = match (clase, protocolo) {
        (tipo::FLUJO, 0 | 6) => 6,
        (tipo::DATAGRAMA, 0 | 17) => 17,
        (tipo::CRUDO, _) => return Err(Errno::EPERM),
        (tipo::FLUJO | tipo::DATAGRAMA, _) => return Err(Errno::EPROTONOSUPPORT),
        _ => return Err(Errno::ESOCKTNOSUPPORT),
    };
    Ok(Box::new(Aislado { comun: Comun::nuevo(dominio, clase, protocolo, uid, gid), escucha: AtomicBool::new(false) }))
}

impl Aislado {
    fn flujo(&self) -> bool {
        self.comun.tipo == tipo::FLUJO
    }
}

impl Protocolo for Aislado {
    fn comun(&self) -> &Arc<Comun> {
        &self.comun
    }

    fn ligar(&self, _h: &Hilo, dir: &[u8]) -> Res<()> {
        // La dirección empieza en el byte 4 (`sin_addr`) o en el 8 (`sin6_addr`).
        let suya = if self.comun.dominio == af::INET { dir.get(4..8) } else { dir.get(8..24) };
        let todas = suya.ok_or(Errno::EINVAL)?.iter().all(|b| *b == 0);
        if todas { Ok(()) } else { Err(Errno::EADDRNOTAVAIL) }
    }

    fn escuchar(&self, _h: &Hilo, _cola: i32) -> Res<()> {
        if !self.flujo() {
            return Err(Errno::EOPNOTSUPP);
        }
        self.escucha.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn aceptar(&self, h: &Hilo, espera: bool) -> Res<(Box<dyn Protocolo>, Vec<u8>)> {
        if !self.escuchando() {
            return Err(if self.flujo() { Errno::EINVAL } else { Errno::EOPNOTSUPP });
        }
        let plazo = self.comun.op.tomar().plazo_recibir;
        bloquear(h, &self.comun.cola, ev::LECTURA, espera, plazo, || None)
    }

    fn conectar(&self, _h: &Hilo, _dir: &[u8], _espera: bool) -> Res<()> {
        Err(Errno::ENETUNREACH)
    }

    fn apagar(&self, _h: &Hilo, _como: i32) -> Res<()> {
        Err(Errno::ENOTCONN)
    }

    fn enviar(&self, _h: &Hilo, _o: &mut Origen<'_>, e: &mut Envio, _espera: bool) -> Res<usize> {
        Err(if self.flujo() {
            Errno::EPIPE
        } else if e.destino.is_some() {
            Errno::ENETUNREACH
        } else {
            Errno::EDESTADDRREQ
        })
    }

    fn recibir(&self, h: &Hilo, _d: &mut Destino<'_>, _banderas: u32, espera: bool) -> Res<Recibido> {
        if self.flujo() {
            return Err(Errno::ENOTCONN);
        }
        let plazo = self.comun.op.tomar().plazo_recibir;
        bloquear(h, &self.comun.cola, ev::LECTURA, espera, plazo, || None)
    }

    fn nombre_propio(&self) -> Vec<u8> {
        let mut v = alloc::vec![0u8; if self.comun.dominio == af::INET { 16 } else { 28 }];
        v[..2].copy_from_slice(&(self.comun.dominio as u16).to_le_bytes());
        v
    }

    fn listo(&self) -> u32 {
        match (self.escuchando(), self.flujo()) {
            (true, _) => 0,
            (false, true) => ev::ESCRITURA | ev::COLGADO,
            (false, false) => ev::ESCRITURA,
        }
    }

    fn escuchando(&self) -> bool {
        self.escucha.load(Ordering::SeqCst)
    }
}
