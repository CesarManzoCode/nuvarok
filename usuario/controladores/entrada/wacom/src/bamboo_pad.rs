//! El Bamboo Pad: su interfaz de dedos manda también el lápiz, con la
//! disposición que describe la interfaz del lápiz.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::entrada::{
    Conexion, ControladorEntrada, InfoAparato, Lapiz, Salida, Suceso, boton, clase,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};
use hid::informe::valor;
use hid::{Descriptor, TipoInforme};
use tactil::usb::Tuberia;
use tactil::{Dedos, Ficha, Linea, Medida, Montado, Tactil, contacto};

use crate::formatos::{LAPIZ, TACTO};
use crate::{descriptor_de, entrada_hid, extension, poner};

const INFORME_TACTO: u8 = 16;
/// El número con que la interfaz del lápiz describe su informe.
const INFORME_LAPIZ: u8 = 3;
const DEDOS: usize = 4;

const X: u32 = 0x0001_0030;
const Y: u32 = 0x0001_0031;
const PRESION: u32 = 0x000d_0030;
const PUNTA: u32 = 0x000d_0042;
const CUERPO: u32 = 0x000d_0044;
const EN_ALCANCE: u32 = 0x000d_0032;
const BORRADOR: u32 = 0x000d_0045;

struct Pad {
    aparato: Box<dyn AparatoUsb>,
    interfaz: u8,
    entrada: Tuberia,
    /// El descriptor de la interfaz del lápiz; sin él solo hay dedos.
    pluma: Option<Descriptor>,
    dedos: Dedos,
    lapiz: Lapiz,
    izquierdo: bool,
    derecho: bool,
}

pub fn iniciar(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos, mut diario: Diario) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let (interfaz, punto) = entrada_hid(aparato.as_mut())?;
    let propio = descriptor_de(aparato.as_ref(), interfaz)?;
    if propio.largo(TipoInforme::Entrada, INFORME_TACTO).is_none_or(|l| l < 31) {
        return Err(Fallo::no_soportado("esta interfaz del Bamboo Pad no trae los dedos"));
    }
    let pluma = (0..3u8)
        .filter(|&n| n != interfaz)
        .filter_map(|n| descriptor_de(aparato.as_ref(), n).ok())
        .find(|d| extension(d, X).is_some() && d.largo(TipoInforme::Entrada, INFORME_LAPIZ).is_some());
    if pluma.is_none() {
        diario.avisar(String::from("el Bamboo Pad no dio la descripción de su lápiz: quedan los dedos"));
    }
    let pad = Pad {
        entrada: Tuberia::nueva(punto, 64),
        aparato,
        interfaz,
        pluma,
        dedos: Dedos::default(),
        lapiz: Lapiz::default(),
        izquierdo: false,
        derecho: false,
    };
    Montado::arrancar(pad, avisos, diario)
}

impl Pad {
    /// `cuerpo`: el informe del lápiz sin su número.
    fn lapiz(&mut self, cuerpo: &[u8], salida: &mut Salida) {
        let Some(d) = &self.pluma else { return };
        let leer = |uso: u32| {
            d.campos
                .iter()
                .filter(|c| c.tipo == TipoInforme::Entrada && c.id == INFORME_LAPIZ)
                .find_map(|c| c.elemento(uso).and_then(|i| valor(c, cuerpo, i).map(|v| (v, c.maximo))))
        };
        let puesto = |uso: u32| leer(uso).is_some_and(|v| v.0 != 0);
        if !puesto(EN_ALCANCE) && !puesto(PUNTA) {
            if self.lapiz.cerca {
                self.lapiz = Lapiz { x: self.lapiz.x, y: self.lapiz.y, ..Lapiz::default() };
                salida.push((LAPIZ, Suceso::Lapiz(self.lapiz)));
            }
            return;
        }
        let (Some((x, _)), Some((y, _))) = (leer(X), leer(Y)) else { return };
        let presion = leer(PRESION).map_or(0, |(v, m)| (i64::from(v.clamp(0, m.max(0))) * 65535 / i64::from(m.max(1))) as u16);
        self.lapiz = Lapiz {
            x,
            y,
            presion,
            cerca: true,
            tocando: puesto(PUNTA),
            botones: u8::from(puesto(CUERPO)),
            borrador: puesto(BORRADOR),
            ..Lapiz::default()
        };
        salida.push((LAPIZ, Suceso::Lapiz(self.lapiz)));
    }

