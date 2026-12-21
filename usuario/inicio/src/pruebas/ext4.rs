//! El sistema de archivos ext2/ext3/ext4 (`usuario/ext4`) sobre discos en
//! memoria.
//!
//! `construir.sh` genera con e2fsprogs tres imágenes con archivos conocidos y
//! las mete al paquete de arranque:
//!
//! - `EXT4.IMG`: ext4 como lo deja `mkfs.ext4` (extents, `metadata_csum`, 64
//!   bits, `flex_bg`, `orphan_file`, diario) con un archivo grande, uno con
//!   huecos (árbol de extents de dos niveles), un directorio con 200 entradas
//!   indexado por hash, enlaces simbólicos corto y largo, un enlace duro y
//!   atributos extendidos.
//! - `EXT3.IMG`: ext3 con nodos de 128 bytes y mapa de bloques clásico, con un
//!   archivo con huecos que llega al triple indirecto.
//! - `EXT4J.IMG`: ext4 con un diario con transacciones pendientes (una con un
//!   bloque que otra revoca).
//!
//! Cada imagen se copia del objeto de memoria de solo lectura del paquete a
//! memoria propia y se monta como `DiscoMemoria`: ningún disco ni aparato de
//! almacenamiento real se toca. Después de las pruebas de
//! lectura se escribe, se desmonta, se vuelve a montar y se comprueba que todo
//! persistió; `comprobar` cuenta los bloques de cada dueño contra los mapas de
//! bits después de cada fase. Una prueba aparte corta la escritura (como un
//! corte de luz) en decenas de puntos y comprueba que el diario deja el
//! volumen consistente.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use biblioteca as nv;
use comun::archivos::*;
use comun::bloques::{AparatoBloques, DiscoMemoria, ErrorBloques};
use nv::Inicio;

use crate::informe::{Falla, Informe, dice, exigir};

type Disco = DiscoMemoria<Vec<u8>>;
type Vol = ext4::Volumen<Disco>;

const LEEME: &[u8] = b"Nuvarok: volumen ext4 de prueba.\n";
const DOCS: usize = 200;
const ISLAS: usize = 400;
const TAM_DISPERSO: u64 = 1_300_000;

// ---------------------------------------------------------------------------
// Utilidades
// ---------------------------------------------------------------------------

fn e<T>(r: Result<T, ErrorArchivos>, que: &str) -> Result<T, Falla> {
    r.map_err(|er| Falla::texto(format!("{}: {}", que, er)))
}

fn espera<T>(r: Result<T, ErrorArchivos>, esperado: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(er) if er == esperado => Ok(()),
        Err(er) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado.nombre(), er))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado.nombre()))),
    }
}

fn es_corrupto<T>(r: Result<T, ErrorArchivos>, que: &str) -> Result<String, Falla> {
    match r {
        Err(ErrorArchivos::Corrupto { texto, numero }) => Ok(format!("{} ({:#x})", texto, numero)),
        Err(er) => Err(Falla::texto(format!("{}: se esperaba un volumen dañado y llegó «{}»", que, er))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba un volumen dañado y salió bien", que))),
    }
}

fn patron(largo: usize, semilla: usize) -> Vec<u8> {
    (0..largo).map(|i| (i.wrapping_mul(31).wrapping_add(semilla) ^ (i >> 7)) as u8).collect()
}

fn lineas_conocidas() -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..2000 {
        v.extend_from_slice(format!("linea {:05}\n", i).as_bytes());
    }
    v
}

fn grande_conocido() -> Vec<u8> {
    let mut v = Vec::with_capacity(60_001 * 22);
    for i in 0..=60_000 {
        v.extend_from_slice(format!("bloque grande {:07}\n", i).as_bytes());
    }
    v
}

fn cargar(inicio: &Inicio, nombre: &str) -> Result<Vec<u8>, Falla> {
    let m = inicio
        .programas()
        .find(|(n, _)| *n == nombre)
        .map(|(_, m)| m)
        .ok_or_else(|| Falla::con_error(format!("{} no vino en el paquete de arranque", nombre), nv::Error::NoEncontrado))?;
    let tamano = m.tamano().map_err(|er| Falla::con_error("MemoriaTamano", er))? as usize;
    let mut bytes = vec![0u8; tamano - tamano % 512];
    m.leer(0, &mut bytes).map_err(|er| Falla::con_error("MemoriaLeer", er))?;
    Ok(bytes)
}

fn disco_de(bytes: Vec<u8>) -> Result<Disco, Falla> {
    DiscoMemoria::nuevo(bytes, 512).ok_or_else(|| Falla::texto("la imagen no mide un múltiplo de 512 bytes"))
}

fn montar(bytes: Vec<u8>, opciones: OpcionesMontaje) -> Result<Vol, Falla> {
    let mut disco = disco_de(bytes)?;
    exigir(ext4::reconocer(&mut disco), || String::from("reconocer no reconoce una imagen ext4"))?;
    ext4::montar(disco, opciones).map_err(|er| Falla::texto(format!("montar: {}", er)))
}

/// Desmonta y devuelve los bytes del disco.
fn desmontar(v: Vol) -> Result<Vec<u8>, Falla> {
    let (disco, r) = v.desmontar();
    r.map_err(|er| Falla::texto(format!("desmontar: {}", er)))?;
    Ok(disco.en_datos())
}

fn detalle_de<B: AparatoBloques>(v: &ext4::Volumen<B>, mut f: Falla) -> Falla {
    if let Some(d) = v.detalle_dano() {
        f = Falla::texto(format!("{} [detalle: {}]", f, d));
    }
    f
}

fn sana(v: &mut Vol, que: &str, detalle: &mut Vec<String>) -> Result<ext4::Comprobacion, Falla> {
    let c = v.comprobar().map_err(|er| detalle_de(v, Falla::texto(format!("{}: comprobar: {}", que, er))))?;
    detalle.push(format!(
        "{}: {} bloques y {} nodos en uso",
        que, c.bloques_usados, c.nodos_usados
    ));
    if !c.sana() {
        let mut t = format!(
            "{}: el volumen no cuadra: {} bloques perdidos, {} usados sin marcar, {} compartidos, {} cuentas mal, {} nodos mal",
            que, c.bloques_perdidos, c.bloques_sin_marcar, c.bloques_compartidos, c.cuentas_mal, c.nodos_mal
        );
        for x in &c.ejemplos {
            t.push_str("; ");
            t.push_str(x);
        }
        return Err(Falla::texto(t));
    }
    Ok(c)
}

fn libres(v: &mut dyn SistemaArchivos) -> Result<u64, Falla> {
    Ok(e(v.info_volumen(), "info_volumen")?.bloques_libres)
}

fn ruta(v: &mut dyn SistemaArchivos, camino: &str) -> Result<Nodo, Falla> {
    let mut actual = v.raiz();
    for parte in camino.split('/').filter(|p| !p.is_empty()) {
        actual = e(v.buscar(actual, parte.as_bytes()), &format!("buscar «{}» en «{}»", parte, camino))?;
    }
    Ok(actual)
}

fn leer_todo(v: &mut dyn SistemaArchivos, nodo: Nodo) -> Result<Vec<u8>, Falla> {
    let a = e(v.atributos(nodo), "atributos")?;
    let mut salida = vec![0u8; a.tamano as usize];
    let mut hecho = 0usize;
    while hecho < salida.len() {
        let n = e(v.leer(nodo, hecho as u64, &mut salida[hecho..]), "leer")?;
        if n == 0 {
            return Err(Falla::texto(format!("leer devolvió 0 en {} de {} bytes", hecho, salida.len())));
        }
        hecho += n;
    }
    Ok(salida)
}

fn escribir_en(v: &mut dyn SistemaArchivos, nodo: Nodo, pos: u64, datos: &[u8]) -> Result<(), Falla> {
    let mut hecho = 0usize;
    while hecho < datos.len() {
        let fin = (hecho + 60_000).min(datos.len());
        let n = e(v.escribir(nodo, pos + hecho as u64, &datos[hecho..fin]), "escribir")?;
        if n == 0 {
            return Err(Falla::texto("escribir devolvió 0"));
        }
        hecho += n;
    }
    Ok(())
}

fn nuevo_archivo(v: &mut dyn SistemaArchivos, dir: Nodo, nombre: &str) -> Result<Nodo, Falla> {
    e(v.crear(dir, nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 1000, 1000)), &format!("crear «{}»", nombre))
}

fn nuevo_dir(v: &mut dyn SistemaArchivos, dir: Nodo, nombre: &str) -> Result<Nodo, Falla> {
    e(v.crear(dir, nombre.as_bytes(), &NodoNuevo::directorio(Permisos(0o755), 1000, 1000)), &format!("crear directorio «{}»", nombre))
}

fn con_contenido(v: &mut dyn SistemaArchivos, dir: Nodo, nombre: &str, datos: &[u8]) -> Result<Nodo, Falla> {
    let n = nuevo_archivo(v, dir, nombre)?;
    escribir_en(v, n, 0, datos)?;
    Ok(n)
}

/// Todas las entradas de un directorio, leídas de a `lote` para ejercitar la
/// reanudación por posición.
fn entradas(v: &mut dyn SistemaArchivos, dir: Nodo, lote: usize) -> Result<Vec<(String, Nodo, TipoNodo)>, Falla> {
    let mut posicion = 0u64;
    let mut salida: Vec<(String, Nodo, TipoNodo)> = Vec::new();
    for _ in 0..200_000 {
        let mut tomadas: Vec<(String, Nodo, TipoNodo)> = Vec::new();
        let r = e(
            v.leer_directorio(dir, posicion, &mut |en| {
                if tomadas.len() >= lote {
                    return false;
                }
                tomadas.push((String::from_utf8_lossy(en.nombre).into_owned(), en.nodo, en.tipo));
                true
            }),
            "leer_directorio",
        )?;
        exigir(r.entregadas as usize == tomadas.len(), || {
            format!("leer_directorio dijo {} entregadas y fueron {}", r.entregadas, tomadas.len())
        })?;
        salida.extend(tomadas);
        if r.termino {
            return Ok(salida);
        }
        posicion = r.siguiente;
    }
    Err(Falla::texto("leer_directorio no termina"))
}

fn nombres_de(lista: &[(String, Nodo, TipoNodo)]) -> Vec<&str> {
    lista.iter().map(|x| x.0.as_str()).collect()
}

fn reloj(v: &mut dyn SistemaArchivos, paso: i64) {
    v.poner_hora(Tiempo::nuevo(1_800_000_000 + paso, 123_456_789));
}

fn crc32c(mut c: u32, datos: &[u8]) -> u32 {
    for &b in datos {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0x82F6_3B78 } else { c >> 1 };
        }
    }
    c
}

