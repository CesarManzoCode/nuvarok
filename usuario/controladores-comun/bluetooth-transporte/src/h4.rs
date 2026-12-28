//! El transporte UART de cuatro hilos (Core Specification 5.4, volumen 4,
//! parte A): un byte que dice la clase y el paquete, con control de flujo por
//! RTS y CTS y sin recuperación de errores: un byte perdido descuadra el flujo y
//! hay que reiniciar el chip.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::serie::{ModoSerie, Paridad, PuertoSerie};
use controlador::familias::bluetooth::{Capacidades, ErrorEnvio, Novedades, PaqueteHci, TipoHci, Transporte};
use controlador::{Avisos, Causa, Fallo, espera};

use crate::Enlace;

const AVISO_LECTURA: u32 = 1;
const PLAZO_ESCRIBIR_MS: u32 = 2000;
/// Lecturas por atención: lo que quede llega con otro aviso.
const VUELTAS: usize = 256;
/// El paquete más largo que se acepta recibir.
const MAX_PAQUETE: usize = 8192;
/// Bytes que no son de HCI antes de dar el flujo por descuadrado.
const MAX_BASURA: u32 = 64;

pub struct H4 {
    puerto: Box<dyn PuertoSerie>,
    avisos: Avisos,
    bufer: Vec<u8>,
    llegados: VecDeque<PaqueteHci>,
    basura: u32,
    averia: Option<String>,
    arrancado: bool,
    suspendido: bool,
    ausente: bool,
}

impl H4 {
    /// Pone el puerto en 8N1 con control de flujo y la velocidad inicial del chip.
    pub fn abrir(mut puerto: Box<dyn PuertoSerie>, avisos: Avisos, baudios: u32) -> Result<H4, Fallo> {
        puerto.fijar_modo(ModoSerie { baudios, bits: 8, paridad: Paridad::Ninguna, paradas: 1, flujo: true })?;
        puerto.vaciar()?;
        Ok(H4 {
            puerto,
            avisos,
            bufer: Vec::new(),
            llegados: VecDeque::new(),
            basura: 0,
            averia: None,
            arrancado: false,
            suspendido: false,
            ausente: false,
        })
    }

    /// El puerto, para lo de fabricante (líneas, ACPI).
    pub fn puerto(&mut self) -> &mut dyn PuertoSerie {
        self.puerto.as_mut()
    }

    /// Cambia la velocidad del puerto, después de pedírselo al chip.
    pub fn fijar_baudios(&mut self, baudios: u32) -> Result<(), Fallo> {
        let modo = ModoSerie { baudios, ..self.puerto.modo() };
        self.puerto.fijar_modo(modo)
    }

    /// Lee lo que haya y separa los paquetes.
    fn recoger(&mut self) {
        let mut trozo = [0u8; 1024];
        for _ in 0..VUELTAS {
            match self.puerto.leer(&mut trozo) {
                Ok(0) => break,
                Ok(n) => self.bufer.extend_from_slice(trozo.get(..n).unwrap_or(&[])),
                Err(e) => {
                    if e.causa == Causa::Ausente {
                        self.ausente = true;
                    } else {
                        self.averia = Some(e.en("leer el puerto serie").texto);
                    }
                    break;
                }
            }
            self.separar();
        }
    }

    fn separar(&mut self) {
        let mut usado = 0;
        while let Some((&indicador, resto)) = self.bufer.get(usado..).and_then(<[u8]>::split_first) {
            let total = match TipoHci::de(indicador) {
                Some(t) if t != TipoHci::Orden => (t, t.largo_total(resto)),
                _ => {
                    usado += 1;
                    self.basura = self.basura.saturating_add(1);
                    if self.basura == MAX_BASURA {
                        self.averia = Some(format!(
                            "el flujo H4 se descuadró: {MAX_BASURA} bytes sin indicador (último {indicador:#04x})"
                        ));
                    }
                    continue;
                }
            };
            let (tipo, Some(largo)) = total else { break };
            if largo > MAX_PAQUETE {
                usado += 1;
                self.basura = self.basura.saturating_add(1);
                continue;
            }
            let Some(datos) = resto.get(..largo) else { break };
            self.llegados.push_back(PaqueteHci { tipo, datos: datos.to_vec() });
            self.basura = 0;
            usado += 1 + largo;
        }
        self.bufer.drain(..usado);
    }

    fn entregar(&mut self) -> Novedades {
        Novedades { paquetes: self.llegados.drain(..).collect(), averia: self.averia.take() }
    }
}

impl Enlace for H4 {
    fn transporte(&self) -> Transporte {
        Transporte::H4
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: true, iso: true, despierta: false }
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        let mut trama = Vec::with_capacity(datos.len().saturating_add(1));
        trama.push(tipo as u8);
        trama.extend_from_slice(datos);
        self.puerto.escribir(&trama, PLAZO_ESCRIBIR_MS).map_err(|e| {
            if e.causa == Causa::Ausente {
                self.ausente = true;
            }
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
        self.arrancado = true;
        // Lo que ya estuviera en el puerto no vuelve a avisar.
        self.avisos.avisar(0, [0; 4])
    }

    fn detener(&mut self) {
        self.arrancado = false;
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        if self.arrancado && !self.suspendido {
            self.recoger();
        }
        self.entregar()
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
        self.bufer.clear();
        self.llegados.clear();
        self.basura = 0;
        self.averia = None;
        self.puerto.vaciar()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!("UART H4 a {} baudios", self.puerto.modo().baudios)
    }
}
