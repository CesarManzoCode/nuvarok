//! Los cambios a un grupo. Cada uno arma el árbol nuevo, prepara en disco lo
//! que ese árbol va a señalar y lo confirma; nunca escribe en extensiones que
//! el árbol vigente tenga ocupadas, salvo para copiar lo que mueve.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::tiempo::FechaHora;
use comun::bloques::AparatoBloques;

use crate::delgado::Deposito;
use crate::excepciones::Excepciones;
use crate::formato::{INICIO_DATOS, uuid_texto};
use crate::grupo::GrupoDe;
use crate::modelo::{Clase, Logico, Modelo};
use crate::nucleo::{Nucleo, TROZO, TramoLv};
use crate::texto::{Nodo, Seccion, Valor};
use crate::{ErrorVolumenes, Opciones, Progreso, Tipo};

type R<T> = Result<T, ErrorVolumenes>;

/// Bloque de las instantáneas clásicas, en sectores (4 KiB, el de `lvcreate`).
const BLOQUE_INSTANTANEA: u64 = 8;
const EXTENSIONES_POR_PASO: u64 = 16;

fn argumento(t: String) -> ErrorVolumenes {
    ErrorVolumenes::Argumento(t)
}

fn azar() -> R<[u8; 32]> {
    const LETRAS: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut v = [0u8; 32];
    biblioteca::llamada::azar_obtener(&mut v).map_err(|e| argumento(format!("sin azar para el identificador: {:?}", e)))?;
    Ok(v.map(|b| LETRAS[usize::from(b) % LETRAS.len()]))
}

fn ahora() -> u64 {
    FechaHora::ahora().a_ns().map_or(0, |ns| (ns / 1_000_000_000).max(0) as u64)
}

fn nombre_valido(n: &str) -> R<()> {
    let letras = n.bytes().all(|b| b.is_ascii_alphanumeric() || b"+_.-".contains(&b));
    let reservado = ["_mlog", "_mimage", "_tmeta", "_tdata", "_pmspare", "_cdata", "_cmeta", "_rimage", "_rmeta", "_vorigin"]
        .iter()
        .any(|r| n.contains(r))
        || n.starts_with("snapshot")
        || n.starts_with("pvmove");
    if n.is_empty() || n.len() > 127 || !letras || n.starts_with('-') || n == "." || n == ".." || reservado {
        return Err(argumento(format!("«{}» no sirve como nombre", n)));
    }
    Ok(())
}

// ----- el árbol -----

fn grupo<'t>(raiz: &'t mut Seccion, nombre: &str) -> R<&'t mut Seccion> {
    raiz.seccion_mut(nombre).ok_or_else(|| ErrorVolumenes::Formato(format!("falta la sección del grupo {}", nombre)))
}

fn logicos(g: &mut Seccion) -> R<&mut Seccion> {
    if g.seccion("logical_volumes").is_none() {
        g.poner_seccion("logical_volumes", Seccion::nueva());
    }
    g.seccion_mut("logical_volumes").ok_or_else(|| argumento(String::from("«logical_volumes» no es una sección")))
}

fn logico<'t>(g: &'t mut Seccion, nombre: &str) -> R<&'t mut Seccion> {
    logicos(g)?.seccion_mut(nombre).ok_or_else(|| ErrorVolumenes::NoExiste(format!("el volumen {}", nombre)))
}

fn segmentos(lv: &Seccion) -> Vec<Seccion> {
    (1..=lv.numero("segment_count").unwrap_or(0))
        .filter_map(|i| lv.seccion(&format!("segment{}", i)).cloned())
        .collect()
}

fn poner_segmentos(lv: &mut Seccion, v: Vec<Seccion>) {
    let viejos = lv.numero("segment_count").unwrap_or(0);
    for i in 1..=viejos {
        lv.quitar(&format!("segment{}", i));
    }
    lv.poner_numero("segment_count", v.len() as u64);
    for (i, s) in v.into_iter().enumerate() {
        lv.poner_seccion(&format!("segment{}", i + 1), s);
    }
}

fn nuevo_logico(visible: bool, segmentos: Vec<Seccion>) -> R<Seccion> {
    let mut s = Seccion::nueva();
    s.poner_cadena("id", &uuid_texto(&azar()?));
    let estado: &[&str] = if visible { &["READ", "WRITE", "VISIBLE"] } else { &["READ", "WRITE"] };
    s.poner("status", Nodo::Valor(Valor::lista_cadenas(estado)));
    s.poner_lista("flags", Vec::new());
    s.poner_numero("creation_time", ahora());
    s.poner_cadena("creation_host", "nuvarok");
    s.poner_numero("segment_count", 0);
    poner_segmentos(&mut s, segmentos);
    Ok(s)
}

fn segmento(inicio: u64, cuantas: u64, tipo: &str) -> Seccion {
    let mut s = Seccion::nueva();
    s.poner_numero("start_extent", inicio);
    s.poner_numero("extent_count", cuantas);
    s.poner_cadena("type", tipo);
    s
}

fn lista_areas(areas: &[(String, u64)]) -> Vec<Valor> {
    areas.iter().flat_map(|(n, e)| [Valor::cadena(n), Valor::Numero(*e as i64)]).collect()
}

fn segmento_franjas(inicio: u64, cuantas: u64, franja: u64, areas: &[(String, u64)]) -> Seccion {
    let mut s = segmento(inicio, cuantas, "striped");
    s.poner_numero("stripe_count", areas.len() as u64);
    if areas.len() > 1 {
        s.poner_numero("stripe_size", franja);
    }
    s.poner_lista("stripes", lista_areas(areas));
    s
}

// ----- reparto de extensiones -----

/// Un trozo de un físico: nombre, extensión y cuántas.
type Trozo = (String, u64, u64);

struct Libre(BTreeMap<String, Vec<(u64, u64)>>);

impl Libre {
    /// Lo libre de los físicos presentes que admiten reparto.
    fn de(n: &Nucleo) -> Libre {
        Libre(
            n.modelo
                .fisicos
                .iter()
                .filter(|p| p.asignable && n.fisicos.contains_key(&p.id))
                .map(|p| (p.nombre.clone(), n.modelo.libres(&p.nombre)))
                .collect(),
        )
    }

    fn en(&self, p: &str) -> u64 {
        self.0.get(p).map_or(0, |v| v.iter().map(|r| r.1).sum())
    }

    /// Físicos ordenados del más libre al menos.
    fn fisicos(&self) -> Vec<String> {
        let mut v: Vec<String> = self.0.keys().cloned().collect();
        v.sort_by_key(|p| core::cmp::Reverse(self.en(p)));
        v
    }

    fn tomar_de(&mut self, p: &str, mut n: u64) -> Vec<Trozo> {
        let mut v = Vec::new();
        if let Some(libres) = self.0.get_mut(p) {
            for r in libres.iter_mut() {
                let k = r.1.min(n);
                if k > 0 {
                    v.push((p.to_string(), r.0, k));
                    r.0 += k;
                    r.1 -= k;
                    n -= k;
                }
            }
        }
        v
    }

