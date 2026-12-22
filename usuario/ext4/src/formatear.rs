//! El formateador: crea en un aparato un ext4 vacío como el de `mkfs.ext4` sin
//! redimensionado: extents, flex_bg, sparse_super, metadata_csum, índice de
//! directorios, diario jbd2 en el nodo 8, raíz y `lost+found`.
//!
//! Para tardar segundos también en una memoria USB lenta solo se escribe la
//! tabla de nodos del primer grupo: la de los demás queda «sin iniciar» (el
//! volumen la pone en ceros al usarla). Del diario se escribe el primer MiB.
//! El superbloque primario va al final, detrás de una barrera: un formateo
//! cortado no se reconoce como ext4.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use comun::archivos::{ErrorArchivos, Permisos, Tiempo};
use comun::bloques::AparatoBloques;

use crate::asignacion::poner_bit;
use crate::crc::crc32c;
use crate::diario::{INC_64BITS, INC_CSUM_V3, INC_REVOCAR, MAGIA_DIARIO, TIPO_SB_V2};
use crate::directorio::poner_ent;
use crate::formato::*;

/// Lo que se puede elegir al formatear.
#[derive(Clone, Debug)]
pub struct OpcionesFormato {
    /// Etiqueta del volumen (hasta 16 bytes).
    pub etiqueta: String,
    /// Identificador del volumen; tiene que ser nuevo en cada formateo.
    pub uuid: [u8; 16],
    /// La hora, en segundos desde 1970.
    pub ahora_s: i64,
}

/// Un formateo que falló: el aparato vuelve a quien lo dio.
pub struct ErrorFormato<B> {
    pub aparato: B,
    pub error: ErrorArchivos,
    /// En qué paso falló.
    pub motivo: String,
}

impl<B> fmt::Display for ErrorFormato<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no se pudo formatear como ext4: {}: {}", self.motivo, self.error)
    }
}

impl<B> fmt::Debug for ErrorFormato<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Lo menos que mide un aparato para formatearlo.
pub const MINIMO_FORMATO: u64 = 8 << 20;

const MAX_ESCRITURA: usize = 1 << 20;
const TAM_INODO: usize = 256;
const EXTRA_INODO: usize = 32;
const PRIMER_INODO: u32 = 11;
const INODO_DIARIO: u32 = 8;
const INODO_PERDIDOS: u32 = 11;
const LOG_GRUPOS_FLEX: u32 = 4;
const BYTES_PERDIDOS: usize = 16 * 1024;
/// 131072 bloques caben en los cuatro tramos del propio nodo del diario.
const MAX_BLOQUES_DIARIO: u64 = 131_072;
const MIN_TRAMO_DIARIO: u64 = 1024;

type Paso<T> = Result<T, (ErrorArchivos, String)>;

/// La geometría del volumen.
struct Plan {
    tb: usize,
    bpg: u64,
    primer: u64,
    bloques: u64,
    grupos: u32,
    ipg: u32,
    /// Bloques de la tabla de nodos de cada grupo.
    itb: u64,
    es64: bool,
    tam_desc: usize,
    /// Bloques de descriptores de grupo.
    gdt: u64,
}

impl Plan {
    fn inicio(&self, g: u32) -> u64 {
        self.primer + u64::from(g) * self.bpg
    }

    fn en_grupo(&self, g: u32) -> u64 {
        (self.bloques - self.inicio(g)).min(self.bpg)
    }
}

fn tiene_super(g: u32) -> bool {
    if g <= 1 {
        return true;
    }
    [3u64, 5, 7].iter().any(|&base| {
        let mut p = base;
        while p < u64::from(g) {
            p *= base;
        }
        p == u64::from(g)
    })
}

