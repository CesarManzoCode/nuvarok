//! RAID: pruebas en la zona propia de la partición NUVAROK-PRUEBAS de la USB
//! de arranque (`zona_usb`) y en discos en memoria.
//!
//! Los discos en memoria fallan a pedido: sectores que no se leen hasta
//! reescribirlos, discos que rechazan escrituras y un corte de luz después de
//! tantas escrituras de datos.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use raid::{Conjunto, CopiasRaid10, Disposicion, ErrorRaid, EstadoMiembro, Nivel, Opciones, OpcionesArmar, Operacion, Version};

use super::usb::Prueba as Usb;
use crate::informe::{Falla, Informe, R, dice, exigir};
use crate::zona_usb::{Uso, ZonaUsb};

/// Sectores de 512 bytes por KiB.
const POR_KIB: usize = 2;
/// Tope de pasos al esperar un trabajo de fondo.
const PASOS_MAXIMOS: u32 = 10_000;

/// El contenido y los fallos de un disco en memoria.
struct Medio {
    datos: Vec<u8>,
    bloque: usize,
    /// Rangos de sectores que no se pueden leer hasta que se reescriben.
    ilegibles: Vec<(u64, u64)>,
    rechaza_escrituras: bool,
    bytes_leidos: u64,
}

/// Un corte de luz: tras `quedan` escrituras en la zona de datos, nada más
/// llega a ningún disco.
#[derive(Default)]
struct Corte {
    armado: Cell<bool>,
    desde_sector: Cell<u64>,
    quedan: Cell<u64>,
    cortado: Cell<bool>,
}

struct Falible {
    medio: Rc<RefCell<Medio>>,
    corte: Rc<Corte>,
}

impl AparatoBloques for Falible {
    fn tamano_bloque(&self) -> usize {
        self.medio.borrow().bloque
    }

    fn cantidad_bloques(&self) -> u64 {
        let m = self.medio.borrow();
        (m.datos.len() / m.bloque) as u64
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let cuantos = self.cantidad_bloques();
        let mut m = self.medio.borrow_mut();
        let rango = comprobar_pedido(m.bloque, cuantos, bloque, destino.len())?;
        let (desde, hasta) = (rango.start as u64 / 512, rango.end as u64 / 512);
        if m.ilegibles.iter().any(|&(a, b)| desde < b && a < hasta) {
            return Err(ErrorBloques::Aparato(5));
        }
        m.bytes_leidos += destino.len() as u64;
        destino.copy_from_slice(&m.datos[rango]);
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        let cuantos = self.cantidad_bloques();
        let mut m = self.medio.borrow_mut();
        let rango = comprobar_pedido(m.bloque, cuantos, bloque, origen.len())?;
        if m.rechaza_escrituras {
            return Err(ErrorBloques::Aparato(7));
        }
        let (desde, hasta) = (rango.start as u64 / 512, rango.end as u64 / 512);
        let c = &self.corte;
        if c.armado.get() && desde >= c.desde_sector.get() {
            match c.quedan.get() {
                0 => c.cortado.set(true),
                n => c.quedan.set(n - 1),
            }
        }
        // Quien escribe cree que escribió: así se ve un corte.
        if !c.cortado.get() {
            m.datos[rango].copy_from_slice(origen);
            // Lo reescrito vuelve a leerse.
            let quedan = m.ilegibles.iter().flat_map(|&(a, b)| [(a, b.min(desde)), (a.max(hasta), b)]).filter(|(a, b)| a < b).collect();
            m.ilegibles = quedan;
        }
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }
}

struct Banco {
    discos: Vec<Rc<RefCell<Medio>>>,
    corte: Rc<Corte>,
}

impl Banco {
    fn nuevo(kib: &[usize], bloque: usize) -> Banco {
        let discos = kib
            .iter()
            .map(|&k| Rc::new(RefCell::new(Medio { datos: vec![0u8; k * 1024], bloque, ilegibles: Vec::new(), rechaza_escrituras: false, bytes_leidos: 0 })))
            .collect();
        Banco { discos, corte: Rc::new(Corte::default()) }
    }

    fn iguales(n: usize) -> Banco {
        Banco::nuevo(&vec![1024; n], 512)
    }

    fn aparatos(&self, cuales: &[usize]) -> Vec<Box<dyn AparatoBloques>> {
        cuales.iter().map(|&i| Box::new(Falible { medio: self.discos[i].clone(), corte: self.corte.clone() }) as Box<dyn AparatoBloques>).collect()
    }

    fn todos(&self) -> Vec<Box<dyn AparatoBloques>> {
        self.aparatos(&(0..self.discos.len()).collect::<Vec<_>>())
    }
}

fn bien<T>(r: Result<T, ErrorRaid>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Bytes que no se repiten ni entre bloques ni entre semillas.
fn patron(semilla: u64, largo: usize) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut v = vec![0u8; largo];
    for t in v.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        t.copy_from_slice(&x.to_le_bytes()[..t.len()]);
    }
    v
}

