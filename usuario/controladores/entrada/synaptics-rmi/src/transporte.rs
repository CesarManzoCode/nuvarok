//! Cómo se leen y escriben los registros RMI: por I²C (con páginas), por SMBus
//! (con la tabla de correspondencias) y por informes HID sobre USB.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;

use biblioteca::sinc::Mutex;
use controlador::buses::i2c::AparatoI2c;
use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::{Avisos, Fallo};
use hid::{Descriptor, TipoInforme};
use tactil::{AVISO, Linea};

const PLAZO_MS: u32 = 100;
const PAGINA: u8 = 0xff;
const TROZO_SMBUS: usize = 32;
/// La tabla de SMBus se escribe en las órdenes 0x80 + entrada.
const TABLA_SMBUS: u8 = 0x80;

const ESCRIBIR: u8 = 0x09;
const PEDIR: u8 = 0x0a;
const DATOS: u8 = 0x0b;
const ATENCION: u8 = 0x0c;
const MODO: u8 = 0x0f;
const CON_AVISOS: u8 = 1;
const DESCRIPTOR_HID: u8 = 0x21;
const DESCRIPTOR_INFORMES: u8 = 0x22;
const CLASE_HID: u8 = 3;

pub struct I2c {
    pub aparato: Box<dyn AparatoI2c>,
    pagina: Option<u8>,
}

pub struct Smbus {
    pub aparato: Box<dyn AparatoI2c>,
    /// Qué (registro, largo, escritura) ocupa cada una de las ocho entradas.
    tabla: [Option<(u16, u8, bool)>; 8],
    siguiente: usize,
}

pub struct Usb {
    aparato: Box<dyn AparatoUsb>,
    interfaz: u8,
    entrada: u8,
    salida: Option<u8>,
    largo_entrada: usize,
    largo_salida: usize,
    /// Lo que se pide de una vez: paquetes enteros.
    pedido: usize,
    pagina: Option<u8>,
    avisos: Mutex<Option<Avisos>>,
    en_vuelo: Mutex<Option<u64>>,
}

pub enum Bus {
    I2c(I2c),
    Smbus(Smbus),
    Usb(Usb),
}

impl Bus {
    pub fn i2c(aparato: Box<dyn AparatoI2c>) -> Bus {
        Bus::I2c(I2c { aparato, pagina: None })
    }

    pub fn smbus(aparato: Box<dyn AparatoI2c>) -> Bus {
        Bus::Smbus(Smbus { aparato, tabla: [None; 8], siguiente: 0 })
    }

    /// Olvida lo que se sabía del chip (tras reiniciarlo o dormir).
    pub fn olvidar(&mut self) {
        match self {
            Bus::I2c(b) => b.pagina = None,
            Bus::Smbus(b) => (b.tabla, b.siguiente) = ([None; 8], 0),
            Bus::Usb(b) => b.pagina = None,
        }
    }

    pub fn leer(&mut self, donde: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        match self {
            Bus::I2c(b) => {
                b.paginar(donde)?;
                b.aparato.pedir(&[donde as u8], destino, PLAZO_MS)
            }
            Bus::Smbus(b) => {
                let mut donde = donde;
                for trozo in destino.chunks_mut(TROZO_SMBUS) {
                    let orden = b.entrada(donde, trozo.len() as u8, false)?;
                    let v = b.aparato.leer_bloque(orden, PLAZO_MS)?;
                    if v.len() < trozo.len() {
                        return Err(Fallo::protocolo(format!("RMI por SMBus: {} bytes de {}", v.len(), trozo.len())));
                    }
                    trozo.copy_from_slice(&v[..trozo.len()]);
                    donde = donde.wrapping_add(TROZO_SMBUS as u16);
                }
                Ok(())
            }
            Bus::Usb(b) => b.leer(donde, destino),
        }
    }

    pub fn escribir(&mut self, donde: u16, datos: &[u8]) -> Result<(), Fallo> {
        match self {
            Bus::I2c(b) => {
                b.paginar(donde)?;
                let mut t = vec![donde as u8];
                t.extend_from_slice(datos);
                b.aparato.escribir(&t, PLAZO_MS)
            }
            Bus::Smbus(b) => {
                let mut donde = donde;
                for trozo in datos.chunks(TROZO_SMBUS) {
                    let orden = b.entrada(donde, trozo.len() as u8, true)?;
                    let mut t = vec![orden, trozo.len() as u8];
                    t.extend_from_slice(trozo);
                    b.aparato.escribir(&t, PLAZO_MS)?;
                    donde = donde.wrapping_add(trozo.len() as u16);
                }
                Ok(())
            }
            Bus::Usb(b) => b.escribir_registros(donde, datos),
        }
    }
}

