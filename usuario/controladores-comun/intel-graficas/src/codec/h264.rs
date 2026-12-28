//! H.264 de 8 bits 4:2:0 (cuadros progresivos, MBAFF y por campos) en MFX,
//! formato largo: las cabeceras, las referencias y las órdenes de cada porción.

mod cabeceras;
mod matrices;
mod referencias;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::video::codec::Decodificar;

use self::cabeceras::{Porcion, Pps, Sps, Tipo};
use self::referencias::{ABAJO, CUADRO, Dpb};
use super::almacen::Almacen;
use super::bits::{mal, nales};
use super::lote::{Lote, direccion};
use super::mfx::{self, mfx};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};
use crate::memoria::Bufer;

/// Lo que el hardware ve de un sitio de referencia.
#[derive(Clone, Copy)]
struct Vista {
    cuadro: u64,
    movimiento: u64,
    poc: [i32; 2],
}

/// Lo que ya se preparó del cuadro y comparten sus porciones.
struct Comun {
    sps: Sps,
    pps: Pps,
    poc: [i32; 2],
    movimiento: u64,
    sitios: [Option<Vista>; 16],
}

#[derive(Default)]
pub(crate) struct H264 {
    sps: BTreeMap<u32, Sps>,
    pps: BTreeMap<u32, Pps>,
    dpb: Dpb,
    almacen: Option<Almacen<()>>,
    /// Los búferes de fila: intra, filtro, BSD/MPC y MPR.
    filas: [Option<Bufer>; 4],
}

/// Una porción del flujo: dónde está su NAL y lo que dice su cabecera.
struct Trozo {
    desde: usize,
    largo: usize,
    p: Porcion,
}

impl H264 {
    /// Lee los conjuntos de parámetros y las cabeceras de las porciones.
    /// Devuelve las imágenes de la petición: un cuadro, un campo o los dos.
    fn leer(&mut self, datos: &[u8]) -> Result<Vec<Vec<Trozo>>, Fallo> {
        let mut trozos: Vec<Trozo> = Vec::new();
        for (desde, nal) in nales(datos) {
            match nal.first().map_or(0, |b| b & 31) {
                7 => {
                    let s = cabeceras::sps(nal)?;
                    self.sps.insert(s.id, s);
                }
                8 => {
                    let p = cabeceras::pps(nal, |id| self.sps.get(&id).cloned())?;
                    self.pps.insert(p.id, p);
                }
                1 | 5 => {
                    let p = cabeceras::porcion(nal, |id| {
                        let p = self.pps.get(&id)?;
                        Some((p, self.sps.get(&p.sps)?))
                    })?;
                    // Las redundantes repiten lo que ya traen las primarias.
                    if p.redundante == 0 {
                        trozos.push(Trozo { desde, largo: nal.len(), p });
                    }
                }
                2..=4 => return Err(Fallo::no_soportado("H.264 con porciones partidas (perfil extendido)")),
                _ => {}
            }
        }
        let Some(campo) = trozos.first().map(|t| t.p.campo) else {
            return Err(mal("el cuadro no trae porciones"));
        };
        let mut imagenes = Vec::new();
        if let Some(corte) = trozos.iter().position(|t| t.p.campo != campo) {
            let otro = trozos.split_off(corte);
            if campo == CUADRO || otro.iter().any(|t| t.p.campo != campo ^ CUADRO) {
                return Err(Fallo::no_soportado("más de un cuadro H.264 en una petición"));
            }
            imagenes.push(trozos);
            imagenes.push(otro);
        } else {
            imagenes.push(trozos);
        }
        for trozos in &imagenes {
            let Some(primero) = trozos.first() else {
                return Err(mal("el cuadro no trae porciones"));
            };
            if primero.p.primer_mb != 0 {
                return Err(mal("al cuadro le faltan porciones del principio"));
            }
            let mut anterior = None;
            for t in trozos {
                if anterior.is_some_and(|a| t.p.primer_mb <= a) {
                    return Err(Fallo::no_soportado("más de un cuadro H.264 en una petición, o porciones en desorden"));
                }
                if t.p.pps != primero.p.pps || t.p.frame_num != primero.p.frame_num {
                    return Err(mal("las porciones de un cuadro no coinciden"));
                }
                anterior = Some(t.p.primer_mb);
            }
        }
        Ok(imagenes)
    }

