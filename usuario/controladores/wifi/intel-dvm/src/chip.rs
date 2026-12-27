//! El chip entero: el camino al firmware y lo que se le ha puesto.
//!
//! El firmware DVM lleva dos redes a lo más: la principal (`BSS`), donde va la
//! conexión a un punto de acceso o el monitor, y la añadida (`PAN`), donde va un
//! punto de acceso propio. La segunda solo existe si la traen el firmware y la
//! memoria de fábrica.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::fallo::Causa;
use controlador::familias::wifi::{
    Ahorro, Baliza, Banda, Buscar, Canal, Capacidades, Cifrado, Clave, Contadores, Enlace, Enviada, Estacion, EstadoEstacion, Evento, Filtro, Interfaz, MedidasEstacion,
    Modo, Novedades, Ocupacion, Region,
};
use controlador::{Diario, Fallo, Firmware};
use intel_wifi::tasas::Escala;
use intel_wifi::{Arma, Ficha, Transporte, Ucode};

use crate::ajuste::Ajuste;
use crate::bluetooth::Bluetooth;
use crate::energia::Calor;
use crate::fabrica::Fabrica;
use crate::modelos::Modelo;
use crate::redes::Rxon;

pub const BSS: usize = 0;
pub const PAN: usize = 1;

/// El TID con que se cuenta lo que no lleva QoS.
pub const SIN_TID: usize = 8;

pub const SEGUNDO: i64 = 1_000_000_000;

/// Una clave, para cifrar con ella lo que se manda.
pub struct Cifra {
    pub indice: u8,
    pub cifrado: Cifrado,
    pub clave: Vec<u8>,
    /// Su lugar en el chip; `None` si no hizo falta que la tuviera.
    pub lugar: Option<u8>,
}

impl Drop for Cifra {
    fn drop(&mut self) {
        self.clave.fill(0);
        // Que el compilador no quite el borrado.
        core::hint::black_box(&self.clave);
    }
}

/// Una de las dos redes del firmware.
#[derive(Default)]
pub struct Red {
    pub i: Option<Interfaz>,
    /// El contexto de canal que usa, con el número del servicio.
    pub contexto: Option<u8>,
    pub datos: Option<Enlace>,
    /// Lo último que el firmware aceptó.
    pub puesto: Option<Rxon>,
    /// El intervalo entre balizas con que quedó.
    pub intervalo: u16,
    pub baliza: Option<Baliza>,
    /// Los AID con algo guardado; 0 son las de grupo.
    pub tim: Vec<u16>,
    /// Las de grupo que dio el servicio, y las que ya están en el chip.
    pub llaves: Vec<Clave>,
    pub grupo: Vec<Cifra>,
    pub ahorro: Ahorro,
    /// La energía con que llegó la última baliza.
    pub senal: i8,
    /// La última baliza oída: su hora y la del reloj del chip.
    pub oida: Option<(u64, u32)>,
    /// El canal es de solo escuchar y todavía no se oye a su punto: el firmware no
    /// deja salir nada.
    pub callada: bool,
    /// Hasta cuándo pidió el servicio no dejar el canal.
    pub protegida: i64,
}

impl Red {
    pub fn modo(&self) -> Option<Modo> {
        self.i.as_ref().map(|i| i.modo)
    }

    pub fn id(&self) -> u8 {
        self.i.as_ref().map_or(0, |i| i.id)
    }

    pub fn enlace(&self) -> u8 {
        self.datos.as_ref().map_or(0, |d| d.id)
    }

    pub fn asociada(&self) -> bool {
        self.modo() == Some(Modo::Estacion) && self.datos.as_ref().is_some_and(|d| d.asociado)
    }
}

/// Un TID que se envía agregado: su cola propia y la ventana del otro lado.
#[derive(Clone, Copy, Debug)]
pub struct Agregado {
    pub cola: usize,
    pub ventana: u8,
}

/// Una estación del servicio.
pub struct Esta {
    pub e: Estacion,
    pub estado: EstadoEstacion,
    /// Su número en el firmware y su red.
    pub sta: u8,
    pub red: usize,
    /// Ya está en el firmware.
    pub puesta: bool,
    pub agrega: [Option<Agregado>; 8],
    pub recibe: [bool; 8],
    pub dormida: bool,
    pub m: MedidasEstacion,
    pub ultima: i64,
    pub claves: Vec<Cifra>,
    pub escala: Option<Escala>,
    /// La próxima secuencia de cada TID.
    pub secuencias: [u16; 9],
    /// Tramas de cada TID que siguen en las colas de la red.
    pub en_vuelo: [u16; 9],
    pub fallos_seguidos: u32,
}

