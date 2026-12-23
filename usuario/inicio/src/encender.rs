//! El arranque normal: enciende los servicios que necesita `sistema`, sin
//! correr ninguna prueba. Las pruebas son solo para quien las pide, con la
//! opción de arranque `pruebas` (D-038), y encienden los mismos servicios con
//! las mismas funciones (`encender` de cada sección).

use alloc::vec::Vec;

use biblioteca as nv;
use nv::consola::color;
use nv::{Inicio, println};

use crate::ctx::Ctx;
use crate::entrar::Vivos;
use crate::informe::Falla;
use crate::pruebas::{self, administrador, depuracion_red, disco, hibernar, manejadores, politica_energia, red, sonido, usb, video};

/// Los servicios encendidos. Los que no se usan después se guardan para que
/// sigan vivos.
pub struct Encendidos {
    politica: Option<::politica_energia::Cliente>,
    _administrador: Option<administrador::Prueba>,
    _manejadores: Option<manejadores::Manejadores>,
    disco: Option<disco::Servicio>,
    _hibernar: Option<hibernar::Prueba>,
    red: Option<red::Prueba>,
    _depuracion_red: Option<depuracion_red::Prueba>,
    usb: Option<usb::Prueba>,
    video: Option<video::Prueba>,
    sonido: Option<::sonido::Cliente>,
}

impl Encendidos {
    pub fn vivos(&self) -> Vivos<'_> {
        Vivos {
            usb: self.usb.as_ref(),
            video: self.video.as_ref(),
            red: self.red.as_ref(),
            energia: self.politica.as_ref(),
            disco: self.disco.as_ref(),
            sonido: self.sonido.as_ref(),
        }
    }
}

/// Lo que se pudo encender; lo que no, se dice completo y no detiene lo demás.
fn dado<T>(que: &str, r: Result<T, Falla>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(f) => {
            println!("{}{}: {}{}", color::ROJO_VIVO, que, f, color::REINICIAR);
            None
        }
    }
}

/// Si el núcleo se detuvo en el arranque anterior, lo que dejó dicho.
fn contar_volcado(inicio: &Inicio) {
    if inicio.volcado_previo().is_none() {
        return;
    }
    let mut detalle = Vec::new();
    let r = pruebas::seguridad::volcado_previo(inicio, &mut detalle);
    println!("{}el arranque anterior terminó en un fallo del núcleo:{}", color::ROJO_VIVO, color::REINICIAR);
    for linea in detalle {
        println!("  {}", linea);
    }
    dado("volcado del arranque anterior", r);
}

/// Enciende todo en el orden que piden las dependencias: el administrador
/// reparte los aparatos, `hibernar` escribe por el disco y `usb` registra en
/// `red` las interfaces que lleguen por él.
pub fn encender(ctx: &Ctx, inicio: &Inicio) -> Encendidos {
    contar_volcado(inicio);
    let programas = inicio.programas_con_indice();
    let mut e = Encendidos {
        politica: dado("política de energía", politica_energia::encender(ctx, programas)),
        _administrador: None,
        _manejadores: None,
        disco: None,
        _hibernar: None,
        red: None,
        _depuracion_red: None,
        usb: None,
        video: None,
        sonido: None,
    };
    let Some(admin) = dado("administrador de aparatos", administrador::encender(ctx, programas)) else { return e };
    if let Some(mut m) = dado("reparto de los manejadores", manejadores::Manejadores::repartir(&admin)) {
        e.disco = dado("disco", disco::encender(ctx, programas, &admin, &mut m));
        if let Some(d) = &e.disco {
            e._hibernar = dado("hibernar", hibernar::encender(ctx, programas, d, &m, e.politica.as_ref()));
        }
        e.red = dado("red", red::encender(ctx, programas, Some(&admin), &mut m));
        if let Some(r) = e.red.as_ref().filter(|_| inicio.con_depuracion_red()) {
            e._depuracion_red = dado("depuración por red", depuracion_red::encender(ctx, programas, r));
        }
        e.usb = dado("usb", usb::encender(ctx, programas, Some(&admin), e.red.as_ref(), &mut m));
        e.video = dado("video", video::encender(ctx, programas, &admin, &mut m));
        e.sonido = dado("sonido", sonido::encender(ctx, programas, &admin, &mut m));
        e._manejadores = Some(m);
    }
    e._administrador = Some(admin);
    e
}
