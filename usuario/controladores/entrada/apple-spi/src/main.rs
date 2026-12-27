//! El teclado y el panel de los MacBook de 2015 a 2017, por SPI: paquetes de
//! 256 bytes con suma CRC-16, órdenes propias y los dedos en el mismo formato
//! que los paneles de Apple por USB.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::acpi::Valor;
use controlador::buses::spi::{AparatoSpi, Tramo};
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, boton, clase, luz,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla, espera};
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

controlador::modulo! {
    nombre: "ctl-entrada-apple-spi",
    familia: Entrada,
    reglas: &[Regla::acpi("APP000D")],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_MS: u32 = 100;
const PAQUETE: usize = 256;
const DATOS: usize = 246;
const CABECERA: usize = 8;
const LECTURA: u8 = 0x20;
const ESCRITURA: u8 = 0x40;
const TECLADO_DEV: u8 = 0x01;
const PANEL_DEV: u8 = 0x02;
const INFORMACION: u8 = 0xd0;
/// Lo que responde el aparato a una escritura recibida.
const ESCRITO: [u8; 4] = [0xac, 0x27, 0x68, 0xd5];
const PAUSA_ESCRITURA_US: u32 = 100;

const TECLADO: u16 = 1;
const PANEL: u16 = 2;
const DEDOS: usize = 11;
const DEDO: usize = 30;
const PAGINA_TECLADO: u16 = 0x07;

struct Apple {
    aparato: Box<dyn AparatoSpi>,
    ruta: String,
    /// Límites del panel según el modelo: x e y, mínimo y máximo.
    limites: Option<(i32, i32, i32, i32)>,
    contador: u8,
    /// Lo que va llegando de un mensaje partido.
    mensaje: Vec<u8>,
    /// Usos de teclado apretados.
    teclas: Vec<u16>,
    dedos: Dedos,
    apretado: bool,
    mayusculas: bool,
    nuevo: bool,
}

/// CRC-16 (polinomio 0xA001 reflejado, desde 0).
fn crc16(datos: &[u8]) -> u16 {
    datos.iter().fold(0u16, |mut c, &b| {
        c ^= u16::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xa001 } else { c >> 1 };
        }
        c
    })
}

/// Lo que da Fn sobre las teclas de un MacBook.
fn con_fn(uso: u16) -> u16 {
    match uso {
        0x2a => 0x4c, // borrar → suprimir
        0x28 => 0x49, // intro → insertar
        0x52 => 0x4b, // arriba → retroceder página
        0x51 => 0x4e, // abajo → avanzar página
        0x50 => 0x4a, // izquierda → inicio
        0x4f => 0x4d, // derecha → fin
        otro => otro,
    }
}

impl Apple {
    fn mandar(&mut self, destino: u8, tipo: u16, cero: u8, respuesta: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        let mut p = [0u8; PAQUETE];
        let largo = CABECERA + cuerpo.len() + 2;
        p[0] = ESCRITURA;
        p[1] = destino;
        p[6..8].copy_from_slice(&(largo as u16).to_le_bytes());
        let m = &mut p[CABECERA..];
        m[0..2].copy_from_slice(&tipo.to_le_bytes());
        m[2] = cero;
        m[3] = self.contador;
        let pedida = if respuesta == 0 { cuerpo.len() as u16 } else { respuesta };
        m[4..6].copy_from_slice(&pedida.to_le_bytes());
        m[6..8].copy_from_slice(&(cuerpo.len() as u16).to_le_bytes());
        m[CABECERA..CABECERA + cuerpo.len()].copy_from_slice(cuerpo);
        let suma = crc16(&m[..CABECERA + cuerpo.len()]);
        m[CABECERA + cuerpo.len()..largo].copy_from_slice(&suma.to_le_bytes());
        self.contador = self.contador.wrapping_add(1);
        let suma = crc16(&p[..PAQUETE - 2]);
        p[PAQUETE - 2..].copy_from_slice(&suma.to_le_bytes());

        let mut estado = [0u8; 4];
        self.aparato.transferir(&mut [Tramo::Escribir(&p), Tramo::Pausa(PAUSA_ESCRITURA_US), Tramo::Leer(&mut estado)], PLAZO_MS)?;
        espera::pausa_us(u64::from(PAUSA_ESCRITURA_US));
        if estado != ESCRITO {
            return Err(Fallo::protocolo(format!("el aparato de Apple no recibió la orden: {:02x?}", estado)));
        }
        Ok(())
    }

