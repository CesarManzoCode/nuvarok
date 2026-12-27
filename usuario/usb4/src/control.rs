//! Los paquetes de control: leer y escribir los espacios de configuración, y
//! apartar lo que llega sin haberlo pedido.
//!
//! Un pedido espera su respuesta aquí mismo, con plazo y reintentos. Mientras
//! tanto siguen llegando avisos de conexión, mensajes de otros equipos y del
//! firmware: se confirman al momento, porque el que avisa repite hasta que se le
//! contesta, y quedan en una cola para después.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::hilo;
use biblioteca::tiempo::monotonico;
use controlador::familias::thunderbolt::{ControladorThunderbolt, TRAMA_CONTROL_MAXIMA};
use controlador::{Causa, Fallo};

use crate::crc::crc32c;
use crate::registros::Espacio;

/// Quien tiene el controlador del NHI: el servicio lo guarda con el módulo que
/// lo trajo y aquí solo se usa.
pub trait Portador: Send {
    fn nhi(&mut self) -> &mut dyn ControladorThunderbolt;
}

impl Portador for Box<dyn ControladorThunderbolt> {
    fn nhi(&mut self) -> &mut dyn ControladorThunderbolt {
        &mut **self
    }
}

/// Clases de paquete.
pub mod clase {
    pub const LEER: u8 = 1;
    pub const ESCRIBIR: u8 = 2;
    pub const ERROR: u8 = 3;
    pub const ENTERADO: u8 = 4;
    pub const EVENTO: u8 = 5;
    pub const EQUIPO_PEDIDO: u8 = 6;
    pub const EQUIPO_RESPUESTA: u8 = 7;
    pub const REINICIAR: u8 = 9;
    pub const FIRMWARE_EVENTO: u8 = 10;
    pub const FIRMWARE_PEDIDO: u8 = 11;
    pub const FIRMWARE_RESPUESTA: u8 = 12;
}

/// Errores que contesta o avisa un enrutador.
pub mod error {
    pub const NO_CONECTADO: u8 = 0;
    pub const ENLACE: u8 = 1;
    pub const ESPACIO_INVALIDO: u8 = 2;
    pub const NO_HAY_PUERTO: u8 = 4;
    pub const CONEXION_ENTERADO: u8 = 7;
    pub const RUTA_EN_CIRCULO: u8 = 8;
    pub const HEC: u8 = 12;
    pub const CONTROL_DE_FLUJO: u8 = 13;
    pub const CERRADO: u8 = 15;
    pub const DP_ANCHO: u8 = 32;
    /// Del 32 a este son avisos, no respuestas.
    pub const ULTIMO_AVISO: u8 = 39;

    pub const fn nombre(e: u8) -> &'static str {
        match e {
            NO_CONECTADO => "el puerto no está conectado",
            ENLACE => "error del enlace",
            ESPACIO_INVALIDO => "ese espacio de configuración no existe o el acceso se sale",
            NO_HAY_PUERTO => "ese adaptador no existe",
            CONEXION_ENTERADO => "confirmación de conexión",
            RUTA_EN_CIRCULO => "la ruta da vueltas",
            HEC => "error de cabecera",
            CONTROL_DE_FLUJO => "error de control de flujo",
            CERRADO => "el puerto está cerrado",
            DP_ANCHO => "pedido de ancho de banda DisplayPort",
            33 => "ROP completada",
            34 => "POP completada",
            35 => "PCIe pide despertar",
            36 => "cambió la conexión DisplayPort",
            37 => "se encontró un DPTX",
            38 => "el enlace se recupera",
            39 => "enlace asimétrico",
            _ => "error sin nombre",
        }
    }
}

/// Palabras de datos en un paquete como mucho.
pub const PALABRAS: usize = 60;
/// Veces que se repite un pedido sin respuesta.
const INTENTOS: u32 = 4;
/// Lo que se guarda sin atender; más allá se pierde lo más viejo y se dice.
const PENDIENTES: usize = 256;

/// Un paquete recibido, sin su CRC y con las palabras ya en su orden.
#[derive(Clone, Debug)]
pub struct Paquete {
    pub clase: u8,
    pub palabras: Vec<u32>,
}

impl Paquete {
    pub fn palabra(&self, n: usize) -> u32 {
        self.palabras.get(n).copied().unwrap_or(0)
    }

