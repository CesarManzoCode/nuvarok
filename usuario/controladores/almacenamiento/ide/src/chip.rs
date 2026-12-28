//! Cada canal de un controlador IDE como un `Chip` de dos puertos (los aparatos
//! 0 y 1). Los dos canales trabajan a la vez, cada uno en su hilo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::sinc::Mutex;
use controlador::buses::concesion::Concesion;
use controlador::familias::almacenamiento::{FalloOrden, Lugar, RegistrosAta, Sentido, Transporte};
use controlador::{Con, Fallo};
use disco_ata::sff::{Canal, Puertos, Sff};
use disco_ata::{Chip, Clase, Corte, Final, Protocolo, Tarea};

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto, texto};
use crate::tiempos::{Admite, ModoDma};

#[derive(Default)]
struct PuertoIde {
    puesto: Puesto,
    identificacion: Vec<u8>,
    dma: bool,
    /// Tope puesto tras errores de enlace.
    tope_ultra: Option<u8>,
    sin_dma: bool,
}

/// Lo que es de los dos canales.
struct Comun {
    aparato: Aparato,
    /// Los tiempos de los dos están en los mismos registros de configuración.
    ajuste: Mutex<Box<dyn Ajuste>>,
    sata: bool,
    /// Mientras viva, valen los puertos concedidos.
    _concesion: Mutex<Option<Box<dyn Concesion>>>,
}

/// Un canal con sus dos lugares.
pub struct Ide {
    canal: usize,
    sff: Sff<Puertos>,
    puertos: [PuertoIde; 2],
    /// El que vuelve a programar lo común al despertar.
    primero: bool,
    comun: Arc<Comun>,
}

impl Ide {
    /// Un chip por cada canal que se puede usar.
    pub fn canales(aparato: Aparato, canales: [Option<Sff<Puertos>>; 2], ajuste: Box<dyn Ajuste>, sata: bool, concesion: Option<Box<dyn Concesion>>) -> Vec<Ide> {
        let comun = Arc::new(Comun { aparato, ajuste: Mutex::new(ajuste), sata, _concesion: Mutex::new(concesion) });
        let mut v: Vec<Ide> = Vec::new();
        for (canal, sff) in canales.into_iter().enumerate() {
            if let Some(sff) = sff {
                v.push(Ide { canal, sff, puertos: Default::default(), primero: v.is_empty(), comun: Arc::clone(&comun) });
            }
        }
        v
    }

    pub fn canal(&self) -> usize {
        self.canal
    }

    fn fijar_modo(&self, puerto: usize, codigo: u8) -> Result<(), FalloOrden> {
        let r = RegistrosAta { orden: ata::mas::orden::FIJAR_CARACTERISTICA, caracteristicas: u16::from(ata::mas::caracteristica::MODO_TRANSFERENCIA), cuenta: u16::from(codigo), ..RegistrosAta::default() };
        let t = Tarea { r, extendida: false, protocolo: Protocolo::SinDatos, plazo_ms: 5000 };
        self.sff.orden(puerto & 1 != 0, &t, &mut []).map(|_| ())
    }