    /// `MFD_AVC_PICID_STATE`, `MFX_AVC_IMG_STATE` y las matrices.
    fn cuadro_de_la_norma(l: &mut Lote, c: &Comun, primera: &Porcion) {
        let (s, p) = (&c.sps, &c.pps);
        let m = &p.matrices;
        mfx::matriz(l, 0, m.de_4x4[..3].concat().as_slice());
        mfx::matriz(l, 1, m.de_4x4[3..].concat().as_slice());
        if p.transformada_8x8 {
            mfx::matriz(l, 2, &m.de_8x8[0]);
            mfx::matriz(l, 3, &m.de_8x8[1]);
        }
        // Sin renumerar: las referencias se nombran por su sitio.
        l.orden(mfx(1, 1, 5), 10)[1] = 1;
        let o = l.orden(mfx(1, 0, 0), 21);
        o[1] = s.ancho_mbs * s.alto_mbs;
        o[2] = (s.alto_mbs - 1) << 16 | (s.ancho_mbs - 1);
        // La estructura: 0 un cuadro, 1 el campo de arriba, 3 el de abajo.
        let campo = primera.campo != CUADRO;
        let estructura = match primera.campo {
            CUADRO => 0,
            ABAJO => 3,
            _ => 1,
        };
        o[3] = (p.desfase_croma_2 as u32 & 0x1f) << 24
            | (p.desfase_croma as u32 & 0x1f) << 16
            | u32::from(p.pesos) << 12
            | p.pesos_bi << 10
            | estructura << 8;
        o[4] = s.croma << 10
            | u32::from(p.cabac) << 7
            | u32::from(!primera.referencia) << 6
            | u32::from(p.intra_restringida) << 5
            | u32::from(s.inferencia_8x8) << 4
            | u32::from(p.transformada_8x8) << 3
            | u32::from(s.solo_cuadros) << 2
            | u32::from(s.mbaff && !campo) << 1
            | u32::from(campo);
    }

