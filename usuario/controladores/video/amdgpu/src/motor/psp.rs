//! Procesador de seguridad de las demás generaciones (PSP 3.1 a 14). En las
//! tarjetas primero se le carga su propio sistema, pieza a pieza, por su
//! cargador; en las integradas ya lo puso el firmware de la máquina. Después
//! recibe órdenes por un anillo, igual que el de Renoir (`psp::v12`).

use super::microcodigo::{self, Pieza, Sistema};
use super::perfil::{Carga, Perfil};
use crate::gmc::v9::concentrador::Video;
use crate::gpu::generacion::Generacion;
use crate::gpu::registros::*;
use crate::interfaz::{Bloque, Bufer, Clase, Falla, MemoriaVideo, Microcodigo, R, Registros};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

const LISTO: u32 = 1 << 31;
const LISTO_Y_RESULTADO: u32 = 0x8000_ffff;
const ABRIR_ANILLO: u32 = 2 << 16;
const CERRAR_ANILLOS: u32 = 3 << 16;
const REINICIO_MODO1: u32 = 7 << 16;
const DESVIAR_AVISOS: u32 = 8 << 16;
const PLAZO_ANILLO_US: u64 = 1_000_000;
/// El cargador verifica firmas de cientos de KiB.
const PLAZO_CARGADOR_US: u64 = 2_000_000;
/// La referencia espera entre 3 y 6 s.
const PLAZO_ORDEN_US: u64 = 6_000_000;

const PAGINA: usize = 4096;
const MEGA: usize = 1 << 20;
const TRAMA: usize = 64;
/// Lo que va detrás de la carga en el búfer de trabajo.
const ANILLO: usize = 0;
const PARAMETROS: usize = PAGINA;
const VALLA: usize = 2 * PAGINA;
const DETRAS: usize = 3 * PAGINA;
const RESPUESTA: usize = 864;
/// Lo que mide la memoria protegida si el índice no lo dice.
const TMR_DE_FABRICA: usize = 4 * MEGA;
const TMR_MAXIMA: usize = 256 * MEGA;

const ORDEN_QUITAR: u32 = 2;
const ORDEN_ASD: u32 = 4;
const ORDEN_TMR: u32 = 5;
const ORDEN_CARGAR: u32 = 6;
const ORDEN_SOLTAR_TMR: u32 = 7;
const ORDEN_INDICE: u32 = 0x20;
const ORDEN_AUTOCARGA: u32 = 0x21;
const TMR_CON_FISICA: u32 = 1 << 1;

pub struct Psp {
    regs: Rc<dyn Registros>,
    generacion: Rc<dyn Generacion>,
    perfil: Perfil,
    video: Video,
    /// `None` solo si se abandonó porque el PSP no confirmó que lo soltó.
    trabajo: RefCell<Option<Box<dyn Bufer>>>,
    tmr: RefCell<Option<Box<dyn Bufer>>>,
    /// Bytes para la carga; detrás van el anillo, los parámetros y la valla.
    capacidad: usize,
    puesto: Cell<u32>,
    valla: Cell<u32>,
    abierto: Cell<bool>,
    con_tmr: Cell<bool>,
    sesion_asd: Cell<Option<u32>>,
    /// Las veces que quedó abierto con su TMR.
    aperturas: Cell<u32>,
    avisos: RefCell<Vec<String>>,
}

impl Psp {
    pub fn nuevo(
        regs: Rc<dyn Registros>,
        generacion: Rc<dyn Generacion>,
        perfil: Perfil,
        mem: &dyn MemoriaVideo,
        video: Video,
        mayor: usize,
    ) -> R<Psp> {
        // El cargador recibe la dirección en megas, y borra hasta uno entero.
        let capacidad = mayor.max(MEGA).next_multiple_of(PAGINA);
        Ok(Psp {
            trabajo: RefCell::new(Some(mem.reservar(Clase::Video, capacidad + DETRAS, MEGA)?)),
            tmr: RefCell::new(None),
            regs,
            generacion,
            perfil,
            video,
            capacidad,
            puesto: Cell::new(0),
            valla: Cell::new(0),
            abierto: Cell::new(false),
            con_tmr: Cell::new(false),
            sesion_asd: Cell::new(None),
            aperturas: Cell::new(0),
            avisos: RefCell::new(Vec::new()),
        })
    }

