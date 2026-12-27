//! Las ThinkPad (e IBM) por el aparato `HKEY` del ACPI: teclas especiales,
//! tapa, modo tableta, luz del teclado, umbrales de carga, perfiles (`DYTC`) y
//! las luces de silencio por métodos del firmware; temperaturas y ventiladores por
//! el controlador embebido. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod ec;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, EstadoZona, Lectura, LimiteCarga, Luces, Novedad, Orden, Perfil, Plataforma, Rescate, Respuesta, Suceso,
    Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, codigo_de, fuera, metodo, niveles, no_admite, perfiles, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-lenovo-thinkpad",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", "LEN0268"), Regla::otro("acpi-concedido", "LEN0068"), Regla::otro("acpi-concedido", "IBM0068")],
    firmware: &[],
    iniciar: iniciar,
}

/// El `Notify` que dice que hay sucesos en la cola de `MHKP`.
const HAY_SUCESOS: u32 = 0x80;
/// Sucesos que se sacan de una vez como mucho.
const MAXIMO_SUCESOS: usize = 32;
/// Las teclas que el firmware atiende mejor solo (luz del teclado y volumen):
/// no se piden.
const RESERVADAS: u32 = (1 << 17) | (1 << 20) | (1 << 21) | (1 << 22);
/// En las respuestas de batería, el bit de error.
const ERROR_BATERIA: u64 = 1 << 31;

// `DYTC`, el control de potencia y calor.
const DYTC_CONSULTAR: u64 = 0;
const DYTC_ACTUAL: u64 = 2;
const DYTC_CAPACIDADES: u64 = 3;
const DYTC_REPONER: u64 = 0x1ff;
const DYTC_MMC: u64 = 11;
const DYTC_REGAZO: u64 = 1;
const DYTC_PSC: u64 = 13;
const MMC_EQUILIBRADO: u64 = 0xf;

/// La orden de `DYTC` que fija un modo de una función.
const fn dytc_fijar(funcion: u64, modo: u64, encender: bool) -> u64 {
    1 | (funcion << 12) | (modo << 16) | ((encender as u64) << 20)
}

const RADIOS: [(&str, &str, &str); 2] = [("GBDC", "SBDC", "bluetooth"), ("GWAN", "SWAN", "red móvil")];
const RADIO_HAY: u64 = 0x01;
const RADIO_ENCENDIDA: u64 = 0x02;
const RADIO_AL_DESPERTAR: u64 = 0x04;

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Tapa,
    LuzTeclado,
    /// La batería 1 o 2.
    Limite(u64),
    Perfil,
    /// Una radio: sus métodos de preguntar y de fijar.
    Radio(&'static str, &'static str),
    /// Un sensor de temperatura del controlador embebido.
    Temperatura(u8),
    /// El ventilador 0 o 1.
    Ventilador(u8),
    /// Luz de silencio: su método y el valor con que enciende.
    Luz(&'static str, u64),
}

struct ThinkPad {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
    /// La función de `DYTC` que tiene (MMC o PSC) y sus códigos de perfil.
    perfiles: Option<(u64, [(Perfil, u32); 3])>,
    perfil: Perfil,
    luces: Vec<(&'static str, bool)>,
    /// Ventiladores y temperaturas, por el controlador embebido.
    ec: Option<ec::Ec>,
    /// La última tapa que se avisó.
    abierta: bool,
    /// Se pregunta el modo tableta con `GMMS`; si no, con `MHKG`.
    con_gmms: Option<bool>,
}

impl ThinkPad {
    fn llamar(&self, nombre: &str, argumentos: &[u64]) -> Result<u64, Fallo> {
        metodo(self.acpi.as_ref(), nombre, argumentos)
    }

    /// Pide al firmware que mande todas las teclas menos las reservadas.
    fn activar_teclas(&self, diario: &mut Diario) -> Result<(), Fallo> {
        let version = self.llamar("MHKV", &[])?;
        let todas = match version >> 8 {
            1 => self.llamar("MHKA", &[])?,
            2 => self.llamar("MHKA", &[1])?,
            _ => return Err(Fallo::no_soportado(&format!("la interfaz HKEY versión {:#x}", version))),
        } as u32;
        for i in 0..32u32 {
            let bit = 1u32 << i;
            if todas & bit == 0 {
                continue;
            }
            let si = u64::from(RESERVADAS & bit == 0);
            if let Err(f) = self.acpi.evaluar("MHKM", &[entero(u64::from(i) + 1), entero(si)]) {
                diario.avisar(format!("tecla {}: {}", i, f));
                break;
            }
        }
        self.acpi.evaluar("MHKC", &[entero(1)])?;
        Ok(())
    }