fn planear(td: usize, bytes: u64) -> Paso<Plan> {
    let mal = |e, t: String| Err((e, t));
    if !matches!(td, 512 | 1024 | 2048 | 4096) {
        return mal(ErrorArchivos::NoSoportado, format!("bloques de aparato de {} bytes", td));
    }
    if bytes < MINIMO_FORMATO {
        return mal(ErrorArchivos::SinEspacio, format!("el aparato mide {} bytes y hacen falta {}", bytes, MINIMO_FORMATO));
    }
    let tb = if bytes < 64 << 20 { 1024 } else { 4096 }.max(td);
    let bpg = 8 * tb as u64;
    let primer = u64::from(tb == 1024);
    let por_nodo: u64 = if bytes < 512 << 20 {
        4096
    } else if bytes <= 4 << 40 {
        16384
    } else {
        32768
    };
    let mut bloques = bytes / tb as u64;
    loop {
        let grupos = (bloques - primer).div_ceil(bpg);
        if grupos > 1 << 24 {
            return mal(ErrorArchivos::NoSoportado, format!("el aparato pide {} grupos", grupos));
        }
        let por_bloque = (tb / TAM_INODO) as u64;
        let paso = por_bloque.max(8);
        let tope = (8 * tb as u64).min(u64::from(u32::MAX) / grupos / paso * paso);
        let ipg = (bytes / por_nodo).div_ceil(grupos).max(16).next_multiple_of(paso).min(tope);
        let itb = ipg * TAM_INODO as u64 / tb as u64;
        let es64 = bloques > u64::from(u32::MAX);
        let tam_desc = if es64 { 64 } else { 32 };
        let gdt = (grupos * tam_desc as u64).div_ceil(tb as u64);
        // Sin meta_bg los descriptores tienen que caber en el primer grupo.
        if gdt + 64 > bpg {
            return mal(ErrorArchivos::NoSoportado, format!("los descriptores ocupan {} bloques y un grupo tiene {}", gdt, bpg));
        }
        // Un último grupo en el que no caben sus metadatos se deja fuera.
        let resto = (bloques - primer) % bpg;
        let sobrecarga = 2 + itb + if tiene_super(grupos as u32 - 1) { 1 + gdt } else { 0 };
        if grupos > 1 && resto != 0 && resto < sobrecarga + 50 {
            bloques -= resto;
            continue;
        }
        return Ok(Plan { tb, bpg, primer, bloques, grupos: grupos as u32, ipg: ipg as u32, itb, es64, tam_desc, gdt });
    }
}

/// Los bloques ya repartidos, como rangos `[a, z)` ordenados y sin solaparse.
struct Ocupados {
    rangos: Vec<(u64, u64)>,
    primer: u64,
    fin: u64,
}

impl Ocupados {
    fn ocupar(&mut self, a: u64, z: u64) {
        let i = self.rangos.partition_point(|r| r.1 < a);
        let mut j = i;
        let (mut a, mut z) = (a, z);
        while j < self.rangos.len() && self.rangos[j].0 <= z {
            a = a.min(self.rangos[j].0);
            z = z.max(self.rangos[j].1);
            j += 1;
        }
        self.rangos.splice(i..j, [(a, z)]);
    }

    /// Reserva `n` bloques seguidos, los primeros libres desde `desde`.
    fn reservar(&mut self, desde: u64, n: u64, para: &str) -> Paso<u64> {
        let mut p = desde.max(self.primer);
        let mut i = self.rangos.partition_point(|r| r.1 <= p);
        while i < self.rangos.len() && self.rangos[i].0 < p + n {
            p = p.max(self.rangos[i].1);
            i += 1;
        }
        if p + n > self.fin {
            return Err((ErrorArchivos::SinEspacio, format!("no quedan {} bloques seguidos para {}", n, para)));
        }
        self.ocupar(p, p + n);
        Ok(p)
    }

