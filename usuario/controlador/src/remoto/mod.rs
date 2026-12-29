//! Los buses de `crate::buses`, por un canal.
//!
//! Quien maneja un bus y quien maneja lo que cuelga de él están en servicios
//! distintos. Aquí está, por cada bus, un cliente que implementa su trait por un
//! canal, y un servidor que atiende ese canal con cualquier implementación local.
//! El módulo del aparato no nota la diferencia.
//!
//! - Cada operación es una llamada (`Enlace::pedir`) y su respuesta. Lo chico va
//!   en el mensaje; lo grande, por memoria compartida por los dos (`Zona`): se
//!   copia una vez a ella y nunca cruza el núcleo.
//! - **Los avisos no pasan por el canal.** El cliente da una copia de su puerto y
//!   la clave (`con_aviso`), y el lado del bus encola ahí directamente
//!   (`aviso_de`): una interrupción llega igual que si el aparato fuera local.
//! - Lo que el núcleo puede entregar directo va directo: el aparato del ACPI y
//!   su interrupción, con su propia manija (`acpi`).
//! - Un fallo cruza entero, con su causa y su texto.
//! - Cada cliente tiene su hilo en el lado del bus (`servir_aparte`): uno que
//!   espera no detiene a los demás. Al cerrarse el canal, el hilo termina y el
//!   aparato vuelve a quedar libre.
//!
//! # Dormir
//! Lo que cuelga de un bus se detiene por ese bus: el bus duerme el último y
//! despierta el primero, aunque estén en procesos distintos. Cada cliente dice
//! que ya está quieto (`avisar_quieto`, lo hace su `gestor`), y quien maneja el
//! bus los espera en la `Compuerta` antes de detenerlo. Mientras duerme, las
//! operaciones esperan en ella a que despierte.
//!
//! Lo que llega del otro lado se valida siempre: es otro proceso.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{Apertura, Testigo};
use biblioteca as nv;
use nv::canal::{Adjunto, ManijaRecibida};
use nv::interfaz::{PLAZO_INFINITO, TipoObjeto, derechos, mapeo};
use nv::sinc::{Condvar, GuardaMutex, Mutex};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Manija, Memoria, Puerto, eprintln};

use crate::avisos::Avisos;
use crate::fallo::{Causa, Con, Fallo};

pub mod acpi;
pub mod anfitrion;
pub mod audio_grafica;
pub mod gpio;
pub mod hid;
pub mod i2c;
pub mod isp;
pub mod sdio;
pub mod serie;
pub mod spi;
pub mod usb;
pub mod virtio;
pub mod vmbus;
pub mod xen;
// `usb` lo pone el servicio `usb`: `remoto/usb.rs`.

/// Bytes de datos de una operación que van en el mensaje; más, por la `Zona`.
pub const EN_LINEA: usize = 4096;
/// Lo que mide como mucho la memoria compartida de un canal.
pub const MAX_ZONA: usize = 16 * 1024 * 1024;
/// Lo que se espera además del plazo de la operación: los turnos del bus.
const MARGEN_MS: u64 = 3_000;
/// Plazo de lo que no espera al aparato.
pub const PLAZO_CORTO_MS: u32 = 2_000;
const PAGINA: usize = 4096;
const PILA: usize = 128 * 1024;

/// Orden reservada de todos los protocolos: la memoria compartida (una manija).
const ORDEN_ZONA: u32 = 0;
/// Otra: el cliente no va a usar el aparato hasta despertar. Sin respuesta.
const ORDEN_QUIETO: u32 = 2;
/// La primera que usa cada bus.
pub const PRIMERA_ORDEN: u32 = 16;
/// La primera llamada de cada cliente: qué aparato es y, si tiene, su ACPI.
pub const PRESENTAR: u32 = 1;

// --- Bytes ------------------------------------------------------------------------------

/// Arma los bytes de una petición o de una respuesta.
#[derive(Default)]
pub struct Escritor(Vec<u8>);

impl Escritor {
    pub fn nuevo() -> Escritor {
        Escritor(Vec::new())
    }

    pub fn u8(&mut self, v: u8) -> &mut Escritor {
        self.0.push(v);
        self
    }

