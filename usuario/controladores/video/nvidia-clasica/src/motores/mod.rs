//! El motor de gráficos: el arranque de su microcódigo, los canales y espacios
//! de los programas, las operaciones 2D, el dibujo y la recuperación de un
//! cuelgue. Investigación: I-128.
//!
//! No se enciende al arrancar el módulo sino la primera vez que alguien lo pide,
//! para que un fallo suyo no toque la pantalla.
//!
//! | Archivo | Qué es |
//! |---|---|
//! | `falcon`, `nvfw`, `acr` | los procesadores del motor, sus archivos y el arranque seguro |
//! | `gr`, `tablas`, `contexto` | poner en marcha el motor y armar el contexto gráfico |
//! | `mmu`, `canales` | espacios de direcciones y canales de PFIFO |
//! | `revisor` | qué órdenes puede mandar un programa |
//! | `dos_d` | la clase 2D |
//! | `sombreador`, `computo`, `dibujo`, `taller` | el dibujo por cómputo |
//! | `video` | qué falta para el video comprimido |
//! | `pruebas` | comprobaciones propias |

mod acr;
mod canales;
mod computo;
mod contexto;
mod dibujo;
mod dos_d;
mod falcon;
mod gr;
mod mmu;
mod nvfw;
mod pruebas;
mod revisor;
mod sombreador;
mod tablas;
mod taller;
pub mod video;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::familias::video::cuadro::Zona;
use controlador::familias::video::{Cuadro, EstadoTrabajo, FIN_CLIENTE, Formato, INICIO_CLIENTE, Motor, Que2d, Suceso, Zona2d};
use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::bios::Bios;
use crate::bios::dcb::Dcb;
use crate::chip::{Chip, Familia};
use crate::copias::Copias;
use crate::energia::Termico;
use crate::mem::Vram;
use canales::{Canal, Canales, Ordenes};
use computo::Computo;
use contexto::Comunes;
use dibujo::Imagen;
use gr::{Graficos, Placa};
use mmu::{PAGINA, Permisos};
use taller::{Obra, Taller};

pub use pruebas::{probar_dibujo, probar_operaciones};

/// Lo que se espera a un trabajo antes de darlo por colgado.
const PLAZO_US: u64 = 10_000_000;
/// Lo que se espera a que un canal se vacíe antes de quitarle memoria.
const PLAZO_VACIAR_US: u64 = 5_000_000;
/// Tiempo sin avanzar con que se da un canal por colgado.
const SIN_AVANZAR_NS: i64 = 10_000_000_000;
/// Resultados de trabajos perdidos que se recuerdan.
const FALLIDOS: usize = 1024;
/// Recuperaciones sin que nada termine entre ellas antes de dejar el motor.
const INTENTOS: u32 = 3;
/// El cliente de lo que hace el módulo por su cuenta.
const PROPIO: u32 = 0;

/// Las piezas de la gráfica que usan los motores.
pub struct Base<'a> {
    pub regs: &'a Registros,
    pub bios: &'a Bios,
    pub dcb: &'a Dcb,
    pub chip: &'a Chip,
    pub vram: &'a mut Vram,
    pub copias: &'a mut Copias,
    /// El arranque seguro le quita el ventilador al PMU.
    pub termico: &'a mut Termico,
}

/// Abre la memoria protegida de GP102 en adelante, si está cerrada.
pub fn abrir_vpr(regs: &Registros, chip: &Chip, fw: &Firmware) -> Result<bool, Fallo> {
    match nvfw::carpeta(chip.conjunto) {
        Some(c) if chip.conjunto >= 0x132 => acr::abrir_vpr(regs, fw, c),
        _ => Ok(false),
    }
}

impl<'a> Base<'a> {
    fn placa(&self) -> Placa<'a> {
        Placa { regs: self.regs, bios: self.bios, dcb: self.dcb }
    }
}

/// La memoria de un búfer del módulo.
#[derive(Clone, Copy, Debug)]
pub struct Memoria {
    pub bufer: u32,
    /// Dirección de VRAM, o de bus si es del sistema.
    pub fisica: u64,
    pub largo: u64,
    pub sistema: bool,
}

/// Una imagen de una operación 2D.
#[derive(Clone, Copy, Debug)]
pub struct Lado {
    pub memoria: Memoria,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    pub formato: Formato,
}

/// Lee de un búfer del sistema: número, desplazamiento y destino.
pub type LeerSistema<'a> = dyn Fn(u32, u64, &mut [u8]) -> Result<(), Fallo> + 'a;

#[derive(Clone, Copy)]
struct Mapa {
    memoria: Memoria,
    escribir: bool,
}

#[derive(Default)]
struct Cliente {
    /// Se abre al primer uso, y otra vez si se perdió.
    canal: Option<Canal>,
    taller: Option<Taller>,
    subcanales: revisor::Subcanales,
    /// Dirección en su espacio → qué hay.
    mapas: BTreeMap<u64, Mapa>,
    /// Último envío de `ordenar`: puede escribir lo que lee un dibujo.
    ordenado: Option<u32>,
}

