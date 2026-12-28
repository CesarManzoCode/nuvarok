//! El cargador de módulos: los comprueba, los mapea en este proceso, los
//! arranca con su aparato y los quita.
//!
//! `Modulo::cargar` mapea el `.so` con W^X: una memoria por segmento, con una
//! manija cuyos derechos son como mucho los permisos del segmento, aplica las
//! reubicaciones y deja de solo lectura lo que ya no se escribe. Antes de correr
//! nada compara la huella de su ficha con la de este programa: con otra, los
//! tipos no tienen por qué tener la misma forma, y se rechaza.
//!
//! `Modulo::iniciar` llama al inicio del módulo y devuelve un `Cargado`: el
//! controlador junto con el módulo cuyo código usa. Al soltar el último
//! `Cargado` de un módulo se suelta su memoria, salvo que algo pueda volver a
//! llamarlo (creó algún hilo, dejó un destructor de hilo o un manejador): en ese
//! caso se queda mapeado para siempre, que cuesta memoria y no rompe nada.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::mem::{self, MaybeUninit};
use core::ops::{Deref, DerefMut};
use core::ptr;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use cargador_dinamico::elf_dinamico::{Dinamica, Imagen, reubicacion, simbolo};
use nv::interfaz::{derechos, mapeo};
use nv::sinc::Mutex;
use nv::{Memoria, memoria};
use paquete_controladores::ficha::{Leida, SECCION};
use paquete_controladores::texto_huella;

use crate::avisos::Avisos;
use crate::catalogo;
use crate::fallo::{Causa, Con, Fallo};
use crate::firmware::Firmware;
use crate::modulo::{Acta, AparatoModulo, Contexto, Diario, Entrada, Familia, Iniciar};
use crate::reglas::Identidad;
use crate::{Candidato, HUELLA};

const PAGINA: u64 = 4096;
/// Veces que se busca otro lugar si un hilo ocupó el elegido.
const INTENTOS: usize = 16;

/// Un trozo mapeado de un módulo; se desmapea al soltarlo.
struct Segmento {
    inicio: u64,
    largo: u64,
    escribible: bool,
}

impl Drop for Segmento {
    fn drop(&mut self) {
        // SEGURIDAD: el trozo es de un módulo que ya nadie usa: o no llegó a
        // cargarse, o `Modulo::drop` comprobó que nada puede volver a él.
        let _ = unsafe { memoria::desmapear(self.inicio as usize, self.largo as usize) };
    }
}

/// Un módulo mapeado en este proceso.
pub struct Modulo {
    nombre: String,
    familia: String,
    /// Vacío solo mientras se suelta.
    segmentos: Vec<Segmento>,
    inicio: u64,
    fin: u64,
    acta: Acta,
}

fn invalido(nombre: &str, texto: impl core::fmt::Display) -> Fallo {
    Fallo::protocolo(format!("el módulo «{}» no se puede cargar: {}", nombre, texto))
}

/// Un hueco para `tamano` bytes, elegido por el núcleo. Otro hilo lo puede tomar
/// antes que el módulo: mapear en una dirección fija falla si ya hay algo ahí.
fn elegir_base(tamano: u64, alineacion: u64) -> Result<u64, Fallo> {
    let fuera = || Fallo::nuevo(Causa::Protocolo, format!("un módulo de {} bytes alineado a {}", tamano, alineacion));
    let extra = alineacion.saturating_sub(PAGINA);
    let largo = tamano.checked_add(extra).and_then(|n| usize::try_from(n).ok()).ok_or_else(fuera)?;
    let (direccion, largo) = memoria::mapear_anonima(largo, mapeo::LEER).con("EspacioMapear de la reserva del módulo")?.into_raw();
    // SEGURIDAD: la reserva es una región recién mapeada que nadie usa.
    unsafe { memoria::desmapear(direccion, largo) }.con("EspacioDesmapear de la reserva del módulo")?;
    Ok((direccion as u64).checked_add(alineacion - 1).ok_or_else(fuera)? & !(alineacion - 1))
}

