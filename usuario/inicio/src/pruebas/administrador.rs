//! Administrador de aparatos (servicio de modo usuario): se lanza desde el
//! paquete de arranque con `biblioteca::lanzar` (`ProcesoCrear`,
//! `ProcesoCargar`, `HiloCrear`, `ProcesoDarManija`, `ProcesoIniciar`), se le pide la lista de aparatos de
//! la máquina, se comprueba que los nombres son estables, se suscribe a sus
//! avisos y a los del núcleo (`AparatoEventos`) y se comprueba su política
//! (el puente del anfitrión y un nombre inexistente no se entregan; el
//! almacenamiento solo se lista). La entrega de un aparato por el
//! servicio la hace la prueba de aparatos (`uno_seguro`), y sus avisos de
//! entrega y devolución se comprueban después con `avisos_de_la_entrega`: así
//! ningún aparato se entrega dos veces y el núcleo no reinicia ninguno.
//! Esta sección no pide aparatos de almacenamiento: los toma el servicio
//! `disco` por una conexión con el administrador (sección `disco`).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Identidad;
use administrador::{Cliente, EntradaAparato, EventoAparato, NOMBRE_CANAL, Suscripcion, nombres, rutas};
use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{InfoAparato, SIN_PADRE, TipoRecurso, evento_aparato, papel, paquete};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::Instante;
use nv::{Aparato, Canal, Error, Puerto};

use crate::apoyo::plazo_ms;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Nombre del archivo del servicio en el paquete de arranque.
const ARCHIVO: &str = "administrador.elf";
const CLASE_ALMACENAMIENTO: u8 = 0x01;
/// Clave de los avisos del núcleo en el puerto de esta prueba.
const CLAVE_AVISOS: u64 = 0xA7A2;
/// Cuántos avisos se leen como mucho en `avisos_de_la_entrega`: los de todo lo
/// que entregaron los manejadores antes (disco, red y, si comparten grupo con
/// ellos, también usb, dentro del anfitrión) más los de la prueba de aparatos.
const MAX_AVISOS: usize = 32;

/// Lo que queda vivo de esta sección para la prueba de aparatos.
pub struct Prueba {
    lanzado: Lanzado,
    cliente: Cliente,
    suscripcion: Option<Suscripcion>,
    /// Puerto suscrito a los avisos del núcleo y la generación al suscribirse.
    avisos: Option<(Puerto, u64)>,
    lista: Vec<EntradaAparato>,
}

impl Prueba {
    /// El proceso del administrador (está en el camino al disco: el respaldo lo excluye).
    pub fn proceso(&self) -> &nv::Proceso {
        &self.lanzado.proceso
    }

    /// Abre otra conexión con el servicio y devuelve su extremo, para dárselo
    /// a otro programa (por ejemplo, el servicio de disco).
    pub fn conexion_para_otro(&self) -> Result<Canal, Falla> {
        self.cliente.conectar_canal().en("administrador: CONECTAR")
    }

    /// La lista de aparatos del servicio tal como está ahora y su generación.
    pub fn listar_actual(&self) -> Result<(Vec<EntradaAparato>, u64), Falla> {
        self.cliente.listar().en("administrador: LISTAR")
    }

    /// Con qué se le busca controlador a un aparato de la lista.
    pub fn identidad(&self, e: &EntradaAparato) -> Result<Identidad, Falla> {
        self.cliente.identidad(e).en("administrador: IDENTIDAD")
    }

    /// Abre otra conexión con el servicio y devuelve su canal, para dárselo
    /// a otro programa (el servicio de sonido pide sus controladores por ahí).
    pub fn conexion_nueva(&self) -> Result<Canal, Falla> {
        let otra = self.cliente.conectar().en("administrador: CONECTAR")?;
        Ok(otra.en_canal())
    }

