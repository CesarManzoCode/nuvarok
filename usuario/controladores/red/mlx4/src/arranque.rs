//! Poner en marcha el HCA. La función física arranca el firmware, le presta la
//! memoria que pide (la del firmware y la de contexto, ICM) y lo inicia con
//! las tablas de QP, CQ, EQ, MPT, MTT y grupos; una virtual solo pregunta lo
//! que la física le dejó.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Fallo, espera};

use crate::hcr::{Ordenes, b8, b16, b32, b64, op, p8, p32, p64};
use crate::recursos::{Direccion, Equipo, Puerto, Reparto, banderas};

/// El semáforo que dice que ya hay quien maneje la función física.
const DUENO: usize = 0x8069c;
const PAGINA: usize = 4096;
/// Entradas de 16 bytes que caben en un buzón.
const POR_BUZON: usize = 256;
/// Bytes de una entrada de grupo (MCG), en log2.
const LOG_MCG: u8 = 10;
const LOG_GRUPOS: u32 = 10;
const LOG_RD_POR_QP: u32 = 2;

/// La memoria prestada al firmware. La guarda quien llama: si el arranque
/// falla a medias, no se puede soltar antes de reiniciar la función.
#[derive(Default)]
pub struct Prestada {
    /// Se tomó el semáforo de propiedad: hay que soltarlo.
    pub tomado: bool,
    firmware: Option<Coherente>,
    auxiliar: Option<Coherente>,
    /// Cada región con su dirección en la memoria de contexto.
    contexto: Vec<(u64, Coherente)>,
    /// Dónde está la MTT: la función física la escribe ahí mismo.
    mtt: u64,
}

impl Prestada {
    /// La entrada `indice` de la MTT, de `tam` bytes, apunta a la página `bus`.
    pub fn poner_mtt(&self, indice: u32, tam: u64, bus: u64) -> Result<(), Fallo> {
        let en = u64::from(indice) * tam;
        let region = self.contexto.iter().find(|(v, _)| *v == self.mtt).map(|(_, m)| m);
        match region {
            Some(m) if en.saturating_add(8) <= m.largo() as u64 && en % 8 == 0 => {
                // El bit 0 marca la entrada como presente.
                m.escribir::<u64>(en as usize, (bus | 1).to_be());
                Ok(())
            }
            _ => Err(Fallo::protocolo("una entrada de la MTT fuera de su tabla")),
        }
    }
}

pub struct Arrancado {
    pub equipo: Equipo,
    pub reparto: Reparto,
    pub eq_primera: u32,
    pub eq_cuantas: u32,
    /// `(BAR, desplazamiento, palabras)` donde el firmware deja sus fallos.
    pub fallos: Option<(u32, u64, u32)>,
}

/// Le entrega al firmware las páginas de `m`; con `virt`, en esa dirección de
/// la memoria de contexto.
fn mapear(o: &mut Ordenes, codigo: u16, m: &Coherente, virt: Option<u64>) -> Result<(), Fallo> {
    let paginas = m.largo() / PAGINA;
    let mut hecho = 0;
    while hecho < paginas {
        let cuantas = (paginas - hecho).min(POR_BUZON);
        let mut d = alloc::vec![0u8; cuantas * 16];
        for i in 0..cuantas {
            let desde = (hecho + i) * PAGINA;
            if let Some(v) = virt {
                p64(&mut d, i * 16, v.wrapping_add(desde as u64));
            }
            p64(&mut d, i * 16 + 8, m.bus_en(desde));
        }
        o.con_entrada(codigo, 0, cuantas as u32, &d)?;
        hecho += cuantas;
    }
    Ok(())
}

fn version(v: u64) -> (u32, u32, u32) {
    // Los dos campos bajos vienen cambiados de lugar.
    ((v >> 32) as u32 & 0xffff, (v & 0xffff) as u32, (v >> 16) as u32 & 0xffff)
}

