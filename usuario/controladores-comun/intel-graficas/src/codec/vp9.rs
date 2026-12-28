//! VP9 de 8 y 10 bits (perfiles 0 y 2) en HCP: la cabecera sin comprimir, los
//! ocho sitios de referencia, los cuatro contextos de probabilidades (HCP los
//! adapta y aquí se guardan) y las órdenes del cuadro.

mod cabecera;
mod tablas;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::codec::Decodificar;

use self::cabecera::{Cabecera, Cuadro, Estado, Tamano};
use self::tablas::{AC_8, AC_10, CONTEXTO, CONTEXTO_CLAVE, DC_8, DC_10};
use super::bits::mal;
use super::hcp::{self, BSD_OBJECT, hcp};
use super::lote::{Lote, direccion};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};
use crate::chip::{Chip, Familia};
use crate::memoria::Bufer;

pub(super) const PIC_STATE: u32 = hcp(0x30);
pub(super) const SEGMENT_STATE: u32 = hcp(0x32);

/// Lo que ocupa el búfer de probabilidades.
pub(super) const PROBABILIDADES: usize = 2048;
/// Hasta aquí guarda un contexto un cuadro intra; lo de detrás es inter.
const HASTA_INTER: usize = 1667;
/// Hasta aquí guarda uno inter; detrás van las de los segmentos.
const HASTA_SEGMENTOS: usize = 2010;

/// Un cuadro decodificado que sigue siendo referencia.
struct Guardado {
    superficie: Bufer,
    forma: Forma,
    ancho: u32,
    alto: u32,
}

/// Del cuadro anterior.
#[derive(Clone, Copy)]
struct Anterior {
    ancho: u32,
    alto: u32,
    visible: bool,
    clave: bool,
    solo_intra: bool,
    /// El contexto donde hay que guardar lo que HCP adaptó.
    adaptado: Option<usize>,
}

pub(crate) struct Vp9 {
    estado: Estado,
    sitios: [Option<u32>; 8],
    cuadros: BTreeMap<u32, Guardado>,
    contextos: Box<[[u8; PROBABILIDADES]; 4]>,
    anterior: Option<Anterior>,
    probabilidades: Option<Bufer>,
    segmentos: Option<Bufer>,
    /// Los vectores de este cuadro y los del anterior.
    vectores: [Option<Bufer>; 2],
    /// Filtro (línea, línea y columna de baldosa), metadatos (igual) y HVD
    /// (línea y columna de baldosa).
    filas: [Option<Bufer>; 8],
}

/// El menor índice de cuantizador de VP9 y AV1 cuyo paso llega al del
/// cuantizador `qp` de H.264, que se dobla cada 6 puntos. Los dos últimos no se
/// usan: el controlador de Intel no los calcula bien en AV1.
pub(super) fn indice_de(qp: u32) -> u32 {
    // El paso de H.264 en las unidades de la tabla, un octavo, por dos.
    const PASOS: [u32; 6] = [10, 11, 13, 14, 16, 18];
    let paso = PASOS[(qp % 6) as usize] << (qp / 6).min(9);
    AC_8[..254].iter().position(|&ac| 2 * u32::from(ac) >= paso).unwrap_or(253) as u32
}

/// El paso de la continua de un índice.
pub(super) fn paso_de_continua(indice: u32, diez_bits: bool) -> u32 {
    let tabla = if diez_bits { &DC_10 } else { &DC_8 };
    u32::from(tabla[indice.min(255) as usize])
}

fn contexto_nuevo() -> [u8; PROBABILIDADES] {
    let mut c = [0; PROBABILIDADES];
    for (d, &o) in c.iter_mut().zip(&CONTEXTO) {
        *d = o;
    }
    c
}

/// El búfer de probabilidades de HCP con las de partida, las de un cuadro clave
/// o las de uno inter.
pub(super) fn probabilidades_de_partida(clave: bool) -> [u8; PROBABILIDADES] {
    let mut c = contexto_nuevo();
    if clave {
        c[HASTA_INTER..HASTA_SEGMENTOS].copy_from_slice(&CONTEXTO_CLAVE);
    }
    c
}

/// El paso de la alterna de un índice, en 8 bits.
pub(super) fn paso_de_alterna(indice: u32) -> u32 {
    u32::from(AC_8[indice.min(255) as usize])
}

