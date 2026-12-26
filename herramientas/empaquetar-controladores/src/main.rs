//! Arma los paquetes de controladores que lleva la imagen de arranque.
//!
//! ```text
//! empaquetar-controladores --modulos <carpeta> --firmware <carpeta> \
//!     --salida <carpeta> [--arranque <familia>[,<familia>…]] \
//!     [--modulos-arranque <módulo>[,<módulo>…]] [--tope <bytes>]
//! ```
//!
//! - `--modulos`: los objetos compartidos de `usuario/controladores`, ya sin
//!   información de depuración. Se toma todo archivo llamado `ctl-*`.
//! - `--firmware`: la carpeta de firmware de la máquina que construye. Solo entra
//!   lo que algún módulo declara en su ficha.
//! - `--salida`: donde quedan `CONTROLADORES.PAQ` (y `.P01`… si no cabe en un
//!   archivo de FAT32) y `ARRANQUE.PAQ`.
//! - `--arranque`: las familias cuyos módulos y firmware van en `ARRANQUE.PAQ`,
//!   que se carga entero en memoria antes de que haya discos.
//! - `--modulos-arranque`: módulos sueltos que van también en `ARRANQUE.PAQ`, sin
//!   su firmware: los que hacen falta pronto y lo reciben por otro lado o andan
//!   sin él.
//! - `--tope`: bytes de cada parte como mucho.
//!
//! Los módulos se comprimen con el programa `zstd` del sistema. El firmware que
//! ya viene comprimido (`.zst`, `.xz`) entra tal cual. Lo que pide un módulo y no
//! está en la carpeta se avisa y queda anotado en el índice; no detiene nada. Un
//! módulo mal hecho sí: no se arma ningún paquete.

mod archivos;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use archivos::Hallado;
use comun::elf::Elf;
use paquete_controladores::ficha::{Leida, SECCION};
use paquete_controladores::indice::{
    ARRANQUE, CONTROLADORES, Cabecera, Firmware, Formato, Indice, Lugar, MAX_PARTES, Modulo, coincide, nombre_parte, suma,
};
use paquete_controladores::{Huella, texto_huella};

/// Lo más que mide un archivo de FAT32.
const TOPE_FAT32: u64 = u32::MAX as u64;

type Resultado<T> = Result<T, String>;

struct Opciones {
    modulos: PathBuf,
    firmware: PathBuf,
    salida: PathBuf,
    arranque: Vec<String>,
    modulos_arranque: Vec<String>,
    tope: u64,
}

/// De dónde salen los bytes de una pieza.
enum Origen {
    Bytes(Vec<u8>),
    Archivo(PathBuf),
}

/// Un contenido que va en los paquetes una sola vez, aunque tenga varios nombres.
struct Pieza {
    origen: Origen,
    formato: Formato,
    largo: u64,
    largo_original: u64,
}

struct ModuloLeido {
    ficha: Leida,
    pieza: usize,
}

struct FirmwareLeido {
    nombre: String,
    pieza: usize,
    /// Lo pide un módulo de los de arranque.
    de_arranque: bool,
}

fn main() -> ExitCode {
    match correr() {
        Ok(()) => ExitCode::SUCCESS,
        Err(texto) => {
            eprintln!("empaquetar-controladores: {texto}");
            ExitCode::FAILURE
        }
    }
}