fn mapear(imagen: &Imagen<'_>, base: u64) -> Result<Vec<Segmento>, Fallo> {
    let mut segmentos = Vec::new();
    for p in &imagen.cargables {
        let inicio = p.direccion_virtual & !(PAGINA - 1);
        // `Imagen::leer` ya comprobó que esto no desborda.
        let largo = (p.direccion_virtual + p.tamano_memoria).div_ceil(PAGINA) * PAGINA - inicio;
        let objeto = Memoria::crear(largo).con("MemoriaCrear de un segmento")?;
        let contenido = imagen.contenido(p).unwrap_or(&[]);
        if !contenido.is_empty() {
            objeto.escribir(p.direccion_virtual - inicio, contenido).con("MemoriaEscribir de un segmento")?;
        }
        let mut permisos = mapeo::LEER;
        let mut maximos = derechos::LEER | derechos::MAPEAR;
        if p.es_escribible() {
            permisos |= mapeo::ESCRIBIR;
            maximos |= derechos::ESCRIBIR;
        }
        if p.es_ejecutable() {
            permisos |= mapeo::EJECUTAR;
            maximos |= derechos::EJECUTAR;
        }
        let reducida = Memoria::desde_manija(objeto.duplicar(maximos).con("ManijaDuplicar de un segmento")?);
        let direccion = base.wrapping_add(inicio);
        memoria::mapear_en(direccion as usize, &reducida, 0, largo as usize, permisos).con("EspacioMapear de un segmento")?;
        segmentos.push(Segmento { inicio: direccion, largo, escribible: p.es_escribible() });
    }
    Ok(segmentos)
}

fn escribible(segmentos: &[Segmento], direccion: u64) -> bool {
    segmentos.iter().any(|s| {
        s.escribible && direccion.checked_sub(s.inicio).is_some_and(|d| d.checked_add(8).is_some_and(|fin| fin <= s.largo))
    })
}

/// La dirección de un símbolo, que tiene que ser del propio módulo: un módulo
/// no usa nada de fuera, todo le llega por su contexto.
fn direccion_de(dinamica: &Dinamica<'_>, indice: u32, base: u64) -> Result<u64, String> {
    let s = dinamica.simbolo(indice).ok_or_else(|| format!("usa el símbolo {}, que no está en su tabla", indice))?;
    let nombre = dinamica.nombre(&s).unwrap_or("?");
    if s.definido() && s.tipo() == simbolo::STT_GNU_IFUNC {
        return Err(format!("«{}» es una función indirecta, que un módulo no puede tener", nombre));
    }
    if s.definido() {
        return Ok(base.wrapping_add(s.valor));
    }
    if s.union() == simbolo::STB_WEAK { Ok(0) } else { Err(format!("le falta el símbolo «{}»", nombre)) }
}

fn reubicar(dinamica: &Dinamica<'_>, segmentos: &[Segmento], base: u64) -> Result<(), String> {
    let escribir = |destino: u64, valor: u64| -> Result<(), String> {
        if !escribible(segmentos, destino) {
            return Err(format!("una reubicación en {:#x} no cae en un segmento escribible", destino.wrapping_sub(base)));
        }
        // SEGURIDAD: los 8 bytes están dentro de un segmento escribible recién
        // mapeado de este módulo, que nadie más usa todavía.
        unsafe { ptr::write_unaligned(destino as *mut u64, valor) };
        Ok(())
    };
    for direccion in dinamica.relativas_compactas() {
        let destino = base.wrapping_add(direccion);
        if !escribible(segmentos, destino) {
            return Err(format!("una reubicación en {:#x} no cae en un segmento escribible", direccion));
        }
        // SEGURIDAD: igual que en `escribir`.
        let actual = unsafe { ptr::read_unaligned(destino as *const u64) };
        escribir(destino, base.wrapping_add(actual))?;
    }
    for r in dinamica.reubicaciones() {
        let destino = base.wrapping_add(r.desplazamiento);
        let sumando = r.sumando as u64;
        match r.tipo {
            reubicacion::NINGUNA => {}
            reubicacion::RELATIVA => escribir(destino, base.wrapping_add(sumando))?,
            reubicacion::R64 => escribir(destino, direccion_de(dinamica, r.simbolo, base)?.wrapping_add(sumando))?,
            reubicacion::GLOB_DAT | reubicacion::JUMP_SLOT => escribir(destino, direccion_de(dinamica, r.simbolo, base)?)?,
            otro => return Err(format!("trae una reubicación {} ({}), que un módulo no puede tener", reubicacion::nombre(otro), otro)),
        }
    }
    Ok(())
}

