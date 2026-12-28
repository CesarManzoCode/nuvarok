//! Los motores de una gráfica en marcha: arranque por etapas, cuelgues,
//! suspensión y reanudación. Ofrece al servicio lo mismo que `gpu::Gpu`, que es
//! solo de Renoir y Cezanne.

use super::acceso::Acceso;
use super::colas::{self, Cola, Uso};
use super::dorados;
use super::energia;
use super::generacion::General;
use super::gfx;
use super::mes::{Bases, Mes};
use super::microcodigo;
use super::paquetes;
use super::perfil::{Gen, Perfil};
use super::psp::Psp;
use super::sdma::{self, Copiador};
use super::tablas::gc;
use crate::gfx::v9::computo::{self, Lugar};
use crate::gfx::v9::dibujo::Forma;
use crate::gfx::v9::dibujo::rdna::{Medidas, Rdna};
use crate::gfx::v9::grafico;
use crate::gmc::v9::espacios::{self, Espacios};
use crate::gmc::v9::gart::Gart;
use crate::gpu::anillo::AnilloMotor;
use crate::gpu::generacion::Generacion;
use crate::gpu::registros::vaciar_hdp;
use crate::gpu::sucesos::Sucesos;
use crate::gpu::{Evento, FalloMemoria, Probada};
use crate::ih::v4::Interrupciones;
use crate::smu::encendido::{LARGO_BUFER, Preparado};
use crate::interfaz::{Anillo, Bufer, Clase, EspacioGpu, Falla, MemoriaVideo, Microcodigo, Motor, R, Registros, Valla};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

/// Un anillo con trabajo que no avanza en este tiempo está colgado.
const LIMITE_COLGADO_US: u64 = 10_000_000;
/// Trabajos cumplidos tras los que una recuperación deja de contar.
const TRABAJOS_DE_CONFIANZA: u64 = 8;
const PLAZO_VACIAR_US: u64 = 1_000_000;
const PLAZO_PRUEBA_US: u64 = 1_000_000;

/// Memoria fija: descriptor gráfico, el de cómputo y sus fines de trabajo.
const MQD_GRAFICO: usize = 0;
const MQD_COMPUTO: usize = colas::LARGO_MQD;
const EOP_COMPUTO: usize = 2 * colas::LARGO_MQD;
const FIJO: usize = 3 * colas::LARGO_MQD;
const ESTADO_LIMPIO: usize = 8192;

// Las etapas de las que dependen otras.
const ENERGIA: &str = "energía";
const PSP: &str = "PSP";
const FUNCIONES: &str = "funciones del procesador de energía";
const CARGA: &str = "microcódigo";
const REPARTO: &str = "reparto del microcódigo";
const MEMORIA: &str = "memoria del motor gráfico";
const RLC: &str = "RLC";
const PLANIFICADOR: &str = "planificador de colas";
const GRAFICOS: &str = "gráficos";
const COMPUTO: &str = "cómputo";
const COPIAS: &str = "SDMA";

/// Las partes del arranque, en su orden. Ninguna espera más que a un motor.
#[derive(Clone, Copy)]
enum Paso {
    Avisos,
    EnergiaIntegrada,
    /// Una parte del sistema del PSP.
    Sistema(usize),
    /// Una pieza del microcódigo de los motores.
    Carga(usize),
    Asd,
    EnergiaCargada,
    Reparto,
    Memoria,
    Rlc,
    Planificador,
    Computo,
    Graficos,
    Copias,
}