/// El cuantizador y los niveles de filtro de un segmento.
struct Segmento {
    banderas: u32,
    filtro: [[u32; 2]; 4],
    /// (DC, AC) de luma y de croma.
    escalas: [(u32, u32); 2],
}

fn segmento(c: &Cabecera, e: &Estado, n: usize) -> Segmento {
    let rasgos = if e.segmentos { e.rasgos.get(n).copied().unwrap_or_default() } else { [None; 4] };
    let ajustado = |rasgo: Option<i32>, base: i32, tope: i32| match rasgo {
        Some(v) if e.valores_absolutos => v.clamp(0, tope),
        Some(v) => (base + v).clamp(0, tope),
        None => base.clamp(0, tope),
    };
    let q = ajustado(rasgos[0], c.q_base, 255);
    let (dc, ac) = if e.bits > 8 { (&DC_10, &AC_10) } else { (&DC_8, &AC_8) };
    let de = |tabla: &[u16; 256], delta: i32| u32::from(tabla[(q + delta).clamp(0, 255) as usize]);
    let escalas = [(de(dc, c.deltas_q[0]), de(ac, 0)), (de(dc, c.deltas_q[1]), de(ac, c.deltas_q[2]))];

    let nivel = ajustado(rasgos[1], c.nivel as i32, 63);
    let mut filtro = [[0; 2]; 4];
    if c.nivel != 0 {
        let corrido = nivel >> 5;
        for (referencia, modos) in filtro.iter_mut().enumerate() {
            for (modo, f) in modos.iter_mut().enumerate() {
                let mut v = nivel;
                if c.deltas_activos {
                    v += e.deltas_de_referencia[referencia] * (1 << corrido);
                    // Los cuadros intra no miran el modo.
                    if referencia > 0 {
                        v += e.deltas_de_modo[modo] * (1 << corrido);
                    }
                }
                *f = v.clamp(0, 63) as u32;
            }
        }
    }
    let referencia = if c.intra() { None } else { rasgos[2] };
    let banderas = u32::from(rasgos[2].is_some()) << 3 | (referencia.unwrap_or(0) as u32 & 3) << 1 | u32::from(rasgos[3].is_some());
    Segmento { banderas, filtro, escalas }
}

/// Si `datos` es un supercuadro (varios cuadros en un paquete).
fn supercuadro(datos: &[u8]) -> bool {
    let Some(&marca) = datos.last() else {
        return false;
    };
    let cuadros = usize::from(marca & 7) + 1;
    let indice = 2 + (usize::from(marca >> 3 & 3) + 1) * cuadros;
    marca & 0xe0 == 0xc0 && cuadros > 1 && datos.len().checked_sub(indice).and_then(|i| datos.get(i)) == Some(&marca)
}

impl Vp9 {
    pub fn nuevo() -> Vp9 {
        Vp9 {
            estado: Estado::default(),
            sitios: [None; 8],
            cuadros: BTreeMap::new(),
            contextos: Box::new([contexto_nuevo(); 4]),
            anterior: None,
            probabilidades: None,
            segmentos: None,
            vectores: [None, None],
            filas: Default::default(),
        }
    }

    /// Lo que quien pide ya puede pisar deja de ser referencia.
    fn podar(&mut self, mesa: &mut Mesa<'_>, destino: u32, referencias: &[u32]) {
        let sobran: Vec<u32> = self.cuadros.keys().copied().filter(|id| *id != destino && !referencias.contains(id)).collect();
        for id in sobran {
            if let Some(c) = self.cuadros.remove(&id) {
                mesa.soltar(c.superficie);
            }
        }
        for s in &mut self.sitios {
            *s = s.filter(|id| self.cuadros.contains_key(id));
        }
    }

    /// Guarda en su contexto lo que HCP adaptó en el cuadro anterior.
    fn recoger(&mut self) -> Result<(), Fallo> {
        let Some(a) = self.anterior.as_mut() else {
            return Ok(());
        };
        let (intra, Some(n), Some(b)) = (a.clave || a.solo_intra, a.adaptado.take(), &self.probabilidades) else {
            return Ok(());
        };
        let largo = if intra { HASTA_INTER } else { HASTA_SEGMENTOS };
        if let Some(destino) = self.contextos.get_mut(n).and_then(|c| c.get_mut(..largo)) {
            b.memoria.leer(0, destino).con("leer las probabilidades adaptadas de VP9")?;
        }
        Ok(())
    }

