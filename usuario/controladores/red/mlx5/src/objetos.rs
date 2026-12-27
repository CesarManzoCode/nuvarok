//! Los objetos que se crean en el firmware: UAR, dominios, clave de memoria,
//! EQ, CQ, SQ, RQ, TIS, TIR y RQT. Los campos son los de cada contexto del PRM.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::Coherente;

use crate::anillos::{Cq, Rq, Sq};
use crate::campos::{self, Campo, Entrada};
use crate::eq::Eq;
use crate::fw::Firmware;
use crate::ordenes::op;

/// El número de un objeto en la salida de su creación.
const NUMERO: Campo = (0x48, 24);
/// El de una EQ.
const NUMERO_EQ: Campo = (0x58, 8);
const PAGINA: usize = 4096;
/// Estados de una SQ o una RQ.
const RST: u32 = 0;
const RDY: u32 = 1;
/// `modify_bitmask` de una RQ: el quitado de VLAN.
const MODIFICAR_VSD: u64 = 1 << 1;

/// Un campo de un contexto que empieza en el byte `base`.
fn en(base: usize, (bit, ancho): Campo) -> Campo {
    (base * 8 + bit, ancho)
}

/// La lista de páginas de una memoria contigua, a partir del byte `desde`.
fn paginas(e: &mut Entrada, desde: usize, memoria: &Coherente) {
    for i in 0..memoria.largo() / PAGINA {
        campos::bytes(&mut e.0, desde + i * 8, &memoria.bus_en(i * PAGINA).to_be_bytes());
    }
}

fn crear(fw: &mut Firmware, e: Entrada) -> Result<u32, Fallo> {
    let r = fw.orden(e, 16)?;
    Ok(campos::leer(&r, NUMERO))
}

/// Pide un número sin parámetros: UAR, PD o dominio de transporte.
pub fn reservar(fw: &mut Firmware, operacion: u16) -> Result<u32, Fallo> {
    crear(fw, Entrada::nueva(operacion, 16))
}

/// Un contador de cola (`ALLOC_Q_COUNTER`).
pub fn reservar_contador(fw: &mut Firmware) -> Result<u32, Fallo> {
    let r = fw.orden(Entrada::nueva(op::ALLOC_Q_COUNTER, 16), 16)?;
    Ok(campos::leer(&r, NUMERO_EQ))
}

/// Destruye el objeto `numero`.
pub fn destruir(fw: &mut Firmware, operacion: u16, numero: u32) -> Result<(), Fallo> {
    let campo = match operacion {
        op::DESTROY_EQ | op::DEALLOC_Q_COUNTER => NUMERO_EQ,
        _ => NUMERO,
    };
    fw.orden(Entrada::nueva(operacion, 16).campo(campo, numero), 16)?;
    Ok(())
}

/// Una clave de memoria que alcanza todo lo que la IOMMU deje ver al aparato
/// (modo PA). Devuelve la clave.
pub fn crear_llave(fw: &mut Firmware, pd: u32) -> Result<u32, Fallo> {
    const VARIANTE: u32 = 0x2a;
    let mkc = |c: Campo| en(0x10, c);
    let e = Entrada::nueva(op::CREATE_MKEY, 0x110)
        // Lectura y escritura locales.
        .campo(mkc((0x14, 1)), 1)
        .campo(mkc((0x15, 1)), 1)
        // Sin QP, con la variante de la clave.
        .campo(mkc((0x20, 24)), 0x00ff_ffff)
        .campo(mkc((0x38, 8)), VARIANTE)
        // length64 y PD.
        .campo(mkc((0x60, 1)), 1)
        .campo(mkc((0x68, 24)), pd);
    Ok(crear(fw, e)? << 8 | VARIANTE)
}

/// Una EQ de `1 << log` entradas en el vector MSI-X `vector`.
pub fn crear_eq(fw: &mut Firmware, log: u32, vector: u32, uar: u32, sucesos: u64) -> Result<Eq, Fallo> {
    let entradas = 1u32 << log;
    let anillo = Eq::memoria(&fw.dma, entradas)?;
    let eqc = |c: Campo| en(0x10, c);
    let mut e = Entrada::nueva(op::CREATE_EQ, 0x110 + anillo.largo() / PAGINA * 8)
        .campo(eqc((0x63, 5)), log)
        .campo(eqc((0x68, 24)), uar)
        .campo(eqc((0xb8, 8)), vector)
        .largo64(0x58, sucesos);
    paginas(&mut e, 0x110, &anillo);
    let r = fw.orden(e, 16)?;
    let numero = campos::leer(&r, NUMERO_EQ) as u8;
    let eq = Eq::nueva(anillo, entradas, numero, uar as usize * PAGINA);
    eq.timbre(&fw.regs, true);
    Ok(eq)
}

