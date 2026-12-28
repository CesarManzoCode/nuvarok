//! El JPEG de VCN 1 (Raven, Picasso y Raven 2). Vive dentro del motor de video:
//! no se enciende aparte, así que ese motor tiene que estar en marcha y no
//! puede trabajar a la vez. Su anillo es otro y nombra los registros por su
//! dirección entera. Fuentes en `docs/investigacion/externa/I-124.md`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::jpeg::{Destino, Ordenes};
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Falla, R, Registros};

/// Todos van en el segmento 1 del bloque.
const fn vcn(r: u32) -> Reg {
    Reg(Bloque::Vcn, 1, r)
}
const RB_VMID: u32 = 0x508;
const RB_CONTROL: u32 = 0x50a;
const RB_BASE_BAJA: u32 = 0x503;
const RB_BASE_ALTA: u32 = 0x504;
const RB_LECTURA: u32 = 0x457;
const RB_ESCRITURA: u32 = 0x509;
/// Sin buscar solo y con el puntero de lectura escribible.
const SIN_BUSCAR: u32 = 1;
const LECTURA_ESCRIBIBLE: u32 = 1 << 1;
const JRBC_ESTADO: u32 = 0x51a;
/// Orden desconocida o acceso sin respuesta, del anillo o del búfer de órdenes.
const ERRORES: u32 = 0x3fc;
const REPARTO: u32 = 0x21f;
const REPARTO_UV: u32 = 0x238;
const CORTES: u32 = 0x526;
const CORTES_JPEG: u32 = 1 << 20 | 1 << 21;
const RELOJ_CONTROL: u32 = 0x565;
/// Reloj a la medida del trabajo, y las dos esperas antes de cortarlo.
const RELOJ_AJUSTE: u32 = 1 | 1 << 2 | 4 << 6;

// Los que se escriben por el anillo y el búfer de órdenes.
const RB_DIR_ESCRITURA_BAJA: u32 = 0x50e;
const RB_DIR_ESCRITURA_ALTA: u32 = 0x50f;
const RB_DIR_LECTURA_BAJA: u32 = 0x510;
const RB_DIR_LECTURA_ALTA: u32 = 0x511;
const RB_DATO_ESPERADO: u32 = 0x512;
const RB_ESPERA_PLAZO: u32 = 0x513;
const REGISTRO_AJENO: u32 = 0x517;
const IB_BASE_BAJA: u32 = 0x505;
const IB_BASE_ALTA: u32 = 0x506;
const IB_VMID: u32 = 0x507;
const IB_LARGO: u32 = 0x50b;
const MOTOR_VMID: u32 = 0x45d;
const VALLA_DATO0: u32 = 0x22d;
const VALLA_DATO1: u32 = 0x22e;
const VALLA_ORDEN: u32 = 0x22c;
const CONTROL: u32 = 0x200;
const FLUJO_BASE: u32 = 0x201;
const FLUJO_ESCRITURA: u32 = 0x202;
const FLUJO_LECTURA: u32 = 0x203;
const FLUJO_LARGO: u32 = 0x204;
const BALDOSAS_UV: u32 = 0x21c;
const BALDOSAS: u32 = 0x21e;
const NIVELES: u32 = 0x21a;
const SALIDA_LECTURA: u32 = 0x220;
const SALIDA_ESCRITURA: u32 = 0x221;
const PASO_LUZ: u32 = 0x222;
const AVISOS: u32 = 0x229;
const PASO_CROMA: u32 = 0x22b;
const INDICE: u32 = 0x23e;
const DATO: u32 = 0x23f;
const SALIDA_ALTA: u32 = 0x438;
const SALIDA_BAJA: u32 = 0x439;
const ENTRADA_ALTA: u32 = 0x45a;
const ENTRADA_BAJA: u32 = 0x45b;
const INDIRECTO_INDICE: u32 = 0x528;
const INDIRECTO_DATO: u32 = 0x529;
const REINICIO: u32 = 0x5a0;
/// Registros indirectos: el plazo y el dato de las esperas del búfer de órdenes,
/// y el que descarta lo que el JPEG tenga pendiente en el bus.
const IB_PLAZO: u32 = 0x1c2;
const IB_DATO: u32 = 0x1c3;
const BUS: u32 = 0x005;
const BUS_DESCARTAR: u32 = 1 << 23 | 1;
/// El reinicio del JPEG visto desde el reloj del sistema.
const REINICIO_JPEG: u32 = 1 << 9;

