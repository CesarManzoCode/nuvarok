//! El controlador de la familia `almacenamiento` sobre una o varias ranuras.
//!
//! Las órdenes sueltas se hacen enteras dentro de `encolar`. Las lecturas y
//! escrituras de una eMMC con cola (CQHCI) quedan en vuelo y terminan por
//! interrupción o al revisar.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::espera;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, Aviso, ClaseFallo, Contadores, ControladorAlmacenamiento, Datos, FalloOrden, IdUnidad, Novedades, Orden, Que,
    Reanudacion, Respuesta, Terminada,
};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::Fallo;

use crate::anfitrion::{Anfitrion, Sucesos};
use crate::cola::{Cola, TAREAS};
use crate::mmc::{self, Particion};
use crate::protocolo::{self as p, fallo};
use crate::ranura::Ranura;
use crate::registros::ext;
use crate::tarjeta::Familia;

/// Lo que se deja a una tarea de la cola.
const PLAZO_TAREA_MS: u64 = 10_000;

pub struct Tarjetas {
    nombre: String,
    ranuras: Vec<Ranura>,
    dma: Option<Dma>,
    diario: Diario,
    novedades: Novedades,
    ahorro: Ahorro,
    suspendido: bool,
}

impl Tarjetas {
    /// Toma las ranuras ya preparadas por el módulo e identifica lo que haya.
    /// `aviso` dice cómo avisan.
    pub fn nuevo(nombre: String, anfitriones: Vec<Box<dyn Anfitrion>>, aviso: Aviso, diario: Diario) -> Result<Tarjetas, Fallo> {
        if anfitriones.is_empty() {
            return Err(Fallo::protocolo("no quedó ninguna ranura utilizable"));
        }
        let dma = anfitriones.iter().find_map(|a| a.dma());
        let ranuras: Vec<Ranura> =
            anfitriones.into_iter().enumerate().map(|(i, a)| Ranura::nueva(i as u32, a, aviso)).collect();
        let mut t = Tarjetas {
            nombre,
            ranuras,
            dma,
            diario,
            novedades: Novedades::default(),
            ahorro: Ahorro::ComoEstaba,
            suspendido: false,
        };
        for i in 0..t.ranuras.len() {
            t.ranuras[i].tomar(&mut t.diario, &mut t.novedades);
        }
        Ok(t)
    }

    fn ranura_de(&self, id: IdUnidad) -> Option<usize> {
        let i = (id >> 4) as usize;
        self.ranuras.get(i).filter(|r| r.parte_de(id).is_some()).map(|_| i)
    }

    /// Aplica lo que la ranura notó.
    fn sucesos(&mut self, i: usize, s: Sucesos) {
        let Some(r) = self.ranuras.get_mut(i) else {
            return;
        };
        r.contadores.interrupciones += u64::from(s.interrupciones);
        if s.cambio_tarjeta {
            // El contacto rebota: se espera a que se asiente.
            espera::pausa_ms(200);
            r.mirar(true, &mut self.diario, &mut self.novedades);
        }
        if s.tarjeta_pide {
            let puerto = r.puerto.clone();
            let mut guarda = puerto.tomar();
            let p = &mut *guarda;
            if let Some(e) = p.sdio.as_mut()
                && let Err(f) = e.repartir(p.anfitrion.as_mut())
            {
                self.diario.anotar(format!("ranura {}: interrupción SDIO: {}", i, f.texto));
            }
        }
        if r.cola_activa && (s.cola || s.error_cola) {
            self.recoger(i, s.error_cola);
        }
    }

