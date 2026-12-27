//! Qué se le pregunta a cada aparato al enlazarse y qué se hace con cada
//! respuesta.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::entrada::{Cambios, Salida, Suceso};

use crate::hidpp::{
    F_BOTONES, F_NIVEL, F_NOMBRE, F_RUEDA, F_UNIFICADA, F_VOLTAJE, FUNCIONES, LEER_REGISTRO, Logitech, PROPIO,
    Para, Pedido, Puesto, REG_BATERIA, REG_CARGA, sondeo_bateria,
};

const ERROR_2: u8 = 0xff;
const MAX_NOMBRE: usize = 64;
const MAX_BOTONES: u8 = 32;
/// Los controles que el aparato ya da como botones corrientes del ratón.
const CORRIENTES: core::ops::RangeInclusive<u16> = 0x50..=0x56;
/// En `getCidInfo`: el control se puede desviar.
const DESVIABLE: u8 = 1 << 5;
/// Desviado, y el bit que dice que ese valor cuenta.
const DESVIAR: u8 = 0x03;
const DEJAR_DE_DESVIAR: u8 = 0x02;
/// La rueda hacia HID++ y en alta resolución.
const RUEDA_DESVIADA: u8 = 0x03;

impl Logitech {
    pub fn sondear(&mut self, puesto: u8) {
        // La versión del protocolo: un 1.0 contesta con error.
        self.pedir(Pedido::funcion(puesto, Para::Version, 0x00, 1, &[0, 0, 0x5a]));
    }

    /// Los pedidos que devuelven la rueda y los botones a lo de fábrica.
    pub fn devolver(&self, indice: u8, p: &Puesto) -> Vec<Pedido> {
        let mut pedidos = Vec::new();
        if let (Some(f), Some(_)) = (p.indices[F_RUEDA], p.rueda) {
            pedidos.push(Pedido::funcion(indice, Para::Nada, f, 2, &[0x00]));
        }
        if let Some(f) = p.indices[F_BOTONES] {
            for cid in &p.botones {
                let [a, b] = cid.to_be_bytes();
                pedidos.push(Pedido::funcion(indice, Para::Nada, f, 3, &[a, b, DEJAR_DE_DESVIAR, 0, 0]));
            }
        }
        pedidos
    }

