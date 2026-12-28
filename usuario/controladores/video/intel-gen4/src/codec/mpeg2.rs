//! MPEG-2 (ISO/IEC 13818-2): las cabeceras hasta cada rebanada; de ahí en
//! adelante lee la unidad.

use alloc::vec::Vec;

use controlador::familias::video::Decodificar;
use controlador::Fallo;
use video_flujo::Huecos;
use video_flujo::bits::{Lector, unidades};

use super::{
    Direcciones, Estado as De, Interno, NORMA_MPEG2, Ordenes, REFERENCIAS, SALIDA_SIN_FILTRO, Sesion, Trabajo, cabecera,
    leido, matriz,
};
use crate::memoria::Bufers;
use crate::mmio::Mmio;

/// El que se escribe, las dos referencias y uno de sobra.
pub const HUECOS: usize = 4;

const PIC_STATE: u32 = 0x7300_0000;
const BSD_OBJECT: u32 = 0x7328_0000;
/// La orden de matrices de Sandy Bridge, propia de la norma.
const QM_DE_SANDY: u32 = 0x7301_0000;

/// Lo más que cabe en un lote.
const REBANADAS: usize = 3000;

const ZIGZAG: [u8; 64] = video_flujo::h264::ZIGZAG_8;

/// La matriz intra de fábrica, en orden de filas.
const INTRA: [u8; 64] = [
    8, 16, 19, 22, 26, 27, 29, 34, 16, 16, 22, 24, 27, 29, 34, 37, 19, 22, 26, 27, 29, 34, 34, 38, 22, 22, 26, 27, 29, 34, 37,
    40, 22, 26, 27, 29, 32, 35, 40, 48, 26, 27, 29, 32, 35, 40, 48, 58, 26, 27, 29, 34, 38, 46, 56, 69, 27, 29, 35, 38, 46, 56,
    69, 83,
];

const TIPO_I: u32 = 1;
const TIPO_P: u32 = 2;
const TIPO_B: u32 = 3;

const CAMPO_ARRIBA: u32 = 1;
const CAMPO_ABAJO: u32 = 2;
const CUADRO: u32 = 3;

#[derive(Clone, Copy)]
struct Imagen {
    tipo: u32,
    f_code: [u32; 4],
    precision_dc: u32,
    estructura: u32,
    arriba_primero: bool,
    prediccion_de_cuadro: bool,
    ocultacion: bool,
    escala_no_lineal: bool,
    vlc_intra: bool,
    barrido_alterno: bool,
}

pub struct Estado {
    intra: [u8; 64],
    no_intra: [u8; 64],
    progresiva: bool,
    alto: u32,
    huecos: Huecos<()>,
    /// Las dos últimas imágenes I o P, en orden de decodificación.
    anterior: Option<u32>,
    ultima: Option<u32>,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado {
            intra: INTRA,
            no_intra: [16; 64],
            progresiva: true,
            alto: 0,
            huecos: Huecos::nuevo(HUECOS),
            anterior: None,
            ultima: None,
        }
    }

    fn leer_matriz(l: &mut Lector<'_>) -> [u8; 64] {
        let mut m = [0u8; 64];
        for p in ZIGZAG {
            let v = l.bits(8) as u8;
            if let Some(d) = m.get_mut(usize::from(p)) {
                *d = v;
            }
        }
        m
    }

    fn secuencia(&mut self, datos: &[u8]) {
        let mut l = Lector::nuevo(datos);
        l.saltar(12);
        self.alto = l.bits(12);
        l.saltar(4 + 4 + 18 + 1 + 10 + 1);
        let intra = if l.si() { Some(Self::leer_matriz(&mut l)) } else { None };
        let no_intra = if l.si() { Some(Self::leer_matriz(&mut l)) } else { None };
        if l.fin().is_ok() {
            // Una secuencia devuelve las matrices a las de fábrica.
            self.intra = intra.unwrap_or(INTRA);
            self.no_intra = no_intra.unwrap_or([16; 64]);
            self.progresiva = true;
        }
    }

    fn extension(&mut self, datos: &[u8], imagen: &mut Option<Imagen>) -> Result<(), Fallo> {
        let mut l = Lector::nuevo(datos);
        match l.bits(4) {
            1 => {
                l.saltar(8);
                self.progresiva = l.si();
                if l.bits(2) != 1 {
                    return Err(leido("no soportado: MPEG-2 que no sea 4:2:0"));
                }
            }
            3 => {
                if l.si() {
                    self.intra = Self::leer_matriz(&mut l);
                }
                if l.si() {
                    self.no_intra = Self::leer_matriz(&mut l);
                }
            }
            8 => {
                if let Some(p) = imagen {
                    p.f_code = [l.bits(4), l.bits(4), l.bits(4), l.bits(4)];
                    p.precision_dc = l.bits(2);
                    p.estructura = l.bits(2);
                    p.arriba_primero = l.si();
                    p.prediccion_de_cuadro = l.si();
                    p.ocultacion = l.si();
                    p.escala_no_lineal = l.si();
                    p.vlc_intra = l.si();
                    p.barrido_alterno = l.si();
                }
            }
            _ => {}
        }
        l.fin().map_err(leido)
    }
}

