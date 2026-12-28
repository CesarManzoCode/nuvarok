//! Decodificador JPEG de VCN 1 a 5.0. El de VCN 1 va dentro del motor de video
//! (`jpeg1`); lo que sigue es de 2.0 en adelante. No lleva microcódigo: un anillo
//! propio (JRBC) ejecuta escrituras de registros. Entre versiones cambian
//! dónde están los registros del aparato y cómo se le da energía y reloj
//! (`Lugares`), y en VCN 5 cómo nombra el anillo los suyos (`Numeros`). Se enciende con el primer códec y se apaga con el
//! último. Va un cuadro a la vez; las órdenes las arma solo el módulo, en el
//! espacio del manejador, y el tamaño de lo que escribe ya está comprobado
//! (`flujo_jpeg`). Sus anillos van en memoria del sistema si la hay, y si no en
//! la de video.

use alloc::collections::BTreeMap;
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use super::{flujo_jpeg, jpeg1};
use crate::base::chips::Version;
use crate::base::memoria::Memorias;
use crate::gpu::registros::{Reg, invalidar_hdp, limpiar, poner_bytes, poner32, sacar32};
use crate::interfaz::{Bloque, Bufer, Clase, Falla, MemoriaVideo, R, Registros};
use crate::smu::video::CorrienteVideo;

/// Lado máximo que lee.
pub const LADO_MAXIMO: u32 = 16384;
/// Lo que ocupa un cuadro comprimido, como mucho.
const FLUJO_MAXIMO: usize = 64 << 20;
/// Los números de estos trabajos llevan este bit: no chocan con los de dibujo.
const DE_JPEG: u64 = 1 << 63;
/// Cuántos resultados se recuerdan.
const RESULTADOS: usize = 64;
const PLAZO_ENCENDIDO_US: u64 = 100_000;
const PLAZO_CUADRO_US: u64 = 5_000_000;

// --- Registros por el BAR -------------------------------------------------------------------

const fn vcn(r: u32) -> Reg {
    Reg(Bloque::Vcn, 0, r)
}
const fn vcn1(r: u32) -> Reg {
    Reg(Bloque::Vcn, 1, r)
}
const PGFSM_CONFIG: Reg = vcn1(0x0);
const PGFSM_ESTADO: Reg = vcn1(0x1);
/// Pasos del encendido (UVDJ, bits 22 y 23) y lo que contesta el estado.
const PGFSM_ENCENDER: u32 = 1 << 22;
const PGFSM_APAGAR: u32 = 2 << 22;
const PGFSM_MASCARA: u32 = 3 << 22;
/// Desde VCN 4.0.5 la energía la da su regulador (ONO1).
const DLDO_ENCENDER: u32 = 1 << 4;
const DLDO_APAGAR: u32 = 2 << 4;
const DLDO_APAGADO: u32 = 1 << 2;
const ENERGIA_APAGADA: u32 = 1;
/// Reloj a la medida del trabajo, y las dos esperas antes de cortarlo.
const RELOJ_AJUSTE: u32 = 1 | 1 << 1 | 4 << 5;
/// En VCN 5, el reloj a la medida del decodificador y del codificador.
const RELOJ5_DEC: u32 = 1 << 16;
const RELOJ5_COD: u32 = 1 << 24;
const JMI_REINICIO: u32 = 1;
const AVISO_ANILLO: u32 = 2;
const ANILLO_SIN_LEER: u32 = 1;
const ANILLO_ESCRIBE_LECTURA: u32 = 2;
/// Orden desconocida o acceso sin respuesta, del anillo o del búfer de órdenes.
const ANILLO_ERRORES: u32 = 0x3fc;
const MOTOR_ERRORES: [(u32, &str); 10] = [
    (0x40, "cola desbordada"),
    (0x80, "cuenta de bloques desfasada"),
    (0x100, "fin de imagen fuera de lugar"),
    (0x200, "código de Huffman inválido"),
    (0x400, "marca de reinicio fuera de lugar"),
    (0x800, "marca dentro de los datos"),
    (0x1000, "plazo vencido"),
    (0x2000, "marca inválida"),
    (0x4000, "formato inválido"),
    (0x8000, "perfil inválido"),
];
/// GB_ADDR_CONFIG del motor gráfico 9.
const REPARTO_GRAFICO: Reg = Reg(Bloque::Gc, 0, 0x63e);

/// Dónde está cada registro del aparato en una generación.
pub struct Lugares {
    /// Configuración y estado del regulador, donde la energía es suya.
    regulador: Option<(Reg, Reg)>,
    energia: Reg,
    reloj_control: Reg,
    /// Máscara y valor del control de reloj al encender y al apagar.
    reloj_andando: (u32, u32),
    reloj_parado: (u32, u32),
    reloj_cortes: Reg,
    cortes: u32,
    numeros: &'static Numeros,
    reparto: Reg,
    jmi: Reg,
    avisos: Reg,
    vmid: Reg,
    anillo_control: Reg,
    base_baja: Reg,
    base_alta: Reg,
    lectura: Reg,
    escritura: Reg,
    largo: Reg,
    anillo_estado: Reg,
    motor_estado: Reg,
}

