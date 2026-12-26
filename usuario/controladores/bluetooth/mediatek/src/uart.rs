//! Por UART los MediaTek envuelven el flujo H4 en tramas STP: cuatro bytes de
//! cabecera (0x80, largo en big-endian y suma en cero) y dos de cola. Una
//! trama puede llevar solo parte de un paquete.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use bluetooth_transporte::vigilado::Vigilado;
use bluetooth_transporte::{Adaptador, Enlace, Preparado, reiniciar_y_leer_version};
use controlador::buses::acpi::Valor;
use controlador::buses::serie::{ModoSerie, Paridad, PuertoSerie};
use controlador::espera::{self, pausa_ms};
use controlador::familias::bluetooth::{
    Capacidades, ControladorBluetooth, ErrorEnvio, Novedades, PaqueteHci, TipoHci, Transporte,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware};

use crate::wmt::{self, Canal};

const AVISO_LECTURA: u32 = 1;
const PLAZO_MS: u32 = 2000;
const INICIAL: u32 = 115_200;
const MARCA: u8 = 0x80;
const MAX_TRAMA: usize = 2048;
const MAX_PAQUETE: usize = 8192;
const VUELTAS: usize = 256;
/// La operación WMT que cambia la velocidad.
const INTERFAZ: u8 = 0x04;
const PRUEBA: u8 = 0x02;

pub struct Stp {
    puerto: Box<dyn PuertoSerie>,
    avisos: Avisos,
    /// Bytes del puerto sin separar en tramas.
    crudo: Vec<u8>,
    /// El flujo H4 sacado de las tramas.
    h4: Vec<u8>,
    llegados: VecDeque<PaqueteHci>,
    averia: Option<String>,
    suspendido: bool,
    ausente: bool,
}

impl Stp {
    fn modo(&mut self, baudios: u32, flujo: bool) -> Result<(), Fallo> {
        self.puerto.fijar_modo(ModoSerie { baudios, bits: 8, paridad: Paridad::Ninguna, paradas: 1, flujo })
    }

    fn recoger(&mut self) {
        let mut trozo = [0u8; 1024];
        for _ in 0..VUELTAS {
            match self.puerto.leer(&mut trozo) {
                Ok(0) => break,
                Ok(n) => self.crudo.extend_from_slice(trozo.get(..n).unwrap_or_default()),
                Err(e) if e.causa == Causa::Ausente => {
                    self.ausente = true;
                    break;
                }
                Err(e) => {
                    self.averia = Some(e.en("leer el puerto serie").texto);
                    break;
                }
            }
            self.separar();
        }
    }

    fn separar(&mut self) {
        let mut usado = 0;
        while let Some(&[marca, alto, bajo, _]) = self.crudo.get(usado..usado + 4) {
            let largo = usize::from(u16::from_be_bytes([alto, bajo]) & 0x0fff);
            if marca != MARCA || largo > MAX_TRAMA {
                usado += 1;
                continue;
            }
            // La cola son dos bytes.
            let Some(carga) = self.crudo.get(usado + 4..usado + 4 + largo + 2) else { break };
            self.h4.extend_from_slice(carga.get(..largo).unwrap_or_default());
            usado += 4 + largo + 2;
        }
        self.crudo.drain(..usado);

        let mut usado = 0;
        while let Some((&clase, resto)) = self.h4.get(usado..).and_then(<[u8]>::split_first) {
            let Some(tipo) = TipoHci::de(clase).filter(|&t| t != TipoHci::Orden) else {
                usado += 1;
                continue;
            };
            let Some(largo) = tipo.largo_total(resto) else { break };
            if largo > MAX_PAQUETE {
                usado += 1;
                continue;
            }
            let Some(datos) = resto.get(..largo) else { break };
            self.llegados.push_back(PaqueteHci { tipo, datos: datos.to_vec() });
            usado += 1 + largo;
        }
        self.h4.drain(..usado);
    }
}

