//! Puente de depuración (corre en Arch, no en Nuvarok).
//!
//! Hace de servidor TCP local para gdb (`target remote :1234`) y pasa los
//! bytes, sin mirarlos, al programa `depuracion-red` de Nuvarok por UDP, con
//! el protocolo de paquetes numerados con acuse y reenvío de
//! `usuario/depuracion-red/src/protocolo.rs` (el mismo archivo, incluido tal
//! cual). Así gdb ve un flujo sin pérdidas aunque la red pierda datagramas.
//!
//! Uso:
//!     puente-depuracion <dirección-de-nuvarok>[:puerto] [--escuchar <dir:puerto>]
//!
//! Por omisión escucha en 127.0.0.1:1234 y el puerto de Nuvarok es 20054.
//! Atiende a un gdb a la vez; al irse gdb, termina la sesión (`ADIOS`) y
//! espera al siguiente. Escribe en la salida de errores lo que pasa: la
//! sesión, los reenvíos y por qué termina cada cosa.

extern crate alloc;

// El mismo archivo que usa depuracion-red: un solo lugar para el protocolo.
// Algunas funciones solo las usa el lado de Nuvarok.
#[allow(dead_code)]
#[path = "../../../usuario/depuracion-red/src/protocolo.rs"]
mod protocolo;

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use protocolo::{Cabecera, Extremo, PUERTO, tipo};

/// Dónde escucha a gdb si no se dice otra cosa.
const ESCUCHAR_POR_OMISION: &str = "127.0.0.1:1234";
/// Cada cuánto se repite el `HOLA` mientras Nuvarok no contesta.
const REPETIR_HOLA: Duration = Duration::from_millis(500);
/// Cuánto se espera el `HOLA_OK`.
const ESPERA_HOLA: Duration = Duration::from_secs(10);
/// Vuelta del bucle cuando no llega nada.
const VUELTA: Duration = Duration::from_millis(5);

fn main() -> ExitCode {
    let argumentos: Vec<String> = std::env::args().skip(1).collect();
    let mut destino: Option<String> = None;
    let mut escuchar = String::from(ESCUCHAR_POR_OMISION);
    let mut i = 0;
    while i < argumentos.len() {
        match argumentos[i].as_str() {
            "--escuchar" => {
                i += 1;
                match argumentos.get(i) {
                    Some(valor) => escuchar = valor.clone(),
                    None => return uso("falta la dirección después de --escuchar"),
                }
            }
            "-h" | "--ayuda" => return uso(""),
            otro if destino.is_none() => destino = Some(otro.to_string()),
            otro => return uso(&format!("argumento de más: {otro}")),
        }
        i += 1;
    }
    let Some(destino) = destino else {
        return uso("falta la dirección de Nuvarok");
    };
    let con_puerto = if destino.contains(':') { destino.clone() } else { format!("{destino}:{PUERTO}") };
    let nuvarok = match con_puerto.to_socket_addrs().map(|mut d| d.next()) {
        Ok(Some(d)) => d,
        Ok(None) => return falla(&format!("«{con_puerto}» no da ninguna dirección")),
        Err(e) => return falla(&format!("no se entiende la dirección «{con_puerto}»: {e}")),
    };
    let oyente = match TcpListener::bind(&escuchar) {
        Ok(o) => o,
        Err(e) => return falla(&format!("no se puede escuchar en {escuchar}: {e}")),
    };
    eprintln!("puente-depuracion: Nuvarok en {nuvarok} (UDP); gdb se conecta con «target remote {escuchar}»");
    loop {
        let (gdb, de) = match oyente.accept() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("puente-depuracion: falló aceptar una conexión: {e}");
                continue;
            }
        };
        eprintln!("puente-depuracion: gdb conectado desde {de}");
        match sesion(gdb, nuvarok) {
            Ok(motivo) => eprintln!("puente-depuracion: sesión terminada: {motivo}"),
            Err(e) => eprintln!("puente-depuracion: sesión terminada por un error: {e}"),
        }
        eprintln!("puente-depuracion: esperando al próximo gdb en {escuchar}");
    }
}

