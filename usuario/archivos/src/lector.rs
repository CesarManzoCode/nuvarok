//! El hilo que lee de un disco mientras el servicio sigue atendiendo.
//!
//! Tiene su propia conexión con el disco: recibe qué bloques traer, los lee y deja
//! lo leído para que el servicio lo recoja (ver `bloques`). Lo que alguien espera va
//! antes que lo que se anticipa; dentro de cada clase, en el orden en que se pidió.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::{Error, Puerto, hilo};
use comun::bloques::AparatoBloques;

use crate::escritor::Uso;

struct Pedido {
    numero: u64,
    bloque: u64,
    bytes: usize,
    urgente: bool,
}

#[derive(Default)]
struct Cola {
    pedidos: VecDeque<Pedido>,
    hechos: Vec<(u64, Option<Vec<u8>>)>,
    fin: bool,
}

#[derive(Default)]
struct Comun {
    cola: Mutex<Cola>,
    hay: Condvar,
}

pub(crate) struct Lector {
    comun: Arc<Comun>,
}

impl Lector {
    /// Al terminar cada pedido se encola en `puerto` un paquete con `clave`.
    pub fn nuevo(aparato: Box<dyn AparatoBloques + Send>, uso: Arc<Uso>, puerto: Arc<Puerto>, clave: u64) -> Result<Lector, Error> {
        let comun = Arc::new(Comun::default());
        let suyo = comun.clone();
        hilo::lanzar("archivos-lector", move || leer_pedidos(&suyo, aparato, &uso, &puerto, clave))?.desprender();
        Ok(Lector { comun })
    }

    pub fn pedir(&self, numero: u64, bloque: u64, bytes: usize, urgente: bool) {
        self.comun.cola.tomar().pedidos.push_back(Pedido { numero, bloque, bytes, urgente });
        self.comun.hay.avisar_uno();
    }

    /// Alguien espera ya un pedido de antes.
    pub fn apurar(&self, numero: u64) {
        if let Some(p) = self.comun.cola.tomar().pedidos.iter_mut().find(|p| p.numero == numero) {
            p.urgente = true;
        }
    }

    /// Lo terminado desde la última vez: `None` si no se pudo leer.
    pub fn hechos(&self) -> Vec<(u64, Option<Vec<u8>>)> {
        core::mem::take(&mut self.comun.cola.tomar().hechos)
    }
}

impl Drop for Lector {
    fn drop(&mut self) {
        self.comun.cola.tomar().fin = true;
        self.comun.hay.avisar_uno();
    }
}

fn leer_pedidos(comun: &Comun, mut aparato: Box<dyn AparatoBloques + Send>, uso: &Uso, puerto: &Puerto, clave: u64) -> i64 {
    loop {
        let mut cola = comun.cola.tomar();
        let p = loop {
            if cola.fin {
                return 0;
            }
            let cual = cola.pedidos.iter().position(|p| p.urgente).unwrap_or(0);
            match cola.pedidos.remove(cual) {
                Some(p) => break p,
                None => cola = comun.hay.esperar(cola),
            }
        };
        drop(cola);
        let mut datos = vec![0u8; p.bytes];
        let leido = uso.leer(|| aparato.leer(p.bloque, &mut datos)).is_ok();
        comun.cola.tomar().hechos.push((p.numero, leido.then_some(datos)));
        // Solo despierta al servicio; si no cabe, él vuelve a mirar por su cuenta.
        let _ = puerto.encolar_usuario(clave, [0; 4]);
    }
}
