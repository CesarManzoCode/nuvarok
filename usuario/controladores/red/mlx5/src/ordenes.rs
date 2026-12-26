//! La cola de órdenes del firmware (PRM, «Command Queue»): una página con una
//! entrada por ranura, el timbre en el segmento de arranque y las cadenas de
//! buzones para lo que no cabe en los 16 bytes de cada entrada.
//!
//! Se usan dos ranuras: una para las órdenes corrientes y otra para las páginas,
//! que el firmware puede pedir mientras la primera está en curso.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma, Registros, dma};
use controlador::{Causa, Fallo};

use crate::campos::{be32, bytes as poner_bytes};

pub const RANURA_ORDENES: usize = 0;
pub const RANURA_PAGINAS: usize = 1;

/// Registro del timbre de órdenes en el segmento de arranque.
const TIMBRE: usize = 0x18;
const ENTRADA: usize = 64;
/// Cada buzón: 512 bytes de datos y la cola con el siguiente; alineados a 1 KiB.
const BUZON: usize = 1024;
const DATOS: usize = 512;
const BUZONES: usize = 16;
/// Tipo de transporte de una entrada: PCIe.
const TRANSPORTE_PCI: u8 = 7;
/// Lo que cabe en la entrada misma.
const EN_LINEA: usize = 16;

pub mod op {
    pub const QUERY_HCA_CAP: u16 = 0x100;
    pub const INIT_HCA: u16 = 0x102;
    pub const TEARDOWN_HCA: u16 = 0x103;
    pub const ENABLE_HCA: u16 = 0x104;
    pub const DISABLE_HCA: u16 = 0x105;
    pub const QUERY_PAGES: u16 = 0x107;
    pub const MANAGE_PAGES: u16 = 0x108;
    pub const SET_HCA_CAP: u16 = 0x109;
    pub const QUERY_ISSI: u16 = 0x10a;
    pub const SET_ISSI: u16 = 0x10b;
    pub const SET_DRIVER_VERSION: u16 = 0x10d;
    pub const CREATE_MKEY: u16 = 0x200;
    pub const DESTROY_MKEY: u16 = 0x202;
    pub const CREATE_EQ: u16 = 0x301;
    pub const DESTROY_EQ: u16 = 0x302;
    pub const CREATE_CQ: u16 = 0x400;
    pub const DESTROY_CQ: u16 = 0x401;
    pub const QUERY_VPORT_STATE: u16 = 0x750;
    pub const QUERY_NIC_VPORT_CONTEXT: u16 = 0x754;
    pub const MODIFY_NIC_VPORT_CONTEXT: u16 = 0x755;
    pub const QUERY_VPORT_COUNTER: u16 = 0x770;
    pub const ALLOC_Q_COUNTER: u16 = 0x771;
    pub const DEALLOC_Q_COUNTER: u16 = 0x772;
    pub const QUERY_Q_COUNTER: u16 = 0x773;
    pub const ALLOC_PD: u16 = 0x800;
    pub const DEALLOC_PD: u16 = 0x801;
    pub const ALLOC_UAR: u16 = 0x802;
    pub const DEALLOC_UAR: u16 = 0x803;
    pub const ACCESS_REG: u16 = 0x805;
    pub const ALLOC_TRANSPORT_DOMAIN: u16 = 0x816;
    pub const DEALLOC_TRANSPORT_DOMAIN: u16 = 0x817;
    pub const SET_WOL_ROL: u16 = 0x830;
    pub const CREATE_TIR: u16 = 0x900;
    pub const DESTROY_TIR: u16 = 0x902;
    pub const CREATE_SQ: u16 = 0x904;
    pub const MODIFY_SQ: u16 = 0x905;
    pub const DESTROY_SQ: u16 = 0x906;
    pub const CREATE_RQ: u16 = 0x908;
    pub const MODIFY_RQ: u16 = 0x909;
    pub const DESTROY_RQ: u16 = 0x90a;
    pub const CREATE_TIS: u16 = 0x912;
    pub const DESTROY_TIS: u16 = 0x914;
    pub const CREATE_RQT: u16 = 0x916;
    pub const DESTROY_RQT: u16 = 0x918;
    pub const SET_FLOW_TABLE_ROOT: u16 = 0x92f;
    pub const CREATE_FLOW_TABLE: u16 = 0x930;
    pub const DESTROY_FLOW_TABLE: u16 = 0x931;
    pub const CREATE_FLOW_GROUP: u16 = 0x933;
    pub const DESTROY_FLOW_GROUP: u16 = 0x934;
    pub const SET_FLOW_TABLE_ENTRY: u16 = 0x936;
    pub const DELETE_FLOW_TABLE_ENTRY: u16 = 0x938;
}

