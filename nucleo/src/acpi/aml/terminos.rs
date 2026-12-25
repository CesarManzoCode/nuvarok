//! Ejecución de los términos de AML (ACPI 6.x, capítulo 20): control de
//! flujo, definición de objetos con nombre y expresiones.

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use super::analisis::{Flujo, Marco, empieza_nombre};
use super::espacio::IdNodo;
use super::interprete::{Destino, Interprete};
use super::nombres::{NombreAml, texto_segmento};
use super::objetos::{
    CampoBufer, ClaseCampo, Campo, Dato, EstadoPci, Metodo, MutexAml, Objeto, Referencia, Region, prestar,
};
use super::operaciones;
use super::{ErrorAml, MAX_DURACION_WHILE_NS, MAX_ELEMENTOS_PAQUETE, MAX_ESPERA_MS, MAX_VUELTAS_WHILE, Notificacion};

/// Valor de `Revision`: la versión del intérprete (año, mes y día).
const REVISION_INTERPRETE: u64 = 0x2026_1219;

/// Códigos de operación de un byte (ACPI 6.x, 20.3).
mod op {
    pub const ZERO: u8 = 0x00;
    pub const ONE: u8 = 0x01;
    pub const ALIAS: u8 = 0x06;
    pub const NAME: u8 = 0x08;
    pub const BYTE: u8 = 0x0A;
    pub const WORD: u8 = 0x0B;
    pub const DWORD: u8 = 0x0C;
    pub const STRING: u8 = 0x0D;
    pub const QWORD: u8 = 0x0E;
    pub const SCOPE: u8 = 0x10;
    pub const BUFFER: u8 = 0x11;
    pub const PACKAGE: u8 = 0x12;
    pub const VAR_PACKAGE: u8 = 0x13;
    pub const METHOD: u8 = 0x14;
    pub const EXTERNAL: u8 = 0x15;
    pub const EXT: u8 = 0x5B;
    pub const LOCAL0: u8 = 0x60;
    pub const LOCAL7: u8 = 0x67;
    pub const ARG0: u8 = 0x68;
    pub const ARG6: u8 = 0x6E;
    pub const STORE: u8 = 0x70;
    pub const REF_OF: u8 = 0x71;
    pub const ADD: u8 = 0x72;
    pub const CONCAT: u8 = 0x73;
    pub const SUBTRACT: u8 = 0x74;
    pub const INCREMENT: u8 = 0x75;
    pub const DECREMENT: u8 = 0x76;
    pub const MULTIPLY: u8 = 0x77;
    pub const DIVIDE: u8 = 0x78;
    pub const SHIFT_LEFT: u8 = 0x79;
    pub const SHIFT_RIGHT: u8 = 0x7A;
    pub const AND: u8 = 0x7B;
    pub const NAND: u8 = 0x7C;
    pub const OR: u8 = 0x7D;
    pub const NOR: u8 = 0x7E;
    pub const XOR: u8 = 0x7F;
    pub const NOT: u8 = 0x80;
    pub const FIND_SET_LEFT_BIT: u8 = 0x81;
    pub const FIND_SET_RIGHT_BIT: u8 = 0x82;
    pub const DEREF_OF: u8 = 0x83;
    pub const CONCAT_RES: u8 = 0x84;
    pub const MOD: u8 = 0x85;
    pub const NOTIFY: u8 = 0x86;
    pub const SIZE_OF: u8 = 0x87;
    pub const INDEX: u8 = 0x88;
    pub const MATCH: u8 = 0x89;
    pub const CREATE_DWORD_FIELD: u8 = 0x8A;
    pub const CREATE_WORD_FIELD: u8 = 0x8B;
    pub const CREATE_BYTE_FIELD: u8 = 0x8C;
    pub const CREATE_BIT_FIELD: u8 = 0x8D;
    pub const OBJECT_TYPE: u8 = 0x8E;
    pub const CREATE_QWORD_FIELD: u8 = 0x8F;
    pub const LAND: u8 = 0x90;
    pub const LOR: u8 = 0x91;
    pub const LNOT: u8 = 0x92;
    pub const LEQUAL: u8 = 0x93;
    pub const LGREATER: u8 = 0x94;
    pub const LLESS: u8 = 0x95;
    pub const TO_BUFFER: u8 = 0x96;
    pub const TO_DECIMAL_STRING: u8 = 0x97;
    pub const TO_HEX_STRING: u8 = 0x98;
    pub const TO_INTEGER: u8 = 0x99;
    pub const TO_STRING: u8 = 0x9C;
    pub const COPY_OBJECT: u8 = 0x9D;
    pub const MID: u8 = 0x9E;
    pub const CONTINUE: u8 = 0x9F;
    pub const IF: u8 = 0xA0;
    pub const ELSE: u8 = 0xA1;
    pub const WHILE: u8 = 0xA2;
    pub const NOOP: u8 = 0xA3;
    pub const RETURN: u8 = 0xA4;
    pub const BREAK: u8 = 0xA5;
    pub const BREAKPOINT: u8 = 0xCC;
    pub const ONES: u8 = 0xFF;
}

/// Códigos de operación con prefijo `0x5B` (ACPI 6.x, 20.3).
mod ext {
    pub const MUTEX: u8 = 0x01;
    pub const EVENT: u8 = 0x02;
    pub const COND_REF_OF: u8 = 0x12;
    pub const CREATE_FIELD: u8 = 0x13;
    pub const LOAD_TABLE: u8 = 0x1F;
    pub const LOAD: u8 = 0x20;
    pub const STALL: u8 = 0x21;
    pub const SLEEP: u8 = 0x22;
    pub const ACQUIRE: u8 = 0x23;
    pub const SIGNAL: u8 = 0x24;
    pub const WAIT: u8 = 0x25;
    pub const RESET: u8 = 0x26;
    pub const RELEASE: u8 = 0x27;
    pub const FROM_BCD: u8 = 0x28;
    pub const TO_BCD: u8 = 0x29;
    pub const UNLOAD: u8 = 0x2A;
    pub const REVISION: u8 = 0x30;
    pub const DEBUG: u8 = 0x31;
    pub const FATAL: u8 = 0x32;
    pub const TIMER: u8 = 0x33;
    pub const OP_REGION: u8 = 0x80;
    pub const FIELD: u8 = 0x81;
    pub const DEVICE: u8 = 0x82;
    pub const PROCESSOR: u8 = 0x83;
    pub const POWER_RES: u8 = 0x84;
    pub const THERMAL_ZONE: u8 = 0x85;
    pub const INDEX_FIELD: u8 = 0x86;
    pub const BANK_FIELD: u8 = 0x87;
    pub const DATA_REGION: u8 = 0x88;
}

/// Resultado de leer un SuperName.
enum Super {
    Destino(Destino),
    /// Un nombre que no existe (para `CondRefOf`).
    Ausente(NombreAml),
}

/// Operación de dos enteros con destino.
#[derive(Clone, Copy)]
enum Binaria {
    Sumar,
    Restar,
    Multiplicar,
    Modulo,
    DesplazarIzquierda,
    DesplazarDerecha,
    Y,
    NoY,
    O,
    NoO,
    OExclusivo,
}

impl Interprete {
    // --- Listas y control de flujo ------------------------------------------------------

