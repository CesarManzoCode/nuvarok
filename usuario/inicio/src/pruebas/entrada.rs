//! Servicio de entrada: se lanza después de `usb` (es su cliente) desde el
//! paquete de arranque, como programa propio o en un `anfitrion` (ver
//! `manejadores`), con una conexión al administrador de aparatos. La prueba
//! pide su informe y la lista de aparatos; no espera que nadie toque nada.

use alloc::format;
use alloc::string::String;

use ::entrada::{Cliente, NOMBRE_CANAL};
use nv::Canal;
use nv::entrada::ProgramaInicial;

use biblioteca as nv;

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use super::usb::Prueba as PruebaUsb;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice};

/// Lanza el servicio sin probarlo.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    usb: Option<&PruebaUsb>,
    manejadores: &mut Manejadores,
) -> Result<Cliente, Falla> {
    let mut lanzamiento = None;
    lanzar_servicio(ctx, programas, administrador, usb, manejadores, &mut lanzamiento)?;
    lanzamiento.ok_or_else(|| Falla::texto("no quedó lanzado"))
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    usb: Option<&PruebaUsb>,
    manejadores: &mut Manejadores,
) -> Option<Cliente> {
    informe.seccion("entrada (teclados, punteros, táctiles y mandos)");
    let mut lanzamiento: Option<Cliente> = None;
    informe.probar("Lanzar el servicio de entrada", || {
        lanzar_servicio(ctx, programas, administrador, usb, manejadores, &mut lanzamiento)
    });
    let cliente = lanzamiento?;
    informe.probar_con("Controladores y aparatos de entrada (INFORME)", |detalle| {
        let texto = cliente.informe().en("entrada: INFORME")?;
        for linea in texto.lines() {
            detalle.push(String::from(linea));
        }
        let aparatos = cliente.listar().en("entrada: LISTAR")?;
        Ok(dice("pidió el informe y la lista", format!("{} aparatos de entrada", aparatos.len())))
    });
    Some(cliente)
}

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    usb: Option<&PruebaUsb>,
    manejadores: &mut Manejadores,
    salida: &mut Option<Cliente>,
) -> R {
    let administrador = administrador
        .ok_or_else(|| Falla::texto("el administrador de aparatos no está corriendo: el servicio de entrada le pide sus controladores a él"))?;
    // Sin `usb` corre igual, con sus propios aparatos.
    let mut conectar_usb = || -> Result<Option<Canal>, Falla> {
        match usb {
            Some(u) => Ok(Some(u.cliente().conectar_canal().en("usb: CONECTAR")?)),
            None => Ok(None),
        }
    };
    let entregado = manejadores.tomar_con_servicio(ctx, programas, Some(administrador), NOMBRE_CANAL, &mut conectar_usb)?;
    *salida = Some(Cliente::nuevo(entregado.canal));
    Ok(dice(entregado.que, entregado.medido))
}