/// VCN 2.x y 3.x.
const DE_VCN2: Lugares = Lugares {
    regulador: None,
    energia: vcn1(0xa),
    reloj_control: vcn(0x1e1),
    reloj_andando: (RELOJ_AJUSTE, RELOJ_AJUSTE),
    reloj_parado: (RELOJ_AJUSTE, RELOJ_AJUSTE),
    reloj_cortes: vcn(0x1e0),
    cortes: 0x1f,
    numeros: &HASTA_VCN4,
    reparto: vcn(0xa6),
    jmi: vcn(0x192),
    avisos: vcn(0x1c1),
    vmid: vcn(0x150),
    anillo_control: vcn(0x101),
    base_baja: vcn(0x166),
    base_alta: vcn(0x167),
    lectura: vcn(0x10a),
    escritura: vcn(0x100),
    largo: vcn(0x113),
    anillo_estado: vcn(0x109),
    motor_estado: vcn(0x8b),
};

const DE_VCN4: Lugares = Lugares {
    regulador: None,
    energia: vcn1(0x3),
    reloj_control: vcn1(0x721),
    reloj_andando: (RELOJ_AJUSTE, RELOJ_AJUSTE),
    reloj_parado: (RELOJ_AJUSTE, RELOJ_AJUSTE),
    reloj_cortes: vcn1(0x720),
    cortes: 0x1b,
    numeros: &HASTA_VCN4,
    reparto: vcn1(0x5e6),
    jmi: vcn1(0x6d2),
    avisos: vcn1(0x701),
    vmid: vcn1(0x690),
    anillo_control: vcn1(0x641),
    base_baja: vcn1(0x6a6),
    base_alta: vcn1(0x6a7),
    lectura: vcn1(0x64a),
    escritura: vcn1(0x640),
    largo: vcn1(0x653),
    anillo_estado: vcn1(0x649),
    motor_estado: vcn1(0x5cb),
};

const DE_VCN405: Lugares = Lugares { regulador: Some((vcn1(0x64), vcn1(0x65))), ..DE_VCN4 };

const DE_VCN5: Lugares = Lugares {
    regulador: Some((vcn1(0x0), vcn1(0x1))),
    reloj_andando: (RELOJ5_DEC | RELOJ5_COD, 0),
    reloj_parado: (RELOJ5_DEC, RELOJ5_DEC),
    cortes: 1 | 1 << 8 | 1 << 9 | 1 << 10,
    reparto: vcn1(0x60a),
    jmi: vcn1(0x6ce),
    avisos: vcn1(0x701),
    vmid: vcn1(0x665),
    base_baja: vcn1(0x669),
    base_alta: vcn1(0x66a),
    numeros: &DE_VCN5_EN_ADELANTE,
    ..DE_VCN4
};

/// Cómo se maneja el JPEG de un chip.
#[derive(Clone, Copy)]
pub enum Forma {
    /// Con anillo y energía propios, desde VCN 2.
    Propio(&'static Lugares),
    /// VCN 1: dentro del motor de video (`jpeg1`), con la base de su segmento 1.
    DeVideo(u32),
}

/// La del bloque de video de esa versión, si su JPEG se maneja. `base`: la de
/// su segmento 1.
pub fn forma(version: Version, base: Option<u32>) -> Option<Forma> {
    match version {
        (1, 0, _) => base.map(Forma::DeVideo),
        _ => lugares(version).map(Forma::Propio),
    }
}

fn lugares(version: Version) -> Option<&'static Lugares> {
    match version {
        (2, 0, _) | (2, 2, _) | (3, 0, _) | (3, 1, _) => Some(&DE_VCN2),
        (4, 0, 0 | 2 | 4) => Some(&DE_VCN4),
        (4, 0, 5 | 6) => Some(&DE_VCN405),
        (5, 0, 0) => Some(&DE_VCN5),
        _ => None,
    }
}

// --- Registros como los nombra el anillo ----------------------------------------------------

const EXTERNO: u32 = 0x1_bfff;
const EXTERNO_DATO: u32 = 0x1_8000;
// Los del anillo iguales en todas las versiones.
const IB_LARGO: u32 = 0x4082;
const ESPERA_PLAZO: u32 = 0x4085;
const ESPERA_VALOR: u32 = 0x4084;
const ESTADO: u32 = 0x4089;
// Los del decodificador iguales en todas.
const MOTOR_CONTROL: u32 = 0x4000;
const FLUJO_BASE: u32 = 0x4001;
const FLUJO_ESCRITURA: u32 = 0x4002;
const FLUJO_LECTURA: u32 = 0x4003;
const FLUJO_LARGO: u32 = 0x4004;
const MOTOR_AVISOS: u32 = 0x400a;
const IB_ESPERA_PLAZO: u32 = 0x408e;
const IB_ESPERA_VALOR: u32 = 0x408f;

