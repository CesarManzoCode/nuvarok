//! El formato DDF de SNIA. Un ancla en el último bloque del disco dice dónde están
//! las dos copias de la cabecera, y ella, dónde cada sección. Todo en big endian.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use super::{Campos, Formato, Metadatos, Paso, Plaza, Puesto, Salud, Situacion, Volumen, azar, leer, mal, poner};
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

const FIRMA_CABECERA: u32 = 0xde11_de11;
const FIRMA_FISICOS: u32 = 0x2222_2222;
const FIRMA_DATOS: u32 = 0x3333_3333;
const FIRMA_VIRTUALES: u32 = 0xdddd_dddd;
const FIRMA_CONFIGURACION: u32 = 0xeeee_eeee;
const FIRMA_REPUESTO: u32 = 0x5555_5555;
const FIRMA_MALOS: u32 = 0xabad_b10c;
const LARGO_GUID: usize = 24;
/// Entradas de las tablas de discos y de volúmenes: 64 bytes tras otros 64.
const ENTRADA: usize = 64;
/// Donde empiezan los discos de una configuración.
const REFERENCIAS: usize = 512;
/// Lo más que se lee de una sección.
const MAXIMO_SECCION: u32 = 1024;

/// Estado de un disco: en línea, falló, se reconstruye, no está.
const DISCO_EN_LINEA: u16 = 1;
const DISCO_FALLIDO: u16 = 2;
const DISCO_REHACIENDO: u16 = 4;
const DISCO_AUSENTE: u16 = 64;
/// Para qué está: identificador inventado, en un volumen, repuesto de todos o de
/// algunos.
const TIPO_FORZADO: u16 = 1;
const TIPO_EN_VOLUMEN: u16 = 2;
const TIPO_REPUESTO: u16 = 4;
const TIPO_REPUESTO_DE: u16 = 8;
/// Estado de un volumen, en sus tres bits bajos.
const ESTADO: u8 = 7;
const OPTIMO: u8 = 0;
const DEGRADADO: u8 = 1;
const PERDIDO: u8 = 4;
const CASI_OPTIMO: u8 = 5;
const CAMBIANDO: u8 = 8;
const INCONSISTENTE: u8 = 16;
/// Los dos bits de iniciado.
const INICIADO: u8 = 3;
const SIN_INICIAR: u8 = 0;
const INICIANDO: u8 = 1;
const INICIADO_ENTERO: u8 = 2;

/// Campos de la cabecera.
const LBA_PRIMARIA: usize = 96;
const LBA_SECUNDARIA: usize = 104;
const TIPO_CABECERA: usize = 112;
const LARGO_TRABAJO: usize = 116;
const LBA_TRABAJO: usize = 120;
/// Dónde dice la cabecera que está cada sección.
const S_CONTROLADOR: usize = 192;
const S_FISICOS: usize = 200;
const S_VIRTUALES: usize = 208;
const S_CONFIGURACION: usize = 216;
const S_DATOS: usize = 224;
const S_MALOS: usize = 232;
/// Sectores del registro de regiones sucias de cada volumen, al final del área de
/// trabajo, que el formato deja al controlador.
const AREA_REGISTRO: u64 = 2048;
/// De 1970 a 1980, donde empieza a contar DDF.
const DECADA: u64 = 3600 * 24 * (365 * 10 + 2);

