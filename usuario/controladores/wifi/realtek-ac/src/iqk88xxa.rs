//! Calibración I/Q de los RTL8812A y RTL8821A. Los registros de la banda base
//! están en dos páginas (la C y la C1, que elige el bit 31 de 0x82c) y las
//! medidas se dan por buenas cuando dos caen juntas.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera::{self, pausa_ms};
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Via;

use crate::canal::Sintonia;
use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{RF_TODO, Radio, escribir_rf, leer_rf};

const PAGINA: u32 = 0x082c;
/// El MAC y la banda base que la calibración toca. El 8821A no tiene 0xe00.
const MAC_BB_8812A: &[u32] = &[0x0520, 0x0550, 0x0808, 0x0a04, 0x090c, 0x0c00, 0x0e00, 0x0838, 0x082c];
const MAC_BB_8821A: &[u32] = &[0x0520, 0x0550, 0x0808, 0x0a04, 0x090c, 0x0c00, 0x0838, 0x082c];
const ANALOGICO_8812A: &[u32] =
    &[0x0c5c, 0x0c60, 0x0c64, 0x0c68, 0x0cb0, 0x0cb4, 0x0e5c, 0x0e60, 0x0e64, 0x0e68, 0x0eb0, 0x0eb4];
const ANALOGICO_8821A: &[u32] = &[0x0c5c, 0x0c60, 0x0c64, 0x0c68];
const RADIO: [u32; 3] = [0x65, 0x8f, 0x00];

/// Una medida: fase y cuadratura, con signo.
type Punto = (i32, i32);

/// Los registros propios de cada camino.
struct Lado {
    camino: usize,
    base: u32,
    informe: u32,
}

const LADOS: [Lado; 2] = [Lado { camino: 0, base: 0x0c00, informe: 0x0d00 }, Lado { camino: 1, base: 0x0e00, informe: 0x0d40 }];

fn pagina(e: &mut Equipo, c1: bool) {
    e.regs.poner_campo32(PAGINA, 1 << 31, u32::from(c1));
}

fn w(e: &mut Equipo, d: u32, v: u32) {
    e.regs.e32(d, v);
}

fn campo(e: &mut Equipo, d: u32, mascara: u32, v: u32) {
    e.regs.poner_campo32(d, mascara, v);
}

fn radio(e: &mut Equipo, camino: usize, lista: &[(u32, u32)]) {
    for &(d, v) in lista {
        escribir_rf(e, camino, d, RF_TODO, v);
    }
}

fn leer_lista(e: &mut Equipo, lista: &[u32]) -> Vec<u32> {
    lista.iter().map(|&d| e.regs.l32(d)).collect()
}

fn reponer_lista(e: &mut Equipo, lista: &[u32], valores: &[u32]) {
    for (&d, &v) in lista.iter().zip(valores) {
        e.regs.e32(d, v);
    }
}

/// Calla el MAC y la escucha mientras se emiten los tonos.
fn callar(e: &mut Equipo) {
    pagina(e, false);
    e.regs.e8(0x0522, 0x3f);
    campo(e, 0x0550, 0x0808, 0);
    e.regs.e8(0x0808, 0x00);
    campo(e, 0x0838, 0xf, 0xc);
    e.regs.e8(0x0a07, 0x0f);
}

/// Conversores encendidos, tres hilos por hardware apagados y muestreo a 160 MHz.
fn preparar_lado(e: &mut Equipo, base: u32) {
    w(e, base + 0x60, 0x7777_7777);
    w(e, base + 0x64, 0x7777_7777);
    w(e, base + 0x68, 0x1979_1979);
    campo(e, base, 0xf, 0x4);
    campo(e, base + 0x5c, 0x0700_0000, 0x7);
}

/// Emite el tono y recoge.
fn disparar(e: &mut Equipo) {
    w(e, 0x0980, 0xfa00_0000);
    w(e, 0x0980, 0xf800_0000);
}

