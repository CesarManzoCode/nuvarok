//! El IPU7 (Lunar Lake), el IPU7.5 (Panther Lake) y el IPU8 (Nova Lake): la
//! misma idea que el IPU6, con otra energía, otra MMU, otro firmware y otro PHY.
//! El IPU8 es como el IPU7.5 salvo sus tablas, algunos registros y la forma de
//! las órdenes.

mod arranque;
mod entrada;
mod mmu;
mod phy;
mod tablas_mmu;
mod tablas_phy;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use biblioteca::tiempo::monotonico;
use controlador::familias::camara::{Abierto, Bufer, ControladorCamara, ModoSensor, Receptor, Suceso};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Dma, Registros, Tramos, Vectores};
use controlador::{Causa, Con, Contexto, Fallo};

use crate::contrafuerte;
use crate::entrada::SIMULTANEAS;
use crate::mmu::Mmu;
use crate::{AVISO_IRQ, Marco, SIN_CUADROS_NS, abierto, compartir, fijar, ventana};
use arranque::{CANAL, Subsistema};
use entrada::{Flujo, Ordenes};
use phy::{Enlace, Phy};

/// Los datos de regla desde este son de esta generación.
pub const PRIMER_DATO: u64 = 5;
/// Hasta el último registro general de los PHY.
const BAR_MINIMO: usize = 0x2d_7000;

/// El procesador de la entrada: su registro de traza y sus avisos.
const MICRO: usize = 0x23_0000;
const TRAZA: usize = MICRO + 0x301c;
const AVISO_ESTADO: usize = MICRO + 0x4008;
const AVISO_BORRAR: usize = MICRO + 0x400c;
const AVISO_PASA: usize = MICRO + 0x4004;
const AVISO_ENCENDER: usize = MICRO + 0x4010;
const AVISOS_MICRO: u32 = 0xf;

struct Variante {
    nombre: &'static str,
    firmware: &'static str,
    /// Del IPU7.5 en adelante.
    siete_cinco: bool,
    ocho: bool,
    puertos: u8,
    entrada: &'static [mmu::Unidad],
    proceso: &'static [mmu::Unidad],
}

static SIETE: Variante = Variante {
    nombre: "IPU7 (Lunar Lake)",
    firmware: "intel/ipu/ipu7_fw.bin",
    siete_cinco: false,
    ocho: false,
    puertos: 4,
    entrada: &tablas_mmu::ENTRADA_SIETE,
    proceso: &tablas_mmu::PROCESO_SIETE,
};

static SIETE_CINCO: Variante = Variante {
    nombre: "IPU7.5 (Panther Lake)",
    firmware: "intel/ipu/ipu7ptl_fw.bin",
    siete_cinco: true,
    ocho: false,
    puertos: 3,
    entrada: &tablas_mmu::ENTRADA_SIETE_CINCO,
    proceso: &tablas_mmu::PROCESO_SIETE_CINCO,
};

static OCHO: Variante = Variante {
    nombre: "IPU8 (Nova Lake)",
    firmware: "intel/ipu/ipu8_fw.bin",
    siete_cinco: true,
    ocho: true,
    puertos: 3,
    entrada: &tablas_mmu::ENTRADA_OCHO,
    proceso: &tablas_mmu::PROCESO_OCHO,
};

struct Captura {
    enlace: Enlace,
    marcos: Vec<Marco>,
    /// Hasta dónde llegan sus mapeos en la ventana del flujo.
    fin_mmu: u32,
    bytes: usize,
    comienzo_ns: i64,
    secuencia: u32,
    errores_csi: u32,
    errores_vistos: u32,
    plazo: i64,
}

/// Lo que hace falta para verificar el firmware, también tras una suspensión.
struct Verificacion {
    proceso: Mmu,
    _firmware: Tramos,
    firmware_en: u32,
    largo: u32,
}

