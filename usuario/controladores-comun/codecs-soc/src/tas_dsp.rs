//! El programa del DSP de los TAS2563/2781 («coef.bin») y la calibración de
//! fábrica de su altavoz («cal»). Los dos archivos llevan la misma cabecera; el
//! programa tiene dos formas, según la versión de la herramienta que lo hizo.

use alloc::format;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::tas::{ejecutar, registro};

/// La suma que el chip lleva de lo que se le escribe.
const SUMA: u32 = 0x7e;
/// La revisión del silicio del TAS2781.
const REVISION: u32 = 0x7c;
/// Los tipos de bloque que van solo a otro amplificador que el primero: con las
/// herramientas nuevas (versión 0x4100 en adelante) en la forma por tramos, y
/// en los demás casos.
const OTROS_NUEVOS: [u32; 15] =
    [0x03, 0x04, 0x05, 0x13, 0x14, 0x15, 0x23, 0x24, 0x25, 0x42, 0x43, 0x44, 0x46, 0x47, 0x48];
const OTROS: [u32; 9] = [0x08, 0x0a, 0x0b, 0x10, 0x11, 0x12, 0x14, 0x15, 0x16];
/// Amplificadores que maneja cada familia de programa.
const APARATOS: [u8; 20] = [1, 2, 1, 2, 1, 1, 0, 2, 4, 3, 1, 2, 3, 4, 1, 2, 1, 2, 3, 4];

struct Bloque {
    propio: bool,
    suma: Option<u8>,
    /// En la forma por tramos, cuántos; en la de órdenes, cuántas de 4 bytes.
    cuantos: u32,
    tramos: bool,
    datos: Vec<u8>,
}

/// El programa y el primer ajuste.
pub(crate) struct Programa {
    programa: Vec<Bloque>,
    ajuste: Vec<Bloque>,
    /// La versión de la herramienta que hizo el archivo.
    herramienta: u32,
    /// Dónde dice el programa que van los cinco valores de calibración.
    pub parametros: Option<[u32; 5]>,
}

/// Lo que sigue a los ajustes: 40 bytes reservados y hasta 20 registros con
/// nombre (20 bytes de nombre, libro, página, registro y presente).
fn parametros(l: &mut Lector, faltan: u32, herramienta: u32) -> Result<[u32; 5], Fallo> {
    const NOMBRES: [&[u8]; 5] = [b"iks_E0", b"yep_LsqM0", b"oyz_U0_ujx", b"umg_SsmKEGCye", b"iks_GC_GMgq"];
    for _ in 0..faltan {
        l.saltar(80)?;
        datos_por_tramos(l, herramienta)?;
    }
    l.saltar(40)?;
    let mut hallados = [None; 5];
    for _ in 0..20 {
        let nombre = l.bytes(20)?;
        let &[libro, pagina, reg, presente] = l.bytes(4)? else { return Err(malo()) };
        if presente != 1 {
            break;
        }
        let corto = nombre.split(|&c| c == 0).next().unwrap_or(&[]);
        if let Some(x) = NOMBRES.iter().position(|&n| n == corto).and_then(|i| hallados.get_mut(i)) {
            *x = Some(registro(libro, pagina, reg));
        }
    }
    let mut salida = [0; 5];
    for (s, h) in salida.iter_mut().zip(hallados) {
        *s = h.ok_or_else(malo)?;
    }
    Ok(salida)
}

/// Cinco parámetros del altavoz: su registro y su valor de 32 bits.
pub(crate) struct Calibracion {
    valores: [(u32, [u8; 4]); 5],
}

fn malo() -> Fallo {
    Fallo::protocolo("el archivo del amplificador no tiene la forma esperada")
}

