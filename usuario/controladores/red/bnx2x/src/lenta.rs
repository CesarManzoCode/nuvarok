//! El camino lento: las órdenes al microcódigo (cola SPQ), sus respuestas (cola
//! de sucesos EQ) y el bloque de estado por el que llegan, con las atenciones.

use alloc::format;

use controlador::pci::Dma;
use controlador::pci::dma::{self, Coherente};
use controlador::{Fallo, espera};

use crate::chip::Chip;
use crate::estado::{Bloques, Permiso, escribir_bytes};
use crate::hsi as h;
use crate::microcodigo::Microcodigo;
use crate::regs as r;

const PAGINA: usize = 4096;
const SUCESOS: u16 = (PAGINA / h::MEDIDA_event_ring_elem) as u16;
const ORDENES: u16 = (PAGINA / h::MEDIDA_eth_spe) as u16;
/// Cuánto se espera la respuesta a una orden.
const PLAZO_ORDEN: u64 = 5_000_000;

/// Partes de la memoria compartida con el microcódigo.
const ESTADO: usize = 0;
const EQ: usize = PAGINA;
const SPQ: usize = 2 * PAGINA;
/// Los datos de la orden en curso.
pub const DATOS: usize = 3 * PAGINA;
/// La petición de contadores y donde los deja.
pub const CUENTAS: usize = 4 * PAGINA;
const LARGO: usize = 6 * PAGINA;

/// Qué se espera después de una orden.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Respuesta {
    /// Un suceso de este código.
    Suceso(u32),
    /// La respuesta llega a la cola de recepción de la conexión.
    Cola,
}

/// Lo que trajo una vuelta por el bloque de estado.
#[derive(Clone, Copy, Default)]
pub struct Traido {
    pub atenciones: bool,
    pub sucesos: bool,
}

pub struct Lenta {
    pub mem: Coherente,
    /// Órdenes puestas y sucesos leídos.
    orden: u16,
    leido: u16,
    puesto: u16,
    indice: u16,
    pub indice_atencion: u16,
    /// El suceso que se espera ahora, y si ya llegó y con qué error.
    esperado: Option<u32>,
    llegado: Option<u8>,
    /// Peticiones de contadores contestadas.
    pub cuentas: u32,
    /// Una orden no se contestó: los datos siguen siendo del microcódigo.
    pub trabada: bool,
}

impl Lenta {
    pub fn nueva(dma: &Dma) -> Result<Lenta, Fallo> {
        Ok(Lenta {
            mem: dma.coherente(LARGO)?,
            orden: 0,
            leido: 0,
            puesto: 0,
            indice: 0,
            indice_atencion: 0,
            esperado: None,
            llegado: None,
            cuentas: 0,
            trabada: false,
        })
    }

    /// Vuelve al principio y prepara el bloque de estado y las colas.
    pub fn preparar(&mut self, c: &Chip, mc: &Microcodigo, b: &Bloques) {
        self.mem.poner_cero(0, LARGO);
        self.mem.escribir(ESTADO + h::host_sp_status_block__atten_status_block__status_block_id, b.defecto as u8);
        // El último hueco de la página de sucesos apunta otra vez a ella.
        let siguiente = EQ + PAGINA - h::MEDIDA_event_ring_elem;
        self.mem.escribir(siguiente + h::event_ring_elem__next_page__addr__hi, (self.mem.bus_en(EQ) >> 32) as u32);
        self.mem.escribir(siguiente + h::event_ring_elem__next_page__addr__lo, self.mem.bus_en(EQ) as u32);
        self.orden = 0;
        self.leido = 0;
        self.puesto = SUCESOS;
        self.indice = 0;
        self.indice_atencion = 0;
        self.esperado = None;
        self.llegado = None;
        self.trabada = false;
        dma::publicar();
        b.preparar_defecto(c, mc, self.mem.bus_en(ESTADO));
    }

