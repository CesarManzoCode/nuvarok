//! La raíz de `/proc` y lo de cada proceso e hilo.
//!
//! Los nodos guardan números, no referencias: lo que ya terminó da `ESRCH`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::fmt::Write;
use core::sync::atomic::Ordering::Relaxed;

use biblioteca as nv;
use comun::archivos::TipoNodo;

use super::maquina::{self, TIC};
use super::motor::{Arbol, Carpeta, NodoV, cap, duenos, magia};
use super::{APARATOS, asound, sysctl, uno, vivos};
use crate::archivo::{Abierto, Archivo, CambioEstado, Estado, Nodo, modo, o};
use crate::archivos::rutas::{self, Lugar, Opciones};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria::EspacioLinux;
use crate::proceso::{Proceso, Situacion, TABLA};
use crate::procesos::entrar;
use crate::procesos::espacios::{self, Mapa};
use crate::procesos::uno::UNO;
use crate::sistema::{Limites, limite};
use crate::terminal::Terminal;
use crate::terminal::linea::ArchivoTerminal;
use crate::usuario::{Destino, Origen};

/// Un proceso o uno de sus hilos.
#[derive(Clone, Copy)]
struct Quien {
    pid: i32,
    tid: i32,
    /// `task/<tid>`: cuenta solo lo del hilo.
    de_hilo: bool,
    /// El espacio de procesos del `/proc` donde se mira (0 = la distribución).
    vista: u64,
}

/// El número `global` en el espacio de procesos `vista`; 0 si ahí no se ve.
fn visto_en(vista: u64, global: i32) -> i32 {
    if vista == 0 { global } else { espacios::de_procesos(vista).map_or(0, |e| e.visto(global)) }
}

impl Quien {
    fn visto(self, global: i32) -> i32 {
        visto_en(self.vista, global)
    }

    fn proceso(self) -> Res<Arc<Proceso>> {
        TABLA.proceso(self.pid).ok_or(Errno::ESRCH)
    }

    fn en(self, p: &Proceso) -> Option<Arc<Hilo>> {
        if self.de_hilo { TABLA.hilo(self.tid).filter(|h| h.proceso.pid == p.pid) } else { p.hilo_principal() }
    }

    fn hilo(self) -> Res<Arc<Hilo>> {
        let p = self.proceso()?;
        self.en(&p).ok_or(Errno::ESRCH)
    }

    fn memoria(self) -> Res<Arc<EspacioLinux>> {
        Ok(self.hilo()?.memoria())
    }
}

/// Un texto del proceso, que se arma al leerlo.
fn texto(q: Quien, permisos: u32, f: fn(Quien, &Arc<Proceso>) -> Res<String>) -> NodoV {
    NodoV::texto(permisos, move |_| f(q, &q.proceso()?).map(String::into_bytes))
}

/// Como `texto`, con lo que depende de quién lee.
fn texto_para(q: Quien, permisos: u32, f: fn(Quien, &Arc<Proceso>, &Hilo) -> Res<String>) -> NodoV {
    NodoV::texto(permisos, move |h| f(q, &q.proceso()?, h).map(String::into_bytes))
}

/// Como `texto`, solo para quien podría depurar al proceso.
fn secreto(q: Quien, f: fn(Quien, &Arc<Proceso>) -> Res<String>) -> NodoV {
    texto(q, 0o400, f).privado(q.pid)
}

fn bytes(q: Quien, permisos: u32, f: fn(&Arc<Proceso>) -> Vec<u8>) -> NodoV {
    NodoV::texto(permisos, move |_| Ok(f(&q.proceso()?)))
}

// --- Cuentas -----------------------------------------------------------------

/// Lo que el núcleo cuenta de uno o varios hilos, en nanosegundos.
#[derive(Default, Clone, Copy)]
struct Cuentas {
    usuario: u64,
    sistema: u64,
    cambios: u64,
    cpu: u32,
    corriendo: bool,
}

fn cuentas_hilo(h: &Hilo) -> Cuentas {
    let info = h.nucleo.tomar().as_ref().and_then(|n| nv::llamada::hilo_info(n.en_bruto()).ok());
    info.map_or_else(Cuentas::default, |i| Cuentas {
        // El programa corre como huésped; lo demás es atenderlo.
        usuario: i.tiempo_huesped_ns,
        sistema: i.tiempo_usuario_ns.saturating_add(i.tiempo_nucleo_ns),
        cambios: i.cambios_contexto,
        cpu: i.cpu,
        corriendo: i.estado == nv::interfaz::estado_hilo::CORRIENDO || i.estado == nv::interfaz::estado_hilo::LISTO,
    })
}

fn cuentas(q: Quien, p: &Proceso) -> Cuentas {
    if q.de_hilo {
        return q.en(p).map_or_else(Cuentas::default, |h| cuentas_hilo(&h));
    }
    let principal = p.hilo_principal().map(|h| cuentas_hilo(&h)).unwrap_or_default();
    let idos = *p.tiempos_idos.tomar();
    let mut total = Cuentas { usuario: idos.usuario, sistema: idos.sistema, ..principal };
    for h in p.hilos() {
        let c = cuentas_hilo(&h);
        total.usuario = total.usuario.saturating_add(c.usuario);
        total.sistema = total.sistema.saturating_add(c.sistema);
        total.cambios = total.cambios.saturating_add(c.cambios);
    }
    total
}

/// Bytes mapeados, residentes, de datos y de código.
fn memoria_de(q: Quien, p: &Proceso) -> [u64; 4] {
    if p.es_zombi() {
        return [0; 4];
    }
    q.en(p).map_or([0; 4], |h| h.memoria().cuentas())
}

fn letra_estado(q: Quien, p: &Proceso) -> (char, &'static str) {
    let situacion = *p.situacion.tomar();
    match situacion {
        Situacion::Zombi(_) => ('Z', "zombie"),
        Situacion::Parado(_) => {
            let depurado = q.en(p).is_some_and(|h| h.depuracion.tomar().trazador.is_some());
            if depurado { ('t', "tracing stop") } else { ('T', "stopped") }
        }
        Situacion::Vivo => match q.en(p) {
            Some(h) if cuentas_hilo(&h).corriendo => ('R', "running"),
            Some(_) => ('S', "sleeping"),
            None => ('Z', "zombie"),
        },
    }
}

