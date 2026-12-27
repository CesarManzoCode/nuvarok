//! Lo que en DCE 12 (Vega 10, 12 y 20) no se parece a ninguna DCN: cada salida
//! tiene su tubería fija, que lee la superficie (DCP), guarda líneas (LB),
//! escala (SCL), mezcla (BLND) y ajusta (FMT). Los relojes, los tiempos y el
//! encendido de la salida los ponen las órdenes del BIOS de video. El
//! codificador, el transmisor, los conectores y el sonido son los de siempre y
//! van por la vista. Aquí todas las direcciones son propias (I-087).

use alloc::vec::Vec;

use super::calculo::{self, Eje, Encaje, PUNTOS_CURVA, REGION_INICIAL, Tiempos, UNO, flotante, puntos_curva};
use super::cursor::ImagenCursor;
use super::flujo;
use super::gama::{self, Curva};
use super::registros::*;
use super::salida::Camino;
use super::tuberia::{Destino, Plano};
use crate::atom::{Atom, ModoSenal, RelojPixel, TiemposCrtc};
use crate::interfaz::{FormatoPixel, R, Superficie};

const fn t(r: u32) -> Sitio {
    Sitio(2, r, 0x200)
}

const fn dig(r: u32) -> Sitio {
    Sitio(2, r, 0x100)
}

// ---- DCP: la superficie, sus colores y el cursor ----
const PLANO: Sitio = t(0x55a);
const PLANO_CONTROL: Sitio = t(0x55b);
const PLANO_ORDEN: Sitio = t(0x55d);
const DIR_BAJA: Sitio = t(0x55e);
const PASO: Sitio = t(0x560);
const DIR_ALTA: Sitio = t(0x561);
/// Desplazamiento, inicio y fin en cada eje: seis seguidos.
const ZONA: Sitio = t(0x563);
const GAMA_ENTRADA: Sitio = t(0x569);
const CAMBIO: Sitio = t(0x56a);
const CAMBIO_CERROJO: u32 = 1 << 16;
const CAMBIO_ESPERA: u32 = 1 << 2;
const CAMBIO_CUANDO: Sitio = t(0x56b);
/// Control, y escala y desplazamiento de cada color.
const ESCALA_COLOR: Sitio = t(0x576);
const CSC_ENTRADA: Sitio = t(0x57a);
const CSC_SALIDA: Sitio = t(0x581);
const NORMAL: Sitio = t(0x594);
const REDONDEO: Sitio = t(0x595);
const RECORTE: Sitio = t(0x596);
const LLAVE: Sitio = t(0x599);
const DEGAMA: Sitio = t(0x59e);
/// Control de la matriz y, después, sus coeficientes.
const MATRIZ: Sitio = t(0x59f);
const TRAMADO: Sitio = t(0x5a6);
const CURSOR: Sitio = t(0x5a9);
const CURSOR_BAJA: Sitio = t(0x5aa);
const CURSOR_LADOS: Sitio = t(0x5ab);
const CURSOR_ALTA: Sitio = t(0x5ac);
const CURSOR_LUGAR: Sitio = t(0x5ad);
const CURSOR_PUNTA: Sitio = t(0x5ae);
const CURSOR_CAMBIO: Sitio = t(0x5b1);
const GIRO: Sitio = t(0x5de);
/// Curva de salida: modo, índice, dato, colores que se escriben y, desde el
/// cuarto, sus regiones.
const CURVA: Sitio = t(0x5e0);

// ---- LB y SCL: líneas y escalado ----
const LINEAS_FORMATO: Sitio = t(0x61a);
const LINEAS_MEMORIA: Sitio = t(0x61b);
/// Todo lo que cabe en una de sus tres partes.
const LINEAS_TODA: u32 = 0x1404;
const FILTRO_ELEGIR: Sitio = t(0x69a);
const FILTRO_DATO: Sitio = t(0x69b);
const ESCALA_MODO: Sitio = t(0x69c);
const ESCALA_TOMAS: Sitio = t(0x69d);
const ESCALA_BORDE: Sitio = t(0x69e);
const ESCALA_PASAR: Sitio = t(0x69f);
const ESCALA_AUTO: Sitio = t(0x6a1);
/// Horizontal: filtro, razón e inicio; vertical: lo mismo, después.
const ESCALA_H: Sitio = t(0x6a2);
const ESCALA_V: Sitio = t(0x6a5);
const ESCALA_CAMBIO: Sitio = t(0x6aa);
const ESCALA_AGUDA: Sitio = t(0x6ab);
const VISTA_INICIO: Sitio = t(0x6af);
const VISTA_TAMANO: Sitio = t(0x6b0);
/// Franjas negras a los lados y, después, arriba y abajo.
const FRANJAS: Sitio = t(0x6b1);

