//! Tabla de manijas de un proceso.
//!
//! Una manija (`u32`, nunca 0) es `generacion << 20 | indice`: el índice
//! elige la ranura y la generación (1..=4095) cambia cada vez que la ranura se
//! libera, así una manija vieja no nombra al objeto que ocupó después su
//! ranura (I-011, sección 2). Una ranura cuya generación se agota se retira;
//! solo cuando no queda ninguna otra (2^32 manijas después) vuelven a usarse
//! las retiradas, empezando por la que lleva más tiempo quieta.
//!
//! Las ranuras van en bloques de una página que nunca se mueven: la tabla
//! crece hasta `MAX_MANIJAS` sin pedir memoria contigua ni copiar lo que ya
//! hay con el candado tomado (E-238).
//!
//! Una tabla puede ser de varios procesos (`PROCESO_MANIJAS_COMPARTIDAS`).
//! `usuarios` cuenta los que la sostienen: el que la creó desde que nace y
//! cada uno de los que se unen desde que arranca, hasta que terminan. Con el
//! último se cierran todas. Uno unido que no arrancó no la sostiene: así una
//! tabla que guarda la manija de un proceso sin arrancar que la usa no se
//! mantiene viva a sí misma.
//!
//! Los derechos de una manija solo se reducen: duplicar o transferir nunca da
//! más de los que tiene la manija original.
//!
//! La tabla se lee con un candado de lectores (`obtener` no compite con otras
//! lecturas) y se modifica con el de escritura. Los objetos se cierran
//! (`objetos::cerrar_manija`) siempre después de soltar el candado, porque
//! `al_cerrar_ultima_manija` puede tomar otros candados.
//!
//! Si la tabla tiene grupo, cada manija abierta se carga al grupo
//! (`Grupo::cargar_manijas`), que aplica su límite. Es el del proceso que creó
//! la tabla, la abra quien la abra.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::{AtomicU32, Ordering};

use comun::llamadas::{Error, InfoManija, MANIJA_DUPLICAR, MANIJA_MOVER, Manija, ManijaEnMensaje, derechos};

use super::{Objeto, abrir_manija, cerrar_manija, como};
use crate::llamadas::acotar_indice;
use crate::sinc::CandadoLectura;
use crate::tareas::Grupo;

/// Bits de índice de una manija.
const BITS_INDICE: u32 = 20;
/// Máximo de ranuras de una tabla.
pub const MAX_MANIJAS: usize = 1 << BITS_INDICE;
const MASCARA_INDICE: u32 = (1 << BITS_INDICE) - 1;
/// Mayor generación; una ranura que la alcanza se retira al liberarse.
const MAX_GENERACION: u32 = (1 << (32 - BITS_INDICE)) - 1;
/// Fin de una lista de ranuras.
const SIN_LIBRE: u32 = u32::MAX;
/// Ranuras de un bloque: las que caben en una página.
const RANURAS_BLOQUE: usize = 128;

/// Tabla de manijas. Ver la documentación del módulo.
pub struct TablaManijas {
    interno: CandadoLectura<Interno>,
    grupo: Option<Arc<Grupo>>,
    /// Procesos que la sostienen (ver la documentación del módulo).
    usuarios: AtomicU32,
}

struct Interno {
    bloques: Vec<Box<Bloque>>,
    /// Ranuras usadas alguna vez: los índices `[0, largo)`.
    largo: usize,
    /// Primera ranura libre (`SIN_LIBRE` si no hay).
    libre: u32,
    /// Ranuras con la generación agotada, de la más vieja a la más nueva.
    retirada_primera: u32,
    retirada_ultima: u32,
    ocupadas: usize,
    /// `cerrar_todas` ya corrió: no se agregan más manijas.
    cerrada: bool,
}

struct Ranura {
    generacion: u32,
    entrada: Option<Entrada>,
    /// Siguiente en la lista en la que esté (libres o retiradas).
    siguiente: u32,
}

type Bloque = [Ranura; RANURAS_BLOQUE];
const _: () = assert!(size_of::<Bloque>() == 4096);

