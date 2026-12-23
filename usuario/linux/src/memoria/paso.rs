//! Correr una sola instrucción del programa con su página en escritura: así
//! avanza quien escribe código que otros hilos ejecutan a la vez, y quien
//! escribe en la misma página en que está su instrucción. Si la instrucción
//! está en lo que se va a escribir, se corre una copia puesta en una página
//! aparte y se corrige lo que dependa de dónde está.

use biblioteca as nv;
use nv::interfaz::{EstadoHuesped, SalidaHuesped, mapeo};

use super::fallos::{Acceso, Arreglo};
use super::zonas::PAGINA;
use super::{EspacioLinux, PAGINA_APARTE};

/// Bandera de paso a paso de `rflags`.
const PASO: u64 = 1 << 8;
const VECTOR_PASO: u32 = 1;
const VECTOR_PAGINA: u32 = 14;
/// Entradas al programa para una instrucción: cada una resuelve un fallo suyo.
const INTENTOS: u32 = 256;
const LARGO_MAXIMO: usize = 15;

/// Lo que hace falta saber de una instrucción para correrla en otro lugar.
struct Instruccion {
    largo: usize,
    /// Dónde está el ModRM, si direcciona respecto de `rip`.
    relativa_a_rip: Option<usize>,
    /// Registros que ya usa (campo reg y vvvv).
    usados: [u8; 2],
    prefijo: Prefijo,
    /// `call`: deja en la pila la dirección que sigue.
    llamada: bool,
    guarda_banderas: bool,
}

#[derive(Clone, Copy)]
enum Prefijo {
    Ninguno,
    Rex(usize),
    Vex2,
    Vex3(usize),
    Evex(usize),
}

fn leer_instruccion(c: &[u8]) -> Option<Instruccion> {
    let b = |i: usize| c.get(i).copied();
    let mut i = 0;
    let (mut p66, mut p67) = (false, false);
    loop {
        match b(i)? {
            0x66 => p66 = true,
            0x67 => p67 = true,
            0xF0 | 0xF2 | 0xF3 | 0x2E | 0x36 | 0x3E | 0x26 | 0x64 | 0x65 => {}
            _ => break,
        }
        i += 1;
    }
    let mut prefijo = Prefijo::Ninguno;
    let (mut w, mut r, mut vvvv) = (false, 0u8, 0xFF);
    if b(i)? & 0xF0 == 0x40 {
        prefijo = Prefijo::Rex(i);
        w = b(i)? & 8 != 0;
        r = (b(i)? >> 2 & 1) << 3;
        i += 1;
    }
    let (mapa, op);
    match b(i)? {
        0xC5 => {
            let p = b(i + 1)?;
            (r, vvvv) = ((!p >> 7) << 3, !p >> 3 & 15);
            prefijo = Prefijo::Vex2;
            (mapa, op) = (1, b(i + 2)?);
            i += 3;
        }
        0xC4 => {
            let p = b(i + 1)?;
            (r, vvvv) = ((!p >> 7) << 3, !b(i + 2)? >> 3 & 15);
            prefijo = Prefijo::Vex3(i + 1);
            (mapa, op) = (p & 0x1F, b(i + 3)?);
            i += 4;
        }
        0x62 => {
            let p = b(i + 1)?;
            (r, vvvv) = ((!p >> 7) << 3, !b(i + 2)? >> 3 & 15);
            prefijo = Prefijo::Evex(i + 1);
            (mapa, op) = (p & 7, b(i + 4)?);
            i += 5;
        }
        0x0F => match b(i + 1)? {
            0x38 => {
                (mapa, op) = (2, b(i + 2)?);
                i += 3;
            }
            0x3A => {
                (mapa, op) = (3, b(i + 2)?);
                i += 3;
            }
            o => {
                (mapa, op) = (1, o);
                i += 2;
            }
        },
        o => {
            (mapa, op) = (0, o);
            i += 1;
        }
    }
    let con_modrm = match mapa {
        0 => {
            op < 0x40 && op & 7 < 4
                || matches!(op, 0x63 | 0x69 | 0x6B | 0x80..=0x8F | 0xC0 | 0xC1 | 0xC6 | 0xC7 | 0xD0..=0xD3 | 0xD8..=0xDF | 0xF6 | 0xF7 | 0xFE | 0xFF)
        }
        1 => !matches!(op, 0x05..=0x09 | 0x0B | 0x0E | 0x30..=0x37 | 0x77 | 0x80..=0x8F | 0xA0..=0xA2 | 0xA8..=0xAA | 0xC8..=0xCF),
        _ => true,
    };
    // Inmediato del tamaño del operando.
    let z = if p66 && !w { 2 } else { 4 };
    let modrm = if con_modrm { Some(b(i)?) } else { None };
    let reg = modrm.map_or(0, |m| m >> 3 & 7);
    let inmediato = match (mapa, op) {
        (0, 0x81 | 0x69 | 0xC7 | 0x68 | 0xA9) => z,
        (0, 0x80 | 0x82 | 0x83 | 0x6A | 0x6B | 0x70..=0x7F | 0xA8 | 0xB0..=0xB7 | 0xC0 | 0xC1 | 0xC6 | 0xCD | 0xE0..=0xE7 | 0xEB) => 1,
        (0, 0xA0..=0xA3) => if p67 { 4 } else { 8 },
        (0, 0xB8..=0xBF) => if w { 8 } else { z },
        (0, 0xC2) => 2,
        (0, 0xC8) => 3,
        (0, 0xE8 | 0xE9) => 4,
        (0, 0xF6) if reg < 2 => 1,
        (0, 0xF7) if reg < 2 => z,
        (0, o) if o < 0x40 && o & 7 == 4 => 1,
        (0, o) if o < 0x40 && o & 7 == 5 => z,
        (1, 0x70..=0x73 | 0xA4 | 0xAC | 0xBA | 0xC2 | 0xC4..=0xC6) => 1,
        (1, 0x80..=0x8F) => 4,
        (3, _) => 1,
        _ => 0,
    };
    let mut relativa_a_rip = None;
    if let Some(m) = modrm {
        let donde = i;
        i += 1;
        let (md, rm) = (m >> 6, m & 7);
        if md != 3 {
            let mut base = rm;
            if rm == 4 {
                base = b(i)? & 7;
                i += 1;
            } else if md == 0 && rm == 5 {
                if p67 {
                    return None;
                }
                relativa_a_rip = Some(donde);
            }
            i += match md {
                1 => 1,
                2 => 4,
                _ if base == 5 => 4,
                _ => 0,
            };
        }
    }
    let largo = i + inmediato;
    (largo <= LARGO_MAXIMO && largo <= c.len()).then_some(Instruccion {
        largo,
        relativa_a_rip,
        usados: [reg | r, vvvv],
        prefijo,
        llamada: mapa == 0 && (op == 0xE8 || op == 0xFF && reg == 2),
        guarda_banderas: mapa == 0 && op == 0x9C,
    })
}

