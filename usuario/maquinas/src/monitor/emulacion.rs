//! La emulación de los accesos a aparatos: instrucciones sobre MMIO, puertos
//! (también con cadenas y REP) y accesos a CR8 y DR.

use alloc::format;
use alloc::string::String;

use biblioteca::interfaz::SalidaInvitado;
use biblioteca::interfaz::virtualizacion::{DetalleSalida, SegmentoInvitado, estado};

use super::decodificador::{Aritmetica, Bit, Direccion, Instruccion, Modo, Operacion, Operando, Segmento, decodificar};
use super::paginacion::{EFER_LMA, SinTraduccion, traducir};
use super::procesador::{VECTOR_GP, VECTOR_PF, VECTOR_UD, Vcpu, salida};

const RFLAGS_CF: u64 = 1;
const RFLAGS_PF: u64 = 1 << 2;
const RFLAGS_AF: u64 = 1 << 4;
const RFLAGS_ZF: u64 = 1 << 6;
const RFLAGS_SF: u64 = 1 << 7;
const RFLAGS_DF: u64 = 1 << 10;
const RFLAGS_OF: u64 = 1 << 11;
const ARITMETICOS: u64 = RFLAGS_CF | RFLAGS_PF | RFLAGS_AF | RFLAGS_ZF | RFLAGS_SF | RFLAGS_OF;

/// Elementos de una cadena que se emulan antes de volver al invitado (para que
/// le entren interrupciones, como entre iteraciones en el hardware).
const TANDA: u64 = 4096;
const PAGINA: u64 = 4096;

/// Por qué no terminó un acceso a memoria del invitado.
pub enum Corte {
    /// Ya se le inyectó la excepción.
    Excepcion,
    Imposible(String),
}

fn mascara(tamano: u8) -> u64 {
    if tamano >= 8 { u64::MAX } else { (1 << (8 * u32::from(tamano))) - 1 }
}

fn extender_signo(v: u64, tamano: u8) -> u64 {
    let c = 64 - 8 * u32::from(tamano);
    (((v << c) as i64) >> c) as u64
}

/// ZF, SF y PF de un resultado.
fn banderas_de(r: u64, tamano: u8) -> u64 {
    let mut f = 0;
    if r == 0 {
        f |= RFLAGS_ZF;
    }
    if r & (1 << (8 * u32::from(tamano) - 1)) != 0 {
        f |= RFLAGS_SF;
    }
    if (r as u8).count_ones() % 2 == 0 {
        f |= RFLAGS_PF;
    }
    f
}

/// Resultado y banderas de `a op b` con el acarreo de entrada `c`.
fn operar(op: Aritmetica, a: u64, b: u64, c: u64, tamano: u8) -> (u64, u64) {
    let m = mascara(tamano);
    let signo = 1u64 << (8 * u32::from(tamano) - 1);
    let (r, extra) = match op {
        Aritmetica::Suma | Aritmetica::SumaAcarreo => {
            let c = if op == Aritmetica::SumaAcarreo { c } else { 0 };
            let total = u128::from(a) + u128::from(b) + u128::from(c);
            let r = total as u64 & m;
            let cf = if total > u128::from(m) { RFLAGS_CF } else { 0 };
            let of = if !(a ^ b) & (a ^ r) & signo != 0 { RFLAGS_OF } else { 0 };
            (r, cf | of | ((a ^ b ^ r) & RFLAGS_AF))
        }
        Aritmetica::Resta | Aritmetica::RestaAcarreo | Aritmetica::Comparar => {
            let c = if op == Aritmetica::RestaAcarreo { c } else { 0 };
            let r = a.wrapping_sub(b).wrapping_sub(c) & m;
            let cf = if u128::from(a) < u128::from(b) + u128::from(c) { RFLAGS_CF } else { 0 };
            let of = if (a ^ b) & (a ^ r) & signo != 0 { RFLAGS_OF } else { 0 };
            (r, cf | of | ((a ^ b ^ r) & RFLAGS_AF))
        }
        Aritmetica::Y => (a & b, 0),
        Aritmetica::O => (a | b, 0),
        Aritmetica::Xor => (a ^ b, 0),
    };
    (r, extra | banderas_de(r, tamano))
}

