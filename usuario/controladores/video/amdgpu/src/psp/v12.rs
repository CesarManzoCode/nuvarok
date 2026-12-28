//! Procesador de seguridad (PSP 12): es quien verifica la firma del microcódigo
//! y lo carga. Recibe órdenes por un anillo; cada una lleva un búfer con sus
//! parámetros, donde deja la respuesta, y una valla que marca el final.

use crate::gmc::v9::concentrador::Video;
use crate::gpu::microcodigo::Trozo;
use crate::gpu::registros::*;
use crate::interfaz::{Bufer, Clase, Falla, MemoriaVideo, R, Registros};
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
const PLAZO_ANILLO_US: u64 = 500_000;
/// Verificar la firma de la pieza más grande tarda decenas de milisegundos.
const PLAZO_ORDEN_US: u64 = 5_000_000;

const PAGINA: usize = 4096;
const TRAMA: usize = 64;
/// Lugar de cada cosa en el búfer de trabajo.
const ANILLO: usize = 0;
const PARAMETROS: usize = PAGINA;
const VALLA: usize = 2 * PAGINA;
const CARGA: usize = 3 * PAGINA;
const RESPUESTA: usize = 864;

/// Memoria que el PSP aparta para sí y donde deja el microcódigo verificado.
const TMR: usize = 4 << 20;

const ORDEN_QUITAR: u32 = 2;
const ORDEN_ASD: u32 = 4;
const ORDEN_TMR: u32 = 5;
const ORDEN_CARGAR: u32 = 6;
const ORDEN_SOLTAR_TMR: u32 = 7;
/// La orden de TMR trae también la dirección física.
const TMR_CON_FISICA: u32 = 1 << 1;

pub struct Psp {
    regs: Rc<dyn Registros>,
    /// `None` solo si se abandonaron porque el PSP no confirmó que los soltó.
    trabajo: Option<Box<dyn Bufer>>,
    tmr: Option<Box<dyn Bufer>>,
    capacidad: usize,
    fisica_tmr: u64,
    puesto: Cell<u32>,
    valla: Cell<u32>,
    abierto: Cell<bool>,
    con_tmr: Cell<bool>,
    sesion_asd: Cell<Option<u32>>,
    /// Las veces que se abrió con su TMR.
    aperturas: Cell<u32>,
    avisos: RefCell<Vec<String>>,
}

impl Psp {
    /// Reserva la memoria; `mayor` es el largo de la pieza más grande que se cargará.
    pub fn nuevo(regs: Rc<dyn Registros>, mem: &dyn MemoriaVideo, video: Video, mayor: usize) -> R<Psp> {
        let capacidad = mayor.next_multiple_of(PAGINA);
        let trabajo = mem.reservar(Clase::Video, CARGA + capacidad, 1 << 20)?;
        let tmr = mem.reservar(Clase::Video, TMR, TMR)?;
        let fisica_tmr = video.a_fisica(tmr.direccion());
        Ok(Psp {
            regs,
            trabajo: Some(trabajo),
            tmr: Some(tmr),
            capacidad,
            fisica_tmr,
            puesto: Cell::new(0),
            valla: Cell::new(0),
            abierto: Cell::new(false),
            con_tmr: Cell::new(false),
            sesion_asd: Cell::new(None),
            aperturas: Cell::new(0),
            avisos: RefCell::new(Vec::new()),
        })
    }

    fn trabajo(&self) -> R<&dyn Bufer> {
        self.trabajo.as_deref().ok_or_else(|| Falla::nueva("PSP: sin memoria de trabajo"))
    }