impl Enlace for Stp {
    fn transporte(&self) -> Transporte {
        Transporte::Otro
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: true, iso: false, despierta: false }
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        let largo = datos.len().saturating_add(1);
        let marcado = u16::try_from(largo).ok().filter(|&l| l <= 0x0fff).ok_or(ErrorEnvio::Medida)?;
        let mut trama = Vec::with_capacity(largo.saturating_add(6));
        trama.push(MARCA);
        trama.extend_from_slice(&marcado.to_be_bytes());
        trama.extend_from_slice(&[0, tipo as u8]);
        trama.extend_from_slice(datos);
        trama.extend_from_slice(&[0, 0]);
        self.puerto.escribir(&trama, PLAZO_MS).map_err(|e| {
            self.ausente |= e.causa == Causa::Ausente;
            ErrorEnvio::Ausente
        })
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        loop {
            self.recoger();
            if self.ausente {
                return Err(Fallo::ausente("el puerto serie"));
            }
            if let Some(p) = self.llegados.pop_front() {
                return Ok(Some(p));
            }
            if monotonico() >= fin {
                return Ok(None);
            }
            espera::pausa_ms(1);
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.puerto.avisar_lectura(&self.avisos, AVISO_LECTURA)?;
        self.avisos.avisar(0, [0; 4])
    }

    fn detener(&mut self) {}

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        if !self.suspendido && !self.ausente {
            self.recoger();
        }
        Novedades { paquetes: self.llegados.drain(..).collect(), averia: self.averia.take() }
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        self.suspendido = true;
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.suspendido = false;
        let modo = self.puerto.modo();
        self.puerto.fijar_modo(modo)?;
        self.arrancar()
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.crudo.clear();
        self.h4.clear();
        self.llegados.clear();
        self.averia = None;
        self.puerto.vaciar()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!("UART STP a {} baudios", self.puerto.modo().baudios)
    }
}

impl Canal for Vigilado<Stp> {
    fn wmt(&mut self, parametros: &[u8]) -> Result<Vec<u8>, Fallo> {
        wmt::por_suceso(self, parametros)
    }
}

/// Sube la línea a la velocidad que pide el equipo y lo comprueba.
fn acelerar(e: &mut Vigilado<Stp>, baudios: u32) -> Result<(), Fallo> {
    wmt::pedir(e, INTERFAZ, 1, &baudios.to_le_bytes()).map_err(|f| f.en("pedir otra velocidad"))?;
    e.enlace().modo(baudios, false)?;
    // Un byte 0xff activa la velocidad nueva.
    e.enlace().puerto.escribir(&[0xff], PLAZO_MS)?;
    pausa_ms(20);
    wmt::pedir(e, PRUEBA, 7, &[]).map_err(|f| f.en("probar la velocidad nueva"))?;
    Ok(())
}

fn preparar(
    e: &mut Vigilado<Stp>,
    diario: &mut Diario,
    firmware: &Firmware,
    chip: u32,
    baudios: u32,
) -> Result<Preparado, Fallo> {
    e.enlace().modo(INICIAL, false)?;
    wmt::despertar_mcu(e)?;
    if baudios != INICIAL {
        acelerar(e, baudios)?;
    }
    wmt::preparar_76(e, diario, firmware, chip)?;
    let v = reiniciar_y_leer_version(e)?;
    wmt::anotar_direccion(e, diario);
    Ok(Preparado { chip: format!("MediaTek MT{chip:04x} (Bluetooth {})", v.bluetooth()), ajustes: Vec::new() })
}

/// El equipo describe estos aparatos con `PRP0001` y su `compatible`.
fn chip_de(puerto: &dyn PuertoSerie) -> Option<(u32, u32)> {
    let acpi = puerto.acpi()?;
    let Ok(Some(Valor::Texto(cual))) = acpi.propiedad("compatible") else { return None };
    let chip = match cual.as_str() {
        "mediatek,mt7663u-bluetooth" => 0x7663,
        "mediatek,mt7668u-bluetooth" => 0x7668,
        _ => return None,
    };
    let baudios = match acpi.propiedad("current-speed") {
        Ok(Some(Valor::Entero(b))) => u32::try_from(b).ok().filter(|&b| b > 0),
        _ => None,
    };
    Some((chip, baudios.unwrap_or(INICIAL)))
}

pub fn abrir(
    puerto: Box<dyn PuertoSerie>,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Some((chip, baudios)) = chip_de(puerto.as_ref()) else {
        return Err(Fallo::no_soportado("este aparato PRP0001: no es un Bluetooth MediaTek"));
    };
    let mut enlace = Stp {
        puerto,
        avisos,
        crudo: Vec::new(),
        h4: Vec::new(),
        llegados: VecDeque::new(),
        averia: None,
        suspendido: false,
        ausente: false,
    };
    enlace.modo(INICIAL, false)?;
    enlace.puerto.vaciar()?;
    let adaptador = Adaptador::nuevo(
        Vigilado::nuevo(enlace, wmt::vigia()),
        diario,
        Box::new(move |e: &mut Vigilado<Stp>, d: &mut Diario| preparar(e, d, &firmware, chip, baudios)),
    )?;
    Ok(Box::new(adaptador))
}
