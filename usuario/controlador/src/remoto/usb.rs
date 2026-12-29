//! Una función USB por un canal: `Cliente` implementa `AparatoUsb` y el servicio
//! `usb` está del otro lado. Lo que comparten los dos (`orden`, `Tablero`,
//! `Ficha`, `Mapa`) también está aquí.
//!
//! # Cómo viaja una transferencia
//! Los datos no pasan por el canal ni por el núcleo. Las **zonas** son memoria
//! que ven los dos y que el servicio tiene fijada para el controlador: el
//! aparato lee y escribe en ella. El **tablero** son dos anillos en memoria
//! compartida: el cliente deja ahí lo que pide y el servicio lo que terminó. El
//! cliente solo toca el timbre (un mensaje sin respuesta) si el servicio se
//! había dormido, así que con caudal muchas transferencias van en un solo
//! aviso. Lo que termina llega directo al puerto del cliente, un aviso por
//! transferencia, como lo pide `AparatoUsb::encolar`.
//!
//! Por el canal van solo las órdenes que cambian algo (alternativas, cancelar,
//! reiniciar…). El servicio las atiende en su hilo, en orden.
//!
//! # Lo que un lado cree del otro
//! Nada: los dos copian de la memoria compartida antes de mirar, y comprueban.
//! Los índices propios de cada anillo se guardan aparte.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicU32, Ordering, fence};

use biblioteca as nv;
use nv::canal::{Adjunto, Mensaje};
use nv::interfaz::{TipoObjeto, derechos, mapeo, modo_espera, senales};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Memoria, Puerto};

use crate::avisos::Avisos;
use crate::buses::usb::{AparatoUsb, Interfaz, PaqueteIsocrono, Pedido, Punto, Terminada, TipoPunto, Transferencia, Velocidad};
use crate::fallo::{Causa, Con, Fallo};

const PAGINA: usize = 4096;

/// La primera palabra de una petición. La respuesta empieza con `[causa][error]`
/// (0 y 0 si fue bien) y sigue con sus datos o con el texto del fallo.
pub mod orden {
    /// Sin parámetros; vuelven la memoria de la ficha y la del tablero, y el
    /// largo de la ficha.
    pub const PRESENTAR: u32 = 1;
    /// El cliente no usa el aparato hasta que el sistema despierte. Sin respuesta.
    pub const QUIETO: u32 = 2;
    /// `[interfaz]`; vuelve la ficha.
    pub const TOMAR: u32 = 16;
    /// `[interfaz][alternativa]`.
    pub const ALTERNAR: u32 = 17;
    /// `[configuración]`; vuelve la ficha.
    pub const CONFIGURAR: u32 = 18;
    /// `[largo]`; vuelven la memoria de una zona y su número.
    pub const ZONA: u32 = 19;
    /// `[clave, 8 bytes]` y un puerto; vuelve el número del aviso.
    pub const AVISO: u32 = 20;
    /// `[punto]`.
    pub const CANCELAR: u32 = 21;
    /// `[punto]`.
    pub const DESPEJAR: u32 = 22;
    /// `[cuántas]` y un byte por punto; vuelve cuántas dio.
    pub const CORRIENTES: u32 = 23;
    /// Vuelve la microtrama.
    pub const TRAMA: u32 = 24;
    pub const REINICIAR: u32 = 25;
    /// `[despertar]`.
    pub const SUSPENDER: u32 = 26;
    pub const REANUDAR: u32 = 27;
    /// `[id, 8 bytes]`: el texto del fallo de una transferencia.
    pub const TEXTO: u32 = 28;
    /// Hay algo en el anillo. Sin respuesta.
    pub const TIMBRE: u32 = 29;
}

pub fn codigo_causa(c: Causa) -> (u32, i32) {
    match c {
        Causa::NoSoportado => (1, 0),
        Causa::Ausente => (2, 0),
        Causa::PlazoVencido => (3, 0),
        Causa::Protocolo => (4, 0),
        Causa::Rechazado => (5, 0),
        Causa::Lleno => (6, 0),
        Causa::Suspendido => (7, 0),
        Causa::Argumento => (8, 0),
        Causa::FaltaFirmware => (9, 0),
        Causa::Sistema(e) => (10, -(e as i32)),
        Causa::NoEsSuyo => (11, 0),
    }
}

fn causa_de(codigo: u32, error: i32) -> Causa {
    match codigo {
        1 => Causa::NoSoportado,
        2 => Causa::Ausente,
        3 => Causa::PlazoVencido,
        5 => Causa::Rechazado,
        6 => Causa::Lleno,
        7 => Causa::Suspendido,
        8 => Causa::Argumento,
        9 => Causa::FaltaFirmware,
        10 => Causa::Sistema(Error::desde_codigo(i64::from(error)).unwrap_or(Error::Interno)),
        11 => Causa::NoEsSuyo,
        _ => Causa::Protocolo,
    }
}

// --- La memoria compartida ----------------------------------------------------------------

/// Memoria que ven los dos lados. El otro puede escribirla en cualquier momento:
/// solo se copia a ella y de ella.
pub struct Mapa {
    memoria: Memoria,
    direccion: usize,
    largo: usize,
}

