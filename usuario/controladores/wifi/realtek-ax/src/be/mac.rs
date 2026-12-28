//! La preparación entera del MAC de los 802.11be, con el firmware ya en
//! marcha: la banda base y la radio, los dos MAC (el chip reparte sus dos
//! bandas entre dos motores aunque se use un solo enlace), la memoria de
//! paquetes, el control de flujo, el cifrado, los avisos de error y los
//! informes de envío.

use controlador::buses::usb::Velocidad;
use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Regs, Via};

use crate::transporte::Bus;

/// Los registros del segundo MAC están a esta distancia de los del primero.
pub const SEGUNDA_BANDA: u32 = 0x4000;

/// Filtro de recepción: la red propia, difusión y multidifusión, las
/// peticiones de medida y las balizas; y todos los identificadores de usuario.
pub const FILTRO: u32 = 0x0f00_40be;

/// (registro, bits a quitar, bits a poner) de los avisos de error.
const AVISOS_MEMORIA: [(u32, u32, u32); 24] = [
    (0x8874, 0xff57_ffff, 0xcc13_e579),
    (0x8878, 0x7d7b_ff7d, 0x3479_387d),
    (0x8870, 0xffff_dfdf, 0x3f00_0000),
    (0x9a20, 0x0000_0003, 0x0000_0003),
    (0xa3f0, 0x0000_0007, 0x0000_0007),
    (0xa128, 0xe000_0000, 0xe000_0000),
    (0x9bf4, 0x0000_0001, 0x0000_0000),
    (0x9cf4, 0x0000_0002, 0x0000_0000),
    (0x9d2c, 0x0000_001f, 0x0000_001f),
    (0x9888, 0x0000_1111, 0x0000_1111),
    (0x8c38, 0x3fff_3fff, 0x3fff_3fff),
    (0x8cc0, 0x0000_0100, 0x0000_0100),
    (0x9038, 0x3fff_3fff, 0x3fff_3fff),
    (0x90c0, 0x0700_0000, 0x0700_0000),
    (0x9430, 0x0000_3337, 0x0000_3327),
    (0x9f78, 0x0303_0f03, 0x0003_0f03),
    (0x9fb8, 0x0303_0f03, 0x0003_0f03),
    (0x9608, 0x0000_0003, 0x0000_0001),
    (0x9628, 0x0000_0003, 0x0000_0003),
    (0x9638, 0x0000_0001, 0x0000_0001),
    (0x9668, 0x0000_0001, 0x0000_0001),
    (0x9688, 0x0000_0f0f, 0x0000_0000),
    (0xa218, 0x0000_0001, 0x0000_0001),
    (0xb0b8, 0x0000_00fb, 0x0000_00fb),
];
const AVISOS_MAC: [(u32, u32, u32); 12] = [
    (0x1_1884, 0x0001_ff7b, 0x0001_987b),
    (0x1_0c04, 0x7fff_fe00, 0x7fff_fe00),
    (0x1_0c70, 0xffff_c000, 0xffff_c000),
    (0x1_0c88, 0x3fc3_fc00, 0x3fc3_fc00),
    (0x1_08c8, 0x7fc0_7f00, 0x0800_0000),
    (0x1_08c0, 0x8000_0003, 0x8000_0003),
    (0x1_08b8, 0x0000_0001, 0x0000_0000),
    (0x1_03e8, 0x0000_0001, 0x0000_0001),
    (0x1_28e0, 0x0000_0001, 0x0000_0001),
    (0x1_10bc, 0x0000_03ff, 0x0000_03ff),
    (0x1_14f8, 0x0000_03ff, 0x0000_0340),
    (0x1_10f8, 0x0000_003f, 0x0000_0000),
];