    /// Las partes ocupadas de `[a, z)`.
    fn dentro(&self, a: u64, z: u64) -> impl Iterator<Item = (u64, u64)> + '_ {
        let i = self.rangos.partition_point(|r| r.1 <= a);
        self.rangos[i..].iter().take_while(move |r| r.0 < z).map(move |r| (r.0.max(a), r.1.min(z)))
    }

    fn libres_de(&self, a: u64, z: u64) -> Vec<(u64, u64)> {
        let mut v = Vec::new();
        let mut p = a;
        for (x, y) in self.dentro(a, z) {
            if x > p {
                v.push((p, x));
            }
            p = y;
        }
        if z > p {
            v.push((p, z));
        }
        v
    }

    /// Hasta cuatro tramos libres que sumen `n` bloques, desde `desde`.
    fn tramos(&self, desde: u64, n: u64) -> Option<Vec<(u64, u64)>> {
        let mut tramos = Vec::new();
        let mut falta = n;
        for (a, z) in [(desde, self.fin), (self.primer, desde)] {
            for (mut x, y) in self.libres_de(a, z) {
                while falta > 0 && y - x >= falta.min(MIN_TRAMO_DIARIO) {
                    let largo = (y - x).min(falta).min(u64::from(MAX_LARGO_EXTENT));
                    tramos.push((x, largo));
                    x += largo;
                    falta -= largo;
                }
                if falta == 0 {
                    return (tramos.len() <= 4).then_some(tramos);
                }
            }
        }
        None
    }
}

/// Junta las escrituras seguidas en trozos de hasta 1 MiB.
struct Salida<'a, B: AparatoBloques> {
    aparato: &'a mut B,
    tb: usize,
    /// Primer bloque del formato de lo que está en `buf`.
    inicio: u64,
    buf: Vec<u8>,
}

impl<B: AparatoBloques> Salida<'_, B> {
    fn poner(&mut self, bloque: u64, mut datos: &[u8]) -> Paso<()> {
        if !self.buf.is_empty() && self.inicio + (self.buf.len() / self.tb) as u64 != bloque {
            self.soltar()?;
        }
        if self.buf.is_empty() {
            self.inicio = bloque;
        }
        while !datos.is_empty() {
            let n = datos.len().min(MAX_ESCRITURA - self.buf.len());
            self.buf.extend_from_slice(&datos[..n]);
            datos = &datos[n..];
            if self.buf.len() == MAX_ESCRITURA {
                self.soltar()?;
            }
        }
        Ok(())
    }

    fn ceros(&mut self, mut bloque: u64, mut n: u64) -> Paso<()> {
        let ceros = vec![0u8; MAX_ESCRITURA];
        while n > 0 {
            let k = n.min((MAX_ESCRITURA / self.tb) as u64);
            self.poner(bloque, &ceros[..k as usize * self.tb])?;
            bloque += k;
            n -= k;
        }
        Ok(())
    }

    fn soltar(&mut self) -> Paso<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let lba = self.inicio * (self.tb / self.aparato.tamano_bloque()) as u64;
        self.aparato
            .escribir(lba, &self.buf)
            .map_err(|e| (e.into(), format!("escribir {} bytes en el bloque {}: {:?}", self.buf.len(), self.inicio, e)))?;
        self.inicio += (self.buf.len() / self.tb) as u64;
        self.buf.clear();
        Ok(())
    }

    fn barrera(&mut self) -> Paso<()> {
        self.soltar()?;
        self.aparato.vaciar().map_err(|e| (e.into(), format!("vaciar el aparato: {:?}", e)))
    }
}

fn semilla_de_nodo(semilla: u32, n: u32) -> u32 {
    // Los nodos de fábrica llevan generación 0.
    crc32c(crc32c(semilla, &n.to_le_bytes()), &0u32.to_le_bytes())
}

