//! Las cabeceras de VC-1 (SMPTE ST 421): secuencia, punto de entrada, imagen de
//! los tres perfiles en sus tres formas, rebanada y planos de bits.
//!
//! La unidad recibe cada campo ya leído, así que aquí se lee todo lo que va
//! antes del primer macrobloque.

use alloc::vec::Vec;

use video_flujo::bits::Lector;

use super::leido;
use controlador::Fallo;

// El tipo de imagen como lo pide la unidad.
pub const I: u32 = 0;
pub const P: u32 = 1;
pub const B: u32 = 2;
pub const BI: u32 = 3;
pub const SALTADA: u32 = 4;

// La forma de la imagen.
pub const PROGRESIVA: u32 = 0;
pub const CUADRO_ENTRELAZADO: u32 = 1;
pub const CAMPOS: u32 = 2;

// El modo de los vectores, como lo pide la unidad.
pub const MIXTO: u32 = 0;
const UN_VECTOR: u32 = 1;
const MEDIO_PIXEL: u32 = 2;
pub const BILINEAL: u32 = 3;

// Los planos que viajan en el búfer: el bit de cada uno en su medio byte.
const PLANO_FIELDTX: u8 = 1;
const PLANO_ACPRED: u8 = 2;
const PLANO_OVERFLAGS: u8 = 4;
const PLANO_DIRECTMB: u8 = 1;
pub const PLANO_SKIPMB: u8 = 2;
const PLANO_MVTYPEMB: u8 = 4;
const PLANO_FORWARDMB: u8 = 4;

// Los que van crudos en los macrobloques: su bit en la orden de imagen.
pub const CRUDO_FIELDTX: u32 = 1 << 24;
pub const CRUDO_ACPRED: u32 = 1 << 25;
pub const CRUDO_OVERFLAGS: u32 = 1 << 26;
pub const CRUDO_DIRECTMB: u32 = 1 << 27;
pub const CRUDO_SKIPMB: u32 = 1 << 28;
pub const CRUDO_MVTYPEMB: u32 = 1 << 29;
pub const CRUDO_FORWARDMB: u32 = 1 << 30;

/// La secuencia y el punto de entrada vigentes.
#[derive(Clone, Copy, Default)]
pub struct Secuencia {
    pub avanzado: bool,
    /// El perfil principal (sin él ni el avanzado, el simple).
    pub principal: bool,
    postproc: bool,
    pulldown: bool,
    pub entrelazada: bool,
    tfcntr: bool,
    finterp: bool,
    psf: bool,
    /// Cubos del modelo de búfer, que alargan el punto de entrada.
    cubos: u32,
    /// Ya llegó el punto de entrada (el perfil avanzado lo necesita).
    pub con_entrada: bool,
    panscan: bool,
    refdist: bool,
    pub filtro_de_bucle: bool,
    pub fastuvmc: bool,
    extended_mv: bool,
    dquant: u32,
    vstransform: bool,
    pub overlap: bool,
    /// QUANTIZER: 0 implícito, 1 explícito por imagen, 2 no uniforme, 3
    /// uniforme.
    pub cuantizador: u32,
    extended_dmv: bool,
    multires: bool,
    pub syncmarker: bool,
    pub rangered: bool,
    bframes: u32,
    /// El tamaño codificado; cero si lo pone el contenedor.
    pub ancho: u32,
    pub alto: u32,
}

/// Lo que comparten los dos campos, o lo de la imagen entera.
#[derive(Clone, Copy, Default)]
pub struct Cuadro {
    /// PROGRESIVA, CUADRO_ENTRELAZADO o CAMPOS.
    pub forma: u32,
    /// El tipo de la imagen, o el del par de campos (FPTYPE).
    pub tipo: u32,
    pub arriba_primero: bool,
    pub redondeo: bool,
    pub refdist: u32,
    /// El índice de BFRACTION.
    pub fraccion: u32,
    pub rango_reducido: bool,
}

