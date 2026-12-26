//! Wi-Fi en modo usuario: lanza el servicio `wifi` del paquete de arranque (como
//! programa propio o dentro del `anfitrion`; ver `manejadores`), con una conexión
//! con `red`, y lo ejercita por su canal: tarjetas, redes a la vista, redes
//! guardadas y rechazos. Sin tarjeta el servicio corre igual y se prueba lo que no
//! la necesita.
//!
//! No se conecta a ninguna red ni escribe en ningún disco: lo que guarda vive en la
//! memoria del servicio y se olvida al terminar la sección.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Canal;
use nv::entrada::ProgramaInicial;
use nv::tiempo::{Duracion, Instante};
use red::cliente::texto_mac;
use wifi::protocolo::{Clase, Perfil, Tarjeta, aviso};
use wifi::{Cliente, NOMBRE_CANAL};

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use super::red::Prueba as PruebaRed;
use crate::apoyo::plazo_ms;
use crate::ctx::Ctx;
use crate::informe::{Falla, Informe, R, dice, exigir};

/// Lo que se espera a que arranque el firmware de las tarjetas.
const ESPERA_TARJETAS: Duracion = Duracion::desde_s(10);
/// Lo que se espera a que termine una búsqueda.
const ESPERA_BUSQUEDA_MS: u64 = 15_000;

/// Lo que queda vivo de esta sección.
pub struct Prueba {
    cliente: Cliente,
}

impl Prueba {
    pub fn cliente(&self) -> &Cliente {
        &self.cliente
    }
}

/// Un fallo del servicio, con lo que se le pedía.
fn w<T>(r: entorno::llamar::R<T>, que: &str) -> Result<T, Falla> {
    r.map_err(|f| Falla::texto(format!("wifi: {}: {}", que, f)))
}

/// Lanza el servicio sin probarlo.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    red: Option<&PruebaRed>,
    manejadores: &mut Manejadores,
) -> Result<Prueba, Falla> {
    let mut lanzamiento = None;
    lanzar_servicio(ctx, programas, administrador, red, manejadores, &mut lanzamiento)?;
    lanzamiento.map(|cliente| Prueba { cliente }).ok_or_else(|| Falla::texto("no quedó lanzado"))
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    red: Option<&PruebaRed>,
    manejadores: &mut Manejadores,
) -> Option<Prueba> {
    informe.seccion("Wi-Fi (servicio en modo usuario)");
    let mut lanzamiento = None;
    informe.probar("Lanzar el servicio wifi", || lanzar_servicio(ctx, programas, administrador, red, manejadores, &mut lanzamiento));
    let prueba = Prueba { cliente: lanzamiento? };
    let mut lista = Vec::new();
    informe.probar_con("Tarjetas Wi-Fi (TARJETAS, DETALLE)", |detalle| tarjetas(&prueba.cliente, &mut lista, detalle));
    informe.probar("Redes guardadas: guardar, prioridad y olvidar, sin enseñar la contraseña", || guardadas(&prueba.cliente));
    informe.probar("Rechazos: tarjeta que no está, contraseña corta y país desconocido", || rechazos(&prueba.cliente));
    for t in lista.iter().filter(|t| t.lista && t.encendida) {
        informe.probar_con("Redes a la vista (SUSCRIBIR, BUSCAR, REDES)", |detalle| redes(&prueba.cliente, t, detalle));
    }
    Some(prueba)
}

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    red: Option<&PruebaRed>,
    manejadores: &mut Manejadores,
    salida: &mut Option<Cliente>,
) -> R {
    let mut conectar_red = || -> Result<Option<Canal>, Falla> { red.map(PruebaRed::conectar_canal).transpose() };
    let entregado = manejadores.tomar_con_servicio(ctx, programas, administrador, NOMBRE_CANAL, &mut conectar_red)?;
    *salida = Some(Cliente::nuevo(entregado.canal));
    Ok(dice(entregado.que, entregado.medido))
}

