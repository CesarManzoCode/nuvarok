//! Caché de bloques con escritura diferida: una envoltura de un
//! `AparatoBloques` que va **debajo** de cada formato.
//!
//! El formato monta sobre un [`CacheBloques`] como si fuera el aparato:
//! - `leer` sirve de la caché lo que tiene y pide al aparato, en una sola
//!   lectura por tramo, lo que no tiene (y lo guarda).
//! - `escribir` deja los bloques en la caché marcados como sucios; no llega al
//!   aparato hasta que algo lo pida (ver abajo). Una lectura posterior ve lo
//!   escrito (contrato de `AparatoBloques`).
//! - `vaciar` es la **barrera**: todo lo escrito antes llega al aparato (los
//!   bloques sucios, juntos los contiguos en una escritura) y después se
//!   vacía el aparato. Lo escrito antes de la barrera queda en el medio antes
//!   de que la barrera vuelva; lo escrito después no pudo adelantarse, porque
//!   el formato no escribe hasta que la barrera vuelve (el servicio atiende
//!   un volumen de a una operación).
//!
//! Los bloques sucios llegan al aparato por tres caminos, todos válidos para
//! un formato que solo supone orden en las barreras: `vaciar`; el desalojo
//! del bloque menos usado cuando la caché está llena; y la escritura diferida
//! del servicio (`escribir_viejos`, lo sucio pasado el plazo). Un bloque
//! sucio nunca se pierde: si el aparato falla al escribirlo, queda sucio, el
//! error se guarda (`ultimo_fallo`) y se devuelve a quien pidió la barrera.
//!
//! El mismo `CacheBloques` es un manejador (`Clone`) de una misma caché:
//! el formato monta con una copia y el servicio guarda otra para vaciar,
//! medir y soltar bloques limpios bajo presión de memoria. Corre en un solo
//! hilo (el del servicio).

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use alloc::collections::BTreeMap;
use core::cell::RefCell;

use biblioteca::tiempo::monotonico;
use biblioteca::{Error, Memoria};
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};

/// Código de `ErrorBloques::Aparato` cuando la caché ya se cerró.
pub const CODIGO_CERRADO: u64 = 0xC1E2_2AD0;
/// Bloques contiguos como mucho en una escritura al aparato.
pub const BLOQUES_POR_ESCRITURA: usize = 256;

/// Contadores de una caché de bloques.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContadoresBloques {
    /// Bloques pedidos por el formato que estaban en la caché.
    pub aciertos: u64,
    /// Bloques pedidos por el formato que hubo que leer del aparato.
    pub fallos: u64,
    /// Bloques que de verdad se leyeron del aparato.
    pub leidos_aparato: u64,
    /// Bloques que de verdad se escribieron en el aparato.
    pub escritos_aparato: u64,
    /// Lecturas al aparato (cada una trae uno o más bloques).
    pub lecturas_aparato: u64,
    /// Escrituras al aparato.
    pub escrituras_aparato: u64,
    /// Barreras (`vaciar`).
    pub vaciados: u64,
    /// Bloques sacados de la caché por falta de lugar.
    pub desalojados: u64,
    /// Bloques sucios llevados al aparato por la escritura diferida.
    pub escritos_diferidos: u64,
    /// Bloques limpios soltados por presión de memoria.
    pub liberados_por_presion: u64,
}

struct Bloque {
    datos: Vec<u8>,
    /// Desde cuándo está sucio (reloj monotónico, ns); `None` si está limpio.
    sucio_desde: Option<i64>,
    uso: u64,
}

struct Interno {
    aparato: Option<Box<dyn AparatoBloques>>,
    /// La identidad del aparato de debajo (`AparatoBloques::identidad`).
    identidad: Option<u64>,
    tamano: usize,
    cantidad: u64,
    solo_lectura: bool,
    bloques: BTreeMap<u64, Bloque>,
    /// Orden de uso: marca de uso → número de bloque.
    lru: BTreeMap<u64, u64>,
    reloj: u64,
    maximo: usize,
    sucios: usize,
    contadores: ContadoresBloques,
    fallo: Option<ErrorBloques>,
}

/// Una caché de bloques sobre un aparato. Ver el módulo.
#[derive(Clone)]
pub struct CacheBloques {
    interno: Rc<RefCell<Interno>>,
}

