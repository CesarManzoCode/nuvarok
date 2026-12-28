//! Las particiones de una cinta: la página de modo 0x11 dice cuántas hay y de
//! qué tamaño, y con ella se corta de nuevo. Cortar borra la cinta entera. Ver
//! I-129.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::{Ejecutor, cdb, ssc};

use crate::{Cinta, PLAZO_BORRAR_MS, enviar, ordenar, preguntar};

const PAGINA: u8 = 0x11;
/// Lo que va antes de los tamaños.
const FIJO: usize = 8;
/// Las opciones: con los tamaños dados (IDP), en megabytes o en potencias de diez,
/// y si después hace falta dar formato (POFM).
const IDP: u8 = 0x20;
const EN_MEGAS: u8 = 0x10;
const EN_POTENCIAS: u8 = 0x18;
const POFM: u8 = 0x04;
/// La partición que se queda con lo que sobre.
const RESTO: u16 = 0xffff;
const MEGA: u64 = 1_000_000;
const GIGA: u64 = 1_000_000_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Particiones {
    pub hay: u16,
    pub maximo: u16,
    /// Bytes de cada una; `None` si la unidad no lo dice o es «lo que quede».
    pub tamanos: Vec<Option<u64>>,
}

/// Los tamaños como los pide la página: las marcas de unidad, el exponente y las
/// cuentas. `prefiere_potencias`: la unidad los da así.
fn cuentas(tamanos: &[Option<u64>], prefiere_potencias: bool) -> Result<(u8, u8, Vec<u16>), FalloOrden> {
    let dichos = || tamanos.iter().flatten();
    let en = |unidad: u64| {
        let una = |t: &Option<u64>| match t {
            None => Some(RESTO),
            Some(b) if *b != 0 && b % unidad == 0 => u16::try_from(b / unidad).ok().filter(|n| *n != RESTO),
            Some(_) => None,
        };
        tamanos.iter().map(una).collect::<Option<Vec<u16>>>()
    };
    let (megas, gigas) = (en(MEGA), en(GIGA));
    match (megas, gigas) {
        (_, Some(g)) if prefiere_potencias && dichos().next().is_some() => Ok((EN_POTENCIAS, 9, g)),
        (Some(m), _) => Ok((EN_MEGAS, 0, m)),
        (None, Some(g)) => Ok((EN_POTENCIAS, 9, g)),
        (None, None) => Err(FalloOrden::nuevo(
            ClaseFallo::Argumento,
            "los tamaños van en megabytes enteros hasta 65534, o en gigabytes enteros si alguno es mayor",
        )),
    }
}

impl<E: Ejecutor> Cinta<E> {
    fn pagina_particiones(&mut self) -> Result<Vec<u8>, FalloOrden> {
        let b = preguntar(&mut self.ej, "página de particiones", &cdb::modo6(PAGINA, 0, cdb::Valores::Actuales, true, 0xff), 0xff)?;
        let desde = 4 + b.get(3).map_or(0, |d| usize::from(*d));
        let p = b.get(desde..).filter(|p| p.len() >= FIJO && p[0] & 0x3f == PAGINA).ok_or_else(|| FalloOrden::no_soportado("partir la cinta"))?;
        let largo = (2 + usize::from(p[1])).clamp(FIJO, p.len());
        Ok(p[..largo].to_vec())
    }

    pub fn particiones(&mut self) -> Result<Particiones, FalloOrden> {
        let p = self.pagina_particiones()?;
        let (maximo, hay) = (u16::from(p[2]) + 1, u16::from(p[3]) + 1);
        let unidad = match p[4] & EN_POTENCIAS {
            0 => 1,
            0x08 => 1000,
            EN_MEGAS => MEGA,
            _ => 10u64.checked_pow(u32::from(p[6] & 0xf)).unwrap_or(0),
        };
        let tamanos = (0..usize::from(hay))
            .map(|i| {
                let d = FIJO + 2 * i;
                let n = p.get(d..d + 2).map(|x| u16::from_be_bytes([x[0], x[1]]))?;
                (n != RESTO && n != 0).then(|| u64::from(n).checked_mul(unidad)).flatten()
            })
            .collect();
        Ok(Particiones { hay, maximo, tamanos })
    }

