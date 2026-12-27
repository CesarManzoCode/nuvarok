//! Las tabletas y pantallas de Wacom por USB que hablan sus propios informes:
//! Penpartner, PL, DTU, Graphire, Bamboo, Intuos 1 a 5 y Pro, Cintiq y los
//! digitalizadores de portátil. Las modernas describen todo en su descriptor HID
//! y las lleva `hid-usb`, igual que las de I²C.

#![no_std]
#![no_main]

extern crate alloc;

mod bamboo_pad;
mod formatos;
mod i2c;
mod inalambrico;
mod mando;
mod modelos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, tipo};
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, InfoEje, Salida, boton, clase,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Avisos, Contexto, Fallo, Regla};
use hid::{Descriptor, TipoInforme};
use tactil::usb::Tuberia;
use tactil::{Ficha, Linea, Medida, Montado, Tactil};

use formatos::{BOTONES_RATON, Estado, LAPIZ, RATON, TACTO};
use modelos::{Formato, Modelo};

const fn wacom(producto: u16, fila: u64) -> Regla {
    Regla::usb(0x056a, producto).dato(fila)
}

controlador::modulo! {
    nombre: "ctl-entrada-wacom",
    familia: Entrada,
    reglas: &[
        wacom(0x00, 0), wacom(0x10, 1), wacom(0x11, 2), wacom(0x12, 3), wacom(0x13, 4), wacom(0x14, 5),
        wacom(0x15, 6), wacom(0x16, 7), wacom(0x17, 8), wacom(0x18, 9), wacom(0x19, 10), wacom(0x60, 11),
        wacom(0x61, 12), wacom(0x62, 13), wacom(0x63, 14), wacom(0x64, 15), wacom(0x65, 16), wacom(0x69, 17),
        wacom(0x6a, 18), wacom(0x6b, 19), wacom(0x20, 20), wacom(0x21, 21), wacom(0x22, 22), wacom(0x23, 23),
        wacom(0x24, 24), wacom(0x30, 25), wacom(0x31, 26), wacom(0x32, 27), wacom(0x33, 28), wacom(0x34, 29),
        wacom(0x35, 30), wacom(0x37, 31), wacom(0x38, 32), wacom(0x39, 33), wacom(0xc4, 34), wacom(0xc0, 35),
        wacom(0xc2, 36), wacom(0x03, 37), wacom(0x41, 38), wacom(0x42, 39), wacom(0x43, 40), wacom(0x44, 41),
        wacom(0x45, 42), wacom(0xb0, 43), wacom(0xb1, 44), wacom(0xb2, 45), wacom(0xb3, 46), wacom(0xb4, 47),
        wacom(0xb5, 48), wacom(0xb7, 49), wacom(0xb8, 50), wacom(0xb9, 51), wacom(0xba, 52), wacom(0xbb, 53),
        wacom(0xbc, 54), wacom(0xbd, 55), wacom(0x26, 56), wacom(0x27, 57), wacom(0x28, 58), wacom(0x29, 59),
        wacom(0x2a, 60), wacom(0x314, 61), wacom(0x315, 62), wacom(0x317, 63), wacom(0xf4, 64),
        wacom(0xf8, 65), wacom(0xf6, 66), wacom(0x32a, 67), wacom(0x32b, 68), wacom(0x32c, 69),
        wacom(0x3f, 70), wacom(0xc5, 71), wacom(0xc6, 72), wacom(0x304, 73), wacom(0x333, 74),
        wacom(0x335, 75), wacom(0xc7, 76), wacom(0xce, 77), wacom(0xf0, 78), wacom(0xfb, 79),
        wacom(0x32f, 80), wacom(0x336, 81), wacom(0x57, 82), wacom(0xcc, 83), wacom(0xfa, 84),
        wacom(0x5b, 85), wacom(0x5e, 86), wacom(0x90, 87), wacom(0x93, 88), wacom(0x97, 89), wacom(0x9a, 90),
        wacom(0x9f, 91), wacom(0xe2, 92), wacom(0xe3, 93), wacom(0xe5, 94), wacom(0xe6, 95), wacom(0xec, 96),
        wacom(0xed, 97), wacom(0xef, 98), wacom(0x100, 99), wacom(0x101, 100), wacom(0x10d, 101),
        wacom(0x10e, 102), wacom(0x10f, 103), wacom(0x116, 104), wacom(0x12c, 105), wacom(0x4001, 106),
        wacom(0x4004, 107), wacom(0x5000, 108), wacom(0x5002, 109), wacom(0x47, 110), wacom(0xd0, 111),
        wacom(0xd1, 112), wacom(0xd2, 113), wacom(0xd3, 114), wacom(0xd4, 115), wacom(0xd5, 116),
        wacom(0xd6, 117), wacom(0xd7, 118), wacom(0xd8, 119), wacom(0xda, 120), wacom(0xdb, 121),
        wacom(0xdd, 122), wacom(0xde, 123), wacom(0xdf, 124), wacom(0x300, 125), wacom(0x301, 126),
        wacom(0x302, 127), wacom(0x303, 128), wacom(0x30e, 129), wacom(0x6004, 130), wacom(0x307, 131),
        wacom(0x309, 132), wacom(0x30a, 133), wacom(0x30c, 134), wacom(0x325, 135), wacom(0x323, 136),
        wacom(0x33b, 137), wacom(0x33c, 138), wacom(0x33d, 139), wacom(0x33e, 140), wacom(0x343, 141),
        wacom(0x37a, 142), wacom(0x37b, 143),
        // El receptor inalámbrico (su primera interfaz), el mando ExpressKey, el
        // Bamboo Pad y los digitalizadores de I²C sin HID.
        Regla::usb(0x056a, 0x84).numero_interfaz(0).dato(RECEPTOR),
        wacom(0x331, MANDO), wacom(0x318, BAMBOO_PAD), wacom(0x319, BAMBOO_PAD),
        Regla::acpi("WAC_I2C_EMR").dato(I2C),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// Los `dato` de los que no salen de `MODELOS`.
const RECEPTOR: u64 = 1000;
const MANDO: u64 = 1001;
const BAMBOO_PAD: u64 = 1002;
const I2C: u64 = 1003;

const PLAZO_MS: u32 = 500;
const PEDIR_DESCRIPTOR: u8 = 0x06;
const PONER_INFORME: u8 = 0x09;
/// Las teclas de la tableta, por orden.
const TECLAS: [u16; 21] = {
    let mut t = [0u16; 21];
    let mut i = 0;
    while i < t.len() {
        t[i] = boton::GENERICO + i as u16;
        i += 1;
    }
    t
};

/// Una interfaz que manda informes de la tableta.
struct Canal {
    interfaz: u8,
    estado: Estado,
    /// El informe de modo: (número, valor, largo).
    modo: Option<(u8, u8, usize)>,
}

struct Wacom {
    aparato: Box<dyn AparatoUsb>,
    modelo: &'static Modelo,
    entrada: Tuberia,
    canal: Canal,
    nuevo: bool,
}

/// Pone un informe de característica.
fn poner(aparato: &dyn AparatoUsb, interfaz: u8, id: u8, datos: &[u8]) -> Result<(), Fallo> {
    let p = Pedido {
        tipo: tipo::CLASE | tipo::INTERFAZ,
        pedido: PONER_INFORME,
        valor: 0x0300 | u16::from(id),
        indice: u16::from(interfaz),
    };
    aparato.control_salida(p, datos, PLAZO_MS)
}

/// El descriptor HID de una interfaz.
fn descriptor_de(aparato: &dyn AparatoUsb, interfaz: u8) -> Result<Descriptor, Fallo> {
    let mut bytes = alloc::vec![0u8; 4096];
    let p = Pedido {
        tipo: tipo::ESTANDAR | tipo::INTERFAZ,
        pedido: PEDIR_DESCRIPTOR,
        valor: 0x2200,
        indice: u16::from(interfaz),
    };
    let leidos = aparato.control_entrada(p, &mut bytes, PLAZO_MS).map_err(|f| f.en("el descriptor de la Wacom"))?;
    bytes.truncate(leidos);
    Descriptor::analizar(&bytes)
}

fn poner_modo(aparato: &dyn AparatoUsb, canal: &Canal) -> Result<(), Fallo> {
    let Some((id, valor, largo)) = canal.modo else { return Ok(()) };
    let mut datos = alloc::vec![0u8; largo.clamp(2, 64)];
    datos[0] = id;
    datos[1] = valor;
    poner(aparato, canal.interfaz, id, &datos)
}

/// Lo que esa interfaz da de una tableta de ese modelo, según su descriptor.
fn canal(modelo: &Modelo, interfaz: u8, descriptor: &Descriptor) -> Canal {
    let mayor = descriptor.mayor(TipoInforme::Entrada);
    // La interfaz de los dedos es la de los informes largos.
    let solo_tacto = matches!(modelo.formato, Formato::Toque24 | Formato::Toque27);
    let tacto = solo_tacto || (modelo.dedos > 0 && mayor >= 14);
    let bamboo = modelo.formato == Formato::Bamboo;
    let escala = (
        extension(descriptor, 0x0001_0030).unwrap_or(if bamboo { 4095 } else { modelo.x_max }),
        extension(descriptor, 0x0001_0031).unwrap_or(if bamboo { 4095 } else { modelo.y_max }),
    );
    let pedido = match modelo.formato {
        Formato::Toque24 => Some((18u8, 2u8)),
        Formato::Toque27 => Some((131, 2)),
        Formato::Tpc => (tacto && modelo.marca(modelos::MODO_TPC)).then_some((3, 4)),
        _ => (!tacto).then_some((2, 2)),
    };
    let modo = pedido.and_then(|(id, v)| {
        let largo = descriptor.largo(TipoInforme::Caracteristica, id)?;
        Some((id, v, largo + 1))
    });
    Canal { interfaz, estado: Estado::nuevo(!tacto, tacto, escala), modo }
}

fn ficha_lapiz(aparato: &dyn AparatoUsb, m: &Modelo) -> InfoAparato {
    let (izquierda, arriba, derecha, abajo) = m.margen;
    let teclas = usize::from(m.teclas).saturating_add(m.pad.teclas_aparte()).min(TECLAS.len());
    let ficha = Ficha {
        id: LAPIZ,
        clase: if m.marca(modelos::EN_PANTALLA) { clase::LAPIZ } else { clase::TABLETA | clase::LAPIZ },
        nombre: m.nombre,
        fabricante: aparato.fabricante(),
        producto: aparato.producto(),
        version: aparato.version(),
        medida: Medida {
            x_max: (m.x_max - izquierda - derecha).max(1),
            y_max: (m.y_max - arriba - abajo).max(1),
            x_res: m.resolucion,
            y_res: m.resolucion,
        },
        presion: true,
        botones: &TECLAS[..teclas],
        ..Ficha::default()
    };
    let mut a = tactil::aparato(&ficha, Conexion::Usb, &aparato.ruta());
    a.capacidades.inclinacion = m.formato == Formato::Intuos && !m.marca(modelos::SIN_INCLINACION);
    // El aro da su posición; las tiras, la del dedo.
    let (ejes, maximo) = m.pad.ejes();
    for &e in ejes {
        a.capacidades.ejes.push(InfoEje { eje: e, minimo: 0, maximo, zona_muerta: 0, resolucion: 0 });
    }
    a
}

fn ficha_tacto(aparato: &dyn AparatoUsb, m: &Modelo, (x_max, y_max): (i32, i32)) -> InfoAparato {
    let pantalla = m.marca(modelos::EN_PANTALLA);
    let ficha = Ficha {
        id: TACTO,
        clase: if pantalla { clase::PANTALLA } else { clase::PANEL },
        nombre: m.nombre,
        fabricante: aparato.fabricante(),
        producto: aparato.producto(),
        version: aparato.version(),
        medida: Medida { x_max, y_max, x_res: 0, y_res: 0 },
        contactos: m.dedos.max(1),
        tamano: !m.marca(modelos::SIN_TAMANO),
        botones: if pantalla { &[] } else { &[boton::IZQUIERDO, boton::DERECHO, boton::ATRAS, boton::ADELANTE] },
        ..Ficha::default()
    };
    tactil::aparato(&ficha, Conexion::Usb, &aparato.ruta())
}

/// Los aparatos de entrada que da esa interfaz.
fn fichas(aparato: &dyn AparatoUsb, m: &Modelo, estado: &Estado, lista: &mut Vec<InfoAparato>) {
    if estado.hay_lapiz {
        lista.push(ficha_lapiz(aparato, m));
    }
    if estado.hay_tacto {
        lista.push(ficha_tacto(aparato, m, estado.tacto));
    }
    if estado.hay_raton {
        let ficha = Ficha {
            id: RATON,
            clase: clase::RATON,
            nombre: "ratón de tableta Wacom",
            fabricante: aparato.fabricante(),
            producto: aparato.producto(),
            medida: Medida { x_max: m.x_max, y_max: m.y_max, x_res: m.resolucion, y_res: m.resolucion },
            botones: &BOTONES_RATON,
            ..Ficha::default()
        };
        lista.push(tactil::aparato(&ficha, Conexion::Usb, &aparato.ruta()));
    }
}

/// Qué aparatos se han visto: cambia cuando aparece uno.
fn vistos(e: &Estado) -> (bool, bool, bool) {
    (e.hay_lapiz, e.hay_tacto, e.hay_raton)
}

impl Linea for Wacom {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.entrada.vincular(self.aparato.as_ref(), avisos)
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.entrada.pedir(self.aparato.as_ref())
    }
}

impl Tactil for Wacom {
    fn linea(&self) -> &dyn Linea {
        self
    }

    fn conexion(&self) -> Conexion {
        Conexion::Usb
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let mut a = Vec::new();
        fichas(self.aparato.as_ref(), self.modelo, &self.canal.estado, &mut a);
        a
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.canal.estado.olvidar();
        if let Err(f) = poner_modo(self.aparato.as_ref(), &self.canal) {
            diario.avisar(format!("la tableta no aceptó su modo de datos: {}", f));
        }
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.aparato.ausente() {
            return Err(Fallo::ausente("USB"));
        }
        if let Some(b) = self.entrada.recoger(self.aparato.as_ref())? {
            let antes = vistos(&self.canal.estado);
            self.canal.estado.informe(self.modelo, &b, salida);
            self.nuevo |= antes != vistos(&self.canal.estado);
        }
        Ok(())
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.nuevo)
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.entrada.soltar(self.aparato.as_ref())?;
        self.aparato.suspender(false)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.aparato.reanudar()?;
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        format!(
            "Wacom {} ({:04x}:{:04x}), interfaz {}, entrada {:#04x}",
            self.modelo.nombre,
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.canal.interfaz,
            self.entrada.punto
        )
    }
}

