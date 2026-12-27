//! Los contadores: los que lleva el microcódigo por cola y por puerto, y los
//! del MAC y la entrada del cable.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::Contadores;

use crate::chip::{Chip, Generacion};
use crate::cola::Cola;
use crate::hsi as h;
use crate::lenta::{CUENTAS, Lenta};
use crate::macs::Mac;
use crate::microcodigo::Microcodigo;
use crate::regs as r;

/// Dónde deja el microcódigo lo que se le pide, tras la petición.
const RESPUESTA: usize = CUENTAS + 4096;
const PUERTO: usize = RESPUESTA + h::MEDIDA_stats_counter;
const FUNCION: usize = PUERTO + h::MEDIDA_per_port_stats;
const COLAS: usize = FUNCION + h::MEDIDA_per_pf_stats;

/// Repasos sin respuesta tras los que se da por trabado al microcódigo.
const MUDO: u32 = 5;

/// Lo que se saca del MAC.
#[derive(Clone, Copy, Default)]
struct DelMac {
    crc: u64,
    alineacion: u64,
    cortas: u64,
    largas: u64,
    trozos: u64,
    eternas: u64,
    tx_internos: u64,
    tx_colisiones: u64,
    tx_perdidas: u64,
    pausas_rx: u64,
    pausas_tx: u64,
}

impl DelMac {
    fn cada(&mut self, otro: &DelMac, f: impl Fn(u64, u64) -> u64) {
        for (a, b) in [
            (&mut self.crc, otro.crc),
            (&mut self.alineacion, otro.alineacion),
            (&mut self.cortas, otro.cortas),
            (&mut self.largas, otro.largas),
            (&mut self.trozos, otro.trozos),
            (&mut self.eternas, otro.eternas),
            (&mut self.tx_internos, otro.tx_internos),
            (&mut self.tx_colisiones, otro.tx_colisiones),
            (&mut self.tx_perdidas, otro.tx_perdidas),
            (&mut self.pausas_rx, otro.pausas_rx),
            (&mut self.pausas_tx, otro.pausas_tx),
        ] {
            *a = f(*a, b);
        }
    }
}

/// Lo último que contó el microcódigo de una cola, para sumar solo lo nuevo.
#[derive(Clone, Copy, Default)]
struct DeCola {
    rx_bytes: u64,
    tx_bytes: u64,
    rx_tramas: u32,
    tx_tramas: u32,
    sin_bufer_t: u32,
    sin_bufer_u: u32,
    demasiado_grandes: u32,
    suma_mala: u32,
    sin_saltos: u32,
    tx_malas: u32,
}

#[derive(Default)]
pub struct Cuentas {
    total: Contadores,
    colas: Vec<DeCola>,
    puerto: [u32; 2],
    paso: [u32; 2],
    mac_antes: DelMac,
    mac: DelMac,
    descartadas: u64,
    filtradas: u64,
    desbordadas: u64,
    suma_mala: u64,
    demasiado_grandes: u64,
    /// La petición en curso, y cuántas respuestas había al hacerla.
    pedida: Option<u32>,
    turno: u16,
    /// Repasos que lleva sin contestar.
    atraso: u32,
}

fn sumar(total: &mut u64, antes: &mut u32, ahora: u32) {
    *total = total.wrapping_add(u64::from(ahora.wrapping_sub(*antes)));
    *antes = ahora;
}

fn direccion(lenta: &Lenta, en: usize, bus: u64) {
    lenta.mem.escribir(en, bus as u32);
    lenta.mem.escribir(en + 4, (bus >> 32) as u32);
}

impl Cuentas {
    /// Prepara la petición, con el microcódigo recién puesto y a cero.
    pub fn preparar(&mut self, c: &Chip, lenta: &Lenta, colas: &[Cola]) {
        self.colas = alloc::vec![DeCola::default(); colas.len()];
        self.puerto = [0; 2];
        self.paso = paso(c);
        self.mac_antes = DelMac::default();
        self.pedida = None;
        self.turno = 0;
        self.atraso = 0;
        lenta.mem.poner_cero(CUENTAS, 2 * 4096);
        lenta.mem.escribir(CUENTAS + h::stats_query_header__cmd_num, (2 + colas.len()) as u8);
        direccion(lenta, CUENTAS + h::stats_query_header__stats_counters_addrs, lenta.mem.bus_en(RESPUESTA));
        for i in 0..h::MEDIDA_stats_counter / 4 {
            lenta.mem.escribir(RESPUESTA + 4 * i, u32::MAX);
        }
        let consulta = |i: usize, clase: u32, indice: u32, donde: usize| {
            let en = CUENTAS + h::MEDIDA_stats_query_header + i * h::MEDIDA_stats_query_entry;
            lenta.mem.escribir(en + h::stats_query_entry__kind, clase as u8);
            lenta.mem.escribir(en + h::stats_query_entry__index, indice as u8);
            lenta.mem.escribir(en + h::stats_query_entry__funcID, c.pfid as u16);
            direccion(lenta, en + h::stats_query_entry__address, lenta.mem.bus_en(donde));
        };
        consulta(0, r::STATS_TYPE_PORT, c.puerto(), PUERTO);
        consulta(1, r::STATS_TYPE_PF, c.puerto(), FUNCION);
        for (i, q) in colas.iter().enumerate() {
            consulta(2 + i, r::STATS_TYPE_QUEUE, q.estadistica, COLAS + i * h::MEDIDA_per_queue_stats);
        }
    }

