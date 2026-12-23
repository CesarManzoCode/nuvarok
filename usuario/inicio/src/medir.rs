//! El grabador de mediciones (opción de arranque `medir`): saca de los anillos
//! del núcleo lo que graba `nucleo/src/medicion/muestreo.rs`, lo junta en
//! memoria y lo guarda en la zona `Uso::Medicion` de la partición
//! NUVAROK-PRUEBAS, con el formato de `comun::medicion`. Lo lee
//! `herramientas/leer-mediciones`.
//!
//! Corre con dos hilos desde que `inicio` empieza: uno junta y otro escribe, para
//! que una escritura lenta en la USB no deje llenarse los anillos. Se escribe
//! poco, para no estorbarle a lo que se mide: un trozo cada `CADA_TROZO` y el
//! último cuando `sistema` lo pide, antes de apagar.

use alloc::collections::BTreeMap;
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
    ALINEACION, BYTES_FILA, BYTES_REGISTRO, CABECERA, CabeceraTrozo, Meta, PALABRAS, PERIODO_NS, Procesador, SUMA_INICIAL, clase, cuenta, modo, nota,
    seccion, sumar,
};
use nv::consola::color;
use nv::estadisticas::Valor;
use nv::interfaz::{MedicionesCpu, MedicionesSistema};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante, monotonico, pared};
use nv::{Canal, Inicio, Memoria, Recurso, hilo, println};
use usb::BloquesUsb;

use crate::ctx::Ctx;
use crate::pruebas::usb::Prueba as Usb;
use crate::zona_usb::{self, Uso, ZonaUsb};

/// Cada cuánto se vacían los anillos.
const CADA_VUELTA: Duracion = Duracion::desde_ms(100);
const CADA_TROZO: Duracion = Duracion::desde_s(60);
/// Lo que se le pide a cada CPU de una vez.
const LECTURA: usize = 1024 * BYTES_REGISTRO;
/// Pilas distintas que se guardan; de las demás queda solo dónde estaban.
const MAX_PILAS: usize = 400_000;
/// Trozos que esperan a que aparezca la USB.
const MAX_TROZOS: usize = 16;
const PAGINA: u64 = 4096;
/// Cuánto se espera a que el servicio USB reconozca la de arranque.
const ESPERA_USB: Duracion = Duracion::desde_s(20);

struct Destino {
    cliente: usb::Cliente,
    zona: ZonaUsb,
}

#[derive(Default)]
struct Compartido {
    trozos: Mutex<VecDeque<Vec<u8>>>,
    destino: Mutex<Option<Arc<Destino>>>,
    /// Por donde `sistema` pide guardar antes de apagar.
    pedidos: Mutex<Option<Canal>>,
    /// Se pidió el último trozo, y ya está en `trozos`.
    pedir: AtomicBool,
    listo: AtomicBool,
    /// Ya no hay dónde guardar.
    acabado: AtomicBool,
}

pub struct Grabador(Arc<Compartido>);

fn decir(texto: &str) {
    println!("{}medición: {}{}", color::ROJO_VIVO, texto, color::REINICIAR);
}

/// Empieza a juntar si se arrancó con `medir`.
pub fn empezar(ctx: &Ctx, inicio: &Inicio) -> Option<Grabador> {
    if !inicio.con_medicion() {
        return None;
    }
    match lanzar(ctx, inicio) {
        Ok(g) => Some(g),
        Err(t) => {
            decir(&format!("no se graba: {}", t));
            None
        }
    }
}

