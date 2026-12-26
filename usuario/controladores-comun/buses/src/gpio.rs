//! El marco de los controladores GPIO: quién tiene cada línea, la entrega de
//! sus interrupciones y el controlador que se ofrece. Cada chip pone `Pines`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::sinc::Mutex;
use controlador::avisos::Avisos;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::gpio::{Disparo, Gpio, LineaGpio, Tiro};
use controlador::familias::buses::{CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo};

use crate::Estado;

/// Los registros de un chip. Las líneas son los números con que las nombra el
/// ACPI de su aparato.
pub trait Pines: Send + 'static {
    /// Uno más que el número de línea más alto.
    fn cantidad(&self) -> u32;
    /// `Ok` si la línea existe y es del sistema operativo.
    fn disponible(&self, linea: u32) -> Result<(), Fallo>;
    fn leer(&self, linea: u32) -> Result<bool, Fallo>;
    fn escribir(&mut self, linea: u32, alto: bool) -> Result<(), Fallo>;
    fn entrada(&mut self, linea: u32, tiro: Tiro) -> Result<(), Fallo>;
    fn rebote(&mut self, linea: u32, us: u32) -> Result<(), Fallo>;
    /// Programa el disparo y la deja habilitada.
    fn armar(&mut self, linea: u32, disparo: Disparo) -> Result<(), Fallo>;
    /// Deja de interrumpir del todo.
    fn desarmar(&mut self, linea: u32);
    fn habilitar(&mut self, linea: u32, si: bool);
    /// Borra el estado pendiente.
    fn reconocer(&mut self, linea: u32);
    /// Agrega las líneas habilitadas con un disparo pendiente.
    fn pendientes(&mut self, salida: &mut Vec<u32>);
    /// Cierra una ronda de atención, si el chip lo pide.
    fn fin_de_ronda(&mut self) {}
    /// La configuración de una línea, para devolverla tras dormir.
    fn guardar(&self, linea: u32) -> [u32; 4];
    fn restaurar(&mut self, linea: u32, guardado: [u32; 4]);
    fn describir(&self) -> String;
}

struct Toma {
    /// Dónde avisar, con qué número y si es por nivel.
    aviso: Option<(Avisos, u32, bool)>,
    guardado: [u32; 4],
}

struct Interior<P> {
    pines: P,
    tomadas: BTreeMap<u32, Toma>,
}

struct Banco<P> {
    nombre: String,
    interior: Mutex<Interior<P>>,
    estado: Arc<Estado>,
    hay_irq: bool,
}

struct Ofrecida<P>(Arc<Banco<P>>);

struct Linea<P: Pines> {
    banco: Arc<Banco<P>>,
    linea: u32,
}

impl<P: Pines> Gpio for Ofrecida<P> {
    fn nombre(&self) -> String {
        self.0.nombre.clone()
    }

    fn cantidad(&self) -> u32 {
        self.0.interior.tomar().pines.cantidad()
    }

    fn tomar(&self, linea: u32) -> Result<Box<dyn LineaGpio>, Fallo> {
        self.0.estado.usable(&self.0.nombre)?;
        let mut interior = self.0.interior.tomar();
        if interior.tomadas.contains_key(&linea) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("la línea {} ya es de otro", linea)));
        }
        interior.pines.disponible(linea).map_err(|f| f.en(&self.0.nombre))?;
        interior.tomadas.insert(linea, Toma { aviso: None, guardado: [0; 4] });
        Ok(Box::new(Linea { banco: self.0.clone(), linea }))
    }
}

impl<P: Pines> Linea<P> {
    fn con<T>(&self, que: impl FnOnce(&mut Interior<P>) -> Result<T, Fallo>) -> Result<T, Fallo> {
        self.banco.estado.usable(&self.banco.nombre)?;
        que(&mut self.banco.interior.tomar()).map_err(|f| f.en(&format!("{}: línea {}", self.banco.nombre, self.linea)))
    }
}

impl<P: Pines> LineaGpio for Linea<P> {
    fn leer(&self) -> Result<bool, Fallo> {
        self.con(|i| i.pines.leer(self.linea))
    }

    fn escribir(&self, alto: bool) -> Result<(), Fallo> {
        self.con(|i| i.pines.escribir(self.linea, alto))
    }

    fn entrada(&self, tiro: Tiro) -> Result<(), Fallo> {
        self.con(|i| i.pines.entrada(self.linea, tiro))
    }

    fn fijar_rebote(&self, us: u32) -> Result<(), Fallo> {
        self.con(|i| i.pines.rebote(self.linea, us))
    }

    fn vincular(&self, disparo: Disparo, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        if !self.banco.hay_irq {
            return Err(Fallo::nuevo(Causa::NoSoportado, "este controlador GPIO no declara interrupción"));
        }
        let copia = avisos.duplicar()?;
        // Comprueba el número antes de armar nada.
        copia.clave(aviso)?;
        let nivel = matches!(disparo, Disparo::NivelAlto | Disparo::NivelBajo);
        self.con(|i| {
            if let Some(t) = i.tomadas.get_mut(&self.linea) {
                t.aviso = Some((copia, aviso, nivel));
            }
            i.pines.armar(self.linea, disparo)
        })
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.con(|i| {
            if matches!(i.tomadas.get(&self.linea), Some(Toma { aviso: Some((_, _, true)), .. })) {
                i.pines.reconocer(self.linea);
                i.pines.habilitar(self.linea, true);
            }
            Ok(())
        })
    }
}