    /// Recoge las tareas terminadas de la cola de la ranura `i`.
    fn recoger(&mut self, i: usize, error_del_bus: bool) {
        let Some(r) = self.ranuras.get_mut(i) else {
            return;
        };
        let puerto = r.puerto.clone();
        let (terminadas, error) = {
            let mut guarda = puerto.tomar();
            let Some(c) = r.cola.as_mut() else {
                return;
            };
            c.recoger(guarda.anfitrion.as_mut())
        };
        for tarea in 0..TAREAS {
            if terminadas & (1 << tarea) == 0 {
                continue;
            }
            let Some((orden, _)) = r.en_cola.get_mut(tarea).and_then(Option::take) else {
                continue;
            };
            let bytes = match orden.que {
                Que::Leer { sectores, .. } => {
                    r.contadores.sectores_leidos += u64::from(sectores);
                    u64::from(sectores) * 512
                }
                Que::Escribir { sectores, .. } => {
                    r.contadores.sectores_escritos += u64::from(sectores);
                    u64::from(sectores) * 512
                }
                _ => 0,
            };
            self.novedades.terminadas.push(Terminada { id: orden.id, resultado: Ok(Respuesta::Movidos(bytes)), datos: orden.datos });
        }
        r.ultima_actividad = Instante::ahora();
        let motivo = error.or_else(|| error_del_bus.then(|| String::from("error del bus con la cola en marcha")));
        if let Some(motivo) = motivo {
            self.rehacer(i, &motivo);
        }
    }

    /// La cola falló o una tarea venció: se vacía en el controlador y en la
    /// tarjeta, y lo pendiente se repite de a una orden.
    fn rehacer(&mut self, i: usize, motivo: &str) {
        let Some(r) = self.ranuras.get_mut(i) else {
            return;
        };
        self.diario.avisar(format!("ranura {}: la cola de órdenes se rehace: {}", i, motivo));
        r.contadores.recuperaciones += 1;
        let puerto = r.puerto.clone();
        let limpia = {
            let mut guarda = puerto.tomar();
            let a = guarda.anfitrion.as_mut();
            let mut limpia = true;
            if let Some(c) = r.cola.as_mut()
                && let Err(f) = c.parar(a)
            {
                self.diario.anotar(format!("ranura {}: {}", i, f.texto));
                limpia = false;
            }
            r.cola_activa = false;
            if let Err(f) = a.recuperar() {
                self.diario.anotar(format!("ranura {}: {}", i, f.texto));
                limpia = false;
            }
            // CMD12 puede no tener nada que detener; CMD48 con 1 descarta la cola.
            let _ = p::orden(a, p::DETENER, 0, crate::anfitrion::Formato::R1b);
            let _ = p::esperar_dat0(a, 1000);
            if let Err(e) = p::orden_r1b(a, 48, 1, 1000) {
                self.diario.anotar(format!("ranura {}: descartar la cola de la eMMC: {}", i, e.texto));
                limpia = false;
            }
            if let Some(t) = r.tarjeta.as_mut()
                && let Err(f) = modo_cola_tarjeta(a, t, false)
            {
                self.diario.anotar(format!("ranura {}: {}", i, f.texto));
                limpia = false;
            }
            limpia
        };
        let pendientes: Vec<Orden> = r.en_cola.iter_mut().filter_map(Option::take).map(|(o, _)| o).collect();
        if !limpia && !r.retomar(&mut self.diario, &mut self.novedades) {
            for orden in pendientes {
                self.novedades.terminadas.push(Terminada {
                    id: orden.id,
                    resultado: Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la tarjeta no se recuperó: {}", motivo))),
                    datos: orden.datos,
                });
            }
            return;
        }
        for mut orden in pendientes {
            let resultado = match r.parte_de(orden.unidad) {
                Some((parte, sectores)) => r.ejecutar(parte, sectores, &mut orden, &mut self.diario, &mut self.novedades),
                None => Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")),
            };
            self.novedades.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
        }
    }

    /// Deja la ranura sin tareas en vuelo y sin modo de cola.
    fn apagar_cola(&mut self, i: usize) {
        if !self.ranuras.get(i).is_some_and(|r| r.cola_activa) {
            return;
        }
        let limite = Instante::ahora().mas(Duracion::desde_ms(PLAZO_TAREA_MS));
        while self.ranuras[i].en_cola.iter().any(Option::is_some) && !limite.vencido() {
            self.recoger(i, false);
            espera::pausa_us(100);
        }
        if self.ranuras[i].en_cola.iter().any(Option::is_some) {
            self.rehacer(i, "una tarea no terminó");
            return;
        }
        let r = &mut self.ranuras[i];
        if !r.cola_activa {
            return;
        }
        let puerto = r.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        if let Some(c) = r.cola.as_mut()
            && let Err(f) = c.parar(a)
        {
            self.diario.anotar(format!("ranura {}: {}", i, f.texto));
        }
        r.cola_activa = false;
        if let Some(t) = r.tarjeta.as_mut()
            && let Err(f) = modo_cola_tarjeta(a, t, false)
        {
            self.diario.avisar(format!("ranura {}: no se pudo salir del modo de cola: {}", i, f.texto));
        }
    }

