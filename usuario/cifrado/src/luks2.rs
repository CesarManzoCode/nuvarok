//! La cabecera LUKS2: dos copias de una parte binaria de 4096 bytes seguida de
//! JSON, cada una con su suma, y un número de secuencia que dice cuál es la más
//! nueva. La segunda empieza donde acaba la primera.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;
use cripto::argon2::Parametros;
use cripto::{Algoritmo, pbkdf2};

use crate::json::{self, Valor};
use crate::ranura::{Descripcion, Kdf, Resumen};
use crate::{
    Copia, ErrorCifrado, Opciones, Secreto, af, algoritmo, azar, base64, bytes_de, campo_texto, escribir_bytes, leer_bytes,
};

const MAGIA: [u8; 6] = *b"LUKS\xba\xbe";
const MAGIA_SEGUNDA: [u8; 6] = *b"SKUL\xba\xbe";
/// Bytes de la parte binaria.
const BINARIA: usize = 4096;
/// Donde va la suma dentro de la parte binaria, y su campo.
const SUMA: core::ops::Range<usize> = 448..512;
/// Los tamaños de una copia que admite el formato.
const TAMANOS: [u64; 9] = [0x4000, 0x8000, 0x10000, 0x20000, 0x40000, 0x80000, 0x100000, 0x200000, 0x400000];
/// Ranuras que admite el formato.
const RANURAS: u32 = 32;
/// Tamaño de copia con que se formatea.
const TAMANO: u64 = 0x4000;

/// Una cabecera LUKS2 leída.
pub(crate) struct Luks2 {
    /// Bytes de cada copia.
    pub(crate) tamano: u64,
    pub(crate) secuencia: u64,
    pub(crate) etiqueta: String,
    pub(crate) uuid: String,
    pub(crate) metadatos: Valor,
    /// La copia que no vale o está atrasada.
    pub(crate) danada: Option<Copia>,
    /// La parte binaria de la copia que vale, de la que sale lo que se reescribe.
    binaria: Vec<u8>,
}

/// Lo que dice el segmento de datos.
pub(crate) struct Segmento {
    pub(crate) inicio: u64,
    /// `None`: hasta el final del aparato.
    pub(crate) largo: Option<u64>,
    pub(crate) iv: u64,
    pub(crate) cifrado: String,
    pub(crate) sector: usize,
}

fn mala(texto: impl Into<String>) -> ErrorCifrado {
    ErrorCifrado::Cabecera(texto.into())
}

fn campo<'a>(v: &'a Valor, nombre: &str) -> Result<&'a Valor, ErrorCifrado> {
    v.campo(nombre).ok_or_else(|| mala(format!("al JSON le falta «{}»", nombre)))
}

fn texto<'a>(v: &'a Valor, nombre: &str) -> Result<&'a str, ErrorCifrado> {
    campo(v, nombre)?.como_texto().ok_or_else(|| mala(format!("«{}» no es un texto", nombre)))
}

fn numero(v: &Valor, nombre: &str) -> Result<u64, ErrorCifrado> {
    campo(v, nombre)?.como_u64().ok_or_else(|| mala(format!("«{}» no es un número", nombre)))
}

fn corto(v: &Valor, nombre: &str) -> Result<u32, ErrorCifrado> {
    u32::try_from(numero(v, nombre)?).map_err(|_| mala(format!("«{}» es demasiado grande", nombre)))
}

fn binario(v: &Valor, nombre: &str) -> Result<Vec<u8>, ErrorCifrado> {
    base64::descodificar(texto(v, nombre)?).ok_or_else(|| mala(format!("«{}» no es base64", nombre)))
}

fn be64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_be_bytes(a)
}

/// Una copia válida: su parte binaria y su JSON.
struct Leida {
    binaria: Vec<u8>,
    metadatos: Valor,
}

fn suma(alg: Algoritmo, copia: &[u8]) -> Vec<u8> {
    alg.resumir(&[&copia[..SUMA.start], &[0u8; 64], &copia[SUMA.end..]])
}

