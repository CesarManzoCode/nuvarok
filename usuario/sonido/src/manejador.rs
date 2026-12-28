//! El servicio de sonido como función de biblioteca.
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.

use alloc::sync::Arc;

use administrador::Cliente as ClienteAparatos;
use biblioteca as nv;
use codecs_soc::maquina::DATOS;
use controlador::avisos::POR_APARATO;
use controlador::buses::concesion::VariableEquipo;
use controlador::catalogo;
use controlador::del_equipo::{Leido, abrir};
use controlador::fallo::Con;
use controlador::gestor::{Clave, VecinoPropio};
use nv::interfaz::{Paquete, paquete};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, eprintln};

use crate::del_equipo::Recibido;
use crate::servicio::{CLAVE_COMPONENTES, CLAVE_ENERGIA, CLAVE_LISTO, CLAVE_SALIDA, Servicio};
use crate::tarjetas::{MODULOS, Quien};

/// El módulo que recibe la página del reloj de la plataforma.
const CON_RELOJ: [&str; 1] = ["ctl-sonido-intel-dsp"];
/// Los módulos que reciben lo del equipo (`del_equipo`).
const CON_EQUIPO: [&str; 3] = ["ctl-sonido-codecs", "ctl-sonido-intel-dsp", "ctl-sonido-amd-acp"];

/// Corre el servicio de sonido en el hilo que lo llama: atiende a sus clientes
/// por `canal` (su primera conexión) desde el principio y, mientras, pide a
/// `aparatos` (una conexión con el administrador de aparatos) cada aparato de
/// sonido y carga sus módulos de `catalogo`. `vecino_propio` dice qué aparatos
/// maneja este mismo proceso. `del_equipo` es lo que le dio quien lo lanzó
/// (`del_equipo::reunir`). No vuelve mientras el servicio viva. Si no puede
/// arrancar o el puerto falla, lo escribe completo en pantalla y devuelve
/// `-(Error)`.
pub fn servir(
    canal: Canal,
    aparatos: Canal,
    catalogo: Option<Arc<catalogo::Cliente>>,
    del_equipo: Recibido,
    vecino_propio: Option<VecinoPropio>,
) -> i64 {
    entregar_a_modulos(del_equipo);
    match Servicio::iniciar(ClienteAparatos::nuevo(aparatos), catalogo, canal, vecino_propio) {
        Ok(mut s) => atender(&mut s),
        Err((que, e)) => {
            eprintln!("sonido: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

/// Entrega a los módulos lo que leyó del equipo quien lanzó el servicio, y
/// muestra lo que no se pudo leer (D-035).
fn entregar_a_modulos(del_equipo: Recibido) {
    if let Some(reloj) = del_equipo.reloj {
        MODULOS.dar_memoria(&CON_RELOJ, "reloj", reloj);
    }
    let Some(m) = del_equipo.datos else { return };
    let leido = abrir(&m).and_then(|d| Leido::de_bytes(&d).con("están mal formadas").map(|l| (d, l)));
    match leido {
        Ok((d, l)) => {
            for f in &l.fallos {
                eprintln!("sonido: {f}");
            }
            for v in &l.variables {
                if let VariableEquipo::Fallo(f) = &v.valor {
                    eprintln!("sonido: la variable de UEFI «{}»: {f}", v.nombre);
                }
            }
            MODULOS.dar_datos(&CON_EQUIPO, DATOS, d);
        }
        Err(f) => eprintln!("sonido: lo leído del equipo no se entiende: {f}"),
    }
}

/// Un paquete del puerto a quien le toca.
fn despachar(s: &mut Servicio, p: &Paquete) {
    match s.gestor.clave(p.clave) {
        Clave::Aviso { id, numero } => s.atender_componente(Quien::Gestionado(id), numero, p),
        Clave::Propia => {
            let cambios = s.gestor.atender(p.clave);
            s.aplicar(cambios);
        }
        Clave::Ajena => {
            let c = p.clave;
            if c >= CLAVE_COMPONENTES {
                let desde = c - CLAVE_COMPONENTES;
                let por = u64::from(POR_APARATO);
                s.atender_componente(Quien::Hijo((desde / por) as u32), (desde % por) as u32, p);
            } else if c == CLAVE_LISTO {
                s.atender_listos();
            } else if p.tipo == paquete::SENAL && c == CLAVE_ENERGIA {
                s.atender_energia();
            } else if s.puerta_grafica.as_ref().is_some_and(|g| g.clave == c) {
                s.atender_avisos_grafica();
            } else if p.tipo == paquete::SENAL && c < CLAVE_SALIDA {
                s.atender_conexion(c);
            }
        }
    }
}

/// El bucle del servicio. No vuelve salvo que el puerto falle.
fn atender(s: &mut Servicio) -> i64 {
    loop {
        // Con flujos corriendo se mezcla y se captura cada 5 ms; sin
        // interrupción en alguna tarjeta, se sondea cada 100 ms. Además, lo que
        // toque reintentar y los `REVISAR` que esperan.
        let mut plazo = if s.hay_flujos_corriendo() {
            Instante::ahora().mas(Duracion::desde_ms(5))
        } else if s.hay_que_sondear() {
            Instante::ahora().mas(Duracion::desde_ms(100))
        } else {
            Instante::INFINITO
        };
        plazo = plazo.min(Instante::desde_ns(s.gestor.proximo_plazo()));
        for r in &s.revisiones {
            plazo = plazo.min(r.hasta);
        }
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SALIDA, s.suscriptores.iter_mut());
        match s.puerto.esperar_varios(64, plazo.plazo()) {
            Ok(paquetes) => {
                for p in paquetes {
                    despachar(s, &p);
                }
            }
            Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
            Err(e) => {
                eprintln!("sonido: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                return -(e as i64);
            }
        }
        let cambios = s.gestor.vencer();
        s.aplicar(cambios);
        s.contestar_revisiones();
        s.sondear();
        s.servir_flujos();
    }
}