/// Bloque nuevo de ranuras sin usar, reservado sin pasar por la pila.
fn bloque_nuevo() -> Result<Box<Bloque>, Error> {
    let mut ranuras: Vec<Ranura> = Vec::new();
    ranuras.try_reserve_exact(RANURAS_BLOQUE).map_err(|_| Error::SinMemoria)?;
    ranuras.extend((0..RANURAS_BLOQUE).map(|_| Ranura { generacion: 1, entrada: None, siguiente: SIN_LIBRE }));
    ranuras.into_boxed_slice().try_into().map_err(|_| Error::Interno)
}

#[derive(Clone)]
struct Entrada {
    objeto: Arc<dyn Objeto>,
    derechos: u32,
}

/// Manija fuera de toda tabla: viaja dentro de un mensaje. Sigue contando
/// como manija abierta de su objeto; si se descarta, se cierra.
pub struct ManijaEnVuelo {
    objeto: Option<Arc<dyn Objeto>>,
    derechos: u32,
}

impl ManijaEnVuelo {
    /// Manija nueva en vuelo (cuenta como abierta desde ya).
    pub fn nueva(objeto: Arc<dyn Objeto>, derechos: u32) -> ManijaEnVuelo {
        abrir_manija(&objeto);
        ManijaEnVuelo { objeto: Some(objeto), derechos }
    }

    pub fn objeto(&self) -> &Arc<dyn Objeto> {
        match &self.objeto {
            Some(objeto) => objeto,
            None => panic!("manijas: manija en vuelo ya consumida"),
        }
    }

    pub fn derechos(&self) -> u32 {
        self.derechos
    }

    /// Entrega el objeto sin cerrar la manija (pasa a una tabla).
    fn tomar(mut self) -> Entrada {
        let objeto = self.objeto.take();
        match objeto {
            Some(objeto) => Entrada { objeto, derechos: self.derechos },
            None => panic!("manijas: manija en vuelo consumida dos veces"),
        }
    }
}

impl Drop for ManijaEnVuelo {
    fn drop(&mut self) {
        if let Some(objeto) = self.objeto.take() {
            cerrar_manija(&objeto);
        }
    }
}

const fn armar(indice: u32, generacion: u32) -> Manija {
    (generacion << BITS_INDICE) | indice
}

const fn partir(manija: Manija) -> (u32, u32) {
    (manija & MASCARA_INDICE, manija >> BITS_INDICE)
}

/// Derechos resultantes de pedir `pedidos` desde una manija con `tiene`.
/// `MISMOS` conserva los mismos; si no, deben ser un subconjunto.
pub(crate) fn reducir(tiene: u32, pedidos: u32) -> Result<u32, Error> {
    if pedidos == derechos::MISMOS {
        return Ok(tiene);
    }
    if pedidos & !tiene != 0 {
        return Err(Error::SinDerechos);
    }
    Ok(pedidos)
}

impl Interno {
    const fn nuevo() -> Interno {
        Interno {
            bloques: Vec::new(),
            largo: 0,
            libre: SIN_LIBRE,
            retirada_primera: SIN_LIBRE,
            retirada_ultima: SIN_LIBRE,
            ocupadas: 0,
            cerrada: false,
        }
    }

    /// Ranura de un índice menor que `largo`.
    fn ranura(&self, indice: u32) -> &Ranura {
        let indice = indice as usize;
        &self.bloques[indice / RANURAS_BLOQUE][indice % RANURAS_BLOQUE]
    }

    fn ranura_mut(&mut self, indice: u32) -> &mut Ranura {
        let indice = indice as usize;
        &mut self.bloques[indice / RANURAS_BLOQUE][indice % RANURAS_BLOQUE]
    }

    fn entrada(&self, manija: Manija) -> Result<&Entrada, Error> {
        let (indice, generacion) = partir(manija);
        if generacion == 0 || indice as usize >= self.largo {
            return Err(Error::ManijaInvalida);
        }
        let ranura = self.ranura(acotar_indice(indice as usize, self.largo) as u32);
        match &ranura.entrada {
            Some(entrada) if ranura.generacion == generacion => Ok(entrada),
            _ => Err(Error::ManijaInvalida),
        }
    }

