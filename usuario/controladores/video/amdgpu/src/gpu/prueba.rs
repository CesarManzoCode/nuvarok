//! Pruebas en el aparato: cada motor por anillo y por IB, copias entre las dos
//! memorias, aislamiento de clientes, fallos informados e interrupciones.
//! Ninguna toca la pantalla; un motor solo se reinicia si una lo deja colgado.

use super::paquetes::*;
use super::registros::{invalidar_hdp, poner32, sacar32, vaciar_hdp};
use super::anillo::AnilloMotor;
use super::sucesos::Sucesos;
use super::{FalloMemoria, Gpu};
use crate::interfaz::{Anillo, Bufer, Clase, EspacioGpu, Falla, MemoriaVideo, Motor, R, Registros};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

const PLAZO_US: u64 = 1_000_000;
const MOTORES: [Motor; 3] = [Motor::Graficos, Motor::Computo, Motor::Copias];
const MARCA: u32 = 0x4e75_7661;
const ANTES: u32 = 0xcafe_dead;

/// Dónde se mapea cada cosa en el espacio de un cliente.
const CLIENTE_IB: u64 = 0x10_0000;
const CLIENTE_CODIGO: u64 = 0x20_0000;
const CLIENTE_DATOS: u64 = 0x4000_0000;
const CLIENTE_SIN_MAPA: u64 = 0x7_0000_0000;

/// Lo que las pruebas usan de unos motores en marcha.
pub trait Probada {
    fn anillo(&self, m: Motor) -> Option<&dyn Anillo>;
    /// El anillo aunque no esté en marcha.
    fn propio(&self, m: Motor) -> &AnilloMotor;
    fn falla_de(&self, m: Motor) -> Option<Falla>;
    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>>;
    fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria>;
    fn regs(&self) -> &dyn Registros;
    fn sucesos(&self) -> &Sucesos;
    fn etapas(&self) -> Vec<(String, R<String>)>;
    fn recuperar_si_quedo(&self, m: Motor) -> Option<String>;
    /// Reinicia gráficos y cómputo; lo que se vio al hacerlo.
    fn reiniciar(&self) -> String;
    /// Una copia de su motor de copias.
    fn copiar(&self, v: &mut Vec<u32>, origen: u64, destino: u64, largo: u32);
    /// La instrucción que termina un sombreador.
    fn terminar(&self) -> u32;
    /// `None` si estos motores no miden.
    fn medidas(&self) -> Option<R<String>>;
}

impl Probada for Gpu {
    fn anillo(&self, m: Motor) -> Option<&dyn Anillo> {
        Gpu::anillo(self, m)
    }

    fn propio(&self, m: Motor) -> &AnilloMotor {
        self.motor(m)
    }

    fn falla_de(&self, m: Motor) -> Option<Falla> {
        Gpu::falla_de(self, m)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        Gpu::espacio_nuevo(self)
    }

    fn tomar_fallos(&self, vmid: u32) -> Vec<FalloMemoria> {
        Gpu::tomar_fallos(self, vmid)
    }

    fn regs(&self) -> &dyn Registros {
        &*self.regs
    }

    fn sucesos(&self) -> &Sucesos {
        &self.sucesos
    }

    fn etapas(&self) -> Vec<(String, R<String>)> {
        Gpu::etapas(self)
    }

    fn recuperar_si_quedo(&self, m: Motor) -> Option<String> {
        Gpu::recuperar_si_quedo(self, m)
    }

    fn reiniciar(&self) -> String {
        self.reiniciar_grafico();
        format!("{}; cómputo en {:?}", self.visto.borrow(), self.lugar.get())
    }

    fn copiar(&self, v: &mut Vec<u32>, origen: u64, destino: u64, largo: u32) {
        sdma_copiar(v, origen, destino, largo);
    }

    fn terminar(&self) -> u32 {
        0xbf81_0000
    }

    fn medidas(&self) -> Option<R<String>> {
        Some(self.medir().and_then(|m| {
            if !(500..12_000).contains(&m.temperatura_grafica) {
                return Err(Falla::nueva(format!("temperatura imposible: {m:?}")));
            }
            Ok(format!("{m:?}"))
        }))
    }
}