    /// Abre otra conexión con el servicio y devuelve su extremo de canal, para
    /// entregárselo a otro programa (el servicio `red` pide así su aparato).
    pub fn conectar_canal(&self) -> Result<Canal, Falla> {
        self.cliente.conectar_canal().en("administrador: CONECTAR")
    }

    /// `true` si el administrador lista un aparato con ese fabricante y modelo.
    pub fn tiene_aparato(&self, fabricante: u16, aparato: u16) -> bool {
        self.lista.iter().any(|e| e.fabricante == fabricante && e.aparato == aparato && !e.desconocido())
    }

    /// Abre otra conexión con el servicio (para dársela a otro programa).
    pub fn conectar(&self) -> Result<Cliente, Falla> {
        self.cliente.conectar().en("administrador: CONECTAR")
    }

    /// Pide al servicio el aparato con esa dirección, por su nombre.
    pub fn obtener(&self, direccion: u32) -> Result<(Aparato, String), Falla> {
        let e = self
            .lista
            .iter()
            .find(|e| e.direccion == direccion && !e.desconocido())
            .ok_or_else(|| Falla::texto(format!("el administrador no tiene el aparato {:#x} en su lista", direccion)))?;
        let nombre = String::from(e.nombre());
        let aparato = self.cliente.obtener(&nombre).en("administrador: OBTENER")?;
        Ok((aparato, nombre))
    }
}

/// Lanza el servicio sin probarlo.
pub fn encender(ctx: &Ctx, programas: &[ProgramaInicial]) -> Result<Prueba, Falla> {
    let mut lanzamiento = None;
    lanzar_servicio(ctx, programas, &mut lanzamiento)?;
    let (lanzado, cliente) = lanzamiento.ok_or_else(|| Falla::texto("no quedó lanzado"))?;
    Ok(Prueba { lanzado, cliente, suscripcion: None, avisos: None, lista: Vec::new() })
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, programas: &[ProgramaInicial]) -> Option<Prueba> {
    informe.seccion("administrador de aparatos");
    let mut lanzamiento: Option<(Lanzado, Cliente)> = None;
    informe.probar("Lanzar el administrador (ProcesoCrear, ProcesoCargar, ProcesoDarManija, ProcesoIniciar)", || {
        lanzar_servicio(ctx, programas, &mut lanzamiento)
    });
    let (lanzado, cliente) = lanzamiento?;
    let mut prueba = Prueba { lanzado, cliente, suscripcion: None, avisos: None, lista: Vec::new() };

    informe.probar("AparatoEventos (suscripción a los avisos del núcleo)", || suscribir_nucleo(ctx, &mut prueba));
    informe.probar_con("Lista de aparatos de la máquina (LISTAR)", |detalle| listar(ctx, &mut prueba, detalle));
    informe.probar("Nombres estables (otra lectura, otra conexión y cálculo propio)", || estables(ctx, &prueba));
    informe.probar("Suscripción a los avisos del administrador", || {
        let s = prueba.cliente.suscribir().en("administrador: SUSCRIBIR")?;
        prueba.suscripcion = Some(s);
        Ok(dice("le dio al servicio un extremo de canal para sus avisos", "aceptado"))
    });
    informe.probar("Política: el almacenamiento se lista; puente del anfitrión y nombre inexistente no se entregan", || politica(&prueba));
    Some(prueba)
}

