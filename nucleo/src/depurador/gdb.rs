//! Depurador remoto: el protocolo serie remoto de gdb (I-017) por COM1.
//!
//! Paquetes `$datos#cs` con suma módulo 256 en dos hexadecimales, acuse `+`
//! o `-`, y Ctrl-C (0x03) para pedir una parada. Cada CPU es un hilo (id =
//! índice + 1). Registros en el orden de gdb para x86-64 sin descripción de
//! objetivo: rax, rbx, rcx, rdx, rsi, rdi, rbp, rsp, r8..r15 (8 bytes), rip
//! (8), eflags, cs, ss, ds, es, fs, gs (4 bytes); lo demás queda «no
//! disponible». `qOffsets` da la dirección de carga del núcleo para que gdb
//! reubique los símbolos del ELF. Solo se escribe el código de este módulo:
//! no se copió nada de gdb ni de otro stub (D-011).
//!
//! El canal es el puerto serie o el transporte de modo usuario
//! (`super::canal_*`). Por el transporte no se esperan acuses (ya entrega sin
//! pérdidas) y, con la máquina en marcha, los paquetes los contesta
//! `en_marcha` desde la llamada del transporte.

use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cpu::MarcoInterrupcion;
use crate::cpu::percpu;
use crate::cpu::registros;

use super::puntos::{self, TipoHardware};
use super::transporte;
use super::{Accion, BASE_NUCLEO, ESPERA_NS, Plazo, Razon, Salida, Segundos, esperar_tsc, espera_sin_serie, marco_de};

/// Largo máximo de un paquete (datos sin `$`, `#` ni suma).
const LARGO_PAQUETE: usize = 4096;
/// Bytes que se leen como mucho con `m` (dos hexadecimales por byte).
const MAXIMO_LECTURA: usize = (LARGO_PAQUETE - 8) / 2;
/// Cuánto se espera el acuse de un paquete enviado.
const ESPERA_ACUSE_NS: u64 = 500_000_000;
/// Registros que se entregan.
const REGISTROS: usize = 24;

/// Descripción mínima del objetivo: solo la arquitectura.
const DESCRIPCION: &str = "<?xml version=\"1.0\"?><!DOCTYPE target SYSTEM \"gdb-target.dtd\"><target><architecture>i386:x86-64</architecture></target>";

/// gdb habló con este núcleo y no se despidió (`D` o `k`): al detenerse se le
/// manda la respuesta de parada sin que la pida.
static CONECTADO: AtomicBool = AtomicBool::new(false);

/// Búferes del protocolo. Solo los usa la CPU que tiene la parada.
struct Buferes {
    entrada: [u8; LARGO_PAQUETE],
    salida: [u8; LARGO_PAQUETE],
}

struct Almacen(UnsafeCell<Buferes>);

// SEGURIDAD: solo la CPU que tiene la parada (`SESION`) entra a `atender`, y
// las demás están en pausa, esperando la parada o corriendo sin tocar esto
// (parada por el transporte); `en_marcha` solo corre sin parada y una parada
// espera a que termine. Nunca hay dos usuarios.
unsafe impl Sync for Almacen {}

static BUFERES: Almacen =
    Almacen(UnsafeCell::new(Buferes { entrada: [0; LARGO_PAQUETE], salida: [0; LARGO_PAQUETE] }));

/// Byte leído de más mientras se esperaba un acuse.
static mut DEVUELTO: Option<u8> = None;

/// Respuesta en construcción.
struct Respuesta<'a> {
    bytes: &'a mut [u8; LARGO_PAQUETE],
    largo: usize,
}

impl Respuesta<'_> {
    fn limpiar(&mut self) {
        self.largo = 0;
    }

    fn byte(&mut self, byte: u8) {
        if self.largo < LARGO_PAQUETE {
            self.bytes[self.largo] = byte;
            self.largo += 1;
        }
    }

    fn texto(&mut self, texto: &str) {
        for &byte in texto.as_bytes() {
            self.byte(byte);
        }
    }

    fn hex_byte(&mut self, byte: u8) {
        const DIGITOS: &[u8; 16] = b"0123456789abcdef";
        self.byte(DIGITOS[usize::from(byte >> 4)]);
        self.byte(DIGITOS[usize::from(byte & 0xF)]);
    }

    /// Valor en bytes little endian, en hexadecimal.
    fn hex_valor(&mut self, valor: u64, bytes: usize) {
        for i in 0..bytes {
            self.hex_byte((valor >> (8 * i)) as u8);
        }
    }

    /// Un registro de `bytes` bytes que no se conoce (`xx` por byte).
    fn no_disponible(&mut self, bytes: usize) {
        for _ in 0..bytes {
            self.texto("xx");
        }
    }

    /// Número en hexadecimal sin ceros a la izquierda.
    fn hex_numero(&mut self, valor: u64) {
        let mut cifras = [0u8; 16];
        let mut n = valor;
        let mut i = 16;
        loop {
            i -= 1;
            cifras[i] = b"0123456789abcdef"[(n & 0xF) as usize];
            n >>= 4;
            if n == 0 {
                break;
            }
        }
        for &cifra in cifras[i..].iter() {
            self.byte(cifra);
        }
    }
}

