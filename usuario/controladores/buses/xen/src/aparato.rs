//! Lo que recibe el controlador de un aparato de Xen.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Memoria;
use biblioteca::sinc::Mutex;
use controlador::buses::xen::AparatoXen;
use controlador::pci::dma::Fijada;
use controlador::{Avisos, Causa, Fallo};
use nv::interfaz::mapeo;

use biblioteca as nv;

use crate::{Nucleo, Vigia};

pub const PAGINA: usize = 4096;
/// Páginas que se conceden de una vez.
const MAX_PAGINAS: usize = 1024;

struct Concesion {
    referencias: Vec<u32>,
    fijada: Fijada,
}

pub struct Aparato {
    nucleo: Arc<Mutex<Nucleo>>,
    /// `tipo/número`, que también marca sus vigilancias.
    lugar: String,
    tipo: String,
    dorso: u16,
    ruta: String,
    ruta_dorso: String,
    puertos: Vec<u32>,
    concesiones: Vec<Concesion>,
    vigilando: bool,
}

impl Aparato {
    pub fn nuevo(nucleo: &Arc<Mutex<Nucleo>>, tipo: &str, numero: &str) -> Result<Aparato, Fallo> {
        let ruta = format!("device/{}/{}", tipo, numero);
        let mut n = nucleo.tomar();
        let falta = |c: &str| Fallo::protocolo(format!("el aparato de Xen {} no tiene «{}»", ruta, c));
        let ruta_dorso = n.almacen.leer(&format!("{}/backend", ruta))?.ok_or_else(|| falta("backend"))?;
        let dorso = n.almacen.leer(&format!("{}/backend-id", ruta))?.and_then(|v| v.parse().ok());
        let dorso = dorso.ok_or_else(|| falta("backend-id"))?;
        drop(n);
        Ok(Aparato {
            nucleo: nucleo.clone(),
            lugar: format!("{}/{}", tipo, numero),
            tipo: String::from(tipo),
            dorso,
            ruta,
            ruta_dorso,
            puertos: Vec::new(),
            concesiones: Vec::new(),
            vigilando: false,
        })
    }

    fn clave_de(&self, base: &str, clave: &str) -> Result<Option<String>, Fallo> {
        // Solo dentro de lo propio.
        if clave.starts_with('/') || clave.split('/').any(|p| p == "..") {
            return Err(Fallo::nuevo(Causa::Argumento, "una clave de XenStore fuera del aparato"));
        }
        let mut n = self.nucleo.tomar();
        let r = n.almacen.leer(&format!("{}/{}", base, clave));
        n.despertar();
        r
    }
}

impl AparatoXen for Aparato {
    fn tipo(&self) -> String {
        self.tipo.clone()
    }

    fn dorso(&self) -> u16 {
        self.dorso
    }

    fn leer(&self, clave: &str) -> Result<Option<String>, Fallo> {
        self.clave_de(&self.ruta, clave)
    }

    fn leer_dorso(&self, clave: &str) -> Result<Option<String>, Fallo> {
        self.clave_de(&self.ruta_dorso, clave)
    }

    fn escribir(&self, pares: &[(&str, &str)]) -> Result<(), Fallo> {
        if pares.iter().any(|(c, _)| c.starts_with('/') || c.split('/').any(|p| p == "..")) {
            return Err(Fallo::nuevo(Causa::Argumento, "una clave de XenStore fuera del aparato"));
        }
        let pares: Vec<(String, &str)> = pares.iter().map(|(c, v)| (format!("{}/{}", self.ruta, c), *v)).collect();
        let mut n = self.nucleo.tomar();
        let r = n.almacen.escribir(&pares);
        n.despertar();
        r
    }

    fn vigilar(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let copia = avisos.duplicar()?;
        let ruta = format!("{}/state", self.ruta_dorso);
        let mut n = self.nucleo.tomar();
        n.vigias.retain(|v| v.lugar != self.lugar);
        if !self.vigilando {
            n.almacen.vigilar(&ruta, &self.lugar)?;
            self.vigilando = true;
        }
        n.vigias.push(Vigia { lugar: self.lugar.clone(), ruta, avisos: copia, aviso });
        n.despertar();
        Ok(())
    }