impl<P: Pines> Drop for Linea<P> {
    fn drop(&mut self) {
        let mut interior = self.banco.interior.tomar();
        if let Some(Toma { aviso: Some(_), .. }) = interior.tomadas.remove(&self.linea)
            && !self.banco.estado.ausente()
        {
            interior.pines.desarmar(self.linea);
        }
    }
}

/// El aviso de la interrupción del controlador.
pub const AVISO_IRQ: u32 = 0;

/// El controlador de un banco de líneas.
pub struct ModuloGpio<P: Pines> {
    banco: Arc<Banco<P>>,
    irq: Option<Interrupcion>,
    acpi: Box<dyn AparatoAcpi>,
}

impl<P: Pines> ModuloGpio<P> {
    pub fn nuevo(nombre: String, pines: P, acpi: Box<dyn AparatoAcpi>, avisos: &Avisos, estado: Arc<Estado>) -> Result<ModuloGpio<P>, Fallo> {
        let irq = crate::acpi::interrupcion(&*acpi)?;
        match &irq {
            Some(irq) => avisos.vincular(AVISO_IRQ, irq)?,
            None => estado.anotar("_CRS sin interrupción: las líneas no avisan"),
        }
        let banco = Arc::new(Banco {
            nombre,
            interior: Mutex::new(Interior { pines, tomadas: BTreeMap::new() }),
            estado,
            hay_irq: irq.is_some(),
        });
        Ok(ModuloGpio { banco, irq, acpi })
    }

    fn atender_lineas(&self) {
        let mut interior = self.banco.interior.tomar();
        let Interior { pines, tomadas } = &mut *interior;
        let mut pendientes = Vec::new();
        pines.pendientes(&mut pendientes);
        for linea in pendientes {
            let Some(Toma { aviso: Some((avisos, numero, nivel)), .. }) = tomadas.get(&linea) else {
                // Nadie la pidió (la dejó armada el firmware): se calla.
                pines.habilitar(linea, false);
                pines.reconocer(linea);
                continue;
            };
            if *nivel {
                pines.habilitar(linea, false);
            }
            pines.reconocer(linea);
            if let Err(f) = avisos.avisar(*numero, [u64::from(linea), 0, 0, 0]) {
                self.banco.estado.avisar(&self.banco.nombre, format!("no se pudo avisar la línea {}: {}", linea, f));
            }
        }
        pines.fin_de_ronda();
    }
}

impl<P: Pines> Drop for ModuloGpio<P> {
    fn drop(&mut self) {
        if self.banco.estado.ausente() {
            return;
        }
        let mut interior = self.banco.interior.tomar();
        let Interior { pines, tomadas } = &mut *interior;
        for (linea, toma) in tomadas.iter_mut() {
            if toma.aviso.take().is_some() {
                pines.desarmar(*linea);
            }
        }
        // Lo que se ofreció sigue pudiendo existir: ya no toca los registros.
        self.banco.estado.suspender(true);
    }
}

impl<P: Pines> Comun for ModuloGpio<P> {
    fn describir(&self) -> String {
        let interior = self.banco.interior.tomar();
        format!("{}: {} líneas tomadas\n{}", self.banco.nombre, interior.tomadas.len(), interior.pines.describir())
    }

    fn diario(&self) -> Vec<String> {
        self.banco.estado.diario()
    }

    fn ausente(&self) -> bool {
        self.banco.estado.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut interior = self.banco.interior.tomar();
        let Interior { pines, tomadas } = &mut *interior;
        for (linea, toma) in tomadas.iter_mut() {
            toma.guardado = pines.guardar(*linea);
            // Las que pueden despertar las arma el firmware con `_PRW`/`_AEI`.
            if toma.aviso.is_some() {
                pines.habilitar(*linea, false);
            }
        }
        let n = tomadas.len();
        self.banco.estado.suspender(true);
        alloc::vec![format!("configuración de {} líneas guardada y sus interrupciones cerradas", n)]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut interior = self.banco.interior.tomar();
        let Interior { pines, tomadas } = &mut *interior;
        for (linea, toma) in tomadas.iter() {
            pines.restaurar(*linea, toma.guardado);
            if toma.aviso.is_some() {
                pines.reconocer(*linea);
                pines.habilitar(*linea, true);
            }
        }
        self.banco.estado.suspender(false);
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: alloc::vec![format!("{} líneas restauradas", tomadas.len())] })
    }
}

impl<P: Pines> ControladorBuses for ModuloGpio<P> {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        alloc::vec![(String::from("0"), Ofrecido::Gpio(Arc::new(Ofrecida(self.banco.clone()))))]
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        if numero == AVISO_IRQ && !self.banco.estado.suspendido() {
            self.atender_lineas();
        }
        if let Some(irq) = &self.irq
            && let Err(e) = irq.confirmar()
        {
            self.banco.estado.avisar(&self.banco.nombre, format!("InterrupcionConfirmar: {}", e.nombre()));
        }
        Vec::new()
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        Some(&*self.acpi)
    }
}
