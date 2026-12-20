//! Protocolo de la depuración por red: un flujo de bytes sin pérdidas, en
//! orden, sobre datagramas UDP (I-030).
//!
//! Lo comparten el programa `depuracion-red` (dentro de Nuvarok, `no_std`) y
//! la herramienta `puente-depuracion` (en Arch, con `std`): este archivo solo
//! usa `core` y `alloc`, y la herramienta lo incluye tal cual. Cambiar un
//! número o un campo rompe a los dos lados a la vez; por eso la cabecera
//! lleva una versión.
//!
//! # Datagrama
//! Cabecera de `CABECERA` (24) bytes, en orden de red (big endian):
//!
//! | Bytes | Campo | Qué es |
//! |---|---|---|
//! | 0..4 | `MAGIA` | `NVDR` |
//! | 4 | versión | `VERSION` |
//! | 5 | tipo | `tipo::*` |
//! | 6..8 | reservado | 0 |
//! | 8..12 | sesión | la elige el puente en `HOLA`; los demás datagramas la repiten |
//! | 12..16 | secuencia | número del paquete de datos (`DATOS`); 0 en los demás |
//! | 16..20 | acuse | el próximo número que espera quien envía (acuse acumulado) |
//! | 20..22 | largo | bytes de carga |
//! | 22..24 | reservado | 0 |
//!
//! y después la carga (a lo más `MAX_CARGA` bytes).
//!
//! # Sesión
//! El puente manda `HOLA` con una sesión nueva hasta recibir `HOLA_OK` con la
//! misma. El programa acepta un `HOLA` de cualquiera: desde entonces habla
//! solo con esa dirección y esa sesión, con las secuencias en 0 (un `HOLA`
//! nuevo reemplaza al anterior: el último que se conecta gana). `ADIOS`
//! termina la sesión.
//!
//! # Entrega sin pérdidas
//! Cada lado numera sus paquetes de datos desde 0 (`Extremo`). Hay a lo más
//! `VENTANA` paquetes sin acuse; el receptor acepta solo el que espera, en
//! orden, y contesta con su acuse acumulado (en un `ACUSE` o dentro de sus
//! propios `DATOS`). Si el más viejo sin acuse no se confirma en
//! `REENVIO_NS`, se reenvían todos los que no tienen acuse (vuelta atrás N),
//! con la espera duplicándose hasta `REENVIO_MAXIMO_NS`. Tras `MAX_REENVIOS`
//! vueltas sin ningún avance, la sesión se da por perdida.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Puerto UDP en que escucha `depuracion-red` (0x4E56, «NV»).
pub const PUERTO: u16 = 20054;
/// Primeros bytes de todo datagrama.
pub const MAGIA: [u8; 4] = *b"NVDR";
/// Versión del protocolo.
pub const VERSION: u8 = 1;
/// Bytes de la cabecera.
pub const CABECERA: usize = 24;
/// Bytes de carga por datagrama (cabe sin fragmentar en cualquier MTU de 576
/// en adelante con IPv4 y UDP: 20 + 8 + 24 + 512 = 564).
pub const MAX_CARGA: usize = 512;
/// Paquetes de datos sin acuse como máximo.
pub const VENTANA: usize = 32;
/// Espera antes del primer reenvío.
pub const REENVIO_NS: u64 = 200_000_000;
/// Espera más larga entre reenvíos.
pub const REENVIO_MAXIMO_NS: u64 = 2_000_000_000;
/// Vueltas de reenvío sin avance antes de dar la sesión por perdida.
pub const MAX_REENVIOS: u32 = 20;

/// Tipos de datagrama.
pub mod tipo {
    /// Del puente: empieza una sesión.
    pub const HOLA: u8 = 1;
    /// Del programa: aceptó la sesión.
    pub const HOLA_OK: u8 = 2;
    /// Datos del flujo, con secuencia y acuse.
    pub const DATOS: u8 = 3;
    /// Solo acuse.
    pub const ACUSE: u8 = 4;
    /// Termina la sesión.
    pub const ADIOS: u8 = 5;
}

/// Cabecera de un datagrama.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cabecera {
    pub tipo: u8,
    pub sesion: u32,
    pub secuencia: u32,
    pub acuse: u32,
}

