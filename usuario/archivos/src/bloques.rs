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
//! (`escribir_hasta` y `escribir_de_fondo`, lo sucio desde antes de un
//! instante, por partes). Los tres escriben por tandas ordenadas y juntando los contiguos: un aparato
//! lento cobra por pedido y no por byte, así que nunca se escribe un bloque
//! suelto habiendo otros sucios que pueden ir con él (E-271). Un bloque
//! sucio nunca se pierde: si el aparato falla al escribirlo, queda sucio, el
//! error se guarda (`ultimo_fallo`) y se devuelve a quien pidió la barrera.
//!
//! El mismo `CacheBloques` es un manejador (`Clone`) de una misma caché:
//! el formato monta con una copia y el servicio guarda otra para vaciar,
//! medir y soltar bloques limpios bajo presión de memoria. Corre en un solo
//! hilo (el del servicio).
//!
//! # Cuadros
//! Los bloques se guardan juntos en cuadros de una página, con una marca por
//! bloque de lo que está, lo que está sucio y lo que se está escribiendo. Lo
//! limpio que se leyó una sola vez sale antes que lo que se volvió a pedir: los
//! datos de los archivos pasan por aquí una vez (después los tiene la caché de
//! páginas) y no echan a los metadatos.
//!
//! # Escritura de fondo
//! Con un escritor (`poner_escritor`), `escribir_de_fondo` entrega bloques
//! sucios a otro hilo y vuelve en el acto; mientras tanto están «en vuelo»:
//! siguen en la caché y no salen de ella. Lo que se reescribe en vuelo queda
//! sucio otra vez. Nada más escribe ni vacía el aparato con algo en vuelo:
//! la barrera, la falta de lugar y `escribir_hasta` lo esperan antes. Lo que el
//! escritor no llegó a escribir vuelve a quedar sucio con el plazo y la prisa
//! que tenía, y mientras haya un fallo sin resolver no se escribe de fondo: lo
//! encuentra, y lo dice, quien escribe esperando.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::collections::{BTreeMap, BTreeSet};
use core::cell::RefCell;

use biblioteca::memoria::TAMANO_PAGINA;
use biblioteca::tiempo::monotonico;
use biblioteca::{Error, Memoria, Puerto};
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};

use crate::escritor::{Escritor, Espera};
use crate::marcos::{Enlaces, Lista, Marcos};

/// Código de `ErrorBloques::Aparato` cuando la caché ya se cerró.
pub const CODIGO_CERRADO: u64 = 0xC1E2_2AD0;
/// Bytes contiguos como mucho en una escritura al aparato.
pub const BYTES_POR_ESCRITURA: usize = 256 * 1024;
/// Bytes que se le dan al escritor de una vez: lo que una barrera puede tener
/// que esperar.
const BYTES_DE_FONDO: usize = 1024 * 1024;
/// Bytes sucios como mucho, y nunca más de la mitad de la caché.
const MAXIMO_SUCIO: usize = 64 * 1024 * 1024;
/// Por falta de lugar se escribe, de una vez, esta parte de lo sucio (un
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

/// Lo que hay en un marco: bloques seguidos, con un bit por bloque en cada
/// máscara.
#[derive(Clone, Copy, Default)]
struct Cuadro {
    /// Número del primer bloque entre los bloques por cuadro.
    numero: u64,
    /// Los que tienen contenido.
    validos: u8,
    /// Los sucios que lleva la próxima barrera.
    prisa: u8,
    /// Los sucios que van sin prisa.
    tarde: u8,
    /// Los que está escribiendo el escritor.
    vuelo: u8,
    /// Se volvió a pedir después de leerse.
    repetido: bool,
    /// Desde cuándo cuenta el plazo de `prisa` (reloj monotónico, ns). Los
    /// bloques de un cuadro comparten el del que se ensució primero.
    desde: i64,
    /// Lo mismo para `tarde`, adelantado en `TARDANZA_NS`.
    desde_tarde: i64,
}

