//! Tarjetas y chips SDIO: identificación (CMD5), CCCR y CIS, y cada función
//! publicada como un aparato (`AparatoSdio`) que comparte la ranura.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::buses::sdio::AparatoSdio;
use controlador::espera;
use controlador::{Avisos, Causa, Fallo};

use crate::anfitrion::{Ancho, Anfitrion, Capacidades, Carga, Comando, Formato, Modo, Senal, uhs};
use crate::protocolo::{self as p, fallo};
use crate::sd::cambiar_a_180;

/// Registros de la función 0 (CCCR).
mod cccr {
    pub const VERSION: u32 = 0x00;
    pub const HABILITAR: u32 = 0x02;
    pub const LISTAS: u32 = 0x03;
    pub const INTERRUPCIONES: u32 = 0x04;
    pub const PENDIENTES: u32 = 0x05;
    pub const ABORTAR: u32 = 0x06;
    pub const BUS: u32 = 0x07;
    pub const CAPACIDADES: u32 = 0x08;
    pub const CIS: u32 = 0x09;
    pub const VELOCIDAD: u32 = 0x13;
    pub const UHS: u32 = 0x14;
}

/// Registros de cada función (FBR), en `n * 0x100`.
mod fbr {
    pub const CLASE: u32 = 0x00;
    pub const CLASE_EXTENDIDA: u32 = 0x01;
    pub const CIS: u32 = 0x09;
    pub const BLOQUE: u32 = 0x10;
}

const R5_ERRORES: u32 = (1 << 15) | (1 << 14) | (1 << 11) | (1 << 9) | (1 << 8);
const OCR_S18: u32 = 1 << 24;
const OCR_LISTA: u32 = 1 << 31;

/// La ranura, con lo que las funciones SDIO necesitan para trabajar.
pub struct Puerto {
    pub anfitrion: Box<dyn Anfitrion>,
    pub sdio: Option<Estado>,
}

/// Una función de la tarjeta.
#[derive(Clone, Debug, Default)]
pub struct Funcion {
    pub numero: u8,
    pub fabricante: u16,
    pub aparato: u16,
    pub clase: u8,
    pub bloque_maximo: u16,
    bloque: u16,
    plazo_habilitar_ms: u32,
}

pub struct Estado {
    /// Cambia cuando la tarjeta se va: los aparatos publicados dejan de servir.
    pub generacion: u32,
    pub rca: u16,
    pub funciones: Vec<Funcion>,
    /// CMD53 por bloques.
    bloques: bool,
    /// Alguna función pidió seguir encendida al suspender.
    pub mantener: u8,
    /// Función, puerto de avisos y número.
    avisos: Vec<(u8, Avisos, u32)>,
    pub notas: Vec<String>,
}

fn comando52(a: &mut dyn Anfitrion, funcion: u8, direccion: u32, escribir: Option<u8>) -> Result<u8, Fallo> {
    if direccion > 0x1_FFFF || funcion > 7 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("CMD52: función {} dirección {:#x} fuera de 17 bits", funcion, direccion)));
    }
    let mut argumento = (u32::from(funcion) << 28) | (direccion << 9);
    if let Some(v) = escribir {
        argumento |= (1 << 31) | u32::from(v);
    }
    let r = p::orden(a, p::IO_DIRECTA, argumento, Formato::R5).map_err(fallo)?;
    revisar_r5(52, funcion, direccion, r[0])?;
    Ok(r[0] as u8)
}

fn revisar_r5(orden: u8, funcion: u8, direccion: u32, r: u32) -> Result<(), Fallo> {
    if r & R5_ERRORES != 0 {
        return Err(Fallo::protocolo(format!("CMD{} a la función {} en {:#x}: respuesta R5 {:#06x} con errores", orden, funcion, direccion, r & 0xFFFF)));
    }
    Ok(())
}

fn leer(a: &mut dyn Anfitrion, direccion: u32) -> Result<u8, Fallo> {
    comando52(a, 0, direccion, None)
}

fn escribir(a: &mut dyn Anfitrion, direccion: u32, valor: u8) -> Result<(), Fallo> {
    comando52(a, 0, direccion, Some(valor)).map(|_| ())
}

