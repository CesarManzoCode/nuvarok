//! Protocolo de la depuración por red: un flujo de bytes sin pérdidas, en
//! orden y autenticado, sobre datagramas UDP (I-030).
//!
//! Lo comparten el programa `depuracion-red` (dentro de Nuvarok, `no_std`) y
//! la herramienta `puente-depuracion` (en Arch, con `std`): este archivo y
//! `autenticacion.rs` solo usan `core` y `alloc`, y la herramienta los
//! incluye tal cual. Cambiar un número o un campo rompe a los dos lados a la
//! vez; por eso la cabecera lleva una versión.
//!
//! # Solo con la clave del usuario
//! El programa solo atiende la red si el usuario arrancó el núcleo con la
//! opción `depuracion_red=<clave>`; el puente recibe la misma clave
//! (`--clave`). Todo datagrama lleva al final una etiqueta HMAC-SHA-256
//! (`ETIQUETA` bytes) de la cabecera y la carga; uno cuya etiqueta no
//! verifica se descarta sin mirar nada más. Sin la clave nadie puede abrir
//! una sesión, mandar bytes al depurador ni cortar la sesión de otro.
//!
//! # Datagrama
//! Cabecera de `CABECERA` (32) bytes, en orden de red (big endian):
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
//! | 24..32 | contador | número de datagrama de quien envía, contra repeticiones |
//!
//! después la carga (a lo más `MAX_CARGA` bytes) y la etiqueta.
//!
//! # Sesión
//! 1. El puente manda `HOLA` con una sesión nueva y `NONCE` bytes al azar
//!    (Nc) de carga, autenticado con la clave, hasta recibir `HOLA_OK`.
//! 2. El programa contesta `HOLA_OK` con carga Nc ‖ Ns (Ns: sus propios
//!    `NONCE` bytes al azar), autenticado con la clave. El puente lo acepta
//!    solo si trae su Nc.
//! 3. Los dos derivan las claves de la sesión (`claves_de_sesion`): una por
//!    sentido, de la clave, la sesión, Nc y Ns. Desde entonces `DATOS`,
//!    `ACUSE` y `ADIOS` se autentican con la clave de su sentido y llevan un
//!    contador que empieza en 1 y nunca se repite; el que recibe acepta cada
//!    contador una sola vez (`VentanaRepeticion`). Como Ns es nuevo en cada
//!    sesión, ningún datagrama grabado de otra sesión verifica; como cada
//!    sentido tiene su clave, un datagrama devuelto a quien lo mandó tampoco.
//! 4. El programa sigue con la sesión anterior hasta que la nueva le llega
//!    confirmada: el primer `DATOS` o `ACUSE` válido de la nueva (el puente
//!    manda un `ACUSE` apenas recibe `HOLA_OK`). Un `HOLA` repetido por un
//!    tercero solo le cuesta al programa contestar otro `HOLA_OK`.
//!
//! # Entrega sin pérdidas
//! Cada lado numera sus paquetes de datos desde 0 (`Extremo`). Hay a lo más
//! `VENTANA` paquetes sin acuse; el receptor guarda los que llegan adelantados
//! dentro de la ventana, entrega en orden y contesta con su acuse acumulado
//! (en un `ACUSE` o dentro de sus propios `DATOS`). Si el más viejo sin acuse
//! no se confirma en `REENVIO_NS`, se reenvía solo ese, con un contador
//! nuevo, con la espera duplicándose hasta `REENVIO_MAXIMO_NS`. Reenviar toda
//! la ventana y tirar los adelantados dejaba que una pérdida que cae siempre
//! en la misma posición del lote se llevara el mismo paquete en cada vuelta. Tras `MAX_REENVIOS` vueltas sin ningún avance, la
//! sesión se da por perdida.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::autenticacion::{Hmac, RESUMEN, VentanaRepeticion, iguales};