    pub fn logico(&mut self, v: bool) -> &mut Escritor {
        self.u8(u8::from(v))
    }

    pub fn u16(&mut self, v: u16) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// Tal cual, sin decir cuántos son.
    pub fn crudo(&mut self, b: &[u8]) -> &mut Escritor {
        self.0.extend_from_slice(b);
        self
    }

    /// Con su largo delante.
    pub fn bytes(&mut self, b: &[u8]) -> &mut Escritor {
        self.u32(b.len() as u32).crudo(b)
    }

    pub fn texto(&mut self, t: &str) -> &mut Escritor {
        self.bytes(t.as_bytes())
    }

    /// Lo armado, para quien lo manda por su cuenta.
    pub fn terminar(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.0)
    }
}

/// Lee lo que armó un `Escritor` del otro lado.
pub struct Lector<'a>(&'a [u8]);

fn corto() -> Fallo {
    Fallo::protocolo("el mensaje del otro lado del bus es más corto de lo que dice")
}

macro_rules! leer_enteros {
    ($($nombre:ident $tipo:ty;)*) => {
        $(
            pub fn $nombre(&mut self) -> Result<$tipo, Fallo> {
                let (b, resto) = self.0.split_first_chunk::<{ size_of::<$tipo>() }>().ok_or_else(corto)?;
                self.0 = resto;
                Ok(<$tipo>::from_le_bytes(*b))
            }
        )*
    };
}

impl<'a> Lector<'a> {
    pub fn nuevo(bytes: &'a [u8]) -> Lector<'a> {
        Lector(bytes)
    }

    leer_enteros! {
        u8 u8;
        u16 u16;
        u32 u32;
        u64 u64;
    }

    pub fn logico(&mut self) -> Result<bool, Fallo> {
        Ok(self.u8()? != 0)
    }

    pub fn crudo(&mut self, largo: usize) -> Result<&'a [u8], Fallo> {
        let (b, resto) = self.0.split_at_checked(largo).ok_or_else(corto)?;
        self.0 = resto;
        Ok(b)
    }

    pub fn bytes(&mut self) -> Result<&'a [u8], Fallo> {
        let largo = self.u32()? as usize;
        self.crudo(largo)
    }

    pub fn texto(&mut self) -> Result<String, Fallo> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }

    /// Los 16 bytes de un GUID.
    pub fn guid(&mut self) -> Result<[u8; 16], Fallo> {
        <[u8; 16]>::try_from(self.crudo(16)?).map_err(|_| corto())
    }
}

/// Un búfer en cero, sin caer si no hay memoria.
pub fn ceros(largo: usize) -> Result<Vec<u8>, Fallo> {
    let mut v = Vec::new();
    v.try_reserve_exact(largo).map_err(|_| Fallo::sistema(&format!("{} bytes para una transferencia", largo), Error::SinMemoria))?;
    v.resize(largo, 0);
    Ok(v)
}

