//! El servicio de batería de GATT (Battery Service 0x180F, nivel 0x2A19): lee
//! la carga de ratones, teclados y auriculares LE y sigue sus avisos.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;

use bluetooth_pila::Suceso;
use bluetooth_pila::att::{Pedido, Resultado};
use bluetooth_pila::datos::{Direccion, Uuid};
use bluetooth_pila::gatt::{ServicioRemoto, propiedad};

use crate::perfil::{Contexto, Perfil};

const SERVICIO: Uuid = Uuid::de16(0x180f);
const NIVEL: Uuid = Uuid::de16(0x2a19);

#[derive(Default)]
struct Visto {
    descubriendo: Option<u32>,
    leyendo: Option<u32>,
    handle: u16,
    nivel: Option<u8>,
}

#[derive(Default)]
pub struct Bateria {
    aparatos: BTreeMap<Direccion, Visto>,
}

impl Bateria {
    fn descubierto(&mut self, ctx: &mut Contexto, d: Direccion, servicios: &[ServicioRemoto]) {
        let Some(v) = self.aparatos.get_mut(&d) else { return };
        let Some(c) = servicios
            .iter()
            .filter(|s| s.uuid == SERVICIO)
            .flat_map(|s| &s.caracteristicas)
            .find(|c| c.uuid == NIVEL)
        else {
            return;
        };
        v.handle = c.valor;
        v.leyendo = ctx.pila.gatt_pedir(d, Pedido::Leer(c.valor), ctx.ahora).ok();
        if c.propiedades & propiedad::NOTIFICAR != 0
            && let Some(cccd) = c.cccd
        {
            // Si no se deja, queda el valor leído.
            let _ = ctx.pila.gatt_pedir(d, Pedido::Escribir(cccd, alloc::vec![1, 0]), ctx.ahora);
        }
    }

    fn nivel(&mut self, ctx: &mut Contexto, d: Direccion, valor: &[u8]) {
        let (Some(v), Some(&n)) = (self.aparatos.get_mut(&d), valor.first()) else { return };
        if n > 100 || v.nivel == Some(n) {
            return;
        }
        v.nivel = Some(n);
        if n <= 15 {
            ctx.avisos.push(format!("{d}: batería baja ({n} %)"));
        }
    }
}

impl Perfil for Bateria {
    fn nombre(&self) -> &'static str {
        "bateria"
    }

    fn conectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        if d.es_le() {
            let descubriendo = ctx.pila.gatt_pedir(d, Pedido::Descubrir, ctx.ahora).ok();
            self.aparatos.insert(d, Visto { descubriendo, ..Visto::default() });
        }
    }

    fn desconectado(&mut self, _ctx: &mut Contexto, d: Direccion) {
        self.aparatos.remove(&d);
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::Gatt { de, id, resultado } => {
                let Some(v) = self.aparatos.get(de) else { return false };
                match resultado {
                    Resultado::Servicios(servicios) if v.descubriendo == Some(*id) => {
                        self.descubierto(ctx, *de, servicios)
                    }
                    Resultado::Valor(valor) if v.leyendo == Some(*id) => self.nivel(ctx, *de, valor),
                    _ => return false,
                }
                true
            }
            Suceso::GattAviso { de, handle, valor } => {
                let suyo = self.aparatos.get(de).is_some_and(|v| v.handle == *handle);
                if suyo {
                    self.nivel(ctx, *de, valor);
                }
                suyo
            }
            _ => false,
        }
    }

    fn detalle(&self, d: Direccion) -> Option<String> {
        self.aparatos.get(&d)?.nivel.map(|n| format!("batería: {n} %"))
    }
}
