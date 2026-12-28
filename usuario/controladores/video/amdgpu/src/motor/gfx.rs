//! Motor gráfico GC 9 a 12: lo que hay entre cargar el microcódigo y poder dar
//! de alta las colas, y cómo se detiene y se reinicia.

use super::acceso::{Acceso, desempacar};
use super::limpio;
use super::microcodigo::{self, FIN_DE_GRUPO, ListaRlc};
use super::nbio::Puente;
use super::perfil::{Gen, Perfil};
use super::tablas::gc;
use crate::gfx::v9::dibujo::rdna::Medidas;
use crate::gpu::anillo::{AnilloMotor, CAMPANA_GRAFICOS, CAMPANA_ULTIMA_COMPUTO, LARGO};
use crate::gpu::paquetes::pm4;
use crate::gpu::registros::{Reg, poner32};
use crate::interfaz::{Anillo, Bloque, Bufer, Falla, Microcodigo, Motor, R};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

const PLAZO_US: u64 = 1_000_000;
/// Última campana de las colas gráficas, en palabras.
const CAMPANA_ULTIMA_GRAFICOS: u32 = 2 * 0xff;
/// GRBM_GFX_INDEX: a todas las unidades.
const TODAS: u32 = 1 << 31 | 1 << 30 | 1 << 29;

// CP_ME_CNTL
const ME_DETENIDO: u32 = 1 << 28;
const PFP_DETENIDO: u32 = 1 << 26;
const CE_DETENIDO: u32 = 1 << 24;
// CP_MEC_CNTL
const MEC_DETENIDO: u32 = 1 << 30 | 1 << 28;
// CP_MEC_RS64_CNTL
const RS64_REINICIO: u32 = 0xf << 16;
const RS64_ACTIVAS: u32 = 0xf << 26;
const RS64_DETENIDO: u32 = 1 << 30;
const RS64_OLVIDAR: u32 = 1 << 4;
/// Contexto ocupado, contexto vacío, cómputo ocupado y motor ocioso.
const AVISOS_DE_AHORRO: u32 = 0xf << 18;
/// Fin de trabajo, y órdenes o registros que un cliente no puede usar.
pub const AVISOS: u32 = 1 << 26 | 1 << 24 | 1 << 23 | 1 << 22;

impl Acceso<'_> {
    /// A qué cola van los registros de colas, y a qué VMID los de sombreadores.
    pub fn elegir(&self, me: u32, tuberia: u32, cola: u32, vmid: u32) {
        self.escribir(gc::GRBM_GFX_CNTL, tuberia & 3 | (me & 3) << 2 | (vmid & 0xf) << 4 | (cola & 7) << 8);
    }

    fn unidad(&self, motor: u32, arreglo: u32) {
        self.escribir(gc::GRBM_GFX_INDEX, 1 << 30 | motor << 16 | arreglo << 8);
    }

    fn todas(&self) {
        self.escribir(gc::GRBM_GFX_INDEX, TODAS);
    }

    fn bits(&self, r: super::acceso::Rg, bits: u32, puestos: bool) {
        self.cambiar(r, bits, if puestos { bits } else { 0 });
    }
}

fn mascara(n: u32) -> u32 {
    1u32.checked_shl(n).map_or(u32::MAX, |v| v - 1)
}

/// Motores de sombreado según GB_ADDR_CONFIG.
fn motores(a: &Acceso) -> u32 {
    let campo = if a.gen_ == Gen::G12 { 0xf } else { 3 };
    1 << (a.leer(gc::GB_ADDR_CONFIG) >> 19 & campo).min(4)
}

/// Unidades (CU en GCN, pares de CU en RDNA) apagadas del arreglo elegido.
fn apagadas(a: &Acceso) -> u32 {
    (a.leer(gc::CC_GC_SHADER_ARRAY_CONFIG) | a.leer(gc::GC_USER_SHADER_ARRAY_CONFIG)) >> 16
}

/// Lo que el aparato tiene encendido, para el informe.
pub fn configuracion(a: &Acceso, p: &Perfil) -> String {
    let direcciones = a.leer(gc::GB_ADDR_CONFIG);
    let salidas = a.leer(gc::CC_RB_BACKEND_DISABLE) | a.leer(gc::GC_USER_RB_BACKEND_DISABLE);
    let mut s = format!("GB_ADDR_CONFIG {direcciones:#x}, {} motor(es) de sombreado, RB apagados {salidas:#x}", motores(a));
    let Some(r) = p.reparto else { return s };
    let unidad = if a.gen_ == Gen::G9 { "CU" } else { "WGP" };
    let mut total = 0;
    for se in 0..r.motores {
        for sa in 0..r.arreglos {
            a.unidad(se, sa);
            total += (!apagadas(a) & mascara(r.unidades)).count_ones();
        }
    }
    a.todas();
    let _ = write!(s, ", {total} de {} {unidad}", r.motores * r.arreglos * r.unidades);
    s
}