/// Estado de la salida de una orden.
fn texto_estado(e: u8) -> &'static str {
    match e {
        0x01 => "error interno",
        0x02 => "orden desconocida",
        0x03 => "parámetro inválido",
        0x04 => "estado del sistema inválido",
        0x05 => "recurso inválido",
        0x06 => "recurso ocupado",
        0x08 => "se pasó un límite",
        0x09 => "estado del recurso inválido",
        0x0a => "índice inválido",
        0x0f => "sin recursos",
        0x10 => "estado del recurso inválido",
        0x30 => "paquete inválido",
        0x40 => "quedan terminaciones sin recoger",
        0x50 => "largo de entrada inválido",
        0x51 => "largo de salida inválido",
        _ => "estado desconocido",
    }
}

/// Estado de entrega, en la entrada.
fn texto_entrega(e: u8) -> &'static str {
    match e {
        0x01 => "firma inválida",
        0x02 => "testigo inválido",
        0x03 => "número de buzón inválido",
        0x04 => "puntero de salida inválido",
        0x05 => "puntero de entrada inválido",
        0x06 => "error interno",
        0x07 => "largo de entrada inválido",
        0x08 => "largo de salida inválido",
        0x09 => "campo reservado distinto de cero",
        0x10 => "tipo de entrada inválido",
        _ => "fallo desconocido",
    }
}

struct Ranura {
    entrada: Coherente,
    salida: Coherente,
    /// Largo de salida pedido por la orden en curso.
    largo: usize,
    operacion: u16,
}

pub struct ColaOrdenes {
    pagina: Coherente,
    log_paso: u32,
    ranuras: Vec<Ranura>,
    testigo: u8,
    /// Una orden quedó sin respuesta: no se puede usar más sin reiniciar.
    pub rota: bool,
}

impl ColaOrdenes {
    /// La cola según lo que dice el segmento de arranque: `log_cantidad` y
    /// `log_paso`.
    pub fn nueva(dma: &Dma, log_cantidad: u32, log_paso: u32) -> Result<ColaOrdenes, Fallo> {
        if !(1..=5).contains(&log_cantidad) || log_paso < 6 || log_cantidad + log_paso > 12 {
            return Err(Fallo::protocolo(format!(
                "el firmware pide una cola de órdenes de 2^{} entradas de 2^{} bytes",
                log_cantidad, log_paso
            )));
        }
        let pagina = dma.coherente(4096)?;
        let mut ranuras = Vec::new();
        for _ in 0..2 {
            ranuras.push(Ranura {
                entrada: dma.coherente(BUZONES * BUZON)?,
                salida: dma.coherente(BUZONES * BUZON)?,
                largo: 0,
                operacion: 0,
            });
        }
        Ok(ColaOrdenes { pagina, log_paso, ranuras, testigo: 0, rota: false })
    }

    pub fn bus(&self) -> u64 {
        self.pagina.bus()
    }

    /// Arma la cadena de buzones para `largo` bytes; devuelve la dirección del
    /// primero (0 si no hacen falta).
    fn encadenar(cajas: &Coherente, largo: usize, testigo: u8) -> u64 {
        let cuantos = largo.div_ceil(DATOS).min(BUZONES);
        for i in 0..cuantos {
            let en = i * BUZON;
            cajas.poner_cero(en, BUZON);
            if i + 1 < cuantos {
                cajas.escribir(en + 0x230, cajas.bus_en(en + BUZON).to_be());
            }
            cajas.escribir(en + 0x238, (i as u32).to_be());
            cajas.escribir(en + 0x23d, testigo);
        }
        if cuantos == 0 { 0 } else { cajas.bus() }
    }

