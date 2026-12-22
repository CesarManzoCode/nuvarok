//! Decodificador de las instrucciones que tocan memoria de aparatos: MOV en
//! todas sus formas, MOVZX, MOVSX, MOVSXD, la aritmética y lógica con un
//! operando en memoria, TEST, CMP, XCHG, XADD, CMPXCHG, NOT, NEG, INC, DEC,
//! las pruebas de bit, las cadenas MOVS, STOS y LODS, y los accesos a CR y DR.

/// Tamaño de código por omisión del invitado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    Bits16,
    Bits32,
    Bits64,
}

/// Registro de segmento, en el orden de la codificación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Segmento {
    Es,
    Cs,
    Ss,
    Ds,
    Fs,
    Gs,
}

/// Una dirección efectiva sin calcular.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Direccion {
    pub base: Option<u8>,
    /// Registro índice y escala.
    pub indice: Option<(u8, u8)>,
    pub desplazamiento: i64,
    pub segmento: Segmento,
    /// Relativa al RIP de la instrucción siguiente.
    pub rip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operando {
    Ninguno,
    /// `alto`: AH, CH, DH o BH.
    Registro { n: u8, alto: bool },
    Memoria(Direccion),
    Inmediato(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aritmetica {
    Suma,
    O,
    SumaAcarreo,
    RestaAcarreo,
    Y,
    Resta,
    Xor,
    Comparar,
}

const ARITMETICAS: [Aritmetica; 8] = [
    Aritmetica::Suma,
    Aritmetica::O,
    Aritmetica::SumaAcarreo,
    Aritmetica::RestaAcarreo,
    Aritmetica::Y,
    Aritmetica::Resta,
    Aritmetica::Xor,
    Aritmetica::Comparar,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bit {
    Probar,
    Poner,
    Quitar,
    Invertir,
}

const BITS: [Bit; 4] = [Bit::Probar, Bit::Poner, Bit::Quitar, Bit::Invertir];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operacion {
    Mover,
    ExtenderCero,
    ExtenderSigno,
    Aritmetica(Aritmetica),
    Probar,
    Intercambiar,
    IntercambiarSumar,
    CompararIntercambiar,
    Negar,
    Invertir,
    Incrementar,
    Decrementar,
    Bit(Bit),
    CadenaMover,
    CadenaGuardar,
    CadenaCargar,
    /// `MOV reg, CRn` / `MOV CRn, reg` / lo mismo con DRn.
    LeerControl,
    EscribirControl,
    LeerDepuracion,
    EscribirDepuracion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instruccion {
    pub operacion: Operacion,
    /// Bytes del destino.
    pub tamano: u8,
    /// Bytes de la fuente (menor que `tamano` en las extensiones).
    pub tamano_fuente: u8,
    pub destino: Operando,
    pub fuente: Operando,
    pub largo: u8,
    /// Bytes de una dirección efectiva: 2, 4 u 8.
    pub tamano_direccion: u8,
    pub repetir: bool,
    /// Segmento de la fuente de las cadenas.
    pub segmento_cadena: Segmento,
}

struct Lector<'a> {
    bytes: &'a [u8],
    i: usize,
}

impl Lector<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.i)?;
        self.i += 1;
        Some(b)
    }

    /// `n` bytes con signo.
    fn con_signo(&mut self, n: u8) -> Option<i64> {
        let mut v = 0u64;
        for k in 0..n {
            v |= u64::from(self.byte()?) << (8 * k);
        }
        let corrimiento = 64 - 8 * u32::from(n.max(1));
        Some(if n == 0 { 0 } else { ((v << corrimiento) as i64) >> corrimiento })
    }
}

#[derive(Clone, Copy)]
struct Prefijos {
    operando: bool,
    direccion: bool,
    bloqueo: bool,
    repetir: bool,
    segmento: Option<Segmento>,
    rex: u8,
}

/// Lo que dice un byte ModRM (con su SIB y desplazamiento).
struct ModRm {
    /// Campo `reg` con REX.R.
    reg: u8,
    rm: Operando,
}

