//! El adaptador inalámbrico de Xbox: hasta 16 mandos enlazados a su radio,
//! cada uno hablando GIP como por cable.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::avisos::Avisos;
use controlador::buses::usb::{AparatoUsb, Transferencia};
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Ajuste, Cambios, Capacidades, ControladorEntrada, InfoAparato, Reanudacion, Salida, Vibracion, clase,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo};
use hid::dispositivo::aparato;
use hid::{Datos, Llegada, Previo, Protocolo, TipoInforme, Transporte};

use crate::mt76::{ENTRADA_ORDENES, ENTRADA_RADIO, LUZ_APAGADA, LUZ_FIJA, LUZ_PARPADEA, Radio};
use crate::{GIP, Xbox};

const FIRMWARE: &str = "xow_dongle.bin";
const AVISO_ORDENES: u32 = 0;
const AVISO_RADIO: u32 = 1;
const AVISO_RETIRO: u32 = 2;
const PUESTOS: usize = 16;
const EMPAREJANDO: u16 = 30;
const ID_ADAPTADOR: u16 = 0;
/// (punto, aviso, bytes que se piden).
const ENTRADAS: [(u8, u32, usize); 2] = [(ENTRADA_ORDENES, AVISO_ORDENES, 0x800), (ENTRADA_RADIO, AVISO_RADIO, 0x8400)];

/// Recoge lo que el protocolo GIP quiere mandar, para pasarlo por la radio.
#[derive(Default)]
struct Buzon(Vec<Vec<u8>>);

impl Transporte for Buzon {
    fn describir(&self) -> String {
        String::from("por el adaptador inalámbrico de Xbox")
    }

    fn pedir(&mut self, _tipo: TipoInforme, _id: u8, _largo: usize) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("pedir informes por la radio"))
    }

    fn poner(&mut self, _tipo: TipoInforme, _id: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.0.push(datos.to_vec());
        Ok(())
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Llegada {
        Llegada::default()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion::default())
    }
}

struct Puesto {
    mando: [u8; 6],
    gip: Xbox,
}

pub struct Adaptador {
    radio: Radio,
    avisos: Avisos,
    firmware: Vec<u8>,
    datos: Datos,
    diario: Diario,
    puestos: [Option<Puesto>; PUESTOS],
    en_vuelo: [Option<u64>; 2],
    emparejando: Option<Instante>,
    ausente: bool,
    suspendido: bool,
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, .. } = contexto;
    let usb: Box<dyn AparatoUsb> = aparato.usb()?;
    let datos = Datos {
        nombre: String::from("adaptador inalámbrico de Xbox"),
        fabricante: usb.fabricante(),
        producto: usb.producto(),
        version: usb.version(),
        conexion: controlador::familias::entrada::Conexion::Usb,
        ruta: usb.ruta(),
        ..Datos::default()
    };
    // Si no está, el fallo dice qué archivo falta.
    let firmware = firmware.leer(FIRMWARE)?;
    let mut a = Adaptador {
        radio: Radio::nueva(usb),
        avisos,
        firmware,
        datos,
        diario,
        puestos: Default::default(),
        en_vuelo: [None; 2],
        emparejando: None,
        ausente: false,
        suspendido: false,
    };
    a.arrancar()?;
    a.radio.usb.avisar_retiro(&a.avisos, AVISO_RETIRO)?;
    Ok(Box::new(a))
}

impl Adaptador {
    fn arrancar(&mut self) -> Result<(), Fallo> {
        let subido = self.radio.firmware(&self.firmware)?;
        self.diario.anotar(String::from(if subido { "firmware subido a la radio" } else { "la radio ya tenía firmware: reiniciado" }));
        self.radio.encender()?;
        self.diario.anotar(format!("radio encendida, dirección {:02x?}", self.radio.direccion));
        for n in 0..ENTRADAS.len() {
            self.pedir(n)?;
        }
        Ok(())
    }