/// Lo que dice `QUERY_DEV_CAP`.
struct Capacidad {
    reservadas_qp: u32,
    reservadas_cq: u32,
    reservadas_mpt: u32,
    reservadas_mtt: u32,
    reservadas_eq: u32,
    reservadas_uar: u32,
    reservados_pd: u32,
    max_eq: u32,
    eq_del_sistema: u32,
    tam_uar: u64,
    log_gso: u32,
    toeplitz: bool,
    log_tabla_rss: u32,
    puertos: u8,
    banderas: u64,
    max_icm: u64,
    contadores: u32,
    rdmarc: u64,
    qpc: u64,
    aux: u64,
    altc: u64,
    eqc: u64,
    cqc: u64,
    srq: u64,
    cmpt: u64,
    mtt: u64,
    dmpt: u64,
}

fn capacidad(o: &mut Ordenes) -> Result<Capacidad, Fallo> {
    let d = o.con_salida(op::QUERY_DEV_CAP, 0, 0, 0x100)?;
    let potencia = |v: u8| 1u32 << (v & 0x1f);
    let banderas = u64::from(b32(&d, 0x44)) | u64::from(b32(&d, 0x40)) << 32;
    // `UAR_SZ`: el espacio de timbres mide 2^(v+20) bytes.
    let tam_uar = 1u64 << (20 + u32::from(b8(&d, 0x49) & 0x3f).min(40));
    Ok(Capacidad {
        reservadas_qp: potencia(b8(&d, 0x12) & 0xf),
        reservadas_cq: potencia(b8(&d, 0x1a) & 0xf),
        reservadas_mpt: potencia(b8(&d, 0x22) >> 4),
        reservadas_mtt: potencia(b8(&d, 0x20) >> 4),
        reservadas_eq: potencia(b8(&d, 0x1e) & 0xf),
        reservadas_uar: u32::from(b8(&d, 0x48) >> 4),
        reservados_pd: u32::from(b8(&d, 0x64) >> 4),
        max_eq: potencia(b8(&d, 0x1f) & 0xf),
        eq_del_sistema: u32::from(b16(&d, 0x26) & 0xfff),
        tam_uar,
        log_gso: u32::from(b8(&d, 0x2d) & 0x1f),
        toeplitz: b8(&d, 0x2e) & 0x10 != 0,
        log_tabla_rss: u32::from(b8(&d, 0x2e) & 0xf),
        puertos: b8(&d, 0x37) & 0xf,
        banderas,
        max_icm: b64(&d, 0xa0),
        contadores: if banderas & 1 << 48 != 0 { b32(&d, 0x68) } else { 0 },
        rdmarc: u64::from(b16(&d, 0x80)),
        qpc: u64::from(b16(&d, 0x82)),
        aux: u64::from(b16(&d, 0x84)),
        altc: u64::from(b16(&d, 0x86)),
        eqc: u64::from(b16(&d, 0x88)),
        cqc: u64::from(b16(&d, 0x8a)),
        srq: u64::from(b16(&d, 0x8c)),
        cmpt: u64::from(b16(&d, 0x8e)),
        mtt: u64::from(b16(&d, 0x90)),
        dmpt: u64::from(b16(&d, 0x92)),
    })
}

/// Los puertos que pueden ser Ethernet.
fn puertos(o: &mut Ordenes, cuantos: u8) -> Result<[Puerto; 2], Fallo> {
    let mut p = [Puerto::default(); 2];
    for n in 1..=cuantos.min(2) {
        let d = o.con_salida(op::QUERY_PORT, 0, u32::from(n), 0x100)?;
        // Bit 1: Ethernet.
        if b8(&d, 0x00) & 2 == 0 {
            continue;
        }
        p[usize::from(n - 1)] = Puerto {
            numero: n,
            mtu_eth: b16(&d, 0x02),
            mac: b64(&d, 0x10) & 0xffff_ffff_ffff,
            log_macs: b8(&d, 0x0a) & 0xf,
        };
    }
    Ok(p)
}

fn redondo(n: u32) -> u32 {
    n.clamp(1, 1 << 30).next_power_of_two()
}

fn sumidero(contadores: u32) -> u8 {
    contadores.checked_sub(1).map_or(0xff, |n| n.min(0xff) as u8)
}