impl Write for Respuesta<'_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        self.texto(texto);
        Ok(())
    }
}

fn recibir_byte() -> Option<u8> {
    // SEGURIDAD: `DEVUELTO` solo lo toca la CPU que tiene la parada (ver `Almacen`).
    if let Some(byte) = unsafe { (*(&raw mut DEVUELTO)).take() } {
        return Some(byte);
    }
    super::canal_recibir()
}

fn devolver_byte(byte: u8) {
    // SEGURIDAD: como en `recibir_byte`.
    unsafe { *(&raw mut DEVUELTO) = Some(byte) };
}

fn valor_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Lo que llegó por el canal.
enum Recibido {
    Paquete(usize),
    Interrupcion,
    Plazo,
    /// El transporte de modo usuario se perdió en medio de la parada.
    Perdido,
}

/// Espera un paquete válido (acusa `+`; a uno dañado, `-`).
fn recibir_paquete(entrada: &mut [u8; LARGO_PAQUETE], plazo: &Plazo) -> Recibido {
    loop {
        let Some(byte) = recibir_byte() else {
            if super::canal_perdido() {
                return Recibido::Perdido;
            }
            if plazo.vencido() {
                return Recibido::Plazo;
            }
            registros::pausa();
            continue;
        };
        match byte {
            b'$' => {}
            super::CTRL_C => return Recibido::Interrupcion,
            _ => continue,
        }
        let mut largo = 0usize;
        let mut suma: u8 = 0;
        let mut desbordado = false;
        loop {
            let Some(byte) = recibir_byte() else {
                if super::canal_perdido() {
                    return Recibido::Perdido;
                }
                registros::pausa();
                continue;
            };
            if byte == b'#' {
                break;
            }
            suma = suma.wrapping_add(byte);
            if largo < LARGO_PAQUETE {
                entrada[largo] = byte;
                largo += 1;
            } else {
                desbordado = true;
            }
        }
        let mut cifras = [0u8; 2];
        for cifra in cifras.iter_mut() {
            *cifra = loop {
                if let Some(byte) = recibir_byte() {
                    break byte;
                }
                if super::canal_perdido() {
                    return Recibido::Perdido;
                }
                registros::pausa();
            };
        }
        let recibida = match (valor_hex(cifras[0]), valor_hex(cifras[1])) {
            (Some(alto), Some(bajo)) => Some((alto << 4) | bajo),
            _ => None,
        };
        if recibida == Some(suma) && !desbordado {
            super::canal_enviar(b"+");
            return Recibido::Paquete(largo);
        }
        super::canal_enviar(b"-");
    }
}

/// Envía un paquete y espera su acuse (reintenta ante `-`, hasta 3 veces).
fn enviar_paquete(datos: &[u8]) {
    let suma = datos.iter().fold(0u8, |suma, &byte| suma.wrapping_add(byte));
    let mut cola = [b'#', 0, 0];
    cola[1] = b"0123456789abcdef"[usize::from(suma >> 4)];
    cola[2] = b"0123456789abcdef"[usize::from(suma & 0xF)];
    if super::canal_sin_acuses() {
        super::canal_enviar(b"$");
        super::canal_enviar(datos);
        super::canal_enviar(&cola);
        return;
    }
    for _ in 0..3 {
        super::canal_enviar(b"$");
        super::canal_enviar(datos);
        super::canal_enviar(&cola);
        let plazo = Plazo::nuevo(ESPERA_ACUSE_NS);
        loop {
            match recibir_byte() {
                Some(b'+') => return,
                Some(b'-') => break,
                Some(otro) => {
                    devolver_byte(otro);
                    return;
                }
                None if plazo.vencido() => return,
                None => registros::pausa(),
            }
        }
    }
}

