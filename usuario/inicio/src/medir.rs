//! El grabador de mediciones: saca de los anillos del núcleo lo que graba
//! `nucleo/src/medicion/muestreo.rs`, lo junta en memoria y lo guarda con el
//! formato de `comun::medicion`. Lo lee `herramientas/leer-mediciones`.
//!
//! Se enciende y se apaga con Nuvarok andando: lo pide `sistema` por un canal
//! (`comun::medicion::grabador`), y apagado los hilos duermen. Si el núcleo arrancó
//! midiendo se junta desde el principio, y lo juntado espera a que `sistema` diga
//! dónde guardar: en la carpeta `CARPETA` del disco, o, sin instalación, en la zona
//! `Uso::Medicion` de la memoria USB.
//!
//! Un hilo junta y otro escribe, para que una escritura lenta no deje llenarse los
//! anillos. Lo que se anotó se escribe cada `CADA_NOTAS`, para que quede aunque la
//! máquina se pare; lo que se junta por sumas, cada `CADA_SUMAS`, y lo que describe a
//! la máquina entera, cada `CADA_TROZO`, para no estorbarle a lo que se mide.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use comun::bloques::AparatoBloques;
use comun::medicion::{
    ALINEACION, BYTES_FILA, BYTES_REGISTRO, CABECERA, CARPETA, CabeceraTrozo, EXTENSION, Meta, PALABRAS, PERIODO_NS, Procesador, SEGMENTO,
    SUMA_INICIAL, caja, clase, cuenta, grabador, modo, nota, orden, seccion, sumar,
};
use entorno::codec::Lector;
use nv::canal::ManijaRecibida;
use nv::consola::color;
use nv::estadisticas::Valor;
use nv::interfaz::{MedicionesCpu, MedicionesSistema, PLAZO_INFINITO};
use nv::sinc::{Condvar, Mutex};
use nv::tiempo::{Duracion, Instante, monotonico, pared};
use nv::{Canal, Inicio, Recurso, hilo, println};
use usb::BloquesUsb;

use crate::ctx::Ctx;
use crate::pruebas::usb::Prueba as Usb;
use crate::zona_usb::{self, Uso, ZonaUsb};

/// Cada cuánto se vacían los anillos.
const CADA_VUELTA: Duracion = Duracion::desde_ms(100);
const CADA_TROZO: Duracion = Duracion::desde_s(60);
/// Lo que se pierde como mucho si la máquina se congela, en el disco y en la USB, que
/// escribe despacio.
const CADA_NOTAS: Duracion = Duracion::desde_s(2);
const CADA_NOTAS_USB: Duracion = Duracion::desde_s(10);
/// Pilas, tablas y contadores: juntos ocupan mucho menos.
const CADA_SUMAS: Duracion = Duracion::desde_s(10);
/// Lo que se le pide a cada CPU de una vez.
const LECTURA: usize = 1024 * BYTES_REGISTRO;
/// Pilas distintas que se guardan por segmento; de las demás queda solo dónde estaban.
const MAX_PILAS: usize = 400_000;
/// Trozos que esperan a que se sepa dónde guardarlos.
const MAX_TROZOS: usize = 16;
/// Trozos que se sigue nombrando a un proceso que ya terminó: sus últimas notas pueden
/// llegar por otra CPU después de su final.
const TROZOS_TRAS_EL_FIN: u32 = 2;
/// Lo que se supone que ocupan las secciones que no crecen, hasta saberlo.
const LO_FIJO: usize = 512 * 1024;
const PAGINA: u64 = 4096;
/// Cuánto se espera a que el servicio USB reconozca la de arranque.
const ESPERA_USB: Duracion = Duracion::desde_s(20);
/// Lo que se guarda como mucho si nadie dijo otra cosa.
const LIMITE: u64 = 256 << 20;

struct EnUsb {
    cliente: usb::Cliente,
    zona: ZonaUsb,
}

enum Lugar {
    Disco(archivos::Cliente),
    Usb(EnUsb),
}

struct Trozo {
    bytes: Vec<u8>,
    /// Empieza un segmento.
    nuevo: bool,
}

struct Estado {
    /// Lo que se pidió.
    activa: bool,
    /// El hilo que junta está en una grabación.
    grabando: bool,
    /// El núcleo ya contestó que graba.
    encendida: bool,
    /// Se pide cerrar el trozo ya; se quita cuando está en `trozos`.
    cortar: bool,
    /// Lo que sigue va en otro segmento.
    otro_segmento: bool,
    lugar: Option<Arc<Lugar>>,
    limite: u64,
    /// Cambió el límite: hay que ver si sobra algo.
    revisar: bool,
    trozos: VecDeque<Trozo>,
    escribiendo: bool,
    /// Por qué dejó de medir solo.
    fallo: Option<String>,
}

struct Comun {
    estado: Mutex<Estado>,
    cambio: Condvar,
    inicio: &'static Inicio,
    raiz: Recurso,
    cpus: u32,
    usb: Mutex<Option<usb::Cliente>>,
    parada_guardada: AtomicBool,
}

pub struct Grabador(Arc<Comun>);

fn decir(texto: &str) {
    println!("{}medición: {}{}", color::ROJO_VIVO, texto, color::REINICIAR);
}

fn fallo(que: &str, e: nv::Error) -> String {
    format!("{}: {} ({:?})", que, e.nombre(), e)
}

/// Deja listo el grabador; si el núcleo arrancó midiendo, empieza a juntar.
pub fn empezar(ctx: &Ctx, inicio: &'static Inicio) -> Option<Grabador> {
    match lanzar(ctx, inicio) {
        Ok(g) => Some(g),
        Err(t) => {
            decir(&format!("no se podrá medir: {}", t));
            None
        }
    }
}