    /// Los dedos: un byte con cuáles y los botones, y tres bytes por cada uno.
    fn tacto(&mut self, b: &[u8], salida: &mut Salida) {
        let Some(&estado) = b.first() else { return };
        let mut lista = Vec::new();
        for i in 0..DEDOS {
            if estado & 1 << i == 0 {
                continue;
            }
            let Some(&[a, m, c]) = b.get(1 + i * 3..4 + i * 3) else { break };
            let x = i32::from(a) | i32::from(m & 0x0f) << 8;
            let y = i32::from(c) << 4 | i32::from(m >> 4);
            lista.push(contacto(i as u32, x, y, 0, 0));
        }
        for (antes, ahora, codigo) in
            [(&mut self.izquierdo, estado & 0x40 != 0, boton::IZQUIERDO), (&mut self.derecho, estado & 0x80 != 0, boton::DERECHO)]
        {
            if *antes != ahora {
                *antes = ahora;
                salida.push((TACTO, Suceso::Boton { codigo, presionado: ahora }));
            }
        }
        self.dedos.informar(TACTO, lista, salida);
    }
}

impl Linea for Pad {
    fn vincular(&self, avisos: &Avisos) -> Result<(), Fallo> {
        self.entrada.vincular(self.aparato.as_ref(), avisos)
    }

    fn confirmar(&self) -> Result<(), Fallo> {
        self.entrada.pedir(self.aparato.as_ref())
    }
}

impl Tactil for Pad {
    fn linea(&self) -> &dyn Linea {
        self
    }

    fn conexion(&self) -> Conexion {
        Conexion::Usb
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let base = Ficha {
            fabricante: self.aparato.fabricante(),
            producto: self.aparato.producto(),
            version: self.aparato.version(),
            ..Ficha::default()
        };
        let tacto = Ficha {
            id: TACTO,
            clase: clase::PANEL,
            nombre: "Bamboo Pad",
            medida: Medida { x_max: 4095, y_max: 4095, x_res: 35, y_res: 48 },
            contactos: DEDOS as u8,
            botones: &[boton::IZQUIERDO, boton::DERECHO],
            ..base
        };
        let mut a = alloc::vec![tactil::aparato(&tacto, Conexion::Usb, &self.aparato.ruta())];
        if let Some(d) = &self.pluma {
            let ficha = Ficha {
                id: LAPIZ,
                clase: clase::TABLETA | clase::LAPIZ,
                nombre: "lápiz del Bamboo Pad",
                fabricante: self.aparato.fabricante(),
                producto: self.aparato.producto(),
                medida: Medida { x_max: extension(d, X).unwrap_or(1), y_max: extension(d, Y).unwrap_or(1), x_res: 0, y_res: 0 },
                presion: true,
                ..Ficha::default()
            };
            a.push(tactil::aparato(&ficha, Conexion::Usb, &self.aparato.ruta()));
        }
        a
    }

    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.dedos.olvidar();
        self.lapiz = Lapiz::default();
        (self.izquierdo, self.derecho) = (false, false);
        // Su modo de dedos absolutos.
        if let Err(f) = poner(self.aparato.as_ref(), self.interfaz, 2, &[2, 2]) {
            diario.avisar(format!("el Bamboo Pad no aceptó su modo de datos: {}", f));
        }
        diario.anotar(self.describir());
        Ok(())
    }

    fn leer(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        if self.aparato.ausente() {
            return Err(Fallo::ausente("USB"));
        }
        let Some(b) = self.entrada.recoger(self.aparato.as_ref())? else { return Ok(()) };
        if b.len() < 9 || b[0] != INFORME_TACTO {
            return Ok(());
        }
        // El segundo byte dice qué trae; el lápiz ocupa su sitio y los siete
        // siguientes.
        let que = b[1];
        if que & 0x01 != 0 {
            self.lapiz(&b[2..9], salida);
        }
        if que & 0x02 != 0 && b.len() > 9 {
            self.tacto(&b[9..], salida);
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
        format!("Bamboo Pad ({:04x}:{:04x})", self.aparato.fabricante(), self.aparato.producto())
    }
}