fn l32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Arregla la suma del superbloque después de cambiarle algo a mano.
fn arreglar_suma_superbloque(bytes: &mut [u8]) {
    let c = crc32c(0xFFFF_FFFF, &bytes[1024..1024 + 0x3FC]);
    bytes[1024 + 0x3FC..1024 + 0x400].copy_from_slice(&c.to_le_bytes());
}

fn huella(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ---------------------------------------------------------------------------
// Punto de entrada
// ---------------------------------------------------------------------------

pub fn ejecutar(informe: &mut Informe, inicio: &Inicio) {
    ext4_completo(informe, inicio);
    ext3(informe, inicio);
    diario_pendiente(informe, inicio);
    cortes_de_luz(informe, inicio);
    volumenes_danados(informe, inicio);
}

fn volumen<'a>(v: &'a mut Option<Vol>) -> Result<&'a mut Vol, Falla> {
    v.as_mut().ok_or_else(|| Falla::texto("el volumen no quedó montado en una prueba anterior"))
}

// ---------------------------------------------------------------------------
// ext4
// ---------------------------------------------------------------------------

fn ext4_completo(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("sistema de archivos ext4 (EXT4.IMG en un disco en memoria)");
    let mut original: Vec<u8> = Vec::new();
    let mut vol: Option<Vol> = None;
    // Lo que se crea y debe persistir al desmontar y volver a montar.
    let mut esperados: Vec<(String, Vec<u8>)> = Vec::new();
    let mut ausentes: Vec<String> = Vec::new();

    informe.probar_con("ext4: reconocer y montar", |detalle| {
        original = cargar(inicio, "ext4.img")?;
        let mut vacio = disco_de(vec![0u8; 1 << 20])?;
        exigir(!ext4::reconocer(&mut vacio), || String::from("reconocer dijo que un disco en ceros es ext4"))?;
        exigir(
            original.iter().filter(|&&b| b != 0).count() > 0,
            || String::from("la imagen está vacía"),
        )?;
        let mut v = montar(original.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 0);
        let info = e(v.info_volumen(), "info_volumen")?;
        detalle.push(format!(
            "{} de {} bloques de {} bytes, {} libres; {} nodos, {} libres; etiqueta {:?}",
            info.formato,
            info.bloques_totales,
            info.tamano_bloque,
            info.bloques_libres,
            info.nodos_totales,
            info.nodos_libres,
            info.etiqueta.and_then(|x| x.como_texto().map(|s| s.to_string()))
        ));
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        exigir(info.formato == "ext4", || format!("formato «{}»", info.formato))?;
        exigir(info.tamano_bloque == 1024 && info.bloques_totales == 8192, || String::from("geometría inesperada"))?;
        exigir(!info.solo_lectura && !v.solo_lectura(), || {
            format!("montó de solo lectura: {:?}", v.motivo_solo_lectura())
        })?;
        exigir(info.nombre_maximo == 255, || format!("nombre máximo {}", info.nombre_maximo))?;
        exigir(
            info.etiqueta.and_then(|x| x.como_texto().map(|s| s.to_string())).as_deref() == Some("NUVAROK"),
            || String::from("la etiqueta no es NUVAROK"),
        )?;
        exigir(v.tiene_diario() && v.tiene_sumas(), || String::from("debía tener diario y metadata_csum"))?;
        let c = v.capacidades();
        exigir(
            c.contiene(Capacidades::HUECOS)
                && c.contiene(Capacidades::ENLACES_DUROS)
                && c.contiene(Capacidades::REGISTRO)
                && c.contiene(Capacidades::RENOMBRAR_ATOMICO)
                && c.contiene(Capacidades::MAYUSCULAS)
                && c.contiene(Capacidades::TIEMPO_CREACION),
            || format!("capacidades {:?}", c),
        )?;
        sana(&mut v, "recién montado", detalle)?;
        vol = Some(v);
        Ok(dice("reconoce, monta con diario y comprueba las cuentas", format!("{} ext4 sano", info.nodos_totales - info.nodos_libres)))
    });

    informe.probar_con("ext4: leer los archivos conocidos", |detalle| {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        let leeme = ruta(v, "/leeme.txt")?;
        exigir(leer_todo(v, leeme)? == LEEME, || String::from("leeme.txt dice otra cosa"))?;
        let duro = ruta(v, "/duro.txt")?;
        exigir(duro == leeme, || format!("duro.txt es el nodo {} y leeme.txt el {}", duro, leeme))?;
        let a = e(v.atributos(leeme), "atributos de leeme.txt")?;
        exigir(a.enlaces == 2 && a.tipo == TipoNodo::Archivo && a.tamano == LEEME.len() as u64, || format!("leeme.txt: {:?}", a))?;
        exigir(a.creacion.segundos > 0, || String::from("leeme.txt no trae tiempo de creación"))?;
        let lineas = lineas_conocidas();
        let n = ruta(v, "/lineas.txt")?;
        exigir(leer_todo(v, n)? == lineas, || String::from("lineas.txt distinto"))?;
        let mut trozo = [0u8; 100];
        let leidos = e(v.leer(n, 12_000, &mut trozo), "leer lineas.txt desde 12000")?;
        exigir(leidos == 100 && trozo[..] == lineas[12_000..12_100], || String::from("lectura desde 12000 distinta"))?;
        exigir(e(v.leer(n, lineas.len() as u64, &mut trozo), "leer al final")? == 0, || String::from("leer en el final devolvió datos"))?;
        let g = ruta(v, "/grande.bin")?;
        let esperado = grande_conocido();
        let leido = leer_todo(v, g)?;
        exigir(leido == esperado, || {
            let p = leido.iter().zip(esperado.iter()).position(|(a, b)| a != b);
            format!("grande.bin: {} bytes leídos de {}, primera diferencia en {:?}", leido.len(), esperado.len(), p)
        })?;
        let d = v.diagnosticar(g).map_err(|er| Falla::texto(format!("diagnosticar: {}", er)))?;
        detalle.push(format!("grande.bin: {:?}", d));
        let vacio = ruta(v, "/vacio.dat")?;
        let av = e(v.atributos(vacio), "atributos de vacio.dat")?;
        exigir(av.tamano == 0 && av.bloques == 0, || format!("vacio.dat: {:?}", av))?;
        // Atributos extendidos.
        let x = v.leer_atributo_extendido(leeme as u32, b"user.nuvarok").map_err(|er| Falla::texto(format!("xattr: {}", er)))?;
        exigir(x.as_deref() == Some(&b"valor-corto"[..]), || format!("user.nuvarok = {:?}", x))?;
        let x = v.leer_atributo_extendido(n as u32, b"user.grande").map_err(|er| Falla::texto(format!("xattr: {}", er)))?;
        exigir(x.as_deref() == Some(&[b'x'; 300][..]), || format!("user.grande = {:?} bytes", x.as_ref().map(|y| y.len())))?;
        let lista = v.listar_atributos_extendidos(leeme as u32).map_err(|er| Falla::texto(format!("xattr: {}", er)))?;
        exigir(lista.iter().any(|n| n == b"user.nuvarok"), || String::from("no figura user.nuvarok"))?;
        let _ = raiz;
        Ok(dice(
            "leeme.txt y su enlace duro, lineas.txt, grande.bin entero, vacio.dat y dos atributos extendidos",
            format!("{} bytes de grande.bin iguales", leido.len()),
        ))
    });

    informe.probar("ext4: enlaces simbólicos corto y largo", || {
        let v = volumen(&mut vol)?;
        let corto = ruta(v, "/corto")?;
        let largo = ruta(v, "/largo")?;
        let mut b = [0u8; 300];
        let n = e(v.leer_simbolico(corto, &mut b), "leer_simbolico corto")?;
        exigir(&b[..n] == b"leeme.txt", || format!("corto → {:?}", String::from_utf8_lossy(&b[..n])))?;
        let mut esperado = String::new();
        for _ in 0..30 {
            esperado.push_str("sub/");
        }
        esperado.push_str("destino-muy-lejano.txt");
        let n = e(v.leer_simbolico(largo, &mut b), "leer_simbolico largo")?;
        exigir(n == esperado.len() && &b[..n] == esperado.as_bytes(), || format!("largo → {:?}", String::from_utf8_lossy(&b[..n.min(300)])))?;
        // Con un búfer chico devuelve el largo total.
        let mut chico = [0u8; 10];
        let n = e(v.leer_simbolico(largo, &mut chico), "leer_simbolico con búfer chico")?;
        exigir(n == esperado.len() && &chico[..] == &esperado.as_bytes()[..10], || format!("devolvió {}", n))?;
        let dc = v.diagnosticar(corto).map_err(|er| Falla::texto(format!("{}", er)))?;
        let dl = v.diagnosticar(largo).map_err(|er| Falla::texto(format!("{}", er)))?;
        exigir(dc.simbolico_rapido && !dl.simbolico_rapido && dl.bloques > 0, || format!("corto {:?}, largo {:?}", dc, dl))?;
        let archivo = ruta(v, "/leeme.txt")?;
        espera(v.leer_simbolico(archivo, &mut b), ErrorArchivos::ArgumentoInvalido, "leer_simbolico de un archivo")?;
        let a = e(v.atributos(corto), "atributos del enlace")?;
        exigir(a.tipo == TipoNodo::EnlaceSimbolico && a.tamano == 9, || format!("{:?}", a))?;
        Ok(dice("un enlace de 9 bytes dentro del nodo y uno de 142 en un bloque", "los dos leen su destino"))
    });

    informe.probar_con("ext4: archivo con huecos (árbol de extents de dos niveles)", |detalle| {
        let v = volumen(&mut vol)?;
        let n = ruta(v, "/disperso.dat")?;
        let a = e(v.atributos(n), "atributos")?;
        exigir(a.tamano == TAM_DISPERSO, || format!("mide {}", a.tamano))?;
        let d = v.diagnosticar(n).map_err(|er| Falla::texto(format!("{}", er)))?;
        detalle.push(format!("{:?}", d));
        exigir(d.extents && d.profundidad == 2, || format!("se esperaba profundidad 2 y es {}", d.profundidad))?;
        exigir(a.bloques < TAM_DISPERSO / 512 / 2, || format!("ocupa {} sectores: no es un archivo con huecos", a.bloques))?;
        let todo = leer_todo(v, n)?;
        exigir(todo.len() as u64 == TAM_DISPERSO, || String::from("tamaño leído distinto"))?;
        let mut islas = 0;
        for i in 0..ISLAS {
            let o = i * 3072;
            let esperado = format!("isla {:04}", i);
            exigir(&todo[o..o + 9] == esperado.as_bytes(), || format!("la isla {} dice {:?}", i, String::from_utf8_lossy(&todo[o..o + 9])))?;
            exigir(todo[o + 9..o + 3072.min(todo.len() - o)].iter().all(|&b| b == 0), || format!("el hueco después de la isla {} no es cero", i))?;
            islas += 1;
        }
        exigir(todo[ISLAS * 3072 - 3072 + 3072..].iter().all(|&b| b == 0), || String::from("la cola no es cero"))?;
        Ok(dice("400 islas de 9 bytes entre huecos de ceros", format!("{} islas, {} sectores ocupados", islas, a.bloques)))
    });

    informe.probar_con("ext4: directorio con índice por hash (htree)", |detalle| {
        let v = volumen(&mut vol)?;
        let docs = ruta(v, "/docs")?;
        let d = v.diagnosticar(docs).map_err(|er| Falla::texto(format!("{}", er)))?;
        detalle.push(format!("{:?}", d));
        exigir(d.indexado, || String::from("/docs debía tener índice"))?;
        for lote in [1usize, 7, 1000] {
            let lista = entradas(v, docs, lote)?;
            let mut nombres: Vec<&str> = nombres_de(&lista);
            nombres.sort_unstable();
            nombres.dedup();
            exigir(lista.len() == DOCS + 2 && nombres.len() == DOCS + 2, || {
                format!("de a {}: {} entradas y {} distintas, se esperaban {}", lote, lista.len(), nombres.len(), DOCS + 2)
            })?;
        }
        let lista = entradas(v, docs, 13)?;
        exigir(lista[0].0 == "." && lista[1].0 == "..", || String::from("faltan «.» y «..» al comienzo"))?;
        for i in 1..=DOCS {
            let nombre = format!("archivo-con-nombre-bastante-largo-numero-{}.txt", i);
            let n = e(v.buscar(docs, nombre.as_bytes()), &format!("buscar {}", nombre))?;
            exigir(lista.iter().any(|x| x.1 == n && x.0 == nombre), || format!("{} no figura en el listado", nombre))?;
            let c = leer_todo(v, n)?;
            exigir(c == format!("archivo numero {}\n", i).as_bytes(), || format!("{} dice otra cosa", nombre))?;
        }
        espera(v.buscar(docs, b"archivo-que-no-existe.txt"), ErrorArchivos::NoExiste, "buscar lo que no existe en el índice")?;
        let punto = e(v.buscar(docs, b"."), "buscar «.»")?;
        let raiz = v.raiz();
        let dd = e(v.buscar(docs, b".."), "buscar «..»")?;
        exigir(punto == docs && dd == raiz, || format!(". → {}, .. → {}", punto, dd))?;
        let raiz_dd = e(v.buscar(raiz, b".."), "buscar «..» en la raíz")?;
        exigir(raiz_dd == raiz, || String::from("«..» de la raíz no es la raíz"))?;
        // La raíz.
        let lr = entradas(v, raiz, 4)?;
        let nombres = nombres_de(&lr);
        for esperado in ["leeme.txt", "duro.txt", "lineas.txt", "grande.bin", "disperso.dat", "vacio.dat", "corto", "largo", "docs", "sub", "lost+found"] {
            exigir(nombres.contains(&esperado), || format!("falta «{}» en la raíz", esperado))?;
        }
        Ok(dice("200 entradas en 1, 7 y 1000 por lectura, una por una por nombre", "sin repetidas ni faltantes"))
    });

    informe.probar("ext4: errores de nombres, tipos y nodos", || {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        let leeme = ruta(v, "/leeme.txt")?;
        let docs = ruta(v, "/docs")?;
        let nuevo = NodoNuevo::archivo(Permisos(0o644), 0, 0);
        espera(v.crear(raiz, b"a/b", &nuevo), ErrorArchivos::NombreInvalido, "crear con «/»")?;
        espera(v.crear(raiz, b".", &nuevo), ErrorArchivos::NombreInvalido, "crear «.»")?;
        espera(v.crear(raiz, b"", &nuevo), ErrorArchivos::NombreInvalido, "crear sin nombre")?;
        let largo = vec![b'n'; 256];
        espera(v.crear(raiz, &largo, &nuevo), ErrorArchivos::NombreLargo, "crear con 256 bytes")?;
        espera(v.crear(raiz, b"leeme.txt", &nuevo), ErrorArchivos::YaExiste, "crear lo que ya existe")?;
        espera(v.crear(leeme, b"x", &nuevo), ErrorArchivos::NoEsDirectorio, "crear dentro de un archivo")?;
        espera(v.buscar(leeme, b"x"), ErrorArchivos::NoEsDirectorio, "buscar dentro de un archivo")?;
        espera(v.leer_directorio(leeme, 0, &mut |_| true).map(|_| ()), ErrorArchivos::NoEsDirectorio, "leer un archivo como directorio")?;
        let mut b = [0u8; 4];
        espera(v.leer(docs, 0, &mut b), ErrorArchivos::EsDirectorio, "leer un directorio")?;
        espera(v.escribir(docs, 0, b"x"), ErrorArchivos::EsDirectorio, "escribir en un directorio")?;
        espera(v.truncar(docs, 0), ErrorArchivos::EsDirectorio, "truncar un directorio")?;
        espera(v.atributos(99_999), ErrorArchivos::NodoInvalido, "atributos de un nodo que no existe")?;
        espera(v.atributos(0), ErrorArchivos::NodoInvalido, "atributos del nodo 0")?;
        espera(v.atributos(8), ErrorArchivos::NodoInvalido, "atributos del nodo del diario")?;
        espera(v.enlazar(raiz, b"dir-duro", docs), ErrorArchivos::EsDirectorio, "enlace duro a un directorio")?;
        espera(v.desenlazar(raiz, b"docs").map(|_| ()), ErrorArchivos::EsDirectorio, "desenlazar un directorio")?;
        espera(v.quitar_directorio(raiz, b"docs").map(|_| ()), ErrorArchivos::DirectorioNoVacio, "quitar un directorio con entradas")?;
        espera(v.quitar_directorio(raiz, b"leeme.txt").map(|_| ()), ErrorArchivos::NoEsDirectorio, "quitar un archivo como directorio")?;
        espera(v.desenlazar(raiz, b"no-esta").map(|_| ()), ErrorArchivos::NoExiste, "desenlazar lo que no existe")?;
        espera(v.crear_simbolico(raiz, b"vacio", b"", 0, 0), ErrorArchivos::ArgumentoInvalido, "enlace simbólico sin destino")?;
        espera(v.crear_simbolico(raiz, b"enorme", &vec![b'z'; 5000], 0, 0), ErrorArchivos::EnlaceLargo, "enlace simbólico de 5000 bytes")?;
        let aparato = NodoNuevo { tipo: TipoNodo::AparatoBloques, permisos: Permisos(0o600), dueno: 0, grupo: 0, aparato: None };
        espera(v.crear(raiz, b"disp", &aparato), ErrorArchivos::ArgumentoInvalido, "aparato sin número")?;
        Ok(dice("nombres inválidos, largos y repetidos, tipos equivocados, nodos inexistentes", "todos con el error que manda el contrato"))
    });

    informe.probar_con("ext4: crear, escribir, sobrescribir, truncar", |detalle| {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        reloj(v, 10);
        let antes = libres(v)?;
        let dir = nuevo_dir(v, raiz, "trabajo")?;
        let a = e(v.atributos(dir), "atributos del directorio")?;
        let ar = e(v.atributos(raiz), "atributos de la raíz")?;
        exigir(a.enlaces == 2 && a.tipo == TipoNodo::Directorio, || format!("directorio nuevo: {:?}", a))?;
        exigir(e(v.buscar(dir, b".."), "..")? == raiz && e(v.buscar(dir, b"."), ".")? == dir, || String::from(". o .. mal"))?;
        let datos = patron(300_000, 1);
        let f = nuevo_archivo(v, dir, "datos.bin")?;
        escribir_en(v, f, 0, &datos)?;
        let mut esperado = datos.clone();
        exigir(leer_todo(v, f)? == esperado, || String::from("lo leído no es lo escrito"))?;
        let d = v.diagnosticar(f).map_err(|er| Falla::texto(format!("{}", er)))?;
        detalle.push(format!("300000 bytes: {:?}", d));
        // Sobrescribir en medio, cruzando límites de bloque.
        escribir_en(v, f, 100_001, &patron(5000, 9))?;
        esperado[100_001..105_001].copy_from_slice(&patron(5000, 9));
        // Escribir pasado el final deja ceros en el medio.
        escribir_en(v, f, 400_000, b"FINAL")?;
        esperado.resize(400_005, 0);
        esperado[400_000..].copy_from_slice(b"FINAL");
        let leido = leer_todo(v, f)?;
        exigir(leido == esperado, || {
            let p = leido.iter().zip(esperado.iter()).position(|(a, b)| a != b);
            format!("después de sobrescribir y de escribir con hueco: {} bytes, diferencia en {:?}", leido.len(), p)
        })?;
        let af = e(v.atributos(f), "atributos")?;
        exigir(af.tamano == 400_005, || format!("mide {}", af.tamano))?;
        exigir(af.bloques < (400_005 / 512), || format!("el hueco no ahorra bloques: {} sectores", af.bloques))?;
        exigir(af.modificacion.segundos == 1_800_000_010, || format!("modificación {:?}", af.modificacion))?;
        sana(v, "después de escribir", detalle)?;
        // Achicar.
        e(v.truncar(f, 150_001), "truncar a 150001")?;
        esperado.truncate(150_001);
        exigir(leer_todo(v, f)? == esperado, || String::from("después de achicar, el contenido cambió"))?;
        let libres_chico = libres(v)?;
        // Agrandar: lo nuevo lee ceros (también lo que antes estaba en la cola del último bloque).
        e(v.truncar(f, 200_000), "agrandar a 200000")?;
        esperado.resize(200_000, 0);
        let leido = leer_todo(v, f)?;
        exigir(leido == esperado, || String::from("después de agrandar, lo nuevo no lee ceros"))?;
        exigir(libres(v)? == libres_chico, || String::from("agrandar con huecos no debía gastar bloques"))?;
        // Escribir sobre el hueco reciente.
        escribir_en(v, f, 190_000, b"HUECO")?;
        esperado[190_000..190_005].copy_from_slice(b"HUECO");
        exigir(leer_todo(v, f)? == esperado, || String::from("escribir sobre el hueco falló"))?;
        sana(v, "después de achicar y agrandar", detalle)?;
        e(v.truncar(f, 0), "truncar a 0")?;
        exigir(leer_todo(v, f)?.is_empty(), || String::from("truncar a 0 dejó datos"))?;
        e(v.desenlazar(dir, b"datos.bin").and_then(|d| if d.quedo_huerfano() { v.liberar(d.nodo) } else { Ok(()) }), "borrar datos.bin")?;
        let ar2 = e(v.atributos(raiz), "atributos de la raíz")?;
        exigir(ar2.enlaces == ar.enlaces, || format!("la raíz tenía {} enlaces y ahora {}", ar.enlaces, ar2.enlaces))?;
        // Un archivo que sí queda.
        let persistente = patron(33_333, 5);
        con_contenido(v, dir, "queda.bin", &persistente)?;
        esperados.push((String::from("/trabajo/queda.bin"), persistente));
        let libres_despues = libres(v)?;
        sana(v, "al final", detalle)?;
        Ok(dice(
            "crear, escribir 300000 bytes, sobrescribir, escribir con hueco, achicar, agrandar y borrar",
            format!("{} bloques libres antes y {} después (queda un archivo de 33333 bytes)", antes, libres_despues),
        ))
    });

    informe.probar_con("ext4: renombrar, enlaces duros y reemplazos", |detalle| {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        reloj(v, 20);
        let dir = ruta(v, "/trabajo")?;
        let a = nuevo_dir(v, dir, "a")?;
        let b = nuevo_dir(v, dir, "b")?;
        let contenido = patron(5000, 3);
        let f = con_contenido(v, a, "uno.txt", &contenido)?;
        // Dentro del mismo directorio.
        e(v.renombrar(a, b"uno.txt", a, b"dos.txt"), "renombrar en el mismo directorio")?;
        espera(v.buscar(a, b"uno.txt"), ErrorArchivos::NoExiste, "el nombre viejo")?;
        exigir(e(v.buscar(a, b"dos.txt"), "dos.txt")? == f, || String::from("dos.txt es otro nodo"))?;
        // A otro directorio.
        e(v.renombrar(a, b"dos.txt", b, b"tres.txt"), "renombrar a otro directorio")?;
        exigir(e(v.buscar(b, b"tres.txt"), "tres.txt")? == f, || String::from("tres.txt es otro nodo"))?;
        // Mismo nodo: no hace nada.
        e(v.enlazar(b, b"otro-nombre", f), "enlace duro")?;
        exigir(e(v.atributos(f), "atributos")?.enlaces == 2, || String::from("debía tener 2 enlaces"))?;
        let r = e(v.renombrar(b, b"tres.txt", b, b"otro-nombre"), "renombrar entre dos nombres del mismo nodo")?;
        exigir(r.is_none(), || String::from("no debía devolver un desenlace"))?;
        exigir(e(v.buscar(b, b"tres.txt"), "tres.txt")? == f && e(v.buscar(b, b"otro-nombre"), "otro-nombre")? == f, || String::from("los dos nombres debían seguir"))?;
        // Reemplazar un archivo por otro: el reemplazado queda huérfano.
        let viejo = con_contenido(v, b, "viejo.txt", &patron(70_000, 4))?;
        let antes = libres(v)?;
        let r = e(v.renombrar(b, b"tres.txt", b, b"viejo.txt"), "reemplazar un archivo")?;
        let d = r.ok_or_else(|| Falla::texto("reemplazar debía devolver el desenlace del reemplazado"))?;
        exigir(d.nodo == viejo && d.quedo_huerfano(), || format!("desenlace {:?}", d))?;
        exigir(e(v.buscar(b, b"viejo.txt"), "viejo.txt")? == f, || String::from("viejo.txt no es ahora el nodo movido"))?;
        // El huérfano se sigue leyendo hasta que se libera.
        exigir(leer_todo(v, viejo)? == patron(70_000, 4), || String::from("el huérfano perdió el contenido"))?;
        exigir(libres(v)? == antes, || String::from("el huérfano no debía liberar bloques todavía"))?;
        e(v.liberar(viejo), "liberar el huérfano")?;
        exigir(libres(v)? > antes, || String::from("liberar no devolvió bloques"))?;
        espera(v.atributos(viejo), ErrorArchivos::NodoInvalido, "atributos de un nodo liberado")?;
        espera(v.liberar(viejo), ErrorArchivos::NodoInvalido, "liberar dos veces")?;
        e(v.desenlazar(b, b"otro-nombre").map(|_| ()), "quitar el segundo nombre")?;
        // Directorios.
        let sub = nuevo_dir(v, a, "sub")?;
        nuevo_dir(v, sub, "profundo")?;
        let enl_a = e(v.atributos(a), "atributos de a")?.enlaces;
        let enl_b = e(v.atributos(b), "atributos de b")?.enlaces;
        exigir(enl_a == 3, || format!("a debía tener 3 enlaces y tiene {}", enl_a))?;
        e(v.renombrar(a, b"sub", b, b"sub-movido"), "mover un directorio a otro padre")?;
        exigir(e(v.atributos(a), "a")?.enlaces == enl_a - 1 && e(v.atributos(b), "b")?.enlaces == enl_b + 1, || String::from("los enlaces de los padres no se corrigieron"))?;
        exigir(e(v.buscar(sub, b".."), "..")? == b, || String::from("«..» del directorio movido no apunta al padre nuevo"))?;
        espera(v.renombrar(dir, b"b", sub, b"adentro").map(|_| ()), ErrorArchivos::ArgumentoInvalido, "mover un directorio a un descendiente")?;
        espera(v.renombrar(b, b"sub-movido", dir, b"b").map(|_| ()), ErrorArchivos::DirectorioNoVacio, "reemplazar un directorio con entradas")?;
        espera(v.renombrar(b, b"sub-movido", b, b"viejo.txt").map(|_| ()), ErrorArchivos::NoEsDirectorio, "directorio sobre archivo")?;
        espera(v.renombrar(b, b"viejo.txt", b, b"sub-movido").map(|_| ()), ErrorArchivos::EsDirectorio, "archivo sobre directorio")?;
        let vacio = nuevo_dir(v, dir, "vacio")?;
        let r = e(v.renombrar(b, b"sub-movido", dir, b"vacio"), "reemplazar un directorio vacío")?;
        let d = r.ok_or_else(|| Falla::texto("faltó el desenlace del directorio vacío"))?;
        exigir(d.nodo == vacio && d.quedo_huerfano(), || format!("desenlace {:?}", d))?;
        e(v.liberar(vacio), "liberar el directorio reemplazado")?;
        exigir(e(v.buscar(dir, b"vacio"), "vacio")? == sub, || String::from("«vacio» debía ser el directorio movido"))?;
        // Borrar un directorio con contenido, de abajo hacia arriba.
        e(v.quitar_directorio(sub, b"profundo").and_then(|d| v.liberar(d.nodo)), "quitar profundo")?;
        e(v.quitar_directorio(dir, b"vacio").and_then(|d| v.liberar(d.nodo)), "quitar el directorio movido")?;
        e(v.desenlazar(b, b"viejo.txt").and_then(|d| v.liberar(d.nodo)), "borrar viejo.txt")?;
        e(v.quitar_directorio(dir, b"a").and_then(|d| v.liberar(d.nodo)), "quitar a")?;
        e(v.quitar_directorio(dir, b"b").and_then(|d| v.liberar(d.nodo)), "quitar b")?;
        // Enlace simbólico nuevo (corto y largo) y aparato.
        e(v.crear_simbolico(dir, b"sim-corto", b"queda.bin", 1000, 1000), "crear simbólico corto")?;
        let destino = vec![b'q'; 500];
        let sl = e(v.crear_simbolico(dir, b"sim-largo", &destino, 1000, 1000), "crear simbólico largo")?;
        let mut leido = [0u8; 600];
        let n = e(v.leer_simbolico(sl, &mut leido), "leer el simbólico largo")?;
        exigir(n == 500 && leido[..500] == destino[..], || String::from("el simbólico largo no volvió igual"))?;
        let nodo_aparato = NodoNuevo { tipo: TipoNodo::AparatoCaracteres, permisos: Permisos(0o660), dueno: 0, grupo: 5, aparato: Some(Aparato { mayor: 4, menor: 300 }) };
        let ap = e(v.crear(dir, b"tty-grande", &nodo_aparato), "crear aparato")?;
        let aa = e(v.atributos(ap), "atributos del aparato")?;
        exigir(aa.aparato == Some(Aparato { mayor: 4, menor: 300 }) && aa.tipo == TipoNodo::AparatoCaracteres, || format!("{:?}", aa))?;
        let tuberia = NodoNuevo { tipo: TipoNodo::Tuberia, permisos: Permisos(0o600), dueno: 0, grupo: 0, aparato: None };
        let tb = e(v.crear(dir, b"tuberia", &tuberia), "crear tubería")?;
        exigir(e(v.atributos(tb), "tubería")?.tipo == TipoNodo::Tuberia, || String::from("tipo de la tubería"))?;
        esperados.push((String::from("/trabajo/sim-corto"), Vec::new()));
        ausentes.push(String::from("/trabajo/a"));
        ausentes.push(String::from("/trabajo/b"));
        sana(v, "después de renombrar y enlazar", detalle)?;
        let _ = raiz;
        Ok(dice(
            "renombrar (mismo directorio, otro, reemplazo, dos nombres del mismo nodo, directorio movido o reemplazado), enlaces duros, simbólicos, aparato y tubería",
            "todo cuadra con las cuentas",
        ))
    });

    informe.probar_con("ext4: nodo desenlazado y todavía abierto", |detalle| {
        let v = volumen(&mut vol)?;
        reloj(v, 30);
        let dir = ruta(v, "/trabajo")?;
        let antes = libres(v)?;
        let datos = patron(120_000, 8);
        let f = con_contenido(v, dir, "efimero.bin", &datos)?;
        let d = e(v.desenlazar(dir, b"efimero.bin"), "desenlazar")?;
        exigir(d.nodo == f && d.enlaces_restantes == 0 && d.quedo_huerfano(), || format!("{:?}", d))?;
        espera(v.buscar(dir, b"efimero.bin"), ErrorArchivos::NoExiste, "buscar el nombre quitado")?;
        let a = e(v.atributos(f), "atributos del huérfano")?;
        exigir(a.enlaces == 0 && a.tamano == 120_000, || format!("{:?}", a))?;
        exigir(leer_todo(v, f)? == datos, || String::from("el huérfano perdió su contenido"))?;
        // Se puede seguir escribiendo en él.
        escribir_en(v, f, 120_000, b"mas")?;
        sana(v, "con el huérfano conservado", detalle)?;
        // Un enlace duro lo revive.
        e(v.enlazar(dir, b"revivido.bin", f), "enlazar el huérfano")?;
        exigir(e(v.atributos(f), "atributos")?.enlaces == 1, || String::from("debía volver a tener 1 enlace"))?;
        espera(v.liberar(f), ErrorArchivos::NodoInvalido, "liberar lo que ya tiene nombre")?;
        let d = e(v.desenlazar(dir, b"revivido.bin"), "desenlazar otra vez")?;
        e(v.liberar(d.nodo), "liberar")?;
        let despues = libres(v)?;
        exigir(despues == antes, || format!("había {} bloques libres y quedaron {}", antes, despues))?;
        // Otro que se deja sin liberar: el próximo montaje lo recoge.
        let f2 = con_contenido(v, dir, "abandonado.bin", &patron(50_000, 2))?;
        let d = e(v.desenlazar(dir, b"abandonado.bin"), "desenlazar el que se abandona")?;
        exigir(d.nodo == f2 && d.quedo_huerfano(), || String::from("no quedó huérfano"))?;
        ausentes.push(String::from("/trabajo/abandonado.bin"));
        sana(v, "con el huérfano abandonado", detalle)?;
        Ok(dice("desenlazar, seguir leyendo y escribiendo, revivir con un enlace duro y liberar", format!("{} bloques libres antes y después", antes)))
    });

    informe.probar_con("ext4: directorio grande (hojas e índice que se dividen)", |detalle| {
        let v = volumen(&mut vol)?;
        reloj(v, 40);
        let raiz = v.raiz();
        let dir = nuevo_dir(v, raiz, "muchos")?;
        let ancla = con_contenido(v, dir, "ancla", b"ancla")?;
        let cantidad = 1500usize;
        let nombre = |i: usize| format!("entrada-numero-{:05}-con-un-nombre-largo-para-llenar.dat", i);
        let mut indexado_en = None;
        for i in 0..cantidad {
            e(v.enlazar(dir, nombre(i).as_bytes(), ancla), &format!("enlazar {}", i))?;
            if indexado_en.is_none() {
                if v.diagnosticar(dir).map(|d| d.indexado).unwrap_or(false) {
                    indexado_en = Some(i);
                }
            }
        }
        let d = v.diagnosticar(dir).map_err(|er| Falla::texto(format!("{}", er)))?;
        detalle.push(format!("{:?}; se indexó al agregar la entrada {:?}", d, indexado_en));
        exigir(d.indexado && indexado_en.is_some(), || String::from("el directorio debía haberse convertido en índice"))?;
        exigir(e(v.atributos(ancla), "ancla")?.enlaces == cantidad as u32 + 1, || String::from("la cuenta de enlaces del ancla no cuadra"))?;
        sana(v, "con 1500 entradas", detalle)?;
        for lote in [5usize, 100_000] {
            let lista = entradas(v, dir, lote)?;
            let mut n = nombres_de(&lista);
            n.sort_unstable();
            n.dedup();
            exigir(lista.len() == cantidad + 3 && n.len() == cantidad + 3, || {
                format!("de a {}: {} entradas y {} distintas de {}", lote, lista.len(), n.len(), cantidad + 3)
            })?;
        }
        for i in (0..cantidad).step_by(7) {
            exigir(e(v.buscar(dir, nombre(i).as_bytes()), "buscar")? == ancla, || format!("{} no apunta al ancla", i))?;
        }
        // Borrar la mitad mientras se lee: la lectura no repite ni salta lo que no cambió.
        let mut vistos: Vec<String> = Vec::new();
        let mut posicion = 0u64;
        let mut borrados: Vec<usize> = Vec::new();
        let mut siguiente_a_borrar = 0usize;
        loop {
            let mut tomadas: Vec<String> = Vec::new();
            let r = e(
                v.leer_directorio(dir, posicion, &mut |en| {
                    if tomadas.len() >= 40 {
                        return false;
                    }
                    tomadas.push(String::from_utf8_lossy(en.nombre).into_owned());
                    true
                }),
                "leer_directorio",
            )?;
            vistos.extend(tomadas);
            // Entre una lectura y la siguiente se borran entradas ya leídas.
            for _ in 0..20 {
                if siguiente_a_borrar < cantidad && siguiente_a_borrar % 2 == 0 {
                    let n = nombre(siguiente_a_borrar);
                    if vistos.contains(&n) {
                        e(v.desenlazar(dir, n.as_bytes()).map(|_| ()), "desenlazar durante la lectura")?;
                        borrados.push(siguiente_a_borrar);
                    }
                }
                siguiente_a_borrar += 1;
            }
            if r.termino {
                break;
            }
            posicion = r.siguiente;
        }
        let mut ordenados = vistos.clone();
        ordenados.sort_unstable();
        ordenados.dedup();
        exigir(ordenados.len() == vistos.len(), || format!("la lectura repitió {} entradas", vistos.len() - ordenados.len()))?;
        exigir(vistos.len() >= cantidad + 3, || format!("la lectura vio {} entradas de {}", vistos.len(), cantidad + 3))?;
        detalle.push(format!("se borraron {} entradas mientras se leía", borrados.len()));
        // Terminar de borrar todo menos las que quedan.
        for i in 0..cantidad {
            if i % 3 != 0 {
                let _ = v.desenlazar(dir, nombre(i).as_bytes());
            }
        }
        let lista = entradas(v, dir, 64)?;
        let esperadas = (0..cantidad).filter(|i| i % 3 == 0).count() + 3;
        exigir(lista.len() == esperadas, || format!("quedan {} entradas y se esperaban {}", lista.len(), esperadas))?;
        for i in 0..cantidad {
            let r = v.buscar(dir, nombre(i).as_bytes());
            if i % 3 == 0 {
                exigir(r == Ok(ancla), || format!("la entrada {} debía seguir y dio {:?}", i, r))?;
            } else {
                exigir(r == Err(ErrorArchivos::NoExiste), || format!("la entrada {} debía haberse ido y dio {:?}", i, r))?;
            }
        }
        // Se vuelve a llenar con nombres nuevos que reusan los huecos.
        for i in cantidad..cantidad + 300 {
            e(v.enlazar(dir, nombre(i).as_bytes(), ancla), "enlazar de nuevo")?;
        }
        exigir(e(v.atributos(ancla), "ancla")?.enlaces == (esperadas - 3 + 300 + 1) as u32, || String::from("la cuenta del ancla no cuadra al final"))?;
        sana(v, "después de borrar y volver a llenar", detalle)?;
        esperados.push((String::from("/muchos/ancla"), b"ancla".to_vec()));
        esperados.push((format!("/muchos/{}", nombre(0)), b"ancla".to_vec()));
        esperados.push((format!("/muchos/{}", nombre(cantidad + 299)), b"ancla".to_vec()));
        ausentes.push(format!("/muchos/{}", nombre(1)));
        Ok(dice(
            "1500 entradas que obligan a dividir hojas y el índice, lectura mientras se borra, borrado y relleno",
            format!("{} entradas al final", esperadas + 300),
        ))
    });

    informe.probar_con("ext4: asignar un archivo grande y llenar el volumen", |detalle| {
        let v = volumen(&mut vol)?;
        reloj(v, 50);
        let raiz = v.raiz();
        let antes = libres(v)?;
        let f = nuevo_archivo(v, raiz, "relleno.bin")?;
        let bloque = patron(65_536, 11);
        let mut pos = 0u64;
        let mut parcial = false;
        loop {
            match v.escribir(f, pos, &bloque) {
                Ok(n) => {
                    pos += n as u64;
                    if n < bloque.len() {
                        parcial = true;
                        break;
                    }
                }
                Err(ErrorArchivos::SinEspacio) => break,
                Err(er) => return Err(Falla::texto(format!("escribir hasta llenar: {}", er))),
            }
            if pos > (64 << 20) {
                return Err(Falla::texto("se escribieron 64 MiB y el volumen no se llenó"));
            }
        }
        let info = e(v.info_volumen(), "info_volumen")?;
        detalle.push(format!("{} bytes escritos (escritura parcial: {}), {} bloques libres", pos, parcial, info.bloques_libres));
        exigir(info.bloques_libres < 32, || format!("quedan {} bloques libres", info.bloques_libres))?;
        sana(v, "lleno", detalle)?;
        // Con el volumen lleno, crear más y escribir falla sin dejar nada a medias.
        let nodos_antes = info.nodos_libres;
        let r = v.escribir(f, pos, &bloque);
        exigir(matches!(r, Err(ErrorArchivos::SinEspacio)), || format!("escribir en un volumen lleno dio {:?}", r))?;
        // Lo escrito se lee igual.
        let mut leido = vec![0u8; bloque.len()];
        let n = e(v.leer(f, 0, &mut leido), "leer lo escrito")?;
        exigir(n == bloque.len() && leido == bloque, || String::from("lo primero escrito no volvió igual"))?;
        let mut leido = vec![0u8; bloque.len()];
        let ultimo = pos - (pos % 65_536).max(if pos % 65_536 == 0 { 65_536 } else { 0 });
        let n = e(v.leer(f, ultimo, &mut leido), "leer la cola")?;
        let esperado = &bloque[..n];
        exigir(leido[..n] == *esperado, || String::from("la cola escrita no volvió igual"))?;
        sana(v, "lleno y leído", detalle)?;
        e(v.truncar(f, 0), "truncar a 0")?;
        e(v.desenlazar(raiz, b"relleno.bin").and_then(|d| v.liberar(d.nodo)), "borrar relleno.bin")?;
        let despues = libres(v)?;
        exigir(despues == antes, || format!("había {} bloques libres y quedaron {}", antes, despues))?;
        exigir(e(v.info_volumen(), "info")?.nodos_libres == nodos_antes + 1, || String::from("el nodo no volvió"))?;
        sana(v, "vaciado otra vez", detalle)?;
        Ok(dice("escribir de a 64 KiB hasta que se acabó el espacio y después borrar todo", format!("{} bytes cabían; se recuperaron los {} bloques", pos, antes)))
    });

    informe.probar_con("ext4: desmontar, volver a montar y comprobar que todo persistió", |detalle| {
        let mut v = vol.take().ok_or_else(|| Falla::texto("no hay volumen montado"))?;
        e(v.vaciar(), "vaciar")?;
        let transacciones = v.transacciones_confirmadas();
        let libres_antes = libres(&mut v)?;
        let bytes = desmontar(v)?;
        exigir(huella(&bytes) != huella(&original), || String::from("el disco quedó idéntico: no se escribió nada"))?;
        let mut v2 = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v2, 60);
        for a in v2.avisos() {
            detalle.push(format!("aviso al volver a montar: {}", a));
        }
        exigir(v2.avisos().iter().any(|a| a.contains("huérfanos")), || String::from("no avisó que recogió el huérfano abandonado"))?;
        let libres_ahora = libres(&mut v2)?;
        exigir(libres_ahora > libres_antes, || {
            format!("el huérfano abandonado no devolvió sus bloques ({} → {})", libres_antes, libres_ahora)
        })?;
        for (r, c) in &esperados {
            let n = ruta(&mut v2, r)?;
            if c.is_empty() {
                let a = e(v2.atributos(n), "atributos")?;
                exigir(a.tipo == TipoNodo::EnlaceSimbolico, || format!("{} ya no es un enlace simbólico", r))?;
            } else {
                exigir(leer_todo(&mut v2, n)? == *c, || format!("{} cambió al volver a montar", r))?;
            }
        }
        for r in &ausentes {
            let (padre, nombre) = r.rsplit_once('/').unwrap();
            let p = ruta(&mut v2, if padre.is_empty() { "/" } else { padre });
            if let Ok(p) = p {
                exigir(v2.buscar(p, nombre.as_bytes()) == Err(ErrorArchivos::NoExiste), || format!("{} reapareció", r))?;
            }
        }
        // Lo de la imagen original sigue.
        let n = ruta(&mut v2, "/grande.bin")?;
        exigir(leer_todo(&mut v2, n)? == grande_conocido(), || String::from("grande.bin cambió"))?;
        let n = ruta(&mut v2, "/leeme.txt")?;
        let x = v2.leer_atributo_extendido(n as u32, b"user.nuvarok").map_err(|er| Falla::texto(format!("{}", er)))?;
        exigir(x.as_deref() == Some(&b"valor-corto"[..]), || String::from("el atributo extendido cambió"))?;
        sana(&mut v2, "después de volver a montar", detalle)?;
        vol = Some(v2);
        Ok(dice(
            "desmontar con el diario vacío, montar de nuevo y comparar todo lo creado",
            format!("{} transacciones confirmadas en la sesión; el huérfano abandonado se recogió", transacciones),
        ))
    });

    informe.probar_con("ext4: atributos extendidos (escribir, reemplazar, quitar)", |detalle| {
        let v = volumen(&mut vol)?;
        reloj(v, 70);
        let dir = ruta(v, "/trabajo")?;
        let f = con_contenido(v, dir, "con-atributos.txt", b"hola")?;
        let n = f as u32;
        let pr = |er: ErrorArchivos| Falla::texto(format!("{}", er));
        v.poner_atributo_extendido(n, b"user.uno", b"1").map_err(pr)?;
        v.poner_atributo_extendido(n, b"user.dos", &patron(400, 6)).map_err(pr)?;
        v.poner_atributo_extendido(n, b"user.tres", &vec![7u8; 100]).map_err(pr)?;
        v.poner_atributo_extendido(n, b"user.uno", b"reemplazado").map_err(pr)?;
        exigir(v.leer_atributo_extendido(n, b"user.uno").map_err(pr)?.as_deref() == Some(&b"reemplazado"[..]), || String::from("user.uno"))?;
        exigir(v.leer_atributo_extendido(n, b"user.dos").map_err(pr)? == Some(patron(400, 6)), || String::from("user.dos"))?;
        exigir(v.leer_atributo_extendido(n, b"user.tres").map_err(pr)? == Some(vec![7u8; 100]), || String::from("user.tres"))?;
        let a = e(v.atributos(f), "atributos")?;
        detalle.push(format!("{} sectores con tres atributos extendidos", a.bloques));
        v.quitar_atributo_extendido(n, b"user.dos").map_err(pr)?;
        exigir(v.leer_atributo_extendido(n, b"user.dos").map_err(pr)?.is_none(), || String::from("user.dos no se quitó"))?;
        espera(v.quitar_atributo_extendido(n, b"user.dos"), ErrorArchivos::NoExiste, "quitar dos veces")?;
        espera(v.poner_atributo_extendido(n, b"nombre-sin-prefijo", b"x"), ErrorArchivos::ArgumentoInvalido, "nombre sin prefijo")?;
        v.quitar_atributo_extendido(n, b"user.uno").map_err(pr)?;
        v.quitar_atributo_extendido(n, b"user.tres").map_err(pr)?;
        exigir(v.listar_atributos_extendidos(n).map_err(pr)?.is_empty(), || String::from("quedaron atributos"))?;
        exigir(leer_todo(v, f)? == b"hola", || String::from("el contenido cambió"))?;
        sana(v, "después de los atributos", detalle)?;
        Ok(dice("tres atributos (uno que obliga a usar un bloque), reemplazar y quitar", "el bloque de atributos se libera al quitarlos"))
    });

    informe.probar_con("ext4: montaje de solo lectura", |detalle| {
        let v = vol.take().ok_or_else(|| Falla::texto("no hay volumen montado"))?;
        let bytes = desmontar(v)?;
        let antes = huella(&bytes);
        let mut r = montar(bytes.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        reloj(&mut r, 80);
        exigir(r.solo_lectura(), || String::from("no montó de solo lectura"))?;
        exigir(r.motivo_solo_lectura().is_none(), || format!("lo pidió quien monta, no hay motivo: {:?}", r.motivo_solo_lectura()))?;
        let raiz = r.raiz();
        let nuevo = NodoNuevo::archivo(Permisos(0o644), 0, 0);
        espera(r.crear(raiz, b"x", &nuevo), ErrorArchivos::SoloLectura, "crear")?;
        espera(r.crear_simbolico(raiz, b"x", b"y", 0, 0), ErrorArchivos::SoloLectura, "crear_simbolico")?;
        let leeme = ruta(&mut r, "/leeme.txt")?;
        espera(r.escribir(leeme, 0, b"x"), ErrorArchivos::SoloLectura, "escribir")?;
        espera(r.truncar(leeme, 0), ErrorArchivos::SoloLectura, "truncar")?;
        espera(r.desenlazar(raiz, b"leeme.txt").map(|_| ()), ErrorArchivos::SoloLectura, "desenlazar")?;
        espera(r.renombrar(raiz, b"leeme.txt", raiz, b"y").map(|_| ()), ErrorArchivos::SoloLectura, "renombrar")?;
        espera(r.cambiar_atributos(leeme, &Cambios { permisos: Some(Permisos(0o600)), ..Cambios::NINGUNO }).map(|_| ()), ErrorArchivos::SoloLectura, "cambiar_atributos")?;
        espera(r.atributos(99_999), ErrorArchivos::NodoInvalido, "nodo inválido en solo lectura")?;
        espera(r.crear(99_999, b"x", &nuevo), ErrorArchivos::NodoInvalido, "nodo inválido antes que solo lectura")?;
        e(r.vaciar(), "vaciar en solo lectura")?;
        let n = ruta(&mut r, "/leeme.txt")?;
        exigir(leer_todo(&mut r, n)? == LEEME, || String::from("leeme.txt cambió"))?;
        let n = ruta(&mut r, "/trabajo/queda.bin")?;
        exigir(leer_todo(&mut r, n)? == patron(33_333, 5), || String::from("queda.bin cambió"))?;
        sana(&mut r, "solo lectura", detalle)?;
        exigir(r.aparato().bloques_escritos == 0, || format!("se escribieron {} bloques en un montaje de solo lectura", r.aparato().bloques_escritos))?;
        let bytes2 = desmontar(r)?;
        exigir(huella(&bytes2) == antes, || String::from("el disco cambió en un montaje de solo lectura"))?;
        // Un aparato que rechaza escrituras monta de solo lectura aunque no se pida.
        let ro = DiscoMemoria::nuevo_solo_lectura(bytes2, 512).ok_or_else(|| Falla::texto("disco"))?;
        let m = ext4::montar(ro, OpcionesMontaje::LECTURA_ESCRITURA).map_err(|er| Falla::texto(format!("montar: {}", er)))?;
        exigir(m.solo_lectura(), || String::from("un aparato de solo lectura debía montar de solo lectura"))?;
        exigir(m.motivo_solo_lectura().is_some(), || String::from("faltó el motivo"))?;
        detalle.push(format!("motivo: {}", m.motivo_solo_lectura().unwrap_or("")));
        Ok(dice("operaciones que modifican, nodos inválidos y un aparato de solo lectura", "SoloLectura sin escribir un solo bloque"))
    });
}