/// Cómo nombra el anillo los registros que cambian en VCN 5.
struct Numeros {
    valla_orden: u32,
    valla_dato0: u32,
    valla_dato1: u32,
    valla_baja: u32,
    valla_alta: u32,
    ib_vmid: u32,
    motor_vmid: u32,
    ib_baja: u32,
    ib_alta: u32,
    leido_baja: u32,
    leido_alta: u32,
    reinicio: u32,
    flujo_baja: u32,
    flujo_alta: u32,
    salida_baja: u32,
    salida_alta: u32,
    salida_control: u32,
    salida_escritura: u32,
    salida_lectura: u32,
    paso_luz: u32,
    paso_croma: u32,
    baldosas_luz: u32,
    baldosas_croma: u32,
    direcciones: u32,
    /// Registro lento de la memoria que se despierta mientras hay trabajo, y
    /// los dos valores que se le ponen antes y después.
    despertar: (u32, u32, u32),
    /// VCN 5 dice dónde va cada plano en registros suyos; antes, con índice.
    planos_propios: bool,
}

const HASTA_VCN4: Numeros = Numeros {
    valla_orden: 0x4029,
    valla_dato0: 0x402a,
    valla_dato1: 0x402b,
    valla_baja: 0x40ea,
    valla_alta: 0x40eb,
    ib_vmid: 0x40cf,
    motor_vmid: 0x40d1,
    ib_baja: 0x40e8,
    ib_alta: 0x40e9,
    leido_baja: 0x40ec,
    leido_alta: 0x40ed,
    reinicio: 0x402f,
    flujo_baja: 0x40e0,
    flujo_alta: 0x40e1,
    salida_baja: 0x40e2,
    salida_alta: 0x40e3,
    salida_control: 0x401c,
    salida_escritura: 0x401d,
    salida_lectura: 0x401e,
    paso_luz: 0x401f,
    paso_croma: 0x4020,
    baldosas_luz: 0x4024,
    baldosas_croma: 0x4025,
    direcciones: 0x4027,
    despertar: (0x6_8e04, 0x8001_0000, 0x1_0000),
    planos_propios: false,
};

const DE_VCN5_EN_ADELANTE: Numeros = Numeros {
    valla_orden: 0x404d,
    valla_dato0: 0x404e,
    valla_dato1: 0x404f,
    valla_baja: 0x40ab,
    valla_alta: 0x40ac,
    ib_vmid: 0x40a4,
    motor_vmid: 0x40a6,
    ib_baja: 0x40b6,
    ib_alta: 0x40b7,
    leido_baja: 0x42d4,
    leido_alta: 0x42d5,
    reinicio: 0x4051,
    flujo_baja: 0x40b2,
    flujo_alta: 0x40b3,
    salida_baja: 0x40b4,
    salida_alta: 0x40b5,
    salida_control: 0x4040,
    salida_escritura: 0x4041,
    salida_lectura: 0x4042,
    paso_luz: 0x4043,
    paso_croma: 0x4044,
    baldosas_luz: 0x4048,
    baldosas_croma: 0x4049,
    direcciones: 0x404b,
    // MMHUB 4.1, el de las Navi 4x.
    despertar: (0x6_9004, 0x8001_0000, 0x1_0000),
    planos_propios: true,
};

/// En VCN 2 a 4: la orden de aviso de interrupción y el registro que la acompaña.
const IB_AVISO_VMID: u32 = 0x4149;
const AVISO_DE_VALLA: u32 = 0x3fbc;
/// En VCN 2 a 4, el índice y el dato de los desplazamientos de cada plano.
const INDICE: u32 = 0x402c;
const DATO: u32 = 0x402d;
const NIVELES: u32 = 0x400f;
// En VCN 5.
const NIVELES5: u32 = 0x400e;
const RECORTE_INICIO: u32 = 0x401b;
const RECORTE_PASO: u32 = 0x401c;
const CONVERSION: u32 = 0x4052;
const SIN_CONVERSION: u32 = 1 | 1 << 5 | 0xff << 8;
const PLANO_LUZ: u32 = 0x41c0;
const PLANO_CROMA: u32 = 0x41c1;
const PLANO_CROMA_V: u32 = 0x41c2;

const PLAZO_ESPERA: u32 = 0x0140_0200;
/// El reinicio visto desde el reloj del sistema.
const REINICIO_HECHO: u32 = 1 << 16;
const SALIDA_AJUSTE: u32 = 0x1587 & !0x180 | 1 << 7 | 1 << 6;

