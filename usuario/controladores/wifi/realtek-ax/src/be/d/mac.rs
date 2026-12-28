//! La preparación del MAC del 8922D con el firmware en marcha. El cifrado, el
//! proceso de las tramas, los filtros y casi todo cada MAC son los del 8922A
//! (`be::mac`); aquí está lo suyo: los dos repartos de la memoria de paquetes
//! y del control de flujo (el de la variante de una palabra es otro), lo que
//! añade a cada MAC, sus avisos de error y sus informes de envío.

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::be::mac::{Ajustes, SEGUNDA_BANDA, avisos, encender_mac, motores, preparar_mac};
use crate::transporte::Bus;

/// El reparto de la memoria de paquetes y el del control de flujo.
struct Reparto {
    /// Palabra de tamaño de página de la memoria de envío (0 = 64 bytes,
    /// 1 = 128), sus páginas enlazadas y las de recepción (de 128 bytes).
    pagina_envio: u32,
    paginas_envio: u32,
    paginas_recepcion: u32,
    /// Dónde empieza la de recepción, en bloques de 8 KB.
    inicio_recepcion: u32,
    /// Cuotas de envío: equipo, procesador, nada, entrada y su procesador.
    envio: [u32; 5],
    /// Cuotas de recepción, mínimo y máximo.
    recepcion: [(u32, u32); 14],
    /// Máximo de los canales pares e impares, y el grupo común.
    par: u32,
    impar: u32,
    comun: u32,
}

const NORMAL: Reparto = Reparto {
    pagina_envio: 1,
    paginas_envio: 384,
    paginas_recepcion: 1895,
    inicio_recepcion: 6,
    envio: [371, 3, 0, 0, 10],
    recepcion: [
        (91, 645),
        (91, 645),
        (32, 32),
        (16, 1380),
        (19, 1383),
        (13, 1377),
        (93, 1457),
        (93, 1457),
        (44, 1408),
        (34, 1398),
        (1, 1),
        (4, 1368),
        (0, 0),
        (0, 0),
    ],
    par: 732,
    impar: 730,
    comun: 742,
};

const UNA_PALABRA: Reparto = Reparto {
    pagina_envio: 0,
    paginas_envio: 639,
    paginas_recepcion: 2554,
    inicio_recepcion: 5,
    envio: [613, 6, 0, 0, 20],
    recepcion: [
        (91, 645),
        (91, 645),
        (32, 32),
        (16, 2055),
        (19, 2058),
        (13, 2052),
        (91, 2132),
        (91, 2132),
        (44, 2083),
        (18, 2057),
        (1, 1),
        (4, 2043),
        (0, 0),
        (0, 0),
    ],
    par: 603,
    impar: 601,
    comun: 613,
};

/// Los canales de datos y gestión que este chip tiene.
const CANALES: [u32; 6] = [0, 2, 4, 6, 8, 10];

fn cuotas(r: &mut Regs<Bus>, reparto: &Reparto) {
    for (i, v) in (0u32..).zip(reparto.envio) {
        r.e32(0x8c40 + 4 * i, v | v << 16);
    }
    for (i, (minimo, maximo)) in (0u32..).zip(reparto.recepcion) {
        r.e32(0x9040 + 4 * i, minimo | maximo << 16);
    }
}

fn memoria(r: &mut Regs<Bus>, reparto: &Reparto) -> Result<(), Fallo> {
    const DLE: u32 = 1 << 26 | 1 << 23;
    r.quitar32(0x8400, DLE);
    let v = r.l32(0x8c08);
    r.e32(0x8c08, (v & !(0x3 | 0x7f00 | 0x1fff_0000)) | reparto.pagina_envio | reparto.paginas_envio << 16);
    let v = r.l32(0x9008);
    r.e32(
        0x9008,
        (v & !(0x3 | 0x7f00 | 0x1fff_0000)) | 0x1 | reparto.inicio_recepcion << 8 | reparto.paginas_recepcion << 16,
    );
    cuotas(r, reparto);
    r.poner32(0x8400, DLE);
    r.esperar32("preparar la memoria de paquetes (WDE)", 2_000, 0x8d00, 0x3, 0x3)?;
    r.esperar32("preparar la memoria de paquetes (PLE)", 2_000, 0x9100, 0x3, 0x3)
}

/// El control de flujo con el equipo: todos los canales en el primer grupo.
fn control_de_flujo(r: &mut Regs<Bus>, reparto: &Reparto) {
    r.quitar32(0xb700, 0x9);
    for canal in CANALES {
        // Los pares llevan un mínimo de 2 páginas.
        r.e32(0xb718 + 4 * canal, 2 | reparto.par << 16);
    }
    r.e32(0xb790, reparto.comun);
    r.e32(0xb794, reparto.comun);
    r.e32(0xb7a8, 0);
    // 2 páginas por trama de datos (y 2 para darla por llena) y 32 por orden.
    r.e32(0xb704, 2 | 2 << 8 | 32 << 16);
    r.e32(0xb7a4, 0);
    r.quitar32(0xb700, 0x6 | 0x30 | 0xc0 | 0x300 | 0xc00);
    r.poner32(0xb700, 0x9);
    espera::pausa_us(10);
}