fn lanzar(ctx: &Ctx, inicio: &'static Inicio) -> Result<Grabador, String> {
    let raiz = ctx.raiz().map_err(|f| format!("{}", f))?;
    let raiz = Recurso::desde_manija(raiz.duplicar_igual().map_err(|e| fallo("duplicar el recurso raíz", e))?);
    let estado = Estado {
        activa: nv::medir::activa(),
        grabando: false,
        encendida: false,
        cortar: false,
        otro_segmento: false,
        lugar: None,
        limite: LIMITE,
        revisar: false,
        trozos: VecDeque::new(),
        escribiendo: false,
        fallo: None,
    };
    let comun = Arc::new(Comun { estado: Mutex::new(estado), cambio: Condvar::new(), inicio, raiz, cpus: ctx.cpus, usb: Mutex::new(None), parada_guardada: AtomicBool::new(false) });
    let (junta, escribe) = (comun.clone(), comun.clone());
    hilo::lanzar("medir", move || juntar(&junta)).map_err(|e| fallo("crear el hilo que junta", e))?.desprender();
    hilo::lanzar("medir-guardar", move || escribir(&escribe)).map_err(|e| fallo("crear el hilo que guarda", e))?.desprender();
    Ok(Grabador(comun))
}

impl Grabador {
    /// Ya hay servicio USB, por si no hay disco donde guardar.
    pub fn con_usb(&self, usb: Option<&Usb>) {
        let Some(usb) = usb else { return };
        match usb.cliente().conectar() {
            Ok(c) => *self.0.usb.tomar() = Some(c),
            Err(e) => decir(&fallo("conectar con el servicio USB", e)),
        }
    }

    /// El canal con el que `sistema` pide (`comun::medicion::grabador`).
    pub fn canal(&self) -> Result<Canal, String> {
        let (nuestro, suyo) = Canal::crear().map_err(|e| fallo("CanalCrear", e))?;
        let comun = self.0.clone();
        hilo::lanzar("medir-pedidos", move || atender(&comun, &nuestro)).map_err(|e| fallo("crear el hilo que atiende", e))?.desprender();
        Ok(suyo)
    }
}

// --- Lo que pide `sistema` --------------------------------------------------------

fn atender(c: &Comun, canal: &Canal) -> i64 {
    // Se cierra cuando `sistema` termina; el siguiente trae otro.
    while let Ok(p) = canal.esperar_peticion(PLAZO_INFINITO) {
        let texto = match pedido(c, &p.datos, p.manijas) {
            Ok(t) | Err(t) => t,
        };
        // Si ya no espera, no hay a quién decirle.
        let _ = canal.responder(p.id, texto.as_bytes());
    }
    0
}

fn pedido(c: &Comun, datos: &[u8], manijas: Vec<ManijaRecibida>) -> Result<String, String> {
    let malo = |e| fallo("un pedido de medición que no se entiende", e);
    let mut l = Lector(datos);
    match l.u32().map_err(malo)? {
        grabador::AJUSTAR => {
            let activa = l.u32().map_err(malo)? != 0;
            let limite = l.u64().map_err(malo)?;
            let disco = manijas.into_iter().next().map(|m| archivos::Cliente::nuevo(Canal::desde_manija(m.manija)));
            ajustar(c, activa, limite, disco)?;
        }
        grabador::CERRAR => cerrar(c),
        // Distinta en cada imagen: lo que miden sus programas.
        grabador::PEDIDA if c.inicio.con_medicion() => {
            let mut suma = SUMA_INICIAL;
            for (nombre, memoria) in c.inicio.programas() {
                suma = sumar(sumar(suma, nombre.as_bytes()), &memoria.tamano().unwrap_or(0).to_le_bytes());
            }
            return Ok(format!("{:016x}", suma));
        }
        grabador::PEDIDA => {}
        otra => return Err(format!("no hay un pedido de medición {}", otra)),
    }
    Ok(String::new())
}

/// Las paradas que se guardan.
const PARADAS: usize = 4;

/// Si el arranque anterior se paró de golpe, guarda lo que quedó de él: el registro del
/// núcleo, lo último que hizo cada CPU y el volcado (`comun::medicion::caja`).
fn guardar_parada(c: &Comun, a: &archivos::Cliente) -> Result<(), String> {
    let (caja, volcado) = (c.inicio.caja_previa(), c.inicio.volcado_previo());
    if (caja.is_none() && volcado.is_none()) || c.parada_guardada.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let mut v = Vec::from(caja::FIRMA_ARCHIVO);
    for parte in [c.inicio.registro_previo(), caja, volcado] {
        let largo = parte.map_or(0, |m| m.tamano().unwrap_or(0)) as usize;
        v.extend_from_slice(&(largo as u64).to_le_bytes());
        let desde = v.len();
        v.resize(desde + largo, 0);
        if let Some(m) = parte {
            m.leer(0, &mut v[desde..]).map_err(|e| fallo("leer lo que quedó del arranque anterior", e))?;
        }
    }
    let _ = a.crear_directorio(CARPETA, 0o700);
    let ruta = format!("{}/{}{}{}", CARPETA, caja::PREFIJO, pared() / 1_000_000_000, caja::EXTENSION);
    a.escribir_archivo(&ruta, &v, 0o600).map_err(|e| format!("guardar {}: {}", ruta, e))?;
    println!("La máquina se paró de golpe la vez pasada; lo que hacía quedó en {}", ruta);
    let mut hay: Vec<String> = a
        .directorio(CARPETA)
        .map_err(|e| format!("ver {}: {}", CARPETA, e))?
        .iter()
        .map(|x| String::from(x.nombre_texto()))
        .filter(|n| n.starts_with(caja::PREFIJO) && n.ends_with(caja::EXTENSION))
        .collect();
    hay.sort_unstable();
    for viejo in &hay[..hay.len().saturating_sub(PARADAS)] {
        a.borrar(&format!("{}/{}", CARPETA, viejo)).map_err(|e| format!("borrar la parada más vieja: {}", e))?;
    }
    Ok(())
}

