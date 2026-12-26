//! Ejecución de las tablas de órdenes. Nunca queda en un ciclo: hay tope de
//! instrucciones, de tiempo y de llamadas anidadas, y todo fallo trae el
//! rastro de las últimas instrucciones con sus accesos a registros.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;

use crate::interfaz::{Falla, R, Registros};

use super::instruccion::{
    CASO, Condicion, DESPLAZAMIENTOS, Espacio, FIN_DE_CASOS, Instruccion, Lector, MASCARAS, Operacion,
    Operando,
};
use super::{Atom, Imagen};

/// Topes de una orden entera, con las tablas que llame.
const MAX_INSTRUCCIONES: u32 = 4_000_000;
const MAX_NANOSEGUNDOS: i64 = 5_000_000_000;
const MAX_ANIDADAS: u32 = 16;
/// Cada cuántas instrucciones se mira el reloj.
const CADA_CUANTO_RELOJ: u32 = 256;
/// Palabras del espacio de parámetros que ve el intérprete: un índice es de un
/// byte y cada llamada anidada lo desplaza.
const PALABRAS_PARAMETROS: usize = 1024;
/// Lo que se lee de un índice fuera de su espacio.
const BASURA: u32 = 0xCDCD_CDCD;
const RASTRO: usize = 24;

/// Índices del espacio de trabajo que no son memoria.
mod especial {
    pub const COCIENTE: u32 = 0x40;
    pub const RESTO: u32 = 0x41;
    pub const BLOQUE_DATOS: u32 = 0x42;
    pub const CORRIMIENTO: u32 = 0x43;
    pub const BIT: u32 = 0x44;
    pub const SIN_BIT: u32 = 0x45;
    pub const BASE_MARCADOR: u32 = 0x46;
    pub const ATRIBUTOS: u32 = 0x47;
    pub const BLOQUE_REGISTROS: u32 = 0x48;
}

#[derive(Clone, Copy)]
struct Acceso {
    registro: u32,
    valor: u32,
    escritura: bool,
}

#[derive(Clone, Copy, Default)]
struct Paso {
    tabla: usize,
    en: usize,
    codigo: u8,
    accesos: [Option<Acceso>; 3],
}

/// Lo que comparten la tabla pedida y las que llame.
struct Maquina<'a> {
    rom: &'a [u8],
    maestra_ordenes: usize,
    maestra_datos: usize,
    indirectos: &'a [u16; 256],
    marcador: &'a mut [u32],
    regs: &'a dyn Registros,
    parametros: Vec<u32>,

    bloque_datos: usize,
    bloque_registros: u32,
    base_marcador: u32,
    /// Cociente y resto, o mitad baja y alta.
    divmul: [u32; 2],
    atributos: u32,
    corrimiento: u32,
    /// 0: registros directos; otro: programa de E/S indirecta.
    puerto: u16,
    igual: bool,
    mayor: bool,

    instrucciones: u32,
    inicio_ns: i64,
    anidadas: u32,
    rastro: [Paso; RASTRO],
    ultimo: usize,
}

pub(super) fn ejecutar(atom: &mut Atom, regs: &dyn Registros, indice: usize, parametros: &mut [u32]) -> R<()> {
    let mut espacio = vec![0u32; PALABRAS_PARAMETROS.max(parametros.len())];
    espacio[..parametros.len()].copy_from_slice(parametros);
    let mut m = Maquina {
        rom: &atom.rom,
        maestra_ordenes: atom.ordenes,
        maestra_datos: atom.datos,
        indirectos: &atom.indirectos,
        marcador: &mut atom.marcador,
        regs,
        parametros: espacio,
        bloque_datos: 0,
        bloque_registros: 0,
        base_marcador: 0,
        divmul: [0; 2],
        atributos: 0,
        corrimiento: 0,
        puerto: 0,
        igual: false,
        mayor: false,
        instrucciones: 0,
        inicio_ns: biblioteca::tiempo::monotonico(),
        anidadas: 0,
        rastro: [Paso::default(); RASTRO],
        ultimo: 0,
    };
    let resultado = m.tabla(indice, 0);
    let largo = parametros.len();
    parametros.copy_from_slice(&m.parametros[..largo]);
    resultado.map_err(|f| Falla::nueva(alloc::format!("{}\n{}", f, m.informe_rastro())))
}