fn escribir<D: AparatoBloques + ?Sized>(c: &mut Conjunto<D>, referencia: &mut [u8], bloque: u64, datos: &[u8]) -> Result<(), Falla> {
    let bs = c.tamano_bloque();
    if let Err(e) = c.escribir(bloque, datos) {
        return Err(Falla::texto(format!("escribir en el bloque {}: {:?}; {}", bloque, e, c.ultimo_error().map(|x| format!("{}", x)).unwrap_or_default())));
    }
    referencia[bloque as usize * bs..][..datos.len()].copy_from_slice(datos);
    Ok(())
}

/// Escrituras de largos y posiciones variados, incluidas las que cruzan
/// franjas y el final.
fn escribir_al_azar<D: AparatoBloques + ?Sized>(c: &mut Conjunto<D>, referencia: &mut [u8], semilla: u64, veces: u64) -> Result<(), Falla> {
    let bs = c.tamano_bloque();
    let total = c.cantidad_bloques();
    for i in 0..veces {
        let v = patron(semilla + i, 16);
        let bloque = u64::from_le_bytes([v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]]) % total;
        let largo = 1 + u64::from_le_bytes([v[8], v[9], v[10], v[11], v[12], v[13], v[14], v[15]]) % 200;
        let largo = largo.min(total - bloque);
        escribir(c, referencia, bloque, &patron(semilla * 1000 + i, largo as usize * bs))?;
    }
    let cola = 3.min(total);
    escribir(c, referencia, total - cola, &patron(semilla + 7777, cola as usize * bs))
}

fn verificar<D: AparatoBloques + ?Sized>(c: &mut Conjunto<D>, referencia: &[u8], cuando: &str) -> Result<(), Falla> {
    let bs = c.tamano_bloque();
    let total = c.cantidad_bloques();
    exigir(total as usize * bs == referencia.len(), || format!("{}: el conjunto mide {} bloques y se esperaban {}", cuando, total, referencia.len() / bs))?;
    let mut bloque = 0;
    let mut leido = vec![0u8; 97 * bs];
    while bloque < total {
        let n = 97.min(total - bloque) as usize;
        if let Err(e) = c.leer(bloque, &mut leido[..n * bs]) {
            return Err(Falla::texto(format!("{}: leer el bloque {}: {:?}; {}", cuando, bloque, e, c.ultimo_error().map(|x| format!("{}", x)).unwrap_or_default())));
        }
        let esperado = &referencia[bloque as usize * bs..][..n * bs];
        if leido[..n * bs] != *esperado {
            let primero = (0..n).find(|&i| leido[i * bs..(i + 1) * bs] != esperado[i * bs..(i + 1) * bs]).unwrap_or(0);
            return Err(Falla::texto(format!("{}: el bloque {} no tiene lo que se escribió", cuando, bloque + primero as u64)));
        }
        bloque += n as u64;
    }
    Ok(())
}

/// Avanza hasta que no queda trabajo; devuelve las diferencias y los perdidos
/// del último paso.
fn terminar<D: AparatoBloques + ?Sized>(c: &mut Conjunto<D>) -> Result<(u64, u64), Falla> {
    for _ in 0..PASOS_MAXIMOS {
        let a = bien(c.avanzar(512), "avanzar")?;
        if a.terminado {
            return Ok((a.diferencias, a.perdidos));
        }
    }
    Err(Falla::texto(format!("el trabajo no termina: {:?}", c.estado().pendiente)))
}

fn diferencias<D: AparatoBloques + ?Sized>(c: &mut Conjunto<D>, reparar: bool) -> Result<u64, Falla> {
    bien(c.comprobar(reparar), "comprobar")?;
    Ok(terminar(c)?.0)
}

fn opciones(nivel: Nivel) -> Opciones {
    let mut o = Opciones::nuevas(nivel);
    o.trozo = 16 * 1024;
    o.trozo_mapa = 32 * 1024;
    o.nombre = String::from("pruebas");
    o
}

/// Crea, sincroniza y llena un conjunto; devuelve también su contenido.
fn montar(banco: &Banco, miembros: &[usize], repuestos: &[usize], o: &Opciones) -> Result<(Conjunto, Vec<u8>), Falla> {
    let mut c = bien(raid::crear(banco.aparatos(miembros), banco.aparatos(repuestos), o), "crear")?;
    terminar(&mut c)?;
    let largo = c.cantidad_bloques() as usize * c.tamano_bloque();
    // El contenido de partida se escribe entero: nada se da por sabido.
    let mut referencia = vec![0u8; largo];
    let mut bloque = 0;
    let bs = c.tamano_bloque();
    while bloque * bs < largo {
        let n = (256 * 1024 / bs).min(largo / bs - bloque);
        escribir(&mut c, &mut referencia, bloque as u64, &patron(bloque as u64 + 11, n * bs))?;
        bloque += n;
    }
    Ok((c, referencia))
}

