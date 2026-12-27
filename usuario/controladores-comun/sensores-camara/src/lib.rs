//! Sensores de cámara por I²C: lo común de todos (identificar, configurar un
//! modo, transmitir, exposición y ganancia) sobre los datos de cada modelo.
//!
//! La energía, el reloj y las líneas de reinicio no son del sensor sino de la
//! placa: los pone quien implemente `EnergiaSensor` antes de `encender`.

#![no_std]

extern crate alloc;

mod catalogo;
mod motor;
mod tablas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::buses::i2c::AparatoI2c;
use controlador::espera;
use controlador::familias::camara::{
    ClaseSensor, Control, InfoControl, InfoSensor, ModoSensor, OrdenBayer, Posicion, Sensor,
};

pub use catalogo::{MODELOS, por_hid};
pub use motor::{TipoMotor, Vcm};

/// Lo que se espera de cada transacción de I²C.
const PLAZO_MS: u32 = 200;
/// El único reloj para el que hay tablas.
pub const RELOJ_HZ: u32 = 19_200_000;

/// Registros y valores, en el orden en que se escriben.
pub type Tabla = &'static [(u16, u16)];

/// Un modo de un sensor con un número de carriles.
pub struct Modo {
    pub ancho: u32,
    pub alto: u32,
    pub carriles: u8,
    /// Frecuencia del reloj del enlace CSI-2 (dos bits por carril y ciclo).
    pub enlace_hz: u64,
    /// Largo de línea y de cuadro, en ciclos y líneas.
    pub hts: u32,
    pub vts: u32,
    /// El reloj en que se mide `hts`.
    pub tasa: u64,
    pub tablas: &'static [Tabla],
    /// Bits que se cambian conservando los demás: registro, máscara y valor.
    pub bits: &'static [(u16, u8, u8)],
}

/// Un registro con su largo y cuánto se corre el valor al escribirlo.
pub struct Campo {
    pub registro: u16,
    pub bytes: u8,
    pub corrimiento: u8,
}

/// Cómo dice la ganancia cada fabricante.
pub enum Curva {
    /// El código de ×1.
    Lineal(u32),
    /// ×1 es 0 y la ganancia es base/(base − código).
    Inversa(u32),
    /// Solo potencias de dos, en 8.8 (256 es ×1).
    Potencias,
}

pub struct Ganancia {
    pub campo: Campo,
    /// Registros que llevan además el mismo código (uno por color).
    pub otros: &'static [u16],
    pub curva: Curva,
    pub minimo: u32,
    pub maximo: u32,
}

/// Lo que pide un sensor que no se gobierna como los demás.
pub struct Propio {
    /// Antes de las tablas: registro, valor y microsegundos de espera.
    pub secuencia: &'static [(u16, u8, u64)],
    /// Un registro por transacción: la dirección no avanza sola.
    pub un_byte: bool,
    /// El campo del cuadro guarda las líneas en blanco (cuadro menos alto).
    pub cuadro_en_blanco: bool,
    /// La exposición no se escribe en líneas sino en partes de `total / largo` por
    /// cuadro útil, con el largo leído de este registro: (registro, total).
    pub exposicion: Option<(u16, u32)>,
    /// El registro de retención confirma después de escribir, no retiene antes.
    pub confirma_despues: bool,
}

/// Los sensores con registros de 8 bits repartidos en páginas.
pub struct Paginas {
    pub registro: u16,
    /// La página de los controles.
    pub control: u16,
    /// Se escribe 1 antes de cambiar controles y 0 después.
    pub retener: u16,
}

pub struct Modelo {
    pub nombre: &'static str,
    pub hids: &'static [&'static str],
    /// Bytes de la dirección de un registro.
    pub direccion: u8,
    /// Bytes de cada valor de las tablas.
    pub valor: u8,
    pub orden: OrdenBayer,
    /// Registro, bytes y lo que tiene que decir.
    pub identidad: (u16, u8, u32),
    /// Registro del reinicio (se escribe 1) y microsegundos de espera.
    pub reinicio: Option<(u16, u64)>,
    pub modos: &'static [Modo],
    pub transmitir: Tabla,
    pub parar: Tabla,
    pub exposicion: Campo,
    pub ganancia: Option<Ganancia>,
    pub vts: Campo,
    /// Líneas que la exposición deja libres en el cuadro, y la menor.
    pub margen: u32,
    pub minima: u32,
    pub paginas: Option<Paginas>,
    pub propio: Option<&'static Propio>,
}