impl Mapa {
    /// Memoria nueva, en cero; `largo` se sube a páginas enteras.
    pub fn crear(largo: usize) -> Result<Mapa, Fallo> {
        let largo = largo.max(1).checked_next_multiple_of(PAGINA).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "una memoria de ese largo"))?;
        Mapa::abrir(Memoria::crear(largo as u64).con("MemoriaCrear para una función USB")?, largo)
    }

    /// Mapea la que dio el otro lado.
    pub fn abrir(memoria: Memoria, largo: usize) -> Result<Mapa, Fallo> {
        if largo == 0 || largo % PAGINA != 0 || memoria.tamano().con("MemoriaTamano")? < largo as u64 {
            return Err(Fallo::protocolo("la memoria compartida de una función USB no mide lo que dice"));
        }
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear para una función USB")?;
        Ok(Mapa { memoria, direccion, largo })
    }

    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    fn en(&self, d: usize, largo: usize) -> Result<usize, Fallo> {
        match d.checked_add(largo) {
            Some(fin) if fin <= self.largo => Ok(self.direccion + d),
            _ => Err(Fallo::protocolo(format!("{} bytes en {} no caben en una memoria compartida de {}", largo, d, self.largo))),
        }
    }

    pub fn copiar_a(&self, d: usize, datos: &[u8]) -> Result<(), Fallo> {
        let destino = self.en(d, datos.len())?;
        // SEGURIDAD: el rango está dentro del mapeo propio y `datos` es otra memoria.
        unsafe { core::ptr::copy_nonoverlapping(datos.as_ptr(), destino as *mut u8, datos.len()) };
        Ok(())
    }

    pub fn copiar_de(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo> {
        let origen = self.en(d, destino.len())?;
        // SEGURIDAD: el rango está dentro del mapeo propio y `destino` es otra memoria.
        unsafe { core::ptr::copy_nonoverlapping(origen as *const u8, destino.as_mut_ptr(), destino.len()) };
        Ok(())
    }

    /// Una copia de esos bytes.
    pub fn bytes(&self, d: usize, largo: usize) -> Result<Vec<u8>, Fallo> {
        self.en(d, largo)?;
        let mut v = Vec::new();
        v.try_reserve_exact(largo).map_err(|_| Fallo::sistema("un búfer para una transferencia USB", Error::SinMemoria))?;
        v.resize(largo, 0);
        self.copiar_de(d, &mut v)?;
        Ok(v)
    }
}

impl Drop for Mapa {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es propio y nadie más tiene su dirección.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Lugares de cada anillo del tablero. Un cliente no tiene más transferencias
/// que estas sin recoger.
pub const LUGARES: u32 = 256;

/// Clases de transferencia de una `Entrada`.
pub mod clase {
    pub const CONTROL: u8 = 0;
    pub const NORMAL: u8 = 1;
    pub const ISOCRONA: u8 = 2;
}

/// `Entrada::zona` de la que no lleva datos.
pub const SIN_ZONA: u32 = u32::MAX;

/// Una transferencia pedida.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Entrada {
    pub id: u64,
    /// En las de control.
    pub setup: [u8; 8],
    /// Los datos: `largo` bytes en `desplazamiento` (una página) de esa zona. En
    /// una isócrona les siguen, desde el próximo múltiplo de 16, los paquetes
    /// (`BYTES_PAQUETE` cada uno): entran con su largo y vuelven con lo que pasó.
    pub zona: u32,
    pub desplazamiento: u32,
    pub largo: u32,
    pub paquetes: u32,
    /// A quién se avisa (`orden::AVISO`).
    pub aviso: u32,
    pub corriente: u32,
    pub punto: u8,
    pub clase: u8,
    /// Termina con un paquete vacío si hace falta.
    pub vacio: u8,
    pub _relleno: [u8; 21],
}

/// Una transferencia terminada.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Salida {
    pub id: u64,
    pub largo: u32,
    pub trama: u32,
    /// 0 si fue bien; si no, la de `codigo_causa`, y el texto se pide con
    /// `orden::TEXTO`.
    pub causa: u32,
    pub error: i32,
    pub _relleno: [u32; 2],
}

/// Un paquete isócrono en la zona: desplazamiento, largo y si fue bien.
pub const BYTES_PAQUETE: usize = 12;

pub fn paquetes_en(largo: usize) -> usize {
    largo.next_multiple_of(16)
}

pub fn paquete_a_bytes(p: &PaqueteIsocrono) -> [u8; BYTES_PAQUETE] {
    let mut b = [0u8; BYTES_PAQUETE];
    b[..4].copy_from_slice(&p.desplazamiento.to_le_bytes());
    b[4..8].copy_from_slice(&p.largo.to_le_bytes());
    b[8] = u8::from(p.bien);
    b
}

pub fn paquetes_de(bytes: &[u8]) -> Vec<PaqueteIsocrono> {
    bytes
        .chunks_exact(BYTES_PAQUETE)
        .map(|b| PaqueteIsocrono {
            desplazamiento: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            largo: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            bien: b[8] != 0,
        })
        .collect()
}

const DUERME: usize = 0;
const AUSENTE: usize = 4;
/// Un anillo: dónde están la cola, la cabeza (cada una en su línea de caché) y
/// los lugares.
struct Anillo {
    cola: usize,
    cabeza: usize,
    lugares: usize,
}
const PEDIDOS: Anillo = Anillo { cola: 64, cabeza: 128, lugares: PAGINA };
const TERMINADAS: Anillo =
    Anillo { cola: 192, cabeza: 256, lugares: PAGINA + LUGARES as usize * size_of::<Entrada>() };
/// Bytes del tablero.
pub const LARGO_TABLERO: usize = TERMINADAS.lugares + LUGARES as usize * size_of::<Salida>();

const _: () = {
    assert!(size_of::<Entrada>() == 64 && size_of::<Salida>() == 32);
    assert!(LARGO_TABLERO % PAGINA == 0);
};

/// Los dos anillos. Cada lado guarda su propio índice (`propio`) de cada uno.
pub struct Tablero(Mapa);

impl Tablero {
    pub fn crear() -> Result<Tablero, Fallo> {
        Mapa::crear(LARGO_TABLERO).map(Tablero)
    }

    fn abrir(memoria: Memoria) -> Result<Tablero, Fallo> {
        Mapa::abrir(memoria, LARGO_TABLERO).map(Tablero)
    }

    pub fn memoria(&self) -> &Memoria {
        self.0.memoria()
    }

