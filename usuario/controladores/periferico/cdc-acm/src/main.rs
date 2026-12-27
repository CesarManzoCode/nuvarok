//! Puertos serie USB de la clase estándar CDC-ACM: módems, placas de desarrollo
//! y microcontroladores con USB propio, teléfonos y adaptadores que no traen
//! protocolo de fabricante.
//!
//! Una interfaz de control (con los avisos de estado) y una de datos, unidas por
//! el descriptor de unión; o, en aparatos mal descritos, una sola con los tres
//! puntos. La velocidad solo significa algo si detrás hay una UART de verdad.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-cdc-acm.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use comun_periferico::serie::{self, Chip, Puntos, Recibido};
use comun_periferico::usb::{self, Usb};
use controlador::buses::usb::{Interfaz, TipoPunto};
use controlador::familias::periferico::{
    ControladorPeriferico, Flujo, InfoSerie, LineasSerie, ModoSerial, Paradas, Paridad, Periferico,
};
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-periferico-cdc-acm",
    familia: Periferico,
    // Con preferencia baja: el que conozca el aparato gana.
    reglas: &[Regla::usb_subclase(0x02, 0x02).preferencia(-50)],
    firmware: &[],
    iniciar: iniciar,
}

// Descriptores de clase de la interfaz de control.
const DE_CLASE: u8 = 0x24;
const ADMINISTRACION_DE_LLAMADAS: u8 = 0x01;
const CAPACIDADES_ACM: u8 = 0x02;
const UNION: u8 = 0x06;

// Capacidades.
const ADMITE_FORMATO: u8 = 0x02;
const ADMITE_CORTE: u8 = 0x04;

// Pedidos de clase.
const SET_LINE_CODING: u8 = 0x20;
const SET_CONTROL_LINE_STATE: u8 = 0x22;
const SEND_BREAK: u8 = 0x23;

/// El aviso de estado de la línea.
const SERIAL_STATE: u8 = 0x20;
const DCD: u16 = 1 << 0;
const DSR: u16 = 1 << 1;
const CORTE_RECIBIDO: u16 = 1 << 2;
const RI: u16 = 1 << 3;
const ERROR_TRAMA: u16 = 1 << 4;
const ERROR_PARIDAD: u16 = 1 << 5;
const DESBORDE: u16 = 1 << 6;
/// El encabezado del aviso y los dos bytes de estado.
const LARGO_AVISO: usize = 10;

struct Acm {
    control: u16,
    capacidades: u8,
}

impl Acm {
    fn clase(&self, usb: &Usb, pedido: u8, valor: u16, datos: &[u8]) -> Result<(), Fallo> {
        usb.control_salida(0x21, pedido, valor, self.control, datos)
    }
}

impl Chip for Acm {
    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from("CDC-ACM"),
            baudios_minimos: 1,
            baudios_maximos: u32::MAX,
            rs485: false,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        if !matches!(modo.bits, 5..=8) || modo.baudios == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} baudios y {} bits", modo.baudios, modo.bits)));
        }
        if modo.flujo != Flujo::Ninguno {
            return Err(Fallo::no_soportado("control de flujo en CDC-ACM, que no lo define"));
        }
        // Sin la capacidad, el aparato no tiene una línea que configurar.
        if self.capacidades & ADMITE_FORMATO != 0 {
            let mut c = [0u8; 7];
            c[..4].copy_from_slice(&modo.baudios.to_le_bytes());
            c[4] = match modo.paradas {
                Paradas::Una => 0,
                Paradas::UnaYMedia => 1,
                Paradas::Dos => 2,
            };
            c[5] = match modo.paridad {
                Paridad::Ninguna => 0,
                Paridad::Impar => 1,
                Paridad::Par => 2,
                Paridad::Marca => 3,
                Paridad::Espacio => 4,
            };
            c[6] = modo.bits;
            self.clase(usb, SET_LINE_CODING, 0, &c).map_err(|f| f.en("poner el formato de la línea"))?;
        }
        Ok(*modo)
    }

    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo> {
        if self.capacidades & ADMITE_FORMATO == 0 {
            return Ok(());
        }
        self.clase(usb, SET_CONTROL_LINE_STATE, u16::from(dtr) | u16::from(rts) << 1, &[])
    }

    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo> {
        if self.capacidades & ADMITE_CORTE == 0 {
            return Err(Fallo::no_soportado("mandar un corte: el aparato no lo declara"));
        }
        // 0xFFFF: hasta que se quite.
        self.clase(usb, SEND_BREAK, if activo { 0xffff } else { 0 }, &[])
    }

    fn lineas(&self, _usb: &Usb, recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        // La clase no avisa CTS, y las demás empiezan apagadas.
        Ok(recibido.lineas.unwrap_or_default())
    }

    fn estado(&self, paquete: &[u8], recibido: &mut Recibido) {
        let &[_, aviso, _, _, _, _, largo_bajo, largo_alto, bajo, alto, ..] = paquete else { return };
        if aviso != SERIAL_STATE || u16::from_le_bytes([largo_bajo, largo_alto]) != 2 {
            return;
        }
        let s = u16::from_le_bytes([bajo, alto]);
        recibido.lineas = Some(LineasSerie { cts: false, dsr: s & DSR != 0, ri: s & RI != 0, cd: s & DCD != 0 });
        let e = &mut recibido.errores;
        e.cortes = e.cortes.saturating_add(u64::from(s & CORTE_RECIBIDO != 0));
        e.trama = e.trama.saturating_add(u64::from(s & ERROR_TRAMA != 0));
        e.paridad = e.paridad.saturating_add(u64::from(s & ERROR_PARIDAD != 0));
        e.desborde = e.desborde.saturating_add(u64::from(s & DESBORDE != 0));
    }

    fn cierra_con_vacio(&self) -> bool {
        true
    }
}