/// Por qué no se entendió un datagrama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorFormato {
    /// Más corto que la cabecera.
    Corto,
    /// No empieza con `MAGIA`.
    Magia,
    /// Otra versión del protocolo.
    Version(u8),
    /// El largo no coincide con lo que llegó, o pasa de `MAX_CARGA`.
    Largo,
    /// Un tipo que no existe.
    Tipo(u8),
}

impl ErrorFormato {
    pub fn texto(&self) -> &'static str {
        match self {
            ErrorFormato::Corto => "datagrama más corto que la cabecera",
            ErrorFormato::Magia => "no empieza con NVDR",
            ErrorFormato::Version(_) => "otra versión del protocolo",
            ErrorFormato::Largo => "largo de carga que no coincide",
            ErrorFormato::Tipo(_) => "tipo desconocido",
        }
    }
}

/// Arma un datagrama.
pub fn armar(cabecera: &Cabecera, carga: &[u8]) -> Vec<u8> {
    let largo = carga.len().min(MAX_CARGA);
    let mut d = Vec::with_capacity(CABECERA + largo);
    d.extend_from_slice(&MAGIA);
    d.push(VERSION);
    d.push(cabecera.tipo);
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&cabecera.sesion.to_be_bytes());
    d.extend_from_slice(&cabecera.secuencia.to_be_bytes());
    d.extend_from_slice(&cabecera.acuse.to_be_bytes());
    d.extend_from_slice(&(largo as u16).to_be_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&carga[..largo]);
    d
}

