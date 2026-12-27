//! Lo de la placa que el ACPI no presenta como aparato y que necesita puertos o
//! registros concedidos: los Super I/O, el vigilante (la tabla WDAT, el TCO de
//! AMD y el de Intel), el BMC que solo declara SMBIOS y la temperatura que lee
//! el núcleo en los Intel.
//!
//! La configuración PCI se lee por la ventana de la tabla MCFG, sin escribir.
//! Cada hallazgo lleva la concesión de sus puertos y páginas y de nada más.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso as RecursoDe};
use controlador::buses::concesion::{AcpiConcedido, Concesion, Indexado, TemperaturaNucleo, Termometro};
use controlador::modulo::AparatoModulo;
use controlador::pci::Registros;
use controlador::remoto::acpi::{Local, SinGpio};
use controlador::{Causa, Con, Fallo, Identidad};
use nv::acpi::AparatoAcpi as AparatoNucleo;
use nv::{Memoria, Recurso};

use super::hallazgo::{Hallado, por_ruta};

const BUS: &str = "acpi-concedido";
const PAGINA: u64 = 4096;

/// Lo que hay para mirar y para conceder.
pub struct Placa<'a> {
    pub acpi: &'a Recurso,
    pub memoria: Option<&'a Recurso>,
    pub puertos: Option<&'a Recurso>,
    /// Si el ACPI o la lista del administrador ya presentan un BMC.
    pub hay_bmc: bool,
}

/// Concede los rangos de puertos y las páginas anotados, y nada más.
struct DeRangos {
    puertos: Option<Recurso>,
    memoria: Option<Recurso>,
    rangos: Vec<(u16, u16)>,
    paginas: Vec<u64>,
}

impl Concesion for DeRangos {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        // El par del FCH se comparte: solo con cerrojo (`indexado`).
        if base == FCH_INDICE || !self.rangos.contains(&(base, cantidad)) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} puertos desde {:#x}: no son de este aparato", cantidad, base)));
        }
        let recurso = self.puertos.as_ref().ok_or_else(|| Fallo::no_soportado("conceder puertos sin su recurso"))?;
        crate::concesion::habilitar(recurso, base, cantidad)
    }

    fn indexado(&self, base: u16) -> Result<Box<dyn Indexado>, Fallo> {
        if base != FCH_INDICE || !self.rangos.contains(&(base, 2)) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el par índice/dato de {:#x} no es de este aparato", base)));
        }
        let recurso = self.puertos.as_ref().ok_or_else(|| Fallo::no_soportado("conceder puertos sin su recurso"))?;
        crate::concesion::indexado(recurso, base)
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo> {
        if largo != PAGINA || !self.paginas.contains(&base) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{:#x} bytes en {:#x}: no son de este aparato", largo, base)));
        }
        let recurso = self.memoria.as_ref().ok_or_else(|| Fallo::no_soportado("conceder memoria sin su recurso"))?;
        Memoria::fisica(recurso, base, largo).con("MemoriaFisica")
    }
}

fn copia(r: Option<&Recurso>) -> Option<Recurso> {
    r.and_then(|r| r.duplicar_igual().ok()).map(Recurso::desde_manija)
}

/// Uno publicado como `acpi-concedido` con esos textos.
fn publicar(
    placa: &Placa<'_>,
    nombre: &str,
    textos: &[&str],
    tablas: Vec<(String, Vec<u8>)>,
    concesion: Box<dyn Concesion>,
    hallados: &mut Vec<Hallado>,
    notas: &mut Vec<String>,
) {
    let Some(acpi) = copia(Some(placa.acpi)) else {
        notas.push(format!("{}: no se pudo duplicar el recurso del ACPI", nombre));
        return;
    };
    let conexion = AcpiConcedido { aparato: por_ruta(acpi, "\\_SB_"), tablas, concesion };
    hallados.push(Hallado {
        nombre: String::from(nombre),
        identidad: Identidad::otro(BUS, textos),
        aparato: AparatoModulo::Otro { bus: String::from(BUS), conexion: Box::new(conexion) },
        manija: None,
    });
}