// Clases de paquete: escribir un registro, leer la memoria hasta que coincida,
// esperar un registro, esperar que se escriba, nada y avisar.
const ESCRIBIR: u32 = 0;
const ESPERAR_IB: u32 = 2;
const ESPERAR: u32 = 3;
const ESPERAR_VALLA: u32 = 4;
const NADA: u32 = 6;
const AVISAR: u32 = 7;
/// Condición de `ESPERAR`: igual al valor pedido.
const IGUAL: u32 = 3;

const PALABRAS_ANILLO: u32 = 1024;
/// El anillo y los búferes de órdenes avanzan de 16 en 16 palabras.
const RELLENO: usize = 16;
/// En el búfer de un cuadro, el flujo va después de la página de las órdenes.
const LUGAR_FLUJO: usize = 4096;

pub(super) struct Ordenes(pub(super) Vec<u32>);

impl Ordenes {
    pub(super) fn paquete(&mut self, registro: u32, condicion: u32, clase: u32, valor: u32) {
        self.0.push(registro & 0x3_ffff | condicion << 24 | clase << 28);
        self.0.push(valor);
    }
    pub(super) fn poner(&mut self, registro: u32, valor: u32) {
        self.paquete(registro, 0, ESCRIBIR, valor);
    }
    pub(super) fn rellenar(&mut self) {
        while self.0.len() % RELLENO != 0 {
            self.paquete(0, 0, NADA, 0);
        }
    }
}

/// Dónde deja el cuadro: luz y, a `croma` bytes, el color.
pub struct Destino {
    pub bufer: Rc<dyn Bufer>,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    pub croma: u32,
}

struct EnVuelo {
    trabajo: u64,
    codec: u32,
    valla: u32,
    limite: Instante,
    /// Siguen vivos mientras el motor los use.
    _flujo: Box<dyn Bufer>,
    _destino: Rc<dyn Bufer>,
}

struct Codec {
    cliente: u32,
    ancho: u32,
    alto: u32,
}

pub enum Como {
    EnCurso,
    Terminado,
    Fallido(Falla),
}

pub struct Jpeg {
    forma: Forma,
    corriente: CorrienteVideo,
    /// El reparto en baldosas se copia del motor gráfico 9; en los demás queda
    /// como lo dejó el firmware.
    graficos9: bool,
    anillo: Box<dyn Bufer>,
    /// La página donde el motor escribe la valla.
    valla: Box<dyn Bufer>,
    escritura: u32,
    encendido: bool,
    numero: u32,
    en_vuelo: Option<EnVuelo>,
    /// Lo que usaba un motor que no se dejó apagar.
    retenidos: Vec<EnVuelo>,
    /// VCN 1 se colgó: hay que apagar el motor de video para reiniciarlo.
    colgado: bool,
    resultados: BTreeMap<u64, Option<Falla>>,
    codecs: BTreeMap<u32, Codec>,
    siguiente: u32,
}

/// Si el número es de un trabajo de aquí.
pub fn es_trabajo(trabajo: u64) -> bool {
    trabajo & DE_JPEG != 0
}

fn reservar(memorias: &Memorias, largo: usize) -> R<Box<dyn Bufer>> {
    Ok(if memorias.hay_sistema() {
        Box::new(memorias.reservar_sistema(largo, 4096)?)
    } else {
        Box::new(memorias.reservar_video(largo, 4096)?)
    })
}

fn estado(regs: &dyn Registros, lugares: &Lugares) -> String {
    let motor = lugares.motor_estado.leer(regs);
    let mut s = format!(
        "anillo {:#x} (lectura {:#x}, escritura {:#x}), motor {:#x}",
        lugares.anillo_estado.leer(regs),
        lugares.lectura.leer(regs),
        lugares.escritura.leer(regs),
        motor
    );
    for (_, que) in MOTOR_ERRORES.iter().filter(|(bit, _)| motor & bit != 0) {
        s.push_str(", ");
        s.push_str(que);
    }
    s
}

impl Jpeg {
    pub fn nuevo(memorias: &Memorias, forma: Forma, corriente: CorrienteVideo, graficos9: bool) -> R<Jpeg> {
        Ok(Jpeg {
            forma,
            corriente,
            graficos9,
            anillo: reservar(memorias, PALABRAS_ANILLO as usize * 4)?,
            valla: reservar(memorias, 4096)?,
            escritura: 0,
            encendido: false,
            numero: 0,
            en_vuelo: None,
            retenidos: Vec::new(),
            colgado: false,
            resultados: BTreeMap::new(),
            codecs: BTreeMap::new(),
            siguiente: 1,
        })
    }

    // --- Encendido --------------------------------------------------------------------------

    fn encender(&mut self, regs: &dyn Registros) -> R<()> {
        if self.encendido {
            return Ok(());
        }
        if !self.retenidos.is_empty() {
            return Err(Falla::nueva("JPEG: el motor se colgó y no se dejó apagar"));
        }
        let Forma::Propio(l) = self.forma else {
            // Lo enciende el motor de video, y el anillo se programa en cada cuadro.
            self.encendido = true;
            return Ok(());
        };
        self.dar_energia(regs, l)?;
        let r = self.iniciar(regs, l);
        self.encendido = r.is_ok();
        r.map_err(|f| match self.detener(regs, l) {
            Ok(()) => f,
            Err(g) => Falla::nueva(format!("{}; y al apagarlo: {}", f, g)),
        })
    }

