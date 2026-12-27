//! El receptor inalámbrico de las Intuos y Bamboo: su primera interfaz dice qué
//! tableta está enlazada y su batería; las otras dos traen sus informes, con el
//! mismo formato que por cable.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, TipoPunto};
use controlador::familias::entrada::{Conexion, ControladorEntrada, InfoAparato, Salida, Suceso};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};
use tactil::usb::Tuberia;
use tactil::{Linea, Montado, Tactil};

use crate::formatos::LAPIZ;
use crate::modelos::{self, Modelo};
use crate::{Canal, canal, descriptor_de, entrada_hid, fichas, poner_modo, vistos};

/// El informe de estado del receptor y su largo.
const ESTADO: u8 = 0x80;
const LARGO_ESTADO: usize = 32;

struct Lado {
    interfaz: u8,
    entrada: Tuberia,
    canal: Option<Canal>,
}

struct Receptor {
    aparato: Box<dyn AparatoUsb>,
    estado: Tuberia,
    lados: Vec<Lado>,
    /// El producto de la tableta enlazada (0: ninguna) y su modelo.
    enlazada: u16,
    modelo: Option<&'static Modelo>,
    bateria: Option<(u8, bool)>,
    nuevo: bool,
}

pub fn iniciar(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos, diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let (_, punto) = entrada_hid(aparato.as_mut())?;
    let mut lados = Vec::new();
    for numero in [1u8, 2] {
        aparato.tomar_interfaz(numero)?;
        let punto = aparato
            .interfaces()
            .iter()
            .find(|i| i.numero == numero)
            .and_then(|i| i.punto(TipoPunto::Interrupcion, true))
            .map(|p| p.direccion);
        let Some(punto) = punto else { return Err(Fallo::protocolo("el receptor no tiene sus dos interfaces de datos")) };
        lados.push(Lado { interfaz: numero, entrada: Tuberia::nueva(punto, 64), canal: None });
    }
    let receptor =
        Receptor { estado: Tuberia::nueva(punto, LARGO_ESTADO), aparato, lados, enlazada: 0, modelo: None, bateria: None, nuevo: false };
    Montado::arrancar(receptor, avisos, diario)
}

impl Receptor {
    /// Se enlazó `producto` (0: se fue la que había).
    fn enlazar(&mut self, producto: u16) -> Result<(), Fallo> {
        self.enlazada = producto;
        self.modelo = modelos::por_producto(producto);
        self.nuevo = true;
        for lado in &mut self.lados {
            lado.canal = None;
            let Some(modelo) = self.modelo else { continue };
            let descriptor = descriptor_de(self.aparato.as_ref(), lado.interfaz)?;
            let c = canal(modelo, lado.interfaz, &descriptor);
            poner_modo(self.aparato.as_ref(), &c)?;
            lado.canal = Some(c);
        }
        if producto != 0 && self.modelo.is_none() {
            return Err(Fallo::no_soportado(&format!("la tableta inalámbrica {:04x}", producto)));
        }
        Ok(())
    }
}

impl Linea for Receptor {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.estado.vincular(self.aparato.as_ref(), avisos)?;
        for lado in &self.lados {
            lado.entrada.vincular(self.aparato.as_ref(), avisos)?;
        }
        Ok(())
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.estado.pedir(self.aparato.as_ref())?;
        for lado in &self.lados {
            lado.entrada.pedir(self.aparato.as_ref())?;
        }
        Ok(())
    }
}

impl Tactil for Receptor {
    fn linea(&self) -> &dyn Linea {
        self
    }

    fn conexion(&self) -> Conexion {
        Conexion::Usb
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let mut a = Vec::new();
        if let Some(modelo) = self.modelo {
            for canal in self.lados.iter().filter_map(|l| l.canal.as_ref()) {
                fichas(self.aparato.as_ref(), modelo, &canal.estado, &mut a);
            }
        }
        for x in &mut a {
            x.capacidades.bateria = true;
        }
        a
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        // El receptor repite su estado: con él se vuelve a enlazar.
        (self.enlazada, self.modelo, self.bateria, self.nuevo) = (0, None, None, true);
        for lado in &mut self.lados {
            lado.canal = None;
        }
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.aparato.ausente() {
            return Err(Fallo::ausente("USB"));
        }
        if let Some(b) = self.estado.recoger(self.aparato.as_ref())?
            && b.len() >= 8
            && b[0] == ESTADO
        {
            let producto = if b[1] & 1 != 0 { u16::from_be_bytes([b[6], b[7]]) } else { 0 };
            if producto != self.enlazada {
                salida.push((LAPIZ, Suceso::Perdidos));
                self.enlazar(producto)?;
            }
            if producto != 0 {
                // La carga va de 0 a 31.
                let porcentaje = (u16::from(b[5] & 0x3f) * 100 / 31).min(100) as u8;
                let bateria = (porcentaje, b[5] & 0x80 != 0);
                if self.bateria != Some(bateria) {
                    self.bateria = Some(bateria);
                    salida.push((LAPIZ, Suceso::Bateria { porcentaje: Some(bateria.0), cargando: Some(bateria.1) }));
                }
            }
        }
        for lado in &mut self.lados {
            let Some(b) = lado.entrada.recoger(self.aparato.as_ref())? else { continue };
            if let (Some(modelo), Some(canal)) = (self.modelo, lado.canal.as_mut()) {
                let antes = vistos(&canal.estado);
                canal.estado.informe(modelo, &b, salida);
                self.nuevo |= antes != vistos(&canal.estado);
            }
        }
        Ok(())
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.nuevo)
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.estado.soltar(self.aparato.as_ref())?;
        for lado in &self.lados {
            lado.entrada.soltar(self.aparato.as_ref())?;
        }
        self.aparato.suspender(false)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.aparato.reanudar()?;
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        match self.modelo {
            Some(m) => format!("receptor inalámbrico Wacom con una {}", m.nombre),
            None => String::from("receptor inalámbrico Wacom sin tableta enlazada"),
        }
    }
}
