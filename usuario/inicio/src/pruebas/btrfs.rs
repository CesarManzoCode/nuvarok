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

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use btrfs::{
    AparatoBloques, Cambios, Compresion, DiscoMemoria, ErrorArchivos, ErrorBloques, Nodo, NodoNuevo, OpcionesMontaje, Permisos,
    Perfil, SistemaArchivos, Tiempo, TipoNodo, TipoSuma, Volumen,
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

/// Una imagen de `BTRFS.IMG`, tal como viene: sin sus bloques en cero.
struct Img {
    nombre: String,
    tamano: usize,
    tramos: Vec<(usize, Vec<u8>)>,
}

/// Las imágenes de `BTRFS.IMG`.
fn imagenes(inicio: &Inicio) -> Result<Vec<Img>, Falla> {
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
        let mut img = Img { nombre: nombre.clone(), tamano: tam, tramos: Vec::new() };
        for _ in 0..tramos {
            let r = toma(8)?;
            let pos = u64::from_le_bytes(d[r].try_into().unwrap_or([0; 8])) as usize;
            let r = toma(4)?;
            let largo = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4])) as usize;
            let r = toma(largo)?;
            exigir(pos + largo <= tam, || format!("{}: tramo en {} de {} bytes fuera de la imagen", nombre, pos, largo))?;
            img.tramos.push((pos, d[r].to_vec()));
        }
        v.push(img);
    }
    Ok(v)
}

fn buscar_img<'a>(imgs: &'a [Img], nombre: &str) -> Result<&'a Img, Falla> {
    imgs.iter().find(|i| i.nombre == nombre).ok_or_else(|| Falla::texto(format!("btrfs.img no trae {}", nombre)))
}

/// La imagen entera en memoria.
fn imagen(imgs: &[Img], nombre: &str) -> Result<Vec<u8>, Falla> {
    let i = buscar_img(imgs, nombre)?;
    let mut b = vec![0u8; i.tamano];
    for (pos, t) in &i.tramos {
        b[*pos..*pos + t.len()].copy_from_slice(t);
    }
    Ok(b)
}

/// La imagen como disco disperso: solo guarda los bloques que no son ceros.
fn disperso(imgs: &[Img], nombre: &str) -> Result<Disperso, Falla> {
    let i = buscar_img(imgs, nombre)?;
    let mut d = Disperso { bloques: BTreeMap::new(), cantidad: (i.tamano / BLOQUE_DISPERSO) as u64 };
    for (pos, t) in &i.tramos {
        for (j, trozo) in t.chunks(BLOQUE_DISPERSO).enumerate() {
            let mut b = vec![0u8; BLOQUE_DISPERSO];
            b[..trozo.len()].copy_from_slice(trozo);
            d.bloques.insert((*pos / BLOQUE_DISPERSO + j) as u64, b);
        }
    }
    Ok(d)
}

const BLOQUE_DISPERSO: usize = 4096;

/// Un disco en memoria que solo guarda los bloques escritos o no nulos (los
/// volúmenes de varios aparatos miden 125 MiB cada uno y están casi vacíos).
struct Disperso {
    bloques: BTreeMap<u64, Vec<u8>>,
    cantidad: u64,
}

impl Disperso {
    /// Invierte bits de un byte (para simular daño).
    fn danar(&mut self, pos: u64) {
        let b = pos / BLOQUE_DISPERSO as u64;
        let e = self.bloques.entry(b).or_insert_with(|| vec![0u8; BLOQUE_DISPERSO]);
        e[(pos % BLOQUE_DISPERSO as u64) as usize] ^= 0x5a;
    }
}

