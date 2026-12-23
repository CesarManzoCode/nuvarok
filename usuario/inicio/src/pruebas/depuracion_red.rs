//! Depuración por red: el transporte del depurador del núcleo entregado a
//! modo usuario y el programa `depuracion-red` que lo expone por UDP.
//!
//! Solo lo seguro, sin detener nunca la máquina:
//! - conecta el transporte (`DepuracionConectar`) y comprueba sus rechazos
//!   (otro transporte a la vez, modo desconocido, recurso de otra parte) y
//!   el candado de la red: sin la opción de arranque `depuracion_red=<clave>`
//!   un transporte con `modo_depurador::RED` se niega (`NoEncontrado`) y no
//!   queda nada conectado; con ella entrega una clave de largo válido (que no
//!   se muestra);
//! - le manda al depurador por el transporte, con la máquina en marcha,
//!   pedidos del protocolo de gdb (`qOffsets`, lectura de memoria `m` del
//!   código del núcleo dos veces, registros `g` y `?`) y comprueba cada
//!   respuesta: acuse `+`, suma de comprobación y contenido;
//! - lo suelta y lo vuelve a conectar;
//! - la autenticación (`depuracion_red::autenticacion`): SHA-256 y
//!   HMAC-SHA-256 contra los vectores de FIPS 180-2 y RFC 4231, y la ventana
//!   contra repeticiones;
//! - el protocolo de paquetes numerados y autenticados sobre UDP
//!   (`depuracion_red::protocolo`) en este mismo proceso, con pérdidas,
//!   repeticiones y desorden simulados, y los datagramas que tiene que
//!   rechazar: otra clave, un byte cambiado, repeticiones, otra sesión,
//!   devueltos a quien los mandó, un saludo con otra clave o que contesta a
//!   otro saludo;
//! - lanza `depuracion-red` y comprueba: sin la opción, que avisa apagado y
//!   el puerto UDP 20054 y el transporte quedan libres; con ella, que tomó el
//!   transporte y abrió el socket UDP del puerto elegido.
//!
//! Ningún pedido pone puntos de parada ni pide Ctrl-C, `c` o `s`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{TipoRecurso, modo_depurador, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Recurso, TransporteDepuracion};

use depuracion_red::autenticacion::{ANCHO_VENTANA, Hmac, Sha256, VentanaRepeticion, iguales};
use depuracion_red::protocolo::{self, Cabecera, ErrorFormato, Extremo, MAX_CARGA, NONCE, PUERTO, tipo};
use depuracion_red::{ARCHIVO, entrega, leer_estado};
use red::ErrorRed;

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::pruebas::red::Prueba as PruebaRed;

/// Cuánto se espera la respuesta del depurador a un pedido.
const ESPERA_RESPUESTA_MS: u64 = 2000;
/// Cuánto se espera a que `depuracion-red` avise que quedó listo.
const ESPERA_LISTO_MS: u64 = 5000;
/// Bytes que se leen del código del núcleo.
const BYTES_LEIDOS: usize = 16;
/// Registros de la respuesta a `g`: 16 generales y rip de 8 bytes, y siete de 4.
const HEX_REGISTROS: usize = 17 * 16 + 7 * 8;
/// Mitad alta del espacio de direcciones (núcleo).
const MITAD_ALTA: u64 = 0xffff_8000_0000_0000;

/// Lo que queda vivo de esta sección: el programa corriendo.
pub struct Prueba {
    _lanzado: Lanzado,
}

/// Lanza el programa sin probarlo (solo con la opción `depuracion_red`).
pub fn encender(ctx: &Ctx, programas: &[ProgramaInicial], red: &PruebaRed) -> Result<Prueba, Falla> {
    let mut lanzado = None;
    lanzar_programa(ctx, programas, red, &mut lanzado)?;
    lanzado.map(|l| Prueba { _lanzado: l }).ok_or_else(|| Falla::texto("no quedó lanzado"))
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    red: Option<&PruebaRed>,
) -> Option<Prueba> {
    informe.seccion("depuración por red (transporte del depurador en modo usuario)");
    let mut transporte: Option<TransporteDepuracion> = None;
    informe.probar("Conectar el transporte (DepuracionConectar) y sus rechazos", || conectar(ctx, &mut transporte));
    // Si el usuario encendió la depuración por red (opción `depuracion_red`).
    let mut red_encendida: Option<bool> = None;
    informe.probar("Por la red solo con la opción de arranque depuracion_red=<clave>", || {
        candado_de_la_red(ctx, transporte.take(), &mut red_encendida, &mut transporte)
    });
    if let Some(t) = transporte.as_ref() {
        informe.probar_con("Pedidos por el transporte sin detener la máquina: qOffsets, memoria (m), registros (g) y ?", |detalle| {
            pedidos(t, detalle)
        });
    }
    informe.probar("Soltar el transporte y volver a conectarlo", || reconectar(ctx, transporte.take()));
    informe.probar("SHA-256 y HMAC-SHA-256 (FIPS 180-2, RFC 4231) y ventana contra repeticiones", autenticacion);
    informe.probar("Protocolo UDP: secuencias, acuses y reenvío con pérdidas simuladas, todo autenticado", protocolo_simulado);
    informe.probar("Protocolo UDP: datagramas que se rechazan (formato, clave, byte cambiado, repetición, reflejo)", rechazos_de_formato);
    let Some(red) = red else {
        informe.probar("Lanzar depuracion-red", || {
            Err(Falla::texto("no hay servicio de red (su sección falló): depuracion-red no tiene con qué abrir el socket"))
        });
        return None;
    };
    let mut lanzado: Option<Lanzado> = None;
    match red_encendida {
        Some(true) => informe.probar(
            "Lanzar depuracion-red (opción depuracion_red puesta): toma el transporte y abre el socket UDP del puerto elegido",
            || lanzar_programa(ctx, programas, red, &mut lanzado),
        ),
        Some(false) => informe.probar(
            "Lanzar depuracion-red sin la opción depuracion_red: avisa apagado y el puerto UDP y el transporte quedan libres",
            || lanzar_apagado(ctx, programas, red, &mut lanzado),
        ),
        None => informe.probar("Lanzar depuracion-red", || {
            Err(Falla::texto("no se supo si la opción depuracion_red está puesta (falló la prueba anterior): no se lanza"))
        }),
    }
    lanzado.map(|l| Prueba { _lanzado: l })
}