    fn atomico(&self, d: usize) -> &AtomicU32 {
        // SEGURIDAD: `d` es una de las constantes de arriba, múltiplo de 4 y
        // dentro de la primera página del mapeo, que vive tanto como `self`.
        unsafe { &*((self.0.direccion + d) as *const AtomicU32) }
    }

    /// `T` es `Entrada` o `Salida`: solo enteros, cualquier valor es válido.
    fn poner<T: Copy>(&self, a: &Anillo, propio: &mut u32, valor: T) -> bool {
        if propio.wrapping_sub(self.atomico(a.cabeza).load(Ordering::Acquire)) >= LUGARES {
            return false;
        }
        let d = a.lugares + (*propio % LUGARES) as usize * size_of::<T>();
        // SEGURIDAD: el lugar está dentro del mapeo y alineado con `T`.
        unsafe { ((self.0.direccion + d) as *mut T).write_volatile(valor) };
        *propio = propio.wrapping_add(1);
        self.atomico(a.cola).store(*propio, Ordering::Release);
        true
    }

    fn sacar<T: Copy>(&self, a: &Anillo, propio: &mut u32) -> Option<T> {
        let hay = self.atomico(a.cola).load(Ordering::Acquire).wrapping_sub(*propio);
        if hay == 0 || hay > LUGARES {
            return None;
        }
        let d = a.lugares + (*propio % LUGARES) as usize * size_of::<T>();
        // SEGURIDAD: el lugar está dentro del mapeo y alineado con `T`; se copia
        // una vez y solo se mira la copia.
        let valor = unsafe { ((self.0.direccion + d) as *const T).read_volatile() };
        *propio = propio.wrapping_add(1);
        self.atomico(a.cabeza).store(*propio, Ordering::Release);
        Some(valor)
    }

    /// `false` si no hay lugar.
    fn poner_pedido(&self, propio: &mut u32, e: Entrada) -> bool {
        self.poner(&PEDIDOS, propio, e)
    }

    pub fn sacar_pedido(&self, propio: &mut u32) -> Option<Entrada> {
        self.sacar(&PEDIDOS, propio)
    }

    /// `false` si el cliente no recogió: tiene más de `LUGARES`.
    pub fn poner_terminada(&self, propio: &mut u32, s: Salida) -> bool {
        self.poner(&TERMINADAS, propio, s)
    }

    fn sacar_terminada(&self, propio: &mut u32) -> Option<Salida> {
        self.sacar(&TERMINADAS, propio)
    }

    /// El servicio va a dejar de mirar los pedidos. `false` si ya hay uno: que
    /// lo mire antes.
    pub fn dormir(&self, propio: u32) -> bool {
        self.atomico(DUERME).store(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        if self.atomico(PEDIDOS.cola).load(Ordering::SeqCst) == propio {
            return true;
        }
        self.atomico(DUERME).store(0, Ordering::SeqCst);
        false
    }

    /// `true` si, tras poner un pedido, hay que tocar el timbre.
    fn hay_que_despertar(&self) -> bool {
        fence(Ordering::SeqCst);
        self.atomico(DUERME).swap(0, Ordering::SeqCst) != 0
    }

    pub fn marcar_ausente(&self) {
        self.atomico(AUSENTE).store(1, Ordering::SeqCst);
    }

    fn ausente(&self) -> bool {
        self.atomico(AUSENTE).load(Ordering::SeqCst) != 0
    }
}

// --- La ficha -----------------------------------------------------------------------------

/// Lo que el cliente sabe del aparato sin preguntar.
#[derive(Clone, Debug)]
pub struct Ficha {
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    pub velocidad: Velocidad,
    pub textos: [String; 3],
    pub ruta: String,
    /// Los descriptores del aparato y de su configuración, crudos.
    pub aparato: Vec<u8>,
    pub configuracion: Vec<u8>,
    pub interfaces: Vec<Interfaz>,
    /// Lo que admite el anfitrión en una transferencia, y en una isócrona.
    pub max_transferencia: u32,
    pub max_paquetes: u32,
}

const VELOCIDADES: [Velocidad; 5] = [Velocidad::Baja, Velocidad::Completa, Velocidad::Alta, Velocidad::Super, Velocidad::SuperPlus];
const TIPOS: [TipoPunto; 4] = [TipoPunto::Control, TipoPunto::Isocrono, TipoPunto::Bulk, TipoPunto::Interrupcion];

fn poner_bloque(v: &mut Vec<u8>, b: &[u8]) {
    v.extend_from_slice(&(b.len() as u32).to_le_bytes());
    v.extend_from_slice(b);
}

/// Lee de a poco, sin pasarse.
struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    fn fijo<const N: usize>(&mut self) -> Result<[u8; N], Fallo> {
        let (b, resto) = self.0.split_first_chunk::<N>().ok_or_else(corto)?;
        self.0 = resto;
        Ok(*b)
    }

    fn u16(&mut self) -> Result<u16, Fallo> {
        self.fijo().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, Fallo> {
        self.fijo().map(u32::from_le_bytes)
    }

    fn bloque(&mut self) -> Result<&'a [u8], Fallo> {
        let largo = self.u32()? as usize;
        let (b, resto) = self.0.split_at_checked(largo).ok_or_else(corto)?;
        self.0 = resto;
        Ok(b)
    }

    fn texto(&mut self) -> Result<String, Fallo> {
        Ok(String::from_utf8_lossy(self.bloque()?).into_owned())
    }
}

fn corto() -> Fallo {
    Fallo::protocolo("el servicio USB mandó menos de lo que dice")
}