// ---- Energía, memoria y mezcla ----
const FRENTE_RELOJ: Sitio = t(0x65a);
const FRENTE_ENERGIA: Sitio = t(0x65d);
const FRENTE_ESTADO: Sitio = t(0x65f);
const DURACION_PIXEL: Sitio = t(0x67a);
const MARCA_CUAL: Sitio = t(0x67c);
const MARCA_URGENTE12: Sitio = t(0x67d);
const NIVEL_URGENTE: Sitio = t(0x67e);
const DORMIR: Sitio = t(0x67f);
const DORMIR_MARCAS: Sitio = t(0x680);
const CAMBIO_MEMORIA: Sitio = t(0x681);
/// Memoria de paso de cada tubería: cuánta (2:0) y ya repartida (4).
const REPARTO: Sitio = Sitio(2, 0xef, 1);
const MEZCLA: Sitio = t(0x6c7);
const AGOTADA: Sitio = t(0x6cb);
const CERROJO: Sitio = t(0x6cc);
/// Superficie, escalado, mezcla y que valga para todos.
const CERROJO_TODO: u32 = 1 | 1 << 28 | 1 << 29 | 1 << 31;

// ---- Tiempos y ajuste final ----
const TOTAL_CONTROL: Sitio = t(0x6dd);
const NEGRO: Sitio = t(0x6f0);
const INICIO_LECTURA: Sitio = t(0x706);
const AL_CUADRO: Sitio = t(0x709);
const CAMBIOS_CERROJO: Sitio = t(0x70e);
const CAMBIOS_MODO: Sitio = t(0x70f);
const COLORES_NEGROS: [Sitio; 3] = [t(0x717), t(0x719), t(0x71b)];
const AVISO_LINEA: Sitio = t(0x71d);
const AVISO_CONTROL: Sitio = t(0x71e);
const QUIETA: Sitio = t(0x736);
const FMT_COLORES: Sitio = t(0x745);
const FMT_FORMA: Sitio = t(0x746);
const FMT_TRAMADO: Sitio = t(0x747);
const FMT_RECORTE: Sitio = t(0x74e);
/// Las pantallas VGA de las salidas 4 y 5; las otras están donde siempre.
const VGA_5_6: Sitio = Sitio(1, 0x3a, 1);

// ---- Paquetes de HDMI ----
const AVI_ENVIAR: Sitio = dig(0x188c);
const AVI_LINEA: Sitio = dig(0x188d);
const AVI_DATOS: Sitio = dig(0x189c);
const GENERICOS_01: Sitio = dig(0x188e);
const GENERICOS_23: Sitio = dig(0x18ab);
const GENERICO_NUEVO: Sitio = dig(0x18c1);

/// De dónde sale el reloj de pantalla, para la orden del BIOS: su sintetizador.
const FUENTE_DFS: u8 = 8;
/// El mayor divisor de ese sintetizador.
const DIVISOR_MAXIMO: u32 = 62;

/// Este motor es una DCE 12.
pub fn es(p: Puerto) -> bool {
    p.g.version.0 == 12
}

// ---- Relojes ----

/// Los píxeles por milisegundo que traga una tubería: reduciendo lee más de lo
/// que muestra.
pub fn carga(e: &Encaje, pixel_khz: u32) -> u32 {
    let por = |v: u64, razon: u32| v * u64::from(razon.max(UNO)) / u64::from(UNO);
    por(por(u64::from(pixel_khz), e.h.razon), e.v.razon).min(u64::from(u32::MAX)) as u32
}

/// DISPCLK para `khz`, con el margen de AMD, y la referencia de DisplayPort.
/// Solo sube: el que hay puede hacerle falta a otra salida.
pub fn relojes(p: Puerto, atom: &mut Atom, khz: u32) -> R<()> {
    let pide = (u64::from(khz) * 115 / 100).min(u64::from(u32::MAX)) as u32;
    let pide = pide.max(p.g.oscilador_khz / DIVISOR_MAXIMO);
    if p.g.concedidos().0 >= pide {
        return Ok(());
    }
    let quedo = atom.reloj_de_pantalla(p.regs, pide, 0, FUENTE_DFS)?;
    if quedo < khz {
        return Err(falla!("no soportado: hacen falta {} kHz de reloj de pantalla y la gráfica da {}", khz, quedo));
    }
    // Con cero, la orden pone la de siempre.
    atom.reloj_de_pantalla(p.regs, 0, 1, FUENTE_DFS)?;
    p.g.anotar_concedido(0, quedo);
    p.g.anotar_concedido(1, quedo);
    Ok(())
}

