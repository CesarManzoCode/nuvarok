//! HID sobre USB (HID 1.11): el descriptor por control, los informes de entrada
//! por el punto de interrupción y lo demás por los pedidos de clase.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, Transferencia, tipo};
use controlador::familias::entrada::{Conexion, ControladorEntrada, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo};

use crate::controlador_hid::{ControladorHid, Llegada, Transporte};
use crate::descriptor::TipoInforme;
use crate::interprete::Datos;
use crate::rarezas::Validez;

/// Clase de interfaz de HID.
pub const CLASE: u8 = 0x03;

const AVISO_ENTRADA: u32 = 1;
const AVISO_RETIRO: u32 = 2;

const PEDIR_DESCRIPTOR: u8 = 0x06;
const DESCRIPTOR_HID: u8 = 0x21;
const DESCRIPTOR_INFORMES: u8 = 0x22;
const GET_REPORT: u8 = 0x01;
const SET_REPORT: u8 = 0x09;
const SET_IDLE: u8 = 0x0a;
const SET_PROTOCOL: u8 = 0x0b;

const PLAZO_MS: u32 = 1000;
/// Errores seguidos en la entrada antes de dejar de insistir un rato.
const MAX_ERRORES: u32 = 8;
const DESCANSO: Duracion = Duracion::desde_s(1);

pub struct Usb {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    interfaz: u8,
    entrada: u8,
    paquete: usize,
    salida: Option<u8>,
    /// Bytes que se piden de cada vez.
    largo: usize,
    en_vuelo: Option<u64>,
    errores: u32,
    reintento: Option<Instante>,
    suspendido: bool,
    ausente: bool,
}

/// Abre la primera interfaz del aparato (la que eligió la regla) y arranca el
/// controlador HID sobre ella. Es el `iniciar` de los módulos HID por USB.
pub fn arrancar(
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    validez: Validez,
) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let interfaces = aparato.interfaces();
    let Some(i) = interfaces.first().filter(|i| i.clase == CLASE) else {
        return Err(Fallo::no_soportado("la interfaz que se entregó no es HID"));
    };
    let (subclase, protocolo) = (i.subclase, i.protocolo);
    let largo_descriptor = largo_del_descriptor(i)?;
    let usb = Usb::abrir(aparato, avisos)?;
    let descriptor = usb.descriptor(largo_descriptor)?;

    // Que no repita informes iguales; muchos lo rechazan y no importa.
    let _ = usb.clase(SET_IDLE, 0, &[]);
    // Un aparato de arranque (subclase 1) puede venir en el protocolo corto.
    if subclase == 1
        && let Err(f) = usb.clase(SET_PROTOCOL, 1, &[])
    {
        return Err(f.en(&format!("pasar al protocolo de informes (protocolo de arranque {})", protocolo)));
    }

    let datos = Datos { validez, ..usb.datos() };
    ControladorHid::arrancar(usb, &descriptor, datos, diario)
}

/// El largo del descriptor de informes, según el descriptor HID de la interfaz
/// (6.2.1).
fn largo_del_descriptor(i: &Interfaz) -> Result<usize, Fallo> {
    for d in i.descriptores() {
        if d.get(1) != Some(&DESCRIPTOR_HID) {
            continue;
        }
        let cuantos = usize::from(d.get(5).copied().unwrap_or(0));
        for n in 0..cuantos {
            if let Some(&[t, bajo, alto]) = d.get(6 + 3 * n..9 + 3 * n)
                && t == DESCRIPTOR_INFORMES
            {
                let largo = usize::from(u16::from_le_bytes([bajo, alto]));
                if largo != 0 {
                    return Ok(largo);
                }
            }
        }
    }
    Err(Fallo::protocolo("la interfaz HID no dice cuánto mide su descriptor de informes"))
}

