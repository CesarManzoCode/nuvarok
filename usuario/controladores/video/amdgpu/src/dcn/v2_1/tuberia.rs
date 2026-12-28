//! Una tubería: lee una superficie (HUBP), la convierte y escala (DPP) y la
//! entrega a la mezcla (MPC) que alimenta una salida (OPP).

use alloc::vec::Vec;

use super::calculo::{self, Cuadro, Encaje, Marcas, Relojes, Sincronia, Tiempos, UNO};
use super::flujo;
use super::registros::*;
use super::{doce, uno};
use crate::interfaz::{FormatoPixel, Superficie, R};

/// Un plano pedido: qué parte de qué superficie y dónde se ve.
#[derive(Clone, Copy, Debug)]
pub struct Plano {
    pub superficie: Superficie,
    pub origen: Cuadro,
    pub x: i32,
    pub y: i32,
    pub ancho: u32,
    pub alto: u32,
    /// Opacidad de todo el plano: 255 lo deja como es.
    pub alfa: u8,
    /// Su color no viene multiplicado por el alfa de cada píxel.
    pub recta: bool,
}

impl Plano {
    /// La superficie entera a pantalla completa.
    pub fn completo(s: &Superficie, ancho: u32, alto: u32) -> Plano {
        Plano { superficie: *s, origen: Cuadro { x: 0, y: 0, ancho: s.ancho, alto: s.alto }, x: 0, y: 0, ancho, alto, alfa: 255, recta: false }
    }
}

/// Todo lo que hace falta para programar una tubería de una salida.
pub struct Destino<'a> {
    pub otg: usize,
    pub pantalla: (u32, u32),
    pub tiempos: &'a Tiempos,
    pub relojes: &'a Relojes,
    pub sincronia: &'a Sincronia,
    pub marcas: &'a Marcas,
    /// Ancho del cursor, o 0.
    pub cursor: u32,
}

/// La superficie cabe en la memoria de video y el lector la puede leer.
pub fn revisar_superficie(p: Puerto, s: &Superficie) -> R<()> {
    // En unidades de 16 MiB; el tope incluye su última unidad. La DCE 12 no
    // los tiene: ahí cuenta lo que cabe en su registro de dirección.
    let (base, tope) = match doce::es(p) {
        true => (0, 1 << 40),
        false => (u64::from(p.l(FB_BASE) & 0xff_ffff) << 24, (u64::from(p.l(FB_TOPE) & 0xff_ffff) + 1) << 24),
    };
    let largo = u64::from(s.paso) * u64::from(s.alto);
    let cabe = s.direccion >= base && s.direccion.checked_add(largo).is_some_and(|f| f <= tope);
    let forma = s.ancho > 0 && s.alto > 0 && s.paso % 256 == 0 && s.paso / 4 >= s.ancho && s.paso / 4 <= 0x4000 && s.direccion % 256 == 0;
    if !cabe || !forma {
        return Err(falla!(
            "superficie que la pantalla no puede leer: {:x?} (memoria de video {:#x}..{:#x}; paso y dirección múltiplos de 256)",
            s, base, tope
        ));
    }
    Ok(())
}

/// Lo que todas las tuberías comparten: apertura de memoria, disposición y
/// forma de pedir.
#[derive(Clone, Copy, Debug)]
pub struct Compartido {
    /// La tubería de la que se copió, que ya lo tiene.
    de: Option<usize>,
    registros: [(u32, u32); 5],
    /// La apertura en la DCN 1.0, que la guarda en otros registros.
    apertura: Option<uno::Apertura>,
    pedir: u32,
}

const COMPARTIDOS: [u32; 5] = [HUBP_DISPOSICION, HUBP_APERTURA_BAJA, HUBP_APERTURA_ALTA, HUBP_TLB, HUBP_VMID];

impl Compartido {
    /// De la tubería `i`, que el firmware dejó andando.
    pub fn tomar(p: Puerto, i: usize) -> Compartido {
        Compartido {
            de: Some(i),
            registros: COMPARTIDOS.map(|r| (r, p.l(inst(r, PASO_HUBP, i)))),
            apertura: uno::es(p).then(|| uno::Apertura::tomar(p, i)),
            pedir: p.l(inst(HUBP_CONTROL, PASO_HUBP, i)) & 7 << 13,
        }
    }