/// Respuesta de parada: señal, hilo y qué la provocó.
fn respuesta_de_parada(r: &mut Respuesta<'_>, razon: Razon, yo: usize) {
    r.limpiar();
    r.byte(b'T');
    r.hex_byte(match razon {
        Razon::PedidaPorSerie | Razon::PedidaPorTransporte | Razon::Arranque => 2,
        Razon::EnMarcha => 0,
        Razon::Caida => 11,
        _ => 5,
    });
    match razon {
        Razon::Software(_) => r.texto("swbreak:;"),
        Razon::Hardware(ranura, _) => match puntos::hardware(ranura) {
            Some((TipoHardware::Escritura, direccion, _)) => {
                r.texto("watch:");
                r.hex_numero(direccion);
                r.byte(b';');
            }
            Some((TipoHardware::Acceso, direccion, _)) => {
                r.texto("awatch:");
                r.hex_numero(direccion);
                r.byte(b';');
            }
            _ => r.texto("hwbreak:;"),
        },
        _ => {}
    }
    r.texto("thread:");
    r.hex_numero(yo as u64 + 1);
    r.byte(b';');
}

/// Valor del registro `n` en el orden de gdb y su tamaño en bytes.
fn registro(marco: &MarcoInterrupcion, n: usize) -> Option<(u64, usize)> {
    let valor = match n {
        0 => marco.rax,
        1 => marco.rbx,
        2 => marco.rcx,
        3 => marco.rdx,
        4 => marco.rsi,
        5 => marco.rdi,
        6 => marco.rbp,
        7 => marco.rsp,
        8 => marco.r8,
        9 => marco.r9,
        10 => marco.r10,
        11 => marco.r11,
        12 => marco.r12,
        13 => marco.r13,
        14 => marco.r14,
        15 => marco.r15,
        16 => marco.rip,
        17 => return Some((marco.rflags, 4)),
        18 => return Some((marco.cs, 4)),
        19 => return Some((marco.ss, 4)),
        // ds, es, fs y gs no se usan en modo largo: se muestran en 0.
        20..=23 => return Some((0, 4)),
        _ => return None,
    };
    Some((valor, 8))
}

/// Cambia el `rip` al que vuelve la CPU de la parada. Con la pila sombra del
/// núcleo encendida, el `iretq` de la parada compara el rip del marco con el
/// que guardó el procesador en la pila sombra: `cambiar_rip_de_marco` cambia
/// los dos. Lo hace la misma CPU de la parada, dentro de su excepción (el
/// marco es suyo y su pila sombra está debajo de la de la excepción). En la
/// sesión que sigue a una caída el marco es una copia y la máquina no sigue:
/// solo se cambia la copia.
fn cambiar_rip(s: &mut Sesion<'_>, direccion: u64) {
    if matches!(s.razon, Razon::Caida) {
        s.marco.rip = direccion;
    } else {
        crate::cpu::pila_sombra::cambiar_rip_de_marco(s.marco, direccion);
    }
}

/// Cambia el registro `n` de la CPU de la parada. Los selectores y los bits
/// de RFLAGS que no elige un programa no se cambian; `rip` pasa por
/// `cambiar_rip` (pila sombra).
fn poner_registro(s: &mut Sesion<'_>, n: usize, valor: u64) -> bool {
    if n == 16 {
        cambiar_rip(s, valor);
        return true;
    }
    let marco = &mut *s.marco;
    let destino = match n {
        0 => &mut marco.rax,
        1 => &mut marco.rbx,
        2 => &mut marco.rcx,
        3 => &mut marco.rdx,
        4 => &mut marco.rsi,
        5 => &mut marco.rdi,
        6 => &mut marco.rbp,
        7 => &mut marco.rsp,
        8 => &mut marco.r8,
        9 => &mut marco.r9,
        10 => &mut marco.r10,
        11 => &mut marco.r11,
        12 => &mut marco.r12,
        13 => &mut marco.r13,
        14 => &mut marco.r14,
        15 => &mut marco.r15,
        17 => {
            let cambiables = crate::cpu::interrupciones::BANDERAS_USUARIO;
            marco.rflags = (marco.rflags & !cambiables) | (valor & cambiables);
            return true;
        }
        18..=23 => return true,
        _ => return false,
    };
    *destino = valor;
    true
}

/// Lee un número hexadecimal desde `*i` hasta un separador.
fn leer_numero(datos: &[u8], i: &mut usize) -> Option<u64> {
    let inicio = *i;
    let mut valor: u64 = 0;
    while let Some(cifra) = datos.get(*i).and_then(|&b| valor_hex(b)) {
        valor = valor.checked_mul(16)?.checked_add(u64::from(cifra))?;
        *i += 1;
    }
    (*i > inicio).then_some(valor)
}