fn modrm(l: &mut Lector, p: &Prefijos, modo: Modo, tamano_direccion: u8, tamano_rm: u8) -> Option<ModRm> {
    let b = l.byte()?;
    let md = b >> 6;
    let reg = ((b >> 3) & 7) | ((p.rex & 4) << 1);
    let rm = b & 7;
    if md == 3 {
        let n = rm | ((p.rex & 1) << 3);
        return Some(ModRm { reg, rm: registro(n, tamano_rm, p.rex) });
    }
    let mut d = Direccion { base: None, indice: None, desplazamiento: 0, segmento: Segmento::Ds, rip: false };
    if tamano_direccion == 2 {
        // BX=3, BP=5, SI=6, DI=7.
        let (base, indice) = match rm {
            0 => (Some(3), Some(6)),
            1 => (Some(3), Some(7)),
            2 => (Some(5), Some(6)),
            3 => (Some(5), Some(7)),
            4 => (Some(6), None),
            5 => (Some(7), None),
            6 => (if md == 0 { None } else { Some(5) }, None),
            _ => (Some(3), None),
        };
        d.base = base;
        d.indice = indice.map(|i| (i, 1));
        d.desplazamiento = l.con_signo(match md {
            0 if rm == 6 => 2,
            0 => 0,
            1 => 1,
            _ => 2,
        })?;
    } else {
        let mut largo = match md {
            0 => 0,
            1 => 1,
            _ => 4,
        };
        if rm == 4 {
            let sib = l.byte()?;
            let indice = ((sib >> 3) & 7) | ((p.rex & 2) << 2);
            if indice != 4 {
                d.indice = Some((indice, 1 << (sib >> 6)));
            }
            if sib & 7 == 5 && md == 0 {
                largo = 4;
            } else {
                d.base = Some((sib & 7) | ((p.rex & 1) << 3));
            }
        } else if rm == 5 && md == 0 {
            largo = 4;
            d.rip = modo == Modo::Bits64;
        } else {
            d.base = Some(rm | ((p.rex & 1) << 3));
        }
        d.desplazamiento = l.con_signo(largo)?;
    }
    if matches!(d.base, Some(4 | 5)) {
        d.segmento = Segmento::Ss;
    }
    if let Some(s) = p.segmento {
        d.segmento = s;
    }
    Some(ModRm { reg, rm: Operando::Memoria(d) })
}

fn registro(n: u8, tamano: u8, rex: u8) -> Operando {
    // Sin REX, los registros de 8 bits 4 a 7 son AH, CH, DH y BH.
    if tamano == 1 && rex == 0 && (4..8).contains(&n) {
        Operando::Registro { n: n - 4, alto: true }
    } else {
        Operando::Registro { n, alto: false }
    }
}

fn inmediato(l: &mut Lector, bytes: u8, tamano: u8) -> Option<Operando> {
    let v = l.con_signo(bytes)? as u64;
    Some(Operando::Inmediato(if tamano >= 8 { v } else { v & ((1 << (8 * u32::from(tamano))) - 1) }))
}