/// La búsqueda en marcha.
pub struct Busca {
    pub interfaz: u8,
    pub cancelada: bool,
    /// Lo que falta: cada orden lleva los canales de una sola banda.
    pub resto: Option<Buscar>,
    pub desde: i64,
    /// Es la propia para reiniciar la radio: nadie espera su final.
    pub interna: bool,
    /// El firmware ya terminó la orden en curso.
    pub terminada: bool,
}

pub struct Chip {
    pub t: Transporte,
    pub m: Modelo,
    pub archivos: Firmware,
    pub diario: Diario,
    pub u: Ucode,
    pub fab: Fabrica,
    pub caps: Capacidades,
    /// El firmware y la fábrica dejan tener la segunda red.
    pub pan: bool,

    /// El servicio pidió la radio encendida.
    pub encendida: bool,
    /// El firmware corre y está configurado.
    pub corre: bool,
    pub dormido: bool,
    /// El interruptor la tiene apagada.
    pub tapada: bool,
    /// Apagado por calor hasta entonces.
    pub enfriar: i64,
    /// Cuándo volver a intentar arrancar tras un fallo.
    pub reintento: i64,
    pub caidas: Vec<i64>,
    pub motivo: String,

    pub region: Region,
    pub canales: Vec<(u8, Canal)>,
    pub redes: [Red; 2],
    pub estaciones: Vec<Esta>,
    pub busca: Option<Busca>,
    pub filtro: Filtro,
    pub antenas_tx: u8,
    pub antenas_rx: u8,
    /// La antena por la que salió la última de gestión.
    pub alterna: u8,
    pub rts: Option<u16>,
    /// Las categorías que se quedaron sin lugar en su cola.
    pub llenas: u8,
    /// Los lugares de clave ocupados, un bit por cada uno.
    pub lugares: u16,
    /// Lo que midió el firmware de arranque; se le da al de trabajo.
    pub resultados: Vec<(u8, Vec<u8>)>,
    pub ajuste: Ajuste,
    pub calor: Calor,
    pub bt: Bluetooth,
    /// El límite puesto, en dBm.
    pub potencia: i8,
    /// Lo último que dijo el RX_PHY, que va aparte de la trama.
    pub fisica: Vec<u8>,
    pub ampdu: u32,
    pub ruido: i8,
    pub ocupacion: Vec<Ocupacion>,
    pub cuenta: Contadores,
    pub aire: Novedades,
}

impl Chip {
    pub fn orden(&mut self, orden: u8, a: &Arma) -> Result<Vec<u8>, Fallo> {
        self.t.orden(0, orden, &a.0)
    }

    /// Pasa al diario lo que anotó el transporte.
    pub fn recoger_notas(&mut self) {
        for n in core::mem::take(&mut self.t.notas) {
            self.diario.anotar(n);
        }
    }

    pub fn evento(&mut self, e: Evento) {
        self.aire.eventos.push(e);
    }

    // --- Dónde está cada cosa -------------------------------------------------

    pub fn red(&self, interfaz: u8) -> Result<usize, Fallo> {
        self.redes
            .iter()
            .position(|r| r.i.as_ref().is_some_and(|i| i.id == interfaz))
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay interfaz {}", interfaz)))
    }