/// Los 11 bits con signo del informe, tras elegir cuál se quiere leer.
fn informe(e: &mut Equipo, lado: &Lado, cual: u32) -> i32 {
    w(e, lado.base + 0xb8, cual);
    let v = e.regs.campo32(lado.informe, 0x07ff_0000);
    ((v << 21) as i32) >> 21
}

fn punto(e: &mut Equipo, lado: &Lado, x: u32, y: u32) -> Punto {
    let a = informe(e, lado, x);
    let b = informe(e, lado, y);
    (a, b)
}

/// El promedio de dos medidas que caigan a menos de `umbral`. Con
/// `primera_de_la_fila` se queda con la primera pareja de cada fila, y con
/// `primera_fila` no mira más filas tras encontrar una.
fn acuerdo(v: &[Punto], umbral: u32, primera_de_la_fila: bool, primera_fila: bool) -> Option<Punto> {
    let mut hallado = None;
    for (i, a) in v.iter().enumerate() {
        for b in v.iter().skip(i + 1) {
            if a.0.abs_diff(b.0) < umbral && a.1.abs_diff(b.1) < umbral {
                hallado = Some(((a.0 + b.0) / 2, (a.1 + b.1) / 2));
                if primera_de_la_fila {
                    break;
                }
            }
        }
        if hallado.is_some() && primera_fila {
            break;
        }
    }
    hallado
}

/// Lo que se lleva de un camino del 8812A durante la medida.
#[derive(Default)]
struct Tanda {
    puntos: Vec<Punto>,
    reintentos: u8,
    hecho: Option<Punto>,
}

impl Tanda {
    fn agotada(&self) -> bool {
        usize::from(self.reintentos) + self.puntos.len() >= 10
    }

    fn revisar(&mut self, primera_de_la_fila: bool) {
        if self.puntos.len() >= 2 {
            self.hecho = acuerdo(&self.puntos, 4, primera_de_la_fila, false).or(self.hecho);
        }
    }
}

/// Espera a los dos caminos que se estén midiendo (bit 10 de su informe).
fn esperar_listos(e: &mut Equipo, faltan: [bool; 2]) -> bool {
    let mut listos = [!faltan[0], !faltan[1]];
    espera::hasta(20_000, || {
        for (listo, lado) in listos.iter_mut().zip(&LADOS) {
            if !*listo {
                *listo = e.regs.l32(lado.informe) & (1 << 10) != 0;
            }
        }
        listos[0] && listos[1]
    })
}

/// Escribe la corrección de envío; sin medida, la neutra.
fn llenar_envio_8812a(e: &mut Equipo, lado: &Lado, medida: Option<Punto>) {
    let (x, y) = medida.unwrap_or((0x200, 0));
    let b = lado.base;
    pagina(e, true);
    campo(e, b + 0x90, 1 << 7, 1);
    campo(e, b + 0xc4, 1 << 18, 1);
    campo(e, b + 0xc4, 1 << 29, 1);
    campo(e, b + 0xc8, 1 << 29, 1);
    campo(e, b + 0xcc, 0x7ff, y as u32);
    campo(e, b + 0xd4, 0x7ff, x as u32);
}

/// Lo mismo para la recepción; una medida demasiado lejos se descarta.
fn llenar_recepcion_8812a(e: &mut Equipo, lado: &Lado, medida: Option<Punto>) {
    let (x, y) = medida.unwrap_or((0x200, 0));
    let (x, y) = ((x as u32) >> 1, (y as u32) >> 1);
    let lejos = x >= 0x112 || (0x12..=0x3ee).contains(&y);
    pagina(e, false);
    campo(e, lado.base + 0x10, 0x0000_03ff, if lejos { 0x100 } else { x });
    campo(e, lado.base + 0x10, 0x03ff_0000, if lejos { 0 } else { y });
}

