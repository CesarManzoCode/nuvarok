//! Los dos canales de un controlador IDE como `Chip` de cuatro puertos
//! (canal × 2 + aparato).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::Concesion;
use controlador::familias::almacenamiento::{FalloOrden, Lugar, RegistrosAta, Sentido, Transporte};
use controlador::{Con, Fallo};
use disco_ata::sff::{Canal, Sff};
use disco_ata::{Chip, Clase, Final, Protocolo, Tarea};

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto, texto};
use crate::tiempos::{Admite, ModoDma};

/// Los puertos de un canal. El DMA de bus maestro ocupa 8 por canal.
pub struct Puertos {
    pub ordenes: Box<dyn PuertosEs>,
    pub control: Box<dyn PuertosEs>,
    pub desfase_control: u16,
    pub motor: Option<Box<dyn PuertosEs>>,
    pub desfase_motor: u16,
}

impl Puertos {
    fn motor_leer(&self, d: u16) -> u8 {
        self.motor.as_ref().and_then(|m| m.leer8(self.desfase_motor + d).ok()).unwrap_or(0)
    }

    fn motor_escribir(&self, d: u16, v: u8) {
        if let Some(m) = self.motor.as_ref() {
            // Fallar aquí es salirse del BAR, ya comprobado al abrirlo.
            let _ = m.escribir8(self.desfase_motor + d, v);
        }
    }
}

impl Canal for Puertos {
    fn leer(&self, registro: u8) -> u8 {
        self.ordenes.leer8(u16::from(registro)).unwrap_or(0xff)
    }
    fn escribir(&self, registro: u8, valor: u8) {
        let _ = self.ordenes.escribir8(u16::from(registro), valor);
    }
    fn leer_dato(&self) -> u16 {
        self.ordenes.leer16(0).unwrap_or(0xffff)
    }
    fn escribir_dato(&self, valor: u16) {
        let _ = self.ordenes.escribir16(0, valor);
    }
    fn estado_alterno(&self) -> u8 {
        self.control.leer8(self.desfase_control).unwrap_or(0xff)
    }
    fn control(&self, valor: u8) {
        let _ = self.control.escribir8(self.desfase_control, valor);
    }
    fn hay_dma(&self) -> bool {
        self.motor.is_some()
    }
    fn dma_preparar(&self, tabla: u32, al_leer: bool) {
        self.motor_escribir(0, 0);
        if let Some(m) = self.motor.as_ref() {
            let _ = m.escribir32(self.desfase_motor + 4, tabla);
        }
        // Error e interrupción se borran escribiendo un uno.
        let e = self.motor_leer(2);
        self.motor_escribir(2, e | 0x06);
        self.motor_escribir(0, if al_leer { 0x08 } else { 0 });
    }
    fn dma_arrancar(&self, al_leer: bool) {
        self.motor_escribir(0, if al_leer { 0x09 } else { 0x01 });
    }
    fn dma_parar(&self) {
        let v = self.motor_leer(0);
        self.motor_escribir(0, v & !0x01);
    }
    fn dma_estado(&self) -> u8 {
        self.motor_leer(2)
    }
}

#[derive(Default)]
struct PuertoIde {
    puesto: Puesto,
    identificacion: Vec<u8>,
    dma: bool,
    /// Tope puesto tras errores de enlace.
    tope_ultra: Option<u8>,
    sin_dma: bool,
}

pub struct Ide {
    aparato: Aparato,
    canales: [Option<Sff<Puertos>>; 2],
    puertos: [PuertoIde; 4],
    ajuste: Box<dyn Ajuste>,
    sata: bool,
    /// Mientras viva, valen los puertos concedidos.
    _concesion: Option<Box<dyn Concesion>>,
}

impl Ide {
    pub fn nuevo(aparato: Aparato, canales: [Option<Sff<Puertos>>; 2], ajuste: Box<dyn Ajuste>, sata: bool, concesion: Option<Box<dyn Concesion>>) -> Ide {
        Ide { aparato, canales, puertos: Default::default(), ajuste, sata, _concesion: concesion }
    }

    fn canal(&self, puerto: usize) -> Result<&Sff<Puertos>, FalloOrden> {
        self.canales
            .get(puerto / 2)
            .and_then(|c| c.as_ref())
            .ok_or_else(|| FalloOrden::from(Fallo::ausente("el canal")))
    }

    fn fijar_modo(&self, puerto: usize, codigo: u8) -> Result<(), FalloOrden> {
        let r = RegistrosAta { orden: ata::mas::orden::FIJAR_CARACTERISTICA, caracteristicas: u16::from(ata::mas::caracteristica::MODO_TRANSFERENCIA), cuenta: u16::from(codigo), ..RegistrosAta::default() };
        let t = Tarea { r, extendida: false, protocolo: Protocolo::SinDatos, plazo_ms: 5000 };
        self.canal(puerto)?.orden(puerto & 1 != 0, &t, &mut []).map(|_| ())
    }

