//! Lo que comparten los módulos de la familia `bluetooth`: los transportes HCI
//! estándar y el `ControladorBluetooth` hecho sobre ellos.
//!
//! - `usb`: la clase USB de Bluetooth.
//! - `h4`: UART de cuatro hilos.
//! - `tres_hilos`: H5 y BCSP.
//! - `sdio`: las funciones SDIO estándar Type-A y Type-B.
//! - `energia`: las líneas GPIO que el ACPI le da a un chip por serie.
//! - `vigilado`: cualquiera de ellos mirando lo que llega, para los sucesos de
//!   fabricante y los volcados.
//!
//! Un módulo abre su enlace y se lo da a `Adaptador` con su **preparación**: lo
//! que hay que hacerle al chip antes de que hable HCI (identificarlo, subirle el
//! firmware). El adaptador la corre al arrancar y cada vez que hay que
//! recuperarlo. Para eso, mientras el enlace no está `arrancado`, se habla con
//! el chip esperando cada respuesta (`orden`, `Enlace::esperar`).

#![no_std]

extern crate alloc;

pub mod energia;
pub mod h4;
pub mod sdio;
pub mod tres_hilos;
pub mod usb;
pub mod vigilado;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::Comun;
use controlador::familias::bluetooth::{
    Capacidades, ControladorBluetooth, ErrorEnvio, FormatoVoz, Novedades, PaqueteHci, Reanudacion, TipoHci, Transporte,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};

/// Un transporte HCI ya abierto. Empieza parado: se habla esperando. Con
/// `arrancar` pasa a avisar y `atender` recoge lo que llega.
pub trait Enlace: Send {
    fn transporte(&self) -> Transporte;

    fn capacidades(&self) -> Capacidades;

    /// Como `ControladorBluetooth::enviar`; también vale parado.
    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio>;

    /// Parado: el siguiente paquete del chip, esperando hasta `plazo_ms`.
    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo>;

    /// Empieza a avisar lo que llega.
    fn arrancar(&mut self) -> Result<(), Fallo>;

    /// Vuelve a estar parado.
    fn detener(&mut self);

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades;

    fn plazo(&self) -> Option<i64> {
        None
    }

    fn vencer(&mut self, _ahora: i64) -> Novedades {
        Novedades::default()
    }

    /// La voz va dentro del mismo flujo salvo que el transporte diga otra cosa.
    fn voz(&mut self, _conexiones: u8, _formato: FormatoVoz) -> Result<(), Fallo> {
        Ok(())
    }

    /// Deja de avisar y queda quieto; devuelve lo que no pudo.
    fn suspender(&mut self, despertar: bool) -> Vec<String>;

    fn reanudar(&mut self) -> Result<(), Fallo>;

    /// Reinicia el enlace (el puerto USB, la sincronía de H5…), parado.
    fn reiniciar(&mut self) -> Result<(), Fallo>;

    fn ausente(&self) -> bool;

    /// Por dónde y en qué puerto.
    fn describir(&self) -> String;
}

/// Los bytes de una orden HCI: código, largo y parámetros. `None` si los
/// parámetros pasan de 255.
pub fn armar_orden(codigo: u16, parametros: &[u8]) -> Option<Vec<u8>> {
    let largo = u8::try_from(parametros.len()).ok()?;
    let mut orden = Vec::with_capacity(3 + parametros.len());
    orden.extend_from_slice(&codigo.to_le_bytes());
    orden.push(largo);
    orden.extend_from_slice(parametros);
    Some(orden)
}

/// Si `evento` contesta a la orden `codigo`: lo que devolvió (el estado
/// primero). Un `Command_Status` devuelve solo el estado.
pub fn respuesta_de<'a>(evento: &'a [u8], codigo: u16) -> Option<&'a [u8]> {
    let [bajo, alto] = codigo.to_le_bytes();
    match evento {
        // Command_Complete: paquetes libres, código y lo devuelto.
        [0x0e, _, _, b, a, resto @ ..] if (*b, *a) == (bajo, alto) => Some(resto),
        // Command_Status: estado, paquetes libres y código.
        [0x0f, _, _, _, b, a, ..] if (*b, *a) == (bajo, alto) => evento.get(2..3),
        _ => None,
    }
}