/// Lo de una imagen o un campo.
#[derive(Clone, Default)]
pub struct Capa {
    pub tipo: u32,
    pub pquant: u32,
    pub medio_qp: bool,
    pub uniforme: bool,
    pub mvrange: u32,
    pub dmvrange: u32,
    pub cuatro_vectores: bool,
    pub modo_mv: u32,
    /// Compensación de intensidad: escala y desplazamiento de arriba y de
    /// abajo (en una imagen entera solo el primero).
    pub intensidad: bool,
    /// Los campos a los que toca: 0 los dos, 1 el de arriba, 2 el de abajo.
    pub campo_de_intensidad: u32,
    pub luma: [(u32, u32); 2],
    pub alt_config: u32,
    pub alt_bordes: u32,
    pub alt_pquant: u32,
    pub ttmbf: bool,
    pub ttfrm: u32,
    pub ac: u32,
    pub ac2: u32,
    pub dc: u32,
    pub mvtab: u32,
    pub cbptab: u32,
    pub mbmodetab: u32,
    pub bp2: u32,
    pub bp4: u32,
    pub dos_referencias: bool,
    pub campo_de_referencia: u32,
    /// BFRACTION de los cuadros B entrelazados, que va en esta capa.
    pub fraccion: Option<u32>,
    /// CONDOVER como lo pide la unidad: 0, 2 o 3.
    pub condover: u32,
    /// Los planos que van en los macrobloques.
    pub crudos: u32,
    /// Medio byte por macrobloque, en orden de filas; vacío si no hay ninguno.
    pub planos: Vec<u8>,
}

/// Las medidas en macrobloques de la imagen que se lee.
#[derive(Clone, Copy)]
pub struct Medidas {
    pub ancho: usize,
    pub alto: usize,
}

impl Secuencia {
    /// STRUCT_C de los perfiles simple y principal (4 bytes).
    pub fn simple(datos: &[u8]) -> Result<Secuencia, Fallo> {
        let mut l = Lector::nuevo(datos);
        let perfil = l.bits(4);
        if perfil != 0 && perfil != 4 {
            return Err(leido("no soportado: un perfil de VC-1 que no es simple, principal ni avanzado"));
        }
        let mut s = Secuencia { principal: perfil == 4, con_entrada: true, ..Secuencia::default() };
        l.saltar(3 + 5);
        s.filtro_de_bucle = l.si();
        l.saltar(1);
        s.multires = l.si();
        l.saltar(1);
        s.fastuvmc = l.si();
        s.extended_mv = l.si();
        s.dquant = l.bits(2);
        s.vstransform = l.si();
        l.saltar(1);
        s.overlap = l.si();
        s.syncmarker = l.si();
        s.rangered = l.si();
        s.bframes = l.bits(3);
        s.cuantizador = l.bits(2);
        s.finterp = l.si();
        l.fin().map_err(leido)?;
        Ok(s)
    }

    /// La cabecera de secuencia del perfil avanzado.
    pub fn avanzada(datos: &[u8]) -> Result<Secuencia, Fallo> {
        let mut l = Lector::nuevo(datos);
        if l.bits(2) != 3 {
            return Err(leido("no soportado: un perfil de VC-1 reservado"));
        }
        let mut s = Secuencia { avanzado: true, ..Secuencia::default() };
        l.saltar(3);
        if l.bits(2) != 1 {
            return Err(leido("no soportado: VC-1 que no es 4:2:0"));
        }
        l.saltar(3 + 5);
        s.postproc = l.si();
        s.ancho = l.bits(12) * 2 + 2;
        s.alto = l.bits(12) * 2 + 2;
        s.pulldown = l.si();
        s.entrelazada = l.si();
        s.tfcntr = l.si();
        s.finterp = l.si();
        l.saltar(1);
        s.psf = l.si();
        if l.si() {
            l.saltar(14 + 14);
            if l.si() && l.bits(4) == 15 {
                l.saltar(16);
            }
            if l.si() {
                let exponencial = l.si();
                l.saltar(if exponencial { 16 } else { 12 });
            }
            if l.si() {
                l.saltar(24);
            }
        }
        if l.si() {
            s.cubos = l.bits(5);
            l.saltar(8 + s.cubos * 32);
        }
        l.fin().map_err(leido)?;
        Ok(s)
    }