/// El recurso de depuración, derivado del raíz.
fn recurso(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?.derivar(TipoRecurso::Depuracion).en("RecursoDerivar(Depuracion)")
}

fn esperar_error<T>(resultado: Result<T, Error>, esperado: Error, que: &str) -> Result<(), Falla> {
    match resultado {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba {} y dio {}", que, esperado.nombre(), e.nombre()))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba {} y salió bien", que, esperado.nombre()))),
    }
}

fn conectar(ctx: &Ctx, salida: &mut Option<TransporteDepuracion>) -> R {
    let recurso = recurso(ctx)?;
    esperar_error(recurso.depuracion_conectar(7).map(|_| ()), Error::ArgumentoInvalido, "DepuracionConectar(modo 7)")?;
    let otra_parte = ctx.raiz()?.derivar(TipoRecurso::Estadisticas).en("RecursoDerivar(Estadisticas)")?;
    esperar_error(
        otra_parte.depuracion_conectar(modo_depurador::GDB).map(|_| ()),
        Error::SinDerechos,
        "DepuracionConectar con un recurso de estadísticas",
    )?;
    let transporte = recurso.depuracion_conectar(modo_depurador::GDB).en("DepuracionConectar(gdb)")?;
    esperar_error(
        recurso.depuracion_conectar(modo_depurador::MONITOR).map(|_| ()),
        Error::YaExiste,
        "un segundo DepuracionConectar",
    )?;
    let tipo = transporte.tipo().en("ManijaInfo(transporte)")?;
    exigir(tipo == TransporteDepuracion::TIPO, || format!("el transporte es de tipo {:?}", tipo))?;
    *salida = Some(transporte);
    Ok(dice(
        "conectó el transporte con protocolo gdb; rechazó el modo 7 (ArgumentoInvalido), un recurso de estadísticas (SinDerechos) y un segundo transporte (YaExiste)",
        "objeto TransporteDepuracion",
    ))
}

/// Sin la opción `depuracion_red` un transporte por la red se niega y no
/// deja nada conectado; con ella entrega una clave de largo válido. Suelta
/// el transporte de la prueba anterior para probarlo y lo vuelve a conectar.
fn candado_de_la_red(
    ctx: &Ctx,
    anterior: Option<TransporteDepuracion>,
    encendida: &mut Option<bool>,
    salida: &mut Option<TransporteDepuracion>,
) -> R {
    drop(anterior);
    let recurso = recurso(ctx)?;
    let texto = match recurso.depuracion_conectar_red(modo_depurador::GDB) {
        Err(Error::NoEncontrado) => {
            // No quedó nada conectado: uno normal entra.
            let normal = recurso
                .depuracion_conectar(modo_depurador::GDB)
                .en("DepuracionConectar(gdb) tras el rechazo por la red")?;
            *salida = Some(normal);
            *encendida = Some(false);
            String::from(
                "sin la opción depuracion_red el núcleo negó el transporte por la red (NoEncontrado) y no dejó nada conectado: el depurador no se expone por la red",
            )
        }
        Err(e) => return Err(Falla::con_error("DepuracionConectar(gdb | RED)", e)),
        Ok((transporte, clave)) => {
            exigir(
                (nv::interfaz::MIN_CLAVE_DEPURACION_RED..=nv::interfaz::MAX_CLAVE_DEPURACION_RED).contains(&clave.len()),
                || format!("la clave entregada tiene {} bytes", clave.len()),
            )?;
            esperar_error(
                recurso.depuracion_conectar(modo_depurador::GDB).map(|_| ()),
                Error::YaExiste,
                "un transporte normal con el de la red conectado",
            )?;
            drop(transporte);
            let normal = recurso
                .depuracion_conectar(modo_depurador::GDB)
                .en("DepuracionConectar(gdb) tras soltar el de la red")?;
            *salida = Some(normal);
            *encendida = Some(true);
            format!(
                "con la opción depuracion_red el núcleo entregó el transporte por la red y una clave de {} bytes (no se muestra)",
                clave.len()
            )
        }
    };
    // Por la red sin lugar para la clave (la biblioteca normal pasa
    // capacidad 0): sin la opción se niega por la opción; con ella, por la
    // capacidad, antes de conectar nada.
    let esperado = if *encendida == Some(true) { Error::ArgumentoInvalido } else { Error::NoEncontrado };
    esperar_error(
        recurso.depuracion_conectar(modo_depurador::GDB | modo_depurador::RED).map(|_| ()),
        esperado,
        "DepuracionConectar(gdb | RED) sin lugar para la clave",
    )?;
    Ok(dice(texto, if *encendida == Some(true) { "depuración por red encendida" } else { "depuración por red apagada" }))
}