    pub fn esta(&self, id: u16) -> Result<usize, Fallo> {
        self.estaciones.iter().position(|e| e.e.id == id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay estación {}", id)))
    }

    /// La estación del servicio con ese número en el firmware.
    pub fn de_fw(&self, sta: u8) -> Option<usize> {
        self.estaciones.iter().position(|e| e.sta == sta)
    }

    /// El punto de acceso al que está unida una red.
    pub fn punto_de(&self, r: usize) -> Option<usize> {
        if self.redes[r].modo() != Some(Modo::Estacion) {
            return None;
        }
        self.estaciones.iter().position(|e| e.red == r)
    }

    pub fn canal_de(&self, r: usize) -> Option<Canal> {
        let n = self.redes.get(r)?.contexto?;
        self.canales.iter().find(|c| c.0 == n).map(|c| c.1)
    }

    /// Las redes que existen, y las que tienen interfaz.
    pub fn hay_redes(&self) -> usize {
        if self.pan { 2 } else { 1 }
    }

    pub fn hay_monitor(&self) -> bool {
        self.redes[BSS].modo() == Some(Modo::Monitor)
    }

    /// Alguna red está asociada o con sus balizas saliendo.
    pub fn unida(&self) -> bool {
        self.redes.iter().any(|r| r.puesto.is_some_and(|p| p.asociada()))
    }

    /// La banda en la que está la radio.
    pub fn banda(&self) -> Banda {
        let puesto = |r: &Red| r.i.as_ref().and(r.puesto).map(|p| p.banda());
        self.redes.iter().find_map(puesto).unwrap_or(if self.fab.g2 { Banda::G2 } else { Banda::G5 })
    }

    // --- Lo que quedó sin salir --------------------------------------------------

    /// Descuenta una trama de las que su estación tiene en la cola de la red.
    pub fn descontar(&mut self, ficha: u64) {
        let (_, estacion, _, tid) = abrir(ficha);
        if let Some(tid) = tid
            && let Some(k) = estacion.and_then(|id| self.esta(id).ok())
            && let Some(n) = self.estaciones[k].en_vuelo.get_mut(usize::from(tid))
        {
            *n = n.saturating_sub(1);
        }
    }

    /// Avisa de las tramas de una cola que ya no van a salir.
    pub fn perder(&mut self, fichas: Vec<Ficha>) {
        for f in fichas {
            self.descontar(f.ficha);
            self.cuenta.tx_errores = self.cuenta.tx_errores.wrapping_add(1);
            let (marca, estacion, ..) = abrir(f.ficha);
            if marca != 0 {
                self.aire.enviadas.push(Enviada { marca, estacion, tramas: 1, ..Enviada::default() });
            }
        }
    }

    // --- Caídas ----------------------------------------------------------------------

    /// Olvida todo lo puesto en el firmware, sin hablarle.
    pub fn olvidar(&mut self) {
        self.corre = false;
        self.canales.clear();
        self.redes = Default::default();
        self.estaciones.clear();
        self.busca = None;
        self.region = Region::default();
        self.fisica.clear();
        self.llenas = 0;
        self.lugares = 0;
        self.ajuste = Ajuste::default();
        self.calor.olvidar();
        self.bt.olvidar();
        self.ruido = 0;
        self.ocupacion.clear();
    }

    /// El firmware falló: se muestra lo que dejó dicho y se vuelve a arrancar.
    pub fn levantar(&mut self, motivo: String) {
        let ahora = monotonico();
        self.diario.avisar(format!("el firmware falló: {}", motivo));
        self.recoger_notas();
        for l in self.volcar() {
            self.diario.avisar(l);
        }
        let _ = self.t.parar();
        self.olvidar();
        self.motivo = motivo;
        self.caidas.retain(|c| ahora.saturating_sub(*c) < 60 * SEGUNDO);
        self.caidas.push(ahora);
        // Uno que se cae sin parar no se carga sin parar.
        if self.caidas.len() > 4 {
            self.reintento = ahora.saturating_add(30 * SEGUNDO);
            self.diario.avisar("se cayó más de cuatro veces en un minuto: se vuelve a cargar en 30 s");
            return;
        }
        self.volver();
    }

    /// Arranca otra vez tras una caída, un enfriamiento o el interruptor, y le dice
    /// al servicio que ponga todo de nuevo.
    pub fn volver(&mut self) {
        if !self.encendida || self.dormido || self.tapada || self.enfriar != 0 {
            return;
        }
        match self.arrancar() {
            Ok(()) => {
                self.reintento = 0;
                let motivo = core::mem::take(&mut self.motivo);
                self.evento(Evento::Rearrancado { motivo });
            }
            Err(f) => {
                self.diario.avisar(format!("volver a arrancar el firmware: {}", f));
                self.recoger_notas();
                for l in self.volcar() {
                    self.diario.anotar(l);
                }
                let _ = self.t.parar();
                self.olvidar();
                self.reintento = monotonico().saturating_add(5 * SEGUNDO);
            }
        }
    }

    /// Si una orden dejó caído al firmware, lo levanta. Se llama al terminar cada
    /// función del servicio.
    pub fn cerrar(&mut self) {
        self.recoger_notas();
        if self.corre && self.t.caido && !self.t.ausente {
            self.levantar(String::from("no contestó una orden o rechazó lo que se le pidió"));
        }
    }

    /// La antena por la que sale lo que no va por todas: la primera que haya.
    pub fn antena_sola(&self) -> u8 {
        self.antenas_tx & self.antenas_tx.wrapping_neg()
    }
}

/// Lo que se guarda con cada trama en cola: su marca, la estación, su categoría y,
/// si va por la cola de la red, el TID.
pub fn cerrar(marca: u32, estacion: Option<u16>, acceso: u8, tid: Option<u8>) -> u64 {
    u64::from(marca) | u64::from(estacion.unwrap_or(0xffff)) << 32 | u64::from(acceso) << 48 | u64::from(tid.unwrap_or(0xff)) << 56
}

pub fn abrir(ficha: u64) -> (u32, Option<u16>, u8, Option<u8>) {
    let e = (ficha >> 32) as u16;
    let t = (ficha >> 56) as u8;
    (ficha as u32, (e != 0xffff).then_some(e), (ficha >> 48) as u8, (t != 0xff).then_some(t))
}
