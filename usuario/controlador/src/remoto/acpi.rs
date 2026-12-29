//! Un aparato del ACPI con la manija del núcleo: sin intermediarios. Lo usa el
//! servicio que lo toma (`administrador::Obtenido::Acpi`) y también quien recibe
//! uno que cuelga de otro bus, unido a él.
//!
//! Lo único que sale por otro lado son sus líneas GPIO, que son de quien maneja
//! los pines: se piden a una `FuenteGpio`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::arch::asm;

use administrador::Testigo;
use biblioteca as nv;
use nv::Memoria;
use nv::acpi::recursos::{BusSerie, ModoInterrupcion, Polaridad, Recurso as Descriptor, recursos, resistencia};
use nv::acpi::{AparatoAcpi as AparatoNucleo, Valor as ValorNucleo, tiene, uuid};
use nv::manija::Interrupcion;

use crate::avisos::Avisos;
use crate::buses::acpi::{AparatoAcpi, PuertosEs, Recurso, Valor};
use crate::buses::gpio::{Disparo, LineaGpio, Tiro};
use crate::fallo::{Causa, Con, Fallo};
use crate::pci::Dma;

/// Las propiedades de `_DSD` (Device Properties UUID).
const PROPIEDADES: Option<[u8; 16]> = uuid("daffd814-6eba-4d8c-8a91-bc9bbf4aa301");

/// De dónde salen las líneas GPIO que nombra el ACPI.
pub trait FuenteGpio: Send + Sync {
    /// Toma la línea del controlador que está en una de estas rutas: la primera
    /// que exista (`candidatas`).
    fn tomar(&self, controladores: &[String], linea: u32) -> Result<Box<dyn LineaGpio>, Fallo>;
}

/// Quien no tiene de dónde sacarlas.
pub struct SinGpio;

impl FuenteGpio for SinGpio {
    fn tomar(&self, controladores: &[String], linea: u32) -> Result<Box<dyn LineaGpio>, Fallo> {
        Err(Fallo::nuevo(
            Causa::Ausente,
            format!("la línea {} de {}: este servicio no tiene quien le dé líneas GPIO", linea, controladores.first().map_or("?", String::as_str)),
        ))
    }
}

/// Una ruta del ACPI escrita siempre igual: absoluta y con cada segmento sin los
/// `_` que lo rellenan.
pub fn normal(ruta: &str) -> String {
    let mut salida = String::from("\\");
    for (i, s) in ruta.trim_start_matches('\\').split('.').enumerate() {
        if i != 0 {
            salida.push('.');
        }
        let corto = s.trim_end_matches('_');
        salida.push_str(if corto.is_empty() { s } else { corto });
    }
    salida
}

/// Los lugares donde puede estar `nombre`, dicho desde el aparato `desde`, en el
/// orden en que los busca el AML: absoluta, con `^`, o hacia arriba.
pub fn candidatas(desde: &str, nombre: &str) -> Vec<String> {
    if nombre.starts_with('\\') {
        return alloc::vec![normal(nombre)];
    }
    let desde = normal(desde);
    let mut ambito: Vec<&str> = desde.trim_start_matches('\\').split('.').collect();
    let sin_subir = nombre.trim_start_matches('^');
    let subir = nombre.len() - sin_subir.len();
    ambito.truncate(ambito.len().saturating_sub(subir));
    let unir = |a: &[&str]| {
        let mut r = a.join(".");
        if !r.is_empty() {
            r.push('.');
        }
        r.push_str(sin_subir);
        normal(&r)
    };
    if subir != 0 {
        return alloc::vec![unir(&ambito)];
    }
    (0..=ambito.len()).rev().map(|n| unir(&ambito[..n])).collect()
}

/// Cómo se le pide al núcleo cada recurso: su número entre los de su clase.
#[derive(Clone, Copy)]
enum Abrir {
    Memoria(u32),
    Puertos(u32),
    Linea(u32),
    Pin(u32),
    Nada,
}

fn disparo(m: ModoInterrupcion) -> Disparo {
    match (m.flanco, m.polaridad) {
        (true, Polaridad::Alta) => Disparo::FlancoSubida,
        (true, Polaridad::Baja) => Disparo::FlancoBajada,
        (_, Polaridad::Ambas) => Disparo::AmbosFlancos,
        (false, Polaridad::Alta) => Disparo::NivelAlto,
        (false, Polaridad::Baja) => Disparo::NivelBajo,
    }
}