fn rangos(placa: &Placa<'_>, rangos: Vec<(u16, u16)>, paginas: Vec<u64>) -> Box<dyn Concesion> {
    Box::new(DeRangos { puertos: copia(placa.puertos), memoria: copia(placa.memoria), rangos, paginas })
}

/// Un entero de `n` bytes en `t[en..]`.
fn campo(t: &[u8], en: usize, n: usize) -> Option<u64> {
    t.get(en..en.checked_add(n)?).map(|b| b.iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x)))
}

// --- Configuración PCI ----------------------------------------------------------------------------

/// La base de la ventana de configuración del segmento 0 (tabla MCFG).
fn base_config(acpi: &Recurso) -> Option<u64> {
    let t = acpi.acpi_tabla(b"MCFG", 0).ok()?;
    // Tras el encabezado y 8 bytes reservados, entradas de 16.
    t.get(44..)?.chunks_exact(16).find(|e| campo(e, 8, 2) == Some(0) && e[10] == 0).and_then(|e| campo(e, 0, 8))
}

/// La página de configuración de la función 00:`disp`.`funcion`, si existe.
struct Funcion {
    base: u64,
    registros: Registros,
}

impl Funcion {
    fn de(placa: &Placa<'_>, disp: u64, funcion: u64) -> Option<Funcion> {
        let base = base_config(placa.acpi)?.checked_add((disp << 15) | (funcion << 12))?;
        let memoria = Memoria::fisica(placa.memoria?, base, PAGINA).ok()?;
        let registros = Registros::desde(memoria, 0, PAGINA as usize).ok()?;
        (registros.leer32(0) != u32::MAX).then_some(Funcion { base, registros })
    }

    fn fabricante(&self) -> u16 {
        self.registros.leer32(0) as u16
    }

    fn aparato(&self) -> u16 {
        (self.registros.leer32(0) >> 16) as u16
    }

    fn leer(&self, en: usize) -> u32 {
        self.registros.leer32(en)
    }
}

// --- WDAT -----------------------------------------------------------------------------------------

/// Si la tabla WDAT existe y está habilitada, se publica y es el vigilante del
/// equipo: entonces no se ofrece el del chipset.
fn wdat(placa: &Placa<'_>, hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) -> bool {
    let Ok(t) = placa.acpi.acpi_tabla(b"WDAT", 0) else { return false };
    // Banderas (bit 0: habilitado) y número de entradas de 24 bytes desde 68.
    if t.get(60).is_none_or(|b| b & 1 == 0) {
        return false;
    }
    let cuantas = campo(&t, 64, 4).unwrap_or(0).min(256) as usize;
    let (mut puertos, mut paginas) = (Vec::new(), Vec::new());
    for e in t.get(68..).unwrap_or(&[]).chunks_exact(24).take(cuantas) {
        // Registro: espacio, ancho en bits, desplazamiento, ancho de acceso y dirección.
        let (espacio, acceso) = (e[4], e[7]);
        let Some(direccion) = campo(&e, 8, 8) else { continue };
        if !(1..=3).contains(&acceso) {
            continue;
        }
        match espacio {
            0 => paginas.push(direccion & !(PAGINA - 1)),
            1 => {
                if let Ok(p) = u16::try_from(direccion) {
                    puertos.push((p, 1u16 << (acceso - 1)));
                }
            }
            _ => {}
        }
    }
    let concesion = rangos(placa, puertos, paginas);
    publicar(placa, "vigilante-wdat", &["wdat"], alloc::vec![(String::from("WDAT"), t)], concesion, hallados, notas);
    true
}

// --- AMD ------------------------------------------------------------------------------------------

const FCH_INDICE: u16 = 0xcd6;
const FCH_MEMORIA: u64 = 0xfed8_0000;
const PERRO_EFCH: u64 = 0xfeb0_0000;

/// Cuatro registros seguidos de energía del FCH.
fn leer_pm(par: &dyn Indexado, desde: u8) -> Option<u32> {
    let mut v = 0u32;
    for i in 0..4u8 {
        v |= u32::from(par.leer(desde.wrapping_add(i)).ok()?) << (8 * i);
    }
    Some(v)
}