/// Decodifica la instrucción que empieza en `bytes`. `None` si no es una de las
/// que se emulan.
pub fn decodificar(bytes: &[u8], modo: Modo) -> Option<Instruccion> {
    let mut l = Lector { bytes: &bytes[..bytes.len().min(15)], i: 0 };
    let mut p = Prefijos { operando: false, direccion: false, bloqueo: false, repetir: false, segmento: None, rex: 0 };
    let op = loop {
        let b = l.byte()?;
        match b {
            0x66 => p.operando = true,
            0x67 => p.direccion = true,
            0xF0 => p.bloqueo = true,
            0xF2 | 0xF3 => p.repetir = true,
            0x26 => p.segmento = Some(Segmento::Es),
            0x2E => p.segmento = Some(Segmento::Cs),
            0x36 => p.segmento = Some(Segmento::Ss),
            0x3E => p.segmento = Some(Segmento::Ds),
            0x64 => p.segmento = Some(Segmento::Fs),
            0x65 => p.segmento = Some(Segmento::Gs),
            0x40..=0x4F if modo == Modo::Bits64 => {
                p.rex = b;
                break l.byte()?;
            }
            _ => break b,
        }
    };
    let v: u8 = match modo {
        Modo::Bits64 if p.rex & 8 != 0 => 8,
        Modo::Bits64 | Modo::Bits32 => {
            if p.operando { 2 } else { 4 }
        }
        Modo::Bits16 => {
            if p.operando { 4 } else { 2 }
        }
    };
    let tamano_direccion: u8 = match (modo, p.direccion) {
        (Modo::Bits64, false) => 8,
        (Modo::Bits64, true) | (Modo::Bits32, false) | (Modo::Bits16, true) => 4,
        (Modo::Bits32, true) | (Modo::Bits16, false) => 2,
    };
    // Los inmediatos "de tamaño z" no pasan de 4 bytes.
    let z = v.min(4);

    let mut i = Instruccion {
        operacion: Operacion::Mover,
        tamano: v,
        tamano_fuente: v,
        destino: Operando::Ninguno,
        fuente: Operando::Ninguno,
        largo: 0,
        tamano_direccion,
        repetir: p.repetir,
        segmento_cadena: p.segmento.unwrap_or(Segmento::Ds),
    };
    // Par (memoria, registro) en el orden que marca el bit de dirección.
    let par = |l: &mut Lector, i: &mut Instruccion, tamano: u8, hacia_registro: bool| -> Option<()> {
        let m = modrm(l, &p, modo, tamano_direccion, tamano)?;
        let r = registro(m.reg, tamano, p.rex);
        (i.tamano, i.tamano_fuente) = (tamano, tamano);
        (i.destino, i.fuente) = if hacia_registro { (r, m.rm) } else { (m.rm, r) };
        Some(())
    };
    let ancho = |bajo: u8| if bajo & 1 == 0 { 1 } else { v };

    match op {
        0x00..=0x3B if op & 7 < 4 => {
            i.operacion = Operacion::Aritmetica(ARITMETICAS[usize::from(op >> 3)]);
            par(&mut l, &mut i, ancho(op), op & 2 != 0)?;
        }
        0x63 if modo == Modo::Bits64 => {
            let m = modrm(&mut l, &p, modo, tamano_direccion, 4)?;
            i.operacion = Operacion::ExtenderSigno;
            i.tamano_fuente = v.min(4);
            i.destino = registro(m.reg, v, p.rex);
            i.fuente = m.rm;
        }
        0x80..=0x83 => {
            let tamano = if op == 0x80 || op == 0x82 { 1 } else { v };
            let m = modrm(&mut l, &p, modo, tamano_direccion, tamano)?;
            i.operacion = Operacion::Aritmetica(ARITMETICAS[usize::from(m.reg & 7)]);
            (i.tamano, i.tamano_fuente, i.destino) = (tamano, tamano, m.rm);
            i.fuente = inmediato(&mut l, if op == 0x81 { z } else { 1 }, tamano)?;
        }
        0x84 | 0x85 => {
            i.operacion = Operacion::Probar;
            par(&mut l, &mut i, ancho(op), false)?;
        }
        0x86 | 0x87 => {
            i.operacion = Operacion::Intercambiar;
            par(&mut l, &mut i, ancho(op), false)?;
        }
        0x88..=0x8B => par(&mut l, &mut i, ancho(op), op & 2 != 0)?,
        0xA0..=0xA3 => {
            let tamano = ancho(op);
            let mut v64 = 0u64;
            for k in 0..tamano_direccion {
                v64 |= u64::from(l.byte()?) << (8 * k);
            }
            let m = Operando::Memoria(Direccion {
                base: None,
                indice: None,
                desplazamiento: v64 as i64,
                segmento: p.segmento.unwrap_or(Segmento::Ds),
                rip: false,
            });
            let a = Operando::Registro { n: 0, alto: false };
            (i.tamano, i.tamano_fuente) = (tamano, tamano);
            (i.destino, i.fuente) = if op & 2 == 0 { (a, m) } else { (m, a) };
        }
        0xA4 | 0xA5 | 0xAA | 0xAB | 0xAC | 0xAD => {
            i.operacion = match op & 0xFE {
                0xA4 => Operacion::CadenaMover,
                0xAA => Operacion::CadenaGuardar,
                _ => Operacion::CadenaCargar,
            };
            (i.tamano, i.tamano_fuente) = (ancho(op), ancho(op));
        }
        0xC6 | 0xC7 => {
            let tamano = ancho(op);
            let m = modrm(&mut l, &p, modo, tamano_direccion, tamano)?;
            if m.reg & 7 != 0 {
                return None;
            }
            (i.tamano, i.tamano_fuente, i.destino) = (tamano, tamano, m.rm);
            i.fuente = inmediato(&mut l, tamano.min(4), tamano)?;
        }
        0xF6 | 0xF7 => {
            let tamano = ancho(op);
            let m = modrm(&mut l, &p, modo, tamano_direccion, tamano)?;
            (i.tamano, i.tamano_fuente, i.destino) = (tamano, tamano, m.rm);
            match m.reg & 7 {
                0 | 1 => {
                    i.operacion = Operacion::Probar;
                    i.fuente = inmediato(&mut l, tamano.min(4), tamano)?;
                }
                2 => i.operacion = Operacion::Invertir,
                3 => i.operacion = Operacion::Negar,
                _ => return None,
            }
        }
        0xFE | 0xFF => {
            let tamano = ancho(op);
            let m = modrm(&mut l, &p, modo, tamano_direccion, tamano)?;
            (i.tamano, i.tamano_fuente, i.destino) = (tamano, tamano, m.rm);
            i.operacion = match m.reg & 7 {
                0 => Operacion::Incrementar,
                1 => Operacion::Decrementar,
                _ => return None,
            };
        }
        0x0F => {
            let op2 = l.byte()?;
            match op2 {
                0x20..=0x23 => {
                    // Siempre entre registros; LOCK MOV CR0 es CR8.
                    let b = l.byte()?;
                    let gpr = (b & 7) | ((p.rex & 1) << 3);
                    let mut especial = ((b >> 3) & 7) | ((p.rex & 4) << 1);
                    if p.bloqueo && op2 & 1 == 0 {
                        especial |= 8;
                    }
                    let tamano = if modo == Modo::Bits64 { 8 } else { 4 };
                    let g = Operando::Registro { n: gpr, alto: false };
                    let e = Operando::Registro { n: especial, alto: false };
                    i.operacion = match op2 {
                        0x20 => Operacion::LeerControl,
                        0x21 => Operacion::LeerDepuracion,
                        0x22 => Operacion::EscribirControl,
                        _ => Operacion::EscribirDepuracion,
                    };
                    (i.tamano, i.tamano_fuente) = (tamano, tamano);
                    (i.destino, i.fuente) = if op2 < 0x22 { (g, e) } else { (e, g) };
                }
                0xA3 | 0xAB | 0xB3 | 0xBB => {
                    i.operacion = Operacion::Bit(BITS[usize::from((op2 >> 3) & 3)]);
                    par(&mut l, &mut i, v, false)?;
                }
                0xB0 | 0xB1 => {
                    i.operacion = Operacion::CompararIntercambiar;
                    par(&mut l, &mut i, ancho(op2), false)?;
                }
                0xC0 | 0xC1 => {
                    i.operacion = Operacion::IntercambiarSumar;
                    par(&mut l, &mut i, ancho(op2), false)?;
                }
                0xC3 => par(&mut l, &mut i, v, false)?,
                0xB6 | 0xB7 | 0xBE | 0xBF => {
                    let fuente = if op2 & 1 == 0 { 1 } else { 2 };
                    let m = modrm(&mut l, &p, modo, tamano_direccion, fuente)?;
                    i.operacion = if op2 < 0xBE { Operacion::ExtenderCero } else { Operacion::ExtenderSigno };
                    i.tamano_fuente = fuente;
                    i.destino = registro(m.reg, v, p.rex);
                    i.fuente = m.rm;
                }
                0xBA => {
                    let m = modrm(&mut l, &p, modo, tamano_direccion, v)?;
                    let n = m.reg & 7;
                    if n < 4 {
                        return None;
                    }
                    i.operacion = Operacion::Bit(BITS[usize::from(n - 4)]);
                    i.destino = m.rm;
                    // Con inmediato, el bit queda dentro del operando.
                    let bit = l.byte()?;
                    i.fuente = Operando::Inmediato(u64::from(bit) & (u64::from(v) * 8 - 1));
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    i.largo = l.i as u8;
    Some(i)
}
