//! Depuración por red (modo usuario): toma el transporte del depurador del
//! núcleo y lo expone por UDP con el servicio `red`.
//!
//! Lo lanza `inicio` con `biblioteca::lanzar`. Su mensaje inicial trae:
//! - con nombre `red` (`papel::CANAL`): una conexión con el servicio `red`;
//! - con nombre `depuracion` (`papel::RECURSO`): un recurso con la parte
//!   `Depuracion`;
//! - opcional, con nombre `estado` (`papel::CANAL`): por él avisa una vez si
//!   quedó listo o por qué no arrancó (`depuracion_red::mensaje_estado`).
//!
//! Solo atiende la red si el usuario arrancó el núcleo con la opción
//! `depuracion_red=<clave>`: se conecta como transporte del depurador con
//! `modo_depurador::RED` y el núcleo le da la clave; sin la opción el núcleo
//! se niega (`NoEncontrado`), el programa lo dice, avisa y termina sin abrir
//! ningún puerto (como un Linux normal, que no expone su depurador por la
//! red). Con la clave abre el socket UDP del puerto `protocolo::PUERTO` en
//! todas las interfaces (la Ethernet o la del teléfono por RNDIS, la que
//! tenga dirección) y pasa bytes en los dos sentidos con el protocolo de
//! `protocolo`: cada datagrama autenticado con HMAC-SHA-256 y con contador
//! contra repeticiones, y paquetes numerados con acuse y reenvío para que gdb
//! no pierda nada. Del otro lado está la herramienta `puente-depuracion`
//! (`--clave`), que hace de servidor TCP para gdb en la computadora con Arch.
//!
//! Llama al núcleo al menos cada `LATIDO` aunque no haya nada que pasar: es
//! la señal de vida del transporte (sin ella, una parada vuelve al puerto
//! serie). Escribe en la consola al arrancar, al empezar y terminar cada
//! sesión, los datagramas rechazados y cada fallo completo. La clave no se
//! escribe nunca.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{ElementoEspera, MAX_INTERCAMBIO_DEPURACION, TipoObjeto, modo_depurador, papel, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Inicio, Recurso, TransporteDepuracion, eprintln, println};

use depuracion_red::protocolo::{self, ErrorFormato, Extremo, NONCE, PUERTO, tipo};
use depuracion_red::{entrega, mensaje_estado};
use red::cliente::texto_ip;
use red::trama::Ip4;
use red::{Cliente, ErrorRed, Socket};

/// Espera más larga sin llamar al núcleo (señal de vida del transporte).
const LATIDO: Duracion = Duracion::desde_ms(50);
/// Cuánto espera un intercambio la respuesta del depurador tras entregarle bytes.
const ESPERA_RESPUESTA_NS: u64 = 20_000_000;
/// Bytes hacia el núcleo que se guardan como mucho (gdb no manda más sin respuesta).
const MAX_HACIA_NUCLEO: usize = 256 * 1024;
/// Saludos sin confirmar que se guardan a la vez (el más viejo sale primero).
const MAX_CANDIDATOS: usize = 4;

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    let canal = inicio
        .tomar_papel(papel::CANAL, Some(entrega::RED))
        .filter(|m| m.tipo == Some(TipoObjeto::Canal))
        .map(|m| Canal::desde_manija(m.manija));
    let recurso = inicio
        .tomar_papel(papel::RECURSO, Some(entrega::DEPURACION))
        .filter(|m| m.tipo == Some(TipoObjeto::Recurso))
        .map(|m| Recurso::desde_manija(m.manija));
    let estado = inicio
        .tomar_papel(papel::CANAL, Some(entrega::ESTADO))
        .filter(|m| m.tipo == Some(TipoObjeto::Canal))
        .map(|m| Canal::desde_manija(m.manija));
    // 0 y el puerto si quedó listo; el número del error si no.
    let avisar = |codigo: u32, puerto: u16| {
        if let Some(estado) = estado.as_ref() {
            let _ = estado.escribir(&mensaje_estado(codigo, puerto));
        }
    };
    let (Some(canal), Some(recurso)) = (canal, recurso) else {
        eprintln!(
            "depuracion-red: no arranca: faltan la conexión con red (papel::CANAL «{}») o el recurso de depuración (papel::RECURSO «{}»)",
            entrega::RED,
            entrega::DEPURACION
        );
        avisar(Error::NoEncontrado as u32, 0);
        return -(Error::NoEncontrado as i64);
    };
    // Solo con la opción de arranque `depuracion_red=<clave>` el núcleo acepta
    // un transporte que sale por la red, y entrega la clave.
    let (transporte, clave) = match recurso.depuracion_conectar_red(modo_depurador::GDB) {
        Ok(conectado) => conectado,
        Err(Error::NoEncontrado) => {
            println!(
                "depuracion-red: la depuración por red está apagada (el núcleo no arrancó con la opción depuracion_red=<clave>): no se abre el puerto UDP {}",
                PUERTO
            );
            avisar(Error::NoEncontrado as u32, 0);
            return 0;
        }
        Err(e) => {
            eprintln!("depuracion-red: DepuracionConectar(gdb, por la red) falló: {} ({:?})", e.nombre(), e);
            avisar(e as u32, 0);
            return -(e as i64);
        }
    };
    let cliente = Cliente::nuevo(canal);
    let socket = match cliente.abrir_udp(PUERTO, 0) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("depuracion-red: no se pudo abrir el socket UDP del puerto {}: {}", PUERTO, e);
            let error = match e {
                ErrorRed::Sistema(s) => s,
                ErrorRed::PuertoOcupado => Error::YaExiste,
                _ => Error::Interno,
            };
            avisar(error as u32, 0);
            return -(error as i64);
        }
    };
    println!(
        "depuracion-red: transporte del depurador conectado (protocolo gdb); escucha UDP en el puerto {} de todas las interfaces; cada datagrama autenticado con la clave de la opción depuracion_red ({} bytes)",
        socket.puerto(),
        clave.len()
    );
    avisar(0, socket.puerto());
    drop(estado);
    let mut servidor = Servidor {
        transporte,
        socket,
        clave,
        par: None,
        candidatos: Vec::new(),
        hacia_nucleo: Vec::new(),
        ignorados: 0,
        rechazados: 0,
    };
    servidor.correr()
}