fn tco_amd(placa: &Placa<'_>, hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) {
    let Some(f) = Funcion::de(placa, 0x14, 0) else { return };
    let revision = f.leer(8) as u8;
    let forma = match (f.fabricante(), f.aparato()) {
        (0x1002, 0x4385) if revision < 0x40 => "sp5100",
        (0x1022 | 0x1d94, 0x790b) if revision >= 0x51 => "efch-mmio",
        (0x1022 | 0x1d94, 0x780b) if revision >= 0x41 => "efch",
        (0x1022 | 0x1d94, 0x790b) if revision >= 0x49 => "efch",
        (0x1002, 0x4385) | (0x1022 | 0x1d94, 0x780b | 0x790b) => "sb800",
        _ => return,
    };
    let mut puertos = Vec::new();
    let mut paginas = alloc::vec![FCH_MEMORIA];
    // Dónde está el vigilante, en las formas que lo dicen sus registros.
    let (mut base, mut otra) = (0u64, 0u64);
    if forma != "efch-mmio" {
        puertos.push((FCH_INDICE, 2));
    }
    if forma == "efch-mmio" || forma == "efch" {
        paginas.push(PERRO_EFCH);
    } else {
        let Some(recurso) = placa.puertos else { return };
        let indice = match crate::concesion::indexado(recurso, FCH_INDICE) {
            Ok(p) => p,
            Err(f) => {
                notas.push(format!("vigilante del FCH: {}", f));
                return;
            }
        };
        let (registro, mmio) = if forma == "sp5100" {
            // SBResource_MMIO, en la configuración del SMBus.
            (0x6c, Some(f.leer(0x9c)))
        } else {
            (0x48, leer_pm(&*indice, 0x24))
        };
        base = u64::from(leer_pm(&*indice, registro).unwrap_or(0) & !7);
        if let Some(v) = mmio.filter(|v| v & 3 == 1) {
            otra = u64::from(v & !0xfff) + 0xb00;
        }
        if forma == "sp5100" {
            // El bit de decodificación está en la configuración del SMBus.
            paginas.push(f.base);
        }
        for d in [base, otra] {
            if d != 0 && d < u64::from(u32::MAX - 0xfff) {
                paginas.push(d & !(PAGINA - 1));
            }
        }
    }
    let textos = [
        String::from("sp5100-tco"),
        format!("forma={}", forma),
        format!("base=0x{:x}", base),
        format!("otra=0x{:x}", otra),
        format!("config=0x{:x}", f.base),
    ];
    let textos: Vec<&str> = textos.iter().map(String::as_str).collect();
    let concesion = rangos(placa, puertos, paginas);
    publicar(placa, "vigilante-fch", &textos, Vec::new(), concesion, hallados, notas);
}

// --- Intel ----------------------------------------------------------------------------------------

/// Los SMBus cuyo TCO es el de la versión 6 (Sunrise Point en adelante).
/// Los SMBus desde Sunrise Point: el TCO de unos es el 4 y el de otros el 6.
const TCO4: [u16; 7] = [
    0xa123, 0x9d23, 0x19df, 0xa1a3, 0xa223, 0xa2a3, 0xa3a3,
];
const TCO6: [u16; 25] = [
    0x18df, 0x1bc9, 0xa323, 0x9da3, 0x34a3, 0x38a3, 0x02a3, 0x06a3, 0x4b23, 0xa0a3, 0x43a3, 0x4da3, 0x7aa3, 0x51a3, 0x54a3, 0x7a23, 0x7e22, 0xae22, 0x7f23, 0x7722, 0xe322, 0xe422, 0x4d22, 0x6e23, 0xd323,
];