/// Las tablas de la memoria de contexto, en el orden en que se piden.
#[derive(Clone, Copy, PartialEq)]
enum Tabla {
    Qp,
    Rdmarc,
    Altc,
    Aux,
    Srq,
    Cq,
    Eq,
    Dmpt,
    Cmpt,
    Mtt,
    Mcg,
}

struct Lugar {
    tabla: Tabla,
    num: u32,
    entrada: u64,
    largo: u64,
    base: u64,
}

/// Arranca la función física. `bar0` es para el semáforo.
pub fn fisica(
    o: &mut Ordenes,
    bar0: &Registros,
    dma: &Dma,
    prestada: &mut Prestada,
    contador: &mut u8,
) -> Result<Arrancado, Fallo> {
    if bar0.largo() < DUENO + 4 {
        return Err(Fallo::protocolo("el BAR 0 no llega al semáforo de propiedad"));
    }
    if bar0.leer32(DUENO) != 0 {
        return Err(Fallo::no_soportado("un HCA que ya tiene dueño (su semáforo de propiedad está tomado)"));
    }
    prestada.tomado = true;

    let fw = o.con_salida(op::QUERY_FW, 0, 0, 0x100)?;
    let paginas_fw = usize::from(b16(&fw, 0x00));
    let revision = b16(&fw, 0x0a);
    if revision != 3 {
        return Err(Fallo::no_soportado(&format!(
            "la revisión {} de la interfaz de órdenes (se habla la 3: firmware 2.7 o posterior)",
            revision
        )));
    }
    if paginas_fw == 0 {
        return Err(Fallo::protocolo("el firmware no dice cuánta memoria necesita"));
    }
    let firmware = prestada.firmware.insert(dma.coherente(paginas_fw * PAGINA)?);
    if mapear(o, op::MAP_FA, firmware, None).is_err() {
        // Quedó en marcha de antes: se cierra y se vuelve a probar.
        let _ = o.simple(op::CLOSE_HCA, 0, 0, 0);
        o.simple(op::UNMAP_FA, 0, 0, 0)?;
        mapear(o, op::MAP_FA, firmware, None)?;
    }
    o.simple(op::RUN_FW, 0, 0, 0)?;

    let c = capacidad(o)?;
    if c.puertos == 0 || c.puertos > 2 {
        return Err(Fallo::protocolo(format!("el aparato dice tener {} puertos", c.puertos)));
    }
    if c.banderas & banderas::DIRECCION_UC == 0 || c.banderas & banderas::DIRECCION_MC == 0 {
        return Err(Fallo::no_soportado("un firmware sin reparto por grupos (modo B0)"));
    }
    if [c.qpc, c.cqc, c.eqc, c.mtt, c.dmpt, c.cmpt].contains(&0) {
        return Err(Fallo::protocolo("el firmware dice que una entrada de contexto mide 0"));
    }
    let puertos = puertos(o, c.puertos)?;

    // Cuántas entradas de cada cosa. `base_sqpn` es donde van las QP especiales.
    let base_sqpn = redondo(c.reservadas_qp.saturating_add(1)).max(8);
    let primera_qp = base_sqpn.saturating_add(8).next_multiple_of(64);
    let qps = redondo(primera_qp.saturating_add(128)).max(1 << 10);
    let cqs = redondo(c.reservadas_cq.saturating_mul(2)).max(256);
    let mpts = redondo(c.reservadas_mpt.saturating_mul(2)).max(256);
    let mtts = redondo(c.reservadas_mtt.saturating_mul(2)).max(1 << 14);
    let eqs = if c.eq_del_sistema != 0 { redondo(c.eq_del_sistema) } else { redondo(c.max_eq.min(64)) };
    let srqs = 64u32;
    let cmpts = 4u32 << 24;

    let mut lugares: Vec<Lugar> = [
        (Tabla::Qp, qps, c.qpc),
        (Tabla::Rdmarc, qps << LOG_RD_POR_QP, c.rdmarc),
        (Tabla::Altc, qps, c.altc),
        (Tabla::Aux, qps, c.aux),
        (Tabla::Srq, srqs, c.srq),
        (Tabla::Cq, cqs, c.cqc),
        (Tabla::Eq, eqs, c.eqc),
        (Tabla::Dmpt, mpts, c.dmpt),
        (Tabla::Cmpt, cmpts, c.cmpt),
        (Tabla::Mtt, mtts, c.mtt),
        (Tabla::Mcg, 1 << LOG_GRUPOS, 1 << LOG_MCG),
    ]
    .into_iter()
    .map(|(tabla, num, entrada)| Lugar {
        tabla,
        num,
        entrada,
        largo: (u64::from(num) * entrada).max(PAGINA as u64),
        base: 0,
    })
    .collect();
    // De mayor a menor, pegadas: así cada una queda alineada a su tamaño.
    lugares.sort_by(|a, b| b.largo.cmp(&a.largo));
    let mut total = 0u64;
    for l in &mut lugares {
        l.base = total;
        total = total.saturating_add(l.largo);
    }
    if total > c.max_icm {
        return Err(Fallo::no_soportado("un aparato con tan poca memoria de contexto"));
    }
    let base = |t: Tabla| lugares.iter().find(|l| l.tabla == t).map_or(0, |l| l.base);

    let paginas_aux = o.inmediata(op::SET_ICM_SIZE, 0, 0, total)?;
    if paginas_aux == 0 || paginas_aux > 1 << 18 {
        return Err(Fallo::protocolo(format!("el firmware pide {} páginas auxiliares", paginas_aux)));
    }
    let auxiliar = prestada.auxiliar.insert(dma.coherente(paginas_aux as usize * PAGINA)?);
    mapear(o, op::MAP_ICM_AUX, auxiliar, None)?;

    let mut zona = |o: &mut Ordenes, virt: u64, bytes: u64| -> Result<(), Fallo> {
        let largo = usize::try_from(bytes.next_multiple_of(PAGINA as u64))
            .map_err(|_| Fallo::protocolo("una tabla de contexto imposible"))?;
        let m = dma.coherente(largo)?;
        mapear(o, op::MAP_ICM, &m, Some(virt))?;
        prestada.contexto.push((virt, m));
        Ok(())
    };
    let eq_fisicas = if c.eq_del_sistema != 0 { c.eq_del_sistema } else { eqs };
    for l in &lugares {
        if l.tabla == Tabla::Cmpt {
            // Una región por tipo (QP, SRQ, CQ, EQ) de 2^24 entradas, de la que
            // solo se respaldan las que hay.
            for (tipo, num) in [(0u64, qps), (1, srqs), (2, cqs), (3, eq_fisicas)] {
                zona(o, l.base + (tipo * c.cmpt << 24), u64::from(num) * c.cmpt)?;
            }
        } else {
            let num = if l.tabla == Tabla::Eq { eq_fisicas } else { l.num };
            zona(o, l.base, u64::from(num) * l.entrada)?;
        }
    }

    // Los timbres de la primera página libre: las bajas son del firmware y las
    // de las EQ.
    prestada.mtt = base(Tabla::Mtt);
    let num_uar = (c.tam_uar / PAGINA as u64).min(1 << 24) as u32;

    let mut h = alloc::vec![0u8; 0x200];
    p8(&mut h, 0x00, 2);
    // Línea de caché de 64 bytes.
    p8(&mut h, 0x0e, 2 << 5);
    let mut b = 1u32;
    if c.banderas & banderas::IPOIB_CSUM != 0 {
        b |= 1 << 3;
    }
    if c.banderas & banderas::RSS_FRAGMENTOS != 0 {
        b |= 1 << 13;
    }
    p32(&mut h, 0x14, b);
    p64(&mut h, 0x30, base(Tabla::Qp));
    p8(&mut h, 0x37, qps.trailing_zeros() as u8);
    p64(&mut h, 0x48, base(Tabla::Srq));
    p8(&mut h, 0x4f, srqs.trailing_zeros() as u8);
    p64(&mut h, 0x50, base(Tabla::Cq));
    p8(&mut h, 0x57, cqs.trailing_zeros() as u8);
    p64(&mut h, 0x60, base(Tabla::Altc));
    p64(&mut h, 0x70, base(Tabla::Aux));
    p64(&mut h, 0x80, base(Tabla::Eq));
    if c.eq_del_sistema != 0 {
        p8(&mut h, 0x87, 0x1f);
        crate::hcr::p16(&mut h, 0x8a, c.eq_del_sistema as u16);
    } else {
        p8(&mut h, 0x87, eqs.trailing_zeros() as u8);
    }
    p64(&mut h, 0x90, base(Tabla::Rdmarc));
    p8(&mut h, 0x97, LOG_RD_POR_QP as u8);
    p64(&mut h, 0xc0, base(Tabla::Mcg));
    p8(&mut h, 0xd2, LOG_MCG);
    p8(&mut h, 0xd6, LOG_GRUPOS as u8 - 1);
    p8(&mut h, 0xd8, 1 << 3);
    p8(&mut h, 0xdb, LOG_GRUPOS as u8);
    p64(&mut h, 0xf0, base(Tabla::Dmpt));
    p8(&mut h, 0xfb, mpts.trailing_zeros() as u8);
    p64(&mut h, 0x100, base(Tabla::Mtt));
    p64(&mut h, 0x108, base(Tabla::Cmpt));
    p8(&mut h, 0x12a, num_uar.max(1).ilog2() as u8);
    p8(&mut h, 0x12b, 0);
    o.con_entrada(op::INIT_HCA, 0, 0, &h)?;

    let (mut reservadas_eq, mut total_eq, mut reservadas_uar) =
        (c.reservadas_eq.max(c.reservadas_uar.saturating_mul(4)), eqs, c.reservadas_uar);
    if c.eq_del_sistema != 0 {
        let f = o.con_salida(op::QUERY_FUNC, 0, 0, 0x10)?;
        reservadas_eq = u32::from(b16(&f, 0x04));
        total_eq = u32::from(b16(&f, 0x06));
        reservadas_uar = u32::from(b8(&f, 0x0b) & 0xf);
    }
    let eq_cuantas = total_eq.saturating_sub(reservadas_eq);
    if eq_cuantas == 0 {
        return Err(Fallo::protocolo("no queda ninguna EQ libre"));
    }
    let uar = reservadas_uar.max(128).max((reservadas_eq + 8) / 4 + 1);
    if uar >= num_uar {
        return Err(Fallo::no_soportado("un espacio de timbres (BAR 2) tan chico"));
    }
    o.simple(op::CONF_SPECIAL_QP, 0, base_sqpn, 0)?;

    *contador = sumidero(c.contadores);
    let equipo = Equipo {
        version: version(b64(&fw, 0x00)),
        banderas: c.banderas,
        puertos,
        rss_toeplitz: c.toeplitz,
        log_tabla_rss: c.log_tabla_rss,
        log_gso: c.log_gso,
        eqe: 32,
        eqe_campos: 0,
        cqe: 32,
        cqe_campos: 0,
        uar,
        pd: c.reservados_pd.max(1),
        direccion: Direccion::Tablas,
        hash_mc: true,
        mtt_entrada: c.mtt,
    };
    let reparto = Reparto::Fisica {
        qp: primera_qp,
        fin_qp: qps,
        cq: c.reservadas_cq,
        fin_cq: cqs,
        mpt: c.reservadas_mpt,
        fin_mpt: mpts,
        mtt: c.reservadas_mtt.next_multiple_of(8),
        fin_mtt: mtts,
    };
    // El BAR viene en los dos bits altos, contando de a dos.
    let fallos = Some((u32::from(b8(&fw, 0x3c) >> 6) * 2, b64(&fw, 0x30), b32(&fw, 0x38)));
    Ok(Arrancado { equipo, reparto, eq_primera: reservadas_eq, eq_cuantas, fallos })
}

