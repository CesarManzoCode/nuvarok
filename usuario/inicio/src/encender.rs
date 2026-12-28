//! El arranque normal: enciende los servicios que necesita `sistema`, sin
//! correr ninguna prueba. Las pruebas son solo para quien las pide, con la
//! opción de arranque `pruebas` (D-038), y encienden los mismos servicios con
//! las mismas funciones (`encender` de cada sección).

use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::consola::color;
use nv::sinc::Mutex;
use nv::{Inicio, println};

use entorno::sistema::recibe;
use nv::Canal;

use crate::ctx::Ctx;
use crate::en_caliente;
use crate::entrar::Vivos;
use crate::informe::Falla;
use crate::pruebas::{self, administrador, bluetooth, catalogo, depuracion_red, disco, entrada, hibernar, manejadores, politica_energia, red, sonido, usb, video, wifi};

/// Los servicios encendidos. Los que no se usan después se guardan para que
/// sigan vivos.
pub struct Encendidos {
    politica: Option<::politica_energia::Cliente>,
    _administrador: Option<administrador::Prueba>,
    _catalogo: Option<catalogo::Prueba>,
    _manejadores: Option<Arc<Mutex<manejadores::Manejadores>>>,
    disco: Option<disco::Servicio>,
    _hibernar: Option<hibernar::Prueba>,
    red: Option<red::Prueba>,
    _depuracion_red: Option<depuracion_red::Prueba>,
    usb: Option<usb::Prueba>,
    wifi: Option<wifi::Prueba>,
    video: Option<video::Prueba>,
    sonido: Option<::sonido::Cliente>,
    bluetooth: Option<::bluetooth::Cliente>,
    entrada: Option<::entrada::Cliente>,
    /// La conexión con `impresion`, que arranca cuando hace falta.
    impresion: Option<Canal>,
    /// La conexión con `buses`, que corre si hay aparatos o cuando le hablan.
    buses: Option<Canal>,
    /// La de `camara`, igual.
    camara: Option<Canal>,
    /// La de `integracion`, igual; solo dentro de una máquina virtual.
    integracion: Option<Canal>,
}

impl Encendidos {
    pub fn vivos(&self) -> Vivos<'_> {
        Vivos {
            usb: self.usb.as_ref(),
            wifi: self.wifi.as_ref(),
            video: self.video.as_ref(),
            red: self.red.as_ref(),
            energia: self.politica.as_ref(),
            disco: self.disco.as_ref(),
            sonido: self.sonido.as_ref(),
            bluetooth: self.bluetooth.as_ref(),
            entrada: self.entrada.as_ref(),
            impresion: self.impresion.as_ref(),
            buses: self.buses.as_ref(),
            camara: self.camara.as_ref(),
            integracion: self.integracion.as_ref(),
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
/// reparte los aparatos, el catálogo dice qué controlador le toca a cada uno (y
/// lee de los discos y del USB en cuanto los hay), `hibernar` escribe por el disco y `usb` y `wifi` ponen
/// sus interfaces en `red`, y `entrada` recibe de `usb` teclas y ratón.
pub fn encender(ctx: &Ctx, inicio: &Inicio) -> Encendidos {
    contar_volcado(inicio);
    let programas = inicio.programas_con_indice();
    let mut e = Encendidos {
        politica: dado("política de energía", politica_energia::encender(ctx, programas)),
        _administrador: None,
        _catalogo: None,
        _manejadores: None,
        disco: None,
        _hibernar: None,
        red: None,
        _depuracion_red: None,
        usb: None,
        wifi: None,
        video: None,
        sonido: None,
        bluetooth: None,
        entrada: None,
        impresion: None,
        buses: None,
        camara: None,
        integracion: None,
    };
    let Some(admin) = dado("administrador de aparatos", administrador::encender(ctx, programas)) else { return e };
    let cat = dado("catálogo de controladores", catalogo::encender(ctx, inicio));
    if let Some(mut m) = dado("reparto de los manejadores", manejadores::Manejadores::repartir(&admin, cat.as_ref().map(|c| c.cliente()))) {
        e.disco = dado("disco", disco::encender(ctx, programas, &admin, &mut m));
        if let Some(c) = &cat {
            dado("los discos para el catálogo", c.con_disco(e.disco.as_ref()));
        }
        if let Some(d) = &e.disco {
            e._hibernar = dado("hibernar", hibernar::encender(ctx, programas, d, &m, e.politica.as_ref()));
        }
        e.red = dado("red", red::encender(ctx, programas, Some(&admin), &mut m));
        dado("la red para los demás manejadores", red::para_los_demas(e.red.as_ref(), &mut m));
        if let Some(r) = e.red.as_ref().filter(|_| inicio.con_depuracion_red()) {
            e._depuracion_red = dado("depuración por red", depuracion_red::encender(ctx, programas, r));
        }
        e.usb = dado("usb", usb::encender(ctx, programas, Some(&admin), e.red.as_ref(), &mut m));
        if let Some(c) = &cat {
            dado("el USB para el catálogo", c.con_usb(e.usb.as_ref()));
        }
        // Después de `usb`, de quien es cliente: junta todo teclado y puntero.
        e.entrada = dado("entrada", entrada::encender(ctx, programas, Some(&admin), e.usb.as_ref(), &mut m));
        // Con el USB el catálogo ya tiene todos los sitios donde puede estar su módulo.
        e.wifi = dado("wifi", wifi::encender(ctx, programas, Some(&admin), e.red.as_ref(), &mut m));
        e.video = dado("video", video::encender(ctx, programas, &admin, &mut m));
        e.sonido = dado("sonido", sonido::encender(ctx, programas, &admin, &mut m));
        let m = en_caliente::empezar(ctx, programas, &admin, m);
        e.impresion = dado("impresión", en_caliente::a_pedido(ctx, programas, &admin, &m, recibe::IMPRESION));
        e.buses = dado("buses", en_caliente::a_pedido(ctx, programas, &admin, &m, recibe::BUSES));
        e.camara = dado("cámaras", en_caliente::a_pedido(ctx, programas, &admin, &m, recibe::CAMARA));
        if entorno::integracion::hay_anfitrion() {
            e.integracion = dado("integración", en_caliente::a_pedido(ctx, programas, &admin, &m, recibe::INTEGRACION));
        }
        e._manejadores = Some(m);
    }
    e.bluetooth = dado("bluetooth", bluetooth::encender(ctx, programas, &admin, cat.as_ref()));
    e._catalogo = cat;
    e._administrador = Some(admin);
    e
}
