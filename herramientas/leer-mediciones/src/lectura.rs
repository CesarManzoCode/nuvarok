//! De los segmentos guardados a lo medido.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use comun::llamadas::{MedicionesCpu, MedicionesSistema};
use comun::medicion::{
    BYTES_FILA, CARPETA, CabeceraTrozo, EXTENSION, SEGMENTO, SUMA_INICIAL, ZONA_DESDE_MIB, ZONA_MIB, clase, nota, seccion, sumar,
};

use crate::R;

/// Los segmentos de una sesión, dentro de su carpeta.
const SEGMENTOS: &str = "segmentos";

pub struct Pila {
    pub clase: u8,
    pub modo: u8,
    /// Las primeras direcciones son del núcleo.
    pub nucleo: usize,
    pub proceso: u64,
    pub direcciones: Vec<u64>,
    pub veces: u64,
    pub valores: [u64; 5],
}

pub struct Nota {
    pub instante: i64,
    pub proceso: u64,
    pub clave: u32,
    pub valor: u64,
    pub bytes: Vec<u8>,
}

impl Nota {
    pub fn texto(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

pub struct Ventana {
    pub desde: i64,
    pub hasta: i64,
    pub perdidos: u64,
    pub sin_lugar: u64,
    pub sistema: MedicionesSistema,
    pub cpus: Vec<MedicionesCpu>,
}

#[derive(Default)]
pub struct Medicion {
    pub pared: i64,
    pub monotonico: i64,
    pub cpus: u32,
    pub periodo: u32,
    /// Huella y nombre de cada ejecutable de la imagen.
    pub ejecutables: Vec<(u64, String)>,
    pub ventanas: Vec<Ventana>,
    pub pilas: Vec<Pila>,
    pub notas: Vec<Nota>,
    /// Nombre y base de cada proceso (0 = el núcleo).
    pub programas: BTreeMap<u64, (String, u64)>,
    /// Lugar → veces y ns, desde el arranque.
    pub cuentas: BTreeMap<u32, (u64, u64)>,
    pub estadisticas: String,
    pub zona: Option<(u32, u64, u64)>,
    /// (proceso, clave, lugar) → veces, total y máximo.
    pub tablas: BTreeMap<(u64, u32, u16), (u64, u64, u64)>,
    /// Dónde empiezan en `pilas` las del segmento que se lee, que las numera desde 0.
    base: usize,
    /// Las notas que un segmento puede repetir de los anteriores.
    dichas: BTreeSet<(i64, u64, u32, u64, Vec<u8>)>,
}

struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    fn bytes(&mut self, n: usize) -> R<&'a [u8]> {
        if n > self.0.len() {
            return Err("un trozo está cortado".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> R<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> R<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> R<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> R<u64> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> R<i64> {
        Ok(self.u64()? as i64)
    }
    fn texto(&mut self, n: usize) -> R<String> {
        Ok(String::from_utf8_lossy(self.bytes(n)?).into_owned())
    }
    /// Una estructura de la interfaz, tal como estaba en memoria.
    fn estructura<T: Copy + Default>(&mut self) -> R<T> {
        let b = self.bytes(size_of::<T>())?;
        // SEGURIDAD: solo se usa con las mediciones de `comun::llamadas`, que son
        // `repr(C)` y de enteros: cualquier contenido vale.
        Ok(unsafe { std::ptr::read_unaligned(b.as_ptr().cast()) })
    }
}

/// Recorre la cadena de trozos que empieza en `desde`. Da los bytes de la
/// cadena entera.
fn cadena(f: &mut File, desde: u64, tope: u64) -> R<Vec<u8>> {
    let mut todo = Vec::new();
    let mut anterior: Option<CabeceraTrozo> = None;
    loop {
        let lugar = todo.len() as u64;
        let mut b = [0u8; CabeceraTrozo::BYTES];
        f.seek(SeekFrom::Start(desde + lugar)).map_err(|e| e.to_string())?;
        if f.read_exact(&mut b).is_err() {
            break;
        }
        let Some(c) = CabeceraTrozo::de(&b) else { break };
        if anterior.is_some_and(|a| a.sesion != c.sesion || a.secuencia >= c.secuencia) || c.ocupa() > tope - lugar {
            break;
        }
        let mut trozo = vec![0u8; c.ocupa() as usize];
        f.seek(SeekFrom::Start(desde + lugar)).map_err(|e| e.to_string())?;
        f.read_exact(&mut trozo).map_err(|e| format!("leer el trozo {}: {e}", c.secuencia))?;
        let cuerpo = &trozo[CabeceraTrozo::BYTES..CabeceraTrozo::BYTES + c.largo as usize];
        if sumar(SUMA_INICIAL, cuerpo) != c.suma {
            eprintln!("el trozo {} está dañado; se lee hasta el anterior", c.secuencia);
            break;
        }
        todo.extend_from_slice(&trozo);
        anterior = Some(c);
    }
    Ok(todo)
}

/// Los segmentos que haya: archivos de una carpeta o lugares de la zona de la USB.
fn segmentos(de: &Path) -> R<Vec<Vec<u8>>> {
    let mut v = Vec::new();
    if de.is_dir() {
        let suya = de.join(CARPETA.trim_start_matches('/'));
        let carpeta = if suya.is_dir() { suya } else { de.to_path_buf() };
        for e in fs::read_dir(&carpeta).map_err(|e| format!("{}: {e}", carpeta.display()))? {
            let ruta = e.map_err(|e| e.to_string())?.path();
            if ruta.to_string_lossy().ends_with(EXTENSION) {
                let mut f = File::open(&ruta).map_err(|e| format!("abrir {}: {e}", ruta.display()))?;
                v.push(cadena(&mut f, 0, SEGMENTO)?);
            }
        }
    } else {
        let mut f = File::open(de).map_err(|e| format!("abrir {}: {e}", de.display()))?;
        for lugar in 0..(ZONA_MIB << 20) / SEGMENTO {
            v.push(cadena(&mut f, (ZONA_DESDE_MIB << 20) + lugar * SEGMENTO, SEGMENTO)?);
        }
    }
    v.retain(|s| !s.is_empty());
    Ok(v)
}

/// La hora local de un instante de pared, para nombrar una carpeta.
fn fecha(ns: u64) -> R<String> {
    let s = Command::new("date").args(["-d", &format!("@{}", ns / 1_000_000_000), "+%Y-%m-%d-%H%M%S"]).output().map_err(|e| format!("date: {e}"))?;
    Ok(String::from_utf8_lossy(&s.stdout).trim().to_string())
}

pub fn sacar(de: &Path, a: &Path) -> R<()> {
    let mut sesiones: BTreeMap<u64, BTreeMap<u32, Vec<u8>>> = BTreeMap::new();
    for s in segmentos(de)? {
        if let Some(c) = CabeceraTrozo::de(&s) {
            sesiones.entry(c.sesion).or_default().insert(c.secuencia, s);
        }
    }
    if sesiones.is_empty() {
        return Err(format!("{} no tiene ninguna medición", de.display()));
    }
    for (sesion, suyos) in sesiones {
        let carpeta = a.join(fecha(sesion)?);
        fs::create_dir_all(carpeta.join(SEGMENTOS)).map_err(|e| format!("crear {}: {e}", carpeta.display()))?;
        let mut bytes = 0;
        for (secuencia, s) in &suyos {
            let ruta = carpeta.join(SEGMENTOS).join(format!("{secuencia:08}{EXTENSION}"));
            fs::write(&ruta, s).map_err(|e| format!("escribir {}: {e}", ruta.display()))?;
            bytes += s.len();
        }
        let m = leer(&carpeta, None)?;
        let faltan = crate::simbolos::copiar(&m.ejecutables, sesion, &carpeta.join("simbolos"))?;
        println!("{}: {:.1} MiB en {} segmentos, {:.0} s", carpeta.display(), bytes as f64 / f64::from(1 << 20), suyos.len(), m.segundos());
        if !faltan.is_empty() {
            println!("  sin símbolos de su imagen: {}", faltan.join(", "));
        }
    }
    Ok(())
}

/// La carpeta, si es de una sesión, o las de las que tenga dentro.
pub fn sesiones(carpeta: &Path) -> R<Vec<PathBuf>> {
    let es = |c: &Path| c.join(SEGMENTOS).is_dir();
    if es(carpeta) {
        return Ok(vec![carpeta.to_path_buf()]);
    }
    let dentro = fs::read_dir(carpeta).map_err(|e| format!("{}: {e}", carpeta.display()))?;
    let mut v: Vec<PathBuf> = dentro.flatten().map(|e| e.path()).filter(|c| es(c)).collect();
    v.sort();
    if v.is_empty() { Err(format!("{} no tiene ninguna sesión", carpeta.display())) } else { Ok(v) }
}

/// Lo que hay entre esos dos instantes: de las muestras y las ventanas, los trozos que
/// lo tocan; de lo demás, todo.
pub fn leer(carpeta: &Path, tramo: Option<(i64, i64)>) -> R<Medicion> {
    let carpeta = carpeta.join(SEGMENTOS);
    let dentro = fs::read_dir(&carpeta).map_err(|e| format!("{}: {e}", carpeta.display()))?;
    let mut rutas: Vec<PathBuf> = dentro.flatten().map(|e| e.path()).collect();
    rutas.sort();
    let mut m = Medicion::default();
    for ruta in rutas {
        let mut f = File::open(&ruta).map_err(|e| format!("abrir {}: {e}", ruta.display()))?;
        let bytes = cadena(&mut f, 0, u64::MAX)?;
        m.base = m.pilas.len();
        let mut resto = bytes.as_slice();
        while let Some(c) = CabeceraTrozo::de(resto) {
            let mut l = Lector(&resto[CabeceraTrozo::BYTES..CabeceraTrozo::BYTES + c.largo as usize]);
            let mut secciones = Vec::new();
            while !l.0.is_empty() {
                let (tipo, largo) = (l.u32()?, l.u32()? as usize);
                secciones.push((tipo, l.bytes(largo)?));
            }
            let mut dentro = tramo.is_none();
            if let Some((desde, hasta)) = tramo {
                for (_, v) in secciones.iter().filter(|s| s.0 == seccion::VENTANA) {
                    let mut v = Lector(v);
                    let (empieza, acaba) = (v.i64()?, v.i64()?);
                    dentro |= empieza < hasta && acaba > desde;
                }
            }
            for (tipo, bytes) in secciones {
                if dentro || !matches!(tipo, seccion::VENTANA | seccion::CUENTAS) {
                    m.seccion(tipo, Lector(bytes))?;
                }
            }
            resto = &resto[c.ocupa() as usize..];
        }
    }
    m.notas.sort_by_key(|n| n.instante);
    Ok(m)
}

impl Medicion {
    pub fn segundos(&self) -> f64 {
        match (self.ventanas.first(), self.ventanas.last()) {
            (Some(a), Some(b)) => (b.hasta - a.desde) as f64 / 1e9,
            _ => 0.0,
        }
    }

    pub fn nombre(&self, proceso: u64) -> String {
        self.programas.get(&proceso).map_or_else(|| format!("proceso {proceso}"), |p| p.0.clone())
    }

    fn seccion(&mut self, tipo: u32, mut l: Lector<'_>) -> R<()> {
        match tipo {
            seccion::SESION => {
                (self.pared, self.monotonico, self.cpus, self.periodo) = (l.i64()?, l.i64()?, l.u32()?, l.u32()?);
                while !l.0.is_empty() {
                    let (huella, n) = (l.u64()?, l.u8()?);
                    let suyo = (huella, l.texto(n.into())?);
                    if !self.ejecutables.contains(&suyo) {
                        self.ejecutables.push(suyo);
                    }
                }
            }
            seccion::VENTANA => {
                let (desde, hasta, perdidos, sin_lugar, sistema) = (l.i64()?, l.i64()?, l.u64()?, l.u64()?, l.estructura()?);
                let mut cpus = Vec::new();
                while !l.0.is_empty() {
                    cpus.push(l.estructura()?);
                }
                self.ventanas.push(Ventana { desde, hasta, perdidos, sin_lugar, sistema, cpus });
            }
            seccion::PILAS => {
                while !l.0.is_empty() {
                    let (n, clase, modo, nucleo, usuario) = (l.u32()?, l.u8()?, l.u8()?, usize::from(l.u8()?), l.u8()?);
                    if self.base + n as usize != self.pilas.len() {
                        return Err("faltan pilas".into());
                    }
                    let proceso = l.u64()?;
                    let direcciones = (0..nucleo + usize::from(usuario)).map(|_| l.u64()).collect::<R<_>>()?;
                    self.pilas.push(Pila { clase, modo, nucleo, proceso, direcciones, veces: 0, valores: [0; 5] });
                }
            }
            seccion::CUENTAS => {
                while !l.0.is_empty() {
                    let (n, veces) = (l.u32()?, l.u32()?);
                    let p = self.pilas.get_mut(self.base + n as usize).ok_or("una cuenta sin su pila")?;
                    p.veces += u64::from(veces);
                    for (i, v) in p.valores.iter_mut().enumerate() {
                        let nuevo = l.u64()?;
                        *v = if i == 1 && p.clase != clase::MUESTRA { (*v).max(nuevo) } else { *v + nuevo };
                    }
                }
            }
            seccion::NOTAS | seccion::FIJAS => {
                while !l.0.is_empty() {
                    let (instante, proceso, clave, largo, valor) = (l.i64()?, l.u64()?, l.u32()?, l.u32()?, l.u64()?);
                    let bytes = l.bytes(largo as usize)?;
                    if nota::es_tabla(clave) || clave == nota::PAGINADOR {
                        for fila in bytes.chunks_exact(BYTES_FILA) {
                            let mut f = Lector(fila);
                            let (lugar, veces, total, maximo) = (f.u16()?, f.u32()?, f.u64()?, f.u64()?);
                            let t = self.tablas.entry((proceso, clave, lugar)).or_default();
                            *t = (t.0 + u64::from(veces), t.1 + total, t.2.max(maximo));
                        }
                    } else if !nota::queda(clave) || self.dichas.insert((instante, proceso, clave, valor, bytes.to_vec())) {
                        self.notas.push(Nota { instante, proceso, clave, valor, bytes: bytes.to_vec() });
                    }
                }
            }
            seccion::PROGRAMAS => {
                while !l.0.is_empty() {
                    let (proceso, base, n) = (l.u64()?, l.u64()?, l.u32()?);
                    let nombre = l.texto(n as usize)?;
                    self.programas.insert(proceso, (nombre, base));
                }
            }
            seccion::LLAMADAS => {
                while !l.0.is_empty() {
                    let lugar = l.u32()?;
                    self.cuentas.insert(lugar, (l.u64()?, l.u64()?));
                }
            }
            seccion::ESTADISTICAS => self.estadisticas = l.texto(l.0.len())?,
            seccion::ZONA => self.zona = Some((l.u32()?, l.u64()?, l.u64()?)),
            _ => {}
        }
        Ok(())
    }
}
