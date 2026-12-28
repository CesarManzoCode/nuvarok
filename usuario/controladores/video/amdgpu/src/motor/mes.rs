//! MES: el procesador que reparte las colas en RDNA 3 y 4. Tiene dos tuberías:
//! la 0 corre el planificador y la 1 la cola de administración (KIQ), que es
//! quien da de alta al planificador. En RDNA 3 esa cola habla PM4; en RDNA 4
//! las dos corren el mismo microcódigo y hablan las tramas del MES.

use super::acceso::Acceso;
use super::colas::{self, Cola, LARGO_EOP, LARGO_MQD, Uso};
use super::microcodigo;
use super::perfil::{Gen, Perfil};
use super::tablas::gc;
use crate::gpu::paquetes::{pm4, pm4_escribir};
use crate::gpu::registros::{limpiar, poner32, poner64, sacar64};
use crate::interfaz::{Bufer, Clase, Falla, MemoriaVideo, Microcodigo, Motor, R};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

/// Bases de los bloques que el MES programa por su cuenta.
#[derive(Clone, Copy, Default)]
pub struct Bases {
    pub graficos: [u32; 5],
    pub memoria: [u32; 5],
    pub avisos: [u32; 5],
}

const PLANIFICADOR: usize = 0;
const ADMINISTRACION: usize = 1;
/// Campanas de las dos tuberías, en palabras.
const CAMPANAS: [u32; 2] = [2 * 0xb, 2 * 0xc];
/// Las campanas que el MES mira por nivel de prioridad van en la página que
/// sigue a las del manejador.
const CAMPANAS_POR_NIVEL: u32 = 0x800;
const NIVELES: u32 = 5;

const LARGO_ANILLO: usize = 16 << 10;
const PALABRAS: u64 = LARGO_ANILLO as u64 / 4;
const PLAZO_US: u64 = 2_100_000;

// Página de control de cada tubería.
const LECTURA: usize = 0x00;
const ESCRITURA: usize = 0x40;
const VALLA: usize = 0x80;
const RESULTADO: usize = 0xc0;
const CONTEXTO: usize = 0x100;
const CONSULTA: usize = 0x140;
const POR_TUBERIA: usize = 0x200;

// CP_MES_CNTL
const REINICIO: u32 = 1 << 16 | 1 << 17;
const ACTIVA_0: u32 = 1 << 26;
const ACTIVAS: u32 = 1 << 26 | 1 << 27;
const DETENIDO: u32 = 1 << 30;
const OLVIDAR: u32 = 1 << 4;

const TRAMA: usize = 256;
const ORDEN_RECURSOS: u32 = 0;
const ORDEN_PONER_COLA: u32 = 2;
const ORDEN_QUITAR_COLA: u32 = 3;
const ORDEN_CONSULTAR: u32 = 11;
const ORDEN_RECURSOS_1: u32 = 19;
/// ADD_QUEUE: es una cola del manejador, no de un proceso.
const COLA_DEL_MANEJADOR: u32 = 1 << 13;

/// Una orden para el MES: 64 palabras, con sus campos por byte.
struct Trama([u8; TRAMA]);

impl Trama {
    fn nueva(orden: u32) -> Trama {
        let mut t = Trama([0; TRAMA]);
        t.u32(0, 1 | orden << 4 | (TRAMA as u32 / 4) << 12);
        t
    }

    fn u32(&mut self, byte: usize, valor: u32) {
        if let Some(b) = self.0.get_mut(byte..byte + 4) {
            b.copy_from_slice(&valor.to_le_bytes());
        }
    }

    fn u64(&mut self, byte: usize, valor: u64) {
        self.u32(byte, valor as u32);
        self.u32(byte + 4, (valor >> 32) as u32);
    }

    fn lista(&mut self, byte: usize, valores: &[u32]) {
        for (i, &v) in valores.iter().enumerate() {
            self.u32(byte + i * 4, v);
        }
    }
}

