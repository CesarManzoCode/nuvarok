//! Volantes con fuerza propia: los de Logitech (hasta el G29, G920 y G923), las
//! bases de Fanatec y los de Thrustmaster (T150, TMX, T300RS y afines). Los volantes
//! con fuerza PID no necesitan módulo propio: los toma `ctl-entrada-hid-usb`.
//! Formatos en la hoja I-121.

#![no_std]
#![no_main]

extern crate alloc;

mod condiciones;
mod hidpp;
mod mezcla;
mod volante;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::Comun;
use controlador::familias::entrada::{ControladorEntrada, Entrada, InfoAparato, Reanudacion, Salida};
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use hid::{Descriptor, Dispositivo};

use crate::volante::{Marca, Volante};

const MAYOR: usize = 64;

/// El Thrustmaster recién enchufado, antes de pasar a su modo completo.
const THRUSTMASTER_SIN_MODO: u16 = 0xb65d;
/// El G923 de PlayStation antes de pasar a su modo propio.
const G923_PLAYSTATION: u16 = 0xc267;

controlador::modulo! {
    nombre: "ctl-entrada-volantes",
    familia: Entrada,
    reglas: &[
        // Logitech: modo de compatibilidad, MOMO, DFP, G25, DFGT, G27, G29,
        // MOMO 2.
        Regla::usb(0x046d, 0xc294).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc295).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc298).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc299).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc29a).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc29b).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc24f).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xca03).interfaz_usb(3, 0, 0),
        // G920 y G923: el de Xbox, el de PlayStation y ya en su modo propio.
        Regla::usb(0x046d, 0xc262).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc26e).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, 0xc266).interfaz_usb(3, 0, 0),
        Regla::usb(0x046d, G923_PLAYSTATION).interfaz_usb(3, 0, 0),
        // Fanatec.
        Regla::usb(0x0eb7, 0x0001).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0004).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0005).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0006).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0007).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0011).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0020).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0197).interfaz_usb(3, 0, 0),
        Regla::usb(0x0eb7, 0x0e03).interfaz_usb(3, 0, 0),
        // Thrustmaster: sin modo, T300RS, T248, TX y TS-XW.
        Regla::usb(0x044f, THRUSTMASTER_SIN_MODO).interfaz_usb(3, 0, 0),
        Regla::usb(0x044f, 0xb66e).interfaz_usb(3, 0, 0),
        Regla::usb(0x044f, 0xb696).interfaz_usb(3, 0, 0),
        Regla::usb(0x044f, 0xb669).interfaz_usb(3, 0, 0),
        Regla::usb(0x044f, 0xb692).interfaz_usb(3, 0, 0),
        // T300RS en modo avanzado, T150 y TMX.
        Regla::usb(0x044f, 0xb66f).interfaz_usb(3, 0, 0),
        Regla::usb(0x044f, 0xb677).interfaz_usb(3, 0, 0),
        Regla::usb(0x044f, 0xb67f).interfaz_usb(3, 0, 0),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let (fabricante, producto) = (aparato.fabricante(), aparato.producto());
    if fabricante == 0x044f && producto == THRUSTMASTER_SIN_MODO {
        return cambiar_de_modo(aparato, diario);
    }
    if fabricante == 0x046d && producto == G923_PLAYSTATION {
        return pedir_modo_propio(aparato, diario);
    }
    let usb = hid::usb::Usb::abrir(aparato, avisos)?;
    let marca = Marca::de(fabricante, producto);
    let datos = usb.datos();
    // El T300RS en modo PS3 declara mal sus pedales: su informe se lee aquí.
    let descriptor = if fabricante == 0x044f && matches!(producto, 0xb66e | 0xb66f) {
        None
    } else {
        Some(Descriptor::analizar(&usb.descriptor_de_informes()?)?)
    };
    diario.anotar(alloc::format!("volante {:04x}:{:04x}, versión {:04x}", fabricante, producto, datos.version));
    Dispositivo::arrancar(Box::new(usb), Volante::nuevo(marca, datos, descriptor), MAYOR, diario)
}

/// Pide el modelo y manda el cambio de modo; el volante se desconecta y vuelve
/// con otro producto.
fn cambiar_de_modo(aparato: Box<dyn AparatoUsb>, mut diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    const PEDIR_MODELO: u8 = 73;
    const CAMBIAR: u8 = 83;
    let pedir = Pedido { tipo: tipo::FABRICANTE | tipo::INTERFAZ, pedido: PEDIR_MODELO, valor: 0, indice: 0 };
    let mut r = [0u8; 16];
    let n = aparato.control_entrada(pedir, &mut r, 1000).map_err(|e| e.en("preguntar el modelo del volante"))?;
    if n < 8 || !matches!(r[0], 0x47 | 0x49) {
        return Err(Fallo::protocolo("el volante no dijo su modelo"));
    }
    let modo = match r[7] {
        0x00 => 0x0002,
        0x02 => 0x0005,
        0x03 => 0x0006,
        _ => return Err(Fallo::no_soportado("este modelo de volante Thrustmaster")),
    };
    let cambiar = Pedido { tipo: tipo::FABRICANTE | tipo::INTERFAZ, pedido: CAMBIAR, valor: modo, indice: 0 };
    // Se reinicia antes de contestar: el fallo del pedido no dice nada.
    let respuesta = aparato.control_salida(cambiar, &[], 1000);
    diario.anotar(alloc::format!("volante modelo {:#04x}: pedido el modo {:#06x} ({:?})", r[7], modo, respuesta.err()));
    Ok(Box::new(Cambiando { aparato, diario }))
}

/// El G923 en modo PlayStation: con el informe de salida 0x30 se desconecta y
/// vuelve como 0xc266.
fn pedir_modo_propio(aparato: Box<dyn AparatoUsb>, mut diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    // SET_REPORT de HID: informe de salida (2) número 0x30.
    let interfaz = aparato.interfaces().first().map_or(0, |i| u16::from(i.numero));
    let poner = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: 0x09, valor: 0x0230, indice: interfaz };
    aparato
        .control_salida(poner, &[0x30, 0xf8, 0x09, 0x07, 0x01, 0x01, 0, 0], 1000)
        .map_err(|e| e.en("pedir al G923 su modo propio"))?;
    diario.anotar(String::from("G923 en modo PlayStation: pedido su modo propio"));
    Ok(Box::new(Cambiando { aparato, diario }))
}

/// Mientras el volante se va: no tiene nada que dar.
struct Cambiando {
    aparato: Box<dyn AparatoUsb>,
    diario: Diario,
}

impl Comun for Cambiando {
    fn describir(&self) -> String {
        String::from("volante Thrustmaster cambiando a su modo completo")
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Err(Fallo::protocolo("el volante se suspendió a medio cambiar de modo"))
    }
}

impl ControladorEntrada for Cambiando {
    fn aparatos(&self) -> Vec<InfoAparato> {
        Vec::new()
    }

    fn atender(
        &mut self,
        _numero: u32,
        _paquete: &biblioteca::interfaz::Paquete,
        _salida: &mut Salida,
    ) -> controlador::familias::entrada::Cambios {
        Default::default()
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        None
    }

    fn vencer(&mut self, _ahora: Instante, _salida: &mut Salida) -> controlador::familias::entrada::Cambios {
        Default::default()
    }
}