    /// El buzón `n` (C2PMSG_n).
    fn buzon(&self, n: u32) -> Reg {
        let segmento = if self.perfil.mp0 == (13, 0, 4) { 1 } else { 0 };
        Reg(Bloque::Mp0, segmento, 0x40 + n)
    }

    /// La memoria protegida ya la apartó el firmware al encender.
    fn tmr_de_arranque(&self) -> bool {
        matches!(self.perfil.mp0, (14, 0, 2 | 3))
    }

    /// Los que quieren el procesador de energía cargado antes de la TMR.
    fn energia_primero(&self) -> bool {
        matches!(self.perfil.mp0, (11, 0, 0 | 4 | 5 | 7 | 9 | 11 | 12 | 13) | (13, 0, 0 | 2 | 7))
    }

    fn con_trabajo<T>(&self, hacer: impl FnOnce(&dyn Bufer) -> R<T>) -> R<T> {
        match self.trabajo.borrow().as_deref() {
            Some(t) => hacer(t),
            None => Err(Falla::nueva("PSP: sin memoria de trabajo")),
        }
    }

    /// Deja `datos` al principio del búfer y dice su dirección.
    fn preparar(&self, datos: &[u8]) -> R<u64> {
        if datos.len() > self.capacidad {
            return Err(Falla::nueva(format!("PSP: pieza de {:#x} bytes en un búfer de {:#x}", datos.len(), self.capacidad)));
        }
        self.con_trabajo(|t| {
            limpiar(t, 0, MEGA);
            poner_bytes(t, 0, datos);
            self.generacion.vaciar_hdp(&*self.regs);
            Ok(t.direccion())
        })
    }

    // --- Su propio sistema ---

    fn esperar_cargador(&self, que: &str) -> R<()> {
        let mascara = match self.perfil.mp0.0 {
            13 => u32::MAX,
            11 => LISTO_Y_RESULTADO,
            _ => LISTO,
        };
        self.buzon(35).esperar(&*self.regs, que, mascara, LISTO, PLAZO_CARGADOR_US).map(|_| ())
    }

    fn vivo(&self) -> bool {
        !matches!(self.buzon(81).leer(&*self.regs), 0 | u32::MAX)
    }

    /// Carga la parte `n` del sistema del PSP, si no está ya en marcha. `None`:
    /// faltan más partes.
    pub fn levantar(&self, todos: &[Microcodigo], n: usize) -> R<Option<String>> {
        let regs = &*self.regs;
        let s: Sistema = microcodigo::sistema(todos)?;
        if self.vivo() {
            return Ok(Some(String::from("su sistema ya estaba en marcha")));
        }
        let Some(sos) = s.sos else {
            return Err(Falla::nueva(format!(
                "PSP: su sistema no está en marcha (C2PMSG_81 = {:#x}) y en esta gráfica lo pone el firmware de la máquina",
                self.buzon(81).leer(regs)
            )));
        };
        let antiguo = self.perfil.mp0.0 < 11;
        let piezas: [(&str, u32, Option<&[u8]>); 9] = [
            ("claves", 0x8_0000, s.claves),
            ("tabla de versiones", 0x1000_0000, s.spl),
            ("controlador del sistema", 0x1_0000, s.sys),
            ("controlador del chip", 0xb_0000, s.soc),
            ("controlador de interfaces", 0xd_0000, s.intf),
            ("controlador de depuración", 0xc_0000, s.dbg),
            ("controlador de errores de memoria", 0xe_0000, s.ras),
            ("gestor de claves", 0xf_0000, s.ipkeymgr),
            ("controlador SPDM", 0x2000_0000, s.spdm),
        ];
        if let Some(&(nombre, orden, datos)) = piezas.get(n) {
            // El PSP 3.1 solo conoce el controlador del sistema.
            let Some(datos) = datos.filter(|_| !antiguo || orden == 0x1_0000) else { return Ok(None) };
            self.esperar_cargador(&format!("cargador del PSP listo para «{nombre}»"))?;
            let d = self.preparar(datos)?;
            self.buzon(36).escribir(regs, (d >> 20) as u32);
            self.buzon(35).escribir(regs, orden);
            if antiguo {
                regs.pausa_us(20_000);
            }
            self.esperar_cargador(&format!("cargador del PSP con «{nombre}»"))?;
            return Ok(None);
        }
        self.esperar_cargador("cargador del PSP listo para su sistema")?;
        let d = self.preparar(sos)?;
        self.buzon(36).escribir(regs, (d >> 20) as u32);
        self.buzon(35).escribir(regs, 0x2_0000);
        regs.pausa_us(20_000);
        let mut pasado = 0;
        while !self.vivo() {
            if pasado >= PLAZO_CARGADOR_US {
                return Err(Falla::nueva(format!(
                    "PSP: su sistema no arrancó en {PLAZO_CARGADOR_US} us; C2PMSG_81 {:#x}, C2PMSG_35 {:#x}",
                    self.buzon(81).leer(regs),
                    self.buzon(35).leer(regs)
                )));
            }
            regs.pausa_us(1000);
            pasado += 1000;
        }
        Ok(Some(format!("sistema cargado ({:#x})", self.buzon(81).leer(regs))))
    }

