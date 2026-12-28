//! Calibración I/Q de los RTL8723D y RTL8703B. El 8723D mide sus dos entradas
//! de antena (S1 y S0); el 8703B solo una. El juicio de las pasadas y la
//! corrección de la primera salen de `realtek_wifi::iqk`.

use controlador::espera::{self, pausa_ms};
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::iqk::{self, Banco, Guardado, Medida, campo_medida};

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{RF_TODO, escribir_rf};

const BIEN_ENVIO: u8 = 1;
const BIEN_RECEPCION: u8 = 2;

/// Lo que distingue a cada entrada de antena del 8723D.
struct Entrada {
    conmutador_bb: u32,
    lut: u32,
    fase_envio: u32,
    pad: u32,
    ganancia: u32,
    polarizacion: u32,
    wlint: u32,
    wlsel: u32,
    disparo: u32,
}

const S1: Entrada = Entrada {
    conmutador_bb: 0x9900_0000,
    lut: 0xef,
    fase_envio: 0x8214_019f,
    pad: 0xdf,
    ganancia: 0x56,
    polarizacion: 0x54,
    wlint: 0xe0d,
    wlsel: 0x60d,
    disparo: 0xfa00_0000,
};

const S0: Entrada = Entrada {
    conmutador_bb: 0x9900_0280,
    lut: 0xee,
    fase_envio: 0x8214_018a,
    pad: 0xde,
    ganancia: 0x66,
    polarizacion: 0x64,
    wlint: 0xe6d,
    wlsel: 0x66d,
    disparo: 0xf900_0000,
};

/// El estado anterior, que se repone entre pasadas.
struct Antes {
    guardado: Guardado,
    /// Quién manda en el conmutador de antena (0x67).
    conmutador: u8,
    ruta_lte: u32,
    permisos_lte: u32,
    ganancias: [u8; 2],
    conmutador_bb: u32,
}

impl Antes {
    fn tomar(e: &mut Equipo) -> Antes {
        let conmutador = e.regs.l8(0x0067);
        let ruta_lte = e.regs.l32(0x0070);
        e.regs.e32(0x07c0, 0x800f_0038);
        pausa_ms(1);
        let permisos_lte = e.regs.l32(0x07c8);
        Antes {
            guardado: Guardado::tomar(&mut e.regs, 0x0a04),
            conmutador,
            ruta_lte,
            permisos_lte,
            ganancias: [e.regs.l8(0x0c50), e.regs.l8(0x0c58)],
            conmutador_bb: e.regs.l32(0x0948),
        }
    }

    fn reponer(&self, e: &mut Equipo) {
        self.guardado.reponer(&mut e.regs);
        for (d, g) in [0x0c50, 0x0c58].into_iter().zip(self.ganancias) {
            e.regs.fundir(d, 0xff, 0x50);
            e.regs.fundir(d, 0xff, u32::from(g));
        }
        e.regs.e32(0x0e30, 0x0100_8c00);
        e.regs.e32(0x0e34, 0x0100_8c00);
    }

    fn reponer_permisos(&self, e: &mut Equipo) {
        e.regs.e32(0x07c4, self.permisos_lte);
        e.regs.e32(0x07c0, 0xc00f_0038);
        e.regs.e32(0x0070, self.ruta_lte);
    }
}

/// Entrega al wifi el permiso de la antena mientras dura la medida.
fn pedir_antena(e: &mut Equipo, valor: u32) {
    e.regs.e32(0x07c4, valor);
    e.regs.e32(0x07c0, 0xc002_0038);
    e.regs.fundir(0x0070, 1 << 26, 1 << 26);
}

fn modo_iqk(e: &mut Equipo, dentro: bool) {
    e.regs.fundir(0x0e28, 0xffff_ff00, if dentro { 0x8080_0000 } else { 0 });
}

fn adda(e: &mut Equipo, valor: u32) {
    for d in iqk::ADDA {
        e.regs.e32(d, valor);
    }
}

fn escrituras(e: &mut Equipo, lista: &[(u32, u32)]) {
    for &(d, v) in lista {
        e.regs.e32(d, v);
    }
}