impl Verificacion {
    /// Con el canal ya en hora, enciende el proceso, hace verificar el firmware
    /// y lo apaga.
    fn hacer(&self, v: &Variante, regs: &Registros, pb: &Registros) -> Result<(), Fallo> {
        arranque::preparar(regs, pb, v.siete_cinco, v.ocho);
        contrafuerte::reiniciar_canal(regs, &CANAL)?;
        if contrafuerte::autenticado(regs, &CANAL) {
            arranque::avisar_entrada(regs, false);
            return Ok(());
        }
        arranque::energia(regs, Subsistema::Proceso, true, v.ocho)?;
        mmu::encender(regs, v.proceso, self.proceso.raiz());
        let r = mmu::invalidar(regs, v.proceso).and_then(|()| arranque::autenticar(regs, self.firmware_en, self.largo));
        let apagado = arranque::energia(regs, Subsistema::Proceso, false, v.ocho);
        arranque::avisar_entrada(regs, false);
        r.and(apagado)
    }
}

struct Ipu7 {
    v: &'static Variante,
    aparato: biblioteca::Aparato,
    vectores: Vectores,
    regs: Registros,
    pb: Registros,
    dma: Dma,
    mmu: Mmu,
    verificacion: Verificacion,
    enlace: arranque::Enlace,
    ordenes: Ordenes,
    phy: Phy,
    /// Un lugar por flujo del firmware.
    capturas: [Option<Captura>; SIMULTANEAS],
    /// Flujos que no se cerraron: no se reusan hasta apagar la entrada.
    inservibles: u8,
    diario: Diario,
    cuadros: u64,
    ultimo_error: u32,
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, dato, .. } = contexto;
    let v = match dato {
        PRIMER_DATO => &SIETE,
        6 => &SIETE_CINCO,
        _ => &OCHO,
    };
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let regs = Registros::bar(&aparato, 0, BAR_MINIMO)?;
    let pb = Registros::bar(&aparato, 4, arranque::PB_MINIMO)?;
    if arranque::ausente(&regs) {
        return Err(Fallo::ausente(v.nombre));
    }
    if !contrafuerte::seguro(&regs, &CANAL) {
        return Err(Fallo::no_soportado("un IPU7 sin arranque verificado (chip de ingeniería)"));
    }
    let dma = Dma::nuevo(&aparato, 39)?;
    let mut proceso = Mmu::nueva(&dma, &[])?;
    let mut mmu = Mmu::nueva(&dma, &[])?;

    let archivo = firmware.leer(v.firmware)?;
    if !archivo.starts_with(b"$CPD") {
        return Err(Fallo::protocolo(format!("{} no empieza como un CPD", v.firmware)));
    }
    let largo = u32::try_from(archivo.len()).map_err(|_| Fallo::protocolo("un firmware de más de 4 GiB"))?;
    let (imagen, firmware_en) = compartir(&dma, &mut proceso, &archivo)?;
    let verificacion = Verificacion { proceso, _firmware: imagen, firmware_en, largo };
    verificacion.hacer(v, &regs, &pb)?;

    let enlace = arranque::Enlace::nuevo(&dma, &mut mmu, v.ocho)?;
    let ordenes = Ordenes::nuevas(&dma, &mut mmu, v.ocho)?;
    let vectores =
        Vectores::pedir_de(&aparato, &avisos, AVISO_IRQ, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])?;
    diario.anotar(format!("{}: firmware {} verificado, interrupción {}", v.nombre, v.firmware, vectores.nombre()));
    Ok(Box::new(Ipu7 {
        v,
        aparato,
        vectores,
        regs,
        pb,
        dma,
        mmu,
        verificacion,
        enlace,
        ordenes,
        phy: Phy::nuevo(v.siete_cinco, v.ocho),
        capturas: Default::default(),
        inservibles: 0,
        diario,
        cuadros: 0,
        ultimo_error: 0,
    }))
}

impl Ipu7 {
    fn capturando(&self) -> bool {
        self.capturas.iter().any(Option::is_some)
    }

    /// El flujo que captura del puerto.
    fn flujo_de(&self, puerto: u8) -> Option<usize> {
        self.capturas.iter().position(|c| c.as_ref().is_some_and(|c| c.enlace.puerto == puerto))
    }