    /// La ruta del encabezado, sin el bit que marca las respuestas.
    pub fn ruta(&self) -> u64 {
        self.ruta_en(0)
    }

    /// Una ruta en medio de un paquete: palabra alta y palabra baja.
    pub fn ruta_en(&self, n: usize) -> u64 {
        u64::from(self.palabra(n) & 0x003F_FFFF) << 32 | u64::from(self.palabra(n + 1))
    }
}

/// Algo que llegó sin haberlo pedido.
#[derive(Clone, Debug)]
pub enum Suceso {
    /// Se conectó (o se quitó) algo en el puerto de un enrutador.
    Conexion { ruta: u64, puerto: u8, quitado: bool },
    /// Un adaptador DP de entrada pide cambiar su ancho de banda.
    AnchoDp { ruta: u64, puerto: u8 },
    /// Otro aviso, ya confirmado: solo para mostrarlo.
    Aviso { ruta: u64, puerto: u8, codigo: u8 },
    Equipo(Paquete),
    Firmware(Paquete),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cuentas {
    pub pedidos: u64,
    pub repetidos: u64,
    pub vencidos: u64,
    pub rotos: u64,
    pub perdidos: u64,
}

pub struct Control {
    portador: Box<dyn Portador>,
    pendientes: VecDeque<Suceso>,
    /// Lo que se espera a una respuesta.
    pub plazo_ms: u64,
    /// Secuencia del primer intento.
    pub secuencia: u32,
    pub cuentas: Cuentas,
}

/// Cuánto tiempo pasó desde `inicio` (de `monotonico`), en milisegundos.
pub fn pasados_ms(inicio: i64) -> u64 {
    u64::try_from(monotonico().saturating_sub(inicio)).unwrap_or(0) / 1_000_000
}

impl Control {
    pub fn nuevo(portador: Box<dyn Portador>) -> Control {
        Control { portador, pendientes: VecDeque::new(), plazo_ms: 100, secuencia: 0, cuentas: Cuentas::default() }
    }

    pub fn nhi(&mut self) -> &mut dyn ControladorThunderbolt {
        self.portador.nhi()
    }

    pub fn enviar(&mut self, clase: u8, palabras: &[u32]) -> Result<(), Fallo> {
        let largo = palabras.len() * 4;
        if largo + 4 > TRAMA_CONTROL_MAXIMA {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un paquete de control de {} bytes no cabe", largo)));
        }
        let mut trama = Vec::with_capacity(largo + 4);
        for p in palabras {
            trama.extend_from_slice(&p.to_be_bytes());
        }
        let suma = crc32c(&trama);
        trama.extend_from_slice(&suma.to_be_bytes());
        self.portador.nhi().control_enviar(clase, &trama)
    }

    /// La siguiente trama válida que ya llegó.
    fn recoger(&mut self) -> Option<Paquete> {
        loop {
            let trama = self.portador.nhi().control_recibir()?;
            let n = trama.datos.len();
            if n < 12 || !n.is_multiple_of(4) || n > TRAMA_CONTROL_MAXIMA {
                self.cuentas.rotos = self.cuentas.rotos.wrapping_add(1);
                continue;
            }
            let (cuerpo, suma) = trama.datos.split_at(n - 4);
            if suma != crc32c(cuerpo).to_be_bytes() {
                self.cuentas.rotos = self.cuentas.rotos.wrapping_add(1);
                continue;
            }
            let palabras = cuerpo.chunks_exact(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).collect();
            return Some(Paquete { clase: trama.tipo, palabras });
        }
    }

    /// Confirma y aparta un paquete que nadie esperaba.
    fn apartar(&mut self, p: Paquete) {
        let ruta = p.ruta();
        let dato = p.palabra(2);
        let suceso = match p.clase {
            clase::EVENTO => {
                let (puerto, quitado) = ((dato & 0x3F) as u8, dato >> 31 != 0);
                self.confirmar_conexion(ruta, puerto, quitado);
                Suceso::Conexion { ruta, puerto, quitado }
            }
            clase::ERROR => {
                let (codigo, puerto) = (dato as u8, (dato >> 8 & 0x3F) as u8);
                match codigo {
                    error::ENLACE | error::HEC | error::CONTROL_DE_FLUJO | error::DP_ANCHO..=error::ULTIMO_AVISO => {
                        let _ = self.enviar(clase::ENTERADO, &cabecera(ruta));
                        if codigo == error::DP_ANCHO {
                            Suceso::AnchoDp { ruta, puerto }
                        } else {
                            Suceso::Aviso { ruta, puerto, codigo }
                        }
                    }
                    // La respuesta de un pedido que ya venció.
                    _ => return,
                }
            }
            clase::EQUIPO_PEDIDO | clase::EQUIPO_RESPUESTA => Suceso::Equipo(p),
            clase::FIRMWARE_EVENTO => Suceso::Firmware(p),
            _ => return,
        };
        if self.pendientes.len() >= PENDIENTES {
            self.pendientes.pop_front();
            self.cuentas.perdidos = self.cuentas.perdidos.wrapping_add(1);
        }
        self.pendientes.push_back(suceso);
    }