/// Qué cola se pone o se quita.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tipo {
    Graficos = 0,
    Computo = 1,
    /// El propio planificador, solo en RDNA 4.
    Planificador = 3,
}

pub struct Mes {
    gen_: Gen,
    copiadores: u32,
    bases: Bases,
    anillos: [Box<dyn Bufer>; 2],
    control: Box<dyn Bufer>,
    /// Descriptores y fines de trabajo de las dos tuberías.
    fijo: Box<dyn Bufer>,
    /// Donde el MES deja su marca al limpiar sombreadores.
    recursos: Box<dyn Bufer>,
    escrito: [Cell<u64>; 2],
    vallas: [Cell<u64>; 2],
    versiones: [Cell<u32>; 2],
    vivo: Cell<bool>,
}

const FIJO_EOP: usize = 2 * LARGO_MQD;
const FIJO: usize = FIJO_EOP + 2 * LARGO_EOP;

impl Mes {
    pub fn nuevo(p: &Perfil, bases: Bases, mem: &dyn MemoriaVideo) -> R<Mes> {
        Ok(Mes {
            gen_: p.gen_,
            copiadores: p.copiadores,
            bases,
            anillos: [mem.reservar(Clase::Sistema, LARGO_ANILLO, 4096)?, mem.reservar(Clase::Sistema, LARGO_ANILLO, 4096)?],
            control: mem.reservar(Clase::Sistema, 4096, 4096)?,
            fijo: mem.reservar(Clase::Video, FIJO, 4096)?,
            recursos: mem.reservar(Clase::Video, 2 * 4096, 4096)?,
            escrito: Default::default(),
            vallas: Default::default(),
            versiones: Default::default(),
            vivo: Cell::new(false),
        })
    }

    fn control(&self, tuberia: usize, campo: usize) -> u64 {
        self.control.direccion() + (tuberia * POR_TUBERIA + campo) as u64
    }

    fn cola(&self, tuberia: usize) -> Cola {
        Cola {
            mqd: self.fijo.direccion() + (tuberia * LARGO_MQD) as u64,
            eop: self.fijo.direccion() + (FIJO_EOP + tuberia * LARGO_EOP) as u64,
            anillo: self.anillos[tuberia].direccion(),
            largo: LARGO_ANILLO,
            lectura: self.control(tuberia, LECTURA),
            escritura: self.control(tuberia, ESCRITURA),
            // La de administración de RDNA 3 usa la primera campana de todas.
            campana: if self.gen_ == Gen::G11 && tuberia == ADMINISTRACION { 0 } else { CAMPANAS[tuberia] },
        }
    }

    /// Escribe palabras en el anillo de una tubería y toca su campana.
    fn publicar(&self, a: &Acceso, tuberia: usize, palabras: &[u32]) {
        let desde = self.escrito[tuberia].get();
        for (i, &x) in palabras.iter().enumerate() {
            let puesto = desde.wrapping_add(i as u64) % PALABRAS;
            poner32(&*self.anillos[tuberia], puesto as usize * 4, x);
        }
        let hasta = desde.wrapping_add(palabras.len() as u64);
        self.escrito[tuberia].set(hasta);
        poner64(&*self.control, tuberia * POR_TUBERIA + ESCRITURA, hasta);
        crate::gpu::registros::vaciar_hdp(a.regs);
        a.regs.campana64(self.cola(tuberia).campana, hasta);
    }

    fn esperar_valla(&self, a: &Acceso, tuberia: usize, valor: u64, que: &str) -> R<()> {
        let limite = a.regs.ahora_ns().saturating_add(PLAZO_US * 1000);
        loop {
            let v = sacar64(&*self.control, tuberia * POR_TUBERIA + VALLA);
            if v >= valor {
                return Ok(());
            }
            if a.regs.ahora_ns() >= limite {
                return Err(Falla::nueva(format!(
                    "MES, tubería {tuberia}: {que} no terminó en {PLAZO_US} us; valla {v} de {valor}, {}",
                    self.estado(a)
                )));
            }
            a.pausa_us(10);
        }
    }

