//! La memoria del equipo donde las fases 5 y 7 guardan el contexto de sus
//! colas. La pide y la entrega la función física.

use alloc::vec::Vec;

use controlador::pci::Dma;
use controlador::pci::dma::Coherente;
use controlador::{Con, Fallo};

use crate::hwrm::{Hwrm, Peticion};
use crate::regs::*;

const PAGINA: usize = 4096;
const HOJA: usize = PAGINA / 8;
const POR_TROZO: usize = 16;
/// Tope de lo que se entrega por tipo (512 × 512 páginas es el formato).
const MAXIMO: usize = 64 * 1024 * 1024;

const QP: u16 = 0;
const SRQ: u16 = 1;
const CQ: u16 = 2;
const VNIC: u16 = 3;
const STAT: u16 = 4;
const SP_TQM: u16 = 5;
const FP_TQM: u16 = 6;

/// Lo que dijo el firmware de un tipo de contexto.
#[derive(Clone, Copy, Default)]
struct Tipo {
    tipo: u16,
    largo: u32,
    maximo: u32,
    minimo: u32,
    multiplo: u32,
    valor: u8,
    desplazamiento: Option<usize>,
    instancias: u32,
    partes: [u32; 4],
    cuantas_partes: u8,
}

/// Un bloque ya entregado.
struct Bloque {
    tipo: Tipo,
    instancia: u16,
    entradas: u32,
    /// Niveles de tabla; con el tamaño de página 4 KiB en los bits altos (0).
    nivel: u8,
    tabla: u64,
    _memoria: Vec<Coherente>,
}

pub struct Respaldo {
    v2: bool,
    bloques: Vec<Bloque>,
}

/// Arma las páginas de `largo` bytes con sus tablas.
fn paginar(dma: &Dma, t: &Tipo, largo: usize, niveles: u8) -> Result<(u64, u8, Vec<Coherente>), Fallo> {
    let paginas = largo.div_ceil(PAGINA);
    if paginas == 0 || largo > MAXIMO {
        return Err(Fallo::protocolo(alloc::format!("el firmware pide {} bytes de contexto", largo)));
    }
    let niveles = if paginas > HOJA || niveles > 1 { 2 } else { 1 };
    let mut memoria = Vec::new();
    let mut hojas = Vec::new();
    for _ in 0..paginas.div_ceil(HOJA) {
        hojas.push(dma.coherente(PAGINA).con("una tabla de contexto")?);
    }
    let mut puestas = 0;
    while puestas < paginas {
        let n = (paginas - puestas).min(POR_TROZO);
        let trozo = dma.coherente(n * PAGINA).con("las páginas de contexto")?;
        trozo.poner_cero(0, n * PAGINA);
        for k in 0..n {
            if t.valor != 0 {
                let entrada = t.largo as usize;
                match t.desplazamiento {
                    Some(d) if entrada != 0 => {
                        let mut i = d;
                        while i < PAGINA {
                            trozo.copiar_a(k * PAGINA + i, &[t.valor]);
                            i += entrada;
                        }
                    }
                    _ => trozo.copiar_a(k * PAGINA, &[t.valor; PAGINA]),
                }
            }
            let i = puestas + k;
            if let Some(hoja) = hojas.get(i / HOJA) {
                hoja.escribir::<u64>((i % HOJA) * 8, trozo.bus_en(k * PAGINA) | 1);
            }
        }
        memoria.push(trozo);
        puestas += n;
    }
    let tabla = if niveles == 2 {
        let raiz = dma.coherente(PAGINA).con("la raíz de las tablas de contexto")?;
        for (i, hoja) in hojas.iter().enumerate().take(HOJA) {
            raiz.escribir::<u64>(i * 8, hoja.bus() | 1);
        }
        let bus = raiz.bus();
        memoria.push(raiz);
        bus
    } else {
        hojas.first().map_or(0, |h| h.bus())
    };
    memoria.append(&mut hojas);
    Ok((tabla, niveles, memoria))
}