fn degradado_permitido() -> OpcionesArmar {
    OpcionesArmar { degradado: true, ..OpcionesArmar::default() }
}

fn estado_de<D: AparatoBloques + ?Sized>(c: &Conjunto<D>, indice: usize) -> Result<EstadoMiembro, Falla> {
    let estado = c.estado();
    let m = estado.miembros.iter().find(|m| m.indice == indice);
    m.map(|m| m.estado.clone()).ok_or_else(|| Falla::texto(format!("no está el miembro {}: {:?}", indice, estado.miembros)))
}

// --- Cada nivel -----------------------------------------------------------------------------

fn escribir_y_releer(banco: Banco, o: Opciones) -> R {
    let n = banco.discos.len();
    let todos: Vec<usize> = (0..n).collect();
    let (mut c, mut referencia) = montar(&banco, &todos, &[], &o)?;
    escribir_al_azar(&mut c, &mut referencia, 3, 40)?;
    verificar(&mut c, &referencia, "recién escrito")?;
    if o.nivel.redundante() {
        let d = diferencias(&mut c, false)?;
        exigir(d == 0, || format!("la comprobación halló {} bloques distintos", d))?;
    }
    let bytes = referencia.len();
    c.detener();
    // En otro orden: el lugar de cada uno lo dice su superbloque.
    let al_reves: Vec<usize> = todos.iter().rev().copied().collect();
    let mut c = bien(raid::armar(banco.aparatos(&al_reves), &OpcionesArmar::default()), "armar")?;
    exigir(c.estado().limpio, || format!("se detuvo y no quedó limpio: {:?}", c.estado()))?;
    verificar(&mut c, &referencia, "después de detener y armar")?;
    Ok(dice(format!("{} miembros, escribir, releer, comprobar y volver a armar", n), format!("{} KiB", bytes / 1024)))
}

fn niveles(informe: &mut Informe) {
    // Nombre, KiB de cada disco, bytes por bloque y opciones.
    let iguales = |n: usize| vec![1024usize; n];
    let mut casos: Vec<(String, Vec<usize>, usize, Opciones)> = vec![
        (String::from("lineal de tamaños distintos"), vec![1024, 768, 1280], 512, opciones(Nivel::Lineal)),
        (String::from("RAID0 de tamaños distintos (varias zonas)"), vec![1024, 512, 1536], 512, opciones(Nivel::Raid0)),
        (String::from("RAID1 de 2"), iguales(2), 512, opciones(Nivel::Raid1)),
        (String::from("RAID1 de 3 con bloques de 4096"), iguales(3), 4096, opciones(Nivel::Raid1)),
        (String::from("RAID4 de 4"), iguales(4), 512, opciones(Nivel::Raid4)),
    ];
    for (nombre, n, copias) in [
        ("RAID10 cercano de 4", 4, CopiasRaid10::Cercanas(2)),
        ("RAID10 cercano de 3", 3, CopiasRaid10::Cercanas(2)),
        ("RAID10 lejano de 4", 4, CopiasRaid10::Lejanas(2)),
        ("RAID10 lejano de 3", 3, CopiasRaid10::Lejanas(2)),
        ("RAID10 desplazado de 5", 5, CopiasRaid10::Desplazadas(2)),
    ] {
        let mut o = opciones(Nivel::Raid10);
        o.copias = copias;
        casos.push((String::from(nombre), iguales(n), 512, o));
    }
    for (nivel, n) in [(Nivel::Raid5, 4), (Nivel::Raid6, 5)] {
        for d in [Disposicion::IzquierdaSimetrica, Disposicion::IzquierdaAsimetrica, Disposicion::DerechaSimetrica, Disposicion::DerechaAsimetrica] {
            let mut o = opciones(nivel);
            o.disposicion = d;
            casos.push((format!("{:?} de {}, {:?}", nivel, n, d), iguales(n), 512, o));
        }
    }
    for (nombre, version) in [("1.0", Version::V1_0), ("1.1", Version::V1_1)] {
        let mut o = opciones(Nivel::Raid5);
        o.version = version;
        casos.push((format!("RAID5 con superbloque {}", nombre), iguales(3), 512, o));
    }
    for (nombre, kib, bloque, o) in casos {
        informe.probar(&format!("RAID: {}", nombre), move || escribir_y_releer(Banco::nuevo(&kib, bloque), o));
    }
}