    /// Ejecuta los términos desde la posición actual hasta `fin`.
    pub(super) fn ejecutar_lista(&mut self, m: &mut Marco, fin: usize) -> Result<Flujo, ErrorAml> {
        while m.pc < fin {
            let inicio = m.pc;
            let flujo = match self.instruccion(m, fin) {
                Ok(flujo) => flujo,
                Err(e) => return Err(self.ubicar(e, m, inicio)),
            };
            if !matches!(flujo, Flujo::Seguir) {
                return Ok(flujo);
            }
        }
        if m.pc != fin {
            let e = fallo!(Formato, "un término se pasó del final de su bloque ({:#x} > {:#x})", m.pc, fin);
            return Err(self.ubicar(e, m, fin));
        }
        Ok(Flujo::Seguir)
    }

    /// Ejecuta el cuerpo de un objeto con nombre (Scope, Device…) con su ámbito.
    /// Al cargar una tabla, un error dentro del cuerpo se registra y la carga
    /// sigue después del cuerpo.
    fn ejecutar_bloque(&mut self, m: &mut Marco, ambito: IdNodo, fin: usize) -> Result<(), ErrorAml> {
        let anterior = core::mem::replace(&mut m.ambito, ambito);
        let resultado = self.ejecutar_lista(m, fin);
        m.ambito = anterior;
        let error = match resultado {
            Ok(Flujo::Seguir) => return Ok(()),
            Ok(_) => fallo!(
                Formato,
                "Return, Break o Continue dentro de la definición de {}",
                self.espacio.ruta(ambito)
            ),
            Err(e) => e,
        };
        if m.carga {
            crate::error!(
                "AML: error al cargar {}: {}; la carga sigue después de su definición",
                self.espacio.ruta(ambito),
                error
            );
            m.pc = fin;
            return Ok(());
        }
        Err(error)
    }

    /// Un término de una lista: control de flujo o cualquier otro término
    /// cuyo valor se descarta.
    fn instruccion(&mut self, m: &mut Marco, fin_lista: usize) -> Result<Flujo, ErrorAml> {
        self.comprobar_pila()?;
        match m.mirar()? {
            op::IF => {
                m.pc += 1;
                self.instruccion_if(m, fin_lista)
            }
            op::WHILE => {
                m.pc += 1;
                self.instruccion_while(m, fin_lista)
            }
            op::ELSE => Err(fallo!(Formato, "Else sin If")),
            op::BREAK => {
                m.pc += 1;
                Ok(Flujo::Romper)
            }
            op::CONTINUE => {
                m.pc += 1;
                Ok(Flujo::Continuar)
            }
            op::RETURN => {
                m.pc += 1;
                if m.metodo.is_none() {
                    return Err(fallo!(Formato, "Return fuera de un método"));
                }
                let valor = self.termino(m)?;
                Ok(Flujo::Retornar(valor))
            }
            op::NOOP => {
                m.pc += 1;
                Ok(Flujo::Seguir)
            }
            op::BREAKPOINT => {
                m.pc += 1;
                crate::depurar!("AML: BreakPoint en {:#x}", m.pc - 1);
                Ok(Flujo::Seguir)
            }
            _ => {
                self.termino(m)?;
                Ok(Flujo::Seguir)
            }
        }
    }

    fn comprobar_fin_bloque(m: &Marco, fin: usize, fin_lista: usize) -> Result<(), ErrorAml> {
        if fin > fin_lista {
            return Err(fallo!(
                Formato,
                "un bloque termina en {:#x}, después de la lista que lo contiene ({:#x})",
                fin,
                fin_lista
            ));
        }
        if fin < m.pc {
            return Err(fallo!(Formato, "un bloque termina antes de su propio encabezado"));
        }
        Ok(())
    }

    fn instruccion_if(&mut self, m: &mut Marco, fin_lista: usize) -> Result<Flujo, ErrorAml> {
        let fin = m.largo_paquete()?;
        Self::comprobar_fin_bloque(m, fin, fin_lista)?;
        let condicion = self.entero(m)? != 0;
        if condicion {
            let flujo = self.ejecutar_lista(m, fin)?;
            if !matches!(flujo, Flujo::Seguir) {
                return Ok(flujo);
            }
        }
        m.pc = fin;
        if m.pc < fin_lista && m.mirar()? == op::ELSE {
            m.pc += 1;
            let fin_else = m.largo_paquete()?;
            Self::comprobar_fin_bloque(m, fin_else, fin_lista)?;
            if !condicion {
                let flujo = self.ejecutar_lista(m, fin_else)?;
                if !matches!(flujo, Flujo::Seguir) {
                    return Ok(flujo);
                }
            }
            m.pc = fin_else;
        }
        Ok(Flujo::Seguir)
    }

    fn instruccion_while(&mut self, m: &mut Marco, fin_lista: usize) -> Result<Flujo, ErrorAml> {
        let fin = m.largo_paquete()?;
        Self::comprobar_fin_bloque(m, fin, fin_lista)?;
        let inicio_condicion = m.pc;
        let comienzo = crate::reloj::monotonico();
        let mut vueltas: u64 = 0;
        loop {
            m.pc = inicio_condicion;
            if self.entero(m)? == 0 {
                break;
            }
            vueltas += 1;
            if vueltas > MAX_VUELTAS_WHILE {
                return Err(fallo!(Limite, "un While pasó de {} vueltas", MAX_VUELTAS_WHILE));
            }
            if comienzo > 0 && crate::reloj::monotonico().saturating_sub(comienzo) > MAX_DURACION_WHILE_NS {
                return Err(fallo!(
                    Limite,
                    "un While lleva más de {} s ({} vueltas)",
                    MAX_DURACION_WHILE_NS / 1_000_000_000,
                    vueltas
                ));
            }
            self.comprobar_plazo()?;
            match self.ejecutar_lista(m, fin)? {
                Flujo::Seguir | Flujo::Continuar => {}
                Flujo::Romper => break,
                Flujo::Retornar(valor) => return Ok(Flujo::Retornar(valor)),
            }
        }
        m.pc = fin;
        Ok(Flujo::Seguir)
    }

    // --- Términos -----------------------------------------------------------------------

    /// Evalúa un término y devuelve su valor (sin resolver referencias).
    pub(super) fn termino(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        self.comprobar_pila()?;
        let inicio = m.pc;
        match self.termino_crudo(m) {
            Ok(dato) => Ok(dato),
            Err(e) => Err(self.ubicar(e, m, inicio)),
        }
    }

    /// Un término resuelto: referencias y nombres se siguen hasta su valor.
    pub(super) fn operando(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let dato = self.termino(m)?;
        self.resolver(dato)
    }

    /// Un término convertido a entero.
    pub(super) fn entero(&mut self, m: &mut Marco) -> Result<u64, ErrorAml> {
        let dato = self.termino(m)?;
        self.a_entero(dato)
    }