/// La versión del TCO de un puente LPC, anterior a la 6.
fn version_lpc(aparato: u16) -> Option<u8> {
    Some(match aparato {
        0x2410 | 0x2420 | 0x2440 | 0x244c | 0x2450 | 0x2480 | 0x248c | 0x24c0 | 0x24cc | 0x24d0 | 0x25a1 => 1,
        0x0f1c | 0x1f38..=0x1f3b | 0x229c | 0x2b9c => 3,
        0x1c41..=0x1c5f
        | 0x1d40
        | 0x1d41
        | 0x1e40..=0x1e5f
        | 0x2310
        | 0x2390
        | 0x2640..=0x2642
        | 0x2670..=0x267f
        | 0x27b0
        | 0x27b8
        | 0x27b9
        | 0x27bc
        | 0x27bd
        | 0x2810..=0x2812
        | 0x2814
        | 0x2815
        | 0x2912
        | 0x2914
        | 0x2916..=0x2919
        | 0x3a14
        | 0x3a16
        | 0x3a18
        | 0x3a1a
        | 0x3b00..=0x3b03
        | 0x3b06..=0x3b0b
        | 0x3b0d
        | 0x3b0f
        | 0x3b12
        | 0x3b14
        | 0x3b16
        | 0x5031
        | 0x8c40..=0x8c5f
        | 0x8cc1..=0x8cc4
        | 0x8cc6
        | 0x8d40..=0x8d5f
        | 0x9c40..=0x9c47
        | 0x9cc1..=0x9cc3
        | 0x9cc5..=0x9cc7
        | 0x9cc9
        | 0xa1c1..=0xa1c7
        | 0xa242
        | 0xa243 => 2,
        _ => return None,
    })
}

/// La base de la banda lateral (`SBREG_BAR`) del puente P2SB (00:1f.1). El
/// firmware lo esconde: se muestra un momento y se vuelve a esconder.
fn banda_lateral(placa: &Placa<'_>) -> Option<u64> {
    let base = base_config(placa.acpi)?.checked_add((0x1f << 15) | (1 << 12))?;
    let memoria = Memoria::fisica(placa.memoria?, base, PAGINA).ok()?;
    let r = Registros::desde(memoria, 0, PAGINA as usize).ok()?;
    // P2SBC: el bit 8 lo esconde.
    let escondido = r.leer32(0) == u32::MAX;
    if escondido {
        r.escribir32(0xe0, 0);
    }
    let (bajo, alto) = (r.leer32(0x10), r.leer32(0x14));
    if escondido {
        r.escribir32(0xe0, 0x100);
    }
    let bar = u64::from(alto) << 32 | u64::from(bajo & !0xf);
    (bajo != u32::MAX && bar != 0).then_some(bar)
}

/// El TCO de Apollo Lake: cuelga del controlador de energía que el ACPI llama
/// INT34D2, con los puertos en su base del ACPI y NO_REBOOT en su GCR.
fn tco_apollo(placa: &Placa<'_>, hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) -> bool {
    let Ok(lista) = AparatoNucleo::enumerar(placa.acpi) else { return false };
    let Some(info) = lista.iter().find(|i| i.hid() == "INT34D2") else { return false };
    let Ok(aparato) = AparatoNucleo::abrir(placa.acpi, info) else { return false };
    let local = Local::nuevo(aparato, None, Arc::new(SinGpio));
    let Ok(recursos) = local.recursos() else { return false };
    let puertos = recursos.iter().find_map(|r| match *r {
        RecursoDe::Puertos { base, .. } => Some(base),
        _ => None,
    });
    let memoria = recursos.iter().find_map(|r| match *r {
        RecursoDe::Memoria { base, .. } => Some(base),
        _ => None,
    });
    let (Some(pm), Some(ipc)) = (puertos, memoria) else {
        notas.push(String::from("vigilante TCO: INT34D2 sin sus puertos o su memoria"));
        return true;
    };
    // El GCR está 4 KiB detrás del IPC; NO_REBOOT en su registro 0x08.
    let no_reinicio = ipc.saturating_add(0x1008);
    let base = pm.saturating_add(0x60);
    publicar_tco(placa, 5, base, pm.saturating_add(0x40), no_reinicio, hallados, notas);
    true
}

/// Uno de las versiones 1 a 5.
fn publicar_tco(
    placa: &Placa<'_>,
    version: u8,
    base: u16,
    smi: u16,
    no_reinicio: u64,
    hallados: &mut Vec<Hallado>,
    notas: &mut Vec<String>,
) {
    let mut puertos = alloc::vec![(base, 0x20)];
    if version == 1 {
        // El SMI del TCO (SMI_EN), que en la primera versión hay que apagar.
        puertos.push((smi, 4));
    }
    let textos = [
        String::from("itco"),
        format!("version={}", version),
        format!("tcobase=0x{:x}", base),
        format!("noreinicio=0x{:x}", no_reinicio),
        format!("smi=0x{:x}", smi),
    ];
    let textos: Vec<&str> = textos.iter().map(String::as_str).collect();
    let concesion = rangos(placa, puertos, alloc::vec![no_reinicio & !(PAGINA - 1)]);
    publicar(placa, "vigilante-tco", &textos, Vec::new(), concesion, hallados, notas);
}