impl Cuadro {
    fn se_puede_soltar(&self) -> bool {
        self.prisa | self.tarde | self.vuelo == 0
    }
}

/// Un bloque que tiene el escritor, con lo que hace falta para volver a
/// ensuciarlo si no lo escribió.
struct EnVuelo {
    bloque: u64,
    sin_prisa: bool,
    desde: i64,
}

struct Vuelo {
    bloques: Vec<EnVuelo>,
    /// Bloques de cada tramo, en el orden en que se escriben.
    tramos: Vec<usize>,
    /// Lo pidió la escritura diferida.
    diferido: bool,
}

struct Interno {
    aparato: Option<Box<dyn AparatoBloques>>,
    /// La identidad del aparato de debajo (`AparatoBloques::identidad`).
    identidad: Option<u64>,
    tamano: usize,
    /// Bloques por cuadro: una potencia de dos, a lo más 8.
    por_cuadro: usize,
    cantidad: u64,
    solo_lectura: bool,
    marcos: Marcos,
    /// Por número de marco.
    cuadros: Vec<Cuadro>,
    /// Número de cuadro → marco.
    indice: BTreeMap<u64, u32>,
    enlaces: Enlaces,
    /// Cuadros limpios que se leyeron una vez.
    de_paso: Lista,
    /// Cuadros limpios que se volvieron a pedir.
    repetidos: Lista,
    /// Cuadros como mucho.
    maximo: usize,
    maximo_bytes: usize,
    /// Bloques con contenido.
    presentes: usize,
    con_prisa: usize,
    sin_prisa: usize,
    /// Los cuadros sucios por antigüedad; `true` es la parte que va sin prisa.
    antiguos: BTreeSet<(i64, u32, bool)>,
    contadores: ContadoresBloques,
    fallo: Option<ErrorBloques>,
    /// Se le escribió algo al aparato desde su último `vaciar` (o no se sabe):
    /// sin nada escrito, vaciarlo otra vez solo cuesta (E-279).
    aparato_por_vaciar: bool,
    escritor: Option<Escritor>,
    vuelo: Option<Vuelo>,
    /// Donde se juntan los bloques de una escritura.
    trabajo: Vec<u8>,
}

/// Una caché de bloques sobre un aparato. Ver el módulo.
#[derive(Clone)]
pub struct CacheBloques {
    interno: Rc<RefCell<Interno>>,
}

fn error_cerrado() -> ErrorBloques {
    ErrorBloques::Aparato(CODIGO_CERRADO)
}

/// `n` bits desde el `posicion`.
fn mascara(posicion: usize, n: usize) -> u8 {
    (((1u16 << n) - 1) << posicion) as u8
}

impl Interno {
    /// El cuadro de un bloque y su posición en él.
    fn lugar(&self, bloque: u64) -> (u64, usize) {
        (bloque >> self.por_cuadro.trailing_zeros(), bloque as usize & (self.por_cuadro - 1))
    }

    /// El marco de un bloque y su bit, si su cuadro está.
    fn marco_de(&self, bloque: u64) -> Option<(u32, u8)> {
        let (numero, posicion) = self.lugar(bloque);
        self.indice.get(&numero).map(|m| (*m, mascara(posicion, 1)))
    }

    fn sucios(&self) -> usize {
        self.con_prisa + self.sin_prisa
    }