fn tiro(r: u8) -> Tiro {
    match r {
        resistencia::ARRIBA => Tiro::Arriba,
        resistencia::ABAJO => Tiro::Abajo,
        resistencia::NINGUNA => Tiro::Ninguno,
        _ => Tiro::Igual,
    }
}

/// Los recursos de una plantilla del aparato `ruta`, con cómo se abre cada uno.
fn interpretar(ruta: &str, plantilla: &[u8]) -> Result<Vec<(Recurso, Abrir)>, Fallo> {
    let mut salida = Vec::new();
    let (mut memorias, mut puertos, mut lineas, mut pines) = (0u32, 0u32, 0u32, 0u32);
    for d in recursos(plantilla) {
        let d = d.map_err(|e| Fallo::protocolo(format!("el _CRS de {} está mal formado en el byte {}", ruta, e.posicion)))?;
        // El nombre del otro aparato, como lo buscaría el AML; el que no existe
        // queda en el primero.
        let origen = || d.origen().map(|o| candidatas(ruta, o.ruta).swap_remove(0)).unwrap_or_default();
        if let Some((base, largo)) = d.memoria() {
            let escribible = match &d {
                Descriptor::Memoria { escribible, .. } => *escribible,
                // Bit 0 de las banderas de un espacio de memoria: se puede escribir.
                Descriptor::Espacio(e) => e.banderas_clase & 1 != 0,
                _ => false,
            };
            salida.push((Recurso::Memoria { base, largo, escribible }, Abrir::Memoria(memorias)));
            memorias += 1;
            continue;
        }
        if let Some((base, largo)) = d.puertos() {
            let largo = u16::try_from(largo).unwrap_or(u16::MAX);
            salida.push((Recurso::Puertos { base, largo }, Abrir::Puertos(puertos)));
            puertos += 1;
            continue;
        }
        match d {
            Descriptor::Irq { lineas: mascara, modo } => {
                for numero in (0..16u32).filter(|i| mascara & (1 << i) != 0) {
                    let r = Recurso::Interrupcion { numero, disparo: disparo(modo), compartida: modo.compartida, despierta: modo.despierta };
                    salida.push((r, Abrir::Linea(lineas)));
                    lineas += 1;
                }
            }
            Descriptor::Interrupcion { modo, lineas: numeros, .. } => {
                for numero in numeros.iterar() {
                    let r = Recurso::Interrupcion { numero, disparo: disparo(modo), compartida: modo.compartida, despierta: modo.despierta };
                    salida.push((r, Abrir::Linea(lineas)));
                    lineas += 1;
                }
            }
            Descriptor::GpioInterrupcion { modo, resistencia, pines: numeros, .. } => {
                for linea in numeros.iterar() {
                    let r = Recurso::InterrupcionGpio {
                        controlador: origen(),
                        linea,
                        disparo: disparo(modo),
                        tiro: tiro(resistencia),
                        compartida: modo.compartida,
                        despierta: modo.despierta,
                    };
                    salida.push((r, Abrir::Pin(pines)));
                    pines += 1;
                }
            }
            Descriptor::GpioEs { restriccion, resistencia, pines: numeros, .. } => {
                let r = Recurso::Gpio {
                    controlador: origen(),
                    lineas: numeros.iterar().collect(),
                    tiro: tiro(resistencia),
                    solo_entrada: restriccion == 1,
                    solo_salida: restriccion == 2,
                };
                salida.push((r, Abrir::Nada));
            }
            Descriptor::Serie { bus, .. } => {
                let r = match bus {
                    BusSerie::I2c { diez_bits, velocidad_hz, direccion } => {
                        Recurso::I2c { bus: origen(), direccion, diez_bits, velocidad: velocidad_hz }
                    }
                    BusSerie::Spi { seleccion_alta, velocidad_hz, bits, fase_segunda, polaridad_alta, seleccion, .. } => Recurso::Spi {
                        bus: origen(),
                        seleccion,
                        velocidad: velocidad_hz,
                        polaridad: polaridad_alta,
                        fase: fase_segunda,
                        bits,
                        seleccion_alta,
                    },
                    BusSerie::Uart { baudios, banderas, .. } => {
                        Recurso::Serie { bus: origen(), baudios, bits: ((banderas >> 4) & 7) as u8 + 5, flujo: banderas & 3 == 1 }
                    }
                    _ => Recurso::Otro(Vec::new()),
                };
                salida.push((r, Abrir::Nada));
            }
            Descriptor::DmaFija { solicitud, canal, .. } => {
                salida.push((Recurso::CanalDma { canal: u32::from(canal), pedido: u32::from(solicitud) }, Abrir::Nada));
            }
            Descriptor::Dma { canales, .. } => {
                for canal in (0..8u32).filter(|i| canales & (1 << i) != 0) {
                    salida.push((Recurso::CanalDma { canal, pedido: canal }, Abrir::Nada));
                }
            }
            Descriptor::Otro(b) | Descriptor::Fabricante(b) => salida.push((Recurso::Otro(b.to_vec()), Abrir::Nada)),
            _ => {}
        }
    }
    Ok(salida)
}