/// Lee la copia que empieza en `desde`. `Ok(Err(..))` dice por qué no vale.
fn leer_copia<A: AparatoBloques + ?Sized>(ap: &mut A, desde: u64, magia: [u8; 6]) -> Result<Result<Leida, String>, ErrorCifrado> {
    if desde + BINARIA as u64 > bytes_de(ap) {
        return Ok(Err(String::from("cae fuera del aparato")));
    }
    let mut binaria = vec![0u8; BINARIA];
    leer_bytes(ap, desde, &mut binaria)?;
    if binaria[..6] != magia {
        return Ok(Err(String::from("no tiene la marca")));
    }
    if binaria[6..8] != [0, 2] {
        return Ok(Err(format!("versión {}", u16::from_be_bytes([binaria[6], binaria[7]]))));
    }
    let tamano = be64(&binaria, 8);
    if !TAMANOS.contains(&tamano) || desde + tamano > bytes_de(ap) {
        return Ok(Err(format!("tamaño de copia {} inválido", tamano)));
    }
    if be64(&binaria, 256) != desde {
        return Ok(Err(format!("dice estar en el byte {} y está en el {}", be64(&binaria, 256), desde)));
    }
    let Some(alg) = Algoritmo::desde_nombre(&campo_texto(&binaria[72..104])) else {
        return Ok(Err(format!("suma «{}» desconocida", campo_texto(&binaria[72..104]))));
    };
    let mut entera = vec![0u8; tamano as usize];
    leer_bytes(ap, desde, &mut entera)?;
    if suma(alg, &entera)[..] != entera[SUMA][..alg.largo()] {
        return Ok(Err(String::from("la suma no coincide")));
    }
    let cuerpo = &entera[BINARIA..];
    let largo = cuerpo.iter().position(|b| *b == 0).unwrap_or(cuerpo.len());
    match json::leer(&cuerpo[..largo]) {
        Some(metadatos) => Ok(Ok(Leida { binaria, metadatos })),
        None => Ok(Err(String::from("el JSON no se entiende"))),
    }
}

impl Luks2 {
    /// Lee las dos copias y se queda con la válida más nueva. `NoEsLuks` si no
    /// hay marca de LUKS2 en ningún sitio de los posibles.
    pub(crate) fn leer<A: AparatoBloques + ?Sized>(ap: &mut A) -> Result<Luks2, ErrorCifrado> {
        let primera = leer_copia(ap, 0, MAGIA)?;
        let segunda = match &primera {
            Ok(p) => leer_copia(ap, be64(&p.binaria, 8), MAGIA_SEGUNDA)?,
            // Sin la primera no se sabe su tamaño: se prueban los posibles.
            Err(_) => {
                let mut hallada = Err(String::from("no está en ninguno de los sitios posibles"));
                for desde in TAMANOS {
                    let r = leer_copia(ap, desde, MAGIA_SEGUNDA)?;
                    match r {
                        Ok(_) => {
                            hallada = r;
                            break;
                        }
                        Err(e) if e != "no tiene la marca" && e != "cae fuera del aparato" => hallada = Err(e),
                        Err(_) => {}
                    }
                }
                hallada
            }
        };
        let (leida, danada) = match (primera, segunda) {
            (Ok(p), Ok(s)) => {
                let (a, b) = (be64(&p.binaria, 16), be64(&s.binaria, 16));
                if a >= b { (p, (a > b).then_some(Copia::Segunda)) } else { (s, Some(Copia::Primera)) }
            }
            (Ok(p), Err(_)) => (p, Some(Copia::Segunda)),
            (Err(_), Ok(s)) => (s, Some(Copia::Primera)),
            (Err(a), Err(b)) => {
                if a == "no tiene la marca" && b == "no está en ninguno de los sitios posibles" {
                    return Err(ErrorCifrado::NoEsLuks);
                }
                return Err(mala(format!("primera copia: {}; segunda: {}", a, b)));
            }
        };
        let Leida { binaria, metadatos } = leida;
        Ok(Luks2 {
            tamano: be64(&binaria, 8),
            secuencia: be64(&binaria, 16),
            etiqueta: campo_texto(&binaria[24..72]),
            uuid: campo_texto(&binaria[168..208]),
            metadatos,
            danada,
            binaria,
        })
    }

