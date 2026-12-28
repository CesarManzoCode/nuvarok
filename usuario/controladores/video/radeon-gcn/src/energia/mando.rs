//! Lo que quien usa la máquina le fija a la gráfica: el ventilador, el tope de
//! consumo y los topes de reloj. Topes de reloj y consumo solo donde el SMC o
//! el SMU reparten; pedirlos enciende ese reparto. Nada pasa de lo que declara
//! el BIOS de video: lo de fuera se rechaza. Al dormir se olvidan y el servicio
//! los vuelve a poner; en un reinicio de la gráfica se reponen solos.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::{Reloj, Ventilacion};
use controlador::{Causa, Fallo};

use super::vi::Variante;
use super::{Clase, Energia, Gobierno, PASADAS_DE_OCIO, Reparto, TEMPERATURA_MAX, temperatura};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// Los relojes de un dominio, de menor a mayor, en decenas de kHz. La memoria
/// tiene solo dos estados: el bajo y el alto.
fn en_mhz(khz10: &[u32]) -> Vec<u32> {
    khz10.iter().map(|k| k / 100).collect()
}

fn extremos(mhz: &[u32]) -> Result<(u32, u32), Fallo> {
    match (mhz.iter().min(), mhz.iter().max()) {
        (Some(&a), Some(&b)) if a > 0 => Ok((a, b)),
        _ => Err(Fallo::protocolo("el BIOS de video no da relojes creíbles para ese dominio")),
    }
}

impl Energia {
    pub fn fijar_ventilador(&mut self, como: &Ventilacion, mmio: &Mmio) -> Result<(), Fallo> {
        let t = temperatura(mmio, self.chip);
        let limite = i32::from(self.tablas.limites.temperatura_max.unwrap_or(TEMPERATURA_MAX)) * 1000;
        let caliente = self.caliente || t.is_some_and(|t| t >= limite);
        let Some(v) = self.ventilador.as_mut() else {
            if *como == Ventilacion::Automatica {
                return Ok(());
            }
            let motivo = if self.chip.integrada() {
                "es una gráfica integrada y su ventilador es el de la placa"
            } else if self.tablas.sin_ventilador {
                "PowerPlay declara que no tiene ventilador"
            } else {
                "falló antes y quedó el del chip"
            };
            return Err(Fallo::no_soportado(&format!("gobernar el ventilador: {motivo}")));
        };
        v.fijar(como, &self.mmio, t, caliente)
    }

    /// La clase de reparto que hay, o por qué no hay ninguno.
    fn clase(&self, que: &str) -> Result<Clase, Fallo> {
        match &self.gobierno {
            Gobierno::Smc { clase, .. } => Ok(*clase),
            Gobierno::Bios(_) => Err(Fallo::no_soportado(&format!("{que}: los relojes van por las órdenes del BIOS, sin SMC"))),
            Gobierno::Ninguno(motivo) => Err(Fallo::nuevo(Causa::NoSoportado, format!("{que}: {motivo}"))),
        }
    }

    /// El tope de vatios de la placa, que es también lo más que se le deja.
    fn potencia_de_fabrica(&self, ordenes: &Ordenes) -> Result<u16, Fallo> {
        let que = "el límite de consumo";
        let pplib = || -> Result<u16, Fallo> {
            let p = super::pplib::leer(ordenes.atom())?.potencia;
            Ok(p.ok_or_else(|| Fallo::no_soportado("una placa sin tabla de PowerTune"))?.maximo_w)
        };
        let vi = |familia| -> Result<u16, Fallo> { Ok(super::vi::bios::leer(ordenes.atom(), familia)?.potencia.tope_w) };
        let vatios = match self.clase(que)? {
            Clase::Ci | Clase::Vi(Variante::Topaz { .. }) => pplib()?,
            Clase::Vi(Variante::Tonga) => vi(super::vi::bios::Familia::Tonga)?,
            Clase::Vi(Variante::Fiji) => vi(super::vi::bios::Familia::Fiji)?,
            Clase::Vi(Variante::Polaris { sin_topes: true, .. }) => {
                return Err(Fallo::no_soportado("el límite de consumo: esta placa no admite topes por el SMC"));
            }
            Clase::Vi(Variante::Polaris { .. }) => vi(super::vi::bios::Familia::Polaris)?,
            Clase::Si => {
                return Err(Fallo::no_soportado("el límite de consumo en Southern Islands: la contención del SMC no está escrita"));
            }
            Clase::Kv | Clase::Smu8 => {
                return Err(Fallo::no_soportado("el límite de consumo de una integrada: lo lleva el firmware de la máquina"));
            }
        };
        if vatios == 0 {
            return Err(Fallo::no_soportado("el límite de consumo: la placa no declara su tope"));
        }
        Ok(vatios)
    }