/// Cómo se reparten la memoria de paquetes y el control de flujo según por dónde
/// está el equipo, con las dos bandas en marcha.
struct Reparto {
    /// Páginas de 64 bytes del envío: enlazadas.
    envio: u32,
    /// Tamaño de página de la recepción (1: 128 bytes; 2: 256) y dónde empieza,
    /// en trozos de 8 KB.
    pagina: u32,
    arranque: u32,
    /// Páginas enlazadas de recepción; detrás van las reservadas.
    recepcion: u32,
    /// Cuotas de la memoria de envío: la del equipo, la del procesador, la del
    /// procesador de datos, la de entrada y la de entrada y salida del
    /// procesador (mínimo y máximo).
    cuotas_envio: [u32; 5],
    /// Las de la de recepción: mínimo y máximo.
    cuotas_recepcion: [(u32, u32); 13],
    /// De cada canal de envío: páginas propias y tope. Los canales 4 a 7, 10 y
    /// 11 son los del segundo grupo, si `grupos` tiene dos.
    canales: [(u32, u32); 12],
    grupos: (u32, u32),
    publicas: u32,
    reserva: u32,
    /// Páginas pedidas por delante (cola de datos y de órdenes), y por los
    /// envíos agregados.
    adelanto: u32,
    adelanto_agregados: u32,
    /// Modo del control de flujo y sus condiciones de cola llena.
    control: u32,
    /// Páginas reservadas para la información de las tramas, y para la de canal
    /// de cada banda.
    informacion: u32,
    canal_medido: (u32, u32),
}

const PCIE: Reparto = Reparto {
    envio: 3328,
    pagina: 1,
    arranque: 26,
    recepcion: PAGINAS_PLE,
    cuotas_envio: [3302, 6, 0, 0, 20],
    cuotas_recepcion: [
        (320, 320),
        (320, 320),
        (32, 32),
        (16, 16),
        (13, 1316),
        (13, 1316),
        (292, 1595),
        (292, 1595),
        (64, 1367),
        (18, 1321),
        (1, 1),
        (4, 1307),
        (0, 0),
    ],
    canales: [(2, 1641); 12],
    grupos: (1651, 1651),
    publicas: 3302,
    reserva: 0,
    adelanto: 2 | 32 << 16,
    adelanto_agregados: 0,
    control: 0,
    informacion: 2,
    canal_medido: (107, 107),
};

/// USB 3: un solo sentido de control (sin lista de direcciones) y páginas de
/// recepción de 256 bytes.
const USB3: Reparto = Reparto {
    envio: 864,
    pagina: 2,
    arranque: 7,
    recepcion: 1963,
    cuotas_envio: [838, 6, 0, 0, 20],
    cuotas_recepcion: [
        (1638, 1638),
        (0, 0),
        (16, 16),
        (24, 24),
        (7, 35),
        (14, 42),
        (99, 127),
        (99, 127),
        (24, 52),
        (9, 9),
        (1, 1),
        (4, 32),
        (0, 0),
    ],
    canales: [
        (54, 311),
        (0, 0),
        (54, 311),
        (0, 0),
        (54, 311),
        (0, 0),
        (54, 311),
        (0, 0),
        (54, 311),
        (0, 0),
        (54, 311),
        (0, 0),
    ],
    grupos: (419, 419),
    publicas: 838,
    reserva: 0,
    adelanto: 18 | 32 << 16,
    adelanto_agregados: 148 | 148 << 16,
    control: 1 << 1 | 1 << 4 | 1 << 6 | 1 << 8 | 1 << 10,
    informacion: 1,
    canal_medido: (56, 28),
};

const USB2: Reparto = Reparto {
    envio: 634,
    pagina: 2,
    arranque: 5,
    recepcion: 2027,
    cuotas_envio: [608, 6, 0, 0, 20],
    cuotas_recepcion: [
        (939, 939),
        (0, 0),
        (16, 16),
        (24, 24),
        (7, 882),
        (14, 889),
        (57, 932),
        (57, 932),
        (24, 899),
        (9, 9),
        (1, 1),
        (4, 879),
        (0, 0),
    ],
    canales: [
        (24, 196),
        (0, 0),
        (54, 226),
        (0, 0),
        (54, 196),
        (0, 0),
        (54, 196),
        (0, 0),
        (54, 226),
        (0, 0),
        (54, 196),
        (0, 0),
    ],
    grupos: (304, 304),
    publicas: 608,
    reserva: 96,
    adelanto: 8 | 32 << 16,
    adelanto_agregados: 148 | 148 << 16,
    control: 1 << 1 | 1 << 4 | 1 << 8 | 1 << 10,
    informacion: 1,
    canal_medido: (56, 28),
};