    /// Recoge la respuesta anterior y pide otra. `mac` es el que está en marcha,
    /// si esta función lleva el puerto.
    pub fn repasar(&mut self, c: &mut Chip, mc: &Microcodigo, lenta: &mut Lenta, mac: Option<Mac>) -> Result<(), Fallo> {
        self.recoger(lenta, mac.is_some());
        self.atraso = if self.pedida.is_some() { self.atraso + 1 } else { 0 };
        if self.atraso >= MUDO {
            lenta.trabada = true;
            return Err(Fallo::plazo("que el microcódigo entregara los contadores"));
        }
        if self.pedida.is_none() && !lenta.trabada {
            lenta.mem.escribir(CUENTAS + h::stats_query_header__drv_stats_counter, self.turno);
            self.pedida = Some(lenta.cuentas);
            lenta.pedir_cuentas(c, mc);
        }
        let ahora = paso(c);
        for (antes, v) in self.paso.iter_mut().zip(ahora) {
            sumar(&mut self.desbordadas, antes, v);
        }
        if let Some(mac) = mac {
            self.del_mac(c, mac)?;
        }
        Ok(())
    }

    /// Suma lo que dejó el microcódigo, si ya contestó entero.
    pub fn recoger(&mut self, lenta: &Lenta, duena: bool) {
        let Some(habia) = self.pedida else { return };
        if lenta.cuentas == habia {
            return;
        }
        // Cada procesador apunta la petición que contestó.
        let suyos = [
            h::stats_counter__xstats_counter,
            h::stats_counter__tstats_counter,
            h::stats_counter__ustats_counter,
            h::stats_counter__cstats_counter,
        ];
        let v32 = |en: usize| lenta.mem.leer32(en);
        if suyos.iter().any(|en| v32(RESPUESTA + en) as u16 != self.turno) {
            return;
        }
        controlador::pci::dma::recoger();
        self.pedida = None;
        self.turno = self.turno.wrapping_add(1);
        let v64 = |en: usize| u64::from(v32(en)) | u64::from(v32(en + 4)) << 32;
        for (i, q) in self.colas.iter_mut().enumerate() {
            let en = COLAS + i * h::MEDIDA_per_queue_stats;
            let t = en + h::per_queue_stats__tstorm_queue_statistics;
            let u = en + h::per_queue_stats__ustorm_queue_statistics;
            let x = en + h::per_queue_stats__xstorm_queue_statistics;
            let juntar = |campos: [usize; 3]| campos.into_iter().fold(0u32, |s, en| s.wrapping_add(v32(en)));
            let juntar64 = |campos: [usize; 3]| campos.into_iter().fold(0u64, |s, en| s.wrapping_add(v64(en)));
            let bytes = juntar64([
                t + h::tstorm_per_queue_stats__rcv_ucast_bytes,
                t + h::tstorm_per_queue_stats__rcv_mcast_bytes,
                t + h::tstorm_per_queue_stats__rcv_bcast_bytes,
            ]);
            self.total.rx_bytes = self.total.rx_bytes.wrapping_add(bytes.wrapping_sub(q.rx_bytes));
            q.rx_bytes = bytes;
            let bytes = juntar64([
                x + h::xstorm_per_queue_stats__ucast_bytes_sent,
                x + h::xstorm_per_queue_stats__mcast_bytes_sent,
                x + h::xstorm_per_queue_stats__bcast_bytes_sent,
            ]);
            self.total.tx_bytes = self.total.tx_bytes.wrapping_add(bytes.wrapping_sub(q.tx_bytes));
            q.tx_bytes = bytes;
            let sin_bufer = juntar([
                u + h::ustorm_per_queue_stats__ucast_no_buff_pkts,
                u + h::ustorm_per_queue_stats__mcast_no_buff_pkts,
                u + h::ustorm_per_queue_stats__bcast_no_buff_pkts,
            ]);
            // Las que no tuvieron búfer también las contó como recibidas.
            let recibidas = juntar([
                t + h::tstorm_per_queue_stats__rcv_ucast_pkts,
                t + h::tstorm_per_queue_stats__rcv_mcast_pkts,
                t + h::tstorm_per_queue_stats__rcv_bcast_pkts,
            ])
            .wrapping_sub(sin_bufer);
            sumar(&mut self.total.rx_tramas, &mut q.rx_tramas, recibidas);
            sumar(&mut self.total.rx_perdidas, &mut q.sin_bufer_u, sin_bufer);
            // Este es de 16 bits.
            let de_t = v32(t + h::tstorm_per_queue_stats__no_buff_discard) & 0xffff;
            let nuevas = de_t.wrapping_sub(q.sin_bufer_t) & 0xffff;
            self.total.rx_perdidas = self.total.rx_perdidas.wrapping_add(u64::from(nuevas));
            q.sin_bufer_t = de_t;
            let enviadas = juntar([
                x + h::xstorm_per_queue_stats__ucast_pkts_sent,
                x + h::xstorm_per_queue_stats__mcast_pkts_sent,
                x + h::xstorm_per_queue_stats__bcast_pkts_sent,
            ]);
            sumar(&mut self.total.tx_tramas, &mut q.tx_tramas, enviadas);
            let malas = v32(x + h::xstorm_per_queue_stats__error_drop_pkts);
            sumar(&mut self.total.tx_errores, &mut q.tx_malas, malas);
            let grandes = v32(t + h::tstorm_per_queue_stats__pkts_too_big_discard);
            sumar(&mut self.demasiado_grandes, &mut q.demasiado_grandes, grandes);
            sumar(&mut self.suma_mala, &mut q.suma_mala, v32(t + h::tstorm_per_queue_stats__checksum_discard));
            sumar(&mut self.descartadas, &mut q.sin_saltos, v32(t + h::tstorm_per_queue_stats__ttl0_discard));
        }
        if duena {
            let del_puerto = PUERTO + h::per_port_stats__tstorm_port_statistics;
            let [descartadas, filtradas] = &mut self.puerto;
            sumar(&mut self.descartadas, descartadas, v32(del_puerto + h::tstorm_per_port_stats__mac_discard));
            sumar(&mut self.filtradas, filtradas, v32(del_puerto + h::tstorm_per_port_stats__mac_filter_discard));
        }
    }