/// Lo que el dibujo de RDNA necesita saber de las unidades que hay.
pub fn medidas(a: &Acceso, p: &Perfil) -> R<Medidas> {
    let r = p.reparto.ok_or_else(|| Falla::nueva("la tabla del chip no dice cuántas unidades tiene: sin eso no se dibuja"))?;
    let mut menos = u32::MAX;
    for se in 0..r.motores {
        for sa in 0..r.arreglos {
            a.unidad(se, sa);
            let quedan = (!apagadas(a) & mascara(r.unidades)).count_ones();
            // Un arreglo apagado entero no cuenta.
            if quedan > 0 {
                menos = menos.min(quedan);
            }
        }
    }
    a.todas();
    if menos == u32::MAX {
        return Err(Falla::nueva("ningún arreglo del motor gráfico tiene unidades encendidas"));
    }
    Ok(Medidas {
        motores: r.motores,
        salidas: r.motores * r.salidas,
        tuberias: 1 << (a.leer(gc::GB_ADDR_CONFIG) & 7),
        // Cada par son dos.
        unidades: 2 * menos,
    })
}

fn avisos_de_ahorro(a: &Acceso, puestos: bool) {
    a.bits(gc::CP_INT_CNTL_RING0, AVISOS_DE_AHORRO, puestos);
}

/// Detiene los procesadores de órdenes de gráficos y de cómputo. El de colas
/// (MES) lo detiene `mes`.
pub fn detener(a: &Acceso, rs64: bool) {
    let graficos = ME_DETENIDO | PFP_DETENIDO | if a.gen_ <= Gen::G103 { CE_DETENIDO } else { 0 };
    a.bits(gc::CP_ME_CNTL, graficos, true);
    if rs64 {
        let puestos = RS64_REINICIO | RS64_DETENIDO | RS64_OLVIDAR;
        a.cambiar(gc::CP_MEC_RS64_CNTL, puestos | RS64_ACTIVAS, puestos);
    } else {
        a.bits(gc::CP_MEC_CNTL, MEC_DETENIDO, true);
    }
    a.pausa_us(50);
}

/// Espera a que el RLC haya repartido el microcódigo que el PSP le dejó.
pub fn esperar_autocarga(a: &Acceso, p: &Perfil) -> R<()> {
    let r = match p.gc {
        // En estos chips el estado está en otro registro.
        (11, 0, 1 | 4) | (11, 5 | 7, _) => gc::RLC_RLCS_BOOTLOAD_STATUS_gc_11_0_1,
        _ => gc::RLC_RLCS_BOOTLOAD_STATUS,
    };
    a.esperar("RLC: microcódigo repartido", r, 1 << 31, 1 << 31, PLAZO_US)?;
    a.esperar("CP ocioso tras repartir el microcódigo", gc::CP_STAT, u32::MAX, 0, PLAZO_US)?;
    Ok(())
}

/// Pone el punto de entrada de los procesadores RS64 y los reinicia.
pub fn preparar_rs64(a: &Acceso, todos: &[Microcodigo]) -> R<()> {
    for (papel, baja, alta, reinicio) in [
        ("pfp", gc::CP_PFP_PRGRM_CNTR_START, gc::CP_PFP_PRGRM_CNTR_START_HI, 3 << 18),
        ("me", gc::CP_ME_PRGRM_CNTR_START, gc::CP_ME_PRGRM_CNTR_START_HI, 3 << 20),
    ] {
        let inicio = microcodigo::inicio_rs64(todos, papel)? >> 2;
        for tuberia in 0..2 {
            a.elegir(0, tuberia, 0, 0);
            a.par(baja, alta, inicio);
        }
        a.elegir(0, 0, 0, 0);
        a.bits(gc::CP_ME_CNTL, reinicio, true);
        a.bits(gc::CP_ME_CNTL, reinicio, false);
    }
    let inicio = microcodigo::inicio_rs64(todos, "mec")? >> 2;
    for tuberia in 0..4 {
        a.elegir(1, tuberia, 0, 0);
        a.par(gc::CP_MEC_RS64_PRGRM_CNTR_START, gc::CP_MEC_RS64_PRGRM_CNTR_START_HI, inicio);
    }
    a.elegir(0, 0, 0, 0);
    a.bits(gc::CP_MEC_RS64_CNTL, RS64_REINICIO, true);
    a.bits(gc::CP_MEC_RS64_CNTL, RS64_REINICIO, false);
    Ok(())
}

