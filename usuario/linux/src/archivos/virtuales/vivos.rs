//! Los aparatos de la máquina en `/sys` y `/proc`: tarjetas PCI, USB, discos,
//! gráficas, sensores y los datos del equipo.
//!
//! Lo de PCI y la temperatura del procesador salen de las estadísticas del
//! núcleo; lo demás se le pide a `sistema` (`orden::APARATOS`), que da datos y
//! ninguna conexión. El árbol se vuelve a armar cuando lo que se sabe envejece,
//! así que un aparato que se conecta aparece solo. Se pregunta nada más cuando
//! alguien busca algo que no está entre lo fijo de `/sys` (`Mezcla`).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca as nv;
use comun::archivos::TipoNodo;
use entorno::Lector;
use entorno::aparatos::{Aparatos, Disco, Sensor, Usb, es, magnitud, que, transporte};
use entorno::pantallas::{Grafica, grafica, monitor};
use entorno::sistema::Sistema;
use nv::estadisticas::Valor;
use nv::sinc::{Mutex, Una};
use nv::tiempo::{Duracion, Instante, plazo_en};

use super::maquina;
use super::motor::{Arbol, Carpeta, Clase, NodoV};
use crate::contexto::contexto;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;

/// Cuánto se espera a que `sistema` junte lo pedido.
const ESPERA: Duracion = Duracion::desde_s(5);
/// Cada cosa que se pide y cuánto vale lo contestado.
const VALE: [(u32, Duracion); 5] = [
    (que::DISCOS, Duracion::desde_s(2)),
    (que::USB, Duracion::desde_s(2)),
    (que::PANTALLAS, Duracion::desde_s(5)),
    (que::SENSORES, Duracion::desde_s(1)),
    (que::MAQUINA, Duracion::desde_s(60)),
];
/// Lo que se junta para armar el árbol.
const TODO: u32 = que::DISCOS | que::USB | que::PANTALLAS | que::SENSORES | que::MAQUINA;

// --- Lo que contesta `sistema` ------------------------------------------------------------------

#[derive(Default)]
struct Sabido {
    /// Cuándo se preguntó cada cosa, en el orden de `VALE`.
    cuando: [Option<Instante>; VALE.len()],
    datos: Arc<Aparatos>,
}

static SABIDO: Una<Mutex<Sabido>> = Una::new();
static SISTEMA: Una<Sistema> = Una::new();
/// Lo último que se dijo en la consola de cada fallo, para no repetirlo.
static DICHOS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn decir(fallo: String) {
    let mut d = DICHOS.tomar();
    if !d.contains(&fallo) {
        nv::eprintln!("linux: aparatos de la máquina: {}", fallo);
        d.push(fallo);
    }
}

fn sistema() -> Result<&'static Sistema, String> {
    if let Some(s) = SISTEMA.obtener() {
        return Ok(s);
    }
    let mut nueva = contexto().sesion.tomar().sistema.conectar().map_err(|f| format!("otra conexión con sistema: {}", f))?;
    nueva.0.espera = ESPERA;
    // Si otro hilo ganó, vale la suya.
    let _ = SISTEMA.iniciar(nueva);
    SISTEMA.obtener().ok_or_else(|| String::from("la conexión con sistema no quedó"))
}

fn preguntar(pedido: u32) -> Result<Aparatos, String> {
    let canal = sistema()?.aparatos(pedido).map_err(|f| format!("sistema no los da: {}", f))?;
    let m = canal.esperar_mensaje(plazo_en(ESPERA)).map_err(|e| format!("sistema no contestó: {} ({:?})", e.nombre(), e))?;
    Aparatos::leer(&mut Lector(&m.datos)).map_err(|e| format!("la respuesta de sistema no se entiende: {}", e.nombre()))
}

/// Lo que se sabe, con lo de `pedido` al día. Quien pregunta mientras otro
/// espera la respuesta usa la misma.
fn ahora(pedido: u32) -> Arc<Aparatos> {
    let sabido = match SABIDO.obtener() {
        Some(s) => s,
        None => {
            let _ = SABIDO.iniciar(Mutex::new(Sabido::default()));
            match SABIDO.obtener() {
                Some(s) => s,
                None => return Arc::default(),
            }
        }
    };
    let mut s = sabido.tomar();
    let viejo = |i: usize| s.cuando[i].is_none_or(|c| c.transcurrido() >= VALE[i].1);
    let falta = (0..VALE.len()).filter(|&i| pedido & VALE[i].0 != 0 && viejo(i)).fold(0, |a, i| a | VALE[i].0);
    if falta == 0 {
        return s.datos.clone();
    }
    let contestado = preguntar(falta);
    // También si falló: no se insiste hasta que venza.
    for (i, (bit, _)) in VALE.iter().enumerate() {
        if falta & bit != 0 {
            s.cuando[i] = Some(Instante::ahora());
        }
    }
    match contestado {
        Ok(n) => {
            n.fallos.iter().cloned().for_each(decir);
            let mut d = (*s.datos).clone();
            if falta & que::DISCOS != 0 {
                d.discos = n.discos;
            }
            if falta & que::USB != 0 {
                d.usb = n.usb;
            }
            if falta & que::PANTALLAS != 0 {
                (d.pantallas, d.edid) = (n.pantallas, n.edid);
            }
            if falta & que::SENSORES != 0 {
                d.sensores = n.sensores;
            }
            if falta & que::MAQUINA != 0 {
                d.maquina = n.maquina;
            }
            s.datos = Arc::new(d);
        }
        Err(t) => decir(t),
    }
    s.datos.clone()
}

// --- Tarjetas PCI ---------------------------------------------------------------------------------

struct Pci {
    /// `0000:07:00.3`, como la nombran el núcleo y `/sys`.
    lugar: String,
    padre: Option<String>,
    fabricante: u64,
    aparato: u64,
    /// Clase, subclase e interfaz, de 8 bits cada una.
    clase: u64,
    revision: u64,
    subsistema: (u64, u64),
    linea: Option<u64>,
    buses: Option<(u64, u64)>,
    /// Tipo, dirección, bytes y precargable de cada BAR.
    bars: Vec<[u64; 4]>,
}

/// Segmento, bus, dispositivo y función empacados, como los da `disco`.
fn empacar(lugar: &str) -> Option<u32> {
    let (segmento, resto) = lugar.split_once(':')?;
    let (bus, resto) = resto.split_once(':')?;
    let (dispositivo, funcion) = resto.split_once('.')?;
    let n = |t: &str| u32::from_str_radix(t, 16).ok();
    Some(n(segmento)? << 16 | n(bus)? << 8 | n(dispositivo)? << 3 | n(funcion)?)
}

fn naturales(v: &Valor) -> Vec<u64> {
    v.como_lista().unwrap_or_default().iter().filter_map(Valor::como_natural).collect()
}