#[derive(Clone, Copy)]
struct Trabajo {
    cliente: u32,
    envio: u32,
}

/// El motor en marcha.
struct Encendido {
    g: Graficos,
    canales: Canales,
    comunes: Comunes,
    computo: Computo,
    /// El canal de las operaciones 2D.
    propio: Canal,
    taller: Option<Taller>,
    /// Búferes puestos en el espacio del canal propio: dirección y largo.
    mapas: BTreeMap<u32, (u64, u64)>,
}

enum Estado {
    Apagado,
    /// No arrancó o no se pudo recuperar; se reintenta al reiniciar la gráfica,
    /// al despertar o al probarlo.
    Roto(Fallo),
    Encendido(Box<Encendido>),
}

pub struct Motores {
    fw: Firmware,
    estado: Estado,
    clientes: BTreeMap<u32, Cliente>,
    siguiente_cliente: u32,
    /// Los que no se han visto terminar.
    trabajos: BTreeMap<u64, Trabajo>,
    fallidos: BTreeMap<u64, Fallo>,
    siguiente_trabajo: u64,
    /// Motor de copia dentro del de gráficos.
    con_copias: bool,
    /// Canal → hasta dónde iba y desde cuándo.
    marcas: BTreeMap<u32, (u32, i64)>,
    intentos: u32,
    /// Lo que pasó fuera de `vigilar`.
    pendientes: Vec<Suceso>,
}

fn argumento(t: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, t)
}

fn encendido(estado: &mut Estado) -> Result<&mut Encendido, Fallo> {
    match estado {
        Estado::Encendido(e) => Ok(e),
        Estado::Roto(f) => Err(f.clone()),
        Estado::Apagado => Err(Fallo::nuevo(Causa::Suspendido, "el motor de gráficos está apagado")),
    }
}

fn sin_cliente(id: u32) -> Fallo {
    argumento(format!("no hay espacio de cliente {id}"))
}

/// Espera a que el canal no tenga nada en marcha.
fn vaciar(regs: &Registros, c: &mut Canal) -> bool {
    let ultimo = c.mandado();
    espera::hasta(PLAZO_VACIAR_US, || c.hecho(regs, ultimo))
}

impl Encendido {
    fn nuevo(b: &mut Base<'_>, fw: &Firmware) -> Result<Encendido, Fallo> {
        let regs = b.regs;
        let aparato = falcon::aparatos(regs)
            .into_iter()
            .find(|a| a.tipo == falcon::TIPO_GRAFICOS)
            .ok_or_else(|| Fallo::protocolo("la tabla del chip no tiene motor de gráficos"))?;
        let (Some(lista), Some(motor)) = (aparato.lista, aparato.motor) else {
            return Err(Fallo::protocolo(format!("el chip no dice la lista ni el número del motor de gráficos: {aparato:x?}")));
        };
        // PFIFO primero: ponerlo en marcha reinicia también lo que cuelga de él.
        let mut canales = Canales::nuevos(regs, b.chip, b.vram, b.copias, lista).map_err(|f| f.en("PFIFO"))?;
        let mut g = match Graficos::nuevo(&b.placa(), b.chip, motor, b.vram, fw) {
            Ok(g) => g,
            Err(f) => {
                canales.soltar(b.vram);
                return Err(f.en("el motor de gráficos"));
            }
        };
        let mut comunes = match Comunes::nuevos(regs, &g, b.vram) {
            Ok(c) => c,
            Err(f) => {
                g.soltar(regs, b.vram);
                canales.soltar(b.vram);
                return Err(f);
            }
        };
        let resto = Computo::nuevo(regs, b.chip, b.vram).and_then(|c| match abrir(b, &g, &mut canales, &comunes, &c) {
            Ok(canal) => Ok((c, canal)),
            Err(f) => {
                c.soltar(b.vram);
                Err(f)
            }
        });
        match resto {
            Ok((computo, propio)) => Ok(Encendido { g, canales, comunes, computo, propio, taller: None, mapas: BTreeMap::new() }),
            Err(f) => {
                comunes.soltar(b.vram);
                g.soltar(regs, b.vram);
                canales.soltar(b.vram);
                Err(f.en("el canal propio del motor de gráficos"))
            }
        }
    }

    fn soltar(mut self, b: &mut Base<'_>) {
        self.canales.cerrar(b.regs, self.propio, b.vram, b.copias);
        if let Some(t) = self.taller {
            t.soltar(b.vram);
        }
        self.computo.soltar(b.vram);
        self.g.soltar(b.regs, b.vram);
        self.comunes.soltar(b.vram);
        self.canales.soltar(b.vram);
    }

