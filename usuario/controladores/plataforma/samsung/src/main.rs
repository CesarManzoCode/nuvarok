//! Las Samsung Galaxy Book por el aparato `SAM04xx` del ACPI: sus métodos
//! `CSFI` y `CSXI` reciben un búfer con la función pedida y lo devuelven con la
//! respuesta. Perfiles, límite de carga, luz del teclado y teclas. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, aviso, bytes, codigo_de, fuera, metodo, niveles, no_admite, perfiles, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-samsung",
    familia: Plataforma,
    reglas: &[
        Regla::acpi("SAM0426"),
        Regla::acpi("SAM0427"),
        Regla::acpi("SAM0428"),
        Regla::acpi("SAM0429"),
        Regla::acpi("SAM0430"),
        Regla::acpi("SAMB430"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const SAFN: u16 = 0x5843;
// Funciones (`sasb`).
const LUZ: u16 = 0x78;
const ENERGIA: u16 = 0x7a;
const AVISOS: u16 = 0x86;
const MODO: u16 = 0x91;
const LARGO_AJUSTES: usize = 0x15;
const LARGO_MODO: usize = 0x100;
const BIEN: u8 = 0xaa;
const FALLO: u8 = 0xff;
/// Identificador del bloque de modos de rendimiento, ya en su orden de bytes.
const GUIA_DE_MODOS: [u8; 16] =
    [0x8d, 0x02, 0x46, 0x82, 0xca, 0x8b, 0x55, 0x4a, 0xba, 0x0f, 0x6f, 0x1e, 0x6b, 0x92, 0x1b, 0x8f];
const LISTAR: u8 = 1;
const LEER_MODO: u8 = 2;
const FIJAR_MODO: u8 = 3;
/// Dónde empieza lo que se pide o contesta en un búfer de modos.
const DATOS_DE_MODO: usize = 23;
const NIVEL_MAXIMO: u32 = 3;
const LEER_CARGA_USB: u16 = 0x67;
const FIJAR_CARGA_USB: u16 = 0x68;
/// Bloquear cámara y micrófonos: 0 bloqueado y 1 libre.
const GRABACION: u16 = 0x8a;

/// Cada modo con su perfil; los de más abajo, si el equipo los tiene, sustituyen
/// a los de arriba.
const MODOS: [(Perfil, u32); 7] = [
    (Perfil::BajoConsumo, 0x0b),
    (Perfil::Silencioso, 0x0a),
    (Perfil::Equilibrado, 0x00),
    (Perfil::Equilibrado, 0x02),
    (Perfil::Rendimiento, 0x01),
    (Perfil::Rendimiento, 0x15),
    (Perfil::Rendimiento, 0x16),
];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Perfil,
    Limite,
    LuzTeclado,
    AlAbrir,
    CargaPorUsb,
    Bloqueo,
}

struct Galaxy {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
    tabla: Vec<(Perfil, u32)>,
}

impl Galaxy {
    /// Manda un búfer a `CSFI` o `CSXI` y devuelve el que vuelve.
    fn llamar(&self, nombre: &str, funcion: u16, largo: usize, datos: &[(usize, &[u8])]) -> Result<Vec<u8>, Fallo> {
        let mut b = vec![0u8; largo];
        let cabecera: [(usize, &[u8]); 2] = [(0, &SAFN.to_le_bytes()), (2, &funcion.to_le_bytes())];
        for &(en, parte) in cabecera.iter().chain(datos) {
            for (destino, valor) in b.iter_mut().skip(en).zip(parte) {
                *destino = *valor;
            }
        }
        let r = bytes(self.acpi.evaluar(nombre, &[Valor::Bytes(b)])?)?;
        if r.len() != largo || r.get(4) != Some(&BIEN) || r.get(5).is_none_or(|v| *v == FALLO) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} rechazó la función {:#x}", nombre, funcion)));
        }
        Ok(r)
    }

    fn ajuste(&self, funcion: u16, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.llamar("CSFI", funcion, LARGO_AJUSTES, &[(5, datos)])
    }

    /// Enciende una función antes de usarla.
    fn activar(&self, funcion: u16) -> Result<(), Fallo> {
        let r = self.ajuste(funcion, &[0xbb, 0xaa])?;
        if r.get(5) == Some(&0xdd) || r.get(6) == Some(&0xcc) { Ok(()) } else { Err(Fallo::no_soportado("la función no se enciende")) }
    }

    fn modo(&self, suboperacion: u8, valor: u8) -> Result<Vec<u8>, Fallo> {
        let datos: [(usize, &[u8]); 2] = [(5, &GUIA_DE_MODOS), (21, &[0x51, suboperacion, valor])];
        self.llamar("CSXI", MODO, LARGO_MODO, &datos)
    }

    fn modo_actual(&self) -> Result<u32, Fallo> {
        let r = self.modo(LEER_MODO, 0)?;
        r.get(DATOS_DE_MODO).map(|v| u32::from(*v)).ok_or_else(|| Fallo::protocolo("respuesta corta"))
    }

    fn buscar_modos(&self) -> Result<Vec<(Perfil, u32)>, Fallo> {
        let r = self.modo(LISTAR, 0)?;
        let cuantos = usize::from(r.get(DATOS_DE_MODO).copied().unwrap_or(0));
        let hay: Vec<u32> = r.iter().skip(DATOS_DE_MODO + 1).take(cuantos.min(16)).map(|v| u32::from(*v)).collect();
        let mut tabla: Vec<(Perfil, u32)> = Vec::new();
        for &(p, codigo) in MODOS.iter().filter(|m| hay.contains(&m.1)) {
            tabla.retain(|t| t.0 != p);
            tabla.push((p, codigo));
        }
        Ok(tabla)
    }

    fn nivel(&self) -> Result<u32, Fallo> {
        let r = self.ajuste(LUZ, &[0x81])?;
        r.get(5).map(|v| u32::from(*v)).ok_or_else(|| Fallo::protocolo("respuesta corta"))
    }

    fn limite(&self) -> Result<u8, Fallo> {
        let r = self.ajuste(ENERGIA, &[0x82, 0xe9, 0x91])?;
        let v = r.get(7).copied().ok_or_else(|| Fallo::protocolo("respuesta corta"))?;
        // Sin límite se guarda como 0.
        Ok(if v == 0 { 100 } else { v.min(100) })
    }

    fn byte(r: &[u8], en: usize) -> Result<u8, Fallo> {
        r.get(en).copied().ok_or_else(|| Fallo::protocolo("respuesta corta"))
    }

    fn encender_al_abrir(&self) -> Result<bool, Fallo> {
        Ok(Self::byte(&self.ajuste(ENERGIA, &[0x82, 0xa3, 0x81])?, 7)? != 0)
    }

    fn carga_por_usb(&self) -> Result<bool, Fallo> {
        Ok(Self::byte(&self.ajuste(LEER_CARGA_USB, &[0x80])?, 5)? == 1)
    }

    fn grabacion_bloqueada(&self) -> Result<bool, Fallo> {
        Ok(Self::byte(&self.ajuste(GRABACION, &[0x81])?, 5)? == 0)
    }

    fn preparar_avisos(&self) -> Result<(), Fallo> {
        self.activar(AVISOS)?;
        self.ajuste(AVISOS, &[0x80, 0x02]).map(drop)
    }

    fn encender(&self) -> Result<(), Fallo> {
        if self.acpi.tiene("SDLS") {
            metodo(self.acpi.as_ref(), "SDLS", &[1])?;
        }
        Ok(())
    }
}

