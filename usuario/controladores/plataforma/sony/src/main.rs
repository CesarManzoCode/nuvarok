//! Las Sony VAIO por el aparato `SNY5001` del ACPI. Sus funciones son «asas»
//! que se enumeran con `SN00` y se llaman con `SN07`; cada equipo trae las
//! suyas. Teclas, cuidado de la batería, perfil térmico y luz del teclado.
//! Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, aviso, bytes, codigo_de, fuera, metodo, niveles, no_admite, perfiles, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-sony",
    familia: Plataforma,
    reglas: &[Regla::acpi("SNY5001")],
    firmware: &[],
    iniciar: iniciar,
}

const ASAS: usize = 16;
const TERMICA: u64 = 0x122;
const DE_TERMICA: [(Perfil, u32); 3] = [(Perfil::Equilibrado, 0), (Perfil::Silencioso, 1), (Perfil::Rendimiento, 2)];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Limite(u64),
    Perfil,
    /// El asa y la base de sus órdenes.
    LuzTeclado(u64, u64),
    /// El asa de las radios y la dirección de una.
    Radio(u64, u64),
    PanelTactil(u64),
    AlAbrir(u64),
}

struct Sony {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
    asas: [u64; ASAS],
    tabla: Vec<(Perfil, u32)>,
    /// Lo último mandado a la luz del teclado: no se puede leer.
    luz: Option<u32>,
}

impl Sony {
    fn llamar(&self, nombre: &str, argumentos: &[u64]) -> Result<u64, Fallo> {
        metodo(self.acpi.as_ref(), nombre, argumentos).map(|v| v & 0xffff_ffff)
    }

    fn posicion(&self, asa: u64) -> Option<usize> {
        self.asas.iter().position(|a| *a == asa && asa != 0)
    }

    fn por_asa(&self, asa: u64, argumento: u64) -> Result<u64, Fallo> {
        let i = self.posicion(asa).ok_or_else(|| Fallo::no_soportado(&format!("sin el asa {:#x}", asa)))?;
        self.llamar("SN07", &[i as u64 | argumento])
    }

    fn encender_avisos(&self) -> Result<(), Fallo> {
        if self.acpi.tiene("ECON") {
            self.acpi.evaluar("ECON", &[controlador::buses::acpi::Valor::Entero(1)])?;
        }
        // Las asas de teclas se preparan antes de pedir sus sucesos.
        for (asa, orden) in [(0x100u64, 0u64), (0x101, 0), (0x127, 0), (0x102, 0x100)] {
            if self.posicion(asa).is_some() {
                self.por_asa(asa, orden)?;
            }
        }
        let todos = self.llamar("SN00", &[0x10])?;
        self.llamar("SN02", &[todos]).map(drop)
    }

    /// El tope guardado: 80, 50 o 100.
    fn limite(&self, asa: u64) -> Result<u8, Fallo> {
        let r = self.por_asa(asa, 0)?;
        Ok(match (r & 1, (r >> 4) & 3) {
            (1, 1) => 80,
            (1, 2) => 50,
            _ => 100,
        })
    }

    fn fijar_limite(&self, asa: u64, fin: u8) -> Result<(), Fallo> {
        let mut orden = match fin {
            50 => 0x20u64,
            80 => 0x10,
            100 => 0,
            _ => return Err(fuera("límite de carga (50, 80 o 100)")),
        };
        if orden != 0 {
            // Guardarlo también en la batería, donde el asa lo admite.
            if asa != 0x13f {
                orden |= orden << 2;
            }
            orden = (orden | 1) << 16;
        }
        self.por_asa(asa, orden | 0x100).map(drop)
    }

    fn fijar_luz(&mut self, asa: u64, base: u64, nivel: u32) -> Result<(), Fallo> {
        // 0 apagada, 1 automática, 2 siempre: aquí solo apagada o siempre.
        let modo: u64 = match nivel {
            0 => 0,
            1 => 2,
            _ => return Err(fuera("nivel de la luz del teclado")),
        };
        self.por_asa(asa, (modo << 16) | base)?;
        self.por_asa(asa, (modo << 15) | (base + 0x100))?;
        self.luz = Some(nivel);
        Ok(())
    }

