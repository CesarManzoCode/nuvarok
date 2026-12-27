//! Los aparatos MIDI por USB (clase 0x01, subclase 0x03): teclados,
//! controladores, interfaces MIDI. MIDI 1.0 y 2.0 (UMP). El protocolo está en
//! la biblioteca `usb-midi`, que también usa el módulo de audio.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::usb::AparatoUsb;
use controlador::familias::Comun;
use controlador::familias::sonido::{
    Componente, FlujoAbierto, Novedad, PedidoFlujo, Posicion, PuertoMidi, Reanudacion, Sonido, TarjetaSonido,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use usb_midi::Midi;

controlador::modulo! {
    nombre: "ctl-sonido-usb-midi",
    familia: Sonido,
    reglas: &[Regla::usb_subclase(0x01, 0x03)],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_RETIRO: u32 = 0;
const AVISO_MIDI: u32 = 1;

struct Tarjeta {
    midi: Midi,
    aparato: Box<dyn AparatoUsb>,
    diario: Diario,
    abiertos: Vec<u32>,
    fallos: Vec<String>,
    ahorrando: bool,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut aparato = aparato.usb()?;
    aparato.avisar_retiro(&avisos, AVISO_RETIRO)?;
    let midi = Midi::nuevo(&mut *aparato, avisos, AVISO_MIDI);
    for linea in midi.diario() {
        diario.anotar(linea);
    }
    if midi.vacio() {
        return Err(Fallo::no_soportado("el aparato no tiene ningún puerto MIDI que se pueda usar"));
    }
    Ok(Componente::Tarjeta(Box::new(Tarjeta { midi, aparato, diario, abiertos: Vec::new(), fallos: Vec::new(), ahorrando: false })))
}

impl Tarjeta {
    fn despierto(&mut self) {
        if core::mem::take(&mut self.ahorrando)
            && let Err(f) = self.aparato.reanudar()
        {
            self.fallos.push(format!("reanudar el aparato: {}", f));
        }
    }

    fn novedades(&mut self) -> Vec<Novedad> {
        let r = self.midi.sondear(&*self.aparato);
        let mut n: Vec<Novedad> = r.llegados.into_iter().map(Novedad::Midi).collect();
        n.extend(r.fallos.into_iter().map(Novedad::Fallo));
        n
    }
}

impl Comun for Tarjeta {
    fn describir(&self) -> String {
        let (fabricante, producto, _) = self.aparato.textos();
        format!(
            "{} {} ({:04x}:{:04x}): {}",
            fabricante,
            producto,
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.midi.describir()
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = self.midi.suspender(&*self.aparato);
        // Falla si el servicio USB usa otra función del mismo aparato: entonces
        // duerme con el equipo.
        if let Err(f) = self.aparato.suspender(false) {
            notas.push(format!("no se suspendió el aparato: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.ahorrando = false;
        self.aparato.reanudar()?;
        self.midi.reanudar(&mut *self.aparato)?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl TarjetaSonido for Tarjeta {
    fn abrir_flujo(&mut self, _: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        Err(Fallo::no_soportado("audio en un aparato que es solo MIDI"))
    }

    fn iniciar(&mut self, _: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("audio en un aparato que es solo MIDI"))
    }

    fn detener(&mut self, _: u32) {}

    fn avanzar(&mut self, _: u32) -> Result<Posicion, Fallo> {
        Err(Fallo::no_soportado("audio en un aparato que es solo MIDI"))
    }

    fn cerrar_flujo(&mut self, _: u32) {}

    fn atender(&mut self, numero: u32, _: &Paquete) -> Vec<Novedad> {
        match numero {
            AVISO_MIDI => self.novedades(),
            AVISO_RETIRO => Vec::from([Novedad::Fallo(String::from("el aparato se desenchufó"))]),
            _ => Vec::new(),
        }
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn continuar(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        if !activo {
            self.despierto();
            return Ok(());
        }
        // Con un puerto abierto se sigue escuchando.
        if self.abiertos.is_empty() && !self.ahorrando {
            self.aparato.suspender(false)?;
            self.ahorrando = true;
        }
        Ok(())
    }

    fn puertos_midi(&self) -> Vec<PuertoMidi> {
        self.midi.puertos()
    }

    fn abrir_midi(&mut self, puerto: u32) -> Result<(), Fallo> {
        self.despierto();
        self.midi.abrir(&*self.aparato, puerto)?;
        self.abiertos.push(puerto);
        Ok(())
    }

    fn enviar_midi(&mut self, puerto: u32, datos: &[u8]) -> Result<usize, Fallo> {
        self.midi.enviar(&*self.aparato, puerto, datos)
    }

    fn recibir_midi(&mut self, puerto: u32, destino: &mut Vec<u8>) -> Result<(), Fallo> {
        self.midi.recibir(puerto, destino)
    }

    fn cerrar_midi(&mut self, puerto: u32) {
        self.abiertos.retain(|&p| p != puerto);
        self.midi.cerrar(&*self.aparato, puerto);
    }
}
