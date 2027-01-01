//! Contrato del escritorio (punto 20, D-015 y D-019) con sus programas, y su
//! cliente. Una ventana es un objeto de memoria con píxeles ARGB (alfa sin
//! premultiplicar) que el programa dibuja y presenta; el escritorio pone el
//! marco, el lugar y los efectos que diga la configuración.

use alloc::string::String;
use core::sync::atomic::{AtomicI64, Ordering};

use biblioteca as nv;
use nv::interfaz::Instante;
use nv::medir::{self, Tabla, dibujar, nota};
use nv::{Canal, Error, Memoria};

use crate::codec::{Escritor, Lector};
use crate::llamar::{Conexion, R};
use crate::terminal::Tecla;

pub const NOMBRE_ARCHIVO: &str = "escritorio.elf";
/// Los programas con ventana del sistema; el primer argumento dice cuál:
/// `terminal`, `archivos`, `editor` (con una ruta), `monitor`.
pub const NOMBRE_APLICACIONES: &str = "aplicaciones.elf";

pub mod orden {
    /// Texto título, `u32` ancho, `u32` alto, `u32` `opcion::*`; adjunta el
    /// canal por el que llegan los `Suceso` → `u32` ventana, `u32` ancho y `u32` alto que le tocan.
    pub const CREAR: u32 = 1;
    /// `u32` ventana, `u32` ancho, `u32` alto, cuatro `u32` del rectángulo que
    /// cambió (x, y, ancho, alto); adjunta la memoria si es otra que la última.
    /// El escritorio ya terminó de leerla cuando contesta.
    pub const PRESENTAR: u32 = 2;
    /// `u32` ventana, texto.
    pub const TITULO: u32 = 3;
    /// `u32` ventana.
    pub const CERRAR: u32 = 4;
    /// → `Tema`.
    pub const TEMA: u32 = 5;
    /// Texto.
    pub const COPIAR: u32 = 6;
    /// → texto.
    pub const PEGAR: u32 = 7;
    /// Textos título y cuerpo: un aviso a la vista unos segundos. Puede seguir
    /// con texto aplicación, `u32` urgencia, textos categoría e icono, `i32`
    /// progreso (-1), texto etiqueta, `i32` milisegundos (-1), textos acciones
    /// `id=Rótulo`, `u32` el que reemplaza, y adjuntar el canal por el que se
    /// dice la acción elegida y cuándo se cerró (`cierre_de_aviso`) → `u32` número.
    pub const AVISAR: u32 = 8;
    /// `u32` madre, `i32` x, `i32` y (desde la esquina del contenido de la
    /// madre), `u32` ancho, `u32` alto, `u32` `opcion::*`; adjunta el canal de
    /// sucesos → `u32` ventana. Una ventana hija: sin marco, encima de todo lo
    /// de su madre, puede salirse de ella y se va con ella.
    pub const CREAR_HIJA: u32 = 9;
    /// `u32` ventana hija, `i32` x, `i32` y.
    pub const COLOCAR: u32 = 10;
    /// → `Monitor`.
    pub const PANTALLA: u32 = 11;
    /// `u32` ventana → `i32` x, `i32` y, `u32` ancho, `u32` alto de su
    /// contenido en la pantalla.
    pub const LUGAR: u32 = 12;
    /// `u32` ventana, `u32` `cursor::*`; con `cursor::IMAGEN` siguen `i32` punta
    /// x, `i32` punta y, `u32` ancho, `u32` alto (hasta 64) y se adjunta la
    /// memoria ARGB. El puntero que se ve sobre el contenido de esa ventana.
    pub const CURSOR: u32 = 13;
    /// `u32` ventana, `u32` `captura::*`.
    pub const CAPTURAR: u32 = 14;
    /// `u32` ventana, `u32` `cambio::*`.
    pub const CAMBIAR: u32 = 15;
    /// `u32` ventana, `u32` lados (1 izquierda, 2 derecha, 4 arriba, 8 abajo;
    /// 0 = moverla): el botón que está apretado sobre ella pasa a arrastrarla.
    pub const ARRASTRAR: u32 = 16;
    /// Sale del escritorio; si hay más ventanas que la de quien lo pide, antes
    /// le pregunta a la persona. Contesta sin esperar a que decida.
    pub const SALIR: u32 = 17;
    /// `u32` número: quita un aviso que puso este mismo programa. Si ya no está, nada.
    pub const QUITAR_AVISO: u32 = 18;

