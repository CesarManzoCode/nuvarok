//! Lo que hace que el disco arranque Nuvarok por sí solo: en su partición de
//! arranque (EFI) van el cargador, el núcleo, los programas y los paquetes de
//! controladores, y el firmware
//! queda sabiendo dónde está el cargador. Lo que otro sistema tenga ahí no se
//! toca. Lo usan la instalación y la actualización.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos::{Archivo, Cliente as Archivos};
use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use disco::InfoParticion;
use disco::gpt::{self, TablaGpt};
use entorno::ancla::{Ancla, Disco};
use fat::{Fat, Fecha};
use instalador::{MENU, uefi};
use nv::interfaz::{TipoRecurso, variable_efi};

/// GUID de tipo de una partición de sistema EFI.
const TIPO_EFI: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";

const ACTUAL: &str = "/NUVAROK";
/// La versión que se está escribiendo: solo toma el nombre de `ACTUAL` entera.
const NUEVA: &str = "/NUVAROK.NUE";
/// La versión de antes mientras cambian de nombre; el cargador la usa si falta
/// `ACTUAL`.
const ANTERIOR: &str = "/NUVAROK.ANT";
const PROGRAMAS: &str = "PROGRAMAS";
const NUCLEO: &str = "NUCLEO.ELF";
const OPCIONES: &str = "OPCIONES.TXT";
/// Con qué empiezan los nombres de las partes de `CONTROLADORES.PAQ`.
const CONTROLADORES: &str = "CONTROLADORES.";
/// Bytes de cada trozo al copiar un paquete de controladores.
const TROZO: usize = 1 << 20;
/// Lo que se deja de más para directorios y clústeres a medias.
const HOLGURA: u64 = 8 << 20;

const CARGADOR: &str = "/EFI/NUVAROK/BOOTX64.EFI";
const CARGADOR_NUEVO: &str = "/EFI/NUVAROK/BOOTX64.NUE";
/// Lo que el firmware arranca de un disco del que no sabe nada.
const CARGADOR_GENERAL: &str = "/EFI/BOOT/BOOTX64.EFI";
/// Donde un menú de arranque de los que siguen la «Boot Loader Specification»
/// busca los sistemas que hay.
const ENTRADAS_MENU: &str = "/loader/entries";
const ENTRADA_MENU: &str = "/loader/entries/nuvarok.conf";

const TAMANO_SECTOR: usize = 512;

/// Una versión de Nuvarok lista para ponerse en un disco.
pub struct Paquete {
    cargador: Vec<u8>,
    /// Con su ruta dentro de `\NUVAROK`.
    archivos: Vec<(String, Vec<u8>)>,
    /// Los paquetes de controladores y lo que mide cada uno. Pesan cientos de
    /// MiB: no se guardan en memoria, se copian por trozos desde `origen`.
    controladores: Vec<(String, u64)>,
    origen: Origen,
}

/// De dónde salió una versión.
enum Origen {
    Disco(Disco, InfoParticion),
    Imagen(String),
}

impl Paquete {
    /// Lo que ocupa una copia, con su holgura.
    fn una_copia(&self) -> u64 {
        let bytes: usize = self.archivos.iter().map(|a| a.1.len()).sum::<usize>() + self.cargador.len();
        let controladores: u64 = self.controladores.iter().map(|c| c.1).sum();
        bytes as u64 + controladores + HOLGURA
    }

    /// Lo que tiene que haber libre en una partición de arranque para usarla: la
    /// versión siguiente se escribe entera antes de quitar esta.
    pub fn hace_falta(&self) -> u64 {
        2 * self.una_copia()
    }
}

/// Cómo quedó una partición de arranque.
pub struct Puesto {
    /// Un menú de arranque de esa partición ofrece Nuvarok junto a lo demás.
    pub menu: bool,
    /// El disco arranca Nuvarok aunque el firmware no sepa nada de él.
    pub solo: bool,
}

fn reloj() -> Fecha {
    let f = nv::tiempo::FechaHora::ahora();
    Fecha {
        anio: f.anio.clamp(1980, 2107) as u16,
        mes: f.mes,
        dia: f.dia,
        hora: f.hora,
        minuto: f.minuto,
        segundo: f.segundo,
    }
}

fn en<T>(que: &str, r: Result<T, fat::ErrorFat>) -> Result<T, String> {
    r.map_err(|e| format!("{}: {}", que, e))
}

