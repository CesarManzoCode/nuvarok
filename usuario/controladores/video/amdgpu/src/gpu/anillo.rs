//! Anillo de órdenes, igual para los tres motores: memoria circular que el
//! motor lee, un puntero de escritura que se avisa por campana y una valla en
//! memoria que el motor sube al terminar cada trabajo.

use super::espacios::Espacios;
use super::generacion::{Generacion, Trabajo};
use super::paquetes::PM4_NADA;
use super::registros::{poner32, poner64, sacar32, sacar64};
use super::sucesos::Sucesos;
use crate::interfaz::{Anillo, Bufer, Clase, Falla, MemoriaVideo, Motor, R, Registros, Valla};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

pub const LARGO: usize = 256 << 10;
const PALABRAS: u64 = LARGO as u64 / 4;
/// Los motores leen el anillo por tramos de este tamaño: cada envío lo completa.
const TRAMO: u64 = 256;
/// Largo máximo de un IB (campo de 20 bits).
const IB_MAXIMO: u32 = 0xf_ffff;
const PLAZO_LUGAR_US: u64 = 2_000_000;

/// Campanas, en palabras de 32 bits (cada una es de 64 bits). El orden es el
/// que AMD reparte para esta familia: el cómputo abajo, el SDMA en su tramo.
pub const CAMPANA_COMPUTO: u32 = 2 * 0x03;
pub const CAMPANA_ULTIMA_COMPUTO: u32 = 2 * 0x8a;
pub const CAMPANA_GRAFICOS: u32 = 2 * 0x8b;
pub const CAMPANA_SDMA0: u32 = 2 * 0xf0;

/// Página de control que comparten los anillos: el motor escribe en ella sus
/// punteros de lectura y sus vallas.
const RANURA: usize = 0x100;
const LECTURA: usize = 0x00;
const ESCRITURA: usize = 0x40;
const VALLA: usize = 0x80;

pub struct AnilloMotor {
    motor: Motor,
    /// Cuál de los motores iguales, y cuántas palabras pasa su campana de la del
    /// primero.
    instancia: u32,
    salto: u32,
    regs: Rc<dyn Registros>,
    espacios: Rc<Espacios>,
    sucesos: Rc<Sucesos>,
    memoria: Box<dyn Bufer>,
    control: Rc<dyn Bufer>,
    /// Palabras escritas desde el arranque del motor; el anillo da la vuelta.
    escrito: Cell<u64>,
    emitida: Cell<u64>,
    /// Vallas pendientes y hasta qué palabra llega cada una.
    en_vuelo: RefCell<VecDeque<(u64, u64)>>,
    /// Última valla de cada VMID.
    por_vmid: RefCell<[u64; 16]>,
    vivo: Cell<bool>,
    /// Trabajos que se perdieron en el último reinicio (primera y última valla).
    perdidos: Cell<(u64, u64)>,
    reinicios: Cell<u32>,
    /// Última valla vista por `vigilar` y desde cuándo.
    vigilancia: Cell<(u64, u64)>,
    /// Microsegundos que se le esperó y que nadie ha tomado.
    espera: Cell<u64>,
}

impl AnilloMotor {
    pub fn nuevo(
        motor: Motor,
        regs: Rc<dyn Registros>,
        espacios: Rc<Espacios>,
        sucesos: Rc<Sucesos>,
        control: Rc<dyn Bufer>,
        mem: &dyn MemoriaVideo,
    ) -> R<AnilloMotor> {
        Ok(AnilloMotor {
            motor,
            instancia: 0,
            salto: 0,
            regs,
            espacios,
            sucesos,
            memoria: mem.reservar(Clase::Sistema, LARGO, 4096)?,
            control,
            escrito: Cell::new(0),
            emitida: Cell::new(0),
            en_vuelo: RefCell::new(VecDeque::new()),
            por_vmid: RefCell::new([0; 16]),
            vivo: Cell::new(false),
            perdidos: Cell::new((1, 0)),
            reinicios: Cell::new(0),
            vigilancia: Cell::new((0, 0)),
            espera: Cell::new(0),
        })
    }

