//! Un canal de impresora sobre USB (*Universal Serial Bus Device Class Definition
//! for Printing Devices* 1.1, clase 7/1): dos puntos *bulk*, los pedidos de la clase
//! (`GET_DEVICE_ID`, `GET_PORT_STATUS`, `SOFT_RESET`) y, con el protocolo 4, HTTP
//! para IPP y eSCL (IPP sobre USB). Lo comparten los módulos `usb` e `ipp-usb`.
//!
//! Con el protocolo 3 la interfaz lleva IEEE 1284.4 (`dot4`): los datos van en
//! paquetes con crédito por el canal de imprimir.
//!
//! Todo es asíncrono: lo que se manda queda encolado en el bus hasta que el
//! aparato lo toma (una impresora sin papel puede tardar lo que tarde el usuario), y
//! siempre hay una lectura pedida para lo que conteste.

#![no_std]

extern crate alloc;

mod dot4;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, Transferencia, tipo};
use controlador::familias::impresion::{ClaseCanal, ControladorImpresion, EstadoPuerto, Informacion};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo};

use crate::dot4::Dot4;

/// Los protocolos de la interfaz (`bInterfaceProtocol`) que se saben manejar.
pub const PROTOCOLO_UNIDIRECCIONAL: u8 = 1;
pub const PROTOCOLO_BIDIRECCIONAL: u8 = 2;
/// IEEE 1284.4.
pub const PROTOCOLO_1284_4: u8 = 3;
/// IPP sobre USB.
pub const PROTOCOLO_HTTP: u8 = 4;

const CLASE_IMPRESORA: u8 = 7;

const PEDIR_ID: u8 = 0;
const PEDIR_ESTADO: u8 = 1;
const REINICIAR: u8 = 2;

const AVISO_ESCRITO: u32 = 1;
const AVISO_LEIDO: u32 = 2;
const AVISO_RETIRO: u32 = 3;

const PLAZO_CONTROL_MS: u32 = 3000;
/// Lo que se espera a que el canal 1284.4 quede abierto.
const PLAZO_1284_4: Duracion = Duracion::desde_s(8);
/// Bytes por transferencia y cuántas hacia el aparato a la vez.
const TROZO: usize = 16 * 1024;
const EN_VUELO: usize = 4;
/// Lo que se guarda como mucho sin que lo recojan; lleno, se deja de leer.
const TOPE_RECIBIDO: usize = 1 << 20;

pub struct CanalUsb {
    usb: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    informacion: Informacion,
    interfaz: u8,
    alternativa: u8,
    protocolo: u8,
    salida: u8,
    /// 0 si la interfaz es de un solo sentido.
    entrada: u8,
    paquete_entrada: u16,
    /// Las escrituras encoladas, con sus bytes, en orden.
    en_vuelo: VecDeque<(u64, usize)>,
    /// Canceladas que todavía no se recogieron.
    canceladas: Vec<u64>,
    lectura: Option<u64>,
    recibido: VecDeque<u8>,
    dot4: Option<Dot4>,
    suspendido: bool,
    enviados: u64,
    leidos: u64,
}

/// La alternativa que se usa: la del primer protocolo de `preferidos` que haya, con
/// sus puntos.
fn elegir<'a>(interfaces: &'a [Interfaz], numero: u8, preferidos: &[u8]) -> Option<&'a Interfaz> {
    preferidos.iter().find_map(|&p| {
        interfaces.iter().find(|i| {
            i.numero == numero
                && i.clase == CLASE_IMPRESORA
                && i.subclase == 1
                && i.protocolo == p
                && i.punto(TipoPunto::Bulk, false).is_some()
                && (p == PROTOCOLO_UNIDIRECCIONAL || i.punto(TipoPunto::Bulk, true).is_some())
        })
    })
}

/// Los campos `CLAVE:valor;` de una identificación IEEE 1284; `claves` son los
/// nombres largo y corto del mismo campo.
pub fn campo<'a>(identificacion: &'a str, claves: &[&str]) -> Option<&'a str> {
    identificacion.split(';').find_map(|par| {
        let (k, v) = par.split_once(':')?;
        claves.iter().any(|c| k.trim().eq_ignore_ascii_case(c)).then(|| v.trim())
    })
}