    fn pedir(&mut self, n: usize) -> Result<(), Fallo> {
        let (punto, aviso, largo) = ENTRADAS[n];
        if self.en_vuelo[n].is_none() && !self.suspendido && !self.ausente {
            self.en_vuelo[n] = Some(self.radio.usb.encolar(punto, Transferencia::Leer(largo), &self.avisos, aviso)?);
        }
        Ok(())
    }

    fn contar(&self) -> usize {
        self.puestos.iter().flatten().count()
    }

    fn poner_luz(&self) -> Result<(), Fallo> {
        self.radio.luz(match (self.emparejando, self.contar()) {
            (Some(_), _) => LUZ_PARPADEA,
            (None, 0) => LUZ_APAGADA,
            _ => LUZ_FIJA,
        })
    }

    fn emparejar(&mut self, segundos: u16) -> Result<(), Fallo> {
        self.emparejando = (segundos != 0).then(|| Instante::ahora().mas(Duracion::desde_s(u64::from(segundos))));
        self.radio.baliza(segundos != 0)?;
        self.poner_luz()
    }

    /// Manda lo que el protocolo de un puesto dejó en su buzón.
    fn despachar(&mut self, n: usize, buzon: Buzon) -> Result<(), Fallo> {
        let Some(p) = &self.puestos[n] else { return Ok(()) };
        for paquete in buzon.0 {
            self.radio.datos(n as u8 + 1, &p.mando, &paquete)?;
        }
        Ok(())
    }

    fn asociar(&mut self, mando: [u8; 6], cambios: &mut Cambios) -> Result<(), Fallo> {
        let ya = self.puestos.iter().position(|p| p.as_ref().is_some_and(|p| p.mando == mando));
        let Some(n) = ya.or_else(|| self.puestos.iter().position(Option::is_none)) else {
            return Err(Fallo::nuevo(Causa::Lleno, "el adaptador ya tiene 16 mandos"));
        };
        self.radio.asociar(n as u8 + 1, &mando)?;
        // El mando se anuncia por GIP y entonces se lo enciende.
        let datos = Datos { nombre: format!("mando de Xbox {}", n + 1), ..self.datos.clone() };
        let datos = Datos { producto: 0, ..datos };
        let gip = Xbox { variante: GIP, datos, previo: Previo::default(), presente: true, secuencia: 0, bateria: false };
        self.puestos[n] = Some(Puesto { mando, gip });
        cambios.aparatos = true;
        self.poner_luz()
    }

    fn quitar(&mut self, n: usize, salida: &mut Salida, cambios: &mut Cambios) -> Result<(), Fallo> {
        let Some(mut p) = self.puestos.get_mut(n).and_then(Option::take) else { return Ok(()) };
        let mut suyos = Salida::new();
        p.gip.olvidar(&mut suyos);
        salida.extend(suyos.into_iter().map(|(_, s)| (n as u16 + 1, s)));
        cambios.aparatos = true;
        self.radio.olvidar(n as u8 + 1)?;
        self.poner_luz()
    }

    fn gip(&mut self, n: usize, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) -> Result<(), Fallo> {
        let Some(p) = self.puestos.get_mut(n).and_then(Option::as_mut) else { return Ok(()) };
        // El anuncio dice quién es el mando: fabricante, producto y versión.
        if d.first() == Some(&0x02) && d.len() >= 20 {
            let le = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
            p.gip.datos.fabricante = le(12);
            p.gip.datos.producto = le(14);
            p.gip.datos.version = le(16) << 8 | le(18) & 0xff;
            cambios.aparatos = true;
        }
        let mut buzon = Buzon::default();
        let mut suyos = Salida::new();
        // Quien pide acuse lo repite hasta recibirlo; la tecla guía ya lo da.
        let opciones = d.get(1).copied().unwrap_or(0);
        if opciones & 0x10 != 0 && d.first() != Some(&0x07) && d.len() >= 4 {
            let acuse = [0x01, 0x20 | opciones & 0x0f, d[2], 9, 0, d[0], 0x20 | opciones & 0x0f, d[3], 0, 0, 0, 0, 0];
            buzon.0.push(acuse.to_vec());
        }
        p.gip.informe(&mut buzon, d, Instante::ahora(), &mut suyos, cambios);
        salida.extend(suyos.into_iter().map(|(_, s)| (n as u16 + 1, s)));
        self.despachar(n, buzon)
    }