/// CMD5 sin ventana: `Some(OCR)` si hay algo de entrada y salida.
pub fn sondear(a: &mut dyn Anfitrion) -> Option<u32> {
    let r = p::orden(a, p::SDIO_OCR, 0, Formato::R4).ok()?;
    // Bits 30:28, número de funciones.
    ((r[0] >> 28) & 7 != 0).then_some(r[0])
}

/// Reinicia la parte de entrada y salida (bit 3 de ABORTAR) antes de CMD0.
pub fn reiniciar_tarjeta(a: &mut dyn Anfitrion) {
    let actual = leer(a, cccr::ABORTAR).unwrap_or(0);
    let _ = escribir(a, cccr::ABORTAR, actual | 0x08);
}

/// Lee la cadena de tuplas CIS que apunta `puntero` y llama a `ver` con cada una.
fn cis(a: &mut dyn Anfitrion, puntero: u32, mut ver: impl FnMut(u8, &[u8])) -> Result<(), Fallo> {
    let mut pos = 0u32;
    for i in 0..3 {
        pos |= u32::from(leer(a, puntero + i)?) << (8 * i);
    }
    // Un CIS está en la zona común, a partir de 0x1000.
    if !(0x1000..0x1_8000).contains(&pos) {
        return Err(Fallo::protocolo(format!("el CIS apunta a {:#x}, fuera de la zona de tuplas", pos)));
    }
    let mut datos = [0u8; 255];
    for _ in 0..256 {
        let codigo = leer(a, pos)?;
        pos += 1;
        match codigo {
            0xFF => break,
            0x00 => continue,
            _ => {}
        }
        let largo = leer(a, pos)?;
        pos += 1;
        if largo == 0xFF {
            break;
        }
        let tupla = &mut datos[..usize::from(largo)];
        // Solo interesan MANFID y FUNCE; las demás no hace falta leerlas.
        if matches!(codigo, 0x20 | 0x22) {
            for (i, b) in tupla.iter_mut().enumerate() {
                *b = leer(a, pos + i as u32)?;
            }
            ver(codigo, tupla);
        }
        pos += u32::from(largo);
        if pos >= 0x1_8000 {
            break;
        }
    }
    Ok(())
}

