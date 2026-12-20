//! Monitor mínimo del depurador: órdenes de una línea por el puerto serie,
//! respuestas en la pantalla y en el serie.
//!
//! Las órdenes (`ejecutar`) también las usa gdb con `monitor …` (`qRcmd`).
//! Sin puerto serie no hay por dónde recibir órdenes (el teclado es de modo
//! usuario): la parada se muestra en pantalla y sigue sola.
//!
//! Por el transporte de modo usuario las órdenes llegan por su anillo y las
//! respuestas salen por él (además de la pantalla); con la máquina en marcha
//! las atiende `en_marcha` desde la llamada del transporte.

use core::fmt::{self, Write};
use core::sync::atomic::Ordering;

use crate::cpu::MarcoInterrupcion;
use crate::cpu::percpu;
use crate::cpu::registros;
use crate::fallos::simbolos;

use super::puntos::{self, TipoHardware};
use super::transporte;
use super::{EscritorCanal, Accion, ESPERA_NS, Plazo, Razon, Salida, esperar_tsc, marco_de, espera_sin_serie, escribir_cpus, Segundos};

/// Largo máximo de una línea de órdenes.
const LARGO_LINEA: usize = 160;
/// Bytes por omisión y máximos de `m`.
const BYTES_POR_OMISION: u64 = 128;
const BYTES_MAXIMOS: u64 = 4096;

const AYUDA: &str = "\
órdenes del monitor (direcciones en hexadecimal o nombre de función, con +desplazamiento):
  r [cpu]                 registros de esta CPU o de otra detenida
  m dir [largo]           memoria del núcleo (por omisión 128 bytes, hasta 4096)
  p [cpu]                 cadena de llamadas
  cpus                    estado de cada CPU
  b                       lista de puntos de parada
  b dir                   punto de software (int3)
  bh dir [x|w|a] [largo]  punto de hardware: ejecución, escritura o acceso; largo 1, 2, 4 u 8
  d n                     quita el punto de software n
  dh n                    quita el punto de hardware DRn
  s                       un paso (una instrucción)
  c                       seguir
  gdb                     seguir esta parada con gdb por el puerto serie
";

/// Atiende una parada con el monitor.
pub(super) fn atender(marco: &mut MarcoInterrupcion, razon: Razon, salida: &mut Salida) -> Accion {
    let _ = informe(salida, marco, razon);
    if !super::canal_presente() {
        let espera = espera_sin_serie();
        let _ = writeln!(salida, "sin puerto serie no se reciben órdenes: la máquina sigue en {}", Segundos(espera));
        esperar_tsc(espera);
        return Accion::SinRespuesta;
    }
    let _ = writeln!(salida, "escriba ? para ver las órdenes");
    let mut primera = true;
    let mut linea = [0u8; LARGO_LINEA];
    loop {
        let _ = write!(salida, "nvdb> ");
        let plazo = if primera { Plazo::nuevo(ESPERA_NS.load(Ordering::Relaxed)) } else { Plazo::sin_limite() };
        let largo = match leer_linea(&mut linea, &plazo) {
            Linea::Lista(largo) => largo,
            Linea::Plazo => {
                let _ = writeln!(salida, "\nnadie escribió en {}: la máquina sigue", Segundos(ESPERA_NS.load(Ordering::Relaxed)));
                return Accion::SinRespuesta;
            }
            Linea::Perdido => return Accion::VolverAlSerie,
        };
        primera = false;
        // La línea ya salió por el serie como eco; en la pantalla se escribe ahora.
        let texto = core::str::from_utf8(&linea[..largo]).unwrap_or("");
        salida.pantalla(texto);
        salida.pantalla("\n");
        super::canal_enviar(b"\r\n");
        if let Some(accion) = ejecutar(texto, marco, salida) {
            return accion;
        }
    }
}

/// Lo que dio `leer_linea`.
enum Linea {
    Lista(usize),
    /// Venció el plazo sin que llegara ningún byte.
    Plazo,
    /// El transporte de modo usuario se perdió en medio de la parada.
    Perdido,
}

