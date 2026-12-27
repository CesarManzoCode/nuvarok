//! Lo que este controlador presta a otros módulos: el puntero absoluto
//! (`raton-vbox`) y las llamadas de HGCM (`vbox-hgcm`). Cada operación llega en
//! el hilo de quien la pide; lo que termina después sale como suceso.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::pci::Dma;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::hgcm::{self, Llamada};
use crate::vmmdev::{self, Vmmdev};

const PUEDE_ABSOLUTO: u32 = 1 << 0;
const QUIERE_ABSOLUTO: u32 = 1 << 1;
const PROTOCOLO_NUEVO: u32 = 1 << 4;
const MAX_PENDIENTES: usize = 32;
const MAX_CLIENTES: usize = 32;
const MAX_POSICIONES: usize = 64;

/// Operaciones de `raton-vbox`.
const ACTIVAR: u32 = 1;
const DESACTIVAR: u32 = 2;
/// Operaciones de `vbox-hgcm`.
const CONECTAR: u32 = 1;
const DESCONECTAR: u32 = 2;
const LLAMAR: u32 = 3;
const CANCELAR: u32 = 4;

/// Lo que comparten el hilo del módulo y los de quienes usan sus canales.
pub struct Compartido {
    pub vmmdev: Vmmdev,
    pub dma: Dma,
    pub suspendido: bool,
    raton: Option<Avisos>,
    pub raton_activo: bool,
    posiciones: VecDeque<Vec<u8>>,
    ultima: (i32, i32),
    hgcm: Option<Avisos>,
    clientes: Vec<u32>,
    pendientes: Vec<(u32, Llamada)>,
    hechas: VecDeque<Vec<u8>>,
    siguiente: u32,
}

impl Compartido {
    pub fn nuevo(vmmdev: Vmmdev, dma: Dma) -> Compartido {
        Compartido {
            vmmdev,
            dma,
            suspendido: false,
            raton: None,
            raton_activo: false,
            posiciones: VecDeque::new(),
            ultima: (-1, -1),
            hgcm: None,
            clientes: Vec::new(),
            pendientes: Vec::new(),
            hechas: VecDeque::new(),
            siguiente: 1,
        }
    }

    /// Dice al anfitrión si aquí se entiende un puntero absoluto.
    fn estado_del_raton(&mut self, activo: bool) -> Result<(), Fallo> {
        let rasgos = if activo { PUEDE_ABSOLUTO | PROTOCOLO_NUEVO } else { 0 };
        let mut c = [0u8; 12];
        c[0..4].copy_from_slice(&rasgos.to_le_bytes());
        self.vmmdev.pedir(vmmdev::FIJAR_RATON, &mut c)?;
        self.raton_activo = activo;
        self.ultima = (-1, -1);
        Ok(())
    }

    /// Mira dónde está el puntero y, si cambió, lo deja como suceso.
    pub fn leer_raton(&mut self) -> Result<(), Fallo> {
        if !self.raton_activo || self.suspendido {
            return Ok(());
        }
        let mut c = [0u8; 12];
        self.vmmdev.pedir(vmmdev::ESTADO_DEL_RATON, &mut c)?;
        let rasgos = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        let x = i32::from_le_bytes([c[4], c[5], c[6], c[7]]).clamp(0, 0xffff);
        let y = i32::from_le_bytes([c[8], c[9], c[10], c[11]]).clamp(0, 0xffff);
        if rasgos & QUIERE_ABSOLUTO == 0 || self.ultima == (x, y) {
            return Ok(());
        }
        self.ultima = (x, y);
        if self.posiciones.len() >= MAX_POSICIONES {
            self.posiciones.pop_front();
        }
        // x, y, botones, rueda, rueda horizontal y si los botones valen: aquí
        // los botones llegan por el ratón PS/2.
        let mut s = Vec::with_capacity(8);
        s.extend_from_slice(&(x as u16).to_le_bytes());
        s.extend_from_slice(&(y as u16).to_le_bytes());
        s.extend_from_slice(&[0, 0, 0, 0]);
        self.posiciones.push_back(s);
        if let Some(a) = &self.raton {
            a.avisar(0, [0; 4])?;
        }
        Ok(())
    }

    /// Pasa a sucesos las llamadas que ya terminaron.
    pub fn recoger_llamadas(&mut self) -> Result<(), Fallo> {
        let mut hubo = false;
        let mut i = 0;
        while i < self.pendientes.len() {
            if !self.pendientes[i].1.hecha() {
                i += 1;
                continue;
            }
            let (ficha, llamada) = self.pendientes.remove(i);
            let mut s = ficha.to_le_bytes().to_vec();
            s.extend_from_slice(&llamada.respuesta());
            self.hechas.push_back(s);
            hubo = true;
        }
        if hubo && let Some(a) = &self.hgcm {
            a.avisar(0, [0; 4])?;
        }
        Ok(())
    }

    fn cancelar_todo(&mut self) -> Result<(), Fallo> {
        let mut primero = Ok(());
        for (_, llamada) in core::mem::take(&mut self.pendientes) {
            if let Err(f) = llamada.cancelar(&mut self.vmmdev) {
                // No se sabe si el anfitrión todavía la escribe: no se libera.
                core::mem::forget(llamada);
                primero = Err(f);
            }
        }
        for cliente in core::mem::take(&mut self.clientes) {
            if let Err(f) = hgcm::desconectar(&self.vmmdev, &self.dma, cliente) {
                primero = Err(f);
            }
        }
        self.hechas.clear();
        primero
    }