fn error_cerrado() -> ErrorBloques {
    ErrorBloques::Aparato(CODIGO_CERRADO)
}

impl Interno {
    fn tocar(&mut self, bloque: u64) {
        self.reloj += 1;
        let nuevo = self.reloj;
        if let Some(b) = self.bloques.get_mut(&bloque) {
            self.lru.remove(&b.uso);
            b.uso = nuevo;
            self.lru.insert(nuevo, bloque);
        }
    }

    /// Escribe en el aparato los bloques sucios que cumplen `filtro`, juntando
    /// los contiguos. Devuelve cuántos bloques escribió. Ante un fallo se
    /// detiene: lo que ya escribió queda limpio, el resto sigue sucio.
    fn escribir_sucios(&mut self, filtro: &dyn Fn(i64) -> bool) -> Result<usize, ErrorBloques> {
        let elegidos: Vec<u64> = self
            .bloques
            .iter()
            .filter(|(_, b)| matches!(b.sucio_desde, Some(d) if filtro(d)))
            .map(|(n, _)| *n)
            .collect();
        let tamano = self.tamano;
        let mut escritos = 0usize;
        let mut i = 0usize;
        while i < elegidos.len() {
            let inicio = elegidos[i];
            let mut j = i + 1;
            while j < elegidos.len() && j - i < BLOQUES_POR_ESCRITURA && elegidos[j] == elegidos[j - 1] + 1 {
                j += 1;
            }
            let n = j - i;
            let mut buf = Vec::with_capacity(n * tamano);
            for k in 0..n {
                buf.extend_from_slice(&self.bloques[&(inicio + k as u64)].datos);
            }
            let aparato = self.aparato.as_mut().ok_or_else(error_cerrado)?;
            self.contadores.escrituras_aparato += 1;
            if let Err(e) = aparato.escribir(inicio, &buf) {
                self.fallo = Some(e);
                return Err(e);
            }
            self.contadores.escritos_aparato += n as u64;
            for k in 0..n {
                if let Some(b) = self.bloques.get_mut(&(inicio + k as u64)) {
                    if b.sucio_desde.take().is_some() {
                        self.sucios -= 1;
                    }
                }
            }
            escritos += n;
            i = j;
        }
        Ok(escritos)
    }

    /// Hace lugar para un bloque más: saca el menos usado (escribiéndolo si
    /// estaba sucio).
    fn hacer_lugar(&mut self) -> Result<(), ErrorBloques> {
        while self.bloques.len() >= self.maximo.max(1) {
            let Some((&uso, &bloque)) = self.lru.iter().next() else { return Ok(()) };
            let sucio = self.bloques.get(&bloque).map(|b| b.sucio_desde.is_some()).unwrap_or(false);
            if sucio {
                let aparato = self.aparato.as_mut().ok_or_else(error_cerrado)?;
                let datos = self.bloques[&bloque].datos.clone();
                self.contadores.escrituras_aparato += 1;
                if let Err(e) = aparato.escribir(bloque, &datos) {
                    self.fallo = Some(e);
                    return Err(e);
                }
                self.contadores.escritos_aparato += 1;
                self.sucios -= 1;
            }
            self.lru.remove(&uso);
            self.bloques.remove(&bloque);
            self.contadores.desalojados += 1;
        }
        Ok(())
    }

    fn insertar(&mut self, numero: u64, datos: &[u8], sucio: bool) -> Result<(), ErrorBloques> {
        if let Some(b) = self.bloques.get_mut(&numero) {
            b.datos.copy_from_slice(datos);
            if sucio && b.sucio_desde.is_none() {
                b.sucio_desde = Some(monotonico());
                self.sucios += 1;
            }
            self.tocar(numero);
            return Ok(());
        }
        self.hacer_lugar()?;
        self.reloj += 1;
        let uso = self.reloj;
        self.lru.insert(uso, numero);
        self.bloques.insert(numero, Bloque { datos: datos.to_vec(), sucio_desde: if sucio { Some(monotonico()) } else { None }, uso });
        if sucio {
            self.sucios += 1;
        }
        Ok(())
    }
}

