//! H.265 Main y Main 10 (cuadros progresivos, 4:2:0) en HCP, formato largo:
//! las cabeceras, el conjunto de referencias de cada cuadro y las órdenes de
//! cada segmento de porción. Gen 9 a Xe.

mod cabeceras;
mod matrices;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::video::codec::Decodificar;

use self::cabeceras::{Listas, Porcion, Pps, Sps};
use super::almacen::Almacen;
use super::bits::{mal, nales};
use super::lote::{Lote, cabecera, direccion};
use super::mfx::{self, MFX_WAIT};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};
use crate::chip::{Chip, Familia};
use crate::memoria::Bufer;

/// Una orden de HCP.
const fn hcp(orden: u32) -> u32 {
    cabecera(2, 3, 4, 0) | orden << 16
}
const PIPE_MODE_SELECT: u32 = hcp(0x00);
const SURFACE_STATE: u32 = hcp(0x01);
const PIPE_BUF_ADDR_STATE: u32 = hcp(0x02);
const IND_OBJ_BASE_ADDR_STATE: u32 = hcp(0x03);
const QM_STATE: u32 = hcp(0x04);
const CONTROL_STATE: u32 = hcp(0x0a);
const PIC_STATE: u32 = hcp(0x10);
const TILE_STATE: u32 = hcp(0x11);
const REF_IDX_STATE: u32 = hcp(0x12);
const WEIGHTOFFSET_STATE: u32 = hcp(0x13);
const SLICE_STATE: u32 = hcp(0x14);
const BSD_OBJECT: u32 = hcp(0x20);
/// `VD_PIPELINE_FLUSH`: espera a que HCP acabe y lo vacía.
const VD_PIPELINE_FLUSH: u32 = cabecera(2, 7, 4, 0);

/// Lo que se sabe de un cuadro guardado.
#[derive(Default, Clone, Copy)]
struct Info {
    poc: i32,
    referencia: bool,
}

/// Una referencia del cuadro actual; su sitio en la lista es el que le ve el
/// hardware.
#[derive(Clone, Copy)]
struct Referencia {
    bufer: u32,
    poc: i32,
    larga: bool,
}

#[derive(Default)]
struct Referencias {
    cuadros: Vec<Referencia>,
    /// Índices en `cuadros`: las de antes, las de después y las de largo plazo.
    antes: Vec<usize>,
    despues: Vec<usize>,
    largas: Vec<usize>,
}

struct Trozo {
    desde: usize,
    largo: usize,
    cabecera: u32,
    dependiente: bool,
    direccion: u32,
    porcion: Porcion,
}

/// El cuadro tal como lo describen sus cabeceras.
struct Imagen {
    tipo_nal: u32,
    capa: u32,
    trozos: Vec<Trozo>,
}

#[derive(Default)]
pub(crate) struct Hevc {
    sps: BTreeMap<u32, Sps>,
    pps: BTreeMap<u32, Pps>,
    almacen: Option<Almacen<Info>>,
    /// El POC del que se derivan los siguientes; `None` antes del primer cuadro.
    poc_anterior: Option<i32>,
    /// Búferes de fila: filtro, metadatos y SAO, cada uno de línea, de línea
    /// de baldosa y de columna de baldosa.
    filas: [Option<Bufer>; 9],
}

/// Lo común a las órdenes de un cuadro.
struct Comun<'a> {
    sps: &'a Sps,
    pps: &'a Pps,
    poc: i32,
    referencias: Referencias,
}