    /// Enciende la cola de la ranura `i` si no lo estaba.
    fn encender_cola(&mut self, i: usize) -> Result<(), Fallo> {
        let dma = self.dma.clone().ok_or_else(|| Fallo::protocolo("sin DMA no hay cola"))?;
        let r = &mut self.ranuras[i];
        if r.cola_activa {
            return Ok(());
        }
        if r.cola.is_none() {
            let por_tarea = r.cap.tramos as usize;
            r.cola = Some(Cola::nueva(&dma, r.cap.cola_larga, r.cap.cola_corta, por_tarea)?);
            r.en_cola.clear();
            r.en_cola.resize_with(TAREAS, || None);
        }
        let puerto = r.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        a.reposar(false);
        let (Some(t), Some(c)) = (r.tarjeta.as_mut(), r.cola.as_mut()) else {
            return Err(Fallo::protocolo("no hay tarjeta"));
        };
        mmc::elegir_particion(a, t, Particion::Usuario)?;
        p::orden_r1(a, p::BLOQUE, 512).map_err(fallo)?;
        modo_cola_tarjeta(a, t, true)?;
        if let Err(f) = c.activar(a, t.rca) {
            let _ = a.modo_cola(false);
            let _ = modo_cola_tarjeta(a, t, false);
            return Err(f);
        }
        r.cola_activa = true;
        Ok(())
    }

    /// `Ok(None)`: quedó en la cola. `Ok(Some)`: la orden no va por la cola.
    fn poner_en_cola(&mut self, i: usize, orden: Orden) -> Result<Option<Orden>, Orden> {
        let r = &self.ranuras[i];
        let Some((parte, total)) = r.parte_de(orden.unidad) else {
            return Ok(Some(orden));
        };
        let disponibles = r.tarjeta.as_ref().map_or(0, |t| t.cola.min(TAREAS as u32));
        let (lba, sectores, escribe, forzar) = match orden.que {
            Que::Leer { lba, sectores } => (lba, sectores, false, false),
            Que::Escribir { lba, sectores, fua } => (lba, sectores, true, fua),
            _ => return Ok(Some(orden)),
        };
        let por_cola = disponibles > 0
            && parte == Particion::Usuario
            && matches!(orden.datos, Datos::Dma(_))
            && sectores > 0
            && sectores <= 0xFFFF
            && lba.checked_add(u64::from(sectores)).is_some_and(|fin| fin <= total && fin <= 1 << 32)
            && orden.datos.largo() == sectores as usize * 512
            && !(escribe && r.tarjeta.as_ref().is_some_and(|t| t.solo_lectura));
        if !por_cola {
            return Ok(Some(orden));
        }
        if let Err(f) = self.encender_cola(i) {
            self.diario.avisar(format!("ranura {}: la cola de órdenes no arranca, se sigue de a una: {}", i, f.texto));
            if let Some(t) = self.ranuras[i].tarjeta.as_mut() {
                t.cola = 0;
            }
            return Ok(Some(orden));
        }
        let r = &mut self.ranuras[i];
        let Some(tarea) = (0..disponibles as usize).find(|&n| r.en_cola.get(n).is_some_and(Option::is_none)) else {
            return Err(orden);
        };
        let Datos::Dma(tramos) = &orden.datos else {
            return Ok(Some(orden));
        };
        let puerto = r.puerto.clone();
        let mut guarda = puerto.tomar();
        let Some(c) = r.cola.as_mut() else {
            return Ok(Some(orden));
        };
        if let Err(f) = c.poner(tarea, lba as u32, sectores, escribe, forzar, tramos) {
            self.diario.anotar(format!("ranura {}: {}", i, f.texto));
            return Ok(Some(orden));
        }
        c.tocar(guarda.anfitrion.as_mut(), 1 << tarea);
        drop(guarda);
        r.contadores.ordenes += 1;
        let plazo = u64::from(orden.plazo_ms).clamp(PLAZO_TAREA_MS, 60_000);
        if let Some(hueco) = r.en_cola.get_mut(tarea) {
            *hueco = Some((orden, Instante::ahora().mas(Duracion::desde_ms(plazo))));
        }
        Ok(None)
    }
}

