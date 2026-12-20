//! Los programas de código de máquina que se cargan en los procesos hijos.

use core::mem::offset_of;

use biblioteca as nv;
use nv::interfaz::{Llamada, OperacionMemoria, PLAZO_INFINITO};

use crate::ensamblador::{Codigo, Reg};
use crate::hijos::Pagina;

/// Sale al instante con un código.
pub fn salir(codigo: i64) -> Codigo {
    let mut c = Codigo::nuevo();
    c.salir(codigo);
    c
}

/// Gira para siempre.
pub fn bucle() -> Codigo {
    let mut c = Codigo::nuevo();
    c.bucle();
    c
}

/// Accede a la dirección nula y, si lo resuelven, sale con 0.
pub fn acceso_nulo() -> Codigo {
    let mut c = Codigo::nuevo();
    c.leer_direccion_nula();
    c.salir(0);
    c
}

/// División entre cero y luego acceso nulo; si el padre resuelve cada una
/// saltando la instrucción, el hijo sale con 0.
pub struct Excepciones {
    pub codigo: Codigo,
    /// Desplazamiento de la instrucción siguiente a la división.
    pub tras_division: u64,
    /// Desplazamiento de la instrucción siguiente al acceso nulo.
    pub tras_acceso: u64,
}

pub fn excepciones() -> Excepciones {
    let mut c = Codigo::nuevo();
    c.dividir_entre_cero();
    let tras_division = c.posicion();
    c.leer_direccion_nula();
    let tras_acceso = c.posicion();
    c.salir(0);
    Excepciones {
        codigo: c,
        tras_division,
        tras_acceso,
    }
}

fn dir(pagina: u64, desplazamiento: usize) -> u64 {
    pagina + desplazamiento as u64
}

/// Espera la orden del padre en un futex compartido, escribe en la copia al
/// escribir, contesta y despierta al padre.
pub fn futex_hijo(pagina: u64, cow: u64) -> Codigo {
    let orden = dir(pagina, offset_of!(Pagina, orden));
    let respuesta = dir(pagina, offset_of!(Pagina, respuesta));
    let listo = dir(pagina, offset_of!(Pagina, listo));
    let mut c = Codigo::nuevo();
    c.llamar(Llamada::FutexCompartido, [orden]);
    c.llamar(Llamada::FutexCompartido, [listo]);
    c.llamar(Llamada::FutexEsperar, [orden, 0, PLAZO_INFINITO as u64, 0]);
    c.guardar_byte(cow, 0x55);
    c.guardar_dword(respuesta, 0x00C0_FFEE);
    c.guardar_dword(listo, 1);
    c.llamar(Llamada::FutexDespertar, [listo, 1, 0]);
    c.salir(0);
    c
}

/// Suma 1 al dato 0 de la página compartida, lo deja en el dato 1 y escribe
/// en la copia al escribir.
pub fn memoria_hijo(pagina: u64, cow: u64) -> Codigo {
    let dato = offset_of!(Pagina, dato);
    let mut c = Codigo::nuevo();
    c.mov_imm(Reg::R11, dir(pagina, dato));
    c.mov_reg_mem(Reg::Rax, Reg::R11, 0);
    c.mov_imm(Reg::Rbx, 1);
    c.add_rr(Reg::Rax, Reg::Rbx);
    c.guardar_rax(dir(pagina, dato + 8));
    c.guardar_byte(cow, 0x55);
    c.salir(0);
    c
}

/// Disposición de la página de datos de `preparar_hibernacion`.
pub mod hibernacion_hijo {
    /// La manija del recurso de hibernación en el hijo (u64).
    pub const RECURSO: u64 = 0;
    /// `PeticionHibernacion` (24 bytes).
    pub const PETICION: u64 = 8;
    /// `InfoHibernacion` que deja el núcleo (56 bytes).
    pub const INFO: u64 = 64;
    /// El arreglo de manijas de procesos que no se congelan (u32 cada una).
    pub const PROCESOS: u64 = 128;
}