/// Lee una línea del canal con eco.
fn leer_linea(linea: &mut [u8; LARGO_LINEA], plazo: &Plazo) -> Linea {
    let mut largo = 0usize;
    let mut recibido = false;
    loop {
        let Some(byte) = super::canal_recibir() else {
            if super::canal_perdido() {
                return Linea::Perdido;
            }
            if !recibido && plazo.vencido() {
                return Linea::Plazo;
            }
            registros::pausa();
            continue;
        };
        recibido = true;
        match byte {
            b'\r' | b'\n' => {
                if largo > 0 || byte == b'\r' {
                    return Linea::Lista(largo);
                }
            }
            0x08 | 0x7F => {
                if largo > 0 {
                    largo -= 1;
                    super::canal_enviar(b"\x08 \x08");
                }
            }
            super::CTRL_C => {
                largo = 0;
                super::canal_enviar(b"^C\r\nnvdb> ");
            }
            0x20..=0x7E if largo < LARGO_LINEA => {
                linea[largo] = byte;
                largo += 1;
                super::canal_enviar(&[byte]);
            }
            _ => {}
        }
    }
}

/// Con la máquina en marcha: atiende las líneas completas que hay en el
/// anillo del transporte (sin eco), con las respuestas por él. Ctrl-C detiene
/// otra CPU; `c`, `s` no tienen parada que seguir; `gdb` cambia el protocolo
/// del transporte.
pub(super) fn en_marcha(marco: &mut MarcoInterrupcion) {
    let anillo = &transporte::ENTRADA;
    let mut salida = EscritorCanal;
    loop {
        if transporte::libre_salida() < 32 * 1024 {
            return;
        }
        let ocupado = anillo.ocupado();
        if ocupado == 0 {
            return;
        }
        if anillo.mirar(0) == Some(super::CTRL_C) {
            anillo.descartar(1);
            let _ = match transporte::pedir_parada_remota() {
                Some(cpu) => writeln!(salida, "^C: se detiene la CPU {cpu}"),
                None => writeln!(salida, "^C sin efecto: no hay otra CPU en línea que corra el transporte"),
            };
            continue;
        }
        let Some(fin) = (0..ocupado).find(|&i| matches!(anillo.mirar(i), Some(b'\r' | b'\n'))) else {
            if ocupado >= LARGO_LINEA {
                anillo.descartar(ocupado);
                let _ = writeln!(salida, "línea demasiado larga: se descartó");
            }
            return;
        };
        let mut linea = [0u8; LARGO_LINEA];
        let mut largo = 0usize;
        for i in 0..fin {
            if let Some(byte @ 0x20..=0x7E) = anillo.mirar(i)
                && largo < LARGO_LINEA
            {
                linea[largo] = byte;
                largo += 1;
            }
        }
        anillo.descartar(fin + 1);
        let texto = core::str::from_utf8(&linea[..largo]).unwrap_or("");
        if texto.trim().is_empty() {
            continue;
        }
        let _ = writeln!(salida, "(la máquina sigue en marcha; registros de la CPU {} dentro de la llamada del transporte)", percpu::indice());
        match ejecutar(texto, marco, &mut salida) {
            Some(Accion::CambiarAGdb) => {
                transporte::cambiar_modo(comun::llamadas::modo_depurador::GDB);
                return;
            }
            Some(_) => {
                let _ = writeln!(salida, "no hay parada que seguir: la máquina ya está en marcha (Ctrl-C detiene una CPU)");
            }
            None => {}
        }
        let _ = write!(salida, "nvdb> ");
    }
}

/// Encabezado de una parada: razón, dónde, registros y cadena de llamadas.
fn informe(w: &mut dyn Write, marco: &MarcoInterrupcion, razon: Razon) -> fmt::Result {
    let yo = percpu::indice();
    write!(w, "\n=== depurador del núcleo: máquina detenida en la CPU {yo} — ")?;
    razon.describir(w)?;
    writeln!(w, " ===")?;
    escribir_registros(w, marco, true)?;
    writeln!(w, "cadena de llamadas:")?;
    crate::fallos::escribir_cadena(w, marco.rip, marco.rsp, marco.rbp, yo)?;
    writeln!(w, "CPU:")?;
    escribir_cpus(w, yo)
}