    /// `n` extensiones donde sea; de un solo físico si alguno las tiene.
    fn tomar(&mut self, n: u64) -> R<Vec<Trozo>> {
        let total: u64 = self.0.keys().map(|p| self.en(p)).sum();
        if total < n {
            return Err(ErrorVolumenes::SinEspacio(format!("se piden {} extensiones y quedan {}", n, total)));
        }
        if let Some(p) = self.0.keys().find(|p| self.en(p) >= n).cloned() {
            return Ok(self.tomar_de(&p, n));
        }
        let mut v: Vec<Trozo> = Vec::new();
        for p in self.fisicos() {
            let falta = n - v.iter().map(|t| t.2).sum::<u64>();
            v.extend(self.tomar_de(&p, falta));
        }
        Ok(v)
    }

    /// Un físico distinto para cada una de `cuantos` partes de `n`.
    fn tomar_separados(&mut self, cuantos: usize, n: u64) -> R<Vec<Vec<Trozo>>> {
        let elegidos: Vec<String> = self.fisicos().into_iter().filter(|p| self.en(p) >= n).take(cuantos).collect();
        if elegidos.len() < cuantos {
            return Err(ErrorVolumenes::SinEspacio(format!(
                "hacen falta {} físicos con {} extensiones libres cada uno y hay {}",
                cuantos,
                n,
                elegidos.len()
            )));
        }
        Ok(elegidos.iter().map(|p| self.tomar_de(p, n)).collect())
    }
}

/// Segmentos lineales con esos trozos, desde la extensión lógica `inicio`.
fn lineales(inicio: u64, trozos: &[Trozo]) -> Vec<Seccion> {
    let mut pos = inicio;
    trozos
        .iter()
        .map(|(p, e, n)| {
            let s = segmento_franjas(pos, *n, 0, &[(p.clone(), *e)]);
            pos += n;
            s
        })
        .collect()
}

/// Segmentos en franjas: cada corte de cualquier columna abre un segmento.
fn en_franjas(mut inicio: u64, franja: u64, mut columnas: Vec<Vec<Trozo>>) -> Vec<Seccion> {
    let mut v = Vec::new();
    loop {
        let Some(k) = columnas.iter().filter_map(|c| c.first().map(|t| t.2)).min() else { return v };
        let areas: Vec<(String, u64)> = columnas.iter().filter_map(|c| c.first().map(|t| (t.0.clone(), t.1))).collect();
        let cuantas = k * columnas.len() as u64;
        v.push(segmento_franjas(inicio, cuantas, franja, &areas));
        inicio += cuantas;
        for c in &mut columnas {
            if let Some(t) = c.first_mut() {
                t.1 += k;
                t.2 -= k;
                if t.2 == 0 {
                    c.remove(0);
                }
            }
        }
    }
}

/// Recorta los segmentos a las primeras `n` extensiones.
fn recortar(v: Vec<Seccion>, n: u64) -> Vec<Seccion> {
    v.into_iter()
        .filter(|s| s.numero("start_extent").unwrap_or(0) < n)
        .map(|mut s| {
            let inicio = s.numero("start_extent").unwrap_or(0);
            let cuantas = s.numero("extent_count").unwrap_or(0).min(n - inicio);
            s.poner_numero("extent_count", cuantas);
            s
        })
        .collect()
}

/// Llena de ceros los bytes `[desde, hasta)` de un volumen.
fn ceros(n: &mut Nucleo, lv: &str, mut desde: u64, hasta: u64) -> R<()> {
    let z = vec![0u8; TROZO];
    while desde < hasta {
        let k = (hasta - desde).min(TROZO as u64) as usize;
        n.escribir_lv(lv, desde, &z[..k])?;
        desde += k as u64;
    }
    Ok(())
}

/// El volumen visible `nombre`, cerrado.
fn existente(n: &Nucleo, nombre: &str) -> R<Logico> {
    let l = n.modelo.logico(nombre).filter(|l| l.visible).ok_or_else(|| ErrorVolumenes::NoExiste(format!("el volumen {}", nombre)))?;
    Ok(l.clone())
}

fn cerrado(n: &Nucleo, l: &Logico) -> R<()> {
    if n.abiertos.contains_key(&l.id) {
        return Err(ErrorVolumenes::EnUso(format!("{} está abierto", l.nombre)));
    }
    Ok(())
}

fn libre(n: &Nucleo, nombre: &str) -> R<()> {
    nombre_valido(nombre)?;
    if n.modelo.logico(nombre).is_some() {
        return Err(ErrorVolumenes::YaExiste(format!("el volumen {}", nombre)));
    }
    Ok(())
}

/// Nombres de los volúmenes internos de `nombre` (patas, diario, datos).
fn internos<'m>(m: &'m Modelo, nombre: &str) -> impl Iterator<Item = &'m str> {
    let prefijos = ["_mimage_", "_mlog", "_tmeta", "_tdata"].map(|s| format!("{}{}", nombre, s));
    m.logicos
        .iter()
        .map(|l| l.nombre.as_str())
        .filter(move |n| prefijos.iter().any(|p| n.starts_with(p.as_str())))
}

/// Los físicos donde tiene extensiones un volumen.
fn fisicos_de(m: &Modelo, nombre: &str) -> BTreeSet<String> {
    m.logico(nombre)
        .into_iter()
        .flat_map(|l| &l.segmentos)
        .filter_map(|s| match &s.clase {
            Clase::Franjas { areas, .. } => Some(areas.iter().map(|a| a.0.clone())),
            _ => None,
        })
        .flatten()
        .collect()
}

fn delgados_de(m: &Modelo, deposito: &str) -> Vec<(String, u64)> {
    m.logicos
        .iter()
        .filter_map(|l| match l.segmentos.first().map(|s| &s.clase) {
            Some(Clase::Delgado { deposito: d, aparato, .. }) if d == deposito => Some((l.nombre.clone(), *aparato)),
            _ => None,
        })
        .collect()
}

// ----- reserva delgada -----

/// Aplica a la reserva los mensajes pendientes del depósito y los quita del
/// grupo (el mismo protocolo que sigue LVM2).
fn aplicar_mensajes(n: &mut Nucleo, deposito: &str) -> R<()> {
    let Some(mensajes) = n.mensajes(deposito) else { return Ok(()) };
    let transaccion = match n.modelo.logico(deposito).and_then(|l| l.segmentos.first()).map(|s| &s.clase) {
        Some(Clase::Deposito { transaccion, .. }) => *transaccion,
        _ => return Ok(()),
    };
    let (id, meta, _, _) = n.deposito(deposito)?;
    let mut pendientes = Vec::new();
    for m in &mensajes {
        if let Some(borrado) = m.numero("delete") {
            pendientes.push((None, borrado, None));
            continue;
        }
        let (nombre, foto) = match (m.cadena("create"), m.cadena("create_snap")) {
            (Some(n), _) => (n, false),
            (None, Some(n)) => (n, true),
            _ => return Err(ErrorVolumenes::NoSoportado(format!("mensaje desconocido del depósito {}", deposito))),
        };
        let g = n.raiz.seccion(&n.nombre).and_then(|g| g.seccion("logical_volumes"));
        let seg = |v: &str| g.and_then(|g| g.seccion(v)?.seccion("segment1"));
        let s = seg(nombre).ok_or_else(|| ErrorVolumenes::NoExiste(format!("el volumen {} de un mensaje", nombre)))?;
        let aparato = s.numero("device_id").ok_or_else(|| argumento(format!("{} no dice su device_id", nombre)))?;
        let origen = if foto {
            let o = s.cadena("origin").and_then(seg).and_then(|o| o.numero("device_id"));
            Some(o.ok_or_else(|| argumento(format!("{} no dice su origen", nombre)))?)
        } else {
            None
        };
        pendientes.push((Some(aparato), 0, origen));
    }
    let d = n.depositos.get_mut(&id).ok_or_else(|| argumento(format!("depósito {} sin cargar", deposito)))?;
    if d.transaccion < transaccion {
        for (crear, borrar, origen) in pendientes {
            match (crear, origen) {
                (Some(a), Some(o)) => d.instantanea(a, o, transaccion)?,
                (Some(a), None) => d.crear(a, transaccion),
                (None, _) => d.borrar(borrar)?,
            }
        }
        d.transaccion = transaccion;
        d.cambiado = true;
        n.confirmar_deposito(&id, &meta)?;
    }
    let mut raiz = n.raiz.clone();
    let seg = logico(grupo(&mut raiz, &n.nombre)?, deposito)?
        .seccion_mut("segment1")
        .ok_or_else(|| argumento(format!("{} sin segmento", deposito)))?;
    seg.entradas.retain(|(c, v)| !(c.starts_with("message") && matches!(v, Nodo::Seccion(_))));
    n.confirmar(raiz)
}