    fn del_mac(&mut self, c: &mut Chip, mac: Mac) -> Result<(), Fallo> {
        let p = c.puerto();
        match mac {
            Mac::Ninguno => {}
            Mac::Bmac => {
                let ahora = leer_bmac(c)?;
                // Cuentan desde que se encendió: si bajan, es que empezó de nuevo.
                let mut nuevas = ahora;
                nuevas.cada(&self.mac_antes, |v, antes| if v >= antes { v - antes } else { v });
                self.mac.cada(&nuevas, u64::wrapping_add);
                self.mac_antes = ahora;
            }
            Mac::Emac => {
                let base = if p != 0 { r::GRCBASE_EMAC1 } else { r::GRCBASE_EMAC0 };
                let rx = |campo: usize| u64::from(c.leer(base + r::EMAC_REG_EMAC_RX_STAT_AC + campo as u32));
                let tx = |campo: usize| {
                    let en = campo - h::emac_stats__tx_stat_ifhcoutoctets;
                    u64::from(c.leer(base + r::EMAC_REG_EMAC_TX_STAT_AC + en as u32))
                };
                // Se borran al leerlos.
                let nuevas = DelMac {
                    crc: rx(h::emac_stats__rx_stat_dot3statsfcserrors),
                    alineacion: rx(h::emac_stats__rx_stat_dot3statsalignmenterrors),
                    cortas: rx(h::emac_stats__rx_stat_etherstatsundersizepkts),
                    largas: rx(h::emac_stats__rx_stat_dot3statsframestoolong),
                    trozos: rx(h::emac_stats__rx_stat_etherstatsfragments),
                    eternas: rx(h::emac_stats__rx_stat_etherstatsjabbers),
                    tx_internos: tx(h::emac_stats__tx_stat_dot3statsinternalmactransmiterrors),
                    tx_colisiones: tx(h::emac_stats__tx_stat_etherstatscollisions),
                    tx_perdidas: tx(h::emac_stats__tx_stat_dot3statsexcessivecollisions)
                        + tx(h::emac_stats__tx_stat_dot3statslatecollisions),
                    pausas_rx: rx(h::emac_stats__rx_stat_xoffpauseframesreceived)
                        + rx(h::emac_stats__rx_stat_xonpauseframesreceived),
                    pausas_tx: tx(h::emac_stats__tx_stat_outxoffsent) + tx(h::emac_stats__tx_stat_outxonsent),
                };
                self.mac.cada(&nuevas, u64::wrapping_add);
            }
            Mac::Umac | Mac::Xmac => {
                let nuevas = leer_mstat(c)?;
                self.mac.cada(&nuevas, u64::wrapping_add);
            }
        }
        Ok(())
    }