/// En RDNA los programas usan las direcciones de siempre de unos registros que
/// cambiaron de sitio: la CAM del GRBM las lleva a las nuevas. `bases` son las
/// del bloque gráfico.
pub fn redirigir(a: &Acceso, p: &Perfil, bases: &[u32]) -> R<()> {
    /// Un valor que el registro no puede traer de antes.
    const PRUEBA: u32 = 0xdead_beef;
    if !matches!(a.gen_, Gen::G10 | Gen::G103) || matches!(p.gc, (10, 3, 1 | 3 | 6 | 7)) {
        return Ok(());
    }
    let antes = a.leer(gc::VGT_ESGS_RING_SIZE);
    a.escribir(gc::VGT_ESGS_RING_SIZE, 0);
    a.escribir(gc::VGT_ESGS_RING_SIZE_UMD, PRUEBA);
    if a.leer(gc::VGT_ESGS_RING_SIZE) == PRUEBA {
        a.escribir(gc::VGT_ESGS_RING_SIZE_UMD, antes);
        return Ok(());
    }
    a.escribir(gc::VGT_ESGS_RING_SIZE, antes);
    let absoluta = |r: super::acceso::Rg| {
        let r = r.en(a.gen_);
        bases
            .get(r.1)
            .and_then(|b| b.checked_add(r.2))
            .filter(|d| *d <= 0xffff)
            .ok_or_else(|| Falla::nueva(format!("CAM del GRBM: {r:?} no cabe en 16 bits con las bases {bases:x?}")))
    };
    let pares = [
        (gc::VGT_TF_RING_SIZE_UMD, gc::VGT_TF_RING_SIZE),
        (gc::VGT_TF_MEMORY_BASE_UMD, gc::VGT_TF_MEMORY_BASE),
        (gc::VGT_TF_MEMORY_BASE_HI_UMD, gc::VGT_TF_MEMORY_BASE_HI),
        (gc::VGT_HS_OFFCHIP_PARAM_UMD, gc::VGT_HS_OFFCHIP_PARAM),
        (gc::VGT_ESGS_RING_SIZE_UMD, gc::VGT_ESGS_RING_SIZE),
        (gc::VGT_GSVS_RING_SIZE_UMD, gc::VGT_GSVS_RING_SIZE),
        (gc::SPI_CONFIG_CNTL_REMAP, gc::SPI_CONFIG_CNTL),
    ];
    a.escribir(gc::GRBM_CAM_INDEX, 0);
    for (de, a_donde) in pares {
        let dato = absoluta(de)? | absoluta(a_donde)? << 16;
        // El índice avanza solo con cada dato.
        a.escribir(gc::GRBM_CAM_DATA_UPPER, 0);
        a.escribir(gc::GRBM_CAM_DATA, dato);
    }
    Ok(())
}

/// Configuración que no depende del microcódigo ni de las colas.
pub fn constantes(a: &Acceso, p: &Perfil) {
    // Un registro que no contesta se da por perdido tras 255 ciclos, no nunca.
    a.cambiar(gc::GRBM_CNTL, 0xff, 0xff);
    if a.gen_ != Gen::G9 {
        // Los contadores de oclusión, repartidos entre las tuberías gráficas o
        // todos en la primera.
        let tuberias = if a.gen_ == Gen::G103 { 2 } else { 1 };
        a.cambiar(gc::DB_RING_CONTROL, 3, if tuberias > 1 { 0 } else { 1 });
    }
    // Direcciones de 64 bits y accesos sin alinear; en RDNA además la búsqueda
    // adelantada de instrucciones, y en RDNA 1 y 2 todos los reintentos.
    let memoria = match a.gen_ {
        Gen::G9 => 3 << 3 | if p.reintenta() { 0 } else { 1 << 12 },
        _ => 3 << 2 | 3 << 14,
    };
    for vmid in 0..16 {
        a.elegir(0, 0, 0, vmid);
        a.escribir(gc::SH_MEM_CONFIG, memoria);
        // Ventanas privada y compartida de los sombreadores (bits 63 a 48),
        // fuera de lo que se puede mapear.
        a.escribir(gc::SH_MEM_BASES, if vmid == 0 { 0 } else { 0x1000 | 0x2000 << 16 });
    }
    a.elegir(0, 0, 0, 0);
    if a.gen_ != Gen::G12 {
        // La memoria interna compartida no se le da a ningún cliente.
        for vmid in 1..16 {
            for (r, n) in [(gc::GDS_VMID0_BASE, 2 * vmid), (gc::GDS_VMID0_SIZE, 2 * vmid), (gc::GDS_GWS_VMID0, vmid), (gc::GDS_OA_VMID0, vmid)] {
                r.en(a.gen_).mas(n).escribir(a.regs, 0);
            }
        }
    }
}

/// Deja el estado limpio en `memoria` y se lo dice al RLC, que con él guarda y
/// repone los contextos.
fn dar_estado_limpio(a: &Acceso, reparto: u32, memoria: &dyn Bufer) -> R<()> {
    let v = limpio::para_rlc(a.gen_, reparto);
    if v.len().saturating_mul(4) > memoria.largo() {
        return Err(Falla::nueva(format!("el estado limpio ({} palabras) no cabe en {} bytes", v.len(), memoria.largo())));
    }
    for (i, &x) in v.iter().enumerate() {
        poner32(memoria, i * 4, x);
    }
    crate::gpu::registros::vaciar_hdp(a.regs);
    a.par(gc::RLC_CSIB_ADDR_LO, gc::RLC_CSIB_ADDR_HI, memoria.direccion() & !3);
    a.escribir(gc::RLC_CSIB_LENGTH, v.len() as u32);
    Ok(())
}