    /// Pone un búfer en el espacio del canal propio, si no estaba, y dice dónde.
    fn poner(&mut self, b: &mut Base<'_>, m: &Memoria) -> Result<u64, Fallo> {
        if let Some(&(va, _)) = self.mapas.get(&m.bufer) {
            return Ok(va);
        }
        let largo = m.largo.checked_next_multiple_of(PAGINA).ok_or_else(|| argumento(format!("búfer imposible: {m:?}")))?;
        let mut ocupados: Vec<(u64, u64)> = self.mapas.values().copied().collect();
        ocupados.sort_unstable();
        let mut va = INICIO_CLIENTE;
        for (d, l) in ocupados {
            if d - va >= largo {
                break;
            }
            va = d + l;
        }
        let p = Permisos { sistema: m.sistema, ..Permisos::COMUN };
        let e = &mut self.propio.espacio;
        if let Err(f) = e.mapear(b.regs, b.vram, va, m.fisica, largo, p).and_then(|()| e.invalidar(b.regs)) {
            e.quitar(b.vram, va, largo)?;
            return Err(f);
        }
        self.mapas.insert(m.bufer, (va, largo));
        Ok(va)
    }

    fn imagen(&mut self, b: &mut Base<'_>, l: &Lado) -> Result<Imagen, Fallo> {
        let direccion = self.poner(b, &l.memoria)?;
        Ok(Imagen { direccion, ancho: l.ancho, alto: l.alto, paso: l.paso, formato: l.formato })
    }
}

/// Un canal con el código del módulo puesto.
fn abrir(b: &mut Base<'_>, g: &Graficos, canales: &mut Canales, comunes: &Comunes, computo: &Computo) -> Result<Canal, Fallo> {
    let mut canal = canales.abrir(b.regs, g, comunes, b.vram, b.copias, false)?;
    let leer = Permisos { escribir: false, ..Permisos::COMUN };
    let r = canal
        .espacio
        .mapear(b.regs, b.vram, computo::VA_CODIGO, computo.codigo, computo::LARGO_CODIGO, leer)
        .and_then(|()| canal.espacio.invalidar(b.regs));
    match r {
        Ok(()) => Ok(canal),
        Err(f) => {
            canales.cerrar(b.regs, canal, b.vram, b.copias);
            Err(f)
        }
    }
}

impl Motores {
    pub fn nuevos(regs: &Registros, chip: &Chip, fw: Firmware) -> Motores {
        let aparatos = falcon::aparatos(regs);
        let lista = aparatos.iter().find(|a| a.tipo == falcon::TIPO_GRAFICOS).and_then(|a| a.lista);
        // En Volta el motor de copia necesita su propio subcontexto y no se hace.
        let con_copias = chip.familia < Familia::Volta
            && lista.is_some()
            && aparatos.iter().any(|a| matches!(a.tipo, 1..=3 | 0x13) && a.lista == lista);
        Motores {
            fw,
            estado: Estado::Apagado,
            clientes: BTreeMap::new(),
            siguiente_cliente: PROPIO + 1,
            trabajos: BTreeMap::new(),
            fallidos: BTreeMap::new(),
            siguiente_trabajo: 1,
            con_copias,
            marcas: BTreeMap::new(),
            intentos: 0,
            pendientes: Vec::new(),
        }
    }

    /// Los motores que aceptan órdenes; ninguno si no arrancó.
    pub fn motores(&self) -> Vec<Motor> {
        if matches!(self.estado, Estado::Roto(_)) {
            return Vec::new();
        }
        let mut v = alloc::vec![Motor::Graficos, Motor::Computo];
        if self.con_copias {
            v.push(Motor::Copias);
        }
        v
    }

    // --- Encender, apagar y recuperar -----------------------------------------------------

    pub fn encender(&mut self, b: &mut Base<'_>) -> Result<(), Fallo> {
        match &self.estado {
            Estado::Encendido(_) => return Ok(()),
            Estado::Roto(f) => return Err(f.clone()),
            Estado::Apagado => {}
        }
        if b.termico.critico() {
            return Err(Fallo::protocolo("la gráfica está demasiado caliente para encender el motor de gráficos"));
        }
        // Desde Maxwell 2 el arranque seguro usa el PMU, que cuidaba el
        // ventilador: sin poder llevarlo, el motor no se enciende.
        let tomado = if b.chip.familia >= Familia::Maxwell2 { b.termico.tomar(b.regs, b.chip) } else { Ok(()) };
        match tomado.and_then(|()| Encendido::nuevo(b, &self.fw)) {
            Ok(e) => {
                self.estado = Estado::Encendido(Box::new(e));
                Ok(())
            }
            Err(f) => {
                self.pendientes.push(Suceso::Aviso(format!("sin motor de gráficos: {}", f.texto)));
                // Las capacidades cambian: que se vuelvan a pedir.
                self.pendientes.push(Suceso::Recuperado { perdio_memoria: false });
                self.estado = Estado::Roto(f.clone());
                Err(f)
            }
        }
    }

    /// Que se vuelva a intentar si no había arrancado.
    pub fn perdonar(&mut self) {
        if matches!(self.estado, Estado::Roto(_)) {
            self.estado = Estado::Apagado;
        }
        self.intentos = 0;
    }

