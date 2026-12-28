//! VP8 (RFC 6386) en MFX: la cabecera del cuadro, que va en el codificador
//! aritmético, con las probabilidades y los ajustes que duran de un cuadro a
//! otro, y las tres referencias (el anterior, el dorado y el alternativo). El
//! motor recibe el estado del decodificador aritmético donde acaba la cabecera.

mod tablas;

use alloc::boxed::Box;
use alloc::format;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::codec::Decodificar;

use self::tablas::{CAMBIOS, CAMBIOS_VECTORES, COEFICIENTES, ESCALON_AC, ESCALON_DC, VECTORES};
use super::almacen::Almacen;
use super::bits::mal;
use super::lote::{Lote, direccion};
use super::mfx::{self, mfx};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};
use crate::memoria::Bufer;

/// El lado mayor que decodifica MFX.
const LADO: u32 = 4096;

/// El decodificador aritmético de la norma (RFC 6386, apartado 7). Pasado el
/// final lee ceros, como el de referencia.
struct Aritmetico<'a> {
    datos: &'a [u8],
    valor: u32,
    rango: u32,
    /// Bytes pedidos y bits ya sacados del último.
    leidos: usize,
    sacados: u32,
}

impl<'a> Aritmetico<'a> {
    fn nuevo(datos: &'a [u8]) -> Aritmetico<'a> {
        let mut a = Aritmetico { datos, valor: 0, rango: 255, leidos: 0, sacados: 0 };
        a.valor = a.byte() << 8;
        a.valor |= a.byte();
        a
    }

    fn byte(&mut self) -> u32 {
        let b = self.datos.get(self.leidos).copied().unwrap_or(0);
        self.leidos = self.leidos.saturating_add(1);
        u32::from(b)
    }

    fn con(&mut self, probabilidad: u8) -> bool {
        let corte = 1 + (((self.rango - 1) * u32::from(probabilidad)) >> 8);
        let grande = corte << 8;
        let uno = self.valor >= grande;
        if uno {
            self.rango -= corte;
            self.valor -= grande;
        } else {
            self.rango = corte;
        }
        while self.rango < 128 {
            self.valor = (self.valor << 1) & 0xffff;
            self.rango <<= 1;
            self.sacados += 1;
            if self.sacados == 8 {
                self.sacados = 0;
                self.valor |= self.byte();
            }
        }
        uno
    }

    fn si(&mut self) -> bool {
        self.con(128)
    }

    fn u(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| v << 1 | u32::from(self.si()))
    }

    /// Un número con signo que puede no estar.
    fn con_signo(&mut self, n: u32) -> i32 {
        if !self.si() {
            return 0;
        }
        let v = self.u(n) as i32;
        if self.si() { -v } else { v }
    }

    /// El bit del flujo donde está la ventana.
    fn posicion(&self) -> usize {
        self.leidos.saturating_sub(2) * 8 + self.sacados as usize
    }
}

/// Lo que duran las probabilidades de un cuadro a otro.
#[derive(Clone)]
struct Probabilidades {
    coeficientes: [u8; 1056],
    modos_luma: [u8; 4],
    modos_croma: [u8; 3],
    vectores: [u8; 38],
}

impl Probabilidades {
    fn de_partida() -> Probabilidades {
        Probabilidades { coeficientes: COEFICIENTES, modos_luma: [112, 86, 140, 37], modos_croma: [162, 101, 204], vectores: VECTORES }
    }
}

/// La segmentación y los ajustes del filtro: duran hasta el siguiente cuadro clave.
#[derive(Clone, Copy, Default)]
struct Ajustes {
    segmentado: bool,
    absolutos: bool,
    cuantizadores: [i32; 4],
    filtros: [i32; 4],
    por_referencia: [i32; 4],
    por_modo: [i32; 4],
}

/// De dónde sale el dorado o el alternativo después del cuadro.
#[derive(Clone, Copy)]
enum Toma {
    Este,
    Anterior,
    Otro,
    Igual,
}