fn superbloques() -> R {
    let mut vistos = Vec::new();
    for (nombre, version) in [("1.0", Version::V1_0), ("1.1", Version::V1_1), ("1.2", Version::V1_2)] {
        let banco = Banco::iguales(2);
        let mut o = opciones(Nivel::Raid1);
        o.version = version;
        // Sin superbloque no hay nada que reconocer.
        let mut vacio = banco.aparatos(&[0]);
        exigir(matches!(raid::reconocer(&mut *vacio[0]), Ok(None)), || String::from("un disco en blanco se reconoce como miembro"))?;
        let mut c = bien(raid::crear(banco.todos(), Vec::new(), &o), "crear")?;
        terminar(&mut c)?;
        let uuid = c.estado().uuid;
        c.detener();
        for (i, mut ap) in banco.todos().into_iter().enumerate() {
            let info = bien(raid::reconocer(&mut *ap), "reconocer")?.ok_or_else(|| Falla::texto(format!("{}: el miembro {} no se reconoce", nombre, i)))?;
            exigir(
                info.version == version && info.nivel == Nivel::Raid1 && info.lugar == Some(i as u32) && info.uuid == uuid && info.nombre == "pruebas" && info.limpio,
                || format!("{}: el superbloque del miembro {} dice {:?}", nombre, i, info),
            )?;
        }
        vistos.push(nombre);
    }
    Ok(dice("creó, detuvo y reconoció cada miembro", vistos.join(", ")))
}

// --- Fallos ---------------------------------------------------------------------------------

/// `toleran` se pueden perder a la vez; después, `de_mas` ya no.
fn perder(nivel: Nivel, n: usize, copias: CopiasRaid10, toleran: &[usize], de_mas: usize) -> R {
    let banco = Banco::iguales(n);
    let mut o = opciones(nivel);
    o.copias = copias;
    let todos: Vec<usize> = (0..n).collect();
    let (mut c, mut referencia) = montar(&banco, &todos, &[], &o)?;
    for &i in toleran {
        bien(c.marcar_fallido(i), "marcar fallido")?;
    }
    verificar(&mut c, &referencia, "degradado")?;
    escribir_al_azar(&mut c, &mut referencia, 21, 25)?;
    verificar(&mut c, &referencia, "escrito estando degradado")?;
    exigir(c.marcar_fallido(de_mas).is_err(), || format!("dejó sacar el miembro {}, que tenía la última copia", de_mas))?;
    c.detener();
    let quedan: Vec<usize> = todos.iter().copied().filter(|i| !toleran.contains(i)).collect();
    match raid::armar(banco.aparatos(&quedan), &OpcionesArmar::default()) {
        Err(ErrorRaid::Degradado { .. }) => {}
        Err(e) => return Err(Falla::texto(format!("armar sin permiso: se esperaba «degradado» y dio: {}", e))),
        Ok(_) => return Err(Falla::texto("armó un conjunto incompleto sin permiso")),
    }
    let mut c = bien(raid::armar(banco.aparatos(&quedan), &degradado_permitido()), "armar degradado")?;
    verificar(&mut c, &referencia, "armado degradado")?;
    Ok(dice("se leyó y escribió sin ellos, y sin permiso no se armó", format!("perdidos los miembros {:?}", toleran)))
}

fn reconstruir(nivel: Nivel, n: usize, copias: CopiasRaid10, fallado: usize, despues: &[usize]) -> R {
    let banco = Banco::iguales(n + 1);
    let mut o = opciones(nivel);
    o.copias = copias;
    let miembros: Vec<usize> = (0..n).collect();
    let (mut c, mut referencia) = montar(&banco, &miembros, &[n], &o)?;
    exigir(estado_de(&c, n)? == EstadoMiembro::Repuesto, || String::from("el repuesto no está de repuesto"))?;
    bien(c.marcar_fallido(fallado), "marcar fallido")?;
    let mut avance = bien(c.avanzar(100), "avanzar")?;
    avance = if avance.terminado { avance } else { bien(c.avanzar(100), "avanzar")? };
    exigir(avance.operacion == Operacion::Reconstruccion && !avance.terminado && avance.hecho > 0, || format!("la reconstrucción por pasos dio {:?}", avance))?;
    escribir_al_azar(&mut c, &mut referencia, 31, 15)?;
    verificar(&mut c, &referencia, "a media reconstrucción")?;
    c.detener();
    let mut c = bien(raid::armar(banco.todos(), &OpcionesArmar::default()), "armar a media reconstrucción")?;
    let seguia = c.estado().pendiente;
    exigir(seguia.operacion == Operacion::Reconstruccion && seguia.hecho >= avance.hecho, || format!("no reanudó donde iba ({}): {:?}", avance.hecho, seguia))?;
    exigir(matches!(estado_de(&c, fallado)?, EstadoMiembro::Fallido { .. }), || String::from("el miembro fallado volvió a entrar"))?;
    escribir_al_azar(&mut c, &mut referencia, 41, 10)?;
    terminar(&mut c)?;
    exigir(!c.estado().degradado, || format!("sigue degradado: {:?}", c.estado()))?;
    verificar(&mut c, &referencia, "reconstruido")?;
    let d = diferencias(&mut c, false)?;
    exigir(d == 0, || format!("tras reconstruir hay {} bloques distintos", d))?;
    // Sin otros miembros, lo que se lee sale del repuesto.
    for &i in despues {
        bien(c.marcar_fallido(i), "marcar fallido tras reconstruir")?;
    }
    verificar(&mut c, &referencia, "leído del repuesto reconstruido")?;
    Ok(dice("el repuesto entró, se reanudó tras detener y quedó igual", format!("reanudado en el bloque {} de {}", seguia.hecho, seguia.total)))
}