impl Hevc {
    fn leer(&mut self, datos: &[u8]) -> Result<Imagen, Fallo> {
        let mut imagen: Option<Imagen> = None;
        let mut independiente: Option<Porcion> = None;
        for (desde, nal) in nales(datos) {
            let (Some(&a), Some(&b)) = (nal.first(), nal.get(1)) else {
                continue;
            };
            let tipo = u32::from(a >> 1 & 63);
            // Solo la capa base.
            if (a & 1) << 5 | b >> 3 != 0 {
                continue;
            }
            match tipo {
                33 => {
                    let s = cabeceras::sps(nal)?;
                    self.sps.insert(s.id, s);
                }
                34 => {
                    let p = cabeceras::pps(nal, |id| self.sps.get(&id).cloned())?;
                    self.pps.insert(p.id, p);
                }
                0..=9 | 16..=21 => {
                    let s = cabeceras::segmento(nal, |id| {
                        let p = self.pps.get(&id)?;
                        Some((p, self.sps.get(&p.sps)?))
                    })?;
                    if s.primero != imagen.is_none() {
                        return Err(mal("la petición no trae justo un cuadro entero"));
                    }
                    if let Some(p) = s.porcion {
                        independiente = Some(p);
                    }
                    let porcion = independiente.clone().filter(|p| p.pps == s.pps).ok_or_else(|| mal("un segmento dependiente sin el suyo"))?;
                    let i = imagen.get_or_insert_with(|| Imagen { tipo_nal: tipo, capa: u32::from(b & 7).saturating_sub(1), trozos: Vec::new() });
                    if i.trozos.last().is_some_and(|t| t.direccion >= s.direccion || t.porcion.pps != s.pps) {
                        return Err(mal("los segmentos del cuadro no van en orden"));
                    }
                    i.trozos.push(Trozo {
                        desde,
                        largo: nal.len(),
                        cabecera: s.cabecera,
                        dependiente: s.dependiente,
                        direccion: s.direccion,
                        porcion,
                    });
                }
                _ => {}
            }
        }
        imagen.ok_or_else(|| mal("el cuadro no trae porciones"))
    }

    /// La cuenta de orden del cuadro (8.3.1). Devuelve también si las
    /// referencias anteriores dejan de valer.
    fn poc(&mut self, sps: &Sps, i: &Imagen, lsb: u32) -> Result<(i32, bool), Fallo> {
        let ciclo = 1i32 << sps.log2_poc_lsb;
        let lsb = lsb as i32;
        // IDR, BLA y el primer CRA empiezan de cero.
        let reinicia = (16..=20).contains(&i.tipo_nal) || (i.tipo_nal == 21 && self.poc_anterior.is_none());
        let msb = if reinicia {
            0
        } else {
            let antes = self.poc_anterior.ok_or_else(|| mal("hay que empezar en un cuadro clave"))?;
            let lsb_antes = antes & (ciclo - 1);
            let msb_antes = antes.wrapping_sub(lsb_antes);
            if lsb < lsb_antes && lsb_antes - lsb >= ciclo / 2 {
                msb_antes.wrapping_add(ciclo)
            } else if lsb > lsb_antes && lsb - lsb_antes > ciclo / 2 {
                msb_antes.wrapping_sub(ciclo)
            } else {
                msb_antes
            }
        };
        let poc = msb.wrapping_add(lsb);
        // Ni las RADL y RASL ni las que nadie usa sirven de punto de partida.
        let descartable = (6..=9).contains(&i.tipo_nal) || (i.tipo_nal < 16 && i.tipo_nal % 2 == 0);
        if reinicia || (i.capa == 0 && !descartable) {
            self.poc_anterior = Some(poc);
        }
        Ok((poc, (16..=20).contains(&i.tipo_nal)))
    }

    /// El conjunto de referencias (8.3.2) sobre los cuadros guardados. Los que
    /// no salen en él dejan de ser referencia.
    fn conjunto(&mut self, destino: u32, sps: &Sps, p: &Porcion, poc: i32) -> Result<Referencias, Fallo> {
        let Some(almacen) = self.almacen.as_mut() else {
            return Ok(Referencias::default());
        };
        let ciclo = 1i32 << sps.log2_poc_lsb;
        let guardados: Vec<(u32, i32)> = almacen
            .cuadros
            .iter()
            .filter(|&(&id, c)| c.info.referencia && id != destino)
            .map(|(&id, c)| (id, c.info.poc))
            .collect();
        let mut r = Referencias::default();
        let mut siguen = Vec::new();
        let mut apunta = |r: &mut Referencias, id: u32, poc: i32, larga: bool| match r.cuadros.iter().position(|c| c.bufer == id) {
            Some(n) => n,
            None => {
                r.cuadros.push(Referencia { bufer: id, poc, larga });
                r.cuadros.len() - 1
            }
        };
        for (lado, delante) in [(&p.cortas.antes, true), (&p.cortas.despues, false)] {
            for &(delta, usada) in lado {
                let buscado = poc.wrapping_add(delta);
                let hallado = guardados.iter().find(|g| g.1 == buscado);
                if let Some(&(id, suyo)) = hallado {
                    siguen.push(id);
                    if usada {
                        let n = apunta(&mut r, id, suyo, false);
                        if delante { r.antes.push(n) } else { r.despues.push(n) }
                    }
                } else if usada {
                    return Err(mal(&format!("falta el cuadro de referencia con POC {buscado}")));
                }
            }
        }
        for l in &p.largas {
            let lsb = l.lsb as i32;
            let hallado = guardados.iter().find(|g| match l.ciclos {
                Some(c) => g.1 == poc.wrapping_sub((c as i32).wrapping_mul(ciclo)).wrapping_sub(poc & (ciclo - 1)).wrapping_add(lsb),
                None => g.1 & (ciclo - 1) == lsb,
            });
            if let Some(&(id, suyo)) = hallado {
                siguen.push(id);
                if l.usada {
                    let n = apunta(&mut r, id, suyo, true);
                    r.largas.push(n);
                }
            } else if l.usada {
                return Err(mal(&format!("falta el cuadro de referencia de largo plazo {lsb}")));
            }
        }
        for (id, c) in &mut almacen.cuadros {
            c.info.referencia &= siguen.contains(id);
        }
        if r.cuadros.len() > 8 {
            return Err(mal("un cuadro que usa más de 8 referencias"));
        }
        Ok(r)
    }