    fn termino_crudo(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let codigo = m.byte()?;
        match codigo {
            op::ZERO => Ok(Dato::Entero(0)),
            op::ONE => Ok(Dato::Entero(1)),
            op::ONES => Ok(Dato::Entero(self.ones())),
            op::BYTE => Ok(Dato::Entero(u64::from(m.byte()?))),
            op::WORD => Ok(Dato::Entero(u64::from(m.palabra()?))),
            op::DWORD => Ok(Dato::Entero(u64::from(m.doble()?))),
            op::QWORD => {
                let v = m.cuadruple()?;
                Ok(Dato::Entero(self.recortar(v)))
            }
            op::STRING => {
                let cadena = m.cadena()?;
                Ok(Dato::cadena(cadena))
            }
            op::BUFFER => self.def_bufer(m),
            op::PACKAGE => self.def_paquete(m, false),
            op::VAR_PACKAGE => self.def_paquete(m, true),
            op::LOCAL0..=op::LOCAL7 => Ok(prestar(&m.locales[usize::from(codigo - op::LOCAL0)])?.clone()),
            op::ARG0..=op::ARG6 => Ok(prestar(&m.args[usize::from(codigo - op::ARG0)])?.clone()),

            op::ALIAS => self.def_alias(m),
            op::NAME => self.def_nombre(m),
            op::SCOPE => self.def_ambito(m),
            op::METHOD => self.def_metodo(m),
            op::EXTERNAL => self.def_externo(m),

            op::STORE => {
                let valor = self.termino(m)?;
                let destino = self.destino(m, true)?;
                self.guardar(m, &destino, valor.clone())?;
                Ok(valor)
            }
            op::COPY_OBJECT => {
                let valor = self.termino(m)?;
                let destino = self.destino(m, false)?;
                self.copiar_objeto(m, &destino, valor.clone())?;
                Ok(valor)
            }
            op::REF_OF => {
                let destino = self.destino(m, false)?;
                Ok(Dato::Referencia(self.referencia_de(m, &destino)?))
            }
            op::DEREF_OF => self.deref_of(m),
            op::ADD => self.binaria(m, Binaria::Sumar),
            op::SUBTRACT => self.binaria(m, Binaria::Restar),
            op::MULTIPLY => self.binaria(m, Binaria::Multiplicar),
            op::MOD => self.binaria(m, Binaria::Modulo),
            op::SHIFT_LEFT => self.binaria(m, Binaria::DesplazarIzquierda),
            op::SHIFT_RIGHT => self.binaria(m, Binaria::DesplazarDerecha),
            op::AND => self.binaria(m, Binaria::Y),
            op::NAND => self.binaria(m, Binaria::NoY),
            op::OR => self.binaria(m, Binaria::O),
            op::NOR => self.binaria(m, Binaria::NoO),
            op::XOR => self.binaria(m, Binaria::OExclusivo),
            op::DIVIDE => self.dividir(m),
            op::INCREMENT => self.incrementar(m, true),
            op::DECREMENT => self.incrementar(m, false),
            op::NOT => {
                let v = self.entero(m)?;
                self.con_destino(m, Dato::Entero(self.recortar(!v)))
            }
            op::FIND_SET_LEFT_BIT => {
                let v = self.entero(m)?;
                let posicion = if v == 0 { 0 } else { 64 - u64::from(v.leading_zeros()) };
                self.con_destino(m, Dato::Entero(posicion))
            }
            op::FIND_SET_RIGHT_BIT => {
                let v = self.entero(m)?;
                let posicion = if v == 0 { 0 } else { u64::from(v.trailing_zeros()) + 1 };
                self.con_destino(m, Dato::Entero(posicion))
            }
            op::CONCAT => {
                let a = self.operando(m)?;
                let b = self.operando(m)?;
                let resultado = operaciones::concatenar(&a, &b, self.entero_32)?;
                self.con_destino(m, resultado)
            }
            op::CONCAT_RES => {
                let a = self.termino(m)?;
                let a = self.a_bufer(a)?;
                let b = self.termino(m)?;
                let b = self.a_bufer(b)?;
                let resultado = operaciones::concatenar_recursos(&a, &b)?;
                self.con_destino(m, Dato::bufer(resultado))
            }
            op::NOTIFY => self.notificar(m),
            op::SIZE_OF => self.tamano_de(m),
            op::INDEX => self.indice(m),
            op::MATCH => self.coincidir(m),
            op::CREATE_BIT_FIELD => self.crear_campo_bufer(m, Some(1), true),
            op::CREATE_BYTE_FIELD => self.crear_campo_bufer(m, Some(8), false),
            op::CREATE_WORD_FIELD => self.crear_campo_bufer(m, Some(16), false),
            op::CREATE_DWORD_FIELD => self.crear_campo_bufer(m, Some(32), false),
            op::CREATE_QWORD_FIELD => self.crear_campo_bufer(m, Some(64), false),
            op::OBJECT_TYPE => self.tipo_objeto(m),
            op::LAND => {
                let a = self.entero(m)?;
                let b = self.entero(m)?;
                Ok(self.logico(a != 0 && b != 0))
            }
            op::LOR => {
                let a = self.entero(m)?;
                let b = self.entero(m)?;
                Ok(self.logico(a != 0 || b != 0))
            }
            op::LNOT => {
                let a = self.entero(m)?;
                Ok(self.logico(a == 0))
            }
            op::LEQUAL => self.comparacion(m, |o| o == Ordering::Equal),
            op::LGREATER => self.comparacion(m, |o| o == Ordering::Greater),
            op::LLESS => self.comparacion(m, |o| o == Ordering::Less),
            op::TO_BUFFER => {
                let v = self.operando(m)?;
                let bytes = operaciones::bufer_implicito(&v, self.entero_32)?;
                self.con_destino(m, Dato::bufer(bytes))
            }
            op::TO_DECIMAL_STRING => {
                let v = self.operando(m)?;
                let bytes = operaciones::cadena_decimal(&v)?;
                self.con_destino(m, Dato::cadena(bytes))
            }
            op::TO_HEX_STRING => {
                let v = self.operando(m)?;
                let bytes = operaciones::cadena_hex(&v, self.entero_32)?;
                self.con_destino(m, Dato::cadena(bytes))
            }
            op::TO_INTEGER => {
                let v = self.operando(m)?;
                let entero = operaciones::entero_explicito(&v, self.entero_32)?;
                self.con_destino(m, Dato::Entero(entero))
            }
            op::TO_STRING => self.a_cadena_explicita(m),
            op::MID => self.medio(m),
            op::IF | op::ELSE | op::WHILE | op::RETURN | op::BREAK | op::CONTINUE | op::NOOP | op::BREAKPOINT => Err(
                fallo!(Formato, "instrucción de control ({:#04x}) donde se esperaba un valor", codigo),
            ),
            op::EXT => self.termino_extendido(m),
            c if empieza_nombre(c) => {
                m.pc -= 1;
                self.termino_nombre(m)
            }
            otro => Err(fallo!(Formato, "código de operación desconocido {:#04x}", otro)),
        }
    }