/// La suma, con su propio campo en unos.
fn suma(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for (i, &x) in b.iter().enumerate() {
        c ^= u32::from(if (4..8).contains(&i) { 0xff } else { x });
        for _ in 0..8 {
            c = c >> 1 ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !c
}

fn suma_vale(b: &[u8]) -> bool {
    b.len() >= 8 && suma(b) == Campos(b).b32(4)
}

fn sellar(b: &mut [u8]) {
    let s = suma(b);
    pb32(b, 4, s);
}

fn pb16(b: &mut [u8], en: usize, v: u16) {
    poner(b, en, &v.to_be_bytes());
}

fn pb32(b: &mut [u8], en: usize, v: u32) {
    poner(b, en, &v.to_be_bytes());
}

fn pb64(b: &mut [u8], en: usize, v: u64) {
    poner(b, en, &v.to_be_bytes());
}

fn hora() -> u32 {
    let s = biblioteca::llamada::reloj_pared().unwrap_or(0).max(0) as u64 / 1_000_000_000;
    s.saturating_sub(DECADA) as u32
}

pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<bool, ErrorRaid> {
    let Some(en) = sbq::sectores(ap).checked_sub(1).filter(|_| ap.tamano_bloque() == 512) else { return Ok(false) };
    let b = leer(ap, 0, en, 1)?;
    Ok(Campos(&b).b32(0) == FIRMA_CABECERA && suma_vale(&b))
}

pub fn claves<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<Vec<Vec<u8>>, ErrorRaid> {
    let ancla = leer(ap, 0, sbq::sectores(ap).saturating_sub(1), 1)?;
    Ok(alloc::vec![ancla[8..8 + LARGO_GUID].to_vec()])
}

/// Lo que tiene un disco.
struct Leido {
    cabecera: Vec<u8>,
    controlador: Vec<u8>,
    fisicos: Vec<u8>,
    virtuales: Vec<u8>,
    /// La sección de configuración entera: registros de volúmenes y lo demás.
    configuracion: Vec<u8>,
    datos: Vec<u8>,
    /// La referencia de este disco.
    referencia: u32,
    malos: Vec<(u64, u64)>,
    total: u64,
}

impl Leido {
    fn seccion(&self, en: usize) -> (u64, u64) {
        let h = Campos(&self.cabecera);
        (u64::from(h.b32(en)), u64::from(h.b32(en + 4)))
    }

    /// Sectores que ocupa la estructura desde su cabecera.
    fn largo(&self) -> u64 {
        (0..8).map(|i| self.seccion(S_CONTROLADOR + 8 * i)).filter(|s| s.0 != u64::from(u32::MAX) && s.1 != u64::from(u32::MAX)).map(|s| s.0 + s.1).max().unwrap_or(1)
    }

    /// Dónde están sus dos copias.
    fn copias(&self) -> impl Iterator<Item = (u8, u64)> + '_ {
        let h = Campos(&self.cabecera);
        [(1u8, h.b64(LBA_PRIMARIA)), (2, h.b64(LBA_SECUNDARIA))].into_iter().filter(|c| c.1 < self.total)
    }

    /// La cuenta de escrituras; una copia que quedó abierta vale por la anterior.
    fn secuencia(&self) -> u32 {
        let h = Campos(&self.cabecera);
        h.b32(40).wrapping_sub(u32::from(h.u8(48) != 0))
    }
}

fn cabecera<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize, ancla: &[u8]) -> Result<(Vec<u8>, u64), ErrorRaid> {
    let total = sbq::sectores(ap);
    let a = Campos(ancla);
    let mut mejor: Option<(Vec<u8>, u64)> = None;
    for (tipo, en) in [(1u8, a.b64(LBA_PRIMARIA)), (2, a.b64(LBA_SECUNDARIA))] {
        if en >= total {
            continue;
        }
        let b = leer(ap, disco, en, 1)?;
        let c = Campos(&b);
        let vale = c.b32(0) == FIRMA_CABECERA && suma_vale(&b) && b[8..40] == ancla[8..40] && b[96..112] == ancla[96..112] && c.u8(TIPO_CABECERA) == tipo;
        if !vale {
            continue;
        }
        // La que quedó abierta es la de una escritura a medias.
        let orden = |c: &Campos<'_>| (c.u8(48) == 0, c.b32(40));
        if mejor.as_ref().is_none_or(|(m, _)| orden(&c) > orden(&Campos(m))) {
            mejor = Some((b, en));
        }
    }
    mejor.ok_or_else(|| mal(disco, String::from("ninguna de las dos cabeceras DDF vale")))
}

fn cargar<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize) -> Result<Leido, ErrorRaid> {
    let total = sbq::sectores(ap);
    let ancla = leer(ap, disco, total.saturating_sub(1), 1)?;
    let (cab, base) = cabecera(ap, disco, &ancla)?;
    let h = Campos(&cab);
    let mut seccion = |en: usize, que: &str, firma: Option<u32>| -> Result<Vec<u8>, ErrorRaid> {
        let (desde, largo) = (h.b32(en), h.b32(en + 4));
        if desde == u32::MAX || largo == 0 || largo > MAXIMO_SECCION {
            return Err(mal(disco, format!("la sección DDF de {} dice medir {} sectores", que, largo)));
        }
        let b = leer(ap, disco, base.saturating_add(u64::from(desde)), largo as usize)?;
        if firma.is_some_and(|f| Campos(&b).b32(0) != f || !suma_vale(&b)) {
            return Err(mal(disco, format!("la sección DDF de {} no es válida", que)));
        }
        Ok(b)
    };
    let controlador = seccion(S_CONTROLADOR, "controlador", None)?;
    let fisicos = seccion(S_FISICOS, "discos", Some(FIRMA_FISICOS))?;
    let virtuales = seccion(S_VIRTUALES, "volúmenes", Some(FIRMA_VIRTUALES))?;
    let datos = seccion(S_DATOS, "datos del disco", Some(FIRMA_DATOS))?;
    let configuracion = seccion(S_CONFIGURACION, "configuración", None)?;
    let (registro, caben) = (usize::from(h.b16(134)) * 512, usize::from(h.b16(136)));
    if registro < REFERENCIAS + caben * 12 {
        return Err(mal(disco, format!("un registro DDF de {} bytes no alcanza para {} discos", registro, caben)));
    }
    // La lista de malos es opcional.
    let mut malos = Vec::new();
    if h.b32(S_MALOS) != u32::MAX && h.b32(S_MALOS + 4) != 0 && h.b32(S_MALOS + 4) != u32::MAX {
        let b = seccion(S_MALOS, "bloques malos", None)?;
        let c = Campos(&b);
        if c.b32(0) == FIRMA_MALOS {
            if !suma_vale(&b) {
                return Err(mal(disco, String::from("la sección DDF de bloques malos no es válida")));
            }
            let cuantas = (c.b32(8) as usize).min((b.len() - 32) / 16);
            malos = (0..cuantas).map(|i| (c.b64(32 + i * 16), u64::from(c.b16(32 + i * 16 + 12)))).collect();
        }
    }
    let referencia = Campos(&datos).b32(32);
    Ok(Leido { cabecera: cab, controlador, fisicos, virtuales, configuracion, datos, referencia, malos, total })
}

