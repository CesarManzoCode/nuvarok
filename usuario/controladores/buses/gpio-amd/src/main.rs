//! GPIO del FCH de AMD (`AMDI0030`, `AMDI0031`, `AMDI0033`, `AMD0030`): un
//! registro de 32 bits por línea y dos de estado donde cada bit cubre cuatro.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use comun_buses::gpio::{ModuloGpio, Pines};
use controlador::buses::gpio::{Disparo, Tiro};
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::Registros;
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-gpio-amd",
    familia: Buses,
    reglas: &[Regla::acpi("AMDI0030"), Regla::acpi("AMDI0031"), Regla::acpi("AMDI0033"), Regla::acpi("AMD0030")],
    firmware: &[],
    iniciar: iniciar,
}

const REBOTE_TIEMPO: u32 = 0xf;
const REBOTE_UNIDAD: u32 = 1 << 4;
const REBOTE_TIPO: u32 = 3 << 5;
const REBOTE_QUITAR_RUIDO: u32 = 3 << 5;
const REBOTE_LARGO: u32 = 1 << 7;
const NIVEL: u32 = 1 << 8;
const ACTIVO: u32 = 3 << 9;
const ACTIVO_BAJO: u32 = 1 << 9;
const ACTIVO_AMBOS: u32 = 2 << 9;
const IRQ_HABILITADA: u32 = 1 << 11;
/// Con 1, la interrupción se entrega.
const IRQ_ENTREGA: u32 = 1 << 12;
const PIN: u32 = 1 << 16;
const TIRO_ARRIBA: u32 = 1 << 20;
const TIRO_ABAJO: u32 = 1 << 21;
const SALIDA_VALOR: u32 = 1 << 22;
const SALIDA_HABILITADA: u32 = 1 << 23;
const ESTADO_IRQ: u32 = 1 << 28;
const ESTADO_DESPERTAR: u32 = 1 << 29;
/// Se borran escribiendo 1: nunca se devuelven al escribir otra cosa.
const BORRAN_CON_UNO: u32 = ESTADO_IRQ | ESTADO_DESPERTAR;

const MAESTRO: usize = 0xfc;
const MAESTRO_FIN: u32 = 1 << 29;
const RESUMEN_0: usize = 0x2f8;
const RESUMEN_1: usize = 0x2fc;
/// Bits del resumen que valen, cada uno por cuatro líneas.
const GRUPOS: u32 = 46;

struct Amd {
    regs: Registros,
    lineas: u32,
}

impl Amd {
    /// Los lugares que ocupan los registros de resumen no son líneas.
    fn existe(&self, linea: u32) -> bool {
        linea < self.lineas && !matches!(linea, 63 | 190 | 191)
    }

    fn leer_pin(&self, linea: u32) -> Result<u32, Fallo> {
        if !self.existe(linea) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay una línea {}", linea)));
        }
        let v = self.regs.leer32(linea as usize * 4);
        if v == u32::MAX {
            return Err(Fallo::ausente("el registro de la línea"));
        }
        Ok(v)
    }

    fn cambiar(&mut self, linea: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.leer_pin(linea)?;
        self.regs.escribir32(linea as usize * 4, v & !quitar & !BORRAN_CON_UNO | poner);
        Ok(())
    }
}

impl Pines for Amd {
    fn cantidad(&self) -> u32 {
        self.lineas
    }

    fn disponible(&self, linea: u32) -> Result<(), Fallo> {
        self.leer_pin(linea).map(|_| ())
    }

    fn leer(&self, linea: u32) -> Result<bool, Fallo> {
        Ok(self.leer_pin(linea)? & PIN != 0)
    }

    fn escribir(&mut self, linea: u32, alto: bool) -> Result<(), Fallo> {
        // Valor y habilitación en la misma escritura: no pasa por el otro nivel.
        self.cambiar(linea, SALIDA_VALOR, SALIDA_HABILITADA | if alto { SALIDA_VALOR } else { 0 })
    }

    fn entrada(&mut self, linea: u32, tiro: Tiro) -> Result<(), Fallo> {
        let (quitar, poner) = match tiro {
            Tiro::Igual => (0, 0),
            Tiro::Ninguno => (TIRO_ARRIBA | TIRO_ABAJO, 0),
            Tiro::Arriba => (TIRO_ABAJO, TIRO_ARRIBA),
            Tiro::Abajo => (TIRO_ARRIBA, TIRO_ABAJO),
        };
        self.cambiar(linea, quitar | SALIDA_HABILITADA, poner)
    }

