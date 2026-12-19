//! Llamadas de canales, puertos y eventos.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use comun::llamadas::{
    Error, LlamadaCanal, MAX_BYTES_MENSAJE, MAX_MANIJAS_MENSAJE, Manija, ManijaEnMensaje, Paquete, derechos, paquete,
};

use super::objetos::{agregar_manija, con_manijas, proceso_actual};
use super::usuario;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::objetos::puerto::MAX_LOTE;
use crate::objetos::{Canal, Evento, FalloLectura, ManijaEnVuelo, Mensaje, Objeto, ParEventos, Puerto, TablaManijas};

fn manija(valor: u64) -> Result<Manija, Error> {
    a_u32(valor).map_err(|_| Error::ManijaInvalida)
}

/// Agrega dos manijas, o ninguna.
fn agregar_par(a: Arc<dyn Objeto>, b: Arc<dyn Objeto>) -> Resultado {
    let primera = agregar_manija(a)?;
    match agregar_manija(b) {
        Ok(segunda) => Ok(Salida::dos(u64::from(primera), u64::from(segunda))),
        Err(error) => {
            let quitada = con_manijas(|tabla| tabla.quitar(primera));
            drop(quitada);
            Err(error)
        }
    }
}

/// `CanalCrear() -> manija; rdx = manija del otro extremo`.
pub fn canal_crear(_marco: &mut MarcoInterrupcion) -> Resultado {
    let (a, b) = Canal::crear_par()?;
    agregar_par(a, b)
}

/// Lee de usuario el mensaje a enviar y saca sus manijas de la tabla.
/// Devuelve la reserva en la cola del par, los bytes y las manijas en vuelo.
fn preparar_envio(
    canal: &Arc<Canal>,
    bytes_dir: u64,
    largo: usize,
    manijas_dir: u64,
    cantidad: usize,
) -> Result<(crate::objetos::ReservaEnvio, Vec<u8>, Vec<ManijaEnVuelo>), Error> {
    if largo > MAX_BYTES_MENSAJE || cantidad > MAX_MANIJAS_MENSAJE {
        return Err(Error::FueraDeRango);
    }
    let bytes = usuario::leer_bytes(bytes_dir, largo)?;
    let pedidas = usuario::leer_arreglo::<ManijaEnMensaje>(manijas_dir, cantidad)?;
    let proceso = proceso_actual()?;
    let reserva = canal.reservar_envio(largo, cantidad, Some(proceso.grupo().clone()))?;
    let en_vuelo = proceso.manijas().sacar_para_mensaje(&pedidas, &reserva.prohibidos())?;
    Ok((reserva, bytes, en_vuelo))
}

/// `CanalEscribir(canal, *bytes, largo, *ManijaEnMensaje, cantidad) -> 0`.
pub fn canal_escribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [canal, bytes_dir, largo, manijas_dir, cantidad, _] = argumentos(marco);
    let canal = con_manijas(|tabla| tabla.obtener_como::<Canal>(manija(canal)?, derechos::ESCRIBIR))?;
    let (reserva, bytes, en_vuelo) = preparar_envio(&canal, bytes_dir, a_largo(largo)?, manijas_dir, a_largo(cantidad)?)?;
    reserva.enviar(bytes, en_vuelo)?;
    Ok(Salida::NADA)
}

/// Pone las manijas de un mensaje en la tabla y escribe sus
/// `ManijaEnMensaje` en usuario. Si algo falla, las manijas vuelven al
/// mensaje y la tabla queda como estaba.
fn entregar_manijas(tabla: &TablaManijas, mensaje: &mut Mensaje, destino: u64) -> Result<usize, Error> {
    let cantidad = mensaje.cantidad_manijas();
    if cantidad == 0 {
        return Ok(0);
    }
    // Todo lo que pide memoria se reserva antes de tocar la tabla.
    let mut salida: Vec<ManijaEnMensaje> = Vec::new();
    salida.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    let mut numeros: Vec<Manija> = Vec::new();
    numeros.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    let mut deshacer: Vec<ManijaEnVuelo> = Vec::new();
    deshacer.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;

    let en_vuelo = mensaje.tomar_manijas();
    let puestas = match tabla.poner_en_vuelo(en_vuelo) {
        Ok(puestas) => puestas,
        Err((error, en_vuelo)) => {
            mensaje.devolver_manijas(en_vuelo);
            return Err(error);
        }
    };
    for (numero, info) in &puestas {
        numeros.push(*numero);
        salida.push(ManijaEnMensaje { manija: *numero, operacion: 0, derechos: info.derechos, tipo: info.tipo });
    }
    if let Err(error) = usuario::escribir_arreglo(destino, &salida) {
        tabla.retirar_en_vuelo(&numeros, &mut deshacer);
        mensaje.devolver_manijas(deshacer);
        return Err(error);
    }
    Ok(cantidad)
}