    /// Sin ninguna andando: la memoria de video entera, sin traducir.
    pub fn propio(p: Puerto) -> Compartido {
        // La apertura va en unidades de 256 KiB; la memoria de video, de 16 MiB.
        let baja = (p.l(FB_BASE) & 0xff_ffff) << 6;
        let alta = (p.l(FB_TOPE) & 0xff_ffff) << 6 | 0x3f;
        let valores = [0, baja, alta, 1 | 3 << 3, 0];
        Compartido {
            de: None,
            registros: core::array::from_fn(|k| (COMPARTIDOS[k], valores[k])),
            apertura: uno::es(p).then(|| uno::Apertura::propia(p.l(FB_BASE) & 0xff_ffff, p.l(FB_TOPE) & 0xff_ffff)),
            pedir: 0,
        }
    }

    /// Ninguna tubería lo conserva: se perdió la energía.
    pub fn olvidar(&mut self) {
        self.de = None;
    }
}

/// Da energía y reloj a la tubería `i`. Lo que comparte con las demás se toma
/// de `modelo`.
pub fn energizar(p: Puerto, i: usize, modelo: Option<&Compartido>) -> R<()> {
    if doce::es(p) {
        return doce::energizar(p, i);
    }
    let permiso = p.l(PETICION_IP);
    // Desde la 3.1 hay uno por tubería; antes, dos.
    let uno = p.g.propio(|x| x.dominio).filter(|_| p.g.desde((3, 1, 2)));
    if let Some(dominio) = uno {
        if p.lx(dominio, 1, i) >> 30 != 0 {
            p.c(PETICION_IP, 1, 1);
            p.cx(dominio, 0, i, 1 << 8, 0);
            let r = p.esperax("encender una tubería", dominio, 1, i, 3 << 30, 0, 1_000);
            p.e(PETICION_IP, permiso);
            r?;
        }
        // La memoria intermedia se reparte: con pedidos sin tope una sola
        // tubería la tomaría toda.
        if let Some(control) = p.g.control_de_tuberia() {
            p.cx(control, 0, i, 1 << 10, 0);
        }
        flujo::repartir_intermedia(p, i)?;
    }
    let pares = if uno.is_some() { 0..0 } else { 2 * i..2 * i + 2 };
    for dominio in pares {
        let estado = inst(DOMINIO_ESTADO, 2, dominio);
        if p.l(estado) >> 30 != 0 {
            p.c(PETICION_IP, 1, 1);
            p.c(inst(DOMINIO_CONFIG, 2, dominio), 1 << 8, 0);
            let r = p.espera("encender una tubería", estado, 3 << 30, 0, 1_000);
            p.e(PETICION_IP, permiso);
            r?;
        }
    }
    let h = |r| inst(r, PASO_HUBP, i);
    p.c(h(HUBP_RELOJ), 1, 1);
    p.c(inst(DPP_CONTROL, PASO_DPP, i), 1 << 4, 1 << 4);
    if uno::es(p) {
        uno::reloj_entero(p, i);
    } else {
        p.e(h(HUBP_AJUSTE_DB), 1 << 8);
        p.e(h(HUBP_AJUSTE), 1 << 26);
    }
    if let Some(m) = modelo.filter(|m| m.de != Some(i)) {
        for (r, v) in m.registros {
            p.e(h(r), v);
        }
        if let Some(a) = &m.apertura {
            a.poner(p, i);
        }
        p.c(h(HUBP_CONTROL), 7 << 13, m.pedir);
    }
    Ok(())
}

/// El último cambio de dirección todavía no entró.
pub fn cambio_pendiente(p: Puerto, i: usize) -> bool {
    if doce::es(p) {
        return doce::cambio_pendiente(p, i);
    }
    p.l(inst(HUBP_CAMBIO, PASO_HUBP, i)) & CAMBIO_PENDIENTE != 0
}

/// Cambia solo los bytes de una línea a la siguiente.
pub fn paso(p: Puerto, i: usize, bytes: u32) {
    if doce::es(p) {
        return doce::paso(p, i, bytes);
    }
    p.c(inst(HUBP_PASO, PASO_HUBP, i), 0x3fff, bytes / 4 - 1);
}