    /// Da energía a la entrada y arranca su firmware: antes del primer flujo.
    fn encender_entrada(&mut self) -> Result<(), Fallo> {
        let regs = &self.regs;
        self.inservibles = 0;
        self.ordenes.olvidar();
        arranque::energia(regs, Subsistema::Entrada, true, self.v.ocho)?;
        mmu::encender(regs, self.v.entrada, self.mmu.raiz());
        mmu::invalidar(regs, self.v.entrada)?;
        arranque::sincronizar_reloj(regs, self.v.siete_cinco, self.v.ocho)?;
        self.phy.preparar(regs);
        regs.escribir32(TRAZA, 0x200);
        regs.escribir32(AVISO_BORRAR, AVISOS_MICRO);
        regs.escribir32(AVISO_PASA, AVISOS_MICRO);
        regs.escribir32(AVISO_ENCENDER, AVISOS_MICRO);
        self.enlace.arrancar(regs)
    }

    /// Empieza a capturar en el flujo `n`, ya abierto.
    fn encender_flujo(&mut self, n: usize, enlace: Enlace, marcos: &[Marco]) -> Result<(), Fallo> {
        let regs = &self.regs;
        let Some(primero) = marcos.first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "sin búferes"));
        };
        self.ordenes.empezar(&mut self.enlace, regs, n, 0, primero.direccion)?;
        for (i, m) in marcos.iter().enumerate().skip(1) {
            self.ordenes.capturar(&mut self.enlace, regs, n, i, m.direccion)?;
        }
        self.phy.encender(regs, enlace)?;
        arranque::avisar_entrada(regs, true);
        Ok(())
    }

    /// Para el firmware y apaga la entrada. `true` si quedó sin energía: ya no
    /// escribe en memoria.
    fn apagar(&mut self) -> bool {
        arranque::avisar_entrada(&self.regs, false);
        if let Err(f) = self.enlace.parar(&self.regs) {
            self.diario.avisar(f.texto);
        }
        match arranque::energia(&self.regs, Subsistema::Entrada, false, self.v.ocho) {
            Ok(()) => true,
            Err(f) => {
                self.diario.avisar(f.texto);
                false
            }
        }
    }

    /// Suelta los búferes de un flujo ya retirado de `capturas`. `cerrado` si
    /// el firmware lo dio por cerrado.
    fn soltar(&mut self, n: usize, c: Captura, cerrado: bool) {
        let (inicio, _) = ventana(n);
        if self.capturando() {
            // Otra cámara sigue: solo este flujo pierde sus direcciones.
            self.mmu.quitar(&self.dma, inicio, c.fin_mmu);
            let olvidado = mmu::invalidar(&self.regs, self.v.entrada);
            let olvido = olvidado.is_ok();
            if let Err(f) = olvidado {
                self.diario.avisar(f.texto);
            }
            if !cerrado || !olvido {
                self.inservibles |= 1 << n;
                core::mem::forget(c.marcos);
            }
        } else if self.apagar() {
            self.mmu.quitar(&self.dma, inicio, c.fin_mmu);
        } else {
            // Puede seguir escribiendo: los búferes no se sueltan.
            core::mem::forget(c.marcos);
        }
    }

    fn parar(&mut self, n: usize) {
        let Some(c) = self.capturas.get_mut(n).and_then(Option::take) else { return };
        if let Err(f) = self.ordenes.vaciar(&mut self.enlace, &self.regs, n) {
            self.diario.avisar(f.texto);
        }
        let ultimo = !self.capturando();
        self.phy.apagar(&self.regs, c.enlace, ultimo);
        let cerrado = match self.ordenes.cerrar_flujo(&mut self.enlace, &self.regs, n) {
            Ok(()) => true,
            Err(f) => {
                self.diario.avisar(f.texto);
                false
            }
        };
        self.soltar(n, c, cerrado);
    }

    /// Lo que el firmware dice de los flujos.
    fn atender_respuesta(&mut self, r: entrada::Respuesta, sucesos: &mut Vec<Suceso>) {
        let descartado = r.grupo == entrada::G_CAPTURA && r.codigo == entrada::CUADRO_DESCARTADO;
        if r.codigo != 0 && !descartado {
            self.diario.avisar(format!("el firmware del IPU7 avisa el error {} del grupo {}", r.codigo, r.grupo));
        }
        let Some(c) = self.capturas.get_mut(usize::from(r.flujo)).and_then(Option::as_mut) else { return };
        let ahora = monotonico();
        match r.tipo {
            entrada::R_COMIENZO => c.comienzo_ns = ahora,
            entrada::R_DATOS => {
                let indice = usize::from(r.juego);
                let Some(m) = c.marcos.get_mut(indice) else { return };
                if !m.en_cola || m.direccion != r.direccion {
                    return;
                }
                m.en_cola = false;
                sucesos.push(Suceso::Cuadro {
                    camara: c.enlace.puerto,
                    indice: u32::from(r.juego),
                    largo: c.bytes,
                    marca_ns: c.comienzo_ns,
                    secuencia: c.secuencia,
                    defectuoso: (r.codigo != 0 && !descartado) || c.errores_csi != c.errores_vistos,
                });
                c.errores_vistos = c.errores_csi;
                c.secuencia = c.secuencia.wrapping_add(1);
                c.plazo = ahora.saturating_add(SIN_CUADROS_NS);
                self.cuadros = self.cuadros.saturating_add(1);
            }
            _ => {}
        }
    }
}

