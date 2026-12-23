//! Caché de bloques con escritura diferida: una envoltura de un
//! `AparatoBloques` que va **debajo** de cada formato.
//!
//! El formato monta sobre un [`CacheBloques`] como si fuera el aparato:
//! - `leer` sirve de la caché lo que tiene y pide al aparato, en una sola
//!   lectura por tramo, lo que no tiene (y lo guarda).
//! - `escribir` deja los bloques en la caché marcados como sucios; no llega al
//!   aparato hasta que algo lo pida (ver abajo). Una lectura posterior ve lo
//!   escrito (contrato de `AparatoBloques`).
//! - `escribir_despues` deja los bloques sucios y **sin prisa**: el formato ya
//!   los tiene a salvo en su diario. La barrera no los espera y salen solos
//!   más tarde (`TARDANZA_NS`); reescritos mientras tanto, salen una sola vez.
//! - `vaciar` es la **barrera**: todo lo escrito antes, menos lo que va sin
//!   prisa, llega al aparato (los bloques sucios, juntos los contiguos en una
//!   escritura) y después se vacía el aparato. `asentar` lleva también lo que
//!   va sin prisa. Lo escrito antes de la barrera queda en el medio antes
//!   de que la barrera vuelva; lo escrito después no pudo adelantarse, porque
//!   el formato no escribe hasta que la barrera vuelve (el servicio atiende
//!   un volumen de a una operación).
//!
//! Los bloques sucios llegan al aparato por tres caminos, todos válidos para
//! un formato que solo supone orden en las barreras: `vaciar`; la falta de
//! lugar cuando la caché está llena; y la escritura diferida del servicio
//! (`escribir_hasta`, lo sucio desde antes de un instante, por partes). Los
//! tres escriben por tandas ordenadas y juntando los contiguos: un aparato
//! lento cobra por pedido y no por byte, así que nunca se escribe un bloque
//! suelto habiendo otros sucios que pueden ir con él (E-271). Un bloque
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
use alloc::collections::{BTreeMap, BTreeSet};
use core::cell::RefCell;

use biblioteca::tiempo::monotonico;
use biblioteca::{Error, Memoria};
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};

/// Código de `ErrorBloques::Aparato` cuando la caché ya se cerró.
pub const CODIGO_CERRADO: u64 = 0xC1E2_2AD0;
/// Bloques contiguos como mucho en una escritura al aparato.
pub const BLOQUES_POR_ESCRITURA: usize = 256;
/// Por falta de lugar se escribe, de una vez, esta parte de la caché (un
/// octavo).
const PARTE_POR_FALTA_DE_LUGAR: usize = 8;
/// Lo que dura, como mucho, escribir esa tanda; lo que falte sale en la
/// siguiente.
const TRAMO_POR_FALTA_DE_LUGAR_NS: i64 = 100_000_000;
/// Cuánto más espera lo que va sin prisa.
const TARDANZA_NS: i64 = 15_000_000_000;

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
    uso: u64,
}

#[derive(Clone, Copy)]
struct Sucio {
    /// Desde cuándo cuenta su plazo (reloj monotónico, ns); el de lo que va
    /// sin prisa está adelantado en `TARDANZA_NS`.
    desde: i64,
    sin_prisa: bool,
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
    sucios: BTreeMap<u64, Sucio>,
    /// Cuántos de los sucios van sin prisa.
    sin_prisa: usize,
    /// Los mismos, por antigüedad.
    antiguos: BTreeSet<(i64, u64)>,
    contadores: ContadoresBloques,
    fallo: Option<ErrorBloques>,
    /// Se le escribió algo al aparato desde su último `vaciar` (o no se sabe):
    /// sin nada escrito, vaciarlo otra vez solo cuesta (E-279).
    aparato_por_vaciar: bool,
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

    /// Un bloque que ya estaba sucio conserva su plazo, y la prisa si la tenía.
    fn ensuciar(&mut self, bloque: u64, sin_prisa: bool) {
        if let Some(s) = self.sucios.get(&bloque) {
            if sin_prisa || !s.sin_prisa {
                return;
            }
            self.limpiar(bloque);
        }
        let desde = monotonico().saturating_add(if sin_prisa { TARDANZA_NS } else { 0 });
        self.sucios.insert(bloque, Sucio { desde, sin_prisa });
        self.antiguos.insert((desde, bloque));
        self.sin_prisa += usize::from(sin_prisa);
    }

