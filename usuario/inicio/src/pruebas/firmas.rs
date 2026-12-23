//! Las firmas y cifrados de `cripto` y lo que `paquetes` lee, contra vectores
//! publicados (RFC 5869, 6979, 7748, 8032, 8439 y los de GCM de NIST). Lo que
//! no tiene vector publicado que quepa aquí (RSA, P-384, OpenPGP, los
//! comprimidos y los archivadores) se generó con OpenSSL, GnuPG, zstd, xz,
//! gzip, tar, cpio y ar, con claves desechables. Todo en memoria.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use cripto::chacha;
use cripto::ec::{self, Curva};
use cripto::ed25519;
use cripto::gcm::Gcm;
use cripto::hkdf;
use cripto::rsa::Publica;
use cripto::x25519;
use cripto::{Hash, sha256};
use paquetes::Leer;
use paquetes::ar::Ar;
use paquetes::comprimido;
use paquetes::cpio::Cpio;
use paquetes::entrada::Tipo;
use paquetes::gzip::Gzip;
use paquetes::openpgp::{Huella, Llavero, Motivo};
use paquetes::rutas;
use paquetes::tar::Tar;
use paquetes::xz::Xz;
use paquetes::zstd::Zstd;

use crate::informe::{Falla, Informe, R, dice, exigir};

/// Los bytes de unas cifras hexadecimales (espacios aparte).
fn h(cifras: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(cifras.len() / 2);
    let mut alta = None;
    for d in cifras.chars().filter_map(|c| c.to_digit(16)) {
        match alta.take() {
            Some(a) => v.push((a << 4 | d) as u8),
            None => alta = Some(d),
        }
    }
    v
}

fn h32(cifras: &str) -> Result<[u8; 32], Falla> {
    h(cifras).try_into().map_err(|_| Falla::texto("el vector no mide 32 bytes"))
}

fn igual(hay: &[u8], esperado: &[u8], que: &str) -> Result<(), Falla> {
    if hay == esperado {
        return Ok(());
    }
    let desde = hay.iter().zip(esperado).position(|(a, b)| a != b).unwrap_or(hay.len().min(esperado.len()));
    let trozo = |v: &[u8]| crate::apoyo::hex(v.get(desde..(desde + 16).min(v.len())).unwrap_or_default());
    Err(Falla::texto(format!(
        "{}: se esperaban {} bytes y salieron {}; difieren desde el {}: se esperaba «{}» y salió «{}»",
        que,
        esperado.len(),
        hay.len(),
        desde,
        trozo(esperado),
        trozo(hay)
    )))
}

/// `verifica` acepta lo bueno y rechaza lo que cambió en un bit.
fn verifica_y_rechaza(que: &str, buena: &[u8], verifica: impl Fn(&[u8]) -> bool) -> Result<(), Falla> {
    exigir(verifica(buena), || format!("{}: la firma del vector se rechazó", que))?;
    let mut mala = Vec::from(buena);
    for i in [0, mala.len() / 2, mala.len() - 1] {
        mala[i] ^= 1;
        exigir(!verifica(&mala), || format!("{}: se aceptó la firma con el byte {} cambiado", que, i))?;
        mala[i] ^= 1;
    }
    exigir(!verifica(&mala[..mala.len() - 1]), || format!("{}: se aceptó la firma cortada", que))
}

fn rsa() -> R {
    let clave = Publica::nueva(&h(RSA_N), &h(RSA_E)).ok_or_else(|| Falla::texto("la clave RSA de 2048 bits se rechazó"))?;
    exigir(clave.bits() == 2048, || format!("la clave mide {} bits", clave.bits()))?;
    let resumen = h(RSA_RESUMEN);
    igual(&sha256(b"mensaje firmado para la prueba de RSA"), &resumen, "SHA-256 del mensaje")?;
    verifica_y_rechaza("RSA PKCS#1 v1.5", &h(RSA_PKCS1), |f| clave.verificar_pkcs1(Hash::Sha256, &resumen, f))?;
    verifica_y_rechaza("RSA-PSS", &h(RSA_PSS), |f| clave.verificar_pss(Hash::Sha256, 32, &resumen, f))?;
    exigir(!clave.verificar_pkcs1(Hash::Sha256, &resumen, &h(RSA_PSS)), || String::from("PKCS#1 aceptó una firma PSS"))?;
    Ok(dice("RSA 2048: verificó PKCS#1 v1.5 y PSS y rechazó lo cambiado", "bien"))
}

fn ed() -> R {
    let (publica, mensaje) = (h(ED_PUBLICA), h(ED_MENSAJE));
    verifica_y_rechaza("Ed25519 (RFC 8032, prueba 3)", &h(ED_FIRMA), |f| ed25519::verificar(&publica, &mensaje, f))?;
    exigir(!ed25519::verificar(&publica, b"otro", &h(ED_FIRMA)), || String::from("Ed25519 aceptó la firma de otro mensaje"))?;
    Ok(dice("Ed25519: el vector del RFC 8032", "bien"))
}

fn ecdsa() -> R {
    for (curva, nombre, publica, resumen, r, s) in [
        (Curva::P256, "P-256 (RFC 6979)", P256_PUBLICA, P256_RESUMEN, P256_R, P256_S),
        (Curva::P384, "P-384", P384_PUBLICA, P384_RESUMEN, P384_R, P384_S),
    ] {
        let (publica, resumen, r, s) = (h(publica), h(resumen), h(r), h(s));
        verifica_y_rechaza(&format!("ECDSA {} r", nombre), &r, |x| ec::verificar(curva, &publica, &resumen, x, &s))?;
        verifica_y_rechaza(&format!("ECDSA {} s", nombre), &s, |x| ec::verificar(curva, &publica, &resumen, &r, x))?;
    }
    let p = ec::publica(Curva::P256, &h(P256_PRIVADA)).ok_or_else(|| Falla::texto("P-256: no dio la clave pública"))?;
    igual(&p, &h(P256_PUBLICA), "P-256: clave pública del vector")?;
    let (a, b) = (h(P256_PRIVADA), h(X_A));
    let pb = ec::publica(Curva::P256, &b).ok_or_else(|| Falla::texto("P-256: no dio la segunda pública"))?;
    let uno = ec::acordar(Curva::P256, &a, &pb).ok_or_else(|| Falla::texto("ECDH: el primero no acordó"))?;
    let otro = ec::acordar(Curva::P256, &b, &p).ok_or_else(|| Falla::texto("ECDH: el segundo no acordó"))?;
    igual(&uno, &otro, "ECDH: los dos lados")?;
    Ok(dice("ECDSA P-256 y P-384 y ECDH", "bien"))
}