/// Llama `HibernacionPreparar` con el recurso y la petición de la página de
/// datos en `datos` (ver `hibernacion_hijo`) y sale con su resultado, sin
/// terminar la imagen: el núcleo debe cancelarla sola al morir el proceso.
pub fn preparar_hibernacion(datos: u64) -> Codigo {
    let mut c = Codigo::nuevo();
    c.mov_imm(Reg::R11, datos + hibernacion_hijo::RECURSO);
    c.mov_reg_mem(Reg::Rdi, Reg::R11, 0);
    c.mov_imm(Reg::Rsi, datos + hibernacion_hijo::PETICION);
    c.mov_imm(Reg::Rdx, datos + hibernacion_hijo::INFO);
    c.mov_imm(Reg::Rax, Llamada::HibernacionPreparar.numero());
    c.syscall();
    c.salir_con_rax();
    c
}

/// Crea un objeto de memoria de `bytes` y lo confirma; sale con el resultado
/// de la confirmación (0 o menos el código del error).
pub fn confirmar_memoria(bytes: u64) -> Codigo {
    let mut c = Codigo::nuevo();
    c.llamar(Llamada::MemoriaCrear, [bytes, 0]);
    c.mov_rr(Reg::Rdi, Reg::Rax);
    c.mov_imm(Reg::Rsi, OperacionMemoria::Confirmar as u32 as u64);
    c.mov_imm(Reg::Rdx, 0);
    c.mov_imm(Reg::R10, bytes);
    c.mov_imm(Reg::Rax, Llamada::MemoriaOperar as u64);
    c.syscall();
    c.salir_con_rax();
    c
}

/// El hilo anfitrión de un huésped: en cada una de `rondas` rondas espera la
/// orden del padre, entra al huésped con el estado de la página compartida,
/// guarda lo que devolvió y avisa.
pub fn anfitrion_huesped(pagina: u64, rondas: usize) -> Codigo {
    let ir = offset_of!(Pagina, ir);
    let hecho = offset_of!(Pagina, hecho);
    let salida = offset_of!(Pagina, salida);
    let estado = dir(pagina, offset_of!(Pagina, estado));
    let mut c = Codigo::nuevo();
    for i in 0..rondas {
        c.llamar(Llamada::FutexCompartido, [dir(pagina, ir + 4 * i)]);
        c.llamar(Llamada::FutexCompartido, [dir(pagina, hecho + 4 * i)]);
    }
    for i in 0..rondas {
        let palabra_ir = dir(pagina, ir + 4 * i);
        let palabra_hecho = dir(pagina, hecho + 4 * i);
        c.llamar(Llamada::FutexEsperar, [palabra_ir, 0, PLAZO_INFINITO as u64, 0]);
        c.llamar(Llamada::HuespedEntrar, [estado, 0]);
        c.guardar_rax(dir(pagina, salida + 8 * i));
        c.guardar_dword(palabra_hecho, 1);
        c.llamar(Llamada::FutexDespertar, [palabra_hecho, 1, 0]);
    }
    c.salir(0);
    c
}

/// Programa del huésped y los desplazamientos de sus trozos.
pub struct Huesped {
    pub codigo: Codigo,
    /// Trozo con `syscall`: deja `rax = 0x1234 + 0x5678`.
    pub inicio_llamada: u64,
    pub fin_llamada: u64,
    pub inicio_ud2: u64,
    pub inicio_acceso: u64,
    pub inicio_bucle: u64,
}

pub fn huesped() -> Huesped {
    let mut c = Codigo::nuevo();
    let inicio_llamada = c.posicion();
    c.mov_imm(Reg::Rax, 0x1234);
    c.mov_imm(Reg::Rbx, 0x5678);
    c.add_rr(Reg::Rax, Reg::Rbx);
    c.syscall();
    let fin_llamada = c.posicion();
    c.bucle();
    c.rellenar_hasta(0x100);
    let inicio_ud2 = c.posicion();
    c.ud2();
    c.rellenar_hasta(0x200);
    let inicio_acceso = c.posicion();
    c.leer_direccion_nula();
    c.rellenar_hasta(0x300);
    let inicio_bucle = c.posicion();
    c.bucle();
    Huesped {
        codigo: c,
        inicio_llamada,
        fin_llamada,
        inicio_ud2,
        inicio_acceso,
        inicio_bucle,
    }
}