fn ajustar(c: &Comun, activa: bool, limite: u64, disco: Option<archivos::Cliente>) -> Result<(), String> {
    if let Some(Err(t)) = disco.as_ref().map(|a| guardar_parada(c, a)) {
        decir(&t);
    }
    let mut e = c.estado.tomar();
    e.limite = limite;
    let mut disco = disco.map(|d| Arc::new(Lugar::Disco(d)));
    if activa && let Some(d) = disco.take() {
        (e.lugar, e.otro_segmento) = (Some(d), true);
    }
    if activa && e.lugar.is_none() {
        drop(e);
        let hallada = en_la_usb(c);
        e = c.estado.tomar();
        match hallada {
            Ok(u) => (e.lugar, e.otro_segmento) = (Some(Arc::new(Lugar::Usb(u))), true),
            Err(t) => {
                e.activa = false;
                e.trozos.clear();
                c.cambio.avisar_todos();
                return Err(format!("no hay dónde guardar: {}", t));
            }
        }
    }
    e.activa = activa;
    e.fallo = None;
    c.cambio.avisar_todos();
    if activa {
        e = c.cambio.esperar_mientras(e, |e| e.activa && !e.encendida);
    } else {
        e = c.cambio.esperar_mientras(e, |e| e.grabando || (e.lugar.is_some() && (e.escribiendo || !e.trozos.is_empty())));
        e.trozos.clear();
        // Lo que el núcleo midió al arrancar sin que esté encendida no se guarda.
        if let Some(d) = disco {
            (e.lugar, e.otro_segmento) = (Some(d), true);
        }
    }
    e.revisar = matches!(e.lugar.as_deref(), Some(Lugar::Disco(_)));
    c.cambio.avisar_todos();
    e.fallo.take().map_or(Ok(()), Err)
}

fn cerrar(c: &Comun) {
    let mut e = c.estado.tomar();
    e.cortar = e.grabando;
    c.cambio.avisar_todos();
    e = c.cambio.esperar_mientras(e, |e| (e.cortar && e.grabando) || (e.lugar.is_some() && (e.escribiendo || !e.trozos.is_empty())));
    // El que escribe ya soltó la suya: con esta se cierra la conexión.
    (e.lugar, e.otro_segmento) = (None, true);
    // Nadie guardará hasta que haya otro disco: que no se espere.
    let _ = c.raiz.medicion_encender(orden::SIN_LATIDO);
}

fn en_la_usb(c: &Comun) -> Result<EnUsb, String> {
    let cliente = {
        let usb = c.usb.tomar();
        let usb = usb.as_ref().ok_or_else(|| String::from("no hay instalación y el servicio USB no corre"))?;
        usb.conectar().map_err(|e| fallo("conectar con el servicio USB", e))?
    };
    let limite = Instante::ahora().mas(ESPERA_USB);
    loop {
        match zona_usb::encontrar(&cliente, c.inicio) {
            Ok((zona, _)) => return Ok(EnUsb { cliente, zona }),
            Err(f) if limite.vencido() => return Err(format!("{}", f)),
            Err(_) => hilo::dormir(Duracion::desde_ms(200)),
        }
    }
}

// --- Escribir ---------------------------------------------------------------------

/// El segmento en el que se va: el número de su archivo o su lugar en la USB, y los
/// bytes que lleva.
type Actual = Option<(u64, u64)>;

fn escribir(c: &Comun) -> i64 {
    let mut actual: Actual = None;
    loop {
        let mut e = c.cambio.esperar_mientras(c.estado.tomar(), |e| e.lugar.is_none() || (e.trozos.is_empty() && !e.revisar));
        let Some(lugar) = e.lugar.clone() else { continue };
        let (trozo, revisar, limite) = (e.trozos.pop_front(), core::mem::take(&mut e.revisar), e.limite);
        e.escribiendo = true;
        drop(e);
        let hecho = match (&*lugar, &trozo) {
            (Lugar::Disco(a), Some(t)) => en_disco(&c.raiz, a, &mut actual, limite, t),
            (Lugar::Usb(u), Some(t)) => en_usb(u, &mut actual, t),
            _ => Ok(()),
        };
        if revisar && let Lugar::Disco(a) = &*lugar {
            revisar_limite(a, limite);
        }
        drop(lugar);
        let mut e = c.estado.tomar();
        e.escribiendo = false;
        if let Err(t) = hecho {
            actual = None;
            let _ = c.raiz.medicion_encender(orden::SIN_LATIDO);
            let texto = format!("{}; se deja de medir", t);
            decir(&texto);
            (e.fallo, e.activa) = (Some(texto), false);
            e.trozos.clear();
        }
        c.cambio.avisar_todos();
    }
}

fn ruta_de(numero: u64) -> String {
    format!("{}/{:08}{}", CARPETA, numero, EXTENSION)
}

/// Los segmentos guardados, del más viejo al más nuevo, con lo que mide cada uno.
fn guardados(a: &archivos::Cliente) -> Result<Vec<(u64, u64)>, String> {
    let hay = a.directorio(CARPETA).map_err(|e| format!("ver {}: {}", CARPETA, e))?;
    let mut v: Vec<(u64, u64)> = hay
        .iter()
        .filter_map(|x| x.nombre_texto().strip_suffix(EXTENSION).and_then(|n| n.parse::<u64>().ok()))
        .map(|n| (n, a.atributos(&ruta_de(n)).map_or(0, |x| x.tamano)))
        .collect();
    v.sort_unstable();
    Ok(v)
}

