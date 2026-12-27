//! Las Dell (Latitude, XPS, Inspiron, Precision, G) por WMI: sus teclas y el
//! modo tableta llegan por sucesos, y la «interfaz de llamadas» SMBIOS, que
//! también se alcanza por WMI, da los perfiles térmicos y la luz del teclado.
//! El límite de carga va por fichas de la tabla SMBIOS, que no se puede leer
//! desde aquí. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::buses::concesion::Concesion;
use controlador::{AparatoModulo, Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, bytes, codigo_de, fuera, le16, le32, niveles, no_admite, perfiles, suceso};
use wmi::Wmi;

const LLAMADAS: &str = "A80593CE-A997-11DA-B012-B622A1EF5492";
const SUCESOS: &str = "9DBB5994-A997-11DA-B012-B622A1EF5492";
const DESCRIPTOR: &str = "8D9DDCBC-A997-11DA-B012-B622A1EF5492";

controlador::modulo! {
    nombre: "ctl-plataforma-dell",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", LLAMADAS), Regla::otro("wmi", LLAMADAS), Regla::otro("wmi", SUCESOS)],
    firmware: &[],
    iniciar: iniciar,
}

// Clase y selección de las llamadas.
const INFORMACION: u16 = 17;
const PERFIL_TERMICO: u16 = 19;
/// Las radios, en la clase de información.
const RADIOS: u16 = 11;
/// El bit del estado que dice que hay interruptor físico, y el que dice que
/// está encendido.
const HAY_INTERRUPTOR: u32 = 1;
const INTERRUPTOR_ENCENDIDO: u32 = 1 << 16;
/// Número de cada radio, su nombre y los dos bits que dicen que está.
const DE_RADIO: [(u32, &str, u32); 3] =
    [(1, "wifi", 1 << 2 | 1 << 8), (2, "bluetooth", 1 << 3 | 1 << 9), (3, "red móvil", 1 << 4 | 1 << 10)];
const LUZ: u16 = 4;
const LUZ_SELECCION: u16 = 11;
/// Lo que ocupa la parte fija de la llamada: clase, selección, 4 entradas, 4 salidas.
const FIJO: usize = 36;

/// Los modos térmicos, cada uno un bit.
const DE_TERMICO: [(Perfil, u32); 4] =
    [(Perfil::Silencioso, 4), (Perfil::Fresco, 2), (Perfil::Equilibrado, 1), (Perfil::Rendimiento, 8)];

/// Lo que dice el bloque descriptor.
#[derive(Clone, Copy)]
struct Descriptor {
    version: u32,
    largo: usize,
}

fn leer_descriptor(wmi: &Wmi) -> Result<Descriptor, Fallo> {
    let d = bytes(wmi.consultar(DESCRIPTOR, 0)?)?;
    if d.get(..4) != Some(b"DELL") || d.get(4..8) != Some(b" WMI") {
        return Err(Fallo::protocolo("el descriptor de Dell no trae su firma"));
    }
    match (le32(&d, 8), le32(&d, 12)) {
        (Some(version), Some(largo)) => Ok(Descriptor { version, largo: largo as usize }),
        _ => Err(Fallo::protocolo("el descriptor de Dell es corto")),
    }
}

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Perfil,
    LuzTeclado,
    /// Con el número de la radio.
    Radio(u32),
}

struct Dell {
    wmi: Wmi,
    partes: Partes<Clave>,
    descriptor: Option<Descriptor>,
    modos: u32,
    nivel_maximo: u32,
    /// El último modo encendido de la luz del teclado, para volver de apagada.
    modo_de_luz: u32,
    /// Lo último que se mandó a cada radio: no se puede leer.
    radios: [Option<bool>; 3],
}