/// Lee un valor little endian de `bytes` bytes en hexadecimal.
fn leer_valor(datos: &[u8], i: &mut usize, bytes: usize) -> Option<u64> {
    let mut valor: u64 = 0;
    for k in 0..bytes {
        let alto = valor_hex(*datos.get(*i)?)?;
        let bajo = valor_hex(*datos.get(*i + 1)?)?;
        *i += 2;
        valor |= u64::from((alto << 4) | bajo) << (8 * k);
    }
    Some(valor)
}

fn esperar(datos: &[u8], i: &mut usize, byte: u8) -> Option<()> {
    (datos.get(*i) == Some(&byte)).then(|| *i += 1)
}

/// Hilo de gdb (CPU + 1); 0 y -1 son «cualquiera»: la CPU de la parada.
fn cpu_de_hilo(texto: &[u8], yo: usize) -> Option<usize> {
    if texto == b"0" || texto == b"-1" || texto.is_empty() {
        return Some(yo);
    }
    let mut i = 0;
    let id = leer_numero(texto, &mut i)?;
    let cpu = usize::try_from(id.checked_sub(1)?).ok()?;
    (cpu < percpu::cantidad()).then_some(cpu)
}

/// Escribe texto en hexadecimal dentro de una respuesta.
struct EnHex<'a, 'b>(&'a mut Respuesta<'b>);

impl Write for EnHex<'_, '_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        for &byte in texto.as_bytes() {
            self.0.hex_byte(byte);
        }
        Ok(())
    }
}

/// Escritor de la salida de `monitor …`: la manda en paquetes `O` a medida
/// que se llena.
struct SalidaRemota<'a, 'b> {
    r: &'a mut Respuesta<'b>,
    texto: [u8; 256],
    largo: usize,
}

impl SalidaRemota<'_, '_> {
    fn vaciar(&mut self) {
        if self.largo == 0 {
            return;
        }
        self.r.limpiar();
        self.r.byte(b'O');
        for i in 0..self.largo {
            let byte = self.texto[i];
            self.r.hex_byte(byte);
        }
        enviar_paquete(&self.r.bytes[..self.r.largo]);
        self.largo = 0;
    }
}

impl Write for SalidaRemota<'_, '_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        for &byte in texto.as_bytes() {
            if self.largo == self.texto.len() {
                self.vaciar();
            }
            self.texto[self.largo] = byte;
            self.largo += 1;
        }
        Ok(())
    }
}

/// gdb se despidió o el transporte se conectó o desconectó: la próxima
/// parada no manda la respuesta de parada sin que la pidan.
pub(super) fn olvidar_conexion() {
    CONECTADO.store(false, Ordering::Relaxed);
}

/// Estado de quien contesta: la CPU de la parada con su marco, o la CPU que
/// atiende con la máquina en marcha y su instantánea.
struct Sesion<'m> {
    yo: usize,
    marco: &'m mut MarcoInterrupcion,
    razon: Razon,
    /// CPU cuyos registros pidió gdb (`Hg`).
    cpu_registros: usize,
    /// No hay parada: el marco es una instantánea y no se puede seguir ni
    /// cambiar registros.
    en_marcha: bool,
}

/// Lo que hay que hacer después de contestar un paquete.
enum Fin {
    /// Mandar la respuesta armada.
    Responder,
    /// No se contesta (`k`, `c` con la máquina en marcha).
    Callar,
    /// La parada termina con esta acción (la respuesta ya salió si hacía falta).
    Terminar(Accion),
}