fn atrasado() -> R {
    let banco = Banco::iguales(2);
    let (c, mut referencia) = montar(&banco, &[0, 1], &[], &opciones(Nivel::Raid1))?;
    c.detener();
    let mut c = bien(raid::armar(banco.aparatos(&[0]), &degradado_permitido()), "armar con uno")?;
    escribir_al_azar(&mut c, &mut referencia, 51, 10)?;
    c.detener();
    // El atrasado va primero: el orden no le da la razón.
    let mut c = bien(raid::armar(banco.aparatos(&[1, 0]), &degradado_permitido()), "armar con los dos")?;
    let viejo = estado_de(&c, 0)?;
    exigir(matches!(viejo, EstadoMiembro::Fallido { .. }), || format!("el miembro atrasado entró como {:?}", viejo))?;
    verificar(&mut c, &referencia, "con el miembro atrasado fuera")?;
    let ap = bien(c.quitar(0), "quitar el atrasado")?;
    bien(c.agregar(ap), "volver a agregarlo")?;
    terminar(&mut c)?;
    bien(c.marcar_fallido(1), "sacar el que estaba al día")?;
    verificar(&mut c, &referencia, "leído del que estaba atrasado, ya reconstruido")?;
    let EstadoMiembro::Fallido { motivo } = viejo else { return Err(Falla::texto("sin motivo")) };
    Ok(dice("el miembro con datos viejos quedó fuera y volvió reconstruido", motivo))
}

/// Deja ilegible un tramo del principio de los datos de un disco.
fn estropear(banco: &Banco, disco: usize, desde_kib: usize, kib: usize) -> Result<(), Falla> {
    let mut ap = banco.aparatos(&[disco]);
    let info = bien(raid::reconocer(&mut *ap[0]), "reconocer")?.ok_or_else(|| Falla::texto("sin superbloque"))?;
    let desde = info.datos_desde / 512 + (desde_kib * POR_KIB) as u64;
    banco.discos[disco].borrow_mut().ilegibles.push((desde, desde + (kib * POR_KIB) as u64));
    Ok(())
}

fn lectura_mala(nivel: Nivel, n: usize) -> R {
    let banco = Banco::iguales(n);
    let todos: Vec<usize> = (0..n).collect();
    let (mut c, referencia) = montar(&banco, &todos, &[], &opciones(nivel))?;
    estropear(&banco, 1, 0, 64)?;
    estropear(&banco, 1, 200, 4)?;
    verificar(&mut c, &referencia, "con sectores ilegibles")?;
    // Las zonas que la lectura no pidió a ese disco las recorre la comprobación.
    let d = diferencias(&mut c, false)?;
    exigir(d == 0, || format!("{} bloques distintos tras corregir", d))?;
    let e = c.estado();
    let corregidas = e.miembros.iter().find(|m| m.indice == 1).map_or(0, |m| m.corregidas);
    exigir(corregidas > 0 && !e.degradado, || format!("corregidas {}, estado {:?}", corregidas, e))?;
    let quedan = banco.discos[1].borrow().ilegibles.len();
    exigir(quedan == 0, || format!("quedan {} tramos sin reescribir", quedan))?;
    Ok(dice("leyó bien, reescribió lo ilegible y el miembro sigue dentro", format!("{} correcciones", corregidas)))
}

fn escritura_mala() -> R {
    let banco = Banco::iguales(4);
    let (mut c, mut referencia) = montar(&banco, &[0, 1, 2, 3], &[], &opciones(Nivel::Raid5))?;
    banco.discos[2].borrow_mut().rechaza_escrituras = true;
    escribir_al_azar(&mut c, &mut referencia, 61, 20)?;
    let estado = estado_de(&c, 2)?;
    exigir(matches!(estado, EstadoMiembro::Fallido { .. }), || format!("rechazó escrituras y sigue como {:?}", estado))?;
    verificar(&mut c, &referencia, "con el miembro fuera")?;
    let avisos = c.tomar_avisos();
    drop(c);
    banco.discos[2].borrow_mut().rechaza_escrituras = false;
    // Sin detener: la salida del miembro tenía que constar ya en los demás.
    let mut c = bien(raid::armar(banco.todos(), &OpcionesArmar { degradado: true, forzar_sucio: true, solo_lectura: true }), "armar")?;
    exigir(matches!(estado_de(&c, 2)?, EstadoMiembro::Fallido { .. }), || String::from("el miembro que falló volvió a entrar"))?;
    verificar(&mut c, &referencia, "armado de nuevo")?;
    Ok(dice("salió solo y los demás lo anotaron antes de dar la escritura por buena", avisos.first().cloned().unwrap_or_default()))
}