    /// `u32` ventana, textos programa y distribución: de quién es una ventana de
    /// Linux (`WM_CLASS`, `app_id`). Es lo que miran las reglas.
    pub const IDENTIFICAR: u32 = 40;
    /// Texto qué (`ventanas`, `opcion borde.grosor`…), `u32` JSON (0 o 1), `u32`
    /// desde → `u32` bytes en total, texto con lo que sigue a `desde`. Con 0 se
    /// vuelve a preguntar; con otro, sigue la respuesta anterior.
    pub const CONSULTAR: u32 = 41;
    /// Texto: una acción, escrita como en un atajo.
    pub const ACCION: u32 = 42;
    /// Textos clave y valor: rige ya y hasta `recargar`, sin escribirse.
    pub const OPCION: u32 = 43;
    /// Textos: los nombres de los sucesos que se quieren (ninguno: todos); adjunta
    /// el canal por el que llegan (`SucesoDelEscritorio`).
    pub const SUSCRIBIR: u32 = 44;
    /// `u32` ventana, `u32` 0 o 1: mientras tenga el foco, los atajos del
    /// escritorio le llegan a ella (máquinas virtuales, escritorios remotos).
    pub const PEDIR_ATAJOS: u32 = 45;
}

/// Por qué se cerró un aviso.
pub mod cierre_de_aviso {
    pub const VENCIO: u32 = 1;
    pub const LA_PERSONA: u32 = 2;
    pub const EL_PROGRAMA: u32 = 3;
    /// No cupo, o no se llegó a mostrar.
    pub const OTRO: u32 = 4;
}

pub mod opcion {
    /// Tamaño fijo y flotante.
    pub const DIALOGO: u32 = 1 << 0;
    /// Quien la crea muestra ventanas de otros programas: cerrarla a la fuerza
    /// nunca termina su proceso.
    pub const SIN_TERMINAR: u32 = 1 << 1;
    /// Sin borde ni título: todo el marco es del programa.
    pub const SIN_MARCO: u32 = 1 << 2;
    /// Hija: un clic fuera de ella y de su madre le pide cerrarse.
    pub const AGARRE: u32 = 1 << 3;
}

/// El puntero sobre una ventana (`orden::CURSOR`).
pub mod cursor {
    pub const FLECHA: u32 = 0;
    pub const OCULTO: u32 = 1;
    pub const TEXTO: u32 = 2;
    pub const MANO: u32 = 3;
    pub const ESPERA: u32 = 4;
    pub const PROHIBIDO: u32 = 5;
    pub const CRUZ: u32 = 6;
    pub const MOVER: u32 = 7;
    pub const HORIZONTAL: u32 = 8;
    pub const VERTICAL: u32 = 9;
    pub const DIAGONAL_PRINCIPAL: u32 = 10;
    pub const DIAGONAL_CONTRARIA: u32 = 11;
    pub const IMAGEN: u32 = 12;
}

/// Qué pasa con el ratón mientras la ventana tiene el foco (`orden::CAPTURAR`).
pub mod captura {
    pub const NINGUNA: u32 = 0;
    /// El puntero se queda quieto y oculto; llegan `Suceso::Movimiento`.
    pub const FIJAR: u32 = 1;
    /// El puntero no sale del contenido.
    pub const CONFINAR: u32 = 2;
    /// Se suma a las otras: además, avisar cuánto se movió el ratón.
    pub const RELATIVO: u32 = 4;
}

/// Lo que un programa pide para su ventana (`orden::CAMBIAR`).
pub mod cambio {
    pub const COMPLETA: u32 = 1;
    pub const NO_COMPLETA: u32 = 2;
    pub const MINIMIZAR: u32 = 3;
    /// Traerla a la vista con el foco.
    pub const ENFOCAR: u32 = 4;
}

/// Bits de `Suceso::Estado`.
pub mod estado {
    pub const COMPLETA: u32 = 1 << 0;
    pub const MINIMIZADA: u32 = 1 << 1;
    /// En el mosaico: el tamaño lo pone el escritorio.
    pub const TESELADA: u32 = 1 << 2;
}

/// La pantalla donde están las ventanas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    pub ancho: u32,
    pub alto: u32,
    pub refresco_mhz: u32,
}