    fn limpiar(&mut self, bloque: u64) {
        if let Some(s) = self.sucios.remove(&bloque) {
            self.antiguos.remove(&(s.desde, bloque));
            self.sin_prisa -= usize::from(s.sin_prisa);
        }
    }

    /// Escribe en el aparato los bloques sucios de `elegidos` (en orden de
    /// número), juntando los contiguos, hasta el instante `fin` (el primer
    /// tramo se escribe siempre). Devuelve cuántos escribió. Ante un fallo se
    /// detiene: lo que ya escribió queda limpio, el resto sigue sucio.
    fn escribir_elegidos(&mut self, elegidos: &[u64], fin: i64) -> Result<usize, ErrorBloques> {
        let tamano = self.tamano;
        let mut i = 0usize;
        while i < elegidos.len() && (i == 0 || fin == i64::MAX || monotonico() < fin) {
            let inicio = elegidos[i];
            let mut j = i + 1;
            while j < elegidos.len() && j - i < BLOQUES_POR_ESCRITURA && elegidos[j] == elegidos[j - 1] + 1 {
                j += 1;
            }
            let n = j - i;
            let mut buf = Vec::with_capacity(n * tamano);
            for bloque in &elegidos[i..j] {
                buf.extend_from_slice(&self.bloques[bloque].datos);
            }
            let aparato = self.aparato.as_mut().ok_or_else(error_cerrado)?;
            self.contadores.escrituras_aparato += 1;
            self.aparato_por_vaciar = true;
            if let Err(e) = aparato.escribir(inicio, &buf) {
                self.fallo = Some(e);
                return Err(e);
            }
            self.contadores.escritos_aparato += n as u64;
            for bloque in &elegidos[i..j] {
                self.limpiar(*bloque);
            }
            i = j;
        }
        Ok(i)
    }

    /// Escribe en el aparato todos los bloques sucios; los que van sin prisa,
    /// solo con `tambien_sin_prisa`.
    fn escribir_todos(&mut self, tambien_sin_prisa: bool) -> Result<(), ErrorBloques> {
        let elegidos: Vec<u64> =
            self.sucios.iter().filter(|(_, s)| tambien_sin_prisa || !s.sin_prisa).map(|(n, _)| *n).collect();
        self.escribir_elegidos(&elegidos, i64::MAX).map(|_| ())
    }

    fn vaciar(&mut self, tambien_sin_prisa: bool) -> Result<(), ErrorBloques> {
        if self.aparato.is_none() {
            return Err(error_cerrado());
        }
        self.escribir_todos(tambien_sin_prisa)?;
        self.fallo = None;
        self.vaciar_aparato()
    }

    fn vaciar_aparato(&mut self) -> Result<(), ErrorBloques> {
        if self.aparato_por_vaciar
            && let Some(a) = self.aparato.as_mut()
        {
            a.vaciar()?;
            self.aparato_por_vaciar = false;
        }
        self.contadores.vaciados += 1;
        Ok(())
    }

    /// Hace lugar para un bloque más: saca el menos usado. Si estaba sucio,
    /// lo escribe junto con una tanda de los sucios menos usados que le
    /// siguen: los próximos en salir ya estarán limpios.
    fn hacer_lugar(&mut self) -> Result<(), ErrorBloques> {
        while self.bloques.len() >= self.maximo.max(1) {
            let Some((&uso, &bloque)) = self.lru.iter().next() else { return Ok(()) };
            if self.sucios.contains_key(&bloque) {
                let tanda = (self.maximo / PARTE_POR_FALTA_DE_LUGAR).max(1);
                let mut elegidos: Vec<u64> =
                    self.lru.values().copied().filter(|n| self.sucios.contains_key(n)).take(tanda).collect();
                elegidos.sort_unstable();
                // Desde el que tiene que salir: es el que se escribe seguro.
                let desde = elegidos.partition_point(|n| *n < bloque);
                self.escribir_elegidos(&elegidos[desde..], monotonico().saturating_add(TRAMO_POR_FALTA_DE_LUGAR_NS))?;
            }
            self.lru.remove(&uso);
            self.bloques.remove(&bloque);
            self.contadores.desalojados += 1;
        }
        Ok(())
    }