impl Ficha {
    pub fn a_bytes(&self) -> Vec<u8> {
        let mut v = Vec::new();
        for n in [self.fabricante, self.producto, self.version] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        v.push(VELOCIDADES.iter().position(|x| *x == self.velocidad).unwrap_or(0) as u8);
        for n in [self.max_transferencia, self.max_paquetes] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        for t in &self.textos {
            poner_bloque(&mut v, t.as_bytes());
        }
        poner_bloque(&mut v, self.ruta.as_bytes());
        poner_bloque(&mut v, &self.aparato);
        poner_bloque(&mut v, &self.configuracion);
        v.extend_from_slice(&(self.interfaces.len() as u32).to_le_bytes());
        for i in &self.interfaces {
            v.extend_from_slice(&[i.numero, i.alternativa, i.clase, i.subclase, i.protocolo, i.puntos.len().min(255) as u8]);
            for p in i.puntos.iter().take(255) {
                let tipo = TIPOS.iter().position(|x| *x == p.tipo).unwrap_or(0) as u8;
                v.extend_from_slice(&[p.direccion, tipo, p.atributos, p.por_intervalo, p.intervalo, p.rafaga]);
                v.extend_from_slice(&p.paquete_maximo.to_le_bytes());
                v.extend_from_slice(&p.corrientes.to_le_bytes());
            }
            poner_bloque(&mut v, i.nombre.as_bytes());
            poner_bloque(&mut v, &i.extra);
        }
        v
    }

    fn leer(bytes: &[u8]) -> Result<Ficha, Fallo> {
        let mut l = Lector(bytes);
        let (fabricante, producto, version) = (l.u16()?, l.u16()?, l.u16()?);
        let [v] = l.fijo()?;
        let mut f = Ficha {
            fabricante,
            producto,
            version,
            velocidad: *VELOCIDADES.get(usize::from(v)).ok_or_else(|| Fallo::protocolo(format!("velocidad USB {}", v)))?,
            max_transferencia: l.u32()?,
            max_paquetes: l.u32()?,
            textos: [l.texto()?, l.texto()?, l.texto()?],
            ruta: l.texto()?,
            aparato: l.bloque()?.to_vec(),
            configuracion: l.bloque()?.to_vec(),
            interfaces: Vec::new(),
        };
        for _ in 0..l.u32()? {
            let [numero, alternativa, clase, subclase, protocolo, cuantos] = l.fijo()?;
            let mut puntos = Vec::with_capacity(usize::from(cuantos));
            for _ in 0..cuantos {
                let [direccion, tipo, atributos, por_intervalo, intervalo, rafaga] = l.fijo()?;
                puntos.push(Punto {
                    direccion,
                    tipo: TIPOS[usize::from(tipo & 3)],
                    atributos,
                    paquete_maximo: l.u16()?,
                    por_intervalo,
                    intervalo,
                    rafaga,
                    corrientes: l.u32()?,
                });
            }
            f.interfaces.push(Interfaz { numero, alternativa, clase, subclase, protocolo, nombre: l.texto()?, puntos, extra: l.bloque()?.to_vec() });
        }
        Ok(f)
    }
}

// --- El cliente ---------------------------------------------------------------------------

/// Lo que se espera a que el servicio conteste una orden: puede estar enumerando
/// otro aparato o reiniciando este.
const PLAZO_ORDEN: Duracion = Duracion::desde_s(20);
/// Cada zona mide al menos esto.
const ZONA_MINIMA: usize = 1024 * 1024;
/// Claves del puerto propio: las terminadas de las llamadas que esperan, y el
/// cierre del canal.
const CLAVE_TERMINADA: u64 = 0;
const CLAVE_CIERRE: u64 = 1;

struct Zona {
    mapa: Mapa,
    /// Las páginas tomadas.
    tomadas: Vec<bool>,
}

/// Un trozo de una zona.
#[derive(Clone, Copy)]
struct Trozo {
    zona: u32,
    pagina: usize,
    paginas: usize,
}

/// Una transferencia sin recoger.
struct Viva {
    trozo: Option<Trozo>,
    entrada: bool,
    largo: usize,
    paquetes: usize,
    /// El de quien escribió, que vuelve con ella.
    bufer: Vec<u8>,
    salida: Option<Salida>,
}

struct Dentro {
    tablero: Tablero,
    /// Los índices propios de los anillos.
    pedidos: u32,
    terminadas: u32,
    siguiente_id: u64,
    vivas: BTreeMap<u64, Viva>,
    zonas: Vec<Zona>,
    /// Las claves de los avisos que ya conoce el servicio, por su número.
    avisos: Vec<u64>,
}

/// Una función de un aparato que maneja el servicio `usb`.
pub struct Cliente {
    canal: Canal,
    /// Donde esperan las llamadas con plazo.
    puerto: Puerto,
    cerrado: Cell<bool>,
    ficha: Ficha,
    dentro: RefCell<Dentro>,
}

fn se_fue() -> Fallo {
    Fallo::ausente("USB")
}