/// Dónde está la entrada de 64 bytes que cumple `cual`.
fn entrada(tabla: &[u8], cual: impl Fn(&[u8]) -> bool) -> Option<usize> {
    let i = tabla.get(ENTRADA..)?.chunks_exact(ENTRADA).position(cual)?;
    Some(ENTRADA * (i + 1))
}

/// Nivel y disposición md, y cuántos lugares tiene el volumen entero.
fn forma(c: &Campos<'_>, nombre: &str) -> Result<(Nivel, u32, usize), ErrorRaid> {
    let (n, primario, variante) = (usize::from(c.b16(64)), c.u8(67), c.u8(68));
    let (grupos, secundario) = (usize::from(c.u8(69)), c.u8(71));
    let nivel = match (primario, variante, n) {
        // Espejos en franja: cada disco solo trae la configuración de su espejo.
        (1, 0, 2) if grupos > 1 && secundario == 0 => return Ok((Nivel::Raid10, 0x102, 2 * grupos)),
        (1, 1, 3) if grupos > 1 && secundario == 0 => return Ok((Nivel::Raid10, 0x103, 3 * grupos)),
        _ if grupos > 1 => None,
        (0x00, 0, _) => Some((Nivel::Raid0, 0)),
        (0x1f, _, _) => Some((Nivel::Lineal, 0)),
        (0x01, 0, 2) | (0x01, 1, 3) => Some((Nivel::Raid1, 0)),
        (0x11, 0, _) => Some((Nivel::Raid10, 0x102)),
        (0x04, 1, _) => Some((Nivel::Raid4, 0)),
        (0x05, 0, _) => Some((Nivel::Raid5, 1)),
        (0x05, 2, _) => Some((Nivel::Raid5, 0)),
        (0x05, 3, _) => Some((Nivel::Raid5, 2)),
        _ => None,
    };
    nivel.map(|(v, d)| (v, d, n)).ok_or_else(|| {
        ErrorRaid::NoSoportado(format!("«{}» es de nivel DDF {:#04x}/{} con {} discos y {} grupos de nivel {}", nombre, primario, variante, n, grupos, secundario))
    })
}

/// Un volumen: el registro más nuevo de cada uno de sus grupos.
struct Vol {
    guid: [u8; LARGO_GUID],
    grupos: Vec<Option<Vec<u8>>>,
}

fn secuencia(r: &[u8]) -> u32 {
    Campos(r).b32(36)
}

impl Vol {
    fn primero(&self) -> Option<&Vec<u8>> {
        self.grupos.iter().flatten().next()
    }
}

pub struct Ddf {
    discos: Vec<Leido>,
    /// La cabecera y las tablas del que va más adelante, que valen para todos.
    cabecera: Vec<u8>,
    fisicos: Vec<u8>,
    virtuales: Vec<u8>,
    vols: Vec<Vol>,
    /// Discos que se perdieron escrituras: volumen y disco.
    atrasados: Vec<(usize, usize)>,
    dudoso: bool,
    caben: usize,
    registro: usize,
    entera: bool,
    /// Referencias de los repuestos que entraron en un volumen: dejan de serlo.
    activados: Vec<u32>,
}

