//! Guarda el informe completo de la corrida en la memoria USB de la que
//! arrancó Nuvarok, para leerlo después desde otra máquina (D-035: cuando algo
//! falla, el sistema lo muestra completo; la pantalla solo guarda lo último).
//!
//! # Dónde y cómo
//! - Escribe `\NUVAROK\INFORME.TXT` en la partición de sistema EFI de la USB,
//!   reemplazando el de la corrida anterior, con `fat` sobre
//!   `usb::BloquesUsb` (los bloques de esa partición por el servicio `usb`).
//! - Para saber cuál es la USB desde la que corre, lee la tabla GPT de cada
//!   aparato de almacenamiento masivo que el servicio USB dejó listo y busca la
//!   partición cuyo GUID único dijo el cargador.
//! - Si el firmware no se lo dijo al cargador, monta en solo lectura cada partición de sistema EFI;
//!   la USB de arranque es aquella cuyo `\NUVAROK\PROGRAMAS` y `\NUVAROK\PRUEBAS` tienen todos los
//!   archivos del paquete de arranque que `inicio` recibió, con el mismo
//!   tamaño (en páginas enteras, que es como los entrega el núcleo) y, los
//!   ejecutables (`.elf`, `.so`), byte por byte iguales. Si ninguna coincide,
//!   o coinciden dos, no escribe nada y dice qué no coincidió. El contenido se
//!   compara una vez por corrida; después, a esa misma partición se le miran
//!   los nombres y los tamaños.
//! - Después de escribir, vuelve a leer el archivo y lo compara. Escribe con
//!   otro nombre (`INFORME.NUE`) y solo entonces quita el anterior y toma su
//!   lugar: si la máquina se apaga a medias queda entero uno de los dos.
//! - Todo fallo se devuelve con su causa completa para el resumen.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::discos::Origen;
use biblioteca as nv;
use comun::bloques::AparatoBloques;
use disco::{estado_gpt, gpt};
use fat::{Fat, Fecha};
use nv::Inicio;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, FechaHora, Instante};
use usb::{BloquesUsb, InfoAlmacen};

use crate::informe::Informe;
use crate::pruebas::disco::Servicio;
use crate::pruebas::usb::Prueba;

/// Dónde queda el informe, tal como se ve desde Linux.
pub const RUTA_VISIBLE: &str = "\\NUVAROK\\INFORME.TXT";
const RUTA: &str = "/NUVAROK/INFORME.TXT";
/// Donde se escribe antes de reemplazar al anterior.
const RUTA_NUEVO: &str = "/NUVAROK/INFORME.NUE";
const RUTA_AVANCE: &str = "/NUVAROK/AVANCE.TXT";
/// Las carpetas del paquete de arranque.
const CARPETAS: [&str; 2] = ["/NUVAROK/PROGRAMAS", "/NUVAROK/PRUEBAS"];
/// GUID de tipo de la partición de sistema EFI.
const TIPO_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";

/// La partición cuyo contenido ya se comparó entero: el aparato, sus bloques y
/// el GUID único de la partición. Leer el paquete completo de la USB tarda
/// decenas de segundos y no cambia durante la corrida (E-269).
static COMPARADA: Mutex<Option<(u32, u64, [u8; 16])>> = Mutex::new(None);

/// El tamaño de página con que el núcleo redondea las memorias que entrega.
const PAGINA: u64 = 4096;

fn reloj() -> Fecha {
    let f = FechaHora::ahora();
    Fecha {
        anio: f.anio.clamp(1980, 2107) as u16,
        mes: f.mes,
        dia: f.dia,
        hora: f.hora,
        minuto: f.minuto,
        segundo: f.segundo,
    }
}

fn nombre_de(a: &InfoAlmacen) -> String {
    format!("«{} {}» (id {:#x}, USB {:04x}:{:04x})", a.vendedor(), a.modelo(), a.id, a.fabricante, a.producto)
}

pub fn detalle(e: &BloquesUsb<'_>) -> String {
    match e.ultimo_error() {
        Some(u) => format!(" [{}]", u),
        None => String::new(),
    }
}

/// La USB de arranque: el aparato, el primer bloque de su partición EFI y sus
/// bloques. `None` si ninguna lo es, con el porqué de cada una.
type Hallada = Result<Option<(InfoAlmacen, u64, u64)>, String>;

