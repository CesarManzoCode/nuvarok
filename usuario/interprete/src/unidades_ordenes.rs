//! Las órdenes de las unidades ópticas, de cinta y los cambiadores.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use archivos::protocolo::abrir;
use archivos::{Archivo, Cliente as Archivos};
use cinta::{Descifrado, Gravedad, Lectura, ModoCifrado, Saltar, TipoElemento};
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use disco::{Cliente as Disco, MAX_BYTES_CRUDA, MAX_BYTES_DATOS, Medio, Objetivo, Unidad as Aparato};
use entorno::ancla::{Unidad, clase_unidad};
use optica::{CLASES, Cue, FormatoCue, Grabacion, MIN_PISTA, Optica, PistaEntera, SECTOR, SECTOR_AUDIO, SesionEntera, TextosDisco, TipoPista, TramoCue};
use scsi::mmc::{PISTA_SALIDA, nombre_perfil};

use crate::archivos_ordenes::tamano;
use crate::consola::{CORTADO, Consola};
use crate::shell::{Es, Hecho, Shell};

const MARCAS: [&str; 7] = ["--cerrar", "--completo", "--simular", "--seguir", "--verificar", "--dentro", "--entera"];
const CON_VALOR: [&str; 3] = ["--unidad", "--velocidad", "--bloque"];
/// Sectores de audio de una lectura.
const TANDA_AUDIO: usize = 13;
/// Lo que se escribe en la cinta de una vez, con bloques variables: cada tanda es
/// un bloque.
const BLOQUE_CINTA: usize = 64 * 1024;
/// Lo que la capacidad que dice una unidad puede pasarse del último sector con
/// datos (I-129).
const SOBRAN: u64 = 75;
const PLAZO_LISTA_MS: u64 = 120_000;

#[derive(Default)]
struct Pedido<'a> {
    sueltos: Vec<&'a str>,
    marcas: Vec<&'a str>,
    unidad: Option<u32>,
    velocidad: Option<u32>,
    bloque: Option<u32>,
}

impl<'a> Pedido<'a> {
    fn de(args: &'a [String], orden: &str) -> Result<Pedido<'a>, String> {
        let mut p = Pedido::default();
        let mut resto = args.iter().map(String::as_str);
        while let Some(a) = resto.next() {
            if MARCAS.contains(&a) {
                p.marcas.push(a);
            } else if CON_VALOR.contains(&a) {
                let v = resto.next().ok_or_else(|| format!("a {} le falta su valor", a))?;
                let n = Some(numero(v)?);
                match a {
                    "--unidad" => p.unidad = n,
                    "--velocidad" => p.velocidad = n,
                    _ => p.bloque = n,
                }
            } else if a.starts_with("--") {
                return Err(format!("no hay una opción «{}» (ver «ayuda {}»)", a, orden));
            } else {
                p.sueltos.push(a);
            }
        }
        Ok(p)
    }

    fn marca(&self, m: &str) -> bool {
        self.marcas.contains(&m)
    }

    fn velocidad(&self) -> Result<u16, String> {
        self.velocidad.map_or(Ok(0xffff), |v| u16::try_from(v).map_err(|_| format!("{} kB/s no cabe: hasta 65535", v)))
    }
}

fn numero<N: core::str::FromStr>(t: &str) -> Result<N, String> {
    t.parse().map_err(|_| format!("«{}» no es un número que valga aquí", t))
}

fn mal(f: FalloOrden) -> String {
    f.to_string()
}

/// Lo que mide una partición de cinta: `50G`, `800M`, `2T`; `resto`, lo que quede.
fn medida(t: &str) -> Result<Option<u64>, String> {
    if t == "resto" {
        return Ok(None);
    }
    let (cifras, por) = match t.char_indices().last() {
        Some((i, 'M' | 'm')) => (&t[..i], 1_000_000),
        Some((i, 'G' | 'g')) => (&t[..i], 1_000_000_000),
        Some((i, 'T' | 't')) => (&t[..i], 1_000_000_000_000),
        _ => return Err(format!("«{}»: el tamaño va como 800M, 50G, 2T o «resto»", t)),
    };
    let bytes = numero::<u64>(cifras)?.checked_mul(por).filter(|b| *b != 0).ok_or_else(|| format!("«{}» no es un tamaño que valga", t))?;
    Ok(Some(bytes))
}

fn si_no(t: &str) -> Result<bool, String> {
    match t {
        "si" | "sí" => Ok(true),
        "no" => Ok(false),
        _ => Err(format!("«{}» no es si ni no", t)),
    }
}

/// El avance de algo largo, en el mismo renglón de la pantalla.
struct Avance<'a> {
    consola: &'a Consola,
    que: &'a str,
    ultimo: u64,
}

impl<'a> Avance<'a> {
    fn nuevo(consola: &'a Consola, que: &'a str) -> Avance<'a> {
        Avance { consola, que, ultimo: u64::MAX }
    }

    fn va(&mut self, hecho: u64, total: u64) {
        let ciento = u128::from(hecho) * 100 / u128::from(total.max(1));
        let ciento = ciento.min(100) as u64;
        if ciento != self.ultimo {
            self.ultimo = ciento;
            self.consola.escribir(&format!("\r{}: {} %", self.que, ciento));
        }
    }
}

impl Drop for Avance<'_> {
    fn drop(&mut self) {
        if self.ultimo != u64::MAX {
            self.consola.escribir("\n");
        }
    }
}

/// Un tramo de un archivo que se manda a una unidad.
struct Fuente<'a> {
    archivo: &'a Archivo<'a>,
    ruta: &'a str,
    desde: u64,
    largo: u64,
    hecho: u64,
    avance: Avance<'a>,
}

impl Fuente<'_> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, FalloOrden> {
        self.avance.consola.seguir().map_err(|e| FalloOrden::nuevo(ClaseFallo::Cancelada, e))?;
        let cabe = (destino.len() as u64).min(self.largo - self.hecho) as usize;
        if cabe == 0 {
            return Ok(0);
        }
        let n = self
            .archivo
            .leer_en(self.desde + self.hecho, &mut destino[..cabe])
            .map_err(|e| FalloOrden::nuevo(ClaseFallo::Argumento, format!("{}: {}", self.ruta, e)))?;
        if n == 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{}: el archivo se acortó", self.ruta)));
        }
        self.hecho += n as u64;
        self.avance.va(self.hecho, self.largo);
        Ok(n)
    }
}