/// Sube la transacción del depósito en `raiz` y le deja un mensaje.
fn anotar_mensaje(n: &mut Nucleo, raiz: &mut Seccion, deposito: &str, clave: &str, valor: Valor) -> R<u64> {
    n.deposito(deposito)?;
    let seg = logico(grupo(raiz, &n.nombre)?, deposito)?
        .seccion_mut("segment1")
        .ok_or_else(|| argumento(format!("{} sin segmento", deposito)))?;
    let antes = seg.numero("transaction_id").unwrap_or(0);
    seg.poner_numero("transaction_id", antes + 1);
    let mut m = Seccion::nueva();
    m.poner(clave, Nodo::Valor(valor));
    seg.poner_seccion("message1", m);
    Ok(antes)
}

fn segmento_delgado(cuantas: u64, deposito: &str, transaccion: u64, origen: Option<&str>, aparato: u64) -> Seccion {
    let mut s = segmento(0, cuantas, "thin");
    s.poner_cadena("thin_pool", deposito);
    s.poner_numero("transaction_id", transaccion);
    if let Some(o) = origen {
        s.poner_cadena("origin", o);
    }
    s.poner_numero("device_id", aparato);
    s
}

fn aparato_libre(m: &Modelo, deposito: &str) -> u64 {
    let usados: BTreeSet<u64> = delgados_de(m, deposito).into_iter().map(|d| d.1).collect();
    (1..).find(|i| !usados.contains(i)).unwrap_or(1)
}

/// El depósito donde va un volumen delgado que no dice cuál; si no hay, se
/// crea.
fn deposito_del_grupo(n: &mut Nucleo, pedidas: u64) -> R<String> {
    let hay = n.modelo.logicos.iter().find(|l| matches!(l.segmentos.first().map(|s| &s.clase), Some(Clase::Deposito { .. })));
    if let Some(d) = hay {
        return Ok(d.nombre.clone());
    }
    let ext = n.modelo.extension_bytes();
    let libres = Libre::de(n);
    let total: u64 = libres.fisicos().iter().map(|p| libres.en(p)).sum();
    // Lo que se llevan los metadatos.
    let meta = (2u64 << 20).max(total * ext / (64 << 10) * 64).div_ceil(ext);
    let cabe = total.saturating_sub(meta);
    let datos = if pedidas > total / 2 && pedidas <= cabe { pedidas } else { (total / 2).min(cabe) };
    crear_en(n, "deposito", datos * ext, &Tipo::Deposito { bytes_bloque: 64 << 10 })?;
    Ok(String::from("deposito"))
}

fn crear_en(n: &mut Nucleo, nombre: &str, bytes: u64, tipo: &Tipo) -> R<()> {
    libre(n, nombre)?;
    let ext = n.modelo.extension_bytes();
    if bytes == 0 {
        return Err(argumento(String::from("un volumen de 0 bytes")));
    }
    let cuantas = bytes.div_ceil(ext);
    let mut libres = Libre::de(n);
    let mut raiz = n.raiz.clone();
    let g = n.nombre.clone();
    let mut nuevos: Vec<(String, Seccion)> = Vec::new();
    match tipo {
        Tipo::Lineal => {
            let t = libres.tomar(cuantas)?;
            nuevos.push((nombre.to_string(), nuevo_logico(true, lineales(0, &t))?));
        }
        Tipo::Franjas { franjas, trozo } => {
            let k = u64::from(*franjas);
            let franja = if *trozo == 0 { 64 << 10 } else { u64::from(*trozo) };
            if k < 2 || franja < 4096 || !franja.is_power_of_two() || franja > ext {
                return Err(argumento(format!("{} franjas de {} bytes", k, franja)));
            }
            let columnas = libres.tomar_separados(*franjas as usize, cuantas.div_ceil(k))?;
            nuevos.push((nombre.to_string(), nuevo_logico(true, en_franjas(0, franja / 512, columnas))?));
        }
        Tipo::Espejo { copias } | Tipo::EspejoSinDiario { copias } => {
            let diario = matches!(tipo, Tipo::Espejo { .. });
            if !(2..=8).contains(copias) {
                return Err(argumento(format!("un espejo de {} copias", copias)));
            }
            let columnas = libres.tomar_separados(*copias as usize, cuantas)?;
            let usados: BTreeSet<String> = columnas.iter().flatten().map(|t| t.0.clone()).collect();
            let mut patas = Vec::new();
            for (i, c) in columnas.iter().enumerate() {
                let pata = format!("{}_mimage_{}", nombre, i);
                nuevos.push((pata.clone(), nuevo_logico(false, lineales(0, c))?));
                patas.push((pata, 0));
            }
            let mut s = segmento(0, cuantas, "mirror");
            s.poner_numero("mirror_count", u64::from(*copias));
            s.poner_numero("region_size", n.modelo.extension_sectores.min(4096));
            if diario {
                // Mejor en un físico sin copias, para que no caiga con ellas.
                let aparte = libres.fisicos().into_iter().find(|p| !usados.contains(p) && libres.en(p) > 0);
                let t = match aparte {
                    Some(p) => libres.tomar_de(&p, 1),
                    None => libres.tomar(1)?,
                };
                let d = format!("{}_mlog", nombre);
                nuevos.push((d.clone(), nuevo_logico(false, lineales(0, &t))?));
                s.poner_cadena("mirror_log", &d);
            }
            s.poner_lista("mirrors", lista_areas(&patas));
            nuevos.push((nombre.to_string(), nuevo_logico(true, vec![s])?));
        }
        Tipo::Deposito { bytes_bloque } => {
            let b = *bytes_bloque;
            if b < 64 << 10 || b > 1 << 30 || b % (64 << 10) != 0 {
                return Err(argumento(format!("bloque de depósito de {} bytes: múltiplo de 64 KiB hasta 1 GiB", b)));
            }
            let bloques = cuantas * ext / b;
            if bloques == 0 {
                return Err(argumento(format!("un depósito de {} bytes no tiene ni un bloque de {}", cuantas * ext, b)));
            }
            let meta = (2u64 << 20).max(bloques * 64).div_ceil(ext);
            let (meta_n, datos_n) = (format!("{}_tmeta", nombre), format!("{}_tdata", nombre));
            let t = libres.tomar(meta)?;
            nuevos.push((meta_n.clone(), nuevo_logico(false, lineales(0, &t))?));
            let t = libres.tomar(cuantas)?;
            nuevos.push((datos_n.clone(), nuevo_logico(false, lineales(0, &t))?));
            let mut s = segmento(0, cuantas, "thin-pool");
            s.poner_cadena("metadata", &meta_n);
            s.poner_cadena("pool", &datos_n);
            s.poner_numero("transaction_id", 0);
            s.poner_numero("chunk_size", b / 512);
            s.poner_cadena("discards", "passdown");
            s.poner_numero("zero_new_blocks", 1);
            nuevos.push((nombre.to_string(), nuevo_logico(true, vec![s])?));
        }
        Tipo::Delgado => {
            let deposito = deposito_del_grupo(n, cuantas)?;
            return crear_en(n, nombre, bytes, &Tipo::DelgadoEn { deposito });
        }
        Tipo::DelgadoEn { deposito } => {
            aplicar_mensajes(n, deposito)?;
            raiz = n.raiz.clone();
            let aparato = aparato_libre(&n.modelo, deposito);
            let t = anotar_mensaje(n, &mut raiz, deposito, "create", Valor::cadena(nombre))?;
            let s = segmento_delgado(cuantas, deposito, t, None, aparato);
            logicos(grupo(&mut raiz, &g)?)?.poner_seccion(nombre, nuevo_logico(true, vec![s])?);
            n.confirmar(raiz)?;
            return aplicar_mensajes(n, deposito);
        }
    }
    let lvs = logicos(grupo(&mut raiz, &g)?)?;
    for (k, s) in nuevos {
        lvs.poner_seccion(&k, s);
    }
    // Lo que el volumen nuevo dice tener se escribe antes de que exista.
    n.con_arbol(&raiz, |n| {
        match tipo {
            Tipo::Espejo { copias } | Tipo::EspejoSinDiario { copias } => {
                let total = cuantas * ext;
                for i in 0..*copias {
                    ceros(n, &format!("{}_mimage_{}", nombre, i), 0, total)?;
                }
                if matches!(tipo, Tipo::Espejo { .. }) {
                    let regiones = total.div_ceil(n.modelo.extension_sectores.min(4096) * 512);
                    let bits = vec![0xFFu8; (regiones.div_ceil(32) * 4) as usize];
                    let d = format!("{}_mlog", nombre);
                    ceros(n, &d, 0, ext)?;
                    n.escribir_bits(&d, regiones, &bits)?;
                }
            }
            Tipo::Deposito { bytes_bloque } => {
                let datos = n.bytes_de(&format!("{}_tdata", nombre)) / bytes_bloque;
                let mut t = TramoLv { n, lv: format!("{}_tmeta", nombre) };
                Deposito::preparar(&mut t, bytes_bloque / 512, datos)?;
            }
            // Como `lvcreate`: sin firmas viejas al principio.
            _ => ceros(n, nombre, 0, 4096)?,
        }
        n.vaciar_fisicos()
    })?;
    n.confirmar(raiz)
}