/// La respuesta de `GET_DEVICE_ID`: dos bytes con el largo total (ellos incluidos,
/// el alto primero) y el texto. Se toma a lo sumo lo que llegó.
fn texto_identificacion(respuesta: &[u8]) -> String {
    let Some((largo, resto)) = respuesta.split_first_chunk::<2>() else { return String::new() };
    let dicho = usize::from(u16::from_be_bytes(*largo));
    // Algunos cuentan el largo sin sus dos bytes o lo dan de más: manda lo recibido.
    let n = dicho.saturating_sub(2).min(resto.len());
    let n = if n == 0 { resto.len() } else { n };
    let texto: String = resto.iter().take(n).take_while(|&&b| b != 0).map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { ' ' }).collect();
    String::from(texto.trim())
}

impl CanalUsb {
    /// Toma la interfaz del aparato en la primera de `preferidos` que tenga.
    pub fn abrir(mut usb: Box<dyn AparatoUsb>, avisos: Avisos, mut diario: Diario, preferidos: &[u8]) -> Result<CanalUsb, Fallo> {
        let interfaces = usb.interfaces();
        let numero = interfaces.first().map(|i| i.numero).ok_or_else(|| Fallo::protocolo("el aparato no tiene interfaces"))?;
        let elegida = elegir(&interfaces, numero, preferidos).ok_or_else(|| {
            let hay: Vec<String> = interfaces.iter().filter(|i| i.numero == numero).map(|i| format!("{}/{}/{}", i.clase, i.subclase, i.protocolo)).collect();
            Fallo::no_soportado(&format!(
                "la interfaz {} de la impresora solo ofrece {}, que no se sabe manejar",
                numero,
                hay.join(", ")
            ))
        })?;
        let (alternativa, protocolo) = (elegida.alternativa, elegida.protocolo);
        let salida = elegida.punto(TipoPunto::Bulk, false).map(|p| p.direccion).ok_or_else(|| Fallo::protocolo("sin punto de salida"))?;
        let (entrada, paquete_entrada) = if protocolo == PROTOCOLO_UNIDIRECCIONAL {
            (0, 0)
        } else {
            elegida.punto(TipoPunto::Bulk, true).map(|p| (p.direccion, p.paquete_maximo)).ok_or_else(|| Fallo::protocolo("sin punto de entrada"))?
        };
        usb.alternar(numero, alternativa).map_err(|f| f.en(&format!("elegir la alternativa {} de la interfaz {}", alternativa, numero)))?;
        diario.anotar(format!("interfaz {} alternativa {}: protocolo {}, salida {:#04x}, entrada {:#04x}", numero, alternativa, protocolo, salida, entrada));
        if let Err(f) = usb.avisar_retiro(&avisos, AVISO_RETIRO) {
            diario.avisar(format!("no se puede vigilar el retiro: {}", f));
        }
        let informacion = identificar(usb.as_ref(), numero, alternativa, protocolo, &mut diario);
        let mut canal = CanalUsb {
            usb,
            avisos,
            diario,
            informacion,
            interfaz: numero,
            alternativa,
            protocolo,
            salida,
            entrada,
            paquete_entrada,
            en_vuelo: VecDeque::new(),
            canceladas: Vec::new(),
            lectura: None,
            recibido: VecDeque::new(),
            dot4: None,
            suspendido: false,
            enviados: 0,
            leidos: 0,
        };
        canal.pedir_lectura()?;
        canal.negociar()?;
        Ok(canal)
    }

    fn pedir_lectura(&mut self) -> Result<(), Fallo> {
        if self.entrada == 0 || self.lectura.is_some() || self.suspendido || self.recibido.len() >= TOPE_RECIBIDO {
            return Ok(());
        }
        let largo = usize::from(self.paquete_entrada.max(64)).saturating_mul(16).min(TROZO);
        let id = self.usb.encolar(self.entrada, Transferencia::Leer(largo), &self.avisos, AVISO_LEIDO).map_err(|f| f.en("encolar la lectura"))?;
        self.lectura = Some(id);
        Ok(())
    }

