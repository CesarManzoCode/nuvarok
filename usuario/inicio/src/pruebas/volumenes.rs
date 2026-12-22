//! Volúmenes lógicos (LVM): pruebas en la zona propia de la partición NUVAROK-PRUEBAS de la USB
//! de arranque (`zona_usb`) y en discos en memoria.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use volumenes::{ErrorVolumenes, Grupo, GrupoDe, Opciones, OpcionesAbrir, Tipo, Volumen};

use super::usb::Prueba as Usb;
use crate::informe::{Falla, Informe, dice, exigir};
use crate::zona_usb::{Uso, ZonaUsb};

const EXT: u64 = 128 << 10;
const BYTES_DISCO: usize = 6 << 20;
/// Código que da el disco en memoria cuando se le acaban las escrituras.
const CORTADO: u64 = 0xC0;

/// Un disco en memoria cuyo contenido sobrevive al aparato, con un corte: pasadas
/// `quedan` escrituras, todo falla.
struct Disco {
    datos: Rc<RefCell<Vec<u8>>>,
    quedan: Rc<Cell<u64>>,
}

impl AparatoBloques for Disco {
    fn tamano_bloque(&self) -> usize {
        512
    }
    fn cantidad_bloques(&self) -> u64 {
        (self.datos.borrow().len() / 512) as u64
    }
    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let r = comprobar_pedido(512, self.cantidad_bloques(), bloque, destino.len())?;
        destino.copy_from_slice(&self.datos.borrow()[r]);
        Ok(())
    }
    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        let r = comprobar_pedido(512, self.cantidad_bloques(), bloque, origen.len())?;
        let q = self.quedan.get();
        if q == 0 {
            return Err(ErrorBloques::Aparato(CORTADO));
        }
        self.quedan.set(q - 1);
        self.datos.borrow_mut()[r].copy_from_slice(origen);
        Ok(())
    }
    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.quedan.get() == 0 { Err(ErrorBloques::Aparato(CORTADO)) } else { Ok(()) }
    }
}

/// Los discos de una prueba.
#[derive(Clone)]
struct Juego {
    discos: Vec<Rc<RefCell<Vec<u8>>>>,
    quedan: Rc<Cell<u64>>,
}

impl Juego {
    fn nuevo(n: usize) -> Juego {
        Juego { discos: (0..n).map(|_| Rc::new(RefCell::new(vec![0; BYTES_DISCO]))).collect(), quedan: Rc::new(Cell::new(u64::MAX)) }
    }

    fn copia(&self) -> Juego {
        Juego {
            discos: self.discos.iter().map(|d| Rc::new(RefCell::new(d.borrow().clone()))).collect(),
            quedan: Rc::new(Cell::new(u64::MAX)),
        }
    }

    fn aparato(&self, i: usize) -> Box<dyn AparatoBloques> {
        Box::new(Disco { datos: self.discos[i].clone(), quedan: self.quedan.clone() })
    }

    fn aparatos(&self, cuales: &[usize]) -> Vec<Box<dyn AparatoBloques>> {
        cuales.iter().map(|&i| self.aparato(i)).collect()
    }

    fn crear(&self, cuales: &[usize]) -> Result<Grupo, Falla> {
        Grupo::crear("nuvarok", self.aparatos(cuales), &Opciones { extension: EXT }).v("crear el grupo")
    }

    fn abrir(&self, cuales: &[usize]) -> Result<Grupo, Falla> {
        Grupo::abrir(self.aparatos(cuales), &OpcionesAbrir::default()).v("abrir el grupo")
    }

    /// Cuántos sectores de los discos son exactamente `sector`.
    fn veces(&self, sector: &[u8]) -> usize {
        self.discos.iter().map(|d| d.borrow().chunks(512).filter(|c| *c == sector).count()).sum()
    }
}

trait V<T> {
    fn v(self, que: &str) -> Result<T, Falla>;
}