/// Manda una orden con el enlace parado y espera su respuesta. Devuelve lo que
/// trajo, sin el byte de estado; un estado distinto de cero es un fallo.
pub fn orden<E: Enlace + ?Sized>(enlace: &mut E, codigo: u16, parametros: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
    let bytes = armar_orden(codigo, parametros)
        .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la orden {codigo:#06x} no cabe en un paquete")))?;
    enlace
        .enviar(TipoHci::Orden, &bytes)
        .map_err(|e| Fallo::nuevo(Causa::Protocolo, format!("mandar la orden {codigo:#06x}: {}", e.texto())))?;
    let plazo = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
    loop {
        let queda = plazo.saturating_sub(monotonico());
        if queda <= 0 {
            return Err(Fallo::plazo(&format!("la orden {codigo:#06x}")));
        }
        let queda_ms = u32::try_from(queda / 1_000_000).unwrap_or(plazo_ms).max(1);
        let Some(p) = enlace.esperar(queda_ms)? else { continue };
        if p.tipo != TipoHci::Evento {
            continue;
        }
        if let Some(devuelto) = respuesta_de(&p.datos, codigo) {
            return match devuelto {
                [0, resto @ ..] => Ok(resto.to_vec()),
                [estado, ..] => Err(Fallo::nuevo(
                    Causa::Rechazado,
                    format!("la orden {codigo:#06x} terminó con el error HCI {estado:#04x}"),
                )),
                [] => Ok(Vec::new()),
            };
        }
    }
}

/// Manda una orden sin esperar respuesta, para las que el chip no contesta o
/// contesta con un suceso de fabricante (`esperar_paquete`).
pub fn mandar<E: Enlace + ?Sized>(enlace: &mut E, codigo: u16, parametros: &[u8]) -> Result<(), Fallo> {
    let bytes = armar_orden(codigo, parametros)
        .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la orden {codigo:#06x} no cabe en un paquete")))?;
    enlace
        .enviar(TipoHci::Orden, &bytes)
        .map_err(|e| Fallo::nuevo(Causa::Protocolo, format!("mandar la orden {codigo:#06x}: {}", e.texto())))
}

/// Con el enlace parado, espera el primer paquete que `elegir` reconozca; los
/// demás se descartan.
pub fn esperar_paquete<E: Enlace + ?Sized, T>(
    enlace: &mut E,
    que: &str,
    plazo_ms: u32,
    mut elegir: impl FnMut(&PaqueteHci) -> Option<T>,
) -> Result<T, Fallo> {
    let plazo = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
    loop {
        let queda = plazo.saturating_sub(monotonico());
        if queda <= 0 {
            return Err(Fallo::plazo(que));
        }
        let queda_ms = u32::try_from(queda / 1_000_000).unwrap_or(plazo_ms).max(1);
        let Some(p) = enlace.esperar(queda_ms)? else { continue };
        if let Some(t) = elegir(&p) {
            return Ok(t);
        }
    }
}

/// `Read_BD_ADDR` con el enlace parado: la dirección como va por HCI (el byte
/// menos significativo primero).
pub fn leer_direccion<E: Enlace + ?Sized>(enlace: &mut E) -> Result<[u8; 6], Fallo> {
    let d = orden(enlace, 0x1009, &[], 2000).map_err(|e| e.en("Read_BD_ADDR"))?;
    d.get(..6)
        .and_then(|d| <[u8; 6]>::try_from(d).ok())
        .ok_or_else(|| Fallo::protocolo(format!("la dirección del chip llegó con {} bytes", d.len())))
}

/// Una dirección como se escribe: el byte más significativo primero.
pub fn texto_direccion(d: [u8; 6]) -> String {
    let [a, b, c, e, f, g] = d;
    format!("{g:02X}:{f:02X}:{e:02X}:{c:02X}:{b:02X}:{a:02X}")
}

/// `HCI_Reset` y `Read_Local_Version_Information` con el enlace parado.
pub fn reiniciar_y_leer_version<E: Enlace + ?Sized>(enlace: &mut E) -> Result<Version, Fallo> {
    orden(enlace, 0x0c03, &[], 3000).map_err(|e| e.en("HCI_Reset"))?;
    let v = orden(enlace, 0x1001, &[], 2000).map_err(|e| e.en("Read_Local_Version_Information"))?;
    match v.as_slice() {
        [hci, r0, r1, lmp, f0, f1, s0, s1, ..] => Ok(Version {
            hci: *hci,
            revision: u16::from_le_bytes([*r0, *r1]),
            lmp: *lmp,
            fabricante: u16::from_le_bytes([*f0, *f1]),
            subversion: u16::from_le_bytes([*s0, *s1]),
        }),
        _ => Err(Fallo::protocolo(format!("la versión del chip llegó con {} bytes", v.len()))),
    }
}

/// Lo que un chip dice de sí por HCI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Version {
    pub hci: u8,
    pub revision: u16,
    pub lmp: u8,
    /// Identificador de fabricante asignado por el Bluetooth SIG.
    pub fabricante: u16,
    pub subversion: u16,
}

impl Version {
    /// La versión del Core Specification que anuncia.
    pub fn bluetooth(self) -> &'static str {
        const NOMBRES: [&str; 14] =
            ["1.0b", "1.1", "1.2", "2.0", "2.1", "3.0", "4.0", "4.1", "4.2", "5.0", "5.1", "5.2", "5.3", "5.4"];
        NOMBRES.get(usize::from(self.hci)).copied().unwrap_or("posterior a 5.4")
    }
}