/// Mide envío y luego recepción de los dos caminos del 8812A a la vez.
fn medir_8812a(e: &mut Equipo, r: &Radio, s: &Sintonia) -> [[Option<Punto>; 2]; 2] {
    let rfe = r.efuse.rfe;
    let pa_2g = r.efuse.placa_bits & 0x02 != 0;
    let pa_5g = r.efuse.placa_bits & 0x08 != 0;

    pagina(e, false);
    preparar_lado(e, 0x0c00);
    preparar_lado(e, 0x0e00);
    pagina(e, false);
    for camino in 0..2 {
        radio(
            e,
            camino,
            &[(0xef, 0x8_0002), (0x30, 0x2_0000), (0x31, 0x3_fffd), (0x32, 0xf_e83f), (0x65, 0x9_31d5), (0x8f, 0x8_a001)],
        );
    }
    w(e, 0x090c, 0x0000_8000);
    campo(e, 0x0c94, 1, 1);
    campo(e, 0x0e94, 1, 1);
    w(e, 0x0978, 0x2900_2000);
    w(e, 0x097c, 0xa900_2000);
    w(e, 0x0984, 0x0046_2910);
    pagina(e, true);
    let fase = match (pa_5g, rfe) {
        (true, 1) => 0x8214_03e3,
        (true, _) => 0x8214_03f7,
        (false, _) => 0x8214_03f1,
    };
    w(e, 0x0c88, fase);
    w(e, 0x0e88, fase);
    let trk = if s.g5 { 0x6816_3e96 } else { 0x2816_3e96 };
    w(e, 0x0c8c, trk);
    w(e, 0x0e8c, trk);
    if !s.g5 && rfe == 3 {
        w(e, 0x0c88, if pa_2g { 0x8214_03e3 } else { 0x8214_03f7 });
    }
    // Tono 16 en envío y en recepción.
    for b in [0x0c00, 0x0e00] {
        w(e, b + 0x80, 0x1800_8c10);
        w(e, b + 0x84, 0x3800_8c10);
        w(e, b + 0xe8, 0);
    }

    // Envío.
    let mut envio: [Tanda; 2] = Default::default();
    loop {
        w(e, 0x0cb8, 0x0010_0000);
        w(e, 0x0eb8, 0x0010_0000);
        disparar(e);
        pausa_ms(10);
        w(e, 0x0cb8, 0);
        w(e, 0x0eb8, 0);
        let faltan = [envio[0].hecho.is_none(), envio[1].hecho.is_none()];
        let listo = esperar_listos(e, faltan);
        for (t, lado) in envio.iter_mut().zip(&LADOS) {
            if listo && t.hecho.is_none() && e.regs.l32(lado.informe) & (1 << 12) == 0 {
                let p = punto(e, lado, 0x0200_0000, 0x0400_0000);
                t.puntos.push(p);
            } else {
                t.reintentos += 1;
            }
            t.revisar(false);
        }
        if envio.iter().all(|t| t.hecho.is_some()) || envio.iter().any(Tanda::agotada) {
            break;
        }
    }

    // La corrección del oscilador local que salió del primer tono.
    pagina(e, false);
    for camino in 0..2 {
        let lok = leer_rf(e, camino, 0x08, 0x000f_fc00);
        escribir_rf(e, camino, 0x58, 0x0007_fe00, lok);
    }

    // Recepción: solo por los caminos cuyo envío salió.
    let enviados = [envio[0].hecho, envio[1].hecho];
    for (camino, hecho) in enviados.iter().enumerate() {
        if hecho.is_some() {
            radio(
                e,
                camino,
                &[(0xef, 0x8_0000), (0x30, 0x3_0000), (0x31, 0x3_f7ff), (0x32, 0xf_e7bf), (0x8f, 0x8_8001), (0x65, 0x9_31d1), (0xef, 0)],
            );
        }
    }
    campo(e, 0x0978, 1 << 31, 1);
    campo(e, 0x0978, 1 << 31, 0);
    w(e, 0x090c, 0x0000_8000);
    w(e, 0x0984, if e.regs.via() == Via::Pcie { 0x0046_a911 } else { 0x0046_a890 });
    let inversion = if rfe == 1 { 0x0000_0077 } else { 0x0200_0077 };
    for b in [0x0c00, 0x0e00] {
        w(e, b + 0xb0, 0x7777_7717);
        w(e, b + 0xb4, inversion);
    }
    pagina(e, true);
    for (hecho, lado) in enviados.iter().zip(&LADOS) {
        if hecho.is_some() {
            w(e, lado.base + 0x80, 0x3800_8c10);
            w(e, lado.base + 0x84, 0x1800_8c10);
            w(e, lado.base + 0x88, 0x8214_0119);
        }
    }

    let mut recepcion: [Tanda; 2] = Default::default();
    loop {
        for (k, (hecho, lado)) in enviados.iter().zip(&LADOS).enumerate() {
            let Some((x, y)) = hecho else { continue };
            pagina(e, false);
            campo(e, 0x0978, 0x03ff_8000, *x as u32 & 0x7ff);
            campo(e, 0x0978, 0x0000_07ff, *y as u32 & 0x7ff);
            pagina(e, true);
            let ganancia = match (rfe, k) {
                (1, _) => 0x2816_1500,
                (_, 0) => 0x2816_0cc0,
                _ => 0x2816_0ca0,
            };
            w(e, lado.base + 0x8c, ganancia);
            w(e, lado.base + 0xb8, 0x0030_0000);
            w(e, lado.base + 0xb8, 0x0010_0000);
            pausa_ms(5);
            w(e, lado.base + 0x8c, 0x3c00_0000);
            w(e, lado.base + 0xb8, 0);
        }
        // El disparo de recepción lo da la escritura en 0xcb8 y 0xeb8.
        let faltan = [
            enviados[0].is_some() && recepcion[0].hecho.is_none(),
            enviados[1].is_some() && recepcion[1].hecho.is_none(),
        ];
        let listo = esperar_listos(e, faltan);
        for (k, (t, lado)) in recepcion.iter_mut().zip(&LADOS).enumerate() {
            if listo && enviados[k].is_some() && t.hecho.is_none() && e.regs.l32(lado.informe) & (1 << 11) == 0 {
                let p = punto(e, lado, 0x0600_0000, 0x0800_0000);
                t.puntos.push(p);
            } else {
                t.reintentos += 1;
            }
            t.revisar(true);
        }
        let todos = (0..2).all(|k| enviados[k].is_none() || recepcion[k].hecho.is_some());
        if todos || recepcion.iter().any(|t| t.agotada() || t.puntos.len() == 3) {
            break;
        }
    }
    [enviados, [recepcion[0].hecho, recepcion[1].hecho]]
}