/// El RLC de GCN 5 se detiene, se configura y se arranca. Devuelve lo que no
/// cumplió al detenerse: no impide seguir.
pub fn arrancar_rlc_gcn(a: &Acceso, p: &Perfil, todos: &[Microcodigo], memoria: &dyn Bufer) -> R<Option<Falla>> {
    a.cambiar(gc::RLC_CNTL, 1, 0);
    avisos_de_ahorro(a, false);
    let arreglos = p.reparto.map_or(1, |r| r.arreglos);
    let mut aviso = None;
    for se in 0..motores(a) {
        for sa in 0..arreglos {
            a.unidad(se, sa);
            if let Err(f) = a.esperar("RLC: línea serie de las CU libre", gc::RLC_SERDES_CU_MASTER_BUSY, u32::MAX, 0, 100_000) {
                aviso.get_or_insert(f);
            }
        }
    }
    a.todas();
    if let Err(f) = a.esperar("RLC: línea serie del resto libre", gc::RLC_SERDES_NONCU_MASTER_BUSY, 0xd_ffff, 0, 100_000) {
        aviso.get_or_insert(f);
    }
    a.escribir(gc::RLC_CGCG_CGLS_CTRL, 0);
    dar_estado_limpio(a, 0, memoria)?;
    if microcodigo::rlc_guarda(todos)? {
        if matches!(p.gc, (9, 2, 1 | 2)) {
            dar_lista_rlc(a, &microcodigo::lista_rlc(todos)?)?;
        }
        a.cambiar(gc::RLC_SRM_CNTL, 1, 1);
    }
    a.cambiar(gc::RLC_SPM_MC_CNTL, 0xf, 0xf);
    a.cambiar(gc::RLC_CNTL, 1, 1);
    a.pausa_us(50);
    Ok(aviso)
}

/// Vega 12 y Raven 2: los registros que el RLC guarda y repone. Los que están
/// detrás de un índice van aparte: cada índice distinto ocupa un lugar.
fn dar_lista_rlc(a: &Acceso, l: &ListaRlc) -> R<()> {
    const fn rlc(r: u32) -> Reg {
        Reg(Bloque::Gc, 1, r)
    }
    const MEMORIA: (Reg, Reg) = (rlc(0x4c83), rlc(0x4c84));
    const APUNTES: (Reg, Reg) = (rlc(0x4c6c), rlc(0x4c6d));
    const INDICES: usize = 8;
    const INICIOS: usize = 10;
    const AVANZAR_SOLO: u32 = 1 << 1;

    let mal = |que: &str| Falla::nueva(format!("lista de registros del RLC: {que}"));
    let mut formato = l.formato.clone();
    let mut indices: Vec<u32> = Vec::new();
    let mut inicios: Vec<u32> = Vec::new();
    let mut i = l.directas;
    while i < formato.len() {
        inicios.push(i as u32);
        while *formato.get(i).ok_or_else(|| mal("un grupo sin final"))? != FIN_DE_GRUPO {
            let indice = formato.get_mut(i + 2).ok_or_else(|| mal("una entrada cortada"))?;
            let lugar = indices.iter().position(|x| x == indice).unwrap_or(indices.len());
            if lugar == indices.len() {
                indices.push(*indice);
            }
            *indice = lugar as u32;
            i += 3;
        }
        i += 1;
    }
    if indices.len() > INDICES || inicios.len() > INICIOS {
        return Err(mal(&format!("{} índices y {} grupos; caben {INDICES} y {INICIOS}", indices.len(), inicios.len())));
    }
    inicios.resize(INICIOS, 0);

    let poner = |(lugar, dato): (Reg, Reg), desde: u32, valores: &[u32]| {
        lugar.escribir(a.regs, desde);
        valores.iter().for_each(|&v| dato.escribir(a.regs, v));
    };
    a.cambiar(gc::RLC_SRM_CNTL, AVANZAR_SOLO, AVANZAR_SOLO);
    poner(MEMORIA, 0, &l.registros);
    poner(APUNTES, l.lugar_formato, &formato);
    // Van de dos en dos.
    poner(APUNTES, l.lugar_largo, &[l.registros.len() as u32 / 2]);
    poner(APUNTES, l.lugar_inicios, &inicios);
    for (n, &x) in (0u32..).zip(&indices).filter(|&(_, &x)| x != 0) {
        rlc(0x4c8b + n).escribir(a.regs, x & 0x3_ffff);
        rlc(0x4c93 + n).escribir(a.regs, x >> 20);
    }
    Ok(())
}

/// El RLC de RDNA ya corre desde la autocarga: solo se le da el estado.
pub fn configurar_rlc(a: &Acceso, p: &Perfil, memoria: &dyn Bufer) -> R<()> {
    dar_estado_limpio(a, reparto_de_pantalla(a, p), memoria)?;
    a.cambiar(gc::RLC_SRM_CNTL, 3, 3);
    a.cambiar(gc::RLC_SPM_MC_CNTL, 0xf, 0xf);
    Ok(())
}

/// PA_SC_TILE_STEERING_OVERRIDE: en RDNA 1, cómo se reparte la pantalla entre
/// las unidades que hay. En las demás es 0.
pub fn reparto_de_pantalla(a: &Acceso, p: &Perfil) -> u32 {
    let (Gen::G10, Some(r)) = (a.gen_, p.reparto) else { return 0 };
    let arreglos = r.arreglos.max(1);
    let trazadores = (r.trazadores / arreglos).max(1);
    let apagados = (a.leer(gc::CC_RB_BACKEND_DISABLE) | a.leer(gc::GC_USER_RB_BACKEND_DISABLE)) >> 16;
    let salidas = (!apagados & mascara(r.salidas / arreglos)).count_ones();
    let orden = |n: u32| n.max(1).next_power_of_two().ilog2();
    orden(r.motores.saturating_mul(arreglos).saturating_mul(trazadores)) << 12 & 0x3000
        | orden(salidas / trazadores) << 16 & 0x3_0000
        | orden(r.empacadores) << 20 & 0x10_0000
}

