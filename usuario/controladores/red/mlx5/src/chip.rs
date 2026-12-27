//! Un ConnectX entero: arranque, canales, direcciones, envío, sucesos,
//! vigilancia, reinicio y apagado.
//!
//! El vector MSI-X 0 es el de la cola asíncrona (puerto, páginas, errores) y el
//! i+1 el de la EQ del canal i, con su SQ y su RQ.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::familias::Reanudacion;
use controlador::familias::red::{
    Capacidades, Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Fallo};
use rednube::{Cabeceras, Red, Reinicios, TRAMAS_POR_VUELTA, Vigia};

use crate::anillos::{self, Descargas, Rq, Sq};
use crate::arranque;
use crate::campos::{self, be32};
use crate::eq::{self, Eq, tipo};
use crate::flujo::{self, Destino, Tabla, Valor};
use crate::fw::Firmware;
use crate::objetos::{self, Reparto};
use crate::ordenes::op;
use crate::puerto::{self, DelVport, Protocolos};

const MAX_CANALES: u32 = 4;
const LOG_SQ: u32 = 10;
const LOG_EQ: u32 = 10;
const LOG_EQ_ASINCRONA: u32 = 8;
/// Entradas de la tabla de direcciones y de la de VLAN.
const LOG_MAC: u32 = 8;
const LOG_VLAN: u32 = 7;
const ENTRADAS_RQT: usize = 128;
/// Cabecera, etiqueta y CRC sobre el MTU.
const SOBRA_MTU: u32 = 22;
/// El búfer de recepción más grande.
const BUFER_MAXIMO: u32 = 16384;
/// MTU máximo cuando el puerto no lo dice (función virtual).
const MTU_SIN_PUERTO: u16 = 9000;
/// Lo más largo que se mete en una WQE como cabeceras.
const MAXIMO_EN_LINEA: usize = 256;
/// Lo que se mete de una trama que no es TCP ni UDP.
const EN_LINEA_OTRAS: usize = 96;
/// Revisiones seguidas sin moverse el contador de vida.
const SIN_VIDA: u32 = 6;

/// Las funciones virtuales, por identificador.
const VIRTUALES: [u16; 6] = [0x1014, 0x1016, 0x1018, 0x101a, 0x101e, 0xa2d3];

fn nombre_chip(id: u16) -> &'static str {
    match id {
        0x1013 => "ConnectX-4",
        0x1014 => "ConnectX-4 (función virtual)",
        0x1015 => "ConnectX-4 Lx",
        0x1016 => "ConnectX-4 Lx (función virtual)",
        0x1017 => "ConnectX-5",
        0x1018 => "ConnectX-5 (función virtual)",
        0x1019 => "ConnectX-5 Ex",
        0x101a => "ConnectX-5 Ex (función virtual)",
        0x101b => "ConnectX-6",
        0x101c => "ConnectX-6 (función virtual)",
        0x101d => "ConnectX-6 Dx",
        0x101e => "ConnectX (función virtual)",
        0x101f => "ConnectX-6 Lx",
        0x1021 => "ConnectX-7",
        0x1023 => "ConnectX-8",
        0xa2d2 => "BlueField (ConnectX-5)",
        0xa2d3 => "BlueField (función virtual)",
        0xa2d6 => "BlueField-2 (ConnectX-6 Dx)",
        0xa2dc => "BlueField-3 (ConnectX-7)",
        0xa2df => "BlueField-4 (ConnectX-8)",
        _ => "ConnectX",
    }
}

/// Lo que importa de las capacidades.
#[derive(Clone, Copy, Default)]
struct Cap {
    log_max_wq: u32,
    max_wqe_envio: u32,
    log_max_rqt: u32,
    listas_propias: usize,
    listas_grupos: usize,
    moderacion: bool,
    despertar_magico: bool,
    despertar_enlace: bool,
    sumas: bool,
    vlan: bool,
    log_lso: u32,
}

struct Canal {
    eq: Eq,
    sq: Sq,
    rq: Rq,
    vigia: Vigia,
}

struct Tablas {
    vlan: Tabla,
    mac: Tabla,
    protocolo: Tabla,
}

/// Lo que existe mientras el aparato está en marcha.
struct Activo {
    fw: Firmware,
    uar: u32,
    pd: u32,
    td: u32,
    llave: u32,
    tis: u32,
    canales: Vec<Canal>,
    rqt: Option<u32>,
    tirs: Vec<u32>,
    tablas: Option<Tablas>,
    contador: Option<u32>,
}

#[derive(Default)]
struct Cuentas {
    rx_tramas: u64,
    rx_bytes: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    interrupciones: u64,
}

pub struct Mlx5 {
    aparato: Aparato,
    avisos: Avisos,
    pub diario: Diario,
    id: u16,
    virtual_: bool,
    vectores: Option<Vectores>,
    activo: Option<Activo>,
    cap: Cap,
    mac_fabrica: [u8; 6],
    mac: [u8; 6],
    mtu: u16,
    mtu_maximo: u16,
    version_fw: (u32, u32, u32),
    en_linea: u32,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    protocolos: Protocolos,
    pub enlace: EstadoEnlace,
    dicho: EstadoEnlace,
    wol: u32,
    cuentas: Cuentas,
    del_vport: DelVport,
    sin_buffer: u64,
    vida: u32,
    sin_cambiar: u32,
    /// Ya se contó el aviso de salud que está puesto.
    salud_avisada: bool,
    reinicios: Reinicios,
    vueltas: u32,
    pub ausente: bool,
    suspendido: bool,
}

/// Exponente de la mayor potencia de dos que no pasa de `n` (0 si `n` es 0).
fn log2(n: u32) -> u32 {
    n.checked_ilog2().unwrap_or(0)
}

/// El búfer de recepción para un MTU.
fn bufer(mtu: u16) -> usize {
    match u32::from(mtu) + SOBRA_MTU {
        0..=2048 => 2048,
        2049..=4096 => 4096,
        _ => BUFER_MAXIMO as usize,
    }
}