/// Paquete del protocolo de gdb: `$datos#suma`.
fn paquete(datos: &str) -> Vec<u8> {
    let suma = datos.bytes().fold(0u8, |s, b| s.wrapping_add(b));
    let mut p = Vec::with_capacity(datos.len() + 4);
    p.push(b'$');
    p.extend_from_slice(datos.as_bytes());
    p.extend_from_slice(format!("#{:02x}", suma).as_bytes());
    p
}

/// Manda un pedido y espera la respuesta. Exige el acuse `+` antes del
/// paquete y la suma correcta; devuelve los datos.
fn pedir(t: &TransporteDepuracion, datos: &str) -> Result<String, Falla> {
    let mut pendiente = paquete(datos);
    let mut recibido: Vec<u8> = Vec::new();
    let mut bufer = vec![0u8; 8192];
    let inicio = Instante::ahora();
    loop {
        let (escritos, tomados) = t.intercambiar(&pendiente, &mut bufer, 20_000_000).en("DepuracionIntercambiar")?;
        pendiente.drain(..tomados);
        recibido.extend_from_slice(&bufer[..escritos]);
        if let Some(respuesta) = respuesta_completa(&recibido)? {
            return Ok(respuesta);
        }
        if inicio.transcurrido() > Duracion::desde_ms(ESPERA_RESPUESTA_MS) {
            return Err(Falla::texto(format!(
                "«{}»: sin respuesta completa en {} ms (llegó: {:?})",
                datos,
                ESPERA_RESPUESTA_MS,
                String::from_utf8_lossy(&recibido)
            )));
        }
    }
}

/// Si `bytes` tiene el acuse y un paquete completo, sus datos.
fn respuesta_completa(bytes: &[u8]) -> Result<Option<String>, Falla> {
    let Some(&primero) = bytes.first() else {
        return Ok(None);
    };
    match primero {
        b'+' => {}
        b'-' => return Err(Falla::texto("el depurador rechazó la suma del pedido (-)")),
        otro => return Err(Falla::texto(format!("se esperaba el acuse «+» y llegó {:#04x}", otro))),
    }
    let Some(inicio) = bytes.iter().position(|&b| b == b'$') else {
        return Ok(None);
    };
    let Some(numeral) = bytes[inicio..].iter().position(|&b| b == b'#').map(|p| inicio + p) else {
        return Ok(None);
    };
    if bytes.len() < numeral + 3 {
        return Ok(None);
    }
    let datos = &bytes[inicio + 1..numeral];
    let suma = datos.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    let llegada = core::str::from_utf8(&bytes[numeral + 1..numeral + 3]).ok().and_then(|t| u8::from_str_radix(t, 16).ok());
    exigir(llegada == Some(suma), || format!("suma de la respuesta {:?}, calculada {:02x}", llegada, suma))?;
    Ok(Some(String::from_utf8_lossy(datos).into_owned()))
}

/// Valor little endian de `bytes` pares hexadecimales; `None` si alguno es `xx`.
fn valor_le(texto: &str) -> Option<u64> {
    let mut valor = 0u64;
    for (i, par) in texto.as_bytes().chunks(2).enumerate() {
        let byte = u8::from_str_radix(core::str::from_utf8(par).ok()?, 16).ok()?;
        valor |= u64::from(byte) << (8 * i);
    }
    Some(valor)
}

