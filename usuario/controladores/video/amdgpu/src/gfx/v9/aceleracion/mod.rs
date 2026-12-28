//! Copias, rellenos y composición 2D: por el motor de copias (SDMA), por
//! sombreadores de cómputo o por el procesador, con los mismos píxeles.
//! Declaración: `docs/declaraciones/video-aceleracion.md`.
//!
//! Quien pide una operación mantiene vivos sus búferes hasta que la valla que
//! recibe termine.

mod cpu;
mod imagen;
mod plan;
mod pm4;
mod pruebas;
mod sdma;
mod sombreadores;
mod sombreadores_rdna;
mod sombreadores_rdna3;
mod sombreadores_rdna4;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::interfaz::{Anillo, Bufer, Clase, Falla, MemoriaVideo, Motor, R, Valla};
use crate::motor::perfil::Gen;

pub use imagen::{Imagen, LADO_MAXIMO, Nv12, PASO_MAXIMO, Rect};
pub use plan::{Composicion, ConversionNv12, Filtro, Giro, Matriz, Operacion, Orientacion, pixel};
pub use pruebas::probar;

use plan::{Intermedio, Tarea};

/// De dónde salen los anillos (la gráfica en marcha, `motor::motores`).
pub trait Anillos {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo>;

    /// Generación de los motores generales; `None` son los de Renoir y Cezanne.
    fn generacion(&self) -> Option<Gen> {
        None
    }
}

/// Lo que hace falta de la gráfica en cada operación.
#[derive(Clone, Copy)]
pub struct Equipo<'a> {
    pub anillos: &'a dyn Anillos,
    pub memoria: &'a dyn MemoriaVideo,
}

/// Qué motor usar. Salvo `Automatica`, sirve para probar cada camino: si no
/// puede con el lote, es un error.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preferencia {
    #[default]
    Automatica,
    Procesador,
    Copias,
    Computo,
}

/// Paquetes para un IB, partibles solo entre un grupo y otro.
#[derive(Default)]
pub(crate) struct Ordenes {
    palabras: Vec<u32>,
    cortes: Vec<usize>,
}

impl Ordenes {
    fn poner(&mut self, palabras: &[u32]) {
        self.palabras.extend_from_slice(palabras);
    }

    fn fin_de_grupo(&mut self) {
        self.cortes.push(self.palabras.len());
    }
}

/// Capacidad de cada IB propio y cuántos hay en rotación.
const PALABRAS_IB: usize = 16384;
const RANURAS: usize = 4;
/// Plazo de las esperas que hace la propia aceleración.
const PLAZO_US: u64 = 2_000_000;
/// Hasta estos bytes de destino, el procesador tarda menos que enviar un IB.
const PEQUENO: u64 = 8192;
/// Un relleno por líneas más alto que esto va mejor por cómputo.
const FILAS_PARA_COMPUTO: u32 = 256;
/// Sitio de la marca de cada motor en el búfer de marcas.
const MARCA_COPIAS: usize = 0;
const MARCA_COMPUTO: usize = 64;

struct Ranura {
    bufer: Box<dyn Bufer>,
    en_uso: Option<(Motor, Valla)>,
}

struct Pendiente {
    numero: u64,
    motor: Motor,
    valla: Valla,
}

/// Cuántos lotes hizo cada camino.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cuenta {
    pub procesador: u64,
    pub copias: u64,
    pub computo: u64,
}

#[derive(Clone, Copy)]
enum Camino {
    Procesador,
    Motor(Motor),
}

pub struct Aceleracion {
    codigo: Box<dyn Bufer>,
    donde: pm4::Codigo,
    ranuras: Vec<Ranura>,
    turno: usize,
    marcas: Box<dyn Bufer>,
    /// Para las operaciones cuyo destino pisa su origen.
    intermedio: Option<Box<dyn Bufer>>,
    pendientes: VecDeque<Pendiente>,
    /// Número del último lote; es la valla que se entrega.
    numero: u64,
    preferencia: Preferencia,
    cuenta: Cuenta,
}

/// Memoria de sistema (barata de leer) y, si no hay, de video.
fn reservar_cualquiera(mem: &dyn MemoriaVideo, largo: usize) -> R<Box<dyn Bufer>> {
    mem.reservar(Clase::Sistema, largo, 4096).or_else(|sistema| {
        mem.reservar(Clase::Video, largo, 4096)
            .map_err(|video| Falla::nueva(format!("sin memoria para la aceleración: de sistema, {}; de video, {}", sistema, video)))
    })
}