/// CMDQ_MODE_EN en la eMMC.
fn modo_cola_tarjeta(a: &mut dyn Anfitrion, t: &mut crate::tarjeta::Tarjeta, si: bool) -> Result<(), Fallo> {
    if t.familia != Familia::Mmc {
        return Ok(());
    }
    mmc::conmutar(a, t, ext::CMDQ_MODE_EN, u8::from(si), 1000)
}

impl Comun for Tarjetas {
    fn describir(&self) -> String {
        let mut s = format!("{}\n", self.nombre);
        for r in &self.ranuras {
            let puerto = r.puerto.clone();
            let guarda = puerto.tomar();
            s.push_str(&format!("ranura {}: {}\n", r.numero, guarda.anfitrion.nombre()));
            for linea in guarda.anfitrion.describir() {
                s.push_str(&format!("  {}\n", linea));
            }
            if let Some(t) = &r.tarjeta {
                for linea in crate::unidades::notas(t) {
                    s.push_str(&format!("  {}\n", linea));
                }
            }
            if let Some(e) = &guarda.sdio {
                for f in &e.funciones {
                    s.push_str(&format!("  función SDIO {}: {:04x}:{:04x} clase {:#04x}\n", f.numero, f.fabricante, f.aparato, f.clase));
                }
            }
            if let Some(f) = &r.fallo {
                s.push_str(&format!("  no se pudo tomar: {}\n", f));
            }
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ranuras.iter().all(|r| r.puerto.tomar().anfitrion.ausente())
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        for i in 0..self.ranuras.len() {
            self.apagar_cola(i);
            let r = &mut self.ranuras[i];
            let mantener = r.puerto.tomar().sdio.as_ref().is_some_and(|e| e.mantener != 0);
            match r.apagar_tarjeta() {
                Ok(()) if r.tarjeta.is_some() => hecho.push(format!("ranura {}: caché vaciada y tarjeta avisada", i)),
                Ok(()) => {}
                Err(e) => hecho.push(format!("ranura {}: {}", i, e)),
            }
            if !r.sdio.is_empty() && !mantener {
                r.soltar("el sistema va a dormir", &mut self.novedades);
                hecho.push(format!("ranura {}: funciones SDIO retiradas", i));
            }
            let puerto = r.puerto.clone();
            let mut guarda = puerto.tomar();
            let a = guarda.anfitrion.as_mut();
            a.interrupcion_tarjeta(false);
            if !mantener && let Err(f) = a.apagar() {
                hecho.push(format!("ranura {}: {}", i, f.texto));
            }
            hecho.extend(a.suspender());
        }
        self.suspendido = true;
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        for i in 0..self.ranuras.len() {
            let r = &mut self.ranuras[i];
            {
                let puerto = r.puerto.clone();
                let mut guarda = puerto.tomar();
                notas.extend(guarda.anfitrion.reanudar()?);
            }
            r.fallo = None;
            if r.tarjeta.is_some() {
                if r.presente() {
                    if r.retomar(&mut self.diario, &mut self.novedades) {
                        notas.push(format!("ranura {}: la tarjeta volvió", i));
                    }
                } else {
                    r.soltar("se sacó la tarjeta mientras el sistema dormía", &mut self.novedades);
                }
            } else if !r.sdio.is_empty() {
                // La función pidió seguir encendida: se vuelve a identificar la
                // tarjeta y sus aparatos siguen sirviendo.
                let puerto = r.puerto.clone();
                let funcion = puerto.tomar().sdio.as_ref().and_then(|e| {
                    let n = e.funciones.first()?;
                    Some(crate::sdio::Aparato::nuevo(puerto.clone(), e.generacion, n.clone(), r.cap))
                });
                if let Some(f) = funcion {
                    use controlador::buses::sdio::AparatoSdio;
                    if let Err(e) = f.reiniciar() {
                        r.soltar(&e.texto, &mut self.novedades);
                    }
                }
            } else {
                r.mirar(false, &mut self.diario, &mut self.novedades);
            }
        }
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorAlmacenamiento for Tarjetas {
    fn dma(&self) -> Option<Dma> {
        self.dma.clone()
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        let Some(i) = self.ranura_de(orden.unidad) else {
            self.novedades.terminadas.push(Terminada {
                id: orden.id,
                resultado: Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")),
                datos: orden.datos,
            });
            return Ok(());
        };
        if self.suspendido {
            self.novedades.terminadas.push(Terminada {
                id: orden.id,
                resultado: Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "el controlador está suspendido")),
                datos: orden.datos,
            });
            return Ok(());
        }
        let Some(mut orden) = self.poner_en_cola(i, orden)? else {
            return Ok(());
        };
        // Una orden suelta espera a que la cola quede vacía.
        if self.ranuras[i].cola_activa {
            if self.ranuras[i].en_cola.iter().any(Option::is_some) {
                return Err(orden);
            }
            self.apagar_cola(i);
        }
        let r = &mut self.ranuras[i];
        let resultado = match r.parte_de(orden.unidad) {
            Some((parte, sectores)) => r.ejecutar(parte, sectores, &mut orden, &mut self.diario, &mut self.novedades),
            None => Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")),
        };
        self.novedades.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
        Ok(())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) {
        for i in 0..self.ranuras.len() {
            let s = self.ranuras[i].puerto.tomar().anfitrion.atender(numero, paquete);
            self.sucesos(i, s);
        }
    }

    fn revisar(&mut self) {
        if self.suspendido {
            return;
        }
        for i in 0..self.ranuras.len() {
            let s = self.ranuras[i].puerto.tomar().anfitrion.revisar();
            self.sucesos(i, s);
            if self.ranuras[i].cola_activa {
                self.recoger(i, false);
                let vencida = self.ranuras[i].en_cola.iter().flatten().any(|(_, limite)| limite.vencido());
                if vencida {
                    self.rehacer(i, "una tarea venció");
                }
            }
            let ahorra = self.ahorro != Ahorro::Ninguno;
            let r = &mut self.ranuras[i];
            if r.cap.extraible {
                r.mirar(false, &mut self.diario, &mut self.novedades);
            }
            r.reposar(ahorra, &mut self.diario);
        }
    }

    fn espera_ms(&self) -> u32 {
        if self.ranuras.iter().any(|r| r.en_cola.iter().any(Option::is_some)) {
            5
        } else if self.ranuras.iter().any(|r| r.cap.extraible) {
            500
        } else {
            1000
        }
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let i = self.ranura_de(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.apagar_cola(i);
        let r = &mut self.ranuras[i];
        r.contadores.recuperaciones += 1;
        if r.retomar(&mut self.diario, &mut self.novedades) {
            Ok(())
        } else {
            Err(Fallo::protocolo("la tarjeta no volvió a identificarse"))
        }
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let i = self.ranura_de(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.ahorro = cuanto;
        if cuanto == Ahorro::DormirYa {
            self.apagar_cola(i);
            self.ranuras[i].dormir()?;
        }
        Ok(())
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        for r in &mut self.ranuras {
            r.fallo = None;
            r.mirar(false, &mut self.diario, &mut self.novedades);
        }
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.ranura_de(id).map(|i| self.ranuras[i].contadores.clone()).unwrap_or_default()
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        let Some(i) = self.ranura_de(id) else {
            return Vec::new();
        };
        let prefijo = format!("ranura {}:", i);
        self.diario.lineas().iter().filter(|l| l.starts_with(&prefijo)).cloned().collect()
    }
}
