//! Espacios de regiones que atiende el núcleo además de memoria, puertos y
//! configuración PCI: `SystemCMOS` y PCC (Platform Communications Channel,
//! ACPI 6.5, capítulo 14).
//!
//! # PCC
//! Una región PCC es la memoria compartida de un subespacio de la PCCT, sin
//! los 4 bytes de su firma. El AML arma el pedido en una copia propia y,
//! cuando escribe el campo de la orden, la transacción se hace entera: copia
//! a la memoria compartida, timbre, espera con plazo y copia de la respuesta.
//! Se atienden los subespacios de tipo 0 a 3; el 4 (la plataforma es quien
//! pide) y el 5 (registros) devuelven un error claro.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::{Cache, Error};

use super::aml::{self, AccesoRegion, ClaseErrorAml, ErrorAml, ManejadorRegion, espacios};
use super::fadt::DireccionGenerica;

fn error(clase: ClaseErrorAml, detalle: alloc::string::String) -> ErrorAml {
    ErrorAml::nuevo(clase, detalle)
}

/// Deja pasar `ns` durmiendo si se puede (hilo con interrupciones) y girando
/// si no (arranque, suspensión).
pub(super) fn pausar(ns: u64) {
    if !crate::tareas::hilo_actual_crudo().is_null() && crate::cpu::registros::interrupciones_habilitadas() {
        crate::tareas::espera::dormir_ns(ns);
    } else {
        crate::reloj::esperar_ns(ns);
    }
}

/// Instala los manejadores que hacen falta (sus aparatos reciben `_REG`).
/// Con hilos y el intérprete listos.
pub fn iniciar() {
    if let Err(e) = aml::instalar_manejador(espacios::CMOS, Box::new(Cmos)) {
        crate::error!("acpi: no se pudo atender SystemCMOS: {}", e);
    }
    if super::tabla(*b"PCCT", 0).is_some()
        && let Err(e) = aml::instalar_manejador(espacios::PCC, Box::new(Pcc { canales: BTreeMap::new() }))
    {
        crate::error!("acpi: no se pudo atender PCC: {}", e);
    }
}

// --- SystemCMOS ---------------------------------------------------------------------------

struct Cmos;

impl Cmos {
    fn registro(acceso: &AccesoRegion<'_>, i: u64) -> Result<u8, ErrorAml> {
        acceso
            .direccion
            .checked_add(i)
            .and_then(|d| u8::try_from(d).ok())
            .filter(|&r| r <= 0x7F)
            .ok_or_else(|| {
                error(
                    ClaseErrorAml::FueraDeRango,
                    alloc::format!("registro {:#x} del CMOS; se atienden los primeros 128", acceso.direccion),
                )
            })
    }

    fn fallo(e: Error, registro: u8) -> ErrorAml {
        error(ClaseErrorAml::Hardware, alloc::format!("registro {:#x} del CMOS: {:?}", registro, e))
    }
}

impl ManejadorRegion for Cmos {
    fn leer(&mut self, acceso: &AccesoRegion<'_>) -> Result<u64, ErrorAml> {
        let mut valor = 0u64;
        for i in 0..u64::from(acceso.ancho_bits / 8).min(8) {
            let r = Cmos::registro(acceso, i)?;
            let byte = crate::reloj::rtc::cmos_leer(r).map_err(|e| Cmos::fallo(e, r))?;
            valor |= u64::from(byte) << (8 * i);
        }
        Ok(valor)
    }

    fn escribir(&mut self, acceso: &AccesoRegion<'_>, valor: u64) -> Result<(), ErrorAml> {
        for i in 0..u64::from(acceso.ancho_bits / 8).min(8) {
            let r = Cmos::registro(acceso, i)?;
            crate::reloj::rtc::cmos_escribir(r, (valor >> (8 * i)) as u8).map_err(|e| Cmos::fallo(e, r))?;
        }
        Ok(())
    }

    fn transferir(&mut self, _: &AccesoRegion<'_>, _: &mut Vec<u8>, _: bool) -> Result<(), ErrorAml> {
        Err(error(ClaseErrorAml::TipoInvalido, "SystemCMOS no tiene transacciones de búfer".into()))
    }
}