fn codigo_causa(c: Causa) -> (u32, i32) {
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

/// Memoria que ven los dos lados. La crea el cliente la primera vez que algo no
/// cabe en un mensaje, y crece cuando hace falta. El otro lado puede escribirla
/// en cualquier momento: solo se copia a ella y de ella, nunca se toma prestada.
pub struct Zona {
    memoria: Memoria,
    direccion: usize,
    largo: usize,
}

impl Zona {
    fn mapear(memoria: Memoria, largo: usize) -> Result<Zona, Fallo> {
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear de la memoria de un bus")?;
        Ok(Zona { memoria, direccion, largo })
    }

    fn crear(largo: usize) -> Result<Zona, Fallo> {
        let largo = largo.checked_next_multiple_of(PAGINA).filter(|l| *l <= MAX_ZONA).ok_or_else(|| {
            Fallo::nuevo(Causa::Argumento, format!("una transferencia de {} bytes; el máximo es {}", largo, MAX_ZONA))
        })?;
        Zona::mapear(Memoria::crear(largo as u64).con("MemoriaCrear para un bus")?, largo)
    }

    fn en(&self, d: usize, largo: usize) -> Result<usize, Fallo> {
        match d.checked_add(largo) {
            Some(fin) if fin <= self.largo => Ok(self.direccion + d),
            _ => Err(Fallo::protocolo(format!("{} bytes en {} no caben en los {} de la memoria del bus", largo, d, self.largo))),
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
}

impl Drop for Zona {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es propio y nadie más tiene su dirección.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

// --- El lado del cliente ------------------------------------------------------------------

/// Una respuesta: sus bytes y sus manijas.
pub struct Respuesta {
    datos: Vec<u8>,
    desde: usize,
    pub manijas: Vec<ManijaRecibida>,
}

impl Respuesta {
    pub fn lector(&self) -> Lector<'_> {
        Lector(self.datos.get(self.desde..).unwrap_or_default())
    }
}

/// El extremo del cliente.
pub struct Enlace {
    canal: Canal,
    zona: Mutex<Option<Zona>>,
}

/// La zona, tomada para una operación.
pub type Turno<'a> = GuardaMutex<'a, Option<Zona>>;

impl Enlace {
    pub fn nuevo(canal: Canal) -> Enlace {
        Enlace { canal, zona: Mutex::new(None) }
    }

    /// Hace una operación. `plazo_ms` es el del aparato: el canal espera algo más.
    pub fn pedir(&self, orden: u32, parametros: &Escritor, plazo_ms: u32) -> Result<Respuesta, Fallo> {
        self.pedir_con(orden, parametros, &[], plazo_ms)
    }

    /// Lo mismo, con copias de unas manijas.
    pub fn pedir_con(&self, orden: u32, parametros: &Escritor, manijas: &[Adjunto<'_>], plazo_ms: u32) -> Result<Respuesta, Fallo> {
        let mut bytes = Vec::with_capacity(4 + parametros.0.len());
        bytes.extend_from_slice(&orden.to_le_bytes());
        bytes.extend_from_slice(&parametros.0);
        let plazo = plazo_en(Duracion::desde_ms(u64::from(plazo_ms).saturating_add(MARGEN_MS)));
        let mensaje = match self.canal.llamar_con_manijas(&bytes, manijas, plazo) {
            Ok(m) => m,
            Err(Error::ParCerrado) => return Err(Fallo::nuevo(Causa::Ausente, "quien maneja el bus cerró la conexión: el aparato ya no está")),
            Err(Error::PlazoVencido) => return Err(Fallo::nuevo(Causa::PlazoVencido, "quien maneja el bus no contestó a tiempo")),
            Err(e) => return Err(Fallo::sistema("CanalLlamar a quien maneja el bus", e)),
        };
        let mut l = Lector(&mensaje.datos);
        let estado = l.u32()?;
        let error = l.u32()? as i32;
        if estado != 0 {
            return Err(Fallo::nuevo(causa_de(estado, error), l.texto()?));
        }
        Ok(Respuesta { datos: mensaje.datos, desde: 8, manijas: mensaje.manijas })
    }

    /// Una operación de la que no se espera nada, ni siquiera que se haga: para
    /// lo que va en el camino rápido (el timbre de una cola).
    pub fn soltar(&self, orden: u32, parametros: &Escritor) -> Result<(), Fallo> {
        let mut bytes = Vec::with_capacity(8 + parametros.0.len());
        // Sin transacción (el núcleo nunca da el 0): `servir` no la contesta.
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&orden.to_le_bytes());
        bytes.extend_from_slice(&parametros.0);
        let plazo = plazo_en(Duracion::desde_ms(u64::from(PLAZO_CORTO_MS)));
        self.canal.escribir_esperando(&bytes, plazo).con("CanalEscribir a quien maneja el bus")
    }

    /// Una operación sin parámetros ni resultado.
    pub fn mandar(&self, orden: u32) -> Result<(), Fallo> {
        self.pedir(orden, &Escritor::nuevo(), PLAZO_CORTO_MS).map(drop)
    }

    /// Toma la zona, con lugar para `largo` bytes. Mientras se tenga, nadie más
    /// la usa: abarca la operación entera.
    pub fn zona(&self, largo: usize) -> Result<Turno<'_>, Fallo> {
        let mut turno = self.zona.tomar();
        if (*turno).as_ref().is_none_or(|z| z.largo < largo) {
            let nueva = Zona::crear(largo.max(64 * 1024))?;
            let mut p = Escritor::nuevo();
            p.u64(nueva.largo as u64);
            self.pedir_con(ORDEN_ZONA, &p, &[Adjunto::igual(&nueva.memoria)], PLAZO_CORTO_MS)?;
            *turno = Some(nueva);
        }
        Ok(turno)
    }

    /// Escribe `datos` con una operación: `parametros` y después los datos.
    pub fn escribir(&self, orden: u32, parametros: &mut Escritor, datos: &[u8], plazo_ms: u32) -> Result<Respuesta, Fallo> {
        parametros.u32(datos.len() as u32);
        if datos.len() <= EN_LINEA {
            parametros.crudo(datos);
            return self.pedir(orden, parametros, plazo_ms);
        }
        let turno = self.zona(datos.len())?;
        if let Some(z) = (*turno).as_ref() {
            z.copiar_a(0, datos)?;
        }
        self.pedir(orden, parametros, plazo_ms)
    }

    /// Lee hasta `destino.len()` bytes con una operación; devuelve cuántos.
    pub fn leer(&self, orden: u32, parametros: &mut Escritor, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        parametros.u32(destino.len() as u32);
        let turno = if destino.len() > EN_LINEA { Some(self.zona(destino.len())?) } else { None };
        let r = self.pedir(orden, parametros, plazo_ms)?;
        let mut l = r.lector();
        let largo = l.u32()? as usize;
        let Some(parte) = destino.get_mut(..largo) else {
            return Err(Fallo::protocolo(format!("quien maneja el bus dice haber leído {} bytes de más", largo)));
        };
        match turno.as_ref().and_then(|t| (**t).as_ref()) {
            Some(z) => z.copiar_de(0, parte)?,
            None => parte.copy_from_slice(l.crudo(largo)?),
        }
        Ok(largo)
    }

    /// Una operación que ata algo al aviso `numero`.
    pub fn con_aviso(&self, orden: u32, parametros: &mut Escritor, avisos: &Avisos, numero: u32) -> Result<(), Fallo> {
        self.pedir_con_aviso(orden, parametros, avisos, numero).map(drop)
    }

    /// Lo mismo, con su respuesta.
    pub fn pedir_con_aviso(&self, orden: u32, parametros: &mut Escritor, avisos: &Avisos, numero: u32) -> Result<Respuesta, Fallo> {
        parametros.u64(avisos.clave(numero)?);
        // Solo para encolar en él, y para que el otro lado se lo dé a quien avisa.
        let puerto = avisos
            .puerto()
            .duplicar(derechos::ESCRIBIR | derechos::DUPLICAR | derechos::TRANSFERIR)
            .con("ManijaDuplicar del puerto de los avisos")?;
        self.pedir_con(orden, parametros, &[Adjunto::igual(&puerto)], PLAZO_CORTO_MS)
    }
}

/// Le dice a quien maneja el bus que el aparato de este canal ya está quieto. El
/// canal es otra manija del que usa el controlador.
pub fn avisar_quieto(canal: &Canal) -> Result<(), Error> {
    let mut bytes = [0u8; 8];
    bytes[4..].copy_from_slice(&ORDEN_QUIETO.to_le_bytes());
    canal.escribir(&bytes)
}

// --- El lado del bus ----------------------------------------------------------------------

#[derive(Default)]
struct EstadoCompuerta {
    durmiendo: bool,
    /// Su controlador ya no está.
    retirada: bool,
    /// Clientes que usan un aparato del bus, y cuántos dijeron que está quieto.
    clientes: u32,
    quietos: u32,
    /// Cambia al despertar: lo que se dijo antes ya no vale.
    vuelta: u64,
}

/// Lo que ordena la suspensión entre un bus y sus clientes.
#[derive(Default)]
pub struct Compuerta {
    estado: Mutex<EstadoCompuerta>,
    cambio: Condvar,
}

/// Lo que espera una operación a que el bus despierte.
const ESPERA_DESPERTAR_MS: u64 = 3_000;

impl Compuerta {
    /// El sistema va a dormir: espera a que los clientes digan que están quietos
    /// y cierra. Devuelve los que no lo dijeron a tiempo.
    pub fn cerrar(&self, plazo_ms: u32) -> u32 {
        let plazo = plazo_en(Duracion::desde_ms(u64::from(plazo_ms)));
        let mut e = self.estado.tomar();
        while e.quietos < e.clientes && !e.retirada {
            let (nuevo, vencido) = self.cambio.esperar_hasta(e, plazo);
            e = nuevo;
            if vencido {
                break;
            }
        }
        e.durmiendo = true;
        e.clientes.saturating_sub(e.quietos)
    }

    /// El bus ya anda otra vez.
    pub fn abrir(&self) {
        let mut e = self.estado.tomar();
        e.durmiendo = false;
        e.quietos = 0;
        e.vuelta = e.vuelta.wrapping_add(1);
        self.cambio.avisar_todos();
    }

    /// El controlador del bus se quitó: desde ahora toda operación da `Ausente`.
    pub fn retirar(&self) {
        self.estado.tomar().retirada = true;
        self.cambio.avisar_todos();
    }

    /// Espera a que el bus no duerma. Va antes de cada operación.
    pub fn pasar(&self) -> Result<(), Fallo> {
        let mut e = self.estado.tomar();
        if e.retirada {
            return Err(Fallo::ausente("el controlador del bus"));
        }
        if !e.durmiendo {
            return Ok(());
        }
        let plazo = plazo_en(Duracion::desde_ms(ESPERA_DESPERTAR_MS));
        while e.durmiendo {
            let (nuevo, vencido) = self.cambio.esperar_hasta(e, plazo);
            e = nuevo;
            if e.retirada {
                return Err(Fallo::ausente("el controlador del bus"));
            }
            if vencido && e.durmiendo {
                return Err(Fallo::nuevo(Causa::Suspendido, "el bus está suspendido"));
            }
        }
        Ok(())
    }
}

/// Un cliente en la compuerta, mientras dura su canal.
struct Paso {
    compuerta: Arc<Compuerta>,
    /// Si cuenta entre los que hay que esperar.
    cuenta: bool,
    /// La vuelta en que dijo estar quieto.
    quieto: Option<u64>,
}

impl Paso {
    fn nuevo(compuerta: Arc<Compuerta>, cuenta: bool) -> Paso {
        if cuenta {
            let mut e = compuerta.estado.tomar();
            e.clientes = e.clientes.saturating_add(1);
        }
        Paso { compuerta, cuenta, quieto: None }
    }

    fn quieto(&mut self) {
        let mut e = self.compuerta.estado.tomar();
        if self.cuenta && self.quieto != Some(e.vuelta) {
            self.quieto = Some(e.vuelta);
            e.quietos = e.quietos.saturating_add(1);
            self.compuerta.cambio.avisar_todos();
        }
    }

    /// Antes de cada operación. El que había dicho que estaba quieto ya no lo está.
    fn pasar(&mut self) -> Result<(), Fallo> {
        self.compuerta.pasar()?;
        if let Some(vuelta) = self.quieto.take() {
            let mut e = self.compuerta.estado.tomar();
            if vuelta == e.vuelta {
                e.quietos = e.quietos.saturating_sub(1);
            }
        }
        Ok(())
    }
}

impl Drop for Paso {
    fn drop(&mut self) {
        if !self.cuenta {
            return;
        }
        let mut e = self.compuerta.estado.tomar();
        e.clientes = e.clientes.saturating_sub(1);
        if self.quieto == Some(e.vuelta) {
            e.quietos = e.quietos.saturating_sub(1);
        }
        self.compuerta.cambio.avisar_todos();
    }
}

/// Lo que contesta un servidor.
#[derive(Default)]
pub struct Salida {
    pub datos: Escritor,
    pub manijas: Vec<Manija>,
}

impl Salida {
    pub fn nada() -> Salida {
        Salida::default()
    }
}

impl From<Escritor> for Salida {
    fn from(datos: Escritor) -> Salida {
        Salida { datos, manijas: Vec::new() }
    }
}

/// Lo que llega con una petición además de sus parámetros.
pub struct Llegada<'z> {
    pub manijas: Vec<ManijaRecibida>,
    zona: Option<&'z Zona>,
}

impl Llegada<'_> {
    /// La zona del canal, para una operación que la usa.
    pub fn zona(&self) -> Result<&Zona, Fallo> {
        self.zona.ok_or_else(|| Fallo::protocolo("la operación no cabe en el mensaje y el cliente no dio memoria compartida"))
    }

    /// Los datos de `Enlace::escribir`.
    pub fn datos(&self, p: &mut Lector<'_>) -> Result<Vec<u8>, Fallo> {
        let largo = p.u32()? as usize;
        if largo <= EN_LINEA {
            return Ok(p.crudo(largo)?.to_vec());
        }
        let zona = self.zona()?;
        zona.en(0, largo)?;
        let mut datos = ceros(largo)?;
        zona.copiar_de(0, &mut datos)?;
        Ok(datos)
    }

    /// Contesta un `Enlace::leer`: `leer` llena el búfer y dice cuánto puso.
    pub fn leer(&self, p: &mut Lector<'_>, leer: impl FnOnce(&mut [u8]) -> Result<usize, Fallo>) -> Result<Salida, Fallo> {
        let largo = p.u32()? as usize;
        if largo > EN_LINEA {
            self.zona()?.en(0, largo)?;
        }
        let mut datos = ceros(largo)?;
        let hay = leer(&mut datos)?.min(largo);
        let mut e = Escritor::nuevo();
        e.u32(hay as u32);
        if largo > EN_LINEA {
            self.zona()?.copiar_a(0, &datos[..hay])?;
        } else {
            e.crudo(&datos[..hay]);
        }
        Ok(e.into())
    }

    /// El aviso de `Enlace::con_aviso`: se ata al número 0 de estos.
    pub fn aviso(&mut self, p: &mut Lector<'_>) -> Result<Avisos, Fallo> {
        let clave = p.u64()?;
        let puerto = self.tomar(TipoObjeto::Puerto)?;
        Avisos::nuevos(&Puerto::desde_manija(puerto), clave)
    }

    pub fn tomar(&mut self, tipo: TipoObjeto) -> Result<Manija, Fallo> {
        let i = self.manijas.iter().position(|m| m.tipo == Some(tipo));
        let i = i.ok_or_else(|| Fallo::protocolo(format!("la petición no trae la manija ({:?}) que hace falta", tipo)))?;
        Ok(self.manijas.swap_remove(i).manija)
    }
}