    /// Lo contado hasta ahora, con lo que lleva cada cola por su lado.
    pub fn leer(&self, colas: &[Cola], interrupciones: u64, reinicios: u64) -> Contadores {
        let mut t = self.total.clone();
        let m = &self.mac;
        let mut raros = 0u64;
        for q in colas {
            t.rx_errores = t.rx_errores.wrapping_add(q.errores_rx);
            t.rx_perdidas = t.rx_perdidas.wrapping_add(q.perdidas);
            raros = raros.wrapping_add(q.raros);
        }
        for v in [m.crc, m.alineacion, m.cortas, m.largas] {
            t.rx_errores = t.rx_errores.wrapping_add(v);
        }
        t.rx_perdidas = t.rx_perdidas.wrapping_add(self.desbordadas);
        t.tx_errores = t.tx_errores.wrapping_add(m.tx_internos).wrapping_add(m.tx_perdidas);
        t.interrupciones = interrupciones;
        t.otros = [
            ("reinicios", reinicios),
            ("errores de CRC", m.crc),
            ("errores de alineación", m.alineacion),
            ("tramas cortas", m.cortas),
            ("tramas largas", m.largas),
            ("fragmentos", m.trozos),
            ("tramas interminables", m.eternas),
            ("colisiones", m.tx_colisiones),
            ("pausas recibidas", m.pausas_rx),
            ("pausas enviadas", m.pausas_tx),
            ("descartadas por el MAC", self.descartadas),
            ("descartadas por los filtros", self.filtradas),
            ("desbordes de la memoria de paso", self.desbordadas),
            ("sumas malas descartadas", self.suma_mala),
            ("mayores que el MTU", self.demasiado_grandes),
            ("completados inesperados", raros),
        ]
        .into_iter()
        .map(|(nombre, v)| (String::from(nombre), v))
        .collect();
        t
    }

    /// Guarda lo de unas colas que se van a soltar.
    pub fn guardar(&mut self, colas: &mut [Cola]) {
        for q in colas {
            self.total.rx_errores = self.total.rx_errores.wrapping_add(core::mem::take(&mut q.errores_rx));
            self.total.rx_perdidas = self.total.rx_perdidas.wrapping_add(core::mem::take(&mut q.perdidas));
        }
    }
}

/// Lo que tiró la memoria de paso del puerto: descartadas y cortadas.
fn paso(c: &Chip) -> [u32; 2] {
    let p = c.puerto() * 0x38;
    [c.leer(r::NIG_REG_STAT0_BRB_DISCARD + p), c.leer(r::NIG_REG_STAT0_BRB_TRUNCATE + p)]
}

/// Un contador de 64 bits de un bloque leído desde el campo `primero`.
fn en_bloque(bloque: &[u32], primero: usize, campo: usize) -> u64 {
    let i = (campo - primero) / 4;
    let v = |i: usize| u64::from(bloque.get(i).copied().unwrap_or(0));
    v(i) | v(i + 1) << 32
}