fn opciones() -> Resultado<Opciones> {
    let (mut modulos, mut firmware, mut salida) = (None, None, None);
    let (mut arranque, mut modulos_arranque, mut tope) = (Vec::new(), Vec::new(), TOPE_FAT32);
    let lista = |v: &std::ffi::OsStr| -> Vec<String> { v.to_string_lossy().split(',').filter(|f| !f.is_empty()).map(String::from).collect() };
    let mut args = std::env::args_os().skip(1);
    while let Some(opcion) = args.next() {
        let opcion = opcion.to_string_lossy().into_owned();
        let valor = args.next().ok_or_else(|| format!("a {opcion} le falta su valor"))?;
        match opcion.as_str() {
            "--modulos" => modulos = Some(PathBuf::from(valor)),
            "--firmware" => firmware = Some(PathBuf::from(valor)),
            "--salida" => salida = Some(PathBuf::from(valor)),
            "--arranque" => arranque = lista(&valor),
            "--modulos-arranque" => modulos_arranque = lista(&valor),
            "--tope" => {
                let texto = valor.to_string_lossy();
                tope = texto.parse().map_err(|_| format!("--tope {texto}: no es una cantidad de bytes"))?;
                if tope > TOPE_FAT32 {
                    return Err(format!("--tope {tope}: un archivo de FAT32 no pasa de {TOPE_FAT32} bytes"));
                }
            }
            otra => return Err(format!("no hay una opción «{otra}»")),
        }
    }
    Ok(Opciones {
        modulos: modulos.ok_or("falta --modulos")?,
        firmware: firmware.ok_or("falta --firmware")?,
        salida: salida.ok_or("falta --salida")?,
        arranque,
        modulos_arranque,
        tope,
    })
}

fn correr() -> Resultado<()> {
    let o = opciones()?;
    let mut piezas: Vec<Pieza> = Vec::new();
    let (huella, modulos) = leer_modulos(&o.modulos, &mut piezas)?;
    let (firmware, faltan) = elegir_firmware(&o, &modulos, &mut piezas)?;

    if let Some(n) = o.modulos_arranque.iter().find(|n| !modulos.iter().any(|m| m.ficha.nombre == **n)) {
        return Err(format!("--modulos-arranque: no hay un módulo «{n}» en {}", o.modulos.display()));
    }
    let es_de_arranque = |m: &ModuloLeido| o.arranque.contains(&m.ficha.familia) || o.modulos_arranque.contains(&m.ficha.nombre);
    let todo = vec![true; piezas.len()];
    let mut al_arrancar = vec![false; piezas.len()];
    for m in modulos.iter().filter(|m| es_de_arranque(m)) {
        al_arrancar[m.pieza] = true;
    }
    for f in firmware.iter().filter(|f| f.de_arranque) {
        al_arrancar[f.pieza] = true;
    }

    fs::create_dir_all(&o.salida).map_err(|e| format!("crear {}: {e}", o.salida.display()))?;
    quitar_anteriores(&o.salida)?;
    let armar = |nombre: &str, van: &[bool], tope: u64| {
        escribir_paquete(&o.salida, nombre, huella, &modulos, &firmware, &faltan, &piezas, van, tope)
    };
    let total = armar(CONTROLADORES, &todo, o.tope)?;
    let chico = armar(ARRANQUE, &al_arrancar, o.tope)?;
    if chico.len() != 1 {
        return Err(format!("{ARRANQUE} ocupa {} partes y el cargador lo lee de un solo archivo", chico.len()));
    }

    println!("huella {}", texto_huella(&huella));
    println!("{} módulos, {} archivos de firmware ({} contenidos distintos)", modulos.len(), firmware.len(), piezas.len() - modulos.len());
    println!("{CONTROLADORES}: {} bytes en {} partes", total.iter().sum::<u64>(), total.len());
    println!("{ARRANQUE}: {} bytes, {} módulos", chico[0], modulos.iter().filter(|m| es_de_arranque(m)).count());
    Ok(())
}

