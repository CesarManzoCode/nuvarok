//! El cable HID sobre el THC.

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

use crate::chip::{Chip, Codigo};

const AVISO: u32 = 1;
const REPOSO_MS: u64 = 1000;
const CONSULTA_MS: u64 = 10;
const PONER_FEATURE: u32 = 3;
const PEDIR_FEATURE: u32 = 4;
const SALIDA: u32 = 5;
const PEDIR_DESCRIPTOR: u32 = 7;
/// Entradas que se guardan mientras se espera una respuesta.
const GUARDADAS: usize = 32;

pub struct Thc {
    chip: Chip,
    vectores: Option<Vectores>,
    ruta: String,
    pendientes: VecDeque<Vec<u8>>,
    reiniciado: bool,
    reposo: Option<Instante>,
    consulta: Option<Instante>,
    dormido: bool,
}

impl Thc {
    pub fn abrir(
        aparato: Aparato,
        avisos: Avisos,
        alder: bool,
        ruta: String,
        diario: &mut Diario,
    ) -> Result<(Thc, Vec<u8>), Fallo> {
        let vectores = match Vectores::pedir(&aparato, &avisos, AVISO, 1, 1) {
            Ok(v) => Some(v),
            Err(f) => {
                diario.avisar(format!("sin interrupción, se consulta: {}", f));
                None
            }
        };
        let mut chip = Chip::nuevo(aparato, alder)?;
        chip.iniciar(&mut |l| diario.anotar(l))?;
        let mut t = Thc {
            chip,
            vectores,
            ruta,
            pendientes: VecDeque::new(),
            reiniciado: false,
            reposo: None,
            consulta: None,
            dormido: false,
        };
        // A la primera no siempre contesta.
        let mut intentos = 0;
        let descriptor = loop {
            // Ocho ceros como datos.
            t.chip.mandar(PEDIR_DESCRIPTOR, &[0; 8])?;
            match t.esperar(|c| matches!(c, Codigo::Descriptor), 200) {
                Ok(d) => break d,
                Err(f) if intentos >= 5 => return Err(f.en("el descriptor de informes")),
                Err(_) => intentos += 1,
            }
        };
        // Van ocho bytes en cero delante.
        let Some(descriptor) = descriptor.get(8..).filter(|d| !d.is_empty()) else {
            return Err(Fallo::protocolo("un descriptor de informes vacío"));
        };
        Ok((t, descriptor.to_vec()))
    }

    pub fn identidad(&self) -> (u16, u16, u16) {
        (self.chip.fabricante, self.chip.producto, self.chip.version)
    }

    /// Reparte lo llegado; devuelve la respuesta que se esperaba, si vino.
    fn repartir(&mut self, quiero: &dyn Fn(&Codigo) -> bool, notas: &mut Vec<String>) -> Option<Vec<u8>> {
        let mut respuesta = None;
        for (codigo, datos) in self.chip.recibir(notas) {
            if respuesta.is_none() && quiero(&codigo) {
                respuesta = Some(datos);
                continue;
            }
            match codigo {
                Codigo::Entrada if self.pendientes.len() < GUARDADAS => self.pendientes.push_back(datos),
                Codigo::Reinicio => self.reiniciado = true,
                _ => {}
            }
        }
        respuesta
    }

    fn esperar(&mut self, quiero: fn(&Codigo) -> bool, ms: u64) -> Result<Vec<u8>, Fallo> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
        let mut notas = Vec::new();
        loop {
            if let Some(d) = self.repartir(&quiero, &mut notas) {
                return Ok(d);
            }
            if Instante::ahora() >= limite {
                let detalle = notas.pop().unwrap_or_default();
                return Err(Fallo::protocolo(format!("el digitalizador no contestó a tiempo {}", detalle)));
            }
            espera::pausa_ms(1);
        }
    }

    fn sacar(&mut self) -> Llegada {
        let mut llegada = Llegada::default();
        self.repartir(&|_| false, &mut llegada.notas);
        if core::mem::take(&mut self.reiniciado) {
            // El digitalizador pide que se empiece de nuevo.
            llegada.notas.push(String::from("el digitalizador se reinició"));
            let otra_vez = self.chip.iniciar(&mut |l| llegada.notas.push(l));
            match otra_vez {
                Ok(()) => llegada.reiniciado = true,
                Err(f) => llegada.notas.push(format!("no volvió a iniciarse: {}", f)),
            }
        }
        if !self.pendientes.is_empty() {
            self.reposo = Some(Instante::ahora().mas(Duracion::desde_ms(REPOSO_MS)));
        }
        llegada.informes.extend(self.pendientes.drain(..));
        llegada
    }
}

impl Transporte for Thc {
    fn describir(&self) -> String {
        format!(
            "controlador táctil de Intel en {}, {}",
            self.ruta,
            if self.vectores.is_some() { "con interrupción" } else { "consultado" }
        )
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        if tipo != TipoInforme::Caracteristica {
            return Err(Fallo::no_soportado("pedir ese informe al controlador táctil"));
        }
        self.chip.mandar(PEDIR_FEATURE, &[id])?;
        let mut b = self.esperar(|c| matches!(c, Codigo::Caracteristica), 1000)?;
        b.truncate(largo);
        Ok(b)
    }

    fn poner(&mut self, tipo: TipoInforme, _id: u8, datos: &[u8]) -> Result<(), Fallo> {
        match tipo {
            TipoInforme::Caracteristica => self.chip.mandar(PONER_FEATURE, datos),
            TipoInforme::Salida => self.chip.mandar(SALIDA, datos),
            TipoInforme::Entrada => Err(Fallo::no_soportado("escribir un informe de entrada")),
        }
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        if self.vectores.is_none() {
            self.consulta = Some(Instante::ahora().mas(Duracion::desde_ms(CONSULTA_MS)));
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Llegada {
        if numero != AVISO || self.dormido {
            return Llegada::default();
        }
        let mut llegada = self.sacar();
        if let Some(v) = &self.vectores
            && let Err(f) = v.confirmar(0)
        {
            llegada.notas.push(format!("no se confirmó la interrupción: {}", f));
        }
        llegada
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        [self.consulta, self.reposo].into_iter().flatten().min()
    }

    fn vencer(&mut self, ahora: Instante) -> Llegada {
        if self.reposo.is_some_and(|p| ahora >= p) {
            self.reposo = None;
            self.chip.reposar();
        }
        if self.consulta.is_none_or(|p| ahora < p) {
            return Llegada::default();
        }
        self.consulta = Some(ahora.mas(Duracion::desde_ms(CONSULTA_MS)));
        self.sacar()
    }

    fn ausente(&self) -> bool {
        self.chip.ausente()
    }

    fn suspender(&mut self, _despertar: bool) -> Vec<String> {
        self.dormido = true;
        (self.consulta, self.reposo) = (None, None);
        match self.chip.dormir() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no pasó a dormir: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.chip.iniciar(&mut |_| {})?;
        self.dormido = false;
        self.pendientes.clear();
        self.empezar(0)?;
        Ok(Reanudacion::default())
    }
}
