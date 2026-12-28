//! Aparatos que se conectan y se quitan en marcha.
//!
//! Se mira cada puerto de vez en cuando (`vigilar`): si perdió el enlace, si
//! apareció uno donde no había nada, o si el aparato se reinició solo
//! (`SERR.DIAG.X`: pudo ser otro, enchufado entre dos miradas). Ninguna espera
//! larga se hace aquí: a un disco que arranca se le vuelve a preguntar en la
//! mirada siguiente, y los demás puertos siguen trabajando.
//!
//! El mismo disco que vuelve antes de `ESPERA_VUELTA` sigue siendo la misma
//! unidad. Detrás de un multiplicador se vigila el multiplicador entero.

use super::*;

/// Miradas seguidas sin enlace para dar por ido a un aparato.
const MIRADAS_SIN_ENLACE: u8 = 2;
/// Cuánto se guarda el lugar de un aparato que perdió el enlace.
const ESPERA_VUELTA: Duracion = Duracion::desde_s(10);
/// Cuánto puede tardar en salir de ocupado uno recién enchufado.
const ESPERA_LISTO: Duracion = Duracion::desde_s(30);
const ESPERA_ENLACE: Duracion = Duracion::desde_s(2);
/// `SERR.DIAG.X`: llegó un COMINIT.
const SERR_REINICIO: u32 = 1 << 26;

/// Lo que se recuerda de un puerto entre dos miradas.
pub(super) struct Vigilado {
    numero: u32,
    sin_enlace: u8,
    /// Desde cuándo falta el aparato que había.
    falta: Option<Instante>,
    /// Lo que se acaba de enchufar, hasta que salga de ocupado.
    llega: Option<(PuertoSata, Instante)>,
    /// Ya se le dio otra oportunidad a uno que no se pudo identificar.
    reintentado: bool,
}

impl Vigilado {
    pub(super) fn nuevo(numero: u32) -> Vigilado {
        Vigilado { numero, sin_enlace: 0, falta: None, llega: None, reintentado: false }
    }
}

/// Algo que le pasó a una unidad ya anunciada (`PuertoSata::unidad`). Las nuevas
/// quedan en `Controlador::puertos` con la unidad en 0.
pub enum Suceso {
    Cayo(u32),
    Volvio(u32),
    SeFue(u32, String),
}

impl Controlador {
    /// Hay algo a medio llegar o a medio irse: conviene mirar seguido.
    pub fn en_transito(&self) -> bool {
        self.vigilados.iter().any(|v| v.llega.is_some() || v.falta.is_some())
    }

    pub fn aparato(&self) -> &Aparato {
        &self.comp.aparato
    }

    pub fn responde(&self) -> bool {
        self.comp.mmio.leer(reg::CAP) != u32::MAX
    }

    pub fn vigilar(&mut self) -> Vec<Suceso> {
        // Lo que los puertos avisaron sin que hubiera una orden esperando: si no
        // se atiende, una línea compartida queda pedida.
        if self.comp.mmio.leer(reg::IS) != 0 {
            self.comp.atender_is();
            self.comp.esperar_aviso();
        }
        let mut sucesos = Vec::new();
        let mut vigilados = core::mem::take(&mut self.vigilados);
        let cedidos = self.cedidos.clone();
        for v in vigilados.iter_mut().filter(|v| !cedidos.contains(&v.numero)) {
            self.mirar(v, &mut sucesos);
        }
        self.vigilados = vigilados;
        sucesos
    }