impl CacheBloques {
    /// Una caché sobre `aparato` que guarda hasta `maximo_bytes` de bloques.
    pub fn nueva(aparato: Box<dyn AparatoBloques>, maximo_bytes: usize) -> CacheBloques {
        let tamano = aparato.tamano_bloque();
        let cantidad = aparato.cantidad_bloques();
        let solo_lectura = aparato.solo_lectura();
        let identidad = aparato.identidad();
        let maximo = (maximo_bytes / tamano.max(1)).max(16);
        CacheBloques {
            interno: Rc::new(RefCell::new(Interno {
                aparato: Some(aparato),
                identidad,
                tamano,
                cantidad,
                solo_lectura,
                bloques: BTreeMap::new(),
                lru: BTreeMap::new(),
                reloj: 0,
                maximo,
                sucios: 0,
                contadores: ContadoresBloques::default(),
                fallo: None,
            })),
        }
    }

    pub fn contadores(&self) -> ContadoresBloques {
        self.interno.borrow().contadores
    }

    /// Bloques que hay ahora en la caché.
    pub fn en_cache(&self) -> usize {
        self.interno.borrow().bloques.len()
    }

    /// Bloques sucios (todavía no escritos en el aparato).
    pub fn sucios(&self) -> usize {
        self.interno.borrow().sucios
    }

    /// El fallo más reciente del aparato al escribir un bloque sucio, si lo
    /// hubo y no se limpió después con una escritura buena.
    pub fn ultimo_fallo(&self) -> Option<ErrorBloques> {
        self.interno.borrow().fallo
    }

    /// El instante (reloj monotónico, ns) en que está sucio el bloque sucio
    /// más viejo.
    pub fn sucio_mas_viejo(&self) -> Option<i64> {
        self.interno.borrow().bloques.values().filter_map(|b| b.sucio_desde).min()
    }

    /// Cambia el máximo de bloques (en bytes); si ahora sobra, desaloja.
    pub fn configurar_maximo(&self, maximo_bytes: usize) -> Result<(), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        i.maximo = (maximo_bytes / i.tamano.max(1)).max(16);
        i.hacer_lugar()?;
        // `hacer_lugar` deja `maximo - 1`; con lugar para el siguiente: aquí
        // solo hace falta que no pase del máximo.
        Ok(())
    }

    /// Lleva al aparato los bloques sucios desde hace al menos `desde_hace_ns`
    /// y, si escribió algo, vacía el aparato. Es la escritura diferida: no es
    /// una barrera del formato. Devuelve cuántos bloques escribió.
    pub fn escribir_viejos(&self, ahora: i64, desde_hace_ns: i64) -> Result<usize, ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        let n = i.escribir_sucios(&|d| ahora.saturating_sub(d) >= desde_hace_ns)?;
        if n > 0 {
            i.contadores.escritos_diferidos += n as u64;
            if let Some(a) = i.aparato.as_mut() {
                a.vaciar()?;
            }
            i.contadores.vaciados += 1;
        }
        Ok(n)
    }

    /// Suelta hasta `cuantos` bloques limpios, los menos usados (presión de
    /// memoria). Devuelve cuántos soltó.
    pub fn liberar_limpios(&self, cuantos: usize) -> usize {
        let mut i = self.interno.borrow_mut();
        let candidatos: Vec<(u64, u64)> = i
            .lru
            .iter()
            .filter(|(_, n)| i.bloques.get(n).map(|b| b.sucio_desde.is_none()).unwrap_or(false))
            .take(cuantos)
            .map(|(u, n)| (*u, *n))
            .collect();
        for (uso, bloque) in &candidatos {
            i.lru.remove(uso);
            i.bloques.remove(bloque);
        }
        i.contadores.liberados_por_presion += candidatos.len() as u64;
        candidatos.len()
    }

    /// Termina con la caché: la barrera final y devuelve el aparato. Si falla
    /// (algún bloque no se pudo escribir), devuelve el error y la caché sigue
    /// viva con sus bloques sucios.
    pub fn cerrar(&self) -> Result<Box<dyn AparatoBloques>, ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        i.escribir_sucios(&|_| true)?;
        if let Some(a) = i.aparato.as_mut() {
            a.vaciar()?;
        }
        i.contadores.vaciados += 1;
        i.bloques.clear();
        i.lru.clear();
        i.sucios = 0;
        i.aparato.take().ok_or_else(error_cerrado)
    }
}