/// Borra los más viejos hasta que lo que quede no pase de `cabe`.
fn recortar(a: &archivos::Cliente, hay: &[(u64, u64)], cabe: u64) -> Result<(), String> {
    let mut total: u64 = hay.iter().map(|x| x.1).sum();
    for (numero, mide) in hay {
        if total <= cabe {
            break;
        }
        a.borrar(&ruta_de(*numero)).map_err(|e| format!("borrar la medición más vieja: {}", e))?;
        total -= mide;
    }
    Ok(())
}

fn revisar_limite(a: &archivos::Cliente, limite: u64) {
    // Sin carpeta todavía no se ha medido nunca.
    let Ok(hay) = guardados(a) else { return };
    // El último puede ser el que se está escribiendo.
    if let Some((ultimo, viejos)) = hay.split_last()
        && let Err(t) = recortar(a, viejos, limite.saturating_sub(ultimo.1))
    {
        decir(&t);
    }
}

fn en_disco(raiz: &Recurso, a: &archivos::Cliente, actual: &mut Actual, limite: u64, t: &Trozo) -> Result<(), String> {
    if t.nuevo {
        // Si ya estaba, falla; si falla por otra cosa, lo dice el siguiente paso.
        let _ = a.crear_directorio(CARPETA, 0o700);
        let hay = guardados(a)?;
        recortar(a, &hay, limite.saturating_sub(SEGMENTO))?;
        *actual = Some((hay.last().map_or(1, |x| x.0 + 1), 0));
    }
    let Some((numero, desde)) = *actual else { return Ok(()) };
    let ruta = ruta_de(numero);
    let malo = |e| format!("guardar en {}: {}", ruta, e);
    let f = if desde == 0 { a.crear_nuevo(&ruta, 0o600) } else { a.abrir_escritura(&ruta) }.map_err(malo)?;
    let n = f.escribir_en(desde, &t.bytes).map_err(malo)?;
    if n < t.bytes.len() {
        return Err(format!("guardar en {}: solo cupieron {} de {} bytes", ruta, n, t.bytes.len()));
    }
    // Una vez: el disco se detiene en cada una, y un trozo a medias se conoce por su suma.
    f.vaciar().map_err(malo)?;
    // Mientras haya de estos la máquina no está parada.
    let _ = raiz.medicion_encender(orden::LATIDO);
    *actual = Some((numero, desde + t.bytes.len() as u64));
    Ok(())
}

fn en_usb(u: &EnUsb, actual: &mut Actual, t: &Trozo) -> Result<(), String> {
    let tam = u64::from(u.zona.tamano_bloque);
    let (primero, bloques) = u.zona.rango(Uso::Medicion);
    let mut b = BloquesUsb::nuevo(&u.cliente, u.zona.id, u.zona.tamano_bloque, primero, bloques, false);
    if t.nuevo {
        // El primero vacío o, si no hay, el más viejo.
        let mut elegido = None;
        let mut cabeza = vec![0u8; ALINEACION];
        for lugar in 0..bloques * tam / SEGMENTO {
            if let Err(e) = b.leer(lugar * SEGMENTO / tam, &mut cabeza) {
                return Err(format!("leer la zona de la USB: {:?}{}", e, crate::guardar::detalle(&b)));
            }
            let edad = CabeceraTrozo::de(&cabeza).map(|c| (c.sesion, c.secuencia));
            if elegido.is_none_or(|(menor, _)| edad < menor) {
                elegido = Some((edad, lugar));
            }
        }
        *actual = elegido.map(|x| (x.1, 0));
    }
    let Some((lugar, desde)) = *actual else { return Ok(()) };
    let hasta = desde + t.bytes.len() as u64;
    if hasta > SEGMENTO {
        *actual = None;
        decir("un trozo no cupo en su lugar de la USB y se perdió");
        return Ok(());
    }
    let en = lugar * SEGMENTO + desde;
    let (cabeza, cuerpo) = t.bytes.split_at(ALINEACION.min(t.bytes.len()));
    let r = if cuerpo.is_empty() { Ok(()) } else { b.escribir((en + ALINEACION as u64) / tam, cuerpo) };
    let r = r.and_then(|()| b.vaciar()).and_then(|()| b.escribir(en / tam, cabeza)).and_then(|()| b.vaciar());
    r.map_err(|e| format!("escribir en la USB: {:?}{}", e, crate::guardar::detalle(&b)))?;
    *actual = Some((lugar, hasta));
    Ok(())
}

// --- Juntar -----------------------------------------------------------------------

/// Lo de una pila desde el último trozo: cuántas y las cinco cuentas.
#[derive(Clone, Copy, Default)]
struct Cuenta {
    veces: u32,
    valores: [u64; 5],
}

/// Algo que dejó de existir: el proceso o, si dice cuál, una ventana suya.
struct Acabado {
    proceso: u64,
    ventana: Option<u64>,
    faltan: u32,
}

#[derive(Default)]
struct Juntado {
    /// Las del segmento, con su número.
    pilas: BTreeMap<Vec<u64>, u32>,
    cuentas: Vec<Cuenta>,
    /// Cuántas tienen algo desde el último trozo, y lo que ocupa definirlas.
    activas: usize,
    bytes_activas: usize,
    /// Las pilas nuevas desde el último trozo, ya escritas.
    pilas_nuevas: Vec<u8>,
    sin_lugar: u64,
    notas: Vec<u8>,
    /// Por proceso, clave y lugar: veces, total y máximo.
    tablas: BTreeMap<(u64, u32, u16), (u32, u64, u64)>,
    contadores: BTreeMap<(u64, Vec<u8>), u64>,
    /// Los que corren, por proceso y base: su nombre.
    programas: BTreeMap<(u64, u64), Vec<u8>>,
    /// Los que este segmento todavía no dice, ya escritos.
    programas_nuevos: Vec<u8>,
    /// Lo que sigue valiendo (`nota::queda`), por proceso, clave y de qué es.
    fijas: BTreeMap<(u64, u32, Vec<u8>), (i64, u64, Vec<u8>)>,
    acabados: Vec<Acabado>,
}

