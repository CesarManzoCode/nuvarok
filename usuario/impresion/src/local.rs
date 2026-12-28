//! Los canales USB que entregan los módulos. El hilo del servicio atiende sus avisos
//! y despierta a quien esté esperando; los demás hilos mandan y leen sin bloquear
//! al módulo.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use controlador::cargador::Cargado;
use controlador::familias::Comun;
use controlador::familias::impresion::{ControladorImpresion, Impresion, Informacion};
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, Instante};

use crate::flujo::{Flujo, PLAZO_NORMAL};

/// Cada cuánto se revisa algo aunque no llegue un aviso.
const PASO: Duracion = Duracion::desde_ms(500);
/// Sin que la impresora tome ni un byte durante esto, el trabajo se da por perdido.
const SIN_AVANCE: Duracion = Duracion::desde_s(1800);
/// Cada cuánto se mira por qué no avanza.
const MIRAR_ESTADO: Duracion = Duracion::desde_s(5);

pub struct Enlace {
    ctrl: Mutex<Option<Cargado<Impresion>>>,
    cambio: Condvar,
    pub informacion: Informacion,
    /// El número que le dio el gestor de módulos.
    pub gestion: u32,
    ocupado: AtomicBool,
}

fn desconectada() -> String {
    String::from("la impresora se desconectó")
}

impl Enlace {
    pub fn nuevo(gestion: u32, ctrl: Cargado<Impresion>) -> Enlace {
        let informacion = ctrl.informacion();
        Enlace { ctrl: Mutex::new(Some(ctrl)), cambio: Condvar::new(), informacion, gestion, ocupado: AtomicBool::new(false) }
    }

    /// Hace algo con el controlador, si sigue puesto.
    pub fn con<R>(&self, f: impl FnOnce(&mut Cargado<Impresion>) -> R) -> Result<R, String> {
        let mut g = self.ctrl.tomar();
        g.as_mut().map(f).ok_or_else(desconectada)
    }

    /// Quita el controlador (el aparato se fue o falló) y despierta a todos.
    pub fn soltar(&self) -> Option<Cargado<Impresion>> {
        let c = self.ctrl.tomar().take();
        self.cambio.avisar_todos();
        c
    }

    pub fn puesto(&self) -> bool {
        self.ctrl.tomar().is_some()
    }

    /// Algo cambió en el controlador.
    pub fn despertar(&self) {
        self.cambio.avisar_todos();
    }

    /// Reserva el canal; se suelta con `liberar`.
    pub fn ocupar(&self) -> bool {
        self.ocupado.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    pub fn liberar(&self) {
        self.ocupado.store(false, Ordering::Release);
    }

    fn esperar(&self) {
        let g = self.ctrl.tomar();
        if g.is_some() {
            let _ = self.cambio.esperar_durante(g, PASO);
        }
    }

    pub fn describir(&self) -> String {
        self.con(|c| format!("{}\n{}", c.describir(), c.diario().join("\n"))).unwrap_or_else(|e| e)
    }

    /// Por qué no estaría avanzando, según el puerto.
    pub fn problema(&self) -> Option<&'static str> {
        let e = self.con(|c| c.estado_puerto()).ok()?.ok()?;
        if e.sin_papel {
            Some("sin papel")
        } else if e.error {
            Some("con un error (mire la impresora)")
        } else if !e.seleccionada {
            Some("fuera de línea")
        } else {
            None
        }
    }

    /// Lee lo que la impresora haya contestado, sin esperar.
    pub fn recibido(&self, destino: &mut [u8]) -> usize {
        self.con(|c| c.recibir(destino)).ok().and_then(Result::ok).unwrap_or(0)
    }

    /// Manda `datos` enteros y espera a que la impresora los tome. `avisar` recibe
    /// por qué está parada, si lo está; con `cancelado` se abandona y se reinicia.
    pub fn mandar(&self, datos: &[u8], cancelado: &AtomicBool, avisar: &mut dyn FnMut(&str)) -> Result<(), String> {
        let mut hecho = 0;
        let mut avance = Instante::ahora();
        let mut mirar = Instante::ahora().mas(MIRAR_ESTADO);
        let mut antes = usize::MAX;
        let mut basura = [0u8; 512];
        loop {
            if cancelado.load(Ordering::Acquire) {
                if let Ok(Err(f)) = self.con(|c| c.reiniciar()) {
                    return Err(format!("cancelado; la impresora no se pudo reiniciar: {}", f));
                }
                return Err(String::from("cancelado"));
            }
            let (tomados, pendiente) = self.con(|c| {
                let cabe = c.cabe().min(datos.len() - hecho);
                let n = if cabe == 0 { Ok(0) } else { c.enviar(&datos[hecho..hecho + cabe]) };
                n.map(|n| (n, c.pendiente()))
            })?
            .map_err(|f| format!("{}", f))?;
            hecho += tomados.min(datos.len() - hecho);
            if hecho >= datos.len() {
                return Ok(());
            }
            // Lo que conteste (estado, ecos) no se deja acumular.
            self.recibido(&mut basura);
            if tomados > 0 || pendiente < antes {
                avance = Instante::ahora();
            }
            antes = pendiente;
            if mirar.vencido() {
                mirar = Instante::ahora().mas(MIRAR_ESTADO);
                if let Some(p) = self.problema() {
                    avisar(p);
                }
            }
            if avance.mas(SIN_AVANCE).vencido() {
                let _ = self.con(|c| c.reiniciar());
                return Err(format!("la impresora no aceptó datos en media hora ({})", self.problema().unwrap_or("sin decir por qué")));
            }
            self.esperar();
        }
    }