fn tco_intel(placa: &Placa<'_>, hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) {
    if tco_apollo(placa, hallados, notas) {
        return;
    }
    // Desde Sunrise Point: la base está en la configuración del SMBus (00:1f.4).
    if let Some(s) = Funcion::de(placa, 0x1f, 4)
        && s.fabricante() == 0x8086
        && (TCO4.contains(&s.aparato()) || TCO6.contains(&s.aparato()))
    {
        let base = (s.leer(0x50) & 0xffe0) as u16;
        if s.leer(0x54) & 0x100 == 0 || base == 0 {
            notas.push(String::from("vigilante TCO: el firmware no puso su base"));
            return;
        }
        if TCO4.contains(&s.aparato()) {
            let Some(banda) = banda_lateral(placa) else {
                notas.push(String::from("vigilante TCO: no se halló la banda lateral (P2SB)"));
                return;
            };
            // SMBCTRL, que en Denverton está en otro puerto de la banda.
            let en = if s.aparato() == 0x19df { 0xcf_000c } else { 0xc6_000c };
            publicar_tco(placa, 4, base, 0, banda.saturating_add(en), hallados, notas);
            return;
        }
        let textos = [String::from("itco-v6"), format!("tcobase=0x{:x}", base)];
        let textos: Vec<&str> = textos.iter().map(String::as_str).collect();
        let concesion = rangos(placa, alloc::vec![(base, 0x20)], Vec::new());
        publicar(placa, "vigilante-tco", &textos, Vec::new(), concesion, hallados, notas);
        return;
    }
    // Antes: la base del ACPI del puente LPC (00:1f.0).
    let Some(l) = Funcion::de(placa, 0x1f, 0).filter(|l| l.fabricante() == 0x8086) else { return };
    let Some(version) = version_lpc(l.aparato()) else { return };
    let pm = (l.leer(0x40) & 0xff80) as u16;
    let decodifica = if version == 3 { l.leer(0x40) & 0x2 != 0 } else { l.leer(0x44) & 0x80 != 0 };
    if pm == 0 || !decodifica {
        notas.push(String::from("vigilante TCO: el firmware no puso la base de energía del puente"));
        return;
    }
    // Dónde está el bit que impide reiniciar: en la configuración (v1), en GCS
    // (v2) o en el controlador de energía (v3).
    let no_reinicio = match version {
        1 => l.base + 0xd4,
        2 => match l.leer(0xf0) {
            v if v & 1 != 0 => u64::from(v & 0xffff_c000) + 0x3410,
            _ => return,
        },
        _ => match l.leer(0x44) {
            v if v & 2 != 0 => u64::from(v & 0xffff_fe00) + 8,
            _ => return,
        },
    };
    publicar_tco(placa, version, pm.saturating_add(0x60), pm.saturating_add(0x30), no_reinicio, hallados, notas);
}

// --- BMC por SMBIOS -------------------------------------------------------------------------------

/// Dónde empieza la tabla SMBIOS y cuánto mide, por el punto de entrada de la
/// zona de la BIOS (0xF0000 a 0xFFFFF).
fn entrada_smbios(memoria: &Recurso) -> Option<(u64, u64)> {
    let zona = Memoria::fisica(memoria, 0xf_0000, 0x1_0000).ok()?;
    let r = Registros::desde(zona, 0, 0x1_0000).ok()?;
    for en in (0..0x1_0000 - 32).step_by(16) {
        let mut b = [0u8; 32];
        for (i, v) in b.iter_mut().enumerate() {
            *v = r.leer8(en + i);
        }
        let largo = usize::from(b[if b.starts_with(b"_SM3_") { 6 } else { 5 }]);
        let suma = |n: usize| b.get(..n).is_some_and(|s| s.iter().fold(0u8, |a, &x| a.wrapping_add(x)) == 0);
        if b.starts_with(b"_SM3_") && (24..=32).contains(&largo) && suma(largo) {
            return Some((campo(&b, 16, 8)?, campo(&b, 12, 4)?));
        }
        if b.starts_with(b"_SM_") && (30..=32).contains(&largo) && suma(largo) {
            return Some((campo(&b, 24, 4)?, campo(&b, 22, 2)?));
        }
    }
    None
}