/// El otro lado de una sesión (la actual o un saludo sin confirmar).
struct Par {
    ip: Ip4,
    puerto: u16,
    /// Nc del puente (para reconocer un `HOLA` repetido del mismo saludo).
    nc: [u8; NONCE],
    /// Ns propio (para volver a mandar el mismo `HOLA_OK`).
    ns: [u8; NONCE],
    extremo: Extremo,
}

impl Par {
    fn es(&self, ip: Ip4, puerto: u16, sesion: u32) -> bool {
        self.ip == ip && self.puerto == puerto && self.extremo.sesion() == sesion
    }
}

struct Servidor {
    transporte: TransporteDepuracion,
    socket: Socket,
    /// Clave de la opción de arranque `depuracion_red`.
    clave: Vec<u8>,
    par: Option<Par>,
    /// Saludos contestados que todavía no confirmó el puente.
    candidatos: Vec<Par>,
    /// Bytes de gdb que el núcleo todavía no tomó.
    hacia_nucleo: Vec<u8>,
    /// Datagramas que no eran de ninguna sesión o no se entendieron.
    ignorados: u64,
    /// Datagramas rechazados por su etiqueta o por repetidos.
    rechazados: u64,
}

fn ahora_ns() -> u64 {
    Instante::ahora().como_ns().max(0) as u64
}

/// Número al azar del núcleo para el saludo.
fn azar() -> Result<[u8; NONCE], Error> {
    let mut n = [0u8; NONCE];
    nv::llamada::azar_obtener(&mut n)?;
    Ok(n)
}

impl Servidor {
    fn correr(&mut self) -> i64 {
        let mut salida = vec![0u8; MAX_INTERCAMBIO_DEPURACION];
        let mut espera_respuesta = 0;
        loop {
            if let Err(e) = self.intercambiar(&mut salida, espera_respuesta) {
                eprintln!("depuracion-red: el núcleo soltó el transporte del depurador: {} ({:?}); termina", e.nombre(), e);
                return -(e as i64);
            }
            self.enviar_salientes();
            self.esperar();
            espera_respuesta = match self.leer_datagramas() {
                Ok(true) => ESPERA_RESPUESTA_NS,
                Ok(false) => 0,
                Err(e) => {
                    eprintln!("depuracion-red: el socket UDP se cerró: {}; termina", e);
                    return -(Error::ParCerrado as i64);
                }
            };
        }
    }

    /// Entrega al núcleo lo que vino de gdb y saca lo que el depurador tiene
    /// para gdb. Repite mientras haya más.
    fn intercambiar(&mut self, salida: &mut [u8], espera_ns: u64) -> Result<(), Error> {
        let mut espera = espera_ns;
        loop {
            let cuantos = self.hacia_nucleo.len().min(MAX_INTERCAMBIO_DEPURACION);
            let (escritos, tomados) = match self.transporte.intercambiar(&self.hacia_nucleo[..cuantos], salida, espera) {
                Ok(r) => r,
                // Otro hilo del mismo programa: no hay; se reintenta en la próxima vuelta.
                Err(Error::DebeEsperar) => return Ok(()),
                Err(e) => return Err(e),
            };
            espera = 0;
            self.hacia_nucleo.drain(..tomados);
            if let Some(par) = self.par.as_mut() {
                par.extremo.encolar(&salida[..escritos]);
            }
            // Sin gdb conectado lo que sale del depurador se descarta: al
            // conectarse, gdb pide el estado de nuevo.
            if escritos < salida.len() && (tomados == 0 || self.hacia_nucleo.is_empty()) {
                return Ok(());
            }
        }
    }