/// Lo que se sabe del sensor por la placa, no por el sensor.
pub struct Placa {
    /// El bus y el aparato, para nombrarlo.
    pub ruta: String,
    /// De qué otros aparatos depende, por su ruta.
    pub depende: Vec<String>,
    /// El puerto CSI-2 al que está conectado.
    pub puerto: u8,
    pub carriles: u8,
    pub posicion: Posicion,
    pub rotacion: u16,
    pub reloj_hz: u32,
    pub hid: String,
}

pub struct SensorI2c {
    bus: Box<dyn AparatoI2c>,
    modelo: &'static Modelo,
    placa: Placa,
    modos: Vec<&'static Modo>,
    elegido: usize,
    configurado: bool,
    encendido: bool,
    transmitiendo: bool,
    /// Exposición en líneas y ganancia en 256 = ×1.
    exposicion: u32,
    ganancia: u32,
    fallos: u32,
}

impl SensorI2c {
    /// No toca el sensor: todavía puede estar sin energía.
    pub fn nuevo(bus: Box<dyn AparatoI2c>, modelo: &'static Modelo, placa: Placa) -> Result<SensorI2c, Fallo> {
        if placa.reloj_hz != RELOJ_HZ {
            return Err(Fallo::no_soportado(&format!(
                "{}: un reloj de {} Hz (solo hay registros para {} Hz)",
                modelo.nombre, placa.reloj_hz, RELOJ_HZ
            )));
        }
        let modos: Vec<&'static Modo> = modelo.modos.iter().filter(|m| m.carriles == placa.carriles).collect();
        if modos.is_empty() {
            return Err(Fallo::no_soportado(&format!("{}: {} carriles CSI-2", modelo.nombre, placa.carriles)));
        }
        let exposicion = modos.first().map_or(modelo.minima, |m| m.vts.saturating_sub(modelo.margen));
        Ok(SensorI2c {
            bus,
            modelo,
            placa,
            modos,
            elegido: 0,
            configurado: false,
            encendido: false,
            transmitiendo: false,
            exposicion,
            ganancia: 256,
            fallos: 0,
        })
    }

    /// Una línea con todo lo que se sabe.
    pub fn describir(&self) -> String {
        format!(
            "sensor {} ({}) en {}: puerto CSI-2 {}, {} carriles, {}; {}; exposición {} líneas, ganancia {}/256; {} escrituras fallidas",
            self.modelo.nombre,
            self.placa.hid,
            self.placa.ruta,
            self.placa.puerto,
            self.placa.carriles,
            if self.encendido { "encendido" } else { "apagado" },
            if self.transmitiendo { "transmitiendo" } else { "quieto" },
            self.exposicion,
            self.ganancia,
            self.fallos
        )
    }

    fn direccion(&self, registro: u16, a: &mut Vec<u8>) {
        if self.modelo.direccion == 2 {
            a.extend_from_slice(&registro.to_be_bytes());
        } else {
            a.push(registro as u8);
        }
    }

    fn escribir(&mut self, registro: u16, valor: u32, bytes: u8) -> Result<(), Fallo> {
        let mut mensaje = Vec::with_capacity(6);
        self.direccion(registro, &mut mensaje);
        let valor = valor.to_be_bytes();
        let desde = 4usize.saturating_sub(usize::from(bytes.clamp(1, 4)));
        mensaje.extend_from_slice(valor.get(desde..).unwrap_or(&[]));
        self.bus.escribir(&mensaje, PLAZO_MS).map_err(|e| {
            self.fallos = self.fallos.saturating_add(1);
            e.en(&format!("{}: al escribir el registro {:#06x}", self.modelo.nombre, registro))
        })
    }