// ---- Tiempos ----

/// Tapa con negro lo que sale, o lo destapa.
pub fn negro(p: Puerto, i: usize, si: bool) {
    if si {
        for r in COLORES_NEGROS {
            p.ex(r, 0, i, 0);
        }
        p.cx(AL_CUADRO, 0, i, 1 << 16, 1 << 16);
        p.cx(NEGRO, 0, i, 1 << 8, 1 << 8);
    } else {
        p.ex(NEGRO, 0, i, 0);
    }
}

/// Reloj de píxel y tiempos en marcha, en negro.
pub fn encender_tiempos(p: Puerto, atom: &mut Atom, c: &Camino, d: &Tiempos) -> R<()> {
    let (i, m) = (c.otg, &c.modo);
    if i >= 4 {
        p.cx(VGA_5_6, 0, i - 4, 1, 0);
    }
    // En negro antes de tocar nada: si no, los tiempos pueden quedar trabados.
    negro(p, i, true);
    atom.reloj_pixel(
        p.regs,
        &RelojPixel {
            reloj_100hz: c.simbolo_khz().saturating_mul(10),
            // En DisplayPort la misma orden programa el divisor.
            pll: if c.dp { 0xff } else { 20 + c.conexion.fisico as u8 },
            codificador: c.conexion.codificador,
            senal: c.senal(),
            banderas: 0,
            crtc: i as u8,
            color_profundo: if c.senal() == ModoSenal::Hdmi { c.colores.bits.saturating_sub(8) / 2 } else { 0 },
        },
    )?;
    if !c.dp {
        flujo::color_profundo(p, c.conexion.fisico, if c.hdmi { c.colores.bits } else { 8 });
    }
    let corto = |v: u32| v.min(0xffff) as u16;
    atom.tiempos_crtc(
        p.regs,
        &TiemposCrtc {
            crtc: i as u8,
            ancho: corto(m.ancho),
            h_blanco: corto(m.h_total - m.ancho),
            alto: corto(m.alto),
            v_blanco: corto(m.v_total - m.alto),
            h_sinc_desde: corto(m.h_sinc_inicio - m.ancho),
            h_sinc_ancho: corto(d.h_sinc),
            v_sinc_desde: corto(m.v_sinc_inicio - m.alto),
            v_sinc_ancho: corto(d.v_sinc),
            banderas: u16::from(!m.h_positivo) << 1 | u16::from(!m.v_positivo) << 2,
            senal: c.senal(),
        },
    )?;
    variable(p, i, d, None);
    // Empieza a llenar las líneas hasta diez antes de mostrar.
    p.cx(INICIO_LECTURA, 0, i, 1 << 8 | 0xff << 12, d.v_activo.min(10) << 12);
    ajuste_final(p, i, c.colores.bits);
    // El BIOS deja los cambios para otro momento: aquí entran al cuadro.
    p.cx(CAMBIOS_MODO, 0, i, 7, 0);
    p.cx(CAMBIOS_CERROJO, 0, i, 1 << 16, 0);
    atom.encender_crtc(p.regs, i as u8, true)?;
    negro(p, i, true);
    Ok(())
}

/// Detiene los tiempos y devuelve la memoria de paso.
pub fn detener(p: Puerto, atom: &mut Atom, i: usize) -> R<()> {
    negro(p, i, true);
    let r = atom.encender_crtc(p.regs, i as u8, false);
    if p.lx(REPARTO, 0, i) & 7 != 0 {
        p.cx(REPARTO, 0, i, 7, 0);
        let soltada = p.esperax("devolver la memoria de paso", REPARTO, 0, i, 1 << 4, 1 << 4, 35_000).map(drop);
        return r.and(soltada);
    }
    r
}

fn ajuste_final(p: Puerto, i: usize, bits: u8) {
    // Los colores ocupan todo el ancho del cable.
    p.cx(FMT_COLORES, 0, i, 1 | 1 << 4, 1 | u32::from(bits <= 8) << 4);
    // RGB, sin submuestreo.
    p.cx(FMT_FORMA, 0, i, 3 << 16 | 7 << 18, 0);
    // Por dentro van 10 bits: a 8 se trama; a 10 y a 12 no hay qué tramar.
    p.ex(FMT_TRAMADO, 0, i, if bits <= 8 { 1 << 8 | 1 << 11 | 1 << 14 | 1 << 15 } else { 0 });
    p.ex(FMT_RECORTE, 0, i, 0);
}

