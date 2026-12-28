//! Atiende las operaciones que llegan sobre un sistema de archivos propio.

use alloc::vec::Vec;

use biblioteca as nv;
use comun::archivos::{ErrorArchivos, NodoNuevo, Permisos, SistemaArchivos};
use nv::interfaz::PLAZO_INFINITO;
use nv::{Canal, Error, eprintln};

use crate::traza::{Escritor, Lector, a_tipo, de_error, de_tipo, roto};
use crate::{TROZO, operacion};

/// Cuántas entradas de directorio caben en una respuesta.
const MAX_ENTRADAS: u32 = 96;

/// Atiende `canal` hasta que quien lo usa lo cierra.
pub fn servir(canal: &Canal, sistema: &mut dyn SistemaArchivos) {
    loop {
        let peticion = match canal.esperar_peticion(PLAZO_INFINITO) {
            Ok(p) => p,
            Err(Error::Interrumpido | Error::FormatoInvalido) => continue,
            Err(Error::ParCerrado) => return,
            Err(e) => {
                eprintln!("carpeta compartida: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                return;
            }
        };
        let respuesta = match atender(sistema, &mut Lector(&peticion.datos)) {
            Ok(r) => {
                let mut bytes = Vec::with_capacity(4 + r.0.len());
                bytes.extend_from_slice(&0u32.to_le_bytes());
                bytes.extend_from_slice(&r.0);
                bytes
            }
            Err(e) => {
                let (codigo, numero) = de_error(e);
                let mut r = Escritor::default();
                r.u32(codigo).u64(numero);
                r.0
            }
        };
        if canal.responder(peticion.id, &respuesta) == Err(Error::ParCerrado) {
            return;
        }
    }
}

fn atender(s: &mut dyn SistemaArchivos, p: &mut Lector<'_>) -> Result<Escritor, ErrorArchivos> {
    let mut r = Escritor::default();
    match p.u32()? {
        operacion::PRESENTAR => {
            r.u64(s.raiz()).u32(s.capacidades().0).u8(u8::from(s.solo_lectura()));
        }
        operacion::VOLUMEN => {
            let v = s.info_volumen()?;
            r.u32(v.tamano_bloque).u64(v.bloques_totales).u64(v.bloques_libres).u64(v.bloques_disponibles);
            r.u64(v.nodos_totales).u64(v.nodos_libres).u32(v.nombre_maximo).u64(v.tamano_maximo_archivo);
        }
        operacion::VACIAR => s.vaciar()?,
        operacion::ASEGURAR => s.asegurar(p.u64()?)?,
        operacion::BUSCAR => {
            let directorio = p.u64()?;
            r.u64(s.buscar(directorio, p.bytes()?)?);
        }
        operacion::ATRIBUTOS => {
            r.atributos(&s.atributos(p.u64()?)?);
        }
        operacion::LEER_SIMBOLICO => {
            let nodo = p.u64()?;
            let mut destino = alloc::vec![0u8; comun::archivos::MAX_ENLACE_SIMBOLICO];
            let largo = s.leer_simbolico(nodo, &mut destino)?;
            destino.truncate(largo);
            r.bytes(&destino);
        }
        operacion::LEER_DIRECTORIO => {
            let (directorio, posicion) = (p.u64()?, p.u64()?);
            let tope = p.u32()?.min(MAX_ENTRADAS);
            let mut entradas = Escritor::default();
            let mut cuantas = 0;
            let lectura = s.leer_directorio(directorio, posicion, &mut |e| {
                if cuantas >= tope || entradas.0.len() + e.nombre.len() > TROZO {
                    return false;
                }
                entradas.u64(e.nodo).u8(de_tipo(e.tipo)).bytes(e.nombre);
                cuantas += 1;
                true
            })?;
            r.u64(lectura.siguiente).u8(u8::from(lectura.termino)).u32(cuantas);
            r.0.append(&mut entradas.0);
        }
        operacion::LEER => {
            let (nodo, posicion) = (p.u64()?, p.u64()?);
            let mut destino = alloc::vec![0u8; (p.u32()? as usize).min(TROZO)];
            let leidos = s.leer(nodo, posicion, &mut destino)?;
            destino.truncate(leidos);
            r.bytes(&destino);
        }
        operacion::ESCRIBIR => {
            let (nodo, posicion) = (p.u64()?, p.u64()?);
            r.u32(s.escribir(nodo, posicion, p.bytes()?)? as u32);
        }
        operacion::TRUNCAR => {
            let nodo = p.u64()?;
            s.truncar(nodo, p.u64()?)?;
        }
        operacion::CAMBIAR => {
            let nodo = p.u64()?;
            let cambios = p.cambios()?;
            r.atributos(&s.cambiar_atributos(nodo, &cambios)?);
        }
        operacion::CREAR => {
            let directorio = p.u64()?;
            let tipo = a_tipo(p.u8()?)?;
            let permisos = Permisos::desde_bits(p.u16()?);
            let (dueno, grupo) = (p.u32()?, p.u32()?);
            let nuevo = NodoNuevo { tipo, permisos, dueno, grupo, aparato: None };
            r.u64(s.crear(directorio, p.bytes()?, &nuevo)?);
        }
        operacion::CREAR_SIMBOLICO => {
            let directorio = p.u64()?;
            let (dueno, grupo) = (p.u32()?, p.u32()?);
            let nombre = p.bytes()?;
            r.u64(s.crear_simbolico(directorio, nombre, p.bytes()?, dueno, grupo)?);
        }
        operacion::ENLAZAR => {
            let (directorio, nodo) = (p.u64()?, p.u64()?);
            s.enlazar(directorio, p.bytes()?, nodo)?;
        }
        operacion::DESENLAZAR => {
            let directorio = p.u64()?;
            r.desenlace(s.desenlazar(directorio, p.bytes()?)?);
        }
        operacion::QUITAR_DIRECTORIO => {
            let directorio = p.u64()?;
            r.desenlace(s.quitar_directorio(directorio, p.bytes()?)?);
        }
        operacion::RENOMBRAR => {
            let (origen, destino) = (p.u64()?, p.u64()?);
            let nombre = p.bytes()?;
            match s.renombrar(origen, nombre, destino, p.bytes()?)? {
                Some(d) => r.u8(1).desenlace(d),
                None => r.u8(0),
            };
        }
        operacion::LIBERAR => s.liberar(p.u64()?)?,
        _ => return Err(roto()),
    }
    Ok(r)
}