impl Comun for Ipu7 {
    fn describir(&self) -> String {
        let mut estado = String::new();
        for c in self.capturas.iter().flatten() {
            let uno = format!("capturando del puerto CSI-2 {} ({} errores de enlace)", c.enlace.puerto, c.errores_csi);
            if !estado.is_empty() {
                estado.push_str(" y ");
            }
            estado.push_str(&uno);
        }
        if estado.is_empty() {
            estado.push_str("en reposo");
        }
        format!("{}, {}; {} cuadros; último error de enlace {:#x}", self.v.nombre, estado, self.cuadros, self.ultimo_error)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        arranque::ausente(&self.regs)
    }

    fn suspender(&mut self) -> Vec<String> {
        let capturaba = self.capturando();
        for n in 0..self.capturas.len() {
            self.parar(n);
        }
        if capturaba { alloc::vec![String::from("captura detenida")] } else { Vec::new() }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        if arranque::ausente(&self.regs) {
            return Err(Fallo::ausente(self.v.nombre));
        }
        self.verificacion.hacer(self.v, &self.regs, &self.pb)?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl Receptor for Ipu7 {
    fn puertos(&self) -> u8 {
        self.v.puertos
    }

    fn preparar(&mut self, puerto: u8, modo: &ModoSensor) -> Result<Abierto, Fallo> {
        abierto(puerto, self.v.puertos, modo)
    }

    fn iniciar(&mut self, puerto: u8, modo: &ModoSensor, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        if self.flujo_de(puerto).is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el IPU7 ya captura del puerto {puerto}")));
        }
        let Some(n) = (0..SIMULTANEAS)
            .find(|&n| self.inservibles & (1 << n) == 0 && self.capturas.get(n).is_some_and(Option::is_none))
        else {
            return Err(Fallo::nuevo(Causa::Lleno, "el IPU7 no tiene un flujo libre"));
        };
        let salida = abierto(puerto, self.v.puertos, modo)?;
        if buferes.is_empty() || buferes.len() > entrada::MAXIMO_BUFERES {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} búferes", buferes.len())));
        }
        let primero = !self.capturando();
        // Verificar el firmware reinicia el canal: nunca con otra cámara andando.
        if primero {
            self.verificacion.hacer(self.v, &self.regs, &self.pb)?;
        }
        let (marcos, fin_mmu) = fijar(&self.dma, &mut self.mmu, n, buferes, salida.largo)?;
        let enlace = Enlace { puerto, carriles: modo.carriles, hz: modo.enlace_hz };
        let flujo = Flujo { puerto, ancho: modo.ancho, alto: modo.alto, paso: salida.linea };
        let ahora = monotonico();
        let captura = Captura {
            enlace,
            marcos,
            fin_mmu,
            bytes: (salida.linea as usize).saturating_mul(modo.alto as usize),
            comienzo_ns: ahora,
            secuencia: 0,
            errores_csi: 0,
            errores_vistos: 0,
            plazo: ahora.saturating_add(SIN_CUADROS_NS),
        };
        let encendido = if primero {
            self.encender_entrada()
        } else {
            // La MMU ya traduce: que olvide lo que hubiera de estas direcciones.
            mmu::invalidar(&self.regs, self.v.entrada)
        };
        if let Err(f) = encendido.and_then(|()| self.ordenes.abrir_flujo(&mut self.enlace, &self.regs, n, &flujo)) {
            self.soltar(n, captura, true);
            return Err(f);
        }
        if let Err(f) = self.encender_flujo(n, enlace, &captura.marcos) {
            self.phy.apagar(&self.regs, enlace, primero);
            // Con la entrada apagándose entera no hace falta cerrar el flujo.
            let cerrado = primero || self.ordenes.cerrar_flujo(&mut self.enlace, &self.regs, n).is_ok();
            self.soltar(n, captura, cerrado);
            return Err(f);
        }
        if let Some(lugar) = self.capturas.get_mut(n) {
            *lugar = Some(captura);
        }
        Ok(())
    }

