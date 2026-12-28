//! La gráfica como la ve el servicio `video`: sus búferes, los cambios de
//! pantalla, las operaciones, los clientes, los avisos del RM y la vuelta
//! después de un cuelgue o de dormir.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::familias::Comun;
use controlador::familias::video::cuadro::{AnchoIndice, Borde, Comparacion, Cuadro, Filtro, Llamada, Profundidad, Rectangulo, Sombreado, Textura, Vertice, Zona};
use controlador::familias::video::{
    AudioMonitor, BuferCreado, CambioPantalla, CambioPlano, Capacidades, CapacidadCodec, ClasePlano, Codificado, Codificar, Colorimetria,
    Comprobacion, ControladorVideo, Cuando, Decodificar, Donde, EnPantalla, Encendida, EstadoConector, EstadoMemoria, EstadoTrabajo, Forma,
    Formato, FormatoPixel, Giro, INICIO_CLIENTE, Medidas, Modo, Motor, Norma, Operacion2d, Parte, PedidoBufer, PedidoCodec, PedidoImportar, Perfil, Que2d, Reanudacion, Senal,
    Suceso, Superficie, Zona2d, LimitePotencia, Reloj, Ventilacion,
};
use controlador::modulo::Diario;
use controlador::pci::irq::Vectores;
use controlador::{Causa, Con, Contexto, Fallo};
use nv::Memoria;
use nv::interfaz::{CLON_REBANADA, ModoInterrupcion, Paquete, mapeo};
use nv::tiempo::Instante;

use crate::arranque::{Arranque, Informe, atender_gsp, habilitar_aviso};
use crate::base::Base;
use crate::chip::VERSION;
use crate::clientes::{Almacen, Clientes, Equipo};
use crate::codec::{self, Salida, prueba};
use crate::cola::{Compartido, Motores, PLAZO_US, Tipo};
use crate::copia::{Hoja, Lugares, Operador, VIDEO, espacio_propio};
use crate::dibujo::CASILLA;
use crate::energia::Energia;
use crate::graficos::Graficos;
use crate::imagen::pedido::{Deseo, Fuente, Plano};
use crate::imagen::ventana::{self, Entrada, Imagen};
use crate::imagen::{self, Herencia, LADO_CURSOR, Pantalla};
use crate::interrupciones::{Arbol, bloque};
use crate::memoria::{PAGINA, Video};
use crate::rm::{Rm, aviso_de_objeto};
use crate::rpc::evento;

/// Lado máximo de una superficie.
const LADO_MAXIMO: u32 = 16384;
/// El paso de una superficie es múltiplo de esto.
const PASO: u32 = 256;
/// Lo que se aparta si el firmware muestra una imagen que no se sabe describir.
const SIN_DESCRIBIR: u64 = 64 << 20;

struct Reservado {
    almacen: Almacen,
    /// Dónde lo ve el operador.
    va: u64,
    /// Ancho, alto, paso y formato, si es una imagen.
    forma: Option<(Forma, u32)>,
}

/// Lo que existe mientras el GSP anda. Se suelta en este orden.
#[derive(Default)]
struct Partes {
    pantalla: Option<Pantalla>,
    energia: Option<Energia>,
    operador: Option<Operador>,
    graficos: Option<Graficos>,
    espacio: Option<Compartido>,
    motores: Option<Rc<Motores>>,
}

struct Nvidia {
    partes: Partes,
    clientes: Clientes,
    bufers: BTreeMap<u32, Reservado>,
    siguiente_bufer: u32,
    lugares: Lugares,
    video: Rc<Video>,
    informe: Informe,
    arbol: Option<Arbol>,
    vectores: Option<Vectores>,
    avisos: Avisos,
    diario: Diario,
    herencia: Herencia,
    perfil: Perfil,
    /// Vallas que se perdieron con un operador colgado: después de la primera y
    /// hasta la segunda.
    perdidas: Vec<(u64, u64)>,
    ultima_valla: u64,
    /// Hasta dónde iba el operador la última vez que se miró, y cuándo.
    avance: (u64, i64),
    /// Por qué no anda, si no se pudo volver a arrancar.
    caida: Option<Fallo>,
    arranque: Arranque,
    rm: Rc<Rm>,
}

// SEGURIDAD: lo que no es `Send` son los `Rc` y las celdas que comparten las
// partes del módulo, y todos viven dentro de esta estructura: pasan juntos de un
// hilo a otro. El servicio la llama desde un solo hilo a la vez, y los punteros
// son a memoria mapeada en el proceso entero.
unsafe impl Send for Nvidia {}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

fn falta(que: &str) -> Fallo {
    Fallo::no_soportado(&format!("{} no está: el detalle de la gráfica dice por qué", que))
}

/// Lo que pediría órdenes del RM que NVIDIA no publica para la versión de
/// firmware del módulo: sus encabezados de ventilador, temperatura y relojes
/// vienen sin ninguna.
fn sin_orden_publica(que: &str) -> Fallo {
    Fallo::no_soportado(&format!("{que}: NVIDIA no publica la orden del RM para el firmware {VERSION}"))
}

/// Lo que muestra el firmware, antes de tocar nada.
fn imagenes_del_firmware(b: &Base, total: u64) -> Vec<(u64, u64)> {
    if b.chip.clases.pantalla.is_none() {
        return Vec::new();
    }
    let cabezas = imagen::firmware::cabezas(&b.r);
    let puestas = imagen::nucleo::bits(cabezas).filter_map(|h| imagen::firmware::leer(&b.r, b.chip.generacion, h, total));
    puestas
        .map(|p| match p.imagen {
            Some(i) => (i.direccion, u64::from(i.paso) * u64::from(i.alto)),
            None => (0, SIN_DESCRIBIR),
        })
        .collect()
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
    let b = Base::tomar(aparato)?;
    b.esperar_encendido()?;
    diario.anotar(format!("{} ({:#x}, revisión {:#x})", b.chip.nombre, b.chip.numero, b.revision));
    let total = b.memoria_total()?;
    let del_firmware = imagenes_del_firmware(&b, total);
    let rm = Rc::new(Rm::nuevo(b)?);
    let mut arranque = Arranque::preparar(&rm.b, &rm, &firmware)?;
    let armado = (|| -> Result<(Informe, Rc<Video>), Fallo> {
        let informe = arranque.arrancar(&rm.b, &rm)?;
        let ocupadas: Vec<(u64, u64, &str)> = del_firmware.iter().map(|(d, n)| (*d, *n, "la imagen del firmware")).collect();
        let video = Video::nuevo(rm.clone(), &informe.regiones, &ocupadas, informe.bar1)?;
        Ok((informe, video))
    })();
    let (informe, video) = match armado {
        Ok(x) => x,
        Err(mut f) => {
            for otro in arranque.descargar(&rm.b, &rm) {
                f.texto.push_str(&format!("; y al dejarla como estaba: {}", otro));
            }
            let _ = rm.b.aparato.bus_maestro(false);
            return Err(f);
        }
    };
    diario.anotar(format!("GSP en marcha: {}, {} MiB de memoria de video", informe.nombre, informe.memoria >> 20));
    let mut g = Nvidia {
        partes: Partes::default(),
        clientes: Clientes::default(),
        bufers: BTreeMap::new(),
        siguiente_bufer: 1,
        lugares: Lugares::default(),
        video,
        informe,
        arbol: None,
        vectores: None,
        avisos,
        diario,
        herencia: Herencia::default(),
        perfil: Perfil::Automatico,
        perdidas: Vec::new(),
        ultima_valla: 0,
        avance: (0, 0),
        caida: None,
        arranque,
        rm,
    };
    for nota in g.armar() {
        g.diario.avisar(format!("FALLO en {}", nota));
    }
    Ok(Box::new(g))
}