    fn tableta(&self) -> Result<bool, Fallo> {
        match self.con_gmms {
            Some(true) => {
                let v = self.llamar("GMMS", &[0])?;
                let (tipo, modo) = ((v >> 16) & 0xffff, v & 0xffff);
                // Tableta, atril o tienda. En el tipo 3 solo hay portátil y plana.
                Ok(tipo != 3 && (3..=5).contains(&modo))
            }
            Some(false) => Ok(self.llamar("MHKG", &[])? & (1 << 3) != 0),
            None => Err(no_admite()),
        }
    }

    fn nivel(&self) -> Result<u32, Fallo> {
        let v = self.llamar("MLCG", &[0])? & 3;
        // El 3 es el modo automático, que no es un nivel.
        Ok(if v == 3 { 0 } else { v as u32 })
    }

    /// El umbral de inicio o de fin de una batería, si lo tiene.
    fn umbral(&self, nombre: &str, bateria: u64) -> Result<u8, Fallo> {
        let v = self.llamar(nombre, &[bateria])?;
        if v & ERROR_BATERIA != 0 || v & (1 << 8) == 0 {
            return Err(Fallo::no_soportado(&format!("{} de la batería {} (contestó {:#x})", nombre, bateria, v)));
        }
        Ok((v & 0xff).min(100) as u8)
    }

    fn fijar_umbral(&self, nombre: &str, bateria: u64, valor: u8) -> Result<(), Fallo> {
        let v = self.llamar(nombre, &[u64::from(valor) | (bateria << 8)])?;
        if v & ERROR_BATERIA != 0 {
            return Err(Fallo::protocolo(format!("{} rechazó {} en la batería {} (contestó {:#x})", nombre, valor, bateria, v)));
        }
        Ok(())
    }

    fn limite(&self, bateria: u64) -> Result<LimiteCarga, Fallo> {
        let fin = match self.umbral("BCSG", bateria)? {
            0 => 100,
            n => n,
        };
        Ok(LimiteCarga { inicio: self.umbral("BCTG", bateria).ok(), fin: Some(fin), finales: Vec::new() })
    }

    fn fijar_limite(&self, bateria: u64, inicio: Option<u8>, fin: Option<u8>) -> Result<(), Fallo> {
        let ahora = self.limite(bateria)?;
        let nuevo_fin = fin.or(ahora.fin).unwrap_or(100);
        let nuevo_inicio = inicio.or(ahora.inicio);
        if nuevo_fin == 0 || nuevo_fin > 100 || nuevo_inicio.is_some_and(|i| i >= nuevo_fin) {
            return Err(fuera("límite de carga (el inicio tiene que quedar bajo el fin)"));
        }
        // 0 es «sin límite».
        let escrito = if nuevo_fin == 100 { 0 } else { nuevo_fin };
        // El que baja va antes, para que en ningún momento se crucen.
        let primero_fin = ahora.fin.is_some_and(|f| nuevo_fin >= f);
        if primero_fin {
            self.fijar_umbral("BCSS", bateria, escrito)?;
        }
        if let Some(i) = inicio {
            self.fijar_umbral("BCCS", bateria, i)?;
        }
        if !primero_fin {
            self.fijar_umbral("BCSS", bateria, escrito)?;
        }
        Ok(())
    }

    fn dytc(&self, orden: u64) -> Result<u64, Fallo> {
        let r = self.llamar("DYTC", &[orden])?;
        if r & 0xf != 1 {
            return Err(Fallo::protocolo(format!("DYTC({:#x}) contestó {:#x}", orden, r)));
        }
        Ok(r)
    }

    /// Con el modo de regazo puesto hay que quitarlo antes y devolverlo después.
    fn dytc_sin_regazo(&self, orden: u64) -> Result<u64, Fallo> {
        let regazo = (self.dytc(DYTC_ACTUAL)? >> 8) & 0xf == DYTC_REGAZO;
        if regazo {
            self.dytc(dytc_fijar(DYTC_REGAZO, MMC_EQUILIBRADO, false))?;
        }
        let r = self.dytc(orden);
        if regazo {
            self.dytc(dytc_fijar(DYTC_REGAZO, MMC_EQUILIBRADO, true))?;
        }
        r
    }