/// Crea `cq` en el firmware, con sucesos hacia la EQ `eqn`.
pub fn crear_cq(fw: &mut Firmware, cq: &mut Cq, uar: u32, eqn: u8, moderar: bool) -> Result<(), Fallo> {
    let cqc = |c: Campo| en(0x10, c);
    let mut e = Entrada::nueva(op::CREATE_CQ, 0x110 + cq.anillo.largo() / PAGINA * 8)
        .campo(cqc((0x63, 5)), cq.log)
        .campo(cqc((0x68, 24)), uar)
        .campo(cqc((0xb8, 8)), u32::from(eqn));
    if moderar {
        // Un suceso cada 32 terminaciones o a los 8 µs.
        e = e.campo(cqc((0x84, 12)), 8).campo(cqc((0x90, 16)), 32);
    }
    campos::bytes(&mut e.0, 0x10 + 0x38, &cq.registro.bus().to_be_bytes());
    paginas(&mut e, 0x110, &cq.anillo);
    cq.numero = crear(fw, e)?;
    Ok(())
}

/// Los campos comunes de la cola de trabajo dentro de un contexto de SQ o RQ.
fn cola_de_trabajo(mut e: Entrada, tipo_cola: u32, pd: u32, uar: u32, log_paso: u32, log: u32, registro: u64, anillo: &Coherente) -> Entrada {
    let wq = |c: Campo| en(0x50, c);
    e = e
        .campo(wq((0x00, 4)), tipo_cola)
        .campo(wq((0x48, 24)), pd)
        .campo(wq((0x68, 24)), uar)
        .campo(wq((0x10c, 4)), log_paso)
        .campo(wq((0x11b, 5)), log);
    campos::bytes(&mut e.0, 0x50 + 0x10, &registro.to_be_bytes());
    paginas(&mut e, 0x110, anillo);
    e
}

/// Cíclica.
const WQ_CICLICA: u32 = 1;

/// Crea la SQ (y la deja lista), con terminaciones en su CQ.
pub fn crear_sq(fw: &mut Firmware, sq: &mut Sq, tis: u32, pd: u32, uar: u32, en_linea: u32) -> Result<(), Fallo> {
    let sqc = |c: Campo| en(0x20, c);
    let e = Entrada::nueva(op::CREATE_SQ, 0x110 + sq.anillo.largo() / PAGINA * 8)
        // flush_in_error_en, min_wqe_inline_mode, estado.
        .campo(sqc((0x03, 1)), 1)
        .campo(sqc((0x05, 3)), en_linea)
        .campo(sqc((0x08, 4)), RST)
        .campo(sqc((0x48, 24)), sq.cq.numero)
        .campo(sqc((0x100, 16)), 1)
        .campo(sqc((0x168, 24)), tis);
    let e = cola_de_trabajo(e, WQ_CICLICA, pd, uar, 6, sq.log, sq.registro.bus(), &sq.anillo);
    sq.numero = crear(fw, e)?;
    let m = Entrada::nueva(op::MODIFY_SQ, 0x110)
        .campo((0x40, 4), RST)
        .campo((0x48, 24), sq.numero)
        .campo(sqc((0x08, 4)), RDY);
    fw.orden(m, 16)?;
    Ok(())
}