/// Atiende las operaciones de un cliente con una implementación local.
pub trait Servidor: Send {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo>;

    /// Si el bus espera a este cliente antes de dormir. Quien solo toma líneas
    /// sueltas no tiene un aparato del bus que dejar quieto.
    fn cuenta(&self) -> bool {
        true
    }
}

fn orden_desconocida(orden: u32) -> Fallo {
    Fallo::nuevo(Causa::NoSoportado, format!("la operación {} no existe en este bus", orden))
}

fn recibir_zona(p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Zona, Fallo> {
    let memoria = Memoria::desde_manija(llega.tomar(TipoObjeto::Memoria)?);
    let largo = usize::try_from(p.u64()?).ok().filter(|l| *l <= MAX_ZONA && *l != 0 && l.is_multiple_of(PAGINA));
    let largo = largo.ok_or_else(|| Fallo::protocolo("la memoria del bus tiene un largo que no sirve"))?;
    // El cliente la creó: que diga la verdad se comprueba aquí.
    if memoria.tamano().con("MemoriaTamano")? < largo as u64 {
        return Err(Fallo::protocolo("la memoria del bus mide menos de lo que dice"));
    }
    Zona::mapear(memoria, largo)
}

/// Atiende un canal hasta que el cliente lo cierra.
pub fn servir(canal: &Canal, servidor: &mut dyn Servidor, compuerta: &Arc<Compuerta>) {
    let mut paso = Paso::nuevo(Arc::clone(compuerta), servidor.cuenta());
    let mut zona: Option<Zona> = None;
    loop {
        let peticion = match canal.esperar_peticion(PLAZO_INFINITO) {
            Ok(p) => p,
            Err(Error::Interrumpido | Error::FormatoInvalido) => continue,
            Err(Error::ParCerrado) => return,
            Err(e) => {
                eprintln!("bus: no se pudo leer una petición: {} ({:?}); se cierra esa conexión", e.nombre(), e);
                return;
            }
        };
        let mut p = Lector(&peticion.datos);
        let mut llega = Llegada { manijas: peticion.manijas, zona: None };
        let resultado = match p.u32() {
            Ok(ORDEN_ZONA) => recibir_zona(&mut p, &mut llega).map(|z| {
                zona = Some(z);
                Salida::nada()
            }),
            Ok(ORDEN_QUIETO) => {
                paso.quieto();
                Ok(Salida::nada())
            }
            Ok(orden) => {
                llega.zona = zona.as_ref();
                paso.pasar().and_then(|()| servidor.atender(orden, &mut p, &mut llega))
            }
            Err(f) => Err(f),
        };
        if peticion.id == 0 {
            // De `Enlace::soltar`: nadie espera la respuesta.
            continue;
        }
        let mut e = Escritor::nuevo();
        let manijas = match resultado {
            Ok(s) => {
                e.u32(0).u32(0).crudo(&s.datos.0);
                s.manijas
            }
            Err(f) => {
                let (codigo, error) = codigo_causa(f.causa);
                e.u32(codigo).u32(error as u32).texto(&f.texto);
                Vec::new()
            }
        };
        if canal.responder_con_manijas(peticion.id, &e.0, manijas).is_err_and(|x| x.error == Error::ParCerrado) {
            return;
        }
    }
}

/// Atiende a un cliente en un hilo propio, hasta que cierre. El servidor se
/// suelta antes que el testigo: cuando el administrador da el aparato a otro,
/// ya está libre de verdad.
pub fn servir_aparte(
    nombre: &str,
    apertura: Apertura,
    servidor: Box<dyn Servidor>,
    compuerta: &Arc<Compuerta>,
) -> Result<(), Fallo> {
    let compuerta = Arc::clone(compuerta);
    let Apertura { canal, testigo, .. } = apertura;
    let cuerpo = move || -> i64 {
        let mut servidor = servidor;
        servir(&canal, &mut *servidor, &compuerta);
        drop(servidor);
        drop(canal);
        soltar(testigo);
        0
    };
    nv::hilo::crear(nombre, PILA, Box::new(cuerpo)).map(nv::hilo::HiloUnido::desprender).con("HiloCrear para atender un bus")
}

fn soltar(testigo: Testigo) {
    drop(testigo);
}

/// Un aparato de un solo cliente a la vez, que vuelve aquí cuando el cliente se
/// va: el siguiente recibe el mismo.
pub type Prestado<T> = Arc<Mutex<T>>;

/// Lo que contesta un servidor a `PRESENTAR` del aparato del ACPI, si tiene.
pub(crate) fn poner_acpi(e: &mut Escritor, manijas: &mut Vec<Manija>, acpi: Option<&nv::AparatoAcpi>) -> Result<(), Fallo> {
    e.logico(acpi.is_some());
    if let Some(a) = acpi {
        e.bytes(administrador::publicado::bytes_info(a.info()));
        manijas.push(a.entrega().duplicar_igual().con("ManijaDuplicar del aparato ACPI")?);
    }
    Ok(())
}

/// Lee lo que puso `poner_acpi`.
pub(crate) fn tomar_acpi(l: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> Result<Option<nv::AparatoAcpi>, Fallo> {
    if !l.logico()? {
        return Ok(None);
    }
    let info = administrador::publicado::leer_info(l.bytes()?).con("la descripción del aparato ACPI")?;
    let entrega = manijas.into_iter().find(|m| m.tipo == Some(TipoObjeto::AparatoAcpi));
    let entrega = entrega.ok_or_else(|| Fallo::protocolo("quien maneja el bus no dio la manija del aparato ACPI"))?;
    Ok(Some(nv::AparatoAcpi::desde(nv::EntregaAcpi::desde_manija(entrega.manija), info)))
}