/// De una tarjeta que contestó CMD5 a sus funciones leídas y el bus rápido.
/// `sin_180` se usa al repetir tras un cambio de voltaje fallido.
pub fn iniciar(a: &mut dyn Anfitrion, cap: &Capacidades, ocr_tarjeta: u32, sin_180: bool) -> Result<Estado, crate::sd::Problema> {
    let comunes = ocr_tarjeta & cap.ocr & 0x00FF_FF80;
    if comunes == 0 {
        return Err(Fallo::no_soportado(&format!("un voltaje común: la tarjeta SDIO pide {:#010x} y la ranura da {:#010x}", ocr_tarjeta, cap.ocr)).into());
    }
    let pide_180 = !sin_180 && cap.uhs != 0 && cap.senal_180;
    let pedido = comunes | if pide_180 { OCR_S18 } else { 0 };
    let mut r4 = 0;
    let lista = espera::hasta(1_000_000, || match p::orden(a, p::SDIO_OCR, pedido, Formato::R4) {
        Ok(r) => {
            r4 = r[0];
            r4 & OCR_LISTA != 0
        }
        Err(_) => false,
    });
    if !lista {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("CMD5: la tarjeta SDIO no quedó lista en 1 s (R4 {:#010x})", r4)).into());
    }
    let cuantas = ((r4 >> 28) & 7) as u8;
    let mut senal = Senal::V330;
    if pide_180 && r4 & OCR_S18 != 0 {
        if let Err(f) = cambiar_a_180(a) {
            return Err(crate::sd::Problema::SinCambioDeVoltaje(f));
        }
        senal = Senal::V180;
    }
    let r = p::orden(a, p::DIRECCION, 0, Formato::R6).map_err(fallo)?;
    let rca = (r[0] >> 16) as u16;
    p::orden_r1b(a, p::ELEGIR, u32::from(rca) << 16, 1000).map_err(fallo)?;
    a.reloj(25_000_000.min(cap.reloj_max))?;

    let version = leer(a, cccr::VERSION)?;
    let capacidades = leer(a, cccr::CAPACIDADES)?;
    let mut estado = Estado {
        generacion: 0,
        rca,
        funciones: Vec::new(),
        bloques: capacidades & 0x02 != 0,
        mantener: 0,
        avisos: Vec::new(),
        notas: Vec::new(),
    };
    if version & 0x0F > 3 {
        estado.notas.push(format!("CCCR de una versión desconocida ({:#04x})", version));
    }
    let mut comun = (0u16, 0u16);
    cis(a, cccr::CIS, |codigo, t| {
        if codigo == 0x20 && t.len() >= 4 {
            comun = (u16::from_le_bytes([t[0], t[1]]), u16::from_le_bytes([t[2], t[3]]));
        }
    })?;

    for n in 1..=cuantas {
        let base = u32::from(n) * 0x100;
        let mut f = Funcion { numero: n, fabricante: comun.0, aparato: comun.1, plazo_habilitar_ms: 1000, ..Funcion::default() };
        f.clase = leer(a, base + fbr::CLASE)? & 0x0F;
        if f.clase == 0x0F {
            f.clase = leer(a, base + fbr::CLASE_EXTENDIDA)?;
        }
        let version_cccr = version & 0x0F;
        let leido = cis(a, base + fbr::CIS, |codigo, t| {
            if codigo == 0x20 && t.len() >= 4 {
                f.fabricante = u16::from_le_bytes([t[0], t[1]]);
                f.aparato = u16::from_le_bytes([t[2], t[3]]);
            }
            // FUNCE de función (tipo 1): bloque máximo y plazo de habilitación.
            if codigo == 0x22 && t.first() == Some(&1) && t.len() >= 14 {
                f.bloque_maximo = u16::from_le_bytes([t[12], t[13]]);
                if version_cccr > 0 && t.len() >= 30 {
                    let plazo = u32::from(u16::from_le_bytes([t[28], t[29]])).saturating_mul(10);
                    f.plazo_habilitar_ms = plazo.max(100);
                }
            }
        });
        if let Err(e) = leido {
            estado.notas.push(format!("CIS de la función {}: {}", n, e.texto));
        }
        if f.bloque_maximo == 0 {
            f.bloque_maximo = 64;
        }
        estado.funciones.push(f);
    }

    velocidad(a, cap, &mut estado, version & 0x0F, capacidades, senal)?;
    Ok(estado)
}

fn velocidad(a: &mut dyn Anfitrion, cap: &Capacidades, estado: &mut Estado, version: u8, capacidades: u8, senal: Senal) -> Result<(), Fallo> {
    // 4 líneas, salvo en las de baja velocidad sin 4BLS.
    let lenta = capacidades & 0x40 != 0;
    let cuatro = cap.cuatro && (!lenta || capacidades & 0x80 != 0);
    if cuatro {
        let bus = leer(a, cccr::BUS)?;
        escribir(a, cccr::BUS, (bus & !0x03) | 0x02)?;
        a.ancho(Ancho::Cuatro)?;
    }
    if version < 2 {
        return Ok(());
    }
    let velocidades = leer(a, cccr::VELOCIDAD)?;
    if senal == Senal::V180 && version >= 3 && cuatro {
        let tarjeta = leer(a, cccr::UHS)?;
        // Bit de CCCR, bit de la ranura, función BSS, modo y reloj.
        let modos = [
            (0x02u8, uhs::SDR104, 3u8, Modo::Sdr104, 208_000_000),
            (0x04, uhs::DDR50, 4, Modo::Ddr50, 50_000_000),
            (0x01, uhs::SDR50, 2, Modo::Sdr50, 100_000_000),
        ];
        if let Some(&(_, _, bss, modo, hz)) = modos.iter().find(|(c, r, ..)| tarjeta & c != 0 && cap.uhs & r != 0) {
            escribir(a, cccr::VELOCIDAD, (velocidades & !0x0E) | (bss << 1))?;
            a.modo(modo)?;
            a.reloj(hz.min(cap.reloj_max))?;
            if modo != Modo::Ddr50 {
                a.afinar(p::AFINAR_SD, modo, Ancho::Cuatro).map_err(|e| Fallo::protocolo(format!("afinación SDIO en {}: {}", modo.nombre(), e.texto)))?;
            }
            return Ok(());
        }
    }
    if cap.alta && velocidades & 0x01 != 0 {
        escribir(a, cccr::VELOCIDAD, (velocidades & !0x0E) | 0x02)?;
        a.modo(Modo::SdAlta)?;
        a.reloj(50_000_000.min(cap.reloj_max))?;
    }
    Ok(())
}