/// En RDNA 1, que las invalidaciones no esperen a las unidades apagadas.
pub fn quitar_apagadas(a: &Acceso, p: &Perfil) -> Option<Falla> {
    if a.gen_ != Gen::G10 {
        return None;
    }
    let Some(r) = p.reparto else {
        return Some(Falla::nueva("la tabla del chip no dice cuántas unidades tiene: no se quitan las apagadas de las invalidaciones"));
    };
    let m = r.unidades.min(6);
    for se in 0..r.motores {
        for sa in 0..r.arreglos {
            a.unidad(se, sa);
            let fuera = apagadas(a);
            let (mut traduccion, mut caches) = (0u32, 0u32);
            for k in (0..m).filter(|k| fuera >> k & 1 == 1) {
                caches |= 3 << (2 * k) | 1 << (k + 2 * m);
                traduccion |= 3 << (2 * k) | 3 << (2 * (m + k));
            }
            a.cambiar(gc::UTCL1_UTCL0_INVREQ_DISABLE, mascara(4 * m), traduccion);
            a.cambiar(gc::GCRD_SA_TARGETS_DISABLE, mascara(3 * m), caches);
        }
    }
    a.todas();
    None
}

/// Suelta los procesadores de órdenes. Todavía no tienen cola que mirar.
pub fn soltar(a: &Acceso, p: &Perfil, rs64: bool) -> R<()> {
    if !p.integrada {
        avisos_de_ahorro(a, false);
    }
    if a.gen_ >= Gen::G11 {
        a.escribir(gc::CP_RB_DOORBELL_RANGE_LOWER, CAMPANA_GRAFICOS << 2);
        a.escribir(gc::CP_RB_DOORBELL_RANGE_UPPER, CAMPANA_ULTIMA_GRAFICOS << 2);
        abrir_campanas_computo(a);
    }
    if rs64 {
        a.cambiar(gc::CP_MEC_RS64_CNTL, RS64_OLVIDAR | RS64_REINICIO | RS64_ACTIVAS | RS64_DETENIDO, RS64_ACTIVAS);
    } else if a.gen_ >= Gen::G11 {
        // El segundo procesador de cómputo no se usa: las colas las lleva el MES.
        a.cambiar(gc::CP_MEC_CNTL, 1 << 30, 0);
    } else {
        a.escribir(gc::CP_MEC_CNTL, 0);
    }
    a.pausa_us(50);
    if a.gen_ >= Gen::G11 {
        soltar_graficos(a)?;
    }
    Ok(())
}

pub fn abrir_campanas_computo(a: &Acceso) {
    a.escribir(gc::CP_MEC_DOORBELL_RANGE_LOWER, 0);
    a.escribir(gc::CP_MEC_DOORBELL_RANGE_UPPER, CAMPANA_ULTIMA_COMPUTO << 2);
}

fn soltar_graficos(a: &Acceso) -> R<()> {
    let bits = ME_DETENIDO | PFP_DETENIDO | if a.gen_ <= Gen::G103 { CE_DETENIDO } else { 0 };
    a.bits(gc::CP_ME_CNTL, bits, false);
    a.esperar("CP de gráficos suelto y ocioso", gc::CP_STAT, u32::MAX, 0, PLAZO_US).map(|_| ())
}

/// El anillo gráfico de RDNA 1 y 2, puesto a mano en sus registros.
pub fn poner_anillo(a: &Acceso, anillo: &AnilloMotor) {
    anillo.vaciar();
    a.escribir(gc::CP_RB_WPTR_DELAY, 0);
    a.escribir(gc::CP_RB_VMID, 0);
    a.elegir(0, 0, 0, 0);
    let largo = (LARGO / 8).ilog2();
    let control = largo | (largo - 2) << 8;
    a.escribir(gc::CP_RB0_CNTL, control);
    a.escribir(gc::CP_RB0_WPTR, 0);
    a.escribir(gc::CP_RB0_WPTR_HI, 0);
    let (lectura, escritura) = (anillo.direccion_lectura(), anillo.direccion_escritura());
    a.escribir(gc::CP_RB0_RPTR_ADDR, lectura as u32);
    a.escribir(gc::CP_RB0_RPTR_ADDR_HI, (lectura >> 32) as u32 & 0xffff);
    a.par(gc::CP_RB_WPTR_POLL_ADDR_LO, gc::CP_RB_WPTR_POLL_ADDR_HI, escritura);
    a.pausa_us(1000);
    // Otra vez: el CP toma los punteros recién puestos al escribir el control.
    a.escribir(gc::CP_RB0_CNTL, control);
    a.par(gc::CP_RB0_BASE, gc::CP_RB0_BASE_HI, anillo.direccion() >> 8);
    a.escribir(gc::CP_RB_ACTIVE, 1);
    a.cambiar(gc::CP_RB_DOORBELL_CONTROL, 0x0fff_fffc | 1 << 30, CAMPANA_GRAFICOS << 2 | 1 << 30);
    let rango = if a.gen_ == Gen::G103 { 0xffc } else { 0x0fff_fffc };
    a.escribir(gc::CP_RB_DOORBELL_RANGE_LOWER, CAMPANA_GRAFICOS << 2 & rango);
    a.escribir(gc::CP_RB_DOORBELL_RANGE_UPPER, rango);
}