    fn termino_extendido(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let codigo = m.byte()?;
        match codigo {
            ext::MUTEX => {
                let nombre = m.nombre()?;
                // El nivel de sincronización (bits 3:0) no se usa: con un solo
                // hilo de AML no hay orden entre mutex que proteger.
                let _banderas = m.byte()?;
                self.crear_objeto(
                    m,
                    &nombre,
                    Objeto::Mutex(MutexAml {
                        cuenta: 0,
                        global: false,
                    }),
                )?;
                Ok(Dato::Ninguno)
            }
            ext::EVENT => {
                let nombre = m.nombre()?;
                self.crear_objeto(m, &nombre, Objeto::Evento(0))?;
                Ok(Dato::Ninguno)
            }
            ext::COND_REF_OF => {
                match self.supernombre(m, false)? {
                    Super::Ausente(_) => {
                        // El destino se lee igual, pero no se escribe.
                        let _ = self.destino(m, true)?;
                        Ok(self.logico(false))
                    }
                    Super::Destino(origen) => {
                        let referencia = self.referencia_de(m, &origen)?;
                        let destino = self.destino(m, true)?;
                        self.guardar(m, &destino, Dato::Referencia(referencia))?;
                        Ok(self.logico(true))
                    }
                }
            }
            ext::CREATE_FIELD => self.crear_campo_bufer(m, None, true),
            ext::LOAD_TABLE => self.op_cargar_tabla(m),
            ext::LOAD => self.op_cargar(m),
            ext::UNLOAD => self.op_descargar(m),
            ext::STALL => {
                let us = self.entero(m)?;
                self.esperar(us.saturating_mul(1000), "Stall");
                Ok(Dato::Ninguno)
            }
            ext::SLEEP => {
                let ms = self.entero(m)?;
                self.esperar(ms.saturating_mul(1_000_000), "Sleep");
                Ok(Dato::Ninguno)
            }
            ext::ACQUIRE => {
                let id = self.nodo_de_supernombre(m)?;
                let plazo = m.palabra()?;
                let tomado = self.adquirir_mutex(id, plazo)?;
                // Acquire devuelve verdadero si venció el plazo.
                Ok(self.logico(!tomado))
            }
            ext::RELEASE => {
                let id = self.nodo_de_supernombre(m)?;
                self.liberar_mutex(id)?;
                Ok(Dato::Ninguno)
            }
            ext::SIGNAL => {
                let id = self.nodo_de_supernombre(m)?;
                self.senalar_evento(id)?;
                Ok(Dato::Ninguno)
            }
            ext::RESET => {
                let id = self.nodo_de_supernombre(m)?;
                self.reiniciar_evento(id)?;
                Ok(Dato::Ninguno)
            }
            ext::WAIT => {
                let id = self.nodo_de_supernombre(m)?;
                let plazo = self.entero(m)?;
                let senalado = self.esperar_evento(id, plazo)?;
                // Wait devuelve verdadero si venció el plazo.
                Ok(self.logico(!senalado))
            }
            ext::FROM_BCD => {
                let v = self.entero(m)?;
                let r = operaciones::desde_bcd(v)?;
                self.con_destino(m, Dato::Entero(self.recortar(r)))
            }
            ext::TO_BCD => {
                let v = self.entero(m)?;
                let r = operaciones::a_bcd(v, self.entero_32)?;
                self.con_destino(m, Dato::Entero(r))
            }
            ext::REVISION => Ok(Dato::Entero(REVISION_INTERPRETE)),
            ext::DEBUG => Err(fallo!(TipoInvalido, "el objeto Debug solo se puede usar como destino")),
            ext::FATAL => {
                let tipo = m.byte()?;
                let codigo_fatal = m.doble()?;
                let argumento = self.entero(m)?;
                crate::error!(
                    "AML: el firmware ejecutó Fatal: tipo {:#04x}, código {:#010x}, argumento {:#x}",
                    tipo,
                    codigo_fatal,
                    argumento
                );
                Err(fallo!(
                    Fatal,
                    "Fatal(tipo {:#04x}, código {:#010x}, argumento {:#x})",
                    tipo,
                    codigo_fatal,
                    argumento
                ))
            }
            ext::TIMER => {
                let ns = crate::reloj::monotonico().max(0) as u64;
                Ok(Dato::Entero(self.recortar(ns / 100)))
            }
            ext::OP_REGION => self.def_region(m),
            ext::FIELD => self.def_campo(m),
            ext::INDEX_FIELD => self.def_campo_indice(m),
            ext::BANK_FIELD => self.def_campo_banco(m),
            ext::DEVICE => {
                let fin = m.largo_paquete()?;
                let nombre = m.nombre()?;
                self.def_contenedor(m, &nombre, Objeto::Dispositivo, fin)
            }
            ext::PROCESSOR => {
                let fin = m.largo_paquete()?;
                let nombre = m.nombre()?;
                let id = m.byte()?;
                // PblkAddr y PblkLen: el bloque de control heredado no se usa
                // (los estados C salen de `_CST`).
                let _pblk = m.doble()?;
                let _largo_pblk = m.byte()?;
                self.def_contenedor(m, &nombre, Objeto::Procesador { id }, fin)
            }
            ext::POWER_RES => {
                let fin = m.largo_paquete()?;
                let nombre = m.nombre()?;
                let nivel = m.byte()?;
                let orden = m.palabra()?;
                self.def_contenedor(m, &nombre, Objeto::RecursoEnergia { nivel, orden }, fin)
            }
            ext::THERMAL_ZONE => {
                let fin = m.largo_paquete()?;
                let nombre = m.nombre()?;
                self.def_contenedor(m, &nombre, Objeto::ZonaTermica, fin)
            }
            ext::DATA_REGION => self.def_region_tabla(m),
            otro => Err(fallo!(Formato, "código de operación desconocido 0x5b {:#04x}", otro)),
        }
    }

    /// Un nombre en posición de valor: si es un método se llama con sus
    /// argumentos (que siguen en el código); si no, se lee su valor.
    fn termino_nombre(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let nombre = m.nombre()?;
        let id = self.buscar(m.ambito, &nombre).ok_or_else(|| {
            fallo!(
                NoEncontrado,
                "no existe {} (buscado desde {})",
                nombre.texto(),
                self.espacio.ruta(m.ambito)
            )
        })?;
        if self.es_metodo(id) {
            self.llamar(m, id)
        } else {
            self.valor_nodo(id)
        }
    }

    fn es_metodo(&self, id: IdNodo) -> bool {
        matches!(self.espacio.objeto(id), Some(Objeto::Metodo(_) | Objeto::Nativo(_)))
    }

    /// Lee los argumentos de una llamada y ejecuta el método.
    fn llamar(&mut self, m: &mut Marco, id: IdNodo) -> Result<Dato, ErrorAml> {
        let cantidad = match self.espacio.objeto(id) {
            Some(Objeto::Metodo(metodo)) => metodo.argumentos,
            Some(Objeto::Nativo(nativo)) => nativo.argumentos,
            _ => 0,
        };
        let mut argumentos = Vec::with_capacity(usize::from(cantidad));
        for _ in 0..cantidad {
            argumentos.push(self.termino(m)?);
        }
        self.invocar(id, argumentos)
    }

    // --- Destinos -------------------------------------------------------------------------