fn calibrar_8812a(e: &mut Equipo, r: &Radio, s: &Sintonia) -> [[Option<Punto>; 2]; 2] {
    pagina(e, false);
    let mac_bb = leer_lista(e, MAC_BB_8812A);
    pagina(e, true);
    let conmutadores = [e.regs.l32(0x0cb8), e.regs.l32(0x0eb8)];
    pagina(e, false);
    let analogico = leer_lista(e, ANALOGICO_8812A);
    let mut guardada = [[0u32; 3]; 2];
    for (camino, g) in guardada.iter_mut().enumerate() {
        for (v, d) in g.iter_mut().zip(RADIO) {
            *v = leer_rf(e, camino, d, RF_TODO);
        }
    }
    callar(e);

    let medidas = medir_8812a(e, r, s);
    for (k, lado) in LADOS.iter().enumerate() {
        llenar_envio_8812a(e, lado, medidas[0][k]);
        llenar_recepcion_8812a(e, lado, medidas[1][k]);
    }

    pagina(e, false);
    for (g, lado) in guardada.iter().zip(&LADOS) {
        for (&v, d) in g.iter().zip(RADIO) {
            escribir_rf(e, lado.camino, d, RF_TODO, v);
        }
        escribir_rf(e, lado.camino, 0xef, RF_TODO, 0);
    }
    reponer_lista(e, ANALOGICO_8812A, &analogico);
    pagina(e, true);
    for b in [0x0c00, 0x0e00] {
        w(e, b + 0x80, 0);
        w(e, b + 0x84, 0);
        w(e, b + 0x88, 0);
        w(e, b + 0x8c, 0x3c00_0000);
        campo(e, b + 0x90, 1 << 7, 1);
        campo(e, b + 0xc4, 1 << 18, 1);
        campo(e, b + 0xc4, 1 << 29, 1);
        campo(e, b + 0xc8, 1 << 29, 1);
    }
    w(e, 0x0cb8, conmutadores[0]);
    w(e, 0x0eb8, conmutadores[1]);
    pagina(e, false);
    reponer_lista(e, MAC_BB_8812A, &mac_bb);
    medidas
}

