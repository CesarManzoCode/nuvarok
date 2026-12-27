//! Las UART de las tarjetas PCI y PCIe: dónde están según la tarjeta, y la línea
//! de interrupción de un aparato de placa o PCI. Las usan `uart-pci` y, para las
//! tarjetas que traen además puerto paralelo en la misma función, `paralelo`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::manija::Interrupcion;
use comun_buses::puertos::de_bar;
use controlador::avisos::Avisos;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs};
use controlador::modulo::Diario;
use controlador::pci::{Registros, Vectores};
use controlador::{Causa, Con, Fallo};
use nv::Aparato;
use nv::sinc::Mutex;

use crate::motor::{Banco, BancoMemoria, BancoPuertos, Puertos, Tipo, Uart, detectar, existe};

/// Cómo reparte sus puertos una tarjeta.
#[derive(Clone, Copy, Debug)]
pub enum Forma {
    /// Un puerto por BAR.
    PorBar(&'static [u32]),
    /// Varios seguidos en un BAR, de a 8 registros, desde `primero`. Si el BAR
    /// mide menos, los que quepan.
    Seguidos { bar: u32, primero: u32, cuantos: u8 },
    /// Clase 07 00 sin tarjeta conocida: un BAR de puertos repartido de a 8, o
    /// varios BAR de 8 puertos seguidos.
    Generica,
    /// Las PCIe de Oxford dicen cuántas tienen en su memoria.
    OxfordPcie,
    /// Exar XR17C15x o XR17V35x: tantas como dice el final del identificador.
    Exar { v35x: bool },
    /// CH384 de 8 puertos: su interrupción hay que habilitarla aparte.
    Ch384Ocho,
    /// Cada puerto en su BAR y desplazamiento: `(bar, desde)`.
    Lugares(&'static [(u32, u32)]),
    /// Varios en un BAR de memoria, cada `paso` bytes desde `primero`.
    Memoria { bar: u32, primero: u32, paso: u32, cuantos: u8 },
}

pub struct Placa {
    pub puertos: Puertos,
    /// Los registros de un Exar: en 0x80 está su otra causa de interrupción.
    pub exar: Option<Arc<Registros>>,
    /// El banco con la habilitación de interrupciones del CH384 de 8 puertos.
    pub habilitacion: Option<BancoPuertos>,
}

const CH384_XINT: u16 = 0xeb;
const CH384_XINT_SI: u8 = 0x02;
const OXFORD_FIRMA: u32 = 0x0700_0200;
const OXFORD_PRIMERO: usize = 0x1000;
const OXFORD_PASO: usize = 0x200;

impl Placa {
    /// Para que cada puerto, al abrirse, despierte al servicio con el aviso `numero`.
    pub fn avisar_al_abrir(&self, avisos: &Avisos, numero: u32) -> Result<(), Fallo> {
        for (_, p) in &self.puertos.lista {
            p.avisar_al_abrir(avisos.duplicar()?, numero);
        }
        Ok(())
    }

    pub fn habilitar(&self, si: bool) {
        if let Some(b) = &self.habilitacion {
            b.escribir(CH384_XINT, if si { CH384_XINT_SI } else { 0 });
        }
    }
}

/// Un BAR, sea de puertos o de memoria.
enum Ventana {
    Puertos(Arc<Mutex<Box<dyn PuertosEs>>>),
    Memoria(Arc<Registros>),
}

impl Ventana {
    /// La ventana y cuánto mide.
    fn de(aparato: &Aparato, bar: u32) -> Result<(Ventana, u64), Fallo> {
        let (memoria, tamano) = aparato.bar(bar).con(&format!("AparatoBar({})", bar))?;
        if memoria.is_some() {
            let r = Registros::bar(aparato, bar, 8)?;
            return Ok((Ventana::Memoria(Arc::new(r)), tamano));
        }
        let p = de_bar(aparato, bar, 8)?;
        Ok((Ventana::Puertos(Arc::new(Mutex::new(p))), tamano))
    }

    fn banco(&self, desde: u32) -> Result<Box<dyn Banco>, Fallo> {
        match self {
            Ventana::Puertos(p) => {
                let base = u16::try_from(desde).map_err(|_| Fallo::protocolo("un puerto fuera del espacio de E/S"))?;
                Ok(Box::new(BancoPuertos { puertos: Arc::clone(p), base }))
            }
            Ventana::Memoria(r) => Ok(Box::new(BancoMemoria { registros: Arc::clone(r), base: desde as usize })),
        }
    }
}

/// Lo que va juntando los puertos de una tarjeta.
struct Armado<'a> {
    puertos: Puertos,
    base: u32,
    tipo: Option<Tipo>,
    diario: &'a mut Diario,
}

impl Armado<'_> {
    fn puerto(&mut self, banco: Box<dyn Banco>) {
        let lugar = self.puertos.lista.len().to_string();
        let tipo = match self.tipo {
            Some(t) => existe(banco.as_ref()).then_some(t),
            None => detectar(banco.as_ref(), false),
        };
        match tipo {
            Some(t) => {
                let uart = Uart::nueva(banco, t, self.base, false);
                self.puertos.lista.push((lugar, Arc::new(uart)));
            }
            None => self.diario.anotar(format!("el puerto serie {} de la tarjeta no contesta como una UART", lugar)),
        }
    }
}