/// Crea la RQ (y la deja lista). `quitar_vlan`: deja la etiqueta aparte.
pub fn crear_rq(fw: &mut Firmware, rq: &mut Rq, pd: u32, quitar_vlan: bool, contador: u32) -> Result<(), Fallo> {
    let rqc = |c: Campo| en(0x20, c);
    let e = Entrada::nueva(op::CREATE_RQ, 0x110 + rq.anillo.largo() / PAGINA * 8)
        // vlan_strip_disable, flush_in_error_en, estado.
        .campo(rqc((0x03, 1)), u32::from(!quitar_vlan))
        .campo(rqc((0x0d, 1)), 1)
        .campo(rqc((0x08, 4)), RST)
        .campo(rqc((0x48, 24)), rq.cq.numero)
        // El contador de cola donde cuenta lo que se pierde.
        .campo(rqc((0x60, 8)), contador);
    let e = cola_de_trabajo(e, WQ_CICLICA, pd, 0, 4, rq.log, rq.registro.bus(), &rq.anillo);
    rq.numero = crear(fw, e)?;
    let m = Entrada::nueva(op::MODIFY_RQ, 0x110)
        .campo((0x40, 4), RST)
        .campo((0x48, 24), rq.numero)
        .campo(rqc((0x08, 4)), RDY);
    fw.orden(m, 16)?;
    Ok(())
}

/// Cambia el quitado de VLAN de una RQ en marcha.
pub fn quitar_vlan_rq(fw: &mut Firmware, rqn: u32, quitar: bool) -> Result<(), Fallo> {
    let rqc = |c: Campo| en(0x20, c);
    let m = Entrada::nueva(op::MODIFY_RQ, 0x110)
        .campo((0x40, 4), RDY)
        .campo((0x48, 24), rqn)
        .largo64(0x10, MODIFICAR_VSD)
        .campo(rqc((0x08, 4)), RDY)
        .campo(rqc((0x03, 1)), u32::from(!quitar));
    fw.orden(m, 16)?;
    Ok(())
}

pub fn crear_tis(fw: &mut Firmware, td: u32) -> Result<u32, Fallo> {
    crear(fw, Entrada::nueva(op::CREATE_TIS, 0xc0).campo(en(0x20, (0x128, 24)), td))
}

/// Una tabla de indirección de `tamano` entradas sobre `colas`, en ronda.
pub fn crear_rqt(fw: &mut Firmware, colas: &[u32], tamano: usize) -> Result<u32, Fallo> {
    let rqtc = |c: Campo| en(0x20, c);
    let mut e = Entrada::nueva(op::CREATE_RQT, 0x110 + tamano * 4)
        .campo(rqtc((0xb0, 16)), tamano as u32)
        .campo(rqtc((0xd0, 16)), tamano as u32);
    let ronda: Vec<u32> = colas.iter().copied().cycle().take(tamano).collect();
    for (i, n) in ronda.iter().enumerate() {
        campos::bytes(&mut e.0, 0x110 + i * 4, &n.to_be_bytes());
    }
    crear(fw, e)
}

/// Qué entra en el reparto de una TIR.
#[derive(Clone, Copy)]
pub enum Reparto {
    /// Solo las direcciones IP.
    Ip { ipv6: bool },
    /// Direcciones y puertos.
    Puertos { ipv6: bool, udp: bool },
    Ninguno,
}

/// Una TIR: `rqt` reparte entre las colas; `directa` va a una sola.
pub fn crear_tir(fw: &mut Firmware, td: u32, rqt: Option<u32>, directa: u32, reparto: Reparto) -> Result<u32, Fallo> {
    let tirc = |c: Campo| en(0x20, c);
    let mut e = Entrada::nueva(op::CREATE_TIR, 0x110).campo(tirc((0x128, 24)), td);
    match rqt {
        None => e = e.campo(tirc((0xe8, 24)), directa),
        Some(tabla) => {
            // disp_type indirecta, reparto Toeplitz y su clave.
            e = e.campo(tirc((0x20, 4)), 1).campo(tirc((0x108, 24)), tabla).campo(tirc((0x120, 4)), 2);
            campos::bytes(&mut e.0, 0x20 + 0x28, &rednube::CLAVE_RSS);
            // l3_prot_type, l4_prot_type y los campos elegidos: IP de origen y
            // destino (bits 0 y 1) y puertos (2 y 3).
            let (l3, l4, campos_hash) = match reparto {
                Reparto::Ip { ipv6 } => (ipv6, false, 0x3),
                Reparto::Puertos { ipv6, udp } => (ipv6, udp, 0xf),
                Reparto::Ninguno => (false, false, 0),
            };
            e = e
                .campo(tirc((0x280, 1)), u32::from(l3))
                .campo(tirc((0x281, 1)), u32::from(l4))
                .campo(tirc((0x282, 30)), campos_hash);
        }
    }
    crear(fw, e)
}