/// El número de la interfaz de datos según los descriptores de la de control.
fn interfaz_de_datos(control: &Interfaz) -> (Option<u8>, u8) {
    let (mut union, mut llamadas, mut capacidades) = (None, None, 0);
    for d in control.descriptores().filter(|d| d.get(1) == Some(&DE_CLASE)) {
        match d.get(2) {
            Some(&UNION) => union = d.get(4).copied(),
            Some(&ADMINISTRACION_DE_LLAMADAS) => llamadas = d.get(4).copied(),
            Some(&CAPACIDADES_ACM) => capacidades = d.get(3).copied().unwrap_or(0),
            _ => {}
        }
    }
    (union.or(llamadas), capacidades)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut aparato = aparato.usb()?;
    let control = usb::primera(&*aparato)?;
    let (datos, capacidades) = interfaz_de_datos(&control);
    // Una sola interfaz con los tres puntos, o la de datos aparte.
    let juntas = control.punto(TipoPunto::Bulk, true).is_some() && control.punto(TipoPunto::Bulk, false).is_some();
    let datos = if juntas {
        control.clone()
    } else {
        let numero = datos.ok_or_else(|| {
            Fallo::protocolo("el puerto CDC-ACM no dice cuál es su interfaz de datos (ni unión ni administración de llamadas)")
        })?;
        let buscar = |lista: Vec<Interfaz>| {
            lista.into_iter().find(|i| i.numero == numero && i.punto(TipoPunto::Bulk, true).is_some())
        };
        if buscar(aparato.interfaces()).is_none() {
            aparato.tomar_interfaz(numero).map_err(|f| f.en("tomar la interfaz de datos"))?;
        }
        let i = buscar(aparato.interfaces())
            .ok_or_else(|| Fallo::protocolo(format!("la interfaz {} no tiene puntos de datos", numero)))?;
        // Algunos dan los puntos solo en otra alternativa.
        if i.alternativa != 0 {
            aparato.alternar(i.numero, i.alternativa)?;
        }
        i
    };
    let (entrada, salida) = usb::bulk(&datos)?;
    let interrupcion = control.punto(TipoPunto::Interrupcion, true).copied();
    if capacidades & ADMITE_FORMATO == 0 {
        diario.anotar(String::from("el aparato no admite formato ni líneas de control: la velocidad no se usa"));
    }
    let chip = Acm { control: u16::from(control.numero), capacidades };
    let puntos = Puntos {
        entrada: entrada.direccion,
        largo_entrada: usb::largo_de_lectura(&entrada, 4096),
        salida: salida.direccion,
        // El menor múltiplo del paquete en el que cabe el aviso entero.
        estado: interrupcion.map(|p| {
            let paquete = usize::from(p.paquete_maximo).max(8);
            (p.direccion, paquete * LARGO_AVISO.div_ceil(paquete))
        }),
    };
    let usb = Arc::new(Usb::nuevo(aparato));
    let puertos: Vec<(String, Box<dyn Chip>, Puntos)> = alloc::vec![(String::from("0"), Box::new(chip), puntos)];
    serie::armar(usb, avisos, diario, String::from("CDC-ACM"), puertos)
}
