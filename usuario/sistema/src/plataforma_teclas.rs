//! La conexión con `plataforma`: por ella se mueve la luz del teclado y el brillo
//! de los paneles del firmware, y de ella llegan las teclas de ACPI y WMI, que
//! entran como las de un teclado.

use alloc::string::String;
use alloc::sync::Arc;

use biblioteca as nv;
use buses::plataforma::{Aviso, Cliente, leer_aviso};
use controlador::familias::plataforma::{Novedad, Tecla};
use nv::canal::Adjunto;
use nv::interfaz::PLAZO_INFINITO;
use nv::sinc::Mutex;
use nv::{Canal, println};
use teclado::especiales::{PLACA, placa};
use usb::pagina;

use crate::base;

pub struct Equipo {
    pub plataforma: Cliente,
}

/// Vacío mientras `buses` no contesta, que puede ser nunca.
pub type Compartido = Arc<Mutex<Option<Arc<Equipo>>>>;

/// La tecla del teclado que dice lo mismo que la de la máquina.
fn como_teclado(t: Tecla) -> Option<(u16, u16)> {
    Some(match t {
        Tecla::Silencio => (pagina::CONSUMIDOR, 0xe2),
        Tecla::SubirVolumen => (pagina::CONSUMIDOR, 0xe9),
        Tecla::BajarVolumen => (pagina::CONSUMIDOR, 0xea),
        Tecla::SilencioMicrofono => (pagina::ESCRITORIO, 0xa9),
        Tecla::ModoAvion => (pagina::ESCRITORIO, 0xc6),
        Tecla::LuzTeclado => (pagina::CONSUMIDOR, 0x7c),
        Tecla::Buscar => (pagina::CONSUMIDOR, 0x221),
        Tecla::CambiarPantalla => (pagina::ESCRITORIO, 0xb5),
        Tecla::Bloquear => (pagina::CONSUMIDOR, 0x19e),
        Tecla::Suspender => (pagina::ESCRITORIO, 0x82),
        Tecla::PanelTactil => (PLACA, placa::PANEL_TACTIL),
        Tecla::Camara => (PLACA, placa::CAMARA),
        Tecla::Perfil => (PLACA, placa::PERFIL),
        _ => return None,
    })
}

/// La familia `plataforma` por una conexión con `buses` recién pedida.
pub fn familia(canal: &Canal) -> Result<Cliente, String> {
    let (nuestro, suyo) = base::par()?;
    let mut pedido = buses::protocolo::operacion::CONECTAR_FAMILIA.to_le_bytes().to_vec();
    pedido.extend_from_slice(b"plataforma");
    // Sin plazo: `buses` se lanza cuando aparece uno de sus aparatos.
    let m = canal
        .llamar_con_manijas(&pedido, &[Adjunto::igual(&suyo)], PLAZO_INFINITO)
        .map_err(|e| alloc::format!("pedir la familia a buses: {} ({:?})", e.nombre(), e))?;
    let estado = m.datos.first_chunk::<4>().map(|b| i32::from_le_bytes(*b));
    if estado != Some(0) {
        return Err(alloc::format!("buses no dio la familia plataforma ({:?})", estado));
    }
    Ok(Cliente::nuevo(nuestro))
}

fn conectar(canal: Canal, compartido: &Compartido) -> Result<Canal, String> {
    let plataforma = familia(&canal)?;
    let avisos = plataforma.suscribir().map_err(|f| alloc::format!("avisos de plataforma: {}", f))?;
    *compartido.tomar() = Some(Arc::new(Equipo { plataforma }));
    Ok(avisos)
}

/// Por `teclas` salen la página y el uso de cada tecla (dos `u16`).
pub fn lanzar(canal: Canal, teclas: Canal, compartido: Compartido) -> Result<(), String> {
    nv::hilo::lanzar("plataforma", move || {
        let avisos = match conectar(canal, &compartido) {
            Ok(c) => c,
            Err(t) => {
                println!("sistema: {}", t);
                return 1i64;
            }
        };
        while let Ok(m) = avisos.esperar_mensaje(PLAZO_INFINITO) {
            let tecla = match leer_aviso(&m.datos) {
                Ok(Aviso::Parte(_, Novedad::Tecla(t))) => como_teclado(t),
                Ok(Aviso::Parte(_, Novedad::ApagarPantalla)) => Some((PLACA, placa::APAGAR_PANTALLA)),
                Ok(_) => None,
                Err(f) => {
                    println!("sistema: aviso de plataforma: {}", f);
                    None
                }
            };
            if let Some((p, u)) = tecla {
                let mut b = p.to_le_bytes().to_vec();
                b.extend_from_slice(&u.to_le_bytes());
                if teclas.escribir(&b).is_err() {
                    break;
                }
            }
        }
        0i64
    })
    .map(drop)
    .map_err(|e| alloc::format!("crear el hilo: {}", e.nombre()))
}