/// Los puertos serie de una tarjeta. `base` es la velocidad con divisor 1 y
/// `tipo` el chip si la tarjeta lo dice (si no, se averigua).
pub fn armar(aparato: &Aparato, forma: Forma, base: u32, tipo: Option<Tipo>, diario: &mut Diario) -> Result<Placa, Fallo> {
    let mut a = Armado { puertos: Puertos::default(), base, tipo, diario };
    let (mut exar, mut habilitacion) = (None, None);
    match forma {
        Forma::PorBar(bars) => {
            for &bar in bars {
                let (v, _) = Ventana::de(aparato, bar)?;
                a.puerto(v.banco(0)?);
            }
        }
        Forma::Seguidos { bar, primero, cuantos } => {
            let (v, largo) = Ventana::de(aparato, bar)?;
            let caben = largo.saturating_sub(u64::from(primero)) / 8;
            for i in 0..u32::from(cuantos) {
                if u64::from(i) >= caben {
                    break;
                }
                a.puerto(v.banco(primero + 8 * i)?);
            }
        }
        Forma::Generica => generica(aparato, &mut a)?,
        Forma::OxfordPcie => {
            let r = Registros::bar(aparato, 0, OXFORD_PRIMERO + OXFORD_PASO)?;
            let firma = r.leer32(0);
            if firma != OXFORD_FIRMA {
                return Err(Fallo::nuevo(
                    Causa::NoSoportado,
                    format!("esta función de Oxford no se presenta como un bloque de UART (firma {:#010x})", firma),
                ));
            }
            let cuantos = usize::from(r.leer8(4) & 0x1f);
            if r.largo() < OXFORD_PRIMERO + cuantos * OXFORD_PASO {
                return Err(Fallo::protocolo(format!("dice tener {} UART y su BAR 0 mide {:#x}", cuantos, r.largo())));
            }
            let r = Arc::new(r);
            for i in 0..cuantos {
                a.puerto(Box::new(BancoMemoria { registros: Arc::clone(&r), base: OXFORD_PRIMERO + i * OXFORD_PASO }));
            }
        }
        Forma::Exar { v35x } => {
            let id = aparato.config_leer(2, 2).con("AparatoConfigLeer del identificador")?;
            let cuantos = (id & 0xf) as usize;
            let paso = if v35x { 0x400 } else { 0x200 };
            let r = Arc::new(Registros::bar(aparato, 0, cuantos.max(1) * paso)?);
            for i in 0..cuantos {
                a.puerto(Box::new(BancoMemoria { registros: Arc::clone(&r), base: i * paso }));
            }
            exar = Some(r);
        }
        Forma::Ch384Ocho => {
            let puertos = Arc::new(Mutex::new(de_bar(aparato, 0, CH384_XINT + 1)?));
            for i in 0..8 {
                a.puerto(Box::new(BancoPuertos { puertos: Arc::clone(&puertos), base: 8 * i }));
            }
            habilitacion = Some(BancoPuertos { puertos, base: 0 });
        }
        Forma::Lugares(lugares) => {
            let mut ventanas: Vec<(u32, Ventana)> = Vec::new();
            for &(bar, desde) in lugares {
                if !ventanas.iter().any(|(b, _)| *b == bar) {
                    match Ventana::de(aparato, bar) {
                        Ok((v, _)) => ventanas.push((bar, v)),
                        Err(f) => a.diario.anotar(format!("los puertos serie del BAR {}: {}", bar, f)),
                    }
                }
                if let Some((_, v)) = ventanas.iter().find(|(b, _)| *b == bar) {
                    a.puerto(v.banco(desde)?);
                }
            }
        }
        Forma::Memoria { bar, primero, paso, cuantos } => {
            let (primero, paso) = (primero as usize, paso as usize);
            let r = Arc::new(Registros::bar(aparato, bar, primero + paso * usize::from(cuantos))?);
            for i in 0..usize::from(cuantos) {
                a.puerto(Box::new(BancoMemoria { registros: Arc::clone(&r), base: primero + i * paso }));
            }
        }
    }
    let placa = Placa { puertos: a.puertos, exar, habilitacion };
    placa.habilitar(true);
    Ok(placa)
}