/// Lo que un programa necesita para verse como el resto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tema {
    pub fondo: u32,
    pub texto: u32,
    pub tenue: u32,
    pub acento: u32,
    /// Fondo de lo elegido y de los botones.
    pub realce: u32,
    pub error: u32,
    /// Escala del texto (1 a 4): cada carácter mide 8×16 por ella.
    pub escala: u32,
    /// Radio de las esquinas de botones y campos.
    pub radio: u32,
}

impl Tema {
    pub fn escribir(&self, e: &mut Escritor) {
        for v in [self.fondo, self.texto, self.tenue, self.acento, self.realce, self.error, self.escala, self.radio] {
            e.u32(v);
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Tema, Error> {
        Ok(Tema {
            fondo: l.u32()?,
            texto: l.u32()?,
            tenue: l.u32()?,
            acento: l.u32()?,
            realce: l.u32()?,
            error: l.u32()?,
            escala: l.u32()?,
            radio: l.u32()?,
        })
    }
}

/// Lo que le pasa a una ventana. Las posiciones son dentro de ella.
#[derive(Clone, Debug, PartialEq)]
pub enum Suceso {
    Tecla(Tecla),
    /// x, y, botones presionados (`usb::boton`), los que cambiaron.
    Raton { x: i32, y: i32, botones: u32, cambiados: u32 },
    /// Renglones: positivo hacia arriba.
    Rueda { x: i32, y: i32, pasos: i32 },
    /// El puntero salió de la ventana.
    Fuera,
    /// Mide otra cosa: hay que presentarla de ese tamaño.
    Tamano { ancho: u32, alto: u32 },
    Foco(bool),
    /// Le piden cerrarse; ella decide cuándo.
    Cerrar,
    /// Cambió la configuración que da `TEMA`.
    Tema,
    /// El ratón se movió esto (solo con `captura::*`).
    Movimiento { dx: i32, dy: i32 },
    /// Bits de `estado::*`, cuando cambian.
    Estado(u32),
    /// Empezó o dejó de tener efecto lo pedido con `CAPTURAR`.
    Captura(bool),
    /// Lo que un método de entrada lleva compuesto y todavía no escribe; vacío,
    /// nada.
    Preedicion(alloc::string::String),
}

impl Suceso {
    pub fn bytes(&self) -> alloc::vec::Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Suceso::Tecla(t) => {
                e.u32(1);
                t.escribir(&mut e);
            }
            Suceso::Raton { x, y, botones, cambiados } => {
                e.u32(2).i32(*x).i32(*y).u32(*botones).u32(*cambiados);
            }
            Suceso::Rueda { x, y, pasos } => {
                e.u32(3).i32(*x).i32(*y).i32(*pasos);
            }
            Suceso::Fuera => {
                e.u32(4);
            }
            Suceso::Tamano { ancho, alto } => {
                e.u32(5).u32(*ancho).u32(*alto);
            }
            Suceso::Foco(si) => {
                e.u32(6).u32(u32::from(*si));
            }
            Suceso::Cerrar => {
                e.u32(7);
            }
            Suceso::Tema => {
                e.u32(8);
            }
            Suceso::Movimiento { dx, dy } => {
                e.u32(9).i32(*dx).i32(*dy);
            }
            Suceso::Estado(bits) => {
                e.u32(10).u32(*bits);
            }
            Suceso::Captura(si) => {
                e.u32(11).u32(u32::from(*si));
            }
            Suceso::Preedicion(t) => {
                e.u32(12).texto(t);
            }
        }
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<Suceso, Error> {
        ULTIMO.store(medir::ahora(), Ordering::Relaxed);
        let mut l = Lector(datos);
        Ok(match l.u32()? {
            1 => Suceso::Tecla(Tecla::leer(&mut l)?),
            2 => Suceso::Raton { x: l.i32()?, y: l.i32()?, botones: l.u32()?, cambiados: l.u32()? },
            3 => Suceso::Rueda { x: l.i32()?, y: l.i32()?, pasos: l.i32()? },
            4 => Suceso::Fuera,
            5 => Suceso::Tamano { ancho: l.u32()?, alto: l.u32()? },
            6 => Suceso::Foco(l.u32()? != 0),
            7 => Suceso::Cerrar,
            8 => Suceso::Tema,
            9 => Suceso::Movimiento { dx: l.i32()?, dy: l.i32()? },
            10 => Suceso::Estado(l.u32()?),
            11 => Suceso::Captura(l.u32()? != 0),
            12 => Suceso::Preedicion(l.texto()?),
            _ => return Err(Error::FormatoInvalido),
        })
    }
}

/// Cuándo leyó este programa su último suceso, si se mide.
static ULTIMO: AtomicI64 = AtomicI64::new(0);
/// Lo que tarda en dibujar y en entregar sus ventanas.
static DIBUJAR: Tabla<{ dibujar::TOTAL }> = Tabla::nueva(nota::DIBUJAR);
/// Lo que se entrega después de esto no lo pidió el último suceso.
const VIEJO_NS: u64 = 1_000_000_000;

/// Una ventana de este programa.
#[derive(Debug)]
pub struct Ventana {
    pub id: u32,
    pub ancho: u32,
    pub alto: u32,
    pub sucesos: Canal,
}

impl Ventana {
    /// Espera el suceso siguiente (y anota el tamaño nuevo si es ese).
    pub fn esperar(&mut self, plazo: Instante) -> Result<Suceso, Error> {
        let s = Suceso::leer(&self.sucesos.esperar_mensaje(plazo)?.datos)?;
        if let Suceso::Tamano { ancho, alto } = s {
            (self.ancho, self.alto) = (ancho, alto);
        }
        Ok(s)
    }
}

#[derive(Debug)]
pub struct Escritorio(pub Conexion);

/// Lo de un aviso; lo que no se diga va vacío.
#[derive(Clone, Copy, Debug, Default)]
pub struct DetalleDeAviso<'a> {
    pub titulo: &'a str,
    pub cuerpo: &'a str,
    pub aplicacion: &'a str,
    /// 0 baja, 1 normal, 2 crítica.
    pub urgencia: u32,
    pub categoria: &'a str,
    /// Una ruta o el nombre de un icono.
    pub icono: &'a str,
    /// De 0 a 100: sale una barra.
    pub progreso: Option<u32>,
    /// Con la misma etiqueta del mismo programa, reemplaza.
    pub etiqueta: &'a str,
    pub duracion_ms: Option<u32>,
    /// `identificador=Rótulo`.
    pub acciones: &'a [&'a str],
    pub reemplaza: u32,
}