impl AparatoBloques for CacheBloques {
    fn tamano_bloque(&self) -> usize {
        self.interno.borrow().tamano
    }

    fn cantidad_bloques(&self) -> u64 {
        self.interno.borrow().cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        let t = i.tamano;
        comprobar_pedido(t, i.cantidad, bloque, destino.len())?;
        if i.aparato.is_none() {
            return Err(error_cerrado());
        }
        let n = destino.len() / t;
        let mut k = 0usize;
        while k < n {
            let b = bloque + k as u64;
            if i.bloques.contains_key(&b) {
                destino[k * t..(k + 1) * t].copy_from_slice(&i.bloques[&b].datos);
                i.tocar(b);
                i.contadores.aciertos += 1;
                k += 1;
                continue;
            }
            // Un tramo de bloques que faltan, de una sola lectura.
            let mut fin = k + 1;
            while fin < n && !i.bloques.contains_key(&(bloque + fin as u64)) {
                fin += 1;
            }
            let aparato = i.aparato.as_mut().ok_or_else(error_cerrado)?;
            aparato.leer(b, &mut destino[k * t..fin * t])?;
            let traidos = (fin - k) as u64;
            i.contadores.lecturas_aparato += 1;
            i.contadores.leidos_aparato += traidos;
            i.contadores.fallos += traidos;
            for q in k..fin {
                let trozo = destino[q * t..(q + 1) * t].to_vec();
                i.insertar(bloque + q as u64, &trozo, false)?;
            }
            k = fin;
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        let t = i.tamano;
        if i.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(t, i.cantidad, bloque, origen.len())?;
        if i.aparato.is_none() {
            return Err(error_cerrado());
        }
        for k in 0..origen.len() / t {
            i.insertar(bloque + k as u64, &origen[k * t..(k + 1) * t], true)?;
        }
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        if i.aparato.is_none() {
            return Err(error_cerrado());
        }
        i.escribir_sucios(&|_| true)?;
        i.fallo = None;
        if let Some(a) = i.aparato.as_mut() {
            a.vaciar()?;
        }
        i.contadores.vaciados += 1;
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        self.interno.borrow().solo_lectura
    }

    fn identidad(&self) -> Option<u64> {
        self.interno.borrow().identidad
    }
}

/// Un aparato de bloques hecho de un objeto de memoria del núcleo: la imagen
/// de un volumen que un cliente le entregó al servicio. Lo que se escribe
/// queda en ese objeto de memoria (el cliente que conserve su manija lo ve).
/// Los códigos de `ErrorBloques::Aparato` son los números del `Error` del
/// núcleo (`Error as u64`).
pub struct AparatoMemoria {
    memoria: Memoria,
    tamano_bloque: usize,
    cantidad: u64,
    solo_lectura: bool,
}

impl AparatoMemoria {
    /// Un aparato sobre `memoria` con bloques de `tamano_bloque` bytes. Falla
    /// si el tamaño de bloque no es una potencia de dos de al menos 512 o si
    /// la memoria no mide ni un bloque.
    pub fn nuevo(memoria: Memoria, tamano_bloque: usize, solo_lectura: bool) -> Result<AparatoMemoria, Error> {
        if tamano_bloque < 512 || !tamano_bloque.is_power_of_two() {
            return Err(Error::ArgumentoInvalido);
        }
        let total = memoria.tamano()?;
        let cantidad = total / tamano_bloque as u64;
        if cantidad == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        Ok(AparatoMemoria { memoria, tamano_bloque, cantidad, solo_lectura })
    }
}

impl AparatoBloques for AparatoMemoria {
    fn tamano_bloque(&self) -> usize {
        self.tamano_bloque
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano_bloque, self.cantidad, bloque, destino.len())?;
        self.memoria.leer(bloque * self.tamano_bloque as u64, destino).map_err(|e| ErrorBloques::Aparato(e as u64))
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(self.tamano_bloque, self.cantidad, bloque, origen.len())?;
        self.memoria.escribir(bloque * self.tamano_bloque as u64, origen).map_err(|e| match e {
            Error::SinDerechos => ErrorBloques::SoloLectura,
            otro => ErrorBloques::Aparato(otro as u64),
        })
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}
