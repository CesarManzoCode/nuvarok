//! La baliza del punto de acceso: el equipo la arma en cada aviso previo al
//! TBTT y la da a la cola de balizas del chip.

use atheros_hal::ath9::desc::{self, Serie};
use atheros_hal::ath9::{Ath9, mac};
use atheros_hal::baliza::Armado;
use controlador::Fallo;
use controlador::pci::{Coherente, Dma, publicar};

const PAGINA: usize = 4096;
const DATOS: usize = 128;

pub struct Balizas {
    memoria: Coherente,
    pub armado: Armado,
    /// Se perdieron porque la anterior no había salido.
    pub perdidas: u64,
}

impl Balizas {
    pub fn nuevas(dma: &Dma) -> Result<Balizas, Fallo> {
        Ok(Balizas { memoria: dma.coherente(PAGINA)?, armado: Armado::default(), perdidas: 0 })
    }

    /// Arma la baliza de este TBTT y la da al chip; contesta si la cuenta del
    /// cambio de canal llegó a cero.
    pub fn mandar(&mut self, ah: &mut Ath9, grupos: bool, es_5g: bool) -> bool {
        let Some(lista) = self.armado.siguiente(grupos) else { return false };
        let t = lista.trama;
        if t.len() > PAGINA - DATOS {
            return lista.cambiar;
        }
        // La anterior no salió: se quita para que no se acumulen.
        if ah.pendientes(mac::COLA_BALIZA) != 0 {
            ah.parar_cola(mac::COLA_BALIZA);
            self.perdidas = self.perdidas.wrapping_add(1);
        }
        let tasa = if es_5g { 0x0b } else { 0x1b };
        let mut series = [Serie::default(); 4];
        series[0] = Serie { tasa, intentos: 1, cadenas: ah.caps.tx, ..Serie::default() };
        series[0].duracion_us = desc::duracion(tasa, t.len() + 4, false, false);
        let d = desc::Envio {
            buffer: self.memoria.bus() as u32 + DATOS as u32,
            largo_buffer: t.len() as u16,
            largo_trama: t.len() as u16 + 4,
            tipo: desc::trama::BALIZA,
            series,
            sin_acuse: true,
            duracion_del_chip: true,
            potencia: 63,
            cola: mac::COLA_BALIZA as u8,
            ..desc::Envio::default()
        };
        self.memoria.copiar_a(DATOS, &t);
        if ah.v.es_9003() {
            let mut palabras = d.para_9003();
            if ah.v.es_9462() || ah.v.es_9565() {
                desc::Envio::alargar(&mut palabras);
            }
            for (k, w) in palabras.iter().enumerate() {
                self.memoria.escribir::<u32>(4 * k, *w);
            }
        } else {
            for (k, w) in d.para_9002().iter().enumerate() {
                self.memoria.escribir::<u32>(4 * k, *w);
            }
        }
        publicar();
        ah.poner_inicio_de_cola(mac::COLA_BALIZA, self.memoria.bus() as u32);
        if !ah.v.es_9003() {
            ah.arrancar_cola(mac::COLA_BALIZA);
        }
        lista.cambiar
    }
}
