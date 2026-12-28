//! El chip entero: el camino al firmware y lo que se le ha puesto.
//!
//! Hay dos tratos con el firmware. El de la segunda generación (22000 en
//! adelante, `nuevo`) habla de MAC, enlaces y estaciones, y elige solo las tasas.
//! El de 7000 a 9000 (`viejo`) habla de contextos y uniones, y las tasas las
//! lleva este módulo. Lo que el servicio ve es igual.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::fallo::Causa;
use controlador::familias::wifi::{
    Ahorro, Baliza, Canal, Capacidades, Cifrado, Clave, Contadores, Enlace, Enviada, EstadoEstacion, Estacion, Evento, Filtro, Interfaz, MedidasEstacion, Modo, Novedades,
    Ocupacion, Region,
};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};
use intel_wifi::tasas::{Escala, Escrita};
use intel_wifi::{Arma, Familia, Ficha, Transporte, Ucode};

use crate::dicho::Dicho;
use crate::modelos::{Modelo, Radio};
use crate::nvm::Nvm;
use crate::plataforma::Plataforma;

/// Contextos de canal, MAC y enlaces que lleva el firmware.
pub const CONTEXTOS: usize = 3;
pub const ENLACES: u8 = 4;
/// Lo que el firmware entiende por «ninguno» en un número de contexto.
pub const NINGUNO: u32 = 0xffff_ffff;

pub const AGREGAR: u32 = 1;
pub const CAMBIAR: u32 = 2;
pub const QUITAR: u32 = 3;

/// Los TID que usan las colas de gestión.
pub const TID_GESTION: usize = 8;

const SEGUNDO: i64 = 1_000_000_000;

/// Un contexto de canal del firmware. Lo comparten los del servicio que caben uno
/// en otro (el del punto propio y el de la red a la que se está unido), porque
/// dos en el mismo canal se turnarían el aire; vale el más ancho.
#[derive(Clone, Debug, Default)]
pub struct Radiado {
    /// Los números del servicio y el canal que pidió cada uno.
    pub usan: Vec<(u8, Canal)>,
    pub puesto: Option<Canal>,
}

impl Radiado {
    pub fn pedido(&self) -> Option<Canal> {
        self.usan.iter().map(|(_, c)| *c).max_by_key(|c| c.ancho.mhz())
    }
}

/// Una estación que solo existe para el firmware: la de difusión, la de grupo o
/// la de monitor.
#[derive(Clone, Copy, Debug)]
pub struct Interna {
    pub sta: u8,
    pub cola: Option<usize>,
}

/// Un enlace de una interfaz, como está en el firmware.
pub struct EnlacePuesto {
    pub fw: u8,
    /// El contexto que usa, con el número del servicio.
    pub contexto: Option<u8>,
    /// Ya está en el firmware.
    pub puesto: bool,
    pub activo: bool,
    pub datos: Enlace,
    pub grupo: Option<Interna>,
    pub difusion: Option<Interna>,
    pub monitor: Option<Interna>,
    pub baliza: Option<Baliza>,
    /// Los AID con algo guardado; 0 son las de grupo.
    pub tim: Vec<u16>,
    /// La clave de integridad de grupo puesta: el firmware lleva una por enlace.
    pub integridad: Option<u8>,
    /// Las claves de grupo puestas: índice, estaciones y banderas.
    pub claves: Vec<(u8, u32, u32)>,
    /// Las de grupo que dio el servicio, para ponerlas cuando el enlace se
    /// encienda o el punto empiece.
    pub llaves: Vec<Clave>,
    /// La energía con que llegó la última baliza.
    pub senal: i8,
    pub oida: Option<Oida>,
}

/// La última baliza del punto: con ella el trato viejo sabe cuándo le toca el DTIM.
#[derive(Clone, Copy, Debug)]
pub struct Oida {
    pub tsf: u64,
    /// El reloj del chip al llegar, en µs.
    pub reloj: u32,
    /// Balizas que faltaban para el DTIM.
    pub faltan: u8,
}

pub struct Inter {
    pub i: Interfaz,
    pub fw: u8,
    pub enlaces: Vec<EnlacePuesto>,
    pub ahorro: Ahorro,
    /// Se está reservando tiempo de canal.
    pub protegida: bool,
}