fn x() -> R {
    let (a, ap, b, bp, comun) = (h32(X_A)?, h32(X_A_PUBLICA)?, h32(X_B)?, h32(X_B_PUBLICA)?, h32(X_COMUN)?);
    igual(&x25519::publica(&a), &ap, "X25519: pública de Alicia")?;
    igual(&x25519::publica(&b), &bp, "X25519: pública de Beto")?;
    for (mia, suya) in [(&a, &bp), (&b, &ap)] {
        let s = x25519::acordar(mia, suya).ok_or_else(|| Falla::texto("X25519 no acordó"))?;
        igual(&s, &comun, "X25519: secreto compartido")?;
    }
    exigir(x25519::acordar(&a, &[0; 32]).is_none(), || String::from("X25519 acordó con un punto de orden bajo"))?;
    Ok(dice("X25519: los vectores del RFC 7748", "bien"))
}

fn aead() -> R {
    let gcm = Gcm::nuevo(&h(GCM_CLAVE)).map_err(|e| Falla::texto(format!("AES-GCM: {}", e)))?;
    let nonce: [u8; 12] = h(GCM_NONCE).try_into().map_err(|_| Falla::texto("nonce de GCM"))?;
    let (aad, claro) = (h(GCM_AAD), h(GCM_CLARO));
    let mut d = claro.clone();
    let marca = gcm.cifrar(&nonce, &aad, &mut d);
    igual(&d, &h(GCM_CIFRADO), "AES-128-GCM: cifrado")?;
    igual(&marca, &h(GCM_ETIQUETA), "AES-128-GCM: etiqueta")?;
    let mut mala = marca;
    mala[0] ^= 1;
    exigir(!gcm.descifrar(&nonce, &aad, &mut d, &mala) && d == h(GCM_CIFRADO), || String::from("GCM descifró con la etiqueta mala o tocó los datos"))?;
    exigir(gcm.descifrar(&nonce, &aad, &mut d, &marca), || String::from("GCM rechazó su propia etiqueta"))?;
    igual(&d, &claro, "AES-128-GCM: descifrado")?;

    let clave = h32(CHACHA_CLAVE)?;
    let nonce: [u8; 12] = h(CHACHA_NONCE).try_into().map_err(|_| Falla::texto("nonce de ChaCha20"))?;
    let (aad, claro) = (h(CHACHA_AAD), h(CHACHA_CLARO));
    let mut d = claro.clone();
    let marca = chacha::cifrar(&clave, &nonce, &aad, &mut d);
    igual(&d, &h(CHACHA_CIFRADO), "ChaCha20-Poly1305: cifrado")?;
    igual(&marca, &h(CHACHA_ETIQUETA), "ChaCha20-Poly1305: etiqueta")?;
    exigir(!chacha::descifrar(&clave, &nonce, b"otra", &mut d, &marca), || String::from("ChaCha20-Poly1305 aceptó otros datos asociados"))?;
    exigir(chacha::descifrar(&clave, &nonce, &aad, &mut d, &marca), || String::from("ChaCha20-Poly1305 rechazó su etiqueta"))?;
    igual(&d, &claro, "ChaCha20-Poly1305: descifrado")?;
    Ok(dice("AES-128-GCM y ChaCha20-Poly1305: cifró, descifró y rechazó lo cambiado", "bien"))
}

fn derivacion() -> R {
    let prk = hkdf::extraer(Hash::Sha256, &h(HKDF_SAL), &h(HKDF_IKM));
    igual(&prk, &h(HKDF_PRK), "HKDF: extraer")?;
    let okm = hkdf::expandir(Hash::Sha256, &prk, &h(HKDF_INFO), 42).map_err(|e| Falla::texto(format!("HKDF: {}", e)))?;
    igual(&okm, &h(HKDF_OKM), "HKDF: expandir")?;
    exigir(hkdf::expandir(Hash::Sha256, &prk, b"", 255 * 32 + 1).is_err(), || String::from("HKDF dio más de 255 bloques"))?;
    Ok(dice("HKDF-SHA-256: el caso 1 del RFC 5869", "bien"))
}

const ED_HUELLA: &str = "37587F098C6CA79A05F83BDD51656769315957F9";
const RSA_HUELLA: &str = "792DCBC0606AFA731F78E687FC9218354B394A0B";
/// Cuándo se hicieron las firmas, en segundos Unix.
const FIRMADAS: u64 = 1_797_997_489;

fn llavero(clave: &str, huella: &str) -> Result<Llavero, Falla> {
    let mut l = Llavero::leer(&h(clave)).map_err(|m| Falla::texto(format!("leer el certificado: {}", m)))?;
    let fijada = Huella::de_hex(huella).ok_or_else(|| Falla::texto("la huella de la prueba está mal escrita"))?;
    let hay: Vec<Huella> = l.huellas().collect();
    exigir(hay == [fijada], || format!("huellas del certificado: {:?}; se esperaba {}", hay, huella))?;
    l.fijar(&[fijada]);
    Ok(l)
}

