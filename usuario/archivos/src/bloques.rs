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
//!   los tiene a salvo en su diario. La barrera no los lleva y salen solos cuando
//!   nadie usa el aparato (`CALMA_NS`); reescritos mientras tanto, salen una sola
//!   vez. Con `asentar_pronto` dejan de esperar la calma.
//! - `vaciar` es la **barrera**: nada de lo escrito después llega al medio antes
//!   que todo lo escrito antes, menos lo que va sin prisa (los bloques sucios,
//!   juntos los contiguos en una escritura, y después se vacía el aparato).
//!   `asentar` lleva también lo que va sin prisa.
//!
//! Los bloques sucios llegan al aparato por tres caminos, todos válidos para
//! un formato que solo supone orden en las barreras: `vaciar`; la falta de
//! lugar cuando la caché está llena; y la escritura diferida del servicio
//! (lo sucio desde antes de un instante). Los tres escriben por tandas ordenadas y juntando los contiguos: un aparato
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
//! # Con escritor
//! Con un escritor (`poner_escritor`) nada se escribe en el hilo del servicio: cada
//! tanda es un **envío** a la cola de `escritor`, que los lleva en orden. Mientras
//! tanto sus bloques están «en vuelo»: siguen en la caché y no salen de ella, y lo
//! que se reescribe queda sucio otra vez y va en un envío posterior.
//!
//! Ahí la barrera **no espera**: es un envío que acaba vaciando el aparato. El orden
//! de la cola da lo que un formato necesita para que un corte de luz lo deje
//! consistente; que lo suyo ya está en el medio lo pregunta quien lo tiene que
//! prometer (`marca` y `llego`, o `esperar`). Un fallo detiene la cola sin saltarse
//! nada, y la barrera siguiente vuelve a intentarlo esperando: si sigue, el formato
//! recibe el error. Esto vale para un volumen de un solo aparato: entre dos colas no
//! hay orden.
//!
//! # Con lector
//! Con un lector (`poner_lector`) el servicio puede pedir no esperar
//! (`esperar_lecturas(false)`): lo que no está en la caché da `Pendiente` y se anota.
//! `pedir_falta` se lo encarga al lector, y cuando `recoger_lecturas` dice que llegó
//! la operación se repite.
//!
//! El lector de un disco óptico se puede cortar, y lo que no puede leer es la
//! respuesta: con un disco dañado, repetirlo esperando detendría a todos. El fallo
//! se recuerda un momento para quien lo repite; montando, hasta terminar.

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

use crate::escritor::{Envio, Escritor, Uso};
use crate::lector::Lector;
use crate::tramo::Corte;
use crate::marcos::{Enlaces, Lista, Marcos};

/// Código de `ErrorBloques::Aparato` cuando la caché ya se cerró.
pub const CODIGO_CERRADO: u64 = 0xC1E2_2AD0;
/// Bytes contiguos como mucho en una escritura al aparato.
pub const BYTES_POR_ESCRITURA: usize = 256 * 1024;
/// Bytes sin prisa que se le dan al escritor de una vez.
const BYTES_SIN_PRISA: usize = 1024 * 1024;
/// Bytes en la cola del escritor con los que ya no se le da más de fondo, y con
/// los que quien escribe espera a que baje.
const CARGA: usize = 8 * 1024 * 1024;
const TOPE_EN_COLA: usize = 64 * 1024 * 1024;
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
/// Cuánto tiene que llevar el aparato sin que nadie lo use para que salga (E-306).
const CALMA_NS: i64 = 3_000_000_000;
/// Cuánto se espera tras un fallo para volver a escribir lo vencido.
const TRAS_FALLO_NS: i64 = 5_000_000_000;
/// Cuánto se recuerda que un bloque de un disco óptico no se pudo leer: lo que tarda
/// en repetirse la operación que lo esperaba, y algo más.
const MALO_NS: i64 = 10_000_000_000;
/// Lo más que se recuerda aunque la operación se siga encontrando con otros.
const MALO_MAXIMO_NS: i64 = 600_000_000_000;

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