/// La suma de Internet de `d` desde `desde`, escrita en `lugar` (donde ya viene
/// la de la seudocabecera).
fn sumar_en_programa(d: &mut [u8], desde: usize, lugar: usize) {
    let mut suma = 0u64;
    for par in d.get(desde..).unwrap_or(&[]).chunks(2) {
        suma += u64::from(par[0]) << 8 | par.get(1).map_or(0, |&b| u64::from(b));
    }
    while suma >> 16 != 0 {
        suma = (suma & 0xffff) + (suma >> 16);
    }
    let mut s = !(suma as u16);
    if s == 0 {
        s = 0xffff;
    }
    if let Some(t) = d.get_mut(lugar..lugar + 2) {
        t.copy_from_slice(&s.to_be_bytes());
    }
}

impl Mlx5 {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario) -> Result<Mlx5, Fallo> {
        let capacidades = controlador::pci::Capacidades::de(&aparato);
        let id = capacidades.leer16(2)?;
        capacidades.despertar()?;
        let mut yo = Mlx5 {
            aparato,
            avisos,
            diario,
            id,
            virtual_: VIRTUALES.contains(&id),
            vectores: None,
            activo: None,
            cap: Cap::default(),
            mac_fabrica: [0; 6],
            mac: [0; 6],
            mtu: 1500,
            mtu_maximo: 1500,
            version_fw: (0, 0, 0),
            en_linea: 0,
            // Al arrancar se aceptan todos los grupos.
            filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
            vlan: None,
            protocolos: Protocolos::default(),
            enlace: EstadoEnlace::default(),
            dicho: EstadoEnlace::default(),
            wol: 0,
            cuentas: Cuentas::default(),
            del_vport: DelVport::default(),
            sin_buffer: 0,
            vida: 0,
            sin_cambiar: 0,
            salud_avisada: false,
            reinicios: Reinicios::default(),
            vueltas: 0,
            ausente: false,
            suspendido: false,
        };
        yo.levantar()?;
        yo.dicho = yo.enlace;
        Ok(yo)
    }

    fn levantar(&mut self) -> Result<(), Fallo> {
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("encender el bus maestro", e))?;
        let regs = Registros::bar(&self.aparato, 0, 0x2000)?;
        let dma = Dma::nuevo(&self.aparato, 64)?;
        self.version_fw = arranque::version(&regs);
        let mut activo = Activo {
            fw: arranque::preparar(regs, dma).inspect_err(|_| {
                // Ya puede tener la dirección de la cola de órdenes.
                let _ = self.aparato.bus_maestro(false);
            })?,
            uar: 0,
            pd: 0,
            td: 0,
            llave: 0,
            tis: 0,
            canales: Vec::new(),
            rqt: None,
            tirs: Vec::new(),
            tablas: None,
            contador: None,
        };
        let resultado = self.montar(&mut activo);
        for q in core::mem::take(&mut activo.fw.quejas) {
            self.diario.anotar(q);
        }
        self.sin_cambiar = 0;
        match resultado {
            Ok(()) => {
                activo.fw.plazo_us = arranque::PLAZO_ORDEN_US;
                self.activo = Some(activo);
                self.revisar_puerto();
                Ok(())
            }
            Err(f) => {
                if let Some(s) = arranque::salud(&activo.fw.regs) {
                    self.diario.avisar(format!("salud del firmware: {}", s));
                }
                self.cortar(activo);
                Err(f)
            }
        }
    }

    /// Apaga el bus maestro y reinicia la función antes de soltar la memoria
    /// que el aparato pudiera estar usando.
    fn cortar(&mut self, activo: Activo) {
        if let Err(e) = self.aparato.bus_maestro(false) {
            self.diario.avisar(format!("no se pudo apagar el bus maestro: {:?}", e));
        }
        if let Err(e) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo reiniciar la función PCI: {:?}", e));
        }
        drop(activo);
    }

    fn montar(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        let generales = arranque::encender(&mut a.fw)?;
        let g = |bit: usize, ancho: u32| campos::leer(&generales, (bit, ancho));
        // port_type: 1 es Ethernet.
        if g(0x1b6, 2) != 1 {
            return Err(Fallo::no_soportado("un puerto en modo InfiniBand (se cambia con la herramienta del fabricante)"));
        }
        // eth_net_offloads y nic_flow_table.
        if g(0x21c, 1) == 0 || g(0x1a6, 1) == 0 {
            return Err(Fallo::no_soportado("un firmware sin descargas de Ethernet o sin tablas de flujo del NIC"));
        }
        let mut cap = Cap {
            log_max_wq: g(0x3db, 5),
            max_wqe_envio: g(0x290, 16),
            log_max_rqt: g(0x393, 5),
            listas_propias: 1 << g(0x3fb, 5),
            listas_grupos: 1 << g(0x3f3, 5),
            moderacion: g(0x222, 1) != 0,
            despertar_magico: !self.virtual_ && g(0x1da, 1) != 0,
            despertar_enlace: !self.virtual_ && g(0x1df, 1) != 0,
            sumas: false,
            vlan: false,
            log_lso: 0,
        };
        let eth = arranque::capacidades(&mut a.fw, 1)?;
        // csum_cap, vlan_cap y max_lso_cap.
        cap.sumas = campos::leer(&eth, (0x00, 1)) != 0;
        cap.vlan = campos::leer(&eth, (0x01, 1)) != 0;
        cap.log_lso = campos::leer(&eth, (0x0b, 5));
        let flujo_nic = arranque::capacidades(&mut a.fw, 7)?;
        // flow_table_properties_nic_receive, en el byte 0x40: ft_support,
        // log_max_ft_size y max_ft_level.
        let base = 0x40 * 8;
        if campos::leer(&flujo_nic, (base, 1)) == 0
            || campos::leer(&flujo_nic, (base + 0x22, 6)) < LOG_MAC
            || campos::leer(&flujo_nic, (base + 0x38, 8)) < 2
        {
            return Err(Fallo::no_soportado("unas tablas de flujo tan chicas"));
        }
        if cap.log_max_wq < LOG_SQ || cap.max_wqe_envio < 64 * 16 {
            return Err(Fallo::no_soportado("unas colas tan chicas"));
        }
        self.cap = cap;

        // Vectores y páginas UAR.
        let hay = self
            .aparato
            .capacidad_interrupciones(ModoInterrupcion::MsiX)
            .map_err(|e| Fallo::sistema("contar los vectores MSI-X", e))?;
        let quiere = 1 + MAX_CANALES.min(hay.saturating_sub(1)).max(1);
        if self.vectores.is_none() {
            self.vectores = Some(Vectores::pedir_de(&self.aparato, &self.avisos, 0, quiere, 2, &[ModoInterrupcion::MsiX])?);
        }
        let canales = self.vectores.as_ref().map_or(2, Vectores::cantidad).saturating_sub(1).clamp(1, MAX_CANALES);
        a.uar = objetos::reservar(&mut a.fw, op::ALLOC_UAR)?;
        if (a.uar as usize + 1).saturating_mul(4096) > a.fw.regs.largo() {
            return Err(Fallo::protocolo(format!("la página UAR {} queda fuera del BAR", a.uar)));
        }
        a.fw.eq = Some(objetos::crear_eq(&mut a.fw, LOG_EQ_ASINCRONA, 0, a.uar, eq::ASINCRONOS)?);

        self.direccion(a)?;
        a.pd = objetos::reservar(&mut a.fw, op::ALLOC_PD)?;
        a.td = objetos::reservar(&mut a.fw, op::ALLOC_TRANSPORT_DOMAIN)?;
        a.llave = objetos::crear_llave(&mut a.fw, a.pd)?;
        a.tis = objetos::crear_tis(&mut a.fw, a.td)?;
        match objetos::reservar_contador(&mut a.fw) {
            Ok(n) => a.contador = Some(n),
            Err(f) => self.diario.anotar(format!("sin contador de tramas perdidas: {}", f)),
        }

        self.mtu_puerto(a);
        for i in 0..canales {
            let canal = self.crear_canal(a, i)?;
            a.canales.push(canal);
        }
        self.crear_direccionamiento(a)?;
        if !self.virtual_
            && let Err(f) = puerto::estado_puerto(&mut a.fw, puerto::PUERTO_ARRIBA)
        {
            self.diario.anotar(format!("no se pudo levantar el puerto: {}", f));
        }
        if self.wol != 0
            && let Err(f) = puerto::despertar(&mut a.fw, 0)
        {
            self.diario.anotar(format!("no se pudo quitar el despertar: {}", f));
        }
        Ok(())
    }

    fn direccion(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        let v = puerto::leer_vport(&mut a.fw)?;
        self.en_linea = v.en_linea;
        self.mac_fabrica = v.mac;
        // Una fijada con `fijar_mac` se conserva entre reinicios.
        if !rednube::mac_valida(&self.mac) {
            self.mac = if rednube::mac_valida(&v.mac) {
                v.mac
            } else {
                let m = rednube::mac_al_azar();
                self.diario.avisar(format!("el aparato no trae dirección: se usa {}", rednube::texto_mac(&m)));
                m
            };
        }
        Ok(())
    }

    /// El MTU máximo y el actual, en el puerto y en el vport.
    fn mtu_puerto(&mut self, a: &mut Activo) {
        let maximo = if self.virtual_ {
            None
        } else {
            puerto::mtu_maximo_puerto(&mut a.fw).map_err(|f| self.diario.anotar(format!("MTU del puerto: {}", f))).ok()
        };
        self.mtu_maximo = match maximo {
            Some(m) => (m.min(BUFER_MAXIMO).saturating_sub(SOBRA_MTU) as u16).max(1500),
            None => MTU_SIN_PUERTO,
        };
        if let Err(f) = self.decir_mtu(&mut a.fw, self.mtu) {
            self.diario.avisar(format!("MTU {}: {}", self.mtu, f));
        }
    }

    fn decir_mtu(&mut self, fw: &mut Firmware, mtu: u16) -> Result<(), Fallo> {
        let trama = u32::from(mtu) + SOBRA_MTU;
        if !self.virtual_
            && let Err(f) = puerto::mtu_puerto(fw, trama)
        {
            self.diario.anotar(format!("MTU del puerto: {}", f));
        }
        puerto::mtu_vport(fw, trama)
    }

    fn crear_canal(&mut self, a: &mut Activo, i: u32) -> Result<Canal, Fallo> {
        let tam = bufer(self.mtu);
        let log_rq = if tam > 4096 { 9 } else { 10 }.min(self.cap.log_max_wq);
        let eq = objetos::crear_eq(&mut a.fw, LOG_EQ, i + 1, a.uar, 0)?;
        let mut sq = Sq::nueva(&a.fw.dma, LOG_SQ, LOG_SQ)?;
        objetos::crear_cq(&mut a.fw, &mut sq.cq, a.uar, eq.numero, self.cap.moderacion)?;
        objetos::crear_sq(&mut a.fw, &mut sq, a.tis, a.pd, a.uar, self.en_linea)?;
        let mut rq = Rq::nueva(&a.fw.dma, log_rq, tam)?;
        objetos::crear_cq(&mut a.fw, &mut rq.cq, a.uar, eq.numero, self.cap.moderacion)?;
        objetos::crear_rq(&mut a.fw, &mut rq, a.pd, self.vlan.is_some(), a.contador.unwrap_or(0))?;
        rq.llenar(a.llave);
        let uar = a.uar as usize * 4096;
        sq.cq.armar(&a.fw.regs, uar);
        rq.cq.armar(&a.fw.regs, uar);
        Ok(Canal { eq, sq, rq, vigia: Vigia::default() })
    }

    /// RQT, TIR y las tres tablas de flujo.
    fn crear_direccionamiento(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        let colas: Vec<u32> = a.canales.iter().map(|c| c.rq.numero).collect();
        let primera = colas.first().copied().unwrap_or(0);
        if colas.len() > 1 {
            let tamano = ENTRADAS_RQT.min(1 << self.cap.log_max_rqt.min(16));
            a.rqt = Some(objetos::crear_rqt(&mut a.fw, &colas, tamano.max(colas.len()))?);
        }
        let mut protocolo = Tabla::crear(&mut a.fw, 2, 3)?;
        let mascara_ip = flujo::con_tipo(flujo::NADA, 0xffff);
        protocolo.grupo(&mut a.fw, 0, 3, &flujo::con_protocolo(mascara_ip, 0xff))?;
        protocolo.grupo(&mut a.fw, 4, 5, &mascara_ip)?;
        protocolo.grupo(&mut a.fw, 6, 7, &flujo::NADA)?;

        let mut entradas: BTreeMap<u32, (Valor, Destino)> = BTreeMap::new();
        let v4 = flujo::con_tipo(flujo::NADA, 0x0800);
        let v6 = flujo::con_tipo(flujo::NADA, 0x86dd);
        if a.rqt.is_some() {
            let clases = [
                (0, flujo::con_protocolo(v4, 6), Reparto::Puertos { ipv6: false, udp: false }),
                (1, flujo::con_protocolo(v4, 17), Reparto::Puertos { ipv6: false, udp: true }),
                (2, flujo::con_protocolo(v6, 6), Reparto::Puertos { ipv6: true, udp: false }),
                (3, flujo::con_protocolo(v6, 17), Reparto::Puertos { ipv6: true, udp: true }),
                (4, v4, Reparto::Ip { ipv6: false }),
                (5, v6, Reparto::Ip { ipv6: true }),
                (6, flujo::NADA, Reparto::Ninguno),
            ];
            for (indice, valor, reparto) in clases {
                let tir = objetos::crear_tir(&mut a.fw, a.td, a.rqt, primera, reparto)?;
                a.tirs.push(tir);
                entradas.insert(indice, (valor, Destino::Tir(tir)));
            }
        } else {
            let tir = objetos::crear_tir(&mut a.fw, a.td, None, primera, Reparto::Ninguno)?;
            a.tirs.push(tir);
            entradas.insert(6, (flujo::NADA, Destino::Tir(tir)));
        }
        protocolo.dejar(&mut a.fw, &entradas)?;

        let mut mac = Tabla::crear(&mut a.fw, 1, LOG_MAC)?;
        let fin = 1u32 << LOG_MAC;
        mac.grupo(&mut a.fw, 0, fin - 3, &flujo::con_destino(flujo::NADA, &[0xff; 6]))?;
        mac.grupo(&mut a.fw, fin - 2, fin - 2, &flujo::con_destino(flujo::NADA, &[1, 0, 0, 0, 0, 0]))?;
        mac.grupo(&mut a.fw, fin - 1, fin - 1, &flujo::NADA)?;

        let mut vlan = Tabla::crear(&mut a.fw, 0, LOG_VLAN)?;
        let fin = 1u32 << LOG_VLAN;
        let etiquetada = flujo::con_etiqueta(flujo::NADA, true);
        vlan.grupo(&mut a.fw, 0, 0, &etiquetada)?;
        vlan.grupo(&mut a.fw, 1, fin - 2, &flujo::con_vid(etiquetada, 0x0fff))?;
        vlan.grupo(&mut a.fw, fin - 1, fin - 1, &flujo::NADA)?;
        let raiz = vlan.id;
        a.tablas = Some(Tablas { vlan, mac, protocolo });
        self.aplicar_filtro(a)?;
        flujo::raiz(&mut a.fw, raiz)
    }

    /// Deja las tablas y las listas del vport según `mac`, `filtro` y `vlan`.
    fn aplicar_filtro(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        let Some(t) = &mut a.tablas else { return Ok(()) };
        let mut propias = alloc::vec![self.mac];
        for d in &self.filtro.direcciones {
            if !propias.contains(d) {
                propias.push(*d);
            }
        }
        let mut grupos: Vec<[u8; 6]> = alloc::vec![[0xff; 6]];
        for g in &self.filtro.grupos {
            if !grupos.contains(g) {
                grupos.push(*g);
            }
        }
        let huecos = (1usize << LOG_MAC) - 2;
        let mut promiscuo = self.filtro.promiscuo;
        let mut todos = self.filtro.todos_los_grupos;
        if propias.len() + grupos.len() > huecos {
            todos = true;
            // La difusión sigue en su entrada.
            grupos.truncate(1);
        }
        if propias.len() + grupos.len() > huecos {
            promiscuo = true;
            propias.truncate(1);
        }

        let siguiente = Destino::Tabla(t.protocolo.id);
        let mut mac: BTreeMap<u32, (Valor, Destino)> = BTreeMap::new();
        for (i, d) in propias.iter().chain(&grupos).enumerate() {
            mac.insert(i as u32, (flujo::con_destino(flujo::NADA, d), siguiente));
        }
        let fin = 1u32 << LOG_MAC;
        if todos {
            mac.insert(fin - 2, (flujo::con_destino(flujo::NADA, &[1, 0, 0, 0, 0, 0]), siguiente));
        }
        if promiscuo {
            mac.insert(fin - 1, (flujo::NADA, siguiente));
        }
        t.mac.dejar(&mut a.fw, &mac)?;

        let a_mac = Destino::Tabla(t.mac.id);
        let mut vlan: BTreeMap<u32, (Valor, Destino)> = BTreeMap::new();
        match &self.vlan {
            Some(lista) if !promiscuo => {
                vlan.insert(0, (flujo::NADA, a_mac));
                let etiquetada = flujo::con_etiqueta(flujo::NADA, true);
                for (i, &vid) in lista.iter().enumerate() {
                    vlan.insert(i as u32 + 1, (flujo::con_vid(etiquetada, vid), a_mac));
                }
            }
            _ => {
                vlan.insert((1 << LOG_VLAN) - 1, (flujo::NADA, a_mac));
            }
        }
        t.vlan.dejar(&mut a.fw, &vlan)?;

        // Lo que la función física le deja pasar a una virtual.
        grupos.truncate(self.cap.listas_grupos);
        propias.truncate(self.cap.listas_propias);
        let vport = puerto::lista_vport(&mut a.fw, false, &propias)
            .and_then(|()| puerto::lista_vport(&mut a.fw, true, &grupos))
            .and_then(|()| puerto::promiscuo_vport(&mut a.fw, promiscuo, todos));
        if let Err(f) = vport {
            self.diario.anotar(format!("listas del vport: {}", f));
        }
        Ok(())
    }

    /// Con el aparato en marcha, vuelve a aplicar direcciones y VLAN.
    fn refiltrar(&mut self) -> Result<(), Fallo> {
        if self.ausente || self.suspendido {
            return Err(Fallo::ausente("cambiar los filtros"));
        }
        let Some(mut a) = self.activo.take() else { return Err(Fallo::ausente("cambiar los filtros")) };
        let r = self.aplicar_filtro(&mut a);
        self.activo = Some(a);
        r
    }

    /// Destruye todo y apaga el firmware. Si algo no sale, reinicia la función.
    fn apagar(&mut self) {
        let Some(mut a) = self.activo.take() else { return };
        let limpio = !a.fw.cola.rota && !self.ausente && {
            a.fw.plazo_us = arranque::PLAZO_ORDEN_US;
            match Self::desmontar(&mut a) {
                Ok(()) => true,
                Err(f) => {
                    self.diario.avisar(format!("apagado del firmware: {}", f));
                    false
                }
            }
        };
        if limpio {
            if let Err(e) = self.aparato.bus_maestro(false) {
                self.diario.avisar(format!("no se pudo apagar el bus maestro: {:?}", e));
            }
            drop(a);
        } else {
            self.cortar(a);
        }
    }

    fn desmontar(a: &mut Activo) -> Result<(), Fallo> {
        // Lo que falle al destruir lo limpia `TEARDOWN_HCA`: se sigue igual.
        let mut primero = None;
        let mut anotar = |r: Result<(), Fallo>| {
            if let Err(f) = r {
                primero.get_or_insert(f);
            }
        };
        if let Some(t) = a.tablas.take() {
            anotar(t.vlan.destruir(&mut a.fw));
            anotar(t.mac.destruir(&mut a.fw));
            anotar(t.protocolo.destruir(&mut a.fw));
        }
        for tir in a.tirs.drain(..) {
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_TIR, tir));
        }
        if let Some(rqt) = a.rqt.take() {
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_RQT, rqt));
        }
        for c in &a.canales {
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_SQ, c.sq.numero));
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_RQ, c.rq.numero));
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_CQ, c.sq.cq.numero));
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_CQ, c.rq.cq.numero));
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_EQ, u32::from(c.eq.numero)));
        }
        anotar(objetos::destruir(&mut a.fw, op::DESTROY_TIS, a.tis));
        anotar(objetos::destruir(&mut a.fw, op::DESTROY_MKEY, a.llave >> 8));
        anotar(objetos::destruir(&mut a.fw, op::DEALLOC_TRANSPORT_DOMAIN, a.td));
        anotar(objetos::destruir(&mut a.fw, op::DEALLOC_PD, a.pd));
        if let Some(c) = a.contador.take() {
            anotar(objetos::destruir(&mut a.fw, op::DEALLOC_Q_COUNTER, c));
        }
        if let Some(e) = a.fw.eq.as_ref().map(|e| u32::from(e.numero)) {
            anotar(objetos::destruir(&mut a.fw, op::DESTROY_EQ, e));
            a.fw.eq = None;
        }
        anotar(objetos::destruir(&mut a.fw, op::DEALLOC_UAR, a.uar));
        if a.fw.cola.rota {
            return Err(primero.unwrap_or_else(|| Fallo::protocolo("la cola de órdenes quedó rota")));
        }
        arranque::apagar(&mut a.fw)
    }

    fn reiniciar(&mut self, texto: &str) {
        self.diario.avisar(format!("se reinicia el aparato: {}", texto));
        if let Some(a) = &self.activo
            && let Some(s) = arranque::salud(&a.fw.regs)
        {
            self.diario.avisar(format!("salud del firmware: {}", s));
        }
        let permitido = self.reinicios.permitir(monotonico());
        self.apagar();
        self.enlace = EstadoEnlace::default();
        if !permitido {
            self.diario.avisar("demasiados reinicios seguidos: se da por perdido");
            self.ausente = true;
            return;
        }
        if let Err(f) = self.levantar() {
            self.diario.avisar(format!("no volvió a arrancar: {}", f));
            self.ausente = true;
        }
    }

    fn revisar_puerto(&mut self) {
        let Some(a) = &mut self.activo else { return };
        let arriba = match puerto::vport_arriba(&mut a.fw) {
            Ok(v) => v,
            Err(f) => {
                self.diario.anotar(format!("estado del vport: {}", f));
                return;
            }
        };
        if arriba && (!self.enlace.arriba || self.enlace.velocidad == 0) && !self.virtual_ {
            match puerto::protocolos(&mut a.fw) {
                Ok(p) => self.protocolos = p,
                Err(f) => self.diario.anotar(format!("PTYS: {}", f)),
            }
        }
        self.enlace = if arriba {
            EstadoEnlace { arriba, velocidad: self.protocolos.velocidad(), duplex: 2 }
        } else {
            EstadoEnlace::default()
        };
    }

    fn cambio(&mut self) -> Option<EstadoEnlace> {
        (self.enlace != self.dicho).then(|| {
            self.dicho = self.enlace;
            self.enlace
        })
    }

    /// Atiende lo que dejó la cola asíncrona. `Some` si hay que reiniciar.
    fn asincronos(&mut self) -> Option<String> {
        let a = self.activo.as_mut()?;
        a.fw.mirar_sucesos();
        let mut falla = None;
        let mut puerto_cambio = false;
        for e in core::mem::take(&mut a.fw.sucesos) {
            match e[1] {
                tipo::PUERTO | tipo::VPORT => puerto_cambio = true,
                tipo::ERROR_CQ => {
                    falla = Some(format!("error en la CQ {} (síndrome {:#04x})", be32(&e, 0x20) & 0x00ff_ffff, e[0x2b]));
                }
                tipo::CATASTROFE_COLA | tipo::PETICION_INVALIDA | tipo::ACCESO_DENEGADO => {
                    falla = Some(format!("error {:#04x} en la cola {}", e[1], be32(&e, 0x38) & 0x00ff_ffff));
                }
                tipo::ERROR_INTERNO => falla = Some(String::from("el aparato avisó de un error interno")),
                tipo::TEMPERATURA => self.diario.avisar("aviso de temperatura alta"),
                otro => self.diario.anotar(format!("suceso {:#04x} sin atender", otro)),
            }
        }
        for q in core::mem::take(&mut a.fw.quejas) {
            self.diario.avisar(q);
        }
        if let Some(e) = &a.fw.eq {
            e.timbre(&a.fw.regs, true);
        }
        if puerto_cambio {
            self.revisar_puerto();
        }
        falla
    }

    fn atender_canal(&mut self, i: usize, numero: u32, tramas: &mut Vec<controlador::familias::red::Trama>) -> Option<String> {
        let a = self.activo.as_mut()?;
        let uar = a.uar as usize * 4096;
        let c = a.canales.get_mut(i)?;
        for _ in 0..1u32 << LOG_EQ {
            let Some(e) = c.eq.siguiente() else { break };
            if e[1] == tipo::TERMINACION {
                let cq = be32(&e, 0x38) & 0x00ff_ffff;
                if cq == c.sq.cq.numero {
                    c.sq.cq.avisos = c.sq.cq.avisos.wrapping_add(1);
                } else if cq == c.rq.cq.numero {
                    c.rq.cq.avisos = c.rq.cq.avisos.wrapping_add(1);
                }
            }
        }
        let envio = c.sq.recoger();
        let recepcion = c.rq.recoger(i as u16, TRAMAS_POR_VUELTA, tramas);
        c.sq.cq.armar(&a.fw.regs, uar);
        if c.rq.hay_trabajo() {
            if let Err(f) = self.avisos.avisar(numero, [0; 4]) {
                self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
                c.rq.cq.armar(&a.fw.regs, uar);
            }
        } else {
            c.rq.cq.armar(&a.fw.regs, uar);
        }
        c.eq.timbre(&a.fw.regs, true);
        envio.and(recepcion).err()
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        if self.suspendido || self.ausente {
            return novedades;
        }
        let falla = if numero == 0 {
            self.asincronos()
        } else {
            self.atender_canal(numero as usize - 1, numero, &mut novedades.tramas)
        };
        for t in &novedades.tramas {
            self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
            self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(t.datos.len() as u64);
        }
        if let Some(texto) = falla {
            self.reiniciar(&texto);
        }
        if let Some(v) = &self.vectores
            && numero < v.cantidad()
            && let Err(f) = v.confirmar(numero)
        {
            self.diario.anotar(format!("interrupción {}: {}", numero, f));
        }
        if numero == 0 {
            novedades.enlace = self.cambio();
        }
        novedades
    }

    /// El aparato dejó de estar en el bus.
    fn retirado(&self) -> bool {
        matches!(controlador::pci::Capacidades::de(&self.aparato).leer16(0), Ok(0xffff))
    }

    /// Cada segundo: retiro, salud, sucesos, colas colgadas, enlace y contadores.
    pub fn revisar(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.retirado() {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            self.apagar();
            return self.cambio();
        }
        let mut falla = self.asincronos();
        let ahora = monotonico();
        if let Some(a) = &mut self.activo {
            let vida = arranque::leer(&a.fw.regs, arranque::VIDA);
            if vida == self.vida {
                self.sin_cambiar += 1;
            } else {
                self.sin_cambiar = 0;
                self.vida = vida;
            }
            if self.sin_cambiar >= SIN_VIDA {
                falla = Some(String::from("el firmware dejó de dar señales de vida"));
            }
            if arranque::interfaz_apagada(&a.fw.regs) {
                falla = Some(String::from("el aparato apagó la interfaz del NIC"));
            }
            match arranque::salud(&a.fw.regs) {
                Some(s) if arranque::pide_reinicio(&a.fw.regs) => {
                    falla = Some(format!("el firmware declaró un fallo: {}", s));
                }
                Some(s) if !self.salud_avisada => {
                    self.salud_avisada = true;
                    self.diario.avisar(format!("aviso de salud del firmware: {}", s));
                }
                Some(_) => {}
                None => self.salud_avisada = false,
            }
            if a.fw.cola.rota {
                falla = Some(String::from("una orden quedó sin respuesta"));
            }
            for (i, c) in a.canales.iter_mut().enumerate() {
                // Por si se perdió una interrupción.
                if let Err(t) = c.sq.recoger() {
                    falla = Some(t);
                }
                if c.vigia.colgada(c.sq.hechas, c.sq.pendientes() != 0, ahora) {
                    falla = Some(format!("la cola de envío {} dejó de avanzar", i));
                }
                if c.rq.hay_trabajo()
                    && let Err(f) = self.avisos.avisar(i as u32 + 1, [0; 4])
                {
                    self.diario.anotar(format!("aviso de recepción: {}", f));
                }
            }
        }
        if let Some(texto) = falla {
            self.reiniciar(&texto);
        }
        self.revisar_puerto();
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas % 5 == 1 {
            self.pedir_contadores();
        }
        self.cambio()
    }

    fn pedir_contadores(&mut self) {
        let Some(a) = &mut self.activo else { return };
        match puerto::contadores_vport(&mut a.fw) {
            Ok(c) => self.del_vport = c,
            Err(f) => self.diario.anotar(format!("contadores del vport: {}", f)),
        }
        if let Some(n) = a.contador {
            match puerto::sin_buffer(&mut a.fw, n) {
                Ok(v) => self.sin_buffer = v,
                Err(f) => self.diario.anotar(format!("contador de cola: {}", f)),
            }
        }
    }

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        let c = rednube::revisar_envio(envio, &self.capacidades(), self.mtu)?;
        let Some(a) = &mut self.activo else { return Err(ErrorTx::Ausente) };
        let uar = a.uar as usize * 4096;
        let llave = a.llave;
        let Some(canal) = a.canales.get_mut(usize::from(envio.cola)) else { return Err(ErrorTx::NoSoportado) };

        let mut datos = envio.datos.to_vec();
        let mut d = Descargas { operacion: anillos::ENVIAR, sumas: 0, mss: 0 };
        if let Some(mss) = envio.segmentar {
            if c.datos > MAXIMO_EN_LINEA {
                return Err(ErrorTx::NoSoportado);
            }
            d.operacion = anillos::SEGMENTAR;
            d.mss = mss;
            d.sumas = anillos::SUMA_L4 | if c.red == Red::Ipv4 { anillos::SUMA_L3 } else { 0 };
        } else if let Some(s) = envio.suma {
            if Self::del_chip(&c, usize::from(s.desde), usize::from(s.lugar)) {
                d.sumas = anillos::SUMA_L4 | if c.red == Red::Ipv4 { anillos::SUMA_L3 } else { 0 };
            } else {
                sumar_en_programa(&mut datos, usize::from(s.desde), usize::from(s.lugar));
            }
        }

        // Las cabeceras van dentro de la WQE, con la etiqueta puesta si la piden.
        let corte = if c.datos != 0 && c.datos <= MAXIMO_EN_LINEA {
            c.datos
        } else {
            datos.len().min(EN_LINEA_OTRAS)
        };
        let mut cabeceras = Vec::with_capacity(corte + rednube::ETIQUETA);
        cabeceras.extend_from_slice(&datos[..12]);
        if let Some(tci) = envio.vlan {
            cabeceras.extend_from_slice(&[0x81, 0x00]);
            cabeceras.extend_from_slice(&tci.to_be_bytes());
        }
        cabeceras.extend_from_slice(&datos[12..corte]);
        match canal.sq.poner(&a.fw.regs, uar, llave, &cabeceras, &datos[corte..], &d) {
            Ok(()) => {
                self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
                self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(datos.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.cuentas.tx_errores = self.cuentas.tx_errores.saturating_add(1);
                Err(e)
            }
        }
    }

    /// El chip solo sabe las sumas de TCP y UDP donde él las reconoce.
    fn del_chip(c: &Cabeceras, desde: usize, lugar: usize) -> bool {
        let en = match c.protocolo {
            6 => c.l4 + 16,
            17 => c.l4 + 6,
            _ => return false,
        };
        desde == c.l4 && lugar == en
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn chip(&self) -> String {
        format!("NVIDIA Mellanox {} (15b3:{:04x})", nombre_chip(self.id), self.id)
    }

    fn colas(&self) -> u16 {
        self.activo.as_ref().map_or(1, |a| a.canales.len().max(1) as u16)
    }

    pub fn capacidades(&self) -> Capacidades {
        // Lo que cabe en una WQE: sus 63 trozos de 16 bytes menos las cabeceras
        // más largas.
        let ds = (self.cap.max_wqe_envio / 16).min(anillos::MAXIMO_DS as u32);
        let cabeceras = 2 + MAXIMO_EN_LINEA.div_ceil(16) as u32;
        let segmentacion = if self.cap.sumas && self.cap.log_lso != 0 {
            (ds.saturating_sub(cabeceras) * anillos::TROZO as u32).min(1 << self.cap.log_lso.min(30)).min(65535)
        } else {
            0
        };
        Capacidades {
            mtu_maximo: self.mtu_maximo,
            colas_envio: self.colas(),
            colas_recepcion: self.colas(),
            suma_envio: self.cap.sumas,
            suma_recepcion: self.cap.sumas,
            segmentacion,
            vlan: self.cap.vlan,
            filtro: true,
            promiscuo: true,
            velocidades: self.protocolos.velocidades(),
            despierta_magico: self.cap.despertar_magico,
            despierta_enlace: self.cap.despertar_enlace,
        }
    }

    pub fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !rednube::mac_valida(&mac) {
            return Err(Fallo::nuevo(Causa::Argumento, "esa dirección no sirve para un equipo"));
        }
        let anterior = self.mac;
        self.mac = mac;
        self.refiltrar().inspect_err(|_| self.mac = anterior)
    }

    pub fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        let anterior = core::mem::replace(&mut self.filtro, filtro.clone());
        self.refiltrar().inspect_err(|_| self.filtro = anterior)
    }

    pub fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        if !self.cap.vlan {
            return Err(Fallo::no_soportado("las VLAN en este chip"));
        }
        let lista: Option<Vec<u16>> = vlan.map(|v| {
            let mut l: Vec<u16> = v.iter().map(|&x| x & 0x0fff).collect();
            l.sort_unstable();
            l.dedup();
            l
        });
        if lista.as_ref().is_some_and(|l| l.len() > (1 << LOG_VLAN) - 2) {
            return Err(Fallo::no_soportado("tantas VLAN a la vez"));
        }
        let anterior = core::mem::replace(&mut self.vlan, lista);
        self.aplicar_vlan(anterior.is_some()).inspect_err(|_| self.vlan = anterior)
    }

    /// Con `self.vlan` ya puesta: el quitado de la etiqueta y las tablas.
    fn aplicar_vlan(&mut self, filtraba: bool) -> Result<(), Fallo> {
        let quitar = self.vlan.is_some();
        if quitar != filtraba {
            let Some(a) = &mut self.activo else { return Err(Fallo::ausente("cambiar las VLAN")) };
            for c in &a.canales {
                objetos::quitar_vlan_rq(&mut a.fw, c.rq.numero, quitar)?;
            }
        }
        self.refiltrar()
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(68..=self.mtu_maximo).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU va de 68 a {}", self.mtu_maximo)));
        }
        if self.ausente || self.suspendido {
            return Err(Fallo::ausente("cambiar el MTU"));
        }
        let anterior = self.mtu;
        if bufer(mtu) == bufer(anterior) {
            let Some(mut a) = self.activo.take() else { return Err(Fallo::ausente("cambiar el MTU")) };
            let r = self.decir_mtu(&mut a.fw, mtu);
            self.activo = Some(a);
            r?;
            self.mtu = mtu;
            return Ok(());
        }
        // Cambian los búferes: se arman las colas de nuevo.
        self.apagar();
        self.mtu = mtu;
        if let Err(f) = self.levantar() {
            self.mtu = anterior;
            self.diario.avisar(format!("con MTU {} no arrancó ({}); se vuelve a {}", mtu, f, anterior));
            if let Err(g) = self.levantar() {
                self.diario.avisar(format!("no volvió a arrancar: {}", g));
                self.ausente = true;
            }
            return Err(f);
        }
        Ok(())
    }

    pub fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if self.virtual_ {
            return Err(Fallo::no_soportado("elegir la velocidad desde una función virtual"));
        }
        let p = self.protocolos;
        let bits = match como {
            Negociar::Todo => p.capacidad,
            Negociar::Solo(v) => p.para(v),
            Negociar::Fijo(..) => return Err(Fallo::no_soportado("fijar la velocidad sin autonegociar")),
        };
        if bits == 0 {
            return Err(Fallo::no_soportado("esas velocidades en este puerto"));
        }
        let Some(a) = &mut self.activo else { return Err(Fallo::ausente("elegir la velocidad")) };
        puerto::anunciar(&mut a.fw, &p, bits)?;
        puerto::estado_puerto(&mut a.fw, puerto::PUERTO_ABAJO)?;
        puerto::estado_puerto(&mut a.fw, puerto::PUERTO_ARRIBA)?;
        self.enlace = EstadoEnlace::default();
        Ok(())
    }

    pub fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if (que.magico && !self.cap.despertar_magico) || (que.enlace && !self.cap.despertar_enlace) {
            return Err(Fallo::no_soportado("despertar al equipo de esa forma"));
        }
        self.wol = if que.magico { puerto::WOL_MAGICO } else { 0 } | if que.enlace { puerto::WOL_ENLACE } else { 0 };
        Ok(())
    }

    pub fn contadores(&self) -> Contadores {
        let c = &self.cuentas;
        let (mut rx, mut tx) = (0u64, 0u64);
        if let Some(a) = &self.activo {
            for canal in &a.canales {
                rx = rx.saturating_add(canal.rq.errores);
                tx = tx.saturating_add(canal.sq.errores);
            }
        }
        let v = &self.del_vport;
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: rx.saturating_add(v.rx_errores),
            rx_perdidas: self.sin_buffer,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores.saturating_add(tx).saturating_add(v.tx_errores),
            interrupciones: c.interrupciones,
            otros: alloc::vec![
                (String::from("reinicios"), self.reinicios.total),
                (String::from("tramas recibidas según el vport"), v.rx_tramas),
                (String::from("bytes recibidos según el vport"), v.rx_bytes),
                (String::from("tramas enviadas según el vport"), v.tx_tramas),
                (String::from("bytes enviados según el vport"), v.tx_bytes),
                (String::from("difusiones recibidas"), v.rx_difusion),
                (String::from("multidifusiones recibidas"), v.rx_grupo),
            ],
        }
    }

    pub fn describir(&self) -> String {
        let (mayor, menor, rev) = self.version_fw;
        let mut t = format!(
            "{}, firmware {}.{}.{}, {} canales, MTU {}, MAC {}\n{}\n",
            self.chip(),
            mayor,
            menor,
            rev,
            self.colas(),
            self.mtu,
            rednube::texto_mac(&self.mac),
            self.enlace.texto()
        );
        if let Some(a) = &self.activo {
            t.push_str(&format!("{} páginas prestadas al firmware\n", a.fw.paginas.prestadas()));
            for (i, c) in a.canales.iter().enumerate() {
                t.push_str(&format!(
                    "canal {}: SQ {} ({} pendientes), RQ {} de {} búferes de {} bytes\n",
                    i,
                    c.sq.numero,
                    c.sq.pendientes(),
                    c.rq.numero,
                    1u32 << c.rq.log,
                    c.rq.tam
                ));
            }
        }
        t
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let perdidas: usize = self.activo.as_ref().map_or(0, |a| a.canales.iter().map(|c| c.sq.pendientes()).sum());
        let mut notas = Vec::new();
        if self.wol != 0
            && let Some(a) = &mut self.activo
        {
            match puerto::despertar(&mut a.fw, self.wol) {
                Ok(()) => notas.push(String::from("queda armado para despertar al equipo")),
                Err(f) => notas.push(format!("no se pudo armar el despertar: {}", f)),
            }
        }
        self.apagar();
        self.suspendido = true;
        self.enlace = EstadoEnlace::default();
        self.dicho = self.enlace;
        notas.push(format!("firmware apagado; {} envíos sin confirmar", perdidas));
        notas
    }

    pub fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        // La tabla MSI-X no sobrevive a la suspensión: se pide de nuevo.
        self.vectores = None;
        controlador::pci::Capacidades::de(&self.aparato).despertar()?;
        if let Err(f) = self.levantar() {
            self.ausente = true;
            return Err(f);
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("firmware y colas creados de nuevo")] })
    }
}

impl Drop for Mlx5 {
    fn drop(&mut self) {
        self.apagar();
    }
}