fn nombre_de(q: Quien, p: &Proceso) -> String {
    match q.en(p) {
        Some(h) => h.nombre.tomar().clone(),
        None => {
            let ruta = p.ejecutable.tomar().clone();
            let base = ruta.rsplit('/').next().unwrap_or("");
            base.chars().scan(0, |n, c| {
                *n += c.len_utf8();
                (*n <= 15).then_some(c)
            })
            .collect()
        }
    }
}

/// Señales pendientes del hilo, del proceso, tapadas, ignoradas y atrapadas.
fn senales(q: Quien, p: &Proceso) -> [u64; 5] {
    let (propias, tapadas) = q.en(p).map_or((0, 0), |h| {
        let s = h.senales.tomar();
        (s.pendientes.conjunto().0, s.mascara.0)
    });
    let comunes = p.pendientes.tomar().conjunto().0;
    let acciones = p.acciones.tomar().clone();
    let acciones = acciones.tomar();
    let (mut ignoradas, mut atrapadas) = (0u64, 0u64);
    for (n, a) in acciones.0.iter().enumerate().skip(1) {
        match a.manejador {
            0 => {}
            1 => ignoradas |= 1 << (n - 1),
            _ => atrapadas |= 1 << (n - 1),
        }
    }
    [propias, comunes, tapadas, ignoradas, atrapadas]
}

/// Terminal de control como la escriben `stat` y el grupo que la tiene.
fn terminal_de(p: &Proceso) -> (u64, i32) {
    let terminal = p.terminal.tomar().clone();
    terminal.map_or((0, -1), |t| {
        let (mayor, menor) = t.numero();
        let numero = (menor & 0xff) | mayor << 8 | (menor & !0xff) << 12;
        (u64::from(numero), t.grupo_frente())
    })
}

// --- Textos de cada proceso --------------------------------------------------

fn stat(q: Quien, p: &Arc<Proceso>, lector: &Hilo) -> Res<String> {
    let c = cuentas(q, p);
    let hijos = *p.tiempos_hijos.tomar();
    let [mapeado, residente, ..] = memoria_de(q, p);
    let fallos = q.en(p).and_then(|h| h.memoria().proceso.info_proceso().ok()).map_or(0, |i| i.fallos_pagina);
    let nice = q.en(p).map_or(0, |h| h.nice.load(Relaxed));
    let [propias, _, tapadas, ignoradas, atrapadas] = senales(q, p);
    let (tty, frente) = terminal_de(p);
    let frente = if frente > 0 { q.visto(frente) } else { frente };
    let corrido = espacios::desfase(lector, true);
    let salida = match *p.situacion.tomar() {
        Situacion::Zombi(e) => e,
        _ => 0,
    };
    let limite_residente = p.limites.tomar().0[limite::RESIDENTE].0;
    Ok(format!(
        "{} ({}) {} {} {} {} {tty} {frente} 4194304 {fallos} 0 0 0 {} {} {} {} {} {nice} {} 0 {} {mapeado} {} {limite_residente} \
         0 0 0 0 0 {propias} {tapadas} {ignoradas} {atrapadas} 0 0 0 {} {} 0 0 0 0 0 0 0 0 0 0 0 {salida}\n",
        q.visto(if q.de_hilo { q.tid } else { q.pid }),
        nombre_de(q, p),
        letra_estado(q, p).0,
        q.visto(p.padre.load(Relaxed)),
        q.visto(p.grupo.load(Relaxed)),
        q.visto(p.sesion.load(Relaxed)),
        c.usuario / TIC,
        c.sistema / TIC,
        hijos.usuario / TIC,
        hijos.sistema / TIC,
        20 + nice,
        p.hilos.tomar().len().max(1),
        p.inicio.como_ns().saturating_add(corrido).max(0) as u64 / TIC,
        residente / 4096,
        p.senal_salida.load(Relaxed),
        c.cpu,
    ))
}

fn statm(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let [mapeado, residente, datos, codigo] = memoria_de(q, p).map(|b| b / 4096);
    Ok(format!("{mapeado} {residente} 0 {codigo} 0 {datos} 0\n"))
}