fn escribir_registros(w: &mut dyn Write, marco: &MarcoInterrupcion, de_esta_cpu: bool) -> fmt::Result {
    write!(w, "rip {:#018x}  ", marco.rip)?;
    if marco.es_usuario() {
        writeln!(w, "(modo usuario)")?;
    } else {
        simbolos::escribir_simbolo(w, marco.rip)?;
        writeln!(w)?;
    }
    let filas: [[(&str, u64); 4]; 4] = [
        [("rax", marco.rax), ("rbx", marco.rbx), ("rcx", marco.rcx), ("rdx", marco.rdx)],
        [("rsi", marco.rsi), ("rdi", marco.rdi), ("rbp", marco.rbp), ("rsp", marco.rsp)],
        [("r8 ", marco.r8), ("r9 ", marco.r9), ("r10", marco.r10), ("r11", marco.r11)],
        [("r12", marco.r12), ("r13", marco.r13), ("r14", marco.r14), ("r15", marco.r15)],
    ];
    for fila in filas.iter() {
        for (nombre, valor) in fila.iter() {
            write!(w, "{nombre} {valor:#018x}  ")?;
        }
        writeln!(w)?;
    }
    write!(w, "rflags {:#x} ", marco.rflags)?;
    crate::fallos::escribir_rflags(w, marco.rflags)?;
    writeln!(w, "  cs {:#x}  ss {:#x}  vector {}  código {:#x}", marco.cs, marco.ss, marco.vector, marco.codigo_error)?;
    if de_esta_cpu {
        let (direcciones, dr7) = puntos::registros_hardware();
        writeln!(
            w,
            "cr0 {:#x}  cr2 {:#x}  cr3 {:#x}  cr4 {:#x}  dr0..3 {:#x} {:#x} {:#x} {:#x}  dr7 {:#x}",
            registros::leer_cr0(),
            registros::leer_cr2(),
            registros::leer_cr3(),
            registros::leer_cr4(),
            direcciones[0],
            direcciones[1],
            direcciones[2],
            direcciones[3],
            dr7
        )?;
    }
    Ok(())
}

/// Dirección: hexadecimal (con o sin `0x`) o nombre de función, con
/// `+desplazamiento` opcional.
pub(super) fn direccion(texto: &str) -> Option<u64> {
    let (base, desplazamiento) = match texto.rsplit_once('+') {
        Some((base, desplazamiento)) => (base, numero(desplazamiento)?),
        None => (texto, 0),
    };
    let base = numero(base).or_else(|| simbolos::direccion_de(base))?;
    base.checked_add(desplazamiento)
}

fn numero(texto: &str) -> Option<u64> {
    let texto = texto.strip_prefix("0x").unwrap_or(texto);
    if texto.is_empty() {
        return None;
    }
    u64::from_str_radix(texto, 16).ok()
}

fn cpu_pedida(argumento: Option<&str>) -> Result<usize, &'static str> {
    match argumento {
        None => Ok(percpu::indice()),
        Some(texto) => texto.parse::<usize>().map_err(|_| "número de CPU no válido"),
    }
}

