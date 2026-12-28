//! Los metadatos de Intel RST (IMSM). El bloque principal está en el penúltimo
//! bloque del disco y lo que no cabe, justo antes. Todo en little endian; los
//! sectores, en bloques del disco.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use super::{Campos, Formato, Metadatos, Paso, Plaza, Puesto, Salud, Situacion, Volumen, azar, leer, mal, poner, poner32};
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

const FIRMA: &[u8] = b"Intel Raid ISM Cfg Sig. ";
const MAXIMO_BLOQUES: usize = 2210;
const CABECERA: usize = 0xd8;
const LARGO_DISCO: usize = 48;
const LARGO_SERIE: usize = 16;
/// Dentro de un volumen, dónde empieza su primer mapa; y en el mapa, su tabla.
const MAPA: usize = 112;
const TABLA: usize = 48;

const ATRIBUTO_DISCO_2TB: u32 = 0x0400_0000;
/// Suma, 2 TB, RAID 0, 1, 10 y 5, franjas grandes, RAID 10 ampliado, bloques
/// malos y el bit que no quiere decir nada. Lo demás (CnG, caché en NVM, RAID 1E)
/// cambia dónde están los datos.
const ATRIBUTOS: u32 = 0x8000_0000 | 0x2000_0000 | ATRIBUTO_DISCO_2TB | 0x0800_0000 | 0x4000_0000 | 0xd7;

const ATRIBUTO_MALOS: u32 = 0x0800_0000;

/// Estados de un disco: repuesto, miembro, falló.
const DISCO_REPUESTO: u32 = 1;
const DISCO_MIEMBRO: u32 = 2;
const DISCO_FALLIDO: u32 = 4;
const DISCO_AUSENTE: u32 = u32::MAX;
/// Estados de un mapa.
const MAPA_NORMAL: u8 = 0;
const MAPA_SIN_INICIAR: u8 = 1;
const MAPA_DEGRADADO: u8 = 2;
const MAPA_PERDIDO: u8 = 3;
/// Qué se está haciendo con un volumen.
const MIGRA_INICIA: u8 = 0;
const MIGRA_REHACE: u8 = 1;
const MIGRA_COMPRUEBA: u8 = 2;
const MIGRA_FORMA: u8 = 3;
const MIGRA_ESTADO: u8 = 4;
const MIGRA_REPARA: u8 = 5;
const SUCIO: u8 = 1;
const EN_RECONSTRUCCION: u32 = 1 << 24;
const INDICE: u32 = 0x00ff_ffff;
const NINGUNO: u8 = 0xff;
/// Cómo se cubre el hueco de escritura de un RAID 5: diario en los propios discos
/// (de uno o de varios registros), en otro disco, y registro de regiones sucias.
const DIARIO_PROPIO: [u8; 2] = [1, 3];
const DIARIO_APARTE: [u8; 2] = [2, 4];
const CON_REGISTRO: u8 = 6;
/// Tras los datos de cada volumen hay 1 MiB para ese diario o, 8 KiB más allá, para
/// el registro.
const AREA_DIARIO: u64 = 2048;
const AREA_REGISTRO: u64 = 16;
/// Lo menos que se reserva al final de un disco que entra de repuesto.
const RESERVA: u64 = MAXIMO_BLOQUES as u64 + 2048;
/// Lo más que caben en la lista de malos, y bloques que cubre cada entrada.
const MAXIMO_MALOS: usize = 254;
const MALOS_POR_ENTRADA: u64 = 256;
const FIRMA_MALOS: u32 = 0xabad_b10c;

pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<bool, ErrorRaid> {
    let unidad = ap.tamano_bloque() / 512;
    let Some(en) = ancla(ap) else { return Ok(false) };
    Ok(leer(ap, 0, en, unidad)?.starts_with(FIRMA))
}

pub fn claves<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<Vec<Vec<u8>>, ErrorRaid> {
    let b = cargar(ap, 0)?;
    Ok(if Campos(&b).u8(0x39) == 0 { Vec::new() } else { alloc::vec![origen(&b).to_le_bytes().to_vec()] })
}

fn ancla<D: AparatoBloques + ?Sized>(ap: &D) -> Option<u64> {
    sbq::sectores(ap).checked_sub(2 * (ap.tamano_bloque() as u64 / 512))
}

/// La imagen entera, comprobada.
fn cargar<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize) -> Result<Vec<u8>, ErrorRaid> {
    let bs = ap.tamano_bloque();
    let en = ancla(ap).ok_or_else(|| mal(disco, String::from("el disco es muy chico")))?;
    let mut imagen = leer(ap, disco, en, bs / 512)?;
    let largo = Campos(&imagen).u32(0x24) as usize;
    if largo < CABECERA + LARGO_DISCO || largo > MAXIMO_BLOQUES * bs || largo % 4 != 0 {
        return Err(mal(disco, format!("los metadatos de Intel dicen medir {} bytes", largo)));
    }
    let resto = largo.div_ceil(bs) - 1;
    if resto > 0 {
        let sectores = resto * (bs / 512);
        let desde = en.checked_sub(sectores as u64).ok_or_else(|| mal(disco, String::from("los metadatos no caben en el disco")))?;
        imagen.extend(leer(ap, disco, desde, sectores)?);
    }
    imagen.truncate(largo);
    let c = Campos(&imagen);
    let suma = (0..largo / 4).fold(0u32, |s, i| s.wrapping_add(c.u32(i * 4))).wrapping_sub(c.u32(0x20));
    if suma != c.u32(0x20) {
        return Err(mal(disco, format!("la suma de los metadatos de Intel es {:#010x} y dicen {:#010x}", suma, c.u32(0x20))));
    }
    Ok(imagen)
}