impl Ddf {
    pub fn abrir<D: AparatoBloques + ?Sized>(dados: &mut [(&str, &mut D)]) -> Result<Ddf, ErrorRaid> {
        let mut discos = Vec::new();
        for (i, (_, ap)) in dados.iter_mut().enumerate() {
            discos.push(cargar(&mut **ap, i)?);
        }
        let Some(manda) = discos.iter().max_by_key(|l| l.secuencia()) else { return Err(ErrorRaid::NoArma(String::from("no se dio ningún disco"))) };
        let h = Campos(&manda.cabecera);
        let (caben, registro) = (usize::from(h.b16(136)), usize::from(h.b16(134)) * 512);
        if let Some(i) = discos.iter().position(|l| l.cabecera[8..8 + LARGO_GUID] != manda.cabecera[8..8 + LARGO_GUID]) {
            return Err(ErrorRaid::NoArma(format!("el disco {} es de otro grupo DDF", i)));
        }
        // Todas las secciones que se comparten miden lo mismo en todos los discos.
        let entera = discos.iter().all(|l| {
            [S_CONTROLADOR, S_FISICOS, S_VIRTUALES, S_CONFIGURACION, S_DATOS].iter().all(|s| l.seccion(*s).1 == manda.seccion(*s).1) && l.cabecera[128..138] == manda.cabecera[128..138]
        });
        let mut vols: Vec<Vol> = Vec::new();
        for l in &discos {
            for r in l.configuracion.chunks_exact(registro).filter(|r| Campos(r).b32(0) == FIRMA_CONFIGURACION && suma_vale(r)) {
                let c = Campos(r);
                let guid = c.bytes(8);
                let grupos = usize::from(c.u8(69)).max(1);
                let grupo = if grupos > 1 { usize::from(c.u8(70)) } else { 0 };
                let i = vols.iter().position(|v| v.guid == guid).unwrap_or_else(|| {
                    vols.push(Vol { guid, grupos: (0..grupos).map(|_| None).collect() });
                    vols.len() - 1
                });
                if let Some(g) = vols[i].grupos.get_mut(grupo) {
                    if g.as_ref().is_none_or(|x| secuencia(x) < secuencia(r)) {
                        *g = Some(r.to_vec());
                    }
                }
            }
        }
        // En un orden que no dependa de cómo se dieron los discos.
        vols.sort_by_key(|v| v.guid);
        let mut dudoso = false;
        let mut atrasados = Vec::new();
        for (d, l) in discos.iter().enumerate() {
            match manda.secuencia().wrapping_sub(l.secuencia()) {
                0 => {}
                // Un corte a la mitad de escribirlos; con más, faltó un rato.
                1 => dudoso = true,
                _ => atrasados.extend((0..vols.len()).map(|v| (v, d))),
            }
        }
        let (cabecera, fisicos, virtuales) = (manda.cabecera.clone(), manda.fisicos.clone(), manda.virtuales.clone());
        Ok(Ddf { discos, cabecera, fisicos, virtuales, vols, atrasados, dudoso, caben, registro, entera, activados: Vec::new() })
    }

    fn fisico(&self, referencia: u32) -> Option<usize> {
        entrada(&self.fisicos, |e| Campos(e).b32(LARGO_GUID) == referencia).filter(|_| referencia != 0 && referencia != u32::MAX)
    }

    fn estado_de(&self, referencia: u32) -> u16 {
        self.fisico(referencia).map_or(0, |e| Campos(&self.fisicos).b16(e + 30))
    }

    fn cambiar_fisico(&mut self, referencia: u32, quita: u16, pone: u16, tipo_quita: u16, tipo_pone: u16) {
        let Some(e) = self.fisico(referencia) else { return };
        let (tipo, estado) = (Campos(&self.fisicos).b16(e + 28), Campos(&self.fisicos).b16(e + 30));
        pb16(&mut self.fisicos, e + 28, tipo & !tipo_quita | tipo_pone);
        pb16(&mut self.fisicos, e + 30, estado & !quita | pone);
    }

    /// Las partes ocupadas de un disco: sector y cuántos.
    fn usado(&self, referencia: u32) -> Vec<(u64, u64)> {
        let registros = self.vols.iter().flat_map(|v| v.grupos.iter().flatten());
        let mut u: Vec<(u64, u64)> = registros
            .filter_map(|r| {
                let c = Campos(r);
                let k = (0..usize::from(c.b16(64)).min(self.caben)).find(|k| c.b32(REFERENCIAS + 4 * k) == referencia)?;
                Some((c.b64(REFERENCIAS + 4 * self.caben + 8 * k), c.b64(72)))
            })
            .collect();
        u.sort_unstable();
        u
    }

    /// La sección de configuración que le toca a un disco: sus volúmenes, y lo que
    /// no es de un volumen, como estaba.
    fn configuracion_de(&self, l: &Leido) -> Vec<u8> {
        let mut b = l.configuracion.clone();
        let suyos: Vec<&Vec<u8>> = self
            .vols
            .iter()
            .flat_map(|v| v.grupos.iter().flatten())
            .filter(|r| {
                let c = Campos(r);
                (0..usize::from(c.b16(64)).min(self.caben)).any(|k| c.b32(REFERENCIAS + 4 * k) == l.referencia)
            })
            .collect();
        for r in b.chunks_exact_mut(self.registro) {
            if Campos(r).b32(0) == FIRMA_CONFIGURACION && !suyos.iter().any(|s| s[8..8 + LARGO_GUID] == r[8..8 + LARGO_GUID]) {
                r.fill(0xff);
            }
            if Campos(r).b32(0) == FIRMA_REPUESTO && self.activados.contains(&l.referencia) {
                r.fill(0xff);
            }
        }
        for s in suyos {
            let guid = &s[8..8 + LARGO_GUID];
            let mut sitio = None;
            for (i, r) in b.chunks_exact(self.registro).enumerate() {
                if Campos(r).b32(0) == FIRMA_CONFIGURACION && r[8..8 + LARGO_GUID] == *guid {
                    sitio = Some(i);
                    break;
                }
                if sitio.is_none() && Campos(r).b32(0) == u32::MAX {
                    sitio = Some(i);
                }
            }
            if let Some(d) = sitio.and_then(|i| b.get_mut(i * self.registro..(i + 1) * self.registro)) {
                d.copy_from_slice(s);
                sellar(d);
            }
        }
        b
    }
}