    /// Con 1284.4, abre el canal de imprimir; espera a lo sumo `PLAZO_1284_4`.
    fn negociar(&mut self) -> Result<(), Fallo> {
        if self.protocolo != PROTOCOLO_1284_4 {
            return Ok(());
        }
        self.dot4 = Some(Dot4::nuevo());
        let limite = Instante::ahora().mas(PLAZO_1284_4);
        loop {
            self.mandar_ordenes()?;
            self.atender_escrituras()?;
            self.atender_lectura()?;
            self.pedir_lectura()?;
            let Some(d) = self.dot4.as_ref() else { return Ok(()) };
            if let Some(f) = d.fallo() {
                return Err(Fallo::protocolo(format!("IEEE 1284.4: {}", f)));
            }
            if d.listo() && d.salida.is_empty() {
                self.diario.anotar(d.describir());
                return Ok(());
            }
            if limite.vencido() {
                return Err(Fallo::protocolo("IEEE 1284.4: la impresora no abrió el canal de imprimir a tiempo"));
            }
            biblioteca::hilo::dormir(Duracion::desde_ms(2));
        }
    }

    fn encolar_salida(&mut self, bytes: Vec<u8>) -> Result<(), Fallo> {
        let largo = bytes.len();
        let id = self
            .usb
            .encolar(self.salida, Transferencia::Escribir(bytes, false), &self.avisos, AVISO_ESCRITO)
            .map_err(|f| self.fallo_de(self.salida, f, "encolar hacia la impresora"))?;
        self.en_vuelo.push_back((id, largo));
        Ok(())
    }

    /// Las órdenes de 1284.4 que estén por salir.
    fn mandar_ordenes(&mut self) -> Result<(), Fallo> {
        while let Some(o) = self.dot4.as_mut().and_then(|d| d.salida.pop_front()) {
            self.encolar_salida(o)?;
        }
        Ok(())
    }

    fn pedido_de_clase(&self, pedido: u8, valor: u16, indice: u16) -> Pedido {
        Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor, indice }
    }

    /// Recoge una transferencia fallida; con un rechazo, despeja el punto.
    fn fallo_de(&mut self, punto: u8, f: Fallo, que: &str) -> Fallo {
        if f.causa == Causa::Rechazado
            && let Err(e) = self.usb.despejar(punto)
        {
            self.diario.avisar(format!("no se pudo despejar el punto {:#04x}: {}", punto, e));
        }
        f.en(que)
    }

    fn atender_escrituras(&mut self) -> Result<(), Fallo> {
        while let Some(&(id, bytes)) = self.en_vuelo.front() {
            match self.usb.recoger(id) {
                Ok(t) => {
                    self.en_vuelo.pop_front();
                    self.enviados = self.enviados.wrapping_add(t.largo as u64);
                    if t.largo < bytes {
                        return Err(Fallo::protocolo(format!("el aparato tomó {} de {} bytes enviados", t.largo, bytes)));
                    }
                }
                Err(f) if f.causa == Causa::Lleno => break,
                Err(f) => {
                    self.en_vuelo.pop_front();
                    return Err(self.fallo_de(self.salida, f, "enviar a la impresora"));
                }
            }
        }
        Ok(())
    }

    fn atender_lectura(&mut self) -> Result<(), Fallo> {
        let Some(id) = self.lectura else { return Ok(()) };
        match self.usb.recoger(id) {
            Ok(t) => {
                self.lectura = None;
                let n = t.largo.min(t.datos.len());
                self.leidos = self.leidos.wrapping_add(n as u64);
                let llegado = t.datos.get(..n).unwrap_or(&[]);
                match self.dot4.as_mut() {
                    Some(d) => d.recibir(llegado, &mut self.recibido),
                    None => self.recibido.extend(llegado),
                }
                self.mandar_ordenes()?;
                // Una lectura vacía se vuelve a pedir en el próximo `recibir`, para
                // no girar con un aparato que contesta sin datos.
                if n > 0 { self.pedir_lectura() } else { Ok(()) }
            }
            Err(f) if f.causa == Causa::Lleno => Ok(()),
            Err(f) => {
                self.lectura = None;
                Err(self.fallo_de(self.entrada, f, "leer de la impresora"))
            }
        }
    }

    /// Cancela lo encolado y lo aparta para recogerlo cuando termine.
    fn cancelar(&mut self) {
        for punto in [self.salida, self.entrada] {
            if punto != 0
                && let Err(f) = self.usb.cancelar(punto)
            {
                self.diario.anotar(format!("cancelar el punto {:#04x}: {}", punto, f));
            }
        }
        self.canceladas.extend(self.en_vuelo.drain(..).map(|(id, _)| id));
        self.canceladas.extend(self.lectura.take());
        self.recoger_canceladas();
        self.recibido.clear();
    }

    fn recoger_canceladas(&mut self) {
        let usb = &self.usb;
        self.canceladas.retain(|&id| matches!(usb.recoger(id), Err(f) if f.causa == Causa::Lleno));
    }
}