fn poner_programa(v: &mut Vec<u8>, proceso: u64, base: u64, nombre: &[u8]) {
    v.extend_from_slice(&proceso.to_le_bytes());
    v.extend_from_slice(&base.to_le_bytes());
    v.extend_from_slice(&(nombre.len() as u32).to_le_bytes());
    v.extend_from_slice(nombre);
}

fn poner_nota(v: &mut Vec<u8>, instante: i64, proceso: u64, clave: u32, valor: u64, bytes: &[u8]) {
    v.extend_from_slice(&instante.to_le_bytes());
    v.extend_from_slice(&proceso.to_le_bytes());
    v.extend_from_slice(&clave.to_le_bytes());
    v.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    v.extend_from_slice(&valor.to_le_bytes());
    v.extend_from_slice(bytes);
}

impl Juntado {
    fn registro(&mut self, bytes: &[u8]) {
        let mut p = [0u64; PALABRAS];
        for (palabra, b) in p.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *palabra = u64::from_le_bytes(*b);
        }
        let meta = Meta::de(p[1]);
        let (instante, proceso, hilo, valor) = (p[0], p[2], p[3], p[4]);
        let datos = CABECERA * 8..(CABECERA * 8 + usize::from(meta.largo)).min(BYTES_REGISTRO);
        match meta.clase {
            clase::NOTA => self.nota(instante as i64, proceso, hilo as u32, valor, &bytes[datos]),
            clase::PROGRAMA => {
                let nombre = Vec::from(&bytes[datos]);
                // Al encender, el núcleo puede decir uno dos veces.
                if self.programas.get(&(proceso, valor)) != Some(&nombre) {
                    poner_programa(&mut self.programas_nuevos, proceso, valor, &nombre);
                    self.programas.insert((proceso, valor), nombre);
                }
            }
            clase::FIN => self.acabados.push(Acabado { proceso, ventana: None, faltan: TROZOS_TRAS_EL_FIN }),
            clase::MUESTRA | clase::ESPERA | clase::CANDADO => {
                let fin = (CABECERA + usize::from(meta.nucleo) + usize::from(meta.usuario)).min(PALABRAS);
                let cadena = &mut p[CABECERA..fin];
                if meta.clase == clase::MUESTRA
                    && let Some(punta) = cadena.first_mut()
                {
                    // Sin esto casi cada muestra sería una pila distinta. Las
                    // funciones empiezan en múltiplos de 16; de un programa de
                    // Linux solo interesa por dónde anda.
                    *punta &= if meta.modo == modo::HUESPED { !(PAGINA - 1) } else { !15 };
                }
                let valores = if meta.clase == clase::MUESTRA {
                    let c = Procesador::de(hilo, valor);
                    [c.ciclos, c.instrucciones, c.fallos_l2, c.fallos_tlb, c.saltos]
                } else {
                    [valor, valor, 0, 0, 0]
                };
                self.pila(meta, proceso, fin, &p, valores);
            }
            _ => {}
        }
    }

    fn pila(&mut self, meta: Meta, proceso: u64, fin: usize, p: &[u64; PALABRAS], valores: [u64; 5]) {
        let mut llave: Vec<u64> = Vec::with_capacity(fin - CABECERA + 2);
        llave.push(Meta { cpu: 0, largo: 0, ..meta }.palabra());
        llave.push(proceso);
        llave.extend_from_slice(&p[CABECERA..fin]);
        if self.pilas.len() >= MAX_PILAS && !self.pilas.contains_key(&llave) {
            self.sin_lugar += 1;
            llave.truncate(3);
            let nucleo = meta.nucleo.min(1);
            llave[0] = Meta { cpu: 0, largo: 0, nucleo, usuario: meta.usuario.min(1 - nucleo), ..meta }.palabra();
        }
        let ocupa = llave.len() * 8;
        let n = match self.pilas.get(&llave) {
            Some(n) => *n,
            None => self.definir(llave, Cuenta::default()),
        };
        let c = &mut self.cuentas[n as usize];
        if c.veces == 0 {
            self.activas += 1;
            self.bytes_activas += ocupa;
        }
        c.veces += 1;
        if meta.clase == clase::MUESTRA {
            for (total, v) in c.valores.iter_mut().zip(valores) {
                *total += v;
            }
        } else {
            c.valores[0] += valores[0];
            c.valores[1] = c.valores[1].max(valores[1]);
        }
    }

    /// Le da número a una pila y la escribe para el trozo que viene.
    fn definir(&mut self, llave: Vec<u64>, c: Cuenta) -> u32 {
        let n = self.cuentas.len() as u32;
        let m = Meta::de(llave[0]);
        let v = &mut self.pilas_nuevas;
        v.extend_from_slice(&n.to_le_bytes());
        v.extend_from_slice(&[m.clase, m.modo, m.nucleo, m.usuario]);
        for palabra in &llave[1..] {
            v.extend_from_slice(&palabra.to_le_bytes());
        }
        self.cuentas.push(c);
        self.pilas.insert(llave, n);
        n
    }

    /// Lo que ocuparía cerrar ahora el trozo, sin las secciones que no crecen; en un
    /// segmento nuevo, que tiene que definirlo todo otra vez, o en el mismo.
    fn ocupa(&self, segmento_nuevo: bool) -> usize {
        let suelto = self.activas * (8 + size_of::<Cuenta>()) + self.notas.len() + self.tablas.len() * (BYTES_FILA + 8) + self.contadores.len() * 64;
        let definido = if segmento_nuevo {
            let fijas: usize = self.fijas.values().map(|f| f.2.len() + 32).sum();
            self.bytes_activas + fijas + self.programas.values().map(|n| n.len() + 20).sum::<usize>()
        } else {
            self.pilas_nuevas.len() + self.programas_nuevos.len()
        };
        suelto + definido
    }

    /// Empieza un segmento, que se lee solo: numera otra vez las pilas que tengan algo,
    /// olvida las demás y vuelve a decir los programas.
    fn reempezar(&mut self) {
        let pilas = core::mem::take(&mut self.pilas);
        let cuentas = core::mem::take(&mut self.cuentas);
        self.pilas_nuevas.clear();
        for (llave, n) in pilas {
            let c = cuentas[n as usize];
            if c.veces != 0 {
                self.definir(llave, c);
            }
        }
        self.programas_nuevos.clear();
        for ((proceso, base), nombre) in &self.programas {
            poner_programa(&mut self.programas_nuevos, *proceso, *base, nombre);
        }
    }

    /// Lo que sigue valiendo de los segmentos anteriores.
    fn fijas(&self) -> Vec<u8> {
        let mut v = Vec::new();
        for ((proceso, clave, _), (instante, valor, bytes)) in &self.fijas {
            poner_nota(&mut v, *instante, *proceso, *clave, *valor, bytes);
        }
        v
    }

    /// Deja de nombrar lo que terminó hace unos trozos.
    fn olvidar(&mut self) {
        let mut procesos = BTreeSet::new();
        let mut ventanas = Vec::new();
        self.acabados.retain_mut(|a| {
            if a.faltan > 0 {
                a.faltan -= 1;
                return true;
            }
            match a.ventana {
                Some(v) => ventanas.push((a.proceso, nota::VENTANA, Vec::from(v.to_le_bytes()))),
                None => {
                    procesos.insert(a.proceso);
                }
            }
            false
        });
        for v in &ventanas {
            self.fijas.remove(v);
        }
        if !procesos.is_empty() {
            self.programas.retain(|k, _| !procesos.contains(&k.0));
            self.fijas.retain(|k, _| !procesos.contains(&k.0));
        }
    }

    fn nota(&mut self, instante: i64, proceso: u64, clave: u32, valor: u64, bytes: &[u8]) {
        let mut fila = |lugar: u16, veces: u32, total: u64, maximo: u64| {
            let f = self.tablas.entry((proceso, clave, lugar)).or_default();
            *f = (f.0.saturating_add(veces), f.1.saturating_add(total), f.2.max(maximo));
        };
        match clave {
            _ if nota::es_tabla(clave) => {
                for b in bytes.chunks_exact(BYTES_FILA) {
                    let u64_en = |i: usize| b[i..].first_chunk::<8>().map_or(0, |t| u64::from_le_bytes(*t));
                    let veces = u32::from_le_bytes([b[2], b[3], b[4], b[5]]);
                    fila(u16::from_le_bytes([b[0], b[1]]), veces, u64_en(6), u64_en(14));
                }
            }
            nota::PAGINADOR => fila(0, 1, valor, valor),
            nota::CONTADOR => {
                self.contadores.insert((proceso, Vec::from(bytes)), valor);
            }
            _ => {
                poner_nota(&mut self.notas, instante, proceso, clave, valor, bytes);
                if nota::queda(clave) {
                    let de_que = match bytes.windows(3).position(|t| t == b" = ") {
                        Some(n) if clave == nota::CONFIGURACION => Vec::from(&bytes[..n]),
                        _ => Vec::from(valor.to_le_bytes()),
                    };
                    self.fijas.insert((proceso, clave, de_que), (instante, valor, Vec::from(bytes)));
                } else if clave == nota::VENTANA_FIN {
                    self.acabados.push(Acabado { proceso, ventana: Some(valor), faltan: TROZOS_TRAS_EL_FIN });
                }
            }
        }
    }

    /// Lo anotado desde el último trozo, sin lo que se suma.
    fn sacar_notas(&mut self, t: &mut Vec<u8>) {
        poner(t, seccion::PROGRAMAS, &core::mem::take(&mut self.programas_nuevos));
        poner(t, seccion::NOTAS, &core::mem::take(&mut self.notas));
    }

    /// Las secciones de todo lo juntado.
    fn sacar(&mut self, t: &mut Vec<u8>, ahora: i64) {
        poner(t, seccion::PROGRAMAS, &core::mem::take(&mut self.programas_nuevos));
        poner(t, seccion::PILAS, &core::mem::take(&mut self.pilas_nuevas));
        let mut v = Vec::new();
        for (n, c) in self.cuentas.iter_mut().enumerate().filter(|(_, c)| c.veces != 0) {
            v.extend_from_slice(&(n as u32).to_le_bytes());
            v.extend_from_slice(&c.veces.to_le_bytes());
            for valor in c.valores {
                v.extend_from_slice(&valor.to_le_bytes());
            }
            *c = Cuenta::default();
        }
        (self.activas, self.bytes_activas) = (0, 0);
        poner(t, seccion::CUENTAS, &v);
        let mut notas = core::mem::take(&mut self.notas);
        let mut filas: Vec<u8> = Vec::new();
        let mut tablas = core::mem::take(&mut self.tablas).into_iter().peekable();
        while let Some(((proceso, clave, lugar), (veces, total, maximo))) = tablas.next() {
            filas.extend_from_slice(&lugar.to_le_bytes());
            filas.extend_from_slice(&veces.to_le_bytes());
            filas.extend_from_slice(&total.to_le_bytes());
            filas.extend_from_slice(&maximo.to_le_bytes());
            if tablas.peek().is_none_or(|(k, _)| (k.0, k.1) != (proceso, clave)) {
                poner_nota(&mut notas, ahora, proceso, clave, 0, &filas);
                filas.clear();
            }
        }
        for ((proceso, nombre), valor) in core::mem::take(&mut self.contadores) {
            poner_nota(&mut notas, ahora, proceso, nota::CONTADOR, valor, &nombre);
        }
        poner(t, seccion::NOTAS, &notas);
        self.olvidar();
    }
}