impl AparatoBloques for Disperso {
    fn tamano_bloque(&self) -> usize {
        BLOQUE_DISPERSO
    }
    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }
    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        if destino.is_empty() || destino.len() % BLOQUE_DISPERSO != 0 {
            return Err(ErrorBloques::LargoInvalido { largo: destino.len(), tamano_bloque: BLOQUE_DISPERSO });
        }
        let n = (destino.len() / BLOQUE_DISPERSO) as u64;
        if bloque + n > self.cantidad {
            return Err(ErrorBloques::FueraDeRango { bloque, pedidos: n, total: self.cantidad });
        }
        for (i, d) in destino.chunks_mut(BLOQUE_DISPERSO).enumerate() {
            match self.bloques.get(&(bloque + i as u64)) {
                Some(b) => d.copy_from_slice(b),
                None => d.fill(0),
            }
        }
        Ok(())
    }
    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if origen.is_empty() || origen.len() % BLOQUE_DISPERSO != 0 {
            return Err(ErrorBloques::LargoInvalido { largo: origen.len(), tamano_bloque: BLOQUE_DISPERSO });
        }
        let n = (origen.len() / BLOQUE_DISPERSO) as u64;
        if bloque + n > self.cantidad {
            return Err(ErrorBloques::FueraDeRango { bloque, pedidos: n, total: self.cantidad });
        }
        for (i, o) in origen.chunks(BLOQUE_DISPERSO).enumerate() {
            self.bloques.insert(bloque + i as u64, o.to_vec());
        }
        Ok(())
    }
    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }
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
    let mut imgs: Vec<Img> = Vec::new();
    informe.probar_con("btrfs: imágenes del paquete de arranque", |detalle| {
        imgs = imagenes(inicio)?;
        for i in &imgs {
            detalle.push(format!("{}: {} bytes ({} tramos no nulos)", i.nombre, i.tamano, i.tramos.len()));
        }
        exigir(imgs.len() == 12, || format!("btrfs.img trae {} imágenes y deben ser 12", imgs.len()))?;
        Ok(dice("arma las imágenes de BTRFS.IMG en memoria", format!("{} imágenes", imgs.len())))
    });

    informe.probar("btrfs: reconocer", || {
        let mut si = 0;
        for i in &imgs {
            let mut d = disperso(&imgs, &i.nombre)?;
            exigir(btrfs::reconocer(&mut d), || format!("no reconoce {}", i.nombre))?;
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
        Ok(dice("las doce imágenes sí; un disco de ceros y una FAT16 no", format!("{} reconocidas", si)))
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
    compresion_al_escribir(informe, &imgs);
    padre_de_subvolumen_ausente(informe, &imgs);
    raid_con_paridad(informe, &imgs, "raid5", 2);
    raid_con_paridad(informe, &imgs, "raid6", 3);
    cache_v1(informe, &imgs);
    balance(informe, &imgs);
    cuotas(informe, &imgs);
    registro_de_arbol(informe, &imgs);
    cuotas_simples_y_limites(informe, &imgs);
    registro_de_directorios(informe, &imgs);
    perfiles_y_aparatos(informe, &imgs);
}

/// El volumen principal: lectura de lo conocido y después de todo un poco
/// de escritura, con desmontar y volver a montar.
fn principal(informe: &mut Informe, imgs: &[Img]) {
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
fn comprimida(informe: &mut Informe, imgs: &[Img], nombre: &str, suma: TipoSuma, algoritmo: &str) {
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
fn solo_lectura_y_dano(informe: &mut Informe, imgs: &[Img]) {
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
fn corte_de_luz(informe: &mut Informe, imgs: &[Img]) {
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

/// Bytes con poca repetición (no se comprimen).
fn azar(largo: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..largo)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

/// Compresión al escribir: por la propiedad del archivo, por su bandera y
/// por la opción del volumen.
fn compresion_al_escribir(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: comprimir al escribir con zlib, lzo y zstd", |detalle| {
        let mut v = montar(imagen(imgs, "principal.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        let raiz = v.raiz();
        let datos = comprimible();
        let mut casos: Vec<(&[u8], u8)> = Vec::new();
        for (nombre, valor, codigo) in [(&b"c-zlib.txt"[..], &b"zlib"[..], 1u8), (b"c-lzo.txt", b"lzo", 2), (b"c-zstd.txt", b"zstd:3", 3)] {
            let f = ex(&mut v, "crear", |v| v.crear(raiz, nombre, &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
            ex(&mut v, "propiedad de compresión", |v| v.poner_atributo_extendido(f, b"btrfs.compression", valor))?;
            escribir_todo(&mut v, f, 0, &datos)?;
            casos.push((nombre, codigo));
        }
        // La bandera del nodo (chattr +c): sin opción del volumen, zlib.
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"c-bandera.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        ex(&mut v, "bandera comprimir", |v| v.poner_banderas_nodo(f, 1 << 11, 0))?;
        escribir_todo(&mut v, f, 0, &datos)?;
        casos.push((b"c-bandera.txt", 1));
        // La opción del volumen (compress=zstd).
        v.poner_compresion(Some(Compresion::Zstd));
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"c-volumen.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, f, 0, &datos)?;
        casos.push((b"c-volumen.txt", 3));
        // Lo que no se achica queda sin comprimir.
        let ruido = azar(300_000, 5);
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"ruido.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, f, 0, &ruido)?;
        casos.push((b"ruido.bin", 0));
        v.poner_compresion(None);
        for &(nombre, codigo) in &casos {
            let n = ex(&mut v, "buscar", |v| v.buscar(raiz, nombre))?;
            let ext = ex(&mut v, "extensiones", |v| v.extensiones_de(n))?;
            let en_disco: u64 = ext.iter().map(|e| e.3).sum();
            let del_archivo: u64 = ext.iter().map(|e| e.1).sum();
            exigir(ext.iter().all(|e| e.4 == codigo), || {
                format!("{}: compresiones {:?}, se esperaba {}", String::from_utf8_lossy(nombre), ext.iter().map(|e| e.4).collect::<Vec<_>>(), codigo)
            })?;
            if codigo != 0 {
                exigir(en_disco * 3 < del_archivo, || format!("{}: {} bytes en disco para {}", String::from_utf8_lossy(nombre), en_disco, del_archivo))?;
            }
            detalle.push(format!("{}: {} extensiones, {} bytes en disco para {}", String::from_utf8_lossy(nombre), ext.len(), en_disco, del_archivo));
        }
        let (incompat, _) = v.caracteristicas();
        exigir(incompat & (1 << 3) != 0 && incompat & (1 << 4) != 0, || format!("características incompatibles {:#x} sin LZO o ZSTD", incompat))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar(desmontar(v), OpcionesMontaje::LECTURA_ESCRITURA)?;
        for &(nombre, codigo) in &casos {
            let leido = leer_ruta(&mut v, core::str::from_utf8(nombre).unwrap_or(""))?;
            let esperado = if codigo == 0 { &ruido } else { &datos };
            exigir(&leido == esperado, || format!("{} distinto al volver a montar", String::from_utf8_lossy(nombre)))?;
        }
        // Reescribir en medio de lo comprimido.
        let n = ruta(&mut v, "c-lzo.txt")?;
        escribir_todo(&mut v, n, 700_000, b"EN MEDIO")?;
        let mut esp = datos.clone();
        esp[700_000..700_008].copy_from_slice(b"EN MEDIO");
        exigir(leer_ruta(&mut v, "c-lzo.txt")? == esp, || String::from("c-lzo.txt tras escribir en medio"))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice("cada archivo queda con su algoritmo y se lee igual tras volver a montar", format!("{} archivos", casos.len())))
    });
}

/// El `..` de un subvolumen anidado que no se copió en dos instantáneas.
fn padre_de_subvolumen_ausente(informe: &mut Informe, imgs: &[Img]) {
    informe.probar("btrfs: «..» exacto del lugar de un subvolumen anidado en instantáneas", || {
        let mut v = montar(imagen(imgs, "principal.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        let raiz = v.raiz();
        let sub = ruta(&mut v, "sub")?;
        ex(&mut v, "subvolumen anidado", |v| v.crear_subvolumen(sub, b"anidado", Permisos(0o755), 0, 0))?;
        let lugar = ex(&mut v, "carpeta", |v| v.crear(raiz, b"fotos", &NodoNuevo::directorio(Permisos(0o755), 0, 0)))?;
        let f1 = ex(&mut v, "instantánea 1", |v| v.crear_instantanea(sub, raiz, b"foto1", false))?;
        let f2 = ex(&mut v, "instantánea 2", |v| v.crear_instantanea(sub, lugar, b"foto2", true))?;
        let mut vistos = Vec::new();
        for (f, quien) in [(f1, "foto1"), (f2, "fotos/foto2")] {
            let hueco = ex(&mut v, "buscar anidado", |v| v.buscar(f, b"anidado"))?;
            let a = ex(&mut v, "atributos", |v| v.atributos(hueco))?;
            exigir(a.tipo == TipoNodo::Directorio, || format!("{}/anidado no es un directorio", quien))?;
            let arriba = ex(&mut v, "..", |v| v.buscar(hueco, b".."))?;
            let (s_arriba, d_arriba) = ex(&mut v, "ubicación", |v| v.ubicacion(arriba))?;
            let (s_foto, d_foto) = ex(&mut v, "ubicación", |v| v.ubicacion(f))?;
            exigir((s_arriba, d_arriba) == (s_foto, d_foto), || {
                format!("el «..» de {}/anidado es ({}, {}) y debía ser ({}, {})", quien, s_arriba, d_arriba, s_foto, d_foto)
            })?;
            vistos.push(format!("{}: ({}, {})", quien, s_arriba, d_arriba));
        }
        // Lo mismo después de volver a montar.
        let mut v = montar(desmontar(v), OpcionesMontaje::LECTURA_ESCRITURA)?;
        let f2 = ruta(&mut v, "fotos/foto2")?;
        let hueco = ex(&mut v, "buscar anidado", |v| v.buscar(f2, b"anidado"))?;
        let arriba = ex(&mut v, "..", |v| v.buscar(hueco, b".."))?;
        exigir(v.ubicacion(arriba).ok() == v.ubicacion(f2).ok(), || String::from("el «..» cambió al volver a montar"))?;
        Ok(dice("cada lugar vacío vuelve a su propia instantánea", vistos.join("; ")))
    });
}

fn montar_varios(mut discos: Vec<Disperso>, opciones: OpcionesMontaje) -> Result<Volumen<Disperso>, Falla> {
    if discos.is_empty() {
        return Err(Falla::texto("sin aparatos"));
    }
    let primero = discos.remove(0);
    match btrfs::montar_aparatos(primero, discos, opciones) {
        Ok(mut v) => {
            v.poner_hora(hora());
            Ok(v)
        }
        Err(f) => Err(Falla::texto(format!("montar varios: {} — {}", f.error, f.motivo))),
    }
}

/// Un volumen RAID5 o RAID6 vacío hecho por mkfs.btrfs: escribir, leer,
/// leer sin uno (o dos) de sus aparatos y reparar con la paridad.
fn raid_con_paridad(informe: &mut Informe, imgs: &[Img], perfil: &str, aparatos: usize) {
    informe.probar_con(&format!("btrfs {}: escribir, leer sin aparatos y reparar con la paridad", perfil), |detalle| {
        let discos: Vec<Disperso> = (1..=aparatos).map(|i| disperso(imgs, &format!("{}-{}.img", perfil, i))).collect::<Result<_, _>>()?;
        let mut v = montar_varios(discos, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(!v.solo_lectura(), || format!("quedó de solo lectura: {}", v.motivo_solo_lectura().unwrap_or("")))?;
        exigir(v.aparatos_presentes().len() == aparatos, || format!("aparatos {:?}", v.aparatos_presentes()))?;
        for g in v.grupos() {
            detalle.push(format!("grupo {:#x}: {} {} de {} bytes", g.inicio, g.tipo, g.perfil, g.largo));
        }
        let raiz = v.raiz();
        let grande = patron(3_000_000, 21);
        let a = ex(&mut v, "crear", |v| v.crear(raiz, b"grande.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, a, 0, &grande)?;
        let d = ex(&mut v, "carpeta", |v| v.crear(raiz, b"carpeta", &NodoNuevo::directorio(Permisos(0o755), 0, 0)))?;
        for i in 0..200 {
            let nombre = format!("f{:03}.txt", i);
            let f = ex(&mut v, "crear", |v| v.crear(d, nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
            escribir_todo(&mut v, f, 0, format!("archivo {} de {}\n", i, perfil).as_bytes())?;
        }
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let ext = ex(&mut v, "extensiones", |v| v.extensiones_de(a))?;
        let logico = ext.first().map(|e| e.2).unwrap_or(0);
        let discos = v.en_aparatos();
        let comprobar = |v: &mut Volumen<Disperso>| -> Result<(), Falla> {
            exigir(leer_ruta(v, "grande.bin")? == patron(3_000_000, 21), || String::from("grande.bin distinto"))?;
            for i in [0usize, 77, 199] {
                let t = leer_ruta(v, &format!("carpeta/f{:03}.txt", i))?;
                exigir(t == format!("archivo {} de {}\n", i, perfil).as_bytes(), || format!("carpeta/f{:03}.txt distinto", i))?;
            }
            Ok(())
        };
        // Todos.
        let mut v = montar_varios(discos, OpcionesMontaje::LECTURA_ESCRITURA)?;
        comprobar(&mut v)?;
        let posiciones = v.posiciones_en_aparatos(logico);
        let mut discos = v.en_aparatos();
        // Sin cada aparato (y sin cada par en RAID6).
        let mut faltas: Vec<Vec<usize>> = (0..aparatos).map(|i| vec![i]).collect();
        if perfil == "raid6" {
            for i in 0..aparatos {
                for j in i + 1..aparatos {
                    faltas.push(vec![i, j]);
                }
            }
        }
        for falta in &faltas {
            let parte: Vec<Disperso> = discos
                .iter()
                .enumerate()
                .filter(|(i, _)| !falta.contains(i))
                .map(|(_, d)| Disperso { bloques: d.bloques.clone(), cantidad: d.cantidad })
                .collect();
            let mut v = montar_varios(parte, OpcionesMontaje::LECTURA_ESCRITURA)?;
            let motivo = String::from(v.motivo_solo_lectura().unwrap_or(""));
            exigir(v.solo_lectura() && motivo.contains("faltan"), || format!("sin {:?}: solo lectura {} — {}", falta, v.solo_lectura(), motivo))?;
            comprobar(&mut v).map_err(|f| Falla::texto(format!("sin los aparatos {:?}: {}", falta, f)))?;
            detalle.push(format!("sin los aparatos {:?}: lee todo — {}", falta, motivo));
        }
        // Daño en una franja de datos: la suma lo ve y la paridad lo arregla.
        let (aparato, fisico) = *posiciones.first().ok_or_else(|| Falla::texto("grande.bin sin posición"))?;
        let indice = (aparato - 1) as usize;
        for k in 0..64 {
            discos[indice].danar(fisico + k * 97);
        }
        let mut v = montar_varios(discos, OpcionesMontaje::LECTURA_ESCRITURA)?;
        comprobar(&mut v).map_err(|f| Falla::texto(format!("con la franja dañada: {}", f)))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            format!("escribe en {} aparatos, lee sin {} combinaciones de aparatos y repara una franja dañada", aparatos, faltas.len()),
            format!("franja dañada en el aparato {} posición {:#x}", aparato, fisico),
        ))
    });
}

/// La caché de espacio libre v1 en un volumen sin árbol de espacio libre.
fn cache_v1(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: caché de espacio libre v1", |detalle| {
        let mut v = montar(imagen(imgs, "libre-v1.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        ex(&mut v, "activar la caché v1", |v| v.activar_cache_espacio_v1())?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let r = ex(&mut v, "revisar", |v| v.comprobar())?;
        exigir(r.bien() && r.espacio_libre_revisado, || format!("revisión: {:?}", r.errores))?;
        let raiz = v.raiz();
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"v1.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, f, 0, &patron(1_500_000, 3))?;
        ex(&mut v, "desenlazar", |v| v.desenlazar(raiz, b"chico.txt"))?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar(desmontar(v), OpcionesMontaje::LECTURA_ESCRITURA)?;
        // Al montar, el espacio libre de cada grupo sale de su caché.
        let origenes: Vec<&str> = v.grupos().iter().map(|g| g.origen_libre).collect();
        detalle.push(format!("espacio libre al montar: {:?}", origenes));
        exigir(origenes.iter().all(|o| *o == "caché v1"), || format!("origen del espacio libre al montar: {:?}", origenes))?;
        exigir(!v.avisos().iter().any(|a| a.contains("no cuadra")), || format!("avisos: {:?}", v.avisos()))?;
        exigir(leer_ruta(&mut v, "v1.bin")? == patron(1_500_000, 3), || String::from("v1.bin"))?;
        exigir(leer_ruta(&mut v, "comprimible.txt")? == comprimible(), || String::from("comprimible.txt"))?;
        let n = ruta(&mut v, "v1.bin")?;
        escribir_todo(&mut v, n, 100, b"otra vez")?;
        let r = ex(&mut v, "revisar", |v| v.comprobar())?;
        exigir(r.bien() && r.espacio_libre_revisado, || format!("revisión tras volver a montar: {:?}", r.errores))?;
        Ok(dice("la caché de cada grupo se escribe y coincide con lo libre", "al día"))
    });
}

/// Balance: todos los grupos se reubican y nada cambia para los archivos.
fn balance(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: balance de todos los grupos", |detalle| {
        let mut v = montar(imagen(imgs, "principal.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        let raiz = v.raiz();
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"antes.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, f, 0, &patron(2_000_000, 9))?;
        let sub = ruta(&mut v, "sub")?;
        ex(&mut v, "instantánea", |v| v.crear_instantanea(sub, raiz, b"foto", true))?;
        let antes: Vec<u64> = v.grupos().iter().map(|g| g.inicio).collect();
        let inf = ex(&mut v, "balancear", |v| v.balancear())?;
        let despues: Vec<u64> = v.grupos().iter().map(|g| g.inicio).collect();
        for g in v.grupos() {
            detalle.push(format!("grupo {:#x}: {} {} de {} bytes, {} usados", g.inicio, g.tipo, g.perfil, g.largo, g.usado));
        }
        exigir(inf.grupos == antes.len() as u64, || format!("reubicó {} de {} grupos", inf.grupos, antes.len()))?;
        exigir(antes.iter().all(|g| !despues.contains(g)), || format!("quedan grupos viejos: antes {:x?}, después {:x?}", antes, despues))?;
        let comprobar = |v: &mut Vol| -> Result<(), Falla> {
            exigir(leer_ruta(v, "antes.bin")? == patron(2_000_000, 9), || String::from("antes.bin"))?;
            exigir(leer_ruta(v, "grande.bin")? == grande(), || String::from("grande.bin"))?;
            exigir(leer_ruta(v, "leeme.txt")? == LEEME, || String::from("leeme.txt"))?;
            exigir(leer_ruta(v, "foto/dentro.txt")? == DENTRO, || String::from("foto/dentro.txt"))?;
            exigir(leer_ruta(v, "sub/dentro.txt")? == DENTRO, || String::from("sub/dentro.txt"))?;
            Ok(())
        };
        comprobar(&mut v)?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar(desmontar(v), OpcionesMontaje::LECTURA_ESCRITURA)?;
        comprobar(&mut v)?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "reubica cada grupo, quita los viejos y los archivos siguen iguales",
            format!("{} grupos, {} extensiones de datos ({} bytes), {} bloques de árbol", inf.grupos, inf.extensiones_datos, inf.bytes_datos, inf.bloques_arbol),
        ))
    });
}

/// Cuotas: lo que se lleva en cada confirmación es lo mismo que contar de
/// cero.
fn cuotas(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: cuotas al día", |detalle| {
        let mut v = montar(imagen(imgs, "cuotas.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        ex(&mut v, "recontar", |v| v.recontar_cuotas())?;
        exigir(ex(&mut v, "al día", |v| v.cuotas_al_dia())?, || String::from("no quedaron al día tras recontar"))?;
        let inicial = ex(&mut v, "cuotas", |v| v.cuotas())?;
        let raiz = v.raiz();
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"cuota.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, f, 0, &patron(1_000_000, 4))?;
        let sub = ruta(&mut v, "sub")?;
        let g = ex(&mut v, "crear", |v| v.crear(sub, b"en-sub.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, g, 0, &patron(400_000, 6))?;
        let foto = ex(&mut v, "instantánea", |v| v.crear_instantanea(sub, raiz, b"foto", false))?;
        let h = ex(&mut v, "buscar", |v| v.buscar(foto, b"en-sub.bin"))?;
        escribir_todo(&mut v, h, 0, &patron(100_000, 8))?;
        ex(&mut v, "desenlazar", |v| v.desenlazar(raiz, b"grande.bin"))?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let llevadas = ex(&mut v, "cuotas", |v| v.cuotas())?;
        exigir(ex(&mut v, "al día", |v| v.cuotas_al_dia())?, || String::from("no quedaron al día tras escribir"))?;
        ex(&mut v, "recontar", |v| v.recontar_cuotas())?;
        let contadas = ex(&mut v, "cuotas", |v| v.cuotas())?;
        for (id, rfer, excl) in &llevadas {
            detalle.push(format!("{}/{}: referido {}, exclusivo {}", id >> 48, id & 0xffff_ffff_ffff, rfer, excl));
        }
        exigir(llevadas == contadas, || format!("llevadas {:?} y contadas de cero {:?}", llevadas, contadas))?;
        exigir(llevadas.len() >= inicial.len() + 1 && llevadas.iter().any(|c| c.0 == 256), || format!("grupos {:?}", llevadas))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar(desmontar(v), OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(ex(&mut v, "al día", |v| v.cuotas_al_dia())?, || String::from("no están al día al volver a montar"))?;
        // Un límite de exclusivo en el subvolumen 256.
        let excl = ex(&mut v, "cuotas", |v| v.cuotas())?.iter().find(|c| c.0 == 256).map(|c| c.2).unwrap_or(0);
        ex(&mut v, "poner límite", |v| v.poner_limite_cuota(256, None, Some(excl + 200_000)))?;
        exigir(ex(&mut v, "leer límite", |v| v.limite_cuota(256))? == (None, Some(excl + 200_000)), || String::from("el límite leído no es el puesto"))?;
        let sub = ruta(&mut v, "sub")?;
        let g = ex(&mut v, "crear", |v| v.crear(sub, b"pasa.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        match v.escribir(g, 0, &patron(600_000, 2)) {
            Err(ErrorArchivos::CuotaExcedida { grupo: 256 }) => {}
            Ok(k) if k < 600_000 => {}
            otro => return Err(Falla::texto(format!("escribir más allá del límite dio {:?}", otro))),
        }
        ex(&mut v, "quitar límite", |v| v.poner_limite_cuota(256, None, None))?;
        escribir_todo(&mut v, g, 0, &patron(600_000, 2))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "las cuentas llevadas en cada confirmación son las de contar de cero; el límite de exclusivo frena la escritura",
            format!("{} grupos de cuota", llevadas.len()),
        ))
    });
}

/// Registro de árbol: sincronizar sin confirmar, cortar la luz y reproducir
/// al montar.
fn registro_de_arbol(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: registro de árbol (fsync) y su reproducción al montar", |detalle| {
        let mut v = montar(imagen(imgs, "zstd.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let generacion = v.generacion();
        let confirmaciones = v.confirmaciones();
        let raiz = v.raiz();
        let a = ex(&mut v, "crear", |v| v.crear(raiz, b"log.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, a, 0, &patron(300_000, 13))?;
        ex(&mut v, "sincronizar log.bin", |v| v.sincronizar_nodo(a))?;
        let c = ruta(&mut v, "chico.txt")?;
        escribir_todo(&mut v, c, 0, b"CAMBIO")?;
        ex(&mut v, "sincronizar chico.txt", |v| v.sincronizar_nodo(c))?;
        let n = ruta(&mut v, "comprimible.txt")?;
        ex(&mut v, "renombrar", |v| v.renombrar(raiz, b"comprimible.txt", raiz, b"renombrado.txt"))?;
        ex(&mut v, "sincronizar renombrado", |v| v.sincronizar_nodo(n))?;
        ex(&mut v, "crear sin sincronizar", |v| v.crear(raiz, b"perdido.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        exigir(v.generacion() == generacion && v.confirmaciones() == confirmaciones, || {
            format!("sincronizar confirmó: generación {} → {}, confirmaciones {} → {}", generacion, v.generacion(), confirmaciones, v.confirmaciones())
        })?;
        // Corte de luz: lo que hay en el aparato es lo confirmado más el
        // registro.
        let disco = v.abandonar().remove(0);
        let bytes = disco.en_datos();
        // De solo lectura no se reproduce.
        let mut ro = montar(bytes.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        exigir(ro.buscar(ro.raiz(), b"log.bin").is_err(), || String::from("en solo lectura se ve log.bin"))?;
        exigir(ro.avisos().iter().any(|a| a.contains("registro")), || String::from("en solo lectura no avisa del registro"))?;
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        exigir(!v.solo_lectura(), || format!("quedó de solo lectura: {}", v.motivo_solo_lectura().unwrap_or("")))?;
        exigir(v.avisos().iter().any(|a| a.contains("se reprodujo")), || String::from("no dice que reprodujo el registro"))?;
        exigir(leer_ruta(&mut v, "log.bin")? == patron(300_000, 13), || String::from("log.bin distinto tras reproducir"))?;
        exigir(leer_ruta(&mut v, "chico.txt")? == b"CAMBIO", || format!("chico.txt: {:?}", leer_ruta(&mut v, "chico.txt").ok().map(|b| String::from_utf8_lossy(&b).into_owned())))?;
        exigir(leer_ruta(&mut v, "renombrado.txt")? == comprimible(), || String::from("renombrado.txt"))?;
        exigir(v.buscar(v.raiz(), b"comprimible.txt").is_err(), || String::from("sigue el nombre viejo comprimible.txt"))?;
        exigir(v.buscar(v.raiz(), b"perdido.txt").is_err(), || String::from("apareció perdido.txt, que no se sincronizó"))?;
        exigir(v.generacion() == generacion + 1, || format!("generación {} tras reproducir (antes {})", v.generacion(), generacion))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "sincronizar no confirma; tras el corte el registro se reproduce y lo no sincronizado no está",
            format!("generación {} → {}", generacion, v.generacion()),
        ))
    });
}

/// Cuotas simples (squota): cada dueño lleva lo suyo, la revisión lo cuenta
/// de cero, y los límites frenan con `CuotaExcedida`, también los de un
/// grupo de nivel 1.
fn cuotas_simples_y_limites(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: cuotas simples y límites", |detalle| {
        let mut v = montar_varios(vec![disperso(imgs, "squota.img")?], OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(!v.solo_lectura(), || format!("quedó de solo lectura: {}", v.motivo_solo_lectura().unwrap_or("")))?;
        exigir(v.cuotas_son_simples(), || String::from("no ve cuotas simples"))?;
        // mkfs.btrfs deja el ítem de límites de 0/5 con basura: se limpia.
        ex(&mut v, "limpiar límites", |v| v.poner_limite_cuota(5, None, None))?;
        let raiz = v.raiz();
        let a = ex(&mut v, "crear", |v| v.crear(raiz, b"a.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, a, 0, &patron(1_000_000, 31))?;
        let s = ex(&mut v, "subvolumen", |v| v.crear_subvolumen(raiz, b"vol", Permisos(0o755), 0, 0))?;
        let b = ex(&mut v, "crear", |v| v.crear(s, b"b.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, b, 0, &patron(300_000, 32))?;
        ex(&mut v, "instantánea", |v| v.crear_instantanea(s, raiz, b"foto", false))?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let c = ex(&mut v, "cuotas", |v| v.cuotas())?;
        for (id, rfer, excl) in &c {
            detalle.push(format!("{}/{}: referido {}, exclusivo {}", id >> 48, id & 0xffff_ffff_ffff, rfer, excl));
        }
        let de = |c: &[(u64, u64, u64)], q: u64| c.iter().find(|x| x.0 == q).map(|x| x.1);
        let r5 = de(&c, 5).ok_or_else(|| Falla::texto("no hay grupo 0/5"))?;
        exigir(r5 >= 1_000_000, || format!("0/5 tiene {} bytes", r5))?;
        exigir(c.iter().all(|x| x.1 == x.2), || String::from("con cuotas simples referido y exclusivo deben ser iguales"))?;
        exigir(c.len() >= 3, || format!("grupos {:?}", c))?;
        // Borrar devuelve lo suyo al dueño. Desenlazar solo quita el nombre
        // y deja el nodo huérfano con sus datos hasta que se libera (nadie
        // lo tiene abierto: se libera enseguida, como hace el árbol de
        // nombres; ver «Nodos huérfanos» en comun::archivos).
        let d = ex(&mut v, "desenlazar", |v| v.desenlazar(raiz, b"a.bin"))?;
        exigir(d.enlaces_restantes == 0, || format!("a.bin quedó con {} enlaces", d.enlaces_restantes))?;
        ex(&mut v, "liberar a.bin", |v| v.liberar(d.nodo))?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let r5b = de(&ex(&mut v, "cuotas", |v| v.cuotas())?, 5).unwrap_or(0);
        exigir(r5b + 1_000_000 <= r5 + 65_536, || format!("0/5 pasó de {} a {} al borrar a.bin", r5, r5b))?;
        // Límite de referido en 0/5.
        ex(&mut v, "límite", |v| v.poner_limite_cuota(5, Some(r5b + 512 * 1024), None))?;
        let p = ex(&mut v, "crear", |v| v.crear(raiz, b"poco.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, p, 0, &patron(200_000, 33))?;
        let m = ex(&mut v, "crear", |v| v.crear(raiz, b"mucho.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        match v.escribir(m, 0, &patron(1_000_000, 34)) {
            Err(ErrorArchivos::CuotaExcedida { grupo: 5 }) => detalle.push(String::from("mucho.bin: cuota excedida en 0/5")),
            Ok(k) if k < 1_000_000 => detalle.push(format!("mucho.bin: escritura corta de {} bytes por la cuota", k)),
            otro => return Err(Falla::texto(format!("escribir más allá del límite de 0/5 dio {:?}", otro))),
        }
        ex(&mut v, "quitar límite", |v| v.poner_limite_cuota(5, None, None))?;
        escribir_todo(&mut v, m, 0, &patron(1_000_000, 34))?;
        // Un grupo de nivel 1 con el subvolumen y un límite de exclusivo.
        let id_vol = ex(&mut v, "subvolúmenes", |v| v.subvolumenes())?
            .iter()
            .find(|x| x.nombre == b"vol")
            .map(|x| x.id)
            .ok_or_else(|| Falla::texto("no está el subvolumen vol"))?;
        let nivel1 = (1u64 << 48) | 1;
        ex(&mut v, "crear grupo 1/1", |v| v.crear_grupo_cuota(nivel1))?;
        ex(&mut v, "relacionar", |v| v.relacionar_cuotas(id_vol, nivel1))?;
        let c = ex(&mut v, "cuotas", |v| v.cuotas())?;
        exigir(de(&c, nivel1) == de(&c, id_vol), || format!("1/1 = {:?} y su miembro {:?}", de(&c, nivel1), de(&c, id_vol)))?;
        let base = de(&c, nivel1).unwrap_or(0);
        ex(&mut v, "límite 1/1", |v| v.poner_limite_cuota(nivel1, None, Some(base + 100_000)))?;
        let q = ex(&mut v, "crear", |v| v.crear(s, b"q.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        match v.escribir(q, 0, &patron(400_000, 35)) {
            Err(ErrorArchivos::CuotaExcedida { grupo }) if grupo == nivel1 => {}
            Ok(k) if k < 400_000 => {}
            otro => return Err(Falla::texto(format!("escribir más allá del límite de 1/1 dio {:?}", otro))),
        }
        ex(&mut v, "separar", |v| v.separar_cuotas(id_vol, nivel1))?;
        ex(&mut v, "quitar grupo 1/1", |v| v.quitar_grupo_cuota(nivel1))?;
        escribir_todo(&mut v, q, 0, &patron(400_000, 35))?;
        // El balance no cambia de dueño lo que mueve.
        ex(&mut v, "balancear", |v| v.balancear())?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar_varios(v.en_aparatos(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(leer_ruta(&mut v, "mucho.bin")? == patron(1_000_000, 34), || String::from("mucho.bin"))?;
        exigir(leer_ruta(&mut v, "vol/q.bin")? == patron(400_000, 35), || String::from("vol/q.bin"))?;
        ex(&mut v, "recontar", |v| v.recontar_cuotas())?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "cada dueño lleva lo suyo, la revisión lo cuenta igual de cero, y los límites de 0/5 y de 1/1 frenan la escritura",
            format!("0/5: {} bytes antes de borrar a.bin, {} después", r5, r5b),
        ))
    });
}

/// Sincronizar un directorio con el registro de árbol: entradas nuevas,
/// un archivo movido de otro directorio, un subdirectorio nuevo con lo suyo
/// y una entrada quitada.
fn registro_de_directorios(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: fsync de directorios con el registro de árbol", |detalle| {
        let mut v = montar(imagen(imgs, "zstd.img")?, OpcionesMontaje::LECTURA_ESCRITURA)?;
        ex(&mut v, "vaciar", |v| v.vaciar())?;
        let generacion = v.generacion();
        let raiz = v.raiz();
        let d = ex(&mut v, "carpeta", |v| v.crear(raiz, b"nuevo", &NodoNuevo::directorio(Permisos(0o755), 0, 0)))?;
        let a = ex(&mut v, "crear", |v| v.crear(d, b"a.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, a, 0, &patron(50_000, 41))?;
        let sub = ex(&mut v, "subcarpeta", |v| v.crear(d, b"sub", &NodoNuevo::directorio(Permisos(0o755), 0, 0)))?;
        let c = ex(&mut v, "crear", |v| v.crear(sub, b"c.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, c, 0, b"en la subcarpeta\n")?;
        ex(&mut v, "mover chico.txt", |v| v.renombrar(raiz, b"chico.txt", d, b"movido.txt"))?;
        ex(&mut v, "sincronizar la carpeta", |v| v.sincronizar_nodo(d))?;
        exigir(v.generacion() == generacion, || String::from("sincronizar la carpeta confirmó"))?;
        let bytes = v.abandonar().remove(0).en_datos();
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        exigir(v.avisos().iter().any(|a| a.contains("se reprodujo")), || String::from("no reprodujo el registro"))?;
        exigir(leer_ruta(&mut v, "nuevo/a.txt")? == patron(50_000, 41), || String::from("nuevo/a.txt"))?;
        exigir(leer_ruta(&mut v, "nuevo/sub/c.txt")? == b"en la subcarpeta\n", || String::from("nuevo/sub/c.txt"))?;
        exigir(leer_ruta(&mut v, "nuevo/movido.txt")? == b"chico\n", || String::from("nuevo/movido.txt"))?;
        exigir(v.buscar(v.raiz(), b"chico.txt").is_err(), || String::from("chico.txt sigue en la raíz"))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        // Una entrada quitada y otra nueva en la raíz, sincronizando la raíz.
        let raiz = v.raiz();
        ex(&mut v, "desenlazar", |v| v.desenlazar(raiz, b"comprimible.txt"))?;
        let o = ex(&mut v, "crear", |v| v.crear(raiz, b"otro.txt", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, o, 0, b"otro\n")?;
        let generacion = v.generacion();
        ex(&mut v, "sincronizar la raíz", |v| v.sincronizar_nodo(raiz))?;
        exigir(v.generacion() == generacion, || String::from("sincronizar la raíz confirmó"))?;
        let bytes = v.abandonar().remove(0).en_datos();
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(v.buscar(v.raiz(), b"comprimible.txt").is_err(), || String::from("comprimible.txt volvió"))?;
        exigir(leer_ruta(&mut v, "otro.txt")? == b"otro\n", || String::from("otro.txt"))?;
        exigir(leer_ruta(&mut v, "nuevo/movido.txt")? == b"chico\n", || String::from("nuevo/movido.txt tras la segunda vez"))?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "sincronizar un directorio no confirma; tras el corte quedan sus entradas nuevas, lo movido y lo quitado",
            "dos cortes",
        ))
    });
}

/// Perfiles y aparatos: agregar un aparato, convertir a RAID1, no poder
/// quitar uno en RAID1, volver a single/DUP, quitar el principal y achicar
/// el que queda.
fn perfiles_y_aparatos(informe: &mut Informe, imgs: &[Img]) {
    informe.probar_con("btrfs: conversión de perfiles, agregar, quitar y achicar aparatos", |detalle| {
        let mut v = montar_varios(vec![disperso(imgs, "principal.img")?], OpcionesMontaje::LECTURA_ESCRITURA)?;
        let raiz = v.raiz();
        let f = ex(&mut v, "crear", |v| v.crear(raiz, b"perfiles.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)))?;
        escribir_todo(&mut v, f, 0, &patron(2_000_000, 51))?;
        let comprobar = |v: &mut Volumen<Disperso>| -> Result<(), Falla> {
            exigir(leer_ruta(v, "perfiles.bin")? == patron(2_000_000, 51), || String::from("perfiles.bin"))?;
            exigir(leer_ruta(v, "grande.bin")? == grande(), || String::from("grande.bin"))?;
            exigir(leer_ruta(v, "sub/dentro.txt")? == DENTRO, || String::from("sub/dentro.txt"))?;
            Ok(())
        };
        let nuevo = Disperso { bloques: BTreeMap::new(), cantidad: (128 * 1024 * 1024 / BLOQUE_DISPERSO) as u64 };
        let id = match v.agregar_aparato(nuevo) {
            Ok(id) => id,
            Err(r) => return Err(Falla::texto(format!("agregar: {} — {}", r.error, r.motivo))),
        };
        exigir(v.aparatos().len() == 2 && id == 2, || format!("aparatos {:?}", v.aparatos()))?;
        let fallo = |f: btrfs::FalloBalance| Falla::texto(format!("{} — {}", f.error, f.motivo));
        v.convertir_perfiles(Some(Perfil::Raid1), Some(Perfil::Raid1), Some(Perfil::Raid1)).map_err(fallo)?;
        for g in v.grupos() {
            detalle.push(format!("tras RAID1: grupo {:#x}: {} {} de {} bytes", g.inicio, g.tipo, g.perfil, g.largo));
        }
        exigir(v.grupos().iter().all(|g| g.perfil == "RAID1"), || String::from("quedaron grupos que no son RAID1"))?;
        comprobar(&mut v)?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar_varios(v.en_aparatos(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        comprobar(&mut v)?;
        match v.quitar_aparato(1) {
            Err(f) => {
                exigir(f.motivo.contains("RAID1"), || format!("el motivo no dice el perfil: {}", f.motivo))?;
                detalle.push(format!("quitar en RAID1: {}", f.motivo));
            }
            Ok(_) => return Err(Falla::texto("quitó un aparato de un RAID1 de dos")),
        }
        v.convertir_perfiles(Some(Perfil::Single), Some(Perfil::Dup), Some(Perfil::Dup)).map_err(fallo)?;
        let (mut quitado, inf) = v.quitar_aparato(1).map_err(fallo)?;
        detalle.push(format!("quitar el aparato 1 reubicó {} grupos", inf.grupos));
        exigir(!btrfs::reconocer(&mut quitado), || String::from("el aparato quitado sigue teniendo superbloque"))?;
        exigir(v.aparatos_presentes() == vec![2] && v.aparatos().len() == 1, || format!("aparatos {:?}", v.aparatos()))?;
        comprobar(&mut v)?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let cien = 100 * 1024 * 1024;
        v.cambiar_tamano_aparato(2, cien).map_err(fallo)?;
        exigir(v.aparatos()[0].total == cien, || format!("aparatos {:?}", v.aparatos()))?;
        comprobar(&mut v)?;
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        let mut v = montar_varios(v.en_aparatos(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(!v.solo_lectura(), || format!("quedó de solo lectura: {}", v.motivo_solo_lectura().unwrap_or("")))?;
        comprobar(&mut v)?;
        let (inc, _) = v.caracteristicas();
        let r = revisar(&mut v, detalle)?;
        detalle.push(r);
        Ok(dice(
            "agrega un aparato, convierte a RAID1, no quita en RAID1, vuelve a single/DUP, quita el principal y achica el otro",
            format!("incompatibles {:#x}, aparato 2 de {} bytes", inc, cien),
        ))
    });
}
