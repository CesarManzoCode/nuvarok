//! Lo que piden los clientes por sus canales.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer};
use biblioteca as nv;
use controlador::Fallo;
use controlador::familias::entrada::Vibracion;
use nv::Error;
use nv::canal::{Buzon, ManijaRecibida, Peticion};
use nv::interfaz::TipoObjeto;
use nv::Canal;
use usb::Respuesta;

use crate::recuerdo::{ajuste_de, cumplir};
use crate::red::{EfectoRed, Orden, VibracionRed};
use crate::servicio::{Servicio, Suscriptor, descripcion};
use crate::{MAX_APARATOS_RESPUESTA, MAX_TEXTO, SIN_RANURA, operacion};

/// Suscriptores de cada vista.
const MAX_SUSCRIPTORES: usize = 64;

fn canal_recibido(manijas: Vec<ManijaRecibida>) -> Result<Canal, Error> {
    let recibida = manijas.into_iter().next().ok_or(Error::ArgumentoInvalido)?;
    if recibida.tipo != Some(TipoObjeto::Canal) {
        return Err(Error::TipoIncorrecto);
    }
    Ok(Canal::desde_manija(recibida.manija))
}

/// Lo que contesta una petición: lo de la cabecera y lo que le sigue.
#[derive(Default)]
struct Contesta {
    total: u32,
    cantidad: u32,
    cuerpo: Vec<u8>,
}

impl Servicio {
    /// Un canal de cliente tiene algo que leer, o se cerró.
    pub fn atender_conexion(&mut self, clave: u64) {
        for _ in 0..64 {
            let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            match self.conexiones[i].canal.leer_peticion() {
                Ok(p) => self.peticion(clave, p),
                Err(Error::DebeEsperar) => return,
                Err(_) => return self.soltar_conexion(clave),
            }
        }
    }

    fn peticion(&mut self, clave: u64, p: Peticion) {
        let id = p.id;
        let (estado, contesta) = match self.hacer(p) {
            Ok(c) => (0, c),
            Err((error, texto)) => (-(error as i32), Contesta { cuerpo: texto.into_bytes(), ..Contesta::default() }),
        };
        let r = Respuesta {
            estado,
            total: contesta.total,
            cantidad: contesta.cantidad,
            generacion: self.generacion,
            ..Respuesta::default()
        };
        let mut bytes = Vec::from(bytes_de(&r));
        bytes.extend_from_slice(&contesta.cuerpo);
        if let Some(c) = self.conexiones.iter().find(|c| c.clave == clave) {
            // Si ya se fue, su canal lo dirá.
            let _ = c.canal.responder(id, &bytes);
        }
    }