    /// El mismo anillo para otro motor igual. Solo hay más de uno del de copias,
    /// cuyo lugar en la página de control es el último.
    pub fn otro(self, instancia: u32, salto: u32) -> AnilloMotor {
        AnilloMotor { instancia, salto, ..self }
    }

    pub fn instancia(&self) -> u32 {
        self.instancia
    }

    pub fn tomar_espera(&self) -> u64 {
        self.espera.take()
    }

    fn ranura(&self, campo: usize) -> usize {
        (self.motor as usize + self.instancia as usize) * RANURA + campo
    }

    pub fn direccion(&self) -> u64 {
        self.memoria.direccion()
    }

    pub fn direccion_lectura(&self) -> u64 {
        self.control.direccion() + self.ranura(LECTURA) as u64
    }

    pub fn direccion_escritura(&self) -> u64 {
        self.control.direccion() + self.ranura(ESCRITURA) as u64
    }

    fn direccion_valla(&self) -> u64 {
        self.control.direccion() + self.ranura(VALLA) as u64
    }

    fn generacion(&self) -> &dyn Generacion {
        &**self.espacios.generacion()
    }

    fn campana(&self) -> u32 {
        self.generacion().campana(self.motor) + self.salto
    }

    /// Deja el anillo vacío para un motor detenido. Lo que estaba en vuelo se
    /// da por perdido: quien lo espere recibe el error.
    pub fn vaciar(&self) {
        let relleno = if self.motor == Motor::Copias { 0 } else { PM4_NADA };
        for i in (0..LARGO).step_by(4) {
            poner32(&*self.memoria, i, relleno);
        }
        let hecha = self.completada();
        if hecha < self.emitida.get() {
            // Varios intentos de arrancar seguidos: lo perdido en los de antes se
            // sigue contando, o se daría por cumplido (E-216).
            let (desde, hasta) = self.perdidos.get();
            let desde = if desde <= hasta && hasta == hecha { desde } else { hecha + 1 };
            self.perdidos.set((desde, self.emitida.get()));
            self.reinicios.set(self.reinicios.get() + 1);
        }
        self.en_vuelo.borrow_mut().clear();
        self.escrito.set(0);
        poner64(&*self.control, self.ranura(LECTURA), 0);
        poner64(&*self.control, self.ranura(ESCRITURA), 0);
        poner64(&*self.control, self.ranura(VALLA), self.emitida.get());
    }

    /// Da por perdidos los trabajos posteriores a `desde`: se mataron, y lo que
    /// dejaron en memoria no es de fiar.
    pub fn perder(&self, desde: u64) {
        self.perdidos.set((desde + 1, self.emitida.get()));
        self.reinicios.set(self.reinicios.get() + 1);
    }

    pub fn poner_vivo(&self, vivo: bool) {
        self.vivo.set(vivo);
    }

    pub fn vivo(&self) -> bool {
        self.vivo.get()
    }

    pub fn completada(&self) -> u64 {
        sacar64(&*self.control, self.ranura(VALLA))
    }

    pub fn emitida(&self) -> u64 {
        self.emitida.get()
    }

    pub fn ocioso(&self) -> bool {
        self.completada() >= self.emitida.get()
    }

    /// Si queda trabajo de `vmid` sin terminar.
    pub fn ocupa(&self, vmid: u32) -> bool {
        self.por_vmid.borrow()[vmid as usize] > self.completada()
    }

    pub fn avisos(&self) -> u64 {
        self.sucesos.avisos(self.motor)
    }

