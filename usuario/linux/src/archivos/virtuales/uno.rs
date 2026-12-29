//! `/proc/1` de la distribución: ver `procesos::uno`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::TipoNodo;

use super::maquina;
use super::motor::{Arbol, Carpeta, NodoV};
use super::procesos::{Red, atributo, texto_limites};
use crate::archivos::rutas::{self, Lugar};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::procesos::uno::{CAPACIDADES, UNO};
use crate::procesos::{entrar, espacios};
use crate::sistema::{Limites, limite};

/// Como se llama en Nuvarok.
const NOMBRE: &str = "linux";

/// La raíz de la distribución, no la que `chroot` le haya dejado a quien mira.
fn raiz(h: &Hilo) -> Res<Lugar> {
    rutas::raiz_de(h, &h.proceso.mundo.montajes)
}

fn texto(f: impl Fn(&Hilo) -> Res<String> + Send + Sync + 'static) -> NodoV {
    NodoV::texto(0o444, move |h| f(h).map(String::into_bytes))
}

fn secreto(contenido: &str) -> NodoV {
    NodoV::fijo(0o400, contenido).privado(UNO)
}

/// Los campos de `stat`, en su orden: los que no son 0 y lo que tiene fijo.
fn stat() -> String {
    let limite = Limites::default().0[limite::RESIDENTE].0;
    // Sin terminal, `tpgid` es -1.
    format!(
        "{UNO} ({NOMBRE}) S 0 {UNO} {UNO} 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 0 0 0 {limite} \
         0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0 0 0 0 0 0 0 0\n"
    )
}

fn status(lector: &Hilo) -> String {
    let (u, g) = (espacios::uid_visto(lector, 0), espacios::gid_visto(lector, 0));
    let [permitidas, efectivas, heredables, tope, ambiente] = CAPACIDADES;
    let cpus: Vec<usize> = (0..maquina::cpus()).collect();
    format!(
        "Name:\t{NOMBRE}\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t{UNO}\nNgid:\t0\nPid:\t{UNO}\nPPid:\t0\nTracerPid:\t0\n\
         Uid:\t{u}\t{u}\t{u}\t{u}\nGid:\t{g}\t{g}\t{g}\t{g}\nFDSize:\t64\nGroups:\t{g} \n\
         NStgid:\t{UNO}\nNSpid:\t{UNO}\nNSpgid:\t{UNO}\nNSsid:\t{UNO}\nThreads:\t1\nSigQ:\t0/{}\n\
         SigPnd:\t{:016x}\nShdPnd:\t{:016x}\nSigBlk:\t{:016x}\nSigIgn:\t{:016x}\nSigCgt:\t{:016x}\n\
         CapInh:\t{heredables:016x}\nCapPrm:\t{permitidas:016x}\nCapEff:\t{efectivas:016x}\nCapBnd:\t{tope:016x}\n\
         CapAmb:\t{ambiente:016x}\nNoNewPrivs:\t0\nCpus_allowed:\t{}\nCpus_allowed_list:\t{}\nMems_allowed:\t1\n\
         Mems_allowed_list:\t0\nvoluntary_ctxt_switches:\t0\nnonvoluntary_ctxt_switches:\t0\n",
        Limites::default().0[limite::SENALES].0,
        0, 0, 0, 0, 0,
        super::sys::mascara(&cpus, cpus.len()),
        super::sys::lista(&cpus),
    )
}