fn mirar(cliente: &usb::Cliente, inicio: &Inicio, motivos: &mut Vec<String>) -> Hallada {
    motivos.clear();
    let almacenes = cliente
        .almacenes()
        .map_err(|e| format!("no se pudo pedir al servicio USB la lista de aparatos de almacenamiento: {}", e))?;
    if almacenes.is_empty() {
        motivos.push(String::from(
            "el servicio USB no tiene ningún aparato de almacenamiento masivo (la memoria USB de arranque no quedó atendida por la clase `masa`)",
        ));
    }
    let mut encontrados: Vec<(InfoAlmacen, u64, u64)> = Vec::new();
    for a in &almacenes {
        if !a.listo() {
            motivos.push(format!("{}: no quedó listo: {}", nombre_de(a), a.error()));
            continue;
        }
        match examinar(cliente, a, inicio) {
            Ok((desde, cantidad)) => encontrados.push((*a, desde, cantidad)),
            Err(texto) => motivos.push(format!("{}: {}", nombre_de(a), texto)),
        }
    }
    match encontrados.len() {
        0 => Ok(None),
        1 => Ok(Some(encontrados[0])),
        n => {
            let nombres: Vec<String> = encontrados.iter().map(|(a, _, _)| nombre_de(a)).collect();
            Err(format!(
                "{} USB son iguales a la de arranque ({}); no se sabe en cuál se corre y no se escribió nada",
                n,
                nombres.join(", ")
            ))
        }
    }
}

fn buscar(cliente: &usb::Cliente, inicio: &Inicio) -> Result<(InfoAlmacen, u64, u64), String> {
    let mut motivos = Vec::new();
    mirar(cliente, inicio, &mut motivos)?.ok_or_else(|| no_esta(&motivos))
}

fn no_esta(motivos: &[String]) -> String {
    format!("no se encontró la USB de la que arrancó Nuvarok; no se escribió nada. {}", motivos.join(" | "))
}

/// Cuánto se espera a que aparezca el disco de arranque: recién encendido, el
/// servicio USB todavía está recorriendo los puertos.
const ESPERA_ARRANQUE: Duracion = Duracion::desde_s(20);

/// El disco desde el que se arrancó, USB o interno (lo necesita `sistema`).
pub fn disco_de_arranque(inicio: &Inicio, usb: Option<&Prueba>, disco: Option<&Servicio>) -> Result<Origen, String> {
    let limite = Instante::ahora().mas(ESPERA_ARRANQUE);
    let mut motivos = Vec::new();
    loop {
        let fin = limite.vencido();
        if let Some(indice) = interno_de_arranque(inicio, disco) {
            return Ok(Origen::Interno(indice));
        }
        let cliente = usb.ok_or_else(|| String::from("no es ningún disco interno y el servicio USB no corre"))?.cliente();
        if let Some((a, _, _)) = mirar(cliente, inicio, &mut motivos)? {
            return Ok(Origen::Usb(a.id));
        }
        if fin {
            return Err(format!("no se encontró el disco del que arrancó Nuvarok: {}", motivos.join(" | ")));
        }
        nv::hilo::dormir(Duracion::desde_ms(100));
    }
}

/// El disco interno que tiene la partición de la que arrancó el cargador.
fn interno_de_arranque(inicio: &Inicio, disco: Option<&Servicio>) -> Option<u32> {
    let (guid, disco) = (inicio.particion_de_arranque()?, disco?);
    let discos = disco.lectura.listar().ok()?;
    discos
        .iter()
        .find(|d| disco.lectura.particiones(d.indice).is_ok_and(|(_, ps)| ps.iter().any(|p| p.unica == guid)))
        .map(|d| d.indice)
}

/// Escribe un archivo en la partición EFI ya reconocida, lo lleva al medio y
/// lo relee para compararlo.
/// Con `final_` el archivo, ya comprobado, reemplaza al que tenga ese nombre.
fn escribir(cliente: &usb::Cliente, donde: &(InfoAlmacen, u64, u64), ruta: &str, final_: Option<&str>, bytes: &[u8]) -> Result<(), String> {
    let (a, desde, cantidad) = donde;
    let aparato = BloquesUsb::nuevo(cliente, a.id, a.tamano_bloque, *desde, *cantidad, false);
    let mut volumen = Fat::montar(aparato).map_err(|e| format!("montar la partición EFI de {} para escribir: {}", nombre_de(a), e))?;
    volumen.poner_reloj(reloj);
    let r = volumen.escribir_todo(ruta, bytes);
    if let Err(e) = r {
        return Err(format!("escribir {} en {}: {}{}", ruta, nombre_de(a), e, detalle(volumen.aparato())));
    }
    if let Err(e) = volumen.sincronizar() {
        return Err(format!("llevar {} al medio de {}: {}{}", ruta, nombre_de(a), e, detalle(volumen.aparato())));
    }
    match volumen.leer_todo(ruta) {
        Ok(leido) if leido == bytes => {}
        Ok(leido) => {
            return Err(format!(
                "se escribió {} en {} pero al leerlo de vuelta tiene {} bytes y se escribieron {}: no coincide",
                ruta,
                nombre_de(a),
                leido.len(),
                bytes.len()
            ));
        }
        Err(e) => return Err(format!("releer {} de {}: {}{}", ruta, nombre_de(a), e, detalle(volumen.aparato()))),
    }
    if let Some(destino) = final_ {
        let cambio = match volumen.existe(destino) {
            Ok(true) => volumen.borrar(destino),
            Ok(false) => Ok(()),
            Err(e) => Err(e),
        }
        .and_then(|()| volumen.renombrar(ruta, destino))
        .and_then(|()| volumen.sincronizar());
        if let Err(e) = cambio {
            return Err(format!("{} quedó completo en {}, pero no se pudo pasar a {}: {}{}", ruta, nombre_de(a), destino, e, detalle(volumen.aparato())));
        }
    }
    volumen.desmontar().map(drop).map_err(|e| format!("desmontar la partición EFI de {}: {}", nombre_de(a), e))
}