// --- PCC ----------------------------------------------------------------------------------

/// Desplazamiento del primer subespacio en la PCCT.
const PCCT_SUBESPACIOS: usize = 48;
/// La firma de la memoria compartida, que la región no incluye.
const LARGO_FIRMA: u64 = 4;
/// Memoria compartida más grande que se acepta.
const MAX_COMPARTIDA: u64 = 1 << 20;
/// Bits del estado de los subespacios 0 a 2.
const ESTADO_COMPLETA: u16 = 1 << 0;
const ESTADO_ERROR: u16 = 1 << 2;
/// Cuántas veces la latencia declarada se espera, y entre qué extremos.
const FACTOR_LATENCIA: u64 = 500;
const PLAZO_MINIMO_NS: u64 = 100_000_000;
const PLAZO_MAXIMO_NS: u64 = 2_000_000_000;
const PASO_NS: u64 = 10_000;

/// Un registro con lo que se conserva y lo que se pone al escribirlo.
struct Orden {
    registro: DireccionGenerica,
    conservar: u64,
    poner: u64,
}

impl Orden {
    fn dar(&self) -> Result<(), Error> {
        let actual = if self.conservar == 0 { 0 } else { self.registro.leer()? };
        self.registro.escribir((actual & self.conservar) | self.poner)
    }
}

/// Lo que solo tienen los subespacios extendidos (tipo 3).
struct Extendido {
    completa: DireccionGenerica,
    mascara_completa: u64,
    empezar: Option<Orden>,
    error: Option<(DireccionGenerica, u64)>,
}

struct Canal {
    /// Dirección virtual de la memoria compartida (con su firma).
    memoria: usize,
    largo: usize,
    timbre: Option<Orden>,
    plazo_ns: u64,
    pausa_ns: u64,
    extendido: Option<Extendido>,
    /// Copia donde el AML arma el pedido y lee la respuesta (sin la firma).
    copia: Vec<u8>,
}

struct Pcc {
    canales: BTreeMap<u8, Canal>,
}

fn u32_en(b: &[u8], i: usize) -> Option<u32> {
    let x = b.get(i..i.checked_add(4)?)?;
    Some(u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

fn u64_en(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from(u32_en(b, i)?) | (u64::from(u32_en(b, i + 4)?) << 32))
}

fn orden_en(b: &[u8], i: usize) -> Option<Orden> {
    let registro = DireccionGenerica::desde_bytes(b.get(i..i.checked_add(12)?)?)?;
    Some(Orden { registro, conservar: u64_en(b, i + 12)?, poner: u64_en(b, i + 20)? })
}

/// El subespacio número `n` de la PCCT.
fn subespacio(n: u8) -> Option<&'static [u8]> {
    let tabla = super::tabla(*b"PCCT", 0)?;
    let mut inicio = PCCT_SUBESPACIOS;
    for i in 0..=n {
        let largo = usize::from(*tabla.get(inicio.checked_add(1)?)?);
        if largo < 2 {
            return None;
        }
        let fin = inicio.checked_add(largo)?;
        let entrada = tabla.get(inicio..fin)?;
        if i == n {
            return Some(entrada);
        }
        inicio = fin;
    }
    None
}