/// Lee la ficha de cada módulo y lo comprime.
fn leer_modulos(carpeta: &Path, piezas: &mut Vec<Pieza>) -> Resultado<(Huella, Vec<ModuloLeido>)> {
    let mut rutas = Vec::new();
    for entrada in fs::read_dir(carpeta).map_err(|e| format!("abrir {}: {e}", carpeta.display()))? {
        let entrada = entrada.map_err(|e| format!("leer {}: {e}", carpeta.display()))?;
        if entrada.file_name().to_string_lossy().starts_with("ctl-") && entrada.path().is_file() {
            rutas.push(entrada.path());
        }
    }
    rutas.sort();
    let mut comun: Option<(Huella, String)> = None;
    let mut modulos: Vec<ModuloLeido> = Vec::new();
    for ruta in rutas {
        let bytes = fs::read(&ruta).map_err(|e| format!("leer {}: {e}", ruta.display()))?;
        let ficha = ficha_de(&bytes).map_err(|t| format!("{}: {t}", ruta.display()))?;
        let archivo = ruta.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if ficha.nombre != archivo {
            return Err(format!("{}: su ficha dice que se llama «{}»", ruta.display(), ficha.nombre));
        }
        if ficha.reglas.is_empty() {
            return Err(format!("«{}» no tiene ninguna regla: nadie lo elegiría", ficha.nombre));
        }
        match &comun {
            None => comun = Some((ficha.huella, ficha.nombre.clone())),
            Some((h, _)) if *h == ficha.huella => {}
            Some((h, otro)) => {
                return Err(format!(
                    "«{}» es de otra construcción (huella {}) que «{}» ({}); hay que volver a construirlos juntos",
                    ficha.nombre,
                    texto_huella(&ficha.huella),
                    otro,
                    texto_huella(h)
                ));
            }
        }
        piezas.push(comprimida(bytes, &ficha.nombre)?);
        modulos.push(ModuloLeido { ficha, pieza: piezas.len() - 1 });
    }
    match comun {
        Some((huella, _)) => Ok((huella, modulos)),
        None => Err(format!("en {} no hay ningún módulo ctl-*", carpeta.display())),
    }
}

fn ficha_de(bytes: &[u8]) -> Resultado<Leida> {
    let elf = Elf::leer(bytes).map_err(|e| format!("no es un ELF que Nuvarok cargue: {e:?}"))?;
    if !elf.es_independiente() {
        return Err(String::from("no es un objeto independiente de su posición"));
    }
    let seccion = elf
        .secciones()
        .find(|s| elf.nombre_seccion(s) == Some(SECCION))
        .ok_or_else(|| format!("no tiene la sección {SECCION}: ¿le falta controlador::modulo!?"))?;
    Leida::leer(elf.contenido_seccion(&seccion).ok_or_else(|| format!("la sección {SECCION} está cortada"))?)
}

/// Una pieza con los bytes comprimidos, o tal cual si comprimidos no son menos.
fn comprimida(bytes: Vec<u8>, nombre: &str) -> Resultado<Pieza> {
    let largo_original = bytes.len() as u64;
    let menos = zstd(&bytes).map_err(|e| format!("comprimir «{nombre}» con zstd: {e}"))?;
    let (bytes, formato) = if menos.len() < bytes.len() { (menos, Formato::Zstd) } else { (bytes, Formato::Crudo) };
    Ok(Pieza { largo: bytes.len() as u64, origen: Origen::Bytes(bytes), formato, largo_original })
}