    /// Abre el anillo de órdenes y entrega la TMR.
    pub fn abrir(&self) -> R<()> {
        let regs = &*self.regs;
        let vivo = PSP_SISTEMA_VIVO.leer(regs);
        if vivo == 0 || vivo == u32::MAX {
            return Err(Falla::nueva(format!("PSP: su sistema no está en marcha (C2PMSG_81 = {vivo:#x})")));
        }
        if self.abrir_anillo().is_err() {
            // Pudo quedar abierto el de quien usó antes la gráfica.
            self.cerrar_anillo()?;
            self.abrir_anillo()?;
        }
        let tmr = self.tmr.as_deref().ok_or_else(|| Falla::nueva("PSP: sin memoria para la TMR"))?.direccion();
        self.con_tmr.set(true);
        self.mandar(
            "TMR",
            ORDEN_TMR,
            &[
                tmr as u32,
                (tmr >> 32) as u32,
                TMR as u32,
                TMR_CON_FISICA,
                self.fisica_tmr as u32,
                (self.fisica_tmr >> 32) as u32,
            ],
        )?;
        self.aperturas.set(self.aperturas.get().wrapping_add(1));
        Ok(())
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

    fn abrir_anillo(&self) -> R<()> {
        let regs = &*self.regs;
        let trabajo = self.trabajo()?;
        limpiar(trabajo, 0, CARGA);
        vaciar_hdp(regs);
        self.valla.set(0);
        self.puesto.set(0);
        PSP_ORDEN.esperar(regs, "PSP listo para abrir el anillo", LISTO, LISTO, PLAZO_ANILLO_US)?;
        let anillo = trabajo.direccion() + ANILLO as u64;
        PSP_ANILLO_BAJA.escribir(regs, anillo as u32);
        PSP_ANILLO_ALTA.escribir(regs, (anillo >> 32) as u32);
        PSP_ANILLO_LARGO.escribir(regs, PAGINA as u32);
        PSP_ORDEN.escribir(regs, ABRIR_ANILLO);
        // El PSP tarda en bajar el bit de listo: sin esta pausa se leería el anterior.
        regs.pausa_us(20_000);
        PSP_ORDEN.esperar(regs, "apertura del anillo del PSP", LISTO_Y_RESULTADO, LISTO, PLAZO_ANILLO_US)?;
        self.puesto.set(PSP_ESCRITURA.leer(regs) % (PAGINA as u32 / 4));
        self.abierto.set(true);
        Ok(())
    }

    fn cerrar_anillo(&self) -> R<()> {
        let regs = &*self.regs;
        PSP_ORDEN.escribir(regs, CERRAR_ANILLOS);
        regs.pausa_us(20_000);
        PSP_ORDEN.esperar(regs, "cierre de los anillos del PSP", LISTO_Y_RESULTADO, LISTO, PLAZO_ANILLO_US)?;
        self.abierto.set(false);
        Ok(())
    }

    /// Manda una orden y espera su valla. Devuelve la respuesta: estado,
    /// sesión y dirección donde quedó el microcódigo.
    fn mandar(&self, que: &str, orden: u32, parametros: &[u32]) -> R<[u32; 4]> {
        if !self.abierto.get() {
            return Err(Falla::nueva(format!("PSP: orden «{que}» sin anillo abierto")));
        }
        let regs = &*self.regs;
        let t = self.trabajo()?;
        limpiar(t, PARAMETROS, 1024);
        poner32(t, PARAMETROS + 8, orden);
        for (i, &p) in parametros.iter().enumerate() {
            poner32(t, PARAMETROS + 28 + i * 4, p);
        }
        let numero = self.valla.get().wrapping_add(1);
        self.valla.set(numero);

        let trama = ANILLO + self.puesto.get() as usize * 4;
        limpiar(t, trama, TRAMA);
        let (d, v) = (t.direccion() + PARAMETROS as u64, t.direccion() + VALLA as u64);
        for (i, p) in [d as u32, (d >> 32) as u32, 1024, v as u32, (v >> 32) as u32, numero].into_iter().enumerate() {
            poner32(t, trama + i * 4, p);
        }
        vaciar_hdp(regs);
        self.puesto.set((self.puesto.get() + TRAMA as u32 / 4) % (PAGINA as u32 / 4));
        PSP_ESCRITURA.escribir(regs, self.puesto.get());

        let mut pasado = 0;
        loop {
            invalidar_hdp(regs);
            if sacar32(t, VALLA) == numero {
                break;
            }
            if pasado >= PLAZO_ORDEN_US {
                return Err(Falla::nueva(format!(
                    "PSP: la orden «{que}» ({orden}) no terminó en {PLAZO_ORDEN_US} us; valla {:#x} de {numero:#x}, anillo en {:#x}, C2PMSG_64 {:#x}, C2PMSG_81 {:#x}",
                    sacar32(t, VALLA),
                    PSP_ESCRITURA.leer(regs),
                    PSP_ORDEN.leer(regs),
                    PSP_SISTEMA_VIVO.leer(regs)
                )));
            }
            regs.pausa_us(100);
            pasado += 100;
        }
        let r = [0, 4, 8, 12].map(|i| sacar32(t, PARAMETROS + RESPUESTA + i));
        if r[0] != 0 {
            // Hay versiones del PSP que dejan aquí un código aunque la orden se
            // cumplió: queda anotado y decide la prueba del motor.
            self.avisos.borrow_mut().push(format!("«{que}» respondió {:#x}", r[0]));
        }
        Ok(r)
    }

    fn preparar(&self, datos: &[u8]) -> R<u64> {
        let t = self.trabajo()?;
        if datos.len() > self.capacidad {
            return Err(Falla::nueva(format!("PSP: pieza de {:#x} bytes en un búfer de {:#x}", datos.len(), self.capacidad)));
        }
        poner_bytes(t, CARGA, datos);
        Ok(t.direccion() + CARGA as u64)
    }

    pub fn cargar_asd(&self, datos: &[u8]) -> R<()> {
        let d = self.preparar(datos)?;
        let r = self.mandar("ASD", ORDEN_ASD, &[d as u32, (d >> 32) as u32, datos.len() as u32, 0, 0, 0])?;
        if r[0] == 0 {
            self.sesion_asd.set(Some(r[1]));
        }
        Ok(())
    }

    /// Carga en orden las piezas y dice dónde quedó cada una.
    pub fn cargar_todas(&self, trozos: &[Trozo]) -> R<String> {
        let mut s = String::new();
        for t in trozos {
            let (lugar, estado) = self.cargar(t)?;
            s += &format!("{:?} {:#x} bytes en {lugar:#x} (estado {estado:#x}); ", t.pieza, t.datos.len());
        }
        Ok(s)
    }

    /// Carga una pieza y devuelve su lugar en la TMR y el estado que dio el PSP.
    fn cargar(&self, trozo: &Trozo) -> R<(u64, u32)> {
        let d = self.preparar(trozo.datos)?;
        let nombre = format!("cargar {:?}", trozo.pieza);
        let r = self.mandar(
            &nombre,
            ORDEN_CARGAR,
            &[d as u32, (d >> 32) as u32, trozo.datos.len() as u32, trozo.pieza as u32],
        )?;
        Ok((u64::from(r[3]) << 32 | u64::from(r[2]), r[0]))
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

    pub fn avisos(&self) -> String {
        self.avisos.borrow().join("; ")
    }

    pub fn olvidar_avisos(&self) {
        self.avisos.borrow_mut().clear();
    }

    pub fn informe(&self) -> String {
        let regs = &*self.regs;
        format!(
            "PSP: sistema {:#x}, anillo {}, TMR {}, {} órdenes, respuestas con código: [{}]",
            PSP_SISTEMA_VIVO.leer(regs),
            if self.abierto.get() { "abierto" } else { "cerrado" },
            if self.con_tmr.get() { "entregada" } else { "libre" },
            self.valla.get(),
            self.avisos()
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