    fn pedir_informacion(&mut self) -> Result<(), Fallo> {
        self.mandar(INFORMACION, 0x1020, 0x02, 0x0200, &[])
    }

    fn pedir_multitactil(&mut self) -> Result<(), Fallo> {
        self.mandar(PANEL_DEV, 0x0252, 0, 0, &0x0102u16.to_le_bytes())
    }

    fn teclado(&mut self, c: &[u8], salida: &mut Salida) {
        // [_, modificadores, _, seis teclas, fn]
        let Some(c) = c.get(..10) else { return };
        let fn_ = c[9] != 0;
        let mut ahora: Vec<u16> = (0..8u16).filter(|i| c[1] & 1 << i != 0).map(|i| 0xe0 + i).collect();
        for &t in &c[3..9] {
            // 1 a 3 son avisos de error del teclado, no teclas.
            if t > 3 {
                let uso = u16::from(t);
                ahora.push(if fn_ { con_fn(uso) } else { uso });
            }
        }
        for &u in self.teclas.iter().filter(|u| !ahora.contains(u)) {
            salida.push((TECLADO, Suceso::Tecla { pagina: PAGINA_TECLADO, uso: u, presionada: false }));
        }
        for &u in ahora.iter().filter(|u| !self.teclas.contains(u)) {
            salida.push((TECLADO, Suceso::Tecla { pagina: PAGINA_TECLADO, uso: u, presionada: true }));
        }
        self.teclas = ahora;
    }

    fn panel(&mut self, c: &[u8], salida: &mut Salida) {
        let Some((x_min, _, _, y_max)) = self.limites else { return };
        if c.len() < 46 {
            return;
        }
        if (c[1] != 0) != self.apretado {
            self.apretado = c[1] != 0;
            salida.push((PANEL, Suceso::Boton { codigo: boton::IZQUIERDO, presionado: self.apretado }));
        }
        let le = |t: &[u8], i: usize| i32::from(i16::from_le_bytes([t[i], t[i + 1]]));
        let n = usize::from(c[30]).min(DEDOS);
        let lista = c[46..]
            .chunks_exact(DEDO)
            .take(n)
            .enumerate()
            .filter(|(_, t)| le(t, 16) != 0)
            .map(|(i, t)| {
                let presion = (le(t, 24).clamp(0, 300) * 65535 / 300) as u16;
                let mut d = contacto(i as u32, le(t, 2) - x_min, y_max - le(t, 4), presion, le(t, 16));
                d.alto = le(t, 18);
                d
            })
            .collect();
        self.dedos.informar(PANEL, lista, salida);
    }

