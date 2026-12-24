//! Apagar y reiniciar la máquina desde un programa de Linux: E-312.
//!
//! Quien manda es `sistema`, que comprueba el derecho de la persona. Aquí están las
//! dos puertas: `reboot(2)`, para root, y `/dev/nuvarok-energia`, donde escriben
//! las órdenes `ORDENES` (superpuestas en la distribución, porque las suyas le
//! hablan a systemd, que no corre).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::any::Any;

use biblioteca as nv;
use entorno::sistema::{Sistema, energia};
use nv::Error;

use super::identidad::cap;
use super::llamadas::canal_propio;
use crate::archivo::{Archivo, Estado, modo, numero_aparato};
use crate::archivos::virtuales::{self, Aparato};
use crate::contexto::contexto;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::usuario::Origen;

/// Van antes que las de la distribución en el `PATH`, también en el de `sudo`.
pub const ORDENES: [&str; 4] =
    ["/usr/local/bin/reboot", "/usr/local/bin/poweroff", "/usr/local/bin/halt", "/usr/local/bin/shutdown"];

pub const GUION: &str = r#"#!/bin/sh
# Apaga o reinicia la máquina con Nuvarok: aquí no corre systemd.
orden=${0##*/}
que=apagar
minutos=0
[ "$orden" = reboot ] && que=reiniciar
[ "$orden" = shutdown ] && minutos=1

uso() {
    if [ "$orden" = shutdown ]; then
        echo "uso: shutdown [-r | -h | -P] [now | +minutos]"
    else
        echo "uso: $orden [-f] [-p]"
    fi
}

for a in "$@"; do
    case "$orden:$a" in
        *:--help) uso; exit 0 ;;
        *:--reboot | shutdown:-r) que=reiniciar ;;
        *:--poweroff | *:--halt | *:-p | shutdown:-[hHP]) que=apagar ;;
        reboot:-f | poweroff:-f | halt:-f | *:--force) ;;
        # Lo que sigue a la hora es un mensaje.
        shutdown:now) minutos=0; break ;;
        shutdown:+[0-9]* | shutdown:[0-9]*)
            minutos=${a#+}
            case "$minutos" in *[!0-9]*) uso >&2; exit 1 ;; esac
            break ;;
        *) uso >&2; exit 1 ;;
    esac
done

if [ "$minutos" -gt 0 ]; then
    echo "$orden: en $minutos min; Ctrl+C lo cancela"
    sleep "${minutos}m" || exit 1
fi
echo "$que" > /dev/nuvarok-energia
"#;

const MAYOR: u32 = 10;
const MENOR: u32 = 241;

/// Registra `/dev/nuvarok-energia`. Al arrancar.
pub fn arrancar() {
    virtuales::registrar(Aparato {
        ruta: String::from("nuvarok-energia"),
        modo: modo::CARACTERES | 0o222,
        grupo: 0,
        mayor: MAYOR,
        menor: MENOR,
        abrir: Box::new(|_, _| Ok(Arc::new(Puerta))),
    });
}

fn pedir(que: u32) -> Res<()> {
    if let Err(e) = contexto().archivos.vaciar_todo() {
        nv::eprintln!("linux: no se pudo llevar todo al disco: {}", e);
    }
    let canal = canal_propio(|s| s.sistema.0.canal()).ok_or(Errno::EIO)?;
    Sistema::nuevo(canal).energia(que).map_err(|f| match f.error {
        Error::SinDerechos => Errno::EPERM,
        e => {
            nv::eprintln!("linux: sistema no aceptó el pedido de energía: {}", f);
            Errno::from(e)
        }
    })
}

/// `reboot(2)`.
pub fn reboot(h: &Hilo, magia: u64, magia2: u64, orden: u64) -> Res {
    if !h.credenciales().puede(cap::SYS_BOOT) {
        return Err(Errno::EPERM);
    }
    if magia as u32 != 0xfee1_dead || !matches!(magia2 as u32, 672_274_793 | 85_072_278 | 369_367_448 | 537_993_216) {
        return Err(Errno::EINVAL);
    }
    match orden as u32 {
        // RESTART y RESTART2.
        0x0123_4567 | 0xa1b2_c3d4 => pedir(energia::REINICIAR)?,
        // HALT y POWER_OFF.
        0xcdef_0123 | 0x4321_fedc => pedir(energia::APAGAR)?,
        // Ctrl+Alt+Supr no reinicia la máquina: no hay nada que cambiar.
        0 | 0x89ab_cdef => {}
        _ => return Err(Errno::EINVAL),
    }
    Ok(0)
}

struct Puerta;

impl Archivo for Puerta {
    fn escribir(&self, h: &Hilo, _posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        // Lo aislado en un espacio de usuario no manda en la máquina.
        if h.credenciales().espacio.is_some() {
            return Err(Errno::EPERM);
        }
        let mut b = [0u8; 16];
        if o.restante() > b.len() {
            return Err(Errno::EINVAL);
        }
        let n = o.sacar(&mut b)?;
        pedir(match b[..n].trim_ascii() {
            b"reiniciar" => energia::REINICIAR,
            b"apagar" => energia::APAGAR,
            _ => return Err(Errno::EINVAL),
        })?;
        Ok(n)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            aparato: 0x5,
            nodo: u64::from(MENOR) + 1,
            modo: modo::CARACTERES | 0o222,
            enlaces: 1,
            aparato_propio: numero_aparato(MAYOR, MENOR),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn nombre(&self) -> String {
        String::from("/dev/nuvarok-energia")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