fn motor(gpu: &dyn Probada, m: Motor) -> R<&dyn Anillo> {
    gpu.anillo(m).ok_or_else(|| {
        let causa = gpu.falla_de(m).map_or_else(|| String::from("su etapa salió bien"), |f| f.texto);
        Falla::nueva(format!("el motor de {m:?} no está en marcha: {causa}"))
    })
}

fn igual(que: &str, leido: u32, esperado: u32) -> R<()> {
    if leido == esperado { Ok(()) } else { Err(Falla::nueva(format!("{que}: se leyó {leido:#x} y se esperaba {esperado:#x}"))) }
}

/// Órdenes que escriben `valor` en `direccion`, para el motor `m`.
fn escribir(m: Motor, direccion: u64, valor: u32) -> Vec<u32> {
    let mut v = Vec::new();
    if m == Motor::Copias {
        sdma_escribir(&mut v, direccion, valor);
    } else {
        pm4_escribir(&mut v, direccion, valor);
    }
    completar(m, v)
}

fn completar(m: Motor, mut v: Vec<u32>) -> Vec<u32> {
    let relleno = if m == Motor::Copias { 0 } else { PM4_NADA };
    v.resize(v.len().next_multiple_of(8), relleno);
    v
}

/// Pone las órdenes en `ib` y las corre desde `direccion`, su lugar en `vmid`.
fn correr(gpu: &dyn Probada, m: Motor, ib: &dyn Bufer, ordenes: &[u32], direccion: u64, vmid: u32) -> R<()> {
    for (i, &p) in ordenes.iter().enumerate() {
        poner32(ib, i * 4, p);
    }
    let a = motor(gpu, m)?;
    let valla = a.enviar(direccion, ordenes.len() as u32, vmid)?;
    a.esperar(valla, PLAZO_US)
}

/// Un valor escrito por paquetes puestos en el propio anillo.
fn por_anillo(gpu: &dyn Probada, mem: &dyn MemoriaVideo, m: Motor) -> R<String> {
    motor(gpu, m)?;
    let destino = mem.reservar(Clase::Sistema, 4096, 4096)?;
    poner32(&*destino, 0, ANTES);
    let a = gpu.propio(m);
    let valla = a.enviar_directo(escribir(m, destino.direccion(), MARCA))?;
    a.esperar(valla, PLAZO_US)?;
    igual("valor escrito por el anillo", sacar32(&*destino, 0), MARCA)?;
    Ok(format!("{MARCA:#x} en {:#x}, valla {}", destino.direccion(), valla.0))
}

/// Muchos IB seguidos: que el anillo dé la vuelta y respete el orden.
fn por_ib(gpu: &dyn Probada, mem: &dyn MemoriaVideo, m: Motor) -> R<String> {
    const VUELTAS: u32 = 600;
    const HUECO: usize = 32;
    let a = motor(gpu, m)?;
    let destino = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let ibs = mem.reservar(Clase::Sistema, VUELTAS as usize * HUECO, 4096)?;
    let mut ultima = None;
    for n in 0..VUELTAS {
        let ordenes = escribir(m, destino.direccion(), MARCA + n);
        for (i, &p) in ordenes.iter().enumerate() {
            poner32(&*ibs, n as usize * HUECO + i * 4, p);
        }
        ultima = Some(a.enviar(ibs.direccion() + (n as usize * HUECO) as u64, ordenes.len() as u32, 0)?);
    }
    if let Some(v) = ultima {
        a.esperar(v, PLAZO_US)?;
    }
    igual("valor del último IB", sacar32(&*destino, 0), MARCA + VUELTAS - 1)?;
    Ok(format!("{VUELTAS} IB en orden, con vuelta del anillo"))
}

