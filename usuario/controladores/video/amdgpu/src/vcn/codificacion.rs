//! Los búferes de órdenes del codificador de VCN 1 a 5 y del codificador H.265
//! de UVD 7: paquetes de largo, identificador y cuerpo. Lo que cambia entre
//! generaciones son algunos identificadores y campos de más; el de UVD 7, que
//! va en `uvd`, numera todo distinto.
//!
//! Codifica cuadros progresivos I y P con una referencia, H.264 (Main), H.265
//! (Main y Main 10) y, desde VCN 4, AV1 (Main de 8 y 10 bits), sin
//! pre-codificación ni mapas de calidad.

use alloc::vec::Vec;

use video_flujo::bits::Escritor;
use video_flujo::escritura::BITS_DE_CUENTA;

use super::generacion::Generacion;

mod av1;

/// Órdenes sin cuerpo.
const INICIAR: u32 = 0x0100_0001;
const CERRAR: u32 = 0x0100_0002;
const CODIFICAR: u32 = 0x0100_0003;
const INICIAR_TASA: u32 = 0x0100_0004;
const INICIAR_NIVEL_DE_TASA: u32 = 0x0100_0005;
const MODO_RAPIDO: u32 = 0x0100_0006;

/// Paquetes cuyo identificador no cambia.
const SESION: u32 = 0x1;
const TAREA: u32 = 0x2;
const FORMA: u32 = 0x3;
const CAPAS: u32 = 0x4;
const CAPA: u32 = 0x5;
const TASA_DE_SESION: u32 = 0x6;
const TASA_DE_CAPA: u32 = 0x7;
const TASA_DE_CUADRO: u32 = 0x8;
const CALIDAD: u32 = 0x9;
const TASA_DE_CUADRO_AMPLIADA: u32 = 0x1d;
/// Desde VCN 5: el búfer de datos por imagen, los desplazamientos de las
/// reconstruidas y lo propio de un cuadro H.265.
const DATOS_POR_IMAGEN: u32 = 0x1c;
const DESPLAZAMIENTOS: u32 = 0x1d;
const H265_CUADRO5: u32 = 0x0010_0004;
/// Lo que el firmware anota por cada imagen reconstruida en VCN 5.
const ANOTACIONES: u64 = 1024;
/// Las reconstruidas de VCN 5 van en baldosas de 256 bytes.
const BALDOSAS5: u32 = 1;
const H265_REBANADAS: u32 = 0x0010_0001;
const H265_VARIOS: u32 = 0x0010_0002;
const H265_FILTRO: u32 = 0x0010_0003;
const H264_REBANADAS: u32 = 0x0020_0001;
const H264_VARIOS: u32 = 0x0020_0002;
const H264_CUADRO: u32 = 0x0020_0003;
const H264_FILTRO: u32 = 0x0020_0004;

/// Instrucciones de la plantilla de cabecera de rebanada.
const FIN: u32 = 0;
const COPIAR: u32 = 1;

/// Cómo se numeran las instrucciones de una cabecera H.265.
#[derive(Clone, Copy)]
struct Instrucciones265 {
    copiar: u32,
    primera: u32,
    segmento: u32,
    fin_de_dependiente: u32,
    cuantizador: u32,
}

const DE_VCN: Instrucciones265 = Instrucciones265 {
    copiar: COPIAR,
    primera: 0x0001_0001,
    segmento: 0x0001_0002,
    fin_de_dependiente: 0x0001_0000,
    cuantizador: 0x0001_0003,
};
const DE_UVD: Instrucciones265 = Instrucciones265 { copiar: 2, primera: 3, segmento: 4, fin_de_dependiente: 1, cuantizador: 5 };
const H264_PRIMER_BLOQUE: u32 = 0x0002_0000;
const H264_CUANTIZADOR: u32 = 0x0002_0001;
const PALABRAS_DE_PLANTILLA: usize = 16;
const INSTRUCCIONES: usize = 16;

/// Tipos de cuadro.
const TIPO_P: u32 = 1;
const TIPO_I: u32 = 2;
/// «Ningún cuadro».
const NINGUNO: u32 = 0xffff_ffff;
/// Huecos para imágenes reconstruidas que lleva el paquete del contexto.
const HUECOS: usize = 34;
/// Las imágenes reconstruidas que se guardan: la de ahora y la anterior.
pub const RECONSTRUIDAS: u32 = 2;
/// Cuadros por segundo con que se reparte la tasa: quien pide no los dice.
const CUADROS_POR_SEGUNDO: u32 = 30;

/// Lo que ocupa la respuesta del firmware: el paquete la declara de 16 bytes
/// con datos de 40.
pub const RESPUESTA: usize = 4096;