/// Los recursos de un `_CRS` que se tiene en bytes.
pub fn recursos_de(ruta: &str, plantilla: &[u8]) -> Result<Vec<Recurso>, Fallo> {
    Ok(interpretar(ruta, plantilla)?.into_iter().map(|(r, _)| r).collect())
}

fn a_nucleo(v: &Valor) -> ValorNucleo {
    match v {
        Valor::Nada => ValorNucleo::Ninguno,
        Valor::Entero(n) => ValorNucleo::Entero(*n),
        Valor::Texto(t) => ValorNucleo::Cadena(t.clone()),
        Valor::Bytes(b) => ValorNucleo::Bufer(b.clone()),
        Valor::Paquete(p) => ValorNucleo::Paquete(p.iter().map(a_nucleo).collect()),
        Valor::Referencia(r) => ValorNucleo::Referencia(r.clone()),
    }
}

fn de_nucleo(v: ValorNucleo) -> Valor {
    match v {
        ValorNucleo::Ninguno => Valor::Nada,
        ValorNucleo::Entero(n) => Valor::Entero(n),
        ValorNucleo::Cadena(t) => Valor::Texto(t),
        ValorNucleo::Bufer(b) => Valor::Bytes(b),
        ValorNucleo::Paquete(p) => Valor::Paquete(p.into_iter().map(de_nucleo).collect()),
        ValorNucleo::Referencia(r) => Valor::Referencia(r),
    }
}

/// Un aparato del ACPI entregado a este proceso.
pub struct Local {
    aparato: AparatoNucleo,
    gpio: Arc<dyn FuenteGpio>,
    /// Se suelta después del aparato: entonces está libre para otro.
    _testigo: Option<Testigo>,
}

impl Local {
    pub fn nuevo(aparato: AparatoNucleo, testigo: Option<Testigo>, gpio: Arc<dyn FuenteGpio>) -> Local {
        Local { aparato, gpio, _testigo: testigo }
    }

    pub fn nucleo(&self) -> &AparatoNucleo {
        &self.aparato
    }

    fn lista(&self) -> Result<Vec<(Recurso, Abrir)>, Fallo> {
        interpretar(self.aparato.ruta(), &self.aparato.recursos().con("AcpiAparatoRecurso (_CRS)")?)
    }

    fn abrir(&self, n: usize) -> Result<Abrir, Fallo> {
        match self.lista()?.get(n) {
            Some((_, a)) => Ok(*a),
            None => Err(Fallo::nuevo(Causa::Argumento, format!("{} no tiene un recurso {}", self.aparato.ruta(), n))),
        }
    }

    fn no_es(&self, n: usize, que: &str) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el recurso {} de {} no es {}", n, self.aparato.ruta(), que))
    }

    /// El nombre relativo a este aparato de `metodo`.
    fn relativo<'m>(&self, metodo: &'m str) -> &'m str {
        match metodo.strip_prefix(self.aparato.ruta()) {
            Some(resto) => resto.strip_prefix('.').unwrap_or(metodo),
            None => metodo,
        }
    }

    /// Su primera interrupción: el pin o la línea que declara, si tiene.
    pub fn su_interrupcion(&self) -> Result<Option<Interrupcion>, Fallo> {
        for (_, abrir) in self.lista()? {
            match abrir {
                Abrir::Pin(i) => return self.aparato.interrupcion_pin(i).con("AcpiAparatoRecurso (pin de interrupción)").map(Some),
                Abrir::Linea(i) => return self.aparato.interrupcion(i).con("AcpiAparatoRecurso (interrupción)").map(Some),
                _ => {}
            }
        }
        Ok(None)
    }
}