    /// Cambia lo sucio y lo que está en vuelo de un cuadro y pone al día las
    /// cuentas, el orden por antigüedad y las listas. Los instantes son para lo
    /// que no tenía nada sucio de su clase; si ya tenía, sigue con el suyo.
    fn marcar(&mut self, marco: u32, nuevo: (u8, u8, u8), desde: i64, desde_tarde: i64) {
        let c = &mut self.cuadros[marco as usize];
        let antes = *c;
        (c.prisa, c.tarde, c.vuelo) = nuevo;
        if antes.prisa == 0 && c.prisa != 0 {
            c.desde = desde;
            self.antiguos.insert((desde, marco, false));
        } else if antes.prisa != 0 && c.prisa == 0 {
            self.antiguos.remove(&(antes.desde, marco, false));
        }
        if antes.tarde == 0 && c.tarde != 0 {
            c.desde_tarde = desde_tarde;
            self.antiguos.insert((desde_tarde, marco, true));
        } else if antes.tarde != 0 && c.tarde == 0 {
            self.antiguos.remove(&(antes.desde_tarde, marco, true));
        }
        let ahora = *c;
        self.con_prisa = self.con_prisa + ahora.prisa.count_ones() as usize - antes.prisa.count_ones() as usize;
        self.sin_prisa = self.sin_prisa + ahora.tarde.count_ones() as usize - antes.tarde.count_ones() as usize;
        let lista = if ahora.repetido { &mut self.repetidos } else { &mut self.de_paso };
        match (antes.se_puede_soltar(), ahora.se_puede_soltar()) {
            (true, false) => lista.quitar(&mut self.enlaces, marco),
            (false, true) => lista.poner(&mut self.enlaces, marco),
            _ => {}
        }
    }

    /// Se volvió a pedir algo del cuadro.
    fn usar(&mut self, marco: u32) {
        let c = &mut self.cuadros[marco as usize];
        let antes = core::mem::replace(&mut c.repetido, true);
        if c.se_puede_soltar() {
            let lista = if antes { &mut self.repetidos } else { &mut self.de_paso };
            lista.quitar(&mut self.enlaces, marco);
            self.repetidos.poner(&mut self.enlaces, marco);
        }
    }

    /// Un bloque que ya estaba sucio conserva su plazo, y la prisa si la tenía.
    fn ensuciar(&mut self, marco: u32, bits: u8, sin_prisa: bool) {
        let c = self.cuadros[marco as usize];
        let ahora = monotonico();
        let nuevo = if sin_prisa {
            (c.prisa, c.tarde | bits & !c.prisa, c.vuelo)
        } else {
            (c.prisa | bits, c.tarde & !bits, c.vuelo)
        };
        self.marcar(marco, nuevo, ahora, ahora.saturating_add(TARDANZA_NS));
    }

    fn limpiar(&mut self, bloque: u64) {
        if let Some((marco, bit)) = self.marco_de(bloque) {
            let c = self.cuadros[marco as usize];
            self.marcar(marco, (c.prisa & !bit, c.tarde & !bit, c.vuelo), 0, 0);
        }
    }

    /// Los bloques sucios desde el instante `limite` o antes, los más viejos
    /// primero, hasta juntar `maximo`; quedan en orden de número. Los que van
    /// sin prisa, solo con `tambien_sin_prisa`.
    fn elegir(&self, limite: i64, maximo: usize, tambien_sin_prisa: bool) -> Vec<u64> {
        let mut elegidos = Vec::new();
        for &(_, marco, tarde) in self.antiguos.iter().take_while(|a| a.0 <= limite) {
            if elegidos.len() >= maximo {
                break;
            }
            if tarde && !tambien_sin_prisa {
                continue;
            }
            let c = &self.cuadros[marco as usize];
            let bits = if tarde { c.tarde } else { c.prisa };
            let primero = c.numero << self.por_cuadro.trailing_zeros();
            elegidos.extend((0..self.por_cuadro).filter(|k| bits & mascara(*k, 1) != 0).map(|k| primero + k as u64));
        }
        elegidos.sort_unstable();
        elegidos
    }

    /// Cuántos de los primeros `elegidos` van juntos en una escritura.
    fn seguidos(&self, elegidos: &[u64]) -> usize {
        let maximo = (BYTES_POR_ESCRITURA / self.tamano).max(1).min(elegidos.len());
        let mut n = 1;
        while n < maximo && elegidos[n] == elegidos[n - 1] + 1 {
            n += 1;
        }
        n
    }