/// Copia los sombreadores a la memoria de video, cada uno alineado a 256 y con
/// margen detrás para la lectura adelantada de instrucciones.
fn cargar_codigo(mem: &dyn MemoriaVideo, gen_: Option<Gen>) -> R<(Box<dyn Bufer>, pm4::Codigo)> {
    use {sombreadores as s, sombreadores_rdna as s1, sombreadores_rdna3 as s3, sombreadores_rdna4 as s4};
    let (lista, margen) = match gen_ {
        None | Some(Gen::G9) => ([&s::RELLENAR, &s::COPIAR, &s::COMPONER, &s::NV12], 256),
        // La lectura adelantada de RDNA llega más lejos.
        Some(Gen::G10 | Gen::G103) => ([&s1::RELLENAR, &s1::COPIAR, &s1::COMPONER, &s1::NV12], 512),
        Some(Gen::G11) => ([&s3::RELLENAR, &s3::COPIAR, &s3::COMPONER, &s3::NV12], 512),
        Some(Gen::G12) => ([&s4::RELLENAR, &s4::COPIAR, &s4::COMPONER, &s4::NV12], 512),
    };
    let mut desde = [0usize; 4];
    let mut largo = 0;
    for (k, sombreador) in lista.iter().enumerate() {
        desde[k] = largo;
        largo += (sombreador.palabras.len() * 4 + margen).next_multiple_of(256);
    }
    let bufer = mem.reservar(Clase::Video, largo, 4096)?;
    for (k, sombreador) in lista.iter().enumerate() {
        let a = bufer.puntero().wrapping_add(desde[k]).cast::<u32>();
        for (i, palabra) in sombreador.palabras.iter().enumerate() {
            // SAFETY: el búfer se reservó con sitio para todos los sombreadores.
            unsafe { a.add(i).write_volatile(*palabra) };
        }
    }
    mem.vaciar_hdp();
    // Se relee: un sombreador mal guardado cuelga el motor sin decir por qué.
    for (k, sombreador) in lista.iter().enumerate() {
        let a = bufer.puntero().wrapping_add(desde[k]).cast::<u32>();
        for (i, palabra) in sombreador.palabras.iter().enumerate() {
            // SAFETY: las mismas posiciones recién escritas.
            let leida = unsafe { a.add(i).read_volatile() };
            if leida != *palabra {
                return Err(Falla::nueva(format!(
                    "el sombreador «{}» no quedó en la memoria de video: en la palabra {} se escribió {:#010x} y se lee {:#010x}",
                    sombreador.nombre, i, palabra, leida
                )));
            }
        }
    }
    let base = bufer.direccion();
    let donde = pm4::Codigo {
        gen_,
        rellenar: base + desde[0] as u64,
        copiar: base + desde[1] as u64,
        componer: base + desde[2] as u64,
        nv12: base + desde[3] as u64,
    };
    Ok((bufer, donde))
}

impl Aceleracion {
    /// Prepara los sombreadores y los IB. Sirve aunque `gpu` no tenga ningún
    /// anillo: entonces todo va por el procesador.
    pub fn nueva<G: Anillos + ?Sized>(gpu: &G, mem: &dyn MemoriaVideo) -> R<Aceleracion> {
        let (codigo, donde) = cargar_codigo(mem, gpu.generacion())?;
        let mut ranuras = Vec::with_capacity(RANURAS);
        for _ in 0..RANURAS {
            ranuras.push(Ranura {
                bufer: reservar_cualquiera(mem, PALABRAS_IB * 4)?,
                en_uso: None,
            });
        }
        let marcas = reservar_cualquiera(mem, 4096)?;
        Ok(Aceleracion {
            codigo,
            donde,
            ranuras,
            turno: 0,
            marcas,
            intermedio: None,
            pendientes: VecDeque::new(),
            numero: 0,
            preferencia: Preferencia::Automatica,
            cuenta: Cuenta::default(),
        })
    }

    pub fn preferir(&mut self, preferencia: Preferencia) {
        self.preferencia = preferencia;
    }

    pub fn cuenta(&self) -> Cuenta {
        self.cuenta
    }