/// Las SIIG arrancan con el reloj de 115200: se les pone el suyo antes de
/// hablarles. Las de la serie 10x en un registro de su BAR 0; las 20x en la
/// configuración PCI, puerto por puerto.
pub fn preparar_siig(aparato: &Aparato, diario: &mut Diario) {
    let hecho = (|| -> Result<(), Fallo> {
        let modelo = aparato.config_leer(2, 2).con("AparatoConfigLeer del identificador")? as u16;
        match modelo & 0xff00 {
            0x1000 => {
                let mascara = match modelo & 0xfff8 {
                    0x1000 => 0xffdf,
                    0x1030 => 0xf7ff,
                    _ => 0xfffb,
                };
                let r = Registros::bar(aparato, 0, 0x80)?;
                r.escribir16(0x28, r.leer16(0x28) & mascara);
                // Que la escritura llegue antes de seguir.
                let _ = r.leer16(0x28);
            }
            0x2000 => {
                let dos = matches!(modelo & 0xfffc, 0x2030 | 0x2060);
                for registro in [0x6f, 0x73].into_iter().take(if dos { 2 } else { 1 }) {
                    let v = aparato.config_leer(registro, 1).con("AparatoConfigLeer del reloj")?;
                    aparato.config_escribir(registro, 1, v & !0x10).con("AparatoConfigEscribir del reloj")?;
                }
            }
            _ => {}
        }
        Ok(())
    })();
    if let Err(f) = hecho {
        diario.anotar(format!("no se pudo poner el reloj de la tarjeta SIIG: {}", f));
    }
}

fn generica(aparato: &Aparato, a: &mut Armado<'_>) -> Result<(), Fallo> {
    let (mut de_memoria, mut de_puertos) = (0, Vec::new());
    for bar in 0..6 {
        match aparato.bar(bar) {
            Ok((Some(_), tamano)) if tamano > 0 => de_memoria += 1,
            Ok((None, tamano)) if tamano > 0 => de_puertos.push((bar, tamano)),
            _ => {}
        }
    }
    if de_memoria <= 1
        && let [(bar, tamano)] = de_puertos[..]
    {
        let (v, _) = Ventana::de(aparato, bar)?;
        for i in 0..(tamano / 8).min(32) as u32 {
            a.puerto(v.banco(8 * i)?);
        }
        return Ok(());
    }
    let ocho: Vec<u32> = de_puertos.iter().filter(|(_, t)| *t == 8).map(|(b, _)| *b).collect();
    let seguidos = ocho.windows(2).all(|p| p[1] == p[0] + 1);
    if ocho.len() > 1 && seguidos {
        for bar in ocho {
            let (v, _) = Ventana::de(aparato, bar)?;
            a.puerto(v.banco(0)?);
        }
        return Ok(());
    }
    Err(Fallo::nuevo(
        Causa::NoSoportado,
        String::from("la tarjeta es de clase puerto serie, pero sus BAR no dicen dónde están las UART"),
    ))
}

/// Por dónde avisa el aparato.
pub enum Linea {
    /// Sin interrupción: se mira.
    Ninguna,
    Placa(Interrupcion),
    Pci(Vectores),
}

impl Linea {
    /// La de un aparato PCI, atada al aviso `numero`.
    pub fn pci(aparato: &Aparato, avisos: &Avisos, numero: u32, diario: &mut Diario) -> Linea {
        // Las MSI son una escritura del aparato en memoria.
        if let Err(e) = aparato.bus_maestro(true) {
            diario.anotar(format!("no se pudo dar el bus al aparato: {}", e.nombre()));
        }
        match Vectores::pedir(aparato, avisos, numero, 1, 1) {
            Ok(v) => Linea::Pci(v),
            Err(f) => {
                diario.anotar(format!("sin interrupción ({}): los puertos se miran cada milisegundo", f));
                Linea::Ninguna
            }
        }
    }

    /// La de un aparato del ACPI.
    pub fn acpi(aparato: &dyn AparatoAcpi, avisos: &Avisos, numero: u32, diario: &mut Diario) -> Linea {
        let hecho = comun_buses::acpi::interrupcion(aparato).and_then(|i| match i {
            Some(irq) => avisos.vincular(numero, &irq).map(|()| Linea::Placa(irq)),
            None => Ok(Linea::Ninguna),
        });
        match hecho {
            Ok(l) => l,
            Err(f) => {
                diario.anotar(format!("sin interrupción ({}): el puerto se mira cada milisegundo", f));
                Linea::Ninguna
            }
        }
    }

    pub fn hay(&self) -> bool {
        !matches!(self, Linea::Ninguna)
    }

    pub fn nombre(&self) -> &'static str {
        match self {
            Linea::Ninguna => "sin interrupción",
            Linea::Placa(_) => "interrupción de placa",
            Linea::Pci(v) => v.nombre(),
        }
    }

    pub fn confirmar(&self) -> Result<(), Fallo> {
        match self {
            Linea::Ninguna => Ok(()),
            Linea::Placa(irq) => irq.confirmar().con("InterrupcionConfirmar"),
            Linea::Pci(v) => v.confirmar(0),
        }
    }
}