fn de_arranque(tabla: &TablaGpt) -> impl Iterator<Item = &InfoParticion> {
    tabla.particiones.iter().filter(|p| gpt::guid_a_texto(&p.tipo) == TIPO_EFI)
}

/// El GUID de tipo de una partición de arranque, como va en la tabla.
pub fn tipo_efi() -> Result<[u8; 16], String> {
    gpt::guid_de_texto(TIPO_EFI).ok_or_else(|| String::from("el tipo de la partición de arranque está mal escrito"))
}

// --- De dónde sale la versión -------------------------------------------------------

fn leer_paquete<A: AparatoBloques>(f: &mut Fat<A>, origen: Origen) -> Result<Paquete, String> {
    let propio = en(CARGADOR, f.existe(CARGADOR))?;
    let ruta = if propio { CARGADOR } else { CARGADOR_GENERAL };
    let cargador = en(ruta, f.leer_todo(ruta))?;
    let mut archivos = Vec::new();
    let ruta = format!("{}/{}", ACTUAL, NUCLEO);
    archivos.push((String::from(NUCLEO), en(&ruta, f.leer_todo(&ruta))?));
    let carpeta = format!("{}/{}", ACTUAL, PROGRAMAS);
    for e in en(&carpeta, f.listar(&carpeta))? {
        if !e.es_directorio() {
            let ruta = format!("{}/{}", carpeta, e.nombre);
            let datos = en(&ruta, f.leer_todo(&ruta))?;
            archivos.push((format!("{}/{}", PROGRAMAS, e.nombre), datos));
        }
    }
    // Una versión de antes de que los hubiera no los trae.
    let controladores = en(ACTUAL, f.listar(ACTUAL))?
        .into_iter()
        .filter(|e| !e.es_directorio() && es_de_controladores(&e.nombre))
        .map(|e| (e.nombre, u64::from(e.tamano)))
        .collect();
    Ok(Paquete { cargador, archivos, controladores, origen })
}

fn es_de_controladores(nombre: &str) -> bool {
    nombre.eq_ignore_ascii_case("LETRAS.PAQ") || nombre.get(..CONTROLADORES.len()).is_some_and(|n| n.eq_ignore_ascii_case(CONTROLADORES))
}

/// Si el volumen tiene una versión de Nuvarok.
fn tiene_nuvarok<A: AparatoBloques>(f: &mut Fat<A>) -> bool {
    [ACTUAL, ANTERIOR].iter().any(|c| f.existe(&format!("{}/{}", c, NUCLEO)).unwrap_or(false))
}

/// La versión que está corriendo, del disco desde el que arrancó.
pub fn del_disco_de_arranque(ancla: &Ancla, discos: &[Disco]) -> Result<Paquete, String> {
    let disco = discos.iter().find(|d| d.arranque).ok_or("no se sabe desde qué disco arrancó Nuvarok")?;
    let mut b = ancla.bloques(disco, 0, disco.bloques);
    let tabla = TablaGpt::leer(&mut b).map_err(|e| crate::completo(e, b.ultimo_fallo()))?;
    for p in de_arranque(&tabla) {
        let Ok(mut f) = Fat::montar(ancla.bloques(disco, p.primer_lba, p.sectores())) else { continue };
        if f.existe(&format!("{}/{}", ACTUAL, NUCLEO)).unwrap_or(false) {
            return leer_paquete(&mut f, Origen::Disco(disco.clone(), *p)).map_err(|e| crate::completo(e, f.aparato().ultimo_fallo()));
        }
    }
    Err(format!("el disco «{}», desde el que corre Nuvarok, no tiene una partición de arranque con él", disco.nombre))
}

/// Un tramo de una imagen de disco guardada en un archivo.
struct Imagen<'a> {
    archivo: &'a Archivo<'a>,
    primero: u64,
    cantidad: u64,
}

impl AparatoBloques for Imagen<'_> {
    fn tamano_bloque(&self) -> usize {
        TAMANO_SECTOR
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(TAMANO_SECTOR, self.cantidad, bloque, destino.len())?;
        match self.archivo.leer_en((self.primero + bloque) * TAMANO_SECTOR as u64, destino) {
            Ok(n) if n == destino.len() => Ok(()),
            _ => Err(ErrorBloques::Aparato(nv::Error::Hardware as u64)),
        }
    }

    fn escribir(&mut self, _bloque: u64, _origen: &[u8]) -> Result<(), ErrorBloques> {
        Err(ErrorBloques::SoloLectura)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        true
    }
}