impl Canal {
    fn abrir(n: u8) -> Result<Canal, ErrorAml> {
        let formato = |que: &str| error(ClaseErrorAml::Formato, alloc::format!("subespacio PCC {}: {}", n, que));
        let s = subespacio(n)
            .ok_or_else(|| error(ClaseErrorAml::NoEncontrado, alloc::format!("la PCCT no tiene el subespacio {}", n)))?;
        let corto = || formato("la entrada de la PCCT está incompleta");
        let base = u64_en(s, 8).ok_or_else(corto)?;
        let (largo, timbre, latencia_us, pausa_us, extendido) = match s[0] {
            0..=2 => (
                u64_en(s, 16).ok_or_else(corto)?,
                orden_en(s, 24),
                u32_en(s, 52).ok_or_else(corto)?,
                s.get(60..62).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]]))).ok_or_else(corto)?,
                None,
            ),
            3 => {
                let completa = s
                    .get(96..108)
                    .and_then(DireccionGenerica::desde_bytes)
                    .ok_or_else(|| formato("no tiene registro de orden completa"))?;
                let error_en = s.get(144..156).and_then(DireccionGenerica::desde_bytes);
                let mascara_error = u64_en(s, 156).ok_or_else(corto)?;
                (
                    u64::from(u32_en(s, 16).ok_or_else(corto)?),
                    orden_en(s, 20),
                    u32_en(s, 48).ok_or_else(corto)?,
                    u32_en(s, 56).ok_or_else(corto)?,
                    Some(Extendido {
                        completa,
                        mascara_completa: u64_en(s, 108).ok_or_else(corto)?,
                        empezar: orden_en(s, 116),
                        error: error_en.map(|r| (r, mascara_error)),
                    }),
                )
            }
            tipo => {
                return Err(error(
                    ClaseErrorAml::SinManejador,
                    alloc::format!("el subespacio PCC {} es de tipo {}, que no se atiende", n, tipo),
                ));
            }
        };
        if !(16..=MAX_COMPARTIDA).contains(&largo) || base == 0 {
            return Err(formato("su memoria compartida no es válida"));
        }
        let memoria = super::tablas::mapear(base, largo as usize, Cache::SinCache)
            .map_err(|e| error(ClaseErrorAml::Hardware, alloc::format!("memoria del subespacio PCC {}: {:?}", n, e)))?;
        let mut canal = Canal {
            memoria,
            largo: largo as usize,
            timbre,
            plazo_ns: (u64::from(latencia_us) * 1000 * FACTOR_LATENCIA).clamp(PLAZO_MINIMO_NS, PLAZO_MAXIMO_NS),
            pausa_ns: u64::from(pausa_us).saturating_mul(1000).min(PLAZO_MAXIMO_NS),
            extendido,
            copia: Vec::new(),
        };
        let util = canal.largo - LARGO_FIRMA as usize;
        canal
            .copia
            .try_reserve_exact(util)
            .map_err(|_| error(ClaseErrorAml::SinMemoria, "no hay memoria para la copia de un canal PCC".into()))?;
        canal.copia.resize(util, 0);
        canal.traer();
        Ok(canal)
    }

    fn byte(&self, i: usize) -> *mut u8 {
        // Quien llama asegura `i < largo`.
        (self.memoria + i) as *mut u8
    }

    fn traer(&mut self) {
        for i in 0..self.copia.len() {
            // SEGURIDAD: `i + 4 < largo`, dentro de la memoria compartida
            // mapeada sin caché en `abrir`, que no se desmapea.
            self.copia[i] = unsafe { read_volatile(self.byte(i + LARGO_FIRMA as usize)) };
        }
    }

    fn llevar(&self) {
        for (i, b) in self.copia.iter().enumerate() {
            // SEGURIDAD: igual que en `traer`.
            unsafe { write_volatile(self.byte(i + LARGO_FIRMA as usize), *b) };
        }
    }

    /// Estado de los subespacios 0 a 2 (bytes 6 y 7 de la memoria compartida).
    fn estado(&self) -> u16 {
        // SEGURIDAD: `largo >= 16`.
        unsafe { u16::from_le_bytes([read_volatile(self.byte(6)), read_volatile(self.byte(7))]) }
    }

    fn completa(&self) -> Result<bool, Error> {
        match &self.extendido {
            Some(e) => Ok(e.completa.leer()? & e.mascara_completa != 0),
            None => Ok(self.estado() & ESTADO_COMPLETA != 0),
        }
    }

    fn esperar_completa(&self) -> Result<(), Error> {
        let inicio = crate::reloj::monotonico();
        while !self.completa()? {
            let pasado = crate::reloj::monotonico().saturating_sub(inicio).max(0) as u64;
            if pasado >= self.plazo_ns {
                return Err(Error::PlazoVencido);
            }
            if pasado < 1_000_000 {
                crate::reloj::esperar_ns(PASO_NS);
            } else {
                pausar(PASO_NS * 10);
            }
        }
        Ok(())
    }

    /// `true` si el byte `i` de la región es de la orden.
    fn es_orden(&self, i: usize) -> bool {
        if self.extendido.is_some() { (8..12).contains(&i) } else { i < 2 }
    }

    /// Manda el pedido y trae la respuesta.
    fn transar(&mut self) -> Result<(), Error> {
        self.esperar_completa()?;
        if self.extendido.is_none() {
            // El estado lo lleva quien no manda: se entrega limpio.
            for b in self.copia.iter_mut().skip(2).take(2) {
                *b = 0;
            }
        }
        self.llevar();
        if let Some(empezar) = self.extendido.as_ref().and_then(|e| e.empezar.as_ref()) {
            empezar.dar()?;
        }
        if let Some(timbre) = &self.timbre {
            timbre.dar()?;
        }
        self.esperar_completa()?;
        let con_error = match &self.extendido {
            Some(e) => match &e.error {
                Some((registro, mascara)) => registro.leer()? & mascara != 0,
                None => false,
            },
            None => self.estado() & ESTADO_ERROR != 0,
        };
        self.traer();
        if self.pausa_ns > 0 {
            crate::reloj::esperar_ns(self.pausa_ns.min(1_000_000));
        }
        if con_error { Err(Error::Hardware) } else { Ok(()) }
    }
}

