//! Los túneles: llevan PCIe, DisplayPort, USB 3 o tramas entre equipos por los
//! enlaces USB4. Cada uno son dos adaptadores y los caminos que los unen.

pub mod dma;
pub mod dp;
pub mod pcie;
pub mod usb3;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::dominio::{Dominio, Tarea};
use crate::rutas::Camino;
use crate::topologia::Ad;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Pcie,
    Dp,
    Usb3,
    /// Tramas con otro equipo, por los anillos del NHI.
    Equipos,
}

impl Clase {
    pub const fn nombre(self) -> &'static str {
        match self {
            Clase::Pcie => "PCIe",
            Clase::Dp => "DisplayPort",
            Clase::Usb3 => "USB 3",
            Clase::Equipos => "entre equipos",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Estado {
    #[default]
    Apagado,
    /// Puesto, a la espera de que el monitor negocie.
    Esperando,
    Activo,
}

/// Megabits por segundo en cada sentido: hacia el equipo y desde él.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Banda {
    pub arriba: i32,
    pub abajo: i32,
}

impl Banda {
    pub fn sentido(baja: bool, cuanto: i32) -> Banda {
        if baja { Banda { arriba: 0, abajo: cuanto } } else { Banda { arriba: cuanto, abajo: 0 } }
    }

    pub fn en(self, baja: bool) -> i32 {
        if baja { self.abajo } else { self.arriba }
    }
}

impl core::ops::Add for Banda {
    type Output = Banda;

    fn add(self, otra: Banda) -> Banda {
        Banda { arriba: self.arriba.saturating_add(otra.arriba), abajo: self.abajo.saturating_add(otra.abajo) }
    }
}

impl core::ops::Sub for Banda {
    type Output = Banda;

    fn sub(self, otra: Banda) -> Banda {
        Banda { arriba: self.arriba.saturating_sub(otra.arriba), abajo: self.abajo.saturating_sub(otra.abajo) }
    }
}

#[derive(Clone, Debug)]
pub struct Tunel {
    pub clase: Clase,
    /// El de bajada en PCIe y USB 3, la entrada en DisplayPort, el NHI entre
    /// equipos.
    pub origen: Ad,
    pub destino: Ad,
    pub caminos: Vec<Camino>,
    pub estado: Estado,
    /// Lo que había disponible al hacerlo.
    pub maximo: Banda,
    /// Lo que tiene asignado (USB 3 del enrutador del equipo).
    pub asignado: Banda,
    /// La tarjeta gráfica ya pidió su ancho por el modo de reparto.
    pub reparto: bool,
    /// Hasta cuándo se espera al monitor, de `monotonico`.
    pub limite: i64,
}

impl Tunel {
    pub fn nuevo(clase: Clase, origen: Ad, destino: Ad) -> Tunel {
        Tunel {
            clase,
            origen,
            destino,
            caminos: Vec::new(),
            estado: Estado::Apagado,
            maximo: Banda::default(),
            asignado: Banda::default(),
            reparto: false,
            limite: 0,
        }
    }

    pub fn pasa_por(&self, a: Ad) -> bool {
        self.caminos.iter().any(|c| c.pasa_por(a))
    }
}

impl Dominio {
    pub(crate) fn guardar_tunel(&mut self, t: Tunel) -> u32 {
        self.siguiente_tunel = self.siguiente_tunel.wrapping_add(1);
        self.tuneles.insert(self.siguiente_tunel, t);
        self.siguiente_tunel
    }

    /// El túnel de una clase que sale de `origen` o llega a `destino`.
    pub(crate) fn buscar_tunel(&self, clase: Clase, origen: Option<Ad>, destino: Option<Ad>) -> Option<u32> {
        self.tuneles
            .iter()
            .find(|(_, t)| t.clase == clase && (origen == Some(t.origen) || destino == Some(t.destino)))
            .map(|(n, _)| *n)
    }

    pub(crate) fn tunel_invalido(&self, t: &Tunel) -> bool {
        t.caminos.iter().any(|c| self.camino_invalido(c))
    }