fn uso(problema: &str) -> ExitCode {
    if !problema.is_empty() {
        eprintln!("puente-depuracion: {problema}");
    }
    eprintln!(
        "uso: puente-depuracion <dirección-de-nuvarok>[:puerto] [--escuchar <dir:puerto>]\n\
         \x20 por omisión el puerto de Nuvarok es {PUERTO} y gdb se conecta a {ESCUCHAR_POR_OMISION}\n\
         \x20 en gdb: target remote {ESCUCHAR_POR_OMISION}"
    );
    if problema.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

fn falla(texto: &str) -> ExitCode {
    eprintln!("puente-depuracion: {texto}");
    ExitCode::FAILURE
}

/// Nanosegundos monotónicos desde `inicio`.
fn ns_desde(inicio: Instant) -> u64 {
    inicio.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Una sesión nueva distinta de la anterior: hora y número de proceso.
fn nueva_sesion() -> u32 {
    let ns = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let mezcla = ns ^ (u64::from(std::process::id()) << 32) ^ 0x9e37_79b9_7f4a_7c15;
    (mezcla ^ (mezcla >> 29) ^ (mezcla >> 47)) as u32 | 1
}

/// Atiende a un gdb hasta que se va o Nuvarok deja de contestar.
fn sesion(mut gdb: TcpStream, nuvarok: SocketAddr) -> Result<String, String> {
    let local: SocketAddr = if nuvarok.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().map_err(|e| format!("{e}"))?;
    let udp = UdpSocket::bind(local).map_err(|e| format!("no se pudo abrir el socket UDP: {e}"))?;
    udp.connect(nuvarok).map_err(|e| format!("UDP hacia {nuvarok}: {e}"))?;
    udp.set_read_timeout(Some(VUELTA)).map_err(|e| format!("{e}"))?;
    gdb.set_nonblocking(true).map_err(|e| format!("{e}"))?;
    let _ = gdb.set_nodelay(true);

    // Saludo.
    let numero = nueva_sesion();
    let hola = protocolo::armar(&Cabecera { tipo: tipo::HOLA, sesion: numero, ..Cabecera::default() }, &[]);
    let empezo = Instant::now();
    let mut ultimo_hola: Option<Instant> = None;
    let mut bufer = [0u8; 2048];
    loop {
        if empezo.elapsed() > ESPERA_HOLA {
            return Err(format!(
                "Nuvarok no contestó el saludo en {} s (¿depuracion-red corre?, ¿la dirección {nuvarok} es la de Nuvarok?, ¿hay ruta?)",
                ESPERA_HOLA.as_secs()
            ));
        }
        if ultimo_hola.is_none_or(|t| t.elapsed() >= REPETIR_HOLA) {
            if let Err(e) = udp.send(&hola) {
                eprintln!("puente-depuracion: no salió el saludo: {e}");
            }
            ultimo_hola = Some(Instant::now());
        }
        match udp.recv(&mut bufer) {
            Ok(n) => match protocolo::leer(&bufer[..n]) {
                Ok((c, _)) if c.tipo == tipo::HOLA_OK && c.sesion == numero => break,
                Ok(_) => {}
                Err(e) => eprintln!("puente-depuracion: datagrama que no se entiende: {}", e.texto()),
            },
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            // Un ICMP «puerto inalcanzable» de un envío anterior: se sigue intentando.
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
            Err(e) => return Err(format!("UDP: {e}")),
        }
    }
    eprintln!("puente-depuracion: sesión {numero:#x} con Nuvarok en {nuvarok}");

    let reloj = Instant::now();
    let mut extremo = Extremo::nuevo(numero);
    let mut desde_gdb = [0u8; 4096];
    let mut para_gdb: Vec<u8> = Vec::new();
    let motivo = loop {
        // De gdb a Nuvarok.
        match gdb.read(&mut desde_gdb) {
            Ok(0) => break String::from("gdb cerró la conexión"),
            Ok(n) => extremo.encolar(&desde_gdb[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => break format!("gdb: {e}"),
        }
        // De Nuvarok a gdb.
        match udp.recv(&mut bufer) {
            Ok(n) => match protocolo::leer(&bufer[..n]) {
                Ok((c, carga)) if c.sesion == numero && matches!(c.tipo, tipo::DATOS | tipo::ACUSE) => {
                    extremo.recibir(&c, carga, ns_desde(reloj), &mut para_gdb);
                }
                Ok((c, _)) if c.tipo == tipo::HOLA_OK => {}
                Ok((c, _)) => eprintln!("puente-depuracion: datagrama ajeno a la sesión (tipo {}, sesión {:#x})", c.tipo, c.sesion),
                Err(e) => eprintln!("puente-depuracion: datagrama que no se entiende: {}", e.texto()),
            },
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionRefused) => {}
            Err(e) => break format!("UDP: {e}"),
        }
        if !para_gdb.is_empty() {
            match escribir_todo(&mut gdb, &para_gdb) {
                Ok(()) => para_gdb.clear(),
                Err(e) => break format!("gdb: {e}"),
            }
        }
        extremo.salientes(ns_desde(reloj), |d| {
            let _ = udp.send(&d);
        });
        if extremo.agotado() {
            break format!(
                "Nuvarok dejó de contestar ({} vueltas de reenvío sin avance)",
                protocolo::MAX_REENVIOS
            );
        }
    };
    let adios = protocolo::armar(&extremo.cabecera(tipo::ADIOS, 0), &[]);
    for _ in 0..3 {
        let _ = udp.send(&adios);
    }
    let c = extremo.cuentas();
    eprintln!(
        "puente-depuracion: {} bytes a Nuvarok y {} de Nuvarok; {} paquetes enviados, {} reenviados, {} recibidos, {} descartados",
        c.bytes_enviados, c.bytes_recibidos, c.paquetes_enviados, c.paquetes_reenviados, c.paquetes_recibidos, c.paquetes_descartados
    );
    Ok(motivo)
}

/// Escribe todo en el socket de gdb (que no bloquea).
fn escribir_todo(gdb: &mut TcpStream, mut bytes: &[u8]) -> std::io::Result<()> {
    while !bytes.is_empty() {
        match gdb.write(bytes) {
            Ok(0) => return Err(std::io::Error::new(ErrorKind::WriteZero, "gdb no acepta más bytes")),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