fn poner(t: &mut Vec<u8>, tipo: u32, datos: &[u8]) {
    t.extend_from_slice(&tipo.to_le_bytes());
    t.extend_from_slice(&(datos.len() as u32).to_le_bytes());
    t.extend_from_slice(datos);
}

/// Los bytes de una estructura de la interfaz.
fn bytes_de<T: Copy>(v: &T) -> &[u8] {
    // SEGURIDAD: solo se usa con las mediciones, que son `repr(C)`, de enteros y
    // sin huecos (llevan su relleno declarado).
    unsafe { core::slice::from_raw_parts(core::ptr::from_ref(v).cast(), size_of::<T>()) }
}

/// Saca lo que haya en los anillos. Devuelve los registros perdidos hasta ahora.
fn vaciar(raiz: &Recurso, cpus: u32, bufer: &mut [u8], j: &mut Juntado) -> u64 {
    let mut perdidos = 0;
    for cpu in 0..cpus {
        // Con tope: una CPU que graba más rápido de lo que se lee no frena a las demás.
        for _ in 0..16 {
            let Ok((n, p)) = raiz.medicion_leer(cpu, bufer) else { break };
            for r in bufer[..n].chunks_exact(BYTES_REGISTRO) {
                j.registro(r);
            }
            if n < bufer.len() {
                perdidos += p;
                break;
            }
        }
    }
    perdidos
}