fn status(q: Quien, p: &Arc<Proceso>, lector: &Hilo) -> Res<String> {
    let h = q.en(p);
    let (letra, estado) = letra_estado(q, p);
    let c = h.as_ref().map(|h| h.credenciales());
    let (uid, gid) = duenos(p);
    let ids = |v: Option<[u32; 4]>, o: u32| v.unwrap_or([o; 4]);
    let u = ids(c.as_ref().map(|c| [c.uid, c.euid, c.suid, c.fsuid]), uid);
    let g = ids(c.as_ref().map(|c| [c.gid, c.egid, c.sgid, c.fsgid]), gid);
    let (u, g) = (u.map(|n| espacios::uid_visto(lector, n)), g.map(|n| espacios::gid_visto(lector, n)));
    let mascara = h.as_ref().map_or(0, |h| h.rutas().mascara.load(Relaxed));
    let tid = if q.de_hilo { q.tid } else { q.pid };
    let trazador = h.as_ref().and_then(|h| h.depuracion.tomar().trazador).map_or(0, |t| q.visto(t));
    let descriptores = h.as_ref().map_or(0, |h| h.descriptores().todos().last().map_or(0, |d| d.0 + 1));
    let mut s = String::new();
    let _ = write!(
        s,
        "Name:\t{}\nUmask:\t{mascara:04o}\nState:\t{letra} ({estado})\nTgid:\t{}\nNgid:\t0\nPid:\t{}\nPPid:\t{}\n\
         TracerPid:\t{trazador}\nUid:\t{}\t{}\t{}\t{}\nGid:\t{}\t{}\t{}\t{}\nFDSize:\t{}\nGroups:\t",
        nombre_de(q, p),
        q.visto(q.pid),
        q.visto(tid),
        q.visto(p.padre.load(Relaxed)),
        u[0], u[1], u[2], u[3],
        g[0], g[1], g[2], g[3],
        (descriptores.max(1) as u32).next_multiple_of(64),
    );
    for grupo in c.iter().flat_map(|c| c.grupos.iter()) {
        let _ = write!(s, "{} ", espacios::gid_visto(lector, *grupo));
    }
    let vista = espacios::de_procesos(q.vista);
    let numeros = |n: i32| espacios::numeros(p, n, vista.as_deref());
    let _ = write!(
        s,
        "\nNStgid:\t{}\nNSpid:\t{}\nNSpgid:\t{}\nNSsid:\t{}\n",
        numeros(q.pid),
        numeros(tid),
        numeros(p.grupo.load(Relaxed)),
        numeros(p.sesion.load(Relaxed)),
    );
    if !p.es_zombi() {
        let [mapeado, residente, datos, codigo] = memoria_de(q, p).map(|b| b / 1024);
        let pila = p.limites.tomar().0[limite::PILA].0.min(mapeado.saturating_mul(1024)).min(8 << 20) / 1024;
        for (nombre, kb) in [
            ("VmPeak", mapeado),
            ("VmSize", mapeado),
            ("VmLck", 0),
            ("VmPin", 0),
            ("VmHWM", residente),
            ("VmRSS", residente),
            ("RssAnon", residente.min(datos)),
            ("RssFile", residente.saturating_sub(datos)),
            ("RssShmem", 0),
            ("VmData", datos),
            ("VmStk", pila),
            ("VmExe", codigo),
            ("VmLib", 0),
            ("VmPTE", mapeado / 512),
            ("VmSwap", 0),
        ] {
            let _ = writeln!(s, "{nombre}:\t{kb:>8} kB");
        }
    }
    let [propias, comunes, tapadas, ignoradas, atrapadas] = senales(q, p);
    let pendientes = propias.count_ones() + comunes.count_ones();
    let maximo = p.limites.tomar().0[limite::SENALES].0;
    let _ = write!(
        s,
        "Threads:\t{}\nSigQ:\t{pendientes}/{maximo}\nSigPnd:\t{propias:016x}\nShdPnd:\t{comunes:016x}\n\
         SigBlk:\t{tapadas:016x}\nSigIgn:\t{ignoradas:016x}\nSigCgt:\t{atrapadas:016x}\n",
        p.hilos.tomar().len().max(1),
    );
    let [permitidas, efectivas, heredables, tope, ambiente] = c.as_ref().map_or([0; 5], |c| c.capacidades);
    let cpus: Vec<usize> = (0..maquina::cpus()).collect();
    let cambios = cuentas(q, p).cambios;
    let _ = write!(
        s,
        "CapInh:\t{heredables:016x}\nCapPrm:\t{permitidas:016x}\nCapEff:\t{efectivas:016x}\nCapBnd:\t{tope:016x}\n\
         CapAmb:\t{ambiente:016x}\nNoNewPrivs:\t{}\nCpus_allowed:\t{}\nCpus_allowed_list:\t{}\nMems_allowed:\t1\n\
         Mems_allowed_list:\t0\nvoluntary_ctxt_switches:\t{cambios}\nnonvoluntary_ctxt_switches:\t0\n",
        u8::from(p.no_privilegios_nuevos.load(Relaxed)),
        super::sys::mascara(&cpus, cpus.len()),
        super::sys::lista(&cpus),
    );
    Ok(s)
}

fn comm(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    Ok(format!("{}\n", nombre_de(q, p)))
}

fn limits(_q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let limites = *p.limites.tomar();
    Ok(texto_limites(&limites))
}

pub(super) fn texto_limites(limites: &Limites) -> String {
    const NOMBRES: [(&str, &str); limite::CUANTOS] = [
        ("Max cpu time", "seconds"),
        ("Max file size", "bytes"),
        ("Max data size", "bytes"),
        ("Max stack size", "bytes"),
        ("Max core file size", "bytes"),
        ("Max resident set", "bytes"),
        ("Max processes", "processes"),
        ("Max open files", "files"),
        ("Max locked memory", "bytes"),
        ("Max address space", "bytes"),
        ("Max file locks", "locks"),
        ("Max pending signals", "signals"),
        ("Max msgqueue size", "bytes"),
        ("Max nice priority", ""),
        ("Max realtime priority", ""),
        ("Max realtime timeout", "us"),
    ];
    let numero = |v: u64| if v == limite::INFINITO { String::from("unlimited") } else { format!("{v}") };
    let mut s = String::new();
    let _ = writeln!(s, "{:<26}{:<21}{:<21}{:<10}", "Limit", "Soft Limit", "Hard Limit", "Units");
    for ((nombre, unidad), (blando, duro)) in NOMBRES.iter().zip(limites.0) {
        let _ = writeln!(s, "{nombre:<26}{:<21}{:<21}{unidad:<10}", numero(blando), numero(duro));
    }
    s
}

fn maps(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    Ok(if p.es_zombi() { String::new() } else { q.memoria()?.mapas(false) })
}

fn smaps(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    Ok(if p.es_zombi() { String::new() } else { q.memoria()?.mapas(true) })
}

/// Las cifras de `smaps` sumadas.
fn smaps_rollup(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let mut sumas: Vec<(String, u64)> = Vec::new();
    for renglon in smaps(q, p)?.lines() {
        let Some(valor) = renglon.strip_suffix(" kB") else {
            continue;
        };
        let Some((nombre, valor)) = valor.split_once(':') else {
            continue;
        };
        // El tamaño de página de cada zona no se suma.
        let Ok(valor) = valor.trim().parse::<u64>() else {
            continue;
        };
        if matches!(nombre, "Size" | "KernelPageSize" | "MMUPageSize") {
            continue;
        }
        match sumas.iter_mut().find(|s| s.0 == nombre) {
            Some(s) => s.1 = s.1.saturating_add(valor),
            None => sumas.push((String::from(nombre), valor)),
        }
    }
    let mut s = String::from("00000000-7ffffffff000 ---p 00000000 00:00 0                          [rollup]\n");
    for (nombre, valor) in sumas {
        let _ = writeln!(s, "{:<16}{valor:>8} kB", format!("{nombre}:"));
    }
    Ok(s)
}

/// Los montajes de su espacio, y con otra raíz solo los de debajo.
fn mounts(q: Quien, _p: &Arc<Proceso>) -> Res<String> {
    let r = q.hilo()?.rutas();
    Ok(String::from_utf8_lossy(&r.montajes.texto_mounts(Some(&r.raiz()))).into_owned())
}

fn mountinfo(q: Quien, _p: &Arc<Proceso>) -> Res<String> {
    let r = q.hilo()?.rutas();
    Ok(String::from_utf8_lossy(&r.montajes.texto_mountinfo(&r.raiz())).into_owned())
}