/// La versión que trae una imagen de Nuvarok (`nuvarok.img`).
pub fn de_imagen(fs: &Archivos, ruta: &str) -> Result<Paquete, String> {
    en_la_imagen(fs, ruta, |f| leer_paquete(f, Origen::Imagen(String::from(ruta))))
}

/// Abre la partición de una imagen que tiene a Nuvarok y hace algo con ella.
fn en_la_imagen<T>(fs: &Archivos, ruta: &str, hacer: impl FnOnce(&mut Fat<Imagen<'_>>) -> Result<T, String>) -> Result<T, String> {
    let archivo = fs.abrir_lectura(ruta).map_err(|e| format!("{}: {}", ruta, e))?;
    let bytes = archivo.atributos().map_err(|e| format!("{}: {}", ruta, e))?.tamano;
    let cantidad = bytes / TAMANO_SECTOR as u64;
    let tabla = TablaGpt::leer(&mut Imagen { archivo: &archivo, primero: 0, cantidad }).map_err(|e| format!("{}: {}", ruta, e))?;
    for p in de_arranque(&tabla) {
        let Ok(mut f) = Fat::montar(Imagen { archivo: &archivo, primero: p.primer_lba, cantidad: p.sectores() }) else { continue };
        if tiene_nuvarok(&mut f) {
            return hacer(&mut f).map_err(|e| format!("{}: {}", ruta, e));
        }
    }
    Err(format!("{} no es una imagen de Nuvarok", ruta))
}

// --- A dónde va ---------------------------------------------------------------------

/// Lo que ocupa una carpeta; 0 si no está.
fn ocupa<A: AparatoBloques>(f: &mut Fat<A>, ruta: &str) -> u64 {
    let Ok(lista) = f.listar(ruta) else { return 0 };
    let mut total = 0u64;
    for e in lista {
        total += if e.es_directorio() { ocupa(f, &format!("{}/{}", ruta, e.nombre)) } else { u64::from(e.tamano) };
    }
    total
}

/// La partición de arranque del disco donde va Nuvarok: la que ya lo tiene, si
/// cabe además la versión nueva, o la primera con sitio.
pub fn destino(ancla: &Ancla, disco: &Disco, tabla: &TablaGpt, paquete: &Paquete) -> Option<InfoParticion> {
    let mut con_sitio = None;
    for p in de_arranque(tabla) {
        let Ok(mut f) = Fat::montar(ancla.bloques(disco, p.primer_lba, p.sectores())) else { continue };
        let Ok(libres) = f.bytes_libres() else { continue };
        if tiene_nuvarok(&mut f) {
            // `escribir` quita primero lo que dejó una actualización cortada.
            let mut sobra = ocupa(&mut f, NUEVA);
            if f.existe(ACTUAL).unwrap_or(false) {
                sobra += ocupa(&mut f, ANTERIOR);
            }
            if libres + sobra >= paquete.una_copia() {
                return Some(*p);
            }
        } else if con_sitio.is_none() && libres >= paquete.hace_falta() {
            con_sitio = Some(*p);
        }
    }
    con_sitio
}

/// Pone la versión en esa partición. La que hubiera sigue entera hasta que la
/// nueva está completa y comprobada en el disco.
pub fn poner(ancla: &Ancla, fs: &Archivos, disco: &Disco, p: &InfoParticion, paquete: &Paquete) -> Result<Puesto, String> {
    let b = ancla.bloques(disco, p.primer_lba, p.sectores());
    let mut f = Fat::montar(b).map_err(|e| format!("abrir la partición de arranque: {}", e))?;
    f.poner_reloj(reloj);
    let hecho = en("abrir para escribir", f.abrir_escritura()).and_then(|_| escribir(ancla, fs, &mut f, paquete));
    let cerrado = en("cerrar la partición de arranque", f.cerrar());
    hecho.and_then(|h| cerrado.map(|()| h)).map_err(|e| crate::completo(e, f.aparato().ultimo_fallo()))
}

fn escribir<A: AparatoBloques>(ancla: &Ancla, fs: &Archivos, f: &mut Fat<A>, paquete: &Paquete) -> Result<Puesto, String> {
    quitar(f, NUEVA)?;
    let habia = en(ACTUAL, f.existe(ACTUAL))?;
    // Sin `ACTUAL`, la anterior es la única que arranca: se queda hasta el final.
    if habia {
        quitar(f, ANTERIOR)?;
    }
    let mut opciones = Vec::from(*b"\n");
    for carpeta in [ACTUAL, ANTERIOR] {
        let ruta = format!("{}/{}", carpeta, OPCIONES);
        if en(&ruta, f.existe(&ruta))? {
            opciones = en(&ruta, f.leer_todo(&ruta))?;
            break;
        }
    }
    carpeta(f, NUEVA)?;
    carpeta(f, &format!("{}/{}", NUEVA, PROGRAMAS))?;
    archivo(f, &format!("{}/{}", NUEVA, OPCIONES), &opciones)?;
    for (ruta, datos) in &paquete.archivos {
        archivo(f, &format!("{}/{}", NUEVA, ruta), datos)?;
    }
    poner_controladores(ancla, fs, f, paquete)?;

    // El cargador general solo es de Nuvarok si es el mismo que el suyo.
    let general = if en(CARGADOR_GENERAL, f.existe(CARGADOR_GENERAL))? {
        let suyo = en(CARGADOR_GENERAL, f.leer_todo(CARGADOR_GENERAL))?;
        let propio = en(CARGADOR, f.existe(CARGADOR))? && en(CARGADOR, f.leer_todo(CARGADOR))? == suyo;
        propio || suyo == paquete.cargador
    } else {
        true
    };
    carpeta(f, "/EFI")?;
    carpeta(f, "/EFI/NUVAROK")?;
    archivo(f, CARGADOR_NUEVO, &paquete.cargador)?;
    if general {
        carpeta(f, "/EFI/BOOT")?;
        archivo(f, CARGADOR_GENERAL, &paquete.cargador)?;
    }
    en("vaciar", f.sincronizar())?;

    if en(CARGADOR, f.existe(CARGADOR))? {
        en(CARGADOR, f.reemplazar(CARGADOR_NUEVO, CARGADOR))?;
    } else {
        en(CARGADOR, f.renombrar(CARGADOR_NUEVO, CARGADOR))?;
    }
    if habia {
        en(ANTERIOR, f.renombrar(ACTUAL, ANTERIOR))?;
        en("vaciar", f.sincronizar())?;
    }
    en(ACTUAL, f.renombrar(NUEVA, ACTUAL))?;
    en("vaciar", f.sincronizar())?;
    quitar(f, ANTERIOR)?;

    let menu = en(ENTRADAS_MENU, f.existe(ENTRADAS_MENU))?;
    if menu {
        archivo(f, ENTRADA_MENU, MENU.as_bytes())?;
    }
    en("vaciar", f.sincronizar())?;
    Ok(Puesto { menu, solo: general })
}

/// Copia los paquetes de controladores desde donde salió la versión.
fn poner_controladores<A: AparatoBloques>(ancla: &Ancla, fs: &Archivos, f: &mut Fat<A>, paquete: &Paquete) -> Result<(), String> {
    if paquete.controladores.is_empty() {
        return Ok(());
    }
    match &paquete.origen {
        Origen::Disco(disco, p) => {
            let b = ancla.bloques(disco, p.primer_lba, p.sectores());
            let mut de = Fat::montar(b).map_err(|e| format!("volver a abrir la partición de «{}»: {}", disco.nombre, e))?;
            copiar(&mut de, f, &paquete.controladores).map_err(|e| crate::completo(e, de.aparato().ultimo_fallo()))
        }
        Origen::Imagen(ruta) => en_la_imagen(fs, ruta, |de| copiar(de, f, &paquete.controladores)),
    }
}

/// Copia archivos por trozos y después los relee para compararlos.
fn copiar<A: AparatoBloques, B: AparatoBloques>(de: &mut Fat<A>, a: &mut Fat<B>, lista: &[(String, u64)]) -> Result<(), String> {
    for (nombre, largo) in lista {
        let (origen, destino) = (format!("{}/{}", ACTUAL, nombre), format!("{}/{}", NUEVA, nombre));
        en(&destino, a.escribir_todo(&destino, &[]))?;
        por_trozos(de, &origen, *largo, |desde, datos| en(&destino, a.escribir(&destino, desde, datos)))?;
        en("vaciar", a.sincronizar())?;
        let mut releido = Vec::new();
        por_trozos(de, &origen, *largo, |desde, datos| {
            releido.resize(datos.len(), 0);
            leer_justo(a, &destino, desde, &mut releido)?;
            if releido == datos { Ok(()) } else { Err(format!("{}: lo releído desde el byte {} no es lo escrito", destino, desde)) }
        })?;
    }
    Ok(())
}

fn por_trozos<A: AparatoBloques>(
    f: &mut Fat<A>,
    ruta: &str,
    largo: u64,
    mut hacer: impl FnMut(u64, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut trozo = alloc::vec![0u8; TROZO];
    let mut desde = 0;
    while desde < largo {
        let n = (largo - desde).min(TROZO as u64) as usize;
        leer_justo(f, ruta, desde, &mut trozo[..n])?;
        hacer(desde, &trozo[..n])?;
        desde += n as u64;
    }
    Ok(())
}

/// Llena `destino` o dice en qué byte se acabó el archivo.
fn leer_justo<A: AparatoBloques>(f: &mut Fat<A>, ruta: &str, desde: u64, destino: &mut [u8]) -> Result<(), String> {
    match en(ruta, f.leer(ruta, desde, destino))? {
        n if n == destino.len() => Ok(()),
        n => Err(format!("{}: se acabó en el byte {} y tenía que llegar al {}", ruta, desde + n as u64, desde + destino.len() as u64)),
    }
}

fn carpeta<A: AparatoBloques>(f: &mut Fat<A>, ruta: &str) -> Result<(), String> {
    match f.crear_directorio(ruta) {
        Err(fat::ErrorFat::YaExiste) => Ok(()),
        r => en(ruta, r),
    }
}

/// Escribe el archivo y lo relee para compararlo.
fn archivo<A: AparatoBloques>(f: &mut Fat<A>, ruta: &str, datos: &[u8]) -> Result<(), String> {
    en(ruta, f.escribir_todo(ruta, datos))?;
    if en(ruta, f.leer_todo(ruta))? == datos { Ok(()) } else { Err(format!("{}: lo releído no es lo escrito", ruta)) }
}

/// Quita una carpeta con todo lo que tenga; que no esté no es un fallo.
fn quitar<A: AparatoBloques>(f: &mut Fat<A>, ruta: &str) -> Result<(), String> {
    if !en(ruta, f.existe(ruta))? {
        return Ok(());
    }
    for e in en(ruta, f.listar(ruta))? {
        let dentro = format!("{}/{}", ruta, e.nombre);
        if e.es_directorio() {
            quitar(f, &dentro)?;
        } else {
            en(&dentro, f.borrar(&dentro))?;
        }
    }
    en(ruta, f.borrar(ruta))
}

// --- El firmware --------------------------------------------------------------------

/// Anota Nuvarok en las opciones de arranque del firmware. Con `delante` queda
/// el primero.
pub fn registrar(ancla: &Ancla, p: &InfoParticion, delante: bool) -> Result<(), String> {
    let r = ancla.recurso(TipoRecurso::VariablesEfi).map_err(|f| f.to_string())?;
    let global = &variable_efi::GUID_GLOBAL;
    let error = |que: &str, e: nv::Error| format!("{}: {} ({:?})", que, e.nombre(), e);
    let ruta = CARGADOR.replace('/', "\\");

    let todas = r.variables_efi().map_err(|e| error("leer las variables del firmware", e))?;
    let mut usados: Vec<u16> = todas.iter().filter(|v| v.guid == *global).filter_map(|v| uefi::numero(&v.texto())).collect();
    usados.sort_unstable();
    let suyo = usados.iter().copied().find(|n| {
        r.variable_efi_leer(&format!("Boot{:04X}", n), global).is_ok_and(|(datos, _)| uefi::apunta_a(&datos, &p.unica, &ruta))
    });
    let numero = match suyo {
        Some(n) => n,
        None => (0..=u16::MAX).find(|n| usados.binary_search(n).is_err()).ok_or("el firmware no admite más opciones de arranque")?,
    };
    let lugar = uefi::Lugar { numero: p.indice + 1, primero: p.primer_lba, cantidad: p.sectores(), unica: p.unica, ruta: &ruta };
    let nombre = format!("Boot{:04X}", numero);
    if suyo.is_none() {
        r.variable_efi_escribir(&nombre, global, variable_efi::COMUN, &uefi::opcion("Nuvarok", &lugar)).map_err(|e| error(&nombre, e))?;
    }
    let actual = match r.variable_efi_leer("BootOrder", global) {
        Ok((datos, _)) => datos,
        Err(nv::Error::NoEncontrado) => Vec::new(),
        Err(e) => return Err(error("leer BootOrder", e)),
    };
    let orden = uefi::orden(&actual, numero, delante);
    if orden != actual {
        r.variable_efi_escribir("BootOrder", global, variable_efi::COMUN, &orden).map_err(|e| error("BootOrder", e))?;
    }
    Ok(())
}
