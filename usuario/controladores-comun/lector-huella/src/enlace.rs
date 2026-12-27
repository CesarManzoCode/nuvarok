//! El enlace con el lector: transferencias que se esperan sin detener al
//! servicio, cancelación y los sucesos que van saliendo.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::monotonico;
use controlador::buses::spi::{AparatoSpi, Tramo};
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Avisos, Causa, Fallo, espera};

/// El aviso de una transferencia terminada.
pub const AVISO_USB: u32 = 1;
/// El de que el lector se desenchufó.
pub const AVISO_RETIRO: u32 = 2;
/// Plazo de una escritura o un control.
const PLAZO_MS: u32 = 2000;
/// Plazo de una lectura hecha en el momento que no dice otro.
const PLAZO_DIRECTO_MS: u32 = 5000;

struct Bus {
    /// Uno de los dos: el lector es USB o cuelga de un bus SPI.
    usb: Option<Box<dyn AparatoUsb>>,
    spi: Option<Box<dyn AparatoSpi>>,
    avisos: Avisos,
}

impl Bus {
    fn usb(&self) -> Result<&dyn AparatoUsb, Fallo> {
        self.usb.as_deref().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "este lector no es USB"))
    }
}

#[derive(Default)]
struct Estado {
    /// Las lecturas y las pausas se hacen en el momento.
    directo: bool,
    cancelado: bool,
    /// Cuándo hay que volver a mirar lo que se espera (0 = nada se espera).
    plazo: i64,
    sucesos: Vec<SucesoHuella>,
}

pub struct Enlace {
    bus: Mutex<Bus>,
    estado: Mutex<Estado>,
}

/// El fallo de lo que se canceló.
fn cancelado() -> Fallo {
    Fallo::nuevo(Causa::Rechazado, "cancelado")
}

impl Enlace {
    pub fn nuevo(usb: Box<dyn AparatoUsb>, avisos: Avisos) -> Enlace {
        let bus = Bus { usb: Some(usb), spi: None, avisos };
        Enlace { bus: Mutex::new(bus), estado: Mutex::new(Estado::default()) }
    }

    pub fn de_spi(spi: Box<dyn AparatoSpi>, avisos: Avisos) -> Enlace {
        let bus = Bus { usb: None, spi: Some(spi), avisos };
        Enlace { bus: Mutex::new(bus), estado: Mutex::new(Estado::default()) }
    }