    pub(crate) fn segmento(&self) -> Result<Segmento, ErrorCifrado> {
        if let Some(r) = self.metadatos.campo("config").and_then(|c| c.campo("requirements")) {
            if r.campo("mandatory").is_some_and(|m| !m.elementos().is_empty()) {
                return Err(ErrorCifrado::NoSoportado(String::from(
                    "el volumen exige funciones especiales (por ejemplo un recifrado a medias)",
                )));
            }
        }
        let segmentos = campo(&self.metadatos, "segments")?.campos();
        let [(_, s)] = segmentos else {
            return Err(ErrorCifrado::NoSoportado(format!("{} segmentos de datos (se admite uno)", segmentos.len())));
        };
        if texto(s, "type")? != "crypt" || s.campo("integrity").is_some() {
            return Err(ErrorCifrado::NoSoportado(String::from("el segmento no es de cifrado sin integridad")));
        }
        let largo = if texto(s, "size")? == "dynamic" { None } else { Some(numero(s, "size")?) };
        Ok(Segmento {
            inicio: numero(s, "offset")?,
            largo,
            iv: numero(s, "iv_tweak")?,
            cifrado: String::from(texto(s, "encryption")?),
            sector: numero(s, "sector_size")? as usize,
        })
    }

    /// El resumen de la clave del volumen y las ranuras que abren el segmento.
    fn digesto(&self) -> Result<(&str, &Valor), ErrorCifrado> {
        campo(&self.metadatos, "digests")?
            .campos()
            .iter()
            .find(|(_, d)| d.campo("segments").is_some_and(|s| !s.elementos().is_empty()))
            .map(|(n, d)| (n.as_str(), d))
            .ok_or_else(|| mala("ningún resumen de clave corresponde a los datos"))
    }

    pub(crate) fn resumen(&self) -> Result<Resumen, ErrorCifrado> {
        let (_, d) = self.digesto()?;
        if texto(d, "type")? != "pbkdf2" {
            return Err(ErrorCifrado::NoSoportado(format!("el resumen de clave «{}»", texto(d, "type")?)));
        }
        let valor = binario(d, "digest")?;
        if valor.is_empty() {
            return Err(mala("el resumen de la clave está vacío"));
        }
        Ok(Resumen {
            alg: algoritmo(texto(d, "hash")?)?,
            sal: binario(d, "salt")?,
            iteraciones: corto(d, "iterations")?,
            valor,
        })
    }