    /// Va del lado del equipo hacia afuera.
    pub(crate) fn hacia_abajo(&self, origen: Ad, destino: Ad) -> bool {
        let nivel = |a: Ad| self.topo.ver(a.e).map_or(0, |x| x.profundidad);
        nivel(origen) < nivel(destino)
    }

    /// Búferes de un carril que quedan para túneles con control de flujo, y
    /// cuántos vídeos caben.
    pub(crate) fn creditos_libres(&self, a: Ad) -> (u16, u16) {
        let x = self.topo.ad(a);
        let c = self.topo.ver(a.e).map(|e| e.creditos).unwrap_or_default();
        let total = i32::from(x.creditos) - i32::from(x.creditos_control);
        let usb3 = if self.permitidos.usb3 { i32::from(c.usb3) } else { 0 };
        let pcie = if self.permitidos.pcie { i32::from(c.pcie) } else { 0 };
        let equipos = match c.equipos {
            _ if !self.permitidos.equipos => 0,
            0 => i32::from(dma::CREDITOS) + 1,
            n => i32::from(n.min(dma::CREDITOS)) + 1,
        };
        let por_video = i32::from(c.dp_aux) + i32::from(c.dp_video);
        let videos = if self.permitidos.dp && por_video != 0 { ((total - usb3 - pcie - equipos) / por_video).max(0) } else { 0 };
        let libres = (total - videos * por_video - usb3).max(0);
        (libres as u16, videos as u16)
    }

    /// El adaptador es un carril de un enrutador que dijo cómo repartir sus
    /// búferes.
    pub(crate) fn reparte_creditos(&self, a: Ad) -> bool {
        self.topo.ad(a).es_carril() && self.topo.ver(a.e).is_some_and(|e| e.creditos.repartidos)
    }

    /// Pone en marcha un túnel. Al fallar queda apagado, pero guardado.
    pub(crate) fn encender_tunel(&mut self, id: u32) -> Result<(), Fallo> {
        let mut t = self.tuneles.remove(&id).ok_or_else(|| Fallo::ausente("un túnel que ya se quitó"))?;
        for c in &mut t.caminos {
            self.apagar_camino(c);
        }
        let mut r = self.preparar_tunel(&mut t);
        if r.is_ok() {
            r = self.encender_caminos(&mut t).and_then(|()| self.encender_extremos(&t));
            if r.is_err() {
                self.apagar_tunel(&mut t);
            }
        }
        if r.is_ok() {
            t.estado = if t.clase == Clase::Dp { Estado::Esperando } else { Estado::Activo };
            if t.clase == Clase::Dp {
                t.limite = biblioteca::tiempo::monotonico().saturating_add(dp::PLAZO_MONITOR_NS);
                self.en_ms(0, Tarea::Dprx { tunel: id });
            }
        }
        let que = self.describir_tunel(&t);
        self.tuneles.insert(id, t);
        match r {
            Ok(()) => {
                self.anotar(format!("túnel {} encendido", que));
                Ok(())
            }
            Err(f) => Err(f.en(&format!("al encender el túnel {}", que))),
        }
    }

    fn encender_caminos(&mut self, t: &mut Tunel) -> Result<(), Fallo> {
        for c in &mut t.caminos {
            self.encender_camino(c)?;
        }
        Ok(())
    }