impl Modulo {
    /// Carga el módulo que está en `memoria`; `nombre` es con el que se lo pidió
    /// y tiene que ser el de su ficha.
    pub fn cargar(nombre: &str, memoria: &Memoria) -> Result<Arc<Modulo>, Fallo> {
        let datos = nv::lanzar::leer_archivo(memoria).con(&format!("leer el módulo «{}» (MemoriaLeer)", nombre))?;
        let imagen = Imagen::leer(&datos, nombre).map_err(|r| invalido(nombre, r))?;
        let ficha = imagen
            .elf
            .secciones()
            .find(|s| imagen.elf.nombre_seccion(s) == Some(SECCION))
            .and_then(|s| imagen.elf.contenido_seccion(&s))
            .ok_or_else(|| invalido(nombre, format!("no tiene la sección {}", SECCION)))?;
        let ficha = Leida::leer(ficha).map_err(|t| invalido(nombre, t))?;
        if ficha.huella != HUELLA {
            return Err(invalido(
                nombre,
                format!(
                    "es de otra construcción: su huella es {} y la de este programa {}; los programas y los paquetes de controladores tienen que salir de la misma",
                    texto_huella(&ficha.huella),
                    texto_huella(&HUELLA)
                ),
            ));
        }
        if ficha.nombre != nombre {
            return Err(invalido(nombre, format!("su ficha dice que es «{}»", ficha.nombre)));
        }
        if !imagen.independiente || imagen.tls.is_some() || imagen.interprete.is_some() {
            return Err(invalido(nombre, "no es una biblioteca independiente de su posición, sin intérprete ni datos de hilo"));
        }
        let dinamica = imagen.dinamica.as_ref().ok_or_else(|| invalido(nombre, "no tiene parte dinámica"))?;
        if !dinamica.necesarias.is_empty() {
            return Err(invalido(nombre, format!("pide bibliotecas ({})", dinamica.necesarias.join(", "))));
        }
        if dinamica.init.is_some() || dinamica.init_array.is_some() || dinamica.preinit_array.is_some() {
            return Err(invalido(nombre, "tiene funciones que correr al cargarlo"));
        }
        let entrada = imagen.elf.punto_de_entrada();
        if !imagen.cargables.iter().any(|p| {
            p.es_ejecutable() && entrada >= p.direccion_virtual && entrada - p.direccion_virtual < p.tamano_archivo
        }) {
            return Err(invalido(nombre, "su entrada no está en un segmento ejecutable"));
        }

        let mut ultimo = invalido(nombre, "no hubo dónde ponerlo");
        for _ in 0..INTENTOS {
            let inicio = elegir_base(imagen.tamano(), imagen.alineacion)?;
            let base = inicio.wrapping_sub(imagen.inicio);
            let segmentos = match mapear(&imagen, base) {
                Ok(s) => s,
                Err(f) => {
                    ultimo = f.en(&format!("el módulo «{}» en {:#x}", nombre, inicio));
                    continue;
                }
            };
            reubicar(dinamica, &segmentos, base).map_err(|t| invalido(nombre, t))?;
            if let Some(r) = imagen.relro.filter(|r| r.largo != 0) {
                // SEGURIDAD: el rango es de este módulo, ya reubicado, y es lo
                // que `PT_GNU_RELRO` promete que no se escribe más.
                unsafe { memoria::proteger(base.wrapping_add(r.direccion) as usize, r.largo as usize, mapeo::LEER) }
                    .con(&format!("EspacioProteger del módulo «{}»", nombre))?;
            }
            let mut acta = MaybeUninit::<Acta>::uninit();
            // SEGURIDAD: la entrada está en un segmento ejecutable de este
            // módulo, que tiene la huella de este programa: es la que pone
            // `modulo!`, con esta firma.
            let entrar = unsafe { mem::transmute::<usize, Entrada>(base.wrapping_add(entrada) as usize) };
            // SEGURIDAD: los estáticos son los de este programa, compilados del
            // mismo código, y `acta` tiene lugar para lo que escribe.
            unsafe { entrar(nv::compartido::direccion(), acta.as_mut_ptr()) };
            // SEGURIDAD: la entrada siempre la escribe antes de volver.
            let acta = unsafe { acta.assume_init() };
            return Ok(Arc::new(Modulo {
                nombre: ficha.nombre,
                familia: ficha.familia,
                segmentos,
                inicio,
                fin: inicio + imagen.tamano(),
                acta,
            }));
        }
        Err(ultimo)
    }

    pub fn nombre(&self) -> &str {
        &self.nombre
    }

    pub fn familia(&self) -> &str {
        &self.familia
    }

    /// Dónde quedó, para ubicar una dirección de un fallo.
    pub fn rango(&self) -> (u64, u64) {
        (self.inicio, self.fin)
    }