    /// Le dice al microcódigo quién es esta función y dónde están sus colas.
    pub fn anunciar(&self, c: &mut Chip, mc: &Microcodigo) -> Result<(), Fallo> {
        let f = c.pfid;
        if c.e1x() {
            let en = r::BAR_TSTRORM_INTMEM + mc.iro(205).en(f);
            c.escribir_palabras(en, &[0; h::MEDIDA_tstorm_eth_function_common_config / 4]);
        } else {
            let n = if c.cuatro_puertos { f } else { c.vn() };
            let base = r::IGU_REG_STATISTIC_NUM_MESSAGE_SENT + r::BNX2X_IGU_STAS_MSG_VF_CNT * 4;
            c.escribir(base + n * 4, 0);
            c.escribir(base + r::BNX2X_IGU_STAS_MSG_PF_CNT * 4 + n * 4, 0);
        }
        for (base, pertenece, activa) in PROCESADORES {
            c.escribir8(base + mc.iro(pertenece).en(f), f as u8);
            c.escribir8(base + mc.iro(activa).en(f), 1);
        }
        let spq = self.mem.bus_en(SPQ);
        let en = r::XSEM_REG_FAST_MEMORY + mc.iro(30).en(f);
        c.escribir(en, spq as u32);
        c.escribir(en + 4, (spq >> 32) as u32);
        c.escribir(r::XSEM_REG_FAST_MEMORY + mc.iro(31).en(f), u32::from(self.orden));

        let mut d = [0u8; h::MEDIDA_event_ring_data];
        d[..8].copy_from_slice(&self.mem.bus_en(EQ).to_le_bytes());
        let en = h::event_ring_data__producer;
        d[en..en + 2].copy_from_slice(&self.puesto.to_le_bytes());
        d[h::event_ring_data__index_id] = r::HC_SP_INDEX_EQ_CONS as u8;
        d[h::event_ring_data__sb_id] = r::HC_SP_SB_ID as u8;
        escribir_bytes(c, r::BAR_CSTRORM_INTMEM + mc.iro(157).en2(f >> 1, f & 1), &d);
        Ok(())
    }

    /// Los procesadores dejan de atender a la función.
    pub fn olvidar(&self, c: &Chip, mc: &Microcodigo) {
        for (base, _, activa) in PROCESADORES {
            c.escribir8(base + mc.iro(activa).en(c.pfid), 0);
        }
        crate::estado::llenar(c, r::BAR_XSTRORM_INTMEM + mc.iro(32).en(c.pfid), mc.iro(32).largo);
    }

    /// Pone una orden en la cola. `datos` es la dirección (o el dato corto) que
    /// la acompaña.
    fn poner(&mut self, c: &Chip, mc: &Microcodigo, orden: u32, cid: u32, conexion: u32, datos: u64) {
        let en = SPQ + usize::from(self.orden) * h::MEDIDA_eth_spe;
        let quien = c.puerto() << 23 | c.vn() << r::BNX2X_SWCID_SHIFT | cid;
        self.mem.escribir(en + h::eth_spe__hdr__conn_and_cmd_data, orden << r::SPE_HDR_CMD_ID_SHIFT | quien);
        let tipo = conexion << r::SPE_HDR_CONN_TYPE_SHIFT | c.pfid << r::SPE_HDR_FUNCTION_ID_SHIFT;
        self.mem.escribir(en + h::eth_spe__hdr__type, tipo as u16);
        self.mem.escribir(en + h::eth_spe__data__update_data_addr__lo, datos as u32);
        self.mem.escribir(en + h::eth_spe__data__update_data_addr__hi, (datos >> 32) as u32);
        // El último hueco también se usa; después se vuelve al primero.
        self.orden = if self.orden == ORDENES - 1 { 0 } else { self.orden + 1 };
        dma::publicar();
        c.escribir16(r::BAR_XSTRORM_INTMEM + mc.iro(31).en(c.pfid), self.orden);
        c.leer(r::BAR_XSTRORM_INTMEM + mc.iro(31).en(c.pfid) & !3);
    }

    /// Los datos de la próxima orden, en ceros.
    pub fn datos(&self, largo: usize) -> &Coherente {
        self.mem.poner_cero(DATOS, largo);
        &self.mem
    }