struct Lector<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Lector<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Fallo> {
        let fin = self.p.checked_add(n).ok_or_else(malo)?;
        let b = self.d.get(self.p..fin).ok_or_else(malo)?;
        self.p = fin;
        Ok(b)
    }

    fn saltar(&mut self, n: usize) -> Result<(), Fallo> {
        self.bytes(n).map(|_| ())
    }

    fn u8(&mut self) -> Result<u8, Fallo> {
        self.bytes(1)?.first().copied().ok_or_else(malo)
    }

    fn u16(&mut self) -> Result<u16, Fallo> {
        <[u8; 2]>::try_from(self.bytes(2)?).map(u16::from_be_bytes).map_err(|_| malo())
    }

    fn u32(&mut self) -> Result<u32, Fallo> {
        <[u8; 4]>::try_from(self.bytes(4)?).map(u32::from_be_bytes).map_err(|_| malo())
    }

    /// Lo que mide la cadena que empieza aquí, sin su cero. No avanza.
    fn cadena(&self) -> Result<usize, Fallo> {
        self.d.get(self.p..).and_then(|r| r.iter().position(|&c| c == 0)).ok_or_else(malo)
    }
}

/// La cabecera común: devuelve la versión de la forma y la de la herramienta.
fn cabecera(l: &mut Lector) -> Result<(u32, u32), Fallo> {
    if l.bytes(4)? != [0x35, 0x35, 0x35, 0x32] {
        return Err(malo());
    }
    if l.u32()? as usize != l.d.len() {
        return Err(malo());
    }
    l.saltar(4)?;
    let herramienta = l.u32()?;
    l.saltar(4)?;
    let version = l.u32()?;
    l.saltar(68)?;
    Ok((version, herramienta))
}

/// Descripción, familia y aparato de la forma por órdenes.
fn variable(l: &mut Lector) -> Result<u8, Fallo> {
    let n = l.cadena()?;
    l.saltar(n + 1)?;
    if l.u32()? != 0 {
        return Err(malo());
    }
    let aparato = l.u32()?;
    APARATOS.get(aparato as usize).copied().filter(|&n| n != 0).ok_or_else(malo)
}

fn datos_por_ordenes(l: &mut Lector, version: u32) -> Result<Vec<Bloque>, Fallo> {
    l.saltar(64)?;
    let n = l.cadena()?;
    l.saltar(n + 1)?;
    let bloques = l.u16()?;
    let mut salida = Vec::new();
    for _ in 0..bloques {
        let tipo = l.u32()?;
        let mut suma = None;
        if version >= 0x200 {
            let hay = l.u8()?;
            let valor = l.u8()?;
            l.saltar(2)?;
            suma = (hay != 0).then_some(valor);
        }
        let ordenes = l.u32()?;
        let datos = l.bytes((ordenes as usize).checked_mul(4).ok_or_else(malo)?)?;
        salida.push(Bloque { propio: !OTROS.contains(&tipo), suma, cuantos: ordenes, tramos: false, datos: Vec::from(datos) });
    }
    Ok(salida)
}

fn datos_por_tramos(l: &mut Lector, herramienta: u32) -> Result<Vec<Bloque>, Fallo> {
    let bloques = l.u32()?;
    let mut salida = Vec::new();
    for _ in 0..bloques {
        let tipo = l.u32()?;
        let hay = l.u8()?;
        let valor = l.u8()?;
        l.saltar(2)?;
        let largo = l.u32()? as usize;
        let tramos = l.u32()?;
        let datos = l.bytes(largo)?;
        let propio = if herramienta >= 0x4100 {
            !OTROS_NUEVOS.contains(&tipo)
        } else {
            !OTROS.contains(&tipo)
        };
        let suma = (hay != 0).then_some(valor);
        salida.push(Bloque { propio, suma, cuantos: tramos, tramos: true, datos: Vec::from(datos) });
    }
    Ok(salida)
}