/// El cuantizador de partida cuando no lo fija quien pide, en H.264 y H.265
/// (de 0 a 51) y en AV1 (de 1 a 255).
pub const CUANTIZADOR: u32 = 26;
pub const CUANTIZADOR_AV1: u32 = 128;
/// Lo que ocupa la tabla de probabilidades de partida de AV1.
pub const PROBABILIDADES_AV1: usize = 81920;
/// Lo que AV1 guarda junto a cada reconstruida (sus probabilidades y el estado
/// de CDEF) y, antes de todas, su contexto intermedio.
const PROBABILIDADES_DE_CUADRO: u64 = 22528;
const CDEF_DE_CUADRO: u64 = 64 * 8 * 3;
const INTERMEDIO_AV1: u64 = 947_200;

/// Cuánto ocupa lo codificado.
#[derive(Clone, Copy)]
pub enum Control {
    Fijo(u32),
    Constante(u32),
    Variable { media: u32, maximo: u32 },
}

impl Control {
    pub fn con_tasa(self) -> bool {
        !matches!(self, Control::Fijo(_))
    }
}

/// Lo que no cambia en una sesión.
pub struct Ajustes {
    pub generacion: Generacion,
    /// H.265; si no, H.264 (cuando no es AV1).
    pub h265: bool,
    pub av1: bool,
    /// El firmware de VCN 4.0.2, 4.0.5 y 4.0.6 pide que se le avise en AV1.
    pub arreglo_av1: bool,
    /// La versión menor de la interfaz del codificador que trae el firmware.
    pub menor: u32,
    pub ancho: u32,
    pub alto: u32,
    pub ancho_codificado: u32,
    pub alto_codificado: u32,
    pub diez: bool,
    pub control: Control,
    pub nivel: u32,
}

impl Ajustes {
    /// La versión de la interfaz que se le declara al firmware.
    fn interfaz(&self) -> u32 {
        let tope = match self.generacion {
            Generacion::Uvd7 | Generacion::V1 => 9,
            Generacion::V2 => 20,
            Generacion::V3 => 30,
            Generacion::V5 => 10,
            _ => 15,
        };
        1 << 16 | self.menor.min(tope)
    }

    fn desde(&self, g: Generacion) -> bool {
        let orden = |g| match g {
            Generacion::Uvd7 => 0,
            Generacion::V1 => 1,
            Generacion::V2 => 2,
            Generacion::V3 => 3,
            Generacion::V5 => 5,
            _ => 4,
        };
        orden(self.generacion) >= orden(g)
    }

    /// Si el firmware entiende la orden ampliada de tasa por cuadro.
    fn tasa_ampliada(&self) -> bool {
        let desde = match self.generacion {
            Generacion::Uvd7 | Generacion::V1 => 15,
            Generacion::V2 => 18,
            Generacion::V3 => 29,
            _ => 1,
        };
        self.menor >= desde
    }

    /// El paso de las imágenes reconstruidas y lo que ocupan su luz y su color.
    fn reconstruida(&self) -> (u32, u64, u64) {
        let paso = self.ancho_codificado.next_multiple_of(256);
        // En H.265 y AV1 las reconstruidas van en bloques de 64 filas.
        let alto = if self.h265 || self.av1 { self.alto_codificado.next_multiple_of(64) } else { self.alto_codificado };
        let luz = (u64::from(paso) * u64::from(alto.max(256))).next_multiple_of(256);
        let color = (luz / 2).next_multiple_of(256);
        let por = if self.diez { 2 } else { 1 };
        (paso, luz * por, color * por)
    }

    fn imagenes(&self) -> u64 {
        let (_, luz, color) = self.reconstruida();
        let antes = if self.av1 { INTERMEDIO_AV1 } else { 0 };
        antes + u64::from(RECONSTRUIDAS) * (luz + color + self.junto_a_la_imagen())
    }

    /// Lo que va detrás de cada reconstruida AV1; desde VCN 5 va con sus
    /// anotaciones.
    fn junto_a_la_imagen(&self) -> u64 {
        if self.av1 && !self.desde(Generacion::V5) { PROBABILIDADES_DE_CUADRO + CDEF_DE_CUADRO } else { 0 }
    }

    /// Lo que anota VCN 5 por cada reconstruida.
    fn anotaciones_por_imagen(&self) -> u64 {
        if self.av1 { ANOTACIONES + PROBABILIDADES_DE_CUADRO + CDEF_DE_CUADRO } else { ANOTACIONES }
    }

    /// Lo que ocupan las imágenes reconstruidas de una sesión; en VCN 5, con
    /// sus anotaciones detrás.
    pub fn referencias(&self) -> u64 {
        let anotaciones =
            if self.desde(Generacion::V5) { u64::from(RECONSTRUIDAS) * self.anotaciones_por_imagen() } else { 0 };
        self.imagenes() + anotaciones
    }