fn encabezado(que: &str) -> String {
    let f = FechaHora::ahora();
    format!(
        "Nuvarok · {} · {:04}-{:02}-{:02} {:02}:{:02}:{:02} (hora del equipo)\n",
        que, f.anio, f.mes, f.dia, f.hora, f.minuto, f.segundo
    )
}

/// Guarda el informe. `Ok` dice dónde y cuánto; `Err`, el motivo completo.
pub fn guardar(informe: &Informe, inicio: &Inicio, usb: Option<&Prueba>) -> Result<String, String> {
    let usb = usb.ok_or_else(|| {
        String::from("el servicio USB no quedó corriendo, así que no hay por dónde escribir en la memoria USB de arranque")
    })?;
    let cliente = usb.cliente();
    let donde = buscar(cliente, inicio)?;

    // El informe, con el registro del servicio USB (donde queda lo de las
    // órdenes de almacenamiento) antes del resumen.
    let mut adicional = String::from("\n== registro del servicio USB ==\n");
    match cliente.registro(0) {
        Ok((lineas, _)) => {
            for l in lineas {
                adicional.push_str(&l);
                adicional.push('\n');
            }
        }
        Err(e) => adicional.push_str(&format!("no se pudo leer el registro del servicio USB: {} ({:?})\n", e.nombre(), e)),
    }
    let mut contenido = encabezado("informe de la corrida de inicio");
    contenido.push_str(&informe.contenido_guardable(&adicional));
    escribir(cliente, &donde, RUTA_NUEVO, Some(RUTA), contenido.as_bytes())?;
    Ok(format!("{} en la USB {}: {} bytes, escritos y releídos", RUTA_VISIBLE, nombre_de(&donde.0), contenido.len()))
}

/// Guarda, antes de cada prueba, lo hecho desde que se creó y cuál empieza:
/// si la máquina o la pantalla se detienen, la USB dice en qué prueba. Va en
/// un archivo aparte y corto para no reescribir el informe entero cada vez.
pub struct Avance {
    /// Conexión propia con el servicio USB.
    cliente: usb::Cliente,
    donde: (InfoAlmacen, u64, u64),
}

impl Avance {
    pub fn nuevo(inicio: &Inicio, usb: Option<&Prueba>) -> Result<Avance, String> {
        let usb = usb.ok_or_else(|| String::from("el servicio USB no quedó corriendo"))?;
        let cliente = usb.cliente().conectar().map_err(|e| format!("conectar con el servicio USB: {} ({:?})", e.nombre(), e))?;
        let donde = buscar(&cliente, inicio)?;
        Ok(Avance { cliente, donde })
    }

    pub fn guardar(&self, hecho: &str, estado: &str) -> Result<(), String> {
        let mut contenido = encabezado("avance de las últimas secciones");
        contenido.push_str(hecho);
        contenido.push_str(&format!("\n>> {}\n", estado));
        escribir(&self.cliente, &self.donde, RUTA_AVANCE, None, contenido.as_bytes())
    }
}

