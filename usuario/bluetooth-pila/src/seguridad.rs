//! Lo que comparten los emparejamientos (las preguntas al usuario) y el de
//! BR/EDR: Secure Simple Pairing y el PIN de antes, por órdenes y eventos HCI.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::datos::{Direccion, Lector, TipoDireccion, juntar};
use crate::hci::{Hci, evento, orden, texto_error};
use crate::l2cap::Nivel;
use crate::vinculos::{ClaveEnlace, Vinculos};

/// Llena con bytes al azar.
pub type Azar = fn(&mut [u8]);

/// Lo que se puede hacer con el usuario delante (los valores de SMP y de HCI).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Capacidad {
    SoloMuestra = 0,
    MuestraSiNo = 1,
    SoloTeclado = 2,
    /// Sin nadie a quien preguntar.
    #[default]
    Nada = 3,
    TecladoYPantalla = 4,
}

impl Capacidad {
    pub fn de(b: u8) -> Capacidad {
        match b {
            0 => Capacidad::SoloMuestra,
            1 => Capacidad::MuestraSiNo,
            2 => Capacidad::SoloTeclado,
            4 => Capacidad::TecladoYPantalla,
            _ => Capacidad::Nada,
        }
    }

    /// Como la dice HCI, que no tiene «teclado y pantalla».
    pub fn hci(self) -> u8 {
        match self {
            Capacidad::TecladoYPantalla => 1,
            c => c as u8,
        }
    }
}

/// Lo que se le pide o se le muestra al usuario mientras se empareja.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pregunta {
    /// ¿Los dos aparatos muestran este número de seis cifras?
    Confirmar(u32),
    /// Escriba este número en el otro aparato.
    Mostrar(u32),
    /// Escriba el número que muestra el otro aparato.
    PedirClave,
    /// El PIN de un aparato anterior a Secure Simple Pairing.
    PedirPin,
    /// Otro aparato quiere emparejarse y no hay número que comparar.
    Autorizar,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Respuesta {
    Si,
    No,
    Clave(u32),
    Pin(Vec<u8>),
}

#[derive(Debug)]
pub enum EventoSeg {
    Preguntar(Direccion, Pregunta),
    Emparejado(Direccion, Result<(), String>),
    /// Cambiaron las claves guardadas de un aparato.
    Vinculo(Direccion),
    /// Cambió la seguridad de un enlace; con `fallo`, no va a mejorar.
    Seguridad { enlace: u16, fallo: bool },
}

/// Lo que se sabe de la seguridad de un enlace BR/EDR.
pub struct EnlaceClasico {
    pub direccion: Direccion,
    pub nivel: Nivel,
    pub tamano_clave: u8,
    /// Este equipo pidió el emparejamiento.
    iniciado: bool,
    /// Lo que dijo el otro: capacidad y requisitos.
    otro: Option<(u8, u8)>,
    pendiente: Option<Pregunta>,
    autenticando: bool,
}

#[derive(Default)]
pub struct Clasico {
    pub enlaces: BTreeMap<u16, EnlaceClasico>,
    pub eventos: VecDeque<EventoSeg>,
    pub capacidad: Capacidad,
}

fn nivel_de(c: &ClaveEnlace) -> Nivel {
    match (c.autenticada(), c.segura()) {
        (true, true) => Nivel::Seguro,
        (true, false) => Nivel::Autenticado,
        _ => Nivel::Cifrado,
    }
}

impl Clasico {
    pub fn agregar(&mut self, enlace: u16, direccion: Direccion) {
        self.enlaces.insert(
            enlace,
            EnlaceClasico {
                direccion,
                nivel: Nivel::Libre,
                tamano_clave: 0,
                iniciado: false,
                otro: None,
                pendiente: None,
                autenticando: false,
            },
        );
    }

    pub fn quitar(&mut self, enlace: u16) {
        if let Some(e) = self.enlaces.remove(&enlace)
            && (e.iniciado || e.pendiente.is_some())
        {
            let fallo = Err(String::from("se cerró la conexión a medio emparejar"));
            self.eventos.push_back(EventoSeg::Emparejado(e.direccion, fallo));
        }
    }

    fn de(&mut self, d: Direccion) -> Option<(u16, &mut EnlaceClasico)> {
        self.enlaces.iter_mut().find(|(_, e)| e.direccion.bytes == d.bytes).map(|(&h, e)| (h, e))
    }

    /// Autentica y cifra un enlace; empareja si no hay clave.
    pub fn autenticar(&mut self, hci: &mut Hci, enlace: u16, pedido_por_el_usuario: bool) {
        let Some(e) = self.enlaces.get_mut(&enlace) else { return };
        e.iniciado |= pedido_por_el_usuario;
        if !e.autenticando {
            e.autenticando = true;
            hci.mandar(orden::AUTHENTICATION_REQUESTED, &enlace.to_le_bytes());
        }
    }

