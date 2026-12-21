//! Crea `NTFS.IMG`: un volumen NTFS de 8 MiB con archivos conocidos, hecho con
//! la misma pieza `usuario/ntfs` que usa el sistema (su formateador y su
//! escritor). La prueba de `inicio` lo monta sobre un disco en memoria y
//! comprueba cada archivo.
//!
//! La imagen la hace la misma pieza que luego la lee; no hay aquí un NTFS
//! hecho por Windows, así que la verificación contra uno de Windows queda para
//! cuando exista. Antes de escribir el archivo, la herramienta revisa el
//! volumen con `comprobar`, lo desmonta, lo monta otra vez y vuelve a leer todo.
//!
//! Después de escribir la imagen, la herramienta corre sobre ella la misma
//! sección de pruebas de NTFS que corre `inicio` en Nuvarok (el archivo
//! `usuario/inicio/src/pruebas/ntfs.rs`, con un `biblioteca` e `informe`
//! mínimos): si algo falla, la construcción se detiene con todo el detalle.
//!
//! Uso: `crear-imagen-ntfs <archivo de salida>`

extern crate alloc;

mod informe;
// La misma sección de pruebas que corre `inicio` en Nuvarok.
#[path = "../../../usuario/inicio/src/pruebas/ntfs.rs"]
mod pruebas_ntfs;

use std::process::ExitCode;

use ntfs::archivos::{NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos, Tiempo};
use ntfs::{DiscoMemoria, OpcionesFormato, Volumen, formatear};

type Vol = Volumen<DiscoMemoria<Vec<u8>>>;

const TAMANO: usize = 8 * 1024 * 1024;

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
const FLUJO: &str = "comentario";
const TEXTO_FLUJO: &[u8] = b"texto del flujo con nombre";

fn lineas() -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..CANTIDAD_LINEAS {
        v.extend_from_slice(format!("linea {:05}\n", i).as_bytes());
    }
    v
}

fn patron(desde: usize, largo: usize) -> Vec<u8> {
    (desde..desde + largo).map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8).collect()
}

fn bien<T, E: std::fmt::Debug>(r: Result<T, E>, que: &str) -> Result<T, String> {
    r.map_err(|e| format!("{}: {:?}", que, e))
}

fn crear_archivo(v: &mut Vol, dir: u64, nombre: &str, contenido: &[u8]) -> Result<u64, String> {
    let n = bien(v.crear(dir, nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)), &format!("crear {}", nombre))?;
    let mut hecho = 0;
    while hecho < contenido.len() {
        let k = bien(v.escribir(n, hecho as u64, &contenido[hecho..]), &format!("escribir {}", nombre))?;
        if k == 0 {
            return Err(format!("escribir {}: no avanzó", nombre));
        }
        hecho += k;
    }
    Ok(n)
}

fn crear_dir(v: &mut Vol, dir: u64, nombre: &str) -> Result<u64, String> {
    bien(v.crear(dir, nombre.as_bytes(), &NodoNuevo::directorio(Permisos(0o755), 0, 0)), &format!("crear directorio {}", nombre))
}

fn leer_todo(v: &mut Vol, n: u64) -> Result<Vec<u8>, String> {
    let tam = bien(v.atributos(n), "atributos")?.tamano as usize;
    let mut b = vec![0u8; tam];
    let mut hecho = 0;
    while hecho < tam {
        let k = bien(v.leer(n, hecho as u64, &mut b[hecho..]), "leer")?;
        if k == 0 {
            break;
        }
        hecho += k;
    }
    b.truncate(hecho);
    Ok(b)
}