    /// Lee un SuperName (o un Target). Con `invocar`, un nombre de método se
    /// llama y debe devolver una referencia (UserTermObj).
    fn supernombre(&mut self, m: &mut Marco, invocar: bool) -> Result<Super, ErrorAml> {
        let b = m.mirar()?;
        match b {
            op::ZERO => {
                m.pc += 1;
                Ok(Super::Destino(Destino::Nada))
            }
            op::LOCAL0..=op::LOCAL7 => {
                m.pc += 1;
                Ok(Super::Destino(Destino::Local(usize::from(b - op::LOCAL0))))
            }
            op::ARG0..=op::ARG6 => {
                m.pc += 1;
                Ok(Super::Destino(Destino::Arg(usize::from(b - op::ARG0))))
            }
            op::EXT if m.mirar_en(1) == Some(ext::DEBUG) => {
                m.pc += 2;
                Ok(Super::Destino(Destino::Depuracion))
            }
            c if empieza_nombre(c) => {
                let nombre = m.nombre()?;
                let Some(id) = self.buscar(m.ambito, &nombre) else {
                    return Ok(Super::Ausente(nombre));
                };
                if invocar && self.es_metodo(id) {
                    return match self.llamar(m, id)? {
                        Dato::Referencia(r) => Ok(Super::Destino(Destino::Referencia(r))),
                        otro => Err(fallo!(
                            TipoInvalido,
                            "el método {} se usó como destino y devolvió un {} en vez de una referencia",
                            self.espacio.ruta(id),
                            otro.nombre_tipo()
                        )),
                    };
                }
                Ok(Super::Destino(Destino::Nodo(id)))
            }
            _ => match self.termino(m)? {
                Dato::Referencia(r) => Ok(Super::Destino(Destino::Referencia(r))),
                Dato::Nombre { nombre, ambito } => match self.buscar(ambito, &nombre) {
                    Some(id) => Ok(Super::Destino(Destino::Nodo(id))),
                    None => Ok(Super::Ausente(nombre)),
                },
                otro => Err(fallo!(
                    TipoInvalido,
                    "se esperaba un nombre o una referencia y llegó un {}",
                    otro.nombre_tipo()
                )),
            },
        }
    }

    /// Un SuperName o Target que debe existir.
    pub(super) fn destino(&mut self, m: &mut Marco, invocar: bool) -> Result<Destino, ErrorAml> {
        match self.supernombre(m, invocar)? {
            Super::Destino(d) => Ok(d),
            Super::Ausente(nombre) => Err(fallo!(
                NoEncontrado,
                "no existe {} (buscado desde {})",
                nombre.texto(),
                self.espacio.ruta(m.ambito)
            )),
        }
    }

    /// El objeto con nombre que señala un SuperName (mutex, evento, aparato).
    fn nodo_de_supernombre(&mut self, m: &mut Marco) -> Result<IdNodo, ErrorAml> {
        let destino = self.destino(m, false)?;
        let referencia = match &destino {
            Destino::Nodo(id) => return Ok(*id),
            Destino::Referencia(r) => r.clone(),
            Destino::Local(_) | Destino::Arg(_) => match self.leer_destino(m, &destino)? {
                Dato::Referencia(r) => r,
                otro => {
                    return Err(fallo!(
                        TipoInvalido,
                        "se esperaba una referencia a un objeto y llegó un {}",
                        otro.nombre_tipo()
                    ));
                }
            },
            Destino::Nada | Destino::Depuracion => {
                return Err(fallo!(TipoInvalido, "se esperaba un objeto con nombre"));
            }
        };
        match referencia {
            Referencia::Nodo(id) => Ok(id),
            Referencia::Celda(c) => match prestar(&c)?.clone() {
                Dato::Referencia(Referencia::Nodo(id)) => Ok(id),
                _ => Err(fallo!(TipoInvalido, "se esperaba una referencia a un objeto con nombre")),
            },
            _ => Err(fallo!(TipoInvalido, "se esperaba una referencia a un objeto con nombre")),
        }
    }

    /// Lee el Target que sigue y guarda en él `resultado`, que también se devuelve.
    fn con_destino(&mut self, m: &mut Marco, resultado: Dato) -> Result<Dato, ErrorAml> {
        let destino = self.destino(m, true)?;
        self.guardar(m, &destino, resultado.clone())?;
        Ok(resultado)
    }

    // --- Expresiones ----------------------------------------------------------------------

    fn binaria(&mut self, m: &mut Marco, operacion: Binaria) -> Result<Dato, ErrorAml> {
        let a = self.entero(m)?;
        let b = self.entero(m)?;
        let r = match operacion {
            Binaria::Sumar => a.wrapping_add(b),
            Binaria::Restar => a.wrapping_sub(b),
            Binaria::Multiplicar => a.wrapping_mul(b),
            Binaria::Modulo => {
                if b == 0 {
                    return Err(fallo!(DivisionPorCero, "Mod por cero"));
                }
                a % b
            }
            Binaria::DesplazarIzquierda => {
                if b >= 64 {
                    0
                } else {
                    a << b
                }
            }
            Binaria::DesplazarDerecha => {
                if b >= 64 {
                    0
                } else {
                    a >> b
                }
            }
            Binaria::Y => a & b,
            Binaria::NoY => !(a & b),
            Binaria::O => a | b,
            Binaria::NoO => !(a | b),
            Binaria::OExclusivo => a ^ b,
        };
        self.con_destino(m, Dato::Entero(self.recortar(r)))
    }

    fn dividir(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let dividendo = self.entero(m)?;
        let divisor = self.entero(m)?;
        let destino_resto = self.destino(m, true)?;
        let destino_cociente = self.destino(m, true)?;
        if divisor == 0 {
            return Err(fallo!(DivisionPorCero, "Divide por cero"));
        }
        let cociente = Dato::Entero(dividendo / divisor);
        self.guardar(m, &destino_resto, Dato::Entero(dividendo % divisor))?;
        self.guardar(m, &destino_cociente, cociente.clone())?;
        Ok(cociente)
    }

    fn incrementar(&mut self, m: &mut Marco, sumar: bool) -> Result<Dato, ErrorAml> {
        let destino = self.destino(m, true)?;
        let actual = self.leer_destino(m, &destino)?;
        let actual = self.a_entero(actual)?;
        let nuevo = if sumar { actual.wrapping_add(1) } else { actual.wrapping_sub(1) };
        let nuevo = Dato::Entero(self.recortar(nuevo));
        self.guardar(m, &destino, nuevo.clone())?;
        Ok(nuevo)
    }

    fn comparacion(&mut self, m: &mut Marco, condicion: fn(Ordering) -> bool) -> Result<Dato, ErrorAml> {
        let a = self.operando(m)?;
        let b = self.operando(m)?;
        let orden = operaciones::comparar(&a, &b, self.entero_32)?;
        Ok(self.logico(condicion(orden)))
    }

    fn deref_of(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        match self.termino(m)? {
            Dato::Referencia(r) => self.leer_referencia(&r),
            Dato::Nombre { nombre, ambito } => self.resolver_nombre(&nombre, ambito),
            Dato::Cadena(c) => {
                // Una cadena se toma como la ruta del objeto (ACPI 6.x, 19.6.33).
                let texto = String::from_utf8_lossy(&prestar(&c)?).into_owned();
                let nombre = NombreAml::desde_texto(&texto)?;
                let id = self
                    .buscar(m.ambito, &nombre)
                    .ok_or_else(|| fallo!(NoEncontrado, "DerefOf(\"{}\"): el objeto no existe", texto))?;
                self.valor_nodo(id)
            }
            otro => Err(fallo!(TipoInvalido, "DerefOf de un {}", otro.nombre_tipo())),
        }
    }

    fn tamano_de(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let destino = self.destino(m, true)?;
        let valor = self.leer_destino(m, &destino)?;
        let valor = self.resolver(valor)?;
        let tamano = match &valor {
            Dato::Cadena(b) | Dato::Bufer(b) => prestar(b)?.len(),
            Dato::Paquete(p) => prestar(p)?.len(),
            otro => return Err(fallo!(TipoInvalido, "SizeOf de un {}", otro.nombre_tipo())),
        };
        Ok(Dato::Entero(tamano as u64))
    }