pub struct Conjunto {
    /// Lo del procesador de energía de una tarjeta, y por dónde se le pasan las tablas.
    funciones: Option<R<Preparado>>,
    tablas_energia: Option<Box<dyn Bufer>>,
    regs: Rc<dyn Registros>,
    gart: Rc<Gart>,
    generacion: Rc<General>,
    espacios: Rc<Espacios>,
    microcodigo: Vec<Microcodigo>,
    bases: Bases,
    limpio: Box<dyn Bufer>,
    fijo: Box<dyn Bufer>,
    sucesos: Rc<Sucesos>,
    psp: Psp,
    mes: Option<Mes>,
    graficos: AnilloMotor,
    computo: AnilloMotor,
    copias: AnilloMotor,
    /// La segunda instancia del SDMA, si el chip la trae.
    otras: Option<AnilloMotor>,
    /// Si los clientes copian en la segunda. Se decide en el primer arranque y no
    /// cambia: las vallas que guardan son de ese anillo.
    clientes_aparte: Cell<Option<bool>>,
    configuracion: RefCell<String>,
    /// En RDNA. Se leen con el motor recién repartido, antes de que pueda
    /// apagarse solo.
    medidas: RefCell<Option<R<Medidas>>>,
    etapas: RefCell<Vec<(&'static str, R<String>)>>,
    /// Recuperaciones seguidas de cada motor y la última valla cumplida al
    /// hacer la más reciente.
    intentos: [Cell<(u32, u64)>; 3],
    /// Lo que sigue del arranque, y lo que lleva escrito su etapa a medias.
    siguiente: Cell<Option<Paso>>,
    escrito: RefCell<String>,
}

impl Conjunto {
    /// Reserva la memoria; los motores arrancan con `arrancar` o por partes con
    /// `avanzar`. Solo es error que falte la memoria o que el chip no se
    /// conozca; un motor que no arranca se ve en `etapas` y su anillo es `None`.
    /// `gart` se inició con `generacion`.
    pub fn nuevo(
        regs: Rc<dyn Registros>,
        gart: Rc<Gart>,
        generacion: Rc<General>,
        bases: Bases,
        mem: &dyn MemoriaVideo,
        microcodigo: &[Microcodigo],
        funciones: Option<R<Preparado>>,
    ) -> R<Conjunto> {
        let p = generacion.perfil;
        let reserva = mem.reservar(Clase::Video, espacios::RESERVA_TABLAS, 4096)?;
        let espacios = Espacios::nuevo(regs.clone(), gart.clone(), reserva);
        let control: Rc<dyn Bufer> = Rc::from(mem.reservar(Clase::Sistema, 4096, 4096)?);
        let ajustes = generacion.puente.interrupciones(p.osssys)?;
        let interrupciones = Interrupciones::con(regs.clone(), mem, Some(ajustes))?;
        let sucesos = Rc::new(Sucesos::nuevo(regs.clone(), interrupciones, espacios.clone()));
        let anillo = |motor| AnilloMotor::nuevo(motor, regs.clone(), espacios.clone(), sucesos.clone(), control.clone(), mem);
        // Ninguna pieza es mayor que el archivo del que sale.
        let mayor = microcodigo.iter().map(|m| m.datos.len()).max().unwrap_or(0);
        let tablas_energia = match &funciones {
            Some(Ok(_)) => Some(mem.reservar(Clase::Video, LARGO_BUFER, 4096)?),
            _ => None,
        };
        Ok(Conjunto {
            funciones,
            tablas_energia,
            limpio: mem.reservar(Clase::Video, ESTADO_LIMPIO, 4096)?,
            fijo: mem.reservar(Clase::Video, FIJO.max(computo::LARGO_FIJO), 4096)?,
            psp: Psp::nuevo(regs.clone(), generacion.clone(), p, mem, gart.video(), mayor)?,
            mes: if p.con_mes() { Some(Mes::nuevo(&p, bases, mem)?) } else { None },
            graficos: anillo(Motor::Graficos)?,
            computo: anillo(Motor::Computo)?,
            copias: anillo(Motor::Copias)?,
            otras: if p.copiadores > 1 { Some(anillo(Motor::Copias)?.otro(1, sdma::campanas(&p).1)) } else { None },
            clientes_aparte: Cell::new(None),
            configuracion: RefCell::new(String::new()),
            medidas: RefCell::new(None),
            etapas: RefCell::new(Vec::new()),
            intentos: Default::default(),
            microcodigo: microcodigo.to_vec(),
            sucesos,
            bases,
            espacios,
            generacion,
            gart,
            regs,
            siguiente: Cell::new(Some(Paso::Avisos)),
            escrito: RefCell::new(String::new()),
        })
    }

    fn perfil(&self) -> Perfil {
        self.generacion.perfil
    }

    fn acceso(&self) -> Acceso<'_> {
        self.generacion.acceso(&*self.regs)
    }