    fn leer(&mut self, registro: u16, bytes: u8) -> Result<u32, Fallo> {
        let mut mensaje = Vec::with_capacity(2);
        self.direccion(registro, &mut mensaje);
        let mut dato = [0u8; 4];
        let n = usize::from(bytes.clamp(1, 4));
        let destino = dato.get_mut(4 - n..).unwrap_or(&mut []);
        self.bus
            .pedir(&mensaje, destino, PLAZO_MS)
            .map_err(|e| e.en(&format!("{}: al leer el registro {:#06x}", self.modelo.nombre, registro)))?;
        Ok(u32::from_be_bytes(dato))
    }

    fn un_byte(&self) -> bool {
        self.modelo.propio.is_some_and(|p| p.un_byte)
    }

    /// Un valor de varios bytes, de una vez o registro por registro.
    fn escribir_valor(&mut self, registro: u16, valor: u32, bytes: u8) -> Result<(), Fallo> {
        if !self.un_byte() {
            return self.escribir(registro, valor, bytes);
        }
        let n = bytes.clamp(1, 4);
        for i in 0..n {
            let byte = valor >> (8 * u32::from(n - 1 - i));
            self.escribir(registro.wrapping_add(u16::from(i)), byte & 0xff, 1)?;
        }
        Ok(())
    }

    fn leer_valor(&mut self, registro: u16, bytes: u8) -> Result<u32, Fallo> {
        if !self.un_byte() {
            return self.leer(registro, bytes);
        }
        let mut valor = 0;
        for i in 0..bytes.clamp(1, 4) {
            valor = valor << 8 | self.leer(registro.wrapping_add(u16::from(i)), 1)?;
        }
        Ok(valor)
    }

    fn tabla(&mut self, tabla: Tabla) -> Result<(), Fallo> {
        let bytes = self.modelo.valor;
        for &(registro, valor) in tabla {
            self.escribir(registro, u32::from(valor), bytes)?;
        }
        Ok(())
    }

    fn campo(&mut self, campo: &Campo, valor: u32) -> Result<(), Fallo> {
        let v = valor.checked_shl(u32::from(campo.corrimiento)).unwrap_or(u32::MAX);
        self.escribir_valor(campo.registro, v, campo.bytes)
    }

    /// Lo que rodea a un cambio de controles en los sensores con páginas.
    fn retener(&mut self, si: bool) -> Result<(), Fallo> {
        let Some(p) = &self.modelo.paginas else { return Ok(()) };
        let (registro, pagina, retener) = (p.registro, p.control, p.retener);
        let despues = self.modelo.propio.is_some_and(|p| p.confirma_despues);
        if si {
            self.escribir(registro, u32::from(pagina), 1)?;
            if despues {
                return Ok(());
            }
        }
        self.escribir(retener, u32::from(si || despues), 1)
    }

