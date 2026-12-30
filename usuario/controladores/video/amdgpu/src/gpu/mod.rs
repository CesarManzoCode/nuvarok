//! Motor de la gráfica: memoria, interrupciones, microcódigo y los tres
//! anillos (gráficos, cómputo y copias).
//! Declaración: `docs/declaraciones/video-gpu.md`.
//!
//! Cada etapa del arranque guarda su resultado por separado. Ninguna toca la
//! pantalla, así que un motor que no arranca deja la imagen como estaba.

pub mod anillo;
pub mod generacion;
pub mod microcodigo;
pub mod paquetes;
mod prueba;
pub mod registros;
mod ritmo;
pub mod sucesos;
mod volcado;

use crate::gfx::v9::{computo, foto, grafico};
use crate::gmc::v9::{concentrador, espacios, gart};
use crate::ih::v4 as interrupciones;
use crate::psp::v12 as psp;
use crate::sdma::v4 as copias;
use crate::smu::v12 as smu;

pub use concentrador::FalloMemoria;
pub use grafico::Configuracion;
pub use interrupciones::Entrada;
pub use prueba::{Probada, probar};
pub use sucesos::Evento;

use crate::interfaz::{Anillo, Bufer, Clase, EspacioGpu, Falla, MemoriaVideo, Microcodigo, Motor, R, Registros};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use anillo::AnilloMotor;
use core::cell::{Cell, RefCell};
use computo::Lugar;
use espacios::Espacios;
use foto::Foto;
use gart::Gart;
use interrupciones::Interrupciones;
use microcodigo::Trozo;
use psp::Psp;
use ritmo::Ritmo;
use sucesos::Sucesos;

/// Lugar del estado limpio, delante de la memoria fija del cómputo.
const LIMPIO: usize = 4096;
/// Cuánto puede estar un anillo sin avanzar antes de darlo por colgado.
const LIMITE_COLGADO_US: u64 = 10_000_000;
/// Trabajos seguidos sin colgarse tras los que un motor vuelve a empezar por el
/// paso más ligero.
const TRABAJOS_DE_CONFIANZA: u64 = 8;
const PLAZO_VACIAR_US: u64 = 1_000_000;
pub struct Gpu {
    regs: Rc<dyn Registros>,
    gart: Rc<Gart>,
    espacios: Rc<Espacios>,
    microcodigo: Vec<Microcodigo>,
    /// Estado limpio del RLC y memoria de la cola de cómputo.
    limpio: Box<dyn Bufer>,
    cola: Box<dyn Bufer>,
    medidas: Box<dyn Bufer>,
    sucesos: Rc<Sucesos>,
    psp: R<Psp>,
    graficos: AnilloMotor,
    computo: AnilloMotor,
    copias: AnilloMotor,
    configuracion: Cell<Configuracion>,
    etapas: RefCell<Vec<(&'static str, R<String>)>>,
    /// Recuperaciones seguidas de cada motor y la última valla cumplida al
    /// hacer la más reciente.
    intentos: [Cell<(u32, u64)>; 3],
    /// Dónde está la cola de cómputo.
    lugar: Cell<Lugar>,
    /// Los registros con cómputo y gráficos trabajando.
    foto: RefCell<Option<Foto>>,
    /// Lo que se vio en el último reinicio del motor gráfico.
    visto: RefCell<String>,
    ritmo: Ritmo,
}

/// Cómo se levanta el cómputo después de un reinicio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Forma {
    /// Igual que al encender la máquina.
    EnSuSitio,
    /// La cola se pone con su procesador detenido.
    MecDetenido,
    /// Con la cola en la tubería siguiente.
    OtraTuberia,
}

/// Una por reinicio completo, hasta que el cómputo vuelva. La primera se repite: en
/// la máquina, el reinicio que sigue a uno del que no volvió sí lo trajo (E-216).
const FORMAS: [Forma; 4] = [Forma::EnSuSitio, Forma::EnSuSitio, Forma::MecDetenido, Forma::OtraTuberia];

