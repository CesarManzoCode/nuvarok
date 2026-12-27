//! Lo justo de HECI para hablar con un cliente del motor de gestión: reinicio,
//! versión, enumeración, conexión y créditos de envío y recepción.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::pci::Registros;
use controlador::{Fallo, espera};

/// Registros: ventana de escritura, control del equipo, ventana de lectura y
/// control del motor.
const ESCRIBIR: usize = 0x00;
const CONTROL: usize = 0x04;
const LEER: usize = 0x08;
const CONTROL_MOTOR: usize = 0x0c;

const INTERRUMPIR: u32 = 1 << 0;
const HAY_INTERRUPCION: u32 = 1 << 1;
const GENERAR: u32 = 1 << 2;
const LISTO: u32 = 1 << 3;
const REINICIO: u32 = 1 << 4;
/// Los bits que se borran escribiendo uno.
const CAUSAS: u32 = HAY_INTERRUPCION | 1 << 6;
const MOTOR_LISTO: u32 = 1 << 3;

/// Mensajes del propio bus (dirección 0).
const VERSION: u8 = 0x01;
const PARADA_MOTOR: u8 = 0x03;
const ENUMERAR: u8 = 0x04;
const PROPIEDADES: u8 = 0x05;
const CONECTAR: u8 = 0x06;
const DESCONECTAR: u8 = 0x07;
const CREDITO: u8 = 0x08;
const RESPUESTA: u8 = 0x80;

const COMPLETO: u32 = 1 << 31;
/// Nuestra dirección de cliente.
const EQUIPO: u8 = 1;
const PLAZO_MS: u64 = 2000;

pub struct Mei {
    r: Registros,
    /// La dirección del cliente al que se conectó.
    motor: u8,
    creditos: u32,
    /// Lo que va llegando de un mensaje partido.
    partes: Vec<u8>,
    /// Mensajes completos del cliente.
    pub llegados: VecDeque<Vec<u8>>,
    del_bus: VecDeque<Vec<u8>>,
    /// El motor cortó la conexión.
    pub cortado: bool,
}

impl Mei {
    pub fn nuevo(aparato: &Aparato) -> Result<Mei, Fallo> {
        let r = Registros::bar(aparato, 0, 0x10)?;
        Ok(Mei { r, motor: 0, creditos: 0, partes: Vec::new(), llegados: VecDeque::new(), del_bus: VecDeque::new(), cortado: false })
    }

    pub fn ausente(&self) -> bool {
        self.r.leer32(CONTROL) == u32::MAX
    }

    /// Escribe el registro de control sin borrar ninguna causa sin querer.
    fn controlar(&self, v: u32) {
        self.r.escribir32(CONTROL, v & !CAUSAS);
    }

    fn avisar_motor(&self) {
        self.controlar(self.r.leer32(CONTROL) | GENERAR);
    }