impl<T> V<T> for Result<T, ErrorVolumenes> {
    fn v(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
    }
}

fn patron(semilla: u64, largo: usize) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..largo)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn escribir(v: &mut dyn AparatoBloques, pos: u64, datos: &[u8]) -> Result<(), Falla> {
    let tb = v.tamano_bloque() as u64;
    v.escribir(pos / tb, datos).map_err(|e| Falla::texto(format!("escribir {} bytes en {}: {:?}", datos.len(), pos, e)))
}

fn leer(v: &mut dyn AparatoBloques, pos: u64, largo: usize) -> Result<Vec<u8>, Falla> {
    let tb = v.tamano_bloque() as u64;
    let mut d = vec![0; largo];
    v.leer(pos / tb, &mut d).map_err(|e| Falla::texto(format!("leer {} bytes en {}: {:?}", largo, pos, e)))?;
    Ok(d)
}

fn contiene(v: &mut dyn AparatoBloques, pos: u64, esperado: &[u8], que: &str) -> Result<(), Falla> {
    let hay = leer(v, pos, esperado.len())?;
    let distinto = hay.iter().zip(esperado).position(|(a, b)| a != b);
    exigir(distinto.is_none(), || format!("{}: el contenido difiere desde el byte {}", que, pos + distinto.unwrap_or(0) as u64))
}

fn abrir_vol(g: &Grupo, nombre: &str) -> Result<Volumen, Falla> {
    g.abrir_volumen(nombre, false).v(nombre)
}

/// Escribe `datos` en `nombre` desde `pos` y cierra el volumen.
fn poner(g: &Grupo, nombre: &str, pos: u64, datos: &[u8]) -> Result<(), Falla> {
    let mut v = abrir_vol(g, nombre)?;
    escribir(&mut v, pos, datos)?;
    v.vaciar().map_err(|e| Falla::texto(format!("vaciar {}: {:?} {:?}", nombre, e, v.ultimo_error())))
}

fn ver(g: &Grupo, nombre: &str, pos: u64, esperado: &[u8]) -> Result<(), Falla> {
    contiene(&mut abrir_vol(g, nombre)?, pos, esperado, nombre)
}

fn libres(g: &Grupo) -> u64 {
    g.informacion().libres
}

/// Corta la operación en cada una de sus escrituras y comprueba que el grupo
/// que queda abre y pasa `sano`. Devuelve cuántos cortes se probaron.
fn cortes(
    base: &Juego,
    cuales: &[usize],
    operacion: impl Fn(&Grupo) -> Result<(), ErrorVolumenes>,
    sano: impl Fn(&Grupo) -> Result<(), Falla>,
) -> Result<u64, Falla> {
    for k in 0..200 {
        let j = base.copia();
        let g = j.abrir(cuales)?;
        j.quedan.set(k);
        let r = operacion(&g);
        drop(g);
        j.quedan.set(u64::MAX);
        let g = j.abrir(cuales).map_err(|e| Falla::texto(format!("cortado en la escritura {}: {}", k, e)))?;
        sano(&g).map_err(|e| Falla::texto(format!("cortado en la escritura {}: {}", k, e)))?;
        g.cerrar().v("cerrar tras el corte")?;
        if r.is_ok() {
            return Ok(k);
        }
    }
    Err(Falla::texto("la operación no terminó ni con 200 escrituras"))
}