    /// Bloques de la norma que tiene un cuadro: de 16 en H.264 y de 64 en H.265.
    fn bloques(&self) -> u32 {
        let lado = if self.h265 { 64 } else { 16 };
        self.ancho_codificado.div_ceil(lado) * self.alto_codificado.div_ceil(lado)
    }
}

/// Las direcciones de los búferes de una sesión.
#[derive(Clone, Copy)]
pub struct Memoria {
    /// La del firmware (128 KiB).
    pub sesion: u64,
    /// La tabla de probabilidades de AV1; cero en las demás normas.
    pub probabilidades: u64,
    pub referencias: u64,
    pub salida: u64,
    pub largo_salida: u32,
    pub respuesta: u64,
}

/// Lo propio de un cuadro.
pub struct Cuadro {
    pub clave: bool,
    /// Cuadros desde el último con el que se puede empezar.
    pub cuenta: u32,
    /// Cuántos de esos van, para distinguir dos seguidos (H.264).
    pub idr: u32,
    pub luz: u64,
    pub color: u64,
    /// Del origen, en muestras.
    pub paso: u32,
}

struct Ordenes {
    p: Vec<u32>,
    /// Bytes de los paquetes de la tarea.
    total: u32,
    /// Dónde va ese total.
    tarea: usize,
}

fn direccion(d: u64) -> [u32; 2] {
    [(d >> 32) as u32, d as u32]
}

impl Ordenes {
    /// La sesión y la tarea, con las que empieza todo búfer de órdenes.
    fn nuevas(a: &Ajustes, m: &Memoria, numero: u32, con_respuesta: bool) -> Ordenes {
        let mut o = Ordenes { p: Vec::new(), total: 0, tarea: 0 };
        let [alta, baja] = direccion(m.sesion);
        // Hasta VCN 2 se dice que es el codificador; desde VCN 3, relleno.
        let motor = u32::from(!a.desde(Generacion::V3));
        o.paquete(SESION, &[a.interfaz(), alta, baja, motor]);
        o.total = 0;
        o.tarea = o.p.len() + 2;
        o.paquete(TAREA, &[0, numero, u32::from(con_respuesta)]);
        o
    }

    fn paquete(&mut self, id: u32, cuerpo: &[u32]) {
        let bytes = (cuerpo.len() as u32 + 2) * 4;
        self.p.extend([bytes, id]);
        self.p.extend_from_slice(cuerpo);
        self.total = self.total.saturating_add(bytes);
    }

    fn orden(&mut self, id: u32) {
        self.paquete(id, &[]);
    }

    fn cerrar(mut self) -> Vec<u32> {
        if let Some(v) = self.p.get_mut(self.tarea) {
            *v = self.total;
        }
        self.p
    }
}

fn tasa(o: &mut Ordenes, a: &Ajustes) {
    let (media, maximo) = match a.control {
        Control::Fijo(_) => (0, 0),
        Control::Constante(b) => (b, b),
        Control::Variable { media, maximo } => (media, maximo.max(media)),
    };
    let por_cuadro = |v: u32| v / CUADROS_POR_SEGUNDO;
    let fraccion = (u64::from(maximo % CUADROS_POR_SEGUNDO) << 32) / u64::from(CUADROS_POR_SEGUNDO);
    o.paquete(CAPA, &[0]);
    // Con un segundo de colchón.
    o.paquete(
        TASA_DE_CAPA,
        &[media, maximo, CUADROS_POR_SEGUNDO, 1, media, por_cuadro(media), por_cuadro(maximo), fraccion as u32],
    );
}

fn tasa_de_cuadro(o: &mut Ordenes, a: &Ajustes) {
    let qp = match a.control {
        Control::Fijo(q) => q,
        _ if a.av1 => CUANTIZADOR_AV1,
        _ => CUANTIZADOR,
    };
    let (menor, mayor) = if a.av1 { (1, 255) } else { (0, 51) };
    o.paquete(CAPA, &[0]);
    if a.desde(Generacion::V5) {
        // Los campos de la ampliada, con el identificador de siempre.
        o.paquete(TASA_DE_CUADRO, &[qp, qp, qp, 0, 51, 0, 51, 0, 51, 0, 0, 0, 0, 0, 0, 0]);
    } else if a.tasa_ampliada() {
        // Por tipo (I, P, B): cuantizador, sus topes y sin tope de tamaño; sin
        // relleno, saltos ni HRD.
        let mut v = alloc::vec![qp, qp, qp, menor, mayor, menor, mayor, menor, mayor, 0, 0, 0, 0, 0, 0];
        if a.desde(Generacion::V3) {
            v.push(0);
        }
        o.paquete(TASA_DE_CUADRO_AMPLIADA, &v);
    } else {
        o.paquete(TASA_DE_CUADRO, &[qp, menor, mayor, 0, 0, 0, 0]);
    }
}