/// Puerto UDP en que escucha `depuracion-red` (0x4E56, «NV»).
pub const PUERTO: u16 = 20054;
/// Primeros bytes de todo datagrama.
pub const MAGIA: [u8; 4] = *b"NVDR";
/// Versión del protocolo (la 2 agrega el contador y la etiqueta).
pub const VERSION: u8 = 2;
/// Bytes de la cabecera.
pub const CABECERA: usize = 32;
/// Bytes de la etiqueta HMAC-SHA-256 al final de cada datagrama.
pub const ETIQUETA: usize = RESUMEN;
/// Bytes de cada número al azar del saludo (Nc y Ns).
pub const NONCE: usize = 16;
/// Bytes de carga por datagrama (cabe sin fragmentar en cualquier MTU de 576
/// en adelante con IPv4 y UDP: 20 + 8 + 32 + 480 + 32 = 572).
pub const MAX_CARGA: usize = 480;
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
    /// Del puente: pide una sesión (carga: Nc). Con la clave.
    pub const HOLA: u8 = 1;
    /// Del programa: aceptó la sesión (carga: Nc ‖ Ns). Con la clave.
    pub const HOLA_OK: u8 = 2;
    /// Datos del flujo, con secuencia y acuse. Con la clave de la sesión.
    pub const DATOS: u8 = 3;
    /// Solo acuse. Con la clave de la sesión.
    pub const ACUSE: u8 = 4;
    /// Termina la sesión. Con la clave de la sesión.
    pub const ADIOS: u8 = 5;
}

/// Cabecera de un datagrama.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cabecera {
    pub tipo: u8,
    pub sesion: u32,
    pub secuencia: u32,
    pub acuse: u32,
    pub contador: u64,
}

/// Por qué no se aceptó un datagrama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorFormato {
    /// Más corto que la cabecera y la etiqueta.
    Corto,
    /// No empieza con `MAGIA`.
    Magia,
    /// Otra versión del protocolo.
    Version(u8),
    /// El largo no coincide con lo que llegó, o pasa de `MAX_CARGA`.
    Largo,
    /// Un tipo que no existe.
    Tipo(u8),
    /// La etiqueta no verifica con la clave (o es de otra sesión o sentido).
    Autenticacion,
    /// Un contador que ya se aceptó o demasiado viejo: una repetición.
    Repetido,
    /// Otro tipo del que se esperaba aquí.
    Inesperado,
}

impl ErrorFormato {
    pub fn texto(&self) -> &'static str {
        match self {
            ErrorFormato::Corto => "datagrama más corto que la cabecera y la etiqueta",
            ErrorFormato::Magia => "no empieza con NVDR",
            ErrorFormato::Version(_) => "otra versión del protocolo",
            ErrorFormato::Largo => "largo de carga que no coincide",
            ErrorFormato::Tipo(_) => "tipo desconocido",
            ErrorFormato::Autenticacion => "la etiqueta HMAC-SHA-256 no verifica con la clave",
            ErrorFormato::Repetido => "contador repetido o demasiado viejo (repetición)",
            ErrorFormato::Inesperado => "tipo que no corresponde aquí",
        }
    }
}

/// Arma un datagrama autenticado con `clave`.
pub fn armar(cabecera: &Cabecera, carga: &[u8], clave: &[u8]) -> Vec<u8> {
    let largo = carga.len().min(MAX_CARGA);
    let mut d = Vec::with_capacity(CABECERA + largo + ETIQUETA);
    d.extend_from_slice(&MAGIA);
    d.push(VERSION);
    d.push(cabecera.tipo);
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&cabecera.sesion.to_be_bytes());
    d.extend_from_slice(&cabecera.secuencia.to_be_bytes());
    d.extend_from_slice(&cabecera.acuse.to_be_bytes());
    d.extend_from_slice(&(largo as u16).to_be_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&cabecera.contador.to_be_bytes());
    d.extend_from_slice(&carga[..largo]);
    let etiqueta = Hmac::de(clave, &d);
    d.extend_from_slice(&etiqueta);
    d
}

