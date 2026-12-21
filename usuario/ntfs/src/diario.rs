//! Reproducción del diario `$LogFile`: lo que NTFS hace al montar un volumen
//! que no se desmontó limpio.
//!
//! El diario es un registro circular de operaciones («rehacer» y «deshacer»)
//! sobre los registros de la MFT, los bloques de los índices y los mapas de
//! bits. Al montar se leen su área de reinicio y la última marca de control
//! (*checkpoint*) con sus tablas (páginas sucias, transacciones), y se hacen
//! tres pasadas, como en cualquier sistema con registro previo a la escritura:
//!
//! 1. **Análisis**: desde la marca de control hasta el último registro válido,
//!    se actualizan la tabla de transacciones y la de páginas sucias.
//! 2. **Rehacer**: desde la actualización más vieja sin escribir, se repite cada
//!    operación sobre las páginas que lo necesitan (la página sucia, y cuyo
//!    número de secuencia de diario es menor que el del registro).
//! 3. **Deshacer**: se revierten, de la más nueva a la más vieja, las
//!    operaciones de las transacciones que no llegaron a confirmarse.
//!
//! Todo se hace sobre una simulación del aparato (`Dev::iniciar_simulacion`):
//! nada llega al aparato hasta que la reproducción terminó sin dudas y la
//! revisión del volumen resultante no encontró problemas. Cualquier cosa que no
//! se entienda (una operación desconocida, una estructura rota, una página que
//! no es lo que debía ser) cancela la reproducción con el detalle completo
//! (D-035) y el volumen se monta de solo lectura sin haber sido tocado.
//!
//! Después de confirmar, el diario se deja como uno vacío (todo `0xFF`), lo
//! mismo que hacen los formateadores y las herramientas de reparación; el
//! sistema que lo monte después crea uno nuevo.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::ejecuciones;
use crate::formato::*;
use crate::registro::*;
use crate::volumen::{R, Volumen};

type RD<T> = Result<T, String>;

/// Tamaño del encabezado de un registro del servicio de diario (LFS).
const CAB_REGISTRO: usize = 0x30;
/// Tamaño del encabezado de una página de registros (antes de su matriz de
/// actualización).
const CAB_PAGINA: usize = 0x28;
/// Tope de registros que se recorren en una pasada.
const MAX_REGISTROS: u64 = 40_000_000;
/// Tope del tamaño de los datos de un registro.
const MAX_DATOS_REGISTRO: u64 = 1 << 26;

// Operaciones del diario de NTFS.
const OP_NADA: u16 = 0x00;
const OP_COMPENSACION: u16 = 0x01;
const OP_INICIAR_REGISTRO: u16 = 0x02;
const OP_LIBERAR_REGISTRO: u16 = 0x03;
const OP_FIN_REGISTRO: u16 = 0x04;
const OP_CREAR_ATRIBUTO: u16 = 0x05;
const OP_BORRAR_ATRIBUTO: u16 = 0x06;
const OP_VALOR_RESIDENTE: u16 = 0x07;
const OP_VALOR_NO_RESIDENTE: u16 = 0x08;
const OP_PARES_DE_MAPEO: u16 = 0x09;
const OP_BORRAR_SUCIOS: u16 = 0x0A;
const OP_TAMANOS: u16 = 0x0B;
const OP_AGREGAR_RAIZ: u16 = 0x0C;
const OP_QUITAR_RAIZ: u16 = 0x0D;
const OP_AGREGAR_BLOQUE: u16 = 0x0E;
const OP_QUITAR_BLOQUE: u16 = 0x0F;
const OP_FIN_BLOQUE: u16 = 0x10;
const OP_VCN_RAIZ: u16 = 0x11;
const OP_VCN_BLOQUE: u16 = 0x12;
const OP_NOMBRE_RAIZ: u16 = 0x13;
const OP_NOMBRE_BLOQUE: u16 = 0x14;
const OP_PONER_BITS: u16 = 0x15;
const OP_QUITAR_BITS: u16 = 0x16;
const OP_REPARAR_SECTOR: u16 = 0x17;
const OP_FIN_ACCION: u16 = 0x18;
const OP_PREPARAR: u16 = 0x19;
const OP_CONFIRMAR: u16 = 0x1A;
const OP_OLVIDAR: u16 = 0x1B;
const OP_ABRIR_ATRIBUTO: u16 = 0x1C;
const OP_TABLA_ABIERTOS: u16 = 0x1D;
const OP_TABLA_NOMBRES: u16 = 0x1E;
const OP_TABLA_SUCIAS: u16 = 0x1F;
const OP_TABLA_TRANSACCIONES: u16 = 0x20;
const OP_DATOS_RAIZ: u16 = 0x21;
const OP_DATOS_BLOQUE: u16 = 0x22;
const OP_CEROS_FIN_REGISTRO: u16 = 0x25;

/// Lo que se sabe de un área de reinicio utilizable.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reinicio {
    pub tam_pagina: u64,
    pub bits: u32,
    pub tam_archivo: u64,
    pub desp_datos: u64,
    pub cliente: u16,
    pub lsn_reinicio: u64,
}

/// En qué estado está el diario.
pub(crate) enum EstadoDiario {
    /// Todo `0xFF` o reiniciado por `chkdsk`: no hay nada que reproducir.
    Vacio,
    /// Se desmontó limpio, o no hay cliente NTFS con trabajo pendiente.
    Limpio,
    /// Quedó trabajo sin confirmar.
    Sucio(Reinicio),
    /// No se pudo leer: el texto dice por qué.
    Invalido(String),
}

fn texto<E: core::fmt::Debug>(donde: &str, e: E) -> String {
    format!("{}: {:?}", donde, e)
}

// ---------------------------------------------------------------------------
// El diario como secuencia de páginas
// ---------------------------------------------------------------------------

struct Lfs {
    a: Atributo,
    tam: u64,
    bits: u32,
    tam_archivo: u64,
    desp_datos: u64,
    primera: u64,
    cache: Vec<(u64, Vec<u8>)>,
}

impl Lfs {
    fn pos_de(&self, lsn: u64) -> u64 {
        (lsn << self.bits) >> (self.bits - 3)
    }

    fn seq_de(&self, lsn: u64) -> u64 {
        lsn >> (64 - self.bits)
    }

    fn lsn_de(&self, seq: u64, pos: u64) -> u64 {
        (seq << (64 - self.bits)) | (pos >> 3)
    }

    /// Dónde empiezan los datos de la página que sigue a `pagina` (el diario
    /// es circular: después de la última vuelve a la primera de registros).
    fn pagina_siguiente(&self, pagina: u64) -> u64 {
        let sig = if (pagina + 1) * self.tam >= self.tam_archivo { self.primera } else { pagina + 1 };
        sig * self.tam + self.desp_datos
    }

    /// La posición que queda después de consumir `n` bytes de datos desde
    /// `pos`, saltando los encabezados de página.
    fn avanzar(&self, mut pos: u64, mut n: u64) -> u64 {
        while n > 0 {
            let pagina = pos / self.tam;
            let disp = self.tam - pos % self.tam;
            if n < disp {
                return pos + n;
            }
            n -= disp;
            pos = self.pagina_siguiente(pagina);
        }
        pos
    }

    /// Donde puede empezar el registro que sigue a uno que terminó en `pos`.
    fn normalizar(&self, pos: u64) -> u64 {
        let mut pos = (pos + 7) & !7;
        loop {
            if pos >= self.tam_archivo {
                pos = self.primera * self.tam;
            }
            let pagina = pos / self.tam;
            let dentro = pos % self.tam;
            if dentro < self.desp_datos {
                return pagina * self.tam + self.desp_datos;
            }
            if self.tam - dentro < CAB_REGISTRO as u64 {
                pos = self.pagina_siguiente(pagina);
                continue;
            }
            return pos;
        }
    }
}

/// Un registro del servicio de diario.
struct RegLfs {
    lsn: u64,
    deshacer_sig: u64,
    cliente: u16,
    tipo: u32,
    trans: u32,
    datos: Vec<u8>,
    pos: u64,
    fin: u64,
}

/// La operación de NTFS que lleva un registro de cliente.
struct OpNtfs {
    rehacer_op: u16,
    deshacer_op: u16,
    rehacer: (usize, usize),
    deshacer: (usize, usize),
    atributo: u32,
    reg_off: usize,
    atr_off: usize,
    cluster_idx: u64,
    vcn: u64,
    lcns: Vec<u64>,
}

impl OpNtfs {
    fn datos_rehacer<'a>(&self, d: &'a [u8]) -> &'a [u8] {
        &d[self.rehacer.0..self.rehacer.0 + self.rehacer.1]
    }

    fn datos_deshacer<'a>(&self, d: &'a [u8]) -> &'a [u8] {
        &d[self.deshacer.0..self.deshacer.0 + self.deshacer.1]
    }
}