    /// El punto de entrada del perfil avanzado.
    pub fn entrada(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        let mut l = Lector::nuevo(datos);
        l.saltar(2);
        self.panscan = l.si();
        self.refdist = l.si();
        self.filtro_de_bucle = l.si();
        self.fastuvmc = l.si();
        self.extended_mv = l.si();
        self.dquant = l.bits(2);
        self.vstransform = l.si();
        self.overlap = l.si();
        self.cuantizador = l.bits(2);
        l.saltar(self.cubos * 8);
        if l.si() {
            self.ancho = l.bits(12) * 2 + 2;
            self.alto = l.bits(12) * 2 + 2;
        }
        if self.extended_mv {
            self.extended_dmv = l.si();
        }
        // El mapa de rango es un ajuste de la salida que la unidad no hace.
        for _ in 0..2 {
            if l.si() {
                return Err(leido("no soportado: VC-1 con mapa de rango"));
            }
        }
        l.fin().map_err(leido)?;
        self.con_entrada = true;
        Ok(())
    }
}

/// El índice de BFRACTION; 21 es reservado y 22 marca una imagen BI.
fn fraccion(l: &mut Lector<'_>) -> u32 {
    let corto = l.bits(3);
    if corto < 7 { corto } else { 7 + l.bits(4) }
}

/// Unos seguidos hasta un cero, como mucho `tope`.
fn unos(l: &mut Lector<'_>, tope: u32) -> u32 {
    let mut n = 0;
    while n < tope && l.si() {
        n += 1;
    }
    n
}

/// Los códigos 0, 10 y 11.
fn indice_ac(l: &mut Lector<'_>) -> u32 {
    if l.si() { 1 + l.bit() } else { 0 }
}

/// Las ventanas de recorte y barrido, que solo se saltan.
fn pulldown_y_ventanas(l: &mut Lector<'_>, s: &Secuencia, c: &mut Cuadro) {
    let mut ventanas = if s.entrelazada && !s.psf { 2 } else { 1 };
    c.arriba_primero = true;
    if s.pulldown {
        if !s.entrelazada || s.psf {
            ventanas += l.bits(2);
        } else {
            c.arriba_primero = l.si();
            ventanas += l.bit();
        }
    }
    if s.panscan && l.si() {
        l.saltar(ventanas * (18 + 18 + 14 + 14));
    }
}

/// La cabecera de una imagen del perfil avanzado, hasta donde empieza la capa
/// (la suya o la de su primer campo).
pub fn cuadro_avanzado(l: &mut Lector<'_>, s: &Secuencia) -> Result<Cuadro, Fallo> {
    let mut c = Cuadro::default();
    c.forma = if s.entrelazada { unos(l, 2) } else { PROGRESIVA };
    if c.forma == CAMPOS {
        c.tipo = l.bits(3);
    } else {
        // 0 P, 10 B, 110 I, 1110 BI, 1111 saltada.
        c.tipo = [P, B, I, BI, SALTADA].get(unos(l, 4) as usize).copied().unwrap_or(I);
    }
    if s.tfcntr && !(c.forma != CAMPOS && c.tipo == SALTADA) {
        l.saltar(8);
    }
    pulldown_y_ventanas(l, s, &mut c);
    if c.forma != CAMPOS && c.tipo == SALTADA {
        l.fin().map_err(leido)?;
        return Ok(c);
    }
    c.redondeo = l.si();
    if s.entrelazada {
        l.saltar(1);
    }
    if c.forma == PROGRESIVA {
        if s.finterp {
            l.saltar(1);
        }
        if c.tipo == B {
            c.fraccion = fraccion(l);
        }
    } else if c.forma == CAMPOS {
        // Los dos primeros bits de FPTYPE: B o BI.
        if c.tipo < 4 {
            if s.refdist {
                c.refdist = l.bits(2);
                if c.refdist == 3 {
                    c.refdist += unos(l, 13);
                }
            }
        } else {
            c.fraccion = fraccion(l);
        }
    }
    if c.fraccion > 20 {
        return Err(leido("una fracción de imagen B reservada en VC-1"));
    }
    l.fin().map_err(leido)?;
    Ok(c)
}