    /// Sin energía los demás registros del bloque no contestan: si esto falla
    /// no se toca ninguno.
    fn dar_energia(&self, regs: &dyn Registros, l: &Lugares) -> R<()> {
        self.corriente.poner(regs, true)?;
        if let Some((config, estado)) = l.regulador {
            config.escribir(regs, DLDO_ENCENDER);
            estado.esperar(regs, "encendido del JPEG", DLDO_APAGADO, 0, PLAZO_ENCENDIDO_US)?;
        } else {
            PGFSM_CONFIG.escribir(regs, PGFSM_ENCENDER);
            PGFSM_ESTADO.esperar(regs, "encendido del JPEG", PGFSM_MASCARA, 0, PLAZO_ENCENDIDO_US)?;
        }
        Ok(())
    }

    fn iniciar(&mut self, regs: &dyn Registros, l: &Lugares) -> R<()> {
        l.energia.cambiar(regs, ENERGIA_APAGADA, 0);
        l.reloj_control.cambiar(regs, l.reloj_andando.0, l.reloj_andando.1);
        l.reloj_cortes.cambiar(regs, l.cortes, 0);
        if self.graficos9 {
            l.reparto.escribir(regs, REPARTO_GRAFICO.leer(regs));
        }
        l.jmi.cambiar(regs, JMI_REINICIO, 0);
        l.avisos.cambiar(regs, AVISO_ANILLO, AVISO_ANILLO);

        limpiar(&*self.anillo, 0, self.anillo.largo());
        let base = self.anillo.direccion();
        l.vmid.escribir(regs, 0);
        l.anillo_control.escribir(regs, ANILLO_SIN_LEER | ANILLO_ESCRIBE_LECTURA);
        l.base_baja.escribir(regs, base as u32);
        l.base_alta.escribir(regs, (base >> 32) as u32);
        l.lectura.escribir(regs, 0);
        l.escritura.escribir(regs, 0);
        l.anillo_control.escribir(regs, ANILLO_ESCRIBE_LECTURA);
        l.largo.escribir(regs, PALABRAS_ANILLO);
        self.escritura = 0;
        let leido = l.largo.leer(regs);
        if leido != PALABRAS_ANILLO {
            return Err(Falla::nueva(format!("JPEG: el anillo no quedó programado: su largo se lee {:#x}", leido)));
        }
        Ok(())
    }

    fn detener(&self, regs: &dyn Registros, l: &Lugares) -> R<()> {
        l.jmi.cambiar(regs, JMI_REINICIO, JMI_REINICIO);
        l.reloj_control.cambiar(regs, l.reloj_parado.0, l.reloj_parado.1);
        l.reloj_cortes.cambiar(regs, l.cortes, l.cortes);
        l.energia.cambiar(regs, ENERGIA_APAGADA, ENERGIA_APAGADA);
        if let Some((config, estado)) = l.regulador {
            config.escribir(regs, DLDO_APAGAR);
            estado.esperar(regs, "apagado del JPEG", DLDO_APAGADO, DLDO_APAGADO, PLAZO_ENCENDIDO_US)?;
        } else {
            PGFSM_CONFIG.escribir(regs, PGFSM_APAGAR);
            PGFSM_ESTADO.esperar(regs, "apagado del JPEG", PGFSM_MASCARA, PGFSM_APAGAR, PLAZO_ENCENDIDO_US)?;
        }
        self.corriente.poner(regs, false)
    }

    /// Apaga el motor; el cuadro que tuviera se da por perdido. Los códecs
    /// siguen: el próximo cuadro lo enciende otra vez.
    pub fn apagar(&mut self, regs: &dyn Registros, motivo: &str) -> R<()> {
        if !self.encendido {
            return Ok(());
        }
        self.encendido = false;
        let r = match self.forma {
            Forma::Propio(l) => self.detener(regs, l),
            Forma::DeVideo(_) => Ok(()),
        };
        if let Some(e) = self.en_vuelo.take() {
            self.anotar(e.trabajo, Some(Falla::nueva(format!("JPEG: {}", motivo))));
            // En VCN 1 lo que va a medias solo lo corta apagar el motor de video.
            let dentro = matches!(self.forma, Forma::DeVideo(_));
            self.colgado |= dentro;
            if r.is_err() || dentro {
                self.retenidos.push(e);
            }
        }
        r
    }

    /// Si va dentro del motor de video (VCN 1): ese motor tiene que estar en
    /// marcha y no puede trabajar a la vez.
    pub fn de_video(&self) -> bool {
        matches!(self.forma, Forma::DeVideo(_))
    }