    // --- Anillo ---

    /// Los avisos del concentrador y de la memoria, al segundo anillo de
    /// interrupciones: lo pide el PSP 3.1 antes de abrir el suyo.
    fn desviar_avisos(&self) {
        let regs = &*self.regs;
        for (cliente, valor) in [(3, 0x1244b | 1 << 18 | 1 << 20), (4, 0x1216b | 1 << 20)] {
            self.buzon(69).escribir(regs, cliente);
            self.buzon(70).escribir(regs, valor);
            self.buzon(64).escribir(regs, DESVIAR_AVISOS);
            regs.pausa_us(20_000);
            let que = "desvío de avisos del PSP";
            if let Err(e) = self.buzon(64).esperar(regs, que, LISTO_Y_RESULTADO, LISTO, PLAZO_ANILLO_US) {
                self.avisos.borrow_mut().push(e.texto);
            }
        }
    }

    fn abrir_anillo(&self) -> R<()> {
        let regs = &*self.regs;
        let anillo = self.con_trabajo(|t| {
            limpiar(t, self.capacidad, DETRAS);
            Ok(t.direccion() + (self.capacidad + ANILLO) as u64)
        })?;
        self.generacion.vaciar_hdp(regs);
        self.valla.set(0);
        if self.perfil.mp0.0 >= 11 {
            self.buzon(64).esperar(regs, "PSP listo para abrir el anillo", LISTO, LISTO, PLAZO_ANILLO_US)?;
        } else if self.perfil.mp0.0 == 9 {
            self.desviar_avisos();
        }
        self.buzon(69).escribir(regs, anillo as u32);
        self.buzon(70).escribir(regs, (anillo >> 32) as u32);
        self.buzon(71).escribir(regs, PAGINA as u32);
        self.buzon(64).escribir(regs, ABRIR_ANILLO);
        // El PSP tarda en bajar el bit de listo: sin esta pausa se leería el anterior.
        regs.pausa_us(20_000);
        self.buzon(64).esperar(regs, "apertura del anillo del PSP", LISTO_Y_RESULTADO, LISTO, PLAZO_ANILLO_US)?;
        self.puesto.set(self.buzon(67).leer(regs) % (PAGINA as u32 / 4));
        self.abierto.set(true);
        Ok(())
    }

    fn cerrar_anillo(&self) -> R<()> {
        let regs = &*self.regs;
        self.buzon(64).escribir(regs, CERRAR_ANILLOS);
        regs.pausa_us(20_000);
        self.buzon(64).esperar(regs, "cierre de los anillos del PSP", LISTO, LISTO, PLAZO_ANILLO_US)?;
        self.abierto.set(false);
        Ok(())
    }