    /// Agrega a `destino` el contenido de unos bloques sucios.
    fn copiar(&self, bloques: &[u64], destino: &mut Vec<u8>) {
        for bloque in bloques {
            let (numero, posicion) = self.lugar(*bloque);
            let datos = self.marcos.datos(self.indice[&numero]);
            destino.extend_from_slice(&datos[posicion * self.tamano..(posicion + 1) * self.tamano]);
        }
    }

    /// Escribe en el aparato los bloques sucios de `elegidos` (en orden de
    /// número), juntando los contiguos, hasta el instante `fin` (el primer
    /// tramo se escribe siempre). Devuelve cuántos escribió. Ante un fallo se
    /// detiene: lo que ya escribió queda limpio, el resto sigue sucio. No puede
    /// haber nada en vuelo.
    fn escribir_elegidos(&mut self, elegidos: &[u64], fin: i64) -> Result<usize, ErrorBloques> {
        let mut i = 0usize;
        while i < elegidos.len() && (i == 0 || fin == i64::MAX || monotonico() < fin) {
            let tramo = &elegidos[i..i + self.seguidos(&elegidos[i..])];
            let mut buf = core::mem::take(&mut self.trabajo);
            buf.clear();
            self.copiar(tramo, &mut buf);
            let aparato = self.aparato.as_mut().ok_or_else(error_cerrado)?;
            self.contadores.escrituras_aparato += 1;
            self.aparato_por_vaciar = true;
            let resultado = aparato.escribir(tramo[0], &buf);
            self.trabajo = buf;
            if let Err(e) = resultado {
                self.fallo = Some(e);
                return Err(e);
            }
            self.contadores.escritos_aparato += tramo.len() as u64;
            for bloque in tramo {
                self.limpiar(*bloque);
            }
            i += tramo.len();
        }
        Ok(i)
    }

    /// Escribe en el aparato todos los bloques sucios; los que van sin prisa,
    /// solo con `tambien_sin_prisa`.
    fn escribir_todos(&mut self, tambien_sin_prisa: bool) -> Result<(), ErrorBloques> {
        let elegidos = self.elegir(i64::MAX, usize::MAX, tambien_sin_prisa);
        self.escribir_elegidos(&elegidos, i64::MAX).map(|_| ())
    }

    fn vaciar(&mut self, tambien_sin_prisa: bool) -> Result<(), ErrorBloques> {
        if self.aparato.is_none() {
            return Err(error_cerrado());
        }
        self.recoger(Espera::Cortar);
        self.escribir_todos(tambien_sin_prisa)?;
        self.fallo = None;
        self.vaciar_aparato()
    }

    fn vaciar_aparato(&mut self) -> Result<(), ErrorBloques> {
        self.recoger(Espera::Cortar);
        if self.aparato_por_vaciar
            && let Some(a) = self.aparato.as_mut()
        {
            a.vaciar()?;
            self.aparato_por_vaciar = false;
        }
        self.contadores.vaciados += 1;
        Ok(())
    }

    // ---- Escritura de fondo ----------------------------------------------

    fn escribir_de_fondo(&mut self, limite: i64, tambien_sin_prisa: bool) -> bool {
        if self.vuelo.is_some() || self.fallo.is_some() || self.escritor.is_none() {
            return false;
        }
        let elegidos = self.elegir(limite, (BYTES_DE_FONDO / self.tamano).max(1), tambien_sin_prisa);
        if elegidos.is_empty() {
            return false;
        }
        let mut vuelo = Vuelo { bloques: Vec::with_capacity(elegidos.len()), tramos: Vec::new(), diferido: tambien_sin_prisa };
        let mut encargo = Vec::new();
        let mut i = 0usize;
        while i < elegidos.len() {
            let tramo = &elegidos[i..i + self.seguidos(&elegidos[i..])];
            let mut datos = Vec::with_capacity(tramo.len() * self.tamano);
            self.copiar(tramo, &mut datos);
            encargo.push((tramo[0], datos));
            vuelo.tramos.push(tramo.len());
            for &bloque in tramo {
                let Some((marco, bit)) = self.marco_de(bloque) else { continue };
                let c = self.cuadros[marco as usize];
                let sin_prisa = c.prisa & bit == 0;
                vuelo.bloques.push(EnVuelo { bloque, sin_prisa, desde: if sin_prisa { c.desde_tarde } else { c.desde } });
                self.marcar(marco, (c.prisa & !bit, c.tarde & !bit, c.vuelo | bit), 0, 0);
            }
            i += tramo.len();
        }
        self.vuelo = Some(vuelo);
        self.aparato_por_vaciar = true;
        if let Some(e) = &self.escritor {
            e.encargar(encargo);
        }
        true
    }