/// Da al CP de gráficos su estado inicial y comprueba con una valla que lee el
/// anillo y escribe en memoria.
pub fn iniciar_graficos(a: &Acceso, p: &Perfil, anillo: &AnilloMotor) -> R<String> {
    // Ocho contextos.
    a.escribir(gc::CP_MAX_CONTEXT, 7);
    a.escribir(gc::CP_DEVICE_ID, 1);
    if a.gen_ <= Gen::G103 {
        soltar_graficos(a)?;
    }
    let mut v = Vec::new();
    if a.gen_ != Gen::G12 {
        limpio::ordenes(&mut v, a.gen_, reparto_de_pantalla(a, p));
    }
    if a.gen_ <= Gen::G103 {
        const FIJAR_BASE: u32 = 0x11;
        /// Dónde guarda el motor de constantes su memoria.
        const BASE_CONSTANTES: u32 = 3;
        pm4(&mut v, FIJAR_BASE, &[BASE_CONSTANTES, 0x8000, 0x8000]);
    }
    let valla = anillo.enviar_directo(v)?;
    anillo.esperar(valla, PLAZO_US)?;
    Ok(format!("CP de gráficos en marcha, estado inicial cumplido (valla {})", valla.0))
}

/// Avisos por interrupción de los dos anillos.
pub fn encender_avisos(a: &Acceso) {
    a.bits(gc::CP_INT_CNTL_RING0, AVISOS, true);
    a.bits(gc::CP_ME1_PIPE0_INT_CNTL, AVISOS, true);
}

pub fn apagar_avisos(a: &Acceso) {
    a.bits(gc::CP_INT_CNTL_RING0, AVISOS | AVISOS_DE_AHORRO, false);
    a.bits(gc::CP_ME1_PIPE0_INT_CNTL, AVISOS, false);
}

/// Lo que RDNA 2 pide una vez en marcha: frenar los sombreadores cuando la
/// tarjeta avisa de que no le llega corriente, y el ajuste de los chips con un
/// motor de sombreado entero apagado.
pub fn rematar(a: &Acceso, p: &Perfil) {
    if a.gen_ != Gen::G103 {
        return;
    }
    if let (Some(r), (10, 3, 0)) = (p.reparto, p.gc) {
        let leer = |x: super::acceso::Rg| a.leer(x) >> 8 & 0xff;
        let fuera = leer(gc::CC_GC_SA_UNIT_DISABLE) | leer(gc::GC_USER_SA_UNIT_DISABLE);
        let todos = mascara(r.arreglos);
        if (0..r.motores).any(|se| fuera >> (se * r.arreglos) & todos == todos) {
            a.cambiar(gc::PA_SC_ENHANCE_3, 1 << 3, 1 << 3);
        }
    }
    const PATRON_DEL_FRENO: u32 = 1;
    const FRENO_DE_SOMBREADORES: u32 = 0x1a;
    a.todas();
    a.escribir(gc::GC_CAC_IND_INDEX, PATRON_DEL_FRENO);
    a.escribir(gc::GC_CAC_IND_DATA, 1 | 0x12 << 10 | 0x13 << 15 | 0xf << 20);
    a.escribir(gc::GC_THROTTLE_CTRL, 1 << 2 | 1 << 5 | 5 << 13);
    a.escribir(gc::DIDT_IND_INDEX, FRENO_DE_SOMBREADORES);
    a.escribir(gc::DIDT_IND_DATA, 1 << 2);
}

/// Mientras dura, el RLC no toca relojes ni energía.
fn modo_seguro(a: &Acceso, dentro: bool) -> R<()> {
    if !dentro {
        a.escribir(gc::RLC_SAFE_MODE, 1);
        return Ok(());
    }
    a.escribir(gc::RLC_SAFE_MODE, 1 | 1 << 1);
    a.esperar("RLC en modo seguro", gc::RLC_SAFE_MODE, 1, 0, 100_000).map(|_| ())
}

/// Mata lo que corra en los sombreadores a nombre de `vmid`.
pub fn matar_trabajo(a: &Acceso, vmid: u32) -> R<()> {
    modo_seguro(a, true)?;
    // Orden 3 (matar) a todas las ondas del VMID.
    a.escribir(gc::SQ_CMD, 3 | 1 << 4 | 1 << 7 | (vmid & 0xf) << 28);
    modo_seguro(a, false)
}

