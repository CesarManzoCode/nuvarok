//! Motor gráfico GC 9.3: configuración del aparato, RLC y procesador de
//! órdenes (CP) de gráficos.

use crate::gpu::anillo::{AnilloMotor, CAMPANA_GRAFICOS, LARGO};
use crate::gpu::paquetes::{pm4_arranque, pm4_estado_limpio};
use crate::gpu::registros::*;
use crate::interfaz::{Anillo, Bufer, Falla, R, Registros, Valla};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Unidades de cómputo que puede tener un grupo de esta familia.
const CU_POR_GRUPO: u32 = 8;
const PLAZO_PRUEBA_US: u64 = 1_000_000;

/// Lo que el aparato dice tener encendido.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Configuracion {
    pub motores_sombreado: u32,
    /// Máscara de los RB (unidades de salida de píxeles) activos del primer motor.
    pub rb_activos: u32,
    pub rb_por_motor: u32,
    /// Máscara de las unidades de cómputo activas del primer motor.
    pub cu_activas: u32,
    /// GB_ADDR_CONFIG: reparto de las direcciones entre tuberías y bancos.
    pub reparto: u32,
}

impl Configuracion {
    pub fn texto(&self) -> String {
        format!(
            "{} motor(es) de sombreado, {} de {} RB (máscara {:#x}), {} de {CU_POR_GRUPO} CU (máscara {:#x}), GB_ADDR_CONFIG {:#x}",
            self.motores_sombreado,
            self.rb_activos.count_ones(),
            self.rb_por_motor,
            self.rb_activos,
            self.cu_activas.count_ones(),
            self.cu_activas,
            self.reparto
        )
    }
}

fn interrupciones_de_ahorro(regs: &dyn Registros, encendidas: bool) {
    // Contexto ocupado, contexto vacío, cómputo ocupado y motor ocioso: con
    // ellas sabe el RLC cuándo puede guardar el estado.
    const CUALES: u32 = 0xf << 18;
    CP_INTERRUPCIONES.cambiar(regs, CUALES, if encendidas { CUALES } else { 0 });
}

/// Detiene los procesadores de órdenes de gráficos y de cómputo.
pub fn detener_cp(regs: &dyn Registros) {
    CP_CONTROL.cambiar(regs, CP_DETENIDO, CP_DETENIDO);
    detener_mec(regs);
}

/// Detiene solo el procesador de cómputo.
pub fn detener_mec(regs: &dyn Registros) {
    MEC_CONTROL.escribir(regs, MEC_DETENIDO);
    regs.pausa_us(50);
}

pub fn detener_rlc(regs: &dyn Registros) -> R<()> {
    RLC_CONTROL.cambiar(regs, 1, 0);
    interrupciones_de_ahorro(regs, false);
    GRBM_UNIDAD.escribir(regs, GRBM_UNIDAD_TODAS & !(1 << 31 | 1 << 29));
    let cu = RLC_SERIE_CU_OCUPADA.esperar(regs, "RLC: línea serie de las CU libre", u32::MAX, 0, 100_000);
    GRBM_UNIDAD.escribir(regs, GRBM_UNIDAD_TODAS);
    cu?;
    RLC_SERIE_RESTO_OCUPADA.esperar(regs, "RLC: línea serie del resto libre", 0xd_ffff, 0, 100_000)?;
    Ok(())
}

/// Registros dorados y configuración que no depende del microcódigo.
pub fn configurar(regs: &dyn Registros) -> Configuracion {
    aplicar_dorados(regs, DORADOS_GC);
    // Un registro que no contesta se da por perdido tras 255 ciclos, no nunca.
    GRBM_CONTROL.cambiar(regs, 0xff, 0xff);

    let reparto = REPARTO_DIRECCIONES.leer(regs);
    let rb_por_motor = 1 << (reparto >> 26 & 3);
    GRBM_UNIDAD.escribir(regs, GRBM_UNIDAD_TODAS & !(1 << 31 | 1 << 29));
    let rb = RB_APAGADOS_FABRICA.leer(regs) | RB_APAGADOS_AJUSTE.leer(regs);
    let cu = CU_APAGADAS_FABRICA.leer(regs) | CU_APAGADAS_AJUSTE.leer(regs);
    GRBM_UNIDAD.escribir(regs, GRBM_UNIDAD_TODAS);

    for vmid in 0..16 {
        GRBM_COLA.escribir(regs, vmid << 4);
        // Accesos sin alinear permitidos y con reintentos, como los contextos
        // de los concentradores (E-206).
        SOMBREADOR_MEMORIA.escribir(regs, 3 << 3);
        // Ventanas de memoria privada y compartida de los sombreadores
        // (bits 63 a 48), fuera de los 48 bits que se pueden mapear.
        SOMBREADOR_VENTANAS.escribir(regs, if vmid == 0 { 0 } else { 0x1000 | 0x2000 << 16 });
    }
    GRBM_COLA.escribir(regs, 0);
    // La memoria interna compartida (GDS, GWS, OA) no se le da a ningún cliente.
    for vmid in 1..16 {
        GDS_BASE.mas(2 * vmid).escribir(regs, 0);
        GDS_BASE.mas(2 * vmid + 1).escribir(regs, 0);
        GWS_VMID.mas(vmid).escribir(regs, 0);
        OA_VMID.mas(vmid).escribir(regs, 0);
    }
    Configuracion {
        motores_sombreado: 1 << (reparto >> 19 & 3),
        rb_por_motor,
        rb_activos: !(rb >> 16) & ((1 << rb_por_motor) - 1),
        cu_activas: !(cu >> 16) & ((1 << CU_POR_GRUPO) - 1),
        reparto,
    }
}