    /// Suelta todo lo del motor. Los espacios siguen, y sus canales se vuelven a
    /// abrir al usarlos; lo que estuviera en marcha queda como fallido.
    pub fn apagar(&mut self, b: &mut Base<'_>, motivo: &str) {
        // Lo que ya casi termina no se pierde.
        let limite = Instante::ahora().como_ns().saturating_add(PLAZO_VACIAR_US as i64 * 1000);
        while !self.trabajos.is_empty() && matches!(self.estado, Estado::Encendido(_)) && Instante::ahora().como_ns() < limite {
            self.recoger(b.regs);
            espera::pausa_us(100);
        }
        self.soltar(b, motivo);
    }

    /// `apagar` sin esperar nada.
    fn soltar(&mut self, b: &mut Base<'_>, motivo: &str) {
        let Estado::Encendido(mut e) = core::mem::replace(&mut self.estado, Estado::Apagado) else { return };
        let perdidos = core::mem::take(&mut self.trabajos);
        for t in perdidos.into_keys() {
            self.fallar(t, Fallo::protocolo(format!("el trabajo {t} se perdió: {motivo}")));
        }
        for c in self.clientes.values_mut() {
            if let Some(canal) = c.canal.take() {
                e.canales.cerrar(b.regs, canal, b.vram, b.copias);
            }
            if let Some(t) = c.taller.take() {
                t.soltar(b.vram);
            }
            c.subcanales = Default::default();
            c.ordenado = None;
        }
        self.marcas.clear();
        e.soltar(b);
    }

    /// Los espacios de los programas se fueron con la memoria de video.
    pub fn olvidar_clientes(&mut self) {
        self.clientes.clear();
    }

    fn fallar(&mut self, trabajo: u64, f: Fallo) {
        self.fallidos.insert(trabajo, f);
        while self.fallidos.len() > FALLIDOS {
            self.fallidos.pop_first();
        }
    }

    /// Reinicia el motor tras un cuelgue. Pierden su trabajo los canales
    /// `culpables` y el que lo tuviera ocupado; los demás siguen.
    fn recuperar(&mut self, b: &mut Base<'_>, motivo: &str, mut culpables: Vec<u32>) {
        let regs = b.regs;
        let Estado::Encendido(e) = &mut self.estado else { return };
        let e: &mut Encendido = e;
        let (errores, _, nombrados) = e.canales.errores(regs);
        let mut texto = format!("el motor de gráficos se reinició: {motivo}");
        if !errores.is_empty() {
            texto.push_str(&format!("; {errores}"));
        }
        texto.push_str(&format!("; {}", e.g.estado(regs)));
        culpables.extend(nombrados);
        culpables.extend(e.canales.en_el_motor(regs, e.g.motor()));
        self.intentos += 1;

        let placa = b.placa();
        let mut perdidos: Vec<u32> = Vec::new();
        let hecho = (|| -> Result<(), Fallo> {
            let mut lista: Vec<(u32, &mut Canal)> = Vec::new();
            if culpables.contains(&e.propio.id) {
                perdidos.push(PROPIO);
                lista.push((PROPIO, &mut e.propio));
                if let Some(t) = e.taller.as_mut() {
                    t.olvidar();
                }
            }
            for (&id, c) in self.clientes.iter_mut() {
                let Some(canal) = c.canal.as_mut().filter(|c| culpables.contains(&c.id)) else { continue };
                perdidos.push(id);
                lista.push((id, canal));
                if let Some(t) = c.taller.as_mut() {
                    t.olvidar();
                }
                c.subcanales = Default::default();
                c.ordenado = None;
            }
            // Lo que alcanzó a terminar cuenta.
            for (cliente, canal) in &mut lista {
                self.trabajos.retain(|_, t| t.cliente != *cliente || !canal.hecho(regs, t.envio));
            }
            e.canales.bloquear(regs, true);
            for (_, canal) in &lista {
                e.canales.parar(regs, canal, b.copias);
            }
            e.g.reiniciar(&placa, b.vram, false)?;
            for (_, canal) in &mut lista {
                canal.perder();
                e.canales.rehacer(regs, &e.g, &e.comunes, b.vram, b.copias, canal)?;
            }
            e.canales.bloquear(regs, false);
            Ok(())
        })();
        self.marcas.clear();
        let de_perdidos: Vec<u64> = self.trabajos.iter().filter(|(_, t)| perdidos.contains(&t.cliente)).map(|(&n, _)| n).collect();
        for t in de_perdidos {
            self.trabajos.remove(&t);
            self.fallar(t, Fallo::protocolo(format!("trabajo {t}: {texto}")));
        }
        let roto = match hecho {
            Ok(()) => self.intentos > INTENTOS,
            Err(f) => {
                texto.push_str(&format!("; no volvió ({}) y se apaga", f.texto));
                self.soltar(b, &texto);
                self.intentos >= INTENTOS
            }
        };
        if roto {
            texto.push_str("; se cuelga una y otra vez: no se usa más hasta reiniciar la gráfica");
            self.soltar(b, &texto);
            self.estado = Estado::Roto(Fallo::protocolo(texto.clone()));
        }
        self.pendientes.push(Suceso::Aviso(texto));
        self.pendientes.push(Suceso::Recuperado { perdio_memoria: false });
    }