    /// Las listas 0 y 1 de una porción (8.3.4), como índices en `cuadros`.
    fn listas(r: &Referencias, p: &Porcion) -> [Vec<usize>; 2] {
        let mut salida = [Vec::new(), Vec::new()];
        let ordenes = [[&r.antes, &r.despues, &r.largas], [&r.despues, &r.antes, &r.largas]];
        for (n, lista) in salida.iter_mut().enumerate() {
            let cuantas = p.refs[n] as usize;
            if cuantas == 0 {
                continue;
            }
            let usadas: Vec<usize> = ordenes[n].iter().flat_map(|v| v.iter().copied()).collect();
            if usadas.is_empty() {
                continue;
            }
            let largo = cuantas.max(usadas.len());
            let vuelta: Vec<usize> = usadas.iter().copied().cycle().take(largo).collect();
            *lista = match &p.cambios[n] {
                Some(c) => c.iter().take(cuantas).filter_map(|&i| vuelta.get(i as usize).copied()).collect(),
                None => vuelta.into_iter().take(cuantas).collect(),
            };
        }
        salida
    }

    fn matrices(l: &mut Lote, m: &Listas) {
        let mut orden = |tamano: u32, color: u32, inter: u32, dc: u8, datos: &[u8]| {
            let o = l.orden(QM_STATE, 18);
            o[1] = u32::from(dc) << 5 | color << 3 | tamano << 1 | inter;
            for (d, c) in o[2..].iter_mut().zip(datos.chunks(4)) {
                *d = c.iter().rev().fold(0, |a, &b| a << 8 | u32::from(b));
            }
        };
        for (i, c) in (0u32..).zip(&m.de_4x4) {
            orden(0, i % 3, i / 3, 0, c);
        }
        for (i, c) in (0u32..).zip(&m.de_8x8) {
            orden(1, i % 3, i / 3, 0, c);
        }
        for ((i, c), &dc) in (0u32..).zip(&m.de_16x16).zip(&m.dc_16x16) {
            orden(2, i % 3, i / 3, dc, c);
        }
        for (inter, i) in [(0, 0), (1, 3)] {
            orden(3, 0, inter, m.dc_32x32[i], &m.de_32x32[i]);
        }
    }