/// El reparto que toca. Por USB, con menos de 5 Gb/s va el de USB 2.
fn reparto(r: &Regs<Bus>) -> &'static Reparto {
    match r.bus.velocidad() {
        None => &PCIE,
        Some(v) if v >= Velocidad::Super => &USB3,
        Some(_) => &USB2,
    }
}

/// Páginas enlazadas de recepción por PCIe.
const PAGINAS_PLE: u32 = 2688;

fn esperar(r: &mut Regs<Bus>, que: &str, plazo_us: u64, d: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    r.esperar32(que, plazo_us, d, mascara, valor)
}

/// Enciende la banda base y la radio.
pub fn activar_banda_base(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    r.poner8(0x0084, 0x03);
    r.e32(0x842c, 0x7ff9_7ff9);
    r.comprobar("encender la banda base")
}

pub(crate) fn encender_mac(r: &mut Regs<Bus>, banda: u32) {
    // La alimentación del MAC, su aislamiento y su reinicio.
    let (alimentacion, aislamiento, activo) =
        if banda == 0 { (0x1f00_0000, 1 << 24, 1 << 16) } else { (0x0000_001f, 1 << 25, 1 << 17) };
    r.poner32(0x0024, alimentacion);
    r.quitar32(0x0084, aislamiento);
    r.poner32(0x0084, activo);
    let base = banda * SEGUNDA_BANDA;
    r.poner32(0x1_0004 + base, 0x4000_01ff);
    r.poner32(0x1_0000 + base, 0xf000_01ff);
}

fn cuotas(r: &mut Regs<Bus>, m: &Reparto) {
    for (i, v) in (0u32..).zip(m.cuotas_envio) {
        r.e32(0x8c40 + 4 * i, v | v << 16);
    }
    for (i, (min, max)) in (0u32..).zip(m.cuotas_recepcion) {
        r.e32(0x9040 + 4 * i, min | max << 16);
    }
}

/// El reparto definitivo de la memoria de paquetes.
fn memoria(r: &mut Regs<Bus>, m: &Reparto) -> Result<(), Fallo> {
    const DLE: u32 = 1 << 26 | 1 << 23;
    r.quitar32(0x8400, DLE);
    r.poner32(0x8404, DLE);
    // Páginas de 64 bytes para el envío, todas enlazadas.
    let v = r.l32(0x8c08);
    r.e32(0x8c08, (v & !(0x3 | 0x7f00 | 0x1fff_0000)) | m.envio << 16);
    let v = r.l32(0x9008);
    r.e32(0x9008, (v & !(0x3 | 0x7f00 | 0x1fff_0000)) | m.pagina | m.arranque << 8 | m.recepcion << 16);
    cuotas(r, m);
    r.poner32(0x8400, DLE);
    esperar(r, "preparar la memoria de paquetes (WDE)", 2_000, 0x8d00, 0x3, 0x3)?;
    esperar(r, "preparar la memoria de paquetes (PLE)", 2_000, 0x9100, 0x3, 0x3)
}

/// Lo que cada MAC pide por adelantado a la memoria de envío.
fn precarga(r: &mut Regs<Bus>, banda: u32) {
    let (cfg0, cfg1, propias, sitio) =
        if banda == 0 { (0x9f48, 0x9f4c, 8, 10 * 52) } else { (0x9f88, 0x9f8c, 2, 4 * 52) };
    let v = r.l32(cfg1);
    r.e32(cfg1, (v & !0x0fff) | 1 << 8 | 0xff);
    let v = r.l32(cfg0);
    r.e32(cfg0, (v & !(0x1f | 0x1f00 | 0x03ff_0000)) | propias | 2 << 8 | sitio << 16 | 1 << 31);
}