pub fn ejecutar(informe: &mut Informe, usb: Option<&Usb>, zona: Option<&ZonaUsb>) {
    informe.seccion("volúmenes lógicos LVM (discos en memoria)");

    informe.probar("Crear un grupo en dos físicos y reconocerlos", || {
        let j = Juego::nuevo(2);
        let g = j.crear(&[0, 1])?;
        let i = g.informacion();
        exigir(i.fisicos.len() == 2 && i.extensiones == 2 * 40 && i.libres == 80, || format!("{:?}", i))?;
        g.cerrar().v("cerrar")?;
        for n in 0..2 {
            let mut ap = j.aparato(n);
            let f = volumenes::reconocer(&mut *ap).v("reconocer")?.ok_or_else(|| Falla::texto("no reconoció el físico"))?;
            exigir(f.grupo.as_deref() == Some("nuvarok") && f.secuencia == 1, || format!("{:?}", f))?;
        }
        let otra = Grupo::crear("otro", j.aparatos(&[0]), &Opciones { extension: EXT });
        exigir(matches!(otra, Err(ErrorVolumenes::YaExiste(_))), || String::from("dejó rehacer un físico que ya está en un grupo"))?;
        Ok(dice("crea, reconoce y no pisa un grupo existente", format!("{} extensiones de 128 KiB", i.extensiones)))
    });

    informe.probar("El texto de metadatos conserva lo que no se entiende", || {
        let t = b"vg {\nseqno = 3\ncosa_nueva = [\"a\\\"b\", 2.5]\notra { x = -1 }\n}\n# comentario\n";
        let a = volumenes::texto::leer(t).v("leer")?;
        let b = volumenes::texto::leer(volumenes::texto::escribir(&a).as_bytes()).v("releer")?;
        exigir(a == b && a.seccion("vg").is_some_and(|v| v.lista("cosa_nueva").is_some()), || volumenes::texto::escribir(&a))?;
        Ok(String::from("claves, listas y secciones desconocidas sobreviven una vuelta"))
    });

    informe.probar("Lineal y en franjas: escribir, reabrir, crecer, achicar, renombrar y borrar", || {
        let j = Juego::nuevo(2);
        let g = j.crear(&[0, 1])?;
        g.crear_volumen("lineal", 8 * EXT, Tipo::Lineal).v("crear lineal")?;
        g.crear_volumen("franjas", 8 * EXT, Tipo::Franjas { franjas: 2, trozo: 16 << 10 }).v("crear en franjas")?;
        let (a, b) = (patron(1, 8 * EXT as usize), patron(2, 8 * EXT as usize));
        poner(&g, "lineal", 0, &a)?;
        poner(&g, "franjas", 0, &b)?;
        g.redimensionar("lineal", 30 * EXT).v("crecer lineal")?;
        g.redimensionar("franjas", 20 * EXT).v("crecer franjas")?;
        let c = patron(3, EXT as usize);
        poner(&g, "lineal", 29 * EXT, &c)?;
        poner(&g, "franjas", 19 * EXT, &c)?;
        g.cerrar().v("cerrar")?;
        let g = j.abrir(&[1, 0])?;
        for (n, d) in [("lineal", &a), ("franjas", &b)] {
            ver(&g, n, 0, d)?;
        }
        ver(&g, "lineal", 29 * EXT, &c)?;
        ver(&g, "franjas", 19 * EXT, &c)?;
        g.redimensionar("lineal", 4 * EXT).v("achicar lineal")?;
        g.redimensionar("franjas", 4 * EXT).v("achicar franjas")?;
        ver(&g, "lineal", 0, &a[..4 * EXT as usize])?;
        ver(&g, "franjas", 0, &b[..4 * EXT as usize])?;
        g.renombrar("lineal", "datos").v("renombrar")?;
        ver(&g, "datos", 0, &a[..4096])?;
        let abierto = abrir_vol(&g, "datos")?;
        exigir(matches!(g.borrar_volumen("datos"), Err(ErrorVolumenes::EnUso(_))), || String::from("borró un volumen abierto"))?;
        drop(abierto);
        g.borrar_volumen("datos").v("borrar")?;
        g.borrar_volumen("franjas").v("borrar")?;
        exigir(libres(&g) == 80 && g.volumenes().is_empty(), || format!("quedó {:?}", g.informacion()))?;
        Ok(String::from("el contenido se conserva y todas las extensiones vuelven"))
    });

    informe.probar("Espejo: dos copias, con y sin diario", || {
        let j = Juego::nuevo(3);
        let g = j.crear(&[0, 1, 2])?;
        g.crear_volumen("espejo", 8 * EXT, Tipo::Espejo { copias: 2 }).v("crear espejo")?;
        g.crear_volumen("simple", 4 * EXT, Tipo::EspejoSinDiario { copias: 2 }).v("crear espejo sin diario")?;
        let a = patron(4, 3 * EXT as usize);
        let b = patron(5, EXT as usize);
        poner(&g, "espejo", 2 * EXT, &a)?;
        poner(&g, "simple", 0, &b)?;
        g.redimensionar("espejo", 10 * EXT).v("crecer el espejo")?;
        g.cerrar().v("cerrar")?;
        for d in [&a, &b] {
            let veces = j.veces(&d[..512]);
            exigir(veces == 2, || format!("el primer sector está {} veces en los discos y se esperaban 2", veces))?;
        }
        let g = j.abrir(&[0, 1, 2])?;
        ver(&g, "espejo", 2 * EXT, &a)?;
        ver(&g, "simple", 0, &b)?;
        Ok(String::from("cada escritura quedó en las dos patas y se lee tras reabrir"))
    });

    informe.probar("Instantánea clásica: conserva, admite escritura, se llena y se une", || {
        let j = Juego::nuevo(1);
        let g = j.crear(&[0])?;
        g.crear_volumen("origen", 8 * EXT, Tipo::Lineal).v("crear")?;
        let viejo = patron(6, 8 * EXT as usize);
        poner(&g, "origen", 0, &viejo)?;
        g.instantanea("origen", "foto", 4 * EXT).v("instantánea")?;
        g.instantanea("origen", "chica", EXT).v("instantánea chica")?;
        let nuevo = patron(7, 2 * EXT as usize);
        poner(&g, "origen", EXT, &nuevo)?;
        ver(&g, "foto", 0, &viejo)?;
        ver(&g, "origen", EXT, &nuevo)?;
        let chica = g.volumenes().into_iter().find(|v| v.nombre == "chica").ok_or_else(|| Falla::texto("no lista la chica"))?;
        exigir(chica.lleno.is_none(), || format!("con 2 extensiones cambiadas la de 1 sigue válida: {:?}", chica))?;
        exigir(g.abrir_volumen("chica", false).is_err(), || String::from("abrió una instantánea llena"))?;
        let propio = patron(8, 4096);
        poner(&g, "foto", 5 * EXT, &propio)?;
        ver(&g, "origen", 5 * EXT, &viejo[5 * EXT as usize..][..4096])?;
        g.cerrar().v("cerrar")?;
        let g = j.abrir(&[0])?;
        ver(&g, "foto", 5 * EXT, &propio)?;
        g.borrar_volumen("chica").v("borrar la llena")?;
        g.unir_instantanea("foto").v("unir")?;
        let mut esperado = viejo.clone();
        esperado[5 * EXT as usize..][..4096].copy_from_slice(&propio);
        ver(&g, "origen", 0, &esperado)?;
        exigir(g.volumenes().len() == 1 && libres(&g) == 32, || format!("tras unir: {:?}", g.volumenes()))?;
        Ok(String::from("el origen volvió a como estaba, con lo escrito en la instantánea"))
    });

    informe.probar("Reserva delgada: depósito, volumen mayor que él, instantánea y borrado", || {
        let j = Juego::nuevo(2);
        let g = j.crear(&[0, 1])?;
        g.crear_volumen("delgado", 64 << 20, Tipo::Delgado).v("crear delgado")?;
        let a = patron(9, 192 << 10);
        let lejos = 60 << 20;
        poner(&g, "delgado", 4096, &a)?;
        poner(&g, "delgado", lejos, &a)?;
        {
            let mut v = abrir_vol(&g, "delgado")?;
            exigir(leer(&mut v, 30 << 20, 8192)?.iter().all(|b| *b == 0), || String::from("lo nunca escrito no lee ceros"))?;
        }
        g.instantanea("delgado", "copia", 0).v("instantánea delgada")?;
        let b = patron(10, 4096);
        poner(&g, "delgado", 8192, &b)?;
        ver(&g, "copia", 4096, &a)?;
        g.cerrar().v("cerrar")?;
        let g = j.abrir(&[0, 1])?;
        ver(&g, "delgado", 8192, &b)?;
        ver(&g, "delgado", lejos, &a)?;
        ver(&g, "copia", 4096, &a)?;
        g.borrar_volumen("delgado").v("borrar el origen")?;
        ver(&g, "copia", lejos, &a)?;
        g.borrar_volumen("copia").v("borrar la copia")?;
        g.borrar_volumen("deposito").v("borrar el depósito")?;
        exigir(libres(&g) == 80, || format!("{:?}", g.informacion()))?;
        Ok(String::from("64 MiB virtuales sobre discos de 6 MiB, con copia al escribir"))
    });

    informe.probar("Falta un físico: solo abre si se permite, y lo suyo no", || {
        let j = Juego::nuevo(2);
        let g = j.crear(&[0, 1])?;
        g.crear_volumen("a", 30 * EXT, Tipo::Lineal).v("crear a")?;
        g.crear_volumen("b", 30 * EXT, Tipo::Lineal).v("crear b")?;
        g.cerrar().v("cerrar")?;
        let r = Grupo::abrir(j.aparatos(&[0]), &OpcionesAbrir::default());
        exigir(matches!(r, Err(ErrorVolumenes::Falta(_))), || String::from("abrió sin un físico y sin permiso"))?;
        drop(r);
        let g = Grupo::abrir(j.aparatos(&[0]), &OpcionesAbrir { parcial: true, solo_lectura: false }).v("abrir parcial")?;
        let abren = [g.abrir_volumen("a", true).is_ok(), g.abrir_volumen("b", true).is_ok()];
        exigir(abren[0] != abren[1], || format!("abren a y b: {:?}", abren))?;
        Ok(String::from("abre el volumen que está entero y rechaza el otro"))
    });

    informe.probar("Metadatos dañados en un físico: gana la copia buena y se repara", || {
        let j = Juego::nuevo(2);
        let g = j.crear(&[0, 1])?;
        g.crear_volumen("a", EXT, Tipo::Lineal).v("crear")?;
        g.cerrar().v("cerrar")?;
        // La cabecera del área de metadatos del primer disco.
        j.discos[0].borrow_mut()[4096..4608].fill(0x5A);
        let g = j.abrir(&[0, 1])?;
        exigir(g.volumenes().len() == 1, || format!("{:?}", g.volumenes()))?;
        g.cerrar().v("cerrar")?;
        let mut ap = j.aparato(0);
        let f = volumenes::reconocer(&mut *ap).v("reconocer")?.ok_or_else(|| Falla::texto("dejó de ser físico"))?;
        exigir(f.grupo.is_some() && f.secuencia == 2, || format!("no quedó reparado: {:?}", f))?;
        Ok(dice("reescribió el área dañada", format!("secuencia {}", f.secuencia)))
    });

    informe.probar_con("Corte en cada escritura de crear, renombrar, instantánea, unión y delgado", |detalle| {
        let j = Juego::nuevo(2);
        let g = j.crear(&[0, 1])?;
        g.crear_volumen("a", 4 * EXT, Tipo::Lineal).v("crear")?;
        let a = patron(11, 4 * EXT as usize);
        poner(&g, "a", 0, &a)?;
        g.cerrar().v("cerrar")?;
        let intacto = |g: &Grupo| ver(g, "a", 0, &a);
        let n = cortes(&j, &[0, 1], |g| g.crear_volumen("b", 2 * EXT, Tipo::Lineal), intacto)?;
        detalle.push(format!("crear: {} cortes", n));
        let n = cortes(&j, &[0, 1], |g| g.renombrar("a", "z"), |g| {
            let n = if g.volumenes().iter().any(|v| v.nombre == "z") { "z" } else { "a" };
            ver(g, n, 0, &a)
        })?;
        detalle.push(format!("renombrar: {} cortes", n));
        let n = cortes(&j, &[0, 1], |g| g.instantanea("a", "foto", 2 * EXT), intacto)?;
        detalle.push(format!("instantánea: {} cortes", n));
        // Con la instantánea hecha y el origen cambiado, la unión cortada se
        // termina al abrir.
        let g = j.abrir(&[0, 1])?;
        g.instantanea("a", "foto", 2 * EXT).v("instantánea")?;
        poner(&g, "a", 0, &patron(12, 16 << 10))?;
        g.cerrar().v("cerrar")?;
        let n = cortes(&j, &[0, 1], |g| g.unir_instantanea("foto"), |g| {
            if g.volumenes().iter().any(|v| v.nombre == "foto") { ver(g, "foto", 0, &a) } else { ver(g, "a", 0, &a) }
        })?;
        detalle.push(format!("unión: {} cortes", n));
        let t = Juego::nuevo(2);
        let g = t.crear(&[0, 1])?;
        g.crear_volumen("d", 8 << 20, Tipo::Delgado).v("crear delgado")?;
        poner(&g, "d", 0, &a[..128 << 10])?;
        g.cerrar().v("cerrar")?;
        let sano = |g: &Grupo| ver(g, "d", 0, &a[..128 << 10]);
        let n = cortes(&t, &[0, 1], |g| g.crear_volumen("e", 1 << 20, Tipo::Delgado), sano)?;
        detalle.push(format!("crear delgado: {} cortes", n));
        Ok(String::from("en cada corte el grupo abrió, con el estado de antes o el nuevo"))
    });

    informe.probar("Agregar un físico, vaciar otro por pasos (cortando) y quitarlo", || {
        let j = Juego::nuevo(3);
        let g = j.crear(&[0])?;
        g.crear_volumen("a", 12 * EXT, Tipo::Lineal).v("crear")?;
        let a = patron(13, 12 * EXT as usize);
        poner(&g, "a", 0, &a)?;
        g.agregar_fisico(j.aparato(1)).v("agregar")?;
        let paso = g.mover_extensiones("pv0", 5).v("mover")?;
        exigir(paso.hecho == 5 && paso.total == 12 && !paso.terminado, || format!("{:?}", paso))?;
        g.cerrar().v("cerrar")?;
        let n = cortes(&j, &[0, 1], |g| g.mover_extensiones("pv0", 3).map(|_| ()), |g| ver(g, "a", 0, &a))?;
        let g = j.abrir(&[0, 1])?;
        while !g.mover_extensiones("pv0", 4).v("mover")?.terminado {}
        g.quitar_fisico("pv0").v("quitar")?;
        ver(&g, "a", 0, &a)?;
        g.cerrar().v("cerrar")?;
        let g = j.abrir(&[1])?;
        ver(&g, "a", 0, &a)?;
        Ok(dice("vació y quitó el primer físico con el contenido intacto", format!("{} cortes en un paso", n)))
    });

    informe.seccion("volúmenes lógicos LVM (zona de pruebas de la USB)");
    informe.probar("Grupo de dos físicos con FAT e instantánea: cerrar y volver a abrir", || {
        let (usb, zona) = usb.zip(zona).ok_or_else(|| Falla::texto("sin USB o sin partición de pruebas"))?;
        en_usb(usb, zona)
    });
}

