//! Motor de la gráfica: memoria, interrupciones, microcódigo y los tres
//! anillos (gráficos, cómputo y copias).
//! Declaración: `docs/declaraciones/video-gpu.md`.
//!
//! Cada etapa del arranque guarda su resultado por separado. Ninguna toca la
//! pantalla, así que un motor que no arranca deja la imagen como estaba.

mod anillo;
mod computo;
mod concentrador;
mod copias;
mod espacios;
pub mod gart;
mod grafico;
mod interrupciones;
mod microcodigo;
mod paquetes;
mod prueba;
mod psp;
mod registros;
pub mod smu;
mod volcado;

pub use concentrador::FalloMemoria;
pub use grafico::Configuracion;
pub use interrupciones::Entrada;
pub use prueba::probar;

use crate::interfaz::{Anillo, Bufer, Clase, EspacioGpu, Falla, MemoriaVideo, Microcodigo, Motor, R, Registros};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use anillo::AnilloMotor;
use concentrador::{GENERAL, GRAFICO};
use core::cell::{Cell, RefCell};
use espacios::Espacios;
use gart::Gart;
use interrupciones::Interrupciones;
use microcodigo::Trozo;
use psp::Psp;

/// Lugar del estado limpio, delante de la memoria fija del cómputo.
const LIMPIO: usize = 4096;
/// Cuánto puede estar un anillo sin avanzar antes de darlo por colgado.
const LIMITE_COLGADO_US: u64 = 10_000_000;
const PLAZO_VACIAR_US: u64 = 1_000_000;
/// Fallos distintos que se recuerdan; los repetidos solo se cuentan.
const FALLOS_GUARDADOS: usize = 32;

/// Lo que una interrupción le dice al servicio.
#[derive(Clone, Debug)]
pub enum Evento {
    /// Terminó al menos un trabajo de este motor.
    Valla(Motor),
    /// Una dirección que nadie mapeó o un permiso que no se dio.
    FalloMemoria(FalloMemoria),
    /// El procesador de órdenes rechazó algo de un trabajo.
    OrdenRechazada(String),
    /// Del motor de pantalla: fuente y datos, para quien maneje la pantalla.
    Pantalla(Entrada),
    Otro(Entrada),
}

pub struct Gpu {
    regs: Rc<dyn Registros>,
    gart: Rc<Gart>,
    espacios: Rc<Espacios>,
    microcodigo: Vec<Microcodigo>,
    /// Estado limpio del RLC y memoria de la cola de cómputo.
    limpio: Box<dyn Bufer>,
    cola: Box<dyn Bufer>,
    medidas: Box<dyn Bufer>,
    interrupciones: Interrupciones,
    psp: R<Psp>,
    graficos: AnilloMotor,
    computo: AnilloMotor,
    copias: AnilloMotor,
    configuracion: Cell<Configuracion>,
    etapas: RefCell<Vec<(&'static str, R<String>)>>,
    fallos: RefCell<Vec<FalloMemoria>>,
    rechazos: Cell<u64>,
    /// Sucesos ajenos que las pruebas sacaron del anillo; se entregan en la
    /// siguiente `interrupcion`.
    pendientes: RefCell<Vec<Evento>>,
}

impl Gpu {
    /// Reserva la memoria y arranca los motores. Solo es error que falte la
    /// memoria; un motor que no arranca se ve en `etapas` y su anillo es `None`.
    pub fn iniciar(regs: Rc<dyn Registros>, gart: Rc<Gart>, mem: &dyn MemoriaVideo, microcodigo: &[Microcodigo]) -> R<Gpu> {
        let reserva = mem.reservar(Clase::Video, espacios::RESERVA_TABLAS, 4096)?;
        let espacios = Espacios::nuevo(regs.clone(), gart.clone(), reserva);
        let control: Rc<dyn Bufer> = Rc::from(mem.reservar(Clase::Sistema, 4096, 4096)?);
        let anillo = |motor| AnilloMotor::nuevo(motor, regs.clone(), espacios.clone(), control.clone(), mem);
        let mayor = [microcodigo::copias(microcodigo), microcodigo::graficos(microcodigo), microcodigo::dmcub(microcodigo)]
            .iter()
            .flatten()
            .flatten()
            .map(|t| t.datos.len())
            .chain(microcodigo::asd(microcodigo).map(|d| d.len()))
            .max()
            .unwrap_or(0);
        let gpu = Gpu {
            limpio: mem.reservar(Clase::Video, LIMPIO, 4096)?,
            cola: mem.reservar(Clase::Video, computo::LARGO_FIJO, 4096)?,
            medidas: mem.reservar(Clase::Video, smu::TABLA_LARGO, 4096)?,
            interrupciones: Interrupciones::nuevo(regs.clone(), mem)?,
            psp: Psp::nuevo(regs.clone(), mem, gart.video(), mayor),
            graficos: anillo(Motor::Graficos)?,
            computo: anillo(Motor::Computo)?,
            copias: anillo(Motor::Copias)?,
            configuracion: Cell::new(Configuracion::default()),
            etapas: RefCell::new(Vec::new()),
            fallos: RefCell::new(Vec::new()),
            rechazos: Cell::new(0),
            pendientes: RefCell::new(Vec::new()),
            microcodigo: microcodigo.to_vec(),
            espacios,
            gart,
            regs,
        };
        gpu.arrancar();
        Ok(gpu)
    }