/// Lo que este chip añade a cada MAC.
fn mac(r: &mut Regs<Bus>, banda: u32, corte: u8, reparto: &Reparto, de_7090: bool) -> Result<(), Fallo> {
    // La información de canal va tras la de las tramas: 44 páginas cada MAC.
    let primera = reparto.paginas_recepcion + 1 + 44 * banda;
    preparar_mac(r, banda, corte, &Ajustes { a: false, duracion_agregado: 0xa4, canal_medido: (primera, 45) })?;
    let d = |registro: u32| registro + banda * SEGUNDA_BANDA;
    // Planificador.
    r.poner32(d(0x1_03fc), 1 << 31);
    r.poner32(d(0x1_02e4), 1 << 7);
    // Envío.
    if !de_7090 {
        r.quitar32(d(0x1_00b8), 0x62);
    }
    // Recepción: las comprobaciones de fase, la cola de las estaciones, el
    // reloj y el largo mínimo.
    r.poner32(d(0x1_1518), 1 << 16 | 1 << 17);
    r.poner32(d(0x1_1468), 1 << 1);
    let v = r.l16(d(0x1_1406));
    r.e16(d(0x1_1406), (v & !0x0300) | 2 << 8);
    r.poner32(d(0x1_1404), 1 << 8);
    // Sin reintentos aparte y agregados de hasta 128 tramas.
    r.quitar32(d(0x1_0804), 0x7);
    r.poner_campo32(d(0x1_0810), 0xff, 127);
    r.comprobar("preparar el MAC")
}

/// (registro, bits a quitar, bits a poner) de los avisos de error.
const AVISOS_MEMORIA: [(u32, u32, u32); 22] = [
    (0x6018, 0xc000_0303, 0xc000_0301),
    (0x8874, 0xfbff_ffff, 0xc8b3_e579),
    (0x8878, 0x7dff_fffd, 0x34f9_38fd),
    (0x8870, 0xffff_ffff, 0x3f00_2000),
    (0x9a20, 0x0000_0003, 0x0000_0003),
    (0xa128, 0xe000_0000, 0xe000_0000),
    (0x9bf4, 0x0000_0001, 0x0000_0000),
    (0x9cf4, 0x0000_0002, 0x0000_0000),
    (0x9d2c, 0x0000_001f, 0x0000_001f),
    (0x9888, 0x0000_1111, 0x0000_1111),
    (0x8c38, 0x3fff_3fff, 0x3fff_3fff),
    (0x9038, 0x3fff_3fff, 0x3fff_3fff),
    (0x9430, 0x0000_3337, 0x0000_3327),
    (0x9f78, 0x0303_0f03, 0x0003_0f03),
    (0x9fb8, 0x0303_0f03, 0x0003_0f03),
    (0x9608, 0x0000_0003, 0x0000_0001),
    (0x9628, 0x0000_0003, 0x0000_0003),
    (0x9638, 0x0000_0001, 0x0000_0001),
    (0x9668, 0x0000_0001, 0x0000_0001),
    (0x9688, 0x0000_0f0f, 0x0000_0000),
    (0xa518, 0x0000_0001, 0x0000_0001),
    (0xb0b8, 0x0000_00fb, 0x0000_00fb),
];
const AVISOS_MAC: [(u32, u32, u32); 13] = [
    (0x1_1884, 0xffff_ffff, 0xffff_ffff),
    (0x1_1878, 0x0000_01ff, 0x0000_00ff),
    (0x1_0c04, 0x7fff_fff8, 0x7fff_ff38),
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

/// Prepara el MAC entero. `vs` es la variante de una sola palabra.
pub fn preparar(r: &mut Regs<Bus>, corte: u8, vs: bool) -> Result<(), Fallo> {
    let reparto = if vs { &UNA_PALABRA } else { &NORMAL };
    let de_7090 = r.l32(0x00fc) as u8 == super::CID_7090;

    encender_mac(r, 0);
    memoria(r, reparto)?;
    control_de_flujo(r, reparto);
    // El planificador informa también de la otra banda.
    r.poner32(0xa790, 1 << 31);
    motores(r, reparto.paginas_recepcion)?;
    mac(r, 0, corte, reparto, de_7090)?;

    // El segundo MAC y su parte de la memoria.
    r.esperar8("esperar a que el primer MAC no transmita", 66_000, 0x1_08ec, 1 << 7, 0)?;
    cuotas(r, reparto);
    for cuota in [0u32, 6] {
        r.poner_campo32(0x9010, 0x0f00_0000, cuota);
        r.poner32(0x9010, 1 << 29);
        r.esperar32("repartir la memoria entre los dos MAC", 2_000, 0x9010, 1 << 29, 0)?;
    }
    encender_mac(r, 1);
    mac(r, 1, corte, reparto, de_7090)?;
    r.poner32(0x0084, 0x300);

    r.quitar32(0x841c, 0xe000_0000);
    avisos(r, &AVISOS_MEMORIA, 0);
    avisos(r, &AVISOS_MAC, 0);
    avisos(r, &AVISOS_MAC, SEGUNDA_BANDA);
    r.e32(0x8520, !(1 << 21));
    r.e32(0x1_0160, u32::MAX);
    r.e32(0x1_4160, u32::MAX);

    // Los informes de envío van al equipo: los que salieron, los que agotaron
    // los intentos o su plazo y los de estaciones quitadas; hasta 30 por aviso
    // o cada 255 unidades de tiempo.
    r.quitar32(0x9408, 0x3);
    r.poner_campo32(0x9440, 0x3f, 1);
    let v = r.l32(0x9444);
    r.e32(0x9444, (v & !(0x1f00_0000 | 0x00ff_00ff)) | 0x0f << 24 | 255 << 16 | 30);
    if r.l32(0x1_1434) == u32::MAX {
        return Err(Fallo::nuevo(Causa::Ausente, "el chip dejó de responder al preparar el MAC"));
    }
    r.comprobar("preparar el MAC")
}