struct Cabecera {
    clave: bool,
    version: u32,
    ancho: u32,
    alto: u32,
    mapa_nuevo: bool,
    probabilidades_segmento: [u8; 3],
    filtro_simple: bool,
    nivel: i32,
    nitidez: u32,
    con_ajustes: bool,
    /// Las particiones de coeficientes, como potencia de dos, y sus tamaños.
    log_particiones: u32,
    particiones: [u32; 8],
    /// El cuantizador y sus cinco diferencias.
    cuantizador: i32,
    diferencias: [i32; 5],
    toma_dorado: Toma,
    toma_alterno: Toma,
    signo_dorado: bool,
    signo_alterno: bool,
    deja_anterior: bool,
    salta_vacios: bool,
    probabilidad_vacio: u8,
    probabilidad_intra: u8,
    probabilidad_anterior: u8,
    probabilidad_dorado: u8,
    /// Los bytes de la cabecera sin comprimir y los de la primera partición.
    antes: usize,
    primera: usize,
    /// El decodificador aritmético donde acaba la cabecera.
    posicion: usize,
    valor: u32,
    rango: u32,
}

#[derive(Default, Clone, Copy)]
struct Referencias {
    anterior: Option<u32>,
    dorado: Option<u32>,
    alterno: Option<u32>,
}

pub(crate) struct Vp8 {
    tamano: Option<(u32, u32)>,
    probabilidades: Box<Probabilidades>,
    ajustes: Ajustes,
    referencias: Referencias,
    almacen: Option<Almacen<()>>,
    /// Los búferes de fila, las probabilidades y el mapa de segmentos.
    filas: Option<Bufer>,
    tabla: Option<Bufer>,
    mapa: Option<Bufer>,
}

impl Vp8 {
    pub fn nuevo() -> Vp8 {
        Vp8 {
            tamano: None,
            probabilidades: Box::new(Probabilidades::de_partida()),
            ajustes: Ajustes::default(),
            referencias: Referencias::default(),
            almacen: None,
            filas: None,
            tabla: None,
            mapa: None,
        }
    }