    fn mirar(&mut self, v: &mut Vigilado, sucesos: &mut Vec<Suceso>) {
        let comp = self.comp.clone();
        let leer = |r: usize| comp.mmio.leer(reg::PUERTO0 + reg::PUERTO_PASO * v.numero as usize + r);
        let ssts = leer(preg::SSTS);
        // Un enlace dormido (parcial, slumber o DevSleep) también es un enlace.
        let hay = ssts & 0xF == 3 || matches!(ssts >> 8 & 0xF, 2 | 6 | 8);
        let libre = leer(preg::TFD) & (TFD_BSY | TFD_DRQ) == 0;

        if let Some((p, desde)) = v.llega.take() {
            let limite = if hay { ESPERA_LISTO } else { ESPERA_ENLACE };
            if hay && libre {
                self.recibir(p);
            } else if desde.transcurrido() < limite {
                v.llega = Some((p, desde));
            } else if hay {
                let mut p = p;
                p.tipo = tipo_disco::ATA;
                p.caido = true;
                v.reintentado = true;
                p.fallo_completo(format!("el aparato recién conectado no sale de ocupado: {}", p.detalle_registros()));
                self.puertos.push(p);
            }
            return;
        }
        let Some(i) = self.puertos.iter().position(|p| p.numero == v.numero) else {
            if hay {
                self.notas.push(format!("puerto {}: se conectó un aparato", v.numero));
                v.llega = Some(Self::reiniciar_puerto(&comp, v.numero, comp.cap & cap::SSS != 0));
            }
            return;
        };
        if !hay {
            v.sin_enlace = v.sin_enlace.saturating_add(1);
            match &v.falta {
                None if v.sin_enlace >= MIRADAS_SIN_ENLACE => {
                    v.falta = Some(Instante::ahora());
                    for p in self.puertos.iter_mut().filter(|p| p.numero == v.numero) {
                        p.caido = true;
                        p.anotar(format!("perdió el enlace (SSTS={:#010x})", ssts));
                        sucesos.push(Suceso::Cayo(p.unidad));
                    }
                }
                Some(desde) if desde.transcurrido() >= ESPERA_VUELTA => {
                    v.falta = None;
                    v.reintentado = false;
                    self.quitar(v.numero, "se desconectó", sucesos);
                }
                _ => {}
            }
            return;
        }
        v.sin_enlace = 0;
        let p = &mut self.puertos[i];
        if v.falta.is_none() && leer(preg::SERR) & SERR_REINICIO == 0 {
            let sin_identificar = p.pmp.is_none() && p.caido && p.id.is_none() && p.atapi.is_none();
            if sin_identificar && !v.reintentado {
                v.reintentado = true;
                self.quitar(v.numero, "no se pudo identificar: se vuelve a intentar", sucesos);
            }
            return;
        }
        if p.pmp.is_some() || p.motor.is_none() {
            // Se vuelve a reconocer todo en la próxima mirada.
            v.falta = None;
            self.quitar(v.numero, "el puerto se reinició", sucesos);
            return;
        }
        if !libre && v.falta.get_or_insert_with(Instante::ahora).transcurrido() < ESPERA_LISTO {
            return;
        }
        v.falta = None;
        let paquete = |p: &PuertoSata| p.atapi.as_ref().map(|a| (a.modelo.clone(), a.serie.clone()));
        let antes = paquete(p);
        match Self::reanudar_puerto(p, false) {
            Ok(_) if paquete(p) == antes => sucesos.push(Suceso::Volvio(p.unidad)),
            Ok(_) => self.quitar(v.numero, "en su lugar hay otro aparato", sucesos),
            Err(f) => self.quitar(v.numero, &format!("no volvió: {}", f), sucesos),
        }
    }

    /// Un aparato recién enchufado que ya contesta.
    fn recibir(&mut self, p: PuertoSata) {
        if let Hallazgo::Puerto(p) = Self::preparar_puerto(p, Instante::ahora()) {
            multiplicador::abrir(p, &mut self.puertos, &mut self.notas);
        }
    }

    fn quitar(&mut self, numero: u32, motivo: &str, sucesos: &mut Vec<Suceso>) {
        self.notas.push(format!("puerto {}: {}", numero, motivo));
        let (idos, quedan) = core::mem::take(&mut self.puertos).into_iter().partition(|p: &PuertoSata| p.numero == numero);
        self.puertos = quedan;
        for mut p in idos {
            p.apagar();
            sucesos.push(Suceso::SeFue(p.unidad, String::from(motivo)));
        }
    }
}

impl PuertoSata {
    /// Deja el puerto quieto para soltar su memoria.
    fn apagar(&mut self) {
        self.wr(preg::IE, 0);
        if !self.detener(true)
            && let Some(m) = self.motor.take()
        {
            // El controlador todavía podría escribir en ella: no se devuelve.
            eprintln!("{}: el puerto no se detuvo; su memoria de DMA queda reservada", self.nombre());
            core::mem::forget(m);
        }
        self.comp.mmio.modificar(self.base() + preg::CMD, cmd::PMA | cmd::ATAPI, 0);
    }
}

/// Deja quieto al controlador antes de que se suelten su memoria y su aparato.
impl Drop for Controlador {
    fn drop(&mut self) {
        if !self.responde() {
            return;
        }
        self.comp.mmio.modificar(reg::GHC, ghc::IE, 0);
        for p in &mut self.puertos {
            p.apagar();
        }
        if let Err(e) = self.comp.aparato.bus_maestro(false) {
            eprintln!("{}: AparatoBusMaestro(false): {} ({:?})", self.comp.nombre, e.nombre(), e);
        }
    }
}
