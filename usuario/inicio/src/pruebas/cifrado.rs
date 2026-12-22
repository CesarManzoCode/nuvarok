//! Cifrado de disco: las primitivas de `cripto` contra sus vectores publicados,
//! y `cifrado` sobre discos en memoria y en la zona propia de la partición
//! NUVAROK-PRUEBAS de la USB de arranque (`zona_usb`).
//!
//! Los volúmenes de `cifrado_volumenes/` los hizo `cryptsetup` 2.8.9
//! (`luks2.bin`: sus opciones por omisión salvo los costos de Argon2id, puestos
//! al mínimo, sectores de 512 y la etiqueta «nuvarok-prueba»; `luks1.bin`:
//! aes-cbc-essiv:sha256, sha1, clave de 256 bits). De cada uno se guardan las
//! partes que se leen (cabeceras, la ranura 0 y los sectores 0, 1 y 9 de
//! datos, cifrados con su clave de volumen por otra implementación); `fat12.bin`
//! es un FAT12 vacío de `mformat`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::DerefMut;

use biblioteca as nv;
use cifrado::{Cifrado, Copia, ErrorCifrado, Kdf, Opciones};
use comun::bloques::{AparatoBloques, DiscoMemoria, ErrorBloques};
use cripto::aes::{Aes, Motor};
use cripto::argon2::{self, Parametros};
use cripto::resumen::Algoritmo;
use cripto::xts::Xts;
use nv::tiempo::Instante;

use super::usb::Prueba as Usb;
use crate::informe::{Falla, Informe, R, dice, exigir};
use crate::zona_usb::{Uso, ZonaUsb};

const LUKS2: &[u8] = include_bytes!("cifrado_volumenes/luks2.bin");
const LUKS1: &[u8] = include_bytes!("cifrado_volumenes/luks1.bin");
const FAT12: &[u8] = include_bytes!("cifrado_volumenes/fat12.bin");
const DE_CRYPTSETUP: &[u8] = b"frase de prueba de cryptsetup";

const CLAVE: &[u8] = b"primera clave de prueba";
const OTRA: &[u8] = b"segunda clave de prueba";
const TERCERA: &[u8] = b"tercera clave de prueba";
const MARCA: &[u8] = b"NUVAROK-TEXTO-CLARO-QUE-NO-DEBE-VERSE!";

pub fn ejecutar(informe: &mut Informe, usb: Option<&Usb>, zona: Option<&ZonaUsb>) {
    primitivas(informe);
    volumenes_de_cryptsetup(informe);
    en_memoria(informe);
    en_usb(informe, usb, zona);
}

// ---------------------------------------------------------------------------
// Primitivas
// ---------------------------------------------------------------------------

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn de_hex(t: &str) -> Vec<u8> {
    (0..t.len() / 2).map(|i| u8::from_str_radix(&t[2 * i..2 * i + 2], 16).unwrap_or(0)).collect()
}

fn igual(que: &str, obtenido: &[u8], esperado: &str) -> Result<(), Falla> {
    exigir(hex(obtenido) == esperado, || format!("{} dio {} y debía dar {}", que, hex(obtenido), esperado))
}

fn mal<E: core::fmt::Display>(que: &str) -> impl FnOnce(E) -> Falla {
    let que = String::from(que);
    move |e| Falla::texto(format!("{}: {}", que, e))
}

fn motores(detalle: &mut Vec<String>) -> Vec<Motor> {
    let todos = [Motor::Software, Motor::AesNi, Motor::Vaes];
    for m in todos.iter().filter(|m| !m.disponible()) {
        detalle.push(format!("{:?}: el procesador no lo tiene", m));
    }
    todos.into_iter().filter(|m| m.disponible()).collect()
}

/// Bytes distintos según la posición.
fn patron(largo: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..largo)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn aes(detalle: &mut Vec<String>) -> R {
    let claro = "00112233445566778899aabbccddeeff";
    let casos = [
        (16, "69c4e0d86a7b0430d8cdb78070b4c55a"),
        (24, "dda97ca4864cdfe06eaf70a0ec0d7191"),
        (32, "8ea2b7ca516745bfeafc49904b496089"),
    ];
    let motores = motores(detalle);
    // Largos que pasan por cada tramo del ensamblador: grupos de 16, de 8 y sueltos.
    let largo = patron(16 * (32 + 8 + 3), 7);
    let mut referencia: Option<Vec<u8>> = None;
    for &m in &motores {
        for (n, esperado) in casos {
            let clave: Vec<u8> = (0..n as u8).collect();
            let a = Aes::con_motor(&clave, m).map_err(mal("AES"))?;
            let mut b = de_hex(claro);
            a.cifrar_bloques(&mut b);
            igual(&format!("AES-{} con {:?} (FIPS-197)", n * 8, m), &b, esperado)?;
            a.descifrar_bloques(&mut b);
            igual(&format!("AES-{} inverso con {:?}", n * 8, m), &b, claro)?;
        }
        let a = Aes::con_motor(&[0x5a; 32], m).map_err(mal("AES"))?;
        let mut b = largo.clone();
        a.cifrar_bloques(&mut b);
        match &referencia {
            None => referencia = Some(b.clone()),
            Some(r) => exigir(*r == b, || format!("{:?} cifra {} bytes distinto que por software", m, b.len()))?,
        }
        a.descifrar_bloques(&mut b);
        exigir(b == largo, || format!("{:?} no devuelve los {} bytes al descifrar", m, largo.len()))?;
    }
    Ok(dice("FIPS-197 con claves de 128, 192 y 256 bits, ida y vuelta", format!("motores {:?}; en uso {:?}", motores, Motor::mejor())))
}