    /// `HCP_PIC_STATE` y, con baldosas, `HCP_TILE_STATE`.
    fn imagen(l: &mut Lote, chip: &Chip, s: &Sps, p: &Pps) {
        let largo = if chip.graficos >= 1200 { 41 } else if chip.graficos >= 1100 { 38 } else { 19 };
        let (pcm_luma, pcm_croma, pcm_minimo, pcm_maximo, pcm_sin_filtro) = s.pcm.unwrap_or((7, 7, 0, (s.log2_ctb - 3).min(2), false));
        let o = l.orden(PIC_STATE, largo);
        o[1] = ((s.alto >> s.log2_cb_minimo) - 1) << 16 | ((s.ancho >> s.log2_cb_minimo) - 1);
        o[2] = pcm_maximo << 10
            | pcm_minimo << 8
            | (s.log2_tu_maximo - 2) << 6
            | (s.log2_tu_minimo - 2) << 4
            | (s.log2_ctb - 3) << 2
            | (s.log2_cb_minimo - 3);
        o[4] = u32::from(s.suavizado_fuerte) << 26
            | u32::from(p.sin_cuantizar) << 25
            | u32::from(s.amp) << 23
            | u32::from(p.salto_de_transformada) << 22
            // Cuadro entero, no campo de abajo.
            | 1 << 21
            | u32::from(p.pesos) << 19
            | u32::from(p.pesos_bi) << 18
            | u32::from(!p.columnas.is_empty()) << 17
            | u32::from(p.sincronia_de_filas) << 16
            | u32::from(p.filtro_entre_baldosas) << 15
            | u32::from(p.signo_oculto) << 13
            | p.nivel_paralelo << 10
            | u32::from(p.intra_restringida) << 9
            | u32::from(pcm_sin_filtro) << 8
            | p.delta_qp.unwrap_or(0) << 6
            | u32::from(p.delta_qp.is_some()) << 5
            | u32::from(s.pcm.is_some()) << 4
            | u32::from(s.sao) << 3;
        o[5] = (s.bits_luma - 8) << 27
            | (s.bits_croma - 8) << 24
            | pcm_luma << 20
            | pcm_croma << 16
            | s.profundidad_inter << 13
            | s.profundidad_intra << 10
            | (p.desfase_cr as u32 & 0x1f) << 5
            | (p.desfase_cb as u32 & 0x1f);

        if p.columnas.is_empty() {
            return;
        }
        let o = l.orden(TILE_STATE, if chip.graficos >= 1100 { 17 } else { 13 });
        o[1] = (p.columnas.len() as u32 - 1) << 5 | (p.filas.len() as u32 - 1);
        // Dónde empieza cada una, en CTB, un byte por posición.
        for (desde, palabras, anchos) in [(2usize, 5usize, &p.columnas), (7, 6, &p.filas)] {
            let mut posicion = 0;
            for (i, &n) in anchos.iter().chain([&0]).enumerate().take(palabras * 4) {
                o[desde + i / 4] |= (posicion & 0xff) << (8 * (i % 4));
                posicion += n;
            }
        }
    }

    /// Las órdenes de un segmento. `colocada` es la que se fijó en el primero
    /// que usa vectores de otro cuadro.
    fn trozo(l: &mut Lote, chip: &Chip, c: &Comun<'_>, t: &Trozo, siguiente: Option<u32>, colocada: &mut Option<(u32, bool)>) {
        let p = &t.porcion;
        let listas = Hevc::listas(&c.referencias, p);
        let sitio = |n: usize| listas[n].get(p.colocada as usize).map_or(0, |&i| i as u32);
        // El hardware quiere la misma colocada en todas las porciones.
        let propia = (p.tipo != 2 && p.mvp_temporal).then(|| (sitio(usize::from(!p.colocada_de_l0)), p.colocada_de_l0));
        if colocada.is_none() {
            *colocada = propia;
        }
        let (colocada_en, colocada_de_l0) = propia.or(*colocada).unwrap_or((0, p.colocada_de_l0));

        let ancho = c.sps.ancho_ctbs();
        let en_ctbs = |d: u32| (d / ancho) << 16 | (d % ancho);
        let atrasadas = listas.iter().flatten().all(|&i| c.referencias.cuadros.get(i).is_some_and(|r| r.poc <= c.poc));
        let largo = if chip.graficos >= 1200 { 13 } else if chip.graficos >= 1100 { 11 } else { 9 };
        let o = l.orden(SLICE_STATE, largo);
        o[1] = en_ctbs(t.direccion);
        o[2] = siguiente.map_or(0, en_ctbs);
        o[3] = (p.desfase_cr as u32 & 0x1f) << 17
            | (p.desfase_cb as u32 & 0x1f) << 12
            | p.qp.unsigned_abs() << 6
            | u32::from(p.mvp_temporal) << 5
            | u32::from(t.dependiente) << 4
            | u32::from(p.qp < 0) << 3
            | u32::from(siguiente.is_none()) << 2
            | p.tipo;
        o[4] = colocada_en << 26
            | (p.candidatos - 1) << 23
            | u32::from(p.cabac_inicial) << 22
            | p.log2_pesos[0] << 19
            | p.log2_pesos[1] << 16
            | u32::from(colocada_de_l0) << 15
            | u32::from(p.tipo != 2 && atrasadas) << 14
            | u32::from(p.mvd_l1_cero) << 13
            | u32::from(p.sao_luma) << 12
            | u32::from(p.sao_croma) << 11
            | u32::from(p.filtro_entre_porciones) << 10
            | (p.beta as u32 & 0xf) << 5
            | (p.tc as u32 & 0xf) << 1
            | u32::from(p.sin_filtro);
        o[5] = t.cabecera;

        let cuantas = match p.tipo {
            2 => 0,
            1 => 1,
            _ => 2,
        };
        for (n, lista) in (0u32..).zip(listas.iter().take(cuantas)) {
            let o = l.orden(REF_IDX_STATE, 18);
            o[1] = (lista.len().max(1) as u32 - 1) << 1 | n;
            for (d, &i) in o[2..].iter_mut().zip(lista.iter().take(15)) {
                let Some(r) = c.referencias.cuadros.get(i) else {
                    continue;
                };
                let distancia = c.poc.wrapping_sub(r.poc).clamp(-128, 127) as u32 & 0xff;
                *d = 1 << 15 | u32::from(r.larga) << 13 | (i as u32) << 8 | distancia;
            }
        }
        if (p.tipo == 1 && c.pps.pesos) || (p.tipo == 0 && c.pps.pesos_bi) {
            for (n, tabla) in (0u32..).zip(p.pesos.iter().take(cuantas)) {
                let o = l.orden(WEIGHTOFFSET_STATE, if chip.graficos >= 1100 { 42 } else { 34 });
                o[1] = n;
                let par = |(peso, desfase): (i32, i32)| (desfase as u32 & 0xff) << 8 | (peso as u32 & 0xff);
                for (i, pesos) in tabla.iter().enumerate().take(15) {
                    o[2 + i] = par(pesos[0]);
                    o[18 + i] = par(pesos[2]) << 16 | par(pesos[1]);
                }
            }
        }
        let o = l.orden(BSD_OBJECT, 3);
        o[1] = t.largo as u32;
        o[2] = t.desde as u32;
    }
}