/// Los programas del paquete de arranque: su suma, que dice de qué compilación son, y
/// su nombre.
fn huellas(inicio: &Inicio) -> Vec<u8> {
    let mut v = Vec::new();
    let mut bufer = vec![0u8; 1 << 20];
    'programas: for (nombre, memoria) in inicio.programas() {
        let Some(mut falta) = memoria.tamano().ok().filter(|_| nombre.to_ascii_lowercase().ends_with(".elf")) else { continue };
        let (mut suma, mut desde) = (SUMA_INICIAL, 0);
        while falta > 0 {
            let n = falta.min(bufer.len() as u64) as usize;
            if memoria.leer(desde, &mut bufer[..n]).is_err() {
                continue 'programas;
            }
            suma = sumar(suma, &bufer[..n]);
            (falta, desde) = (falta - n as u64, desde + n as u64);
        }
        let nombre = &nombre.as_bytes()[..nombre.len().min(255)];
        v.extend_from_slice(&suma.to_le_bytes());
        v.push(nombre.len() as u8);
        v.extend_from_slice(nombre);
    }
    v
}

fn sesion(cpus: u32, huellas: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&pared().to_le_bytes());
    v.extend_from_slice(&monotonico().to_le_bytes());
    v.extend_from_slice(&cpus.to_le_bytes());
    v.extend_from_slice(&PERIODO_NS.to_le_bytes());
    v.extend_from_slice(huellas);
    v
}

fn escribir_valor(t: &mut String, v: &Valor) {
    let _ = match v {
        Valor::Nada => Ok(()),
        Valor::Entero(n) => write!(t, " {}", n),
        Valor::Texto(x) => write!(t, " {}", x.replace('\n', " ")),
        Valor::Lista(l) => {
            l.iter().for_each(|x| escribir_valor(t, x));
            Ok(())
        }
    };
}

/// El árbol de estadísticas desde `ruta`. Un nodo que desaparece mientras se
/// recorre (un proceso que termina) se salta.
fn arbol(raiz: &Recurso, ruta: &str, t: &mut String) {
    for h in raiz.estadisticas_listar(ruta).unwrap_or_default() {
        let suya = if ruta.is_empty() { h.nombre.clone() } else { format!("{}/{}", ruta, h.nombre) };
        if h.tiene_valor
            && let Ok(v) = raiz.estadisticas_leer(&suya)
        {
            t.push_str(&suya);
            escribir_valor(t, &v);
            t.push('\n');
        }
        if h.tiene_hijos {
            arbol(raiz, &suya, t);
        }
    }
}

fn juntar(c: &Comun) -> i64 {
    let mut programas: Option<Vec<u8>> = None;
    loop {
        let mut e = c.cambio.esperar_mientras(c.estado.tomar(), |e| !e.activa);
        e.grabando = true;
        drop(e);
        let hecho = grabar(c, &mut programas);
        let mut e = c.estado.tomar();
        (e.grabando, e.encendida, e.cortar) = (false, false, false);
        if let Err(t) = hecho {
            (e.fallo, e.activa) = (Some(t), false);
        }
        c.cambio.avisar_todos();
    }
}

