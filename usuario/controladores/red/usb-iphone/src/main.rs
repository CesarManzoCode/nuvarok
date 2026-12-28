//! Anclaje de un iPhone o iPad por USB (`ipheth`): cambia a la configuración
//! que trae la red, empareja por usbmux y lockdownd, y mueve las tramas. Al
//! equipo llegan envueltas como en NCM; al teléfono van tal cual.

#![no_std]
#![no_main]

extern crate alloc;

mod cert;
mod lockdown;
mod mux;
mod rsa;

use alloc::vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::usb::{Pedido, TipoPunto, tipo};
use red_usb::preludio::*;

use lockdown::{Emparejador, Identidad, Paso};

/// Cuánto se espera lo guardado antes de emparejar como si no hubiera nada: el
/// disco puede montarse después de que se enchufó el teléfono.
const ESPERA_GUARDADO_NS: i64 = 20_000_000_000;

/// Los productos de Apple que hablan usbmux (el rango de usbmuxd). Solo se toma
/// la interfaz 0, para que cada teléfono tenga una sola instancia.
const fn moviles() -> [Regla; 48] {
    let mut r = [Regla::usb(0x05ac, 0x1290).numero_interfaz(0); 48];
    let mut i = 0;
    while i < 48 {
        r[i] = Regla::usb(0x05ac, 0x1290 + i as u16).numero_interfaz(0);
        i += 1;
    }
    r
}

controlador::modulo! {
    nombre: "ctl-red-usb-iphone",
    familia: Red,
    reglas: &moviles(),
    firmware: &[],
    iniciar: iniciar,
}

/// (clase, subclase, protocolo) de la red y de usbmux.
const RED: (u8, u8, u8) = (0xff, 0xfd, 0x01);
const USBMUX: (u8, u8, u8) = (0xff, 0xfe, 0x02);

const PEDIR_MAC: u8 = 0x00;
const ACTIVAR_NCM: u8 = 0x04;
const PEDIR_PORTADORA: u8 = 0x45;
const PORTADORA: u8 = 0x04;

const NTH16: u32 = 0x484d_434e;
const NDP16: u32 = 0x304d_434e;
/// NTH16 de 12, NDP16 de 8 y 22 entradas de 4.
const CABECERA_NCM: usize = 12 + 8 + 22 * 4;

/// La configuración que tiene la interfaz de red, mirando todas.
fn configuracion_con_red(usb: &Usb) -> Result<u8, Fallo> {
    let cuantas = usb.aparato.descriptores().0.get(17).copied().unwrap_or(0);
    for i in 0..cuantas.min(8) {
        // GET_DESCRIPTOR de configuración (USB 2.0, 9.4.3).
        let p = Pedido { tipo: 0, pedido: 6, valor: 0x0200 | u16::from(i), indice: 0 };
        let mut b = vec![0u8; 4096];
        let n = usb.aparato.control_entrada(p, &mut b, 1000).con("leer una configuración del iPhone")?;
        let mut resto = b.get(..n).unwrap_or(&[]);
        let valor = resto.get(5).copied();
        while let Some(&largo) = resto.first() {
            let largo = usize::from(largo);
            let Some(d) = resto.get(..largo).filter(|_| largo >= 2) else { break };
            if d[1] == 4 && d.len() >= 9 && (d[5], d[6], d[7]) == RED
                && let Some(v) = valor
            {
                return Ok(v);
            }
            resto = &resto[largo..];
        }
    }
    Err(Fallo::nuevo(
        Causa::Protocolo,
        "el iPhone no ofrece la interfaz de red: active «Compartir Internet» y vuelva a enchufarlo",
    ))
}

fn buscar(usb: &Usb, que: (u8, u8, u8)) -> Option<u8> {
    usb.aparato.interfaces().iter().find(|i| (i.clase, i.subclase, i.protocolo) == que).map(|i| i.numero)
}

/// Pone la alternativa de la red que tiene los dos puntos bulk y los devuelve.
fn abrir_red(usb: &mut Usb, numero: u8) -> Result<Puntos, Fallo> {
    let (i, puntos) = usb.puntos_de(|i| i.numero == numero)?;
    usb.aparato.alternar(numero, i.alternativa).con("elegir la alternativa de la red")?;
    Ok(Puntos { interrupcion: None, ..puntos })
}