    /// Corre una etapa si las que necesita salieron bien, y guarda el resultado.
    fn etapa(&self, nombre: &'static str, necesita: &[&'static str], hacer: impl FnOnce() -> R<String>) {
        let falta = necesita.iter().find(|n| !self.etapa_bien(n));
        let r = match falta {
            Some(n) => Err(Falla::nueva(format!("no se intentó: antes falló «{n}»"))),
            None => hacer(),
        };
        let mut etapas = self.etapas.borrow_mut();
        etapas.retain(|(n, _)| *n != nombre);
        etapas.push((nombre, r));
    }

    fn etapa_bien(&self, nombre: &str) -> bool {
        self.etapas.borrow().iter().any(|(n, r)| *n == nombre && r.is_ok())
    }

    // Zona protegida: orden del arranque (docs/declaraciones/video-gpu.md).
    fn arrancar(&self) {
        let regs = &*self.regs;
        self.etapa("memoria del motor gráfico", &[], || {
            self.gart.estado_grafico().map(|()| String::from("GFXHUB en marcha"))
        });
        self.etapa("interrupciones", &[], || {
            self.interrupciones.encender().map(|()| String::from("anillo encendido"))
        });
        self.etapa("energía", &[], || smu::encender_motores(regs));
        self.etapa("PSP", &[], || {
            let psp = self.psp()?;
            psp.olvidar_avisos();
            psp.abrir().map(|()| psp.informe())
        });
        self.etapa("ASD", &["PSP"], || {
            self.psp()?.cargar_asd(microcodigo::asd(&self.microcodigo)?).map(|()| String::from("cargado"))
        });
        self.etapa("microcódigo de pantalla", &["PSP"], || self.cargar(microcodigo::dmcub));
        self.etapa("microcódigo de copias", &["PSP", "energía"], || self.cargar(microcodigo::copias));
        self.etapa("microcódigo gráfico", &["PSP", "energía"], || self.cargar(microcodigo::graficos));
        self.arrancar_copias();
        self.arrancar_grafico();
    }

    fn arrancar_copias(&self) {
        self.copias.poner_vivo(false);
        self.etapa("SDMA", &["energía", "microcódigo de copias"], || copias::arrancar(&*self.regs, &self.copias));
        self.copias.poner_vivo(self.etapa_bien("SDMA"));
    }

    fn arrancar_grafico(&self) {
        let regs = &*self.regs;
        self.graficos.poner_vivo(false);
        self.computo.poner_vivo(false);
        self.etapa("RLC", &["memoria del motor gráfico", "energía", "microcódigo gráfico"], || {
            grafico::detener_cp(regs);
            let c = grafico::configurar(regs);
            self.configuracion.set(c);
            Ok(match grafico::arrancar_rlc(regs, &*self.limpio) {
                Some(aviso) => format!("{}; al detenerlo antes: {aviso}", c.texto()),
                None => c.texto(),
            })
        });
        self.etapa("gráficos", &["RLC"], || grafico::arrancar_cp(regs, &self.graficos));
        self.graficos.poner_vivo(self.etapa_bien("gráficos"));
        self.etapa("cómputo", &["RLC"], || computo::arrancar(regs, &self.computo, &*self.cola));
        self.computo.poner_vivo(self.etapa_bien("cómputo"));
    }