/// Reinicia los procesadores de órdenes y las tuberías. Deja todo detenido: hay
/// que volver a dar de alta las colas. RDNA 4 no tiene este reinicio: ahí va
/// cola por cola (`reiniciar_cola`).
pub fn reiniciar(a: &Acceso, rs64: bool) -> R<String> {
    match a.gen_ {
        Gen::G9 => Ok(crate::gfx::v9::grafico::reiniciar(a.regs)),
        Gen::G10 | Gen::G103 => {
            const PULSO: u32 = 1 | 1 << 16;
            a.cambiar(gc::RLC_CNTL, 1, 0);
            detener(a, false);
            let ocupado = (a.leer(gc::GRBM_STATUS), a.leer(gc::GRBM_STATUS2));
            pulso(a, PULSO);
            // El RLC sigue con su microcódigo puesto: basta con soltarlo.
            a.cambiar(gc::RLC_CNTL, 1, 1);
            a.pausa_us(50);
            Ok(format!("CP y tuberías reiniciados; antes GRBM_STATUS={:#x}, GRBM_STATUS2={:#x}", ocupado.0, ocupado.1))
        }
        Gen::G11 => reiniciar_rdna3(a, rs64),
        Gen::G12 => Err(Falla::nueva("RDNA 4 no reinicia el motor gráfico entero")),
    }
}

fn pulso(a: &Acceso, bits: u32) {
    a.bits(gc::GRBM_SOFT_RESET, bits, true);
    a.leer(gc::GRBM_SOFT_RESET);
    a.pausa_us(50);
    a.bits(gc::GRBM_SOFT_RESET, bits, false);
    a.leer(gc::GRBM_SOFT_RESET);
    a.pausa_us(50);
}

/// Toma (o suelta) el turno para tocar los registros de índice, que comparten
/// el manejador y los procesadores del motor.
fn turno_de_indices(a: &Acceso, tomar: bool) -> R<()> {
    /// Quién lo pide: el manejador.
    const CLIENTE: u32 = 4 << 1;
    let pedido = CLIENTE | u32::from(tomar);
    let mut quedan = 100_000u32;
    loop {
        a.escribir(gc::CP_GFX_INDEX_MUTEX, pedido);
        let v = a.leer(gc::CP_GFX_INDEX_MUTEX);
        if !tomar || v == pedido {
            return Ok(());
        }
        quedan = quedan.saturating_sub(1);
        if quedan == 0 {
            return Err(Falla::nueva(format!("CP_GFX_INDEX_MUTEX={v:#x}: el turno sigue tomado")));
        }
        a.pausa_us(1);
    }
}

fn reiniciar_rdna3(a: &Acceso, rs64: bool) -> R<String> {
    /// CP, gráficos, y las tres partes del CP.
    const PULSO: u32 = 1 | 1 << 16 | 1 << 17 | 1 << 18 | 1 << 19;
    modo_seguro(a, true)?;
    a.bits(gc::CP_INT_CNTL, AVISOS_DE_AHORRO, false);
    for cola in 0..4 {
        for tuberia in 0..4 {
            a.elegir(1, tuberia, cola, 0);
            a.escribir(gc::CP_HQD_DEQUEUE_REQUEST, 2);
            a.escribir(gc::SPI_COMPUTE_QUEUE_RESET, 1);
        }
    }
    for tuberia in 0..2 {
        a.elegir(0, tuberia, 0, 0);
        a.escribir(gc::CP_GFX_HQD_DEQUEUE_REQUEST, 1);
    }
    a.elegir(0, 0, 0, 0);
    turno_de_indices(a, true)?;
    a.escribir(gc::CP_VMID_RESET, 0xffff_fffe);
    // Leerlo tres veces da tiempo a que las colas gráficas se retiren.
    for _ in 0..3 {
        a.leer(gc::CP_VMID_RESET);
    }
    turno_de_indices(a, false)?;
    a.esperar("cola de cómputo retirada", gc::CP_HQD_ACTIVE, u32::MAX, 0, 100_000)?;
    a.esperar("cola gráfica retirada", gc::CP_GFX_HQD_ACTIVE, u32::MAX, 0, 100_000)?;
    a.bits(gc::GRBM_SOFT_RESET, PULSO, true);
    a.bits(gc::GRBM_SOFT_RESET, PULSO, false);
    a.cambiar(gc::CP_SOFT_RESET_CNTL, 1 << 2, 1 << 2);
    a.escribir(gc::CP_ME_CNTL, 0);
    if rs64 {
        a.escribir(gc::CP_MEC_RS64_CNTL, 0);
    }
    let v = a.esperar("CP_VMID_RESET terminado", gc::CP_VMID_RESET, u32::MAX, 0, 100_000);
    a.bits(gc::CP_INT_CNTL, AVISOS_DE_AHORRO, true);
    modo_seguro(a, false)?;
    v?;
    Ok("CP y tuberías reiniciados con sus colas retiradas".into())
}

/// Qué reinicios de RDNA 4 sabe hacer su microcódigo: de una cola y de la
/// tubería gráfica.
pub fn reinicios_por_cola(todos: &[Microcodigo]) -> R<(bool, bool)> {
    let v = |papel| microcodigo::version(todos, papel);
    let (me, mec, pfp) = (v("me")?, v("mec")?, v("pfp")?);
    Ok((me >= 2660 && mec >= 2920, pfp >= 3220 && me >= 3120 && mec >= 3490))
}

