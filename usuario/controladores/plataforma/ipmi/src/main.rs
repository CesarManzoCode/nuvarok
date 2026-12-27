//! IPMI 2.0: el BMC por KCS, SMIC, BT o SSIF. Sensores del SDR, registro de
//! sucesos, ficha FRU, vigilante del BMC y cualquier orden en crudo (con la que
//! van el encendido del chasis y la configuración de red y de serie por red).

#![no_std]
#![no_main]

extern crate alloc;

mod datos;
mod transporte;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::monotonico;
use controlador::buses::concesion::AcpiConcedido;
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, InfoIpmi, Lectura, Novedad, Orden, OrdenVigilante, Parte, Plataforma,
    Respuesta, Sensor, Suceso, Vigilante,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::pci::Registros;
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Con, Contexto, Fallo, Regla};

use datos::SensorIpmi;
use transporte::{Registro, Transporte};

controlador::modulo! {
    nombre: "ctl-plataforma-ipmi",
    familia: Plataforma,
    reglas: &[
        Regla::acpi("IPI0001"),
        Regla::pci_clase(0x0c, 0x07, 0x00),
        Regla::pci_clase(0x0c, 0x07, 0x01),
        Regla::pci_clase(0x0c, 0x07, 0x02),
        Regla::otro("acpi-concedido", "smbios-ipmi"),
        Regla::otro("i2c", "ipmi-ssif"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

// Funciones de red.
const CHASIS: u8 = 0x00;
const SENSOR: u8 = 0x04;
const APLICACION: u8 = 0x06;
const ALMACEN: u8 = 0x0a;

/// Cada cuánto se mira si hay sucesos nuevos.
const VIGILAR_NS: i64 = 30_000_000_000;
const MAX_SENSORES: usize = 256;
const MAX_REGISTROS: usize = 1024;
const MAX_SUCESOS: usize = 32;

struct Ipmi {
    bmc: Transporte,
    secuencia: u8,
    info: InfoIpmi,
    sensores: Vec<SensorIpmi>,
    vigilante: bool,
    armado: bool,
    reinicio_suyo: bool,
    /// Estado del chasis, para describir.
    chasis: Option<u8>,
    ficha: Vec<String>,
    /// Los últimos sucesos.
    sucesos: Vec<String>,
    /// Cuántos registros y cuándo se añadió el último.
    sel: (u16, u32),
    proxima: i64,
    fallos: u8,
    diario: Diario,
}

fn le16(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d.get(i).copied().unwrap_or(0), d.get(i + 1).copied().unwrap_or(0)])
}

impl Ipmi {
    /// Código de terminación y datos.
    fn crudo(&mut self, funcion: u8, orden: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.secuencia = self.secuencia.wrapping_add(1);
        let r = self.bmc.pedir(funcion, orden, datos, self.secuencia);
        self.fallos = if r.is_ok() { 0 } else { self.fallos.saturating_add(1) };
        r
    }

    /// Los datos, o el código de terminación como fallo.
    fn pedir(&mut self, funcion: u8, orden: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut r = self.crudo(funcion, orden, datos)?;
        match r.first() {
            Some(0) => Ok(r.split_off(1)),
            c => Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("el BMC rechazó la orden {:#x}/{:#x} con el código {:#04x}", funcion, orden, c.copied().unwrap_or(0xff)),
            )),
        }
    }

    fn leer_sdr(&mut self) -> Result<(), Fallo> {
        let mut reserva = [0u8; 2];
        let mut registro = 0u16;
        for _ in 0..MAX_REGISTROS {
            if reserva == [0, 0] {
                let r = self.pedir(ALMACEN, 0x22, &[])?;
                reserva = le16(&r, 0).to_le_bytes();
            }
            let id = registro.to_le_bytes();
            let cabecera = self.pedir(ALMACEN, 0x23, &[reserva[0], reserva[1], id[0], id[1], 0, 5])?;
            let siguiente = le16(&cabecera, 0);
            let mut todo: Vec<u8> = cabecera.get(2..).unwrap_or(&[]).to_vec();
            let largo = 5 + usize::from(*todo.get(4).ok_or_else(|| Fallo::protocolo("registro SDR sin cabecera"))?);
            while todo.len() < largo {
                let n = (largo - todo.len()).min(16);
                let r = self.pedir(ALMACEN, 0x23, &[reserva[0], reserva[1], id[0], id[1], todo.len() as u8, n as u8])?;
                let trozo = r.get(2..).filter(|t| !t.is_empty()).ok_or_else(|| Fallo::protocolo("trozo de SDR vacío"))?;
                todo.extend_from_slice(trozo);
            }
            if let Some(s) = SensorIpmi::de_registro(&todo)
                && self.sensores.len() < MAX_SENSORES
            {
                self.sensores.push(s);
            }
            if siguiente == 0xffff {
                return Ok(());
            }
            registro = siguiente;
        }
        Err(Fallo::protocolo("el repositorio de sensores no acaba"))
    }

    fn leer_fru(&mut self) -> Result<(), Fallo> {
        let area = self.pedir(ALMACEN, 0x10, &[0])?;
        let largo = usize::from(le16(&area, 0)).min(2048);
        let mut fru = Vec::with_capacity(largo);
        while fru.len() < largo {
            let d = (fru.len() as u16).to_le_bytes();
            let n = (largo - fru.len()).min(16) as u8;
            let r = self.pedir(ALMACEN, 0x11, &[0, d[0], d[1], n])?;
            let trozo = r.get(1..).filter(|t| !t.is_empty()).ok_or_else(|| Fallo::protocolo("trozo de FRU vacío"))?;
            fru.extend_from_slice(trozo);
        }
        self.ficha = datos::ficha(&fru);
        Ok(())
    }

    /// Si cambió el SEL, relee los últimos sucesos y dice que sí.
    fn mirar_sel(&mut self) -> Result<bool, Fallo> {
        let info = self.pedir(ALMACEN, 0x40, &[])?;
        let cuantos = le16(&info, 1);
        let cuando = u32::from(le16(&info, 5)) | u32::from(le16(&info, 7)) << 16;
        if (cuantos, cuando) == self.sel {
            return Ok(false);
        }
        self.sel = (cuantos, cuando);
        self.sucesos.clear();
        let mut id = 0u16;
        for _ in 0..usize::from(cuantos).min(4096) {
            let i = id.to_le_bytes();
            let r = self.pedir(ALMACEN, 0x43, &[0, 0, i[0], i[1], 0, 0xff])?;
            if let Some(linea) = r.get(2..).and_then(datos::suceso) {
                if self.sucesos.len() >= MAX_SUCESOS {
                    self.sucesos.remove(0);
                }
                self.sucesos.push(linea);
            }
            id = le16(&r, 0);
            if id == 0xffff {
                break;
            }
        }
        Ok(true)
    }

    fn sensor(&mut self, i: usize) -> Result<Sensor, Fallo> {
        let Some(numero) = self.sensores.get(i).map(|s| s.numero) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        let r = self.pedir(SENSOR, 0x2d, &[numero])?;
        let s = &self.sensores[i];
        // Bit 5: sin lectura todavía.
        let vale = r.get(1).is_some_and(|e| e & 0x20 == 0);
        let estado = r.get(2).copied().unwrap_or(0);
        Ok(Sensor {
            magnitud: s.magnitud,
            valor: r.first().filter(|_| vale).map(|&v| s.convertir(v)),
            minimo: s.minimo.map(|v| s.convertir(v)),
            maximo: s.maximo.map(|v| s.convertir(v)),
            critico: s.critico.map(|v| s.convertir(v)),
            // Algún umbral rebasado.
            alarma: vale && estado & 0x3f != 0,
        })
    }

    fn leer_vigilante(&mut self) -> Result<Vigilante, Fallo> {
        let r = self.pedir(APLICACION, 0x25, &[])?;
        Ok(Vigilante {
            // Bit 6 del uso: está contando.
            activo: r.first().is_some_and(|u| u & 0x40 != 0),
            plazo_s: u32::from(le16(&r, 4)) / 10,
            queda_s: Some(u32::from(le16(&r, 6)) / 10),
            minimo_s: 1,
            maximo_s: 6553,
            reinicio_el: self.reinicio_suyo,
        })
    }

    fn ordenar_vigilante(&mut self, orden: OrdenVigilante) -> Result<(), Fallo> {
        match orden {
            OrdenVigilante::Armar(s) => {
                let pasos = (s.clamp(1, 6553) * 10) as u16;
                let p = pasos.to_le_bytes();
                // Uso «sistema operativo», reinicio duro, sin preaviso, y se
                // borra la marca de vencido de ese uso.
                self.pedir(APLICACION, 0x24, &[0x04, 0x01, 0, 0x10, p[0], p[1]])?;
                self.pedir(APLICACION, 0x22, &[])?;
                self.armado = true;
            }
            OrdenVigilante::Latir if self.armado => {
                self.pedir(APLICACION, 0x22, &[])?;
            }
            OrdenVigilante::Latir => return Err(Fallo::nuevo(Causa::Argumento, "el vigilante no está armado")),
            OrdenVigilante::Parar => {
                // Configurarlo de nuevo sin acción lo para.
                self.pedir(APLICACION, 0x24, &[0x04, 0x00, 0, 0x10, 0, 0])?;
                self.armado = false;
            }
        }
        Ok(())
    }

    /// Cuántas partes van antes del primer sensor.
    fn antes(&self) -> usize {
        1 + usize::from(self.vigilante)
    }
}