/// Un nodo de fábrica con sus extents y sin la suma, que va al final.
fn nodo(n: u32, modo: u16, enlaces: u32, bytes: u64, tramos: &[(u64, u64)], tb: usize, ahora: Tiempo) -> Inodo {
    let mut i = Inodo::nuevo_vacio(n, TAM_INODO);
    i.poner_modo(modo & MODO_TIPO);
    i.poner_permisos(Permisos::desde_bits(modo & 0o7777));
    i.poner_extra_isize(EXTRA_INODO);
    i.poner_enlaces(enlaces);
    i.poner_tamano(bytes);
    let bloques: u64 = tramos.iter().map(|t| t.1).sum();
    i.poner_bloques_crudo(bloques * (tb as u64 / 512), false);
    i.poner_banderas(FLAG_EXTENTS);
    i.poner_acceso(ahora);
    i.poner_modificacion(ahora);
    i.poner_cambio(ahora);
    i.poner_creacion(ahora);
    let b = i.bloque_mut();
    e16(b, 0, MAGIA_EXTENTS);
    e16(b, 2, tramos.len() as u16);
    e16(b, 4, 4);
    let mut logico = 0u64;
    for (k, &(pb, largo)) in tramos.iter().enumerate() {
        let o = TAM_ENCABEZADO_EXTENT + k * TAM_ENTRADA_EXTENT;
        e32(b, o, logico as u32);
        e16(b, o + 4, largo as u16);
        e16(b, o + 6, (pb >> 32) as u16);
        e32(b, o + 8, pb as u32);
        logico += largo;
    }
    i
}

/// Pone el nodo, con su suma, en la tabla del primer grupo.
fn guardar_nodo(tabla: &mut [u8], semilla: u32, mut i: Inodo) {
    let c = crc32c(semilla_de_nodo(semilla, i.num), &i.b);
    e16(&mut i.b, ino::CSUM_LO, c as u16);
    e16(&mut i.b, ino::CSUM_HI, (c >> 16) as u16);
    let o = (i.num - 1) as usize * TAM_INODO;
    tabla[o..o + TAM_INODO].copy_from_slice(&i.b);
}

/// Un bloque de directorio con esas entradas (la última llega hasta la cola) y
/// la cola con su suma.
fn bloque_de_directorio(tb: usize, semilla: u32, dir: u32, entradas: &[(u32, &[u8])]) -> Vec<u8> {
    let mut d = vec![0u8; tb];
    let limite = tb - 12;
    let mut o = 0;
    for (k, &(n, nombre)) in entradas.iter().enumerate() {
        let largo = if k + 1 == entradas.len() { limite - o } else { largo_entrada(nombre.len()) };
        let ft = if n == 0 { FT_DESCONOCIDO } else { FT_DIRECTORIO };
        poner_ent(&mut d, o, n, largo, nombre, ft, tb);
        o += largo;
    }
    e16(&mut d, limite + 4, 12);
    d[limite + 7] = FT_COLA_CSUM;
    let c = crc32c(semilla_de_nodo(semilla, dir), &d[..limite]);
    e32(&mut d, tb - 4, c);
    d
}

fn tamano_del_diario(bloques: u64) -> u64 {
    let n = match bloques {
        0..32_768 => 1024,
        32_768..262_144 => 4096,
        262_144..524_288 => 8192,
        524_288..4_194_304 => 16_384,
        4_194_304..8_388_608 => 32_768,
        8_388_608..16_777_216 => 65_536,
        _ => MAX_BLOQUES_DIARIO,
    };
    n.min(MAX_BLOQUES_DIARIO)
}

fn superbloque_del_diario(tb: usize, bloques: u64, es64: bool, uuid: &[u8; 16]) -> Vec<u8> {
    let mut b = vec![0u8; tb];
    eb32(&mut b, 0x00, MAGIA_DIARIO);
    eb32(&mut b, 0x04, TIPO_SB_V2);
    eb32(&mut b, 0x0C, tb as u32);
    eb32(&mut b, 0x10, bloques as u32);
    eb32(&mut b, 0x14, 1);
    eb32(&mut b, 0x18, 1);
    eb32(&mut b, 0x28, INC_REVOCAR | INC_CSUM_V3 | if es64 { INC_64BITS } else { 0 });
    b[0x30..0x40].copy_from_slice(uuid);
    eb32(&mut b, 0x40, 1);
    b[0x50] = 4;
    let c = crc32c(0xFFFF_FFFF, &b[..1024]);
    eb32(&mut b, 0xFC, c);
    b
}

struct Grupo {
    bm_bloques: u64,
    bm_inodos: u64,
    tabla: u64,
}

