//! Puente de depuración (corre en Arch, no en Nuvarok).
//!
//! Hace de servidor TCP local para gdb (`target remote :1234`) y pasa los
//! bytes, sin mirarlos, al programa `depuracion-red` de Nuvarok por UDP, con
//! el protocolo de `usuario/depuracion-red/src/protocolo.rs` (el mismo
//! archivo, incluido tal cual, con `autenticacion.rs`): cada datagrama
//! autenticado con HMAC-SHA-256 y la clave que el usuario puso en la opción
//! de arranque del núcleo `depuracion_red=<clave>`, con contador contra
//! repeticiones, y paquetes numerados con acuse y reenvío. Así gdb ve un
//! flujo sin pérdidas aunque la red pierda datagramas, y nadie sin la clave
//! puede hablar con el depurador del núcleo.
//!
//! Uso:
//!     puente-depuracion <dirección-de-nuvarok>[:puerto] --clave <clave> [--escuchar <dir:puerto>]
//!     puente-depuracion <dirección-de-nuvarok>[:puerto] --clave-archivo <archivo> [--escuchar <dir:puerto>]
//!
//! `--clave-archivo` lee la clave de la primera línea del archivo (así no
//! queda en la lista de procesos ni en el historial). Por omisión escucha en
//! 127.0.0.1:1234 y el puerto de Nuvarok es 20054. Atiende a un gdb a la
//! vez; al irse gdb, termina la sesión (`ADIOS`) y espera al siguiente.
//! Escribe en la salida de errores lo que pasa: la sesión, los reenvíos, los
//! datagramas rechazados y por qué termina cada cosa. La clave no la escribe
//! nunca.

extern crate alloc;

// Los mismos archivos que usa depuracion-red: un solo lugar para el
// protocolo y la autenticación. Algunas funciones solo las usa el lado de
// Nuvarok.
#[allow(dead_code)]
#[path = "../../../usuario/depuracion-red/src/autenticacion.rs"]
mod autenticacion;
#[allow(dead_code)]
#[path = "../../../usuario/depuracion-red/src/protocolo.rs"]
mod protocolo;

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use protocolo::{ErrorFormato, Extremo, NONCE, PUERTO, tipo};

/// Dónde escucha a gdb si no se dice otra cosa.
const ESCUCHAR_POR_OMISION: &str = "127.0.0.1:1234";
/// Cada cuánto se repite el `HOLA` mientras Nuvarok no contesta.
const REPETIR_HOLA: Duration = Duration::from_millis(500);
/// Cuánto se espera el `HOLA_OK`.
const ESPERA_HOLA: Duration = Duration::from_secs(10);
/// Vuelta del bucle cuando no llega nada.
const VUELTA: Duration = Duration::from_millis(5);
/// Largos de clave que acepta el núcleo (`MIN_CLAVE_DEPURACION_RED` y
/// `MAX_CLAVE_DEPURACION_RED` de `comun::llamadas`).
const MIN_CLAVE: usize = 16;
const MAX_CLAVE: usize = 64;