    /// Una transacción SPI entera, con la selección activa de principio a fin.
    pub fn spi(&self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        if self.cancelado() {
            return Err(cancelado());
        }
        let bus = self.bus.tomar();
        let spi = bus.spi.as_deref().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "este lector no es SPI"))?;
        spi.transferir(tramos, PLAZO_MS)
    }

    /// Bytes que caben en una transacción SPI.
    pub fn maximo_spi(&self) -> usize {
        self.bus.tomar().spi.as_ref().map_or(0, |s| s.maximo())
    }

    // --- El aparato -----------------------------------------------------------------------------

    pub fn fabricante(&self) -> u16 {
        self.bus.tomar().usb.as_ref().map_or(0, |u| u.fabricante())
    }

    pub fn producto(&self) -> u16 {
        self.bus.tomar().usb.as_ref().map_or(0, |u| u.producto())
    }

    pub fn version(&self) -> u16 {
        self.bus.tomar().usb.as_ref().map_or(0, |u| u.version())
    }

    pub fn serie(&self) -> String {
        self.bus.tomar().usb.as_ref().map_or_else(String::new, |u| u.textos().2)
    }

    pub fn ausente(&self) -> bool {
        self.bus.tomar().usb.as_ref().is_some_and(|u| u.ausente())
    }

    /// La dirección del primer punto de ese tipo y sentido en la interfaz.
    pub fn punto(&self, tipo: TipoPunto, entrada: bool) -> Result<u8, Fallo> {
        let interfaces = self.bus.tomar().usb()?.interfaces();
        interfaces
            .iter()
            .flat_map(|i| i.puntos.iter())
            .find(|p| p.tipo == tipo && p.es_entrada() == entrada)
            .map(|p| p.direccion)
            .ok_or_else(|| Fallo::protocolo("al lector le falta un punto en su interfaz"))
    }

    /// Pide el aviso de retiro.
    pub fn avisar_retiro(&self) {
        let bus = self.bus.tomar();
        // Sin el aviso, el retiro se ve igual en la siguiente pasada del servicio.
        if let Some(usb) = &bus.usb {
            let _ = usb.avisar_retiro(&bus.avisos, AVISO_RETIRO);
        }
    }

    pub fn reiniciar(&self) -> Result<(), Fallo> {
        self.bus.tomar().usb.as_ref().map_or(Ok(()), |u| u.reiniciar())
    }

    pub fn suspender(&self) -> Result<(), Fallo> {
        self.bus.tomar().usb.as_ref().map_or(Ok(()), |u| u.suspender(false))
    }

    pub fn reanudar(&self) -> Result<(), Fallo> {
        self.bus.tomar().usb.as_ref().map_or(Ok(()), |u| u.reanudar())
    }

    pub fn despejar(&self, punto: u8) -> Result<(), Fallo> {
        self.bus.tomar().usb()?.despejar(punto)
    }

    // --- Transferencias -------------------------------------------------------------------------

    /// Lee de un punto bulk o de interrupción, hasta `max` bytes. Con `plazo_ms`
    /// en 0 espera sin límite (un dedo), hasta que se cancele.
    pub fn leer(&self, punto: u8, max: usize, plazo_ms: u32) -> Lectura<'_> {
        Lectura { enlace: self, punto, max, plazo_ms, encolada: None }
    }

    /// Espera sin detener al servicio.
    pub fn pausa(&self, ms: u32) -> Pausa<'_> {
        Pausa { enlace: self, ms, hasta: 0 }
    }

    pub fn escribir(&self, punto: u8, datos: &[u8]) -> Result<(), Fallo> {
        if self.cancelado() {
            return Err(cancelado());
        }
        self.bus.tomar().usb()?.escribir(punto, datos, PLAZO_MS)
    }

    /// Una escritura que se hace aunque se haya cancelado (la orden de cancelar).
    pub fn escribir_igual(&self, punto: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.bus.tomar().usb()?.escribir(punto, datos, PLAZO_MS)
    }

    /// Control de fabricante hacia el equipo, al aparato.
    pub fn control_entrada(&self, pedido: u8, valor: u16, indice: u16, max: usize) -> Result<Vec<u8>, Fallo> {
        let mut v = vec![0; max];
        let p = Pedido { tipo: tipo::FABRICANTE, pedido, valor, indice };
        let n = self.bus.tomar().usb()?.control_entrada(p, &mut v, PLAZO_MS)?;
        v.truncate(n);
        Ok(v)
    }

    /// El estado estándar del aparato (GET_STATUS): algunos lectores lo esperan
    /// al arrancar.
    pub fn estado_del_aparato(&self) -> Result<Vec<u8>, Fallo> {
        let mut v = vec![0; 2];
        let p = Pedido { tipo: tipo::ESTANDAR, pedido: 0, valor: 0, indice: 0 };
        let n = self.bus.tomar().usb()?.control_entrada(p, &mut v, PLAZO_MS)?;
        v.truncate(n);
        Ok(v)
    }

    /// Control de fabricante hacia el lector.
    pub fn control_salida(&self, pedido: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        let p = Pedido { tipo: tipo::FABRICANTE, pedido, valor, indice };
        self.bus.tomar().usb()?.control_salida(p, datos, PLAZO_MS)
    }

    // --- Lo que sale y lo que se espera ---------------------------------------------------------

    pub fn suceso(&self, s: SucesoHuella) {
        self.estado.tomar().sucesos.push(s);
    }

    pub(crate) fn sacar_sucesos(&self) -> Vec<SucesoHuella> {
        core::mem::take(&mut self.estado.tomar().sucesos)
    }

    pub fn cancelado(&self) -> bool {
        self.estado.tomar().cancelado
    }

    pub(crate) fn cancelar(&self, si: bool) {
        self.estado.tomar().cancelado = si;
    }

    pub(crate) fn directo(&self, si: bool) {
        self.estado.tomar().directo = si;
    }

    fn es_directo(&self) -> bool {
        self.estado.tomar().directo
    }

    fn esperar_hasta(&self, plazo: i64) {
        self.estado.tomar().plazo = plazo;
    }

    /// Cuándo hay que volver a mirar (monotónico, ns).
    pub(crate) fn proximo_plazo(&self) -> i64 {
        let e = self.estado.tomar();
        match () {
            () if !e.sucesos.is_empty() => 0,
            () if e.plazo == 0 => i64::MAX,
            () => e.plazo,
        }
    }
}