fn identificar(usb: &dyn AparatoUsb, interfaz: u8, alternativa: u8, protocolo: u8, diario: &mut Diario) -> Informacion {
    let pedido = Pedido {
        tipo: tipo::CLASE | tipo::INTERFAZ,
        pedido: PEDIR_ID,
        // Índice de configuración (la primera) y, en wIndex, interfaz y alternativa.
        valor: 0,
        indice: u16::from(interfaz) << 8 | u16::from(alternativa),
    };
    let mut buf = [0u8; 1024];
    let identificacion = match usb.control_entrada(pedido, &mut buf, PLAZO_CONTROL_MS) {
        Ok(n) => texto_identificacion(buf.get(..n.min(buf.len())).unwrap_or(&[])),
        Err(f) => {
            diario.anotar(format!("GET_DEVICE_ID: {}", f));
            String::new()
        }
    };
    let (fabricante_usb, producto_usb, serie_usb) = usb.textos();
    let texto = |claves: &[&str], otro: &str| -> String { campo(&identificacion, claves).filter(|v| !v.is_empty()).unwrap_or(otro).into() };
    let fabricante: String = texto(&["MANUFACTURER", "MFG"], fabricante_usb.trim());
    let modelo: String = texto(&["MODEL", "MDL"], producto_usb.trim());
    let serie: String = texto(&["SERIALNUMBER", "SERN", "SN"], serie_usb.trim());
    let lenguajes = campo(&identificacion, &["COMMAND SET", "CMD"])
        .map(|v| v.split(',').map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
        .unwrap_or_default();
    // Los canales del mismo aparato comparten identificadores y puerto.
    let aparato = if serie_usb.trim().is_empty() {
        format!("usb:{:04x}:{:04x}@{}", usb.fabricante(), usb.producto(), usb.ruta())
    } else {
        format!("usb:{:04x}:{:04x}:{}", usb.fabricante(), usb.producto(), serie_usb.trim())
    };
    diario.anotar(format!("identificación: {}", identificacion));
    Informacion {
        clase: if protocolo == PROTOCOLO_HTTP { ClaseCanal::Http } else { ClaseCanal::Impresora },
        aparato,
        fabricante,
        modelo,
        serie,
        identificacion,
        lenguajes,
        bidireccional: protocolo != PROTOCOLO_UNIDIRECCIONAL,
        vid: usb.fabricante(),
        pid: usb.producto(),
    }
}

impl Comun for CanalUsb {
    fn describir(&self) -> String {
        let i = &self.informacion;
        format!(
            "{} {} (serie {}), USB {:04x}:{:04x} en {}\n\
             interfaz {} alternativa {}, protocolo {}\n\
             identificación 1284: {}\n\
             enviados {} bytes, leídos {}, en vuelo {} transferencias, {} sin recoger\n{}",
            i.fabricante,
            i.modelo,
            i.serie,
            i.vid,
            i.pid,
            self.usb.ruta(),
            self.interfaz,
            self.alternativa,
            self.protocolo,
            i.identificacion,
            self.enviados,
            self.leidos,
            self.en_vuelo.len(),
            self.canceladas.len(),
            self.dot4.as_ref().map(Dot4::describir).unwrap_or_default()
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let perdidas = self.en_vuelo.len();
        self.suspendido = true;
        self.cancelar();
        alloc::vec![format!("canceladas {} escrituras en curso", perdidas)]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        self.recoger_canceladas();
        self.usb.alternar(self.interfaz, self.alternativa).map_err(|f| f.en("volver a elegir la alternativa"))?;
        self.pedir_lectura()?;
        self.negociar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("alternativa y lectura puestas de nuevo")] })
    }
}

impl ControladorImpresion for CanalUsb {
    fn informacion(&self) -> Informacion {
        self.informacion.clone()
    }

