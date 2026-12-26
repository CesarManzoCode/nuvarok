//! Decodificador JPEG de VCN 2.0 y 2.2 (Renoir, Lucienne, Cezanne, Barceló). No
//! lleva microcódigo: un anillo propio (JRBC) ejecuta escrituras de registros.
//! Se enciende con el primer códec y se apaga con el último. Va un cuadro a la
//! vez; las órdenes las arma solo el módulo, en el espacio del manejador, y el
//! tamaño de lo que escribe ya está comprobado (`flujo_jpeg`).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use super::flujo_jpeg;
use crate::base::memoria::{BuferSistema, Memorias};
use crate::gpu::registros::{Reg, limpiar, poner_bytes, poner32, sacar32};
use crate::interfaz::{Bloque, Bufer, Falla, MemoriaVideo, R, Registros};
use crate::smu::v12::{Mensaje, mandar};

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
const ENERGIA: Reg = vcn1(0xa);
const ENERGIA_APAGADA: u32 = 1;
const RELOJ_CONTROL: Reg = vcn(0x1e1);
/// Reloj a la medida del trabajo, y las dos esperas antes de cortarlo.
const RELOJ_AJUSTE: u32 = 1 | 1 << 1 | 4 << 5;
const RELOJ_CORTES: Reg = vcn(0x1e0);
const RELOJ_CORTES_TODOS: u32 = 0x1f;
const REPARTO: Reg = vcn(0xa6);
const JMI_CONTROL: Reg = vcn(0x192);
const JMI_REINICIO: u32 = 1;
const AVISOS: Reg = vcn(0x1c1);
const AVISO_ANILLO: u32 = 2;
const ANILLO_VMID: Reg = vcn(0x150);
const ANILLO_CONTROL: Reg = vcn(0x101);
const ANILLO_SIN_LEER: u32 = 1;
const ANILLO_ESCRIBE_LECTURA: u32 = 2;
const ANILLO_BASE_BAJA: Reg = vcn(0x166);
const ANILLO_BASE_ALTA: Reg = vcn(0x167);
const ANILLO_LECTURA: Reg = vcn(0x10a);
const ANILLO_ESCRITURA: Reg = vcn(0x100);
const ANILLO_LARGO: Reg = vcn(0x113);
const ANILLO_ESTADO: Reg = vcn(0x109);
/// Orden desconocida o acceso sin respuesta, del anillo o del búfer de órdenes.
const ANILLO_ERRORES: u32 = 0x3fc;
const MOTOR_ESTADO: Reg = vcn(0x8b);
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
/// GB_ADDR_CONFIG del motor gráfico.
const REPARTO_GRAFICO: Reg = Reg(Bloque::Gc, 0, 0x63e);

// --- Registros como los nombra el anillo ----------------------------------------------------

const EXTERNO: u32 = 0x1_bfff;
const EXTERNO_DATO: u32 = 0x1_8000;
const VALLA_ORDEN: u32 = 0x4029;
const VALLA_DATO0: u32 = 0x402a;
const VALLA_DATO1: u32 = 0x402b;
const VALLA_BAJA: u32 = 0x40ea;
const VALLA_ALTA: u32 = 0x40eb;
const IB_AVISO_VMID: u32 = 0x4149;
const IB_VMID: u32 = 0x40cf;
const MOTOR_VMID: u32 = 0x40d1;
const IB_BAJA: u32 = 0x40e8;
const IB_ALTA: u32 = 0x40e9;
const IB_LARGO: u32 = 0x4082;
const LEIDO_BAJA: u32 = 0x40ec;
const LEIDO_ALTA: u32 = 0x40ed;
const ESPERA_PLAZO: u32 = 0x4085;
const ESPERA_VALOR: u32 = 0x4084;
const ESTADO: u32 = 0x4089;

const MOTOR_CONTROL: u32 = 0x4000;
const FLUJO_BASE: u32 = 0x4001;
const FLUJO_ESCRITURA: u32 = 0x4002;
const FLUJO_LECTURA: u32 = 0x4003;
const FLUJO_LARGO: u32 = 0x4004;
const MOTOR_AVISOS: u32 = 0x400a;
const NIVELES: u32 = 0x400f;
const SALIDA_CONTROL: u32 = 0x401c;
const SALIDA_ESCRITURA: u32 = 0x401d;
const SALIDA_LECTURA: u32 = 0x401e;
const PASO_LUZ: u32 = 0x401f;
const PASO_CROMA: u32 = 0x4020;
const BALDOSAS_LUZ: u32 = 0x4024;
const BALDOSAS_CROMA: u32 = 0x4025;
const DIRECCIONES: u32 = 0x4027;
const INDICE: u32 = 0x402c;
const DATO: u32 = 0x402d;
const REINICIO: u32 = 0x402f;
const IB_ESPERA_PLAZO: u32 = 0x408e;
const IB_ESPERA_VALOR: u32 = 0x408f;
const FLUJO_BAJA: u32 = 0x40e0;
const FLUJO_ALTA: u32 = 0x40e1;
const SALIDA_BAJA: u32 = 0x40e2;
const SALIDA_ALTA: u32 = 0x40e3;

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