/// Cada cuadro dura entre lo del modo y `maximo` líneas; un cambio de
/// superficie lo acaba. `None` vuelve a la del modo.
pub fn variable(p: Puerto, i: usize, d: &Tiempos, maximo: Option<u32>) {
    let o = |r| inst(r, PASO_OTG, i);
    p.e(o(OTG_V_TOTAL_MIN), d.v_total - 1);
    p.e(o(OTG_V_TOTAL_MAX), maximo.unwrap_or(d.v_total).max(d.v_total) - 1);
    p.ex(TOTAL_CONTROL, 0, i, if maximo.is_some() { 1 | 1 << 4 } else { 0 });
    p.cx(QUIETA, 0, i, 0xffff, if maximo.is_some() { 0x180 } else { 0 });
}

/// Pide (o deja de pedir) una interrupción al empezar el blanqueo.
pub fn avisar_vsync(p: Puerto, i: usize, si: bool) {
    let linea = p.l(inst(OTG_V_BORRADO, PASO_OTG, i)) & 0x3fff;
    p.ex(AVISO_LINEA, 0, i, linea | (linea + 1) << 16);
    p.cx(AVISO_CONTROL, 0, i, 1 << 8 | 1 << 20 | 1 << 24, u32::from(si) << 8 | 1 << 20);
}

/// Empezó un blanqueo que se había pedido; lo deja atendido.
pub fn atender_vsync(p: Puerto, i: usize) -> bool {
    let v = p.lx(AVISO_CONTROL, 0, i);
    let llego = v & 1 << 8 != 0 && v & 1 << 16 != 0;
    if llego {
        p.cx(AVISO_CONTROL, 0, i, 1 << 20, 1 << 20);
    }
    llego
}

// ---- Tubería ----

/// Retiene los cambios para que entren juntos en un cuadro.
pub fn bloquear(p: Puerto, i: usize) {
    // En negro no hay cuadro que los tome.
    if p.lx(NEGRO, 0, i) & 1 == 0 {
        p.cx(CERROJO, 0, i, CERROJO_TODO, CERROJO_TODO);
    }
}

pub fn soltar(p: Puerto, i: usize) {
    p.cx(CERROJO, 0, i, CERROJO_TODO, 0);
}

/// Reloj, memoria de paso y marcas de la tubería `i`.
pub fn energizar(p: Puerto, i: usize) -> R<()> {
    p.cx(FRENTE_RELOJ, 0, i, 1 << 31, 1 << 31);
    if p.lx(REPARTO, 0, i) & 7 != 2 {
        p.cx(REPARTO, 0, i, 7, 2);
        p.esperax("repartir la memoria de paso", REPARTO, 0, i, 1 << 4, 1 << 4, 60_000)?;
    }
    // Lo más holgado: siempre con urgencia, y la memoria ni duerme ni cambia de
    // velocidad mientras se lee. Hay cuatro juegos, que se eligen por número.
    for juego in 0..4 {
        p.cx(MARCA_CUAL, 0, i, 7 | 7 << 8 | 7 << 15, juego | juego << 8 | juego << 15);
        p.ex(MARCA_URGENTE12, 0, i, 0xffff | 0xffff << 16);
        p.ex(NIVEL_URGENTE, 0, i, 0xffff | 0xffff << 16);
        p.cx(DORMIR, 0, i, 1 | 1 << 7, 1 | 1 << 7);
        p.ex(DORMIR_MARCAS, 0, i, 0xffff);
        p.cx(CAMBIO_MEMORIA, 0, i, 1 | 1 << 4 | 1 << 8 | 0x1_ffff << 15, 1 | 1 << 4 | 1 << 8 | 0x7fff << 15);
    }
    Ok(())
}

/// Escribe la dirección; entra entera al soltar el cerrojo.
pub fn direccion(p: Puerto, i: usize, dir: u64, inmediato: bool) {
    p.cx(CAMBIO, 0, i, CAMBIO_CERROJO, CAMBIO_CERROJO);
    p.cx(CAMBIO_CUANDO, 0, i, 1, u32::from(inmediato));
    p.ex(DIR_ALTA, 0, i, (dir >> 32) as u32 & 0xff);
    p.ex(DIR_BAJA, 0, i, dir as u32 & !0xff);
    p.cx(CAMBIO, 0, i, CAMBIO_CERROJO, 0);
}

pub fn cambio_pendiente(p: Puerto, i: usize) -> bool {
    p.lx(CAMBIO, 0, i) & CAMBIO_ESPERA != 0
}

/// Los bytes de una línea a la siguiente.
pub fn paso(p: Puerto, i: usize, bytes: u32) {
    p.ex(PASO, 0, i, bytes / 4);
}