fn xts(detalle: &mut Vec<String>) -> R {
    let pi: &str = "27182818284590452353602874713526";
    let e: &str = "31415926535897932384626433832795";
    let k256 = "27182818284590452353602874713526624977572470936999595749669676273141592653589793238462643383279502884197169399375105820974944592";
    let k15 = "fffefdfcfbfaf9f8f7f6f5f4f3f2f1f0bfbebdbcbbbab9b8b7b6b5b4b3b2b1b0";
    let rampa = |n: usize| -> Vec<u8> { (0..n).map(|i| i as u8).collect() };
    // (vector, clave, unidad, claro, primeros 32 bytes o todo, últimos 32)
    let casos: [(u32, String, u64, Vec<u8>, &str, &str); 6] = [
        (1, "00".repeat(32), 0, vec![0; 32], "917cf69ebd68b2ec9b9fe9a3eadda692cd43d2f59598ed858c02c2652fbf922e", ""),
        (
            2,
            format!("{}{}", "11".repeat(16), "22".repeat(16)),
            0x33_3333_3333,
            vec![0x44; 32],
            "c454185e6a16936e39334038acef838bfb186fff7480adc4289382ecd6d394f0",
            "",
        ),
        (
            4,
            format!("{}{}", pi, e),
            0,
            rampa(512),
            "27a7479befa1d476489f308cd4cfa6e2a96e4bbe3208ff25287dd3819616e89c",
            "eb4a427d1923ce3ff262735779a418f20a282df920147beabe421ee5319d0568",
        ),
        (
            10,
            String::from(k256),
            0xff,
            rampa(512),
            "1c3b3a102f770386e4836c99e370cf9bea00803f5e482357a4ae12d414a3e63b",
            "773dad38014bd2092fa755c824bb5e54c4f36ffda9fcea70b9c6e693e148c151",
        ),
        (15, String::from(k15), 0x12_3456_789a, rampa(17), "6c1625db4671522d3d7599601de7ca09ed", ""),
        (18, String::from(k15), 0x12_3456_789a, rampa(20), "9d84c813f719aa2c7be3f66171c7c5c2edbf9dac", ""),
    ];
    let motores = motores(detalle);
    for &m in &motores {
        for (n, clave, unidad, claro, inicio, fin) in &casos {
            let x = Xts::con_motor(&de_hex(clave), m).map_err(mal("XTS"))?;
            let mut b = claro.clone();
            x.cifrar(*unidad, &mut b);
            let que = format!("IEEE 1619, vector {} con {:?}", n, m);
            igual(&que, &b[..inicio.len() / 2], inicio)?;
            igual(&que, &b[b.len() - fin.len() / 2..], fin)?;
            x.descifrar(*unidad, &mut b);
            exigir(b == *claro, || format!("{}: descifrar no devuelve el texto", que))?;
        }
    }
    Ok(dice("IEEE 1619, vectores 1, 2, 4, 10, 15 y 18 (con robo de texto)", format!("con {:?}", motores)))
}