    fn modo(&self) -> Result<&'static Modo, Fallo> {
        self.modos.get(self.elegido).copied().ok_or_else(|| Fallo::protocolo("el modo del sensor no existe"))
    }

    fn maxima(&self, modo: &Modo) -> u32 {
        modo.vts.saturating_sub(self.modelo.margen).max(self.modelo.minima)
    }

    fn a_cien_us(modo: &Modo, lineas: u32) -> i64 {
        let v = u64::from(lineas).saturating_mul(u64::from(modo.hts)).saturating_mul(10_000) / modo.tasa.max(1);
        i64::try_from(v).unwrap_or(i64::MAX).max(1)
    }

    fn a_lineas(modo: &Modo, cien_us: i64) -> u32 {
        let v = u64::try_from(cien_us).unwrap_or(0).saturating_mul(modo.tasa) / u64::from(modo.hts.max(1)) / 10_000;
        u32::try_from(v).unwrap_or(u32::MAX)
    }

    fn codigo(g: &Ganancia, valor: u32) -> u32 {
        let v = valor.max(256);
        let c = match g.curva {
            Curva::Lineal(uno) => (u64::from(v) * u64::from(uno) / 256).min(u64::from(u32::MAX)) as u32,
            Curva::Inversa(base) => base.saturating_sub((u64::from(base) * 256 / u64::from(v)) as u32),
            // La mayor que no pase de lo pedido.
            Curva::Potencias => 256 << (v / 256).ilog2().min(15),
        };
        c.clamp(g.minimo, g.maximo)
    }

    fn valor_de(g: &Ganancia, codigo: u32) -> u32 {
        match g.curva {
            Curva::Lineal(uno) => (u64::from(codigo) * 256 / u64::from(uno.max(1))).min(u64::from(u32::MAX)) as u32,
            Curva::Inversa(base) => {
                (u64::from(base) * 256 / u64::from(base.saturating_sub(codigo).max(1))).min(u64::from(u32::MAX)) as u32
            }
            Curva::Potencias => codigo,
        }
    }

    fn aplicar_exposicion(&mut self) -> Result<(), Fallo> {
        let m = self.modelo;
        let modo = self.modo()?;
        let mut lineas = self.exposicion.clamp(m.minima, self.maxima(modo));
        if let Some((registro, total)) = m.propio.and_then(|p| p.exposicion) {
            let largo = self.leer_valor(registro, 2)?;
            if largo == 0 {
                return Err(Fallo::protocolo(format!("{}: dice que su línea mide 0", m.nombre)));
            }
            let cuadro = u64::from(modo.vts.saturating_sub(m.margen).max(1));
            lineas = u32::try_from(u64::from(lineas) * u64::from(total / largo) / cuadro).unwrap_or(u32::MAX);
        }
        self.campo(&m.exposicion, lineas)
    }

    fn aplicar_ganancia(&mut self) -> Result<(), Fallo> {
        let m = self.modelo;
        let Some(g) = &m.ganancia else { return Ok(()) };
        let codigo = Self::codigo(g, self.ganancia);
        self.campo(&g.campo, codigo)?;
        for &registro in g.otros {
            self.campo(&Campo { registro, bytes: g.campo.bytes, corrimiento: g.campo.corrimiento }, codigo)?;
        }
        Ok(())
    }

    fn cargar(&mut self, modo: &'static Modo) -> Result<(), Fallo> {
        let m = self.modelo;
        if let Some((registro, espera_us)) = m.reinicio {
            self.escribir(registro, 1, 1)?;
            espera::pausa_us(espera_us);
        }
        for &(registro, valor, espera_us) in m.propio.map_or(&[][..], |p| p.secuencia) {
            self.escribir(registro, u32::from(valor), 1)?;
            espera::pausa_us(espera_us);
        }
        for &t in modo.tablas {
            self.tabla(t)?;
        }
        for &(registro, mascara, valor) in modo.bits {
            let antes = self.leer(registro, 1)? as u8;
            self.escribir(registro, u32::from(antes & !mascara | valor & mascara), 1)?;
        }
        self.retener(true)?;
        let en_blanco = m.propio.is_some_and(|p| p.cuadro_en_blanco);
        self.campo(&m.vts, if en_blanco { modo.vts.saturating_sub(modo.alto) } else { modo.vts })?;
        self.aplicar_exposicion()?;
        self.aplicar_ganancia()?;
        self.retener(false)
    }
}

impl Sensor for SensorI2c {
    fn info(&self) -> InfoSensor {
        InfoSensor {
            nombre: self.modelo.nombre.to_string(),
            ruta: self.placa.ruta.clone(),
            depende: self.placa.depende.clone(),
            puerto: self.placa.puerto,
            carriles: self.placa.carriles,
            posicion: self.placa.posicion,
            rotacion: self.placa.rotacion,
            reloj_hz: self.placa.reloj_hz,
            hid: self.placa.hid.clone(),
            clase: if self.modelo.orden == OrdenBayer::Mono { ClaseSensor::Infrarrojo } else { ClaseSensor::Color },
            modos: self
                .modos
                .iter()
                .map(|m| ModoSensor {
                    ancho: m.ancho,
                    alto: m.alto,
                    orden: self.modelo.orden,
                    bits: 10,
                    intervalo: u32::try_from(
                        u64::from(m.hts).saturating_mul(u64::from(m.vts)).saturating_mul(10_000_000) / m.tasa.max(1),
                    )
                    .unwrap_or(u32::MAX),
                    enlace_hz: m.enlace_hz,
                    carriles: m.carriles,
                })
                .collect(),
        }
    }