impl Dell {
    /// Una llamada SMBIOS; devuelve sus cuatro salidas.
    fn llamada(&self, clase: u16, seleccion: u16, entradas: [u32; 4]) -> Result<[u32; 4], Fallo> {
        let largo = self.descriptor.map(|d| d.largo.saturating_sub(8)).filter(|n| (FIJO..=0x10_0000).contains(n));
        let largo = largo.ok_or_else(|| Fallo::no_soportado("sin descriptor no se sabe el tamaño de la llamada"))?;
        let mut b = vec![0u8; largo];
        let cabecera = clase.to_le_bytes().into_iter().chain(seleccion.to_le_bytes()).chain(entradas.iter().flat_map(|e| e.to_le_bytes()));
        for (destino, valor) in b.iter_mut().zip(cabecera) {
            *destino = valor;
        }
        let r = bytes(self.wmi.llamar(LLAMADAS, 0, 1, &b)?)?;
        let salida = |i: usize| le32(&r, 20 + 4 * i).ok_or_else(|| Fallo::protocolo("respuesta SMBIOS corta"));
        let s = [salida(0)?, salida(1)?, salida(2)?, salida(3)?];
        match s[0] as i32 {
            0 => Ok(s),
            -2 => Err(Fallo::no_soportado(&format!("la BIOS no tiene la función {}/{}", clase, seleccion))),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("la BIOS contestó {} a {}/{}", otro, clase, seleccion))),
        }
    }

    fn fijar_perfil(&self, perfil: Perfil) -> Result<(), Fallo> {
        let modo = codigo_de(&DE_TERMICO, perfil)?;
        if self.modos & modo == 0 {
            return Err(fuera("perfil que el equipo no tiene"));
        }
        // El modo de la batería se conserva tal como está.
        let acustico = (self.llamada(INFORMACION, PERFIL_TERMICO, [0; 4])?[3] >> 16) & 0xf;
        self.llamada(INFORMACION, PERFIL_TERMICO, [1, (acustico << 8) | modo, 0, 0]).map(drop)
    }

    /// El estado de la luz: las dos palabras, ya en el orden en que se mandan.
    fn estado_de_luz(&self) -> Result<(u32, u32), Fallo> {
        let s = self.llamada(LUZ, LUZ_SELECCION, [1, 0, 0, 0])?;
        Ok((s[1], s[2]))
    }

    fn fijar_luz(&mut self, nivel: u32) -> Result<(), Fallo> {
        if nivel > self.nivel_maximo {
            return Err(fuera("nivel de la luz del teclado"));
        }
        let (mut uno, dos) = self.estado_de_luz()?;
        let modo = uno & 0xffff;
        // El bit 0 de la máscara es «apagada».
        if modo > 1 {
            self.modo_de_luz = modo;
        }
        let nuevo = if nivel == 0 {
            1
        } else if modo <= 1 {
            self.modo_de_luz
        } else {
            modo
        };
        uno = (uno & 0xffff_0000) | nuevo;
        let dos = (dos & 0xff00_ffff) | (nivel << 16);
        self.llamada(LUZ, LUZ_SELECCION, [2, uno, dos, 0]).map(drop)
    }

    /// Si el interruptor físico gobierna esta radio y está apagado.
    fn apagada_a_mano(&self, radio: u32) -> Result<bool, Fallo> {
        let estado = self.llamada(INFORMACION, RADIOS, [0; 4])?[1];
        let gobierna = self.llamada(INFORMACION, RADIOS, [2, 0, 0, 0])?[1] & (1 << (radio - 1)) != 0;
        Ok(gobierna && estado & HAY_INTERRUPTOR != 0 && estado & INTERRUPTOR_ENCENDIDO == 0)
    }

    fn fijar_radio(&mut self, radio: u32, si: bool) -> Result<(), Fallo> {
        if si && self.apagada_a_mano(radio)? {
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor físico de las radios está apagado"));
        }
        self.llamada(INFORMACION, RADIOS, [1 | radio << 8 | u32::from(!si) << 16, 0, 0, 0])?;
        if let Some(r) = self.radios.get_mut((radio - 1) as usize) {
            *r = Some(si);
        }
        Ok(())
    }

    /// Las radios se ofrecen en Latitude y Precision, que es donde se sabe que
    /// la llamada se porta bien, y con interruptor físico.
    fn radios_del_equipo(&mut self, concesion: &dyn Concesion, diario: &mut Diario) {
        let equipo = match marcas::equipo_smbios(concesion) {
            Ok(e) => e,
            Err(f) => return diario.anotar(format!("radios: {}", f)),
        };
        if !["Latitude", "Precision"].iter().any(|p| equipo.producto.starts_with(p)) {
            return;
        }
        match self.llamada(INFORMACION, RADIOS, [0; 4]) {
            Ok(s) if s[1] & HAY_INTERRUPTOR != 0 => {
                for (radio, nombre, bits) in DE_RADIO {
                    if s[1] & bits == bits {
                        self.partes.agregar(Clase::Interruptor, nombre, Clave::Radio(radio));
                    }
                }
            }
            Ok(_) => diario.anotar("radios: sin interruptor físico, no se ofrecen"),
            Err(f) => diario.anotar(format!("radios: {}", f)),
        }
    }

    fn tecla(&self, tipo: u16, codigo: u16, siguiente: Option<u16>) -> Option<Suceso> {
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let que = match (tipo, codigo) {
            (0x11, 0xe070) => Novedad::Tecla(Tecla::ModoTableta(siguiente? == 0)),
            (_, 0x109) => Novedad::Tecla(Tecla::Silencio),
            (_, 0x150) => Novedad::Tecla(Tecla::SilencioMicrofono),
            (_, 0xe011) => Novedad::Tecla(Tecla::ModoAvion),
            (_, 0xe00b) => Novedad::Tecla(Tecla::CambiarPantalla),
            (_, 0xe027) => Novedad::ApagarPantalla,
            // La luz del teclado la cambió el firmware.
            (_, 0xe00c | 0x152 | 0xe033 | 0xe034) => {
                return self.partes.primera(Clase::LuzTeclado).map(|p| suceso(p, Novedad::Cambio));
            }
            (_, 0x850..=0x852 | 0xe007 | 0xe009 | 0xe029) => Novedad::Tecla(Tecla::Otra(u32::from(codigo))),
            // Lo demás repite teclas que ya llegan por el teclado o por el
            // ACPI (brillo, volumen, radios, bloqueos) o no es una tecla.
            _ => return None,
        };
        Some(suceso(teclas, que))
    }

    /// El paquete de un suceso: entradas de «largo, tipo, códigos».
    fn sucesos(&self, datos: &[u8]) -> Vec<Suceso> {
        let p: Vec<u16> = (0..datos.len() / 2).filter_map(|i| le16(datos, i * 2)).collect();
        let mut v = Vec::new();
        let mut resto = p.as_slice();
        while let Some(&largo) = resto.first() {
            if largo == 0 {
                break;
            }
            let Some(entrada) = resto.get(..usize::from(largo) + 1) else { break };
            let tipo = entrada.get(1).copied().unwrap_or(0xffff);
            let codigos = entrada.get(2..).unwrap_or(&[]);
            match tipo {
                0x10 | 0x11 => {
                    let mut i = 0;
                    while let Some(&c) = codigos.get(i) {
                        v.extend(self.tecla(tipo, c, codigos.get(i + 1).copied()));
                        // El modo tableta trae su estado detrás.
                        i += if tipo == 0x11 && c == 0xe070 { 2 } else { 1 };
                    }
                }
                0x00 | 0x12 => {
                    if let Some(&c) = codigos.first() {
                        v.extend(self.tecla(tipo, c, codigos.get(1).copied()));
                    }
                }
                _ => {}
            }
            // Los firmware de la versión 0 no limpian lo que queda detrás.
            if self.descriptor.is_none_or(|d| d.version == 0) {
                break;
            }
            resto = resto.get(entrada.len()..).unwrap_or(&[]);
        }
        v
    }
}