/// Si un plano ya encajado se puede leer a tiempo.
pub fn revisar_plazos(p: Puerto, e: &Encaje, d: &Destino) -> R<()> {
    if doce::es(p) {
        return doce::revisar(p, e, d.tiempos);
    }
    calculo::plazos(e, d.tiempos, d.relojes, d.sincronia, d.marcas, d.cursor).map(drop)
}

/// Escribe la dirección: el cambio se toma con la escritura de la parte baja.
pub fn direccion(p: Puerto, i: usize, dir: u64, inmediato: bool) {
    if doce::es(p) {
        return doce::direccion(p, i, dir, inmediato);
    }
    let h = |r| inst(r, PASO_HUBP, i);
    p.c(h(HUBP_CAMBIO), CAMBIO_INMEDIATO, if inmediato { CAMBIO_INMEDIATO } else { 0 });
    p.e(h(HUBP_DIR_ALTA), (dir >> 32) as u32 & 0xffff);
    p.e(h(HUBP_DIR_BAJA), dir as u32);
}

fn formato(f: FormatoPixel) -> u32 {
    match f {
        FormatoPixel::Xrgb8888 | FormatoPixel::Argb8888 => 8,
        FormatoPixel::Xrgb2101010 => 10,
    }
}

/// Programa toda la tubería `i` para `plano`, ya encajado. Con la salida
/// bloqueada, para que entre entera en un solo cuadro.
pub fn programar(p: Puerto, i: usize, plano: &Plano, e: &Encaje, d: &Destino) -> R<()> {
    if doce::es(p) {
        return doce::programar(p, i, plano, e, d);
    }
    let plazos = calculo::plazos(e, d.tiempos, d.relojes, d.sincronia, d.marcas, d.cursor)?;
    let s = &plano.superficie;
    let h = |r| inst(r, PASO_HUBP, i);

    p.e(h(HUBP_FORMATO), formato(s.formato));
    p.c(h(HUBP_MOSAICO), 0x1f, 0);
    p.e(h(HUBP_PASO), s.paso / 4 - 1);
    let inicio = e.vista.x | e.vista.y << 16;
    let tamano = e.vista.ancho | e.vista.alto << 16;
    for (r, v) in [
        (HUBP_VISTA_INICIO, inicio),
        (HUBP_VISTA_TAMANO, tamano),
        (HUBP_VISTA2_INICIO, inicio),
        (HUBP_VISTA2_TAMANO, tamano),
    ] {
        p.e(h(r), v);
    }
    // Trozos de 8 KiB, mínimo 1 KiB; una línea por franja: la superficie es lineal.
    let pedidos = 3 << 8 | 3 << 11 | 1 << 16 | 3 << 18 | 5 << 20;
    p.e(h(HUBP_PEDIDOS), pedidos);
    p.e(h(HUBP_PEDIDOS_C), pedidos);
    p.e(h(HUBP_EXPANSION), 2 | 1 << 2 | 1 << 4 | 1 << 6);
    // Sin compresión, sin memoria protegida.
    p.e(h(HUBP_SUPERFICIE), 0);
    // Verde, azul y rojo a su canal; un solo plano de color.
    p.e(h(HUBP_RETORNO), 1 << 18 | 2 << 20 | 3 << 22);
    for (r, v) in plazos {
        p.e(h(r), v);
    }

    programar_dpp(p, i, plano, e, d);

    direccion(p, i, s.direccion, false);
    let mut control = (d.otg as u32) << 4;
    if uno::es(p) {
        uno::tras_sincronia(p, i, d.sincronia, d.tiempos.h_total, d.tiempos.v_activo);
    } else if d.sincronia.tras_sinc {
        control |= HUBP_VREADY_TRAS_SINC;
    }
    p.c(h(HUBP_CONTROL), HUBP_BORRAR | HUBP_APAGADO | 0xf << 4 | HUBP_VREADY_TRAS_SINC | HUBP_TTU_APAGADO | HUBP_AGOTADO_LIMPIAR, control);
    Ok(())
}