    /// Elige el modo, programa el chip y se lo dice al aparato.
    fn elegir(&mut self, puerto: usize, notas: &mut Vec<String>) -> Result<(), Fallo> {
        let (c, a) = (puerto / 2, puerto & 1);
        let cfg = Cfg(&self.aparato);
        let admite = self.puertos[puerto].puesto.admite;
        let hay_motor = self.canales[c].as_ref().is_some_and(|s| s.hay_dma());
        if !self.ajuste.programa() {
            // Lo que dejó el firmware: el bit 5 o 6 del estado dice si puede DMA.
            let estado = self.canales[c].as_ref().map_or(0, |s| s.canal.dma_estado());
            self.puertos[puerto].dma = hay_motor && estado & (0x20 << a) != 0 && (admite.ultra.is_some() || admite.palabras.is_some()) && !self.puertos[puerto].sin_dma;
            return Ok(());
        }
        let mut pio = admite.pio.min(self.ajuste.pio_max());
        if !admite.iordy {
            pio = pio.min(2);
        }
        let dma = if !hay_motor || self.puertos[puerto].sin_dma {
            None
        } else {
            let tope = self.ajuste.ultra_max(&cfg, c, a, &self.puertos[puerto].puesto)?;
            let tope = tope.map(|t| t.min(self.puertos[puerto].tope_ultra.unwrap_or(6)));
            match (admite.ultra, tope) {
                (Some(x), Some(t)) => Some(ModoDma::Ultra(x.min(t))),
                _ => admite.palabras.zip(self.ajuste.palabras_max()).map(|(x, t)| ModoDma::Palabras(x.min(t))),
            }
        };
        self.puertos[puerto].puesto.pio = pio;
        self.puertos[puerto].puesto.dma = dma;
        let puestos = [self.puertos[2 * c].puesto, self.puertos[2 * c + 1].puesto];
        self.ajuste.programar(&cfg, &Pedido { canal: c, aparato: a, puestos: &puestos })?;
        if let Err(f) = self.fijar_modo(puerto, 0x08 + pio) {
            notas.push(format!("canal {} aparato {}: no aceptó PIO{}: {}", c, a, pio, f));
        }
        let puesto_dma = match dma {
            Some(m) => match self.fijar_modo(puerto, m.codigo()) {
                Ok(()) => true,
                Err(f) => {
                    notas.push(format!("canal {} aparato {}: no aceptó el modo DMA, queda en PIO: {}", c, a, f));
                    false
                }
            },
            None => false,
        };
        self.puertos[puerto].dma = puesto_dma;
        notas.push(texto(c, a, &self.puertos[puerto].puesto));
        Ok(())
    }

    fn alrededor(&mut self, puerto: usize, antes: bool) -> Result<(), FalloOrden> {
        let puesto = self.puertos[puerto].puesto;
        self.ajuste.alrededor_de_dma(&Cfg(&self.aparato), puerto / 2, puerto & 1, &puesto, antes).map_err(FalloOrden::from)
    }
}

impl Chip for Ide {
    fn puertos(&self) -> usize {
        4
    }

    fn lugar(&self, puerto: usize) -> Lugar {
        Lugar { puerto: (puerto / 2) as u32, objetivo: (puerto & 1) as u32, unidad: 0 }
    }

    fn transporte(&self, _puerto: usize) -> Transporte {
        if self.sata { Transporte::Sata } else { Transporte::Ide }
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        let clase = match self.canales.get(puerto / 2).and_then(|c| c.as_ref()) {
            Some(s) => s.detectar(puerto & 1 != 0)?,
            None => Clase::Nada,
        };
        if clase == Clase::Nada
            && let Some(p) = self.puertos.get_mut(puerto)
        {
            *p = PuertoIde::default();
        }
        Ok(clase)
    }

    fn orden(&mut self, puerto: usize, tarea: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        if tarea.protocolo.dma() {
            self.alrededor(puerto, true)?;
        }
        let r = self.canal(puerto).and_then(|s| s.orden(puerto & 1 != 0, tarea, datos));
        if tarea.protocolo.dma() {
            self.alrededor(puerto, false)?;
        }
        r
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        if dma {
            self.alrededor(puerto, true)?;
        }
        let r = self.canal(puerto).and_then(|s| s.paquete(puerto & 1 != 0, cdb, sentido, datos, dma, plazo_ms));
        if dma {
            self.alrededor(puerto, false)?;
        }
        r
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        let Some(p) = self.puertos.get_mut(puerto) else { return notas };
        p.puesto = Puesto { hay: true, atapi: clase == Clase::Atapi, admite: Admite::de(identificacion), pio: 0, dma: None };
        p.identificacion = identificacion.to_vec();
        if let Err(f) = self.elegir(puerto, &mut notas) {
            self.puertos[puerto].dma = false;
            notas.push(format!("puerto {}: no se pudieron programar los tiempos: {}", puerto, f));
        }
        notas
    }

    fn bajar(&mut self, puerto: usize) -> Option<String> {
        let p = self.puertos.get_mut(puerto)?;
        if !p.dma {
            return None;
        }
        let que = match p.puesto.dma {
            Some(ModoDma::Ultra(n)) if n > 0 => {
                let tope = if n > 2 { 2 } else { n - 1 };
                p.tope_ultra = Some(tope);
                format!("errores de enlace: se baja a UDMA{}", tope)
            }
            _ => {
                p.sin_dma = true;
                String::from("errores de enlace: se deja el DMA")
            }
        };
        let mut notas = Vec::new();
        if let Err(f) = self.elegir(puerto, &mut notas) {
            return Some(format!("{}; y no se pudo programar: {}", que, f));
        }
        Some(que)
    }

    fn usa_dma(&self, puerto: usize) -> bool {
        self.puertos.get(puerto).is_some_and(|p| p.dma)
    }

    fn ausente(&self) -> bool {
        Cfg(&self.aparato).r16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        let canales = |i: usize| if self.canales[i].is_some() { "en uso" } else { "no disponible" };
        format!("{}; primario {}, secundario {}", self.ajuste.nombre(), canales(0), canales(1))
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.ajuste.iniciar(&Cfg(&self.aparato))?;
        Ok(true)
    }
}
