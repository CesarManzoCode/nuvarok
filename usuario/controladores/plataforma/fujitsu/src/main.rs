//! Las Fujitsu por el aparato `FUJ02E3` del ACPI: un método `FUNC` de cuatro
//! enteros da las teclas, las lámparas del teclado y el límite de carga. El
//! brillo (`FUJ02B1`) lo atiende el brillo del ACPI. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, aviso, fuera, metodo, niveles, no_admite, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-fujitsu",
    familia: Plataforma,
    reglas: &[Regla::acpi("FUJ02E3")],
    firmware: &[],
    iniciar: iniciar,
}

const BANDERAS: u64 = 0x1000;
const LUCES: u64 = 0x1001;
const BOTONES: u64 = 0x1002;
const BATERIA: u64 = 0x1006;
const CARGA: u64 = 0x21;
const NO_HAY: u64 = 0x8000_0000;
const LAMPARAS_DE_TECLADO: u64 = 1 << 8;
const ENCENDIDA: u64 = 0x3_0001;
const APAGADA: u64 = 1;
const TECLA_RADIOS: u64 = 1 << 5;
const TECLA_PANEL: u64 = 1 << 26;
const TECLA_MICROFONO: u64 = 1 << 29;
const TECLAS_BLANDAS: u64 = TECLA_RADIOS | TECLA_PANEL | TECLA_MICROFONO;
/// El mínimo límite de carga que admite.
const MINIMO: u8 = 50;
const COLA: usize = 100;
/// El interruptor físico de las radios: solo se lee.
const RADIOS_ENCENDIDAS: u64 = 1 << 5;

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    LuzTeclado,
    Limite,
    Radios,
}

struct Fujitsu {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
    banderas: u64,
}

impl Fujitsu {
    fn func(&self, funcion: u64, operacion: u64, rasgo: u64, estado: u64) -> Result<u64, Fallo> {
        metodo(self.acpi.as_ref(), "FUNC", &[funcion, operacion, rasgo, estado]).map(|v| v & 0xffff_ffff)
    }

    fn vaciar(&self) -> Result<Vec<u64>, Fallo> {
        let mut v = Vec::new();
        for _ in 0..COLA {
            match self.func(BOTONES, 1, 0, 0)? {
                0 | NO_HAY => break,
                c => v.push(c & 0x4ff),
            }
        }
        Ok(v)
    }

    fn limite(&self) -> Result<u8, Fallo> {
        match self.func(BATERIA, CARGA, 0x21, 0)? {
            v @ 1..=100 => Ok(v as u8),
            v => Err(Fallo::no_soportado(&format!("límite de carga: {:#x}", v))),
        }
    }

    fn teclas(&self) -> Result<Vec<Suceso>, Fallo> {
        let parte = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let mut v: Vec<Suceso> = self
            .vaciar()?
            .into_iter()
            // El 0 marca la soltada.
            .filter(|c| (0x410..=0x420).contains(c))
            .map(|c| suceso(parte, Novedad::Tecla(Tecla::Otra(c as u32))))
            .collect();
        if self.banderas & TECLAS_BLANDAS != 0 {
            let pulsadas = self.func(BANDERAS, 1, 0, 0)? & TECLAS_BLANDAS;
            for (bit, tecla) in [(TECLA_RADIOS, Tecla::ModoAvion), (TECLA_PANEL, Tecla::PanelTactil), (TECLA_MICROFONO, Tecla::SilencioMicrofono)] {
                if pulsadas & bit != 0 {
                    v.push(suceso(parte, Novedad::Tecla(tecla)));
                }
            }
        }
        Ok(v)
    }
}

impl Equipo for Fujitsu {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("Fujitsu por {}, banderas {:#010x}\n", self.acpi.ruta(), self.banderas)
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Radios => Lectura::Interruptor(self.func(BANDERAS, 4, 0, 0)? & RADIOS_ENCENDIDAS != 0),
            Clave::LuzTeclado => niveles(u32::from(self.func(LUCES, 2, LAMPARAS_DE_TECLADO, 0)? == ENCENDIDA), 1),
            Clave::Limite => {
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin: Some(self.limite()?), finales: Vec::new() })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::LuzTeclado, Orden::Brillo(n @ 0..=1)) => {
                self.func(LUCES, 1, LAMPARAS_DE_TECLADO, if *n == 1 { ENCENDIDA } else { APAGADA })?;
            }
            (Clave::LuzTeclado, Orden::Brillo(_)) => return Err(fuera("nivel de la luz del teclado")),
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) if (MINIMO..=100).contains(f) => {
                // El 0 dice que no aceptó el valor.
                if self.func(BATERIA, CARGA, u64::from(*f) * 0x100 + 0x20, 0)? == 0 {
                    return Err(fuera("límite de carga"));
                }
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("límite de carga (de 50 a 100)")),
            (Clave::Radios, _) => return Err(Fallo::no_soportado("el interruptor de las radios es físico: solo se lee")),
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO || aviso(paquete) != 0x80 {
            return Vec::new();
        }
        self.teclas().unwrap_or_else(|f| {
            diario.avisar(format!("teclas: {}", f));
            Vec::new()
        })
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        // Lo que quedó en la cola mientras dormía no vale.
        if let Err(f) = self.vaciar() {
            diario.avisar(format!("teclas: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut f = Fujitsu { acpi: aparato.acpi()?, partes: Partes::default(), banderas: 0 };
    if !f.acpi.tiene("FUNC") {
        return Err(Fallo::no_soportado("sin método FUNC"));
    }
    f.banderas = f.func(BANDERAS, 0, 0, 0)?;
    if f.banderas == NO_HAY {
        f.banderas = 0;
    }
    match f.vaciar().and_then(|_| f.acpi.avisar_notificaciones(&avisos, AVISO)) {
        Ok(()) => {
            f.partes.agregar(Clase::Teclas, "botones especiales", Clave::Teclas);
        }
        Err(e) => diario.avisar(format!("sin botones especiales: {}", e)),
    }
    let luces = f.func(LUCES, 0, 0, 0)?;
    if luces != NO_HAY && luces & LAMPARAS_DE_TECLADO != 0 && f.func(BOTONES, 0, 0, 0)? == 0 {
        f.partes.agregar(Clase::LuzTeclado, "lámparas del teclado", Clave::LuzTeclado);
    }
    if f.banderas & RADIOS_ENCENDIDAS != 0 {
        f.partes.agregar(Clase::Interruptor, "interruptor físico de las radios", Clave::Radios);
    }
    match f.limite() {
        Ok(_) => {
            f.partes.agregar(Clase::LimiteCarga, "límite de carga", Clave::Limite);
        }
        Err(e) => diario.anotar(format!("{}", e)),
    }
    marcas::controlador(f, diario)
}