    /// Los contextos como los pide la cabecera y el búfer que HCP va a leer.
    fn probabilidades(&mut self, mesa: &mut Mesa<'_>, c: &Cabecera) -> Result<u64, Fallo> {
        let mut n = c.contexto;
        if c.intra() || c.resiliente {
            if c.clave || c.reiniciar_contexto == 3 || c.resiliente {
                self.contextos.fill(contexto_nuevo());
            } else if c.reiniciar_contexto == 2 {
                if let Some(x) = self.contextos.get_mut(n) {
                    x[..HASTA_SEGMENTOS].copy_from_slice(&CONTEXTO[..HASTA_SEGMENTOS]);
                }
            }
            n = 0;
        }
        let contexto = self.contextos.get_mut(n).ok_or_else(|| mal("un contexto que no existe"))?;
        if self.estado.segmentos && self.estado.actualiza_mapa {
            contexto[HASTA_SEGMENTOS..HASTA_SEGMENTOS + 7].copy_from_slice(&self.estado.probabilidades_arbol);
            contexto[HASTA_SEGMENTOS + 7..HASTA_SEGMENTOS + 10].copy_from_slice(&self.estado.probabilidades_prediccion);
        }
        let mut bufer = *contexto;
        if c.intra() {
            bufer[HASTA_INTER..HASTA_SEGMENTOS].copy_from_slice(&CONTEXTO_CLAVE);
        }
        let va = mesa.asegurar(&mut self.probabilidades, 4096)?;
        if let Some(b) = &self.probabilidades {
            b.memoria.escribir(0, &bufer).con("escribir las probabilidades de VP9")?;
        }
        Ok(va)
    }

    /// El mapa de segmentos, puesto a cero cuando no se hereda.
    fn mapa(&mut self, mesa: &mut Mesa<'_>, superbloques: u64, borrar: bool) -> Result<u64, Fallo> {
        let largo = superbloques * 64;
        let nuevo = self.segmentos.as_ref().is_none_or(|b| b.bytes < largo);
        let va = mesa.asegurar(&mut self.segmentos, largo)?;
        if (nuevo || borrar)
            && let Some(b) = &self.segmentos
        {
            b.memoria.escribir(0, &vec![0; largo as usize]).con("borrar el mapa de segmentos")?;
        }
        Ok(va)
    }

    fn superficie(&mut self, mesa: &mut Mesa<'_>, destino: u32, forma: Forma, ancho: u32, alto: u32) -> Result<u64, Fallo> {
        let vieja = self.cuadros.remove(&destino).map(|c| c.superficie);
        // El destino ya no es la referencia que era.
        for s in &mut self.sitios {
            *s = s.filter(|&id| id != destino);
        }
        let superficie = match vieja {
            Some(b) if b.bytes >= forma.largo() => b,
            otra => {
                if let Some(b) = otra {
                    mesa.soltar(b);
                }
                mesa.crear(forma.largo())?
            }
        };
        let va = superficie.ggtt;
        self.cuadros.insert(destino, Guardado { superficie, forma, ancho, alto });
        Ok(va)
    }