    /// Espera al cuadro en vuelo, si hay uno. Su fallo queda anotado en él.
    pub fn vaciar(&mut self, regs: &dyn Registros, memorias: &Memorias) {
        if let Some(trabajo) = self.en_vuelo.as_ref().map(|e| e.trabajo) {
            let _ = self.esperar(regs, memorias, trabajo);
        }
    }

    /// Si hay que apagar el motor de video para soltar lo que quedó a medias.
    pub fn pide_reinicio(&self) -> bool {
        self.colgado
    }

    /// El motor de video se apagó: ya no lee nada.
    pub fn reiniciado(&mut self) {
        self.colgado = false;
        self.retenidos.clear();
    }

    pub fn sin_codecs(&self) -> bool {
        self.codecs.is_empty()
    }

    // --- Códecs -----------------------------------------------------------------------------

    pub fn abrir(&mut self, regs: &dyn Registros, cliente: u32, ancho: u32, alto: u32) -> R<u32> {
        self.encender(regs)?;
        let id = self.siguiente;
        self.siguiente = id.checked_add(1).ok_or_else(|| Falla::nueva("JPEG: se acabaron los números de códec"))?;
        self.codecs.insert(id, Codec { cliente, ancho, alto });
        Ok(id)
    }

    /// Cierra un códec cuando termine su cuadro; con el último se apaga.
    pub fn cerrar(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32) -> R<()> {
        self.codecs.remove(&id).ok_or_else(|| Falla::nueva(format!("JPEG: no existe el códec {}", id)))?;
        if let Some(trabajo) = self.en_vuelo.as_ref().filter(|e| e.codec == id).map(|e| e.trabajo) {
            // Su fallo queda anotado en el trabajo.
            let _ = self.esperar(regs, memorias, trabajo);
        }
        if self.codecs.is_empty() { self.apagar(regs, "se cerró el códec") } else { Ok(()) }
    }

    pub fn cerrar_cliente(&mut self, regs: &dyn Registros, memorias: &Memorias, cliente: u32) -> R<()> {
        let suyos: Vec<u32> = self.codecs.iter().filter(|(_, c)| c.cliente == cliente).map(|(id, _)| *id).collect();
        let mut r = Ok(());
        for id in suyos {
            r = r.and(self.cerrar(regs, memorias, id));
        }
        r
    }

    // --- Trabajos ---------------------------------------------------------------------------

    pub fn decodificar(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32, datos: &[u8], destino: &Destino) -> R<u64> {
        let codec = self.codecs.get(&id).ok_or_else(|| Falla::nueva(format!("JPEG: no existe el códec {}", id)))?;
        if datos.len() > FLUJO_MAXIMO {
            return Err(Falla::nueva(format!("JPEG: el cuadro mide {} bytes; hasta {}", datos.len(), FLUJO_MAXIMO)));
        }
        let cuadro = flujo_jpeg::revisar(datos)?;
        if cuadro.ancho > codec.ancho || cuadro.alto > codec.alto {
            return Err(Falla::nueva(format!(
                "JPEG: el cuadro es de {}×{} y el códec se abrió para {}×{}",
                cuadro.ancho, cuadro.alto, codec.ancho, codec.alto
            )));
        }
        // El motor escribe bloques enteros de 16×16.
        let (ancho, alto) = (cuadro.ancho.next_multiple_of(16), cuadro.alto.next_multiple_of(16));
        let luz = u64::from(destino.paso) * u64::from(alto);
        let fin = u64::from(destino.croma) + luz / 2;
        if ancho > destino.paso || destino.paso % 16 != 0 || luz > u64::from(destino.croma) || fin > destino.bufer.largo() as u64 {
            return Err(Falla::nueva(format!(
                "JPEG: el cuadro de {}×{} no cabe en el búfer de {}×{}",
                cuadro.ancho, cuadro.alto, destino.ancho, destino.alto
            )));
        }
        self.vaciar(regs, memorias);
        self.encender(regs)?;

        // En múltiplos de 128 bytes; la reserva viene en cero.
        let largo = cuadro.datos.len().next_multiple_of(128);
        let flujo = reservar(memorias, LUGAR_FLUJO + largo)?;
        poner_bytes(&*flujo, LUGAR_FLUJO, &cuadro.datos);
        let comprimido = flujo.direccion() + LUGAR_FLUJO as u64;
        let ib = match self.forma {
            Forma::Propio(l) => ordenes(l.numeros, comprimido, largo as u32 / 4, destino),
            Forma::DeVideo(base) => jpeg1::ordenes(base, comprimido, largo as u32 / 4, destino),
        };
        for (i, p) in ib.iter().enumerate() {
            poner32(&*flujo, i * 4, *p);
        }

        self.numero = self.numero.wrapping_add(1).max(1);
        let valla = self.numero;
        let (anillo, donde, ordenes, cuantas) =
            (self.anillo.direccion(), self.valla.direccion(), flujo.direccion(), ib.len() as u32);
        let vuelta = match self.forma {
            Forma::Propio(l) => vuelta(l.numeros, anillo, donde, ordenes, cuantas, valla),
            Forma::DeVideo(base) => {
                // VCN 1 no dice cuánto mide su anillo: cada cuadro empieza en cero.
                limpiar(&*self.anillo, 0, self.anillo.largo());
                jpeg1::iniciar(regs, anillo, REPARTO_GRAFICO.leer(regs))?;
                self.escritura = 0;
                jpeg1::vuelta(base, anillo, donde, ordenes, cuantas, valla)
            }
        };
        for p in &vuelta {
            poner32(&*self.anillo, self.escritura as usize * 4, *p);
            self.escritura = (self.escritura + 1) % PALABRAS_ANILLO;
        }
        memorias.vaciar_hdp();
        match self.forma {
            Forma::Propio(l) => l.escritura.escribir(regs, self.escritura),
            Forma::DeVideo(_) => jpeg1::avanzar(regs, self.escritura),
        }

        let trabajo = DE_JPEG | u64::from(valla);
        self.en_vuelo = Some(EnVuelo {
            trabajo,
            codec: id,
            valla,
            limite: Instante::ahora().mas(Duracion::desde_us(PLAZO_CUADRO_US)),
            _flujo: flujo,
            _destino: destino.bufer.clone(),
        });
        Ok(trabajo)
    }