fn consultar_v1(h: &mut Hwrm, max_colas: u32) -> Result<Vec<Tipo>, Fallo> {
    let r = h.enviar(Peticion::nueva(BACKING_QCAPS, 16))?;
    let valor = r.u8(71);
    let mascara = r.u16(72);
    let tipo = |tipo: u16, largo: u16, maximo: u32, bit: u32, desde: usize| Tipo {
        tipo,
        largo: u32::from(largo),
        maximo,
        valor: if mascara & (1 << bit) != 0 { valor } else { 0 },
        desplazamiento: Some(usize::from(r.u8(desde)) * 4),
        ..Tipo::default()
    };
    let mut qp = tipo(QP, r.u16(16), r.u32(8), 0, 74);
    qp.partes = [u32::from(r.u16(14)), u32::from(r.u16(12)), 0, 0];
    let mut srq = tipo(SRQ, r.u16(24), r.u32(20), 1, 75);
    srq.partes[0] = u32::from(r.u16(18));
    let mut cq = tipo(CQ, r.u16(32), r.u32(28), 2, 76);
    cq.partes[0] = u32::from(r.u16(26));
    let mut vnic = tipo(VNIC, r.u16(38), u32::from(r.u16(34)) + u32::from(r.u16(36)), 3, 77);
    vnic.partes[0] = u32::from(r.u16(34));
    let stat = tipo(STAT, r.u16(44), r.u32(40), 4, 79);
    let tqm = Tipo {
        tipo: SP_TQM,
        largo: u32::from(r.u16(46)),
        minimo: r.u32(48),
        maximo: r.u32(52),
        multiplo: u32::from(r.u8(70)),
        ..Tipo::default()
    };
    let colas = match u32::from(r.u8(78)) {
        0 => max_colas,
        n => n,
    }
    .clamp(1, 8);
    let mut fp = tqm;
    fp.tipo = FP_TQM;
    fp.instancias = (1 << colas) - 1;
    Ok(alloc::vec![qp, srq, cq, vnic, stat, tqm, fp])
}

fn consultar_v2(h: &mut Hwrm) -> Result<Vec<Tipo>, Fallo> {
    let mut tipos = Vec::new();
    let mut n = 0u16;
    for _ in 0..64 {
        let mut p = Peticion::nueva(BACKING_QCAPS_V2, 24);
        p.u16(16, n);
        let r = h.enviar(p)?;
        let banderas = r.u32(12);
        if banderas & 2 != 0 && n <= FP_TQM {
            let con_valor = banderas & 1 != 0;
            let cuantas = r.u8(34).min(4);
            let mut partes = [0; 4];
            for (i, parte) in partes.iter_mut().enumerate().take(usize::from(cuantas)) {
                *parte = r.u32(36 + i * 4);
            }
            tipos.push(Tipo {
                tipo: n,
                largo: u32::from(r.u16(10)),
                maximo: r.u32(24),
                minimo: r.u32(28),
                multiplo: u32::from(r.u8(22)),
                valor: if con_valor { r.u8(20) } else { 0 },
                desplazamiento: Some(usize::from(r.u8(21)) * 4),
                instancias: r.u32(16),
                partes,
                cuantas_partes: cuantas,
            });
        }
        let sigue = r.u16(32);
        if sigue <= n || sigue > FP_TQM {
            break;
        }
        n = sigue;
    }
    Ok(tipos)
}

impl Respaldo {
    /// Pregunta cuánto hace falta y lo reserva; sin RDMA.
    pub fn preparar(h: &mut Hwrm, dma: &Dma, v2: bool, max_colas: u32) -> Result<Respaldo, Fallo> {
        let tipos = if v2 { consultar_v2(h)? } else { consultar_v1(h, max_colas)? };
        let parte = |t: u16, i: usize| tipos.iter().find(|x| x.tipo == t).and_then(|x| x.partes.get(i).copied()).unwrap_or(0);
        let l2 = parte(QP, 0);
        let qp1 = parte(QP, 1);
        let mut bloques = Vec::new();
        for t in &tipos {
            let pedidas = match t.tipo {
                QP => l2.saturating_add(qp1),
                SRQ => parte(SRQ, 0),
                CQ => parte(CQ, 0),
                VNIC | STAT => t.maximo,
                SP_TQM => parte(VNIC, 0).saturating_add(l2).saturating_add(qp1.saturating_mul(2)).saturating_add(t.minimo),
                _ => l2.saturating_add(qp1.saturating_mul(2)),
            };
            if t.largo == 0 || t.maximo == 0 {
                continue;
            }
            let multiplo = t.multiplo.max(1);
            let entradas = pedidas
                .checked_next_multiple_of(multiplo)
                .unwrap_or(pedidas)
                .max(t.minimo)
                .min(t.maximo)
                .max(1);
            let largo = (entradas as usize).saturating_mul(t.largo as usize);
            let niveles = if t.tipo == SP_TQM || t.tipo == FP_TQM { 2 } else { 1 };
            let instancias = if t.instancias == 0 { 1 } else { t.instancias };
            for i in 0..16u16 {
                if instancias & (1 << i) == 0 {
                    continue;
                }
                let (tabla, nivel, memoria) = paginar(dma, t, largo, niveles)?;
                bloques.push(Bloque { tipo: *t, instancia: i, entradas, nivel, tabla, _memoria: memoria });
            }
        }
        Ok(Respaldo { v2, bloques })
    }