    fn palabras_libres(&self) -> u64 {
        let hecha = self.completada();
        let mut vuelo = self.en_vuelo.borrow_mut();
        while vuelo.front().is_some_and(|&(v, _)| v <= hecha) {
            vuelo.pop_front();
        }
        // Lo ocupado empieza donde terminó el último trabajo cumplido, que es
        // donde empezó el primero pendiente.
        let usadas = vuelo.front().map_or(0, |&(_, desde)| self.escrito.get() - desde);
        PALABRAS - usadas
    }

    /// Escribe `v` en el anillo, lo completa hasta el tramo y toca la campana.
    fn publicar(&self, mut v: Vec<u32>, valla: u64) -> R<()> {
        let relleno = if self.motor == Motor::Copias { 0 } else { PM4_NADA };
        let desde = self.escrito.get();
        let hasta = (desde + v.len() as u64).next_multiple_of(TRAMO);
        v.resize((hasta - desde) as usize, relleno);
        let empezo = self.regs.ahora_ns();
        // Nunca lleno del todo: con los punteros iguales, el motor lo ve vacío.
        while self.palabras_libres() <= v.len() as u64 {
            let pasado = (self.regs.ahora_ns() - empezo) / 1000;
            if pasado >= PLAZO_LUGAR_US {
                return Err(Falla::nueva(format!(
                    "anillo de {:?} lleno durante {PLAZO_LUGAR_US} us. {}",
                    self.motor,
                    self.generacion().volcado(&*self.regs, self)
                )));
            }
            self.sucesos.apartar();
            self.regs.descansar(pasado);
        }
        for (i, &p) in v.iter().enumerate() {
            poner32(&*self.memoria, ((desde + i as u64) % PALABRAS) as usize * 4, p);
        }
        self.en_vuelo.borrow_mut().push_back((valla, desde));
        self.emitida.set(valla);
        self.escrito.set(hasta);
        // El SDMA cuenta en bytes; el CP, en palabras.
        let puntero = if self.motor == Motor::Copias { hasta * 4 } else { hasta };
        poner64(&*self.control, self.ranura(ESCRITURA), puntero);
        self.generacion().vaciar_hdp(&*self.regs);
        self.regs.campana64(self.campana(), puntero);
        Ok(())
    }

    fn cerrar(&self, v: &mut Vec<u32>, valla: u64) {
        self.generacion().cerrar(v, self.motor, self.direccion_valla(), valla);
    }

    /// Corre `paquetes` directamente en el anillo. Solo para lo que arma el
    /// propio manejador: en el anillo se puede escribir cualquier registro.
    pub fn enviar_directo(&self, mut paquetes: Vec<u32>) -> R<Valla> {
        let valla = self.emitida.get() + 1;
        self.cerrar(&mut paquetes, valla);
        self.publicar(paquetes, valla)?;
        Ok(Valla(valla))
    }

    /// Vigila que las vallas avancen: devuelve verdadero si llevan `limite_us`
    /// detenidas con trabajo pendiente.
    pub fn detenido(&self, ahora_us: u64, limite_us: u64) -> bool {
        let hecha = self.completada();
        let (vista, desde) = self.vigilancia.get();
        if !self.vivo.get() || hecha >= self.emitida.get() || hecha != vista || desde == 0 {
            // Sin trabajo, `desde` queda en 0 y se cuenta desde el próximo envío.
            let desde = if hecha < self.emitida.get() { ahora_us.max(1) } else { 0 };
            self.vigilancia.set((hecha, desde));
            return false;
        }
        ahora_us.saturating_sub(desde) >= limite_us
    }

    pub fn informe(&self) -> String {
        format!(
            "anillo de {:?}{}: {}, valla {} de {}, {} palabras escritas, {} avisos por interrupción, {} reinicios",
            self.motor,
            if self.instancia == 0 { "" } else { " (segunda instancia)" },
            if self.vivo.get() { "en marcha" } else { "detenido" },
            self.completada(),
            self.emitida.get(),
            self.escrito.get(),
            self.avisos(),
            self.reinicios.get()
        )
    }