/// Un FAT12 vacío de 2 MiB: sector de arranque, dos tablas y la raíz.
fn fat_vacio() -> Vec<u8> {
    let mut v = vec![0u8; 2 << 20];
    v[..11].copy_from_slice(b"\xEB\x3C\x90NUVAROK ");
    // Bytes por sector, sectores por clúster, reservados, tablas, raíz,
    // sectores, medio y sectores por tabla.
    v[11..24].copy_from_slice(&[0, 2, 4, 1, 0, 2, 0, 2, 0, 16, 0xF8, 4, 0]);
    v[38] = 0x29;
    v[43..62].copy_from_slice(b"VOLUMENES  FAT12   ");
    v[510..512].copy_from_slice(&[0x55, 0xAA]);
    for tabla in [512, 512 * 5] {
        v[tabla..tabla + 3].copy_from_slice(&[0xF8, 0xFF, 0xFF]);
    }
    v
}

fn en_usb(usb: &Usb, zona: &ZonaUsb) -> Result<String, Falla> {
    const MIB: u64 = 28;
    let partes = || -> Result<Vec<Box<dyn AparatoBloques + '_>>, Falla> {
        (0..2)
            .map(|i| {
                zona.abrir_parte(usb, Uso::Volumenes, i * MIB, MIB)
                    .map(|b| Box::new(b) as Box<dyn AparatoBloques + '_>)
                    .ok_or_else(|| Falla::texto("la zona de volúmenes no da dos partes"))
            })
            .collect()
    };
    // Lo que dejó la corrida anterior se borra: etiqueta y metadatos.
    for mut p in partes()? {
        let z = vec![0u8; 1 << 20];
        p.escribir(0, &z).map_err(|e| Falla::texto(format!("borrar el principio: {:?}", e)))?;
    }
    let g = GrupoDe::crear("prueba", partes()?, &Opciones::default()).v("crear en la USB")?;
    g.crear_volumen("datos", 8 << 20, Tipo::Franjas { franjas: 2, trozo: 64 << 10 }).v("crear datos")?;
    {
        let mut v = g.abrir_volumen("datos", false).v("abrir datos")?;
        escribir(&mut v, 0, &fat_vacio())?;
    }
    g.instantanea("datos", "foto", 4 << 20).v("instantánea")?;
    let contenido = patron(14, 200 << 10);
    {
        let v = g.abrir_volumen("datos", false).v("abrir datos")?;
        let mut f = fat::Fat::montar(v).map_err(|e| Falla::texto(format!("montar FAT sobre el volumen: {}", e)))?;
        f.escribir_todo("/archivo.bin", &contenido).map_err(|e| Falla::texto(format!("escribir en FAT: {}", e)))?;
        f.sincronizar().map_err(|e| Falla::texto(format!("sincronizar FAT: {}", e)))?;
    }
    g.cerrar().v("cerrar")?;
    let g = GrupoDe::abrir(partes()?, &OpcionesAbrir::default()).v("volver a abrir")?;
    let v = g.abrir_volumen("datos", true).v("abrir datos")?;
    let mut f = fat::Fat::montar(v).map_err(|e| Falla::texto(format!("volver a montar: {}", e)))?;
    let leido = f.leer_todo("/archivo.bin").map_err(|e| Falla::texto(format!("leer: {}", e)))?;
    exigir(leido == contenido, || format!("el archivo volvió distinto ({} bytes)", leido.len()))?;
    drop(f);
    let foto = g.abrir_volumen("foto", true).v("abrir la instantánea")?;
    let mut f = fat::Fat::montar(foto).map_err(|e| Falla::texto(format!("montar la instantánea: {}", e)))?;
    exigir(f.leer_todo("/archivo.bin").is_err(), || String::from("la instantánea ve el archivo escrito después"))?;
    drop(f);
    let secuencia = g.informacion().secuencia;
    g.cerrar().v("cerrar")?;
    Ok(dice("FAT sobre un volumen en franjas, con su instantánea anterior", format!("secuencia {}", secuencia)))
}