impl Maquina<'_> {
    fn entrada(&self, maestra: usize, indice: usize) -> R<usize> {
        let imagen = Imagen(self.rom);
        let cuantas = usize::from(imagen.u16(maestra)?).saturating_sub(4) / 2;
        if indice >= cuantas {
            return Ok(0);
        }
        imagen.u16(maestra + 4 + 2 * indice).map(usize::from)
    }

    /// Ejecuta la tabla `indice`, cuyos parámetros empiezan en la palabra `base`.
    fn tabla(&mut self, indice: usize, base: usize) -> R<()> {
        let inicio = self.entrada(self.maestra_ordenes, indice)?;
        if inicio == 0 {
            // Llamar a una tabla que la imagen no trae no hace nada.
            return Ok(());
        }
        if self.anidadas >= MAX_ANIDADAS {
            return Err(Falla::nueva(alloc::format!("más de {} tablas anidadas", MAX_ANIDADAS)));
        }
        let imagen = Imagen(self.rom);
        let largo = usize::from(imagen.u16(inicio)?);
        let palabras_trabajo = usize::from(imagen.u8(inicio + 4)?);
        let palabras_propias = usize::from(imagen.u8(inicio + 5)? & 0x7F) / 4;
        let fin = inicio + largo;
        let mut trabajo = vec![0u32; palabras_trabajo];
        let mut en = inicio + 6;
        self.anidadas += 1;
        loop {
            if en >= fin || en >= self.rom.len() {
                return Err(Falla::nueva(alloc::format!(
                    "la tabla {} sigue en {:#x}, fuera de sus {} bytes",
                    indice, en, largo
                )));
            }
            self.contar()?;
            self.ultimo = (self.ultimo + 1) % RASTRO;
            self.rastro[self.ultimo] =
                Paso { tabla: indice, en, codigo: imagen.u8(en)?, accesos: [None; 3] };
            let mut lector = Lector { imagen, en };
            let instruccion = lector.instruccion()?;
            en = lector.en;
            match instruccion {
                Instruccion::Calculo { op, destino, origen, extra } => {
                    self.calcular(&mut trabajo, base, op, destino, origen, extra)?;
                }
                Instruccion::Puerto(puerto) => {
                    if puerto > 0x7F || (puerto != 0 && self.indirectos[usize::from(puerto)] == 0) {
                        return Err(Falla::nueva(alloc::format!(
                            "puerto de E/S indirecta {} sin programa",
                            puerto
                        )));
                    }
                    self.puerto = puerto;
                }
                Instruccion::PuertoNoSoportado(codigo) => {
                    return Err(Falla::nueva(alloc::format!(
                        "la tabla pide registros por PCI o por puertos del sistema (código {}), que esta gráfica no usa",
                        codigo
                    )));
                }
                Instruccion::BloqueRegistros(bloque) => self.bloque_registros = u32::from(bloque),
                Instruccion::BaseMarcador(origen) => {
                    self.base_marcador = self.valor(&mut trabajo, base, origen)?;
                }
                Instruccion::Selector { origen, casos } => {
                    let buscado = self.valor(&mut trabajo, base, origen)?;
                    let mut lista = Lector { imagen, en: casos };
                    while imagen.u16(lista.en)? != FIN_DE_CASOS {
                        // El descifrado ya comprobó las marcas.
                        debug_assert!(imagen.u8(lista.en)? == CASO);
                        lista.u8()?;
                        let caso = lista.inmediato(origen.alineacion)?;
                        let destino = lista.u16()?;
                        if caso == buscado {
                            en = inicio + usize::from(destino);
                            break;
                        }
                    }
                }
                Instruccion::Saltar(condicion, destino) => {
                    let salta = match condicion {
                        Condicion::Siempre => true,
                        Condicion::Igual => self.igual,
                        Condicion::Distinto => !self.igual,
                        Condicion::Mayor => self.mayor,
                        Condicion::MayorOIgual => self.mayor || self.igual,
                        Condicion::Menor => !(self.mayor || self.igual),
                        Condicion::MenorOIgual => !self.mayor,
                    };
                    if salta {
                        en = inicio + usize::from(destino);
                    }
                }
                Instruccion::EsperarMs(ms) => {
                    self.regs.pausa_us(u64::from(ms) * 1000);
                    self.mirar_reloj()?;
                }
                Instruccion::EsperarUs(us) => self.regs.pausa_us(u64::from(us)),
                Instruccion::Llamar(otra) => self.tabla(usize::from(otra), base + palabras_propias)?,
                Instruccion::BloqueDatos(bloque) => {
                    self.bloque_datos = match bloque {
                        0 => 0,
                        255 => inicio,
                        _ => self.entrada(self.maestra_datos, usize::from(bloque))?,
                    };
                }
                Instruccion::Nada => {}
                Instruccion::Fin => break,
            }
        }
        self.anidadas -= 1;
        Ok(())
    }

    fn contar(&mut self) -> R<()> {
        self.instrucciones += 1;
        if self.instrucciones > MAX_INSTRUCCIONES {
            return Err(Falla::nueva(alloc::format!(
                "pasó de {} instrucciones: la tabla no termina",
                MAX_INSTRUCCIONES
            )));
        }
        if self.instrucciones % CADA_CUANTO_RELOJ == 0 {
            self.mirar_reloj()?;
        }
        Ok(())
    }

    fn mirar_reloj(&self) -> R<()> {
        let pasado = biblioteca::tiempo::monotonico().saturating_sub(self.inicio_ns);
        if pasado > MAX_NANOSEGUNDOS {
            return Err(Falla::nueva(alloc::format!(
                "pasaron {} ms sin terminar ({} instrucciones): la tabla espera algo que no llega",
                pasado / 1_000_000,
                self.instrucciones
            )));
        }
        Ok(())
    }

    fn calcular(
        &mut self,
        trabajo: &mut [u32],
        base: usize,
        op: Operacion,
        destino: Operando,
        origen: Option<Operando>,
        extra: u32,
    ) -> R<()> {
        use Operacion as O;
        let alineacion = usize::from(destino.alineacion);
        let (mascara, corrida) = (MASCARAS[alineacion], DESPLAZAMIENTOS[alineacion]);
        // Mover una palabra entera no lee el destino: leer un registro puede tener efectos.
        let crudo = if op == O::Mover && destino.alineacion == 0 {
            BASURA
        } else {
            self.crudo(trabajo, base, destino)?
        };
        let a = (crudo & mascara) >> corrida;
        let b = match origen {
            Some(o) => self.valor(trabajo, base, o)?,
            None => 0,
        };
        let resultado = match op {
            O::Mover => b,
            O::Y => a & b,
            O::O => a | b,
            O::OExclusivo => a ^ b,
            O::Sumar => a.wrapping_add(b),
            O::Restar => a.wrapping_sub(b),
            O::Mascara => (a & extra) | b,
            O::Borrar => 0,
            O::CorrerIzquierda => a.checked_shl(extra).unwrap_or(0),
            O::CorrerDerecha => a.checked_shr(extra).unwrap_or(0),
            O::CorrerPalabraIzquierda => (crudo.checked_shl(b).unwrap_or(0) & mascara) >> corrida,
            O::CorrerPalabraDerecha => (crudo.checked_shr(b).unwrap_or(0) & mascara) >> corrida,
            O::Comparar => {
                self.igual = a == b;
                self.mayor = a > b;
                return Ok(());
            }
            O::Probar => {
                self.igual = a & b == 0;
                return Ok(());
            }
            O::Multiplicar => {
                self.divmul[0] = a.wrapping_mul(b);
                return Ok(());
            }
            O::Dividir => {
                self.divmul = [a.checked_div(b).unwrap_or(0), a.checked_rem(b).unwrap_or(0)];
                return Ok(());
            }
            O::Multiplicar64 => {
                let producto = u64::from(a) * u64::from(b);
                self.divmul = [producto as u32, (producto >> 32) as u32];
                return Ok(());
            }
            O::Dividir64 => {
                let dividendo = u64::from(a) | (u64::from(self.divmul[1]) << 32);
                let cociente = dividendo.checked_div(u64::from(b)).unwrap_or(0);
                self.divmul = [cociente as u32, (cociente >> 32) as u32];
                return Ok(());
            }
        };
        let nuevo = (resultado.wrapping_shl(corrida) & mascara) | (crudo & !mascara);
        self.guardar(trabajo, base, destino, nuevo)
    }

    /// El valor de un operando, ya recortado a su parte de la palabra.
    fn valor(&mut self, trabajo: &mut [u32], base: usize, o: Operando) -> R<u32> {
        let crudo = self.crudo(trabajo, base, o)?;
        if o.espacio == Espacio::Inmediato {
            // Un inmediato ya viene del ancho justo.
            return Ok(crudo);
        }
        let a = usize::from(o.alineacion);
        Ok((crudo & MASCARAS[a]) >> DESPLAZAMIENTOS[a])
    }

    /// La palabra entera de un operando.
    fn crudo(&mut self, trabajo: &mut [u32], base: usize, o: Operando) -> R<u32> {
        let i = o.indice;
        Ok(match o.espacio {
            Espacio::Registro => {
                let registro = i + self.bloque_registros;
                let valor = if self.puerto == 0 {
                    self.regs.leer_absoluto(registro)
                } else {
                    self.indirecto(self.puerto, registro, 0)?
                };
                self.anotar(registro, valor, false);
                valor
            }
            Espacio::Parametros => self.parametros.get(base + i as usize).copied().unwrap_or(BASURA),
            Espacio::Trabajo => match i {
                especial::COCIENTE => self.divmul[0],
                especial::RESTO => self.divmul[1],
                especial::BLOQUE_DATOS => self.bloque_datos as u32,
                especial::CORRIMIENTO => self.corrimiento,
                especial::BIT => 1u32.wrapping_shl(self.corrimiento),
                especial::SIN_BIT => !1u32.wrapping_shl(self.corrimiento),
                especial::BASE_MARCADOR => self.base_marcador,
                especial::ATRIBUTOS => self.atributos,
                especial::BLOQUE_REGISTROS => self.bloque_registros,
                _ => trabajo.get(i as usize).copied().unwrap_or(BASURA),
            },
            Espacio::Marcador => {
                let en = self.palabra_marcador(i)?;
                self.marcador[en]
            }
            Espacio::Datos => Imagen(self.rom).u32(self.bloque_datos + i as usize)?,
            Espacio::Inmediato => i,
            // Las gráficas de esta generación no tienen PLL ni controlador de
            // memoria por índice: esas lecturas dan cero.
            Espacio::Pll | Espacio::Mc => 0,
        })
    }

    fn guardar(&mut self, trabajo: &mut [u32], base: usize, o: Operando, valor: u32) -> R<()> {
        let i = o.indice;
        match o.espacio {
            Espacio::Registro => {
                let registro = i + self.bloque_registros;
                self.anotar(registro, valor, true);
                if self.puerto == 0 {
                    // El registro 0 es el índice indirecto y las tablas lo dan en palabras.
                    let valor = if registro == 0 { valor << 2 } else { valor };
                    self.regs.escribir_absoluto(registro, valor);
                } else {
                    // El programa de escritura de un puerto lleva el bit 7 en su número.
                    self.indirecto(self.puerto | 0x80, registro, valor)?;
                }
            }
            Espacio::Parametros => {
                if let Some(p) = self.parametros.get_mut(base + i as usize) {
                    *p = valor;
                }
            }
            Espacio::Trabajo => match i {
                especial::COCIENTE => self.divmul[0] = valor,
                especial::RESTO => self.divmul[1] = valor,
                especial::BLOQUE_DATOS => self.bloque_datos = valor as usize,
                especial::CORRIMIENTO => self.corrimiento = valor,
                especial::BIT | especial::SIN_BIT => {}
                especial::BASE_MARCADOR => self.base_marcador = valor,
                especial::ATRIBUTOS => self.atributos = valor,
                especial::BLOQUE_REGISTROS => self.bloque_registros = valor,
                _ => {
                    if let Some(p) = trabajo.get_mut(i as usize) {
                        *p = valor;
                    }
                }
            },
            Espacio::Marcador => {
                let en = self.palabra_marcador(i)?;
                self.marcador[en] = valor;
            }
            Espacio::Pll | Espacio::Mc => {}
            Espacio::Datos | Espacio::Inmediato => {
                return Err(Falla::nueva("la tabla escribe en datos de la imagen o en un inmediato"));
            }
        }
        Ok(())
    }

    fn palabra_marcador(&self, indice: u32) -> R<usize> {
        let en = (self.base_marcador / 4) as usize + indice as usize;
        if en < self.marcador.len() {
            Ok(en)
        } else {
            Err(Falla::nueva(alloc::format!(
                "la tabla toca la palabra {:#x} del marcador, que mide {:#x}",
                en,
                self.marcador.len()
            )))
        }
    }

    /// Corre un programa de E/S indirecta: arma en `t` una palabra con partes
    /// del índice, del dato y de los atributos, y lee o escribe registros.
    fn indirecto(&mut self, programa: u16, indice: u32, dato: u32) -> R<u32> {
        let inicio = usize::from(self.indirectos[usize::from(programa & 0xFF)]);
        if inicio == 0 {
            return Err(Falla::nueva(alloc::format!("E/S indirecta {:#x} sin programa", programa)));
        }
        let mut lector = Lector { imagen: Imagen(self.rom), en: inicio };
        let mut t = BASURA;
        loop {
            self.contar()?;
            let codigo = lector.u8()?;
            match codigo {
                0 => {}
                2 => t = self.regs.leer_absoluto(u32::from(lector.u16()?)),
                3 => {
                    let registro = u32::from(lector.u16()?);
                    self.anotar(registro, t, true);
                    self.regs.escribir_absoluto(registro, t);
                }
                4..=8 => {
                    let ancho = u32::from(lector.u8()?);
                    let bits = 0xFFFF_FFFFu32.checked_shr(32u32.wrapping_sub(ancho)).unwrap_or(0);
                    // Los tres que copian llevan además de qué bit del origen.
                    let desde = if codigo >= 6 { u32::from(lector.u8()?) } else { 0 };
                    let hacia = u32::from(lector.u8()?);
                    let campo = bits.wrapping_shl(hacia);
                    let fuente = match codigo {
                        6 => indice,
                        7 => self.atributos,
                        8 => dato,
                        _ => 0,
                    };
                    t = match codigo {
                        4 => t & !campo,
                        5 => t | campo,
                        _ => (t & !campo) | ((fuente.wrapping_shr(desde) & bits).wrapping_shl(hacia)),
                    };
                }
                9 => return Ok(t),
                _ => {
                    return Err(Falla::nueva(alloc::format!(
                        "E/S indirecta: código {} en {:#x} desconocido",
                        codigo,
                        lector.en - 1
                    )));
                }
            }
        }
    }

    fn anotar(&mut self, registro: u32, valor: u32, escritura: bool) {
        let paso = &mut self.rastro[self.ultimo];
        if let Some(libre) = paso.accesos.iter_mut().find(|a| a.is_none()) {
            *libre = Some(Acceso { registro, valor, escritura });
        }
    }

    fn informe_rastro(&self) -> String {
        let mut s = alloc::format!("{} instrucciones; las últimas:", self.instrucciones);
        for k in 1..=RASTRO {
            let p = &self.rastro[(self.ultimo + k) % RASTRO];
            if p.en == 0 {
                continue;
            }
            let _ = write!(s, "\n  tabla {} @{:#06x} código {}", p.tabla, p.en, p.codigo);
            for a in p.accesos.iter().flatten() {
                let flecha = if a.escritura { "<-" } else { "->" };
                let _ = write!(s, " [{:#x}] {} {:#x}", a.registro, flecha, a.valor);
            }
        }
        s
    }
}