fn u32_en(d: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

/// Lee la cabecera sin verificar la etiqueta (para saber con qué clave
/// verificarla). Nada de lo que dice vale hasta que `leer` la verifique.
pub fn mirar(d: &[u8]) -> Result<Cabecera, ErrorFormato> {
    if d.len() < CABECERA + ETIQUETA {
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
    if largo > MAX_CARGA || d.len() != CABECERA + largo + ETIQUETA {
        return Err(ErrorFormato::Largo);
    }
    let contador = u64::from_be_bytes([d[24], d[25], d[26], d[27], d[28], d[29], d[30], d[31]]);
    Ok(Cabecera { tipo, sesion: u32_en(d, 8), secuencia: u32_en(d, 12), acuse: u32_en(d, 16), contador })
}

/// Lee un datagrama y verifica su etiqueta con `clave`: su cabecera y su carga.
pub fn leer<'a>(d: &'a [u8], clave: &[u8]) -> Result<(Cabecera, &'a [u8]), ErrorFormato> {
    let cabecera = mirar(d)?;
    let fin = d.len() - ETIQUETA;
    if !iguales(&Hmac::de(clave, &d[..fin]), &d[fin..]) {
        return Err(ErrorFormato::Autenticacion);
    }
    Ok((cabecera, &d[CABECERA..fin]))
}

/// Claves de una sesión, una por sentido.
#[derive(Clone, Copy)]
pub struct ClavesSesion {
    pub puente_a_nuvarok: [u8; ETIQUETA],
    pub nuvarok_a_puente: [u8; ETIQUETA],
}

/// Deriva las claves de la sesión: HMAC(clave, rótulo del sentido ‖ sesión ‖
/// Nc ‖ Ns).
pub fn claves_de_sesion(clave: &[u8], sesion: u32, nc: &[u8; NONCE], ns: &[u8; NONCE]) -> ClavesSesion {
    let derivar = |rotulo: &[u8]| {
        let mut m = Hmac::nuevo(clave);
        m.agregar(rotulo);
        m.agregar(&sesion.to_be_bytes());
        m.agregar(nc);
        m.agregar(ns);
        m.terminar()
    };
    ClavesSesion {
        puente_a_nuvarok: derivar(b"NVDR v2 puente->nuvarok"),
        nuvarok_a_puente: derivar(b"NVDR v2 nuvarok->puente"),
    }
}

/// `HOLA` del puente: sesión `sesion`, Nc `nc`, con la clave.
pub fn armar_hola(clave: &[u8], sesion: u32, nc: &[u8; NONCE]) -> Vec<u8> {
    armar(&Cabecera { tipo: tipo::HOLA, sesion, ..Cabecera::default() }, nc, clave)
}

/// Lee un `HOLA` (ya verificado con la clave): su sesión y Nc.
pub fn leer_hola(d: &[u8], clave: &[u8]) -> Result<(u32, [u8; NONCE]), ErrorFormato> {
    let (c, carga) = leer(d, clave)?;
    if c.tipo != tipo::HOLA {
        return Err(ErrorFormato::Inesperado);
    }
    let nc: [u8; NONCE] = carga.try_into().map_err(|_| ErrorFormato::Largo)?;
    Ok((c.sesion, nc))
}

/// `HOLA_OK` del programa: Nc ‖ Ns, con la clave.
pub fn armar_hola_ok(clave: &[u8], sesion: u32, nc: &[u8; NONCE], ns: &[u8; NONCE]) -> Vec<u8> {
    let mut carga = [0u8; 2 * NONCE];
    carga[..NONCE].copy_from_slice(nc);
    carga[NONCE..].copy_from_slice(ns);
    armar(&Cabecera { tipo: tipo::HOLA_OK, sesion, ..Cabecera::default() }, &carga, clave)
}

/// Lee un `HOLA_OK` para la sesión `sesion` y el Nc `nc` del puente: Ns.
pub fn leer_hola_ok(d: &[u8], clave: &[u8], sesion: u32, nc: &[u8; NONCE]) -> Result<[u8; NONCE], ErrorFormato> {
    let (c, carga) = leer(d, clave)?;
    if c.tipo != tipo::HOLA_OK || c.sesion != sesion || carga.len() != 2 * NONCE {
        return Err(ErrorFormato::Inesperado);
    }
    if !iguales(&carga[..NONCE], nc) {
        // Contesta a otro saludo (uno viejo repetido): no es para este.
        return Err(ErrorFormato::Repetido);
    }
    let mut ns = [0u8; NONCE];
    ns.copy_from_slice(&carga[NONCE..]);
    Ok(ns)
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
    /// Repetidos o fuera de la ventana: se descartan y se vuelve a acusar.
    pub paquetes_descartados: u64,
    pub bytes_enviados: u64,
    pub bytes_recibidos: u64,
    /// Datagramas cuya etiqueta no verificó.
    pub rechazados_autenticacion: u64,
    /// Datagramas con un contador ya visto o demasiado viejo.
    pub rechazados_repeticion: u64,
}

/// Un lado del flujo de una sesión: lo que falta enviar, lo enviado sin acuse
/// y lo que se espera recibir, con sus claves y contadores. No sabe de
/// sockets ni de relojes: quien lo usa le da la hora (`ahora_ns`, monotónica)
/// y manda los datagramas que le devuelve.
pub struct Extremo {
    sesion: u32,
    /// Clave con que se autentica lo que manda este lado.
    clave_envio: [u8; ETIQUETA],
    /// Clave con que verifica lo que recibe.
    clave_recepcion: [u8; ETIQUETA],
    /// Contador del próximo datagrama propio (empieza en 1).
    contador: u64,
    /// Contadores ya aceptados del otro lado.
    repeticion: VentanaRepeticion,
    /// Bytes que esperan lugar en la ventana.
    pendiente: VecDeque<u8>,
    /// Paquetes enviados sin acuse, en orden, con su secuencia.
    sin_acuse: VecDeque<(u32, Vec<u8>)>,
    /// Secuencia del próximo paquete nuevo.
    siguiente: u32,
    /// Próxima secuencia que se espera del otro lado.
    esperado: u32,
    /// Paquetes llegados antes de tiempo: la posición `i` es la secuencia
    /// `esperado + i` (la 0 siempre vacía mientras no llegue el esperado).
    adelantados: VecDeque<Option<Vec<u8>>>,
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
    /// Lado del puente de la sesión.
    pub fn del_puente(sesion: u32, claves: &ClavesSesion) -> Extremo {
        Extremo::nuevo(sesion, claves.puente_a_nuvarok, claves.nuvarok_a_puente)
    }

    /// Lado de Nuvarok de la sesión.
    pub fn de_nuvarok(sesion: u32, claves: &ClavesSesion) -> Extremo {
        Extremo::nuevo(sesion, claves.nuvarok_a_puente, claves.puente_a_nuvarok)
    }

    fn nuevo(sesion: u32, clave_envio: [u8; ETIQUETA], clave_recepcion: [u8; ETIQUETA]) -> Extremo {
        Extremo {
            sesion,
            clave_envio,
            clave_recepcion,
            contador: 1,
            repeticion: VentanaRepeticion::nueva(),
            pendiente: VecDeque::new(),
            sin_acuse: VecDeque::new(),
            siguiente: 0,
            esperado: 0,
            adelantados: VecDeque::new(),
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

    /// Pide mandar un acuse en la próxima `salientes` (el puente lo usa para
    /// confirmar la sesión apenas recibe `HOLA_OK`).
    pub fn pedir_acuse(&mut self) {
        self.acusar = true;
    }

    /// Un datagrama propio de la sesión, con el contador siguiente y la
    /// clave de este sentido.
    pub fn datagrama(&mut self, tipo: u8, secuencia: u32, carga: &[u8]) -> Vec<u8> {
        let cabecera = Cabecera { tipo, sesion: self.sesion, secuencia, acuse: self.esperado, contador: self.contador };
        self.contador = self.contador.wrapping_add(1);
        armar(&cabecera, carga, &self.clave_envio)
    }

    /// Recibe un datagrama de la sesión: verifica la etiqueta con la clave
    /// del otro sentido y el contador contra repeticiones (en ese orden: un
    /// contador solo cuenta si la etiqueta verificó), y procesa un `DATOS` o
    /// `ACUSE`, agregando a `entregar` los bytes nuevos en orden. Devuelve la
    /// cabecera (un `ADIOS` válido lo atiende quien llama).
    pub fn recibir(&mut self, d: &[u8], ahora_ns: u64, entregar: &mut Vec<u8>) -> Result<Cabecera, ErrorFormato> {
        let (cabecera, carga) = match leer(d, &self.clave_recepcion) {
            Ok(leido) => leido,
            Err(ErrorFormato::Autenticacion) => {
                self.cuentas.rechazados_autenticacion += 1;
                return Err(ErrorFormato::Autenticacion);
            }
            Err(e) => return Err(e),
        };
        if cabecera.sesion != self.sesion || !matches!(cabecera.tipo, tipo::DATOS | tipo::ACUSE | tipo::ADIOS) {
            return Err(ErrorFormato::Inesperado);
        }
        if !self.repeticion.aceptar(cabecera.contador) {
            self.cuentas.rechazados_repeticion += 1;
            return Err(ErrorFormato::Repetido);
        }
        if cabecera.tipo == tipo::ADIOS {
            return Ok(cabecera);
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
            return Ok(cabecera);
        }
        self.acusar = true;
        let distancia = cabecera.secuencia.wrapping_sub(self.esperado) as usize;
        if antes(cabecera.secuencia, self.esperado) || distancia >= VENTANA {
            // Ya entregado, o más allá de lo que el otro lado puede tener sin acuse.
            self.cuentas.paquetes_descartados += 1;
            return Ok(cabecera);
        }
        if self.adelantados.len() <= distancia {
            self.adelantados.resize(distancia + 1, None);
        }
        if self.adelantados[distancia].is_some() {
            self.cuentas.paquetes_descartados += 1;
            return Ok(cabecera);
        }
        self.adelantados[distancia] = Some(carga.to_vec());
        while let Some(Some(_)) = self.adelantados.front() {
            let Some(Some(paquete)) = self.adelantados.pop_front() else { break };
            self.esperado = self.esperado.wrapping_add(1);
            entregar.extend_from_slice(&paquete);
            self.cuentas.paquetes_recibidos += 1;
            self.cuentas.bytes_recibidos += paquete.len() as u64;
        }
        Ok(cabecera)
    }

    /// Los datagramas que hay que mandar ahora: paquetes nuevos que caben en
    /// la ventana, reenvíos vencidos y un acuse si hace falta.
    pub fn salientes(&mut self, ahora_ns: u64, mut enviar: impl FnMut(Vec<u8>)) {
        // Reenvío: venció la espera del más viejo; sale solo ese (el otro
        // lado guarda los que le llegaron después).
        if let Some((secuencia, carga)) = self.sin_acuse.front().cloned()
            && ahora_ns >= self.vence_ns
        {
            let d = self.datagrama(tipo::DATOS, secuencia, &carga);
            enviar(d);
            self.cuentas.paquetes_reenviados += 1;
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
            let d = self.datagrama(tipo::DATOS, secuencia, &carga);
            enviar(d);
            self.cuentas.paquetes_enviados += 1;
            self.cuentas.bytes_enviados += carga.len() as u64;
            if self.sin_acuse.is_empty() {
                self.vence_ns = ahora_ns.saturating_add(self.espera_ns);
            }
            self.sin_acuse.push_back((secuencia, carga));
            self.acusar = false;
        }
        if self.acusar {
            let d = self.datagrama(tipo::ACUSE, 0, &[]);
            enviar(d);
            self.acusar = false;
        }
    }

    /// Cuándo hay que volver a llamar a `salientes` aunque no llegue nada.
    pub fn proximo_ns(&self) -> Option<u64> {
        (!self.sin_acuse.is_empty()).then_some(self.vence_ns)
    }
}
