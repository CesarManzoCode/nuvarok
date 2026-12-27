//! Lo que se le concede a quien maneja un aparato más allá de su `_CRS`, según
//! con qué se lo conoce y nada más:
//!
//! - **TPM**: la ventana fija de la interfaz TIS/CRB (TCG PTP) y, si la tabla
//!   `TPM2` dice que habla por CRB, su área de control y los búferes que nombra.
//! - **Framework** (`equipo/Framework`): los tres rangos de puertos de su
//!   controlador.
//! - **Controlador embebido y SMBIOS**: ThinkPad (su `HKEY`), los bloques WMI de
//!   la BIOS de HP y los equipos de MSI y Framework (`equipo/<fabricante>`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::tiempo::monotonico;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::{Concesion, Embebido};
use controlador::pci::Registros;
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Con, Fallo, espera};
use nv::acpi::{operacion_ec, operacion_puerto};
use nv::{Memoria, Recurso};

const PAGINA: u64 = 4096;
/// Las cinco localidades del TPM, de 4 KiB cada una.
const VENTANA_TPM: (u64, u64) = (0xfed4_0000, 0x5000);
/// Métodos de arranque de `TPM2` que usan el área de control CRB.
const CON_CRB: [u32; 3] = [2, 7, 8];
/// El área de control: la cabecera de 0x40 bytes va antes.
const CABECERA_CRB: u64 = 0x40;
const CONTROL_CRB: u64 = 0x30;
/// Un búfer de órdenes o de respuestas como mucho.
const MAXIMO_BUFER: u64 = 64 * 1024;

/// Los puertos del controlador embebido de las Framework (I-116).
const PUERTOS_FRAMEWORK: [(u16, u16); 3] = [(0x200, 8), (0x800, 0x100), (0xe00, 0xff)];
/// El fabricante que además recibe los puertos de arriba.
const FRAMEWORK: &str = "Framework";
/// Con qué identificadores se concede el controlador embebido y el SMBIOS.
const CON_EMBEBIDO: [&str; 9] = [
    // El SPIC de las VAIO anteriores (su ventilador).
    "SNY6001",
    "LEN0268",
    "LEN0068",
    "IBM0068",
    // Los dos bloques WMI de la BIOS de HP.
    "5FB7F034-2C63-45E9-BE91-3D44E2C707E4",
    "95F24279-4D7B-4334-9387-ACCDC67EF61C",
    // Los bloques WMI de las Acer de antes (radios).
    "67C3371D-95A3-4C37-BB61-DD47B491DAAB",
    "6AF4F258-B401-42FD-BE91-3D4AC2D7C0D3",
    "61EF69EA-865C-4BC3-A502-A0DEBA0CB531",
];
/// Con qué identificadores se conceden solo los datos del equipo (SMBIOS): la
/// interfaz de llamadas de las Dell.
const SOLO_DATOS: [&str; 1] = ["A80593CE-A997-11DA-B012-B622A1EF5492"];
/// Con qué identificador se conceden métodos sueltos de la raíz del ACPI y
/// cuáles: el bloqueo de Fn de las Huawei.
const CON_METODOS: [(&str, &[&str]); 1] = [("ABBC0F5B-8EA1-11D1-A000-C90629100000", &["GFRS", "SFRS"])];
/// Fabricantes (principio de su nombre en SMBIOS) cuyo equipo los recibe.
pub const EQUIPOS_CON_EMBEBIDO: [&str; 3] = ["Micro-Star", "MICRO-STAR", "Framework"];

const PLAZO_MUTEX_NS: i64 = 500_000_000;

/// Los recursos de los que sale lo concedido.
#[derive(Default)]
pub struct Fuentes {
    pub memoria: Option<Recurso>,
    pub puertos: Option<Recurso>,
    pub acpi: Option<Recurso>,
}

pub struct DeAparato {
    memoria: Option<Recurso>,
    permitidos: Vec<(u64, u64)>,
    puertos: Option<Recurso>,
    rangos: &'static [(u16, u16)],
    /// Solo si se concede el controlador embebido.
    embebido: Option<Recurso>,
    /// El recurso con que se lee el SMBIOS.
    datos: Option<Recurso>,
    /// Los métodos de la raíz concedidos, y el recurso con que se evalúan.
    metodos: &'static [&'static str],
}

/// Las páginas que cubren `base..base + largo`.
fn paginas(base: u64, largo: u64) -> Option<(u64, u64)> {
    let desde = base & !(PAGINA - 1);
    let hasta = base.checked_add(largo)?.checked_next_multiple_of(PAGINA)?;
    Some((desde, hasta - desde))
}