    /// Pone al día lo que estaba en vuelo si el escritor terminó. Si se espera,
    /// después no queda nada en vuelo.
    fn recoger(&mut self, espera: Espera) {
        if self.vuelo.is_none() {
            return;
        }
        let Some((tramos, fallo)) = self.escritor.as_ref().and_then(|e| e.recoger(espera)) else { return };
        let Some(vuelo) = self.vuelo.take() else { return };
        let escritos: usize = vuelo.tramos[..tramos].iter().sum();
        self.contadores.escrituras_aparato += (tramos + usize::from(fallo.is_some())) as u64;
        self.contadores.escritos_aparato += escritos as u64;
        if vuelo.diferido {
            self.contadores.escritos_diferidos += escritos as u64;
        }
        for (k, b) in vuelo.bloques.iter().enumerate() {
            let Some((marco, bit)) = self.marco_de(b.bloque) else { continue };
            let c = self.cuadros[marco as usize];
            let vuelo = c.vuelo & !bit;
            // Lo no escrito que se reescribió entre tanto conserva la prisa que
            // tenía, como todo lo que ya estaba sucio.
            let nuevo = if k < escritos {
                (c.prisa, c.tarde, vuelo)
            } else if b.sin_prisa {
                (c.prisa, c.tarde | bit & !c.prisa, vuelo)
            } else {
                (c.prisa | bit, c.tarde & !bit, vuelo)
            };
            self.marcar(marco, nuevo, b.desde, b.desde);
        }
        if fallo.is_some() {
            self.fallo = fallo;
        }
    }

    // ---- Lugar -----------------------------------------------------------

    /// Saca el cuadro limpio menos usado y dice cuántos bloques tenía. Los que
    /// se leyeron una vez salen primero, mientras sean más de un cuarto.
    fn sacar_limpio(&mut self) -> Option<usize> {
        let de_paso = self.de_paso.primero();
        let repetido = self.repetidos.primero();
        let marco = if self.de_paso.largo() * 4 > self.indice.len() { de_paso.or(repetido) } else { repetido.or(de_paso) }?;
        let c = self.cuadros[marco as usize];
        let lista = if c.repetido { &mut self.repetidos } else { &mut self.de_paso };
        lista.quitar(&mut self.enlaces, marco);
        self.indice.remove(&c.numero);
        self.marcos.soltar(marco);
        let bloques = c.validos.count_ones() as usize;
        self.presentes -= bloques;
        Some(bloques)
    }

    /// Escribe una tanda de lo que lleva más tiempo sucio. Devuelve cuántos
    /// bloques.
    fn escribir_tanda(&mut self) -> Result<usize, ErrorBloques> {
        let tanda = (self.sucios() / PARTE_POR_FALTA_DE_LUGAR).max(1);
        let elegidos = self.elegir(i64::MAX, tanda, true);
        self.escribir_elegidos(&elegidos, monotonico().saturating_add(TRAMO_POR_FALTA_DE_LUGAR_NS))
    }