    fn confirmar_conexion(&mut self, ruta: u64, puerto: u8, quitado: bool) {
        let sentido = if quitado { 3u32 } else { 2 };
        let [alta, baja] = cabecera(ruta);
        let _ = self.enviar(
            clase::ERROR,
            &[alta, baja, u32::from(error::CONEXION_ENTERADO) | u32::from(puerto) << 8 | sentido << 30],
        );
    }

    /// Lo siguiente que llegó sin pedirlo.
    pub fn suceso(&mut self) -> Option<Suceso> {
        while let Some(p) = self.recoger() {
            self.apartar(p);
        }
        self.pendientes.pop_front()
    }

    pub fn hay_sucesos(&self) -> bool {
        !self.pendientes.is_empty()
    }

    /// Olvida lo pendiente (al dormir: ya no vale).
    pub fn olvidar(&mut self) {
        while self.recoger().is_some() {}
        self.pendientes.clear();
    }

    /// Espera hasta `plazo_ms` a que `mira` reconozca un paquete como suyo. Lo
    /// que no reconoce se aparta.
    pub fn esperar<T>(&mut self, plazo_ms: u64, mut mira: impl FnMut(&Paquete) -> Option<T>) -> Option<T> {
        let inicio = monotonico();
        let mut pausa_ns = 5_000u64;
        loop {
            while let Some(p) = self.recoger() {
                if let Some(r) = mira(&p) {
                    return Some(r);
                }
                self.apartar(p);
            }
            if pasados_ms(inicio) >= plazo_ms {
                return None;
            }
            hilo::dormir_ns(pausa_ns);
            pausa_ns = (pausa_ns * 2).min(200_000);
        }
    }

    /// Un pedido de configuración con sus reintentos. `Ok` trae las palabras que
    /// siguen al encabezado.
    fn configurar(&mut self, clase: u8, ruta: u64, direccion: u32, datos: &[u32], largo: usize) -> Result<Vec<u32>, Fallo> {
        self.cuentas.pedidos = self.cuentas.pedidos.wrapping_add(1);
        for intento in 0..INTENTOS {
            if intento != 0 {
                self.cuentas.repetidos = self.cuentas.repetidos.wrapping_add(1);
                hilo::dormir_ns(50_000);
            }
            // La secuencia distingue la respuesta de cada intento.
            let direccion = direccion | (self.secuencia.wrapping_add(intento) & 3) << 27;
            let [alta, baja] = cabecera(ruta);
            let mut palabras = alloc::vec![alta, baja, direccion];
            palabras.extend_from_slice(datos);
            self.enviar(clase, &palabras)?;
            let respuesta = self.esperar(self.plazo_ms, |p| {
                if p.ruta() != ruta {
                    return None;
                }
                if p.clase == self::clase::ERROR {
                    let codigo = p.palabra(2) as u8;
                    return match codigo {
                        error::ENLACE | error::HEC | error::CONTROL_DE_FLUJO | error::DP_ANCHO..=error::ULTIMO_AVISO => None,
                        _ => Some(Err(codigo)),
                    };
                }
                // El puerto que contesta es el de subida del enrutador: no se compara.
                const SIN_PUERTO: u32 = !(0x3F << 19);
                (p.clase == clase && p.palabra(2) & SIN_PUERTO == direccion & SIN_PUERTO && p.palabras.len() >= 3 + largo)
                    .then(|| Ok(p.palabras.clone()))
            });
            match respuesta {
                Some(Ok(mut p)) => {
                    p.drain(..2);
                    return Ok(p);
                }
                Some(Err(codigo)) => return Err(fallo_de(codigo)),
                None => {}
            }
            if self.nhi().ausente() {
                return Err(Fallo::ausente("el NHI durante un pedido de configuración"));
            }
        }
        self.cuentas.vencidos = self.cuentas.vencidos.wrapping_add(1);
        Err(Fallo::plazo("la respuesta del enrutador"))
    }