    pub fn informe(&self) -> String {
        format!(
            "aceleración: lotes por procesador {}, por copias {}, por cómputo {}; sombreadores en {:#x}; búfer intermedio {} KiB; {} envíos sin confirmar",
            self.cuenta.procesador,
            self.cuenta.copias,
            self.cuenta.computo,
            self.codigo.direccion(),
            self.intermedio.as_ref().map_or(0, |b| b.largo() / 1024),
            self.pendientes.len()
        )
    }

    /// Después de reanudar la gráfica: lo enviado antes ya no existe y la
    /// memoria de video pudo perderse.
    pub fn reanudar(&mut self, mem: &dyn MemoriaVideo) -> R<()> {
        self.pendientes.clear();
        for r in &mut self.ranuras {
            r.en_uso = None;
        }
        self.intermedio = None;
        let (codigo, donde) = cargar_codigo(mem, self.donde.gen_)?;
        self.codigo = codigo;
        self.donde = donde;
        Ok(())
    }

    pub fn llenar(&mut self, equipo: &Equipo, destino: Imagen, zona: Rect, valor: u32) -> R<Valla> {
        self.lote(equipo, &[Operacion::Llenar { destino, zona, valor }])
    }

    pub fn copiar(&mut self, equipo: &Equipo, destino: Imagen, x: i32, y: i32, origen: Imagen, zona_origen: Rect) -> R<Valla> {
        self.lote(equipo, &[Operacion::Copiar { destino, x, y, origen, zona_origen }])
    }

    /// Mezcla `zona_origen` (premultiplicada si es ARGB) sobre `(x, y)` con un
    /// alfa global.
    pub fn mezclar(&mut self, equipo: &Equipo, destino: Imagen, x: i32, y: i32, origen: Imagen, zona_origen: Rect, alfa: u8) -> R<Valla> {
        self.lote(equipo, &[Operacion::Componer(Composicion {
            destino,
            zona: Rect::nuevo(x, y, zona_origen.ancho, zona_origen.alto),
            origen,
            zona_origen,
            filtro: Filtro::Vecino,
            orientacion: Orientacion::default(),
            alfa,
            mezclar: true,
        })])
    }

    pub fn escalar(&mut self, equipo: &Equipo, destino: Imagen, zona: Rect, origen: Imagen, zona_origen: Rect, filtro: Filtro) -> R<Valla> {
        self.lote(equipo, &[Operacion::Componer(Composicion {
            destino,
            zona,
            origen,
            zona_origen,
            filtro,
            orientacion: Orientacion::default(),
            alfa: 255,
            mezclar: false,
        })])
    }

    /// Copia convirtiendo al formato del destino.
    pub fn convertir(&mut self, equipo: &Equipo, destino: Imagen, x: i32, y: i32, origen: Imagen, zona_origen: Rect) -> R<Valla> {
        self.rotar(equipo, destino, x, y, origen, zona_origen, Orientacion::default())
    }

    /// Coloca `zona_origen` en `(x, y)` girada o reflejada.
    pub fn rotar(&mut self, equipo: &Equipo, destino: Imagen, x: i32, y: i32, origen: Imagen, zona_origen: Rect, orientacion: Orientacion) -> R<Valla> {
        let de_lado = matches!(orientacion.giro, Giro::Grados90 | Giro::Grados270);
        let (ancho, alto) = if de_lado {
            (zona_origen.alto, zona_origen.ancho)
        } else {
            (zona_origen.ancho, zona_origen.alto)
        };
        self.lote(equipo, &[Operacion::Componer(Composicion {
            destino,
            zona: Rect::nuevo(x, y, ancho, alto),
            origen,
            zona_origen,
            filtro: Filtro::Vecino,
            orientacion,
            alfa: 255,
            mezclar: false,
        })])
    }

    pub fn nv12(&mut self, equipo: &Equipo, conversion: ConversionNv12) -> R<Valla> {
        self.lote(equipo, &[Operacion::Nv12(conversion)])
    }