    /// Manda una trama y espera su resultado. `estado` es el byte de la trama
    /// donde va la dirección en que el MES contesta.
    fn mandar(&self, a: &Acceso, tuberia: usize, que: &str, mut trama: Trama, estado: usize) -> R<()> {
        let resultado = tuberia * POR_TUBERIA + RESULTADO;
        poner64(&*self.control, resultado, 0);
        trama.u64(estado, self.control(tuberia, RESULTADO));
        trama.u64(estado + 8, 1);
        // Detrás, una consulta de estado que escribe la valla de este anillo.
        let valla = self.vallas[tuberia].get().wrapping_add(1);
        self.vallas[tuberia].set(valla);
        let mut fin = Trama::nueva(ORDEN_CONSULTAR);
        fin.u64(8, self.control(tuberia, VALLA));
        fin.u64(16, valla);
        let palabras: Vec<u32> = trama
            .0
            .chunks_exact(4)
            .chain(fin.0.chunks_exact(4))
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        self.publicar(a, tuberia, &palabras);
        self.esperar_valla(a, tuberia, valla, que)?;
        let v = sacar64(&*self.control, resultado);
        // La mitad baja en cero es que no pudo; la alta trae el porqué.
        if v as u32 == 0 {
            return Err(Falla::nueva(format!("MES, tubería {tuberia}: rechazó {que} (resultado {v:#x}), {}", self.estado(a))));
        }
        Ok(())
    }

    fn recursos(&self, a: &Acceso, tuberia: usize) -> R<()> {
        let mut t = Trama::nueva(ORDEN_RECURSOS);
        // En RDNA 4 el reparto de colas solo le toca al planificador.
        if self.gen_ == Gen::G11 || tuberia == PLANIFICADOR {
            // VMID que puede dar a colas de procesos. No se le pide ninguna.
            t.u32(4, 0xff00);
            t.u32(8, 0xff00);
            if self.gen_ == Gen::G11 {
                t.u32(12, 0x1000);
            }
            // Colas suyas por tubería: todas menos la primera, del manejador. De
            // las gráficas de RDNA 3 solo hay una por tubería.
            let computo = [0xe, 0xe, if self.gen_ == Gen::G11 { 0xe } else { 0 }, if self.gen_ == Gen::G11 { 0xe } else { 0 }];
            t.lista(20, &computo);
            if self.gen_ == Gen::G12 {
                t.u32(52, 0xfe);
            }
            // Del SDMA, todas menos las dos del manejador en cada instancia.
            t.lista(60, &[0xfc, if self.copiadores > 1 { 0xfc } else { 0 }]);
            for i in 0..NIVELES {
                t.u32(68 + i as usize * 4, CAMPANAS_POR_NIVEL + i * 2);
            }
        }
        t.u64(88, self.control(tuberia, CONTEXTO));
        t.u64(96, self.control(tuberia, CONSULTA));
        t.lista(104, &self.bases.graficos);
        t.lista(136, &self.bases.memoria);
        t.lista(168, &self.bases.avisos);
        // Sin reiniciar por su cuenta ni guardar diario; VMID de cómputo aparte,
        // mirar por registro si una cola sigue activa y vigilar los turnos.
        t.u32(216, if self.gen_ == Gen::G11 { 0x447 } else { 0x10_0447 });
        if self.gen_ == Gen::G12 && self.versiones[tuberia].get() & 0xfff >= 0x8b {
            t.u32(220, 50);
        }
        self.mandar(a, tuberia, "los recursos del aparato", t, 200)?;

        let mut t = Trama::nueva(ORDEN_RECURSOS_1);
        let marca = self.recursos.direccion() + tuberia as u64 * 4096;
        if self.gen_ == Gen::G11 {
            t.u32(28, 1);
            t.u64(52, marca);
            self.mandar(a, tuberia, "los recursos adicionales", t, 4)
        } else {
            t.u32(52, 0xa);
            t.u64(64, marca);
            self.mandar(a, tuberia, "los recursos adicionales", t, 8)
        }
    }

