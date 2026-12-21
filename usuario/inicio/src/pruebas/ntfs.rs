//! El sistema de archivos NTFS (`usuario/ntfs`) sobre discos en memoria.
//!
//! Dos orígenes, ninguno toca un disco ni un aparato de almacenamiento:
//! - `NTFS.IMG`, que `construir.sh` arma con `herramientas/crear-imagen-ntfs`
//!   (la misma pieza `usuario/ntfs`, su formateador y su escritor) y mete al
//!   paquete de arranque. Se copia a memoria propia y se monta como
//!   `DiscoMemoria`. No es un NTFS hecho por Windows; comprobar la pieza contra
//!   uno queda para cuando exista.
//! - Discos en memoria que la propia prueba formatea.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use ntfs::archivos::{
    Capacidades, Cambios, ErrorArchivos, NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos, Tiempo, TipoNodo,
};
use ntfs::{DiscoMemoria, OpcionesFormato, Volumen, formatear, reconocer};
use nv::Inicio;

use crate::informe::{Falla, Informe, dice, exigir};

type Vol = Volumen<DiscoMemoria<Vec<u8>>>;
type R = Result<String, Falla>;

/// Lo que `construir.sh` pone en la imagen.
const LEEME: &[u8] = b"Nuvarok: volumen NTFS de prueba.\n";
const LARGO: &[u8] = b"contenido del archivo de nombre largo\n";
const DIR_DOCS: &str = "Documentos con nombre largo";
const NOMBRE_LARGO: &str = "Archivo de prueba con un nombre bastante largo \u{f1}and\u{fa}.txt";
const CANTIDAD_LINEAS: usize = 2000;
const MUCHOS: usize = 400;
const ENLACES: usize = 60;
const TAM_DISPERSO: u64 = 4 * 1024 * 1024;
const POS_DISPERSO: u64 = 3 * 1024 * 1024;
const TAM_FRAGMENTADO: usize = 40 * 4096;
const TEXTO_FLUJO: &[u8] = b"texto del flujo con nombre";
const HORA_BASE: i64 = 1_766_000_000;

// ---------------------------------------------------------------------------
// Ayudas
// ---------------------------------------------------------------------------

trait ConNtfs<T> {
    fn ntfs(self, que: &str) -> Result<T, Falla>;
}

impl<T> ConNtfs<T> for Result<T, ErrorArchivos> {
    fn ntfs(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
    }
}

fn espera_error<T>(r: Result<T, ErrorArchivos>, esperado: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

fn lineas() -> Vec<u8> {
    let mut v = Vec::with_capacity(CANTIDAD_LINEAS * 12);
    for i in 0..CANTIDAD_LINEAS {
        v.extend_from_slice(format!("linea {:05}\n", i).as_bytes());
    }
    v
}

fn patron(desde: usize, largo: usize) -> Vec<u8> {
    (desde..desde + largo).map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8).collect()
}

fn montar(bytes: Vec<u8>, opciones: OpcionesMontaje) -> Result<Vol, Falla> {
    let disco = DiscoMemoria::nuevo(bytes, 512).ok_or_else(|| Falla::texto("el disco no mide un múltiplo de 512 bytes"))?;
    match Volumen::montar_detallado(disco, opciones) {
        Ok(v) => Ok(v),
        Err(e) => Err(Falla::texto(format!("montar: {}: {}", e.error, e.detalle))),
    }
}

/// Desmonta y vuelve a montar con escritura, exigiendo que quede limpio.
fn remontar(v: Vol) -> Result<Vol, Falla> {
    let bytes = v.en_aparato().en_datos();
    let v = montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)?;
    if let Some(m) = v.motivo_solo_lectura() {
        return Err(Falla::texto(format!("tras desmontar limpio, al montar quedó de solo lectura: {}", m)));
    }
    Ok(v)
}

fn nuevo_disco(mib: usize, cluster: u32, registro: u32, etiqueta: &str) -> Result<Vol, Falla> {
    let disco = DiscoMemoria::nuevo(vec![0u8; mib * 1024 * 1024], 512).ok_or_else(|| Falla::texto("disco en memoria"))?;
    let opciones = OpcionesFormato {
        etiqueta: etiqueta.as_bytes().to_vec(),
        tam_cluster: cluster,
        tam_registro: registro,
        hora: Tiempo::de_segundos(HORA_BASE),
        ..OpcionesFormato::default()
    };
    let disco = match formatear(disco, &opciones) {
        Ok(d) => d,
        Err(e) => return Err(Falla::texto(format!("formatear: {}", e.error))),
    };
    let bytes = disco.en_datos();
    montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)
}

fn volumen(v: &mut Option<Vol>) -> Result<&mut Vol, Falla> {
    v.as_mut().ok_or_else(|| Falla::texto("el volumen no quedó montado en una prueba anterior"))
}

fn crear(v: &mut Vol, dir: u64, nombre: &str, contenido: &[u8]) -> Result<u64, Falla> {
    let n = v.crear(dir, nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)).ntfs(&format!("crear {}", nombre))?;
    escribir_todo(v, n, 0, contenido)?;
    Ok(n)
}

fn escribir_todo(v: &mut Vol, n: u64, desde: u64, contenido: &[u8]) -> Result<(), Falla> {
    let mut hecho = 0;
    while hecho < contenido.len() {
        let k = v.escribir(n, desde + hecho as u64, &contenido[hecho..]).ntfs("escribir")?;
        exigir(k > 0, || String::from("escribir no avanzó"))?;
        hecho += k;
    }
    Ok(())
}

fn carpeta(v: &mut Vol, dir: u64, nombre: &str) -> Result<u64, Falla> {
    v.crear(dir, nombre.as_bytes(), &NodoNuevo::directorio(Permisos(0o755), 0, 0)).ntfs(&format!("crear directorio {}", nombre))
}

fn leer_todo(v: &mut Vol, n: u64) -> Result<Vec<u8>, Falla> {
    let tam = v.atributos(n).ntfs("atributos")?.tamano as usize;
    let mut b = vec![0u8; tam];
    let mut hecho = 0;
    while hecho < tam {
        let k = v.leer(n, hecho as u64, &mut b[hecho..]).ntfs("leer")?;
        if k == 0 {
            break;
        }
        hecho += k;
    }
    b.truncate(hecho);
    Ok(b)
}

/// Quita un directorio vacío y libera el nodo huérfano que queda.
fn quitar_carpeta(v: &mut Vol, dir: u64, nombre: &str) -> Result<(), Falla> {
    let d = v.quitar_directorio(dir, nombre.as_bytes()).ntfs(&format!("quitar el directorio {}", nombre))?;
    exigir(d.quedo_huerfano(), || format!("{} no quedó huérfano: {:?}", nombre, d))?;
    v.liberar(d.nodo).ntfs(&format!("liberar el directorio {}", nombre))
}

fn buscar(v: &mut Vol, dir: u64, nombre: &str) -> Result<u64, Falla> {
    v.buscar(dir, nombre.as_bytes()).ntfs(&format!("buscar «{}»", nombre))
}

/// Una ruta de nombres separados por `/`, desde la raíz.
fn ruta(v: &mut Vol, r: &str) -> Result<u64, Falla> {
    let mut n = v.raiz();
    for parte in r.split('/').filter(|p| !p.is_empty()) {
        n = buscar(v, n, parte)?;
    }
    Ok(n)
}

/// Los nombres de un directorio (sin `.` ni `..`), en el orden en que salen,
/// pidiendo `por_vez` entradas en cada llamada y siguiendo de donde quedó.
fn listar(v: &mut Vol, dir: u64, por_vez: usize) -> Result<Vec<(String, u64, TipoNodo)>, Falla> {
    let mut salida: Vec<(String, u64, TipoNodo)> = Vec::new();
    let mut pos = 0u64;
    for _ in 0..1_000_000 {
        let mut en_esta = 0usize;
        let r = v
            .leer_directorio(dir, pos, &mut |e| {
                // Una entrada que se rechaza no cuenta como leída.
                if en_esta >= por_vez {
                    return false;
                }
                if e.nombre != b"." && e.nombre != b".." {
                    salida.push((String::from_utf8_lossy(e.nombre).into_owned(), e.nodo, e.tipo));
                }
                en_esta += 1;
                true
            })
            .ntfs("leer_directorio")?;
        if r.termino {
            return Ok(salida);
        }
        exigir(r.siguiente != pos || r.entregadas > 0, || String::from("leer_directorio no avanza"))?;
        pos = r.siguiente;
    }
    Err(Falla::texto("leer_directorio no termina"))
}