    fn psp(&self) -> R<&Psp> {
        self.psp.as_ref().map_err(Clone::clone)
    }

    fn cargar(&self, piezas: fn(&[Microcodigo]) -> R<Vec<Trozo<'_>>>) -> R<String> {
        self.psp()?.cargar_todas(&piezas(&self.microcodigo)?)
    }

    fn motor(&self, motor: Motor) -> &AnilloMotor {
        match motor {
            Motor::Graficos => &self.graficos,
            Motor::Computo => &self.computo,
            Motor::Copias => &self.copias,
        }
    }

    fn motores(&self) -> [&AnilloMotor; 3] {
        [&self.graficos, &self.computo, &self.copias]
    }

    /// El anillo de un motor, si está en marcha.
    pub fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        let a = self.motor(motor);
        a.vivo().then_some(a as &dyn Anillo)
    }

    /// Un espacio de direcciones nuevo y vacío. Se devuelve al soltarlo.
    pub fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        let ocupado = |vmid| self.motores().iter().any(|a| a.ocupa(vmid));
        Ok(Box::new(self.espacios.crear(ocupado)?))
    }

    /// Lo que el aparato dice tener encendido (RB, CU, reparto de direcciones).
    pub fn configuracion(&self) -> Configuracion {
        self.configuracion.get()
    }

    /// Si el PSP dejó cargado el microcódigo del procesador de la pantalla.
    pub fn dmcub_cargado(&self) -> bool {
        self.etapa_bien("microcódigo de pantalla")
    }

    /// Resultado de cada etapa del último arranque.
    pub fn etapas(&self) -> Vec<(String, R<String>)> {
        self.etapas.borrow().iter().map(|(n, r)| (String::from(*n), r.clone())).collect()
    }

    pub fn medir(&self) -> R<smu::Medidas> {
        smu::medir(&*self.regs, &*self.medidas)
    }

    /// Atiende el aviso de la gráfica. Lo llama el servicio al recibir la
    /// interrupción; llamarla de más no hace daño.
    pub fn interrupcion(&self, regs: &dyn Registros) -> Vec<Evento> {
        let mut eventos = self.pendientes.take();
        eventos.extend(self.sacar_eventos(regs));
        eventos
    }

    /// Para las pruebas: vacía el anillo y aparta los sucesos de la pantalla y
    /// los demás, que el servicio todavía tiene que ver.
    fn eventos_propios(&self) -> Vec<Evento> {
        let (ajenos, propios): (Vec<_>, Vec<_>) = self
            .sacar_eventos(&*self.regs)
            .into_iter()
            .partition(|e| matches!(e, Evento::Pantalla(_) | Evento::Otro(_)));
        self.pendientes.borrow_mut().extend(ajenos);
        propios
    }

    fn sacar_eventos(&self, regs: &dyn Registros) -> Vec<Evento> {
        use interrupciones as i;
        let mut eventos = Vec::new();
        self.interrupciones.atender(regs, |e| {
            let evento = match (e.cliente, e.fuente) {
                (i::CLIENTE_CP, i::CP_FIN_DE_TRABAJO) => {
                    // Bits 2 y 3: qué microprocesador; el 0 es el de gráficos.
                    let motor = if e.anillo >> 2 & 3 == 0 { Motor::Graficos } else { Motor::Computo };
                    self.motor(motor).contar_aviso();
                    Evento::Valla(motor)
                }
                (i::CLIENTE_SDMA0, i::SDMA_AVISO) => {
                    self.copias.contar_aviso();
                    Evento::Valla(Motor::Copias)
                }
                (i::CLIENTE_CP, i::CP_ORDEN_DESCONOCIDA | i::CP_REGISTRO_PRIVILEGIADO | i::CP_INSTRUCCION_PRIVILEGIADA) => {
                    self.rechazos.set(self.rechazos.get() + 1);
                    let que = match e.fuente {
                        i::CP_ORDEN_DESCONOCIDA => "una orden desconocida",
                        i::CP_REGISTRO_PRIVILEGIADO => "un registro privilegiado",
                        _ => "una instrucción privilegiada",
                    };
                    Evento::OrdenRechazada(format!(
                        "el CP rechazó {que}: anillo {:#x}, VMID {}, datos {:x?}",
                        e.anillo, e.vmid, e.datos
                    ))
                }
                (i::CLIENTE_MMHUB | i::CLIENTE_GFXHUB, _) => {
                    let fallo = self.fallo(regs, &e);
                    self.recordar(&fallo);
                    Evento::FalloMemoria(fallo)
                }
                (i::CLIENTE_PANTALLA, _) => Evento::Pantalla(e),
                _ => Evento::Otro(e),
            };
            eventos.push(evento);
        });
        eventos
    }

    fn fallo(&self, regs: &dyn Registros, e: &Entrada) -> FalloMemoria {
        let grafico = e.cliente == interrupciones::CLIENTE_GFXHUB;
        let estado = if grafico { GRAFICO } else { GENERAL }.tomar_estado_fallo(regs);
        FalloMemoria {
            grafico,
            direccion: u64::from(e.datos[0]) << 12 | u64::from(e.datos[1] & 0xf) << 44,
            vmid: e.vmid.into(),
            cliente: estado >> 9 & 0x1ff,
            escritura: e.datos[1] & 0x20 != 0,
            ejecucion: e.datos[1] & 0x10 != 0,
            estado,
            veces: 1,
        }
    }

    fn recordar(&self, f: &FalloMemoria) {
        let mut fallos = self.fallos.borrow_mut();
        let igual = |v: &&mut FalloMemoria| (v.grafico, v.vmid, v.direccion) == (f.grafico, f.vmid, f.direccion);
        if let Some(v) = fallos.iter_mut().find(igual) {
            v.veces += 1;
            return;
        }
        if fallos.len() == FALLOS_GUARDADOS {
            fallos.remove(0);
        }
        fallos.push(f.clone());
    }

    /// Últimos fallos de memoria distintos.
    pub fn fallos(&self) -> Vec<FalloMemoria> {
        self.fallos.borrow().clone()
    }

    /// Entrega y olvida los fallos de memoria de un VMID, también los que el
    /// aparato ya anotó y nadie ha atendido. Los demás sucesos quedan para la
    /// siguiente `interrupcion`.
    pub fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        let eventos = self.sacar_eventos(&*self.regs);
        self.pendientes.borrow_mut().extend(eventos);
        self.fallos.borrow_mut().extract_if(.., |f| f.vmid == vmid).collect()
    }

    /// Busca anillos colgados y los recupera. El servicio la llama cada tanto
    /// con su reloj; devuelve lo que hubo que hacer.
    pub fn vigilar(&self, ahora_us: u64) -> Vec<String> {
        let mut hecho = Vec::new();
        for a in self.motores() {
            if a.detenido(ahora_us, LIMITE_COLGADO_US) {
                hecho.push(match self.recuperar(a.motor()) {
                    Ok(s) => s,
                    Err(e) => e.texto,
                });
            }
        }
        hecho
    }

    /// Recupera un motor colgado, de lo que menos rompe a lo que más. Nunca
    /// reinicia la gráfica entera: eso apagaría la pantalla.
    pub fn recuperar(&self, motor: Motor) -> R<String> {
        let regs = &*self.regs;
        let antes = format!("{motor:?} colgado. {}", volcado::motor(regs, self.motor(motor)));
        let etapa = match motor {
            Motor::Graficos => "gráficos",
            Motor::Computo => "cómputo",
            Motor::Copias => "SDMA",
        };
        let hecho = if motor == Motor::Copias {
            self.arrancar_copias();
            if !self.copias.vivo() {
                self.etapa("energía", &[], || {
                    copias::parar(regs);
                    smu::mandar(regs, smu::Mensaje::ApagarSdma, 0)?;
                    smu::encender_motores(regs)
                });
                self.etapa("microcódigo de copias", &["PSP", "energía"], || self.cargar(microcodigo::copias));
                self.arrancar_copias();
                "motor apagado, encendido y con el microcódigo cargado otra vez"
            } else {
                "motor detenido y arrancado otra vez"
            }
        } else if self.matar(motor) {
            "trabajos matados en los sombreadores; el motor siguió"
        } else {
            self.reiniciar_grafico();
            if self.motor(motor).vivo() {
                "motor gráfico reiniciado"
            } else {
                self.etapa("microcódigo gráfico", &["PSP", "energía"], || self.cargar(microcodigo::graficos));
                self.reiniciar_grafico();
                "motor gráfico reiniciado con el microcódigo cargado otra vez"
            }
        };
        let r = self.etapas.borrow().iter().find(|(n, _)| *n == etapa).map(|(_, r)| r.clone());
        match r {
            Some(Err(e)) => Err(Falla::nueva(format!("{antes}\nNo se recuperó ({hecho}): {e}"))),
            _ => Ok(format!("{antes}\nRecuperado: {hecho}")),
        }
    }

    /// Mata en los sombreadores lo pendiente de un anillo; verdadero si con eso
    /// el anillo terminó.
    fn matar(&self, motor: Motor) -> bool {
        let a = self.motor(motor);
        if !a.vivo() {
            return false;
        }
        let hecha = a.completada();
        for vmid in (0..16).filter(|&v| a.ocupa(v)) {
            if grafico::matar_trabajo(&*self.regs, vmid).is_err() {
                return false;
            }
        }
        for _ in 0..200 {
            if a.ocioso() {
                a.perder(hecha);
                return true;
            }
            self.regs.pausa_us(1000);
        }
        false
    }

    fn reiniciar_grafico(&self) {
        grafico::reiniciar(&*self.regs);
        self.etapa("memoria del motor gráfico", &[], || {
            self.gart.encender_grafico()?;
            self.espacios.reponer()?;
            Ok(String::from("GFXHUB programado otra vez"))
        });
        self.arrancar_grafico();
    }

    /// Detiene los motores y devuelve al PSP lo suyo. Sigue aunque algo falle:
    /// el error junta todo lo que no salió.
    pub fn suspender(&self) -> R<()> {
        let regs = &*self.regs;
        let mut fallas = Vec::new();
        for a in self.motores() {
            if a.vivo() {
                fallas.extend(a.esperar(crate::interfaz::Valla(a.emitida()), PLAZO_VACIAR_US).err());
            }
            a.poner_vivo(false);
        }
        // Sin el motor encendido, sus registros no contestan.
        if self.etapa_bien("energía") {
            copias::parar(regs);
            if self.etapa_bien("cómputo") {
                fallas.extend(computo::parar(regs).err());
            }
            grafico::detener_cp(regs);
            if self.etapa_bien("RLC") {
                fallas.extend(grafico::detener_rlc(regs).err());
            }
        }
        if let Ok(psp) = &self.psp {
            fallas.extend(psp.cerrar().err());
        }
        self.interrupciones.apagar();
        self.etapas.borrow_mut().clear();
        if fallas.is_empty() {
            return Ok(());
        }
        let textos: Vec<String> = fallas.into_iter().map(|f| f.texto).collect();
        Err(Falla::nueva(format!("al suspender la gráfica: {}", textos.join("; "))))
    }

    /// Arranca todo otra vez tras `suspender`, con los mismos espacios de
    /// clientes. Es error si un motor no volvió.
    pub fn reanudar(&self) -> R<()> {
        self.gart.reanudar()?;
        self.espacios.reponer()?;
        self.arrancar();
        let malas: Vec<String> =
            self.etapas.borrow().iter().filter_map(|(n, r)| r.as_ref().err().map(|e| format!("{n}: {e}"))).collect();
        if malas.is_empty() { Ok(()) } else { Err(Falla::nueva(format!("al reanudar la gráfica: {}", malas.join("; ")))) }
    }

    pub fn informe(&self) -> String {
        let regs = &*self.regs;
        let mut s = String::from("Motor de la gráfica\n");
        for (nombre, r) in &*self.etapas.borrow() {
            s += &match r {
                Ok(t) => format!("  bien   {nombre}: {t}\n"),
                Err(e) => format!("  FALLA  {nombre}: {e}\n"),
            };
        }
        s += &format!("{}\n{}\n", microcodigo::versiones(&self.microcodigo), self.gart.informe());
        let (espacios, tablas) = self.espacios.en_uso();
        s += &format!("espacios de clientes: {espacios} de 15, {tablas} tablas de páginas\n");
        s += &format!("{}\n", self.interrupciones.informe());
        s += &match &self.psp {
            Ok(p) => p.informe(),
            Err(e) => format!("PSP: {e}"),
        };
        s += &format!("\n{}\n", smu::informe(regs, &*self.medidas));
        for a in self.motores() {
            s += &format!("{}\n", a.informe());
        }
        s += &format!("órdenes rechazadas: {}\n", self.rechazos.get());
        for f in &*self.fallos.borrow() {
            s += &format!("{}\n", f.texto());
        }
        s
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // Los motores deben soltar la memoria antes de que se devuelva.
        let _ = self.suspender();
    }
}