/// Los bytes de los vectores de movimiento que un cuadro deja al siguiente.
fn vectores(ancho: u32, alto: u32) -> u64 {
    let por_16 = (u64::from(ancho.div_ceil(64)) * u64::from(alto.div_ceil(16))).next_multiple_of(2);
    let por_32 = (u64::from(ancho.div_ceil(32)) * u64::from(alto.div_ceil(32))).next_multiple_of(2);
    por_16.max(por_32) * 64
}

impl Lector for Hevc {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo> {
        let imagen = self.leer(d.datos)?;
        let primera = imagen.trozos.first().map(|t| t.porcion.clone()).ok_or_else(|| mal("el cuadro no trae porciones"))?;
        let pps = self.pps.get(&primera.pps).ok_or_else(|| mal("falta el PPS"))?.clone();
        let sps = self.sps.get(&pps.sps).ok_or_else(|| mal("falta el SPS"))?.clone();
        let diez = sps.bits_luma > 8 || sps.bits_croma > 8;
        // Skylake solo lee 8 bits.
        if diez && mesa.chip.familia == Familia::Skylake {
            return Err(Fallo::no_soportado("H.265 de 10 bits en Skylake"));
        }
        let [izquierda, derecha, arriba, abajo] = sps.recorte;
        if izquierda != 0 || arriba != 0 || derecha >= sps.ancho || abajo >= sps.alto {
            return Err(Fallo::no_soportado("H.265 con recorte a la izquierda o arriba"));
        }
        if sps.ancho > 4096 || sps.alto > 4096 {
            return Err(Fallo::no_soportado(&format!("H.265 de {}×{}", sps.ancho, sps.alto)));
        }
        let forma = Forma { ancho: sps.ancho.next_multiple_of(64), alto: sps.alto.next_multiple_of(64), bytes: if diez { 2 } else { 1 } };
        let almacen = self.almacen.get_or_insert_with(Almacen::nuevo);
        almacen.cambiar_forma(mesa, forma);
        almacen.podar(mesa, d.destino, d.referencias);

        let (poc, borron) = self.poc(&sps, &imagen, primera.poc_lsb)?;
        if borron && let Some(a) = self.almacen.as_mut() {
            a.cuadros.values_mut().for_each(|c| c.info.referencia = false);
        }
        let referencias = self.conjunto(d.destino, &sps, &primera, poc)?;