    fn enviar_salientes(&mut self) {
        let Some(par) = self.par.as_mut() else {
            return;
        };
        let (ip, puerto) = (par.ip, par.puerto);
        let socket = &self.socket;
        par.extremo.salientes(ahora_ns(), |datagrama| {
            // Un envío que no sale (sin ruta, cola llena) se reintenta con
            // el reenvío del protocolo.
            let _ = socket.enviar_a(ip, puerto, &datagrama);
        });
        if par.extremo.agotado() {
            let cuentas = par.extremo.cuentas();
            println!(
                "depuracion-red: {}:{} dejó de contestar; sesión {:#x} terminada ({} paquetes enviados, {} reenviados, {} recibidos)",
                texto_ip(&ip),
                puerto,
                par.extremo.sesion(),
                cuentas.paquetes_enviados,
                cuentas.paquetes_reenviados,
                cuentas.paquetes_recibidos
            );
            self.par = None;
        }
    }

    /// Espera un datagrama, salida del depurador, el próximo reenvío o el
    /// latido, lo que llegue primero.
    fn esperar(&self) {
        let mut plazo = Instante::ahora().mas(LATIDO).como_ns();
        if let Some(proximo) = self.par.as_ref().and_then(|p| p.extremo.proximo_ns()) {
            plazo = plazo.min(i64::try_from(proximo).unwrap_or(i64::MAX));
        }
        if !self.hacia_nucleo.is_empty() {
            // El núcleo no tomó todo: se vuelve pronto.
            plazo = plazo.min(Instante::ahora().mas(Duracion::desde_ms(1)).como_ns());
        }
        let mut elementos = [
            ElementoEspera {
                manija: self.socket.canal().en_bruto(),
                senales: senales::LEGIBLE | senales::PAR_CERRADO,
                ..ElementoEspera::default()
            },
            ElementoEspera { manija: self.transporte.en_bruto(), senales: senales::LEGIBLE, ..ElementoEspera::default() },
        ];
        let _ = nv::llamada::objeto_esperar_varios(&mut elementos, plazo);
    }

    /// Lee todos los datagramas que llegaron. Devuelve si llegaron bytes de
    /// gdb para el núcleo.
    fn leer_datagramas(&mut self) -> Result<bool, ErrorRed> {
        let mut para_nucleo = false;
        loop {
            let datagrama = match self.socket.leer() {
                Ok(d) => d,
                Err(ErrorRed::Sistema(Error::DebeEsperar)) => return Ok(para_nucleo),
                Err(ErrorRed::Sistema(Error::ParCerrado)) => return Err(ErrorRed::Sistema(Error::ParCerrado)),
                // El aviso de un envío que no salió: lo cubre el reenvío.
                Err(_) => continue,
            };
            para_nucleo |= self.atender(datagrama.direccion, datagrama.puerto, &datagrama.datos);
        }
    }

    /// Cuenta y muestra un datagrama rechazado (el primero y uno de cada cien).
    fn rechazar(&mut self, ip: Ip4, puerto: u16, error: ErrorFormato) {
        self.rechazados += 1;
        if self.rechazados == 1 || self.rechazados % 100 == 0 {
            eprintln!(
                "depuracion-red: datagrama de {}:{} rechazado: {} ({} rechazados en total; {} ignorados)",
                texto_ip(&ip),
                puerto,
                error.texto(),
                self.rechazados,
                self.ignorados
            );
        }
    }