    /// La cabecera del cuadro. Devuelve además las probabilidades con que se
    /// seguirá después, si las de este cuadro no duran.
    fn leer(&mut self, datos: &[u8]) -> Result<(Cabecera, Option<Box<Probabilidades>>), Fallo> {
        let corto = || mal("un cuadro VP8 más corto que su cabecera");
        let &[a, b, c, ..] = datos else {
            return Err(corto());
        };
        let marca = u32::from_le_bytes([a, b, c, 0]);
        let clave = marca & 1 == 0;
        let version = marca >> 1 & 7;
        let primera = (marca >> 5) as usize;
        if version > 3 {
            return Err(Fallo::no_soportado(&format!("VP8 de la versión {version}")));
        }
        let antes = if clave { 10 } else { 3 };
        let (ancho, alto) = if clave {
            let &[x, y, z, w0, w1, h0, h1] = datos.get(3..10).ok_or_else(corto)? else {
                return Err(corto());
            };
            if [x, y, z] != [0x9d, 0x01, 0x2a] {
                return Err(mal("un cuadro clave sin su código de inicio"));
            }
            (u32::from(u16::from_le_bytes([w0, w1]) & 0x3fff), u32::from(u16::from_le_bytes([h0, h1]) & 0x3fff))
        } else {
            self.tamano.ok_or_else(|| mal("hay que empezar en un cuadro clave"))?
        };
        if ancho == 0 || alto == 0 || ancho > LADO || alto > LADO {
            return Err(Fallo::no_soportado(&format!("VP8 de {ancho}×{alto}")));
        }
        let fin = antes + primera;
        let particion = datos.get(antes..fin).filter(|p| !p.is_empty()).ok_or_else(corto)?;
        if clave {
            *self.probabilidades = Probabilidades::de_partida();
            self.ajustes = Ajustes::default();
        }

        let mut d = Aritmetico::nuevo(particion);
        if clave {
            // Espacio de color y recorte de píxeles: no cambian la decodificación.
            d.u(2);
        }
        let mut mapa_nuevo = false;
        let mut probabilidades_segmento = [255; 3];
        self.ajustes.segmentado = d.si();
        if self.ajustes.segmentado {
            mapa_nuevo = d.si();
            if d.si() {
                self.ajustes.absolutos = d.si();
                for q in &mut self.ajustes.cuantizadores {
                    *q = d.con_signo(7);
                }
                for f in &mut self.ajustes.filtros {
                    *f = d.con_signo(6);
                }
            }
            if mapa_nuevo {
                for p in &mut probabilidades_segmento {
                    *p = if d.si() { d.u(8) as u8 } else { 255 };
                }
            }
        }
        let filtro_simple = d.si();
        let nivel = d.u(6) as i32;
        let nitidez = d.u(3);
        let con_ajustes = d.si();
        if con_ajustes && d.si() {
            for v in self.ajustes.por_referencia.iter_mut().chain(self.ajustes.por_modo.iter_mut()) {
                if d.si() {
                    let n = d.u(6) as i32;
                    *v = if d.si() { -n } else { n };
                }
            }
        }

        let log_particiones = d.u(2);
        let cuantas = 1usize << log_particiones;
        let tamanos = datos.get(fin..fin + 3 * (cuantas - 1)).ok_or_else(corto)?;
        let mut particiones = [0u32; 8];
        let mut quedan = datos.len() - fin - tamanos.len();
        for (p, t) in particiones.iter_mut().zip(tamanos.chunks_exact(3)) {
            let n = u32::from_le_bytes([t[0], t[1], t[2], 0]);
            quedan = quedan.checked_sub(n as usize).ok_or_else(|| mal("las particiones se salen del cuadro"))?;
            *p = n;
        }
        particiones[cuantas - 1] = quedan as u32;

        let cuantizador = d.u(7) as i32;
        let diferencias = core::array::from_fn(|_| d.con_signo(4));
        let (mut toma_dorado, mut toma_alterno) = (Toma::Este, Toma::Este);
        let (mut signo_dorado, mut signo_alterno) = (false, false);
        if !clave {
            let (dorado, alterno) = (d.si(), d.si());
            let toma = |d: &mut Aritmetico<'_>, este: bool| {
                if este {
                    return Toma::Este;
                }
                match d.u(2) {
                    1 => Toma::Anterior,
                    2 => Toma::Otro,
                    _ => Toma::Igual,
                }
            };
            toma_dorado = toma(&mut d, dorado);
            toma_alterno = toma(&mut d, alterno);
            signo_dorado = d.si();
            signo_alterno = d.si();
        }
        let guardar = !d.si();
        let antiguas = guardar.then(|| self.probabilidades.clone());
        let deja_anterior = clave || d.si();
        for (p, &q) in self.probabilidades.coeficientes.iter_mut().zip(CAMBIOS.iter()) {
            if d.con(q) {
                *p = d.u(8) as u8;
            }
        }
        let salta_vacios = d.si();
        let probabilidad_vacio = if salta_vacios { d.u(8) as u8 } else { 0 };
        let (mut probabilidad_intra, mut probabilidad_anterior, mut probabilidad_dorado) = (0, 0, 0);
        if !clave {
            probabilidad_intra = d.u(8) as u8;
            probabilidad_anterior = d.u(8) as u8;
            probabilidad_dorado = d.u(8) as u8;
            if d.si() {
                for p in &mut self.probabilidades.modos_luma {
                    *p = d.u(8) as u8;
                }
            }
            if d.si() {
                for p in &mut self.probabilidades.modos_croma {
                    *p = d.u(8) as u8;
                }
            }
            for (p, &q) in self.probabilidades.vectores.iter_mut().zip(CAMBIOS_VECTORES.iter()) {
                if d.con(q) {
                    let v = (d.u(7) << 1) as u8;
                    *p = v.max(1);
                }
            }
        }
        let posicion = d.posicion();
        if posicion / 8 >= particion.len() {
            return Err(mal("la cabecera ocupa toda la primera partición"));
        }
        self.tamano = Some((ancho, alto));
        let cabecera = Cabecera {
            clave,
            version,
            ancho,
            alto,
            mapa_nuevo,
            probabilidades_segmento,
            filtro_simple,
            nivel,
            nitidez,
            con_ajustes,
            log_particiones,
            particiones,
            cuantizador,
            diferencias,
            toma_dorado,
            toma_alterno,
            signo_dorado,
            signo_alterno,
            deja_anterior,
            salta_vacios,
            probabilidad_vacio,
            probabilidad_intra,
            probabilidad_anterior,
            probabilidad_dorado,
            antes,
            primera,
            posicion,
            valor: d.valor >> 8 & 0xff,
            rango: d.rango,
        };
        Ok((cabecera, antiguas))
    }

    /// `MFX_VP8_PIC_STATE`.
    fn estado(&self, l: &mut Lote, c: &Cabecera, tabla: u64, mapa: u64) {
        let a = &self.ajustes;
        let p = &self.probabilidades;
        let o = l.orden(mfx(4, 0, 0), 38);
        o[1] = (c.alto.div_ceil(16) - 1) << 16 | (c.ancho.div_ceil(16) - 1);
        o[2] = c.log_particiones << 24
            | c.nitidez << 16
            | u32::from(c.signo_alterno) << 13
            | u32::from(c.signo_dorado) << 12
            | u32::from(c.con_ajustes) << 11
            | u32::from(c.salta_vacios) << 10
            | u32::from(a.segmentado && c.mapa_nuevo) << 9
            | u32::from(a.segmentado) << 8
            | u32::from(a.segmentado && !c.mapa_nuevo) << 7
            | u32::from(a.segmentado && c.mapa_nuevo) << 6
            | u32::from(c.clave) << 5
            | u32::from(c.filtro_simple) << 4
            | u32::from(c.version == 3) << 1
            | u32::from(c.version != 0);
        for i in 0..4 {
            let nivel = match (a.segmentado, a.absolutos) {
                (false, _) => c.nivel,
                (true, true) => a.filtros[i],
                (true, false) => c.nivel + a.filtros[i],
            };
            o[3] |= (nivel.clamp(0, 63) as u32) << (8 * i);

            let base = match (a.segmentado, a.absolutos) {
                (false, _) => c.cuantizador,
                (true, true) => a.cuantizadores[i],
                (true, false) => c.cuantizador + a.cuantizadores[i],
            };
            let escalon = |tabla: &[u16; 128], diferencia: i32| u32::from(tabla[base.saturating_add(diferencia).clamp(0, 127) as usize]);
            let [y_dc, y2_dc, y2_ac, uv_dc, uv_ac] = c.diferencias;
            o[4 + 3 * i] = escalon(&ESCALON_AC, 0) << 16 | escalon(&ESCALON_DC, y_dc);
            o[5 + 3 * i] = escalon(&ESCALON_AC, uv_ac) << 16 | escalon(&ESCALON_DC, uv_dc).min(132);
            // 101581 / 65536 es 155/100.
            o[6 + 3 * i] = (101_581 * escalon(&ESCALON_AC, y2_ac) >> 16).max(8) << 16 | 2 * escalon(&ESCALON_DC, y2_dc);
        }
        direccion(o, 16, tabla);
        let [s0, s1, s2] = c.probabilidades_segmento;
        o[19] = u32::from_le_bytes([s0, s1, s2, 0]);
        o[20] = u32::from_le_bytes([c.probabilidad_dorado, c.probabilidad_anterior, c.probabilidad_intra, c.probabilidad_vacio]);
        // Los cuadros clave usan probabilidades fijas para los modos.
        let (luma, croma) = if c.clave { ([145, 156, 163, 128], [142, 114, 183]) } else { (p.modos_luma, p.modos_croma) };
        o[21] = u32::from_le_bytes(luma);
        o[22] = u32::from_le_bytes([croma[0], croma[1], croma[2], 0]);
        for (componente, v) in p.vectores.chunks_exact(19).enumerate() {
            for (n, cuatro) in v.chunks(4).enumerate() {
                let mut b = [0u8; 4];
                b[..cuatro.len()].copy_from_slice(cuatro);
                o[23 + 5 * componente + n] = u32::from_le_bytes(b);
            }
        }
        let de_siete = |v: [i32; 4]| v.iter().enumerate().fold(0, |s, (i, &x)| s | (x as u32 & 0x7f) << (8 * i));
        o[33] = de_siete(a.por_referencia);
        o[34] = de_siete(a.por_modo);
        direccion(o, 35, mapa);
    }
}