fn contenido(v: &mut Vol) -> Result<(), String> {
    let raiz = v.raiz();
    let leeme = crear_archivo(v, raiz, "LEEME.TXT", LEEME)?;
    let docs = crear_dir(v, raiz, DIR_DOCS)?;
    crear_archivo(v, docs, NOMBRE_LARGO, LARGO)?;
    crear_archivo(v, docs, "lineas.txt", &lineas())?;
    bien(v.enlazar(docs, b"copia.txt", leeme), "enlazar copia.txt")?;
    crear_archivo(v, raiz, "VACIO.DAT", b"")?;
    // Un archivo disperso: datos al principio y cerca del final, hueco en medio.
    let disperso = crear_archivo(v, raiz, "DISPERSO.BIN", &patron(0, 4096))?;
    bien(v.escribir(disperso, POS_DISPERSO, &[b'Z'; 100]), "escribir lejos en DISPERSO.BIN")?;
    bien(v.truncar(disperso, TAM_DISPERSO), "extender DISPERSO.BIN")?;
    // Un directorio grande: obliga a bloques de índice y a dividir nodos.
    let muchos = crear_dir(v, raiz, "Muchos")?;
    for i in 0..MUCHOS {
        crear_archivo(v, muchos, &format!("archivo-{:04}.txt", i), format!("numero {:04}\n", i).as_bytes())?;
    }
    // Un archivo con un flujo de datos con nombre.
    let flujo = crear_archivo(v, raiz, "con-flujo.txt", b"archivo con flujo\n")?;
    bien(v.crear_flujo(flujo, FLUJO.as_bytes()), "crear flujo")?;
    bien(v.escribir_flujo(flujo, FLUJO.as_bytes(), 0, TEXTO_FLUJO), "escribir flujo")?;
    // Un enlace simbólico.
    bien(v.crear_simbolico(raiz, b"enlace", b"LEEME.TXT", 0, 0), "crear enlace simbólico")?;
    // Dos archivos que crecen a la vez, para que queden en pedazos.
    let a = bien(v.crear(raiz, b"fragmentado.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), "crear fragmentado.bin")?;
    let b = bien(v.crear(raiz, b"intercalado.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), "crear intercalado.bin")?;
    let total = patron(0, TAM_FRAGMENTADO);
    for i in 0..TAM_FRAGMENTADO / 4096 {
        let trozo = &total[i * 4096..(i + 1) * 4096];
        bien(v.escribir(a, (i * 4096) as u64, trozo), "escribir fragmentado.bin")?;
        bien(v.escribir(b, (i * 4096) as u64, trozo), "escribir intercalado.bin")?;
    }
    // Muchos nombres para un mismo archivo: no caben en su registro y pasan a
    // registros de extensión con una lista de atributos.
    let enlaces = crear_dir(v, raiz, "Enlaces")?;
    for i in 0..ENLACES {
        bien(v.enlazar(enlaces, format!("enlace-con-nombre-bastante-largo-numero-{:03}.txt", i).as_bytes(), leeme), "enlazar")?;
    }
    Ok(())
}

/// Vuelve a leer todo lo que `contenido` creó.
fn verificar(v: &mut Vol) -> Result<(), String> {
    let raiz = v.raiz();
    let buscar = |v: &mut Vol, d: u64, n: &str| bien(v.buscar(d, n.as_bytes()), &format!("buscar {}", n));
    let exigir = |c: bool, m: &str| if c { Ok(()) } else { Err(m.to_string()) };
    let leeme = buscar(v, raiz, "LEEME.TXT")?;
    exigir(leer_todo(v, leeme)? == LEEME, "LEEME.TXT distinto")?;
    exigir(bien(v.atributos(leeme), "atributos")?.enlaces as usize == 2 + ENLACES, "enlaces de LEEME.TXT")?;
    let docs = buscar(v, raiz, DIR_DOCS)?;
    let l = buscar(v, docs, NOMBRE_LARGO)?;
    exigir(leer_todo(v, l)? == LARGO, "archivo de nombre largo distinto")?;
    let li = buscar(v, docs, "lineas.txt")?;
    exigir(leer_todo(v, li)? == lineas(), "lineas.txt distinto")?;
    exigir(buscar(v, docs, "copia.txt")? == leeme, "copia.txt no es LEEME.TXT")?;
    let vacio = buscar(v, raiz, "VACIO.DAT")?;
    exigir(bien(v.atributos(vacio), "atributos")?.tamano == 0, "VACIO.DAT no está vacío")?;
    let d = buscar(v, raiz, "DISPERSO.BIN")?;
    let at = bien(v.atributos(d), "atributos")?;
    exigir(at.tamano == TAM_DISPERSO, "tamaño de DISPERSO.BIN")?;
    exigir(at.bloques * 512 < TAM_DISPERSO / 2, "DISPERSO.BIN no es disperso")?;
    let mut b = vec![0u8; 4096];
    bien(v.leer(d, 0, &mut b), "leer DISPERSO.BIN")?;
    exigir(b == patron(0, 4096), "inicio de DISPERSO.BIN")?;
    let mut h = vec![0xAAu8; 4096];
    bien(v.leer(d, 1024 * 1024, &mut h), "leer el hueco")?;
    exigir(h.iter().all(|&x| x == 0), "el hueco de DISPERSO.BIN no lee ceros")?;
    let mut z = vec![0u8; 100];
    bien(v.leer(d, POS_DISPERSO, &mut z), "leer el final de DISPERSO.BIN")?;
    exigir(z.iter().all(|&x| x == b'Z'), "datos lejanos de DISPERSO.BIN")?;
    let muchos = buscar(v, raiz, "Muchos")?;
    for i in 0..MUCHOS {
        let n = buscar(v, muchos, &format!("archivo-{:04}.txt", i))?;
        exigir(leer_todo(v, n)? == format!("numero {:04}\n", i).as_bytes(), "contenido de un archivo de Muchos")?;
    }
    let mut vistos = 0usize;
    let mut pos = 0u64;
    loop {
        let r = bien(
            v.leer_directorio(muchos, pos, &mut |e| {
                if e.nombre != b"." && e.nombre != b".." {
                    vistos += 1;
                }
                true
            }),
            "leer directorio Muchos",
        )?;
        if r.termino {
            break;
        }
        pos = r.siguiente;
    }
    exigir(vistos == MUCHOS, "cantidad de entradas de Muchos")?;
    let f = buscar(v, raiz, "con-flujo.txt")?;
    let mut t = vec![0u8; 64];
    let k = bien(v.leer_flujo(f, FLUJO.as_bytes(), 0, &mut t), "leer flujo")?;
    exigir(&t[..k] == TEXTO_FLUJO, "flujo con nombre distinto")?;
    let e = buscar(v, raiz, "enlace")?;
    let mut d = [0u8; 64];
    let k = bien(v.leer_simbolico(e, &mut d), "leer enlace simbólico")?;
    exigir(&d[..k] == b"LEEME.TXT", "destino del enlace simbólico")?;
    let esperado = patron(0, TAM_FRAGMENTADO);
    for nombre in ["fragmentado.bin", "intercalado.bin"] {
        let n = buscar(v, raiz, nombre)?;
        exigir(leer_todo(v, n)? == esperado, "archivo fragmentado distinto")?;
    }
    let enlaces = buscar(v, raiz, "Enlaces")?;
    for i in 0..ENLACES {
        let n = buscar(v, enlaces, &format!("enlace-con-nombre-bastante-largo-numero-{:03}.txt", i))?;
        exigir(n == leeme, "un enlace duro no apunta a LEEME.TXT")?;
    }
    Ok(())
}

fn comprobar(v: &mut Vol, cuando: &str) -> Result<(), String> {
    let r = bien(v.comprobar(), "comprobar")?;
    println!(
        "   {}: {} registros en uso, {} directorios, {} archivos, {} entradas de índice, {} clústeres en uso",
        cuando, r.registros_en_uso, r.directorios, r.archivos, r.entradas_de_indice, r.clusteres_en_uso
    );
    if !r.es_correcta() {
        let mut m = format!("la revisión de {} encontró {} problemas:", cuando, r.total_problemas);
        for p in &r.problemas {
            m.push_str("\n   - ");
            m.push_str(p);
        }
        return Err(m);
    }
    Ok(())
}

fn armar() -> Result<Vec<u8>, String> {
    let disco = DiscoMemoria::nuevo(vec![0u8; TAMANO], 512).ok_or("no se pudo armar el disco en memoria")?;
    let opciones = OpcionesFormato {
        etiqueta: b"PRUEBA-NTFS".to_vec(),
        hora: Tiempo::de_segundos(1_766_000_000),
        ..OpcionesFormato::default()
    };
    let disco = match formatear(disco, &opciones) {
        Ok(d) => d,
        Err(e) => return Err(format!("formatear: {:?}", e.error)),
    };
    let mut v = ntfs::montar(disco, OpcionesMontaje::LECTURA_ESCRITURA).map_err(|e| format!("montar el volumen nuevo: {:?}", e))?;
    v.poner_hora(Tiempo::de_segundos(1_766_000_100));
    contenido(&mut v)?;
    verificar(&mut v)?;
    comprobar(&mut v, "tras escribir")?;
    let disco = v.en_aparato();
    let mut v = match Volumen::montar_detallado(disco, OpcionesMontaje::LECTURA_ESCRITURA) {
        Ok(v) => v,
        Err(e) => return Err(format!("montar de nuevo: {:?}: {}", e.error, e.detalle)),
    };
    if let Some(m) = v.motivo_solo_lectura() {
        return Err(format!("al montar de nuevo quedó de solo lectura: {}", m));
    }
    verificar(&mut v)?;
    comprobar(&mut v, "tras montar de nuevo")?;
    Ok(v.en_aparato().en_datos())
}

/// Operaciones al azar sobre un volumen nuevo, comparadas con un modelo hecho
/// de mapas y vectores: crear, escribir, truncar, renombrar (también
/// reemplazando), borrar y leer en varios directorios, desmontando, montando de
/// nuevo y revisando cada cierto tiempo. Si el volumen y el modelo discrepan en
/// algo, se dice qué operación, con qué argumentos y en qué paso.
fn modelo(mib: usize, cluster: u32, registro: u32, semilla: u64, pasos: usize) -> Result<String, String> {
    use std::collections::BTreeMap;

    let disco = DiscoMemoria::nuevo(vec![0u8; mib * 1024 * 1024], 512).ok_or("disco")?;
    let opciones = OpcionesFormato { tam_cluster: cluster, tam_registro: registro, hora: Tiempo::de_segundos(1_766_000_000), ..OpcionesFormato::default() };
    let disco = formatear(disco, &opciones).map_err(|e| format!("formatear: {:?}", e.error))?;
    let mut v = ntfs::montar(disco, OpcionesMontaje::LECTURA_ESCRITURA).map_err(|e| format!("montar: {:?}", e))?;
    let raiz = v.raiz();
    let mut dirs = Vec::new();
    for i in 0..4 {
        dirs.push(bien(v.crear(raiz, format!("dir{}", i).as_bytes(), &NodoNuevo::directorio(Permisos(0o755), 0, 0)), "crear directorio")?);
    }
    // (directorio, nombre en mayúsculas) -> (nombre tal como se creó, contenido)
    let mut m: BTreeMap<(usize, String), (String, Vec<u8>)> = BTreeMap::new();
    let mut azar = Azar(semilla | 1);
    let mut cuenta = [0u64; 6];
    let nombre_al_azar = |azar: &mut Azar| {
        let base = format!("Archivo-{:03}{}", azar.hasta(120), if azar.hasta(3) == 0 { "-con-un-nombre-largo-para-llenar-bloques-de-indice-y-forzar-divisiones" } else { "" });
        if azar.hasta(2) == 0 { base.to_lowercase() } else { base }
    };
    let relleno = |azar: &mut Azar, n: usize| -> Vec<u8> {
        let b = azar.hasta(256) as u8;
        (0..n).map(|i| b.wrapping_add(i as u8).wrapping_mul(3)).collect()
    };
    for paso in 0..pasos {
        let d = azar.hasta(4) as usize;
        let op = azar.hasta(100);
        let ctx = |que: &str| format!("modelo (semilla {}, {} MiB, clúster {}) paso {}: {}", semilla, mib, cluster, paso, que);
        if op < 25 {
            // Crear.
            let nombre = nombre_al_azar(&mut azar);
            let clave = (d, nombre.to_uppercase());
            let r = v.crear(dirs[d], nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0));
            if m.contains_key(&clave) {
                if !matches!(r, Err(ntfs::archivos::ErrorArchivos::YaExiste)) {
                    return Err(ctx(&format!("crear «{}» que existe debía dar YaExiste y dio {:?}", nombre, r)));
                }
            } else {
                bien(r, &ctx(&format!("crear «{}»", nombre)))?;
                m.insert(clave, (nombre, Vec::new()));
            }
            cuenta[0] += 1;
        } else if op < 55 && !m.is_empty() {
            // Escribir.
            let k = m.keys().nth(azar.hasta(m.len() as u64) as usize).cloned().unwrap();
            let off = if azar.hasta(4) == 0 { azar.hasta(250_000) } else { azar.hasta(20_000) } as usize;
            let len = 1 + if azar.hasta(5) == 0 { azar.hasta(60_000) } else { azar.hasta(3_000) } as usize;
            let datos = relleno(&mut azar, len);
            let nombre = m[&k].0.clone();
            let n = bien(v.buscar(dirs[k.0], nombre.to_uppercase().as_bytes()), &ctx(&format!("buscar «{}» en mayúsculas", nombre)))?;
            let hecho = bien(v.escribir(n, off as u64, &datos), &ctx(&format!("escribir {} bytes en {} de «{}»", len, off, nombre)))?;
            if hecho != len {
                return Err(ctx(&format!("escribió {} de {} bytes en «{}»", hecho, len, nombre)));
            }
            let c = &mut m.get_mut(&k).unwrap().1;
            if c.len() < off + len {
                c.resize(off + len, 0);
            }
            c[off..off + len].copy_from_slice(&datos);
            cuenta[1] += 1;
        } else if op < 65 && !m.is_empty() {
            // Truncar.
            let k = m.keys().nth(azar.hasta(m.len() as u64) as usize).cloned().unwrap();
            let tam = if azar.hasta(4) == 0 { 0 } else { azar.hasta(300_000) } as usize;
            let nombre = m[&k].0.clone();
            let n = bien(v.buscar(dirs[k.0], nombre.as_bytes()), &ctx("buscar para truncar"))?;
            bien(v.truncar(n, tam as u64), &ctx(&format!("truncar «{}» a {}", nombre, tam)))?;
            m.get_mut(&k).unwrap().1.resize(tam, 0);
            cuenta[2] += 1;
        } else if op < 80 && !m.is_empty() {
            // Renombrar, a veces encima de otro archivo.
            let k = m.keys().nth(azar.hasta(m.len() as u64) as usize).cloned().unwrap();
            let d2 = azar.hasta(4) as usize;
            let nuevo = nombre_al_azar(&mut azar);
            let k2 = (d2, nuevo.to_uppercase());
            let nombre = m[&k].0.clone();
            let r = bien(v.renombrar(dirs[k.0], nombre.as_bytes(), dirs[d2], nuevo.as_bytes()), &ctx(&format!("renombrar «{}» de dir{} a «{}» en dir{}", nombre, k.0, nuevo, d2)))?;
            if k == k2 {
                // El mismo nombre en otras mayúsculas (o idéntico).
                m.get_mut(&k).unwrap().0 = nuevo;
            } else {
                let datos = m.remove(&k).unwrap().1;
                let habia = m.insert(k2, (nuevo.clone(), datos)).is_some();
                if habia != r.is_some() {
                    return Err(ctx(&format!("renombrar encima: el modelo dice que {} y el volumen devolvió {:?}", if habia { "había uno" } else { "no había" }, r)));
                }
                if let Some(des) = r {
                    bien(v.liberar(des.nodo), &ctx("liberar el reemplazado"))?;
                }
            }
            cuenta[3] += 1;
        } else if op < 90 && !m.is_empty() {
            // Borrar.
            let k = m.keys().nth(azar.hasta(m.len() as u64) as usize).cloned().unwrap();
            let nombre = m.remove(&k).unwrap().0;
            let des = bien(v.desenlazar(dirs[k.0], nombre.as_bytes()), &ctx(&format!("desenlazar «{}»", nombre)))?;
            bien(v.liberar(des.nodo), &ctx("liberar"))?;
            cuenta[4] += 1;
        } else if !m.is_empty() {
            // Leer y comparar uno entero.
            let k = m.keys().nth(azar.hasta(m.len() as u64) as usize).cloned().unwrap();
            let (nombre, esperado) = m[&k].clone();
            let n = bien(v.buscar(dirs[k.0], nombre.as_bytes()), &ctx("buscar para leer"))?;
            let leido = leer_todo(&mut v, n)?;
            if leido != esperado {
                let donde = leido.iter().zip(esperado.iter()).position(|(a, b)| a != b);
                return Err(ctx(&format!("«{}» leyó {} bytes y debía tener {}; primera diferencia en {:?}", nombre, leido.len(), esperado.len(), donde)));
            }
            cuenta[5] += 1;
        }
        if paso % 400 == 399 || paso + 1 == pasos {
            // Desmontar, montar de nuevo y comparar todo.
            let bytes = v.en_aparato();
            v = match Volumen::montar_detallado(bytes, OpcionesMontaje::LECTURA_ESCRITURA) {
                Ok(v) => v,
                Err(e) => return Err(ctx(&format!("montar de nuevo: {:?}: {}", e.error, e.detalle))),
            };
            if let Some(mt) = v.motivo_solo_lectura() {
                return Err(ctx(&format!("al montar de nuevo quedó de solo lectura: {}", mt)));
            }
            let r = bien(v.comprobar(), &ctx("comprobar"))?;
            if !r.es_correcta() {
                return Err(ctx(&format!("la revisión encontró {} problemas: {}", r.total_problemas, r.problemas.join("; "))));
            }
            for (i, dir) in dirs.iter().enumerate() {
                let mut nombres: Vec<String> = Vec::new();
                let mut pos = 0u64;
                loop {
                    let r = bien(
                        v.leer_directorio(*dir, pos, &mut |e| {
                            if e.nombre != b"." && e.nombre != b".." {
                                nombres.push(String::from_utf8_lossy(e.nombre).into_owned());
                            }
                            true
                        }),
                        &ctx("listar"),
                    )?;
                    if r.termino {
                        break;
                    }
                    pos = r.siguiente;
                }
                let mut esperados: Vec<String> = m.iter().filter(|(k, _)| k.0 == i).map(|(_, (n, _))| n.clone()).collect();
                nombres.sort();
                esperados.sort();
                if nombres != esperados {
                    return Err(ctx(&format!("dir{} lista {} nombres y el modelo tiene {}: {:?} contra {:?}", i, nombres.len(), esperados.len(), nombres, esperados)));
                }
            }
            for (k, (nombre, esperado)) in &m {
                let n = bien(v.buscar(dirs[k.0], nombre.as_bytes()), &ctx(&format!("buscar «{}»", nombre)))?;
                if leer_todo(&mut v, n)? != *esperado {
                    return Err(ctx(&format!("«{}» tras montar de nuevo tiene otro contenido", nombre)));
                }
            }
        }
    }
    let libres = bien(v.info_volumen(), "info_volumen")?.bloques_libres;
    Ok(format!(
        "modelo (semilla {}, {} MiB, clúster {}, registro {}): {} pasos ({} crear, {} escribir, {} truncar, {} renombrar, {} borrar, {} leer), {} archivos al final, {} clústeres libres",
        semilla, mib, cluster, registro, pasos, cuenta[0], cuenta[1], cuenta[2], cuenta[3], cuenta[4], cuenta[5], m.len(), libres
    ))
}

/// Llena un volumen chico hasta que se acaba el espacio (con archivos grandes
/// y con muchos archivos chicos), comprueba que lo único que pasa es el error
/// que corresponde, que el volumen queda sano, y que al borrar todo vuelve a
/// haber lugar.
fn lleno(cluster: u32, registro: u32) -> Result<String, String> {
    use ntfs::archivos::ErrorArchivos;
    let ctx = |que: &str| format!("lleno (clúster {}, registro {}): {}", cluster, registro, que);
    let disco = DiscoMemoria::nuevo(vec![0u8; 4 * 1024 * 1024], 512).ok_or("disco")?;
    let opciones = OpcionesFormato { tam_cluster: cluster, tam_registro: registro, hora: Tiempo::de_segundos(1_766_000_000), ..OpcionesFormato::default() };
    let disco = formatear(disco, &opciones).map_err(|e| format!("formatear: {:?}", e.error))?;
    let mut v = ntfs::montar(disco, OpcionesMontaje::LECTURA_ESCRITURA).map_err(|e| format!("montar: {:?}", e))?;
    let raiz = v.raiz();
    let libres0 = bien(v.info_volumen(), "info_volumen")?.bloques_libres;
    let mut creados: Vec<(String, u64)> = Vec::new();
    // Archivos grandes hasta que no quepa más.
    let bloque = patron(0, 100_000);
    let mut error_al_llenar = None;
    for i in 0..1000 {
        let nombre = format!("grande-{:04}.bin", i);
        let n = match v.crear(raiz, nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)) {
            Ok(n) => n,
            Err(e) => {
                error_al_llenar = Some(e);
                break;
            }
        };
        creados.push((nombre.clone(), n));
        let mut pos = 0u64;
        let mut fallo = None;
        for _ in 0..8 {
            match v.escribir(n, pos, &bloque) {
                Ok(k) if k == bloque.len() => pos += k as u64,
                Ok(k) => {
                    pos += k as u64;
                    fallo = Some(ErrorArchivos::SinEspacio);
                    break;
                }
                Err(e) => {
                    fallo = Some(e);
                    break;
                }
            }
        }
        // Lo que se alcanzó a escribir se lee igual.
        let leido = leer_todo(&mut v, n)?;
        if leido.len() as u64 != pos || leido != bloque.iter().cycle().take(pos as usize).cloned().collect::<Vec<u8>>() {
            return Err(ctx(&format!("«{}» tiene {} bytes y se escribieron {}, o con otro contenido", nombre, leido.len(), pos)));
        }
        if let Some(e) = fallo {
            error_al_llenar = Some(e);
            break;
        }
    }
    match error_al_llenar {
        Some(ErrorArchivos::SinEspacio) | Some(ErrorArchivos::SinNodos) => {}
        otro => return Err(ctx(&format!("al llenar el volumen se esperaba SinEspacio y salió {:?}", otro))),
    }
    let r = bien(v.comprobar(), &ctx("comprobar lleno"))?;
    if !r.es_correcta() {
        return Err(ctx(&format!("lleno: la revisión encontró {} problemas: {}", r.total_problemas, r.problemas.join("; "))));
    }
    // Con el volumen lleno, crear sigue fallando con el error correcto y sin dejar nada.
    for i in 0..3 {
        match v.crear(raiz, format!("sobra-{}", i).as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)) {
            Err(ErrorArchivos::SinEspacio) | Err(ErrorArchivos::SinNodos) => {}
            Ok(n) => {
                // Un archivo chico puede caber en el registro; se quita para seguir.
                let d = bien(v.desenlazar(raiz, format!("sobra-{}", i).as_bytes()), "desenlazar")?;
                bien(v.liberar(n), "liberar")?;
                let _ = d;
            }
            Err(e) => return Err(ctx(&format!("crear con el volumen lleno dio {:?}", e))),
        }
    }
    let r = bien(v.comprobar(), &ctx("comprobar tras fallos"))?;
    if !r.es_correcta() {
        return Err(ctx(&format!("tras los fallos: {} problemas: {}", r.total_problemas, r.problemas.join("; "))));
    }
    // Borrar todo devuelve el lugar.
    for (nombre, n) in &creados {
        let d = bien(v.desenlazar(raiz, nombre.as_bytes()), "desenlazar")?;
        bien(v.liberar(d.nodo), "liberar")?;
        let _ = n;
    }
    let libres1 = bien(v.info_volumen(), "info_volumen")?.bloques_libres;
    if libres1 + 40 < libres0 {
        return Err(ctx(&format!("al borrar todo quedaron {} clústeres libres y había {}", libres1, libres0)));
    }
    let n = crear_archivo(&mut v, raiz, "despues.bin", &bloque)?;
    if leer_todo(&mut v, n)? != bloque {
        return Err(ctx("tras vaciar, un archivo nuevo no se lee igual"));
    }
    // Muchos archivos vacíos hasta que se acaben los registros o el espacio.
    let mut vacios = 0usize;
    let motivo = loop {
        match v.crear(raiz, format!("vacio-{:05}", vacios).as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)) {
            Ok(_) => vacios += 1,
            Err(e) => break e,
        }
        if vacios > 20_000 {
            return Err(ctx("20000 archivos vacíos y no se acaba"));
        }
    };
    if !matches!(motivo, ErrorArchivos::SinEspacio | ErrorArchivos::SinNodos) {
        return Err(ctx(&format!("al llenar de archivos vacíos se esperaba SinEspacio o SinNodos y salió {:?}", motivo)));
    }
    let r = bien(v.comprobar(), &ctx("comprobar tras archivos vacíos"))?;
    if !r.es_correcta() {
        return Err(ctx(&format!("tras llenar de vacíos: {} problemas: {}", r.total_problemas, r.problemas.join("; "))));
    }
    let mut v = match Volumen::montar_detallado(v.en_aparato(), OpcionesMontaje::LECTURA_ESCRITURA) {
        Ok(v) => v,
        Err(e) => return Err(ctx(&format!("montar de nuevo: {:?}: {}", e.error, e.detalle))),
    };
    let r = bien(v.comprobar(), &ctx("comprobar tras montar"))?;
    if !r.es_correcta() {
        return Err(ctx(&format!("tras montar de nuevo: {} problemas: {}", r.total_problemas, r.problemas.join("; "))));
    }
    Ok(format!(
        "lleno (clúster {}, registro {}): {} archivos grandes hasta {:?}, {} vacíos hasta {:?}; sano y con lugar al borrar",
        cluster,
        registro,
        creados.len(),
        error_al_llenar,
        vacios,
        motivo
    ))
}