impl Equipo for Dell {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        match self.descriptor {
            Some(d) => format!("Dell por WMI: interfaz {}, llamadas de {} bytes\n", d.version, d.largo),
            None => "Dell por WMI, sin descriptor\n".into(),
        }
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Radio(radio) => {
                let fijada = self.radios.get((radio - 1) as usize).copied().flatten();
                if self.apagada_a_mano(radio)? {
                    Lectura::Interruptor(false)
                } else {
                    Lectura::Interruptor(fijada.ok_or_else(|| Fallo::no_soportado("la radio no se puede leer antes de fijarla"))?)
                }
            }
            Clave::Perfil => {
                let actual = self.llamada(INFORMACION, PERFIL_TERMICO, [0; 4])?[2] & 0xf;
                let tabla: Vec<(Perfil, u32)> = DE_TERMICO.iter().copied().filter(|p| self.modos & p.1 != 0).collect();
                perfiles(&tabla, actual)
            }
            Clave::LuzTeclado => {
                let (uno, dos) = self.estado_de_luz()?;
                let nivel = if uno & 0xffff <= 1 { 0 } else { (dos >> 16) & 0xff };
                niveles(nivel, self.nivel_maximo)
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Perfil, Orden::Perfil(p)) => self.fijar_perfil(*p)?,
            (Clave::LuzTeclado, Orden::Brillo(n)) => self.fijar_luz(*n)?,
            (Clave::Radio(radio), Orden::Interruptor(si)) => self.fijar_radio(radio, *si)?,
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        if let Some(f) = &s.fallo {
            diario.avisar(format!("suceso: {}", f));
        }
        match s.datos.map(bytes) {
            Some(Ok(d)) => self.sucesos(&d),
            Some(Err(f)) => {
                diario.avisar(format!("datos del suceso: {}", f));
                Vec::new()
            }
            None => Vec::new(),
        }
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for f in self.wmi.activar_todos(false) {
            diario.avisar(format!("sucesos: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        for f in self.wmi.activar_todos(true) {
            diario.avisar(format!("sucesos: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let (acpi, concesion) = match aparato {
        AparatoModulo::Otro { .. } => {
            let c = marcas::concedido(aparato)?;
            (c.aparato, Some(c.concesion))
        }
        otro => (otro.acpi()?, None),
    };
    let wmi = Wmi::nuevo(acpi)?;
    let descriptor = if wmi.tiene(DESCRIPTOR) {
        leer_descriptor(&wmi).inspect_err(|f| diario.avisar(format!("descriptor: {}", f))).ok()
    } else {
        None
    };
    let mut d = Dell { wmi, partes: Partes::default(), descriptor, modos: 0, nivel_maximo: 0, modo_de_luz: 2, radios: [None; 3] };
    if d.wmi.tiene(SUCESOS) {
        match d.wmi.avisar(&avisos, AVISO) {
            Ok(()) => {
                d.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
                d.despertar(&mut diario)?;
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    if d.wmi.tiene(LLAMADAS) && d.descriptor.is_some() {
        match d.llamada(INFORMACION, PERFIL_TERMICO, [0; 4]) {
            Ok(s) if s[1] & 0xf != 0 => {
                d.modos = s[1] & 0xf;
                d.partes.agregar(Clase::Perfil, "perfil térmico", Clave::Perfil);
            }
            Ok(_) => diario.anotar("sin modos térmicos"),
            Err(f) => diario.anotar(format!("perfil térmico: {}", f)),
        }
        match d.llamada(LUZ, LUZ_SELECCION, [0; 4]) {
            Ok(s) if (s[2] >> 16) & 0xff != 0 => {
                d.nivel_maximo = (s[2] >> 16) & 0xff;
                d.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
            }
            Ok(_) => diario.anotar("la luz del teclado no se gradúa por niveles"),
            Err(f) => diario.anotar(format!("luz del teclado: {}", f)),
        }
    }
    if let Some(c) = concesion
        && d.wmi.tiene(LLAMADAS)
        && d.descriptor.is_some()
    {
        d.radios_del_equipo(c.as_ref(), &mut diario);
    }
    marcas::controlador(d, diario)
}