    /// Hace lugar para un cuadro más: saca el limpio menos usado, y si no hay
    /// ninguno escribe una tanda de los sucios.
    fn hacer_lugar(&mut self) -> Result<(), ErrorBloques> {
        while self.indice.len() >= self.maximo {
            if let Some(bloques) = self.sacar_limpio() {
                self.contadores.desalojados += bloques as u64;
            } else if self.vuelo.is_some() {
                self.recoger(Espera::Cortar);
            } else if self.escribir_tanda()? == 0 {
                break;
            }
        }
        Ok(())
    }

    /// Guarda bloques seguidos que se leyeron (`sucio` es `None`) o que se
    /// escriben (si van sin prisa).
    fn guardar(&mut self, bloque: u64, datos: &[u8], sucio: Option<bool>) -> Result<(), ErrorBloques> {
        let t = self.tamano;
        let n = datos.len() / t;
        let mut k = 0usize;
        while k < n {
            let (numero, posicion) = self.lugar(bloque + k as u64);
            let cuantos = (self.por_cuadro - posicion).min(n - k);
            let marco = match self.indice.get(&numero) {
                Some(m) => *m,
                None => self.agregar(numero)?,
            };
            self.marcos.datos_mut(marco)[posicion * t..(posicion + cuantos) * t].copy_from_slice(&datos[k * t..(k + cuantos) * t]);
            let bits = mascara(posicion, cuantos);
            let c = &mut self.cuadros[marco as usize];
            self.presentes += (bits & !c.validos).count_ones() as usize;
            c.validos |= bits;
            if let Some(sin_prisa) = sucio {
                self.ensuciar(marco, bits, sin_prisa);
            }
            k += cuantos;
        }
        Ok(())
    }

    /// Un cuadro nuevo, limpio y sin ningún bloque todavía.
    fn agregar(&mut self, numero: u64) -> Result<u32, ErrorBloques> {
        self.hacer_lugar()?;
        let marco = self.marcos.tomar();
        let cuadro = Cuadro { numero, ..Cuadro::default() };
        match self.cuadros.get_mut(marco as usize) {
            Some(c) => *c = cuadro,
            None => self.cuadros.push(cuadro),
        }
        self.indice.insert(numero, marco);
        self.de_paso.poner(&mut self.enlaces, marco);
        Ok(marco)
    }

    /// Cuántos bloques seguidos desde `bloque` no están, hasta `maximo`.
    fn faltan(&self, bloque: u64, maximo: usize) -> usize {
        let mut n = 0usize;
        while n < maximo {
            let (numero, posicion) = self.lugar(bloque + n as u64);
            let validos = self.indice.get(&numero).map_or(0, |m| self.cuadros[*m as usize].validos) >> posicion;
            if validos != 0 {
                n += validos.trailing_zeros() as usize;
                break;
            }
            n += self.por_cuadro - posicion;
        }
        n.min(maximo)
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let t = self.tamano;
        comprobar_pedido(t, self.cantidad, bloque, destino.len())?;
        if self.aparato.is_none() {
            return Err(error_cerrado());
        }
        let n = destino.len() / t;
        let mut k = 0usize;
        while k < n {
            let b = bloque + k as u64;
            // Un tramo de bloques que faltan, de una sola lectura.
            let faltan = self.faltan(b, n - k);
            if faltan > 0 {
                let trozo = &mut destino[k * t..(k + faltan) * t];
                self.aparato.as_mut().ok_or_else(error_cerrado)?.leer(b, trozo)?;
                self.contadores.lecturas_aparato += 1;
                self.contadores.leidos_aparato += faltan as u64;
                self.contadores.fallos += faltan as u64;
                self.guardar(b, trozo, None)?;
                k += faltan;
                continue;
            }
            let (numero, posicion) = self.lugar(b);
            let marco = self.indice[&numero];
            let seguidos = (self.cuadros[marco as usize].validos >> posicion).trailing_ones() as usize;
            let cuantos = seguidos.min(n - k);
            destino[k * t..(k + cuantos) * t].copy_from_slice(&self.marcos.datos(marco)[posicion * t..(posicion + cuantos) * t]);
            self.usar(marco);
            self.contadores.aciertos += cuantos as u64;
            k += cuantos;
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8], sin_prisa: bool) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(self.tamano, self.cantidad, bloque, origen.len())?;
        if self.aparato.is_none() {
            return Err(error_cerrado());
        }
        if self.sucios() * self.tamano >= MAXIMO_SUCIO.min(self.maximo_bytes / 2) {
            self.recoger(Espera::Cortar);
            self.escribir_tanda()?;
        }
        self.guardar(bloque, origen, Some(sin_prisa))
    }

    fn poner_maximo(&mut self, maximo_bytes: usize) {
        self.maximo = (maximo_bytes / (self.por_cuadro * self.tamano)).max(16);
        self.maximo_bytes = self.maximo * self.por_cuadro * self.tamano;
    }
}