fn pedidos(t: &TransporteDepuracion, detalle: &mut Vec<String>) -> R {
    let inicio = Instante::ahora();
    // Dirección de carga del núcleo.
    let offsets = pedir(t, "qOffsets")?;
    detalle.push(format!("qOffsets → {}", offsets));
    let base = offsets
        .strip_prefix("Text=")
        .and_then(|r| r.split(';').next())
        .and_then(|h| u64::from_str_radix(h, 16).ok())
        .ok_or_else(|| Falla::texto(format!("qOffsets no trae Text=: {}", offsets)))?;
    exigir(base >= MITAD_ALTA, || format!("el núcleo estaría cargado en {:#x}, fuera de la mitad alta", base))?;

    // Registros de la CPU que atiende, en este momento.
    let registros = pedir(t, "g")?;
    exigir(registros.len() == HEX_REGISTROS, || {
        format!("«g» devolvió {} caracteres (se esperaban {})", registros.len(), HEX_REGISTROS)
    })?;
    exigir(&registros[..16] == "xxxxxxxxxxxxxxxx", || {
        format!("rax debía estar «no disponible» con la máquina en marcha y vino {}", &registros[..16])
    })?;
    let rsp = valor_le(&registros[7 * 16..8 * 16]).ok_or_else(|| Falla::texto("rsp no disponible"))?;
    let rip = valor_le(&registros[16 * 16..17 * 16]).ok_or_else(|| Falla::texto("rip no disponible"))?;
    let cs = valor_le(&registros[17 * 16 + 8..17 * 16 + 16]).ok_or_else(|| Falla::texto("cs no disponible"))?;
    exigir(rip >= MITAD_ALTA && rsp >= MITAD_ALTA, || {
        format!("rip {:#x} y rsp {:#x} debían ser del núcleo (dentro de la llamada del transporte)", rip, rsp)
    })?;
    exigir(cs & 3 == 0, || format!("cs {:#x} no es de anillo 0", cs))?;
    detalle.push(format!("g → rip {:#x}, rsp {:#x}, cs {:#x}; los generales «no disponibles»", rip, rsp, cs));

    // Memoria: el código del núcleo en `rip` (es de solo lectura: dos
    // lecturas dan lo mismo).
    exigir(rip >= base, || format!("rip {:#x} está antes de la base del núcleo {:#x}", rip, base))?;
    let pedido_m = format!("m{:x},{:x}", rip, BYTES_LEIDOS);
    let memoria = pedir(t, &pedido_m)?;
    exigir(memoria.len() == 2 * BYTES_LEIDOS && memoria.bytes().all(|b| b.is_ascii_hexdigit()), || {
        format!("«{}» devolvió «{}» (se esperaban {} hexadecimales)", pedido_m, memoria, 2 * BYTES_LEIDOS)
    })?;
    let otra_vez = pedir(t, &pedido_m)?;
    exigir(otra_vez == memoria, || format!("dos lecturas del código del núcleo dieron «{}» y «{}»", memoria, otra_vez))?;
    detalle.push(format!("{} → {}", pedido_m, memoria));
    let invalida = pedir(t, "m10,8")?;
    exigir(invalida.starts_with('E'), || format!("leer la dirección 0x10 (de usuario) devolvió «{}» y no un error", invalida))?;

    let estado = pedir(t, "?")?;
    exigir(estado.starts_with("T00"), || format!("«?» con la máquina en marcha devolvió «{}» (se esperaba T00…)", estado))?;
    detalle.push(format!("? → {}", estado));
    let hilos = pedir(t, "qfThreadInfo")?;
    exigir(hilos.starts_with('m'), || format!("qfThreadInfo devolvió «{}»", hilos))?;
    detalle.push(format!("qfThreadInfo → {}", hilos));
    Ok(dice(
        "pidió qOffsets, m (dos veces y una dirección de usuario), g, ? y qfThreadInfo por el transporte; cada respuesta con acuse y suma correctos",
        format!("núcleo en {:#x}; rip {:#x}; todo en {}", base, rip, inicio.transcurrido()),
    ))
}

fn reconectar(ctx: &Ctx, transporte: Option<TransporteDepuracion>) -> R {
    drop(transporte);
    let recurso = recurso(ctx)?;
    let otro = recurso.depuracion_conectar(modo_depurador::MONITOR).en("DepuracionConectar tras soltar el anterior")?;
    drop(otro);
    let tercero = recurso.depuracion_conectar(modo_depurador::GDB).en("DepuracionConectar tras soltar el segundo")?;
    drop(tercero);
    Ok(dice("soltó el transporte y lo volvió a conectar dos veces (monitor y gdb)", "cada manija cerrada lo desconecta"))
}

/// Pasa datagramas de un extremo a otro, perdiendo uno de cada `perder`,
/// repitiendo uno de cada `repetir` e invirtiendo el orden de cada par.
struct Medio {
    cuenta: u64,
    perder: u64,
    repetir: u64,
    perdidos: u64,
}

impl Medio {
    fn pasar(&mut self, datagramas: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut salen = Vec::new();
        for d in datagramas {
            self.cuenta += 1;
            if self.cuenta % self.perder == 0 {
                self.perdidos += 1;
                continue;
            }
            if self.cuenta % self.repetir == 0 {
                salen.push(d.clone());
            }
            salen.push(d);
        }
        for par in salen.chunks_mut(2) {
            par.reverse();
        }
        salen
    }
}

/// Clave de prueba (no es la de la opción de arranque: esa no se usa aquí).
const CLAVE_PRUEBA: &[u8] = b"clave de prueba de inicio, 32 b";

/// Las claves de una sesión de prueba entre un puente y Nuvarok simulados.
fn sesion_de_prueba(sesion: u32) -> (Extremo, Extremo) {
    let nc = [0x11u8; NONCE];
    let ns = [0x22u8; NONCE];
    let claves = protocolo::claves_de_sesion(CLAVE_PRUEBA, sesion, &nc, &ns);
    (Extremo::del_puente(sesion, &claves), Extremo::de_nuvarok(sesion, &claves))
}

