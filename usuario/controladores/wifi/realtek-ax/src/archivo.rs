//! El archivo de firmware de rtw89: un contenedor con varias imágenes (por
//! corte del chip y clase) y, detrás, elementos con las tablas de banda base y
//! radio. Todo viene de un archivo: cada largo se comprueba.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};

const FIRMA_CONTENEDOR: u8 = 0xff;
const CLASE_NORMAL: u8 = 1;
const CLASE_NORMAL_CE: u8 = 5;
/// Bytes que acepta de una vez el motor de carga de los chips AX.
pub const PARTE_AX: usize = 2020;
const SECCION_SEGURIDAD: u8 = 9;

/// Números de los elementos.
/// El firmware del procesador de la banda base (802.11be).
pub const ELEMENTO_BBMCU0: u32 = 0;
pub const ELEMENTO_BB: u32 = 2;
pub const ELEMENTO_BB_GANANCIA: u32 = 3;
const ELEMENTO_RADIO_A: u32 = 4;
const ELEMENTO_RADIO_D: u32 = 7;
pub const ELEMENTO_NCTL: u32 = 8;

fn corto(que: &str) -> Fallo {
    Fallo::protocolo(format!("el archivo de firmware está cortado en {}", que))
}

fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Una parte de la imagen que se manda al chip.
pub struct Seccion {
    pub desde: usize,
    pub largo: usize,
}

/// La imagen elegida del contenedor.
pub struct Imagen {
    datos: Vec<u8>,
    /// La cabecera tal como se manda.
    pub cabecera: Vec<u8>,
    pub secciones: Vec<Seccion>,
    pub version: String,
    /// La misma versión como número comparable: un byte por cada parte, la
    /// mayor arriba.
    pub numero: u32,
    /// Bytes de cada parte en la que se mandan las secciones.
    pub parte: usize,
}

impl Imagen {
    pub fn seccion(&self, s: &Seccion) -> Option<&[u8]> {
        self.datos.get(s.desde..s.desde.checked_add(s.largo)?)
    }
}

/// El largo de la sección `i` y lo que ocupan detrás de ella las firmas, que
/// no se mandan. `s1` y `firmas` son las palabras de la cabecera que lo dicen;
/// `suma` es si cada firma lleva además una suma de comprobación.
fn medidas_de_seccion(
    datos: &[u8],
    desde: usize,
    s1: u32,
    firmas: u32,
    suma: bool,
) -> Result<(u8, usize, usize), Fallo> {
    let clase = ((s1 >> 24) & 0xf) as u8;
    let mut largo = (s1 & 0x00ff_ffff) as usize;
    if s1 & (1 << 28) != 0 {
        largo += 8;
    }
    let mut detras = 0;
    if clase == SECCION_SEGURIDAD {
        detras = if firmas & 0xff == 0xff {
            largo_de_reserva(datos.get(desde..).unwrap_or(&[]), largo, suma)?
        } else {
            let por_firma = if suma { 520 } else { 512 };
            (firmas as usize).checked_mul(por_firma).ok_or_else(|| corto("las firmas"))?
        };
    }
    Ok((clase, largo, detras))
}

/// Las secciones que siguen a la cabecera y cuáles se mandan: de las de firmas,
/// solo la primera.
fn repartir(
    datos: &[u8],
    largo_cabecera: usize,
    cabeceras: &[(u32, u32)],
    suma: bool,
) -> Result<(Vec<Seccion>, Vec<bool>), Fallo> {
    let mut secciones = Vec::new();
    let mut van = Vec::new();
    let mut desde = largo_cabecera;
    let mut hay_seguridad = false;
    for &(s1, firmas) in cabeceras {
        let (clase, largo, detras) = medidas_de_seccion(datos, desde, s1, firmas, suma)?;
        let va = clase != SECCION_SEGURIDAD || !hay_seguridad;
        hay_seguridad |= clase == SECCION_SEGURIDAD;
        let fin = desde.checked_add(largo).filter(|&f| f <= datos.len()).ok_or_else(|| corto("los datos de una sección"))?;
        if va {
            secciones.push(Seccion { desde, largo });
        }
        van.push(va);
        desde = fin.checked_add(detras).filter(|&f| f <= datos.len()).ok_or_else(|| corto("las firmas"))?;
    }
    if desde != datos.len() {
        return Err(Fallo::protocolo(format!("sobran {} bytes detrás de las secciones del firmware", datos.len() - desde)));
    }
    Ok((secciones, van))
}