    /// Ranuras de la lista que empieza en `primera`, contando hasta `maximo`.
    fn contar_lista(&self, primera: u32, maximo: usize) -> usize {
        let mut cuenta = 0;
        let mut actual = primera;
        while actual != SIN_LIBRE && cuenta < maximo {
            cuenta += 1;
            actual = self.ranura(actual).siguiente;
        }
        cuenta
    }

    /// Lugar para `cantidad` manijas nuevas: reserva memoria sin ocupar nada.
    fn preparar(&mut self, cantidad: usize) -> Result<(), Error> {
        if self.cerrada {
            return Err(Error::EstadoIncorrecto);
        }
        let faltan = cantidad - self.contar_lista(self.libre, cantidad);
        let nuevas = faltan.min(MAX_MANIJAS - self.largo);
        let retiradas = faltan - nuevas;
        if self.contar_lista(self.retirada_primera, retiradas) < retiradas {
            return Err(Error::SinRecursos);
        }
        while self.bloques.len() * RANURAS_BLOQUE < self.largo + nuevas {
            self.bloques.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            self.bloques.push(bloque_nuevo()?);
        }
        Ok(())
    }

    /// Índice de una ranura vacía, con lugar ya preparado: una libre, una
    /// nueva o, si no queda otra, la retirada más vieja.
    fn tomar_ranura(&mut self) -> u32 {
        if self.libre != SIN_LIBRE {
            let indice = self.libre;
            self.libre = core::mem::replace(&mut self.ranura_mut(indice).siguiente, SIN_LIBRE);
            return indice;
        }
        if self.largo < MAX_MANIJAS {
            assert!(self.largo < self.bloques.len() * RANURAS_BLOQUE, "manijas: se ocupó una ranura sin prepararla");
            self.largo += 1;
            return (self.largo - 1) as u32;
        }
        let indice = self.retirada_primera;
        assert!(indice != SIN_LIBRE, "manijas: se ocupó una ranura sin prepararla");
        let ranura = self.ranura_mut(indice);
        ranura.generacion = 1;
        let siguiente = core::mem::replace(&mut ranura.siguiente, SIN_LIBRE);
        self.retirada_primera = siguiente;
        if siguiente == SIN_LIBRE {
            self.retirada_ultima = SIN_LIBRE;
        }
        indice
    }

    /// Ocupa una ranura (con lugar ya preparado) y devuelve la manija.
    fn ocupar(&mut self, entrada: Entrada) -> Manija {
        let indice = self.tomar_ranura();
        self.ocupadas += 1;
        let ranura = self.ranura_mut(indice);
        ranura.entrada = Some(entrada);
        armar(indice, ranura.generacion)
    }

    /// Vacía la ranura de una manija válida y devuelve su entrada.
    fn vaciar(&mut self, manija: Manija) -> Result<Entrada, Error> {
        self.entrada(manija)?;
        let (indice, _) = partir(manija);
        let libre = self.libre;
        let ranura = self.ranura_mut(indice);
        let entrada = match ranura.entrada.take() {
            Some(entrada) => entrada,
            None => panic!("manijas: ranura validada sin entrada"),
        };
        if ranura.generacion < MAX_GENERACION {
            ranura.generacion += 1;
            ranura.siguiente = libre;
            self.libre = indice;
        } else {
            ranura.siguiente = SIN_LIBRE;
            match self.retirada_ultima {
                SIN_LIBRE => self.retirada_primera = indice,
                ultima => self.ranura_mut(ultima).siguiente = indice,
            }
            self.retirada_ultima = indice;
        }
        self.ocupadas -= 1;
        Ok(entrada)
    }
}

impl TablaManijas {
    /// Tabla vacía, sin grupo (sin límite de grupo).
    pub const fn new() -> TablaManijas {
        TablaManijas { interno: CandadoLectura::new(Interno::nuevo()), grupo: None, usuarios: AtomicU32::new(1) }
    }

    /// Tabla vacía cuyas manijas se cargan a `grupo`.
    pub fn con_grupo(grupo: Arc<Grupo>) -> TablaManijas {
        TablaManijas { interno: CandadoLectura::new(Interno::nuevo()), grupo: Some(grupo), usuarios: AtomicU32::new(1) }
    }