    pub fn respuesta(&mut self, p: Pedido, r: &[u8], salida: &mut Salida, cambios: &mut Cambios) {
        let puesto = p.puesto;
        let id = self.id(puesto);
        let byte = |n: usize| r.get(n).copied().unwrap_or(0);
        let mut luego = Vec::new();
        let Some(estado) = self.puesto(puesto) else { return };
        match p.para {
            // Emparejar y olvidar solo se acusan: lo que pasa después llega como aviso.
            Para::Nada | Para::Emparejar | Para::Desemparejar => {}
            Para::Version => {
                for (n, f) in FUNCIONES.iter().enumerate() {
                    let [a, b] = f.to_be_bytes();
                    luego.push(Pedido::funcion(puesto, Para::Indice(n), 0x00, 0, &[a, b]));
                }
            }
            Para::Indice(n) => {
                // El índice 0 es que no la tiene.
                let indice = byte(0);
                if indice != 0 {
                    if let Some(i) = estado.indices.get_mut(n) {
                        *i = Some(indice);
                    }
                    match n {
                        F_NOMBRE => luego.push(Pedido::funcion(puesto, Para::LargoNombre, indice, 0, &[])),
                        F_NIVEL => luego.push(Pedido::funcion(puesto, Para::Bateria(n), indice, 0, &[])),
                        F_VOLTAJE => luego.push(Pedido::funcion(puesto, Para::Bateria(n), indice, 0, &[])),
                        F_UNIFICADA => luego.push(Pedido::funcion(puesto, Para::Bateria(n), indice, 1, &[])),
                        F_RUEDA => luego.push(Pedido::funcion(puesto, Para::CapRueda, indice, 0, &[])),
                        F_BOTONES => luego.push(Pedido::funcion(puesto, Para::CuentaBotones, indice, 0, &[])),
                        _ => {}
                    }
                }
            }
            Para::LargoNombre => {
                estado.largo_nombre = usize::from(byte(0)).min(MAX_NOMBRE);
                estado.nombre.clear();
                if let Some(f) = estado.indices[F_NOMBRE]
                    && estado.largo_nombre > 0
                {
                    luego.push(Pedido::funcion(puesto, Para::Nombre, f, 1, &[0]));
                }
            }
            Para::Nombre => {
                let faltan = estado.largo_nombre.saturating_sub(estado.nombre.len());
                let trozo = &r[..faltan.min(r.len())];
                estado.nombre.extend_from_slice(trozo);
                match estado.indices[F_NOMBRE] {
                    Some(f) if !trozo.is_empty() && estado.nombre.len() < estado.largo_nombre => {
                        luego.push(Pedido::funcion(puesto, Para::Nombre, f, 1, &[estado.nombre.len() as u8]));
                    }
                    _ => cambios.aparatos = true,
                }
            }
            Para::Bateria(funcion) => {
                estado.bateria = true;
                cambios.aparatos = true;
                sondeo_bateria(id, funcion, r, salida);
            }
            Para::Carga10 => {
                estado.bateria = true;
                cambios.aparatos = true;
                let porcentaje = Some(byte(0).min(100));
                let cargando = match byte(2) & 0xf0 {
                    0x30 => Some(false),
                    0x50 => Some(true),
                    0x90 => Some(false),
                    _ => None,
                };
                salida.push((id, Suceso::Bateria { porcentaje, cargando }));
            }
            Para::Estado10 => {
                estado.bateria = true;
                cambios.aparatos = true;
                // Sin porcentaje: cuatro escalones.
                let porcentaje = match byte(0) {
                    7 => Some(90),
                    5 => Some(50),
                    3 => Some(20),
                    1 => Some(5),
                    _ => None,
                };
                let c = byte(1);
                let cargando = if c == 0 || c & 0x22 == 0x22 { Some(false) } else { (c & 0x21 == 0x21).then_some(true) };
                salida.push((id, Suceso::Bateria { porcentaje, cargando }));
            }
            Para::CapRueda => {
                if let Some(f) = estado.indices[F_RUEDA] {
                    estado.rueda = Some(byte(0).max(1));
                    luego.push(Pedido::funcion(puesto, Para::Nada, f, 2, &[RUEDA_DESVIADA]));
                }
            }
            Para::CuentaBotones => {
                if let Some(f) = estado.indices[F_BOTONES] {
                    for n in 0..byte(0).min(MAX_BOTONES) {
                        luego.push(Pedido::funcion(puesto, Para::Boton(n), f, 1, &[n]));
                    }
                }
            }
            Para::Boton(_) => {
                let cid = u16::from_be_bytes([byte(0), byte(1)]);
                if byte(4) & DESVIABLE != 0
                    && !CORRIENTES.contains(&cid)
                    && let Some(f) = estado.indices[F_BOTONES]
                {
                    estado.botones.push(cid);
                    cambios.aparatos = true;
                    let [a, b] = cid.to_be_bytes();
                    luego.push(Pedido::funcion(puesto, Para::Nada, f, 3, &[a, b, DESVIAR, 0, 0]));
                }
            }
        }
        for p in luego {
            self.pedir(p);
        }
    }

    pub fn error(&mut self, p: Pedido, sub: u8, codigo: u8, cambios: &mut Cambios) {
        let puesto = p.puesto;
        match p.para {
            // HID++ 1.0: la batería está en registros.
            Para::Version if sub != ERROR_2 && puesto != PROPIO => {
                self.pedir(Pedido::registro(puesto, Para::Carga10, LEER_REGISTRO, REG_CARGA, &[]));
            }
            Para::Carga10 => {
                self.pedir(Pedido::registro(puesto, Para::Estado10, LEER_REGISTRO, REG_BATERIA, &[]));
            }
            // Sin batería que dar.
            Para::Estado10 => {}
            Para::Emparejar => cambios.notas.push(format!("el receptor no quiso emparejar: error {:#04x}", codigo)),
            Para::Desemparejar => cambios.notas.push(format!("el receptor no quiso olvidar el aparato: error {:#04x}", codigo)),
            _ => cambios.notas.push(format!("el puesto {} contestó el error {:#04x}", puesto, codigo)),
        }
    }
}