/// El tono del 8821A tras armar el conmutador, con la lectura de su informe.
fn tono_8821a(e: &mut Equipo) {
    disparar(e);
    pausa_ms(10);
    w(e, 0x0cb8, 0);
}

/// El envío del 8821A. El fabricante da por bueno el informe sin mirar su
/// marca de fallo; el acuerdo entre pasadas descarta los disparatados. A 80 MHz
/// se miden antes dos tonos separados para hallar el retardo del filtro.
fn envio_8821a(e: &mut Equipo, ancho80: bool) -> Punto {
    let lado = &LADOS[0];
    let uno = |e: &mut Equipo| {
        w(e, 0x0cb8, 0x0010_0000);
        tono_8821a(e);
        punto(e, lado, 0x0200_0000, 0x0400_0000)
    };
    if !ancho80 {
        w(e, 0x0c80, 0x1800_8c10);
        w(e, 0x0c84, 0x3800_8c10);
        return uno(e);
    }
    w(e, 0x0c80, 0x1800_8c38);
    w(e, 0x0c84, 0x3800_8c38);
    campo(e, 0x0ce8, 1 << 31, 0);
    let primero = uno(e);
    campo(e, 0x0c80, 1 << 28, 0);
    campo(e, 0x0c84, 1 << 28, 0);
    campo(e, 0x0ce8, 1 << 31, 0);
    let segundo = uno(e);
    let mut retardo = (segundo.1 - primero.1) * 2;
    retardo = (16 * retardo) * 10000 / 15708;
    retardo = (retardo >> 1) + (retardo & 1);
    w(e, 0x0c80, 0x1800_8c20);
    w(e, 0x0c84, 0x3800_8c20);
    campo(e, 0x0ce8, 1 << 31, 1);
    campo(e, 0x0ce8, 0x3fff_0000, retardo as u32 & 0x3fff);
    uno(e)
}

/// La recepción del 8821A: hasta diez disparos hasta que no marque fallo.
fn recepcion_8821a(e: &mut Equipo) -> Option<Punto> {
    let lado = &LADOS[0];
    w(e, 0x0cb8, 0x0010_0000);
    for _ in 0..10 {
        tono_8821a(e);
        if e.regs.l32(lado.informe) & (1 << 11) == 0 {
            return Some(punto(e, lado, 0x0600_0000, 0x0800_0000));
        }
        campo(e, 0x0c10, 0x0000_03ff, 0x100);
        campo(e, 0x0c10, 0x03ff_0000, 0);
    }
    None
}