fn corte() -> R {
    let banco = Banco::iguales(4);
    let mut o = opciones(Nivel::Raid5);
    o.trozo_mapa = 16 * 1024;
    let (c, mut referencia) = montar(&banco, &[0, 1, 2, 3], &[], &o)?;
    c.detener();
    let mut ap = banco.aparatos(&[0]);
    let info = bien(raid::reconocer(&mut *ap[0]), "reconocer")?.ok_or_else(|| Falla::texto("sin superbloque"))?;
    let mut c = bien(raid::armar(banco.todos(), &OpcionesArmar::default()), "armar")?;
    // Tres franjas de datos por fila, 16 KiB cada una: se escriben seis filas y
    // la luz se va con la segunda a medias.
    let (desde, largo) = (96u64, 576u64);
    banco.corte.desde_sector.set(info.datos_desde / 512);
    banco.corte.quedan.set(5);
    banco.corte.armado.set(true);
    let datos = patron(71, largo as usize * 512);
    escribir(&mut c, &mut referencia.clone(), desde, &datos)?;
    exigir(banco.corte.cortado.get(), || String::from("el corte no llegó a ocurrir"))?;
    drop(c);
    banco.corte.armado.set(false);
    banco.corte.cortado.set(false);

    match raid::armar(banco.aparatos(&[0, 1, 3]), &degradado_permitido()) {
        Err(ErrorRaid::SucioDegradado { .. }) => {}
        Err(e) => return Err(Falla::texto(format!("sucio y degradado: se esperaba el rechazo y dio: {}", e))),
        Ok(_) => return Err(Falla::texto("armó sucio y degradado sin forzar")),
    }
    let mut c = bien(raid::armar(banco.todos(), &OpcionesArmar::default()), "armar tras el corte")?;
    exigir(!c.estado().limpio, || String::from("tras el corte se dio por limpio"))?;
    let antes: u64 = banco.discos.iter().map(|d| d.borrow().bytes_leidos).sum();
    terminar(&mut c)?;
    let leido = banco.discos.iter().map(|d| d.borrow().bytes_leidos).sum::<u64>() - antes;
    // Sincronizarlo todo leería los cuatro discos enteros.
    let entero = 4 * info.bytes_por_miembro;
    exigir(leido < entero / 2, || format!("la sincronización leyó {} bytes de {}: no siguió el mapa de bits", leido, entero))?;
    let d = diferencias(&mut c, false)?;
    exigir(d == 0, || format!("tras sincronizar hay {} bloques distintos", d))?;
    // Lo que no se estaba escribiendo sigue igual; lo que sí, se toma del disco.
    let rango = desde as usize * 512..(desde + largo) as usize * 512;
    let mut actual = vec![0u8; rango.len()];
    c.leer(desde, &mut actual).map_err(|e| Falla::texto(format!("leer: {:?}", e)))?;
    for (i, bloque) in actual.chunks(512).enumerate() {
        let viejo = &referencia[rango.start + i * 512..][..512];
        exigir(bloque == viejo || bloque == &datos[i * 512..][..512], || format!("el bloque {} no es ni lo viejo ni lo nuevo", desde + i as u64))?;
    }
    referencia[rango].copy_from_slice(&actual);
    verificar(&mut c, &referencia, "tras el corte")?;
    Ok(dice("quedó sucio, se sincronizó solo lo marcado y sucio más degradado no se arma sin permiso", format!("{} KiB leídos de {}", leido / 1024, entero / 1024)))
}

fn comprobacion() -> R {
    let banco = Banco::iguales(3);
    let (mut c, referencia) = montar(&banco, &[0, 1, 2], &[], &opciones(Nivel::Raid1))?;
    let mut ap = banco.aparatos(&[0]);
    let info = bien(raid::reconocer(&mut *ap[0]), "reconocer")?.ok_or_else(|| Falla::texto("sin superbloque"))?;
    let en = info.datos_desde as usize + 300 * 512;
    for b in &mut banco.discos[1].borrow_mut().datos[en..en + 1024] {
        *b ^= 0xff;
    }
    bien(c.comprobar(false), "comprobar")?;
    let a = bien(c.avanzar(128), "avanzar")?;
    exigir(a.operacion == Operacion::Comprobacion && !a.terminado, || format!("la comprobación por pasos dio {:?}", a))?;
    c.detener();
    let mut c = bien(raid::armar(banco.todos(), &OpcionesArmar::default()), "armar a media comprobación")?;
    let p = c.estado().pendiente;
    exigir(p.operacion == Operacion::Comprobacion && p.hecho >= a.hecho, || format!("no reanudó la comprobación: {:?}", p))?;
    let (halladas, _) = terminar(&mut c)?;
    exigir(halladas == 2, || format!("se estropearon 2 bloques y halló {}", halladas))?;
    let reparadas = diferencias(&mut c, true)?;
    let quedan = diferencias(&mut c, false)?;
    exigir(reparadas == 2 && quedan == 0, || format!("reparando vio {} y después quedan {}", reparadas, quedan))?;
    verificar(&mut c, &referencia, "reparado")?;
    Ok(dice("halló lo distinto, reanudó tras detener y lo reparó", format!("{} bloques", halladas)))
}