impl Nvidia {
    // --- Las partes -----------------------------------------------------------------------

    /// Arma todo lo que vive sobre el GSP. Cada parte que falla se dice y las
    /// demás siguen.
    fn armar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let (rm, video) = (self.rm.clone(), self.video.clone());
        let mut p = Partes::default();
        let mut anotar = |que: &str, f: Fallo| notas.push(format!("{}: {}", que, f));
        if let Some(clases) = rm.b.chip.clases.pantalla {
            match rm.b.memoria_total().and_then(|total| Pantalla::nueva(&rm, &video, clases, total, &mut self.herencia)) {
                Ok(x) => p.pantalla = Some(x),
                Err(f) => anotar("la pantalla", f),
            }
        }
        match Energia::nueva(&rm) {
            Ok(mut e) => {
                if self.perfil != Perfil::Automatico {
                    if let Err(f) = e.fijar_perfil(self.perfil) {
                        anotar("el perfil de energía", f);
                    }
                }
                p.energia = Some(e);
            }
            Err(f) => anotar("la energía", f),
        }
        match Motores::leer(&rm) {
            Ok(m) => p.motores = Some(Rc::new(m)),
            Err(f) => anotar("los motores", f),
        }
        if let Some(m) = &p.motores {
            if m.primero(Tipo::Graficos).is_some() {
                match Graficos::nuevo(&rm, &video, m) {
                    Ok(g) => p.graficos = Some(g),
                    Err(f) => anotar("el motor de gráficos", f),
                }
            }
            match espacio_propio(&rm, &video) {
                Ok(e) => {
                    for (id, r) in &self.bufers {
                        if !matches!(r.almacen, Almacen::Video(_)) {
                            if let Err(f) = r.almacen.mapear(&mut e.borrow_mut(), r.va, true) {
                                anotar(&format!("el búfer {}", id), f);
                            }
                        }
                    }
                    p.espacio = Some(e);
                }
                Err(f) => anotar("el espacio del módulo", f),
            }
        }
        self.partes = p;
        if let Err(f) = self.poner_operador() {
            notas.push(format!("las operaciones 2D: {}", f));
        }
        if let Err(f) = self.abrir_avisos() {
            notas.push(format!("las interrupciones: {}", f));
        }
        self.caida = None;
        notas
    }

    /// Un canal nuevo para las operaciones 2D; las vallas siguen creciendo.
    fn poner_operador(&mut self) -> Result<(), Fallo> {
        let p = &mut self.partes;
        p.operador = None;
        let (Some(m), Some(e)) = (&p.motores, &p.espacio) else { return Err(falta("lo que hace falta")) };
        self.avance = (0, 0);
        let primero = Operador::nuevo(&self.rm, &self.video, m, p.graficos.as_mut(), e, self.ultima_valla);
        let (o, sin) = match primero {
            Ok(o) => (o, None),
            // Sin gráficos quedan las copias.
            Err(f) if p.graficos.is_some() => {
                (Operador::nuevo(&self.rm, &self.video, m, None, e, self.ultima_valla).map_err(|g| g.en(&format!("{}; y solo con copias", f)))?, Some(f))
            }
            Err(f) => return Err(f),
        };
        self.ultima_valla = o.ultima();
        p.operador = Some(o);
        sin.map_or(Ok(()), |f| Err(f.en("quedan solo las copias")))
    }

    fn abrir_avisos(&mut self) -> Result<(), Fallo> {
        let b = &self.rm.b;
        Arbol::cerrar(b);
        let mut a = Arbol::leer(&self.rm)?;
        for (cual, hace_falta) in [(bloque::GSP, true), (bloque::PANTALLA, b.chip.clases.pantalla.is_some()), (bloque::PANTALLA_RAPIDA, false)] {
            match a.vector(cual) {
                Some(v) => a.permitir(b, v),
                None if hace_falta => return Err(Fallo::protocolo(format!("el RM no da el vector del bloque {:#x}", cual))),
                None => {}
            }
        }
        if self.vectores.is_none() {
            // Uno solo: el árbol dice de quién es.
            self.vectores = Some(Vectores::pedir_de(&b.aparato, &self.avisos, 0, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])?);
        }
        habilitar_aviso(b);
        a.abrir(b);
        self.arbol = Some(a);
        Ok(())
    }

    /// Suelta todo lo que vive sobre el GSP y lo descarga.
    fn desarmar(&mut self, motivo: &Fallo) -> Vec<Fallo> {
        self.perder_vallas();
        self.clientes.perder(motivo);
        if let Some(p) = self.partes.pantalla.take() {
            self.herencia = p.heredar();
        }
        self.partes = Partes::default();
        self.arbol = None;
        let fallos = self.arranque.descargar(&self.rm.b, &self.rm);
        Arbol::cerrar(&self.rm.b);
        fallos
    }

    /// Vuelve a arrancar el GSP y rehace todo encima.
    fn levantar(&mut self) -> Result<Vec<String>, Fallo> {
        let r = (|| -> Result<(), Fallo> {
            self.rm.b.aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
            self.rm.olvidar();
            self.informe = self.arranque.arrancar(&self.rm.b, &self.rm)?;
            self.video.poner_bar1(self.informe.bar1)
        })();
        if let Err(f) = r {
            self.caida = Some(f.clone());
            return Err(f);
        }
        Ok(self.armar())
    }

    fn reiniciar_todo(&mut self, motivo: &Fallo) -> Result<Vec<Suceso>, Fallo> {
        let mut sucesos = Vec::new();
        for f in self.desarmar(motivo) {
            sucesos.push(Suceso::Aviso(format!("al soltar la gráfica: {}", f)));
        }
        // El reinicio del aparato quita las interrupciones.
        self.vectores = None;
        if let Err(f) = self.rm.b.aparato.reiniciar().con("AparatoReiniciar") {
            sucesos.push(Suceso::Aviso(format!("la gráfica no se reinició entera, se arranca igual: {}", f)));
        }
        let notas = self.levantar().map_err(|f| f.en("volver a arrancar la gráfica"))?;
        sucesos.extend(notas.into_iter().map(|n| Suceso::Aviso(format!("FALLO al reiniciar {}", n))));
        sucesos.push(Suceso::Recuperado { perdio_memoria: true });
        Ok(sucesos)
    }

    // --- Avisos del RM --------------------------------------------------------------------

    /// Lo que el GSP mandó por su cuenta.
    fn recoger(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        let lista = match self.rm.recoger() {
            Ok(l) => l,
            Err(f) => {
                sucesos.push(Suceso::Aviso(format!("los mensajes del GSP: {}", f)));
                Vec::new()
            }
        };
        for e in lista {
            let d = &e.datos;
            match e.cual {
                evento::OBJETO => {
                    let Some((cliente, objeto, _)) = aviso_de_objeto(&e) else { continue };
                    if let Some(p) = self.partes.pantalla.as_mut().filter(|p| p.es_mio(cliente)) {
                        sucesos.extend(p.aviso(objeto));
                    }
                }
                evento::CANAL_CAIDO if d.largo() >= 0x28 => {
                    let (canal, tipo) = (d.n32(4), d.n32(0x10));
                    let lugar = u64::from(d.n32(0x20)) << 32 | u64::from(d.n32(0x1c));
                    let donde = if tipo == 31 { format!(" en la dirección {:#x} (tipo {:#x})", lugar, d.n32(0x24)) } else { String::new() };
                    let f = Fallo::nuevo(Causa::Rechazado, format!("la gráfica paró el canal {}: {}{}", canal, motivo(tipo), donde));
                    sucesos.extend(self.canal_caido(canal, &f));
                }
                evento::ERROR if d.largo() > 0xc => {
                    let texto = d.texto(0xc, (d.largo() - 0xc).min(256));
                    sucesos.push(Suceso::Aviso(format!("error {} de la gráfica en el canal {}: {} ({})", d.n32(0), d.n32(8), texto, motivo(d.n32(0)))));
                }
                evento::FALLO_MMU => sucesos.push(Suceso::Aviso(String::from("un motor de la gráfica usó una dirección que no tiene"))),
                _ => {}
            }
        }
        sucesos
    }

    fn canal_caido(&mut self, canal: u32, f: &Fallo) -> Vec<Suceso> {
        let mut sucesos = alloc::vec![Suceso::Aviso(f.texto.clone())];
        if self.clientes.cayo(canal, f) {
            return sucesos;
        }
        if self.partes.operador.as_ref().is_some_and(|o| o.canal().numero() == canal) {
            sucesos.extend(self.recuperar_operador(f));
        }
        sucesos
    }

    fn perder_vallas(&mut self) {
        if let Some(o) = &self.partes.operador {
            let (hecha, ultima) = (o.ultima() - (o.canal().ultima() - o.canal().hecho()), o.ultima());
            if hecha < ultima {
                self.perdidas.push((hecha, ultima));
            }
            self.ultima_valla = ultima;
        }
    }

    /// El canal de las operaciones 2D se colgó: se cambia por otro.
    fn recuperar_operador(&mut self, f: &Fallo) -> Vec<Suceso> {
        if let Some(o) = &self.partes.operador {
            o.canal().caer(f.clone());
        }
        self.perder_vallas();
        let mut sucesos = Vec::new();
        if let Err(f) = self.poner_operador() {
            sucesos.push(Suceso::Aviso(format!("al reponer las operaciones 2D: {}", f)));
        }
        sucesos.push(Suceso::Recuperado { perdio_memoria: false });
        sucesos
    }

    // --- Pantalla -------------------------------------------------------------------------

    fn pantalla(&mut self) -> Result<&mut Pantalla, Fallo> {
        if let Some(f) = &self.caida {
            return Err(f.clone());
        }
        self.partes.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))
    }

    fn bufer(&self, bufer: u32) -> Result<&Reservado, Fallo> {
        self.bufers.get(&bufer).ok_or_else(|| argumento(format!("no existe el búfer {}", bufer)))
    }

    /// Una imagen que la pantalla puede leer.
    fn fuente(&self, bufer: u32) -> Result<Fuente, Fallo> {
        let r = self.bufer(bufer)?;
        let Some((forma, paso)) = r.forma else { return Err(argumento(format!("el búfer {} no es una imagen", bufer))) };
        let Almacen::Video(b) = &r.almacen else {
            return Err(argumento(format!("el búfer {} no está en la memoria de video: la pantalla no lo puede leer", bufer)));
        };
        let imagen = Imagen { direccion: b.inicio(), ancho: forma.ancho, alto: forma.alto, paso, formato: forma.formato };
        Ok(Fuente { imagen, sosten: Some(b.clone()) })
    }

    fn plano(&self, c: &CambioPlano, m: &Modo) -> Result<Option<Plano>, Fallo> {
        let Some(e) = &c.estado else { return Ok(None) };
        let fuente = self.fuente(e.bufer)?;
        if matches!(e.giro, Giro::Grados90 | Giro::Grados270) {
            return Err(Fallo::no_soportado("girar un plano 90° o 270°"));
        }
        let ycc = ventana::es_ycc(fuente.imagen.formato);
        let sirve = e.colorimetria == Colorimetria::Normal || ycc && e.colorimetria != Colorimetria::DciP3;
        if !sirve {
            return Err(Fallo::no_soportado(&format!("un plano {:?} en {:?}", fuente.imagen.formato, e.colorimetria)));
        }
        let toda = EnPantalla { x: 0, y: 0, ancho: m.ancho, alto: m.alto };
        let (ancho, alto) = if c.plano == ClasePlano::Primario { (m.ancho, m.alto) } else { (fuente.imagen.ancho, fuente.imagen.alto) };
        Ok(Some(Plano {
            origen: e.origen.unwrap_or(Zona2d { x: 0, y: 0, ancho, alto }),
            destino: e.destino.unwrap_or(toda),
            alfa: e.alfa,
            mezcla: e.mezcla,
            completo: e.rango_completo || !ycc,
            colorimetria: e.colorimetria,
            volteado: e.giro == Giro::Grados180,
            fuente,
        }))
    }

    /// Cómo quedarían las pantallas con esos cambios.
    fn deseos(&mut self, cambios: &[CambioPantalla]) -> Result<Vec<Deseo>, Fallo> {
        let mut lista = self.pantalla()?.deseos();
        for c in cambios {
            let lugar = lista.iter().position(|d| d.conector == c.conector);
            let mut d = match (&c.senal, lugar) {
                (Some(Senal::Apagar), Some(n)) => {
                    lista.remove(n);
                    if !c.planos.is_empty() || matches!(c.cursor, Some(Some(_))) {
                        return Err(argumento(format!("el conector {} se apaga: no puede mostrar nada", c.conector)));
                    }
                    continue;
                }
                (Some(Senal::Encender(e)), n) => {
                    let senal = Rc::new(self.pantalla()?.elegir(c.conector, e).map_err(|f| f.en(&format!("el conector {}", c.conector)))?);
                    match n {
                        Some(n) => Deseo { senal, ..lista.remove(n) },
                        None => Deseo { conector: c.conector, senal, planos: [None, None], cursor: None, gama: None, matriz: None, variable: false },
                    }
                }
                (None, Some(n)) => lista.remove(n),
                (_, None) => return Err(argumento(format!("el conector {} no está encendido", c.conector))),
            };
            for p in &c.planos {
                let n = match p.plano {
                    ClasePlano::Primario if p.estado.is_none() => return Err(Fallo::no_soportado("quitar el plano principal sin apagar la pantalla")),
                    ClasePlano::Primario => 0,
                    ClasePlano::Superpuesto(0) => 1,
                    ClasePlano::Superpuesto(_) => return Err(Fallo::no_soportado("más de un plano superpuesto")),
                };
                d.planos[n] = self.plano(p, &d.senal.modo)?;
            }
            if d.planos[0].is_none() {
                return Err(argumento(format!("falta qué mostrar en el plano principal del conector {}", c.conector)));
            }
            if let Some(forma) = &c.cursor {
                d.cursor = forma.map(|f| self.fuente(f.bufer).map(|x| (x, f.punta))).transpose()?;
            }
            if let Some(g) = &c.gama {
                d.gama = g.clone().map(Rc::new);
            }
            if let Some(m) = c.matriz {
                d.matriz = m;
            }
            if let Some(v) = c.variable {
                d.variable = v;
            }
            // En el mismo lugar: la cabeza que le toca no cambia por esto.
            lista.insert(lugar.unwrap_or(lista.len()).min(lista.len()), d);
        }
        Ok(lista)
    }

    /// Pone las pantallas así; si no se puede, las deja como estaban.
    fn poner(&mut self, deseos: &[Deseo], entrada: Entrada) -> Result<(), Fallo> {
        let p = self.pantalla()?;
        let antes = p.deseos();
        let Err(mut fallo) = p.poner(deseos, entrada) else { return Ok(()) };
        if let Err(f) = p.poner(&antes, Entrada::Blanqueo) {
            fallo.texto.push_str(&format!("; y al volver a lo anterior: {}", f));
            p.rehacer();
            if let Err(f) = p.poner(&antes, Entrada::Blanqueo) {
                fallo.texto.push_str(&format!("; y con los canales nuevos: {}", f));
            }
        }
        Err(fallo)
    }

    // --- Búferes --------------------------------------------------------------------------

    fn guardar(&mut self, almacen: Almacen, forma: Option<(Forma, u32)>, memoria: Memoria) -> Result<BuferCreado, Fallo> {
        let bytes = almacen.largo();
        let id = self.siguiente_bufer;
        let siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        let (va, direccion) = match &almacen {
            Almacen::Video(b) => (VIDEO + b.inicio(), b.inicio()),
            _ => {
                let va = self.lugares.tomar(bytes)?;
                if let Some(e) = &self.partes.espacio {
                    if let Err(f) = almacen.mapear(&mut e.borrow_mut(), va, true) {
                        self.lugares.soltar(va);
                        return Err(f);
                    }
                }
                (va, va)
            }
        };
        self.siguiente_bufer = siguiente;
        self.bufers.insert(id, Reservado { almacen, va, forma });
        Ok(BuferCreado { id, paso: forma.map_or(0, |f| f.1), bytes, direccion, memoria })
    }

    fn hoja(&self, bufer: u32) -> Result<Hoja, Fallo> {
        let r = self.bufer(bufer)?;
        let (forma, paso) = r.forma.ok_or_else(|| argumento(format!("el búfer {} no es una imagen", bufer)))?;
        Ok(Hoja { va: r.va, largo: r.almacen.largo(), paso, ancho: forma.ancho, alto: forma.alto, formato: forma.formato })
    }

    /// Solo se lee H.264 de 8 bits; escribir video no tiene fuente pública.
    fn codecs(&self) -> Vec<CapacidadCodec> {
        let motores = self.partes.motores.as_ref();
        let hay = codec::sabe(&self.rm.b.chip) && motores.is_some_and(|m| m.primero(Tipo::Decodificador).is_some() && m.copia_suelta().is_some());
        let lee = CapacidadCodec { norma: Norma::H264, codifica: false, ancho_maximo: codec::LADO, alto_maximo: codec::LADO, bits: 8 };
        if hay { Vec::from([lee]) } else { Vec::new() }
    }

    /// Lo que hace falta para los canales de un cliente, junto con los clientes.
    fn con_clientes<T>(&mut self, hacer: impl FnOnce(&mut Clientes, &mut Equipo) -> Result<T, Fallo>) -> Result<T, Fallo> {
        if let Some(f) = &self.caida {
            return Err(f.clone());
        }
        let motores = self.partes.motores.as_ref().ok_or_else(|| falta("ningún motor"))?;
        let mut e = Equipo { rm: &self.rm, video: &self.video, motores, graficos: self.partes.graficos.as_mut() };
        // Lo que escribió el procesador tiene que estar antes de que se lea.
        self.video.asentar();
        hacer(&mut self.clientes, &mut e)
    }

    // --- Comprobaciones -------------------------------------------------------------------

    /// Llena, copia y convierte en búferes propios y mira el resultado.
    fn probar_operaciones(&mut self) -> Vec<Comprobacion> {
        const LADO: u32 = 64;
        let mut lista = Vec::new();
        let forma = |formato| PedidoBufer { donde: Donde::Sistema, forma: Some(Forma { ancho: LADO, alto: LADO, formato }), bytes: 0 };
        let creados = [forma(Formato::Xrgb8888), forma(Formato::Xrgb8888), forma(Formato::Xbgr8888)].map(|p| self.crear_bufer(&p).map(|b| b.id));
        let toda = Zona2d { x: 0, y: 0, ancho: LADO, alto: LADO };
        let mut paso = |g: &mut Nvidia, nombre: &str, que: Que2d, origen: &Result<u32, Fallo>, destino: &Result<u32, Fallo>, espera: u32| {
            let resultado = (|| -> Result<String, Fallo> {
                let (origen, destino) = (origen.clone()?, destino.clone()?);
                let v = g.operar(&Operacion2d { que, origen, destino, desde: toda, hasta: toda })?;
                g.esperar_valla(None, v, PLAZO_US)?;
                let Almacen::Sistema(t) = &g.bufer(destino)?.almacen else { return Err(argumento(String::from("no está en memoria del sistema"))) };
                let mal = (0..(LADO * LADO) as usize).find(|n| t.leer32(n * 4) & 0xff_ffff != espera);
                match mal {
                    None => Ok(format!("{} puntos bien", LADO * LADO)),
                    Some(n) => Err(Fallo::protocolo(format!("el punto {} vale {:#x} y tocaba {:#x}", n, t.leer32(n * 4), espera))),
                }
            })();
            lista.push(Comprobacion { parte: String::from("aceleración"), nombre: String::from(nombre), resultado });
        };
        let [a, b, c] = &creados;
        paso(self, "llenar", Que2d::Llenar { color: 0x0012_3456 }, a, a, 0x12_3456);
        paso(self, "copiar", Que2d::Copiar, a, b, 0x12_3456);
        paso(self, "convertir", Que2d::Convertir, b, c, 0x56_3412);
        for id in creados.into_iter().flatten() {
            let _ = self.destruir_bufer(id);
        }
        lista
    }

    /// Lee un cuadro que va sin comprimir y compara todos sus puntos.
    fn probar_codec(&mut self) -> Result<String, Fallo> {
        const LADO: u32 = prueba::LADO;
        let forma = Forma { ancho: LADO, alto: LADO, formato: Formato::Nv12 };
        let destino = self.crear_bufer(&PedidoBufer { donde: Donde::Sistema, forma: Some(forma), bytes: 0 })?;
        let cliente = self.abrir_cliente();
        let resultado = (|| -> Result<String, Fallo> {
            let cliente = cliente.clone()?;
            let pedido = PedidoCodec { norma: Norma::H264, codifica: false, ancho: LADO, alto: LADO, formato: Formato::Nv12, referencias: 1, tasa: None };
            let codec = self.abrir_codec(cliente, &pedido)?;
            let trabajo = self.decodificar(codec, &Decodificar { datos: &prueba::flujo(), destino: destino.id, referencias: &[] })?;
            self.esperar_trabajo(trabajo)?;
            let Almacen::Sistema(t) = &self.bufer(destino.id)?.almacen else { return Err(argumento(String::from("no está en memoria del sistema"))) };
            let mut fila = [0u8; LADO as usize];
            for y in 0..LADO * 3 / 2 {
                t.copiar_de(y as usize * destino.paso as usize, &mut fila);
                for (x, v) in fila.iter().enumerate() {
                    let x = x as u32;
                    let espera = if y < LADO { prueba::luma(x, y) } else { prueba::croma(x / 2, y - LADO)[x as usize % 2] };
                    if *v != espera {
                        return Err(Fallo::protocolo(format!("el punto {} de la fila {} vale {:#04x} y tocaba {:#04x}", x, y, v, espera)));
                    }
                }
            }
            Ok(String::from("el cuadro sale igual"))
        })();
        if let Ok(c) = cliente {
            let _ = self.cerrar_cliente(c);
        }
        let _ = self.destruir_bufer(destino.id);
        resultado
    }

    /// Dibuja con un cliente propio y mira los puntos que quedan.
    fn probar_dibujo(&mut self) -> Vec<Comprobacion> {
        let una = |nombre: &str, resultado| Comprobacion { parte: String::from("dibujo"), nombre: String::from(nombre), resultado };
        let mut bufers = Vec::new();
        let cliente = match self.abrir_cliente() {
            Ok(c) => c,
            Err(f) => return alloc::vec![una("abrir un cliente", Err(f))],
        };
        let lista = match self.preparar_prueba(cliente, &mut bufers) {
            Ok(()) => Vec::from(["color y recorte", "textura", "profundidad"].map(|n| una(n, self.probar_cuadro(cliente, &bufers, n)))),
            Err(f) => alloc::vec![una("preparar la prueba", Err(f))],
        };
        let _ = self.cerrar_cliente(cliente);
        for id in bufers {
            let _ = self.destruir_bufer(id);
        }
        lista
    }

    /// El destino, una textura de un color, un triángulo que lo cubre todo y la
    /// profundidad, cada uno a un MiB del anterior.
    fn preparar_prueba(&mut self, cliente: u32, bufers: &mut Vec<u32>) -> Result<(), Fallo> {
        let imagen = PedidoBufer { donde: Donde::Video, forma: Some(Forma { ancho: LADO_PRUEBA, alto: LADO_PRUEBA, formato: Formato::Xrgb8888 }), bytes: 0 };
        let suelto = PedidoBufer { donde: Donde::Video, forma: None, bytes: CASILLA };
        for (n, pedido) in [&imagen, &imagen, &suelto, &suelto].into_iter().enumerate() {
            let id = self.crear_bufer(pedido)?.id;
            bufers.push(id);
            self.mapear(cliente, id, INICIO_CLIENTE + ((n as u64) << 20), true, false)?;
        }
        let Almacen::Video(textura) = &self.bufer(bufers[1])?.almacen else { return Err(argumento(String::from("la textura no está en la memoria de video"))) };
        for n in 0..(textura.largo() / 4) as usize {
            textura.escribir32(n * 4, COLOR_TEXTURA);
        }
        let Almacen::Video(vertices) = &self.bufer(bufers[2])?.almacen else { return Err(argumento(String::from("los vértices no están en la memoria de video"))) };
        for (n, (x, y)) in [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)].into_iter().enumerate() {
            let v = Vertice { posicion: [x, y, 0.0, 1.0], color: [1.0; 4], textura: [(x + 1.0) / 2.0, (y + 1.0) / 2.0] };
            for (k, p) in v.palabras().iter().enumerate() {
                vertices.escribir32(n * 40 + k * 4, *p);
            }
            vertices.escribir32(INDICES_PRUEBA + n * 4, n as u32);
        }
        Ok(())
    }

    fn probar_cuadro(&mut self, cliente: u32, bufers: &[u32], cual: &str) -> Result<String, Fallo> {
        let lugar = |n: u64| INICIO_CLIENTE + (n << 20);
        let paso = (LADO_PRUEBA * 4).next_multiple_of(PASO);
        let superficie = |n: u64| Superficie { direccion: lugar(n), ancho: LADO_PRUEBA, alto: LADO_PRUEBA, paso, formato: FormatoPixel::Xrgb8888 };
        let triangulo = |s: Sombreado, color: [f32; 4], z: f32| {
            let (v, i) = (Zona::nueva(lugar(2), 120), Zona::nueva(lugar(2) + INDICES_PRUEBA as u64, 12));
            let mut d = Llamada::nueva(v, i, AnchoIndice::Bits32, 3, s);
            d.color = color;
            d.matriz[14] = z;
            d
        };
        const ROJO: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
        const VERDE: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
        const AZUL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
        let mut c = Cuadro { destino: superficie(0), profundidad: None, limpiar: Some(AZUL), limpiar_z: None, dibujos: Vec::new() };
        // Qué debe quedar en el primer punto y en el último.
        let (primero, ultimo) = match cual {
            "textura" => {
                let t = Textura { superficie: superficie(1), filtro: Filtro::Bilineal, borde: Borde::Estirar };
                c.dibujos.push(triangulo(Sombreado::Textura(t), [1.0; 4], 0.0));
                (COLOR_TEXTURA, COLOR_TEXTURA)
            }
            "profundidad" => {
                c.profundidad = Some(Profundidad { direccion: lugar(3) });
                c.limpiar_z = Some(1.0);
                for (color, z) in [(ROJO, 0.25), (VERDE, 0.5)] {
                    let mut d = triangulo(Sombreado::Color, color, z);
                    d.prueba = Some(Comparacion::Menor);
                    d.escribir_z = true;
                    c.dibujos.push(d);
                }
                (0xff_0000, 0xff_0000)
            }
            _ => {
                let mut d = triangulo(Sombreado::Color, ROJO, 0.0);
                d.recorte = Some(Rectangulo { x: 0, y: 0, ancho: LADO_PRUEBA / 2, alto: LADO_PRUEBA / 2 });
                c.dibujos.push(d);
                (0xff_0000, 0xff)
            }
        };
        let trabajo = self.dibujar(cliente, &c)?;
        self.esperar_trabajo(trabajo)?;
        let id = bufers.first().copied().unwrap_or(0);
        let Almacen::Video(b) = &self.bufer(id)?.almacen else { return Err(argumento(String::from("el destino no está en la memoria de video"))) };
        let fin = (LADO_PRUEBA - 1) as usize * (paso as usize + 4);
        for (en, espera) in [(0, primero), (fin, ultimo)] {
            let v = b.leer32(en) & 0xff_ffff;
            // Un paso de redondeo por color no es una falla.
            let lejos = [0, 8, 16].into_iter().any(|k| (v >> k & 0xff).abs_diff(espera >> k & 0xff) > 1);
            if lejos {
                return Err(Fallo::protocolo(format!("el punto del byte {:#x} vale {:#08x} y tocaba {:#08x}", en, v, espera)));
            }
        }
        Ok(String::from("los puntos salen bien"))
    }
}