impl Vcpu<'_> {
    pub fn modo(&self) -> Modo {
        const CS_L: u16 = 0x200;
        const CS_D: u16 = 0x400;
        if self.s.efer & EFER_LMA != 0 && self.s.cs.atributos & CS_L != 0 {
            Modo::Bits64
        } else if self.s.cs.atributos & CS_D != 0 {
            Modo::Bits32
        } else {
            Modo::Bits16
        }
    }

    fn segmento(&self, s: Segmento) -> SegmentoInvitado {
        match s {
            Segmento::Es => self.s.es,
            Segmento::Cs => self.s.cs,
            Segmento::Ss => self.s.ss,
            Segmento::Ds => self.s.ds,
            Segmento::Fs => self.s.fs,
            Segmento::Gs => self.s.gs,
        }
    }

    /// Dirección lineal de un desplazamiento dentro de un segmento.
    pub fn lineal(&self, segmento: Segmento, desplazamiento: u64) -> u64 {
        if self.modo() == Modo::Bits64 {
            let base = if matches!(segmento, Segmento::Fs | Segmento::Gs) { self.segmento(segmento).base } else { 0 };
            base.wrapping_add(desplazamiento)
        } else {
            self.segmento(segmento).base.wrapping_add(desplazamiento) & 0xFFFF_FFFF
        }
    }

    /// RIP `n` bytes después.
    fn rip_mas(&self, n: u64) -> u64 {
        let r = self.g.rip.wrapping_add(n);
        match self.modo() {
            Modo::Bits64 => r,
            Modo::Bits32 => r & 0xFFFF_FFFF,
            Modo::Bits16 => r & 0xFFFF,
        }
    }

    fn traducir(&mut self, lineal: u64, escritura: bool) -> Result<u64, Corte> {
        match traducir(&self.placa.ram, &self.s, lineal, escritura, false) {
            Ok(f) => Ok(f),
            Err(SinTraduccion::Fallo(codigo)) => {
                self.s.cr2 = lineal;
                self.s_sucio = true;
                self.excepcion(VECTOR_PF, Some(codigo));
                Err(Corte::Excepcion)
            }
            Err(SinTraduccion::Tabla(d)) => Err(Corte::Imposible(format!(
                "la traducción de {:#x} pasa por una tabla de páginas fuera de la memoria ({:#x})",
                lineal, d
            ))),
        }
    }

    /// Los uno o dos trozos físicos de un acceso de `n` bytes.
    fn trozos(&mut self, lineal: u64, n: u8, escritura: bool) -> Result<[(u64, usize); 2], Corte> {
        let primero = (PAGINA - lineal % PAGINA).min(u64::from(n));
        let a = self.traducir(lineal, escritura)?;
        let resto = u64::from(n) - primero;
        let b = if resto > 0 { self.traducir(lineal.wrapping_add(primero), escritura)? } else { 0 };
        Ok([(a, primero as usize), (b, resto as usize)])
    }

    fn leer_mem(&mut self, lineal: u64, n: u8) -> Result<u64, Corte> {
        let trozos = self.trozos(lineal, n, false)?;
        let mut datos = [0u8; 8];
        let mut i = 0;
        for (fisica, largo) in trozos {
            if largo > 0 {
                self.placa.fisica_leer(self.id, fisica, &mut datos[i..i + largo]);
                i += largo;
            }
        }
        Ok(u64::from_le_bytes(datos) & mascara(n))
    }

    fn escribir_mem(&mut self, lineal: u64, n: u8, valor: u64) -> Result<(), Corte> {
        let trozos = self.trozos(lineal, n, true)?;
        let datos = valor.to_le_bytes();
        let mut i = 0;
        for (fisica, largo) in trozos {
            if largo > 0 {
                self.placa.fisica_escribir(self.id, fisica, &datos[i..i + largo]);
                i += largo;
            }
        }
        Ok(())
    }

    /// Los bytes de la instrucción en CS:RIP (hasta 15, los que se puedan leer).
    pub fn instruccion(&mut self) -> ([u8; 15], usize) {
        let mut bytes = [0u8; 15];
        let inicio = self.lineal(Segmento::Cs, self.g.rip);
        let mut n = 0;
        while n < bytes.len() {
            let l = inicio.wrapping_add(n as u64);
            let largo = ((PAGINA - l % PAGINA) as usize).min(bytes.len() - n);
            let Ok(fisica) = traducir(&self.placa.ram, &self.s, l, false, true) else {
                break;
            };
            if crate::interfaz::MemoriaInvitado::leer(&*self.placa.ram, fisica, &mut bytes[n..n + largo]).is_err() {
                break;
            }
            n += largo;
        }
        (bytes, n)
    }

    /// Decodifica la instrucción que causó la salida.
    fn decodificar_actual(&mut self) -> Result<Instruccion, String> {
        let modo = self.modo();
        let mut d = DetalleSalida::default();
        // SEGURIDAD: estructura `repr(C)` de enteros.
        let destino = unsafe {
            core::slice::from_raw_parts_mut((&mut d as *mut DetalleSalida).cast::<u8>(), core::mem::size_of::<DetalleSalida>())
        };
        // Los bytes de la decodificación asistida, si el procesador los dio.
        if self.pv.leer_estado(estado::SALIDA, destino).is_ok() {
            let n = (d.bytes_instruccion as usize).min(15);
            if let Some(i) = decodificar(&d.instruccion[..n], modo) {
                return Ok(i);
            }
        }
        let (bytes, n) = self.instruccion();
        decodificar(&bytes[..n], modo).ok_or_else(|| format!("instrucción sin emular: {:02x?}", &bytes[..n]))
    }

    pub fn atender_mmio(&mut self, info1: u64, fisica: u64) -> Result<(), String> {
        const EJECUCION: u64 = 1 << 4;
        const AL_RECORRER: u64 = 1 << 33;
        if info1 & AL_RECORRER != 0 {
            return Err(self.volcado(&format!("tablas de páginas fuera de la memoria en {:#x}", fisica)));
        }
        if info1 & EJECUCION != 0 {
            return Err(self.volcado(&format!("el invitado ejecuta fuera de su memoria ({:#x})", fisica)));
        }
        if self.placa.ram.contiene(fisica) {
            return Err(self.volcado(&format!("fallo de la tabla anidada sin resolver sobre memoria en {:#x} (código {:#x})", fisica, info1)));
        }
        let i = match self.decodificar_actual() {
            Ok(i) => i,
            Err(e) => return Err(self.volcado(&format!("acceso a {:#x}: {}", fisica, e))),
        };
        let r = match i.operacion {
            Operacion::CadenaMover | Operacion::CadenaGuardar | Operacion::CadenaCargar => self.cadena(&i),
            Operacion::LeerControl | Operacion::EscribirControl | Operacion::LeerDepuracion | Operacion::EscribirDepuracion => {
                Err(Corte::Imposible(String::from("instrucción sin operando en memoria")))
            }
            _ => self.con_memoria(&i, fisica),
        };
        match r {
            Ok(()) | Err(Corte::Excepcion) => Ok(()),
            Err(Corte::Imposible(e)) => Err(self.volcado(&format!("acceso a {:#x}: {}", fisica, e))),
        }
    }

    fn direccion_efectiva(&self, d: &Direccion, i: &Instruccion) -> u64 {
        let mut o = d.desplazamiento as u64;
        if let Some(b) = d.base {
            o = o.wrapping_add(self.reg(b));
        }
        if let Some((r, escala)) = d.indice {
            o = o.wrapping_add(self.reg(r).wrapping_mul(u64::from(escala)));
        }
        if d.rip {
            o = o.wrapping_add(self.g.rip.wrapping_add(u64::from(i.largo)));
        }
        o & mascara(i.tamano_direccion)
    }

    fn operando(&mut self, o: Operando, lineal: u64, tamano: u8) -> Result<u64, Corte> {
        Ok(match o {
            Operando::Registro { n, alto } => (self.reg(n) >> if alto { 8 } else { 0 }) & mascara(tamano),
            Operando::Memoria(_) => self.leer_mem(lineal, tamano)?,
            Operando::Inmediato(v) => v & mascara(tamano),
            Operando::Ninguno => 0,
        })
    }

    fn guardar(&mut self, o: Operando, lineal: u64, tamano: u8, valor: u64) -> Result<(), Corte> {
        match o {
            Operando::Registro { n, alto } => self.fijar_reg(n, alto, tamano, valor),
            Operando::Memoria(_) => self.escribir_mem(lineal, tamano, valor)?,
            Operando::Inmediato(_) | Operando::Ninguno => {}
        }
        Ok(())
    }

    fn banderas(&mut self, mascara: u64, valor: u64) {
        self.g.rflags = (self.g.rflags & !mascara) | (valor & mascara);
        self.g_sucio = true;
    }

    /// Una instrucción con un operando en memoria.
    fn con_memoria(&mut self, i: &Instruccion, fisica: u64) -> Result<(), Corte> {
        let d = match (i.destino, i.fuente) {
            (Operando::Memoria(d), _) | (_, Operando::Memoria(d)) => d,
            _ => return Err(Corte::Imposible(format!("la instrucción {:?} no tiene operando en memoria", i.operacion))),
        };
        let mut desplazamiento = self.direccion_efectiva(&d, i);
        let t = i.tamano;
        // Las pruebas de bit con índice en registro llegan más allá del operando.
        if let (Operacion::Bit(_), Operando::Registro { n, .. }) = (i.operacion, i.fuente) {
            let indice = extender_signo(self.reg(n) & mascara(t), t) as i64;
            let palabras = indice.div_euclid(i64::from(t) * 8);
            desplazamiento = desplazamiento.wrapping_add((palabras * i64::from(t)) as u64) & mascara(i.tamano_direccion);
        }
        let lineal = self.lineal(d.segmento, desplazamiento);
        let destino_en_memoria = matches!(i.destino, Operando::Memoria(_));
        let tamano_en_memoria = if destino_en_memoria { t } else { i.tamano_fuente };
        let escribe = destino_en_memoria
            && !matches!(i.operacion, Operacion::Probar | Operacion::Aritmetica(Aritmetica::Comparar) | Operacion::Bit(Bit::Probar));
        let trozos = self.trozos(lineal, tamano_en_memoria, escribe)?;
        if !trozos.iter().any(|&(f, n)| n > 0 && f / PAGINA == fisica / PAGINA) {
            return Err(Corte::Imposible(format!(
                "la dirección que dice la instrucción ({:#x}, física {:#x}) no es la del fallo",
                lineal, trozos[0].0
            )));
        }
        let cf = self.g.rflags & RFLAGS_CF;
        match i.operacion {
            Operacion::Mover | Operacion::ExtenderCero => {
                let v = self.operando(i.fuente, lineal, i.tamano_fuente)?;
                self.guardar(i.destino, lineal, t, v)?;
            }
            Operacion::ExtenderSigno => {
                let v = self.operando(i.fuente, lineal, i.tamano_fuente)?;
                self.guardar(i.destino, lineal, t, extender_signo(v, i.tamano_fuente) & mascara(t))?;
            }
            Operacion::Aritmetica(op) => {
                let a = self.operando(i.destino, lineal, t)?;
                let b = self.operando(i.fuente, lineal, t)?;
                let (r, f) = operar(op, a, b, cf, t);
                if op != Aritmetica::Comparar {
                    self.guardar(i.destino, lineal, t, r)?;
                }
                self.banderas(ARITMETICOS, f);
            }
            Operacion::Probar => {
                let a = self.operando(i.destino, lineal, t)?;
                let b = self.operando(i.fuente, lineal, t)?;
                self.banderas(ARITMETICOS, banderas_de(a & b, t));
            }
            Operacion::Intercambiar => {
                let a = self.operando(i.destino, lineal, t)?;
                let b = self.operando(i.fuente, lineal, t)?;
                self.guardar(i.destino, lineal, t, b)?;
                self.guardar(i.fuente, lineal, t, a)?;
            }
            Operacion::IntercambiarSumar => {
                let a = self.operando(i.destino, lineal, t)?;
                let b = self.operando(i.fuente, lineal, t)?;
                let (r, f) = operar(Aritmetica::Suma, a, b, 0, t);
                self.guardar(i.destino, lineal, t, r)?;
                self.guardar(i.fuente, lineal, t, a)?;
                self.banderas(ARITMETICOS, f);
            }
            Operacion::CompararIntercambiar => {
                let a = self.operando(i.destino, lineal, t)?;
                let acumulador = self.g.rax & mascara(t);
                let (_, f) = operar(Aritmetica::Comparar, acumulador, a, 0, t);
                if acumulador == a {
                    let b = self.operando(i.fuente, lineal, t)?;
                    self.guardar(i.destino, lineal, t, b)?;
                } else {
                    self.fijar_reg(0, false, t, a);
                }
                self.banderas(ARITMETICOS, f);
            }
            Operacion::Negar => {
                let a = self.operando(i.destino, lineal, t)?;
                let (r, f) = operar(Aritmetica::Resta, 0, a, 0, t);
                self.guardar(i.destino, lineal, t, r)?;
                self.banderas(ARITMETICOS, f);
            }
            Operacion::Invertir => {
                let a = self.operando(i.destino, lineal, t)?;
                self.guardar(i.destino, lineal, t, !a & mascara(t))?;
            }
            Operacion::Incrementar | Operacion::Decrementar => {
                let a = self.operando(i.destino, lineal, t)?;
                let op = if i.operacion == Operacion::Incrementar { Aritmetica::Suma } else { Aritmetica::Resta };
                let (r, f) = operar(op, a, 1, 0, t);
                self.guardar(i.destino, lineal, t, r)?;
                self.banderas(ARITMETICOS & !RFLAGS_CF, f);
            }
            Operacion::Bit(op) => {
                let indice = self.operando(i.fuente, lineal, t)? % (u64::from(t) * 8);
                let a = self.operando(i.destino, lineal, t)?;
                let b = 1u64 << indice;
                let nuevo = match op {
                    Bit::Probar => None,
                    Bit::Poner => Some(a | b),
                    Bit::Quitar => Some(a & !b),
                    Bit::Invertir => Some(a ^ b),
                };
                if let Some(n) = nuevo {
                    self.guardar(i.destino, lineal, t, n)?;
                }
                self.banderas(RFLAGS_CF, u64::from(a & b != 0));
            }
            _ => return Err(Corte::Imposible(format!("la operación {:?} no va con memoria", i.operacion))),
        }
        let siguiente = self.rip_mas(u64::from(i.largo));
        self.avanzar(siguiente);
        Ok(())
    }

    /// Avanza un registro de cadena según el tamaño de dirección.
    fn avanzar_indice(&mut self, n: u8, tamano_direccion: u8, paso: i64) {
        let v = self.reg(n).wrapping_add(paso as u64);
        self.fijar_reg(n, false, tamano_direccion, v);
    }

    fn paso(&self, tamano: u8) -> i64 {
        if self.g.rflags & RFLAGS_DF != 0 { -i64::from(tamano) } else { i64::from(tamano) }
    }

    fn cadena(&mut self, i: &Instruccion) -> Result<(), Corte> {
        let (t, ad) = (i.tamano, i.tamano_direccion);
        let mut cuenta = if i.repetir { self.reg(1) & mascara(ad) } else { 1 };
        let mut hechos = 0;
        let paso = self.paso(t);
        while cuenta > 0 && hechos < TANDA {
            let fuente = self.lineal(i.segmento_cadena, self.reg(6) & mascara(ad));
            let destino = self.lineal(Segmento::Es, self.reg(7) & mascara(ad));
            match i.operacion {
                Operacion::CadenaMover => {
                    let v = self.leer_mem(fuente, t)?;
                    self.escribir_mem(destino, t, v)?;
                    self.avanzar_indice(6, ad, paso);
                    self.avanzar_indice(7, ad, paso);
                }
                Operacion::CadenaGuardar => {
                    let v = self.g.rax & mascara(t);
                    self.escribir_mem(destino, t, v)?;
                    self.avanzar_indice(7, ad, paso);
                }
                _ => {
                    let v = self.leer_mem(fuente, t)?;
                    self.fijar_reg(0, false, t, v);
                    self.avanzar_indice(6, ad, paso);
                }
            }
            cuenta -= 1;
            hechos += 1;
            if i.repetir {
                self.fijar_reg(1, false, ad, cuenta);
            }
        }
        if cuenta == 0 {
            let siguiente = self.rip_mas(u64::from(i.largo));
            self.avanzar(siguiente);
        }
        Ok(())
    }

    pub fn atender_puertos(&mut self, info1: u64, siguiente: u64) -> Result<(), String> {
        let entrada = info1 & 1 != 0;
        let cadena = info1 & (1 << 2) != 0;
        let repetida = info1 & (1 << 3) != 0;
        let tamano: u8 = if info1 & (1 << 4) != 0 {
            1
        } else if info1 & (1 << 5) != 0 {
            2
        } else {
            4
        };
        let puerto = (info1 >> 16) as u16;
        if !cadena {
            if entrada {
                let v = self.placa.puerto_leer(puerto, tamano);
                self.fijar_reg(0, false, tamano, u64::from(v));
            } else {
                self.placa.puerto_escribir(puerto, tamano, self.g.rax as u32);
            }
            self.avanzar(siguiente);
            return Ok(());
        }
        let ad: u8 = if info1 & (1 << 7) != 0 {
            2
        } else if info1 & (1 << 8) != 0 {
            4
        } else {
            8
        };
        // OUTS admite prefijo de segmento; INS siempre escribe en ES.
        let segmento = if entrada {
            Segmento::Es
        } else {
            let (bytes, n) = self.instruccion();
            bytes[..n]
                .iter()
                .take_while(|b| !matches!(b, 0x6E | 0x6F))
                .fold(Segmento::Ds, |s, b| match b {
                    0x26 => Segmento::Es,
                    0x2E => Segmento::Cs,
                    0x36 => Segmento::Ss,
                    0x3E => Segmento::Ds,
                    0x64 => Segmento::Fs,
                    0x65 => Segmento::Gs,
                    _ => s,
                })
        };
        let indice = if entrada { 7 } else { 6 };
        let mut cuenta = if repetida { self.reg(1) & mascara(ad) } else { 1 };
        let mut hechos = 0;
        let paso = self.paso(tamano);
        while cuenta > 0 && hechos < TANDA {
            let lineal = self.lineal(segmento, self.reg(indice) & mascara(ad));
            let r = if entrada {
                // Se comprueba el destino antes de sacar el dato del puerto.
                self.trozos(lineal, tamano, true).and_then(|_| {
                    let v = self.placa.puerto_leer(puerto, tamano);
                    self.escribir_mem(lineal, tamano, u64::from(v))
                })
            } else {
                self.leer_mem(lineal, tamano).map(|v| self.placa.puerto_escribir(puerto, tamano, v as u32))
            };
            match r {
                Ok(()) => {}
                Err(Corte::Excepcion) => return Ok(()),
                Err(Corte::Imposible(e)) => return Err(self.volcado(&format!("cadena de puertos: {}", e))),
            }
            self.avanzar_indice(indice, ad, paso);
            cuenta -= 1;
            hechos += 1;
            if repetida {
                self.fijar_reg(1, false, ad, cuenta);
            }
        }
        if cuenta == 0 {
            self.avanzar(siguiente);
        }
        Ok(())
    }

    pub fn atender_cr8(&mut self, s: SalidaInvitado) -> Result<(), String> {
        let gpr = match self.gpr_de_control(s.info1) {
            Some(g) => g,
            None => return Err(self.volcado("escritura de CR8 con una instrucción sin reconocer")),
        };
        let valor = self.reg(gpr);
        if valor > 15 {
            self.excepcion(VECTOR_GP, Some(0));
            return Ok(());
        }
        self.placa.tejido.fijar_cr8(self.id, valor);
        self.avanzar(s.rip_siguiente);
        Ok(())
    }

    /// El registro general de un `MOV` con CR o DR.
    fn gpr_de_control(&mut self, info1: u64) -> Option<u8> {
        // Con decodificación asistida, EXITINFO1 trae el bit 63 y el registro.
        if info1 & (1 << 63) != 0 {
            return Some((info1 & 15) as u8);
        }
        match self.decodificar_actual().ok()? {
            Instruccion { operacion: Operacion::LeerControl | Operacion::LeerDepuracion, destino: Operando::Registro { n, .. }, .. } => Some(n),
            Instruccion { operacion: Operacion::EscribirControl | Operacion::EscribirDepuracion, fuente: Operando::Registro { n, .. }, .. } => Some(n),
            _ => None,
        }
    }

    pub fn atender_dr(&mut self, s: SalidaInvitado) -> Result<(), String> {
        let escritura = s.codigo >= salida::ESCRIBIR_DR;
        let mut n = (s.codigo - if escritura { salida::ESCRIBIR_DR } else { salida::LEER_DR }) as usize;
        let Some(gpr) = self.gpr_de_control(s.info1) else {
            return Err(self.volcado("acceso a DR con una instrucción sin reconocer"));
        };
        // DR4 y DR5 son DR6 y DR7 salvo con CR4.DE.
        if n == 4 || n == 5 {
            if self.s.cr4 & (1 << 3) != 0 {
                self.excepcion(VECTOR_UD, None);
                return Ok(());
            }
            n += 2;
        }
        if n > 7 {
            self.excepcion(VECTOR_UD, None);
            return Ok(());
        }
        let ancho = if self.modo() == Modo::Bits64 { 8 } else { 4 };
        if escritura {
            let v = self.reg(gpr) & mascara(ancho);
            if n >= 6 && v >> 32 != 0 {
                self.excepcion(VECTOR_GP, Some(0));
                return Ok(());
            }
            match n {
                0..=3 => self.dr[n] = v,
                6 => {
                    self.s.dr6 = v;
                    self.s_sucio = true;
                }
                _ => {
                    self.dr7 = v | 0x400;
                    self.s.dr7 = self.dr7;
                    self.s_sucio = true;
                }
            }
        } else {
            let v = match n {
                0..=3 => self.dr[n],
                6 => self.s.dr6,
                _ => self.dr7,
            };
            self.fijar_reg(gpr, false, ancho, v);
        }
        self.avanzar(s.rip_siguiente);
        Ok(())
    }
}