impl Gpu {
    /// Reserva la memoria y arranca los motores. Solo es error que falte la
    /// memoria; un motor que no arranca se ve en `etapas` y su anillo es `None`.
    pub fn iniciar(regs: Rc<dyn Registros>, gart: Rc<Gart>, mem: &dyn MemoriaVideo, microcodigo: &[Microcodigo]) -> R<Gpu> {
        let reserva = mem.reservar(Clase::Video, espacios::RESERVA_TABLAS, 4096)?;
        let espacios = Espacios::nuevo(regs.clone(), gart.clone(), reserva);
        let control: Rc<dyn Bufer> = Rc::from(mem.reservar(Clase::Sistema, 4096, 4096)?);
        let sucesos = Rc::new(Sucesos::nuevo(regs.clone(), Interrupciones::nuevo(regs.clone(), mem)?, espacios.clone()));
        let anillo = |motor| AnilloMotor::nuevo(motor, regs.clone(), espacios.clone(), sucesos.clone(), control.clone(), mem);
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
            sucesos: sucesos.clone(),
            psp: Psp::nuevo(regs.clone(), mem, gart.video(), mayor),
            graficos: anillo(Motor::Graficos)?,
            computo: anillo(Motor::Computo)?,
            copias: anillo(Motor::Copias)?,
            configuracion: Cell::new(Configuracion::default()),
            etapas: RefCell::new(Vec::new()),
            intentos: Default::default(),
            lugar: Cell::new(Lugar::default()),
            foto: RefCell::new(None),
            visto: RefCell::new(String::new()),
            ritmo: Ritmo::default(),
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
            self.sucesos.interrupciones.encender().map(|()| String::from("anillo encendido"))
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
        self.graficos.poner_vivo(false);
        self.computo.poner_vivo(false);
        self.arrancar_rlc();
        let hay_rlc = self.etapa_bien("RLC");
        if hay_rlc {
            // Lo que dejó el firmware, por si hay que reiniciar antes de que trabaje.
            *self.foto.borrow_mut() = Some(Foto::tomar(regs, self.lugar.get()));
        }
        // Primero el cómputo: es quien abre la entrada de las campanas del CP, y
        // sin ella el anillo de gráficos se queda a medio leer (E-199).
        self.levantar_computo(Forma::EnSuSitio);
        if hay_rlc && !self.computo.vivo() {
            self.reiniciar_grafico();
        } else {
            self.arrancar_cp();
        }
        if self.graficos.vivo() && self.computo.vivo() {
            *self.foto.borrow_mut() = Some(Foto::tomar(regs, self.lugar.get()));
        }
    }

    fn arrancar_copias(&self) {
        self.copias.poner_vivo(false);
        self.etapa("SDMA", &["energía", "microcódigo de copias"], || copias::arrancar(&*self.regs, &self.copias));
        self.copias.poner_vivo(self.etapa_bien("SDMA"));
    }

    fn arrancar_rlc(&self) {
        let regs = &*self.regs;
        self.etapa("RLC", &["memoria del motor gráfico", "energía", "microcódigo gráfico"], || {
            grafico::detener_cp(regs);
            let c = grafico::configurar(regs);
            self.configuracion.set(c);
            Ok(match grafico::arrancar_rlc(regs, &*self.limpio) {
                Some(aviso) => format!("{}; al detenerlo antes: {aviso}", c.texto()),
                None => c.texto(),
            })
        });
    }

    fn arrancar_cp(&self) {
        self.etapa("gráficos", &["RLC"], || grafico::arrancar_cp(&*self.regs, &self.graficos));
        self.graficos.poner_vivo(self.etapa_bien("gráficos"));
    }

    /// Pone la cola de cómputo y la prueba. Si no trabaja, el error dice en qué
    /// se distingue el motor de cuando sí lo hacía.
    fn levantar_computo(&self, forma: Forma) {
        let regs = &*self.regs;
        self.etapa("cómputo", &["RLC"], || {
            if forma == Forma::OtraTuberia {
                self.lugar.set(self.lugar.get().otra_tuberia());
            }
            let lugar = self.lugar.get();
            computo::arrancar(regs, &self.computo, &*self.cola, lugar, forma == Forma::MecDetenido).map_err(|e| {
                match &*self.foto.borrow() {
                    Some(f) => Falla::nueva(format!("{e}; frente a la foto de antes: {}", f.comparar(regs, lugar))),
                    None => e,
                }
            })
        });
        self.computo.poner_vivo(self.etapa_bien("cómputo"));
    }