fn version_de(numero: u32, ano: u32, fecha: u32) -> String {
    format!(
        "{}.{}.{}.{} ({}-{:02}-{:02})",
        numero & 0xff,
        (numero >> 8) & 0xff,
        (numero >> 16) & 0xff,
        numero >> 24,
        ano,
        fecha & 0xff,
        (fecha >> 8) & 0xff
    )
}

/// Las cabeceras de sección: de `cuantas` desde `base`, las palabras que dicen
/// el largo y las firmas.
fn cabeceras_de_seccion(datos: &[u8], base: usize, cuantas: usize) -> Result<Vec<(u32, u32)>, Fallo> {
    (0..cuantas)
        .map(|i| {
            let s1 = u32_en(datos, base + i * 16 + 4).ok_or_else(|| corto("una sección"))?;
            let s2 = u32_en(datos, base + i * 16 + 8).ok_or_else(|| corto("una sección"))?;
            Ok((s1, s2))
        })
        .collect()
}

/// La cabecera de versión 1, la de los chips 802.11be.
fn imagen_v1(datos: Vec<u8>) -> Result<Imagen, Fallo> {
    let palabra = |n: usize| u32_en(&datos, n * 4).ok_or_else(|| corto("la cabecera"));
    let (w1, w4, w5, w6, w7) = (palabra(1)?, palabra(4)?, palabra(5)?, palabra(6)?, palabra(7)?);
    let cuantas = ((w6 >> 8) & 0xff) as usize;
    if cuantas == 0 || cuantas > 32 {
        return Err(Fallo::protocolo(format!("el firmware declara {} secciones", cuantas)));
    }
    let base = 48 + cuantas * 16;
    let dinamica = w7 & (1 << 16) != 0;
    let largo_cabecera = if dinamica { (w5 >> 16) as usize } else { base };
    if largo_cabecera < base || largo_cabecera > datos.len() {
        return Err(corto("la cabecera dinámica"));
    }
    let parte = (w7 & 0xffff) as usize;
    if parte == 0 || parte > 8192 {
        return Err(Fallo::protocolo(format!("el firmware pide partes de {} bytes", parte)));
    }
    let mut secciones = cabeceras_de_seccion(&datos, 48, cuantas)?;
    // En esta versión la cuenta de firmas es solo el primer byte.
    for (_, firmas) in &mut secciones {
        *firmas &= 0xff;
    }
    let (secciones, van) = repartir(&datos, largo_cabecera, &secciones, w6 & (1 << 24) != 0)?;

    // La cabecera se manda sin la parte dinámica y sin las secciones que no
    // van.
    let mut cabecera = datos.get(..48).ok_or_else(|| corto("la cabecera"))?.to_vec();
    for (i, va) in van.iter().enumerate() {
        if *va {
            let s = 48 + i * 16;
            cabecera.extend_from_slice(datos.get(s..s + 16).ok_or_else(|| corto("una sección"))?);
        }
    }
    let quedan = (w6 & !0xff00) | ((secciones.len() as u32) << 8);
    if let Some(b) = cabecera.get_mut(24..28) {
        b.copy_from_slice(&quedan.to_le_bytes());
    }
    let version = version_de(w1, w5 & 0xffff, w4);
    Ok(Imagen { datos, cabecera, secciones, version, numero: w1.swap_bytes(), parte })
}