fn parsear_op(d: &[u8]) -> RD<OpNtfs> {
    if d.len() < 0x20 {
        return Err(format!("registro de NTFS de {} bytes, más corto que su encabezado de 32", d.len()));
    }
    let nlcns = l16(d, 0x0E) as usize;
    if 0x20 + nlcns * 8 > d.len() {
        return Err(format!("registro de NTFS: {} LCN no caben en sus {} bytes", nlcns, d.len()));
    }
    let rehacer = (l16(d, 4) as usize, l16(d, 6) as usize);
    let deshacer = (l16(d, 8) as usize, l16(d, 10) as usize);
    if rehacer.0 + rehacer.1 > d.len() {
        return Err(format!("registro de NTFS: los datos de rehacer (desplazamiento {}, largo {}) salen del registro de {} bytes", rehacer.0, rehacer.1, d.len()));
    }
    if deshacer.0 + deshacer.1 > d.len() {
        return Err(format!("registro de NTFS: los datos de deshacer (desplazamiento {}, largo {}) salen del registro de {} bytes", deshacer.0, deshacer.1, d.len()));
    }
    let lcns = (0..nlcns).map(|i| l64(d, 0x20 + 8 * i)).collect();
    Ok(OpNtfs {
        rehacer_op: l16(d, 0),
        deshacer_op: l16(d, 2),
        rehacer,
        deshacer,
        atributo: l16(d, 0x0C) as u32,
        reg_off: l16(d, 0x10) as usize,
        atr_off: l16(d, 0x12) as usize,
        cluster_idx: l16(d, 0x14) as u64,
        vcn: l64(d, 0x18),
        lcns,
    })
}

/// Si la operación cambia el contenido de una página (registro de la MFT,
/// bloque de índice, mapa de bits o valor no residente). Las que no se
/// conocen cuentan como si la cambiaran: así se rechazan en vez de saltarlas.
fn afecta_pagina(op: u16) -> bool {
    !matches!(op, OP_NADA | OP_COMPENSACION | OP_BORRAR_SUCIOS | OP_REPARAR_SECTOR..=OP_TABLA_TRANSACCIONES)
}

/// Si la operación cambia un registro de la MFT (el resto, un bloque de
/// índice o datos no residentes).
fn es_de_registro(op: u16) -> bool {
    matches!(op, 0x02..=0x07 | 0x09 | 0x0B..=0x0D | OP_VCN_RAIZ | OP_NOMBRE_RAIZ | OP_DATOS_RAIZ | OP_CEROS_FIN_REGISTRO)
}

// ---------------------------------------------------------------------------
// Tablas de reinicio
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Trans {
    /// 1 activa, 2 preparada, 3 confirmada.
    estado: u8,
    primera: u64,
    deshacer_sig: u64,
}

#[derive(Clone, Debug)]
struct Sucia {
    atributo: u32,
    vcn: u64,
    lcns: Vec<u64>,
    mas_vieja: u64,
}

/// Las entradas asignadas de una tabla de reinicio: (desplazamiento de la
/// entrada en la tabla, inicio en los bytes).
fn entradas_de_tabla(d: &[u8]) -> RD<(usize, Vec<(u32, usize)>)> {
    if d.len() < 0x18 {
        return Err(format!("tabla de reinicio de {} bytes, más corta que su encabezado de 24", d.len()));
    }
    let es = l16(d, 0) as usize;
    if es < 8 {
        return Err(format!("tabla de reinicio: tamaño de entrada {} menor que 8", es));
    }
    let max = (d.len() - 0x18) / es;
    let n = (l16(d, 2) as usize).min(max);
    let mut v = Vec::new();
    for i in 0..n {
        let off = 0x18 + i * es;
        if l32(d, off) == 0xFFFF_FFFF {
            v.push((off as u32, off));
        }
    }
    Ok((es, v))
}

fn buscar_sucia(sucias: &[Sucia], o: &OpNtfs) -> Option<usize> {
    sucias.iter().position(|s| s.atributo == o.atributo && o.vcn >= s.vcn && o.vcn < s.vcn + (s.lcns.len() as u64).max(1))
}

fn actualizar_sucias(sucias: &mut Vec<Sucia>, o: &OpNtfs, lsn: u64) {
    match buscar_sucia(sucias, o) {
        Some(i) => {
            if sucias[i].lcns.iter().any(|&l| l == 0) {
                // Se liberaron clústeres de la página y se volvió a usar.
                sucias[i] = Sucia { atributo: o.atributo, vcn: o.vcn, lcns: o.lcns.clone(), mas_vieja: lsn };
            }
        }
        None => sucias.push(Sucia { atributo: o.atributo, vcn: o.vcn, lcns: o.lcns.clone(), mas_vieja: lsn }),
    }
}

// ---------------------------------------------------------------------------
// El volumen
// ---------------------------------------------------------------------------

impl<B: AparatoBloques> Volumen<B> {
    /// Mira las páginas de reinicio de `$LogFile` y dice en qué estado está.
    pub(crate) fn estado_diario(&mut self) -> R<EstadoDiario> {
        let f = self.cargar(REG_LOG)?;
        let a = match f.datos_sin_nombre() {
            Some(i) => f.atributos[i].clone(),
            None => return Ok(EstadoDiario::Invalido(String::from("$LogFile no tiene datos"))),
        };
        if a.tam() < 8192 {
            return Ok(EstadoDiario::Invalido(format!("$LogFile mide {} bytes, menos que sus dos páginas de reinicio", a.tam())));
        }
        let mut cab = vec![0u8; 4096];
        if self.leer_atributo(&a, 0, &mut cab)? < 4096 {
            return Ok(EstadoDiario::Invalido(String::from("$LogFile no se pudo leer entero")));
        }
        if l32(&cab, 0) == 0xFFFF_FFFF {
            return Ok(EstadoDiario::Vacio);
        }
        if &cab[0..4] == b"CHKD" {
            return Ok(EstadoDiario::Vacio);
        }
        let tam_pagina = if &cab[0..4] == b"RSTR" { l32(&cab, 0x14) as u64 } else { 4096 };
        if !(4096..=65536).contains(&tam_pagina) || !tam_pagina.is_power_of_two() {
            return Ok(EstadoDiario::Invalido(format!("el diario tiene una página de reinicio con tamaño de página {} (debe ser potencia de dos entre 4096 y 65536)", tam_pagina)));
        }
        if a.tam() < tam_pagina * 2 {
            return Ok(EstadoDiario::Invalido(String::from("$LogFile es más chico que sus dos páginas de reinicio")));
        }
        let mut mejor: Option<(u64, Vec<u8>)> = None;
        let mut razones: Vec<String> = Vec::new();
        for pagina in 0..2u64 {
            let mut p = vec![0u8; tam_pagina as usize];
            let n = self.leer_atributo(&a, pagina * tam_pagina, &mut p)?;
            if n < p.len() {
                razones.push(format!("página de reinicio {}: no se pudo leer entera", pagina));
                continue;
            }
            if &p[0..4] != b"RSTR" {
                razones.push(format!("página de reinicio {}: la firma no es «RSTR»", pagina));
                continue;
            }
            let (desp_usa, cant_usa) = (l16(&p, 4) as usize, l16(&p, 6) as usize);
            if let Err(d) = quitar_fixups_desde(&mut p, desp_usa, cant_usa, 0x1E) {
                razones.push(format!("página de reinicio {}: {} (se esperaba {:#x}, se encontró {:#x})", pagina, d.texto, d.esperaba, d.encontro));
                continue;
            }
            let ra = l16(&p, 0x18) as usize;
            if ra < 0x1E || ra + 0x30 > p.len() {
                razones.push(format!("página de reinicio {}: el área de reinicio está en {:#x}, fuera de la página", pagina, ra));
                continue;
            }
            let lsn = l64(&p, ra);
            if mejor.as_ref().map(|(l, _)| lsn >= *l).unwrap_or(true) {
                mejor = Some((lsn, p[ra..].to_vec()));
            }
        }
        let area = match mejor {
            Some((_, a)) => a,
            None => {
                let mut t = String::from("el diario $LogFile no tiene un área de reinicio utilizable");
                for r in razones {
                    t.push_str("; ");
                    t.push_str(&r);
                }
                return Ok(EstadoDiario::Invalido(t));
            }
        };
        let banderas = l16(&area, 0x0E);
        if banderas & 0x0002 != 0 {
            return Ok(EstadoDiario::Limpio);
        }
        let bits = l32(&area, 0x10);
        if !(8..=62).contains(&bits) {
            return Ok(EstadoDiario::Invalido(format!("el área de reinicio del diario dice {} bits de número de secuencia (se esperaba entre 8 y 62)", bits)));
        }
        let desp_datos = l16(&area, 0x26) as u64;
        if desp_datos < CAB_PAGINA as u64 || desp_datos >= tam_pagina || desp_datos % 8 != 0 {
            return Ok(EstadoDiario::Invalido(format!("el área de reinicio del diario dice que los datos de página empiezan en {:#x}", desp_datos)));
        }
        let tam_archivo = l64(&area, 0x18).min(a.tam()) / tam_pagina * tam_pagina;
        if tam_archivo < tam_pagina * 4 {
            return Ok(EstadoDiario::Invalido(format!("el diario mide {} bytes, menos que cuatro páginas", tam_archivo)));
        }
        // Clientes: el cliente «NTFS».
        let clientes = l16(&area, 0x08) as usize;
        let en_uso = l16(&area, 0x0C) as i16;
        let desp_clientes = l16(&area, 0x16) as usize;
        if en_uso < 0 {
            return Ok(EstadoDiario::Limpio);
        }
        let mut idx = en_uso as usize;
        let mut vueltas = 0usize;
        let mut hallado: Option<(u16, u64)> = None;
        while vueltas <= clientes && idx < clientes {
            let e = desp_clientes + idx * 0xA0;
            if e + 0xA0 > area.len() {
                return Ok(EstadoDiario::Invalido(format!("el cliente {} del diario sale del área de reinicio", idx)));
            }
            let largo = l32(&area, e + 0x1C) as usize;
            if largo == 8 && unidades(&area, e + 0x20, 4) == unidades_ascii("NTFS") {
                hallado = Some((idx as u16, l64(&area, e + 8)));
                break;
            }
            let sig = l16(&area, e + 0x12) as i16;
            if sig < 0 {
                break;
            }
            idx = sig as usize;
            vueltas += 1;
        }
        match hallado {
            None => Ok(EstadoDiario::Invalido(String::from("el diario no tiene un cliente «NTFS» en uso"))),
            Some((_, 0)) => Ok(EstadoDiario::Limpio),
            Some((cliente, lsn)) => Ok(EstadoDiario::Sucio(Reinicio { tam_pagina, bits, tam_archivo, desp_datos, cliente, lsn_reinicio: lsn })),
        }
    }