fn lanzar(ctx: &Ctx, inicio: &Inicio) -> Result<Grabador, String> {
    let error = |que: &str, e: nv::Error| format!("{}: {} ({:?})", que, e.nombre(), e);
    let raiz = ctx.raiz().map_err(|f| format!("{}", f))?;
    let raiz = Recurso::desde_manija(raiz.duplicar_igual().map_err(|e| error("duplicar el recurso raíz", e))?);
    let mut programas = Vec::new();
    for (nombre, memoria) in inicio.programas() {
        if nombre.to_ascii_lowercase().ends_with(".elf") {
            let copia = memoria.duplicar_igual().map_err(|e| error("duplicar un programa", e))?;
            programas.push((String::from(nombre), Memoria::desde_manija(copia)));
        }
    }
    let comun = Arc::new(Compartido::default());
    let (junta, escribe) = (comun.clone(), comun.clone());
    let cpus = ctx.cpus;
    hilo::lanzar("medir", move || juntar(&junta, &raiz, cpus, programas)).map_err(|e| error("crear el hilo que junta", e))?.desprender();
    hilo::lanzar("medir-guardar", move || escribir(&escribe)).map_err(|e| error("crear el hilo que guarda", e))?.desprender();
    Ok(Grabador(comun))
}

impl Grabador {
    /// Ya hay servicio USB: busca dónde guardar.
    pub fn guardar_en(&self, inicio: &Inicio, usb: Option<&Usb>) {
        match destino(inicio, usb) {
            Ok(d) => *self.0.destino.tomar() = Some(Arc::new(d)),
            Err(t) => {
                self.0.acabado.store(true, Ordering::Release);
                decir(&format!("no hay dónde guardar: {}", t));
            }
        }
    }

    /// El canal con el que `sistema` pide guardar lo último.
    pub fn canal(&self) -> Result<Canal, String> {
        let (nuestro, suyo) = Canal::crear().map_err(|e| format!("CanalCrear: {} ({:?})", e.nombre(), e))?;
        *self.0.pedidos.tomar() = Some(nuestro);
        Ok(suyo)
    }
}

fn destino(inicio: &Inicio, usb: Option<&Usb>) -> Result<Destino, String> {
    let usb = usb.ok_or_else(|| String::from("el servicio USB no corre"))?;
    let cliente = usb.cliente().conectar().map_err(|e| format!("conectar con el servicio USB: {} ({:?})", e.nombre(), e))?;
    let limite = Instante::ahora().mas(ESPERA_USB);
    loop {
        match zona_usb::encontrar(&cliente, inicio) {
            Ok((zona, _)) => return Ok(Destino { cliente, zona }),
            Err(f) if limite.vencido() => return Err(format!("{}", f)),
            Err(_) => hilo::dormir(Duracion::desde_ms(200)),
        }
    }
}

// --- Escribir ---------------------------------------------------------------------

fn escribir(comun: &Compartido) -> i64 {
    let mut desde = 0u64;
    loop {
        hilo::dormir(CADA_VUELTA);
        let pedido = comun.pedidos.tomar().as_ref().and_then(|c| c.leer_peticion().ok());
        if pedido.is_some() && !comun.acabado.load(Ordering::Acquire) {
            comun.pedir.store(true, Ordering::Release);
            while !comun.listo.swap(false, Ordering::AcqRel) {
                hilo::dormir(Duracion::desde_ms(20));
            }
        }
        if !comun.acabado.load(Ordering::Acquire)
            && let Some(d) = comun.destino.tomar().clone()
        {
            loop {
                let Some(trozo) = comun.trozos.tomar().pop_front() else { break };
                if let Err(t) = guardar(&d, desde, &trozo) {
                    comun.acabado.store(true, Ordering::Release);
                    decir(&t);
                    break;
                }
                desde += trozo.len() as u64;
            }
        }
        if let Some(p) = pedido
            && let Some(c) = comun.pedidos.tomar().as_ref()
        {
            // Si `sistema` ya no espera, no hay a quién decirle.
            let _ = c.responder(p.id, &[]);
        }
    }
}