/// Como la guarda el firmware: sin espacios, con `;` en vez de `:`, y los últimos
/// dieciséis.
fn serie_guardada(serie: &str) -> [u8; LARGO_SERIE] {
    let limpia: Vec<u8> = serie.bytes().filter(|b| (0x21..0x7f).contains(b)).map(|b| if b == b':' { b';' } else { b }).collect();
    let cola = &limpia[limpia.len().saturating_sub(LARGO_SERIE)..];
    let mut s = [0u8; LARGO_SERIE];
    s[..cola.len()].copy_from_slice(cola);
    s
}

/// Un volumen de la imagen: su parte fija y sus mapas. El segundo mapa solo está
/// mientras se sincroniza o se rehace: dice de dónde se viene.
#[derive(Clone, PartialEq, Eq)]
struct Vol {
    fijo: Vec<u8>,
    mapa: Vec<u8>,
    otro: Option<Vec<u8>>,
}

fn largo_mapa(b: &[u8]) -> Option<usize> {
    let largo = TABLA + 4 * usize::from(*b.get(16)?);
    (largo <= b.len()).then_some(largo)
}

impl Vol {
    fn c(&self) -> Campos<'_> {
        Campos(&self.mapa)
    }
    fn miembros(&self) -> usize {
        usize::from(self.c().u8(16))
    }
    fn migra(&self) -> Option<u8> {
        let f = Campos(&self.fijo);
        (f.u8(88) != 0).then(|| f.u8(89))
    }
    fn orden(&self, l: usize) -> u32 {
        self.c().u32(TABLA + 4 * l)
    }
    fn orden_del_otro(&self, l: usize) -> u32 {
        self.otro.as_ref().map_or(0, |o| Campos(o).u32(TABLA + 4 * l))
    }
    fn usa(&self, k: usize) -> bool {
        (0..self.miembros()).any(|l| (self.orden(l) & INDICE) as usize == k || (self.otro.is_some() && (self.orden_del_otro(l) & INDICE) as usize == k))
    }
    /// Bloque del disco donde empieza.
    fn desde(&self) -> u64 {
        self.c().partido(0, 20)
    }
    /// Bloques que ocupa en cada disco. En los espejos las franjas se cuentan por
    /// mitades.
    fn por_disco(&self) -> u64 {
        let c = self.c();
        let n = c.partido(8, 28).saturating_mul(u64::from(c.u16(12)));
        if matches!(c.u8(15), 1 | 10) { n.saturating_mul(2) } else { n }
    }
    fn con_datos(&self) -> u64 {
        let n = self.miembros() as u64;
        match self.c().u8(15) {
            0 => n,
            1 if n == 2 => 1,
            1 | 10 => n / 2,
            5 => n.saturating_sub(1),
            _ => 0,
        }
    }
    /// Como `por_disco`, si concuerda con el tamaño del volumen; si no, manda este.
    fn componente(&self) -> u64 {
        let (n, total) = (self.con_datos(), Campos(&self.fijo).partido(16, 20));
        let c = self.por_disco();
        if n == 0 || c.saturating_mul(n).abs_diff(total) <= 2048 * n { c } else { total / n }
    }
}

pub struct Imsm {
    bs: usize,
    /// Sectores por bloque.
    unidad: u64,
    cabecera: Vec<u8>,
    tabla: Vec<Vec<u8>>,
    /// Qué disco es cada entrada de la tabla, o por qué no hay ninguno.
    quien: Vec<Result<usize, String>>,
    /// Entradas cuyo disco se perdió escrituras.
    atrasados: Vec<usize>,
    vols: Vec<Vol>,
    /// Entrada de la tabla, bloque y cuántos.
    malos: Vec<(usize, u64, u64)>,
    /// Discos sin volúmenes, con la entrada que tendrían.
    libres: Vec<(usize, Vec<u8>)>,
    /// Sectores de cada disco dado.
    totales: Vec<u64>,
    /// Los discos no coinciden en la última escritura.
    dudoso: bool,
    /// La imagen se entendió entera y se puede volver a armar.
    entera: bool,
}

fn familia(b: &[u8]) -> u32 {
    Campos(b).u32(0x28)
}

fn generacion(b: &[u8]) -> u32 {
    Campos(b).u32(0x2c)
}

/// La familia con la que nació el conjunto, que no cambia al entrar un repuesto.
fn origen(b: &[u8]) -> u32 {
    let o = Campos(b).u32(0x40);
    if o != 0 { o } else { familia(b) }
}

fn sellar(imagen: &mut [u8]) {
    let c = Campos(imagen);
    let suma = (0..imagen.len() / 4).fold(0u32, |s, i| s.wrapping_add(c.u32(i * 4))).wrapping_sub(c.u32(0x20));
    poner32(imagen, 0x20, suma);
}