    /// Pone una orden en la ranura y toca el timbre.
    pub fn enviar(&mut self, regs: &Registros, ranura: usize, entrada: &[u8], largo_salida: usize) -> Result<(), Fallo> {
        let tope = EN_LINEA + BUZONES * DATOS;
        if entrada.len() > tope || largo_salida > tope || entrada.len() < 2 {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("una orden de {} bytes de entrada y {} de salida no cabe", entrada.len(), largo_salida),
            ));
        }
        if self.rota {
            return Err(Fallo::protocolo("la cola de órdenes quedó rota por una orden sin respuesta"));
        }
        self.testigo = self.testigo.wrapping_add(1).max(1);
        let testigo = self.testigo;
        let en = ranura << self.log_paso;
        let Some(r) = self.ranuras.get_mut(ranura) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay esa ranura de órdenes"));
        };
        r.largo = largo_salida.max(EN_LINEA);
        r.operacion = u16::from_be_bytes([entrada[0], entrada[1]]);

        let resto = entrada.get(EN_LINEA..).unwrap_or(&[]);
        let entrada_bus = Self::encadenar(&r.entrada, resto.len(), testigo);
        for (i, trozo) in resto.chunks(DATOS).enumerate() {
            r.entrada.copiar_a(i * BUZON, trozo);
        }
        let salida_bus = Self::encadenar(&r.salida, r.largo - EN_LINEA, testigo);

        let mut e = [0u8; ENTRADA];
        poner_bytes(&mut e, 0x00, &[TRANSPORTE_PCI]);
        poner_bytes(&mut e, 0x04, &(entrada.len() as u32).to_be_bytes());
        poner_bytes(&mut e, 0x08, &entrada_bus.to_be_bytes());
        poner_bytes(&mut e, 0x10, &entrada[..entrada.len().min(EN_LINEA)]);
        poner_bytes(&mut e, 0x30, &salida_bus.to_be_bytes());
        poner_bytes(&mut e, 0x38, &(r.largo as u32).to_be_bytes());
        poner_bytes(&mut e, 0x3c, &[testigo]);
        // La firma: el XOR de la entrada entera, ya con el bit del hardware, da
        // 0xff.
        poner_bytes(&mut e, 0x3f, &[1]);
        let firma = !e.iter().fold(0u8, |a, b| a ^ b);
        poner_bytes(&mut e, 0x3d, &[firma]);
        self.pagina.copiar_a(en, &e[..ENTRADA - 1]);
        dma::publicar();
        // Del hardware: el bit 0 del último byte.
        self.pagina.escribir(en + 0x3f, 1u8);
        dma::barrera();
        regs.escribir32(TIMBRE, (1u32 << ranura).to_be());
        Ok(())
    }

    /// `true` cuando el firmware devolvió la entrada.
    pub fn terminada(&self, ranura: usize) -> bool {
        // SEGURIDAD: cualquier contenido es un `u8`.
        let estado: u8 = unsafe { self.pagina.leer((ranura << self.log_paso) + 0x3f) };
        estado & 1 == 0
    }

    /// La salida de la orden terminada, ya comprobada.
    pub fn recoger(&mut self, ranura: usize) -> Result<Vec<u8>, Fallo> {
        dma::recoger();
        let en = ranura << self.log_paso;
        let Some(r) = self.ranuras.get(ranura) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay esa ranura de órdenes"));
        };
        // SEGURIDAD: cualquier contenido es un `u8`.
        let entrega: u8 = unsafe { self.pagina.leer::<u8>(en + 0x3f) } >> 1;
        if entrega != 0 {
            return Err(Fallo::protocolo(format!(
                "la orden {:#x} no se entregó: {} ({:#x})",
                r.operacion,
                texto_entrega(entrega),
                entrega
            )));
        }
        let mut salida = alloc::vec![0u8; r.largo];
        self.pagina.copiar_de(en + 0x20, &mut salida[..EN_LINEA]);
        for (i, trozo) in salida[EN_LINEA..].chunks_mut(DATOS).enumerate() {
            r.salida.copiar_de(i * BUZON, trozo);
        }
        if salida[0] != 0 {
            return Err(Fallo::protocolo(format!(
                "la orden {:#x} falló: {} (estado {:#x}, síndrome {:#010x})",
                r.operacion,
                texto_estado(salida[0]),
                salida[0],
                be32(&salida, 4)
            )));
        }
        Ok(salida)
    }

    /// Da por perdida la orden en curso.
    pub fn abandonar(&mut self, ranura: usize) -> Fallo {
        self.rota = true;
        let operacion = self.ranuras.get(ranura).map_or(0, |r| r.operacion);
        Fallo::plazo(&format!("la orden {:#x}", operacion))
    }
}
