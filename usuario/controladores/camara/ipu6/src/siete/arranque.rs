//! Lo que en el IPU7 da energía a los subsistemas, verifica el firmware,
//! arranca el procesador de la entrada y lleva las colas con él.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Fallo, espera};

use crate::contrafuerte::{self, Canal};
use crate::mmu::Mmu;

pub const ESTADO_IRQ: usize = 0x2000;
const ENCENDER_IRQ: usize = 0x2008;
pub const BORRAR_IRQ: usize = 0x200c;
const MASCARA_IRQ: usize = 0x2010;
const CONTROL_RELOJ_SELLO: usize = 0x2018;
const SELLO_VALIDO: usize = 0x2038;
const ESTADO_ENERGIA: usize = 0x2114;
const CONTROL_NDE: usize = 0x21a4;
const CONTROL_NDE_OCHO: usize = 0x21a8;
const SUENO_CONF: usize = 0x21b0;
const SUENO_ESTADO: usize = 0x21b4;
const CONTROL_D2D: usize = 0x21d4;
const MICRO_CONTROL: usize = 0x2200;
const MICRO_COMIENZO: usize = 0x2204;
const FUENTE_LARGO: usize = 0x2338;
const FUENTE_BASE: usize = 0x233c;
const RELOJES: usize = 0x3014;
/// Parámetros de arranque de la entrada: configuración, estado, dónde están los
/// índices, dirección mínima y versión de mensajes.
const PARAMETROS: usize = 0x4000;
const P_CONF: usize = PARAMETROS;
const P_ESTADO: usize = PARAMETROS + 4;
const P_INDICES: usize = PARAMETROS + 8;
const P_VERSION: usize = PARAMETROS + 16;

// En el segundo BAR.
const PB_ESTADO_IRQ: usize = 0x0;
const PB_MASCARA_IRQ: usize = 0x8;
const PB_HASH_63_32: usize = 0x34;
const PB_HASH_95_64: usize = 0x38;
const PB_HASH_127_96: usize = 0x3c;
const PB_VARIOS: usize = 0x64;
pub const PB_MINIMO: usize = 0x68;

pub const IRQ_ENTRADA: u32 = 1 << 30;
const IRQ_TODAS: u32 = 1 | 1 << 1 | 1 << 2 | 1 << 30 | 1 << 31;

const MICRO_REINICIO: u32 = 1;
const MICRO_CORRER: u32 = 1 << 1;
const MICRO_DESPERTAR: u32 = 1 << 2;

const SIN_ARRANCAR: u32 = 0x57a7_e000;
const LISTO: u32 = 0x57a7_e100;
const APAGAR: u32 = 0x57a7_f001;
const INACTIVO: u32 = 0x57a7_e300;

pub const CANAL: Canal = Canal {
    control_entrada: 0x2508,
    control_salida: 0x2514,
    timbre_entrada: 0x2500,
    timbre_salida: 0x250c,
    dato_entrada: 0x2504,
    dato_salida: 0x2510,
    estado_irq: ESTADO_IRQ,
    borrar_irq: BORRAR_IRQ,
    irq_hecho: 1,
    irq_esperando: 1 << 1,
    seguridad: 0x2318,
    // El último parámetro de arranque lo usa el cargador para avisar.
    cargador: 0x401c,
    orden_tejido: 0x2014,
    energia: ESTADO_ENERGIA,
    tsw: CONTROL_RELOJ_SELLO,
};

/// `true` en el Panther Lake de paso 1, que no admite el ajuste de prioridad
/// de las escrituras.
fn sin_ajuste_de_escrituras() -> bool {
    let eax = core::arch::x86_64::__cpuid(1).eax;
    let familia = eax >> 8 & 0xf;
    let modelo = (eax >> 16 & 0xf) << 4 | (eax >> 4 & 0xf);
    familia == 6 && modelo == 0xcc && eax & 0xf == 1
}

/// Ajustes que se pierden con cada suspensión.
pub fn preparar(regs: &Registros, pb: &Registros, siete_cinco: bool, ocho: bool) {
    pb.escribir32(PB_MASCARA_IRQ, 0);
    let mut varios = 0x100;
    if siete_cinco && !sin_ajuste_de_escrituras() {
        varios |= 0xf << 19 | 1 << 18;
    }
    pb.cambiar32(PB_VARIOS, 0, varios);
    if ocho {
        pb.escribir32(PB_HASH_63_32, 1 << 13);
        pb.escribir32(PB_HASH_95_64, 1 << 9);
    } else if siete_cinco {
        pb.escribir32(PB_HASH_63_32, 1 << 14);
        pb.escribir32(PB_HASH_95_64, 1 << 9);
    } else {
        pb.escribir32(PB_HASH_63_32, 1 << 22);
        pb.escribir32(PB_HASH_127_96, 1 << 1);
    }
    regs.escribir32(BORRAR_IRQ, IRQ_TODAS);
    regs.escribir32(MASCARA_IRQ, IRQ_TODAS);
    regs.escribir32(ENCENDER_IRQ, IRQ_TODAS);
    regs.escribir32(RELOJES, 1 << 3);
}