// ---------------------------------------------------------------------------
// ext3
// ---------------------------------------------------------------------------

fn ext3(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("sistema de archivos ext3 (EXT3.IMG: nodos de 128 bytes y mapa de bloques clásico)");
    let mut vol: Option<Vol> = None;
    let desplazamientos: [u64; 7] = [0, 11_264, 12_288, 274_432, 66_000_000, 66_560_000, 70_000_000];

    informe.probar_con("ext3: montar y leer (directos, simple, doble y triple indirecto)", |detalle| {
        let bytes = cargar(inicio, "ext3.img")?;
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 100);
        let info = e(v.info_volumen(), "info_volumen")?;
        detalle.push(format!(
            "{} de {} bloques de {} bytes; avisos: {:?}",
            info.formato, info.bloques_totales, info.tamano_bloque, v.avisos()
        ));
        exigir(info.formato == "ext3" && v.tiene_diario() && !v.tiene_sumas(), || format!("{:?}", info))?;
        exigir(!v.capacidades().contiene(Capacidades::TIEMPO_CREACION), || String::from("con nodos de 128 bytes no hay tiempo de creación"))?;
        let n = ruta(&mut v, "/leeme.txt")?;
        exigir(leer_todo(&mut v, n)? == b"Nuvarok: volumen ext3 de prueba.\n", || String::from("leeme.txt distinto"))?;
        let h = ruta(&mut v, "/sub/hola.txt")?;
        exigir(leer_todo(&mut v, h)? == b"dentro de una carpeta\n", || String::from("hola.txt distinto"))?;
        let d = ruta(&mut v, "/disperso.dat")?;
        let dg = v.diagnosticar(d).map_err(|er| Falla::texto(format!("{}", er)))?;
        detalle.push(format!("disperso.dat: {:?}", dg));
        exigir(!dg.extents, || String::from("ext3 no usa extents"))?;
        let todo = leer_todo(&mut v, d)?;
        for &o in &desplazamientos {
            let t = format!("isla en {}", o);
            exigir(&todo[o as usize..o as usize + t.len()] == t.as_bytes(), || format!("falta la isla en {}", o))?;
        }
        let mut distintos = 0u64;
        for (i, &b) in todo.iter().enumerate() {
            if b != 0 {
                let en_isla = desplazamientos.iter().any(|&o| (i as u64) >= o && (i as u64) < o + 16);
                if !en_isla {
                    return Err(Falla::texto(format!("hay un byte distinto de cero fuera de las islas en {}", i)));
                }
                distintos += 1;
            }
        }
        sana(&mut v, "recién montado", detalle)?;
        vol = Some(v);
        Ok(dice("siete islas, la última ya en el triple indirecto", format!("{} bytes con datos en {} bytes", distintos, todo.len())))
    });

    informe.probar_con("ext3: truncar libera los bloques de punteros y escribir en el triple indirecto", |detalle| {
        let v = volumen(&mut vol)?;
        reloj(v, 110);
        let d = ruta(v, "/disperso.dat")?;
        let antes = libres(v)?;
        e(v.truncar(d, 100_000), "truncar a 100000")?;
        let todo = leer_todo(v, d)?;
        exigir(todo.len() == 100_000 && &todo[..10] == b"isla en 0\0"[..10].as_ref(), || String::from("el comienzo cambió"))?;
        let libres_medio = libres(v)?;
        exigir(libres_medio > antes, || String::from("truncar no devolvió bloques"))?;
        sana(v, "después de truncar a 100000", detalle)?;
        e(v.truncar(d, 0), "truncar a 0")?;
        let despues = libres(v)?;
        exigir(despues >= antes + 14, || format!("había {} libres y quedaron {}: faltaron bloques de punteros", antes, despues))?;
        sana(v, "después de truncar a 0", detalle)?;
        // Rearmar un archivo con huecos que usa los tres niveles.
        let raiz = v.raiz();
        let f = nuevo_archivo(v, raiz, "nuevo-disperso.dat")?;
        for &o in &desplazamientos {
            escribir_en(v, f, o, format!("nueva isla {}", o).as_bytes())?;
        }
        let a = e(v.atributos(f), "atributos")?;
        exigir(a.tamano == 70_000_000 + format!("nueva isla {}", 70_000_000u64).len() as u64, || format!("mide {}", a.tamano))?;
        exigir(a.bloques < 200, || format!("ocupa {} sectores: no es un archivo con huecos", a.bloques))?;
        let todo = leer_todo(v, f)?;
        for &o in &desplazamientos {
            let t = format!("nueva isla {}", o);
            exigir(&todo[o as usize..o as usize + t.len()] == t.as_bytes(), || format!("falta la isla en {}", o))?;
        }
        sana(v, "con el archivo nuevo", detalle)?;
        // Un bloque cualquiera de datos pegado a los directos.
        let g = con_contenido(v, raiz, "directos.bin", &patron(11_000, 21))?;
        exigir(leer_todo(v, g)? == patron(11_000, 21), || String::from("directos.bin distinto"))?;
        // Directorios con bloques por el mapa clásico: 120 entradas obligan a salir del bloque único.
        let dir = nuevo_dir(v, raiz, "carpeta")?;
        for i in 0..120 {
            con_contenido(v, dir, &format!("archivo-{:03}-con-un-nombre-algo-largo.txt", i), format!("{}\n", i).as_bytes())?;
        }
        let lista = entradas(v, dir, 17)?;
        exigir(lista.len() == 122, || format!("{} entradas", lista.len()))?;
        let dd = v.diagnosticar(dir).map_err(|er| Falla::texto(format!("{}", er)))?;
        detalle.push(format!("carpeta con 120 archivos: {:?}", dd));
        e(v.crear_simbolico(raiz, b"enlace-largo", &vec![b'k'; 200], 0, 0), "crear simbólico largo en ext3")?;
        sana(v, "con la carpeta", detalle)?;
        Ok(dice("truncar un archivo que llega al triple indirecto y volver a armar uno igual", format!("{} bloques libres antes y {} después de vaciarlo", antes, despues)))
    });

    informe.probar_con("ext3: desmontar y volver a montar", |detalle| {
        let v = vol.take().ok_or_else(|| Falla::texto("no hay volumen"))?;
        let bytes = desmontar(v)?;
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        let raiz = v.raiz();
        let f = ruta(&mut v, "/nuevo-disperso.dat")?;
        let todo = leer_todo(&mut v, f)?;
        for &o in &desplazamientos {
            let t = format!("nueva isla {}", o);
            exigir(&todo[o as usize..o as usize + t.len()] == t.as_bytes(), || format!("falta la isla en {}", o))?;
        }
        let g = ruta(&mut v, "/directos.bin")?;
        exigir(leer_todo(&mut v, g)? == patron(11_000, 21), || String::from("directos.bin cambió"))?;
        let dir = ruta(&mut v, "/carpeta")?;
        exigir(entradas(&mut v, dir, 50)?.len() == 122, || String::from("la carpeta cambió"))?;
        let s = ruta(&mut v, "/enlace-largo")?;
        let mut b = [0u8; 256];
        exigir(e(v.leer_simbolico(s, &mut b), "enlace")? == 200, || String::from("el enlace largo cambió"))?;
        let d = ruta(&mut v, "/disperso.dat")?;
        exigir(e(v.atributos(d), "atributos")?.tamano == 0, || String::from("disperso.dat debía estar vacío"))?;
        let _ = raiz;
        sana(&mut v, "después de volver a montar", detalle)?;
        Ok(dice("el archivo con huecos, el de bloques directos, la carpeta y el enlace", "persisten"))
    });
}