/// Lee la cabecera de versión 0 (la de los chips AX) y sus secciones.
fn imagen(mut datos: Vec<u8>) -> Result<Imagen, Fallo> {
    let palabra = |d: &[u8], n: usize| u32_en(d, n * 4).ok_or_else(|| corto("la cabecera"));
    let (w1, w3, w4, w5, w6, w7) =
        (palabra(&datos, 1)?, palabra(&datos, 3)?, palabra(&datos, 4)?, palabra(&datos, 5)?, palabra(&datos, 6)?, palabra(&datos, 7)?);
    if w3 >> 24 == 1 {
        return imagen_v1(datos);
    }
    if w3 >> 24 != 0 {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("cabecera de firmware de versión {}", w3 >> 24)));
    }
    let cuantas = ((w6 >> 8) & 0xff) as usize;
    if cuantas == 0 || cuantas > 10 {
        return Err(Fallo::protocolo(format!("el firmware declara {} secciones", cuantas)));
    }
    let base = 32 + cuantas * 16;
    let dinamica = w7 & (1 << 16) != 0;
    let largo_cabecera = if dinamica { ((w3 >> 16) & 0xff) as usize } else { base };
    if largo_cabecera < base || largo_cabecera > datos.len() {
        return Err(corto("la cabecera dinámica"));
    }
    let secciones = cabeceras_de_seccion(&datos, 32, cuantas)?;
    let (secciones, _) = repartir(&datos, largo_cabecera, &secciones, false)?;
    let version = version_de(w1, w5, w4);
    // Se anuncia en la cabecera el tamaño de las partes en que irá.
    let mut cabecera = datos.get(..base).ok_or_else(|| corto("la cabecera"))?.to_vec();
    let anunciado = (w7 & !0xffff) | PARTE_AX as u32;
    if let Some(b) = cabecera.get_mut(28..32) {
        b.copy_from_slice(&anunciado.to_le_bytes());
    }
    datos.shrink_to_fit();
    Ok(Imagen { datos, cabecera, secciones, version, numero: w1.swap_bytes(), parte: PARTE_AX })
}

/// Largo de las firmas en el formato de «reserva de claves»: una cabecera, una
/// tabla de bits y una firma por par de claves.
fn largo_de_reserva(desde_seccion: &[u8], largo: usize, suma: bool) -> Result<usize, Fallo> {
    let mal = || corto("la reserva de firmas");
    let reserva = desde_seccion.get(largo..).ok_or_else(mal)?;
    if reserva.get(..8) != Some(&b"MSSKPOOL"[..]) {
        return Err(Fallo::protocolo("la reserva de firmas del firmware no tiene su marca"));
    }
    let h = reserva.get(..32).ok_or_else(mal)?;
    let defecto = h[16] != 0;
    let dispositivos = h[21] as usize;
    let pares = u16::from_le_bytes([h[22], h[23]]) as usize;
    let clientes = u16::from_le_bytes([h[24], h[25]]) as usize;
    let claves = u16::from_le_bytes([h[26], h[27]]) as usize;
    let mut tabla = claves.saturating_mul(clientes).saturating_mul(dispositivos) >> 3;
    if defecto {
        tabla += 8;
    }
    let firma = desde_seccion.get(60..62).map(|b| u16::from_le_bytes([b[0], b[1]]) >> 2).ok_or_else(mal)?;
    let mut firma = if firma == 0 { 512 } else { usize::from(firma) };
    if suma {
        firma += 8;
    }
    Ok(32usize.saturating_add(tabla).saturating_add(pares.saturating_mul(firma)))
}

/// El archivo entero, que se guarda para sus elementos.
pub struct Archivo {
    datos: Vec<u8>,
    elementos: usize,
    /// La variante analógica cuyos elementos valen además de los comunes.
    variante: u16,
}

impl Archivo {
    pub fn nuevo(datos: Vec<u8>) -> Result<Archivo, Fallo> {
        if datos.first() != Some(&FIRMA_CONTENEDOR) {
            return Err(Fallo::protocolo("el firmware no tiene el formato de contenedor de rtw89"));
        }
        let mut a = Archivo { datos, elementos: 0, variante: 0 };
        let n = a.entradas()?;
        let (desde, largo) = a.entrada(n - 1)?.2;
        a.elementos = desde.saturating_add(largo).saturating_add(15) & !15;
        Ok(a)
    }

    fn entradas(&self) -> Result<usize, Fallo> {
        let n = self.datos.get(1).copied().unwrap_or(0) as usize;
        if n == 0 {
            return Err(Fallo::protocolo("el contenedor de firmware está vacío"));
        }
        Ok(n)
    }