/// Arranca el RLC con el estado limpio en `limpio`. Devuelve lo que no cumplió
/// al detenerse: no impide arrancar, y la prueba del CP dice si importó.
pub fn arrancar_rlc(regs: &dyn Registros, limpio: &dyn Bufer) -> Option<Falla> {
    let aviso = detener_rlc(regs).err();
    // Sin compuertas de reloj: el RLC no apaga trozos mientras se trabaja.
    RLC_RELOJ_GRUESO.escribir(regs, 0);
    let mut v = Vec::new();
    pm4_estado_limpio(&mut v);
    for (i, &p) in v.iter().enumerate() {
        poner32(limpio, i * 4, p);
    }
    vaciar_hdp(regs);
    RLC_ESTADO_LIMPIO_ALTA.escribir(regs, (limpio.direccion() >> 32) as u32);
    RLC_ESTADO_LIMPIO_BAJA.escribir(regs, limpio.direccion() as u32 & !3);
    RLC_ESTADO_LIMPIO_LARGO.escribir(regs, v.len() as u32);
    RLC_GUARDAR_CONTROL.cambiar(regs, 1, 1);
    // El medidor de rendimiento, en un VMID que no se reparte a la medición.
    RLC_MEDICION.cambiar(regs, 0xf, 0xf);
    RLC_CONTROL.cambiar(regs, 1, 1);
    regs.pausa_us(50);
    aviso
}

/// Arranca el CP de gráficos sobre su anillo. El estado inicial va como primer
/// trabajo, y su valla dice si el CP lee el anillo y escribe en memoria.
pub fn arrancar_cp(regs: &dyn Registros, anillo: &AnilloMotor) -> R<String> {
    anillo.vaciar();
    CP_ESPERA_ESCRITURA.escribir(regs, 0);
    CP_ANILLO_VMID.escribir(regs, 0);
    let largo = (LARGO / 8).ilog2();
    let control = largo | (largo - 2) << 8;
    CP_ANILLO_CONTROL.escribir(regs, control);
    CP_ANILLO_ESCRITURA.escribir(regs, 0);
    CP_ANILLO_ESCRITURA_ALTA.escribir(regs, 0);
    let (lectura, escritura) = (anillo.direccion_lectura(), anillo.direccion_escritura());
    CP_ANILLO_LECTURA_DIR_BAJA.escribir(regs, lectura as u32);
    CP_ANILLO_LECTURA_DIR_ALTA.escribir(regs, (lectura >> 32) as u32 & 0xffff);
    CP_ANILLO_ESCRITURA_DIR_BAJA.escribir(regs, escritura as u32);
    CP_ANILLO_ESCRITURA_DIR_ALTA.escribir(regs, (escritura >> 32) as u32);
    regs.pausa_us(1000);
    // Otra vez: el CP toma los punteros recién puestos al escribir el control.
    CP_ANILLO_CONTROL.escribir(regs, control);
    let base = anillo.direccion() >> 8;
    CP_ANILLO_BASE.escribir(regs, base as u32);
    CP_ANILLO_BASE_ALTA.escribir(regs, (base >> 32) as u32);
    CP_ANILLO_CAMPANA.cambiar(regs, CAMPANA_INDICE | CP_CAMPANA_ACTIVA, CAMPANA_GRAFICOS << 2 | CP_CAMPANA_ACTIVA);
    CP_CAMPANA_DESDE.escribir(regs, CAMPANA_GRAFICOS << 2);
    CP_CAMPANA_HASTA.escribir(regs, CAMPANA_INDICE);

    CP_CONTEXTOS.escribir(regs, 7);
    CP_APARATO.escribir(regs, 1);
    CP_CONTROL.cambiar(regs, CP_DETENIDO, 0);
    regs.pausa_us(50);

    // Fin de trabajo, y órdenes o registros que un cliente no puede usar.
    const AVISOS: u32 = 1 << 26 | 1 << 24 | 1 << 23 | 1 << 22;
    CP_INTERRUPCIONES.cambiar(regs, AVISOS, AVISOS);
    interrupciones_de_ahorro(regs, true);

    let mut v = Vec::new();
    pm4_arranque(&mut v);
    let valla = anillo.enviar_directo(v)?;
    anillo_responde(anillo, valla)?;
    Ok(format!("CP de gráficos en marcha, estado inicial cumplido (valla {})", valla.0))
}