/// Hace una orden por el canal; vuelven los datos de la respuesta (tras la
/// causa) y sus manijas.
fn pedir(canal: &Canal, orden: u32, parametros: &[u8], manijas: &[Adjunto<'_>]) -> Result<Mensaje, Fallo> {
    let mut bytes = Vec::with_capacity(4 + parametros.len());
    bytes.extend_from_slice(&orden.to_le_bytes());
    bytes.extend_from_slice(parametros);
    let mut m = match canal.llamar_con_manijas(&bytes, manijas, plazo_en(PLAZO_ORDEN)) {
        Ok(m) => m,
        Err(Error::ParCerrado) => return Err(se_fue()),
        Err(e) => return Err(Fallo::sistema(&format!("la orden {} al servicio USB", orden), e)),
    };
    let mut l = Lector(&m.datos);
    let (causa, error) = (l.u32()?, l.u32()? as i32);
    if causa != 0 {
        return Err(Fallo::nuevo(causa_de(causa, error), String::from_utf8_lossy(l.0).into_owned()));
    }
    m.datos.drain(..8);
    Ok(m)
}

fn sacar_memoria(m: &mut Mensaje) -> Result<Memoria, Fallo> {
    let i = m.manijas.iter().position(|x| x.tipo == Some(TipoObjeto::Memoria));
    let i = i.ok_or_else(|| Fallo::protocolo("el servicio USB no mandó la memoria"))?;
    Ok(Memoria::desde_manija(m.manijas.remove(i).manija))
}

/// La ficha viene en su propia memoria: puede no caber en un mensaje.
fn sacar_ficha(m: &mut Mensaje) -> Result<Ficha, Fallo> {
    let memoria = sacar_memoria(m)?;
    let largo = Lector(&m.datos).u32()? as usize;
    if memoria.tamano().con("MemoriaTamano")? < largo as u64 {
        return Err(corto());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(largo).map_err(|_| Fallo::sistema("la ficha de un aparato USB", Error::SinMemoria))?;
    bytes.resize(largo, 0);
    memoria.leer(0, &mut bytes).con("MemoriaLeer de la ficha USB")?;
    Ficha::leer(&bytes)
}

impl Dentro {
    /// Junta lo que el servicio dejó terminado.
    fn juntar(&mut self) {
        while let Some(s) = self.tablero.sacar_terminada(&mut self.terminadas) {
            if let Some(v) = self.vivas.get_mut(&s.id) {
                v.salida = Some(s);
            }
        }
    }

    /// Páginas libres seguidas para `largo` bytes; si no hay, otra zona.
    fn tomar(&mut self, canal: &Canal, largo: usize) -> Result<Trozo, Fallo> {
        let paginas = largo.div_ceil(PAGINA);
        for (n, z) in self.zonas.iter_mut().enumerate() {
            let mut libres = 0;
            for i in 0..z.tomadas.len() {
                libres = if z.tomadas[i] { 0 } else { libres + 1 };
                if libres == paginas {
                    let pagina = i + 1 - paginas;
                    z.tomadas[pagina..=i].fill(true);
                    return Ok(Trozo { zona: n as u32, pagina, paginas });
                }
            }
        }
        let medida = (paginas * PAGINA).max(ZONA_MINIMA);
        let pedida = u32::try_from(medida).map_err(|_| Fallo::nuevo(Causa::Argumento, format!("una transferencia de {} bytes", largo)))?;
        let mut m = pedir(canal, orden::ZONA, &pedida.to_le_bytes(), &[])?;
        let numero = Lector(&m.datos).u32()?;
        if numero as usize != self.zonas.len() {
            return Err(Fallo::protocolo("el servicio USB numeró mal una zona"));
        }
        let mapa = Mapa::abrir(sacar_memoria(&mut m)?, medida)?;
        let mut tomadas = alloc::vec![false; medida / PAGINA];
        tomadas[..paginas].fill(true);
        self.zonas.push(Zona { mapa, tomadas });
        Ok(Trozo { zona: numero, pagina: 0, paginas })
    }

    fn soltar(&mut self, t: Trozo) {
        if let Some(z) = self.zonas.get_mut(t.zona as usize) {
            z.tomadas[t.pagina..t.pagina + t.paginas].fill(false);
        }
    }

    fn mapa(&self, t: Trozo) -> Result<(&Mapa, usize), Fallo> {
        let z = self.zonas.get(t.zona as usize).ok_or_else(|| Fallo::protocolo("una zona que no existe"))?;
        Ok((&z.mapa, t.pagina * PAGINA))
    }

    /// Lleva a la zona lo que sale y los largos de los paquetes.
    fn llenar(&self, t: Trozo, salen: Option<&[u8]>, largo: usize, paquetes: &[u32]) -> Result<(), Fallo> {
        let (mapa, base) = self.mapa(t)?;
        if let Some(b) = salen {
            mapa.copiar_a(base, b)?;
        }
        let (mut desplazamiento, mut d) = (0u32, base + paquetes_en(largo));
        for &largo in paquetes {
            mapa.copiar_a(d, &paquete_a_bytes(&PaqueteIsocrono { desplazamiento, largo, bien: false }))?;
            desplazamiento = desplazamiento.saturating_add(largo);
            d += BYTES_PAQUETE;
        }
        Ok(())
    }
}

/// Lo que se pide, antes de darle lugar en una zona.
struct Nueva<'a> {
    punto: u8,
    clase: u8,
    setup: [u8; 8],
    corriente: u16,
    vacio: bool,
    entrada: bool,
    /// Lo que sale; `None` si entra.
    salen: Option<&'a [u8]>,
    largo: usize,
    paquetes: &'a [u32],
    aviso: u32,
}

impl<'a> Nueva<'a> {
    fn normal(punto: u8, salen: Option<&'a [u8]>, largo: usize) -> Nueva<'a> {
        Nueva {
            punto,
            clase: clase::NORMAL,
            setup: [0; 8],
            corriente: 0,
            vacio: false,
            entrada: salen.is_none(),
            salen,
            largo,
            paquetes: &[],
            aviso: 0,
        }
    }

    fn isocrona(punto: u8, salen: Option<&'a [u8]>, largo: usize, paquetes: &'a [u32]) -> Nueva<'a> {
        Nueva { clase: clase::ISOCRONA, paquetes, ..Nueva::normal(punto, salen, largo) }
    }
}

impl Cliente {
    /// `canal`: el que dio el administrador al tomar el aparato.
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let mut m = pedir(&canal, orden::PRESENTAR, &[], &[])?;
        // En el orden en que las manda el servicio: la ficha y el tablero.
        let ficha = sacar_ficha(&mut m)?;
        let tablero = Tablero::abrir(sacar_memoria(&mut m)?)?;
        let puerto = Puerto::crear().con("PuertoCrear")?;
        puerto.observar(&canal, CLAVE_CIERRE, senales::PAR_CERRADO, modo_espera::UNA_VEZ).con("ObjetoEsperarAsincrono del canal USB")?;
        let c = Cliente {
            canal,
            puerto,
            cerrado: Cell::new(false),
            ficha,
            dentro: RefCell::new(Dentro {
                tablero,
                pedidos: 0,
                terminadas: 0,
                siguiente_id: 1,
                vivas: BTreeMap::new(),
                zonas: Vec::new(),
                avisos: Vec::new(),
            }),
        };
        // El 0 es el de las llamadas que esperan.
        c.registrar_aviso(&c.puerto, CLAVE_TERMINADA)?;
        Ok(c)
    }

    fn mandar(&self, orden: u32, parametros: &[u8]) -> Result<Mensaje, Fallo> {
        if self.cerrado.get() {
            return Err(se_fue());
        }
        pedir(&self.canal, orden, parametros, &[])
    }

    fn registrar_aviso(&self, puerto: &Puerto, clave: u64) -> Result<u32, Fallo> {
        let copia = puerto.duplicar(derechos::ESCRIBIR | derechos::TRANSFERIR | derechos::DUPLICAR).con("ManijaDuplicar del puerto de los avisos")?;
        let m = pedir(&self.canal, orden::AVISO, &clave.to_le_bytes(), &[Adjunto::igual(&copia)])?;
        let numero = Lector(&m.datos).u32()?;
        let mut d = self.dentro.borrow_mut();
        if numero as usize != d.avisos.len() {
            return Err(Fallo::protocolo("el servicio USB numeró mal un aviso"));
        }
        d.avisos.push(clave);
        Ok(numero)
    }

    fn poner(&self, n: &Nueva<'_>) -> Result<u64, Fallo> {
        if self.cerrado.get() || self.dentro.borrow().tablero.ausente() {
            return Err(se_fue());
        }
        if n.largo > self.ficha.max_transferencia as usize || n.paquetes.len() > self.ficha.max_paquetes as usize {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!(
                    "una transferencia de {} bytes y {} paquetes; este controlador admite {} y {}",
                    n.largo,
                    n.paquetes.len(),
                    self.ficha.max_transferencia,
                    self.ficha.max_paquetes
                ),
            ));
        }
        let mut d = self.dentro.borrow_mut();
        d.juntar();
        if d.vivas.len() >= LUGARES as usize {
            return Err(Fallo::nuevo(Causa::Lleno, format!("hay {} transferencias USB sin recoger", LUGARES)));
        }
        let total = if n.paquetes.is_empty() { n.largo } else { paquetes_en(n.largo) + n.paquetes.len() * BYTES_PAQUETE };
        let trozo = if total == 0 { None } else { Some(d.tomar(&self.canal, total)?) };
        if let Some(t) = trozo
            && let Err(f) = d.llenar(t, n.salen, n.largo, n.paquetes)
        {
            d.soltar(t);
            return Err(f);
        }
        let id = d.siguiente_id;
        d.siguiente_id += 1;
        let entrada = Entrada {
            id,
            setup: n.setup,
            zona: trozo.map_or(SIN_ZONA, |t| t.zona),
            desplazamiento: trozo.map_or(0, |t| (t.pagina * PAGINA) as u32),
            largo: n.largo as u32,
            paquetes: n.paquetes.len() as u32,
            aviso: n.aviso,
            corriente: u32::from(n.corriente),
            punto: n.punto,
            clase: n.clase,
            vacio: u8::from(n.vacio),
            _relleno: [0; 21],
        };
        let mut propio = d.pedidos;
        if !d.tablero.poner_pedido(&mut propio, entrada) {
            if let Some(t) = trozo {
                d.soltar(t);
            }
            return Err(Fallo::nuevo(Causa::Lleno, "el servicio USB no alcanza a leer los pedidos"));
        }
        d.pedidos = propio;
        d.vivas.insert(
            id,
            Viva { trozo, entrada: n.entrada, largo: n.largo, paquetes: n.paquetes.len(), bufer: Vec::new(), salida: None },
        );
        if d.tablero.hay_que_despertar() {
            let mut timbre = [0u8; 8];
            timbre[4..].copy_from_slice(&orden::TIMBRE.to_le_bytes());
            // Si no llega, es que el servicio cerró: el que espera lo ve cerrarse.
            if let Err(e) = self.canal.escribir_esperando(&timbre, plazo_en(Duracion::desde_s(2)))
                && e != Error::ParCerrado
            {
                return Err(Fallo::sistema("CanalEscribir al servicio USB", e));
            }
        }
        Ok(id)
    }

    /// Cómo terminó una transferencia; `None` si todavía no. `destino`: donde
    /// dejar lo leído, en vez de en `Terminada::datos`.
    fn sacar(&self, id: u64, destino: Option<&mut [u8]>) -> Option<Result<Terminada, Fallo>> {
        let mut d = self.dentro.borrow_mut();
        d.juntar();
        let Some(v) = d.vivas.get(&id) else {
            return Some(Err(Fallo::nuevo(Causa::Argumento, format!("la transferencia USB {} no existe o ya se recogió", id))));
        };
        let salida = match v.salida {
            Some(s) => s,
            // Con el canal cerrado ya no va a llegar.
            None if self.cerrado.get() => Salida { causa: codigo_causa(Causa::Ausente).0, ..Salida::default() },
            None => return None,
        };
        let v = d.vivas.remove(&id)?;
        let trozo = v.trozo;
        let terminada = if salida.causa == 0 { Some(armar(&d, v, &salida, destino)) } else { None };
        if let Some(t) = trozo {
            d.soltar(t);
        }
        drop(d);
        // Pedir el texto es una llamada: ya sin nada tomado.
        Some(terminada.unwrap_or_else(|| Err(self.fallo_de(&salida))))
    }

    fn fallo_de(&self, s: &Salida) -> Fallo {
        let causa = causa_de(s.causa, s.error);
        if causa == Causa::Ausente {
            return se_fue();
        }
        match self.mandar(orden::TEXTO, &s.id.to_le_bytes()) {
            Ok(m) => Fallo::nuevo(causa, String::from_utf8_lossy(&m.datos).into_owned()),
            Err(f) => Fallo::nuevo(causa, format!("una transferencia USB falló ({:?}) y no se pudo saber más: {}", causa, f)),
        }
    }

    /// Hace una transferencia y espera su fin; si vence el plazo, la cancela, y
    /// con ella lo demás que hubiera en ese punto.
    fn hacer(&self, n: &Nueva<'_>, mut destino: Option<&mut [u8]>, plazo_ms: u32) -> Result<usize, Fallo> {
        let limite = plazo_en(Duracion::desde_ms(u64::from(plazo_ms)));
        let id = self.poner(n)?;
        loop {
            if let Some(r) = self.sacar(id, destino.as_deref_mut()) {
                return r.map(|t| t.largo);
            }
            match self.puerto.esperar_uno(limite) {
                Ok(p) if p.clave == CLAVE_CIERRE => self.cerrado.set(true),
                Ok(_) | Err(Error::Interrumpido) => {}
                Err(Error::PlazoVencido) => break,
                Err(e) => return Err(Fallo::sistema("PuertoEsperar de una transferencia USB", e)),
            }
        }
        match self.cancelar(n.punto) {
            Err(f) if f.causa != Causa::Ausente => return Err(f.en("cancelar una transferencia USB que no terminó a tiempo")),
            // Se fue: lo que falte ya no llega.
            Err(_) => self.cerrado.set(true),
            Ok(()) => {}
        }
        match self.sacar(id, destino) {
            // Pudo terminar justo antes.
            Some(Ok(t)) => Ok(t.largo),
            Some(Err(f)) if f.causa != Causa::Suspendido => Err(f),
            _ => Err(Fallo::plazo(&format!("el punto {:#04x} en {} ms", n.punto, plazo_ms))),
        }
    }

    fn control(&self, p: Pedido, salen: Option<&[u8]>, destino: Option<&mut [u8]>, plazo_ms: u32) -> Result<usize, Fallo> {
        let largo = salen.map_or(0, |b| b.len()) + destino.as_ref().map_or(0, |b| b.len());
        let largo16 = u16::try_from(largo).map_err(|_| Fallo::nuevo(Causa::Argumento, format!("una transferencia de control de {} bytes", largo)))?;
        let entrada = destino.is_some();
        let tipo = (p.tipo & 0x7f) | if entrada { 0x80 } else { 0 };
        let n = Nueva {
            clase: clase::CONTROL,
            setup: crate::familias::usb::armar_setup(tipo, p.pedido, p.valor, p.indice, largo16),
            entrada,
            ..Nueva::normal(0, salen, largo)
        };
        self.hacer(&n, destino, plazo_ms)
    }

    /// Lo que cabe en una transferencia de ese punto, en paquetes enteros.
    fn parte(&self, punto: u8) -> usize {
        let paquete = self.ficha.interfaces.iter().flat_map(|i| &i.puntos).filter(|p| p.direccion == punto).map(|p| usize::from(p.paquete_maximo));
        let paquete = paquete.max().unwrap_or(1).max(1);
        let max = self.ficha.max_transferencia as usize;
        (max - max % paquete).max(paquete)
    }
}

