//! El sistema de archivos Btrfs (`usuario/btrfs`) sobre discos en memoria.
//!
//! `construir.sh` hace con mkfs.btrfs cuatro volúmenes con archivos conocidos
//! (uno de 128 MiB con metadatos DUP y un subvolumen; tres mixtos de 16 MiB
//! comprimidos con zstd, zlib y lzo y con sumas xxhash64, sha256 y blake2b)
//! y los manda juntos en `BTRFS.IMG`, sin sus bloques en cero. Cada volumen se
//! arma en memoria propia y se monta como `DiscoMemoria`: ningún disco ni
//! aparato de almacenamiento real se toca. Todo se usa por la
//! interfaz general (`comun::archivos::SistemaArchivos`), más lo propio de
//! Btrfs: subvolúmenes, instantáneas, atributos extendidos y la revisión.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use btrfs::{
    AparatoBloques, Cambios, DiscoMemoria, ErrorArchivos, ErrorBloques, Nodo, NodoNuevo, OpcionesMontaje, Permisos,
    SistemaArchivos, Tiempo, TipoNodo, TipoSuma, Volumen,
};
use nv::Inicio;

use crate::informe::{Falla, Informe, dice, exigir};

type Disco = DiscoMemoria<Vec<u8>>;
type Vol = Volumen<Disco>;

// ---------------------------------------------------------------------------
// Lo que `construir.sh` pone en las imágenes
// ---------------------------------------------------------------------------

const LEEME: &[u8] = b"Nuvarok: volumen Btrfs de prueba.\n";
const DENTRO: &[u8] = b"dentro del subvolumen\n";
const LINEAS_GRANDE: usize = 70_000;
const LINEAS_COMPRIMIBLE: usize = 50_000;
const DISPERSO: u64 = 10 * 1024 * 1024;
const ARCHIVOS_DIR: usize = 300;

fn grande() -> Vec<u8> {
    let mut v = Vec::with_capacity(LINEAS_GRANDE * 22);
    for i in 0..LINEAS_GRANDE {
        v.extend_from_slice(format!("linea grande {:08}\n", i).as_bytes());
    }
    v
}

fn comprimible() -> Vec<u8> {
    let mut v = Vec::with_capacity(LINEAS_COMPRIMIBLE * 26);
    for i in 0..LINEAS_COMPRIMIBLE {
        v.extend_from_slice(format!("linea comprimible {:07}\n", i).as_bytes());
    }
    v
}

fn en_linea() -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..200 {
        v.extend_from_slice(format!("en linea {:04}\n", i).as_bytes());
    }
    v.truncate(2000);
    v
}

fn patron(largo: usize, semilla: usize) -> Vec<u8> {
    (0..largo).map(|i| ((i.wrapping_mul(31) ^ (i >> 9) ^ semilla.wrapping_mul(7)) & 0xff) as u8).collect()
}

// ---------------------------------------------------------------------------
// Ayudas
// ---------------------------------------------------------------------------

/// Corre una operación del volumen; si falla, la falla trae el error y, si
/// el volumen encontró daño, el daño completo.
fn ex<A: AparatoBloques, T>(v: &mut Volumen<A>, que: &str, f: impl FnOnce(&mut Volumen<A>) -> Result<T, ErrorArchivos>) -> Result<T, Falla> {
    match f(v) {
        Ok(x) => Ok(x),
        Err(e) => Err(Falla::texto(format!(
            "{}: {}{}",
            que,
            e,
            v.ultimo_dano().map(|d| format!(" — {}", d)).unwrap_or_default()
        ))),
    }
}