fn plazo_en(ms: u32) -> i64 {
    monotonico().saturating_add(i64::from(ms).saturating_mul(1_000_000))
}

/// Una lectura en curso.
pub struct Lectura<'a> {
    enlace: &'a Enlace,
    punto: u8,
    max: usize,
    plazo_ms: u32,
    /// El número de la encolada y cuándo vence.
    encolada: Option<(u64, i64)>,
}

impl Future for Lectura<'_> {
    type Output = Result<Vec<u8>, Fallo>;

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let esta = self.get_mut();
        let e = esta.enlace;
        if esta.encolada.is_none() {
            if e.cancelado() {
                return Poll::Ready(Err(cancelado()));
            }
            let bus = e.bus.tomar();
            let usb = match bus.usb() {
                Ok(u) => u,
                Err(f) => return Poll::Ready(Err(f)),
            };
            if e.es_directo() {
                let mut v = vec![0; esta.max];
                let plazo = if esta.plazo_ms == 0 { PLAZO_DIRECTO_MS } else { esta.plazo_ms };
                return Poll::Ready(usb.leer(esta.punto, &mut v, plazo).map(|n| {
                    v.truncate(n);
                    v
                }));
            }
            let hasta = if esta.plazo_ms == 0 { i64::MAX } else { plazo_en(esta.plazo_ms) };
            return match usb.encolar(esta.punto, Transferencia::Leer(esta.max), &bus.avisos, AVISO_USB) {
                Ok(id) => {
                    drop(bus);
                    esta.encolada = Some((id, hasta));
                    e.esperar_hasta(hasta);
                    Poll::Pending
                }
                Err(f) => Poll::Ready(Err(f)),
            };
        }
        let Some((id, hasta)) = esta.encolada else { return Poll::Pending };
        let vencida = monotonico() >= hasta;
        let cortar = vencida || e.cancelado();
        let bus = e.bus.tomar();
        let usb = match bus.usb() {
            Ok(u) => u,
            Err(f) => return Poll::Ready(Err(f)),
        };
        match usb.recoger(id) {
            Err(f) if f.causa == Causa::Lleno => {
                if cortar && let Err(f) = usb.cancelar(esta.punto) {
                    drop(bus);
                    esta.encolada = None;
                    e.esperar_hasta(0);
                    return Poll::Ready(Err(f));
                }
                drop(bus);
                // Cancelada, su final llega enseguida.
                e.esperar_hasta(if cortar { plazo_en(5) } else { hasta });
                Poll::Pending
            }
            r => {
                drop(bus);
                esta.encolada = None;
                e.esperar_hasta(0);
                Poll::Ready(match r {
                    _ if e.cancelado() => Err(cancelado()),
                    Err(_) if vencida => Err(Fallo::plazo("lectura del lector de huella")),
                    Err(f) => Err(f),
                    Ok(t) => {
                        let mut v = t.datos;
                        v.truncate(t.largo);
                        Ok(v)
                    }
                })
            }
        }
    }
}

/// Una pausa en curso.
pub struct Pausa<'a> {
    enlace: &'a Enlace,
    ms: u32,
    hasta: i64,
}

impl Future for Pausa<'_> {
    type Output = Result<(), Fallo>;

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let esta = self.get_mut();
        let e = esta.enlace;
        if e.cancelado() {
            e.esperar_hasta(0);
            return Poll::Ready(Err(cancelado()));
        }
        if e.es_directo() {
            espera::pausa_ms(u64::from(esta.ms));
            return Poll::Ready(Ok(()));
        }
        if esta.hasta == 0 {
            esta.hasta = plazo_en(esta.ms);
        }
        if monotonico() >= esta.hasta {
            e.esperar_hasta(0);
            return Poll::Ready(Ok(()));
        }
        e.esperar_hasta(esta.hasta);
        Poll::Pending
    }
}

/// Hace entera, en el momento, una operación corta (con el enlace en directo).
pub(crate) fn ya<T>(f: impl Future<Output = Result<T, Fallo>>) -> Result<T, Fallo> {
    let mut f = core::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(r) => r,
        Poll::Pending => Err(Fallo::protocolo("una operación corta del lector quedó esperando")),
    }
}