    /// (corte, clase, (desde, largo)) de la entrada `i`; `clase` vale 0 en las
    /// de fábrica, que no se usan.
    fn entrada(&self, i: usize) -> Result<(u8, u8, (usize, usize)), Fallo> {
        let e = 16 + i * 16;
        let b = self.datos.get(e..e + 16).ok_or_else(|| corto("la lista de imágenes"))?;
        let desde = u32_en(b, 4).ok_or_else(|| corto("la lista de imágenes"))? as usize;
        let largo = u32_en(b, 8).ok_or_else(|| corto("la lista de imágenes"))? as usize;
        Ok((b[0], if b[2] != 0 { 0 } else { b[1] }, (desde, largo)))
    }

    /// La imagen de la clase normal para el corte más alto que no pase del del
    /// chip. `con_ce` prueba antes la de la clase recortada.
    pub fn elegir(&self, corte: u8, con_ce: bool) -> Result<Imagen, Fallo> {
        let clases: &[u8] = if con_ce { &[CLASE_NORMAL_CE, CLASE_NORMAL] } else { &[CLASE_NORMAL] };
        self.elegir_clases(corte, clases)
    }

    /// Lo mismo con las clases de imagen dadas, de la preferida a la otra.
    pub fn elegir_clases(&self, corte: u8, clases: &[u8]) -> Result<Imagen, Fallo> {
        for &clase in clases {
            let mut mejor: Option<(u8, (usize, usize))> = None;
            for i in 0..self.entradas()? {
                let (cv, c, sitio) = self.entrada(i)?;
                if c == clase && cv <= corte && mejor.is_none_or(|(m, _)| m < cv) {
                    mejor = Some((cv, sitio));
                }
            }
            if let Some((_, (desde, largo))) = mejor {
                let parte = desde.checked_add(largo).and_then(|f| self.datos.get(desde..f)).ok_or_else(|| corto("una imagen"))?;
                return imagen(parte.to_vec());
            }
        }
        Err(Fallo::nuevo(Causa::FaltaFirmware, format!("el archivo de firmware no trae imagen para el corte {}", corte)))
    }

    /// Desde ahora valen también los elementos marcados para esa variante.
    pub fn elegir_variante(&mut self, variante: u16) {
        self.variante = variante;
    }

    /// El elemento `id` cuyo tipo de placa (primer byte de su cabecera propia)
    /// es el de esta o el de cualquiera.
    pub fn compensacion(&self, id: u32, rfe: u8) -> Option<&[u8]> {
        self.elementos().find(|e| e.0 == id && e.1.get(24).is_some_and(|&t| t == 0 || t == rfe)).map(|e| e.2)
    }

    /// Los elementos de este chip: (número, cabecera, contenido).
    fn elementos(&self) -> impl Iterator<Item = (u32, &[u8], &[u8])> {
        let mut i = self.elementos;
        core::iter::from_fn(move || {
            loop {
                let cabecera = self.datos.get(i..i.checked_add(32)?)?;
                let largo = u32_en(cabecera, 4)? as usize;
                let contenido = self.datos.get(i + 32..(i + 32).checked_add(largo)?)?;
                // Los de otra variante (`aid` distinto de cero y del elegido)
                // no son de este chip.
                let aid = u16::from_le_bytes([cabecera[12], cabecera[13]]);
                let visto = (u32_en(cabecera, 0)?, cabecera, contenido);
                i = (i + 32 + largo + 15) & !15;
                if aid == 0 || aid == self.variante {
                    return Some(visto);
                }
            }
        })
    }

    /// El primer elemento de número `id`, con su cabecera.
    pub fn con_cabecera(&self, id: u32) -> Option<(u32, &[u8], &[u8])> {
        self.elementos().find(|e| e.0 == id)
    }

    /// El contenido del primer elemento de número `id`.
    pub fn elemento(&self, id: u32) -> Option<&[u8]> {
        self.elementos().find(|e| e.0 == id).map(|e| e.2)
    }

    /// La tabla de radio de una cadena. El número del elemento no la dice (en
    /// el 8852C van cruzados): la dice su cabecera.
    pub fn radio(&self, cadena: u8) -> Option<&[u8]> {
        self.elementos()
            .find(|e| (ELEMENTO_RADIO_A..=ELEMENTO_RADIO_D).contains(&e.0) && e.1.get(24) == Some(&cadena))
            .map(|e| e.2)
    }