    /// El puesto y el de fábrica, en W.
    pub fn limite_potencia(&self, ordenes: &Ordenes) -> Result<(u32, u32), Fallo> {
        let fabrica = u32::from(self.potencia_de_fabrica(ordenes)?);
        Ok((self.limite.map_or(fabrica, u32::from), fabrica))
    }

    pub fn fijar_limite_potencia(
        &mut self,
        vatios: u32,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        ocupada: bool,
    ) -> Result<(), Fallo> {
        let fabrica = self.potencia_de_fabrica(ordenes)?;
        let Some(w) = u16::try_from(vatios).ok().filter(|&w| (1..=fabrica).contains(&w)) else {
            let texto = format!("límite de consumo de {vatios} W: la placa admite de 1 a {fabrica} W");
            return Err(Fallo::nuevo(Causa::Argumento, texto));
        };
        self.repartir(mmio, ordenes, ocupada)?;
        let Gobierno::Smc { activo: Some(r), .. } = &self.gobierno else {
            return Err(Fallo::protocolo("el reparto del SMC no quedó encendido"));
        };
        r.fijar_potencia(mmio, w)?;
        self.limite = Some(w);
        Ok(())
    }

    /// Enciende el reparto si no lo está: sin él no hay topes que valgan.
    fn repartir(&mut self, mmio: &Mmio, ordenes: &mut Ordenes, ocupada: bool) -> Result<(), Fallo> {
        if matches!(self.gobierno, Gobierno::Smc { activo: Some(_), .. }) {
            return Ok(());
        }
        let pedido = self.pedido;
        self.pedido = true;
        self.ocio = PASADAS_DE_OCIO;
        let hecho = self.aplicar(mmio, ordenes, ocupada);
        if hecho.is_err() {
            self.pedido = pedido;
        }
        hecho
    }

    /// Los relojes de cada nivel según el BIOS de video, sin tocar nada.
    fn escalones(&self, reloj: Reloj, ordenes: &Ordenes) -> Result<Vec<u32>, Fallo> {
        let clase = self.clase("poner topes a los relojes")?;
        let atom = ordenes.atom();
        let arranque = || super::voltajes::arranque(atom);
        // El estado bajo (el primer nivel desde el arranque) y el alto.
        let dos = |todos: Vec<u32>, desde: u32| -> Vec<u32> {
            let bajo = todos.iter().find(|&&k| k >= desde).or_else(|| todos.first()).copied();
            bajo.into_iter().chain(todos.last().copied()).collect()
        };
        let motor = reloj == Reloj::Graficos;
        let de_vi = |familia| -> Result<Vec<u32>, Fallo> {
            let p = super::vi::bios::leer(atom, familia)?;
            Ok(if motor {
                p.motor.iter().map(|m| m.khz10).collect()
            } else {
                dos(p.memoria.iter().map(|m| m.khz10).collect(), p.arranque.memoria_khz10)
            })
        };
        match clase {
            Clase::Ci | Clase::Vi(Variante::Topaz { .. }) => {
                let t = super::pplib::leer(atom)?;
                let mut lista: Vec<u32> = if motor { t.motor } else { t.memoria }.iter().map(|p| p.khz10).collect();
                lista.dedup();
                Ok(if motor { lista } else { dos(lista, arranque()?.memoria_khz10) })
            }
            Clase::Vi(Variante::Tonga) => de_vi(super::vi::bios::Familia::Tonga),
            Clase::Vi(Variante::Fiji) => de_vi(super::vi::bios::Familia::Fiji),
            Clase::Vi(Variante::Polaris { .. }) => de_vi(super::vi::bios::Familia::Polaris),
            Clase::Si => {
                // Encendido, los relojes de motor que de verdad quedaron en el SMC.
                if let (true, Gobierno::Smc { activo: Some(Reparto::Si(r)), .. }) = (motor, &self.gobierno) {
                    return Ok(r.motor.clone());
                }
                let e = super::si::estados::leer(atom)?;
                Ok(if motor {
                    e.trabajo.iter().map(|n| n.motor).collect()
                } else {
                    [e.trabajo.first(), e.trabajo.last()].into_iter().flatten().map(|n| n.memoria).collect()
                })
            }
            Clase::Kv | Clase::Smu8 if motor => {
                let cuantos = match (&self.gobierno, clase) {
                    (Gobierno::Smc { activo: Some(r), .. }, _) => r.maximo() as usize + 1,
                    (_, Clase::Kv) => super::dpm_kv::MAXIMO,
                    _ => usize::MAX,
                };
                Ok(self.tablas.dependencia.iter().take(cuantos).map(|n| n.khz10).collect())
            }
            Clase::Kv | Clase::Smu8 => {
                Err(Fallo::no_soportado("topes del reloj de memoria de una integrada: la memoria es la del equipo"))
            }
        }
    }