impl Escritorio {
    pub fn nuevo(canal: Canal) -> Escritorio {
        Escritorio(Conexion::nueva(canal))
    }

    pub fn crear(&self, titulo: &str, ancho: u32, alto: u32, opciones: u32) -> R<Ventana> {
        let (sucesos, suyo) = Canal::crear()?;
        let v = self.0.pedir(orden::CREAR, Escritor::default().texto(titulo).u32(ancho).u32(alto).u32(opciones), &[&suyo])?;
        let mut l = v.lector();
        Ok(Ventana { id: l.u32()?, ancho: l.u32()?, alto: l.u32()?, sucesos })
    }

    /// `memoria` mide al menos `ancho * alto * 4`; se pasa solo cuando es otra.
    pub fn presentar(&self, v: &Ventana, memoria: Option<&Memoria>, ancho: u32, alto: u32, cambio: [u32; 4]) -> R<()> {
        let mut e = Escritor::default();
        e.u32(v.id).u32(ancho).u32(alto);
        for c in cambio {
            e.u32(c);
        }
        if let Some(ns) = medir::desde(ULTIMO.swap(0, Ordering::Relaxed)).filter(|ns| *ns < VIEJO_NS) {
            DIBUJAR.sumar(dibujar::DIBUJA, ns);
        }
        let desde = medir::ahora();
        let r = match memoria {
            Some(m) => self.0.pedir(orden::PRESENTAR, &e, &[m]),
            None => self.0.pedir(orden::PRESENTAR, &e, &[]),
        };
        if let Some(ns) = medir::desde(desde) {
            DIBUJAR.sumar(dibujar::ENTREGA, ns);
        }
        r.map(drop)
    }

    /// Una hija de `madre` en `(x, y)` desde la esquina de su contenido.
    pub fn crear_hija(&self, madre: u32, x: i32, y: i32, ancho: u32, alto: u32, opciones: u32) -> R<Ventana> {
        let (sucesos, suyo) = Canal::crear()?;
        let mut e = Escritor::default();
        e.u32(madre).i32(x).i32(y).u32(ancho).u32(alto).u32(opciones);
        let v = self.0.pedir(orden::CREAR_HIJA, &e, &[&suyo])?;
        Ok(Ventana { id: v.lector().u32()?, ancho, alto, sucesos })
    }

