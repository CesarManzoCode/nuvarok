//! El servicio de sonido como función de biblioteca.
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as ClienteAparatos;
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::catalogo;
use controlador::gestor::{Clave, VecinoPropio};
use nv::interfaz::{Paquete, TipoRecurso, paquete};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Recurso, eprintln};

use crate::servicio::{CLAVE_COMPONENTES, CLAVE_ENERGIA, CLAVE_LISTO, CLAVE_SALIDA, Servicio};
use crate::tarjetas::{MODULOS, Quien};

const RECURSO_ACPI: &str = "sonido-acpi";
const RECURSO_EFI: &str = "sonido-efi";
/// Los recursos del núcleo que el servicio pide a quien lo lanza.
pub const RECURSOS: [(TipoRecurso, &str); 2] = [(TipoRecurso::Acpi, RECURSO_ACPI), (TipoRecurso::VariablesEfi, RECURSO_EFI)];
/// Los módulos que reciben cada uno.
const CON_ACPI: [&str; 2] = ["ctl-sonido-intel-dsp", "ctl-sonido-amd-acp"];
const CON_EFI: [&str; 3] = ["ctl-sonido-codecs", "ctl-sonido-intel-dsp", "ctl-sonido-amd-acp"];

/// Corre el servicio de sonido en el hilo que lo llama: atiende a sus clientes
/// por `canal` (su primera conexión) desde el principio y, mientras, pide a
/// `aparatos` (una conexión con el administrador de aparatos) cada aparato de
/// sonido y carga sus módulos de `catalogo`. `vecino_propio` dice qué aparatos
/// maneja este mismo proceso. `recursos` son los del núcleo que trae para sus
/// módulos (`RECURSOS`). No vuelve mientras el servicio viva. Si no puede
/// arrancar o el puerto falla, lo escribe completo en pantalla y devuelve
/// `-(Error)`.
pub fn servir(
    canal: Canal,
    aparatos: Canal,
    catalogo: Option<Arc<catalogo::Cliente>>,
    recursos: Vec<(String, Recurso)>,
    vecino_propio: Option<VecinoPropio>,
) -> i64 {
    entregar_a_modulos(recursos);
    match Servicio::iniciar(ClienteAparatos::nuevo(aparatos), catalogo, canal, vecino_propio) {
        Ok(mut s) => atender(&mut s),
        Err((que, e)) => {
            eprintln!("sonido: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

/// El ACPI para quien necesita sus tablas (NHLT, SMBIOS) y las variables de
/// UEFI para quien lee de ellas la calibración de los altavoces.
fn entregar_a_modulos(recursos: Vec<(String, Recurso)>) {
    for (nombre, recurso) in recursos {
        match nombre.as_str() {
            RECURSO_ACPI => MODULOS.dar_recurso(&CON_ACPI, "acpi", recurso),
            RECURSO_EFI => MODULOS.dar_recurso(&CON_EFI, "efi", recurso),
            _ => {}
        }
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