/// La primera estructura de tipo 38 (interfaz de IPMI).
fn tipo38(tabla: &[u8]) -> Option<&[u8]> {
    let mut en = 0;
    while let Some(&[tipo, largo]) = tabla.get(en..en + 2) {
        let largo = usize::from(largo);
        if largo < 4 || tipo == 127 {
            return None;
        }
        let estructura = tabla.get(en..en + largo)?;
        if tipo == 38 {
            return Some(estructura);
        }
        // Tras la parte fija van las cadenas, hasta dos ceros.
        en += largo;
        while tabla.get(en..en + 2)? != [0, 0] {
            en += 1;
        }
        en += 2;
    }
    None
}

/// Las estructuras SMBIOS: las que guardó el núcleo (`EquipoSmbios`), que es lo
/// único que hay en un equipo solo UEFI; si no las da, las de la zona de la BIOS.
fn estructuras(acpi: Option<&Recurso>, memoria: Option<&Recurso>) -> Option<Vec<u8>> {
    if let Some(Ok(t)) = acpi.map(Recurso::smbios) {
        return Some(t);
    }
    let memoria = memoria?;
    let (donde, largo) = entrada_smbios(memoria)?;
    let largo = largo.min(0x1_0000);
    let desde = donde & !(PAGINA - 1);
    let cuanto = (donde - desde).checked_add(largo)?.checked_next_multiple_of(PAGINA)?;
    let r = Memoria::fisica(memoria, desde, cuanto).ok().and_then(|m| Registros::desde(m, (donde - desde) as usize, largo as usize).ok())?;
    Some((0..largo as usize).map(|i| r.leer8(i)).collect())
}

/// La tabla del tipo 38, si el equipo la tiene.
fn interfaz_ipmi(acpi: Option<&Recurso>, memoria: Option<&Recurso>) -> Option<Vec<u8>> {
    let tabla = estructuras(acpi, memoria)?;
    tipo38(&tabla).filter(|e| e.len() >= 0x10).map(Vec::from)
}

/// La dirección en el SMBus de un BMC por SSIF que SMBIOS declare.
pub(crate) fn bmc_ssif(acpi: Option<&Recurso>, memoria: Option<&Recurso>) -> Option<u16> {
    let e = interfaz_ipmi(acpi, memoria).filter(|e| e[4] == 4)?;
    // En el byte de la base; hay equipos que la ponen en el de la dirección esclava.
    let direccion = if e[8] >> 1 != 0 { e[8] >> 1 } else { e[6] >> 1 };
    (direccion != 0).then_some(u16::from(direccion))
}

fn bmc(placa: &Placa<'_>, hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) {
    let Some(e) = interfaz_ipmi(Some(placa.acpi), placa.memoria) else { return };
    let interfaz = e[4];
    let Some(mut base) = campo(&e, 8, 8).filter(|b| *b != 0) else { return };
    // La 4 (SSIF) la publica el servicio en el SMBus (`hijos`).
    if !(1..=3).contains(&interfaz) {
        return;
    }
    // El bit 0 de la dirección dice si son puertos; el bit 4 del modificador, su
    // bit bajo; los bits 6-7, la separación de registros.
    let en_puertos = base & 1 != 0;
    base &= !1;
    let modificador = e.get(0x10).copied().unwrap_or(0);
    base |= u64::from((modificador >> 4) & 1);
    let paso: u16 = match modificador >> 6 {
        0 => 1,
        1 => 4,
        2 => 16,
        _ => return,
    };
    // BT usa tres registros; KCS, dos; SMIC, tres.
    let registros = if interfaz == 1 { 2 } else { 3 };
    let ancho = (registros - 1) * paso + 1;
    let (mut puertos, mut paginas) = (Vec::new(), Vec::new());
    if en_puertos {
        let Ok(p) = u16::try_from(base) else { return };
        puertos.push((p, ancho));
    } else {
        paginas.push(base & !(PAGINA - 1));
    }
    let textos = [
        String::from("smbios-ipmi"),
        format!("interfaz={}", interfaz),
        format!("base=0x{:x}", base),
        format!("paso={}", paso),
        String::from(if en_puertos { "puertos" } else { "memoria" }),
    ];
    let textos: Vec<&str> = textos.iter().map(String::as_str).collect();
    let concesion = rangos(placa, puertos, paginas);
    publicar(placa, "bmc", &textos, Vec::new(), concesion, hallados, notas);
}