fn lanzar_servicio(ctx: &Ctx, programas: &[ProgramaInicial], salida: &mut Option<(Lanzado, Cliente)>) -> R {
    let programa = programas
        .iter()
        .find(|p| p.nombre == ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", ARCHIVO), Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let recurso = ctx.raiz()?.derivar(TipoRecurso::Aparatos).en("RecursoDerivar(Aparatos)")?;
    let acpi = ctx.raiz()?.derivar(TipoRecurso::Acpi).en("RecursoDerivar(Acpi)")?;
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let entregas = vec![
        Entrega {
            manija: recurso.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Aparatos as u32,
            nombre: String::from("aparatos"),
        },
        Entrega { manija: acpi.en_manija(), papel: papel::RECURSO, indice: TipoRecurso::Acpi as u32, nombre: String::from("acpi") },
        Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(NOMBRE_CANAL) },
    ];
    let inicio = Instante::ahora();
    let archivo = Archivo { nombre: ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "administrador", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let tardo = inicio.transcurrido();
    let id = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    let medido = format!(
        "proceso {} cargado en {:#x} (entrada {:#x}) en {}; {} KiB de ELF",
        id,
        lanzado.cargado.base,
        lanzado.cargado.entrada,
        tardo,
        largo / 1024
    );
    *salida = Some((lanzado, Cliente::nuevo(nuestro)));
    Ok(dice("cargó administrador.elf con su mensaje inicial (recursos de aparatos y de ACPI y canal del servicio) y lo arrancó", medido))
}

fn suscribir_nucleo(ctx: &Ctx, prueba: &mut Prueba) -> R {
    let recurso = ctx.raiz()?.derivar(TipoRecurso::Aparatos).en("RecursoDerivar(Aparatos)")?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let generacion = Aparato::suscribir_eventos(&recurso, &puerto, CLAVE_AVISOS).en("AparatoEventos")?;
    exigir(
        matches!(puerto.esperar_uno(plazo_ms(1)), Err(Error::PlazoVencido)),
        || "llegó un aviso de aparatos sin que nada cambiara".into(),
    )?;
    prueba.avisos = Some((puerto, generacion));
    Ok(dice("suscribió un puerto propio con el recurso de aparatos", format!("generación actual {}", generacion)))
}

fn enumerar_nucleo(ctx: &Ctx) -> Result<Vec<InfoAparato>, Falla> {
    let raiz = ctx.raiz()?;
    let mut lista = Vec::new();
    let mut indice = 0u32;
    loop {
        match Aparato::enumerar(raiz, indice) {
            Ok(info) => lista.push(info),
            Err(Error::NoEncontrado) => break,
            Err(e) => return Err(Falla::con_error(format!("AparatoEnumerar({})", indice), e)),
        }
        indice += 1;
        exigir(indice < 1024, || "la enumeración no termina en 1024 aparatos".into())?;
    }
    Ok(lista)
}

fn direccion(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}

fn listar(ctx: &Ctx, prueba: &mut Prueba, detalle: &mut Vec<String>) -> R {
    let inicio = Instante::ahora();
    let (lista, generacion) = prueba.cliente.listar().en("administrador: LISTAR")?;
    let tardo = inicio.transcurrido();
    let nucleo = enumerar_nucleo(ctx)?;
    let registrados = lista.iter().filter(|e| e.es_pci() && !e.desconocido()).count();
    exigir(registrados == nucleo.len(), || {
        format!("el administrador lista {} aparatos y el núcleo enumera {}", registrados, nucleo.len())
    })?;
    for info in &nucleo {
        exigir(lista.iter().any(|e| e.direccion == info.direccion && !e.desconocido()), || {
            format!("falta {} en la lista del administrador", direccion(info.direccion))
        })?;
    }
    for (i, e) in lista.iter().enumerate() {
        exigir(!e.nombre().is_empty() && !e.ruta().is_empty(), || {
            format!("{} no tiene nombre o ruta", direccion(e.direccion))
        })?;
        exigir(!lista[..i].iter().any(|o| o.nombre() == e.nombre()), || format!("el nombre «{}» se repite", e.nombre()))?;
        exigir(!lista[..i].iter().any(|o| o.ruta() == e.ruta() && !o.desconocido() && !e.desconocido()), || {
            format!("la ruta «{}» se repite", e.ruta())
        })?;
        exigir(e.padre == SIN_PADRE || lista.iter().any(|p| p.direccion == e.padre), || {
            format!("el padre de {} no está en la lista", e.nombre())
        })?;
    }
    for e in &lista {
        let mut marcas = String::new();
        if e.entregado() {
            marcas.push_str(&format!(" entregado al proceso {}", e.proceso));
        }
        if e.retirado() {
            marcas.push_str(" retirado");
        }
        if e.desconocido() {
            marcas.push_str(" desconocido");
        }
        if !e.es_pci() {
            detalle.push(format!("{:<16} {}{}", e.nombre(), e.ruta(), marcas));
            continue;
        }
        detalle.push(format!(
            "{:<16} {:<28} {} {:04x}:{:04x} grupo {}{}",
            e.nombre(),
            e.ruta(),
            direccion(e.direccion),
            e.fabricante,
            e.aparato,
            e.grupo,
            marcas
        ));
    }
    let cantidad = lista.len();
    prueba.lista = lista;
    Ok(dice(
        "pidió la lista al servicio y la comparó con AparatoEnumerar",
        format!(
            "{} aparatos con nombre y ruta únicos ({} PCI y {} de otros buses) en {} (generación {})",
            cantidad,
            nucleo.len(),
            prueba.lista.iter().filter(|e| !e.es_pci()).count(),
            tardo,
            generacion
        ),
    ))
}

fn estables(ctx: &Ctx, prueba: &Prueba) -> R {
    // Otra conexión, otra lectura: los mismos nombres y rutas.
    let otra = prueba.cliente.conectar().en("administrador: CONECTAR")?;
    let (segunda, _) = otra.listar().en("administrador: LISTAR (otra conexión)")?;
    exigir(segunda.len() == prueba.lista.len(), || {
        format!("la segunda lectura trae {} aparatos y la primera {}", segunda.len(), prueba.lista.len())
    })?;
    for e in &prueba.lista {
        let igual = segunda.iter().find(|o| o.direccion == e.direccion && o.desconocido() == e.desconocido());
        exigir(igual.is_some_and(|o| o.nombre() == e.nombre() && o.ruta() == e.ruta()), || {
            format!("{} cambió de nombre o de ruta entre dos lecturas", e.nombre())
        })?;
    }
    // El mismo cálculo hecho aquí, desde el árbol del núcleo.
    let nucleo = enumerar_nucleo(ctx)?;
    let propias = rutas(&nucleo);
    let propios = nombres(&nucleo, &propias);
    for (k, info) in nucleo.iter().enumerate() {
        let e = prueba.lista.iter().find(|e| e.direccion == info.direccion && !e.desconocido());
        exigir(e.is_some_and(|e| e.nombre() == propios[k] && e.ruta() == propias[k]), || {
            format!("{}: el servicio y el cálculo propio no coinciden ({} {})", direccion(info.direccion), propios[k], propias[k])
        })?;
        // La ruta no lleva números de bus: solo dispositivo.función desde el bus raíz.
        exigir(!propias[k].contains('?'), || format!("la ruta de {} no llega al bus raíz", propios[k]))?;
    }
    Ok(dice(
        "comparó dos lecturas (la segunda por otra conexión) y el cálculo propio desde el árbol del núcleo",
        format!("{} nombres y rutas iguales en las tres", nucleo.len()),
    ))
}

fn politica(prueba: &Prueba) -> R {
    let mut hechos: Vec<String> = Vec::new();
    // Del almacenamiento aquí
    // solo se comprueba que figura en la lista y que no se entregó a nadie; lo
    // pide el servicio `disco` en su sección.
    let almacenamiento: Vec<&EntradaAparato> =
        prueba.lista.iter().filter(|e| e.clase == CLASE_ALMACENAMIENTO && !e.desconocido()).collect();
    for e in &almacenamiento {
        exigir(!e.entregado(), || format!("{} ya estaba entregado antes de lanzar el servicio de disco", e.nombre()))?;
    }
    hechos.push(format!(
        "{} aparatos de almacenamiento listados y libres (los toma el servicio de disco)",
        almacenamiento.len()
    ));
    // Solo el puente del anfitrión (06:00), que el núcleo siempre trata como
    // del sistema y niega antes de tocar nada.
    if let Some(p) = prueba.lista.iter().find(|e| e.clase == 0x06 && e.subclase == 0x00 && !e.desconocido()) {
        match prueba.cliente.obtener(p.nombre()) {
            Err(Error::SinDerechos) => hechos.push(format!("{} (puente del anfitrión) rechazado por el núcleo", p.nombre())),
            Ok(_) => return Err(Falla::texto(format!("el núcleo entregó el puente {}", p.nombre()))),
            Err(otro) => return Err(Falla::con_error(format!("OBTENER({}) debía dar SinDerechos", p.nombre()), otro)),
        }
    }
    match prueba.cliente.obtener("no-existe0") {
        Err(Error::NoEncontrado) => hechos.push(String::from("nombre inexistente: NoEncontrado")),
        Ok(_) => return Err(Falla::texto("el servicio entregó un aparato con un nombre que no existe")),
        Err(otro) => return Err(Falla::con_error("OBTENER(no-existe0) debía dar NoEncontrado", otro)),
    }
    Ok(dice("pidió lo que no se entrega", hechos.join("; ")))
}

/// Después de que la prueba de aparatos tomó `direccion` por el servicio y
/// la soltó: los avisos ENTREGADO y SOLTADO llegaron al puerto propio (del
/// núcleo, con generaciones seguidas) y a la suscripción del servicio (con el
/// nombre), y la lista del servicio la muestra libre otra vez.
pub fn avisos_de_la_entrega(informe: &mut Informe, prueba: &mut Prueba, direccion_entregada: Option<u32>) {
    informe.seccion("administrador de aparatos: avisos");
    informe.probar_con("Avisos de la entrega y la devolución (núcleo y administrador)", |detalle| {
        avisos(prueba, direccion_entregada, detalle)
    });
}

fn evento_nombre(evento: u32) -> &'static str {
    match evento {
        evento_aparato::RETIRADO => "RETIRADO",
        evento_aparato::REGRESO => "REGRESO",
        evento_aparato::ENTREGADO => "ENTREGADO",
        evento_aparato::SOLTADO => "SOLTADO",
        evento_aparato::RANURA => "RANURA",
        evento_aparato::DESCONOCIDO => "DESCONOCIDO",
        evento_aparato::DESCONOCIDO_RETIRADO => "DESCONOCIDO_RETIRADO",
        evento_aparato::NUEVO => "NUEVO",
        evento_aparato::PEDIDO_EXPULSION => "PEDIDO_EXPULSION",
        evento_aparato::EXPULSION_CANCELADA => "EXPULSION_CANCELADA",
        administrador::RESINCRONIZADO => "RESINCRONIZADO",
        administrador::PUBLICADO => "PUBLICADO",
        _ => "?",
    }
}