fn escribir_volumen<B: AparatoBloques>(aparato: &mut B, p: &Plan, op: &OpcionesFormato) -> Paso<()> {
    let tb = p.tb;
    let ahora = Tiempo::nuevo(op.ahora_s, 0);
    let semilla = crc32c(0xFFFF_FFFF, &op.uuid);
    let flex = 1u32 << LOG_GRUPOS_FLEX;

    // ---- Reparto ---------------------------------------------------------

    let mut ocupados = Ocupados { rangos: Vec::new(), primer: p.primer, fin: p.bloques };
    for g in (0..p.grupos).filter(|&g| tiene_super(g)) {
        ocupados.ocupar(p.inicio(g), p.inicio(g) + 1 + p.gdt);
    }
    let mut grupos: Vec<Grupo> = Vec::with_capacity(p.grupos as usize);
    for primero in (0..p.grupos).step_by(flex as usize) {
        let n = flex.min(p.grupos - primero);
        let mut cursor = p.inicio(primero);
        let mut mapas = [[0u64; 2]; 1 << LOG_GRUPOS_FLEX];
        for k in 0..2 {
            for m in mapas.iter_mut().take(n as usize) {
                m[k] = ocupados.reservar(cursor, 1, "un mapa de bits")?;
                cursor = m[k] + 1;
            }
        }
        for m in mapas.iter().take(n as usize) {
            let tabla = ocupados.reservar(cursor, p.itb, "una tabla de nodos")?;
            cursor = tabla + p.itb;
            grupos.push(Grupo { bm_bloques: m[0], bm_inodos: m[1], tabla });
        }
    }
    let bloques_perdidos = (BYTES_PERDIDOS / tb) as u64;
    let raiz = ocupados.reservar(grupos[0].tabla + p.itb, 1, "la raíz")?;
    let perdidos = ocupados.reservar(raiz + 1, bloques_perdidos, "lost+found")?;

    let mut largo_diario = tamano_del_diario(p.bloques);
    let medio = p.inicio(p.grupos / 2);
    let diario = loop {
        if let Some(t) = ocupados.tramos(medio, largo_diario) {
            break t;
        }
        largo_diario /= 2;
        if largo_diario < MIN_TRAMO_DIARIO {
            return Err((ErrorArchivos::SinEspacio, String::from("no hay lugar para el diario")));
        }
    };
    for &(a, n) in &diario {
        ocupados.ocupar(a, a + n);
    }

    // ---- Firmas viejas ---------------------------------------------------

    let mut s = Salida { aparato, tb, inicio: 0, buf: Vec::with_capacity(MAX_ESCRITURA) };
    s.ceros(0, ((MAX_ESCRITURA / tb) as u64).min(p.bloques))?;
    s.barrera()?;

    // ---- Grupos: mapas y descriptores ------------------------------------

    let mut gdt = vec![0u8; p.gdt as usize * tb];
    let mut libres_total = 0u64;
    let ultimo = p.grupos - 1;
    for (g, gr) in grupos.iter().enumerate() {
        let g = g as u32;
        let (inicio, validos) = (p.inicio(g), p.en_grupo(g));
        let fin = inicio + validos;
        let usados: u64 = ocupados.dentro(inicio, fin).map(|(a, z)| z - a).sum();
        let propios: u64 = [(gr.bm_bloques, 1), (gr.bm_inodos, 1), (gr.tabla, p.itb)]
            .iter()
            .map(|&(a, n)| (a + n).min(fin).saturating_sub(a.max(inicio)))
            .sum();
        let libres = validos - usados;
        libres_total += libres;

        let mut banderas = 0u16;
        let (libres_nodos, dirs, sin_usar);
        if g == 0 {
            banderas |= GD_TABLA_EN_CEROS;
            libres_nodos = p.ipg - PRIMER_INODO;
            dirs = 2;
            sin_usar = p.ipg - PRIMER_INODO;
        } else {
            banderas |= GD_INODOS_SIN_INICIAR;
            libres_nodos = p.ipg;
            dirs = 0;
            sin_usar = p.ipg;
        }
        // Sin iniciar solo si el mapa se deduce de lo propio del grupo, que es
        // lo único que supone quien lo arma.
        let mut suma_bloques = 0;
        if g != 0 && g != ultimo && !tiene_super(g) && usados == propios {
            banderas |= GD_BLOQUES_SIN_INICIAR;
        } else {
            let mut bm = vec![0u8; tb];
            for (a, z) in ocupados.dentro(inicio, fin) {
                for b in a..z {
                    poner_bit(&mut bm, (b - inicio) as usize);
                }
            }
            for i in validos as usize..tb * 8 {
                poner_bit(&mut bm, i);
            }
            suma_bloques = crc32c(semilla, &bm[..(p.bpg / 8) as usize]);
            s.poner(gr.bm_bloques, &bm)?;
        }
        let mut suma_nodos = 0;
        if g == 0 {
            let mut bm = vec![0u8; tb];
            for i in (0..PRIMER_INODO as usize).chain(p.ipg as usize..tb * 8) {
                poner_bit(&mut bm, i);
            }
            suma_nodos = crc32c(semilla, &bm[..(p.ipg / 8) as usize]);
            s.poner(gr.bm_inodos, &bm)?;
        }

        let o = g as usize * p.tam_desc;
        let d = &mut gdt[o..o + p.tam_desc];
        e32(d, gd::BM_BLOQUES_LO, gr.bm_bloques as u32);
        e32(d, gd::BM_INODOS_LO, gr.bm_inodos as u32);
        e32(d, gd::TABLA_LO, gr.tabla as u32);
        e16(d, gd::LIBRES_BLOQUES_LO, libres as u16);
        e16(d, gd::LIBRES_INODOS_LO, libres_nodos as u16);
        e16(d, gd::DIRS_LO, dirs);
        e16(d, gd::BANDERAS, banderas);
        e16(d, gd::CSUM_BM_BLOQUES_LO, suma_bloques as u16);
        e16(d, gd::CSUM_BM_INODOS_LO, suma_nodos as u16);
        e16(d, gd::SIN_USAR_LO, sin_usar as u16);
        if p.es64 {
            e32(d, gd::BM_BLOQUES_HI, (gr.bm_bloques >> 32) as u32);
            e32(d, gd::BM_INODOS_HI, (gr.bm_inodos >> 32) as u32);
            e32(d, gd::TABLA_HI, (gr.tabla >> 32) as u32);
            e16(d, gd::LIBRES_BLOQUES_HI, (libres >> 16) as u16);
            e16(d, gd::LIBRES_INODOS_HI, (libres_nodos >> 16) as u16);
            e16(d, gd::SIN_USAR_HI, (sin_usar >> 16) as u16);
            e16(d, gd::CSUM_BM_BLOQUES_HI, (suma_bloques >> 16) as u16);
            e16(d, gd::CSUM_BM_INODOS_HI, (suma_nodos >> 16) as u16);
        }
        // El campo de la suma todavía vale 0, como pide el cálculo.
        let c = crc32c(crc32c(semilla, &g.to_le_bytes()), d);
        e16(d, gd::CSUM, c as u16);
    }

    // ---- Nodos y directorios ----------------------------------------------

    let mut tabla = vec![0u8; p.itb as usize * tb];
    let tramo_perdidos = [(perdidos, bloques_perdidos)];
    guardar_nodo(&mut tabla, semilla, nodo(INODO_RAIZ, MODO_DIRECTORIO | 0o755, 3, tb as u64, &[(raiz, 1)], tb, ahora));
    let nodo_diario =
        nodo(INODO_DIARIO, MODO_REGULAR | 0o600, 1, largo_diario * tb as u64, &diario, tb, ahora);
    let mut copia_diario = [0u8; 68];
    copia_diario[..60].copy_from_slice(nodo_diario.bloque());
    copia_diario[60..64].copy_from_slice(&nodo_diario.b[ino::TAM_HI..ino::TAM_HI + 4]);
    copia_diario[64..68].copy_from_slice(&nodo_diario.b[ino::TAM_LO..ino::TAM_LO + 4]);
    guardar_nodo(&mut tabla, semilla, nodo_diario);
    guardar_nodo(
        &mut tabla,
        semilla,
        nodo(INODO_PERDIDOS, MODO_DIRECTORIO | 0o700, 2, BYTES_PERDIDOS as u64, &tramo_perdidos, tb, ahora),
    );
    s.poner(grupos[0].tabla, &tabla)?;

    let entradas: [(u32, &[u8]); 3] = [(INODO_RAIZ, b"."), (INODO_RAIZ, b".."), (INODO_PERDIDOS, b"lost+found")];
    s.poner(raiz, &bloque_de_directorio(tb, semilla, INODO_RAIZ, &entradas))?;
    let entradas: [(u32, &[u8]); 2] = [(INODO_PERDIDOS, b"."), (INODO_RAIZ, b"..")];
    s.poner(perdidos, &bloque_de_directorio(tb, semilla, INODO_PERDIDOS, &entradas))?;
    let vacio = bloque_de_directorio(tb, semilla, INODO_PERDIDOS, &[(0, &b""[..])]);
    for b in 1..bloques_perdidos {
        s.poner(perdidos + b, &vacio)?;
    }

    // ---- Diario ------------------------------------------------------------

    // El principio se limpia: ahí caen las transacciones, y lo que quedara de
    // un formateo anterior no debe parecer la siguiente.
    let (primero_diario, largo_primero) = diario[0];
    s.ceros(primero_diario, largo_primero.min((MAX_ESCRITURA / tb) as u64))?;
    s.poner(primero_diario, &superbloque_del_diario(tb, largo_diario, p.es64, &op.uuid))?;

    // ---- Superbloque ------------------------------------------------------

    let mut sb = vec![0u8; LARGO_SB];
    let inodos = p.grupos * p.ipg;
    let reservados = p.bloques / 20;
    e32(&mut sb, sb::INODOS_TOTAL, inodos);
    e32(&mut sb, sb::BLOQUES_LO, p.bloques as u32);
    e32(&mut sb, sb::RESERVADOS_LO, reservados as u32);
    e32(&mut sb, sb::LIBRES_LO, libres_total as u32);
    e32(&mut sb, sb::INODOS_LIBRES, inodos - PRIMER_INODO);
    e32(&mut sb, sb::PRIMER_BLOQUE, p.primer as u32);
    let log_tb = (tb / 1024).trailing_zeros();
    e32(&mut sb, sb::LOG_TAM_BLOQUE, log_tb);
    e32(&mut sb, sb::LOG_TAM_CLUSTER, log_tb);
    e32(&mut sb, sb::BLOQUES_POR_GRUPO, p.bpg as u32);
    e32(&mut sb, sb::CLUSTERES_POR_GRUPO, p.bpg as u32);
    e32(&mut sb, sb::INODOS_POR_GRUPO, p.ipg);
    e32(&mut sb, sb::T_ESCRITURA, op.ahora_s as u32);
    e16(&mut sb, sb::MAX_MONTAJES, 0xFFFF);
    e16(&mut sb, sb::MAGIA, MAGIA);
    e16(&mut sb, sb::ESTADO, ESTADO_LIMPIO);
    // Seguir ante errores; última revisión.
    e16(&mut sb, sb::ERRORES, 1);
    e32(&mut sb, 0x40, op.ahora_s as u32);
    e32(&mut sb, sb::REVISION, 1);
    e32(&mut sb, sb::PRIMER_INODO, PRIMER_INODO);
    e16(&mut sb, sb::TAM_INODO, TAM_INODO as u16);
    e32(&mut sb, sb::COMPAT, COMPAT_DIARIO | COMPAT_ATRIBUTOS_EXT | COMPAT_INDICE_DIR);
    let incompat = INCOMPAT_TIPO_ENTRADA | INCOMPAT_EXTENTS | INCOMPAT_FLEX_BG;
    e32(&mut sb, sb::INCOMPAT, incompat | if p.es64 { INCOMPAT_64BITS } else { 0 });
    e32(
        &mut sb,
        sb::RO_COMPAT,
        RO_DISPERSO | RO_ARCHIVO_GRANDE | RO_ARCHIVO_ENORME | RO_ENLACES_DIR | RO_EXTRA_INODO | RO_CSUM_META,
    );
    sb[sb::UUID..sb::UUID + 16].copy_from_slice(&op.uuid);
    let etiqueta = op.etiqueta.as_bytes();
    sb[sb::ETIQUETA..sb::ETIQUETA + etiqueta.len()].copy_from_slice(etiqueta);
    e32(&mut sb, sb::DIARIO_INODO, INODO_DIARIO);
    for i in 0..4u32 {
        let h = crc32c(crc32c(!i, &op.uuid), &op.ahora_s.to_le_bytes());
        e32(&mut sb, sb::SEMILLA_HASH + 4 * i as usize, h);
    }
    // half_md4; copia del mapa del diario en el superbloque.
    sb[sb::HASH_DEFECTO] = 1;
    sb[sb::TIPO_RESPALDO_DIARIO] = 1;
    if p.es64 {
        e16(&mut sb, sb::TAM_DESC, p.tam_desc as u16);
        e32(&mut sb, sb::BLOQUES_HI, (p.bloques >> 32) as u32);
        e32(&mut sb, sb::RESERVADOS_HI, (reservados >> 32) as u32);
        e32(&mut sb, sb::LIBRES_HI, (libres_total >> 32) as u32);
    }
    // user_xattr y acl por omisión.
    e32(&mut sb, sb::OPCIONES_DEFECTO, 0x000C);
    e32(&mut sb, sb::T_CREACION, op.ahora_s as u32);
    sb[sb::BLOQUES_DIARIO..sb::BLOQUES_DIARIO + 68].copy_from_slice(&copia_diario);
    e16(&mut sb, sb::EXTRA_MIN, EXTRA_INODO as u16);
    e16(&mut sb, sb::EXTRA_DESEADO, EXTRA_INODO as u16);
    e32(&mut sb, sb::BANDERAS, BANDERA_HASH_CON_SIGNO);
    sb[sb::LOG_GRUPOS_FLEX] = LOG_GRUPOS_FLEX as u8;
    sb[sb::TIPO_CSUM] = 1;

    let firmar = |sb: &mut [u8]| {
        let c = crc32c(0xFFFF_FFFF, &sb[..sb::CSUM]);
        e32(sb, sb::CSUM, c);
    };
    for g in (1..p.grupos).filter(|&g| tiene_super(g)) {
        let mut b = vec![0u8; tb];
        b[..LARGO_SB].copy_from_slice(&sb);
        // Número de grupo de esta copia.
        e16(&mut b, 0x5A, g as u16);
        firmar(&mut b[..LARGO_SB]);
        s.poner(p.inicio(g), &b)?;
        s.poner(p.inicio(g) + 1, &gdt)?;
    }
    s.poner(p.primer + 1, &gdt)?;
    s.barrera()?;

    firmar(&mut sb);
    let mut b = vec![0u8; tb];
    b[POS_SB % tb..POS_SB % tb + LARGO_SB].copy_from_slice(&sb);
    s.poner((POS_SB / tb) as u64, &b)?;
    s.barrera()
}

/// Formatea el aparato entero como ext4. Borra lo que hubiera.
pub fn formatear<B: AparatoBloques>(mut aparato: B, op: &OpcionesFormato) -> Result<B, ErrorFormato<B>> {
    let r = (|| -> Paso<()> {
        if aparato.solo_lectura() {
            return Err((ErrorArchivos::SoloLectura, String::from("el aparato es de solo lectura")));
        }
        if op.etiqueta.len() > 16 {
            return Err((ErrorArchivos::NombreLargo, format!("la etiqueta mide {} bytes y caben 16", op.etiqueta.len())));
        }
        let td = aparato.tamano_bloque();
        let plan = planear(td, aparato.cantidad_bloques().saturating_mul(td as u64))?;
        escribir_volumen(&mut aparato, &plan, op)
    })();
    match r {
        Ok(()) => Ok(aparato),
        Err((error, motivo)) => Err(ErrorFormato { aparato, error, motivo }),
    }
}