    /// Con la energía y el reloj ya puestos: espera y comprueba quién contesta.
    fn encender(&mut self) -> Result<(), Fallo> {
        espera::pausa_ms(10);
        if let Some(p) = &self.modelo.paginas {
            let registro = p.registro;
            self.escribir(registro, 0, 1)?;
        }
        let (registro, bytes, esperado) = self.modelo.identidad;
        let leido = self.leer_valor(registro, bytes)?;
        if leido != esperado {
            return Err(Fallo::protocolo(format!(
                "{} en {}: se identifica como {:#x} y se esperaba {:#x}",
                self.modelo.nombre, self.placa.ruta, leido, esperado
            )));
        }
        self.encendido = true;
        self.configurado = false;
        self.transmitiendo = false;
        Ok(())
    }

    fn apagar(&mut self) {
        if self.transmitiendo {
            // Si no contesta ya no transmite: la energía se corta después.
            let _ = self.transmitir(false);
        }
        self.encendido = false;
        self.configurado = false;
        self.transmitiendo = false;
    }

    fn configurar(&mut self, modo: usize) -> Result<(), Fallo> {
        if !self.encendido {
            return Err(Fallo::protocolo(format!("{}: se quiso configurar apagado", self.modelo.nombre)));
        }
        let elegido = self
            .modos
            .get(modo)
            .copied()
            .ok_or_else(|| Fallo::protocolo(format!("{}: no tiene el modo {}", self.modelo.nombre, modo)))?;
        self.elegido = modo;
        self.configurado = false;
        self.cargar(elegido)?;
        self.configurado = true;
        Ok(())
    }

    fn transmitir(&mut self, si: bool) -> Result<(), Fallo> {
        if si && !self.configurado {
            return Err(Fallo::protocolo(format!("{}: se quiso transmitir sin configurar", self.modelo.nombre)));
        }
        let tabla = if si { self.modelo.transmitir } else { self.modelo.parar };
        self.tabla(tabla)?;
        self.transmitiendo = si;
        Ok(())
    }

    fn controles(&mut self) -> Vec<InfoControl> {
        let mut a = Vec::new();
        let Ok(modo) = self.modo() else { return a };
        let maxima = Self::a_cien_us(modo, self.maxima(modo));
        a.push(InfoControl::entero(Control::Exposicion, Self::a_cien_us(modo, self.modelo.minima), maxima, 1, maxima));
        if let Some(g) = &self.modelo.ganancia {
            let minima = Self::valor_de(g, g.minimo).max(256);
            a.push(InfoControl::entero(
                Control::Ganancia,
                i64::from(minima),
                i64::from(Self::valor_de(g, g.maximo)),
                1,
                i64::from(minima),
            ));
        }
        a
    }

    fn leer_control(&mut self, control: Control) -> Result<i64, Fallo> {
        match control {
            Control::Exposicion => Ok(Self::a_cien_us(self.modo()?, self.exposicion)),
            Control::Ganancia if self.modelo.ganancia.is_some() => Ok(i64::from(self.ganancia)),
            _ => Err(Fallo::no_soportado("ese control en este sensor")),
        }
    }

    fn fijar_control(&mut self, control: Control, valor: i64) -> Result<(), Fallo> {
        match control {
            Control::Exposicion => {
                let modo = self.modo()?;
                self.exposicion = Self::a_lineas(modo, valor).clamp(self.modelo.minima, self.maxima(modo));
            }
            Control::Ganancia if self.modelo.ganancia.is_some() => {
                self.ganancia = u32::try_from(valor).unwrap_or(256).max(256);
            }
            _ => return Err(Fallo::no_soportado("ese control en este sensor")),
        }
        if !self.configurado {
            return Ok(());
        }
        self.retener(true)?;
        if control == Control::Exposicion {
            self.aplicar_exposicion()?;
        } else {
            self.aplicar_ganancia()?;
        }
        self.retener(false)
    }
}
