//! Los paneles de Apple por USB: los de los MacBook («Wellspring») y el Magic
//! Trackpad 2 conectado por cable. El teclado de los MacBook es HID corriente y
//! lo lleva `hid-usb`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, boton, clase,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Avisos, Causa, Contexto, Fallo, Regla};
use tactil::{AVISO, Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

/// Los dos paneles de una misma generación llevan los tres teclados (ANSI, ISO
/// y JIS). `dato` es la fila de [`MODELOS`].
const fn apple(producto: u16, dato: u64, subclase: u8) -> Regla {
    Regla::usb(0x05ac, producto).interfaz_usb(3, subclase, 2).dato(dato)
}

macro_rules! reglas {
    ($($p:literal => $d:literal),* $(,)?) => {
        &[$(apple($p, $d, 0), apple($p, $d, 1)),*]
    };
}

controlador::modulo! {
    nombre: "ctl-entrada-apple-usb",
    familia: Entrada,
    reglas: reglas![
        0x0223 => 0, 0x0224 => 0, 0x0225 => 0,
        0x0230 => 1, 0x0231 => 1, 0x0232 => 1,
        0x0236 => 2, 0x0237 => 2, 0x0238 => 2,
        0x023f => 3, 0x0240 => 3, 0x0241 => 3,
        0x0242 => 4, 0x0243 => 4, 0x0244 => 4,
        0x0245 => 5, 0x0246 => 5, 0x0247 => 5,
        0x024c => 6, 0x024d => 6, 0x024e => 6,
        0x0252 => 7, 0x0253 => 7, 0x0254 => 7,
        0x0249 => 6, 0x024a => 6, 0x024b => 6,
        0x0262 => 7, 0x0263 => 7, 0x0264 => 7,
        0x0259 => 7, 0x025a => 7, 0x025b => 7,
        0x0290 => 8, 0x0291 => 8, 0x0292 => 8,
        0x0272 => 9, 0x0273 => 9, 0x0274 => 9,
        0x0265 => 10, 0x0324 => 10,
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// Cómo llegan los paquetes de una generación.
#[derive(Clone, Copy, PartialEq)]
enum Formato {
    Tipo1,
    Tipo2,
    Tipo3,
    Tipo4,
    Magic,
}

struct Modelo {
    formato: Formato,
    x: (i32, i32),
    y: (i32, i32),
}

const fn m(formato: Formato, x: (i32, i32), y: (i32, i32)) -> Modelo {
    Modelo { formato, x, y }
}

static MODELOS: [Modelo; 11] = [
    m(Formato::Tipo1, (-4824, 5342), (-172, 5820)),
    m(Formato::Tipo1, (-4824, 4824), (-172, 4290)),
    m(Formato::Tipo2, (-4460, 5166), (-75, 6700)),
    m(Formato::Tipo2, (-4620, 5140), (-150, 6600)),
    m(Formato::Tipo2, (-4616, 5112), (-142, 5234)),
    m(Formato::Tipo2, (-4415, 5050), (-55, 6680)),
    m(Formato::Tipo2, (-4620, 5140), (-150, 6600)),
    m(Formato::Tipo2, (-4750, 5280), (-150, 6730)),
    m(Formato::Tipo3, (-4620, 5140), (-150, 6600)),
    m(Formato::Tipo4, (-4828, 5345), (-203, 6803)),
    m(Formato::Magic, (-3678, 3934), (-2478, 2587)),
];

const PLAZO_MS: u32 = 500;
const LEER_INFORME: u8 = 1;
const PONER_INFORME: u8 = 9;
/// El punto del botón suelto de los primeros modelos.
const PUNTO_BOTON: u8 = 0x84;
const DEDOS: usize = 16;

struct Apple {
    aparato: Box<dyn AparatoUsb>,
    interfaz: u8,
    modelo: &'static Modelo,
    punto: u8,
    boton_aparte: bool,
    avisos: Mutex<Option<Avisos>>,
    /// Las transferencias pedidas: la de los dedos y la del botón.
    en_vuelo: [Mutex<Option<u64>>; 2],
    apretado: bool,
    dedos: Dedos,
}

impl Apple {
    /// Bytes de la cabecera, de cada dedo y el hueco entre ambos.
    fn medidas(&self) -> (usize, usize, usize) {
        match self.modelo.formato {
            Formato::Tipo1 => (26, 28, 0),
            Formato::Tipo2 => (30, 28, 0),
            Formato::Tipo3 => (38, 28, 0),
            Formato::Tipo4 => (46, 30, 2),
            Formato::Magic => (12, 9, 0),
        }
    }

    fn pedir_entradas(&self) -> Result<(), Fallo> {
        let avisos = self.avisos.tomar();
        let Some(a) = avisos.as_ref() else { return Ok(()) };
        let (cabecera, dedo, hueco) = self.medidas();
        let mut dedos = self.en_vuelo[0].tomar();
        if dedos.is_none() {
            let largo = cabecera + hueco + DEDOS * dedo;
            *dedos = Some(self.aparato.encolar(self.punto, Transferencia::Leer(largo), a, AVISO)?);
        }
        let mut suelto = self.en_vuelo[1].tomar();
        if self.boton_aparte && suelto.is_none() {
            *suelto = Some(self.aparato.encolar(PUNTO_BOTON, Transferencia::Leer(4), a, AVISO)?);
        }
        Ok(())
    }

    /// Pone el panel a mandar los dedos, o lo devuelve a hacer de ratón.
    fn modo(&self, completo: bool) -> Result<(), Fallo> {
        let salida = |valor: u16, indice: u16, datos: &[u8]| {
            let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: PONER_INFORME, valor, indice };
            self.aparato.control_salida(p, datos, PLAZO_MS)
        };
        // (largo, informe, índice, byte que cambia, encendido, apagado)
        let (largo, valor, indice, byte, si, no) = match self.modelo.formato {
            Formato::Tipo1 | Formato::Tipo2 => (8usize, 0x0300u16, 0u16, 0usize, 1u8, 8u8),
            Formato::Tipo4 => (2, 0x0302, 2, 1, 1, 0),
            // Este ya los manda siempre.
            Formato::Tipo3 => return Ok(()),
            Formato::Magic => {
                return if completo { salida(0x0302, u16::from(self.interfaz), &[0x02, 0x01]) } else { Ok(()) };
            }
        };
        let mut datos = vec![0u8; largo];
        let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido: LEER_INFORME, valor, indice };
        let n = self.aparato.control_entrada(p, &mut datos, PLAZO_MS)?;
        if n != largo {
            return Err(Fallo::protocolo(format!("el modo del panel Apple mide {} bytes y no {}", n, largo)));
        }
        datos[byte] = if completo { si } else { no };
        salida(valor, indice, &datos)
    }

    fn boton(&mut self, ahora: bool, salida: &mut Salida) {
        if ahora != self.apretado {
            self.apretado = ahora;
            salida.push((1, Suceso::Boton { codigo: boton::IZQUIERDO, presionado: ahora }));
        }
    }

    fn paquete(&mut self, b: &[u8], salida: &mut Salida) {
        let (cabecera, dedo, hueco) = self.medidas();
        let (x, y) = (self.modelo.x, self.modelo.y);
        let magic = self.modelo.formato == Formato::Magic;
        // Los paquetes de otro tamaño (o de otro informe) no son de dedos.
        if b.len() < cabecera || (b.len() - cabecera) % dedo != 0 || (magic && b[0] != 0x02) {
            return;
        }
        let mut lista = Vec::new();
        let desde = b.get(cabecera + hueco..).unwrap_or(&[]);
        if magic {
            for t in desde.chunks_exact(9).take(DEDOS) {
                // Solo los que tocan.
                if t[3] & 0xc0 != 0x80 {
                    continue;
                }
                // Coordenadas de 13 bits con signo; la Y viene hacia arriba.
                let px = ((u32::from(t[1]) << 27 | u32::from(t[0]) << 19) as i32) >> 19;
                let py = -(((u32::from(t[3]) << 30 | u32::from(t[2]) << 22 | u32::from(t[1]) << 14) as i32) >> 19);
                let mut c = contacto(u32::from(t[8] & 0x0f), px - x.0, py - y.0, u16::from(t[7]) * 257, i32::from(t[4]));
                c.alto = i32::from(t[5]);
                lista.push(c);
            }
            self.boton(b[1] & 1 != 0, salida);
        } else {
            let le = |t: &[u8], i: usize| i32::from(i16::from_le_bytes([t[i], t[i + 1]]));
            // En el tipo 4 cada bloque de dedo es dos bytes más largo que lo que
            // se lee de él.
            let mut i = 0;
            while i < DEDOS && cabecera + hueco + i * dedo + 28 <= b.len() {
                let t = &b[cabecera + hueco + i * dedo..];
                if le(t, 16) != 0 {
                    let presion = (le(t, 24).clamp(0, 300) * 65535 / 300) as u16;
                    // La Y crece hacia arriba. No trae un número estable: vale
                    // su lugar.
                    let mut c = contacto(i as u32, le(t, 2) - x.0, y.1 - le(t, 4), presion, le(t, 16));
                    c.alto = le(t, 18);
                    lista.push(c);
                }
                i += 1;
            }
            if !self.boton_aparte {
                let donde = match self.modelo.formato {
                    Formato::Tipo2 => 15,
                    Formato::Tipo3 => 23,
                    _ => 31,
                };
                self.boton(b.get(donde).is_some_and(|&v| v != 0), salida);
            }
        }
        self.dedos.informar(1, lista, salida);
    }
}

impl Linea for Apple {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        *self.avisos.tomar() = Some(avisos.duplicar()?);
        self.pedir_entradas()
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.pedir_entradas()
    }
}