    fn reponer_foto(&self) -> String {
        self.foto.borrow().as_ref().map_or_else(|| String::from("sin foto de antes"), |f| f.reponer(&*self.regs))
    }

    fn psp(&self) -> R<&Psp> {
        self.psp.as_ref().map_err(Clone::clone)
    }

    /// La sesión del PSP (ver `Psp::sesion`).
    pub fn sesion_psp(&self) -> Option<u32> {
        self.psp().ok()?.sesion()
    }

    /// El PSP carga una pieza que no va en el arranque.
    pub fn cargar_aparte(&self, mem: &dyn MemoriaVideo, tipo: u32, datos: &[u8]) -> R<(u64, u32)> {
        self.psp()?.cargar_aparte(mem, tipo, datos)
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

    /// Ajusta el reloj gráfico a lo que se esperó desde la última vez. Si la SMU no lo
    /// admite, lo dice una vez.
    pub fn llevar_ritmo(&self, ahora_us: u64) -> Option<String> {
        let us = self.motores().iter().map(|a| a.tomar_espera()).sum();
        self.ritmo.sumar(&*self.regs, ahora_us, us).err().map(|e| e.texto)
    }

    /// Lo mismo cuando nadie espera: suelta el reloj que ya no hace falta.
    pub fn aflojar_ritmo(&self, ahora_us: u64, medir: bool) -> Option<String> {
        if medir {
            self.ritmo.anotar(&*self.regs);
        }
        self.ritmo.aflojar(&*self.regs, ahora_us).err().map(|e| e.texto)
    }

    /// Atiende el aviso de la gráfica. Lo llama el servicio al recibir la
    /// interrupción; llamarla de más no hace daño.
    pub fn interrupcion(&self) -> Vec<Evento> {
        self.sucesos.entregar()
    }

    /// Últimos fallos de memoria distintos.
    pub fn fallos(&self) -> Vec<FalloMemoria> {
        self.sucesos.fallos()
    }

    /// Entrega y olvida los fallos de memoria de un VMID, también los que el
    /// aparato ya anotó y nadie ha atendido. Los demás sucesos quedan para la
    /// siguiente `interrupcion`.
    pub fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        self.sucesos.apartar();
        self.sucesos.tomar_fallos(vmid)
    }

    /// Busca anillos colgados y los recupera. El servicio la llama cada tanto
    /// con su reloj; devuelve lo que hubo que hacer. Un motor y un paso por
    /// llamada: entre uno y otro el servicio atiende a sus clientes (E-201).
    pub fn vigilar(&self, ahora_us: u64) -> Option<String> {
        // Todos se miran, para que el reloj de cada uno siga al día.
        let colgados = self.motores().map(|a| a.detenido(ahora_us, LIMITE_COLGADO_US));
        let a = self.motores().into_iter().zip(colgados).find_map(|(a, colgado)| (colgado || self.a_medias(a)).then_some(a))?;
        Some(self.recuperar(a.motor()).unwrap_or_else(|e| e.texto))
    }

    /// Un motor que no volvió con el paso ligero y al que le falta el pesado.
    fn a_medias(&self, a: &AnilloMotor) -> bool {
        if a.motor() == Motor::Computo && self.graficos.vivo() {
            // Ya se intentó de todas las formas antes de arrancar gráficos.
            return false;
        }
        !a.vivo() && self.intentos[a.motor() as usize].get().0 == 1
    }

    /// Para las pruebas: si `motor` quedó con trabajo sin terminar, lo recupera
    /// ya, para que la siguiente prueba no falle por la anterior.
    pub fn recuperar_si_quedo(&self, motor: Motor) -> Option<String> {
        let a = self.motor(motor);
        let quedo = a.vivo() && !a.ocioso() || self.a_medias(a);
        quedo.then(|| self.recuperar(motor).unwrap_or_else(|e| e.texto))
    }

