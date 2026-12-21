//! Crea `NTFS.IMG`: un volumen NTFS de 8 MiB con archivos conocidos, hecho con
//! la misma pieza `usuario/ntfs` que usa el sistema (su formateador y su
//! escritor). La sección de pruebas de `inicio` lo monta sobre un disco en
//! memoria y comprueba cada archivo, en la máquina de César.
//!
//! La imagen la hace la misma pieza que luego la lee; no hay aquí un NTFS
//! hecho por Windows, así que la verificación contra uno de Windows queda para
//! cuando exista. Esta herramienta no prueba nada: solo formatea, escribe el
//! contenido y guarda los bytes. Las comprobaciones viven en la sección de
//! `inicio`.
//!
//! Uso: `crear-imagen-ntfs <archivo de salida>`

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
    Ok(v.en_aparato().en_datos())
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