// ---------------------------------------------------------------------------
// Diario con transacciones pendientes
// ---------------------------------------------------------------------------

fn diario_pendiente(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("diario jbd2 (EXT4J.IMG: tres transacciones pendientes, una con un bloque revocado)");
    let mut original: Vec<u8> = Vec::new();
    const FINAL: &[u8] = b"Nuvarok: contenido reproducido desde el diario.\n";
    const OTRO: &[u8] = b"otro archivo\n";

    informe.probar_con("diario: montaje de solo lectura reproduce en memoria sin escribir", |detalle| {
        original = cargar(inicio, "ext4j.img")?;
        let huella_antes = huella(&original);
        let mut v = montar(original.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        exigir(v.avisos().iter().any(|a| a.contains("diario")), || String::from("no avisó del diario"))?;
        let n = ruta(&mut v, "/leeme.txt")?;
        let t = leer_todo(&mut v, n)?;
        exigir(t == FINAL, || format!("leeme.txt dice {:?}", String::from_utf8_lossy(&t)))?;
        let n = ruta(&mut v, "/otro.txt")?;
        let t = leer_todo(&mut v, n)?;
        exigir(t == OTRO, || format!("otro.txt dice {:?} (su bloque estaba revocado)", String::from_utf8_lossy(&t)))?;
        sana(&mut v, "con el diario en memoria", detalle)?;
        exigir(v.aparato().bloques_escritos == 0, || format!("se escribieron {} bloques", v.aparato().bloques_escritos))?;
        let bytes = desmontar(v)?;
        exigir(huella(&bytes) == huella_antes, || String::from("el disco cambió en un montaje de solo lectura"))?;
        Ok(dice("reproduce tres transacciones con sumas v3 y una revocación, solo en memoria", "el disco queda idéntico"))
    });

    informe.probar_con("diario: montaje con escritura reproduce al disco y sigue escribiendo", |detalle| {
        let mut v = montar(original.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 200);
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        exigir(v.avisos().iter().any(|a| a.contains("reprodujeron")), || String::from("no avisó que reprodujo el diario"))?;
        let n = ruta(&mut v, "/leeme.txt")?;
        exigir(leer_todo(&mut v, n)? == FINAL, || String::from("leeme.txt no quedó con el contenido del diario"))?;
        let o = ruta(&mut v, "/otro.txt")?;
        exigir(leer_todo(&mut v, o)? == OTRO, || String::from("otro.txt cambió"))?;
        sana(&mut v, "después de reproducir", detalle)?;
        let raiz = v.raiz();
        let datos = patron(200_000, 13);
        con_contenido(&mut v, raiz, "despues-del-diario.bin", &datos)?;
        e(v.vaciar(), "vaciar")?;
        exigir(v.transacciones_confirmadas() > 0, || String::from("no confirmó ninguna transacción"))?;
        let bytes = desmontar(v)?;
        let mut r = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        exigir(!r.avisos().iter().any(|a| a.contains("reprodujeron") || a.contains("pendientes")), || {
            format!("el diario seguía pendiente después de desmontar: {:?}", r.avisos())
        })?;
        let n = ruta(&mut r, "/despues-del-diario.bin")?;
        exigir(leer_todo(&mut r, n)? == datos, || String::from("el archivo nuevo no persistió"))?;
        let n = ruta(&mut r, "/leeme.txt")?;
        exigir(leer_todo(&mut r, n)? == FINAL, || String::from("leeme.txt cambió"))?;
        sana(&mut r, "después de desmontar", detalle)?;
        Ok(dice("reproducir, escribir 200000 bytes por el diario, desmontar y volver a montar", "queda limpio y todo persiste"))
    });
}

// ---------------------------------------------------------------------------
// Cortes de luz
// ---------------------------------------------------------------------------

/// Un disco en memoria que deja de aceptar escrituras después de un número
/// dado, como un corte de luz. La memoria es compartida para poder mirar cómo
/// quedó aunque el volumen ya no exista.
struct Corte {
    datos: Rc<RefCell<Disco>>,
    quedan: Rc<Cell<u64>>,
}

impl AparatoBloques for Corte {
    fn tamano_bloque(&self) -> usize {
        self.datos.borrow().tamano_bloque()
    }
    fn cantidad_bloques(&self) -> u64 {
        self.datos.borrow().cantidad_bloques()
    }
    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        self.datos.borrow_mut().leer(bloque, destino)
    }
    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.quedan.get() == 0 {
            return Err(ErrorBloques::Aparato(0xC07E));
        }
        self.quedan.set(self.quedan.get() - 1);
        self.datos.borrow_mut().escribir(bloque, origen)
    }
    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.quedan.get() == 0 {
            return Err(ErrorBloques::Aparato(0xC07E));
        }
        Ok(())
    }
}