    /// Lo mínimo y lo máximo que admite un reloj, en MHz.
    pub fn rango_reloj(&self, reloj: Reloj, ordenes: &Ordenes) -> Result<(u32, u32), Fallo> {
        extremos(&en_mhz(&self.escalones(reloj, ordenes)?))
    }

    /// Permite los niveles cuyo reloj cae entre los topes, en MHz.
    pub fn fijar_reloj(
        &mut self,
        reloj: Reloj,
        minimo: u32,
        maximo: u32,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
        ocupada: bool,
    ) -> Result<(), Fallo> {
        let comprobar = |lista: &[u32]| -> Result<(), Fallo> {
            let (a, b) = extremos(lista)?;
            if minimo > maximo || minimo < a || maximo > b {
                let texto = format!("topes de {minimo} a {maximo} MHz: el reloj admite de {a} a {b} MHz");
                return Err(Fallo::nuevo(Causa::Argumento, texto));
            }
            if !lista.iter().any(|&m| (minimo..=maximo).contains(&m)) {
                let texto = format!("topes de {minimo} a {maximo} MHz: ningún nivel cae ahí; los hay de {lista:?} MHz");
                return Err(Fallo::nuevo(Causa::Argumento, texto));
            }
            Ok(())
        };
        // Antes de encender nada, lo que se puede saber solo con el BIOS.
        comprobar(&en_mhz(&self.escalones(reloj, ordenes)?))?;
        self.repartir(mmio, ordenes, ocupada)?;
        // Con el reparto encendido la lista puede diferir: vale esta.
        let lista = en_mhz(&self.escalones(reloj, ordenes)?);
        comprobar(&lista)?;
        let Gobierno::Smc { clase, activo: Some(r) } = &self.gobierno else {
            return Err(Fallo::protocolo("el reparto del SMC no quedó encendido"));
        };
        let dentro = |m: &u32| (minimo..=maximo).contains(m);
        match reloj {
            Reloj::Graficos => {
                let tope = r.maximo();
                let nivel = |n: Option<usize>| n.and_then(|n| u32::try_from(n).ok()).map(|n| n.min(tope));
                let (Some(desde), Some(hasta)) =
                    (nivel(lista.iter().position(dentro)), nivel(lista.iter().rposition(dentro)))
                else {
                    return Err(Fallo::protocolo("ningún nivel del motor cae entre los topes"));
                };
                if matches!(clase, Clase::Si) && desde != 0 && desde != tope {
                    return Err(Fallo::no_soportado(
                        "un mínimo intermedio en Southern Islands: el SMC solo abre desde el nivel más bajo o fija el más alto",
                    ));
                }
                let antes = self.tope_motor.replace((desde, hasta));
                let puesto = self.aplicar(mmio, ordenes, ocupada);
                if puesto.is_err() {
                    self.tope_motor = antes;
                }
                puesto
            }
            Reloj::Memoria => {
                if !r.reparte_memoria() {
                    return Err(Fallo::no_soportado("topes del reloj de memoria: sin su tabla de registros no se cambia"));
                }
                let admite = (lista.first().is_some_and(dentro), lista.last().is_some_and(dentro));
                let antes = self.tope_memoria.replace(admite);
                let puesto = self.aplicar(mmio, ordenes, ocupada);
                if puesto.is_err() {
                    self.tope_memoria = antes;
                }
                puesto
            }
        }
    }

    /// Lo fijado deja de valer: la gráfica se duerme.
    pub(super) fn olvidar_lo_fijado(&mut self) {
        self.tope_motor = None;
        self.tope_memoria = None;
        self.limite = None;
        if let Some(v) = self.ventilador.as_mut() {
            v.olvidar_lo_fijado();
        }
    }
}
