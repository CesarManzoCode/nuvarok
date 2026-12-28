//! Lo de cada red guardada que no es de la radio (dirección fija, DNS, datos
//! medidos): se le pone a la interfaz en `red` mientras se está en ella y se le
//! quita al salir. Y lo que `red` dice de la interfaz, para el estado.

use alloc::string::String;

use red::{Cliente as Red, ConfigFija, ErrorRed};

use crate::protocolo::{AjustesRed, Estado, Fase};
use crate::radio::{ESTACION, PUNTO, Radio};

/// La métrica de una red medida: cualquier otra conexión le gana.
const METRICA_MEDIDA: u32 = 1000;
/// Segundos conectada sin dirección antes de decir que no hay DHCP.
const SIN_DIRECCION_S: u64 = 20;

/// Lo que se le puso a la interfaz de una tarjeta: su id en `red` y los ajustes.
pub type Puesto = Option<(u32, AjustesRed)>;

fn mascara(prefijo: u32) -> [u8; 4] {
    u32::MAX.checked_shl(32 - prefijo.min(32)).unwrap_or(0).to_be_bytes()
}

/// Los de la red en que está; los de fábrica si no está guardada.
pub fn de_la_conexion(r: &Radio) -> AjustesRed {
    let Some(u) = &r.union else { return AjustesRed::default() };
    let g = r.guardadas.borrow();
    g.cual(&u.perfil.ssid, u.perfil.clase).map_or_else(AjustesRed::default, |v| g.ajustes_de(v.id))
}

fn quitar(red: &Red, id: u32, a: &AjustesRed) -> Result<(), ErrorRed> {
    if a.medida {
        red.metrica(id, 0)?;
    }
    if a.fija {
        red.quitar_fija(id)?;
    } else if !a.dns.is_empty() {
        red.fijar_dns(id, &[])?;
    }
    Ok(())
}

fn poner(red: &Red, id: u32, a: &AjustesRed) -> Result<(), ErrorRed> {
    if a.fija {
        let mut dns = [[0; 4]; 3];
        for (lugar, d) in dns.iter_mut().zip(&a.dns) {
            *lugar = *d;
        }
        red.fijar(id, &ConfigFija { direccion: a.direccion, mascara: mascara(a.prefijo), puerta: a.puerta, dns })?;
    } else if !a.dns.is_empty() {
        red.fijar_dns(id, &a.dns)?;
    }
    if a.medida {
        red.metrica(id, METRICA_MEDIDA)?;
    }
    Ok(())
}

/// Deja la interfaz de la conexión como pide la red en que se está. Solo habla con
/// `red` cuando algo cambió.
pub fn ajustar(red: &Red, r: &mut Radio, puesto: &mut Puesto) {
    let id = r.bocas[usize::from(ESTACION)].id();
    let quiere = (id != 0 && r.union.as_ref().is_some_and(|u| u.conectada()))
        .then(|| de_la_conexion(r))
        .filter(|a| *a != AjustesRed::default())
        .map(|a| (id, a));
    if *puesto == quiere {
        return;
    }
    // Lo de una interfaz que ya no está se fue con ella.
    if let Some((antes, a)) = puesto.take()
        && antes == id
        && let Err(e) = quitar(red, antes, &a)
    {
        r.quejarse("quitar la dirección de la red anterior", e);
    }
    if let Some((id, a)) = &quiere
        && let Err(e) = poner(red, *id, a)
    {
        r.quejarse("poner la dirección, el DNS o la prioridad de esta red", e);
    }
    // Aunque fallara: no se repite en cada vuelta; el fallo quedó dicho.
    *puesto = quiere;
}

/// Lo que falta del estado: la dirección que dice `red`, si la red es medida y, si
/// pasa el rato sin dirección, que no hay DHCP.
pub fn completar(red: Option<&Red>, r: &Radio, e: &mut Estado) {
    if e.fase != Fase::Conectada {
        return;
    }
    let ajustes = de_la_conexion(r);
    e.medida = ajustes.medida;
    let Some(red) = red else {
        e.fallo = String::from("el servicio `red` no corre: hay radio pero no hay dirección ni datos");
        return;
    };
    let id = r.bocas[usize::from(ESTACION)].id();
    let lista = match red.interfaces() {
        Ok(l) => l,
        Err(f) => {
            e.fallo = alloc::format!("`red` no contesta: {}", f);
            return;
        }
    };
    let Some(i) = lista.iter().find(|i| i.id == id) else { return };
    e.direccion = i.direccion;
    e.prefijo = u32::from_be_bytes(i.mascara).count_ones();
    e.puerta = i.puerta;
    e.dns = i.dns.iter().copied().filter(|d| *d != [0; 4]).collect();
    if !ajustes.dns.is_empty() {
        e.dns = ajustes.dns;
    }
    if !ajustes.fija && i.direccion == [0; 4] && e.desde_s >= SIN_DIRECCION_S && e.fallo.is_empty() {
        e.fallo = String::from(
            "la red no dio dirección (sin DHCP): la radio está conectada pero ningún servidor contesta; \
             se sigue pidiendo, o se puede poner una dirección fija en esta red",
        );
    }
}

/// La dirección que `red` le tiene a la conexión.
pub fn propia(red: Option<&Red>, r: &Radio) -> Option<[u8; 4]> {
    let id = r.bocas[usize::from(ESTACION)].id();
    red?.interfaces().ok()?.iter().find(|i| i.id == id).map(|i| i.direccion).filter(|d| *d != [0; 4])
}

/// Comparte la conexión por la interfaz del punto de acceso recién ofrecida.
pub fn compartir(red: &Red, r: &mut Radio, n: usize, id: u32) {
    if n != usize::from(PUNTO) {
        return;
    }
    if let Err(e) = red.compartir(id, true) {
        r.quejarse("repartir direcciones en el punto de acceso: quien se una no tendrá red", e);
    }
}