fn borrar_en(n: &mut Nucleo, nombre: &str) -> R<()> {
    let l = existente(n, nombre)?;
    cerrado(n, &l)?;
    let g = n.nombre.clone();
    let mut fuera: Vec<String> = vec![nombre.to_string()];
    let mut ids = vec![l.id.clone()];
    if let Some((foto, _, _, _)) = n.modelo.instantanea_de_almacen(nombre) {
        fuera.push(foto.to_string());
    } else {
        let fotos = n.modelo.instantaneas_de(nombre);
        if !fotos.is_empty() {
            let v: Vec<&str> = fotos.iter().map(|f| f.0.as_str()).collect();
            return Err(ErrorVolumenes::EnUso(format!("{} es origen de las instantáneas {}", nombre, v.join(", "))));
        }
    }
    let clase = l.segmentos.first().map(|s| s.clase.clone());
    if let Some(Clase::Deposito { .. }) = clase {
        let v: Vec<String> = delgados_de(&n.modelo, nombre).into_iter().map(|d| d.0).collect();
        if !v.is_empty() {
            return Err(ErrorVolumenes::EnUso(format!("el depósito {} tiene los volúmenes {}", nombre, v.join(", "))));
        }
    }
    for i in internos(&n.modelo, nombre) {
        fuera.push(i.to_string());
        ids.extend(n.modelo.logico(i).map(|l| l.id.clone()));
    }
    if let Some(Clase::Delgado { deposito, aparato, .. }) = clase {
        aplicar_mensajes(n, &deposito)?;
        let mut raiz = n.raiz.clone();
        anotar_mensaje(n, &mut raiz, &deposito, "delete", Valor::Numero(aparato as i64))?;
        let lvs = logicos(grupo(&mut raiz, &g)?)?;
        lvs.quitar(nombre);
        // Sus instantáneas delgadas siguen, ya sin origen.
        for (_, v) in &mut lvs.entradas {
            let Nodo::Seccion(v) = v else { continue };
            if let Some(s) = v.seccion_mut("segment1") {
                if s.cadena("origin") == Some(nombre) && s.cadena("type") == Some("thin") {
                    s.quitar("origin");
                }
            }
        }
        n.confirmar(raiz)?;
        return aplicar_mensajes(n, &deposito);
    }
    let mut raiz = n.raiz.clone();
    let lvs = logicos(grupo(&mut raiz, &g)?)?;
    for f in &fuera {
        lvs.quitar(f);
    }
    n.confirmar(raiz)?;
    for id in ids {
        n.olvidar(&id);
    }
    Ok(())
}

/// Cambia las referencias a `antes` dentro de un segmento (y sus mensajes).
fn renombrar_en(s: &mut Seccion, antes: &str, despues: &str) {
    for (clave, nodo) in &mut s.entradas {
        match nodo {
            Nodo::Valor(Valor::Cadena(t))
                if t == antes
                    && matches!(
                        clave.as_str(),
                        "origin" | "cow_store" | "merging_store" | "thin_pool" | "metadata" | "pool" | "mirror_log" | "create" | "create_snap"
                    ) =>
            {
                *t = despues.to_string();
            }
            Nodo::Valor(Valor::Lista(l)) if matches!(clave.as_str(), "stripes" | "mirrors") => {
                for v in l {
                    if matches!(v, Valor::Cadena(t) if t == antes) {
                        *v = Valor::cadena(despues);
                    }
                }
            }
            Nodo::Seccion(h) => renombrar_en(h, antes, despues),
            _ => {}
        }
    }
}

fn renombrar_en_n(n: &mut Nucleo, antes: &str, despues: &str) -> R<()> {
    existente(n, antes)?;
    libre(n, despues)?;
    let mut cambios = vec![(antes.to_string(), despues.to_string())];
    for i in internos(&n.modelo, antes) {
        cambios.push((i.to_string(), format!("{}{}", despues, &i[antes.len()..])));
    }
    let mut raiz = n.raiz.clone();
    let lvs = logicos(grupo(&mut raiz, &n.nombre)?)?;
    for (a, d) in &cambios {
        for (clave, nodo) in &mut lvs.entradas {
            if clave == a {
                clave.clone_from(d);
            }
            if let Nodo::Seccion(lv) = nodo {
                renombrar_en(lv, a, d);
            }
        }
    }
    n.confirmar(raiz)
}