    // ---- Para herramientas y pruebas ---------------------------------------

    /// Cuántos bytes mide `$LogFile`.
    pub fn tam_diario(&mut self) -> R<u64> {
        let f = self.cargar(REG_LOG)?;
        Ok(f.datos_sin_nombre().map(|i| f.atributos[i].tam()).unwrap_or(0))
    }

    /// Escribe `datos` en `$LogFile` desde `posicion`. Es para quien fabrica un
    /// volumen que se apagó a medias (pruebas, herramientas): el sistema nunca
    /// escribe aquí en su trabajo normal. Pide escritura.
    pub fn escribir_diario(&mut self, posicion: u64, datos: &[u8]) -> R<()> {
        self.exigir_escritura()?;
        let f = self.cargar(REG_LOG)?;
        let a = match f.datos_sin_nombre() {
            Some(i) => f.atributos[i].clone(),
            None => return Err(comun::archivos::ErrorArchivos::NodoInvalido),
        };
        match &a.datos {
            Datos::No(n) if posicion + datos.len() as u64 <= n.real => {
                let cl = self.g.bytes_cluster as u64;
                self.dev.escribir_runs(&n.runs, cl, posicion, datos)
            }
            _ => Err(comun::archivos::ErrorArchivos::ArgumentoInvalido),
        }
    }

    /// Si `$LogFile` tiene trabajo sin confirmar que se reproduciría al montar.
    pub fn diario_pendiente(&mut self) -> R<bool> {
        Ok(matches!(self.estado_diario()?, EstadoDiario::Sucio(_)))
    }

    // ---- Lectura de registros del diario ---------------------------------

    fn lfs_pagina(&mut self, l: &mut Lfs, idx: u64) -> RD<Option<usize>> {
        if let Some(p) = l.cache.iter().position(|(i, _)| *i == idx) {
            return Ok(Some(p));
        }
        let off = match idx.checked_mul(l.tam) {
            Some(o) if o + l.tam <= l.tam_archivo => o,
            _ => return Ok(None),
        };
        let mut b = vec![0u8; l.tam as usize];
        let n = self.leer_atributo(&l.a, off, &mut b).map_err(|e| texto("lectura de $LogFile", e))?;
        if n < b.len() || &b[0..4] != b"RCRD" {
            return Ok(None);
        }
        let (desp, cant) = (l16(&b, 4) as usize, l16(&b, 6) as usize);
        if quitar_fixups_desde(&mut b, desp, cant, CAB_PAGINA).is_err() {
            return Ok(None);
        }
        if l.cache.len() >= 24 {
            l.cache.remove(0);
        }
        l.cache.push((idx, b));
        Ok(Some(l.cache.len() - 1))
    }

    fn lfs_leer(&mut self, l: &mut Lfs, mut pos: u64, mut n: usize) -> RD<Option<Vec<u8>>> {
        let mut salida = Vec::with_capacity(n);
        while n > 0 {
            let pagina = pos / l.tam;
            let dentro = (pos % l.tam) as usize;
            if (dentro as u64) < l.desp_datos {
                return Ok(None);
            }
            let ci = match self.lfs_pagina(l, pagina)? {
                Some(c) => c,
                None => return Ok(None),
            };
            let disp = l.tam as usize - dentro;
            let t = n.min(disp);
            salida.extend_from_slice(&l.cache[ci].1[dentro..dentro + t]);
            n -= t;
            if n > 0 {
                pos = l.pagina_siguiente(pagina);
            }
        }
        Ok(Some(salida))
    }

    /// El registro que empieza en `lsn`; `None` si ahí no hay un registro con
    /// ese número (el diario terminó o está viejo).
    fn lfs_registro(&mut self, l: &mut Lfs, lsn: u64) -> RD<Option<RegLfs>> {
        let pos = l.pos_de(lsn);
        if pos >= l.tam_archivo || pos % 8 != 0 {
            return Ok(None);
        }
        let dentro = pos % l.tam;
        if dentro < l.desp_datos || l.tam - dentro < CAB_REGISTRO as u64 {
            return Ok(None);
        }
        let cab = match self.lfs_leer(l, pos, CAB_REGISTRO)? {
            Some(c) => c,
            None => return Ok(None),
        };
        if l64(&cab, 0) != lsn {
            return Ok(None);
        }
        let largo = l32(&cab, 0x18) as u64;
        if largo > MAX_DATOS_REGISTRO || largo > l.tam_archivo {
            return Err(format!("el registro {:#x} del diario dice tener {} bytes de datos", lsn, largo));
        }
        let dpos = l.avanzar(pos, CAB_REGISTRO as u64);
        let datos = if largo == 0 {
            Vec::new()
        } else {
            match self.lfs_leer(l, dpos, largo as usize)? {
                Some(d) => d,
                None => return Ok(None),
            }
        };
        let fin = l.normalizar(if largo == 0 { dpos } else { l.avanzar(dpos, largo) });
        Ok(Some(RegLfs {
            lsn,
            deshacer_sig: l64(&cab, 0x10),
            cliente: l16(&cab, 0x1E),
            tipo: l32(&cab, 0x20),
            trans: l32(&cab, 0x24),
            datos,
            pos,
            fin,
        }))
    }

    fn lfs_siguiente_lsn(l: &Lfs, r: &RegLfs) -> u64 {
        let mut seq = l.seq_de(r.lsn);
        if r.fin <= r.pos {
            seq += 1;
        }
        l.lsn_de(seq, r.fin)
    }

    fn leer_tabla(&mut self, l: &mut Lfs, lsn: u64, largo: usize, op: u16, nombre: &str) -> RD<Vec<u8>> {
        if lsn == 0 || largo == 0 {
            return Ok(Vec::new());
        }
        let rg = self.lfs_registro(l, lsn)?.ok_or_else(|| format!("no se encontró el registro {:#x} que guarda la tabla de {}", lsn, nombre))?;
        let o = parsear_op(&rg.datos)?;
        if o.rehacer_op != op {
            return Err(format!("el registro {:#x} debía guardar la tabla de {} (operación {:#x}) y lleva la operación {:#x}", lsn, nombre, op, o.rehacer_op));
        }
        let d = o.datos_rehacer(&rg.datos);
        if d.len() < largo {
            return Err(format!("la tabla de {} mide {} bytes y su registro {:#x} trae solo {} (las tablas repartidas en varios registros no se reproducen)", nombre, largo, lsn, d.len()));
        }
        Ok(d[..largo].to_vec())
    }

    // ---- Las tres pasadas ------------------------------------------------

