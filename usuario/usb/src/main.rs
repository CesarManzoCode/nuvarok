//! Servicio USB (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con tres canales en su mensaje
//! inicial (`papel::CANAL`): `administrador` (una conexión con el
//! administrador de aparatos, de donde sale cada controlador xHCI), `usb`
//! (el canal del servicio) y, opcional, `red` (una conexión con el servicio
//! `red`, donde se registran las interfaces RNDIS del celular). Pide al
//! administrador todos los controladores xHCI (clase 0x0C, subclase 0x03,
//! interfaz 0x30), arma cada uno
//! (`xhci::Controlador`), enumera lo que hay en sus puertos y atiende a los
//! clientes: lista del árbol, suscripción a eventos de entrada y de conexión
//! y registro de lo que pasó. El protocolo está en la biblioteca del crate
//! (`lib.rs`); lo que cada pieza promete, en `docs/declaraciones/usb.md`.
//!
//! Todo corre en un solo hilo: espera en un puerto los avisos de los canales
//! y las interrupciones de los controladores, y como mucho cada 100 ms (o
//! cuando vence el plazo de un manejador, o 5 ms si algún controlador no tiene
//! interrupciones) revisa los controladores.

#![no_std]
#![no_main]
// La interfaz de la capa de clases (enviar, recibir, cancelar, el resumen de
// los descriptores…) existe para las clases que se agreguen después; mientras
// solo está HID, parte de ella no se usa.
#![allow(dead_code)]

extern crate alloc;

#[macro_use]
mod registro;

mod clases;
mod descriptores;
mod dma;
mod error;
mod hub;
mod xhci;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::Cliente as ClienteAdministrador;
use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::interfaz::{TipoObjeto, modo_espera, paquete, papel, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Inicio, Puerto, eprintln};
use usb::{
    EntradaUsb, EventoUsb, MAX_ENTRADAS_RESPUESTA, NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, NOMBRE_CANAL_RED, Peticion,
    Respuesta, bytes_de, leer, mascara, operacion, tipo_evento,
};

use crate::xhci::Controlador;

nv::programa!(principal);

/// Las conexiones con clientes usan claves desde aquí; las interrupciones de
/// los controladores, su índice.
const PRIMERA_CLAVE_CONEXION: u64 = 16;
/// Revisión de respaldo de los controladores con interrupciones.
const REVISION: Duracion = Duracion::desde_ms(100);
/// Revisión de los controladores que se sondean.
const REVISION_SONDEO: Duracion = Duracion::desde_ms(5);
/// Bytes de registro por respuesta.
const BYTES_REGISTRO: usize = 32 * 1024;

struct Conexion {
    clave: u64,
    canal: Canal,
}

struct Suscriptor {
    canal: Canal,
    mascara: u32,
}

struct Servicio {
    puerto: Puerto,
    controladores: Vec<Controlador>,
    conexiones: Vec<Conexion>,
    suscriptores: Vec<Suscriptor>,
    siguiente_clave: u64,
}

fn principal(mut inicio: Inicio) -> i64 {
    let administrador = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL_ADMINISTRADOR)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("usb: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL_ADMINISTRADOR);
            return -(Error::NoEncontrado as i64);
        }
    };
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("usb: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    // El canal con `red` es opcional: sin él, las interfaces RNDIS se listan
    // pero no se registran en la red.
    match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL_RED)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => {
            clases::rndis::fijar_red(red::Cliente::nuevo(Canal::desde_manija(m.manija)));
            nota!("conexión con el servicio red recibida: las interfaces RNDIS se registran en la red");
        }
        _ => nota!(
            "el mensaje inicial no trae el canal «{}»: las interfaces RNDIS se listan pero no se registran en la red",
            NOMBRE_CANAL_RED
        ),
    }
    let puerto = match Puerto::crear() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("usb: PuertoCrear falló: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let mut servicio = Servicio {
        puerto,
        controladores: Vec::new(),
        conexiones: Vec::new(),
        suscriptores: Vec::new(),
        siguiente_clave: PRIMERA_CLAVE_CONEXION,
    };
    if let Err(e) = servicio.agregar_conexion(canal) {
        eprintln!("usb: no se pudo observar el canal del servicio: {} ({:?})", e.nombre(), e);
        return -(e as i64);
    }
    servicio.buscar_controladores(ClienteAdministrador::nuevo(administrador));
    servicio.atender()
}