fn resumenes() -> R {
    // (algoritmo, «abc», un millón de «a», RFC 4231/2202 caso 2, clave larga)
    let casos = [
        (
            Algoritmo::Sha1,
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f",
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79",
            "90d0dace1c1bdc957339307803160335bde6df2b",
        ),
        (
            Algoritmo::Sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
        ),
        (
            Algoritmo::Sha512,
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
            "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737",
            "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598",
        ),
    ];
    let millon = vec![b'a'; 1_000_000];
    for (alg, abc, muchos, corta, larga) in casos {
        let n = alg.nombre();
        igual(&format!("{} de «abc»", n), &alg.resumir(&[b"abc"]), abc)?;
        let trozos: Vec<&[u8]> = millon.chunks(999).collect();
        igual(&format!("{} de un millón de «a» en trozos", n), &alg.resumir(&trozos), muchos)?;
        igual(&format!("HMAC-{}", n), &cripto::hmac(alg, b"Jefe", b"what do ya want for nothing?"), corta)?;
        let h = cripto::hmac(alg, &[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First");
        igual(&format!("HMAC-{} con clave más larga que el bloque", n), &h, larga)?;
    }
    for (iteraciones, esperado) in [
        (1, "0c60c80f961f0e71f3a9b524af6012062fe037a6"),
        (2, "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"),
        (4096, "4b007901b765489abead49d926f721d065a429c1"),
    ] {
        let mut s = [0u8; 20];
        cripto::pbkdf2(Algoritmo::Sha1, b"password", b"salt", iteraciones, &mut s).map_err(mal("PBKDF2"))?;
        igual(&format!("PBKDF2-SHA1 con {} iteraciones (RFC 6070)", iteraciones), &s, esperado)?;
    }
    let mut s = [0u8; 64];
    cripto::pbkdf2(Algoritmo::Sha256, b"passwd", b"salt", 1, &mut s).map_err(mal("PBKDF2"))?;
    igual(
        "PBKDF2-SHA256 (RFC 7914)",
        &s,
        "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783",
    )?;
    Ok(dice("SHA-1, SHA-256, SHA-512, HMAC (RFC 2202 y 4231) y PBKDF2 (RFC 6070 y 7914)", "todos iguales a los publicados"))
}

fn argon_y_secretos() -> R {
    let p = Parametros { memoria_kib: 32, pasadas: 3, carriles: 4 };
    let id = argon2::argon2id(&[1; 32], &[2; 16], &[3; 8], &[4; 12], &p, 32).map_err(mal("Argon2id"))?;
    igual("Argon2id (RFC 9106, 5.3)", &id, "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659")?;
    let i = argon2::argon2i(&[1; 32], &[2; 16], &[3; 8], &[4; 12], &p, 32).map_err(mal("Argon2i"))?;
    igual("Argon2i (RFC 9106, 5.2)", &i, "c814d9d1dc7f37aa13f0d77f2494bda1c8de6b016dd388d29952a4c4672b6ce8")?;
    exigir(cripto::igual_constante(&id, &id) && !cripto::igual_constante(&id, &i), || String::from("igual_constante se equivoca"))?;
    exigir(!cripto::igual_constante(&id, &id[..31]), || String::from("igual_constante iguala largos distintos"))?;
    let mut secreto = patron(100, 3);
    cripto::borrar(&mut secreto);
    exigir(secreto.iter().all(|b| *b == 0), || String::from("borrar dejó bytes"))?;
    Ok(dice("Argon2id y Argon2i del RFC 9106 con 4 carriles; comparar y borrar secretos", "como deben"))
}

fn velocidad(detalle: &mut Vec<String>) -> R {
    let mut b = patron(1 << 20, 11);
    let original = b.clone();
    for m in motores(detalle) {
        let x = Xts::con_motor(&[7; 64], m).map_err(mal("XTS"))?;
        // Por software, menos vueltas: es bastante más lento.
        let vueltas = if m == Motor::Software { 2 } else { 32 };
        let inicio = Instante::ahora();
        for _ in 0..vueltas {
            for (n, s) in b.chunks_mut(512).enumerate() {
                x.cifrar(n as u64, s);
            }
        }
        let cifrando = inicio.transcurrido();
        let inicio = Instante::ahora();
        for _ in 0..vueltas {
            for (n, s) in b.chunks_mut(512).enumerate() {
                x.descifrar(n as u64, s);
            }
        }
        let descifrando = inicio.transcurrido();
        exigir(b == original, || format!("{:?}: tras {} vueltas no vuelve el texto", m, vueltas))?;
        detalle.push(format!("{:?}: {} MiB en sectores de 512: cifrar {}, descifrar {}", m, vueltas, cifrando, descifrando));
    }
    Ok(dice("midió AES-256-XTS con cada motor", "tiempos abajo"))
}

fn primitivas(informe: &mut Informe) {
    informe.seccion("cripto (AES, XTS, resúmenes y derivación de claves)");
    informe.probar_con("AES contra FIPS-197, con y sin las instrucciones del procesador", aes);
    informe.probar_con("AES-XTS contra los vectores de IEEE 1619", xts);
    informe.probar("SHA, HMAC y PBKDF2 contra sus vectores", resumenes);
    informe.probar("Argon2id, Argon2i, comparación constante y borrado", argon_y_secretos);
    informe.probar_con("Velocidad de AES-XTS", velocidad);
}

// ---------------------------------------------------------------------------
// Volúmenes
// ---------------------------------------------------------------------------

/// Reconstruye una imagen guardada por tramos en un disco en memoria.
fn disco_de(imagen: &[u8]) -> Result<DiscoMemoria<Vec<u8>>, Falla> {
    let rota = || Falla::texto("la imagen guardada está rota");
    let le = |o: usize, n: usize| -> Option<u64> {
        let mut b = [0u8; 8];
        b[..n].copy_from_slice(imagen.get(o..o + n)?);
        Some(u64::from_le_bytes(b))
    };
    exigir(imagen.starts_with(b"NVDISP1\0"), || String::from("la imagen guardada no empieza con su marca"))?;
    let mut d = vec![0u8; le(8, 8).ok_or_else(rota)? as usize];
    let mut o = 20;
    for _ in 0..le(16, 4).ok_or_else(rota)? {
        let (en, n) = (le(o, 8).ok_or_else(rota)? as usize, le(o + 8, 4).ok_or_else(rota)? as usize);
        d.get_mut(en..en + n).ok_or_else(rota)?.copy_from_slice(imagen.get(o + 12..o + 12 + n).ok_or_else(rota)?);
        o += 12 + n;
    }
    DiscoMemoria::nuevo(d, 512).ok_or_else(rota)
}

fn abrir<A>(a: A, clave: &[u8], solo_lectura: bool) -> Result<Cifrado<A>, Falla>
where
    A: DerefMut,
    A::Target: AparatoBloques,
{
    cifrado::abrir(a, clave, solo_lectura).map_err(|(_, e)| Falla::texto(format!("abrir: {}", e)))
}

/// Exige que no abra y que el motivo sea el dado.
fn no_abre<A>(a: A, clave: &[u8], esperado: ErrorCifrado) -> Result<(), Falla>
where
    A: DerefMut,
    A::Target: AparatoBloques,
{
    match cifrado::abrir(a, clave, true) {
        Ok(_) => Err(Falla::texto(format!("abrió y debía fallar con «{}»", esperado))),
        Err((_, e)) => exigir(e == esperado, || format!("falló con «{}» y debía ser «{}»", e, esperado)),
    }
}

fn leer_sectores<A: AparatoBloques + ?Sized>(a: &mut A, bloque: u64, largo: usize) -> Result<Vec<u8>, Falla> {
    let mut b = vec![0u8; largo];
    a.leer(bloque, &mut b).map_err(|e| Falla::texto(format!("leer el bloque {}: {:?}", bloque, e)))?;
    Ok(b)
}

fn escribir_sectores<A: AparatoBloques + ?Sized>(a: &mut A, bloque: u64, datos: &[u8]) -> Result<(), Falla> {
    a.escribir(bloque, datos).map_err(|e| Falla::texto(format!("escribir el bloque {}: {:?}", bloque, e)))
}

/// El contenido que se cifró en el sector `n` de los volúmenes de cryptsetup.
fn claro_de_cryptsetup(n: usize) -> Vec<u8> {
    (0..512).map(|i| ((i * 7 + n * 13 + 5) & 255) as u8).collect()
}

fn comprobar_de_cryptsetup<A: AparatoBloques>(v: &mut A) -> Result<(), Falla> {
    for n in [0usize, 1, 9] {
        let leido = leer_sectores(v, n as u64, 512)?;
        exigir(leido == claro_de_cryptsetup(n), || format!("el sector {} no se descifra: empieza {}", n, hex(&leido[..16])))?;
    }
    Ok(())
}

fn luks2_de_cryptsetup(detalle: &mut Vec<String>) -> R {
    let mut disco = disco_de(LUKS2)?;
    let info = cifrado::reconocer(&mut disco)
        .map_err(mal("reconocer"))?
        .ok_or_else(|| Falla::texto("no reconoce el volumen de cryptsetup"))?;
    detalle.push(format!("{:?}", info));
    exigir(
        info.version == 2
            && info.etiqueta == "nuvarok-prueba"
            && info.cifrado == "aes-xts-plain64"
            && info.bits_clave == 512
            && info.inicio_datos == 16 << 20
            && info.copia_danada.is_none(),
        || String::from("la información no es la del volumen que se creó"),
    )?;
    no_abre(&mut disco, CLAVE, ErrorCifrado::ClaveIncorrecta)?;
    let mut v = abrir(&mut disco, DE_CRYPTSETUP, false)?;
    comprobar_de_cryptsetup(&mut v)?;
    // Una ranura agregada aquí a un volumen suyo, y abrir con ella.
    let ranura = v.agregar_clave(DE_CRYPTSETUP, OTRA).map_err(mal("agregar una clave"))?;
    v.cerrar();
    let mut v = abrir(&mut disco, OTRA, true)?;
    comprobar_de_cryptsetup(&mut v)?;
    exigir(v.ranura_abierta() == ranura, || format!("abrió la ranura {} y la nueva es la {}", v.ranura_abierta(), ranura))?;
    Ok(dice("abrió con la frase de cryptsetup, descifró sus sectores y le agregó una clave", format!("ranura {}", ranura)))
}

fn luks1_de_cryptsetup(detalle: &mut Vec<String>) -> R {
    let mut disco = disco_de(LUKS1)?;
    let info = cifrado::reconocer(&mut disco)
        .map_err(mal("reconocer"))?
        .ok_or_else(|| Falla::texto("no reconoce el volumen LUKS1"))?;
    detalle.push(format!("{:?}", info));
    exigir(info.version == 1 && info.cifrado == "aes-cbc-essiv:sha256" && info.bits_clave == 256, || {
        String::from("la información no es la del volumen que se creó")
    })?;
    no_abre(&mut disco, CLAVE, ErrorCifrado::ClaveIncorrecta)?;
    let mut v = abrir(&mut disco, DE_CRYPTSETUP, false)?;
    comprobar_de_cryptsetup(&mut v)?;
    let datos = patron(2048, 21);
    escribir_sectores(&mut v, 20, &datos)?;
    exigir(leer_sectores(&mut v, 20, 2048)? == datos, || String::from("lo escrito no se relee"))?;
    match v.agregar_clave(DE_CRYPTSETUP, OTRA) {
        Err(ErrorCifrado::NoSoportado(t)) => Ok(dice("abrió, leyó y escribió; no cambia claves de LUKS1", t)),
        otro => Err(Falla::texto(format!("cambiar claves de LUKS1 dio {:?}", otro))),
    }
}

fn volumenes_de_cryptsetup(informe: &mut Informe) {
    informe.seccion("cifrado: volúmenes hechos por cryptsetup");
    informe.probar_con("LUKS2: reconocer, clave incorrecta, abrir, descifrar y agregar clave", luks2_de_cryptsetup);
    informe.probar_con("LUKS1 (cbc-essiv y sha1): abrir, leer y escribir", luks1_de_cryptsetup);
}

/// Costos mínimos para que las pruebas no tarden; los datos a 1 MiB dejan sitio
/// a tres ranuras.
fn opciones_de_prueba() -> Opciones {
    Opciones {
        memoria_kib: 256,
        pasadas: 4,
        carriles: 1,
        iteraciones_resumen: 1000,
        desplazamiento_datos: 1 << 20,
        etiqueta: String::from("prueba"),
        ..Opciones::default()
    }
}

fn disco_vacio(mib: usize) -> Result<DiscoMemoria<Vec<u8>>, Falla> {
    DiscoMemoria::nuevo(vec![0u8; mib << 20], 512).ok_or_else(|| Falla::texto("disco en memoria"))
}

fn formateado(mib: usize, o: &Opciones) -> Result<DiscoMemoria<Vec<u8>>, Falla> {
    let mut d = disco_vacio(mib)?;
    cifrado::formatear(&mut d, CLAVE, o).map_err(mal("formatear"))?;
    Ok(d)
}

fn contiene(donde: &[u8], que: &[u8]) -> bool {
    donde.windows(que.len()).any(|v| v == que)
}

fn texto_repetido(largo: usize) -> Vec<u8> {
    MARCA.iter().copied().cycle().take(largo).collect()
}

fn formatear_y_abrir(detalle: &mut Vec<String>) -> R {
    let mut disco = formateado(3, &opciones_de_prueba())?;
    let cabecera = disco.datos()[..1 << 20].to_vec();
    let mut v = abrir(&mut disco, CLAVE, false)?;
    let sectores = v.cantidad_bloques();
    exigir(sectores == (2 << 20) / 512 && v.tamano_bloque() == 512, || format!("{} sectores de {}", sectores, v.tamano_bloque()))?;
    let todo = texto_repetido(2 << 20);
    escribir_sectores(&mut v, 0, &todo)?;
    let mut uno = vec![0u8; 512];
    exigir(matches!(v.escribir(sectores, &uno), Err(ErrorBloques::FueraDeRango { .. })), || {
        String::from("dejó escribir pasado el final")
    })?;
    exigir(matches!(v.leer(sectores - 1, &mut [0u8; 1024]), Err(ErrorBloques::FueraDeRango { .. })), || {
        String::from("dejó leer pasado el final")
    })?;
    exigir(matches!(v.escribir(u64::MAX, &uno), Err(ErrorBloques::FueraDeRango { .. })), || {
        String::from("dejó escribir en un bloque que da la vuelta")
    })?;
    exigir(matches!(v.leer(0, &mut uno[..100]), Err(ErrorBloques::LargoInvalido { .. })), || String::from("aceptó 100 bytes"))?;
    v.cerrar();
    exigir(disco.datos()[..1 << 20] == cabecera[..], || String::from("escribir todos los datos cambió la cabecera"))?;
    exigir(!contiene(disco.datos(), MARCA), || String::from("el texto claro se ve en el disco"))?;
    exigir(!contiene(disco.datos(), CLAVE), || String::from("la frase se ve en el disco"))?;
    let mut v = abrir(&mut disco, CLAVE, true)?;
    exigir(leer_sectores(&mut v, 0, todo.len())? == todo, || String::from("tras reabrir no se relee lo escrito"))?;
    exigir(v.escribir(0, &todo[..512]) == Err(ErrorBloques::SoloLectura), || String::from("escribió en solo lectura"))?;
    detalle.push(format!("{:?}", v.informacion().map_err(mal("información"))?));
    v.cerrar();
    no_abre(&mut disco, OTRA, ErrorCifrado::ClaveIncorrecta)?;
    let mut ceros = disco_vacio(1)?;
    exigir(cifrado::reconocer(&mut ceros) == Ok(None), || String::from("reconoce un disco de ceros"))?;
    exigir(
        matches!(cifrado::formatear(&mut ceros, CLAVE, &opciones_de_prueba()), Err(ErrorCifrado::AparatoChico { .. })),
        || String::from("formateó un aparato sin sitio para datos"),
    )?;
    Ok(dice("formateó, escribió 2 MiB, reabrió y releyó sin que se viera el texto ni se tocara la cabecera", "bien"))
}

fn claves(detalle: &mut Vec<String>) -> R {
    let mut disco = formateado(2, &opciones_de_prueba())?;
    let datos = patron(4096, 31);
    let mut v = abrir(&mut disco, CLAVE, false)?;
    escribir_sectores(&mut v, 8, &datos)?;
    exigir(v.quitar_clave(CLAVE) == Err(ErrorCifrado::UltimaClave), || String::from("dejó quitar la única clave"))?;
    exigir(v.agregar_clave(TERCERA, OTRA) == Err(ErrorCifrado::ClaveIncorrecta), || {
        String::from("agregó una clave sin saber ninguna")
    })?;
    let segunda = v.agregar_clave(CLAVE, OTRA).map_err(mal("agregar"))?;
    v.cerrar();
    let mut v = abrir(&mut disco, OTRA, false)?;
    exigir(leer_sectores(&mut v, 8, 4096)? == datos, || String::from("con la segunda clave no se leen los datos"))?;
    let puesta = v.cambiar_clave(OTRA, TERCERA).map_err(mal("cambiar"))?;
    detalle.push(format!("segunda clave en la ranura {}; cambiada, quedó en la {}", segunda, puesta));
    v.cerrar();
    no_abre(&mut disco, OTRA, ErrorCifrado::ClaveIncorrecta)?;
    let mut v = abrir(&mut disco, TERCERA, false)?;
    v.quitar_clave(CLAVE).map_err(mal("quitar"))?;
    // Caben tres ranuras: la cuarta no tiene sitio y no estropea nada.
    v.agregar_clave(TERCERA, CLAVE).map_err(mal("agregar en el hueco"))?;
    v.agregar_clave(TERCERA, OTRA).map_err(mal("agregar la tercera"))?;
    let llena = v.agregar_clave(TERCERA, b"no cabe");
    exigir(llena == Err(ErrorCifrado::SinRanuras), || format!("la cuarta clave dio {:?}", llena))?;
    let info = v.informacion().map_err(mal("información"))?;
    exigir(info.ranuras.len() == 3, || format!("hay {} ranuras", info.ranuras.len()))?;
    v.quitar_clave(CLAVE).map_err(mal("quitar otra vez"))?;
    v.cerrar();
    no_abre(&mut disco, CLAVE, ErrorCifrado::ClaveIncorrecta)?;
    for clave in [OTRA, TERCERA] {
        let mut v = abrir(&mut disco, clave, true)?;
        exigir(leer_sectores(&mut v, 8, 4096)? == datos, || String::from("los datos cambiaron"))?;
    }
    Ok(dice("agregó, cambió y quitó claves; la última y la que no cabe se rechazan", format!("secuencia {}", info.secuencia)))
}

fn cabeceras_danadas(detalle: &mut Vec<String>) -> R {
    let mut disco = formateado(2, &opciones_de_prueba())?;
    let buena = disco.datos().to_vec();
    let con = |cambios: &[(usize, usize)]| -> Result<DiscoMemoria<Vec<u8>>, Falla> {
        let mut d = buena.clone();
        for &(desde, n) in cambios {
            d[desde..desde + n].fill(0x55);
        }
        DiscoMemoria::nuevo(d, 512).ok_or_else(|| Falla::texto("disco"))
    };
    let danada = |d: &mut DiscoMemoria<Vec<u8>>| -> Result<Option<Copia>, Falla> {
        let i = cifrado::reconocer(d).map_err(mal("reconocer"))?;
        Ok(i.ok_or_else(|| Falla::texto("dejó de reconocerse"))?.copia_danada)
    };
    // El JSON de la primera, el de la segunda y la primera entera, sin marca.
    for (que, cambio, cual) in [
        ("el JSON de la primera", (5000, 1), Copia::Primera),
        ("el JSON de la segunda", (16384 + 5000, 1), Copia::Segunda),
        ("la primera copia entera", (0, 16384), Copia::Primera),
    ] {
        let mut d = con(&[cambio])?;
        let vista = danada(&mut d)?;
        exigir(vista == Some(cual), || format!("con {} dañado dice {:?}", que, vista))?;
        abrir(&mut d, CLAVE, true)?.cerrar();
        exigir(danada(&mut d)? == Some(cual), || String::from("abrir solo para leer escribió en la cabecera"))?;
        abrir(&mut d, CLAVE, false)?.cerrar();
        exigir(danada(&mut d)?.is_none(), || format!("con {} dañado, abrir no rehízo la copia", que))?;
        abrir(&mut d, CLAVE, true)?.cerrar();
        detalle.push(format!("{} dañado: se abrió con la otra y se rehízo", que));
    }
    let mut d = con(&[(5000, 1), (16384 + 5000, 1)])?;
    match cifrado::reconocer(&mut d) {
        Err(ErrorCifrado::Cabecera(t)) => Ok(dice("con las dos copias dañadas lo dice", t)),
        otro => Err(Falla::texto(format!("con las dos dañadas dio {:?}", otro))),
    }
}

fn sectores_grandes_y_pbkdf2(detalle: &mut Vec<String>) -> R {
    let o = Opciones { sector: 4096, largo_clave: 32, iteraciones_pbkdf2: 1000, ..opciones_de_prueba() };
    let mut disco = formateado(2, &o)?;
    let datos = patron(3 * 4096, 41);
    let mut v = abrir(&mut disco, CLAVE, false)?;
    exigir(v.tamano_bloque() == 4096 && v.cantidad_bloques() == 256, || {
        format!("{} sectores de {}", v.cantidad_bloques(), v.tamano_bloque())
    })?;
    escribir_sectores(&mut v, 5, &datos)?;
    exigir(leer_sectores(&mut v, 6, 4096)? == datos[4096..8192], || String::from("un sector suelto no se relee"))?;
    let info = v.informacion().map_err(mal("información"))?;
    exigir(matches!(info.ranuras[0].kdf, Kdf::Pbkdf2 { iteraciones: 1000, .. }), || format!("{:?}", info.ranuras))?;
    detalle.push(format!("{:?}", info));
    Ok(dice("sectores de 4096, clave de 256 bits y ranura con PBKDF2", "bien"))
}

/// Pone un FAT12 en el volumen, escribe un archivo, cierra, reabre y lo lee.
fn fat_encima<A>(aparato: A) -> Result<A, Falla>
where
    A: DerefMut,
    A::Target: AparatoBloques,
{
    let imagen = disco_de(FAT12)?;
    let mut v = abrir(aparato, CLAVE, false)?;
    // Por tramos de 64 KiB.
    for (n, tramo) in imagen.datos().chunks(64 * 1024).enumerate() {
        let bloque = (n * 64 * 1024 / v.tamano_bloque()) as u64;
        escribir_sectores(&mut v, bloque, tramo)?;
    }
    let contenido = texto_repetido(100_000);
    let mut f = fat::Fat::montar(v).map_err(mal("montar FAT"))?;
    f.abrir_escritura().map_err(mal("abrir para escribir"))?;
    f.crear_archivo("/secreto.txt").map_err(mal("crear"))?;
    f.escribir_todo("/secreto.txt", &contenido).map_err(mal("escribir"))?;
    f.cerrar().map_err(mal("cerrar"))?;
    let aparato = f.desmontar().map_err(mal("desmontar"))?.cerrar();
    let mut f = fat::Fat::montar(abrir(aparato, CLAVE, true)?).map_err(mal("montar tras reabrir"))?;
    let leido = f.leer_todo("/secreto.txt").map_err(mal("leer"))?;
    exigir(leido == contenido, || format!("el archivo volvió con {} bytes distintos", leido.len()))?;
    Ok(f.desmontar().map_err(mal("desmontar"))?.cerrar())
}

fn fat_en_memoria() -> R {
    let mut disco = formateado(4, &opciones_de_prueba())?;
    fat_encima(&mut disco)?;
    exigir(!contiene(disco.datos(), MARCA), || String::from("el archivo se ve en claro en el disco"))?;
    exigir(!contiene(disco.datos(), b"SECRETO"), || String::from("el nombre del archivo se ve en claro"))?;
    Ok(dice("un FAT12 sobre el volumen cifrado: escribir, cerrar, reabrir y leer", "100000 bytes iguales"))
}

fn en_memoria(informe: &mut Informe) {
    informe.seccion("cifrado: LUKS2 en un disco en memoria");
    informe.probar_con("Formatear, abrir, escribir todo y no salir de la zona de datos", formatear_y_abrir);
    informe.probar_con("Clave incorrecta, agregar, cambiar y quitar claves", claves);
    informe.probar_con("Una copia de la cabecera dañada se repara con la otra", cabeceras_danadas);
    informe.probar_con("Sectores de 4096 y ranura con PBKDF2", sectores_grandes_y_pbkdf2);
    informe.probar("Un sistema de archivos FAT encima", fat_en_memoria);
}

fn en_usb(informe: &mut Informe, usb: Option<&Usb>, zona: Option<&ZonaUsb>) {
    informe.seccion("cifrado: en la zona propia de la USB");
    let (Some(usb), Some(zona)) = (usb, zona) else {
        informe.probar("Cifrado sobre la USB", || Err(Falla::texto("sin USB o sin la zona de pruebas")));
        return;
    };
    let mut disco = zona.abrir(usb, Uso::Cifrado);
    informe.probar_con("Formatear con Argon2id, escribir 1 MiB, reabrir, y que la USB no tenga el texto", |detalle| {
        let o = Opciones { desplazamiento_datos: 2 << 20, carriles: 4, memoria_kib: 1024, ..opciones_de_prueba() };
        cifrado::formatear(&mut disco, CLAVE, &o).map_err(mal("formatear"))?;
        let datos = texto_repetido(1 << 20);
        let mut v = abrir(&mut disco, CLAVE, false)?;
        let inicio = Instante::ahora();
        escribir_sectores(&mut v, 0, &datos)?;
        v.vaciar().map_err(|e| Falla::texto(format!("vaciar: {:?}", e)))?;
        let escribir = inicio.transcurrido();
        v.cerrar();
        let inicio = Instante::ahora();
        let mut v = abrir(&mut disco, CLAVE, true)?;
        let apertura = inicio.transcurrido();
        let inicio = Instante::ahora();
        let leido = leer_sectores(&mut v, 0, datos.len())?;
        detalle.push(format!("abrir {}; 1 MiB: escribir y vaciar {}, leer {}", apertura, escribir, inicio.transcurrido()));
        exigir(leido == datos, || String::from("no se relee lo escrito"))?;
        v.cerrar();
        no_abre(&mut disco, OTRA, ErrorCifrado::ClaveIncorrecta)?;
        // Leído de la USB sin pasar por el cifrado.
        let por_mib = (1 << 20) / disco.tamano_bloque() as u64;
        for mib in 0..3 {
            let crudo = leer_sectores(&mut disco, mib * por_mib, 1 << 20)?;
            exigir(!contiene(&crudo, MARCA), || format!("el texto claro se ve en el MiB {} de la zona", mib))?;
        }
        Ok(dice("lo escrito se relee con la clave y en la USB no está en claro", "1 MiB"))
    });
    informe.probar("Claves y cabecera dañada en la USB", || {
        let mut v = abrir(&mut disco, CLAVE, false)?;
        v.agregar_clave(CLAVE, OTRA).map_err(mal("agregar"))?;
        v.quitar_clave(OTRA).map_err(mal("quitar"))?;
        v.cerrar();
        no_abre(&mut disco, OTRA, ErrorCifrado::ClaveIncorrecta)?;
        let basura = patron(disco.tamano_bloque(), 51);
        let segundo_bloque = (4096 / disco.tamano_bloque()) as u64;
        escribir_sectores(&mut disco, segundo_bloque, &basura)?;
        let antes = cifrado::reconocer(&mut disco).map_err(mal("reconocer"))?.and_then(|i| i.copia_danada);
        exigir(antes == Some(Copia::Primera), || format!("dañada la primera copia dice {:?}", antes))?;
        abrir(&mut disco, CLAVE, false)?.cerrar();
        let despues = cifrado::reconocer(&mut disco).map_err(mal("reconocer"))?.and_then(|i| i.copia_danada);
        exigir(despues.is_none(), || format!("tras abrir sigue dañada {:?}", despues))?;
        Ok(dice("agregó y quitó una clave y rehízo la copia dañada", "bien"))
    });
    informe.probar("Un sistema de archivos FAT encima, en la USB", || {
        // Con su propia caja, como la usan las demás piezas.
        let caja: Box<_> = Box::new(zona.abrir(usb, Uso::Cifrado));
        fat_encima(caja)?;
        Ok(dice("FAT12 sobre el volumen cifrado de la USB: escribir, reabrir y leer", "100000 bytes iguales"))
    });
}