    /// Espera a que todo lo encolado haya salido.
    pub fn vaciar(&self, cancelado: &AtomicBool, avisar: &mut dyn FnMut(&str)) -> Result<(), String> {
        let limite = Instante::ahora().mas(SIN_AVANCE);
        let mut mirar = Instante::ahora().mas(MIRAR_ESTADO);
        let mut basura = [0u8; 512];
        while self.con(|c| c.pendiente())? > 0 {
            if cancelado.load(Ordering::Acquire) {
                let _ = self.con(|c| c.reiniciar());
                return Err(String::from("cancelado"));
            }
            if limite.vencido() {
                let _ = self.con(|c| c.reiniciar());
                return Err(String::from("la impresora no terminó de tomar el trabajo en media hora"));
            }
            if mirar.vencido() {
                mirar = Instante::ahora().mas(MIRAR_ESTADO);
                if let Some(p) = self.problema() {
                    avisar(p);
                }
            }
            self.recibido(&mut basura);
            self.esperar();
        }
        Ok(())
    }
}

/// El canal de impresora como flujo, para preguntarle su estado.
pub struct Charla<'a> {
    enlace: &'a Enlace,
    espera: Duracion,
}

impl<'a> Charla<'a> {
    pub fn nueva(enlace: &'a Enlace) -> Charla<'a> {
        // Lo que hubiera sin recoger no contesta a esta pregunta.
        let mut basura = [0u8; 512];
        for _ in 0..4096 {
            if enlace.recibido(&mut basura) == 0 {
                break;
            }
        }
        Charla { enlace, espera: PLAZO_NORMAL }
    }
}

impl Flujo for Charla<'_> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, String> {
        let limite = Instante::ahora().mas(self.espera);
        loop {
            let n = self.enlace.con(|c| c.recibir(destino))?.map_err(|f| format!("{}", f))?;
            if n > 0 {
                return Ok(n);
            }
            if limite.vencido() {
                return Err(String::from("la impresora no contestó a tiempo"));
            }
            self.enlace.esperar();
        }
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<(), String> {
        self.enlace.mandar(datos, &AtomicBool::new(false), &mut |_| ())
    }

    fn plazo(&mut self, espera: Duracion) {
        self.espera = espera;
    }
}

/// Un canal HTTP por USB, reservado mientras exista.
pub struct UsbFlujo {
    enlace: Arc<Enlace>,
    espera: Duracion,
    estropeado: bool,
}

impl UsbFlujo {
    /// Reserva el primero de los canales que quede libre.
    pub fn tomar(canales: &[Arc<Enlace>]) -> Result<UsbFlujo, String> {
        let limite = Instante::ahora().mas(PLAZO_NORMAL);
        loop {
            if !canales.iter().any(|c| c.puesto()) {
                return Err(desconectada());
            }
            if let Some(c) = canales.iter().find(|c| c.puesto() && c.ocupar()) {
                // Lo que haya quedado de un pedido anterior no es de este.
                let mut basura = [0u8; 4096];
                while c.recibido(&mut basura) > 0 {}
                return Ok(UsbFlujo { enlace: c.clone(), espera: PLAZO_NORMAL, estropeado: false });
            }
            if limite.vencido() {
                return Err(String::from("todos los canales USB del aparato están ocupados"));
            }
            nv::hilo::dormir(PASO);
        }
    }
}

impl Flujo for UsbFlujo {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, String> {
        let limite = Instante::ahora().mas(self.espera);
        loop {
            let n = self.enlace.con(|c| c.recibir(destino))?.map_err(|f| format!("{}", f))?;
            if n > 0 {
                return Ok(n);
            }
            if limite.vencido() {
                return Err(String::from("el aparato no contestó a tiempo por USB"));
            }
            self.enlace.esperar();
        }
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<(), String> {
        let limite = Instante::ahora().mas(self.espera);
        let mut hecho = 0;
        while hecho < datos.len() {
            let n = self
                .enlace
                .con(|c| {
                    let cabe = c.cabe().min(datos.len() - hecho);
                    if cabe == 0 { Ok(0) } else { c.enviar(&datos[hecho..hecho + cabe]) }
                })?
                .map_err(|f| format!("{}", f))?;
            hecho += n.min(datos.len() - hecho);
            if n == 0 {
                if limite.vencido() {
                    return Err(String::from("el aparato no aceptó el pedido a tiempo por USB"));
                }
                self.enlace.esperar();
            }
        }
        Ok(())
    }

    fn plazo(&mut self, espera: Duracion) {
        self.espera = espera;
    }

    fn estropear(&mut self) {
        self.estropeado = true;
    }
}

impl Drop for UsbFlujo {
    fn drop(&mut self) {
        // Con un pedido a medias, el canal quedaría descompasado.
        if self.estropeado {
            let _ = self.enlace.con(|c| c.reiniciar());
        }
        self.enlace.liberar();
    }
}