/// `MFD_VP8_BSD_OBJECT`: el estado del decodificador aritmético y dónde está
/// cada partición, contado desde el principio del cuadro.
fn objeto(l: &mut Lote, c: &Cabecera) {
    let byte = c.posicion / 8;
    let bits = (c.posicion % 8) as u32;
    let o = l.orden(mfx(4, 1, 8), 22);
    o[1] = bits << 16 | c.rango << 8 | c.log_particiones << 4 | bits;
    o[2] = c.valor << 24;
    o[3] = (c.primera - byte) as u32;
    o[4] = (c.antes + byte + 1) as u32;
    let cuantas = 1usize << c.log_particiones;
    let mut desde = c.antes + c.primera + 3 * (cuantas - 1);
    for (i, &n) in c.particiones.iter().take(cuantas).enumerate() {
        o[5 + 2 * i] = n.saturating_add(1);
        o[6 + 2 * i] = desde as u32;
        desde += n as usize;
    }
}

impl Lector for Vp8 {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo> {
        let (c, antiguas) = self.leer(d.datos)?;
        let (ancho_mbs, alto_mbs) = (c.ancho.div_ceil(16), c.alto.div_ceil(16));
        let forma = Forma { ancho: ancho_mbs * 16, alto: alto_mbs * 16, bytes: 1 };

