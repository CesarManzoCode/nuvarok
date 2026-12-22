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

/// Lo que se lee de un archivo cuyo bloque de datos reemplazó una transacción
/// del diario que no tocó su nodo (como las que arma `debugfs journal_write`
/// en las imágenes): el bloque nuevo, pero solo hasta el tamaño que el nodo
/// guardaba, porque el tamaño es del nodo y el nodo no cambió (E-095).
fn bloque_hasta(bloque: &[u8], tamano: usize) -> Vec<u8> {
    let mut v = bloque.to_vec();
    v.resize(tamano, 0);
    v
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
    datos_en_linea(informe, inicio);
    indice_compactado(informe, inicio);
    bloques_reservados(informe, inicio);
    tabla_de_nodos_en_ceros(informe, inicio);
    commit_rapido(informe, inicio);
    diario_externo(informe, inicio);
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
        // Borrar parte mientras se lee: la lectura no repite ni salta lo que no cambió.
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
                // Los múltiplos de 3 son los que tienen que quedar al final.
                if siguiente_a_borrar < cantidad && siguiente_a_borrar % 2 == 0 && siguiente_a_borrar % 3 != 0 {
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
        // Llenar hasta el final es cosa del dueño de la máquina: los bloques
        // reservados del volumen no se les dan a los demás.
        v.poner_credencial(Some(Credencial::dueno_de_la_maquina(0, 0)));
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
    informe.seccion("diario jbd2 (EXT4J.IMG: dos transacciones pendientes, una revoca un bloque de la otra)");
    let mut original: Vec<u8> = Vec::new();
    // leeme.txt tenía este texto; la segunda transacción le reemplaza el
    // bloque de datos con el del diario, sin tocar su nodo: se lee el bloque
    // nuevo hasta el tamaño viejo.
    const LEEME_J: &[u8] = b"Nuvarok: volumen ext4 con diario pendiente.\n";
    let final_ = bloque_hasta(b"Nuvarok: contenido reproducido desde el diario.\n", LEEME_J.len());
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
        exigir(t == final_, || format!("leeme.txt dice {:?}", String::from_utf8_lossy(&t)))?;
        let n = ruta(&mut v, "/otro.txt")?;
        let t = leer_todo(&mut v, n)?;
        exigir(t == OTRO, || format!("otro.txt dice {:?} (su bloque estaba revocado)", String::from_utf8_lossy(&t)))?;
        sana(&mut v, "con el diario en memoria", detalle)?;
        exigir(v.aparato().bloques_escritos == 0, || format!("se escribieron {} bloques", v.aparato().bloques_escritos))?;
        let bytes = desmontar(v)?;
        exigir(huella(&bytes) == huella_antes, || String::from("el disco cambió en un montaje de solo lectura"))?;
        Ok(dice("reproduce dos transacciones con sumas v3 y una revocación, solo en memoria", "el disco queda idéntico"))
    });

    informe.probar_con("diario: montaje con escritura reproduce al disco y sigue escribiendo", |detalle| {
        let mut v = montar(original.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 200);
        for a in v.avisos() {
            detalle.push(format!("aviso: {}", a));
        }
        exigir(v.avisos().iter().any(|a| a.contains("reprodujeron")), || String::from("no avisó que reprodujo el diario"))?;
        let n = ruta(&mut v, "/leeme.txt")?;
        exigir(leer_todo(&mut v, n)? == final_, || String::from("leeme.txt no quedó con el contenido del diario"))?;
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
        exigir(leer_todo(&mut r, n)? == final_, || String::from("leeme.txt cambió"))?;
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

// ---------------------------------------------------------------------------
// Datos en línea
// ---------------------------------------------------------------------------

/// Los nombres de un directorio desde una posición, leídos de a `lote`.
fn nombres_desde(v: &mut dyn SistemaArchivos, dir: Nodo, desde: u64, lote: usize) -> Result<Vec<String>, Falla> {
    let mut posicion = desde;
    let mut salida: Vec<String> = Vec::new();
    for _ in 0..200_000 {
        let mut tomadas: Vec<String> = Vec::new();
        let r = e(
            v.leer_directorio(dir, posicion, &mut |en| {
                if tomadas.len() >= lote {
                    return false;
                }
                tomadas.push(String::from_utf8_lossy(en.nombre).into_owned());
                true
            }),
            "leer_directorio",
        )?;
        salida.extend(tomadas);
        if r.termino {
            return Ok(salida);
        }
        posicion = r.siguiente;
    }
    Err(Falla::texto("leer_directorio no termina"))
}

/// Los nombres de un directorio sin `.` ni `..`, ordenados.
fn nombres_ordenados(v: &mut dyn SistemaArchivos, dir: Nodo, lote: usize) -> Result<Vec<String>, Falla> {
    let mut n = nombres_desde(v, dir, 0, lote)?;
    let puntos = n.iter().filter(|x| *x == "." || *x == "..").count();
    exigir(puntos == 2, || format!("el directorio entregó {} de «.» y «..»", puntos))?;
    n.retain(|x| x != "." && x != "..");
    n.sort();
    Ok(n)
}

fn ordenados(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn en_linea(v: &mut Vol, n: Nodo) -> Result<bool, Falla> {
    Ok(e(v.diagnosticar(n), "diagnosticar")?.en_linea)
}

fn datos_en_linea(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: datos en línea (EXT4L.IMG: archivos y directorios dentro del nodo)");
    let mut original: Vec<u8> = Vec::new();
    let mut vol: Option<Vol> = None;
    // Lo que se escribe y debe persistir.
    let mut archivos: Vec<(String, Vec<u8>)> = Vec::new();
    let mut carpetas: Vec<(String, Vec<String>)> = Vec::new();

    informe.probar_con("en línea: leer archivos y directorios que viven dentro del nodo", |detalle| {
        original = cargar(inicio, "ext4l.img")?;
        let mut v = montar(original.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        let casos: [(&str, Vec<u8>, bool); 3] = [
            ("/tiny.txt", b"tiny\n".to_vec(), true),
            ("/cien.txt", vec![b'c'; 100], true),
            ("/quinientos.txt", vec![b'q'; 500], false),
        ];
        for (camino, esperado, linea) in casos.iter() {
            let n = ruta(&mut v, camino)?;
            let t = leer_todo(&mut v, n)?;
            exigir(t == *esperado, || format!("{} tiene {} bytes que no son los esperados", camino, t.len()))?;
            exigir(en_linea(&mut v, n)? == *linea, || format!("{}: en línea debía ser {}", camino, linea))?;
            if *linea {
                let a = e(v.atributos(n), "atributos")?;
                exigir(a.bloques == 0, || format!("{} en línea ocupa {} sectores", camino, a.bloques))?;
            }
        }
        // Una lectura que cruza del bloque del nodo al atributo.
        let n = ruta(&mut v, "/cien.txt")?;
        let mut parte = [0u8; 50];
        let k = e(v.leer(n, 55, &mut parte), "leer a mitad")?;
        exigir(k == 45 && parte[..45].iter().all(|&b| b == b'c'), || format!("leer a mitad dio {} bytes", k))?;
        let medianos: Vec<String> = (1..=8).map(|i| format!("f{}", i)).collect();
        let llenos: Vec<String> = (1..=40).map(|i| format!("archivo-numero-{}", i)).collect();
        // mke2fs -d deja en línea solo lo que cabe en i_block (60 bytes): el
        // directorio de ocho entradas ya lo pasa a un bloque, nunca usa la
        // segunda área (E-097). La segunda área se prueba con un directorio
        // que arma la pieza (prueba siguiente).
        let dirs: [(&str, Vec<String>, bool); 3] = [
            ("/sub", vec![String::from("f1"), String::from("f2"), String::from("f3")], true),
            ("/mediano", medianos, false),
            ("/lleno", llenos, false),
        ];
        for (camino, esperados, linea) in dirs.iter() {
            let d = ruta(&mut v, camino)?;
            exigir(en_linea(&mut v, d)? == *linea, || format!("{}: en línea debía ser {}", camino, linea))?;
            for lote in [1usize, 3, 100] {
                let n = nombres_ordenados(&mut v, d, lote)?;
                exigir(n == ordenados(esperados.clone()), || format!("{} lista {:?} leyendo de a {}", camino, n, lote))?;
            }
            for nombre in esperados {
                let h = e(v.buscar(d, nombre.as_bytes()), "buscar en el directorio")?;
                let t = leer_todo(&mut v, h)?;
                exigir(!t.is_empty(), || format!("{}/{} vacío", camino, nombre))?;
            }
            let padre = e(v.buscar(d, b".."), "buscar ..")?;
            exigir(padre == v.raiz(), || format!("el «..» de {} no es la raíz", camino))?;
        }
        sana(&mut v, "datos en línea leídos", detalle)?;
        exigir(v.aparato().bloques_escritos == 0, || String::from("leer escribió"))?;
        Ok(dice("tres archivos (uno que ya va a bloques) y tres directorios (uno en línea; el de 8 y el de 40 entradas, en bloques)", "se leen, se listan y se buscan"))
    });

    informe.probar_con("en línea: las posiciones de lectura valen aunque el directorio pase a bloques", |detalle| {
        let mut v = montar(original.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 410);
        // Un directorio en línea con ocho entradas: cuatro en i_block y cuatro
        // en la segunda área (system.data).
        let raiz = v.raiz();
        let med = nuevo_dir(&mut v, raiz, "mediano-en-linea")?;
        for k in 1..=8 {
            con_contenido(&mut v, med, &format!("f{}", k), format!("{}\n", k).as_bytes())?;
        }
        exigir(en_linea(&mut v, med)?, || String::from("un directorio nuevo con ocho entradas debía seguir en línea (con segunda área)"))?;
        let mut tomadas: Vec<String> = Vec::new();
        let r = e(
            v.leer_directorio(med, 0, &mut |en| {
                if tomadas.len() >= 6 {
                    return false;
                }
                tomadas.push(String::from_utf8_lossy(en.nombre).into_owned());
                true
            }),
            "leer seis",
        )?;
        exigir(!r.termino && tomadas.len() == 6, || String::from("no leyó las seis primeras"))?;
        let todas = nombres_desde(&mut v, med, 0, 100)?;
        exigir(todas.len() == 10, || format!("el directorio tiene {} entradas con . y ..", todas.len()))?;
        let restantes: Vec<String> = todas[6..].to_vec();
        // Se agregan nombres hasta que ya no cabe en el nodo.
        let mut agregados: Vec<String> = Vec::new();
        let mut i = 0usize;
        while en_linea(&mut v, med)? {
            let nombre = format!("n{:03}", i);
            nuevo_archivo(&mut v, med, &nombre)?;
            agregados.push(nombre);
            i += 1;
            exigir(i < 40, || String::from("el directorio no salió del nodo después de 40 entradas"))?;
        }
        detalle.push(format!("pasó a bloques con {} entradas agregadas", agregados.len()));
        exigir(!agregados.is_empty(), || String::from("el directorio de 8 entradas ya estaba lleno"))?;
        // Se sigue desde la posición guardada antes de la expansión.
        let despues = nombres_desde(&mut v, med, r.siguiente, 4)?;
        for x in &restantes {
            exigir(despues.contains(x), || format!("después de expandir, la lectura salta «{}»", x))?;
        }
        for x in &tomadas {
            exigir(!despues.contains(x), || format!("después de expandir, la lectura repite «{}»", x))?;
        }
        let mut sin_repetir = despues.clone();
        sin_repetir.sort();
        sin_repetir.dedup();
        exigir(sin_repetir.len() == despues.len(), || String::from("la lectura repite entradas"))?;
        let completa = nombres_ordenados(&mut v, med, 5)?;
        let mut esperada: Vec<String> = (1..=8).map(|k| format!("f{}", k)).collect();
        esperada.extend(agregados.iter().cloned());
        exigir(completa == ordenados(esperada.clone()), || format!("la lista completa quedó {:?}", completa))?;
        sana(&mut v, "directorio expandido", detalle)?;
        carpetas.push((String::from("/mediano-en-linea"), esperada));
        vol = Some(v);
        Ok(dice("un directorio en línea de ocho entradas: leer seis, agregar hasta salir del nodo y seguir desde la posición vieja", "no salta ni repite ninguna"))
    });

    informe.probar_con("en línea: escribir dentro del nodo, pasar a bloques al crecer y achicar", |detalle| {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        let f = nuevo_archivo(v, raiz, "crece.txt")?;
        exigir(en_linea(v, f)?, || String::from("un archivo nuevo debía nacer en línea"))?;
        let mut modelo: Vec<u8> = Vec::new();
        let pasos: [(u64, usize); 6] = [(0, 10), (5, 50), (55, 45), (0, 100), (100, 150), (400, 100)];
        let mut en_linea_hasta = 0usize;
        for (k, (pos, largo)) in pasos.iter().enumerate() {
            let datos = patron(*largo, k + 20);
            escribir_en(v, f, *pos, &datos)?;
            let fin = *pos as usize + largo;
            if modelo.len() < fin {
                modelo.resize(fin, 0);
            }
            modelo[*pos as usize..fin].copy_from_slice(&datos);
            let t = leer_todo(v, f)?;
            exigir(t == modelo, || format!("paso {}: el contenido no es el escrito ({} y {} bytes)", k, t.len(), modelo.len()))?;
            if en_linea(v, f)? {
                en_linea_hasta = k + 1;
                let a = e(v.atributos(f), "atributos")?;
                exigir(a.bloques == 0, || format!("paso {}: en línea ocupa {} sectores", k, a.bloques))?;
            }
        }
        exigir(en_linea_hasta == 4, || format!("estuvo en línea en {} pasos y se esperaban los 4 primeros", en_linea_hasta))?;
        exigir(!en_linea(v, f)?, || String::from("después de crecer a 500 bytes sigue en línea"))?;
        e(v.truncar(f, 20), "truncar a 20")?;
        modelo.truncate(20);
        exigir(leer_todo(v, f)? == modelo, || String::from("truncar a 20 cambió lo que quedaba"))?;
        e(v.truncar(f, 0), "truncar a 0")?;
        escribir_en(v, f, 0, b"otra vez\n")?;
        exigir(leer_todo(v, f)? == b"otra vez\n", || String::from("escribir después de vaciar"))?;
        archivos.push((String::from("/crece.txt"), b"otra vez\n".to_vec()));

        // Agrandar con truncar: en el nodo mientras quepa, a bloques si no.
        let g = nuevo_archivo(v, raiz, "estira.txt")?;
        e(v.truncar(g, 50), "truncar a 50")?;
        exigir(en_linea(v, g)?, || String::from("estirar a 50 bytes debía quedar en línea"))?;
        exigir(leer_todo(v, g)? == vec![0u8; 50], || String::from("estirar no dio ceros"))?;
        e(v.truncar(g, 5000), "truncar a 5000")?;
        exigir(!en_linea(v, g)?, || String::from("estirar a 5000 bytes sigue en línea"))?;
        exigir(leer_todo(v, g)? == vec![0u8; 5000], || String::from("estirar a 5000 no dio ceros"))?;
        archivos.push((String::from("/estira.txt"), vec![0u8; 5000]));

        // Con un atributo extendido adentro, la capacidad en línea es menor.
        let h = con_contenido(v, raiz, "con-atributo.txt", &patron(40, 3))?;
        v.poner_atributo_extendido(h as u32, b"user.etiqueta", &[7u8; 30]).map_err(|er| Falla::texto(format!("poner atributo: {}", er)))?;
        exigir(en_linea(v, h)?, || String::from("40 bytes y un atributo de 30 debían caber en el nodo"))?;
        exigir(leer_todo(v, h)? == patron(40, 3), || String::from("el atributo estropeó el contenido en línea"))?;
        escribir_en(v, h, 40, &patron(60, 4))?;
        let mut esperado = patron(40, 3);
        esperado.extend(patron(60, 4));
        exigir(leer_todo(v, h)? == esperado, || String::from("crecer con un atributo adentro estropeó el contenido"))?;
        let at = v.leer_atributo_extendido(h as u32, b"user.etiqueta").map_err(|er| Falla::texto(format!("leer atributo: {}", er)))?;
        exigir(at == Some(vec![7u8; 30]), || String::from("el atributo no sobrevivió al crecimiento"))?;
        archivos.push((String::from("/con-atributo.txt"), esperado));
        // Un atributo que no cabe en el nodo se va a un bloque aparte.
        let i2 = con_contenido(v, raiz, "atributo-grande.txt", &patron(30, 5))?;
        v.poner_atributo_extendido(i2 as u32, b"user.grande", &[9u8; 300]).map_err(|er| Falla::texto(format!("poner atributo grande: {}", er)))?;
        exigir(leer_todo(v, i2)? == patron(30, 5), || String::from("el atributo grande estropeó el contenido"))?;
        let at = v.leer_atributo_extendido(i2 as u32, b"user.grande").map_err(|er| Falla::texto(format!("leer atributo grande: {}", er)))?;
        exigir(at == Some(vec![9u8; 300]), || String::from("el atributo grande no se lee"))?;
        archivos.push((String::from("/atributo-grande.txt"), patron(30, 5)));
        sana(v, "archivos en línea escritos", detalle)?;
        Ok(dice(
            "escribir en 6 pasos hasta 500 bytes, achicar, estirar con truncar y poner atributos",
            format!("en línea los primeros {} pasos, después a bloques", en_linea_hasta),
        ))
    });

    informe.probar_con("en línea: directorios nuevos en el nodo, expansión, vaciado y renombrados", |detalle| {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        let d = nuevo_dir(v, raiz, "chica")?;
        exigir(en_linea(v, d)?, || String::from("un directorio nuevo debía nacer en línea"))?;
        exigir(nombres_ordenados(v, d, 1)?.is_empty(), || String::from("un directorio nuevo no está vacío"))?;
        let padre = e(v.buscar(d, b".."), "buscar ..")?;
        exigir(padre == raiz, || String::from("el «..» del directorio nuevo no es la raíz"))?;
        let hijo = nuevo_dir(v, d, "hijo")?;
        exigir(en_linea(v, hijo)?, || String::from("un subdirectorio nuevo debía nacer en línea"))?;
        exigir(e(v.buscar(hijo, b".."), "buscar ..")? == d, || String::from("el «..» del hijo no es el directorio"))?;
        let mut presentes: Vec<String> = vec![String::from("hijo")];
        let mut salio = 0usize;
        for i in 0..40usize {
            let nombre = format!("x{}", i);
            nuevo_archivo(v, d, &nombre)?;
            presentes.push(nombre);
            if salio == 0 && !en_linea(v, d)? {
                salio = i + 1;
            }
            let n = nombres_ordenados(v, d, 3)?;
            exigir(n == ordenados(presentes.clone()), || format!("después de {} entradas el directorio lista {:?}", i + 1, n))?;
        }
        exigir(salio > 0 && salio < 20, || format!("el directorio salió del nodo con {} entradas", salio))?;
        detalle.push(format!("salió del nodo con la entrada número {}", salio));
        for nombre in presentes.clone() {
            e(v.buscar(d, nombre.as_bytes()), "buscar después de expandir")?;
        }
        // Borrar casi todo y volver a llenar.
        for i in 0..40usize {
            if i % 5 != 0 {
                let r = e(v.desenlazar(d, format!("x{}", i).as_bytes()), "desenlazar")?;
                e(v.liberar(r.nodo), "liberar")?;
                presentes.retain(|x| *x != format!("x{}", i));
            }
        }
        exigir(nombres_ordenados(v, d, 2)? == ordenados(presentes.clone()), || String::from("después de borrar la lista no es la esperada"))?;
        sana(v, "directorio en línea expandido y vaciado a medias", detalle)?;

        // Renombrar entre dos directorios en línea, un archivo y un directorio.
        let a = nuevo_dir(v, raiz, "origen")?;
        let b = nuevo_dir(v, raiz, "destino")?;
        con_contenido(v, a, "arch", b"adentro\n")?;
        let sd = nuevo_dir(v, a, "subdir")?;
        e(v.renombrar(a, b"arch", b, b"arch-movido"), "renombrar archivo")?;
        e(v.renombrar(a, b"subdir", b, b"subdir"), "renombrar directorio")?;
        exigir(en_linea(v, a)? && en_linea(v, b)?, || String::from("los dos directorios debían seguir en línea"))?;
        exigir(nombres_ordenados(v, a, 1)?.is_empty(), || String::from("el origen no quedó vacío"))?;
        exigir(nombres_ordenados(v, b, 1)? == vec![String::from("arch-movido"), String::from("subdir")], || String::from("el destino no tiene lo movido"))?;
        exigir(e(v.buscar(sd, b".."), "buscar ..")? == b, || String::from("el «..» del directorio movido no apunta al destino"))?;
        let mov = e(v.buscar(b, b"arch-movido"), "buscar lo movido")?;
        exigir(leer_todo(v, mov)? == b"adentro\n", || String::from("el archivo movido cambió"))?;
        // Un directorio no vacío no se quita; uno vacío sí.
        espera(v.quitar_directorio(raiz, b"destino").map(|_| ()), ErrorArchivos::DirectorioNoVacio, "quitar un directorio con entradas")?;
        espera(v.quitar_directorio(a, b"subdir").map(|_| ()), ErrorArchivos::NoExiste, "quitar lo que ya se movió")?;
        let r = e(v.quitar_directorio(b, b"subdir"), "quitar subdir")?;
        e(v.liberar(r.nodo), "liberar subdir")?;
        let r = e(v.desenlazar(b, b"arch-movido"), "desenlazar")?;
        e(v.liberar(r.nodo), "liberar")?;
        let r = e(v.quitar_directorio(raiz, b"destino"), "quitar destino")?;
        e(v.liberar(r.nodo), "liberar destino")?;
        let r = e(v.quitar_directorio(raiz, b"origen"), "quitar origen")?;
        e(v.liberar(r.nodo), "liberar origen")?;
        carpetas.push((String::from("/chica"), presentes));
        sana(v, "después de renombrar y quitar directorios en línea", detalle)?;
        Ok(dice(
            "crear en línea, llenar hasta salir del nodo, vaciar a medias, renombrar un archivo y un directorio entre directorios en línea, quitar",
            "todo coincide con lo esperado",
        ))
    });

    informe.probar_con("en línea: todo persiste al desmontar y volver a montar", |detalle| {
        let mut v = vol.take().ok_or_else(|| Falla::texto("no hay volumen montado"))?;
        e(v.vaciar(), "vaciar")?;
        let bytes = desmontar(v)?;
        for modo in [OpcionesMontaje::SOLO_LECTURA, OpcionesMontaje::LECTURA_ESCRITURA] {
            let mut r = montar(bytes.clone(), modo)?;
            for (camino, esperado) in &archivos {
                let n = ruta(&mut r, camino)?;
                let t = leer_todo(&mut r, n)?;
                exigir(t == *esperado, || format!("{} tiene {} bytes y debía tener {}", camino, t.len(), esperado.len()))?;
            }
            for (camino, esperados) in &carpetas {
                let d = ruta(&mut r, camino)?;
                let n = nombres_ordenados(&mut r, d, 4)?;
                exigir(n == ordenados(esperados.clone()), || format!("{} lista {:?}", camino, n))?;
            }
            let raiz = r.raiz();
            for nombre in ["origen", "destino"] {
                espera(r.buscar(raiz, nombre.as_bytes()).map(|_| ()), ErrorArchivos::NoExiste, "lo quitado sigue quitado")?;
            }
            sana(&mut r, "datos en línea después de volver a montar", detalle)?;
        }
        Ok(dice("montar de solo lectura y con escritura", format!("{} archivos y {} directorios idénticos", archivos.len(), carpetas.len())))
    });
}

// ---------------------------------------------------------------------------
// Índice por hash: compactar al vaciarse
// ---------------------------------------------------------------------------

fn indice_compactado(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: directorios con índice por hash que se vacían (EXT4.IMG, /docs)");
    informe.probar_con("índice: llenar, vaciar casi todo y comprobar que el directorio se achica", |detalle| {
        let original = cargar(inicio, "ext4.img")?;
        let mut v = montar(original, OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 420);
        let docs = ruta(&mut v, "/docs")?;
        let d0 = e(v.diagnosticar(docs), "diagnosticar /docs")?;
        exigir(d0.indexado, || String::from("/docs debía venir con índice"))?;
        let relleno = |i: usize| format!("relleno-{:04}-con-un-nombre-largo-para-llenar-las-hojas.dat", i);
        let viejo = |i: usize| format!("archivo-con-nombre-bastante-largo-numero-{}.txt", i);
        for i in 0..800usize {
            nuevo_archivo(&mut v, docs, &relleno(i))?;
        }
        let lleno = e(v.diagnosticar(docs), "diagnosticar lleno")?;
        detalle.push(format!("lleno: {} bloques ({} al principio)", lleno.bloques, d0.bloques));
        exigir(lleno.bloques > d0.bloques + 20, || String::from("800 entradas no hicieron crecer el directorio"))?;
        // Se lee a medias y se guarda la posición.
        let mut leidas: Vec<String> = Vec::new();
        let r = e(
            v.leer_directorio(docs, 0, &mut |en| {
                if leidas.len() >= 402 {
                    return false;
                }
                leidas.push(String::from_utf8_lossy(en.nombre).into_owned());
                true
            }),
            "leer a medias",
        )?;
        exigir(!r.termino, || String::from("el directorio terminó antes de las 402 entradas"))?;
        // Quedan 8 de las nuevas y 4 de las viejas.
        let mut quedan: Vec<String> = Vec::new();
        for i in 0..800usize {
            if i % 100 == 0 {
                quedan.push(relleno(i));
            } else {
                let rr = e(v.desenlazar(docs, relleno(i).as_bytes()), "desenlazar relleno")?;
                e(v.liberar(rr.nodo), "liberar")?;
            }
        }
        for i in 1..=DOCS {
            if i % 50 == 0 {
                quedan.push(viejo(i));
            } else {
                let rr = e(v.desenlazar(docs, viejo(i).as_bytes()), "desenlazar viejo")?;
                e(v.liberar(rr.nodo), "liberar")?;
            }
        }
        let vacio = e(v.diagnosticar(docs), "diagnosticar vaciado")?;
        detalle.push(format!("vaciado: {} bloques, con índice: {}", vacio.bloques, vacio.indexado));
        exigir(vacio.bloques * 2 <= lleno.bloques, || format!("quedó en {} bloques de {}", vacio.bloques, lleno.bloques))?;
        let lista = nombres_ordenados(&mut v, docs, 5)?;
        exigir(lista == ordenados(quedan.clone()), || format!("después de vaciar lista {} entradas y se esperaban {}", lista.len(), quedan.len()))?;
        for nombre in &quedan {
            e(v.buscar(docs, nombre.as_bytes()), "buscar lo que quedó")?;
        }
        // La posición guardada antes de compactar sigue valiendo: todo lo que
        // quedó aparece una sola vez, o en lo ya leído o en lo que falta.
        let despues = nombres_desde(&mut v, docs, r.siguiente, 3)?;
        for x in &despues {
            exigir(!leidas.contains(x), || format!("la lectura repite «{}»", x))?;
        }
        for x in &quedan {
            exigir(leidas.contains(x) || despues.contains(x), || format!("la lectura salta «{}»", x))?;
        }
        sana(&mut v, "directorio compactado", detalle)?;
        // Se vuelve a llenar sobre lo compactado.
        for i in 0..300usize {
            let n = format!("segundo-{:04}-con-nombre-largo-para-volver-a-llenar.dat", i);
            nuevo_archivo(&mut v, docs, &n)?;
            quedan.push(n);
        }
        let lista = nombres_ordenados(&mut v, docs, 50)?;
        exigir(lista == ordenados(quedan.clone()), || format!("después de volver a llenar lista {} entradas", lista.len()))?;
        sana(&mut v, "directorio compactado y vuelto a llenar", detalle)?;
        // Y se vacía del todo: vuelve a ser un directorio lineal de un bloque.
        for nombre in quedan.clone() {
            let rr = e(v.desenlazar(docs, nombre.as_bytes()), "desenlazar")?;
            e(v.liberar(rr.nodo), "liberar")?;
        }
        let fin = e(v.diagnosticar(docs), "diagnosticar vacío")?;
        exigir(!fin.indexado && fin.bloques == 1, || format!("vacío por completo quedó con índice {} y {} bloques", fin.indexado, fin.bloques))?;
        exigir(nombres_ordenados(&mut v, docs, 1)?.is_empty(), || String::from("el directorio vacío lista entradas"))?;
        for i in 0..20usize {
            nuevo_archivo(&mut v, docs, &format!("otra-vez-{}", i))?;
        }
        exigir(nombres_ordenados(&mut v, docs, 4)?.len() == 20, || String::from("no se pudo volver a usar el directorio vaciado"))?;
        sana(&mut v, "directorio vaciado y vuelto a usar", detalle)?;
        let bytes = desmontar(v)?;
        let mut r = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let docs = ruta(&mut r, "/docs")?;
        exigir(nombres_ordenados(&mut r, docs, 6)?.len() == 20, || String::from("al volver a montar el directorio no tiene 20 entradas"))?;
        sana(&mut r, "después de volver a montar", detalle)?;
        Ok(dice(
            format!("800 entradas más, vaciar hasta 12 ({} → {} bloques), volver a llenar y vaciar del todo", lleno.bloques, vacio.bloques),
            "queda lineal de un bloque y consistente",
        ))
    });
}

// ---------------------------------------------------------------------------
// Bloques reservados
// ---------------------------------------------------------------------------

fn llenar_hasta_que_no_quepa(v: &mut Vol, f: Nodo, pos: &mut u64) -> Result<(), Falla> {
    let bloque = patron(16_384, 17);
    for _ in 0..5_000 {
        match v.escribir(f, *pos, &bloque) {
            Ok(n) => {
                *pos += n as u64;
                if n < bloque.len() {
                    return Ok(());
                }
            }
            Err(ErrorArchivos::SinEspacio) => return Ok(()),
            Err(er) => return Err(Falla::texto(format!("escribir hasta llenar: {}", er))),
        }
    }
    Err(Falla::texto("el volumen no se llenó"))
}

fn bloques_reservados(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: bloques reservados (EXT4.IMG: resuid 3000, resgid 4000)");
    informe.probar_con("reservados: solo el dueño de la máquina, el usuario y el grupo reservados los usan", |detalle| {
        let original = cargar(inicio, "ext4.img")?;
        let mut v = montar(original, OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 430);
        let reservados = v.bloques_reservados();
        exigir(reservados > 100, || format!("el volumen reserva {} bloques", reservados))?;
        let info = e(v.info_volumen(), "info_volumen")?;
        exigir(info.bloques_disponibles + reservados == info.bloques_libres, || {
            format!("disponibles {} + reservados {} no suman los libres {}", info.bloques_disponibles, reservados, info.bloques_libres)
        })?;
        let raiz = v.raiz();
        let f = nuevo_archivo(&mut v, raiz, "reserva.bin")?;
        let mut pos = 0u64;
        // Sin credencial y con una común: se llena hasta la reserva y no más.
        for cred in [None, Some(Credencial::nueva(1000, 1000))] {
            v.poner_credencial(cred);
            llenar_hasta_que_no_quepa(&mut v, f, &mut pos)?;
            let info = e(v.info_volumen(), "info_volumen")?;
            exigir(info.bloques_libres >= reservados, || format!("quedan {} libres y hay {} reservados", info.bloques_libres, reservados))?;
            exigir(info.bloques_libres < reservados + 64, || format!("quedan {} libres: se paró lejos de la reserva ({})", info.bloques_libres, reservados))?;
            exigir(info.bloques_disponibles < 64, || format!("quedan {} disponibles", info.bloques_disponibles))?;
        }
        espera(v.escribir(f, pos, &[1u8; 4096]).map(|_| ()), ErrorArchivos::SinEspacio, "escribir sin credencial en la reserva")?;
        sana(&mut v, "lleno hasta la reserva", detalle)?;
        // Los que sí pueden: el dueño de la máquina, el usuario reservado, el grupo reservado y un miembro de él.
        let mut miembro = Credencial::nueva(1, 1);
        exigir(miembro.agregar_grupo(4000), || String::from("no se pudo agregar un grupo adicional"))?;
        let quienes: [(&str, Credencial); 4] = [
            ("dueño de la máquina", Credencial::dueno_de_la_maquina(0, 0)),
            ("usuario reservado", Credencial::nueva(3000, 1)),
            ("grupo reservado", Credencial::nueva(1, 4000)),
            ("miembro del grupo reservado", miembro),
        ];
        for (nombre, cred) in quienes {
            let antes = libres(&mut v)?;
            v.poner_credencial(Some(cred));
            let info = e(v.info_volumen(), "info_volumen")?;
            exigir(info.bloques_disponibles == info.bloques_libres, || format!("{}: ve {} disponibles de {} libres", nombre, info.bloques_disponibles, info.bloques_libres))?;
            let n = e(v.escribir(f, pos, &patron(20_480, 23)), &format!("{}: escribir en la reserva", nombre))?;
            pos += n as u64;
            exigir(libres(&mut v)? < antes, || format!("{}: escribir no gastó bloques", nombre))?;
        }
        sana(&mut v, "usando la reserva", detalle)?;
        v.poner_credencial(None);
        e(v.truncar(f, 0), "truncar")?;
        let info = e(v.info_volumen(), "info_volumen")?;
        exigir(info.bloques_disponibles > 100, || String::from("al vaciar no volvieron los disponibles"))?;
        Ok(dice(
            format!("llenar sin credencial y con una común se detiene con {} reservados; cuatro credenciales los pueden usar", reservados),
            "la reserva se respeta y se libera",
        ))
    });
}

// ---------------------------------------------------------------------------
// Tabla de nodos de un grupo sin iniciar
// ---------------------------------------------------------------------------

fn tabla_de_nodos_en_ceros(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: grupos de nodos sin iniciar (EXT4.IMG)");
    informe.probar_con("tabla de nodos: al tomar el primer nodo de un grupo sin iniciar se pone en ceros", |detalle| {
        let mut bytes = cargar(inicio, "ext4.img")?;
        let tb = 1usize << (10 + l32(&bytes, 1024 + 0x18));
        let bpg = l32(&bytes, 1024 + 0x20) as u64;
        let ipg = l32(&bytes, 1024 + 0x28) as u64;
        let tam_nodo = u16::from_le_bytes([bytes[1024 + 0x58], bytes[1024 + 0x59]]) as u64;
        let primero = l32(&bytes, 1024 + 0x14) as u64;
        let total = l32(&bytes, 1024 + 4) as u64;
        let grupos = (total - primero).div_ceil(bpg) as usize;
        let tam_desc = 64usize;
        let gdt = (primero as usize + 1) * tb;
        let banderas = |bytes: &[u8], g: usize| u16::from_le_bytes([bytes[gdt + g * tam_desc + 0x12], bytes[gdt + g * tam_desc + 0x13]]);
        let tabla = |bytes: &[u8], g: usize| (l32(bytes, gdt + g * tam_desc + 8) as u64) | ((l32(bytes, gdt + g * tam_desc + 0x28) as u64) << 32);
        let bloques_tabla = (ipg * tam_nodo).div_ceil(tb as u64) as usize;
        let mut candidatos: Vec<usize> = Vec::new();
        for g in 0..grupos {
            if banderas(&bytes, g) & 1 != 0 && banderas(&bytes, g) & 4 == 0 {
                candidatos.push(g);
            }
        }
        exigir(candidatos.len() >= 2, || format!("la imagen tiene {} grupos sin iniciar y sin ceros", candidatos.len()))?;
        // La tabla de esos grupos trae basura de antes del formato.
        for &g in &candidatos {
            let ini = tabla(&bytes, g) as usize * tb;
            for x in &mut bytes[ini..ini + bloques_tabla * tb] {
                *x = 0xA5;
            }
        }
        let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 440);
        let raiz = v.raiz();
        let d = nuevo_dir(&mut v, raiz, "zona")?;
        for i in 0..5usize {
            con_contenido(&mut v, d, &format!("a{}", i), &patron(100, i))?;
        }
        sana(&mut v, "con un grupo recién iniciado", detalle)?;
        let bytes = desmontar(v)?;
        let mut iniciados = 0usize;
        for &g in &candidatos {
            let ini = tabla(&bytes, g) as usize * tb;
            let sucios = bytes[ini..ini + bloques_tabla * tb].iter().filter(|&&b| b == 0xA5).count();
            if banderas(&bytes, g) & 1 == 0 {
                iniciados += 1;
                exigir(banderas(&bytes, g) & 4 != 0, || format!("el grupo {} salió de «sin iniciar» sin quedar marcado en ceros", g))?;
                exigir(sucios == 0, || format!("el grupo {} quedó con {} bytes de basura en la tabla de nodos", g, sucios))?;
            } else {
                exigir(sucios == bloques_tabla * tb, || format!("el grupo {}, que no se usó, cambió", g))?;
            }
        }
        exigir(iniciados >= 1, || String::from("ningún grupo sin iniciar se usó"))?;
        let mut r = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        let d = ruta(&mut r, "/zona")?;
        exigir(nombres_ordenados(&mut r, d, 2)?.len() == 5, || String::from("zona no tiene sus cinco archivos"))?;
        sana(&mut r, "después de volver a montar", detalle)?;
        Ok(dice(
            format!("{} grupos con la tabla llena de 0xA5; se creó un directorio con cinco archivos", candidatos.len()),
            format!("{} grupo(s) iniciado(s) y puesto(s) en ceros; el resto intacto", iniciados),
        ))
    });
}

// ---------------------------------------------------------------------------
// Commit rápido pendiente
// ---------------------------------------------------------------------------

fn l16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn poner16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn poner32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Una etiqueta del área de commits rápidos: tipo y largo de 16 bits y el valor.
fn tlv(tipo: u16, valor: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + valor.len());
    v.extend_from_slice(&tipo.to_le_bytes());
    v.extend_from_slice(&(valor.len() as u16).to_le_bytes());
    v.extend_from_slice(valor);
    v
}

fn t_nodo(n: u32, crudo: &[u8]) -> Vec<u8> {
    let mut v = n.to_le_bytes().to_vec();
    v.extend_from_slice(crudo);
    tlv(6, &v)
}

fn t_agregar(n: u32, lb: u32, largo: u16, pb: u64) -> Vec<u8> {
    let mut v = n.to_le_bytes().to_vec();
    v.extend_from_slice(&lb.to_le_bytes());
    v.extend_from_slice(&largo.to_le_bytes());
    v.extend_from_slice(&((pb >> 32) as u16).to_le_bytes());
    v.extend_from_slice(&(pb as u32).to_le_bytes());
    tlv(1, &v)
}

fn t_borrar(n: u32, lb: u32, largo: u32) -> Vec<u8> {
    let mut v = n.to_le_bytes().to_vec();
    v.extend_from_slice(&lb.to_le_bytes());
    v.extend_from_slice(&largo.to_le_bytes());
    tlv(2, &v)
}

fn t_nombre(tipo: u16, padre: u32, n: u32, nombre: &str) -> Vec<u8> {
    let mut v = padre.to_le_bytes().to_vec();
    v.extend_from_slice(&n.to_le_bytes());
    v.extend_from_slice(nombre.as_bytes());
    tlv(tipo, &v)
}

/// Un commit rápido completo: cabeza, etiquetas y cola con la suma.
fn flujo_rapido(etiquetas: &[Vec<u8>], tid: u32) -> Vec<u8> {
    let mut cuerpo = Vec::new();
    let mut cabeza = 0u32.to_le_bytes().to_vec();
    cabeza.extend_from_slice(&tid.to_le_bytes());
    cuerpo.extend_from_slice(&tlv(9, &cabeza));
    for t in etiquetas {
        cuerpo.extend_from_slice(t);
    }
    let mut cola = tlv(8, &[0u8; 8]);
    cola.truncate(8);
    cola[4..8].copy_from_slice(&tid.to_le_bytes());
    let suma = crc32c(crc32c(0, &cuerpo), &cola);
    cuerpo.extend_from_slice(&cola);
    cuerpo.extend_from_slice(&suma.to_le_bytes());
    cuerpo
}

const T_RAPIDO: u32 = 1_800_000_500;

/// La imagen EXT4F.IMG con un commit rápido escrito en el área rápida del diario.
struct PlanRapido {
    imagen: Vec<u8>,
    a: u64,
    b: u64,
    nuevo: u32,
    nd: u32,
    enlaces_raiz: u16,
    datos_nuevo: Vec<u8>,
    /// Bloque del volumen donde está el primer bloque del área rápida.
    area0: usize,
}

/// Arma el commit rápido. `malo`: 0 válido; 1 con un byte cambiado después de
/// calcular la suma; 2 con otra secuencia; 3 sin la cola.
fn armar_rapido(inicio: &Inicio, malo: u8) -> Result<PlanRapido, Falla> {
    let base = cargar(inicio, "ext4f.img")?;
    let tb = 1usize << (10 + l32(&base, 1024 + 0x18));
    let tam_nodo = l16(&base, 1024 + 0x58) as usize;
    let mut v = montar(base.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
    reloj(&mut v, 450);
    let raiz = v.raiz();
    let a = ruta(&mut v, "/a.txt")?;
    let b = ruta(&mut v, "/b.txt")?;
    let c = ruta(&mut v, "/c.txt")?;
    let dir = ruta(&mut v, "/dir")?;
    let crudo = |v: &mut Vol, n: Nodo| -> Result<Vec<u8>, Falla> {
        let (bl, off) = e(v.ubicacion_del_nodo(n), "ubicacion_del_nodo")?;
        let ini = bl as usize * tb + off;
        Ok(base[ini..ini + tam_nodo].to_vec())
    };
    let raw_a = crudo(&mut v, a)?;
    let raw_b = crudo(&mut v, b)?;
    let raw_c = crudo(&mut v, c)?;
    let raw_dir = crudo(&mut v, dir)?;
    let raw_raiz = crudo(&mut v, raiz)?;
    // Dos nodos y cuatro bloques libres, como los daría el volumen.
    let n1 = nuevo_archivo(&mut v, raiz, "x1")?;
    escribir_en(&mut v, n1, 0, &vec![1u8; 4 * tb])?;
    let n2 = nuevo_archivo(&mut v, raiz, "x2")?;
    let dg = e(v.diagnosticar(n1), "diagnosticar")?;
    exigir(dg.tramos == 1 && dg.bloques >= 4, || format!("los bloques de prueba no son contiguos ({} tramos)", dg.tramos))?;
    let p = dg.primer_bloque;
    // El diario: superbloque y área rápida.
    let jsb = e(v.bloque_fisico(8, 0), "bloque del superbloque del diario")?.ok_or_else(|| Falla::texto("el diario no tiene bloque 0"))? as usize;
    let largo = be32(&base, jsb * tb + 0x10) as u64;
    let nfc = be32(&base, jsb * tb + 0x54) as u64;
    exigir(nfc >= 2, || format!("el diario de EXT4F.IMG no trae área rápida ({} bloques)", nfc))?;
    let mut area: Vec<usize> = Vec::new();
    for k in 0..nfc - 1 {
        let f = e(v.bloque_fisico(8, largo - nfc + 1 + k), "bloque del área rápida")?.ok_or_else(|| Falla::texto("el área rápida no está mapeada"))?;
        area.push(f as usize);
    }
    let tid = be32(&base, jsb * tb + 0x18) + 1;
    drop(v);

    let util = |r: &[u8]| r[..128 + l16(r, 0x80) as usize].to_vec();
    let mut nuevo_a = raw_a.clone();
    poner32(&mut nuevo_a, 0x04, 10);
    poner16(&mut nuevo_a, 0x1A, 2);
    poner32(&mut nuevo_a, 0x1C, 2);
    poner32(&mut nuevo_a, 0x10, T_RAPIDO);
    let mut nuevo_b = raw_b.clone();
    poner32(&mut nuevo_b, 0x04, 1000);
    poner32(&mut nuevo_b, 0x1C, 2);
    poner32(&mut nuevo_b, 0x10, T_RAPIDO);
    let mut nuevo_c = raw_c.clone();
    poner16(&mut nuevo_c, 0x1A, 0);
    poner32(&mut nuevo_c, 0x14, T_RAPIDO);
    let mut archivo = raw_a.clone();
    poner32(&mut archivo, 0x04, 2000);
    poner16(&mut archivo, 0x1A, 1);
    poner32(&mut archivo, 0x1C, 4);
    poner32(&mut archivo, 0x10, T_RAPIDO);
    poner32(&mut archivo, 0x64, 0x1234);
    let mut carpeta = raw_dir.clone();
    poner32(&mut carpeta, 0x64, 0x5678);
    let enlaces_raiz = l16(&raw_raiz, 0x1A) + 1;
    let mut nueva_raiz = raw_raiz.clone();
    poner16(&mut nueva_raiz, 0x1A, enlaces_raiz);
    poner32(&mut nueva_raiz, 0x10, T_RAPIDO);

    let (n1, n2) = (n1 as u32, n2 as u32);
    let etiquetas = vec![
        t_agregar(a as u32, 0, 1, p + 2),
        t_nodo(a as u32, &util(&nuevo_a)),
        t_borrar(b as u32, 1, 100),
        t_nodo(b as u32, &util(&nuevo_b)),
        t_nodo(n1, &util(&archivo)),
        t_agregar(n1, 0, 2, p),
        t_nombre(3, raiz as u32, n1, "nuevo.txt"),
        t_nodo(n2, &util(&carpeta)),
        t_agregar(n2, 0, 1, p + 3),
        t_nombre(3, raiz as u32, n2, "nd"),
        t_nombre(4, raiz as u32, a as u32, "enlace-a.txt"),
        t_nombre(5, raiz as u32, c as u32, "c.txt"),
        t_nodo(c as u32, &util(&nuevo_c)),
        t_nodo(raiz as u32, &util(&nueva_raiz)),
    ];
    let mut flujo = flujo_rapido(&etiquetas, if malo == 2 { tid + 5 } else { tid });
    if malo == 1 {
        let k = flujo.len() / 2;
        flujo[k] ^= 0x40;
    }
    if malo == 3 {
        let n = flujo.len() - 12;
        flujo.truncate(n);
    }
    exigir(flujo.len() <= area.len() * tb, || format!("el commit rápido mide {} bytes y el área {}", flujo.len(), area.len() * tb))?;
    let datos_nuevo = patron(2000, 5);
    let mut imagen = base;
    imagen[p as usize * tb..p as usize * tb + 2000].copy_from_slice(&datos_nuevo);
    imagen[(p as usize + 2) * tb..(p as usize + 2) * tb + 10].copy_from_slice(b"reubicado\n");
    for (k, trozo) in flujo.chunks(tb).enumerate() {
        imagen[area[k] * tb..area[k] * tb + trozo.len()].copy_from_slice(trozo);
    }
    // El diario declara que trae commits rápidos.
    let inc = be32(&imagen, jsb * tb + 0x28) | 0x20;
    imagen[jsb * tb + 0x28..jsb * tb + 0x2C].copy_from_slice(&inc.to_be_bytes());
    Ok(PlanRapido { imagen, a, b, nuevo: n1, nd: n2, enlaces_raiz, datos_nuevo, area0: area[0] })
}

/// Comprueba lo que el commit rápido dejó.
fn rapido_aplicado(v: &mut Vol, plan: &PlanRapido, detalle: &mut Vec<String>) -> Result<(), Falla> {
    let raiz = v.raiz();
    let n = ruta(v, "/nuevo.txt")?;
    exigir(n == plan.nuevo as u64, || format!("nuevo.txt es el nodo {} y se esperaba {}", n, plan.nuevo))?;
    exigir(leer_todo(v, n)? == plan.datos_nuevo, || String::from("nuevo.txt no tiene sus 2000 bytes"))?;
    let at = e(v.atributos(plan.nuevo as Nodo), "atributos de nuevo.txt")?;
    exigir(at.enlaces == 1 && at.tipo == TipoNodo::Archivo, || String::from("nuevo.txt no es un archivo con un enlace"))?;
    let a = ruta(v, "/a.txt")?;
    exigir(a == plan.a, || String::from("a.txt cambió de nodo"))?;
    exigir(leer_todo(v, a)? == b"reubicado\n", || String::from("a.txt no quedó en su bloque nuevo con 10 bytes"))?;
    let at = e(v.atributos(a), "atributos de a.txt")?;
    exigir(at.enlaces == 2, || format!("a.txt tiene {} enlaces", at.enlaces))?;
    exigir(ruta(v, "/enlace-a.txt")? == a, || String::from("enlace-a.txt no es el mismo nodo que a.txt"))?;
    let b = ruta(v, "/b.txt")?;
    exigir(b == plan.b, || String::from("b.txt cambió de nodo"))?;
    exigir(leer_todo(v, b)? == vec![b'b'; 1000], || String::from("b.txt no quedó con 1000 bytes"))?;
    espera(v.buscar(raiz, b"c.txt").map(|_| ()), ErrorArchivos::NoExiste, "c.txt desenlazado")?;
    let nd = ruta(v, "/nd")?;
    exigir(nd == plan.nd as u64, || String::from("nd no es el nodo esperado"))?;
    exigir(e(v.atributos(nd), "atributos de nd")?.tipo == TipoNodo::Directorio, || String::from("nd no es un directorio"))?;
    exigir(e(v.buscar(nd, b".."), "buscar ..")? == raiz, || String::from("el «..» de nd no es la raíz"))?;
    exigir(nombres_ordenados(v, nd, 1)?.is_empty(), || String::from("nd no está vacío"))?;
    let ar = e(v.atributos(raiz), "atributos de la raíz")?;
    exigir(ar.enlaces == plan.enlaces_raiz as u32, || format!("la raíz tiene {} enlaces y se esperaban {}", ar.enlaces, plan.enlaces_raiz))?;
    sana(v, "con el commit rápido aplicado", detalle)?;
    Ok(())
}

/// Comprueba que no se aplicó nada del commit rápido.
fn rapido_ignorado(v: &mut Vol, detalle: &mut Vec<String>) -> Result<(), Falla> {
    let raiz = v.raiz();
    espera(v.buscar(raiz, b"nuevo.txt").map(|_| ()), ErrorArchivos::NoExiste, "nuevo.txt no debía existir")?;
    espera(v.buscar(raiz, b"nd").map(|_| ()), ErrorArchivos::NoExiste, "nd no debía existir")?;
    ruta(v, "/c.txt")?;
    let a = ruta(v, "/a.txt")?;
    let esperado = bloque_hasta(b"contenido del diario\n", b"contenido original\n".len());
    exigir(leer_todo(v, a)? == esperado, || String::from("a.txt no tiene lo que dejó la transacción normal del diario"))?;
    let b = ruta(v, "/b.txt")?;
    exigir(leer_todo(v, b)?.len() == 3000, || String::from("b.txt cambió"))?;
    sana(v, "sin el commit rápido", detalle)?;
    Ok(())
}

fn commit_rapido(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: commit rápido pendiente (EXT4F.IMG con un commit rápido armado por la prueba)");
    let mut plan: Option<PlanRapido> = None;

    informe.probar_con("commit rápido: montaje de solo lectura lo aplica en memoria sin escribir", |detalle| {
        let p = armar_rapido(inicio, 0)?;
        let antes = huella(&p.imagen);
        let mut v = montar(p.imagen.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        for av in v.avisos() {
            detalle.push(format!("aviso: {}", av));
        }
        exigir(v.avisos().iter().any(|x| x.contains("commits rápidos")), || String::from("no avisó del commit rápido"))?;
        rapido_aplicado(&mut v, &p, detalle)?;
        exigir(v.aparato().bloques_escritos == 0, || format!("se escribieron {} bloques", v.aparato().bloques_escritos))?;
        let bytes = desmontar(v)?;
        exigir(huella(&bytes) == antes, || String::from("el disco cambió en un montaje de solo lectura"))?;
        plan = Some(p);
        Ok(dice(
            "dos archivos nuevos y un directorio, un mapa cambiado, uno recortado, un enlace duro y un nombre quitado",
            "se ve todo aplicado y el disco queda idéntico",
        ))
    });

    informe.probar_con("commit rápido: montaje con escritura lo reproduce, lo invalida y todo persiste", |detalle| {
        let p = plan.as_ref().ok_or_else(|| Falla::texto("no hay plan de commit rápido"))?;
        let mut v = montar(p.imagen.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 451);
        for av in v.avisos() {
            detalle.push(format!("aviso: {}", av));
        }
        exigir(v.avisos().iter().any(|x| x.contains("commits rápidos")), || String::from("no avisó del commit rápido"))?;
        rapido_aplicado(&mut v, p, detalle)?;
        let raiz = v.raiz();
        con_contenido(&mut v, raiz, "despues.bin", &patron(5000, 9))?;
        e(v.vaciar(), "vaciar")?;
        let bytes = desmontar(v)?;
        let area_ceros = bytes[p.area0 * 1024..p.area0 * 1024 + 1024].iter().all(|&x| x == 0);
        exigir(area_ceros, || String::from("el área rápida no quedó invalidada"))?;
        let mut r = montar(bytes.clone(), OpcionesMontaje::SOLO_LECTURA)?;
        exigir(!r.avisos().iter().any(|x| x.contains("pendientes")), || format!("quedó algo pendiente: {:?}", r.avisos()))?;
        rapido_aplicado(&mut r, p, detalle)?;
        let n = ruta(&mut r, "/despues.bin")?;
        exigir(leer_todo(&mut r, n)? == patron(5000, 9), || String::from("el archivo de después no persistió"))?;
        Ok(dice("reproducir, escribir más, desmontar y volver a montar", "queda aplicado, invalidado y consistente"))
    });

    informe.probar_con("commit rápido: sin su cola, con la suma mal o con otra secuencia no se aplica nada", |detalle| {
        for (malo, que) in [(1u8, "la suma mal"), (2, "otra secuencia"), (3, "sin cola")] {
            let p = armar_rapido(inicio, malo)?;
            for modo in [OpcionesMontaje::SOLO_LECTURA, OpcionesMontaje::LECTURA_ESCRITURA] {
                let mut v = montar(p.imagen.clone(), modo)?;
                rapido_ignorado(&mut v, detalle).map_err(|f| Falla::texto(format!("{}: {}", que, f)))?;
                exigir(!v.avisos().iter().any(|x| x.contains("commits rápidos")), || format!("{}: avisó de un commit rápido", que))?;
            }
        }
        Ok(dice("tres commits rápidos dañados, en los dos modos de montaje", "ninguno se aplica y el volumen queda consistente"))
    });

    informe.probar_con("commit rápido: un corte de luz en cualquier escritura del montaje no lo pierde", |detalle| {
        let p = plan.as_ref().ok_or_else(|| Falla::texto("no hay plan de commit rápido"))?;
        let total = {
            let datos = Rc::new(RefCell::new(disco_de(p.imagen.clone())?));
            let quedan = Rc::new(Cell::new(u64::MAX / 2));
            let v = ext4::montar(Corte { datos: datos.clone(), quedan: quedan.clone() }, OpcionesMontaje::LECTURA_ESCRITURA)
                .map_err(|er| Falla::texto(format!("montar: {}", er)))?;
            let (_, r) = v.desmontar();
            r.map_err(|er| Falla::texto(format!("desmontar: {}", er)))?;
            u64::MAX / 2 - quedan.get()
        };
        detalle.push(format!("montar y desmontar hacen {} escrituras", total));
        exigir(total > 10, || format!("solo {} escrituras", total))?;
        let mut probados = 0u32;
        let mut cortados = 0u32;
        for k in 0..=total + 2 {
            let datos = Rc::new(RefCell::new(disco_de(p.imagen.clone())?));
            let quedan = Rc::new(Cell::new(k));
            let r = ext4::montar(Corte { datos: datos.clone(), quedan: quedan.clone() }, OpcionesMontaje::LECTURA_ESCRITURA);
            let completo = match r {
                Ok(v) => {
                    let (_, r) = v.desmontar();
                    r.is_ok()
                }
                Err(_) => false,
            };
            if !completo {
                cortados += 1;
            }
            let bytes = datos.borrow().datos().to_vec();
            // El próximo arranque: todo el commit rápido tiene que estar.
            let mut v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA).map_err(|f| Falla::texto(format!("corte en {}: {}", k, f)))?;
            rapido_aplicado(&mut v, p, &mut Vec::new()).map_err(|f| Falla::texto(format!("corte en {}: {}", k, f)))?;
            probados += 1;
        }
        Ok(dice(
            format!("{} cortes entre 0 y {} escrituras del montaje", probados, total),
            format!("el commit rápido quedó aplicado entero en todos ({} interrumpieron el montaje)", cortados),
        ))
    });
}

// ---------------------------------------------------------------------------
// Diario en otro aparato
// ---------------------------------------------------------------------------

/// Un disco en memoria que se puede mirar desde afuera después de desmontar.
struct Compartido {
    datos: Rc<RefCell<Disco>>,
}

impl AparatoBloques for Compartido {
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
        self.datos.borrow_mut().escribir(bloque, origen)
    }
    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }
}

fn compartido(bytes: Vec<u8>) -> Result<Rc<RefCell<Disco>>, Falla> {
    Ok(Rc::new(RefCell::new(disco_de(bytes)?)))
}

type VolX = ext4::Volumen<Disco>;

fn montar_con_diario(volumen: Vec<u8>, diario: &Rc<RefCell<Disco>>, opciones: OpcionesMontaje) -> Result<VolX, Falla> {
    let disco = disco_de(volumen)?;
    ext4::montar_con_diario(disco, Compartido { datos: diario.clone() }, opciones).map_err(|er| Falla::texto(format!("montar con diario: {}", er)))
}

fn diario_externo(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("ext4: diario en otro aparato (EXT4X.IMG con su aparato de diario DIARIO.IMG)");
    const ORIGINAL: &[u8] = b"contenido original\n";
    // La transacción del diario reemplaza el bloque de a.txt sin tocar su
    // nodo: se lee el bloque nuevo hasta el tamaño viejo.
    let del_diario = bloque_hasta(b"contenido del diario\n", ORIGINAL.len());

    informe.probar_con("diario externo: sin el aparato del diario se monta de solo lectura con el motivo", |detalle| {
        let volumen = cargar(inicio, "ext4x.img")?;
        let antes = huella(&volumen);
        for modo in [OpcionesMontaje::SOLO_LECTURA, OpcionesMontaje::LECTURA_ESCRITURA] {
            let mut v = montar(volumen.clone(), modo)?;
            let motivo = v.motivo_solo_lectura().map(String::from).unwrap_or_default();
            detalle.push(format!("motivo: {}", motivo));
            if !modo.solo_lectura {
                exigir(motivo.contains("otro aparato"), || format!("el motivo de solo lectura no explica el diario: {:?}", motivo))?;
            }
            exigir(e(v.info_volumen(), "info")?.solo_lectura, || String::from("debía quedar de solo lectura"))?;
            let a = ruta(&mut v, "/a.txt")?;
            exigir(leer_todo(&mut v, a)? == ORIGINAL, || String::from("sin el diario no debía verse la transacción pendiente"))?;
            let raiz = v.raiz();
            espera(
                v.crear(raiz, b"no", &NodoNuevo::archivo(Permisos(0o644), 0, 0)).map(|_| ()),
                ErrorArchivos::SoloLectura,
                "crear sin el aparato del diario",
            )?;
            let bytes = desmontar(v)?;
            exigir(huella(&bytes) == antes, || String::from("el disco cambió"))?;
        }
        Ok(dice("pedir solo lectura y lectura y escritura sin entregar el diario", "solo lectura con el motivo y el disco intacto"))
    });

    informe.probar_con("diario externo: con el aparato de solo lectura reproduce en memoria", |detalle| {
        let volumen = cargar(inicio, "ext4x.img")?;
        let diario = compartido(cargar(inicio, "diario.img")?)?;
        let antes_v = huella(&volumen);
        let antes_d = huella(diario.borrow().datos());
        let mut v = montar_con_diario(volumen, &diario, OpcionesMontaje::SOLO_LECTURA)?;
        for av in v.avisos() {
            detalle.push(format!("aviso: {}", av));
        }
        exigir(v.avisos().iter().any(|x| x.contains("diario")), || String::from("no avisó del diario"))?;
        let a = ruta(&mut v, "/a.txt")?;
        exigir(leer_todo(&mut v, a)? == del_diario, || String::from("a.txt no tiene lo que trae el diario externo"))?;
        let o = ruta(&mut v, "/otro.txt")?;
        exigir(leer_todo(&mut v, o)? == b"otro archivo\n", || String::from("otro.txt cambió"))?;
        sana(&mut v, "con el diario externo en memoria", detalle)?;
        exigir(v.aparato().bloques_escritos == 0, || String::from("se escribió en el volumen"))?;
        let bytes = desmontar(v)?;
        exigir(huella(&bytes) == antes_v, || String::from("el volumen cambió en un montaje de solo lectura"))?;
        exigir(huella(diario.borrow().datos()) == antes_d, || String::from("el aparato del diario cambió en un montaje de solo lectura"))?;
        Ok(dice("reproducir una transacción del aparato del diario solo en memoria", "ninguno de los dos aparatos cambia"))
    });

    informe.probar_con("diario externo: con escritura reproduce, escribe por el otro aparato y deja todo limpio", |detalle| {
        let volumen = cargar(inicio, "ext4x.img")?;
        let diario = compartido(cargar(inicio, "diario.img")?)?;
        let antes_d = huella(diario.borrow().datos());
        let mut v = montar_con_diario(volumen, &diario, OpcionesMontaje::LECTURA_ESCRITURA)?;
        reloj(&mut v, 460);
        exigir(v.avisos().iter().any(|x| x.contains("reprodujeron")), || format!("no avisó que reprodujo: {:?}", v.avisos()))?;
        exigir(v.tiene_diario(), || String::from("el volumen no usa su diario"))?;
        let a = ruta(&mut v, "/a.txt")?;
        exigir(leer_todo(&mut v, a)? == del_diario, || String::from("a.txt no tiene lo que trae el diario"))?;
        sana(&mut v, "después de reproducir", detalle)?;
        let raiz = v.raiz();
        let datos = patron(150_000, 31);
        con_contenido(&mut v, raiz, "por-el-diario-externo.bin", &datos)?;
        nuevo_dir(&mut v, raiz, "carpeta")?;
        e(v.vaciar(), "vaciar")?;
        exigir(v.transacciones_confirmadas() > 0, || String::from("no confirmó ninguna transacción"))?;
        let (disco, extra, r) = v.desmontar_con_diario();
        r.map_err(|er| Falla::texto(format!("desmontar: {}", er)))?;
        exigir(extra.is_some(), || String::from("desmontar no devolvió el aparato del diario"))?;
        exigir(huella(diario.borrow().datos()) != antes_d, || String::from("el aparato del diario no recibió ninguna transacción"))?;
        let bytes = disco.en_datos();
        // Volver a montar con el diario: limpio y con todo.
        let mut r = montar_con_diario(bytes.clone(), &diario, OpcionesMontaje::SOLO_LECTURA)?;
        exigir(!r.avisos().iter().any(|x| x.contains("pendientes") || x.contains("reprodujeron")), || format!("el diario seguía pendiente: {:?}", r.avisos()))?;
        let n = ruta(&mut r, "/por-el-diario-externo.bin")?;
        exigir(leer_todo(&mut r, n)? == datos, || String::from("el archivo nuevo no persistió"))?;
        sana(&mut r, "después de volver a montar con el diario", detalle)?;
        drop(r);
        // Sin el diario, un volumen limpio se sigue montando de solo lectura con el motivo.
        let mut s = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
        exigir(s.motivo_solo_lectura().is_some_and(|m| m.contains("otro aparato")), || String::from("sin diario no explicó el motivo"))?;
        let n = ruta(&mut s, "/por-el-diario-externo.bin")?;
        exigir(leer_todo(&mut s, n)? == datos, || String::from("sin el diario no se lee lo escrito"))?;
        sana(&mut s, "sin el diario, de solo lectura", detalle)?;
        Ok(dice("reproducir, escribir 150000 bytes y un directorio, desmontar y volver a montar con y sin el diario", "queda limpio y todo persiste"))
    });

    informe.probar_con("diario externo: un aparato que no es el diario del volumen se rechaza", |_detalle| {
        let volumen = cargar(inicio, "ext4x.img")?;
        let bueno = cargar(inicio, "diario.img")?;
        let casos: Vec<(&str, Vec<u8>)> = {
            let mut otro_uuid = bueno.clone();
            otro_uuid[1024 + 0x68] ^= 0xFF;
            let mut sin_usuario = bueno.clone();
            for x in &mut sin_usuario[2 * 1024 + 0x100..2 * 1024 + 0x110] {
                *x = 0x11;
            }
            vec![
                ("otro UUID de diario", otro_uuid),
                ("el volumen no figura entre los usuarios", sin_usuario),
                ("un volumen ext4 común en vez del diario", cargar(inicio, "ext4.img")?),
                ("un aparato en ceros", vec![0u8; bueno.len()]),
            ]
        };
        for (que, bytes) in casos {
            let diario = compartido(bytes)?;
            for modo in [OpcionesMontaje::SOLO_LECTURA, OpcionesMontaje::LECTURA_ESCRITURA] {
                let disco = disco_de(volumen.clone())?;
                let r = ext4::montar_con_diario(disco, Compartido { datos: diario.clone() }, modo);
                exigir(r.is_err(), || format!("{}: se montó con un diario que no es el del volumen", que))?;
            }
        }
        // El aparato del diario no es un sistema de archivos.
        let r = ext4::montar(disco_de(bueno)?, OpcionesMontaje::SOLO_LECTURA);
        exigir(matches!(r, Err(ErrorArchivos::NoSoportado)), || String::from("montar el aparato del diario como volumen no dio NoSoportado"))?;
        Ok(dice("cuatro aparatos que no son el diario y el diario montado como volumen", "todos se rechazan sin escribir"))
    });
}