/// Lo que deja una preparación.
#[derive(Default)]
pub struct Preparado {
    /// Nombre comercial del chip, versión y firmware.
    pub chip: String,
    /// Ver `ControladorBluetooth::ajustes_tras_reinicio`.
    pub ajustes: Vec<Vec<u8>>,
}

/// Deja al chip hablando HCI normal, con el enlace parado.
pub type Preparacion<E> = Box<dyn FnMut(&mut E, &mut Diario) -> Result<Preparado, Fallo> + Send>;

/// El `ControladorBluetooth` de un enlace y la preparación de su chip.
pub struct Adaptador<E: Enlace> {
    enlace: E,
    preparar: Preparacion<E>,
    preparado: Preparado,
    diario: Diario,
    despertar: bool,
    voz: (u8, FormatoVoz),
}

impl<E: Enlace> Adaptador<E> {
    /// Prepara el chip y arranca el enlace.
    pub fn nuevo(mut enlace: E, mut diario: Diario, mut preparar: Preparacion<E>) -> Result<Adaptador<E>, Fallo> {
        let preparado = preparar(&mut enlace, &mut diario)?;
        enlace.arrancar()?;
        diario.anotar(format!("{} por {}", preparado.chip, enlace.describir()));
        Ok(Adaptador { enlace, preparar, preparado, diario, despertar: false, voz: (0, FormatoVoz::Cvsd16) })
    }
}

impl<E: Enlace> Comun for Adaptador<E> {
    fn describir(&self) -> String {
        format!("{} por {}", self.preparado.chip, self.enlace.describir())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.enlace.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.enlace.suspender(self.despertar)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.enlace.reanudar()?;
        let mut r = Reanudacion { retomado: true, ..Reanudacion::default() };
        if self.voz.0 != 0
            && let Err(e) = self.enlace.voz(self.voz.0, self.voz.1)
        {
            r.notas.push(e.texto);
        }
        Ok(r)
    }
}

impl<E: Enlace> ControladorBluetooth for Adaptador<E> {
    fn chip(&self) -> String {
        self.preparado.chip.clone()
    }

    fn transporte(&self) -> Transporte {
        self.enlace.transporte()
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if tipo == TipoHci::Evento || tipo.largo_total(datos) != Some(datos.len()) {
            return Err(ErrorEnvio::Medida);
        }
        self.enlace.enviar(tipo, datos)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        self.enlace.atender(numero, paquete)
    }

    fn plazo(&self) -> Option<i64> {
        self.enlace.plazo()
    }

    fn vencer(&mut self, ahora: i64) -> Novedades {
        self.enlace.vencer(ahora)
    }

    fn capacidades(&self) -> Capacidades {
        self.enlace.capacidades()
    }

    fn ajustes_tras_reinicio(&self) -> Vec<Vec<u8>> {
        self.preparado.ajustes.clone()
    }

    fn voz(&mut self, conexiones: u8, formato: FormatoVoz) -> Result<(), Fallo> {
        self.enlace.voz(conexiones, formato)?;
        self.voz = (conexiones, formato);
        Ok(())
    }

    fn recuperar(&mut self) -> Result<Vec<String>, Fallo> {
        self.enlace.detener();
        self.enlace.reiniciar().map_err(|e| e.en("reiniciar el transporte"))?;
        self.preparado = (self.preparar)(&mut self.enlace, &mut self.diario)?;
        self.enlace.arrancar()?;
        self.voz = (0, self.voz.1);
        let linea = format!("recuperado: {}", self.preparado.chip);
        self.diario.anotar(linea.clone());
        Ok(alloc::vec![linea])
    }

    fn despertar_con(&mut self, si: bool) -> Result<(), Fallo> {
        if si && !self.enlace.capacidades().despierta {
            return Err(Fallo::no_soportado("despertar al equipo por este transporte"));
        }
        self.despertar = si;
        Ok(())
    }
}

/// Junta los trozos de un flujo de una sola clase de paquete.
pub struct Reensamblador {
    tipo: TipoHci,
    bufer: Vec<u8>,
}

impl Reensamblador {
    pub fn nuevo(tipo: TipoHci) -> Reensamblador {
        Reensamblador { tipo, bufer: Vec::new() }
    }

    /// Agrega un trozo y saca los paquetes que queden enteros.
    pub fn agregar(&mut self, trozo: &[u8], salida: &mut impl Extend<PaqueteHci>) {
        self.bufer.extend_from_slice(trozo);
        while let Some(total) = self.tipo.largo_total(&self.bufer) {
            if self.bufer.len() < total {
                break;
            }
            let resto = self.bufer.split_off(total);
            let datos = core::mem::replace(&mut self.bufer, resto);
            salida.extend(Some(PaqueteHci { tipo: self.tipo, datos }));
        }
    }

    /// Tira lo que haya a medias (se perdió un trozo).
    pub fn vaciar(&mut self) {
        self.bufer.clear();
    }
}