impl Imsm {
    pub fn abrir<D: AparatoBloques + ?Sized>(discos: &mut [(&str, &mut D)]) -> Result<Imsm, ErrorRaid> {
        let mut imagenes = Vec::new();
        for (i, (_, ap)) in discos.iter_mut().enumerate() {
            imagenes.push(cargar(&mut **ap, i)?);
        }
        let bs = discos.first().map_or(512, |d| d.1.tamano_bloque());
        if discos.iter().any(|d| d.1.tamano_bloque() != bs) {
            return Err(ErrorRaid::NoSoportado(String::from("un conjunto de Intel con discos de distinto tamaño de bloque")));
        }
        // Un repuesto lleva metadatos propios, sin volúmenes.
        let de_volumen = |b: &&Vec<u8>| Campos(b).u8(0x39) != 0;
        let Some(manda) = imagenes.iter().filter(de_volumen).max_by_key(|b| generacion(b)) else {
            return Err(ErrorRaid::NoArma(String::from("los discos son repuestos de Intel: falta alguno con volúmenes")));
        };
        if let Some(i) = imagenes.iter().position(|b| de_volumen(&b) && origen(b) != origen(manda)) {
            return Err(ErrorRaid::NoArma(format!("el disco {} es de la familia {:#010x} y los demás de la {:#010x}", i, origen(&imagenes[i]), origen(manda))));
        }
        let c = Campos(manda);
        let raros = c.u32(0x34) & !ATRIBUTOS;
        if raros != 0 {
            return Err(ErrorRaid::NoSoportado(format!("el conjunto de Intel usa los atributos {:#010x}", raros)));
        }
        let cortado = || ErrorRaid::NoArma(String::from("los metadatos de Intel terminan a la mitad"));
        // Sin este atributo las mitades altas no dicen nada.
        let altas = c.u32(0x34) & ATRIBUTO_DISCO_2TB != 0;
        let mut tabla = Vec::new();
        let mut en = CABECERA;
        for _ in 0..c.u8(0x38) {
            let mut fila = manda.get(en..en + LARGO_DISCO).ok_or_else(cortado)?.to_vec();
            if !altas {
                poner32(&mut fila, 32, 0);
            }
            tabla.push(fila);
            en += LARGO_DISCO;
        }
        let mut vols = Vec::new();
        for _ in 0..c.u8(0x39) {
            let fijo = manda.get(en..en + MAPA).ok_or_else(cortado)?.to_vec();
            en += MAPA;
            let mut leer_mapa = || -> Result<Vec<u8>, ErrorRaid> {
                let largo = largo_mapa(manda.get(en..).unwrap_or(&[])).ok_or_else(cortado)?;
                let mut m = manda.get(en..en + largo).ok_or_else(cortado)?.to_vec();
                en += largo;
                if !altas {
                    for alta in [20, 24, 28] {
                        poner32(&mut m, alta, 0);
                    }
                }
                Ok(m)
            };
            let mapa = leer_mapa()?;
            let otro = if Campos(&fijo).u8(88) != 0 { Some(leer_mapa()?) } else { None };
            vols.push(Vol { fijo, mapa, otro });
        }
        let largo_malos = c.u32(0x48) as usize;
        let malos = leer_malos(manda)?;

        let mut dudoso = false;
        let mut atrasados = Vec::new();
        let quien = tabla
            .iter()
            .enumerate()
            .map(|(k, fila)| {
                let f = Campos(fila);
                let serie: [u8; LARGO_SERIE] = f.bytes(0);
                let texto = f.texto(0, LARGO_SERIE);
                let i = discos.iter().position(|d| !d.0.trim().is_empty() && serie_guardada(d.0) == serie).ok_or_else(|| format!("no se dio el disco de serie «{}»", texto))?;
                if f.u32(24) & DISCO_FALLIDO != 0 {
                    return Err(format!("el firmware dio por fallido el disco «{}»", texto));
                }
                // Quien se quedó una escritura atrás es de un corte a la mitad: los
                // demás no lo habrían dado por bueno si le faltaran datos.
                match generacion(manda).wrapping_sub(generacion(&imagenes[i])) {
                    0 if familia(&imagenes[i]) == familia(manda) => {}
                    1 if familia(&imagenes[i]) == familia(manda) => dudoso = true,
                    _ => atrasados.push(k),
                }
                Ok(i)
            })
            .collect();
        let mut libres = Vec::new();
        for (i, b) in imagenes.iter().enumerate().filter(|(_, b)| !de_volumen(b)) {
            let fila = b.get(CABECERA..CABECERA + LARGO_DISCO).ok_or_else(cortado)?.to_vec();
            if Campos(&fila).u32(24) & DISCO_FALLIDO == 0 {
                libres.push((i, fila));
            }
        }
        Ok(Imsm {
            bs,
            unidad: bs as u64 / 512,
            cabecera: manda[..CABECERA].to_vec(),
            tabla,
            quien,
            atrasados,
            vols,
            malos,
            libres,
            totales: discos.iter().map(|d| sbq::sectores(&*d.1)).collect(),
            dudoso,
            entera: en + largo_malos == manda.len(),
        })
    }