/// Las operaciones que se cortan: archivos, directorios, renombrados, borrados.
fn secuencia(v: &mut dyn SistemaArchivos) -> Result<(), ErrorArchivos> {
    let raiz = v.raiz();
    let d = v.crear(raiz, b"corte", &NodoNuevo::directorio(Permisos(0o755), 0, 0))?;
    for i in 0..6usize {
        let f = v.crear(d, format!("f{}", i).as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0))?;
        let datos = patron(7_000 + i * 3_000, i);
        let mut hecho = 0;
        while hecho < datos.len() {
            hecho += v.escribir(f, hecho as u64, &datos[hecho..])?;
        }
        if i % 2 == 1 {
            v.vaciar()?;
        }
    }
    v.renombrar(d, b"f0", raiz, b"movido")?;
    let f1 = v.buscar(d, b"f1")?;
    v.truncar(f1, 100)?;
    let borrado = v.desenlazar(d, b"f2")?;
    if borrado.quedo_huerfano() {
        v.liberar(borrado.nodo)?;
    }
    v.crear_simbolico(d, b"enlace", &[b'x'; 90], 0, 0)?;
    let sub = v.crear(d, b"sub", &NodoNuevo::directorio(Permisos(0o755), 0, 0))?;
    v.renombrar(d, b"f3", sub, b"f3-movido")?;
    v.vaciar()?;
    for i in 0..30usize {
        let f = v.crear(d, format!("lote-{:02}", i).as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0))?;
        v.escribir(f, 0, &patron(1_500, 100 + i))?;
    }
    v.vaciar()?;
    Ok(())
}