    /// Las ranuras que abren los datos, con las de prioridad alta primero; las
    /// de prioridad 0 solo se cuentan con `todas`.
    pub(crate) fn ranuras(&self, todas: bool) -> Result<Vec<Descripcion>, ErrorCifrado> {
        let (_, d) = self.digesto()?;
        let del_volumen = campo(d, "keyslots")?.elementos();
        let mut v: Vec<(u64, Descripcion)> = Vec::new();
        for (nombre, r) in campo(&self.metadatos, "keyslots")?.campos() {
            if !del_volumen.iter().any(|x| x.como_texto() == Some(nombre)) || texto(r, "type")? != "luks2" {
                continue;
            }
            let prioridad = r.campo("priority").and_then(Valor::como_u64).unwrap_or(1);
            if prioridad == 0 && !todas {
                continue;
            }
            let (kdf, zona, franjas) = (campo(r, "kdf")?, campo(r, "area")?, campo(r, "af")?);
            let argon = || -> Result<Parametros, ErrorCifrado> {
                Ok(Parametros { memoria_kib: corto(kdf, "memory")?, pasadas: corto(kdf, "time")?, carriles: corto(kdf, "cpus")? })
            };
            let derivacion = match texto(kdf, "type")? {
                "argon2id" => Kdf::Argon2id(argon()?),
                "argon2i" => Kdf::Argon2i(argon()?),
                "pbkdf2" => Kdf::Pbkdf2 { alg: algoritmo(texto(kdf, "hash")?)?, iteraciones: corto(kdf, "iterations")? },
                otro => return Err(ErrorCifrado::NoSoportado(format!("la derivación «{}»", otro))),
            };
            let largo_clave = numero(r, "key_size")? as usize;
            let cuantas = numero(franjas, "stripes")? as usize;
            let largo_clave_zona = numero(zona, "key_size")? as usize;
            let (desde, ancho) = (numero(zona, "offset")?, numero(zona, "size")?);
            let cabe = largo_clave.checked_mul(cuantas).is_some_and(|n| n as u64 <= ancho);
            if !(16..=64).contains(&largo_clave) || !(16..=64).contains(&largo_clave_zona) || cuantas < 2 || !cabe {
                return Err(mala(format!("la ranura {} tiene medidas imposibles", nombre)));
            }
            // El material nunca puede caer sobre las cabeceras ni sobre los datos.
            let fin_ranuras = self.segmento()?.inicio;
            if desde < 2 * self.tamano || desde.checked_add(ancho).is_none_or(|f| f > fin_ranuras) {
                return Err(mala(format!("el material de la ranura {} no está entre la cabecera y los datos", nombre)));
            }
            v.push((
                prioridad,
                Descripcion {
                    numero: nombre.parse().map_err(|_| mala(format!("ranura de nombre «{}»", nombre)))?,
                    kdf: derivacion,
                    sal: binario(kdf, "salt")?,
                    desde,
                    cifrado: String::from(texto(zona, "encryption")?),
                    largo_clave_zona,
                    largo_clave,
                    franjas: cuantas,
                    alg_franjas: algoritmo(texto(franjas, "hash")?)?,
                },
            ));
        }
        v.sort_by_key(|(p, r)| (core::cmp::Reverse(*p), r.numero));
        Ok(v.into_iter().map(|(_, r)| r).collect())
    }

    /// Bytes de una copia tal como se escribe.
    fn copia(&self, cual: Copia, texto_json: &str) -> Result<Vec<u8>, ErrorCifrado> {
        let mut c = vec![0u8; self.tamano as usize];
        c[..BINARIA].copy_from_slice(&self.binaria);
        let (desde, magia) = match cual {
            Copia::Primera => (0, MAGIA),
            Copia::Segunda => (self.tamano, MAGIA_SEGUNDA),
        };
        c[..6].copy_from_slice(&magia);
        c[16..24].copy_from_slice(&self.secuencia.to_be_bytes());
        c[256..264].copy_from_slice(&desde.to_be_bytes());
        // Cada copia tiene su propia sal.
        azar(&mut c[104..168])?;
        // El JSON termina en al menos un cero.
        if texto_json.len() >= c.len() - BINARIA {
            return Err(ErrorCifrado::SinRanuras);
        }
        c[BINARIA..BINARIA + texto_json.len()].copy_from_slice(texto_json.as_bytes());
        let alg = algoritmo(&campo_texto(&c[72..104]))?;
        c[SUMA].fill(0);
        let s = suma(alg, &c);
        c[SUMA.start..SUMA.start + s.len()].copy_from_slice(&s);
        Ok(c)
    }