    /// La imagen que toca escribir ahora.
    fn imagen(&self) -> Vec<u8> {
        let mut b = self.cabecera.clone();
        for f in &self.tabla {
            b.extend_from_slice(f);
        }
        for v in &self.vols {
            b.extend_from_slice(&v.fijo);
            b.extend_from_slice(&v.mapa);
            if let Some(o) = &v.otro {
                b.extend_from_slice(o);
            }
        }
        let antes = b.len();
        if !self.malos.is_empty() {
            b.extend_from_slice(&FIRMA_MALOS.to_le_bytes());
            b.extend_from_slice(&(self.malos.len() as u32).to_le_bytes());
            for &(k, bloque, cuantos) in &self.malos {
                b.push(cuantos.saturating_sub(1) as u8);
                b.push(k as u8);
                b.extend_from_slice(&(bloque as u16).to_le_bytes());
                b.extend_from_slice(&((bloque >> 16) as u32).to_le_bytes());
            }
        }
        let largo = b.len();
        poner(&mut b, 0x38, &[self.tabla.len() as u8]);
        poner32(&mut b, 0x48, (largo - antes) as u32);
        poner32(&mut b, 0x24, largo as u32);
        let atributos = Campos(&b).u32(0x34) & !ATRIBUTO_MALOS | if largo > antes { ATRIBUTO_MALOS } else { 0 };
        poner32(&mut b, 0x34, atributos);
        sellar(&mut b);
        b
    }

    /// Las escrituras que ponen una imagen en un disco: primero lo que no cabe en
    /// el bloque principal, y él al final.
    fn poner_imagen(&self, disco: usize, mut imagen: Vec<u8>) -> Vec<Paso> {
        imagen.resize(imagen.len().next_multiple_of(self.bs), 0);
        let Some(en) = self.totales.get(disco).and_then(|t| t.checked_sub(2 * self.unidad)) else { return Vec::new() };
        let resto = imagen.split_off(self.bs);
        let mut pasos = Vec::new();
        if !resto.is_empty() {
            let Some(sector) = en.checked_sub(resto.len() as u64 / 512) else { return Vec::new() };
            pasos.push(Paso { sector, bytes: resto, aparte: false });
        }
        pasos.push(Paso { sector: en, bytes: imagen, aparte: !pasos.is_empty() });
        pasos
    }

    /// Da por fallido un disco de la tabla. La serie cambia para que no lo vuelvan a
    /// tomar por bueno si regresa.
    fn dar_por_fallido(&mut self, k: usize, ausente: bool) {
        let Some(fila) = self.tabla.get_mut(k) else { return };
        let estado = Campos(fila).u32(24);
        if estado & DISCO_FALLIDO == 0 {
            let serie: [u8; LARGO_SERIE] = Campos(fila).bytes(0);
            let mut nueva: Vec<u8> = serie.iter().copied().take_while(|b| *b != 0).chain(*b":0").collect();
            if nueva.len() >= LARGO_SERIE {
                nueva.drain(..nueva.len() - LARGO_SERIE + 1);
            }
            nueva.push(0);
            poner(fila, 0, &nueva);
            poner32(fila, 24, estado | DISCO_FALLIDO);
            self.malos.retain(|m| m.0 != k);
        }
        if ausente && Campos(fila).u32(20) != DISCO_AUSENTE {
            poner32(fila, 20, DISCO_AUSENTE);
            fila.copy_within(1..LARGO_SERIE, 0);
        }
        if let Some(q) = self.quien.get_mut(k).filter(|q| q.is_ok()) {
            *q = Err(String::from("falló"));
        }
        self.atrasados.retain(|a| *a != k);
    }

    /// La entrada de la tabla de un disco dado; un repuesto entra al final.
    fn entrada_de(&mut self, disco: usize) -> Result<usize, ErrorRaid> {
        if let Some(k) = self.quien.iter().position(|q| *q == Ok(disco)) {
            return Ok(k);
        }
        let i = self.libres.iter().position(|l| l.0 == disco).ok_or_else(|| mal(disco, String::from("no es un repuesto de este conjunto de Intel")))?;
        if self.tabla.len() >= usize::from(u8::MAX) {
            return Err(ErrorRaid::NoSoportado(String::from("más discos en la tabla de Intel")));
        }
        let (_, mut fila) = self.libres.remove(i);
        let estado = Campos(&fila).u32(24) & !DISCO_REPUESTO | DISCO_MIEMBRO;
        poner32(&mut fila, 24, estado);
        if Campos(&fila).u32(32) != 0 {
            let atributos = Campos(&self.cabecera).u32(0x34) | ATRIBUTO_DISCO_2TB;
            poner32(&mut self.cabecera, 0x34, atributos);
        }
        self.tabla.push(fila);
        self.quien.push(Ok(disco));
        Ok(self.tabla.len() - 1)
    }