/// Deja que interrumpa solo la entrada, o nada.
pub fn avisar_entrada(regs: &Registros, si: bool) {
    regs.escribir32(BORRAR_IRQ, IRQ_TODAS);
    regs.escribir32(ENCENDER_IRQ, if si { IRQ_ENTRADA } else { 0 });
}

pub fn borrar_aviso_pb(pb: &Registros) {
    let v = pb.leer32(PB_ESTADO_IRQ);
    pb.escribir32(PB_ESTADO_IRQ, v);
}

pub fn ausente(regs: &Registros) -> bool {
    regs.ausente(ESTADO_ENERGIA)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Subsistema {
    Entrada,
    Proceso,
}

fn d2d(regs: &Registros, encender: bool) -> Result<(), Fallo> {
    let quiero = if encender { 1 << 4 } else { 0 };
    if regs.leer32(CONTROL_D2D) & 1 << 4 == quiero {
        return Ok(());
    }
    regs.cambiar32(CONTROL_D2D, 1, u32::from(encender));
    espera::exigir("el enlace interno del IPU7", 200_000, || regs.leer32(CONTROL_D2D) & 1 << 4 == quiero)
}

fn nde(regs: &Registros, activo: bool, ocho: bool) {
    let (valor, valido) = if activo { (48u32, 1u32) } else { (1023, 0) };
    let (registro, reserva) = if ocho { (CONTROL_NDE_OCHO, 0x2) } else { (CONTROL_NDE, 0xe) };
    regs.escribir32(registro, valor | 2 << 10 | valido << 13 | reserva << 16);
}

pub fn energia(regs: &Registros, cual: Subsistema, encender: bool, ocho: bool) -> Result<(), Fallo> {
    let entrada = cual == Subsistema::Entrada;
    let (registro, mut proporcion, desde, reloj, visto) = if entrada {
        (0x2104, 0x1bu32, 0u32, 1u32 << 1, 1u32 << 9)
    } else {
        (0x2100, 0x14, 4, 1 << 2, 1 << 10)
    };
    if ocho {
        proporcion = 0x10;
    }
    let quiero = if encender { 3 } else { 0 };
    let cambiado = || regs.leer32(ESTADO_ENERGIA) >> desde & 3 == quiero;
    let fallo = || {
        Fallo::plazo(&format!(
            "{} el subsistema de {} del IPU7 (estado {:#x})",
            if encender { "encender" } else { "apagar" },
            if entrada { "entrada" } else { "proceso" },
            regs.leer32(ESTADO_ENERGIA)
        ))
    };
    if encender {
        if entrada {
            d2d(regs, true)?;
            nde(regs, true, ocho);
        }
        regs.cambiar32(SUENO_CONF, 0, reloj);
        espera::exigir("el reloj propio del IPU7", 200_000, || regs.leer32(SUENO_ESTADO) & visto != 0)?;
        regs.escribir32(registro, proporcion | 0x80 << 8);
        if !espera::hasta(200_000, cambiado) {
            return Err(fallo());
        }
        regs.cambiar32(SUENO_CONF, reloj, 0);
    } else {
        regs.escribir32(registro, 0x8);
        if !espera::hasta(200_000, cambiado) {
            return Err(fallo());
        }
        if entrada {
            d2d(regs, false)?;
            nde(regs, false, ocho);
        }
    }
    Ok(())
}

/// Pone en hora el contador de tiempo.
pub fn sincronizar_reloj(regs: &Registros, siete_cinco: bool, ocho: bool) -> Result<(), Fallo> {
    if !siete_cinco {
        return contrafuerte::sincronizar_reloj(regs, &CANAL);
    }
    // El IPU8 ya toma el sello del otro lado: solo hay que esperarlo.
    if !ocho {
        regs.cambiar32(CONTROL_RELOJ_SELLO, 0, 1 << 9);
    }
    espera::exigir("el sello de tiempo del IPU7", 100_000, || regs.leer32(SELLO_VALIDO) == 1)
}

/// Hace verificar el paquete de firmware entero, que el subsistema de proceso
/// ve en `base`.
pub fn autenticar(regs: &Registros, base: u32, largo: u32) -> Result<(), Fallo> {
    regs.escribir32(FUENTE_LARGO, largo);
    regs.escribir32(FUENTE_BASE, base);
    contrafuerte::cargar_y_correr(regs, &CANAL)
}

// Colas: 0 respuestas, 1 registro del firmware, 2 reservada, 3 órdenes del
// aparato y de la 4 a la 19 las órdenes de cada flujo.
const COLAS: usize = 20;
const SALIDAS: usize = 3;
const RESPUESTAS: usize = 0;
const PRIMER_FLUJO: usize = 4;
pub const LARGO_RESPUESTA: usize = 64;
const LARGO_ORDEN: usize = 16;
const PAGINAS_COLAS: usize = 8;

fn medidas(cola: usize) -> (usize, usize) {
    match cola {
        0 => (40, LARGO_RESPUESTA),
        1 => (256, LARGO_RESPUESTA),
        2 => (0, 0),
        3 => (16, LARGO_ORDEN),
        _ => (40, LARGO_ORDEN),
    }
}

// La configuración de arranque y la de la entrada comparten página.
const CONF_ENTRADA: usize = 1024;
const LARGO_ARRANQUE: usize = 276 + 8 * COLAS;

/// La memoria que se comparte con el procesador de la entrada.
pub struct Enlace {
    conf: Coherente,
    conf_en: u32,
    colas: Coherente,
    desde: [usize; COLAS],
    /// Dónde dejó el firmware los índices; `None` si no está arrancado.
    indices: Option<usize>,
}

impl Enlace {
    pub fn nuevo(dma: &Dma, mmu: &mut Mmu, ocho: bool) -> Result<Enlace, Fallo> {
        let conf = dma.coherente(4096)?;
        let colas = dma.coherente(PAGINAS_COLAS * 4096)?;
        let conf_en = mmu.mapear(dma, &[controlador::pci::dma::Tramo { bus: conf.bus(), largo: 4096 }])?;
        let colas_en = mmu.mapear(dma, &[controlador::pci::dma::Tramo { bus: colas.bus(), largo: PAGINAS_COLAS * 4096 }])?;
        conf.poner_cero(0, 4096);
        colas.poner_cero(0, PAGINAS_COLAS * 4096);
        let pieza = |d: usize, v: u32| conf.escribir(d, v);
        // Versión 1.0.0.0 de la configuración y de los mensajes: el mayor va en
        // el último byte.
        let uno = u32::from_le_bytes([0, 0, 0, 1]);
        pieza(0, LARGO_ARRANQUE as u32);
        pieza(4, uno);
        pieza(8, 1);
        // La versión de los mensajes: la 2 en el IPU8.
        pieza(12, if ocho { u32::from_le_bytes([0, 0, 0, 2]) } else { uno });
        pieza(28, conf_en.wrapping_add(CONF_ENTRADA as u32));
        pieza(272, u32::from_le_bytes([SALIDAS as u8, 0, (COLAS - SALIDAS) as u8, 0]));
        let mut desde = [0; COLAS];
        let mut d = 0usize;
        for (i, lugar) in desde.iter_mut().enumerate() {
            let (cupo, largo) = medidas(i);
            *lugar = d;
            let conf_cola = 276 + 8 * i;
            pieza(conf_cola, colas_en.wrapping_add(d as u32));
            pieza(conf_cola + 4, largo as u32 | (cupo as u32) << 16);
            d += (cupo * largo).next_multiple_of(64);
        }
        // Que el firmware mande su registro por la cola.
        conf.escribir(CONF_ENTRADA + 68, u32::from_le_bytes([0, 1, 2, 0]));
        conf.vaciar_cache(0, 4096);
        colas.vaciar_cache(0, PAGINAS_COLAS * 4096);
        Ok(Enlace { conf, conf_en, colas, desde, indices: None })
    }

    /// Arranca el firmware, ya verificado, en el procesador de la entrada.
    pub fn arrancar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        self.indices = None;
        // La proporción del reloj de la entrada da su frecuencia en MHz.
        self.conf.escribir(32, (regs.leer32(0x2104) & 0xff) * 50 / 3);
        self.conf.vaciar_cache(0, LARGO_ARRANQUE);
        self.colas.poner_cero(0, PAGINAS_COLAS * 4096);
        self.colas.vaciar_cache(0, PAGINAS_COLAS * 4096);
        // Con el arranque verificado, la dirección de comienzo la puso el CSE.
        regs.escribir32(MICRO_COMIENZO, 0);
        for puesto in [MICRO_REINICIO, 0] {
            regs.cambiar32(MICRO_CONTROL, MICRO_REINICIO | MICRO_CORRER, puesto);
            espera::exigir("el reinicio del procesador del IPU7", 2_000_000, || regs.leer32(MICRO_CONTROL) & 3 == puesto)?;
        }
        regs.escribir32(P_ESTADO, SIN_ARRANCAR);
        regs.escribir32(P_INDICES, 0);
        regs.escribir32(P_VERSION, 0);
        regs.escribir32(P_CONF, self.conf_en);
        regs.cambiar32(MICRO_CONTROL, MICRO_REINICIO, MICRO_CORRER);
        let terminado = |e: u32| e == LISTO || e & 0xffff_0000 == 0xdead_0000;
        espera::hasta(2_000_000, || terminado(regs.leer32(P_ESTADO)));
        let estado = regs.leer32(P_ESTADO);
        if estado != LISTO {
            return Err(Fallo::protocolo(format!("el firmware del IPU7 no arrancó (estado {estado:#x})")));
        }
        let indices = regs.leer32(P_INDICES) as usize;
        if indices % 4 != 0 || indices.checked_add(8 * COLAS).is_none_or(|fin| fin > regs.largo()) {
            return Err(Fallo::protocolo(format!("el firmware del IPU7 pone sus índices en {indices:#x}")));
        }
        self.indices = Some(indices);
        Ok(())
    }

    pub fn parar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        if self.indices.take().is_none() {
            return Ok(());
        }
        let estado = regs.leer32(P_ESTADO);
        if estado != LISTO {
            return Err(Fallo::protocolo(format!("el firmware del IPU7 no está para apagarse (estado {estado:#x})")));
        }
        regs.escribir32(P_ESTADO, APAGAR);
        espera::exigir("que el firmware del IPU7 se apague", 2_000_000, || regs.leer32(P_ESTADO) == INACTIVO)?;
        regs.cambiar32(MICRO_CONTROL, MICRO_CORRER, 0);
        espera::pausa_us(15);
        regs.cambiar32(MICRO_CONTROL, 0, MICRO_REINICIO);
        Ok(())
    }

    /// Índices de lectura y escritura de una cola, ya acotados.
    fn indices(&self, regs: &Registros, cola: usize) -> Option<(usize, usize, usize)> {
        let base = self.indices? + 8 * cola;
        let cupo = medidas(cola).0;
        let (l, e) = (regs.leer32(base) as usize, regs.leer32(base + 4) as usize);
        (l < cupo && e < cupo).then_some((base, l, e))
    }

    /// Saca la siguiente respuesta del firmware.
    pub fn recibir(&mut self, regs: &Registros) -> Option<[u8; LARGO_RESPUESTA]> {
        let (base, leer, escribir) = self.indices(regs, RESPUESTAS)?;
        if leer == escribir {
            return None;
        }
        let d = self.desde[RESPUESTAS] + leer * LARGO_RESPUESTA;
        let mut r = [0; LARGO_RESPUESTA];
        self.colas.vaciar_cache(d, LARGO_RESPUESTA);
        self.colas.copiar_de(d, &mut r);
        regs.escribir32(base, ((leer + 1) % medidas(RESPUESTAS).0) as u32);
        Some(r)
    }

    /// Manda una orden al flujo `flujo`, con sus datos en `direccion`.
    pub fn mandar(&mut self, regs: &Registros, flujo: u8, tipo: u8, direccion: u32) -> Result<(), Fallo> {
        let cola = PRIMER_FLUJO + usize::from(flujo);
        let Some((base, leer, escribir)) = (cola < COLAS).then(|| self.indices(regs, cola)).flatten() else {
            return Err(Fallo::protocolo("el firmware del IPU7 no tiene lista la cola del flujo"));
        };
        let cupo = medidas(cola).0;
        if (escribir + 1) % cupo == leer {
            return Err(Fallo::protocolo(format!("la cola de órdenes del flujo {flujo} del IPU7 está llena")));
        }
        let mut orden = Vec::with_capacity(LARGO_ORDEN);
        orden.extend_from_slice(&u64::from(direccion).to_le_bytes());
        orden.extend_from_slice(&direccion.to_le_bytes());
        orden.extend_from_slice(&[flujo, 0, tipo, 0]);
        let d = self.desde[cola] + escribir * LARGO_ORDEN;
        self.colas.copiar_a(d, &orden);
        self.colas.vaciar_cache(d, LARGO_ORDEN);
        regs.escribir32(base + 4, ((escribir + 1) % cupo) as u32);
        regs.cambiar32(MICRO_CONTROL, 0, MICRO_DESPERTAR);
        Ok(())
    }
}