    fn devolver(&mut self, puerto: u8, indice: u32) {
        let Some(n) = self.flujo_de(puerto) else { return };
        let Some(c) = self.capturas.get_mut(n).and_then(Option::as_mut) else { return };
        let Some(m) = c.marcos.get_mut(indice as usize).filter(|m| !m.en_cola) else { return };
        match self.ordenes.capturar(&mut self.enlace, &self.regs, n, indice as usize, m.direccion) {
            Ok(()) => m.en_cola = true,
            Err(f) => self.diario.avisar(f.texto),
        }
    }

    fn detener(&mut self, puerto: u8) {
        if let Some(n) = self.flujo_de(puerto) {
            self.parar(n);
        }
    }
}

impl ControladorCamara for Ipu7 {
    fn como_receptor(&mut self) -> Option<&mut dyn Receptor> {
        Some(self)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        arranque::borrar_aviso_pb(&self.pb);
        let causas = self.regs.leer32(arranque::ESTADO_IRQ);
        self.regs.escribir32(arranque::BORRAR_IRQ, causas);
        // Sin captura la entrada está apagada y sus registros no se tocan.
        if causas & arranque::IRQ_ENTRADA != 0 && self.capturando() {
            for _ in 0..16 {
                let micro = self.regs.leer32(AVISO_ESTADO);
                let puertos = self.regs.leer32(phy::IRQ_PUERTOS + phy::IRQ_ESTADO);
                self.regs.escribir32(AVISO_BORRAR, micro);
                self.regs.escribir32(phy::IRQ_PUERTOS + phy::IRQ_BORRAR, puertos);
                for c in self.capturas.iter_mut().flatten() {
                    let puerto = c.enlace.puerto;
                    if puertos & self.phy.bits_puerto(puerto) != 0 {
                        let errores = self.phy.causas(&self.regs, puerto);
                        if errores != 0 {
                            c.errores_csi = c.errores_csi.saturating_add(1);
                            self.ultimo_error = errores;
                        }
                    }
                }
                let mut hubo = false;
                for r in self.ordenes.pendientes() {
                    hubo = true;
                    self.atender_respuesta(r, &mut sucesos);
                }
                for _ in 0..4 * entrada::MAXIMO_BUFERES {
                    let Some(r) = self.ordenes.respuesta(&mut self.enlace, &self.regs) else { break };
                    hubo = true;
                    self.atender_respuesta(r, &mut sucesos);
                }
                if !hubo && micro == 0 && puertos == 0 {
                    break;
                }
            }
            self.regs.escribir32(AVISO_PASA, AVISOS_MICRO);
        }
        if let Err(f) = self.vectores.confirmar(0) {
            self.diario.avisar(format!("la interrupción del IPU7: {f}"));
        }
        sucesos
    }

    fn proximo_plazo(&self) -> Option<i64> {
        if self.ordenes.hay_pendientes() {
            return Some(monotonico());
        }
        self.capturas.iter().flatten().map(|c| c.plazo).min()
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        for r in self.ordenes.pendientes() {
            self.atender_respuesta(r, &mut sucesos);
        }
        let ahora = monotonico();
        for c in self.capturas.iter_mut().flatten().filter(|c| c.plazo <= ahora) {
            c.plazo = i64::MAX;
            let puerto = c.enlace.puerto;
            let texto = format!(
                "el puerto CSI-2 {} no entrega cuadros ({} errores de enlace, último {:#x})",
                puerto, c.errores_csi, self.ultimo_error
            );
            self.diario.avisar(texto.clone());
            sucesos.push(Suceso::Fallo { camara: puerto, texto });
        }
        sucesos
    }
}