impl Pcc {
    /// El canal del acceso y el byte de la región.
    fn canal(&mut self, acceso: &AccesoRegion<'_>) -> Result<(&mut Canal, usize), ErrorAml> {
        let n = u8::try_from(acceso.base)
            .map_err(|_| error(ClaseErrorAml::FueraDeRango, alloc::format!("subespacio PCC {}", acceso.base)))?;
        if !self.canales.contains_key(&n) {
            self.canales.insert(n, Canal::abrir(n)?);
        }
        let inicio = acceso.direccion.wrapping_sub(acceso.base) as usize;
        let ancho = usize::from(acceso.ancho_bits / 8);
        match self.canales.get_mut(&n) {
            Some(c) if inicio.checked_add(ancho).is_some_and(|f| f <= c.copia.len()) => Ok((c, inicio)),
            _ => Err(error(
                ClaseErrorAml::FueraDeRango,
                alloc::format!("acceso en +{:#x} fuera del subespacio PCC {}", inicio, n),
            )),
        }
    }
}

impl ManejadorRegion for Pcc {
    fn leer(&mut self, acceso: &AccesoRegion<'_>) -> Result<u64, ErrorAml> {
        let ancho = usize::from(acceso.ancho_bits / 8);
        let (canal, inicio) = self.canal(acceso)?;
        Ok(canal.copia[inicio..inicio + ancho].iter().rev().fold(0u64, |a, &b| (a << 8) | u64::from(b)))
    }

    fn escribir(&mut self, acceso: &AccesoRegion<'_>, valor: u64) -> Result<(), ErrorAml> {
        let ancho = usize::from(acceso.ancho_bits / 8);
        let (canal, inicio) = self.canal(acceso)?;
        for i in 0..ancho {
            canal.copia[inicio + i] = (valor >> (8 * i)) as u8;
        }
        // El campo de la orden puede escribirse en varios accesos: se manda
        // con el que lleva su último byte.
        let ultimo = if canal.extendido.is_some() { 11 } else { 1 };
        let toca_orden = (inicio..inicio + ancho).any(|i| canal.es_orden(i));
        if toca_orden && (inicio + ancho > ultimo || (canal.extendido.is_none() && inicio == 0)) {
            canal.transar().map_err(|e| {
                error(
                    if e == Error::PlazoVencido { ClaseErrorAml::TiempoAgotado } else { ClaseErrorAml::Hardware },
                    alloc::format!("la orden al subespacio PCC {} falló: {:?}", acceso.base, e),
                )
            })?;
        }
        Ok(())
    }

    fn transferir(&mut self, _: &AccesoRegion<'_>, _: &mut Vec<u8>, _: bool) -> Result<(), ErrorAml> {
        Err(error(ClaseErrorAml::TipoInvalido, "PCC no tiene transacciones de búfer".into()))
    }
}