    /// Una trama recibida: descriptor de 32 bytes y 802.11.
    fn trama(&mut self, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) -> Result<(), Fallo> {
        const DESCRIPTOR: usize = 32;
        let Some(palabra) = d.get(..8) else { return Ok(()) };
        let info = u32::from_le_bytes([palabra[0], palabra[1], palabra[2], palabra[3]]);
        let control = u32::from_le_bytes([palabra[4], palabra[5], palabra[6], palabra[7]]);
        let Some(resto) = d.get(DESCRIPTOR..).filter(|r| r.len() >= 24) else { return Ok(()) };
        let tipo = resto[0] & 0xfc;
        // Datos con QoS tienen dos bytes más.
        let cabecera = if tipo == 0x88 { 26 } else { 24 };
        // El bit 14 dice que hay dos bytes de relleno tras la cabecera.
        let relleno = if info & 1 << 14 != 0 { 2 } else { 0 };
        let largo = ((control >> 16) & 0x3fff) as usize;
        let Some(carga) = largo.checked_sub(cabecera).and_then(|n| resto.get(cabecera + relleno..cabecera + relleno + n))
        else {
            return Ok(());
        };
        let wcid = (control & 0xff) as usize;
        let mut origen = [0u8; 6];
        origen.copy_from_slice(&resto[10..16]);
        let puesto = wcid.checked_sub(1).filter(|n| *n < PUESTOS);
        match (tipo, puesto) {
            (0x88, Some(n)) => self.gip(n, carga, salida, cambios),
            (0x00, _) => self.asociar(origen, cambios),
            (0xa0, Some(n)) => self.quitar(n, salida, cambios),
            (0x70, _) if carga.first() == Some(&0x70) => match carga.get(1) {
                Some(0x01) => {
                    self.radio.emparejar(&origen)?;
                    self.emparejar(0)
                }
                Some(0x10) => {
                    cambios.notas.push(String::from("un mando pide cifrar el enlace: la autenticación de GIP no está escrita"));
                    Ok(())
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn mensaje(&mut self, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) -> Result<(), Fallo> {
        if d.len() < 8 {
            return Ok(());
        }
        let info = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        // Las respuestas a las órdenes no se usan.
        if info >> 16 & 0x0f == 0x01 {
            return Ok(());
        }
        let cuerpo = &d[4..d.len() - 4];
        match (info >> 27 & 0x07, info >> 20 & 0x0f) {
            (0, _) | (1, 0x0c) => self.trama(cuerpo, salida, cambios),
            // El botón del adaptador.
            (1, 0x04) => self.emparejar(EMPAREJANDO),
            (1, 0x0e) => match cuerpo.first().and_then(|w| usize::from(*w).checked_sub(1)) {
                Some(n) => self.quitar(n, salida, cambios),
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Corre el protocolo de un puesto y manda lo que pida.
    fn en_puesto(&mut self, aparato: u16, f: impl FnOnce(&mut Xbox, &mut Buzon) -> Result<(), Fallo>) -> Result<(), Fallo> {
        let n = usize::from(aparato).checked_sub(1).filter(|n| *n < PUESTOS);
        let Some((n, p)) = n.and_then(|n| self.puestos[n].as_mut().map(|p| (n, p))) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay un mando en ese puesto"));
        };
        let mut buzon = Buzon::default();
        f(&mut p.gip, &mut buzon)?;
        self.despachar(n, buzon)
    }
}

impl Comun for Adaptador {
    fn describir(&self) -> String {
        format!("adaptador inalámbrico de Xbox en {}: {} mandos enlazados", self.datos.ruta, self.contar())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.radio.usb.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.suspendido = true;
        let mut notas = Vec::new();
        for (n, (punto, ..)) in ENTRADAS.into_iter().enumerate() {
            if let Err(e) = self.radio.usb.cancelar(punto) {
                notas.push(format!("no se canceló la entrada: {}", e));
            }
            self.en_vuelo[n] = None;
        }
        self.puestos = Default::default();
        self.emparejando = None;
        match self.radio.apagar() {
            Ok(()) => notas.push(String::from("radio apagada; los mandos se vuelven a enlazar al despertar")),
            Err(e) => notas.push(format!("la radio no se apagó: {}", e)),
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.radio.usb.reanudar()?;
        self.suspendido = false;
        self.arrancar()?;
        Ok(Reanudacion::default())
    }
}

impl ControladorEntrada for Adaptador {
    fn aparatos(&self) -> Vec<InfoAparato> {
        let propio = aparato(&self.datos, ID_ADAPTADOR, clase::RECEPTOR, Capacidades::default());
        let mandos = self.puestos.iter().enumerate().filter_map(|(n, p)| {
            let mut a = p.as_ref()?.gip.aparatos().into_iter().next()?;
            a.id = n as u16 + 1;
            Some(a)
        });
        core::iter::once(propio).chain(mandos).collect()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if numero == AVISO_RETIRO {
            self.ausente = true;
            return cambios;
        }
        let Some(n) = ENTRADAS.iter().position(|e| e.1 == numero) else { return cambios };
        let id = paquete.datos[0];
        let resultado = self.radio.usb.recoger(id);
        if self.en_vuelo[n] != Some(id) {
            return cambios;
        }
        self.en_vuelo[n] = None;
        match resultado {
            Ok(t) => {
                if let Some(d) = t.datos.get(..t.largo)
                    && let Err(e) = self.mensaje(d, salida, &mut cambios)
                {
                    cambios.notas.push(format!("radio: {}", e));
                }
            }
            Err(e) if e.causa == Causa::Ausente => self.ausente = true,
            Err(e) => {
                cambios.notas.push(format!("entrada de la radio: {}", e));
                if e.causa == Causa::Rechazado
                    && let Err(e) = self.radio.usb.despejar(ENTRADAS[n].0)
                {
                    cambios.notas.push(format!("no se pudo quitar el rechazo: {}", e));
                }
            }
        }
        if let Err(e) = self.pedir(n) {
            cambios.notas.push(format!("no se pudo volver a escuchar: {}", e));
        }
        cambios
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        self.emparejando
    }

    fn vencer(&mut self, ahora: Instante, _salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if self.emparejando.is_some_and(|p| ahora >= p)
            && let Err(e) = self.emparejar(0)
        {
            self.emparejando = None;
            cambios.notas.push(format!("al dejar de emparejar: {}", e));
        }
        cambios
    }

    fn fijar_luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        self.en_puesto(aparato, |x, b| x.luces(b, 0, luces))
    }

    fn vibrar(&mut self, aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        self.en_puesto(aparato, |x, b| x.vibrar(b, 0, v))
    }

    fn ajustar(&mut self, aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        match ajuste {
            Ajuste::Emparejar(s) => self.emparejar(s),
            // Se apaga el mando y se libera su puesto.
            Ajuste::Desemparejar => {
                self.en_puesto(aparato, |x, b| x.gip(b, 0x05, 0x20, &[0x04]))?;
                let mut cambios = Cambios::default();
                let n = usize::from(aparato).saturating_sub(1);
                self.quitar(n, &mut Salida::new(), &mut cambios)
            }
            _ => Err(Fallo::no_soportado("ese ajuste en el adaptador de Xbox")),
        }
    }
}