    fn buscar_dytc(&self) -> Result<(u64, [(Perfil, u32); 3]), Fallo> {
        let consulta = self.llamar("DYTC", &[DYTC_CONSULTAR])?;
        let version = (consulta >> 28) & 0xf;
        if consulta & (1 << 8) == 0 || version < 5 {
            return Err(Fallo::no_soportado(&format!("DYTC versión {} ({:#x})", version, consulta)));
        }
        let capacidades = self.llamar("DYTC", &[DYTC_CAPACIDADES])?;
        let tabla = |bajo, medio, alto| [(Perfil::BajoConsumo, bajo), (Perfil::Equilibrado, medio), (Perfil::Rendimiento, alto)];
        if capacidades & (1 << 27) != 0 {
            Ok((DYTC_MMC, tabla(3, MMC_EQUILIBRADO as u32, 2)))
        } else if capacidades & (1 << 29) != 0 {
            Ok((DYTC_PSC, if version >= 9 { tabla(1, 3, 4) } else { tabla(3, 5, 7) }))
        } else {
            Err(Fallo::no_soportado(&format!("DYTC sin MMC ni PSC (capacidades {:#x})", capacidades)))
        }
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        let Some((funcion, tabla)) = self.perfiles else { return Err(no_admite()) };
        let codigo = u64::from(codigo_de(&tabla, perfil)?);
        if funcion == DYTC_MMC {
            // Al equilibrado se vuelve reponiendo.
            let orden = if perfil == Perfil::Equilibrado { DYTC_REPONER } else { dytc_fijar(DYTC_MMC, codigo, true) };
            self.dytc_sin_regazo(orden)?;
        } else {
            self.dytc(dytc_fijar(DYTC_PSC, codigo, true))?;
        }
        self.perfil = perfil;
        Ok(())
    }

    fn suceso_de(&mut self, codigo: u32, diario: &mut Diario) -> Vec<Suceso> {
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let de = |clase| self.partes.primera(clase);
        let que = match codigo {
            0x1004 => Novedad::Tecla(Tecla::Suspender),
            0x1005 | 0x7000 | 0x1314 => Novedad::Tecla(Tecla::ModoAvion),
            0x1006 | 0x131b => Novedad::Tecla(Tecla::Camara),
            0x1007 => Novedad::Tecla(Tecla::CambiarPantalla),
            0x1010 => Novedad::SubirBrillo,
            0x1011 => Novedad::BajarBrillo,
            0x1012 => {
                return match de(Clase::LuzTeclado) {
                    Some(p) => alloc::vec![suceso(p, Novedad::Cambio), suceso(teclas, Novedad::Tecla(Tecla::LuzTeclado))],
                    None => alloc::vec![suceso(teclas, Novedad::Tecla(Tecla::LuzTeclado))],
                };
            }
            0x1015 => Novedad::Tecla(Tecla::SubirVolumen),
            0x1016 => Novedad::Tecla(Tecla::BajarVolumen),
            0x1017 => Novedad::Tecla(Tecla::Silencio),
            0x101b => Novedad::Tecla(Tecla::SilencioMicrofono),
            0x101d => Novedad::Tecla(Tecla::Ajustes),
            0x101e => Novedad::Tecla(Tecla::Buscar),
            0x131f | 0x1401 => {
                if let Some((_, tabla)) = self.perfiles {
                    let en = tabla.iter().position(|p| p.0 == self.perfil).map_or(0, |i| (i + 1) % tabla.len());
                    if let Some(p) = tabla.get(en)
                        && let Err(f) = self.fijar_perfil(p.0)
                    {
                        diario.avisar(format!("no se pudo cambiar de perfil: {}", f));
                    }
                }
                let mut v = alloc::vec![suceso(teclas, Novedad::Tecla(Tecla::Perfil))];
                v.extend(self.partes.primera(Clase::Perfil).map(|p| suceso(p, Novedad::Cambio)));
                return v;
            }
            0x5001 | 0x5002 => {
                self.abierta = codigo == 0x5002;
                let abierta = self.abierta;
                return de(Clase::Tapa).map(|p| suceso(p, Novedad::Tapa { abierta })).into_iter().collect();
            }
            0x5009 => Novedad::Tecla(Tecla::ModoTableta(true)),
            0x500a => Novedad::Tecla(Tecla::ModoTableta(false)),
            0x60c0 => match self.tableta() {
                Ok(si) => Novedad::Tecla(Tecla::ModoTableta(si)),
                Err(f) => {
                    diario.avisar(format!("modo tableta: {}", f));
                    return Vec::new();
                }
            },
            0x6013 => return de(Clase::LimiteCarga).map(|p| suceso(p, Novedad::Cambio)).into_iter().collect(),
            0x6011 | 0x6012 => Novedad::Fallo(format!("la batería está demasiado caliente (suceso {:#06x})", codigo)),
            0x6021 | 0x6022 => Novedad::Fallo(format!("un sensor está demasiado caliente (suceso {:#06x})", codigo)),
            // Despertares, bahías, bases, lápiz, palma, tablas térmicas y cargador.
            0x2000..=0x4fff | 0x500b | 0x500c | 0x5010 | 0x6000 | 0x6005 | 0x6030 | 0x6032 | 0x6040 | 0x6060 | 0x60b0 | 0x60b1 | 0x60f0 => {
                return Vec::new();
            }
            otro => Novedad::Tecla(Tecla::Otra(otro)),
        };
        alloc::vec![suceso(teclas, que)]
    }
}

fn entero(n: u64) -> controlador::buses::acpi::Valor {
    controlador::buses::acpi::Valor::Entero(n)
}

impl Drop for ThinkPad {
    fn drop(&mut self) {
        // Las teclas vuelven a ser del firmware.
        let _ = self.acpi.evaluar("MHKC", &[entero(0)]);
    }
}

impl ThinkPad {
    fn ec(&self) -> Result<&ec::Ec, Fallo> {
        self.ec.as_ref().ok_or_else(|| Fallo::no_soportado("el controlador embebido de este equipo"))
    }