fn openpgp() -> R {
    let (datos, firma, claro) = (h(PGP_DATOS), h(PGP_FIRMA), h(PGP_CLARO));
    let ed = llavero(PGP_CLAVE_ED, ED_HUELLA)?;
    let quien = ed.verificar(&datos, &firma, FIRMADAS + 60).map_err(|m| Falla::texto(format!("firma suelta Ed25519: {}", m)))?;
    exigir(format!("{}", quien.primaria).eq_ignore_ascii_case(ED_HUELLA), || format!("firmó {}", quien.primaria))?;
    let mut otros = datos.clone();
    otros[0] ^= 1;
    let r = ed.verificar(&otros, &firma, FIRMADAS + 60);
    exigir(matches!(r, Err(Motivo::Mala)), || format!("datos cambiados: se esperaba «firma mala» y dio {:?}", r.map(|q| q.creada)))?;

    let rsa = llavero(PGP_CLAVE_RSA, RSA_HUELLA)?;
    let (texto, _) = rsa.verificar_claro(&claro, FIRMADAS + 60).map_err(|m| Falla::texto(format!("mensaje en claro RSA: {}", m)))?;
    igual(&texto, &datos, "texto del mensaje firmado en claro")?;
    let r = rsa.verificar(&datos, &firma, FIRMADAS + 60);
    exigir(matches!(r, Err(Motivo::ClaveDesconocida)), || format!("firma de otra clave: {:?}", r.map(|q| q.creada)))?;
    let sin_fijar = Llavero::leer(&h(PGP_CLAVE_ED)).map_err(|m| Falla::texto(format!("{}", m)))?;
    let r = sin_fijar.verificar(&datos, &firma, FIRMADAS + 60);
    exigir(matches!(r, Err(Motivo::SinHuellasFijadas)), || format!("sin huellas fijadas: {:?}", r.map(|q| q.creada)))?;
    Ok(dice("OpenPGP: firma suelta Ed25519 y mensaje en claro RSA; rechazó lo cambiado y lo no fijado", "bien"))
}

/// El texto que se comprimió.
fn texto() -> Vec<u8> {
    let mut t = String::new();
    for i in 0..300u32 {
        t.push_str(&format!("linea {:04} de la prueba de Nuvarok: {:03}\n", i, i * i % 977));
    }
    t.into_bytes()
}

fn todo(mut origen: impl Leer, que: &str) -> Result<Vec<u8>, Falla> {
    origen.leer_todo(1 << 20).map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

fn comprimidos() -> R {
    let esperado = texto();
    let (z, x, g) = (h(ZSTD), h(XZ), h(GZIP));
    igual(&todo(Zstd::nuevo(&z[..]), "zstd")?, &esperado, "zstd")?;
    igual(&todo(Xz::nuevo(&x[..]), "xz")?, &esperado, "xz")?;
    igual(&todo(Gzip::nuevo(&g[..]), "gzip")?, &esperado, "gzip")?;
    for (que, datos) in [("zstd", &z), ("xz", &x), ("gzip", &g)] {
        let abierto = comprimido::abrir(&datos[..]).map_err(|e| Falla::texto(format!("abrir {}: {}", que, e)))?;
        igual(&todo(abierto, que)?, &esperado, que)?;
        let mut cortado = comprimido::abrir(&datos[..datos.len() - 5]).map_err(|e| Falla::texto(format!("{}: {}", que, e)))?;
        exigir(cortado.leer_todo(1 << 20).is_err(), || format!("{} cortado se leyó sin error", que))?;
        let mut dañado = datos.clone();
        let medio = dañado.len() / 2;
        dañado[medio] ^= 0x55;
        let r = comprimido::abrir(&dañado[..]).and_then(|mut f| f.leer_todo(1 << 20));
        exigir(r != Ok(esperado.clone()) && r.is_err(), || format!("{} con un byte cambiado se leyó sin error", que))?;
    }
    Ok(dice("zstd, xz y gzip dieron el texto y rechazaron cortados y dañados", format!("{} bytes", esperado.len())))
}

fn nombre_largo() -> String {
    format!("carpeta/nombre-{}fin.txt", "muy-largo-".repeat(11))
}

/// Lo que tar y cpio guardaron.
fn esperadas() -> [(String, Tipo, &'static [u8], &'static [u8]); 4] {
    [
        (String::from("carpeta"), Tipo::Directorio, b"", b""),
        (String::from("carpeta/enlace"), Tipo::Simbolico, b"hola.txt", b""),
        (String::from("carpeta/hola.txt"), Tipo::Archivo, b"", b"hola desde un archivador\n"),
        (nombre_largo(), Tipo::Archivo, b"", b"largo\n"),
    ]
}

fn archivadores() -> R {
    let comprimido_tar = h(TAR);
    let mut tar = Tar::nuevo(Gzip::nuevo(&comprimido_tar[..]));
    let cpio_bytes = h(CPIO);
    let mut cpio = Cpio::nuevo(&cpio_bytes[..]);
    for (ruta, tipo, destino, contenido) in esperadas() {
        for que in ["tar", "cpio"] {
            let e = if que == "tar" { tar.siguiente() } else { cpio.siguiente() };
            let e = e.map_err(|e| Falla::texto(format!("{}: {}", que, e)))?;
            let e = e.ok_or_else(|| Falla::texto(format!("{}: se acabó antes de «{}»", que, ruta)))?;
            exigir(e.ruta == ruta.as_bytes() && e.tipo == tipo, || {
                format!("{}: se esperaba «{}» {:?} y vino «{}» {:?}", que, ruta, tipo, String::from_utf8_lossy(&e.ruta), e.tipo)
            })?;
            igual(&e.destino, destino, "destino del enlace")?;
            if tipo == Tipo::Archivo {
                exigir(e.modo & 0o7777 == 0o644 && e.uid == 0 && e.modificado.segundos == 1_000_000_000, || {
                    format!("{} «{}»: modo {:o}, uid {}, tiempo {}", que, ruta, e.modo, e.uid, e.modificado.segundos)
                })?;
                let hay = if que == "tar" { todo(&mut tar, que)? } else { todo(&mut cpio, que)? };
                igual(&hay, contenido, &ruta)?;
            }
        }
    }
    let fin = tar.siguiente().map_err(|e| Falla::texto(format!("tar: {}", e)))?;
    let fin_cpio = cpio.siguiente().map_err(|e| Falla::texto(format!("cpio: {}", e)))?;
    exigir(fin.is_none() && fin_cpio.is_none(), || String::from("tar o cpio traen entradas de más"))?;

    let bytes = h(AR);
    let mut ar = Ar::nuevo(&bytes[..]);
    for (nombre, contenido) in [("uno", &b"primero\n"[..]), ("dos-con-nombre-bastante-largo.txt", b"segundo miembro")] {
        let m = ar.siguiente().map_err(|e| Falla::texto(format!("ar: {}", e)))?;
        let m = m.ok_or_else(|| Falla::texto(format!("ar: falta «{}»", nombre)))?;
        igual(&m.nombre, nombre.as_bytes(), "nombre en ar")?;
        igual(&todo(&mut ar, "ar")?, contenido, nombre)?;
    }
    exigir(ar.siguiente().map_err(|e| Falla::texto(format!("ar: {}", e)))?.is_none(), || String::from("ar trae miembros de más"))?;
    Ok(dice("tar (en gzip), cpio y ar: nombres, tipos, permisos, enlaces y contenido", "bien"))
}

fn fuera_de_la_raiz() -> R {
    for mala in [&b"../x"[..], b"a/../../x", b"/a/..", b"a\0b"] {
        exigir(rutas::sanear(mala).is_err(), || format!("sanear aceptó «{}»", String::from_utf8_lossy(mala)))?;
    }
    let buena = rutas::sanear(b"/./a//b/").map_err(|e| Falla::texto(format!("sanear: {}", e)))?;
    igual(&buena, b"a/b", "sanear")?;
    // Un enlace que apunta afuera se sigue como si la raíz del árbol fuera «/».
    let destino = rutas::resolver(b"sale/etc/clave", |r| (r == b"sale").then(|| Vec::from(&b"../../../.."[..])))
        .map_err(|e| Falla::texto(format!("resolver: {}", e)))?;
    igual(&destino, b"etc/clave", "resolver un enlace que quiere salirse")?;
    let bucle = rutas::resolver(b"a/x", |r| (r == b"a").then(|| Vec::from(&b"a"[..])));
    exigir(bucle.is_err(), || String::from("un enlace a sí mismo se resolvió"))?;

    let bytes = h(TAR_SALE);
    let r = Tar::nuevo(&bytes[..]).siguiente();
    exigir(r.is_err(), || format!("tar entregó la ruta «{:?}»", r.as_ref().map(|e| e.as_ref().map(|e| &e.ruta))))?;
    let bytes = h(CPIO_SALE);
    let r = Cpio::nuevo(&bytes[..]).siguiente();
    exigir(r.is_err(), || format!("cpio entregó la ruta «{:?}»", r.as_ref().map(|e| e.as_ref().map(|e| &e.ruta))))?;
    Ok(dice("una ruta con «..» no sale de la raíz: sanear, resolver, tar y cpio", "rechazadas"))
}

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("firmas, cifrados y paquetes (cripto y paquetes)");
    informe.probar("RSA: PKCS#1 v1.5 y PSS", rsa);
    informe.probar("Ed25519", ed);
    informe.probar("ECDSA y ECDH en P-256 y P-384", ecdsa);
    informe.probar("X25519", x);
    informe.probar("AES-GCM y ChaCha20-Poly1305", aead);
    informe.probar("HKDF", derivacion);
    informe.probar("Firmas OpenPGP", openpgp);
    informe.probar("zstd, xz y gzip", comprimidos);
    informe.probar("tar, cpio y ar", archivadores);
    informe.probar("Rutas que quieren salirse de la raíz", fuera_de_la_raiz);
}