    /// Escribe las dos copias, una después de que la otra esté en el medio:
    /// primero la que ya estaba mal, para no quedarse nunca sin una buena.
    pub(crate) fn guardar<A: AparatoBloques + ?Sized>(&mut self, ap: &mut A) -> Result<(), ErrorCifrado> {
        let mut t = String::new();
        self.metadatos.escribir(&mut t);
        let orden = match self.danada {
            Some(Copia::Segunda) => [Copia::Segunda, Copia::Primera],
            _ => [Copia::Primera, Copia::Segunda],
        };
        for cual in orden {
            let c = self.copia(cual, &t)?;
            let desde = if cual == Copia::Primera { 0 } else { self.tamano };
            escribir_bytes(ap, desde, &c)?;
            ap.vaciar()?;
        }
        self.danada = None;
        Ok(())
    }

    /// Guarda con el número de secuencia siguiente.
    fn cambiar<A: AparatoBloques + ?Sized>(&mut self, ap: &mut A) -> Result<(), ErrorCifrado> {
        self.secuencia += 1;
        self.guardar(ap)
    }

    /// Crea una ranura que guarda `clave` bajo `frase` y devuelve su número.
    pub(crate) fn agregar<A: AparatoBloques + ?Sized>(
        &mut self,
        ap: &mut A,
        frase: &[u8],
        clave: &[u8],
        kdf: &Kdf,
    ) -> Result<u32, ErrorCifrado> {
        let ocupadas = campo(&self.metadatos, "keyslots")?.campos();
        let libre = (0..RANURAS)
            .find(|n| !ocupadas.iter().any(|(k, _)| k.parse() == Ok(*n)))
            .ok_or(ErrorCifrado::SinRanuras)?;
        // El primer hueco de la zona de ranuras donde quepa el material.
        let ancho = ((clave.len() * af::FRANJAS) as u64).next_multiple_of(4096);
        let mut usadas: Vec<(u64, u64)> = Vec::new();
        for (_, r) in ocupadas {
            let z = campo(r, "area")?;
            usadas.push((numero(z, "offset")?, numero(z, "size")?));
        }
        usadas.sort_unstable();
        let fin = (2 * self.tamano)
            .saturating_add(numero(campo(&self.metadatos, "config")?, "keyslots_size")?)
            .min(self.segmento()?.inicio);
        let mut desde = 2 * self.tamano;
        for (o, n) in usadas {
            if desde.saturating_add(ancho) <= o {
                break;
            }
            desde = desde.max(o.saturating_add(n).next_multiple_of(4096));
        }
        if desde.saturating_add(ancho) > fin {
            return Err(ErrorCifrado::SinRanuras);
        }
        let sal = Secreto::azar(32)?;
        let descripcion = Descripcion {
            numero: libre,
            kdf: *kdf,
            sal: sal.0.clone(),
            desde,
            cifrado: String::from("aes-xts-plain64"),
            largo_clave_zona: 64,
            largo_clave: clave.len(),
            franjas: af::FRANJAS,
            alg_franjas: Algoritmo::Sha256,
        };
        // El material va antes que la cabecera: si se corta, la ranura no existe.
        descripcion.escribir(ap, frase, clave)?;
        ap.vaciar()?;

        let sal = Valor::texto(base64::codificar(&sal.0));
        let derivacion = match kdf {
            Kdf::Argon2id(p) | Kdf::Argon2i(p) => Valor::objeto([
                ("type", Valor::texto(if matches!(kdf, Kdf::Argon2i(_)) { "argon2i" } else { "argon2id" })),
                ("time", Valor::numero(u64::from(p.pasadas))),
                ("memory", Valor::numero(u64::from(p.memoria_kib))),
                ("cpus", Valor::numero(u64::from(p.carriles))),
                ("salt", sal),
            ]),
            Kdf::Pbkdf2 { alg, iteraciones } => Valor::objeto([
                ("type", Valor::texto("pbkdf2")),
                ("hash", Valor::texto(alg.nombre())),
                ("iterations", Valor::numero(u64::from(*iteraciones))),
                ("salt", sal),
            ]),
        };
        let nombre = format!("{}", libre);
        let ranura = Valor::objeto([
            ("type", Valor::texto("luks2")),
            ("key_size", Valor::numero(clave.len() as u64)),
            (
                "af",
                Valor::objeto([
                    ("type", Valor::texto("luks1")),
                    ("stripes", Valor::numero(af::FRANJAS as u64)),
                    ("hash", Valor::texto("sha256")),
                ]),
            ),
            (
                "area",
                Valor::objeto([
                    ("type", Valor::texto("raw")),
                    ("offset", Valor::texto(format!("{}", desde))),
                    ("size", Valor::texto(format!("{}", ancho))),
                    ("encryption", Valor::texto("aes-xts-plain64")),
                    ("key_size", Valor::numero(64)),
                ]),
            ),
            ("kdf", derivacion),
        ]);
        let digesto = String::from(self.digesto()?.0);
        if let Some(r) = self.metadatos.campo_mut("keyslots") {
            r.poner(&nombre, ranura);
        }
        if let Some(Valor::Lista(l)) =
            self.metadatos.campo_mut("digests").and_then(|d| d.campo_mut(&digesto)).and_then(|d| d.campo_mut("keyslots"))
        {
            l.push(Valor::texto(nombre));
        }
        self.cambiar(ap)?;
        Ok(libre)
    }