        let almacen = self.almacen.get_or_insert_with(Almacen::nuevo);
        if almacen.forma() != forma {
            self.referencias = Referencias::default();
        }
        almacen.cambiar_forma(mesa, forma);
        almacen.podar(mesa, d.destino, d.referencias);
        let r = &mut self.referencias;
        for x in [&mut r.anterior, &mut r.dorado, &mut r.alterno] {
            *x = x.filter(|&b| b != d.destino && almacen.cuadros.contains_key(&b));
        }
        let antes = *r;
        let anterior = antes.anterior.and_then(|b| almacen.cuadros.get(&b)).map(|x| x.superficie.ggtt);
        if !c.clave && anterior.is_none() {
            return Err(mal("falta el cuadro anterior: hay que empezar en un cuadro clave"));
        }
        let anterior = anterior.unwrap_or(0);
        // El que falte, el anterior en su lugar.
        let [dorado, alterno] =
            [antes.dorado, antes.alterno].map(|x| x.and_then(|b| almacen.cuadros.get(&b)).map_or(anterior, |x| x.superficie.ggtt));
        let va = almacen.tomar(mesa, d.destino, 0)?.superficie.ggtt;

        // Las filas: intra, filtro, BSD/MPC y MPR, cada una en sus páginas.
        let mbs = u64::from(ancho_mbs);
        let [intra, filtro, bsd, mpr] = [64, 256, 128, 128].map(|n| (mbs * n).next_multiple_of(4096));
        let filas = mesa.asegurar(&mut self.filas, intra + filtro + bsd + mpr)?;
        let mapa = mesa.asegurar(&mut self.mapa, u64::from(ancho_mbs.div_ceil(4)) * 64 * u64::from(alto_mbs))?;
        let tabla = mesa.asegurar(&mut self.tabla, 4096)?;
        if let Some(b) = &self.tabla {
            b.memoria.escribir(0, &self.probabilidades.coeficientes).con("escribir las probabilidades de VP8")?;
        }

        let filtra = c.nivel != 0;
        mfx::despertar_pozo(l, mesa.chip, true);
        mfx::modo(l, mfx::VP8, !filtra, filtra);
        mfx::superficie(l, &forma, 4, true, 0);
        let mut direcciones = mfx::Direcciones { fila_intra: filas, fila_filtro: filas + intra, ..Default::default() };
        if filtra {
            direcciones.despues_del_filtro = va;
        } else {
            direcciones.antes_del_filtro = va;
        }
        for (i, x) in direcciones.referencias.iter_mut().enumerate() {
            *x = match i {
                0 => anterior,
                1 => dorado,
                2 => alterno,
                i if i % 2 == 0 => anterior,
                _ => dorado,
            };
        }
        mfx::buferes(l, mesa.chip, &direcciones);
        mfx::buferes_de_analisis(l, filas + intra + filtro, filas + intra + filtro + bsd);
        mfx::flujo(l, flujo);
        self.estado(l, &c, tabla, if self.ajustes.segmentado { mapa } else { 0 });
        objeto(l, &c);

        let toma = |t: Toma, igual: Option<u32>, otro: Option<u32>| match t {
            Toma::Este => Some(d.destino),
            Toma::Anterior => antes.anterior,
            Toma::Otro => otro,
            Toma::Igual => igual,
        };
        self.referencias = Referencias {
            anterior: if c.deja_anterior { Some(d.destino) } else { antes.anterior },
            dorado: toma(c.toma_dorado, antes.dorado, antes.alterno),
            alterno: toma(c.toma_alterno, antes.alterno, antes.dorado),
        };
        if let Some(p) = antiguas {
            self.probabilidades = p;
        }
        Ok(Salida { va, forma, ancho: c.ancho, alto: c.alto })
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        if let Some(mut a) = self.almacen.take() {
            a.vaciar(mesa);
        }
        for b in [self.filas.take(), self.tabla.take(), self.mapa.take()].into_iter().flatten() {
            mesa.soltar(b);
        }
    }
}