impl Programa {
    pub(crate) fn leer(imagen: &[u8]) -> Result<Programa, Fallo> {
        let mut l = Lector { d: imagen, p: 0 };
        let (version, herramienta) = cabecera(&mut l)?;
        let tramos = match version {
            0x301 | 0x302 | 0x502 | 0x503 => true,
            0x202 | 0x400 | 0x401 => false,
            0x100 if herramienta >= 0x4100 => true,
            0x100 if herramienta == 0 => false,
            _ => return Err(Fallo::no_soportado(&format!("un programa del amplificador de la versión {version:#x}"))),
        };
        let mut salida = Programa { programa: Vec::new(), ajuste: Vec::new(), herramienta, parametros: None };
        if tramos {
            if l.u16()? != 0 {
                return Err(malo());
            }
            let aparato = l.u16()?;
            let ndev = APARATOS.get(usize::from(aparato)).copied().filter(|&n| n != 0).ok_or_else(malo)?;
            let programas = l.u32()?;
            if programas == 0 || programas > 5 {
                return Err(malo());
            }
            l.saltar(5 * 4)?;
            let ajustes = l.u32()?;
            let maximo: u32 = if ndev >= 4 { 64 } else { 10 };
            if ajustes == 0 || ajustes > maximo {
                return Err(malo());
            }
            l.saltar(maximo as usize * 4)?;
            for i in 0..programas {
                l.saltar(72)?;
                let datos = datos_por_tramos(&mut l, herramienta)?;
                if i == 0 {
                    salida.programa = datos;
                }
            }
            // Solo hace falta el primer ajuste; tras el último van los
            // registros de calibración, y sin ellos el programa sirve igual.
            l.saltar(80)?;
            salida.ajuste = datos_por_tramos(&mut l, herramienta)?;
            salida.parametros = parametros(&mut l, ajustes - 1, herramienta).ok();
        } else {
            variable(&mut l)?;
            let programas = l.u16()?;
            for i in 0..programas {
                l.saltar(64)?;
                let n = l.cadena()?;
                l.saltar(n + 6)?;
                let datos = datos_por_ordenes(&mut l, version)?;
                if i == 0 {
                    salida.programa = datos;
                }
            }
            if l.u16()? != 0 {
                l.saltar(64)?;
                let n = l.cadena()?;
                l.saltar(n + 15)?;
                salida.ajuste = datos_por_ordenes(&mut l, version)?;
            }
        }
        Ok(salida)
    }

    /// Los programas básicos no traen dónde va la calibración: usan los
    /// registros de siempre.
    pub(crate) fn basico(&self) -> bool {
        self.herramienta < 0x4a00 || (0x14600..0x19400).contains(&self.herramienta)
    }

    /// Escribe el programa y su primer ajuste.
    pub(crate) fn cargar(&self, a: &Acceso) -> Result<(), Fallo> {
        for (que, bloques) in [("programa del DSP", &self.programa), ("ajuste del DSP", &self.ajuste)] {
            for b in bloques.iter().filter(|b| b.propio) {
                bloque(a, b).con(que)?;
            }
        }
        Ok(())
    }
}

