//! Resolución de símbolos y reubicaciones.
//!
//! Orden de búsqueda de un símbolo (alcance global): el programa, después
//! cada biblioteca en el orden de carga y al final los símbolos propios del
//! cargador (`__tls_get_addr`). Un símbolo local, protegido o de un módulo
//! con `DT_SYMBOLIC` se busca primero en su propio módulo.
//!
//! Las reubicaciones se aplican módulo por módulo, de la última biblioteca al
//! programa (así, una copia del programa lee datos de una biblioteca ya
//! reubicada), escribiendo directo en la memoria del módulo: solo se acepta
//! un destino dentro de un segmento escribible. Las que llaman código del
//! módulo (`R_X86_64_IRELATIVE` y las que apuntan a una función indirecta)
//! se dejan para el final, cuando todos los módulos están reubicados.
//! Cada problema se junta y se informa completo al terminar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr;

use biblioteca as nv;
use cargador_dinamico::elf_dinamico::{Dinamica, Imagen, Simbolo, dispersion_elf, dispersion_gnu, reubicacion, simbolo};
use nv::Error;

use crate::carga::{Mapeado, Problema, problema};
use crate::tls::{self, Tabla};

/// Máximo de problemas que se juntan antes de dejar de reubicar.
const MAX_PROBLEMAS: usize = 32;

/// Un módulo listo para enlazar.
pub struct Modulo<'a> {
    pub nombre: &'a str,
    pub imagen: Imagen<'a>,
    pub mapeado: Mapeado,
    /// Índice de su bloque de TLS en la tabla, si tiene.
    pub tls: Option<usize>,
}

/// Dónde está definido un símbolo.
#[derive(Clone, Copy)]
enum Definicion {
    /// En el módulo `modulo`, con este símbolo.
    Modulo { modulo: usize, simbolo: Simbolo },
    /// Uno propio del cargador, en esta dirección.
    Propio(u64),
    /// Débil sin definición: vale 0.
    Nula,
}

/// Una reubicación que llama a un resolvedor: se escribe lo que devuelve
/// `resolvedor()` más `sumando`, en 8 bytes.
pub struct Diferida {
    pub destino: u64,
    pub resolvedor: u64,
    pub sumando: u64,
}

/// Símbolos propios del cargador que pueden usar los módulos.
fn propio(nombre: &str) -> Option<u64> {
    match nombre {
        "__tls_get_addr" => Some(tls::tls_get_addr as *const () as u64),
        _ => None,
    }
}

pub struct Enlazador<'m, 'a> {
    pub modulos: &'m [Modulo<'a>],
    pub tls: &'m Tabla,
    pub problemas: Vec<String>,
    pub diferidas: Vec<Diferida>,
    pub aplicadas: usize,
}