/// Arma lo que recibe el cliente con lo que quedó en la zona.
fn armar(d: &Dentro, v: Viva, s: &Salida, destino: Option<&mut [u8]>) -> Result<Terminada, Fallo> {
    let largo = (s.largo as usize).min(v.largo);
    let mut t = Terminada { datos: v.bufer, largo, paquetes: Vec::new(), trama: s.trama };
    if let Some(trozo) = v.trozo {
        let (mapa, base) = d.mapa(trozo)?;
        if v.paquetes != 0 {
            t.paquetes = paquetes_de(&mapa.bytes(base + paquetes_en(v.largo), v.paquetes * BYTES_PAQUETE)?);
        }
        match destino {
            Some(b) => {
                let largo = largo.min(b.len());
                mapa.copiar_de(base, &mut b[..largo])?;
            }
            // En una isócrona los paquetes cortos dejan huecos: van todos.
            None if v.entrada => t.datos = mapa.bytes(base, if v.paquetes != 0 { v.largo } else { largo })?,
            None => {}
        }
    }
    Ok(t)
}

impl AparatoUsb for Cliente {
    fn fabricante(&self) -> u16 {
        self.ficha.fabricante
    }

    fn producto(&self) -> u16 {
        self.ficha.producto
    }

    fn version(&self) -> u16 {
        self.ficha.version
    }