    /// La imagen del procesador de la banda base para este corte: vienen de la
    /// más nueva a la más vieja y vale la primera que no pase del corte.
    pub fn banda_base_mcu(&self, corte: u8) -> Result<Imagen, Fallo> {
        let (_, _, contenido) = self
            .elementos()
            .find(|e| e.0 == ELEMENTO_BBMCU0 && e.1.get(24).is_some_and(|&cv| cv <= corte))
            .ok_or_else(|| {
                Fallo::nuevo(Causa::FaltaFirmware, format!("el firmware no trae el de la banda base para el corte {}", corte))
            })?;
        imagen(contenido.to_vec())
    }

    /// Las variantes de una tabla de potencia: (tipo de placa, largo de cada
    /// fila, filas). La cabecera del elemento dice cuántas filas trae.
    pub fn variantes(&self, id: u32) -> impl Iterator<Item = (u8, usize, &[u8])> {
        self.elementos().filter(move |e| e.0 == id).filter_map(|(_, cabecera, contenido)| {
            let h = cabecera.get(24..32)?;
            let (tipo, fila) = (h[2], usize::from(h[3]));
            let largo = (u32_en(h, 4)? as usize).checked_mul(fila)?;
            Some((tipo, fila, contenido.get(..largo.min(contenido.len()))?))
        })
    }
}

const RAMA_SI: u32 = 0x8;
const RAMA_SI_NO_SI: u32 = 0x9;
const RAMA_SI_NO: u32 = 0xa;
const RAMA_FIN: u32 = 0xb;
const RAMA_COMPROBAR: u32 = 0x4;
const CUALQUIERA: u32 = 0xff;

/// Elige, entre las cabeceras de la tabla, la de esta placa (`rfe`) y corte.
fn cabecera_elegida(pares: &[(u32, u32)], rfe: u8, corte: u8) -> Option<u32> {
    let cabeceras: Vec<u32> = pares.iter().take_while(|p| p.0 >> 28 == 0xf).map(|p| p.0 & 0x0fff_ffff).collect();
    let placa = |t: u32| (t >> 16) & 0xff;
    let version = |t: u32| t & 0xff;
    let (rfe, corte) = (u32::from(rfe), u32::from(corte));
    let exacta = |cv: u32| cabeceras.iter().copied().find(|&t| t == rfe << 16 | cv);
    let mas_alta = |quien: u32| cabeceras.iter().copied().filter(|&t| placa(t) == quien).max_by_key(|&t| version(t));
    exacta(corte).or_else(|| exacta(CUALQUIERA)).or_else(|| mas_alta(rfe)).or_else(|| mas_alta(CUALQUIERA))
}

/// Recorre una tabla de pares (dirección, dato) con sus ramas y entrega los que
/// valen para esta placa y este corte.
pub fn recorrer(tabla: &[u8], rfe: u8, corte: u8, mut hacer: impl FnMut(u32, u32) -> Result<(), Fallo>) -> Result<(), Fallo> {
    let pares: Vec<(u32, u32)> = tabla.chunks_exact(8).filter_map(|p| Some((u32_en(p, 0)?, u32_en(p, 4)?))).collect();
    let cuantas = pares.iter().take_while(|p| p.0 >> 28 == 0xf).count();
    let elegida = if cuantas == 0 {
        0
    } else {
        cabecera_elegida(&pares, rfe, corte)
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("la tabla no tiene variante para la placa {:#x} corte {}", rfe, corte)))?
    };
    let (mut vale, mut hallada) = (true, false);
    let mut destino = 0;
    for &(dir, dato) in pares.iter().skip(cuantas) {
        match dir >> 28 {
            RAMA_SI | RAMA_SI_NO_SI => destino = dir & 0x0fff_ffff,
            RAMA_SI_NO => {
                vale = false;
                if !hallada {
                    return Err(Fallo::nuevo(Causa::NoSoportado, format!("la tabla no cubre la placa {:#x} corte {}", rfe, corte)));
                }
            }
            RAMA_FIN => {
                vale = true;
                hallada = false;
            }
            RAMA_COMPROBAR => {
                if hallada {
                    vale = false;
                } else {
                    vale = destino == elegida;
                    hallada = vale;
                }
            }
            _ => {
                if vale {
                    hacer(dir, dato)?;
                }
            }
        }
    }
    Ok(())
}