fn programar_dpp(p: Puerto, i: usize, plano: &Plano, e: &Encaje, d: &Destino) {
    let g = |r| inst(r, PASO_DPP, i);
    let alfa = plano.superficie.formato == FormatoPixel::Argb8888;
    p.e(g(DPP_FORMATO), formato(plano.superficie.formato));
    // Los colores de menos bits se completan repitiendo los altos: 255 es blanco pleno.
    p.e(g(DPP_CONVERSION), u32::from(alfa) << 8);
    for k in 0..3 {
        p.e(g(DPP_CONVERSION + 1 + k), 0);
        // 1.0 en el formato flotante del aparato.
        p.e(g(DPP_CONVERSION + 4 + k), 0x1f000);
    }
    p.e(g(DPP_LLAVE), 0);
    p.e(g(DPP_ALFA_2BITS), 0xffaa_5500);
    p.e(g(DPP_CURSOR_ESCALA), 0x3c00);
    // El color pasa sin tocar: la gama va después de mezclar.
    for r in [COLOR_CONTROL, COLOR_ICSC, COLOR_GAMUT, COLOR_DGAM, COLOR_BLND, COLOR_SHAPER, COLOR_3D] {
        p.e(g(r), 0);
    }
    p.e(g(COLOR_HDR), 0x1f000);
    if p.g.desde((3, 0, 0)) {
        // Lo que desde la 3.0 va entre el formato y el escalador, sin usar.
        for r in [SIN_ALFA, ANTES_GAMA, CON_ALFA] {
            p.ex(r, 0, i, 0);
        }
        let control = if p.g.version.0 == 4 { Sitio(2, 0xd67, PASO_DPP) } else { Sitio(2, 0xd20, PASO_DPP) };
        p.ex(control, 0, i, 0);
    }

    if uno::es(p) {
        uno::colores(p, i);
    }

    p.e(g(ESC_AUTO), 0);
    p.e(g(ESC_CONTROL), 0);
    p.e(g(ESC_SOBRE_LR), 0);
    p.e(g(ESC_SOBRE_TB), 0);
    p.e(g(ESC_DEST_INICIO), e.destino.x | e.destino.y << 16);
    p.e(g(ESC_DEST_TAMANO), e.destino.ancho | e.destino.alto << 16);
    p.e(g(ESC_MPC_TAMANO), d.pantalla.0 | d.pantalla.1 << 16);
    p.e(g(LB_FORMATO), u32::from(alfa) << 4);
    p.e(g(LB_MEMORIA), 63 << 8);
    if !e.escala() {
        p.c(g(ESC_MODO), 7, 0);
        return;
    }
    p.e(g(ESC_NEGRO), 0);
    p.e(g(ESC_REPLICA), 0);
    p.e(g(ESC_2TOMAS), 0);
    p.e(g(ESC_H_RAZON), e.h.razon << 5);
    p.e(g(ESC_H_INICIO), partido(e.h.inicio));
    p.e(g(ESC_V_RAZON), e.v.razon << 5);
    p.e(g(ESC_V_INICIO), partido(e.v.inicio));
    p.e(g(ESC_V_INICIO2), partido(e.v.inicio + e.v.razon));
    let (tv, th) = (e.v.tomas - 1, e.h.tomas - 1);
    p.e(g(ESC_TOMAS), tv | th << 4 | tv << 8 | th << 12);
    cargar_filtro(p, i, 0, &e.v);
    cargar_filtro(p, i, 1, &e.h);
    // Los coeficientes entran en la memoria que no se está usando; al cambiar
    // de memoria se estrenan todos juntos.
    let actual = p.l(g(ESC_MODO)) >> 12 & 1;
    p.e(g(ESC_MODO), 1 | (actual ^ 1) << 8);
}

/// 19 bits de fracción pasados a los campos del registro: 24 de fracción y la parte entera.
fn partido(v: u32) -> u32 {
    (v & (UNO - 1)) << 5 | (v >> 19) << 24
}

/// `tipo`: 0 vertical, 1 horizontal.
pub fn cargar_filtro(p: Puerto, i: usize, tipo: u32, eje: &calculo::Eje) {
    let g = |r| inst(r, PASO_DPP, i);
    let c = calculo::coeficientes(eje);
    let n = eje.tomas as usize;
    for (fase, valores) in c.chunks(n).enumerate() {
        for (par, dos) in valores.chunks(2).enumerate() {
            p.e(g(ESC_COEF_ELEGIR), par as u32 | (fase as u32) << 8 | tipo << 16);
            let impar = dos.get(1).copied().unwrap_or(0);
            p.e(g(ESC_COEF_DATO), dos[0] as u32 & 0x3fff | 1 << 15 | (impar as u32 & 0x3fff) << 16 | 1 << 31);
        }
    }
}

