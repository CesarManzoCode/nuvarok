//! Tabla de manijas de un proceso.
//!
//! Una manija (`u32`, nunca 0) es `generacion << 20 | indice`: el índice
//! elige la ranura y la generación (1..=4095) cambia cada vez que la ranura se
//! libera, así una manija vieja no nombra al objeto que ocupó después su
//! ranura (I-011, sección 2). Una ranura cuya generación se agotaría se retira
//! para siempre.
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
//! (`Grupo::cargar_manijas`), que aplica su límite.

use alloc::sync::Arc;
use alloc::vec::Vec;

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
/// Fin de la lista de ranuras libres.
const SIN_LIBRE: u32 = u32::MAX;

/// Tabla de manijas. Ver la documentación del módulo.
pub struct TablaManijas {
    interno: CandadoLectura<Interno>,
    grupo: Option<Arc<Grupo>>,
}

struct Interno {
    ranuras: Vec<Ranura>,
    /// Primera ranura libre (`SIN_LIBRE` si no hay).
    libre: u32,
    ocupadas: usize,
    /// `cerrar_todas` ya corrió: no se agregan más manijas.
    cerrada: bool,
}

struct Ranura {
    generacion: u32,
    entrada: Option<Entrada>,
    siguiente_libre: u32,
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
fn reducir(tiene: u32, pedidos: u32) -> Result<u32, Error> {
    if pedidos == derechos::MISMOS {
        return Ok(tiene);
    }
    if pedidos & !tiene != 0 {
        return Err(Error::SinDerechos);
    }
    Ok(pedidos)
}

impl Interno {
    fn entrada(&self, manija: Manija) -> Result<&Entrada, Error> {
        let (indice, generacion) = partir(manija);
        let indice = indice as usize;
        if generacion == 0 || indice >= self.ranuras.len() {
            return Err(Error::ManijaInvalida);
        }
        let ranura = &self.ranuras[acotar_indice(indice, self.ranuras.len())];
        match &ranura.entrada {
            Some(entrada) if ranura.generacion == generacion => Ok(entrada),
            _ => Err(Error::ManijaInvalida),
        }
    }

    fn entrada_mut(&mut self, manija: Manija) -> Result<&mut Entrada, Error> {
        let (indice, generacion) = partir(manija);
        let indice = indice as usize;
        if generacion == 0 || indice >= self.ranuras.len() {
            return Err(Error::ManijaInvalida);
        }
        let largo = self.ranuras.len();
        let ranura = &mut self.ranuras[acotar_indice(indice, largo)];
        match &mut ranura.entrada {
            Some(entrada) if ranura.generacion == generacion => Ok(entrada),
            _ => Err(Error::ManijaInvalida),
        }
    }

    /// Lugar para `cantidad` manijas nuevas: reserva memoria sin ocupar nada.
    fn preparar(&mut self, cantidad: usize) -> Result<(), Error> {
        if self.cerrada {
            return Err(Error::EstadoIncorrecto);
        }
        let mut libres = 0usize;
        let mut actual = self.libre;
        while actual != SIN_LIBRE && libres < cantidad {
            libres += 1;
            actual = self.ranuras[actual as usize].siguiente_libre;
        }
        let faltan = cantidad - libres;
        if faltan == 0 {
            return Ok(());
        }
        if self.ranuras.len() + faltan > MAX_MANIJAS {
            return Err(Error::SinRecursos);
        }
        self.ranuras.try_reserve(faltan).map_err(|_| Error::SinMemoria)?;
        Ok(())
    }

    /// Ocupa una ranura (con lugar ya preparado) y devuelve la manija.
    fn ocupar(&mut self, entrada: Entrada) -> Manija {
        let indice = if self.libre != SIN_LIBRE {
            let indice = self.libre;
            let ranura = &mut self.ranuras[indice as usize];
            self.libre = ranura.siguiente_libre;
            ranura.siguiente_libre = SIN_LIBRE;
            ranura.entrada = Some(entrada);
            indice
        } else {
            assert!(
                self.ranuras.len() < self.ranuras.capacity() && self.ranuras.len() < MAX_MANIJAS,
                "manijas: se ocupó una ranura sin prepararla"
            );
            let indice = self.ranuras.len() as u32;
            self.ranuras.push(Ranura { generacion: 1, entrada: Some(entrada), siguiente_libre: SIN_LIBRE });
            indice
        };
        self.ocupadas += 1;
        armar(indice, self.ranuras[indice as usize].generacion)
    }

    /// Vacía la ranura de una manija válida y devuelve su entrada.
    fn vaciar(&mut self, manija: Manija) -> Result<Entrada, Error> {
        self.entrada(manija)?;
        let (indice, _) = partir(manija);
        let ranura = &mut self.ranuras[indice as usize];
        let entrada = match ranura.entrada.take() {
            Some(entrada) => entrada,
            None => panic!("manijas: ranura validada sin entrada"),
        };
        if ranura.generacion < MAX_GENERACION {
            ranura.generacion += 1;
            ranura.siguiente_libre = self.libre;
            self.libre = indice;
        }
        self.ocupadas -= 1;
        Ok(entrada)
    }
}

impl TablaManijas {
    /// Tabla vacía, sin grupo (sin límite de grupo).
    pub const fn new() -> TablaManijas {
        TablaManijas {
            interno: CandadoLectura::new(Interno { ranuras: Vec::new(), libre: SIN_LIBRE, ocupadas: 0, cerrada: false }),
            grupo: None,
        }
    }

    /// Tabla vacía cuyas manijas se cargan a `grupo`.
    pub fn con_grupo(grupo: Arc<Grupo>) -> TablaManijas {
        TablaManijas {
            interno: CandadoLectura::new(Interno { ranuras: Vec::new(), libre: SIN_LIBRE, ocupadas: 0, cerrada: false }),
            grupo: Some(grupo),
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

    /// Cierra todas las manijas y no admite más (fin del proceso).
    pub fn cerrar_todas(&self) {
        let ranuras = {
            let mut interno = self.interno.escribir();
            interno.cerrada = true;
            interno.libre = SIN_LIBRE;
            interno.ocupadas = 0;
            core::mem::take(&mut interno.ranuras)
        };
        let mut cerradas = 0usize;
        for ranura in ranuras {
            if let Some(entrada) = ranura.entrada {
                cerradas += 1;
                cerrar_manija(&entrada.objeto);
            }
        }
        self.descargar(cerradas);
    }

    /// Manijas abiertas en la tabla.
    pub fn cantidad(&self) -> usize {
        self.interno.leer().ocupadas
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
        let mut interno = self.interno.escribir();
        let mut entradas: Vec<Entrada> = Vec::new();
        entradas.try_reserve_exact(pedidas.len()).map_err(|_| Error::SinMemoria)?;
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