impl Metadatos for Ddf {
    fn volumenes(&self) -> Result<Vec<Volumen>, ErrorRaid> {
        (0..self.vols.len()).map(|v| self.volumen(v)).collect()
    }

    fn generacion(&self, _v: usize) -> u64 {
        u64::from(Campos(&self.cabecera).b32(40))
    }

    fn anotar(&mut self, v: usize, s: &Situacion, rehaciendo: &dyn Fn(usize) -> bool) -> Result<bool, ErrorRaid> {
        let caben = self.caben;
        let Some(vol) = self.vols.get(v) else { return Err(ErrorRaid::Argumento(format!("no hay un volumen {}", v))) };
        if !s.redundante {
            return Ok(false);
        }
        let antes = (self.fisicos.clone(), self.virtuales.clone(), vol.grupos.clone());
        let guid = vol.guid;
        let por_grupo = vol.primero().map_or(1, |r| usize::from(Campos(r).b16(64))).max(1);

        // Un atrasado se rehace entero en todos sus volúmenes.
        for (_, d) in core::mem::take(&mut self.atrasados) {
            if let Some(r) = self.discos.get(d).map(|l| l.referencia) {
                self.cambiar_fisico(r, 0, DISCO_REHACIENDO, 0, 0);
            }
        }
        for (l, p) in s.plazas.iter().enumerate() {
            let (g, k) = (l / por_grupo, l % por_grupo);
            let Some(vieja) = self.vols[v].grupos.get(g).and_then(|r| r.as_ref()).map(|r| Campos(r).b32(REFERENCIAS + 4 * k)) else { continue };
            let mut nueva = vieja;
            match *p {
                Plaza::AlDia(d) | Plaza::Rehaciendo(d, _) => {
                    let Some(suya) = self.discos.get(d).map(|x| x.referencia) else { continue };
                    nueva = suya;
                    if suya != vieja {
                        self.cambiar_fisico(vieja, 0, DISCO_FALLIDO, 0, 0);
                        self.activados.push(suya);
                    }
                    let falta = matches!(p, Plaza::Rehaciendo(..)) || rehaciendo(d);
                    let (quita, pone) = if falta { (0, DISCO_REHACIENDO) } else { (DISCO_REHACIENDO, 0) };
                    self.cambiar_fisico(suya, quita, pone | DISCO_EN_LINEA, TIPO_REPUESTO | TIPO_REPUESTO_DE, TIPO_EN_VOLUMEN);
                }
                Plaza::Fuera(Some(_)) => self.cambiar_fisico(vieja, 0, DISCO_FALLIDO, 0, 0),
                Plaza::Fuera(None) => {
                    self.cambiar_fisico(vieja, DISCO_EN_LINEA, DISCO_FALLIDO | DISCO_AUSENTE, 0, 0);
                    nueva = 0;
                }
            }
            if nueva != vieja {
                if let Some(r) = self.vols[v].grupos.get_mut(g).and_then(|r| r.as_mut()) {
                    pb32(r, REFERENCIAS + 4 * k, nueva);
                    if nueva != 0 {
                        pb64(r, REFERENCIAS + 4 * caben + 8 * k, s.desde.get(l).copied().unwrap_or(0));
                    }
                }
                // Un fallido que ya no está en ningún volumen sale de la tabla.
                if self.usado(vieja).is_empty() && self.estado_de(vieja) & DISCO_FALLIDO != 0 {
                    if let Some(e) = self.fisico(vieja) {
                        self.fisicos[e..e + ENTRADA].fill(0xff);
                        let usadas = Campos(&self.fisicos).b16(8).saturating_sub(1);
                        pb16(&mut self.fisicos, 8, usadas);
                    }
                }
            }
        }

        // Con dos copias vivas de tres, un espejo sigue teniendo redundancia.
        let grupos_flojos = s.plazas.chunks(por_grupo).filter(|g| g.iter().any(|p| !matches!(p, Plaza::AlDia(_))));
        let sobra = grupos_flojos.clone().count() > 0 && grupos_flojos.clone().all(|g| g.iter().filter(|p| matches!(p, Plaza::AlDia(_))).count() >= 2);
        let espejo = self.vols[v].primero().is_some_and(|r| Campos(r).u8(67) == 1);
        let estado = match s.hoy {
            Salud::Entera => OPTIMO,
            Salud::Degradada if espejo && sobra => CASI_OPTIMO,
            Salud::Degradada => DEGRADADO,
            Salud::Perdida => PERDIDO,
        };
        if let Some(e) = entrada(&self.virtuales, |e| e[..LARGO_GUID] == guid) {
            let (viejo, iniciado) = (self.virtuales[e + 32], self.virtuales[e + 33]);
            self.virtuales[e + 32] = viejo & !(ESTADO | INCONSISTENTE) | estado | if s.con_diferencias() { INCONSISTENTE } else { 0 };
            let cuanto = match s.pendiente {
                None => INICIADO_ENTERO,
                Some(0) => SIN_INICIAR,
                Some(_) => INICIANDO,
            };
            self.virtuales[e + 33] = iniciado & !INICIADO | cuanto;
        }
        let hora = hora();
        for (r, viejo) in self.vols[v].grupos.iter_mut().zip(&antes.2) {
            if let (Some(r), Some(viejo)) = (r, viejo) {
                if r != viejo {
                    let n = secuencia(r).wrapping_add(1);
                    pb32(r, 36, n);
                    pb32(r, 32, hora);
                }
            }
        }
        Ok(antes.0 != self.fisicos || antes.1 != self.virtuales || antes.2 != self.vols[v].grupos)
    }