/// Un envío que tiene el escritor.
struct Vuelo {
    /// Cada bloque y desde cuándo contaba su plazo.
    bloques: Vec<(u64, i64)>,
    /// Bloques de cada tramo, en el orden en que se escriben.
    tramos: Vec<usize>,
    /// Lo que no se escriba vuelve a quedar sucio.
    sin_prisa: bool,
    /// Lo pidió la escritura diferida.
    diferido: bool,
}

/// Lo que se le pidió al lector.
struct Leyendo {
    numero: u64,
    bloque: u64,
    bloques: usize,
    /// Cuándo se pidió (reloj monotónico, ns).
    desde: i64,
    /// Se escribió algo de esto mientras tanto: lo que llegue puede ser viejo.
    estropeada: bool,
}

/// Unos bloques que el lector no pudo leer.
struct Malo {
    bloque: u64,
    fin: u64,
    error: ErrorBloques,
    /// Hasta cuándo vale (reloj monotónico, ns): después se vuelve a intentar.
    hasta: i64,
    /// `hasta` no se alarga más allá.
    tope: i64,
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
    /// Los cuadros sucios por antigüedad: los de `prisa` y los de `tarde`.
    antiguos: [BTreeSet<(i64, u32)>; 2],
    contadores: ContadoresBloques,
    fallo: Option<ErrorBloques>,
    /// Se le escribió algo al aparato desde su último `vaciar` (o no se sabe):
    /// sin nada escrito, vaciarlo otra vez solo cuesta (E-279).
    aparato_por_vaciar: bool,
    escritor: Option<Escritor>,
    /// Por número de envío.
    vuelos: BTreeMap<u64, Vuelo>,
    /// El último envío en el que va cada bloque en vuelo.
    ultimo_vuelo: BTreeMap<u64, u64>,
    /// El número del último envío.
    enviado: u64,
    /// Cuándo se envió por última vez algo con prisa.
    con_prisa_desde: i64,
    /// Lo que va sin prisa no espera la calma.
    apuro: bool,
    /// Hasta cuándo no se vuelve a escribir lo vencido, tras un fallo.
    reintentar_desde: i64,
    uso: Arc<Uso>,
    lector: Option<Lector>,
    leyendo: Vec<Leyendo>,
    pedidas: u64,
    /// Lo que falte se anota en `falta` en vez de esperarlo.
    sin_esperar: bool,
    falta: Option<(u64, usize)>,
    /// El lector se puede cortar y sus fallos no se repiten esperando.
    aparte: bool,
    /// Se está montando: ningún fallo se olvida.
    montando: bool,
    malos: Vec<Malo>,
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
            self.antiguos[0].insert((desde, marco));
        } else if antes.prisa != 0 && c.prisa == 0 {
            self.antiguos[0].remove(&(antes.desde, marco));
        }
        if antes.tarde == 0 && c.tarde != 0 {
            c.desde_tarde = desde_tarde;
            self.antiguos[1].insert((desde_tarde, marco));
        } else if antes.tarde != 0 && c.tarde == 0 {
            self.antiguos[1].remove(&(antes.desde_tarde, marco));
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

    /// Los bloques sucios de cada clase desde su instante o antes, los más viejos
    /// primero, hasta juntar `maximo`; quedan en orden de número.
    fn elegir(&self, prisa: Option<i64>, tarde: Option<i64>, maximo: usize) -> Vec<u64> {
        let mut elegidos = Vec::new();
        for (clase, limite) in [prisa, tarde].into_iter().enumerate() {
            let Some(limite) = limite else { continue };
            for &(_, marco) in self.antiguos[clase].iter().take_while(|a| a.0 <= limite) {
                if elegidos.len() >= maximo {
                    break;
                }
                let c = &self.cuadros[marco as usize];
                let bits = if clase == 0 { c.prisa } else { c.tarde };
                let primero = c.numero << self.por_cuadro.trailing_zeros();
                elegidos.extend((0..self.por_cuadro).filter(|k| bits & mascara(*k, 1) != 0).map(|k| primero + k as u64));
            }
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

    /// La barrera (ver el módulo). Con escritor no espera.
    fn vaciar(&mut self, tambien_sin_prisa: bool) -> Result<(), ErrorBloques> {
        if self.aparato.is_none() {
            return Err(error_cerrado());
        }
        if self.escritor.as_ref().is_some_and(|e| e.fallo().is_some()) {
            self.esperar(self.enviado)?;
        }
        if tambien_sin_prisa && let Some(e) = &self.escritor {
            // Lo que va sin prisa y está en la cola también es de esta barrera: si se
            // dejara a medias, quien la pidió daría por asentado lo que no está.
            e.afirmar();
        }
        self.recoger();
        let elegidos = self.elegir(Some(i64::MAX), tambien_sin_prisa.then_some(i64::MAX), usize::MAX);
        if self.escritor.is_some() {
            if !elegidos.is_empty() || self.aparato_por_vaciar {
                self.enviar(&elegidos, false, true);
            }
            self.contadores.vaciados += 1;
            self.aliviar(TOPE_EN_COLA)?;
        } else {
            self.escribir_elegidos(&elegidos, i64::MAX)?;
            self.fallo = None;
            self.vaciar_aparato()?;
        }
        self.apuro &= !tambien_sin_prisa;
        Ok(())
    }

    /// Lo que ya se le dio al aparato llega al medio antes que lo que se le dé.
    fn vaciar_aparato(&mut self) -> Result<(), ErrorBloques> {
        if self.aparato_por_vaciar {
            if self.escritor.is_some() {
                self.enviar(&[], false, true);
            } else if let Some(a) = self.aparato.as_mut() {
                a.vaciar()?;
                self.aparato_por_vaciar = false;
            }
        }
        self.contadores.vaciados += 1;
        Ok(())
    }

    // ---- La cola del escritor --------------------------------------------

    /// Le da al escritor una copia de unos bloques sucios (en orden de número), que
    /// quedan en vuelo.
    fn enviar(&mut self, elegidos: &[u64], sin_prisa: bool, vaciar: bool) {
        self.enviado += 1;
        let numero = self.enviado;
        let mut vuelo = Vuelo { bloques: Vec::with_capacity(elegidos.len()), tramos: Vec::new(), sin_prisa, diferido: false };
        let mut tramos = Vec::new();
        let mut i = 0usize;
        while i < elegidos.len() {
            let tramo = &elegidos[i..i + self.seguidos(&elegidos[i..])];
            let mut datos = Vec::with_capacity(tramo.len() * self.tamano);
            self.copiar(tramo, &mut datos);
            tramos.push((tramo[0], datos));
            vuelo.tramos.push(tramo.len());
            for &bloque in tramo {
                let Some((marco, bit)) = self.marco_de(bloque) else { continue };
                let c = self.cuadros[marco as usize];
                vuelo.bloques.push((bloque, if c.prisa & bit == 0 { c.desde_tarde } else { c.desde }));
                self.ultimo_vuelo.insert(bloque, numero);
                self.marcar(marco, (c.prisa & !bit, c.tarde & !bit, c.vuelo | bit), 0, 0);
            }
            i += tramo.len();
        }
        self.vuelos.insert(numero, vuelo);
        self.aparato_por_vaciar = !vaciar;
        if !sin_prisa {
            self.con_prisa_desde = monotonico();
        }
        if let Some(e) = &self.escritor {
            e.enviar(Envio { numero, tramos, sin_prisa, apuro: self.apuro, vaciar });
        }
    }

    /// Pone al día lo que ya salió de la cola.
    fn recoger(&mut self) {
        let Some(hechos) = self.escritor.as_ref().map(|e| e.hechos()) else { return };
        for (numero, tramos) in hechos {
            let Some(vuelo) = self.vuelos.remove(&numero) else { continue };
            let escritos: usize = vuelo.tramos[..tramos].iter().sum();
            self.contadores.escrituras_aparato += tramos as u64;
            self.contadores.escritos_aparato += escritos as u64;
            if vuelo.diferido {
                self.contadores.escritos_diferidos += escritos as u64;
            }
            for (k, &(bloque, desde)) in vuelo.bloques.iter().enumerate() {
                // El que va en un envío posterior sigue en vuelo, y ese lo escribe.
                if self.ultimo_vuelo.get(&bloque) != Some(&numero) {
                    continue;
                }
                self.ultimo_vuelo.remove(&bloque);
                let Some((marco, bit)) = self.marco_de(bloque) else { continue };
                let c = self.cuadros[marco as usize];
                let falta = if k >= escritos && vuelo.sin_prisa { bit & !c.prisa } else { 0 };
                self.marcar(marco, (c.prisa, c.tarde | falta, c.vuelo & !bit), desde, desde);
            }
        }
    }

    /// Detiene al servicio hasta que salga el envío `numero`.
    fn esperar(&mut self, numero: u64) -> Result<(), ErrorBloques> {
        let Some(e) = &self.escritor else { return Ok(()) };
        let r = e.esperar(numero);
        self.fallo = r.err();
        self.recoger();
        r
    }

    /// Si la cola del escritor está detenida por un fallo. Se vuelve a mirar en un
    /// rato.
    fn detenido(&mut self) -> bool {
        let fallo = self.escritor.as_ref().and_then(|e| e.fallo());
        if fallo.is_some() {
            self.fallo = fallo;
            self.reintentar_desde = monotonico().saturating_add(TRAS_FALLO_NS);
        }
        fallo.is_some()
    }

    fn marcar_diferido(&mut self) {
        if let Some(v) = self.vuelos.get_mut(&self.enviado) {
            v.diferido = true;
        }
    }

    /// Cuándo puede salir lo que va sin prisa: vencido su plazo y con el aparato en
    /// calma, o ya si hay apuro. `None` si no hay nada o el escritor está ocupado.
    fn salida_sin_prisa(&self, plazo_ns: i64) -> Option<i64> {
        let mas_viejo = self.antiguos[1].first()?.0;
        let escritor = self.escritor.as_ref()?;
        if !self.vuelos.is_empty() || escritor.fallo().is_some() {
            return None;
        }
        if self.apuro {
            return Some(0);
        }
        Some(mas_viejo.saturating_add(plazo_ns).max(self.uso.ultima().max(self.con_prisa_desde).saturating_add(CALMA_NS)))
    }

    /// Con más de `tope` bytes en la cola, detiene al servicio hasta que quede la
    /// mitad.
    fn aliviar(&mut self, tope: usize) -> Result<(), ErrorBloques> {
        let bytes = |s: &Self| s.escritor.as_ref().map_or(0, |e| e.bytes());
        if bytes(self) > tope {
            while bytes(self) > tope / 2
                && let Some(primero) = self.vuelos.keys().next().copied()
            {
                self.esperar(primero)?;
            }
        }
        Ok(())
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
        let elegidos = self.elegir(Some(i64::MAX), Some(i64::MAX), tanda);
        if self.escritor.is_some() {
            if !elegidos.is_empty() {
                self.enviar(&elegidos, false, false);
            }
            return Ok(elegidos.len());
        }
        self.escribir_elegidos(&elegidos, monotonico().saturating_add(TRAMO_POR_FALTA_DE_LUGAR_NS))
    }

    /// Hace lugar para un cuadro más: saca el limpio menos usado, y si no hay
    /// ninguno escribe una tanda de los sucios.
    fn hacer_lugar(&mut self) -> Result<(), ErrorBloques> {
        while self.indice.len() >= self.maximo {
            if let Some(bloques) = self.sacar_limpio() {
                self.contadores.desalojados += bloques as u64;
            } else if let Some(primero) = self.vuelos.keys().next().copied() {
                self.esperar(primero)?;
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
                let faltan = match self.malo_entre(b, faltan) {
                    Some((desde, e)) if desde <= b => return Err(e),
                    Some((desde, _)) => (desde - b) as usize,
                    None => faltan,
                };
                if self.sin_esperar {
                    self.falta.get_or_insert((b, faltan));
                    return Err(ErrorBloques::Pendiente);
                }
                let trozo = &mut destino[k * t..(k + faltan) * t];
                let aparato = self.aparato.as_mut().ok_or_else(error_cerrado)?;
                self.uso.leer(|| aparato.leer(b, trozo))?;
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
            self.escribir_tanda()?;
            self.aliviar(TOPE_EN_COLA)?;
        }
        let fin = bloque + (origen.len() / self.tamano) as u64;
        for l in self.leyendo.iter_mut().filter(|l| l.bloque < fin && bloque < l.bloque + l.bloques as u64) {
            l.estropeada = true;
        }
        self.guardar(bloque, origen, Some(sin_prisa))
    }

    // ---- Lecturas que no se esperan --------------------------------------

    /// El primero de esos bloques que hace poco no se pudo leer, y por qué.
    fn malo_entre(&self, bloque: u64, bloques: usize) -> Option<(u64, ErrorBloques)> {
        if self.malos.is_empty() {
            return None;
        }
        let (ahora, fin) = (monotonico(), bloque.saturating_add(bloques as u64));
        self.malos
            .iter()
            .filter(|m| m.hasta > ahora && m.bloque < fin && bloque < m.fin)
            .map(|m| (m.bloque.max(bloque), m.error))
            .min_by_key(|m| m.0)
    }

    fn anotar_malo(&mut self, bloque: u64, bloques: u64, error: ErrorBloques) {
        let ahora = monotonico();
        self.malos.retain(|m| m.hasta > ahora);
        let hasta = if self.montando { i64::MAX } else { ahora.saturating_add(MALO_NS) };
        self.malos.push(Malo { bloque, fin: bloque.saturating_add(bloques.max(1)), error, hasta, tope: ahora.saturating_add(MALO_MAXIMO_NS) });
    }

    /// Terminó un pedido hecho en `desde`: la operación que lo esperaba se repite ahora
    /// entera, y lo que entonces ya se sabía malo tiene que seguir siéndolo. Si no, con
    /// dos sectores malos lentos cada vuelta volvería a pedir el que ya se olvidó.
    fn alargar_malos(&mut self, desde: i64) {
        let hasta = monotonico().saturating_add(MALO_NS);
        for m in self.malos.iter_mut().filter(|m| m.hasta > desde) {
            m.hasta = m.hasta.max(hasta.min(m.tope));
        }
    }

    /// Le encarga al lector lo último que faltó y da el número del pedido.
    fn pedir_falta(&mut self, urgente: bool) -> Option<u64> {
        let (bloque, bloques) = self.falta.take()?;
        let lector = self.lector.as_ref()?;
        let fin = bloque + bloques as u64;
        if let Some(l) = self.leyendo.iter().find(|l| !l.estropeada && l.bloque <= bloque && fin <= l.bloque + l.bloques as u64) {
            if urgente {
                lector.apurar(l.numero);
            }
            return Some(l.numero);
        }
        self.pedidas += 1;
        self.leyendo.push(Leyendo { numero: self.pedidas, bloque, bloques, desde: monotonico(), estropeada: false });
        lector.pedir(self.pedidas, bloque, bloques * self.tamano, urgente);
        Some(self.pedidas)
    }

    /// Guarda lo que trajo el lector: el número de cada pedido y si sirvió.
    fn recoger_lecturas(&mut self) -> Vec<(u64, bool)> {
        let hechos = self.lector.as_ref().map(|l| l.hechos()).unwrap_or_default();
        let mut listos = Vec::with_capacity(hechos.len());
        for h in hechos {
            let Some(i) = self.leyendo.iter().position(|l| l.numero == h.numero) else { continue };
            let l = self.leyendo.swap_remove(i);
            self.alargar_malos(l.desde);
            // Lo estropeado se vuelve a pedir al repetir la operación.
            let guardado = l.estropeada || self.guardar_lo_que_falta(l.bloque, &h.datos).is_ok();
            let sirvio = match h.fallo {
                None => guardado,
                Some((bloques, error)) if self.aparte => {
                    self.anotar_malo(l.bloque.saturating_add((h.datos.len() / self.tamano) as u64), bloques, error);
                    guardado
                }
                Some(_) => false,
            };
            listos.push((h.numero, sirvio));
        }
        listos
    }

    /// Lo leído de los bloques que siguen sin estar: de los que están, la caché
    /// puede tener algo más nuevo.
    fn guardar_lo_que_falta(&mut self, bloque: u64, datos: &[u8]) -> Result<(), ErrorBloques> {
        let t = self.tamano;
        let n = datos.len() / t;
        let mut k = 0usize;
        while k < n {
            let b = bloque + k as u64;
            let faltan = self.faltan(b, n - k);
            if faltan == 0 {
                k += 1;
                continue;
            }
            self.guardar(b, &datos[k * t..(k + faltan) * t], None)?;
            self.contadores.lecturas_aparato += 1;
            self.contadores.leidos_aparato += faltan as u64;
            self.contadores.fallos += faltan as u64;
            k += faltan;
        }
        Ok(())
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
            antiguos: [BTreeSet::new(), BTreeSet::new()],
            contadores: ContadoresBloques::default(),
            fallo: None,
            aparato_por_vaciar: true,
            escritor: None,
            vuelos: BTreeMap::new(),
            ultimo_vuelo: BTreeMap::new(),
            enviado: 0,
            con_prisa_desde: 0,
            apuro: false,
            reintentar_desde: 0,
            uso: Arc::new(Uso::default()),
            lector: None,
            leyendo: Vec::new(),
            pedidas: 0,
            sin_esperar: false,
            falta: None,
            aparte: false,
            montando: false,
            malos: Vec::new(),
            trabajo: Vec::new(),
        };
        interno.poner_maximo(maximo_bytes);
        CacheBloques { interno: Rc::new(RefCell::new(interno)) }
    }

    /// Desde ahora escribe otro hilo, por `aparato`, que es el mismo aparato por otra
    /// conexión (ver el módulo). Cada vez que saca algo de su cola encola en `puerto`
    /// un paquete con `clave`.
    pub(crate) fn poner_escritor(
        &self,
        aparato: Box<dyn AparatoBloques + Send>,
        puerto: Arc<Puerto>,
        clave: u64,
    ) -> Result<(), Error> {
        let mut i = self.interno.borrow_mut();
        i.escritor = Some(Escritor::nuevo(aparato, i.uso.clone(), puerto, clave)?);
        Ok(())
    }

    /// Desde ahora se puede leer sin esperar, por `aparato`: como `poner_escritor`.
    /// Con `corte` (el de ese aparato) los fallos del lector son la respuesta, y no se
    /// olvida ninguno hasta `montada`.
    pub(crate) fn poner_lector(
        &self,
        aparato: Box<dyn AparatoBloques + Send>,
        corte: Option<Corte>,
        puerto: Arc<Puerto>,
        clave: u64,
    ) -> Result<(), Error> {
        let mut i = self.interno.borrow_mut();
        let aparte = corte.is_some();
        i.lector = Some(Lector::nuevo(aparato, corte, i.uso.clone(), puerto, clave)?);
        (i.aparte, i.montando) = (aparte, aparte);
        Ok(())
    }

    /// Termina el lector: desde ahora se lee esperando.
    pub(crate) fn quitar_lector(&self) {
        let mut i = self.interno.borrow_mut();
        i.lector = None;
        i.leyendo.clear();
        (i.sin_esperar, i.falta) = (false, None);
        (i.aparte, i.montando) = (false, false);
    }

    /// Terminó de montarse.
    pub(crate) fn montada(&self) {
        let mut i = self.interno.borrow_mut();
        i.montando = false;
        i.malos.clear();
    }

    /// Si faltó algo desde `esperar_lecturas(false)`. Lo que haya contestado un
    /// formato con eso no vale: pudo tomar lo que faltaba por un daño.
    pub(crate) fn falto(&self) -> bool {
        self.interno.borrow().falta.is_some()
    }

    /// El último bloque que el lector no pudo leer, y por qué.
    pub(crate) fn ultimo_malo(&self) -> Option<(u64, ErrorBloques)> {
        self.interno.borrow().malos.last().map(|m| (m.bloque, m.error))
    }

    /// Nadie espera ya ese pedido. Solo se deja el de un lector que se corta: el de un
    /// disco termina enseguida y lo que traiga sirve.
    pub(crate) fn dejar_pedido(&self, numero: u64) {
        let mut i = self.interno.borrow_mut();
        if i.aparte {
            i.leyendo.retain(|l| l.numero != numero);
            if let Some(l) = &i.lector {
                l.dejar(numero);
            }
        }
    }

    /// Es de un disco óptico: su lector se puede cortar.
    pub(crate) fn es_optica(&self) -> bool {
        self.interno.borrow().aparte
    }

    pub(crate) fn tiene_lector(&self) -> bool {
        self.interno.borrow().lector.is_some()
    }

    /// Con `false`, lo que no esté en la caché da `Pendiente` (solo con lector).
    pub(crate) fn esperar_lecturas(&self, si: bool) {
        let mut i = self.interno.borrow_mut();
        i.sin_esperar = !si && i.lector.is_some();
        i.falta = None;
    }

    /// Encarga lo que faltó desde `esperar_lecturas(false)`: el número del pedido. Lo
    /// `urgente` va antes que lo demás.
    pub(crate) fn pedir_falta(&self, urgente: bool) -> Option<u64> {
        self.interno.borrow_mut().pedir_falta(urgente)
    }

    /// Los pedidos que terminaron y si lo suyo ya está en la caché.
    pub(crate) fn recoger_lecturas(&self) -> Vec<(u64, bool)> {
        self.interno.borrow_mut().recoger_lecturas()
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
        i.sucios() + i.ultimo_vuelo.len()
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

    /// Cuándo (reloj monotónico, ns) hay que volver a mirar si algo sucio ya tiene
    /// que salir, con el plazo de la escritura diferida.
    pub(crate) fn proximo(&self, plazo_ns: i64) -> Option<i64> {
        let i = self.interno.borrow();
        let prisa = i.antiguos[0].first().map(|a| a.0.saturating_add(plazo_ns).max(i.reintentar_desde));
        let detenida = i.escritor.as_ref().and_then(|e| e.fallo()).map(|_| i.reintentar_desde);
        [prisa, detenida, i.salida_sin_prisa(plazo_ns)].into_iter().flatten().min()
    }

    /// Si la cola del escritor se detuvo por un fallo, vuelve a intentar cada tanto.
    pub(crate) fn reintentar(&self, ahora: i64) {
        let mut i = self.interno.borrow_mut();
        let Some(fallo) = i.escritor.as_ref().and_then(|e| e.fallo()) else { return };
        i.fallo = Some(fallo);
        if i.reintentar_desde > ahora {
            return;
        }
        i.reintentar_desde = ahora.saturating_add(TRAS_FALLO_NS);
        if let Some(e) = &i.escritor {
            e.reintentar();
        }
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
    /// Es para un aparato sin escritor.
    /// Se mide en tiempo porque lo que tarda un bloque salteado en un medio
    /// lento va de milésimas a segundos (E-276). Es la escritura diferida: no
    /// es una barrera del formato ni vacía el aparato (`vaciar_aparato`).
    /// Devuelve cuántos escribió y si puede quedar alguno tan viejo.
    pub fn escribir_hasta(&self, limite: i64, maximo: usize, fin: i64) -> Result<(usize, bool), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        let elegidos = i.elegir(Some(limite), Some(limite), maximo);
        let escritos = i.escribir_elegidos(&elegidos, fin)?;
        i.contadores.escritos_diferidos += escritos as u64;
        Ok((escritos, escritos < elegidos.len() || elegidos.len() >= maximo))
    }

    pub(crate) fn tiene_escritor(&self) -> bool {
        self.interno.borrow().escritor.is_some()
    }

    /// Le da al escritor lo que tiene prisa y está sucio desde el instante `limite` o
    /// antes. Dice si había algo.
    pub(crate) fn enviar_viejos(&self, limite: i64) -> bool {
        let mut i = self.interno.borrow_mut();
        i.recoger();
        let elegidos = i.elegir(Some(limite), None, usize::MAX);
        if elegidos.is_empty() || i.detenido() {
            return false;
        }
        i.enviar(&elegidos, false, false);
        i.marcar_diferido();
        true
    }

    /// Le da al escritor una parte de lo que va sin prisa, si ya es hora.
    pub(crate) fn enviar_sin_prisa(&self, ahora: i64, plazo_ns: i64) {
        let mut i = self.interno.borrow_mut();
        i.recoger();
        if i.antiguos[1].is_empty() && i.vuelos.is_empty() {
            i.apuro = false;
        }
        if i.salida_sin_prisa(plazo_ns).is_none_or(|t| t > ahora) {
            return;
        }
        let limite = if i.apuro { i64::MAX } else { ahora.saturating_sub(plazo_ns) };
        let elegidos = i.elegir(None, Some(limite), (BYTES_SIN_PRISA / i.tamano).max(1));
        if !elegidos.is_empty() {
            i.enviar(&elegidos, true, false);
            i.marcar_diferido();
        }
    }

    /// El escritor ya tiene bastante: lo de fondo espera.
    pub(crate) fn cargada(&self) -> bool {
        let i = self.interno.borrow();
        i.escritor.as_ref().is_some_and(|e| e.bytes() > CARGA && e.fallo().is_none())
    }

    /// Si el escritor tiene algo. Lo que ya terminó se pone al día aquí.
    pub(crate) fn en_vuelo(&self) -> bool {
        let mut i = self.interno.borrow_mut();
        i.recoger();
        !i.vuelos.is_empty()
    }

    /// Hasta dónde hay que esperar para que lo dado hasta ahora esté en el medio, si
    /// acabó con una barrera (ver `llego`).
    pub(crate) fn marca(&self) -> u64 {
        self.interno.borrow().enviado
    }

    /// Si todo hasta `marca` ya llegó; con el escritor detenido, por qué no.
    pub(crate) fn llego(&self, marca: u64) -> Result<bool, ErrorBloques> {
        self.interno.borrow().escritor.as_ref().map_or(Ok(true), |e| e.llego(marca))
    }

    /// Detiene al servicio hasta que el escritor termine con todo lo que tiene.
    pub(crate) fn esperar(&self) -> Result<(), ErrorBloques> {
        let mut i = self.interno.borrow_mut();
        let marca = i.enviado;
        i.esperar(marca)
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
        let marca = i.enviado;
        i.esperar(marca)?;
        while i.sacar_limpio().is_some() {}
        i.marcos.devolver();
        i.escritor = None;
        i.lector = None;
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

    fn asentar_pronto(&mut self) {
        self.interno.borrow_mut().apuro = true;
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