/// Un archivo abierto del que salen partes de una sesión.
struct Origen<'a> {
    archivo: Archivo<'a>,
    ruta: String,
    /// Dónde empiezan sus datos y cuántos son.
    desde: u64,
    largo: u64,
    al_reves: bool,
}

/// Lo que se graba de una vez: trozos de varios archivos y silencios, seguidos.
struct Cadena<'a> {
    origenes: &'a [Origen<'a>],
    tramos: &'a [TramoCue],
    sector: u64,
    /// En qué tramo va y cuánto lleva de él.
    va: usize,
    hecho: u64,
    escrito: u64,
    total: u64,
    avance: Avance<'a>,
}

impl<'a> Cadena<'a> {
    fn nueva(origenes: &'a [Origen<'a>], tramos: &'a [TramoCue], sector: usize, avance: Avance<'a>) -> Cadena<'a> {
        let sector = sector as u64;
        let total = tramos.iter().map(|t| u64::from(t.sectores) * sector).sum();
        Cadena { origenes, tramos, sector, va: 0, hecho: 0, escrito: 0, total, avance }
    }

    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, FalloOrden> {
        self.avance.consola.seguir().map_err(|e| FalloOrden::nuevo(ClaseFallo::Cancelada, e))?;
        let Some(t) = self.tramos.get(self.va) else { return Ok(0) };
        let mide = u64::from(t.sectores) * self.sector;
        let cabe = (destino.len() as u64).min(mide - self.hecho) as usize;
        let destino = &mut destino[..cabe];
        destino.fill(0);
        if let Some(o) = t.archivo.and_then(|i| self.origenes.get(i)) {
            // El último sector de un archivo puede no llenarse: queda en ceros.
            let en = u64::from(t.desde) * self.sector + self.hecho;
            let hay = (cabe as u64).min(o.largo.saturating_sub(en)) as usize;
            let mut leido = 0;
            while leido < hay {
                let n = o
                    .archivo
                    .leer_en(o.desde + en + leido as u64, &mut destino[leido..hay])
                    .map_err(|e| FalloOrden::nuevo(ClaseFallo::Argumento, format!("{}: {}", o.ruta, e)))?;
                if n == 0 {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{}: el archivo se acortó", o.ruta)));
                }
                leido += n;
            }
            if o.al_reves {
                destino.chunks_exact_mut(2).for_each(|m| m.swap(0, 1));
            }
        }
        self.hecho += cabe as u64;
        if self.hecho >= mide {
            (self.va, self.hecho) = (self.va + 1, 0);
        }
        self.escrito += cabe as u64;
        self.avance.va(self.escrito, self.total);
        Ok(cabe)
    }
}

fn largo_de(a: &Archivo<'_>, ruta: &str) -> Result<u64, String> {
    a.atributos().map(|x| x.tamano).map_err(|e| format!("{}: {}", ruta, e))
}

fn crear<'a>(fs: &'a Archivos, ruta: &str) -> Result<Archivo<'a>, String> {
    // Sin pisar nada: una copia larga encima de otra se nota cuando ya no hay remedio.
    fs.abrir(ruta, abrir::ESCRIBIR | abrir::CREAR | abrir::EXCLUSIVO, 0o644).map_err(|e| format!("{}: {}", ruta, e))
}

fn escribir_todo(a: &Archivo<'_>, ruta: &str, mut datos: &[u8]) -> Result<(), String> {
    while !datos.is_empty() {
        match a.escribir(datos).map_err(|e| format!("{}: {}", ruta, e))? {
            0 => return Err(format!("{}: no admite más datos", ruta)),
            n => datos = &datos[n..],
        }
    }
    Ok(())
}

/// Dónde están las muestras de un WAV de los que caben en un CD: 44.1 kHz,
/// 16 bits, estéreo, sin comprimir. Desde qué byte y cuántos.
fn muestras_wav(a: &Archivo<'_>, ruta: &str) -> Result<(u64, u64), String> {
    let total = largo_de(a, ruta)?;
    let leer = |en: u64, b: &mut [u8]| -> Result<(), String> {
        let mut hecho = 0;
        while hecho < b.len() {
            match a.leer_en(en + hecho as u64, &mut b[hecho..]).map_err(|e| format!("{}: {}", ruta, e))? {
                0 => return Err(format!("{}: el WAV está cortado", ruta)),
                n => hecho += n,
            }
        }
        Ok(())
    };
    let mut cabeza = [0u8; 12];
    leer(0, &mut cabeza)?;
    if &cabeza[..4] != b"RIFF" || &cabeza[8..] != b"WAVE" {
        return Err(format!("{}: no es un WAV", ruta));
    }
    let (mut en, mut vale) = (12u64, false);
    while en.saturating_add(8) <= total {
        let mut c = [0u8; 8];
        leer(en, &mut c)?;
        let largo = u64::from(u32::from_le_bytes([c[4], c[5], c[6], c[7]]));
        en += 8;
        match &c[..4] {
            b"fmt " => {
                let mut f = [0u8; 16];
                leer(en, &mut f)?;
                let (codigo, canales) = (u16::from_le_bytes([f[0], f[1]]), u16::from_le_bytes([f[2], f[3]]));
                let (hz, bits) = (u32::from_le_bytes([f[4], f[5], f[6], f[7]]), u16::from_le_bytes([f[14], f[15]]));
                // 0xfffe: la forma larga, que con 16 bits estéreo es lo mismo.
                vale = matches!(codigo, 1 | 0xfffe) && canales == 2 && hz == 44_100 && bits == 16;
                if !vale {
                    return Err(format!("{}: tiene {} canales, {} Hz y {} bits; un CD pide 2, 44100 y 16 sin comprimir", ruta, canales, hz, bits));
                }
            }
            b"data" if vale => {
                let largo = largo.min(total - en);
                return if largo == 0 { Err(format!("{}: no tiene muestras", ruta)) } else { Ok((en, largo)) };
            }
            _ => {}
        }
        // Los trozos empiezan en byte par.
        en = en.saturating_add(largo).saturating_add(largo & 1);
    }
    Err(format!("{}: el WAV no tiene muestras", ruta))
}