fn main() -> ExitCode {
    let argumentos: Vec<String> = std::env::args().skip(1).collect();
    let mut destino: Option<String> = None;
    let mut escuchar = String::from(ESCUCHAR_POR_OMISION);
    let mut clave: Option<Vec<u8>> = None;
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
            "--clave" => {
                i += 1;
                match argumentos.get(i) {
                    Some(valor) => clave = Some(valor.as_bytes().to_vec()),
                    None => return uso("falta la clave después de --clave"),
                }
            }
            "--clave-archivo" => {
                i += 1;
                let Some(ruta) = argumentos.get(i) else {
                    return uso("falta el archivo después de --clave-archivo");
                };
                match std::fs::read_to_string(ruta) {
                    Ok(texto) => clave = Some(texto.lines().next().unwrap_or("").trim().as_bytes().to_vec()),
                    Err(e) => return falla(&format!("no se pudo leer la clave de «{ruta}»: {e}")),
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
    let Some(clave) = clave else {
        return uso("falta la clave (--clave o --clave-archivo): la misma de la opción de arranque depuracion_red del núcleo");
    };
    if !(MIN_CLAVE..=MAX_CLAVE).contains(&clave.len()) {
        return uso(&format!(
            "la clave tiene {} bytes; el núcleo solo acepta claves de {MIN_CLAVE} a {MAX_CLAVE} bytes sin espacios",
            clave.len()
        ));
    }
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
        match sesion(gdb, nuvarok, &clave) {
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
        "uso: puente-depuracion <dirección-de-nuvarok>[:puerto] (--clave <clave> | --clave-archivo <archivo>) [--escuchar <dir:puerto>]\n\
         \x20 la clave es la de la opción de arranque del núcleo depuracion_red=<clave> ({MIN_CLAVE} a {MAX_CLAVE} bytes)\n\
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

/// Bytes al azar del sistema (`/dev/urandom`).
fn azar<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("no se pudo leer /dev/urandom: {e}"))?;
    Ok(bytes)
}

/// Una sesión nueva al azar (distinta de 0).
fn nueva_sesion() -> Result<u32, String> {
    Ok(u32::from_ne_bytes(azar::<4>()?) | 1)
}

/// Atiende a un gdb hasta que se va o Nuvarok deja de contestar.
fn sesion(mut gdb: TcpStream, nuvarok: SocketAddr, clave: &[u8]) -> Result<String, String> {
    let local: SocketAddr = if nuvarok.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().map_err(|e| format!("{e}"))?;
    let udp = UdpSocket::bind(local).map_err(|e| format!("no se pudo abrir el socket UDP: {e}"))?;
    udp.connect(nuvarok).map_err(|e| format!("UDP hacia {nuvarok}: {e}"))?;
    udp.set_read_timeout(Some(VUELTA)).map_err(|e| format!("{e}"))?;
    gdb.set_nonblocking(true).map_err(|e| format!("{e}"))?;
    let _ = gdb.set_nodelay(true);

    // Saludo: HOLA con Nc al azar hasta un HOLA_OK que verifique con la
    // clave y traiga el mismo Nc.
    let numero = nueva_sesion()?;
    let nc: [u8; NONCE] = azar()?;
    let hola = protocolo::armar_hola(clave, numero, &nc);
    let empezo = Instant::now();
    let mut ultimo_hola: Option<Instant> = None;
    let mut bufer = [0u8; 2048];
    let mut rechazados = 0u64;
    let ns = loop {
        if empezo.elapsed() > ESPERA_HOLA {
            return Err(format!(
                "Nuvarok no contestó el saludo en {} s (¿arrancó con la opción depuracion_red=<clave>?, ¿la clave es la misma?, ¿depuracion-red corre?, ¿la dirección {nuvarok} es la de Nuvarok?, ¿hay ruta?; {rechazados} respuestas rechazadas)",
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
            Ok(n) => match protocolo::leer_hola_ok(&bufer[..n], clave, numero, &nc) {
                Ok(ns) => break ns,
                Err(e) => {
                    rechazados += 1;
                    eprintln!("puente-depuracion: respuesta al saludo rechazada: {}", e.texto());
                }
            },
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            // Un ICMP «puerto inalcanzable» de un envío anterior: se sigue intentando.
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
            Err(e) => return Err(format!("UDP: {e}")),
        }
    };
    let claves = protocolo::claves_de_sesion(clave, numero, &nc, &ns);
    eprintln!("puente-depuracion: sesión {numero:#x} con Nuvarok en {nuvarok}, autenticada con la clave");

    let reloj = Instant::now();
    let mut extremo = Extremo::del_puente(numero, &claves);
    // Confirma la sesión enseguida: Nuvarok la toma como actual con el
    // primer datagrama válido de ella.
    extremo.pedir_acuse();
    let mut desde_gdb = [0u8; 4096];
    let mut para_gdb: Vec<u8> = Vec::new();
    let mut rechazados = 0u64;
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
            Ok(n) => match protocolo::mirar(&bufer[..n]) {
                // Un HOLA_OK repetido del saludo: nada que hacer.
                Ok(c) if c.tipo == tipo::HOLA_OK => {}
                Ok(c) if c.sesion == numero => match extremo.recibir(&bufer[..n], ns_desde(reloj), &mut para_gdb) {
                    Ok(c) if c.tipo == tipo::ADIOS => break String::from("Nuvarok terminó la sesión"),
                    Ok(_) => {}
                    Err(e) => rechazar(&mut rechazados, e),
                },
                Ok(c) => eprintln!("puente-depuracion: datagrama ajeno a la sesión (tipo {}, sesión {:#x})", c.tipo, c.sesion),
                Err(e) => rechazar(&mut rechazados, e),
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
    for _ in 0..3 {
        let adios = extremo.datagrama(tipo::ADIOS, 0, &[]);
        let _ = udp.send(&adios);
    }
    let c = extremo.cuentas();
    eprintln!(
        "puente-depuracion: {} bytes a Nuvarok y {} de Nuvarok; {} paquetes enviados, {} reenviados, {} recibidos, {} descartados; {} datagramas rechazados por la etiqueta y {} por repetidos",
        c.bytes_enviados,
        c.bytes_recibidos,
        c.paquetes_enviados,
        c.paquetes_reenviados,
        c.paquetes_recibidos,
        c.paquetes_descartados,
        c.rechazados_autenticacion,
        c.rechazados_repeticion
    );
    Ok(motivo)
}

/// Cuenta y muestra un datagrama rechazado (el primero y uno de cada cien).
fn rechazar(rechazados: &mut u64, e: ErrorFormato) {
    *rechazados += 1;
    if *rechazados == 1 || *rechazados % 100 == 0 {
        eprintln!("puente-depuracion: datagrama rechazado: {} ({} en total)", e.texto(), rechazados);
    }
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