/// Una rebanada: dónde empiezan sus macrobloques y en qué posición.
#[derive(Clone, Copy)]
struct Rebanada {
    desde: u32,
    largo: u32,
    bit: u32,
    columna: u32,
    fila: u32,
    cuantizador: u32,
}

/// El incremento de dirección de macrobloque (tabla B-1).
fn incremento(l: &mut Lector<'_>) -> Option<u32> {
    // (largo, código, valor), de los cortos a los largos.
    const TABLA: [(u32, u32, u32); 33] = [
        (1, 0b1, 1),
        (3, 0b011, 2),
        (3, 0b010, 3),
        (4, 0b0011, 4),
        (4, 0b0010, 5),
        (5, 0b0001_1, 6),
        (5, 0b0001_0, 7),
        (7, 0b0000_111, 8),
        (7, 0b0000_110, 9),
        (8, 0b0000_1011, 10),
        (8, 0b0000_1010, 11),
        (8, 0b0000_1001, 12),
        (8, 0b0000_1000, 13),
        (8, 0b0000_0111, 14),
        (8, 0b0000_0110, 15),
        (10, 0b0000_0101_11, 16),
        (10, 0b0000_0101_10, 17),
        (10, 0b0000_0101_01, 18),
        (10, 0b0000_0101_00, 19),
        (10, 0b0000_0100_11, 20),
        (10, 0b0000_0100_10, 21),
        (11, 0b0000_0100_011, 22),
        (11, 0b0000_0100_010, 23),
        (11, 0b0000_0100_001, 24),
        (11, 0b0000_0100_000, 25),
        (11, 0b0000_0011_111, 26),
        (11, 0b0000_0011_110, 27),
        (11, 0b0000_0011_101, 28),
        (11, 0b0000_0011_100, 29),
        (11, 0b0000_0011_011, 30),
        (11, 0b0000_0011_010, 31),
        (11, 0b0000_0011_001, 32),
        (11, 0b0000_0011_000, 33),
    ];
    const ESCAPE: u32 = 0b0000_0001_000;
    let mut base = 0;
    // Cada escape suma 33; más de unos pocos no caben en una fila.
    for _ in 0..16 {
        let (mut codigo, mut largo) = (0u32, 0u32);
        loop {
            codigo = codigo << 1 | l.bit();
            largo += 1;
            if let Some(f) = TABLA.iter().find(|f| f.0 == largo && f.1 == codigo) {
                return Some(base + f.2);
            }
            if largo == 11 {
                break;
            }
        }
        if codigo != ESCAPE {
            return None;
        }
        base += 33;
    }
    None
}

/// Lee la cabecera de la rebanada; `None` si está rota (se salta).
fn rebanada(unidad: &[u8], desde: u32, ancho: u32) -> Option<Rebanada> {
    let (&codigo, cuerpo) = unidad.split_first()?;
    let mut l = Lector::nuevo(cuerpo);
    let cuantizador = l.bits(5);
    if l.si() {
        l.saltar(1 + 7);
        while l.si() {
            l.saltar(8);
            if l.fin().is_err() {
                return None;
            }
        }
    }
    let bits = l.posicion() as u32;
    let columna = incremento(&mut l)?.checked_sub(1).filter(|c| *c < ancho)?;
    l.fin().ok()?;
    // El byte del código de inicio va delante del cuerpo.
    let saltar = 1 + bits / 8;
    Some(Rebanada {
        desde: desde + saltar,
        largo: (unidad.len() as u32).checked_sub(saltar)?,
        bit: bits % 8,
        columna,
        fila: u32::from(codigo) - 1,
        cuantizador,
    })
}