// ---- Vectores --------------------------------------------------------------

const ED_PUBLICA: &str = "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025";
const ED_MENSAJE: &str = "af82";
const ED_FIRMA: &str = "\
    6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc659\
    4a7c15e9716ed28dc027beceea1ec40a";
const X_A: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
const X_A_PUBLICA: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
const X_B: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
const X_B_PUBLICA: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
const X_COMUN: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
const GCM_CLAVE: &str = "feffe9928665731c6d6a8f9467308308";
const GCM_NONCE: &str = "cafebabefacedbaddecaf888";
const GCM_CLARO: &str = "\
    d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525\
    b16aedf5aa0de657ba637b39";
const GCM_AAD: &str = "feedfacedeadbeeffeedfacedeadbeefabaddad2";
const GCM_CIFRADO: &str = "\
    42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa05\
    1ba30b396a0aac973d58e091";
const GCM_ETIQUETA: &str = "5bc94fbc3221a5db94fae95ae7121a47";
const CHACHA_CLAVE: &str = "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f";
const CHACHA_NONCE: &str = "070000004041424344454647";
const CHACHA_AAD: &str = "50515253c0c1c2c3c4c5c6c7";
const CHACHA_CLARO: &str = "\
    4c616469657320616e642047656e746c656d656e206f662074686520636c617373206f66202739393a20496620492063\
    6f756c64206f6666657220796f75206f6e6c79206f6e652074697020666f7220746865206675747572652c2073756e73\
    637265656e20776f756c642062652069742e";
const CHACHA_CIFRADO: &str = "\
    d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b\
    1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
    3ff4def08e4b7a9de576d26586cec64b6116";
const CHACHA_ETIQUETA: &str = "1ae10b594f09e26a7e902ecbd0600691";
const HKDF_IKM: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";
const HKDF_SAL: &str = "000102030405060708090a0b0c";
const HKDF_INFO: &str = "f0f1f2f3f4f5f6f7f8f9";
const HKDF_PRK: &str = "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5";
const HKDF_OKM: &str = "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865";
const P256_PRIVADA: &str = "c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721";
const P256_PUBLICA: &str = "\
    0460fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb67903fe1008b8bc99a41ae9e95628bc\
    64f2f1b20c2d7e9f5177a3c294d4462299";
const P256_RESUMEN: &str = "af2bdbe1aa9b6ec1e2ade1d694f41fc71a831d0268e9891562113d8a62add1bf";
const P256_R: &str = "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716";
const P256_S: &str = "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8";
const P384_PUBLICA: &str = "\
    04c81cd17c2e27ab237fe119787f2fd519fceace916cfc4ad4d3a5da26844b0418759613cdf44c6fafa6e8b996a38c5c\
    3b696054c89a4a2de02b106f7ff293d84dccfcad4782e9a93e8780ef6c64dd1f56bdb208f80d26e496e4a0db80538b89\
    2a";