    pub fn leer(&mut self, ruta: u64, puerto: u8, espacio: Espacio, desde: u32, destino: &mut [u32]) -> Result<(), Fallo> {
        let mut hecho = 0usize;
        for trozo in destino.chunks_mut(PALABRAS) {
            let desde = desde + hecho as u32;
            let direccion = direccion(puerto, espacio, desde, trozo.len())?;
            let leido = self
                .configurar(clase::LEER, ruta, direccion, &[], trozo.len())
                .map_err(|f| situar(f, "leer", ruta, puerto, espacio, desde))?;
            for (d, v) in trozo.iter_mut().zip(leido.iter().skip(1)) {
                *d = *v;
            }
            hecho += trozo.len();
        }
        Ok(())
    }

    pub fn escribir(&mut self, ruta: u64, puerto: u8, espacio: Espacio, desde: u32, datos: &[u32]) -> Result<(), Fallo> {
        let mut hecho = 0usize;
        for trozo in datos.chunks(PALABRAS) {
            let desde = desde + hecho as u32;
            let direccion = direccion(puerto, espacio, desde, trozo.len())?;
            self.configurar(clase::ESCRIBIR, ruta, direccion, trozo, 0)
                .map_err(|f| situar(f, "escribir", ruta, puerto, espacio, desde))?;
            hecho += trozo.len();
        }
        Ok(())
    }

    /// El puerto por el que contesta el enrutador de `ruta`: el de subida. Sirve
    /// también para saber si sigue ahí.
    pub fn puerto_de_subida(&mut self, ruta: u64) -> Result<u8, Fallo> {
        let direccion = direccion(0, Espacio::Enrutador, 0, 1)?;
        let leido = self
            .configurar(clase::LEER, ruta, direccion, &[], 1)
            .map_err(|f| situar(f, "leer", ruta, 0, Espacio::Enrutador, 0))?;
        Ok((leido.first().copied().unwrap_or(0) >> 19 & 0x3F) as u8)
    }

    /// Reinicia un enrutador Thunderbolt 1, que tiene un paquete para eso.
    pub fn reiniciar_enrutador(&mut self, ruta: u64) -> Result<(), Fallo> {
        self.enviar(clase::REINICIAR, &cabecera(ruta))?;
        self.esperar(self.plazo_ms, |p| {
            (p.ruta() == ruta && matches!(p.clase, clase::REINICIAR | clase::ERROR)).then_some(p.clase)
        })
        .ok_or_else(|| Fallo::plazo("el reinicio del enrutador"))
        .and_then(|c| if c == clase::REINICIAR { Ok(()) } else { Err(Fallo::protocolo("el enrutador rechazó el reinicio")) })
    }
}

/// Las dos primeras palabras de cualquier paquete.
pub fn cabecera(ruta: u64) -> [u32; 2] {
    [(ruta >> 32) as u32 & 0x003F_FFFF, ruta as u32]
}

fn direccion(puerto: u8, espacio: Espacio, desde: u32, largo: usize) -> Result<u32, Fallo> {
    if desde + largo as u32 > 0x2000 || puerto > 0x3F || largo > PALABRAS {
        return Err(Fallo::nuevo(
            Causa::Argumento,
            format!("la dirección {:#x}+{} del puerto {} no cabe en un pedido", desde, largo, puerto),
        ));
    }
    Ok(desde | (largo as u32) << 13 | u32::from(puerto) << 19 | (espacio as u32) << 25)
}

fn fallo_de(codigo: u8) -> Fallo {
    let causa = match codigo {
        error::NO_CONECTADO => Causa::Ausente,
        error::ESPACIO_INVALIDO | error::NO_HAY_PUERTO => Causa::NoSoportado,
        error::CERRADO => Causa::Rechazado,
        _ => Causa::Protocolo,
    };
    Fallo::nuevo(causa, format!("{} (error {})", error::nombre(codigo), codigo))
}

fn situar(f: Fallo, que: &str, ruta: u64, puerto: u8, espacio: Espacio, desde: u32) -> Fallo {
    let donde: String = format!("{} {:?} {:#x} del puerto {} en la ruta {:x}", que, espacio, desde, puerto, ruta);
    f.en(&donde)
}