    /// Recupera un motor colgado con un solo paso, de lo que menos rompe a lo
    /// que más: volver a arrancarlo, repetirlo desde más abajo y, si se sigue
    /// colgando, retirarlo (lo suyo pasa al procesador). Nunca reinicia la
    /// gráfica entera: eso apagaría la pantalla.
    pub fn recuperar(&self, motor: Motor) -> R<String> {
        let regs = &*self.regs;
        let cuenta = &self.intentos[motor as usize];
        let paso = self.seguidas(motor);
        let antes = format!("{motor:?} colgado. {}", volcado::motor(regs, self.motor(motor)));
        let etapa = nombre_etapa(motor);
        let hecho = if motor != Motor::Copias && self.matar(motor) {
            // El motor está sano: el atorado era un trabajo, y no cuenta.
            return Ok(format!("{antes}\nRecuperado: trabajos matados en los sombreadores; el motor siguió"));
        } else if paso >= 2 {
            self.retirar(motor, etapa);
            "se retiró: se colgó otra vez después de recargarlo"
        } else if motor == Motor::Copias {
            if paso == 1 {
                self.etapa("energía", &[], || {
                    copias::parar(regs);
                    smu::mandar(regs, smu::Mensaje::ApagarSdma, 0)?;
                    smu::encender_motores(regs)
                });
                self.etapa("microcódigo de copias", &["PSP", "energía"], || self.cargar(microcodigo::copias));
                self.arrancar_copias();
                "motor apagado, encendido y con el microcódigo cargado otra vez"
            } else {
                self.arrancar_copias();
                "motor detenido y arrancado otra vez"
            }
        } else {
            self.reiniciar_grafico();
            "motor gráfico reiniciado, con el microcódigo cargado otra vez"
        };
        cuenta.set((paso + 1, self.motor(motor).completada()));
        let hermano = self.revisar_hermano(motor);
        match self.falla_de(motor) {
            Some(e) => Err(Falla::nueva(format!("{antes}\nNo se recuperó ({hecho}): {e}{hermano}"))),
            None => Ok(format!("{antes}\nRecuperado: {hecho}{hermano}")),
        }
    }

    /// Recuperaciones seguidas de un motor sin que haya vuelto a trabajar bien.
    fn seguidas(&self, motor: Motor) -> u32 {
        let (seguidas, marca) = self.intentos[motor as usize].get();
        // Las vallas perdidas cuentan como cumplidas: la marca se toma después.
        let desde = self.motor(motor).completada().saturating_sub(marca);
        if desde >= TRABAJOS_DE_CONFIANZA { 0 } else { seguidas }
    }

    /// Por qué no está en marcha un motor, según su etapa.
    fn falla_de(&self, motor: Motor) -> Option<Falla> {
        let etapa = nombre_etapa(motor);
        self.etapas.borrow().iter().find(|(n, _)| *n == etapa).and_then(|(_, r)| r.as_ref().err().cloned())
    }

    /// Gráficos y cómputo se reinician juntos. Si el otro no volvió, lo dice y lo
    /// deja a medias para que se intente una vez más (E-209).
    fn revisar_hermano(&self, motor: Motor) -> String {
        let otro = match motor {
            Motor::Graficos => Motor::Computo,
            Motor::Computo => Motor::Graficos,
            Motor::Copias => return String::new(),
        };
        let Some(e) = self.falla_de(otro) else { return String::new() };
        if self.seguidas(otro) == 0 {
            self.intentos[otro as usize].set((1, self.motor(otro).completada()));
        }
        format!("\nPero {otro:?} no volvió: {e}")
    }