    fn preguntar(&mut self, d: Direccion, p: Pregunta) {
        if let Some((_, e)) = self.de(d) {
            if !matches!(p, Pregunta::Mostrar(_)) {
                e.pendiente = Some(p.clone());
            }
            self.eventos.push_back(EventoSeg::Preguntar(d, p));
        }
    }

    pub fn responder(&mut self, hci: &mut Hci, d: Direccion, r: &Respuesta) -> bool {
        let Some((_, e)) = self.de(d) else { return false };
        let Some(p) = e.pendiente.take() else { return false };
        match (p, r) {
            (Pregunta::Confirmar(_) | Pregunta::Autorizar, Respuesta::Si) => {
                hci.mandar(orden::USER_CONFIRM_REPLY, &d.bytes)
            }
            (Pregunta::Confirmar(_) | Pregunta::Autorizar, _) => hci.mandar(orden::USER_CONFIRM_NEG_REPLY, &d.bytes),
            (Pregunta::PedirClave, Respuesta::Clave(n)) => {
                hci.mandar(orden::USER_PASSKEY_REPLY, &juntar(&[&d.bytes, &n.to_le_bytes()]))
            }
            (Pregunta::PedirClave, _) => hci.mandar(orden::USER_PASSKEY_NEG_REPLY, &d.bytes),
            (Pregunta::PedirPin, Respuesta::Pin(pin)) if (1..=16).contains(&pin.len()) => {
                let mut p = [0u8; 16];
                p[..pin.len()].copy_from_slice(pin);
                hci.mandar(orden::PIN_CODE_REPLY, &juntar(&[&d.bytes, &[pin.len() as u8], &p]));
            }
            (Pregunta::PedirPin, _) => hci.mandar(orden::PIN_CODE_NEG_REPLY, &d.bytes),
            (Pregunta::Mostrar(_), _) => {}
        }
        true
    }