    /// Elige el modo, programa el chip y se lo dice al aparato.
    fn elegir(&mut self, a: usize, notas: &mut Vec<String>) -> Result<(), Fallo> {
        let c = self.canal;
        let comun = Arc::clone(&self.comun);
        let cfg = Cfg(&comun.aparato);
        let mut ajuste = comun.ajuste.tomar();
        let admite = self.puertos[a].puesto.admite;
        let hay_motor = self.sff.hay_dma();
        if !ajuste.programa() {
            // Lo que dejó el firmware: el bit 5 o 6 del estado dice si puede DMA.
            let estado = self.sff.canal.dma_estado();
            self.puertos[a].dma = hay_motor && estado & (0x20 << a) != 0 && (admite.ultra.is_some() || admite.palabras.is_some()) && !self.puertos[a].sin_dma;
            return Ok(());
        }
        let mut pio = admite.pio.min(ajuste.pio_max());
        if !admite.iordy {
            pio = pio.min(2);
        }
        let dma = if !hay_motor || self.puertos[a].sin_dma {
            None
        } else {
            let tope = ajuste.ultra_max(&cfg, c, a, &self.puertos[a].puesto)?;
            let tope = tope.map(|t| t.min(self.puertos[a].tope_ultra.unwrap_or(6)));
            match (admite.ultra, tope) {
                (Some(x), Some(t)) => Some(ModoDma::Ultra(x.min(t))),
                _ => admite.palabras.zip(ajuste.palabras_max()).map(|(x, t)| ModoDma::Palabras(x.min(t))),
            }
        };
        self.puertos[a].puesto.pio = pio;
        self.puertos[a].puesto.dma = dma;
        let puestos = [self.puertos[0].puesto, self.puertos[1].puesto];
        ajuste.programar(&cfg, &Pedido { canal: c, aparato: a, puestos: &puestos })?;
        // Hablarle al aparato no usa lo común: el otro canal puede seguir.
        drop(ajuste);
        if let Err(f) = self.fijar_modo(a, 0x08 + pio) {
            notas.push(format!("canal {} aparato {}: no aceptó PIO{}: {}", c, a, pio, f));
        }
        let puesto_dma = match dma {
            Some(m) => match self.fijar_modo(a, m.codigo()) {
                Ok(()) => true,
                Err(f) => {
                    notas.push(format!("canal {} aparato {}: no aceptó el modo DMA, queda en PIO: {}", c, a, f));
                    false
                }
            },
            None => false,
        };
        self.puertos[a].dma = puesto_dma;
        notas.push(texto(c, a, &self.puertos[a].puesto));
        Ok(())
    }

    fn alrededor(&mut self, puerto: usize, antes: bool) -> Result<(), FalloOrden> {
        let puesto = self.puertos[puerto & 1].puesto;
        let mut ajuste = self.comun.ajuste.tomar();
        ajuste.alrededor_de_dma(&Cfg(&self.comun.aparato), self.canal, puerto & 1, &puesto, antes).map_err(FalloOrden::from)
    }
}

impl Chip for Ide {
    fn puertos(&self) -> usize {
        2
    }

    fn lugar(&self, puerto: usize) -> Lugar {
        Lugar { puerto: self.canal as u32, objetivo: (puerto & 1) as u32, unidad: 0 }
    }

    fn transporte(&self, _puerto: usize) -> Transporte {
        if self.comun.sata { Transporte::Sata } else { Transporte::Ide }
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        let clase = self.sff.detectar(puerto & 1 != 0)?;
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
        let r = self.sff.orden(puerto & 1 != 0, tarea, datos);
        if tarea.protocolo.dma() {
            self.alrededor(puerto, false)?;
        }
        r
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        if dma {
            self.alrededor(puerto, true)?;
        }
        let r = self.sff.paquete(puerto & 1 != 0, cdb, sentido, datos, dma, plazo_ms);
        if dma {
            self.alrededor(puerto, false)?;
        }
        r
    }

    fn corte(&self) -> Option<Corte> {
        Some(self.sff.corte.clone())
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        let Some(p) = self.puertos.get_mut(puerto) else { return notas };
        p.puesto = Puesto { hay: true, atapi: clase == Clase::Atapi, admite: Admite::de(identificacion), pio: 0, dma: None };
        p.identificacion = identificacion.to_vec();
        if let Err(f) = self.elegir(puerto, &mut notas) {
            self.puertos[puerto & 1].dma = false;
            notas.push(format!("canal {} aparato {}: no se pudieron programar los tiempos: {}", self.canal, puerto, f));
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
        Cfg(&self.comun.aparato).r16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        format!("{}, canal {}", self.comun.ajuste.tomar().nombre(), if self.canal == 0 { "primario" } else { "secundario" })
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        if self.primero {
            self.comun.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
            self.comun.ajuste.tomar().iniciar(&Cfg(&self.comun.aparato))?;
        }
        Ok(true)
    }
}