/// Atiende una parada hablando con gdb.
pub(super) fn atender(marco: &mut MarcoInterrupcion, razon: Razon, salida: &mut Salida) -> Accion {
    let yo = percpu::indice();
    {
        let mut pantalla = PantallaDe(salida);
        let _ = write!(pantalla, "\n=== depurador remoto: máquina detenida en la CPU {yo} — ");
        let _ = razon.describir(&mut pantalla);
        let _ = write!(pantalla, " en {:#018x} ", marco.rip);
        let _ = crate::fallos::simbolos::escribir_simbolo(&mut pantalla, marco.rip);
        let _ = pantalla.write_str(" ===\n");
    }
    if !super::canal_presente() {
        let espera = espera_sin_serie();
        salida.pantalla_fmt(format_args!("sin puerto serie gdb no puede conectarse: la máquina sigue en {}\n", Segundos(espera)));
        esperar_tsc(espera);
        return Accion::SinRespuesta;
    }
    salida.pantalla_fmt(format_args!("esperando a gdb por {} (target remote …)\n", super::nombre_canal()));

    // SEGURIDAD: solo la CPU de la parada usa los búferes (ver `Almacen`).
    let buferes = unsafe { &mut *BUFERES.0.get() };
    let entrada = &mut buferes.entrada;
    let mut r = Respuesta { bytes: &mut buferes.salida, largo: 0 };
    let mut sesion = Sesion { yo, marco, razon, cpu_registros: yo, en_marcha: false };

    if CONECTADO.load(Ordering::Relaxed) {
        respuesta_de_parada(&mut r, razon, yo);
        enviar_paquete(&r.bytes[..r.largo]);
    }
    let mut primera = !CONECTADO.load(Ordering::Relaxed);
    loop {
        let plazo = if primera { Plazo::nuevo(ESPERA_NS.load(Ordering::Relaxed)) } else { Plazo::sin_limite() };
        let largo = match recibir_paquete(entrada, &plazo) {
            Recibido::Paquete(largo) => largo,
            Recibido::Interrupcion => {
                respuesta_de_parada(&mut r, razon, yo);
                enviar_paquete(&r.bytes[..r.largo]);
                continue;
            }
            Recibido::Plazo => {
                salida.pantalla_fmt(format_args!("gdb no se conectó en {}: la máquina sigue\n", Segundos(ESPERA_NS.load(Ordering::Relaxed))));
                return Accion::SinRespuesta;
            }
            Recibido::Perdido => return Accion::VolverAlSerie,
        };
        primera = false;
        CONECTADO.store(true, Ordering::Relaxed);
        match responder(&entrada[..largo], &mut r, &mut sesion) {
            Fin::Responder => enviar_paquete(&r.bytes[..r.largo]),
            Fin::Callar => {}
            Fin::Terminar(accion) => return accion,
        }
    }
}

/// Escritor solo para la pantalla de una salida.
struct PantallaDe<'a>(&'a mut Salida);

impl Write for PantallaDe<'_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        self.0.pantalla(texto);
        Ok(())
    }
}

/// Con la máquina en marcha: atiende los paquetes completos que hay en el
/// anillo del transporte, contestando por él. Deja en el anillo un paquete a
/// medias (llega el resto en el próximo intercambio) y no empieza uno si su
/// respuesta podría no caber en la salida.
pub(super) fn en_marcha(marco: &mut MarcoInterrupcion) {
    let yo = percpu::indice();
    // SEGURIDAD: con la máquina en marcha no hay parada (la llamada del
    // transporte miró `SESION` después de marcar `ATENDIENDO`, y una parada
    // que empiece ahora espera a que esta termine): esta CPU es la única que
    // usa los búferes.
    let buferes = unsafe { &mut *BUFERES.0.get() };
    let entrada = &mut buferes.entrada;
    let mut r = Respuesta { bytes: &mut buferes.salida, largo: 0 };
    let mut sesion = Sesion { yo, marco, razon: Razon::EnMarcha, cpu_registros: yo, en_marcha: true };
    let anillo = &transporte::ENTRADA;
    loop {
        if transporte::libre_salida() < 2 * LARGO_PAQUETE + 16 {
            return;
        }
        let Some(primero) = anillo.mirar(0) else {
            return;
        };
        match primero {
            super::CTRL_C => {
                anillo.descartar(1);
                if transporte::pedir_parada_remota().is_none() {
                    // Con una sola CPU no hay quien corra el transporte
                    // mientras ella esté detenida.
                    r.limpiar();
                    r.byte(b'O');
                    let _ = EnHex(&mut r).write_str(
                        "depurador: Ctrl-C sin efecto: no hay otra CPU en línea que corra el transporte mientras esta se detiene\n",
                    );
                    enviar_paquete(&r.bytes[..r.largo]);
                }
                continue;
            }
            b'$' => {}
            _ => {
                // Acuses de gdb y lo que no es un paquete.
                anillo.descartar(1);
                continue;
            }
        }
        // Busca el `#` y las dos cifras de la suma.
        let ocupado = anillo.ocupado();
        let Some(numeral) = (1..ocupado).find(|&i| anillo.mirar(i) == Some(b'#')) else {
            if ocupado >= LARGO_PAQUETE + 4 {
                // Un paquete que no termina nunca: se descarta.
                anillo.descartar(ocupado);
                transporte::enviar(b"-");
            }
            return;
        };
        if numeral + 2 >= ocupado {
            return;
        }
        let largo = numeral - 1;
        let mut suma: u8 = 0;
        let mut desbordado = false;
        for i in 0..largo {
            let byte = anillo.mirar(1 + i).unwrap_or(0);
            suma = suma.wrapping_add(byte);
            if i < LARGO_PAQUETE {
                entrada[i] = byte;
            } else {
                desbordado = true;
            }
        }
        let recibida = match (anillo.mirar(numeral + 1).and_then(valor_hex), anillo.mirar(numeral + 2).and_then(valor_hex)) {
            (Some(alto), Some(bajo)) => Some((alto << 4) | bajo),
            _ => None,
        };
        anillo.descartar(numeral + 3);
        if recibida != Some(suma) || desbordado {
            transporte::enviar(b"-");
            continue;
        }
        transporte::enviar(b"+");
        CONECTADO.store(true, Ordering::Relaxed);
        let largo = largo.min(LARGO_PAQUETE);
        match responder(&entrada[..largo], &mut r, &mut sesion) {
            Fin::Responder => enviar_paquete(&r.bytes[..r.largo]),
            Fin::Callar | Fin::Terminar(_) => {}
        }
    }
}