fn cabecera_wav(bytes: u32) -> [u8; 44] {
    let mut c = [0u8; 44];
    c[..4].copy_from_slice(b"RIFF");
    c[4..8].copy_from_slice(&bytes.saturating_add(36).to_le_bytes());
    c[8..16].copy_from_slice(b"WAVEfmt ");
    c[16..20].copy_from_slice(&16u32.to_le_bytes());
    c[20..22].copy_from_slice(&1u16.to_le_bytes());
    c[22..24].copy_from_slice(&2u16.to_le_bytes());
    c[24..28].copy_from_slice(&44_100u32.to_le_bytes());
    c[28..32].copy_from_slice(&176_400u32.to_le_bytes());
    c[32..34].copy_from_slice(&4u16.to_le_bytes());
    c[34..36].copy_from_slice(&16u16.to_le_bytes());
    c[36..40].copy_from_slice(b"data");
    c[40..].copy_from_slice(&bytes.to_le_bytes());
    c
}

/// Minutos y segundos de unos sectores de audio (75 por segundo).
fn duracion(sectores: u32) -> String {
    format!("{}:{:02}", sectores / 75 / 60, sectores / 75 % 60)
}

/// Una clave escrita en hexadecimal.
fn de_hex(t: &[u8]) -> Option<Vec<u8>> {
    let cifra = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    if t.is_empty() || t.len() % 2 != 0 {
        return None;
    }
    t.chunks_exact(2).map(|p| Some(cifra(p[0])? << 4 | cifra(p[1])?)).collect()
}

impl Shell {
    pub fn orden_unidades(&mut self, orden: &str, args: &[String], es: &mut Es) -> Hecho {
        let p = Pedido::de(args, orden)?;
        match orden {
            "unidades" => self.unidades(es),
            "expulsar" => self.expulsar(&p, es),
            "optica" => self.optica(&p, es),
            "grabar" => self.grabar(&p, es),
            "cinta" => self.cinta(&p, es),
            _ => self.cambiador(&p, es),
        }
    }

    fn unidades(&self, es: &mut Es) -> Hecho {
        let todas = self.ancla.unidades().map_err(|f| f.to_string())?;
        if todas.is_empty() {
            self.linea(es, "no hay unidades ópticas ni de cinta");
        }
        for u in todas {
            let clase = match u.clase {
                clase_unidad::OPTICA => "óptica",
                clase_unidad::CINTA => "cinta",
                clase_unidad::CAMBIADOR => "cambiador",
                _ => "otra",
            };
            let medio = match (u.clase, u.con_medio, u.bytes) {
                (clase_unidad::OPTICA, false, _) => String::from("sin disco"),
                (clase_unidad::OPTICA, _, 0) => String::from("con un disco sin datos que leer"),
                (clase_unidad::OPTICA, ..) => tamano(u.bytes),
                _ => String::new(),
            };
            let donde = if u.punto.is_empty() { String::new() } else { format!("  en {}", u.punto) };
            self.linea(es, &format!("{:>3}  {:<10} {:<32} {}{}", u.id, clase, u.nombre, medio, donde));
        }
        Ok(())
    }

    /// La unidad pedida o la única de esa clase.
    fn elegir_unidad(&self, clase: u32, cual: Option<u32>) -> Result<Unidad, String> {
        let mut suyas: Vec<Unidad> = self.ancla.unidades().map_err(|f| f.to_string())?.into_iter().filter(|u| u.clase == clase).collect();
        let nombre = match clase {
            clase_unidad::OPTICA => "óptica",
            clase_unidad::CINTA => "de cinta",
            _ => "de cambio",
        };
        if let Some(id) = cual {
            return suyas.into_iter().find(|u| u.id == id).ok_or_else(|| format!("no hay una unidad {} {} (ver «unidades»)", nombre, id));
        }
        match suyas.len() {
            0 => Err(format!("no hay ninguna unidad {}", nombre)),
            1 => Ok(suyas.remove(0)),
            _ => Err(format!("hay varias unidades {}: diga cuál (ver «unidades»)", nombre)),
        }
    }

    /// La conexión con una unidad: entera, o solo para mirar y mover el disco.
    fn tomar_unidad(&self, u: &Unidad, entera: bool, desmontar: bool) -> Result<Disco, String> {
        self.ancla.unidad(u.id, entera, desmontar).map(Disco::nuevo).map_err(|f| f.to_string())
    }

    fn expulsar(&mut self, p: &Pedido<'_>, es: &mut Es) -> Hecho {
        let cual = match p.sueltos[..] {
            [] => p.unidad,
            [id] => Some(numero(id)?),
            _ => return Err(String::from("ver «ayuda expulsar»")),
        };
        let u = self.elegir_unidad(clase_unidad::OPTICA, cual)?;
        let cerrar = p.marca("--cerrar");
        let d = self.tomar_unidad(&u, false, !cerrar)?;
        let que = if cerrar { Medio::Cargar } else { Medio::Expulsar };
        d.medio(u.id, que).map_err(|e| format!("la unidad {} «{}» no obedeció: {} ({:?})", u.id, u.nombre, e.nombre(), e))?;
        self.linea(es, if cerrar { "bandeja cerrada" } else { "expulsado" });
        Ok(())
    }

    // --- Ópticas ---------------------------------------------------------------------------

    fn optica(&mut self, p: &Pedido<'_>, es: &mut Es) -> Hecho {
        let u = self.elegir_unidad(clase_unidad::OPTICA, p.unidad)?;
        match p.sueltos[..] {
            [] | ["ver"] => {
                let d = self.tomar_unidad(&u, true, false)?;
                self.ver_optico(&mut d.optica(u.id), es)
            }
            ["copiar", destino] => {
                let d = self.tomar_unidad(&u, false, false)?;
                self.copiar_optico(&d, &u, destino, es)
            }
            ["audio", carpeta] => {
                let d = self.tomar_unidad(&u, true, false)?;
                self.extraer_audio(&mut d.optica(u.id), carpeta, None, es)
            }
            ["audio", carpeta, pista] => {
                let d = self.tomar_unidad(&u, true, false)?;
                self.extraer_audio(&mut d.optica(u.id), carpeta, Some(numero(pista)?), es)
            }
            [accion @ ("bloquear" | "soltar")] => {
                let d = self.tomar_unidad(&u, false, false)?;
                d.medio(u.id, Medio::Bloquear(accion == "bloquear")).map_err(|e| format!("la unidad no obedeció: {} ({:?})", e.nombre(), e))
            }
            ["velocidad", kb] => {
                let d = self.tomar_unidad(&u, true, false)?;
                d.optica(u.id).velocidad(numero(kb)?, p.velocidad()?).map_err(mal)
            }
            _ => Err(String::from("ver «ayuda optica»")),
        }
    }

