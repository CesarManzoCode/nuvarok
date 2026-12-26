//! Las Surface por el Surface Aggregator (`MSHW0084`), un controlador embebido
//! que habla por puerto serie: baterías y corriente (en las de séptima
//! generación en adelante no salen por el ACPI), perfil de rendimiento,
//! temperaturas, ventilador y la funda en modo tableta. El teclado y el panel
//! táctil que van por el SAM no se atienden. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod sam;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::plataforma::{
    Bateria, Clase, ControladorPlataforma, EstadoCarga, Lectura, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso,
    Tecla, UnidadCarga,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, codigo_de, giro, le16, le32, no_admite, perfiles, sensor, suceso};

use sam::{Destino, Sam};

controlador::modulo! {
    nombre: "ctl-plataforma-surface",
    familia: Plataforma,
    reglas: &[Regla::acpi("MSHW0084")],
    firmware: &[],
    iniciar: iniciar,
}

// Categorías.
const SISTEMA: u8 = 0x01;
const BATERIA: u8 = 0x02;
const TERMICA: u8 = 0x03;
const VENTILADOR: u8 = 0x05;
const FUNDA: u8 = 0x0e;
const EL_SAM: u8 = 0x01;
const EL_TECLADO: u8 = 0x02;

const fn destino(categoria: u8, quien: u8, instancia: u8, orden: u8) -> Destino {
    Destino { categoria, quien, instancia, orden }
}

const VERSION: Destino = destino(SISTEMA, EL_SAM, 0, 0x13);
const PANTALLA_APAGADA: Destino = destino(SISTEMA, EL_SAM, 0, 0x15);
const PANTALLA_ENCENDIDA: Destino = destino(SISTEMA, EL_SAM, 0, 0x16);
const SALIR_DE_D0: Destino = destino(SISTEMA, EL_SAM, 0, 0x33);
const ENTRAR_EN_D0: Destino = destino(SISTEMA, EL_SAM, 0, 0x34);
const PEDIR_SUCESOS: Destino = destino(SISTEMA, EL_SAM, 0, 0x0b);
const DEJAR_SUCESOS: Destino = destino(SISTEMA, EL_SAM, 0, 0x0c);
const CORRIENTE: Destino = destino(BATERIA, EL_SAM, 1, 0x0d);
const LEER_PERFIL: Destino = destino(TERMICA, EL_SAM, 0, 0x02);
const FIJAR_PERFIL: Destino = destino(TERMICA, EL_SAM, 0, 0x03);
const HAY_SENSORES: Destino = destino(TERMICA, EL_SAM, 0, 0x04);
const GIRO: Destino = destino(VENTILADOR, EL_SAM, 1, 0x01);
const PERFIL_DE_VENTILADOR: Destino = destino(VENTILADOR, EL_SAM, 1, 0x0e);
const ESTADO_DE_FUNDA: Destino = destino(FUNDA, EL_SAM, 0, 0x1d);
const CAMBIO_DE_FUNDA: u8 = 0x1d;

/// El perfil, su código térmico y el de su ventilador.
const DE_PERFIL: [(Perfil, u32); 4] = [
    (Perfil::BajoConsumo, 2),
    (Perfil::Equilibrado, 1),
    (Perfil::EquilibradoRendimiento, 3),
    (Perfil::Rendimiento, 4),
];
const fn de_ventilador(termico: u32) -> u8 {
    match termico {
        1 => 2,
        2 => 1,
        otro => otro as u8,
    }
}