fn revisar(v: &mut Vol, cuando: &str) -> Result<String, Falla> {
    let r = v.comprobar().ntfs("comprobar")?;
    if !r.es_correcta() {
        let mut m = format!("{}: la revisión encontró {} problemas", cuando, r.total_problemas);
        for p in r.problemas.iter().take(8) {
            m.push_str("\n      - ");
            m.push_str(p);
        }
        return Err(Falla::texto(m));
    }
    Ok(format!(
        "{} registros en uso, {} directorios, {} archivos, {} entradas de índice, {} clústeres en uso",
        r.registros_en_uso, r.directorios, r.archivos, r.entradas_de_indice, r.clusteres_en_uso
    ))
}

fn ordenado(nombres: &[(String, u64, TipoNodo)]) -> bool {
    nombres.windows(2).all(|p| {
        let a = p[0].0.to_uppercase();
        let b = p[1].0.to_uppercase();
        a < b || (a == b && p[0].0 < p[1].0)
    })
}

// ---------------------------------------------------------------------------
// La sección
// ---------------------------------------------------------------------------

pub fn ejecutar(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("sistema de archivos NTFS (disco en memoria)");
    let memoria = inicio.programas().find(|(n, _)| *n == "ntfs.img").map(|(_, m)| m);
    let mut vol: Option<Vol> = None;
    let mut original: Vec<u8> = Vec::new();

    informe.probar_con("ntfs: montar NTFS.IMG", |detalle| {
        let m = memoria.ok_or_else(|| Falla::con_error("ntfs.img no vino en el paquete de arranque", nv::Error::NoEncontrado))?;
        let tamano = m.tamano().map_err(|e| Falla::con_error("MemoriaTamano", e))? as usize;
        let mut bytes = vec![0u8; tamano - tamano % 512];
        m.leer(0, &mut bytes).map_err(|e| Falla::con_error("MemoriaLeer", e))?;
        original = bytes.clone();
        let mut disco = DiscoMemoria::nuevo(bytes, 512).ok_or_else(|| Falla::texto("la imagen no mide un múltiplo de 512 bytes"))?;
        exigir(reconocer(&mut disco), || String::from("reconocer no reconoce la imagen NTFS"))?;
        let mut v = match Volumen::montar_detallado(disco, OpcionesMontaje::LECTURA_ESCRITURA) {
            Ok(v) => v,
            Err(e) => return Err(Falla::texto(format!("montar: {}: {}", e.error, e.detalle))),
        };
        v.poner_hora(Tiempo::de_segundos(HORA_BASE + 1000));
        let g = *v.geometria();
        detalle.push(format!(
            "{} sectores de {} bytes, clúster de {}, registro de {}, bloque de índice de {}, $MFT en el clúster {}",
            g.total_sectores, g.bytes_sector, g.bytes_cluster, g.tam_registro, g.tam_indice, g.mft_lcn
        ));
        exigir(v.version() == (3, 1), || format!("versión {:?}, se esperaba (3, 1)", v.version()))?;
        exigir(v.etiqueta().como_bytes() == b"PRUEBA-NTFS", || format!("etiqueta {:?}", v.etiqueta().como_texto()))?;
        exigir(v.motivo_solo_lectura().is_none(), || format!("quedó de solo lectura: {:?}", v.motivo_solo_lectura()))?;
        exigir(!v.solo_lectura(), || String::from("solo_lectura() dice que sí"))?;
        let info = v.info_volumen().ntfs("info_volumen")?;
        exigir(info.formato == "ntfs", || format!("formato «{}»", info.formato))?;
        exigir(info.tamano_bloque == g.bytes_cluster, || format!("tamaño de bloque {}", info.tamano_bloque))?;
        exigir(info.bloques_libres > 0 && info.bloques_libres < info.bloques_totales, || {
            format!("{} libres de {}", info.bloques_libres, info.bloques_totales)
        })?;
        let c = v.capacidades();
        for (cap, nombre) in [
            (Capacidades::ENLACES_DUROS, "ENLACES_DUROS"),
            (Capacidades::ENLACES_SIMBOLICOS, "ENLACES_SIMBOLICOS"),
            (Capacidades::TIEMPO_CREACION, "TIEMPO_CREACION"),
            (Capacidades::BORRAR_ABIERTOS, "BORRAR_ABIERTOS"),
            (Capacidades::HUECOS, "HUECOS"),
            (Capacidades::PRESERVA_MAYUSCULAS, "PRESERVA_MAYUSCULAS"),
        ] {
            exigir(c.contiene(cap), || format!("falta la capacidad {}", nombre))?;
        }
        for (cap, nombre) in [(Capacidades::PERMISOS, "PERMISOS"), (Capacidades::DUENOS, "DUENOS"), (Capacidades::MAYUSCULAS, "MAYUSCULAS")] {
            exigir(!c.contiene(cap), || format!("no debía tener la capacidad {}", nombre))?;
        }
        let medido = format!("«{}» NTFS {}.{}, {} clústeres libres de {}", v.etiqueta().como_texto().unwrap_or("?"), v.version().0, v.version().1, info.bloques_libres, info.bloques_totales);
        vol = Some(v);
        Ok(dice("monta la imagen copiada a un disco en memoria", medido))
    });

    informe.probar("ntfs: revisar el volumen recién montado", || {
        let v = volumen(&mut vol)?;
        let r = revisar(v, "volumen recién montado")?;
        Ok(dice("comprobar() sin problemas", r))
    });

    informe.probar("ntfs: leer los archivos conocidos", || {
        let v = volumen(&mut vol)?;
        leer_conocidos(v)
    });

    informe.probar_con("ntfs: listar directorios", |detalle| {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        let completa = listar(v, raiz, usize::MAX)?;
        for (n, nodo, t) in &completa {
            detalle.push(format!("{} (nodo {}, {:?})", n, nodo, t));
        }
        let nombres: Vec<&str> = completa.iter().map(|(n, _, _)| n.as_str()).collect();
        for esperado in [
            "LEEME.TXT", DIR_DOCS, "VACIO.DAT", "DISPERSO.BIN", "Muchos", "con-flujo.txt", "enlace", "fragmentado.bin", "intercalado.bin", "Enlaces",
        ] {
            exigir(nombres.contains(&esperado), || format!("falta «{}» en la raíz", esperado))?;
        }
        exigir(!nombres.iter().any(|n| n.starts_with('$')), || String::from("la raíz muestra archivos del sistema"))?;
        exigir(completa.len() == 10, || format!("la raíz tiene {} entradas y debía tener 10: {:?}", completa.len(), nombres))?;
        exigir(ordenado(&completa), || String::from("la raíz no sale en orden"))?;
        let tipo = |n: &str| completa.iter().find(|(x, _, _)| x == n).map(|(_, _, t)| *t);
        exigir(tipo("enlace") == Some(TipoNodo::EnlaceSimbolico), || String::from("«enlace» no sale como enlace simbólico"))?;
        exigir(tipo("Muchos") == Some(TipoNodo::Directorio), || String::from("«Muchos» no sale como directorio"))?;
        exigir(tipo("LEEME.TXT") == Some(TipoNodo::Archivo), || String::from("LEEME.TXT no sale como archivo"))?;
        // El mismo directorio pedido de a siete entradas, de a una y de golpe.
        let muchos = ruta(v, "Muchos")?;
        let todo = listar(v, muchos, usize::MAX)?;
        exigir(todo.len() == MUCHOS, || format!("Muchos tiene {} entradas y debía tener {}", todo.len(), MUCHOS))?;
        exigir(ordenado(&todo), || String::from("Muchos no sale en orden"))?;
        for por_vez in [1usize, 7, 64] {
            let partes = listar(v, muchos, por_vez)?;
            exigir(partes == todo, || format!("pidiendo de a {} sale distinto que de golpe", por_vez))?;
        }
        let docs = ruta(v, DIR_DOCS)?;
        let d = listar(v, docs, 1)?;
        exigir(d.len() == 3, || format!("{} tiene {} entradas y debía tener 3", DIR_DOCS, d.len()))?;
        Ok(dice(
            "la raíz, un directorio de 400 entradas de a 1, 7 y 64 por llamada",
            format!("{} entradas en la raíz y {} en Muchos, en orden", completa.len(), todo.len()),
        ))
    });

    informe.probar("ntfs: buscar sin distinguir mayúsculas y con nombres largos", || {
        let v = volumen(&mut vol)?;
        let raiz = v.raiz();
        let a = buscar(v, raiz, "LEEME.TXT")?;
        let b = buscar(v, raiz, "leeme.txt")?;
        let c = buscar(v, raiz, "LeEmE.tXt")?;
        exigir(a == b && b == c, || String::from("LEEME.TXT en distintas mayúsculas da nodos distintos"))?;
        let docs = buscar(v, raiz, "DOCUMENTOS CON NOMBRE LARGO")?;
        exigir(docs == ruta(v, DIR_DOCS)?, || String::from("el directorio por mayúsculas no es el mismo"))?;
        let mayus = NOMBRE_LARGO.to_uppercase();
        let l1 = buscar(v, docs, NOMBRE_LARGO)?;
        let l2 = buscar(v, docs, &mayus)?;
        exigir(l1 == l2, || format!("«{}» y «{}» dan nodos distintos", NOMBRE_LARGO, mayus))?;
        espera_error(v.buscar(raiz, b"no-existe"), ErrorArchivos::NoExiste, "buscar lo que no existe")?;
        espera_error(v.buscar(raiz, b"$MFT"), ErrorArchivos::NoExiste, "buscar un archivo del sistema")?;
        espera_error(v.buscar(raiz, b"a/b"), ErrorArchivos::NombreInvalido, "buscar con barra")?;
        espera_error(v.buscar(a, b"x"), ErrorArchivos::NoEsDirectorio, "buscar dentro de un archivo")?;
        exigir(v.buscar(raiz, b".").ntfs("buscar .")? == raiz, || String::from("«.» no es la raíz"))?;
        exigir(v.buscar(docs, b"..").ntfs("buscar ..")? == raiz, || String::from("«..» de un directorio no es la raíz"))?;
        exigir(v.buscar(raiz, b"..").ntfs("buscar .. en la raíz")? == raiz, || String::from("«..» de la raíz no es la raíz"))?;
        Ok(dice("LEEME.TXT en tres mayúsculas, el nombre largo con ñ y ú en mayúsculas, «.» y «..»", "bien"))
    });

    informe.probar("ntfs: atributos, tiempos y enlaces", || {
        let v = volumen(&mut vol)?;
        let leeme = ruta(v, "LEEME.TXT")?;
        let a = v.atributos(leeme).ntfs("atributos de LEEME.TXT")?;
        exigir(a.tipo == TipoNodo::Archivo && a.tamano == LEEME.len() as u64, || format!("{:?}", a))?;
        exigir(a.enlaces as usize == 2 + ENLACES, || format!("LEEME.TXT tiene {} enlaces y debía tener {}", a.enlaces, 2 + ENLACES))?;
        exigir(a.permisos == Permisos(0o666), || format!("permisos {:o}", a.permisos.bits()))?;
        exigir(a.creacion.segundos == HORA_BASE + 100, || format!("creación {:?}", a.creacion))?;
        exigir(a.modificacion.segundos >= HORA_BASE + 100, || format!("modificación {:?}", a.modificacion))?;
        let docs = ruta(v, DIR_DOCS)?;
        let d = v.atributos(docs).ntfs("atributos del directorio")?;
        exigir(d.tipo == TipoNodo::Directorio && d.permisos == Permisos(0o777), || format!("{:?}", d))?;
        let e = ruta(v, "enlace")?;
        let ea = v.atributos(e).ntfs("atributos del enlace")?;
        exigir(ea.tipo == TipoNodo::EnlaceSimbolico && ea.tamano == 9, || format!("{:?}", ea))?;
        let mut destino = [0u8; 32];
        let k = v.leer_simbolico(e, &mut destino).ntfs("leer_simbolico")?;
        exigir(&destino[..k] == b"LEEME.TXT", || String::from("el destino del enlace no es LEEME.TXT"))?;
        espera_error(v.leer_simbolico(leeme, &mut destino), ErrorArchivos::ArgumentoInvalido, "leer_simbolico de un archivo")?;
        let disperso = ruta(v, "DISPERSO.BIN")?;
        let da = v.atributos(disperso).ntfs("atributos de DISPERSO.BIN")?;
        exigir(da.tamano == TAM_DISPERSO && da.bloques * 512 < TAM_DISPERSO / 4, || {
            format!("DISPERSO.BIN mide {} y ocupa {} bloques de 512", da.tamano, da.bloques)
        })?;
        let ni = v.info_ntfs(disperso).ntfs("info_ntfs")?;
        exigir(ni.disperso && !ni.comprimido && !ni.cifrado, || format!("{:?}", ni))?;
        Ok(dice(
            "LEEME.TXT, un directorio, el enlace simbólico y el archivo disperso",
            format!("DISPERSO.BIN de {} bytes ocupa {} KiB", da.tamano, da.bloques / 2),
        ))
    });

    informe.probar("ntfs: flujos de datos con nombre", || {
        let v = volumen(&mut vol)?;
        let f = ruta(v, "con-flujo.txt")?;
        let lista = v.flujos(f).ntfs("flujos")?;
        exigir(lista.len() == 1 && lista[0].nombre == b"comentario" && lista[0].tamano == TEXTO_FLUJO.len() as u64, || format!("{:?}", lista))?;
        let mut b = vec![0u8; 100];
        let k = v.leer_flujo(f, b"comentario", 0, &mut b).ntfs("leer flujo")?;
        exigir(&b[..k] == TEXTO_FLUJO, || String::from("el flujo dice otra cosa"))?;
        exigir(leer_todo(v, f)? == b"archivo con flujo\n", || String::from("el flujo sin nombre cambió"))?;
        // Crecer el flujo hasta que no cabe en el registro, truncar, crear otro, borrar.
        let grande = patron(5, 20_000);
        v.escribir_flujo(f, b"comentario", 0, &grande).ntfs("escribir flujo grande")?;
        let mut leido = vec![0u8; grande.len() + 10];
        let k = v.leer_flujo(f, b"comentario", 0, &mut leido).ntfs("releer flujo")?;
        exigir(k == grande.len() && leido[..k] == grande[..], || format!("el flujo grande leyó {} bytes distintos", k))?;
        v.truncar_flujo(f, b"comentario", 10).ntfs("truncar flujo")?;
        exigir(v.flujos(f).ntfs("flujos")?[0].tamano == 10, || String::from("el flujo no quedó de 10 bytes"))?;
        v.crear_flujo(f, b"otro").ntfs("crear flujo")?;
        espera_error(v.crear_flujo(f, b"otro"), ErrorArchivos::YaExiste, "crear un flujo que existe")?;
        exigir(v.flujos(f).ntfs("flujos")?.len() == 2, || String::from("debía haber dos flujos"))?;
        v.borrar_flujo(f, b"otro").ntfs("borrar flujo")?;
        v.borrar_flujo(f, b"comentario").ntfs("borrar flujo")?;
        espera_error(v.borrar_flujo(f, b"comentario"), ErrorArchivos::NoExiste, "borrar un flujo que no existe")?;
        exigir(v.flujos(f).ntfs("flujos")?.is_empty(), || String::from("quedaron flujos"))?;
        exigir(leer_todo(v, f)? == b"archivo con flujo\n", || String::from("el flujo sin nombre cambió al tocar los otros"))?;
        v.crear_flujo(f, b"comentario").ntfs("crear de nuevo")?;
        v.escribir_flujo(f, b"comentario", 0, TEXTO_FLUJO).ntfs("escribir de nuevo")?;
        Ok(dice("leer, crecer a 20000 bytes, truncar, crear, borrar", "bien"))
    });

    informe.probar_con("ntfs: crear, crecer, truncar, renombrar y borrar", |detalle| {
        let v = volumen(&mut vol)?;
        escritura_basica(v, detalle)
    });

    informe.probar("ntfs: desmontar, montar de nuevo y revisar", || {
        let v = vol.take().ok_or_else(|| Falla::texto("no hay volumen montado"))?;
        let mut v = remontar(v)?;
        v.poner_hora(Tiempo::de_segundos(HORA_BASE + 2000));
        let medido = revisar(&mut v, "tras montar de nuevo")?;
        let leeme = ruta(&mut v, "LEEME.TXT")?;
        exigir(leer_todo(&mut v, leeme)? == LEEME, || String::from("LEEME.TXT cambió"))?;
        let nuevo = ruta(&mut v, "Trabajo/final.bin")?;
        exigir(leer_todo(&mut v, nuevo)? == patron(0, 150_000), || String::from("Trabajo/final.bin cambió"))?;
        let f = ruta(&mut v, "con-flujo.txt")?;
        let mut b = vec![0u8; 100];
        let k = v.leer_flujo(f, b"comentario", 0, &mut b).ntfs("leer flujo")?;
        exigir(&b[..k] == TEXTO_FLUJO, || String::from("el flujo cambió"))?;
        vol = Some(v);
        Ok(dice("lo escrito sigue ahí y el volumen está sano", medido))
    });

    informe.probar("ntfs: directorio grande, crear y borrar en desorden", || {
        let v = volumen(&mut vol)?;
        directorio_grande(v)
    });

    informe.probar("ntfs: leer sin escribir (montaje de solo lectura)", || {
        let v = vol.take().ok_or_else(|| Falla::texto("no hay volumen montado"))?;
        let bytes = v.en_aparato().en_datos();
        let antes = bytes.clone();
        let mut v = montar(bytes, OpcionesMontaje::SOLO_LECTURA)?;
        exigir(v.solo_lectura(), || String::from("pedido de solo lectura y no lo está"))?;
        let raiz = v.raiz();
        espera_error(v.crear(raiz, b"x", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::SoloLectura, "crear")?;
        let leeme = ruta(&mut v, "LEEME.TXT")?;
        espera_error(v.escribir(leeme, 0, b"x"), ErrorArchivos::SoloLectura, "escribir")?;
        espera_error(v.truncar(leeme, 0), ErrorArchivos::SoloLectura, "truncar")?;
        espera_error(v.desenlazar(raiz, b"LEEME.TXT"), ErrorArchivos::SoloLectura, "desenlazar")?;
        espera_error(v.renombrar(raiz, b"LEEME.TXT", raiz, b"otro"), ErrorArchivos::SoloLectura, "renombrar")?;
        exigir(leer_todo(&mut v, leeme)? == LEEME, || String::from("LEEME.TXT cambió"))?;
        leer_conocidos(&mut v)?;
        v.vaciar().ntfs("vaciar")?;
        let despues = v.en_aparato().en_datos();
        exigir(antes == despues, || String::from("un montaje de solo lectura cambió bytes del disco"))?;
        Ok(dice("las operaciones que escriben dan SoloLectura y el disco queda byte por byte igual", format!("{} bytes", despues.len())))
    });

    informe.probar_con("ntfs: formatear discos en memoria y usarlos", |detalle| {
        // (MiB, bytes por clúster, bytes por registro)
        for (mib, cluster, registro) in [(6usize, 512u32, 1024u32), (8, 1024, 4096), (8, 4096, 1024), (16, 16384, 1024)] {
            let mut v = nuevo_disco(mib, cluster, registro, "FORMATEADO")?;
            let g = *v.geometria();
            exigir(v.etiqueta().como_bytes() == b"FORMATEADO", || String::from("etiqueta distinta"))?;
            let libres0 = v.info_volumen().ntfs("info_volumen")?.bloques_libres;
            let registros0 = v.registros_totales();
            let inicial = revisar(&mut v, "recién formateado")?;
            carga_de_trabajo(&mut v)?;
            let usados = revisar(&mut v, "tras la carga de trabajo")?;
            let mut v = remontar(v)?;
            let tras = revisar(&mut v, "tras montar de nuevo")?;
            verificar_carga(&mut v)?;
            // Borrar todo lo creado deja los clústeres libres como estaban.
            borrar_carga(&mut v)?;
            let tras_borrar = revisar(&mut v, "tras borrar todo");
            let libres1 = v.info_volumen().ntfs("info_volumen")?.bloques_libres;
            // Lo único que no se devuelve es lo que creció la MFT.
            let crecio = ((v.registros_totales() - registros0) * g.tam_registro as u64 + g.bytes_cluster as u64 - 1) / g.bytes_cluster as u64;
            exigir(libres1 <= libres0 && libres0 - libres1 <= crecio + 1, || {
                format!(
                    "{} MiB, clúster {}: al borrar todo quedaron {} clústeres libres y había {} (la MFT creció {}); al formatear: {}; revisión: {}",
                    mib, cluster, libres1, libres0, crecio, inicial, match &tras_borrar { Ok(m) => m.clone(), Err(e) => format!("{}", e) }
                )
            })?;
            tras_borrar?;
            detalle.push(format!(
                "{} MiB, clúster {}, registro {}: {} | {} | {}; libres {} y {} al borrar todo",
                mib, g.bytes_cluster, g.tam_registro, inicial, usados, tras, libres0, libres1
            ));
        }
        Ok(dice("cuatro geometrías: formatear, cargar, remontar, verificar, borrar todo", "bien"))
    });

    informe.probar("ntfs: archivos comprimidos (LZNT1)", comprimidos);

    informe.probar("ntfs: volúmenes sucios, hibernados y dañados", || negativos(&original));
}

// ---------------------------------------------------------------------------
// Pruebas con la imagen
// ---------------------------------------------------------------------------

fn leer_conocidos(v: &mut Vol) -> R {
    let raiz = v.raiz();
    let leeme = buscar(v, raiz, "LEEME.TXT")?;
    exigir(leer_todo(v, leeme)? == LEEME, || String::from("LEEME.TXT dice otra cosa"))?;
    let docs = buscar(v, raiz, DIR_DOCS)?;
    let l = buscar(v, docs, NOMBRE_LARGO)?;
    exigir(leer_todo(v, l)? == LARGO, || String::from("el archivo de nombre largo dice otra cosa"))?;
    let esperado = lineas();
    let li = buscar(v, docs, "lineas.txt")?;
    let leido = leer_todo(v, li)?;
    exigir(leido == esperado, || format!("lineas.txt: {} bytes leídos, distintos de los {} esperados", leido.len(), esperado.len()))?;
    let mut trozo = [0u8; 100];
    let n = v.leer(li, 12_000, &mut trozo).ntfs("leer lineas.txt desde 12000")?;
    exigir(n == 100 && trozo[..] == esperado[12_000..12_100], || format!("lectura desde 12000: {} bytes distintos", n))?;
    let n = v.leer(li, esperado.len() as u64, &mut trozo).ntfs("leer después del final")?;
    exigir(n == 0, || format!("leer después del final devolvió {} bytes", n))?;
    exigir(buscar(v, docs, "copia.txt")? == leeme, || String::from("copia.txt no es el mismo nodo que LEEME.TXT"))?;
    let vacio = buscar(v, raiz, "VACIO.DAT")?;
    exigir(v.atributos(vacio).ntfs("atributos")?.tamano == 0 && leer_todo(v, vacio)?.is_empty(), || String::from("VACIO.DAT no está vacío"))?;
    espera_error(v.leer(docs, 0, &mut trozo), ErrorArchivos::EsDirectorio, "leer un directorio")?;
    // El archivo disperso: datos, un hueco enorme, datos.
    let d = buscar(v, raiz, "DISPERSO.BIN")?;
    let mut b = vec![0u8; 4096];
    v.leer(d, 0, &mut b).ntfs("leer DISPERSO.BIN")?;
    exigir(b == patron(0, 4096), || String::from("el inicio de DISPERSO.BIN cambió"))?;
    let mut hueco = vec![0xAAu8; 8192];
    v.leer(d, 1024 * 1024 + 7, &mut hueco).ntfs("leer el hueco")?;
    exigir(hueco.iter().all(|&x| x == 0), || String::from("el hueco de DISPERSO.BIN no lee ceros"))?;
    let mut z = vec![0u8; 100];
    v.leer(d, POS_DISPERSO, &mut z).ntfs("leer el final de DISPERSO.BIN")?;
    exigir(z.iter().all(|&x| x == b'Z'), || String::from("los datos lejanos de DISPERSO.BIN cambiaron"))?;
    let mut despues = vec![0xAAu8; 4096];
    let k = v.leer(d, TAM_DISPERSO - 2048, &mut despues).ntfs("leer el final")?;
    exigir(k == 2048 && despues[..2048].iter().all(|&x| x == 0), || format!("el final de DISPERSO.BIN leyó {} bytes", k))?;
    // Muchos archivos pequeños, en un directorio con bloques de índice.
    let muchos = buscar(v, raiz, "Muchos")?;
    for i in (0..MUCHOS).step_by(7).chain([MUCHOS - 1]) {
        let n = buscar(v, muchos, &format!("archivo-{:04}.txt", i))?;
        exigir(leer_todo(v, n)? == format!("numero {:04}\n", i).as_bytes(), || format!("archivo-{:04}.txt dice otra cosa", i))?;
    }
    // Dos archivos que crecieron a la vez.
    let esperado = patron(0, TAM_FRAGMENTADO);
    for nombre in ["fragmentado.bin", "intercalado.bin"] {
        let n = buscar(v, raiz, nombre)?;
        exigir(leer_todo(v, n)? == esperado, || format!("{} dice otra cosa", nombre))?;
    }
    // Un archivo con muchos nombres (registros de extensión).
    let enlaces = buscar(v, raiz, "Enlaces")?;
    for i in 0..ENLACES {
        let n = buscar(v, enlaces, &format!("enlace-con-nombre-bastante-largo-numero-{:03}.txt", i))?;
        exigir(n == leeme, || format!("el enlace {} no apunta a LEEME.TXT", i))?;
    }
    Ok(dice(
        "LEEME.TXT, nombre largo, lineas.txt, disperso, 400 archivos, fragmentados y 62 nombres de un archivo",
        format!("{} bytes de lineas.txt iguales", leido.len()),
    ))
}

fn escritura_basica(v: &mut Vol, detalle: &mut Vec<String>) -> R {
    let raiz = v.raiz();
    let dir = carpeta(v, raiz, "Trabajo")?;
    // Crear un archivo chico, crecerlo hasta que sale del registro y más.
    let a = crear(v, dir, "crece.bin", b"hola")?;
    exigir(leer_todo(v, a)? == b"hola", || String::from("el archivo chico no dice «hola»"))?;
    let grande = patron(0, 300_000);
    escribir_todo(v, a, 0, &grande)?;
    exigir(leer_todo(v, a)? == grande, || String::from("tras crecer a 300000 bytes el contenido es otro"))?;
    // Escribir en el medio sin cambiar el tamaño.
    escribir_todo(v, a, 100_000, b"MEDIO")?;
    let mut t = [0u8; 5];
    v.leer(a, 100_000, &mut t).ntfs("leer el medio")?;
    exigir(&t == b"MEDIO", || String::from("lo escrito en el medio no se lee"))?;
    exigir(v.atributos(a).ntfs("atributos")?.tamano == 300_000, || String::from("escribir en el medio cambió el tamaño"))?;
    // Truncar, y crecer con truncar: lo nuevo lee ceros.
    v.truncar(a, 150_000).ntfs("truncar")?;
    let mut esperado = grande[..150_000].to_vec();
    esperado[100_000..100_005].copy_from_slice(b"MEDIO");
    exigir(leer_todo(v, a)? == esperado, || String::from("tras truncar a 150000 el contenido cambió"))?;
    v.truncar(a, 200_000).ntfs("crecer con truncar")?;
    let mut crecido = esperado.clone();
    crecido.resize(200_000, 0);
    exigir(leer_todo(v, a)? == crecido, || String::from("al crecer con truncar lo nuevo no lee ceros"))?;
    v.truncar(a, 150_000).ntfs("truncar de nuevo")?;
    // Escribir lejos del final deja un hueco que lee ceros.
    escribir_todo(v, a, 150_000 + 70_000, b"FIN")?;
    let mut leido = vec![0xFFu8; 70_003];
    let k = v.leer(a, 150_000, &mut leido).ntfs("leer el hueco nuevo")?;
    exigir(k == 70_003 && leido[..70_000].iter().all(|&x| x == 0) && &leido[70_000..] == b"FIN", || String::from("el hueco nuevo no lee ceros"))?;
    v.truncar(a, 150_000).ntfs("truncar al tamaño de antes")?;
    exigir(leer_todo(v, a)? == esperado, || String::from("el contenido cambió al volver al tamaño de antes"))?;
    // Truncar a cero y volver a escribir.
    v.truncar(a, 0).ntfs("truncar a cero")?;
    exigir(leer_todo(v, a)?.is_empty(), || String::from("no quedó vacío"))?;
    escribir_todo(v, a, 0, &patron(0, 150_000))?;
    // Renombrar dentro del directorio, con cambio de mayúsculas.
    v.renombrar(dir, b"crece.bin", dir, b"CRECE.bin").ntfs("renombrar con otras mayúsculas")?;
    exigir(buscar(v, dir, "crece.BIN")? == a, || String::from("tras cambiar las mayúsculas no se encuentra"))?;
    let nombres = listar(v, dir, usize::MAX)?;
    exigir(nombres.len() == 1 && nombres[0].0 == "CRECE.bin", || format!("el directorio dice {:?}", nombres))?;
    // Renombrar a otro directorio, con un nombre que no existe.
    let otro = carpeta(v, dir, "Otro directorio con nombre largo")?;
    v.renombrar(dir, b"CRECE.bin", otro, b"movido.bin").ntfs("mover a otro directorio")?;
    espera_error(v.buscar(dir, b"CRECE.bin"), ErrorArchivos::NoExiste, "buscar donde estaba")?;
    exigir(buscar(v, otro, "movido.bin")? == a, || String::from("el archivo movido no está"))?;
    // Renombrar encima de otro archivo lo reemplaza y deja huérfano al viejo.
    let b = crear(v, dir, "victima.txt", b"se va")?;
    let reemplazado = v.renombrar(otro, b"movido.bin", dir, b"victima.txt").ntfs("renombrar encima")?;
    exigir(reemplazado.map(|d| d.nodo) == Some(b), || format!("el reemplazado era {:?} y debía ser el nodo {}", reemplazado, b))?;
    exigir(buscar(v, dir, "victima.txt")? == a, || String::from("victima.txt no es el archivo movido"))?;
    exigir(leer_todo(v, b)? == b"se va", || String::from("el huérfano no se puede leer"))?;
    v.liberar(b).ntfs("liberar el huérfano")?;
    espera_error(v.atributos(b), ErrorArchivos::NodoInvalido, "atributos de un nodo liberado")?;
    // Un archivo desenlazado sigue vivo hasta liberarlo.
    let c = crear(v, dir, "abierto.bin", &patron(3, 70_000))?;
    let d = v.desenlazar(dir, b"abierto.bin").ntfs("desenlazar")?;
    exigir(d.nodo == c && d.quedo_huerfano(), || format!("{:?}", d))?;
    exigir(leer_todo(v, c)? == patron(3, 70_000), || String::from("el archivo desenlazado dejó de leerse"))?;
    escribir_todo(v, c, 70_000, b"mas")?;
    let antes = v.info_volumen().ntfs("info_volumen")?.bloques_libres;
    v.liberar(c).ntfs("liberar")?;
    let despues = v.info_volumen().ntfs("info_volumen")?.bloques_libres;
    exigir(despues > antes, || format!("liberar un archivo de 70 KB devolvió {} clústeres", despues.saturating_sub(antes)))?;
    // Enlaces duros.
    let e = crear(v, dir, "uno.txt", b"enlazado")?;
    v.enlazar(dir, b"dos.txt", e).ntfs("enlazar")?;
    exigir(v.atributos(e).ntfs("atributos")?.enlaces == 2, || String::from("debía tener dos enlaces"))?;
    espera_error(v.enlazar(dir, b"dos.txt", e), ErrorArchivos::YaExiste, "enlazar con un nombre que existe")?;
    espera_error(v.enlazar(dir, b"carpeta", dir), ErrorArchivos::EsDirectorio, "enlazar un directorio")?;
    let d = v.desenlazar(dir, b"uno.txt").ntfs("desenlazar uno")?;
    exigir(d.enlaces_restantes == 1, || format!("{:?}", d))?;
    exigir(leer_todo(v, e)? == b"enlazado", || String::from("tras desenlazar un nombre el contenido cambió"))?;
    v.renombrar(dir, b"dos.txt", dir, b"final.txt").ntfs("renombrar el enlace")?;
    // Directorios.
    let vacio = carpeta(v, dir, "vacio")?;
    espera_error(v.desenlazar(dir, b"vacio"), ErrorArchivos::EsDirectorio, "desenlazar un directorio")?;
    espera_error(v.quitar_directorio(dir, b"final.txt"), ErrorArchivos::NoEsDirectorio, "quitar_directorio de un archivo")?;
    let x = crear(v, vacio, "x", b"x")?;
    espera_error(v.quitar_directorio(dir, b"vacio"), ErrorArchivos::DirectorioNoVacio, "quitar un directorio con algo")?;
    espera_error(v.renombrar(dir, b"vacio", dir, b"victima.txt"), ErrorArchivos::NoEsDirectorio, "renombrar un directorio encima de un archivo")?;
    espera_error(v.renombrar(dir, b"victima.txt", dir, b"vacio"), ErrorArchivos::EsDirectorio, "renombrar un archivo encima de un directorio")?;
    espera_error(v.renombrar(raiz, b"Trabajo", dir, b"dentro"), ErrorArchivos::ArgumentoInvalido, "renombrar un directorio dentro de sí mismo")?;
    espera_error(v.renombrar(dir, b"no-existe", dir, b"otro"), ErrorArchivos::NoExiste, "renombrar lo que no existe")?;
    let d = v.desenlazar(vacio, b"x").ntfs("desenlazar x")?;
    exigir(d.nodo == x && d.quedo_huerfano(), || format!("{:?}", d))?;
    v.liberar(x).ntfs("liberar x")?;
    quitar_carpeta(v, dir, "vacio")?;
    quitar_carpeta(v, dir, "Otro directorio con nombre largo")?;
    espera_error(v.buscar(dir, b"vacio"), ErrorArchivos::NoExiste, "buscar el directorio quitado")?;
    // Nombres.
    espera_error(v.crear(dir, b"FINAL.TXT", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::YaExiste, "crear con el nombre de otro en otras mayúsculas")?;
    espera_error(v.crear(dir, b"a/b", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::NombreInvalido, "crear con una barra")?;
    espera_error(v.crear(dir, b"", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::NombreInvalido, "crear con nombre vacío")?;
    let de_255 = "n".repeat(255);
    let de_256 = "n".repeat(256);
    let n255 = v.crear(dir, de_255.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)).ntfs("crear con 255 caracteres")?;
    espera_error(v.crear(dir, de_256.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::NombreLargo, "crear con 256 caracteres")?;
    exigir(buscar(v, dir, &de_255)? == n255, || String::from("el nombre de 255 caracteres no se encuentra"))?;
    let raro = "con espacios, ñ, 日本語 y emoji 😀.txt";
    let r = crear(v, dir, raro, b"raro")?;
    exigir(buscar(v, dir, raro)? == r, || String::from("el nombre con Unicode no se encuentra"))?;
    v.desenlazar(dir, de_255.as_bytes()).ntfs("quitar el de 255")?;
    v.liberar(n255).ntfs("liberar el de 255")?;
    v.desenlazar(dir, raro.as_bytes()).ntfs("quitar el raro")?;
    v.liberar(r).ntfs("liberar el raro")?;
    // Atributos y tiempos.
    let t = Tiempo::de_segundos(HORA_BASE + 5);
    v.cambiar_atributos(a, &Cambios { modificacion: Some(t), acceso: Some(t), ..Cambios::NINGUNO }).ntfs("cambiar tiempos")?;
    let at = v.atributos(a).ntfs("atributos")?;
    exigir(at.modificacion == t && at.acceso == t, || format!("los tiempos quedaron {:?} y {:?}", at.modificacion, at.acceso))?;
    espera_error(v.cambiar_atributos(a, &Cambios { permisos: Some(Permisos(0o600)), ..Cambios::NINGUNO }), ErrorArchivos::NoSoportado, "cambiar permisos")?;
    v.cambiar_atributos(a, &Cambios { permisos: Some(Permisos(0o666)), ..Cambios::NINGUNO }).ntfs("poner los permisos que ya tiene")?;
    v.renombrar(dir, b"victima.txt", dir, b"final.bin").ntfs("dejar el nombre final")?;
    detalle.push(format!("Trabajo/final.bin: {} bytes; directorio Trabajo: {} entradas", 150_000, listar(v, dir, usize::MAX)?.len()));
    let r = revisar(v, "tras escribir")?;
    Ok(dice("crear, crecer a 300 KB, truncar, hueco, renombrar, reemplazar, huérfanos, enlaces, nombres, tiempos", r))
}

/// Crea 700 archivos en orden revuelto, los borra a medias, renombra y borra
/// todo: parte y junta nodos del índice.
fn directorio_grande(v: &mut Vol) -> R {
    let raiz = v.raiz();
    let dir = carpeta(v, raiz, "Grande")?;
    let n = 700usize;
    let nombre = |k: usize| format!("entrada-numero-{:05}.dat", (k * 7919) % n);
    for k in 0..n {
        crear(v, dir, &nombre(k), format!("{}", k).as_bytes())?;
    }
    let l = listar(v, dir, usize::MAX)?;
    exigir(l.len() == n && ordenado(&l), || format!("tras crear {} entradas el directorio tiene {} y ordenado={}", n, l.len(), ordenado(&l)))?;
    for k in 0..n {
        let x = buscar(v, dir, &nombre(k))?;
        exigir(leer_todo(v, x)? == format!("{}", k).as_bytes(), || format!("el archivo {} dice otra cosa", k))?;
    }
    // Quitar la mitad, en un orden que salta de un extremo al otro.
    for k in (0..n).step_by(2) {
        let d = v.desenlazar(dir, nombre(k).as_bytes()).ntfs("desenlazar")?;
        v.liberar(d.nodo).ntfs("liberar")?;
    }
    let l = listar(v, dir, 13)?;
    exigir(l.len() == n / 2 && ordenado(&l), || format!("tras quitar la mitad quedan {}", l.len()))?;
    revisar(v, "con la mitad quitada")?;
    // Renombrar lo que queda a nombres más largos y a otros directorios.
    let otro = carpeta(v, raiz, "Grande-aparte")?;
    for k in (1..n).step_by(2) {
        if k % 10 == 1 {
            v.renombrar(dir, nombre(k).as_bytes(), otro, format!("movida-{:05}", k).as_bytes()).ntfs("mover")?;
        } else {
            let largo = format!("{}-con-un-nombre-mucho-mas-largo-para-cambiar-el-tamano-de-las-entradas", nombre(k));
            v.renombrar(dir, nombre(k).as_bytes(), dir, largo.as_bytes()).ntfs("renombrar a uno más largo")?;
        }
    }
    let a = listar(v, dir, usize::MAX)?;
    let b = listar(v, otro, usize::MAX)?;
    exigir(a.len() + b.len() == n / 2 && ordenado(&a) && ordenado(&b), || format!("tras renombrar quedan {} y {}", a.len(), b.len()))?;
    revisar(v, "tras renombrar")?;
    for (nom, _, _) in &a {
        let d = v.desenlazar(dir, nom.as_bytes()).ntfs("desenlazar lo renombrado")?;
        v.liberar(d.nodo).ntfs("liberar")?;
    }
    for (nom, _, _) in b.iter().rev() {
        let d = v.desenlazar(otro, nom.as_bytes()).ntfs("desenlazar lo movido")?;
        v.liberar(d.nodo).ntfs("liberar")?;
    }
    exigir(listar(v, dir, usize::MAX)?.is_empty() && listar(v, otro, usize::MAX)?.is_empty(), || String::from("quedaron entradas"))?;
    quitar_carpeta(v, raiz, "Grande")?;
    quitar_carpeta(v, raiz, "Grande-aparte")?;
    let r = revisar(v, "tras borrar todo")?;
    Ok(dice("700 entradas en desorden: crear, quitar la mitad, renombrar y mover, quitar todo", r))
}

// ---------------------------------------------------------------------------
// Una carga de trabajo para discos formateados
// ---------------------------------------------------------------------------

fn tam_carga(i: usize) -> usize {
    i * i * 37 + (i % 3) * 5000
}

/// Crea archivos de varios tamaños en directorios anidados, uno disperso, un
/// enlace duro, uno simbólico y un flujo; cambia algunos.
fn carga_de_trabajo(v: &mut Vol) -> Result<(), Falla> {
    let raiz = v.raiz();
    let d1 = carpeta(v, raiz, "D1")?;
    let d2 = carpeta(v, raiz, "D2")?;
    let sub = carpeta(v, d2, "sub")?;
    for i in 0..30 {
        crear(v, d1, &format!("f{:02}.bin", i), &patron(i * 1000, tam_carga(i)))?;
    }
    crear(v, sub, "profundo.bin", &patron(7, 100_000))?;
    // Archivo disperso.
    let d = crear(v, d2, "disperso.bin", &patron(0, 4096))?;
    escribir_todo(v, d, 900_000, b"fin")?;
    v.truncar(d, 1_500_000).ntfs("extender el disperso")?;
    // Enlaces.
    let f5 = buscar(v, d1, "f05.bin")?;
    v.enlazar(d2, b"enlace-duro.bin", f5).ntfs("enlace duro")?;
    v.crear_simbolico(d2, b"simbolico", b"sub/profundo.bin", 0, 0).ntfs("enlace simbólico")?;
    // Un flujo con nombre.
    let f10 = buscar(v, d1, "f10.bin")?;
    v.crear_flujo(f10, b"meta").ntfs("crear flujo")?;
    v.escribir_flujo(f10, b"meta", 0, b"datos del flujo").ntfs("escribir flujo")?;
    // Cambios: achicar uno, agrandar otro, vaciar otro.
    let f7 = buscar(v, d1, "f07.bin")?;
    v.truncar(f7, 1000).ntfs("achicar")?;
    let f8 = buscar(v, d1, "f08.bin")?;
    escribir_todo(v, f8, tam_carga(8) as u64, &patron(99, 50_000))?;
    let f9 = buscar(v, d1, "f09.bin")?;
    v.truncar(f9, 0).ntfs("vaciar")?;
    Ok(())
}

fn esperado_carga(i: usize) -> Vec<u8> {
    match i {
        7 => patron(7000, tam_carga(7))[..1000].to_vec(),
        8 => {
            let mut b = patron(8000, tam_carga(8));
            b.extend_from_slice(&patron(99, 50_000));
            b
        }
        9 => Vec::new(),
        _ => patron(i * 1000, tam_carga(i)),
    }
}

fn verificar_carga(v: &mut Vol) -> Result<(), Falla> {
    let d1 = ruta(v, "D1")?;
    for i in 0..30 {
        let n = buscar(v, d1, &format!("f{:02}.bin", i))?;
        let leido = leer_todo(v, n)?;
        exigir(leido == esperado_carga(i), || format!("D1/f{:02}.bin: {} bytes leídos distintos de lo escrito", i, leido.len()))?;
    }
    let profundo = ruta(v, "D2/sub/profundo.bin")?;
    exigir(leer_todo(v, profundo)? == patron(7, 100_000), || String::from("profundo.bin cambió"))?;
    let d = ruta(v, "D2/disperso.bin")?;
    let a = v.atributos(d).ntfs("atributos del disperso")?;
    exigir(a.tamano == 1_500_000, || format!("el disperso mide {}", a.tamano))?;
    let mut b = vec![0u8; 4096];
    v.leer(d, 0, &mut b).ntfs("leer disperso")?;
    exigir(b == patron(0, 4096), || String::from("el inicio del disperso cambió"))?;
    let mut m = vec![0xFFu8; 10_000];
    v.leer(d, 5000, &mut m).ntfs("leer el hueco del disperso")?;
    exigir(m.iter().all(|&x| x == 0), || String::from("el hueco del disperso no lee ceros"))?;
    let mut f = [0u8; 3];
    v.leer(d, 900_000, &mut f).ntfs("leer lo lejano del disperso")?;
    exigir(&f == b"fin", || String::from("lo escrito lejos no está"))?;
    let f5 = ruta(v, "D1/f05.bin")?;
    exigir(ruta(v, "D2/enlace-duro.bin")? == f5, || String::from("el enlace duro no apunta a f05.bin"))?;
    exigir(v.atributos(f5).ntfs("atributos")?.enlaces == 2, || String::from("f05.bin debía tener dos enlaces"))?;
    let s = ruta(v, "D2/simbolico")?;
    let mut dest = [0u8; 64];
    let k = v.leer_simbolico(s, &mut dest).ntfs("leer_simbolico")?;
    exigir(&dest[..k] == b"sub/profundo.bin", || format!("el simbólico apunta a {:?}", String::from_utf8_lossy(&dest[..k])))?;
    let f10 = ruta(v, "D1/f10.bin")?;
    let mut t = [0u8; 64];
    let k = v.leer_flujo(f10, b"meta", 0, &mut t).ntfs("leer flujo")?;
    exigir(&t[..k] == b"datos del flujo", || String::from("el flujo cambió"))?;
    Ok(())
}

/// Quita todo lo que creó `carga_de_trabajo`, sin dejar nada.
fn borrar_carga(v: &mut Vol) -> Result<(), Falla> {
    let raiz = v.raiz();
    let d1 = ruta(v, "D1")?;
    let d2 = ruta(v, "D2")?;
    let sub = ruta(v, "D2/sub")?;
    let quitar = |v: &mut Vol, dir: u64, nombre: &str| -> Result<(), Falla> {
        let d = v.desenlazar(dir, nombre.as_bytes()).ntfs(&format!("desenlazar {}", nombre))?;
        if d.quedo_huerfano() {
            v.liberar(d.nodo).ntfs(&format!("liberar {}", nombre))?;
        }
        Ok(())
    };
    for i in 0..30 {
        quitar(v, d1, &format!("f{:02}.bin", i))?;
    }
    quitar(v, d2, "enlace-duro.bin")?;
    quitar(v, d2, "simbolico")?;
    quitar(v, d2, "disperso.bin")?;
    quitar(v, sub, "profundo.bin")?;
    quitar_carpeta(v, d2, "sub")?;
    quitar_carpeta(v, raiz, "D1")?;
    quitar_carpeta(v, raiz, "D2")?;
    exigir(v.cantidad_huerfanos() == 0, || format!("quedaron {} huérfanos sin liberar", v.cantidad_huerfanos()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Archivos comprimidos
// ---------------------------------------------------------------------------

fn pseudoaleatorio(largo: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla | 1;
    (0..largo)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn comprimidos() -> R {
    // LZNT1 a mano: un trozo comprimido («a» y una referencia) y uno sin comprimir.
    let mut salida = vec![0u8; 64];
    let n = ntfs::descomprimir_lznt1(&[0x03, 0xB0, 0x02, 0x61, 0x06, 0x00, 0x00, 0x00], &mut salida).map_err(|e| Falla::texto(e))?;
    exigir(n == 10 && salida[..10].iter().all(|&b| b == b'a'), || format!("el trozo comprimido a mano dio {} bytes: {:?}", n, &salida[..n]))?;
    let n = ntfs::descomprimir_lznt1(&[0x04, 0x30, b'h', b'e', b'l', b'l', b'o', 0, 0], &mut salida).map_err(|e| Falla::texto(e))?;
    exigir(&salida[..n] == b"hello", || String::from("el trozo sin comprimir dio otra cosa"))?;
    exigir(ntfs::descomprimir_lznt1(&[0x03, 0xB0, 0x02, 0x61], &mut salida).is_err(), || String::from("un trozo cortado debía fallar"))?;
    exigir(ntfs::descomprimir_lznt1(&[0x03, 0xB0, 0x01, 0x06, 0x00, 0x00], &mut salida).is_err(), || String::from("una referencia al principio debía fallar"))?;
    // Ida y vuelta con el compresor.
    for datos in [vec![0u8; 4096], patron(0, 9000), pseudoaleatorio(8192, 5), lineas()[..20_000].to_vec(), vec![b'x'; 100]] {
        let c = ntfs::comprimir_lznt1(&datos);
        let mut d = vec![0u8; (datos.len() + 4095) / 4096 * 4096];
        let n = ntfs::descomprimir_lznt1(&c, &mut d).map_err(|e| Falla::texto(e))?;
        exigir(n == d.len() && d[..datos.len()] == datos[..] && d[datos.len()..].iter().all(|&b| b == 0), || {
            format!("ida y vuelta de {} bytes distinta", datos.len())
        })?;
    }
    // Un archivo comprimido entero en un volumen.
    let mut v = nuevo_disco(8, 4096, 1024, "COMPRIMIDO")?;
    let raiz = v.raiz();
    let unidad = 16 * 4096;
    let mut datos = Vec::new();
    datos.extend_from_slice(&lineas()[..unidad.min(24_000)]);
    datos.resize(unidad, b' ');
    datos.extend_from_slice(&vec![0u8; unidad]);
    datos.extend_from_slice(&pseudoaleatorio(unidad, 99));
    let mut cuarta = vec![b'A'; 1000];
    cuarta.resize(unidad, 0);
    datos.extend_from_slice(&cuarta);
    datos.extend_from_slice(&lineas()[..10_000]);
    let n = v.crear_comprimido(raiz, b"datos.cmp", &datos).ntfs("crear_comprimido")?;
    let comprobar_lectura = |v: &mut Vol, n: u64| -> Result<(), Falla> {
        let leido = leer_todo(v, n)?;
        exigir(leido == datos, || format!("el comprimido leyó {} bytes distintos de los {} escritos", leido.len(), datos.len()))?;
        for (desde, largo) in [(unidad - 10, 20usize), (2 * unidad - 1, 2), (3 * unidad + 900, 300), (datos.len() - 5, 100), (1, 4096 * 3)] {
            let mut b = vec![0u8; largo];
            let k = v.leer(n, desde as u64, &mut b).ntfs("leer un trozo")?;
            let fin = (desde + largo).min(datos.len());
            exigir(k == fin - desde && b[..k] == datos[desde..fin], || format!("leer {} bytes desde {} dio algo distinto", largo, desde))?;
        }
        Ok(())
    };
    comprobar_lectura(&mut v, n)?;
    let a = v.atributos(n).ntfs("atributos")?;
    let info = v.info_ntfs(n).ntfs("info_ntfs")?;
    exigir(info.comprimido && !info.cifrado, || format!("{:?}", info))?;
    exigir(a.tamano == datos.len() as u64 && a.bloques * 512 < a.tamano / 2, || {
        format!("el comprimido mide {} y ocupa {} bloques de 512", a.tamano, a.bloques)
    })?;
    espera_error(v.escribir(n, 0, b"x"), ErrorArchivos::NoSoportado, "escribir en un comprimido")?;
    espera_error(v.truncar(n, 10), ErrorArchivos::NoSoportado, "truncar un comprimido")?;
    comprobar_lectura(&mut v, n)?;
    let medido = revisar(&mut v, "con el archivo comprimido")?;
    let mut v = remontar(v)?;
    let n = buscar(&mut v, raiz, "datos.cmp")?;
    comprobar_lectura(&mut v, n)?;
    revisar(&mut v, "tras montar de nuevo")?;
    Ok(dice(
        "LZNT1 a mano, ida y vuelta, y un archivo de cinco unidades (texto, ceros, azar, repetición, cola)",
        format!("{} bytes ocupan {} KiB; {}", a.tamano, a.bloques / 2, medido),
    ))
}

// ---------------------------------------------------------------------------
// Volúmenes que no se deben escribir, o que no se pueden montar
// ---------------------------------------------------------------------------

fn negativos(original: &[u8]) -> R {
    exigir(!original.is_empty(), || String::from("la imagen original no se cargó"))?;
    // 1. Un volumen que quedó sucio (se cortó sin desmontar): solo lectura, con el motivo.
    let mut v = montar(original.to_vec(), OpcionesMontaje::LECTURA_ESCRITURA)?;
    let raiz = v.raiz();
    crear(&mut v, raiz, "a-medias.txt", "se corto la corriente".as_bytes())?;
    let instantanea = v.aparato().datos().to_vec();
    drop(v);
    let mut v = montar(instantanea.clone(), OpcionesMontaje::LECTURA_ESCRITURA)?;
    let motivo = v.motivo_solo_lectura().ok_or_else(|| Falla::texto("un volumen sucio se montó con escritura"))?;
    exigir(motivo.contains("sucio"), || format!("el motivo no dice «sucio»: {}", motivo))?;
    exigir(v.solo_lectura(), || String::from("solo_lectura() dice que no"))?;
    let raiz = v.raiz();
    espera_error(v.crear(raiz, b"x", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::SoloLectura, "crear en un volumen sucio")?;
    let leeme = ruta(&mut v, "LEEME.TXT")?;
    exigir(leer_todo(&mut v, leeme)? == LEEME, || String::from("un volumen sucio no se puede leer"))?;
    let motivo_dicho = String::from(motivo);
    let despues = v.en_aparato().en_datos();
    exigir(despues == instantanea, || String::from("montar un volumen sucio cambió bytes del disco"))?;
    // 2. Windows lo dejó hibernado (inicio rápido): solo lectura.
    let mut v = nuevo_disco(6, 4096, 1024, "HIBERNADO")?;
    let raiz = v.raiz();
    let mut hibr = b"hibr".to_vec();
    hibr.extend_from_slice(&patron(0, 20_000));
    crear(&mut v, raiz, "hiberfil.sys", &hibr)?;
    let v = remontar_sin_exigir(v)?;
    let motivo_hibr = v.motivo_solo_lectura().ok_or_else(|| Falla::texto("un volumen hibernado se montó con escritura"))?;
    exigir(motivo_hibr.contains("hiberna"), || format!("el motivo no dice «hibernado»: {}", motivo_hibr))?;
    let motivo_hibr = String::from(motivo_hibr);
    // Con el archivo de hibernación vaciado (ya se reanudó) se escribe sin problema.
    let mut v = nuevo_disco(6, 4096, 1024, "REANUDADO")?;
    let raiz = v.raiz();
    crear(&mut v, raiz, "hiberfil.sys", &vec![0u8; 20_000])?;
    let v = remontar_sin_exigir(v)?;
    exigir(v.motivo_solo_lectura().is_none(), || String::from("un hiberfil.sys en ceros no debía impedir escribir"))?;
    drop(v);
    // 3. Sector de arranque dañado.
    let mut a = original.to_vec();
    a[3..11].copy_from_slice(b"FAT     ");
    let mut disco = DiscoMemoria::nuevo(a.clone(), 512).ok_or_else(|| Falla::texto("disco"))?;
    exigir(!reconocer(&mut disco), || String::from("reconocer acepta un disco sin la firma NTFS"))?;
    let e = match Volumen::montar_detallado(disco, OpcionesMontaje::LECTURA_ESCRITURA) {
        Ok(_) => return Err(Falla::texto("montó un disco sin la firma NTFS")),
        Err(e) => e,
    };
    exigir(matches!(e.error, ErrorArchivos::Corrupto { .. }), || format!("error {}", e.error))?;
    exigir(e.detalle.contains("sector de arranque") && e.detalle.contains("se esperaba"), || format!("detalle incompleto: {}", e.detalle))?;
    let detalle_boot = e.detalle.clone();
    let mut b = original.to_vec();
    b[0x28..0x30].copy_from_slice(&u64::MAX.to_le_bytes());
    let e = montar_falla(b)?;
    exigir(e.detalle.contains("sector de arranque"), || format!("detalle incompleto: {}", e.detalle))?;
    // 4. Un registro de la MFT con la firma rota: se dice cuál, y no se escribe nada.
    let bps = u16::from_le_bytes([original[0x0B], original[0x0C]]) as u64;
    let cl = bps * original[0x0D] as u64;
    let mft = u64::from_le_bytes(original[0x30..0x38].try_into().unwrap()) * cl;
    let rec = 1u64 << (256 - original[0x40] as u64);
    let mut c = original.to_vec();
    let donde = (mft + 5 * rec) as usize;
    exigir(&c[donde..donde + 4] == b"FILE", || format!("no se encontró el registro 5 donde se esperaba ({:#x})", donde))?;
    c[donde..donde + 4].copy_from_slice(b"BAAD");
    let copia = c.clone();
    let disco = DiscoMemoria::nuevo(c, 512).ok_or_else(|| Falla::texto("disco"))?;
    let e = match Volumen::montar_detallado(disco, OpcionesMontaje::LECTURA_ESCRITURA) {
        Ok(_) => return Err(Falla::texto("montó con la raíz dañada")),
        Err(e) => e,
    };
    exigir(matches!(e.error, ErrorArchivos::Corrupto { numero: 5, .. }), || format!("error {} y debía ser Corrupto del registro 5", e.error))?;
    exigir(e.detalle.contains("registro MFT 5") && e.detalle.contains("FILE"), || format!("detalle incompleto: {}", e.detalle))?;
    let detalle_mft = e.detalle.clone();
    // Montado de solo lectura sí monta, y al tocar la raíz dice qué está mal sin escribir.
    let mut v = montar(copia.clone(), OpcionesMontaje::SOLO_LECTURA)?;
    let raiz = v.raiz();
    match v.buscar(raiz, b"LEEME.TXT") {
        Err(ErrorArchivos::Corrupto { .. }) => {}
        otro => return Err(Falla::texto(format!("buscar en la raíz dañada dio {:?}", otro))),
    }
    exigir(v.detalle_dano().map(|d| d.contains("registro MFT 5")).unwrap_or(false), || String::from("detalle_dano no dice qué registro"))?;
    exigir(v.en_aparato().en_datos() == copia, || String::from("el volumen dañado cambió bytes del disco"))?;
    Ok(dice(
        "sucio, hibernado, sin firma, tamaño imposible y registro de la raíz roto",
        format!("«{}»; «{}»; «{}»; «{}»", motivo_dicho, motivo_hibr, detalle_boot, detalle_mft),
    ))
}

/// Como `remontar` pero sin exigir que quede de lectura y escritura.
fn remontar_sin_exigir(v: Vol) -> Result<Vol, Falla> {
    let bytes = v.en_aparato().en_datos();
    montar(bytes, OpcionesMontaje::LECTURA_ESCRITURA)
}

fn montar_falla(bytes: Vec<u8>) -> Result<ntfs::ErrorMontaje, Falla> {
    let disco = DiscoMemoria::nuevo(bytes, 512).ok_or_else(|| Falla::texto("disco"))?;
    match Volumen::montar_detallado(disco, OpcionesMontaje::LECTURA_ESCRITURA) {
        Ok(_) => Err(Falla::texto("montó un volumen que debía fallar")),
        Err(e) => Ok(e),
    }
}