/// Exige que una operación falle con el error dado.
fn espera<T>(r: Result<T, ErrorArchivos>, esperado: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

fn hora() -> Tiempo {
    let ns = nv::tiempo::pared().max(0);
    Tiempo::nuevo(ns / 1_000_000_000, (ns % 1_000_000_000) as u32)
}

fn ruta<A: AparatoBloques>(v: &mut Volumen<A>, r: &str) -> Result<Nodo, Falla> {
    let mut n = v.raiz();
    for parte in r.split('/').filter(|p| !p.is_empty()) {
        n = ex(v, &format!("buscar «{}» en {}", parte, r), |v| v.buscar(n, parte.as_bytes()))?;
    }
    Ok(n)
}

fn leer_todo<A: AparatoBloques>(v: &mut Volumen<A>, n: Nodo) -> Result<Vec<u8>, Falla> {
    let a = ex(v, "atributos", |v| v.atributos(n))?;
    let mut buf = vec![0u8; a.tamano as usize];
    let mut hecho = 0usize;
    while hecho < buf.len() {
        let fin = (hecho + 256 * 1024).min(buf.len());
        let k = ex(v, "leer", |v| v.leer(n, hecho as u64, &mut buf[hecho..fin]))?;
        if k == 0 {
            return Err(Falla::texto(format!("leer devolvió 0 en {} de {}", hecho, buf.len())));
        }
        hecho += k;
    }
    Ok(buf)
}

fn leer_ruta<A: AparatoBloques>(v: &mut Volumen<A>, r: &str) -> Result<Vec<u8>, Falla> {
    let n = ruta(v, r)?;
    leer_todo(v, n)
}

/// Las entradas de un directorio sin `.` ni `..`, leídas de a `tanda` para
/// usar las posiciones.
fn listar<A: AparatoBloques>(v: &mut Volumen<A>, dir: Nodo, tanda: u32) -> Result<Vec<(String, Nodo, TipoNodo)>, Falla> {
    let mut v_ = Vec::new();
    let mut pos = 0u64;
    loop {
        let mut cuenta = 0u32;
        let mut nuevas = Vec::new();
        let l = ex(v, "leer el directorio", |v| {
            v.leer_directorio(dir, pos, &mut |e| {
                if cuenta == tanda {
                    return false;
                }
                cuenta += 1;
                nuevas.push((String::from_utf8_lossy(e.nombre).into_owned(), e.nodo, e.tipo));
                true
            })
        })?;
        v_.extend(nuevas.into_iter().filter(|(n, _, _)| n != "." && n != ".."));
        if l.termino {
            break;
        }
        if l.siguiente == pos && l.entregadas == 0 {
            return Err(Falla::texto(format!("leer el directorio no avanza desde la posición {}", pos)));
        }
        pos = l.siguiente;
    }
    Ok(v_)
}

fn escribir_todo<A: AparatoBloques>(v: &mut Volumen<A>, n: Nodo, pos: u64, datos: &[u8]) -> Result<(), Falla> {
    let k = ex(v, "escribir", |v| v.escribir(n, pos, datos))?;
    exigir(k == datos.len(), || format!("se escribieron {} de {} bytes", k, datos.len()))
}

fn revisar<A: AparatoBloques>(v: &mut Volumen<A>, detalle: &mut Vec<String>) -> Result<String, Falla> {
    let r = ex(v, "revisar el volumen", |v| v.comprobar())?;
    for e in r.errores.iter().take(20) {
        detalle.push(format!("revisión: {}", e));
    }
    exigir(r.bien(), || format!("la revisión encontró {} problemas", r.errores.len()))?;
    Ok(format!(
        "{} árboles, {} bloques de árbol, {} extensiones de datos con {} referencias, {} grupos{}",
        r.arboles,
        r.bloques_arbol,
        r.extensiones_datos,
        r.referencias_datos,
        r.grupos,
        if r.espacio_libre_revisado { ", árbol de espacio libre igual" } else { "" }
    ))
}

fn montar(bytes: Vec<u8>, opciones: OpcionesMontaje) -> Result<Vol, Falla> {
    let disco = DiscoMemoria::nuevo(bytes, 4096).ok_or_else(|| Falla::texto("la imagen no mide un múltiplo de 4096 bytes"))?;
    match btrfs::montar_explicado(disco, opciones) {
        Ok(mut v) => {
            v.poner_hora(hora());
            Ok(v)
        }
        Err(f) => Err(Falla::texto(format!("montar: {} — {}", f.error, f.motivo))),
    }
}

fn desmontar(v: Vol) -> Vec<u8> {
    v.en_aparato().en_datos()
}

/// Las imágenes de `BTRFS.IMG`: nombre y bytes.
fn imagenes(inicio: &Inicio) -> Result<Vec<(String, Vec<u8>)>, Falla> {
    let m = inicio
        .programa("btrfs.img")
        .ok_or_else(|| Falla::con_error("btrfs.img no vino en el paquete de arranque", nv::Error::NoEncontrado))?;
    let tamano = m.tamano().map_err(|e| Falla::con_error("MemoriaTamano", e))? as usize;
    let mut d = vec![0u8; tamano];
    m.leer(0, &mut d).map_err(|e| Falla::con_error("MemoriaLeer", e))?;
    let mut p = 0usize;
    let mut toma = |n: usize| -> Result<core::ops::Range<usize>, Falla> {
        if p + n > d.len() {
            return Err(Falla::texto(format!("btrfs.img se corta en {} (pide {} bytes más)", p, n)));
        }
        p += n;
        Ok(p - n..p)
    };
    let r = toma(8)?;
    exigir(&d[r] == b"NVBTRFS1", || String::from("btrfs.img no empieza con «NVBTRFS1»"))?;
    let r = toma(4)?;
    let cantidad = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4]));
    let mut v = Vec::new();
    for _ in 0..cantidad {
        let r = toma(2)?;
        let ln = u16::from_le_bytes(d[r].try_into().unwrap_or([0; 2])) as usize;
        let r = toma(ln)?;
        let nombre = String::from_utf8_lossy(&d[r]).into_owned();
        let r = toma(8)?;
        let tam = u64::from_le_bytes(d[r].try_into().unwrap_or([0; 8])) as usize;
        let r = toma(4)?;
        let tramos = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4]));
        let mut img = vec![0u8; tam];
        for _ in 0..tramos {
            let r = toma(8)?;
            let pos = u64::from_le_bytes(d[r].try_into().unwrap_or([0; 8])) as usize;
            let r = toma(4)?;
            let largo = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4])) as usize;
            let r = toma(largo)?;
            exigir(pos + largo <= tam, || format!("{}: tramo en {} de {} bytes fuera de la imagen", nombre, pos, largo))?;
            img[pos..pos + largo].copy_from_slice(&d[r]);
        }
        v.push((nombre, img));
    }
    Ok(v)
}

fn imagen(imgs: &[(String, Vec<u8>)], nombre: &str) -> Result<Vec<u8>, Falla> {
    imgs.iter()
        .find(|(n, _)| n == nombre)
        .map(|(_, b)| b.clone())
        .ok_or_else(|| Falla::texto(format!("btrfs.img no trae {}", nombre)))
}

/// Un aparato que deja de escribir (sin avisar) después de cierta cantidad
/// de escrituras: como un corte de luz en medio de una confirmación.
struct Cortado {
    disco: Disco,
    escrituras: u64,
    limite: Option<u64>,
}

impl AparatoBloques for Cortado {
    fn tamano_bloque(&self) -> usize {
        self.disco.tamano_bloque()
    }
    fn cantidad_bloques(&self) -> u64 {
        self.disco.cantidad_bloques()
    }
    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        self.disco.leer(bloque, destino)
    }
    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.escrituras += 1;
        match self.limite {
            Some(l) if self.escrituras > l => Ok(()),
            _ => self.disco.escribir(bloque, origen),
        }
    }
    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.disco.vaciar()
    }
}

// ---------------------------------------------------------------------------
// Pruebas
// ---------------------------------------------------------------------------

pub fn ejecutar(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("sistema de archivos Btrfs (discos en memoria)");
    let mut imgs: Vec<(String, Vec<u8>)> = Vec::new();
    informe.probar_con("btrfs: imágenes del paquete de arranque", |detalle| {
        imgs = imagenes(inicio)?;
        for (n, b) in &imgs {
            detalle.push(format!("{}: {} bytes", n, b.len()));
        }
        exigir(imgs.len() == 4, || format!("btrfs.img trae {} imágenes y deben ser 4", imgs.len()))?;
        Ok(dice("arma las imágenes de BTRFS.IMG en memoria", format!("{} imágenes", imgs.len())))
    });

    informe.probar("btrfs: reconocer", || {
        let mut si = 0;
        for (n, b) in &imgs {
            let mut d = DiscoMemoria::nuevo(b.clone(), 4096).ok_or_else(|| Falla::texto("tamaño de imagen"))?;
            exigir(btrfs::reconocer(&mut d), || format!("no reconoce {}", n))?;
            si += 1;
        }
        let mut ceros = DiscoMemoria::nuevo(vec![0u8; 1024 * 1024], 512).ok_or_else(|| Falla::texto("disco de ceros"))?;
        exigir(!btrfs::reconocer(&mut ceros), || String::from("reconoce un disco de ceros"))?;
        if let Some(m) = inicio.programa("fat16.img") {
            let t = m.tamano().map_err(|e| Falla::con_error("MemoriaTamano", e))? as usize;
            let mut b = vec![0u8; t - t % 512];
            m.leer(0, &mut b).map_err(|e| Falla::con_error("MemoriaLeer", e))?;
            let mut d = DiscoMemoria::nuevo(b, 512).ok_or_else(|| Falla::texto("fat16"))?;
            exigir(!btrfs::reconocer(&mut d), || String::from("reconoce una imagen FAT16"))?;
        }
        Ok(dice("las cuatro imágenes sí; un disco de ceros y una FAT16 no", format!("{} reconocidas", si)))
    });

    principal(informe, &imgs);
    for (nombre, suma, algoritmo) in [
        ("zstd.img", TipoSuma::Xxhash64, "zstd"),
        ("zlib.img", TipoSuma::Sha256, "zlib"),
        ("lzo.img", TipoSuma::Blake2b, "lzo"),
    ] {
        comprimida(informe, &imgs, nombre, suma, algoritmo);
    }
    solo_lectura_y_dano(informe, &imgs);
    corte_de_luz(informe, &imgs);
}