struct Iphone {
    puntos: Puntos,
    interfaz: u8,
    mac: [u8; 6],
    ncm: bool,
    emparejador: Option<Emparejador>,
    emparejado: bool,
    /// El número de serie del teléfono, con el que se guarda lo suyo.
    serie: Option<String>,
    /// Hasta cuándo se espera lo guardado.
    espera_guardado: Option<i64>,
    por_guardar: Option<Option<Vec<u8>>>,
    /// El último aviso, para decirlo una vez.
    dicho: String,
}

impl Iphone {
    fn control(&self, usb: &Usb, pedido: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
        let p = Pedido {
            tipo: tipo::FABRICANTE | tipo::APARATO,
            pedido,
            valor: 0,
            indice: u16::from(self.interfaz),
        };
        usb.aparato.control_entrada(p, destino, 1000).con(&format!("el pedido {:#04x} del iPhone", pedido))
    }

    fn leer_mac(&self, usb: &Usb) -> Option<[u8; 6]> {
        let mut b = [0u8; 0x40];
        let n = self.control(usb, PEDIR_MAC, &mut b).ok()?;
        seis(b.get(..n)?, 0).filter(mac_valida)
    }

    /// NCM solo en la recepción; los iOS viejos no lo tienen.
    fn activar_ncm(&mut self, usb: &Usb) {
        let p = Pedido {
            tipo: tipo::FABRICANTE | tipo::INTERFAZ,
            pedido: ACTIVAR_NCM,
            valor: 0,
            indice: u16::from(self.interfaz),
        };
        self.ncm = usb.aparato.control_salida(p, &[], 1000).is_ok();
    }

    fn emparejar(&mut self, usb: &Usb) -> Result<(), Fallo> {
        if self.emparejado {
            return Ok(());
        }
        let Some(e) = &mut self.emparejador else { return Ok(()) };
        if self.espera_guardado.is_some_and(|p| monotonico() < p) {
            self.dicho = String::from("esperando lo guardado de este iPhone");
            return Ok(());
        }
        self.espera_guardado = None;
        match e.paso(usb)? {
            Paso::Hecho => {
                self.emparejado = true;
                self.por_guardar = e.identidad().map(|i| Some(i.bytes()));
                self.dicho = String::from("emparejado con el iPhone");
            }
            Paso::Rechazado => {
                self.por_guardar = Some(None);
                self.dicho = String::from("el iPhone ya no confía en este equipo: se empareja de nuevo");
            }
            Paso::Espera(que) => self.dicho = String::from(que),
            Paso::Negado => {
                self.emparejador = None;
                self.dicho = String::from("el usuario no confió en este equipo: desenchufe y vuelva a enchufar para reintentar");
            }
        }
        Ok(())
    }
}

impl Chip for Iphone {
    fn recuerdo(&self) -> Option<String> {
        self.serie.clone()
    }

    fn recordar(&mut self, guardado: Option<&[u8]>) {
        // Lo recién aceptado vale más que lo de antes.
        if self.emparejado {
            return;
        }
        self.espera_guardado = None;
        if let (Some(e), Some(id)) = (&mut self.emparejador, guardado.and_then(Identidad::leer)) {
            e.conocer(id);
        }
    }

    fn por_recordar(&mut self) -> Option<Option<Vec<u8>>> {
        self.por_guardar.take()
    }

    fn olvidar(&mut self) {
        self.emparejador = None;
        self.por_guardar = None;
        self.dicho = String::from("emparejamiento olvidado: desenchufe y vuelva a enchufar para emparejar");
    }

