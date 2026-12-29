//! Módulo de los puertos serie de módems por USB, para las órdenes AT y PPP:
//! los CDC-ACM y los de fabricante (dos puntos bulk). Un módem muestra varios
//! y solo algunos contestan AT (los demás son de diagnóstico o de GPS): el
//! módulo lo pregunta y suelta los que no.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, tipo};
use controlador::familias::Comun;
use controlador::familias::modem::{ControladorModem, Habla, Modem, Novedades, PuertoControl, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Contexto, Fallo, Regla};
use modem_usb::Tubo;
use modem_usb::modem_usb::{aparato_de, bulk};

const AVISO_DATOS: u32 = 1;
const AVISO_ENVIADO: u32 = 2;
const AVISO_RETIRO: u32 = 3;

const LARGO: usize = 4096;
const MAXIMO: usize = 2048;
/// Escrituras esperando lugar como mucho.
const COLA: usize = 128;

/// CDC PSTN 1.2: velocidad y forma, y las líneas DTR y RTS.
const FIJAR_LINEA: u8 = 0x20;
const ESTADO_DE_LINEAS: u8 = 0x22;
const DTR_Y_RTS: u16 = 3;

controlador::modulo! {
    nombre: "ctl-modem-usb-serie",
    familia: Modem,
    reglas: &[
        // CDC-ACM con órdenes V.250.
        Regla::usb_interfaz(0x02, 0x02, 0x01).preferencia(-10),
        // Quectel, Sierra, Telit, Fibocom, Cinterion, SIMCom, u-blox,
        // Qualcomm, Huawei, ZTE, MeiG y Dell.
        Regla::usb_fabricante(0x2c7c).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x2c7c).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x1199).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x1199).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x1bc7).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x1bc7).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x2cb7).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x2cb7).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x2cb7).interfaz_usb(0xff, 0xff, 0x40).preferencia(-5),
        Regla::usb_fabricante(0x1e2d).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x1e2d).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x1e0e).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x1e0e).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x1546).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x1546).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x05c6).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x05c6).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x12d1).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x19d2).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x19d2).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x2dee).interfaz_usb(0xff, 0xff, 0x40).preferencia(-5),
        Regla::usb_fabricante(0x2dee).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
        Regla::usb_fabricante(0x2dee).interfaz_usb(0xff, 0x10, 0x03).preferencia(-5),
        Regla::usb_fabricante(0x413c).interfaz_usb(0xff, 0xff, 0xff).preferencia(-5),
        Regla::usb_fabricante(0x413c).interfaz_usb(0xff, 0x00, 0x00).preferencia(-5),
    ],
    firmware: &[],
    iniciar: iniciar,
}

struct Serie {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    /// La interfaz que recibe los pedidos de línea.
    control: u8,
    acm: bool,
    tubo: Tubo,
    cola: VecDeque<Vec<u8>>,
    llegados: VecDeque<Vec<u8>>,
    ausente: bool,
    suspendido: bool,
    despertar: bool,
}

/// DTR y RTS puestas; en los CDC-ACM además 115200 8N1.
fn preparar_linea(ap: &dyn AparatoUsb, interfaz: u8, acm: bool) -> Result<(), Fallo> {
    let pedido = |pedido, valor| Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor, indice: u16::from(interfaz) };
    if acm {
        let [a, b, c, d] = 115_200u32.to_le_bytes();
        ap.control_salida(pedido(FIJAR_LINEA, 0), &[a, b, c, d, 0, 0, 8], 1000)?;
    }
    ap.control_salida(pedido(ESTADO_DE_LINEAS, DTR_Y_RTS), &[], 1000)
}

/// Si el puerto es de un módem celular: contesta quién lo hizo o qué modelo es.
/// Un teléfono con su puerto cerrado contesta `OK` a `AT` y rechaza lo demás.
fn es_celular(ap: &dyn AparatoUsb, entrada: u8, salida: u8) -> bool {
    [&b"AT+CGMM\r"[..], b"AT+CGMI\r"].iter().any(|o| preguntar(ap, entrada, salida, o).is_some_and(|r| da_un_dato(&r)))
}