    fn ver_optico(&self, o: &mut Optica<Aparato<'_>>, es: &mut Es) -> Hecho {
        let m = o.medio().map_err(mal)?;
        self.linea(es, &format!("{}, {}", nombre_perfil(m.perfil), tamano(m.sectores.saturating_mul(SECTOR as u64))));
        let admite: Vec<&str> = m.perfiles.iter().map(|x| nombre_perfil(*x)).collect();
        self.linea(es, &format!("la unidad admite: {}", admite.join(", ")));
        if let Some(d) = &m.disco {
            let estado = ["en blanco", "abierto a otra sesión", "cerrado", "de otra clase"][usize::from(d.estado & 3)];
            let regrabable = if d.regrabable { ", regrabable" } else { "" };
            self.linea(es, &format!("disco {}{}, {} sesiones", estado, regrabable, d.sesiones));
        }
        // Un disco en blanco no tiene índice.
        if let Ok(pistas) = o.pistas() {
            for par in pistas.windows(2) {
                let sectores = par[1].lba.saturating_sub(par[0].lba);
                let que = if par[0].datos {
                    format!("datos  {}", tamano(u64::from(sectores) * SECTOR as u64))
                } else {
                    format!("audio  {}", duracion(sectores))
                };
                self.linea(es, &format!("pista {:>2}  desde {:>8}  {}", par[0].numero, par[0].lba, que));
            }
        }
        // Solo lo traen algunos CD de audio.
        if m.es_cd()
            && let Ok(b) = o.texto_cd()
        {
            self.ver_textos(&TextosDisco::leer(&b), es);
        }
        if !m.es_cd()
            && !m.es_bd()
            && let Ok(x) = o.proteccion()
            && x.cifrado
        {
            self.linea(es, "el disco declara protección contra copia (CSS o CPPM): su contenido va cifrado");
        }
        Ok(())
    }

    fn ver_textos(&self, t: &TextosDisco, es: &mut Es) {
        for (i, textos) in core::iter::once(&t.disco).chain(&t.pistas).enumerate() {
            let hay: Vec<String> = CLASES.iter().zip(textos).filter(|x| !x.1.is_empty()).map(|(que, x)| format!("{}: {}", que, x)).collect();
            if !hay.is_empty() {
                let de = if i == 0 { String::from("texto del disco") } else { format!("texto de la pista {}", i) };
                self.linea(es, &format!("{}: {}", de, hay.join("; ")));
            }
        }
    }

    /// El disco entero a un archivo, sector por sector.
    fn copiar_optico(&self, d: &Disco, u: &Unidad, destino: &str, es: &mut Es) -> Hecho {
        let del_disco = |e: biblioteca::Error| format!("la unidad {}: {} ({:?})", u.id, e.nombre(), e);
        let lista = d.listar().map_err(del_disco)?;
        let i = lista.iter().find(|i| i.indice == u.id).ok_or("la unidad ya no está")?;
        let (total, sector) = (i.sectores, i.tamano_sector as usize);
        if total == 0 || sector == 0 {
            return Err(String::from("no hay un disco con datos que copiar"));
        }
        let ruta = self.ruta(destino);
        let fs = self.fs();
        let salida = crear(&fs, &ruta)?;
        let mut b = vec![0u8; (MAX_BYTES_DATOS / sector).max(1) * sector];
        let mut avance = Avance::nuevo(&self.consola, "copiando");
        let mut lba = 0u64;
        while lba < total {
            self.consola.seguir().inspect_err(|_| self.aviso(&format!("{} quedó a medias", ruta)))?;
            let n = ((b.len() / sector) as u64).min(total - lba);
            let trozo = &mut b[..n as usize * sector];
            if let Err(primero) = d.leer(Objetivo::disco(u.id), lba, trozo) {
                // De uno en uno, para salvar los buenos y saber cuál es el malo.
                for (k, s) in trozo.chunks_exact_mut(sector).enumerate() {
                    let este = lba + k as u64;
                    if d.leer(Objetivo::disco(u.id), este, s).is_ok() {
                        escribir_todo(&salida, &ruta, s)?;
                        continue;
                    }
                    if total - este <= SOBRAN {
                        drop(avance);
                        self.linea(es, &format!("los últimos {} sectores no se leen: la unidad puede contar hasta 75 que no son datos, o estar dañado el final del disco", total - este));
                        return self.terminar_copia(&salida, &ruta, este * sector as u64, es);
                    }
                    return Err(format!("el sector {} no se pudo leer: {}; {} quedó a medias", este, del_disco(primero), ruta));
                }
            } else {
                escribir_todo(&salida, &ruta, trozo)?;
            }
            lba += n;
            avance.va(lba, total);
        }
        drop(avance);
        self.terminar_copia(&salida, &ruta, total * sector as u64, es)
    }

    fn terminar_copia(&self, a: &Archivo<'_>, ruta: &str, bytes: u64, es: &mut Es) -> Hecho {
        a.vaciar().map_err(|e| format!("{}: {}", ruta, e))?;
        self.linea(es, &format!("{}: {}", ruta, tamano(bytes)));
        Ok(())
    }

    fn extraer_audio(&self, o: &mut Optica<Aparato<'_>>, carpeta: &str, cual: Option<u8>, es: &mut Es) -> Hecho {
        let pistas = o.pistas().map_err(mal)?;
        let carpeta = self.ruta(carpeta);
        let fs = self.fs();
        if fs.atributos(&carpeta).is_err() {
            fs.crear_directorio(&carpeta, 0o755).map_err(|e| format!("{}: {}", carpeta, e))?;
        }
        let mut hechas = 0;
        let mut b = vec![0u8; TANDA_AUDIO * SECTOR_AUDIO];
        for par in pistas.windows(2) {
            let (pista, fin) = (par[0], par[1].lba);
            if pista.datos || pista.numero == PISTA_SALIDA || cual.is_some_and(|c| c != pista.numero) {
                continue;
            }
            // La siguiente puede ser de otra sesión, con su separación en medio:
            // lo que mide la pista lo sabe la unidad.
            let medida = o.pista_detalle(u32::from(pista.numero)).map_or(0, |d| d.sectores);
            let hasta_la_otra = fin.saturating_sub(pista.lba);
            let sectores = if medida == 0 { hasta_la_otra } else { medida.min(hasta_la_otra) };
            let ruta = format!("{}/pista-{:02}.wav", carpeta, pista.numero);
            let salida = crear(&fs, &ruta)?;
            let bytes = u32::try_from(u64::from(sectores) * SECTOR_AUDIO as u64).map_err(|_| format!("la pista {} no cabe en un WAV", pista.numero))?;
            escribir_todo(&salida, &ruta, &cabecera_wav(bytes))?;
            let que = format!("pista {} ({})", pista.numero, duracion(sectores));
            let mut avance = Avance::nuevo(&self.consola, &que);
            let mut va = 0u32;
            while va < sectores {
                self.consola.seguir().inspect_err(|_| self.aviso(&format!("{} quedó a medias", ruta)))?;
                let n = (sectores - va).min(TANDA_AUDIO as u32);
                let trozo = &mut b[..n as usize * SECTOR_AUDIO];
                o.leer_audio(pista.lba.saturating_add(va), trozo).map_err(|f| format!("{}; {} quedó a medias", f, ruta))?;
                escribir_todo(&salida, &ruta, trozo)?;
                va += n;
                avance.va(u64::from(va), u64::from(sectores));
            }
            drop(avance);
            self.terminar_copia(&salida, &ruta, u64::from(bytes) + 44, es)?;
            hechas += 1;
        }
        if hechas == 0 { Err(String::from("no hay pistas de audio que extraer")) } else { Ok(()) }
    }