    /// Quién atiende las órdenes sobre una cola.
    fn encargado(&self, tipo: Tipo) -> usize {
        if tipo == Tipo::Planificador { ADMINISTRACION } else { PLANIFICADOR }
    }

    fn conectar(&self, a: &Acceso, tipo: Tipo, cola: &Cola, que: &str) -> R<()> {
        let mut t = Trama::nueva(ORDEN_PONER_COLA);
        // En RDNA 4 los campos van cuatro bytes después.
        let n = if self.gen_ == Gen::G11 { 0 } else { 4 };
        t.u32(72, cola.campana);
        t.u64(76 + n, cola.mqd);
        t.u64(84 + n, cola.escritura);
        t.u32(108 + n, tipo as u32);
        t.u32(144 + n, COLA_DEL_MANEJADOR);
        // Tubería 0 y cola 0: los bytes 192 y 196 (200 y 204) quedan en cero.
        self.mandar(a, self.encargado(tipo), que, t, 148 + n)
    }

    fn desconectar(&self, a: &Acceso, tipo: Tipo, campana: u32, tras_reinicio: bool, que: &str) -> R<()> {
        const QUITAR: u32 = 1 << 3;
        const YA_REINICIADA: u32 = 1 << 4;
        let desde = if self.gen_ == Gen::G11 { 0x60 } else { 0x5a };
        let sabe = self.versiones[PLANIFICADOR].get() & 0xfff >= desde;
        let mut t = Trama::nueva(ORDEN_QUITAR_COLA);
        t.u32(4, campana);
        t.u32(16, QUITAR | if tras_reinicio && sabe { YA_REINICIADA } else { 0 });
        let (estado, en_tipo) = if self.gen_ == Gen::G11 { (20, 56) } else { (24, 60) };
        t.u32(en_tipo, tipo as u32);
        self.mandar(a, self.encargado(tipo), que, t, estado)
    }

    /// Conecta la cola de un motor. Su descriptor ya tiene que estar escrito.
    pub fn conectar_motor(&self, a: &Acceso, motor: Motor, cola: &Cola) -> R<()> {
        match motor {
            Motor::Graficos => self.conectar(a, Tipo::Graficos, cola, "conectar la cola gráfica"),
            Motor::Computo => self.conectar(a, Tipo::Computo, cola, "conectar la cola de cómputo"),
            Motor::Copias => Err(Falla::nueva("MES: la cola del SDMA la pone el manejador por registros")),
        }
    }

    /// `reiniciada`: la cola ya no está en el procesador; el MES solo la olvida.
    pub fn desconectar_motor(&self, a: &Acceso, motor: Motor, campana: u32, reiniciada: bool) -> R<()> {
        match motor {
            Motor::Graficos => self.desconectar(a, Tipo::Graficos, campana, reiniciada, "quitar la cola gráfica"),
            Motor::Computo => self.desconectar(a, Tipo::Computo, campana, reiniciada, "quitar la cola de cómputo"),
            Motor::Copias => Ok(()),
        }
    }

    /// Dice al RLC cuál es la cola de administración: ME3, tubería 1, cola 0.
    fn nombrar_administracion(&self, a: &Acceso, puesta: bool) {
        const CUAL: u32 = 3 << 5 | 1 << 3 | 1 << 7;
        a.cambiar(gc::RLC_CP_SCHEDULERS, 0xff, if puesta { CUAL } else { 0 });
    }