    /// Reproduce el diario sobre la simulación del aparato. Devuelve cuántas
    /// operaciones rehízo y cuántas deshizo.
    pub(crate) fn reproducir_diario(&mut self, r: &Reinicio) -> RD<(u64, u64)> {
        let f = self.cargar(REG_LOG).map_err(|e| texto("lectura de $LogFile", e))?;
        let a = match f.datos_sin_nombre() {
            Some(i) => f.atributos[i].clone(),
            None => return Err(String::from("$LogFile no tiene datos")),
        };
        let total_paginas = r.tam_archivo / r.tam_pagina;
        let mut l = Lfs {
            a,
            tam: r.tam_pagina,
            bits: r.bits,
            tam_archivo: r.tam_archivo,
            desp_datos: r.desp_datos,
            primera: if total_paginas > 8 { 4 } else { 2 },
            cache: Vec::new(),
        };

        // La marca de control y sus tablas.
        let rc = self
            .lfs_registro(&mut l, r.lsn_reinicio)?
            .ok_or_else(|| format!("no se pudo leer el registro de reinicio del cliente NTFS en {:#x}", r.lsn_reinicio))?;
        if rc.cliente != r.cliente {
            return Err(format!("el registro de reinicio {:#x} es del cliente {} y se esperaba el {}", r.lsn_reinicio, rc.cliente, r.cliente));
        }
        let oc = parsear_op_reinicio(&rc.datos)?;
        let v1 = oc.mayor >= 1;
        let tabla_abiertos = self.leer_tabla(&mut l, oc.lsn_abiertos, oc.largo_abiertos as usize, OP_TABLA_ABIERTOS, "atributos abiertos")?;
        let tabla_sucias = self.leer_tabla(&mut l, oc.lsn_sucias, oc.largo_sucias as usize, OP_TABLA_SUCIAS, "páginas sucias")?;
        let tabla_trans = self.leer_tabla(&mut l, oc.lsn_trans, oc.largo_trans as usize, OP_TABLA_TRANSACCIONES, "transacciones")?;

        // Atributos abiertos: (tipo, bytes por bloque de índice).
        let mut abiertos: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
        if !tabla_abiertos.is_empty() {
            let (_es, ents) = entradas_de_tabla(&tabla_abiertos)?;
            for (clave, ini) in ents {
                abiertos.insert(clave, entrada_abierta(&tabla_abiertos[ini..], v1));
            }
        }
        let mut sucias: Vec<Sucia> = Vec::new();
        if !tabla_sucias.is_empty() {
            let (es, ents) = entradas_de_tabla(&tabla_sucias)?;
            for (_clave, ini) in ents {
                let e = &tabla_sucias[ini..ini + es];
                let (vcn, vieja, ini_lcn) = if v1 { (l64(e, 0x10), l64(e, 0x18), 0x20usize) } else { (l64(e, 0x14), l64(e, 0x1C), 0x24usize) };
                let n = l32(e, 0x0C) as usize;
                if n > e.len().saturating_sub(ini_lcn) / 8 {
                    return Err(format!("la tabla de páginas sucias tiene una entrada con {} LCN que no caben en sus {} bytes", n, es));
                }
                let lcns = (0..n).map(|i| l64(e, ini_lcn + 8 * i)).collect();
                sucias.push(Sucia { atributo: l32(e, 4), vcn, lcns, mas_vieja: vieja });
            }
        }
        let mut trans: BTreeMap<u32, Trans> = BTreeMap::new();
        if !tabla_trans.is_empty() {
            let (es, ents) = entradas_de_tabla(&tabla_trans)?;
            for (clave, ini) in ents {
                let e = &tabla_trans[ini..ini + es.min(tabla_trans.len() - ini)];
                trans.insert(clave, Trans { estado: l32(e, 4).min(255) as u8, primera: l64(e, 8), deshacer_sig: l64(e, 0x18) });
            }
        }

        // 1. Análisis.
        let inicio = if oc.inicio_marca != 0 { oc.inicio_marca } else { r.lsn_reinicio };
        let mut lsn = inicio;
        let mut cuenta = 0u64;
        let mut ultimo = inicio;
        loop {
            let rg = match self.lfs_registro(&mut l, lsn)? {
                Some(x) => x,
                None if cuenta == 0 => return Err(format!("no se pudo leer el primer registro del análisis, en {:#x}", inicio)),
                None => break,
            };
            cuenta += 1;
            if cuenta > MAX_REGISTROS {
                return Err(String::from("el diario tiene demasiados registros; parece un ciclo"));
            }
            ultimo = rg.lsn;
            if rg.cliente == r.cliente && rg.tipo == 1 && rg.datos.len() >= 0x20 {
                let o = parsear_op(&rg.datos).map_err(|e| format!("registro {:#x}: {}", rg.lsn, e))?;
                analizar_registro(&mut trans, &mut sucias, &mut abiertos, &rg, &o, v1)
                    .map_err(|e| format!("registro {:#x}: {}", rg.lsn, e))?;
            }
            lsn = Self::lfs_siguiente_lsn(&l, &rg);
        }

        // 2. Rehacer.
        let mut rehechas = 0u64;
        let mut desde = 0u64;
        for s in &sucias {
            if s.mas_vieja != 0 && (desde == 0 || s.mas_vieja < desde) {
                desde = s.mas_vieja;
            }
        }
        for t in trans.values() {
            if t.primera != 0 && (desde == 0 || t.primera < desde) {
                desde = t.primera;
            }
        }
        if desde != 0 {
            let mut lsn = desde;
            let mut primero = true;
            loop {
                let rg = match self.lfs_registro(&mut l, lsn)? {
                    Some(x) => x,
                    None if primero => return Err(format!("no se pudo leer el registro {:#x} donde empieza el rehacer", desde)),
                    None => break,
                };
                primero = false;
                if rg.cliente == r.cliente && rg.tipo == 1 && rg.datos.len() >= 0x20 {
                    let o = parsear_op(&rg.datos).map_err(|e| format!("registro {:#x}: {}", rg.lsn, e))?;
                    let op = o.rehacer_op;
                    if afecta_pagina(op) && !o.lcns.is_empty() {
                        if let Some(i) = buscar_sucia(&sucias, &o) {
                            let s = &sucias[i];
                            let falta = (o.vcn - s.vcn) as usize;
                            let borrada = s.lcns.get(falta).map(|&x| x == 0).unwrap_or(false);
                            if rg.lsn >= s.mas_vieja && !borrada {
                                let mismo = o.rehacer.1 == o.deshacer.1;
                                let datos = o.datos_rehacer(&rg.datos);
                                self.aplicar_operacion(&o, op, datos, mismo, Some(rg.lsn), &abiertos)
                                    .map_err(|e| format!("rehacer el registro {:#x} (operación {:#x}): {}", rg.lsn, op, e))?;
                                rehechas += 1;
                            }
                        }
                    }
                }
                if rg.lsn >= ultimo {
                    break;
                }
                lsn = Self::lfs_siguiente_lsn(&l, &rg);
            }
        }

        // 3. Deshacer, de la operación más nueva a la más vieja.
        let mut activas: Vec<(u32, u64)> = trans.iter().filter(|(_, t)| t.estado == 1 && t.deshacer_sig != 0).map(|(k, t)| (*k, t.deshacer_sig)).collect();
        let mut deshechas = 0u64;
        let mut pasos = 0u64;
        while !activas.is_empty() {
            pasos += 1;
            if pasos > MAX_REGISTROS {
                return Err(String::from("el deshacer no termina; parece un ciclo"));
            }
            let mut mayor = 0usize;
            for i in 1..activas.len() {
                if activas[i].1 > activas[mayor].1 {
                    mayor = i;
                }
            }
            let lsn = activas[mayor].1;
            let rg = self
                .lfs_registro(&mut l, lsn)?
                .ok_or_else(|| format!("no se pudo leer el registro {:#x} que hay que deshacer (transacción {:#x})", lsn, activas[mayor].0))?;
            if rg.cliente == r.cliente && rg.tipo == 1 && rg.datos.len() >= 0x20 {
                let o = parsear_op(&rg.datos).map_err(|e| format!("registro {:#x}: {}", rg.lsn, e))?;
                let op = o.deshacer_op;
                if op != OP_NADA && op != OP_COMPENSACION && afecta_pagina(op) && !o.lcns.is_empty() {
                    let mismo = o.rehacer.1 == o.deshacer.1;
                    let datos = o.datos_deshacer(&rg.datos);
                    self.aplicar_operacion(&o, op, datos, mismo, None, &abiertos)
                        .map_err(|e| format!("deshacer el registro {:#x} (operación {:#x}): {}", rg.lsn, op, e))?;
                    deshechas += 1;
                }
            }
            let sig = rg.deshacer_sig;
            if sig == 0 {
                activas.remove(mayor);
            } else if sig >= lsn {
                return Err(format!("la cadena de deshacer de la transacción {:#x} no retrocede: del registro {:#x} pasa al {:#x}", activas[mayor].0, lsn, sig));
            } else {
                activas[mayor].1 = sig;
            }
        }
        Ok((rehechas, deshechas))
    }