    // --- Grabar ----------------------------------------------------------------------------

    fn grabar(&mut self, p: &Pedido<'_>, es: &mut Es) -> Hecho {
        let u = self.elegir_unidad(clase_unidad::OPTICA, p.unidad)?;
        let g = Grabacion { simular: p.marca("--simular"), seguir: p.marca("--seguir"), velocidad: p.velocidad()? };
        match p.sueltos[..] {
            ["formatos"] => {
                let d = self.tomar_unidad(&u, true, false)?;
                for (i, f) in d.optica(u.id).formatos().map_err(mal)?.iter().enumerate() {
                    let bytes = tamano(u64::from(f.sectores) * SECTOR as u64);
                    self.linea(es, &format!("{:>2}  tipo {:#04x}  {:>10}", i + 1, f.tipo, bytes));
                }
                Ok(())
            }
            ["formatear", cual] => {
                let cual: usize = numero(cual)?;
                let d = self.tomar_unidad(&u, true, true)?;
                let mut o = d.optica(u.id);
                let formatos = o.formatos().map_err(mal)?;
                let f = cual.checked_sub(1).and_then(|i| formatos.get(i)).ok_or("no hay ese formato (ver «grabar formatos»)")?;
                self.consola.confirmar(&format!("Se da formato al disco de la unidad {} ({}): se pierde todo lo que tiene.", u.id, o.describir()))?;
                let mut avance = Avance::nuevo(&self.consola, "formateando");
                o.formatear(f, &mut |v| avance.va(u64::from(v), 65536)).map_err(mal)?;
                drop(avance);
                self.linea(es, "formateado");
                Ok(())
            }
            ["borrar"] => {
                let d = self.tomar_unidad(&u, true, true)?;
                let mut o = d.optica(u.id);
                self.consola.confirmar(&format!("Se borra el disco de la unidad {} ({}): se pierde todo lo que tiene.", u.id, o.describir()))?;
                let mut avance = Avance::nuevo(&self.consola, "borrando");
                o.borrar(!p.marca("--completo"), &mut |v| avance.va(u64::from(v), 65536)).map_err(mal)?;
                drop(avance);
                self.linea(es, "borrado");
                Ok(())
            }
            ["datos", imagen] => self.grabar_pistas(p, &u, &g, TipoPista::Datos, &[imagen], es),
            ["audio", ref pistas @ ..] if !pistas.is_empty() => self.grabar_pistas(p, &u, &g, TipoPista::Audio, pistas, es),
            ["cue", plano] => self.grabar_cue(p, &u, &g, plano, es),
            _ => Err(String::from("ver «ayuda grabar»")),
        }
    }

    fn grabar_pistas(&self, p: &Pedido<'_>, u: &Unidad, g: &Grabacion, tipo: TipoPista, rutas: &[&str], es: &mut Es) -> Hecho {
        let verificar = p.marca("--verificar");
        if verificar && (g.simular || tipo == TipoPista::Audio) {
            return Err(String::from("solo se verifica una grabación de datos de verdad"));
        }
        // Todo lo que puede fallar por los archivos, antes de tocar el disco.
        let fs = self.fs();
        let mut pistas = Vec::new();
        for r in rutas {
            let ruta = self.ruta(r);
            let a = fs.abrir_lectura(&ruta).map_err(|e| format!("{}: {}", ruta, e))?;
            let (desde, largo) = if tipo == TipoPista::Audio { muestras_wav(&a, &ruta)? } else { (0, largo_de(&a, &ruta)?) };
            if largo == 0 {
                return Err(format!("{}: está vacío", ruta));
            }
            pistas.push((a, ruta, desde, largo));
        }
        let sector = if tipo == TipoPista::Audio { SECTOR_AUDIO } else { SECTOR } as u64;
        if p.marca("--entera") {
            let mut s = SesionEntera { tipo, primera: 1, pistas: Vec::new(), catalogo: None, textos: Vec::new() };
            let (mut origenes, mut tramos) = (Vec::new(), Vec::new());
            for (archivo, ruta, desde, largo) in pistas {
                let mide = u32::try_from(largo.div_ceil(sector)).map_err(|_| format!("{}: no cabe en un disco", ruta))?;
                // Una pista corta se completa con ceros.
                let sectores = mide.max(MIN_PISTA);
                tramos.push(TramoCue { archivo: Some(origenes.len()), desde: 0, sectores });
                s.pistas.push(PistaEntera { sectores, ..PistaEntera::default() });
                origenes.push(Origen { archivo, ruta, desde, largo, al_reves: false });
            }
            return self.grabar_entera(p, u, g, &s, &origenes, &tramos, es);
        }
        let sectores: u64 = pistas.iter().map(|x| x.3.div_ceil(sector)).sum();
        self.grabar_en(p, u, g, sectores, sector, &mut |o| self.grabar_y_cerrar(o, g, tipo, &pistas, verificar), es)
    }