    /// Manda una orden y espera su valla. Devuelve estado, sesión, lugar (baja
    /// y alta) y tamaño de la TMR.
    fn mandar(&self, que: &str, orden: u32, parametros: &[u32]) -> R<[u32; 5]> {
        if !self.abierto.get() {
            return Err(Falla::nueva(format!("PSP: orden «{que}» sin anillo abierto")));
        }
        let regs = &*self.regs;
        let r = self.con_trabajo(|t| {
            let (anillo, orden_en, valla_en) =
                (self.capacidad + ANILLO, self.capacidad + PARAMETROS, self.capacidad + VALLA);
            limpiar(t, orden_en, 1024);
            poner32(t, orden_en + 8, orden);
            for (i, &p) in parametros.iter().enumerate() {
                poner32(t, orden_en + 28 + i * 4, p);
            }
            let numero = self.valla.get().wrapping_add(1);
            self.valla.set(numero);

            let trama = anillo + self.puesto.get() as usize / 16 * TRAMA;
            limpiar(t, trama, TRAMA);
            let (d, v) = (t.direccion() + orden_en as u64, t.direccion() + valla_en as u64);
            for (i, p) in [d as u32, (d >> 32) as u32, 1024, v as u32, (v >> 32) as u32, numero].into_iter().enumerate() {
                poner32(t, trama + i * 4, p);
            }
            self.generacion.vaciar_hdp(regs);
            self.puesto.set((self.puesto.get() / 16 * 16 + TRAMA as u32 / 4) % (PAGINA as u32 / 4));
            self.buzon(67).escribir(regs, self.puesto.get());

            let mut pasado = 0;
            loop {
                self.generacion.invalidar_hdp(regs);
                if sacar32(t, valla_en) == numero {
                    break;
                }
                if pasado >= PLAZO_ORDEN_US {
                    return Err(Falla::nueva(format!(
                        "PSP: la orden «{que}» ({orden:#x}) no terminó en {PLAZO_ORDEN_US} us; valla {:#x} de {numero:#x}, anillo en {:#x}, C2PMSG_64 {:#x}, C2PMSG_81 {:#x}",
                        sacar32(t, valla_en),
                        self.buzon(67).leer(regs),
                        self.buzon(64).leer(regs),
                        self.buzon(81).leer(regs)
                    )));
                }
                regs.pausa_us(100);
                pasado += 100;
            }
            Ok([0, 4, 8, 12, 16].map(|i| sacar32(t, orden_en + RESPUESTA + i)))
        })?;
        if r[0] != 0 {
            // Hay versiones que dejan un código aunque la orden se cumplió:
            // queda anotado y decide la prueba del motor.
            self.avisos.borrow_mut().push(format!("«{que}» respondió {:#x}", r[0]));
        }
        Ok(r)
    }

    /// Con su sistema en marcha (`hecho` dice cómo), abre su anillo y le da la
    /// TMR. `mem` hace falta la primera vez, que es cuando se sabe cuánto mide.
    pub fn abrir(&self, mem: Option<&dyn MemoriaVideo>, todos: &[Microcodigo], mut hecho: String) -> R<String> {
        self.avisos.borrow_mut().clear();
        let sistema = microcodigo::sistema(todos)?;
        if self.abrir_anillo().is_err() {
            // Pudo quedar abierto el de quien usó antes la gráfica.
            self.cerrar_anillo()?;
            self.abrir_anillo()?;
        }
        let autocarga = self.autocarga();
        let mut largo = TMR_DE_FABRICA;
        if let Some(toc) = sistema.toc {
            let d = self.preparar(toc)?;
            let r = self.mandar("índice del microcódigo", ORDEN_INDICE, &[d as u32, (d >> 32) as u32, toc.len() as u32])?;
            if r[4] != 0 {
                largo = r[4] as usize;
            }
        }
        if self.energia_primero() {
            hecho += &self.cargar_energia(todos)?;
        }
        if self.tmr_de_arranque() && autocarga {
            self.aperturas.set(self.aperturas.get().wrapping_add(1));
            return Ok(hecho + "; TMR puesta por el firmware");
        }
        self.entregar_tmr(mem, largo)?;
        hecho += &format!("; TMR de {largo:#x} bytes");
        self.aperturas.set(self.aperturas.get().wrapping_add(1));
        Ok(hecho)
    }

