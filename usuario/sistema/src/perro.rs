//! El vigilante de la placa mientras se mide: si la máquina se para entera, la reinicia,
//! y lo que quedó en la memoria (`comun::medicion::caja`) se guarda en el arranque que sigue.

use alloc::string::String;
use alloc::sync::Arc;

use biblioteca as nv;
use controlador::familias::plataforma::{Clase, Orden, OrdenVigilante};
use nv::println;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::plataforma_teclas::{Compartido, Equipo};

/// Segundos sin latidos para que reinicie: holgados, para que nada lento lo dispare.
const PLAZO_S: u32 = 90;
const CADA: Duracion = Duracion::desde_s(20);
/// Cada cuánto se mira si hay que armarlo o pararlo.
const VUELTA: Duracion = Duracion::desde_s(2);

#[derive(Default)]
struct Estado {
    pedido: bool,
    /// Ya hay hilo.
    corre: bool,
    /// La parte de `plataforma` que está armada.
    armado: Option<u32>,
}

/// Todos los que lo tengan mandan sobre el mismo.
#[derive(Clone, Default)]
pub struct Perro(Arc<Mutex<Estado>>);

fn ordenar(equipo: &Compartido, parte: u32, orden: OrdenVigilante) -> Result<(), String> {
    let e: Arc<Equipo> = equipo.tomar().clone().ok_or_else(|| String::from("plataforma no contesta"))?;
    e.plataforma.ordenar(parte, &Orden::Vigilante(orden)).map(drop).map_err(|f| alloc::format!("{}", f))
}

impl Perro {
    /// Desde ahora se cuida, en cuanto `plataforma` conteste.
    pub fn cuidar(&self, equipo: &Compartido) -> Result<(), String> {
        let mut e = self.0.tomar();
        e.pedido = true;
        if e.corre {
            return Ok(());
        }
        let (yo, equipo) = (self.clone(), equipo.clone());
        nv::hilo::lanzar("vigilante", move || yo.vueltas(&equipo))
            .map_err(|e| alloc::format!("crear el hilo del vigilante: {}", e.nombre()))?
            .desprender();
        e.corre = true;
        Ok(())
    }

    /// Lo para ya: la máquina se va a apagar, o ya no se mide.
    pub fn soltar(&self, equipo: &Compartido) {
        let mut e = self.0.tomar();
        e.pedido = false;
        if let Some(parte) = e.armado.take()
            && let Err(t) = ordenar(equipo, parte, OrdenVigilante::Parar)
        {
            println!("sistema: no se pudo parar el vigilante de la placa: {}", t);
        }
    }

    fn vueltas(&self, equipo: &Compartido) -> i64 {
        let mut proximo = Instante::ahora();
        let mut dicho = false;
        loop {
            {
                // Con el candado tomado: `soltar` no puede cruzarse con un latido.
                let mut e = self.0.tomar();
                if e.pedido && proximo.vencido() {
                    match e.armado {
                        Some(parte) => {
                            if let Err(t) = ordenar(equipo, parte, OrdenVigilante::Latir) {
                                println!("sistema: el vigilante de la placa no recibió su latido: {}", t);
                            }
                            proximo = Instante::ahora().mas(CADA);
                        }
                        None => match self.armar(equipo) {
                            Ok(Some(parte)) => {
                                e.armado = Some(parte);
                                proximo = Instante::ahora().mas(CADA);
                            }
                            Ok(None) => {}
                            Err(t) if !dicho => {
                                dicho = true;
                                println!("sistema: el vigilante de la placa no se armó: {}", t);
                            }
                            Err(_) => {}
                        },
                    }
                }
            }
            nv::hilo::dormir(VUELTA);
        }
    }

    /// `None` si todavía no hay ninguno.
    fn armar(&self, equipo: &Compartido) -> Result<Option<u32>, String> {
        let Some(e) = equipo.tomar().clone() else { return Ok(None) };
        let partes = e.plataforma.listar().map_err(|f| alloc::format!("{}", f))?;
        // El del conjunto de chips antes que el de un Super I/O, que la placa puede no
        // tener conectado al reinicio.
        let del_chip = |n: &str| ["TCO", "WDAT", "ESB"].iter().any(|c| n.contains(c));
        let Some(p) = partes.iter().filter(|p| p.clase == Clase::Vigilante).max_by_key(|p| del_chip(&p.nombre)) else { return Ok(None) };
        ordenar(equipo, p.id, OrdenVigilante::Armar(PLAZO_S)).map(|()| Some(p.id))
    }
}