    /// Hace las operaciones en orden. La valla termina cuando terminan todas.
    pub fn lote(&mut self, equipo: &Equipo, operaciones: &[Operacion]) -> R<Valla> {
        self.recoger(equipo);
        let necesario = operaciones.iter().map(plan::intermedio_necesario).max().unwrap_or(0);
        if necesario > self.intermedio.as_ref().map_or(0, |b| b.largo()) {
            self.esperar_todo(equipo)?;
            self.intermedio = Some(equipo.memoria.reservar(Clase::Video, necesario.next_multiple_of(0x1_0000), 4096)?);
        }
        let intermedio = self.intermedio.as_ref().map(|b| Intermedio {
            gpu: b.direccion(),
            cpu: b.puntero(),
        });
        let mut tareas = Vec::new();
        for op in operaciones {
            plan::planificar(op, &mut tareas, intermedio)?;
        }
        if tareas.is_empty() {
            return Ok(Valla(self.numero));
        }
        let camino = self.elegir(equipo, &tareas)?;
        match camino {
            Camino::Procesador => {
                self.esperar_todo(equipo)?;
                equipo.memoria.vaciar_hdp();
                self.numero += 1;
                tareas.iter().for_each(cpu::ejecutar);
                equipo.memoria.vaciar_hdp();
                self.cuenta.procesador += 1;
            }
            Camino::Motor(motor) => {
                // Un motor no ve el orden de otro: se espera antes de cambiar.
                if let Some(n) = self.pendientes.iter().rev().find(|p| p.motor != motor).map(|p| p.numero) {
                    self.esperar(equipo, Valla(n), PLAZO_US)?;
                }
                self.numero += 1;
                self.enviar(equipo, motor, &tareas)?;
                if motor == Motor::Copias {
                    self.cuenta.copias += 1;
                } else {
                    self.cuenta.computo += 1;
                }
            }
        }
        Ok(Valla(self.numero))
    }

    fn elegir(&self, equipo: &Equipo, tareas: &[Tarea]) -> R<Camino> {
        let hay = |m: Motor| equipo.anillos.anillo(m).is_some();
        let computo = [Motor::Computo, Motor::Graficos].into_iter().find(|m| hay(*m));
        let copias = hay(Motor::Copias).then_some(Motor::Copias);
        let crudas = tareas.iter().all(Tarea::cruda);
        Ok(match self.preferencia {
            Preferencia::Procesador => Camino::Procesador,
            Preferencia::Copias => {
                if !crudas {
                    return Err(Falla::nueva("el motor de copias no puede mezclar, escalar ni convertir"));
                }
                Camino::Motor(copias.ok_or_else(|| Falla::nueva("no hay anillo de copias"))?)
            }
            Preferencia::Computo => Camino::Motor(computo.ok_or_else(|| Falla::nueva("no hay anillo de cómputo ni de gráficos"))?),
            Preferencia::Automatica => {
                let bytes: u64 = tareas
                    .iter()
                    .map(|t| {
                        let (_, ancho, alto) = t.destino();
                        u64::from(ancho) * u64::from(alto) * 4
                    })
                    .sum();
                let muchas_filas = tareas.iter().any(|t| {
                    let (destino, ancho, alto) = t.destino();
                    matches!(t, Tarea::Llenar { .. }) && ancho * 4 != destino.paso && alto > FILAS_PARA_COMPUTO
                });
                let motor = if !crudas {
                    computo
                } else if muchas_filas {
                    computo.or(copias)
                } else {
                    copias.or(computo)
                };
                match motor {
                    Some(m) if bytes > PEQUENO || tareas.iter().any(Tarea::lee_video) => Camino::Motor(m),
                    _ => Camino::Procesador,
                }
            }
        })
    }

    fn enviar(&mut self, equipo: &Equipo, motor: Motor, tareas: &[Tarea]) -> R<()> {
        let copias = motor == Motor::Copias;
        let marca_en = self.marcas.direccion() + if copias { MARCA_COPIAS } else { MARCA_COMPUTO } as u64;
        let mut ordenes = Ordenes::default();
        for (k, tarea) in tareas.iter().enumerate() {
            let marca = (self.numero as u32) << 12 | (k as u32 + 1).min(0xfff);
            if copias {
                sdma::codificar(&mut ordenes, self.donde.gen_, tarea);
                sdma::marca(&mut ordenes, self.donde.gen_, marca_en, marca);
            } else {
                pm4::codificar(&mut ordenes, &self.donde, tarea);
                pm4::marca(&mut ordenes, marca_en, marca);
            }
        }
        let (relleno, nop) = if copias {
            (sdma::RELLENO_IB, sdma::NOP)
        } else {
            (pm4::RELLENO_IB, pm4::NOP)
        };
        let mut preambulo = Ordenes::default();
        if !copias {
            pm4::preparar(&mut preambulo, self.donde.gen_);
        }
        let mut ib = preambulo.palabras.clone();
        let mut desde = 0;
        for &hasta in &ordenes.cortes {
            let grupo = &ordenes.palabras[desde..hasta];
            desde = hasta;
            if ib.len() + grupo.len() > PALABRAS_IB - relleno {
                self.enviar_ib(equipo, motor, &mut ib, relleno, nop)?;
                ib.clone_from(&preambulo.palabras);
            }
            ib.extend_from_slice(grupo);
        }
        self.enviar_ib(equipo, motor, &mut ib, relleno, nop)
    }