/// Sistema → video → sistema, comparado por el procesador en las dos paradas.
fn copias(gpu: &dyn Probada, mem: &dyn MemoriaVideo) -> R<String> {
    const LARGO: usize = 1 << 20;
    let origen = mem.reservar(Clase::Sistema, LARGO, 4096)?;
    let video = mem.reservar(Clase::Video, LARGO, 4096)?;
    let vuelta = mem.reservar(Clase::Sistema, LARGO, 4096)?;
    let ib = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let valor = |i: usize| (i as u32).wrapping_mul(0x9e37_79b1) ^ MARCA;
    for i in 0..LARGO / 4 {
        poner32(&*origen, i * 4, valor(i));
    }
    for (de, a, que) in [(&origen, &video, "en memoria de video"), (&video, &vuelta, "de vuelta en el sistema")] {
        let mut v = Vec::new();
        gpu.copiar(&mut v, de.direccion(), a.direccion(), LARGO as u32);
        correr(gpu, Motor::Copias, &*ib, &completar(Motor::Copias, v), ib.direccion(), 0)?;
        for i in 0..LARGO / 4 {
            let leido = sacar32(&**a, i * 4);
            if leido != valor(i) {
                return Err(Falla::nueva(format!("{que}, byte {:#x}: {leido:#x} en vez de {:#x}", i * 4, valor(i))));
            }
        }
    }
    Ok(format!("{LARGO:#x} bytes de ida y vuelta, iguales"))
}

/// Lo que el procesador escribe en memoria de video lo ve la gráfica, y al revés.
fn coherencia_video(gpu: &dyn Probada, mem: &dyn MemoriaVideo) -> R<String> {
    let ib = mem.reservar(Clase::Video, 4096, 4096)?;
    let destino = mem.reservar(Clase::Video, 4096, 4096)?;
    for n in 0..16 {
        poner32(&*destino, 0, ANTES);
        vaciar_hdp(gpu.regs());
        correr(gpu, Motor::Copias, &*ib, &escribir(Motor::Copias, destino.direccion(), MARCA + n), ib.direccion(), 0)?;
        igual("valor en memoria de video", sacar32(&*destino, 0), MARCA + n)?;
    }
    Ok(String::from("16 órdenes y valores en memoria de video"))
}

/// El fallo de `vmid` en `direccion`, aunque el aparato lo anote un poco tarde.
fn esperar_fallo(gpu: &dyn Probada, vmid: u32, direccion: u64) -> R<FalloMemoria> {
    let mut vistos = Vec::new();
    for _ in 0..200 {
        for f in gpu.tomar_fallos(vmid) {
            if f.direccion == direccion {
                return Ok(f);
            }
            vistos.push(f.texto());
        }
        gpu.regs().pausa_us(1000);
    }
    Err(Falla::nueva(format!("no llegó el fallo del VMID {vmid} en {direccion:#x}; llegaron: [{}]", vistos.join("; "))))
}

/// Un cliente escribe donde se le mapeó, y no donde no.
fn cliente(gpu: &dyn Probada, mem: &dyn MemoriaVideo, m: Motor) -> R<String> {
    motor(gpu, m)?;
    let ib = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let espacio = gpu.espacio_nuevo()?;
    let vmid = espacio.vmid();
    espacio.mapear(CLIENTE_IB, &*ib, false, true)?;
    for clase in [Clase::Sistema, Clase::Video] {
        let datos = mem.reservar(clase, 3 * 4096, 4096)?;
        // En la última página, para comprobar que cada una va a su lugar.
        let lejos = 2 * 4096 + 8;
        poner32(&*datos, lejos, ANTES);
        espacio.mapear(CLIENTE_DATOS, &*datos, true, false)?;
        let r = correr(gpu, m, &*ib, &escribir(m, CLIENTE_DATOS + lejos as u64, MARCA), CLIENTE_IB, vmid)
            .and_then(|()| igual("valor escrito por el cliente", sacar32(&*datos, lejos), MARCA));
        espacio.desmapear(CLIENTE_DATOS, datos.largo() as u64)?;
        r.map_err(|e| Falla::nueva(format!("{clase:?}: {e}")))?;

        // Ya sin mapa, la misma escritura no debe llegar.
        poner32(&*datos, lejos, ANTES);
        vaciar_hdp(gpu.regs());
        correr(gpu, m, &*ib, &escribir(m, CLIENTE_DATOS + lejos as u64, MARCA), CLIENTE_IB, vmid)?;
        invalidar_hdp(gpu.regs());
        igual("memoria ya quitada al cliente", sacar32(&*datos, lejos), ANTES)?;
        esperar_fallo(gpu, vmid, CLIENTE_DATOS + 2 * 4096)?;
    }
    correr(gpu, m, &*ib, &escribir(m, CLIENTE_SIN_MAPA, MARCA), CLIENTE_IB, vmid)?;
    let f = esperar_fallo(gpu, vmid, CLIENTE_SIN_MAPA)?;
    Ok(f.texto())
}