impl Inter {
    pub fn enlace(&self, id: u8) -> Option<&EnlacePuesto> {
        self.enlaces.iter().find(|e| e.datos.id == id)
    }

    pub fn asociada(&self) -> bool {
        self.enlaces.iter().any(|e| e.datos.asociado)
    }
}

/// Una estación del servicio.
pub struct Esta {
    pub e: Estacion,
    pub estado: EstadoEstacion,
    /// Su número en el firmware en cada enlace.
    pub fw: Vec<(u8, u8)>,
    /// Las colas por TID, y la de gestión.
    pub colas: [Option<usize>; 9],
    /// Con qué número recibe el firmware cada agregación.
    pub baids: [Option<u8>; 8],
    pub dormida: bool,
    /// Tramas que se dejaron salir mientras duerme y no han salido.
    pub sueltas: u16,
    /// Hasta cuándo se da por abierto su periodo de U-APSD (0: cerrado). Mientras
    /// dura, otra petición suya no cuenta.
    pub servicio: i64,
    /// Cuándo se le dijo al servicio que sigue ahí, sin que lo pidiera.
    pub avisada: i64,
    pub m: MedidasEstacion,
    pub ultima: i64,
    /// Las claves puestas (índice y banderas) y la que se usa para enviar.
    pub claves: Vec<(u8, u32)>,
    pub envia_con: Option<Cifrado>,
    /// La tabla de tasas, donde no las lleva el firmware.
    pub escala: Option<Escala>,
    /// Los TID que ya agregan al enviar y la ventana (solo en el trato viejo).
    pub agrega: [Option<u16>; 8],
    /// La próxima secuencia de cada TID (trato viejo).
    pub secuencias: [u16; 9],
    /// Las claves con que se cifra cada trama (trato viejo).
    pub cifra: Vec<crate::viejo::claves::Cifra>,
    pub fallos_seguidos: u32,
    /// Lo que se le dijo al servicio que junte: los TID y hasta cuántos bytes.
    pub junta: (u8, u16),
    /// Lo que dijo el firmware de cada número de estación: TID y bytes.
    pub juntas: Vec<(u8, u8, u32)>,
    /// Los TID con un `BlockAck` que admite A-MSDU (trato viejo).
    pub acordados: u8,
}

impl Esta {
    /// Un bit por cada número que tiene en el firmware.
    pub fn mascara(&self) -> u32 {
        self.fw.iter().fold(0, |m, (_, s)| m | 1u32.checked_shl(u32::from(*s)).unwrap_or(0))
    }

    pub fn en(&self, enlace: u8) -> Option<u8> {
        self.fw.iter().find(|(e, _)| *e == enlace).map(|(_, s)| *s)
    }
}

/// La búsqueda en marcha.
pub struct Busca {
    pub interfaz: u8,
    pub cancelada: bool,
    /// Lo que falta: los canales de 6 GHz van en una orden aparte.
    pub resto: Option<controlador::familias::wifi::Buscar>,
    pub desde: i64,
}