    fn rs64(&self) -> R<bool> {
        Ok(self.perfil().gen_ == Gen::G12 || microcodigo::con_rs64(&self.perfil(), &self.microcodigo)?)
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

    /// Todo desde el principio. `mem` hace falta la primera vez, cuando se sabe
    /// cuánta memoria protegida pide el PSP.
    pub fn arrancar(&self, mem: Option<&dyn MemoriaVideo>) {
        self.siguiente.set(Some(Paso::Avisos));
        while self.avanzar(mem) {}
    }

    /// Lo del motor gráfico, con su microcódigo ya cargado.
    fn arrancar_grafico(&self) {
        let mut paso = Paso::Reparto;
        loop {
            match self.dar(paso, None) {
                None | Some(Paso::Copias) => return,
                Some(p) => paso = p,
            }
        }
    }

    /// Hace una parte del arranque; falso cuando ya no queda ninguna.
    pub fn avanzar(&self, mem: Option<&dyn MemoriaVideo>) -> bool {
        let Some(paso) = self.siguiente.take() else { return false };
        self.siguiente.set(self.dar(paso, mem));
        self.siguiente.get().is_some()
    }

    /// Hace `paso` y dice cuál sigue.
    fn dar(&self, paso: Paso, mem: Option<&dyn MemoriaVideo>) -> Option<Paso> {
        let (regs, p) = (&*self.regs, self.perfil());
        Some(match paso {
            Paso::Avisos => {
                self.etapa("interrupciones", &[], || {
                    self.sucesos.interrupciones.encender().map(|()| String::from("anillo encendido"))
                });
                Paso::EnergiaIntegrada
            }
            // Un motor apagado no recibe microcódigo: en las integradas se pide
            // antes; en las tarjetas, la SMU todavía no tiene el suyo.
            Paso::EnergiaIntegrada => {
                if p.integrada {
                    self.etapa(ENERGIA, &[], || energia::encender(regs, &p));
                }
                Paso::Sistema(0)
            }
            Paso::Sistema(n) => match self.psp.levantar(&self.microcodigo, n) {
                Ok(None) => Paso::Sistema(n + 1),
                levantado => {
                    self.etapa(PSP, &[], || {
                        let hecho = self.psp.abrir(mem, &self.microcodigo, levantado?.unwrap_or_default())?;
                        Ok(format!("{hecho}; {}", self.psp.informe()))
                    });
                    self.escrito.borrow_mut().clear();
                    Paso::Carga(0)
                }
            },
            Paso::Carga(n) => {
                if self.etapa_bien(PSP) {
                    let r = self.psp.cargar_motores(&self.microcodigo, n, &mut self.escrito.borrow_mut());
                    if matches!(r, Ok(true)) {
                        return Some(Paso::Carga(n + 1));
                    }
                    self.etapa(CARGA, &[], || r.map(|_| self.escrito.take()));
                } else {
                    self.etapa(CARGA, &[PSP], || Ok(String::new()));
                }
                Paso::Asd
            }
            Paso::Asd => {
                self.etapa("ASD", &[PSP], || self.psp.cargar_asd(&self.microcodigo));
                Paso::EnergiaCargada
            }
            Paso::EnergiaCargada => {
                if !p.integrada {
                    if let Some(funciones) = &self.funciones {
                        self.etapa(FUNCIONES, &[CARGA], || {
                            let funciones = funciones.as_ref().map_err(Clone::clone)?;
                            let tablas = self.tablas_energia.as_deref().ok_or_else(|| Falla::nueva("sin búfer para sus tablas"))?;
                            funciones.encender(regs, &*self.generacion, tablas)
                        });
                    }
                    self.etapa(ENERGIA, &[CARGA], || energia::encender(regs, &p));
                } else if p.gen_ >= Gen::G11 {
                    self.etapa(ENERGIA, &[CARGA], || energia::encender_por_imu(regs, &p));
                }
                Paso::Reparto
            }
            Paso::Reparto => {
                self.etapa(REPARTO, &[CARGA, ENERGIA], || self.repartir());
                self.generacion.abrir_grafico(self.etapa_bien(REPARTO));
                Paso::Memoria
            }
            Paso::Memoria => {
                self.etapa(MEMORIA, &[REPARTO], || {
                    self.gart.encender_grafico()?;
                    self.espacios.reponer()?;
                    Ok(String::from("GFXHUB en marcha"))
                });
                self.graficos.poner_vivo(false);
                self.computo.poner_vivo(false);
                Paso::Rlc
            }
            Paso::Rlc => {
                self.etapa(RLC, &[MEMORIA], || self.preparar_grafico());
                Paso::Planificador
            }
            Paso::Planificador => {
                if let Some(mes) = &self.mes {
                    self.etapa(PLANIFICADOR, &[RLC], || mes.arrancar(&self.acceso(), &p, &self.microcodigo));
                }
                Paso::Computo
            }
            // Primero el cómputo: abre la entrada de las campanas del CP (E-199).
            Paso::Computo => {
                self.etapa(COMPUTO, self.antes_de_las_colas(), || self.levantar_computo());
                self.computo.poner_vivo(self.etapa_bien(COMPUTO));
                Paso::Graficos
            }
            Paso::Graficos => {
                self.etapa(GRAFICOS, self.antes_de_las_colas(), || self.levantar_graficos());
                self.graficos.poner_vivo(self.etapa_bien(GRAFICOS));
                if self.computo.vivo() || self.graficos.vivo() {
                    gfx::encender_avisos(&self.acceso());
                }
                Paso::Copias
            }
            Paso::Copias => {
                self.arrancar_copias();
                return None;
            }
        })
    }

    fn antes_de_las_colas(&self) -> &'static [&'static str] {
        if self.mes.is_some() { &[RLC, PLANIFICADOR] } else { &[RLC] }
    }

    /// El microcódigo en sus procesadores. En GCN 5 lo pone el PSP; en RDNA lo
    /// reparte el RLC, que ya corre.
    fn repartir(&self) -> R<String> {
        let (a, p) = (self.acceso(), self.perfil());
        if a.leer(gc::GRBM_STATUS) == u32::MAX {
            return Err(Falla::nueva("GRBM_STATUS=0xffffffff: el motor gráfico no contesta"));
        }
        if p.gen_ == Gen::G9 {
            return Ok(String::from("puesto por el PSP"));
        }
        gfx::esperar_autocarga(&a, &p)?;
        if p.gen_ >= Gen::G11 && a.leer(gc::GB_ADDR_CONFIG) == 0 {
            return Err(Falla::nueva("GB_ADDR_CONFIG=0: el motor gráfico quedó sin configurar"));
        }
        let mut s = String::from("repartido por el RLC");
        if p.gen_ == Gen::G12 {
            dorados::graficos(&a, &p)?;
        }
        if self.rs64()? {
            gfx::preparar_rs64(&a, &self.microcodigo)?;
            s += ", procesadores RS64";
        }
        *self.medidas.borrow_mut() = Some(gfx::medidas(&a, &p));
        Ok(s)
    }

    fn arrancar_copias(&self) {
        self.levantar_copias(&core::iter::once(&self.copias).chain(&self.otras).collect::<Vec<_>>());
        if self.clientes_aparte.get().is_none() && self.copias.vivo() {
            self.clientes_aparte.set(Some(self.otras.as_ref().is_some_and(AnilloMotor::vivo)));
        }
    }