fn zstd(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut hijo = Command::new("zstd").args(["-q", "-19", "-c"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut entrada = hijo.stdin.take().ok_or_else(|| io::Error::other("zstd no tiene entrada"))?;
    // Se le escribe desde otro hilo: si no, los dos se esperan con las tuberías llenas.
    let salida = std::thread::scope(|s| {
        let escribe = s.spawn(move || entrada.write_all(bytes));
        let salida = hijo.wait_with_output();
        escribe.join().map_err(|_| io::Error::other("el hilo que le escribe a zstd falló"))??;
        salida
    })?;
    if !salida.status.success() {
        return Err(io::Error::other(format!("terminó con {}", salida.status)));
    }
    Ok(salida.stdout)
}

/// El firmware que piden los módulos, en orden de nombre, y lo que piden y no está.
fn elegir_firmware(o: &Opciones, modulos: &[ModuloLeido], piezas: &mut Vec<Pieza>) -> Resultado<(Vec<FirmwareLeido>, Vec<String>)> {
    let disponibles: BTreeMap<String, Hallado> = archivos::recorrer(&o.firmware)?;
    // Nombre → si lo pide un módulo de los de arranque.
    let mut elegidos: BTreeMap<&str, bool> = BTreeMap::new();
    let mut faltan: BTreeSet<String> = BTreeSet::new();
    for m in modulos {
        let de_arranque = o.arranque.contains(&m.ficha.familia);
        for patron in &m.ficha.firmware {
            let mut alguno = false;
            for nombre in disponibles.keys().filter(|n| coincide(patron, n)) {
                alguno = true;
                *elegidos.entry(nombre).or_default() |= de_arranque;
            }
            if !alguno {
                eprintln!("aviso: «{}» pide el firmware «{patron}» y no está en {}", m.ficha.nombre, o.firmware.display());
                faltan.insert(patron.clone());
            }
        }
    }
    let mut por_ruta: HashMap<&Path, usize> = HashMap::new();
    let mut lista = Vec::new();
    for (nombre, de_arranque) in elegidos {
        let hallado = &disponibles[nombre];
        let pieza = match por_ruta.get(hallado.ruta.as_path()) {
            Some(p) => *p,
            None => {
                piezas.push(pieza_de_firmware(nombre, hallado)?);
                por_ruta.insert(&hallado.ruta, piezas.len() - 1);
                piezas.len() - 1
            }
        };
        lista.push(FirmwareLeido { nombre: String::from(nombre), pieza, de_arranque });
    }
    Ok((lista, faltan.into_iter().collect()))
}

fn pieza_de_firmware(nombre: &str, hallado: &Hallado) -> Resultado<Pieza> {
    let ruta = &hallado.ruta;
    if hallado.formato == Formato::Crudo {
        let bytes = fs::read(ruta).map_err(|e| format!("leer {}: {e}", ruta.display()))?;
        return comprimida(bytes, nombre);
    }
    let largo = fs::metadata(ruta).map_err(|e| format!("medir {}: {e}", ruta.display()))?.len();
    Ok(Pieza { origen: Origen::Archivo(ruta.clone()), formato: hallado.formato, largo, largo_original: 0 })
}

/// Quita los paquetes de una construcción anterior: podían tener más partes.
fn quitar_anteriores(salida: &Path) -> Resultado<()> {
    for paquete in [CONTROLADORES, ARRANQUE] {
        for parte in 0..MAX_PARTES {
            let ruta = salida.join(nombre_parte(paquete, parte));
            match fs::remove_file(&ruta) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("quitar {}: {e}", ruta.display())),
            }
        }
    }
    Ok(())
}

/// Dónde queda cada pieza que va, y cuánto mide cada parte.
fn repartir(piezas: &[Pieza], van: &[bool], largo_indice: u64, tope: u64) -> Resultado<(Vec<Option<(u32, u64)>>, Vec<u64>)> {
    let cabecera = Cabecera::BYTES as u64;
    let mut partes = vec![cabecera + largo_indice];
    if partes[0] > tope {
        return Err(format!("el índice de {largo_indice} bytes no cabe en una parte de {tope}"));
    }
    let mut lugares = Vec::with_capacity(piezas.len());
    for (pieza, va) in piezas.iter().zip(van) {
        if !va {
            lugares.push(None);
            continue;
        }
        if cabecera + pieza.largo > tope {
            return Err(format!("un contenido de {} bytes no cabe en una parte de {tope}", pieza.largo));
        }
        if partes[partes.len() - 1] + pieza.largo > tope {
            partes.push(cabecera);
        }
        let parte = partes.len() - 1;
        lugares.push(Some((parte as u32, partes[parte])));
        partes[parte] += pieza.largo;
    }
    if partes.len() as u64 > u64::from(MAX_PARTES) {
        return Err(format!("harían falta {} partes y caben {MAX_PARTES}", partes.len()));
    }
    Ok((lugares, partes))
}