/// El tipo del campo `n` de un par.
pub fn tipo_de_campo(fptype: u32, n: usize) -> u32 {
    const PARES: [[u32; 2]; 8] = [[I, I], [I, P], [P, I], [P, P], [B, B], [B, BI], [BI, B], [BI, BI]];
    PARES.get(fptype as usize).and_then(|p| p.get(n)).copied().unwrap_or(I)
}

/// PQINDEX y lo que le acompaña.
fn cuantizacion(l: &mut Lector<'_>, s: &Secuencia, c: &mut Capa) -> Result<(), Fallo> {
    let indice = l.bits(5);
    if indice == 0 {
        return Err(leido("un cuantizador de imagen cero en VC-1"));
    }
    c.medio_qp = indice <= 8 && l.si();
    // Implícito, el índice pasa por la tabla 36.
    c.pquant = match indice {
        _ if s.cuantizador != 0 => indice,
        1..=8 => indice,
        9..=28 => indice - 3,
        29 => 27,
        30 => 29,
        _ => 31,
    };
    c.uniforme = match s.cuantizador {
        0 => indice <= 8,
        1 => l.si(),
        2 => false,
        _ => true,
    };
    Ok(())
}

/// VOPDQUANT, traducido a cómo lo pide la unidad.
fn cuantizador_variable(l: &mut Lector<'_>, s: &Secuencia, c: &mut Capa) {
    match s.dquant {
        0 => return,
        2 => (c.alt_config, c.alt_bordes) = (1, 0xf),
        _ => {
            if !l.si() {
                return;
            }
            // 0 los cuatro bordes, 1 dos, 2 uno, 3 cualquier macrobloque.
            (c.alt_config, c.alt_bordes) = match l.bits(2) {
                0 => (1, 0xf),
                1 => {
                    let d = l.bits(2);
                    (1, if d == 3 { 0x9 } else { 3 << d })
                }
                2 => (1, 1 << l.bits(2)),
                _ => {
                    if l.si() {
                        (3, 0)
                    } else {
                        // Cada macrobloque trae su cuantizador entero.
                        c.alt_config = 2;
                        return;
                    }
                }
            };
        }
    }
    let diferencia = l.bits(3);
    c.alt_pquant = if diferencia == 7 { l.bits(5) } else { (c.pquant + diferencia + 1).min(31) };
}

fn transformada(l: &mut Lector<'_>, s: &Secuencia, c: &mut Capa) {
    if s.vstransform {
        c.ttmbf = l.si();
        if c.ttmbf {
            c.ttfrm = l.bits(2);
        }
    } else {
        (c.ttmbf, c.ttfrm) = (true, 0);
    }
}

/// El modo de los vectores de una P (puede ser compensación de intensidad, que
/// da `None`) o el segundo modo.
fn modo_de_p(l: &mut Lector<'_>, pquant: u32) -> Option<u32> {
    let poco = pquant > 12;
    Some(match unos_hasta_un_uno(l) {
        0 => {
            if poco {
                BILINEAL
            } else {
                UN_VECTOR
            }
        }
        1 => {
            if poco {
                UN_VECTOR
            } else {
                MIXTO
            }
        }
        2 => MEDIO_PIXEL,
        3 => return None,
        _ => {
            if poco {
                MIXTO
            } else {
                BILINEAL
            }
        }
    })
}