/// Escrituras en registros enteros de la radio A.
fn radio(e: &mut Equipo, lista: &[(u32, u32)]) {
    for &(d, v) in lista {
        escribir_rf(e, 0, d, RF_TODO, v);
    }
}

/// Lo que dejó el envío: `BIEN_ENVIO` si no hay marca de fallo ni relleno.
fn juzgar_envio(e: &mut Equipo) -> u8 {
    let eac = e.regs.l32(0x0eac);
    let x = campo_medida(e.regs.l32(0x0e94));
    let y = campo_medida(e.regs.l32(0x0e9c));
    if eac & (1 << 28) == 0 && x != 0x142 && y != 0x42 { BIEN_ENVIO } else { 0 }
}

/// La recepción, además, tiene que caer cerca de la ganancia unidad.
fn juzgar_recepcion(e: &mut Equipo) -> u8 {
    let eac = e.regs.l32(0x0eac);
    let x = campo_medida(e.regs.l32(0x0ea4));
    let y = iqk::con_signo(campo_medida(eac)).unsigned_abs();
    let relleno = e.chip() == Chip::R8703b && (x == 0x132 || y == 0x36);
    if eac & (1 << 27) == 0 && !relleno && x < 0x11a && x > 0xe6 && y < 0x1a { BIEN_RECEPCION } else { 0 }
}

/// El resultado del envío, puesto como referencia del segundo tono.
fn fijar_envio(e: &mut Equipo) {
    let x = campo_medida(e.regs.l32(0x0e94));
    let y = campo_medida(e.regs.l32(0x0e9c));
    e.regs.e32(0x0e40, 0x8000_7c00 | x << 16 | y);
}

fn disparar_8723d(e: &mut Equipo, orden: u32) -> bool {
    modo_iqk(e, true);
    pedir_antena(e, 0x0000_ff00);
    e.regs.e32(0x07c0, 0x800f_0054);
    pausa_ms(1);
    e.regs.e32(0x0e48, orden);
    e.regs.e32(0x0e48, 0xf800_0000);
    espera::hasta(20_000, || e.regs.l32(0x0eac) & (1 << 26) != 0)
}

fn terminar_8723d(e: &mut Equipo, c: &Entrada, antes: &Antes) {
    antes.reponer_permisos(e);
    e.regs.e32(0x0948, antes.conmutador_bb);
    modo_iqk(e, false);
    pausa_ms(1);
    escribir_rf(e, 0, c.pad, 0x800, 0);
    escribir_rf(e, 0, 0x01, 1, 0);
    escribir_rf(e, 0, 0x02, 1, 0);
}

fn envio_8723d(e: &mut Equipo, c: &Entrada, antes: &Antes) -> u8 {
    e.regs.e32(0x0948, c.conmutador_bb);
    modo_iqk(e, false);
    pausa_ms(1);
    radio(e, &[(c.lut, 0x8_0000), (0x33, 0x0_0004), (0x3e, 0x0_005d), (0x3f, 0xb_ffe0), (c.lut, 0)]);
    escrituras(
        e,
        &[
            (0x0e30, 0x0800_8c0c),
            (0x0e34, 0x3800_8c1c),
            (0x0e38, c.fase_envio),
            (0x0e3c, 0x2816_0200),
            (0x0e40, 0x0100_7c00),
            (0x0e44, 0x0100_4800),
            (0x0e4c, 0x0046_2911),
        ],
    );
    escribir_rf(e, 0, c.pad, 0x800, 1);
    escribir_rf(e, 0, c.ganancia, 0x600, 0);
    escribir_rf(e, 0, c.ganancia, 0x1e0, 3);
    escribir_rf(e, 0, 0x8d, 0x1f, 0xf);
    escribir_rf(e, 0, c.lut, 0x10, 1);
    escribir_rf(e, 0, c.polarizacion, 0x1, 1);
    radio(e, &[(0x01, c.wlint), (0x02, c.wlsel)]);
    let hecho = disparar_8723d(e, c.disparo);
    let bien = if hecho { juzgar_envio(e) } else { 0 };
    terminar_8723d(e, c, antes);
    bien
}