    /// Se llama cada medio segundo.
    pub fn vigilar(&mut self, b: &mut Base<'_>) -> Vec<Suceso> {
        let regs = b.regs;
        self.recoger(regs);
        let mut culpables = Vec::new();
        let mut motivo = String::new();
        if let Estado::Encendido(e) = &mut self.estado {
            let e: &mut Encendido = e;
            let (texto, memoria, canales) = e.canales.errores(regs);
            if memoria.is_some() || !canales.is_empty() || e.g.con_error(regs) {
                motivo = if texto.is_empty() { String::from("avisó de un error") } else { texto };
                culpables = canales;
            } else if !texto.is_empty() {
                self.pendientes.push(Suceso::Aviso(format!("PFIFO: {texto}")));
            }
            let ahora = Instante::ahora().como_ns();
            let de_clientes = self.clientes.values_mut().filter_map(|c| c.canal.as_mut());
            for c in core::iter::once(&mut e.propio).chain(de_clientes) {
                let va = c.cumplido(regs);
                if va == c.mandado() {
                    self.marcas.remove(&c.id);
                    continue;
                }
                let marca = self.marcas.entry(c.id).or_insert((va, ahora));
                if marca.0 != va {
                    *marca = (va, ahora);
                } else if ahora.saturating_sub(marca.1) > SIN_AVANZAR_NS && motivo.is_empty() {
                    motivo = format!("el canal {} no avanza", c.id);
                    // El que estorba es el que tiene el motor.
                    culpables.push(e.canales.en_el_motor(regs, e.g.motor()).unwrap_or(c.id));
                }
            }
        }
        if !motivo.is_empty() {
            self.recuperar(b, &motivo, culpables);
        }
        core::mem::take(&mut self.pendientes)
    }

    // --- Trabajos -------------------------------------------------------------------------

    /// Quita de la lista los que ya terminaron.
    fn recoger(&mut self, regs: &Registros) {
        let Estado::Encendido(e) = &mut self.estado else { return };
        let (e, clientes): (&mut Encendido, _) = (e, &mut self.clientes);
        let antes = self.trabajos.len();
        self.trabajos.retain(|_, t| {
            let canal = match t.cliente {
                PROPIO => Some(&mut e.propio),
                id => clientes.get_mut(&id).and_then(|c| c.canal.as_mut()),
            };
            canal.is_some_and(|c| !c.hecho(regs, t.envio))
        });
        if self.trabajos.len() < antes {
            self.intentos = 0;
        }
    }

    /// Un número nuevo; sin envío, ya terminado.
    fn anotar(&mut self, regs: &Registros, cliente: u32, envio: Option<u32>) -> u64 {
        self.recoger(regs);
        let n = self.siguiente_trabajo;
        self.siguiente_trabajo += 1;
        if let Some(envio) = envio {
            self.trabajos.insert(n, Trabajo { cliente, envio });
        }
        n
    }

    pub fn estado_trabajo(&mut self, regs: &Registros, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        if trabajo == 0 || trabajo >= self.siguiente_trabajo {
            return Err(argumento(format!("no existe el trabajo {trabajo}")));
        }
        self.recoger(regs);
        Ok(match self.fallidos.get(&trabajo) {
            Some(f) => EstadoTrabajo::Fallido(f.clone()),
            None if self.trabajos.contains_key(&trabajo) => EstadoTrabajo::EnCurso,
            None => EstadoTrabajo::Terminado,
        })
    }

    /// Si el plazo del módulo vence o el motor avisa de un error, recupera.
    pub fn esperar(&mut self, b: &mut Base<'_>, trabajo: u64, plazo_us: u64) -> Result<(), Fallo> {
        let plazo_us = plazo_us.min(PLAZO_US);
        // La segunda vuelta, por si el error era de otro y este sigue.
        for _ in 0..2 {
            match self.estado_trabajo(b.regs, trabajo)? {
                EstadoTrabajo::Terminado => return Ok(()),
                EstadoTrabajo::Fallido(f) => return Err(f),
                EstadoTrabajo::EnCurso => {}
            }
            let Some(&Trabajo { cliente, envio }) = self.trabajos.get(&trabajo) else { continue };
            let e = encendido(&mut self.estado)?;
            let canal = match cliente {
                PROPIO => &mut e.propio,
                id => self.clientes.get_mut(&id).and_then(|c| c.canal.as_mut()).ok_or_else(|| sin_cliente(id))?,
            };
            let (id, mut hecho, mut error) = (canal.id, false, false);
            espera::hasta(plazo_us, || {
                hecho = canal.hecho(b.regs, envio);
                error = !hecho && e.g.con_error(b.regs);
                hecho || error
            });
            if hecho {
                continue;
            }
            if error {
                self.recuperar(b, "avisó de un error", Vec::new());
            } else if plazo_us < PLAZO_US {
                return Err(Fallo::plazo("el trabajo no terminó todavía"));
            } else {
                self.recuperar(b, &format!("el trabajo {trabajo} no termina"), alloc::vec![id]);
            }
        }
        match self.estado_trabajo(b.regs, trabajo)? {
            EstadoTrabajo::Terminado => Ok(()),
            EstadoTrabajo::Fallido(f) => Err(f),
            EstadoTrabajo::EnCurso => Err(Fallo::plazo("el trabajo no terminó todavía")),
        }
    }