impl Estado {
    /// Vuelve a escribir las interrupciones habilitadas y deja pasar la de la
    /// tarjeta si alguna función la espera.
    fn programar_interrupciones(&self, a: &mut dyn Anfitrion) -> Result<(), Fallo> {
        let mut mascara = 0u8;
        for (n, ..) in &self.avisos {
            mascara |= 1 << n;
        }
        if mascara != 0 {
            mascara |= 1;
        }
        escribir(a, cccr::INTERRUPCIONES, mascara)?;
        a.interrupcion_tarjeta(mascara != 0);
        Ok(())
    }

    /// La tarjeta pidió atención: avisa a cada función con algo pendiente. Si
    /// nadie tiene nada, se vuelve a dejar pasar.
    pub fn repartir(&mut self, a: &mut dyn Anfitrion) -> Result<(), Fallo> {
        let pendientes = leer(a, cccr::PENDIENTES)?;
        let mut avisadas = false;
        for (n, avisos, numero) in &self.avisos {
            if pendientes & (1 << n) != 0 {
                avisadas = avisos.avisar(*numero, [0; 4]).is_ok() || avisadas;
            }
        }
        if !avisadas {
            a.interrupcion_tarjeta(true);
        }
        Ok(())
    }
}

/// La función `numero` de la tarjeta de una ranura, para su controlador.
pub struct Aparato {
    puerto: Arc<Mutex<Puerto>>,
    generacion: u32,
    funcion: Funcion,
    /// Para reiniciar la tarjeta entera.
    cap: Capacidades,
}

impl Aparato {
    pub fn nuevo(puerto: Arc<Mutex<Puerto>>, generacion: u32, funcion: Funcion, cap: Capacidades) -> Aparato {
        Aparato { puerto, generacion, funcion, cap }
    }

    /// Con la ranura tomada, si la tarjeta sigue siendo la misma.
    fn con<T>(&self, hacer: impl FnOnce(&mut dyn Anfitrion, &mut Estado) -> Result<T, Fallo>) -> Result<T, Fallo> {
        let mut guarda = self.puerto.tomar();
        let puerto = &mut *guarda;
        match puerto.sdio.as_mut() {
            Some(e) if e.generacion == self.generacion => hacer(puerto.anfitrion.as_mut(), e),
            _ => Err(Fallo::ausente("la tarjeta SDIO se quitó o se volvió a identificar")),
        }
    }