    fn ec_mut(&mut self) -> Result<&mut ec::Ec, Fallo> {
        self.ec.as_mut().ok_or_else(|| Fallo::no_soportado("el controlador embebido de este equipo"))
    }
}

impl Equipo for ThinkPad {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let mut t = format!("ThinkPad por {}\n", self.acpi.ruta());
        if let Ok(v) = self.llamar("MHKV", &[]) {
            t.push_str(&format!("interfaz HKEY {:#x}\n", v));
        }
        if self.acpi.tiene("WLSW")
            && let Ok(v) = self.llamar("WLSW", &[])
        {
            t.push_str(&format!("interruptor de radios: {}\n", if v != 0 { "encendidas" } else { "apagadas" }));
        }
        if let Ok(si) = self.tableta() {
            t.push_str(&format!("modo tableta: {}\n", if si { "sí" } else { "no" }));
        }
        t
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Tapa => Lectura::Tapa(self.abierta),
            Clave::Radio(preguntar, _) => Lectura::Interruptor(self.llamar(preguntar, &[])? & RADIO_ENCENDIDA != 0),
            Clave::Temperatura(i) => self.ec()?.temperatura(i)?,
            Clave::Ventilador(i) => self.ec()?.ventilador(i)?,
            Clave::LuzTeclado => niveles(self.nivel()?, 2),
            Clave::Limite(b) => Lectura::LimiteCarga(self.limite(b)?),
            Clave::Perfil => {
                let Some((_, tabla)) = self.perfiles else { return Err(no_admite()) };
                perfiles(&tabla, codigo_de(&tabla, self.perfil)?)
            }
            Clave::Luz(nombre, _) => {
                let si = self.luces.iter().any(|l| l.0 == nombre && l.1);
                Lectura::Luces(Luces {
                    zonas: alloc::vec![String::from("luz")],
                    efectos: alloc::vec![String::from("apagada"), String::from("encendida")],
                    estado: alloc::vec![EstadoZona { efecto: u8::from(si), ..EstadoZona::default() }],
                })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Radio(_, fijar), Orden::Interruptor(si)) => {
                // Con la bandera de volver como estaba al despertar.
                let v = if *si { RADIO_ENCENDIDA | RADIO_AL_DESPERTAR } else { 0 };
                self.acpi.evaluar(fijar, &[entero(v)]).map(drop)?;
                Ok(Respuesta::Hecho)
            }
            (Clave::Ventilador(_), Orden::Ventilador(mando)) => {
                self.ec_mut()?.mandar(*mando)?;
                Ok(Respuesta::Hecho)
            }
            (Clave::LuzTeclado, Orden::Brillo(n)) if *n <= 2 => {
                self.llamar("MLCS", &[u64::from(*n)])?;
            }
            (Clave::LuzTeclado, Orden::Brillo(_)) => return Err(fuera("nivel de la luz del teclado")),
            (Clave::Limite(b), Orden::LimiteCarga { inicio, fin }) => self.fijar_limite(b, *inicio, *fin)?,
            (Clave::Perfil, Orden::Perfil(p)) => self.fijar_perfil(*p)?,
            (Clave::Luz(nombre, encendida), Orden::Luces(o)) => {
                let si = o.estado.efecto != 0;
                self.llamar(nombre, &[if si { encendida } else { 0 }])?;
                self.luces.retain(|l| l.0 != nombre);
                self.luces.push((nombre, si));
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO || marcas::aviso(paquete) != HAY_SUCESOS {
            return Vec::new();
        }
        let mut v = Vec::new();
        for _ in 0..MAXIMO_SUCESOS {
            match self.llamar("MHKP", &[]) {
                Ok(0) => break,
                Ok(c) => v.extend(self.suceso_de(c as u32, diario)),
                Err(f) => {
                    diario.avisar(format!("no se pudo sacar un suceso: {}", f));
                    break;
                }
            }
        }
        v
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.activar_teclas(diario)
    }