    fn indice(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fuente = self.operando(m)?;
        let indice = self.entero(m)?;
        let destino = self.destino(m, true)?;
        let fuera = |largo: usize| fallo!(FueraDeRango, "Index({}) en un objeto de {} elementos", indice, largo);
        let referencia = match fuente {
            Dato::Bufer(b) => {
                let largo = prestar(&b)?.len();
                let i = usize::try_from(indice).ok().filter(|&i| i < largo).ok_or_else(|| fuera(largo))?;
                Referencia::Bufer(b, i)
            }
            Dato::Cadena(c) => {
                let largo = prestar(&c)?.len();
                let i = usize::try_from(indice).ok().filter(|&i| i < largo).ok_or_else(|| fuera(largo))?;
                Referencia::Cadena(c, i)
            }
            Dato::Paquete(p) => {
                let largo = prestar(&p)?.len();
                let i = usize::try_from(indice).ok().filter(|&i| i < largo).ok_or_else(|| fuera(largo))?;
                Referencia::Paquete(p, i)
            }
            otro => return Err(fallo!(TipoInvalido, "Index sobre un {}", otro.nombre_tipo())),
        };
        let dato = Dato::Referencia(referencia);
        self.guardar(m, &destino, dato.clone())?;
        Ok(dato)
    }

    fn coincidir(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let paquete = self.operando(m)?;
        let codigo1 = m.byte()?;
        let operando1 = self.operando(m)?;
        let codigo2 = m.byte()?;
        let operando2 = self.operando(m)?;
        let inicio = self.entero(m)?;
        let p = match paquete {
            Dato::Paquete(p) => p,
            otro => return Err(fallo!(TipoInvalido, "Match sobre un {}", otro.nombre_tipo())),
        };
        let elementos = prestar(&p)?.clone();
        let inicio = usize::try_from(inicio)
            .ok()
            .filter(|&i| i < elementos.len())
            .ok_or_else(|| fallo!(FueraDeRango, "Match desde {} en un paquete de {} elementos", inicio, elementos.len()))?;
        for (i, elemento) in elementos.iter().enumerate().skip(inicio) {
            let elemento = match elemento {
                Dato::Nombre { .. } | Dato::Referencia(_) => self.resolver(elemento.clone())?,
                otro => otro.clone(),
            };
            if !matches!(elemento, Dato::Entero(_) | Dato::Cadena(_) | Dato::Bufer(_)) {
                continue;
            }
            // Un elemento que no se puede comparar con el operando no coincide.
            let cumple1 = operaciones::condicion_match(codigo1, &elemento, &operando1, self.entero_32).unwrap_or(false);
            let cumple2 = operaciones::condicion_match(codigo2, &elemento, &operando2, self.entero_32).unwrap_or(false);
            if cumple1 && cumple2 {
                return Ok(Dato::Entero(i as u64));
            }
        }
        Ok(Dato::Entero(self.ones()))
    }

    fn tipo_objeto(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let tipo = match self.supernombre(m, false)? {
            Super::Ausente(nombre) => {
                return Err(fallo!(NoEncontrado, "ObjectType de {}, que no existe", nombre.texto()));
            }
            Super::Destino(Destino::Depuracion) => super::TipoObjeto::Depuracion,
            Super::Destino(Destino::Nada) => {
                return Err(fallo!(TipoInvalido, "ObjectType del destino nulo"));
            }
            Super::Destino(Destino::Nodo(id)) => self.tipo_nodo(id)?,
            Super::Destino(destino) => {
                let valor = self.leer_destino(m, &destino)?;
                self.tipo_dato(valor)?
            }
        };
        Ok(Dato::Entero(tipo.codigo()))
    }

    /// Tipo de un dato, siguiendo referencias.
    fn tipo_dato(&mut self, dato: Dato) -> Result<super::TipoObjeto, ErrorAml> {
        use super::TipoObjeto as T;
        Ok(match dato {
            Dato::Ninguno => T::SinIniciar,
            Dato::Entero(_) => T::Entero,
            Dato::Cadena(_) => T::Cadena,
            Dato::Bufer(_) => T::Bufer,
            Dato::Paquete(_) => T::Paquete,
            Dato::Tabla(_) => T::TablaCargada,
            Dato::Referencia(Referencia::Nodo(id)) => self.tipo_nodo(id)?,
            Dato::Referencia(r) => {
                let valor = self.leer_referencia(&r)?;
                match valor {
                    Dato::Referencia(Referencia::Nodo(id)) => self.tipo_nodo(id)?,
                    Dato::Entero(_) => T::Entero,
                    Dato::Cadena(_) => T::Cadena,
                    Dato::Bufer(_) => T::Bufer,
                    Dato::Paquete(_) => T::Paquete,
                    Dato::Tabla(_) => T::TablaCargada,
                    _ => T::SinIniciar,
                }
            }
            Dato::Nombre { nombre, ambito } => match self.buscar(ambito, &nombre) {
                Some(id) => self.tipo_nodo(id)?,
                None => T::SinIniciar,
            },
        })
    }

    fn a_cadena_explicita(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fuente = self.termino(m)?;
        let bytes = self.a_bufer(fuente)?;
        let largo = self.entero(m)?;
        let maximo = if largo == self.ones() {
            bytes.len()
        } else {
            usize::try_from(largo).unwrap_or(usize::MAX).min(bytes.len())
        };
        let fin = bytes[..maximo].iter().position(|&b| b == 0).unwrap_or(maximo);
        self.con_destino(m, Dato::cadena(bytes[..fin].to_vec()))
    }

    fn medio(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fuente = self.operando(m)?;
        let indice = self.entero(m)?;
        let largo = self.entero(m)?;
        let (bytes, es_cadena) = match &fuente {
            Dato::Cadena(c) => (prestar(c)?.clone(), true),
            Dato::Bufer(b) => (prestar(b)?.clone(), false),
            otro => (operaciones::bufer_implicito(otro, self.entero_32)?, false),
        };
        let inicio = usize::try_from(indice).unwrap_or(usize::MAX).min(bytes.len());
        let fin = inicio.saturating_add(usize::try_from(largo).unwrap_or(usize::MAX)).min(bytes.len());
        let parte = bytes[inicio..fin].to_vec();
        let resultado = if es_cadena { Dato::cadena(parte) } else { Dato::bufer(parte) };
        self.con_destino(m, resultado)
    }

    fn notificar(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let id = self.nodo_de_supernombre(m)?;
        let valor = self.entero(m)?;
        let ruta = self.espacio.ruta(id);
        crate::info!("AML: Notify({}, {:#x})", ruta, valor);
        super::encolar_notificacion(Notificacion {
            ruta,
            valor: valor as u8,
        });
        Ok(Dato::Ninguno)
    }

    /// `Sleep` y `Stall`, acotados a `MAX_ESPERA_MS`. Desde 1 ms, si hay
    /// hilos, duerme en vez de girar (sin soltar el intérprete).
    fn esperar(&mut self, ns: u64, nombre: &str) {
        let maximo = MAX_ESPERA_MS * 1_000_000;
        let ns = if ns > maximo {
            crate::aviso!(
                "AML: {} de {} ms; se acota a {} ms",
                nombre,
                ns / 1_000_000,
                MAX_ESPERA_MS
            );
            maximo
        } else {
            ns
        };
        if ns >= 1_000_000 && self.puede_ceder() {
            crate::tareas::espera::dormir_ns(ns);
        } else {
            crate::reloj::esperar_ns(ns);
        }
    }