fn leer_pci(lugar: String) -> Pci {
    let dato = |que: &str| maquina::valor(&format!("aparatos/{lugar}/{que}")).unwrap_or(Valor::Nada);
    let n = |que: &str| dato(que).como_natural().unwrap_or(0);
    let buses = naturales(&dato("buses"));
    Pci {
        padre: dato("padre").como_texto().map(String::from),
        fabricante: n("fabricante"),
        aparato: n("aparato"),
        clase: n("clase") << 16 | n("subclase") << 8 | n("interfaz"),
        revision: n("revision"),
        subsistema: (n("subsistema_fabricante"), n("subsistema")),
        linea: dato("linea").como_natural(),
        buses: buses.first().copied().zip(buses.get(1).copied()),
        bars: naturales(&dato("bars")).chunks_exact(4).map(|b| [b[0], b[1], b[2], b[3]]).collect(),
        lugar,
    }
}

/// Cada tarjeta y su carpeta en `/sys`.
struct Tarjetas(Vec<(Pci, String)>);

impl Tarjetas {
    fn leer() -> Tarjetas {
        let lista: Vec<Pci> = maquina::hijos("aparatos").into_iter().map(leer_pci).collect();
        let rutas: Vec<String> = lista
            .iter()
            .map(|p| {
                let cadena = cadena(&lista, p);
                let raiz = cadena.first().map_or("0000:00", |r| r.lugar.rsplit_once(':').map_or("0000:00", |x| x.0));
                let mut ruta = format!("devices/pci{raiz}");
                for c in &cadena {
                    let _ = write!(ruta, "/{}", c.lugar);
                }
                ruta
            })
            .collect();
        Tarjetas(lista.into_iter().zip(rutas).collect())
    }

    fn en(&self, lugar: u32) -> Option<&(Pci, String)> {
        self.0.iter().find(|(p, _)| empacar(&p.lugar) == Some(lugar))
    }

    /// La que el administrador de aparatos llama `nombre` (`pantalla0`, `usb1`):
    /// un número por clase, en el orden de las rutas.
    fn llamada(&self, nombre: &str) -> Option<&(Pci, String)> {
        let corte = nombre.find(|c: char| c.is_ascii_digit())?;
        let (prefijo, numero) = nombre.split_at(corte);
        let es_de = |p: &Pci| match prefijo {
            "pantalla" => p.clase >> 16 == 0x03,
            "usb" => p.clase >> 8 == 0x0c03,
            _ => false,
        };
        let mut suyas: Vec<&(Pci, String)> = self.0.iter().filter(|t| es_de(&t.0)).collect();
        suyas.sort_by_cached_key(|t| (t.0.lugar.split(':').next().map(String::from), pasos(&t.1), t.0.lugar.clone()));
        suyas.get(numero.parse::<usize>().ok()?).copied()
    }
}

/// `dispositivo.función` de cada puente hasta la tarjeta: por ahí ordena los
/// suyos el administrador.
fn pasos(ruta: &str) -> String {
    ruta.split('/').skip(2).filter_map(|c| c.rsplit(':').next()).collect::<Vec<_>>().join("/")
}

/// Los puentes desde el bus raíz hasta `p`, con él al final.
fn cadena<'a>(lista: &'a [Pci], p: &'a Pci) -> Vec<&'a Pci> {
    let mut v = alloc::vec![p];
    let mut actual = p;
    while let Some(padre) = actual.padre.as_ref().and_then(|n| lista.iter().find(|x| x.lugar == *n)) {
        if v.len() == 32 {
            break;
        }
        v.push(padre);
        actual = padre;
    }
    v.reverse();
    v
}

// --- El árbol -----------------------------------------------------------------------------------

