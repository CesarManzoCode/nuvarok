//! El servicio USB como función de biblioteca (modo usuario).
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.
//!
//! Pide al administrador todos los controladores xHCI (clase 0x0C, subclase
//! 0x03, interfaz 0x30), arma cada uno (`xhci::Controlador`), enumera lo que
//! hay en sus puertos y atiende a los clientes: lista del árbol, suscripción
//! a eventos de entrada y de conexión y registro de lo que pasó. El protocolo
//! está en la biblioteca del crate (`lib.rs`); lo que cada pieza promete, en
//! `docs/declaraciones/usb.md`.
//!
//! Todo corre en un solo hilo: espera en un puerto los avisos de los canales
//! y las interrupciones de los controladores, y como mucho cada 100 ms (o
//! cuando vence el plazo de un manejador, o 5 ms si algún controlador no tiene
//! interrupciones) revisa los controladores.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::Cliente as ClienteAdministrador;
use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::interfaz::{TipoObjeto, modo_espera, paquete, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Puerto, eprintln};
use usb::{
    EntradaUsb, EventoUsb, MAX_ENTRADAS_RESPUESTA, Peticion, Respuesta, bytes_de, leer, mascara, operacion, tipo_evento,
};

use crate::clases;
use crate::registro;
use crate::xhci::Controlador;

/// `true` si este servicio maneja el aparato: un controlador xHCI (clase
/// 0x0C, subclase 0x03, interfaz 0x30) que el administrador conoce. La usa el
/// `anfitrion` para saber qué grupos de aislamiento toca el servicio.
pub fn usa(e: &administrador::EntradaAparato) -> bool {
    e.clase == 0x0c && e.subclase == 0x03 && e.interfaz == 0x30 && !e.desconocido()
}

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

/// Corre el servicio USB en el hilo que lo llama: pide a `administrador` (una
/// conexión con el administrador de aparatos) cada controlador xHCI y atiende
/// a los clientes por `canal` (su primera conexión). `red` es, si la hay, una
/// conexión con el servicio `red`, donde se registran las interfaces RNDIS del
/// celular; sin ella las interfaces RNDIS se listan pero no se registran en la
/// red. No vuelve mientras el servicio viva. Si no puede arrancar o el puerto falla, lo escribe completo
/// en pantalla y devuelve `-(Error)`.
pub fn servir(canal: Canal, administrador: Canal, red: Option<Canal>) -> i64 {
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
    match red {
        Some(c) => {
            clases::rndis::fijar_red(red::Cliente::nuevo(c));
            nota!("conexión con el servicio red recibida: las interfaces RNDIS se registran en la red");
        }
        None => nota!("sin conexión con el servicio red: las interfaces RNDIS se listan pero no se registran en la red"),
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
            if !usa(entrada) {
                continue;
            }
            if entrada.retirado() {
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