    fn rescate(&self) -> Vec<Rescate> {
        self.ec.as_ref().map_or_else(Vec::new, ec::Ec::rescate)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let concedido = marcas::concedido(aparato)?;
    let mut t = ThinkPad {
        acpi: concedido.aparato,
        ec: None,
        partes: Partes::default(),
        perfiles: None,
        perfil: Perfil::Equilibrado,
        luces: Vec::new(),
        abierta: true,
        con_gmms: None,
    };
    match t.acpi.avisar_notificaciones(&avisos, AVISO).and_then(|()| t.activar_teclas(&mut diario)) {
        Ok(()) => {
            t.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
            // La tapa solo se sabe cuando cambia: se la da por abierta al arrancar.
            t.partes.agregar(Clase::Tapa, "tapa", Clave::Tapa);
        }
        Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
    }
    t.con_gmms = if t.acpi.tiene("GMMS") {
        Some(true)
    } else if t.acpi.tiene("MHKG") {
        Some(false)
    } else {
        None
    };
    if t.acpi.tiene("MLCG") && t.llamar("MLCG", &[0]).is_ok_and(|v| v & (1 << 9) != 0) {
        t.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
    }
    for (bateria, nombre) in [(1, "límite de carga de la batería 1"), (2, "límite de carga de la batería 2")] {
        if t.acpi.tiene("BCSG") && t.limite(bateria).is_ok() {
            t.partes.agregar(Clase::LimiteCarga, nombre, Clave::Limite(bateria));
        }
    }
    if t.acpi.tiene("DYTC") {
        match t.buscar_dytc() {
            Ok(p) => {
                t.perfiles = Some(p);
                // Se parte del equilibrado, para saber cuál está puesto.
                if let Err(f) = t.fijar_perfil(Perfil::Equilibrado) {
                    diario.avisar(format!("no se pudo fijar el perfil equilibrado: {}", f));
                }
                t.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
            }
            Err(f) => diario.anotar(format!("sin perfiles: {}", f)),
        }
    }
    for (metodo, encendida, nombre) in [("SSMS", 1, "luz de silencio"), ("MMTS", 2, "luz del micrófono")] {
        if t.acpi.tiene(metodo) {
            t.partes.agregar(Clase::Luces, nombre, Clave::Luz(metodo, encendida));
        }
    }
    match ec::Ec::nuevo(concedido.concesion.as_ref()) {
        Ok(e) => {
            for i in e.sensores() {
                t.partes.agregar(Clase::Sensor, format!("temperatura {}", i + 1), Clave::Temperatura(i));
            }
            for i in 0..e.ventiladores() {
                let clase = if e.manda() { Clase::Ventilador } else { Clase::Sensor };
                t.partes.agregar(clase, format!("ventilador {}", i + 1), Clave::Ventilador(i));
            }
            t.ec = Some(e);
        }
        Err(f) => diario.anotar(format!("sin ventiladores ni temperaturas: {}", f)),
    }
    for (preguntar, fijar, nombre) in RADIOS {
        if t.acpi.tiene(preguntar) && t.llamar(preguntar, &[]).is_ok_and(|v| v & RADIO_HAY != 0) {
            t.partes.agregar(Clase::Interruptor, nombre, Clave::Radio(preguntar, fijar));
        }
    }
    marcas::controlador(t, diario)
}