/// Contesta un paquete. Deja la respuesta en `r`.
fn responder(datos: &[u8], r: &mut Respuesta<'_>, s: &mut Sesion<'_>) -> Fin {
    let yo = s.yo;
    r.limpiar();
    let Some((&orden, resto)) = datos.split_first() else {
        return Fin::Responder;
    };
    match orden {
        b'?' => respuesta_de_parada(r, s.razon, yo),
        b'g' => {
            let origen = if s.cpu_registros == yo { Some(&*s.marco) } else { marco_de(s.cpu_registros) };
            match origen {
                Some(origen) => {
                    for n in 0..REGISTROS {
                        if let Some((valor, bytes)) = registro(origen, n) {
                            if s.en_marcha && s.cpu_registros == yo && !de_instantanea(n) {
                                r.no_disponible(bytes);
                            } else {
                                r.hex_valor(valor, bytes);
                            }
                        }
                    }
                }
                // Con la máquina en marcha las demás CPU siguen corriendo:
                // sus registros no están disponibles.
                None if s.en_marcha || super::parada_parcial() => {
                    for n in 0..REGISTROS {
                        if let Some((_, bytes)) = registro(&*s.marco, n) {
                            r.no_disponible(bytes);
                        }
                    }
                }
                None => r.texto("E01"),
            }
        }
        b'G' => {
            if s.cpu_registros != yo || s.en_marcha {
                r.texto("E01");
            } else {
                let mut i = 0;
                for n in 0..REGISTROS {
                    let Some((_, bytes)) = registro(s.marco, n) else { break };
                    let Some(valor) = leer_valor(resto, &mut i, bytes) else { break };
                    poner_registro(s, n, valor);
                }
                r.texto("OK");
            }
        }
        b'p' => {
            let mut i = 0;
            let origen = if s.cpu_registros == yo { Some(&*s.marco) } else { marco_de(s.cpu_registros) };
            match (leer_numero(resto, &mut i), origen) {
                (Some(n), Some(origen)) => match registro(origen, n as usize) {
                    Some((_, bytes)) if s.en_marcha && s.cpu_registros == yo && !de_instantanea(n as usize) => {
                        r.no_disponible(bytes)
                    }
                    Some((valor, bytes)) => r.hex_valor(valor, bytes),
                    None => r.texto("E01"),
                },
                _ => r.texto("E01"),
            }
        }
        b'P' => {
            let mut i = 0;
            let n = leer_numero(resto, &mut i);
            let correcto = esperar(resto, &mut i, b'=').is_some();
            match (n, correcto, s.cpu_registros == yo && !s.en_marcha) {
                (Some(n), true, true) => {
                    let bytes = registro(s.marco, n as usize).map_or(8, |(_, bytes)| bytes);
                    match leer_valor(resto, &mut i, bytes) {
                        Some(valor) if poner_registro(s, n as usize, valor) => r.texto("OK"),
                        _ => r.texto("E01"),
                    }
                }
                _ => r.texto("E01"),
            }
        }
        b'm' => {
            let mut i = 0;
            let direccion = leer_numero(resto, &mut i);
            let _ = esperar(resto, &mut i, b',');
            let largo = leer_numero(resto, &mut i);
            match (direccion, largo) {
                (Some(direccion), Some(largo)) => {
                    let largo = (largo as usize).min(MAXIMO_LECTURA);
                    let mut trozo = [0u8; 256];
                    let mut hecho = 0usize;
                    while hecho < largo {
                        let cuantos = (largo - hecho).min(trozo.len());
                        let leidos = puntos::leer_memoria(direccion.wrapping_add(hecho as u64), &mut trozo[..cuantos]);
                        for &byte in trozo[..leidos].iter() {
                            r.hex_byte(byte);
                        }
                        hecho += leidos;
                        if leidos < cuantos {
                            break;
                        }
                    }
                    if hecho == 0 && largo > 0 {
                        r.limpiar();
                        r.texto("E14");
                    }
                }
                _ => r.texto("E01"),
            }
        }
        b'M' => {
            let mut i = 0;
            let direccion = leer_numero(resto, &mut i);
            let _ = esperar(resto, &mut i, b',');
            let largo = leer_numero(resto, &mut i);
            let correcto = esperar(resto, &mut i, b':').is_some();
            match (direccion, largo, correcto) {
                (Some(direccion), Some(largo), true) => {
                    let mut escritos = 0u64;
                    let mut bien = true;
                    while escritos < largo {
                        let Some(valor) = leer_valor(resto, &mut i, 1) else {
                            bien = false;
                            break;
                        };
                        if puntos::escribir_memoria(direccion.wrapping_add(escritos), &[valor as u8]) != 1 {
                            bien = false;
                            break;
                        }
                        escritos += 1;
                    }
                    if s.en_marcha && escritos > 0 {
                        // Puede haber sido código: las demás CPU serializan.
                        super::sincronizar_puntos();
                    }
                    r.texto(if bien { "OK" } else { "E14" });
                }
                _ => r.texto("E01"),
            }
        }
        b'c' | b's' if s.en_marcha => {
            // No hay parada que seguir: con `c` gdb espera la próxima parada
            // (un punto o Ctrl-C); una CPU que corre no puede dar un paso.
            if orden == b'c' {
                return Fin::Callar;
            }
            r.texto("E01");
        }
        b'c' | b's' => {
            let mut i = 0;
            if let Some(direccion) = leer_numero(resto, &mut i) {
                cambiar_rip(s, direccion);
            }
            return Fin::Terminar(if orden == b'c' { Accion::Seguir } else { Accion::Paso });
        }
        b'D' => {
            puntos::quitar_todos();
            if s.en_marcha {
                super::sincronizar_puntos();
            }
            CONECTADO.store(false, Ordering::Relaxed);
            enviar_paquete(b"OK");
            return Fin::Terminar(Accion::Seguir);
        }
        b'k' => {
            puntos::quitar_todos();
            if s.en_marcha {
                super::sincronizar_puntos();
            }
            CONECTADO.store(false, Ordering::Relaxed);
            return Fin::Terminar(Accion::Seguir);
        }
        b'H' => {
            if let Some((&tipo, hilo)) = resto.split_first() {
                match cpu_de_hilo(hilo, yo) {
                    Some(cpu) => {
                        if tipo == b'g' {
                            s.cpu_registros = cpu;
                        }
                        r.texto("OK");
                    }
                    None => r.texto("E01"),
                }
            } else {
                r.texto("E01");
            }
        }
        b'T' => match cpu_de_hilo(resto, yo) {
            Some(cpu) if percpu::de(cpu).is_some_and(|d| d.en_linea()) || cpu == yo => r.texto("OK"),
            _ => r.texto("E01"),
        },
        b'Z' | b'z' => {
            punto(r, orden == b'Z', resto);
            if s.en_marcha {
                super::sincronizar_puntos();
            }
        }
        b'q' => consulta(r, resto, s),
        b'v' => {
            if resto == b"Kill" || resto.starts_with(b"Kill;") {
                puntos::quitar_todos();
                if s.en_marcha {
                    super::sincronizar_puntos();
                }
                CONECTADO.store(false, Ordering::Relaxed);
                enviar_paquete(b"OK");
                return Fin::Terminar(Accion::Seguir);
            }
            // vCont y los demás: sin soporte (gdb usa c y s).
        }
        _ => {}
    }
    Fin::Responder
}