impl Usb {
    /// La primera interfaz del aparato como transporte, sea o no HID: sus dos
    /// puntos de interrupción. Es la de los mandos con protocolo propio (GIP,
    /// XInput, adaptadores) y la de los módulos que hablan HID sin descriptor.
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let Some(i) = interfaces.first() else {
            return Err(Fallo::no_soportado("no se entregó ninguna interfaz"));
        };
        let Some(entrada) = i.punto(TipoPunto::Interrupcion, true) else {
            return Err(Fallo::protocolo(format!("la interfaz {} no tiene punto de interrupción de entrada", i.numero)));
        };
        Ok(Usb {
            interfaz: i.numero,
            entrada: entrada.direccion,
            paquete: usize::from(entrada.paquete_maximo).max(1),
            salida: i.punto(TipoPunto::Interrupcion, false).map(|p| p.direccion),
            largo: 0,
            en_vuelo: None,
            errores: 0,
            reintento: None,
            suspendido: false,
            ausente: false,
            aparato,
            avisos,
        })
    }

    /// Las salidas van por `SET_REPORT` aunque haya punto de salida.
    pub fn solo_por_control(&mut self) {
        self.salida = None;
    }

    /// El aparato de debajo, para lo que no es un informe.
    pub fn aparato(&self) -> &dyn AparatoUsb {
        &*self.aparato
    }

    pub fn interfaz(&self) -> u8 {
        self.interfaz
    }

    /// Quién es, para sus `InfoAparato`.
    pub fn datos(&self) -> Datos {
        let (fabricante, producto, version) = (self.aparato.fabricante(), self.aparato.producto(), self.aparato.version());
        let textos = self.aparato.textos();
        let nombre = if textos.1.is_empty() { format!("aparato {:04x}:{:04x}", fabricante, producto) } else { textos.1 };
        Datos { nombre, fabricante, producto, version, conexion: Conexion::Usb, ruta: self.aparato.ruta(), ..Datos::default() }
    }

    /// El descriptor de informes, de `largo` bytes.
    fn descriptor(&self, largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut descriptor = alloc::vec![0u8; largo];
        let pedido = Pedido {
            tipo: tipo::ESTANDAR | tipo::INTERFAZ,
            pedido: PEDIR_DESCRIPTOR,
            valor: u16::from(DESCRIPTOR_INFORMES) << 8,
            indice: u16::from(self.interfaz),
        };
        let leidos = self.aparato.control_entrada(pedido, &mut descriptor, PLAZO_MS).map_err(|f| f.en("el descriptor de informes"))?;
        descriptor.truncate(leidos);
        Ok(descriptor)
    }

    /// El descriptor de informes de la interfaz, si es HID.
    pub fn descriptor_de_informes(&self) -> Result<Vec<u8>, Fallo> {
        let interfaces = self.aparato.interfaces();
        let i = interfaces.iter().find(|i| i.numero == self.interfaz && i.clase == CLASE);
        let i = i.ok_or_else(|| Fallo::no_soportado("la interfaz no es HID"))?;
        self.descriptor(largo_del_descriptor(i)?)
    }

    /// Un pedido de clase hacia el aparato.
    fn clase(&self, pedido: u8, valor: u16, datos: &[u8]) -> Result<(), Fallo> {
        let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor, indice: u16::from(self.interfaz) };
        self.aparato.control_salida(p, datos, PLAZO_MS)
    }

    fn encolar(&mut self) -> Result<(), Fallo> {
        if self.en_vuelo.is_some() || self.suspendido || self.ausente || self.largo == 0 {
            return Ok(());
        }
        let id = self.aparato.encolar(self.entrada, Transferencia::Leer(self.largo), &self.avisos, AVISO_ENTRADA)?;
        self.en_vuelo = Some(id);
        Ok(())
    }

    /// Tras un fallo de la entrada: se insiste, y si sigue mal se descansa.
    fn seguir(&mut self, llegada: &mut Llegada) {
        if self.errores >= MAX_ERRORES {
            llegada.notas.push(format!("la entrada falló {} veces seguidas; se reintenta en un segundo", self.errores));
            self.errores = 0;
            self.reintento = Some(Instante::ahora().mas(DESCANSO));
        } else if let Err(f) = self.encolar() {
            llegada.notas.push(format!("no se pudo volver a pedir la entrada: {}", f));
            self.reintento = Some(Instante::ahora().mas(DESCANSO));
        }
    }
}