/// Escribir en lo que se mapeó solo para leer falla y no cambia nada.
fn solo_lectura(gpu: &dyn Probada, mem: &dyn MemoriaVideo) -> R<String> {
    let m = Motor::Copias;
    motor(gpu, m)?;
    let ib = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let datos = mem.reservar(Clase::Sistema, 4096, 4096)?;
    poner32(&*datos, 0, ANTES);
    let espacio = gpu.espacio_nuevo()?;
    espacio.mapear(CLIENTE_IB, &*ib, false, true)?;
    espacio.mapear(CLIENTE_DATOS, &*datos, false, false)?;
    correr(gpu, m, &*ib, &escribir(m, CLIENTE_DATOS, MARCA), CLIENTE_IB, espacio.vmid())?;
    igual("memoria de solo lectura", sacar32(&*datos, 0), ANTES)?;
    let f = esperar_fallo(gpu, espacio.vmid(), CLIENTE_DATOS)?;
    if !f.escritura {
        return Err(Falla::nueva(format!("el fallo no dice que fue escritura: {}", f.texto())));
    }
    Ok(f.texto())
}

/// Los VMID se reparten, se agotan con un error y se recuperan.
fn reparto(gpu: &dyn Probada) -> R<String> {
    let mut v: Vec<Box<dyn EspacioGpu>> = Vec::new();
    let error = loop {
        match gpu.espacio_nuevo() {
            Ok(e) if v.iter().any(|o| o.vmid() == e.vmid()) || !(1..16).contains(&e.vmid()) => {
                return Err(Falla::nueva(format!("VMID {} repetido o fuera de 1 a 15", e.vmid())));
            }
            Ok(e) => v.push(e),
            Err(e) => break e,
        }
    };
    let n = v.len();
    drop(v);
    gpu.espacio_nuevo()?;
    if n == 0 {
        return Err(error);
    }
    Ok(format!("{n} espacios y después: {error}"))
}

/// Reinicia el motor gráfico sin nada colgado: gráficos y cómputo tienen que
/// volver, correr un sombreador y conservar el espacio de un cliente que ya estaba.
/// Un reinicio más que tuberías tiene el cómputo: ninguna puede quedar inservible
/// al usarla (E-214).
fn reinicio(gpu: &dyn Probada, mem: &dyn MemoriaVideo, recuperado: &Cell<bool>) -> R<String> {
    const JUNTOS: [Motor; 2] = [Motor::Graficos, Motor::Computo];
    for m in JUNTOS {
        motor(gpu, m)?;
    }
    let ib = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let datos = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let codigo = mem.reservar(Clase::Video, 4096, 4096)?;
    poner32(&*codigo, 0, gpu.terminar());
    vaciar_hdp(gpu.regs());
    let espacio = gpu.espacio_nuevo()?;
    espacio.mapear(CLIENTE_IB, &*ib, false, true)?;
    espacio.mapear(CLIENTE_CODIGO, &*codigo, false, true)?;
    espacio.mapear(CLIENTE_DATOS, &*datos, true, false)?;
    recuperado.set(true);
    let comprobar = || -> R<()> {
        for m in JUNTOS {
            por_ib(gpu, mem, m)?;
            poner32(&*datos, 0, ANTES);
            correr(gpu, m, &*ib, &escribir(m, CLIENTE_DATOS, MARCA), CLIENTE_IB, espacio.vmid())?;
            igual(&format!("{m:?}: valor del cliente después del reinicio"), sacar32(&*datos, 0), MARCA)?;
            // Un anillo puede escribir valores y no poder lanzar hilos (E-216).
            let mut v = Vec::new();
            pm4_despachar(&mut v, CLIENTE_CODIGO);
            correr(gpu, m, &*ib, &completar(m, v), CLIENTE_IB, espacio.vmid())
                .map_err(|e| Falla::nueva(format!("{m:?}: sombreador del cliente después del reinicio: {e}")))?;
        }
        Ok(())
    };
    let mut visto = String::new();
    for n in 1..=super::computo::TUBERIAS + 1 {
        // Cada intento dice cómo quedó, salga bien o mal.
        visto += &format!("; reinicio {n}: {}", gpu.reiniciar());
        if let Err(e) = comprobar() {
            return Err(Falla::nueva(format!("después del reinicio {n}: {e}{visto}")));
        }
    }
    Ok(format!("gráficos y cómputo volvieron de cada reinicio, con el cliente que ya estaba{visto}"))
}

