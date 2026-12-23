//! De los bytes de la USB a lo medido.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use comun::llamadas::{MedicionesCpu, MedicionesSistema};
use comun::medicion::{
    BYTES_FILA, CabeceraTrozo, SUMA_INICIAL, ZONA_DESDE_MIB, ZONA_MIB, clase, nota, seccion, sumar,
};

use crate::R;

const ARCHIVO: &str = "medicion.bin";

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

pub fn sacar(de: &Path, a: &Path) -> R<()> {
    let mut f = File::open(de).map_err(|e| format!("abrir {}: {e}", de.display()))?;
    let bytes = cadena(&mut f, ZONA_DESDE_MIB << 20, ZONA_MIB << 20)?;
    if bytes.is_empty() {
        return Err(format!("{} no tiene ninguna medición", de.display()));
    }
    fs::create_dir_all(a.join("simbolos")).map_err(|e| format!("crear {}: {e}", a.display()))?;
    fs::write(a.join(ARCHIVO), &bytes).map_err(|e| e.to_string())?;
    let m = leer(a)?;
    let de = crate::nombres::raiz().join("imagen/simbolos");
    let mut faltan = Vec::new();
    for (huella, nombre) in &m.ejecutables {
        match crate::simbolos::buscar(&de, *huella) {
            Some(s) => {
                fs::copy(&s, a.join("simbolos").join(s.file_name().unwrap())).map_err(|e| format!("copiar {}: {e}", s.display()))?;
            }
            None => faltan.push(nombre.clone()),
        }
    }
    if let Some(s) = crate::simbolos::buscar_nombre(&de, "inicio") {
        fs::copy(&s, a.join("simbolos").join(s.file_name().unwrap())).map_err(|e| format!("copiar {}: {e}", s.display()))?;
    }
    fs::copy(de.join("nucleo"), a.join("simbolos/nucleo")).map_err(|e| format!("copiar los símbolos del núcleo: {e}"))?;
    println!("{} MiB medidos en {} trozos, {:.0} s", bytes.len() >> 20, m.ventanas.len(), m.segundos());
    if !faltan.is_empty() {
        println!("sin símbolos de esta imagen: {}", faltan.join(", "));
    }
    Ok(())
}

pub fn leer(carpeta: &Path) -> R<Medicion> {
    let ruta: PathBuf = carpeta.join(ARCHIVO);
    let mut f = File::open(&ruta).map_err(|e| format!("abrir {}: {e}", ruta.display()))?;
    let bytes = cadena(&mut f, 0, u64::MAX)?;
    let mut m = Medicion::default();
    let mut resto = bytes.as_slice();
    while let Some(c) = CabeceraTrozo::de(resto) {
        let mut l = Lector(&resto[CabeceraTrozo::BYTES..CabeceraTrozo::BYTES + c.largo as usize]);
        while !l.0.is_empty() {
            let (tipo, largo) = (l.u32()?, l.u32()? as usize);
            m.seccion(tipo, Lector(l.bytes(largo)?))?;
        }
        resto = &resto[c.ocupa() as usize..];
    }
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
                    self.ejecutables.push((huella, l.texto(n.into())?));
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
                    if n as usize != self.pilas.len() {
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
                    let p = self.pilas.get_mut(n as usize).ok_or("una cuenta sin su pila")?;
                    p.veces += u64::from(veces);
                    for (i, v) in p.valores.iter_mut().enumerate() {
                        let nuevo = l.u64()?;
                        *v = if i == 1 && p.clase != clase::MUESTRA { (*v).max(nuevo) } else { *v + nuevo };
                    }
                }
            }
            seccion::NOTAS => {
                while !l.0.is_empty() {
                    let (instante, proceso, clave, largo, valor) = (l.i64()?, l.u64()?, l.u32()?, l.u32()?, l.u64()?);
                    let bytes = l.bytes(largo as usize)?;
                    if matches!(clave, nota::SERVICIO | nota::LINUX | nota::PAGINADOR) {
                        for fila in bytes.chunks_exact(BYTES_FILA) {
                            let mut f = Lector(fila);
                            let (lugar, veces, total, maximo) = (f.u16()?, f.u32()?, f.u64()?, f.u64()?);
                            let t = self.tablas.entry((proceso, clave, lugar)).or_default();
                            *t = (t.0 + u64::from(veces), t.1 + total, t.2.max(maximo));
                        }
                    } else {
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