/// Deja de leer memoria: borra la tubería y espera que terminen sus pedidos.
pub fn vaciar(p: Puerto, i: usize) -> R<()> {
    if doce::es(p) {
        doce::vaciar(p, i);
        return Ok(());
    }
    let h = |r| inst(r, PASO_HUBP, i);
    if p.l(h(HUBP_RELOJ)) & 1 == 0 {
        return Ok(());
    }
    p.c(h(CURSOR_CONTROL), 1, 0);
    p.c(inst(DPP_CURSOR, PASO_DPP, i), 1, 0);
    p.c(h(HUBP_CONTROL), HUBP_BORRAR | HUBP_TTU_APAGADO | HUBP_AGOTADO_LIMPIAR, HUBP_BORRAR | HUBP_TTU_APAGADO);
    p.espera("vaciar los pedidos de una tubería", h(HUBP_CONTROL), HUBP_SIN_PEDIDOS, HUBP_SIN_PEDIDOS, 50_000).map(drop)
}

/// Quita el reloj a una tubería ya vaciada y fuera de la mezcla.
pub fn apagar(p: Puerto, i: usize) {
    if doce::es(p) {
        // Devuelve su memoria cuando ya no corren sus tiempos (`doce::detener`).
        return;
    }
    p.c(inst(HUBP_CONTROL, PASO_HUBP, i), HUBP_APAGADO, HUBP_APAGADO);
    p.c(inst(HUBP_RELOJ, PASO_HUBP, i), 1, 0);
    p.c(inst(DPP_CONTROL, PASO_DPP, i), 1 << 4, 0);
}

/// Conecta a la salida `opp` las tuberías de `capas` (de abajo hacia arriba)
/// con su opacidad, si traen alfa por píxel y si su color viene sin multiplicar.
pub fn mezclar(p: Puerto, opp: usize, capas: &[(usize, u8, bool, bool)]) {
    let mut debajo = MPCC_NADIE;
    for &(i, alfa, por_pixel, recta) in capas {
        let m = |r| inst(r, PASO_MPCC, i);
        let primera = debajo == MPCC_NADIE;
        // Alfa: 0 por píxel, 1 por píxel y global a la vez, 2 solo global.
        let clase = match (por_pixel && !primera, alfa) {
            (false, _) => 2,
            (true, 255) => 0,
            (true, _) => 1,
        };
        let opaco = if primera { 255 } else { u32::from(alfa) };
        // Color ya multiplicado por su alfa solo si el alfa viene en el píxel.
        let control = if primera { 2 } else { 3 }
            | clase << 4
            | u32::from(por_pixel && !primera && !recta) << 6
            | 4 << 8
            | opaco << 16
            | if clase == 1 { opaco << 24 } else { 0xff << 24 };
        p.e(m(MPCC_ABAJO), debajo);
        p.e(m(MPCC_CONTROL), control);
        p.e(m(MPCC_ESTEREO), 0);
        for r in [MPCC_GANANCIA_ARRIBA, MPCC_GANANCIA_DENTRO, MPCC_GANANCIA_FUERA] {
            p.e(m(r), 0x1f000);
        }
        for r in [MPCC_FONDO_R, MPCC_FONDO_G, MPCC_FONDO_B] {
            p.e(m(r), 0);
        }
        p.e(m(MPCC_ARRIBA), i as u32);
        p.e(m(MPCC_OPP), opp as u32);
        p.e(m(MPCC_CERROJO), opp as u32);
        debajo = i as u32;
    }
    p.e(inst(MPC_SALIDA, PASO_MPC_SALIDA, opp), debajo);
}

/// Saca de la mezcla la tubería `i`; surte efecto en el próximo cambio de cuadro.
pub fn sacar(p: Puerto, i: usize) {
    let m = |r| inst(r, PASO_MPCC, i);
    p.e(m(MPCC_ARRIBA), MPCC_NADIE);
    p.e(m(MPCC_ABAJO), MPCC_NADIE);
    p.e(m(MPCC_OPP), MPCC_NADIE);
    p.e(m(MPCC_CERROJO), MPCC_NADIE);
}