    /// Le dice al firmware dónde está; también tras reiniciar la función.
    pub fn entregar(&self, h: &mut Hwrm, largo_maximo: usize) -> Result<(), Fallo> {
        if self.v2 { self.entregar_v2(h) } else { self.entregar_v1(h, largo_maximo) }
    }

    fn entregar_v2(&self, h: &mut Hwrm) -> Result<(), Fallo> {
        for (k, b) in self.bloques.iter().enumerate() {
            let mut p = Peticion::nueva(BACKING_CFG_V2, 64);
            p.u16(16, b.tipo.tipo)
                .u16(18, b.instancia)
                .u32(20, if k + 1 == self.bloques.len() { 2 } else { 0 })
                .u64(24, b.tabla)
                .u32(32, b.entradas)
                .u16(36, b.tipo.largo as u16)
                .u8(38, b.nivel)
                .u8(39, b.tipo.cuantas_partes);
            for (i, parte) in b.tipo.partes.iter().enumerate().take(usize::from(b.tipo.cuantas_partes)) {
                p.u32(40 + i * 4, *parte);
            }
            h.enviar(p)?;
        }
        Ok(())
    }

    fn entregar_v1(&self, h: &mut Hwrm, largo_maximo: usize) -> Result<(), Fallo> {
        let mut p = Peticion::nueva(BACKING_CFG, if largo_maximo < 336 { 256 } else { 336 });
        let mut incluye = 0u32;
        for b in &self.bloques {
            let i = usize::from(b.instancia);
            let largo = b.tipo.largo as u16;
            match b.tipo.tipo {
                QP => {
                    incluye |= 1;
                    p.u32(168, b.entradas).u16(228, b.tipo.partes[1] as u16).u16(230, b.tipo.partes[0] as u16);
                    p.u16(232, largo).u8(24, b.nivel).u64(40, b.tabla);
                }
                SRQ => {
                    incluye |= 2;
                    p.u32(172, b.entradas).u16(234, b.tipo.partes[0] as u16).u16(236, largo).u8(25, b.nivel).u64(48, b.tabla);
                }
                CQ => {
                    incluye |= 4;
                    p.u32(176, b.entradas).u16(238, b.tipo.partes[0] as u16).u16(240, largo).u8(26, b.nivel).u64(56, b.tabla);
                }
                VNIC => {
                    incluye |= 8;
                    let vnics = b.tipo.partes[0];
                    p.u16(242, vnics as u16).u16(244, b.tipo.maximo.saturating_sub(vnics) as u16);
                    p.u16(246, largo).u8(27, b.nivel).u64(64, b.tabla);
                }
                STAT => {
                    incluye |= 0x10;
                    p.u32(180, b.tipo.maximo).u16(248, largo).u8(28, b.nivel).u64(72, b.tabla);
                }
                SP_TQM => {
                    incluye |= 0x20;
                    p.u32(184, b.entradas).u16(250, largo).u8(29, b.nivel).u64(80, b.tabla);
                }
                FP_TQM if i < 8 => {
                    incluye |= 0x40 << i;
                    p.u32(188 + i * 4, b.entradas).u8(30 + i, b.nivel).u64(88 + i * 8, b.tabla);
                }
                _ => {}
            }
        }
        p.u32(20, incluye);
        h.enviar(p)?;
        Ok(())
    }
}