pub struct Chip {
    pub t: Transporte,
    pub m: Modelo,
    pub archivos: Firmware,
    pub diario: Diario,
    pub u: Ucode,
    pub nvm: Nvm,
    /// Lo que el fabricante del equipo le fija.
    pub plataforma: Plataforma,
    pub caps: Capacidades,
    /// Cómo escribe este firmware las tasas al recibir y al enviar.
    pub escrita: Escrita,
    /// El SKU que dijo el firmware tiene recortados los anchos de wifi 7.
    pub recortado: bool,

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
    /// El país que rige en el firmware y quién lo dijo.
    pub pais: [u8; 2],
    pub fuente_pais: u8,
    pub contextos: [Radiado; CONTEXTOS],
    pub interfaces: Vec<Inter>,
    pub estaciones: Vec<Esta>,
    pub busca: Option<Busca>,
    /// Lo que dijo en su baliza cada punto oído.
    pub dichos: Vec<Dicho>,
    pub fifos: crate::amsdu::Fifos,
    /// Con qué despertar al equipo la próxima vez que duerma.
    pub vela: Option<controlador::familias::wifi::Despertar>,
    /// El firmware quedó velando mientras la máquina duerme.
    pub en_vela: bool,
    pub sin_ebs: bool,
    pub filtro: Filtro,
    pub antenas_tx: u8,
    pub antenas_rx: u8,
    /// La antena por la que salió la última de gestión.
    pub alterna: u8,
    pub rts: Option<u16>,
    /// Las categorías que se quedaron sin lugar en su cola.
    pub llenas: u8,
    pub ocupacion: Vec<Ocupacion>,
    /// El Bluetooth está usando el aire de 2.4 GHz.
    pub bluetooth: bool,
    pub temperatura: Option<i32>,
    /// Lo último que dijo el RX_PHY, que en los viejos va aparte de la trama.
    pub fisica: Vec<u8>,
    pub ampdu: u32,
    pub ampdu_bit: Option<bool>,
    /// El ahorro por antenas como estación.
    pub antenas: crate::antenas::Antenas,
    pub viejo: crate::viejo::Viejo,
    pub cuenta: Contadores,
    pub aire: Novedades,
}

impl Chip {
    /// El trato es el de 22000 en adelante.
    pub fn nuevo(&self) -> bool {
        self.m.mac.gen2()
    }

    /// Los firmware de wifi 7 arrancan y configuran la radio en otro orden.
    pub fn siete(&self) -> bool {
        matches!(self.m.radio, Radio::Fm | Radio::Wh)
    }

    pub fn v(&self, grupo: u8, orden: u8, falta: u8) -> u8 {
        self.u.version_orden(grupo, orden, falta)
    }