/// Escribe un paquete con las piezas que `van` y devuelve lo que mide cada
/// parte. El índice conoce todos los módulos y todo el firmware, vayan o no.
#[allow(clippy::too_many_arguments)]
fn escribir_paquete(
    salida: &Path,
    nombre: &str,
    huella: Huella,
    modulos: &[ModuloLeido],
    firmware: &[FirmwareLeido],
    faltan: &[String],
    piezas: &[Pieza],
    van: &[bool],
    tope: u64,
) -> Resultado<Vec<u64>> {
    let indice_con = |lugares: &[Option<(u32, u64)>]| {
        let lugar = |k: usize| {
            lugares[k].map(|(parte, desplazamiento)| Lugar {
                parte,
                formato: piezas[k].formato,
                desplazamiento,
                largo: piezas[k].largo,
                largo_original: piezas[k].largo_original,
            })
        };
        Indice {
            modulos: modulos
                .iter()
                .map(|m| Modulo {
                    nombre: m.ficha.nombre.clone(),
                    familia: m.ficha.familia.clone(),
                    reglas: m.ficha.reglas.clone(),
                    lugar: lugar(m.pieza),
                })
                .collect(),
            firmware: firmware.iter().map(|f| Firmware { nombre: f.nombre.clone(), lugar: lugar(f.pieza) }).collect(),
            faltan: faltan.to_vec(),
        }
        .a_bytes()
    };
    // El índice mide lo mismo digan lo que digan los lugares: primero se mide.
    let largo_indice = indice_con(&vec![None; piezas.len()]).len() as u64;
    let (lugares, partes) = repartir(piezas, van, largo_indice, tope)?;
    let indice = indice_con(&lugares);
    if indice.len() as u64 != largo_indice {
        return Err(format!("el índice de {nombre} cambió de tamaño al llenarlo: {} y {largo_indice} bytes", indice.len()));
    }

    for (n, largo_parte) in partes.iter().enumerate() {
        let n = n as u32;
        let ruta = salida.join(nombre_parte(nombre, n));
        let mal = |e: io::Error| format!("escribir {}: {e}", ruta.display());
        let mut archivo = BufWriter::new(File::create(&ruta).map_err(mal)?);
        let suyo: &[u8] = if n == 0 { &indice } else { &[] };
        let cabecera = Cabecera {
            huella,
            parte: n,
            partes: partes.len() as u32,
            largo_indice: suyo.len() as u64,
            suma_indice: suma(suyo),
            largo_parte: *largo_parte,
        };
        archivo.write_all(&cabecera.a_bytes()).map_err(mal)?;
        archivo.write_all(suyo).map_err(mal)?;
        let mut escrito = Cabecera::BYTES as u64 + suyo.len() as u64;
        for (pieza, lugar) in piezas.iter().zip(&lugares) {
            let Some((parte, desplazamiento)) = lugar else { continue };
            if *parte != n {
                continue;
            }
            if *desplazamiento != escrito {
                return Err(format!("{}: una pieza va en el byte {desplazamiento} y toca el {escrito}", ruta.display()));
            }
            escrito += match &pieza.origen {
                Origen::Bytes(b) => archivo.write_all(b).map(|()| b.len() as u64).map_err(mal)?,
                Origen::Archivo(de) => {
                    let abierto = File::open(de).map_err(|e| format!("abrir {}: {e}", de.display()))?;
                    // Un byte de más delata a un archivo que creció desde que se midió.
                    io::copy(&mut abierto.take(pieza.largo + 1), &mut archivo).map_err(mal)?
                }
            };
        }
        if escrito != *largo_parte {
            return Err(format!("{}: quedó de {escrito} bytes y se esperaban {largo_parte}: el firmware cambió mientras se leía", ruta.display()));
        }
        archivo.into_inner().map_err(|e| mal(e.into_error()))?.sync_all().map_err(mal)?;
    }
    Ok(partes)
}