    fn rebote(&mut self, linea: u32, us: u32) -> Result<(), Fallo> {
        let campos = REBOTE_TIEMPO | REBOTE_UNIDAD | REBOTE_TIPO | REBOTE_LARGO;
        if us == 0 {
            return self.cambiar(linea, campos, 0);
        }
        // Unidades de 61 µs, 244 µs, 15,625 ms y 62,5 ms, con 4 bits de cuenta.
        let (unidad, bits) = match us {
            0..976 => (61, 0),
            976..3900 => (244, REBOTE_UNIDAD),
            3900..250_000 => (15_625, REBOTE_LARGO),
            250_000..1_000_000 => (62_500, REBOTE_UNIDAD | REBOTE_LARGO),
            _ => return Err(Fallo::nuevo(Causa::Argumento, format!("el filtro llega a 1 s, no a {} us", us))),
        };
        let cuenta = (us / unidad).clamp(1, 15);
        self.cambiar(linea, campos, REBOTE_QUITAR_RUIDO | bits | cuenta)
    }

    fn armar(&mut self, linea: u32, disparo: Disparo) -> Result<(), Fallo> {
        let modo = match disparo {
            Disparo::FlancoSubida => 0,
            Disparo::FlancoBajada => ACTIVO_BAJO,
            Disparo::AmbosFlancos => ACTIVO_AMBOS,
            Disparo::NivelAlto => NIVEL,
            Disparo::NivelBajo => NIVEL | ACTIVO_BAJO,
        };
        self.cambiar(linea, NIVEL | ACTIVO | SALIDA_HABILITADA, modo | IRQ_HABILITADA | IRQ_ENTREGA)?;
        self.reconocer(linea);
        Ok(())
    }

    fn desarmar(&mut self, linea: u32) {
        let _ = self.cambiar(linea, IRQ_HABILITADA | IRQ_ENTREGA, 0);
        self.reconocer(linea);
    }

    fn habilitar(&mut self, linea: u32, si: bool) {
        let _ = if si { self.cambiar(linea, 0, IRQ_ENTREGA) } else { self.cambiar(linea, IRQ_ENTREGA, 0) };
    }

    fn reconocer(&mut self, linea: u32) {
        if let Ok(v) = self.leer_pin(linea)
            && v & ESTADO_IRQ != 0
        {
            self.regs.escribir32(linea as usize * 4, v & !ESTADO_DESPERTAR);
        }
    }

    fn pendientes(&mut self, salida: &mut Vec<u32>) {
        let mut resumen = u64::from(self.regs.leer32(RESUMEN_1)) << 32 | u64::from(self.regs.leer32(RESUMEN_0));
        resumen &= (1u64 << GRUPOS) - 1;
        while resumen != 0 {
            let grupo = resumen.trailing_zeros();
            resumen &= resumen - 1;
            for linea in grupo * 4..grupo * 4 + 4 {
                if let Ok(v) = self.leer_pin(linea)
                    && v & ESTADO_IRQ != 0
                    && v & IRQ_ENTREGA != 0
                {
                    salida.push(linea);
                }
            }
        }
    }

    fn fin_de_ronda(&mut self) {
        self.regs.cambiar32(MAESTRO, 0, MAESTRO_FIN);
    }

    fn guardar(&self, linea: u32) -> [u32; 4] {
        [self.leer_pin(linea).unwrap_or(u32::MAX), 0, 0, 0]
    }

    fn restaurar(&mut self, linea: u32, guardado: [u32; 4]) {
        let [v, ..] = guardado;
        if v != u32::MAX && self.existe(linea) {
            self.regs.escribir32(linea as usize * 4, v & !BORRAN_CON_UNO);
        }
    }

    fn describir(&self) -> String {
        format!("AMD FCH GPIO: {} posiciones, registro maestro {:#010x}", self.lineas, self.regs.leer32(MAESTRO))
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, nombre, .. } = contexto;
    let acpi = aparato.acpi()?;
    let largo = comun_buses::acpi::largo_memoria(&*acpi, 0).unwrap_or(0);
    let regs = comun_buses::acpi::registros(&*acpi, 0, RESUMEN_1 + 4)?;
    let lineas = u32::try_from(largo / 4).unwrap_or(0).min(256);
    let estado = Arc::new(comun_buses::Estado::default());
    estado.anotar(format!("{}: {} posiciones de línea", acpi.ruta(), lineas));
    Ok(Box::new(ModuloGpio::nuevo(nombre, Amd { regs, lineas }, acpi, &avisos, estado)?))
}