impl Servicio {
    fn agregar_conexion(&mut self, canal: Canal) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal });
        Ok(())
    }

    /// Pide al administrador cada controlador xHCI y lo arma. Lo que falle se
    /// anota completo y se sigue con el siguiente.
    fn buscar_controladores(&mut self, administrador: ClienteAdministrador) {
        let lista = match administrador.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                error!("no se pudo listar los aparatos del administrador: {} ({:?})", e.nombre(), e);
                return;
            }
        };
        for entrada in lista.iter() {
            if entrada.clase != 0x0c || entrada.subclase != 0x03 || entrada.interfaz != 0x30 {
                continue;
            }
            if entrada.desconocido() || entrada.retirado() {
                continue;
            }
            let nombre = String::from(entrada.nombre());
            let indice = self.controladores.len();
            if indice as u64 >= PRIMERA_CLAVE_CONEXION {
                error!("{}: demasiados controladores; se ignora", nombre);
                continue;
            }
            let aparato = match administrador.obtener(&nombre) {
                Ok(a) => a,
                Err(e) => {
                    error!("{}: el administrador no entregó el aparato: {} ({:?})", nombre, e.nombre(), e);
                    continue;
                }
            };
            nota!("{}: entregado por el administrador ({:04x}:{:04x}, ruta {})", nombre, entrada.fabricante, entrada.aparato, entrada.ruta());
            match Controlador::iniciar(
                indice,
                nombre.clone(),
                (entrada.fabricante, entrada.aparato, entrada.direccion),
                aparato,
                &self.puerto,
                indice as u64,
            ) {
                Ok(c) => self.controladores.push(c),
                Err(e) => error!("{}: no se pudo iniciar el controlador: {}", nombre, e),
            }
        }
        nota!("{} controladores xHCI en marcha", self.controladores.len());
    }

    /// El bucle del servicio. No vuelve salvo que el puerto falle.
    fn atender(&mut self) -> i64 {
        loop {
            let ahora = Instante::ahora();
            let sondeo = self.controladores.iter().any(|c| c.necesita_sondeo());
            let mut plazo = ahora.mas(if sondeo { REVISION_SONDEO } else { REVISION });
            for c in &self.controladores {
                if let Some(p) = c.proximo_plazo() {
                    plazo = plazo.min(p);
                }
            }
            let paquetes = match self.puerto.esperar_varios(64, plazo.plazo()) {
                Ok(p) => p,
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("usb: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                match p.tipo {
                    paquete::INTERRUPCION => {
                        if let Some(c) = self.controladores.get_mut(p.clave as usize) {
                            c.interrupcion_pendiente = true;
                        }
                    }
                    paquete::SENAL => match clases::manejador_de_clave(p.clave) {
                        Some((controlador, ranura, manejador)) => self.despertar_manejador(p.clave, controlador, ranura, manejador),
                        None => self.atender_conexion(p.clave),
                    },
                    _ => {}
                }
            }
            self.servir_controladores();
        }
    }

    /// Un canal que observa un manejador de clase (el de tramas de una interfaz
    /// RNDIS) tiene algo que atender.
    fn despertar_manejador(&mut self, clave: u64, controlador: usize, ranura: u8, manejador: usize) {
        if let Some(c) = self.controladores.get_mut(controlador) {
            c.llamar_manejador(ranura, manejador, |obj, ctx| obj.senal(ctx, clave));
        }
    }

    fn servir_controladores(&mut self) {
        for k in 0..self.controladores.len() {
            self.controladores[k].servir();
            let eventos: Vec<EventoUsb> = self.controladores[k].salida.drain(..).collect();
            for e in &eventos {
                self.repartir(e);
            }
        }
    }

    /// Escribe un evento a cada suscriptor que lo pidió; el que no lo recibe
    /// (cerró o tiene la cola llena) deja de estar suscrito.
    fn repartir(&mut self, evento: &EventoUsb) {
        let bit = match evento.tipo {
            tipo_evento::TECLA | tipo_evento::RATON => mascara::ENTRADA,
            tipo_evento::CONEXION | tipo_evento::DESCONEXION => mascara::CONEXION,
            _ => mascara::TODO,
        };
        self.suscriptores.retain(|s| s.mascara & bit == 0 || s.canal.escribir(bytes_de(evento)).is_ok());
    }

    // --- Conexiones ---------------------------------------------------------------------

    fn atender_conexion(&mut self, clave: u64) {
        let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        loop {
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    let conexion = self.conexiones.remove(posicion);
                    let _ = self.puerto.cancelar_espera(conexion.clave);
                    return;
                }
                Err(e) => {
                    error!("no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
        }
    }

    fn atender_peticion(&mut self, posicion: usize, p: PeticionCanal) {
        let id = p.id;
        let cabecera = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => {
                self.responder_error(posicion, id, e);
                return;
            }
        };
        let resultado = match cabecera.operacion {
            operacion::LISTAR => self.listar(posicion, id, cabecera.desde),
            operacion::SUSCRIBIR => self.suscribir(posicion, id, p.manijas, cabecera.mascara),
            operacion::CONECTAR => self.conectar(posicion, id, p.manijas),
            operacion::REGISTRO => self.registro(posicion, id, cabecera.desde),
            _ => Err(Error::NoSoportado),
        };
        if let Err(e) = resultado {
            self.responder_error(posicion, id, e);
        }
    }

    fn generacion(&self) -> u64 {
        self.controladores.iter().map(|c| c.generacion).sum()
    }

    fn respuesta(&self) -> Respuesta {
        Respuesta { generacion: self.generacion(), ..Respuesta::default() }
    }

    fn responder_error(&self, posicion: usize, id: u32, error: Error) {
        let r = Respuesta { estado: -(error as i32), ..self.respuesta() };
        let _ = self.conexiones[posicion].canal.responder(id, bytes_de(&r));
    }

    fn listar(&self, posicion: usize, id: u32, desde: u32) -> Result<(), Error> {
        let todo: Vec<EntradaUsb> = self.controladores.iter().flat_map(|c| c.arbol()).collect();
        let desde = (desde as usize).min(todo.len());
        let parte = &todo[desde..(desde + MAX_ENTRADAS_RESPUESTA).min(todo.len())];
        let r = Respuesta { total: todo.len() as u32, cantidad: parte.len() as u32, ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + parte.len() * size_of::<EntradaUsb>());
        bytes.extend_from_slice(bytes_de(&r));
        for e in parte {
            bytes.extend_from_slice(bytes_de(e));
        }
        self.conexiones[posicion].canal.responder(id, &bytes)
    }

    fn canal_recibido(manijas: Vec<nv::canal::ManijaRecibida>) -> Result<Canal, Error> {
        let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(Error::TipoIncorrecto);
        }
        Ok(Canal::desde_manija(recibida.manija))
    }

    fn suscribir(&mut self, posicion: usize, id: u32, manijas: Vec<nv::canal::ManijaRecibida>, mascara: u32) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        self.suscriptores.push(Suscriptor { canal, mascara });
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    fn conectar(&mut self, posicion: usize, id: u32, manijas: Vec<nv::canal::ManijaRecibida>) -> Result<(), Error> {
        let canal = Self::canal_recibido(manijas)?;
        self.agregar_conexion(canal)?;
        self.conexiones[posicion].canal.responder(id, bytes_de(&self.respuesta()))
    }

    fn registro(&self, posicion: usize, id: u32, desde: u32) -> Result<(), Error> {
        let (texto, cantidad, siguiente, restantes) = registro::leer(desde, BYTES_REGISTRO);
        let r = Respuesta { total: siguiente, cantidad, restantes, ..self.respuesta() };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + texto.len());
        bytes.extend_from_slice(bytes_de(&r));
        bytes.extend_from_slice(&texto);
        self.conexiones[posicion].canal.responder(id, &bytes)
    }
}

#[allow(dead_code)]
fn _formato(x: u32) -> String {
    format!("{}", x)
}