/// El control de flujo con el equipo: doce canales de dos grupos.
fn control_de_flujo(r: &mut Regs<Bus>, m: &Reparto) {
    r.quitar32(0xb700, 0x9);
    for (canal, (propias, tope)) in (0u32..).zip(m.canales) {
        // Los canales 4 a 7, 10 y 11 son los del segundo grupo.
        let grupo = u32::from(matches!(canal, 4..=7 | 10 | 11));
        r.e32(0xb718 + 4 * canal, propias | tope << 16 | grupo << 31);
    }
    r.e32(0xb790, m.grupos.0 | m.grupos.1 << 16);
    r.e32(0xb7a8, m.reserva);
    r.e32(0xb704, m.adelanto);
    r.e32(0xb794, m.publicas);
    r.e32(0xb7a4, m.adelanto_agregados);
    let v = r.l32(0xb700);
    r.e32(0xb700, (v & !(0x6 | 0x30 | 0xc0 | 0x300 | 0xc00)) | m.control);
    r.poner32(0xb700, 0x9);
    espera::pausa_us(10);
}

/// El planificador de estaciones, el proceso de las tramas y el cifrado.
/// `paginas` son las enlazadas de recepción: detrás guarda el chip la
/// información de cada trama.
pub(crate) fn motores(r: &mut Regs<Bus>, paginas: u32) -> Result<(), Fallo> {
    r.poner8(0xa310, 1);
    esperar(r, "arrancar el planificador de estaciones", 2_000, 0xa310, 1 << 31, 1 << 31)?;
    r.poner32(0xa310, 1 << 29);
    r.quitar32(0xa310, 1 << 28 | 1 << 9);

    // Las tramas con su FCS, sin cortar las agregadas, con la secuencia y la
    // política de acuse del chip.
    r.poner32(0x9c00, 1);
    r.e32(0x9c94, 0x010e_05f0 | 1 << 29);
    let v = r.l32(0x9b00);
    r.e32(0x9b00, (v | 0x7) & !0x10);
    r.e32(0x9cc0, 0x8);
    let v = r.l32(0x8938);
    r.e32(0x8938, (v & !0xff) | 0x55);

    // Cifrar y descifrar en el chip, también difusión y gestión.
    r.poner32(0x9d00, 0x0f3f);
    r.poner32(0x9d04, 0x3);

    // Dónde guarda la información de cada trama que envía.
    let v = r.l32(0x9f10);
    r.e32(0x9f10, (v & !(0x0fff_0000 | 0x3f)) | paginas << 16 | 0x12 | 1 << 31);

    // Las tablas de varios enlaces.
    let v = r.l32(0xa114) | 1 << 23;
    r.e32(0xa114, v);
    r.e32(0xa114, v & !(1 << 23));
    esperar(r, "preparar las tablas de enlaces", 1_000, 0xa114, 1 << 31, 1 << 31)?;
    r.poner32(0xe010, 1);
    r.comprobar("preparar los motores del MAC")
}

/// Lo que no es igual en los dos chips al preparar cada MAC.
pub(crate) struct Ajustes {
    /// El 8922D no toca los plazos de envío del 8922A, ni su límite de
    /// subcanal, ni el segundo umbral de protección.
    pub a: bool,
    /// Lo más que dura un agregado.
    pub duracion_agregado: u32,
    /// (primera página, páginas) de la información de canal de este MAC.
    pub canal_medido: (u32, u32),
}

fn ajustes_8922a(banda: u32, m: &Reparto) -> Ajustes {
    let (de_la_primera, de_la_segunda) = m.canal_medido;
    let base = m.recepcion + m.informacion;
    let canal_medido = if banda == 0 {
        (base, de_la_primera + 1)
    } else {
        (base + de_la_primera, de_la_segunda + 1)
    };
    Ajustes { a: true, duracion_agregado: 0x9e, canal_medido }
}