/// El plano se puede mostrar con el reloj que hay.
pub fn revisar(p: Puerto, e: &Encaje, d: &Tiempos) -> R<()> {
    let (hay, pide) = (p.g.concedidos().0, carga(e, d.pixel_khz));
    if hay != 0 && pide > hay {
        return Err(falla!("no soportado: reducir tanto la imagen pide {} kHz de reloj de pantalla y hay {}; ponga el modo otra vez con ella", pide, hay));
    }
    Ok(())
}

/// Programa la tubería `i` entera para el plano de fondo.
pub fn programar(p: Puerto, i: usize, plano: &Plano, e: &Encaje, d: &Destino) -> R<()> {
    let s = &plano.superficie;
    p.cx(DURACION_PIXEL, 0, i, 0xffff, (1_000_000_000 / d.tiempos.pixel_khz.max(1)).min(0xffff));
    // Una sola tubería: su imagen pasa sin mezclarse. La primera no tiene a
    // quién dejar pasar.
    p.cx(MEZCLA, 0, i, 3 << 8 | 1 << 13 | 3 << 16 | 1 << 20, u32::from(i != 0) << 13 | 2 << 16);
    colores(p, i, s.formato);
    escalar(p, i, e, d.pantalla)?;

    let diez = s.formato == FormatoPixel::Xrgb2101010;
    p.ex(PLANO, 0, i, 1);
    // 32 bits por punto, en líneas, repitiendo los bits altos en los que faltan.
    p.cx(PLANO_CONTROL, 0, i, 3 | 7 << 8 | 0x1f << 20 | 1 << 31, 2 | u32::from(diez) << 8 | 1 << 31);
    p.ex(PLANO_ORDEN, 0, i, 0);
    for (k, v) in (0u32..).zip([0, 0, 0, 0, s.ancho, s.alto]) {
        p.ex(ZONA, k, i, v);
    }
    paso(p, i, s.paso);
    p.ex(GIRO, 0, i, 0);
    direccion(p, i, s.direccion, false);
    Ok(())
}

/// Los colores pasan como vienen, con 10 bits: solo los tocan la matriz y la curva.
fn colores(p: Puerto, i: usize, f: FormatoPixel) {
    p.ex(CSC_ENTRADA, 0, i, 0);
    p.ex(CSC_SALIDA, 0, i, 0);
    // La escala lleva el blanco de cada formato al del aparato.
    let escala = if f == FormatoPixel::Xrgb2101010 { 0x2008 } else { 0x2020 };
    const PASAR: u32 = 1 << 4;
    p.cx(ESCALA_COLOR, 0, i, PASAR, PASAR);
    for k in 1..4 {
        p.ex(ESCALA_COLOR, k, i, escala << 16);
    }
    p.cx(ESCALA_COLOR, 0, i, PASAR, 0);
    p.cx(GAMA_ENTRADA, 0, i, 1, 1);
    p.ex(DEGAMA, 0, i, 0);
    p.ex(LLAVE, 0, i, 0);
    p.cx(LINEAS_FORMATO, 0, i, 3 | 1 << 2 | 1 << 31, 1 << 2);
    p.cx(NORMAL, 0, i, 7, 3);
    for k in 0..3 {
        p.ex(RECORTE, k, i, 0x3ff0);
    }
    p.cx(REDONDEO, 0, i, 0xf, 0);
    p.ex(TRAMADO, 0, i, 0);
}

fn escalar(p: Puerto, i: usize, e: &Encaje, pantalla: (u32, u32)) -> R<()> {
    p.ex(LINEAS_MEMORIA, 0, i, LINEAS_TODA);
    p.ex(ESCALA_AGUDA, 0, i, 0);
    let (v, o) = (&e.vista, &e.destino);
    let resto = |total: u32, desde: u32, largo: u32| total.saturating_sub(desde.saturating_add(largo));
    p.ex(FRANJAS, 0, i, resto(pantalla.0, o.x, o.ancho) | o.x << 16);
    p.ex(FRANJAS, 1, i, resto(pantalla.1, o.y, o.alto) | o.y << 16);
    p.ex(ESCALA_PASAR, 0, i, 0);
    if e.escala() {
        p.ex(ESCALA_TOMAS, 0, i, e.v.tomas - 1 | (e.h.tomas - 1) << 8);
        p.cx(ESCALA_MODO, 0, i, 3 | 1 << 4, 1 | 1 << 4);
        // Fuera de la imagen se repite el borde.
        p.cx(ESCALA_BORDE, 0, i, 1, 1);
        p.ex(ESCALA_AUTO, 0, i, 0);
        for (sitio, eje) in [(ESCALA_H, &e.h), (ESCALA_V, &e.v)] {
            p.ex(sitio, 0, i, 0);
            p.ex(sitio, 1, i, eje.razon << 5);
            p.ex(sitio, 2, i, (eje.inicio & (UNO - 1)) << 5 | (eje.inicio >> 19) << 24);
        }
        cargar_filtros(p, i, &e.v, &e.h)?;
    } else {
        p.cx(ESCALA_MODO, 0, i, 3 | 1 << 4, 0);
    }
    p.ex(VISTA_INICIO, 0, i, v.y | v.x << 16);
    p.ex(VISTA_TAMANO, 0, i, v.alto | v.ancho << 16);
    if e.escala() {
        p.cx(ESCALA_CAMBIO, 0, i, 1 << 24, 1 << 24);
    }
    Ok(())
}