/// Añade a los segmentos en franjas de `lv` hasta tener `total` extensiones.
fn extender(libres: &mut Libre, m: &Modelo, lv: &Logico, s: Vec<Seccion>, total: u64) -> R<Vec<Seccion>> {
    let hay = lv.extensiones();
    let mas = total - hay;
    let Some(Clase::Franjas { franja_sectores, areas }) = lv.segmentos.last().map(|s| &s.clase) else {
        return Err(ErrorVolumenes::NoSoportado(format!("{} no termina en un segmento que se pueda extender", lv.nombre)));
    };
    let mut s = s;
    if areas.len() > 1 {
        let columnas = libres.tomar_separados(areas.len(), mas.div_ceil(areas.len() as u64))?;
        s.extend(en_franjas(hay, *franja_sectores, columnas));
        return Ok(s);
    }
    let mut trozos = libres.tomar(mas)?;
    // Si sigue justo donde acababa, el último segmento crece.
    let (p, e) = &areas[0];
    let ultimo = lv.segmentos.last().map_or(0, |s| s.cuantas);
    if m.fisico(p).is_some() && trozos.first().is_some_and(|t| &t.0 == p && t.1 == e + ultimo) {
        let t = trozos.remove(0);
        if let Some(u) = s.last_mut() {
            u.poner_numero("extent_count", ultimo + t.2);
        }
    }
    let desde = s.last().map_or(0, |u| u.numero("start_extent").unwrap_or(0) + u.numero("extent_count").unwrap_or(0));
    s.extend(lineales(desde, &trozos));
    Ok(s)
}

fn redimensionar_en(n: &mut Nucleo, nombre: &str, bytes: u64) -> R<()> {
    let l = existente(n, nombre)?;
    let ext = n.modelo.extension_bytes();
    if bytes == 0 {
        return Err(argumento(String::from("un volumen de 0 bytes")));
    }
    let mut total = bytes.div_ceil(ext);
    let hay = l.extensiones();
    let g = n.nombre.clone();
    let foto = n.modelo.instantanea_de_almacen(nombre).map(|f| (f.2, f.3));
    if foto.is_none() && !n.modelo.instantaneas_de(nombre).is_empty() {
        return Err(ErrorVolumenes::EnUso(format!("{} tiene instantáneas; hay que quitarlas o unirlas antes", nombre)));
    }
    let clase = l.segmentos.first().map(|s| s.clase.clone());
    // El tamaño de una instantánea abierta es el del origen, no el del almacén.
    if foto.is_none() && !matches!(clase, Some(Clase::Deposito { .. })) {
        cerrado(n, &l)?;
    }
    if let Some(Clase::Franjas { areas, .. }) = l.segmentos.last().map(|s| &s.clase) {
        total = total.div_ceil(areas.len() as u64) * areas.len() as u64;
    }
    if total == hay {
        return Ok(());
    }
    n.sincronizar()?;
    let mut libres = Libre::de(n);
    let mut raiz = n.raiz.clone();
    match clase {
        Some(Clase::Franjas { .. }) => {
            if let Some((bloque, uniendo)) = foto {
                let id = n.cargar_excepciones(nombre, bloque)?;
                let usados = n.excepciones.get(&id).map_or(0, Excepciones::usados);
                if uniendo || total * ext / (bloque * 512) < usados {
                    return Err(ErrorVolumenes::EnUso(format!("el almacén de {} usa {} bloques o se está uniendo", nombre, usados)));
                }
            }
            let s = segmentos(logico(grupo(&mut raiz, &g)?, nombre)?);
            let s = if total < hay { recortar(s, total) } else { extender(&mut libres, &n.modelo, &l, s, total)? };
            poner_segmentos(logico(grupo(&mut raiz, &g)?, nombre)?, s);
            if total > hay && foto.is_none() {
                n.con_arbol(&raiz, |n| ceros(n, nombre, hay * ext, (hay * ext + 4096).min(total * ext)))?;
            }
            n.confirmar(raiz)?;
            if foto.is_some() {
                if let Some(e) = n.excepciones.get_mut(&l.id) {
                    e.cambiar_tamano(total * ext);
                }
            }
            Ok(())
        }
        Some(Clase::Espejo { patas, diario, region_sectores }) => {
            // Lo que un corte dejó distinto se iguala antes de darlo por limpio.
            n.preparar_espejo(nombre)?;
            n.sincronizar()?;
            let regiones = (total * ext).div_ceil(region_sectores * 512);
            if let Some(d) = &diario {
                if 1024 + regiones.div_ceil(32) * 4 > n.bytes_de(d) {
                    return Err(ErrorVolumenes::SinEspacio(format!("el diario de {} no alcanza para {} regiones", nombre, regiones)));
                }
            }
            // Cada copia sigue en físicos que no tienen otra.
            let mut suyos: Vec<BTreeSet<String>> = patas.iter().map(|(p, _)| fisicos_de(&n.modelo, p)).collect();
            for (i, (pata, _)) in patas.iter().enumerate() {
                let lp = n.modelo.logico(pata).ok_or_else(|| argumento(format!("falta la pata {}", pata)))?.clone();
                let s = segmentos(logico(grupo(&mut raiz, &g)?, pata)?);
                let s = if total < hay {
                    recortar(s, total)
                } else {
                    let ajenos: BTreeSet<&String> =
                        suyos.iter().enumerate().filter(|(j, _)| *j != i).flat_map(|(_, f)| f).collect();
                    let apartados: Vec<(String, Vec<(u64, u64)>)> =
                        ajenos.iter().filter_map(|p| libres.0.remove_entry(*p)).collect();
                    let s = extender(&mut libres, &n.modelo, &lp, s, total);
                    libres.0.extend(apartados);
                    let s = s?;
                    for seg in &s {
                        let nombres = seg.lista("stripes").into_iter().flatten().filter_map(|v| match v {
                            Valor::Cadena(t) => Some(t.clone()),
                            _ => None,
                        });
                        suyos[i].extend(nombres);
                    }
                    s
                };
                poner_segmentos(logico(grupo(&mut raiz, &g)?, pata)?, s);
            }
            let lv = logico(grupo(&mut raiz, &g)?, nombre)?;
            let mut s = segmentos(lv);
            if s.len() != 1 {
                return Err(ErrorVolumenes::NoSoportado(format!("{} es un espejo de varios segmentos", nombre)));
            }
            s[0].poner_numero("extent_count", total);
            poner_segmentos(lv, s);
            // Las patas ya están iguales (`sincronizar`); la parte nueva se
            // llena de ceros en todas.
            if total > hay {
                n.con_arbol(&raiz, |n| {
                    patas.iter().try_for_each(|(p, _)| ceros(n, p, hay * ext, total * ext))?;
                    n.vaciar_fisicos()
                })?;
            }
            if let Some(d) = &diario {
                let bits = vec![0xFFu8; (regiones.div_ceil(32) * 4) as usize];
                n.escribir_bits(d, regiones, &bits)?;
            }
            n.confirmar(raiz)?;
            n.olvidar(&l.id);
            Ok(())
        }
        Some(Clase::Delgado { deposito, aparato, .. }) => {
            let (id, meta, _, bloque) = n.deposito(&deposito)?;
            let lv = logico(grupo(&mut raiz, &g)?, nombre)?;
            let mut s = segmentos(lv);
            if let Some(s) = s.first_mut() {
                s.poner_numero("extent_count", total);
            }
            poner_segmentos(lv, s);
            n.confirmar(raiz)?;
            if total < hay {
                if let Some(d) = n.depositos.get_mut(&id) {
                    d.descartar(aparato, (total * ext).div_ceil(bloque))?;
                }
                n.confirmar_deposito(&id, &meta)?;
            }
            Ok(())
        }
        Some(Clase::Deposito { datos, .. }) => {
            if total < hay {
                return Err(ErrorVolumenes::NoSoportado(format!("el depósito {} no se puede achicar", nombre)));
            }
            let (id, meta, _, bloque) = n.deposito(nombre)?;
            let ld = n.modelo.logico(&datos).ok_or_else(|| argumento(format!("falta {}", datos)))?.clone();
            let s = segmentos(logico(grupo(&mut raiz, &g)?, &datos)?);
            let s = extender(&mut libres, &n.modelo, &ld, s, total)?;
            poner_segmentos(logico(grupo(&mut raiz, &g)?, &datos)?, s);
            let lv = logico(grupo(&mut raiz, &g)?, nombre)?;
            let mut s = segmentos(lv);
            if let Some(s) = s.first_mut() {
                s.poner_numero("extent_count", total);
            }
            poner_segmentos(lv, s);
            n.confirmar(raiz)?;
            if let Some(d) = n.depositos.get_mut(&id) {
                d.crecer(total * ext / bloque);
            }
            n.confirmar_deposito(&id, &meta)
        }
        _ => Err(ErrorVolumenes::NoSoportado(format!("{} es de un tipo que no cambia de tamaño", nombre))),
    }
}