fn avisos(prueba: &mut Prueba, direccion_entregada: Option<u32>, detalle: &mut Vec<String>) -> R {
    let d = direccion_entregada.ok_or_else(|| {
        Falla::con_error("la prueba de aparatos no tomó ningún aparato: no hubo entrega que avisar", Error::NoSoportado)
    })?;
    let id_servicio = prueba.lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    let nombre = prueba
        .lista
        .iter()
        .find(|e| e.direccion == d && !e.desconocido())
        .map(|e| String::from(e.nombre()))
        .unwrap_or_default();

    // Avisos del núcleo en el puerto propio.
    let (puerto, generacion_inicial) = prueba.avisos.as_ref().ok_or_else(|| Falla::texto("no hubo suscripción al núcleo"))?;
    let mut vistos: Vec<(u32, u32, u64, u64)> = Vec::new();
    while vistos.len() < MAX_AVISOS {
        match puerto.esperar_uno(plazo_ms(1000)) {
            Ok(p) if p.tipo == paquete::APARATO => {
                let v = (p.datos[0] as u32, (p.datos[0] >> 32) as u32, p.datos[1], p.datos[3]);
                detalle.push(format!(
                    "núcleo: generación {} {} {} proceso {}",
                    v.2,
                    evento_nombre(v.0),
                    direccion(v.1),
                    v.3
                ));
                vistos.push(v);
                if v.0 == evento_aparato::SOLTADO && v.1 == d {
                    break;
                }
            }
            Ok(_) => {}
            Err(Error::PlazoVencido) => break,
            Err(e) => return Err(Falla::con_error("PuertoEsperar(avisos de aparatos)", e)),
        }
    }
    let entregado = vistos.iter().position(|v| v.0 == evento_aparato::ENTREGADO && v.1 == d);
    let soltado = vistos.iter().position(|v| v.0 == evento_aparato::SOLTADO && v.1 == d);
    let (Some(i), Some(j)) = (entregado, soltado) else {
        return Err(Falla::texto(format!("el núcleo no avisó ENTREGADO y SOLTADO de {}", direccion(d))));
    };
    exigir(i < j, || "el núcleo avisó SOLTADO antes que ENTREGADO".into())?;
    exigir(vistos[i].3 == id_servicio, || {
        format!("ENTREGADO dice el proceso {} y quien lo pidió al núcleo fue el servicio ({})", vistos[i].3, id_servicio)
    })?;
    for (k, v) in vistos.iter().enumerate() {
        exigir(v.2 == generacion_inicial + 1 + k as u64, || {
            format!("las generaciones no van seguidas: se esperaba {} y llegó {}", generacion_inicial + 1 + k as u64, v.2)
        })?;
    }

    // Los mismos avisos por la suscripción al servicio, con el nombre.
    let suscripcion = prueba.suscripcion.as_ref().ok_or_else(|| Falla::texto("no hubo suscripción al administrador"))?;
    let mut del_servicio: Vec<EventoAparato> = Vec::new();
    while del_servicio.len() < MAX_AVISOS {
        match suscripcion.esperar(plazo_ms(1000)) {
            Ok(ev) => {
                detalle.push(format!(
                    "administrador: generación {} {} {} ({})",
                    ev.generacion,
                    evento_nombre(ev.evento),
                    ev.aparato.nombre(),
                    ev.aparato.ruta()
                ));
                let fin = ev.evento == evento_aparato::SOLTADO && ev.aparato.direccion == d;
                del_servicio.push(ev);
                if fin {
                    break;
                }
            }
            Err(Error::PlazoVencido) => break,
            Err(e) => return Err(Falla::con_error("administrador: esperar aviso", e)),
        }
    }
    for evento in [evento_aparato::ENTREGADO, evento_aparato::SOLTADO] {
        exigir(
            del_servicio.iter().any(|ev| ev.evento == evento && ev.aparato.direccion == d && ev.aparato.nombre() == nombre),
            || format!("el administrador no avisó {} de {}", evento_nombre(evento), nombre),
        )?;
    }

    // La lista del servicio, al día.
    let (lista, generacion) = prueba.cliente.listar().en("administrador: LISTAR")?;
    let e = lista.iter().find(|e| e.direccion == d && !e.desconocido()).ok_or_else(|| Falla::texto("el aparato ya no está en la lista"))?;
    exigir(!e.entregado(), || format!("{} sigue marcado como entregado", nombre))?;
    exigir(generacion >= vistos[j].2, || {
        format!("el servicio va en la generación {} y el núcleo ya avisó la {}", generacion, vistos[j].2)
    })?;
    Ok(dice(
        format!("{} ({}) se entregó por el servicio y se soltó", nombre, direccion(d)),
        format!(
            "el núcleo avisó ENTREGADO (proceso {}) y SOLTADO con generaciones seguidas; el administrador los reenvió con el nombre y su lista lo muestra libre",
            id_servicio
        ),
    ))
}