    /// Atiende un datagrama. Devuelve si trajo bytes para el núcleo.
    fn atender(&mut self, ip: Ip4, puerto: u16, d: &[u8]) -> bool {
        // La cabecera sin verificar solo sirve para elegir la clave.
        let cabecera = match protocolo::mirar(d) {
            Ok(c) => c,
            Err(_) => {
                self.ignorados += 1;
                return false;
            }
        };
        if cabecera.tipo == tipo::HOLA {
            self.saludo(ip, puerto, d);
            return false;
        }
        if !matches!(cabecera.tipo, tipo::DATOS | tipo::ACUSE | tipo::ADIOS) {
            self.ignorados += 1;
            return false;
        }
        let ahora = ahora_ns();
        let mut nuevos = Vec::new();
        let sesion = cabecera.sesion;
        // De la sesión actual.
        if let Some(par) = self.par.as_mut().filter(|p| p.es(ip, puerto, sesion)) {
            match par.extremo.recibir(d, ahora, &mut nuevos) {
                Ok(c) if c.tipo == tipo::ADIOS => {
                    self.terminar_por_adios();
                    return false;
                }
                Ok(_) => return self.hacia_el_nucleo(nuevos),
                Err(e) => {
                    self.rechazar(ip, puerto, e);
                    return false;
                }
            }
        }
        // La confirmación de un saludo: pasa a ser la sesión actual.
        let Some(i) = self.candidatos.iter().position(|p| p.es(ip, puerto, sesion)) else {
            self.ignorados += 1;
            return false;
        };
        match self.candidatos[i].extremo.recibir(d, ahora, &mut nuevos) {
            Ok(c) => {
                let nuevo = self.candidatos.remove(i);
                if let Some(viejo) = self.par.take() {
                    println!(
                        "depuracion-red: la sesión {:#x} de {}:{} se reemplaza por una nueva",
                        viejo.extremo.sesion(),
                        texto_ip(&viejo.ip),
                        viejo.puerto
                    );
                }
                self.hacia_nucleo.clear();
                println!(
                    "depuracion-red: sesión {:#x} con {}:{} confirmada con la clave (gdb por el puente)",
                    nuevo.extremo.sesion(),
                    texto_ip(&ip),
                    puerto
                );
                self.par = Some(nuevo);
                if c.tipo == tipo::ADIOS {
                    self.terminar_por_adios();
                    return false;
                }
                self.hacia_el_nucleo(nuevos)
            }
            Err(e) => {
                self.rechazar(ip, puerto, e);
                false
            }
        }
    }

    /// Un `HOLA`: si verifica con la clave, se contesta `HOLA_OK` y queda
    /// como saludo sin confirmar (la sesión actual sigue hasta que el puente
    /// confirme la nueva).
    fn saludo(&mut self, ip: Ip4, puerto: u16, d: &[u8]) {
        let (sesion, nc) = match protocolo::leer_hola(d, &self.clave) {
            Ok(leido) => leido,
            Err(e) => {
                self.rechazar(ip, puerto, e);
                return;
            }
        };
        // El mismo saludo repetido (se perdió el `HOLA_OK`): la misma respuesta.
        let repetido = self
            .par
            .iter()
            .chain(self.candidatos.iter())
            .find(|p| p.es(ip, puerto, sesion) && p.nc == nc)
            .map(|p| p.ns);
        let ns = match repetido {
            Some(ns) => ns,
            None => {
                let ns = match azar() {
                    Ok(ns) => ns,
                    Err(e) => {
                        eprintln!("depuracion-red: AzarObtener falló: {} ({:?}); no se contesta el saludo", e.nombre(), e);
                        return;
                    }
                };
                let claves = protocolo::claves_de_sesion(&self.clave, sesion, &nc, &ns);
                if self.candidatos.len() == MAX_CANDIDATOS {
                    self.candidatos.remove(0);
                }
                self.candidatos.retain(|p| !p.es(ip, puerto, sesion));
                self.candidatos.push(Par { ip, puerto, nc, ns, extremo: Extremo::de_nuvarok(sesion, &claves) });
                println!("depuracion-red: saludo de {}:{} (sesión {:#x}) con la clave; espera su confirmación", texto_ip(&ip), puerto, sesion);
                ns
            }
        };
        let respuesta = protocolo::armar_hola_ok(&self.clave, sesion, &nc, &ns);
        let _ = self.socket.enviar_a(ip, puerto, &respuesta);
    }

    fn terminar_por_adios(&mut self) {
        if let Some(par) = self.par.take() {
            let cuentas = par.extremo.cuentas();
            println!(
                "depuracion-red: sesión {:#x} terminada por el puente ({} bytes enviados, {} recibidos, {} paquetes reenviados)",
                par.extremo.sesion(),
                cuentas.bytes_enviados,
                cuentas.bytes_recibidos,
                cuentas.paquetes_reenviados
            );
        }
    }

    /// Guarda los bytes de gdb para el núcleo. Devuelve si hubo.
    fn hacia_el_nucleo(&mut self, nuevos: Vec<u8>) -> bool {
        if nuevos.is_empty() {
            return false;
        }
        if self.hacia_nucleo.len() + nuevos.len() > MAX_HACIA_NUCLEO {
            // No puede pasar con gdb (espera cada respuesta); si pasa, se
            // descarta lo más nuevo y se avisa.
            eprintln!(
                "depuracion-red: el núcleo no toma los bytes de gdb ({} esperando); se descartan {}",
                self.hacia_nucleo.len(),
                nuevos.len()
            );
            return false;
        }
        self.hacia_nucleo.extend_from_slice(&nuevos);
        true
    }
}
