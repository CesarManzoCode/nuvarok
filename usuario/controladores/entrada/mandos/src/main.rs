//! Mandos HID corrientes: los entiende su descriptor (biblioteca `hid`) y aquí
//! sus botones y ejes sin nombre se ponen en el sitio que ocupan, según la
//! tabla. Los que no están en ella los toma `ctl-entrada-hid-usb` tal cual.

#![no_std]
#![no_main]

extern crate alloc;

mod tabla;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::Instante;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Ajuste, Cambios, ControladorEntrada, Efecto, Entrada, InfoAparato, InfoEje, Reanudacion, Salida, Suceso,
    Vibracion, boton, clase, eje,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use hid::{ControladorHid, Datos, Validez};

use crate::tabla::{Asignacion, N, TABLA};

const CUANTAS: usize = TABLA.len() * 2;

/// Una regla por USB y otra por Bluetooth por cada entrada de la tabla.
const fn reglas_de_la_tabla() -> [Regla; CUANTAS] {
    let mut r = [Regla::VACIA; CUANTAS];
    let mut i = 0;
    while i < TABLA.len() {
        let (f, p) = (TABLA[i].0, TABLA[i].1);
        r[2 * i] = Regla::usb(f, p).interfaz_usb(3, 0, 0).dato(i as u64);
        let texto = identificador(f, p);
        r[2 * i + 1] = match core::str::from_utf8(&texto) {
            Ok(t) => Regla::otro("bluetooth", t).dato(i as u64),
            Err(_) => Regla::VACIA,
        };
        i += 1;
    }
    r
}

/// `hid:VVVV:PPPP`.
const fn identificador(fabricante: u16, producto: u16) -> [u8; 13] {
    let mut t = *b"hid:0000:0000";
    let cifras = b"0123456789abcdef";
    let mut i = 0;
    while i < 4 {
        t[4 + i] = cifras[(fabricante >> (12 - 4 * i) & 0xf) as usize];
        t[9 + i] = cifras[(producto >> (12 - 4 * i) & 0xf) as usize];
        i += 1;
    }
    t
}

const LISTA: [Regla; CUANTAS] = reglas_de_la_tabla();

controlador::modulo! {
    nombre: "ctl-entrada-mandos",
    familia: Entrada,
    reglas: &LISTA,
    firmware: &[],
    iniciar: iniciar,
}

/// A qué botón van los diecisiete sitios de la tabla (los cuatro últimos son la
/// cruz).
const SITIOS: [u16; 13] = [
    boton::SUR,
    boton::ESTE,
    boton::OESTE,
    boton::NORTE,
    boton::L1,
    boton::R1,
    boton::L2,
    boton::R2,
    boton::SELECCION,
    boton::INICIO,
    boton::GUIA,
    boton::L3,
    boton::R3,
];
const EJES: [u16; 6] = [eje::X, eje::Y, eje::RX, eje::RY, eje::GATILLO_IZQUIERDO, eje::GATILLO_DERECHO];

/// El lugar de un eje en el orden en que la tabla los cuenta.
fn orden_de_eje(e: u16) -> u16 {
    match e {
        eje::ACELERADOR => 20,
        eje::FRENO => 21,
        _ => e,
    }
}

struct Mando {
    dentro: Box<dyn ControladorEntrada>,
    asignacion: &'static Asignacion,
    /// Los códigos del aparato en el orden de la tabla.
    botones: Vec<u16>,
    ejes: Vec<u16>,
    /// Los cuatro lados de la cruz hecha de botones: arriba, abajo, izquierda,
    /// derecha.
    cruz: [bool; 4],
}

impl Mando {
    /// Del primer mando que haya dentro, sus botones y ejes ordenados.
    fn mirar(&mut self) {
        let aparatos = self.dentro.aparatos();
        let Some(a) = aparatos.iter().find(|a| a.clase & clase::MANDO != 0) else { return };
        self.botones = a.capacidades.botones.clone();
        self.botones.sort_unstable();
        self.ejes = a.capacidades.ejes.iter().map(|e| e.eje).filter(|&e| e != eje::CRUZ_X && e != eje::CRUZ_Y).collect();
        self.ejes.sort_unstable_by_key(|&e| orden_de_eje(e));
    }

    /// El código estándar del botón del aparato, o el mismo si no tiene sitio.
    fn boton(&self, codigo: u16) -> Option<usize> {
        let n = self.botones.iter().position(|&c| c == codigo)?;
        self.asignacion.2.iter().position(|&x| x != N && usize::from(x) == n)
    }

    fn eje(&self, codigo: u16) -> u16 {
        let puesto = self.ejes.iter().position(|&c| c == codigo);
        let sitio = puesto.and_then(|n| self.asignacion.3.iter().position(|&x| x != N && usize::from(x) == n));
        sitio.and_then(|s| EJES.get(s)).copied().unwrap_or(codigo)
    }

