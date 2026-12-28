//! Lo que el firmware del equipo dice de sus tarjetas Wi-Fi fuera del ACPI: las
//! variables de UEFI con que el fabricante fija sus límites de potencia, y qué
//! equipo es.
//!
//! El servicio no tiene el recurso de las variables de UEFI, que permite leer y
//! escribir todas. Quien lo lanza lee solo las de `VARIABLES` (`reunir`) y se las
//! pasa como un archivo más de su mensaje inicial, `ARCHIVO`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use administrador::EntradaAparato;
use controlador::buses::concesion::VariableEquipo;
use controlador::fallo::{Con, Fallo};
use controlador::smbios::{self, Equipo};
use entorno::codec::{Escritor, Lector};
use nv::interfaz::GuidEfi;
use nv::{Error, Memoria, Recurso};
use biblioteca as nv;

/// Con qué nombre va en el mensaje inicial (`papel::PROGRAMA`).
pub const ARCHIVO: &str = "wifi-del-equipo";

const INTEL: u16 = 0x8086;
/// Las del wifi de Intel, y la que dice si esas están bajo llave.
const DE_INTEL: GuidEfi = GuidEfi::nuevo(0x92da_af2f, 0xc02b, 0x455b, [0xb2, 0xec, 0xf5, 0xa3, 0x59, 0x4f, 0x4a, 0xea]);
const LLAVE_INTEL: GuidEfi = GuidEfi::nuevo(0x6c5b_ed75, 0x0ee8, 0x4d45, [0x98, 0x0b, 0x4d, 0x81, 0x31, 0xba, 0x84, 0xb5]);

const VARIABLES: [(&str, &GuidEfi); 18] = [
    ("UefiCnvCommonGLUI", &LLAVE_INTEL),
    ("UefiCnvWlanWRDS", &DE_INTEL),
    ("UefiCnvWlanEWRD", &DE_INTEL),
    ("UefiCnvWlanWSSS", &DE_INTEL),
    ("UefiCnvWlanEWSS", &DE_INTEL),
    ("UefiCnvWlanWGDS", &DE_INTEL),
    ("UefiCnvWlanPPAG", &DE_INTEL),
    ("UefiCnvWlanWTAS", &DE_INTEL),
    ("UefiCnvWlanSPLC", &DE_INTEL),
    ("UefiCnvWlanWRDD", &DE_INTEL),
    ("UefiCnvWlanGeneralCfg", &DE_INTEL),
    ("UefiCnvWlanWBEM", &DE_INTEL),
    ("UefiCnvWlanPuncturing", &DE_INTEL),
    ("UefiCnvWlanSarGeoOffsetMapping", &DE_INTEL),
    ("CnvUefiWlanUATS", &DE_INTEL),
    ("CnvUefiWlanUNEB", &DE_INTEL),
    ("WPFC", &DE_INTEL),
    ("UefiCnvWlanReducedPower", &DE_INTEL),
];

/// Si en la lista hay una tarjeta cuyo fabricante usa estas variables: en las
/// demás máquinas no se piden variables al firmware.
pub fn hace_falta(lista: &[EntradaAparato]) -> bool {
    lista.iter().any(|e| e.fabricante == INTEL && (e.clase, e.subclase) == (0x02, 0x80))
}

/// Lee lo que hay. `efi` es el recurso de las variables y `acpi` el del SMBIOS; lo
/// que falle queda anotado adentro y lo cuenta la tarjeta. El equipo se lee
/// siempre (con su nombre se eligen archivos de firmware); las variables, solo si
/// `con_variables` (`hace_falta`).
pub fn reunir(efi: Result<Recurso, Error>, acpi: Result<Recurso, Error>, con_variables: bool) -> Result<Memoria, Error> {
    let mut e = Escritor(Vec::new());
    match acpi.and_then(|r| r.smbios()) {
        Ok(tabla) => {
            let q = smbios::leer(&tabla);
            e.u32(1).texto(&q.fabricante).texto(&q.placa_fabricante).texto(&q.producto);
        }
        Err(x) => {
            e.u32(0).texto(&format!("leer qué equipo es (SMBIOS): {} ({:?})", x.nombre(), x));
        }
    }
    let variables: &[(&str, &GuidEfi)] = if con_variables { &VARIABLES } else { &[] };
    e.u32(variables.len() as u32);
    for &(nombre, guid) in variables {
        e.texto(nombre);
        let leida = match &efi {
            Ok(r) => r.variable_efi_leer(nombre, guid).map(|(d, _)| d),
            Err(x) => Err(*x),
        };
        match leida {
            Ok(d) => e.u32(1).trozo(&d),
            // Sin UEFI tampoco hay variables.
            Err(Error::NoEncontrado | Error::NoSoportado) => e.u32(0),
            Err(x) => e.u32(2).texto(&format!("{} ({:?})", x.nombre(), x)),
        };
    }
    let todo = Escritor(Vec::with_capacity(e.0.len() + 4)).trozo(&e.0).0.clone();
    let m = Memoria::crear(todo.len() as u64)?;
    m.escribir(0, &todo)?;
    Ok(m)
}

/// Lo que reunió quien lanzó el servicio.
#[derive(Clone, Debug, Default)]
pub struct DelEquipo {
    pub equipo: Equipo,
    pub variables: Vec<(String, VariableEquipo)>,
    pub fallos: Vec<String>,
}

impl DelEquipo {
    /// Sin el archivo no se sabe nada, y así queda dicho.
    pub fn leer(m: Option<&Memoria>) -> DelEquipo {
        let Some(m) = m else {
            return DelEquipo { fallos: vec![String::from("quien lanzó el servicio no le dio las variables de UEFI")], ..DelEquipo::default() };
        };
        DelEquipo::entender(m).unwrap_or_else(|f| DelEquipo { fallos: vec![format!("las variables de UEFI: {}", f)], ..DelEquipo::default() })
    }

    fn entender(m: &Memoria) -> Result<DelEquipo, Fallo> {
        let tamano = m.tamano().con("MemoriaTamano")?;
        let mut cuatro = [0u8; 4];
        m.leer(0, &mut cuatro).con("MemoriaLeer")?;
        let largo = u32::from_le_bytes(cuatro);
        if u64::from(largo) + 4 > tamano {
            return Err(Fallo::protocolo("dicen ser más de lo que cabe"));
        }
        let mut todo = vec![0u8; largo as usize];
        m.leer(4, &mut todo).con("MemoriaLeer")?;
        DelEquipo::de_bytes(&todo).con("están mal formadas")
    }

    fn de_bytes(d: &[u8]) -> Result<DelEquipo, Error> {
        let mut l = Lector(d);
        let mut q = DelEquipo::default();
        if l.u32()? == 1 {
            q.equipo.fabricante = l.texto()?;
            q.equipo.placa_fabricante = l.texto()?;
            q.equipo.producto = l.texto()?;
        } else {
            q.fallos.push(l.texto()?);
        }
        for _ in 0..l.u32()? {
            let nombre = l.texto()?;
            let v = match l.u32()? {
                0 => VariableEquipo::Falta,
                1 => VariableEquipo::Datos(l.trozo()?.to_vec()),
                _ => VariableEquipo::Fallo(l.texto()?),
            };
            q.variables.push((nombre, v));
        }
        Ok(q)
    }
}