/// El segundo modo (MVMODE2) y el de los campos B: códigos de hasta 3 bits.
fn modo_corto(l: &mut Lector<'_>, pquant: u32) -> u32 {
    let poco = pquant > 12;
    if l.si() {
        if poco { BILINEAL } else { UN_VECTOR }
    } else if l.si() {
        if poco { UN_VECTOR } else { MIXTO }
    } else if l.si() {
        MEDIO_PIXEL
    } else if poco {
        MIXTO
    } else {
        BILINEAL
    }
}

/// Ceros seguidos hasta un uno, como mucho cuatro.
fn unos_hasta_un_uno(l: &mut Lector<'_>) -> u32 {
    let mut n = 0;
    while n < 4 && !l.si() {
        n += 1;
    }
    n
}

fn escala_de_luz(l: &mut Lector<'_>) -> (u32, u32) {
    let escala = l.bits(6);
    (escala, l.bits(6))
}

// ---- Planos de bits ----

/// La tabla 81: el código y el largo de cada mosaico de seis.
#[rustfmt::skip]
const NORMA_6: [(u32, u32); 64] = [
    (1, 1), (2, 4), (3, 4), (0, 8), (4, 4), (1, 8), (2, 8), (71, 10), (5, 4), (3, 8), (4, 8), (75, 10), (5, 8), (77, 10),
    (78, 10), (782, 13), (6, 4), (6, 8), (7, 8), (83, 10), (8, 8), (85, 10), (86, 10), (781, 13), (9, 8), (89, 10), (90, 10),
    (780, 13), (92, 10), (779, 13), (778, 13), (55, 9), (7, 4), (10, 8), (11, 8), (67, 10), (12, 8), (69, 10), (70, 10),
    (777, 13), (13, 8), (73, 10), (74, 10), (776, 13), (76, 10), (775, 13), (774, 13), (54, 9), (14, 8), (81, 10),
    (82, 10), (773, 13), (84, 10), (772, 13), (771, 13), (53, 9), (88, 10), (770, 13), (769, 13), (52, 9), (768, 13),
    (51, 9), (50, 9), (7, 6),
];

fn mosaico(l: &mut Lector<'_>) -> Result<u32, Fallo> {
    let (mut codigo, mut largo) = (0, 0);
    while largo < 13 {
        codigo = codigo << 1 | l.bit();
        largo += 1;
        if let Some(k) = NORMA_6.iter().position(|f| *f == (codigo, largo)) {
            return Ok(k as u32);
        }
    }
    Err(leido("un código de plano de bits que no existe"))
}

