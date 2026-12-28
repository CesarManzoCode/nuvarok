//! El hilo que lee de un disco mientras el servicio sigue atendiendo.
//!
//! Tiene su propia conexión con el disco: recibe qué bloques traer, los lee y deja
//! lo leído para que el servicio lo recoja (ver `bloques`). Lo que alguien espera va
//! antes que lo que se anticipa; dentro de cada clase, en el orden en que se pidió.
//!
//! El de un disco óptico se puede cortar (`Corte`): soltarlo, o dejar lo que está
//! leyendo, no espera al aparato. Y de lo que no se puede leer entero trae lo bueno
//! de delante y dice qué trozo es el malo: un sector dañado no se lleva a los de
//! antes.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::{Error, Puerto, hilo};
use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::escritor::Uso;
use crate::tramo::Corte;

/// De a cuántos bytes se busca lo malo: un bloque de corrección de un DVD (16
/// sectores de 2048), que el aparato lee entero o no lee.
const TROZO: usize = 16 * 2048;

struct Pedido {
    numero: u64,
    bloque: u64,
    bytes: usize,
    urgente: bool,
}

/// Un pedido terminado: lo que se leyó desde su primer bloque y, si no fue todo,
/// cuántos bloques mide el trozo que sigue, que no se pudo leer, y por qué.
pub(crate) struct Leido {
    pub numero: u64,
    pub datos: Vec<u8>,
    pub fallo: Option<(u64, ErrorBloques)>,
}

#[derive(Default)]
struct Cola {
    pedidos: VecDeque<Pedido>,
    /// El que se está leyendo.
    en_curso: Option<u64>,
    hechos: Vec<Leido>,
    fin: bool,
}

#[derive(Default)]
struct Comun {
    cola: Mutex<Cola>,
    hay: Condvar,
}

pub(crate) struct Lector {
    comun: Arc<Comun>,
    corte: Option<Corte>,
}

impl Lector {
    /// Al terminar cada pedido se encola en `puerto` un paquete con `clave`. `corte`
    /// es el de `aparato`, si se puede cortar.
    pub fn nuevo(
        aparato: Box<dyn AparatoBloques + Send>,
        corte: Option<Corte>,
        uso: Arc<Uso>,
        puerto: Arc<Puerto>,
        clave: u64,
    ) -> Result<Lector, Error> {
        let comun = Arc::new(Comun::default());
        let (suyo, su_corte) = (comun.clone(), corte.clone());
        hilo::lanzar("archivos-lector", move || leer_pedidos(&suyo, aparato, su_corte.as_ref(), &uso, &puerto, clave))?.desprender();
        Ok(Lector { comun, corte })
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

    /// Nadie espera ya un pedido: se saca de la cola o, si se está leyendo, se corta.
    /// No llega a `hechos`, salvo que ya hubiera terminado.
    pub fn dejar(&self, numero: u64) {
        let mut cola = self.comun.cola.tomar();
        cola.pedidos.retain(|p| p.numero != numero);
        if cola.en_curso == Some(numero)
            && let Some(c) = &self.corte
        {
            c.cortar();
        }
    }

    /// Lo terminado desde la última vez.
    pub fn hechos(&self) -> Vec<Leido> {
        core::mem::take(&mut self.comun.cola.tomar().hechos)
    }
}

impl Drop for Lector {
    fn drop(&mut self) {
        self.comun.cola.tomar().fin = true;
        self.comun.hay.avisar_uno();
        if let Some(c) = &self.corte {
            c.cortar();
        }
    }
}

/// Lee un pedido que no salió de una vez, por trozos hasta el primero malo.
fn leer_por_trozos(aparato: &mut dyn AparatoBloques, p: &Pedido) -> (Vec<u8>, Option<(u64, ErrorBloques)>) {
    let t = aparato.tamano_bloque().max(1);
    let trozo = (TROZO / t).max(1) * t;
    let mut datos = Vec::with_capacity(p.bytes);
    while datos.len() < p.bytes {
        let mut b = vec![0u8; trozo.min(p.bytes - datos.len())];
        if let Err(e) = aparato.leer(p.bloque.saturating_add((datos.len() / t) as u64), &mut b) {
            return (datos, Some(((b.len() / t) as u64, e)));
        }
        datos.append(&mut b);
    }
    (datos, None)
}

fn leer_pedidos(
    comun: &Comun,
    mut aparato: Box<dyn AparatoBloques + Send>,
    corte: Option<&Corte>,
    uso: &Uso,
    puerto: &Puerto,
    clave: u64,
) -> i64 {
    loop {
        let mut cola = comun.cola.tomar();
        let p = loop {
            if cola.fin {
                return 0;
            }
            let cual = cola.pedidos.iter().position(|p| p.urgente).unwrap_or(0);
            match cola.pedidos.remove(cual) {
                Some(p) => {
                    // Con la cola tomada: un corte es para este pedido y no para otro.
                    cola.en_curso = Some(p.numero);
                    if let Some(c) = corte {
                        c.empezar();
                    }
                    break p;
                }
                None => cola = comun.hay.esperar(cola),
            }
        };
        drop(cola);
        let (datos, fallo) = uso.leer(|| {
            let mut datos = vec![0u8; p.bytes];
            match aparato.leer(p.bloque, &mut datos) {
                Ok(()) => (datos, None),
                Err(_) if corte.is_some_and(|c| !c.cortado()) && p.bytes > TROZO => leer_por_trozos(&mut *aparato, &p),
                Err(e) => (Vec::new(), Some(((p.bytes / aparato.tamano_bloque().max(1)) as u64, e))),
            }
        });
        {
            let mut cola = comun.cola.tomar();
            cola.en_curso = None;
            if corte.is_none_or(|c| !c.cortado()) {
                cola.hechos.push(Leido { numero: p.numero, datos, fallo });
            }
        }
        // Solo despierta al servicio; si no cabe, él vuelve a mirar por su cuenta.
        let _ = puerto.encolar_usuario(clave, [0; 4]);
    }
}