fn instantanea_en(n: &mut Nucleo, origen: &str, nombre: &str, bytes: u64) -> R<()> {
    let o = existente(n, origen)?;
    libre(n, nombre)?;
    if let Some(motivo) = n.impedimento(origen, true) {
        return Err(ErrorVolumenes::NoSoportado(motivo));
    }
    if n.modelo.instantanea_de_almacen(origen).is_some() {
        return Err(ErrorVolumenes::NoSoportado(format!("{} ya es una instantánea; una de otra no existe en LVM2", origen)));
    }
    let g = n.nombre.clone();
    n.sincronizar()?;
    if let Some(Clase::Delgado { deposito, .. }) = o.segmentos.first().map(|s| s.clase.clone()) {
        aplicar_mensajes(n, &deposito)?;
        let mut raiz = n.raiz.clone();
        let aparato = aparato_libre(&n.modelo, &deposito);
        let t = anotar_mensaje(n, &mut raiz, &deposito, "create_snap", Valor::cadena(nombre))?;
        let s = segmento_delgado(o.extensiones(), &deposito, t, Some(origen), aparato);
        logicos(grupo(&mut raiz, &g)?)?.poner_seccion(nombre, nuevo_logico(true, vec![s])?);
        n.confirmar(raiz)?;
        return aplicar_mensajes(n, &deposito);
    }
    let ext = n.modelo.extension_bytes();
    if bytes == 0 {
        return Err(argumento(String::from("un almacén de 0 bytes")));
    }
    let trozos = Libre::de(n).tomar(bytes.div_ceil(ext))?;
    let foto = (0..)
        .map(|i| format!("snapshot{}", i))
        .find(|s| n.modelo.logico(s).is_none())
        .unwrap_or_default();
    let mut s = segmento(0, o.extensiones(), "snapshot");
    s.poner_numero("chunk_size", BLOQUE_INSTANTANEA);
    s.poner_cadena("origin", origen);
    s.poner_cadena("cow_store", nombre);
    let mut raiz = n.raiz.clone();
    let lvs = logicos(grupo(&mut raiz, &g)?)?;
    lvs.poner_seccion(nombre, nuevo_logico(true, lineales(0, &trozos))?);
    lvs.poner_seccion(&foto, nuevo_logico(true, vec![s])?);
    n.con_arbol(&raiz, |n| Excepciones::preparar(&mut TramoLv { n, lv: nombre.to_string() }, BLOQUE_INSTANTANEA * 512))?;
    n.confirmar(raiz)
}

/// Copia el almacén al origen, del final hacia atrás, y quita la instantánea.
/// Se puede cortar en cualquier punto y volver a empezar.
fn completar_union(n: &mut Nucleo, almacen: &str) -> R<()> {
    let (foto, origen, sectores, _) = n
        .modelo
        .instantanea_de_almacen(almacen)
        .map(|(f, o, b, u)| (f.to_string(), o.to_string(), b, u))
        .ok_or_else(|| ErrorVolumenes::NoExiste(format!("la instantánea {}", almacen)))?;
    let id = n.cargar_excepciones(almacen, sectores)?;
    let bloque = sectores * 512;
    let total = n.bytes_de(&origen);
    loop {
        let lote = n.excepciones.get(&id).map_or_else(Vec::new, |e| e.ultimos(64));
        if lote.is_empty() {
            break;
        }
        for (viejo, nuevo) in &lote {
            let mut v = vec![0u8; bloque.min(total - viejo * bloque) as usize];
            n.leer_lv(almacen, nuevo * bloque, &mut v)?;
            // Las otras instantáneas guardan lo que el origen va a perder.
            n.escribir_volumen(&origen, viejo * bloque, &v)?;
        }
        n.sincronizar()?;
        n.con_excepciones(&id, almacen, |e, t| e.quitar_ultimos(t, lote.len()))?;
    }
    let almacen_id = id;
    let mut raiz = n.raiz.clone();
    let lvs = logicos(grupo(&mut raiz, &n.nombre)?)?;
    lvs.quitar(&foto);
    lvs.quitar(almacen);
    n.confirmar(raiz)?;
    n.olvidar(&almacen_id);
    Ok(())
}

fn unir_en(n: &mut Nucleo, almacen: &str) -> R<()> {
    let l = existente(n, almacen)?;
    let (foto, origen, sectores, uniendo) = n
        .modelo
        .instantanea_de_almacen(almacen)
        .map(|(f, o, b, u)| (f.to_string(), o.to_string(), b, u))
        .ok_or_else(|| argumento(format!("{} no es una instantánea", almacen)))?;
    cerrado(n, &l)?;
    let o = existente(n, &origen)?;
    cerrado(n, &o)?;
    if let Some(motivo) = n.impedimento(&origen, true) {
        return Err(ErrorVolumenes::NoSoportado(motivo));
    }
    let id = n.cargar_excepciones(almacen, sectores)?;
    if !n.excepciones.get(&id).is_some_and(|e| e.valida) {
        return Err(ErrorVolumenes::Invalida(format!("{} se llenó y no se puede unir", almacen)));
    }
    if !uniendo {
        n.sincronizar()?;
        let mut raiz = n.raiz.clone();
        let s = logico(grupo(&mut raiz, &n.nombre)?, &foto)?
            .seccion_mut("segment1")
            .ok_or_else(|| argumento(format!("{} sin segmento", foto)))?;
        s.quitar("cow_store");
        s.poner_cadena("merging_store", almacen);
        n.confirmar(raiz)?;
    }
    completar_union(n, almacen)
}