    /// Cambia cada vez que se abre: lo cargado antes se perdió con la TMR.
    /// `None` con el anillo cerrado.
    pub fn sesion(&self) -> Option<u32> {
        (self.abierto.get() && self.aperturas.get() != 0).then(|| self.aperturas.get())
    }

    /// Carga una pieza que no va en el arranque, desde un búfer propio de su
    /// tamaño, y devuelve su lugar en la TMR y el estado que dio el PSP.
    pub fn cargar_aparte(&self, mem: &dyn MemoriaVideo, tipo: u32, datos: &[u8]) -> R<(u64, u32)> {
        if !self.abierto.get() {
            return Err(Falla::nueva(format!("PSP: cargar el tipo {tipo} sin anillo abierto")));
        }
        let bufer = mem.reservar(Clase::Video, datos.len().next_multiple_of(PAGINA), PAGINA)?;
        poner_bytes(&*bufer, 0, datos);
        let d = bufer.direccion();
        let nombre = format!("cargar el tipo {tipo}");
        let r = self.mandar(&nombre, ORDEN_CARGAR, &[d as u32, (d >> 32) as u32, datos.len() as u32, tipo]);
        match r {
            Ok(r) => Ok((u64::from(r[3]) << 32 | u64::from(r[2]), r[0])),
            Err(e) => {
                // La orden no terminó: el PSP todavía puede estar leyéndolo.
                core::mem::forget(bufer);
                Err(e)
            }
        }
    }

    fn autocarga(&self) -> bool {
        self.perfil.carga() == Carga::Autocarga
    }

    fn entregar_tmr(&self, mem: Option<&dyn MemoriaVideo>, largo: usize) -> R<()> {
        if largo > TMR_MAXIMA {
            return Err(Falla::nueva(format!("PSP: pide una TMR de {largo:#x} bytes")));
        }
        let largo = largo.next_multiple_of(PAGINA);
        let mut tmr = self.tmr.borrow_mut();
        if tmr.as_ref().is_none_or(|t| t.largo() < largo) {
            let mem = mem.ok_or_else(|| Falla::nueva(format!("PSP: ahora pide una TMR de {largo:#x} bytes, mayor que la de antes")))?;
            *tmr = Some(mem.reservar(Clase::Video, largo, MEGA)?);
        }
        let Some(t) = tmr.as_deref() else { return Err(Falla::nueva("PSP: sin memoria para la TMR")) };
        let (d, f) = (t.direccion(), self.video.a_fisica(t.direccion()));
        self.con_tmr.set(true);
        self.mandar(
            "TMR",
            ORDEN_TMR,
            &[d as u32, (d >> 32) as u32, largo as u32, TMR_CON_FISICA, f as u32, (f >> 32) as u32],
        )?;
        Ok(())
    }

    /// El microcódigo del procesador de energía, en las tarjetas.
    fn cargar_energia(&self, todos: &[Microcodigo]) -> R<String> {
        match microcodigo::smc(todos)? {
            Some(p) => self.cargar(&p).map(|_| String::from("; procesador de energía cargado")),
            None => Ok(String::new()),
        }
    }

    /// Carga una pieza y devuelve su lugar en la TMR y el estado que dio el PSP.
    pub fn cargar(&self, pieza: &Pieza) -> R<(u64, u32)> {
        let d = self.preparar(pieza.datos)?;
        let nombre = format!("cargar {} ({})", pieza.nombre, pieza.tipo);
        let r = self.mandar(&nombre, ORDEN_CARGAR, &[d as u32, (d >> 32) as u32, pieza.datos.len() as u32, pieza.tipo])?;
        Ok((u64::from(r[3]) << 32 | u64::from(r[2]), r[0]))
    }

    /// Carga la parte `n` de lo del motor gráfico y de copias, y anota en `s` lo
    /// que hizo. Donde el RLC reparte, le da la salida al final. Falso cuando ya
    /// no quedan más.
    pub fn cargar_motores(&self, todos: &[Microcodigo], n: usize, s: &mut String) -> R<bool> {
        let aparte = !self.energia_primero();
        if n == 0 && aparte && self.autocarga() {
            *s += &self.cargar_energia(todos)?;
        }
        if let Some(pieza) = microcodigo::piezas(&self.perfil, todos)?.get(n) {
            let (lugar, estado) = self.cargar(pieza)?;
            *s += &format!("{} {:#x} bytes en {lugar:#x} (estado {estado:#x}); ", pieza.nombre, pieza.datos.len());
            return Ok(true);
        }
        if self.autocarga() {
            self.mandar("repartir el microcódigo", ORDEN_AUTOCARGA, &[])?;
            *s += "reparto en marcha";
        } else if aparte {
            *s += &self.cargar_energia(todos)?;
        }
        Ok(false)
    }

