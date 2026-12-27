//! El mando ExpressKey (ACK-411050): dieciocho teclas y un aro que llegan por su
//! receptor USB. Varios mandos enlazados al mismo receptor suman sus teclas.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, InfoAparato, InfoEje, Salida, Suceso, boton, clase, eje,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};
use tactil::usb::Tuberia;
use tactil::{Ficha, Linea, Montado, Tactil};

use crate::entrada_hid;

const MANDO: u16 = 1;
const INFORME: u8 = 0x11;
const TECLAS: usize = 18;

struct Mando {
    aparato: Box<dyn AparatoUsb>,
    entrada: Tuberia,
    apretadas: u32,
    aro: i32,
    bateria: Option<(u8, bool)>,
}

pub fn iniciar(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos, diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let (_, punto) = entrada_hid(aparato.as_mut())?;
    let mando = Mando { entrada: Tuberia::nueva(punto, 64), aparato, apretadas: 0, aro: 0, bateria: None };
    Montado::arrancar(mando, avisos, diario)
}

impl Linea for Mando {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.entrada.vincular(self.aparato.as_ref(), avisos)
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.entrada.pedir(self.aparato.as_ref())
    }
}

impl Tactil for Mando {
    fn linea(&self) -> &dyn Linea {
        self
    }

    fn conexion(&self) -> Conexion {
        Conexion::Usb
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let botones: [u16; TECLAS] = core::array::from_fn(|i| boton::GENERICO + i as u16);
        let ficha = Ficha {
            id: MANDO,
            clase: clase::TABLETA,
            nombre: "mando ExpressKey",
            fabricante: self.aparato.fabricante(),
            producto: self.aparato.producto(),
            version: self.aparato.version(),
            botones: &botones,
            ..Ficha::default()
        };
        let mut a = tactil::aparato(&ficha, Conexion::Usb, &self.aparato.ruta());
        a.capacidades.ejes.push(InfoEje { eje: eje::DIAL, minimo: 0, maximo: 126, zona_muerta: 0, resolucion: 0 });
        a.capacidades.bateria = true;
        alloc::vec![a]
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        (self.apretadas, self.aro, self.bateria) = (0, 0, None);
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.aparato.ausente() {
            return Err(Fallo::ausente("USB"));
        }
        let Some(b) = self.entrada.recoger(self.aparato.as_ref())? else { return Ok(()) };
        // Los demás informes son de la lista de mandos enlazados.
        let Some(b) = b.get(..13).filter(|b| b[0] == INFORME) else { return Ok(()) };
        let ahora = u32::from_le_bytes([b[9], b[10], b[11] & 0x03, 0]);
        for i in 0..TECLAS as u16 {
            if (ahora ^ self.apretadas) & 1 << i != 0 {
                salida.push((MANDO, Suceso::Boton { codigo: boton::GENERICO + i, presionado: ahora & 1 << i != 0 }));
            }
        }
        self.apretadas = ahora;
        // El bit 7 dice que hay un dedo en el aro; lo demás, la posición más uno.
        if b[12] & 0x80 != 0 {
            let valor = i32::from(b[12] & 0x7f).saturating_sub(1).max(0);
            if valor != self.aro {
                self.aro = valor;
                salida.push((MANDO, Suceso::Eje { eje: eje::DIAL, valor }));
            }
        }
        let bateria = ((b[7] & 0x7f).min(100), b[7] & 0x80 != 0);
        if self.bateria != Some(bateria) {
            self.bateria = Some(bateria);
            salida.push((MANDO, Suceso::Bateria { porcentaje: Some(bateria.0), cargando: Some(bateria.1) }));
        }
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.entrada.soltar(self.aparato.as_ref())?;
        self.aparato.suspender(false)
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.aparato.reanudar()?;
        self.iniciar(diario)
    }

    fn describir(&self) -> String {
        format!("receptor del mando ExpressKey ({:04x}:{:04x})", self.aparato.fabricante(), self.aparato.producto())
    }
}