    /// Quita de la tabla los discos fallidos que ya no usa ningún volumen.
    fn limpiar_tabla(&mut self) {
        let mut k = 0;
        while k < self.tabla.len() {
            let sobra = Campos(&self.tabla[k]).u32(24) & DISCO_FALLIDO != 0 && !self.vols.iter().any(|v| v.usa(k));
            if !sobra {
                k += 1;
                continue;
            }
            self.tabla.remove(k);
            self.quien.remove(k);
            self.malos.retain(|m| m.0 != k);
            for m in self.malos.iter_mut().filter(|m| m.0 > k) {
                m.0 -= 1;
            }
            self.atrasados.retain(|a| *a != k);
            for a in self.atrasados.iter_mut().filter(|a| **a > k) {
                *a -= 1;
            }
            for v in &mut self.vols {
                for m in core::iter::once(&mut v.mapa).chain(v.otro.as_mut()) {
                    for l in 0..usize::from(Campos(m).u8(16)) {
                        let orden = Campos(m).u32(TABLA + 4 * l);
                        if (orden & INDICE) as usize > k {
                            poner32(m, TABLA + 4 * l, orden - 1);
                        }
                    }
                }
            }
        }
    }

    /// Las partes que ocupan los volúmenes en una entrada de la tabla, en bloques.
    fn usado(&self, k: usize) -> Vec<(u64, u64)> {
        let mut v: Vec<(u64, u64)> = self.vols.iter().filter(|v| v.usa(k)).map(|v| (v.desde(), v.desde().saturating_add(v.por_disco()))).collect();
        v.sort_unstable();
        v
    }

    /// Bloques que hay que dejar libres al final de un disco que entra.
    fn reserva(&self) -> u64 {
        let chico = (0..self.tabla.len()).filter(|k| self.quien.get(*k).is_some_and(|q| q.is_ok())).min_by_key(|k| Campos(&self.tabla[*k]).partido(16, 32));
        let Some(k) = chico else { return RESERVA };
        let total = Campos(&self.tabla[k]).partido(16, 32);
        let fin = self.usado(k).last().map_or(0, |u| u.1);
        let minimo = (self.imagen().len().div_ceil(self.bs) + 1) as u64;
        (total.saturating_sub(fin) & !1).max(minimo).min(RESERVA)
    }

    /// La serie con la que está en la tabla un disco dado.
    fn serie_en_tabla(&self, disco: usize) -> Option<[u8; LARGO_SERIE]> {
        let k = self.quien.iter().position(|q| *q == Ok(disco))?;
        Some(Campos(self.tabla.get(k)?).bytes(0))
    }

    fn sin_serie(serie: &str) -> bool {
        serie_guardada(serie) == [0; LARGO_SERIE]
    }
}

impl Metadatos for Imsm {
    fn volumenes(&self) -> Result<Vec<Volumen>, ErrorRaid> {
        let unidad = self.unidad;
        let mut hay = Vec::new();
        for (indice, v) in self.vols.iter().enumerate() {
            let (f, m) = (Campos(&v.fijo), v.c());
            let nombre = f.texto(0, LARGO_SERIE);
            let migra = v.migra();
            if matches!(migra, Some(MIGRA_FORMA | MIGRA_ESTADO)) {
                return Err(ErrorRaid::NoSoportado(format!("«{}» está a mitad de un cambio de forma", nombre)));
            }
            let n = v.miembros() as u64;
            let (nivel, disposicion, con_datos) = match (m.u8(15), n) {
                (0, 1..) => (Nivel::Raid0, 0, n),
                (1, 2) => (Nivel::Raid1, 0, 1),
                (1 | 10, 4..) if n % 2 == 0 => (Nivel::Raid10, 0x102, n / 2),
                // Izquierda asimétrica.
                (5, 3..) => (Nivel::Raid5, 0, n - 1),
                (otro, _) => return Err(ErrorRaid::NoSoportado(format!("«{}» es de nivel {} con {} discos", nombre, otro, n))),
            };
            let franja = u64::from(m.u16(12)) * unidad;
            let en_disco = v.desde().saturating_mul(unidad);
            let sectores = f.partido(16, 20).saturating_mul(unidad);
            // Lo que usa cada disco sale del tamaño del volumen, en franjas enteras.
            let por_disco = sectores.div_ceil(con_datos);
            let por_disco = if nivel == Nivel::Raid1 { por_disco } else { por_disco.checked_next_multiple_of(franja.max(1)).unwrap_or(u64::MAX) };
            let reservados = m.partido(4, 24).saturating_mul(unidad);
            if por_disco > reservados {
                return Err(ErrorRaid::NoArma(format!("«{}» necesita {} sectores por disco y tiene reservados {}", nombre, por_disco, reservados)));
            }
            let puestos = (0..v.miembros())
                .map(|l| {
                    let orden = v.orden(l);
                    let k = (orden & INDICE) as usize;
                    let disco = self.quien.get(k).cloned().unwrap_or_else(|| Err(format!("el mapa nombra el disco {}, que no está en la tabla", k)));
                    let a_medias = (orden | v.orden_del_otro(l)) & EN_RECONSTRUCCION != 0;
                    let falta = match &disco {
                        Err(causa) => causa.clone(),
                        Ok(_) if a_medias => String::from("se estaba reconstruyendo"),
                        Ok(i) if nivel.redundante() && self.atrasados.contains(&k) => format!("el disco {} se perdió escrituras del conjunto", i),
                        Ok(_) => String::new(),
                    };
                    let suyos = self.malos.iter().map(|x| (x.0, x.1.saturating_mul(unidad), x.2.saturating_mul(unidad)));
                    let suyos = suyos.filter(|x| x.0 == k && x.1 < en_disco.saturating_add(por_disco) && en_disco < x.1.saturating_add(x.2));
                    Puesto {
                        malos: suyos.map(|x| (x.1, x.2)).collect(),
                        rehacer: (disco.is_ok() && !falta.is_empty()).then_some(0),
                        falta,
                        disco: disco.ok(),
                        desde: en_disco,
                        sectores: por_disco,
                    }
                })
                .collect();
            let mut uuid = [0u8; 16];
            uuid[..4].copy_from_slice(&origen(&self.cabecera).to_le_bytes());
            uuid[4] = indice as u8;
            uuid[5..7].copy_from_slice(&f.u16(40).to_le_bytes());
            uuid[8..12].copy_from_slice(b"IMSM");
            let solo_lectura = if !self.entera {
                Some(String::from("sus metadatos traen algo que no se conoce y se perdería al escribirlos"))
            } else if nivel == Nivel::Raid5 && DIARIO_APARTE.contains(&f.u8(50)) {
                Some(String::from("lleva el diario de su paridad en otro disco"))
            } else {
                None
            };
            hay.push(Volumen {
                formato: Formato::Imsm,
                nombre,
                uuid,
                nivel,
                disposicion,
                trozo: if nivel == Nivel::Raid1 { 0 } else { franja },
                sectores,
                sucio: f.u8(90) & SUCIO != 0 || matches!(migra, Some(t) if t != MIGRA_REHACE) || m.u8(14) == MAPA_SIN_INICIAR || self.dudoso,
                puestos,
                solo_lectura,
            });
        }
        Ok(hay)
    }