/// Un generador de números pseudoaleatorios, siempre el mismo.
struct Azar(u64);

impl Azar {
    fn siguiente(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn hasta(&mut self, n: u64) -> u64 {
        self.siguiente() % n.max(1)
    }
}

/// Recorre todo el árbol leyendo lo que pueda; los errores no importan (el
/// volumen está dañado a propósito), solo que no haya un pánico ni se cuelgue.
fn recorrer(v: &mut Vol, dir: u64, profundidad: usize, cuenta: &mut usize) {
    if profundidad > 8 || *cuenta > 5000 {
        return;
    }
    let mut entradas: Vec<(Vec<u8>, u64, ntfs::archivos::TipoNodo)> = Vec::new();
    let mut pos = 0u64;
    for _ in 0..100_000 {
        let r = v.leer_directorio(dir, pos, &mut |e| {
            if entradas.len() < 2000 {
                entradas.push((e.nombre.to_vec(), e.nodo, e.tipo));
            }
            true
        });
        match r {
            Ok(r) if !r.termino && r.siguiente != pos => pos = r.siguiente,
            _ => break,
        }
    }
    for (nombre, nodo, tipo) in entradas {
        *cuenta += 1;
        if nombre == b"." || nombre == b".." {
            continue;
        }
        let _ = v.buscar(dir, &nombre);
        let _ = v.atributos(nodo);
        let _ = v.flujos(nodo);
        let _ = v.info_ntfs(nodo);
        match tipo {
            ntfs::archivos::TipoNodo::Directorio => recorrer(v, nodo, profundidad + 1, cuenta),
            ntfs::archivos::TipoNodo::EnlaceSimbolico => {
                let mut d = [0u8; 256];
                let _ = v.leer_simbolico(nodo, &mut d);
            }
            _ => {
                let mut b = vec![0u8; 70_000];
                let _ = v.leer(nodo, 0, &mut b);
                let _ = v.leer(nodo, 1_000_000, &mut b[..4096]);
            }
        }
    }
}

/// Intenta escribir de varias maneras sobre un volumen que puede estar dañado.
fn escribir_a_ciegas(v: &mut Vol) {
    let raiz = v.raiz();
    let _ = v.info_volumen();
    if let Ok(n) = v.crear(raiz, b"fuzz.bin", &NodoNuevo::archivo(Permisos(0o644), 0, 0)) {
        let _ = v.escribir(n, 0, &[7u8; 20_000]);
        let _ = v.escribir(n, 3 * 1024 * 1024, &[9u8; 100]);
        let _ = v.truncar(n, 5000);
        let _ = v.enlazar(raiz, b"fuzz-enlace", n);
        let _ = v.renombrar(raiz, b"fuzz.bin", raiz, b"FUZZ-otro.bin");
        let _ = v.crear_flujo(n, b"s");
        let _ = v.desenlazar(raiz, b"FUZZ-otro.bin");
        if let Ok(d) = v.desenlazar(raiz, b"fuzz-enlace") {
            let _ = v.liberar(d.nodo);
        }
    }
    if let Ok(d) = v.crear(raiz, b"fuzz-dir", &NodoNuevo::directorio(Permisos(0o755), 0, 0)) {
        for i in 0..40 {
            let _ = v.crear(d, format!("n{:03}", i).as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0));
        }
    }
    let _ = v.vaciar();
    let _ = v.comprobar();
}