impl I2c {
    fn paginar(&mut self, donde: u16) -> Result<(), Fallo> {
        let pagina = (donde >> 8) as u8;
        if self.pagina != Some(pagina) {
            self.aparato.escribir(&[PAGINA, pagina], PLAZO_MS)?;
            self.pagina = Some(pagina);
        }
        Ok(())
    }
}

impl Smbus {
    /// La orden SMBus que da acceso a `largo` bytes desde `donde`.
    fn entrada(&mut self, donde: u16, largo: u8, escritura: bool) -> Result<u8, Fallo> {
        let quiero = Some((donde, if escritura { 0 } else { largo }, escritura));
        if let Some(i) = self.tabla.iter().position(|e| *e == quiero) {
            return Ok(i as u8);
        }
        let i = self.siguiente;
        self.siguiente = (i + 1) % self.tabla.len();
        let [bajo, alto] = donde.to_le_bytes();
        let cuenta = if escritura { 0 } else { largo };
        let fila = [TABLA_SMBUS + i as u8, 4, bajo, alto, cuenta, u8::from(escritura)];
        self.tabla[i] = None;
        self.aparato.escribir(&fila, PLAZO_MS)?;
        self.tabla[i] = quiero;
        Ok(i as u8)
    }
}

impl Usb {
    pub fn abrir(mut aparato: Box<dyn AparatoUsb>) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let mut fallo = Fallo::no_soportado("el aparato no tiene ninguna interfaz HID con los informes de RMI");
        for i in interfaces.iter().filter(|i| i.clase == CLASE_HID) {
            let Some(entrada) = i.punto(TipoPunto::Interrupcion, true) else { continue };
            // Cuánto mide el descriptor de informes lo dice el descriptor HID.
            let largo = i.descriptores().find(|d| d.get(1) == Some(&DESCRIPTOR_HID) && d.get(6) == Some(&DESCRIPTOR_INFORMES));
            let Some(&[bajo, alto]) = largo.and_then(|d| d.get(7..9)) else { continue };
            aparato.tomar_interfaz(i.numero)?;
            let mut bytes = vec![0u8; usize::from(u16::from_le_bytes([bajo, alto]))];
            let pedido = Pedido {
                tipo: tipo::ESTANDAR | tipo::INTERFAZ,
                pedido: 0x06,
                valor: u16::from(DESCRIPTOR_INFORMES) << 8,
                indice: u16::from(i.numero),
            };
            let leidos = aparato.control_entrada(pedido, &mut bytes, PLAZO_MS)?;
            bytes.truncate(leidos);
            let d = match Descriptor::analizar(&bytes) {
                Ok(d) => d,
                Err(f) => {
                    fallo = f;
                    continue;
                }
            };
            let (Some(entra), Some(sale)) = (d.largo(TipoInforme::Entrada, DATOS), d.largo(TipoInforme::Salida, ESCRIBIR)) else {
                continue;
            };
            let paquete = usize::from(entrada.paquete_maximo).max(1);
            let mayor = d.mayor(TipoInforme::Entrada).max(entra + 1);
            if entra < 2 || sale < 5 {
                return Err(Fallo::protocolo(format!("informes de RMI demasiado cortos: {} y {}", entra, sale)));
            }
            return Ok(Usb {
                interfaz: i.numero,
                entrada: entrada.direccion,
                salida: i.punto(TipoPunto::Interrupcion, false).map(|p| p.direccion),
                largo_entrada: entra + 1,
                largo_salida: sale + 1,
                pedido: mayor.div_ceil(paquete) * paquete,
                pagina: None,
                avisos: Mutex::new(None),
                en_vuelo: Mutex::new(None),
                aparato,
            });
        }
        Err(fallo)
    }

    pub fn ruta(&self) -> String {
        self.aparato.ruta()
    }

    pub fn identidad(&self) -> (u16, u16) {
        (self.aparato.fabricante(), self.aparato.producto())
    }

    fn informe(&self, tipo_de: u8, datos: &[u8]) -> Result<(), Fallo> {
        let pedido = Pedido {
            tipo: tipo::CLASE | tipo::INTERFAZ,
            pedido: 0x09,
            valor: u16::from(tipo_de) << 8 | u16::from(datos[0]),
            indice: u16::from(self.interfaz),
        };
        self.aparato.control_salida(pedido, datos, PLAZO_MS)
    }

    fn mandar(&self, cabecera: &[u8]) -> Result<(), Fallo> {
        if cabecera.len() > self.largo_salida {
            return Err(Fallo::protocolo(String::from("escritura de RMI más larga que su informe")));
        }
        let mut t = vec![0u8; self.largo_salida];
        t[..cabecera.len()].copy_from_slice(cabecera);
        match self.salida {
            Some(punto) => self.aparato.escribir(punto, &t, PLAZO_MS),
            None => self.informe(2, &t),
        }
    }

    /// El modo en que contesta a RMI y avisa con sus informes.
    pub fn poner_modo(&self) -> Result<(), Fallo> {
        self.informe(3, &[MODO, CON_AVISOS])
    }

    fn paginar(&mut self, donde: u16) -> Result<(), Fallo> {
        let pagina = (donde >> 8) as u8;
        if self.pagina != Some(pagina) {
            self.mandar(&[ESCRIBIR, 1, PAGINA, 0, pagina])?;
            self.pagina = Some(pagina);
        }
        Ok(())
    }

    fn escribir_registros(&mut self, donde: u16, datos: &[u8]) -> Result<(), Fallo> {
        self.paginar(donde)?;
        let [bajo, alto] = donde.to_le_bytes();
        let mut t = vec![ESCRIBIR, datos.len() as u8, bajo, alto];
        t.extend_from_slice(datos);
        self.mandar(&t)
    }

    fn leer(&mut self, donde: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.paginar(donde)?;
        let [bajo, alto] = donde.to_le_bytes();
        let [n0, n1] = (destino.len() as u16).to_le_bytes();
        self.mandar(&[PEDIR, 0, bajo, alto, n0, n1])?;
        let mut b = vec![0u8; self.pedido];
        let mut leidos = 0;
        // Entre las respuestas pueden colarse informes de atención.
        for _ in 0..destino.len() + 16 {
            if leidos >= destino.len() {
                return Ok(());
            }
            let n = self.aparato.leer(self.entrada, &mut b, PLAZO_MS)?;
            if n < 2 || b[0] != DATOS {
                continue;
            }
            let trae = usize::from(b[1]).min(n.min(self.largo_entrada).saturating_sub(2)).min(destino.len() - leidos);
            if trae == 0 {
                return Err(Fallo::protocolo(String::from("respuesta de RMI vacía")));
            }
            destino[leidos..leidos + trae].copy_from_slice(&b[2..2 + trae]);
            leidos += trae;
        }
        if leidos >= destino.len() { Ok(()) } else { Err(Fallo::plazo("la respuesta de una lectura de RMI")) }
    }

    fn encolar(&self) -> Result<(), Fallo> {
        let avisos = self.avisos.tomar();
        let Some(a) = avisos.as_ref() else { return Ok(()) };
        let mut en_vuelo = self.en_vuelo.tomar();
        if en_vuelo.is_none() {
            *en_vuelo = Some(self.aparato.encolar(self.entrada, Transferencia::Leer(self.pedido), a, AVISO)?);
        }
        Ok(())
    }

    /// Recoge la transferencia que avisó. `true` si era un informe de atención.
    pub fn atencion(&mut self) -> Result<bool, Fallo> {
        let Some(id) = self.en_vuelo.tomar().take() else { return Ok(false) };
        let t = self.aparato.recoger(id)?;
        Ok(t.largo >= 2 && t.datos.first() == Some(&ATENCION))
    }

    pub fn dormir(&mut self) -> Result<(), Fallo> {
        if let Some(id) = self.en_vuelo.tomar().take() {
            self.aparato.cancelar(self.entrada)?;
            // Termina con fallo; solo hay que soltarla.
            let _ = self.aparato.recoger(id);
        }
        self.aparato.suspender(false)
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        self.pagina = None;
        self.aparato.reanudar()
    }

    pub fn ausente(&self) -> bool {
        self.aparato.ausente()
    }
}

/// La interrupción del bus: en USB es tener pedida la entrada.
impl Linea for Bus {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        match self {
            Bus::I2c(b) => b.aparato.vincular_interrupcion(avisos, AVISO),
            Bus::Smbus(b) => b.aparato.vincular_interrupcion(avisos, AVISO),
            Bus::Usb(b) => {
                *b.avisos.tomar() = Some(avisos.duplicar()?);
                b.encolar()
            }
        }
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        match self {
            Bus::I2c(b) => b.aparato.confirmar_interrupcion(),
            Bus::Smbus(b) => b.aparato.confirmar_interrupcion(),
            Bus::Usb(b) => b.encolar(),
        }
    }
}

/// Las rutas de los nodos ACPI, para los buses I²C.
pub fn ruta_i2c(aparato: &dyn AparatoI2c, nombre: String) -> String {
    aparato.acpi().map_or(nombre, |a| a.ruta())
}