const P384_RESUMEN: &str = "9a9083505bc92276aec4be312696ef7bf3bf603f4bbd381196a029f340585312313bca4a9b5b890efee42c77b1ee25fe";
const P384_R: &str = "bfd4589e0c49dbc16456e5008d9b8be2abf1ca8c73e5f64fbb9c74008cf98e12a15ef55546178772c053cf0aefeb93d0";
const P384_S: &str = "4ca5881b97c795ac67ec7c5dd54e57abf19abf7e42884b8314c578d73fcc74996ba7db99f9f8845c371c375838d735b0";
const RSA_N: &str = "\
    bc9a063dcc30fbccc237c61df8003bd974e72d722aea698d7dc64cb792a52f9dfd62611d5c5ee432b3d37ddd2f39b98f\
    424e6ba5b5d5d8090314e7f36299c3dda48ce9d33a1254104a30389021e5b871811d79857c577083d89f532414484b8d\
    1efbba4105e81089e11a1f6f2a4346537615da4eba57b637ff1dd7f1c6646864b907a239f950ca2a41648de9716b5a9a\
    bc05dcc7efb6dfba081de11315742e68a1e78a595a676c5752f25e989792a97cdbac9bace475222e2f44e3fe574554d6\
    7fc59e990e1c0790880506ae68b87c1fffb4ecc58abd38b9fa13c41f00a432e2ed863665fd39c424e4f88a6e63785339\
    b98b1c9560012cfede41123cdf94793d";
const RSA_E: &str = "010001";
const RSA_RESUMEN: &str = "c0789c080eb8343c599f65da5f1d5fc31c7263f00a1cd5d845368f35599ac906";
const RSA_PKCS1: &str = "\
    b469ba2b49295773c3cc9e8f21f6bfc04e859076f457ee9a6341c4385d41a0dbbd9b2f34d0e8a74a482060db6a84e1d6\
    d4818423820123d8b45a229aef2a74360cd18bd485e9e6ae1497d32fc71abf9e603907a2d3a31ad77362a4632eb4ee28\
    8096d28b7d6330ebff10ea13331bac3955dee90a49d0fd82844f74f43dd698e46399ce619df38e0e7e42f87370d7b0ba\
    2c2dc46309b3e64b519214ce0e478505cc46467366c193703d741ed8b249a491e934821c196023f46c95a2e757586714\
    dd124a3ecb88c0c5e4b3239ec7cf37635b62398564e6604aabf1e28b59e3d62e86b82e12e0bae84e4592b993ca220f9d\
    177fbe498f3a79e6dab0e12f21b3732c";
const RSA_PSS: &str = "\
    38d846c75fcea503e5858e7e2682f9f6a4d0b5bf2595ff95bb65b2429830f2eb51a7f8fd2e3f369d6573ec5c6e6a1f73\
    b0407a5654993e2fad3679b6c4f7a069908557451f4456801d099bfdf3ebe4fa5813084097c995ff7588b459b12e7e78\
    f239a17d21c22cf785364b3f0425f337379f325697ac9df264444c77308662e44ba52d5078f4f8ffeddb6b08b7fa65f2\
    5e52b1a9d5431c0ea449ab5f8a1a7c69b7ad2874b83c7cf4045d7053d37de38a5af2a0c22665177b5b1891905351f3c4\
    3a114ba20530554903516fe33773a1791cd18c879f71c6bbeb408d8075d5a419fa94ecb1b238883c0e508bd0bde0daaf\
    35124940defc1ee0101d2dd65f0d815c";
const PGP_CLAVE_ED: &str = "\
    2d2d2d2d2d424547494e20504750205055424c4943204b455920424c4f434b2d2d2d2d2d0a0a6d444d45617974447352\
    594a4b7759424241486152773842415164414d486770637a52476558753365726f47435239655041764f4b3475633474\
    7166716763630a545141794f4775304b6c4279645756695953424f64585a68636d39724947566b49447877636e566c59\
    6d46415a586868625842735a533570626e5a6862476c6b0a506f695142424d5743674134466945454e31682f43597873\
    70356f462b4476645557566e6154465a562f6b46416d73725137454347774d4643776b49427749470a46516f4a434173\
    434242594341774543486745434634414143676b515557566e6154465a562f6d55577745412b4d313269343863447843\
    665a5a6962552b42500a4b6f6b38634e4646434c51334d474f71394e6b7138456f424150774d314a56624641636b4732\
    7453474b4c332f57315549654358524d554f7649584f694262650a4d6c674e0a3d535955380a2d2d2d2d2d454e442050\
    4750205055424c4943204b455920424c4f434b2d2d2d2d2d0a";
const PGP_CLAVE_RSA: &str = "\
    2d2d2d2d2d424547494e20504750205055424c4943204b455920424c4f434b2d2d2d2d2d0a0a6d51454e424773725137\
    4542434143342f3643565375707554302b70325976634563644750475a66685475326341313843642b56783354394a6d\
    70762b6e5a470a6847623030615964315465554b6e6b7577732b6c472f7237554959452f594555642f506b534765306d\
    764e4e45736f462b523233666657426b6c456d6173686b0a505a4d727836464b5139445379714d46772b615572582b73\
    43667945463435673472576e557148544a5675534b524362576c2b612b31556f5131673846596f760a494342454e6f59\
    4f35582f3172553934384b49464769365262494f6c58766f69516b63456663544769526d4d49657875517a4856477a79\
    61374e504a6676324a0a49586c6f6c5a715a724144463136516c2b38654e426f437268784567687976333332686c4335\
    59653670717262484d623679444a4772736b357a415258784b480a6c624f37677436597054427966563878573245362f\
    635a446948596e77497253544d514841424542414147304b464279645756695953424f64585a68636d39720a49484a7a\
    59534138636e4e6851475634595731776247557561573532595778705a44364a415534454577454b4144675749515235\
    4c63764159477236637839340a356f66386b686731537a6c4b4377554361797444735149624177554c43516748416759\
    5643676b49437749454667494441514965415149586741414b435244380a6b686731537a6c4b43336675422f3934502f\
    6e374d4d35756d7576752f614550385a323561666457454673676e656b696c7345796863574b777a4348424556670a47\
    374d4d4c693634313355647035494f3779436a727a452b3535495877323848724653484d77323338426f6e4f6c366e32\
    2f7a4c594152474a2b51516d4e56320a79466630505335706875515a5566506455734d65626b697065324f5533727652\
    5a686f63724c4270697a4f674876354441644d456547576b68766b37786c44490a304e38443470653161495730707571\
    75462f3034445a393251624d6138717251784a75464341334933394b7a707233686c4b4d327050393931543539485169\
    650a374953564f754b7456597a396744506b452f497a4257326e6a79522f6d42507856634d515956574b455871367a6b\
    5046627871593377445a2f552b61304d31680a71384f4b364a30303770305a2f6e6d37636d63694766747776586f2f4c\
    35557a556c44550a3d79664e4a0a2d2d2d2d2d454e4420504750205055424c4943204b455920424c4f434b2d2d2d2d2d\
    0a";