    /// El último trabajo de las operaciones 2D que sigue en marcha.
    pub fn ultima_operacion(&mut self, regs: &Registros) -> Option<u64> {
        self.recoger(regs);
        self.trabajos.iter().rev().find(|(_, t)| t.cliente == PROPIO).map(|(&n, _)| n)
    }

    // --- Espacios de los programas --------------------------------------------------------

    pub fn abrir_cliente(&mut self, b: &mut Base<'_>) -> Result<u32, Fallo> {
        let id = self.siguiente_cliente;
        self.siguiente_cliente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de cliente"))?;
        self.clientes.insert(id, Cliente::default());
        if let Err(f) = self.canal(b, id) {
            self.clientes.remove(&id);
            return Err(f);
        }
        Ok(id)
    }

    /// Se asegura de que el cliente tenga su canal, con todo lo que mapeó.
    fn canal(&mut self, b: &mut Base<'_>, id: u32) -> Result<(), Fallo> {
        self.encender(b)?;
        let e = encendido(&mut self.estado)?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        if c.canal.is_some() {
            return Ok(());
        }
        let mut canal = abrir(b, &e.g, &mut e.canales, &e.comunes, &e.computo)?;
        let puestos = c
            .mapas
            .iter()
            .try_for_each(|(&va, m)| canal.espacio.mapear(b.regs, b.vram, va, m.memoria.fisica, m.memoria.largo, m.permisos()))
            .and_then(|()| canal.espacio.invalidar(b.regs));
        if let Err(f) = puestos {
            e.canales.cerrar(b.regs, canal, b.vram, b.copias);
            return Err(f);
        }
        c.canal = Some(canal);
        c.subcanales = Default::default();
        Ok(())
    }

    /// Que nada del cliente esté en marcha, recuperando el motor si hace falta.
    fn calmar(&mut self, b: &mut Base<'_>, id: u32) -> Result<(), Fallo> {
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let colgado = c.canal.as_mut().and_then(|canal| (!vaciar(b.regs, canal)).then_some(canal.id));
        if let Some(canal) = colgado {
            self.recuperar(b, &format!("lo del cliente {id} no termina"), alloc::vec![canal]);
        }
        Ok(())
    }

    pub fn cerrar_cliente(&mut self, b: &mut Base<'_>, id: u32) -> Result<(), Fallo> {
        self.calmar(b, id)?;
        self.recoger(b.regs);
        let c = self.clientes.remove(&id).ok_or_else(|| sin_cliente(id))?;
        if let (Some(canal), Estado::Encendido(e)) = (c.canal, &mut self.estado) {
            self.marcas.remove(&canal.id);
            e.canales.cerrar(b.regs, canal, b.vram, b.copias);
        }
        if let Some(t) = c.taller {
            t.soltar(b.vram);
        }
        Ok(())
    }

    pub fn mapear(&mut self, b: &mut Base<'_>, id: u32, memoria: Memoria, va: u64, escribir: bool) -> Result<(), Fallo> {
        self.canal(b, id)?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let canal = c.canal.as_mut().ok_or_else(|| sin_cliente(id))?;
        let largo = memoria.largo.checked_next_multiple_of(PAGINA).ok_or_else(|| argumento(format!("búfer imposible: {memoria:?}")))?;
        let zona = Zona::nueva(va, largo);
        let tope = FIN_CLIENTE.min(canal.espacio.fin());
        if largo == 0 || va % PAGINA != 0 || va < INICIO_CLIENTE || zona.fin().is_none_or(|f| f > tope) {
            return Err(argumento(format!("{largo:#x} bytes en {va:#x}: tienen que ir por páginas entre {INICIO_CLIENTE:#x} y {tope:#x}")));
        }
        if let Some((d, _)) = c.mapas.iter().find(|(d, m)| Zona::nueva(**d, m.memoria.largo).cruza(&zona)) {
            return Err(argumento(format!("{va:#x} se cruza con lo que ya hay en {d:#x}")));
        }
        let m = Mapa { memoria: Memoria { largo, ..memoria }, escribir };
        let e = &mut canal.espacio;
        if let Err(f) = e.mapear(b.regs, b.vram, va, memoria.fisica, largo, m.permisos()).and_then(|()| e.invalidar(b.regs)) {
            e.quitar(b.vram, va, largo)?;
            return Err(f);
        }
        c.mapas.insert(va, m);
        Ok(())
    }

