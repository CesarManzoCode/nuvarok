//! Llamadas de los aparatos que solo describe ACPI y del reposo activo.
//!
//! Enumerar y abrir piden un recurso con la parte `Acpi`; lo demás obra sobre
//! el aparato abierto y pide los derechos de su manija.

use alloc::sync::Arc;

use comun::aparatos_acpi::{
    MAX_RESULTADO, MAX_RUTA, PLAZO_EVALUAR_MAXIMO_NS, PLAZO_EVALUAR_NS, PedidoEvaluar, clase_recurso, operacion_puerto,
    orden,
};
use comun::llamadas::{Error, TipoRecurso, derechos};

use super::aparatos::{entregar_interrupcion, leer_argumentos, manija};
use super::objetos::{agregar_manija, con_manijas, proceso_actual};
use super::usuario::{self, MAX_BLOQUE};
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::aparatos::AparatoAcpi;
use crate::aparatos::acpi::{self, energia, gpio};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::registros::{entrada_puerto_8, salida_puerto_8};
use crate::objetos::{Objeto, Puerto, recurso};

/// Largo máximo del nombre de un método relativo a su aparato.
const MAX_NOMBRE: usize = MAX_RUTA;

fn aparato(valor: u64, pedidos: u32) -> Result<Arc<AparatoAcpi>, Error> {
    let m = manija(valor)?;
    con_manijas(|t| t.obtener_como::<AparatoAcpi>(m, pedidos))
}

fn puerto(valor: u64) -> Result<Arc<Puerto>, Error> {
    let m = manija(valor)?;
    con_manijas(|t| t.obtener_como::<Puerto>(m, derechos::ESCRIBIR))
}

/// `AcpiAparatoInfo(recurso, indice, *InfoAparatoAcpi) -> 0; rdx = cantidad`.
pub fn acpi_aparato_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, indice, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    let indice = usize::try_from(indice).map_err(|_| Error::NoEncontrado)?;
    let (info, cantidad) = acpi::info(indice)?;
    usuario::escribir(destino, &info)?;
    Ok(Salida::dos(0, cantidad as u64))
}

/// `AcpiAparatoAbrir(recurso, *ruta, largo) -> manija`.
pub fn acpi_aparato_abrir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, ruta, largo, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    let largo = a_largo(largo)?;
    if largo == 0 || largo > MAX_RUTA {
        return Err(Error::ArgumentoInvalido);
    }
    let ruta = usuario::leer_texto(ruta, largo)?;
    let abierto = acpi::abrir(&ruta, &proceso_actual()?)?;
    // Si no hay lugar para la manija, soltar el objeto deshace la entrega.
    Ok(Salida::uno(u64::from(agregar_manija(abierto)?)))
}

/// `AcpiAparatoEvaluar(aparato, *PedidoEvaluar) -> bytes`.
pub fn acpi_aparato_evaluar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, pedido, ..] = argumentos(marco);
    let aparato = aparato(a, derechos::ESCRIBIR)?;
    let p: PedidoEvaluar = usuario::leer(pedido)?;
    let largo_nombre = a_largo(p.largo_nombre)?;
    if largo_nombre == 0 || largo_nombre > MAX_NOMBRE {
        return Err(Error::ArgumentoInvalido);
    }
    let nombre = usuario::leer_texto(p.nombre, largo_nombre)?;
    // La manija da derecho a lo del aparato, no al resto del espacio de nombres.
    if nombre.contains(['\\', '^']) {
        return Err(Error::SinDerechos);
    }
    let argumentos_acpi = if p.argumentos == 0 { alloc::vec![0u8; 4] } else { leer_argumentos(p.argumentos)? };
    let plazo = if p.plazo_ns == 0 { PLAZO_EVALUAR_NS } else { p.plazo_ns.min(PLAZO_EVALUAR_MAXIMO_NS) };
    let resultado = aparato.evaluar(&nombre, &argumentos_acpi, plazo)?;
    if resultado.len() > MAX_RESULTADO {
        return Err(Error::FueraDeRango);
    }
    if a_largo(p.largo_resultado)? < resultado.len() {
        marco.rdx = resultado.len() as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(p.resultado, &resultado)?;
    Ok(Salida::uno(resultado.len() as u64))
}