fn guardar(d: &Destino, desde: u64, trozo: &[u8]) -> Result<(), String> {
    let tam = u64::from(d.zona.tamano_bloque);
    let (primero, bloques) = d.zona.rango(Uso::Medicion);
    if desde + trozo.len() as u64 > bloques * tam {
        return Err(format!("la zona de la USB se llenó ({} MiB guardados); no se guarda más", desde >> 20));
    }
    let mut b = BloquesUsb::nuevo(&d.cliente, d.zona.id, d.zona.tamano_bloque, primero, bloques, false);
    let (cabeza, cuerpo) = trozo.split_at(ALINEACION);
    // La cabecera al final: un trozo a medias no se lee.
    let r = b
        .escribir((desde + ALINEACION as u64) / tam, cuerpo)
        .and_then(|()| b.vaciar())
        .and_then(|()| b.escribir(desde / tam, cabeza))
        .and_then(|()| b.vaciar());
    r.map_err(|e| format!("escribir en la USB: {:?}{}; no se guarda más", e, crate::guardar::detalle(&b)))
}

// --- Juntar -----------------------------------------------------------------------

/// Lo de una pila desde el último trozo: cuántas y las cinco cuentas.
#[derive(Clone, Copy, Default)]
struct Cuenta {
    veces: u32,
    valores: [u64; 5],
}