/// Mira un aparato (solo lee): el primer bloque y los bloques de su partición
/// EFI si es la USB de arranque; si no lo es, por qué.
pub fn examinar(cliente: &usb::Cliente, a: &InfoAlmacen, inicio: &Inicio) -> Result<(u64, u64), String> {
    let tam = a.tamano_bloque;
    let mut entero = BloquesUsb::nuevo(cliente, a.id, tam, 0, a.bloques, true);
    let tabla = gpt::leer_tabla(tam, a.bloques, &mut |lba, n| {
        let mut v = vec![0u8; n as usize * tam as usize];
        let r = entero.leer(lba, &mut v);
        match r {
            Ok(()) => Ok(v),
            Err(e) => Err(format!("leer {} sectores desde el {}: {:?}{}", n, lba, e, detalle(&entero))),
        }
    })?;
    if tabla.info.estado != estado_gpt::VALIDA && tabla.info.estado != estado_gpt::SOLO_RESPALDO {
        return Err(format!("no tiene una tabla GPT válida (estado {}, {} bloques de {} bytes)", tabla.info.estado, a.bloques, tam));
    }
    if let Some(guid) = inicio.particion_de_arranque() {
        let p = tabla.particiones.iter().find(|p| p.unica == guid);
        return p.map(|p| (p.primer_lba, p.sectores())).ok_or_else(|| String::from("ninguna de sus particiones es la de arranque"));
    }
    let mut coincidencias: Vec<(u64, u64)> = Vec::new();
    let mut motivos: Vec<String> = Vec::new();
    for p in tabla.particiones.iter().filter(|p| gpt::guid_a_texto(&p.tipo) == TIPO_ESP) {
        let b = BloquesUsb::nuevo(cliente, a.id, tam, p.primer_lba, p.sectores(), true);
        let mut f = match Fat::montar(b) {
            Ok(f) => f,
            Err(e) => {
                motivos.push(format!("la partición EFI {} no se pudo montar: {}", p.indice, e));
                continue;
            }
        };
        let cual = (a.id, a.bloques, p.unica);
        let comparada = *COMPARADA.tomar() == Some(cual);
        match verificar(&mut f, inicio, !comparada) {
            Ok(()) => {
                *COMPARADA.tomar() = Some(cual);
                coincidencias.push((p.primer_lba, p.sectores()));
            }
            Err(e) => motivos.push(format!("la partición EFI {} no tiene el paquete de arranque que se cargó: {}{}", p.indice, e, detalle(f.aparato()))),
        }
    }
    match coincidencias.len() {
        1 => Ok(coincidencias[0]),
        0 if motivos.is_empty() => Err(format!("ninguna de sus {} particiones es de sistema EFI", tabla.particiones.len())),
        0 => Err(motivos.join("; ")),
        n => Err(format!("{} particiones EFI del mismo aparato tienen el paquete de arranque; no se sabe cuál es", n)),
    }
}

/// `Ok` si el volumen tiene en `CARPETAS` todos los archivos del
/// paquete de arranque con el mismo tamaño y, los ejecutables, iguales; si no,
/// qué no coincide.
///
/// El núcleo entrega cada archivo en una memoria de páginas enteras, con ceros
/// después del último byte: el tamaño del archivo se compara redondeado hacia
/// arriba a páginas, y lo que sobra tiene que ser cero.
///
/// Sin `contenido` solo se miran los nombres y los tamaños.
fn verificar(f: &mut Fat<BloquesUsb<'_>>, inicio: &Inicio, contenido: bool) -> Result<(), String> {
    let mut lista = Vec::new();
    for carpeta in CARPETAS {
        let suyos = f.listar(carpeta).map_err(|e| format!("leer {}: {}", carpeta, e))?;
        lista.extend(suyos.into_iter().map(|e| (carpeta, e)));
    }
    let mut vistos = 0usize;
    for (nombre, memoria) in inicio.programas() {
        let (carpeta, e) = lista
            .iter()
            .find(|(_, e)| !e.es_directorio() && (e.nombre.eq_ignore_ascii_case(nombre) || e.nombre_corto.eq_ignore_ascii_case(nombre)))
            .ok_or_else(|| format!("falta {}", nombre))?;
        let tamano = memoria.tamano().map_err(|e| format!("tamaño en memoria de {}: {} ({:?})", nombre, e.nombre(), e))?;
        if u64::from(e.tamano).next_multiple_of(PAGINA) != tamano {
            return Err(format!("{} mide {} bytes en la USB y su memoria es de {}", nombre, e.tamano, tamano));
        }
        let minuscula = nombre.to_ascii_lowercase();
        if contenido && (minuscula.ends_with(".elf") || minuscula.ends_with(".so")) {
            let mut en_memoria = vec![0u8; tamano as usize];
            memoria.leer(0, &mut en_memoria).map_err(|e| format!("leer {} de la memoria: {} ({:?})", nombre, e.nombre(), e))?;
            let ruta = format!("{}/{}", carpeta, e.nombre);
            let mut en_usb = f.leer_todo(&ruta).map_err(|e| format!("leer {}: {}", ruta, e))?;
            en_usb.resize(tamano as usize, 0);
            if let Some(k) = en_usb.iter().zip(&en_memoria).position(|(a, b)| a != b) {
                return Err(format!("{} es distinto desde el byte {}", nombre, k));
            }
        }
        vistos += 1;
    }
    if vistos == 0 { Err(String::from("`inicio` no recibió ningún archivo en el paquete de arranque")) } else { Ok(()) }
}