impl Equipo for Galaxy {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("Samsung Galaxy Book por {}\n", self.acpi.ruta())
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::AlAbrir => Lectura::Interruptor(self.encender_al_abrir()?),
            Clave::CargaPorUsb => Lectura::Interruptor(self.carga_por_usb()?),
            Clave::Bloqueo => Lectura::Interruptor(self.grabacion_bloqueada()?),
            Clave::Perfil => perfiles(&self.tabla, self.modo_actual()?),
            Clave::LuzTeclado => niveles(self.nivel()?, NIVEL_MAXIMO),
            Clave::Limite => {
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin: Some(self.limite()?), finales: Vec::new() })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::AlAbrir, Orden::Interruptor(si)) => {
                self.ajuste(ENERGIA, &[0x82, 0xa3, 0x80, u8::from(*si)])?;
            }
            (Clave::CargaPorUsb, Orden::Interruptor(si)) => {
                self.ajuste(FIJAR_CARGA_USB, &[if *si { 0x81 } else { 0x80 }])?;
            }
            (Clave::Bloqueo, Orden::Interruptor(si)) => {
                self.ajuste(GRABACION, &[0x82, u8::from(!*si)])?;
            }
            (Clave::Perfil, Orden::Perfil(p)) => {
                let codigo = codigo_de(&self.tabla, *p)?;
                self.modo(FIJAR_MODO, codigo as u8)?;
            }
            (Clave::LuzTeclado, Orden::Brillo(n)) => {
                if *n > NIVEL_MAXIMO {
                    return Err(fuera("nivel de la luz del teclado"));
                }
                self.ajuste(LUZ, &[0x82, *n as u8])?;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) => {
                if !(1..=100).contains(f) {
                    return Err(fuera("límite de carga"));
                }
                self.ajuste(ENERGIA, &[0x82, 0xe9, 0x90, if *f == 100 { 0 } else { *f }])?;
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("solo se fija el final de la carga")),
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, _diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let que = match aviso(paquete) {
            0x70 => Tecla::Perfil,
            0x6e => Tecla::SilencioMicrofono,
            0x6f => Tecla::Camara,
            // El firmware ya cambió el brillo o hay que ciclarlo desde fuera.
            0x7d => Tecla::LuzTeclado,
            _ => return Vec::new(),
        };
        vec![suceso(teclas, Novedad::Tecla(que))]
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.encender()?;
        if self.partes.primera(Clase::Teclas).is_some()
            && let Err(f) = self.preparar_avisos()
        {
            diario.avisar(format!("teclas: {}", f));
        }
        if self.partes.primera(Clase::LuzTeclado).is_some()
            && let Err(f) = self.activar(LUZ)
        {
            diario.avisar(format!("luz del teclado: {}", f));
        }
        if self.partes.primera(Clase::Interruptor).is_some()
            && let Err(f) = self.activar(GRABACION)
        {
            diario.anotar(format!("bloqueo de grabación: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut g = Galaxy { acpi: aparato.acpi()?, partes: Partes::default(), tabla: Vec::new() };
    g.encender()?;
    // El orden importa: energía, luz y después lo demás.
    if let Err(f) = g.activar(ENERGIA) {
        diario.anotar(format!("energía: {}", f));
    }
    match g.buscar_modos() {
        Ok(t) if !t.is_empty() => {
            g.tabla = t;
            g.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
        }
        Ok(_) => diario.anotar("sin modos de rendimiento"),
        Err(f) => diario.anotar(format!("modos de rendimiento: {}", f)),
    }
    match g.limite() {
        Ok(_) => {
            g.partes.agregar(Clase::LimiteCarga, "límite de carga", Clave::Limite);
        }
        Err(f) => diario.anotar(format!("límite de carga: {}", f)),
    }
    match g.activar(LUZ).and_then(|()| g.nivel()) {
        Ok(_) => {
            g.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
        }
        Err(f) => diario.anotar(format!("luz del teclado: {}", f)),
    }
    match g.preparar_avisos().and_then(|()| g.acpi.avisar_notificaciones(&avisos, AVISO)) {
        Ok(()) => {
            g.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
        }
        Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
    }
    if g.encender_al_abrir().is_ok() {
        g.partes.agregar(Clase::Interruptor, "encender al abrir la tapa", Clave::AlAbrir);
    }
    if g.carga_por_usb().is_ok() {
        g.partes.agregar(Clase::Interruptor, "carga por USB con el equipo apagado", Clave::CargaPorUsb);
    }
    if g.activar(GRABACION).and_then(|()| g.grabacion_bloqueada()).is_ok() {
        g.partes.agregar(Clase::Interruptor, "bloquear cámara y micrófonos", Clave::Bloqueo);
    }
    marcas::controlador(g, diario)
}