impl Tactil for Apple {
    fn linea(&self) -> &dyn Linea {
        self
    }

    fn conexion(&self) -> Conexion {
        Conexion::Usb
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let magic = self.modelo.formato == Formato::Magic;
        let (x, y) = (self.modelo.x, self.modelo.y);
        let ficha = Ficha {
            id: 1,
            clase: clase::PANEL,
            nombre: if magic { "Apple Magic Trackpad" } else { "panel de MacBook" },
            fabricante: self.aparato.fabricante(),
            producto: self.aparato.producto(),
            version: self.aparato.version(),
            // El Magic Trackpad mide 160 por 115 mm; de los demás no se sabe.
            medida: Medida {
                x_max: x.1 - x.0,
                y_max: y.1 - y.0,
                x_res: if magic { (x.1 - x.0) / 160 } else { 0 },
                y_res: if magic { (y.1 - y.0) / 115 } else { 0 },
            },
            contactos: DEDOS as u8,
            clickpad: self.modelo.formato != Formato::Tipo1,
            presion: true,
            tamano: true,
            botones: &[boton::IZQUIERDO],
        };
        vec![tactil::aparato(&ficha, Conexion::Usb, &self.aparato.ruta())]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.apretado = false;
        self.modo(true).map_err(|f| f.en("poner el panel Apple en modo de dedos"))?;
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.aparato.ausente() {
            return Err(Fallo::ausente("USB"));
        }
        // El aviso es común: la que no terminó se queda pedida.
        for n in 0..2 {
            let Some(id) = *self.en_vuelo[n].tomar() else { continue };
            let t = match self.aparato.recoger(id) {
                Ok(t) => t,
                Err(f) if f.causa == Causa::Lleno => continue,
                Err(f) => {
                    *self.en_vuelo[n].tomar() = None;
                    return Err(f);
                }
            };
            *self.en_vuelo[n].tomar() = None;
            let datos = t.datos.get(..t.largo).unwrap_or(&t.datos);
            if n == 0 {
                self.paquete(datos, salida);
            } else if let Some(&v) = datos.get(1) {
                self.boton(v != 0, salida);
            }
        }
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        for (n, punto) in [self.punto, PUNTO_BOTON].into_iter().enumerate() {
            let pedida = self.en_vuelo[n].tomar().take();
            if let Some(id) = pedida {
                self.aparato.cancelar(punto)?;
                // Termina con fallo; solo hay que soltarla.
                let _ = self.aparato.recoger(id);
            }
        }
        let r = self.modo(false);
        self.aparato.suspender(false)?;
        r
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.aparato.reanudar()?;
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        format!(
            "panel Apple {:04x}:{:04x} por USB, interfaz {}, entrada {:#04x}",
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.interfaz,
            self.punto
        )
    }
}