fn recepcion_8723d(e: &mut Equipo, c: &Entrada, antes: &Antes) -> u8 {
    e.regs.e32(0x0948, c.conmutador_bb);
    modo_iqk(e, false);
    escrituras(
        e,
        &[
            (0x0e40, 0x0100_7c00),
            (0x0e44, 0x0100_4800),
            (0x0e30, 0x1800_8c1c),
            (0x0e34, 0x3800_8c1c),
            (0x0e50, 0x3800_8c1c),
            (0x0e54, 0x3800_8c1c),
            (0x0e38, 0x8216_0000),
            (0x0e3c, 0x2816_0000),
            (0x0e4c, 0x0046_a911),
        ],
    );
    radio(e, &[(c.lut, 0x8_0000), (0x33, 0x0_0006), (0x3e, 0x0_005f), (0x3f, 0xa_7ffb), (c.lut, 0)]);
    escribir_rf(e, 0, c.pad, 0x800, 1);
    escribir_rf(e, 0, c.ganancia, 0x600, 0);
    radio(e, &[(0x01, c.wlint), (0x02, c.wlsel)]);
    let hecho = disparar_8723d(e, 0xf900_0000);
    let mut bien = if hecho { juzgar_envio(e) } else { 0 };
    if bien != 0 {
        // Segundo tono: la recepción, con el envío ya medido.
        fijar_envio(e);
        escrituras(
            e,
            &[
                (0x0e44, 0x0100_4800),
                (0x0e30, 0x3800_8c1c),
                (0x0e34, 0x1800_8c1c),
                (0x0e50, 0x3800_8c1c),
                (0x0e54, 0x3800_8c1c),
                (0x0e38, 0x8217_0000),
                (0x0e3c, 0x2817_1400),
                (0x0e4c, 0x0046_a8d1),
            ],
        );
        modo_iqk(e, false);
        pausa_ms(1);
        escribir_rf(e, 0, c.lut, 0x8_0000, 1);
        radio(e, &[(0x33, 0x0_0007), (0x3e, 0x0_005f), (0x3f, 0xb_3fdb), (c.lut, 0)]);
        if disparar_8723d(e, 0xf900_0000) {
            bien |= juzgar_recepcion(e);
        }
    }
    terminar_8723d(e, c, antes);
    bien
}

/// Deja una radio en reposo antes de medir por la otra entrada.
fn radio_en_reposo(e: &mut Equipo, camino: usize) {
    modo_iqk(e, false);
    pausa_ms(1);
    escribir_rf(e, camino, 0x00, RF_TODO, 0x1_0000);
    modo_iqk(e, true);
}

/// Hasta dos intentos de envío y dos de recepción de una entrada; lo que no
/// salga queda como «sin corrección».
fn medir_entrada<E, R>(e: &mut Equipo, m: &mut [u32], mut envio: E, mut recepcion: R)
where
    E: FnMut(&mut Equipo) -> u8,
    R: FnMut(&mut Equipo) -> u8,
{
    let [x, y, i, q] = m else { return };
    (*x, *y, *i, *q) = (0x100, 0, 0x100, 0);
    for _ in 0..2 {
        if envio(e) == BIEN_ENVIO {
            *x = campo_medida(e.regs.l32(0x0e94));
            *y = campo_medida(e.regs.l32(0x0e9c));
            break;
        }
    }
    for _ in 0..2 {
        if recepcion(e) == BIEN_ENVIO | BIEN_RECEPCION {
            *i = campo_medida(e.regs.l32(0x0ea4));
            *q = campo_medida(e.regs.l32(0x0eac));
            break;
        }
    }
}

