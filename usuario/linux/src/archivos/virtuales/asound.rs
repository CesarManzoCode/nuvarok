//! `/proc/asound`: la tarjeta de sonido como la busca quien no pregunta por
//! `/dev/snd`. Lo que dice de cada flujo sale de `sonido`.

use alloc::format;
use alloc::string::String;
use core::fmt::Write;

use super::motor::{Arbol, NodoV};
use crate::sistema::VERSION;
use crate::sonido::{self, DESCRIPCION, Informe, NOMBRE, SUBDISPOSITIVOS};

/// Los dos sentidos: carpeta, si graba y cómo se llama.
const SENTIDOS: [(&str, bool, &str); 2] = [("pcm0p", false, "PLAYBACK"), ("pcm0c", true, "CAPTURE")];

fn texto(a: &mut Arbol, ruta: &str, f: impl Fn() -> String + Send + Sync + 'static) {
    a.poner(ruta, NodoV::texto(0o444, move |_| Ok(f().into_bytes())));
}

fn info(captura: bool, sentido: &str, sub: u32) -> String {
    let libres = (0..SUBDISPOSITIVOS).filter(|&n| sonido::informe(captura, n).is_none()).count();
    format!(
        "card: 0\ndevice: 0\nsubdevice: {sub}\nstream: {sentido}\nid: {NOMBRE}\nname: {DESCRIPCION}\n\
         subname: subdevice #{sub}\nclass: 0\nsubclass: 0\nsubdevices_count: {SUBDISPOSITIVOS}\nsubdevices_avail: {libres}\n"
    )
}

fn estado(i: Option<Informe>) -> String {
    let Some(i) = i else { return String::from("closed\n") };
    let nombre = ["OPEN", "SETUP", "PREPARED", "RUNNING", "XRUN", "DRAINING", "PAUSED"];
    let mut t = format!("state: {}\n", nombre.get(i.estado as usize).copied().unwrap_or("OPEN"));
    if i.config.is_some() {
        let [s, ns] = i.disparo;
        let [as_, ans] = i.marca;
        let _ = write!(
            t,
            "owner_pid   : {}\ntrigger_time: {s}.{ns:09}\ntstamp      : {as_}.{ans:09}\ndelay       : {}\n\
             avail       : {}\n-----\nhw_ptr      : {}\nappl_ptr    : {}\n",
            i.pid, i.demora, i.disponible, i.hw, i.appl
        );
    }
    t
}

fn parametros(i: Option<Informe>) -> String {
    let Some(i) = i else { return String::from("closed\n") };
    let Some(c) = i.config else { return String::from("no setup\n") };
    // Los números de `SNDRV_PCM_ACCESS_*` y `SNDRV_PCM_FORMAT_*`.
    let acceso = if i.acceso == 0 { "MMAP_INTERLEAVED" } else { "RW_INTERLEAVED" };
    let formato = match c.formato {
        1 => "U8",
        2 => "S16_LE",
        6 => "S24_LE",
        10 => "S32_LE",
        14 => "FLOAT_LE",
        _ => "S24_3LE",
    };
    format!(
        "access: {acceso}\nformat: {formato}\nsubformat: STD\nchannels: {}\nrate: {f} ({f}/1)\nperiod_size: {}\nbuffer_size: {}\n",
        c.canales,
        c.periodo,
        c.bufer,
        f = c.frecuencia
    )
}

pub fn poner(a: &mut Arbol) {
    texto(a, "asound/version", || format!("Advanced Linux Sound Architecture Driver Version k{VERSION}.\n"));
    texto(a, "asound/cards", || {
        format!(" 0 [{NOMBRE:<15}]: {NOMBRE} - {NOMBRE}\n                      {DESCRIPCION}\n")
    });
    texto(a, "asound/devices", || {
        String::from(
            "  0: [ 0]   : control\n 16: [ 0- 0]: digital audio playback\n 24: [ 0- 0]: digital audio capture\n 33:        : timer\n",
        )
    });
    texto(a, "asound/pcm", || {
        format!("00-00: {NOMBRE} : {DESCRIPCION} : playback {SUBDISPOSITIVOS} : capture {SUBDISPOSITIVOS}\n")
    });
    texto(a, "asound/timers", || {
        String::from("G0: system timer : 1000.000us (10000000 ticks)\nG3: HR timer : 0.001us (1000000000 ticks)\n")
    });
    texto(a, "asound/card0/id", || format!("{NOMBRE}\n"));
    a.poner(&format!("asound/{NOMBRE}"), NodoV::enlace("card0"));
    for (carpeta, captura, sentido) in SENTIDOS {
        let base = format!("asound/card0/{carpeta}");
        texto(a, &format!("{base}/info"), move || info(captura, sentido, 0));
        for sub in 0..SUBDISPOSITIVOS {
            let d = format!("{base}/sub{sub}");
            texto(a, &format!("{d}/info"), move || info(captura, sentido, sub));
            texto(a, &format!("{d}/status"), move || estado(sonido::informe(captura, sub)));
            texto(a, &format!("{d}/hw_params"), move || parametros(sonido::informe(captura, sub)));
        }
    }
}