/// Una grabación, desde que se enciende hasta que se apaga.
fn grabar(c: &Comun, programas: &mut Option<Vec<u8>>) -> Result<(), String> {
    // Si el núcleo arrancó midiendo, es la misma.
    c.raiz.medicion_encender(orden::ENCENDER).map_err(|e| fallo("el núcleo no empezó a medir", e))?;
    c.estado.tomar().encendida = true;
    c.cambio.avisar_todos();
    let programas = programas.get_or_insert_with(|| huellas(c.inicio));
    let id = pared() as u64;
    let mut j = Box::<Juntado>::default();
    let mut bufer = vec![0u8; LECTURA];
    // Lo que lleva el segmento: lleno, para que el primer trozo empiece uno.
    let mut usado = SEGMENTO as usize;
    let mut lo_fijo = LO_FIJO;
    let mut dicha_la_zona = false;
    let mut secuencia = 0u32;
    let mut desde = monotonico();
    // Hasta cuándo pueden esperar las sumas y lo de la máquina entera.
    let mut sumas = Instante::ahora().mas(CADA_SUMAS);
    let mut entero = Instante::ahora().mas(CADA_TROZO);
    let mut anotado = Instante::ahora();
    loop {
        let (e, _) = c.cambio.esperar_durante(c.estado.tomar(), CADA_VUELTA);
        let (sigue, cortar) = (e.activa, e.cortar);
        // Sin saber dónde guardar solo se junta: los trozos que esperan son contados.
        let cada = match e.lugar.as_deref() {
            Some(Lugar::Disco(_)) => CADA_NOTAS,
            Some(Lugar::Usb(_)) => CADA_NOTAS_USB,
            None => CADA_TROZO,
        };
        drop(e);
        if !sigue {
            c.raiz.medicion_encender(orden::APAGAR).map_err(|e| fallo("el núcleo no dejó de medir", e))?;
        }
        let perdidos = vaciar(&c.raiz, c.cpus, &mut bufer, &mut j);
        // Antes de tiempo, si lo juntado ya no cabría con holgura en un segmento.
        let lleno = j.ocupa(true) >= SEGMENTO as usize / 2;
        let cierra = !sigue || cortar || lleno;
        if !cierra && !anotado.mas(cada).vencido() {
            continue;
        }
        anotado = Instante::ahora();
        let hasta = monotonico();
        let mut e = c.estado.tomar();
        let nuevo = core::mem::take(&mut e.otro_segmento) || usado + lo_fijo + j.ocupa(false) > SEGMENTO as usize;
        let lugar = e.lugar.clone();
        drop(e);
        let mut t = vec![0u8; CabeceraTrozo::BYTES];
        if nuevo {
            j.reempezar();
            (usado, dicha_la_zona) = (0, false);
            poner(&mut t, seccion::SESION, &sesion(c.cpus, programas));
            poner(&mut t, seccion::FIJAS, &j.fijas());
        }
        if !dicha_la_zona && let Some(Lugar::Usb(u)) = lugar.as_deref() {
            let (primero, bloques) = u.zona.rango(Uso::Medicion);
            let mut v = Vec::from(u.zona.id.to_le_bytes());
            v.extend_from_slice(&primero.to_le_bytes());
            v.extend_from_slice(&bloques.to_le_bytes());
            poner(&mut t, seccion::ZONA, &v);
            dicha_la_zona = true;
        }
        drop(lugar);
        poner_ventana(&mut t, c, [desde as u64, hasta as u64, perdidos, j.sin_lugar]);
        if cierra || entero.vencido() {
            let antes = t.len();
            poner_cuentas(&mut t, c);
            lo_fijo = t.len() - antes + ALINEACION;
            entero = Instante::ahora().mas(CADA_TROZO);
        }
        if cierra || nuevo || sumas.vencido() {
            j.sacar(&mut t, hasta);
            sumas = Instante::ahora().mas(CADA_SUMAS);
        } else {
            j.sacar_notas(&mut t);
        }
        desde = hasta;
        let cuerpo = &t[CabeceraTrozo::BYTES..];
        let cabecera = CabeceraTrozo { secuencia, sesion: id, largo: cuerpo.len() as u64, suma: sumar(SUMA_INICIAL, cuerpo) };
        t[..CabeceraTrozo::BYTES].copy_from_slice(&cabecera.en_bytes());
        t.resize(cabecera.ocupa() as usize, 0);
        secuencia += 1;
        usado += t.len();
        let mut e = c.estado.tomar();
        if e.trozos.len() < MAX_TROZOS {
            e.trozos.push_back(Trozo { bytes: t, nuevo });
        } else {
            // Se pierde, y con él lo que definía: lo que siga no puede apoyarse en él.
            e.otro_segmento = true;
        }
        if cortar {
            e.cortar = false;
        }
        c.cambio.avisar_todos();
        drop(e);
        if !sigue {
            if let Err(e) = c.raiz.medicion_encender(orden::SOLTAR) {
                decir(&fallo("el núcleo no devolvió la memoria de la medición", e));
            }
            return Ok(());
        }
    }
}

/// Cómo va cada CPU y la memoria al cerrar el trozo.
fn poner_ventana(t: &mut Vec<u8>, c: &Comun, ventana: [u64; 4]) {
    let mut v = Vec::new();
    for n in ventana {
        v.extend_from_slice(&n.to_le_bytes());
    }
    v.extend_from_slice(bytes_de::<MedicionesSistema>(&c.raiz.mediciones_sistema().unwrap_or_default()));
    for cpu in 0..c.cpus {
        v.extend_from_slice(bytes_de::<MedicionesCpu>(&c.raiz.mediciones_cpu(cpu).unwrap_or_default()));
    }
    poner(t, seccion::VENTANA, &v);
}

/// Lo de la máquina entera: cuesta recorrerlo.
fn poner_cuentas(t: &mut Vec<u8>, c: &Comun) {
    let mut v = Vec::new();
    let mut cuentas = vec![[0u64; 2]; cuenta::TOTAL];
    let escritas = c.raiz.medicion_llamadas(&mut cuentas).unwrap_or(0);
    for (n, [veces, ns]) in cuentas[..escritas].iter().enumerate().filter(|(_, c)| c[0] != 0) {
        v.extend_from_slice(&(n as u32).to_le_bytes());
        v.extend_from_slice(&veces.to_le_bytes());
        v.extend_from_slice(&ns.to_le_bytes());
    }
    poner(t, seccion::LLAMADAS, &v);
    let mut texto = String::new();
    arbol(&c.raiz, "", &mut texto);
    poner(t, seccion::ESTADISTICAS, texto.as_bytes());
}