/// Registros que trae de verdad la instantánea de la máquina en marcha: rbp,
/// rsp, rip, eflags, cs y ss.
fn de_instantanea(n: usize) -> bool {
    matches!(n, 6 | 7 | 16 | 17 | 18 | 19)
}

/// `Z`/`z`: pone o quita un punto. Tipos 0 software, 1 ejecución, 2
/// escritura, 4 acceso; 3 (solo lectura) no existe en x86.
fn punto(r: &mut Respuesta<'_>, poner: bool, datos: &[u8]) {
    let mut i = 0;
    let tipo = leer_numero(datos, &mut i);
    let _ = esperar(datos, &mut i, b',');
    let direccion = leer_numero(datos, &mut i);
    let _ = esperar(datos, &mut i, b',');
    let largo = leer_numero(datos, &mut i).unwrap_or(1);
    let (Some(tipo), Some(direccion)) = (tipo, direccion) else {
        r.texto("E01");
        return;
    };
    let hardware = match tipo {
        0 => None,
        1 => Some(TipoHardware::Ejecucion),
        2 => Some(TipoHardware::Escritura),
        4 => Some(TipoHardware::Acceso),
        _ => return,
    };
    let bien = match (hardware, poner) {
        (None, true) => puntos::poner_software(direccion).is_ok(),
        (None, false) => puntos::software_en(direccion).is_some_and(puntos::quitar_software)
            || (0..puntos::MAX_SOFTWARE).any(|n| puntos::direccion_software(n) == Some(direccion) && puntos::quitar_software(n)),
        (Some(tipo), true) => {
            let largo = if tipo == TipoHardware::Ejecucion { 1 } else { largo.min(8) as u8 };
            puntos::poner_hardware(direccion, tipo, largo).is_ok()
        }
        (Some(tipo), false) => puntos::quitar_hardware_en(direccion, tipo),
    };
    r.texto(if bien { "OK" } else { "E01" });
}