struct Ordenes(Vec<u32>);

impl Ordenes {
    fn paquete(&mut self, registro: u32, condicion: u32, clase: u32, valor: u32) {
        self.0.push(registro & 0x3_ffff | condicion << 24 | clase << 28);
        self.0.push(valor);
    }
    fn poner(&mut self, registro: u32, valor: u32) {
        self.paquete(registro, 0, ESCRIBIR, valor);
    }
    fn rellenar(&mut self) {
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
    _flujo: BuferSistema,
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
    anillo: BuferSistema,
    /// La página donde el motor escribe la valla.
    valla: BuferSistema,
    escritura: u32,
    encendido: bool,
    numero: u32,
    en_vuelo: Option<EnVuelo>,
    /// Lo que usaba un motor que no se dejó apagar.
    retenidos: Vec<EnVuelo>,
    resultados: BTreeMap<u64, Option<Falla>>,
    codecs: BTreeMap<u32, Codec>,
    siguiente: u32,
}

/// Si el número es de un trabajo de aquí.
pub fn es_trabajo(trabajo: u64) -> bool {
    trabajo & DE_JPEG != 0
}

fn estado(regs: &dyn Registros) -> String {
    let motor = MOTOR_ESTADO.leer(regs);
    let mut s = format!(
        "anillo {:#x} (lectura {:#x}, escritura {:#x}), motor {:#x}",
        ANILLO_ESTADO.leer(regs),
        ANILLO_LECTURA.leer(regs),
        ANILLO_ESCRITURA.leer(regs),
        motor
    );
    for (_, que) in MOTOR_ERRORES.iter().filter(|(bit, _)| motor & bit != 0) {
        s.push_str(", ");
        s.push_str(que);
    }
    s
}

impl Jpeg {
    pub fn nuevo(memorias: &Memorias) -> R<Jpeg> {
        Ok(Jpeg {
            anillo: memorias.reservar_sistema(PALABRAS_ANILLO as usize * 4, 4096)?,
            valla: memorias.reservar_sistema(4096, 4096)?,
            escritura: 0,
            encendido: false,
            numero: 0,
            en_vuelo: None,
            retenidos: Vec::new(),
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
        Self::dar_energia(regs)?;
        let r = self.iniciar(regs);
        self.encendido = r.is_ok();
        r.map_err(|f| match Self::detener(regs) {
            Ok(()) => f,
            Err(g) => Falla::nueva(format!("{}; y al apagarlo: {}", f, g)),
        })
    }

    /// Sin energía los demás registros del bloque no contestan: si esto falla
    /// no se toca ninguno.
    fn dar_energia(regs: &dyn Registros) -> R<()> {
        mandar(regs, Mensaje::EncenderJpeg, 0)?;
        PGFSM_CONFIG.escribir(regs, PGFSM_ENCENDER);
        PGFSM_ESTADO.esperar(regs, "encendido del JPEG", PGFSM_MASCARA, 0, PLAZO_ENCENDIDO_US)?;
        Ok(())
    }

    fn iniciar(&mut self, regs: &dyn Registros) -> R<()> {
        ENERGIA.cambiar(regs, ENERGIA_APAGADA, 0);
        RELOJ_CONTROL.cambiar(regs, RELOJ_AJUSTE, RELOJ_AJUSTE);
        RELOJ_CORTES.cambiar(regs, RELOJ_CORTES_TODOS, 0);
        REPARTO.escribir(regs, REPARTO_GRAFICO.leer(regs));
        JMI_CONTROL.cambiar(regs, JMI_REINICIO, 0);
        AVISOS.cambiar(regs, AVISO_ANILLO, AVISO_ANILLO);

        limpiar(&self.anillo, 0, self.anillo.largo());
        let base = self.anillo.direccion();
        ANILLO_VMID.escribir(regs, 0);
        ANILLO_CONTROL.escribir(regs, ANILLO_SIN_LEER | ANILLO_ESCRIBE_LECTURA);
        ANILLO_BASE_BAJA.escribir(regs, base as u32);
        ANILLO_BASE_ALTA.escribir(regs, (base >> 32) as u32);
        ANILLO_LECTURA.escribir(regs, 0);
        ANILLO_ESCRITURA.escribir(regs, 0);
        ANILLO_CONTROL.escribir(regs, ANILLO_ESCRIBE_LECTURA);
        ANILLO_LARGO.escribir(regs, PALABRAS_ANILLO);
        self.escritura = 0;
        let leido = ANILLO_LARGO.leer(regs);
        if leido != PALABRAS_ANILLO {
            return Err(Falla::nueva(format!("JPEG: el anillo no quedó programado: su largo se lee {:#x}", leido)));
        }
        Ok(())
    }

    fn detener(regs: &dyn Registros) -> R<()> {
        JMI_CONTROL.cambiar(regs, JMI_REINICIO, JMI_REINICIO);
        RELOJ_CONTROL.cambiar(regs, RELOJ_AJUSTE, RELOJ_AJUSTE);
        RELOJ_CORTES.cambiar(regs, RELOJ_CORTES_TODOS, RELOJ_CORTES_TODOS);
        ENERGIA.cambiar(regs, ENERGIA_APAGADA, ENERGIA_APAGADA);
        PGFSM_CONFIG.escribir(regs, PGFSM_APAGAR);
        PGFSM_ESTADO.esperar(regs, "apagado del JPEG", PGFSM_MASCARA, PGFSM_APAGAR, PLAZO_ENCENDIDO_US)?;
        mandar(regs, Mensaje::ApagarJpeg, 0)?;
        Ok(())
    }

    /// Apaga el motor; el cuadro que tuviera se da por perdido. Los códecs
    /// siguen: el próximo cuadro lo enciende otra vez.
    pub fn apagar(&mut self, regs: &dyn Registros, motivo: &str) -> R<()> {
        if !self.encendido {
            return Ok(());
        }
        self.encendido = false;
        let r = Self::detener(regs);
        if let Some(e) = self.en_vuelo.take() {
            self.anotar(e.trabajo, Some(Falla::nueva(format!("JPEG: {}", motivo))));
            if r.is_err() {
                self.retenidos.push(e);
            }
        }
        r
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
        if let Some(trabajo) = self.en_vuelo.as_ref().map(|e| e.trabajo) {
            let _ = self.esperar(regs, memorias, trabajo);
        }
        self.encender(regs)?;

        // En múltiplos de 128 bytes; la reserva viene en cero.
        let largo = cuadro.datos.len().next_multiple_of(128);
        let flujo = memorias.reservar_sistema(LUGAR_FLUJO + largo, 4096)?;
        poner_bytes(&flujo, LUGAR_FLUJO, &cuadro.datos);
        let ib = ordenes(flujo.direccion() + LUGAR_FLUJO as u64, largo as u32 / 4, destino);
        for (i, p) in ib.iter().enumerate() {
            poner32(&flujo, i * 4, *p);
        }

        self.numero = self.numero.wrapping_add(1).max(1);
        let valla = self.numero;
        let vuelta = vuelta(self.anillo.direccion(), self.valla.direccion(), flujo.direccion(), ib.len() as u32, valla);
        for p in &vuelta {
            poner32(&self.anillo, self.escritura as usize * 4, *p);
            self.escritura = (self.escritura + 1) % PALABRAS_ANILLO;
        }
        memorias.vaciar_hdp();
        ANILLO_ESCRITURA.escribir(regs, self.escritura);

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
        let llego = sacar32(&self.valla, 0) == e.valla;
        if !llego && !e.limite.vencido() {
            return;
        }
        let errores = MOTOR_ERRORES.iter().fold(0u32, |m, (bit, _)| m | bit);
        let mal = ANILLO_ESTADO.leer(regs) & ANILLO_ERRORES != 0 || MOTOR_ESTADO.leer(regs) & errores != 0;
        if llego && !mal {
            self.en_vuelo = None;
            // El procesador va a leer lo que el motor escribió.
            memorias.vaciar_hdp();
            self.anotar(trabajo, None);
            return;
        }
        let que = if llego { "el motor rechazó el cuadro" } else { "el cuadro no terminó a tiempo" };
        let mut motivo = format!("{}: {}", que, estado(regs));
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
fn ordenes(flujo: u64, palabras: u32, destino: &Destino) -> Vec<u32> {
    let mut o = Ordenes(Vec::with_capacity(96));
    // Reinicio del decodificador, comprobado al ponerlo y al quitarlo.
    o.poner(REINICIO, 1);
    o.poner(IB_ESPERA_PLAZO, PLAZO_ESPERA);
    o.poner(IB_ESPERA_VALOR, REINICIO_HECHO);
    o.paquete(REINICIO, IGUAL, ESPERAR, REINICIO_HECHO);
    o.poner(REINICIO, 0);
    o.poner(IB_ESPERA_VALOR, 0);
    o.paquete(REINICIO, IGUAL, ESPERAR, REINICIO_HECHO);

    o.poner(FLUJO_ALTA, (flujo >> 32) as u32);
    o.poner(FLUJO_BAJA, flujo as u32);
    o.poner(FLUJO_BASE, 0);
    o.poner(FLUJO_LARGO, 0xffff_fff0);
    o.poner(FLUJO_ESCRITURA, palabras);

    // Los dos planos tienen el mismo paso en bytes; va en unidades de 16.
    o.poner(PASO_LUZ, destino.paso >> 4);
    o.poner(PASO_CROMA, destino.paso >> 4);
    o.poner(DIRECCIONES, 0);
    o.poner(BALDOSAS_LUZ, 0);
    o.poner(BALDOSAS_CROMA, 0);
    let salida = destino.bufer.direccion();
    o.poner(SALIDA_ALTA, (salida >> 32) as u32);
    o.poner(SALIDA_BAJA, salida as u32);
    o.poner(INDICE, 0);
    o.poner(DATO, 0);
    o.poner(INDICE, 1);
    o.poner(DATO, destino.croma);
    o.poner(NIVELES, 0);
    o.poner(SALIDA_LECTURA, 0);
    o.poner(SALIDA_CONTROL, SALIDA_AJUSTE);
    o.poner(MOTOR_AVISOS, 0xffff_fffe);
    o.poner(MOTOR_CONTROL, 6);

    // Leyó todo el flujo y la salida quedó vacía.
    o.poner(IB_ESPERA_VALOR, palabras);
    o.poner(IB_ESPERA_PLAZO, PLAZO_ESPERA);
    o.paquete(FLUJO_LECTURA, IGUAL, ESPERAR, 0xffff_ffff);
    o.poner(IB_ESPERA_VALOR, 0xffff_ffff);
    o.paquete(SALIDA_ESCRITURA, IGUAL, ESPERAR, 1);
    o.poner(MOTOR_CONTROL, 4);
    o.rellenar();
    o.0
}

/// Lo que va en el anillo por cada cuadro: el búfer de órdenes y su valla.
fn vuelta(anillo: u64, donde_valla: u64, ib: u64, palabras: u32, valla: u32) -> Vec<u32> {
    let mut o = Ordenes(Vec::with_capacity(64));
    o.poner(EXTERNO, 0x6_8e04);
    o.poner(EXTERNO_DATO, 0x8001_0000);

    // Todo en el espacio 0, el del manejador.
    o.poner(IB_AVISO_VMID, 0);
    o.poner(IB_VMID, 0);
    o.poner(MOTOR_VMID, 0);
    o.poner(IB_BAJA, ib as u32);
    o.poner(IB_ALTA, (ib >> 32) as u32);
    o.poner(IB_LARGO, palabras);
    o.poner(LEIDO_BAJA, anillo as u32);
    o.poner(LEIDO_ALTA, (anillo >> 32) as u32);
    o.paquete(0, 0, ESPERAR_IB, 0);
    o.poner(ESPERA_PLAZO, PLAZO_ESPERA);
    o.poner(ESPERA_VALOR, 2);
    o.paquete(ESTADO, IGUAL, ESPERAR, 2);

    o.poner(VALLA_DATO0, valla);
    o.poner(VALLA_DATO1, valla);
    o.poner(VALLA_BAJA, donde_valla as u32);
    o.poner(VALLA_ALTA, (donde_valla >> 32) as u32);
    o.poner(VALLA_ORDEN, 8);
    o.paquete(VALLA_ORDEN, 0, ESPERAR_VALLA, 0);
    o.poner(EXTERNO, 0x3fbc);
    o.poner(EXTERNO_DATO, 1);
    o.paquete(0, 0, AVISAR, 0);

    o.poner(EXTERNO, 0x6_8e04);
    o.poner(EXTERNO_DATO, 0x1_0000);
    o.rellenar();
    o.0
}