/// Hace `f` con una memoria de la tubería despierta: su bit que no la deja
/// dormir y los de su estado.
fn despierta(p: Puerto, i: usize, bit: u32, estado: u32, f: impl FnOnce()) -> R<()> {
    let antes = p.lx(FRENTE_ENERGIA, 0, i);
    p.ex(FRENTE_ENERGIA, 0, i, antes | bit);
    let r = p.esperax("dar energía a una memoria de la tubería", FRENTE_ESTADO, 0, i, estado, 0, 1_000).map(drop);
    if r.is_ok() {
        f();
    }
    p.ex(FRENTE_ENERGIA, 0, i, antes);
    r
}

/// Los filtros de color y de alfa, en 9 de sus 16 fases: las demás son su espejo.
fn cargar_filtros(p: Puerto, i: usize, v: &Eje, h: &Eje) -> R<()> {
    despierta(p, i, 1 << 8, 3 << 4, || {
        for (tipo, eje) in [(0, v), (4, v), (2, h), (5, h)] {
            let c = calculo::coeficientes(eje);
            // Las nuestras son 33 de 64: una de cada cuatro.
            for (fase, valores) in (0u32..).zip(c.chunks(eje.tomas as usize).step_by(4)) {
                for (par, dos) in (0u32..).zip(valores.chunks(2)) {
                    let [uno, otro] = [0, 1].map(|k| dos.get(k).map_or(0, |v| *v as u32 & 0x3fff));
                    p.ex(FILTRO_ELEGIR, 0, i, par | fase << 8 | tipo << 16);
                    p.ex(FILTRO_DATO, 0, i, uno | 1 << 15 | otro << 16 | 1 << 31);
                }
            }
        }
    })
}

/// Deja de leer memoria; entra con el cuadro siguiente.
pub fn vaciar(p: Puerto, i: usize) {
    encender_cursor(p, i, false);
    p.ex(PLANO, 0, i, 0);
}

/// La tubería de esta salida lee una superficie.
pub fn lee(p: Puerto, i: usize) -> bool {
    p.lx(PLANO, 0, i) & 1 != 0
}

pub fn olvidar_agotada(p: Puerto, i: usize) {
    p.cx(AGOTADA, 0, i, 1 << 8, 1 << 8);
}

/// Se quedó sin datos.
pub fn agotada(p: Puerto, i: usize) -> bool {
    p.lx(AGOTADA, 0, i) & 1 != 0
}

/// Lo que está leyendo, si es una superficie lineal de las conocidas.
pub fn superficie(p: Puerto, i: usize) -> Option<Superficie> {
    let l = |s| p.lx(s, 0, i);
    let control = l(PLANO_CONTROL);
    let formato = match (control & 3, control >> 8 & 7) {
        (2, 0) => FormatoPixel::Xrgb8888,
        (2, 1) => FormatoPixel::Xrgb2101010,
        _ => return None,
    };
    let corrida = (0..4).any(|k| p.lx(ZONA, k, i) != 0) || l(VISTA_INICIO) != 0;
    // Bytes u orden de colores cambiados, mosaico o giro.
    if !lee(p, i) || corrida || control >> 20 & 0x1f != 0 || l(PLANO_ORDEN) & 0xff3 != 0 || l(GIRO) & 7 != 0 {
        return None;
    }
    let tamano = l(VISTA_TAMANO);
    Some(Superficie {
        direccion: u64::from(l(DIR_ALTA) & 0xff) << 32 | u64::from(l(DIR_BAJA) & !0xff),
        ancho: tamano >> 16 & 0x3fff,
        alto: tamano & 0x3fff,
        paso: (l(PASO) & 0x7fff) * 4,
        formato,
    })
}

// ---- Color ----