    fn subir(&mut self, _v: usize) {
        let n = Campos(&self.cabecera).b32(40).wrapping_add(1);
        pb32(&mut self.cabecera, 40, n);
        pb32(&mut self.cabecera, 44, hora());
        self.dudoso = false;
    }

    /// Primero una copia entera y después la otra, cada una abierta mientras se
    /// escribe: siempre queda una que vale. El ancla, al final.
    fn pasos(&self, _v: usize, disco: usize) -> Vec<Paso> {
        let Some(l) = self.discos.get(disco) else { return Vec::new() };
        // Lo que dice de este disco y no de los demás: dónde está cada cosa.
        let mut cabecera = self.cabecera.clone();
        cabecera[LBA_PRIMARIA..TIPO_CABECERA].copy_from_slice(&l.cabecera[LBA_PRIMARIA..TIPO_CABECERA]);
        cabecera[LARGO_TRABAJO..LBA_TRABAJO + 8].copy_from_slice(&l.cabecera[LARGO_TRABAJO..LBA_TRABAJO + 8]);
        cabecera[S_CONTROLADOR..256].copy_from_slice(&l.cabecera[S_CONTROLADOR..256]);
        let con = |tipo: u8, abierta: u8| {
            let mut h = cabecera.clone();
            h[TIPO_CABECERA] = tipo;
            h[48] = abierta;
            if tipo == 0 {
                pb32(&mut h, 40, u32::MAX);
            }
            sellar(&mut h);
            h
        };
        let (mut fisicos, mut virtuales) = (self.fisicos.clone(), self.virtuales.clone());
        sellar(&mut fisicos);
        sellar(&mut virtuales);
        let configuracion = self.configuracion_de(l);
        let mut pasos = Vec::new();
        for (tipo, base) in l.copias() {
            pasos.push(Paso { sector: base, bytes: con(tipo, 1), aparte: !pasos.is_empty() });
            let secciones = [(S_CONTROLADOR, &l.controlador), (S_FISICOS, &fisicos), (S_VIRTUALES, &virtuales), (S_CONFIGURACION, &configuracion), (S_DATOS, &l.datos)];
            for (i, (s, bytes)) in secciones.into_iter().enumerate() {
                pasos.push(Paso { sector: base.saturating_add(l.seccion(s).0), bytes: bytes.clone(), aparte: i == 0 });
            }
            pasos.push(Paso { sector: base, bytes: con(tipo, 0), aparte: true });
        }
        if let Some(fin) = l.total.checked_sub(1) {
            pasos.push(Paso { sector: fin, bytes: con(0, 0xff), aparte: true });
        }
        pasos
    }

    fn repuestos(&self) -> Vec<usize> {
        (0..self.discos.len()).filter(|&d| self.sirve_de_repuesto(d)).collect()
    }

    fn repuesto(&self, v: usize, dev: u64, sirve: &dyn Fn(usize) -> bool) -> Option<(usize, u64)> {
        let vol = self.vols.get(v)?;
        // Primero los apartados para este volumen.
        let mut candidatos: Vec<usize> = self.repuestos().into_iter().filter(|d| sirve(*d) && self.dedicado(*d, vol).is_none_or(|x| x)).collect();
        candidatos.sort_by_key(|d| self.dedicado(*d, vol) != Some(true));
        candidatos.into_iter().find_map(|d| {
            let r = self.discos.get(d)?.referencia;
            let usado = self.usado(r);
            let suyo = vol.grupos.iter().flatten().any(|g| (0..usize::from(Campos(g).b16(64)).min(self.caben)).any(|k| Campos(g).b32(REFERENCIAS + 4 * k) == r));
            if suyo {
                return None;
            }
            let tope = Campos(&self.fisicos).b64(self.fisico(r)? + 32);
            let mut en = 0u64;
            for (a, n) in usado {
                if a.saturating_sub(en) >= dev {
                    break;
                }
                en = en.max(a.saturating_add(n));
            }
            (en.checked_add(dev)? <= tope).then_some((d, en))
        })
    }