/// En RDNA 4 suelta la cola 0 de gráficos o de cómputo con lo que tuviera; si no
/// quiere, reinicia su tubería. `vmids` son los de sus trabajos. Después el MES
/// tiene que olvidarla antes de conectarla otra vez.
pub fn reiniciar_cola(a: &Acceso, motor: Motor, vmids: u32, con_tuberia: bool) -> R<&'static str> {
    modo_seguro(a, true)?;
    let r = if motor == Motor::Graficos { soltar_cola_grafica(a, vmids, con_tuberia) } else { soltar_cola_computo(a) };
    a.elegir(0, 0, 0, 0);
    modo_seguro(a, false)?;
    r
}

fn soltar_cola_grafica(a: &Acceso, vmids: u32, con_tuberia: bool) -> R<&'static str> {
    const SOLA: &str = "cola gráfica reiniciada";
    /// La cola 0 de la tubería 0 en CP_VMID_RESET.
    const COLA_0: u32 = 1 << 16;
    /// PFP y ME de la tubería 0 en CP_ME_CNTL.
    const TUBERIA_0: u32 = 1 << 18 | 1 << 20;
    turno_de_indices(a, true)?;
    a.elegir(0, 0, 0, 0);
    a.escribir(gc::GRBM_GFX_INDEX, 1 << 31);
    a.escribir(gc::CP_VMID_RESET, COLA_0 | vmids & 0xffff);
    a.todas();
    turno_de_indices(a, false)?;
    let sola = a.esperar("cola gráfica retirada", gc::CP_GFX_HQD_ACTIVE, 1, 0, 100_000);
    if sola.is_ok() || !con_tuberia {
        return sola.map(|_| SOLA);
    }
    a.cambiar(gc::CP_ME_CNTL, TUBERIA_0, TUBERIA_0);
    a.cambiar(gc::CP_ME_CNTL, TUBERIA_0, 0);
    a.esperar("CP_VMID_RESET terminado", gc::CP_VMID_RESET, COLA_0, 0, 100_000)?;
    a.esperar("cola gráfica retirada", gc::CP_GFX_HQD_ACTIVE, 1, 0, 100_000)?;
    Ok("tubería gráfica reiniciada")
}

fn soltar_cola_computo(a: &Acceso) -> R<&'static str> {
    const COLAS: u32 = 4;
    const TUBERIA_0: u32 = 1 << 16;
    a.elegir(1, 0, 0, 0);
    a.escribir(gc::CP_HQD_DEQUEUE_REQUEST, 2);
    a.escribir(gc::SPI_COMPUTE_QUEUE_RESET, 1);
    if a.esperar("cola de cómputo retirada", gc::CP_HQD_ACTIVE, 1, 0, 100_000).is_ok() {
        return Ok("cola de cómputo reiniciada");
    }
    a.cambiar(gc::CP_MEC_RS64_CNTL, TUBERIA_0, TUBERIA_0);
    for cola in 0..COLAS {
        a.elegir(1, 0, cola, 0);
        a.escribir(gc::CP_HQD_ACTIVE, 0);
        a.escribir(gc::CP_HQD_DEQUEUE_REQUEST, 0);
    }
    a.elegir(1, 0, 0, 0);
    a.cambiar(gc::CP_MEC_RS64_CNTL, TUBERIA_0, 0);
    Ok("tubería de cómputo reiniciada")
}

/// Los registros que dicen en qué está el motor gráfico.
pub fn estado(a: &Acceso) -> String {
    let mut s = String::new();
    for (nombre, r) in [
        ("GRBM_STATUS", gc::GRBM_STATUS),
        ("GRBM_STATUS2", gc::GRBM_STATUS2),
        ("CP_STAT", gc::CP_STAT),
        ("CP_ME_CNTL", gc::CP_ME_CNTL),
        ("CP_CPF_STATUS", gc::CP_CPF_STATUS),
        ("CP_CPF_BUSY_STAT", gc::CP_CPF_BUSY_STAT),
        ("CP_CPF_STALLED_STAT1", gc::CP_CPF_STALLED_STAT1),
        ("CP_CPC_STATUS", gc::CP_CPC_STATUS),
        ("CP_CPC_BUSY_STAT", gc::CP_CPC_BUSY_STAT),
        ("CP_CPC_STALLED_STAT1", gc::CP_CPC_STALLED_STAT1),
        ("CP_STALLED_STAT1", gc::CP_STALLED_STAT1),
        ("CP_STALLED_STAT2", gc::CP_STALLED_STAT2),
        ("CP_STALLED_STAT3", gc::CP_STALLED_STAT3),
        ("CP_BUSY_STAT", gc::CP_BUSY_STAT),
        ("RLC_STAT", gc::RLC_STAT),
    ] {
        if r.existe(a.gen_) {
            let _ = write!(s, "{nombre}={:#x} ", a.leer(r));
        }
    }
    s
}

/// Las campanas de gráficos llegan al motor solo si el puente las deja.
pub fn abrir_puente(a: &Acceso, puente: &Puente) {
    puente.abrir_graficos(a.regs);
}

/// Aplica una lista de registros dorados.
pub fn dorar(a: &Acceso, lista: &[(u32, u32, u32)]) {
    for &(r, mascara, valor) in lista {
        let r = desempacar(r);
        if mascara == u32::MAX {
            r.escribir(a.regs, valor);
        } else {
            r.cambiar(a.regs, mascara, valor);
        }
    }
}