/// Un plano de bits: `None` si va en los macrobloques.
pub fn plano(l: &mut Lector<'_>, m: Medidas) -> Result<Option<Vec<bool>>, Fallo> {
    let invertir = l.si();
    // IMODE: 10 norm-2, 11 norm-6, 010 filas, 011 columnas, 001 diff-2,
    // 0001 diff-6, 0000 crudo.
    let (normal, diferencial) = if l.si() {
        (if l.si() { 6 } else { 2 }, false)
    } else if l.si() {
        (if l.si() { 1 } else { 0 }, false)
    } else if l.si() {
        (2, true)
    } else if l.si() {
        (6, true)
    } else {
        return Ok(None);
    };
    let (ancho, alto) = (m.ancho, m.alto);
    let mut bits = alloc::vec![false; ancho * alto];
    let poner = |bits: &mut Vec<bool>, x: usize, y: usize, v: u32| {
        if x < ancho
            && let Some(b) = bits.get_mut(y * ancho + x)
        {
            *b = v != 0;
        }
    };
    let columna = |l: &mut Lector<'_>, bits: &mut Vec<bool>, x: usize, desde: usize| {
        if l.si() {
            for y in desde..alto {
                let v = l.bit();
                poner(bits, x, y, v);
            }
        }
    };
    let fila = |l: &mut Lector<'_>, bits: &mut Vec<bool>, y: usize, desde: usize| {
        if l.si() {
            for x in desde..ancho {
                let v = l.bit();
                poner(bits, x, y, v);
            }
        }
    };
    match normal {
        // Por filas.
        0 => (0..alto).for_each(|y| fila(l, &mut bits, y, 0)),
        // Por columnas.
        1 => (0..ancho).for_each(|x| columna(l, &mut bits, x, 0)),
        2 => {
            let total = ancho * alto;
            let mut i = 0;
            if total % 2 == 1 {
                let v = l.bit();
                if let Some(b) = bits.get_mut(0) {
                    *b = v != 0;
                }
                i = 1;
            }
            while i + 1 < total {
                // 0 → 00, 100 → 10, 101 → 01, 11 → 11.
                let (a, b) = if !l.si() {
                    (false, false)
                } else if l.si() {
                    (true, true)
                } else if l.si() {
                    (false, true)
                } else {
                    (true, false)
                };
                if let Some([x, y]) = bits.get_mut(i..i + 2) {
                    (*x, *y) = (a, b);
                }
                i += 2;
            }
        }
        _ => {
            // Mosaicos de 2×3 en pie o de 3×2 acostados.
            let en_pie = alto % 3 == 0 && ancho % 3 != 0;
            let (tw, th) = if en_pie { (2, 3) } else { (3, 2) };
            let sueltas_x = ancho % tw;
            let sueltas_y = if en_pie { 0 } else { alto % 2 };
            for y in (sueltas_y..alto).step_by(th) {
                for x in (sueltas_x..ancho).step_by(tw) {
                    let k = mosaico(l)?;
                    for i in 0..6 {
                        poner(&mut bits, x + i % tw, y + i / tw, k >> i & 1);
                    }
                }
            }
            for x in 0..sueltas_x {
                columna(l, &mut bits, x, 0);
            }
            if sueltas_y != 0 {
                fila(l, &mut bits, 0, sueltas_x);
            }
        }
    }
    if diferencial {
        for y in 0..alto {
            for x in 0..ancho {
                let de = |x: usize, y: usize| bits.get(y * ancho + x).copied().unwrap_or(false);
                let previsto = match (x, y) {
                    (0, 0) => invertir,
                    (0, _) => de(0, y - 1),
                    (_, 0) => de(x - 1, 0),
                    _ if de(x, y - 1) != de(x - 1, y) => invertir,
                    _ => de(x - 1, y),
                };
                if let Some(b) = bits.get_mut(y * ancho + x) {
                    *b ^= previsto;
                }
            }
        }
    } else if invertir {
        bits.iter_mut().for_each(|b| *b = !*b);
    }
    l.fin().map_err(leido)?;
    Ok(Some(bits))
}

/// Lee un plano y lo suma al búfer de la capa, o anota que va crudo.
fn plano_de(l: &mut Lector<'_>, m: Medidas, c: &mut Capa, bit: u8, crudo: u32) -> Result<(), Fallo> {
    let Some(bits) = plano(l, m)? else {
        c.crudos |= crudo;
        return Ok(());
    };
    c.planos.resize(bits.len(), 0);
    for (p, b) in c.planos.iter_mut().zip(bits) {
        if b {
            *p |= bit;
        }
    }
    Ok(())
}

// ---- Las capas de imagen ----

/// Lo que cierra una capa I o BI del perfil avanzado.
fn fin_de_intra(l: &mut Lector<'_>, s: &Secuencia, m: Medidas, c: &mut Capa) -> Result<(), Fallo> {
    plano_de(l, m, c, PLANO_ACPRED, CRUDO_ACPRED)?;
    if s.overlap && c.pquant <= 8 {
        c.condover = if l.si() { 2 + l.bit() } else { 0 };
        if c.condover == 3 {
            plano_de(l, m, c, PLANO_OVERFLAGS, CRUDO_OVERFLAGS)?;
        }
    }
    c.ac = indice_ac(l);
    c.ac2 = indice_ac(l);
    c.dc = l.bit();
    cuantizador_variable(l, s, c);
    Ok(())
}