    fn nombre(&self) -> String {
        String::from("Apple iPhone (anclaje por USB)")
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: if self.ncm { 64 * 1024 } else { 1516 }, rx_en_vuelo: 4, tx: 0 }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        bufer.extend_from_slice(envio.datos);
        Ok(true)
    }

    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        // Los de control, que empiezan por 0 1, no traen tramas.
        if b.len() == 4 && b.starts_with(&[0, 1]) {
            return;
        }
        if !self.ncm {
            // Dos bytes de relleno delante.
            recibo.simple(b.get(2..).unwrap_or(&[]));
            return;
        }
        if b.len() < CABECERA_NCM || le32(b, 0) != Some(NTH16) || le16(b, 10) != Some(12) || le32(b, 12) != Some(NDP16) {
            recibo.errores += 1;
            return;
        }
        for i in 0..22 {
            let (Some(d), Some(l)) = (le16(b, 20 + 4 * i), le16(b, 22 + 4 * i)) else { break };
            if d == 0 && l == 0 {
                break;
            }
            let (d, l) = (usize::from(d), usize::from(l));
            match b.get(d..d + l).filter(|_| d >= CABECERA_NCM) {
                Some(t) => recibo.simple(t),
                None => {
                    recibo.errores += 1;
                    return;
                }
            }
        }
    }

    /// Avanza el emparejamiento y pregunta por la portadora.
    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        if let Err(f) = self.emparejar(usb) {
            self.dicho = format!("emparejar: {}", f);
        }
        let mut b = [0u8; 0x40];
        let n = self.control(usb, PEDIR_PORTADORA, &mut b)?;
        let arriba = (n == 1 && b[0] == PORTADORA) || (n >= 2 && b[1] == PORTADORA);
        Ok(EstadoEnlace { arriba, velocidad: 0, duplex: if arriba { 2 } else { 0 } })
    }

    fn describir(&self, _usb: &Usb) -> String {
        format!("recepción {}; {}\n", if self.ncm { "en bloques NCM" } else { "trama a trama" }, self.dicho)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        if let Some(e) = &mut self.emparejador {
            e.olvidar_sesion();
        }
        self.puntos = abrir_red(usb, self.interfaz)?;
        self.activar_ncm(usb);
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut usb = Usb::nuevo(aparato.usb()?, avisos);
    if buscar(&usb, RED).is_none() || buscar(&usb, USBMUX).is_none() {
        let valor = configuracion_con_red(&usb)?;
        usb.exigir_configuracion(valor)?;
    }
    let numero = buscar(&usb, RED).ok_or_else(|| {
        Fallo::nuevo(Causa::Protocolo, "la interfaz de red del iPhone no está en la configuración de este controlador")
    })?;
    usb.aparato.tomar_interfaz(numero).con("tomar la interfaz de red del iPhone")?;
    let emparejador = match abrir_usbmux(&mut usb) {
        Ok(c) => Some(Emparejador::nuevo(c)),
        Err(f) => {
            diario.avisar(format!("sin usbmux no se puede emparejar: {}", f));
            None
        }
    };
    let puntos = abrir_red(&mut usb, numero)?;
    let serie = Some(usb.aparato.textos().2)
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'));
    let espera_guardado = serie.as_ref().map(|_| monotonico().saturating_add(ESPERA_GUARDADO_NS));
    let mut chip = Iphone {
        puntos,
        interfaz: numero,
        mac: [0; 6],
        ncm: false,
        emparejador,
        emparejado: false,
        serie,
        espera_guardado,
        por_guardar: None,
        dicho: String::from("sin emparejar"),
    };
    chip.activar_ncm(&usb);
    chip.mac = mac_o_azar(chip.leer_mac(&usb), &mut diario);
    Adaptador::nuevo(usb, chip, diario)
}

fn abrir_usbmux(usb: &mut Usb) -> Result<mux::Canales, Fallo> {
    let numero = buscar(usb, USBMUX).ok_or_else(|| Fallo::protocolo("la configuración no trae la interfaz usbmux"))?;
    usb.aparato.tomar_interfaz(numero).con("tomar la interfaz usbmux")?;
    let i = usb.aparato.interfaces().into_iter().find(|i| i.numero == numero);
    let (e, s) = i
        .as_ref()
        .and_then(|i| Some((i.punto(TipoPunto::Bulk, true)?, i.punto(TipoPunto::Bulk, false)?)))
        .ok_or_else(|| Fallo::protocolo("la interfaz usbmux no tiene sus dos puntos bulk"))?;
    Ok(mux::Canales { entrada: e.direccion, salida: s.direccion, paquete: usize::from(s.paquete_maximo) })
}