/// Lo que abre la sesión en el firmware.
pub fn iniciar(a: &Ajustes, m: &Memoria, numero: u32) -> Vec<u32> {
    if a.generacion == Generacion::Uvd7 {
        return uvd::iniciar(a, m, numero);
    }
    let mut o = Ordenes::nuevas(a, m, numero, false);
    o.orden(INICIAR);
    let mut forma = alloc::vec![
        // La norma: 0 H.265, 1 H.264 y 2 AV1.
        if a.av1 { 2 } else { u32::from(!a.h265) },
        a.ancho_codificado,
        a.alto_codificado,
        a.ancho_codificado - a.ancho,
        a.alto_codificado - a.alto,
        // Sin pre-codificación.
        0,
        0,
    ];
    if a.desde(Generacion::V3) {
        // Sin salida por rebanadas.
        forma.push(0);
    }
    // display_remote.
    forma.push(0);
    if a.desde(Generacion::V5) {
        forma.push(0);
    } else if a.desde(Generacion::V4) {
        forma.extend([u32::from(a.av1 && a.arreglo_av1), 0]);
    }
    o.paquete(FORMA, &forma);
    o.paquete(CAPAS, &[1, 1]);
    let metodo = match a.control {
        Control::Fijo(_) => 0,
        Control::Variable { .. } => 2,
        Control::Constante(_) => 3,
    };
    // El colchón empieza lleno (64 de 64).
    o.paquete(TASA_DE_SESION, &[metodo, 64]);
    let latencia = if a.desde(Generacion::V2) { 0x18 } else { 0x22 };
    o.paquete(latencia, &[0]);
    tasa(&mut o, a);
    tasa_de_cuadro(&mut o, a);
    o.orden(INICIAR_TASA);
    o.orden(INICIAR_NIVEL_DE_TASA);
    o.cerrar()
}

/// La cabecera de rebanada como la completa el firmware: tramos que copia tal
/// cual y campos que pone él.
struct Plantilla {
    /// El número de la instrucción de copiar un tramo.
    de_copiar: u32,
    palabras: Vec<u32>,
    pasos: Vec<(u32, u32)>,
    tramo: Escritor,
}

impl Plantilla {
    fn nueva(de_copiar: u32) -> Plantilla {
        Plantilla { de_copiar, palabras: Vec::new(), pasos: Vec::new(), tramo: Escritor::nuevo() }
    }

    /// Cierra el tramo que se venía escribiendo; cada uno empieza palabra.
    fn copiar(&mut self) {
        let tramo = core::mem::take(&mut self.tramo);
        let bits = tramo.largo() as u32;
        for t in tramo.bytes().chunks(4) {
            let mut p = [0u8; 4];
            p[..t.len()].copy_from_slice(t);
            self.palabras.push(u32::from_be_bytes(p));
        }
        self.pasos.push((self.de_copiar, bits));
    }

    fn firmware(&mut self, instruccion: u32) {
        self.pasos.push((instruccion, 0));
    }

    fn terminar(mut self) -> Vec<u32> {
        self.palabras.resize(PALABRAS_DE_PLANTILLA, 0);
        self.pasos.resize(INSTRUCCIONES, (FIN, 0));
        for (i, b) in self.pasos {
            self.palabras.extend([i, b]);
        }
        self.palabras
    }
}

fn cabecera_h264(c: &Cuadro) -> Vec<u32> {
    let mut t = Plantilla::nueva(COPIAR);
    // Tipo de unidad y su importancia: 5 (IDR) o 1.
    t.tramo.bits(8, if c.clave { 0x65 } else { 0x41 });
    t.copiar();
    t.firmware(H264_PRIMER_BLOQUE);
    // slice_type 7 (todo I) o 5 (todo P).
    t.tramo.ue(if c.clave { 7 } else { 5 });
    t.tramo.ue(0);
    t.tramo.bits(BITS_DE_CUENTA, c.cuenta);
    if c.clave {
        t.tramo.ue(c.idr);
        // no_output_of_prior_pics y long_term_reference.
        t.tramo.bits(2, 0);
    } else {
        // Una referencia y el orden de siempre; sin marcado propio.
        t.tramo.bits(3, 0);
        // cabac_init_idc.
        t.tramo.ue(0);
    }
    t.copiar();
    t.firmware(H264_CUANTIZADOR);
    // El filtro, encendido y sin desplazamientos.
    t.tramo.ue(0);
    t.tramo.se(0);
    t.tramo.se(0);
    t.copiar();
    t.terminar()
}