/// `CanalLeer(canal, *bytes, capacidad, *ManijaEnMensaje, capacidad_manijas) -> bytes; rdx = manijas`.
pub fn canal_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [canal, bytes_dir, capacidad, manijas_dir, capacidad_manijas, _] = argumentos(marco);
    let canal = con_manijas(|tabla| tabla.obtener_como::<Canal>(manija(canal)?, derechos::LEER))?;
    let proceso = proceso_actual()?;
    let mut lectura = match canal.leer(a_largo(capacidad)?, a_largo(capacidad_manijas)?) {
        Ok(lectura) => lectura,
        Err(FalloLectura::BuferChico { bytes, manijas }) => {
            marco.rdx = ((manijas as u64) << 32) | bytes as u64;
            return Err(Error::BuferChico);
        }
        Err(FalloLectura::Error(error)) => return Err(error),
    };
    // Si algo falla, soltar `lectura` devuelve el mensaje al frente de la cola.
    usuario::escribir_bytes(bytes_dir, lectura.mensaje().bytes())?;
    let largo = lectura.mensaje().bytes().len();
    let manijas = entregar_manijas(proceso.manijas(), lectura.mensaje_mut(), manijas_dir)?;
    drop(lectura.confirmar());
    Ok(Salida::dos(largo as u64, manijas as u64))
}

/// `CanalLlamar(canal, *LlamadaCanal, plazo) -> bytes; rdx = manijas`.
pub fn canal_llamar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [canal, argumentos_dir, plazo, ..] = argumentos(marco);
    let canal =
        con_manijas(|tabla| tabla.obtener_como::<Canal>(manija(canal)?, derechos::LEER | derechos::ESCRIBIR))?;
    let pedido: LlamadaCanal = usuario::leer(argumentos_dir)?;
    if pedido.largo_envio < 4 {
        return Err(Error::ArgumentoInvalido);
    }
    let (reserva, bytes, en_vuelo) = preparar_envio(
        &canal,
        pedido.bytes_envio,
        pedido.largo_envio as usize,
        pedido.manijas_envio,
        pedido.cantidad_manijas_envio as usize,
    )?;
    let mut respuesta = reserva.llamar(bytes, en_vuelo, plazo as i64)?;
    let largo = respuesta.bytes().len();
    let cantidad = respuesta.cantidad_manijas();
    if largo > pedido.capacidad_recibo as usize || cantidad > pedido.capacidad_manijas_recibo as usize {
        // La respuesta no cabe: se descarta (sus manijas se cierran).
        marco.rdx = ((cantidad as u64) << 32) | largo as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(pedido.bytes_recibo, respuesta.bytes())?;
    let proceso = proceso_actual()?;
    let manijas = entregar_manijas(proceso.manijas(), &mut respuesta, pedido.manijas_recibo)?;
    Ok(Salida::dos(largo as u64, manijas as u64))
}

/// `PuertoCrear(opciones) -> manija`.
pub fn puerto_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [opciones, ..] = argumentos(marco);
    if opciones != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let manija = agregar_manija(Puerto::nuevo()?)?;
    Ok(Salida::uno(u64::from(manija)))
}

/// `PuertoEsperar(puerto, *Paquete, capacidad, plazo) -> cantidad`.
pub fn puerto_esperar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [puerto, destino, capacidad, plazo, ..] = argumentos(marco);
    let puerto = con_manijas(|tabla| tabla.obtener_como::<Puerto>(manija(puerto)?, derechos::LEER))?;
    let capacidad = a_largo(capacidad)?;
    if capacidad == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let capacidad = capacidad.min(MAX_LOTE);
    // Se comprueba el búfer antes de sacar paquetes, para no perderlos por
    // una dirección mala.
    usuario::poner_cero(destino, capacidad * size_of::<Paquete>())?;
    let paquetes = puerto.esperar(capacidad, plazo as i64)?;
    usuario::escribir_arreglo(destino, &paquetes)?;
    Ok(Salida::uno(paquetes.len() as u64))
}

/// `PuertoEncolar(puerto, *Paquete) -> 0`.
pub fn puerto_encolar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [puerto, origen, ..] = argumentos(marco);
    let puerto = con_manijas(|tabla| tabla.obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR))?;
    let mut nuevo: Paquete = usuario::leer(origen)?;
    nuevo.tipo = paquete::USUARIO;
    puerto.encolar_usuario(nuevo)?;
    Ok(Salida::NADA)
}

/// `EventoCrear() -> manija`.
pub fn evento_crear(_marco: &mut MarcoInterrupcion) -> Resultado {
    let manija = agregar_manija(Evento::nuevo())?;
    Ok(Salida::uno(u64::from(manija)))
}

/// `ParEventosCrear() -> manija; rdx = manija del par`.
pub fn par_eventos_crear(_marco: &mut MarcoInterrupcion) -> Resultado {
    let (a, b) = ParEventos::crear_par();
    agregar_par(a, b)
}