    fn varios(&self, direccion: u32, mut datos: Datos<'_>, fija: bool) -> Result<(), Fallo> {
        let n = self.funcion.numero;
        self.con(|a, e| {
            let cap = a.capacidades();
            let bloque = e.funciones.iter().find(|f| f.numero == n).map_or(0, |f| usize::from(f.bloque));
            let bytes_byte = usize::from(self.funcion.bloque_maximo).clamp(1, 512);
            let largo = datos.largo();
            let mut hecho = 0usize;
            while hecho < largo {
                let queda = largo - hecho;
                let donde = if fija { direccion } else { direccion.saturating_add(hecho as u32) };
                let por_bloques = e.bloques && bloque > 0 && queda >= bloque;
                let (tam, cuantos) = if por_bloques {
                    let maximo = (cap.bloques as usize).saturating_mul(512) / bloque;
                    (bloque, (queda / bloque).min(maximo.clamp(1, 511)))
                } else {
                    (queda.min(bytes_byte), 1)
                };
                if donde > 0x1_FFFF {
                    return Err(Fallo::nuevo(Causa::Argumento, format!("CMD53: la dirección {:#x} no cabe en 17 bits", donde)));
                }
                let mut argumento = (u32::from(n) << 28) | (donde << 9);
                if !fija {
                    argumento |= 1 << 26;
                }
                if por_bloques {
                    argumento |= (1 << 27) | (cuantos as u32 & 0x1FF);
                } else {
                    // En modo byte, 0 son 512.
                    argumento |= tam as u32 & 0x1FF;
                }
                let comando = Comando {
                    indice: p::IO_VARIOS,
                    argumento: argumento | if datos.escribe() { 1 << 31 } else { 0 },
                    formato: Formato::R5,
                    bloque: tam as u16,
                    bloques: cuantos as u32,
                    detener: false,
                    plazo_ms: 2000,
                };
                let fin = hecho + tam * cuantos;
                let carga = match &mut datos {
                    Datos::Leer(d) => Carga::Leer(&mut d[hecho..fin]),
                    Datos::Escribir(d) => Carga::Escribir(&d[hecho..fin]),
                };
                let r = match a.ejecutar(&comando, carga) {
                    Ok(r) => r,
                    Err(err) => {
                        // La función abortada deja la tarjeta lista para otra orden.
                        let _ = a.recuperar();
                        let _ = escribir(a, cccr::ABORTAR, n);
                        return Err(fallo(err).en(&format!("CMD53 de la función {} en {:#x}", n, donde)));
                    }
                };
                revisar_r5(53, n, donde, r[0])?;
                hecho = fin;
            }
            Ok(())
        })
    }
}

enum Datos<'a> {
    Leer(&'a mut [u8]),
    Escribir(&'a [u8]),
}

impl Datos<'_> {
    fn largo(&self) -> usize {
        match self {
            Datos::Leer(d) => d.len(),
            Datos::Escribir(d) => d.len(),
        }
    }

    fn escribe(&self) -> bool {
        matches!(self, Datos::Escribir(_))
    }
}

impl AparatoSdio for Aparato {
    fn fabricante(&self) -> u16 {
        self.funcion.fabricante
    }

    fn aparato(&self) -> u16 {
        self.funcion.aparato
    }

    fn clase(&self) -> u8 {
        self.funcion.clase
    }

    fn funcion(&self) -> u8 {
        self.funcion.numero
    }

    fn hermana(&self, numero: u8) -> Result<Box<dyn AparatoSdio>, Fallo> {
        let funcion = self.con(|_, e| {
            let hallada = e.funciones.iter().find(|f| f.numero == numero).cloned();
            hallada.ok_or_else(|| Fallo::ausente(&format!("la función {numero} de la tarjeta SDIO")))
        })?;
        Ok(Box::new(Aparato::nuevo(self.puerto.clone(), self.generacion, funcion, self.cap)))
    }

    fn habilitar(&self, plazo_ms: u32) -> Result<(), Fallo> {
        let n = self.funcion.numero;
        let plazo = plazo_ms.max(self.funcion.plazo_habilitar_ms);
        self.con(|a, _| {
            let actual = leer(a, cccr::HABILITAR)?;
            escribir(a, cccr::HABILITAR, actual | (1 << n))
        })?;
        // La espera suelta la ranura entre lecturas.
        let mut ultimo = None;
        let listo = espera::hasta(u64::from(plazo).saturating_mul(1000), || match self.con(|a, _| leer(a, cccr::LISTAS)) {
            Ok(v) => v & (1 << n) != 0,
            Err(e) => {
                ultimo = Some(e);
                true
            }
        });
        if let Some(e) = ultimo {
            return Err(e);
        }
        if !listo {
            return Err(Fallo::plazo(&format!("la función {} no quedó lista en {} ms", n, plazo)));
        }
        Ok(())
    }

    fn deshabilitar(&self) -> Result<(), Fallo> {
        let n = self.funcion.numero;
        self.con(|a, _| {
            let actual = leer(a, cccr::HABILITAR)?;
            escribir(a, cccr::HABILITAR, actual & !(1 << n))
        })
    }