fn cabecera_h265(c: &Cuadro, i: Instrucciones265) -> Vec<u32> {
    let mut t = Plantilla::nueva(i.copiar);
    // IDR_W_RADL (19) o TRAIL_R (1), capa 0 y temporal 0.
    let tipo = if c.clave { 19 } else { 1 };
    t.tramo.bits(16, tipo << 9 | 1);
    t.copiar();
    t.firmware(i.primera);
    if c.clave {
        // no_output_of_prior_pics.
        t.tramo.bit(0);
    }
    t.tramo.ue(0);
    t.copiar();
    t.firmware(i.segmento);
    t.firmware(i.fin_de_dependiente);
    t.tramo.ue(if c.clave { 2 } else { 1 });
    if !c.clave {
        t.tramo.bits(BITS_DE_CUENTA, c.cuenta);
        // El conjunto de referencias del SPS, que es único.
        t.tramo.bit(1);
        // Sin cambiar cuántas referencias; cinco candidatos de fusión.
        t.tramo.bit(0);
        t.tramo.ue(0);
    }
    t.copiar();
    t.firmware(i.cuantizador);
    // slice_loop_filter_across_slices_enabled.
    t.tramo.bit(1);
    t.copiar();
    t.terminar()
}

fn contexto(o: &mut Ordenes, a: &Ajustes, m: &Memoria) {
    let (paso, luz, color) = a.reconstruida();
    let desde_v4 = a.desde(Generacion::V4);
    // El mosaico de las reconstruidas, que solo lee el codificador.
    let mosaico = match a.generacion {
        Generacion::Uvd7 | Generacion::V1 => 0,
        Generacion::V2 | Generacion::V3 if a.diez => 0x1000_0001,
        Generacion::V2 | Generacion::V3 => 1,
        _ if a.diez => 0x1000_0000,
        _ => 2,
    };
    let [alta, baja] = direccion(m.referencias);
    let mut v = alloc::vec![alta, baja, mosaico, paso, paso, RECONSTRUIDAS];
    let por_imagen = if desde_v4 { 4 } else { 2 };
    let primera = v.len();
    v.resize(primera + HUECOS * por_imagen, 0);
    // En AV1 el contexto intermedio va primero, en el desplazamiento cero que
    // ya dice la última palabra.
    let (antes, junto) = (if a.av1 { INTERMEDIO_AV1 } else { 0 }, a.junto_a_la_imagen());
    for i in 0..RECONSTRUIDAS as usize {
        let desde = antes + i as u64 * (luz + color + junto);
        v[primera + i * por_imagen] = desde as u32;
        v[primera + i * por_imagen + 1] = (desde + luz) as u32;
        if a.av1 {
            v[primera + i * por_imagen + 2] = (desde + luz + color) as u32;
            v[primera + i * por_imagen + 3] = (desde + luz + color + PROBABILIDADES_DE_CUADRO) as u32;
        }
    }
    // Lo de la pre-codificación va en cero, con la forma de cada generación.
    let ceros = match a.generacion {
        // Pasos, imágenes, imagen de entrada y mapa de centros.
        Generacion::Uvd7 | Generacion::V1 => 2 + HUECOS * 2 + 2 + 1,
        // Lo mismo y la entrada en RGB.
        Generacion::V2 => 2 + HUECOS * 2 + 2 + 1 + 3,
        // Colocalizados, pasos, imágenes, RGB, mapa y dos de relleno.
        Generacion::V3 => 1 + 2 + HUECOS * 2 + 3 + 1 + 2,
        // Pasos, imágenes, RGB, mapa y colocalizados.
        _ => 2 + HUECOS * 4 + 3 + 1 + 1,
    };
    v.resize(v.len() + ceros, 0);
    let id = if a.desde(Generacion::V2) { 0x11 } else { 0xd };
    o.paquete(id, &v);
}

/// El contexto de VCN 5: cada reconstruida dice dónde está su búfer, sus pasos
/// y sus anotaciones; los desplazamientos de luz y color van en otro paquete.
/// Los huecos sin usar apuntan al principio de los búferes.
fn contexto5(o: &mut Ordenes, a: &Ajustes, m: &Memoria) {
    let (paso, luz, color) = a.reconstruida();
    let [alta, baja] = direccion(m.referencias);
    let anotaciones = m.referencias + a.imagenes();
    let mut v = alloc::vec![alta, baja, RECONSTRUIDAS];
    // Las de la pre-codificación, que no se usa, van igual que un hueco.
    for i in 0..(HUECOS * 2) as u64 {
        let usada = i < u64::from(RECONSTRUIDAS);
        let [na, nb] = direccion(anotaciones + if usada { i * a.anotaciones_por_imagen() } else { 0 });
        // Lo propio de la norma dentro de las anotaciones: en H.264 los
        // colocalizados (no hay, sin cuadros B) y en AV1 dónde van sus
        // probabilidades y su CDEF.
        let (uno, otro) = match (usada, a.av1, a.h265) {
            (true, true, _) => (ANOTACIONES as u32, (ANOTACIONES + PROBABILIDADES_DE_CUADRO) as u32),
            (true, false, false) => (NINGUNO, 0),
            _ => (0, 0),
        };
        v.extend([alta, baja, paso, alta, baja, paso / 2, alta, baja, 0, BALDOSAS5, na, nb, uno, otro, 0]);
    }
    // Pasos de la pre-codificación, su entrada en RGB y lo de AV1.
    v.resize(v.len() + 6, 0);
    o.paquete(0x11, &v);

    let mut d = alloc::vec![0; HUECOS * 3 * 2];
    let antes = if a.av1 { INTERMEDIO_AV1 } else { 0 };
    for i in 0..RECONSTRUIDAS as usize {
        let desde = antes + i as u64 * (luz + color);
        d[i * 3] = desde as u32;
        d[i * 3 + 1] = (desde + luz) as u32;
    }
    o.paquete(DESPLAZAMIENTOS, &d);
}