/// Cierra el HCA y recupera la memoria prestada. Si falla, hay que reiniciar
/// la función antes de soltarla.
pub fn cerrar(o: &mut Ordenes, bar0: &Registros, prestada: &Prestada) -> Result<(), Fallo> {
    o.simple(op::CLOSE_HCA, 0, 0, 0)?;
    for (virt, m) in &prestada.contexto {
        o.simple(op::UNMAP_ICM, 0, (m.largo() / PAGINA) as u32, *virt)?;
    }
    o.simple(op::UNMAP_ICM_AUX, 0, 0, 0)?;
    o.simple(op::UNMAP_FA, 0, 0, 0)?;
    bar0.escribir32(DUENO, 0);
    // El firmware tarda en quedar libre para otro dueño.
    espera::pausa_ms(1000);
    Ok(())
}

/// Lo que la función física le dejó a una virtual.
pub fn virtual_(o: &mut Ordenes, contador: &mut u8) -> Result<Arrancado, Fallo> {
    let h = o.con_salida(op::QUERY_HCA, 0, 0, 0x200)?;
    if b8(&h, 0x04) != 0 {
        return Err(Fallo::no_soportado("las capacidades globales que pide la función física"));
    }
    let direccion = if b32(&h, 0x14) & 1 << 6 != 0 {
        Direccion::Reglas
    } else if b8(&h, 0xd8) & 8 != 0 {
        Direccion::Virtual
    } else {
        return Err(Fallo::no_soportado("el reparto A0 que eligió la función física"));
    };
    let (mut eqe, mut eqe_campos) = if b8(&h, 0x58) & 0x20 != 0 { (64, 32) } else { (32, 0) };
    let (mut cqe, mut cqe_campos) = if b8(&h, 0x58) & 0x40 != 0 { (64, 32) } else { (32, 0) };
    let paso = b8(&h, 0x5b);
    if paso != 0 {
        cqe = 1usize << ((paso & 0x3) + 5);
        eqe = 1usize << (((paso & 0x30) >> 4) + 5);
        (eqe_campos, cqe_campos) = (0, 0);
    }
    if b8(&h, 0x12b) != 0 {
        return Err(Fallo::no_soportado("páginas de timbres más grandes que las del sistema"));
    }

    let c = capacidad(o)?;
    let fw = o.con_salida(op::QUERY_FW, 0, 0, 0x100)?;
    // Se avisa que se entienden VLAN dobles y cualquier cantidad de EQ.
    let f = o.con_salida(op::QUERY_FUNC_CAP, 0, 1 << 30 | 1 << 31, 0x80)?;
    let tipos = b8(&f, 0x00);
    if tipos & 0x80 == 0 {
        return Err(Fallo::no_soportado("una función virtual sin Ethernet"));
    }
    if b32(&f, 0x04) & !0x7 != 0 {
        return Err(Fallo::no_soportado("cómo arma los contextos la función física"));
    }
    let cuantos = b8(&f, 0x01);
    if cuantos == 0 || cuantos > 2 {
        return Err(Fallo::protocolo(format!("la función virtual dice tener {} puertos", cuantos)));
    }
    let max_eq = b32(&f, 0x2c) & 0x00ff_ffff;
    let reservadas_eq = b32(&f, 0x30) & 0x00ff_ffff;
    for n in 1..=cuantos {
        let p = o.con_salida(op::QUERY_FUNC_CAP, 1, u32::from(n), 0x40)?;
        // VLAN o MAC forzadas por la física, o un puerto que no es el mismo.
        if b8(&p, 0x0c) & 0xc0 != 0 || b8(&p, 0x03) != n {
            return Err(Fallo::no_soportado("la configuración que la física le impone a esta función"));
        }
    }
    let puertos = puertos(o, cuantos)?;
    let eq_cuantas = max_eq.saturating_sub(reservadas_eq);
    if eq_cuantas == 0 {
        return Err(Fallo::protocolo("la función física no dejó ninguna EQ"));
    }

    *contador = sumidero(c.contadores);
    let equipo = Equipo {
        version: version(b64(&fw, 0x00)),
        banderas: c.banderas,
        puertos,
        rss_toeplitz: c.toeplitz,
        log_tabla_rss: c.log_tabla_rss,
        log_gso: c.log_gso,
        eqe,
        eqe_campos,
        cqe,
        cqe_campos,
        uar: c.reservadas_uar.max(128),
        pd: c.reservados_pd.max(1),
        direccion,
        hash_mc: c.banderas & banderas::DIRECCION_MC != 0,
        mtt_entrada: c.mtt,
    };
    Ok(Arrancado { equipo, reparto: Reparto::Virtual, eq_primera: reservadas_eq, eq_cuantas, fallos: None })
}