    fn enviar_ib(&mut self, equipo: &Equipo, motor: Motor, ib: &mut Vec<u32>, relleno: usize, nop: u32) -> R<()> {
        ib.resize(ib.len().next_multiple_of(relleno), nop);
        let anillo = equipo
            .anillos
            .anillo(motor)
            .ok_or_else(|| Falla::nueva(format!("el anillo de {:?} ya no está", motor)))?;
        let turno = self.turno;
        if let Some((otro, valla)) = self.ranuras[turno].en_uso {
            let ocupado = equipo
                .anillos
                .anillo(otro)
                .ok_or_else(|| Falla::nueva(format!("el anillo de {:?} ya no está y tiene un IB sin terminar", otro)))?;
            ocupado.esperar(valla, PLAZO_US)?;
        }
        let ranura = &mut self.ranuras[turno];
        let a = ranura.bufer.puntero().cast::<u32>();
        for (i, palabra) in ib.iter().enumerate() {
            // SAFETY: `ib` no pasa de PALABRAS_IB, el tamaño del búfer.
            unsafe { a.add(i).write_volatile(*palabra) };
        }
        equipo.memoria.vaciar_hdp();
        let valla = anillo.enviar(ranura.bufer.direccion(), ib.len() as u32, 0)?;
        ranura.en_uso = Some((motor, valla));
        self.turno = (turno + 1) % RANURAS;
        self.pendientes.push_back(Pendiente {
            numero: self.numero,
            motor,
            valla,
        });
        Ok(())
    }

    /// Olvida los envíos que ya terminaron.
    fn recoger(&mut self, equipo: &Equipo) {
        while let Some(p) = self.pendientes.front() {
            if !equipo.anillos.anillo(p.motor).is_some_and(|a| a.terminada(p.valla)) {
                break;
            }
            self.pendientes.pop_front();
        }
    }

    pub fn terminada(&self, equipo: &Equipo, valla: Valla) -> bool {
        self.pendientes
            .iter()
            .take_while(|p| p.numero <= valla.0)
            .all(|p| equipo.anillos.anillo(p.motor).is_some_and(|a| a.terminada(p.valla)))
    }

    /// Espera a que termine todo hasta `valla`; después el procesador puede
    /// leer lo escrito.
    pub fn esperar(&mut self, equipo: &Equipo, valla: Valla, plazo_us: u64) -> R<()> {
        while let Some(p) = self.pendientes.front() {
            if p.numero > valla.0 {
                break;
            }
            let anillo = equipo
                .anillos
                .anillo(p.motor)
                .ok_or_else(|| Falla::nueva(format!("el anillo de {:?} ya no está", p.motor)))?;
            anillo.esperar(p.valla, plazo_us).map_err(|e| {
                let sitio = if p.motor == Motor::Copias { MARCA_COPIAS } else { MARCA_COMPUTO };
                equipo.memoria.vaciar_hdp();
                // SAFETY: las marcas están dentro del búfer de 4 KiB.
                let marca = unsafe { self.marcas.puntero().add(sitio).cast::<u32>().read_volatile() };
                Falla::nueva(format!(
                    "lote {} en {:?} sin terminar (la última tarea cumplida es la {} del lote {}): {}",
                    p.numero,
                    p.motor,
                    marca & 0xfff,
                    marca >> 12,
                    e
                ))
            })?;
            self.pendientes.pop_front();
        }
        equipo.memoria.vaciar_hdp();
        Ok(())
    }

    pub fn esperar_todo(&mut self, equipo: &Equipo) -> R<()> {
        self.esperar(equipo, Valla(self.numero), PLAZO_US)
    }
}