fn medir_8821a(e: &mut Equipo, r: &Radio, s: &Sintonia) -> [Option<Punto>; 2] {
    let pa_5g = r.efuse.placa_bits & 0x08 != 0;
    let pcie = e.regs.via() == Via::Pcie;
    let mut envios = Vec::new();
    let mut recepciones: [Vec<Punto>; 2] = Default::default();
    for _ in 0..3 {
        // Primero la corrección del oscilador local, siempre a 20 MHz.
        pagina(e, false);
        preparar_lado(e, 0x0c00);
        radio(e, 0, &[(0xef, 0x8_0002)]);
        escribir_rf(e, 0, 0x18, 0x0c00, 3);
        radio(e, 0, &[(0x30, 0x2_0000), (0x31, 0x0_003f), (0x32, 0xf_3fc3), (0x65, 0x9_31d5), (0x8f, 0x8_a001)]);
        w(e, 0x090c, 0x0000_8000);
        campo(e, 0x0c94, 1, 1);
        w(e, 0x0978, 0x2900_2000);
        w(e, 0x097c, 0xa900_2000);
        w(e, 0x0984, 0x0046_2910);
        pagina(e, true);
        w(e, 0x0c88, if pa_5g { 0x8214_03f7 } else { 0x8214_03f4 });
        w(e, 0x0c8c, if s.g5 { 0x6816_3e96 } else { 0x2816_3e96 });
        w(e, 0x0c80, 0x1800_8c10);
        w(e, 0x0c84, 0x3800_8c10);
        w(e, 0x0cb8, 0x0010_0000);
        tono_8821a(e);
        pagina(e, false);
        let lok = leer_rf(e, 0, 0x08, 0x000f_fc00);
        escribir_rf(e, 0, 0x58, 0x0007_fe00, lok);
        match s.ancho {
            1 => escribir_rf(e, 0, 0x18, 0x0c00, 1),
            2 => escribir_rf(e, 0, 0x18, 0x0c00, 0),
            _ => {}
        }

        // Envío.
        radio(e, 0, &[(0xef, 0x8_0000), (0x30, 0x2_0000), (0x31, 0x0_003f), (0x32, 0xf_3fc3), (0x65, 0x9_31d5), (0x8f, 0x8_a001), (0xef, 0)]);
        w(e, 0x090c, 0x0000_8000);
        campo(e, 0x0c94, 1, 1);
        w(e, 0x0978, 0x2900_2000);
        w(e, 0x097c, 0xa900_2000);
        w(e, 0x0984, 0x0046_a910);
        pagina(e, true);
        w(e, 0x0c88, if pa_5g { 0x8214_03f7 } else { 0x8214_03e3 });
        w(e, 0x0c8c, if s.g5 { 0x4016_3e96 } else { 0x0016_3e96 });
        let enviado = envio_8821a(e, s.ancho == 2);
        envios.push(enviado);

        // Recepción, con el envío recién medido puesto.
        pagina(e, false);
        radio(e, 0, &[(0xef, 0x8_0000), (0x30, 0x3_0000), (0x31, 0x0_002f), (0x32, 0xf_ffbb), (0x8f, 0x8_8001), (0x65, 0x9_31d8), (0xef, 0)]);
        campo(e, 0x0978, 0x03ff_8000, enviado.0 as u32 & 0x7ff);
        campo(e, 0x0978, 0x0000_07ff, enviado.1 as u32 & 0x7ff);
        campo(e, 0x0978, 1 << 31, 1);
        campo(e, 0x0978, 1 << 31, 0);
        w(e, 0x090c, 0x0000_8000);
        w(e, 0x0984, 0x0046_a911);
        pagina(e, true);
        w(e, 0x0c80, 0x3800_8c10);
        w(e, 0x0c84, 0x1800_8c10);
        w(e, 0x0c88, 0x0214_0119);
        for (i, lista) in recepciones.iter_mut().enumerate().take(if pcie { 2 } else { 1 }) {
            w(e, 0x0c8c, if pcie && i == 0 { 0x2816_1100 } else { 0x2816_0d00 });
            if let Some(p) = recepcion_8821a(e) {
                lista.push(p);
            }
        }
    }
    let envio = acuerdo(&envios, 3, true, true);
    let una = acuerdo(&recepciones[0], 4, true, true);
    let otra = acuerdo(&recepciones[1], 4, true, true);
    let recepcion = match (una, otra) {
        (Some(a), Some(b)) => Some(((a.0 + b.0) / 2, (a.1 + b.1) / 2)),
        (a, b) => a.or(b),
    };
    [envio, recepcion]
}