fn cortes_de_luz(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: cortes de luz durante la escritura (diario)");
    informe.probar_con("cortes: la escritura se corta en decenas de puntos y el volumen queda consistente", |detalle| {
        let base = cargar(inicio, "ext4.img")?;
        // Primero, sin corte: cuántas escrituras hace la secuencia.
        let total = {
            let datos = Rc::new(RefCell::new(disco_de(base.clone())?));
            let quedan = Rc::new(Cell::new(u64::MAX / 2));
            let mut v = ext4::montar(Corte { datos: datos.clone(), quedan: quedan.clone() }, OpcionesMontaje::LECTURA_ESCRITURA)
                .map_err(|er| Falla::texto(format!("montar: {}", er)))?;
            reloj(&mut v, 300);
            let antes = quedan.get();
            secuencia(&mut v).map_err(|er| detalle_de(&v, Falla::texto(format!("la secuencia sin corte falló: {}", er))))?;
            let n = antes - quedan.get();
            let (_, r) = v.desmontar();
            r.map_err(|er| Falla::texto(format!("desmontar: {}", er)))?;
            n
        };
        detalle.push(format!("la secuencia hace {} escrituras", total));
        exigir(total > 20, || format!("solo {} escrituras: la secuencia no hace lo que se espera", total))?;
        let puntos = 60u64;
        let mut cortes_probados = 0u32;
        let mut con_corte = 0u32;
        let mut vistos_f0 = 0u32;
        let mut k = 0u64;
        while k <= total + 8 {
            // Se corta después de `k` escrituras de la secuencia.
            let datos = Rc::new(RefCell::new(disco_de(base.clone())?));
            let quedan = Rc::new(Cell::new(u64::MAX / 2));
            let mut v = ext4::montar(Corte { datos: datos.clone(), quedan: quedan.clone() }, OpcionesMontaje::LECTURA_ESCRITURA)
                .map_err(|er| Falla::texto(format!("montar: {}", er)))?;
            reloj(&mut v, 300);
            quedan.set(k);
            let resultado = secuencia(&mut v);
            if resultado.is_err() {
                con_corte += 1;
            }
            drop(v);
            let bytes = datos.borrow().datos().to_vec();
            // El «próximo arranque»: se monta, se reproduce el diario y se comprueba.
            let mut r = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)
                .map_err(|f| Falla::texto(format!("después del corte en la escritura {}: {}", k, f)))?;
            sana(&mut r, &format!("corte en {}", k), &mut Vec::new())?;
            let raiz = r.raiz();
            // Cada operación es atómica: las que están, están enteras.
            if let Ok(d) = r.buscar(raiz, b"corte") {
                let lista = entradas(&mut r, d, 9)?;
                for (nombre, n, tipo) in &lista {
                    if *tipo == TipoNodo::Archivo && nombre.starts_with('f') {
                        let i: usize = nombre[1..].parse().unwrap_or(0);
                        let t = leer_todo(&mut r, *n)?;
                        let completo = patron(7_000 + i * 3_000, i);
                        let valido = t.is_empty() || t == completo || (i == 1 && t.len() == 100 && t[..] == completo[..100]) || completo.starts_with(&t);
                        exigir(valido, || format!("corte en {}: «{}» tiene {} bytes que no son un estado posible", k, nombre, t.len()))?;
                    }
                    if nombre.starts_with("lote-") {
                        let i: usize = nombre[5..].parse().unwrap_or(0);
                        let t = leer_todo(&mut r, *n)?;
                        let completo = patron(1_500, 100 + i);
                        exigir(t.is_empty() || t == completo, || format!("corte en {}: «{}» tiene {} bytes", k, nombre, t.len()))?;
                    }
                }
            }
            // El renombrado es atómico: f0 está en «corte» o «movido» en la raíz, nunca en los dos ni en ninguno
            // (cuando ya se creó).
            if let Ok(d) = r.buscar(raiz, b"corte") {
                let en_d = r.buscar(d, b"f0").is_ok();
                let en_raiz = r.buscar(raiz, b"movido").is_ok();
                exigir(!(en_d && en_raiz), || format!("corte en {}: f0 está en los dos lugares", k))?;
                if en_raiz {
                    vistos_f0 += 1;
                }
            }
            cortes_probados += 1;
            // Se desmonta limpio para dejar claro que lo reproducido es estable.
            let _ = desmontar(r)?;
            k += (total / puntos).max(1);
        }
        Ok(dice(
            format!("{} cortes entre 0 y {} escrituras, cada uno reproducido al montar de nuevo", cortes_probados, total),
            format!("todos consistentes ({} interrumpieron la secuencia; en {} ya estaba el renombrado)", con_corte, vistos_f0),
        ))
    });
}