    // --- Datos ----------------------------------------------------------------------------

    fn def_bufer(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let tamano = self.entero(m)?;
        if m.pc > fin {
            return Err(fallo!(Formato, "el tamaño de un Buffer se pasa de su paquete"));
        }
        let iniciales = m
            .codigo
            .bytes()
            .get(m.pc..fin)
            .ok_or_else(|| fallo!(Formato, "los bytes de un Buffer salen del código"))?;
        let largo = tamano.max(iniciales.len() as u64);
        let mut bytes = operaciones::bytes_en_cero(largo)?;
        bytes[..iniciales.len()].copy_from_slice(iniciales);
        m.pc = fin;
        Ok(Dato::bufer(bytes))
    }

    fn def_paquete(&mut self, m: &mut Marco, variable: bool) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let cantidad = if variable {
            self.entero(m)?
        } else {
            u64::from(m.byte()?)
        };
        let cantidad = usize::try_from(cantidad)
            .ok()
            .filter(|&c| c <= MAX_ELEMENTOS_PAQUETE)
            .ok_or_else(|| fallo!(Limite, "paquete de {} elementos (el máximo es {})", cantidad, MAX_ELEMENTOS_PAQUETE))?;
        let mut elementos = Vec::new();
        elementos
            .try_reserve_exact(cantidad)
            .map_err(|_| fallo!(SinMemoria, "no hay memoria para un paquete de {} elementos", cantidad))?;
        let mut sobrantes = 0usize;
        while m.pc < fin {
            let elemento = if empieza_nombre(m.mirar()?) {
                // Un nombre en un paquete es una referencia que se resuelve al usarla.
                let nombre = m.nombre()?;
                Dato::Nombre {
                    nombre,
                    ambito: m.ambito,
                }
            } else {
                self.termino(m)?
            };
            if elementos.len() < cantidad {
                elementos.push(elemento);
            } else {
                sobrantes += 1;
            }
        }
        if m.pc != fin {
            return Err(fallo!(Formato, "un elemento de paquete se pasó del final del paquete"));
        }
        if sobrantes > 0 {
            crate::aviso!(
                "AML: un paquete declara {} elementos y trae {} más; se ignoran",
                cantidad,
                sobrantes
            );
        }
        elementos.resize(cantidad, Dato::Ninguno);
        Ok(Dato::paquete(elementos))
    }

    // --- Objetos con nombre -------------------------------------------------------------------

    /// Crea un objeto con nombre. Al cargar una tabla, un nombre repetido se
    /// avisa y se conserva la primera definición (`Ok(None)`); dentro de un
    /// método es un error.
    pub(super) fn crear_objeto(&mut self, m: &mut Marco, nombre: &NombreAml, objeto: Objeto) -> Result<Option<IdNodo>, ErrorAml> {
        let (padre, segmento) = self.espacio.ubicar_para_crear(m.ambito, nombre)?;
        let tabla = if m.carga { Some(m.tabla) } else { None };
        match self.espacio.crear(padre, segmento, objeto, tabla) {
            Ok(id) => {
                if !m.carga {
                    m.creados.push(id);
                }
                Ok(Some(id))
            }
            Err(e) if m.carga && e.clase == super::ClaseErrorAml::YaExiste => {
                crate::aviso!("AML: {}; se conserva la primera definición", e.detalle);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Crea un contenedor (Device, Processor, PowerResource, ThermalZone) y
    /// ejecuta su cuerpo. Si ya existe al cargar una tabla, se avisa y el
    /// cuerpo se agrega al existente.
    fn def_contenedor(&mut self, m: &mut Marco, nombre: &NombreAml, objeto: Objeto, fin: usize) -> Result<Dato, ErrorAml> {
        let (padre, segmento) = self.espacio.ubicar_para_crear(m.ambito, nombre)?;
        let id = match self.espacio.hijo(padre, &segmento) {
            Some(existente) if m.carga => {
                crate::aviso!(
                    "AML: {} se define dos veces; el segundo cuerpo se agrega al primero",
                    self.espacio.ruta(existente)
                );
                existente
            }
            _ => match self.crear_objeto(m, nombre, objeto)? {
                Some(id) => id,
                None => {
                    m.pc = fin;
                    return Ok(Dato::Ninguno);
                }
            },
        };
        self.ejecutar_bloque(m, id, fin)?;
        Ok(Dato::Ninguno)
    }

    fn def_nombre(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let nombre = m.nombre()?;
        let valor = self.termino(m)?;
        self.crear_objeto(m, &nombre, Objeto::Dato(valor))?;
        Ok(Dato::Ninguno)
    }

    fn def_alias(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let origen = m.nombre()?;
        let alias = m.nombre()?;
        let destino = self
            .buscar(m.ambito, &origen)
            .ok_or_else(|| fallo!(NoEncontrado, "Alias de {}, que no existe", origen.texto()))?;
        self.crear_objeto(m, &alias, Objeto::Alias(destino))?;
        Ok(Dato::Ninguno)
    }

    fn def_ambito(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let nombre = m.nombre()?;
        let id = match self.buscar(m.ambito, &nombre) {
            Some(id) => id,
            None => {
                crate::aviso!(
                    "AML: Scope({}) sobre un nombre que no existe; se crea como ámbito",
                    nombre.texto()
                );
                match self.crear_objeto(m, &nombre, Objeto::Ambito)? {
                    Some(id) => id,
                    None => {
                        m.pc = fin;
                        return Ok(Dato::Ninguno);
                    }
                }
            }
        };
        self.ejecutar_bloque(m, id, fin)?;
        Ok(Dato::Ninguno)
    }

    fn def_metodo(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let nombre = m.nombre()?;
        // Bits 2:0: cantidad de argumentos. El bit 3 (Serialized) no cambia
        // nada: ninguna evaluación entra a un método donde otra está a medias.
        let banderas = m.byte()?;
        if m.pc > fin {
            return Err(fallo!(Formato, "el encabezado del método {} se pasa de su paquete", nombre.texto()));
        }
        let metodo = Metodo {
            codigo: m.codigo.clone(),
            tabla: m.tabla,
            inicio: m.pc,
            fin,
            argumentos: banderas & 0x07,
        };
        self.crear_objeto(m, &nombre, Objeto::Metodo(metodo))?;
        m.pc = fin;
        Ok(Dato::Ninguno)
    }

    /// `External`: solo informa al compilador; el intérprete no crea nada.
    fn def_externo(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let _nombre = m.nombre()?;
        let _tipo = m.byte()?;
        let _argumentos = m.byte()?;
        Ok(Dato::Ninguno)
    }

    fn def_region(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let nombre = m.nombre()?;
        let espacio = m.byte()?;
        let base = self.entero(m)?;
        let largo = self.entero(m)?;
        self.crear_objeto(
            m,
            &nombre,
            Objeto::Region(Region {
                espacio,
                base,
                largo,
                pci: EstadoPci::SinResolver,
                datos: None,
            }),
        )?;
        Ok(Dato::Ninguno)
    }

    /// Busca una región por nombre para un Field.
    fn region_de(&self, m: &Marco, nombre: &NombreAml) -> Result<IdNodo, ErrorAml> {
        let id = self
            .buscar(m.ambito, nombre)
            .ok_or_else(|| fallo!(NoEncontrado, "la región {} no existe", nombre.texto()))?;
        match self.espacio.objeto(id) {
            Some(Objeto::Region(_)) => Ok(id),
            Some(otro) => Err(fallo!(
                TipoInvalido,
                "{} es un {}, no una región",
                self.espacio.ruta(id),
                otro.tipo().nombre()
            )),
            None => Err(fallo!(NoEncontrado, "la región {} ya no existe", nombre.texto())),
        }
    }

    /// Busca un campo por nombre (registro de índice, de datos o de banco).
    fn campo_de(&self, m: &Marco, nombre: &NombreAml) -> Result<IdNodo, ErrorAml> {
        let id = self
            .buscar(m.ambito, nombre)
            .ok_or_else(|| fallo!(NoEncontrado, "el campo {} no existe", nombre.texto()))?;
        match self.espacio.objeto(id) {
            Some(Objeto::Campo(_)) => Ok(id),
            Some(otro) => Err(fallo!(
                TipoInvalido,
                "{} es un {}, no un campo",
                self.espacio.ruta(id),
                otro.tipo().nombre()
            )),
            None => Err(fallo!(NoEncontrado, "el campo {} ya no existe", nombre.texto())),
        }
    }

    fn def_campo(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let region = m.nombre()?;
        let banderas = m.byte()?;
        let region = self.region_de(m, &region)?;
        self.lista_campos(m, fin, ClaseCampo::Region(region), banderas)?;
        Ok(Dato::Ninguno)
    }

    fn def_campo_indice(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let indice = m.nombre()?;
        let datos = m.nombre()?;
        let banderas = m.byte()?;
        let indice = self.campo_de(m, &indice)?;
        let datos = self.campo_de(m, &datos)?;
        self.lista_campos(m, fin, ClaseCampo::Indice { indice, datos }, banderas)?;
        Ok(Dato::Ninguno)
    }

    fn def_campo_banco(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let fin = m.largo_paquete()?;
        let region = m.nombre()?;
        let banco = m.nombre()?;
        let valor = self.entero(m)?;
        let banderas = m.byte()?;
        let region = self.region_de(m, &region)?;
        let banco = self.campo_de(m, &banco)?;
        self.lista_campos(m, fin, ClaseCampo::Banco { region, banco, valor }, banderas)?;
        Ok(Dato::Ninguno)
    }

    /// FieldList (ACPI 6.x, 20.2.5.2): campos con nombre, huecos, cambios de
    /// acceso y conexiones.
    fn lista_campos(&mut self, m: &mut Marco, fin: usize, clase: ClaseCampo, banderas: u8) -> Result<(), ErrorAml> {
        let mut bit: u64 = 0;
        let mut acceso = banderas & 0x0F;
        let bloqueo = banderas & 0x10 != 0;
        let actualizacion = (banderas >> 5) & 0x03;
        let mut atributo = 0u8;
        let mut largo_acceso = 0u8;
        let mut conexion: Option<alloc::rc::Rc<Vec<u8>>> = None;
        let mut pin_conexion = 0u64;
        while m.pc < fin {
            match m.mirar()? {
                0x00 => {
                    m.pc += 1;
                    let bits = m.valor_largo_paquete()?;
                    bit = bit
                        .checked_add(bits)
                        .ok_or_else(|| fallo!(Formato, "desplazamiento de campo imposible"))?;
                }
                0x01 => {
                    m.pc += 1;
                    acceso = m.byte()? & 0x0F;
                    atributo = m.byte()?;
                    largo_acceso = 0;
                }
                0x02 => {
                    m.pc += 1;
                    conexion = self.conexion_campo(m)?;
                    pin_conexion = 0;
                }
                0x03 => {
                    m.pc += 1;
                    acceso = m.byte()? & 0x0F;
                    atributo = m.byte()?;
                    largo_acceso = m.byte()?;
                }
                _ => {
                    let segmento = m.segmento()?;
                    let bits = m.valor_largo_paquete()?;
                    let campo = Campo {
                        clase: clase.clone(),
                        bit_inicio: bit,
                        bits,
                        acceso,
                        bloqueo,
                        actualizacion,
                        atributo,
                        largo_acceso,
                        conexion: conexion.clone(),
                        pin_conexion,
                    };
                    pin_conexion = pin_conexion.saturating_add(bits);
                    if bits == 0 {
                        crate::aviso!("AML: el campo {} tiene 0 bits", texto_segmento(&segmento));
                    }
                    self.crear_objeto(m, &NombreAml::de_segmento(segmento), Objeto::Campo(campo))?;
                    bit = bit
                        .checked_add(bits)
                        .ok_or_else(|| fallo!(Formato, "desplazamiento de campo imposible"))?;
                }
            }
        }
        if m.pc != fin {
            return Err(fallo!(Formato, "la lista de campos se pasó del final de su paquete"));
        }
        Ok(())
    }

    /// ConnectField: un búfer de recursos o el nombre de uno.
    fn conexion_campo(&mut self, m: &mut Marco) -> Result<Option<alloc::rc::Rc<Vec<u8>>>, ErrorAml> {
        if m.mirar()? == op::BUFFER {
            let dato = self.termino(m)?;
            let bytes = self.a_bufer(dato)?;
            return Ok(Some(alloc::rc::Rc::new(bytes)));
        }
        let nombre = m.nombre()?;
        match self.buscar(m.ambito, &nombre) {
            Some(id) => {
                let dato = self.valor_nodo(id)?;
                let bytes = self.a_bufer(dato)?;
                Ok(Some(alloc::rc::Rc::new(bytes)))
            }
            None => {
                crate::aviso!("AML: Connection({}) a un objeto que no existe", nombre.texto());
                Ok(None)
            }
        }
    }

    /// `CreateBitField`, `CreateByteField`… y `CreateField`.
    fn crear_campo_bufer(&mut self, m: &mut Marco, bits_fijos: Option<u64>, indice_en_bits: bool) -> Result<Dato, ErrorAml> {
        let fuente = self.operando(m)?;
        let bufer = match fuente {
            Dato::Bufer(b) => b,
            otro => return Err(fallo!(TipoInvalido, "CreateField sobre un {}", otro.nombre_tipo())),
        };
        let indice = self.entero(m)?;
        let bits = match bits_fijos {
            Some(b) => b,
            None => self.entero(m)?,
        };
        let nombre = m.nombre()?;
        let bit_inicio = if indice_en_bits {
            indice
        } else {
            indice
                .checked_mul(8)
                .ok_or_else(|| fallo!(FueraDeRango, "índice de campo imposible ({})", indice))?
        };
        let largo_bits = (prestar(&bufer)?.len() as u64) * 8;
        let fin = bit_inicio.checked_add(bits);
        if bits == 0 || fin.is_none_or(|f| f > largo_bits) {
            return Err(fallo!(
                FueraDeRango,
                "el campo {} (bits {}..+{}) no cabe en un búfer de {} bits",
                nombre.texto(),
                bit_inicio,
                bits,
                largo_bits
            ));
        }
        self.crear_objeto(
            m,
            &nombre,
            Objeto::CampoBufer(CampoBufer {
                bufer,
                bit_inicio,
                bits,
            }),
        )?;
        Ok(Dato::Ninguno)
    }
}