/// Saca hasta `max` extensiones del físico `origen`.
fn mover_en(n: &mut Nucleo, origen: &str, max: u64) -> R<Progreso> {
    if n.solo_lectura {
        return Err(ErrorVolumenes::SoloLectura);
    }
    let f = n.modelo.fisico(origen).ok_or_else(|| ErrorVolumenes::NoExiste(format!("el físico {}", origen)))?;
    if !n.fisicos.contains_key(&f.id) {
        return Err(ErrorVolumenes::Falta(vec![f.id.clone()]));
    }
    if let Some(l) = n.modelo.logicos.iter().find(|l| l.bloqueado) {
        return Err(ErrorVolumenes::EnUso(format!("{} tiene un pvmove de LVM2 a medias", l.nombre)));
    }
    let ext = n.modelo.extension_bytes();
    let mut movidas = 0;
    while movidas < max {
        let Some(&(desde, _)) = n.modelo.ocupadas(origen).first() else { break };
        // Quién ocupa esa extensión: volumen, segmento y columna.
        let dueno = n.modelo.logicos.iter().find_map(|l| {
            l.segmentos.iter().enumerate().find_map(|(i, s)| match &s.clase {
                Clase::Franjas { areas, .. } => areas
                    .iter()
                    .position(|a| a.0 == origen && a.1 == desde)
                    .map(|c| (l.nombre.clone(), i, c, s.cuantas / areas.len() as u64, areas.clone())),
                _ => None,
            })
        });
        let Some((lv, i, columna, largo, areas)) = dueno else {
            return Err(ErrorVolumenes::Formato(format!("nadie es dueño de la extensión {} de {}", desde, origen)));
        };
        // Una pata o un diario de espejo no va donde está otra pata.
        let mut vedados: BTreeSet<String> = BTreeSet::new();
        vedados.insert(origen.to_string());
        let pariente = lv.split_once("_mimage_").map(|p| p.0).or_else(|| lv.strip_suffix("_mlog"));
        if let Some(base) = pariente {
            for i in internos(&n.modelo, base).filter(|i| i.contains("_mimage_") && *i != lv) {
                for s in n.modelo.logico(i).into_iter().flat_map(|l| &l.segmentos) {
                    if let Clase::Franjas { areas, .. } = &s.clase {
                        vedados.extend(areas.iter().map(|a| a.0.clone()));
                    }
                }
            }
        }
        // Las columnas de unas franjas tampoco se juntan.
        vedados.extend(areas.iter().map(|a| a.0.clone()));
        let mut libres = Libre::de(n);
        libres.0.retain(|p, _| !vedados.contains(p));
        let queda = largo.min(max - movidas).min(EXTENSIONES_POR_PASO);
        let Some(trozo) = libres.fisicos().first().and_then(|p| libres.tomar_de(p, queda).into_iter().next()) else {
            return Err(ErrorVolumenes::SinEspacio(format!("no hay a dónde mover las extensiones de {} de {}", lv, origen)));
        };
        let (destino_p, destino_e, k) = trozo;
        // Copiar primero; el volumen sigue apuntando al origen hasta confirmar.
        let (de, a) = match (n.modelo.fisico(origen), n.modelo.fisico(&destino_p)) {
            (Some(o), Some(d)) => (
                (o.id.clone(), o.inicio_sector * 512 + desde * ext),
                (d.id.clone(), d.inicio_sector * 512 + destino_e * ext),
            ),
            _ => return Err(argumento(String::from("físico desaparecido"))),
        };
        let mut v = vec![0u8; TROZO];
        let mut pos = 0;
        while pos < k * ext {
            let t = (k * ext - pos).min(TROZO as u64) as usize;
            let f = n.fisicos.get_mut(&de.0).ok_or_else(|| ErrorVolumenes::Falta(vec![de.0.clone()]))?;
            f.medio.leer(de.1 + pos, &mut v[..t])?;
            let f = n.fisicos.get_mut(&a.0).ok_or_else(|| ErrorVolumenes::Falta(vec![a.0.clone()]))?;
            f.medio.escribir(a.1 + pos, &v[..t])?;
            pos += t as u64;
        }
        n.vaciar_fisicos()?;
        let mut raiz = n.raiz.clone();
        let volumen = logico(grupo(&mut raiz, &n.nombre)?, &lv)?;
        let mut s = segmentos(volumen);
        let inicio = s[i].numero("start_extent").unwrap_or(0);
        let cuantas = s[i].numero("extent_count").unwrap_or(0);
        let columnas = areas.len() as u64;
        let mut primero = areas.clone();
        primero[columna] = (destino_p.clone(), destino_e);
        let poner = |seg: &mut Seccion, inicio: u64, cuantas: u64, areas: &[(String, u64)]| {
            seg.poner_numero("start_extent", inicio);
            seg.poner_numero("extent_count", cuantas);
            seg.poner_lista("stripes", lista_areas(areas));
        };
        if k < largo {
            let resto: Vec<(String, u64)> = areas.iter().map(|(p, e)| (p.clone(), e + k)).collect();
            let mut segundo = s[i].clone();
            poner(&mut segundo, inicio + k * columnas, cuantas - k * columnas, &resto);
            poner(&mut s[i], inicio, k * columnas, &primero);
            s.insert(i + 1, segundo);
        } else {
            poner(&mut s[i], inicio, cuantas, &primero);
        }
        poner_segmentos(volumen, s);
        n.confirmar(raiz)?;
        movidas += k;
    }
    let restantes: u64 = n.modelo.ocupadas(origen).iter().map(|r| r.1).sum();
    let hecho = n.mudanzas.remove(origen).unwrap_or(0) + movidas;
    if restantes != 0 {
        n.mudanzas.insert(origen.to_string(), hecho);
    }
    Ok(Progreso { hecho, total: hecho + restantes, terminado: restantes == 0 })
}

fn texto_fisico(id: &str, bytes: u64, extension: u64) -> Seccion {
    let mut s = Seccion::nueva();
    s.poner_cadena("id", id);
    s.poner_cadena("device", "nuvarok");
    s.poner("status", Nodo::Valor(Valor::lista_cadenas(&["ALLOCATABLE"])));
    s.poner_lista("flags", Vec::new());
    s.poner_numero("dev_size", bytes / 512);
    s.poner_numero("pe_start", INICIO_DATOS / 512);
    s.poner_numero("pe_count", (bytes - INICIO_DATOS) / extension);
    s
}