/// Un registro prestado para direccionar lo que era respecto de `rip`.
#[derive(Clone, Copy)]
struct Prestado {
    numero: u8,
    valor: u64,
}

fn registro(e: &mut EstadoHuesped, n: u8) -> &mut u64 {
    match n {
        6 => &mut e.registros.rsi,
        7 => &mut e.registros.rdi,
        _ => &mut e.registros.rbp,
    }
}

impl Instruccion {
    /// Cambia `[rip + d]` por `[registro + d]`, con el registro en la
    /// dirección que sigue a la instrucción original.
    fn mudar(&self, codigo: &mut [u8], e: &mut EstadoHuesped, sigue: u64) -> Option<Prestado> {
        let donde = self.relativa_a_rip?;
        // `rsi`, `rdi` o `rbp`: ninguna instrucción con ModRM los usa sin decirlo.
        let n = [6u8, 7, 5].into_iter().find(|n| !self.usados.contains(n))?;
        codigo[donde] = 0x80 | codigo[donde] & 0x38 | n;
        match self.prefijo {
            Prefijo::Rex(i) => codigo[i] &= !1,
            // B y X van negados.
            Prefijo::Vex3(i) | Prefijo::Evex(i) => codigo[i] |= 0x60,
            Prefijo::Ninguno | Prefijo::Vex2 => {}
        }
        let r = registro(e, n);
        let valor = *r;
        *r = sigue;
        Some(Prestado { numero: n, valor })
    }
}