/// La matriz de color, o ninguna; va antes de la curva.
pub fn matriz(p: Puerto, i: usize, coeficientes: Option<&[u32; 6]>) {
    if let Some(c) = coeficientes {
        (1u32..).zip(c).for_each(|(k, &v)| p.ex(MATRIZ, k, i, v));
    }
    p.ex(MATRIZ, 0, i, u32::from(coeficientes.is_some()));
}

/// Carga la curva de salida, o la quita. Los tres colores comparten regiones.
pub fn curva(p: Puerto, i: usize, curva: Option<&Curva>) -> R<()> {
    /// La curva cargada a mano.
    const PROPIA: u32 = 3;
    let Some(c) = curva else {
        p.ex(CURVA, 0, i, 0);
        return Ok(());
    };
    c.revisar()?;
    let puntos = [puntos_curva(&c.rojo), puntos_curva(&c.verde), puntos_curva(&c.azul)];
    let primero = puntos.iter().map(|v| v[0]).min().unwrap_or(0);
    let ultimo = puntos.iter().map(|v| v[PUNTOS_CURVA - 1]).max().unwrap_or(0);
    despierta(p, i, 1 << 5, 3 << 2, || {
        p.ex(CURVA, 4, i, flotante(1 << (32 - REGION_INICIAL), 12));
        p.ex(CURVA, 5, i, flotante(primero << REGION_INICIAL, 12));
        // Después del 2 se queda en el último valor.
        p.ex(CURVA, 6, i, flotante(1 << 33, 10));
        p.ex(CURVA, 7, i, flotante(ultimo, 10) << 16);
        for par in 0..8 {
            p.ex(CURVA, 8 + par, i, gama::region(2 * par) | gama::region(2 * par + 1) << 16);
        }
        p.ex(CURVA, 3, i, 7);
        p.ex(CURVA, 1, i, 0);
        for n in 0..PUNTOS_CURVA {
            let siguiente = (n + 1).min(PUNTOS_CURVA - 1);
            puntos.iter().for_each(|v| p.ex(CURVA, 2, i, flotante(v[n], 12)));
            puntos.iter().for_each(|v| p.ex(CURVA, 2, i, gama::diferencia(v[n], v[siguiente])));
        }
    })?;
    p.ex(CURVA, 0, i, PROPIA);
    Ok(())
}

// ---- Cursor ----

/// Lado máximo del cursor.
pub const LADO_CURSOR: u32 = 128;

/// El aparato no sabe de líneas con relleno ni de direcciones sueltas.
pub fn revisar_cursor(c: &ImagenCursor) -> R<()> {
    if c.paso > LADO_CURSOR || c.alto > LADO_CURSOR || c.ancho != c.paso || c.direccion % 4096 != 0 {
        return Err(falla!("cursor que esta gráfica no admite (64 o 128 de ancho sin relleno, hasta 128 de alto, en una página de 4 KiB): {:?}", c));
    }
    Ok(())
}

fn con_cerrojo_cursor(p: Puerto, i: usize, f: impl FnOnce()) {
    p.cx(CURSOR_CAMBIO, 0, i, 1 << 16, 1 << 16);
    f();
    p.cx(CURSOR_CAMBIO, 0, i, 1 << 16, 0);
}

pub fn imagen_cursor(p: Puerto, i: usize, c: &ImagenCursor) {
    con_cerrojo_cursor(p, i, || {
        // Clase 2: color con alfa premultiplicado.
        p.cx(CURSOR, 0, i, 1 << 4 | 3 << 8 | 1 << 16, 2 << 8);
        p.ex(CURSOR_LADOS, 0, i, c.alto - 1 | (c.ancho - 1) << 16);
        p.ex(CURSOR_ALTA, 0, i, (c.direccion >> 32) as u32 & 0xff);
        p.ex(CURSOR_BAJA, 0, i, c.direccion as u32);
    });
}

/// Pone el cursor en un punto de la superficie, con su punta.
pub fn mover_cursor(p: Puerto, i: usize, (x, punta_x): (u32, u32), (y, punta_y): (u32, u32)) {
    con_cerrojo_cursor(p, i, || {
        p.ex(CURSOR_LUGAR, 0, i, y & 0x3fff | (x & 0x3fff) << 16);
        p.ex(CURSOR_PUNTA, 0, i, punta_y & 0x7f | (punta_x & 0x7f) << 16);
    });
}

pub fn encender_cursor(p: Puerto, i: usize, si: bool) {
    con_cerrojo_cursor(p, i, || p.cx(CURSOR, 0, i, 1, u32::from(si)));
}

// ---- Paquetes de HDMI ----

/// El codificador `fe` deja de mandar paquetes.
pub fn sin_paquetes(p: Puerto, fe: usize) {
    p.cx(AVI_ENVIAR, 0, fe, 3, 0);
    p.ex(GENERICOS_01, 0, fe, 0);
    p.ex(GENERICOS_23, 0, fe, 0);
}