fn entregar(extremo: &mut Extremo, datagramas: Vec<Vec<u8>>, ahora: u64, recibido: &mut Vec<u8>) -> Result<(), Falla> {
    for d in datagramas {
        match extremo.recibir(&d, ahora, recibido) {
            Ok(_) => {}
            // Las repeticiones del medio se rechazan: es lo que tiene que pasar.
            Err(ErrorFormato::Repetido) => {}
            Err(e) => return Err(Falla::texto(format!("un datagrama propio no se aceptó: {}", e.texto()))),
        }
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn autenticacion() -> R {
    // FIPS 180-2, apéndice B.1 y B.2, y el mensaje vacío.
    let casos_sha: [(&[u8], &str); 3] = [
        (b"abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        (b"", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ];
    for (mensaje, esperado) in casos_sha {
        let obtenido = hex(&Sha256::de(mensaje));
        exigir(obtenido == esperado, || format!("SHA-256 de {:?}: {} (se esperaba {})", String::from_utf8_lossy(mensaje), obtenido, esperado))?;
    }
    // Un millón de «a» en trozos desparejos (FIPS 180-2, B.3): el relleno
    // cruzando bloques.
    let mut h = Sha256::nuevo();
    let trozo = [b'a'; 997];
    let mut faltan = 1_000_000usize;
    while faltan > 0 {
        let n = faltan.min(trozo.len());
        h.agregar(&trozo[..n]);
        faltan -= n;
    }
    let millon = hex(&h.terminar());
    exigir(millon == "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0", || {
        format!("SHA-256 de un millón de «a»: {}", millon)
    })?;
    // RFC 4231, casos 1, 2 y 6 (clave más larga que un bloque).
    let casos_hmac: [(Vec<u8>, &[u8], &str); 3] = [
        (vec![0x0b; 20], b"Hi There", "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"),
        (b"Jefe".to_vec(), b"what do ya want for nothing?", "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
        (
            vec![0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
        ),
    ];
    for (i, (clave, mensaje, esperado)) in casos_hmac.iter().enumerate() {
        let obtenido = hex(&Hmac::de(clave, mensaje));
        exigir(obtenido == *esperado, || format!("HMAC-SHA-256, caso {} del RFC 4231: {} (se esperaba {})", [1, 2, 6][i], obtenido, esperado))?;
    }
    exigir(iguales(b"abc", b"abc") && !iguales(b"abc", b"abd") && !iguales(b"abc", b"ab"), || {
        String::from("la comparación en tiempo constante se equivoca")
    })?;
    // Ventana contra repeticiones.
    let mut v = VentanaRepeticion::nueva();
    exigir(!v.aceptar(0), || String::from("aceptó el contador 0"))?;
    exigir(v.aceptar(1) && v.aceptar(3) && v.aceptar(2), || String::from("no aceptó 1, 3 y 2 (en desorden)"))?;
    exigir(!v.aceptar(2) && !v.aceptar(3), || String::from("aceptó dos veces el mismo contador"))?;
    exigir(v.aceptar(100), || String::from("no aceptó un salto hacia adelante"))?;
    exigir(v.aceptar(100 - (ANCHO_VENTANA - 1)), || String::from("no aceptó uno dentro de la ventana"))?;
    exigir(!v.aceptar(100 - ANCHO_VENTANA), || String::from("aceptó uno más viejo que la ventana"))?;
    Ok(dice(
        "SHA-256 (3 vectores y un millón de «a» en trozos), HMAC-SHA-256 (RFC 4231 casos 1, 2 y 6), comparación en tiempo constante y ventana contra repeticiones",
        format!("ventana de {} contadores", ANCHO_VENTANA),
    ))
}

fn protocolo_simulado() -> R {
    let (mut a, mut b) = sesion_de_prueba(0x5eed_0001);
    let de_a: Vec<u8> = (0..20_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
    let de_b: Vec<u8> = (0..5_000u32).map(|i| (i * 13 + 5) as u8).collect();
    a.encolar(&de_a);
    b.encolar(&de_b);
    let mut medio_ab = Medio { cuenta: 0, perder: 4, repetir: 7, perdidos: 0 };
    let mut medio_ba = Medio { cuenta: 0, perder: 5, repetir: 3, perdidos: 0 };
    let (mut en_b, mut en_a) = (Vec::new(), Vec::new());
    let mut ahora: u64 = 0;
    let mut vueltas = 0u32;
    while (en_b.len() < de_a.len() || en_a.len() < de_b.len()) && vueltas < 10_000 {
        vueltas += 1;
        let mut salen_a = Vec::new();
        a.salientes(ahora, |d| salen_a.push(d));
        let mut salen_b = Vec::new();
        b.salientes(ahora, |d| salen_b.push(d));
        entregar(&mut b, medio_ab.pasar(salen_a), ahora, &mut en_b)?;
        entregar(&mut a, medio_ba.pasar(salen_b), ahora, &mut en_a)?;
        ahora += 50_000_000;
        exigir(!a.agotado() && !b.agotado(), || format!("un extremo se dio por perdido en la vuelta {}", vueltas))?;
    }
    exigir(en_b == de_a, || format!("a → b: llegaron {} de {} bytes o en otro orden", en_b.len(), de_a.len()))?;
    exigir(en_a == de_b, || format!("b → a: llegaron {} de {} bytes o en otro orden", en_a.len(), de_b.len()))?;
    // Al final todo queda confirmado.
    for _ in 0..200 {
        let mut salen_a = Vec::new();
        a.salientes(ahora, |d| salen_a.push(d));
        let mut salen_b = Vec::new();
        b.salientes(ahora, |d| salen_b.push(d));
        entregar(&mut b, salen_a, ahora, &mut en_b)?;
        entregar(&mut a, salen_b, ahora, &mut en_a)?;
        ahora += 50_000_000;
        if a.en_vuelo() == 0 && b.en_vuelo() == 0 {
            break;
        }
    }
    exigir(a.en_vuelo() == 0 && b.en_vuelo() == 0, || {
        format!("quedaron bytes sin acuse: {} en a, {} en b", a.en_vuelo(), b.en_vuelo())
    })?;
    exigir(en_b.len() == de_a.len() && en_a.len() == de_b.len(), || String::from("llegaron bytes de más al confirmar"))?;
    let (ca, cb) = (a.cuentas(), b.cuentas());
    exigir(ca.rechazados_autenticacion == 0 && cb.rechazados_autenticacion == 0, || {
        format!("se rechazaron por la etiqueta {} y {} datagramas propios", ca.rechazados_autenticacion, cb.rechazados_autenticacion)
    })?;
    exigir(ca.rechazados_repeticion > 0 && cb.rechazados_repeticion > 0, || {
        String::from("el medio repitió datagramas y ningún extremo los rechazó como repetición")
    })?;
    Ok(dice(
        format!(
            "{} y {} bytes en los dos sentidos, en orden, con {} y {} datagramas perdidos, repetidos y en desorden",
            de_a.len(),
            de_b.len(),
            medio_ab.perdidos,
            medio_ba.perdidos
        ),
        format!(
            "{} vueltas; a: {} paquetes, {} reenviados, {} repeticiones rechazadas; b: {} paquetes, {} reenviados, {} descartados, {} repeticiones rechazadas",
            vueltas,
            ca.paquetes_enviados,
            ca.paquetes_reenviados,
            ca.rechazados_repeticion,
            cb.paquetes_enviados,
            cb.paquetes_reenviados,
            cb.paquetes_descartados,
            cb.rechazados_repeticion
        ),
    ))
}

/// Exige que `extremo` rechace `d` con `esperado`.
fn exigir_rechazo(extremo: &mut Extremo, d: &[u8], esperado: ErrorFormato, que: &str) -> R {
    let mut recibido = Vec::new();
    match extremo.recibir(d, 0, &mut recibido) {
        Err(e) if e == esperado => {}
        Err(e) => return Err(Falla::texto(format!("{}: se rechazó por «{}» y no por «{}»", que, e.texto(), esperado.texto()))),
        Ok(_) => return Err(Falla::texto(format!("{}: se aceptó", que))),
    }
    exigir(recibido.is_empty(), || format!("{}: entregó {} bytes", que, recibido.len()))?;
    Ok(dice("", ""))
}

fn rechazos_de_formato() -> R {
    // Formato.
    let cabecera = Cabecera { tipo: tipo::DATOS, sesion: 9, secuencia: 3, acuse: 4, contador: 5 };
    let bueno = protocolo::armar(&cabecera, b"hola", CLAVE_PRUEBA);
    let (c, carga) = protocolo::leer(&bueno, CLAVE_PRUEBA).map_err(|e| Falla::texto(e.texto()))?;
    exigir(c == cabecera && carga == b"hola", || format!("ida y vuelta de la cabecera: {:?}", c))?;
    exigir(protocolo::leer(&bueno[..10], CLAVE_PRUEBA) == Err(ErrorFormato::Corto), || String::from("aceptó un datagrama corto"))?;
    let mut magia = bueno.clone();
    magia[0] = b'X';
    exigir(protocolo::leer(&magia, CLAVE_PRUEBA) == Err(ErrorFormato::Magia), || String::from("aceptó otra magia"))?;
    let mut version = bueno.clone();
    version[4] = 1;
    exigir(protocolo::leer(&version, CLAVE_PRUEBA) == Err(ErrorFormato::Version(1)), || {
        String::from("aceptó la versión 1 (sin autenticación)")
    })?;
    let mut largo = bueno.clone();
    largo.push(0);
    exigir(protocolo::leer(&largo, CLAVE_PRUEBA) == Err(ErrorFormato::Largo), || String::from("aceptó un largo que no coincide"))?;
    let grande = protocolo::armar(&Cabecera { tipo: tipo::DATOS, ..Cabecera::default() }, &[0u8; MAX_CARGA + 100], CLAVE_PRUEBA);
    exigir(grande.len() == protocolo::CABECERA + MAX_CARGA + protocolo::ETIQUETA, || format!("armó {} bytes", grande.len()))?;

    // Clave: otra clave, y un bit cambiado en cada parte del datagrama.
    exigir(protocolo::leer(&bueno, b"otra clave de prueba, 32 bytes!") == Err(ErrorFormato::Autenticacion), || {
        String::from("verificó con otra clave")
    })?;
    let mut cambiados = 0;
    for posicion in [5usize, 8, 12, 16, 24, 31, protocolo::CABECERA, bueno.len() - 1] {
        let mut d = bueno.clone();
        d[posicion] ^= 0x01;
        match protocolo::leer(&d, CLAVE_PRUEBA) {
            Err(ErrorFormato::Autenticacion) | Err(ErrorFormato::Tipo(_)) => cambiados += 1,
            otro => return Err(Falla::texto(format!("un bit cambiado en el byte {} dio {:?}", posicion, otro.map(|(c, _)| c)))),
        }
    }

    // Una sesión: repetición, otra sesión, reflejo, de otra sesión con las mismas claves de saludo.
    let (mut puente, mut nuvarok) = sesion_de_prueba(0x0bad_cafe);
    puente.encolar(b"$g#67");
    let mut salen = Vec::new();
    puente.salientes(0, |d| salen.push(d));
    let primero = salen.first().cloned().ok_or_else(|| Falla::texto("el puente no mandó nada"))?;
    let mut recibido = Vec::new();
    nuvarok.recibir(&primero, 0, &mut recibido).map_err(|e| Falla::texto(format!("el primer datagrama: {}", e.texto())))?;
    exigir(recibido == b"$g#67", || format!("llegó {:?}", String::from_utf8_lossy(&recibido)))?;
    exigir_rechazo(&mut nuvarok, &primero, ErrorFormato::Repetido, "el mismo datagrama otra vez")?;
    // Devuelto a quien lo mandó: la clave del otro sentido no verifica.
    exigir_rechazo(&mut puente, &primero, ErrorFormato::Autenticacion, "un datagrama del puente devuelto al puente")?;
    // Grabado de otra sesión (otro Ns): no verifica.
    let claves_otra = protocolo::claves_de_sesion(CLAVE_PRUEBA, 0x0bad_cafe, &[0x11; NONCE], &[0x33; NONCE]);
    let mut nuvarok_otra = Extremo::de_nuvarok(0x0bad_cafe, &claves_otra);
    exigir_rechazo(&mut nuvarok_otra, &primero, ErrorFormato::Autenticacion, "un datagrama de una sesión anterior")?;
    // Un datagrama armado con la clave del saludo y no la de la sesión.
    let falso = protocolo::armar(&Cabecera { tipo: tipo::DATOS, sesion: 0x0bad_cafe, contador: 99, ..Cabecera::default() }, b"$M0,1:00#00", CLAVE_PRUEBA);
    exigir_rechazo(&mut nuvarok, &falso, ErrorFormato::Autenticacion, "datos con la clave del saludo")?;
    // Un contador muy viejo de un datagrama bien autenticado.
    let mut viejos = Vec::new();
    for _ in 0..(ANCHO_VENTANA + 5) {
        viejos.push(puente.datagrama(tipo::ACUSE, 0, &[]));
    }
    let mut nada = Vec::new();
    nuvarok.recibir(viejos.last().unwrap(), 0, &mut nada).map_err(|e| Falla::texto(format!("acuse nuevo: {}", e.texto())))?;
    exigir_rechazo(&mut nuvarok, &viejos[1], ErrorFormato::Repetido, "un acuse más viejo que la ventana")?;

    // Saludo.
    let nc = [0x44u8; NONCE];
    let ns = [0x55u8; NONCE];
    let hola = protocolo::armar_hola(CLAVE_PRUEBA, 7, &nc);
    exigir(protocolo::leer_hola(&hola, CLAVE_PRUEBA) == Ok((7, nc)), || String::from("el saludo no se lee"))?;
    exigir(protocolo::leer_hola(&hola, b"otra clave de prueba, 32 bytes!") == Err(ErrorFormato::Autenticacion), || {
        String::from("un saludo con otra clave se aceptó")
    })?;
    let hola_ok = protocolo::armar_hola_ok(CLAVE_PRUEBA, 7, &nc, &ns);
    exigir(protocolo::leer_hola_ok(&hola_ok, CLAVE_PRUEBA, 7, &nc) == Ok(ns), || String::from("la respuesta al saludo no se lee"))?;
    exigir(protocolo::leer_hola_ok(&hola_ok, CLAVE_PRUEBA, 7, &[0x45; NONCE]) == Err(ErrorFormato::Repetido), || {
        String::from("se aceptó la respuesta a otro saludo")
    })?;
    exigir(protocolo::leer_hola_ok(&hola, CLAVE_PRUEBA, 7, &nc) == Err(ErrorFormato::Inesperado), || {
        String::from("un HOLA devuelto se tomó por HOLA_OK")
    })?;
    Ok(dice(
        "rechazó corto, otra magia, la versión 1, largo que no coincide, otra clave, un bit cambiado en cabecera, contador, carga y etiqueta, la repetición, el reflejo, una sesión anterior, datos con la clave del saludo, un contador fuera de la ventana, un saludo con otra clave y la respuesta a otro saludo",
        format!("{} bytes de cabecera, {} de etiqueta; {} bits cambiados rechazados", protocolo::CABECERA, protocolo::ETIQUETA, cambiados),
    ))
}

/// Lanza `depuracion-red` con su conexión con `red` (pedida al servicio,
/// esté o no dentro del anfitrión, como los demás clientes de `inicio`) y el
/// recurso de depuración, y espera su aviso: (lanzado, error, puerto, tiempo).
fn lanzar_y_esperar(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    red: &PruebaRed,
) -> Result<(Lanzado, u32, u16, Duracion), Falla> {
    let programa = programas
        .iter()
        .find(|p| p.nombre == ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", ARCHIVO), Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let conexion = red.conectar_canal()?;
    let (estado, estado_suyo) = Canal::crear().en("CanalCrear")?;
    let entregas = vec![
        Entrega { manija: conexion.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(entrega::RED) },
        Entrega {
            manija: recurso(ctx)?.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Depuracion as u32,
            nombre: String::from(entrega::DEPURACION),
        },
        Entrega { manija: estado_suyo.en_manija(), papel: papel::CANAL, indice: 1, nombre: String::from(entrega::ESTADO) },
    ];
    let inicio = Instante::ahora();
    let archivo = Archivo { nombre: ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "depuracion-red", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let mensaje = estado
        .esperar_mensaje(Instante::ahora().mas(Duracion::desde_ms(ESPERA_LISTO_MS)).plazo())
        .en("esperar el aviso de depuracion-red")?;
    let (codigo, puerto) =
        leer_estado(&mensaje.datos).ok_or_else(|| Falla::texto(format!("aviso de {} bytes", mensaje.datos.len())))?;
    Ok((lanzado, codigo, puerto, inicio.transcurrido()))
}

/// Con la opción `depuracion_red`: el programa toma el transporte y el puerto.
fn lanzar_programa(ctx: &Ctx, programas: &[ProgramaInicial], red: &PruebaRed, salida: &mut Option<Lanzado>) -> R {
    let cliente = red.cliente();
    let (lanzado, codigo, puerto, listo) = lanzar_y_esperar(ctx, programas, red)?;
    exigir(codigo == 0, || format!("depuracion-red no arrancó: error {} (ver su línea en la pantalla)", codigo))?;
    exigir(puerto == PUERTO, || format!("escucha en el puerto {} y no en {}", puerto, PUERTO))?;
    // El transporte es suyo: otro se rechaza.
    match recurso(ctx)?.depuracion_conectar(modo_depurador::GDB) {
        Err(Error::YaExiste) => {}
        Err(e) => return Err(Falla::con_error("DepuracionConectar con depuracion-red corriendo", e)),
        Ok(_) => return Err(Falla::texto("se pudo conectar otro transporte: depuracion-red no tiene el suyo")),
    }
    // El puerto es suyo: abrirlo otra vez se rechaza.
    match cliente.abrir_udp(PUERTO, 0) {
        Err(ErrorRed::PuertoOcupado) => {}
        Err(e) => return Err(falla_red("red: ABRIR_UDP del puerto de depuracion-red", e)),
        Ok(socket) => {
            let _ = cliente.cerrar_udp(socket);
            return Err(Falla::texto(format!("el puerto {} estaba libre: depuracion-red no abrió su socket", PUERTO)));
        }
    }
    let info = lanzado.proceso.info_proceso().en("ProcesoInfo(depuracion-red)")?;
    exigir(info.terminado == 0, || format!("depuracion-red terminó con código {}", info.codigo_salida))?;
    let id = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    *salida = Some(lanzado);
    Ok(dice(
        "lanzó depuracion-red con la conexión a red y el recurso Depuracion; avisó listo, el transporte y el puerto UDP quedaron suyos (YaExiste, PuertoOcupado); cada datagrama va autenticado con la clave de la opción",
        format!("proceso {}; listo en {}; UDP {}", id, listo, PUERTO),
    ))
}

/// Sin la opción `depuracion_red`: el programa avisa que está apagado y no
/// toma ni el transporte ni el puerto.
fn lanzar_apagado(ctx: &Ctx, programas: &[ProgramaInicial], red: &PruebaRed, salida: &mut Option<Lanzado>) -> R {
    let cliente = red.cliente();
    let (lanzado, codigo, puerto, avisado) = lanzar_y_esperar(ctx, programas, red)?;
    exigir(codigo == Error::NoEncontrado as u32 && puerto == 0, || {
        format!(
            "sin la opción depuracion_red, depuracion-red avisó error {} y puerto {} (se esperaba NoEncontrado y ningún puerto)",
            codigo, puerto
        )
    })?;
    // El puerto quedó cerrado: se puede abrir (y se cierra enseguida).
    match cliente.abrir_udp(PUERTO, 0) {
        Ok(socket) => {
            let _ = cliente.cerrar_udp(socket);
        }
        Err(ErrorRed::PuertoOcupado) => {
            return Err(Falla::texto(format!("sin la opción depuracion_red el puerto UDP {} quedó abierto", PUERTO)));
        }
        Err(e) => return Err(falla_red("red: ABRIR_UDP del puerto de depuracion-red", e)),
    }
    // El transporte quedó libre.
    let libre = recurso(ctx)?
        .depuracion_conectar(modo_depurador::GDB)
        .en("DepuracionConectar con depuracion-red apagado (el transporte debía quedar libre)")?;
    drop(libre);
    let id = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    *salida = Some(lanzado);
    Ok(dice(
        "sin la opción depuracion_red, depuracion-red avisó apagado (NoEncontrado) y terminó; el puerto UDP no se abrió y el transporte quedó libre",
        format!("proceso {}; aviso en {}; UDP {} libre", id, avisado, PUERTO),
    ))
}

fn falla_red(que: &str, e: ErrorRed) -> Falla {
    match e {
        ErrorRed::Sistema(s) => Falla::con_error(que, s),
        otro => Falla::texto(format!("{}: {}", que, otro)),
    }
}