/// Una línea que no es el eco, el final ni un rechazo.
fn da_un_dato(respuesta: &[u8]) -> bool {
    respuesta.split(|b| *b == b'\r' || *b == b'\n').map(|l| l.trim_ascii()).any(|l| {
        let empieza = |p: &[u8]| l.get(..p.len()).is_some_and(|x| x.eq_ignore_ascii_case(p));
        !l.is_empty() && !empieza(b"AT") && l != b"OK" && l != b"ERROR" && !empieza(b"+CME ERROR") && !empieza(b"+CMS ERROR")
    })
}

/// Manda una orden y junta lo que contesta hasta su final; `None` si no termina.
fn preguntar(ap: &dyn AparatoUsb, entrada: u8, salida: u8, orden: &[u8]) -> Option<Vec<u8>> {
    let mut b = vec![0u8; LARGO];
    // Lo atrasado no es respuesta de esta orden.
    for _ in 0..8 {
        if ap.leer(entrada, &mut b, 50).is_err() {
            break;
        }
    }
    ap.escribir(salida, orden, 300).ok()?;
    let mut visto = Vec::new();
    for _ in 0..8 {
        match ap.leer(entrada, &mut b, 250) {
            Ok(n) => visto.extend_from_slice(b.get(..n).unwrap_or_default()),
            Err(e) if e.causa == Causa::PlazoVencido => {}
            Err(_) => return None,
        }
        if visto.split(|b| *b == b'\r' || *b == b'\n').any(|l| l == b"OK" || l == b"ERROR" || l.starts_with(b"+CME ERROR")) {
            return Some(visto);
        }
        if visto.len() > 8192 {
            return None;
        }
    }
    None
}

/// Manda «AT» y espera «OK».
fn contesta_at(ap: &dyn AparatoUsb, entrada: u8, salida: u8) -> bool {
    let mut visto = Vec::new();
    let mut b = vec![0u8; LARGO];
    for _ in 0..2 {
        if ap.escribir(salida, b"AT\r", 300).is_err() {
            return false;
        }
        for _ in 0..4 {
            match ap.leer(entrada, &mut b, 250) {
                Ok(n) => visto.extend_from_slice(b.get(..n).unwrap_or_default()),
                Err(e) if e.causa == Causa::PlazoVencido => {}
                Err(_) => return false,
            }
            if visto.windows(2).any(|v| v == b"OK") {
                return true;
            }
            // Un puerto de diagnóstico o GPS no para de hablar.
            if visto.len() > 8192 {
                return false;
            }
        }
    }
    false
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorModem>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut ap = aparato.usb()?;
    let todas = ap.interfaces();
    let primera: &Interfaz = todas.first().ok_or_else(|| Fallo::protocolo("sin interfaces"))?;
    let (control, acm) = (primera.numero, primera.clase == 0x02);
    let mut datos = todas.iter().find(|i| bulk(i).is_some()).cloned();
    if datos.is_none() && acm {
        // La unión del descriptor dice cuál es la de datos.
        let numero = primera
            .descriptores()
            .find(|d| d.get(1) == Some(&0x24) && d.get(2) == Some(&0x06))
            .and_then(|d| d.get(4).copied())
            .unwrap_or_else(|| control.saturating_add(1));
        ap.tomar_interfaz(numero)?;
        datos = ap.interfaces().iter().find(|i| i.numero == numero && bulk(i).is_some()).cloned();
    }
    let datos = datos.ok_or_else(|| Fallo::protocolo("no hay dos puntos bulk: no es un puerto serie"))?;
    let (entrada, salida) = bulk(&datos).ok_or_else(|| Fallo::protocolo("falta un punto bulk"))?;
    if datos.alternativa != 0 {
        ap.alternar(datos.numero, datos.alternativa)?;
    }
    // Algunos rechazan los pedidos de línea en sus puertos; no importa.
    if let Err(e) = preparar_linea(ap.as_ref(), control, acm) {
        diario.anotar(format!("sin ajustes de línea: {}", e.texto));
    }
    if !contesta_at(ap.as_ref(), entrada, salida) {
        return Err(Fallo::nuevo(Causa::NoEsSuyo, format!("la interfaz {} no contesta órdenes AT: no es un puerto de órdenes", control)));
    }
    // CDC-ACM lo lleva cualquier aparato; los de la tabla ya se sabe que son módems.
    if acm && !es_celular(ap.as_ref(), entrada, salida) {
        return Err(Fallo::nuevo(Causa::NoEsSuyo, format!("la interfaz {} contesta AT pero no da su fabricante ni su modelo: no es un módem celular", control)));
    }
    diario.anotar(format!("puerto AT en la interfaz {}", control));
    ap.avisar_retiro(&avisos, AVISO_RETIRO)?;
    let mut s = Serie {
        aparato: ap,
        avisos,
        diario,
        control,
        acm,
        tubo: Tubo::nuevo(entrada, salida, LARGO),
        cola: VecDeque::new(),
        llegados: VecDeque::new(),
        ausente: false,
        suspendido: false,
        despertar: false,
    };
    s.tubo.leer(s.aparato.as_ref(), &s.avisos, AVISO_DATOS)?;
    Ok(Box::new(s))
}