    /// Deja `$LogFile` como un diario vacío (todo `0xFF`).
    pub(crate) fn vaciar_diario(&mut self) -> R<()> {
        let f = self.cargar(REG_LOG)?;
        let a = match f.datos_sin_nombre() {
            Some(i) => f.atributos[i].clone(),
            None => return Ok(()),
        };
        if let Datos::No(n) = &a.datos {
            let cl = self.g.bytes_cluster as u64;
            let total = n.real.min(n.asignado);
            let trozo = vec![0xFFu8; 1 << 20];
            let mut pos = 0u64;
            while pos < total {
                let t = ((total - pos) as usize).min(trozo.len());
                self.dev.escribir_runs(&n.runs, cl, pos, &trozo[..t])?;
                pos += t as u64;
            }
        }
        Ok(())
    }

    // ---- Aplicar una operación -------------------------------------------

    /// Aplica `op` con sus `d` datos. `lsn` es `Some` al rehacer (se omite si la
    /// página ya es más nueva y se le pone ese número) y `None` al deshacer.
    fn aplicar_operacion(&mut self, o: &OpNtfs, op: u16, d: &[u8], mismo: bool, lsn: Option<u64>, abiertos: &BTreeMap<u32, (u32, u32)>) -> RD<()> {
        match op {
            OP_NADA | OP_COMPENSACION | OP_BORRAR_SUCIOS | OP_FIN_ACCION | OP_PREPARAR | OP_CONFIRMAR | OP_OLVIDAR | OP_ABRIR_ATRIBUTO | OP_TABLA_ABIERTOS | OP_TABLA_NOMBRES | OP_TABLA_SUCIAS
            | OP_TABLA_TRANSACCIONES => Ok(()),
            OP_REPARAR_SECTOR => Err(String::from("la operación de reparación de sector defectuoso (HotFix) no está soportada")),
            x if es_de_registro(x) => self.operar_registro(o, x, d, mismo, lsn),
            OP_VALOR_NO_RESIDENTE => self.operar_valor(o, d, abiertos),
            OP_PONER_BITS | OP_QUITAR_BITS => self.operar_bits(o, op == OP_PONER_BITS, d),
            OP_AGREGAR_BLOQUE | OP_QUITAR_BLOQUE | OP_FIN_BLOQUE | OP_VCN_BLOQUE | OP_NOMBRE_BLOQUE | OP_DATOS_BLOQUE => self.operar_bloque(o, op, d, lsn),
            x => Err(format!("la operación {:#x} del diario no está soportada", x)),
        }
    }

    // ---- Destino de una página ------------------------------------------

    fn destino(&self, o: &OpNtfs, vbo: u64) -> RD<u64> {
        let cl = self.g.bytes_cluster as u64;
        let c = vbo / cl;
        let i = c.checked_sub(o.vcn).ok_or_else(|| format!("la posición {:#x} cae antes del VCN {:#x} de la página", vbo, o.vcn))? as usize;
        let lcn = *o.lcns.get(i).ok_or_else(|| format!("la posición {:#x} (clúster {}) sale de los {} clústeres que describe el registro", vbo, c, o.lcns.len()))?;
        if lcn == 0 || lcn >= self.g.total_clusteres {
            return Err(format!("el LCN {:#x} de la página no está en el volumen ({} clústeres)", lcn, self.g.total_clusteres));
        }
        Ok(lcn * cl + vbo % cl)
    }

    fn leer_destino(&mut self, o: &OpNtfs, vbo: u64, buf: &mut [u8]) -> RD<()> {
        let cl = self.g.bytes_cluster as u64;
        let mut hecho = 0usize;
        while hecho < buf.len() {
            let pos = vbo + hecho as u64;
            let n = ((cl - pos % cl) as usize).min(buf.len() - hecho);
            let dev = self.destino(o, pos)?;
            self.dev.leer(dev, &mut buf[hecho..hecho + n]).map_err(|e| texto("lectura del aparato", e))?;
            hecho += n;
        }
        Ok(())
    }

    fn escribir_destino(&mut self, o: &OpNtfs, vbo: u64, buf: &[u8]) -> RD<()> {
        let cl = self.g.bytes_cluster as u64;
        let mut hecho = 0usize;
        while hecho < buf.len() {
            let pos = vbo + hecho as u64;
            let n = ((cl - pos % cl) as usize).min(buf.len() - hecho);
            let dev = self.destino(o, pos)?;
            self.dev.escribir(dev, &buf[hecho..hecho + n]).map_err(|e| texto("escritura del aparato", e))?;
            hecho += n;
        }
        Ok(())
    }

    fn inicio_pagina(&self, o: &OpNtfs) -> RD<u64> {
        let cl = self.g.bytes_cluster as u64;
        o.vcn
            .checked_mul(cl)
            .and_then(|x| x.checked_add(o.cluster_idx * 512))
            .ok_or_else(|| String::from("el VCN del registro desborda la posición"))
    }

    // ---- Registros de la MFT --------------------------------------------

    fn operar_registro(&mut self, o: &OpNtfs, op: u16, d: &[u8], mismo: bool, lsn: Option<u64>) -> RD<()> {
        let cl = self.g.bytes_cluster as u64;
        let rec = self.g.tam_registro as usize;
        let vbo = self.inicio_pagina(o)?;
        let num = vbo / rec as u64;
        let base = num * rec as u64;
        if base + rec as u64 > self.mft_tam {
            return Err(format!("el registro {} de la MFT está fuera de $MFT ({} bytes)", num, self.mft_tam));
        }
        let mut buf = vec![0u8; rec];
        self.dev.leer_runs(&self.mft_runs, cl, base, &mut buf).map_err(|e| texto("lectura de la MFT", e))?;
        let valido = &buf[0..4] == b"FILE" && {
            let (desp, cant) = (l16(&buf, 4) as usize, l16(&buf, 6) as usize);
            quitar_fixups(&mut buf, desp, cant).is_ok()
        };
        if !valido {
            if op != OP_INICIAR_REGISTRO {
                return Err(format!("el registro {} de la MFT no es un registro válido (firma {:#x}) y la operación no lo inicializa", num, l32(&buf, 0)));
            }
            buf.fill(0);
        } else if let Some(l) = lsn {
            if l64(&buf, 8) >= l {
                return Ok(());
            }
        }
        modificar_registro(&mut buf, op, o, d, mismo).map_err(|e| format!("registro {} de la MFT: {}", num, e))?;
        // Debe quedar un registro entero.
        if let Err(dn) = analizar(&buf) {
            return Err(format!("registro {} de la MFT: después de la operación queda inválido: {} (se esperaba {:#x}, se encontró {:#x})", num, dn.texto, dn.esperaba, dn.encontro));
        }
        if let Some(l) = lsn {
            e64(&mut buf, 8, l);
        }
        let (desp, cant) = (l16(&buf, 4) as usize, l16(&buf, 6) as usize);
        if cant != rec / TAM_SECTOR_PROTEGIDO + 1 || desp < 0x28 || desp + 2 * cant > rec {
            return Err(format!("registro {} de la MFT: la matriz de actualización ({} entradas en {:#x}) no corresponde al registro", num, cant, desp));
        }
        poner_fixups(&mut buf, desp, cant);
        self.dev.escribir_runs(&self.mft_runs, cl, base, &buf).map_err(|e| texto("escritura de la MFT", e))?;
        if num < 4 && !self.espejo_runs.is_empty() && base + rec as u64 <= ejecuciones::clusteres(&self.espejo_runs) * cl {
            self.dev.escribir_runs(&self.espejo_runs, cl, base, &buf).map_err(|e| texto("escritura de $MFTMirr", e))?;
        }
        if num == REG_MFT {
            // Cambiaron las ejecuciones o el tamaño de $MFT: lo que sigue las usa.
            let f0 = self.cargar(REG_MFT).map_err(|e| texto("lectura de $MFT después de cambiarla", e))?;
            match f0.datos_sin_nombre().and_then(|i| f0.atributos[i].no_res()) {
                Some(n) => {
                    self.mft_runs = n.runs.clone();
                    self.mft_tam = n.real;
                }
                None => return Err(String::from("después de la operación $MFT no tiene $DATA no residente")),
            }
        }
        Ok(())
    }

    // ---- Datos no residentes ----------------------------------------------

