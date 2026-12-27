//! Lo de la plataforma que el administrador no lista porque no tiene `_HID`, o
//! que se elige por algo que no es su `_HID`:
//!
//! - **Salidas de vídeo** con brillo: aparatos con `_ADR` y `_BCL`.
//! - **Zonas térmicas**: objetos `ThermalZone`, que no son aparatos. Se hallan
//!   recorriendo las tablas DSDT y SSDT y se comprueban con `_TMP`.
//! - **WMI** (`PNP0C14`): el módulo se elige por los GUID de su `_WDG`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::Identidad;
use controlador::avisos::Avisos;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso as RecursoDe, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::modulo::AparatoModulo;
use controlador::remoto::acpi::{FuenteGpio, Local};
use controlador::{Causa, Con, Fallo};
use nv::acpi::{AparatoAcpi as AparatoNucleo, tiene};
use nv::manija::Interrupcion;
use nv::{Memoria, Recurso};

/// El bus de las identidades de lo que se elige por lo que es, no por un `_HID`.
pub const BUS_AMBITO: &str = "acpi-ambito";
/// El de los aparatos WMI, identificados por sus GUID.
pub const BUS_WMI: &str = "wmi";

/// Los de la interfaz WMI del ACPI.
pub const ID_WMI: &str = "PNP0C14";

/// Uno hallado, listo para arrancar su módulo.
pub struct Hallado {
    pub nombre: String,
    pub identidad: Identidad,
    pub aparato: AparatoModulo,
    /// Otra manija del aparato, para devolverlo al firmware si el proceso muere.
    pub manija: Option<AparatoNucleo>,
}

// --- Aparatos -----------------------------------------------------------------------------------

/// Las salidas de vídeo con brillo y los aparatos WMI libres. `notas`: lo que no
/// se pudo mirar o tomar.
pub fn aparatos(acpi: &Recurso, gpio: &Arc<dyn FuenteGpio>, notas: &mut Vec<String>) -> Vec<Hallado> {
    let lista = match AparatoNucleo::enumerar(acpi) {
        Ok(l) => l,
        Err(e) => {
            notas.push(format!("no se pudo leer la lista del ACPI: {} ({:?})", e.nombre(), e));
            return Vec::new();
        }
    };
    let mut hallados = Vec::new();
    let (mut salidas, mut wmis) = (0u32, 0u32);
    for info in &lista {
        if info.tiene & (tiene::DEL_NUCLEO | tiene::ENTREGADO) != 0 {
            continue;
        }
        let es_wmi = info.hid() == ID_WMI || info.compatibles().any(|c| c == ID_WMI);
        let es_salida = !es_wmi
            && info.hid().is_empty()
            && info.tiene & tiene::ADR != 0
            && acpi.acpi_evaluar(&format!("{}._BCL", info.ruta()), None).is_ok();
        if !es_wmi && !es_salida {
            continue;
        }
        let aparato = match AparatoNucleo::abrir(acpi, info) {
            Ok(a) => a,
            Err(e) => {
                notas.push(format!("{}: no se pudo tomar: {} ({:?})", info.ruta(), e.nombre(), e));
                continue;
            }
        };
        let manija = aparato.duplicar().ok();
        let local = Local::nuevo(aparato, None, Arc::clone(gpio));
        let (nombre, identidad) = if es_wmi {
            let guias = match local.evaluar("_WDG", &[]) {
                Ok(Valor::Bytes(b)) => wmi::guias(&b),
                Ok(_) => {
                    notas.push(format!("{}: su _WDG no es un búfer", info.ruta()));
                    continue;
                }
                Err(f) => {
                    notas.push(format!("{}: sin _WDG: {}", info.ruta(), f));
                    continue;
                }
            };
            let textos: Vec<&str> = guias.iter().map(String::as_str).collect();
            wmis += 1;
            (format!("wmi{}", wmis - 1), Identidad::otro(BUS_WMI, &textos))
        } else {
            salidas += 1;
            (format!("pantalla{}", salidas - 1), Identidad::otro(BUS_AMBITO, &["salida-de-video"]))
        };
        hallados.push(Hallado { nombre, identidad, aparato: AparatoModulo::Acpi(Box::new(local)), manija });
    }
    hallados
}

// --- Zonas térmicas ------------------------------------------------------------------------------