        let movimiento = vectores(sps.ancho, sps.alto);
        let almacen = self.almacen.get_or_insert_with(Almacen::nuevo);
        let actual = almacen.tomar(mesa, d.destino, movimiento)?;
        actual.info = Info { poc, referencia: false };
        let va = actual.superficie.ggtt;
        let mv = actual.anexo.as_ref().map_or(0, |b| b.ggtt);
        // Los sitios sin referencia apuntan a algo que existe.
        let mut sitios = [(va, mv); 8];
        for (s, r) in sitios.iter_mut().zip(&referencias.cuadros) {
            let c = almacen.cuadros.get(&r.bufer).ok_or_else(|| Fallo::protocolo("una referencia desapareció"))?;
            *s = (c.superficie.ggtt, c.anexo.as_ref().map_or(mv, |b| b.ggtt));
        }
        if let Some(primero) = referencias.cuadros.first().and_then(|r| almacen.cuadros.get(&r.bufer)) {
            let relleno = (primero.superficie.ggtt, primero.anexo.as_ref().map_or(mv, |b| b.ggtt));
            sitios.iter_mut().skip(referencias.cuadros.len()).for_each(|s| *s = relleno);
        }

        let (ancho, alto) = (u64::from(forma.ancho), u64::from(forma.alto));
        let medidas = [ancho * 64, ancho * 128, alto * 144, ancho * 8, ancho * 16, alto * 16, ancho * 24, ancho * 48, alto * 72];
        let mut filas = [0u64; 9];
        for ((sitio, va), bytes) in self.filas.iter_mut().zip(&mut filas).zip(medidas) {
            *va = mesa.asegurar(sitio, bytes.max(4096))?;
        }

        let chip = mesa.chip;
        mfx::despertar_pozo(l, chip, false);
        if chip.graficos >= 1200 {
            // Arranca la tubería.
            l.orden(CONTROL_STATE, 3)[1] = 1;
        }
        let largo_modo = match chip.familia {
            Familia::Skylake | Familia::Broxton => 4,
            _ if chip.graficos >= 1200 => 7,
            _ => 6,
        };
        if chip.graficos >= 1100 {
            l.palabra(MFX_WAIT);
        }
        // Decodificar, H.265: todo en cero.
        l.orden(PIPE_MODE_SELECT, largo_modo);
        if chip.graficos >= 1100 {
            l.palabra(MFX_WAIT);
        }
        let (largo_superficie, corrida) = match chip.graficos {
            g if g >= 1200 => (5, 27),
            g if g >= 1100 => (4, 27),
            _ => (3, 28),
        };
        let o = l.orden(SURFACE_STATE, largo_superficie);
        o[1] = forma.paso() - 1;
        o[2] = if diez { 13 } else { 4 } << corrida | forma.filas();

        let o = l.orden(PIPE_BUF_ADDR_STATE, if chip.graficos >= 1100 { 121 } else { 95 });
        direccion(o, 1, va);
        for (i, &f) in filas.iter().enumerate() {
            direccion(o, 4 + 3 * i, f);
        }
        direccion(o, 31, mv);
        for (i, &(cuadro, movimiento)) in sitios.iter().enumerate() {
            direccion(o, 37 + 2 * i, cuadro);
            direccion(o, 66 + 2 * i, movimiento);
        }
        let o = l.orden(IND_OBJ_BASE_ADDR_STATE, if chip.graficos >= 1100 { 29 } else { 14 });
        direccion(o, 1, flujo);
        direccion(o, 4, flujo + (d.datos.len() as u64 + 4096).next_multiple_of(4096));

        match (&sps.listas, &pps.listas) {
            (Some(_), Some(m)) | (Some(m), None) => Hevc::matrices(l, m),
            (None, _) => Hevc::matrices(l, &Listas::planas()),
        }
        Hevc::imagen(l, chip, &sps, &pps);

        let comun = Comun { sps: &sps, pps: &pps, poc, referencias };
        let mut colocada = None;
        for (i, t) in imagen.trozos.iter().enumerate() {
            Hevc::trozo(l, chip, &comun, t, imagen.trozos.get(i + 1).map(|s| s.direccion), &mut colocada);
        }
        if chip.graficos >= 1200 {
            // Vacía las cachés de memoria de la tubería.
            l.orden(CONTROL_STATE, 3)[2] = 1 << 2;
        }
        // HCP acabó y vaciado, y el intérprete de órdenes de VD libre.
        l.orden(VD_PIPELINE_FLUSH, 2)[1] = 1 << 0 | 1 << 4 | 1 << 16;

        if let Some(c) = self.almacen.as_mut().and_then(|a| a.cuadros.get_mut(&d.destino)) {
            c.info.referencia = true;
        }
        Ok(Salida { va, forma, ancho: sps.ancho - derecha, alto: sps.alto - abajo })
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        if let Some(mut a) = self.almacen.take() {
            a.vaciar(mesa);
        }
        for b in self.filas.iter_mut().filter_map(Option::take) {
            mesa.soltar(b);
        }
    }
}
