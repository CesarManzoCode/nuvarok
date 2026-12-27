//! Una cola: su bloque de estado, los anillos de recepción y de envío y las
//! órdenes que la abren y la cierran.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use controlador::familias::red::{Envio, ErrorTx, Suma, SumaEnvio, Trama};
use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Dma, Registros};
use controlador::{Con, Fallo};

use crate::chip::Chip;
use crate::estado::{ALINEADO, Bloques, Permiso};
use crate::hsi as h;
use crate::inicio::Paginas;
use crate::lenta::{DATOS, Lenta, Respuesta};
use crate::microcodigo::Microcodigo;
use crate::regs as r;

const PAGINA: usize = 4096;
const PAGINAS_RX: usize = 2;
/// La cola de completados tiene 8 páginas por cada una de búferes.
const PAGINAS_RCQ: usize = 8 * PAGINAS_RX;
const PAGINAS_TX: usize = 4;
/// Entradas de cada página; las últimas llevan la dirección de la siguiente.
const RX_POR_PAGINA: u16 = 512;
const RCQ_POR_PAGINA: u16 = 64;
const TX_POR_PAGINA: u16 = 256;

const ESTADO: usize = 0;
const RX: usize = PAGINA;
const RCQ: usize = RX + PAGINAS_RX * PAGINA;
const TX: usize = RCQ + PAGINAS_RCQ * PAGINA;
const LARGO: usize = TX + PAGINAS_TX * PAGINA;

/// Búferes de recepción: los que caben en los anillos y, con tramas grandes,
/// los que caben en esta memoria.
const BUFERES: usize = 1000;
const MEMORIA_RX: usize = 4 << 20;
const BLOQUE_RX: usize = 64 << 10;
/// Los bytes por enviar van seguidos en un anillo propio.
const MEMORIA_TX: usize = 256 << 10;
/// Descriptores que pueden estar en uso, y los que gasta como mucho una trama.
const MAX_TX: u16 = (TX_POR_PAGINA - 1) * PAGINAS_TX as u16 - 2;
const POR_TRAMA: u16 = 5;
/// Lo más que se manda a partir en segmentos.
pub const MAX_SEGMENTAR: usize = 0xe000;
/// Cabecera Ethernet, dos etiquetas y la de LLC.
const CABECERAS: usize = 14 + 8 + 8;
/// Tramas guardadas mientras se espera una orden; el resto se pierde.
const GUARDADAS: usize = 1024;
/// Cada cuántos microsegundos avisa como mucho.
const RITMO_RX: u32 = 24;
const RITMO_TX: u32 = 48;
/// Bloques de la memoria de paso que el chip reserva a un puerto.
const BRB_E3: u16 = 512;
const BRB: u16 = 1024;

const VLAN: u16 = 0x8100;
const TCP: u8 = 6;
const UDP: u8 = 17;

/// Una petición de envío ya mirada.
#[derive(Default)]
struct Pedido {
    banderas: u8,
    /// Bytes de cabeceras, si hay que partir la trama.
    cabeceras: usize,
    /// El descriptor de análisis, que cambia con la generación.
    analisis: [u32; 4],
}

/// Lo que ocupa cada trama enviada hasta que el chip termina con ella.
struct EnVuelo {
    descriptores: u16,
    bytes: usize,
}

/// Lo que hace falta saber para abrir una cola.
pub struct Apertura {
    pub mtu: u16,
    pub quitar_vlan: bool,
    /// El cliente de la primera cola.
    pub primero: u32,
}

pub struct Cola {
    /// Su número, que también es el de su conexión.
    pub n: u32,
    /// Con qué número la conoce el microcódigo.
    pub cliente: u32,
    zona: u32,
    pub estadistica: u32,
    mem: Coherente,
    bloques: Vec<Coherente>,
    por_bloque: usize,
    largo_bufer: usize,
    buferes: usize,
    /// Dónde se le dice al chip qué búferes hay.
    productores: u32,
    rx_puesto: u16,
    cq_puesto: u16,
    cq_leido: u16,
    /// El búfer de la próxima trama: se llenan y se devuelven en orden.
    bufer: usize,
    pub quitar_vlan: bool,
    tramas: Vec<Trama>,
    /// La orden que contestó el microcódigo por esta cola, y si con error.
    contesto: Option<(u32, bool)>,
    datos_tx: Coherente,
    escribir_en: usize,
    libres: usize,
    tx_puesto: u16,
    tx_en_uso: u16,
    paquetes: u16,
    pub enviados: u16,
    en_vuelo: VecDeque<EnVuelo>,
    /// El microcódigo la tiene abierta.
    pub abierta: bool,
    pub errores_rx: u64,
    pub perdidas: u64,
    pub raros: u64,
    /// Hasta dónde había enviado en la revisión anterior.
    pub visto: u16,
    pub quieta: u32,
}

fn siguiente(x: u16, por_pagina: u16, reservadas: u16) -> u16 {
    let ultima = por_pagina - reservadas - 1;
    if x & (por_pagina - 1) == ultima { x.wrapping_add(1 + reservadas) } else { x.wrapping_add(1) }
}