    /// Las asas con luz de teclado, cada una con dónde se pregunta y dónde se manda.
    fn buscar_luz(&self) -> Option<(u64, u64)> {
        [(0x137u64, 0xb00u64, 0xc00u64, 2u64), (0x143, 0x100, 0x4000, 1), (0x14b, 0x100, 0x4000, 1), (0x14c, 0x100, 0x4000, 1), (0x163, 0x100, 0x4000, 1)]
            .into_iter()
            .find(|(asa, pregunta, _, bit)| self.por_asa(*asa, *pregunta).is_ok_and(|r| r & bit != 0))
            .map(|(asa, _, base, _)| (asa, base))
            // La 0x153 no se puede preguntar sin apagarla.
            .or_else(|| self.posicion(0x153).map(|_| (0x153, 0)))
    }

    fn tecla(&self, asa: u64, codigo: u64) -> Option<Tecla> {
        // Las soltadas no llevan el bit 7.
        if codigo & 0x80 == 0 {
            return None;
        }
        Some(match (asa, codigo) {
            (0x127, 0x87) => Tecla::Ajustes,
            _ => Tecla::Otra(((asa << 8) | codigo) as u32),
        })
    }
}

impl Equipo for Sony {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let mut t = format!("Sony por {}\nasas:", self.acpi.ruta());
        for a in self.asas.iter().filter(|a| **a != 0) {
            t.push_str(&format!(" {:#06x}", a));
        }
        t.push('\n');
        t
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Radio(asa, en) => Lectura::Interruptor(self.por_asa(asa, en)? & 2 != 0),
            // El firmware dice si está apagado.
            Clave::PanelTactil(asa) => Lectura::Interruptor(self.por_asa(asa, 0)? & 1 == 0),
            Clave::AlAbrir(asa) => Lectura::Interruptor(self.por_asa(asa, 0)? & 1 != 0),
            Clave::Limite(asa) => {
                let fin = Some(self.limite(asa)?);
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin, finales: vec![50, 80, 100] })
            }
            Clave::Perfil => perfiles(&self.tabla, (self.por_asa(TERMICA, 0x100)? & 0xff) as u32),
            Clave::LuzTeclado(..) => match self.luz {
                Some(n) => niveles(n, 1),
                None => return Err(Fallo::no_soportado("la luz del teclado no se puede leer antes de fijarla")),
            },
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Limite(asa), Orden::LimiteCarga { inicio: None, fin: Some(f) }) => self.fijar_limite(asa, *f)?,
            (Clave::Limite(_), Orden::LimiteCarga { .. }) => return Err(fuera("solo se fija el final de la carga")),
            (Clave::Perfil, Orden::Perfil(p)) => {
                let modo = u64::from(codigo_de(&self.tabla, *p)?);
                self.por_asa(TERMICA, (modo << 16) | 0x200)?;
            }
            (Clave::LuzTeclado(asa, base), Orden::Brillo(n)) => self.fijar_luz(asa, base, *n)?,
            (Clave::Radio(asa, en), Orden::Interruptor(si)) => {
                self.por_asa(asa, (en + 0x100) | if *si { 0x07_0000 } else { 0 })?;
            }
            (Clave::PanelTactil(asa), Orden::Interruptor(si)) => {
                self.por_asa(asa, (u64::from(!*si) << 16) | 0x100)?;
            }
            (Clave::AlAbrir(asa), Orden::Interruptor(si)) => {
                // Los otros dos estados (dormido e hibernado) quedan como estén.
                let estado = self.por_asa(asa, 0)? & 7;
                let nuevo = (estado & !1) | u64::from(*si);
                self.por_asa(asa, (nuevo << 16) | 0x100)?;
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let n = u64::from(aviso(paquete));
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        if n < 0x90 {
            return vec![suceso(teclas, Novedad::Tecla(Tecla::Otra(n as u32)))];
        }
        let i = (n - 0x90) as usize;
        let Some(&asa) = self.asas.get(i) else { return Vec::new() };
        let mut v = Vec::new();
        if asa == 0x100 || asa == 0x127 {
            match self.por_asa(asa, 0x200) {
                Ok(c) => v.extend(self.tecla(asa, c & 0xff).map(|t| suceso(teclas, Novedad::Tecla(t)))),
                Err(f) => diario.avisar(format!("tecla: {}", f)),
            }
        }
        // Sin esto no llega el siguiente.
        if let Err(f) = self.llamar("SN05", &[1u64 << i]) {
            diario.avisar(format!("SN05: {}", f));
        }
        v
    }

    fn dormir(&mut self, diario: &mut Diario) {
        if let Err(f) = self.llamar("SN01", &[]).and_then(|todos| self.llamar("SN03", &[todos])) {
            diario.avisar(format!("apagar avisos: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if let Err(f) = self.encender_avisos() {
            diario.avisar(format!("avisos: {}", f));
        }
        Ok(())
    }
}

/// `SN06` dice qué radios hay: un byte por cada una, hasta un 0xff.
fn partes_de_radios(s: &mut Sony, asa: u64) -> Result<(), Fallo> {
    let Some(i) = s.posicion(asa) else { return Ok(()) };
    let lista = bytes(s.acpi.evaluar("SN06", &[controlador::buses::acpi::Valor::Entero(i as u64)])?)?;
    let hay: Vec<u8> = lista.into_iter().take(32).take_while(|b| *b != 0xff).collect();
    type Radio = (&'static str, u64, fn(u8) -> bool);
    let radios: [Radio; 4] = [
        ("wifi", 0x300, |b| b == 0),
        ("bluetooth", 0x500, |b| b == 0x10),
        ("red móvil", 0x700, |b| matches!(b & 0xf0, 0x20 | 0x50)),
        ("WiMAX", 0x900, |b| b == 0x30),
    ];
    for (nombre, en, es) in radios {
        if hay.iter().any(|b| es(*b)) {
            s.partes.agregar(Clase::Interruptor, nombre, Clave::Radio(asa, en));
        }
    }
    Ok(())
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut s = Sony { acpi: aparato.acpi()?, partes: Partes::default(), asas: [0; ASAS], tabla: Vec::new(), luz: None };
    for i in 0..ASAS {
        match s.llamar("SN00", &[0x20 + i as u64]) {
            Ok(asa) => {
                if let Some(a) = s.asas.get_mut(i) {
                    *a = asa;
                }
            }
            Err(f) => diario.avisar(format!("asa {}: {}", i, f)),
        }
    }
    match s.acpi.avisar_notificaciones(&avisos, AVISO).and_then(|()| s.encender_avisos()) {
        Ok(()) => {
            s.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
        }
        Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
    }
    if let Some(asa) = [0x115u64, 0x136, 0x13f].into_iter().find(|a| s.posicion(*a).is_some()) {
        s.partes.agregar(Clase::LimiteCarga, "cuidado de la batería", Clave::Limite(asa));
    }
    if s.posicion(TERMICA).is_some() {
        match s.por_asa(TERMICA, 0) {
            Ok(hay) => {
                // El equilibrado vale siempre; los otros, según sus bits.
                s.tabla = DE_TERMICA.iter().copied().filter(|p| p.1 == 0 || hay & u64::from(p.1) != 0).collect();
                s.partes.agregar(Clase::Perfil, "perfil térmico", Clave::Perfil);
            }
            Err(f) => diario.avisar(format!("perfiles térmicos: {}", f)),
        }
    }
    if let Some((asa, base)) = s.buscar_luz() {
        s.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado(asa, base));
    }
    if let Some(asa) = [0x124u64, 0x135].into_iter().find(|a| s.posicion(*a).is_some())
        && let Err(f) = partes_de_radios(&mut s, asa)
    {
        diario.avisar(format!("radios: {}", f));
    }
    if let Some(asa) = [0x105u64, 0x148].into_iter().find(|a| s.posicion(*a).is_some()) {
        s.partes.agregar(Clase::Interruptor, "panel táctil", Clave::PanelTactil(asa));
    }
    if let Some(asa) = [0x119u64, 0x15d].into_iter().find(|a| s.posicion(*a).is_some()) {
        s.partes.agregar(Clase::Interruptor, "encender al abrir la tapa", Clave::AlAbrir(asa));
    }
    marcas::controlador(s, diario)
}