impl AparatoAcpi for Local {
    fn hid(&self) -> String {
        String::from(self.aparato.hid())
    }

    fn cid(&self) -> Vec<String> {
        self.aparato.info().compatibles().map(String::from).collect()
    }

    fn uid(&self) -> String {
        String::from(self.aparato.uid())
    }

    fn ruta(&self) -> String {
        String::from(self.aparato.ruta())
    }

    fn asignar(&self, plantilla: &[u8]) -> Result<(), Fallo> {
        self.aparato.asignar(plantilla).con("AcpiAparatoOperar (_SRS)")
    }

    fn recursos(&self) -> Result<Vec<Recurso>, Fallo> {
        Ok(self.lista()?.into_iter().map(|(r, _)| r).collect())
    }

    fn memoria(&self, n: usize) -> Result<Memoria, Fallo> {
        match self.abrir(n)? {
            Abrir::Memoria(i) => Ok(self.aparato.memoria(i).con("AcpiAparatoRecurso (memoria)")?.0),
            _ => Err(self.no_es(n, "memoria")),
        }
    }

    fn puertos(&self, n: usize) -> Result<Box<dyn PuertosEs>, Fallo> {
        match self.abrir(n)? {
            Abrir::Puertos(i) => {
                let (base, largo) = self.aparato.puertos(i).con("AcpiAparatoRecurso (puertos)")?;
                Ok(Box::new(Puertos { base, largo, _guarda: None }))
            }
            _ => Err(self.no_es(n, "de puertos")),
        }
    }

    fn interrupcion(&self, n: usize) -> Result<Interrupcion, Fallo> {
        match self.abrir(n)? {
            Abrir::Linea(i) => self.aparato.interrupcion(i).con("AcpiAparatoRecurso (interrupción)"),
            // `DebeEsperar`: quien maneja esos pines todavía no está.
            Abrir::Pin(i) => self.aparato.interrupcion_pin(i).con("AcpiAparatoRecurso (pin de interrupción)"),
            _ => Err(self.no_es(n, "una interrupción")),
        }
    }

    fn dma(&self, bits: u32) -> Result<Dma, Fallo> {
        Ok(Dma::de(self.aparato.dominio_dma().con("AparatoDominioDma")?, bits))
    }

    fn gpio(&self, n: usize, linea: usize) -> Result<Box<dyn LineaGpio>, Fallo> {
        let plantilla = self.aparato.recursos().con("AcpiAparatoRecurso (_CRS)")?;
        let lista = interpretar(self.aparato.ruta(), &plantilla)?;
        let numero = match lista.get(n) {
            Some((Recurso::Gpio { lineas, .. }, _)) => lineas.get(linea).copied(),
            Some((Recurso::InterrupcionGpio { linea: l, .. }, _)) if linea == 0 => Some(*l),
            _ => return Err(self.no_es(n, "de líneas GPIO")),
        };
        let numero = numero.ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("el recurso {} no tiene la línea {}", n, linea)))?;
        // El nombre del controlador tal como lo escribió el firmware, para
        // buscarlo como lo haría el AML. Las listas van en el mismo orden.
        let cual = lista[..=n].iter().filter(|(r, _)| matches!(r, Recurso::Gpio { .. } | Recurso::InterrupcionGpio { .. })).count();
        let mut falta = cual;
        for d in recursos(&plantilla).filter_map(Result::ok) {
            let cuantos = match &d {
                Descriptor::GpioEs { .. } => 1,
                Descriptor::GpioInterrupcion { pines, .. } => pines.cantidad(),
                _ => continue,
            };
            if falta > cuantos {
                falta -= cuantos;
                continue;
            }
            let origen = d.origen().ok_or_else(|| Fallo::protocolo(format!("el recurso {} no dice de qué controlador es", n)))?;
            return self.gpio.tomar(&candidatas(self.aparato.ruta(), origen.ruta), numero);
        }
        Err(self.no_es(n, "de líneas GPIO"))
    }

    fn tiene(&self, metodo: &str) -> bool {
        self.aparato.existe(self.relativo(metodo)).unwrap_or(false)
    }

    fn argumentos(&self, metodo: &str) -> Option<usize> {
        self.aparato.argumentos(self.relativo(metodo)).ok().flatten()
    }

    fn evaluar(&self, metodo: &str, argumentos: &[Valor]) -> Result<Valor, Fallo> {
        let argumentos: Vec<ValorNucleo> = argumentos.iter().map(a_nucleo).collect();
        self.aparato.evaluar(self.relativo(metodo), &argumentos).map(de_nucleo).con(&format!("{}.{}", self.aparato.ruta(), metodo))
    }

    fn propiedad(&self, nombre: &str) -> Result<Option<Valor>, Fallo> {
        if self.aparato.info().tiene & tiene::DSD == 0 {
            return Ok(None);
        }
        let Valor::Paquete(partes) = self.evaluar("_DSD", &[])? else {
            return Err(Fallo::protocolo(format!("el _DSD de {} no es un paquete", self.aparato.ruta())));
        };
        for par in partes.chunks_exact(2) {
            let (Valor::Bytes(id), Valor::Paquete(propiedades)) = (&par[0], &par[1]) else { continue };
            if PROPIEDADES.is_none_or(|p| id[..] != p[..]) {
                continue;
            }
            for p in propiedades {
                if let Valor::Paquete(p) = p
                    && let [Valor::Texto(clave), valor] = &p[..]
                    && clave == nombre
                {
                    return Ok(Some(valor.clone()));
                }
            }
        }
        Ok(None)
    }

    fn avisar_notificaciones(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.aparato.notificaciones(avisos.puerto(), avisos.clave(aviso)?).con("AcpiAparatoOperar (notificaciones)")
    }

    fn fijar_energia(&self, estado: u8) -> Result<(), Fallo> {
        self.aparato.energia(u32::from(estado)).con("AcpiAparatoOperar (energía)")
    }

    fn despertar(&self, si: bool) -> Result<(), Fallo> {
        self.aparato.despertar(si).con("AcpiAparatoOperar (despertar)")
    }
}