fn tarjetas(c: &Cliente, lista: &mut Vec<Tarjeta>, detalle: &mut Vec<String>) -> R {
    let inicio = Instante::ahora();
    // Un firmware tarda en arrancar.
    loop {
        *lista = w(c.tarjetas(), "TARJETAS")?;
        if lista.iter().all(|t| t.lista) || inicio.transcurrido() >= ESPERA_TARJETAS {
            break;
        }
        nv::hilo::dormir(Duracion::desde_ms(500));
    }
    for t in lista.iter() {
        detalle.push(format!(
            "{}: {} ({}), MAC {}, bandas {:#05b}, región {}, punto de acceso {}, monitor {}",
            t.nombre, t.chip, t.controlador, texto_mac(&t.mac), t.bandas, t.pais, t.punto_acceso, t.monitor
        ));
        if !t.fallo.is_empty() {
            detalle.push(format!("{}: {}", t.nombre, t.fallo));
        }
        for l in w(c.detalle(t.id), "DETALLE")?.lines() {
            detalle.push(format!("  {}", l));
        }
    }
    let malas: Vec<&str> = lista.iter().filter(|t| !t.lista).map(|t| t.nombre.as_str()).collect();
    exigir(malas.is_empty(), || format!("no arrancó el controlador de {}", malas.join(", ")))?;
    Ok(dice("pidió las tarjetas", if lista.is_empty() { String::from("ninguna en esta máquina; el servicio corre") } else { format!("{} en marcha", lista.len()) }))
}

fn guardadas(c: &Cliente) -> R {
    let antes = w(c.guardadas(), "GUARDADAS")?.len();
    let p = Perfil { ssid: b"nuvarok-prueba".to_vec(), clase: Clase::Personal, contrasena: b"una clave de prueba".to_vec(), ..Perfil::default() };
    w(c.guardar(&p), "GUARDAR")?;
    let de = |c: &Cliente| -> Result<Option<wifi::protocolo::Guardada>, Falla> {
        Ok(w(c.guardadas(), "GUARDADAS")?.into_iter().find(|g| g.perfil.ssid == p.ssid))
    };
    let g = de(c)?.ok_or_else(|| Falla::texto("la red guardada no está en la lista"))?;
    exigir(g.perfil.contrasena.is_empty(), || String::from("GUARDADAS enseñó la contraseña"))?;
    w(c.prioridad(g.id, 7, false), "PRIORIDAD")?;
    let otra = de(c)?.ok_or_else(|| Falla::texto("la red guardada desapareció al cambiar su prioridad"))?;
    exigir(otra.perfil.prioridad == 7 && !otra.perfil.automatica, || format!("la prioridad quedó en {}", otra.perfil.prioridad))?;
    w(c.olvidar(g.id), "OLVIDAR")?;
    let quedan = w(c.guardadas(), "GUARDADAS")?.len();
    exigir(quedan == antes, || format!("había {} redes guardadas y quedaron {}", antes, quedan))?;
    Ok(dice("guardó una red de mentira, le cambió la prioridad y la olvidó", "la contraseña no salió del servicio"))
}

fn rechazos(c: &Cliente) -> R {
    exigir(c.estado(u32::MAX).is_err(), || String::from("aceptó una tarjeta que no existe"))?;
    let corta = Perfil { ssid: b"nuvarok-prueba".to_vec(), clase: Clase::Personal, contrasena: b"corta".to_vec(), ..Perfil::default() };
    exigir(c.guardar(&corta).is_err(), || String::from("aceptó una contraseña de 5 letras"))?;
    exigir(c.pais("QQ").is_err(), || String::from("aceptó el país QQ, que no existe"))?;
    Ok(dice("pidió tres cosas imposibles", "las tres rechazadas"))
}

fn redes(c: &Cliente, t: &Tarjeta, detalle: &mut Vec<String>) -> R {
    let avisos = w(c.suscribir(), "SUSCRIBIR")?;
    w(c.buscar(t.id), "BUSCAR")?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(ESPERA_BUSQUEDA_MS));
    loop {
        let resta = limite.duracion_desde(Instante::ahora()).como_ms().max(1);
        match avisos.esperar(plazo_ms(resta)) {
            Ok(a) if a.tarjeta == t.id && a.tipo == aviso::REDES => break,
            Ok(_) => {}
            Err(e) => return Err(Falla::con_error("wifi: esperar el fin de la búsqueda", e)),
        }
    }
    let lista = w(c.redes(t.id), "REDES")?;
    for r in &lista {
        detalle.push(format!(
            "«{}» {} · {} dBm ({} %) · {} MHz, ancho {} · {} · {} puntos",
            String::from_utf8_lossy(&r.ssid),
            r.seguridad,
            r.senal,
            r.calidad,
            r.mhz,
            r.ancho,
            texto_mac(&r.bssid),
            r.puntos
        ));
    }
    Ok(dice(format!("buscó con {}", t.nombre), format!("{} redes a la vista", lista.len())))
}