    fn traducir(&mut self, desde: usize, salida: &mut Salida) {
        let nuevos = salida.split_off(desde);
        for (id, suceso) in nuevos {
            let suceso = match suceso {
                Suceso::Boton { codigo, presionado } => match self.boton(codigo) {
                    Some(s @ 13..) => {
                        if let Some(lado) = self.cruz.get_mut(s - 13) {
                            *lado = presionado;
                        }
                        let [arriba, abajo, izquierda, derecha] = self.cruz.map(i32::from);
                        salida.push((id, Suceso::Eje { eje: eje::CRUZ_X, valor: derecha - izquierda }));
                        Suceso::Eje { eje: eje::CRUZ_Y, valor: abajo - arriba }
                    }
                    Some(s) => Suceso::Boton { codigo: SITIOS.get(s).copied().unwrap_or(codigo), presionado },
                    None => Suceso::Boton { codigo, presionado },
                },
                Suceso::Eje { eje, valor } => Suceso::Eje { eje: self.eje(eje), valor },
                otro => otro,
            };
            salida.push((id, suceso));
        }
    }
}

impl Comun for Mando {
    fn describir(&self) -> String {
        self.dentro.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.dentro.diario()
    }

    fn ausente(&self) -> bool {
        self.dentro.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.dentro.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.cruz = [false; 4];
        self.dentro.reanudar()
    }
}

impl ControladorEntrada for Mando {
    fn aparatos(&self) -> Vec<InfoAparato> {
        let mut aparatos = self.dentro.aparatos();
        for a in aparatos.iter_mut().filter(|a| a.clase & clase::MANDO != 0) {
            let mut botones = Vec::new();
            for &codigo in &a.capacidades.botones {
                match self.boton(codigo) {
                    Some(s) => botones.extend(SITIOS.get(s).copied()),
                    None => botones.push(codigo),
                }
            }
            a.capacidades.botones = botones;
            for e in &mut a.capacidades.ejes {
                *e = InfoEje { eje: self.eje(e.eje), ..*e };
            }
            if self.asignacion.2[13..].iter().any(|&x| x != N) {
                for e in [eje::CRUZ_X, eje::CRUZ_Y] {
                    a.capacidades.ejes.push(InfoEje { eje: e, minimo: -1, maximo: 1, ..InfoEje::default() });
                }
            }
        }
        aparatos
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let desde = salida.len();
        let cambios = self.dentro.atender(numero, paquete, salida);
        self.traducir(desde, salida);
        cambios
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        self.dentro.proximo_plazo()
    }

    fn vencer(&mut self, ahora: Instante, salida: &mut Salida) -> Cambios {
        let desde = salida.len();
        let cambios = self.dentro.vencer(ahora, salida);
        self.traducir(desde, salida);
        cambios
    }

    fn fijar_luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        self.dentro.fijar_luces(aparato, luces)
    }

    fn vibrar(&mut self, aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        self.dentro.vibrar(aparato, v)
    }

    fn cargar_efecto(&mut self, aparato: u16, e: &Efecto, ranura: Option<u16>) -> Result<u16, Fallo> {
        self.dentro.cargar_efecto(aparato, e, ranura)
    }

    fn reproducir_efecto(&mut self, aparato: u16, ranura: u16, veces: u8) -> Result<(), Fallo> {
        self.dentro.reproducir_efecto(aparato, ranura, veces)
    }

    fn borrar_efecto(&mut self, aparato: u16, ranura: u16) -> Result<(), Fallo> {
        self.dentro.borrar_efecto(aparato, ranura)
    }

    fn fijar_ganancia(&mut self, aparato: u16, ganancia: u16) -> Result<(), Fallo> {
        self.dentro.fijar_ganancia(aparato, ganancia)
    }

    fn ajustar(&mut self, aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        self.dentro.ajustar(aparato, ajuste)
    }

    fn permitir_despertar(&mut self, si: bool) -> Result<(), Fallo> {
        self.dentro.permitir_despertar(si)
    }
}

/// El controlador HID sobre el transporte por el que llegó.
fn hid_de(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let diario: Diario = diario;
    match aparato {
        controlador::AparatoModulo::Otro { bus, conexion } if bus == "bluetooth" => {
            let canal = conexion
                .downcast::<biblioteca::Canal>()
                .map_err(|_| Fallo::protocolo("el aparato Bluetooth no llegó con su canal"))?;
            let b = hid::bluetooth::Bluetooth::abrir(*canal, avisos)?;
            let (datos, descriptor): (Datos, Vec<u8>) = (b.datos(), b.descriptor_de_informes().into());
            ControladorHid::arrancar(b, &descriptor, datos, diario)
        }
        otro => hid::usb::arrancar(otro.usb()?, avisos, diario, Validez::Punta),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let cual = usize::try_from(contexto.dato).ok().and_then(|n| TABLA.get(n));
    let Some(asignacion) = cual else {
        return Err(Fallo::no_soportado("esta asignación de mando"));
    };
    let dentro = hid_de(contexto)?;
    let mut mando = Mando { dentro, asignacion, botones: Vec::new(), ejes: Vec::new(), cruz: [false; 4] };
    mando.mirar();
    Ok(Box::new(mando))
}