/// Uno de los dos MAC: planificador, direcciones, filtros, esperas y
/// respuestas.
pub(crate) fn preparar_mac(r: &mut Regs<Bus>, banda: u32, corte: u8, ajustes: &Ajustes) -> Result<(), Fallo> {
    let base = banda * SEGUNDA_BANDA;
    let d = |registro: u32| registro + base;

    // Planificador: qué hay que ver libre antes de transmitir.
    r.poner32(d(0x1_037c), 1 << 18);
    r.e32(d(0x1_03c4), 0xf00f);
    r.e32(d(0x1_03b4), 0x100a);
    r.e32(d(0x1_03ac), 0x3008);
    r.quitar32(d(0x1_0340), 1 << 5);
    r.poner_campo32(d(0x1_0338), 0x1f, 0x18);
    r.poner_campo32(d(0x1_034c), 0x1f00, 0x18);
    r.poner_campo32(d(0x1_0324), 0xff00_0000, 0x32);
    r.poner_campo32(d(0x1_0324), 0x00ff_0000, 0x19);

    // La memoria de direcciones, que solo se borra desde el primer MAC.
    r.poner_campo32(d(0x1_1434), 0x00ff_0000, 0x7f);
    r.poner32(d(0x1_1434), if banda == 0 { 0x101 } else { 0x1 });
    esperar(r, "borrar la memoria de direcciones", 2_000, d(0x1_1434), 1 << 8, 0)?;

    // Filtros: gestión, control y datos al equipo.
    r.e32(d(0x1_1428), 0xffff);
    r.e32(d(0x1_1424), 0xffff);
    r.e32(d(0x1_142c), 0xffff);
    r.e32(d(0x1_1420), FILTRO);
    r.e16(d(0x1_1404), 0x7f);

    // Reserva del canal.
    let v = r.l32(d(0x1_1080));
    r.e32(d(0x1_1080), (v & !(1 << 17 | 0xff00)) | 1 << 16 | 1 << 26 | 0xc4 << 8);
    r.quitar32(d(0x1_0820), 1 << 26);
    r.poner32(d(0x1_1004), 1 << 16);

    // Reutilización espacial apagada.
    r.quitar8(d(0x1_144a), 0x3);
    r.poner8(d(0x1_144b), 0x1);

    // Envío.
    r.quitar32(d(0x1_080c), 1 << 3);
    if ajustes.a {
        r.poner_campo32(d(0x1_0e2c), 0x1f00_0000, 0x12);
        r.poner_campo32(d(0x1_0e2c), 0x001f_0000, 0xe);
    }

    // Protocolo: sin bucle interno, tiempos entre tramas y respuestas.
    let v = r.l32(d(0x1_1020));
    r.e32(d(0x1_1020), (v & !(0x0001_ff00 | 1)) | 0x28 << 8);
    r.poner32(d(0x1_0000), 1 << 5);
    let v = r.l32(d(0x1_1004));
    r.e32(d(0x1_1004), (v & !0xffff) | 0x0a | 0x11 << 8);
    for registro in [0x1_1200, 0x1_1204, 0x1_1208] {
        r.quitar32(d(registro), 0x2);
    }
    r.poner32(d(0x1_10b0), 1 << 20);
    let v = r.l32(d(0x1_1008));
    r.e32(d(0x1_1008), v & 0x1f30_0fff);
    r.quitar32(d(0x1_1008), 1 << 12);
    r.quitar32(d(0x1_0090), !0x1fcf);
    // El primer corte limita el subcanal de las respuestas.
    if ajustes.a && corte == 0 {
        r.poner_campo32(d(0x1_0090), 0xc0, 1);
    }

    // Recepción.
    if banda == 0 {
        r.poner_campo32(0x1_143c, 0x3, 2);
        esperar(r, "borrar la memoria de confirmaciones", 1_000, 0x1_143c, 0x3, 0)?;
    }
    let v = r.l16(d(0x1_1402));
    r.e16(d(0x1_1402), (v & !0xfff0) | 0x0f << 4 | 0x20 << 8 | 0x2);
    // La trama más larga: la del estándar (11454 más 512) en trozos de 512.
    r.poner_campo32(d(0x1_1420), 0x003f_0000, 23);
    r.quitar8(d(0x1_1404), 0x10);
    r.poner16(d(0x1_1400), 1 << 15);
    r.poner16(d(0x1_1514), 1 << 8);

    // Páginas reservadas para las respuestas con información del canal.
    let (pagina, paginas) = ajustes.canal_medido;
    r.poner_campo32(d(0x1_1810), 0x0fff, pagina);
    r.poner_campo32(d(0x1_1810), 0x0fff_0000, paginas);

    // Qué subcanales usa cada ancho.
    let (registro, valor) = if banda == 0 { (0x1_0088, 0x1248) } else { (0x1_4088, 0x0012) };
    r.poner_campo32(registro, 0xffff, valor);

    // Transmisión: protección propia, plazos y largo de los agregados.
    let v = r.l32(d(0x1_0824));
    let segundo = if ajustes.a { (0x00fc_0000, 1 << 18) } else { (0, 0) };
    r.e32(d(0x1_0824), (v & !(0xff00_0000 | segundo.0)) | 4 << 24 | segundo.1 | 1 << 16);
    let v = r.l32(d(0x1_08e8));
    r.e32(d(0x1_08e8), (v & !0x7f) | 0x3f);
    let v = r.l8(d(0x1_0800));
    r.e8(d(0x1_0800), (v | 0x3) & !0x1c);
    r.poner_campo32(d(0x1_0810), 0xff00_0000, ajustes.duracion_agregado);

    // Los informes del firmware vuelven a su cola.
    r.poner_campo32(d(0x1_0c0c), 0x7e00_0000, 0xa);
    r.poner_campo32(d(0x1_0c0c), 0x00fc_0000, 0xa);
    r.comprobar("preparar el MAC")
}