    /// El sistema de confianza. Los motores no lo necesitan: que falte solo se dice.
    pub fn cargar_asd(&self, todos: &[Microcodigo]) -> R<String> {
        let Some(datos) = microcodigo::asd(todos)? else { return Ok(String::from("este chip no lo trae")) };
        let d = self.preparar(datos)?;
        let r = self.mandar("ASD", ORDEN_ASD, &[d as u32, (d >> 32) as u32, datos.len() as u32, 0, 0, 0])?;
        if r[0] == 0 {
            self.sesion_asd.set(Some(r[1]));
        }
        Ok(format!("cargado (estado {:#x})", r[0]))
    }

    /// Descarga lo cargado, recupera la TMR y cierra el anillo.
    pub fn cerrar(&self) -> R<()> {
        if !self.abierto.get() {
            return Ok(());
        }
        let mut falla = None;
        if let Some(s) = self.sesion_asd.take() {
            falla = self.mandar("quitar ASD", ORDEN_QUITAR, &[s]).err();
        }
        if self.con_tmr.get() {
            match self.mandar("soltar TMR", ORDEN_SOLTAR_TMR, &[]) {
                Ok(_) => self.con_tmr.set(false),
                Err(e) => falla = falla.or(Some(e)),
            }
        }
        self.cerrar_anillo()?;
        falla.map_or(Ok(()), Err)
    }

    /// Reinicio de la gráfica entera por el PSP (3.1 y 11). Se pierde la imagen
    /// y todo lo cargado; los demás PSP dejan esto a la SMU.
    pub fn reiniciar_todo(&self) -> R<()> {
        let regs = &*self.regs;
        if !matches!(self.perfil.mp0.0, 9 | 11) || self.perfil.integrada {
            return Err(Falla::nueva(format!("no soportado: reinicio de modo 1 por el PSP {:?}", self.perfil.mp0)));
        }
        let mascara = if self.perfil.mp0.0 == 9 { LISTO_Y_RESULTADO } else { LISTO };
        self.buzon(64).esperar(regs, "PSP listo para el reinicio de modo 1", mascara, LISTO, PLAZO_ANILLO_US)?;
        self.buzon(64).escribir(regs, REINICIO_MODO1);
        regs.dormir_us(500_000);
        if self.perfil.mp0.0 == 9 {
            self.buzon(33).esperar(regs, "PSP de vuelta del reinicio de modo 1", LISTO, LISTO, PLAZO_CARGADOR_US)?;
        }
        self.olvidar();
        Ok(())
    }

    /// Tras un reinicio entero no queda nada de lo entregado.
    pub fn olvidar(&self) {
        self.abierto.set(false);
        self.con_tmr.set(false);
        self.sesion_asd.set(None);
    }

    pub fn informe(&self) -> String {
        format!(
            "PSP {:?}: sistema {:#x}, anillo {}, TMR {}, {} órdenes, respuestas con código: [{}]",
            self.perfil.mp0,
            self.buzon(81).leer(&*self.regs),
            if self.abierto.get() { "abierto" } else { "cerrado" },
            if self.con_tmr.get() { "entregada" } else { "libre" },
            self.valla.get(),
            self.avisos.borrow().join("; ")
        )
    }
}

impl Drop for Psp {
    fn drop(&mut self) {
        let _ = self.cerrar();
        // Lo que el PSP no confirmó haber soltado no vuelve al reparto: podría
        // seguir escribiendo ahí o tenerlo vedado para los demás.
        if self.abierto.get() {
            core::mem::forget(self.trabajo.take());
        }
        if self.con_tmr.get() {
            core::mem::forget(self.tmr.take());
        }
    }
}