    fn generacion(&self, _v: usize) -> u64 {
        u64::from(generacion(&self.cabecera))
    }

    fn anotar(&mut self, v: usize, s: &Situacion, _rehaciendo: &dyn Fn(usize) -> bool) -> Result<bool, ErrorRaid> {
        let antes = self.imagen();
        if v >= self.vols.len() {
            return Err(ErrorRaid::Argumento(format!("no hay un volumen {}", v)));
        }
        // Al escribirles, los atrasados dejan de parecerlo: a los demás volúmenes hay
        // que decirles que esa parte falta rehacerla.
        let atrasados = core::mem::take(&mut self.atrasados);
        for (_, vol) in self.vols.iter_mut().enumerate().filter(|(w, x)| *w != v && x.c().u8(15) != 0) {
            for l in 0..vol.miembros() {
                let orden = vol.orden(l);
                if atrasados.contains(&((orden & INDICE) as usize)) {
                    poner32(&mut vol.mapa, TABLA + 4 * l, orden | EN_RECONSTRUCCION);
                }
            }
        }
        let mut entro = false;
        for (l, p) in s.plazas.iter().enumerate() {
            let k = (self.vols[v].orden(l) & INDICE) as usize;
            match *p {
                Plaza::AlDia(d) | Plaza::Rehaciendo(d, _) => {
                    if self.quien.get(k) == Some(&Ok(d)) {
                        continue;
                    }
                    let nueva = self.entrada_de(d)? as u32;
                    self.dar_por_fallido(k, false);
                    let vol = &mut self.vols[v];
                    poner32(&mut vol.mapa, TABLA + 4 * l, nueva);
                    if let Some(o) = &mut vol.otro {
                        poner32(o, TABLA + 4 * l, nueva);
                    }
                    entro = true;
                }
                Plaza::Fuera(d) if s.redundante => self.dar_por_fallido(k, d.is_none()),
                Plaza::Fuera(_) => {}
            }
        }
        if entro {
            // La familia cambia para que el disco que salió no pase por uno de estos.
            let original = origen(&self.cabecera);
            poner32(&mut self.cabecera, 0x40, original);
            let nueva = familia(&self.cabecera).wrapping_add(u32::from_le_bytes(azar()?));
            poner32(&mut self.cabecera, 0x28, nueva);
            self.limpiar_tabla();
        }

        let vol = &mut self.vols[v];
        if s.redundante {
            let rehace = s.plazas.iter().any(|p| matches!(p, Plaza::Rehaciendo(..)));
            let estado = |x: Salud| match x {
                Salud::Entera => MAPA_NORMAL,
                Salud::Degradada => MAPA_DEGRADADO,
                Salud::Perdida => MAPA_PERDIDO,
            };
            let marcar = |m: &mut Vec<u8>, l: usize, si: bool| {
                let orden = Campos(m).u32(TABLA + 4 * l) & INDICE;
                poner32(m, TABLA + 4 * l, orden | if si { EN_RECONSTRUCCION } else { 0 });
            };
            for (l, p) in s.plazas.iter().enumerate() {
                marcar(&mut vol.mapa, l, matches!(p, Plaza::Fuera(_)));
            }
            let actual = vol.migra();
            let quiere = if rehace {
                Some(MIGRA_REHACE)
            } else if s.pendiente.is_some() {
                Some(match actual {
                    Some(t @ (MIGRA_INICIA | MIGRA_COMPRUEBA | MIGRA_REPARA)) => t,
                    _ if vol.c().u8(14) == MAPA_SIN_INICIAR => MIGRA_INICIA,
                    _ => MIGRA_REPARA,
                })
            } else {
                None
            };
            if quiere != actual {
                vol.otro = quiere.map(|t| {
                    let mut m = vol.mapa.clone();
                    if t == MIGRA_REHACE {
                        poner(&mut m, 14, &[estado(s.hoy)]);
                    }
                    m
                });
                poner(&mut vol.fijo, 88, &[u8::from(quiere.is_some()), quiere.unwrap_or(0)]);
                poner32(&mut vol.fijo, 80, 0);
                poner32(&mut vol.fijo, 96, 0);
            }
            if let Some(o) = &mut vol.otro {
                for (l, p) in s.plazas.iter().enumerate() {
                    marcar(o, l, !matches!(p, Plaza::AlDia(_)));
                }
            }
            poner(&mut vol.mapa, 14, &[estado(s.al_final)]);
            let fuera = s.plazas.iter().position(|p| matches!(p, Plaza::Fuera(_))).or_else(|| s.plazas.iter().position(|p| matches!(p, Plaza::Rehaciendo(..))));
            poner(&mut vol.mapa, 18, &[fuera.map_or(NINGUNO, |l| l as u8)]);
            poner(&mut vol.fijo, 90, &[u8::from(s.con_diferencias())]);
        }

        // Los malos de esta parte se cambian por los que quedan.
        let (desde, fin) = (vol.desde(), vol.desde().saturating_add(vol.por_disco()));
        for (d, malos) in &s.malos {
            let Some(k) = self.quien.iter().position(|q| *q == Ok(*d)) else { continue };
            self.malos.retain(|m| !(m.0 == k && m.1 < fin && desde < m.1.saturating_add(m.2)));
            for &(sector, cuantos) in malos {
                let (mut en, hasta) = (sector / self.unidad, sector.saturating_add(cuantos).div_ceil(self.unidad));
                while en < hasta {
                    let n = (hasta - en).min(MALOS_POR_ENTRADA);
                    self.malos.push((k, en, n));
                    en += n;
                }
            }
        }
        if self.malos.len() > MAXIMO_MALOS {
            return Err(ErrorRaid::NoSoportado(format!("más de {} rangos malos en la lista de Intel", MAXIMO_MALOS)));
        }
        let ahora = self.imagen();
        if ahora.len() > MAXIMO_BLOQUES * self.bs {
            return Err(ErrorRaid::NoSoportado(String::from("los metadatos de Intel no caben en su sitio")));
        }
        Ok(antes != ahora)
    }