struct Juntado {
    pilas: BTreeMap<Vec<u64>, u32>,
    cuentas: Vec<Cuenta>,
    /// Las pilas nuevas desde el último trozo, ya escritas.
    pilas_nuevas: Vec<u8>,
    sin_lugar: u64,
    notas: Vec<u8>,
    /// Por proceso, clave y lugar: veces, total y máximo.
    tablas: BTreeMap<(u64, u32, u16), (u32, u64, u64)>,
    contadores: BTreeMap<(u64, Vec<u8>), u64>,
    programas: Vec<u8>,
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
                self.programas.extend_from_slice(&proceso.to_le_bytes());
                self.programas.extend_from_slice(&valor.to_le_bytes());
                self.programas.extend_from_slice(&u32::from(meta.largo).to_le_bytes());
                self.programas.extend_from_slice(&bytes[datos]);
            }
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
        let n = match self.pilas.get(&llave) {
            Some(n) => *n,
            None => {
                let n = self.cuentas.len() as u32;
                let m = Meta::de(llave[0]);
                let v = &mut self.pilas_nuevas;
                v.extend_from_slice(&n.to_le_bytes());
                v.extend_from_slice(&[m.clase, m.modo, m.nucleo, m.usuario]);
                for palabra in &llave[1..] {
                    v.extend_from_slice(&palabra.to_le_bytes());
                }
                self.cuentas.push(Cuenta::default());
                self.pilas.insert(llave, n);
                n
            }
        };
        let c = &mut self.cuentas[n as usize];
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

    fn nota(&mut self, instante: i64, proceso: u64, clave: u32, valor: u64, bytes: &[u8]) {
        let mut fila = |lugar: u16, veces: u32, total: u64, maximo: u64| {
            let f = self.tablas.entry((proceso, clave, lugar)).or_default();
            *f = (f.0.saturating_add(veces), f.1.saturating_add(total), f.2.max(maximo));
        };
        match clave {
            nota::SERVICIO | nota::LINUX => {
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
            _ => poner_nota(&mut self.notas, instante, proceso, clave, valor, bytes),
        }
    }

    /// Las secciones de lo juntado desde el último trozo.
    fn sacar(&mut self, t: &mut Vec<u8>, ahora: i64) {
        poner(t, seccion::PROGRAMAS, &core::mem::take(&mut self.programas));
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

fn sesion(cpus: u32, programas: Vec<(String, Memoria)>) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&pared().to_le_bytes());
    v.extend_from_slice(&monotonico().to_le_bytes());
    v.extend_from_slice(&cpus.to_le_bytes());
    v.extend_from_slice(&PERIODO_NS.to_le_bytes());
    for (nombre, memoria) in programas {
        let Ok(tamano) = memoria.tamano() else { continue };
        let mut bytes = vec![0u8; tamano as usize];
        if memoria.leer(0, &mut bytes).is_err() {
            continue;
        }
        v.extend_from_slice(&sumar(SUMA_INICIAL, &bytes).to_le_bytes());
        v.push(nombre.len().min(255) as u8);
        v.extend_from_slice(&nombre.as_bytes()[..nombre.len().min(255)]);
    }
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

fn juntar(comun: &Compartido, raiz: &Recurso, cpus: u32, programas: Vec<(String, Memoria)>) -> i64 {
    let mut j = Juntado {
        pilas: BTreeMap::new(),
        cuentas: Vec::new(),
        pilas_nuevas: Vec::new(),
        sin_lugar: 0,
        notas: Vec::new(),
        tablas: BTreeMap::new(),
        contadores: BTreeMap::new(),
        programas: Vec::new(),
    };
    let mut bufer = vec![0u8; LECTURA];
    let mut primera = Some(sesion(cpus, programas));
    let id = pared() as u64;
    let mut dicha_la_zona = false;
    let mut secuencia = 0u32;
    let mut desde = monotonico();
    let mut proximo = Instante::ahora().mas(CADA_TROZO);
    loop {
        hilo::dormir(CADA_VUELTA);
        if comun.acabado.load(Ordering::Acquire) {
            // Quien esperaba el último trozo no se queda esperando.
            if comun.pedir.swap(false, Ordering::AcqRel) {
                comun.listo.store(true, Ordering::Release);
            }
            continue;
        }
        let perdidos = vaciar(raiz, cpus, &mut bufer, &mut j);
        let pedido = comun.pedir.swap(false, Ordering::AcqRel);
        if !pedido && !proximo.vencido() {
            continue;
        }
        proximo = Instante::ahora().mas(CADA_TROZO);
        let hasta = monotonico();
        let mut t = vec![0u8; CabeceraTrozo::BYTES];
        if let Some(s) = primera.take() {
            poner(&mut t, seccion::SESION, &s);
        }
        if !dicha_la_zona && let Some(d) = comun.destino.tomar().as_ref() {
            let (primero, bloques) = d.zona.rango(Uso::Medicion);
            let mut v = Vec::from(d.zona.id.to_le_bytes());
            v.extend_from_slice(&primero.to_le_bytes());
            v.extend_from_slice(&bloques.to_le_bytes());
            poner(&mut t, seccion::ZONA, &v);
            dicha_la_zona = true;
        }
        let mut v = Vec::new();
        for n in [desde as u64, hasta as u64, perdidos, j.sin_lugar] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        v.extend_from_slice(bytes_de::<MedicionesSistema>(&raiz.mediciones_sistema().unwrap_or_default()));
        for cpu in 0..cpus {
            v.extend_from_slice(bytes_de::<MedicionesCpu>(&raiz.mediciones_cpu(cpu).unwrap_or_default()));
        }
        poner(&mut t, seccion::VENTANA, &v);
        let mut cuentas = vec![[0u64; 2]; cuenta::TOTAL];
        let escritas = raiz.medicion_llamadas(&mut cuentas).unwrap_or(0);
        v.clear();
        for (n, [veces, ns]) in cuentas[..escritas].iter().enumerate().filter(|(_, c)| c[0] != 0) {
            v.extend_from_slice(&(n as u32).to_le_bytes());
            v.extend_from_slice(&veces.to_le_bytes());
            v.extend_from_slice(&ns.to_le_bytes());
        }
        poner(&mut t, seccion::LLAMADAS, &v);
        let mut texto = String::new();
        arbol(raiz, "", &mut texto);
        poner(&mut t, seccion::ESTADISTICAS, texto.as_bytes());
        j.sacar(&mut t, hasta);
        desde = hasta;
        let cuerpo = &t[CabeceraTrozo::BYTES..];
        let cabecera = CabeceraTrozo { secuencia, sesion: id, largo: cuerpo.len() as u64, suma: sumar(SUMA_INICIAL, cuerpo) };
        t[..CabeceraTrozo::BYTES].copy_from_slice(&cabecera.en_bytes());
        t.resize(cabecera.ocupa() as usize, 0);
        secuencia += 1;
        let mut trozos = comun.trozos.tomar();
        if trozos.len() < MAX_TROZOS {
            trozos.push_back(t);
        }
        drop(trozos);
        if pedido {
            comun.listo.store(true, Ordering::Release);
        }
    }
}