impl<'m, 'a> Enlazador<'m, 'a> {
    pub fn nuevo(modulos: &'m [Modulo<'a>], tls: &'m Tabla) -> Self {
        Enlazador { modulos, tls, problemas: Vec::new(), diferidas: Vec::new(), aplicadas: 0 }
    }

    fn anotar(&mut self, texto: String) {
        if self.problemas.len() < MAX_PROBLEMAS {
            self.problemas.push(texto);
        }
    }

    fn dinamica(&self, m: usize) -> Option<&'m Dinamica<'a>> {
        let modulos: &'m [Modulo<'a>] = self.modulos;
        modulos[m].imagen.dinamica.as_ref()
    }

    /// Busca `nombre` en el alcance global, saltando el módulo `saltar`.
    fn buscar_global(&self, nombre: &str, saltar: Option<usize>) -> Option<Definicion> {
        let gnu = dispersion_gnu(nombre);
        let elf = dispersion_elf(nombre);
        for (i, modulo) in self.modulos.iter().enumerate() {
            if Some(i) == saltar {
                continue;
            }
            if let Some(d) = modulo.imagen.dinamica.as_ref()
                && let Some(s) = d.buscar(nombre, gnu, elf)
            {
                return Some(Definicion::Modulo { modulo: i, simbolo: s });
            }
        }
        propio(nombre).map(Definicion::Propio)
    }

    /// Resuelve el símbolo `indice` de las reubicaciones del módulo `m`.
    /// `copia`: para `R_X86_64_COPY`, que busca fuera del propio módulo.
    fn resolver(&mut self, m: usize, indice: u32, copia: bool) -> Option<(Definicion, Simbolo, &'a str)> {
        let nombre_modulo = self.modulos[m].nombre;
        let Some(d) = self.dinamica(m) else {
            self.anotar(format!("«{nombre_modulo}»: reubicación con símbolo sin tabla dinámica"));
            return None;
        };
        let Some(s) = d.simbolo(indice) else {
            self.anotar(format!("«{nombre_modulo}»: símbolo {indice} fuera de su tabla"));
            return None;
        };
        let nombre = d.nombre(&s).unwrap_or("");
        let local = s.union() == simbolo::STB_LOCAL;
        let propio_primero = s.definido()
            && !copia
            && (local || s.visibilidad() == simbolo::STV_PROTECTED || d.simbolica);
        if propio_primero {
            return Some((Definicion::Modulo { modulo: m, simbolo: s }, s, nombre));
        }
        let saltar = if copia { Some(m) } else { None };
        match self.buscar_global(nombre, saltar) {
            Some(def) => Some((def, s, nombre)),
            None if s.union() == simbolo::STB_WEAK => Some((Definicion::Nula, s, nombre)),
            None => {
                self.anotar(format!("«{nombre_modulo}» usa «{nombre}», que no define ningún módulo"));
                None
            }
        }
    }

    /// Dirección de una definición. `Err(resolvedor)` si es una función
    /// indirecta, que hay que llamar.
    fn direccion(&self, def: Definicion) -> Result<u64, u64> {
        match def {
            Definicion::Modulo { modulo, simbolo: s } => {
                let valor = self.modulos[modulo].mapeado.base.wrapping_add(s.valor);
                if s.tipo() == simbolo::STT_GNU_IFUNC { Err(valor) } else { Ok(valor) }
            }
            Definicion::Propio(direccion) => Ok(direccion),
            Definicion::Nula => Ok(0),
        }
    }

    fn escribir64(&mut self, m: usize, destino: u64, valor: u64, tipo: u32) {
        if !self.modulos[m].mapeado.escribible(destino, 8) {
            self.fuera(m, destino, tipo);
            return;
        }
        // SEGURIDAD: `destino` está dentro de un segmento escribible de este
        // módulo, mapeado por el cargador, que nadie más usa todavía.
        unsafe { ptr::write_unaligned(destino as *mut u64, valor) };
        self.aplicadas += 1;
    }

    fn escribir32(&mut self, m: usize, destino: u64, valor: u32, tipo: u32) {
        if !self.modulos[m].mapeado.escribible(destino, 4) {
            self.fuera(m, destino, tipo);
            return;
        }
        // SEGURIDAD: igual que en `escribir64`.
        unsafe { ptr::write_unaligned(destino as *mut u32, valor) };
        self.aplicadas += 1;
    }

    fn fuera(&mut self, m: usize, destino: u64, tipo: u32) {
        let modulo = &self.modulos[m];
        self.anotar(format!(
            "«{}»: {} en {:#x} (desplazamiento {:#x}) no cae en un segmento escribible",
            modulo.nombre,
            reubicacion::nombre(tipo),
            destino,
            destino.wrapping_sub(modulo.mapeado.base)
        ));
    }

    /// Bloque de TLS de una definición (para las reubicaciones de TLS).
    fn bloque_tls(&mut self, m: usize, def: Option<Definicion>, nombre: &str) -> Option<(u64, u64)> {
        let modulo = match def {
            None => m,
            Some(Definicion::Modulo { modulo, simbolo: s }) => {
                if s.tipo() != simbolo::STT_TLS {
                    let origen = self.modulos[m].nombre;
                    self.anotar(format!("«{origen}»: reubicación de TLS hacia «{nombre}», que no es una variable local de hilo"));
                    return None;
                }
                modulo
            }
            Some(_) => {
                let origen = self.modulos[m].nombre;
                self.anotar(format!("«{origen}»: reubicación de TLS hacia «{nombre}», que no tiene bloque de TLS"));
                return None;
            }
        };
        match self.modulos[modulo].tls.and_then(|i| self.tls.bloques.get(i)) {
            Some(b) => Some((b.id, b.desplazamiento)),
            None => {
                let duenio = self.modulos[modulo].nombre;
                self.anotar(format!("«{duenio}» no tiene PT_TLS y se le pide una variable local de hilo («{nombre}»)"));
                None
            }
        }
    }

    /// Aplica todas las reubicaciones del módulo `m` (salvo las diferidas).
    pub fn reubicar(&mut self, m: usize) {
        let base = self.modulos[m].mapeado.base;
        let Some(d) = self.dinamica(m) else { return };
        let relr = d.relativas_compactas();
        let relas: Vec<_> = d.reubicaciones().collect();
        for direccion in relr {
            let destino = base.wrapping_add(direccion);
            if !self.modulos[m].mapeado.escribible(destino, 8) {
                self.fuera(m, destino, reubicacion::RELATIVA);
                continue;
            }
            // SEGURIDAD: destino escribible de este módulo (comprobado arriba).
            let actual = unsafe { ptr::read_unaligned(destino as *const u64) };
            self.escribir64(m, destino, base.wrapping_add(actual), reubicacion::RELATIVA);
        }
        for r in relas {
            if self.problemas.len() >= MAX_PROBLEMAS {
                return;
            }
            let destino = base.wrapping_add(r.desplazamiento);
            let a = r.sumando as u64;
            match r.tipo {
                reubicacion::NINGUNA => {}
                reubicacion::RELATIVA => self.escribir64(m, destino, base.wrapping_add(a), r.tipo),
                reubicacion::IRELATIVA => {
                    if self.modulos[m].mapeado.escribible(destino, 8) {
                        self.diferidas.push(Diferida { destino, resolvedor: base.wrapping_add(a), sumando: 0 });
                    } else {
                        self.fuera(m, destino, r.tipo);
                    }
                }
                reubicacion::R64 | reubicacion::GLOB_DAT | reubicacion::JUMP_SLOT => {
                    let Some((def, _, _)) = self.resolver(m, r.simbolo, false) else { continue };
                    let sumando = if r.tipo == reubicacion::R64 { a } else { 0 };
                    match self.direccion(def) {
                        Ok(valor) => self.escribir64(m, destino, valor.wrapping_add(sumando), r.tipo),
                        Err(resolvedor) => {
                            if self.modulos[m].mapeado.escribible(destino, 8) {
                                self.diferidas.push(Diferida { destino, resolvedor, sumando });
                            } else {
                                self.fuera(m, destino, r.tipo);
                            }
                        }
                    }
                }
                reubicacion::R32 | reubicacion::R32S => {
                    let Some((def, _, nombre)) = self.resolver(m, r.simbolo, false) else { continue };
                    let Ok(valor) = self.direccion(def) else {
                        let origen = self.modulos[m].nombre;
                        self.anotar(format!("«{origen}»: reubicación de 32 bits hacia la función indirecta «{nombre}»"));
                        continue;
                    };
                    let total = valor.wrapping_add(a);
                    let cabe = if r.tipo == reubicacion::R32 {
                        total <= u64::from(u32::MAX)
                    } else {
                        (total as i64) >= i64::from(i32::MIN) && (total as i64) <= i64::from(i32::MAX)
                    };
                    if cabe {
                        self.escribir32(m, destino, total as u32, r.tipo);
                    } else {
                        let origen = self.modulos[m].nombre;
                        self.anotar(format!(
                            "«{origen}»: {} hacia «{nombre}» ({total:#x}) no cabe en 32 bits",
                            reubicacion::nombre(r.tipo)
                        ));
                    }
                }
                reubicacion::COPIA => self.copiar(m, destino, r.simbolo),
                reubicacion::DTPMOD64 | reubicacion::DTPOFF64 | reubicacion::TPOFF64 | reubicacion::TPOFF32 => {
                    let (def, valor, nombre) = if r.simbolo == 0 {
                        (None, 0u64, "")
                    } else {
                        let Some((def, _, nombre)) = self.resolver(m, r.simbolo, false) else { continue };
                        let valor = match def {
                            Definicion::Modulo { simbolo: s, .. } => s.valor,
                            _ => 0,
                        };
                        (Some(def), valor, nombre)
                    };
                    let Some((id, desplazamiento)) = self.bloque_tls(m, def, nombre) else { continue };
                    match r.tipo {
                        reubicacion::DTPMOD64 => self.escribir64(m, destino, id, r.tipo),
                        reubicacion::DTPOFF64 => self.escribir64(m, destino, valor.wrapping_add(a), r.tipo),
                        reubicacion::TPOFF64 => {
                            self.escribir64(m, destino, valor.wrapping_add(a).wrapping_sub(desplazamiento), r.tipo)
                        }
                        _ => {
                            let total = valor.wrapping_add(a).wrapping_sub(desplazamiento) as i64;
                            if total >= i64::from(i32::MIN) && total <= i64::from(i32::MAX) {
                                self.escribir32(m, destino, total as i32 as u32, r.tipo);
                            } else {
                                let origen = self.modulos[m].nombre;
                                self.anotar(format!("«{origen}»: R_X86_64_TPOFF32 de «{nombre}» no cabe en 32 bits"));
                            }
                        }
                    }
                }
                otro => {
                    let origen = self.modulos[m].nombre;
                    self.anotar(format!(
                        "«{origen}»: reubicación de tipo {otro} ({}) en {:#x}, que este cargador no aplica",
                        reubicacion::nombre(otro),
                        r.desplazamiento
                    ));
                }
            }
        }
    }

    /// `R_X86_64_COPY`: copia el contenido del símbolo desde el módulo que lo
    /// define (otro que este) al destino, con el tamaño que dice este módulo.
    fn copiar(&mut self, m: usize, destino: u64, indice: u32) {
        let Some((def, s, nombre)) = self.resolver(m, indice, true) else { return };
        let origen_modulo = self.modulos[m].nombre;
        let Definicion::Modulo { modulo, simbolo: definido } = def else {
            self.anotar(format!("«{origen_modulo}»: R_X86_64_COPY de «{nombre}» sin definición en otro módulo"));
            return;
        };
        if definido.tipo() == simbolo::STT_GNU_IFUNC || definido.tamano < s.tamano {
            self.anotar(format!(
                "«{origen_modulo}»: R_X86_64_COPY de «{nombre}» ({} bytes) desde una definición de {} bytes",
                s.tamano, definido.tamano
            ));
            return;
        }
        let origen = self.modulos[modulo].mapeado.base.wrapping_add(definido.valor);
        if !self.modulos[m].mapeado.escribible(destino, s.tamano) || !self.modulos[modulo].mapeado.contiene(origen, s.tamano) {
            self.fuera(m, destino, reubicacion::COPIA);
            return;
        }
        // SEGURIDAD: el destino es escribible y propio de este módulo, y el
        // origen es parte de un módulo mapeado (comprobados arriba); son
        // módulos distintos, así que no se solapan.
        unsafe { ptr::copy_nonoverlapping(origen as *const u8, destino as *mut u8, s.tamano as usize) };
        self.aplicadas += 1;
    }

    /// Llama a cada resolvedor diferido y escribe lo que devuelve.
    pub fn aplicar_diferidas(&mut self) {
        let diferidas = core::mem::take(&mut self.diferidas);
        for d in &diferidas {
            // SEGURIDAD: `resolvedor` es la dirección (con base) de una función
            // indirecta de un módulo ya mapeado y reubicado; por convención no
            // recibe argumentos y devuelve la dirección elegida.
            let resolvedor: extern "C" fn() -> u64 = unsafe { core::mem::transmute(d.resolvedor as usize) };
            let valor = resolvedor().wrapping_add(d.sumando);
            // SEGURIDAD: el destino se comprobó escribible al diferirlo.
            unsafe { ptr::write_unaligned(d.destino as *mut u64, valor) };
            self.aplicadas += 1;
        }
    }

    /// Termina con todos los problemas juntos, si hubo.
    pub fn resultado(self) -> Result<usize, Problema> {
        if self.problemas.is_empty() {
            return Ok(self.aplicadas);
        }
        let mut texto = format!("{} problemas al enlazar:", self.problemas.len());
        for p in &self.problemas {
            texto.push_str("\n  ");
            texto.push_str(p);
        }
        Err(problema(Error::NoEncontrado, texto))
    }
}