    /// Deja fuera de uso un motor que se cuelga siempre.
    fn retirar(&self, motor: Motor, etapa: &'static str) {
        if motor == Motor::Copias {
            copias::parar(&*self.regs);
            self.copias.vaciar();
        } else {
            // Lo atorado se suelta con el reinicio; el otro motor vuelve.
            self.reiniciar_grafico();
            if motor == Motor::Computo && self.computo.vivo() {
                // Ya no recibirá nada: que la cola no salga no cambia el resultado.
                let _ = computo::parar(&*self.regs, self.lugar.get());
            }
        }
        self.motor(motor).poner_vivo(false);
        self.etapa(etapa, &[], || Err(Falla::nueva("retirado: se colgaba una y otra vez")));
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

    /// Reinicia gráficos y cómputo. El cómputo vuelve antes de que gráficos
    /// arranque, para poder repetir el reinicio entero sin quitarle nada a nadie:
    /// reiniciar solo su procesador no rescata una tubería usada, y dejarlo trabado
    /// cuelga también a gráficos (E-216).
    fn reiniciar_grafico(&self) {
        self.graficos.poner_vivo(false);
        self.computo.poner_vivo(false);
        let mut visto = String::new();
        for (n, forma) in (1..).zip(FORMAS) {
            visto += &format!("intento {n} ({forma:?}): {}", self.bajar_grafico());
            self.levantar_computo(forma);
            match self.falla_de(Motor::Computo) {
                None => {
                    visto += "; el cómputo volvió";
                    break;
                }
                Some(e) => visto += &format!("; el cómputo no volvió: {e}; "),
            }
        }
        if !self.computo.vivo() {
            // Sin cómputo, pero limpio y con su procesador detenido.
            visto += &format!("se deja detenido: {}", self.bajar_grafico());
            if self.etapa_bien("RLC") {
                computo::abrir_campanas(&*self.regs);
            }
        }
        *self.visto.borrow_mut() = visto;
        self.arrancar_cp();
    }

    /// Reinicia el motor gráfico y lo deja con el RLC en marcha y los procesadores
    /// de órdenes detenidos, con su microcódigo. Dice lo que vio.
    fn bajar_grafico(&self) -> String {
        let regs = &*self.regs;
        // El reinicio no borra la cola de cómputo. Si sigue activa, el MEC la
        // retoma a medias al volver y no cumple nada (E-207): se saca antes.
        let salida = if self.etapa_bien("RLC") {
            computo::parar(regs, self.lugar.get()).map_or_else(|e| e.texto, String::from)
        } else {
            String::from("no se tocó")
        };
        let antes = computo::estado_tuberias(regs);
        let quedo = grafico::reiniciar(regs);
        let despues = computo::estado_tuberias(regs);
        // También se borra lo que puso el firmware de la máquina (E-210).
        let repuesto = self.reponer_foto();
        self.etapa("memoria del motor gráfico", &[], || {
            self.gart.encender_grafico()?;
            self.espacios.reponer()?;
            Ok(String::from("GFXHUB programado otra vez"))
        });
        // El reinicio alcanza también a lo que el PSP le cargó al MEC, y solo el
        // PSP puede ponerlo: va después de reiniciar y antes de arrancar (E-209).
        let estaba = self.etapa_bien("microcódigo gráfico");
        self.etapa("microcódigo gráfico", &["PSP", "energía"], || match self.cargar(microcodigo::graficos) {
            Err(e) if estaba => Ok(format!("sigue el de antes: no se pudo cargar otra vez: {e}")),
            r => r,
        });
        self.arrancar_rlc();
        format!("la cola de cómputo {salida}; antes, {antes}; después, {despues}; {quedo}; se repuso: {repuesto}")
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
                fallas.extend(computo::parar(regs, self.lugar.get()).err());
            }
            grafico::detener_cp(regs);
            if self.etapa_bien("RLC") {
                fallas.extend(grafico::detener_rlc(regs).err());
            }
        }
        if let Ok(psp) = &self.psp {
            fallas.extend(psp.cerrar().err());
        }
        self.sucesos.interrupciones.apagar();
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
        self.intentos.iter().for_each(|i| i.set((0, 0)));
        self.ritmo.olvidar();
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
        s += &format!("{}\n", self.sucesos.interrupciones.informe());
        s += &match &self.psp {
            Ok(p) => p.informe(),
            Err(e) => format!("PSP: {e}"),
        };
        s += &format!("\n{}\n{}\n", smu::informe(regs, &*self.medidas), self.ritmo.informe());
        for a in self.motores() {
            s += &format!("{}\n", a.informe());
        }
        s += &format!("órdenes rechazadas: {}\n", self.sucesos.rechazos());
        for f in &self.fallos() {
            s += &format!("{}\n", f.texto());
        }
        s
    }
}

fn nombre_etapa(motor: Motor) -> &'static str {
    match motor {
        Motor::Graficos => "gráficos",
        Motor::Computo => "cómputo",
        Motor::Copias => "SDMA",
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // Los motores deben soltar la memoria antes de que se devuelva.
        let _ = self.suspender();
    }
}