    fn anotar(&mut self, trabajo: u64, falla: Option<Falla>) {
        self.resultados.insert(trabajo, falla);
        while self.resultados.len() > RESULTADOS {
            self.resultados.pop_first();
        }
    }

    /// Recoge el cuadro que haya terminado. Uno con error, o que pasó su plazo,
    /// deja el motor apagado: así el siguiente empieza de limpio.
    pub fn recoger(&mut self, regs: &dyn Registros, memorias: &Memorias) {
        let Some(e) = &self.en_vuelo else { return };
        let trabajo = e.trabajo;
        // Lo que el motor escribe en la memoria de video se lee sin caché.
        let en_video = self.valla.clase() == Clase::Video;
        if en_video {
            invalidar_hdp(regs);
        }
        let llego = sacar32(&*self.valla, 0) == e.valla;
        if !llego && !e.limite.vencido() {
            return;
        }
        let errores = MOTOR_ERRORES.iter().fold(0u32, |m, (bit, _)| m | bit);
        let mal = match self.forma {
            Forma::Propio(l) => l.anillo_estado.leer(regs) & ANILLO_ERRORES != 0 || l.motor_estado.leer(regs) & errores != 0,
            Forma::DeVideo(_) => jpeg1::mal(regs),
        };
        if llego && !mal {
            self.en_vuelo = None;
            // El procesador va a leer lo que el motor escribió.
            memorias.vaciar_hdp();
            if en_video {
                invalidar_hdp(regs);
            }
            self.anotar(trabajo, None);
            return;
        }
        let que = if llego { "el motor rechazó el cuadro" } else { "el cuadro no terminó a tiempo" };
        let dice = match self.forma {
            Forma::Propio(l) => estado(regs, l),
            Forma::DeVideo(_) => jpeg1::estado(regs),
        };
        let mut motivo = format!("{}: {}", que, dice);
        if let Err(f) = self.apagar(regs, &motivo) {
            motivo.push_str(&format!("; y no se dejó apagar: {}", f));
            self.anotar(trabajo, Some(Falla::nueva(format!("JPEG: {}", motivo))));
        }
    }

    pub fn como(&mut self, regs: &dyn Registros, memorias: &Memorias, trabajo: u64) -> R<Como> {
        self.recoger(regs, memorias);
        if self.en_vuelo.as_ref().is_some_and(|e| e.trabajo == trabajo) {
            return Ok(Como::EnCurso);
        }
        match self.resultados.get(&trabajo) {
            Some(None) => Ok(Como::Terminado),
            Some(Some(f)) => Ok(Como::Fallido(f.clone())),
            None => Err(Falla::nueva(format!("JPEG: no se conoce el trabajo {:#x} (se recuerdan los últimos {})", trabajo, RESULTADOS))),
        }
    }

    /// Acaba siempre: `recoger` pone el límite.
    pub fn esperar(&mut self, regs: &dyn Registros, memorias: &Memorias, trabajo: u64) -> R<()> {
        loop {
            match self.como(regs, memorias, trabajo)? {
                Como::EnCurso => regs.dormir_us(200),
                Como::Terminado => return Ok(()),
                Como::Fallido(f) => return Err(f),
            }
        }
    }
}

