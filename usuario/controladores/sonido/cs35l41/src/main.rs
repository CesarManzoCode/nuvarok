//! El amplificador de altavoces Cirrus Logic CS35L41 por I²C, unido por I²S a
//! un códec de HD Audio. Sin el programa de su DSP: el sonido entra por el
//! enlace y va directo al conversor, con ganancia fija.
//!
//! El equipo lo describe en su ACPI (`_DSD`) o, si no, está en la tabla por
//! `_SUB` de `datos.rs`. Cada aparato de I²C es un amplificador.

#![no_std]
#![no_main]

extern crate alloc;

mod datos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::sonido::{CodecSonido, Componente, Enlace, Novedad, Punto, Sonido, TipoEnlace};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Contexto, Fallo, Regla};
use nv::tiempo::Duracion;

controlador::modulo! {
    nombre: "ctl-sonido-cs35l41",
    familia: Sonido,
    reglas: &[Regla::acpi("CSC3551"), Regla::acpi("CLSA0100"), Regla::acpi("CLSA0101")],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_I2C_MS: u32 = 100;
/// Vueltas de 1 ms que se espera un bit del aparato.
const VUELTAS: u32 = 100;

const DEVID: u32 = 0x0000_0000;
const REVID: u32 = 0x0000_0004;
const OTPID: u32 = 0x0000_0010;
const REINICIO: u32 = 0x0000_0020;
const CLAVE_PRUEBA: u32 = 0x0000_0040;
const OTP_MEM0: u32 = 0x0000_0400;
const PWR_CTRL1: u32 = 0x0000_2014;
const PWR_CTRL2: u32 = 0x0000_2018;
const PROTECCION: u32 = 0x0000_2034;
const PADS_GPIO: u32 = 0x0000_242c;
const BST_PICO: u32 = 0x0000_3808;
const BST_COEFICIENTES: u32 = 0x0000_3810;
const BST_PENDIENTE: u32 = 0x0000_3814;
const SP_ENABLES: u32 = 0x0000_4800;
const SP_RANURAS_RX: u32 = 0x0000_4820;
const DSP1_RX1_SRC: u32 = 0x0000_4c40;
const DSP1_RX2_SRC: u32 = 0x0000_4c44;
const IRQ1_STATUS1: u32 = 0x0001_0010;
const IRQ1_STATUS3: u32 = 0x0001_0018;
const IRQ1_STATUS4: u32 = 0x0001_001c;
const GPIO1_CTRL1: u32 = 0x0001_1008;
const DSP1_CCM: u32 = 0x02bc_1000;

const PALABRAS_OTP: usize = 32;
const ORDEN_REINICIO: u32 = 0x5a00_0000;
const ID_CS35L41: u32 = 0x35a40;
const ID_CS35L41R: u32 = 0x35b40;
const OTP_ARRANCADO: u32 = 0x02;
const OTP_CON_ERROR: u32 = 0x8000_0000;
const ENCENDIDO_LISTO: u32 = 0x0100_0000;
const APAGADO_LISTO: u32 = 0x0080_0000;

/// (bit en `IRQ1_STATUS1`, bit que lo suelta en `PROTECCION`, es del refuerzo, qué pasó).
const AVERIAS: &[(u32, u32, bool, &str)] = &[
    (0x8000_0000, 0x02, false, "cortocircuito en la salida del amplificador"),
    (0x0000_0100, 0x04, true, "cortocircuito en la bobina del refuerzo"),
    (0x0000_0040, 0x08, true, "sobretensión del refuerzo"),
    (0x0000_0080, 0x10, true, "tensión baja del refuerzo"),
    (0x0000_8000, 0x20, false, "aviso de temperatura alta"),
    (0x0002_0000, 0x40, false, "sobretemperatura"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refuerzo {
    /// Bobina (nH), corriente de pico (mA) y condensador (µF).
    Interno(u32, u32, u32),
    Externo,
    /// Externo sin la línea que corta su tensión (CLSA0100): no se puede dormir.
    ExternoFijo,
}

/// Lo que el equipo dice de este amplificador.
struct Cableado {
    /// 0 izquierdo, 1 derecho, 2 central (mezcla).
    posicion: u32,
    refuerzo: Refuerzo,
    /// Recurso GPIO (contando solo los GPIO) y línea que lo reinician.
    reinicio: Option<(usize, usize)>,
}

struct Amplificador {
    i2c: Box<dyn AparatoI2c>,
    cableado: Cableado,
    /// Se guarda para que la línea siga siendo nuestra y en alto.
    linea: Option<Box<dyn LineaGpio>>,
    revision: u32,
    sonando: bool,
    callado: bool,
    diario: Vec<String>,
    fallos: Vec<String>,
}

fn dormir_ms(ms: u64) {
    nv::hilo::dormir(Duracion::desde_ms(ms));
}

impl Amplificador {
    fn leer(&self, registro: u32) -> Result<u32, Fallo> {
        let mut r = [0u8; 4];
        self.i2c
            .pedir(&registro.to_be_bytes(), &mut r, PLAZO_I2C_MS)
            .map_err(|f| f.en(&format!("leer el registro {:#x}", registro)))?;
        Ok(u32::from_be_bytes(r))
    }

    fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo> {
        let mut b = [0u8; 8];
        for (d, o) in b.iter_mut().zip(registro.to_be_bytes().iter().chain(valor.to_be_bytes().iter())) {
            *d = *o;
        }
        self.i2c.escribir(&b, PLAZO_I2C_MS).map_err(|f| f.en(&format!("escribir {:#x} en el registro {:#x}", valor, registro)))
    }

    fn cambiar(&self, registro: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
        let antes = self.leer(registro)?;
        let despues = (antes & !mascara) | (valor & mascara);
        if despues != antes {
            self.escribir(registro, despues)?;
        }
        Ok(())
    }

    fn secuencia(&self, pasos: &[(u32, u32, u32)]) -> Result<(), Fallo> {
        for (registro, valor, espera) in pasos {
            self.escribir(*registro, *valor)?;
            if *espera != 0 {
                nv::hilo::dormir(Duracion::desde_us(u64::from(*espera)));
            }
        }
        Ok(())
    }

    fn esperar(&self, registro: u32, bit: u32, que: &str) -> Result<(), Fallo> {
        for _ in 0..VUELTAS {
            if self.leer(registro)? & bit != 0 {
                return Ok(());
            }
            dormir_ms(1);
        }
        Err(Fallo::protocolo(format!("el CS35L41 no llegó a {} (registro {:#x}, bit {:#x}) en {} ms", que, registro, bit, VUELTAS)))
    }

    fn clave(&self, abrir: bool) -> Result<(), Fallo> {
        let (a, b) = if abrir { (0x55, 0xaa) } else { (0xcc, 0x33) };
        self.escribir(CLAVE_PRUEBA, a)?;
        self.escribir(CLAVE_PRUEBA, b)
    }

    /// Reinicio por programa, identidad, correcciones, recortes de fábrica,
    /// refuerzo, pines y canal. Queda callado y apagado.
    fn preparar_chip(&mut self) -> Result<(), Fallo> {
        dormir_ms(2);
        self.escribir(REINICIO, ORDEN_REINICIO)?;
        dormir_ms(2);
        self.esperar(IRQ1_STATUS4, OTP_ARRANCADO, "cargar su memoria de fábrica")?;
        if self.leer(IRQ1_STATUS3)? & OTP_CON_ERROR != 0 {
            return Err(Fallo::protocolo("el CS35L41 dice que su memoria de fábrica está dañada"));
        }
        let id = self.leer(DEVID)?;
        self.revision = self.leer(REVID)?;
        let esperado = if self.revision & 0x0f & 1 != 0 { ID_CS35L41R } else { ID_CS35L41 };
        if id != esperado {
            return Err(Fallo::protocolo(format!("identificador {:#x} con revisión {:#x}: no es un CS35L41", id, self.revision)));
        }
        let errata = match self.revision {
            0xa0 => datos::ERRATA_A0,
            0xb0 => datos::ERRATA_B0,
            0xb2 => datos::ERRATA_B2,
            otra => return Err(Fallo::no_soportado(&format!("la revisión {:#x} del CS35L41", otra))),
        };
        self.clave(true)?;
        let r = self.secuencia(errata).and_then(|_| self.escribir(DSP1_CCM, 0)).and_then(|_| self.recortes());
        let cerrada = self.clave(false);
        r?;
        cerrada?;
        self.secuencia(datos::CALLAR)?;
        self.refuerzo()?;
        self.pines()?;
        self.cambiar(SP_RANURAS_RX, 0x3f, if self.cableado.posicion == 1 { 1 } else { 0 })
    }

    /// Los recortes de fábrica van empaquetados bit a bit en la memoria OTP.
    fn recortes(&self) -> Result<(), Fallo> {
        let id = self.leer(OTPID)?;
        let Some((_, mapa)) = datos::MAPAS.iter().find(|(i, _)| *i == id) else {
            return Err(Fallo::no_soportado(&format!("el mapa de memoria de fábrica {:#x} del CS35L41", id)));
        };
        let mut memoria = [0u32; PALABRAS_OTP];
        let mut registro = OTP_MEM0;
        for p in memoria.iter_mut() {
            *p = self.leer(registro)?;
            registro = registro.saturating_add(4);
        }
        // Todos los mapas empiezan en el bit 16 de la palabra 2.
        let mut bit: usize = 2 * 32 + 16;
        for (destino, desplazamiento, bits) in mapa.iter() {
            let bits = u32::from(*bits);
            let palabra = |i: usize| u64::from(memoria.get(i).copied().unwrap_or(0));
            let dos = palabra(bit / 32) | (palabra(bit / 32 + 1) << 32);
            let ancho = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
            let valor = (dos >> (bit % 32)) as u32 & ancho;
            bit = bit.saturating_add(bits as usize);
            if *destino != 0 {
                let d = u32::from(*desplazamiento);
                self.cambiar(*destino, ancho.wrapping_shl(d), valor.wrapping_shl(d))?;
            }
        }
        Ok(())
    }

    fn refuerzo(&self) -> Result<(), Fallo> {
        match self.cableado.refuerzo {
            Refuerzo::Interno(bobina, pico, condensador) => {
                let l: usize = match bobina {
                    1000 => 0,
                    1200 => 1,
                    1500 => 2,
                    2200 => 3,
                    otra => return Err(Fallo::protocolo(format!("bobina del refuerzo de {} nH: no se admite", otra))),
                };
                let c: usize = match condensador {
                    0..=19 => 0,
                    20..=50 => 1,
                    51..=100 => 2,
                    101..=200 => 3,
                    _ => 4,
                };
                if !(1600..=4500).contains(&pico) {
                    return Err(Fallo::protocolo(format!("corriente de pico del refuerzo de {} mA: fuera de 1600-4500", pico)));
                }
                let k = |t: &[[u8; 5]; 4]| t.get(l).and_then(|f| f.get(c)).copied().map(u32::from);
                let (Some(k1), Some(k2), Some(pendiente)) = (k(&datos::K1), k(&datos::K2), datos::PENDIENTE.get(l).copied()) else {
                    return Err(Fallo::protocolo("no hay coeficientes para ese refuerzo"));
                };
                self.cambiar(BST_COEFICIENTES, 0xffff, k1 | (k2 << 8))?;
                self.cambiar(BST_PENDIENTE, 0xff03, (u32::from(pendiente) << 8) | l as u32)?;
                self.cambiar(BST_PICO, 0x7f, (pico - 1600) / 50 + 0x10)?;
                self.cambiar(PWR_CTRL2, 0x30, 0x20)
            }
            Refuerzo::Externo | Refuerzo::ExternoFijo => {
                self.escribir(GPIO1_CTRL1, 0x0000_0001)?;
                self.secuencia(datos::DE_REINICIO_A_SEGURO)?;
                self.cambiar(PWR_CTRL2, 0x30, 0)
            }
        }
    }

    /// GPIO1: salida que corta la tensión del refuerzo externo, o sin uso.
    fn pines(&self) -> Result<(), Fallo> {
        let con_interruptor = self.cableado.refuerzo == Refuerzo::Externo;
        let entrada = if con_interruptor { 0 } else { 0x8000_0000 };
        self.cambiar(GPIO1_CTRL1, 0x8000_1000, entrada)?;
        if self.cableado.refuerzo != Refuerzo::ExternoFijo {
            self.cambiar(PADS_GPIO, 0x0003_0000, if con_interruptor { 1 << 16 } else { 0 })?;
        }
        Ok(())
    }

    fn activo(&self, encender: bool) -> Result<(), Fallo> {
        let ahora = self.leer(PWR_CTRL1)? & 1 != 0;
        if ahora == encender {
            return Ok(());
        }
        let (bit, que) = if encender { (ENCENDIDO_LISTO, "encenderse (¿llega el reloj del enlace?)") } else { (APAGADO_LISTO, "apagarse") };
        if let Refuerzo::Interno(..) = self.cableado.refuerzo {
            self.cambiar(PWR_CTRL1, 1, u32::from(encender))?;
            let r = self.esperar(IRQ1_STATUS1, bit, que);
            self.escribir(IRQ1_STATUS1, bit)?;
            return r;
        }
        let (antes, despues) = if encender {
            (datos::DE_SEGURO_A_ACTIVO, datos::DE_SEGURO_A_ACTIVO_FIN)
        } else {
            (datos::DE_ACTIVO_A_SEGURO, datos::DE_ACTIVO_A_SEGURO_FIN)
        };
        let r = self
            .secuencia(antes)
            .and_then(|_| self.esperar(IRQ1_STATUS1, bit, que))
            .and_then(|_| self.escribir(IRQ1_STATUS1, bit))
            .and_then(|_| self.secuencia(despues));
        // Al encender, la clave queda abierta hasta aquí; al apagar, el final la cierra.
        if encender || r.is_err() {
            let cerrada = self.clave(false);
            return r.and(cerrada);
        }
        r
    }

    /// Lee las averías que quedaron retenidas, las anota y las suelta.
    fn soltar_averias(&mut self) -> Result<(), Fallo> {
        let estado = self.leer(IRQ1_STATUS1)?;
        for (bit, suelta, del_refuerzo, que) in AVERIAS {
            if estado & bit == 0 {
                continue;
            }
            self.fallos.push(format!("CS35L41: {}", que));
            let interno = *del_refuerzo && matches!(self.cableado.refuerzo, Refuerzo::Interno(..));
            if interno {
                self.cambiar(PWR_CTRL2, 0x30, 0)?;
            }
            self.escribir(IRQ1_STATUS1, *bit)?;
            self.escribir(PROTECCION, 0)?;
            self.cambiar(PROTECCION, *suelta, *suelta)?;
            self.cambiar(PROTECCION, *suelta, 0)?;
            if interno {
                self.cambiar(PWR_CTRL2, 0x30, 0x20)?;
            }
        }
        Ok(())
    }

    fn ganancia(&self) -> Result<(), Fallo> {
        self.secuencia(if self.callado { datos::CALLAR } else { datos::SONAR })
    }

    fn sonar(&mut self) -> Result<(), Fallo> {
        if self.sonando {
            return Ok(());
        }
        self.sonando = true;
        self.secuencia(datos::CONFIGURACION)?;
        self.secuencia(datos::SIN_DSP)?;
        let central = self.cableado.posicion == 2;
        self.escribir(SP_ENABLES, 0x0001_0000 | if central { 0x0002_0000 } else { 0 })?;
        self.escribir(DSP1_RX1_SRC, 0x08)?;
        self.escribir(DSP1_RX2_SRC, if central { 0x09 } else { 0x08 })?;
        self.cambiar(PWR_CTRL2, 1, 1)?;
        if self.cableado.refuerzo == Refuerzo::Externo {
            self.escribir(GPIO1_CTRL1, 0x0000_8001)?;
        }
        let encendido = self.activo(true);
        self.ganancia()?;
        encendido
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        if !self.sonando {
            return Ok(());
        }
        self.sonando = false;
        self.secuencia(datos::CALLAR)?;
        let apagado = self.activo(false);
        self.cambiar(PWR_CTRL2, 1, 0)?;
        if self.cableado.refuerzo == Refuerzo::Externo {
            self.escribir(GPIO1_CTRL1, 0x0000_0001)?;
        }
        self.soltar_averias()?;
        apagado
    }
}

impl Comun for Amplificador {
    fn describir(&self) -> String {
        format!(
            "amplificador CS35L41 en I²C {:#04x}, revisión {:#x}, altavoz {}, refuerzo {}\n",
            self.i2c.direccion(),
            self.revision,
            match self.cableado.posicion {
                0 => "izquierdo",
                1 => "derecho",
                _ => "central",
            },
            match self.cableado.refuerzo {
                Refuerzo::Interno(..) => "interno",
                Refuerzo::Externo | Refuerzo::ExternoFijo => "externo",
            },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(f) = self.parar() {
            notas.push(format!("CS35L41 al dormir: {}", f));
        }
        if self.cableado.refuerzo == Refuerzo::Externo {
            // Deja el refuerzo externo en su estado seguro antes de perder la corriente.
            if let Err(f) = self.escribir(GPIO1_CTRL1, 0x0000_0001).and_then(|_| self.secuencia(datos::A_SEGURO_PARA_REINICIO)) {
                notas.push(format!("CS35L41 al dormir: {}", f));
            }
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        if self.cableado.refuerzo == Refuerzo::ExternoFijo {
            notas.push(String::from("CS35L41: este equipo no permite reiniciarlo al despertar"));
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas });
        }
        if let Some(l) = &self.linea {
            l.escribir(true)?;
        }
        self.sonando = false;
        self.preparar_chip()?;
        notas.push(String::from("CS35L41: reiniciado y configurado"));
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl CodecSonido for Amplificador {
    fn enlace(&self) -> TipoEnlace {
        TipoEnlace::I2s
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn puntos(&self) -> Vec<Punto> {
        Vec::new()
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.fijar_volumen(punto, volumen, silencio)
    }

    fn conectar(&mut self, _punto: u32, _enlace: &Enlace) -> Result<(), Fallo> {
        self.sonar()
    }

    fn desconectar(&mut self, _punto: u32) -> Result<(), Fallo> {
        self.parar()
    }

    /// La ganancia es fija: el volumen lo pone el conversor del códec y aquí
    /// solo se calla.
    fn fijar_volumen(&mut self, _punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.callado = silencio || volumen == 0;
        if self.sonando {
            self.ganancia()?;
        }
        Ok(None)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        Vec::new()
    }
}

fn enteros(valor: &Valor) -> Vec<u64> {
    match valor {
        Valor::Entero(n) => alloc::vec![*n],
        Valor::Paquete(lista) => lista.iter().flat_map(enteros).collect(),
        // Los sitios de una referencia se conservan para no correr los demás.
        _ => alloc::vec![0],
    }
}

fn propiedad(acpi: &dyn AparatoAcpi, nombre: &str) -> Result<Option<Vec<u64>>, Fallo> {
    Ok(acpi.propiedad(nombre)?.map(|v| enteros(&v)))
}

/// Cableado según el `_DSD` del firmware. `None` si no trae el de Cirrus.
fn del_firmware(acpi: &dyn AparatoAcpi, direccion: u16) -> Result<Option<Cableado>, Fallo> {
    let Some(indices) = propiedad(acpi, "cirrus,dev-index")? else {
        return Ok(None);
    };
    let Some(i) = indices.iter().position(|d| *d == u64::from(direccion)) else {
        return Err(Fallo::protocolo(format!("cirrus,dev-index no nombra la dirección {:#x}", direccion)));
    };
    let de = |nombre: &str| -> Result<Option<u64>, Fallo> { Ok(propiedad(acpi, nombre)?.and_then(|v| v.get(i).copied())) };
    let exigida = |nombre: &str| -> Result<u64, Fallo> {
        de(nombre)?.ok_or_else(|| Fallo::protocolo(format!("el _DSD no dice {} del amplificador {}", nombre, i)))
    };
    let posicion = u32::try_from(exigida("cirrus,speaker-position")?).unwrap_or(2).min(2);
    let medida = |nombre: &str| -> Result<u32, Fallo> { Ok(de(nombre)?.and_then(|v| u32::try_from(v).ok()).unwrap_or(0)) };
    let (bobina, pico, condensador) =
        (medida("cirrus,boost-ind-nanohenry")?, medida("cirrus,boost-peak-milliamp")?, medida("cirrus,boost-cap-microfarad")?);
    let refuerzo = if bobina > 0 || pico > 0 || condensador > 0 { Refuerzo::Interno(bobina, pico, condensador) } else { Refuerzo::Externo };
    Ok(Some(Cableado { posicion, refuerzo, reinicio: reinicio_dsd(acpi, i)? }))
}

/// `reset-gpios`: cuatro valores por amplificador (referencia, recurso GPIO,
/// línea, activa en bajo).
fn reinicio_dsd(acpi: &dyn AparatoAcpi, i: usize) -> Result<Option<(usize, usize)>, Fallo> {
    let Some(v) = propiedad(acpi, "reset-gpios")? else {
        return Ok(None);
    };
    let base = i.saturating_mul(4);
    let dato = |n: usize| v.get(base.saturating_add(n)).and_then(|x| usize::try_from(*x).ok());
    Ok(dato(1).zip(dato(2)))
}

fn cableado(acpi: &dyn AparatoAcpi, direccion: u16) -> Result<Cableado, Fallo> {
    let orden = usize::from(direccion != 0x40);
    let hid = acpi.hid();
    if hid == "CLSA0100" || hid == "CLSA0101" {
        let refuerzo = if hid == "CLSA0100" { Refuerzo::ExternoFijo } else { Refuerzo::Externo };
        return Ok(Cableado { posicion: orden as u32, refuerzo, reinicio: Some((0, 0)) });
    }
    let sub = match acpi.tiene("_SUB") {
        true => match acpi.evaluar("_SUB", &[])? {
            Valor::Texto(t) => Some(t),
            _ => None,
        },
        false => None,
    };
    let equipo = sub.as_deref().and_then(|s| datos::EQUIPOS.iter().find(|e| e.sub.eq_ignore_ascii_case(s)));
    let Some(e) = equipo else {
        return del_firmware(acpi, direccion)?.ok_or_else(|| {
            Fallo::no_soportado(&format!(
                "este equipo (_SUB {}) no describe sus amplificadores CS35L41 y no está en la tabla",
                sub.as_deref().unwrap_or("sin _SUB")
            ))
        });
    };
    // Con 3 o 4 van en 0x40..0x43; con 2, el primero en 0x40 y el segundo en otra.
    let i = if e.cuantos > 2 { usize::from(direccion.saturating_sub(0x40)) } else { orden };
    let Some(posicion) = e.canales.get(i).copied() else {
        return Err(Fallo::protocolo(format!("dirección {:#x} fuera de los {} amplificadores del equipo", direccion, e.cuantos)));
    };
    let refuerzo = match e.interno {
        Some((l, p, c)) => Refuerzo::Interno(u32::from(l), u32::from(p), u32::from(c)),
        None => Refuerzo::Externo,
    };
    let reinicio = match e.reinicio {
        Some(n) => Some((usize::from(n), 0)),
        None => reinicio_dsd(acpi, i)?,
    };
    Ok(Cableado { posicion: u32::from(posicion), refuerzo, reinicio })
}

/// Toma la línea de reinicio y la pone en alto. No la baja: la comparten los
/// amplificadores y el reinicio por programa basta.
fn linea_de_reinicio(acpi: &dyn AparatoAcpi, cual: (usize, usize)) -> Result<Box<dyn LineaGpio>, Fallo> {
    let recursos = acpi.recursos()?;
    let posicion = recursos
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r, Recurso::Gpio { .. } | Recurso::InterrupcionGpio { .. }))
        .nth(cual.0)
        .map(|(n, _)| n);
    let Some(n) = posicion else {
        return Err(Fallo::protocolo(format!("el _CRS no tiene el recurso GPIO {}", cual.0)));
    };
    let linea = acpi.gpio(n, cual.1)?;
    linea.escribir(true)?;
    Ok(linea)
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, .. } = contexto;
    let i2c = aparato.i2c()?;
    let Some(acpi) = i2c.acpi() else {
        return Err(Fallo::ausente("el aparato del ACPI del amplificador"));
    };
    let cableado = cableado(acpi, i2c.direccion())?;
    let mut diario = Vec::new();
    let linea = match cableado.reinicio.map(|c| linea_de_reinicio(acpi, c)) {
        Some(Ok(l)) => Some(l),
        Some(Err(f)) => {
            // Lo normal en el segundo: la línea ya la tiene el primero.
            diario.push(format!("sin la línea de reinicio ({}): se sigue con el reinicio por programa", f));
            dormir_ms(10);
            None
        }
        None => None,
    };
    let mut a = Amplificador {
        i2c,
        cableado,
        linea: linea,
        revision: 0,
        sonando: false,
        callado: false,
        diario,
        fallos: Vec::new(),
    };
    a.preparar_chip()?;
    Ok(Componente::Codec(Box::new(a)))
}