/// El volumen principal: lectura de lo conocido y después de todo un poco
/// de escritura, con desmontar y volver a montar.
fn principal(informe: &mut Informe, imgs: &[(String, Vec<u8>)]) {
    let mut vol: Option<Vol> = None;

    informe.probar_con("btrfs principal: montar", |detalle| {
        let mut v = montar(imagen(imgs, "principal.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(!v.solo_lectura(), || format!("quedó de solo lectura: {}", v.motivo_solo_lectura().unwrap_or("")))?;
        let info = ex(&mut v, "info del volumen", |v| v.info_volumen())?;
        let etiqueta = info.etiqueta.and_then(|e| e.como_texto().map(String::from)).unwrap_or_default();
        exigir(etiqueta == "NUVAROK-BTRFS", || format!("etiqueta «{}»", etiqueta))?;
        exigir(v.tipo_suma() == TipoSuma::Crc32c, || format!("suma {}", v.tipo_suma().nombre()))?;
        let (incompat, compat_ro) = v.caracteristicas();
        detalle.push(format!(
            "generación {}, nodos de {} bytes, sectores de {}, incompat {:#x}, compat_ro {:#x}, capacidades {:?}",
            v.generacion(),
            v.tamano_nodo(),
            v.tamano_sector(),
            incompat,
            compat_ro,
            v.capacidades()
        ));
        let mut dup = false;
        for g in v.grupos() {
            detalle.push(format!("grupo {:#x}: {} {} de {} bytes, {} usados", g.inicio, g.tipo, g.perfil, g.largo, g.usado));
            if g.perfil == "DUP" && g.tipo == "metadatos" {
                dup = true;
            }
        }
        exigir(dup, || String::from("no hay grupo de metadatos DUP"))?;
        let medido = format!(
            "{} de {} bloques libres, etiqueta {}",
            info.bloques_libres, info.bloques_totales, etiqueta
        );
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        vol = Some(v);
        Ok(dice("monta de lectura y escritura y revisa el volumen recién hecho", medido))
    });

    informe.probar_con("btrfs principal: leer los archivos conocidos", |detalle| {
        let v = vol.as_mut().ok_or_else(|| Falla::texto("no quedó montado"))?;
        let leeme = leer_ruta(v, "leeme.txt")?;
        exigir(leeme == LEEME, || format!("leeme.txt dice {:?}", String::from_utf8_lossy(&leeme)))?;
        let n1 = ruta(v, "leeme.txt")?;
        let n2 = ruta(v, "duro.txt")?;
        exigir(n1 == n2, || String::from("duro.txt no es el mismo nodo que leeme.txt"))?;
        let a = ex(v, "atributos de leeme.txt", |v| v.atributos(n1))?;
        exigir(a.enlaces == 2, || format!("leeme.txt tiene {} enlaces", a.enlaces))?;
        let e = ruta(v, "enlace")?;
        let mut destino = [0u8; 64];
        let k = ex(v, "leer el enlace simbólico", |v| v.leer_simbolico(e, &mut destino))?;
        exigir(&destino[..k] == b"leeme.txt", || format!("el enlace apunta a {:?}", String::from_utf8_lossy(&destino[..k.min(64)])))?;
        let g = leer_ruta(v, "grande.bin")?;
        let esperado = grande();
        exigir(g == esperado, || format!("grande.bin: {} bytes leídos distintos de los {} esperados", g.len(), esperado.len()))?;
        let mut trozo = [0u8; 100];
        let gn = ruta(v, "grande.bin")?;
        let k = ex(v, "leer grande.bin desde 1048570", |v| v.leer(gn, 1_048_570, &mut trozo))?;
        exigir(k == 100 && trozo[..] == esperado[1_048_570..1_048_670], || String::from("lectura que cruza dos extensiones distinta"))?;
        let d = ruta(v, "disperso.bin")?;
        let ad = ex(v, "atributos de disperso.bin", |v| v.atributos(d))?;
        exigir(ad.tamano == DISPERSO, || format!("disperso.bin mide {}", ad.tamano))?;
        exigir(ad.bloques * 512 < 64 * 1024, || format!("disperso.bin ocupa {} bloques de 512", ad.bloques))?;
        let mut b = vec![0u8; 17];
        ex(v, "leer la marca", |v| v.leer(d, 5_000_000, &mut b))?;
        exigir(b == b"marca en 5000000\n", || format!("en 5000000 dice {:?}", String::from_utf8_lossy(&b)))?;
        let mut hueco = vec![1u8; 8192];
        ex(v, "leer un hueco", |v| v.leer(d, 100_000, &mut hueco))?;
        exigir(hueco.iter().all(|&x| x == 0), || String::from("el hueco no lee ceros"))?;
        let mut fin = vec![0u8; 20];
        let k = ex(v, "leer el final", |v| v.leer(d, DISPERSO - 12, &mut fin))?;
        exigir(k == 12 && &fin[..12] == b"marca final\n", || format!("el final dice {:?}", String::from_utf8_lossy(&fin[..k])))?;
        let vacio = ruta(v, "vacio.dat")?;
        let av = ex(v, "atributos de vacio.dat", |v| v.atributos(vacio))?;
        exigir(av.tamano == 0, || format!("vacio.dat mide {}", av.tamano))?;
        let chico = leer_ruta(v, "chico.txt")?;
        exigir(chico == b"chico\n", || String::from("chico.txt"))?;
        let x = ex(v, "leer el atributo extendido", |v| v.leer_atributo_extendido(n1, b"user.nuvarok"))?;
        exigir(x.as_deref() == Some(&b"valor"[..]), || format!("user.nuvarok = {:?}", x))?;
        let nombres = ex(v, "listar atributos extendidos", |v| v.atributos_extendidos(n1))?;
        detalle.push(format!("atributos extendidos de leeme.txt: {:?}", nombres.iter().map(|n| String::from_utf8_lossy(n).into_owned()).collect::<Vec<_>>()));
        let dir = ruta(v, "dir")?;
        espera(v.leer(dir, 0, &mut trozo), ErrorArchivos::EsDirectorio, "leer un directorio")?;
        espera(v.buscar(v.raiz(), b"no-existe"), ErrorArchivos::NoExiste, "buscar lo que no existe")?;
        Ok(dice(
            "leeme.txt y su enlace duro, el simbólico, grande.bin entero, disperso.bin con sus huecos, vacio.dat, chico.txt en línea y el atributo extendido",
            format!("{} bytes de grande.bin iguales", g.len()),
        ))
    });

    informe.probar_con("btrfs principal: directorios y subvolumen", |detalle| {
        let v = vol.as_mut().ok_or_else(|| Falla::texto("no quedó montado"))?;
        let raiz = v.raiz();
        let entradas = listar(v, raiz, 3)?;
        detalle.push(format!("raíz: {:?}", entradas.iter().map(|(n, _, _)| n.as_str()).collect::<Vec<_>>()));
        for n in ["leeme.txt", "duro.txt", "enlace", "grande.bin", "disperso.bin", "dir", "sub", "vacio.dat", "chico.txt"] {
            exigir(entradas.iter().any(|(x, _, _)| x == n), || format!("falta {} en la raíz", n))?;
        }
        let dir = ruta(v, "dir")?;
        let lista = listar(v, dir, 7)?;
        exigir(lista.len() == ARCHIVOS_DIR, || format!("dir/ tiene {} entradas", lista.len()))?;
        for i in [0usize, 1, 150, 299] {
            let nombre = format!("a{:03}.txt", i);
            exigir(lista.iter().any(|(x, _, t)| *x == nombre && *t == TipoNodo::Archivo), || format!("falta {}", nombre))?;
            let c = leer_ruta(v, &format!("dir/{}", nombre))?;
            exigir(c == format!("archivo {}\n", i).as_bytes(), || format!("{} dice {:?}", nombre, String::from_utf8_lossy(&c)))?;
        }
        let ar = ex(v, "atributos de la raíz", |v| v.atributos(raiz))?;
        exigir(ar.enlaces == 4, || format!("la raíz tiene {} enlaces (2 + dir + sub)", ar.enlaces))?;
        let padre = ex(v, "buscar .. de dir", |v| v.buscar(dir, b".."))?;
        exigir(padre == raiz, || String::from(".. de dir no es la raíz"))?;
        let sub = ruta(v, "sub")?;
        let (s, ino) = ex(v, "ubicación de sub", |v| v.ubicacion(sub))?;
        exigir(s == 256 && ino == 256, || format!("sub está en el subvolumen {} nodo {}", s, ino))?;
        let dentro = leer_ruta(v, "sub/dentro.txt")?;
        exigir(dentro == DENTRO, || String::from("sub/dentro.txt"))?;
        let arriba = ex(v, "buscar .. de sub", |v| v.buscar(sub, b".."))?;
        exigir(arriba == raiz, || String::from(".. de la raíz del subvolumen no es la raíz"))?;
        let subs = ex(v, "listar subvolúmenes", |v| v.subvolumenes())?;
        for s in &subs {
            detalle.push(format!(
                "subvolumen {} «{}» en {}:{} generación {}{}",
                s.id,
                String::from_utf8_lossy(&s.nombre),
                s.padre,
                s.directorio,
                s.generacion,
                if s.solo_lectura { " (solo lectura)" } else { "" }
            ));
        }
        exigir(subs.iter().any(|s| s.id == 256 && s.nombre == b"sub" && s.padre == 5), || String::from("falta el subvolumen sub"))?;
        Ok(dice("lista la raíz de a 3 y dir/ de a 7, sigue .. y entra al subvolumen", format!("{} y {} entradas", entradas.len(), lista.len())))
    });

    informe.probar_con("btrfs principal: crear, escribir, crecer y truncar", |detalle| {
        let v = vol.as_mut().ok_or_else(|| Falla::texto("no quedó montado"))?;
        v.poner_hora(hora());
        let raiz = v.raiz();
        let carpeta = ex(v, "crear carpeta", |v| v.crear(raiz, b"carpeta", &NodoNuevo::directorio(Permisos(0o755), 1000, 1000)))?;
        let ar = ex(v, "atributos de la raíz", |v| v.atributos(raiz))?;
        exigir(ar.enlaces == 5, || format!("la raíz quedó con {} enlaces", ar.enlaces))?;
        let ac = ex(v, "atributos de la carpeta", |v| v.atributos(carpeta))?;
        exigir(ac.enlaces == 2 && ac.tipo == TipoNodo::Directorio, || format!("la carpeta nueva tiene {} enlaces", ac.enlaces))?;
        espera(v.crear(raiz, b"carpeta", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::YaExiste, "crear lo que ya existe")?;
        // Un archivo de 3 MiB en una sola escritura (varias extensiones).
        let datos = patron(3 * 1024 * 1024 + 123, 1);
        let f = ex(v, "crear datos.bin", |v| v.crear(carpeta, b"datos.bin", &NodoNuevo::archivo(Permisos(0o644), 1000, 1000)))?;
        escribir_todo(v, f, 0, &datos)?;
        let leido = leer_todo(v, f)?;
        exigir(leido == datos, || String::from("datos.bin no se lee igual"))?;
        // Sobrescribir en medio, sin alinear.
        let parche = patron(10_000, 9);
        escribir_todo(v, f, 1_000_003, &parche)?;
        let mut esperado = datos.clone();
        esperado[1_000_003..1_010_003].copy_from_slice(&parche);
        exigir(leer_todo(v, f)? == esperado, || String::from("la sobrescritura en medio no quedó bien"))?;
        // Un archivo pequeño queda en línea y crece a extensiones.
        let p = ex(v, "crear chico.dat", |v| v.crear(carpeta, b"chico.dat", &NodoNuevo::archivo(Permisos(0o600), 1000, 1000)))?;
        escribir_todo(v, p, 0, b"hola")?;
        escribir_todo(v, p, 4, b", mundo")?;
        exigir(leer_todo(v, p)? == b"hola, mundo", || String::from("chico.dat en línea"))?;
        escribir_todo(v, p, 100_000, b"lejos")?;
        let c = leer_todo(v, p)?;
        exigir(c.len() == 100_005 && &c[..11] == b"hola, mundo" && c[11..100_000].iter().all(|&x| x == 0) && &c[100_000..] == b"lejos", || String::from("chico.dat al crecer"))?;
        // Disperso: un byte muy lejos.
        let dd = ex(v, "crear lejos.bin", |v| v.crear(carpeta, b"lejos.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(v, dd, 50_000_000, b"x")?;
        let a = ex(v, "atributos de lejos.bin", |v| v.atributos(dd))?;
        exigir(a.tamano == 50_000_001 && a.bloques <= 8, || format!("lejos.bin mide {} y ocupa {} bloques", a.tamano, a.bloques))?;
        // Truncar: achicar y volver a crecer lee ceros.
        ex(v, "truncar datos.bin", |v| v.truncar(f, 5000))?;
        ex(v, "crecer datos.bin", |v| v.truncar(f, 9000))?;
        let t = leer_todo(v, f)?;
        exigir(t.len() == 9000 && t[..5000] == esperado[..5000] && t[5000..].iter().all(|&x| x == 0), || String::from("truncar y crecer"))?;
        // Cambiar atributos.
        let c = Cambios { permisos: Some(Permisos(0o640)), dueno: Some(42), grupo: Some(43), ..Cambios::NINGUNO };
        let a = ex(v, "cambiar atributos", |v| v.cambiar_atributos(f, &c))?;
        exigir(a.permisos == Permisos(0o640) && a.dueno == 42 && a.grupo == 43, || format!("atributos {:?}", a))?;
        espera(v.truncar(carpeta, 0), ErrorArchivos::EsDirectorio, "truncar un directorio")?;
        // Un enlace simbólico nuevo.
        let s = ex(v, "crear enlace simbólico", |v| v.crear_simbolico(carpeta, b"a-datos", b"datos.bin", 0, 0))?;
        let mut dst = [0u8; 32];
        let k = ex(v, "leer el enlace nuevo", |v| v.leer_simbolico(s, &mut dst))?;
        exigir(&dst[..k] == b"datos.bin", || String::from("enlace simbólico nuevo"))?;
        // Atributos extendidos.
        ex(v, "poner atributo", |v| v.poner_atributo_extendido(f, b"user.prueba", b"uno"))?;
        ex(v, "reemplazar atributo", |v| v.poner_atributo_extendido(f, b"user.prueba", b"dos"))?;
        ex(v, "otro atributo", |v| v.poner_atributo_extendido(f, b"user.otro", b"tres"))?;
        exigir(ex(v, "quitar atributo", |v| v.quitar_atributo_extendido(f, b"user.otro"))?, || String::from("no quitó user.otro"))?;
        let x = ex(v, "leer atributo", |v| v.leer_atributo_extendido(f, b"user.prueba"))?;
        exigir(x.as_deref() == Some(&b"dos"[..]), || format!("user.prueba = {:?}", x))?;
        let r = revisar(v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "carpeta, 3 MiB en extensiones, sobrescritura sin alinear, en línea que crece, disperso a 50 MB, truncar, atributos, simbólico y xattr",
            format!("generación {} tras {} confirmaciones", v.generacion(), v.confirmaciones()),
        ))
    });

    informe.probar_con("btrfs principal: renombrar, enlazar y borrar", |detalle| {
        let v = vol.as_mut().ok_or_else(|| Falla::texto("no quedó montado"))?;
        let raiz = v.raiz();
        let carpeta = ruta(v, "carpeta")?;
        let f = ruta(v, "carpeta/datos.bin")?;
        // Enlace duro y renombrar dentro y entre directorios.
        ex(v, "enlazar", |v| v.enlazar(raiz, b"datos-enlace.bin", f))?;
        exigir(ex(v, "atributos", |v| v.atributos(f))?.enlaces == 2, || String::from("el enlace duro no sumó"))?;
        ex(v, "renombrar en el mismo directorio", |v| v.renombrar(carpeta, b"chico.dat", carpeta, b"chico2.dat"))?;
        ex(v, "renombrar a otro directorio", |v| v.renombrar(carpeta, b"chico2.dat", raiz, b"movido.dat"))?;
        exigir(leer_ruta(v, "movido.dat")?.starts_with(b"hola, mundo"), || String::from("movido.dat"))?;
        espera(v.buscar(carpeta, b"chico.dat"), ErrorArchivos::NoExiste, "el nombre viejo")?;
        // Renombrar sobre un archivo existente: el reemplazado queda huérfano.
        let viejo = ex(v, "crear reemplazado", |v| v.crear(raiz, b"reemplazado", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(v, viejo, 0, &patron(20_000, 3))?;
        let d = ex(v, "renombrar encima", |v| v.renombrar(raiz, b"movido.dat", raiz, b"reemplazado"))?;
        let d = d.ok_or_else(|| Falla::texto("renombrar encima no devolvió el desenlace"))?;
        exigir(d.nodo == viejo && d.quedo_huerfano(), || format!("desenlace {:?}", d))?;
        ex(v, "liberar el reemplazado", |v| v.liberar(viejo))?;
        espera(v.atributos(viejo), ErrorArchivos::NodoInvalido, "atributos del liberado")?;
        // Un directorio no entra en sí mismo.
        let hijo = ex(v, "crear subcarpeta", |v| v.crear(carpeta, b"hijo", &NodoNuevo::directorio(Permisos(0o755), 0, 0)))?;
        espera(v.renombrar(raiz, b"carpeta", hijo, b"adentro"), ErrorArchivos::ArgumentoInvalido, "mover un directorio dentro de sí")?;
        ex(v, "mover la subcarpeta a la raíz", |v| v.renombrar(carpeta, b"hijo", raiz, b"hijo"))?;
        exigir(ex(v, "buscar ..", |v| v.buscar(hijo, b".."))? == raiz, || String::from(".. del directorio movido"))?;
        // Borrar.
        espera(v.desenlazar(raiz, b"hijo"), ErrorArchivos::EsDirectorio, "desenlazar un directorio")?;
        espera(v.quitar_directorio(raiz, b"carpeta"), ErrorArchivos::DirectorioNoVacio, "quitar un directorio con archivos")?;
        let q = ex(v, "quitar directorio", |v| v.quitar_directorio(raiz, b"hijo"))?;
        exigir(q.quedo_huerfano(), || String::from("el directorio quitado no quedó huérfano"))?;
        ex(v, "liberar el directorio", |v| v.liberar(hijo))?;
        let d1 = ex(v, "desenlazar el enlace", |v| v.desenlazar(raiz, b"datos-enlace.bin"))?;
        exigir(d1.enlaces_restantes == 1, || format!("quedan {} enlaces", d1.enlaces_restantes))?;
        espera(v.liberar(f), ErrorArchivos::ArgumentoInvalido, "liberar un nodo con enlaces")?;
        // Un directorio grande: 600 archivos, se listan y se borran.
        let grande = ex(v, "crear directorio grande", |v| v.crear(raiz, b"muchos", &NodoNuevo::directorio(Permisos(0o755), 0, 0)))?;
        for i in 0..600 {
            let n = ex(v, "crear en muchos", |v| v.crear(grande, format!("archivo-con-nombre-largo-{:04}.txt", i).as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
            escribir_todo(v, n, 0, format!("contenido {}\n", i).as_bytes())?;
        }
        let lista = listar(v, grande, 50)?;
        exigir(lista.len() == 600, || format!("muchos/ tiene {}", lista.len()))?;
        let r = revisar(v, detalle)?;
        detalle.push(format!("con 600 archivos: {}", r));
        for i in 0..600 {
            if i % 3 == 0 {
                continue;
            }
            let d = ex(v, "desenlazar en muchos", |v| v.desenlazar(grande, format!("archivo-con-nombre-largo-{:04}.txt", i).as_bytes()))?;
            ex(v, "liberar en muchos", |v| v.liberar(d.nodo))?;
        }
        let lista = listar(v, grande, 1000)?;
        exigir(lista.len() == 200, || format!("quedaron {} en muchos/", lista.len()))?;
        let c = leer_ruta(v, "muchos/archivo-con-nombre-largo-0300.txt")?;
        exigir(c == b"contenido 300\n", || String::from("un archivo que quedó"))?;
        let r = revisar(v, detalle)?;
        detalle.push(r);
        Ok(dice("enlace duro, renombrar (también encima), mover directorios, borrar y 600 archivos", format!("{} quedan en muchos/", lista.len())))
    });

    informe.probar_con("btrfs principal: subvolúmenes e instantáneas", |detalle| {
        let v = vol.as_mut().ok_or_else(|| Falla::texto("no quedó montado"))?;
        let raiz = v.raiz();
        let sub = ruta(v, "sub")?;
        ex(v, "instantánea de sub", |v| v.crear_instantanea(sub, raiz, b"foto", false))?;
        ex(v, "instantánea de solo lectura", |v| v.crear_instantanea(sub, raiz, b"foto-ro", true))?;
        // Cambiar el original no cambia las copias, y al revés.
        let d = ruta(v, "sub/dentro.txt")?;
        escribir_todo(v, d, 0, b"CAMBIADO")?;
        exigir(leer_ruta(v, "foto/dentro.txt")? == DENTRO, || String::from("la instantánea cambió con el original"))?;
        let df = ruta(v, "foto/dentro.txt")?;
        escribir_todo(v, df, 0, b"en la foto")?;
        exigir(leer_ruta(v, "sub/dentro.txt")?.starts_with(b"CAMBIADO"), || String::from("el original cambió con la instantánea"))?;
        let dro = ruta(v, "foto-ro/dentro.txt")?;
        espera(v.escribir(dro, 0, b"no"), ErrorArchivos::SoloLectura, "escribir en una instantánea de solo lectura")?;
        exigir(leer_ruta(v, "foto-ro/dentro.txt")? == DENTRO, || String::from("la instantánea de solo lectura"))?;
        // Instantánea del árbol principal: comparte todo.
        let todo = ex(v, "instantánea de la raíz", |v| v.crear_instantanea(raiz, raiz, b"todo", true))?;
        let (st, _) = ex(v, "ubicación", |v| v.ubicacion(todo))?;
        exigir(leer_ruta(v, "todo/grande.bin")? == grande(), || String::from("grande.bin en la instantánea"))?;
        // El subvolumen anidado aparece como directorio vacío en la copia.
        let hueco = ruta(v, "todo/sub")?;
        let l = listar(v, hueco, 10)?;
        exigir(l.is_empty(), || format!("el subvolumen anidado en la copia tiene {} entradas", l.len()))?;
        // Subvolumen nuevo, vacío, y quitarlo como directorio.
        let nuevo = ex(v, "crear subvolumen", |v| v.crear_subvolumen(raiz, b"nuevo", Permisos(0o755), 0, 0))?;
        let n = ex(v, "crear dentro del subvolumen nuevo", |v| v.crear(nuevo, b"x.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(v, n, 0, b"x")?;
        espera(v.quitar_directorio(raiz, b"nuevo"), ErrorArchivos::DirectorioNoVacio, "quitar un subvolumen con archivos")?;
        let dx = ex(v, "desenlazar x.txt", |v| v.desenlazar(nuevo, b"x.txt"))?;
        ex(v, "liberar x.txt", |v| v.liberar(dx.nodo))?;
        let q = ex(v, "quitar el subvolumen vacío", |v| v.quitar_directorio(raiz, b"nuevo"))?;
        ex(v, "liberar el subvolumen", |v| v.liberar(q.nodo))?;
        // Borrar una instantánea con todo adentro.
        ex(v, "borrar la instantánea foto", |v| v.borrar_subvolumen(raiz, b"foto"))?;
        espera(v.buscar(raiz, b"foto"), ErrorArchivos::NoExiste, "la instantánea borrada")?;
        exigir(leer_ruta(v, "sub/dentro.txt")?.starts_with(b"CAMBIADO"), || String::from("el original tras borrar la copia"))?;
        let subs = ex(v, "listar subvolúmenes", |v| v.subvolumenes())?;
        for s in &subs {
            detalle.push(format!(
                "subvolumen {} «{}»{}{}",
                s.id,
                String::from_utf8_lossy(&s.nombre),
                if s.solo_lectura { " solo lectura" } else { "" },
                if s.uuid_padre != [0; 16] { " (instantánea)" } else { "" }
            ));
        }
        let r = revisar(v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "instantáneas de sub (escribible y de solo lectura) y de la raíz, subvolumen nuevo, quitar y borrar",
            format!("{} subvolúmenes; la copia de la raíz es el {}", subs.len(), st),
        ))
    });

    informe.probar_con("btrfs principal: desmontar, volver a montar y huérfanos", |detalle| {
        let mut v = vol.take().ok_or_else(|| Falla::texto("no quedó montado"))?;
        let raiz = v.raiz();
        // Un huérfano que nadie libera: lo recoge el próximo montaje.
        let h = ex(&mut v, "crear huérfano", |v| v.crear(raiz, b"huerfano", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, h, 0, &patron(70_000, 5))?;
        let d = ex(&mut v, "desenlazar el huérfano", |v| v.desenlazar(raiz, b"huerfano"))?;
        exigir(d.quedo_huerfano(), || String::from("no quedó huérfano"))?;
        exigir(leer_todo(&mut v, h)?.len() == 70_000, || String::from("el huérfano se sigue leyendo mientras está abierto"))?;
        let gen_antes = v.generacion();
        let bytes = desmontar(v);
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(v.generacion() > gen_antes, || format!("la generación quedó en {} (antes {})", v.generacion(), gen_antes))?;
        espera(v.atributos(h), ErrorArchivos::NodoInvalido, "el huérfano tras montar de nuevo")?;
        let datos = patron(3 * 1024 * 1024 + 123, 1);
        let t = leer_ruta(&mut v, "carpeta/datos.bin")?;
        exigir(t.len() == 9000 && t[..5000] == datos[..5000], || String::from("carpeta/datos.bin tras montar"))?;
        let c = leer_ruta(&mut v, "reemplazado")?;
        exigir(c.starts_with(b"hola, mundo") && c.len() == 100_005, || String::from("reemplazado tras montar"))?;
        exigir(leer_ruta(&mut v, "sub/dentro.txt")?.starts_with(b"CAMBIADO"), || String::from("sub/dentro.txt tras montar"))?;
        exigir(leer_ruta(&mut v, "foto-ro/dentro.txt")? == DENTRO, || String::from("foto-ro tras montar"))?;
        let f = ruta(&mut v, "carpeta/datos.bin")?;
        let x = ex(&mut v, "atributo tras montar", |v| v.leer_atributo_extendido(f, b"user.prueba"))?;
        exigir(x.as_deref() == Some(&b"dos"[..]), || String::from("user.prueba tras montar"))?;
        let m = ruta(&mut v, "muchos")?;
        exigir(listar(&mut v, m, 64)?.len() == 200, || String::from("muchos/ tras montar"))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let g = v.generacion();
        vol = Some(v);
        Ok(dice("todo lo escrito sigue ahí y el huérfano se liberó al montar", format!("generación {}", g)))
    });

    informe.probar_con("btrfs principal: copia dañada de un bloque DUP y superbloque dañado", |detalle| {
        let mut v = vol.take().ok_or_else(|| Falla::texto("no quedó montado"))?;
        let (raiz_fs, _) = v.raiz_arbol(5).ok_or_else(|| Falla::texto("no hay árbol 5"))?;
        let copias = v.posiciones_fisicas(raiz_fs);
        exigir(copias.len() == 2, || format!("la raíz del árbol de archivos tiene {} copias", copias.len()))?;
        let mut bytes = desmontar(v);
        // Se daña la primera copia: se lee de la segunda y se avisa.
        bytes[copias[0] as usize + 200] ^= 0xFF;
        let mut v = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let raiz = v.raiz();
        let l = listar(&mut v, raiz, 100)?;
        exigir(!l.is_empty(), || String::from("la raíz quedó vacía"))?;
        exigir(!v.avisos().is_empty(), || String::from("no avisó de la copia dañada"))?;
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        let mut bytes = desmontar(v);
        // Superbloque principal dañado: se usa la copia de 64 MiB y se monta
        // de solo lectura diciendo por qué.
        bytes[0x10000 + 0x100] ^= 0xFF;
        let v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        let motivo = String::from(v.motivo_solo_lectura().unwrap_or(""));
        detalle.push(format!("motivo: {}", motivo));
        exigir(v.solo_lectura() && motivo.contains("copia del superbloque"), || format!("con el superbloque dañado: solo lectura {} — {}", v.solo_lectura(), motivo))?;
        Ok(dice("lee de la copia buena y avisa; con el superbloque principal dañado monta de solo lectura desde la copia", format!("{} entradas en la raíz", l.len())))
    });
}

/// Un volumen mixto comprimido: leer lo comprimido, escribir y volver a
/// montar.
fn comprimida(informe: &mut Informe, imgs: &[(String, Vec<u8>)], nombre: &str, suma: TipoSuma, algoritmo: &str) {
    informe.probar_con(&format!("btrfs {}: leer comprimido con {} y sumas {}", nombre, algoritmo, suma.nombre()), |detalle| {
        let mut v = montar(imagen(imgs, nombre)?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(v.tipo_suma() == suma, || format!("suma {}", v.tipo_suma().nombre()))?;
        for g in v.grupos() {
            detalle.push(format!("grupo {:#x}: {} {} de {} bytes", g.inicio, g.tipo, g.perfil, g.largo));
        }
        let c = leer_ruta(&mut v, "comprimible.txt")?;
        let esperado = comprimible();
        exigir(c == esperado, || format!("comprimible.txt: {} bytes distintos de los {} esperados", c.len(), esperado.len()))?;
        let n = ruta(&mut v, "comprimible.txt")?;
        let mut trozo = vec![0u8; 5000];
        ex(&mut v, "leer en medio", |v| v.leer(n, 500_001, &mut trozo))?;
        exigir(trozo[..] == esperado[500_001..505_001], || String::from("lectura en medio de una extensión comprimida"))?;
        exigir(leer_ruta(&mut v, "inline.txt")? == en_linea(), || String::from("inline.txt"))?;
        exigir(leer_ruta(&mut v, "chico.txt")? == b"chico\n", || String::from("chico.txt"))?;
        // Escribir (sin comprimir) y volver a montar.
        v.poner_hora(hora());
        let raiz = v.raiz();
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"nuevo.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        let datos = patron(600_000, 7);
        escribir_todo(&mut v, f, 0, &datos)?;
        escribir_todo(&mut v, n, 1_000_000, b"PARCHE")?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar(desmontar(v), OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(leer_ruta(&mut v, "nuevo.bin")? == datos, || String::from("nuevo.bin tras montar"))?;
        let mut esp2 = esperado.clone();
        esp2[1_000_000..1_000_006].copy_from_slice(b"PARCHE");
        exigir(leer_ruta(&mut v, "comprimible.txt")? == esp2, || String::from("el parche en medio de lo comprimido"))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            format!("lee {} entero y en medio, en línea comprimido, escribe y vuelve a montar", algoritmo),
            format!("{} bytes de comprimible.txt iguales", c.len()),
        ))
    });
}

/// Solo lectura pedida, volumen de varios aparatos y bloque dañado sin copia.
fn solo_lectura_y_dano(informe: &mut Informe, imgs: &[(String, Vec<u8>)]) {
    informe.probar("btrfs: montaje de solo lectura no escribe nada", || {
        let original = imagen(imgs, "zlib.img")?;
        let mut v = montar(original.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        let raiz = v.raiz();
        exigir(v.solo_lectura(), || String::from("no quedó de solo lectura"))?;
        espera(v.crear(raiz, b"x", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::SoloLectura, "crear")?;
        let n = ruta(&mut v, "chico.txt")?;
        espera(v.escribir(n, 0, b"x"), ErrorArchivos::SoloLectura, "escribir")?;
        espera(v.desenlazar(raiz, b"chico.txt"), ErrorArchivos::SoloLectura, "desenlazar")?;
        leer_ruta(&mut v, "comprimible.txt")?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let despues = desmontar(v);
        exigir(despues == original, || String::from("el montaje de solo lectura cambió bytes del aparato"))?;
        Ok(dice("crear, escribir y desenlazar dan SoloLectura; leer no cambia ningún byte", "igual"))
    });

    informe.probar("btrfs: volumen de varios aparatos", || {
        let mut b = imagen(imgs, "zlib.img")?;
        // Dice tener dos aparatos (con la suma del superbloque al día).
        b[0x10000 + 0x88..0x10000 + 0x90].copy_from_slice(&2u64.to_le_bytes());
        let s = TipoSuma::Sha256.calcular(&b[0x10000 + 32..0x10000 + 4096]);
        b[0x10000..0x10000 + 32].copy_from_slice(&s);
        let v = montar(b, OpcionesMontaje::LECTURA_ESCRITURA)?;
        let motivo = String::from(v.motivo_solo_lectura().unwrap_or(""));
        exigir(v.solo_lectura() && motivo.contains("aparatos"), || format!("solo lectura {} — {}", v.solo_lectura(), motivo))?;
        Ok(dice("monta de solo lectura y dice por qué", motivo))
    });

    informe.probar("btrfs: bloque de árbol dañado sin otra copia", || {
        let mut v = montar(imagen(imgs, "lzo.img")?, OpcionesMontaje::SOLO_LECTURA)?;
        let (raiz_fs, _) = v.raiz_arbol(5).ok_or_else(|| Falla::texto("no hay árbol 5"))?;
        let copias = v.posiciones_fisicas(raiz_fs);
        let mut b = desmontar(v);
        for c in &copias {
            b[*c as usize + 300] ^= 0x55;
        }
        let mut v = montar(b, OpcionesMontaje::SOLO_LECTURA)?;
        let raiz = v.raiz();
        let r = v.buscar(raiz, b"chico.txt");
        let dano = String::from(v.ultimo_dano().unwrap_or(""));
        match r {
            Err(ErrorArchivos::Corrupto { .. }) => {}
            otro => return Err(Falla::texto(format!("se esperaba Corrupto y llegó {:?}", otro))),
        }
        exigir(dano.contains("suma") && dano.contains(&format!("{:#x}", raiz_fs)), || format!("el daño no dice qué ni dónde: {}", dano))?;
        Ok(dice("buscar da Corrupto y el daño dice qué bloque y qué suma", dano))
    });
}

/// Cortes de luz en medio de una confirmación: lo que queda en el aparato
/// monta siempre, con la generación anterior completa o con la nueva
/// completa, y la revisión no encuentra nada.
fn corte_de_luz(informe: &mut Informe, imgs: &[(String, Vec<u8>)]) {
    informe.probar_con("btrfs: corte de luz en medio de la confirmación", |detalle| {
        let base = imagen(imgs, "zstd.img")?;
        let hora_fija = hora();
        // La misma secuencia cada vez: una generación confirmada, cambios, y
        // la confirmación de esos cambios con el aparato que deja de escribir
        // después de `corte` escrituras. Devuelve el aparato y cuántas
        // escrituras pidió esa confirmación.
        let correr = |corte: Option<u64>| -> Result<(Disco, u64, u64), Falla> {
            let disco = DiscoMemoria::nuevo(base.clone(), 4096).ok_or_else(|| Falla::texto("disco"))?;
            let cortado = Cortado { disco, escrituras: 0, limite: None };
            let mut v = btrfs::montar(cortado, OpcionesMontaje::LECTURA_ESCRITURA)
                .map_err(|e| Falla::texto(format!("montar: {}", e)))?;
            v.poner_hora(hora_fija);
            let raiz = v.raiz();
            let a = ex(&mut v, "crear a.txt", |v| v.crear(raiz, b"a.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
            escribir_todo(&mut v, a, 0, b"primera generacion")?;
            ex(&mut v, "vaciar", |v| v.vaciar())?;
            let primera = v.generacion();
            let b = ex(&mut v, "crear b.txt", |v| v.crear(raiz, b"b.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
            escribir_todo(&mut v, b, 0, &patron(200_000, 11))?;
            escribir_todo(&mut v, a, 0, b"SEGUNDA")?;
            ex(&mut v, "desenlazar chico.txt", |v| v.desenlazar(raiz, b"chico.txt"))?;
            let antes = v.aparato().escrituras;
            v.aparato_mut().limite = corte.map(|c| antes + c);
            ex(&mut v, "vaciar con corte", |v| v.vaciar())?;
            let pedidas = v.aparato().escrituras - antes;
            Ok((v.en_aparato().disco, primera, pedidas))
        };
        let (_, primera, total) = correr(None)?;
        exigir(total > 2, || format!("la confirmación pidió {} escrituras", total))?;
        let mut cortes: Vec<u64> = vec![0, 1, 2, total / 4, total / 2, total - 2, total - 1, total];
        cortes.sort_unstable();
        cortes.dedup();
        let (mut viejas, mut nuevas) = (0u32, 0u32);
        for corte in cortes {
            let (disco, _, _) = correr(Some(corte))?;
            let mut v = montar(disco.en_datos(), OpcionesMontaje::LECTURA_ESCRITURA)
                .map_err(|f| Falla::texto(format!("corte tras {} de {} escrituras: {}", corte, total, f)))?;
            let a = leer_ruta(&mut v, "a.txt")?;
            let tiene_b = v.buscar(v.raiz(), b"b.txt").is_ok();
            let tiene_chico = v.buscar(v.raiz(), b"chico.txt").is_ok();
            if v.generacion() == primera {
                exigir(a == b"primera generacion" && !tiene_b && tiene_chico, || {
                    format!("corte tras {}: generación vieja a medias (a.txt {:?}, b.txt {}, chico.txt {})", corte, String::from_utf8_lossy(&a), tiene_b, tiene_chico)
                })?;
                viejas += 1;
            } else {
                exigir(a.starts_with(b"SEGUNDA") && tiene_b && !tiene_chico, || {
                    format!("corte tras {}: generación nueva a medias (a.txt {:?}, b.txt {}, chico.txt {})", corte, String::from_utf8_lossy(&a), tiene_b, tiene_chico)
                })?;
                exigir(leer_ruta(&mut v, "b.txt")? == patron(200_000, 11), || format!("corte tras {}: b.txt distinto", corte))?;
                nuevas += 1;
            }
            let r = revisar(&mut v, detalle).map_err(|f| Falla::texto(format!("corte tras {}: {}", corte, f)))?;
            detalle.push(format!("corte tras {} de {} escrituras: generación {} — {}", corte, total, v.generacion(), r));
        }
        exigir(viejas > 0 && nuevas > 0, || format!("{} cortes con la vieja y {} con la nueva", viejas, nuevas))?;
        Ok(dice(
            format!("corta la confirmación en varios puntos de sus {} escrituras", total),
            format!("{} veces la generación anterior entera, {} la nueva entera", viejas, nuevas),
        ))
    });
}
