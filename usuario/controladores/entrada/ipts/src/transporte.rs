//! IPTS como un aparato HID.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::Reanudacion;
use controlador::modulo::Diario;
use controlador::pci::Vectores;
use controlador::{Avisos, Fallo, espera};
use hid::{Llegada, TipoInforme, Transporte};

use crate::sensor::{DATOS_CARACTERISTICA, DATOS_CUADRO, DATOS_HID, POR_AVISO, POR_TIMBRE, Sensor};

const AVISO: u32 = 1;
/// Cada cuánto se mira el timbre: con dedos, y tras cinco segundos sin nada.
const ACTIVO_MS: u64 = 5;
const QUIETO_MS: u64 = 200;
const SIGUE_ACTIVO_MS: u64 = 5000;
const GUARDADOS: usize = 64;

/// El informe de datos y el de modo que se dan a los de interfaz vieja.
const INFORME_DATOS: u8 = 0x41;
const INFORME_MODO: u8 = 0x42;
/// Capacitivo de mapa de calor: reloj, datos y la característica de modo.
const DESCRIPTOR_VIEJO: [u8; 37] = [
    0x05, 0x0d, 0x09, 0x0f, 0xa1, 0x01, 0x85, INFORME_DATOS, 0x09, 0x56, 0x95, 0x01, 0x75, 0x10, 0x81, 0x02, 0x09, 0x61,
    0x75, 0x08, 0x96, 0x3d, 0x1d, 0x81, 0x03, 0x85, INFORME_MODO, 0x06, 0x00, 0xff, 0x09, 0xc8, 0x95, 0x01, 0xb1, 0x02, 0xc0,
];

pub struct Ipts {
    sensor: Sensor,
    vectores: Option<Vectores>,
    ruta: String,
    pendientes: VecDeque<Vec<u8>>,
    plazo: Option<Instante>,
    ultimo: Instante,
    dormido: bool,
}

impl Ipts {
    pub fn abrir(aparato: Aparato, avisos: Avisos, ruta: String, diario: &mut Diario) -> Result<Ipts, Fallo> {
        let vectores = match Vectores::pedir(&aparato, &avisos, AVISO, 1, 1) {
            Ok(v) => Some(v),
            Err(f) => {
                diario.avisar(format!("sin interrupción, se consulta: {}", f));
                None
            }
        };
        let mut sensor = Sensor::nuevo(&aparato)?;
        sensor.iniciar(POR_AVISO, &mut |l| diario.anotar(l))?;
        Ok(Ipts { sensor, vectores, ruta, pendientes: VecDeque::new(), plazo: None, ultimo: Instante::ahora(), dormido: false })
    }

    pub fn identidad(&self) -> (u16, u16) {
        (self.sensor.fabricante, self.sensor.producto)
    }

    pub fn descriptor(&self) -> Result<Vec<u8>, Fallo> {
        if self.sensor.revision > 1 { self.sensor.descriptor() } else { Ok(DESCRIPTOR_VIEJO.to_vec()) }
    }

    /// Un búfer como informe HID.
    fn informe(clase: u32, datos: Vec<u8>) -> Option<Vec<u8>> {
        match clase {
            DATOS_HID => Some(datos),
            // Los de interfaz vieja: se envuelven como los manda la nueva.
            DATOS_CUADRO if !datos.is_empty() => {
                let mut b = alloc::vec![INFORME_DATOS, 0, 0];
                b.extend_from_slice(&(datos.len() as u32 + 7).to_le_bytes());
                b.extend_from_slice(&[0, 0xee, 0]);
                b.extend_from_slice(&datos);
                Some(b)
            }
            _ => None,
        }
    }

    /// Guarda los informes; devuelve la característica si vino una.
    fn repartir(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        let mut caracteristica = None;
        for (clase, datos) in self.sensor.recibir()? {
            if clase == DATOS_CARACTERISTICA {
                caracteristica = Some(datos);
            } else if let Some(i) = Ipts::informe(clase, datos) {
                self.ultimo = Instante::ahora();
                if self.pendientes.len() >= GUARDADOS {
                    self.pendientes.pop_front();
                }
                self.pendientes.push_back(i);
            }
        }
        Ok(caracteristica)
    }