    /// Punteros para el volcado: escrito y leído según la memoria de control.
    pub fn punteros(&self) -> (u64, u64) {
        (self.escrito.get(), sacar64(&*self.control, self.ranura(LECTURA)))
    }

    /// Las palabras del anillo alrededor de `palabra`.
    pub fn alrededor(&self, palabra: u64) -> Vec<u32> {
        let desde = palabra + PALABRAS - 8;
        (0..24).map(|i| sacar32(&*self.memoria, ((desde + i) % PALABRAS) as usize * 4)).collect()
    }
}

impl Anillo for AnilloMotor {
    fn motor(&self) -> Motor {
        self.motor
    }

    fn enviar(&self, ib: u64, palabras: u32, vmid: u32) -> R<Valla> {
        let copias = self.motor == Motor::Copias;
        let alineacion = if copias { 32 } else { 4 };
        if !self.vivo.get() {
            return Err(Falla::nueva(format!("anillo de {:?}: el motor no está en marcha", self.motor)));
        }
        if palabras == 0 || palabras > IB_MAXIMO || ib % alineacion != 0 || copias && palabras % 8 != 0 {
            return Err(Falla::nueva(format!(
                "anillo de {:?}: IB {ib:#x} de {palabras} palabras; se pide alineado a {alineacion} bytes, de 1 a {IB_MAXIMO} palabras{}",
                self.motor,
                if copias { " y múltiplo de 8" } else { "" }
            )));
        }
        if !self.espacios.vivo(vmid) {
            return Err(Falla::nueva(format!("anillo de {:?}: el VMID {vmid} no es de nadie", self.motor)));
        }
        let anterior = self.emitida.get();
        let mut v = Vec::with_capacity(TRAMO as usize);
        let puesto = self.escrito.get();
        let trabajo = Trabajo { motor: self.motor, puesto, valla: self.direccion_valla(), anterior, ib, palabras, vmid };
        self.generacion().trabajo(&mut v, &trabajo);
        let valla = anterior + 1;
        self.cerrar(&mut v, valla);
        if self.motor == Motor::Graficos {
            self.generacion().tras_valla(&mut v);
        }
        self.publicar(v, valla)?;
        self.por_vmid.borrow_mut()[vmid as usize] = valla;
        Ok(Valla(valla))
    }

    fn terminada(&self, valla: Valla) -> bool {
        self.completada() >= valla.0
    }

    fn esperar(&self, valla: Valla, plazo_us: u64) -> R<()> {
        if valla.0 > self.emitida.get() {
            return Err(Falla::nueva(format!(
                "anillo de {:?}: la valla {} no se ha enviado (última {})",
                self.motor,
                valla.0,
                self.emitida.get()
            )));
        }
        let desde = self.regs.ahora_ns();
        while !self.terminada(valla) {
            let pasado = (self.regs.ahora_ns() - desde) / 1000;
            if pasado >= plazo_us {
                return Err(Falla::nueva(format!(
                    "anillo de {:?}: la valla {} no llegó en {plazo_us} us. {}",
                    self.motor,
                    valla.0,
                    self.generacion().volcado(&*self.regs, self)
                )));
            }
            // Un acceso sin mapa detiene al motor hasta que se le da página.
            self.sucesos.apartar();
            self.regs.descansar(pasado);
        }
        self.espera.set(self.espera.get() + (self.regs.ahora_ns() - desde) / 1000);
        // Lo que el trabajo dejó en memoria de video se lee fresco.
        self.generacion().invalidar_hdp(&*self.regs);
        let (desde, hasta) = self.perdidos.get();
        if (desde..=hasta).contains(&valla.0) {
            return Err(Falla::nueva(format!(
                "anillo de {:?}: el trabajo {} se perdió al reiniciar el motor (se perdieron del {desde} al {hasta})",
                self.motor, valla.0
            )));
        }
        Ok(())
    }
}