/// La capa de una imagen o campo del perfil avanzado.
pub fn capa_avanzada(l: &mut Lector<'_>, s: &Secuencia, m: Medidas, cuadro: &Cuadro, tipo: u32) -> Result<Capa, Fallo> {
    let mut c = Capa { tipo, ..Capa::default() };
    if tipo == SALTADA {
        return Ok(c);
    }
    cuantizacion(l, s, &mut c)?;
    if s.postproc {
        l.saltar(2);
    }
    if tipo == I || tipo == BI {
        if cuadro.forma == CUADRO_ENTRELAZADO {
            plano_de(l, m, &mut c, PLANO_FIELDTX, CRUDO_FIELDTX)?;
        }
        fin_de_intra(l, s, m, &mut c)?;
        l.fin().map_err(leido)?;
        return Ok(c);
    }
    match (cuadro.forma, tipo) {
        (PROGRESIVA, _) => {
            if s.extended_mv {
                c.mvrange = unos(l, 3);
            }
            if tipo == P {
                c.modo_mv = match modo_de_p(l, c.pquant) {
                    Some(modo) => modo,
                    None => {
                        c.intensidad = true;
                        let modo = modo_corto(l, c.pquant);
                        c.luma[0] = escala_de_luz(l);
                        modo
                    }
                };
                if c.modo_mv == MIXTO {
                    plano_de(l, m, &mut c, PLANO_MVTYPEMB, CRUDO_MVTYPEMB)?;
                }
            } else {
                c.modo_mv = if l.si() { UN_VECTOR } else { BILINEAL };
                plano_de(l, m, &mut c, PLANO_DIRECTMB, CRUDO_DIRECTMB)?;
            }
            plano_de(l, m, &mut c, PLANO_SKIPMB, CRUDO_SKIPMB)?;
            c.mvtab = l.bits(2);
            c.cbptab = l.bits(2);
        }
        (CUADRO_ENTRELAZADO, _) => {
            if tipo == B {
                let f = fraccion(l);
                if f > 20 {
                    return Err(leido("una fracción de imagen B reservada en VC-1"));
                }
                c.fraccion = Some(f);
            }
            if s.extended_mv {
                c.mvrange = unos(l, 3);
            }
            if s.extended_dmv {
                c.dmvrange = unos(l, 3);
            }
            if tipo == P {
                c.cuatro_vectores = l.si();
                c.intensidad = l.si();
                if c.intensidad {
                    c.luma[0] = escala_de_luz(l);
                }
            } else {
                l.saltar(1);
                plano_de(l, m, &mut c, PLANO_DIRECTMB, CRUDO_DIRECTMB)?;
            }
            plano_de(l, m, &mut c, PLANO_SKIPMB, CRUDO_SKIPMB)?;
            c.mbmodetab = l.bits(2);
            c.mvtab = l.bits(2);
            c.cbptab = l.bits(3);
            c.bp2 = l.bits(2);
            if tipo == B || c.cuatro_vectores {
                c.bp4 = l.bits(2);
            }
        }
        _ => {
            if tipo == P {
                c.dos_referencias = l.si();
                if !c.dos_referencias {
                    c.campo_de_referencia = l.bit();
                }
            }
            if s.extended_mv {
                c.mvrange = unos(l, 3);
            }
            if s.extended_dmv {
                c.dmvrange = unos(l, 3);
            }
            if tipo == P {
                c.modo_mv = match modo_de_p(l, c.pquant) {
                    Some(modo) => modo,
                    None => {
                        c.intensidad = true;
                        let modo = modo_corto(l, c.pquant);
                        // 1 los dos campos, 00 el de arriba, 01 el de abajo.
                        c.campo_de_intensidad = if l.si() { 0 } else { 1 + l.bit() };
                        c.luma[0] = escala_de_luz(l);
                        if c.campo_de_intensidad == 0 {
                            c.luma[1] = escala_de_luz(l);
                        }
                        modo
                    }
                };
            } else {
                c.modo_mv = modo_corto(l, c.pquant);
                plano_de(l, m, &mut c, PLANO_FORWARDMB, CRUDO_FORWARDMB)?;
            }
            c.mbmodetab = l.bits(3);
            c.mvtab = l.bits(if tipo == P && !c.dos_referencias { 2 } else { 3 });
            c.cbptab = l.bits(3);
            if c.modo_mv == MIXTO {
                c.bp4 = l.bits(2);
            }
        }
    }
    cuantizador_variable(l, s, &mut c);
    transformada(l, s, &mut c);
    c.ac = indice_ac(l);
    c.dc = l.bit();
    l.fin().map_err(leido)?;
    Ok(c)
}