    fn pic_state(&self, l: &mut Lote, chip: &Chip, c: &Cabecera, ancho: u32, alto: u32, referencias: &[Option<(u64, Forma, u32, u32)>; 3]) {
        let e = &self.estado;
        let a = self.anterior;
        let intra = c.intra();
        let vectores_de_antes = !c.resiliente
            && !intra
            && a.is_some_and(|a| a.ancho == ancho && a.alto == alto && a.visible && !a.clave && !a.solo_intra);
        let mapa_entra = intra || c.resiliente || (e.segmentos && (!e.actualiza_mapa || e.prediccion_temporal));
        let mapa_sale = e.segmentos && e.actualiza_mapa;
        let o = l.orden(PIC_STATE, if chip.graficos >= 1100 { 42 } else { 12 });
        o[1] = (alto.next_multiple_of(8) - 1) << 16 | (ancho.next_multiple_of(8) - 1);
        o[2] = u32::from(mapa_entra) << 31
            | u32::from(mapa_sale) << 30
            | u32::from(c.sin_perdida()) << 29
            | u32::from(!intra && e.prediccion_temporal) << 28
            | u32::from(mapa_sale) << 27
            | u32::from(e.segmentos) << 26
            | c.nitidez << 23
            | c.nivel << 17
            | u32::from(c.paralelo) << 16
            | u32::from(c.resiliente) << 15
            | u32::from(c.refrescar_contexto) << 14
            | u32::from(a.is_some_and(|a| !a.clave)) << 13
            | u32::from(vectores_de_antes) << 10
            | u32::from(c.sesgos[2]) << 9
            | u32::from(c.sesgos[1]) << 8
            | u32::from(c.sesgos[0]) << 7
            | c.filtro_de_interpolacion << 4
            | u32::from(c.alta_precision) << 3
            | u32::from(c.solo_intra) << 2
            | u32::from(!c.resiliente && !c.paralelo) << 1
            | u32::from(!c.clave);
        o[3] = c.perfil << 28 | (e.bits - 8) << 24 | c.log2_filas << 8 | c.log2_columnas;
        for (i, r) in referencias.iter().enumerate() {
            let Some((_, _, w, h)) = *r else {
                continue;
            };
            // La escala en coma fija de 14 bits; todo unos si no se puede.
            let vale = 2 * ancho >= w && 2 * alto >= h && ancho <= 16 * w && alto <= 16 * h;
            o[4 + i] = if vale { ((w << 14) / ancho) << 16 | (h << 14) / alto } else { u32::MAX };
            o[7 + i] = ((h - 1) & 0x3fff) << 16 | ((w - 1) & 0x3fff);
        }
        o[10] = c.largo_comprimida << 16 | c.largo_sin_comprimir;
        o[11] = 1 << 1;
    }
}

impl Lector for Vp9 {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, d: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo> {
        if supercuadro(d.datos) {
            return Err(Fallo::no_soportado("un supercuadro VP9 entero: cada cuadro va en su petición"));
        }
        // La cabecera cambia lo arrastrado: solo vale si el cuadro se acepta.
        let mut estado = self.estado.clone();
        let cuadro = cabecera::leer(d.datos, &mut estado, |sitio| {
            let id = self.sitios.get(sitio).copied().flatten()?;
            self.cuadros.get(&id).map(|c| c.ancho)
        })?;
        self.podar(mesa, d.destino, d.referencias);
        let c = match cuadro {
            Cuadro::Repetido(sitio) => {
                let id = self.sitios.get(sitio).copied().flatten().ok_or_else(|| mal("repite un cuadro que no está"))?;
                let g = self.cuadros.get(&id).ok_or_else(|| mal("repite un cuadro que no está"))?;
                let salida = Salida { va: g.superficie.ggtt, forma: g.forma, ancho: g.ancho, alto: g.alto };
                if let Some(a) = self.anterior.as_mut() {
                    a.visible = true;
                }
                return Ok(salida);
            }
            Cuadro::Nuevo(c) => c,
        };

        // Los de las referencias, antes de tocar el destino.
        let mut ids = [None; 3];
        if !c.intra() {
            for (id, &sitio) in ids.iter_mut().zip(&c.referencias) {
                let hallado = self.sitios.get(sitio).copied().flatten().filter(|&id| id != d.destino);
                *id = Some(hallado.ok_or_else(|| mal("faltan los cuadros de referencia: hay que empezar en un cuadro clave"))?);
            }
        }
        let (ancho, alto) = match c.tamano {
            Tamano::Propio(w, h) => (w, h),
            Tamano::DeReferencia(i) => {
                let g = ids.get(i).copied().flatten().and_then(|id| self.cuadros.get(&id));
                g.map(|g| (g.ancho, g.alto)).ok_or_else(|| mal("falta la referencia que da el tamaño"))?
            }
        };
        if ancho < 8 || alto < 8 || ancho > 4096 || alto > 4096 {
            return Err(Fallo::no_soportado(&format!("VP9 de {ancho}×{alto}")));
        }
        let diez = estado.bits > 8;
        if mesa.chip.familia == Familia::Skylake || (diez && mesa.chip.familia == Familia::Broxton) {
            return Err(Fallo::no_soportado(&format!("VP9 de {} bits en esta gráfica", estado.bits)));
        }
        if (c.largo_sin_comprimir + c.largo_comprimida) as usize >= d.datos.len() {
            return Err(mal("el cuadro se corta antes de sus datos"));
        }

