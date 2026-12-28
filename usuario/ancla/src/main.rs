#![no_std]
#![no_main]

extern crate alloc;

use ancla::{Entregas, servir};
use archivos::discos::Origen;
use biblioteca as nv;
use entorno::codec::Lector;
use entorno::sesion::{self, tomar_canal};
use entorno::sistema::recibe;
use nv::tiempo::{Duracion, Instante};
use nv::{Error, Inicio, eprintln};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    let canal = tomar_canal(&mut inicio, entorno::ancla::NOMBRE_CANAL);
    let archivos = tomar_canal(&mut inicio, sesion::ARCHIVOS);
    let usuarios = tomar_canal(&mut inicio, sesion::USUARIOS);
    let raiz = inicio.tomar_recurso_raiz();
    let (Some(canal), Some(archivos), Some(usuarios), Some(raiz)) = (canal, archivos, usuarios, raiz) else {
        eprintln!(
            "ancla: el mensaje inicial tiene que traer los canales «{}», «{}» (del dueño) y «{}» (sesión del dueño) y el recurso raíz (papel::RECURSO_RAIZ)",
            entorno::ancla::NOMBRE_CANAL,
            sesion::ARCHIVOS,
            sesion::USUARIOS
        );
        return -(Error::NoEncontrado as i64);
    };
    let usb = tomar_canal(&mut inicio, sesion::USB);
    let arranque = tomar_canal(&mut inicio, recibe::ARRANQUE).and_then(|c| {
        let m = c.esperar_mensaje(Instante::ahora().mas(Duracion::desde_s(2)).plazo()).ok()?;
        let mut l = Lector(&m.datos);
        Origen::de_numeros(l.u32().ok()?, l.u32().ok()?)
    });
    let disco = tomar_canal(&mut inicio, recibe::DISCO);
    let capas = tomar_canal(&mut inicio, recibe::CAPAS);
    for (cual, falta) in [(sesion::USB, usb.is_none()), (recibe::DISCO, disco.is_none())] {
        if falta {
            eprintln!("ancla: sin el canal «{}»: no se ven sus discos", cual);
        }
    }
    servir(Entregas { canal, archivos, usuarios, raiz, usb, disco, capas, arranque })
}