/// Una imagen de los perfiles simple y principal. `redondeo` es el de la
/// referencia anterior.
pub fn imagen_simple(l: &mut Lector<'_>, s: &Secuencia, m: Medidas, redondeo: bool) -> Result<(Cuadro, Capa), Fallo> {
    let mut cuadro = Cuadro { arriba_primero: true, ..Cuadro::default() };
    if s.finterp {
        l.saltar(1);
    }
    l.saltar(2);
    if s.rangered {
        cuadro.rango_reducido = l.si();
    }
    let tipo = match s.bframes {
        0 => {
            if l.si() {
                P
            } else {
                I
            }
        }
        _ if l.si() => P,
        _ if l.si() => I,
        _ => {
            let f = fraccion(l);
            match f {
                22 => BI,
                0..=20 => {
                    cuadro.fraccion = f;
                    B
                }
                _ => return Err(leido("una fracción de imagen B reservada en VC-1")),
            }
        }
    };
    if tipo == I || tipo == BI {
        l.saltar(7);
    }
    let mut c = Capa { tipo, ..Capa::default() };
    cuantizacion(l, s, &mut c)?;
    if s.extended_mv {
        c.mvrange = unos(l, 3);
    }
    if s.multires && (tipo == I || tipo == P) && l.bits(2) != 0 {
        return Err(leido("no soportado: VC-1 con resolución variable"));
    }
    cuadro.redondeo = match tipo {
        I | BI => true,
        P => !redondeo,
        _ => redondeo,
    };
    cuadro.tipo = tipo;
    if tipo == P {
        c.modo_mv = match modo_de_p(l, c.pquant) {
            Some(modo) => modo,
            None => {
                c.intensidad = true;
                let modo = modo_corto(l, c.pquant);
                c.luma[0] = escala_de_luz(l);
                modo
            }
        };
        if c.modo_mv == MIXTO {
            plano_de(l, m, &mut c, PLANO_MVTYPEMB, CRUDO_MVTYPEMB)?;
        }
    } else if tipo == B {
        c.modo_mv = if l.si() { UN_VECTOR } else { BILINEAL };
        plano_de(l, m, &mut c, PLANO_DIRECTMB, CRUDO_DIRECTMB)?;
    }
    if tipo == P || tipo == B {
        plano_de(l, m, &mut c, PLANO_SKIPMB, CRUDO_SKIPMB)?;
        c.mvtab = l.bits(2);
        c.cbptab = l.bits(2);
        cuantizador_variable(l, s, &mut c);
        transformada(l, s, &mut c);
        c.ac = indice_ac(l);
    } else {
        c.ac = indice_ac(l);
        c.ac2 = indice_ac(l);
    }
    c.dc = l.bit();
    l.fin().map_err(leido)?;
    Ok((cuadro, c))
}