fn una_vez(a: &Acceso, b: &Bloque) -> Result<(), Fallo> {
    if b.tramos {
        return ejecutar(a, &b.datos, b.cuantos);
    }
    let orden = |i: usize| -> Result<[u8; 4], Fallo> {
        let p = i.checked_mul(4).ok_or_else(malo)?;
        b.datos.get(p..p.saturating_add(4)).and_then(|x| <[u8; 4]>::try_from(x).ok()).ok_or_else(malo)
    };
    let mut i = 0;
    while i < b.cuantos as usize {
        let [libro, pagina, reg, valor] = orden(i)?;
        i += 1;
        let largo = usize::from(u16::from_be_bytes([libro, pagina]));
        match reg {
            0..=0x7f => a.escribir(registro(libro, pagina, reg), u32::from(valor))?,
            // Una espera en milisegundos.
            0x81 => nv::hilo::dormir(Duracion::desde_ms(largo.min(1000) as u64)),
            // Una tira: la orden siguiente trae la dirección y el primer byte.
            0x85 => {
                let [libro, pagina, reg, primero] = orden(i)?;
                let r = registro(libro, pagina, reg);
                if largo > 1 {
                    let desde = i.saturating_mul(4).saturating_add(3);
                    let tira = b.datos.get(desde..desde.saturating_add(largo)).ok_or_else(malo)?;
                    a.escribir_bloque(r, tira)?;
                } else {
                    a.escribir(r, u32::from(primero))?;
                }
                i += 1;
                if largo >= 2 {
                    i += (largo - 2) / 4 + 1;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Un bloque, comprobando la suma que traiga y repitiéndolo si no coincide.
fn bloque(a: &Acceso, b: &Bloque) -> Result<(), Fallo> {
    let Some(suma) = b.suma else {
        return una_vez(a, b);
    };
    let mut leida = 0;
    for _ in 0..6 {
        a.escribir(SUMA, 0)?;
        una_vez(a, b)?;
        leida = a.leer(SUMA)?;
        if leida & 0xff == u32::from(suma) {
            return Ok(());
        }
        nv::hilo::dormir(Duracion::desde_ms(2));
    }
    Err(Fallo::protocolo(format!("la suma de un bloque del amplificador da {leida:#04x} y no {suma:#04x}")))
}

impl Calibracion {
    /// Los cinco valores, con la resistencia primero.
    pub(crate) fn de(valores: [(u32, [u8; 4]); 5]) -> Calibracion {
        Calibracion { valores }
    }

    pub(crate) fn leer(imagen: &[u8]) -> Result<Calibracion, Fallo> {
        let mut l = Lector { d: imagen, p: 0 };
        let (version, _) = cabecera(&mut l)?;
        if variable(&mut l)? != 1 {
            return Err(malo());
        }
        // Sin programas ni ajustes: solo la calibración.
        if l.u16()? != 0 || l.u16()? != 0 || l.u16()? != 1 {
            return Err(malo());
        }
        l.saltar(64)?;
        let n = l.cadena()?;
        l.saltar(n + 3)?;
        let bloques = datos_por_ordenes(&mut l, version)?;
        let [b] = bloques.as_slice() else {
            return Err(malo());
        };
        if b.cuantos != 15 {
            return Err(malo());
        }
        let mut valores = [(0, [0; 4]); 5];
        for (v, tira) in valores.iter_mut().zip(b.datos.chunks_exact(12)) {
            let &[_, 4, 0x85, _, libro, pagina, reg, a, b, c, d, _] = tira else {
                return Err(malo());
            };
            *v = (registro(libro, pagina, reg), [a, b, c, d]);
        }
        Ok(Calibracion { valores })
    }

    /// Escribe los valores. En el TAS2781, si la impedancia medida es menor que
    /// la que trae el programa, corrige también la ganancia del seno.
    pub(crate) fn aplicar(&self, a: &Acceso, es_2781: bool) -> Result<(), Fallo> {
        let [(r0, medida), ..] = self.valores;
        if es_2781 {
            let original = u32::from(u16::from_be_bytes([a.leer(r0)? as u8, a.leer(r0 + 1)? as u8]));
            let nueva = u32::from(u16::from_be_bytes([medida[0], medida[1]]));
            if nueva != 0 && original > nueva {
                let ganancia = if a.leer(REVISION)? == 0xa0 { registro(0, 0x1b, 0x34) } else { registro(0, 0x18, 0x1c) };
                let mut g = [0u8; 4];
                for (i, x) in g.iter_mut().enumerate() {
                    *x = a.leer(ganancia + i as u32)? as u8;
                }
                let corregida = original.saturating_mul(u32::from(u16::from_be_bytes([g[0], g[1]]))) / nueva;
                g[0] = (corregida >> 8) as u8;
                g[1] = corregida as u8;
                self.escribir(a)?;
                return a.escribir_bloque(ganancia, &g).con("ganancia corregida");
            }
        }
        self.escribir(a)
    }

    fn escribir(&self, a: &Acceso) -> Result<(), Fallo> {
        for (r, v) in &self.valores {
            a.escribir_bloque(*r, v).con("calibración del altavoz")?;
        }
        Ok(())
    }
}