    /// Las órdenes de una porción.
    fn porcion(&self, l: &mut Lote, c: &Comun, t: &Trozo, siguiente: Option<&Porcion>, gen11: bool) {
        let p = &t.p;
        // Los vectores de las referencias y los POC de los 16 sitios.
        let o = l.orden(mfx(1, 0, 2), 71);
        for (i, sitio) in c.sitios.iter().enumerate() {
            direccion(o, 1 + 2 * i, sitio.map_or(c.movimiento, |v| v.movimiento));
            if let Some(v) = sitio {
                o[37 + 2 * i] = v.poc[0] as u32;
                o[38 + 2 * i] = v.poc[1] as u32;
            }
        }
        direccion(o, 34, c.movimiento);
        o[69] = c.poc[0] as u32;
        o[70] = c.poc[1] as u32;

        let listas = self.dpb.listas(&c.sps, p, c.poc);
        let cuantas = if p.tipo == Tipo::I { 0 } else if p.tipo == Tipo::P { 1 } else { 2 };
        for (n, lista) in listas.iter().enumerate().take(cuantas) {
            let o = l.orden(mfx(1, 0, 4), 10);
            o[1] = n as u32;
            o[2..10].fill(u32::MAX);
            for (i, r) in lista.iter().enumerate().take(32) {
                let Some((e, r)) = r.and_then(|e| Some((e, self.dpb.referencias.get(e.de)?))) else {
                    continue;
                };
                // Largo plazo, cuadro entero, sitio y, de un campo, el de abajo.
                let entrada = u32::from(r.largos & e.campos != 0) << 6
                    | u32::from(e.campos == CUADRO) << 5
                    | u32::from(r.sitio) << 1
                    | u32::from(e.campos == ABAJO);
                let corrida = 8 * (i % 4);
                o[2 + i / 4] = o[2 + i / 4] & !(0xff << corrida) | entrada << corrida;
            }
        }

        let con_pesos = match p.tipo {
            Tipo::P if c.pps.pesos => 1,
            Tipo::B if c.pps.pesos_bi == 1 => 2,
            _ => 0,
        };
        for (n, tabla) in p.pesos.iter().enumerate().take(con_pesos) {
            let o = l.orden(mfx(1, 0, 5), 98);
            o[1] = n as u32;
            let omision = [(1i16 << p.log2_pesos[0], 0i16), (1i16 << p.log2_pesos[1], 0), (1i16 << p.log2_pesos[1], 0)];
            for i in 0..32 {
                let pesos = tabla.get(i).unwrap_or(&omision);
                for (j, &(peso, desfase)) in pesos.iter().enumerate() {
                    o[2 + 3 * i + j] = u32::from(peso as u16) | u32::from(desfase as u16) << 16;
                }
            }
        }

        let ancho = c.sps.ancho_mbs;
        // En MBAFF los macrobloques van de dos en dos, uno sobre otro; un
        // campo tiene la mitad de filas.
        let mbaff = c.sps.mbaff && p.campo == CUADRO;
        let por_fila = |mb: u32| (mb % ancho, (mb / ancho) << u32::from(mbaff));
        let (x, y) = por_fila(p.primer_mb);
        let filas = c.sps.alto_mbs >> u32::from(p.campo != CUADRO);
        let (sx, sy) = siguiente.map_or((0, filas), |s| por_fila(s.primer_mb));
        let tipo = match p.tipo {
            Tipo::P => 0,
            Tipo::B => 1,
            Tipo::I => 2,
        };
        let o = l.orden(mfx(1, 0, 3), 11);
        o[1] = tipo;
        o[2] = p.refs[1] << 24 | p.refs[0] << 16 | p.log2_pesos[1] << 8 | p.log2_pesos[0];
        o[3] = u32::from(p.directa_espacial) << 29
            | p.filtro_idc << 27
            | p.cabac_idc << 24
            | (p.qp as u32) << 16
            | (p.beta as u32 & 0xf) << 8
            | (p.alfa as u32 & 0xf);
        o[4] = y << 24 | x << 16 | p.primer_mb;
        o[5] = sy << 16 | sx;
        o[6] = u32::from(siguiente.is_none()) << 19;

        // En CABAC los macrobloques empiezan en un byte.
        let bits = if c.pps.cabac { p.bits.next_multiple_of(8) } else { p.bits };
        let o = l.orden(mfx(1, 1, 8), if gen11 { 7 } else { 6 });
        o[1] = t.largo as u32;
        o[2] = t.desde as u32;
        o[4] = (bits >> 3) << 16 | 1 << 7 | u32::from(siguiente.is_none()) << 3 | (bits & 7);
    }
}