    fn agregar(&mut self, disco: usize, _serie: &str, sectores: u64) -> Result<Vec<Paso>, ErrorRaid> {
        // Tanto espacio al final como en los que ya están.
        let Some(modelo) = self.discos.first() else { return Err(ErrorRaid::Argumento(String::from("el grupo no tiene discos"))) };
        let mut cabecera = modelo.cabecera.clone();
        let mut tope = sectores.saturating_sub(1);
        for campo in [LBA_PRIMARIA, LBA_SECUNDARIA, LBA_TRABAJO] {
            let vieja = Campos(&cabecera).b64(campo);
            if vieja == u64::MAX {
                continue;
            }
            let nueva = sectores.checked_sub(modelo.total.saturating_sub(vieja)).ok_or_else(|| ErrorRaid::Argumento(format!("en un disco de {} sectores no caben los metadatos DDF", sectores)))?;
            pb64(&mut cabecera, campo, nueva);
            tope = tope.min(nueva);
        }
        let Some(e) = entrada(&self.fisicos, |e| e[..LARGO_GUID].iter().all(|b| *b == 0xff)) else {
            return Err(ErrorRaid::NoSoportado(String::from("más discos en la tabla DDF")));
        };
        let mut referencia = u32::from_be_bytes(azar()?);
        while referencia == 0 || referencia == u32::MAX || self.fisico(referencia).is_some() {
            referencia = u32::from_be_bytes(azar()?);
        }
        let mut guid = [0u8; LARGO_GUID];
        guid[..8].copy_from_slice(b"NUVAROK ");
        guid[8..].copy_from_slice(&azar::<16>()?);

        let mut datos = alloc::vec![0xffu8; modelo.datos.len()];
        pb32(&mut datos, 0, FIRMA_DATOS);
        poner(&mut datos, 8, &guid);
        pb32(&mut datos, 32, referencia);
        // La referencia y el identificador son inventados, no sacados del disco.
        poner(&mut datos, 36, &[1, 1]);
        poner(&mut datos, 38, &[b' '; 32]);
        poner(&mut datos, 38, b"Nuvarok");
        sellar(&mut datos);

        let f = &mut self.fisicos;
        f[e..e + ENTRADA].fill(0xff);
        poner(f, e, &guid);
        pb32(f, e + 24, referencia);
        pb16(f, e + 28, TIPO_FORZADO | TIPO_REPUESTO);
        pb16(f, e + 30, DISCO_EN_LINEA);
        pb64(f, e + 32, tope);
        poner(f, e + 40, b"Information: nil\0\0");
        let usadas = Campos(f).b16(8).saturating_add(1);
        pb16(f, 8, usadas);

        let nuevo = Leido {
            cabecera,
            controlador: modelo.controlador.clone(),
            fisicos: Vec::new(),
            virtuales: Vec::new(),
            configuracion: alloc::vec![0xffu8; modelo.configuracion.len()],
            datos,
            referencia,
            malos: Vec::new(),
            total: sectores,
        };
        self.discos.push(nuevo);
        if self.discos.len() != disco + 1 {
            return Err(ErrorRaid::Argumento(String::from("el disco no lleva el número que sigue")));
        }
        // Sus metadatos van con los de todos, en la próxima anotación.
        Ok(Vec::new())
    }

    fn lugar_mapa(&self, v: usize, disco: usize) -> Option<(u64, u64)> {
        let l = self.discos.get(disco)?;
        let h = Campos(&l.cabecera);
        let (desde, largo) = (h.b64(LBA_TRABAJO), u64::from(h.b32(LARGO_TRABAJO)));
        let fin = desde.checked_add(largo)?.checked_sub(AREA_REGISTRO.checked_mul(v as u64)?)?;
        let en = fin.checked_sub(AREA_REGISTRO).filter(|en| *en >= desde)?;
        // El área de trabajo puede compartir sitio con una de las copias.
        let estructura = l.largo();
        let pisa = l.copias().any(|(_, base)| en < base.saturating_add(estructura) && base < fin);
        (!pisa && fin < l.total).then_some((en, AREA_REGISTRO))
    }
}

impl Ddf {
    fn sirve_de_repuesto(&self, d: usize) -> bool {
        let Some(l) = self.discos.get(d) else { return false };
        let Some(e) = self.fisico(l.referencia) else { return false };
        let c = Campos(&self.fisicos);
        let (tipo, estado) = (c.b16(e + 28), c.b16(e + 30));
        tipo & (TIPO_REPUESTO | TIPO_REPUESTO_DE) != 0 && estado & DISCO_EN_LINEA != 0 && estado & (DISCO_FALLIDO | DISCO_AUSENTE | DISCO_REHACIENDO) == 0 && self.usado(l.referencia).is_empty()
    }

    /// Si el disco está apartado para unos volúmenes: si este es uno de ellos.
    fn dedicado(&self, d: usize, vol: &Vol) -> Option<bool> {
        let l = self.discos.get(d)?;
        let r = l.configuracion.chunks_exact(self.registro).find(|r| Campos(r).b32(0) == FIRMA_REPUESTO && suma_vale(r))?;
        let c = Campos(r);
        // El bit dice que es de unos volúmenes; sin él, es de todos.
        if c.u8(19) & 1 == 0 {
            return None;
        }
        let cuantos = usize::from(c.b16(20));
        Some(r.get(32..)?.chunks_exact(32).take(cuantos).any(|x| x[..LARGO_GUID] == vol.guid))
    }

