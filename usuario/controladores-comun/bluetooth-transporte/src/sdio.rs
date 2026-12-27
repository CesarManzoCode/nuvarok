//! El transporte SDIO estándar de Bluetooth (funciones Type-A y Type-B): los
//! paquetes pasan por una cola en la dirección 0 con una cabecera de cuatro
//! bytes (largo de 24 bits contando la cabecera, y la clase).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::sdio::AparatoSdio;
use controlador::familias::bluetooth::{Capacidades, ErrorEnvio, Novedades, PaqueteHci, TipoHci, Transporte};
use controlador::{Avisos, Causa, Fallo, espera};

use crate::Enlace;

const AVISO_IRQ: u32 = 1;

/// Datos, hacia el equipo y hacia el chip.
const REG_DATOS: u32 = 0x00;
const REG_REPETIR_LECTURA: u32 = 0x10;
const REG_REPETIR_ESCRITURA: u32 = 0x11;
/// Se lee qué interrumpió; se escribe para borrarlo.
const REG_INTERRUPCION: u32 = 0x13;
const REG_HABILITAR_IRQ: u32 = 0x14;
const REG_MODO: u32 = 0x20;
/// Código de interfaz estándar de las funciones Type-B.
const CLASE_TIPO_B: u8 = 0x03;

const MAX_PAQUETE: usize = 65543;
const VUELTAS: usize = 64;

pub struct Sdio {
    tarjeta: Box<dyn AparatoSdio>,
    avisos: Avisos,
    averia: Option<String>,
    suspendido: bool,
    ausente: bool,
}

impl Sdio {
    pub fn abrir(tarjeta: Box<dyn AparatoSdio>, avisos: Avisos) -> Result<Sdio, Fallo> {
        let mut s = Sdio { tarjeta, avisos, averia: None, suspendido: false, ausente: false };
        s.encender()?;
        Ok(s)
    }

    /// La tarjeta, para lo de fabricante.
    pub fn tarjeta(&mut self) -> &mut dyn AparatoSdio {
        self.tarjeta.as_mut()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.tarjeta.habilitar(1000)?;
        if self.tarjeta.clase() == CLASE_TIPO_B {
            self.tarjeta.escribir8(REG_MODO, 0x00)?;
        }
        self.tarjeta.escribir8(REG_HABILITAR_IRQ, 0x01)
    }

    fn anotar_fallo(&mut self, e: Fallo) {
        if e.causa == Causa::Ausente || self.tarjeta.ausente() {
            self.ausente = true;
        } else {
            self.averia = Some(e.en("la tarjeta SDIO").texto);
        }
    }

    /// El paquete que la tarjeta tenga listo.
    fn recibir(&mut self) -> Result<Option<PaqueteHci>, Fallo> {
        if self.tarjeta.leer8(REG_INTERRUPCION)? & 0x01 == 0 {
            return Ok(None);
        }
        self.tarjeta.escribir8(REG_INTERRUPCION, 0x01)?;
        let mut cabecera = [0u8; 4];
        let leido = self.tarjeta.leer(REG_DATOS, &mut cabecera, true).and_then(|()| {
            let largo = u32::from_le_bytes([cabecera[0], cabecera[1], cabecera[2], 0]) as usize;
            if !(4..=MAX_PAQUETE).contains(&largo) {
                return Err(Fallo::protocolo(format!("paquete SDIO de {largo} bytes")));
            }
            let mut datos = vec![0u8; largo - 4];
            self.tarjeta.leer(REG_DATOS, &mut datos, true)?;
            Ok(datos)
        });
        match leido {
            Ok(datos) => {
                self.tarjeta.escribir8(REG_REPETIR_LECTURA, 0x00)?;
                Ok(TipoHci::de(cabecera[3])
                    .filter(|&t| t != TipoHci::Orden && t.largo_total(&datos) == Some(datos.len()))
                    .map(|tipo| PaqueteHci { tipo, datos }))
            }
            // Se pide que lo repita.
            Err(e) => {
                self.tarjeta.escribir8(REG_REPETIR_LECTURA, 0x01)?;
                Err(e)
            }
        }
    }
}

impl Enlace for Sdio {
    fn transporte(&self) -> Transporte {
        Transporte::Sdio
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: true, iso: true, despierta: true }
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        let largo = u32::try_from(datos.len().saturating_add(4)).map_err(|_| ErrorEnvio::Medida)?;
        if largo as usize > MAX_PAQUETE {
            return Err(ErrorEnvio::Medida);
        }
        let mut trama = Vec::with_capacity(largo as usize);
        trama.extend_from_slice(&largo.to_le_bytes()[..3]);
        trama.push(tipo as u8);
        trama.extend_from_slice(datos);
        let mut r = self.tarjeta.escribir(REG_DATOS, &trama, true);
        if r.is_err() {
            let _ = self.tarjeta.escribir8(REG_REPETIR_ESCRITURA, 0x01);
            r = self.tarjeta.escribir(REG_DATOS, &trama, true);
        }
        r.map_err(|e| {
            self.anotar_fallo(e);
            ErrorEnvio::Ausente
        })
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        loop {
            if let Some(p) = self.recibir()? {
                return Ok(Some(p));
            }
            if monotonico() >= fin {
                return Ok(None);
            }
            espera::pausa_ms(1);
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.tarjeta.vincular_interrupcion(&self.avisos, AVISO_IRQ)?;
        self.avisos.avisar(0, [0; 4])
    }

    fn detener(&mut self) {}

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let mut paquetes = Vec::new();
        if !self.suspendido && !self.ausente {
            for _ in 0..VUELTAS {
                match self.recibir() {
                    Ok(Some(p)) => paquetes.push(p),
                    Ok(None) => break,
                    Err(e) => {
                        self.anotar_fallo(e);
                        break;
                    }
                }
            }
            if let Err(e) = self.tarjeta.confirmar_interrupcion() {
                self.anotar_fallo(e);
            }
        }
        Novedades { paquetes, averia: self.averia.take() }
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        let mut notas = Vec::new();
        if !despertar && let Err(e) = self.tarjeta.escribir8(REG_HABILITAR_IRQ, 0x00) {
            notas.push(e.texto);
        }
        if let Err(e) = self.tarjeta.mantener_encendida(despertar) {
            notas.push(e.texto);
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.suspendido = false;
        self.encender()?;
        self.tarjeta.confirmar_interrupcion()?;
        self.avisos.avisar(0, [0; 4])
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.averia = None;
        self.tarjeta.reiniciar()?;
        self.encender()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.tarjeta.ausente()
    }

    fn describir(&self) -> String {
        format!("SDIO {:04x}:{:04x}", self.tarjeta.fabricante(), self.tarjeta.aparato())
    }
}