impl Serie {
    fn vaciar_cola(&mut self) -> Result<(), Fallo> {
        while self.tubo.hay_lugar() {
            let Some(d) = self.cola.pop_front() else { break };
            self.tubo.escribir(self.aparato.as_ref(), &self.avisos, AVISO_ENVIADO, d, true)?;
        }
        Ok(())
    }
}

impl Comun for Serie {
    fn describir(&self) -> String {
        format!(
            "puerto AT por USB en la interfaz {}{}",
            self.control,
            if self.tubo.averiado() { "; la lectura falla" } else { "" }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.aparato.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let perdidas = self.tubo.soltar(self.aparato.as_ref()) + self.cola.len();
        self.cola.clear();
        let mut notas = vec![format!("puerto parado, {} envíos descartados", perdidas)];
        if let Err(e) = self.aparato.suspender(self.despertar) {
            notas.push(format!("no se pudo suspender el puerto: {}", e.texto));
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.suspendido {
            self.aparato.reanudar()?;
            self.suspendido = false;
        }
        if let Err(e) = preparar_linea(self.aparato.as_ref(), self.control, self.acm) {
            self.diario.anotar(format!("sin ajustes de línea: {}", e.texto));
        }
        self.tubo.leer(self.aparato.as_ref(), &self.avisos, AVISO_DATOS)?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: vec![String::from("puerto reanudado")] })
    }
}

impl ControladorModem for Serie {
    fn modelo(&self) -> String {
        let (fabricante, producto, _) = self.aparato.textos();
        format!("{} {}", fabricante, producto).trim().to_string()
    }

    fn ubicacion(&self) -> String {
        aparato_de(&self.aparato.ruta())
    }

    fn identificador(&self) -> (u16, u16) {
        (self.aparato.fabricante(), self.aparato.producto())
    }

    fn puertos(&self) -> Vec<PuertoControl> {
        vec![PuertoControl { habla: Habla::At, nombre: format!("usb interfaz {}", self.control), maximo: MAXIMO }]
    }

    fn escribir(&mut self, _puerto: usize, datos: &[u8]) -> Result<(), Fallo> {
        if self.cola.len() >= COLA {
            return Err(Fallo::nuevo(Causa::Lleno, "el puerto del módem no vacía lo que se le manda"));
        }
        self.cola.push_back(datos.to_vec());
        self.vaciar_cola()
    }

    fn leer(&mut self, _puerto: usize) -> Result<Option<Vec<u8>>, Fallo> {
        if self.ausente() {
            return Err(Fallo::ausente("leer del puerto del módem"));
        }
        Ok(self.llegados.pop_front())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        let id = paquete.datos[0];
        match numero {
            AVISO_DATOS => {
                if let Some(d) = self.tubo.recibido(self.aparato.as_ref(), &self.avisos, AVISO_DATOS, id)
                    && !d.is_empty()
                {
                    // Sin quien lo lea no se junta sin límite.
                    if self.llegados.len() >= 256 {
                        self.llegados.pop_front();
                    }
                    self.llegados.push_back(d);
                    n.control = true;
                }
            }
            AVISO_ENVIADO => {
                if self.tubo.enviado(self.aparato.as_ref(), id) {
                    n.puede_enviar = true;
                    if let Err(e) = self.vaciar_cola() {
                        self.diario.avisar(format!("no se pudo escribir al módem: {}", e));
                    }
                }
            }
            AVISO_RETIRO => self.ausente = true,
            _ => {}
        }
        n
    }

    fn reiniciar_aparato(&mut self) -> Result<(), Fallo> {
        self.tubo.soltar(self.aparato.as_ref());
        self.aparato.reiniciar()?;
        self.reanudar().map(|_| ())
    }

    fn despertar_remoto(&mut self, activar: bool) -> Result<(), Fallo> {
        self.despertar = activar;
        Ok(())
    }
}
