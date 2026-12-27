//! El puerto MIDI de serie: un MPU-401 en modo UART (31250 baudios), como lo
//! anuncia el ACPI (`PNPB006`). Un puerto de datos y, en el siguiente, el
//! estado y las órdenes.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso};
use controlador::familias::Comun;
use controlador::familias::sonido::{
    Componente, FlujoAbierto, Novedad, PedidoFlujo, Posicion, PuertoMidi, Reanudacion, Sonido, TarjetaSonido,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla, espera};

controlador::modulo! {
    nombre: "ctl-sonido-midi-serie",
    familia: Sonido,
    reglas: &[Regla::acpi("PNPB006")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_IRQ: u32 = 0;

const DATOS: u16 = 0;
/// Al leer, el estado; al escribir, una orden.
const ESTADO: u16 = 1;
/// Bits del estado, en 0 cuando hay paso.
const NADA_QUE_LEER: u8 = 0x80;
const NO_CABE: u8 = 0x40;
const REINICIAR: u8 = 0xff;
const MODO_UART: u8 = 0x3f;
const RECIBIDO: u8 = 0xfe;

/// Un byte tarda 320 µs en salir.
const PLAZO_BYTE_US: u64 = 5_000;
/// Bytes que se mandan por llamada: unos 10 ms, para no frenar al servicio.
const TANDA: usize = 32;
/// Bytes que se leen de una vez como mucho.
const MAX_SEGUIDOS: usize = 256;
const MAX_COLA: usize = 4096;

struct Tarjeta {
    puertos: Box<dyn PuertosEs>,
    irq: Option<Interrupcion>,
    cola: VecDeque<u8>,
    abierto: bool,
    ausente: bool,
    dormido: bool,
    diario: Diario,
    _aparato: Box<dyn AparatoAcpi>,
}

fn estado(puertos: &dyn PuertosEs) -> Result<u8, Fallo> {
    puertos.leer8(ESTADO)
}

fn orden(puertos: &dyn PuertosEs, orden: u8) -> Result<(), Fallo> {
    let mut ultimo = 0;
    let libre = espera::hasta(PLAZO_BYTE_US, || {
        ultimo = estado(puertos).unwrap_or(0xff);
        ultimo & NO_CABE == 0
    });
    if !libre {
        return Err(Fallo::plazo(&format!("el MPU-401 no toma la orden {:#04x} (estado {:#04x})", orden, ultimo)));
    }
    puertos.escribir8(ESTADO, orden)
}

/// Espera el acuse de una orden; los bytes anteriores se tiran.
fn acuse(puertos: &dyn PuertosEs) -> bool {
    espera::hasta(20_000, || {
        estado(puertos).is_ok_and(|e| e & NADA_QUE_LEER == 0) && puertos.leer8(DATOS).is_ok_and(|b| b == RECIBIDO)
    })
}

/// Lo reinicia y lo deja en modo UART.
fn arrancar(puertos: &dyn PuertosEs) -> Result<(), Fallo> {
    orden(puertos, REINICIAR)?;
    // Uno que ya estaba en modo UART no contesta al primer reinicio.
    if !acuse(puertos) {
        orden(puertos, REINICIAR)?;
        if !acuse(puertos) {
            let e = estado(puertos)?;
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el MPU-401 no contesta al reinicio (estado {:#04x})", e)));
        }
    }
    orden(puertos, MODO_UART)?;
    // No todos acusan esta.
    acuse(puertos);
    Ok(())
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.acpi()?;
    let recursos = aparato.recursos()?;
    let n = recursos
        .iter()
        .position(|r| matches!(r, Recurso::Puertos { largo, .. } if *largo >= 2))
        .ok_or_else(|| Fallo::protocolo("el MPU-401 del ACPI no declara sus dos puertos de E/S"))?;
    let puertos = aparato.puertos(n)?;
    arrancar(&*puertos)?;
    let irq = match recursos.iter().position(|r| matches!(r, Recurso::Interrupcion { .. })) {
        Some(n) => {
            let irq = aparato.interrupcion(n)?;
            avisos.vincular(AVISO_IRQ, &irq)?;
            Some(irq)
        }
        None => {
            diario.avisar("MPU-401 sin interrupción: se sondea, y una entrada rápida puede perder bytes");
            None
        }
    };
    diario.anotar(format!("MPU-401 en modo UART en {}", aparato.ruta()));
    Ok(Componente::Tarjeta(Box::new(Tarjeta {
        puertos,
        irq,
        cola: VecDeque::new(),
        abierto: false,
        ausente: false,
        dormido: false,
        diario,
        _aparato: aparato,
    })))
}

impl Tarjeta {
    /// Vacía lo recibido; `true` si quedó algo para quien lee.
    fn leer(&mut self) -> bool {
        if self.dormido {
            return false;
        }
        for _ in 0..MAX_SEGUIDOS {
            match estado(&*self.puertos) {
                // 0xff: no hay nada en esa dirección.
                Ok(0xff) => break,
                Ok(e) if e & NADA_QUE_LEER == 0 => {}
                _ => break,
            }
            let Ok(b) = self.puertos.leer8(DATOS) else { break };
            if self.abierto {
                if self.cola.len() >= MAX_COLA {
                    self.cola.pop_front();
                }
                self.cola.push_back(b);
            }
        }
        !self.cola.is_empty()
    }

    fn novedades(&mut self) -> Vec<Novedad> {
        if self.leer() { Vec::from([Novedad::Midi(0)]) } else { Vec::new() }
    }
}

impl Comun for Tarjeta {
    fn describir(&self) -> String {
        format!("MPU-401 UART (estado {:#04x})", estado(&*self.puertos).unwrap_or(0xff))
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.dormido = true;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.dormido = false;
        // Al perder la alimentación vuelve a su modo inteligente.
        arrancar(&*self.puertos)?;
        if let Some(irq) = &self.irq {
            let _ = irq.confirmar();
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::from([String::from("MPU-401 puesto otra vez en modo UART")]) })
    }
}

impl TarjetaSonido for Tarjeta {
    fn abrir_flujo(&mut self, _: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        Err(Fallo::no_soportado("audio en un puerto MIDI"))
    }

    fn iniciar(&mut self, _: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("audio en un puerto MIDI"))
    }

    fn detener(&mut self, _: u32) {}

    fn avanzar(&mut self, _: u32) -> Result<Posicion, Fallo> {
        Err(Fallo::no_soportado("audio en un puerto MIDI"))
    }

    fn cerrar_flujo(&mut self, _: u32) {}

    fn atender(&mut self, numero: u32, _: &Paquete) -> Vec<Novedad> {
        if numero != AVISO_IRQ {
            return Vec::new();
        }
        let n = self.novedades();
        if let Some(irq) = &self.irq
            && let Err(e) = irq.confirmar()
        {
            return Vec::from([Novedad::Fallo(format!("confirmar la interrupción del MPU-401: {}", e.nombre()))]);
        }
        n
    }

    fn necesita_sondeo(&self) -> bool {
        self.irq.is_none() && self.abierto
    }

    fn sondear(&mut self) -> Vec<Novedad> {
        self.novedades()
    }

    fn continuar(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn puertos_midi(&self) -> Vec<PuertoMidi> {
        Vec::from([PuertoMidi { id: 0, nombre: String::from("MIDI (MPU-401)"), entrada: true, salida: true, ump: false }])
    }

    fn abrir_midi(&mut self, _: u32) -> Result<(), Fallo> {
        self.cola.clear();
        self.abierto = true;
        self.leer();
        Ok(())
    }

    fn enviar_midi(&mut self, _: u32, datos: &[u8]) -> Result<usize, Fallo> {
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el puerto MIDI está suspendido"));
        }
        let mut mandados = 0;
        for &b in datos.iter().take(TANDA) {
            let listo = espera::hasta(PLAZO_BYTE_US, || estado(&*self.puertos).is_ok_and(|e| e & NO_CABE == 0));
            if !listo {
                if mandados == 0 {
                    return Err(Fallo::plazo("el MPU-401 no toma más bytes"));
                }
                break;
            }
            self.puertos.escribir8(DATOS, b)?;
            mandados += 1;
        }
        Ok(mandados)
    }

    fn recibir_midi(&mut self, _: u32, destino: &mut Vec<u8>) -> Result<(), Fallo> {
        destino.extend(self.cola.drain(..));
        Ok(())
    }

    fn cerrar_midi(&mut self, _: u32) {
        self.abierto = false;
        self.cola.clear();
    }
}