    fn velocidad(&self) -> Velocidad {
        self.ficha.velocidad
    }

    fn textos(&self) -> (String, String, String) {
        let [a, b, c] = self.ficha.textos.clone();
        (a, b, c)
    }

    fn ruta(&self) -> String {
        self.ficha.ruta.clone()
    }

    fn descriptores(&self) -> (Vec<u8>, Vec<u8>) {
        (self.ficha.aparato.clone(), self.ficha.configuracion.clone())
    }

    fn interfaces(&self) -> Vec<Interfaz> {
        self.ficha.interfaces.clone()
    }

    fn tomar_interfaz(&mut self, numero: u8) -> Result<(), Fallo> {
        let mut m = self.mandar(orden::TOMAR, &u32::from(numero).to_le_bytes())?;
        self.ficha = sacar_ficha(&mut m)?;
        Ok(())
    }

    fn alternar(&mut self, interfaz: u8, alternativa: u8) -> Result<(), Fallo> {
        self.mandar(orden::ALTERNAR, &[interfaz, 0, 0, 0, alternativa, 0, 0, 0]).map(drop)
    }

    fn configurar(&mut self, configuracion: u8) -> Result<(), Fallo> {
        let mut m = self.mandar(orden::CONFIGURAR, &u32::from(configuracion).to_le_bytes())?;
        self.ficha = sacar_ficha(&mut m)?;
        Ok(())
    }