    /// Un disco descrito por un plano `.cue`, con sus pausas y sus textos.
    fn grabar_cue(&self, p: &Pedido<'_>, u: &Unidad, g: &Grabacion, plano: &str, es: &mut Es) -> Hecho {
        let ruta = self.ruta(plano);
        let fs = self.fs();
        let crudo = fs.leer_todo(&ruta).map_err(|e| format!("{}: {}", ruta, e))?;
        // Los de antes de UTF-8 vienen en la letra de Windows, casi igual a ISO 8859-1.
        let texto = String::from_utf8(crudo).unwrap_or_else(|e| e.as_bytes().iter().map(|b| char::from(*b)).collect());
        let cue = Cue::leer(&texto).map_err(|f| format!("{}: {}", ruta, f))?;
        if p.marca("--verificar") && (g.simular || cue.tipo == TipoPista::Audio) {
            return Err(String::from("solo se verifica una grabación de datos de verdad"));
        }
        let sector = if cue.tipo == TipoPista::Audio { SECTOR_AUDIO } else { SECTOR } as u64;
        // Los archivos se nombran desde la carpeta del plano.
        let carpeta = ruta.rsplit_once('/').map_or("", |x| x.0);
        let (mut origenes, mut miden) = (Vec::new(), Vec::new());
        for a in &cue.archivos {
            let suya = if a.nombre.starts_with('/') { a.nombre.clone() } else { format!("{}/{}", carpeta, a.nombre) };
            let archivo = fs.abrir_lectura(&suya).map_err(|e| format!("{}: {}", suya, e))?;
            let (desde, largo) = if a.formato == FormatoCue::Wav { muestras_wav(&archivo, &suya)? } else { (0, largo_de(&archivo, &suya)?) };
            miden.push(u32::try_from(largo.div_ceil(sector)).map_err(|_| format!("{}: no cabe en un disco", suya))?);
            origenes.push(Origen { archivo, ruta: suya, desde, largo, al_reves: a.formato == FormatoCue::CrudoAlReves });
        }
        let (s, tramos) = cue.armar(&miden).map_err(|f| format!("{}: {}", ruta, f))?;
        self.grabar_entera(p, u, g, &s, &origenes, &tramos, es)
    }