#[derive(Default)]
struct Obra {
    a: Arbol,
    /// Los que `udev` da por preparados: su nombre en la base y sus propiedades.
    fichas: BTreeMap<String, Vec<(&'static str, String)>>,
    /// Mayor, menor, KiB y nombre de cada disco y partición.
    particiones: Vec<(u32, u32, u64, String)>,
    /// Cuántas carpetas `hwmon` van.
    medidores: usize,
}

fn limpio(t: &str) -> String {
    t.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

impl Obra {
    fn fijo(&mut self, ruta: &str, texto: impl core::fmt::Display) {
        self.a.poner(ruta, NodoV::fijo(0o444, format!("{texto}\n")));
    }

    /// Un texto que puede faltar: sin él, no hay archivo.
    fn si_hay(&mut self, ruta: &str, texto: &str) {
        if !texto.is_empty() {
            self.fijo(ruta, texto);
        }
    }

    fn enlace(&mut self, desde: &str, hasta: &str) {
        let subida = "../".repeat(desde.split('/').count() - 1);
        self.a.poner(desde, NodoV::enlace(format!("{subida}{hasta}")));
    }

    /// `uevent`, `subsystem` y el enlace desde su clase o bus.
    fn aparato(&mut self, ruta: &str, subsistema: &str, uevent: String) {
        let nombre = ruta.rsplit('/').next().unwrap_or("");
        // Uno con número va en la base de `udev` por él, con sus propiedades.
        if !uevent.starts_with("MAJOR=") {
            let corto = subsistema.rsplit('/').next().unwrap_or("");
            self.fichas.insert(format!("+{corto}:{nombre}"), Vec::new());
        }
        self.a.poner(&format!("{ruta}/uevent"), NodoV::fijo(0o444, uevent));
        self.enlace(&format!("{ruta}/subsystem"), subsistema);
        let lista = if subsistema.starts_with("bus/") { format!("{subsistema}/devices") } else { String::from(subsistema) };
        self.enlace(&format!("{lista}/{nombre}"), ruta);
    }

    fn numero(&mut self, ruta: &str, tipo: &str, mayor: u32, menor: u32) {
        self.fijo(&format!("{ruta}/dev"), format!("{mayor}:{menor}"));
        self.enlace(&format!("dev/{tipo}/{mayor}:{menor}"), ruta);
    }

    fn pci(&mut self, p: &Pci, ruta: &str, principal: Option<bool>) {
        let (sv, sd) = p.subsistema;
        let modalias = format!(
            "pci:v{:08X}d{:08X}sv{sv:08X}sd{sd:08X}bc{:02X}sc{:02X}i{:02X}",
            p.fabricante,
            p.aparato,
            p.clase >> 16,
            p.clase >> 8 & 0xff,
            p.clase & 0xff
        );
        let uevent = format!(
            "PCI_CLASS={:X}\nPCI_ID={:04X}:{:04X}\nPCI_SUBSYS_ID={sv:04X}:{sd:04X}\nPCI_SLOT_NAME={}\nMODALIAS={modalias}\n",
            p.clase, p.fabricante, p.aparato, p.lugar
        );
        self.aparato(ruta, "bus/pci", uevent);
        for (nombre, valor, cifras) in [
            ("class", p.clase, 6),
            ("vendor", p.fabricante, 4),
            ("device", p.aparato, 4),
            ("subsystem_vendor", sv, 4),
            ("subsystem_device", sd, 4),
            ("revision", p.revision, 2),
        ] {
            self.fijo(&format!("{ruta}/{nombre}"), format!("0x{valor:0cifras$x}"));
        }
        self.fijo(&format!("{ruta}/modalias"), modalias);
        self.fijo(&format!("{ruta}/irq"), p.linea.unwrap_or(0));
        self.fijo(&format!("{ruta}/numa_node"), -1);
        if let Some((secundario, subordinado)) = p.buses {
            self.fijo(&format!("{ruta}/secondary_bus_number"), secundario);
            self.fijo(&format!("{ruta}/subordinate_bus_number"), subordinado);
        }
        if let Some(si) = principal {
            self.fijo(&format!("{ruta}/boot_vga"), u32::from(si));
        }
        self.fijo(&format!("{ruta}/resource"), recursos(&p.bars));
        let hoja = format!("aparatos/{}/cabecera", p.lugar);
        let cabecera = move || -> Res<Vec<u8>> {
            let palabras = naturales(&maquina::valor(&hoja).ok_or(Errno::EIO)?);
            Ok(palabras.iter().flat_map(|w| (*w as u32).to_le_bytes()).collect())
        };
        let registros = cabecera.clone();
        self.a.poner(&format!("{ruta}/config"), NodoV::texto(0o444, move |_| registros()));
        // Si contesta en memoria o en puertos (dos bits bajos de su orden).
        let encendido = move |_: &Hilo| {
            let c = cabecera()?;
            Ok(format!("{}\n", u32::from(c.get(4).is_some_and(|b| b & 3 != 0))).into_bytes())
        };
        self.a.poner(&format!("{ruta}/enable"), NodoV::texto(0o444, encendido));
    }

    // --- USB ------------------------------------------------------------------------------------

    fn usb(&mut self, u: &Usb, ruta: &str) {
        let nombre = String::from(ruta.rsplit('/').next().unwrap_or(""));
        let bus = u.controlador + 1;
        // El 1 es el concentrador raíz.
        let numero = if u.padre.is_none() { 1 } else { u.ranura + 1 };
        let propios = if u.padre.is_none() { descriptores_de_raiz(u) } else { u.descriptores.clone() };
        let d = |i: usize| propios.get(i).copied().unwrap_or(0);
        let par = |i: usize| u16::from_le_bytes([d(i), d(i + 1)]);
        let (vid, pid, version) = (par(8), par(10), par(12));
        let menor = (bus - 1) * 128 + numero - 1;
        let mut uevent = format!("MAJOR=189\nMINOR={menor}\nDEVNAME=bus/usb/{bus:03}/{numero:03}\nDEVTYPE=usb_device\n");
        let _ = write!(uevent, "PRODUCT={vid:x}/{pid:x}/{version:x}\nTYPE={}/{}/{}\n", d(4), d(5), d(6));
        let _ = write!(uevent, "BUSNUM={bus:03}\nDEVNUM={numero:03}\n");
        self.aparato(ruta, "bus/usb", uevent);
        self.numero(ruta, "char", 189, menor);
        let mut ficha = alloc::vec![("ID_VENDOR_ID", format!("{vid:04x}")), ("ID_MODEL_ID", format!("{pid:04x}"))];
        if !u.serie.is_empty() {
            ficha.push(("ID_SERIAL_SHORT", u.serie.clone()));
        }
        self.fichas.insert(format!("c189:{menor}"), ficha);
        for (archivo, valor) in [("idVendor", vid), ("idProduct", pid), ("bcdDevice", version)] {
            self.fijo(&format!("{ruta}/{archivo}"), format!("{valor:04x}"));
        }
        for (archivo, valor) in [("bDeviceClass", d(4)), ("bDeviceSubClass", d(5)), ("bDeviceProtocol", d(6))] {
            self.fijo(&format!("{ruta}/{archivo}"), format!("{valor:02x}"));
        }
        self.fijo(&format!("{ruta}/bMaxPacketSize0"), d(7));
        self.fijo(&format!("{ruta}/bNumConfigurations"), d(17));
        self.fijo(&format!("{ruta}/version"), format!("{:2x}.{:02x}", par(2) >> 8, par(2) & 0xff));
        self.fijo(&format!("{ruta}/busnum"), bus);
        self.fijo(&format!("{ruta}/devnum"), numero);
        self.fijo(&format!("{ruta}/devpath"), nombre.split_once('-').map_or("0", |x| x.1));
        self.fijo(&format!("{ruta}/maxchild"), u.puertos);
        let velocidad = match (u.padre, u.bajo) {
            (None, _) if u.version >= 0x300 => String::from("5000"),
            (None, _) => String::from(if u.version >= 0x200 { "480" } else { "12" }),
            (_, true) => String::from("1.5"),
            (_, false) => format!("{}", u.velocidad),
        };
        self.fijo(&format!("{ruta}/speed"), velocidad);
        self.si_hay(&format!("{ruta}/manufacturer"), &u.fabricante);
        self.si_hay(&format!("{ruta}/product"), &u.producto);
        self.si_hay(&format!("{ruta}/serial"), &u.serie);
        self.a.poner(&format!("{ruta}/descriptors"), NodoV::fijo(0o444, propios.clone()));

        // La configuración puesta y, dentro, sus interfaces.
        let puesta = if u.padre.is_none() { 1 } else { u.configuracion as u8 };
        self.fijo(&format!("{ruta}/bConfigurationValue"), if puesta == 0 { String::new() } else { format!("{puesta}") });
        let super_usb = u.velocidad >= 5000;
        let mut actual = false;
        let mut interfaz = String::new();
        for x in trozos(propios.get(18..).unwrap_or_default()) {
            let b = |i: usize| x.get(i).copied().unwrap_or(0);
            match b(1) {
                2 => {
                    actual = b(5) == puesta;
                    interfaz.clear();
                    if actual {
                        self.fijo(&format!("{ruta}/bNumInterfaces"), format!("{:2}", b(4)));
                        self.fijo(&format!("{ruta}/bmAttributes"), format!("{:02x}", b(7)));
                        let miliamperios = u32::from(b(8)) * if super_usb { 8 } else { 2 };
                        self.fijo(&format!("{ruta}/bMaxPower"), format!("{miliamperios}mA"));
                    }
                }
                4 if actual && b(3) == 0 => {
                    let base = nombre.strip_prefix("usb").map_or_else(|| nombre.clone(), |n| format!("{n}-0"));
                    interfaz = format!("{ruta}/{base}:{puesta}.{}", b(2));
                    let i = interfaz.clone();
                    let modalias = format!(
                        "usb:v{vid:04X}p{pid:04X}d{version:04X}dc{:02X}dsc{:02X}dp{:02X}ic{:02X}isc{:02X}ip{:02X}in{:02X}",
                        d(4),
                        d(5),
                        d(6),
                        b(5),
                        b(6),
                        b(7),
                        b(2)
                    );
                    let uevent = format!(
                        "DEVTYPE=usb_interface\nPRODUCT={vid:x}/{pid:x}/{version:x}\nTYPE={}/{}/{}\nINTERFACE={}/{}/{}\nMODALIAS={modalias}\n",
                        d(4),
                        d(5),
                        d(6),
                        b(5),
                        b(6),
                        b(7)
                    );
                    self.aparato(&i, "bus/usb", uevent);
                    self.fijo(&format!("{i}/modalias"), modalias);
                    self.fijo(&format!("{i}/bAlternateSetting"), format!("{:2}", b(3)));
                    for (archivo, valor) in [
                        ("bInterfaceNumber", b(2)),
                        ("bNumEndpoints", b(4)),
                        ("bInterfaceClass", b(5)),
                        ("bInterfaceSubClass", b(6)),
                        ("bInterfaceProtocol", b(7)),
                    ] {
                        self.fijo(&format!("{i}/{archivo}"), format!("{valor:02x}"));
                    }
                }
                // Los extremos que siguen son de otra alternativa.
                4 => interfaz.clear(),
                5 if !interfaz.is_empty() => {
                    let e = format!("{interfaz}/ep_{:02x}", b(2));
                    self.fijo(&format!("{e}/bEndpointAddress"), format!("{:02x}", b(2)));
                    self.fijo(&format!("{e}/bmAttributes"), format!("{:02x}", b(3)));
                    self.fijo(&format!("{e}/wMaxPacketSize"), format!("{:04x}", u16::from_le_bytes([b(4), b(5)])));
                    self.fijo(&format!("{e}/bInterval"), format!("{:02x}", b(6)));
                    self.fijo(&format!("{e}/type"), ["Control", "Isoc", "Bulk", "Interrupt"][usize::from(b(3) & 3)]);
                    self.fijo(&format!("{e}/direction"), if b(2) & 0x80 != 0 { "in" } else { "out" });
                }
                _ => {}
            }
        }
    }

    // --- Discos ---------------------------------------------------------------------------------

    /// `base`: la carpeta de lo que lo sostiene; `orden`: su número entre todos.
    fn disco(&mut self, d: &Disco, n: &Nombre, base: &str, orden: usize) {
        let nombre = n.disco();
        // La carpeta del aparato, y dentro la del disco.
        let (aparato, ruta) = match n.familia {
            Familia::Nvme => {
                let a = format!("{base}/nvme/nvme{}", n.indice);
                (a.clone(), format!("{a}/{nombre}"))
            }
            Familia::Tarjeta => {
                let a = format!("{base}/mmc_host/mmc{0}/mmc{0}:0001", n.indice);
                (a.clone(), format!("{a}/block/{nombre}"))
            }
            Familia::Virtual => (String::from(base), format!("{base}/block/{nombre}")),
            Familia::Sd | Familia::Optico => {
                let a = format!("{base}/host{orden}/target{orden}:0:0/{orden}:0:0:0");
                (a.clone(), format!("{a}/block/{nombre}"))
            }
        };
        match n.familia {
            Familia::Nvme => {
                self.aparato(&aparato, "class/nvme", String::from("NVME_TRTYPE=pcie\n"));
                self.fijo(&format!("{aparato}/transport"), "pcie");
                self.fijo(&format!("{aparato}/state"), "live");
                self.fijo(&format!("{aparato}/address"), base.rsplit('/').next().unwrap_or(""));
                self.si_hay(&format!("{aparato}/model"), &d.modelo);
                self.si_hay(&format!("{aparato}/serial"), &d.serie);
                self.si_hay(&format!("{aparato}/firmware_rev"), &d.firmware);
            }
            Familia::Tarjeta => {
                self.aparato(&aparato, "bus/mmc", String::new());
                self.si_hay(&format!("{aparato}/name"), &d.modelo);
                self.si_hay(&format!("{aparato}/serial"), &d.serie);
            }
            Familia::Virtual => {}
            Familia::Sd | Familia::Optico => {
                self.aparato(&aparato, "bus/scsi", String::from("DEVTYPE=scsi_device\n"));
                // Los de SATA se presentan así cuando no dicen fabricante.
                let fabricante = if d.fabricante.is_empty() && d.transporte == transporte::SATA { "ATA" } else { d.fabricante.as_str() };
                self.fijo(&format!("{aparato}/vendor"), format!("{fabricante:<8}"));
                self.fijo(&format!("{aparato}/model"), format!("{:<16}", d.modelo));
                self.fijo(&format!("{aparato}/rev"), format!("{:<4}", d.firmware));
                self.fijo(&format!("{aparato}/type"), if n.familia == Familia::Optico { 5 } else { 0 });
                self.fijo(&format!("{aparato}/state"), "running");
            }
        }
        let (mayor, menor) = n.numero(0);
        self.bloques(&ruta, &nombre, (mayor, menor), "DEVTYPE=disk\n");
        self.enlace(&format!("block/{nombre}"), &ruta);
        self.enlace(&format!("{ruta}/device"), &aparato);
        // `/sys` cuenta en sectores de 512 bytes, sea cual sea el del disco.
        let por_sector = u64::from(d.tamano_sector / 512).max(1);
        let solo_lectura = u32::from(d.es & es::SOLO_LECTURA != 0);
        let removible = d.transporte == transporte::USB || d.transporte == transporte::TARJETA || n.familia == Familia::Optico;
        self.fijo(&format!("{ruta}/size"), d.sectores * por_sector);
        self.fijo(&format!("{ruta}/ro"), solo_lectura);
        self.fijo(&format!("{ruta}/removable"), u32::from(removible));
        self.fijo(&format!("{ruta}/hidden"), 0);
        self.fijo(&format!("{ruta}/alignment_offset"), 0);
        let quien = nombre.clone();
        let cuenta = move |_: &Hilo| {
            let datos = ahora(que::DISCOS);
            let (d, _) = nombrados(&datos.discos).into_iter().find(|x| x.1.disco() == quien).ok_or(Errno::ENODEV)?;
            Ok(format!("{}\n", movimientos(d)).into_bytes())
        };
        self.a.poner(&format!("{ruta}/stat"), NodoV::texto(0o444, cuenta));
        let mundial: String = d.identificador.iter().map(|b| format!("{b:02x}")).collect();
        let prefijo = match (n.familia, d.identificador.len()) {
            (Familia::Nvme, 8 | 16) => "eui.",
            (Familia::Nvme, _) => "nvme.",
            _ => "naa.",
        };
        if !mundial.is_empty() {
            let donde = if n.familia == Familia::Nvme { &ruta } else { &aparato };
            self.fijo(&format!("{donde}/wwid"), format!("{prefijo}{mundial}"));
        }
        let fisico = d.tamano_fisico.max(d.tamano_sector);
        for (archivo, valor) in [
            ("rotational", u32::from(d.es & es::ROTATORIO != 0)),
            ("logical_block_size", d.tamano_sector),
            ("hw_sector_size", d.tamano_sector),
            ("physical_block_size", fisico),
            ("minimum_io_size", fisico),
            ("optimal_io_size", 0),
        ] {
            self.fijo(&format!("{ruta}/queue/{archivo}"), valor);
        }
        self.particiones.push((mayor, menor, d.sectores * por_sector / 2, nombre.clone()));

        let mut ficha = alloc::vec![("DEVTYPE", String::from("disk"))];
        for (clave, valor) in [("ID_MODEL", d.modelo.replace(' ', "_")), ("ID_SERIAL_SHORT", d.serie.clone()), ("ID_REVISION", d.firmware.clone())] {
            if !valor.is_empty() {
                ficha.push((clave, valor));
            }
        }
        match d.transporte {
            transporte::USB => ficha.push(("ID_BUS", String::from("usb"))),
            transporte::SATA => ficha.push(("ID_BUS", String::from("ata"))),
            transporte::SCSI => ficha.push(("ID_BUS", String::from("scsi"))),
            _ => {}
        }
        if !mundial.is_empty() {
            let valor = if n.familia == Familia::Nvme { format!("{prefijo}{mundial}") } else { format!("0x{mundial}") };
            ficha.push(("ID_WWN", valor));
        }
        if !d.particiones.is_empty() {
            ficha.push(("ID_PART_TABLE_TYPE", String::from("gpt")));
        }
        self.fichas.insert(format!("b{mayor}:{menor}"), ficha);

        for p in &d.particiones {
            let suyo = n.particion(p.numero);
            let r = format!("{ruta}/{suyo}");
            let (mayor, menor) = n.numero(p.numero);
            let mut mas = format!("DEVTYPE=partition\nPARTN={}\n", p.numero);
            if !p.nombre.is_empty() {
                let _ = writeln!(mas, "PARTNAME={}", p.nombre);
            }
            self.bloques(&r, &suyo, (mayor, menor), &mas);
            self.fijo(&format!("{r}/partition"), p.numero);
            self.fijo(&format!("{r}/start"), p.primero * por_sector);
            self.fijo(&format!("{r}/size"), p.sectores * por_sector);
            self.fijo(&format!("{r}/ro"), solo_lectura);
            self.fijo(&format!("{r}/alignment_offset"), 0);
            self.particiones.push((mayor, menor, p.sectores * por_sector / 2, suyo));
            let mut ficha = alloc::vec![
                ("DEVTYPE", String::from("partition")),
                ("ID_PART_ENTRY_SCHEME", String::from("gpt")),
                ("ID_PART_ENTRY_NUMBER", format!("{}", p.numero)),
                ("ID_PART_ENTRY_OFFSET", format!("{}", p.primero * por_sector)),
                ("ID_PART_ENTRY_SIZE", format!("{}", p.sectores * por_sector)),
                ("ID_PART_ENTRY_TYPE", guid(&p.tipo)),
                ("ID_PART_ENTRY_UUID", guid(&p.unica)),
            ];
            if !p.nombre.is_empty() {
                ficha.push(("ID_PART_ENTRY_NAME", p.nombre.replace(' ', "\\x20")));
            }
            self.fichas.insert(format!("b{mayor}:{menor}"), ficha);
        }
    }

    fn bloques(&mut self, ruta: &str, nombre: &str, (mayor, menor): (u32, u32), mas: &str) {
        self.aparato(ruta, "class/block", format!("MAJOR={mayor}\nMINOR={menor}\nDEVNAME={nombre}\n{mas}"));
        self.numero(ruta, "block", mayor, menor);
    }

    // --- Gráficas, sensores y equipo ------------------------------------------------------------

    fn grafica(&mut self, g: &Grafica, numero: usize, tarjeta: Option<&(Pci, String)>, datos: &Aparatos) {
        let base = tarjeta.map_or_else(|| format!("devices/platform/{}", limpio(&g.aparato)), |t| t.1.clone());
        let tarjeta_n = format!("card{numero}");
        let ruta = format!("{base}/drm/{tarjeta_n}");
        // Sin número: `/dev/dri` no tiene la gráfica.
        self.aparato(&ruta, "class/drm", String::from("DEVTYPE=drm_minor\n"));
        self.enlace(&format!("{ruta}/device"), &base);
        for m in datos.pantallas.monitores.iter().filter(|m| m.aparato == g.aparato) {
            let conector = format!("{tarjeta_n}-{}", nombre_de_conector(&m.nombre));
            let r = format!("{ruta}/{conector}");
            self.aparato(&r, "class/drm", String::from("DEVTYPE=drm_connector\n"));
            self.enlace(&format!("{r}/device"), &ruta);
            let encendido = m.es & monitor::ENCENDIDO != 0;
            self.fijo(&format!("{r}/status"), if m.es & monitor::CONECTADO != 0 { "connected" } else { "disconnected" });
            self.fijo(&format!("{r}/enabled"), if encendido { "enabled" } else { "disabled" });
            self.fijo(&format!("{r}/dpms"), if encendido { "On" } else { "Off" });
            let modos: String = m.modos.iter().map(|x| format!("{}x{}\n", x.0, x.1)).collect();
            self.a.poner(&format!("{r}/modes"), NodoV::fijo(0o444, modos));
            let edid = datos.edid.iter().find(|x| x.aparato == g.aparato && x.monitor == m.nombre);
            self.a.poner(&format!("{r}/edid"), NodoV::fijo(0o444, edid.map(|x| x.datos.clone()).unwrap_or_default()));
        }
        if g.temperatura.is_none() && g.potencia_mw.is_none() {
            return;
        }
        // El nombre con que los programas reconocen los de cada marca.
        let nombre = match tarjeta.map(|t| t.0.fabricante) {
            Some(0x1002) => String::from("amdgpu"),
            Some(0x10de) => String::from("nouveau"),
            Some(0x8086) => String::from("i915"),
            _ => limpio(&g.aparato),
        };
        let r = self.medidor(&base, &nombre);
        let de = |aparato: String, dato: fn(&Grafica) -> Option<i64>| {
            NodoV::texto(0o444, move |_| {
                let datos = ahora(que::PANTALLAS);
                let g = datos.pantallas.graficas.iter().find(|x| x.aparato == aparato).ok_or(Errno::ENODEV)?;
                Ok(format!("{}\n", dato(g).ok_or(Errno::ENODATA)?).into_bytes())
            })
        };
        if g.temperatura.is_some() {
            self.fijo(&format!("{r}/temp1_label"), "edge");
            self.a.poner(&format!("{r}/temp1_input"), de(g.aparato.clone(), |g| g.temperatura.map(i64::from)));
        }
        if g.potencia_mw.is_some() {
            // En millonésimas de vatio.
            self.a.poner(&format!("{r}/power1_average"), de(g.aparato.clone(), |g| g.potencia_mw.map(|p| i64::from(p) * 1000)));
        }
    }

    /// Una carpeta `hwmon` nueva dentro de `base`.
    fn medidor(&mut self, base: &str, nombre: &str) -> String {
        let ruta = format!("{base}/hwmon/hwmon{}", self.medidores);
        self.medidores += 1;
        self.aparato(&ruta, "class/hwmon", String::new());
        self.enlace(&format!("{ruta}/device"), base);
        self.fijo(&format!("{ruta}/name"), nombre);
        ruta
    }

    fn sensores(&mut self, lista: &[Sensor]) {
        if maquina::temperatura().is_some() {
            let nombre = if maquina::es_amd() { "k10temp" } else { "coretemp" };
            let r = self.medidor(&format!("devices/platform/{nombre}.0"), nombre);
            self.fijo(&format!("{r}/temp1_label"), if maquina::es_amd() { "Tctl" } else { "Package id 0" });
            let grados = |_: &Hilo| Ok(format!("{}\n", maquina::temperatura().ok_or(Errno::ENODATA)?).into_bytes());
            self.a.poner(&format!("{r}/temp1_input"), NodoV::texto(0o444, grados));
        }
        let mut aparatos: Vec<&str> = Vec::new();
        for s in lista {
            if !aparatos.contains(&s.aparato.as_str()) {
                aparatos.push(&s.aparato);
            }
        }
        for aparato in aparatos {
            let nombre = limpio(aparato);
            let r = self.medidor(&format!("devices/platform/{nombre}"), &nombre);
            let mut cuentas = [0u32; 6];
            for s in lista.iter().filter(|s| s.aparato == aparato) {
                // Las tensiones se cuentan desde 0; lo demás, desde 1.
                let (tipo, desde, por) = match s.magnitud {
                    magnitud::TEMPERATURA => ("temp", 1, 1),
                    magnitud::TENSION => ("in", 0, 1),
                    magnitud::CORRIENTE => ("curr", 1, 1),
                    magnitud::POTENCIA => ("power", 1, 1000),
                    magnitud::GIRO => ("fan", 1, 1),
                    _ => continue,
                };
                let cuenta = &mut cuentas[s.magnitud as usize];
                let n = format!("{r}/{tipo}{}", *cuenta + desde);
                *cuenta += 1;
                self.si_hay(&format!("{n}_label"), &s.nombre);
                for (que, limite) in [("min", s.minimo), ("max", s.maximo), ("crit", s.critico)] {
                    if let Some(v) = limite {
                        self.fijo(&format!("{n}_{que}"), v * por);
                    }
                }
                let (aparato, nombre, clase) = (s.aparato.clone(), s.nombre.clone(), s.magnitud);
                let valor = move |_: &Hilo| {
                    let datos = ahora(que::SENSORES);
                    let suyo = |x: &&Sensor| x.aparato == aparato && x.nombre == nombre && x.magnitud == clase;
                    let s = datos.sensores.iter().find(suyo).ok_or(Errno::ENODEV)?;
                    Ok(format!("{}\n", s.valor.ok_or(Errno::ENODATA)? * por).into_bytes())
                };
                self.a.poner(&format!("{n}_input"), NodoV::texto(0o444, valor));
            }
        }
    }

    fn maquina(&mut self, datos: &Aparatos) {
        let m = &datos.maquina;
        if m.sistema.iter().chain(&m.placa).chain(&m.bios).all(|t| t.is_empty()) {
            return;
        }
        let ruta = "devices/virtual/dmi/id";
        let clase = if m.clase_gabinete == 0 { String::new() } else { format!("{}", m.clase_gabinete) };
        let mut modalias = String::from("dmi:");
        for (archivo, corto, valor) in [
            ("bios_vendor", "bvn", &m.bios[0]),
            ("bios_version", "bvr", &m.bios[1]),
            ("bios_date", "bd", &m.bios[2]),
            ("sys_vendor", "svn", &m.sistema[0]),
            ("product_name", "pn", &m.sistema[1]),
            ("product_version", "pvr", &m.sistema[2]),
            ("board_vendor", "rvn", &m.placa[0]),
            ("board_name", "rn", &m.placa[1]),
            ("board_version", "rvr", &m.placa[2]),
            ("chassis_vendor", "cvn", &m.gabinete[0]),
            ("chassis_type", "ct", &clase),
            ("chassis_version", "cvr", &m.gabinete[1]),
            ("product_sku", "sku", &m.sistema[4]),
        ] {
            self.si_hay(&format!("{ruta}/{archivo}"), valor);
            let junto: String = valor.chars().filter(|c| c.is_ascii_graphic() && *c != ':').collect();
            let _ = write!(modalias, "{corto}{junto}:");
        }
        self.si_hay(&format!("{ruta}/product_family"), &m.sistema[3]);
        self.fijo(&format!("{ruta}/modalias"), &modalias);
        self.aparato(ruta, "class/dmi", format!("MODALIAS={modalias}\n"));
    }
}

/// Siete renglones: los seis BAR y la ROM, que el núcleo no mide.
fn recursos(bars: &[[u64; 4]]) -> String {
    let mut s = String::new();
    for i in 0..7 {
        let [tipo, direccion, tamano, precargable] = bars.get(i).copied().unwrap_or_default();
        // Las banderas que esperan los programas: los bits bajos del registro,
        // y de qué clase es el recurso.
        let banderas = match tipo {
            1 => 0x40200 | precargable * 0x2008,
            2 => 0x14_0204 | precargable * 0x2008,
            3 => 0x40101,
            _ => 0,
        };
        let (desde, hasta) = if banderas == 0 || direccion == 0 || tamano == 0 { (0, 0) } else { (direccion, direccion + tamano - 1) };
        let banderas = if hasta == 0 { 0 } else { banderas };
        let _ = write!(s, "{}0x{desde:016x} 0x{hasta:016x} 0x{banderas:016x}", if i == 0 { "" } else { "\n" });
    }
    s
}

/// Los descriptores que hay seguidos en `b`.
fn trozos(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut resto = b;
    core::iter::from_fn(move || {
        let largo = usize::from(*resto.first()?);
        if largo < 2 {
            return None;
        }
        let (uno, cola) = resto.split_at_checked(largo)?;
        resto = cola;
        Some(uno)
    })
}

/// Los de un concentrador raíz, que no es un aparato: los dice quien maneja el
/// controlador. Uno solo por controlador, con una interfaz de clase 9 y su
/// extremo de avisos.
fn descriptores_de_raiz(u: &Usb) -> Vec<u8> {
    let tres = u.version >= 0x300;
    let (version, protocolo, paquete) = if tres { (0x0300u16, 3, 9) } else { (0x0200, 1, 64) };
    let [v0, v1] = version.to_le_bytes();
    let mut d = alloc::vec![18, 1, v0, v1, 9, 0, protocolo, paquete, 0x6b, 0x1d, if tres { 3 } else { 2 }, 0, 0, 0, 3, 2, 1, 1];
    // En USB 3 cada extremo lleva detrás su acompañante.
    let total = if tres { 31 } else { 25 };
    d.extend_from_slice(&[9, 2, total, 0, 1, 1, 0, 0xe0, 0]);
    d.extend_from_slice(&[9, 4, 0, 0, 1, 9, 0, 0, 0]);
    d.extend_from_slice(&[7, 5, 0x81, 3, 4, 0, 12]);
    if tres {
        d.extend_from_slice(&[6, 0x30, 0, 0, 2, 0]);
    }
    d
}

/// `HDMI-1` es `HDMI-A-1` para los programas de Linux; los demás se llaman igual.
fn nombre_de_conector(nombre: &str) -> String {
    match nombre.strip_prefix("HDMI-") {
        Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => format!("HDMI-A-{n}"),
        _ => nombre.replace(['/', ' '], "-"),
    }
}

fn guid(g: &[u8; 16]) -> String {
    let mut s = String::new();
    for (i, k) in [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15].into_iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            s.push('-');
        }
        let _ = write!(s, "{:02x}", g[k]);
    }
    s
}