    pub fn desmapear(&mut self, b: &mut Base<'_>, id: u32, va: u64) -> Result<(), Fallo> {
        self.calmar(b, id)?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let m = c.mapas.get(&va).copied().ok_or_else(|| argumento(format!("no hay nada en {va:#x}")))?;
        if let Some(canal) = c.canal.as_mut() {
            canal.espacio.quitar(b.vram, va, m.memoria.largo)?;
            canal.espacio.invalidar(b.regs)?;
        }
        c.mapas.remove(&va);
        Ok(())
    }

    /// Si algún espacio lo tiene puesto.
    pub fn en_uso(&self, bufer: u32) -> bool {
        self.clientes.values().any(|c| c.mapas.values().any(|m| m.memoria.bufer == bufer))
    }

    /// Quita un búfer del espacio de las operaciones 2D.
    pub fn soltar_bufer(&mut self, b: &mut Base<'_>, bufer: u32) -> Result<(), Fallo> {
        let usado = matches!(&self.estado, Estado::Encendido(e) if e.mapas.contains_key(&bufer));
        if !usado {
            return Ok(());
        }
        if let Some(t) = self.ultima_operacion(b.regs) {
            // Si se perdió, el motor ya lo soltó igual.
            let _ = self.esperar(b, t, PLAZO_US);
        }
        if let Estado::Encendido(e) = &mut self.estado
            && let Some((va, largo)) = e.mapas.remove(&bufer)
        {
            e.propio.espacio.quitar(b.vram, va, largo)?;
            e.propio.espacio.invalidar(b.regs)?;
        }
        Ok(())
    }