    /// Lo que devolvió `Read_Encryption_Key_Size`: enlace y tamaño.
    pub fn tamano_leido(&mut self, hci: &mut Hci, datos: &[u8]) {
        let mut l = Lector::nuevo(datos);
        let (Some(0), Some(enlace), Some(tamano)) = (l.u8(), l.u16(), l.u8()) else { return };
        let Some(e) = self.enlaces.get_mut(&enlace) else { return };
        e.tamano_clave = tamano;
        // Una clave corta se puede adivinar probando: se corta el enlace.
        if tamano < 7 {
            e.nivel = Nivel::Libre;
            hci.mandar(orden::DISCONNECT, &juntar(&[&enlace.to_le_bytes(), &[0x05]]));
            self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: true });
        } else {
            self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: false });
        }
    }

    /// Atiende un evento de seguridad de BR/EDR; `false` si no lo es.
    /// `emparejable`: se admiten emparejamientos que pida el otro.
    pub fn evento(
        &mut self,
        hci: &mut Hci,
        vinculos: &mut Vinculos,
        emparejable: bool,
        codigo: u8,
        d: &[u8],
    ) -> bool {
        let mut l = Lector::nuevo(d);
        // Los que empiezan por la dirección.
        let direccion = || {
            d.get(..6).and_then(|b| <[u8; 6]>::try_from(b).ok()).map(|b| Direccion::nueva(b, TipoDireccion::Bredr))
        };
        match codigo {
            evento::LINK_KEY_REQUEST => {
                let Some(de) = direccion() else { return true };
                match vinculos.buscar(de).and_then(|v| v.enlace) {
                    Some(c) => hci.mandar(orden::LINK_KEY_REPLY, &juntar(&[&de.bytes, &c.clave])),
                    None => hci.mandar(orden::LINK_KEY_NEG_REPLY, &de.bytes),
                }
            }
            evento::PIN_CODE_REQUEST => {
                let Some(de) = direccion() else { return true };
                let pedido = self.de(de).is_some_and(|(_, e)| e.iniciado);
                if self.capacidad == Capacidad::Nada || !(pedido || emparejable) {
                    hci.mandar(orden::PIN_CODE_NEG_REPLY, &de.bytes);
                } else {
                    self.preguntar(de, Pregunta::PedirPin);
                }
            }
            evento::IO_CAPABILITY_RESPONSE => {
                let Some(de) = direccion() else { return true };
                if let (Some(&io), Some(&requisitos)) = (d.get(6), d.get(8))
                    && let Some((_, e)) = self.de(de)
                {
                    e.otro = Some((io, requisitos));
                }
            }
            evento::IO_CAPABILITY_REQUEST => {
                let Some(de) = direccion() else { return true };
                let cap = self.capacidad;
                let Some((_, e)) = self.de(de) else { return true };
                if !e.iniciado && !emparejable {
                    // Emparejamiento no permitido.
                    hci.mandar(orden::IO_CAPABILITY_NEG_REPLY, &juntar(&[&de.bytes, &[0x18]]));
                    return true;
                }
                // Vínculo general; el que responde repite el que pide el otro.
                let vinculo = if e.iniciado { 0x04 } else { e.otro.map_or(0x04, |o| o.1 & 0x06) };
                let protegido = u8::from(cap != Capacidad::Nada);
                hci.mandar(orden::IO_CAPABILITY_REPLY, &juntar(&[&de.bytes, &[cap.hci(), 0, vinculo | protegido]]));
            }
            evento::USER_CONFIRMATION_REQUEST => {
                let Some(de) = direccion() else { return true };
                let numero = d.get(6..10).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
                let cap = self.capacidad;
                let Some((_, e)) = self.de(de) else { return true };
                let (io, requisitos) = e.otro.unwrap_or((3, 0));
                let iniciado = e.iniciado;
                let propio = cap.hci();
                // Sin pantalla en un lado, o sin que nadie pida protección, el
                // número no autentica nada.
                let sin_numero = io == 3 || io == 2 || propio == 3 || requisitos & 1 == 0 && propio != 1;
                if !sin_numero {
                    self.preguntar(de, Pregunta::Confirmar(numero));
                } else if iniciado {
                    hci.mandar(orden::USER_CONFIRM_REPLY, &de.bytes);
                } else {
                    self.preguntar(de, Pregunta::Autorizar);
                }
            }
            evento::USER_PASSKEY_REQUEST => {
                let Some(de) = direccion() else { return true };
                self.preguntar(de, Pregunta::PedirClave);
            }
            evento::USER_PASSKEY_NOTIFICATION => {
                let Some(de) = direccion() else { return true };
                let numero = d.get(6..10).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
                self.preguntar(de, Pregunta::Mostrar(numero));
            }
            evento::REMOTE_OOB_REQUEST => {
                let Some(de) = direccion() else { return true };
                hci.mandar(orden::OOB_DATA_NEG_REPLY, &de.bytes);
            }
            evento::LINK_KEY_NOTIFICATION => {
                let (Some(bytes), Some(clave), Some(tipo)) = (l.arreglo::<6>(), l.arreglo::<16>(), l.u8()) else {
                    return true;
                };
                let de = Direccion::nueva(bytes, TipoDireccion::Bredr);
                // La clave de depuración es pública: no se guarda.
                if tipo != 0x03
                    && let Some(v) = vinculos.tomar(de)
                {
                    let c = ClaveEnlace { clave, tipo };
                    v.autenticado = c.autenticada();
                    v.seguro = c.segura();
                    v.enlace = Some(c);
                    self.eventos.push_back(EventoSeg::Vinculo(de));
                }
            }
            evento::SIMPLE_PAIRING_COMPLETE => {
                let (Some(estado), Some(bytes)) = (l.u8(), l.arreglo::<6>()) else { return true };
                let de = Direccion::nueva(bytes, TipoDireccion::Bredr);
                if let Some((_, e)) = self.de(de) {
                    e.pendiente = None;
                    if estado == 0 && !e.iniciado {
                        // Lo pidió el otro: con esto está hecho.
                        self.eventos.push_back(EventoSeg::Emparejado(de, Ok(())));
                    }
                    if estado != 0 {
                        e.iniciado = false;
                        let texto = format!("{} ({estado:#04x})", texto_error(estado));
                        self.eventos.push_back(EventoSeg::Emparejado(de, Err(texto)));
                    }
                }
            }
            evento::AUTHENTICATION_COMPLETE => {
                let (Some(estado), Some(enlace)) = (l.u8(), l.u16()) else { return true };
                let Some(e) = self.enlaces.get_mut(&enlace) else { return false };
                e.autenticando = false;
                if estado == 0 {
                    hci.mandar(orden::SET_CONNECTION_ENCRYPTION, &juntar(&[&enlace.to_le_bytes(), &[1]]));
                } else {
                    let texto = if estado == 0x06 {
                        String::from("el otro ya no tiene la clave: olvide el aparato y empareje de nuevo")
                    } else {
                        format!("{} ({estado:#04x})", texto_error(estado))
                    };
                    if core::mem::take(&mut e.iniciado) {
                        self.eventos.push_back(EventoSeg::Emparejado(e.direccion, Err(texto)));
                    }
                    self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: true });
                }
            }
            evento::ENCRYPTION_CHANGE => {
                let (Some(estado), Some(enlace), Some(encendido)) = (l.u8(), l.u16(), l.u8()) else { return true };
                let Some(e) = self.enlaces.get_mut(&enlace) else { return false };
                if estado != 0 || encendido == 0 {
                    e.nivel = Nivel::Libre;
                    self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: true });
                } else {
                    e.nivel = vinculos.buscar(e.direccion).and_then(|v| v.enlace).map_or(Nivel::Cifrado, |c| nivel_de(&c));
                    if core::mem::take(&mut e.iniciado) {
                        self.eventos.push_back(EventoSeg::Emparejado(e.direccion, Ok(())));
                    }
                    // El nivel vale cuando se sepa el tamaño de la clave.
                    hci.mandar(orden::READ_ENCRYPTION_KEY_SIZE, &enlace.to_le_bytes());
                }
            }
            _ => return false,
        }
        true
    }
}