    /// Antes de dormir: nada del anfitrión queda escribiendo aquí.
    pub fn suspender(&mut self) -> Result<(), Fallo> {
        let habia = !self.clientes.is_empty();
        let r = self.cancelar_todo();
        if habia {
            // La ficha 0: los clientes se perdieron y hay que volver a conectar.
            self.hechas.push_back(0u32.to_le_bytes().to_vec());
        }
        self.suspendido = true;
        r
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        self.suspendido = false;
        if self.raton_activo {
            self.estado_del_raton(true)?;
        }
        if !self.hechas.is_empty()
            && let Some(a) = &self.hgcm
        {
            a.avisar(0, [0; 4])?;
        }
        Ok(())
    }
}

pub struct Raton(pub Arc<Mutex<Compartido>>);

impl CanalAnfitrion for Raton {
    fn tipo(&self) -> String {
        String::from("raton-vbox")
    }

    fn pedir(&mut self, operacion: u32, _carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut c = self.0.tomar();
        match operacion {
            ACTIVAR => c.estado_del_raton(true)?,
            DESACTIVAR => c.estado_del_raton(false)?,
            _ => return Err(Fallo::no_soportado("esa operación en el puntero de VirtualBox")),
        }
        Ok(Vec::new())
    }

    fn vigilar(&mut self, avisos: &Avisos, _aviso: u32) -> Result<(), Fallo> {
        let mut c = self.0.tomar();
        c.raton = Some(avisos.duplicar()?);
        c.estado_del_raton(true)
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        Ok(self.0.tomar().posiciones.pop_front())
    }

    fn soltar(&mut self) {
        let mut c = self.0.tomar();
        c.raton = None;
        c.posiciones.clear();
        if let Err(f) = c.estado_del_raton(false) {
            biblioteca::eprintln!("vbox: {}", f);
        }
    }
}

pub struct Hgcm(pub Arc<Mutex<Compartido>>);

impl Hgcm {
    fn llamar(&self, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut llamada = {
            let c = self.0.tomar();
            if c.pendientes.len() >= MAX_PENDIENTES {
                return Err(Fallo::nuevo(Causa::Lleno, "demasiadas llamadas a VirtualBox sin terminar"));
            }
            let mut llamada = Llamada::armar(&c.dma, carga)?;
            llamada.lanzar(&c.vmmdev)?;
            llamada
        };
        // Casi todas terminan enseguida; las que esperan algo del usuario, no.
        if espera::hasta(100_000, || llamada.hecha()) {
            return Ok(llamada.respuesta());
        }
        let mut c = self.0.tomar();
        let ficha = c.siguiente;
        c.siguiente = c.siguiente.checked_add(1).unwrap_or(1);
        if llamada.hecha() {
            return Ok(llamada.respuesta());
        }
        c.pendientes.push((ficha, llamada));
        let mut r = alloc::vec![0u8];
        r.extend_from_slice(&ficha.to_le_bytes());
        Ok(r)
    }
}

impl CanalAnfitrion for Hgcm {
    fn tipo(&self) -> String {
        String::from("vbox-hgcm")
    }

    fn pedir(&mut self, operacion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        if self.0.tomar().suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el VMMDev está dormido"));
        }
        let numero = || {
            let v = carga.get(..4).and_then(|v| v.try_into().ok());
            v.map(u32::from_le_bytes).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "falta un número"))
        };
        match operacion {
            CONECTAR => {
                let mut c = self.0.tomar();
                if c.clientes.len() >= MAX_CLIENTES {
                    return Err(Fallo::nuevo(Causa::Lleno, "demasiados clientes de HGCM"));
                }
                let cliente = hgcm::conectar(&c.vmmdev, &c.dma, carga)?;
                c.clientes.push(cliente);
                Ok(cliente.to_le_bytes().to_vec())
            }
            DESCONECTAR => {
                let cliente = numero()?;
                let mut c = self.0.tomar();
                hgcm::desconectar(&c.vmmdev, &c.dma, cliente)?;
                c.clientes.retain(|&x| x != cliente);
                Ok(Vec::new())
            }
            LLAMAR => self.llamar(carga),
            CANCELAR => {
                let ficha = numero()?;
                let mut c = self.0.tomar();
                if let Some(i) = c.pendientes.iter().position(|p| p.0 == ficha) {
                    let (ficha, llamada) = c.pendientes.remove(i);
                    if let Err(f) = llamada.cancelar(&mut c.vmmdev) {
                        c.pendientes.push((ficha, llamada));
                        return Err(f);
                    }
                }
                Ok(Vec::new())
            }
            _ => Err(Fallo::no_soportado("esa operación de HGCM")),
        }
    }

    fn vigilar(&mut self, avisos: &Avisos, _aviso: u32) -> Result<(), Fallo> {
        self.0.tomar().hgcm = Some(avisos.duplicar()?);
        Ok(())
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        Ok(self.0.tomar().hechas.pop_front())
    }

    fn soltar(&mut self) {
        let mut c = self.0.tomar();
        c.hgcm = None;
        if let Err(f) = c.cancelar_todo() {
            biblioteca::eprintln!("vbox: {}", f);
        }
    }
}

/// Las dos cosas que se ofrecen.
pub fn ofrecidos(c: &Arc<Mutex<Compartido>>) -> [(&'static str, Box<dyn CanalAnfitrion>); 2] {
    [("raton", Box::new(Raton(Arc::clone(c)))), ("hgcm", Box::new(Hgcm(Arc::clone(c))))]
}