    fn programar(&mut self) {
        let ahora = Instante::ahora();
        // Con avisos y sin timbre no hace falta mirar.
        self.plazo = (self.sensor.modo == POR_TIMBRE || self.vectores.is_none()).then(|| {
            let activo = self.ultimo.mas(Duracion::desde_ms(SIGUE_ACTIVO_MS)) > ahora;
            ahora.mas(Duracion::desde_ms(if activo { ACTIVO_MS } else { QUIETO_MS }))
        });
    }

    fn sacar(&mut self) -> Llegada {
        let mut llegada = Llegada::default();
        if let Err(f) = self.repartir() {
            llegada.notas.push(format!("IPTS: {}", f));
            self.sensor.mei.cortado = true;
        }
        // El motor cortó o algo falló: de nuevo desde el principio.
        if self.sensor.mei.cortado {
            let modo = self.sensor.modo;
            let otra_vez = self.sensor.iniciar(modo, &mut |l| llegada.notas.push(l));
            match otra_vez {
                Ok(()) => llegada.reiniciado = true,
                Err(f) => {
                    llegada.notas.push(format!("IPTS no volvió: {}", f));
                    self.sensor.mei.cortado = false;
                }
            }
        }
        llegada.informes.extend(self.pendientes.drain(..));
        llegada
    }
}

impl Transporte for Ipts {
    fn describir(&self) -> String {
        format!(
            "IPTS en {}, {}",
            self.ruta,
            if self.sensor.modo == POR_TIMBRE { "por timbre" } else { "por avisos" }
        )
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        if tipo != TipoInforme::Caracteristica || self.sensor.revision < 2 {
            return Err(Fallo::no_soportado("pedir ese informe a IPTS"));
        }
        let mut pedido = alloc::vec![0u8; largo.max(1)];
        pedido[0] = id;
        self.sensor.al_aparato(2, &pedido)?;
        let limite = Instante::ahora().mas(Duracion::desde_ms(1000));
        loop {
            if let Some(mut c) = self.repartir()? {
                c.truncate(largo);
                return Ok(c);
            }
            if Instante::ahora() >= limite {
                return Err(Fallo::protocolo("IPTS no dio la característica"));
            }
            espera::pausa_ms(1);
        }
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        if self.sensor.revision < 2 {
            // Cambiar de modo es reiniciar la entrega del otro modo.
            if tipo != TipoInforme::Caracteristica || id != INFORME_MODO {
                return Err(Fallo::no_soportado("escribir ese informe a IPTS"));
            }
            let modo = if datos.get(1) == Some(&1) { POR_TIMBRE } else { POR_AVISO };
            if modo == self.sensor.modo {
                return Ok(());
            }
            self.sensor.parar()?;
            self.sensor.iniciar(modo, &mut |_| {})?;
            self.programar();
            return Ok(());
        }
        match tipo {
            TipoInforme::Caracteristica => self.sensor.al_aparato(1, datos),
            TipoInforme::Salida => self.sensor.al_aparato(3, datos),
            TipoInforme::Entrada => Err(Fallo::no_soportado("escribir un informe de entrada")),
        }
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        self.programar();
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Llegada {
        if numero != AVISO || self.dormido {
            return Llegada::default();
        }
        self.sensor.mei.atendida();
        let llegada = self.sacar();
        let mut notas = Vec::new();
        if let Some(v) = &self.vectores
            && let Err(f) = v.confirmar(0)
        {
            notas.push(format!("no se confirmó la interrupción: {}", f));
        }
        let mut llegada = llegada;
        llegada.notas.append(&mut notas);
        llegada
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        self.plazo
    }

    fn vencer(&mut self, ahora: Instante) -> Llegada {
        if self.plazo.is_none_or(|p| ahora < p) {
            return Llegada::default();
        }
        let llegada = self.sacar();
        self.programar();
        llegada
    }

    fn ausente(&self) -> bool {
        self.sensor.mei.ausente()
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        self.dormido = true;
        self.plazo = None;
        match self.sensor.parar() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no paró: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let modo = self.sensor.modo;
        self.sensor.iniciar(modo, &mut |_| {})?;
        self.dormido = false;
        self.pendientes.clear();
        self.programar();
        Ok(Reanudacion::default())
    }
}