    fn bloque_maximo(&self) -> u16 {
        self.funcion.bloque_maximo
    }

    fn fijar_bloque(&self, bytes: u16) -> Result<(), Fallo> {
        if bytes == 0 || bytes > self.funcion.bloque_maximo || bytes > 2048 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("bloque de {} bytes; el máximo de la función es {}", bytes, self.funcion.bloque_maximo)));
        }
        let n = self.funcion.numero;
        let base = u32::from(n) * 0x100 + fbr::BLOQUE;
        self.con(|a, e| {
            let [bajo, alto] = bytes.to_le_bytes();
            escribir(a, base, bajo)?;
            escribir(a, base + 1, alto)?;
            if let Some(f) = e.funciones.iter_mut().find(|f| f.numero == n) {
                f.bloque = bytes;
            }
            Ok(())
        })
    }

    fn leer8(&self, direccion: u32) -> Result<u8, Fallo> {
        self.con(|a, _| comando52(a, self.funcion.numero, direccion, None))
    }

    fn escribir8(&self, direccion: u32, valor: u8) -> Result<(), Fallo> {
        self.con(|a, _| comando52(a, self.funcion.numero, direccion, Some(valor)).map(|_| ()))
    }

    fn leer8_comun(&self, direccion: u32) -> Result<u8, Fallo> {
        self.con(|a, _| leer(a, direccion))
    }

    fn escribir8_comun(&self, direccion: u32, valor: u8) -> Result<(), Fallo> {
        self.con(|a, _| escribir(a, direccion, valor))
    }

    fn leer(&self, direccion: u32, destino: &mut [u8], fija: bool) -> Result<(), Fallo> {
        self.varios(direccion, Datos::Leer(destino), fija)
    }

    fn escribir(&self, direccion: u32, datos: &[u8], fija: bool) -> Result<(), Fallo> {
        self.varios(direccion, Datos::Escribir(datos), fija)
    }

    fn vincular_interrupcion(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let copia = avisos.duplicar()?;
        let n = self.funcion.numero;
        self.con(|a, e| {
            e.avisos.retain(|(f, ..)| *f != n);
            e.avisos.push((n, copia, aviso));
            e.programar_interrupciones(a)
        })
    }

    fn confirmar_interrupcion(&self) -> Result<(), Fallo> {
        self.con(|a, _| {
            a.interrupcion_tarjeta(true);
            Ok(())
        })
    }

    fn mantener_encendida(&self, si: bool) -> Result<(), Fallo> {
        let bit = 1u8 << self.funcion.numero;
        self.con(|_, e| {
            if si {
                e.mantener |= bit;
            } else {
                e.mantener &= !bit;
            }
            Ok(())
        })
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        let cap = self.cap;
        self.con(|a, e| {
            a.interrupcion_tarjeta(false);
            a.apagar()?;
            espera::pausa_ms(10);
            a.encender(cap.ocr)?;
            a.reloj(400_000)?;
            espera::pausa_ms(10);
            reiniciar_tarjeta(a);
            p::orden(a, p::IR_A_REPOSO, 0, Formato::Nada).map_err(fallo)?;
            let ocr = sondear(a).ok_or_else(|| Fallo::protocolo("tras apagarla, la tarjeta SDIO no contesta CMD5"))?;
            let mut nuevo = match iniciar(a, &cap, ocr, false) {
                Ok(n) => n,
                Err(crate::sd::Problema::SinCambioDeVoltaje(f) | crate::sd::Problema::Fallo(f)) => return Err(f),
            };
            // Los mismos aparatos siguen sirviendo, con sus bloques por fijar.
            nuevo.generacion = e.generacion;
            nuevo.mantener = e.mantener;
            nuevo.avisos = core::mem::take(&mut e.avisos);
            *e = nuevo;
            e.programar_interrupciones(a)
        })
    }

    fn ausente(&self) -> bool {
        self.con(|a, _| Ok(a.ausente())).unwrap_or(true)
    }
}