    pub fn bus_datos(&self) -> u64 {
        self.mem.bus_en(DATOS)
    }

    /// Pide los contadores; la respuesta se cuenta en `cuentas`.
    pub fn pedir_cuentas(&mut self, c: &Chip, mc: &Microcodigo) {
        let bus = self.mem.bus_en(CUENTAS);
        self.poner(c, mc, r::RAMROD_CMD_ID_COMMON_STAT_QUERY, 0, r::NONE_CONNECTION_TYPE, bus);
    }

    /// Manda una orden y espera su respuesta. `mirar` recoge lo que vaya
    /// llegando a la cola de la conexión y dice si ya contestó.
    #[allow(clippy::too_many_arguments)]
    pub fn mandar(
        &mut self,
        c: &Chip,
        mc: &Microcodigo,
        b: &Bloques,
        orden: u32,
        cid: u32,
        conexion: u32,
        datos: u64,
        respuesta: Respuesta,
        mirar: &mut dyn FnMut() -> bool,
    ) -> Result<(), Fallo> {
        if self.trabada {
            return Err(Fallo::protocolo("el microcódigo no contestó a una orden anterior"));
        }
        self.llegado = None;
        self.esperado = match respuesta {
            Respuesta::Suceso(s) => Some(s),
            Respuesta::Cola => None,
        };
        self.poner(c, mc, orden, cid, conexion, datos);
        let listo = espera::hasta(PLAZO_ORDEN, || {
            self.recoger(c, mc, b);
            mirar() && respuesta == Respuesta::Cola || self.llegado.is_some()
        });
        self.esperado = None;
        if !listo {
            self.trabada = true;
            return Err(Fallo::plazo(&format!("el microcódigo no contestó a la orden {:#x} de la conexión {}", orden, cid)));
        }
        match self.llegado.take() {
            Some(e) if e != 0 => {
                Err(Fallo::protocolo(format!("el microcódigo rechazó la orden {:#x} de la conexión {}: {}", orden, cid, e)))
            }
            _ => Ok(()),
        }
    }

    fn leer16(&self, en: usize) -> u16 {
        let palabra = self.mem.leer32(en & !3);
        (palabra >> (8 * (en & 3))) as u16
    }

    /// Las atenciones pedidas y las ya acusadas.
    pub fn atenciones(&self) -> (u32, u32) {
        (
            self.mem.leer32(ESTADO + h::host_sp_status_block__atten_status_block__attn_bits),
            self.mem.leer32(ESTADO + h::host_sp_status_block__atten_status_block__attn_bits_ack),
        )
    }

    /// Lee los sucesos nuevos y los acusa. Las atenciones solo las señala.
    pub fn recoger(&mut self, c: &Chip, mc: &Microcodigo, b: &Bloques) -> Traido {
        dma::recoger();
        let mut traido = Traido::default();
        let atencion = self.leer16(ESTADO + h::host_sp_status_block__atten_status_block__attn_bits_index);
        traido.atenciones = atencion != self.indice_atencion;
        let indice = self.leer16(ESTADO + h::host_sp_status_block__sp_sb__running_index);
        if indice == self.indice {
            return traido;
        }
        self.indice = indice;
        dma::recoger();
        traido.sucesos = self.leer_sucesos(c, mc);
        b.acusar(c, b.defecto, r::USTORM_ID, indice, Permiso::Igual, true);
        traido
    }

    /// Las atenciones ya se atendieron: vuelve a habilitar el bloque.
    pub fn cerrar(&mut self, c: &Chip, b: &Bloques) {
        b.acusar(c, b.defecto, r::ATTENTION_ID, self.indice_atencion, Permiso::Habilitar, true);
    }

    pub fn anotar_atencion(&mut self) {
        self.indice_atencion = self.leer16(ESTADO + h::host_sp_status_block__atten_status_block__attn_bits_index);
    }