/// Lo que se concede según con qué se conoce al aparato y sus tablas. `ids`:
/// los de la identidad sin el bus.
pub fn para(ids: &[&str], tablas: &[(String, Vec<u8>)], fuentes: Fuentes) -> DeAparato {
    let Fuentes { memoria, puertos, acpi } = fuentes;
    let framework = ids.iter().any(|i| i.starts_with(FRAMEWORK));
    let equipo = ids.iter().any(|i| EQUIPOS_CON_EMBEBIDO.iter().any(|f| i.starts_with(f)));
    let conocido = equipo || ids.iter().any(|i| CON_EMBEBIDO.iter().any(|c| c.eq_ignore_ascii_case(i)));
    if ids.iter().any(|i| SOLO_DATOS.iter().any(|c| c.eq_ignore_ascii_case(i))) {
        return DeAparato { memoria: None, permitidos: Vec::new(), puertos: None, rangos: &[], embebido: None, datos: acpi, metodos: &[] };
    }
    if let Some((_, metodos)) = CON_METODOS.iter().find(|(c, _)| ids.iter().any(|i| c.eq_ignore_ascii_case(i))) {
        return DeAparato { memoria: None, permitidos: Vec::new(), puertos: None, rangos: &[], embebido: None, datos: acpi, metodos };
    }
    let embebido = acpi.filter(|_| conocido);
    let datos = embebido.as_ref().and_then(|r| r.duplicar_igual().ok()).map(Recurso::desde_manija);
    if conocido {
        // Ninguno de estos es un TPM: sin memoria.
        let rangos: &[(u16, u16)] = if framework { &PUERTOS_FRAMEWORK } else { &[] };
        return DeAparato { memoria: None, permitidos: Vec::new(), puertos: puertos.filter(|_| framework), rangos, embebido, datos, metodos: &[] };
    }
    let mut permitidos = Vec::new();
    permitidos.push(VENTANA_TPM);
    let tabla = tablas.iter().find(|(f, _)| f == "TPM2").map(|(_, t)| t.as_slice());
    // Tras el encabezado: plataforma (2), reservado (2), área de control (8),
    // método de arranque (4).
    let campo = |t: &[u8], en: usize, n: usize| t.get(en..en + n).map(|b| b.iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x)));
    let control = tabla.and_then(|t| Some((campo(t, 40, 8)?, campo(t, 48, 4)? as u32)));
    if let Some((control, metodo)) = control
        && control >= CABECERA_CRB
        && CON_CRB.contains(&metodo)
        && let Some(area) = paginas(control - CABECERA_CRB, CABECERA_CRB + CONTROL_CRB)
    {
        permitidos.push(area);
        if let Some(m) = &memoria {
            permitidos.extend(buferes(m, area, control));
        }
    }
    DeAparato { memoria, permitidos, puertos: None, rangos: &[], embebido: None, datos: None, metodos: &[] }
}

/// Los búferes que declara el área de control.
fn buferes(recurso: &Recurso, area: (u64, u64), control: u64) -> Vec<(u64, u64)> {
    let leidos = (|| -> Option<[(u64, u64); 2]> {
        let memoria = Memoria::fisica(recurso, area.0, area.1).ok()?;
        let r = Registros::desde(memoria, (control - area.0) as usize, CONTROL_CRB as usize).ok()?;
        let junto = |bajo: u32, alto: u32| u64::from(bajo) | (u64::from(alto) << 32);
        // Tamaño y dirección de órdenes, y tamaño y dirección de respuestas.
        let ordenes = (junto(r.leer32(0x1c), r.leer32(0x20)), u64::from(r.leer32(0x18)));
        let respuestas = (junto(r.leer32(0x28), r.leer32(0x2c)), u64::from(r.leer32(0x24)));
        Some([ordenes, respuestas])
    })();
    leidos
        .into_iter()
        .flatten()
        .filter(|(base, largo)| *base != 0 && *base != u64::MAX && *largo != 0 && *largo <= MAXIMO_BUFER)
        .filter_map(|(base, largo)| paginas(base, largo))
        .collect()
}