/// Las órdenes de un cuadro. `palabras`: lo que mide el flujo.
fn ordenes(n: &Numeros, flujo: u64, palabras: u32, destino: &Destino) -> Vec<u32> {
    let mut o = Ordenes(Vec::with_capacity(96));
    // Reinicio del decodificador, comprobado al ponerlo y al quitarlo.
    o.poner(n.reinicio, 1);
    o.poner(IB_ESPERA_PLAZO, PLAZO_ESPERA);
    o.poner(IB_ESPERA_VALOR, REINICIO_HECHO);
    o.paquete(n.reinicio, IGUAL, ESPERAR, REINICIO_HECHO);
    o.poner(n.reinicio, 0);
    o.poner(IB_ESPERA_VALOR, 0);
    o.paquete(n.reinicio, IGUAL, ESPERAR, REINICIO_HECHO);

    o.poner(n.flujo_alta, (flujo >> 32) as u32);
    o.poner(n.flujo_baja, flujo as u32);
    o.poner(FLUJO_BASE, 0);
    o.poner(FLUJO_LARGO, 0xffff_fff0);
    o.poner(FLUJO_ESCRITURA, palabras);

    // Los dos planos tienen el mismo paso en bytes; va en unidades de 16.
    o.poner(n.paso_luz, destino.paso >> 4);
    o.poner(n.paso_croma, destino.paso >> 4);
    o.poner(n.direcciones, 0);
    o.poner(n.baldosas_luz, 0);
    o.poner(n.baldosas_croma, 0);
    let salida = destino.bufer.direccion();
    o.poner(n.salida_alta, (salida >> 32) as u32);
    o.poner(n.salida_baja, salida as u32);
    if n.planos_propios {
        o.poner(PLANO_LUZ, 0);
        o.poner(PLANO_CROMA, destino.croma);
        o.poner(PLANO_CROMA_V, 0);
        // Sin recorte ni conversión de color.
        o.poner(RECORTE_INICIO, 0);
        o.poner(RECORTE_PASO, 1 << 16 | 1);
        o.poner(CONVERSION, SIN_CONVERSION);
        o.poner(NIVELES5, 0);
    } else {
        o.poner(INDICE, 0);
        o.poner(DATO, 0);
        o.poner(INDICE, 1);
        o.poner(DATO, destino.croma);
        o.poner(NIVELES, 0);
    }
    o.poner(n.salida_lectura, 0);
    o.poner(n.salida_control, SALIDA_AJUSTE);
    o.poner(MOTOR_AVISOS, 0xffff_fffe);
    o.poner(MOTOR_CONTROL, 6);

    // Leyó todo el flujo y la salida quedó vacía.
    o.poner(IB_ESPERA_VALOR, palabras);
    o.poner(IB_ESPERA_PLAZO, PLAZO_ESPERA);
    o.paquete(FLUJO_LECTURA, IGUAL, ESPERAR, 0xffff_ffff);
    o.poner(IB_ESPERA_VALOR, 0xffff_ffff);
    o.paquete(n.salida_escritura, IGUAL, ESPERAR, 1);
    o.poner(MOTOR_CONTROL, 4);
    o.rellenar();
    o.0
}

/// Lo que va en el anillo por cada cuadro: el búfer de órdenes y su valla.
fn vuelta(n: &Numeros, anillo: u64, donde_valla: u64, ib: u64, palabras: u32, valla: u32) -> Vec<u32> {
    let mut o = Ordenes(Vec::with_capacity(64));
    let (despertar, antes, despues) = n.despertar;
    o.poner(EXTERNO, despertar);
    o.poner(EXTERNO_DATO, antes);

    // Todo en el espacio 0, el del manejador.
    if !n.planos_propios {
        o.poner(IB_AVISO_VMID, 0);
    }
    o.poner(n.ib_vmid, 0);
    o.poner(n.motor_vmid, 0);
    o.poner(n.ib_baja, ib as u32);
    o.poner(n.ib_alta, (ib >> 32) as u32);
    o.poner(IB_LARGO, palabras);
    o.poner(n.leido_baja, anillo as u32);
    o.poner(n.leido_alta, (anillo >> 32) as u32);
    o.paquete(0, 0, ESPERAR_IB, 0);
    o.poner(ESPERA_PLAZO, PLAZO_ESPERA);
    o.poner(ESPERA_VALOR, 2);
    o.paquete(ESTADO, IGUAL, ESPERAR, 2);

    o.poner(n.valla_dato0, valla);
    o.poner(n.valla_dato1, valla);
    o.poner(n.valla_baja, donde_valla as u32);
    o.poner(n.valla_alta, (donde_valla >> 32) as u32);
    o.poner(n.valla_orden, 8);
    o.paquete(n.valla_orden, 0, ESPERAR_VALLA, 0);
    if n.planos_propios {
        o.paquete(0, 0, NADA, 0);
        o.paquete(0, 0, NADA, 0);
    } else {
        o.poner(EXTERNO, AVISO_DE_VALLA);
        o.poner(EXTERNO_DATO, 1);
    }
    o.paquete(0, 0, AVISAR, 0);

    o.poner(EXTERNO, despertar);
    o.poner(EXTERNO_DATO, despues);
    o.rellenar();
    o.0
}