const PGP_FIRMA: &str = "\
    888d04001608003516210437587f098c6ca79a05f83bdd51656769315957f905026b2b43b1171c707275656261406578\
    616d706c652e696e76616c6964000a091051656769315957f91e7d00ff66f26efebb206d5b0f4a598f0fd26cd0dd1f25\
    cf44af6b59e912b8c168c8bafa0100d570d0a68b0a69b003c4958b560c0698e6f75f52d11e0519bfaaa0f48245590d";
const PGP_CLARO: &str = "\
    2d2d2d2d2d424547494e20504750205349474e4544204d4553534147452d2d2d2d2d0a486173683a205348413235360a\
    0a7061717565746520646520707275656261206465204e757661726f6b0a736567756e6461206c696e65610a0a2d2d2d\
    2d2d424547494e20504750205349474e41545552452d2d2d2d2d0a0a695146494241454243414179466945456553334c\
    774742712b6e4d66654f61482f4a49594e55733553677346416d73725137455548484a7a5955426c654746740a634778\
    6c4c6d6c75646d46736157514143676b512f4a49594e5573355367756f3741662b4d3165377453574f385742306e4442\
    694e6e6f7773344a53666868630a566a304f58432f4e6d664a4e332b6d66322b3544536e566154433744706f39546641\
    716535656e7052447236624a7854565978676b466a514e2f374c496e756e0a6d4d7058676c67544c553054634e656f6d\
    4a6e5373767331556e6c4550487475446f5a6b4c596d734672547652335542314d446d4370664b7a465455746a50560a\
    70387235417532356e46524830754c6355762f7a5a627539496a51756d6e50633579746439703752504e6e706b304834\
    6334686d706838795a7a5254397452410a52666d7464694c38516f6e47756e77786c717566614f3042584f706e6c3170\
    75766e306e6a354e78326f3664434933577a6f485445546d7a61674e64666564410a7a4b324f58496b654d4c50663263\
    337475494757466f4e526f352b7055506c796a4a3376612b69535568487371423979754364743466457041513d3d0a3d\
    45354c620a2d2d2d2d2d454e4420504750205349474e41545552452d2d2d2d2d0a";
const PGP_DATOS: &str = "7061717565746520646520707275656261206465204e757661726f6b0a736567756e6461206c696e65610a";
const ZSTD: &str = "\
    28b52ffd0468fd1900fa4c200918a027190e608ff9621fb61cfaeaf02729654a32f1ba6f36479600860088006de527c7\
    118e8dc4f509aa2853b54321ae8ac64c24ce9de2339bd917695508799c7ee6bc76c94ca44e4c3d53fb59ca26716282e6\
    fb259550b1a310cedafa342d9e1e3255fa544608758c89ed9368bd5527d1d098e3a19e9616a3b1758c7929f5a2f198f4\
    bc1f69198c2d1651efd44b23637aa29f748c45c1b60140810308850409018682008304040443e1603018306c28181820\
    701034faa2e508fa696af683fd2ee5302ab1d95aa647b566a4c5e7321e4965218e22ed8873223b4d452fb59cd11da496\
    2a2729f3206994eaa7ac88914d53da3e5b33198b74c7902c1ca7787144af4e11fd592f2595614863c22d648fa89a1812\
    7628b4741529a90e3d8d16f7c5bdd78488ec991253b0f38453fc274abc3ac94916cd285eb392e36eaff45452296b1e44\
    8fb517a7e441243433715d2556b871ecb0c482f2f910aba4c8ec3466966b0aa1125b89f11b837e1935239290f9cb0b57\
    18e22052248adf5f9f1455228a752673c9348822551c1d77ac88e863cb337acd948867dec74889ac3d683c225f532562\
    da38d33285bb87b0c587a31e9b71fde22a49553544760d5b7211194e24cecd01057d5faa3a91646648f3a69d4b3ce43d\
    51b49dfd50554cc8a3a9845997be500963152b572ccf63514213f53317975522ca479c89e06634bbcce59e189d72f994\
    9e486ab24641151bbaf362d46e22da48edcada59864ea1c6fbd9fde465293d3ec57ae23d2bc1b3a451f9cade7ead4ab4\
    8d84ddaeb5e535ca26d898703397b14c2212a74e0e8258a81220c7f069e7f2970e22088c80d00bfedd0f4133d6a410f4\
    ffd07f5b4f4ee0693ff4df86314b0d9ab146e5f08d4ff3ff92135f05c97dd613805b41567d5d6c7553dfef0bf2f5f4b1\
    6b540edff869fe2f82c0533ff4df0629aef358f814dce028f29ebfce0ed05701fed913a462169a14939b46878d788394\
    94e9f1297e2212b054897a3e8914d7792cbc0aa6b205807f260c4b690ba07fd16d51d888374849991e4ff1139180a3c8\
    f7fc7526486852cc15968446878df807bbb1a01facf191da535c9aca220f77879bc529edd38f899d7f7a1df4c58e5070\
    69ce08b123145c6d841073a034e559af16b305002dc07b083e04f476";