/// Puntos de `oom`: la parte de la memoria que ocupa, en milésimas, y el ajuste.
fn oom_score(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let total = maquina::o_cero("memoria/total").max(1);
    let parte = memoria_de(q, p)[1].saturating_mul(1000) / total;
    let ajuste = i64::from(p.ajuste_oom.load(Relaxed));
    let puntos = if ajuste == -1000 { 0 } else { (parte as i64 + ajuste).clamp(0, 2000) };
    Ok(format!("{puntos}\n"))
}

fn io(_q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let e = &p.es;
    let (leidos, escritos) = (e.leidos.load(Relaxed), e.escritos.load(Relaxed));
    Ok(format!(
        "rchar: {leidos}\nwchar: {escritos}\nsyscr: {}\nsyscw: {}\nread_bytes: 0\nwrite_bytes: 0\ncancelled_write_bytes: 0\n",
        e.lecturas.load(Relaxed),
        e.escrituras.load(Relaxed),
    ))
}

fn loginuid(_q: Quien, p: &Arc<Proceso>) -> Res<String> {
    Ok(format!("{}", p.uid_inicio.load(Relaxed)))
}

fn sessionid(_q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let inicio = p.uid_inicio.load(Relaxed);
    let sesion = if inicio == u32::MAX { u32::MAX } else { p.sesion.load(Relaxed) as u32 };
    Ok(format!("{sesion}"))
}

fn personality(_q: Quien, p: &Arc<Proceso>) -> Res<String> {
    Ok(format!("{:08x}\n", p.personalidad.load(Relaxed)))
}

/// Un número escrito por un programa.
fn numero<T: core::str::FromStr>(datos: &[u8]) -> Res<T> {
    core::str::from_utf8(datos).ok().and_then(|s| s.trim().parse().ok()).ok_or(Errno::EINVAL)
}

fn comm_escribible(q: Quien) -> NodoV {
    NodoV::escribible(
        0o644,
        move |_| comm(q, &q.proceso()?).map(String::into_bytes),
        move |h, datos| {
            // Solo el propio proceso renombra a sus hilos.
            if h.proceso.pid != q.pid {
                return Err(Errno::EINVAL);
            }
            let texto = String::from_utf8_lossy(datos);
            let mut nombre = String::new();
            for c in texto.trim_end_matches('\n').chars() {
                if nombre.len() + c.len_utf8() > 15 {
                    break;
                }
                nombre.push(c);
            }
            *q.hilo()?.nombre.tomar() = nombre;
            Ok(())
        },
    )
}

fn ajuste_oom(q: Quien, factor: i32) -> NodoV {
    NodoV::escribible(
        0o644,
        move |_| {
            let ajuste = q.proceso()?.ajuste_oom.load(Relaxed);
            Ok(format!("{}\n", ajuste * factor / 1000).into_bytes())
        },
        move |h, datos| {
            let pedido: i32 = numero(datos)?;
            if !(-factor..=factor).contains(&pedido) {
                return Err(Errno::EINVAL);
            }
            let p = q.proceso()?;
            let nuevo = pedido * 1000 / factor;
            // Bajarlo (protegerse) pide ser administrador.
            if nuevo < p.ajuste_oom.load(Relaxed) && !h.credenciales().puede(24) {
                return Err(Errno::EACCES);
            }
            p.ajuste_oom.store(nuevo, Relaxed);
            Ok(())
        },
    )
}

/// Qué zonas irían en un volcado: nueve bits, en hexadecimal, decimal u octal
/// como se escriban.
fn filtro_volcado(q: Quien) -> NodoV {
    NodoV::escribible(
        0o644,
        move |_| Ok(format!("{:08x}\n", q.proceso()?.filtro_volcado.load(Relaxed)).into_bytes()),
        move |_, datos| {
            let t = core::str::from_utf8(datos).map_err(|_| Errno::EINVAL)?.trim();
            let n = match (t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")), t.strip_prefix('0')) {
                (Some(x), _) => u32::from_str_radix(x, 16),
                (None, Some(x)) if !x.is_empty() => u32::from_str_radix(x, 8),
                _ => t.parse(),
            };
            q.proceso()?.filtro_volcado.store(n.map_err(|_| Errno::EINVAL)? & 0x1ff, Relaxed);
            Ok(())
        },
    )
}

fn loginuid_escribible(q: Quien) -> NodoV {
    NodoV::escribible(
        0o644,
        move |_| loginuid(q, &q.proceso()?).map(String::into_bytes),
        move |h, datos| {
            // `CAP_AUDIT_CONTROL`.
            if !h.credenciales().puede(30) {
                return Err(Errno::EPERM);
            }
            q.proceso()?.uid_inicio.store(numero(datos)?, Relaxed);
            Ok(())
        },
    )
}

/// `uid_map`, `gid_map` y `setgroups`.
fn mapa_de_ids(q: Quien, cual: Mapa) -> NodoV {
    NodoV::escribible(
        0o644,
        move |h| Ok(espacios::leer_mapa(h, &*q.hilo()?, cual).into_bytes()),
        move |h, datos| espacios::escribir_mapa(h, &*q.hilo()?, cual, datos),
    )
}

/// Sin módulo de seguridad de Linux no hay atributo que leer ni fijar.
pub(super) fn atributo() -> NodoV {
    NodoV::escribible(0o666, |_| Err(Errno::EINVAL), |_, _| Err(Errno::EINVAL))
}

/// `sched`, con lo que el núcleo cuenta de verdad.
fn sched(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let h = q.hilo()?;
    let c = cuentas(q, p);
    let (politica, real) = h.planificacion.tomar().politica_y_prioridad();
    let prioridad = if real > 0 { 99 - real } else { 120 + h.nice.load(Relaxed) };
    let corrido = c.usuario.saturating_add(c.sistema);
    let mut s = format!(
        "{} ({}, #threads: {})\n{}\n",
        nombre_de(q, p),
        q.visto(if q.de_hilo { q.tid } else { q.pid }),
        p.hilos.tomar().len().max(1),
        "-".repeat(67),
    );
    let _ = writeln!(s, "{:<45}:{:>14}.{:06}", "se.sum_exec_runtime", corrido / 1_000_000, corrido % 1_000_000);
    for (nombre, valor) in [("nr_switches", c.cambios as i64), ("policy", i64::from(politica)), ("prio", i64::from(prioridad))] {
        let _ = writeln!(s, "{nombre:<45}:{valor:>21}");
    }
    Ok(s)
}