/// El BMAC solo deja leer palabras dobles, de una vez.
fn leer_bmac(c: &mut Chip) -> Result<DelMac, Fallo> {
    let base = if c.puerto() != 0 { r::NIG_REG_INGRESS_BMAC1_MEM } else { r::NIG_REG_INGRESS_BMAC0_MEM };
    if c.generacion == Generacion::E2 {
        let primero = h::bmac2_stats__rx_stat_gr64_lo;
        let mut rx = [0u32; (h::bmac2_stats__rx_stat_grfrg_lo - h::bmac2_stats__rx_stat_gr64_lo) / 4 + 2];
        let mut tx = [0u32; h::bmac2_stats__tx_stat_gterr_lo / 4 + 2];
        c.leer_ancho(base + r::BIGMAC2_REGISTER_RX_STAT_GR64, &mut rx)?;
        c.leer_ancho(base + r::BIGMAC2_REGISTER_TX_STAT_GTPOK, &mut tx)?;
        let rx = |campo: usize| en_bloque(&rx, primero, campo);
        return Ok(DelMac {
            crc: rx(h::bmac2_stats__rx_stat_grfcs_lo),
            cortas: rx(h::bmac2_stats__rx_stat_grund_lo),
            largas: rx(h::bmac2_stats__rx_stat_grovr_lo),
            trozos: rx(h::bmac2_stats__rx_stat_grfrg_lo),
            eternas: rx(h::bmac2_stats__rx_stat_grjbr_lo),
            tx_internos: en_bloque(&tx, 0, h::bmac2_stats__tx_stat_gterr_lo),
            pausas_rx: rx(h::bmac2_stats__rx_stat_grxpf_lo),
            pausas_tx: en_bloque(&tx, 0, h::bmac2_stats__tx_stat_gtxpf_lo),
            ..DelMac::default()
        });
    }
    let primero = h::bmac1_stats__rx_stat_gr64_lo;
    let mut rx = [0u32; (h::bmac1_stats__rx_stat_grfrg_lo - h::bmac1_stats__rx_stat_gr64_lo) / 4 + 2];
    let mut tx = [0u32; h::bmac1_stats__tx_stat_gterr_lo / 4 + 2];
    c.leer_ancho(base + r::BIGMAC_REGISTER_RX_STAT_GR64, &mut rx)?;
    c.leer_ancho(base + r::BIGMAC_REGISTER_TX_STAT_GTPKT, &mut tx)?;
    let rx = |campo: usize| en_bloque(&rx, primero, campo);
    Ok(DelMac {
        crc: rx(h::bmac1_stats__rx_stat_grfcs_lo),
        cortas: rx(h::bmac1_stats__rx_stat_grund_lo),
        largas: rx(h::bmac1_stats__rx_stat_grovr_lo),
        trozos: rx(h::bmac1_stats__rx_stat_grfrg_lo),
        eternas: rx(h::bmac1_stats__rx_stat_grjbr_lo),
        tx_internos: en_bloque(&tx, 0, h::bmac1_stats__tx_stat_gterr_lo),
        pausas_rx: rx(h::bmac1_stats__rx_stat_grxpf_lo),
        pausas_tx: en_bloque(&tx, 0, h::bmac1_stats__tx_stat_gtxpf_lo),
        ..DelMac::default()
    })
}

/// Los de los 578xx, que se borran al leerlos.
fn leer_mstat(c: &mut Chip) -> Result<DelMac, Fallo> {
    let base = if c.puerto() != 0 { r::GRCBASE_MSTAT1 } else { r::GRCBASE_MSTAT0 };
    let primero = h::mstat_stats__stats_rx__rx_gr64_lo;
    let mut tx = [0u32; h::mstat_stats__stats_rx__rx_gr64_lo / 4];
    let mut rx = [0u32; (h::MEDIDA_mstat_stats - h::mstat_stats__stats_rx__rx_gr64_lo) / 4];
    c.leer_ancho(base + r::MSTAT_REG_TX_STAT_GTXPOK_LO, &mut tx)?;
    c.leer_ancho(base + r::MSTAT_REG_RX_STAT_GR64_LO, &mut rx)?;
    let rx = |campo: usize| en_bloque(&rx, primero, campo);
    let tx = |campo: usize| en_bloque(&tx, 0, campo);
    Ok(DelMac {
        crc: rx(h::mstat_stats__stats_rx__rx_grfcs_lo),
        alineacion: rx(h::mstat_stats__stats_rx__rx_alignmenterrors_lo),
        cortas: rx(h::mstat_stats__stats_rx__rx_grund_lo),
        largas: rx(h::mstat_stats__stats_rx__rx_grovr_lo),
        trozos: rx(h::mstat_stats__stats_rx__rx_grfrg_lo),
        eternas: 0,
        tx_internos: tx(h::mstat_stats__stats_tx__tx_gterr_lo),
        tx_colisiones: tx(h::mstat_stats__stats_tx__tx_collisions_lo),
        tx_perdidas: tx(h::mstat_stats__stats_tx__tx_excessivecollisions_lo)
            .wrapping_add(tx(h::mstat_stats__stats_tx__tx_latecollisions_lo)),
        pausas_rx: rx(h::mstat_stats__stats_rx__rx_grxpf_lo),
        pausas_tx: tx(h::mstat_stats__stats_tx__tx_gtxpf_lo),
    })
}