    /// Destruye el material de la ranura `n` y la quita de la cabecera.
    pub(crate) fn quitar<A: AparatoBloques + ?Sized>(&mut self, ap: &mut A, n: u32) -> Result<(), ErrorCifrado> {
        let ranuras = self.ranuras(true)?;
        let r = ranuras.iter().find(|r| r.numero == n).ok_or(ErrorCifrado::NoHayRanura(n))?;
        if ranuras.len() == 1 {
            return Err(ErrorCifrado::UltimaClave);
        }
        let mut azarosos = vec![0u8; (r.largo_clave * r.franjas).next_multiple_of(4096)];
        azar(&mut azarosos)?;
        escribir_bytes(ap, r.desde, &azarosos)?;
        ap.vaciar()?;
        let nombre = format!("{}", n);
        if let Some(k) = self.metadatos.campo_mut("keyslots") {
            k.quitar(&nombre);
        }
        // Los resúmenes y las fichas que la nombraban dejan de hacerlo.
        for grupo in ["digests", "tokens"] {
            if let Some(Valor::Objeto(cosas)) = self.metadatos.campo_mut(grupo) {
                for (_, cosa) in cosas {
                    if let Some(Valor::Lista(l)) = cosa.campo_mut("keyslots") {
                        l.retain(|x| x.como_texto() != Some(&nombre));
                    }
                }
            }
        }
        self.cambiar(ap)
    }
}