/// Un rango de puertos de E/S habilitado a este proceso por el núcleo.
pub struct Puertos {
    base: u16,
    largo: u32,
    /// Lo que se suelta cuando ya no se usan.
    _guarda: Option<Box<dyn Any + Send>>,
}

impl Puertos {
    /// Los puertos `base..base + largo`; `guarda` se suelta con ellos.
    ///
    /// # Seguridad
    /// El núcleo los tiene habilitados para este proceso mientras viva `guarda`.
    pub unsafe fn habilitados(base: u16, largo: u16, guarda: Box<dyn Any + Send>) -> Puertos {
        Puertos { base, largo: u32::from(largo), _guarda: Some(guarda) }
    }

    fn en(&self, d: u16, ancho: u32) -> Result<u16, Fallo> {
        match self.base.checked_add(d) {
            Some(p) if u32::from(d) + ancho <= self.largo => Ok(p),
            _ => Err(Fallo::nuevo(Causa::Argumento, format!("{} bytes en el puerto {:#x} de un rango de {:#x}", ancho, d, self.largo))),
        }
    }
}

macro_rules! puertos_es {
    ($($leer:ident $escribir:ident $tipo:ty, $ancho:literal, $entra:literal, $sale:literal, $registro:tt;)*) => {
        impl PuertosEs for Puertos {
            fn largo(&self) -> u16 {
                u16::try_from(self.largo).unwrap_or(u16::MAX)
            }

            $(
                fn $leer(&self, d: u16) -> Result<$tipo, Fallo> {
                    let puerto = self.en(d, $ancho)?;
                    let valor: $tipo;
                    // SEGURIDAD: el núcleo habilitó estos puertos a este proceso
                    // y `en` comprobó que el acceso cae dentro.
                    unsafe { asm!($entra, in("dx") puerto, out($registro) valor, options(nomem, nostack, preserves_flags)) };
                    Ok(valor)
                }

                fn $escribir(&self, d: u16, valor: $tipo) -> Result<(), Fallo> {
                    let puerto = self.en(d, $ancho)?;
                    // SEGURIDAD: igual que al leer.
                    unsafe { asm!($sale, in("dx") puerto, in($registro) valor, options(nomem, nostack, preserves_flags)) };
                    Ok(())
                }
            )*
        }
    };
}

puertos_es! {
    leer8 escribir8 u8, 1, "in al, dx", "out dx, al", "al";
    leer16 escribir16 u16, 2, "in ax, dx", "out dx, ax", "ax";
    leer32 escribir32 u32, 4, "in eax, dx", "out dx, eax", "eax";
}
