//! El PN533 por USB (sus tramas sobre bulk) y el del ACR122U (dentro de
//! mensajes CCID).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use comun_periferico::usb::{self, Usb};
use controlador::avisos::Avisos;
use controlador::buses::usb::AparatoUsb;
use controlador::familias::periferico::{Etiqueta, InfoNfc, LectorNfc};
use controlador::{Causa, Fallo};
use nfc::pn53x::{self, Enlace53x, Pn53x, Trama};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::Lector;

const ESCRITURA_MS: u32 = 1_000;
/// Cuánto se espera de una vez, para no tener tomado el aparato.
const TRAMO_MS: u32 = 200;
const ACK_MS: u64 = 1_000;

/// Los dos puntos bulk de un lector y si sigue ahí.
pub struct Puntos {
    pub usb: Usb,
    entrada: u8,
    salida: u8,
    paquete: usize,
    retirado: AtomicBool,
}

impl Puntos {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: &Avisos, retiro: u32) -> Result<Puntos, Fallo> {
        let interfaz = usb::primera(&*aparato)?;
        let (entrada, salida) = usb::bulk(&interfaz)?;
        aparato.avisar_retiro(avisos, retiro)?;
        Ok(Puntos {
            usb: Usb::nuevo(aparato),
            entrada: entrada.direccion,
            salida: salida.direccion,
            paquete: usize::from(entrada.paquete_maximo).max(8),
            retirado: AtomicBool::new(false),
        })
    }

    pub fn retirar(&self) {
        self.retirado.store(true, Ordering::Release);
    }

    pub fn ausente(&self) -> bool {
        self.retirado.load(Ordering::Acquire) || self.usb.aparato().ausente()
    }

    /// Manda un mensaje; con `cerrar`, seguido de un paquete vacío si llena los
    /// paquetes justos.
    pub fn escribir(&self, datos: &[u8], cerrar: bool) -> Result<(), Fallo> {
        let a = self.usb.aparato();
        a.escribir(self.salida, datos, ESCRITURA_MS)?;
        if cerrar && datos.len().is_multiple_of(self.paquete) {
            a.escribir(self.salida, &[], ESCRITURA_MS)?;
        }
        Ok(())
    }

    /// Añade a `acumulado` lo siguiente que llegue antes de `limite`.
    pub fn leer(&self, acumulado: &mut Vec<u8>, limite: Instante) -> Result<(), Fallo> {
        let mut b = alloc::vec![0u8; 1024usize.next_multiple_of(self.paquete)];
        loop {
            if self.retirado.load(Ordering::Acquire) {
                return Err(Fallo::ausente("el lector NFC"));
            }
            let falta = limite.duracion_desde(Instante::ahora()).como_ms();
            if falta == 0 {
                return Err(Fallo::plazo("que el lector NFC conteste"));
            }
            let tramo = falta.min(u64::from(TRAMO_MS)) as u32;
            // El cerrojo del aparato dura lo que esta sentencia.
            let leido = self.usb.aparato().leer(self.entrada, &mut b, tramo);
            match leido {
                Ok(0) => {}
                Ok(n) => {
                    acumulado.extend_from_slice(b.get(..n).unwrap_or_default());
                    return Ok(());
                }
                Err(f) if f.causa == Causa::PlazoVencido => {}
                Err(f) => return Err(f),
            }
        }
    }

    pub fn suspender(&self) -> Vec<String> {
        match self.usb.aparato().suspender(false) {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![alloc::format!("no se pudo suspender el puerto USB: {}", f)],
        }
    }

    pub fn reanudar(&self) -> Result<(), Fallo> {
        self.usb.aparato().reanudar()
    }
}

/// La trama siguiente del PN533.
fn esperar(puntos: &Puntos, b: &mut Vec<u8>, limite: Instante) -> Result<Trama, Fallo> {
    loop {
        let (trama, usados) = pn53x::leer_trama(b);
        b.drain(..usados);
        match trama {
            Some(Ok(t)) => return Ok(t),
            Some(Err(())) => return Err(Fallo::protocolo("llegó una trama rota del PN533")),
            None => puntos.leer(b, limite)?,
        }
    }
}

/// Las tramas de PN53x directas sobre bulk.
pub struct Directo {
    puntos: Puntos,
    turno: Mutex<()>,
}

impl Directo {
    pub fn nuevo(puntos: Puntos) -> Directo {
        Directo { puntos, turno: Mutex::new(()) }
    }
}

impl Enlace53x for Directo {
    fn orden(&self, codigo: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let _turno = self.turno.tomar();
        self.puntos.escribir(&pn53x::trama(codigo, datos), false)?;
        let mut b = Vec::new();
        let limite = Instante::ahora() + Duracion::desde_ms(ACK_MS);
        // Antes del ACK puede llegar lo que quedó de una orden abandonada.
        while esperar(&self.puntos, &mut b, limite)? != Trama::Ack {}
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        match esperar(&self.puntos, &mut b, limite) {
            Ok(Trama::Datos(d)) => pn53x::respuesta(codigo, d),
            Ok(_) => Err(Fallo::protocolo("el PN533 no entendió la orden")),
            Err(f) => {
                // Un ACK abandona la orden en curso.
                let _ = self.puntos.escribir(&pn53x::ACK, false);
                Err(f)
            }
        }
    }
}