const XZ: &str = "\
    fd377a585a000004e6d6b44604c08006e05d21011c0000000000000029772ff8e02edf02f85d00361a4a1f0b8fdd733f\
    0cbedc5128699d7e85a45deb7da53bdf7ccbf5744212533971d38c30028e3a1cae10c4b4621b96bfb6ea5f01a9a436a9\
    461a9545c14447fab61f4bfbbd15b7bc055d85acda7b6d76e13854ef2d7f2de94ea922ad0199a768e75146d1cd07697b\
    2794ebf831743495cd9863d3f90154b2ea75afd9d51c5a94ce240955d61676111c3358932d3427d4a9e23b6e4775e676\
    0c31c4ccf739e429081b5d9632fd709a448e57cc7bc804f6e35975098e40164d4b5b15e9c3e783cfceadcb160db539e9\
    0da1ae7d54e5cefda765986b94846fd8f47112ddf593ae3e89b7eb8e18f754df21e88b11d762b021b209af404c40cceb\
    211a2e9b180e8cec6cf5b356a28a8a56c41a9a3ab7bbecdeda11e945fee846933ac1debe233fa55699c5faea62470d06\
    a9e35d77d8011e5a6c608c3f9bbd4c26bff006e7ddf1244d96d872179b090c69cdb73804ab57ffdc5743a525d0499f01\
    6661f330d6dd934d6b84acfdaa22112e3605ea5d71509d719cefa86fb4794bb2699c7c72acb9f8f9d1f216a4b9604803\
    1651c9ca49debb5d49734f4d4df36b3ff39a2c34a54276f0f7b4238038de78209c5765d72a9b90c41e98ac3bbc9654ef\
    07842b1f9d23fc354ffd1c520498751708be9f6257c88560e3a1b2f7ac8418f3ae07e91f8946726ed4d1f0c355a9e2ce\
    9d6668fdd00f91f398f5908738d1d3ea7dc6556272c9885a74b09f2a6e94a11ec05e46c873381d16e01e7c4d4c8d6f81\
    3abc18e88392720427262f2d52b72907b3602c40e4ce6e8ec85843d541222264533326753f11aa62da1b1358a2c29edf\
    0f4a8013551deba1049201831bc160bac9d5080e75575f13406a765a6666f5740ec017c244ea0dfe682654f6b41ce88c\
    030f7693cabd46ec4f9b3a3900b045758d1feb8f2e61754287b74c75a3910f7c583e04c528f9dd03b8d0050ed04714c3\
    63f5f3a6a07f6be96c7e3b7c0c31a8b5ab860c73a8d0a14e29078d0846b46984147e91c0e7bda7da9656f04a8448a28c\
    294eb9b867e09655b64905c674dfd5113764e13fc6b34107e4ef59a18d8c0000cedf8a1feddbc7a800019c06e05d0000\
    9e0baa94b1c467fb020000000004595a";
const GZIP: &str = "\
    1f8b08000000000002037d9a416e5d370c45e7598597f0489192d845640f2eea4151a30d0224ebaf3388ef1d9dcc8c10\
    921e2f49f150fffdef7fdf5e5f9e8f7f2f7fbdbdbcbfbe7cfbfee3edcfd75f7f7cfdf1f3f5fb7ffffcf1eb7fbfbcffb6\
    0bb20bd925d995ec16d98dec0aec62cbaec12e5b761bec96ad77c0aeec7c17ecb67def80dd95ff02f408d323408f485b\
    0ff488d2f902f488adef0dd02346fe0bd0234d8f003db26d3dd023af9d0ff45869df0b7aac2dff25e851a647821e55b6\
    1ee85157e74bd0a353df9ba0471ff92f418f6d7a24e8b17d3dd0e3f8f9408fe3df0b7a5cf3df023dc6f458a0c798be8b\
    ea551dd9517e44ca8ef2e3c82f8bf2a3aeec408f15b61ee8b1c6ce077ad4b6ef053ddaea463d14574b76a0c7b17ba192\
    e245e72bd0e31e7d6f811ed3f25fd1fd71142fb5a94edabe54af5af95654af5af15c43f5457ee9877453fe36e8b17d3d\
    d2c3ced7a4877d6f931ee6bf263d46f1d2747f3cb62fe54728df9af263299e9bf2c3fcb2293fec5edd941f63eb811e13\
    3adfa6fecaeadfa67a75e597dde43fc5cbde14a7b61ee8d1d60f6dba3facffdb747fb4fc72a8df0dc5cba1fecafa9203\
    7ae448dfb3c82f8ae743f7f9c82f07f438a57839a0c7f5f5a8dfb57be15ceaeb94bf87fa2bbb072fd5aba578b954afcc\
    cf17f4b8565f2ee587e5ef053dd2e2fe527e5cc5cbdd54376c3deaaf969def523fa478be435c21bb79a8cf569c0ef5bb\
    dbd64bba67a4efd0fd6175778807cbeca8bf5a8a83a17a65fdcb801edbead0801e37946f433cb83eed82f83c1507417c\
    5ebe1ee9b14a76a8c7c88ef4d866477a9c2b3bd2e3da7a941f4fca8ef243f91bc4e7a1bc0ce2f3253e0ae2f31e5b8fea\
    554adfc0fb5cfe233ecf69d935f1a5e280f8fcb4ad47f787e23e88cfb3cc7fd4efdecfbc0ce2f3a3fb281279d0d6a3fb\
    5c5c1bc4e775e43fe2f3a3394d109fcf511c109f67d9bea04759fc219fb7f90feb95ec88cf53fd46109fb7ed4b7c7ed5\
    af05f2f9237d89cf97f999f87c5bfd233e9fb0f588071fc53df2f935ff0de9a67a407cfe0127b2033d96e62f417cbead\
    6e109f8fe6bb51d85f991dd5abc7be97ead5d87a87e6398a2be2f3327d89cfcfa37c233e7facbe109f2fbbf71bef73c5\
    3df1f9a8cf0ee2f3b47b86f8bc8f7d2ff1c7b5f5283f2cae88cfdbf2b29107956fc4e7313a1ff1795b9c129fdf525d23\
    3e0ff17e109fb7f52fc4e7d7eed58df312db97f8dce28af8fc5abc109f67ca8ef8bcc5a1417c3e560f90cfed9e263edf\
    a6efc1f995fc4c7cbe2cdf88cfb7f5bbcce7aa57c4e765fd24f1f9b1fc253e0fcd4f83f8bc6d5fe473ebeb88cf53f3d8\
    203edfe667e2f3c7ea29f1793db62ff187c515f179684e1d17e7edf233f1f9581e0dde1fda97f8fcd83d487c1ee2e418\
    ac57f233f1f9b57b7af0fdc3f6451e545e129f87dd33c4e7adbe3d1fd4e3911df657253bd24373f9243eff283eb2233d\
    6eca8ef223ec7c382fb17d0fcd0faeec8807c5d3497cbee7330e12dfcf97ce877caefe20037fcf20ff119f574a37e2f3\
    dbf233f1f97aec7cd4ef2edb97fa5df7dfa5fe5eba05fe9e4176c4e76d7e613eb7f5e8fd5cf3ab4c7c1f1cd9110f96d9\
    d1bc7dec7cd45fa9de27bf9f2b4e89cf535c9bc4e75b9c97c4e7a1fe3489cfb7ed8befe7ea5f92f8bc2dee17ce77cd8e\
    f823ec7cf47b1f7159129fd735ffd13c51f3b0243e2fb3233e1f8be7c2f9aee28ff87cecde2aac57d20ddfcf35f74ee2\
    f3b2ba51382fb17d490fabe3c4e7a3be2ef1fd5cef3d497c3e560f88cfeb28fe88cfc7ee37e2f3d6ef2392f8fcb17841\
    3e2f3b1fe587382089cf7bcc7fd85f290e88cf77495fe473fd1e24f1fd5c3c98c4e7697588f8fcd8fd417cbe2c8f90cf\
    dbce47fd957e6794c4e7e3fea37989d571e2f347f3f1243edfd60fe1fbb9383989cf8fe6847990071507c4e757fd7d22\
    9f8f9d8fea95f5e3c4e79de63fca0ff165129f6f8b17e2f3d4ef0092f8fcdabec4e7cbf28df87c34bf4fe2f3b67e83f8\
    3cacae119f1fbd6327f1f9f2efa5f995d567e2f3323be2f347ef9c497cbe355749e2f3d4dc27f1fddcee37e2f3b23e71\
    f0f770d28df87c5bdd203e4faba7f87eaeb94a129fd7d497ff01d6340eb3e02e0000";