impl CacheBloques {
    /// Una caché sobre `aparato` que guarda hasta `maximo_bytes` de bloques.
    pub fn nueva(aparato: Box<dyn AparatoBloques>, maximo_bytes: usize) -> CacheBloques {
        let tamano = aparato.tamano_bloque().max(1);
        let cantidad = aparato.cantidad_bloques();
        let solo_lectura = aparato.solo_lectura();
        let identidad = aparato.identidad();
        let por_cuadro = if tamano.is_power_of_two() { (TAMANO_PAGINA / tamano).clamp(1, 8) } else { 1 };
        let mut interno = Interno {
            aparato: Some(aparato),
            identidad,
            tamano,
            por_cuadro,
            cantidad,
            solo_lectura,
            marcos: Marcos::nuevo(por_cuadro * tamano),
            cuadros: Vec::new(),
            indice: BTreeMap::new(),
            enlaces: Enlaces::default(),
            de_paso: Lista::nueva(),
            repetidos: Lista::nueva(),
            maximo: 0,
            maximo_bytes: 0,
            presentes: 0,
            con_prisa: 0,
            sin_prisa: 0,
            antiguos: BTreeSet::new(),
            contadores: ContadoresBloques::default(),
            fallo: None,
            aparato_por_vaciar: true,
            escritor: None,
            vuelo: None,
            trabajo: Vec::new(),
        };
        interno.poner_maximo(maximo_bytes);
        CacheBloques { interno: Rc::new(RefCell::new(interno)) }
    }

    /// Desde ahora se puede escribir de fondo por `aparato`, que es el mismo
    /// aparato por otra conexión. Cada vez que el escritor termina encola en
    /// `puerto` un paquete con `clave`.
    pub(crate) fn poner_escritor(
        &self,
        aparato: Box<dyn AparatoBloques + Send>,
        puerto: Arc<Puerto>,
        clave: u64,
    ) -> Result<(), Error> {
        let escritor = Escritor::nuevo(aparato, puerto, clave)?;
        self.interno.borrow_mut().escritor = Some(escritor);
        Ok(())
    }

    pub fn contadores(&self) -> ContadoresBloques {
        self.interno.borrow().contadores
    }

    /// Bloques que hay ahora en la caché.
    pub fn en_cache(&self) -> usize {
        self.interno.borrow().presentes
    }

    /// Bloques sucios (todavía no escritos en el aparato).
    pub fn sucios(&self) -> usize {
        let i = self.interno.borrow();
        i.sucios() + i.vuelo.as_ref().map_or(0, |v| v.bloques.len())
    }

    /// Bloques sucios que la próxima barrera tiene que llevar al aparato, sin
    /// contar los que ya se están escribiendo.
    pub fn con_prisa(&self) -> usize {
        self.interno.borrow().con_prisa
    }

    /// El fallo más reciente del aparato al escribir un bloque sucio, si lo
    /// hubo y no se limpió después con una escritura buena.
    pub fn ultimo_fallo(&self) -> Option<ErrorBloques> {
        self.interno.borrow().fallo
    }

