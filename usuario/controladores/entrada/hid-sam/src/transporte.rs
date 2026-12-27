//! El canal con quien publica el aparato: un pedido por mensaje, su respuesta, y
//! los informes de entrada que llegan solos.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::{Paquete, modo_espera, senales};
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{Conexion, Reanudacion};
use controlador::remoto::hid::{FALLO, INFORME, PedidoHid, RESPUESTA};
use controlador::{AparatoModulo, Avisos, Causa, Fallo};
use hid::{Datos, Llegada, TipoInforme, Transporte};

const NOMBRE: &str = "Surface (SAM)";
const AVISO_CANAL: u32 = 1;
/// El controlador embebido puede reintentar varias veces por un pedido largo.
const PLAZO_S: u64 = 15;
const INFORMES_EN_COLA: usize = 128;
const MENSAJES_POR_VEZ: usize = 64;

pub struct Canal {
    canal: Box<nv::Canal>,
    avisos: Avisos,
    /// Informes llegados mientras se esperaba una respuesta.
    cola: VecDeque<Vec<u8>>,
    ausente: bool,
}

impl Canal {
    fn guardar(&mut self, informe: &[u8]) {
        if self.cola.len() == INFORMES_EN_COLA {
            self.cola.pop_front();
        }
        self.cola.push_back(informe.to_vec());
    }

    /// Lee lo que haya sin esperar; lo que no es informe nadie lo espera.
    fn vaciar(&mut self) {
        for _ in 0..MENSAJES_POR_VEZ {
            match self.canal.leer() {
                Ok(m) => {
                    if let Some((&INFORME, d)) = m.datos.split_first() {
                        self.guardar(d);
                    }
                }
                Err(nv::Error::DebeEsperar) => break,
                Err(_) => {
                    self.ausente = true;
                    break;
                }
            }
        }
    }

    fn llamar(&mut self, pedido: PedidoHid) -> Result<Vec<u8>, Fallo> {
        // Una respuesta atrasada no vale para este pedido.
        self.vaciar();
        if self.canal.escribir(&pedido.armar()).is_err() {
            self.ausente = true;
            return Err(Fallo::ausente("quien publica el aparato"));
        }
        let plazo = Instante::ahora().mas(Duracion::desde_s(PLAZO_S));
        loop {
            let m = match self.canal.esperar_mensaje(plazo.plazo()) {
                Ok(m) => m,
                Err(nv::Error::ParCerrado) => {
                    self.ausente = true;
                    return Err(Fallo::ausente("quien publica el aparato"));
                }
                Err(e) => return Err(Fallo::nuevo(Causa::PlazoVencido, format!("sin respuesta del SAM: {:?}", e))),
            };
            match m.datos.split_first() {
                Some((&RESPUESTA, d)) => return Ok(d.to_vec()),
                Some((&FALLO, t)) => return Err(Fallo::protocolo(String::from_utf8_lossy(t).into_owned())),
                Some((&INFORME, d)) => self.guardar(d),
                _ => {}
            }
        }
    }

    fn llegada(&mut self) -> Llegada {
        Llegada { informes: self.cola.drain(..).collect(), ..Llegada::default() }
    }
}

pub fn arrancar(aparato: AparatoModulo, avisos: Avisos) -> Result<(Canal, Vec<u8>, Datos), Fallo> {
    let AparatoModulo::Otro { bus, conexion } = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "se esperaba un aparato del bus «sam-hid»"));
    };
    let canal = conexion
        .downcast::<nv::Canal>()
        .map_err(|_| Fallo::nuevo(Causa::Argumento, "«sam-hid» sin su canal"))?;
    let mut c = Canal { canal, avisos, cola: VecDeque::new(), ausente: false };
    let r = c.llamar(PedidoHid::Descripcion)?;
    let Some((cabecera, descriptor)) = r.split_at_checked(6) else {
        return Err(Fallo::protocolo("descripción corta"));
    };
    let palabra = |i: usize| cabecera.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let (fabricante, producto, version) = (palabra(0), palabra(2), palabra(4));
    let datos = Datos {
        nombre: format!("{} {:04x}:{:04x}", NOMBRE, fabricante, producto),
        fabricante,
        producto,
        version,
        conexion: Conexion::Otra,
        ruta: bus,
        validez: hid::rarezas::validez(fabricante, producto),
    };
    Ok((c, descriptor.to_vec(), datos))
}

impl Transporte for Canal {
    fn describir(&self) -> String {
        String::from("HID por el Surface Aggregator")
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let largo = u16::try_from(largo).unwrap_or(u16::MAX);
        self.llamar(PedidoHid::Pedir { tipo: tipo as u8, id, largo })
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.llamar(PedidoHid::Poner { tipo: tipo as u8, id, datos: datos.to_vec() }).map(drop)
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        self.llamar(PedidoHid::Empezar)?;
        self.avisos.observar(AVISO_CANAL, &self.canal, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Llegada {
        if numero != AVISO_CANAL {
            return Llegada::default();
        }
        self.vaciar();
        if self.ausente {
            // Con el otro extremo cerrado, el aviso por nivel no pararía.
            self.avisos.cancelar(AVISO_CANAL);
        }
        self.llegada()
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        // Lo que llegó durante un pedido se entrega en la primera vuelta.
        (!self.cola.is_empty()).then(Instante::ahora)
    }

    fn vencer(&mut self, _ahora: Instante) -> Llegada {
        self.llegada()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        // Los sucesos los apaga quien publica el aparato.
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.cola.clear();
        Ok(Reanudacion::default())
    }
}