/// Las zonas térmicas que contestan `_TMP`.
pub fn zonas(acpi: &Recurso, notas: &mut Vec<String>) -> Vec<Hallado> {
    let mut rutas: Vec<String> = Vec::new();
    let mut mirar = |firma: &[u8; 4], indice: u32, notas: &mut Vec<String>| match acpi.acpi_tabla(firma, indice) {
        Ok(t) => {
            for r in rutas_de_zonas(t.get(36..).unwrap_or(&[])) {
                if !rutas.contains(&r) {
                    rutas.push(r);
                }
            }
            true
        }
        Err(nv::Error::NoEncontrado) => false,
        Err(e) => {
            let firma = String::from_utf8_lossy(firma).into_owned();
            notas.push(format!("no se pudo leer la tabla {} {}: {} ({:?})", firma, indice, e.nombre(), e));
            false
        }
    };
    mirar(b"DSDT", 0, notas);
    let mut indice = 0;
    while indice < 256 && mirar(b"SSDT", indice, notas) {
        indice += 1;
    }
    let mut hallados = Vec::new();
    for ruta in rutas {
        // Un byte de datos que parece un ámbito falsea lo de afuera: se prueban
        // también los dos lugares de costumbre.
        let hoja = ruta.rsplit(['.', '\\']).next().unwrap_or("");
        let candidatas = [ruta.clone(), format!("\\_TZ_.{}", hoja), format!("\\_SB_.{}", hoja)];
        let Some(real) = candidatas.into_iter().find(|r| acpi.acpi_evaluar(&format!("{}._TMP", r), None).is_ok()) else {
            continue;
        };
        let Ok(copia) = acpi.duplicar_igual().map(Recurso::desde_manija) else { continue };
        let n = hallados.len();
        hallados.push(Hallado {
            nombre: format!("zona{}", n),
            identidad: Identidad::otro(BUS_AMBITO, &["zona-termica"]),
            aparato: AparatoModulo::Acpi(Box::new(PorRuta { acpi: copia, ruta: real })),
            manija: None,
        });
    }
    hallados
}

/// Un ámbito del AML mientras se recorre: hasta dónde llega y su ruta.
struct Ambito {
    fin: usize,
    ruta: Vec<[u8; 4]>,
}

/// El PkgLength (ACPI 6.5, 20.2.4) en `b[en..]`: el largo y los bytes que ocupa.
fn largo_paquete(b: &[u8], en: usize) -> Option<(usize, usize)> {
    let primero = *b.get(en)?;
    let siguientes = usize::from(primero >> 6);
    if siguientes == 0 {
        return Some((usize::from(primero & 0x3f), 1));
    }
    let mut valor = usize::from(primero & 0x0f);
    for i in 0..siguientes {
        valor |= usize::from(*b.get(en + 1 + i)?) << (4 + 8 * i);
    }
    Some((valor, 1 + siguientes))
}

fn es_de_nombre(c: u8, primero: bool) -> bool {
    c == b'_' || c.is_ascii_uppercase() || (!primero && c.is_ascii_digit())
}

/// Un NameString (ACPI 6.5, 20.2.2) visto desde `ambito`: la ruta que nombra.
fn nombre(b: &[u8], mut en: usize, ambito: &[[u8; 4]]) -> Option<Vec<[u8; 4]>> {
    let mut ruta = ambito.to_vec();
    match *b.get(en)? {
        b'\\' => {
            ruta.clear();
            en += 1;
        }
        b'^' => {
            while *b.get(en)? == b'^' {
                ruta.pop()?;
                en += 1;
            }
        }
        _ => {}
    }
    let cuantos = match *b.get(en)? {
        0x00 => return Some(ruta),
        0x2e => {
            en += 1;
            2
        }
        0x2f => {
            en += 2;
            usize::from(*b.get(en - 1)?)
        }
        _ => 1,
    };
    for _ in 0..cuantos {
        let s = <[u8; 4]>::try_from(b.get(en..en + 4)?).ok()?;
        if !s.iter().enumerate().all(|(i, c)| es_de_nombre(*c, i == 0)) {
            return None;
        }
        ruta.push(s);
        en += 4;
    }
    Some(ruta)
}

fn texto_ruta(r: &[[u8; 4]]) -> String {
    let mut t = String::from("\\");
    for (i, s) in r.iter().enumerate() {
        if i != 0 {
            t.push('.');
        }
        for c in s {
            t.push(*c as char);
        }
    }
    t
}

/// Las rutas de los `ThermalZone` de un bloque de AML. No lo interpreta: busca
/// los que abren un ámbito (`Scope` 0x10; `Device`, `Processor`, `PowerResource`
/// y `ThermalZone` 0x5B 0x82..0x85) y los anida por dónde termina cada uno.
pub fn rutas_de_zonas(aml: &[u8]) -> Vec<String> {
    let mut zonas = Vec::new();
    let mut pila: Vec<Ambito> = Vec::new();
    let mut i = 0;
    while i < aml.len() {
        while pila.last().is_some_and(|a| i >= a.fin) {
            pila.pop();
        }
        let (salto, zona) = match (aml[i], aml.get(i + 1)) {
            (0x10, _) => (1, false),
            (0x5b, Some(&op @ 0x82..=0x85)) => (2, op == 0x85),
            _ => {
                i += 1;
                continue;
            }
        };
        let empieza = i + salto;
        let tope = pila.last().map_or(aml.len(), |a| a.fin);
        let hallado = largo_paquete(aml, empieza).and_then(|(largo, ocupa)| {
            let fin = empieza.checked_add(largo)?;
            if fin > tope || largo < ocupa + 4 {
                return None;
            }
            let ambito = pila.last().map_or(&[][..], |a| &a.ruta);
            Some((fin, empieza + ocupa, nombre(aml, empieza + ocupa, ambito)?))
        });
        match hallado {
            Some((fin, adentro, ruta)) => {
                if zona {
                    zonas.push(texto_ruta(&ruta));
                }
                pila.push(Ambito { fin, ruta });
                i = adentro;
            }
            None => i += 1,
        }
    }
    zonas
}