/// Daña la imagen en lugares al azar, la monta y la recorre. Lo que se pide es
/// que ninguna entrada dañada cause un pánico (en el sistema, abortaría el
/// servicio) ni un ciclo sin fin: el volumen puede fallar, no caerse.
fn robustez(imagen: &[u8]) -> Result<(), String> {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc;
    use std::time::Duration;

    const VUELTAS: u64 = 600;
    let mut ok = 0u64;
    let montadas = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let rechazadas = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let con_problemas = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    for semilla in 1..=VUELTAS {
        let (montadas, rechazadas, con_problemas) = (montadas.clone(), rechazadas.clone(), con_problemas.clone());
        let mut disco = imagen.to_vec();
        let mut azar = Azar(semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let cuantos = 1 + azar.hasta(12);
        for _ in 0..cuantos {
            // La MFT (desde el clúster 2), los índices y datos (después de su zona) o cualquier lugar.
            let pos = match azar.hasta(10) {
                0..=3 => 8192 + azar.hasta(600 * 1024),
                4..=7 => 1024 * 1024 + azar.hasta(1024 * 1024),
                _ => azar.hasta(disco.len() as u64),
            } as usize;
            match azar.hasta(4) {
                0 => disco[pos] ^= 1 << azar.hasta(8),
                1 => disco[pos] = azar.hasta(256) as u8,
                2 => disco[pos] = 0xFF,
                _ => {
                    let n = (1 + azar.hasta(32) as usize).min(disco.len() - pos);
                    for b in &mut disco[pos..pos + n] {
                        *b = azar.hasta(256) as u8;
                    }
                }
            }
        }
        let (tx, rx) = mpsc::channel();
        let hilo = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let r = catch_unwind(AssertUnwindSafe(|| {
                    for solo_lectura in [true, false] {
                        let opciones = if solo_lectura { OpcionesMontaje::SOLO_LECTURA } else { OpcionesMontaje::LECTURA_ESCRITURA };
                        let disco = match DiscoMemoria::nuevo(disco.clone(), 512) {
                            Some(d) => d,
                            None => return,
                        };
                        let mut v = match Volumen::montar_detallado(disco, opciones) {
                            Ok(v) => v,
                            Err(_) => {
                                rechazadas.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                continue;
                            }
                        };
                        montadas.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let raiz = v.raiz();
                        let mut cuenta = 0;
                        recorrer(&mut v, raiz, 0, &mut cuenta);
                        if let Ok(r) = v.comprobar() {
                            if !r.es_correcta() {
                                con_problemas.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                        if !solo_lectura {
                            escribir_a_ciegas(&mut v);
                        }
                        let _ = v.en_aparato();
                    }
                }));
                let _ = tx.send(r.is_ok());
            })
            .map_err(|e| format!("no se pudo lanzar el hilo de la prueba de robustez: {}", e))?;
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(true) => {
                ok += 1;
                let _ = hilo.join();
            }
            Ok(false) => {
                let _ = hilo.join();
                return Err(format!("robustez: la semilla {} provocó un pánico (ver arriba) con {} bytes dañados", semilla, cuantos));
            }
            Err(_) => return Err(format!("robustez: la semilla {} no terminó en 60 segundos (¿un ciclo sin fin?)", semilla)),
        }
    }
    println!(
        "   robustez: {} imágenes dañadas al azar, sin pánicos ni cuelgues ({} montajes, {} rechazados por el daño, {} revisiones con problemas)",
        ok,
        montadas.load(std::sync::atomic::Ordering::Relaxed),
        rechazadas.load(std::sync::atomic::Ordering::Relaxed),
        con_problemas.load(std::sync::atomic::Ordering::Relaxed)
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("uso: crear-imagen-ntfs <archivo de salida>");
        return ExitCode::from(2);
    }
    match armar() {
        Ok(bytes) => match std::fs::write(&args[1], &bytes) {
            Ok(()) => {
                println!("   escrito {} ({} bytes)", args[1], bytes.len());
                for (mib, cluster, registro, semilla) in [(16usize, 4096u32, 1024u32, 11u64), (16, 512, 1024, 22), (16, 1024, 4096, 33)] {
                    match modelo(mib, cluster, registro, semilla, 2400) {
                        Ok(m) => println!("   {}", m),
                        Err(m) => {
                            eprintln!("crear-imagen-ntfs: {}", m);
                            return ExitCode::FAILURE;
                        }
                    }
                }
                for (cluster, registro) in [(4096u32, 1024u32), (512, 1024), (1024, 4096)] {
                    match lleno(cluster, registro) {
                        Ok(m) => println!("   {}", m),
                        Err(m) => {
                            eprintln!("crear-imagen-ntfs: {}", m);
                            return ExitCode::FAILURE;
                        }
                    }
                }
                if let Err(m) = robustez(&bytes) {
                    eprintln!("crear-imagen-ntfs: {}", m);
                    return ExitCode::FAILURE;
                }
                let inicio = biblioteca::Inicio::con(vec![("ntfs.img".to_string(), bytes)]);
                let mut informe = informe::Informe::default();
                pruebas_ntfs::ejecutar(&mut informe, &inicio);
                println!("   sección de pruebas de NTFS: {} bien, {} mal", informe.bien, informe.mal);
                if informe.mal > 0 {
                    return ExitCode::FAILURE;
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("no se pudo escribir {}: {}", args[1], e);
                ExitCode::FAILURE
            }
        },
        Err(m) => {
            eprintln!("crear-imagen-ntfs: {}", m);
            ExitCode::FAILURE
        }
    }
}