fn siguiente_rx(x: u16) -> u16 {
    siguiente(x, RX_POR_PAGINA, 2)
}

fn siguiente_rcq(x: u16) -> u16 {
    siguiente(x, RCQ_POR_PAGINA, 1)
}

fn siguiente_tx(x: u16) -> u16 {
    siguiente(x, TX_POR_PAGINA, 1)
}

fn leer16(d: &[u8], en: usize) -> Option<u16> {
    d.get(en..en + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

/// La suma en complemento a uno de `datos`, sin invertir.
fn sumar(datos: &[u8]) -> u16 {
    let mut s = 0u32;
    for b in datos.chunks(2) {
        s += u32::from(b[0]) << 8 | b.get(1).map_or(0, |x| u32::from(*x));
        s = (s & 0xffff) + (s >> 16);
    }
    s as u16
}

/// El byte con que el chip comprueba que un contexto es de quien dice.
fn sello(conexion: u32, region: u32) -> u8 {
    let dato = conexion << 8 | region << 4 | r::ETH_CONNECTION_TYPE;
    let mut c = 0xffu8;
    for b in dato.to_be_bytes() {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { c << 1 ^ 7 } else { c << 1 };
        }
    }
    0x80 | c & 0x7f
}

impl Cola {
    pub fn nueva(c: &Chip, b: &Bloques, dma: &Dma, n: u32, mtu: u16) -> Result<Cola, Fallo> {
        let linea = 1usize << ALINEADO;
        let largo_bufer = (linea + 2 + CABECERAS + usize::from(mtu) + linea).next_multiple_of(linea);
        let por_bloque = (BLOQUE_RX / largo_bufer).max(1);
        let buferes = BUFERES.min(MEMORIA_RX / largo_bufer);
        let mut bloques = Vec::new();
        for _ in 0..buferes.div_ceil(por_bloque) {
            bloques.push(dma.coherente(por_bloque * largo_bufer).con("los búferes de recepción")?);
        }
        // Los E1x cuentan los clientes por puerto; los demás, por bloque de estado.
        let (cliente, zona, estadistica) = if c.e1x() {
            let cliente = (c.vn() << 2) + n;
            (cliente, cliente + c.puerto() * r::ETH_MAX_RX_CLIENTS_E1H, cliente + c.puerto() * r::FP_SB_MAX_E1x)
        } else {
            (b.base_mc + n, b.base_mc + n, b.base_mc + n)
        };
        Ok(Cola {
            n,
            cliente,
            zona,
            estadistica,
            mem: dma.coherente(LARGO).con("los anillos de una cola")?,
            bloques,
            por_bloque,
            largo_bufer,
            buferes,
            productores: 0,
            rx_puesto: 0,
            cq_puesto: 0,
            cq_leido: 0,
            bufer: 0,
            quitar_vlan: false,
            tramas: Vec::new(),
            contesto: None,
            datos_tx: dma.coherente(MEMORIA_TX).con("los datos por enviar")?,
            escribir_en: 0,
            libres: MEMORIA_TX,
            tx_puesto: 0,
            tx_en_uso: 0,
            paquetes: 0,
            enviados: 0,
            en_vuelo: VecDeque::new(),
            abierta: false,
            errores_rx: 0,
            perdidas: 0,
            raros: 0,
            visto: 0,
            quieta: 0,
        })
    }

    fn escribir_direccion(&self, en: usize, bus: u64) {
        self.mem.escribir(en, bus as u32);
        self.mem.escribir(en + 4, (bus >> 32) as u32);
    }

    fn lugar(&self, k: usize) -> Option<(&Coherente, usize)> {
        self.bloques.get(k / self.por_bloque).map(|b| (b, k % self.por_bloque * self.largo_bufer))
    }

    /// Le devuelve al chip el búfer `k` por el próximo descriptor.
    fn poner_bufer(&mut self, k: usize) {
        if let Some((bloque, d)) = self.lugar(k) {
            let bus = bloque.bus_en(d);
            let i = usize::from(self.rx_puesto) % (PAGINAS_RX * usize::from(RX_POR_PAGINA));
            self.escribir_direccion(RX + 8 * i, bus);
        }
        self.rx_puesto = siguiente_rx(self.rx_puesto);
    }

    /// Prepara el bloque de estado y los anillos, con el chip ya iniciado.
    pub fn preparar(&mut self, c: &Chip, mc: &Microcodigo, b: &Bloques) {
        self.mem.poner_cero(0, LARGO);
        for p in 0..PAGINAS_RX {
            let otra = self.mem.bus_en(RX + (p + 1) % PAGINAS_RX * PAGINA);
            self.escribir_direccion(RX + (p + 1) * PAGINA - 16, otra);
        }
        for i in 0..PAGINAS_RCQ * usize::from(RCQ_POR_PAGINA) {
            self.mem.escribir(RCQ + i * h::MEDIDA_eth_fast_path_rx_cqe + h::eth_fast_path_rx_cqe__marker, u32::MAX);
        }
        for p in 0..PAGINAS_RCQ {
            let otra = self.mem.bus_en(RCQ + (p + 1) % PAGINAS_RCQ * PAGINA);
            self.escribir_direccion(RCQ + (p + 1) * PAGINA - h::MEDIDA_eth_fast_path_rx_cqe, otra);
        }
        for p in 0..PAGINAS_TX {
            let otra = self.mem.bus_en(TX + (p + 1) % PAGINAS_TX * PAGINA);
            self.escribir_direccion(TX + (p + 1) * PAGINA - h::MEDIDA_eth_tx_start_bd, otra);
        }
        self.rx_puesto = 0;
        self.cq_puesto = 0;
        self.cq_leido = 0;
        self.bufer = 0;
        for k in 0..self.buferes {
            self.poner_bufer(k);
            self.cq_puesto = siguiente_rcq(self.cq_puesto);
        }
        self.escribir_en = 0;
        self.libres = MEMORIA_TX;
        self.tx_puesto = 0;
        self.tx_en_uso = 0;
        self.paquetes = 0;
        self.enviados = 0;
        self.en_vuelo.clear();
        self.tramas.clear();
        self.contesto = None;
        self.visto = 0;
        self.quieta = 0;
        dma::publicar();
        b.preparar(c, mc, self.n, self.mem.bus_en(ESTADO));
        self.productores =
            r::BAR_USTRORM_INTMEM + if c.e1x() { mc.iro(216).en2(c.puerto(), self.cliente) } else { mc.iro(217).en(self.zona) };
        self.publicar_buferes(c);
        if c.e1() && self.n == 0 {
            // El 57710 lee de aquí la cola de completados de la primera.
            let en = r::BAR_USTRORM_INTMEM + mc.iro(186).en(c.pfid);
            let bus = self.mem.bus_en(RCQ);
            c.escribir(en, bus as u32);
            c.escribir(en + 4, (bus >> 32) as u32);
        }
    }

    fn publicar_buferes(&self, c: &Chip) {
        dma::publicar();
        c.escribir(self.productores, u32::from(self.rx_puesto) << 16 | u32::from(self.cq_puesto));
        c.escribir(self.productores + 4, 0);
    }

    // Órdenes.

    fn ordenar(
        &mut self,
        c: &Chip,
        mc: &Microcodigo,
        b: &Bloques,
        lenta: &mut Lenta,
        orden: u32,
        datos: u64,
    ) -> Result<(), Fallo> {
        self.contesto = None;
        let n = self.n;
        lenta.mandar(c, mc, b, orden, n, r::ETH_CONNECTION_TYPE, datos, Respuesta::Cola, &mut || {
            self.recoger(c, GUARDADAS, true);
            self.contesto.is_some_and(|(cual, _)| cual == orden)
        })?;
        match self.contesto.take() {
            Some((_, true)) => Err(Fallo::protocolo(format!("el microcódigo rechazó la orden {:#x} de la cola {}", orden, n))),
            _ => Ok(()),
        }
    }

    /// La abre en el microcódigo. Queda sin recibir nada hasta poner filtros.
    pub fn abrir(
        &mut self,
        c: &Chip,
        mc: &Microcodigo,
        b: &Bloques,
        lenta: &mut Lenta,
        paginas: &Paginas,
        como: &Apertura,
    ) -> Result<(), Fallo> {
        b.acusar(c, b.base + self.n, r::USTORM_ID, 0, Permiso::Habilitar, false);
        b.ritmo(c, mc, self.n, r::HC_INDEX_ETH_RX_CQ_CONS, RITMO_RX);
        b.ritmo(c, mc, self.n, r::HC_INDEX_ETH_TX_CQ_CONS_COS0, RITMO_TX);
        let conexion = c.puerto() << 23 | c.vn() << r::BNX2X_SWCID_SHIFT | self.n;
        paginas.escribir_contexto8(
            self.n,
            h::eth_context__xstorm_ag_context__cdu_reserved,
            sello(conexion, r::CDU_REGION_NUMBER_XCM_AG),
        );
        paginas.escribir_contexto8(
            self.n,
            h::eth_context__ustorm_ag_context__cdu_usage,
            sello(conexion, r::CDU_REGION_NUMBER_UCM_AG),
        );

        let bloque = (b.base_mc + self.n) as u8;
        let primero = self.cliente == como.primero;
        let m = lenta.datos(h::MEDIDA_client_init_ramrod_data);
        let p8 = |en: usize, v: u8| m.escribir(DATOS + en, v);
        let p16 = |en: usize, v: u16| m.escribir(DATOS + en, v);
        let bus = |en: usize, v: u64| {
            m.escribir(DATOS + en, v as u32);
            m.escribir(DATOS + en + 4, (v >> 32) as u32);
        };
        p8(h::client_init_ramrod_data__general__client_id, self.cliente as u8);
        p8(h::client_init_ramrod_data__general__statistics_counter_id, self.estadistica as u8);
        p8(h::client_init_ramrod_data__general__statistics_en_flg, 1);
        p8(h::client_init_ramrod_data__general__statistics_zero_flg, 1);
        p8(h::client_init_ramrod_data__general__activate_flg, 1);
        p8(h::client_init_ramrod_data__general__sp_client_id, self.cliente as u8);
        p16(h::client_init_ramrod_data__general__mtu, como.mtu);
        p8(h::client_init_ramrod_data__general__func_id, c.pfid as u8);
        p8(h::client_init_ramrod_data__general__traffic_type, r::LLFC_TRAFFIC_TYPE_NW as u8);
        p8(h::client_init_ramrod_data__general__fp_hsi_ver, r::ETH_FP_HSI_VER_2 as u8);

        p8(h::client_init_ramrod_data__rx__cache_line_alignment_log_size, ALINEADO as u8);
        p8(h::client_init_ramrod_data__rx__client_qzone_id, self.zona as u8);
        p8(h::client_init_ramrod_data__rx__inner_vlan_removal_enable_flg, u8::from(como.quitar_vlan));
        p8(h::client_init_ramrod_data__rx__status_block_id, bloque);
        p8(h::client_init_ramrod_data__rx__rx_sb_index_number, r::HC_INDEX_ETH_RX_CQ_CONS as u8);
        let agrupar = if c.e1() { r::ETH_MAX_AGGREGATION_QUEUES_E1 } else { r::ETH_MAX_AGGREGATION_QUEUES_E1H_E2 };
        p8(h::client_init_ramrod_data__rx__max_tpa_queues, agrupar as u8);
        p16(h::client_init_ramrod_data__rx__max_bytes_on_bd, (CABECERAS + usize::from(como.mtu)) as u16);
        p8(h::client_init_ramrod_data__rx__approx_mcast_engine_id, c.pfid as u8);
        p8(h::client_init_ramrod_data__rx__rss_engine_id, c.pfid as u8);
        bus(h::client_init_ramrod_data__rx__bd_page_base, self.mem.bus_en(RX));
        bus(h::client_init_ramrod_data__rx__cqe_page_base, self.mem.bus_en(RCQ));
        p8(h::client_init_ramrod_data__rx__is_leading_rss, u8::from(primero));
        p8(h::client_init_ramrod_data__rx__is_approx_mcast, u8::from(primero));
        let nada = r::CLIENT_INIT_RX_DATA_UCAST_DROP_ALL | r::CLIENT_INIT_RX_DATA_MCAST_DROP_ALL;
        p16(h::client_init_ramrod_data__rx__state, nada as u16);
        if !c.e1() {
            // Desde cuándo pediría pausa por falta de sitio, si se le activara.
            let brb = if c.e3() { BRB_E3 } else { BRB };
            let caen = (3 + 8 + agrupar) as u16;
            let huecos = |utiles: u16, saltos: u16| brb + brb.div_ceil(utiles) * saltos + caen;
            let (rx, cq) = (huecos(RX_POR_PAGINA - 2, 2), huecos(RCQ_POR_PAGINA - 1, 1));
            p16(h::client_init_ramrod_data__rx__bd_pause_thr_low, rx);
            p16(h::client_init_ramrod_data__rx__bd_pause_thr_high, rx + 100);
            p16(h::client_init_ramrod_data__rx__cqe_pause_thr_low, cq);
            p16(h::client_init_ramrod_data__rx__cqe_pause_thr_high, cq + 100);
            p16(h::client_init_ramrod_data__rx__rx_cos_mask, 1);
        }

        p8(h::client_init_ramrod_data__tx__tx_status_block_id, bloque);
        p8(h::client_init_ramrod_data__tx__tx_sb_index_number, r::HC_INDEX_ETH_TX_CQ_CONS_COS0 as u8);
        p8(h::client_init_ramrod_data__tx__tss_leading_client_id, como.primero as u8);
        bus(h::client_init_ramrod_data__tx__tx_bd_page_base, self.mem.bus_en(TX));
        p8(h::client_init_ramrod_data__tx__tunnel_lso_inc_ip_id, 1);
        p8(h::client_init_ramrod_data__tx__tunnel_non_lso_pcsum_location, r::CSUM_ON_PKT as u8);

        self.quitar_vlan = como.quitar_vlan;
        let datos = lenta.bus_datos();
        self.ordenar(c, mc, b, lenta, r::RAMROD_CMD_ID_ETH_CLIENT_SETUP, datos)?;
        self.abierta = true;
        Ok(())
    }

    /// Cambia si el chip quita la etiqueta de VLAN de lo recibido.
    pub fn cambiar_vlan(
        &mut self,
        c: &Chip,
        mc: &Microcodigo,
        b: &Bloques,
        lenta: &mut Lenta,
        quitar: bool,
    ) -> Result<(), Fallo> {
        let m = lenta.datos(h::MEDIDA_client_update_ramrod_data);
        m.escribir(DATOS + h::client_update_ramrod_data__client_id, self.cliente as u8);
        m.escribir(DATOS + h::client_update_ramrod_data__func_id, c.pfid as u8);
        m.escribir(DATOS + h::client_update_ramrod_data__inner_vlan_removal_enable_flg, u8::from(quitar));
        m.escribir(DATOS + h::client_update_ramrod_data__inner_vlan_removal_change_flg, 1u8);
        let datos = lenta.bus_datos();
        self.ordenar(c, mc, b, lenta, r::RAMROD_CMD_ID_ETH_CLIENT_UPDATE, datos)?;
        self.quitar_vlan = quitar;
        Ok(())
    }

    /// La cierra: deja de recibir, termina la conexión y suelta su contexto.
    pub fn cerrar(&mut self, c: &Chip, mc: &Microcodigo, b: &Bloques, lenta: &mut Lenta) -> Result<(), Fallo> {
        if !self.abierta {
            return Ok(());
        }
        self.abierta = false;
        self.ordenar(c, mc, b, lenta, r::RAMROD_CMD_ID_ETH_HALT, u64::from(self.cliente))?;
        self.ordenar(c, mc, b, lenta, r::RAMROD_CMD_ID_ETH_TERMINATE, 0)?;
        let respuesta = Respuesta::Suceso(r::EVENT_RING_OPCODE_CFC_DEL);
        lenta.mandar(c, mc, b, r::RAMROD_CMD_ID_COMMON_CFC_DEL, self.n, r::NONE_CONNECTION_TYPE, 0, respuesta, &mut || false)
    }

    // Recepción.

    /// Lee lo que haya completado, hasta juntar `tope` tramas. Con `esperando`
    /// una orden no se detiene: lo que sobre se pierde. Devuelve si quedó algo.
    pub fn recoger(&mut self, c: &Chip, tope: usize, esperando: bool) -> bool {
        let entradas = PAGINAS_RCQ * usize::from(RCQ_POR_PAGINA);
        let mut queda = false;
        let mut leidas = 0;
        loop {
            let en = RCQ + usize::from(self.cq_leido) % entradas * h::MEDIDA_eth_fast_path_rx_cqe;
            if self.mem.leer32(en + h::eth_fast_path_rx_cqe__marker) != 0 {
                break;
            }
            if leidas == entradas || !esperando && self.tramas.len() >= tope {
                queda = true;
                break;
            }
            leidas += 1;
            dma::recoger();
            let mut e = [0u8; h::MEDIDA_eth_fast_path_rx_cqe];
            self.mem.copiar_de(en, &mut e);
            self.completado(&e, tope);
            self.mem.escribir(en + h::eth_fast_path_rx_cqe__marker, u32::MAX);
            self.cq_leido = siguiente_rcq(self.cq_leido);
            self.cq_puesto = siguiente_rcq(self.cq_puesto);
        }
        if leidas != 0 {
            self.publicar_buferes(c);
        }
        queda
    }

    fn completado(&mut self, e: &[u8; h::MEDIDA_eth_fast_path_rx_cqe], tope: usize) {
        let banderas = u32::from(e[h::eth_fast_path_rx_cqe__type_error_flags]);
        let tipo = banderas & r::ETH_FAST_PATH_RX_CQE_TYPE;
        if tipo == r::RX_ETH_CQE_TYPE_ETH_RAMROD {
            let en = h::common_ramrod_eth_rx_cqe__conn_and_cmd_data;
            let v = u32::from_le_bytes([e[en], e[en + 1], e[en + 2], e[en + 3]]);
            let error = banderas & r::COMMON_RAMROD_ETH_RX_CQE_ERROR != 0;
            self.contesto = Some((v >> r::COMMON_RAMROD_ETH_RX_CQE_CMD_ID_SHIFT, error));
            return;
        }
        if tipo != r::RX_ETH_CQE_TYPE_ETH_FASTPATH {
            // Principio o fin de una agrupación, que nunca se activa.
            self.raros = self.raros.wrapping_add(1);
            return;
        }
        let k = self.bufer;
        if let Some(t) = self.trama(e, banderas, k) {
            if self.tramas.len() < tope {
                self.tramas.push(t);
            } else {
                self.perdidas = self.perdidas.wrapping_add(1);
            }
        }
        self.bufer = if k + 1 >= self.buferes { 0 } else { k + 1 };
        self.poner_bufer(k);
    }

    fn trama(&mut self, e: &[u8; h::MEDIDA_eth_fast_path_rx_cqe], banderas: u32, k: usize) -> Option<Trama> {
        let p16 = |en: usize| u16::from_le_bytes([e[en], e[en + 1]]);
        let largo = usize::from(p16(h::eth_fast_path_rx_cqe__pkt_len_or_gro_seg_len));
        let margen = usize::from(e[h::eth_fast_path_rx_cqe__placement_offset]);
        let mala = banderas & r::ETH_FAST_PATH_RX_CQE_PHY_DECODE_ERR_FLG != 0;
        if mala || largo < 14 || margen + largo > self.largo_bufer {
            self.errores_rx = self.errores_rx.wrapping_add(1);
            return None;
        }
        let mut datos = Vec::new();
        if datos.try_reserve_exact(largo).is_err() {
            self.perdidas = self.perdidas.wrapping_add(1);
            return None;
        }
        datos.resize(largo, 0u8);
        let (bloque, d) = self.lugar(k)?;
        bloque.copiar_de(d + margen, &mut datos);
        let sin_mirar = u32::from(e[h::eth_fast_path_rx_cqe__status_flags])
            & (r::ETH_FAST_PATH_RX_CQE_IP_XSUM_NO_VALIDATION_FLG | r::ETH_FAST_PATH_RX_CQE_L4_XSUM_NO_VALIDATION_FLG);
        let mal = banderas & (r::ETH_FAST_PATH_RX_CQE_IP_BAD_XSUM_FLG | r::ETH_FAST_PATH_RX_CQE_L4_BAD_XSUM_FLG);
        // La IP sin mirar es lo normal en IPv6, que no lleva suma.
        let ipv6 = leer16(&datos, 12) == Some(0x86dd);
        let falta = sin_mirar & !(if ipv6 { r::ETH_FAST_PATH_RX_CQE_IP_XSUM_NO_VALIDATION_FLG } else { 0 });
        let quitada = u32::from(p16(h::eth_fast_path_rx_cqe__pars_flags)) & r::PARSING_FLAGS_VLAN != 0;
        Some(Trama {
            datos,
            suma: if falta == 0 && mal == 0 { Suma::Bien } else { Suma::SinComprobar },
            vlan: (self.quitar_vlan && quitada).then(|| p16(h::eth_fast_path_rx_cqe__vlan_tag)),
            cola: self.n as u16,
        })
    }

    pub fn tomar_tramas(&mut self) -> Vec<Trama> {
        core::mem::take(&mut self.tramas)
    }

    fn leer_estado(&self, en: usize) -> u16 {
        (self.mem.leer32(ESTADO + en & !3) >> (8 * (en & 3))) as u16
    }

    /// Calla su bloque y dice hasta dónde llega lo que se va a leer.
    pub fn callar(&self, c: &Chip, b: &Bloques) -> u16 {
        b.acusar(c, b.base + self.n, r::USTORM_ID, 0, Permiso::Callar, false);
        let indice = self.leer_estado(h::host_hc_status_block_e2__sb__running_index);
        dma::recoger();
        indice
    }

    /// Vuelve a pedir avisos desde lo que dijo `callar`.
    pub fn rearmar(&self, c: &Chip, b: &Bloques, indice: u16) {
        b.acusar(c, b.base + self.n, r::USTORM_ID, indice, Permiso::Habilitar, true);
    }

    // Envío.

    pub fn en_uso(&self) -> usize {
        self.en_vuelo.len()
    }

    /// Libera lo que el chip ya envió.
    pub fn liberar(&mut self) {
        let en = h::host_hc_status_block_e2__sb__index_values + 2 * r::HC_INDEX_ETH_TX_CQ_CONS_COS0 as usize;
        let hasta = self.leer_estado(en);
        while self.enviados != hasta {
            let Some(v) = self.en_vuelo.pop_front() else { break };
            self.enviados = self.enviados.wrapping_add(1);
            self.tx_en_uso = self.tx_en_uso.saturating_sub(v.descriptores);
            self.libres += v.bytes;
        }
    }

    pub fn enviar(&mut self, c: &Chip, timbres: &Registros, e: &Envio<'_>) -> Result<(), ErrorTx> {
        self.liberar();
        let pedido = if c.e1x() { pedido_e1x(e)? } else { pedido_e2(e)? };
        let largo = e.datos.len();
        if self.tx_en_uso + POR_TRAMA > MAX_TX {
            return Err(ErrorTx::ColaLlena);
        }
        // Si no cabe hasta el final de la memoria, se empieza por el principio.
        let ocupa = largo.next_multiple_of(64);
        let salto = if self.escribir_en + ocupa > MEMORIA_TX { MEMORIA_TX - self.escribir_en } else { 0 };
        if salto + ocupa > self.libres {
            return Err(ErrorTx::ColaLlena);
        }
        let en = if salto != 0 { 0 } else { self.escribir_en };
        self.datos_tx.copiar_a(en, e.datos);
        let bus = self.datos_tx.bus_en(en);
        self.escribir_en = (en + ocupa) % MEMORIA_TX;
        self.libres -= salto + ocupa;

        let descriptor = |i: u16| TX + usize::from(i) % (PAGINAS_TX * usize::from(TX_POR_PAGINA)) * h::MEDIDA_eth_tx_start_bd;
        let inicio = descriptor(self.tx_puesto);
        let partida = pedido.cabeceras != 0 && largo > pedido.cabeceras;
        let mut ultimo = siguiente_tx(self.tx_puesto);
        for (i, v) in pedido.analisis.iter().enumerate() {
            self.mem.escribir(descriptor(ultimo) + 4 * i, *v);
        }
        let mut cuantos = 2u16;
        if partida {
            // Las cabeceras y los datos van en descriptores distintos.
            ultimo = siguiente_tx(ultimo);
            let d = descriptor(ultimo);
            self.escribir_direccion(d + h::eth_tx_bd__addr_lo, bus + pedido.cabeceras as u64);
            self.mem.escribir(d + h::eth_tx_bd__total_pkt_bytes, 0u16);
            self.mem.escribir(d + h::eth_tx_bd__nbytes, (largo - pedido.cabeceras) as u16);
            self.mem.escribir(d + h::eth_tx_bd__nbytes + 2, 0u32);
            cuantos = 3;
        }
        let mut banderas = u32::from(pedido.banderas) | r::ETH_TX_BD_FLAGS_START_BD;
        // Sin etiqueta, el campo lleva la cuenta de tramas.
        let etiqueta = match e.vlan {
            Some(v) => {
                banderas |= r::X_ETH_OUTBAND_VLAN << r::ETH_TX_BD_FLAGS_VLAN_MODE_SHIFT;
                v
            }
            None => self.paquetes,
        };
        self.escribir_direccion(inicio + h::eth_tx_start_bd__addr_lo, bus);
        self.mem.escribir(inicio + h::eth_tx_start_bd__nbd, cuantos);
        let primeros = if partida { pedido.cabeceras } else { largo };
        self.mem.escribir(inicio + h::eth_tx_start_bd__nbytes, primeros as u16);
        self.mem.escribir(inicio + h::eth_tx_start_bd__vlan_or_ethertype, etiqueta);
        self.mem.escribir(inicio + h::eth_tx_start_bd__bd_flags, banderas as u8);
        self.mem.escribir(inicio + h::eth_tx_start_bd__general_data, (1 << r::ETH_TX_START_BD_HDR_NBDS_SHIFT) as u8);

        let sigue = siguiente_tx(ultimo);
        let gastados = sigue.wrapping_sub(self.tx_puesto);
        self.tx_puesto = sigue;
        self.tx_en_uso += gastados;
        self.paquetes = self.paquetes.wrapping_add(1);
        self.en_vuelo.push_back(EnVuelo { descriptores: gastados, bytes: salto + ocupa });
        dma::barrera();
        let timbre = self.n as usize * 8;
        timbres.escribir32(timbre, r::DOORBELL_HDR_DB_TYPE | u32::from(self.tx_puesto) << 16);
        Ok(())
    }
}

fn destino(datos: &[u8]) -> u32 {
    match datos.get(..6) {
        Some(m) if m.iter().all(|b| *b == 0xff) => r::BROADCAST_ADDRESS,
        Some(m) if m[0] & 1 != 0 => r::MULTICAST_ADDRESS,
        _ => r::UNICAST_ADDRESS,
    }
}

/// Lo que se saca de las cabeceras para pedir la suma: dónde empieza IP, si
/// lleva la etiqueta dentro y cuánto miden todas juntas.
struct Cabeceras {
    ip: usize,
    con_etiqueta: bool,
    l4: usize,
    total: usize,
}

fn cabeceras(e: &Envio<'_>, s: &SumaEnvio) -> Result<Cabeceras, ErrorTx> {
    let con_etiqueta = leer16(e.datos, 12) == Some(VLAN);
    let ip = if con_etiqueta { 18 } else { 14 };
    let l4 = usize::from(s.desde);
    let de_l4 = match s.protocolo {
        TCP => usize::from(e.datos.get(l4 + 12).ok_or(ErrorTx::Medida)? >> 4) * 4,
        UDP => 8,
        _ => return Err(ErrorTx::NoSoportado),
    };
    let minimo = if s.ipv6 { 40 } else { 20 };
    let total = l4 + de_l4;
    if l4 < ip + minimo || l4 % 2 != 0 || de_l4 < 8 || total > e.datos.len() {
        return Err(ErrorTx::NoSoportado);
    }
    // El campo de la suma tiene que estar donde lo pone cada protocolo.
    if usize::from(s.lugar) != l4 + if s.protocolo == TCP { 16 } else { 6 } {
        return Err(ErrorTx::NoSoportado);
    }
    Ok(Cabeceras { ip, con_etiqueta, l4, total })
}

fn banderas_de(e: &Envio<'_>, s: &SumaEnvio) -> u32 {
    let mut b = r::ETH_TX_BD_FLAGS_L4_CSUM;
    if s.ipv6 {
        b |= r::ETH_TX_BD_FLAGS_IPV6;
    }
    if s.protocolo == UDP {
        b |= r::ETH_TX_BD_FLAGS_IS_UDP;
    }
    if e.segmentar.is_some() {
        b |= r::ETH_TX_BD_FLAGS_SW_LSO;
    }
    b
}

/// El tamaño de segmento pedido, ya comprobado, o 0 si no hay que partir.
fn segmento(e: &Envio<'_>, cab: &Cabeceras) -> Result<u16, ErrorTx> {
    let Some(mss) = e.segmentar else { return Ok(0) };
    let tcp = e.suma.is_some_and(|s| s.protocolo == TCP);
    let ipv6 = e.suma.is_some_and(|s| s.ipv6);
    // Sin extensiones de IPv6 ni cabeceras que no quepan en un byte.
    if !tcp || mss == 0 || mss > 0x3fff || cab.total > 255 || ipv6 && cab.l4 != cab.ip + 40 {
        return Err(ErrorTx::NoSoportado);
    }
    if e.datos.len() <= cab.total {
        return Err(ErrorTx::Medida);
    }
    Ok(mss)
}

fn pedido_e2(e: &Envio<'_>) -> Result<Pedido, ErrorTx> {
    let mut p = Pedido::default();
    let mut v = destino(e.datos) << r::ETH_TX_PARSE_BD_E2_ETH_ADDR_TYPE_SHIFT;
    if let Some(s) = &e.suma {
        let cab = cabeceras(e, s)?;
        let mss = segmento(e, &cab)?;
        v |= (cab.l4 as u32 / 2) << r::ETH_TX_PARSE_BD_E2_L4_HDR_START_OFFSET_W_SHIFT
            & r::ETH_TX_PARSE_BD_E2_L4_HDR_START_OFFSET_W;
        if s.protocolo == TCP {
            v |= ((cab.total - cab.l4) as u32 / 4) << r::ETH_TX_PARSE_BD_E2_TCP_HDR_LENGTH_DW_SHIFT;
        }
        v |= u32::from(mss) << r::ETH_TX_PARSE_BD_E2_LSO_MSS_SHIFT;
        p.banderas = banderas_de(e, s) as u8;
        p.cabeceras = if mss != 0 { cab.total } else { 0 };
    } else if e.segmentar.is_some() {
        return Err(ErrorTx::NoSoportado);
    }
    p.analisis[h::eth_tx_parse_bd_e2__parsing_data / 4] = v;
    Ok(p)
}

fn pedido_e1x(e: &Envio<'_>) -> Result<Pedido, ErrorTx> {
    let mut p = Pedido::default();
    let mut b = [0u8; 16];
    let mut global = destino(e.datos) << r::ETH_TX_PARSE_BD_E1X_ETH_ADDR_TYPE_SHIFT;
    if let Some(s) = &e.suma {
        let cab = cabeceras(e, s)?;
        let mss = segmento(e, &cab)?;
        if cab.total > 255 {
            return Err(ErrorTx::NoSoportado);
        }
        let poner16 = |b: &mut [u8; 16], en: usize, v: u16| b[en..en + 2].copy_from_slice(&v.to_le_bytes());
        global |= cab.ip as u32 / 2;
        if cab.con_etiqueta {
            global |= r::ETH_TX_PARSE_BD_E1X_LLC_SNAP_EN;
        }
        b[h::eth_tx_parse_bd_e1x__ip_hlen_w] = ((cab.l4 - cab.ip) / 2) as u8;
        poner16(&mut b, h::eth_tx_parse_bd_e1x__total_hlen_w, (cab.total / 2) as u16);
        let mut suma = leer16(e.datos, usize::from(s.lugar)).ok_or(ErrorTx::Medida)?;
        if s.protocolo == UDP {
            // El chip suma como si fuera TCP, cuyo campo queda diez bytes más
            // allá: se descuenta lo que contaría de más antes de UDP.
            let antes = e.datos.get(cab.l4 - 10..cab.l4).ok_or(ErrorTx::Medida)?;
            let v = u32::from(suma) + u32::from(!sumar(antes));
            suma = ((v & 0xffff) + (v >> 16)) as u16;
        }
        if mss != 0 {
            let en = cab.l4;
            b[h::eth_tx_parse_bd_e1x__tcp_flags] = *e.datos.get(en + 13).ok_or(ErrorTx::Medida)?;
            poner16(&mut b, h::eth_tx_parse_bd_e1x__lso_mss, mss);
            let secuencia = e.datos.get(en + 4..en + 8).ok_or(ErrorTx::Medida)?;
            for (d, o) in b[h::eth_tx_parse_bd_e1x__tcp_send_seq..].iter_mut().zip(secuencia.iter().rev()) {
                *d = *o;
            }
            // La seudocabecera sin el largo, que cambia en cada segmento.
            let direcciones = if s.ipv6 {
                e.datos.get(cab.ip + 8..cab.ip + 40)
            } else {
                poner16(&mut b, h::eth_tx_parse_bd_e1x__ip_id, leer16(e.datos, cab.ip + 4).ok_or(ErrorTx::Medida)?);
                e.datos.get(cab.ip + 12..cab.ip + 20)
            };
            let v = u32::from(sumar(direcciones.ok_or(ErrorTx::Medida)?)) + u32::from(TCP);
            suma = ((v & 0xffff) + (v >> 16)) as u16;
            global |= r::ETH_TX_PARSE_BD_E1X_PSEUDO_CS_WITHOUT_LEN;
            p.cabeceras = cab.total;
        }
        poner16(&mut b, h::eth_tx_parse_bd_e1x__tcp_pseudo_csum, suma);
        p.banderas = banderas_de(e, s) as u8;
    } else if e.segmentar.is_some() {
        return Err(ErrorTx::NoSoportado);
    }
    b[h::eth_tx_parse_bd_e1x__global_data..][..2].copy_from_slice(&(global as u16).to_le_bytes());
    for (palabra, d) in p.analisis.iter_mut().zip(b.chunks_exact(4)) {
        *palabra = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    }
    Ok(p)
}