pub fn anillo_responde(anillo: &AnilloMotor, valla: Valla) -> R<()> {
    anillo.esperar(valla, PLAZO_PRUEBA_US)
}

/// Mata lo que corra en los sombreadores a nombre de `vmid`.
pub fn matar_trabajo(regs: &dyn Registros, vmid: u32) -> R<()> {
    // El RLC no debe tocar relojes ni energía mientras se manda la orden.
    RLC_MODO_SEGURO.escribir(regs, 1 | 1 << 1);
    let seguro = RLC_MODO_SEGURO.esperar(regs, "RLC en modo seguro", 1, 0, 100_000);
    if seguro.is_ok() {
        // Orden 3 (matar) a todas las ondas del VMID.
        SQ_ORDEN.escribir(regs, 3 | 1 << 4 | 1 << 7 | vmid << 28);
        RLC_MODO_SEGURO.escribir(regs, 1);
    }
    seguro.map(|_| ())
}

/// Reinicia el CP entero, el RLC y las tuberías gráficas. No toca el concentrador de memoria ni
/// la pantalla. Deja todo detenido: hay que volver a arrancar RLC y CP. Devuelve
/// en texto cómo quedaron los controles de los dos procesadores al soltarlo.
// Zona protegida: qué bits se reinician (docs/declaraciones/video-gpu.md).
pub fn reiniciar(regs: &dyn Registros) -> String {
    // El bit del CP (0) no alcanza a sus tres partes: el buscador (CPF, 17) lleva
    // las colas de cómputo, y sin reiniciarlo una tubería usada no vuelve (E-214).
    const PARTES_DEL_CP: u32 = 1 << 17 | 1 << 18 | 1 << 19;
    const CP_RLC_Y_GRAFICOS: u32 = 1 | 1 << 2 | 1 << 16 | PARTES_DEL_CP;
    // Si el RLC no se detiene por las buenas, el reinicio lo detiene igual.
    let _ = detener_rlc(regs);
    detener_cp(regs);
    // Con el CPF ocioso, el cómputo no volvía del reinicio, y con el CPF ocupado sí
    // (E-216): que tenga reloj mientras dura.
    let relojes = [CPF_RELOJ, CPC_RELOJ].map(|r| (r, r.leer(regs)));
    for (r, antes) in relojes {
        r.escribir(regs, antes | RELOJ_SIN_COMPUERTAS);
    }
    regs.pausa_us(10);
    let forzados = relojes.map(|(r, _)| r.leer(regs));
    pulso(regs, CP_RLC_Y_GRAFICOS);
    let quedo = format!(
        "CP_CONTROL={:#x}, MEC_CONTROL={:#x}, relojes de CPF y CPC {:x?}, forzados {forzados:x?}",
        CP_CONTROL.leer(regs),
        MEC_CONTROL.leer(regs),
        relojes.map(|(_, antes)| antes)
    );
    for (r, antes) in relojes {
        r.escribir(regs, antes);
    }
    // El reinicio borra también la orden de estar detenidos: sin repetirla, los
    // procesadores corren sin microcódigo mientras el PSP lo carga (E-210).
    detener_cp(regs);
    regs.pausa_us(50);
    quedo
}

fn pulso(regs: &dyn Registros, bits: u32) {
    GRBM_REINICIO.cambiar(regs, bits, bits);
    GRBM_REINICIO.leer(regs);
    regs.pausa_us(50);
    GRBM_REINICIO.cambiar(regs, bits, 0);
    GRBM_REINICIO.leer(regs);
}