/// Las tuberías que alimentan una salida, de abajo hacia arriba, según el aparato.
pub fn conectadas(p: Puerto, opp: usize) -> Vec<usize> {
    let mut orden = Vec::new();
    if doce::es(p) {
        // Cada salida tiene la suya.
        orden.extend(doce::lee(p, opp).then_some(opp));
        return orden;
    }
    let mut m = p.l(inst(MPC_SALIDA, PASO_MPC_SALIDA, opp)) & 0xf;
    // Cada mezclador se mira una vez: el firmware deja en `MPCC_ABAJO` un 0
    // que no usa, y seguirlo daría vueltas sobre la misma tubería.
    for _ in 0..p.g.tuberias {
        if m as usize >= p.g.tuberias {
            break;
        }
        let arriba = p.l(inst(MPCC_ARRIBA, PASO_MPCC, m as usize)) & 0xf;
        if (arriba as usize) < p.g.tuberias && !orden.contains(&(arriba as usize)) {
            orden.insert(0, arriba as usize);
        }
        if p.l(inst(MPCC_CONTROL, PASO_MPCC, m as usize)) & 3 != MPCC_MEZCLA {
            break;
        }
        m = p.l(inst(MPCC_ABAJO, PASO_MPCC, m as usize)) & 0xf;
    }
    orden
}

/// Borra el aviso de «se quedó sin datos»: cuenta lo que pase desde aquí.
pub fn olvidar_agotada(p: Puerto, i: usize) {
    if doce::es(p) {
        return doce::olvidar_agotada(p, i);
    }
    let control = inst(HUBP_CONTROL, PASO_HUBP, i);
    p.c(control, HUBP_AGOTADO_LIMPIAR, HUBP_AGOTADO_LIMPIAR);
    p.c(control, HUBP_AGOTADO_LIMPIAR, 0);
}

/// Los bits de «se quedó sin datos» de una tubería.
pub fn agotada(p: Puerto, i: usize) -> bool {
    if doce::es(p) {
        return doce::agotada(p, i);
    }
    p.l(inst(HUBP_CONTROL, PASO_HUBP, i)) & HUBP_AGOTADO != 0
}

/// Lo que esa tubería está leyendo, si es una superficie lineal de las conocidas.
pub fn superficie(p: Puerto, i: usize) -> Option<Superficie> {
    if doce::es(p) {
        return doce::superficie(p, i);
    }
    let h = |r| p.l(inst(r, PASO_HUBP, i));
    let tamano = h(HUBP_VISTA_TAMANO);
    let formato = match h(HUBP_FORMATO) & 0x7f {
        8 => FormatoPixel::Xrgb8888,
        10 => FormatoPixel::Xrgb2101010,
        _ => return None,
    };
    // Mosaico, compresión, giro o colores en otro orden: no se puede describir.
    let raro = h(HUBP_MOSAICO) & 0x1f != 0
        || h(HUBP_SUPERFICIE) & 2 != 0
        || h(HUBP_FORMATO) & (7 << 8) != 0
        || h(HUBP_VISTA_INICIO) != 0
        || h(HUBP_RETORNO) >> 20 & 0xf != 0xe;
    if raro {
        return None;
    }
    Some(Superficie {
        direccion: u64::from(h(HUBP_DIR_ALTA) & 0xffff) << 32 | u64::from(h(HUBP_DIR_BAJA)),
        ancho: tamano & 0x3fff,
        alto: tamano >> 16 & 0x3fff,
        paso: ((h(HUBP_PASO) & 0x3fff) + 1) * 4,
        formato,
    })
}

/// Encaja un plano en la pantalla.
pub fn encajar(plano: &Plano, pantalla: (u32, u32)) -> R<Option<Encaje>> {
    let (o, s) = (&plano.origen, &plano.superficie);
    let dentro = |ini: u32, largo: u32, total: u32| ini.checked_add(largo).is_some_and(|f| f <= total);
    if !dentro(o.x, o.ancho, s.ancho) || !dentro(o.y, o.alto, s.alto) {
        return Err(falla!("el origen {:?} se sale de la superficie de {}x{}", o, s.ancho, s.alto));
    }
    calculo::encajar(*o, plano.x, plano.y, plano.ancho, plano.alto, pantalla)
}