fn crecer_espejo_y_lineal() -> R {
    let banco = Banco::iguales(3);
    let (mut c, mut referencia) = montar(&banco, &[0, 1], &[], &opciones(Nivel::Raid1))?;
    let nuevo = banco.aparatos(&[2]);
    bien(c.crecer(nuevo), "sumar un espejo")?;
    escribir_al_azar(&mut c, &mut referencia, 81, 10)?;
    terminar(&mut c)?;
    bien(c.marcar_fallido(0), "sacar el primero")?;
    bien(c.marcar_fallido(1), "sacar el segundo")?;
    verificar(&mut c, &referencia, "leído del espejo nuevo")?;

    let banco = Banco::nuevo(&[512, 512, 1024], 512);
    let (mut c, mut referencia) = montar(&banco, &[0, 1], &[], &opciones(Nivel::Lineal))?;
    let antes = referencia.len();
    let nuevo = banco.aparatos(&[2]);
    bien(c.crecer(nuevo), "sumar al lineal")?;
    referencia.resize(c.cantidad_bloques() as usize * 512, 0);
    let cola = patron(91, referencia.len() - antes);
    escribir(&mut c, &mut referencia, antes as u64 / 512, &cola)?;
    verificar(&mut c, &referencia, "lineal agrandado")?;
    c.detener();
    let mut c = bien(raid::armar(banco.todos(), &OpcionesArmar::default()), "armar el lineal")?;
    verificar(&mut c, &referencia, "lineal vuelto a armar")?;
    Ok(dice("sumó un espejo y un miembro al final del lineal", format!("{} → {} KiB", antes / 1024, referencia.len() / 1024)))
}

fn crecer_tamano() -> R {
    let banco = Banco::nuevo(&[512, 512, 512, 1024, 1024, 1024], 512);
    let (mut c, mut referencia) = montar(&banco, &[0, 1, 2], &[], &opciones(Nivel::Raid5))?;
    let antes = referencia.len();
    // Se cambia cada miembro por uno el doble de grande, de a uno.
    for i in 0..3 {
        let ap = banco.aparatos(&[3 + i]).pop().ok_or_else(|| Falla::texto("sin aparato"))?;
        bien(c.agregar(ap), "agregar el grande")?;
        let lugar = c.estado().miembros.iter().find(|m| m.lugar == Some(i as u32)).map(|m| m.indice);
        bien(c.marcar_fallido(lugar.ok_or_else(|| Falla::texto("falta un lugar"))?), "sacar el chico")?;
        terminar(&mut c)?;
    }
    verificar(&mut c, &referencia, "con los tres cambiados")?;
    bien(c.crecer(Vec::new()), "usar el espacio nuevo")?;
    referencia.resize(c.cantidad_bloques() as usize * 512, 0);
    exigir(referencia.len() > antes, || String::from("no creció"))?;
    let cola = patron(95, referencia.len() - antes);
    escribir(&mut c, &mut referencia, antes as u64 / 512, &cola)?;
    terminar(&mut c)?;
    let d = diferencias(&mut c, false)?;
    exigir(d == 0, || format!("{} bloques distintos tras crecer", d))?;
    verificar(&mut c, &referencia, "agrandado")?;
    Ok(dice("cambió los miembros por otros mayores y creció", format!("{} → {} KiB", antes / 1024, referencia.len() / 1024)))
}

// --- En la USB ------------------------------------------------------------------------------

/// MiB de la zona que usa cada miembro.
const MIB_MIEMBRO: u64 = 2;

/// Las partes de la zona de la USB que hacen de miembros.
fn partes<'a>(usb: &'a Usb, zona: &ZonaUsb, primer_mib: u64, n: u64) -> Result<Vec<Box<dyn AparatoBloques + 'a>>, Falla> {
    (0..n)
        .map(|i| {
            let parte = zona.abrir_parte(usb, Uso::Raid, primer_mib + i * MIB_MIEMBRO, MIB_MIEMBRO);
            parte.map(|p| Box::new(p) as Box<dyn AparatoBloques + 'a>).ok_or_else(|| Falla::texto("la parte no cabe en la zona"))
        })
        .collect()
}