    fn operar_valor(&mut self, o: &OpNtfs, d: &[u8], abiertos: &BTreeMap<u32, (u32, u32)>) -> RD<()> {
        let pos = self.inicio_pagina(o)?.checked_add(o.reg_off as u64).ok_or_else(|| String::from("la posición desborda"))?;
        let (tipo, bloque) = abiertos.get(&o.atributo).copied().unwrap_or((0, 0));
        if tipo != TIPO_ASIGNACION_INDICE {
            return self.escribir_destino(o, pos, d);
        }
        // Un bloque de índice: sus datos van sin la matriz de actualización.
        let bloque = bloque as u64;
        if bloque < 512 || !bloque.is_power_of_two() || bloque > 65536 {
            return Err(format!("el atributo abierto {:#x} es de índice y dice bloques de {} bytes", o.atributo, bloque));
        }
        let ini = pos - pos % bloque;
        let dentro = (pos - ini) as usize;
        if dentro + d.len() > bloque as usize {
            return Err(format!("la escritura de {} bytes en {:#x} cruza el límite de su bloque de índice de {} bytes", d.len(), pos, bloque));
        }
        let mut buf = vec![0u8; bloque as usize];
        let completo = dentro == 0 && d.len() == bloque as usize && &d[0..4] == b"INDX";
        if completo {
            buf.copy_from_slice(d);
        } else {
            self.leer_destino(o, ini, &mut buf)?;
            if &buf[0..4] != b"INDX" {
                return Err(format!("el bloque de índice en {:#x} no es «INDX» (firma {:#x})", ini, l32(&buf, 0)));
            }
            let (desp, cant) = (l16(&buf, 4) as usize, l16(&buf, 6) as usize);
            quitar_fixups(&mut buf, desp, cant).map_err(|dn| format!("bloque de índice en {:#x}: {}", ini, dn.texto))?;
            buf[dentro..dentro + d.len()].copy_from_slice(d);
        }
        let (desp, cant) = (l16(&buf, 4) as usize, l16(&buf, 6) as usize);
        if cant != buf.len() / TAM_SECTOR_PROTEGIDO + 1 || desp < 0x28 || desp + 2 * cant > buf.len() {
            return Err(format!("bloque de índice en {:#x}: su matriz de actualización ({} entradas en {:#x}) no corresponde a {} bytes", ini, cant, desp, buf.len()));
        }
        poner_fixups(&mut buf, desp, cant);
        self.escribir_destino(o, ini, &buf)
    }

    fn operar_bits(&mut self, o: &OpNtfs, poner: bool, d: &[u8]) -> RD<()> {
        if d.len() < 8 {
            return Err(format!("el rango de bits mide {} bytes y se necesitan 8", d.len()));
        }
        let desde = l32(d, 0) as u64;
        let cuantos = l32(d, 4) as u64;
        if cuantos == 0 {
            return Ok(());
        }
        let base = self.inicio_pagina(o)?.checked_add(o.reg_off as u64).ok_or_else(|| String::from("la posición desborda"))?;
        let primero = base + desde / 8;
        let ultimo = base + (desde + cuantos - 1) / 8;
        let mut buf = vec![0u8; (ultimo - primero + 1) as usize];
        self.leer_destino(o, primero, &mut buf)?;
        for b in desde..desde + cuantos {
            let i = (b / 8 - desde / 8) as usize;
            let m = 1u8 << (b % 8);
            if poner {
                buf[i] |= m;
            } else {
                buf[i] &= !m;
            }
        }
        self.escribir_destino(o, primero, &buf)
    }

    // ---- Bloques de índice -------------------------------------------------

    fn operar_bloque(&mut self, o: &OpNtfs, op: u16, d: &[u8], lsn: Option<u64>) -> RD<()> {
        let pos = self.inicio_pagina(o)?.checked_add(o.reg_off as u64).ok_or_else(|| String::from("la posición desborda"))?;
        let mut primero = vec![0u8; 512];
        self.leer_destino(o, pos, &mut primero)?;
        if &primero[0..4] != b"INDX" {
            return Err(format!("el bloque de índice en {:#x} no es «INDX» (firma {:#x})", pos, l32(&primero, 0)));
        }
        let cant = l16(&primero, 6) as usize;
        if !(2..=129).contains(&cant) {
            return Err(format!("el bloque de índice en {:#x} dice {} entradas de matriz de actualización", pos, cant));
        }
        let mut buf = vec![0u8; (cant - 1) * 512];
        self.leer_destino(o, pos, &mut buf)?;
        let desp = l16(&buf, 4) as usize;
        quitar_fixups(&mut buf, desp, cant).map_err(|dn| format!("bloque de índice en {:#x}: {} (se esperaba {:#x}, se encontró {:#x})", pos, dn.texto, dn.esperaba, dn.encontro))?;
        if let Some(l) = lsn {
            if l64(&buf, 8) >= l {
                return Ok(());
            }
        }
        modificar_bloque(&mut buf, op, o.atr_off, d).map_err(|e| format!("bloque de índice en {:#x}: {}", pos, e))?;
        if let Some(l) = lsn {
            e64(&mut buf, 8, l);
        }
        poner_fixups(&mut buf, desp, cant);
        self.escribir_destino(o, pos, &buf)
    }
}

// ---------------------------------------------------------------------------
// Análisis de un registro
// ---------------------------------------------------------------------------

/// Lo que se usa del registro de reinicio del cliente NTFS.
struct ReinicioNtfs {
    mayor: u32,
    inicio_marca: u64,
    lsn_abiertos: u64,
    lsn_sucias: u64,
    lsn_trans: u64,
    largo_abiertos: u32,
    largo_sucias: u32,
    largo_trans: u32,
}

fn parsear_op_reinicio(d: &[u8]) -> RD<ReinicioNtfs> {
    if d.len() < 0x40 {
        return Err(format!("el área de reinicio del cliente NTFS mide {} bytes y se necesitan al menos 64", d.len()));
    }
    Ok(ReinicioNtfs {
        mayor: l32(d, 0),
        inicio_marca: l64(d, 8),
        lsn_abiertos: l64(d, 0x10),
        lsn_sucias: l64(d, 0x20),
        lsn_trans: l64(d, 0x28),
        largo_abiertos: l32(d, 0x30),
        largo_sucias: l32(d, 0x38),
        largo_trans: l32(d, 0x3C),
    })
}

/// (tipo de atributo, bytes por bloque de índice) de una entrada de la tabla
/// de atributos abiertos.
fn entrada_abierta(e: &[u8], v1: bool) -> (u32, u32) {
    if v1 {
        (l32(e, 8), l32(e, 4))
    } else {
        (l32(e, 0x1C), l32(e, 0x28))
    }
}