    fn subir(&mut self, _v: usize) {
        let original = origen(&self.cabecera);
        poner32(&mut self.cabecera, 0x40, original);
        let g = generacion(&self.cabecera).wrapping_add(1);
        poner32(&mut self.cabecera, 0x2c, g);
        // Todos los que se escriben quedan en la misma.
        self.dudoso = false;
    }

    fn pasos(&self, _v: usize, disco: usize) -> Vec<Paso> {
        if self.quien.contains(&Ok(disco)) { self.poner_imagen(disco, self.imagen()) } else { Vec::new() }
    }

    /// El diario de la paridad no se lleva: se invalida, para que nadie rehaga
    /// filas nuevas con anotaciones viejas.
    fn antes(&self, v: usize, disco: usize) -> Vec<Paso> {
        let Some(vol) = self.vols.get(v) else { return Vec::new() };
        let suyo = (0..vol.miembros()).any(|l| self.quien.get((vol.orden(l) & INDICE) as usize) == Some(&Ok(disco)));
        if !suyo || vol.c().u8(15) != 5 || !DIARIO_PROPIO.contains(&Campos(&vol.fijo).u8(50)) {
            return Vec::new();
        }
        let sector = vol.desde().saturating_add(vol.por_disco()).saturating_mul(self.unidad);
        alloc::vec![Paso { sector, bytes: alloc::vec![0u8; 4096], aparte: false }]
    }

    fn repuestos(&self) -> Vec<usize> {
        self.libres.iter().map(|l| l.0).collect()
    }

    /// Primero los discos que ya tienen otro volumen del conjunto. El que entra tiene
    /// que poder dar su parte a todos los volúmenes.
    fn repuesto(&self, v: usize, _dev: u64, sirve: &dyn Fn(usize) -> bool) -> Option<(usize, u64)> {
        let vol = self.vols.get(v)?;
        let reserva = self.reserva();
        let cabe = |fila: &[u8], k: Option<usize>| {
            let total = Campos(fila).partido(16, 32).saturating_sub(reserva);
            let usado = k.map(|k| self.usado(k)).unwrap_or_default();
            self.vols.iter().filter(|x| !k.is_some_and(|k| x.usa(k))).all(|x| {
                let (a, b) = (x.desde(), x.desde().saturating_add(x.por_disco()));
                b <= total && !usado.iter().any(|u| a < u.1 && u.0 < b)
            })
        };
        let a_medias = (0..self.tabla.len()).find_map(|k| {
            let d = *self.quien.get(k)?.as_ref().ok()?;
            (sirve(d) && !vol.usa(k) && !self.atrasados.contains(&k) && cabe(&self.tabla[k], Some(k))).then_some(d)
        });
        let d = a_medias.or_else(|| self.libres.iter().find(|(d, fila)| sirve(*d) && cabe(fila, None)).map(|l| l.0))?;
        Some((d, vol.desde().saturating_mul(self.unidad)))
    }