// --- Un ámbito visto como aparato ---------------------------------------------------------------

/// Los métodos de un objeto del espacio de nombres por su ruta: sin recursos,
/// sin interrupciones ni `Notify`. Para las zonas térmicas, que no se entregan.
struct PorRuta {
    acpi: Recurso,
    ruta: String,
}

/// El objeto de esa ruta, para quien se publica sin un aparato propio.
pub(super) fn por_ruta(acpi: Recurso, ruta: &str) -> Box<dyn AparatoAcpi> {
    Box::new(PorRuta { acpi, ruta: String::from(ruta) })
}

impl PorRuta {
    fn sin(&self, que: &str) -> Fallo {
        Fallo::no_soportado(&format!("{}: {} en un objeto que no es un aparato", self.ruta, que))
    }

    fn completa(&self, metodo: &str) -> String {
        if metodo.starts_with('\\') { String::from(metodo) } else { format!("{}.{}", self.ruta, metodo) }
    }
}

impl AparatoAcpi for PorRuta {
    fn hid(&self) -> String {
        String::new()
    }

    fn cid(&self) -> Vec<String> {
        Vec::new()
    }

    fn uid(&self) -> String {
        String::new()
    }

    fn ruta(&self) -> String {
        self.ruta.clone()
    }

    fn recursos(&self) -> Result<Vec<RecursoDe>, Fallo> {
        Ok(Vec::new())
    }

    fn memoria(&self, _n: usize) -> Result<Memoria, Fallo> {
        Err(self.sin("memoria"))
    }

    fn puertos(&self, _n: usize) -> Result<Box<dyn PuertosEs>, Fallo> {
        Err(self.sin("puertos"))
    }

    fn interrupcion(&self, _n: usize) -> Result<Interrupcion, Fallo> {
        Err(self.sin("interrupciones"))
    }

    fn gpio(&self, _n: usize, _linea: usize) -> Result<Box<dyn LineaGpio>, Fallo> {
        Err(self.sin("líneas GPIO"))
    }

    fn tiene(&self, metodo: &str) -> bool {
        // Con argumentos de menos, un método que existe contesta otro error.
        !matches!(self.acpi.acpi_evaluar(&self.completa(metodo), None), Err(nv::Error::NoEncontrado))
    }

    fn evaluar(&self, metodo: &str, argumentos: &[Valor]) -> Result<Valor, Fallo> {
        let ruta = self.completa(metodo);
        let serie = if argumentos.is_empty() {
            None
        } else {
            let serie = super::protocolo::argumentos_acpi(argumentos);
            Some(serie.ok_or_else(|| self.sin("argumentos que no son enteros"))?)
        };
        let b = self.acpi.acpi_evaluar(&ruta, serie.as_deref()).con(&ruta)?;
        valor(&mut &b[..], 0).ok_or_else(|| Fallo::nuevo(Causa::Protocolo, format!("{}: un valor mal formado", ruta)))
    }

    fn propiedad(&self, _nombre: &str) -> Result<Option<Valor>, Fallo> {
        Ok(None)
    }

    fn avisar_notificaciones(&self, _avisos: &Avisos, _aviso: u32) -> Result<(), Fallo> {
        Err(self.sin("Notify"))
    }

    fn fijar_energia(&self, _estado: u8) -> Result<(), Fallo> {
        Err(self.sin("estados de energía"))
    }

    fn despertar(&self, _si: bool) -> Result<(), Fallo> {
        Err(self.sin("despertar"))
    }
}

fn tomar<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, resto) = b.split_at_checked(n)?;
    *b = resto;
    Some(a)
}

fn entero32(b: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(tomar(b, 4)?.try_into().ok()?))
}

/// Un valor en el formato de `valor_acpi` del núcleo.
fn valor(b: &mut &[u8], nivel: u32) -> Option<Valor> {
    if nivel > 8 {
        return None;
    }
    Some(match entero32(b)? {
        0 => Valor::Nada,
        1 => Valor::Entero(u64::from_le_bytes(tomar(b, 8)?.try_into().ok()?)),
        t @ (2 | 3 | 5) => {
            let n = entero32(b)? as usize;
            let datos = tomar(b, n)?;
            match t {
                2 => Valor::Texto(String::from_utf8_lossy(datos).into_owned()),
                3 => Valor::Bytes(datos.to_vec()),
                _ => Valor::Referencia(String::from_utf8_lossy(datos).into_owned()),
            }
        }
        4 => {
            let n = entero32(b)? as usize;
            if n > b.len() / 4 {
                return None;
            }
            Valor::Paquete((0..n).map(|_| valor(b, nivel + 1)).collect::<Option<_>>()?)
        }
        _ => return None,
    })
}