    fn estado_puerto(&mut self) -> Result<EstadoPuerto, Fallo> {
        if self.protocolo == PROTOCOLO_HTTP {
            return Err(Fallo::no_soportado("el estado del puerto en IPP sobre USB (se pide por IPP)"));
        }
        let mut b = [0u8; 1];
        let n = self
            .usb
            .control_entrada(self.pedido_de_clase(PEDIR_ESTADO, 0, u16::from(self.interfaz)), &mut b, PLAZO_CONTROL_MS)
            .map_err(|f| f.en("GET_PORT_STATUS"))?;
        if n < 1 {
            return Err(Fallo::protocolo("GET_PORT_STATUS no devolvió nada"));
        }
        let crudo = b[0];
        // Bit 5: sin papel; bit 4: seleccionada; bit 3: sin error.
        Ok(EstadoPuerto { sin_papel: crudo & 0x20 != 0, seleccionada: crudo & 0x10 != 0, error: crudo & 0x08 == 0, crudo })
    }

    fn cabe(&self) -> usize {
        let huecos = EN_VUELO.saturating_sub(self.en_vuelo.len());
        if self.suspendido {
            return 0;
        }
        match &self.dot4 {
            // Sin crédito se deja pasar un byte para que `enviar` lo pida.
            Some(d) if d.puede_pedir_credito() => 1,
            Some(d) => {
                let (creditos, cabida) = d.puede();
                huecos.min(creditos as usize).saturating_mul(cabida)
            }
            None => huecos.saturating_mul(TROZO),
        }
    }

    fn enviar(&mut self, datos: &[u8]) -> Result<usize, Fallo> {
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "la impresora está suspendida"));
        }
        if let Some(d) = self.dot4.as_mut() {
            if let Some(f) = d.fallo() {
                return Err(Fallo::protocolo(format!("IEEE 1284.4: {}", f)));
            }
            d.pedir_credito();
            self.mandar_ordenes()?;
        }
        let cabida = match &self.dot4 {
            Some(d) => d.puede().1,
            None => TROZO,
        };
        if cabida == 0 {
            return Ok(0);
        }
        let mut tomados = 0;
        for trozo in datos.chunks(cabida) {
            if self.en_vuelo.len() >= EN_VUELO {
                break;
            }
            let bytes = match self.dot4.as_mut() {
                Some(d) if d.puede().0 == 0 => break,
                Some(d) => d.datos(trozo),
                None => trozo.to_vec(),
            };
            self.encolar_salida(bytes)?;
            tomados += trozo.len();
        }
        Ok(tomados)
    }

    fn pendiente(&self) -> usize {
        self.en_vuelo.iter().map(|&(_, n)| n).sum()
    }

    fn recibir(&mut self, destino: &mut [u8]) -> Result<usize, Fallo> {
        let n = destino.len().min(self.recibido.len());
        for (d, b) in destino.iter_mut().zip(self.recibido.drain(..n)) {
            *d = b;
        }
        self.pedir_lectura()?;
        Ok(n)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Result<(), Fallo> {
        self.recoger_canceladas();
        match numero {
            AVISO_ESCRITO => self.atender_escrituras(),
            AVISO_LEIDO => self.atender_lectura(),
            AVISO_RETIRO => {
                self.diario.anotar("la impresora se desenchufó");
                Err(Fallo::ausente("la impresora"))
            }
            _ => Ok(()),
        }
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.cancelar();
        if self.protocolo == PROTOCOLO_HTTP {
            // La clase no tiene reinicio para este protocolo: se vacían los puntos.
            for punto in [self.salida, self.entrada] {
                self.usb.despejar(punto).map_err(|f| f.en("despejar los puntos"))?;
            }
        } else {
            let pedido = self.pedido_de_clase(REINICIAR, 0, u16::from(self.interfaz));
            if let Err(f) = self.usb.control_salida(pedido, &[], PLAZO_CONTROL_MS) {
                // La versión 1.0 de la clase decía «a otro» (0x23); hay aparatos así.
                let viejo = Pedido { tipo: tipo::CLASE | tipo::OTRO, ..pedido };
                self.usb.control_salida(viejo, &[], PLAZO_CONTROL_MS).map_err(|_| f.en("SOFT_RESET"))?;
            }
        }
        self.pedir_lectura()?;
        self.negociar()
    }
}