    fn agregar(&mut self, disco: usize, serie: &str, sectores: u64) -> Result<Vec<Paso>, ErrorRaid> {
        if Imsm::sin_serie(serie) {
            return Err(ErrorRaid::Argumento(String::from("el disco no dice su número de serie, y es lo que lo identifica en un conjunto de Intel")));
        }
        if self.quien.iter().flatten().any(|d| self.serie_en_tabla(*d) == Some(serie_guardada(serie))) {
            return Err(ErrorRaid::Argumento(String::from("ya hay un disco con esa serie en el conjunto")));
        }
        let bloques = sectores / self.unidad;
        let mut fila = alloc::vec![0u8; LARGO_DISCO];
        poner(&mut fila, 0, &serie_guardada(serie));
        poner32(&mut fila, 16, bloques as u32);
        poner32(&mut fila, 24, DISCO_REPUESTO);
        poner32(&mut fila, 32, (bloques >> 32) as u32);
        let mut imagen = alloc::vec![0u8; CABECERA];
        poner(&mut imagen, 0, Campos(&self.cabecera).bytes::<32>(0).as_slice());
        poner32(&mut imagen, 0x24, (CABECERA + LARGO_DISCO) as u32);
        poner32(&mut imagen, 0x2c, 1);
        if bloques >> 32 != 0 {
            poner32(&mut imagen, 0x34, ATRIBUTO_DISCO_2TB);
        }
        poner(&mut imagen, 0x38, &[1]);
        poner32(&mut imagen, 0x44, 1);
        imagen.extend_from_slice(&fila);
        // Su familia es la suma de lo demás.
        sellar(&mut imagen);
        let suma = Campos(&imagen).u32(0x20);
        poner32(&mut imagen, 0x28, suma);
        sellar(&mut imagen);
        self.totales.resize(disco + 1, 0);
        self.totales[disco] = sectores;
        self.libres.push((disco, fila));
        // El último bloque es el registro de un cambio de forma: ninguno.
        let mut pasos = alloc::vec![Paso { sector: sectores.saturating_sub(self.unidad), bytes: alloc::vec![0u8; self.bs], aparte: false }];
        pasos.extend(self.poner_imagen(disco, imagen));
        Ok(pasos)
    }

    fn lugar_mapa(&self, v: usize, disco: usize) -> Option<(u64, u64)> {
        let vol = self.vols.get(v)?;
        let desde = vol.desde().checked_add(vol.componente())?.checked_mul(self.unidad)?;
        let fin = desde.checked_add(AREA_DIARIO)?;
        if fin > self.totales.get(disco)?.saturating_sub(MAXIMO_BLOQUES as u64 * self.unidad) {
            return None;
        }
        // Que ningún otro volumen de ese disco empiece ahí.
        let pisa = self.vols.iter().enumerate().filter(|(w, _)| *w != v).any(|(_, x)| {
            let (a, b) = (x.desde().saturating_mul(self.unidad), x.desde().saturating_add(x.por_disco().max(x.componente())).saturating_mul(self.unidad));
            a < fin && desde < b
        });
        (!pisa).then_some((desde + AREA_REGISTRO, AREA_DIARIO - AREA_REGISTRO))
    }

    fn mapa_del_formato(&self, v: usize) -> bool {
        self.vols.get(v).is_some_and(|x| Campos(&x.fijo).u8(50) == CON_REGISTRO)
    }

    fn tope_malos(&self, v: usize) -> usize {
        // Un rango puede ocupar dos entradas, y la lista es de todos los discos.
        let discos: usize = self.vols.iter().map(|x| x.miembros()).sum::<usize>().max(1);
        if v < self.vols.len() { MAXIMO_MALOS / (2 * discos) } else { 0 }
    }
}

/// Los rangos malos anotados: disco de la tabla, bloque y cuántos.
fn leer_malos(imagen: &[u8]) -> Result<Vec<(usize, u64, u64)>, ErrorRaid> {
    let largo = Campos(imagen).u32(0x48) as usize;
    if largo == 0 {
        return Ok(Vec::new());
    }
    let roto = || ErrorRaid::NoArma(String::from("la lista de bloques malos de Intel no es válida"));
    let c = Campos(imagen.get(imagen.len().checked_sub(largo).ok_or_else(roto)?..).ok_or_else(roto)?);
    let cuantas = c.u32(4) as usize;
    if c.u32(0) != FIRMA_MALOS || cuantas > (largo.saturating_sub(8)) / 8 {
        return Err(roto());
    }
    Ok((0..cuantas)
        .map(|i| {
            let en = 8 + i * 8;
            let bloque = u64::from(c.u16(en + 2)) | u64::from(c.u32(en + 4)) << 16;
            (usize::from(c.u8(en + 1)), bloque, u64::from(c.u8(en)) + 1)
        })
        .collect())
}