    fn encender(&self, a: &Acceso, p: &Perfil, todos: &[Microcodigo]) -> R<()> {
        let inicios = [microcodigo::inicio_mes(p, todos, 0)? >> 2, microcodigo::inicio_mes(p, todos, 1)? >> 2];
        let de_golpe = self.gen_ == Gen::G11;
        if de_golpe {
            a.cambiar(gc::CP_MES_CNTL, REINICIO, REINICIO);
        }
        for (tuberia, inicio) in inicios.into_iter().enumerate() {
            a.elegir(3, tuberia as u32, 0, 0);
            if !de_golpe {
                let suyo = 1 << (16 + tuberia);
                a.cambiar(gc::CP_MES_CNTL, suyo, suyo);
            }
            a.par(gc::CP_MES_PRGRM_CNTR_START, gc::CP_MES_PRGRM_CNTR_START_HI, inicio);
            if !de_golpe {
                a.escribir(gc::CP_MES_CNTL, if tuberia == 0 { ACTIVA_0 } else { ACTIVAS });
            }
        }
        a.elegir(0, 0, 0, 0);
        if de_golpe {
            a.escribir(gc::CP_MES_CNTL, ACTIVAS);
        }
        a.pausa_us(500);
        Ok(())
    }

    /// Detiene el procesador entero.
    pub fn apagar(&self, a: &Acceso) {
        let puestos = OLVIDAR | REINICIO | DETENIDO;
        a.cambiar(gc::CP_MES_CNTL, puestos | ACTIVAS, puestos);
        self.vivo.set(false);
    }

    fn leer_version(&self, a: &Acceso, tuberia: usize) {
        a.elegir(3, tuberia as u32, 0, 0);
        self.versiones[tuberia].set(a.leer(gc::CP_MES_GP3_LO));
        a.elegir(0, 0, 0, 0);
    }

    /// Las órdenes usadas aquí necesitan un microcódigo de cierta versión.
    fn comprobar_version(&self, tuberia: usize) -> R<()> {
        let minima = if self.gen_ == Gen::G11 { 0x52 } else { 0x4b };
        let v = self.versiones[tuberia].get();
        if v & 0xfff < minima {
            return Err(Falla::nueva(format!(
                "MES, tubería {tuberia}: microcódigo {v:#x}; no soportado antes de la versión {minima:#x}"
            )));
        }
        Ok(())
    }

    /// Arranca el procesador, su cola de administración y el planificador.
    pub fn arrancar(&self, a: &Acceso, p: &Perfil, todos: &[Microcodigo]) -> R<String> {
        self.vivo.set(false);
        limpiar(&*self.control, 0, self.control.largo());
        limpiar(&*self.fijo, 0, self.fijo.largo());
        for t in [PLANIFICADOR, ADMINISTRACION] {
            // Vacío de verdad: en PM4 y en tramas, el cero no hace nada.
            limpiar(&*self.anillos[t], 0, LARGO_ANILLO);
            self.escrito[t].set(0);
            self.vallas[t].set(0);
            colas::escribir_mqd_computo(&*self.fijo, t * LARGO_MQD, &self.cola(t), self.gen_, Uso::Mes);
        }
        crate::gpu::registros::vaciar_hdp(a.regs);

        if self.gen_ == Gen::G11 {
            self.encender(a, p, todos)?;
            self.leer_version(a, PLANIFICADOR);
            self.leer_version(a, ADMINISTRACION);
            self.comprobar_version(PLANIFICADOR)?;
            self.nombrar_administracion(a, true);
            colas::conectar_mes(a, ADMINISTRACION as u32, &self.cola(ADMINISTRACION));
            self.conectar_planificador_pm4(a)?;
        } else {
            self.nombrar_administracion(a, true);
            self.encender(a, p, todos)?;
            colas::conectar_mes(a, ADMINISTRACION as u32, &self.cola(ADMINISTRACION));
            self.leer_version(a, ADMINISTRACION);
            self.comprobar_version(ADMINISTRACION)?;
            self.recursos(a, ADMINISTRACION)?;
            // Que avise de las campanas de colas sin conectar; cada proceso
            // tendría dos páginas de campanas.
            a.cambiar(gc::CP_UNMAPPED_DOORBELL, 0x1f00 | 1, 0xd << 8 | 1);
            self.conectar(a, Tipo::Planificador, &self.cola(PLANIFICADOR), "conectar el planificador")?;
            self.leer_version(a, PLANIFICADOR);
            self.comprobar_version(PLANIFICADOR)?;
        }
        self.recursos(a, PLANIFICADOR)?;
        if self.gen_ == Gen::G12 {
            self.campanas_por_nivel(a);
        }
        self.mandar(a, PLANIFICADOR, "la consulta de estado", Trama::nueva(ORDEN_CONSULTAR), 8)?;
        self.vivo.set(true);
        Ok(format!("MES en marcha (planificador {:#x}, administración {:#x})", self.versiones[0].get(), self.versiones[1].get()))
    }