const PLAZO_ESPERA: u32 = 0x0140_0200;
/// Registro lento de la memoria que se despierta mientras hay trabajo.
const DESPERTAR: (u32, u32, u32) = (0x6_8e04, 0x8001_0000, 0x1_0000);
const AVISO_DE_VALLA: u32 = 0x3fbc;

const ESCRIBIR: u32 = 0;
/// El segundo paquete con que se descarta lo pendiente.
const CLASE_1: u32 = 1;
const ESPERAR_IB: u32 = 2;
const ESPERAR: u32 = 3;
const ESPERAR_VALLA: u32 = 4;
const NADA: u32 = 6;
const AVISAR: u32 = 7;
const IGUAL: u32 = 3;

/// Con el motor de video en marcha: el reparto en baldosas, el reloj y el
/// anillo, desde su principio.
pub fn iniciar(regs: &dyn Registros, anillo: u64, reparto: u32) -> R<()> {
    vcn(REPARTO).escribir(regs, reparto);
    vcn(REPARTO_UV).escribir(regs, reparto);
    vcn(RELOJ_CONTROL).cambiar(regs, RELOJ_AJUSTE, RELOJ_AJUSTE);
    vcn(CORTES).cambiar(regs, CORTES_JPEG, 0);
    vcn(RB_VMID).escribir(regs, 0);
    vcn(RB_CONTROL).escribir(regs, SIN_BUSCAR | LECTURA_ESCRIBIBLE);
    vcn(RB_BASE_BAJA).escribir(regs, anillo as u32);
    vcn(RB_BASE_ALTA).escribir(regs, (anillo >> 32) as u32);
    vcn(RB_LECTURA).escribir(regs, 0);
    vcn(RB_ESCRITURA).escribir(regs, 0);
    vcn(RB_CONTROL).escribir(regs, LECTURA_ESCRIBIBLE);
    let base = vcn(RB_BASE_BAJA).leer(regs);
    if base != anillo as u32 {
        return Err(Falla::nueva(format!("JPEG: el anillo no quedó programado: su base se lee {base:#x}")));
    }
    Ok(())
}

pub fn avanzar(regs: &dyn Registros, palabras: u32) {
    vcn(RB_ESCRITURA).escribir(regs, palabras);
}

pub fn estado(regs: &dyn Registros) -> String {
    format!(
        "anillo {:#x} (lectura {:#x}, escritura {:#x})",
        vcn(JRBC_ESTADO).leer(regs),
        vcn(RB_LECTURA).leer(regs),
        vcn(RB_ESCRITURA).leer(regs)
    )
}

pub fn mal(regs: &dyn Registros) -> bool {
    vcn(JRBC_ESTADO).leer(regs) & ERRORES != 0
}