    /// Arranca el controlador con su aparato. Corre en el hilo que llama y puede
    /// tardar (firmware, plazos del hardware).
    pub fn iniciar<F: Familia>(self: &Arc<Modulo>, contexto: Contexto) -> Result<Cargado<F>, Fallo> {
        if self.acta.cabecera.familia() != F::NOMBRE {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("el módulo «{}» es de la familia {} y se lo quiere usar como de {}", self.nombre, self.familia, F::NOMBRE),
            ));
        }
        // SEGURIDAD: `modulo!` comprobó al compilar que la función es la
        // `Iniciar` de la familia que dice la ficha, que es `F`, y la huella
        // dice que `F` es la misma de los dos lados.
        let iniciar = unsafe { mem::transmute::<*const (), Iniciar<F>>(self.acta.iniciar) };
        let controlador = iniciar(contexto)?;
        Ok(Cargado { controlador, modulo: Arc::clone(self) })
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        let queda = self.acta.hilos.load(Ordering::Acquire) != 0
            || nv::hilo::hay_llamadas_a(self.inicio as usize, self.fin as usize);
        if queda {
            // Algo puede volver a su código: no se desmapea.
            mem::forget(mem::take(&mut self.segmentos));
        }
    }
}

/// Un controlador en marcha, con el módulo cuyo código usa.
pub struct Cargado<F: Familia> {
    // El orden importa: el controlador se suelta con su código todavía mapeado.
    controlador: F::Controlador,
    modulo: Arc<Modulo>,
}

impl<F: Familia> Cargado<F> {
    pub fn modulo(&self) -> &Modulo {
        &self.modulo
    }

    /// Deja el módulo cargado mientras viva el programa. Lo pide quien reparte
    /// objetos suyos (un bus compartido) que otros hilos pueden soltar después que
    /// el controlador: su código tiene que seguir ahí.
    pub fn conservar_modulo(&self) {
        mem::forget(Arc::clone(&self.modulo));
    }
}

impl<F: Familia> Deref for Cargado<F> {
    type Target = F::Controlador;

    fn deref(&self) -> &F::Controlador {
        &self.controlador
    }
}

impl<F: Familia> DerefMut for Cargado<F> {
    fn deref_mut(&mut self) -> &mut F::Controlador {
        &mut self.controlador
    }
}

/// Los módulos cargados en este proceso: dos aparatos iguales comparten uno.
pub struct Modulos {
    cargados: Mutex<Vec<(String, Weak<Modulo>)>>,
    datos: Mutex<Vec<Dado>>,
    memorias: Mutex<Vec<MemoriaDada>>,
}

/// Algo ya leído que el servicio entrega a algunos de sus módulos.
struct Dado {
    modulos: &'static [&'static str],
    nombre: &'static str,
    datos: Vec<u8>,
}

/// Una memoria que el servicio entrega a algunos de sus módulos.
struct MemoriaDada {
    modulos: &'static [&'static str],
    nombre: &'static str,
    memoria: Memoria,
}

fn presente(cargados: &[(String, Weak<Modulo>)], nombre: &str) -> Option<Arc<Modulo>> {
    cargados.iter().find(|(n, _)| n == nombre).and_then(|(_, m)| m.upgrade())
}

impl Modulos {
    pub const fn nuevos() -> Modulos {
        Modulos { cargados: Mutex::new(Vec::new()), datos: Mutex::new(Vec::new()), memorias: Mutex::new(Vec::new()) }
    }

    /// Desde ahora los módulos de `modulos` reciben en `Contexto::datos`, con el
    /// nombre `nombre`, una copia de `datos`.
    pub fn dar_datos(&self, modulos: &'static [&'static str], nombre: &'static str, datos: Vec<u8>) {
        self.datos.tomar().push(Dado { modulos, nombre, datos });
    }

    fn datos_para(&self, modulo: &str) -> Vec<(String, Vec<u8>)> {
        self.datos
            .tomar()
            .iter()
            .filter(|d| d.modulos.contains(&modulo))
            .map(|d| (String::from(d.nombre), d.datos.clone()))
            .collect()
    }

    /// Desde ahora los módulos de `modulos` reciben en `Contexto::memorias`, con
    /// el nombre `nombre`, otra manija de `memoria`.
    pub fn dar_memoria(&self, modulos: &'static [&'static str], nombre: &'static str, memoria: Memoria) {
        self.memorias.tomar().push(MemoriaDada { modulos, nombre, memoria });
    }

    fn memorias_para(&self, modulo: &str) -> Result<Vec<(String, Memoria)>, Fallo> {
        let mut lista = Vec::new();
        for d in self.memorias.tomar().iter().filter(|d| d.modulos.contains(&modulo)) {
            let manija = d.memoria.manija().duplicar_igual().con("ManijaDuplicar de la memoria de un módulo")?;
            lista.push((String::from(d.nombre), Memoria::desde_manija(manija)));
        }
        Ok(lista)
    }

    /// El módulo `nombre`, ya cargado o cargado ahora con lo que dé `pedir`.
    pub fn tomar(&self, nombre: &str, pedir: impl FnOnce() -> Result<Memoria, Fallo>) -> Result<Arc<Modulo>, Fallo> {
        let ya = presente(&self.cargados.tomar(), nombre);
        if let Some(m) = ya {
            return Ok(m);
        }
        // Sin el candado: pedirlo puede esperar mucho.
        let memoria = pedir()?;
        let nuevo = Modulo::cargar(nombre, &memoria)?;
        let mut cargados = self.cargados.tomar();
        if let Some(m) = presente(&cargados, nombre) {
            return Ok(m);
        }
        cargados.retain(|(_, m)| m.strong_count() != 0);
        cargados.push((String::from(nombre), Arc::downgrade(&nuevo)));
        Ok(nuevo)
    }
}