    /// Suma un proceso que la sostiene. Falla con `EstadoIncorrecto` si ya no
    /// la sostenía ninguno (sus manijas se cerraron o se están cerrando).
    pub fn sostener(&self) -> Result<(), Error> {
        self.usuarios
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| if n == 0 { None } else { n.checked_add(1) })
            .map(|_| ())
            .map_err(|_| Error::EstadoIncorrecto)
    }

    /// Resta un proceso que la sostenía; con el último se cierran todas.
    pub fn dejar_de_sostener(&self) {
        let antes = self.usuarios.fetch_sub(1, Ordering::AcqRel);
        assert!(antes != 0, "manijas: una tabla perdió más procesos de los que la sostenían");
        if antes == 1 {
            self.cerrar_todas();
        }
    }

    fn cargar(&self, cantidad: usize) -> Result<(), Error> {
        match &self.grupo {
            Some(grupo) if cantidad > 0 => grupo.cargar_manijas(cantidad as u64),
            _ => Ok(()),
        }
    }

    fn descargar(&self, cantidad: usize) {
        if let Some(grupo) = &self.grupo
            && cantidad > 0
        {
            grupo.descargar_manijas(cantidad as u64);
        }
    }

    /// Agrega una manija nueva de `objeto` con `derechos`.
    pub fn agregar(&self, objeto: Arc<dyn Objeto>, derechos: u32) -> Result<Manija, Error> {
        self.cargar(1)?;
        let resultado = {
            let mut interno = self.interno.escribir();
            interno.preparar(1).map(|()| {
                abrir_manija(&objeto);
                interno.ocupar(Entrada { objeto, derechos })
            })
        };
        if resultado.is_err() {
            self.descargar(1);
        }
        resultado
    }

    /// Objeto y derechos de una manija.
    pub fn obtener(&self, manija: Manija) -> Result<(Arc<dyn Objeto>, u32), Error> {
        let interno = self.interno.leer();
        let entrada = interno.entrada(manija)?;
        Ok((entrada.objeto.clone(), entrada.derechos))
    }

    /// Objeto de tipo `T` de una manija que tenga todos `derechos_requeridos`.
    /// Errores en este orden: `ManijaInvalida`, `TipoIncorrecto`, `SinDerechos`.
    pub fn obtener_como<T: Objeto>(&self, manija: Manija, derechos_requeridos: u32) -> Result<Arc<T>, Error> {
        let (objeto, tiene) = self.obtener(manija)?;
        let concreto = como::<T>(objeto)?;
        if tiene & derechos_requeridos != derechos_requeridos {
            return Err(Error::SinDerechos);
        }
        Ok(concreto)
    }

    /// Objeto de una manija que tenga todos `derechos_requeridos`, de cualquier tipo.
    pub fn obtener_con(&self, manija: Manija, derechos_requeridos: u32) -> Result<Arc<dyn Objeto>, Error> {
        let (objeto, tiene) = self.obtener(manija)?;
        if tiene & derechos_requeridos != derechos_requeridos {
            return Err(Error::SinDerechos);
        }
        Ok(objeto)
    }

    /// Quita y cierra una manija; devuelve su objeto y sus derechos.
    pub fn quitar(&self, manija: Manija) -> Result<(Arc<dyn Objeto>, u32), Error> {
        let entrada = self.interno.escribir().vaciar(manija)?;
        self.descargar(1);
        cerrar_manija(&entrada.objeto);
        Ok((entrada.objeto, entrada.derechos))
    }

    /// Manija nueva del mismo objeto con `derechos` (o `MISMOS`). Requiere `DUPLICAR`.
    pub fn duplicar(&self, manija: Manija, derechos_pedidos: u32) -> Result<Manija, Error> {
        let (objeto, tiene) = self.obtener(manija)?;
        if tiene & derechos::DUPLICAR == 0 {
            return Err(Error::SinDerechos);
        }
        let nuevos = reducir(tiene, derechos_pedidos)?;
        self.agregar(objeto, nuevos)
    }

    /// Reemplaza una manija por otra del mismo objeto con `derechos` (o
    /// `MISMOS`), de forma atómica: si falla, la original sigue igual. No
    /// requiere `DUPLICAR` porque no aumenta las manijas.
    pub fn reemplazar(&self, manija: Manija, derechos_pedidos: u32) -> Result<Manija, Error> {
        let mut interno = self.interno.escribir();
        let entrada = interno.entrada(manija)?;
        let nuevos = reducir(entrada.derechos, derechos_pedidos)?;
        let objeto = entrada.objeto.clone();
        // Se prepara lugar antes de vaciar: si no hay memoria, nada cambia.
        interno.preparar(1)?;
        let vieja = interno.vaciar(manija)?;
        let nueva = interno.ocupar(Entrada { objeto, derechos: nuevos });
        drop(interno);
        // La cuenta de manijas del objeto no cambia: una sale y otra entra.
        drop(vieja);
        Ok(nueva)
    }

    /// Información de una manija.
    pub fn info(&self, manija: Manija) -> Result<InfoManija, Error> {
        let interno = self.interno.leer();
        let entrada = interno.entrada(manija)?;
        Ok(InfoManija {
            tipo: entrada.objeto.tipo(),
            derechos: entrada.derechos,
            id: entrada.objeto.id(),
            id_relacionado: entrada.objeto.id_relacionado(),
        })
    }

    /// Cierra todas las manijas y no admite más (fin del último proceso).
    fn cerrar_todas(&self) {
        let bloques = {
            let mut interno = self.interno.escribir();
            let vacio = Interno { cerrada: true, ..Interno::nuevo() };
            core::mem::replace(&mut *interno, vacio).bloques
        };
        let mut cerradas = 0usize;
        for mut bloque in bloques {
            for ranura in bloque.iter_mut() {
                if let Some(entrada) = ranura.entrada.take() {
                    cerradas += 1;
                    cerrar_manija(&entrada.objeto);
                }
            }
            if crate::cpu::registros::interrupciones_habilitadas() {
                crate::tareas::planificador::punto_de_preferencia();
            }
        }
        self.descargar(cerradas);
    }

    /// Manijas abiertas en la tabla.
    pub fn cantidad(&self) -> usize {
        self.interno.leer().ocupadas
    }

    /// Como `cantidad`, sin esperar: `DebeEsperar` si la tabla está siendo
    /// cambiada en este instante. Lo usan las estadísticas del núcleo.
    pub fn cantidad_sin_esperar(&self) -> Result<usize, Error> {
        self.interno.intentar_leer().map(|interno| interno.ocupadas).ok_or(Error::DebeEsperar)
    }

    /// Saca de la tabla las manijas pedidas en un mensaje (`CanalEscribir`),
    /// todas o ninguna. Cada una necesita `TRANSFERIR`, y `DUPLICAR` si la
    /// operación es `MANIJA_DUPLICAR`; el tipo pedido (si no es 0) debe
    /// coincidir; una manija no puede aparecer dos veces; ninguna puede ser el
    /// objeto `prohibido` (el propio canal o su par). Las movidas salen de la
    /// tabla; las duplicadas se quedan.
    pub fn sacar_para_mensaje(
        &self,
        pedidas: &[ManijaEnMensaje],
        prohibido: &[*const ()],
    ) -> Result<Vec<ManijaEnVuelo>, Error> {
        let mut salida: Vec<ManijaEnVuelo> = Vec::new();
        salida.try_reserve_exact(pedidas.len()).map_err(|_| Error::SinMemoria)?;
        let mut entradas: Vec<Entrada> = Vec::new();
        entradas.try_reserve_exact(pedidas.len()).map_err(|_| Error::SinMemoria)?;
        let mut interno = self.interno.escribir();
        for (i, pedida) in pedidas.iter().enumerate() {
            if pedidas[..i].iter().any(|otra| otra.manija == pedida.manija) {
                return Err(Error::ArgumentoInvalido);
            }
            let entrada = interno.entrada(pedida.manija)?;
            if pedida.tipo != 0 && pedida.tipo != entrada.objeto.tipo() as u32 {
                return Err(Error::TipoIncorrecto);
            }
            let necesarios = match pedida.operacion {
                MANIJA_MOVER => derechos::TRANSFERIR,
                MANIJA_DUPLICAR => derechos::TRANSFERIR | derechos::DUPLICAR,
                _ => return Err(Error::ArgumentoInvalido),
            };
            if entrada.derechos & necesarios != necesarios {
                return Err(Error::SinDerechos);
            }
            let objeto_ptr = Arc::as_ptr(&entrada.objeto).cast::<()>();
            if prohibido.contains(&objeto_ptr) {
                return Err(Error::ArgumentoInvalido);
            }
            let nuevos = reducir(entrada.derechos, pedida.derechos)?;
            entradas.push(Entrada { objeto: entrada.objeto.clone(), derechos: nuevos });
        }
        // Todo validado: desde aquí no hay errores.
        let mut movidas = 0usize;
        for (pedida, entrada) in pedidas.iter().zip(entradas) {
            if pedida.operacion == MANIJA_MOVER {
                let vieja = match interno.vaciar(pedida.manija) {
                    Ok(vieja) => vieja,
                    Err(_) => panic!("manijas: manija validada desapareció bajo el candado"),
                };
                movidas += 1;
                // La manija movida sigue abierta (en vuelo): su cuenta no cambia.
                drop(vieja);
                salida.push(ManijaEnVuelo { objeto: Some(entrada.objeto), derechos: entrada.derechos });
            } else {
                abrir_manija(&entrada.objeto);
                salida.push(ManijaEnVuelo { objeto: Some(entrada.objeto), derechos: entrada.derechos });
            }
        }
        drop(interno);
        self.descargar(movidas);
        Ok(salida)
    }

    /// Pone en la tabla manijas recibidas, todas o ninguna. Si falla, las
    /// devuelve intactas.
    pub fn poner_en_vuelo(&self, manijas: Vec<ManijaEnVuelo>) -> Result<Vec<(Manija, TipoYDerechos)>, (Error, Vec<ManijaEnVuelo>)> {
        let mut salida: Vec<(Manija, TipoYDerechos)> = Vec::new();
        if salida.try_reserve_exact(manijas.len()).is_err() {
            return Err((Error::SinMemoria, manijas));
        }
        if let Err(error) = self.cargar(manijas.len()) {
            return Err((error, manijas));
        }
        let mut interno = self.interno.escribir();
        if let Err(error) = interno.preparar(manijas.len()) {
            drop(interno);
            self.descargar(manijas.len());
            return Err((error, manijas));
        }
        for manija in manijas {
            let entrada = manija.tomar();
            let info = TipoYDerechos { tipo: entrada.objeto.tipo() as u32, derechos: entrada.derechos };
            let nueva = interno.ocupar(entrada);
            salida.push((nueva, info));
        }
        Ok(salida)
    }

    /// Quita manijas recién puestas por `poner_en_vuelo` y las deja en vuelo
    /// en `destino`, en el mismo orden (para deshacer una lectura cuya copia a
    /// usuario falló). `destino` ya debe tener lugar para todas: deshacer no
    /// puede fallar.
    pub fn retirar_en_vuelo(&self, manijas: &[Manija], destino: &mut Vec<ManijaEnVuelo>) {
        assert!(
            destino.capacity() - destino.len() >= manijas.len(),
            "manijas: se deshizo una entrega sin lugar reservado"
        );
        {
            let mut interno = self.interno.escribir();
            for &manija in manijas {
                match interno.vaciar(manija) {
                    Ok(entrada) => destino.push(ManijaEnVuelo { objeto: Some(entrada.objeto), derechos: entrada.derechos }),
                    Err(_) => panic!("manijas: no se encontró una manija recién puesta"),
                }
            }
        }
        self.descargar(manijas.len());
    }
}

impl Default for TablaManijas {
    fn default() -> TablaManijas {
        TablaManijas::new()
    }
}

/// Tipo y derechos de una manija recibida.
#[derive(Clone, Copy, Debug)]
pub struct TipoYDerechos {
    pub tipo: u32,
    pub derechos: u32,
}