    fn control_entrada(&self, pedido: Pedido, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        self.control(pedido, None, Some(destino), plazo_ms)
    }

    fn control_salida(&self, pedido: Pedido, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.control(pedido, Some(datos), None, plazo_ms).map(drop)
    }

    fn leer(&self, punto: u8, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        let mut leidos = 0;
        for parte in destino.chunks_mut(self.parte(punto)) {
            let pedidos = parte.len();
            let n = self.hacer(&Nueva::normal(punto, None, pedidos), Some(parte), plazo_ms)?;
            leidos += n;
            if n < pedidos {
                break;
            }
        }
        Ok(leidos)
    }

    fn escribir(&self, punto: u8, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        if datos.is_empty() {
            return self.hacer(&Nueva::normal(punto, Some(datos), 0), None, plazo_ms).map(drop);
        }
        for parte in datos.chunks(self.parte(punto)) {
            let n = self.hacer(&Nueva::normal(punto, Some(parte), parte.len()), None, plazo_ms)?;
            if n < parte.len() {
                return Err(Fallo::protocolo(format!("el punto {:#04x} tomó {} bytes de {}", punto, n, parte.len())));
            }
        }
        Ok(())
    }

    fn encolar(&self, punto: u8, que: Transferencia, avisos: &Avisos, aviso: u32) -> Result<u64, Fallo> {
        let clave = avisos.clave(aviso)?;
        // El primero es el de las llamadas que esperan, no el de nadie.
        let conocido = self.dentro.borrow().avisos.iter().skip(1).position(|c| *c == clave);
        let aviso = match conocido {
            Some(i) => i as u32 + 1,
            None => self.registrar_aviso(avisos.puerto(), clave)?,
        };
        let suma = |largos: &[u32]| largos.iter().try_fold(0usize, |t, l| t.checked_add(*l as usize)).unwrap_or(usize::MAX);
        let (id, bufer) = match que {
            Transferencia::Leer(n) => (self.poner(&Nueva { aviso, ..Nueva::normal(punto, None, n) })?, Vec::new()),
            Transferencia::LeerCorriente(corriente, n) => {
                (self.poner(&Nueva { aviso, corriente, ..Nueva::normal(punto, None, n) })?, Vec::new())
            }
            Transferencia::Escribir(b, vacio) => (self.poner(&Nueva { aviso, vacio, ..Nueva::normal(punto, Some(&b), b.len()) })?, b),
            Transferencia::EscribirCorriente(corriente, b) => {
                (self.poner(&Nueva { aviso, corriente, ..Nueva::normal(punto, Some(&b), b.len()) })?, b)
            }
            Transferencia::LeerIsocrona(largos) if !largos.is_empty() => (self.poner(&Nueva { aviso, ..Nueva::isocrona(punto, None, suma(&largos), &largos) })?, Vec::new()),
            Transferencia::EscribirIsocrona(b, largos) if !largos.is_empty() && suma(&largos) == b.len() => {
                (self.poner(&Nueva { aviso, ..Nueva::isocrona(punto, Some(&b), b.len(), &largos) })?, b)
            }
            Transferencia::LeerIsocrona(_) | Transferencia::EscribirIsocrona(..) => {
                return Err(Fallo::nuevo(Causa::Argumento, "los largos de los paquetes isócronos no suman los datos"));
            }
        };
        if let Some(v) = self.dentro.borrow_mut().vivas.get_mut(&id) {
            v.bufer = bufer;
        }
        Ok(id)
    }

    fn recoger(&self, id: u64) -> Result<Terminada, Fallo> {
        if let Some(r) = self.sacar(id, None) {
            return r;
        }
        if self.ausente() {
            // El servicio termina todo antes de decir que se fue; si se cerró
            // sin decirlo, ya no llega nada.
            self.cerrado.set(true);
            return self.sacar(id, None).unwrap_or_else(|| Err(se_fue()));
        }
        Err(Fallo::nuevo(Causa::Lleno, format!("la transferencia USB {} todavía no terminó", id)))
    }

    fn cancelar(&self, punto: u8) -> Result<(), Fallo> {
        self.mandar(orden::CANCELAR, &u32::from(punto).to_le_bytes()).map(drop)
    }

    fn despejar(&self, punto: u8) -> Result<(), Fallo> {
        self.mandar(orden::DESPEJAR, &u32::from(punto).to_le_bytes()).map(drop)
    }

    fn abrir_corrientes(&mut self, puntos: &[u8], cuantas: u16) -> Result<u16, Fallo> {
        let mut p = u32::from(cuantas).to_le_bytes().to_vec();
        p.extend_from_slice(puntos);
        let m = self.mandar(orden::CORRIENTES, &p)?;
        Ok(Lector(&m.datos).u32()?.min(u32::from(cuantas)) as u16)
    }

    fn trama(&self) -> Result<u32, Fallo> {
        Lector(&self.mandar(orden::TRAMA, &[])?.datos).u32()
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.mandar(orden::REINICIAR, &[]).map(drop)
    }

    fn suspender(&mut self, despertar: bool) -> Result<(), Fallo> {
        self.mandar(orden::SUSPENDER, &u32::from(despertar).to_le_bytes()).map(drop)
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.mandar(orden::REANUDAR, &[]).map(drop)
    }

    fn ausente(&self) -> bool {
        self.cerrado.get()
            || self.dentro.borrow().tablero.ausente()
            // Un servicio que murió no alcanza a decirlo.
            || matches!(self.canal.esperar(senales::PAR_CERRADO, 0), Ok(s) if s & senales::PAR_CERRADO != 0)
    }

    fn avisar_retiro(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        // El servicio cierra el canal cuando el aparato se va; también se cierra
        // solo si el servicio muere.
        avisos.observar(aviso, &self.canal, senales::PAR_CERRADO, modo_espera::UNA_VEZ)
    }
}