    pub fn colocar(&self, ventana: u32, x: i32, y: i32) -> R<()> {
        self.0.pedir(orden::COLOCAR, Escritor::default().u32(ventana).i32(x).i32(y), &[]).map(drop)
    }

    pub fn pantalla(&self) -> R<Monitor> {
        let v = self.0.orden(orden::PANTALLA)?;
        let mut l = v.lector();
        Ok(Monitor { ancho: l.u32()?, alto: l.u32()?, refresco_mhz: l.u32()? })
    }

    /// x, y, ancho y alto del contenido de la ventana en la pantalla.
    pub fn lugar(&self, ventana: u32) -> R<(i32, i32, u32, u32)> {
        let v = self.0.pedir(orden::LUGAR, Escritor::default().u32(ventana), &[])?;
        let mut l = v.lector();
        Ok((l.i32()?, l.i32()?, l.u32()?, l.u32()?))
    }

    /// El puntero sobre esa ventana: una forma de `cursor::*`.
    pub fn cursor(&self, ventana: u32, forma: u32) -> R<()> {
        self.0.pedir(orden::CURSOR, Escritor::default().u32(ventana).u32(forma), &[]).map(drop)
    }

    /// El puntero sobre esa ventana como una imagen ARGB de hasta 64×64.
    pub fn cursor_imagen(&self, ventana: u32, punta: (i32, i32), ancho: u32, alto: u32, memoria: &Memoria) -> R<()> {
        let mut e = Escritor::default();
        e.u32(ventana).u32(cursor::IMAGEN).i32(punta.0).i32(punta.1).u32(ancho).u32(alto);
        self.0.pedir(orden::CURSOR, &e, &[memoria]).map(drop)
    }

    pub fn capturar(&self, ventana: u32, modo: u32) -> R<()> {
        self.0.pedir(orden::CAPTURAR, Escritor::default().u32(ventana).u32(modo), &[]).map(drop)
    }

    pub fn cambiar(&self, ventana: u32, que: u32) -> R<()> {
        self.0.pedir(orden::CAMBIAR, Escritor::default().u32(ventana).u32(que), &[]).map(drop)
    }

    pub fn arrastrar(&self, ventana: u32, lados: u32) -> R<()> {
        self.0.pedir(orden::ARRASTRAR, Escritor::default().u32(ventana).u32(lados), &[]).map(drop)
    }

    pub fn titulo(&self, v: &Ventana, titulo: &str) -> R<()> {
        self.0.pedir(orden::TITULO, Escritor::default().u32(v.id).texto(titulo), &[]).map(drop)
    }

    pub fn cerrar(&self, v: Ventana) -> R<()> {
        self.0.pedir(orden::CERRAR, Escritor::default().u32(v.id), &[]).map(drop)
    }

    pub fn tema(&self) -> R<Tema> {
        Ok(Tema::leer(&mut self.0.orden(orden::TEMA)?.lector())?)
    }

    pub fn copiar(&self, texto: &str) -> R<()> {
        self.0.pedir(orden::COPIAR, Escritor::default().texto(texto), &[]).map(drop)
    }

    pub fn pegar(&self) -> R<String> {
        Ok(self.0.orden(orden::PEGAR)?.lector().texto()?)
    }

    pub fn salir(&self) -> R<()> {
        self.0.orden(orden::SALIR).map(drop)
    }

    pub fn avisar(&self, titulo: &str, cuerpo: &str) -> R<()> {
        self.0.pedir(orden::AVISAR, Escritor::default().texto(titulo).texto(cuerpo), &[]).map(drop)
    }

    /// Un aviso con todo lo que puede llevar. Da su número, con el que otro lo
    /// reemplaza. Por `respuesta` llega (`u32` número, texto, `u32`) la acción que
    /// se elija, con un 0, o que se cerró: texto vacío y `cierre_de_aviso::*`.
    pub fn avisar_con(&self, a: &DetalleDeAviso<'_>, respuesta: Option<&Canal>) -> R<u32> {
        let mut e = Escritor::default();
        e.texto(a.titulo).texto(a.cuerpo).texto(a.aplicacion).u32(a.urgencia).texto(a.categoria).texto(a.icono);
        e.i32(a.progreso.map_or(-1, |p| p.min(100) as i32)).texto(a.etiqueta);
        e.i32(a.duracion_ms.map_or(-1, |d| d.min(600_000) as i32));
        e.textos(a.acciones).u32(a.reemplaza);
        let adjuntas: alloc::vec::Vec<_> = respuesta.iter().map(|c| c.manija()).collect();
        let v = self.0.pedir(orden::AVISAR, &e, &adjuntas)?;
        let numero = v.lector().u32()?;
        Ok(numero)
    }