/// `AcpiAparatoRecurso(aparato, clase, indice, *buf, largo)` (ver `clase_recurso`).
pub fn acpi_aparato_recurso(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, clase, indice, destino, largo, ..] = argumentos(marco);
    let clase = a_u32(clase)?;
    let pedidos = if clase == clase_recurso::PLANTILLA { derechos::LEER } else { derechos::MAPEAR };
    let aparato = aparato(a, pedidos)?;
    let indice = usize::try_from(indice).map_err(|_| Error::NoEncontrado)?;
    match clase {
        clase_recurso::PLANTILLA => {
            let plantilla = aparato.plantilla()?;
            if a_largo(largo)? < plantilla.len() {
                marco.rdx = plantilla.len() as u64;
                return Err(Error::BuferChico);
            }
            usuario::escribir_bytes(destino, &plantilla)?;
            Ok(Salida::uno(plantilla.len() as u64))
        }
        clase_recurso::MEMORIA => {
            let (memoria, desplazamiento, largo) = aparato.memoria(indice)?;
            // El largo tiene 48 bits en la respuesta.
            if largo >> 48 != 0 {
                return Err(Error::FueraDeRango);
            }
            let m = agregar_manija(memoria)?;
            Ok(Salida::dos(u64::from(m), desplazamiento | (largo << 16)))
        }
        clase_recurso::PUERTOS => {
            let (inicio, cantidad) = aparato.puertos(indice, &proceso_actual()?)?;
            Ok(Salida::dos(u64::from(inicio), u64::from(cantidad)))
        }
        clase_recurso::INTERRUPCION => entregar_interrupcion(aparato.interrupcion(indice)?),
        clase_recurso::INTERRUPCION_GPIO => entregar_interrupcion(aparato.interrupcion_pin(indice)?),
        _ => Err(Error::ArgumentoInvalido),
    }
}

/// `AcpiAparatoOperar(aparato, orden, a, b, c)` (ver `orden`).
pub fn acpi_aparato_operar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, cual, a, b, c, ..] = argumentos(marco);
    let aparato = aparato(m, derechos::ESCRIBIR)?;
    match a_u32(cual)? {
        orden::ENERGIA => energia::cambiar(aparato.ruta(), a_u32(a)?)?,
        orden::ENERGIA_LEER => return Ok(Salida::uno(u64::from(energia::leer(aparato.ruta())))),
        orden::ASIGNAR => {
            let largo = a_largo(b)?;
            if largo == 0 || largo > MAX_BLOQUE {
                return Err(Error::ArgumentoInvalido);
            }
            aparato.asignar(usuario::leer_bytes(a, largo)?)?;
        }
        orden::DESACTIVAR => aparato.desactivar()?,
        orden::NOTIFICACIONES => {
            let oyente = if a == 0 { None } else { Some((puerto(a)?, b)) };
            aparato.fijar_oyente(oyente)?;
        }
        orden::DESPERTAR => aparato.despertar(a != 0)?,
        orden::GPIO_REGISTRAR => gpio::registrar(aparato.id_entrega(), aparato.ruta(), &puerto(a)?, b, a_u32(c)?)?,
        orden::GPIO_CAMBIO => {
            return match gpio::sacar_cambio(aparato.id_entrega())? {
                Some(cambio) => {
                    usuario::escribir(a, &cambio)?;
                    Ok(Salida::uno(1))
                }
                None => Ok(Salida::uno(0)),
            };
        }
        orden::GPIO_DISPARAR => gpio::disparar(aparato.id_entrega(), a_u32(a)?)?,
        orden::RELEER_RECURSOS => aparato.releer_recursos()?,
        orden::EXISTE => {
            let largo = a_largo(b)?;
            if largo == 0 || largo > MAX_NOMBRE {
                return Err(Error::ArgumentoInvalido);
            }
            let nombre = usuario::leer_texto(a, largo)?;
            let argumentos = crate::acpi::aml::argumentos_en(aparato.ruta(), &nombre);
            return Ok(Salida::uno(argumentos.map_or(0, |n| n as u64 + 1)));
        }
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `AcpiEspacioAtender(aparato, espacio) -> manija de canal`.
pub fn acpi_espacio_atender(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, espacio, ..] = argumentos(marco);
    let aparato = aparato(a, derechos::ADMINISTRAR)?;
    let espacio = u8::try_from(espacio).map_err(|_| Error::ArgumentoInvalido)?;
    let canal = aparato.atender_espacio(espacio)?;
    let copia: Arc<dyn Objeto> = canal.clone();
    match agregar_manija(copia) {
        Ok(m) => Ok(Salida::uno(u64::from(m))),
        Err(e) => {
            // El núcleo ve el par cerrado y deja de atender el espacio.
            canal.al_cerrar_ultima_manija();
            Err(e)
        }
    }
}