impl H264 {
    /// Un cuadro o un campo: su estado y sus órdenes.
    fn imagen(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, trozos: &[Trozo], l: &mut Lote) -> Result<Salida, Fallo> {
        let primera = &trozos.first().ok_or_else(|| mal("el cuadro no trae porciones"))?.p;
        let pps = self.pps.get(&primera.pps).ok_or_else(|| mal("falta el PPS"))?.clone();
        let sps = self.sps.get(&pps.sps).ok_or_else(|| mal("falta el SPS"))?.clone();
        let campo = primera.campo != CUADRO;
        if campo && sps.alto_mbs % 2 != 0 {
            return Err(mal("un campo de un cuadro de alto impar en macrobloques"));
        }
        let total = sps.ancho_mbs * sps.alto_mbs / (1 + u32::from(sps.mbaff || campo));
        if trozos.iter().any(|t| t.p.primer_mb >= total) {
            return Err(mal("una porción empieza fuera del cuadro"));
        }
        let [izquierda, derecha, arriba, abajo] = sps.recorte;
        if izquierda != 0 || arriba != 0 {
            return Err(Fallo::no_soportado("H.264 con recorte a la izquierda o arriba"));
        }
        let forma = Forma { ancho: sps.ancho_mbs * 16, alto: sps.alto_mbs * 16, bytes: 1 };
        if forma.ancho > 4096 || derecha >= forma.ancho || abajo >= forma.alto {
            return Err(Fallo::no_soportado(&format!("H.264 de {}×{}", forma.ancho, forma.alto)));
        }

        let almacen = self.almacen.get_or_insert_with(Almacen::nuevo);
        if almacen.forma() != forma {
            self.dpb.referencias.clear();
        }
        almacen.cambiar_forma(mesa, forma);
        almacen.podar(mesa, d.destino, d.referencias);
        let pareja = self.dpb.pareja_de(d.destino, primera);
        self.dpb.podar(d.destino, d.referencias, pareja.is_some());
        self.dpb.referencias.retain(|r| almacen.cuadros.contains_key(&r.bufer));
        if self.dpb.referencias.is_empty() && trozos.iter().any(|t| t.p.tipo != Tipo::I) {
            return Err(mal("faltan los cuadros de referencia: hay que empezar en un cuadro clave"));
        }
        let mut poc = self.dpb.poc(&sps, primera);
        if let Some(primero) = pareja {
            let otro = usize::from(primera.campo != ABAJO);
            poc[otro] = primero[otro];
        }

        // Los vectores de movimiento de cada cuadro, para la predicción directa.
        let vectores = u64::from(sps.ancho_mbs * sps.alto_mbs) * 128;
        let actual = almacen.tomar(mesa, d.destino, vectores)?;
        let va = actual.superficie.ggtt;
        let movimiento = actual.anexo.as_ref().map_or(0, |b| b.ggtt);
        let mut comun = Comun { poc, movimiento, sitios: [None; 16], sps, pps };
        for r in &self.dpb.referencias {
            if let Some(c) = almacen.cuadros.get(&r.bufer)
                && let Some(sitio) = comun.sitios.get_mut(usize::from(r.sitio))
            {
                *sitio = Some(Vista { cuadro: c.superficie.ggtt, movimiento: c.anexo.as_ref().map_or(movimiento, |b| b.ggtt), poc: r.poc });
            }
        }

        let ancho = u64::from(comun.sps.ancho_mbs);
        let mut filas = [0u64; 4];
        for ((sitio, va), por_mb) in self.filas.iter_mut().zip(&mut filas).zip([64, 256, 128, 128]) {
            *va = mesa.asegurar(sitio, ancho * por_mb)?;
        }

        let filtra = trozos.iter().any(|t| t.p.filtro_idc != 1);
        mfx::despertar_pozo(l, mesa.chip, true);
        mfx::modo(l, mfx::AVC, !filtra, filtra);
        mfx::superficie(l, &forma, 4, true, 0);
        // Los sitios sin referencia apuntan a algo que existe.
        let relleno = comun.sitios.iter().flatten().next().map_or(va, |v| v.cuadro);
        let mut direcciones = mfx::Direcciones {
            antes_del_filtro: if filtra { 0 } else { va },
            despues_del_filtro: if filtra { va } else { 0 },
            fila_intra: filas[0],
            fila_filtro: filas[1],
            ..Default::default()
        };
        for (r, sitio) in direcciones.referencias.iter_mut().zip(&comun.sitios) {
            *r = sitio.map_or(relleno, |v| v.cuadro);
        }
        mfx::buferes(l, mesa.chip, &direcciones);
        mfx::buferes_de_analisis(l, filas[2], filas[3]);
        H264::cuadro_de_la_norma(l, &comun, primera);
        mfx::flujo(l, flujo);
        for (i, t) in trozos.iter().enumerate() {
            self.porcion(l, &comun, t, trozos.get(i + 1).map(|s| &s.p), mesa.chip.graficos >= 1100);
        }

        let ancho = forma.ancho - derecha;
        let alto = forma.alto - abajo;
        self.dpb.marcar(&comun.sps, primera, d.destino, comun.poc);
        Ok(Salida { va, forma, ancho, alto })
    }

}

impl Lector for H264 {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo> {
        let mut imagenes = self.leer(d.datos)?;
        let ultima = imagenes.pop().ok_or_else(|| mal("el cuadro no trae porciones"))?;
        // Con los dos campos en la petición, el segundo lee lo que dejó el
        // primero: cada uno va en su lote.
        for primera in imagenes {
            let mut antes = Lote::default();
            self.imagen(mesa, d, flujo, &primera, &mut antes)?;
            mesa.ejecutar(mesa.motor, &antes.palabras, "decodificar un campo H.264")?;
        }
        self.imagen(mesa, d, flujo, &ultima, l)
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