impl<'a> GrupoDe<'a> {
    /// Hace un grupo nuevo. Cada aparato queda como volumen físico; uno que ya
    /// esté en un grupo se rechaza.
    pub fn crear(nombre: &str, fisicos: Vec<Box<dyn AparatoBloques + 'a>>, opciones: &Opciones) -> R<GrupoDe<'a>> {
        nombre_valido(nombre)?;
        let ext = opciones.extension;
        if !ext.is_power_of_two() || !(128 << 10..=16 << 30).contains(&ext) {
            return Err(argumento(format!("extensión de {} bytes: potencia de dos desde 128 KiB", ext)));
        }
        if fisicos.is_empty() {
            return Err(argumento(String::from("un grupo sin físicos")));
        }
        let mut pvs = Seccion::nueva();
        let mut presentes = BTreeMap::new();
        for (i, ap) in fisicos.into_iter().enumerate() {
            let (id, f) = Nucleo::preparar_fisico(ap, azar()?, ext)?;
            pvs.poner_seccion(&format!("pv{}", i), texto_fisico(&id, f.cabecera.bytes, ext));
            presentes.insert(id, f);
        }
        let mut g = Seccion::nueva();
        g.poner_cadena("id", &uuid_texto(&azar()?));
        g.poner_numero("seqno", 0);
        g.poner_cadena("format", "lvm2");
        g.poner("status", Nodo::Valor(Valor::lista_cadenas(&["RESIZEABLE", "READ", "WRITE"])));
        g.poner_lista("flags", Vec::new());
        g.poner_numero("extent_size", ext / 512);
        g.poner_numero("max_lv", 0);
        g.poner_numero("max_pv", 0);
        g.poner_numero("metadata_copies", 0);
        g.poner_seccion("physical_volumes", pvs);
        g.poner_seccion("logical_volumes", Seccion::nueva());
        let modelo = Modelo::de(&g)?;
        let mut raiz = Seccion::nueva();
        raiz.poner_seccion(nombre, g);
        raiz.poner_cadena("contents", "Text Format Volume Group");
        raiz.poner_numero("version", 1);
        raiz.poner_cadena("description", "");
        raiz.poner_cadena("creation_host", "nuvarok");
        raiz.poner_numero("creation_time", ahora());
        let mut n = Nucleo::nuevo(nombre.to_string(), raiz.clone(), presentes, modelo, false);
        n.confirmar(raiz)?;
        Ok(GrupoDe::de(n))
    }

    /// Lo que un corte dejó a medias: mensajes de reserva y uniones.
    pub(crate) fn terminar_pendientes(&self) -> R<()> {
        let mut n = self.nucleo.borrow_mut();
        let depositos: Vec<String> = n
            .modelo
            .logicos
            .iter()
            .filter(|l| matches!(l.segmentos.first().map(|s| &s.clase), Some(Clase::Deposito { .. })))
            .map(|l| l.nombre.clone())
            .collect();
        for d in depositos {
            // Un depósito sin sus físicos queda pendiente.
            if let Some(Clase::Deposito { metadatos, .. }) = n.modelo.logico(&d).and_then(|l| l.segmentos.first()).map(|s| s.clase.clone()) {
                if n.impedimento(&metadatos, false).is_none() {
                    aplicar_mensajes(&mut n, &d)?;
                }
            }
        }
        let uniones: Vec<(String, String)> = n
            .modelo
            .logicos
            .iter()
            .filter_map(|l| match l.segmentos.first().map(|s| &s.clase) {
                Some(Clase::Instantanea { origen, excepciones, uniendo: true, .. }) => Some((origen.clone(), excepciones.clone())),
                _ => None,
            })
            .collect();
        for (origen, almacen) in uniones {
            if n.impedimento(&origen, true).is_none() {
                completar_union(&mut n, &almacen)?;
            }
        }
        Ok(())
    }

    pub fn crear_volumen(&self, nombre: &str, bytes: u64, tipo: Tipo) -> R<()> {
        crear_en(&mut self.nucleo.borrow_mut(), nombre, bytes, &tipo)
    }

    pub fn borrar_volumen(&self, nombre: &str) -> R<()> {
        borrar_en(&mut self.nucleo.borrow_mut(), nombre)
    }

    pub fn renombrar(&self, antes: &str, despues: &str) -> R<()> {
        renombrar_en_n(&mut self.nucleo.borrow_mut(), antes, despues)
    }

    /// Crece o achica. En una instantánea cambia su almacén; en un depósito,
    /// sus datos (solo crece). Achicar pierde lo que queda fuera.
    pub fn redimensionar(&self, nombre: &str, bytes: u64) -> R<()> {
        redimensionar_en(&mut self.nucleo.borrow_mut(), nombre, bytes)
    }

    /// Instantánea de `origen`: clásica con un almacén de `bytes`, o delgada
    /// (sin tamaño propio) si el origen es delgado.
    pub fn instantanea(&self, origen: &str, nombre: &str, bytes: u64) -> R<()> {
        instantanea_en(&mut self.nucleo.borrow_mut(), origen, nombre, bytes)
    }

    /// Devuelve el origen al estado de la instantánea, que desaparece.
    pub fn unir_instantanea(&self, nombre: &str) -> R<()> {
        unir_en(&mut self.nucleo.borrow_mut(), nombre)
    }

    /// Agrega un aparato como físico y devuelve su nombre en el grupo.
    pub fn agregar_fisico(&self, aparato: Box<dyn AparatoBloques + 'a>) -> R<String> {
        let mut n = self.nucleo.borrow_mut();
        if n.solo_lectura {
            return Err(ErrorVolumenes::SoloLectura);
        }
        let ext = n.modelo.extension_bytes();
        let (id, f) = Nucleo::preparar_fisico(aparato, azar()?, ext)?;
        let nombre = (0..).map(|i| format!("pv{}", i)).find(|p| n.modelo.fisico(p).is_none()).unwrap_or_default();
        let mut raiz = n.raiz.clone();
        grupo(&mut raiz, &n.nombre)?
            .seccion_mut("physical_volumes")
            .ok_or_else(|| argumento(String::from("sin physical_volumes")))?
            .poner_seccion(&nombre, texto_fisico(&id, f.cabecera.bytes, ext));
        n.fisicos.insert(id.clone(), f);
        if let Err(e) = n.confirmar(raiz) {
            if n.modelo.fisico(&nombre).is_none() {
                n.fisicos.remove(&id);
            }
            return Err(e);
        }
        n.tamano_bloque = n.fisicos.values().map(|f| f.medio.ap.tamano_bloque()).max().unwrap_or(512);
        Ok(nombre)
    }

    /// Quita un físico vacío (presente o perdido).
    pub fn quitar_fisico(&self, nombre: &str) -> R<()> {
        let mut n = self.nucleo.borrow_mut();
        if n.solo_lectura {
            return Err(ErrorVolumenes::SoloLectura);
        }
        let p = n.modelo.fisico(nombre).ok_or_else(|| ErrorVolumenes::NoExiste(format!("el físico {}", nombre)))?;
        let id = p.id.clone();
        if !n.modelo.ocupadas(nombre).is_empty() {
            return Err(ErrorVolumenes::EnUso(format!("{} tiene extensiones ocupadas; hay que moverlas antes", nombre)));
        }
        if n.modelo.fisicos.len() < 2 {
            return Err(ErrorVolumenes::EnUso(format!("{} es el único físico del grupo", nombre)));
        }
        let mut raiz = n.raiz.clone();
        grupo(&mut raiz, &n.nombre)?
            .seccion_mut("physical_volumes")
            .ok_or_else(|| argumento(String::from("sin physical_volumes")))?
            .quitar(nombre);
        let sacado = n.fisicos.remove(&id);
        if let Err(e) = n.confirmar(raiz) {
            if n.modelo.fisico(nombre).is_some() {
                if let Some(f) = sacado {
                    n.fisicos.insert(id, f);
                }
            }
            return Err(e);
        }
        // Queda como un físico sin grupo.
        if let Some(mut f) = sacado {
            for a in &mut f.areas {
                a.confirmar(&mut f.medio, None)?;
            }
            f.medio.vaciar()?;
        }
        Ok(())
    }

    /// Un paso para vaciar el físico `origen` hacia donde haya sitio: mueve
    /// hasta `max` extensiones. Se repite hasta que diga `terminado`; cortado
    /// en cualquier punto, el grupo sigue válido.
    pub fn mover_extensiones(&self, origen: &str, max: u64) -> R<Progreso> {
        mover_en(&mut self.nucleo.borrow_mut(), origen, max)
    }
}