impl Comun for Ipmi {
    fn describir(&self) -> String {
        let mut t = format!(
            "BMC IPMI {}.{} por {}, fabricante {:#x} producto {:#x}, {} sensores, {} sucesos\n",
            self.info.version >> 4,
            self.info.version & 0xf,
            self.bmc.nombre(),
            self.info.fabricante,
            self.info.producto,
            self.sensores.len(),
            self.sel.0
        );
        if let Some(c) = self.chasis {
            t.push_str(&format!("chasis: {}\n", if c & 1 != 0 { "encendido" } else { "apagado" }));
        }
        for linea in self.ficha.iter().chain(&self.sucesos) {
            t.push_str(linea);
            t.push('\n');
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.fallos >= 5
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.armado
            && let Err(f) = self.pedir(APLICACION, 0x24, &[0x04, 0x00, 0, 0, 0, 0])
        {
            return alloc::vec![format!("el vigilante del BMC sigue contando: {}", f)];
        }
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.fallos = 0;
        self.pedir(APLICACION, 0x01, &[])?;
        let mut notas = Vec::new();
        if self.armado {
            notas.push(String::from("el vigilante del BMC quedó parado al suspender: hay que armarlo otra vez"));
            self.armado = false;
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl ControladorPlataforma for Ipmi {
    fn partes(&self) -> Vec<Parte> {
        let parte = |id: usize, clase, nombre: &str| Parte { id: id as IdParte, clase, nombre: String::from(nombre), ruta: String::new() };
        let mut v = alloc::vec![parte(0, Clase::Ipmi, "BMC")];
        if self.vigilante {
            v.push(parte(1, Clase::Vigilante, "vigilante del BMC"));
        }
        for (i, s) in self.sensores.iter().enumerate() {
            v.push(parte(self.antes() + i, Clase::Sensor, &s.nombre));
        }
        v
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let i = usize::from(parte);
        if i == 0 {
            return Ok(Lectura::Ipmi(self.info.clone()));
        }
        if self.vigilante && i == 1 {
            return Ok(Lectura::Vigilante(self.leer_vigilante()?));
        }
        let n = i.checked_sub(self.antes()).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa parte no existe"))?;
        Ok(Lectura::Sensor(self.sensor(n)?))
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        match orden {
            Orden::Ipmi { funcion, orden, datos } if parte == 0 => Ok(Respuesta::Bytes(self.crudo(funcion, orden, &datos)?)),
            Orden::Vigilante(o) if self.vigilante && parte == 1 => {
                self.ordenar_vigilante(o)?;
                Ok(Respuesta::Hecho)
            }
            _ => Err(Fallo::no_soportado("esa orden en esa parte del BMC")),
        }
    }

    fn proximo_plazo(&self) -> i64 {
        self.proxima
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        self.proxima = monotonico().saturating_add(VIGILAR_NS);
        match self.mirar_sel() {
            Ok(true) => {
                if let Some(u) = self.sucesos.last() {
                    self.diario.avisar(u.clone());
                }
                alloc::vec![Suceso { parte: 0, que: Novedad::Cambio }]
            }
            Ok(false) => Vec::new(),
            Err(f) => {
                // Sin SEL no hay más que preguntar.
                self.proxima = i64::MAX;
                alloc::vec![Suceso { parte: 0, que: Novedad::Fallo(format!("registro de sucesos: {}", f)) }]
            }
        }
    }
}

// --- Cómo se llega al BMC --------------------------------------------------------------------------

/// Los registros que da el ACPI: puertos o memoria, en uno o varios recursos.
fn registros_acpi(acpi: &dyn AparatoAcpi) -> Result<Registro, Fallo> {
    let mut puertos = Vec::new();
    let (mut n_puertos, mut n_memoria) = (0, 0);
    let mut memorias = Vec::new();
    for r in acpi.recursos()? {
        match r {
            Recurso::Puertos { largo, .. } => {
                puertos.push((largo, acpi.puertos(n_puertos)?));
                n_puertos += 1;
            }
            Recurso::Memoria { base, .. } => {
                memorias.push((base, n_memoria));
                n_memoria += 1;
            }
            _ => {}
        }
    }
    if let Some(&(base, n)) = memorias.first() {
        // Entre registros: lo que separe los dos recursos, o 1.
        let paso = memorias.get(1).map_or(1, |m| m.0.saturating_sub(base).clamp(1, 16)) as usize;
        return Ok(Registro::Memoria(acpi.registros(n)?, paso));
    }
    if puertos.is_empty() {
        return Err(Fallo::protocolo("el BMC no declara puertos ni memoria"));
    }
    let uno = puertos.len() == 1;
    let juegos = puertos
        .into_iter()
        .map(|(largo, p)| {
            // Un solo recurso lleva todos los registros seguidos; si son varios,
            // cada uno es un registro.
            let sitios = if uno { (0..u16::from(largo).min(3)).collect() } else { alloc::vec![0] };
            (p, sitios)
        })
        .collect();
    Ok(Registro::Puertos(juegos))
}

fn registros_pci(aparato: &Aparato) -> Result<Registro, Fallo> {
    let (memoria, tamano) = aparato.bar(0).con("AparatoBar(0) del BMC")?;
    if let Some(m) = memoria {
        return Ok(Registro::Memoria(Registros::de(m, tamano as usize)?, 1));
    }
    let base = (aparato.config_leer(0x10, 4).con("al leer el BAR 0")? & !3) as u16;
    let largo = tamano.min(16) as u16;
    let guarda = aparato.duplicar_igual().con("ManijaDuplicar del aparato")?;
    // SEGURIDAD: AparatoBar dejó sus puertos habilitados mientras exista.
    let puertos = Box::new(unsafe { Puertos::habilitados(base, largo, Box::new(guarda)) });
    Ok(Registro::Puertos(alloc::vec![(puertos, (0..largo).collect())]))
}

/// El que solo declara SMBIOS: la interfaz, la dirección y la separación van en
/// la identidad que pone quien lo publica.
fn de_smbios(conexion: Box<dyn core::any::Any + Send>, textos: &[String]) -> Result<Transporte, Fallo> {
    let concedido = conexion.downcast::<AcpiConcedido>().map_err(|_| Fallo::nuevo(Causa::Argumento, "falta el aparato concedido"))?;
    let valor = |clave: &str| {
        textos.iter().find_map(|t| {
            let t = t.strip_prefix("acpi-concedido/")?.strip_prefix(clave)?.strip_prefix('=')?;
            match t.strip_prefix("0x") {
                Some(h) => u64::from_str_radix(h, 16).ok(),
                None => t.parse().ok(),
            }
        })
    };
    let falta = || Fallo::nuevo(Causa::Argumento, "el BMC de SMBIOS llegó sin sus datos");
    let (interfaz, base) = (valor("interfaz").ok_or_else(falta)?, valor("base").ok_or_else(falta)?);
    let paso = valor("paso").filter(|p| (1..=16).contains(p)).ok_or_else(falta)? as u16;
    let cuantos = if interfaz == 1 { 2u16 } else { 3 };
    let registros = if textos.iter().any(|t| t == "acpi-concedido/puertos") {
        let ancho = (cuantos - 1) * paso + 1;
        let puertos = concedido.concesion.puertos(u16::try_from(base).map_err(|_| falta())?, ancho)?;
        Registro::Puertos(alloc::vec![(puertos, (0..cuantos).map(|i| i * paso).collect())])
    } else {
        let pagina = concedido.concesion.memoria(base & !0xfff, 0x1000)?;
        let largo = usize::from((cuantos - 1) * paso + 1);
        Registro::Memoria(Registros::desde(pagina, (base & 0xfff) as usize, largo)?, usize::from(paso))
    };
    match interfaz {
        1 => Ok(Transporte::Kcs(registros)),
        2 => Ok(Transporte::Smic(registros)),
        3 => Ok(Transporte::Bt(registros)),
        t => Err(Fallo::no_soportado(&format!("la interfaz de IPMI de tipo {} de SMBIOS", t))),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, identidad, diario, .. } = contexto;
    let bmc = match aparato {
        AparatoModulo::Otro { conexion, .. } => de_smbios(conexion, &identidad.textos)?,
        AparatoModulo::I2c(bus) => Transporte::Ssif(bus),
        AparatoModulo::Acpi(acpi) => {
            let Valor::Entero(tipo) = acpi.evaluar("_IFT", &[]).map_err(|f| f.en("_IFT"))? else {
                return Err(Fallo::protocolo("_IFT no da un número"));
            };
            match tipo {
                1 => Transporte::Kcs(registros_acpi(acpi.as_ref())?),
                2 => Transporte::Smic(registros_acpi(acpi.as_ref())?),
                3 => Transporte::Bt(registros_acpi(acpi.as_ref())?),
                t => return Err(Fallo::no_soportado(&format!("la interfaz de IPMI de tipo {} por el ACPI", t))),
            }
        }
        AparatoModulo::Pci(pci) => {
            let r = registros_pci(&pci)?;
            // La interfaz de programación de la clase 0C07h dice cuál es.
            match pci.config_leer(0x09, 1).con("al leer la clase")? {
                0x00 => Transporte::Smic(r),
                0x02 => Transporte::Bt(r),
                _ => Transporte::Kcs(r),
            }
        }
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("un BMC no llega por {}", otro.bus()))),
    };
    let mut ipmi = Ipmi {
        bmc,
        secuencia: 0,
        info: InfoIpmi { version: 0, fabricante: 0, producto: 0 },
        sensores: Vec::new(),
        vigilante: false,
        armado: false,
        reinicio_suyo: false,
        chasis: None,
        ficha: Vec::new(),
        sucesos: Vec::new(),
        sel: (0, 0),
        proxima: monotonico().saturating_add(VIGILAR_NS),
        fallos: 0,
        diario,
    };
    let id = ipmi.pedir(APLICACION, 0x01, &[]).map_err(|f| f.en("Get Device ID"))?;
    if id.len() < 11 {
        return Err(Fallo::protocolo(format!("Get Device ID devolvió {} bytes", id.len())));
    }
    // La versión viene con las cifras cambiadas: 0x02 es 2.0.
    ipmi.info = InfoIpmi {
        version: id[4].rotate_left(4),
        fabricante: u32::from_le_bytes([id[6], id[7], id[8], 0]),
        producto: le16(&id, 9),
    };
    // Lo que falle aquí se apunta y lo demás sigue.
    if let Err(f) = ipmi.leer_sdr() {
        ipmi.diario.avisar(format!("repositorio de sensores incompleto: {}", f));
    }
    if let Err(f) = ipmi.leer_fru() {
        ipmi.diario.avisar(format!("sin ficha FRU: {}", f));
    }
    if let Err(f) = ipmi.mirar_sel() {
        ipmi.diario.avisar(format!("sin registro de sucesos: {}", f));
        ipmi.proxima = i64::MAX;
    }
    match ipmi.leer_vigilante() {
        Ok(_) => ipmi.vigilante = true,
        Err(f) => ipmi.diario.avisar(format!("sin vigilante: {}", f)),
    }
    ipmi.chasis = ipmi.pedir(CHASIS, 0x01, &[]).ok().and_then(|r| r.first().copied());
    Ok(Box::new(ipmi))
}