    fn volumen(&self, v: usize) -> Result<Volumen, ErrorRaid> {
        let vol = &self.vols[v];
        let Some(registro) = vol.primero() else { return Err(ErrorRaid::NoArma(String::from("un volumen DDF sin configuración"))) };
        let c = Campos(registro);
        let virtual_ = entrada(&self.virtuales, |e| e[..LARGO_GUID] == vol.guid);
        let (nombre, estado, iniciado) = virtual_.map_or((String::new(), 0, INICIADO_ENTERO), |e| (Campos(&self.virtuales).texto(e + 48, 16), self.virtuales[e + 32], self.virtuales[e + 33]));
        if estado & CAMBIANDO != 0 {
            return Err(ErrorRaid::NoSoportado(format!("«{}» está a mitad de un cambio de forma", nombre)));
        }
        let (nivel, disposicion, lugares) = forma(&c, &nombre)?;
        let por_grupo = usize::from(c.b16(64));
        if por_grupo == 0 || por_grupo > self.caben {
            return Err(ErrorRaid::NoArma(format!("«{}» dice tener {} discos por grupo", nombre, por_grupo)));
        }
        let puestos: Vec<Puesto> = (0..lugares)
            .map(|l| {
                let mut p = Puesto { disco: None, rehacer: None, falta: String::from("no se dio su disco"), desde: 0, sectores: c.b64(72), malos: Vec::new() };
                let k = l % por_grupo;
                let Some(x) = vol.grupos.get(l / por_grupo).and_then(|r| r.as_ref()).map(|r| Campos(r)) else { return p };
                p.sectores = x.b64(72);
                let referencia = x.b32(REFERENCIAS + 4 * k);
                let Some((d, l)) = self.discos.iter().enumerate().find(|(_, l)| l.referencia == referencia && referencia != 0) else { return p };
                let estado = self.estado_de(referencia);
                if estado & (DISCO_FALLIDO | DISCO_AUSENTE) != 0 || estado & DISCO_EN_LINEA == 0 {
                    p.falta = format!("el firmware da el disco {} por fallido o ausente (estado {:#06x})", d, estado);
                    return p;
                }
                p.falta = if nivel.redundante() && estado & DISCO_REHACIENDO != 0 {
                    format!("el disco {} se estaba reconstruyendo", d)
                } else if nivel.redundante() && self.atrasados.contains(&(v, d)) {
                    format!("el disco {} se perdió escrituras del conjunto", d)
                } else {
                    String::new()
                };
                p.rehacer = (!p.falta.is_empty()).then_some(0);
                p.desde = x.b64(REFERENCIAS + 4 * self.caben + 8 * k);
                let fin = p.desde.saturating_add(p.sectores);
                p.malos = l.malos.iter().copied().filter(|m| m.0 < fin && p.desde < m.0.saturating_add(m.1)).collect();
                p.disco = Some(d);
                p
            })
            .collect();
        let trozo = 1u64.checked_shl(u32::from(c.u8(66))).unwrap_or(0);
        let chico = puestos.iter().map(|p| p.sectores).min().unwrap_or(0);
        let enteras = chico / trozo.max(1) * trozo;
        let n = lugares as u64;
        let caben = match nivel {
            Nivel::Raid1 => chico,
            Nivel::Raid4 | Nivel::Raid5 => enteras.saturating_mul(n - 1),
            Nivel::Raid10 => (enteras / trozo.max(1)).saturating_mul(n) / u64::from(disposicion & 0xff) * trozo,
            Nivel::Lineal => puestos.iter().fold(0, |s: u64, p| s.saturating_add(p.sectores)),
            _ => enteras.saturating_mul(n),
        };
        // El tamaño del registro es el del grupo, no el del volumen.
        let sectores = if c.u8(69) > 1 { caben } else { c.b64(80).min(caben) };
        let mut uuid = [0u8; 16];
        for (i, b) in vol.guid.iter().enumerate() {
            uuid[i % 16] ^= b;
        }
        Ok(Volumen {
            formato: Formato::Ddf,
            nombre,
            uuid,
            nivel,
            disposicion,
            trozo: if matches!(nivel, Nivel::Raid1 | Nivel::Lineal) { 0 } else { trozo },
            sectores,
            sucio: estado & INCONSISTENTE != 0 || iniciado & INICIADO != INICIADO_ENTERO || self.dudoso,
            solo_lectura: if !self.entera {
                Some(String::from("sus discos no reparten igual los metadatos DDF"))
            } else if vol.grupos.iter().any(|g| g.is_none()) {
                Some(String::from("falta la configuración de uno de sus grupos"))
            } else {
                None
            },
            puestos,
        })
    }
}