    /// Corta la cinta en `tamanos.len()` particiones, en bytes; `None`, a lo más
    /// en una, se queda con lo que sobre. Borra todo, y termina en el comienzo.
    pub fn particionar(&mut self, tamanos: &[Option<u64>]) -> Result<(), FalloOrden> {
        let argumento = |t: &str| FalloOrden::nuevo(ClaseFallo::Argumento, t);
        if tamanos.is_empty() || tamanos.iter().filter(|t| t.is_none()).count() > 1 {
            return Err(argumento("hace falta al menos una partición, y solo una se queda con el resto"));
        }
        // Una sola siempre es la cinta entera.
        if let [Some(_)] = tamanos {
            return Err(argumento("una partición sola ocupa toda la cinta: va como «resto»"));
        }
        if self.protegida()? {
            return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "la cinta está protegida contra escritura"));
        }
        let mut p = self.pagina_particiones()?;
        let mas = tamanos.len() - 1;
        if mas > usize::from(p[2]) {
            return Err(argumento(&format!("la unidad admite {} particiones en esta cinta", u16::from(p[2]) + 1)));
        }
        let con_formato = p[4] & POFM != 0;
        // Solo se corta desde el comienzo de la primera.
        if self.posicion()?.particion != 0 {
            self.ir(0, Some(0))?;
        }
        self.rebobinar()?;
        if mas == 0 && con_formato {
            return ordenar(&mut self.ej, "dejando la cinta en una partición", &ssc::formatear(false), PLAZO_BORRAR_MS);
        }
        let caben = (p.len() - FIJO) / 2;
        // Las que piden formato aceptan los que hagan falta; las demás, los que traen.
        let lugares = if con_formato { tamanos.len() } else { caben };
        if mas != 0 && lugares < tamanos.len() {
            return Err(FalloOrden::no_soportado("dar el tamaño de cada partición en esta unidad"));
        }
        let (unidad, exponente, mut n) = cuentas(tamanos, p[4] & EN_POTENCIAS == EN_POTENCIAS)?;
        if mas == 0 {
            n.clear();
        }
        n.resize(lugares, 0);
        p.truncate(FIJO);
        p[0] = PAGINA;
        p[1] = (FIJO - 2 + 2 * lugares).min(0xff) as u8;
        p[3] = mas as u8;
        p[4] = IDP | unidad | p[4] & 0x07;
        p[6] = exponente;
        p[7] = 0;
        p.extend(n.iter().flat_map(|x| x.to_be_bytes()));
        let cabecera = self.modo_cabecera()?;
        let mut lista = vec![0, 0, (cabecera[2] & 0x0f) | 0x10, 0];
        lista.extend_from_slice(&p);
        let c = cdb::fijar_modo6(false, u8::try_from(lista.len()).map_err(|_| argumento("son demasiadas particiones"))?);
        if con_formato {
            enviar(&mut self.ej, "fijando las particiones", &c, &lista)?;
            ordenar(&mut self.ej, "partiendo la cinta", &ssc::formatear(true), PLAZO_BORRAR_MS)?;
        } else {
            // Estas cortan la cinta en la misma orden, y tardan.
            crate::enviar_con_plazo(&mut self.ej, "partiendo la cinta", &c, &lista, PLAZO_BORRAR_MS)?;
        }
        // Que haya quedado como se pidió.
        let quedo = self.particiones()?.hay;
        if usize::from(quedo) != tamanos.len() {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la unidad dice que la cinta quedó con {} particiones y se pidieron {}", quedo, tamanos.len())));
        }
        self.rebobinar()
    }
}