/// Con el primer MAC en marcha, enciende el segundo y le reparte su parte de la
/// memoria.
fn segunda_banda(r: &mut Regs<Bus>, corte: u8, m: &Reparto) -> Result<(), Fallo> {
    r.esperar8("esperar a que el primer MAC no transmita", 66_000, 0x1_08ec, 1 << 7, 0)?;
    cuotas(r, m);
    for (registro, cuota) in [(0x9010, 0u32), (0x9010, 6)] {
        r.poner_campo32(registro, 0x0f00_0000, cuota);
        r.poner32(registro, 1 << 29);
        esperar(r, "repartir la memoria entre los dos MAC", 2_000, registro, 1 << 29, 0)?;
    }
    precarga(r, 1);
    encender_mac(r, 1);
    preparar_mac(r, 1, corte, &ajustes_8922a(1, m))?;
    r.poner32(0x0084, 0x300);
    Ok(())
}

pub(crate) fn avisos(r: &mut Regs<Bus>, tabla: &[(u32, u32, u32)], base: u32) {
    for &(registro, quitar, poner) in tabla {
        let v = r.l32(registro + base);
        r.e32(registro + base, (v & !quitar) | poner);
    }
}

/// Prepara el MAC entero. `corte` es la revisión del silicio.
pub fn preparar(r: &mut Regs<Bus>, corte: u8) -> Result<(), Fallo> {
    activar_banda_base(r)?;
    encender_mac(r, 0);
    let m = reparto(r);
    let usb = r.via() == Via::Usb;
    memoria(r, m)?;
    // Por USB no se pide nada por adelantado para el primer MAC.
    if !usb {
        precarga(r, 0);
    }
    control_de_flujo(r, m);
    motores(r, m.recepcion)?;
    preparar_mac(r, 0, corte, &ajustes_8922a(0, m))?;
    segunda_banda(r, corte, m)?;

    avisos(r, &AVISOS_MEMORIA, 0);
    avisos(r, &AVISOS_MAC, 0);
    avisos(r, &AVISOS_MAC, SEGUNDA_BANDA);
    crate::averias::habilitar(r, true);

    // Los informes de envío van al equipo: los que salieron, los que agotaron
    // los intentos o su plazo y los de estaciones quitadas; hasta 30 por aviso
    // o cada 255 unidades de tiempo.
    // Por PCIe los informes salen por su propia cola; por USB, mezclados con lo
    // recibido.
    r.poner_campo32(0x9408, 0x3, u32::from(usb));
    r.poner_campo32(0x9440, 0x3f, u32::from(!usb));
    let v = r.l32(0x9444);
    r.e32(0x9444, (v & !(0x0f00_0000 | 0x00ff_00ff)) | 0x0f << 24 | 255 << 16 | 30);
    r.quitar32(0x1_1000, 1 << 30);
    if r.l32(0x1_1434) == u32::MAX {
        return Err(Fallo::nuevo(Causa::Ausente, "el chip dejó de responder al preparar el MAC"));
    }
    r.comprobar("preparar el MAC")
}