    /// El instante (reloj monotónico, ns) desde el que cuenta el plazo del
    /// bloque sucio más viejo; el de lo que va sin prisa puede no haber llegado.
    pub fn sucio_mas_viejo(&self) -> Option<i64> {
        self.interno.borrow().antiguos.first().map(|(desde, ..)| *desde)
    }

    /// Cambia el máximo de bloques (en bytes); si ahora sobra, desaloja.
    pub fn configurar_maximo(&self, maximo_bytes: usize) -> Result<(), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        i.poner_maximo(maximo_bytes);
        // `hacer_lugar` deja `maximo - 1`; con lugar para el siguiente: aquí
        // solo hace falta que no pase del máximo.
        i.hacer_lugar()
    }

    /// Lleva al aparato, hasta el instante `fin`, unos `maximo` bloques de los
    /// sucios desde el instante `limite` o antes, los más viejos primero.
    /// Se mide en tiempo porque lo que tarda un bloque salteado en un medio
    /// lento va de milésimas a segundos (E-276). Es la escritura diferida: no
    /// es una barrera del formato ni vacía el aparato (`vaciar_aparato`).
    /// Devuelve cuántos escribió y si puede quedar alguno tan viejo.
    pub fn escribir_hasta(&self, limite: i64, maximo: usize, fin: i64) -> Result<(usize, bool), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        i.recoger(Espera::Cortar);
        let elegidos = i.elegir(limite, maximo, true);
        let escritos = i.escribir_elegidos(&elegidos, fin)?;
        i.contadores.escritos_diferidos += escritos as u64;
        Ok((escritos, escritos < elegidos.len() || elegidos.len() >= maximo))
    }

    /// Le da al escritor una parte de los bloques sucios desde el instante
    /// `limite` o antes, los más viejos primero; los que van sin prisa, solo con
    /// `tambien_sin_prisa`, que es la escritura diferida. Devuelve `false` si no le dio nada: no hay ninguno,
    /// o hay que escribir esperando (`escribir_hasta`).
    pub(crate) fn escribir_de_fondo(&self, limite: i64, tambien_sin_prisa: bool) -> bool {
        self.interno.borrow_mut().escribir_de_fondo(limite, tambien_sin_prisa)
    }

    /// Si el escritor tiene bloques. Los que ya terminó se ponen al día aquí.
    pub(crate) fn en_vuelo(&self) -> bool {
        let mut i = self.interno.borrow_mut();
        i.recoger(Espera::No);
        i.vuelo.is_some()
    }

    /// Espera a que el escritor escriba todo lo que tiene.
    pub(crate) fn esperar_vuelo(&self) {
        self.interno.borrow_mut().recoger(Espera::Todo);
    }

    /// Vacía el aparato: lo que ya se le escribió queda en el medio.
    pub fn vaciar_aparato(&self) -> Result<(), ErrorBloques> {
        self.interno.borrow_mut().vaciar_aparato()
    }

    /// Suelta hasta unos `cuantos` bloques limpios, los menos usados (presión de
    /// memoria), y devuelve su memoria al núcleo. Dice cuántos soltó.
    pub fn liberar_limpios(&self, cuantos: usize) -> usize {
        let mut i = self.interno.borrow_mut();
        let mut soltados = 0usize;
        while soltados < cuantos {
            let Some(bloques) = i.sacar_limpio() else { break };
            soltados += bloques;
        }
        i.marcos.devolver();
        i.contadores.liberados_por_presion += soltados as u64;
        soltados
    }

    /// Termina con la caché: la barrera final y devuelve el aparato. Si falla
    /// (algún bloque no se pudo escribir), devuelve el error y la caché sigue
    /// viva con sus bloques sucios.
    pub fn cerrar(&self) -> Result<Box<dyn AparatoBloques>, ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        i.vaciar(true)?;
        while i.sacar_limpio().is_some() {}
        i.marcos.devolver();
        i.escritor = None;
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
        self.interno.borrow_mut().leer(bloque, destino)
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