fn pasada_8723d(e: &mut Equipo, antes: &Antes, m: &mut Medida) {
    const ENCENDIDO: u32 = 0x03c0_0016;
    adda(e, ENCENDIDO);
    e.regs.e8(0x0522, 0xff);
    e.regs.fundir(0x0a04, 0x0f00_0000, 0x0f00_0000);
    escrituras(e, &[(0x0c04, 0x03a0_5611), (0x0c08, 0x0008_00e4), (0x0874, 0x2520_4200)]);
    let (uno, cero) = m.split_at_mut(4);
    for (entrada, resultado, ocupada) in [(&S1, uno, 1), (&S0, cero, 0)] {
        if ocupada == 0 {
            radio_en_reposo(e, 0);
            adda(e, ENCENDIDO);
        }
        modo_iqk(e, true);
        escrituras(e, &[(0x0e40, 0x0100_7c00), (0x0e44, 0x0100_4800)]);
        if ocupada == 1 {
            radio_en_reposo(e, 1);
            adda(e, ENCENDIDO);
        }
        medir_entrada(e, resultado, |e| envio_8723d(e, entrada, antes), |e| recepcion_8723d(e, entrada, antes));
    }
    modo_iqk(e, false);
    pausa_ms(1);
}

fn disparar_8703b(e: &mut Equipo) -> bool {
    modo_iqk(e, true);
    pedir_antena(e, 0x0000_7700);
    e.regs.e32(0x0e48, 0xf900_0000);
    e.regs.e32(0x0e48, 0xf800_0000);
    pausa_ms(4);
    espera::hasta(100_000, || {
        pausa_ms(1);
        e.regs.l32(0x0e90) != 0
    })
}

fn terminar_8703b(e: &mut Equipo, antes: &Antes) {
    antes.reponer_permisos(e);
    e.regs.e32(0x0948, antes.conmutador_bb);
    modo_iqk(e, false);
    escribir_rf(e, 0, 0xdf, 0x800, 0);
}

fn tonos_8703b(e: &mut Equipo) {
    escrituras(
        e,
        &[
            (0x0e40, 0x0100_7c00),
            (0x0e44, 0x0100_4800),
            (0x0e30, 0x1800_8c1c),
            (0x0e34, 0x3800_8c1c),
            (0x0e50, 0x3800_8c1c),
            (0x0e54, 0x3800_8c1c),
            (0x0e38, 0x8214_030f),
            (0x0e3c, 0x2811_0000),
            (0x0e58, 0x8211_0000),
            (0x0e5c, 0x2811_0000),
        ],
    );
}

fn envio_8703b(e: &mut Equipo, antes: &Antes) -> u8 {
    tonos_8703b(e);
    e.regs.e32(0x0e4c, 0x0046_2911);
    modo_iqk(e, false);
    escribir_rf(e, 0, 0xdf, 0x800, 1);
    escribir_rf(e, 0, 0x55, 0x7f, 0x7);
    radio(e, &[(0x7f, 0xd400)]);
    let hecho = disparar_8703b(e);
    let bien = if hecho { juzgar_envio(e) } else { 0 };
    terminar_8703b(e, antes);
    bien
}

fn recepcion_8703b(e: &mut Equipo, antes: &Antes) -> u8 {
    e.regs.e32(0x0948, 0x9900_0000);
    modo_iqk(e, false);
    tonos_8703b(e);
    e.regs.e32(0x0e4c, 0x0046_a911);
    escribir_rf(e, 0, 0xef, 0x8_0000, 1);
    radio(e, &[(0x30, 0x3_0000), (0x31, 0x0_0007), (0x32, 0x5_7db7)]);
    let hecho = disparar_8703b(e);
    modo_iqk(e, false);
    let mut bien = if hecho { juzgar_envio(e) } else { 0 };
    if bien != 0 {
        fijar_envio(e);
        escrituras(
            e,
            &[
                (0x0e44, 0x0100_4800),
                (0x0e30, 0x3800_8c1c),
                (0x0e34, 0x1800_8c1c),
                (0x0e50, 0x3800_8c1c),
                (0x0e54, 0x3800_8c1c),
                (0x0e38, 0x8211_0000),
                (0x0e3c, 0x2816_0c1f),
                (0x0e58, 0x8211_0000),
                (0x0e5c, 0x2811_0000),
                (0x0e4c, 0x0046_a8d1),
            ],
        );
        modo_iqk(e, false);
        escribir_rf(e, 0, 0xef, 0x8_0000, 1);
        radio(e, &[(0x30, 0x3_0000), (0x31, 0x0_0007), (0x32, 0xf_7d77)]);
        escribir_rf(e, 0, 0xdf, 0x800, 1);
        escribir_rf(e, 0, 0x55, 0x7f, 0x5);
        if disparar_8703b(e) {
            bien |= juzgar_recepcion(e);
        }
    }
    terminar_8703b(e, antes);
    bien
}