fn interrupciones(gpu: &dyn Probada, mem: &dyn MemoriaVideo) -> R<String> {
    let ib = mem.reservar(Clase::Sistema, 4096, 4096)?;
    let mut s = String::new();
    for m in MOTORES {
        let Some(_) = gpu.anillo(m) else { continue };
        gpu.sucesos().apartar();
        let antes = gpu.propio(m).avisos();
        correr(gpu, m, &*ib, &escribir(m, ib.direccion() + 2048, MARCA), ib.direccion(), 0)?;
        let mut intentos = 0;
        while gpu.propio(m).avisos() == antes {
            if intentos == 200 {
                return Err(Falla::nueva(format!("{m:?} terminó sin avisar. {}", gpu.sucesos().interrupciones.informe())));
            }
            gpu.regs().pausa_us(1000);
            gpu.sucesos().apartar();
            intentos += 1;
        }
        s += &format!("{m:?} avisó; ");
    }
    if s.is_empty() {
        return Err(Falla::nueva("ningún motor en marcha"));
    }
    Ok(s + &format!("{} entradas en total", gpu.sucesos().interrupciones.recibidas()))
}

/// Corre todas las pruebas. Un motor que una deje colgado se recupera antes de
/// la siguiente, para que ninguna falle por otra; `recuperado` queda en
/// verdadero si hubo que hacerlo.
pub fn probar(gpu: &dyn Probada, mem: &dyn MemoriaVideo, recuperado: &Cell<bool>) -> Vec<(String, R<String>)> {
    let mut v: Vec<(String, R<String>)> =
        gpu.etapas().into_iter().map(|(n, r)| (format!("arranque: {n}"), r)).collect();
    let mut poner = |nombre: String, r: R<String>| {
        let mut r = r;
        for m in MOTORES {
            let Some(texto) = gpu.recuperar_si_quedo(m) else { continue };
            recuperado.set(true);
            r = Err(Falla::nueva(match r {
                Ok(t) => format!("{t}; pero un motor quedó colgado. {texto}"),
                Err(e) => format!("{e}\n{texto}"),
            }));
        }
        v.push((nombre, r));
    };
    if let Some(r) = gpu.medidas() {
        poner(String::from("medidas de la SMU"), r);
    }
    for m in MOTORES {
        poner(format!("{m:?}: valor por el anillo"), por_anillo(gpu, mem, m));
        poner(format!("{m:?}: valores por IB"), por_ib(gpu, mem, m));
    }
    poner(String::from("copia de ida y vuelta"), copias(gpu, mem));
    poner(String::from("coherencia de la memoria de video"), coherencia_video(gpu, mem));
    poner(String::from("interrupciones de los motores"), interrupciones(gpu, mem));
    poner(String::from("reparto de espacios"), reparto(gpu));
    for m in MOTORES {
        poner(format!("{m:?}: espacio de un cliente"), cliente(gpu, mem, m));
    }
    poner(String::from("mapa de solo lectura"), solo_lectura(gpu, mem));
    poner(String::from("reinicio del motor gráfico"), reinicio(gpu, mem, recuperado));
    v
}