/// `syscall`: solo se sabe de un hilo que está corriendo el programa. La
/// llamada y los registros de uno que espera no se ven desde fuera.
fn syscall(q: Quien, p: &Arc<Proceso>) -> Res<String> {
    let h = q.en(p).ok_or(Errno::ESRCH)?;
    if h.en_programa.load(Relaxed) && cuentas_hilo(&h).corriendo {
        Ok(String::from("running\n"))
    } else {
        Err(Errno::EAGAIN)
    }
}

// --- Enlaces -----------------------------------------------------------------

fn texto_de(l: &Lugar) -> Vec<u8> {
    if l.ruta.is_empty() { b"/".to_vec() } else { l.ruta.clone() }
}

fn lugar_ejecutable(q: Quien) -> Res<Lugar> {
    let h = q.hilo()?;
    let ruta = h.proceso.ejecutable.tomar().clone();
    rutas::resolver(&h, rutas::ACTUAL, ruta.as_bytes(), Opciones::default())
}

fn exe(q: Quien) -> NodoV {
    let texto = move |_: &Hilo| {
        let h = q.hilo()?;
        let ruta = h.proceso.ejecutable.tomar().clone();
        Ok(ruta.into_bytes())
    };
    NodoV::magico(0o777, texto, move |_| lugar_ejecutable(q)).privado(q.pid)
}

/// `cwd` y `root`.
fn lugar_de_rutas(q: Quien, raiz: bool) -> NodoV {
    let lugar = move || -> Res<Lugar> {
        let r = q.hilo()?.rutas();
        Ok(if raiz { r.raiz_preguntada() } else { r.actual_preguntado() })
    };
    let texto = move |h: &Hilo| {
        let l = lugar()?;
        let mut t = texto_de(&l);
        if l.borrado(h) {
            t.extend_from_slice(b" (deleted)");
        }
        Ok(t)
    };
    NodoV::magico(0o777, texto, move |_| lugar()).privado(q.pid)
}

/// El nodo de algo abierto que no tiene ruta (tubería, socket, `memfd`).
struct SinRuta {
    abierto: Arc<Abierto>,
}