/// Las órdenes de un cuadro.
pub fn codificar(a: &Ajustes, m: &Memoria, c: &Cuadro, numero: u32) -> Vec<u32> {
    if a.generacion == Generacion::Uvd7 {
        return uvd::codificar(a, m, c, numero);
    }
    if a.av1 {
        return av1::codificar(a, m, c, numero);
    }
    let v2 = a.desde(Generacion::V2);
    let v3 = a.desde(Generacion::V3);
    let v5 = a.desde(Generacion::V5);
    // La imagen que se escribe y la que se lee se turnan.
    let ahora = c.cuenta % RECONSTRUIDAS;
    let antes = if c.clave { NINGUNO } else { (c.cuenta + RECONSTRUIDAS - 1) % RECONSTRUIDAS };
    let tipo = if c.clave { TIPO_I } else { TIPO_P };

    let mut o = Ordenes::nuevas(a, m, numero, true);
    let bloques = a.bloques();
    let rebanadas = |o: &mut Ordenes| {
        if a.h265 {
            o.paquete(H265_REBANADAS, &[0, bloques, bloques]);
        } else {
            o.paquete(H264_REBANADAS, &[0, bloques]);
        }
    };
    rebanadas(&mut o);
    o.paquete(CAPA, &[0]);
    // Sin VBAQ, detección de escenas ni doble pasada.
    o.paquete(CALIDAD, if v2 { &[0, 0, 0, 0, 0] } else { &[0, 0, 0, 0] });
    rebanadas(&mut o);

    if a.h265 {
        // CB mínimo 8, sin AMP, suavizado fuerte, sin predicción restringida,
        // cabac_init 0 y medios y cuartos de píxel.
        let mut v = alloc::vec![0, 1, 1, 0, 0, 1, 1];
        if v3 {
            // Sin saltar la transformada.
            v.push(1);
        }
        if v5 {
            v.push(0);
        }
        if v2 {
            v.push(u32::from(a.control.con_tasa()));
        }
        o.paquete(H265_VARIOS, &v);
        let mut v = alloc::vec![1, 0, 0, 0, 0, 0];
        if v2 {
            // Sin SAO.
            v.push(1);
        }
        o.paquete(H265_FILTRO, &v);
    } else {
        // Sin predicción restringida, CABAC, medios y cuartos de píxel, Main.
        let mut v = alloc::vec![0, 1, 0, 1, 1, 77, a.nivel];
        if v5 {
            // Sin la transformada de 8×8, que Main no tiene.
            v.insert(3, 0);
        }
        if v3 {
            // Sin cuadros B ni predicción ponderada.
            v.extend([0, 0]);
        }
        o.paquete(H264_VARIOS, &v);
        o.paquete(H264_FILTRO, &[0, 0, 0, 0, 0]);
    }

    let cabecera = if a.h265 { cabecera_h265(c, DE_VCN) } else { cabecera_h264(c) };
    o.paquete(if v2 { 0xb } else { 0xa }, &cabecera);

    let ([la, lb], [ca, cb]) = (direccion(c.luz), direccion(c.color));
    // Origen lineal, con el mismo paso en la luz y el color.
    if v5 {
        // La referencia la dice lo propio de la norma.
        o.paquete(0xf, &[tipo, m.largo_salida, la, lb, ca, cb, c.paso, c.paso, 0, ahora]);
    } else {
        o.paquete(if v2 { 0xf } else { 0xb }, &[tipo, m.largo_salida, la, lb, ca, cb, c.paso, c.paso, 0, antes, ahora]);
    }

    let referencias = u32::from(!c.clave);
    if a.h265 {
        if v5 {
            // La lista de la referencia (15), cuántas hay y cuál se usa.
            let mut v = [0u32; 17];
            v[0] = antes;
            v[15] = referencias;
            o.paquete(H265_CUADRO5, &v);
        }
    } else if v5 {
        // Cuadro progresivo, su orden, que sirve de referencia y no es larga;
        // las dos listas de 32 y los dos huecos de la memoria de referencias.
        let mut v = [0u32; 5 + 33 + 33 + 4];
        v[1] = c.cuenta.wrapping_mul(2);
        v[2] = 1;
        if !c.clave {
            v[5] = antes;
        }
        v[5 + 32] = referencias;
        v[5 + 33 + 33 + 1] = if c.clave { NINGUNO } else { 0 };
        v[5 + 33 + 33 + 3] = NINGUNO;
        o.paquete(H264_CUADRO, &v);
    } else {
        if v3 {
            // Cuadro progresivo; de la referencia, su tipo y su orden, y sin
            // más referencias.
            let (tipo_antes, orden_antes) =
                if c.clave { (0, 0) } else { (if c.cuenta == 1 { TIPO_I } else { TIPO_P }, c.cuenta.wrapping_sub(1).wrapping_mul(2)) };
            let v = [
                0,
                c.cuenta.wrapping_mul(2),
                0,
                tipo_antes,
                0,
                0,
                orden_antes,
                NINGUNO,
                0,
                0,
                0,
                0,
                NINGUNO,
                0,
                0,
                0,
                0,
                // Sirve de referencia.
                1,
            ];
            o.paquete(H264_CUADRO, &v);
        } else {
            o.paquete(H264_CUADRO, &[0, 0, 0, NINGUNO]);
        }
    }

    if v5 {
        contexto5(&mut o, a, m);
    } else {
        contexto(&mut o, a, m);
    }
    let [sa, sb] = direccion(m.salida);
    o.paquete(if v2 { 0x12 } else { 0xe }, &[0, sa, sb, m.largo_salida, 0]);
    let [ra, rb] = direccion(m.respuesta);
    o.paquete(if v2 { 0x15 } else { 0x10 }, &[0, ra, rb, 16, 40]);
    if v5 {
        let [na, nb] = direccion(m.referencias + a.imagenes());
        o.paquete(DATOS_POR_IMAGEN, &[na, nb, 0]);
    }
    // Sin refresco por partes ni mapa de cuantizadores.
    o.paquete(if v2 { 0x10 } else { 0xc }, &[0, 0, 0]);
    o.paquete(if v2 { 0x14 } else { 0x21 }, &[0, 0, 0, 0]);
    if v2 {
        let profundidad = u32::from(a.diez);
        // BT.709 de rango reducido, YUV 4:2:0, NV12 (0) o P010 (1).
        o.paquete(0xc, &[0, 0, 1, 0, 0, profundidad, profundidad]);
        if v5 {
            o.paquete(0xd, &[0, 1, 0, 0, profundidad]);
        } else {
            o.paquete(0xd, &[0, 1, 0, profundidad]);
        }
    }
    o.orden(MODO_RAPIDO);
    o.orden(CODIFICAR);
    o.cerrar()
}