    /// Arranca esas instancias del SDMA. La etapa falla si no arranca una que
    /// alguien usa.
    fn levantar_copias(&self, cuales: &[&AnilloMotor]) {
        cuales.iter().for_each(|a| a.poner_vivo(false));
        self.etapa(COPIAS, &[REPARTO], || {
            let (p, mut hecho, mut falla) = (self.perfil(), Vec::new(), None);
            for a in cuales {
                match sdma::arrancar(&self.copiador(a), &p, &self.generacion.puente, a) {
                    Ok(t) => {
                        a.poner_vivo(true);
                        hecho.push(t);
                    }
                    Err(e) if a.instancia() == 0 || self.clientes_aparte.get() == Some(true) => falla = falla.or(Some(e)),
                    Err(e) => hecho.push(format!("la instancia {} no arrancó y no se usa: {e}", a.instancia())),
                }
            }
            falla.map_or_else(|| Ok(hecho.join("; ")), Err)
        });
    }

    fn copiador(&self, anillo: &AnilloMotor) -> Copiador<'_> {
        Copiador::nuevo(self.acceso(), &self.perfil(), anillo.instancia())
    }

    /// Los anillos de un motor en los que alguien trabaja.
    fn en_uso(&self, motor: Motor) -> Vec<&AnilloMotor> {
        let segunda = self.otras.as_ref().filter(|_| motor == Motor::Copias && self.clientes_aparte.get() == Some(true));
        core::iter::once(self.motor(motor)).chain(segunda).collect()
    }

    /// De ellos, los que tienen trabajo sin terminar o no están en marcha; si
    /// ninguno, todos.
    fn malos(&self, motor: Motor) -> Vec<&AnilloMotor> {
        let mut v = self.en_uso(motor);
        if v.iter().any(|a| !a.vivo() || !a.ocioso()) {
            v.retain(|a| !a.vivo() || !a.ocioso());
        }
        v
    }

    fn vivo(&self, motor: Motor) -> bool {
        self.en_uso(motor).iter().all(|a| a.vivo())
    }

    /// Trabajos cumplidos por un motor.
    fn cumplidos(&self, motor: Motor) -> u64 {
        self.en_uso(motor).iter().map(|a| a.completada()).sum()
    }

    /// Lo que va entre el microcódigo y las colas.
    fn preparar_grafico(&self) -> R<String> {
        let (a, p, memoria) = (self.acceso(), self.perfil(), &*self.limpio);
        let mut notas = String::new();
        let mut anotar = |f: Option<Falla>| {
            if let Some(f) = f {
                notas = format!("{notas}; aviso: {f}");
            }
        };
        match p.gen_ {
            Gen::G9 => {
                grafico::detener_cp(a.regs);
                dorados::graficos(&a, &p)?;
                gfx::constantes(&a, &p);
                anotar(gfx::arrancar_rlc_gcn(&a, &p, &self.microcodigo, memoria)?);
            }
            Gen::G10 | Gen::G103 => {
                gfx::detener(&a, false);
                dorados::graficos(&a, &p)?;
                gfx::redirigir(&a, &p, &self.bases.graficos)?;
                gfx::constantes(&a, &p);
                gfx::configurar_rlc(&a, &p, memoria)?;
                anotar(gfx::quitar_apagadas(&a, &p));
                gfx::soltar(&a, &p, false)?;
            }
            Gen::G11 | Gen::G12 => {
                if p.gen_ == Gen::G11 {
                    dorados::graficos(&a, &p)?;
                }
                gfx::constantes(&a, &p);
                gfx::abrir_puente(&a, &self.generacion.puente);
                gfx::configurar_rlc(&a, &p, memoria)?;
                gfx::soltar(&a, &p, self.rs64()?)?;
            }
        }
        let c = gfx::configuracion(&a, &p);
        *self.configuracion.borrow_mut() = c.clone();
        Ok(c + &notas)
    }

    fn cola(&self, motor: Motor) -> Cola {
        let fijo = self.fijo.direccion();
        let eop = fijo + EOP_COMPUTO as u64;
        let campana = self.generacion.campana(motor);
        if motor == Motor::Graficos {
            Cola::de(&self.graficos, campana, fijo + MQD_GRAFICO as u64, eop)
        } else {
            Cola::de(&self.computo, campana, fijo + MQD_COMPUTO as u64, eop)
        }
    }

    fn levantar_computo(&self) -> R<String> {
        let (a, g) = (self.acceso(), self.perfil().gen_);
        if g == Gen::G9 {
            return computo::arrancar(a.regs, &self.computo, &*self.fijo, Lugar::default(), false);
        }
        self.computo.vaciar();
        let cola = self.cola(Motor::Computo);
        colas::escribir_mqd_computo(&*self.fijo, MQD_COMPUTO, &cola, g, Uso::Trabajos);
        vaciar_hdp(a.regs);
        match &self.mes {
            Some(mes) => mes.conectar_motor(&a, Motor::Computo, &cola)?,
            None => colas::conectar_trabajos(&a, &cola)?,
        }
        let valla = self.computo.enviar_directo(Vec::new())?;
        self.computo.esperar(valla, PLAZO_PRUEBA_US)?;
        Ok(format!("cola conectada y su valla {} cumplida", valla.0))
    }

    fn levantar_graficos(&self) -> R<String> {
        let (a, p) = (self.acceso(), self.perfil());
        if p.gen_ == Gen::G9 {
            return grafico::arrancar_cp(a.regs, &self.graficos);
        }
        match &self.mes {
            Some(mes) => {
                self.graficos.vaciar();
                let cola = self.cola(Motor::Graficos);
                colas::escribir_mqd_grafico(&*self.fijo, MQD_GRAFICO, &cola, p.gen_);
                vaciar_hdp(a.regs);
                mes.conectar_motor(&a, Motor::Graficos, &cola)?;
            }
            None => gfx::poner_anillo(&a, &self.graficos),
        }
        let r = gfx::iniciar_graficos(&a, &p, &self.graficos)?;
        gfx::rematar(&a, &p);
        Ok(r)
    }

    fn motor(&self, motor: Motor) -> &AnilloMotor {
        match motor {
            Motor::Graficos => &self.graficos,
            Motor::Computo => &self.computo,
            Motor::Copias => &self.copias,
        }
    }

    fn motores(&self) -> Vec<&AnilloMotor> {
        [&self.graficos, &self.computo, &self.copias].into_iter().chain(&self.otras).collect()
    }

    /// El anillo de un motor, si está en marcha.
    pub fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        let a = self.motor(motor);
        a.vivo().then_some(a as &dyn Anillo)
    }

    /// El anillo de un motor para los clientes, que copian aparte del servicio
    /// donde hay dos instancias.
    pub fn anillo_de_clientes(&self, motor: Motor) -> Option<&dyn Anillo> {
        match &self.otras {
            Some(a) if motor == Motor::Copias && self.clientes_aparte.get() == Some(true) => a.vivo().then_some(a as &dyn Anillo),
            _ => self.anillo(motor),
        }
    }

    /// Un espacio de direcciones nuevo y vacío. Se devuelve al soltarlo.
    pub fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        let ocupado = |vmid| self.motores().iter().any(|a| a.ocupa(vmid));
        Ok(Box::new(self.espacios.crear(ocupado)?))
    }

    pub fn generacion(&self) -> &General {
        &self.generacion
    }

    /// Lo que el dibujo necesita saber del chip.
    pub fn forma(&self) -> R<Forma> {
        let p = self.perfil();
        if p.gen_ != Gen::G9 {
            let medidas = self.medidas.borrow().clone();
            let medidas = medidas.unwrap_or_else(|| Err(Falla::nueva("dibujo: el motor gráfico no llegó a repartirse")))?;
            return Ok(Forma { rdna: Some(Rdna::nueva(p.gen_, p.gc, p.integrada, medidas)?), ..Forma::default() });
        }
        let c = self.acceso().leer(gc::GB_ADDR_CONFIG);
        Ok(Forma { motores: 1 << (c >> 19 & 3), tuberias: 1 << (c & 7), rdna: None })
    }

    /// Resultado de cada etapa del último arranque.
    pub fn etapas(&self) -> Vec<(String, R<String>)> {
        self.etapas.borrow().iter().map(|(n, r)| (String::from(*n), r.clone())).collect()
    }

    /// Atiende el aviso de la gráfica; llamarla de más no hace daño.
    pub fn interrupcion(&self) -> Vec<Evento> {
        self.sucesos.entregar()
    }

    /// Entrega y olvida los fallos de memoria de un VMID.
    pub fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        self.sucesos.apartar();
        self.sucesos.tomar_fallos(vmid)
    }

    /// Busca anillos colgados y los recupera, uno por llamada; devuelve lo que
    /// hubo que hacer.
    pub fn vigilar(&self, ahora_us: u64) -> Option<String> {
        // Se mira a todos aunque ya haya uno: cada uno lleva su cuenta.
        let colgados: Vec<bool> = self.motores().iter().map(|a| a.detenido(ahora_us, LIMITE_COLGADO_US)).collect();
        let motor = self.motores().iter().zip(colgados).find_map(|(a, colgado)| (colgado || self.a_medias(a.motor())).then_some(a.motor()))?;
        Some(self.recuperar(motor).unwrap_or_else(|e| e.texto))
    }

    /// Un motor que no volvió con el primer intento y al que le falta el segundo.
    fn a_medias(&self, motor: Motor) -> bool {
        !self.vivo(motor) && self.intentos[motor as usize].get().0 == 1
    }

    /// Para las pruebas: si `motor` quedó con trabajo sin terminar, lo recupera.
    pub fn recuperar_si_quedo(&self, motor: Motor) -> Option<String> {
        let quedo = self.en_uso(motor).iter().any(|a| a.vivo() && !a.ocioso()) || self.a_medias(motor);
        quedo.then(|| self.recuperar(motor).unwrap_or_else(|e| e.texto))
    }

    /// Recupera un motor colgado con un solo paso, de lo que menos rompe a lo
    /// que más: matar el trabajo, reiniciar el motor, repetirlo desde más abajo
    /// (modo 2, en las integradas) y retirarlo. La tarjeta entera no se reinicia
    /// aquí: quien tiene la pantalla y la memoria mira `perdido`.
    pub fn recuperar(&self, motor: Motor) -> R<String> {
        let cuenta = &self.intentos[motor as usize];
        let paso = self.seguidas(motor);
        let antes = format!("{motor:?} colgado. {}", self.malos(motor).iter().map(|a| self.generacion.volcado(&*self.regs, a)).collect::<Vec<_>>().join("\n"));
        if motor != Motor::Copias && self.matar(motor) {
            return Ok(format!("{antes}\nRecuperado: trabajos matados en los sombreadores; el motor siguió"));
        }
        let hecho = if paso >= 2 {
            self.retirar(motor);
            String::from("se retiró: se colgó otra vez después de reiniciarlo")
        } else if paso == 1 && self.perfil().integrada {
            self.reiniciar_todo()
        } else if motor == Motor::Copias {
            let malos = self.malos(motor);
            malos.iter().for_each(|a| sdma::reiniciar(&self.copiador(a)));
            self.levantar_copias(&malos);
            String::from("motor de copias reiniciado")
        } else if self.perfil().gen_ == Gen::G12 {
            self.reiniciar_cola(motor)
        } else {
            self.reiniciar_grafico()
        };
        cuenta.set((paso.saturating_add(1), self.cumplidos(motor)));
        let hermanos = self.revisar_hermanos(motor);
        match self.falla_de(motor) {
            Some(e) => Err(Falla::nueva(format!("{antes}\nNo se recuperó ({hecho}): {e}{hermanos}"))),
            None => Ok(format!("{antes}\nRecuperado: {hecho}{hermanos}")),
        }
    }

    /// En una tarjeta, un motor que ya no volvió de ninguna manera: solo queda
    /// reiniciarla entera.
    pub fn perdido(&self) -> Option<Motor> {
        [Motor::Graficos, Motor::Computo, Motor::Copias]
            .into_iter()
            .filter(|_| !self.perfil().integrada)
            .find(|&m| !self.vivo(m) && self.intentos[m as usize].get().0 >= 2)
    }

    /// Reinicia por orden de quien usa la máquina los motores de una integrada.
    pub fn reiniciar_integrada(&self) -> R<String> {
        let s = self.reiniciar_todo();
        self.intentos.iter().for_each(|i| i.set((0, 0)));
        match [Motor::Graficos, Motor::Computo, Motor::Copias].into_iter().find_map(|m| self.falla_de(m)) {
            Some(e) => Err(Falla::nueva(format!("{s}: {e}"))),
            None => Ok(s),
        }
    }

    /// La tarjeta se reinició entera: nada de lo entregado a sus procesadores
    /// sigue ahí, y al soltar esto no hay que devolverlo.
    pub fn olvidar(&self) {
        self.motores().iter().for_each(|m| m.poner_vivo(false));
        self.etapas.borrow_mut().clear();
        self.psp.olvidar();
    }

    /// Recuperaciones seguidas de un motor sin que haya vuelto a trabajar bien.
    fn seguidas(&self, motor: Motor) -> u32 {
        let (seguidas, marca) = self.intentos[motor as usize].get();
        let desde = self.cumplidos(motor).saturating_sub(marca);
        if desde >= TRABAJOS_DE_CONFIANZA { 0 } else { seguidas }
    }

    /// Por qué no está en marcha un motor, según su etapa.
    pub fn falla_de(&self, motor: Motor) -> Option<Falla> {
        let etapa = nombre_etapa(motor);
        self.etapas.borrow().iter().find(|(n, _)| *n == etapa).and_then(|(_, r)| r.as_ref().err().cloned())
    }

    /// Un reinicio alcanza a otros motores: los que no volvieron se dicen y
    /// quedan a medias, para que se intente una vez más.
    fn revisar_hermanos(&self, motor: Motor) -> String {
        let mut s = String::new();
        for otro in [Motor::Graficos, Motor::Computo, Motor::Copias] {
            let Some(e) = self.falla_de(otro).filter(|_| otro != motor) else { continue };
            if self.seguidas(otro) == 0 {
                self.intentos[otro as usize].set((1, self.cumplidos(otro)));
            }
            s += &format!("\nPero {otro:?} no está en marcha: {e}");
        }
        s
    }

    /// Deja fuera de uso un motor que se cuelga siempre: lo suyo pasa al
    /// procesador.
    fn retirar(&self, motor: Motor) {
        if motor == Motor::Copias {
            for a in self.malos(motor) {
                sdma::parar(&self.copiador(a));
                a.vaciar();
                a.poner_vivo(false);
            }
        } else {
            // Lo atorado se suelta con el reinicio; el otro motor vuelve.
            self.reiniciar_grafico();
            if self.motor(motor).vivo() {
                // Ya no recibirá nada: que la cola no salga no cambia el resultado.
                let _ = self.sacar_cola(motor);
            }
            self.motor(motor).poner_vivo(false);
        }
        self.etapa(nombre_etapa(motor), &[], || Err(Falla::nueva("retirado: se colgaba una y otra vez")));
    }

    /// Mata en los sombreadores lo pendiente de un anillo; verdadero si con eso
    /// el anillo terminó.
    fn matar(&self, motor: Motor) -> bool {
        let anillo = self.motor(motor);
        if !anillo.vivo() {
            return false;
        }
        let a = self.acceso();
        let hecha = anillo.completada();
        for vmid in (0..16).filter(|&v| anillo.ocupa(v)) {
            let r = if a.gen_ == Gen::G9 { grafico::matar_trabajo(a.regs, vmid) } else { gfx::matar_trabajo(&a, vmid) };
            if r.is_err() {
                return false;
            }
        }
        for _ in 0..200 {
            if anillo.ocioso() {
                anillo.perder(hecha);
                return true;
            }
            self.regs.pausa_us(1000);
        }
        false
    }

    /// Saca la cola de un motor de donde esté conectada.
    fn sacar_cola(&self, motor: Motor) -> R<()> {
        let a = self.acceso();
        match (&self.mes, motor) {
            (Some(mes), _) => mes.desconectar_motor(&a, motor, self.generacion.campana(motor), false),
            (None, Motor::Computo) if a.gen_ == Gen::G9 => computo::parar(a.regs, Lugar::default()).map(|_| ()),
            (None, Motor::Computo) => colas::retirar_trabajos(&a).map(|_| ()),
            // El anillo gráfico no es una cola: se detiene con su procesador.
            _ => Ok(()),
        }
    }

    /// RDNA 4: reinicia la cola de un motor y la conecta otra vez, sin tocar la
    /// del otro.
    fn reiniciar_cola(&self, motor: Motor) -> String {
        let (a, anillo, etapa) = (self.acceso(), self.motor(motor), nombre_etapa(motor));
        anillo.poner_vivo(false);
        let hecho = (|| -> R<&'static str> {
            let (cola, tuberia) = gfx::reinicios_por_cola(&self.microcodigo)?;
            let Some(mes) = self.mes.as_ref().filter(|_| cola && self.etapa_bien(PLANIFICADOR)) else {
                return Err(Falla::nueva("su microcódigo no sabe reiniciar una cola"));
            };
            let vmids = (0..16).filter(|&v| anillo.ocupa(v)).fold(0, |m, v| m | 1 << v);
            let hecho = gfx::reiniciar_cola(&a, motor, vmids, tuberia)?;
            mes.desconectar_motor(&a, motor, self.generacion.campana(motor), true)?;
            Ok(hecho)
        })();
        match hecho {
            Ok(s) => {
                self.etapa(etapa, &[], || if motor == Motor::Graficos { self.levantar_graficos() } else { self.levantar_computo() });
                anillo.poner_vivo(self.etapa_bien(etapa));
                String::from(s)
            }
            Err(e) => {
                self.etapa(etapa, &[], || Err(e.clone()));
                format!("no se pudo reiniciar: {e}")
            }
        }
    }

    /// Reinicia gráficos y cómputo y los vuelve a arrancar.
    fn reiniciar_grafico(&self) -> String {
        let a = self.acceso();
        if a.gen_ == Gen::G12 {
            return format!("{}; {}", self.reiniciar_cola(Motor::Computo), self.reiniciar_cola(Motor::Graficos));
        }
        self.graficos.poner_vivo(false);
        self.computo.poner_vivo(false);
        let mut s = String::new();
        if self.mes.is_none() && self.etapa_bien(RLC) {
            if let Err(e) = self.sacar_cola(Motor::Computo) {
                s += &format!("la cola de cómputo no salió ({e}); ");
            }
        }
        let rs64 = self.rs64().unwrap_or(false);
        match gfx::reiniciar(&a, rs64) {
            Ok(t) => s += &t,
            Err(e) => {
                // Sin haber reiniciado, repetir el arranque encima lo empeora.
                for etapa in [GRAFICOS, COMPUTO] {
                    self.etapa(etapa, &[], || Err(e.clone()));
                }
                return s + &format!("no se pudo reiniciar: {e}");
            }
        }
        if let Some(mes) = &self.mes {
            mes.apagar(&a);
        }
        if a.gen_ == Gen::G9 {
            // El reinicio se lleva lo que el PSP cargó en los procesadores (E-209).
            self.etapa(CARGA, &[PSP], || self.cargar_grafico());
        }
        self.arrancar_grafico();
        s
    }

    /// El microcódigo del motor gráfico, sin tocar el del SDMA, que sigue.
    fn cargar_grafico(&self) -> R<String> {
        let mut n = 0u32;
        for pieza in microcodigo::piezas(&self.perfil(), &self.microcodigo)? {
            if !pieza.nombre.starts_with("SDMA") {
                self.psp.cargar(&pieza)?;
                n += 1;
            }
        }
        Ok(format!("{n} piezas cargadas otra vez"))
    }

    /// Reinicio de modo 2 y arranque entero. La pantalla y la memoria siguen.
    fn reiniciar_todo(&self) -> String {
        let mut s = String::from("reinicio de modo 2 y arranque entero");
        for a in self.motores() {
            a.poner_vivo(false);
        }
        if let Err(e) = self.psp.cerrar() {
            s += &format!(" (el PSP no cerró: {e})");
        }
        if let Err(e) = energia::modo2(&*self.regs, &self.perfil()) {
            s += &format!(" (la SMU no reinició: {e})");
        }
        self.psp.olvidar();
        self.generacion.abrir_grafico(false);
        self.arrancar(None);
        s
    }

    /// Detiene los motores y devuelve al PSP lo suyo. Sigue aunque algo falle:
    /// el error junta todo lo que no salió.
    pub fn suspender(&self) -> R<()> {
        let (a, p) = (self.acceso(), self.perfil());
        let mut fallas = Vec::new();
        for m in self.motores() {
            if m.vivo() {
                fallas.extend(m.esperar(Valla(m.emitida()), PLAZO_VACIAR_US).err());
            }
        }
        // Sin el motor encendido, sus registros no contestan.
        if self.etapa_bien(REPARTO) {
            gfx::apagar_avisos(&a);
            for m in [Motor::Graficos, Motor::Computo] {
                if self.motor(m).vivo() {
                    fallas.extend(self.sacar_cola(m).err());
                }
            }
            if let Some(mes) = &self.mes {
                if self.etapa_bien(PLANIFICADOR) {
                    fallas.extend(mes.parar(&a).err());
                } else {
                    mes.apagar(&a);
                }
            }
            for m in core::iter::once(&self.copias).chain(&self.otras) {
                sdma::parar(&self.copiador(m));
            }
            gfx::detener(&a, self.rs64().unwrap_or(false));
            if p.gen_ == Gen::G9 && self.etapa_bien(RLC) {
                fallas.extend(grafico::detener_rlc(a.regs).err());
            }
        }
        for m in self.motores() {
            m.poner_vivo(false);
        }
        fallas.extend(self.psp.cerrar().err());
        self.sucesos.interrupciones.apagar();
        if self.etapa_bien(ENERGIA) {
            fallas.extend(energia::permitir_apagado(a.regs, &p).err());
        }
        self.generacion.abrir_grafico(false);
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
        // Si la máquina estuvo sin corriente, el PSP no recuerda nada.
        self.psp.olvidar();
        self.gart.reanudar()?;
        self.espacios.reponer()?;
        self.intentos.iter().for_each(|i| i.set((0, 0)));
        self.arrancar(None);
        let malas: Vec<String> =
            self.etapas.borrow().iter().filter_map(|(n, r)| r.as_ref().err().map(|e| format!("{n}: {e}"))).collect();
        if malas.is_empty() { Ok(()) } else { Err(Falla::nueva(format!("al reanudar la gráfica: {}", malas.join("; ")))) }
    }

    /// La sesión del PSP (ver `Psp::sesion`).
    pub fn sesion_psp(&self) -> Option<u32> {
        self.psp.sesion()
    }

    /// El PSP carga una pieza que no va en el arranque.
    pub fn cargar_aparte(&self, mem: &dyn MemoriaVideo, tipo: u32, datos: &[u8]) -> R<(u64, u32)> {
        self.psp.cargar_aparte(mem, tipo, datos)
    }

    pub fn informe(&self) -> String {
        let mut s = format!("Motores de la gráfica: {}\n", self.perfil().texto());
        for (nombre, r) in &*self.etapas.borrow() {
            s += &match r {
                Ok(t) => format!("  bien   {nombre}: {t}\n"),
                Err(e) => format!("  FALLA  {nombre}: {e}\n"),
            };
        }
        s += &format!("{}\n{}\n", self.configuracion.borrow(), self.gart.informe());
        let (espacios, tablas) = self.espacios.en_uso();
        s += &format!("espacios de clientes: {espacios} de 15, {tablas} tablas de páginas\n");
        s += &format!("{}\n{}\n", self.sucesos.interrupciones.informe(), self.psp.informe());
        if let Some(mes) = self.mes.as_ref().filter(|_| self.etapa_bien(RLC)) {
            s += &format!("MES: {}\n", mes.estado(&self.acceso()));
        }
        for a in self.motores() {
            s += &format!("{}\n", a.informe());
        }
        s += &format!("órdenes rechazadas: {}\n", self.sucesos.rechazos());
        for f in &self.sucesos.fallos() {
            s += &format!("{}\n", f.texto());
        }
        s
    }
}