/// La funda cuenta como tableta si no está, o está plegada o como libro.
fn como_tableta(estado: u8) -> Option<bool> {
    match estado {
        // Sin funda, plegada como atril, doblada atrás y como libro.
        0x01 | 0x04 | 0x05 | 0x06 => Some(true),
        // Cerrada sobre la pantalla y como portátil.
        0x02 | 0x03 => Some(false),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Clave {
    /// Quién la lleva.
    Bateria(u8),
    Corriente,
    Perfil,
    Temperatura(u8),
    Giro,
    Teclas,
}

struct Surface {
    sam: Sam,
    partes: Partes<Clave>,
    con_ventilador: bool,
    /// Las categorías cuyos sucesos se pidieron.
    escuchadas: Vec<u8>,
}

impl Surface {
    fn entero(&mut self, a: Destino) -> Result<u32, Fallo> {
        let r = self.sam.pedir(a, &[], true)?;
        le32(&r, 0).ok_or_else(|| Fallo::protocolo("respuesta corta del SAM"))
    }

    /// `_STA` de la batería, `_BIX` y `_BST`, como en el ACPI.
    fn bateria(&mut self, quien: u8) -> Result<Bateria, Fallo> {
        let estado = self.entero(destino(BATERIA, quien, 1, 0x01))?;
        if estado & 0x10 == 0 {
            return Ok(Bateria::default());
        }
        let bix = self.sam.pedir(destino(BATERIA, quien, 1, 0x02), &[], true)?;
        let bst = self.sam.pedir(destino(BATERIA, quien, 1, 0x03), &[], true)?;
        if bix.len() < 119 || bst.len() < 16 {
            return Err(Fallo::protocolo("datos de batería cortos"));
        }
        // `_BIX`: un byte de revisión y detrás palabras de 32 bits.
        let palabra = |i: usize| le32(&bix, 1 + 4 * i).filter(|v| *v != u32::MAX);
        let ahora = |i: usize| le32(&bst, 4 * i).filter(|v| *v != u32::MAX);
        let texto = |desde: usize, largo: usize| {
            let t = bix.get(desde..desde + largo).unwrap_or(&[]);
            String::from_utf8_lossy(t.split(|b| *b == 0).next().unwrap_or(&[])).into_owned()
        };
        let bits = ahora(0).unwrap_or(0);
        Ok(Bateria {
            presente: true,
            estado: if bits & 1 != 0 {
                EstadoCarga::Descargando
            } else if bits & 2 != 0 {
                EstadoCarga::Cargando
            } else {
                EstadoCarga::Quieta
            },
            critica: bits & 4 != 0,
            unidad: if palabra(0) == Some(1) { UnidadCarga::MiliAmperioHora } else { UnidadCarga::MiliVatioHora },
            diseno: palabra(1),
            llena: palabra(2),
            restante: ahora(2),
            tasa: ahora(1),
            tension_mv: ahora(3),
            tension_diseno_mv: palabra(4),
            aviso: palabra(5),
            bajo: palabra(6),
            ciclos: palabra(7),
            temperatura_mc: None,
            modelo: texto(61, 21),
            serie: texto(82, 11),
            quimica: texto(93, 5),
            fabricante: texto(98, 21),
        })
    }

    fn escuchar(&mut self, categoria: u8, si: bool) -> Result<(), Fallo> {
        // Categoría, banderas (1: con acuse), número de sus sucesos (el de la
        // categoría, en 16 bits) e instancia.
        let carga = [categoria, 1, categoria, 0, 0];
        let r = self.sam.pedir(if si { PEDIR_SUCESOS } else { DEJAR_SUCESOS }, &carga, true)?;
        match r.first() {
            Some(0) => Ok(()),
            otro => Err(Fallo::protocolo(format!("el SAM contestó {:?} al pedir sus sucesos", otro))),
        }
    }

    /// Avisa de que el equipo está en uso o deja de estarlo.
    fn avisar_energia(&mut self, ordenes: [Destino; 2], diario: &mut Diario) {
        for o in ordenes {
            if let Err(f) = self.sam.pedir(o, &[], true) {
                diario.avisar(format!("aviso de energía {:#04x}: {}", o.orden, f));
            }
        }
    }

    fn contar(&mut self) -> Vec<Suceso> {
        let mut v = Vec::new();
        while let Some(m) = self.sam.sucesos.pop_front() {
            if m.categoria == FUNDA && m.orden == CAMBIO_DE_FUNDA {
                let teclas = self.partes.primera(Clase::Teclas);
                let tableta = m.datos.first().copied().and_then(como_tableta);
                v.extend(teclas.zip(tableta).map(|(p, t)| suceso(p, Novedad::Tecla(Tecla::ModoTableta(t)))));
            } else if m.categoria == BATERIA {
                for i in 0..self.partes.cuantas() {
                    if matches!(self.partes.clave(i), Some(Clave::Bateria(_) | Clave::Corriente)) {
                        v.push(suceso(i, Novedad::Cambio));
                    }
                }
            }
        }
        v
    }
}

impl Equipo for Surface {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "Surface Aggregator por puerto serie\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Bateria(quien) => Lectura::Bateria(self.bateria(quien)?),
            Clave::Corriente => Lectura::Fuente(self.entero(CORRIENTE)? != 0),
            Clave::Perfil => perfiles(&DE_PERFIL, self.entero(LEER_PERFIL)?),
            Clave::Temperatura(i) => {
                let r = self.sam.pedir(destino(TERMICA, EL_SAM, i, 0x01), &[], true)?;
                let d = le16(&r, 0).ok_or_else(|| Fallo::protocolo("temperatura corta"))?;
                // En décimas de kelvin.
                sensor(controlador::familias::plataforma::Magnitud::Temperatura, (i64::from(d) - 2731) * 100)
            }
            Clave::Giro => {
                let r = self.sam.pedir(GIRO, &[], true)?;
                giro(u64::from(le16(&r, 0).ok_or_else(|| Fallo::protocolo("giro corto"))?))
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Perfil, Orden::Perfil(p)) => {
                let codigo = codigo_de(&DE_PERFIL, *p)?;
                self.sam.pedir(FIJAR_PERFIL, &codigo.to_le_bytes(), false)?;
                if self.con_ventilador {
                    self.sam.pedir(PERFIL_DE_VENTILADOR, &[de_ventilador(codigo)], false)?;
                }
                Ok(Respuesta::Hecho)
            }
            _ => Err(no_admite()),
        }
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        if let Err(f) = self.sam.atender() {
            diario.avisar(format!("puerto serie: {}", f));
        }
        self.contar()
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for c in self.escuchadas.clone() {
            if let Err(f) = self.escuchar(c, false) {
                diario.avisar(format!("sucesos {:#04x}: {}", c, f));
            }
        }
        self.avisar_energia([PANTALLA_APAGADA, SALIR_DE_D0], diario);
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.sam.puerto().vaciar()?;
        self.avisar_energia([ENTRAR_EN_D0, PANTALLA_ENCENDIDA], diario);
        for c in self.escuchadas.clone() {
            if let Err(f) = self.escuchar(c, true) {
                diario.avisar(format!("sucesos {:#04x}: {}", c, f));
            }
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let sam = Sam::nuevo(aparato.serie()?);
    let mut s = Surface { sam, partes: Partes::default(), con_ventilador: false, escuchadas: Vec::new() };
    s.sam.puerto().avisar_lectura(&avisos, AVISO)?;
    s.sam.puerto().vaciar()?;
    let version = s.entero(VERSION)?;
    diario.anotar(format!("SAM versión {:#010x}", version));
    s.avisar_energia([ENTRAR_EN_D0, PANTALLA_ENCENDIDA], &mut diario);

    // La principal y, en las Book 3, la de la base.
    for (quien, nombre) in [(EL_SAM, "batería"), (EL_TECLADO, "batería de la base")] {
        match s.entero(destino(BATERIA, quien, 1, 0x01)) {
            Ok(v) if v & 0x0f == 0x0f => {
                s.partes.agregar(Clase::Bateria, nombre, Clave::Bateria(quien));
            }
            Ok(_) => {}
            Err(f) => diario.anotar(format!("{}: {}", nombre, f)),
        }
    }
    if s.partes.primera(Clase::Bateria).is_some() {
        s.partes.agregar(Clase::Fuente, "corriente", Clave::Corriente);
    }
    s.con_ventilador = match s.sam.pedir(GIRO, &[], true) {
        Ok(_) => {
            s.partes.agregar(Clase::Sensor, "ventilador", Clave::Giro);
            true
        }
        Err(f) => {
            diario.anotar(format!("ventilador: {}", f));
            false
        }
    };
    match s.entero(LEER_PERFIL) {
        Ok(_) => {
            s.partes.agregar(Clase::Perfil, "perfil de rendimiento", Clave::Perfil);
        }
        Err(f) => diario.anotar(format!("perfil: {}", f)),
    }
    match s.sam.pedir(HAY_SENSORES, &[], true) {
        Ok(r) => {
            let hay = le16(&r, 0).unwrap_or(0);
            for i in (0..16u8).filter(|i| hay & (1 << i) != 0) {
                s.partes.agregar(Clase::Sensor, format!("temperatura {}", i + 1), Clave::Temperatura(i + 1));
            }
        }
        Err(f) => diario.anotar(format!("temperaturas: {}", f)),
    }
    let funda = s.sam.pedir(ESTADO_DE_FUNDA, &[], true).is_ok_and(|r| r.first().copied().and_then(como_tableta).is_some());
    let mut categorias = Vec::new();
    if funda {
        s.partes.agregar(Clase::Teclas, "funda (modo tableta)", Clave::Teclas);
        categorias.push(FUNDA);
    }
    if s.partes.primera(Clase::Bateria).is_some() {
        categorias.push(BATERIA);
    }
    for c in categorias {
        match s.escuchar(c, true) {
            Ok(()) => s.escuchadas.push(c),
            Err(f) => diario.avisar(format!("sin avisos de {:#04x}: {}", c, f)),
        }
    }
    marcas::controlador(s, diario)
}