/// El máximo lógico de la X en el descriptor: la escala del toque.
fn extension(d: &Descriptor, uso: u32) -> Option<i32> {
    d.campos.iter().find(|c| c.tipo == TipoInforme::Entrada && c.elemento(uso).is_some() && c.maximo > 0).map(|c| c.maximo)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    if dato == I2C {
        return i2c::iniciar(aparato.i2c()?, avisos, diario);
    }
    let mut aparato = match aparato {
        AparatoModulo::Usb(u) => u,
        otro => otro.usb()?,
    };
    match dato {
        RECEPTOR => return inalambrico::iniciar(aparato, avisos, diario),
        MANDO => return mando::iniciar(aparato, avisos, diario),
        BAMBOO_PAD => return bamboo_pad::iniciar(aparato, avisos, diario),
        _ => {}
    }
    let modelo = usize::try_from(dato).ok().and_then(|i| modelos::MODELOS.get(i));
    let Some(modelo) = modelo else { return Err(Fallo::no_soportado("una Wacom fuera de la tabla")) };
    let (interfaz, punto) = entrada_hid(aparato.as_mut())?;
    let descriptor = descriptor_de(aparato.as_ref(), interfaz)?;
    let mayor = descriptor.mayor(TipoInforme::Entrada);
    let wacom = Wacom {
        entrada: Tuberia::nueva(punto, mayor.saturating_add(1).clamp(64, 512)),
        canal: canal(modelo, interfaz, &descriptor),
        aparato,
        modelo,
        nuevo: false,
    };
    Montado::arrancar(wacom, avisos, diario)
}

/// Toma la interfaz HID que eligió la regla y da su número y su entrada.
fn entrada_hid(aparato: &mut dyn AparatoUsb) -> Result<(u8, u8), Fallo> {
    let interfaces = aparato.interfaces();
    let Some(i) = interfaces.first().filter(|i| i.clase == 3) else {
        return Err(Fallo::no_soportado("la interfaz de la Wacom no es HID"));
    };
    let Some(punto) = i.punto(TipoPunto::Interrupcion, true).map(|p| p.direccion) else {
        return Err(Fallo::protocolo(String::from("la interfaz de la Wacom no tiene entrada de interrupción")));
    };
    let interfaz = i.numero;
    aparato.tomar_interfaz(interfaz)?;
    Ok((interfaz, punto))
}
