//! Mandos de Xbox por USB: 360 con cable (XInput), su receptor inalámbrico,
//! One, Series y Elite (GIP) y el adaptador inalámbrico de estos. Formatos en la hoja I-121. Por Bluetooth, One y
//! Series son HID corriente y los toma el genérico.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod mt76;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::buses::usb::{Pedido, tipo};
use controlador::familias::entrada::{
    Cambios, Capacidades, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, Vibracion, boton, clase, eje, luz,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use hid::dispositivo::{BOTONES_DE_MANDO, aparato, byte, ejes_de_mando, le16};
use hid::{Datos, Dispositivo, Previo, Protocolo, TipoInforme, Transporte};

const CABLE_360: u64 = 1;
const RECEPTOR_360: u64 = 2;
const GIP: u64 = 3;
const ADAPTADOR: u64 = 4;

controlador::modulo! {
    nombre: "ctl-entrada-xbox",
    familia: Entrada,
    reglas: &[
        Regla::usb_interfaz(0xff, 0x5d, 0x01).dato(CABLE_360),
        Regla::usb_interfaz(0xff, 0x5d, 0x81).dato(RECEPTOR_360),
        Regla::usb_interfaz(0xff, 0x47, 0xd0).numero_interfaz(0).dato(GIP),
        Regla::usb(0x045e, 0x02e6).dato(ADAPTADOR),
        Regla::usb(0x045e, 0x02fe).dato(ADAPTADOR),
        // Los que vienen dentro de algunos equipos (ASUS, Lenovo, Surface Book 2).
        Regla::usb(0x045e, 0x02f9).dato(ADAPTADOR),
        Regla::usb(0x045e, 0x091e).dato(ADAPTADOR),
    ],
    firmware: &["xow_dongle.bin"],
    iniciar: iniciar,
}

const MAYOR: usize = 64;
/// Zona muerta de la palanca izquierda según XInput.
const ZONA_MUERTA: i32 = 7849;

// GIP: órdenes y la opción «pide acuse».
const GIP_ACUSE: u8 = 0x01;
const GIP_ANUNCIO: u8 = 0x02;
const GIP_ESTADO: u8 = 0x03;
const GIP_ENCENDER: u8 = 0x05;
const GIP_AUTENTICAR: u8 = 0x06;
const GIP_TECLA_GUIA: u8 = 0x07;
const GIP_VIBRAR: u8 = 0x09;
const GIP_LUZ: u8 = 0x0a;
const GIP_EXTRA: u8 = 0x0c;
const GIP_ENTRADA: u8 = 0x20;
const GIP_INTERNA: u8 = 0x20;
const GIP_CON_ACUSE: u8 = 0x10;

/// Los botones de 360 en sus dos bytes juntos (el primero en la parte baja).
const BOTONES_360: [(u32, u16); 11] = [
    (0x0010, boton::INICIO),
    (0x0020, boton::SELECCION),
    (0x0040, boton::L3),
    (0x0080, boton::R3),
    (0x0100, boton::L1),
    (0x0200, boton::R1),
    (0x0400, boton::GUIA),
    (0x1000, boton::SUR),
    (0x2000, boton::ESTE),
    (0x4000, boton::OESTE),
    (0x8000, boton::NORTE),
];

/// Los de GIP, igual.
const BOTONES_GIP: [(u32, u16); 10] = [
    (0x0004, boton::INICIO),
    (0x0008, boton::SELECCION),
    (0x0010, boton::SUR),
    (0x0020, boton::ESTE),
    (0x0040, boton::OESTE),
    (0x0080, boton::NORTE),
    (0x1000, boton::L1),
    (0x2000, boton::R1),
    (0x4000, boton::L3),
    (0x8000, boton::R3),
];

const COMPARTIR: u16 = boton::GENERICO;
/// Paletas: derecha arriba, izquierda arriba, derecha abajo, izquierda abajo.
const PALETAS: [u16; 4] = [boton::GENERICO + 1, boton::GENERICO + 2, boton::GENERICO + 3, boton::GENERICO + 4];

struct Xbox {
    variante: u64,
    datos: Datos,
    previo: Previo,
    /// En el receptor, si hay un mando enlazado.
    presente: bool,
    secuencia: u8,
    /// El mando GIP dijo que tiene batería.
    bateria: bool,
}

impl Xbox {
    fn mandar(t: &mut dyn Transporte, bytes: &[u8]) -> Result<(), Fallo> {
        t.poner(TipoInforme::Salida, 0, bytes)
    }

    /// Un paquete GIP: orden, opciones, número y carga.
    fn gip(&mut self, t: &mut dyn Transporte, orden: u8, opciones: u8, carga: &[u8]) -> Result<(), Fallo> {
        self.secuencia = self.secuencia.wrapping_add(1).max(1);
        let mut p = alloc::vec![orden, opciones, self.secuencia, carga.len() as u8];
        p.extend_from_slice(carga);
        Xbox::mandar(t, &p)
    }

    /// Lo que un mando GIP espera antes de mandar entradas.
    fn encender(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo> {
        let (f, p) = (self.datos.fabricante, self.datos.producto);
        if matches!((f, p), (0x0e6f, 0x0165) | (0x0f0d, 0x0067)) {
            self.gip(t, GIP_ACUSE, GIP_INTERNA, &[0x00, 0x04, 0x20, 0x3a, 0x00, 0x00, 0x00, 0x80, 0x00])?;
        }
        self.gip(t, GIP_ENCENDER, GIP_INTERNA, &[0x00]).map_err(|e| e.en("encender el mando"))?;
        // Estos dos van con bytes fijos: el largo no describe su carga.
        if f == 0x045e && matches!(p, 0x02ea | 0x0b00) {
            Xbox::mandar(t, &[GIP_ENCENDER, GIP_INTERNA, 0x00, 0x0f, 0x06])?;
        }
        if (f, p) == (0x045e, 0x0b00) {
            Xbox::mandar(t, &[0x4d, 0x10, 0x01, 0x02, 0x07, 0x00])?;
        }
        // La luz y el fin de la autenticación: sin ellos algunos callan.
        for (orden, carga) in [(GIP_LUZ, &[0x00, 0x01, 0x14][..]), (GIP_AUTENTICAR, &[0x01, 0x00][..])] {
            if let Err(e) = self.gip(t, orden, GIP_INTERNA, carga) {
                diario.avisar(format!("orden GIP {:#04x}: {}", orden, e));
            }
        }
        if f == 0x24c6 && matches!(p, 0x541a | 0x542a | 0x543a) {
            self.gip(t, GIP_VIBRAR, 0, &[0x00, 0x0f, 0x00, 0x00, 0x1d, 0x1d, 0xff, 0x00, 0x00])?;
            self.gip(t, GIP_VIBRAR, 0, &[0x00, 0x0f, 0, 0, 0, 0, 0, 0, 0])?;
        }
        Ok(())
    }

    /// Los doce bytes de 360 que van desde los botones: botones, gatillos y
    /// palancas.
    fn estado_360(&mut self, d: &[u8], salida: &mut Salida) {
        let b = u32::from(byte(d, 0)) | u32::from(byte(d, 1)) << 8;
        self.previo.botones(0, b, &BOTONES_360, salida);
        self.previo.cruz(0, b & 1 != 0, b & 2 != 0, b & 4 != 0, b & 8 != 0, salida);
        self.previo.eje(0, eje::GATILLO_IZQUIERDO, i32::from(byte(d, 2)), salida);
        self.previo.eje(0, eje::GATILLO_DERECHO, i32::from(byte(d, 3)), salida);
        self.palancas(d, 4, salida);
    }

    /// Las dos palancas desde `p`; el aparato cuenta hacia arriba.
    fn palancas(&mut self, d: &[u8], p: usize, salida: &mut Salida) {
        for (n, e) in [eje::X, eje::Y, eje::RX, eje::RY].into_iter().enumerate() {
            let v = le16(d, p + 2 * n);
            let v = if n % 2 == 1 { !v } else { v };
            self.previo.eje(0, e, i32::from(v), salida);
        }
    }

    fn paletas(&mut self, bits: u8, mascaras: [u8; 4], salida: &mut Salida) {
        for (codigo, m) in PALETAS.into_iter().zip(mascaras) {
            self.previo.boton(0, codigo, bits & m != 0, salida);
        }
    }

    fn entrada_gip(&mut self, d: &[u8], salida: &mut Salida) {
        if d.len() < 18 {
            return;
        }
        let b = u32::from(byte(d, 4)) | u32::from(byte(d, 5)) << 8;
        self.previo.botones(0, b, &BOTONES_GIP, salida);
        self.previo.cruz(0, b & 0x100 != 0, b & 0x200 != 0, b & 0x400 != 0, b & 0x800 != 0, salida);
        self.previo.eje(0, eje::GATILLO_IZQUIERDO, i32::from(le16(d, 6)), salida);
        self.previo.eje(0, eje::GATILLO_DERECHO, i32::from(le16(d, 8)), salida);
        self.palancas(d, 10, salida);
        let (f, p, version) = (self.datos.fabricante, self.datos.producto, self.datos.version);
        if f != 0x045e {
            return;
        }
        // El botón de compartir de Series, contado desde el final.
        if p == 0x0b12
            && let Some(donde) = d.len().checked_sub(26)
        {
            self.previo.boton(0, COMPARTIR, byte(d, donde) & 1 != 0, salida);
        }
        // Las paletas de Elite callan si el mando tiene un perfil propio.
        match p {
            0x02e3 => {
                let propio = d.get(4..6) != d.get(18..20);
                self.paletas(if propio { 0 } else { byte(d, 32) }, [0x02, 0x01, 0x08, 0x04], salida);
            }
            0x0b00 if version < 0x0500 => {
                self.paletas(if byte(d, 19) != 0 { 0 } else { byte(d, 18) }, [0x01, 0x04, 0x02, 0x08], salida);
            }
            0x0b00 if version < 0x050b => {
                self.paletas(if byte(d, 23) != 0 { 0 } else { byte(d, 22) }, [0x01, 0x04, 0x02, 0x08], salida);
            }
            _ => {}
        }
    }

    fn informe_gip(&mut self, t: &mut dyn Transporte, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) {
        match byte(d, 0) {
            GIP_ENTRADA => self.entrada_gip(d, salida),
            GIP_ESTADO => {
                let estado = byte(d, 4);
                // Bits 2 y 3: qué batería lleva (0, ninguna); 0 y 1: cuánto le queda.
                if estado & 0x0c != 0 {
                    if !self.bateria {
                        self.bateria = true;
                        cambios.aparatos = true;
                    }
                    let porcentaje = [10, 40, 70, 100][usize::from(estado & 3)];
                    salida.push((0, Suceso::Bateria { porcentaje: Some(porcentaje), cargando: None }));
                }
            }
            GIP_TECLA_GUIA => {
                if byte(d, 1) == (GIP_CON_ACUSE | GIP_INTERNA) {
                    // Sin acuse lo repite para siempre.
                    let acuse = [GIP_ACUSE, GIP_INTERNA, byte(d, 2), 9, 0, GIP_TECLA_GUIA, GIP_INTERNA, 2, 0, 0, 0, 0, 0];
                    if let Err(e) = Xbox::mandar(t, &acuse) {
                        cambios.notas.push(format!("no se acusó la tecla guía: {}", e));
                    }
                }
                self.previo.boton(0, boton::GUIA, byte(d, 4) & 3 != 0, salida);
            }
            // Elite 2 desde el firmware 5.11: las paletas van aparte.
            GIP_EXTRA if self.datos.producto == 0x0b00 && self.datos.version >= 0x050b => {
                self.paletas(if byte(d, 19) != 0 { 0 } else { byte(d, 18) }, [0x01, 0x04, 0x02, 0x08], salida);
            }
            GIP_ANUNCIO => {
                // Recién encendido (o vuelto a enlazar): otra vez.
                let mut aparte = Diario::nuevo("xbox");
                if let Err(e) = self.encender(t, &mut aparte) {
                    cambios.notas.push(format!("tras anunciarse: {}", e));
                }
            }
            _ => {}
        }
    }

    fn informe_receptor(&mut self, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) {
        if byte(d, 0) & 0x08 != 0 {
            let presente = byte(d, 1) & 0x80 != 0;
            if presente != self.presente {
                self.presente = presente;
                cambios.aparatos = true;
                if !presente {
                    self.previo.soltar(0, salida);
                }
            }
            return;
        }
        if byte(d, 0) != 0 {
            return;
        }
        if byte(d, 1) == 0x01 && byte(d, 4) == 0 {
            self.estado_360(d.get(6..).unwrap_or_default(), salida);
        } else if byte(d, 1) == 0 && byte(d, 2) == 0 && byte(d, 3) == 0x13 {
            let porcentaje = (u32::from(byte(d, 4)) * 100 / 255) as u8;
            salida.push((0, Suceso::Bateria { porcentaje: Some(porcentaje), cargando: None }));
        }
    }
}

impl Protocolo for Xbox {
    fn preparar(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo> {
        match self.variante {
            GIP => self.encender(t, diario),
            // Pregunta quién está enlazado.
            RECEPTOR_360 => Xbox::mandar(t, &[0x08, 0x00, 0x0f, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0]),
            _ => Ok(()),
        }
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        if !self.presente {
            return Vec::new();
        }
        let gip = self.variante == GIP;
        let mut botones: Vec<u16> =
            BOTONES_DE_MANDO.into_iter().filter(|b| !matches!(*b, boton::L2 | boton::R2)).collect();
        if gip && self.datos.fabricante == 0x045e {
            match self.datos.producto {
                0x02e3 | 0x0b00 => botones.extend(PALETAS),
                0x0b12 => botones.push(COMPARTIR),
                _ => {}
            }
        }
        let capacidades = Capacidades {
            botones,
            ejes: ejes_de_mando(32767, ZONA_MUERTA, if gip { 1023 } else { 255 }),
            // En GIP hay una sola luz, la del botón de Xbox.
            luces: if gip { luz::JUGADOR_1 } else { luz::JUGADOR_1 | luz::JUGADOR_2 | luz::JUGADOR_3 | luz::JUGADOR_4 },
            motores: if gip { 4 } else { 2 },
            bateria: self.variante == RECEPTOR_360 || self.bateria,
            ..Capacidades::default()
        };
        alloc::vec![aparato(&self.datos, 0, clase::MANDO, capacidades)]
    }

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], _ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        match self.variante {
            GIP => self.informe_gip(t, d, salida, cambios),
            RECEPTOR_360 => self.informe_receptor(d, salida, cambios),
            _ if byte(d, 0) == 0 && d.len() >= 14 => self.estado_360(d.get(2..).unwrap_or_default(), salida),
            _ => {}
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        self.previo.soltar(0, salida);
    }

    fn detalle(&self) -> String {
        String::from(match self.variante {
            GIP => "Xbox One o Series, GIP",
            RECEPTOR_360 => "un puesto del receptor inalámbrico de Xbox 360",
            _ => "Xbox 360 con cable, XInput",
        })
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        let _ = self.vibrar(t, 0, &Vibracion::default());
    }

    fn luces(&mut self, t: &mut dyn Transporte, _aparato: u16, luces: u32) -> Result<(), Fallo> {
        // 6 a 9 dejan fijo el cuadrante del jugador 1 a 4; 0 apaga.
        let jugadores = [luz::JUGADOR_1, luz::JUGADOR_2, luz::JUGADOR_3, luz::JUGADOR_4];
        let orden = jugadores.iter().position(|&j| luces & j != 0).map_or(0, |n| 6 + n as u8);
        match self.variante {
            CABLE_360 => Xbox::mandar(t, &[0x01, 0x03, orden]),
            RECEPTOR_360 => Xbox::mandar(t, &[0x00, 0x00, 0x08, 0x40 + orden, 0, 0, 0, 0, 0, 0, 0, 0]),
            // Encendida al brillo de siempre, o apagada.
            _ => {
                let modo = u8::from(luces != 0);
                self.gip(t, GIP_LUZ, GIP_INTERNA, &[0x00, modo, 0x14])
            }
        }
    }

    fn vibrar(&mut self, t: &mut dyn Transporte, _aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        let [fuerte, debil] = [(v.fuerte >> 8) as u8, (v.debil >> 8) as u8];
        match self.variante {
            CABLE_360 => Xbox::mandar(t, &[0x00, 0x08, 0x00, fuerte, debil, 0, 0, 0]),
            RECEPTOR_360 => Xbox::mandar(t, &[0x00, 0x01, 0x0f, 0xc0, 0x00, fuerte, debil, 0, 0, 0, 0, 0]),
            _ => {
                // Cuatro motores de 0 a 127, encendido 255, sin pausa, repetido.
                let n = |x: u16| (x >> 9) as u8;
                let carga = [0x00, 0x0f, n(v.gatillo_izquierdo), n(v.gatillo_derecho), n(v.fuerte), n(v.debil), 0xff, 0, 0xff];
                self.gip(t, GIP_VIBRAR, 0, &carga)
            }
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    if contexto.dato == ADAPTADOR {
        return adaptador::iniciar(contexto);
    }
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let usb = hid::usb::Usb::abrir(aparato.usb()?, avisos)?;
    if dato == CABLE_360 {
        // Algunos de terceros no terminan de arrancar sin esta lectura.
        let pedido = Pedido {
            tipo: tipo::FABRICANTE | tipo::INTERFAZ,
            pedido: 0x01,
            valor: 0x100,
            indice: u16::from(usb.interfaz()),
        };
        let mut nada = [0u8; 20];
        let _ = usb.aparato().control_entrada(pedido, &mut nada, 100);
    }
    let datos = usb.datos();
    let protocolo = Xbox { variante: dato, datos, previo: Previo::default(), presente: dato != RECEPTOR_360, secuencia: 0, bateria: false };
    Dispositivo::arrancar(Box::new(usb), protocolo, MAYOR, diario)
}