impl Nodo for SinRuta {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        self.abierto.archivo.estado(h)
    }

    fn abrir(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        let archivo = &self.abierto.archivo;
        // Una tubería da otro extremo y una terminal, otra apertura de ella.
        if let Some(r) = crate::eventos::reabrir_tubo(h, &**archivo, banderas) {
            return r;
        }
        if let Some(t) = archivo.como_cualquiera().downcast_ref::<ArchivoTerminal>() {
            return reabrir_terminal(h, &t.terminal, archivo.nombre(), banderas);
        }
        if archivo.estado(h)?.es(modo::SOCKET) || archivo.nombre().starts_with("anon_inode:") {
            return Err(Errno::ENXIO);
        }
        Ok(archivo.clone())
    }

    fn cambiar(&self, h: &Hilo, c: &CambioEstado) -> Res<()> {
        self.abierto.archivo.cambiar(h, c)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

fn reabrir_terminal(h: &Hilo, t: &Arc<Terminal>, nombre: String, banderas: u32) -> Res<Arc<dyn Archivo>> {
    if t.colgada() {
        return Err(Errno::EIO);
    }
    let c = h.credenciales();
    let (dueno, grupo, permisos) = t.permisos();
    let desde = if c.fsuid == dueno {
        6
    } else if c.es_del_grupo(grupo) {
        3
    } else {
        0
    };
    let pide = match banderas & o::MODO {
        o::SOLO_LEER => 4,
        o::SOLO_ESCRIBIR => 2,
        _ => 6,
    };
    if permisos >> desde & pide != pide && !c.puede(cap::SALTAR_PERMISOS) {
        return Err(Errno::EACCES);
    }
    let archivo = ArchivoTerminal::nuevo(t.clone(), nombre);
    t.al_abrir(h, banderas);
    Ok(archivo)
}

fn abierto_de(q: Quien, fd: i32) -> Res<Arc<Abierto>> {
    q.hilo()?.descriptores().obtener(fd).map_err(|_| Errno::ENOENT)
}

fn nombre_abierto(a: &Abierto, h: &Hilo) -> Vec<u8> {
    match a.lugar() {
        Some(l) => {
            let mut t = texto_de(&l);
            if a.archivo.estado(h).is_ok_and(|e| e.enlaces == 0) {
                t.extend_from_slice(b" (deleted)");
            }
            t
        }
        None => a.archivo.nombre().into_bytes(),
    }
}

fn enlace_fd(q: Quien, fd: i32, abierto: &Abierto) -> NodoV {
    let acceso = if abierto.puede_escribir() { 0o300 } else { 0 } | if abierto.puede_leer() { 0o500 } else { 0 };
    NodoV::magico(
        acceso,
        move |h| Ok(nombre_abierto(&*abierto_de(q, fd)?, h)),
        move |_| {
            let abierto = abierto_de(q, fd)?;
            Ok(match abierto.lugar() {
                Some(l) => l,
                None => {
                    let ruta = abierto.archivo.nombre().into_bytes();
                    Lugar { nodo: Arc::new(SinRuta { abierto }), montaje: None, ruta, al_dia: 0 }
                }
            })
        },
    )
    .privado(q.pid)
}

fn fdinfo(q: Quien, fd: i32) -> NodoV {
    NodoV::texto(0o400, move |_| {
        let a = abierto_de(q, fd)?;
        let h = q.hilo()?;
        // Ocupada = en medio de una lectura que la mueve: no se espera.
        let posicion = a.posicion.intentar_tomar().map_or(0, |p| *p);
        let cerrar = h.descriptores().descriptor(fd).is_ok_and(|d| d.cerrar_al_ejecutar);
        let banderas = a.banderas() | if cerrar { o::CERRAR_AL_EJECUTAR } else { 0 };
        let montaje = a.montaje().map_or(0, |m| m.id);
        let ino = a.archivo.estado(&h).map_or(0, |e| e.nodo);
        Ok(format!("pos:\t{posicion}\nflags:\t0{banderas:o}\nmnt_id:\t{montaje}\nino:\t{ino}\n").into_bytes())
    })
    .privado(q.pid)
}

/// `fd/` y `fdinfo/`.
struct Descriptores {
    q: Quien,
    informe: bool,
}

impl Carpeta for Descriptores {
    fn listar(&self, _h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let tipo = if self.informe { TipoNodo::Archivo } else { TipoNodo::EnlaceSimbolico };
        let p = self.q.proceso()?;
        let todos = self.q.en(&p).map(|h| h.descriptores().todos()).unwrap_or_default();
        Ok(todos.into_iter().map(|(fd, _)| (format!("{fd}").into_bytes(), tipo)).collect())
    }

    fn buscar(&self, _h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        let fd: i32 = numero(nombre).map_err(|_| Errno::ENOENT)?;
        if format!("{fd}").as_bytes() != nombre {
            return Err(Errno::ENOENT);
        }
        let abierto = abierto_de(self.q, fd)?;
        let (uid, gid) = duenos(&*self.q.proceso()?);
        let nodo = if self.informe { fdinfo(self.q, fd) } else { enlace_fd(self.q, fd, &abierto) };
        Ok(nodo.de(uid, gid))
    }
}

// --- mem y ns ----------------------------------------------------------------

struct Memoria {
    q: Quien,
}

impl Archivo for Memoria {
    fn leer(&self, _h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        let memoria = self.q.memoria()?;
        let mut trozo = [0u8; 1024];
        let mut hechos = 0usize;
        while d.restante() > 0 {
            let pide = d.restante().min(trozo.len());
            let leidos = memoria.leer_ajena(posicion.saturating_add(hechos as u64), &mut trozo[..pide]).min(pide);
            if leidos == 0 {
                return if hechos == 0 { Err(Errno::EIO) } else { Ok(hechos) };
            }
            hechos += d.poner(&trozo[..leidos])?;
            if leidos < pide {
                break;
            }
        }
        Ok(hechos)
    }

    fn escribir(&self, _h: &Hilo, posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let memoria = self.q.memoria()?;
        let mut trozo = [0u8; 1024];
        let mut hechos = 0usize;
        while o.restante() > 0 {
            let n = o.sacar(&mut trozo)?;
            let puestos = memoria.escribir_ajena(posicion.saturating_add(hechos as u64), &trozo[..n], true).min(n);
            hechos += puestos;
            if puestos < n {
                return if hechos == 0 { Err(Errno::EIO) } else { Ok(hechos) };
            }
        }
        Ok(hechos)
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        let (uid, gid) = duenos(&*self.q.proceso()?);
        Ok(Estado { aparato: 0x17, modo: modo::REGULAR | 0o600, enlaces: 1, dueno: uid, grupo: gid, ..Estado::default() })
    }

    fn nombre(&self) -> String {
        format!("/proc/{}/mem", self.q.pid)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

fn mem(q: Quien) -> NodoV {
    NodoV::especial(modo::REGULAR | 0o600, 0, 0, move |_, _| Ok(Arc::new(Memoria { q }))).privado(q.pid)
}

fn espacio_de_nombres(q: Quien, nombre: &'static str) -> NodoV {
    let nodo = move || entrar::nodo_de(&*q.hilo()?, nombre);
    NodoV::magico(0o777, move |_| Ok(nodo()?.texto().into_bytes()), move |_| Ok(nodo()?.lugar())).privado(q.pid)
}

/// `timens_offsets`.
fn desfases(q: Quien) -> NodoV {
    NodoV::escribible(
        0o644,
        move |_| Ok(espacios::leer_desfases(&*q.hilo()?).into_bytes()),
        move |h, datos| espacios::escribir_desfases(h, &*q.hilo()?, datos),
    )
}

struct Paginas {
    q: Quien,
}

impl Archivo for Paginas {
    fn leer(&self, _h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        if posicion % 8 != 0 || d.restante() % 8 != 0 {
            return Err(Errno::EINVAL);
        }
        let memoria = self.q.memoria()?;
        let mut entradas = [0u64; 128];
        let mut trozo = [0u8; 1024];
        let mut hechos = 0usize;
        while d.restante() > 0 {
            let primera = (posicion + hechos as u64) / 8;
            let quedan = (crate::memoria::zonas::TOPE / 4096).saturating_sub(primera);
            let n = (d.restante() / 8).min(entradas.len()).min(quedan.min(128) as usize);
            if n == 0 {
                break;
            }
            memoria.paginas(primera, &mut entradas[..n]);
            for (octetos, e) in trozo.chunks_exact_mut(8).zip(&entradas[..n]) {
                octetos.copy_from_slice(&e.to_le_bytes());
            }
            hechos += d.poner(&trozo[..n * 8])?;
        }
        Ok(hechos)
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        let (uid, gid) = duenos(&*self.q.proceso()?);
        Ok(Estado { aparato: 0x17, modo: modo::REGULAR | 0o400, enlaces: 1, dueno: uid, grupo: gid, ..Estado::default() })
    }

    fn nombre(&self) -> String {
        format!("/proc/{}/pagemap", self.q.pid)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

fn pagemap(q: Quien) -> NodoV {
    NodoV::especial(modo::REGULAR | 0o400, 0, 0, move |_, _| Ok(Arc::new(Paginas { q }))).privado(q.pid)
}

// --- Las carpetas ------------------------------------------------------------

/// `net/`: lo que `red` sepa dar.
pub(super) struct Red;

const REDES: [&str; 16] = [
    "arp", "dev", "dev_mcast", "if_inet6", "ipv6_route", "netlink", "packet", "protocols", "route", "snmp",
    "sockstat", "tcp", "tcp6", "udp", "udp6", "unix",
];

impl Carpeta for Red {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let red = espacios::red(h);
        Ok(REDES
            .iter()
            .filter(|n| crate::red::proc_net(red.as_ref(), n).is_some())
            .map(|n| (n.as_bytes().to_vec(), TipoNodo::Archivo))
            .collect())
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        let red = espacios::red(h);
        let n = REDES.iter().find(|n| n.as_bytes() == nombre).ok_or(Errno::ENOENT)?;
        crate::red::proc_net(red.as_ref(), n).ok_or(Errno::ENOENT)?;
        Ok(NodoV::texto(0o444, move |_| crate::red::proc_net(red.as_ref(), n).map(String::into_bytes).ok_or(Errno::ENOENT)))
    }
}

fn contenido(q: Quien) -> Res<BTreeMap<Vec<u8>, NodoV>> {
    let p = q.proceso()?;
    let (uid, gid) = duenos(&p);
    let mut a = Arbol::default();
    let lista: [(&str, NodoV); 40] = [
        ("attr/current", atributo()),
        ("auxv", bytes(q, 0o400, |p| p.auxv.tomar().clone()).privado(q.pid)),
        ("cgroup", NodoV::fijo(0o444, "0::/\n")),
        ("cmdline", bytes(q, 0o444, |p| if p.es_zombi() { Vec::new() } else { p.argumentos.tomar().clone() })),
        ("comm", comm_escribible(q)),
        ("cwd", lugar_de_rutas(q, false)),
        ("environ", bytes(q, 0o400, |p| p.entorno.tomar().clone()).privado(q.pid)),
        ("exe", exe(q)),
        ("fd", NodoV::carpeta(Descriptores { q, informe: false }, 0o500).privado(q.pid)),
        ("fdinfo", NodoV::carpeta(Descriptores { q, informe: true }, 0o500).privado(q.pid)),
        ("gid_map", mapa_de_ids(q, Mapa::Gid)),
        ("io", secreto(q, io)),
        ("limits", texto(q, 0o444, limits)),
        ("loginuid", loginuid_escribible(q)),
        ("maps", texto(q, 0o444, maps).privado(q.pid)),
        ("mem", mem(q)),
        ("pagemap", pagemap(q)),
        ("sched", texto(q, 0o444, sched)),
        ("syscall", secreto(q, syscall)),
        ("mountinfo", texto(q, 0o444, mountinfo)),
        ("mounts", texto(q, 0o444, mounts)),
        ("net", NodoV::carpeta(Red, 0o555)),
        ("oom_adj", ajuste_oom(q, 17)),
        ("oom_score", texto(q, 0o444, oom_score)),
        ("oom_score_adj", ajuste_oom(q, 1000)),
        ("personality", texto(q, 0o400, personality).privado(q.pid)),
        ("root", lugar_de_rutas(q, true)),
        ("sessionid", texto(q, 0o444, sessionid)),
        ("setgroups", mapa_de_ids(q, Mapa::Grupos)),
        ("smaps", texto(q, 0o444, smaps).privado(q.pid)),
        ("smaps_rollup", texto(q, 0o444, smaps_rollup).privado(q.pid)),
        ("stat", texto_para(q, 0o444, stat)),
        ("statm", texto(q, 0o444, statm)),
        ("status", texto_para(q, 0o444, status)),
        ("uid_map", mapa_de_ids(q, Mapa::Uid)),
        ("wchan", NodoV::fijo(0o444, "0")),
        ("schedstat", texto(q, 0o444, |q, p| Ok(format!("{} 0 {}\n", cuentas(q, p).usuario, cuentas(q, p).cambios)))),
        ("timens_offsets", desfases(q)),
        ("timerslack_ns", NodoV::fijo(0o444, "50000\n")),
        ("coredump_filter", filtro_volcado(q)),
    ];
    for (nombre, nodo) in lista {
        a.poner(nombre, nodo.de(uid, gid));
    }
    for nombre in entrar::NOMBRES {
        a.poner(&format!("ns/{nombre}"), espacio_de_nombres(q, nombre).de(uid, gid));
    }
    Ok(a.entradas())
}

/// `<pid>/` y `<pid>/task/<tid>/`.
struct DeProceso {
    q: Quien,
    /// El de cuando se buscó: otro puede heredar su número.
    de: Weak<Proceso>,
}

impl Carpeta for DeProceso {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let mut v = contenido(self.q)?.listar(h)?;
        if !self.q.de_hilo {
            v.push((b"task".to_vec(), TipoNodo::Directorio));
        }
        Ok(v)
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        if nombre == b"task" && !self.q.de_hilo {
            let (uid, gid) = duenos(&*self.q.proceso()?);
            return Ok(NodoV::carpeta(Hilos { pid: self.q.pid, vista: self.q.vista }, 0o555).de(uid, gid));
        }
        contenido(self.q)?.buscar(h, nombre)
    }

    fn proceso(&self) -> Option<Arc<Proceso>> {
        if self.q.de_hilo { None } else { self.de.upgrade() }
    }

    fn carpetas(&self) -> usize {
        // `attr`, `fd`, `fdinfo`, `net` y `ns`, y `task` en la del proceso.
        5 + usize::from(!self.q.de_hilo)
    }
}

fn carpeta_de(q: Quien) -> Res<NodoV> {
    let p = q.proceso()?;
    let (uid, gid) = duenos(&*p);
    Ok(NodoV::carpeta(DeProceso { q, de: Arc::downgrade(&p) }, 0o555).de(uid, gid))
}

struct Hilos {
    pid: i32,
    vista: u64,
}

/// Un nombre de carpeta que es un número escrito como lo escribimos.
fn como_numero(nombre: &[u8]) -> Res<i32> {
    let n: i32 = numero(nombre).map_err(|_| Errno::ENOENT)?;
    if n > 0 && format!("{n}").as_bytes() == nombre { Ok(n) } else { Err(Errno::ENOENT) }
}

/// De quién es el número `n` en el espacio de procesos `vista`.
fn global_en(vista: u64, n: i32) -> Res<i32> {
    if vista == 0 { Ok(n) } else { espacios::de_procesos(vista).and_then(|e| e.global(n)).ok_or(Errno::ENOENT) }
}

impl Carpeta for Hilos {
    fn listar(&self, _h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let p = TABLA.proceso(self.pid).ok_or(Errno::ESRCH)?;
        let mut tids: Vec<i32> = p.hilos().iter().map(|h| visto_en(self.vista, h.tid)).filter(|t| *t != 0).collect();
        tids.sort_unstable();
        Ok(tids.into_iter().map(|t| (format!("{t}").into_bytes(), TipoNodo::Directorio)).collect())
    }

    fn buscar(&self, _h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        let tid = global_en(self.vista, como_numero(nombre)?)?;
        TABLA.hilo(tid).filter(|h| h.proceso.pid == self.pid).ok_or(Errno::ENOENT)?;
        carpeta_de(Quien { pid: self.pid, tid, de_hilo: true, vista: self.vista })
    }

    fn carpetas(&self) -> usize {
        TABLA.proceso(self.pid).map_or(0, |p| p.hilos().len())
    }
}

/// `/proc`: lo de la máquina y una carpeta por proceso.
struct Raiz {
    vista: u64,
    fijas: BTreeMap<Vec<u8>, NodoV>,
}

impl Carpeta for Raiz {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let mut v = self.fijas.listar(h)?;
        if self.vista == 0 {
            v.push((format!("{UNO}").into_bytes(), TipoNodo::Directorio));
        }
        let numeros = TABLA.todos().into_iter().map(|p| visto_en(self.vista, p.pid)).filter(|n| *n != 0);
        v.extend(numeros.map(|n| (format!("{n}").into_bytes(), TipoNodo::Directorio)));
        Ok(v)
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        let Ok(n) = como_numero(nombre) else {
            return self.fijas.buscar(h, nombre);
        };
        let n = global_en(self.vista, n)?;
        if n == UNO {
            return Ok(uno::carpeta());
        }
        // Como Linux, también vale el número de un hilo aunque no se liste.
        let pid = match TABLA.proceso(n) {
            Some(p) => p.pid,
            None => TABLA.hilo(n).ok_or(Errno::ENOENT)?.proceso.pid,
        };
        carpeta_de(Quien { pid, tid: n, de_hilo: false, vista: self.vista })
    }

    fn carpetas(&self) -> usize {
        self.fijas.carpetas() + TABLA.todos().len() + usize::from(self.vista == 0)
    }
}

fn de_maquina(a: &mut Arbol, nombre: &str, f: fn() -> Res<Vec<u8>>) {
    a.poner(nombre, NodoV::texto(0o444, move |_| f()));
}

/// `devices`: los mayores de lo que hay en `/dev`.
fn aparatos_por_mayor() -> Res<Vec<u8>> {
    let lista = APARATOS.tomar().clone();
    let mut s = String::new();
    for (titulo, tipo) in [("Character devices:\n", modo::CARACTERES), ("\nBlock devices:\n", modo::BLOQUES)] {
        s.push_str(titulo);
        let mut mayores: BTreeMap<u32, &str> = BTreeMap::new();
        for a in lista.iter().filter(|a| a.modo & modo::TIPO == tipo) {
            let nombre = a.ruta.split('/').next().unwrap_or("");
            mayores.entry(a.mayor).or_insert(match a.mayor {
                1 => "mem",
                116 => "alsa",
                _ => nombre,
            });
        }
        if tipo == modo::BLOQUES {
            mayores.extend(vivos::mayores_de_bloques());
        }
        for (mayor, nombre) in mayores {
            let _ = writeln!(s, "{mayor:>3} {nombre}");
        }
    }
    Ok(s.into_bytes())
}

fn sistemas_de_archivos() -> Res<Vec<u8>> {
    let mut s = String::new();
    for n in ["sysfs", "tmpfs", "proc", "cgroup2", "devtmpfs", "devpts"] {
        let _ = writeln!(s, "nodev\t{n}");
    }
    for n in ["ext2", "ext3", "ext4", "btrfs", "vfat", "ntfs"] {
        let _ = writeln!(s, "\t{n}");
    }
    Ok(s.into_bytes())
}

/// El número de `h` en `vista`, para `self`; desde donde no se le ve, no existe.
fn propio(vista: u64, global: i32) -> Res<i32> {
    match visto_en(vista, global) {
        0 => Err(Errno::ENOENT),
        n => Ok(n),
    }
}

pub fn raiz(vista: u64) -> NodoV {
    let mut a = Arbol::default();
    de_maquina(&mut a, "cpuinfo", maquina::cpuinfo);
    de_maquina(&mut a, "meminfo", maquina::meminfo);
    de_maquina(&mut a, "stat", maquina::stat);
    a.poner("uptime", NodoV::texto(0o444, |h| maquina::uptime(espacios::desfase(h, true))));
    de_maquina(&mut a, "loadavg", maquina::loadavg);
    de_maquina(&mut a, "vmstat", maquina::vmstat);
    de_maquina(&mut a, "interrupts", maquina::interrupts);
    de_maquina(&mut a, "devices", aparatos_por_mayor);
    de_maquina(&mut a, "filesystems", sistemas_de_archivos);
    de_maquina(&mut a, "partitions", vivos::proc_partitions);
    de_maquina(&mut a, "diskstats", vivos::proc_diskstats);
    let version = format!("Linux version {} (nuvarok) #1 SMP PREEMPT_DYNAMIC\n", crate::sistema::VERSION);
    a.poner("version", NodoV::fijo(0o444, version));
    for (nombre, contenido) in [
        ("cmdline", "\n"),
        ("modules", ""),
        ("locks", ""),
        ("consoles", ""),
        ("swaps", "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n"),
        ("cgroups", "#subsys_name\thierarchy\tnum_cgroups\tenabled\n"),
    ] {
        a.poner(nombre, NodoV::fijo(0o444, contenido));
    }
    a.poner("self", NodoV::enlace_vivo(move |h| Ok(format!("{}", propio(vista, h.proceso.pid)?).into_bytes())));
    let de_hilo = move |h: &Hilo| {
        Ok(format!("{}/task/{}", propio(vista, h.proceso.pid)?, propio(vista, h.tid)?).into_bytes())
    };
    a.poner("thread-self", NodoV::enlace_vivo(de_hilo));
    a.poner("mounts", NodoV::enlace("self/mounts"));
    a.poner("net", NodoV::enlace("self/net"));
    sysctl::poner(&mut a);
    for nombre in ["shm", "sem", "msg"] {
        let texto = move |h: &Hilo| {
            crate::eventos::proc_sysvipc(h, nombre).map(String::into_bytes).ok_or(Errno::ENOENT)
        };
        a.poner(&format!("sysvipc/{nombre}"), NodoV::texto(0o444, texto));
    }
    // La tarjeta se registra al arrancar, antes de montar nada.
    if crate::sonido::hay() {
        asound::poner(&mut a);
    }
    NodoV::carpeta(Raiz { vista, fijas: a.entradas() }, 0o555).en_volumen(magia::PROC)
}