const LADO_PRUEBA: u32 = 64;
const COLOR_TEXTURA: u32 = 0x20_4060;
/// Dónde van los índices de la prueba, detrás de los vértices.
const INDICES_PRUEBA: usize = 0x800;

/// Qué quiere decir cada error de canal del RM.
fn motivo(tipo: u32) -> String {
    let que = match tipo {
        13 => "un error del motor de gráficos",
        31 => "usó una dirección que no tiene",
        32 => "sus órdenes están mal formadas",
        39..=41 => "un error del motor de copia",
        45 => "se lo quitó con lo que tenía a medias",
        47 => "un error del codificador de video",
        68 => "un error del decodificador de video",
        69 => "una orden que la clase no admite",
        79 => "la gráfica se cayó del bus",
        n => return format!("el error {} del RM", n),
    };
    String::from(que)
}

impl Drop for Nvidia {
    /// El GSP se descarga y la gráfica deja de leer la memoria del sistema antes
    /// de que esa memoria se devuelva.
    fn drop(&mut self) {
        if !self.rm.b.ausente() {
            for f in self.desarmar(&Fallo::nuevo(Causa::Ausente, "se soltó la gráfica")) {
                nv::eprintln!("video: al soltar la gráfica: {}", f);
            }
        } else {
            self.rm.rpc.borrow_mut().muerto.get_or_insert(String::from("la gráfica ya no está"));
        }
        if let Err(e) = self.rm.b.aparato.bus_maestro(false) {
            nv::eprintln!("video: AparatoBusMaestro(false): {:?} ({})", e, e.nombre());
        }
    }
}

