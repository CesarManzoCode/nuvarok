//! Las teclas que publica otro servicio (el mando a distancia de un sintonizador,
//! de `camara`): cada mensaje del canal es una tecla que se aprieta o se suelta.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::entrada::{
    Cambios, ControladorEntrada, Entrada, InfoAparato, Salida, Suceso, clase, publicada,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{AparatoModulo, Avisos, Contexto, Fallo, Regla};
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::{Canal, Error};

const AVISO_CANAL: u32 = 1;
/// Mensajes que se leen de una vez, para no quedarse con el servicio.
const TANDA: usize = 64;

controlador::modulo! {
    nombre: "ctl-entrada-remoto",
    familia: Entrada,
    reglas: &[Regla::otro("teclas-remotas", "teclas")],
    firmware: &[],
    iniciar: iniciar,
}

struct Remoto {
    canal: Canal,
    avisos: Avisos,
    diario: Vec<String>,
    cerrado: bool,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::no_soportado("lo entregado no son teclas publicadas"));
    };
    let canal = conexion.downcast::<Canal>().map_err(|_| Fallo::protocolo("las teclas no llegaron con su canal"))?;
    let canal = *canal;
    avisos.observar(AVISO_CANAL, &canal, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
    Ok(Box::new(Remoto { canal, avisos, diario: Vec::new(), cerrado: false }))
}

impl Comun for Remoto {
    fn describir(&self) -> String {
        format!("teclas que publica otro servicio{}\n", if self.cerrado { ", que ya no está" } else { "" })
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        self.cerrado
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorEntrada for Remoto {
    fn aparatos(&self) -> Vec<InfoAparato> {
        alloc::vec![InfoAparato {
            id: 0,
            clase: clase::TECLADO | clase::MULTIMEDIA,
            nombre: String::from("Mando a distancia"),
            ..InfoAparato::default()
        }]
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        for _ in 0..TANDA {
            match self.canal.leer() {
                Ok(m) => {
                    if let Some((pagina, uso, presionada)) = publicada::leer(&m.datos) {
                        salida.push((0, Suceso::Tecla { pagina, uso, presionada }));
                    }
                }
                Err(Error::DebeEsperar) => break,
                Err(_) => {
                    self.cerrado = true;
                    self.avisos.cancelar(AVISO_CANAL);
                    break;
                }
            }
        }
        Cambios::default()
    }
}