fn calibrar_8821a(e: &mut Equipo, r: &Radio, s: &Sintonia) -> [Option<Punto>; 2] {
    pagina(e, false);
    let mac_bb = leer_lista(e, MAC_BB_8821A);
    let analogico = leer_lista(e, ANALOGICO_8821A);
    let mut guardada = [0u32; 3];
    for (v, d) in guardada.iter_mut().zip(RADIO) {
        *v = leer_rf(e, 0, d, RF_TODO);
    }
    callar(e);

    let [envio, recepcion] = medir_8821a(e, r, s);
    let (x, y) = envio.unwrap_or((0x200, 0));
    pagina(e, true);
    w(e, 0x0c90, 0x0000_0080);
    w(e, 0x0cc4, 0x2004_0000);
    w(e, 0x0cc8, 0x2000_0000);
    campo(e, 0x0ccc, 0x7ff, y as u32);
    campo(e, 0x0cd4, 0x7ff, x as u32);
    let (x, y) = recepcion.unwrap_or((0x200, 0));
    pagina(e, false);
    campo(e, 0x0c10, 0x0000_03ff, (x >> 1) as u32);
    campo(e, 0x0c10, 0x03ff_0000, (y >> 1) as u32);

    for (&v, d) in guardada.iter().zip(RADIO) {
        escribir_rf(e, 0, d, RF_TODO, v);
    }
    reponer_lista(e, ANALOGICO_8821A, &analogico);
    pagina(e, true);
    w(e, 0x0c80, 0);
    w(e, 0x0c84, 0);
    w(e, 0x0c88, 0);
    w(e, 0x0c8c, 0x3c00_0000);
    w(e, 0x0c90, 0x0000_0080);
    w(e, 0x0c94, 0);
    w(e, 0x0cc4, 0x2004_0000);
    w(e, 0x0cc8, 0x2000_0000);
    w(e, 0x0cb8, 0);
    pagina(e, false);
    reponer_lista(e, MAC_BB_8821A, &mac_bb);
    [envio, recepcion]
}

/// Calibra el canal puesto. Lo que no salga queda con la corrección neutra y
/// se dice.
pub fn calibrar(e: &mut Equipo, r: &Radio, s: &Sintonia) -> Result<(), Fallo> {
    let faltan: Vec<&str> = if e.chip() == Chip::R8812a {
        let [envio, recepcion] = calibrar_8812a(e, r, s);
        [
            (envio[0].is_none(), "envío A"),
            (recepcion[0].is_none(), "recepción A"),
            (envio[1].is_none(), "envío B"),
            (recepcion[1].is_none(), "recepción B"),
        ]
        .into_iter()
        .filter_map(|(falta, que)| falta.then_some(que))
        .collect()
    } else {
        let [envio, recepcion] = calibrar_8821a(e, r, s);
        [(envio.is_none(), "envío"), (recepcion.is_none(), "recepción")]
            .into_iter()
            .filter_map(|(falta, que)| falta.then_some(que))
            .collect()
    };
    e.regs.comprobar("calibrar I/Q")?;
    if faltan.is_empty() {
        return Ok(());
    }
    Err(Fallo::nuevo(
        Causa::PlazoVencido,
        format!("la calibración I/Q no dio resultado en {}; queda sin corrección", faltan.join(", ")),
    ))
}
