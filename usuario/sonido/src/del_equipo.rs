//! Lo del equipo que usan los módulos de sonido: la tabla NHLT, qué equipo es
//! (SMBIOS), la calibración de fábrica de los altavoces en variables de UEFI y,
//! en Bay Trail y Cherry Trail con un códec que lo pida, el reloj maestro del
//! PMC.
//!
//! El servicio no tiene los recursos del ACPI, de las variables de UEFI ni de la
//! memoria física, que dejan hacer mucho más que eso: quien lo lanza lee solo lo
//! que hace falta (`reunir`) y se lo pasa como archivos de su mensaje inicial.
//! Del reloj va solo la página de registros del PMC, que hay que escribir.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::del_equipo;
use controlador::pci::Registros;
use nv::acpi::{AparatoAcpi, InfoAparatoAcpi};
use nv::interfaz::GuidEfi;
use nv::{Error, Memoria, Recurso, eprintln};

/// Con qué nombre va en el mensaje inicial (`papel::PROGRAMA`) lo leído.
pub const ARCHIVO: &str = "sonido-del-equipo";
/// Con cuál va la página de registros del PMC.
pub const RELOJ: &str = "sonido-reloj";

/// Los códecs que no sacan su reloj del de bit: necesitan el de la plataforma.
const CON_RELOJ: [&str; 1] = ["ESSX8316"];
/// El puente LPC con el PMC de Bay Trail y de Cherry Trail.
const PMC: [u16; 2] = [0x0f1c, 0x229c];
/// El registro de su configuración con la base de los registros del PMC.
const PMC_BASE: usize = 0x44;
const PMC_BASE_MASCARA: u32 = 0xffff_fe00;
const PAGINA: u64 = 4096;

/// Lo que llegó al servicio.
#[derive(Default)]
pub struct Recibido {
    pub datos: Option<Memoria>,
    pub reloj: Option<Memoria>,
}

impl Recibido {
    /// Lo suyo entre los archivos del mensaje inicial.
    pub fn de(archivos: impl Iterator<Item = (String, Memoria)>) -> Recibido {
        let mut r = Recibido::default();
        for (nombre, memoria) in archivos {
            match nombre.as_str() {
                ARCHIVO => r.datos = Some(memoria),
                RELOJ => r.reloj = Some(memoria),
                _ => {}
            }
        }
        r
    }
}

/// Si el nombre es de uno de los archivos que el servicio recibe.
pub fn es_suyo(nombre: &str) -> bool {
    nombre == ARCHIVO || nombre == RELOJ
}

/// La página de registros del PMC, si el equipo es un Bay Trail o Cherry Trail.
fn pagina_del_pmc(memoria: &Recurso, acpi: &Recurso) -> Result<Option<Memoria>, String> {
    let mcfg = acpi.acpi_tabla(b"MCFG", 0).map_err(|e| format!("leer la tabla MCFG: {} ({:?})", e.nombre(), e))?;
    // Tras el encabezado y 8 bytes reservados, entradas de 16: base, segmento y
    // primer bus.
    let ecam = mcfg
        .get(44..)
        .and_then(|d| d.chunks_exact(16).find(|e| e[8] == 0 && e[9] == 0 && e[10] == 0))
        .and_then(|e| e[..8].try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| String::from("la tabla MCFG no da la configuración PCI del bus 0"))?;
    // La función 00:1f.0.
    let base = ecam.checked_add(0x1f << 15).ok_or_else(|| String::from("la base de la configuración PCI se sale"))?;
    let config = Memoria::fisica(memoria, base, PAGINA).map_err(|e| format!("abrir la configuración de 00:1f.0: {} ({:?})", e.nombre(), e))?;
    let config = Registros::desde(config, 0, PAGINA as usize).map_err(|f| format!("mapear la configuración de 00:1f.0: {f}"))?;
    let quien = config.leer32(0);
    if quien as u16 != 0x8086 || !PMC.contains(&((quien >> 16) as u16)) {
        return Ok(None);
    }
    let pmc = u64::from(config.leer32(PMC_BASE) & PMC_BASE_MASCARA);
    if pmc == 0 || pmc % PAGINA != 0 {
        return Err(format!("la base de los registros del PMC, {pmc:#x}, no es una página"));
    }
    Memoria::fisica(memoria, pmc, PAGINA).map(Some).map_err(|e| format!("abrir los registros del PMC: {} ({:?})", e.nombre(), e))
}

/// Lee lo que hay y da los archivos para el servicio. `efi` es el recurso de las
/// variables, `acpi` el del ACPI y `fisica` el de la memoria física. Las
/// variables se piden solo si el ACPI describe un amplificador que las usa, y la
/// memoria física se toca solo si describe un códec que pide el reloj de la
/// plataforma: en las demás máquinas, ni lo uno ni lo otro.
pub fn reunir(
    efi: Result<Recurso, Error>,
    acpi: Result<Recurso, Error>,
    fisica: Result<Recurso, Error>,
) -> Result<Vec<(&'static str, Memoria)>, Error> {
    let aparatos: Vec<InfoAparatoAcpi> = match acpi.as_ref().map_err(|e| *e).and_then(AparatoAcpi::enumerar) {
        Ok(lista) => lista,
        Err(e) => {
            eprintln!("sonido: sin la lista de aparatos del ACPI no se sabe qué amplificadores y códecs hay: {} ({:?})", e.nombre(), e);
            Vec::new()
        }
    };
    let mut reloj = None;
    if aparatos.iter().any(|a| a.estado & 0x09 != 0 && CON_RELOJ.iter().any(|id| a.es(id))) {
        let pagina = match (&fisica, &acpi) {
            (Ok(f), Ok(a)) => pagina_del_pmc(f, a),
            (Err(e), _) | (_, Err(e)) => Err(format!("{} ({:?})", e.nombre(), e)),
        };
        match pagina {
            Ok(p) => reloj = p,
            Err(t) => eprintln!("sonido: sin el reloj de la plataforma el códec puede quedar mudo: {t}"),
        }
    }
    let pedidas = codecs_soc::calibracion::variables(&aparatos);
    let variables: Vec<(&str, GuidEfi)> = pedidas.iter().map(|(n, g)| (n.as_str(), *g)).collect();
    let mut archivos = alloc::vec![(ARCHIVO, del_equipo::reunir(efi, acpi, &variables, &[*b"NHLT"])?)];
    archivos.extend(reloj.map(|m| (RELOJ, m)));
    Ok(archivos)
}