impl Concesion for DeAparato {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        if !self.rangos.contains(&(base, cantidad)) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} puertos desde {:#x}: no son de este aparato", cantidad, base)));
        }
        let recurso = self.puertos.as_ref().ok_or_else(|| Fallo::no_soportado("conceder puertos sin su recurso"))?;
        let copia = Recurso::desde_manija(recurso.duplicar_igual().con("ManijaDuplicar del recurso de puertos")?);
        copia.puertos_es(base, u32::from(cantidad), true).con("PuertosEs")?;
        let uso = Uso { recurso: copia, base, cantidad };
        // SEGURIDAD: quedaron habilitados y `uso` los mantiene así.
        Ok(Box::new(unsafe { Puertos::habilitados(base, cantidad, Box::new(uso)) }))
    }

    fn embebido(&self) -> Result<Box<dyn Embebido>, Fallo> {
        let recurso = self.embebido.as_ref().ok_or_else(|| Fallo::no_soportado("el controlador embebido no se concede a este aparato"))?;
        let copia = recurso.duplicar_igual().con("ManijaDuplicar del recurso ACPI")?;
        Ok(Box::new(PorNucleo(Recurso::desde_manija(copia))))
    }

    fn metodo_raiz(&self, nombre: &str, argumento: u64) -> Result<Vec<u8>, Fallo> {
        let recurso = self.datos.as_ref().filter(|_| self.metodos.contains(&nombre));
        let recurso = recurso.ok_or_else(|| Fallo::no_soportado("ese método de la raíz no se concede a este aparato"))?;
        // Un argumento: la cuenta, el tipo entero y el valor.
        let mut serie = Vec::with_capacity(16);
        serie.extend_from_slice(&1u32.to_le_bytes());
        serie.extend_from_slice(&1u32.to_le_bytes());
        serie.extend_from_slice(&argumento.to_le_bytes());
        let ruta = format!("\\{}", nombre);
        let r = match recurso.acpi_evaluar(&ruta, Some(&serie)) {
            Ok(r) => r,
            Err(nv::Error::NoEncontrado) => return Err(Fallo::nuevo(Causa::Ausente, format!("el equipo no tiene {}", ruta))),
            Err(e) => return Err(e).con(&ruta),
        };
        // Tipo búfer (3), largo y datos.
        let largo = r.get(4..8).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        match (r.get(..4), largo.and_then(|n| r.get(8..8usize.checked_add(n as usize)?))) {
            (Some([3, 0, 0, 0]), Some(datos)) => Ok(datos.to_vec()),
            _ => Err(Fallo::protocolo(format!("{} no contestó un búfer", ruta))),
        }
    }

    fn puertos_con_ec(&self, mutex: &str, operaciones: &[(u16, Option<u8>)]) -> Result<Vec<u8>, Fallo> {
        let dentro = |p: u16| self.rangos.iter().any(|(b, n)| p >= *b && p - *b < *n);
        if !operaciones.iter().all(|(p, _)| dentro(*p)) {
            return Err(Fallo::nuevo(Causa::Rechazado, "puertos que no son de este aparato"));
        }
        let (Some(acpi), Some(puertos)) = (self.embebido.as_ref(), self.puertos.as_ref()) else {
            return Err(Fallo::no_soportado("los puertos en exclusiva no se conceden a este aparato"));
        };
        let mut lista: Vec<u8> = operaciones
            .iter()
            .flat_map(|(p, v)| {
                let [bajo, alto] = p.to_le_bytes();
                let clase = if v.is_some() { operacion_puerto::ESCRIBIR } else { operacion_puerto::LEER };
                [bajo, alto, clase, v.unwrap_or(0)]
            })
            .collect();
        // El firmware lo tiene a ratos cortos.
        let plazo = monotonico().saturating_add(PLAZO_MUTEX_NS);
        loop {
            match acpi.acpi_puertos_con_ec(puertos, mutex, &mut lista) {
                Ok(()) => break,
                Err(nv::Error::Ocupado) if monotonico() < plazo => espera::pausa_us(200),
                Err(e) => return Err(e).con("AcpiPuertosConEc"),
            }
        }
        Ok(operaciones
            .iter()
            .zip(lista.chunks_exact(operacion_puerto::BYTES))
            .filter(|((_, v), _)| v.is_none())
            .filter_map(|(_, o)| o.get(3).copied())
            .collect())
    }

    fn smbios(&self) -> Result<Vec<u8>, Fallo> {
        let recurso = self.datos.as_ref().ok_or_else(|| Fallo::no_soportado("los datos del equipo no se conceden a este aparato"))?;
        recurso.smbios().con("EquipoSmbios")
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo> {
        let dentro = base % PAGINA == 0
            && largo % PAGINA == 0
            && largo != 0
            && self.permitidos.iter().any(|(b, l)| base >= *b && base.checked_add(largo).is_some_and(|f| f <= b.saturating_add(*l)));
        if !dentro {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{:#x} bytes de memoria desde {:#x}: no son de este aparato", largo, base)));
        }
        let recurso = self.memoria.as_ref().ok_or_else(|| Fallo::no_soportado("conceder memoria sin su recurso"))?;
        Memoria::fisica(recurso, base, largo).con("MemoriaFisica")
    }
}

/// Un rango habilitado; al soltarlo se deshabilita.
struct Uso {
    recurso: Recurso,
    base: u16,
    cantidad: u16,
}

impl Drop for Uso {
    fn drop(&mut self) {
        let _ = self.recurso.puertos_es(self.base, u32::from(self.cantidad), false);
    }
}

/// El controlador embebido que atiende el núcleo.
struct PorNucleo(Recurso);

impl Embebido for PorNucleo {
    fn leer(&self, direccion: u8) -> Result<u8, Fallo> {
        self.0.acpi_ec(operacion_ec::LEER, direccion, 0, 0).con("AcpiEc (leer)")
    }

    fn escribir(&self, direccion: u8, valor: u8) -> Result<(), Fallo> {
        self.0.acpi_ec(operacion_ec::ESCRIBIR, direccion, valor, 0).con("AcpiEc (escribir)").map(|_| ())
    }

    fn cambiar(&self, direccion: u8, mascara: u8, valor: u8) -> Result<(), Fallo> {
        self.0.acpi_ec(operacion_ec::CAMBIAR, direccion, valor, mascara).con("AcpiEc (cambiar)").map(|_| ())
    }
}