/// `AcpiEc(recurso, operacion, direccion, valor, mascara) -> byte`.
pub fn acpi_ec(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, operacion, direccion, valor, mascara, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    let byte = |v: u64| u8::try_from(v).map_err(|_| Error::ArgumentoInvalido);
    let antes = crate::acpi::embebido::operar(a_u32(operacion)?, byte(direccion)?, byte(valor)?, byte(mascara)?)?;
    Ok(Salida::uno(u64::from(antes)))
}

/// `AcpiPuertosConEc(recurso, puertos, *nombre, largo, *operaciones, cantidad)`.
pub fn acpi_puertos_con_ec(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, p, nombre, largo, operaciones, cantidad] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    recurso::exigir(manija(p)?, TipoRecurso::PuertosEs)?;
    let largo = a_largo(largo)?;
    let cantidad = a_largo(cantidad)?;
    // Un nombre del ACPI: hasta cuatro letras, sin salir del aparato.
    if largo == 0 || largo > 4 || cantidad > operacion_puerto::MAXIMO {
        return Err(Error::ArgumentoInvalido);
    }
    let nombre = usuario::leer_texto(nombre, largo)?;
    if !nombre.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
        return Err(Error::ArgumentoInvalido);
    }
    let mut lista = usuario::leer_bytes(operaciones, cantidad * operacion_puerto::BYTES)?;
    if lista.chunks_exact(operacion_puerto::BYTES).any(|o| o[2] > operacion_puerto::ESCRIBIR) {
        return Err(Error::ArgumentoInvalido);
    }
    let aparato = crate::acpi::embebido::ruta().ok_or(Error::NoEncontrado)?;
    let ruta = alloc::format!("{}.{}", aparato, nombre);
    let hecho = crate::acpi::aml::con_mutex_libre(&ruta, || {
        for o in lista.chunks_exact_mut(operacion_puerto::BYTES) {
            let puerto = u16::from_le_bytes([o[0], o[1]]);
            if o[2] == operacion_puerto::ESCRIBIR {
                // SEGURIDAD: quien llama tiene el recurso de los puertos.
                unsafe { salida_puerto_8(puerto, o[3]) };
            } else {
                // SEGURIDAD: igual.
                o[3] = unsafe { entrada_puerto_8(puerto) };
            }
        }
    })
    .map_err(Error::from)?;
    if hecho.is_none() {
        return Err(Error::Ocupado);
    }
    usuario::escribir_bytes(operaciones, &lista)?;
    Ok(Salida::NADA)
}

/// `EquipoSmbios(recurso, *buf, largo) -> bytes`.
pub fn equipo_smbios(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, destino, largo, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    let tabla = crate::smbios::tabla().ok_or(Error::NoEncontrado)?;
    if a_largo(largo)? < tabla.len() {
        marco.rdx = tabla.len() as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(destino, tabla)?;
    Ok(Salida::uno(tabla.len() as u64))
}

/// `AcpiReposoInfo(recurso, *InfoReposoActivo) -> 0`.
pub fn acpi_reposo_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Energia)?;
    usuario::escribir(destino, &crate::energia::reposo_activo::info())?;
    Ok(Salida::NADA)
}