const TAR: &str = "\
    1f8b0800000000000203ed974d128220184059778aef0229a0c0b6037809524a278506b5a9dba7d9c666fad9600bbfb7\
    817158f1e6e38db9f667d3e99804840e28211eebc0eb3aed55924a918ae9bb4aa42420c802f46da73d005929f9d3bfb1\
    b5ce4d40ff4afdee9f71ce19015eba5a47ddb543ffc1fd87bcea51b04cd3f7fe13f6e29fd1e138509cffe08cdea1306d\
    61a0b7a07d5e56175d38bf21c81a88e228de65ce1eb3ca9e02f6ffd3fc732ae62d186b41096438ff8bbdffd6357b6fb6\
    4d7fdbd6da1fdd22bb436543e71df9bfffaffda772deff64f85da0d8ff257868c2d8230882ac8e3b2322cb8400140000";
const CPIO: &str = "\
    303730373031303030303030303030303030343145443030303030303030303030303030303030303030303030323342\
    394143413030303030303030303030303030303030303030303030303030303030303030303030303030303030303030\
    303030303038303030303030303063617270657461000000303730373031303030303030303130303030413146463030\
    303030303030303030303030303030303030303030313342394143413030303030303030303830303030303030303030\
    3030303030303030303030303030303030303030303030303030303030463030303030303030636172706574612f656e\
    6c61636500000000686f6c612e7478743037303730313030303030303032303030303831413430303030303030303030\
    303030303030303030303030303133423941434130303030303030303139303030303030303030303030303030303030\
    303030303030303030303030303030303030303031313030303030303030636172706574612f686f6c612e7478740000\
    686f6c6120646573646520756e2061726368697661646f720a0000003037303730313030303030303033303030303831\
    413430303030303030303030303030303030303030303030303133423941434130303030303030303036303030303030\
    303030303030303030303030303030303030303030303030303030303030303038353030303030303030636172706574\
    612f6e6f6d6272652d6d75792d6c6172676f2d6d75792d6c6172676f2d6d75792d6c6172676f2d6d75792d6c6172676f\
    2d6d75792d6c6172676f2d6d75792d6c6172676f2d6d75792d6c6172676f2d6d75792d6c6172676f2d6d75792d6c6172\
    676f2d6d75792d6c6172676f2d6d75792d6c6172676f2d66696e2e74787400006c6172676f0a00003037303730313030\
    303030303030303030303030303030303030303030303030303030303030303030303030303130303030303030303030\
    303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030423030\
    303030303030545241494c45522121210000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    00000000000000000000000000000000";
const AR: &str = "\
    213c617263683e0a2f2f2020202020202020202020202020202020202020202020202020202020202020202020202020\
    202020202020202033362020202020202020600a646f732d636f6e2d6e6f6d6272652d62617374616e74652d6c617267\
    6f2e7478742f0a0a756e6f2f202020202020202020202020302020202020202020202020302020202020302020202020\
    363434202020202038202020202020202020600a7072696d65726f0a2f30202020202020202020202020202030202020\
    2020202020202020302020202020302020202020363434202020202031352020202020202020600a736567756e646f20\
    6d69656d62726f0a";
const TAR_SALE: &str = "\
    636172706574612f2e2e2f2e2e2f66756572612e74787400000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000003030303036343400303030303030300030303030303030003030303030303030303033003030303030303030\
    303030003031313634360020300000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000075737461720030300000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    00000000000000000000000000000000000000000000000000000000000000006d616c00000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
    0000000000000000000000000000000000000000000000000000000000000000";
const CPIO_SALE: &str = "\
    303730373031303030303030303130303030383141343030303030303030303030303030303030303030303030313030\
    303030303030303030303030303330303030303030303030303030303030303030303030303030303030303030303030\
    30303030313030303030303030302e2e2f2e2e2f66756572612e7478740000006d616c00303730373031303030303030\
    303130303030383141343030303030303030303030303030303030303030303030313030303030303030303030303030\
    303030303030303030303030303030303030303030303030303030303030303030303030303030303042303030303030\
    3030545241494c455221212100000000";