fn en_usb(usb: &Usb, zona: &ZonaUsb, nivel: Nivel, primer_mib: u64, n: u64) -> R {
    let mut o = opciones(nivel);
    o.trozo = 64 * 1024;
    o.trozo_mapa = 0;
    let mut c = bien(raid::crear(partes(usb, zona, primer_mib, n)?, Vec::new(), &o), "crear en la USB")?;
    terminar(&mut c)?;
    let bs = c.tamano_bloque();
    let largo = 384 * 1024 / bs;
    let en = c.cantidad_bloques() / 3;
    let datos = patron(101 + primer_mib, largo * bs);
    c.escribir(en, &datos).map_err(|e| Falla::texto(format!("escribir: {:?}; {:?}", e, c.ultimo_error())))?;
    c.vaciar().map_err(|e| Falla::texto(format!("vaciar: {:?}; {:?}", e, c.ultimo_error())))?;
    c.detener();
    // Aparatos abiertos de nuevo: lo que se lea viene de la memoria USB.
    let mut c = bien(raid::armar(partes(usb, zona, primer_mib, n)?, &OpcionesArmar::default()), "armar desde la USB")?;
    let mut leido = vec![0u8; datos.len()];
    c.leer(en, &mut leido).map_err(|e| Falla::texto(format!("leer: {:?}; {:?}", e, c.ultimo_error())))?;
    exigir(leido == datos, || String::from("lo leído tras volver a armar no es lo escrito"))?;
    bien(c.marcar_fallido(0), "sacar un miembro")?;
    c.leer(en, &mut leido).map_err(|e| Falla::texto(format!("leer degradado: {:?}; {:?}", e, c.ultimo_error())))?;
    exigir(leido == datos, || String::from("degradado no devuelve lo escrito"))?;
    let kib = c.cantidad_bloques() * bs as u64 / 1024;
    c.detener();
    Ok(dice("creó, escribió, detuvo, volvió a armar y leyó sin un miembro", format!("{} KiB en {} partes de {} MiB", kib, n, MIB_MIEMBRO)))
}

pub fn ejecutar(informe: &mut Informe, usb: Option<&Usb>, zona: Option<&ZonaUsb>) {
    informe.seccion("RAID (discos en memoria y la zona propia de la USB)");
    niveles(informe);
    informe.probar("RAID: superbloques 1.0, 1.1 y 1.2", superbloques);
    let dos = CopiasRaid10::Cercanas(2);
    for (nombre, nivel, n, copias, toleran, de_mas) in [
        ("RAID1", Nivel::Raid1, 3, dos, &[0, 2][..], 1),
        ("RAID10 cercano", Nivel::Raid10, 4, dos, &[1, 2][..], 0),
        ("RAID10 lejano", Nivel::Raid10, 4, CopiasRaid10::Lejanas(2), &[0, 2][..], 1),
        ("RAID10 desplazado", Nivel::Raid10, 4, CopiasRaid10::Desplazadas(2), &[1, 3][..], 0),
        ("RAID4", Nivel::Raid4, 4, dos, &[1][..], 2),
        ("RAID5", Nivel::Raid5, 4, dos, &[2][..], 0),
        ("RAID6", Nivel::Raid6, 5, dos, &[0, 3][..], 1),
    ] {
        informe.probar(&format!("RAID: {} sigue sin los miembros que tolera", nombre), || perder(nivel, n, copias, toleran, de_mas));
    }
    for (nombre, nivel, n, copias, despues) in [
        ("RAID1", Nivel::Raid1, 2, dos, &[1][..]),
        ("RAID10 lejano", Nivel::Raid10, 4, CopiasRaid10::Lejanas(2), &[2][..]),
        ("RAID5", Nivel::Raid5, 4, dos, &[2][..]),
        ("RAID6", Nivel::Raid6, 5, dos, &[2, 4][..]),
    ] {
        informe.probar(&format!("RAID: {} reconstruye en el repuesto y reanuda", nombre), || reconstruir(nivel, n, copias, 0, despues));
    }
    informe.probar("RAID: un miembro atrasado no se usa", atrasado);
    for (nombre, nivel, n) in [("RAID1", Nivel::Raid1, 2), ("RAID5", Nivel::Raid5, 4), ("RAID6", Nivel::Raid6, 5)] {
        informe.probar(&format!("RAID: {} corrige una lectura mala", nombre), || lectura_mala(nivel, n));
    }
    informe.probar("RAID: un miembro que falla al escribir sale del conjunto", escritura_mala);
    informe.probar("RAID: corte a media escritura y mapa de bits", corte);
    informe.probar("RAID: comprobar y reparar", comprobacion);
    informe.probar("RAID: agrandar con miembros nuevos", crecer_espejo_y_lineal);
    informe.probar("RAID: agrandar con miembros mayores", crecer_tamano);
    for (nombre, nivel, primer_mib, n) in [("RAID1", Nivel::Raid1, 0, 2), ("RAID5", Nivel::Raid5, 2 * MIB_MIEMBRO, 3)] {
        informe.probar(&format!("RAID: {} en la USB, detener y volver a armar", nombre), || match (usb, zona) {
            (Some(usb), Some(zona)) => en_usb(usb, zona, nivel, primer_mib, n),
            _ => Err(Falla::texto("no hay zona de pruebas en la USB")),
        });
    }
}