// --- Cómo se llama cada disco ----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Familia {
    Sd,
    Nvme,
    Tarjeta,
    Virtual,
    Optico,
}

#[derive(Clone, PartialEq, Eq)]
struct Nombre {
    familia: Familia,
    indice: u32,
}

/// `a`…`z`, `aa`…
fn letras(mut n: u32) -> String {
    let mut v = Vec::new();
    loop {
        v.push(b'a' + (n % 26) as u8);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    v.iter().rev().map(|b| char::from(*b)).collect()
}

impl Nombre {
    fn disco(&self) -> String {
        match self.familia {
            Familia::Sd => format!("sd{}", letras(self.indice)),
            Familia::Nvme => format!("nvme{}n1", self.indice),
            Familia::Tarjeta => format!("mmcblk{}", self.indice),
            Familia::Virtual => format!("vd{}", letras(self.indice)),
            Familia::Optico => format!("sr{}", self.indice),
        }
    }

    fn particion(&self, numero: u32) -> String {
        let disco = self.disco();
        // Un nombre que acaba en número lleva una `p` en medio.
        if disco.ends_with(|c: char| c.is_ascii_digit()) { format!("{disco}p{numero}") } else { format!("{disco}{numero}") }
    }

    /// Mayor y menor del disco (`parte` 0) o de una partición. Lo que no cabe en
    /// los números propios de su familia va al mayor 259, cada familia en su tramo.
    fn numero(&self, parte: u32) -> (u32, u32) {
        let (mayor, por_disco, discos, tramo) = match self.familia {
            Familia::Sd => (8, 16, 16, 1),
            Familia::Nvme => (259, 0, 0, 0),
            Familia::Tarjeta => (179, 8, 32, 2),
            Familia::Virtual => (252, 16, 16, 3),
            Familia::Optico => return (11, self.indice),
        };
        if parte < por_disco && self.indice < discos {
            (mayor, self.indice * por_disco + parte)
        } else {
            (259, tramo << 18 | self.indice << 8 | parte)
        }
    }
}

/// Quién tiene cada nombre: un disco conserva el suyo mientras siga conectado.
static NOMBRES: Mutex<Vec<(String, Nombre)>> = Mutex::new(Vec::new());

fn nombrados(discos: &[Disco]) -> Vec<(&Disco, Nombre)> {
    let clave = |d: &Disco| format!("{}:{}:{}:{}", d.origen.0, d.origen.1, d.modelo, d.serie);
    let claves: Vec<String> = discos.iter().map(clave).collect();
    let mut dados = NOMBRES.tomar();
    dados.retain(|x| claves.contains(&x.0));
    let mut salida = Vec::new();
    for (d, c) in discos.iter().zip(claves) {
        let suyo = dados.iter().find(|x| x.0 == c).map(|x| x.1.clone());
        let nombre = suyo.unwrap_or_else(|| {
            let familia = match d.transporte {
                _ if d.es & es::OPTICO != 0 => Familia::Optico,
                transporte::NVME => Familia::Nvme,
                transporte::TARJETA => Familia::Tarjeta,
                transporte::VIRTUAL => Familia::Virtual,
                _ => Familia::Sd,
            };
            let mut n = Nombre { familia, indice: 0 };
            while dados.iter().any(|x| x.1 == n) {
                n.indice += 1;
            }
            dados.push((c, n.clone()));
            n
        });
        salida.push((d, nombre));
    }
    salida
}

/// Las 17 cuentas de `stat`. Solo se conocen los sectores leídos y escritos; las
/// demás van en 0.
fn movimientos(d: &Disco) -> String {
    let por_sector = u64::from(d.tamano_sector / 512).max(1);
    let (leidos, escritos) = d.movidos.unwrap_or((0, 0));
    format!("0 0 {} 0 0 0 {} 0 0 0 0 0 0 0 0 0 0", leidos * por_sector, escritos * por_sector)
}

// --- Armar --------------------------------------------------------------------------------------

/// La carpeta de cada aparato USB, por su `id`.
fn rutas_usb(lista: &[Usb], tarjetas: &Tarjetas) -> BTreeMap<u32, String> {
    let mut rutas: BTreeMap<u32, String> = BTreeMap::new();
    for u in lista.iter().filter(|u| u.padre.is_none()) {
        let base = tarjetas.llamada(&u.aparato).map_or_else(|| format!("devices/platform/{}", limpio(&u.aparato)), |t| t.1.clone());
        rutas.insert(u.id, format!("{base}/usb{}", u.controlador + 1));
    }
    // Cada vuelta pone los que cuelgan de lo ya puesto.
    loop {
        let antes = rutas.len();
        for u in lista {
            let Some(padre) = u.padre.and_then(|p| rutas.get(&p)) else { continue };
            let suyo = padre.rsplit('/').next().unwrap_or("");
            let nombre = match suyo.strip_prefix("usb") {
                Some(bus) => format!("{bus}-{}", u.puerto),
                None => format!("{suyo}.{}", u.puerto),
            };
            let ruta = format!("{padre}/{nombre}");
            rutas.entry(u.id).or_insert(ruta);
        }
        if rutas.len() == antes {
            return rutas;
        }
    }
}

/// La interfaz de almacenamiento (clase 8) de un aparato USB.
fn interfaz_de_disco(u: &Usb, ruta: &str) -> Option<String> {
    let nombre = ruta.rsplit('/').next()?;
    let mut puesta = false;
    for x in trozos(u.descriptores.get(18..)?) {
        match x {
            [_, 2, _, _, _, valor, ..] => puesta = u32::from(*valor) == u.configuracion,
            [_, 4, numero, _, _, 8, ..] if puesta => return Some(format!("{ruta}/{nombre}:{}.{numero}", u.configuracion)),
            _ => {}
        }
    }
    None
}

/// Lo armado con unos datos.
struct Armado {
    datos: Arc<Aparatos>,
    entradas: BTreeMap<Vec<u8>, NodoV>,
    fichas: BTreeMap<String, Vec<(&'static str, String)>>,
    particiones: Vec<(u32, u32, u64, String)>,
}

static ARMADO: Mutex<Option<Arc<Armado>>> = Mutex::new(None);

fn armado() -> Arc<Armado> {
    let datos = ahora(TODO);
    if let Some(a) = ARMADO.tomar().as_ref()
        && Arc::ptr_eq(&a.datos, &datos)
    {
        return a.clone();
    }
    let nuevo = Arc::new(armar(datos));
    *ARMADO.tomar() = Some(nuevo.clone());
    nuevo
}

fn armar(datos: Arc<Aparatos>) -> Armado {
    let mut o = Obra::default();
    // Las que existen aunque no tengan nada dentro.
    for vacia in [
        "block", "dev/block", "dev/char", "bus/pci/devices", "bus/pci/drivers", "bus/pci/slots", "bus/usb/devices", "bus/usb/drivers",
        "bus/scsi/devices", "class/block", "class/drm", "class/hwmon", "class/nvme",
    ] {
        o.a.rama(vacia);
    }
    let tarjetas = Tarjetas::leer();
    let graficas = &datos.pantallas.graficas;
    for (p, ruta) in &tarjetas.0 {
        let suya = graficas.iter().find(|g| tarjetas.llamada(&g.aparato).is_some_and(|t| t.0.lugar == p.lugar));
        o.pci(p, ruta, suya.map(|g| g.es & grafica::PRINCIPAL != 0));
    }
    let usb = rutas_usb(&datos.usb, &tarjetas);
    for u in &datos.usb {
        if let Some(ruta) = usb.get(&u.id) {
            o.usb(u, ruta);
        }
    }
    for (orden, (d, nombre)) in nombrados(&datos.discos).into_iter().enumerate() {
        let de_usb = || {
            let u = datos.usb.iter().find(|u| d.transporte == transporte::USB && u.id == d.origen.1 && d.controlador.is_none())?;
            let ruta = usb.get(&u.id)?;
            Some(interfaz_de_disco(u, ruta).unwrap_or_else(|| ruta.clone()))
        };
        let de_pci = || Some(tarjetas.en(d.controlador?)?.1.clone());
        let base = de_usb().or_else(de_pci).unwrap_or_else(|| String::from("devices/platform/almacenamiento"));
        o.disco(d, &nombre, &base, orden);
    }
    o.sensores(&datos.sensores);
    for (i, g) in graficas.iter().enumerate() {
        o.grafica(g, i, tarjetas.llamada(&g.aparato), &datos);
    }
    o.maquina(&datos);
    Armado { datos, entradas: o.a.entradas(), fichas: o.fichas, particiones: o.particiones }
}

/// Una carpeta de `/sys` con lo fijo y, además, lo vivo que hay en `ruta`.
struct Mezcla {
    fijas: BTreeMap<Vec<u8>, NodoV>,
    ruta: &'static str,
}

impl Mezcla {
    /// Lo vivo de esta carpeta.
    fn vivas(&self, h: &Hilo) -> Option<Arc<dyn Carpeta>> {
        let mut aqui: Arc<dyn Carpeta> = Arc::new(armado().entradas.clone());
        for parte in self.ruta.split('/').filter(|p| !p.is_empty()) {
            let Ok(NodoV { clase: Clase::Carpeta(c), .. }) = aqui.buscar(h, parte.as_bytes()) else { return None };
            aqui = c;
        }
        Some(aqui)
    }
}

impl Carpeta for Mezcla {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let mut v = self.fijas.listar(h)?;
        if let Some(c) = self.vivas(h) {
            v.extend(c.listar(h)?.into_iter().filter(|(n, _)| !self.fijas.contains_key(n)));
        }
        Ok(v)
    }

    fn carpetas(&self) -> usize {
        self.fijas.carpetas()
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        if let Some(n) = self.fijas.get(nombre) {
            return Ok(n.clone());
        }
        self.vivas(h).ok_or(Errno::ENOENT)?.buscar(h, nombre)
    }
}

/// Las carpetas con cosas fijas y vivas a la vez; de más adentro a más afuera.
const MEZCLADAS: [&str; 6] = ["devices/virtual", "dev/char", "devices", "dev", "bus", "class"];

/// `/sys` con lo fijo de `a` y lo vivo.
pub fn mezclar(mut a: Arbol) -> NodoV {
    for ruta in MEZCLADAS {
        if let Some(rama) = a.sacar(ruta) {
            a.poner(ruta, NodoV::carpeta(Mezcla { fijas: rama.entradas(), ruta }, 0o555));
        }
    }
    NodoV::carpeta(Mezcla { fijas: a.entradas(), ruta: "" }, 0o555)
}

/// Los que van en la base de `udev`, con sus propiedades.
pub fn fichas() -> BTreeMap<String, Vec<(&'static str, String)>> {
    armado().fichas.clone()
}

/// Los mayores de los discos que hay, para `/proc/devices`.
pub fn mayores_de_bloques() -> Vec<(u32, &'static str)> {
    let nombre = |mayor: u32| match mayor {
        8 => "sd",
        11 => "sr",
        179 => "mmc",
        252 => "virtblk",
        _ => "blkext",
    };
    armado().particiones.iter().map(|p| (p.0, nombre(p.0))).collect()
}

/// `/proc/partitions`.
pub fn proc_partitions() -> Res<Vec<u8>> {
    let mut s = String::from("major minor  #blocks  name\n\n");
    for (mayor, menor, bloques, nombre) in &armado().particiones {
        let _ = writeln!(s, "{mayor:4}  {menor:7} {bloques:10} {nombre}");
    }
    Ok(s.into_bytes())
}

/// `/proc/diskstats`: los discos enteros; de cada partición no se lleva cuenta.
pub fn proc_diskstats() -> Res<Vec<u8>> {
    let datos = ahora(que::DISCOS);
    let mut s = String::new();
    for (d, n) in nombrados(&datos.discos) {
        let (mayor, menor) = n.numero(0);
        let _ = writeln!(s, "{mayor:4} {menor:7} {} {}", n.disco(), movimientos(d));
    }
    Ok(s.into_bytes())
}