/// Las imágenes de un cuadro (una, o dos si va por campos), ya hechas órdenes.
pub fn preparar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    cuadro: &Decodificar<'_>,
    datos: u64,
) -> Result<Vec<Trabajo>, Fallo> {
    let (marco, ordenes) = (s.marco, s.ordenes);
    let De::Mpeg2(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de MPEG-2")) };
    let mut imagenes: Vec<(Imagen, Vec<Rebanada>)> = Vec::new();
    let mut imagen: Option<Imagen> = None;
    let mut rebanadas = Vec::new();
    for u in unidades(cuadro.datos) {
        let desde = (u.as_ptr() as usize - cuadro.datos.as_ptr() as usize) as u32;
        let Some((&codigo, cuerpo)) = u.split_first() else { continue };
        match codigo {
            0xb3 => estado.secuencia(cuerpo),
            0xb5 => estado.extension(cuerpo, &mut imagen)?,
            0x00 => {
                if let Some(p) = imagen.take() {
                    imagenes.push((p, core::mem::take(&mut rebanadas)));
                }
                let mut l = Lector::nuevo(cuerpo);
                l.saltar(10);
                let tipo = l.bits(3);
                if !(TIPO_I..=TIPO_B).contains(&tipo) {
                    return Err(leido("no soportado: imágenes D de MPEG-1"));
                }
                imagen = Some(Imagen {
                    tipo,
                    f_code: [15; 4],
                    precision_dc: 0,
                    estructura: 0,
                    arriba_primero: false,
                    prediccion_de_cuadro: true,
                    ocultacion: false,
                    escala_no_lineal: false,
                    vlc_intra: false,
                    barrido_alterno: false,
                });
            }
            0x01..=0xaf => {
                if imagen.is_some()
                    && rebanadas.len() < REBANADAS
                    && let Some(r) = rebanada(u, desde, marco.ancho)
                {
                    rebanadas.push(r);
                }
            }
            _ => {}
        }
    }
    if let Some(p) = imagen.take() {
        imagenes.push((p, rebanadas));
    }
    if imagenes.is_empty() || imagenes.len() > 2 {
        return Err(leido("el cuadro no trae una imagen MPEG-2 o dos campos"));
    }
    // Con la secuencia entrelazada el alto va de dos en dos macrobloques.
    let alto = if estado.alto == 0 {
        marco.alto
    } else if estado.progresiva {
        estado.alto.div_ceil(16)
    } else {
        2 * estado.alto.div_ceil(32)
    };
    if alto > marco.alto {
        return Err(leido("el video cambió de tamaño"));
    }

    let tipo = imagenes[0].0.tipo;
    let (adelante, atras) = match tipo {
        TIPO_P => (estado.ultima, estado.ultima),
        TIPO_B => (estado.anterior.or(estado.ultima), estado.ultima),
        _ => (None, None),
    };
    // Lo que ya no es referencia se suelta; una referencia no se pisa.
    let quedan: Vec<u32> = [estado.anterior, estado.ultima].into_iter().flatten().filter(|b| *b != cuadro.destino).collect();
    estado.huecos.retener(&quedan);
    let hueco = estado.huecos.ocupar(cuadro.destino, ()).map_err(leido)?;
    let de = |b: Option<u32>| b.and_then(|b| estado.huecos.buscar(b)).map(|(h, _)| h);
    let (adelante, atras) = (de(adelante), de(atras));
    let (intra, no_intra) = (estado.intra, estado.no_intra);
    if tipo != TIPO_B {
        estado.anterior = estado.ultima;
        estado.ultima = Some(cuadro.destino);
    }

    let actual = s.imagen(regs, bufers, hueco)?;
    // Sin referencia (se empezó a mitad del video) se toma la propia imagen.
    let adelante = match adelante {
        Some(h) => s.imagen(regs, bufers, h)?,
        None => actual,
    };
    let atras = match atras {
        Some(h) => s.imagen(regs, bufers, h)?,
        None => adelante,
    };
    let filas = Interno::asegurar(&mut s.filas, regs, bufers, u64::from(marco.ancho) * 96)?;

    let mut trabajos = Vec::new();
    for (n, (p, rebanadas)) in imagenes.iter().enumerate() {
        if rebanadas.is_empty() || !(CAMPO_ARRIBA..=CUADRO).contains(&p.estructura) {
            return Err(leido("no soportado: MPEG-1, o una imagen sin rebanadas"));
        }
        let segundo = n == 1;
        // Las posiciones de las referencias, según paridad y sentido.
        let mut ranuras: Vec<u64> = Vec::with_capacity(4);
        if p.tipo == TIPO_B {
            ranuras.extend_from_slice(&[adelante, atras]);
        } else {
            if segundo && p.estructura == CAMPO_ABAJO {
                ranuras.push(actual);
            }
            ranuras.push(adelante);
        }
        while ranuras.len() < 2 {
            ranuras.push(ranuras[0]);
        }
        if !p.prediccion_de_cuadro {
            if p.tipo == TIPO_B {
                ranuras.extend_from_slice(&[adelante, atras]);
            } else {
                if segundo && p.estructura == CAMPO_ARRIBA {
                    ranuras.push(actual);
                }
                ranuras.push(adelante);
            }
        }
        let relleno = ranuras.get(2).copied().unwrap_or(ranuras[0]);
        let mut referencias = [relleno; REFERENCIAS];
        for (d, v) in referencias.iter_mut().zip(&ranuras) {
            *d = *v;
        }

        let mut c = Vec::with_capacity(200 + rebanadas.len() * 5);
        let d = Direcciones {
            destino: actual,
            referencias,
            fila_intra: 0,
            fila_filtro: 0,
            fila_bsd: filas.direccion,
            fila_mpr: 0,
            planos: 0,
            datos,
        };
        cabecera(&mut c, ordenes, NORMA_MPEG2, SALIDA_SIN_FILTRO, &marco, &d);

        let sandy = ordenes == Ordenes::Sandy;
        c.push(PIC_STATE | if sandy { 2 } else { 11 });
        let [f00, f01, f10, f11] = p.f_code;
        c.push(
            f11 << 28
                | f10 << 24
                | f01 << 20
                | f00 << 16
                | p.precision_dc << 14
                | p.estructura << 12
                | u32::from(p.arriba_primero) << 11
                | u32::from(p.prediccion_de_cuadro) << 10
                | u32::from(p.ocultacion) << 9
                | u32::from(p.escala_no_lineal) << 8
                | u32::from(p.vlc_intra) << 7
                | u32::from(p.barrido_alterno) << 6,
        );
        c.push(p.tipo << 9);
        if sandy {
            c.push(alto << 16 | marco.ancho);
            for (cual, m) in [(0u32, &intra), (1, &no_intra)] {
                c.extend_from_slice(&[QM_DE_SANDY | 16, cual]);
                c.extend(m.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
            }
        } else {
            // Sin forzar la ocultación de la rebanada siguiente.
            c.push(1 << 31 | (alto - 1) << 16 | (marco.ancho - 1));
            c.extend_from_slice(&[0; 9]);
            matriz(&mut c, 0, &intra);
            matriz(&mut c, 1, &no_intra);
        }

        let filas_de_imagen = if p.estructura == CUADRO { alto } else { alto / 2 };
        for (i, r) in rebanadas.iter().enumerate() {
            let siguiente = rebanadas.get(i + 1);
            let (sc, sf) = siguiente.map_or((0, filas_de_imagen), |n| (n.columna, n.fila));
            let desde = r.fila * marco.ancho + r.columna;
            let cuantos = (sf * marco.ancho + sc).saturating_sub(desde).min(0xff);
            if r.fila >= filas_de_imagen {
                return Err(leido("una rebanada MPEG-2 se sale de la imagen"));
            }
            let ultima = u32::from(siguiente.is_none());
            c.push(BSD_OBJECT | 3);
            c.push(r.largo);
            c.push(r.desde);
            c.push(r.columna << 24 | r.fila << 16 | cuantos << 8 | ultima << 5 | ultima << 3 | r.bit);
            // La posición siguiente, que Sandy Bridge no lleva.
            c.push(r.cuantizador << 24 | if sandy { 0 } else { sf.min(0x1ff) << 8 | sc });
        }
        trabajos.push(Trabajo { ordenes: c, hueco });
    }
    Ok(trabajos)
}