// --- Temperatura de Intel -------------------------------------------------------------------------

struct DelNucleo;

impl Termometro for DelNucleo {
    fn medir(&self) -> Result<i32, Fallo> {
        nv::energia::temperatura_mc().con("temperatura del procesador (EnergiaMediciones)")
    }

    fn nucleos(&self) -> Vec<(u32, i32)> {
        // La primera CPU que no está termina la lista.
        (0..256)
            .map_while(|cpu| nv::energia::medicion(cpu).ok().map(|m| (cpu, m.nucleo_mc)))
            .filter(|&(_, mc)| mc != i32::MIN)
            .collect()
    }

    fn energia_uj(&self) -> Result<[Option<u64>; 5], Fallo> {
        let m = nv::energia::medicion(0).con("energía del procesador (EnergiaMediciones)")?;
        let mut v = [None; 5];
        for (n, (destino, uj)) in v.iter_mut().zip(m.energia_uj).enumerate() {
            *destino = (m.dominios & 1 << n != 0).then_some(uj);
        }
        Ok(v)
    }
}

/// En Intel la temperatura sale de un MSR que lee el núcleo. En AMD la toma el
/// módulo del complejo raíz.
fn temperatura(hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) {
    // «GenuineIntel»: su primer registro.
    if core::arch::x86_64::__cpuid(0).ebx != 0x756e_6547 {
        return;
    }
    if let Err(f) = DelNucleo.medir() {
        notas.push(format!("sin temperatura del procesador: {}", f));
        return;
    }
    let conexion = TemperaturaNucleo(Box::new(DelNucleo));
    hallados.push(Hallado {
        nombre: String::from("procesador"),
        identidad: Identidad::otro("temperatura-nucleo", &["procesador"]),
        aparato: AparatoModulo::Otro { bus: String::from("temperatura-nucleo"), conexion: Box::new(conexion) },
        manija: None,
    });
}

// --- Todo -----------------------------------------------------------------------------------------

/// Las tablas DSDT y SSDT enteras.
fn tablas_aml(acpi: &Recurso) -> Vec<(String, Vec<u8>)> {
    let mut tablas = Vec::new();
    if let Ok(t) = acpi.acpi_tabla(b"DSDT", 0) {
        tablas.push((String::from("DSDT"), t));
    }
    for i in 0..256 {
        let Ok(t) = acpi.acpi_tabla(b"SSDT", i) else { break };
        tablas.push((String::from("SSDT"), t));
    }
    tablas
}

pub fn buscar(placa: &Placa<'_>, notas: &mut Vec<String>) -> Vec<Hallado> {
    let mut hallados = Vec::new();
    if let Some(puertos) = placa.puertos {
        let chips = comun_superio::buscar(puertos, notas);
        if !chips.is_empty() {
            let tablas = tablas_aml(placa.acpi);
            for (n, h) in chips.into_iter().enumerate() {
                let nombre = format!("superio{}", n);
                publicar(placa, &nombre, &[h.texto], tablas.clone(), h.concesion, &mut hallados, notas);
            }
        }
    }
    if !wdat(placa, &mut hallados, notas) {
        tco_amd(placa, &mut hallados, notas);
        tco_intel(placa, &mut hallados, notas);
    }
    if !placa.hay_bmc {
        bmc(placa, &mut hallados, notas);
    }
    temperatura(&mut hallados, notas);
    hallados
}