    fn hacer(&mut self, p: Peticion) -> Result<Contesta, (Error, String)> {
        let seco = |e: Error| (e, String::new());
        let primera: [u8; 4] = p.datos.first_chunk::<4>().copied().ok_or_else(|| seco(Error::FormatoInvalido))?;
        let que = u32::from_le_bytes(primera);
        // Las dos de `usb`, con su cabecera.
        if que == usb::operacion::SUSCRIBIR {
            let peticion = leer::<usb::Peticion>(&p.datos).map_err(seco)?;
            if !self.basica_completa() {
                return Err((Error::NoSoportado, String::from("sin los avisos de usb: pídalos a usb")));
            }
            let canal = canal_recibido(p.manijas).map_err(seco)?;
            if self.basicos.len() >= MAX_SUSCRIPTORES {
                return Err(seco(Error::SinRecursos));
            }
            self.basicos.push(Suscriptor { buzon: Buzon::nuevo(canal), mascara: peticion.mascara });
            return Ok(Contesta::default());
        }
        // También la pide `usb::Cliente`, con su cabecera, más corta que la propia.
        if que == usb::operacion::CONECTAR {
            let canal = canal_recibido(p.manijas).map_err(seco)?;
            self.agregar_conexion(canal).map_err(seco)?;
            return Ok(Contesta::default());
        }
        let orden = leer::<Orden>(&p.datos).map_err(seco)?;
        let cuerpo = p.datos.get(size_of::<Orden>()..).unwrap_or_default();
        match que {
            operacion::SUCESOS => {
                let canal = canal_recibido(p.manijas).map_err(seco)?;
                if self.completos.len() >= MAX_SUSCRIPTORES {
                    return Err(seco(Error::SinRecursos));
                }
                self.completos.push(Suscriptor { buzon: Buzon::nuevo(canal), mascara: orden.mascara });
                Ok(Contesta::default())
            }
            operacion::LISTAR => {
                let parte: Vec<u8> = self
                    .aparatos
                    .iter()
                    .skip(orden.desde as usize)
                    .take(MAX_APARATOS_RESPUESTA)
                    .flat_map(|a| Vec::from(bytes_de(&descripcion(a))))
                    .collect();
                let cantidad = self.aparatos.len().saturating_sub(orden.desde as usize).min(MAX_APARATOS_RESPUESTA);
                Ok(Contesta { total: self.aparatos.len() as u32, cantidad: cantidad as u32, cuerpo: parte })
            }
            operacion::VIBRAR => {
                let v = Vibracion::from(&leer::<VibracionRed>(cuerpo).map_err(seco)?);
                self.al_controlador(orden.aparato, |c, local| c.vibrar(local, &v))
            }
            operacion::CARGAR_EFECTO => {
                let efecto = leer::<EfectoRed>(cuerpo).map_err(seco)?.efecto().ok_or_else(|| seco(Error::ArgumentoInvalido))?;
                let ranura = match orden.valor {
                    SIN_RANURA => None,
                    v => Some(u16::try_from(v).map_err(|_| seco(Error::ArgumentoInvalido))?),
                };
                let mut dada = 0;
                self.al_controlador(orden.aparato, |c, local| c.cargar_efecto(local, &efecto, ranura).map(|r| dada = r))?;
                Ok(Contesta { total: u32::from(dada), ..Contesta::default() })
            }
            operacion::REPRODUCIR_EFECTO => {
                let ranura = orden.valor.min(u32::from(u16::MAX)) as u16;
                let veces = orden.extra.min(255) as u8;
                self.al_controlador(orden.aparato, |c, local| c.reproducir_efecto(local, ranura, veces))
            }
            operacion::BORRAR_EFECTO => {
                let ranura = orden.valor.min(u32::from(u16::MAX)) as u16;
                self.al_controlador(orden.aparato, |c, local| c.borrar_efecto(local, ranura))
            }
            operacion::GANANCIA => {
                let ganancia = orden.valor.min(u32::from(u16::MAX));
                self.fijar_y_recordar(orden.aparato, que, 0, ganancia)
            }
            operacion::LUCES => {
                let luces = orden.valor;
                // Los teclados que maneja `usb` se encienden por ella.
                if let Some(id) = self.aparato_de_usb(orden.aparato) {
                    self.luces_de_usb(id, luces).map_err(|e| (e, String::from("usb no encendió las luces")))?;
                    return Ok(Contesta::default());
                }
                self.al_controlador(orden.aparato, |c, local| c.fijar_luces(local, luces))
            }
            operacion::COLOR => {
                let zona = u8::try_from(orden.valor).map_err(|_| seco(Error::ArgumentoInvalido))?;
                self.fijar_y_recordar(orden.aparato, que, u32::from(zona), orden.extra & 0x00ff_ffff)
            }
            operacion::ZONAS_DE_COLOR => {
                let mut zonas = Vec::new();
                self.al_controlador(orden.aparato, |c, local| {
                    zonas = c.zonas_de_color(local);
                    Ok(())
                })?;
                Ok(Contesta { total: zonas.len() as u32, cuerpo: zonas.join("\n").into_bytes(), ..Contesta::default() })
            }
            operacion::AJUSTAR => {
                let valor = orden.extra.min(u32::from(u16::MAX));
                if ajuste_de(orden.valor, valor).is_none() {
                    return Err(seco(Error::ArgumentoInvalido));
                }
                self.fijar_y_recordar(orden.aparato, que, orden.valor, valor)
            }
            operacion::DESPERTAR => self.fijar_y_recordar(orden.aparato, que, 0, u32::from(orden.valor != 0)),
            operacion::ALMACEN => {
                let canal = canal_recibido(p.manijas).map_err(seco)?;
                self.usar_almacen(canal)?;
                Ok(Contesta::default())
            }
            operacion::CONFIGURAR => {
                let texto = core::str::from_utf8(cuerpo).map_err(|_| seco(Error::FormatoInvalido))?;
                self.config.fijar(texto).map_err(|t| (Error::ArgumentoInvalido, t))?;
                if texto.trim_start().starts_with("volante.") {
                    self.girar_volantes();
                }
                self.recordar_config(texto);
                Ok(Contesta::default())
            }
            operacion::CONFIGURACION => Ok(Contesta { cuerpo: self.config.texto().into_bytes(), ..Contesta::default() }),
            operacion::INFORME => {
                let mut texto = self.informe();
                let mut fin = texto.len().min(MAX_TEXTO);
                while !texto.is_char_boundary(fin) {
                    fin -= 1;
                }
                texto.truncate(fin);
                Ok(Contesta { cuerpo: texto.into_bytes(), ..Contesta::default() })
            }
            otra => Err((Error::NoSoportado, format!("operación {}", otra))),
        }
    }

    /// Una orden a un aparato que, si la acepta, se le repone al volver.
    fn fijar_y_recordar(&mut self, aparato: u32, que: u32, cual: u32, valor: u32) -> Result<Contesta, (Error, String)> {
        let hecho = self.al_controlador(aparato, |c, local| cumplir(c, local, que, cual, valor))?;
        self.recordar_de_aparato(aparato, que, cual, valor);
        Ok(hecho)
    }

    /// Lo que solo puede hacer el controlador del aparato.
    fn al_controlador(
        &mut self,
        aparato: u32,
        hacer: impl FnOnce(&mut dyn controlador::familias::entrada::ControladorEntrada, u16) -> Result<(), Fallo>,
    ) -> Result<Contesta, (Error, String)> {
        // Los de `usb` no tienen controlador aquí.
        let Some((c, local)) = self.controlador_de(aparato) else {
            return Err((Error::NoSoportado, String::from("ese aparato no admite órdenes")));
        };
        match hacer(&mut ***c, local) {
            Ok(()) => Ok(Contesta::default()),
            Err(f) => {
                self.anotar(format!("aparato {}: {}", aparato, f));
                Err((f.error(), f.texto))
            }
        }
    }
}