    /// En RDNA 3 la cola de administración da de alta al planificador con PM4.
    fn conectar_planificador_pm4(&self, a: &Acceso) -> R<()> {
        const CONECTAR_COLAS: u32 = 0xa2;
        /// Una cola del ME2, que para este paquete es el MES (motor 5).
        const DEL_MES: u32 = 2 << 18 | 5 << 26 | 1 << 29;
        let cola = self.cola(PLANIFICADOR);
        let par = |v: u64| [v as u32, (v >> 32) as u32];
        let ([m0, m1], [e0, e1]) = (par(cola.mqd), par(cola.escritura));
        let mut v = Vec::new();
        pm4(&mut v, CONECTAR_COLAS, &[DEL_MES, cola.campana << 2, m0, m1, e0, e1]);
        let valla = self.vallas[ADMINISTRACION].get().wrapping_add(1);
        self.vallas[ADMINISTRACION].set(valla);
        pm4_escribir(&mut v, self.control(ADMINISTRACION, VALLA), valla as u32);
        self.publicar(a, ADMINISTRACION, &v);
        self.esperar_valla(a, ADMINISTRACION, valla, "conectar el planificador")
    }

    fn campanas_por_nivel(&self, a: &Acceso) {
        let niveles = [
            gc::CP_MES_DOORBELL_CONTROL1,
            gc::CP_MES_DOORBELL_CONTROL2,
            gc::CP_MES_DOORBELL_CONTROL3,
            gc::CP_MES_DOORBELL_CONTROL4,
            gc::CP_MES_DOORBELL_CONTROL5,
        ];
        for (i, r) in (0u32..).zip(niveles) {
            a.cambiar(r, 0x0fff_fffc | 1 << 30 | 1 << 31, (CAMPANAS_POR_NIVEL + i * 2) << 2 | 1 << 30);
        }
        a.escribir(gc::CP_HQD_GFX_CONTROL, 1 << 15);
    }

    /// Quita el planificador y detiene el procesador. Las colas de los motores
    /// ya tienen que estar fuera.
    pub fn parar(&self, a: &Acceso) -> R<()> {
        let mut r = Ok(());
        if self.vivo.get() {
            r = if self.gen_ == Gen::G11 {
                colas::retirar_mes(a, PLANIFICADOR as u32)
            } else {
                self.desconectar(a, Tipo::Planificador, CAMPANAS[PLANIFICADOR], true, "quitar el planificador")
            };
        }
        if let Err(e) = colas::retirar_mes(a, ADMINISTRACION as u32) {
            r = r.and(Err(e));
        }
        self.nombrar_administracion(a, false);
        self.apagar(a);
        r
    }

    pub fn estado(&self, a: &Acceso) -> String {
        format!(
            "CP_MES_CNTL={:#x}, versiones {:#x} y {:#x}, escrito {} y {}, vallas {} y {}",
            a.leer(gc::CP_MES_CNTL),
            self.versiones[0].get(),
            self.versiones[1].get(),
            self.escrito[0].get(),
            self.escrito[1].get(),
            sacar64(&*self.control, VALLA),
            sacar64(&*self.control, POR_TUBERIA + VALLA),
        )
    }
}