    pub fn ordenar(&mut self, b: &mut Base<'_>, id: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        if motor == Motor::Copias && !self.con_copias {
            return Err(Fallo::no_soportado("mandar órdenes al motor de copia de este chip: las copias van por el de gráficos"));
        }
        self.canal(b, id)?;
        let e = encendido(&mut self.estado)?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let canal = c.canal.as_mut().ok_or_else(|| sin_cliente(id))?;
        let mut subcanales = c.subcanales;
        let envios = revisor::revisar(b.chip, motor, &mut subcanales, palabras)?;
        c.subcanales = subcanales;
        let mut ultimo = None;
        for parte in envios {
            let n = e.canales.mandar(b.regs, b.vram, canal, parte)?;
            c.ordenado = Some(n);
            ultimo = Some(n);
        }
        Ok(self.anotar(b.regs, id, ultimo))
    }

    pub fn dibujar(&mut self, b: &mut Base<'_>, id: u32, cuadro: &Cuadro, sistema: &LeerSistema<'_>) -> Result<u64, Fallo> {
        self.canal(b, id)?;
        let e = encendido(&mut self.estado)?;
        let c = self.clientes.get_mut(&id).ok_or_else(|| sin_cliente(id))?;
        let canal = c.canal.as_mut().ok_or_else(|| sin_cliente(id))?;
        for (zona, escribe, que) in dibujo::usos(cuadro)? {
            comprobar_mapa(&c.mapas, &zona, escribe).map_err(|f| f.en(que))?;
        }
        // Los vértices los lee el procesador: que ya estén.
        if let Some(n) = c.ordenado
            && !espera::hasta(PLAZO_VACIAR_US, || canal.hecho(b.regs, n))
        {
            return Err(Fallo::plazo("lo que el programa mandó antes de dibujar no termina"));
        }
        c.ordenado = None;
        let taller = match c.taller.take() {
            Some(t) => t,
            None => Taller::nuevo(b.regs, b.vram, canal)?,
        };
        let taller = c.taller.insert(taller);
        if let Some(s) = c.subcanales.get_mut(computo::SUBCANAL_COMPUTO as usize) {
            *s = e.computo.clase;
        }
        let vram = &*b.vram;
        let mapas = &c.mapas;
        let mut leer = |va: u64, datos: &mut [u8]| leer_mapa(vram, mapas, sistema, va, datos);
        let mut obra = Obra { regs: b.regs, vram, canales: &e.canales, computo: &e.computo, canal, taller };
        let envio = obra.lanzar(|dar| dibujo::cuadro(cuadro, &mut leer, dar))?;
        Ok(self.anotar(b.regs, id, envio))
    }

    // --- Operaciones 2D -------------------------------------------------------------------

    /// Manda una operación entre dos búferes y da su trabajo. Las zonas ya están
    /// dentro de sus imágenes; `hasta` tiene el tamaño de lo que se escribe.
    pub fn operar(&mut self, b: &mut Base<'_>, que: Que2d, origen: Option<(&Lado, Zona2d)>, destino: (&Lado, Zona2d)) -> Result<u64, Fallo> {
        self.encender(b)?;
        let e = encendido(&mut self.estado)?;
        let (lado, hasta) = destino;
        let mut d = e.imagen(b, lado)?;
        d.zona()?;
        let zona = |z: &Zona2d| dos_d::Zona { x: z.x, y: z.y, ancho: z.ancho, alto: z.alto };
        let mut o = Ordenes::default();
        let envio = match (que, origen) {
            (Que2d::Llenar { color }, _) => {
                dos_d::llenar(&mut o, &d, zona(&hasta), color)?;
                e.canales.mandar(b.regs, b.vram, &mut e.propio, &o.0)?
            }
            (_, None) => return Err(argumento(String::from("la operación necesita un origen"))),
            (que, Some((l, desde))) => {
                let mut s = e.imagen(b, l)?;
                s.zona()?;
                let separadas = desde.x + desde.ancho <= hasta.x
                    || hasta.x + hasta.ancho <= desde.x
                    || desde.y + desde.alto <= hasta.y
                    || hasta.y + hasta.alto <= desde.y;
                if l.memoria.bufer == lado.memoria.bufer && !separadas {
                    return Err(argumento(String::from("el origen y el destino se pisan dentro del mismo búfer")));
                }
                match que {
                    Que2d::Mezclar { alfa } => {
                        if e.taller.is_none() {
                            e.taller = Some(Taller::nuevo(b.regs, b.vram, &mut e.propio)?);
                        }
                        let taller = e.taller.as_mut().ok_or_else(|| Fallo::protocolo("sin memoria para lanzar"))?;
                        let mut obra =
                            Obra { regs: b.regs, vram: b.vram, canales: &e.canales, computo: &e.computo, canal: &mut e.propio, taller };
                        let (de, a, tamano) = ((desde.x, desde.y), (hasta.x, hasta.y), (hasta.ancho, hasta.alto));
                        let envio = obra.lanzar(|dar| dibujo::mezcla(&s, de, &d, a, tamano, alfa, dar))?;
                        return Ok(self.anotar(b.regs, PROPIO, envio));
                    }
                    Que2d::Copiar => {
                        // Los bits tal cual: los dos lados con el mismo formato.
                        if s.formato.bytes() != d.formato.bytes() {
                            return Err(Fallo::no_soportado("copiar entre formatos de distinto tamaño"));
                        }
                        let comun = if d.formato.bytes() == 2 { Formato::Rgb565 } else { Formato::Argb8888 };
                        (s.formato, d.formato) = (comun, comun);
                    }
                    _ => {}
                }
                let bilineal = matches!(que, Que2d::Escalar { bilineal: true });
                dos_d::trasladar(&mut o, &s, zona(&desde), &d, zona(&hasta), bilineal)?;
                e.canales.mandar(b.regs, b.vram, &mut e.propio, &o.0)?
            }
        };
        Ok(self.anotar(b.regs, PROPIO, Some(envio)))
    }

    pub fn describir(&self, regs: &Registros) -> String {
        let estado = match &self.estado {
            Estado::Apagado => String::from("apagado (se enciende al primer uso)"),
            Estado::Roto(f) => format!("no se puede usar: {}", f.texto),
            Estado::Encendido(e) => e.g.describir(regs),
        };
        format!(
            "motor de gráficos: {estado}; {} espacios de programas, {} trabajos en marcha, {} perdidos",
            self.clientes.len(),
            self.trabajos.len(),
            self.fallidos.len()
        )
    }
}

impl Mapa {
    fn permisos(&self) -> Permisos {
        Permisos { sistema: self.memoria.sistema, escribir: self.escribir, privilegio: false }
    }
}

/// Que toda la zona esté en un mapa, y que se pueda escribir si hace falta.
fn comprobar_mapa(mapas: &BTreeMap<u64, Mapa>, zona: &Zona, escribe: bool) -> Result<(), Fallo> {
    let hallado = mapas.range(..=zona.direccion).next_back().filter(|(d, m)| Zona::nueva(**d, m.memoria.largo).contiene(zona));
    match hallado {
        Some((_, m)) if m.escribir || !escribe => Ok(()),
        Some(_) => Err(argumento(format!("{zona:x?} está puesto solo para leer"))),
        None => Err(argumento(format!("{zona:x?} no está dentro de un búfer del espacio"))),
    }
}

/// Lee memoria de un espacio con el procesador.
fn leer_mapa(vram: &Vram, mapas: &BTreeMap<u64, Mapa>, sistema: &LeerSistema<'_>, va: u64, datos: &mut [u8]) -> Result<(), Fallo> {
    let zona = Zona::nueva(va, datos.len() as u64);
    comprobar_mapa(mapas, &zona, false)?;
    let Some((&d, m)) = mapas.range(..=va).next_back() else { return Ok(()) };
    let dentro = va - d;
    if m.memoria.sistema {
        return sistema(m.memoria.bufer, dentro, datos);
    }
    vram.bar1().0.leer(m.memoria.fisica + dentro, datos).map_err(|e| Fallo::sistema("MemoriaLeer", e))
}