        self.recoger()?;
        self.estado = estado;
        let forma = Forma { ancho: ancho.next_multiple_of(64), alto: alto.next_multiple_of(64), bytes: if diez { 2 } else { 1 } };
        let va = self.superficie(mesa, d.destino, forma, ancho, alto)?;
        let referencias = ids.map(|id| id.and_then(|id| self.cuadros.get(&id)).map(|g| (g.superficie.ggtt, g.forma, g.ancho, g.alto)));
        if referencias.iter().flatten().any(|r| r.1.bytes != forma.bytes) {
            return Err(mal("una referencia de otra profundidad"));
        }

        let (sw, sh) = (u64::from(ancho.div_ceil(64)), u64::from(alto.div_ceil(64)));
        let cambia = self.anterior.is_some_and(|a| a.ancho != ancho || a.alto != alto);
        let mapa = self.mapa(mesa, sw * sh, c.intra() || c.resiliente || cambia)?;
        let probabilidades = self.probabilidades(mesa, &c)?;
        let mut vectores = [0; 2];
        for (b, va) in self.vectores.iter_mut().zip(&mut vectores) {
            *va = mesa.asegurar(b, sw * sh * 9 * 64)?;
        }
        let doble = if diez { 2 } else { 1 };
        let medidas = [sw * 18 * doble, sw * 18 * doble, sh * 17 * doble, sw * 5, sw * 5, sh * 5, sw, sw];
        let mut filas = [0u64; 8];
        for ((b, va), lineas) in self.filas.iter_mut().zip(&mut filas).zip(medidas) {
            *va = mesa.asegurar(b, (lineas * 64).max(4096))?;
        }

        let chip = mesa.chip;
        hcp::abrir(l, chip, hcp::VP9);
        hcp::superficie(l, chip, 0, &forma);
        for (cual, r) in (2u32..).zip(&referencias) {
            hcp::superficie(l, chip, cual, r.as_ref().map_or(&forma, |r| &r.1));
        }
        let o = hcp::buferes(l, chip);
        direccion(o, 1, va);
        for (i, &f) in filas.iter().take(6).enumerate() {
            direccion(o, 4 + 3 * i, f);
        }
        direccion(o, 31, vectores[0]);
        for (i, r) in referencias.iter().enumerate() {
            direccion(o, 37 + 2 * i, r.map_or(0, |r| r.0));
        }
        direccion(o, 66, vectores[1]);
        direccion(o, 83, probabilidades);
        direccion(o, 86, mapa);
        direccion(o, 89, filas[6]);
        direccion(o, 92, filas[7]);
        hcp::flujo(l, chip, flujo, d.datos.len());

        for n in 0..if self.estado.segmentos { 8 } else { 1 } {
            let s = segmento(&c, &self.estado, n);
            let o = l.orden(SEGMENT_STATE, 8);
            o[1] = n as u32;
            o[2] = s.banderas;
            for (i, [modo_0, modo_1]) in s.filtro.into_iter().enumerate() {
                o[3 + i / 2] |= (modo_1 << 8 | modo_0) << (16 * (i % 2));
            }
            for (i, (dc, ac)) in s.escalas.into_iter().enumerate() {
                o[5 + i] = ac << 16 | dc;
            }
        }
        self.pic_state(l, chip, &c, ancho, alto, &referencias);
        let o = l.orden(BSD_OBJECT, 3);
        o[1] = (d.datos.len() - c.largo_sin_comprimir as usize) as u32;
        o[2] = c.largo_sin_comprimir;
        hcp::cerrar(l, chip);

        for (n, s) in self.sitios.iter_mut().enumerate() {
            if c.refrescar & (1 << n) != 0 {
                *s = Some(d.destino);
            }
        }
        let guarda_en = if c.intra() || c.resiliente { 0 } else { c.contexto };
        self.anterior = Some(Anterior {
            ancho,
            alto,
            visible: c.visible,
            clave: c.clave,
            solo_intra: c.solo_intra,
            adaptado: c.refrescar_contexto.then_some(guarda_en),
        });
        // Los vectores de un cuadro que no es clave sirven al siguiente.
        if !c.clave {
            self.vectores.swap(0, 1);
        }
        Ok(Salida { va, forma, ancho, alto })
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        for c in core::mem::take(&mut self.cuadros).into_values() {
            mesa.soltar(c.superficie);
        }
        let sueltos = [self.probabilidades.take(), self.segmentos.take()];
        let filas = self.filas.iter_mut().chain(&mut self.vectores).filter_map(Option::take);
        for b in sueltos.into_iter().flatten().chain(filas) {
            mesa.soltar(b);
        }
    }
}