/// Crea un volumen LUKS2 vacío.
pub(crate) fn formatear(ap: &mut dyn AparatoBloques, frase: &[u8], o: &Opciones) -> Result<(), ErrorCifrado> {
    let bloque = ap.tamano_bloque();
    let sector = if o.sector == 0 { bloque } else { o.sector as usize };
    let kdf = o.kdf();
    let opciones = |t: String| Err(ErrorCifrado::Opciones(t));
    if !matches!(sector, 512 | 1024 | 2048 | 4096) || sector < bloque {
        return opciones(format!("sector de {} bytes sobre bloques de {}", sector, bloque));
    }
    if !matches!(o.largo_clave, 32 | 64) {
        return opciones(format!("clave de {} bytes (se admiten 32 y 64)", o.largo_clave));
    }
    if o.etiqueta.len() > 47 {
        return opciones(String::from("la etiqueta pasa de 47 bytes"));
    }
    let ancho = ((o.largo_clave * af::FRANJAS) as u64).next_multiple_of(4096);
    if o.desplazamiento_datos % 4096 != 0 || o.desplazamiento_datos < 2 * TAMANO + ancho {
        return opciones(format!(
            "los datos en el byte {} no dejan sitio a la cabecera y una ranura ({} bytes, en múltiplos de 4096)",
            o.desplazamiento_datos,
            2 * TAMANO + ancho
        ));
    }
    let necesarios = o.desplazamiento_datos + sector as u64;
    if bytes_de(ap) < necesarios {
        return Err(ErrorCifrado::AparatoChico { necesarios, hay: bytes_de(ap) });
    }
    if ap.solo_lectura() {
        return Err(ErrorCifrado::SoloLectura);
    }

    // Nada de lo anterior queda antes de los datos: ni otra cabecera ni las
    // marcas de un sistema de archivos.
    let ceros = vec![0u8; 64 * 1024];
    let mut desde = 0;
    while desde < o.desplazamiento_datos {
        let n = (o.desplazamiento_datos - desde).min(ceros.len() as u64) as usize;
        escribir_bytes(ap, desde, &ceros[..n])?;
        desde += n as u64;
    }
    ap.vaciar()?;

    let clave = Secreto::azar(o.largo_clave)?;
    let sal = Secreto::azar(32)?;
    let mut valor = [0u8; 32];
    pbkdf2(Algoritmo::Sha256, &clave.0, &sal.0, o.iteraciones_resumen, &mut valor)?;

    let mut binaria = vec![0u8; BINARIA];
    binaria[..6].copy_from_slice(&MAGIA);
    binaria[6..8].copy_from_slice(&2u16.to_be_bytes());
    binaria[8..16].copy_from_slice(&TAMANO.to_be_bytes());
    binaria[24..24 + o.etiqueta.len()].copy_from_slice(o.etiqueta.as_bytes());
    binaria[72..78].copy_from_slice(b"sha256");
    let mut u = [0u8; 16];
    azar(&mut u)?;
    u[6] = (u[6] & 0x0f) | 0x40;
    u[8] = (u[8] & 0x3f) | 0x80;
    let mut uuid = String::new();
    for (i, b) in u.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            uuid.push('-');
        }
        uuid.push_str(&format!("{:02x}", b));
    }
    binaria[168..204].copy_from_slice(uuid.as_bytes());

    let metadatos = Valor::objeto([
        ("keyslots", Valor::objeto([])),
        ("tokens", Valor::objeto([])),
        (
            "segments",
            Valor::objeto([(
                "0",
                Valor::objeto([
                    ("type", Valor::texto("crypt")),
                    ("offset", Valor::texto(format!("{}", o.desplazamiento_datos))),
                    ("size", Valor::texto("dynamic")),
                    ("iv_tweak", Valor::texto("0")),
                    ("encryption", Valor::texto("aes-xts-plain64")),
                    ("sector_size", Valor::numero(sector as u64)),
                ]),
            )]),
        ),
        (
            "digests",
            Valor::objeto([(
                "0",
                Valor::objeto([
                    ("type", Valor::texto("pbkdf2")),
                    ("keyslots", Valor::Lista(Vec::new())),
                    ("segments", Valor::Lista(vec![Valor::texto("0")])),
                    ("hash", Valor::texto("sha256")),
                    ("iterations", Valor::numero(u64::from(o.iteraciones_resumen))),
                    ("salt", Valor::texto(base64::codificar(&sal.0))),
                    ("digest", Valor::texto(base64::codificar(&valor))),
                ]),
            )]),
        ),
        (
            "config",
            Valor::objeto([
                ("json_size", Valor::texto(format!("{}", TAMANO - BINARIA as u64))),
                ("keyslots_size", Valor::texto(format!("{}", o.desplazamiento_datos - 2 * TAMANO))),
            ]),
        ),
    ]);
    let mut cabecera = Luks2 {
        tamano: TAMANO,
        secuencia: 0,
        etiqueta: o.etiqueta.clone(),
        uuid,
        metadatos,
        danada: None,
        binaria,
    };
    // Agregar la primera ranura escribe también la cabecera.
    cabecera.agregar(ap, frase, &clave.0, &kdf)?;
    Ok(())
}