/// Lo que cierra la sesión.
pub fn cerrar(a: &Ajustes, m: &Memoria, numero: u32) -> Vec<u32> {
    if a.generacion == Generacion::Uvd7 {
        return uvd::cerrar(a, m, numero);
    }
    let mut o = Ordenes::nuevas(a, m, numero, false);
    o.orden(CERRAR);
    o.cerrar()
}

/// El codificador H.265 de UVD 7, en su anillo aparte.
mod uvd {
    use alloc::vec::Vec;

    use super::*;

    const SESION: u32 = 0x1;
    const TAREA: u32 = 0x2;
    const FORMA: u32 = 0x3;
    const CAPAS: u32 = 0x4;
    const CAPA: u32 = 0x5;
    const REBANADAS: u32 = 0x6;
    const VARIOS: u32 = 0x7;
    const TASA_DE_SESION: u32 = 0x8;
    const TASA_DE_CAPA: u32 = 0x9;
    const TASA_DE_CUADRO: u32 = 0xa;
    const CABECERA: u32 = 0xb;
    const PARAMETROS: u32 = 0xc;
    const CALIDAD: u32 = 0xd;
    const FILTRO: u32 = 0xe;
    const REFRESCO: u32 = 0xf;
    const CONTEXTO: u32 = 0x10;
    const SALIDA: u32 = 0x11;
    const RETORNO: u32 = 0x12;
    const INICIAR: u32 = 0x0800_0001;
    const CERRAR: u32 = 0x0800_0002;
    const CODIFICAR: u32 = 0x0800_0003;
    const INICIAR_TASA: u32 = 0x0800_0004;
    const INICIAR_NIVEL_DE_TASA: u32 = 0x0800_0005;
    const MODO_RAPIDO: u32 = 0x0800_0006;
    /// La interfaz 1.1.
    const INTERFAZ: u32 = 1 << 16 | 1;