    fn preparar_tunel(&mut self, t: &mut Tunel) -> Result<(), Fallo> {
        match t.clase {
            Clase::Dp => self.dp_preparar(t),
            Clase::Usb3 if self.topo.ruta(t.origen.e) == 0 => {
                t.asignado = self.usb3_asignar(t.origen, t.asignado)?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn encender_extremos(&mut self, t: &Tunel) -> Result<(), Fallo> {
        match t.clase {
            Clase::Pcie => self.pcie_extremos(t, true),
            Clase::Dp => self.dp_extremos(t, true),
            Clase::Usb3 => self.usb3_extremos(t, true),
            Clase::Equipos => Ok(()),
        }
    }

    /// Apaga los extremos y los caminos. Sigue aunque falle: puede faltar la
    /// mitad del túnel.
    fn apagar_tunel(&mut self, t: &mut Tunel) {
        let r = match t.clase {
            Clase::Pcie => self.pcie_extremos(t, false),
            Clase::Dp => self.dp_extremos(t, false),
            Clase::Usb3 => self.usb3_extremos(t, false),
            Clase::Equipos => Ok(()),
        };
        if let Err(f) = r {
            if f.causa != Causa::Ausente {
                self.avisar(format!("al apagar el túnel {}: {}", self.describir_tunel(t), f));
            }
        }
        for c in &mut t.caminos {
            self.apagar_camino(c);
        }
        if t.clase == Clase::Dp {
            self.dp_terminar(t);
        }
        t.estado = Estado::Apagado;
    }

    /// Apaga un túnel y suelta todo lo que tenía. No reparte lo que deja libre.
    pub(crate) fn deshacer_tunel(&mut self, id: u32) -> Option<Tunel> {
        self.quitar_tareas(|t| *t == Tarea::Dprx { tunel: id });
        let mut t = self.tuneles.remove(&id)?;
        self.apagar_tunel(&mut t);
        self.descartar_tunel(&mut t);
        self.anotar(format!("túnel {} apagado", self.describir_tunel(&t)));
        Some(t)
    }

    /// Suelta los números de salto y los búferes de un túnel ya apagado.
    pub(crate) fn descartar_tunel(&mut self, t: &mut Tunel) {
        if t.clase == Clase::Equipos {
            self.dma_devolver(t);
        }
        for c in &mut t.caminos {
            self.soltar_camino(c);
        }
    }

    /// Apaga del todo uno que se descubrió y no se quiere conservar.
    pub(crate) fn desechar_tunel(&mut self, mut t: Tunel) {
        self.apagar_tunel(&mut t);
        self.descartar_tunel(&mut t);
    }

    /// Descubre los túneles que ya están puestos, desde los adaptadores de donde
    /// salen. Con `apartar` se quedan con sus números de salto.
    pub(crate) fn descubrir_tuneles(&mut self, apartar: bool) -> Vec<Tunel> {
        use crate::registros::tipo;
        let mut lista = Vec::new();
        let Some(raiz) = self.topo.raiz else { return lista };
        for e in self.topo.rama(raiz) {
            for a in self.topo.puertos(e) {
                let x = self.topo.ad(a);
                if x.deshabilitado || x.cap_protocolo == 0 {
                    continue;
                }
                let r = match x.tipo {
                    tipo::DP_ENTRADA => self.dp_descubrir(a, apartar),
                    tipo::PCIE_ABAJO => self.pcie_descubrir(a, apartar),
                    tipo::USB3_ABAJO => self.usb3_descubrir(a, apartar),
                    _ => continue,
                };
                match r {
                    Ok(Some(t)) => lista.push(t),
                    Ok(None) => {}
                    Err(f) => self.anotar(format!("un túnel a medias en el adaptador {} del enrutador {} se apagó: {}", a.p, e, f)),
                }
            }
        }
        lista
    }

    /// Lo común al descubrir uno de dos sentidos: el camino de ida desde
    /// `origen`, y el de vuelta desde donde termina.
    pub(crate) fn descubrir_ida_y_vuelta(
        &mut self,
        origen: Ad,
        numero: u16,
        apartar: bool,
        nombres: [&'static str; 2],
        tunel: &mut Tunel,
    ) -> Result<(), Fallo> {
        let ida = self.descubrir_camino(origen, numero, apartar, nombres[0])?;
        let destino = ida.saltos.last().map_or(origen, |s| s.salida);
        tunel.destino = destino;
        tunel.caminos.push(ida);
        let vuelta = self.origen_de_camino(destino, origen, numero)?;
        let vuelta = self.descubrir_camino(destino, vuelta, apartar, nombres[1])?;
        tunel.caminos.push(vuelta);
        Ok(())
    }

    pub(crate) fn describir_tunel(&self, t: &Tunel) -> String {
        format!(
            "{} de {:x}:{} a {:x}:{}",
            t.clase.nombre(),
            self.topo.ruta(t.origen.e),
            t.origen.p,
            self.topo.ruta(t.destino.e),
            t.destino.p
        )
    }
}