/// Las órdenes de un cuadro. `base`: dónde empieza el segmento 1 del bloque.
pub fn ordenes(base: u32, flujo: u64, palabras: u32, destino: &Destino) -> Vec<u32> {
    let mut o = Ordenes(Vec::with_capacity(128));
    let en = |r: u32| base.wrapping_add(r);
    let poner = |o: &mut Ordenes, r: u32, v: u32| o.poner(en(r), v);
    let esperar = |o: &mut Ordenes, r: u32, v: u32| o.paquete(en(r), 0, ESPERAR, v);
    let indirecto = |o: &mut Ordenes, r: u32, v: u32| {
        o.poner(en(INDIRECTO_INDICE), r);
        o.poner(en(INDIRECTO_DATO), v);
    };
    // Reinicia el JPEG y comprueba que lo tomó y que lo soltó.
    let reiniciar = |o: &mut Ordenes, con_plazo: bool| {
        poner(o, CONTROL, 1);
        if con_plazo {
            indirecto(o, IB_PLAZO, PLAZO_ESPERA);
        }
        indirecto(o, IB_DATO, REINICIO_JPEG);
        esperar(o, REINICIO, REINICIO_JPEG);
        poner(o, CONTROL, 0);
        indirecto(o, IB_DATO, 0);
        esperar(o, REINICIO, REINICIO_JPEG);
    };
    reiniciar(&mut o, true);

    poner(&mut o, ENTRADA_ALTA, (flujo >> 32) as u32);
    poner(&mut o, ENTRADA_BAJA, flujo as u32);
    poner(&mut o, FLUJO_BASE, 0);
    poner(&mut o, FLUJO_LARGO, 0xffff_fff0);
    poner(&mut o, FLUJO_ESCRITURA, palabras);

    // Los dos planos tienen el mismo paso en bytes; va en unidades de 16.
    poner(&mut o, PASO_LUZ, destino.paso >> 4);
    poner(&mut o, PASO_CROMA, destino.paso >> 4);
    poner(&mut o, BALDOSAS, 0);
    poner(&mut o, BALDOSAS_UV, 0);
    let salida = destino.bufer.direccion();
    poner(&mut o, SALIDA_ALTA, (salida >> 32) as u32);
    poner(&mut o, SALIDA_BAJA, salida as u32);
    poner(&mut o, INDICE, 0);
    poner(&mut o, DATO, 0);
    poner(&mut o, INDICE, 1);
    poner(&mut o, DATO, destino.croma);
    esperar(&mut o, NIVELES, 0);
    poner(&mut o, SALIDA_LECTURA, 0);
    poner(&mut o, AVISOS, 0xffff_fffe);
    poner(&mut o, CONTROL, 6);

    // Leyó todo el flujo y la salida quedó vacía.
    indirecto(&mut o, IB_DATO, palabras);
    indirecto(&mut o, IB_PLAZO, PLAZO_ESPERA);
    esperar(&mut o, FLUJO_LECTURA, 0xffff_ffff);
    indirecto(&mut o, IB_DATO, 0xffff_ffff);
    esperar(&mut o, SALIDA_ESCRITURA, 1);
    poner(&mut o, CONTROL, 4);

    // Deja el JPEG limpio para el siguiente.
    indirecto(&mut o, BUS, BUS_DESCARTAR);
    o.paquete(en(INDIRECTO_DATO), 0, CLASE_1, 0);
    reiniciar(&mut o, false);
    indirecto(&mut o, BUS, 0);
    o.rellenar();
    o.0
}

/// Lo que va en el anillo por cada cuadro: el búfer de órdenes y su valla.
pub fn vuelta(base: u32, anillo: u64, donde_valla: u64, ib: u64, palabras: u32, valla: u32) -> Vec<u32> {
    let mut o = Ordenes(Vec::with_capacity(80));
    let en = |r: u32| base.wrapping_add(r);
    let (despertar, antes, despues) = DESPERTAR;
    o.poner(en(REGISTRO_AJENO), despertar);
    o.poner(0, antes);

    // Todo en el espacio 0, el del manejador.
    o.poner(en(IB_VMID), 0);
    o.poner(en(MOTOR_VMID), 0);
    o.poner(en(IB_BASE_BAJA), ib as u32);
    o.poner(en(IB_BASE_ALTA), (ib >> 32) as u32);
    o.poner(en(IB_LARGO), palabras);
    o.poner(en(RB_DIR_LECTURA_BAJA), anillo as u32);
    o.poner(en(RB_DIR_LECTURA_ALTA), (anillo >> 32) as u32);
    o.paquete(0, 0, ESPERAR_IB, 0);
    o.poner(en(RB_ESPERA_PLAZO), PLAZO_ESPERA);
    o.poner(en(RB_DATO_ESPERADO), 2);
    o.paquete(en(JRBC_ESTADO), IGUAL, ESPERAR, 2);

    o.poner(en(VALLA_DATO0), valla);
    o.poner(en(VALLA_DATO1), valla);
    o.poner(en(RB_DIR_ESCRITURA_BAJA), donde_valla as u32);
    o.poner(en(RB_DIR_ESCRITURA_ALTA), (donde_valla >> 32) as u32);
    o.poner(en(VALLA_ORDEN), 8);
    o.paquete(en(VALLA_ORDEN), 0, ESPERAR_VALLA, 0);
    o.poner(en(RB_ESPERA_PLAZO), PLAZO_ESPERA);
    o.poner(en(RB_DATO_ESPERADO), valla);
    o.poner(en(RB_DIR_LECTURA_BAJA), donde_valla as u32);
    o.poner(en(RB_DIR_LECTURA_ALTA), (donde_valla >> 32) as u32);
    o.paquete(0, IGUAL, ESPERAR_IB, 0xffff_ffff);
    o.poner(en(REGISTRO_AJENO), AVISO_DE_VALLA);
    o.poner(0, 1);
    o.paquete(0, 0, AVISAR, 0);

    o.poner(en(REGISTRO_AJENO), despertar);
    o.poner(0, despues);
    o.rellenar();
    o.0
}