fn u32_en(d: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

/// Lee un datagrama: su cabecera y su carga.
pub fn leer(d: &[u8]) -> Result<(Cabecera, &[u8]), ErrorFormato> {
    if d.len() < CABECERA {
        return Err(ErrorFormato::Corto);
    }
    if d[0..4] != MAGIA {
        return Err(ErrorFormato::Magia);
    }
    if d[4] != VERSION {
        return Err(ErrorFormato::Version(d[4]));
    }
    let tipo = d[5];
    if !(tipo::HOLA..=tipo::ADIOS).contains(&tipo) {
        return Err(ErrorFormato::Tipo(tipo));
    }
    let largo = usize::from(u16::from_be_bytes([d[20], d[21]]));
    if largo > MAX_CARGA || d.len() != CABECERA + largo {
        return Err(ErrorFormato::Largo);
    }
    let cabecera = Cabecera { tipo, sesion: u32_en(d, 8), secuencia: u32_en(d, 12), acuse: u32_en(d, 16) };
    Ok((cabecera, &d[CABECERA..]))
}

/// `a` va antes que `b` en el espacio de secuencias (con vuelta).
fn antes(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

/// Contadores de un extremo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cuentas {
    pub paquetes_enviados: u64,
    pub paquetes_reenviados: u64,
    pub paquetes_recibidos: u64,
    /// Fuera de orden o repetidos: se descartan y se vuelve a acusar.
    pub paquetes_descartados: u64,
    pub bytes_enviados: u64,
    pub bytes_recibidos: u64,
}

/// Un lado del flujo: lo que falta enviar, lo enviado sin acuse y lo que se
/// espera recibir. No sabe de sockets ni de relojes: quien lo usa le da la
/// hora (`ahora_ns`, monotónica) y manda los datagramas que le devuelve.
#[derive(Debug)]
pub struct Extremo {
    sesion: u32,
    /// Bytes que esperan lugar en la ventana.
    pendiente: VecDeque<u8>,
    /// Paquetes enviados sin acuse, en orden, con su secuencia.
    sin_acuse: VecDeque<(u32, Vec<u8>)>,
    /// Secuencia del próximo paquete nuevo.
    siguiente: u32,
    /// Próxima secuencia que se espera del otro lado.
    esperado: u32,
    /// Hay que mandar un acuse (llegó algo).
    acusar: bool,
    /// Cuándo vence la espera del más viejo sin acuse.
    vence_ns: u64,
    /// Espera actual entre reenvíos.
    espera_ns: u64,
    /// Vueltas de reenvío seguidas sin avance.
    reenvios: u32,
    cuentas: Cuentas,
}

impl Extremo {
    pub fn nuevo(sesion: u32) -> Extremo {
        Extremo {
            sesion,
            pendiente: VecDeque::new(),
            sin_acuse: VecDeque::new(),
            siguiente: 0,
            esperado: 0,
            acusar: false,
            vence_ns: 0,
            espera_ns: REENVIO_NS,
            reenvios: 0,
            cuentas: Cuentas::default(),
        }
    }

    pub fn sesion(&self) -> u32 {
        self.sesion
    }

    pub fn cuentas(&self) -> Cuentas {
        self.cuentas
    }

    /// Bytes que esperan salir o que salieron sin acuse.
    pub fn en_vuelo(&self) -> usize {
        self.pendiente.len() + self.sin_acuse.iter().map(|(_, p)| p.len()).sum::<usize>()
    }

    /// Tras `MAX_REENVIOS` vueltas sin avance: el otro lado no está.
    pub fn agotado(&self) -> bool {
        self.reenvios >= MAX_REENVIOS
    }

    /// Agrega bytes al flujo de salida.
    pub fn encolar(&mut self, bytes: &[u8]) {
        self.pendiente.extend(bytes.iter().copied());
    }

    /// Cabecera de un datagrama propio de la sesión.
    pub fn cabecera(&self, tipo: u8, secuencia: u32) -> Cabecera {
        Cabecera { tipo, sesion: self.sesion, secuencia, acuse: self.esperado }
    }

    /// Procesa un `DATOS` o `ACUSE` de la sesión y agrega a `entregar` los
    /// bytes nuevos, en orden. Lo de otra sesión se ignora.
    pub fn recibir(&mut self, cabecera: &Cabecera, carga: &[u8], ahora_ns: u64, entregar: &mut Vec<u8>) {
        if cabecera.sesion != self.sesion {
            return;
        }
        // Acuse acumulado: todo lo anterior a `acuse` llegó.
        let mut avanzo = false;
        while let Some((secuencia, _)) = self.sin_acuse.front() {
            if antes(*secuencia, cabecera.acuse) {
                self.sin_acuse.pop_front();
                avanzo = true;
            } else {
                break;
            }
        }
        if avanzo {
            self.reenvios = 0;
            self.espera_ns = REENVIO_NS;
            self.vence_ns = ahora_ns.saturating_add(self.espera_ns);
        }
        if cabecera.tipo != tipo::DATOS {
            return;
        }
        self.acusar = true;
        if cabecera.secuencia == self.esperado {
            self.esperado = self.esperado.wrapping_add(1);
            entregar.extend_from_slice(carga);
            self.cuentas.paquetes_recibidos += 1;
            self.cuentas.bytes_recibidos += carga.len() as u64;
        } else {
            self.cuentas.paquetes_descartados += 1;
        }
    }

    /// Los datagramas que hay que mandar ahora: paquetes nuevos que caben en
    /// la ventana, reenvíos vencidos y un acuse si hace falta.
    pub fn salientes(&mut self, ahora_ns: u64, mut enviar: impl FnMut(Vec<u8>)) {
        // Reenvío: venció la espera del más viejo.
        if !self.sin_acuse.is_empty() && ahora_ns >= self.vence_ns {
            for (secuencia, carga) in self.sin_acuse.iter() {
                enviar(armar(&self.cabecera(tipo::DATOS, *secuencia), carga));
                self.cuentas.paquetes_reenviados += 1;
            }
            self.acusar = false;
            self.reenvios += 1;
            self.espera_ns = (self.espera_ns * 2).min(REENVIO_MAXIMO_NS);
            self.vence_ns = ahora_ns.saturating_add(self.espera_ns);
        }
        // Paquetes nuevos.
        while !self.pendiente.is_empty() && self.sin_acuse.len() < VENTANA {
            let cuantos = self.pendiente.len().min(MAX_CARGA);
            let carga: Vec<u8> = self.pendiente.drain(..cuantos).collect();
            let secuencia = self.siguiente;
            self.siguiente = self.siguiente.wrapping_add(1);
            enviar(armar(&self.cabecera(tipo::DATOS, secuencia), &carga));
            self.cuentas.paquetes_enviados += 1;
            self.cuentas.bytes_enviados += carga.len() as u64;
            if self.sin_acuse.is_empty() {
                self.vence_ns = ahora_ns.saturating_add(self.espera_ns);
            }
            self.sin_acuse.push_back((secuencia, carga));
            self.acusar = false;
        }
        if self.acusar {
            enviar(armar(&self.cabecera(tipo::ACUSE, 0), &[]));
            self.acusar = false;
        }
    }

    /// Cuándo hay que volver a llamar a `salientes` aunque no llegue nada.
    pub fn proximo_ns(&self) -> Option<u64> {
        (!self.sin_acuse.is_empty()).then_some(self.vence_ns)
    }
}