/// El número de la interfaz a la que pertenece un punto, según el descriptor de
/// la configuración.
fn interfaz_del_punto(mut d: &[u8], punto: u8) -> Option<u8> {
    let mut interfaz = None;
    while let Some(&largo) = d.first() {
        let uno = d.get(..usize::from(largo)).filter(|u| u.len() >= 3)?;
        match uno[1] {
            4 => interfaz = Some(uno[2]),
            5 if uno[2] == punto => return interfaz,
            _ => {}
        }
        d = &d[uno.len()..];
    }
    None
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let mut aparato = match aparato {
        AparatoModulo::Usb(u) => u,
        otro => otro.usb()?,
    };
    let modelo = usize::try_from(dato).ok().and_then(|i| MODELOS.get(i));
    let Some(modelo) = modelo else { return Err(Fallo::no_soportado("un panel Apple fuera de la tabla")) };
    let interfaces = aparato.interfaces();
    let Some(i) = interfaces.first() else { return Err(Fallo::no_soportado("el panel Apple no entrega interfaz")) };
    let Some(punto) = i.punto(TipoPunto::Interrupcion, true).map(|p| p.direccion) else {
        return Err(Fallo::protocolo(String::from("la interfaz del panel Apple no tiene entrada de interrupción")));
    };
    let interfaz = i.numero;
    aparato.tomar_interfaz(interfaz)?;
    // Los de botón aparte lo dan por otro punto, a veces en otra interfaz.
    let mut boton_aparte = false;
    if modelo.formato == Formato::Tipo1
        && let Some(n) = interfaz_del_punto(&aparato.descriptores().1, PUNTO_BOTON)
    {
        boton_aparte = n == interfaz || aparato.tomar_interfaz(n).is_ok();
    }
    let apple = Apple {
        aparato,
        interfaz,
        modelo,
        punto,
        boton_aparte,
        avisos: Mutex::new(None),
        en_vuelo: [Mutex::new(None), Mutex::new(None)],
        apretado: false,
        dedos: Dedos::default(),
    };
    Montado::arrancar(apple, avisos, diario)
}