    pub fn orden(&mut self, grupo: u8, orden: u8, a: &Arma) -> Result<Vec<u8>, Fallo> {
        self.t.orden(grupo, orden, &a.0)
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

    pub fn inter(&self, id: u8) -> Result<usize, Fallo> {
        self.interfaces.iter().position(|i| i.i.id == id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay interfaz {}", id)))
    }

    /// Una interfaz y uno de sus enlaces.
    pub fn donde(&self, interfaz: u8, enlace: u8) -> Result<(usize, usize), Fallo> {
        let i = self.inter(interfaz)?;
        let e = self.interfaces[i]
            .enlaces
            .iter()
            .position(|e| e.datos.id == enlace)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no tiene el enlace {}", interfaz, enlace)))?;
        Ok((i, e))
    }

    pub fn esta(&self, id: u16) -> Result<usize, Fallo> {
        self.estaciones.iter().position(|e| e.e.id == id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay estación {}", id)))
    }

    /// La estación del servicio con ese número en el firmware.
    pub fn de_fw(&self, sta: u8) -> Option<usize> {
        self.estaciones.iter().position(|e| e.fw.iter().any(|(_, s)| *s == sta))
    }

    /// Interfaz y enlace del servicio que tienen ese número de enlace en el firmware.
    pub fn de_enlace(&self, fw: u8) -> Option<(usize, usize)> {
        self.interfaces.iter().enumerate().find_map(|(i, x)| x.enlaces.iter().position(|e| e.fw == fw).map(|e| (i, e)))
    }

    /// Un número de estación libre en el firmware.
    pub fn sta_libre(&self) -> Result<u8, Fallo> {
        self.sta_libre_desde(0)
    }

    pub fn sta_libre_desde(&self, desde: u8) -> Result<u8, Fallo> {
        let tope = if self.u.estaciones == 0 { 16 } else { self.u.estaciones.min(32) } as u8;
        (desde..tope)
            .find(|n| {
                let interna = |i: &Option<Interna>| i.is_some_and(|i| i.sta == *n);
                self.de_fw(*n).is_none()
                    && self.viejo.auxiliar.is_none_or(|a| a != *n)
                    && !self.interfaces.iter().flat_map(|i| &i.enlaces).any(|e| interna(&e.grupo) || interna(&e.difusion) || interna(&e.monitor))
            })
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("el firmware no lleva más de {} estaciones", tope)))
    }

    pub fn canal_de(&self, i: usize, e: usize) -> Option<Canal> {
        let c = self.interfaces.get(i)?.enlaces.get(e)?.contexto?;
        self.contextos.iter().flat_map(|r| &r.usan).find(|u| u.0 == c).map(|u| u.1)
    }

    /// Está asociada y el firmware lo sabe: a los viejos no se les dice hasta oír
    /// una baliza.
    pub fn unida(&self, i: usize) -> bool {
        let x = &self.interfaces[i];
        x.asociada() && (self.nuevo() || x.enlaces.iter().any(|e| e.oida.is_some()))
    }

    /// Cuál contexto del firmware lleva ese del servicio.
    pub fn radiado(&self, contexto: u8) -> Option<usize> {
        self.contextos.iter().position(|r| r.usan.iter().any(|u| u.0 == contexto))
    }

    /// El punto de acceso al que está unida una interfaz de estación.
    pub fn punto_de(&self, interfaz: u8) -> Option<usize> {
        let i = self.interfaces.iter().find(|i| i.i.id == interfaz)?;
        if i.i.modo != Modo::Estacion {
            return None;
        }
        self.estaciones.iter().position(|e| e.e.interfaz == interfaz)
    }

    // --- Lo que quedó sin salir --------------------------------------------------

    /// Avisa de las tramas de una cola que ya no van a salir.
    pub fn perder(&mut self, fichas: Vec<Ficha>) {
        for f in fichas {
            self.cuenta.tx_errores = self.cuenta.tx_errores.wrapping_add(1);
            let (marca, estacion, _) = abrir(f.ficha);
            if marca == crate::antenas::MARCA {
                self.antenas_dichas(false);
            } else if marca != 0 {
                self.aire.enviadas.push(Enviada { marca, estacion, tramas: 1, ..Enviada::default() });
            }
        }
    }

    // --- Caídas ----------------------------------------------------------------------

    /// Olvida todo lo puesto en el firmware, sin hablarle.
    pub fn olvidar(&mut self) {
        self.corre = false;
        self.contextos = Default::default();
        self.interfaces.clear();
        self.estaciones.clear();
        self.busca = None;
        self.region = Region::default();
        self.bluetooth = false;
        self.fisica.clear();
        self.ampdu_bit = None;
        self.llenas = 0;
        self.antenas = Default::default();
        self.viejo.olvidar();
    }

    /// El firmware falló: se muestra lo que dejó dicho y se vuelve a arrancar.
    pub fn levantar(&mut self, motivo: String) {
        let ahora = monotonico();
        self.diario.avisar(format!("el firmware falló: {}", motivo));
        self.recoger_notas();
        for l in self.t.volcar() {
            self.diario.avisar(l);
        }
        if self.t.reinicio_total {
            self.diario.avisar("el chip pide reiniciar también la parte que comparte con el Bluetooth: si no vuelve, hay que apagar la máquina del todo");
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
        match self.arrancar(false) {
            Ok(()) => {
                self.reintento = 0;
                let motivo = core::mem::take(&mut self.motivo);
                self.evento(Evento::Rearrancado { motivo });
            }
            Err(f) => {
                self.diario.avisar(format!("volver a arrancar el firmware: {}", f));
                self.recoger_notas();
                for l in self.t.volcar() {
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

    /// La antena por la que sale lo que no va por todas: la que no comparte con el
    /// Bluetooth si este está usando el aire.
    pub fn antena_sola(&self) -> u8 {
        let propia = if self.m.mac.familia <= Familia::S8000 { 1 } else { 2 };
        if self.antenas_tx & propia != 0 { propia } else { self.antenas_tx & self.antenas_tx.wrapping_neg() }
    }
}

/// Lo que se guarda con cada trama en cola: su marca, la estación y su categoría.
pub fn cerrar(marca: u32, estacion: Option<u16>, acceso: u8) -> u64 {
    u64::from(marca) | u64::from(estacion.unwrap_or(0xffff)) << 32 | u64::from(acceso) << 48
}

pub fn abrir(ficha: u64) -> (u32, Option<u16>, u8) {
    let e = (ficha >> 32) as u16;
    (ficha as u32, (e != 0xffff).then_some(e), (ficha >> 48) as u8)
}