/// Consultas `q…`.
fn consulta(r: &mut Respuesta<'_>, datos: &[u8], s: &mut Sesion<'_>) {
    let yo = s.yo;
    if datos.starts_with(b"Supported") {
        r.texto("PacketSize=");
        r.hex_numero(LARGO_PAQUETE as u64);
        r.texto(";swbreak+;hwbreak+;qXfer:features:read+");
    } else if datos == b"Attached" {
        r.texto("1");
    } else if datos == b"C" {
        r.texto("QC");
        r.hex_numero(yo as u64 + 1);
    } else if datos == b"fThreadInfo" {
        r.byte(b'm');
        let mut primera = true;
        for cpu in 0..percpu::cantidad() {
            if cpu != yo && !percpu::de(cpu).is_some_and(|d| d.en_linea()) {
                continue;
            }
            if !primera {
                r.byte(b',');
            }
            primera = false;
            r.hex_numero(cpu as u64 + 1);
        }
    } else if datos == b"sThreadInfo" {
        r.byte(b'l');
    } else if let Some(hilo) = datos.strip_prefix(b"ThreadExtraInfo,") {
        if let Some(cpu) = cpu_de_hilo(hilo, yo) {
            let estado = if cpu == yo && s.en_marcha {
                "(atiende el transporte; registros de este momento)"
            } else if cpu == yo {
                "(con la parada)"
            } else if s.en_marcha || super::parada_parcial() {
                "(corriendo)"
            } else if crate::cpu::ipi::esta_en_pausa(cpu) {
                "(en pausa)"
            } else {
                "(sin pausa)"
            };
            let _ = write!(EnHex(r), "CPU {cpu} {estado}");
        } else {
            r.texto("E01");
        }
    } else if datos == b"Offsets" {
        let base = BASE_NUCLEO.load(Ordering::Relaxed);
        r.texto("Text=");
        r.hex_numero(base);
        r.texto(";Data=");
        r.hex_numero(base);
        r.texto(";Bss=");
        r.hex_numero(base);
    } else if datos.starts_with(b"Symbol") {
        r.texto("OK");
    } else if let Some(resto) = datos.strip_prefix(b"Xfer:features:read:target.xml:") {
        let mut i = 0;
        let desplazamiento = leer_numero(resto, &mut i).unwrap_or(0) as usize;
        let _ = esperar(resto, &mut i, b',');
        let largo = leer_numero(resto, &mut i).unwrap_or(0) as usize;
        let total = DESCRIPCION.len();
        let desde = desplazamiento.min(total);
        let hasta = desde.saturating_add(largo.min(LARGO_PAQUETE - 2)).min(total);
        r.byte(if hasta >= total { b'l' } else { b'm' });
        r.texto(&DESCRIPCION[desde..hasta]);
    } else if let Some(hex) = datos.strip_prefix(b"Rcmd,") {
        // `monitor …` de gdb: las órdenes del monitor.
        let mut orden = [0u8; 160];
        let mut largo = 0usize;
        let mut i = 0;
        while largo < orden.len() {
            let Some(valor) = leer_valor(hex, &mut i, 1) else { break };
            orden[largo] = valor as u8;
            largo += 1;
        }
        let texto = core::str::from_utf8(&orden[..largo]).unwrap_or("");
        let mut salida = SalidaRemota { r: &mut *r, texto: [0; 256], largo: 0 };
        if super::monitor::ejecutar(texto, s.marco, &mut salida).is_some() {
            let _ = salida.write_str("c, s y gdb se piden con las órdenes de gdb (continue, stepi)\n");
        }
        salida.vaciar();
        r.limpiar();
        r.texto("OK");
    }
}