    fn conceder(&mut self, memoria: &Memoria, largo: usize, solo_lectura: bool) -> Result<Vec<u32>, Fallo> {
        if largo == 0 || largo.div_ceil(PAGINA) > MAX_PAGINAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una concesión de Xen de {} bytes", largo)));
        }
        let permisos = if solo_lectura { mapeo::LEER } else { mapeo::LEER | mapeo::ESCRIBIR };
        let mut n = self.nucleo.tomar();
        let fijada = n.dma.fijar(memoria, 0, largo, permisos)?;
        let mut referencias = Vec::new();
        for t in fijada.tramos() {
            for i in 0..(t.largo / PAGINA) as u64 {
                match n.permisos.conceder(self.dorso, t.bus / PAGINA as u64 + i, solo_lectura) {
                    Ok(r) => referencias.push(r),
                    Err(f) => {
                        for &r in &referencias {
                            n.permisos.revocar(r);
                        }
                        return Err(f);
                    }
                }
            }
        }
        self.concesiones.push(Concesion { referencias: referencias.clone(), fijada });
        Ok(referencias)
    }

    fn revocar(&mut self, referencias: &[u32]) -> Result<(), Fallo> {
        let mut n = self.nucleo.tomar();
        let mut en_uso = 0;
        for c in &mut self.concesiones {
            c.referencias.retain(|&r| {
                if !referencias.contains(&r) {
                    return true;
                }
                let retirada = n.permisos.revocar(r);
                en_uso += usize::from(!retirada);
                !retirada
            });
        }
        // La memoria se suelta cuando ninguna de sus páginas sigue concedida.
        self.concesiones.retain(|c| !c.referencias.is_empty());
        if en_uso != 0 {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el dorso de Xen todavía usa {} páginas", en_uso)));
        }
        Ok(())
    }

    fn abrir_puerto(&mut self, avisos: &Avisos, aviso: u32) -> Result<u32, Fallo> {
        let copia = avisos.duplicar()?;
        let puerto = self.nucleo.tomar().abrir_puerto(self.dorso, copia, aviso)?;
        self.puertos.push(puerto);
        Ok(puerto)
    }

    fn notificar(&self, puerto: u32) -> Result<(), Fallo> {
        if !self.puertos.contains(&puerto) {
            return Err(Fallo::nuevo(Causa::Argumento, "ese puerto de Xen no es de este aparato"));
        }
        nv::anfitrion::xen_notificar(puerto).map_err(|e| Fallo::sistema("Anfitrion (avisar al dorso)", e))
    }

    fn cerrar_puerto(&mut self, puerto: u32) -> Result<(), Fallo> {
        let i = self.puertos.iter().position(|&p| p == puerto);
        let i = i.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese puerto de Xen no es de este aparato"))?;
        self.puertos.swap_remove(i);
        self.nucleo.tomar().cerrar_puerto(puerto)
    }

    fn retirado(&self) -> bool {
        self.nucleo.tomar().retirados.contains(&self.lugar)
    }
}

impl Drop for Aparato {
    fn drop(&mut self) {
        let mut n = self.nucleo.tomar();
        if self.vigilando {
            n.vigias.retain(|v| v.lugar != self.lugar);
            if let Err(f) = n.almacen.dejar_de_vigilar(&format!("{}/state", self.ruta_dorso), &self.lugar) {
                nv::eprintln!("xen: no se dejó de vigilar {}: {}", self.lugar, f);
            }
        }
        for puerto in core::mem::take(&mut self.puertos) {
            if let Err(f) = n.cerrar_puerto(puerto) {
                nv::eprintln!("xen: {}", f);
            }
        }
        for c in core::mem::take(&mut self.concesiones) {
            let mut libre = true;
            for &r in &c.referencias {
                libre &= n.permisos.revocar(r);
            }
            if !libre {
                // El dorso todavía puede usarla: no se devuelve.
                core::mem::forget(c.fijada);
            }
        }
    }
}