// ---------------------------------------------------------------------------
// Volúmenes dañados, características no soportadas
// ---------------------------------------------------------------------------

fn volumenes_danados(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: volúmenes dañados y características que no se escriben");

    informe.probar("danos: superbloque con la suma mal", || {
        let mut bytes = cargar(inicio, "ext4.img")?;
        bytes[1024 + 0x40] ^= 0x55;
        let disco = disco_de(bytes)?;
        let r = ext4::montar(disco, OpcionesMontaje::SOLO_LECTURA);
        let t = es_corrupto(r.map(|_| ()), "montar con el superbloque alterado")?;
        Ok(dice("cambia un byte del superbloque", t))
    });

    informe.probar("danos: características incompatibles desconocidas", || {
        let mut bytes = cargar(inicio, "ext4.img")?;
        let inc = l32(&bytes, 1024 + 0x60) | 0x0040_0000;
        bytes[1024 + 0x60..1024 + 0x64].copy_from_slice(&inc.to_le_bytes());
        arreglar_suma_superbloque(&mut bytes);
        let disco = disco_de(bytes)?;
        let r = ext4::montar(disco, OpcionesMontaje::SOLO_LECTURA);
        espera(r.map(|_| ()), ErrorArchivos::NoSoportado, "montar con una característica incompatible desconocida")?;
        Ok(dice("agrega un bit incompatible que no existe", "NoSoportado"))
    });

    informe.probar_con("danos: una característica que no se escribe monta de solo lectura con el motivo", |detalle| {
        let mut bytes = cargar(inicio, "ext4.img")?;
        let ro = l32(&bytes, 1024 + 0x64) | 0x100; // cuotas
        bytes[1024 + 0x64..1024 + 0x68].copy_from_slice(&ro.to_le_bytes());
        arreglar_suma_superbloque(&mut bytes);
        let v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(v.solo_lectura(), || String::from("debía montar de solo lectura"))?;
        let motivo = v.motivo_solo_lectura().ok_or_else(|| Falla::texto("faltó el motivo"))?;
        exigir(motivo.contains("cuotas"), || format!("el motivo no explica: {}", motivo))?;
        detalle.push(format!("motivo: {}", motivo));
        let mut v = v;
        let raiz = v.raiz();
        espera(v.crear(raiz, b"x", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::SoloLectura, "crear")?;
        let n = ruta(&mut v, "/leeme.txt")?;
        exigir(leer_todo(&mut v, n)? == LEEME, || String::from("no se puede leer"))?;
        Ok(dice("cuotas en el volumen", "monta de solo lectura y dice por qué"))
    });

    informe.probar("danos: un nodo con la suma mal se informa completo", || {
        let bytes = cargar(inicio, "ext4.img")?;
        let mut v = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let leeme = ruta(&mut v, "/leeme.txt")?;
        let (bloque, desp) = v.ubicacion_del_nodo(leeme).map_err(|er| Falla::texto(format!("{}", er)))?;
        let mut bytes = desmontar(v)?;
        bytes[bloque as usize * 1024 + desp + 0x04] ^= 0x01;
        let mut v = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let t = es_corrupto(v.atributos(leeme), "atributos de un nodo alterado")?;
        let detalle = v.detalle_dano().ok_or_else(|| Falla::texto("no dejó el detalle del daño"))?.to_string();
        exigir(detalle.contains("suma del nodo"), || format!("el detalle no dice qué: {}", detalle))?;
        // Lo demás sigue sirviendo.
        let n = ruta(&mut v, "/lineas.txt")?;
        exigir(leer_todo(&mut v, n)? == lineas_conocidas(), || String::from("lineas.txt dejó de leerse"))?;
        Ok(dice("cambia un byte del tamaño de leeme.txt", format!("{}; detalle: {}", t, detalle)))
    });

    informe.probar("danos: un bloque de directorio con la suma mal se informa completo", || {
        let bytes = cargar(inicio, "ext4.img")?;
        let mut v = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let sub = ruta(&mut v, "/sub")?;
        let d = v.diagnosticar(sub).map_err(|er| Falla::texto(format!("{}", er)))?;
        let mut bytes = desmontar(v)?;
        exigir(d.primer_bloque != 0, || String::from("/sub no tiene bloque"))?;
        bytes[d.primer_bloque as usize * 1024 + 32] ^= 0x20;
        let mut v = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let r = v.leer_directorio(sub, 0, &mut |_| true);
        let texto = es_corrupto(r, "leer un directorio alterado")?;
        let detalle = v.detalle_dano().ok_or_else(|| Falla::texto("no dejó el detalle del daño"))?.to_string();
        exigir(detalle.contains("suma del bloque de directorio"), || format!("el detalle no dice qué: {}", detalle))?;
        es_corrupto(v.buscar(sub, b"vacio"), "buscar en un directorio alterado")?;
        Ok(dice("cambia un byte del bloque de /sub", format!("{}; detalle: {}", texto, detalle)))
    });

    informe.probar("danos: un volumen más grande que su aparato", || {
        let bytes = cargar(inicio, "ext4.img")?;
        let corto = bytes[..bytes.len() / 2].to_vec();
        let disco = disco_de(corto)?;
        let r = ext4::montar(disco, OpcionesMontaje::SOLO_LECTURA);
        let t = es_corrupto(r.map(|_| ()), "montar con el aparato cortado")?;
        Ok(dice("corta la imagen a la mitad", t))
    });

}