    /// Un mensaje entero: cabecera, cuerpo y suma.
    fn tratar(&mut self, clase_: u8, destino: u8, m: &[u8], salida: &mut Salida) -> Result<(), Fallo> {
        if m.len() < CABECERA + 2 || crc16(m) != 0 {
            return Err(Fallo::protocolo(String::from("mensaje de Apple con suma errónea")));
        }
        let tipo = u16::from_le_bytes([m[0], m[1]]);
        let largo = usize::from(u16::from_le_bytes([m[6], m[7]]));
        if largo != m.len() - CABECERA - 2 {
            return Err(Fallo::protocolo(String::from("mensaje de Apple de largo incoherente")));
        }
        let cuerpo = &m[CABECERA..m.len() - 2];
        match (clase_, destino) {
            (LECTURA, TECLADO_DEV) => self.teclado(cuerpo, salida),
            (LECTURA, PANEL_DEV) => self.panel(cuerpo, salida),
            // La respuesta a la pregunta del panel trae su modelo.
            (ESCRITURA, INFORMACION) if tipo == 0x1020 => {
                let modelo = cuerpo.get(106).copied().unwrap_or(0);
                self.nuevo |= self.limites.is_none();
                self.limites = match modelo {
                    0x04 => Some((-5087, -182, 5579, 6089)),
                    0x05 => Some((-6243, -170, 6749, 7685)),
                    0x06 => Some((-7456, -163, 7976, 9283)),
                    _ => return Err(Fallo::protocolo(format!("modelo de panel de Apple desconocido: {:#04x}", modelo))),
                };
                self.pedir_multitactil()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn encender(&self) -> Result<(), Fallo> {
        let Some(a) = self.aparato.acpi() else { return Ok(()) };
        if !a.tiene("SIEN") {
            return Ok(());
        }
        if matches!(a.evaluar("SIST", &[]), Ok(Valor::Entero(e)) if e != 0) {
            return Ok(());
        }
        a.evaluar("SIEN", &[Valor::Entero(1)])?;
        espera::pausa_ms(50);
        Ok(())
    }
}

impl Tactil for Apple {
    fn linea(&self) -> &dyn Linea {
        &self.aparato
    }

    fn conexion(&self) -> Conexion {
        Conexion::Spi
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let teclado = Ficha { id: TECLADO, clase: clase::TECLADO, nombre: "teclado de MacBook", fabricante: 0x05ac, ..Ficha::default() };
        let mut teclado = tactil::aparato(&teclado, Conexion::Spi, &self.ruta);
        teclado.capacidades.luces = luz::BLOQ_MAYUS;
        let mut lista = vec![teclado];
        // El panel se anuncia cuando ha dicho su modelo.
        if let Some((x_min, y_min, x_max, y_max)) = self.limites {
            let panel = Ficha {
                id: PANEL,
                clase: clase::PANEL,
                nombre: "panel de MacBook",
                fabricante: 0x05ac,
                medida: Medida { x_max: x_max - x_min, y_max: y_max - y_min, x_res: 0, y_res: 0 },
                contactos: DEDOS as u8,
                clickpad: true,
                presion: true,
                tamano: true,
                botones: &[boton::IZQUIERDO],
                ..Ficha::default()
            };
            lista.push(tactil::aparato(&panel, Conexion::Spi, &self.ruta));
        }
        lista
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.mensaje.clear();
        self.teclas.clear();
        self.apretado = false;
        self.encender()?;
        self.pedir_informacion()?;
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let mut p = [0u8; PAQUETE];
        self.aparato.transferir(&mut [Tramo::Leer(&mut p)], PLAZO_MS)?;
        // Sin interrupción se consulta, y sin nada que decir llega basura o
        // ceros: no es un fallo.
        if crc16(&p) != 0 || p[0] == 0 {
            return Ok(());
        }
        let (tipo, destino) = (p[0], p[1]);
        let en = usize::from(u16::from_le_bytes([p[2], p[3]]));
        let quedan = u16::from_le_bytes([p[4], p[5]]);
        let largo = usize::from(u16::from_le_bytes([p[6], p[7]]));
        if largo > DATOS || en != self.mensaje.len() || en + largo > 2 * PAQUETE {
            self.mensaje.clear();
            return Err(Fallo::protocolo(String::from("paquete de Apple incoherente")));
        }
        self.mensaje.extend_from_slice(&p[CABECERA..CABECERA + largo]);
        if quedan > 0 {
            return Ok(());
        }
        let m = core::mem::take(&mut self.mensaje);
        self.tratar(tipo, destino, &m, salida)
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        if self.mayusculas { self.mandar(TECLADO_DEV, 0x0151, 0, 0, &[0x01, 0x00]) } else { Ok(()) }
    }

    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        self.mensaje.clear();
        self.encender()?;
        self.pedir_multitactil()?;
        if self.mayusculas { self.mandar(TECLADO_DEV, 0x0151, 0, 0, &[0x01, 0x02]) } else { Ok(()) }
    }

    fn luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        if aparato != TECLADO {
            return Err(Fallo::no_soportado("las luces de este aparato"));
        }
        let si = luces & luz::BLOQ_MAYUS != 0;
        self.mandar(TECLADO_DEV, 0x0151, 0, 0, &[0x01, if si { 2 } else { 0 }])?;
        self.mayusculas = si;
        Ok(())
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.nuevo)
    }

    fn describir(&self) -> String {
        format!("teclado y panel de MacBook por SPI en {}", self.ruta)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, nombre, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::Spi(a) => a,
        otro => otro.spi()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let apple = Apple {
        aparato,
        ruta,
        limites: None,
        contador: 0,
        mensaje: Vec::new(),
        teclas: Vec::new(),
        dedos: Dedos::default(),
        apretado: false,
        mayusculas: false,
        nuevo: false,
    };
    Montado::arrancar(apple, avisos, diario)
}