    fn nuevas(m: &Memoria, numero: u32, con_respuesta: bool) -> Ordenes {
        let mut o = Ordenes { p: Vec::new(), total: 0, tarea: 0 };
        let [alta, baja] = direccion(m.sesion);
        o.paquete(SESION, &[0, INTERFAZ, alta, baja]);
        o.total = 0;
        o.tarea = o.p.len() + 2;
        o.paquete(TAREA, &[0, numero, u32::from(con_respuesta)]);
        o
    }

    fn tasa_de_cuadro(o: &mut Ordenes, a: &Ajustes) {
        let qp = match a.control {
            Control::Fijo(q) => q,
            _ => CUANTIZADOR,
        };
        o.paquete(CAPA, &[0]);
        o.paquete(TASA_DE_CUADRO, &[qp, 0, 51, 0, 0, 0, 0]);
    }

    pub(super) fn iniciar(a: &Ajustes, m: &Memoria, numero: u32) -> Vec<u32> {
        let mut o = nuevas(m, numero, false);
        o.orden(INICIAR);
        o.paquete(
            FORMA,
            &[a.ancho_codificado, a.alto_codificado, a.ancho_codificado - a.ancho, a.alto_codificado - a.alto, 0, 0],
        );
        let bloques = a.bloques();
        o.paquete(REBANADAS, &[0, bloques, bloques]);
        o.paquete(VARIOS, &[0, 1, 1, 0, 0, 1, 1]);
        o.paquete(FILTRO, &[1, 0, 0, 0, 0, 0]);
        o.paquete(CAPAS, &[1, 1]);
        let (media, maximo, metodo) = match a.control {
            Control::Fijo(_) => (0, 0, 0),
            Control::Variable { media, maximo } => (media, maximo.max(media), 2),
            Control::Constante(b) => (b, b, 3),
        };
        o.paquete(TASA_DE_SESION, &[metodo, 64]);
        o.paquete(CALIDAD, &[0, 0, 0]);
        let fraccion = (u64::from(maximo % CUADROS_POR_SEGUNDO) << 32) / u64::from(CUADROS_POR_SEGUNDO);
        o.paquete(CAPA, &[0]);
        o.paquete(
            TASA_DE_CAPA,
            &[
                media,
                maximo,
                CUADROS_POR_SEGUNDO,
                1,
                media,
                media / CUADROS_POR_SEGUNDO,
                maximo / CUADROS_POR_SEGUNDO,
                fraccion as u32,
            ],
        );
        tasa_de_cuadro(&mut o, a);
        o.orden(INICIAR_TASA);
        o.orden(INICIAR_NIVEL_DE_TASA);
        o.cerrar()
    }

    pub(super) fn codificar(a: &Ajustes, m: &Memoria, c: &Cuadro, numero: u32) -> Vec<u32> {
        let ahora = c.cuenta % RECONSTRUIDAS;
        let antes = if c.clave { NINGUNO } else { (c.cuenta + RECONSTRUIDAS - 1) % RECONSTRUIDAS };
        let tipo = if c.clave { TIPO_I } else { TIPO_P };
        let mut o = nuevas(m, numero, true);
        o.paquete(CAPA, &[0]);
        o.paquete(CABECERA, &cabecera_h265(c, DE_UVD));
        let ([la, lb], [ca, cb]) = (direccion(c.luz), direccion(c.color));
        o.paquete(PARAMETROS, &[tipo, m.largo_salida, la, lb, ca, cb, c.paso, c.paso, 0, 0, antes, ahora]);

        let (paso, luz, color) = a.reconstruida();
        let [alta, baja] = direccion(m.referencias);
        let mut v = alloc::vec![alta, baja, 0, 0, paso, paso, RECONSTRUIDAS];
        let primera = v.len();
        v.resize(primera + HUECOS * 2, 0);
        for i in 0..RECONSTRUIDAS as usize {
            let desde = i as u64 * (luz + color);
            v[primera + i * 2] = desde as u32;
            v[primera + i * 2 + 1] = (desde + luz) as u32;
        }
        // Lo de la pre-codificación: pasos, imágenes e imagen de entrada.
        v.resize(v.len() + 2 + HUECOS * 2 + 2, 0);
        o.paquete(CONTEXTO, &v);
        let [sa, sb] = direccion(m.salida);
        o.paquete(SALIDA, &[0, sa, sb, m.largo_salida, 0]);
        let [ra, rb] = direccion(m.respuesta);
        o.paquete(RETORNO, &[0, ra, rb, 16, 40]);
        // Sin refresco por partes; su región cuenta uno más con el filtro.
        o.paquete(REFRESCO, &[0, 0, 1]);
        o.orden(MODO_RAPIDO);
        o.orden(CODIFICAR);
        o.cerrar()
    }

    pub(super) fn cerrar(_a: &Ajustes, m: &Memoria, numero: u32) -> Vec<u32> {
        let mut o = nuevas(m, numero, false);
        o.orden(CERRAR);
        o.cerrar()
    }
}