fn nombre_etapa(motor: Motor) -> &'static str {
    match motor {
        Motor::Graficos => GRAFICOS,
        Motor::Computo => COMPUTO,
        Motor::Copias => COPIAS,
    }
}

impl Probada for Conjunto {
    fn anillo(&self, m: Motor) -> Option<&dyn Anillo> {
        Conjunto::anillo(self, m)
    }

    fn propio(&self, m: Motor) -> &AnilloMotor {
        self.motor(m)
    }

    fn falla_de(&self, m: Motor) -> Option<Falla> {
        Conjunto::falla_de(self, m)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        Conjunto::espacio_nuevo(self)
    }

    fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        Conjunto::tomar_fallos(self, vmid)
    }

    fn regs(&self) -> &dyn Registros {
        &*self.regs
    }

    fn sucesos(&self) -> &Sucesos {
        &self.sucesos
    }

    fn etapas(&self) -> Vec<(String, R<String>)> {
        Conjunto::etapas(self)
    }

    fn recuperar_si_quedo(&self, m: Motor) -> Option<String> {
        Conjunto::recuperar_si_quedo(self, m)
    }

    fn reiniciar(&self) -> String {
        self.reiniciar_grafico()
    }

    fn copiar(&self, v: &mut Vec<u32>, origen: u64, destino: u64, largo: u32) {
        paquetes::copiar(v, self.perfil().gen_, origen, destino, largo);
    }

    /// `s_endpgm`, que RDNA 3 cambió de número.
    fn terminar(&self) -> u32 {
        if self.perfil().gen_ >= Gen::G11 { 0xbfb0_0000 } else { 0xbf81_0000 }
    }

    /// Miden por `smu::energia`, no por aquí.
    fn medidas(&self) -> Option<R<String>> {
        None
    }
}

impl Drop for Conjunto {
    fn drop(&mut self) {
        // Los motores deben soltar la memoria antes de que se devuelva.
        let _ = self.suspender();
    }
}