    fn insertar(&mut self, numero: u64, datos: &[u8]) -> Result<(), ErrorBloques> {
        if let Some(b) = self.bloques.get_mut(&numero) {
            b.datos.copy_from_slice(datos);
            self.tocar(numero);
        } else {
            self.hacer_lugar()?;
            self.reloj += 1;
            let uso = self.reloj;
            self.lru.insert(uso, numero);
            self.bloques.insert(numero, Bloque { datos: datos.to_vec(), uso });
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8], sin_prisa: bool) -> Result<(), ErrorBloques> {
        let t = self.tamano;
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(t, self.cantidad, bloque, origen.len())?;
        if self.aparato.is_none() {
            return Err(error_cerrado());
        }
        for (n, datos) in (bloque..).zip(origen.chunks_exact(t)) {
            self.insertar(n, datos)?;
            self.ensuciar(n, sin_prisa);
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
                sucios: BTreeMap::new(),
                sin_prisa: 0,
                antiguos: BTreeSet::new(),
                contadores: ContadoresBloques::default(),
                fallo: None,
                aparato_por_vaciar: true,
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
        self.interno.borrow().sucios.len()
    }

    /// Bloques sucios que la próxima barrera tiene que llevar al aparato.
    pub fn con_prisa(&self) -> usize {
        let i = self.interno.borrow();
        i.sucios.len() - i.sin_prisa
    }

    /// El fallo más reciente del aparato al escribir un bloque sucio, si lo
    /// hubo y no se limpió después con una escritura buena.
    pub fn ultimo_fallo(&self) -> Option<ErrorBloques> {
        self.interno.borrow().fallo
    }

    /// El instante (reloj monotónico, ns) desde el que cuenta el plazo del
    /// bloque sucio más viejo; el de lo que va sin prisa puede no haber llegado.
    pub fn sucio_mas_viejo(&self) -> Option<i64> {
        self.interno.borrow().antiguos.first().map(|(desde, _)| *desde)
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

    /// Lleva al aparato, hasta el instante `fin`, a lo más `maximo` bloques de
    /// los sucios desde el instante `limite` o antes, los más viejos primero.
    /// Se mide en tiempo porque lo que tarda un bloque salteado en un medio
    /// lento va de milésimas a segundos (E-276). Es la escritura diferida: no
    /// es una barrera del formato ni vacía el aparato (`vaciar_aparato`).
    /// Devuelve cuántos escribió y si puede quedar alguno tan viejo.
    pub fn escribir_hasta(&self, limite: i64, maximo: usize, fin: i64) -> Result<(usize, bool), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        let mut elegidos: Vec<u64> =
            i.antiguos.iter().take_while(|(desde, _)| *desde <= limite).take(maximo).map(|(_, n)| *n).collect();
        elegidos.sort_unstable();
        let escritos = i.escribir_elegidos(&elegidos, fin)?;
        i.contadores.escritos_diferidos += escritos as u64;
        Ok((escritos, escritos < elegidos.len() || elegidos.len() == maximo))
    }

    /// Vacía el aparato: lo que ya se le escribió queda en el medio.
    pub fn vaciar_aparato(&self) -> Result<(), ErrorBloques> {
        self.interno.borrow_mut().vaciar_aparato()
    }

    /// Suelta hasta `cuantos` bloques limpios, los menos usados (presión de
    /// memoria). Devuelve cuántos soltó.
    pub fn liberar_limpios(&self, cuantos: usize) -> usize {
        let mut i = self.interno.borrow_mut();
        let candidatos: Vec<(u64, u64)> = i
            .lru
            .iter()
            .filter(|(_, n)| !i.sucios.contains_key(n))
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
        i.vaciar(true)?;
        i.bloques.clear();
        i.lru.clear();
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
                i.insertar(bloque + q as u64, &trozo)?;
            }
            k = fin;
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.interno.borrow_mut().escribir(bloque, origen, false)
    }

    fn escribir_despues(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.interno.borrow_mut().escribir(bloque, origen, true)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.interno.borrow_mut().vaciar(false)
    }

    fn asentar(&mut self) -> Result<(), ErrorBloques> {
        self.interno.borrow_mut().vaciar(true)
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