    fn leer_sucesos(&mut self, c: &Chip, mc: &Microcodigo) -> bool {
        const ULTIMO: u16 = SUCESOS - 1;
        let siguiente = |x: u16| if x & ULTIMO == ULTIMO - 1 { x.wrapping_add(2) } else { x.wrapping_add(1) };
        let en = ESTADO + h::host_sp_status_block__sp_sb__index_values + 2 * r::HC_SP_INDEX_EQ_CONS as usize;
        let mut hasta = self.leer16(en);
        if hasta & ULTIMO == ULTIMO {
            hasta = hasta.wrapping_add(1);
        }
        let antes = self.leido;
        // Nunca más de una vuelta, diga lo que diga el índice.
        for _ in 0..SUCESOS {
            if self.leido == hasta {
                break;
            }
            let base = EQ + usize::from(self.leido & ULTIMO) * h::MEDIDA_event_ring_elem;
            let palabra = self.mem.leer32(base);
            let codigo = palabra & 0xff;
            if codigo == r::EVENT_RING_OPCODE_STAT_QUERY {
                self.cuentas = self.cuentas.wrapping_add(1);
            }
            if self.esperado == Some(codigo) {
                self.llegado = Some((palabra >> 8) as u8);
            }
            self.leido = siguiente(self.leido);
            self.puesto = siguiente(self.puesto);
        }
        if self.leido == antes {
            return false;
        }
        dma::publicar();
        let f = c.pfid;
        c.escribir16(r::BAR_CSTRORM_INTMEM + mc.iro(158).en2(f >> 1, f & 1), self.puesto);
        true
    }
}

/// De cada procesador: su memoria, a quién pertenece la función y si está viva.
const PROCESADORES: [(u32, usize, usize); 4] = [
    (r::BAR_XSTRORM_INTMEM, 48, 47),
    (r::BAR_CSTRORM_INTMEM, 154, 153),
    (r::BAR_TSTRORM_INTMEM, 108, 107),
    (r::BAR_USTRORM_INTMEM, 183, 182),
];

/// Lo que hace falta para mandar una orden que contesta con un suceso.
pub struct Ordenes<'a> {
    pub c: &'a Chip,
    pub mc: &'a Microcodigo,
    pub b: &'a Bloques,
    pub lenta: &'a mut Lenta,
}

impl Ordenes<'_> {
    /// Los datos de la orden ya están en `DATOS`.
    pub fn mandar(&mut self, orden: u32, conexion: u32, suceso: u32) -> Result<(), Fallo> {
        let datos = self.lenta.bus_datos();
        let respuesta = Respuesta::Suceso(suceso);
        self.lenta.mandar(self.c, self.mc, self.b, orden, 0, conexion, datos, respuesta, &mut || false)
    }

    /// La función empieza a trabajar.
    pub fn empezar(&mut self) -> Result<(), Fallo> {
        let m = self.lenta.datos(h::MEDIDA_function_start_data);
        m.escribir(DATOS + h::function_start_data__function_mode, r::SINGLE_FUNCTION as u8);
        m.escribir(DATOS + h::function_start_data__path_id, self.c.camino() as u8);
        let cos = if self.c.e1x() { r::FW_WRR } else { r::STATIC_COS };
        m.escribir(DATOS + h::function_start_data__network_cos_mode, cos as u8);
        m.escribir(DATOS + h::function_start_data__dmae_cmd_id, r::BNX2X_FW_DMAE_C as u8);
        m.escribir(DATOS + h::function_start_data__inner_rss, 1u8);
        m.escribir(DATOS + h::function_start_data__sd_vlan_eth_type, 0x8100u16);
        self.mandar(r::RAMROD_CMD_ID_COMMON_FUNCTION_START, r::NONE_CONNECTION_TYPE, r::EVENT_RING_OPCODE_FUNCTION_START)
    }

    pub fn terminar(&mut self) -> Result<(), Fallo> {
        self.lenta.datos(8);
        self.mandar(r::RAMROD_CMD_ID_COMMON_FUNCTION_STOP, r::NONE_CONNECTION_TYPE, r::EVENT_RING_OPCODE_FUNCTION_STOP)
    }
}