fn contenido() -> BTreeMap<Vec<u8>, NodoV> {
    let mut a = Arbol::default();
    let sus_ids = "         0          0 4294967295\n";
    let lugar = || NodoV::magico(0o777, |h| raiz(h).map(|_| b"/".to_vec()), raiz).privado(UNO);
    let vacia = || NodoV::carpeta(BTreeMap::new(), 0o500).privado(UNO);
    let lista = [
        ("attr/current", atributo()),
        ("auxv", secreto("")),
        ("cgroup", NodoV::fijo(0o444, "0::/\n")),
        ("cmdline", NodoV::fijo(0o444, format!("{NOMBRE}\0"))),
        ("comm", NodoV::fijo(0o444, format!("{NOMBRE}\n"))),
        ("cwd", lugar()),
        ("environ", secreto("")),
        // Su programa no está en la distribución.
        ("exe", NodoV::magico(0o777, |_| Err(Errno::ENOENT), |_| Err(Errno::ENOENT)).privado(UNO)),
        ("fd", vacia()),
        ("fdinfo", vacia()),
        ("gid_map", NodoV::fijo(0o444, sus_ids)),
        ("io", secreto("rchar: 0\nwchar: 0\nsyscr: 0\nsyscw: 0\nread_bytes: 0\nwrite_bytes: 0\ncancelled_write_bytes: 0\n")),
        ("limits", texto(|_| Ok(texto_limites(&Limites::default())))),
        ("loginuid", NodoV::fijo(0o444, "4294967295")),
        ("maps", secreto("")),
        ("mem", secreto("")),
        ("mountinfo", NodoV::texto(0o444, |h| Ok(h.proceso.mundo.montajes.texto_mountinfo(&raiz(h)?)))),
        ("mounts", NodoV::texto(0o444, |h| Ok(h.proceso.mundo.montajes.texto_mounts(Some(&raiz(h)?))))),
        ("net", NodoV::carpeta(Red, 0o555)),
        ("oom_adj", NodoV::fijo(0o444, "-17\n")),
        ("oom_score", NodoV::fijo(0o444, "0\n")),
        ("oom_score_adj", NodoV::fijo(0o444, "-1000\n")),
        ("personality", secreto("00000000\n")),
        ("root", lugar()),
        ("sessionid", NodoV::fijo(0o444, "4294967295")),
        ("setgroups", NodoV::fijo(0o444, "allow\n")),
        ("smaps", secreto("")),
        ("smaps_rollup", secreto("")),
        ("stat", texto(|_| Ok(stat()))),
        ("statm", NodoV::fijo(0o444, "0 0 0 0 0 0 0\n")),
        ("status", texto(|h| Ok(status(h)))),
        ("uid_map", NodoV::fijo(0o444, sus_ids)),
        ("wchan", NodoV::fijo(0o444, "0")),
        ("schedstat", NodoV::fijo(0o444, "0 0 0\n")),
        ("timens_offsets", NodoV::fijo(0o444, "monotonic           0         0\nboottime            0         0\n")),
        ("timerslack_ns", NodoV::fijo(0o444, "50000\n")),
        ("coredump_filter", NodoV::fijo(0o444, "00000033\n")),
    ];
    for (nombre, nodo) in lista {
        a.poner(nombre, nodo);
    }
    for nombre in entrar::NOMBRES {
        let nodo = move |h: &Hilo| entrar::inicial(&h.proceso.mundo, nombre);
        let enlace = NodoV::magico(0o777, move |h| Ok(nodo(h)?.texto().into_bytes()), move |h| Ok(nodo(h)?.lugar()));
        a.poner(&format!("ns/{nombre}"), enlace.privado(UNO));
    }
    a.entradas()
}

/// `1/` y `1/task/1/`.
struct DeUno {
    de_hilo: bool,
}

impl Carpeta for DeUno {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let mut v = contenido().listar(h)?;
        if !self.de_hilo {
            v.push((b"task".to_vec(), TipoNodo::Directorio));
        }
        Ok(v)
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        if nombre == b"task" && !self.de_hilo {
            let unico = BTreeMap::from([(format!("{UNO}").into_bytes(), carpeta_de_uno(true))]);
            return Ok(NodoV::carpeta(unico, 0o555));
        }
        contenido().buscar(h, nombre)
    }

    fn carpetas(&self) -> usize {
        // Las mismas que las de cualquier proceso.
        5 + usize::from(!self.de_hilo)
    }
}

fn carpeta_de_uno(de_hilo: bool) -> NodoV {
    NodoV::carpeta(DeUno { de_hilo }, 0o555)
}

pub fn carpeta() -> NodoV {
    carpeta_de_uno(false)
}