impl Comun for Nvidia {
    fn describir(&self) -> String {
        let p = &self.partes;
        let mut s = format!("{}\n{}\n{}\n", self.grafica(), self.arranque.describir(), self.video.describir());
        if let Some(v) = self.arranque.version_bios {
            s.push_str(&format!("BIOS de video {:02x}.{:02x}.{:02x}.{:02x}.{:02x}\n", v[0], v[1], v[2], v[3], v[4]));
        }
        s.push_str(&format!("interrupción: {}\n", self.vectores.as_ref().map_or("ninguna", |v| v.nombre())));
        let partes = [
            self.caida.as_ref().map(|f| format!("no anda: {}", f)),
            p.motores.as_ref().map(|m| m.describir()),
            p.operador.as_ref().map(|o| format!("operaciones 2D: {}", o.canal().describir())),
            p.pantalla.as_ref().map(|x| x.describir()),
            p.energia.as_ref().filter(|_| !self.rm.muerto()).map(|e| e.describir()),
        ];
        for parte in partes.into_iter().flatten() {
            s.push_str(&parte);
            s.push('\n');
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.rm.b.ausente()
    }

    /// Se suelta todo y se descarga el GSP: al despertar arranca desde cero, que
    /// es lo mismo que hace una gráfica recién encendida.
    fn suspender(&mut self) -> Vec<String> {
        let motivo = Fallo::nuevo(Causa::Ausente, "la gráfica se suspendió");
        let mut notas: Vec<String> = self.desarmar(&motivo).into_iter().map(|f| format!("FALLO al suspender la gráfica: {}", f)).collect();
        if let Err(f) = self.rm.b.aparato.bus_maestro(false).con("AparatoBusMaestro(false)") {
            notas.push(format!("FALLO al suspender la gráfica: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.perdidas.len();
        let notas = self.levantar()?;
        Ok(Reanudacion { retomado: true, perdidas, notas: notas.into_iter().map(|n| format!("FALLO al reanudar {}", n)).collect() })
    }
}

impl ControladorVideo for Nvidia {
    fn grafica(&self) -> String {
        format!("NVIDIA {} ({})", self.informe.nombre, self.rm.b.chip.nombre)
    }

    fn capacidades(&self) -> Capacidades {
        let p = &self.partes;
        let con_pantalla = p.pantalla.is_some();
        let con_aviso = con_pantalla && self.vectores.is_some() && self.arbol.is_some();
        let mut motores = Vec::new();
        if p.graficos.is_some() {
            motores.extend([Motor::Graficos, Motor::Computo]);
        }
        if p.motores.as_ref().is_some_and(|m| m.copia_suelta().is_some()) {
            motores.push(Motor::Copias);
        }
        let formatos = [
            Formato::Xrgb8888,
            Formato::Argb8888,
            Formato::Xbgr8888,
            Formato::Abgr8888,
            Formato::Xrgb2101010,
            Formato::Argb2101010,
            Formato::Xbgr2101010,
            Formato::Abgr2101010,
            Formato::Rgb565,
            Formato::Abgr16161616F,
            Formato::Xbgr16161616F,
        ];
        Capacidades {
            pantallas: p.pantalla.as_ref().map_or(0, |x| x.cabezas()),
            superpuestos: u32::from(con_pantalla),
            cursor: con_pantalla.then_some((LADO_CURSOR, LADO_CURSOR)),
            lado_maximo: LADO_MAXIMO,
            formatos: if con_pantalla { formatos.to_vec() } else { Vec::new() },
            vsync: con_aviso,
            cambio_con_aviso: con_aviso,
            inmediato: con_pantalla,
            gama: if con_pantalla { imagen::curva::ENTRADAS as u32 } else { 0 },
            matriz: con_pantalla,
            variable: con_pantalla,
            hdr: con_pantalla,
            bits: if con_pantalla { 10 } else { 0 },
            sonido: con_pantalla,
            mst: con_pantalla,
            muestra_sistema: false,
            importa: p.espacio.is_some(),
            operaciones: p.operador.as_ref().map_or(0, |o| o.sabe()),
            arquitectura: if motores.is_empty() { String::new() } else { format!("nvidia-{:04x}", self.rm.b.chip.clases.tres_d) },
            motores,
            dibuja: p.graficos.is_some(),
            codecs: self.codecs(),
        }
    }

    // --- Monitores ------------------------------------------------------------------------

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        self.pantalla()?.conectores()
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.pantalla()?.edid(conector)
    }

    fn encendidas(&self) -> Vec<Encendida> {
        self.partes.pantalla.as_ref().map(|p| p.encendidas()).unwrap_or_default()
    }

    fn i2c_monitor(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        self.pantalla()?.i2c(conector, direccion, escribir, leer)
    }

    // --- Memoria --------------------------------------------------------------------------

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let (forma, bytes) = match pedido.forma {
            Some(f) => {
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", f.ancho, f.alto, LADO_MAXIMO)));
                }
                let paso = (f.ancho * f.formato.bytes()).next_multiple_of(PASO);
                let filas = if f.formato.con_croma() { f.alto + f.alto.div_ceil(2) } else { f.alto };
                (Some((f, paso)), u64::from(paso) * u64::from(filas))
            }
            None if pedido.bytes == 0 || pedido.bytes > self.video.total => {
                return Err(argumento(format!("búfer de {} bytes: va de 1 a {}", pedido.bytes, self.video.total)));
            }
            None => (None, pedido.bytes),
        };
        match pedido.donde {
            Donde::Video => {
                // Lo que puede servir de profundidad cae en 64 KiB.
                let alineacion = if bytes >= CASILLA { CASILLA } else { PAGINA };
                let b = Rc::new(self.video.reservar(bytes, alineacion)?);
                let memoria = b.rebanada()?;
                self.guardar(Almacen::Video(b), forma, memoria)
            }
            Donde::Sistema => {
                let t = Rc::new(self.rm.b.dma.tramos(bytes as usize)?);
                t.poner_cero(0, t.largo());
                let memoria = t.memoria().clonar(CLON_REBANADA, 0, t.largo() as u64).con("MemoriaClonar(búfer del sistema)")?;
                self.guardar(Almacen::Sistema(t), forma, memoria)
            }
        }
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        self.bufer(bufer)?;
        if let Some(o) = &self.partes.operador {
            // Una operación mandada puede estar usándolo.
            if let Err(f) = o.esperar(o.ultima(), PLAZO_US) {
                self.recuperar_operador(&f);
            }
        }
        if let Some(r) = self.bufers.remove(&bufer) {
            if !matches!(r.almacen, Almacen::Video(_)) {
                if let Some(e) = &self.partes.espacio {
                    e.borrow_mut().desmapear(r.va, r.almacen.largo())?;
                }
                self.lugares.soltar(r.va);
            }
        }
        Ok(())
    }

    /// Para copiar de ahí a la memoria de video: la pantalla no la lee directo.
    fn importar(&mut self, pedido: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        let f = pedido.forma;
        let justo = u64::from(f.ancho) * u64::from(f.formato.bytes()) <= u64::from(pedido.paso) && u64::from(pedido.paso) * u64::from(f.alto) <= pedido.bytes;
        if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO || !justo {
            return Err(argumento(format!("una imagen {:?} de {} bytes con paso {}: no es posible", f, pedido.bytes, pedido.paso)));
        }
        let largo = pedido.bytes.next_multiple_of(PAGINA);
        let fijada = self.rm.b.dma.fijar(pedido.memoria, pedido.desde, largo as usize, mapeo::LEER | mapeo::ESCRIBIR)?;
        let memoria = pedido.memoria.clonar(CLON_REBANADA, pedido.desde, largo).con("MemoriaClonar(memoria ajena)")?;
        self.guardar(Almacen::Ajena(Rc::new(fijada)), Some((f, pedido.paso)), memoria)
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        match &self.bufers.get(&bufer)?.almacen {
            Almacen::Video(b) => Some((self.video.memoria(), b.inicio())),
            _ => None,
        }
    }

    fn memoria(&self) -> EstadoMemoria {
        let sistema = self.bufers.values().filter(|r| matches!(r.almacen, Almacen::Sistema(_))).map(|r| r.almacen.largo());
        EstadoMemoria { video: self.video.total, visible: self.video.visible, video_libre: self.video.libre(), sistema: sistema.sum() }
    }

    // --- Pantalla -------------------------------------------------------------------------

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        let deseos = self.deseos(cambios)?;
        self.pantalla()?.revisar(&deseos)
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        if matches!(cuando, Cuando::ConAviso(_)) && !self.capacidades().cambio_con_aviso {
            return Err(Fallo::no_soportado("avisar cuándo entra un cambio sin interrupciones"));
        }
        let deseos = self.deseos(cambios)?;
        let solo_imagen = cambios.iter().all(|c| {
            c.senal.is_none() && c.cursor.is_none() && c.gama.is_none() && c.matriz.is_none() && c.variable.is_none() && c.planos.iter().all(|p| p.plano == ClasePlano::Primario)
        });
        if !solo_imagen {
            self.pantalla()?.revisar(&deseos)?;
        }
        if let Some(o) = &self.partes.operador {
            // Lo que se está dibujando tiene que terminar antes de mostrarse.
            o.esperar(o.ultima(), PLAZO_US)?;
        }
        let entrada = if cuando == Cuando::Inmediato { Entrada::Inmediata } else { Entrada::Blanqueo };
        self.poner(&deseos, entrada)?;
        for c in cambios.iter().filter(|c| !matches!(c.senal, Some(Senal::Apagar))) {
            match cuando {
                Cuando::EnVsync => self.pantalla()?.terminar(c.conector)?,
                Cuando::ConAviso(marca) => self.pantalla()?.avisar_entrada(c.conector, marca),
                Cuando::Ahora | Cuando::Inmediato => {}
            }
        }
        Ok(())
    }

    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        self.pantalla()?.terminar(conector)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        self.pantalla()?.mover_cursor(conector, x, y)
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        self.pantalla()?.esperar_blanqueo(conector)
    }

    fn avisar_vsync(&mut self, conector: u32, si: bool) -> Result<bool, Fallo> {
        let puede = self.capacidades().vsync;
        self.pantalla()?.avisar_blanqueo(conector, si && puede)?;
        Ok(si && puede)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let p = match self.pantalla() {
            Ok(p) => p,
            Err(f) => return alloc::vec![f],
        };
        let (deseos, mut fallos) = p.deseos_firmware();
        if deseos.is_empty() {
            return fallos;
        }
        if let Err(f) = p.poner(&deseos, Entrada::Blanqueo) {
            fallos.push(f.en("volver a la imagen del firmware"));
            p.rehacer();
            fallos.extend(p.poner(&deseos, Entrada::Blanqueo).err().map(|f| f.en("volver a la imagen del firmware con los canales nuevos")));
        }
        fallos
    }

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        self.pantalla()?.encender_audio(conector, monitor)
    }

    fn apagar_audio(&mut self, conector: u32) {
        let Some(p) = self.partes.pantalla.as_mut() else { return };
        if let Err(f) = p.apagar_audio(conector) {
            self.diario.avisar(format!("aviso de la gráfica: al apagar el sonido del conector {}: {}", conector, f));
        }
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        self.pantalla()?.brillo(conector)
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        self.pantalla()?.fijar_brillo(conector, brillo)
    }

    // --- Operaciones 2D -------------------------------------------------------------------

    fn operar(&mut self, o: &Operacion2d) -> Result<u64, Fallo> {
        let destino = self.hoja(o.destino)?;
        let origen = if matches!(o.que, Que2d::Llenar { .. }) { None } else { Some(self.hoja(o.origen)?) };
        let caido = self.partes.operador.as_ref().and_then(|x| x.canal().caido());
        if let Some(f) = caido {
            self.recuperar_operador(&f);
        }
        self.video.asentar();
        let op = self.partes.operador.as_mut().ok_or_else(|| falta("el motor de las operaciones 2D"))?;
        let valla = match (o.que, origen) {
            (Que2d::Llenar { color }, _) => op.llenar(&destino, &o.hasta, color)?,
            (Que2d::Copiar, Some(origen)) => op.copiar(&origen, &o.desde, &destino, o.hasta.x, o.hasta.y)?,
            (que, Some(origen)) => op.pasar(que, &origen, &o.desde, &destino, &o.hasta)?,
            (que, None) => return Err(argumento(format!("la operación {:?} necesita un origen", que))),
        };
        self.ultima_valla = valla;
        Ok(valla)
    }

    fn esperar_valla(&mut self, motor: Option<Motor>, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        if motor.is_some() {
            return Err(Fallo::no_soportado("esperar la valla de un motor suelto: aquí se esperan los trabajos"));
        }
        if self.perdidas.iter().any(|(a, b)| valla > *a && valla <= *b) {
            return Err(Fallo::nuevo(Causa::Ausente, format!("la operación {} se perdió: la gráfica se colgó o durmió", valla)));
        }
        let o = self.partes.operador.as_ref().ok_or_else(|| falta("el motor de las operaciones 2D"))?;
        o.esperar(valla, plazo_us)
    }

    fn terminar(&mut self) -> Result<(), Fallo> {
        let Some(o) = &self.partes.operador else { return Ok(()) };
        let r = o.esperar(o.ultima(), PLAZO_US);
        if let Err(f) = &r {
            self.recuperar_operador(f);
        }
        r
    }

    // --- Programas ------------------------------------------------------------------------

    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        self.con_clientes(|c, e| c.abrir(e))
    }

    fn cerrar_cliente(&mut self, cliente: u32) -> Result<(), Fallo> {
        self.clientes.cerrar(cliente);
        Ok(())
    }

    fn mapear(&mut self, cliente: u32, bufer: u32, direccion: u64, escribir: bool, _ejecutar: bool) -> Result<(), Fallo> {
        let almacen = self.bufer(bufer)?.almacen.clone();
        self.clientes.mapear(cliente, almacen, direccion, escribir)
    }

    fn desmapear(&mut self, cliente: u32, direccion: u64) -> Result<(), Fallo> {
        self.clientes.desmapear(cliente, direccion)
    }

    fn ordenar(&mut self, cliente: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        self.con_clientes(|c, e| c.ordenar(e, cliente, motor, palabras))
    }

    fn dibujar(&mut self, cliente: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        self.con_clientes(|c, e| c.dibujar(e, cliente, cuadro))
    }

    fn estado_trabajo(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        self.clientes.estado(trabajo)
    }

    fn esperar_trabajo(&mut self, trabajo: u64) -> Result<(), Fallo> {
        self.clientes.esperar(trabajo)
    }

    fn abrir_codec(&mut self, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        if pedido.codifica {
            return Err(Fallo::no_soportado("escribir video: no hay especificación pública de cómo se le ordena al codificador"));
        }
        let hay = self.codecs().into_iter().find(|c| c.norma == pedido.norma);
        let c = hay.ok_or_else(|| Fallo::no_soportado(&format!("leer {:?} con esta gráfica", pedido.norma)))?;
        if pedido.formato != Formato::Nv12 {
            return Err(Fallo::no_soportado(&format!("dejar el video en {:?}: solo en Nv12", pedido.formato)));
        }
        if pedido.ancho > c.ancho_maximo || pedido.alto > c.alto_maximo {
            return Err(Fallo::no_soportado(&format!("un video de {}×{}: el lado máximo es {}", pedido.ancho, pedido.alto, codec::LADO)));
        }
        self.con_clientes(|c, e| c.abrir_codec(e, cliente))
    }

    fn cerrar_codec(&mut self, codec: u32) -> Result<(), Fallo> {
        self.clientes.cerrar_codec(codec)
    }

    /// Las referencias las guarda el códec aparte: las que se nombran no se usan.
    fn decodificar(&mut self, codec: u32, cuadro: &Decodificar<'_>) -> Result<u64, Fallo> {
        let r = self.bufer(cuadro.destino)?;
        let (forma, paso) = r.forma.ok_or_else(|| argumento(format!("el búfer {} no es una imagen", cuadro.destino)))?;
        let salida = Salida { almacen: r.almacen.clone(), formato: forma.formato, ancho: forma.ancho, alto: forma.alto, paso };
        self.con_clientes(|c, _| c.decodificar(codec, cuadro.datos, salida))
    }

    fn codificar(&mut self, _codec: u32, _cuadro: &Codificar) -> Result<u64, Fallo> {
        Err(Fallo::no_soportado("codificar video"))
    }

    fn tomar_codificado(&mut self, _codec: u32, _trabajo: u64) -> Result<Codificado, Fallo> {
        Err(Fallo::no_soportado("codificar video"))
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        if let Some(a) = self.arbol.as_ref().filter(|_| !self.rm.b.ausente()) {
            let b = &self.rm.b;
            let pendiente = a.tomar(b);
            let trae = |cual: u16| Arbol::trae(&pendiente, a.vector(cual));
            let (gsp, pantalla) = (trae(bloque::GSP), trae(bloque::PANTALLA) || trae(bloque::PANTALLA_RAPIDA));
            if gsp {
                let (_, otros) = atender_gsp(b);
                if otros != 0 {
                    sucesos.push(Suceso::Aviso(format!("el GSP interrumpe por {:#x}", otros)));
                }
            }
            if let Some(p) = self.partes.pantalla.as_mut().filter(|_| pantalla) {
                sucesos.extend(p.atender());
            }
            if gsp {
                sucesos.extend(self.recoger());
            }
        }
        let b = &self.rm.b;
        if let Some(a) = &self.arbol {
            a.rearmar(b);
        }
        let Some(v) = &self.vectores else { return sucesos };
        if !v.es_linea() && !b.chip.con_fsp() {
            // La gráfica no manda otro MSI hasta que se le dice.
            b.r.escribir32(0x8_8704, 0);
        }
        if let Err(f) = v.confirmar(numero) {
            sucesos.push(Suceso::Aviso(format!("la interrupción {}: {}", numero, f)));
        }
        sucesos
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if self.rm.b.ausente() || self.caida.is_some() {
            return Vec::new();
        }
        // Por si se perdió una interrupción.
        let mut sucesos = self.recoger();
        if self.rm.muerto() {
            let porque = self.rm.rpc.borrow().muerto.clone().unwrap_or_default();
            let f = Fallo::nuevo(Causa::PlazoVencido, format!("el GSP dejó de atender: {}", porque));
            sucesos.push(Suceso::Aviso(f.texto.clone()));
            match self.reiniciar_todo(&f) {
                Ok(s) => sucesos.extend(s),
                Err(f) => {
                    sucesos.push(Suceso::Aviso(f.texto.clone()));
                    self.caida = Some(f);
                }
            }
            return sucesos;
        }
        if let Some(p) = self.partes.pantalla.as_mut() {
            sucesos.extend(p.vigilar());
        }
        sucesos.extend(self.clientes.vigilar().into_iter().map(Suceso::Aviso));
        let ahora = Instante::ahora().como_ns();
        let colgado = self.partes.operador.as_ref().and_then(|o| {
            let c = o.canal();
            let hecho = c.hecho();
            if !c.ocupado() || self.avance.0 != hecho {
                self.avance = (hecho, ahora);
                return None;
            }
            (ahora - self.avance.1 > PLAZO_US as i64 * 1000).then(|| Fallo::plazo(&c.describir()))
        });
        if let Some(f) = colgado {
            sucesos.push(Suceso::Aviso(format!("las operaciones 2D se colgaron: {}", f)));
            sucesos.extend(self.recuperar_operador(&f));
        }
        sucesos
    }

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        let r = self.reiniciar_todo(&Fallo::nuevo(Causa::Ausente, "la gráfica se reinició por orden de quien usa la máquina"));
        if let Err(f) = &r {
            self.caida = Some(f.clone());
        }
        r
    }

    fn medidas(&mut self) -> Medidas {
        self.partes.energia.as_ref().filter(|_| !self.rm.muerto()).map(|e| e.medidas()).unwrap_or_default()
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        self.partes.energia.as_mut().ok_or_else(|| falta("el manejo de energía"))?.fijar_perfil(perfil)?;
        self.perfil = perfil;
        Ok(())
    }

    // Sin una orden publicada no se escribe nada: lo lleva el GSP.

    fn fijar_ventilador(&mut self, como: &Ventilacion) -> Result<(), Fallo> {
        match como {
            Ventilacion::Automatica => Ok(()),
            _ => Err(sin_orden_publica("gobernar el ventilador de la gráfica")),
        }
    }

    fn limite_potencia(&mut self) -> Result<LimitePotencia, Fallo> {
        Err(sin_orden_publica("leer el límite de consumo de la gráfica"))
    }

    fn fijar_limite_potencia(&mut self, _vatios: u32) -> Result<(), Fallo> {
        Err(sin_orden_publica("cambiar el límite de consumo de la gráfica"))
    }

    fn rango_reloj(&mut self, _reloj: Reloj) -> Result<(u32, u32), Fallo> {
        Err(sin_orden_publica("saber el rango de los relojes de la gráfica"))
    }

    fn fijar_reloj(&mut self, _reloj: Reloj, _minimo: u32, _maximo: u32) -> Result<(), Fallo> {
        Err(sin_orden_publica("poner topes a los relojes de la gráfica"))
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        let una = |parte: &str, nombre: &str, resultado| Comprobacion { parte: String::from(parte), nombre: String::from(nombre), resultado };
        match parte {
            Parte::Bios => {
                let v = self.arranque.version_bios.map(|v| format!("{:02x}.{:02x}.{:02x}.{:02x}.{:02x}", v[0], v[1], v[2], v[3], v[4]));
                alloc::vec![una("BIOS", "versión", v.ok_or_else(|| Fallo::no_soportado("leer el BIOS: en esta gráfica no hace falta")))]
            }
            Parte::Pantalla => {
                let conectores = match self.conectores() {
                    Ok(l) => l,
                    Err(f) => return alloc::vec![una("pantalla", "conectores", Err(f))],
                };
                let mut lista = alloc::vec![una("pantalla", "conectores", Ok(format!("{}", conectores.len())))];
                for c in conectores.iter().filter(|c| c.conectado) {
                    lista.push(una("pantalla", &format!("EDID del conector {}", c.id), self.edid(c.id).map(|e| format!("{} bytes", e.len()))));
                }
                for e in self.encendidas() {
                    lista.push(una("pantalla", &format!("cuadros del conector {}", e.conector), self.esperar_vsync(e.conector).map(|_| String::from("corren"))));
                }
                let fallos = self.restaurar();
                lista.push(una("pantalla", "volver a la imagen del firmware", fallos.into_iter().next().map_or(Ok(String::from("bien")), Err)));
                lista
            }
            Parte::Motores => {
                let r = self.partes.motores.as_ref().map(|m| m.describir()).ok_or_else(|| falta("la lista de motores"));
                alloc::vec![una("motores", "lista", r)]
            }
            Parte::Aceleracion => {
                let mut lista = self.probar_operaciones();
                if !self.codecs().is_empty() {
                    let nombre = String::from("leer H.264");
                    lista.push(Comprobacion { parte: String::from("video"), nombre, resultado: self.probar_codec() });
                }
                lista
            }
            Parte::Dibujo => self.probar_dibujo(),
        }
    }
}