fn analizar_registro(
    trans: &mut BTreeMap<u32, Trans>,
    sucias: &mut Vec<Sucia>,
    abiertos: &mut BTreeMap<u32, (u32, u32)>,
    rg: &RegLfs,
    o: &OpNtfs,
    v1: bool,
) -> RD<()> {
    let op = o.rehacer_op;
    if op == OP_REPARAR_SECTOR || o.deshacer_op == OP_REPARAR_SECTOR {
        return Err(String::from("la operación de reparación de sector defectuoso (HotFix) no está soportada"));
    }
    let es_tabla = matches!(op, OP_ABRIR_ATRIBUTO | OP_TABLA_ABIERTOS | OP_TABLA_NOMBRES | OP_TABLA_SUCIAS | OP_TABLA_TRANSACCIONES);
    if rg.trans != 0 && !es_tabla {
        if op == OP_OLVIDAR {
            trans.remove(&rg.trans);
        } else {
            let t = trans.entry(rg.trans).or_insert(Trans { estado: 1, primera: rg.lsn, deshacer_sig: 0 });
            match op {
                OP_CONFIRMAR => t.estado = 3,
                OP_PREPARAR => t.estado = 2,
                OP_FIN_ACCION => t.deshacer_sig = rg.deshacer_sig,
                _ => {
                    if o.deshacer_op == OP_COMPENSACION {
                        t.deshacer_sig = rg.deshacer_sig;
                    } else {
                        t.deshacer_sig = rg.lsn;
                    }
                }
            }
        }
    }
    if op == OP_ABRIR_ATRIBUTO {
        let d = o.datos_rehacer(&rg.datos);
        if d.len() >= 0x28 {
            abiertos.insert(o.atributo, entrada_abierta(d, v1));
        }
    }
    if afecta_pagina(op) && !o.lcns.is_empty() {
        actualizar_sucias(sucias, o, rg.lsn);
    }
    if op == OP_BORRAR_SUCIOS {
        let d = o.datos_rehacer(&rg.datos);
        if d.len() % 16 != 0 {
            return Err(format!("DeleteDirtyClusters con {} bytes de datos, que no es múltiplo de 16", d.len()));
        }
        for i in 0..d.len() / 16 {
            let (ini, largo) = (l64(d, i * 16), l64(d, i * 16 + 8));
            for s in sucias.iter_mut() {
                for lcn in s.lcns.iter_mut() {
                    if *lcn >= ini && *lcn - ini < largo {
                        *lcn = 0;
                    }
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Cambios a un registro de la MFT (ya sin la matriz de actualización)
// ---------------------------------------------------------------------------

fn usado(b: &[u8]) -> usize {
    l32(b, 0x18) as usize
}

fn asignado(b: &[u8]) -> usize {
    (l32(b, 0x1C) as usize).min(b.len())
}

/// Tamaño del atributo que empieza en `roff`, comprobando que cabe en lo usado.
fn atributo_en(b: &[u8], roff: usize) -> RD<usize> {
    let usado = usado(b);
    let primero = l16(b, 0x14) as usize;
    if roff < primero || roff % 8 != 0 || roff + 0x18 > usado || usado > b.len() {
        return Err(format!("no hay un atributo en {:#x} (los atributos empiezan en {:#x} y hay {:#x} bytes en uso)", roff, primero, usado));
    }
    let asize = l32(b, roff + 4) as usize;
    if asize < 0x18 || asize % 8 != 0 || roff + asize > usado {
        return Err(format!("el atributo en {:#x} dice medir {} bytes, que no caben en los {:#x} en uso", roff, asize, usado));
    }
    Ok(asize)
}

/// Cambia el tamaño del atributo en `roff` de `viejo` a `nuevo` bytes,
/// moviendo lo que sigue y ajustando los bytes en uso.
fn redimensionar(b: &mut [u8], roff: usize, viejo: usize, nuevo: usize) -> RD<()> {
    let u = usado(b);
    if nuevo > viejo {
        let delta = nuevo - viejo;
        if u + delta > asignado(b) {
            return Err(format!("el atributo crecería {} bytes y solo quedan {} libres en el registro", delta, asignado(b).saturating_sub(u)));
        }
        b.copy_within(roff + viejo..u, roff + nuevo);
        b[roff + viejo..roff + nuevo].fill(0);
        e32(b, 0x18, (u + delta) as u32);
    } else if nuevo < viejo {
        let delta = viejo - nuevo;
        b.copy_within(roff + viejo..u, roff + nuevo);
        b[u - delta..u].fill(0);
        e32(b, 0x18, (u - delta) as u32);
    }
    e32(b, roff + 4, nuevo as u32);
    Ok(())
}

fn modificar_registro(b: &mut Vec<u8>, op: u16, o: &OpNtfs, d: &[u8], mismo: bool) -> RD<()> {
    let rec = b.len();
    let roff = o.reg_off;
    let aoff = o.atr_off;
    match op {
        OP_INICIAR_REGISTRO => {
            if roff + d.len() > rec {
                return Err(format!("los {} bytes del registro no caben en {:#x} de {}", d.len(), roff, rec));
            }
            b[roff..roff + d.len()].copy_from_slice(d);
            if &b[0..4] != b"FILE" {
                return Err(String::from("después de inicializar no tiene la firma «FILE»"));
            }
            Ok(())
        }
        OP_LIBERAR_REGISTRO => {
            let banderas = l16(b, 0x16);
            e16(b, 0x16, banderas & !REG_EN_USO);
            let mut s = l16(b, 0x10).wrapping_add(1);
            if s == 0 {
                s = 1;
            }
            e16(b, 0x10, s);
            Ok(())
        }
        OP_FIN_REGISTRO => {
            if roff < l16(b, 0x14) as usize || roff + d.len() > rec {
                return Err(format!("los {} bytes finales no caben en {:#x} de {}", d.len(), roff, rec));
            }
            b[roff..roff + d.len()].copy_from_slice(d);
            e32(b, 0x18, alinear8(roff + d.len()) as u32);
            Ok(())
        }
        OP_CEROS_FIN_REGISTRO => {
            if roff + d.len() > rec {
                return Err(format!("los {} bytes a poner en cero no caben en {:#x} de {}", d.len(), roff, rec));
            }
            b[roff..roff + d.len()].fill(0);
            Ok(())
        }
        OP_CREAR_ATRIBUTO => {
            if d.len() < 0x18 {
                return Err(format!("el atributo a crear mide {} bytes, menos que su encabezado", d.len()));
            }
            let asize = l32(d, 4) as usize;
            if asize < 0x18 || asize % 8 != 0 || asize > d.len() {
                return Err(format!("el atributo a crear dice medir {} bytes y tiene {}", asize, d.len()));
            }
            let u = usado(b);
            if roff < l16(b, 0x14) as usize || roff % 8 != 0 || roff + 4 > u || u > rec {
                return Err(format!("no se puede insertar un atributo en {:#x} ({:#x} bytes en uso)", roff, u));
            }
            if u + asize > asignado(b) {
                return Err(format!("el atributo de {} bytes no cabe: quedan {} libres", asize, asignado(b).saturating_sub(u)));
            }
            b.copy_within(roff..u, roff + asize);
            b[roff..roff + asize].copy_from_slice(&d[..asize]);
            e32(b, 0x18, (u + asize) as u32);
            let id = l16(d, 0x0E);
            if id >= l16(b, 0x28) {
                e16(b, 0x28, id.wrapping_add(1));
            }
            if l32(d, 0) == TIPO_NOMBRE && d[8] == 0 && d[0x16] & 1 != 0 {
                let e = l16(b, 0x12);
                e16(b, 0x12, e.wrapping_add(1));
            }
            Ok(())
        }
        OP_BORRAR_ATRIBUTO => {
            let asize = atributo_en(b, roff)?;
            let u = usado(b);
            let era_nombre_indexado = l32(b, roff) == TIPO_NOMBRE && b[roff + 8] == 0 && b[roff + 0x16] & 1 != 0;
            b.copy_within(roff + asize..u, roff);
            b[u - asize..u].fill(0);
            e32(b, 0x18, (u - asize) as u32);
            if era_nombre_indexado {
                let e = l16(b, 0x12);
                e16(b, 0x12, e.saturating_sub(1));
            }
            Ok(())
        }
        OP_VALOR_RESIDENTE => {
            let asize = atributo_en(b, roff)?;
            if b[roff + 8] != 0 {
                return Err(format!("el atributo en {:#x} no es residente", roff));
            }
            let voff = l16(b, roff + 0x14) as usize;
            if mismo {
                if aoff + d.len() > asize {
                    return Err(format!("los {} bytes en {:#x} del atributo salen de sus {} bytes", d.len(), aoff, asize));
                }
                b[roff + aoff..roff + aoff + d.len()].copy_from_slice(d);
            } else {
                if aoff < voff {
                    return Err(format!("el valor empieza en {:#x} y la operación escribe en {:#x}", voff, aoff));
                }
                let fin = aoff + d.len();
                let nuevo = alinear8(fin);
                redimensionar(b, roff, asize, nuevo)?;
                b[roff + aoff..roff + fin].copy_from_slice(d);
                b[roff + fin..roff + nuevo].fill(0);
                e32(b, roff + 0x10, (fin - voff) as u32);
            }
            Ok(())
        }
        OP_PARES_DE_MAPEO => {
            let asize = atributo_en(b, roff)?;
            if b[roff + 8] == 0 {
                return Err(format!("el atributo en {:#x} es residente y no tiene lista de ejecuciones", roff));
            }
            let desp_runs = l16(b, roff + 0x20) as usize;
            if aoff < desp_runs || aoff > asize {
                return Err(format!("la lista de ejecuciones empieza en {:#x} y la operación escribe en {:#x} de un atributo de {}", desp_runs, aoff, asize));
            }
            let fin = aoff + d.len();
            let nuevo = alinear8(fin);
            redimensionar(b, roff, asize, nuevo)?;
            b[roff + aoff..roff + fin].copy_from_slice(d);
            b[roff + fin..roff + nuevo].fill(0);
            let vini = l64(b, roff + 0x10);
            let runs = ejecuciones::decodificar(&b[roff + desp_runs..roff + fin], vini).map_err(|t| format!("la lista de ejecuciones resultante es inválida: {}", t))?;
            let total = ejecuciones::clusteres(&runs);
            if total > 0 {
                e64(b, roff + 0x18, vini + total - 1);
            }
            Ok(())
        }
        OP_TAMANOS => {
            let asize = atributo_en(b, roff)?;
            if b[roff + 8] == 0 || d.len() < 0x18 {
                return Err(format!("SetNewAttributeSizes necesita un atributo no residente y 24 bytes (hay {})", d.len()));
            }
            e64(b, roff + 0x28, l64(d, 0));
            e64(b, roff + 0x30, l64(d, 8));
            e64(b, roff + 0x38, l64(d, 0x10));
            if d.len() >= 0x20 && l16(b, roff + 0x20) >= 0x48 && roff + 0x48 <= roff + asize {
                e64(b, roff + 0x40, l64(d, 0x18));
            }
            Ok(())
        }
        OP_AGREGAR_RAIZ | OP_QUITAR_RAIZ | OP_VCN_RAIZ | OP_NOMBRE_RAIZ | OP_DATOS_RAIZ => modificar_raiz(b, op, roff, aoff, d),
        x => Err(format!("la operación {:#x} no es de registro", x)),
    }
}

/// Operaciones sobre la raíz de un índice (`$INDEX_ROOT`) dentro del registro.
fn modificar_raiz(b: &mut Vec<u8>, op: u16, roff: usize, aoff: usize, d: &[u8]) -> RD<()> {
    let asize = atributo_en(b, roff)?;
    if l32(b, roff) != TIPO_RAIZ_INDICE || b[roff + 8] != 0 {
        return Err(format!("el atributo en {:#x} no es un $INDEX_ROOT residente (tipo {:#x})", roff, l32(b, roff)));
    }
    let voff = l16(b, roff + 0x14) as usize;
    let nodo = roff + voff + 0x10;
    if nodo + 0x10 > roff + asize {
        return Err(String::from("el $INDEX_ROOT no tiene lugar para su encabezado de nodo"));
    }
    let ent_ini = nodo + l32(b, nodo) as usize;
    let ent_fin = nodo + l32(b, nodo + 4) as usize;
    if ent_ini > ent_fin || ent_fin > roff + asize {
        return Err(format!("las entradas del $INDEX_ROOT ({:#x}..{:#x}) salen del atributo (que termina en {:#x})", ent_ini, ent_fin, roff + asize));
    }
    let abs = roff + aoff;
    match op {
        OP_AGREGAR_RAIZ => {
            if d.len() < 0x10 {
                return Err(format!("la entrada a agregar mide {} bytes", d.len()));
            }
            let esize = l16(d, 8) as usize;
            if esize < 0x10 || esize % 8 != 0 || esize > d.len() {
                return Err(format!("la entrada a agregar dice medir {} bytes y se dieron {}", esize, d.len()));
            }
            if abs < ent_ini || abs > ent_fin {
                return Err(format!("la entrada se agrega en {:#x}, fuera de las entradas del nodo ({:#x}..{:#x})", abs, ent_ini, ent_fin));
            }
            let u = usado(b);
            if u + esize > asignado(b) {
                return Err(format!("la entrada de {} bytes no cabe en el registro (quedan {})", esize, asignado(b).saturating_sub(u)));
            }
            b.copy_within(roff + asize..u, roff + asize + esize);
            b.copy_within(abs..roff + asize, abs + esize);
            b[abs..abs + esize].copy_from_slice(&d[..esize]);
            e32(b, 0x18, (u + esize) as u32);
            e32(b, roff + 4, (asize + esize) as u32);
            let vl = l32(b, roff + 0x10);
            e32(b, roff + 0x10, vl + esize as u32);
            let (uso, asig) = (l32(b, nodo + 4), l32(b, nodo + 8));
            e32(b, nodo + 4, uso + esize as u32);
            e32(b, nodo + 8, asig + esize as u32);
            Ok(())
        }
        OP_QUITAR_RAIZ => {
            if abs < ent_ini || abs + 0x10 > ent_fin {
                return Err(format!("la entrada a quitar está en {:#x}, fuera de las entradas del nodo ({:#x}..{:#x})", abs, ent_ini, ent_fin));
            }
            let esize = l16(b, abs + 8) as usize;
            if esize < 0x10 || esize % 8 != 0 || abs + esize > ent_fin {
                return Err(format!("la entrada a quitar en {:#x} dice medir {} bytes", abs, esize));
            }
            let u = usado(b);
            b.copy_within(abs + esize..roff + asize, abs);
            b.copy_within(roff + asize..u, roff + asize - esize);
            b[u - esize..u].fill(0);
            e32(b, 0x18, (u - esize) as u32);
            e32(b, roff + 4, (asize - esize) as u32);
            let vl = l32(b, roff + 0x10);
            e32(b, roff + 0x10, vl.saturating_sub(esize as u32));
            let (uso, asig) = (l32(b, nodo + 4), l32(b, nodo + 8));
            e32(b, nodo + 4, uso.saturating_sub(esize as u32));
            e32(b, nodo + 8, asig.saturating_sub(esize as u32));
            Ok(())
        }
        _ => {
            if abs < ent_ini || abs + 0x10 > ent_fin {
                return Err(format!("la entrada está en {:#x}, fuera de las entradas del nodo ({:#x}..{:#x})", abs, ent_ini, ent_fin));
            }
            modificar_entrada(b, op, abs, d)
        }
    }
}

/// Cambios a una entrada de índice que ya está en `abs` (en la raíz o en un
/// bloque): el VCN de su subnodo, la copia de los datos del archivo y los
/// datos de una entrada de vista.
fn modificar_entrada(b: &mut [u8], op: u16, abs: usize, d: &[u8]) -> RD<()> {
    let esize = l16(b, abs + 8) as usize;
    if esize < 0x10 || abs + esize > b.len() {
        return Err(format!("la entrada en {:#x} dice medir {} bytes", abs, esize));
    }
    match op {
        OP_VCN_RAIZ | OP_VCN_BLOQUE => {
            if d.len() < 8 || esize < 0x18 {
                return Err(format!("no se puede poner el VCN: {} bytes de datos y entrada de {}", d.len(), esize));
            }
            e64(b, abs + esize - 8, l64(d, 0));
            Ok(())
        }
        OP_NOMBRE_RAIZ | OP_NOMBRE_BLOQUE => {
            let n = d.len().min(0x38);
            if abs + 0x18 + n > abs + esize {
                return Err(format!("los {} bytes de nombre no caben en la entrada de {} bytes", n, esize));
            }
            b[abs + 0x18..abs + 0x18 + n].copy_from_slice(&d[..n]);
            Ok(())
        }
        OP_DATOS_RAIZ | OP_DATOS_BLOQUE => {
            let desp = l16(b, abs) as usize;
            if desp > esize || desp + d.len() > esize {
                return Err(format!("los {} bytes de datos en el desplazamiento {} no caben en la entrada de {} bytes", d.len(), desp, esize));
            }
            b[abs + desp..abs + desp + d.len()].copy_from_slice(d);
            Ok(())
        }
        x => Err(format!("la operación {:#x} no es de entrada de índice", x)),
    }
}

// ---------------------------------------------------------------------------
// Cambios a un bloque de índice (ya sin la matriz de actualización)
// ---------------------------------------------------------------------------

fn modificar_bloque(b: &mut Vec<u8>, op: u16, aoff: usize, d: &[u8]) -> RD<()> {
    let ent_ini = 0x18 + l32(b, 0x18) as usize;
    let ent_fin = 0x18 + l32(b, 0x1C) as usize;
    let asig_fin = (0x18 + l32(b, 0x20) as usize).min(b.len());
    if ent_ini > ent_fin || ent_fin > asig_fin {
        return Err(format!("el nodo del bloque tiene entradas en {:#x}..{:#x} y espacio hasta {:#x}", ent_ini, ent_fin, asig_fin));
    }
    match op {
        OP_AGREGAR_BLOQUE => {
            if d.len() < 0x10 {
                return Err(format!("la entrada a agregar mide {} bytes", d.len()));
            }
            let esize = l16(d, 8) as usize;
            if esize < 0x10 || esize % 8 != 0 || esize > d.len() {
                return Err(format!("la entrada a agregar dice medir {} bytes y se dieron {}", esize, d.len()));
            }
            if aoff < ent_ini || aoff > ent_fin {
                return Err(format!("la entrada se agrega en {:#x}, fuera de las entradas del nodo ({:#x}..{:#x})", aoff, ent_ini, ent_fin));
            }
            if ent_fin + esize > asig_fin {
                return Err(format!("la entrada de {} bytes no cabe: quedan {} libres en el bloque", esize, asig_fin - ent_fin));
            }
            b.copy_within(aoff..ent_fin, aoff + esize);
            b[aoff..aoff + esize].copy_from_slice(&d[..esize]);
            let uso = l32(b, 0x1C);
            e32(b, 0x1C, uso + esize as u32);
            Ok(())
        }
        OP_QUITAR_BLOQUE => {
            if aoff < ent_ini || aoff + 0x10 > ent_fin {
                return Err(format!("la entrada a quitar está en {:#x}, fuera de las entradas del nodo ({:#x}..{:#x})", aoff, ent_ini, ent_fin));
            }
            let esize = l16(b, aoff + 8) as usize;
            if esize < 0x10 || esize % 8 != 0 || aoff + esize > ent_fin {
                return Err(format!("la entrada a quitar en {:#x} dice medir {} bytes", aoff, esize));
            }
            b.copy_within(aoff + esize..ent_fin, aoff);
            b[ent_fin - esize..ent_fin].fill(0);
            let uso = l32(b, 0x1C);
            e32(b, 0x1C, uso.saturating_sub(esize as u32));
            Ok(())
        }
        OP_FIN_BLOQUE => {
            if aoff < ent_ini || aoff + d.len() > asig_fin {
                return Err(format!("los {} bytes finales no caben en {:#x} (el nodo llega hasta {:#x})", d.len(), aoff, asig_fin));
            }
            b[aoff..aoff + d.len()].copy_from_slice(d);
            e32(b, 0x1C, (aoff + d.len() - 0x18) as u32);
            Ok(())
        }
        OP_VCN_BLOQUE | OP_NOMBRE_BLOQUE | OP_DATOS_BLOQUE => {
            if aoff < ent_ini || aoff + 0x10 > ent_fin {
                return Err(format!("la entrada está en {:#x}, fuera de las entradas del nodo ({:#x}..{:#x})", aoff, ent_ini, ent_fin));
            }
            modificar_entrada(b, op, aoff, d)
        }
        x => Err(format!("la operación {:#x} no es de bloque de índice", x)),
    }
}