impl Transporte for Usb {
    fn interfaz(&self) -> Option<u8> {
        Some(self.interfaz)
    }

    fn describir(&self) -> String {
        format!(
            "por USB en {}: {:04x}:{:04x}, interfaz {}, entrada {:#04x} de {} bytes{}",
            self.aparato.ruta(),
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.interfaz,
            self.entrada,
            self.largo,
            if self.salida.is_some() { ", con punto de salida" } else { "" }
        )
    }

    fn pedir(&mut self, tipo_de: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut bytes = alloc::vec![0u8; largo];
        let p = Pedido {
            tipo: tipo::CLASE | tipo::INTERFAZ,
            pedido: GET_REPORT,
            valor: (tipo_de as u16) << 8 | u16::from(id),
            indice: u16::from(self.interfaz),
        };
        let leidos = self.aparato.control_entrada(p, &mut bytes, PLAZO_MS)?;
        bytes.truncate(leidos);
        Ok(bytes)
    }

    fn poner(&mut self, tipo_de: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        match self.salida {
            Some(punto) if tipo_de == TipoInforme::Salida => self.aparato.escribir(punto, datos, PLAZO_MS),
            _ => self.clase(SET_REPORT, (tipo_de as u16) << 8 | u16::from(id), datos),
        }
    }

    fn empezar(&mut self, mayor: usize) -> Result<(), Fallo> {
        // Paquetes enteros: el aparato no se pasa de lo pedido.
        self.largo = mayor.max(1).div_ceil(self.paquete).saturating_mul(self.paquete);
        self.aparato.avisar_retiro(&self.avisos, AVISO_RETIRO)?;
        self.encolar()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Llegada {
        let mut llegada = Llegada::default();
        if numero == AVISO_RETIRO {
            self.ausente = true;
            return llegada;
        }
        if numero != AVISO_ENTRADA {
            return llegada;
        }
        let id = paquete.datos[0];
        let resultado = self.aparato.recoger(id);
        if self.en_vuelo != Some(id) {
            return llegada;
        }
        self.en_vuelo = None;
        match resultado {
            Ok(t) => {
                self.errores = 0;
                if let Some(datos) = t.datos.get(..t.largo).filter(|d| !d.is_empty()) {
                    llegada.informes.push(datos.to_vec());
                }
                self.seguir(&mut llegada);
            }
            Err(f) if f.causa == Causa::Ausente || self.aparato.ausente() => self.ausente = true,
            Err(f) if !self.suspendido => {
                self.errores = self.errores.saturating_add(1);
                llegada.notas.push(format!("entrada: {}", f));
                if f.causa == Causa::Rechazado
                    && let Err(f) = self.aparato.despejar(self.entrada)
                {
                    llegada.notas.push(format!("no se pudo quitar el rechazo del punto: {}", f));
                }
                self.seguir(&mut llegada);
            }
            Err(_) => {}
        }
        llegada
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        self.reintento
    }

    fn vencer(&mut self, ahora: Instante) -> Llegada {
        let mut llegada = Llegada::default();
        if self.reintento.is_some_and(|r| ahora >= r) {
            self.reintento = None;
            self.seguir(&mut llegada);
        }
        llegada
    }

    fn ausente(&self) -> bool {
        self.ausente || self.aparato.ausente()
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        self.suspendido = true;
        self.reintento = None;
        let mut notas = Vec::new();
        // Lo que esté en vuelo termina cancelado; su aviso se recoge después.
        if let Err(f) = self.aparato.cancelar(self.entrada) {
            notas.push(format!("no se canceló la entrada: {}", f));
        }
        self.en_vuelo = None;
        match self.aparato.suspender(despertar) {
            Ok(()) => notas.push(format!("puerto suspendido{}", if despertar { ", puede despertar" } else { "" })),
            Err(f) => notas.push(format!("el puerto no se suspendió: {}", f)),
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.reanudar()?;
        self.suspendido = false;
        self.errores = 0;
        self.encolar()?;
        Ok(Reanudacion::default())
    }
}

impl Drop for Usb {
    fn drop(&mut self) {
        if !self.ausente {
            let _ = self.aparato.cancelar(self.entrada);
        }
    }
}