impl EspacioLinux {
    /// Corre la instrucción que falló al escribir en una página que alterna.
    /// `Err(None)`: dio otra excepción, que quedó en `e`; `Err(Some)`: un
    /// fallo que no se puede resolver.
    pub(super) fn correr_una(&self, e: &mut EstadoHuesped, limite_pila: u64) -> Result<(), Option<Arreglo>> {
        let mut aparte = self.paso.tomar();
        let pagina = e.direccion_fallo & !(PAGINA - 1);
        let rip = e.registros.rip;
        let se_pisa = {
            let zonas = self.zonas.tomar();
            let Some(z) = zonas.buscar(pagina).filter(|z| z.alterna()).cloned() else {
                // Cambió mientras tanto: se repite el acceso.
                return Ok(());
            };
            let se_pisa = zonas.en(rip, rip.saturating_add(LARGO_MAXIMO as u64)).any(|z| z.alterna());
            self.proteger_nucleo(&z, pagina, pagina + PAGINA, mapeo::LEER | mapeo::ESCRIBIR).map_err(|_| Some(Arreglo::SinMemoria))?;
            se_pisa
        };
        let ya_por_pasos = e.registros.rflags & PASO != 0;
        let mut instruccion = None;
        let mut prestado = None;
        if se_pisa {
            let mut codigo = [0u8; LARGO_MAXIMO];
            let hay = self.leer_ajena(rip, &mut codigo);
            let Some(i) = leer_instruccion(&codigo[..hay]) else {
                nv::eprintln!("linux: no se entiende la instrucción en {rip:#x} que escribe en su propia página: {codigo:02x?}");
                return Err(Some(Arreglo::Permiso));
            };
            prestado = i.mudar(&mut codigo, e, rip.wrapping_add(i.largo as u64));
            if self.poner_aparte(&mut aparte, &codigo).is_err() || i.relativa_a_rip.is_some() && prestado.is_none() {
                devolver(e, prestado);
                return Err(Some(Arreglo::SinMemoria));
            }
            e.registros.rip = PAGINA_APARTE;
            instruccion = Some(i);
        }
        e.registros.rflags |= PASO;
        let fin = self.un_paso(e, limite_pila);
        if !ya_por_pasos {
            e.registros.rflags &= !PASO;
        }
        devolver(e, prestado);
        if let Some(i) = instruccion {
            let largo = i.largo as u64;
            let dentro = e.registros.rip.wrapping_sub(PAGINA_APARTE);
            // `dentro` es 0 si no terminó (`rep`, o falló) y lejos de la
            // página si saltó a una dirección absoluta.
            if dentro == 0 || dentro == largo || i.llamada && !(self.salta_absoluto(rip)) {
                e.registros.rip = rip.wrapping_add(dentro);
            }
            if fin.is_ok() && i.llamada {
                self.escribir_ajena(e.registros.rsp, &rip.wrapping_add(largo).to_le_bytes(), true);
            }
            if fin.is_ok() && i.guarda_banderas && !ya_por_pasos {
                let mut b = [0u8; 2];
                if self.leer_ajena(e.registros.rsp, &mut b) == 2 {
                    b[1] &= !((PASO >> 8) as u8);
                    self.escribir_ajena(e.registros.rsp, &b, true);
                }
            }
        }
        // Lo normal es que se ejecute: el que escribe vuelve por aquí.
        let zonas = self.zonas.tomar();
        if let Some(z) = zonas.buscar(pagina).filter(|z| z.alterna()) {
            // Si no se pudo, queda en escritura y el próximo que ejecute falla y la cambia.
            let _ = self.proteger_nucleo(z, pagina, pagina + PAGINA, mapeo::LEER | mapeo::EJECUTAR);
        }
        drop(zonas);
        fin?;
        // Quien iba paso a paso (un depurador) recibe su excepción.
        if ya_por_pasos { Err(None) } else { Ok(()) }
    }

    /// La `call` en `rip` toma su destino de un registro o de la memoria.
    fn salta_absoluto(&self, rip: u64) -> bool {
        let mut codigo = [0u8; LARGO_MAXIMO];
        let hay = self.leer_ajena(rip, &mut codigo);
        codigo[..hay].iter().find(|b| !matches!(**b, 0x40..=0x4F | 0x66 | 0x67 | 0xF2 | 0xF3 | 0x2E | 0x36 | 0x3E | 0x26 | 0x64 | 0x65)) == Some(&0xFF)
    }

    fn poner_aparte(&self, aparte: &mut Option<nv::Memoria>, codigo: &[u8]) -> Result<(), nv::Error> {
        if aparte.is_none() {
            let m = nv::Memoria::crear(PAGINA)?;
            let opciones = mapeo::LEER | mapeo::EJECUTAR | mapeo::ZONA_HUESPED | mapeo::FIJA_REEMPLAZAR;
            // SEGURIDAD: `PAGINA_APARTE` es de la zona del programa y `Zonas`
            // nunca la reparte: no hay nada ahí.
            unsafe { self.espacio.mapear(opciones, PAGINA_APARTE, &m, 0, PAGINA)? };
            *aparte = Some(m);
        }
        match aparte {
            Some(m) => m.escribir(0, codigo),
            None => Ok(()),
        }
    }

    /// Entra hasta que la instrucción termine.
    fn un_paso(&self, e: &mut EstadoHuesped, limite_pila: u64) -> Result<(), Option<Arreglo>> {
        for _ in 0..INTENTOS {
            match nv::llamada::huesped_entrar(e, 0) {
                Ok(SalidaHuesped::Excepcion) => match e.vector {
                    VECTOR_PASO => return Ok(()),
                    VECTOR_PAGINA => {
                        let acceso = Acceso::de_codigo(e.codigo_error);
                        match self.resolver_con_turno(e.direccion_fallo, acceso, e.motivo_fallo, limite_pila, None) {
                            Arreglo::Listo => {}
                            a => return Err(Some(a)),
                        }
                    }
                    _ => return Err(None),
                },
                // La expulsión ya dejó `Hilo::mirar`: se atiende al terminar.
                Ok(SalidaHuesped::Expulsado) => {}
                Ok(SalidaHuesped::Aviso) => {
                    let _ = nv::avisos::tomar(u64::MAX);
                }
                Ok(SalidaHuesped::Llamada) => return Ok(()),
                Err(_) => return Err(Some(Arreglo::Permiso)),
            }
        }
        Err(Some(Arreglo::SinMemoria))
    }
}

fn devolver(e: &mut EstadoHuesped, prestado: Option<Prestado>) {
    if let Some(p) = prestado {
        *registro(e, p.numero) = p.valor;
    }
}