/// Ejecuta una orden. Devuelve la acción si la orden termina la parada
/// (`c`, `s`, `gdb`); `None` si se sigue en el monitor.
pub(super) fn ejecutar(linea: &str, marco: &mut MarcoInterrupcion, w: &mut dyn Write) -> Option<Accion> {
    let mut partes = linea.split_ascii_whitespace();
    let Some(orden) = partes.next() else {
        return None;
    };
    let argumentos: [Option<&str>; 3] = [partes.next(), partes.next(), partes.next()];
    let resultado = match orden {
        "?" | "ayuda" | "h" => w.write_str(AYUDA),
        "c" => return Some(Accion::Seguir),
        "s" => return Some(Accion::Paso),
        "gdb" => {
            if !super::canal_presente() {
                writeln!(w, "no hay puerto serie para gdb")
            } else if super::nombre_canal() == "el puerto serie" {
                let _ = writeln!(w, "la parada sigue con gdb por el puerto serie (la consola deja de escribir en él)");
                return Some(Accion::CambiarAGdb);
            } else {
                let _ = writeln!(w, "desde ahora el transporte de modo usuario habla el protocolo de gdb");
                return Some(Accion::CambiarAGdb);
            }
        }
        "cpus" => escribir_cpus(w, percpu::indice()),
        "r" => match cpu_pedida(argumentos[0]) {
            Ok(cpu) if cpu == percpu::indice() => escribir_registros(w, marco, true),
            Ok(cpu) => match marco_de(cpu) {
                Some(otro) => escribir_registros(w, otro, false),
                None => writeln!(w, "la CPU {cpu} no está detenida (no llegó a la pausa o no existe)"),
            },
            Err(error) => writeln!(w, "{error}"),
        },
        "p" => match cpu_pedida(argumentos[0]) {
            Ok(cpu) if cpu == percpu::indice() => crate::fallos::escribir_cadena(w, marco.rip, marco.rsp, marco.rbp, cpu),
            Ok(cpu) => match marco_de(cpu) {
                Some(otro) if !otro.es_usuario() => crate::fallos::escribir_cadena(w, otro.rip, otro.rsp, otro.rbp, cpu),
                Some(_) => writeln!(w, "la CPU {cpu} estaba en modo usuario"),
                None => writeln!(w, "la CPU {cpu} no está detenida"),
            },
            Err(error) => writeln!(w, "{error}"),
        },
        "m" => match argumentos[0].and_then(direccion) {
            Some(inicio) => {
                let largo = argumentos[1].and_then(numero).unwrap_or(BYTES_POR_OMISION).clamp(1, BYTES_MAXIMOS);
                volcar(w, inicio, largo)
            }
            None => writeln!(w, "uso: m dir [largo]"),
        },
        "b" => match argumentos[0] {
            None => puntos::listar(w),
            Some(texto) => match direccion(texto) {
                Some(en) => match puntos::poner_software(en) {
                    Ok(i) => {
                        let _ = write!(w, "punto de software {i} en {en:#x} ");
                        let _ = simbolos::escribir_simbolo(w, en);
                        writeln!(w)
                    }
                    Err(error) => writeln!(w, "no se puso: {error}"),
                },
                None => writeln!(w, "dirección o función desconocida: {texto}"),
            },
        },
        "bh" => {
            let tipo = match argumentos[1] {
                None | Some("x") => Some(TipoHardware::Ejecucion),
                Some("w") => Some(TipoHardware::Escritura),
                Some("a") => Some(TipoHardware::Acceso),
                Some(_) => None,
            };
            let largo = match argumentos[2] {
                None => Some(if tipo == Some(TipoHardware::Ejecucion) { 1 } else { 8 }),
                Some(texto) => texto.parse::<u8>().ok(),
            };
            match (argumentos[0].and_then(direccion), tipo, largo) {
                (Some(en), Some(tipo), Some(largo)) => match puntos::poner_hardware(en, tipo, largo) {
                    Ok(ranura) => writeln!(w, "punto de hardware DR{ranura}: {} de {largo} byte(s) en {en:#x} (se arma al seguir)", tipo.nombre()),
                    Err(error) => writeln!(w, "no se puso: {error}"),
                },
                _ => writeln!(w, "uso: bh dir [x|w|a] [1|2|4|8]"),
            }
        }
        "d" => match argumentos[0].and_then(|t| t.parse::<usize>().ok()) {
            Some(i) if puntos::quitar_software(i) => writeln!(w, "punto de software {i} quitado"),
            _ => writeln!(w, "uso: d n (n de la lista de b)"),
        },
        "dh" => match argumentos[0].and_then(|t| t.parse::<usize>().ok()) {
            Some(ranura) if puntos::quitar_hardware(ranura) => writeln!(w, "punto de hardware DR{ranura} quitado (se desarma al seguir)"),
            _ => writeln!(w, "uso: dh n (n de 0 a 3, de la lista de b)"),
        },
        otra => writeln!(w, "orden desconocida: {otra} (? para la lista)"),
    };
    let _ = resultado;
    None
}

/// Vuelca memoria del núcleo en hexadecimal y texto, 16 bytes por línea.
fn volcar(w: &mut dyn Write, inicio: u64, largo: u64) -> fmt::Result {
    let mut desplazamiento = 0u64;
    while desplazamiento < largo {
        let Some(direccion) = inicio.checked_add(desplazamiento) else {
            break;
        };
        let mut bytes = [0u8; 16];
        let cuantos = (largo - desplazamiento).min(16) as usize;
        let leidos = puntos::leer_memoria(direccion, &mut bytes[..cuantos]);
        write!(w, "{direccion:#018x}  ")?;
        for (i, byte) in bytes[..cuantos].iter().enumerate() {
            if i < leidos {
                write!(w, "{byte:02x} ")?;
            } else {
                w.write_str("?? ")?;
            }
        }
        for _ in cuantos..16 {
            w.write_str("   ")?;
        }
        w.write_str(" ")?;
        for &byte in bytes[..leidos].iter() {
            let caracter = if (0x20..0x7F).contains(&byte) { byte as char } else { '.' };
            write!(w, "{caracter}")?;
        }
        writeln!(w)?;
        if leidos < cuantos {
            w.write_str("  (memoria no mapeada o que no es memoria normal desde aquí)\n")?;
            crate::fallos::describir_region(w, direccion.saturating_add(leidos as u64))?;
            writeln!(w)?;
            break;
        }
        desplazamiento += 16;
    }
    Ok(())
}