/// Pone el paquete `n`, o lo quita: el 0 es el de video, que tiene su lugar;
/// los demás son genéricos, y el del fabricante va en el primero.
pub fn paquete(p: Puerto, fe: usize, n: u32, bytes: Option<&[u8; 32]>) -> R<()> {
    let mut datos = [0; 32];
    if let Some(b) = bytes {
        datos[..29].copy_from_slice(&b[3..]);
    }
    if n == 0 {
        if let Some(b) = bytes {
            p.c(inst(AFMT_CONTROL, PASO_DIG, fe), 1, 1);
            for (k, v) in (0u32..4).zip(datos.chunks_exact(4)) {
                let version = if k == 3 { u32::from(b[1]) << 24 } else { 0 };
                p.ex(AVI_DATOS, k, fe, u32::from_le_bytes([v[0], v[1], v[2], if k == 3 { 0 } else { v[3] }]) | version);
            }
            p.cx(AVI_LINEA, 0, fe, 0x3f, 2);
        }
        p.cx(AVI_ENVIAR, 0, fe, 3, if bytes.is_some() { 3 } else { 0 });
        return Ok(());
    }
    let n = if n == 1 { 0 } else { n };
    if let Some(b) = bytes {
        flujo::guardar_paquete(p, fe, n, [b[0], b[1], b[2], 0], &datos)?;
    }
    let sitio = if n < 2 { GENERICOS_01 } else { GENERICOS_23 };
    let lugar = n % 2;
    let mascara = 3 << (4 * lugar) | 0x3f << (16 + 8 * lugar);
    p.cx(sitio, 0, fe, mascara, if bytes.is_some() { 3 << (4 * lugar) | 2 << (16 + 8 * lugar) } else { 0 });
    Ok(())
}

/// El genérico recién escrito entra completo en el siguiente cuadro; el
/// aparato solo lo cuida en el primero y el tercero.
pub fn estrenar_generico(p: Puerto, fe: usize, n: u32) {
    p.cx(GENERICO_NUEVO, 0, fe, 3 << 2, u32::from(n == 0) << 2 | u32::from(n == 2) << 3);
}

// ---- Lo que dejó el firmware ----

/// La configuración de una tubería, por rangos (primero, cuántos). La
/// dirección, la curva y los filtros van aparte, y el ajuste final con la salida.
const DE_TUBERIA: [(u32, u32); 14] = [
    (0x55b, 3),
    (0x560, 1),
    (0x563, 7),
    (0x576, 5),
    (0x581, 1),
    (0x594, 6),
    (0x59e, 9),
    (0x5de, 1),
    (0x61a, 2),
    (0x69c, 4),
    (0x6a1, 7),
    (0x6ab, 1),
    (0x6af, 4),
    (0x6c7, 1),
];

#[derive(Clone, Debug)]
pub struct Foto {
    registros: Vec<(u32, u32)>,
    direccion: u64,
}

impl Foto {
    pub fn tomar(p: Puerto, i: usize) -> Foto {
        Foto {
            registros: DE_TUBERIA.iter().flat_map(|&(r, n)| r..r + n).map(|r| (r, p.lx(t(r), 0, i))).collect(),
            direccion: u64::from(p.lx(DIR_ALTA, 0, i) & 0xff) << 32 | u64::from(p.lx(DIR_BAJA, 0, i) & !0xff),
        }
    }

    /// Vuelve a dejar la tubería como estaba.
    pub fn poner(&self, p: Puerto, i: usize) -> R<()> {
        energizar(p, i)?;
        self.registros.iter().for_each(|&(r, v)| p.ex(t(r), 0, i, v));
        if p.lx(ESCALA_MODO, 0, i) & 3 != 0 {
            // El firmware escalaba: sus filtros no se pueden leer, se calculan
            // otros para las mismas tomas y razones.
            let tomas = p.lx(ESCALA_TOMAS, 0, i);
            let eje = |sitio, tomas| Eje { razon: p.lx(sitio, 1, i) >> 5, inicio: 0, tomas };
            cargar_filtros(p, i, &eje(ESCALA_V, (tomas & 7) + 1), &eje(ESCALA_H, (tomas >> 8 & 0xf) + 1))?;
            p.cx(ESCALA_CAMBIO, 0, i, 1 << 24, 1 << 24);
        }
        // La curva que hubiera puesto este manejador se quita.
        curva(p, i, None)?;
        p.ex(PLANO, 0, i, 1);
        direccion(p, i, self.direccion, false);
        Ok(())
    }
}