/// Pila del hilo que arranca un controlador: la de un programa.
const PILA_ARRANQUE: usize = 1 << 20;

/// Lo que hace falta para arrancar el controlador de un aparato.
pub struct Pedido {
    /// Con qué nombre conoce el servicio al aparato.
    pub nombre: String,
    pub candidato: Candidato,
    pub identidad: Identidad,
    pub aparato: AparatoModulo,
    pub avisos: Avisos,
}

/// Pide el módulo de un aparato, lo carga y lo arranca en un hilo aparte, y al
/// terminar llama ahí mismo a `listo` con el resultado.
///
/// El hilo del servicio no debe esperar al catálogo: el módulo o su firmware
/// pueden estar en un disco que todavía no arranca, y quizá sea ese servicio el
/// que lo hace andar. `listo` suele poner el resultado en una cola y avisar al
/// puerto. Si el hilo no se pudo crear, `listo` no se llama y el pedido se
/// pierde con el error.
pub fn arrancar_aparte<F: Familia>(
    catalogo: Arc<catalogo::Cliente>,
    modulos: &'static Modulos,
    pedido: Pedido,
    listo: impl FnOnce(Result<Cargado<F>, Fallo>) + Send + 'static,
) -> Result<(), Fallo> {
    let nombre = pedido.nombre.clone();
    arrancar_aparte_con(catalogo, modulos, &nombre, move || Ok(pedido), listo)
}

/// Como `arrancar_aparte`, armando el pedido en ese mismo hilo: presentarse a
/// quien maneja el bus del aparato puede esperar.
pub fn arrancar_aparte_con<F: Familia>(
    catalogo: Arc<catalogo::Cliente>,
    modulos: &'static Modulos,
    nombre: &str,
    preparar: impl FnOnce() -> Result<Pedido, Fallo> + Send + 'static,
    listo: impl FnOnce(Result<Cargado<F>, Fallo>) + Send + 'static,
) -> Result<(), Fallo> {
    let hilo = format!("carga {}", nombre);
    let cuerpo = move || {
        listo(preparar().and_then(|pedido| arrancar(catalogo, modulos, pedido)));
        0
    };
    // Al soltarlo queda desprendido y su pila se libera cuando termina.
    nv::hilo::crear(&hilo, PILA_ARRANQUE, Box::new(cuerpo)).map(drop).con("crear el hilo que arranca el controlador")
}

/// Como `arrancar_aparte`, en el hilo que llama.
pub fn arrancar<F: Familia>(catalogo: Arc<catalogo::Cliente>, modulos: &Modulos, pedido: Pedido) -> Result<Cargado<F>, Fallo> {
    let Pedido { nombre, candidato, identidad, aparato, avisos } = pedido;
    let modulo = modulos.tomar(&candidato.modulo, || catalogo.modulo(&candidato.modulo, true))?;
    let diario = Diario::nuevo(&nombre);
    let contexto = Contexto {
        nombre,
        aparato,
        identidad,
        dato: candidato.dato,
        avisos,
        firmware: Firmware::de(catalogo),
        diario,
        recursos: Vec::new(),
        datos: modulos.datos_para(&candidato.modulo),
        memorias: modulos.memorias_para(&candidato.modulo)?,
    };
    modulo.iniciar::<F>(contexto).map_err(|f| f.en(&candidato.modulo))
}