const CCID_ENCENDER: u8 = 0x62;
const CCID_PROPIA: u8 = 0x6b;
const CCID_R_PROPIA: u8 = 0x83;
const CCID_CABECERA: usize = 10;

/// El PN532 del ACR122U: cada orden va en un mensaje propio de CCID, envuelta
/// en la APDU `FF 00 00 00`. No tiene cómo abandonar una orden.
pub struct Acr122 {
    puntos: Puntos,
    turno: Mutex<()>,
}

impl Acr122 {
    pub fn nuevo(puntos: Puntos) -> Result<Acr122, Fallo> {
        // Se enciende el lector antes de la primera orden.
        puntos.escribir(&[CCID_ENCENDER, 0, 0, 0, 0, 0, 0, 3, 0, 0], false)?;
        let a = Acr122 { puntos, turno: Mutex::new(()) };
        a.mensaje(Instante::ahora() + Duracion::desde_ms(5_000))?;
        Ok(a)
    }

    fn mensaje(&self, limite: Instante) -> Result<Vec<u8>, Fallo> {
        let mut m = Vec::new();
        loop {
            if let Some(&[a, b, c, d]) = m.get(1..5) {
                let largo = u32::from_le_bytes([a, b, c, d]) as usize;
                if largo > 1024 {
                    return Err(Fallo::protocolo("el ACR122 anuncia un mensaje imposible"));
                }
                if m.len() >= CCID_CABECERA + largo {
                    m.truncate(CCID_CABECERA + largo);
                    return Ok(m);
                }
            }
            self.puntos.leer(&mut m, limite)?;
        }
    }
}

impl Enlace53x for Acr122 {
    fn orden(&self, codigo: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let largo = u8::try_from(datos.len() + 2).map_err(|_| Fallo::no_soportado("una orden de más de 255 bytes en el ACR122"))?;
        let _turno = self.turno.tomar();
        let mut m = alloc::vec![CCID_PROPIA];
        m.extend_from_slice(&(u32::from(largo) + 5).to_le_bytes());
        m.extend_from_slice(&[0, 0, 0, 0, 0, 0xff, 0x00, 0x00, 0x00, largo, 0xd4, codigo]);
        m.extend_from_slice(datos);
        self.puntos.escribir(&m, false)?;
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms.max(1_000)));
        let r = self.mensaje(limite)?;
        if r[0] != CCID_R_PROPIA || r[7] & 0x40 != 0 {
            return Err(Fallo::protocolo("el ACR122 rechazó la orden"));
        }
        let mut cuerpo = r.get(CCID_CABECERA..).unwrap_or_default().to_vec();
        // La respuesta del PN532 y dos palabras de estado; 63xx es un error.
        let n = cuerpo.len();
        if n < 2 || cuerpo[n - 2] == 0x63 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el ACR122 dice que la orden falló"));
        }
        cuerpo.truncate(n - 2);
        pn53x::respuesta(codigo, cuerpo)
    }
}

/// Un PN53x en USB como lector del controlador.
pub struct Pn533<E: Enlace53x + Energia53x> {
    chip: Pn53x<E>,
}

/// Lo que cada transporte hace con la energía y con el aparato que se va.
pub trait Energia53x {
    fn suspender(&self) -> Vec<String>;
    fn reanudar(&self) -> Result<(), Fallo>;
    fn retirar(&self);
    fn ausente(&self) -> bool;
}

/// Los dos que van por USB.
macro_rules! energia_usb {
    ($tipo:ty) => {
        impl Energia53x for $tipo {
            fn suspender(&self) -> Vec<String> {
                self.puntos.suspender()
            }

            fn reanudar(&self) -> Result<(), Fallo> {
                self.puntos.reanudar()
            }

            fn retirar(&self) {
                self.puntos.retirar();
            }

            fn ausente(&self) -> bool {
                self.puntos.ausente()
            }
        }
    };
}

energia_usb!(Directo);
energia_usb!(Acr122);

impl<E: Enlace53x + Energia53x> Pn533<E> {
    pub fn nuevo(chip: Pn53x<E>) -> Pn533<E> {
        Pn533 { chip }
    }
}

impl<E: Enlace53x + Energia53x> LectorNfc for Pn533<E> {
    fn info(&self) -> InfoNfc {
        self.chip.info()
    }
    fn buscar(&self, plazo_ms: u32) -> Result<Option<Etiqueta>, Fallo> {
        self.chip.buscar(plazo_ms)
    }
    fn intercambiar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        self.chip.intercambiar(datos, plazo_ms)
    }
    fn soltar(&self) -> Result<(), Fallo> {
        self.chip.soltar()
    }
    fn emular(&self, ndef: &[u8], plazo_ms: u32) -> Result<bool, Fallo> {
        self.chip.emular(ndef, plazo_ms)
    }
}

impl<E: Enlace53x + Energia53x> Lector for Pn533<E> {
    fn suspender(&self) -> Vec<String> {
        // Apaga el campo antes de dormir.
        let _ = self.chip.soltar();
        self.chip.enlace().suspender()
    }

    fn reanudar(&self) -> Result<(), Fallo> {
        self.chip.enlace().reanudar()?;
        self.chip.configurar()
    }

    fn retirar(&self) {
        self.chip.enlace().retirar();
    }

    fn ausente(&self) -> bool {
        self.chip.enlace().ausente()
    }
}