fn pasada_8703b(e: &mut Equipo, antes: &Antes, m: &mut Medida) {
    adda(e, 0x03c0_0014);
    e.regs.e8(0x0522, 0x3f);
    for (d, v) in [0x0550, 0x0551].into_iter().zip(antes.guardado.mac8.into_iter().skip(1)) {
        e.regs.e8(d, v & !(1 << 3));
    }
    e.regs.fundir(0x0a04, 0x0f00_0000, 0x0f00_0000);
    escrituras(e, &[(0x0c04, 0x03a0_5600), (0x0c08, 0x0008_00e4), (0x0874, 0x2520_4000)]);
    medir_entrada(e, &mut m[..4], |e| envio_8703b(e, antes), |e| recepcion_8703b(e, antes));
    modo_iqk(e, false);
    pausa_ms(1);
}

/// La corrección de la entrada S0 del 8723D, que tiene sus propios registros.
pub(crate) fn aplicar_s0(e: &mut Equipo, m: &Medida) {
    let [_, _, _, _, x, y, i, q] = *m;
    if x == 0 {
        return;
    }
    let anterior = e.regs.campo32(0x0cd4, 0x007f_e000);
    let (a, medio) = iqk::escalar(x, anterior);
    e.regs.poner_campo32(0x0cd0, 0x0000_07fe, a);
    e.regs.poner_campo32(0x0cd0, 1, u32::from(medio));
    let (c, medio) = iqk::escalar(y, anterior);
    e.regs.poner_campo32(0x0cd4, 0x0000_07fe, c);
    e.regs.poner_campo32(0x0cd4, 1, u32::from(medio));
    if i == 0 {
        return;
    }
    e.regs.poner_campo32(0x0cd8, 0x0000_03ff, i);
    e.regs.poner_campo32(0x0cd8, 0x003f_f000, q);
}

/// Calibra y deja escrita la corrección. Devuelve la medida para que el
/// seguimiento de temperatura la conserve al mover la ganancia.
pub fn calibrar(e: &mut Equipo) -> Result<Medida, Fallo> {
    let antes = Antes::tomar(e);
    let es_8703b = e.chip() == Chip::R8703b;
    let elegida = iqk::elegir([0; 8], 8, true, |t, m| {
        e.regs.fundir(0x0064, 1 << 31, 1 << 31);
        pedir_antena(e, if es_8703b { 0x0000_7700 } else { 0x0000_ff00 });
        if es_8703b {
            pasada_8703b(e, &antes, m);
        } else {
            pasada_8723d(e, &antes, m);
        }
        if t > 0 {
            antes.reponer(e);
        }
        antes.reponer_permisos(e);
        e.regs.e8(0x0067, antes.conmutador);
    });
    if let Some(m) = &elegida {
        if es_8703b {
            if iqk::aplicar_envio(&mut e.regs, m, false) && m[2] != 0 {
                e.regs.e32(0x0c14, 0x4000_0000 | (m[2] & 0x3ff) | (m[3] & 0x3f) << 10);
                e.regs.fundir(0x0ca0, 0xf000_0000, ((m[3] >> 6) & 0xf) << 28);
            }
        } else {
            iqk::aplicar_matriz(&mut e.regs, m, false);
            aplicar_s0(e, m);
        }
    }
    e.regs.e32(0x0948, antes.conmutador_bb);
    e.regs.comprobar("calibrar I/Q")?;
    elegida.ok_or_else(|| Fallo::nuevo(Causa::PlazoVencido, "la calibración I/Q no dio dos medidas iguales y se sigue sin corrección"))
}