    /// Borra las causas de interrupción.
    pub fn atendida(&self) {
        let v = self.r.leer32(CONTROL);
        if v & CAUSAS != 0 {
            self.r.escribir32(CONTROL, v);
        }
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let mut v = self.r.leer32(CONTROL);
        if v & REINICIO != 0 {
            self.controlar(v & !REINICIO);
            v = self.r.leer32(CONTROL);
        }
        self.r.escribir32(CONTROL, v | INTERRUMPIR | REINICIO | GENERAR | CAUSAS);
        let _ = self.r.leer32(CONTROL);
        // Para no leer el «listo» de antes del reinicio.
        espera::pausa_ms(2);
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        while self.r.leer32(CONTROL_MOTOR) & MOTOR_LISTO == 0 {
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo("el motor de gestión no quedó listo tras reiniciar el enlace"));
            }
            espera::pausa_ms(1);
        }
        self.controlar((self.r.leer32(CONTROL) | GENERAR) & !REINICIO);
        self.controlar(self.r.leer32(CONTROL) | INTERRUMPIR | GENERAR | LISTO);
        self.motor = 0;
        self.creditos = 0;
        self.partes.clear();
        self.llegados.clear();
        self.del_bus.clear();
        self.cortado = false;
        Ok(())
    }

    /// Escribe un mensaje (cabecera y datos) cuando quepa.
    fn escribir(&mut self, cabecera: u32, datos: &[u8]) -> Result<(), Fallo> {
        let hacen_falta = 1 + datos.len().div_ceil(4) as u32;
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        loop {
            let v = self.r.leer32(CONTROL);
            let hondo = v >> 24;
            let llenos = u32::from(((v >> 16) as u8).wrapping_sub((v >> 8) as u8));
            if hondo.saturating_sub(llenos) >= hacen_falta {
                break;
            }
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo("el motor de gestión no lee lo que se le manda"));
            }
            espera::pausa_ms(1);
        }
        self.r.escribir32(ESCRIBIR, cabecera);
        for trozo in datos.chunks(4) {
            let mut p = [0u8; 4];
            p[..trozo.len()].copy_from_slice(trozo);
            self.r.escribir32(ESCRIBIR, u32::from_le_bytes(p));
        }
        self.avisar_motor();
        Ok(())
    }

    /// Los bytes que caben en un mensaje.
    fn cabida(&self) -> usize {
        ((self.r.leer32(CONTROL) >> 24).saturating_sub(1) as usize * 4).clamp(4, 508)
    }

    fn del_bus(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        self.escribir(COMPLETO | (datos.len() as u32) << 16, datos)
    }

    /// Lee todo lo que haya.
    pub fn bombear(&mut self) -> Result<(), Fallo> {
        for _ in 0..64 {
            let v = self.r.leer32(CONTROL_MOTOR);
            let llenos = ((v >> 16) as u8).wrapping_sub((v >> 8) as u8);
            if llenos == 0 {
                return Ok(());
            }
            let cabecera = self.r.leer32(LEER);
            let largo = ((cabecera >> 16) & 0x1ff) as usize;
            let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
            // El resto puede estar llegando.
            loop {
                let v = self.r.leer32(CONTROL_MOTOR);
                if usize::from(((v >> 16) as u8).wrapping_sub((v >> 8) as u8)) >= largo.div_ceil(4) {
                    break;
                }
                if Instante::ahora() >= limite {
                    return Err(Fallo::protocolo(format!("un mensaje del motor a medias ({:#010x})", cabecera)));
                }
                espera::pausa_us(10);
            }
            let mut datos = Vec::with_capacity(largo + 3);
            for _ in 0..largo.div_ceil(4) {
                datos.extend_from_slice(&self.r.leer32(LEER).to_le_bytes());
            }
            datos.truncate(largo);
            self.avisar_motor();
            let (motor, equipo) = (cabecera as u8, (cabecera >> 8) as u8);
            if motor == 0 && equipo == 0 {
                match datos.first().copied() {
                    Some(CREDITO) if datos.get(1) == Some(&self.motor) => self.creditos = self.creditos.saturating_add(1),
                    Some(PARADA_MOTOR) | Some(DESCONECTAR) => self.cortado = true,
                    _ => self.del_bus.push_back(datos),
                }
            } else if motor == self.motor && equipo == EQUIPO {
                if self.partes.len().saturating_add(datos.len()) > 0x1_0000 {
                    self.partes.clear();
                    return Err(Fallo::protocolo("un mensaje del motor sin final"));
                }
                self.partes.extend_from_slice(&datos);
                if cabecera & COMPLETO != 0 {
                    self.llegados.push_back(core::mem::take(&mut self.partes));
                    // Se puede mandar el siguiente.
                    self.dar_credito()?;
                }
            }
        }
        Ok(())
    }

    fn dar_credito(&mut self) -> Result<(), Fallo> {
        let m = [CREDITO, self.motor, EQUIPO, 0, 0, 0, 0, 0];
        self.del_bus(&m)
    }

    /// Espera la respuesta del bus a `orden`.
    fn respuesta(&mut self, orden: u8) -> Result<Vec<u8>, Fallo> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        loop {
            self.bombear()?;
            while let Some(m) = self.del_bus.pop_front() {
                if m.first() == Some(&(orden | RESPUESTA)) {
                    return Ok(m);
                }
            }
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo(format!("el motor no contestó a la orden {} del bus", orden)));
            }
            espera::pausa_ms(1);
        }
    }

    /// Reinicia el enlace y se conecta al cliente `uuid`.
    pub fn conectar(&mut self, uuid: &[u8; 16]) -> Result<(), Fallo> {
        self.reiniciar()?;
        let (mut menor, mut mayor) = (2u8, 2u8);
        for _ in 0..2 {
            self.del_bus(&[VERSION, 0, menor, mayor])?;
            let r = self.respuesta(VERSION)?;
            if r.get(1).is_some_and(|&v| v != 0) {
                break;
            }
            // La suya.
            (menor, mayor) = (r.get(2).copied().unwrap_or(0), r.get(3).copied().unwrap_or(1));
        }
        self.del_bus(&[ENUMERAR, 0, 0, 0])?;
        let hay = self.respuesta(ENUMERAR)?;
        let mapa = hay.get(4..36).ok_or_else(|| Fallo::protocolo("una enumeración del motor incompleta"))?.to_vec();
        for direccion in 1..=255u8 {
            if mapa.get(usize::from(direccion / 8)).is_none_or(|b| b & 1 << (direccion % 8) == 0) {
                continue;
            }
            self.del_bus(&[PROPIEDADES, direccion, 0, 0])?;
            let p = self.respuesta(PROPIEDADES)?;
            if p.get(2) != Some(&0) || p.get(4..20) != Some(uuid.as_slice()) {
                continue;
            }
            self.motor = direccion;
            self.del_bus(&[CONECTAR, direccion, EQUIPO, 0])?;
            let c = self.respuesta(CONECTAR)?;
            return match c.get(3) {
                Some(&0) => self.dar_credito(),
                estado => Err(Fallo::protocolo(format!("el motor no dejó conectar: estado {:?}", estado))),
            };
        }
        Err(Fallo::no_soportado("el motor de gestión no tiene un cliente táctil"))
    }

    /// Manda un mensaje al cliente, partido si hace falta.
    pub fn mandar(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_MS));
        while self.creditos == 0 {
            self.bombear()?;
            if self.creditos == 0 && Instante::ahora() >= limite {
                return Err(Fallo::protocolo("el motor no da paso para mandarle"));
            }
            espera::pausa_us(100);
        }
        self.creditos -= 1;
        let cabida = self.cabida();
        let mut resto = datos;
        loop {
            let n = resto.len().min(cabida);
            let (trozo, sigue) = resto.split_at(n);
            let fin = if sigue.is_empty() { COMPLETO } else { 0 };
            self.escribir(u32::from(self.motor) | u32::from(EQUIPO) << 8 | (n as u32) << 16 | fin, trozo)?;
            resto = sigue;
            if resto.is_empty() {
                return Ok(());
            }
        }
    }
}