    pub fn quitar_aviso(&self, numero: u32) -> R<()> {
        self.0.pedir(orden::QUITAR_AVISO, Escritor::default().u32(numero), &[]).map(drop)
    }

    /// De quién es una ventana, si no es del programa que la creó.
    pub fn identificar(&self, ventana: u32, programa: &str, distribucion: &str) -> R<()> {
        self.0.pedir(orden::IDENTIFICAR, Escritor::default().u32(ventana).texto(programa).texto(distribucion), &[]).map(drop)
    }

    /// Lo que hay en el escritorio, en texto o en JSON.
    pub fn consultar(&self, que: &str, json: bool) -> R<String> {
        let mut todo = String::new();
        loop {
            let mut e = Escritor::default();
            e.texto(que).u32(u32::from(json)).u32(todo.len() as u32);
            let v = self.0.pedir(orden::CONSULTAR, &e, &[])?;
            let mut l = v.lector();
            let total = l.u32()? as usize;
            let parte = l.texto()?;
            todo.push_str(&parte);
            if parte.is_empty() || todo.len() >= total {
                return Ok(todo);
            }
        }
    }

    pub fn accion(&self, accion: &str) -> R<()> {
        self.0.pedir(orden::ACCION, Escritor::default().texto(accion), &[]).map(drop)
    }

    pub fn opcion(&self, clave: &str, valor: &str) -> R<()> {
        self.0.pedir(orden::OPCION, Escritor::default().texto(clave).texto(valor), &[]).map(drop)
    }

    /// Los sucesos llegan por el canal, y se leen con `SucesoDelEscritorio::leer`.
    pub fn suscribir<S: AsRef<str>>(&self, cuales: &[S]) -> R<Canal> {
        let (nuestro, suyo) = Canal::crear()?;
        self.0.pedir(orden::SUSCRIBIR, Escritor::default().textos(cuales), &[&suyo])?;
        Ok(nuestro)
    }

    pub fn pedir_atajos(&self, ventana: u32, si: bool) -> R<()> {
        self.0.pedir(orden::PEDIR_ATAJOS, Escritor::default().u32(ventana).u32(u32::from(si)), &[]).map(drop)
    }
}

/// Algo que pasó en el escritorio: su nombre y sus datos, cada uno con el suyo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SucesoDelEscritorio {
    pub nombre: String,
    pub datos: alloc::vec::Vec<(String, String)>,
}

impl SucesoDelEscritorio {
    pub fn bytes(&self) -> alloc::vec::Vec<u8> {
        let mut e = Escritor::default();
        e.texto(&self.nombre).u32(self.datos.len() as u32);
        for (k, v) in &self.datos {
            e.texto(k).texto(v);
        }
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<SucesoDelEscritorio, Error> {
        let mut l = Lector(datos);
        let mut s = SucesoDelEscritorio { nombre: l.texto()?, datos: alloc::vec::Vec::new() };
        for _ in 0..l.u32()?.min(32) {
            s.datos.push((l.texto()?, l.texto()?));
        }
        Ok(s)
    }

    /// `ventana_movida 12 web`.
    pub fn texto(&self) -> String {
        let mut t = self.nombre.clone();
        for (_, v) in &self.datos {
            t.push(' ');
            t.push_str(v);
        }
        t
    }

    pub fn json(&self) -> String {
        let mut t = String::from("{\"suceso\":");
        json(&self.nombre, &mut t);
        for (k, v) in &self.datos {
            t.push(',');
            json(k, &mut t);
            t.push(':');
            json(v, &mut t);
        }
        t.push('}');
        t
    }
}

/// Un texto como lo escribe JSON, con sus comillas.
pub fn json(texto: &str, en: &mut String) {
    en.push('"');
    for c in texto.chars() {
        match c {
            '"' => en.push_str("\\\""),
            '\\' => en.push_str("\\\\"),
            '\n' => en.push_str("\\n"),
            '\t' => en.push_str("\\t"),
            '\r' => en.push_str("\\r"),
            c if (c as u32) < 0x20 => en.push_str(&alloc::format!("\\u{:04x}", c as u32)),
            c => en.push(c),
        }
    }
    en.push('"');
}