    fn grabar_entera(&self, p: &Pedido<'_>, u: &Unidad, g: &Grabacion, s: &SesionEntera, origenes: &[Origen<'_>], tramos: &[TramoCue], es: &mut Es) -> Hecho {
        let sector = if s.tipo == TipoPista::Audio { SECTOR_AUDIO } else { SECTOR };
        let mut hacer = |o: &mut Optica<Aparato<'_>>| -> Result<(), FalloOrden> {
            let mut c = Cadena::nueva(origenes, tramos, sector, Avance::nuevo(&self.consola, "grabando"));
            o.grabar_sesion(g, s, &mut |b| c.leer(b))?;
            drop(c);
            if p.marca("--verificar") {
                let mut c = Cadena::nueva(origenes, tramos, sector, Avance::nuevo(&self.consola, "verificando"));
                o.verificar(0, &mut |b| c.leer(b))?;
            }
            Ok(())
        };
        self.grabar_en(p, u, g, s.sectores(), sector as u64, &mut hacer, es)
    }

    /// Lo común de toda grabación: que quepa, confirmarla, que nadie saque el
    /// disco y decir cómo quedó.
    fn grabar_en(
        &self,
        p: &Pedido<'_>,
        u: &Unidad,
        g: &Grabacion,
        sectores: u64,
        sector: u64,
        hacer: &mut dyn FnMut(&mut Optica<Aparato<'_>>) -> Result<(), FalloOrden>,
        es: &mut Es,
    ) -> Hecho {
        let d = self.tomar_unidad(u, true, true)?;
        let mut o = d.optica(u.id);
        let m = o.medio().map_err(mal)?;
        // Los de escritura al azar no tienen pista abierta que preguntar.
        if let Ok(abierta) = o.pista_detalle(0xff)
            && abierta.siguiente.is_some()
            && u64::from(abierta.libres) < sectores
        {
            return Err(format!("no cabe: son {} sectores y quedan {}", sectores, abierta.libres));
        }
        if !g.simular {
            let pierde = if m.disco.as_ref().is_some_and(|x| x.estado == 0) { "está en blanco" } else { "lo que tenga se puede perder" };
            let bytes = tamano(sectores * sector);
            self.consola.confirmar(&format!("Se graban {} en el disco de la unidad {} ({}): {}.", bytes, u.id, nombre_perfil(m.perfil), pierde))?;
        }
        // Que el botón no lo saque a la mitad; no todas las unidades lo admiten.
        let _ = o.bloquear(true);
        let grabado = hacer(&mut o);
        let _ = o.bloquear(false);
        if let Err(f) = grabado {
            if !g.simular {
                self.aviso("la grabación no terminó: el disco puede haber quedado inservible, o por borrar si es regrabable");
            }
            return Err(if f.clase == ClaseFallo::Cancelada { String::from(CORTADO) } else { mal(f) });
        }
        self.linea(es, if g.simular { "simulación terminada: el disco sigue igual" } else { "grabado" });
        if !p.marca("--dentro") {
            o.expulsar().map_err(mal)?;
        }
        Ok(())
    }

    fn grabar_y_cerrar(
        &self,
        o: &mut Optica<Aparato<'_>>,
        g: &Grabacion,
        tipo: TipoPista,
        pistas: &[(Archivo<'_>, String, u64, u64)],
        verificar: bool,
    ) -> Result<(), FalloOrden> {
        let mut comienzos = Vec::new();
        for (archivo, ruta, desde, largo) in pistas {
            let avance = Avance::nuevo(&self.consola, "grabando");
            let mut f = Fuente { archivo, ruta, desde: *desde, largo: *largo, hecho: 0, avance };
            comienzos.push(o.grabar_pista(tipo, g, &mut |b| f.leer(b))?);
        }
        o.cerrar_sesion(g)?;
        if verificar {
            o.esperar_lista(PLAZO_LISTA_MS, &mut |_| {})?;
            for ((archivo, ruta, desde, largo), lba) in pistas.iter().zip(comienzos) {
                let avance = Avance::nuevo(&self.consola, "verificando");
                let mut f = Fuente { archivo, ruta, desde: *desde, largo: *largo, hecho: 0, avance };
                o.verificar(lba, &mut |b| f.leer(b))?;
            }
        }
        Ok(())
    }

    // --- Cintas ----------------------------------------------------------------------------

    fn cinta(&mut self, p: &Pedido<'_>, es: &mut Es) -> Hecho {
        let u = self.elegir_unidad(clase_unidad::CINTA, p.unidad)?;
        let d = self.tomar_unidad(&u, true, false)?;
        let mut c = d.cinta(u.id);
        match p.sueltos[..] {
            [] | ["ver"] => {
                let l = c.limites().map_err(mal)?;
                self.linea(es, &format!("{}: bloques de {} a {} bytes", u.nombre, l.minimo, l.maximo));
                if let Err(f) = c.lista() {
                    self.linea(es, &format!("sin cinta lista: {}", f));
                    return Ok(());
                }
                let x = c.posicion().map_err(mal)?;
                let bloque = x.bloque.map_or_else(|| String::from("que la unidad no sabe"), |b| b.to_string());
                let archivo = x.archivo.map_or_else(String::new, |a| format!(", archivo {}", a));
                let lugar = if x.comienzo { " (al comienzo)" } else if x.fin { " (al final)" } else { "" };
                self.linea(es, &format!("partición {}, bloque {}{}{}", x.particion, bloque, archivo, lugar));
                if c.protegida().map_err(mal)? {
                    self.linea(es, "protegida contra escritura");
                }
                // Lo que sigue no lo tienen todas.
                if let Ok(Some(si)) = c.compresion() {
                    self.linea(es, if si { "comprime" } else { "sin comprimir" });
                }
                if let (Ok(estado), Ok(lista)) = (c.estado_cifrado(), c.algoritmos()) {
                    let modo = if estado.modo_cifrado == 0 { "sin cifrar" } else { "cifrando" };
                    self.linea(es, modo);
                    for a in lista {
                        self.linea(es, &format!("algoritmo {}: código {:#010x}, clave de {} bytes", a.indice, a.codigo, a.largo_clave));
                    }
                }
                Ok(())
            }
            ["alertas"] => {
                let a = c.alertas().map_err(mal)?;
                for x in &a.activas {
                    let gravedad = if x.gravedad == Gravedad::Critica { "GRAVE" } else { "aviso" };
                    self.linea(es, &format!("{:>2}  {}  {}", x.numero, gravedad, x.texto));
                }
                if a.activas.is_empty() {
                    self.linea(es, "sin alertas");
                }
                if c.necesita_limpieza().unwrap_or(false) || a.pide_limpieza() {
                    self.linea(es, "la unidad pide limpieza");
                }
                Ok(())
            }
            ["rebobinar"] => c.rebobinar().map_err(mal),
            ["cargar"] => c.cargar(false).map_err(mal),
            ["expulsar"] => c.expulsar().map_err(mal),
            [accion @ ("bloquear" | "soltar")] => c.bloquear(accion == "bloquear").map_err(mal),
            ["final"] => c.saltar(Saltar::FinDatos, 0).map_err(mal),
            ["ir", bloque] => c.ir(numero(bloque)?, None).map_err(mal),
            ["ir", bloque, particion] => c.ir(numero(bloque)?, Some(numero(particion)?)).map_err(mal),
            ["saltar", "bloques", n] => c.saltar(Saltar::Bloques, numero(n)?).map_err(mal),
            ["saltar", "marcas", n] => c.saltar(Saltar::Marcas, numero(n)?).map_err(mal),
            ["comprimir", si] => c.comprimir(si_no(si)?).map_err(mal),
            ["marcas", n] => {
                let n: u32 = numero(n)?;
                if n == 0 || n > 0xff_ffff {
                    return Err(String::from("las marcas van de 1 a 16777215"));
                }
                self.consola.confirmar("Lo que haya en la cinta desde aquí deja de poder leerse.")?;
                c.marcas(n).map_err(mal)
            }
            ["borrar"] => {
                let todo = p.marca("--completo");
                self.consola.confirmar(if todo {
                    "Se borra la cinta desde aquí hasta su final (puede tardar horas)."
                } else {
                    "Lo que haya en la cinta desde aquí deja de poder leerse."
                })?;
                c.borrar(todo).map_err(mal)
            }
            ["particiones"] => {
                let x = c.particiones().map_err(mal)?;
                self.linea(es, &format!("{} particiones; la unidad admite {} en esta cinta", x.hay, x.maximo));
                for (i, t) in x.tamanos.iter().enumerate() {
                    let mide = t.map_or_else(|| String::from("lo que queda"), tamano);
                    self.linea(es, &format!("partición {}: {}", i, mide));
                }
                Ok(())
            }
            ["particionar", ref partes @ ..] if !partes.is_empty() => {
                let tamanos = partes.iter().map(|t| medida(t)).collect::<Result<Vec<_>, _>>()?;
                self.consola.confirmar("Partir la cinta borra TODO lo que tiene, en todas sus particiones.")?;
                self.linea(es, "partiendo la cinta: puede tardar varios minutos");
                c.particionar(&tamanos).map_err(mal)?;
                self.linea(es, &format!("la cinta quedó con {} particiones", tamanos.len()));
                Ok(())
            }
            ["cifrar" | "descifrar" | "sin-cifrar", ..] => self.cifrar_cinta(&mut c, &p.sueltos, es),
            ["leer", destino] => self.leer_cinta(&mut c, p.bloque.unwrap_or(0), destino, es),
            ["escribir", origen] => self.escribir_cinta(&mut c, p.bloque.unwrap_or(0), origen, es),
            _ => Err(String::from("ver «ayuda cinta»")),
        }
    }

    fn cifrar_cinta(&self, c: &mut cinta::Cinta<Aparato<'_>>, args: &[&str], es: &mut Es) -> Hecho {
        let (que, indice, nombre) = match *args {
            [que, indice] => (que, indice, ""),
            ["cifrar", indice, nombre] => ("cifrar", indice, nombre),
            _ => return Err(String::from("ver «ayuda cinta»")),
        };
        let indice: u8 = numero(indice)?;
        let lista = c.algoritmos().map_err(mal)?;
        let a = lista.iter().find(|a| a.indice == indice).ok_or("la unidad no tiene ese algoritmo (ver «cinta ver»)")?;
        if que == "sin-cifrar" {
            c.quitar_cifrado(a).map_err(mal)?;
            self.linea(es, "la unidad ya no tiene clave");
            return Ok(());
        }
        let pregunta = format!("clave, {} bytes en hexadecimal: ", a.largo_clave);
        let escrita = if que == "cifrar" { self.consola.clave_nueva(pregunta.trim_end_matches(": "))? } else { self.consola.clave(&pregunta)? };
        let mut clave = de_hex(&escrita.0).ok_or("la clave no está en hexadecimal")?;
        let modo = if que == "cifrar" { ModoCifrado::Cifrar } else { ModoCifrado::Apagado };
        let puesta = c.cifrar(a, &clave, nombre.as_bytes(), modo, Descifrado::Mixto);
        clave.fill(0);
        core::hint::black_box(&clave);
        puesta.map_err(mal)?;
        self.linea(es, "clave puesta: vale para todo el que use la unidad hasta «cinta sin-cifrar» o apagarla");
        Ok(())
    }

    /// Desde donde está la cinta hasta la próxima marca, a un archivo.
    fn leer_cinta(&self, c: &mut cinta::Cinta<Aparato<'_>>, bloque: u32, destino: &str, es: &mut Es) -> Hecho {
        let tope = MAX_BYTES_CRUDA as usize;
        let mayor = c.limites().map_err(mal)?.maximo as usize;
        c.fijar_bloque(bloque).map_err(mal)?;
        let largo = match bloque as usize {
            0 if mayor == 0 => tope,
            0 => mayor.min(tope),
            b if b > tope => return Err(format!("los bloques de más de {} no caben en una lectura", tamano(tope as u64))),
            b => (BLOQUE_CINTA / b).max(1) * b,
        };
        let ruta = self.ruta(destino);
        let fs = self.fs();
        let salida = crear(&fs, &ruta)?;
        let mut b = vec![0u8; largo];
        let mut total = 0u64;
        loop {
            self.consola.seguir().inspect_err(|_| self.aviso(&format!("{} quedó a medias", ruta)))?;
            let (n, sigue) = match c.leer(&mut b).map_err(|f| format!("{}; {} quedó a medias", f, ruta))? {
                // Ni datos ni marca: la unidad no avanza.
                Lectura::Datos(0) => return Err(format!("la cinta no dio datos; {} quedó a medias", ruta)),
                Lectura::Datos(n) => (n, true),
                Lectura::Marca(n) | Lectura::FinDatos(n) => (n, false),
                Lectura::BloqueLargo { largo } => {
                    return Err(format!("la cinta tiene un bloque de {} bytes y caben {}; {} quedó a medias", largo, b.len(), ruta));
                }
            };
            escribir_todo(&salida, &ruta, b.get(..n).unwrap_or(&[]))?;
            total = total.saturating_add(n as u64);
            if !sigue {
                break;
            }
        }
        self.terminar_copia(&salida, &ruta, total, es)
    }

    /// Un archivo desde donde está la cinta, con una marca al final.
    fn escribir_cinta(&self, c: &mut cinta::Cinta<Aparato<'_>>, bloque: u32, origen: &str, es: &mut Es) -> Hecho {
        let ruta = self.ruta(origen);
        let fs = self.fs();
        let archivo = fs.abrir_lectura(&ruta).map_err(|e| format!("{}: {}", ruta, e))?;
        let largo = largo_de(&archivo, &ruta)?;
        if largo == 0 {
            return Err(format!("{}: está vacío", ruta));
        }
        if bloque as usize > MAX_BYTES_CRUDA as usize {
            return Err(format!("los bloques de más de {} no caben en una escritura", tamano(u64::from(MAX_BYTES_CRUDA))));
        }
        self.consola.confirmar("Lo que haya en la cinta desde aquí deja de poder leerse.")?;
        c.fijar_bloque(bloque).map_err(mal)?;
        let unidad = (bloque as usize).max(1);
        let mut b = vec![0u8; if bloque == 0 { BLOQUE_CINTA } else { (BLOQUE_CINTA / unidad).max(1) * unidad }];
        let avance = Avance::nuevo(&self.consola, "escribiendo");
        let mut f = Fuente { archivo: &archivo, ruta: &ruta, desde: 0, largo, hecho: 0, avance };
        let mut avisado = false;
        let incompleto = |x: FalloOrden| if x.clase == ClaseFallo::Cancelada { String::from(CORTADO) } else { format!("{}; la cinta quedó a medias", x) };
        loop {
            let mut lleno = 0;
            while lleno < b.len() {
                match f.leer(&mut b[lleno..]).map_err(incompleto)? {
                    0 => break,
                    n => lleno += n,
                }
            }
            if lleno == 0 {
                break;
            }
            // Con bloques fijos el último se completa con ceros.
            let van = lleno.next_multiple_of(unidad);
            b[lleno..van].fill(0);
            let e = c.escribir(&b[..van]).map_err(incompleto)?;
            if e.bytes != van {
                return Err(format!("la cinta se acabó: entraron {} de {}", tamano(f.hecho - lleno as u64 + e.bytes as u64), tamano(largo)));
            }
            avisado |= e.aviso_de_fin;
        }
        drop(f);
        c.marcas(1).map_err(mal)?;
        self.linea(es, &format!("{} en la cinta, con su marca al final", tamano(largo)));
        if avisado {
            self.linea(es, "queda poca cinta");
        }
        Ok(())
    }

    // --- Cambiadores -----------------------------------------------------------------------

    fn cambiador(&mut self, p: &Pedido<'_>, es: &mut Es) -> Hecho {
        let u = self.elegir_unidad(clase_unidad::CAMBIADOR, p.unidad)?;
        let d = self.tomar_unidad(&u, true, false)?;
        let mut c = d.cambiador(u.id).map_err(mal)?;
        match p.sueltos[..] {
            [] | ["ver"] => {
                let tipos = [
                    (TipoElemento::Unidad, "unidad"),
                    (TipoElemento::Ranura, "ranura"),
                    (TipoElemento::Boca, "boca"),
                    (TipoElemento::Brazo, "brazo"),
                ];
                for (tipo, nombre) in tipos {
                    if c.rango(tipo).1 == 0 {
                        continue;
                    }
                    for e in c.elementos(tipo).map_err(mal)? {
                        let que = if e.lleno { format!("con «{}»", e.etiqueta.trim()) } else { String::from("vacío") };
                        let falla = e.falla.map_or_else(String::new, |(asc, ascq)| format!("  con un problema ({:02x}h/{:02x}h)", asc, ascq));
                        let origen = e.origen.map_or_else(String::new, |o| format!("  vino de {}", o));
                        self.linea(es, &format!("{:>6}  {:<7} {}{}{}", e.direccion, nombre, que, origen, falla));
                    }
                }
                Ok(())
            }
            ["inventariar"] => c.inventariar().map_err(mal),
            ["mover", de, a] => c.mover(numero(de)?, numero(a)?).map_err(mal),
            ["intercambiar", de, a, otro] => c.intercambiar(numero(de)?, numero(a)?, numero(otro)?).map_err(mal),
            _ => Err(String::from("ver «ayuda cambiador»")),
        }
    }
}
