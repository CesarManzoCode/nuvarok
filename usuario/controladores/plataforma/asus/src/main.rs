//! Las portátiles ASUS (también ROG y TUF) por su WMI. El firmware tiene una
//! sola puerta, el bloque de gestión: `DSTS` (o `DCTS`) pregunta por una función
//! por su número y `DEVS` la fija. Cada función se ofrece solo si el equipo dice
//! tenerla (bit de presencia). Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, EstadoZona, Lectura, LimiteCarga, Luces, Magnitud, Novedad, Orden, OrdenLuces, Perfil, Plataforma, Respuesta,
    Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, codigo_de, fuera, giro, niveles, no_admite, palabras, perfiles, sensor, suceso};
use wmi::Wmi;

const GESTION: &str = "97845ED0-4E6D-11DE-8A39-0800200C9A66";
const SUCESOS: &str = "0B3CBB35-E3C2-45ED-91C2-4C5A6D195D1C";

controlador::modulo! {
    nombre: "ctl-plataforma-asus",
    familia: Plataforma,
    reglas: &[Regla::otro("wmi", GESTION), Regla::otro("wmi", SUCESOS)],
    firmware: &[],
    iniciar: iniciar,
}

// Métodos: las cuatro letras de su nombre.
const INIT: u32 = 0x5449_4e49;
const DSTS: u32 = 0x5354_5344;
const DCTS: u32 = 0x5354_4344;
const DEVS: u32 = 0x5356_4544;
const SIN_METODO: u32 = 0xffff_fffe;

// Bits de lo que contesta `DSTS`.
const ENCENDIDO: u32 = 1;
const PRESENTE: u32 = 0x0001_0000;

// Funciones.
const LUZ_TECLADO: u32 = 0x0005_0021;
const BARRA_DE_LUZ: u32 = 0x0005_0025;
const LUZ_MICROFONO: u32 = 0x0004_0017;
const SOBREMARCHA: u32 = 0x0005_0019;
const CAMARA: u32 = 0x0006_0013;
const GRAFICA_MUX: u32 = 0x0009_0016;
const GRAFICA_MUX_VIVO: u32 = 0x0009_0026;
const GRAFICA_APAGADA: u32 = 0x0009_0020;
const GRAFICA_EXTERNA: u32 = 0x0009_0019;
const MODO_VENTILADOR: u32 = 0x0011_0018;
const POLITICA_TERMICA: u32 = 0x0012_0075;
const POLITICA_TERMICA_VIVO: u32 = 0x0011_0019;
const TEMPERATURA: u32 = 0x0011_0011;
const GIRO_CPU: u32 = 0x0011_0013;
const GIRO_GPU: u32 = 0x0011_0014;
const GIRO_MEDIO: u32 = 0x0011_0031;
const LIMITE_CARGA: u32 = 0x0012_0057;
const FIJAR_FN: u32 = 0x0010_0023;
const RGB: u32 = 0x0010_0056;
const RGB_2: u32 = 0x0010_005a;
const GIRADA: u32 = 0x0006_0062;
const GIRADA_ROG: u32 = 0x0006_0077;
const BASE_TECLADO: u32 = 0x0012_0063;

/// Lo que se enciende y se apaga, si el equipo dice tenerlo.
const CONMUTADORES: [(u32, &str); 6] = [
    (SOBREMARCHA, "sobremarcha del panel"),
    (CAMARA, "cámara"),
    (GRAFICA_MUX, "gráfica híbrida (rige al reiniciar)"),
    (GRAFICA_MUX_VIVO, "gráfica híbrida (rige al reiniciar)"),
    (GRAFICA_APAGADA, "gráfica dedicada apagada"),
    (GRAFICA_EXTERNA, "gráfica externa"),
];

const NIVEL_MAXIMO: u32 = 3;
/// Efectos del teclado RGB y su número en el firmware.
const EFECTOS: [(&str, u8); 4] = [("fijo", 0), ("respiración", 1), ("ciclo de colores", 2), ("pulso", 10)];
/// Velocidades del efecto: lenta, media y rápida.
const VELOCIDADES: [u8; 3] = [0xe1, 0xeb, 0xf5];

/// Los perfiles de la política térmica (la misma en los dos, con otros códigos)
/// y los del modo de ventilador.
const DE_POLITICA: [(Perfil, u32); 3] = [(Perfil::Equilibrado, 0), (Perfil::Rendimiento, 1), (Perfil::Silencioso, 2)];
const DE_POLITICA_VIVO: [(Perfil, u32); 3] = [(Perfil::Equilibrado, 0), (Perfil::Silencioso, 1), (Perfil::Rendimiento, 2)];

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    LuzTeclado,
    Rgb(u32),
    /// Una luz de encendido y apagado.
    Luz(u32),
    Temperatura,
    Giro(u32),
    Perfil,
    Limite,
    Conmutador(u32),
    BloqueoFn,
}

struct Asus {
    wmi: Wmi,
    partes: Partes<Clave>,
    /// `DSTS` o `DCTS`.
    preguntar: u32,
    /// Función y perfiles admitidos.
    perfil: Option<(u32, Vec<(Perfil, u32)>)>,
    perfil_actual: u32,
    rgb: EstadoZona,
    luces: Vec<(u32, bool)>,
    /// El límite no se puede leer: lo último mandado.
    limite: Option<u8>,
    /// Función del modo tableta, su código de suceso y si va al revés.
    tableta: Option<(u32, u32, bool)>,
    fijar_fn: bool,
}

impl Asus {
    fn metodo(&self, metodo: u32, a: u32, b: u32) -> Result<u32, Fallo> {
        let v = self.wmi.llamar(GESTION, 0, metodo, &palabras(&[a, b, 0, 0, 0, 0]))?;
        // Hay firmware que no contesta nada a lo que no tiene.
        let r = match v {
            controlador::buses::acpi::Valor::Nada => SIN_METODO,
            otro => marcas::entero(&otro)? as u32,
        };
        if r == SIN_METODO {
            return Err(Fallo::no_soportado(&format!("la función {:#010x} del firmware", a)));
        }
        Ok(r)
    }

    fn estado(&self, funcion: u32) -> Result<u32, Fallo> {
        self.metodo(self.preguntar, funcion, 0)
    }

    fn hay(&self, funcion: u32) -> bool {
        self.estado(funcion).is_ok_and(|v| v & PRESENTE != 0)
    }

    fn fijar(&self, funcion: u32, valor: u32) -> Result<(), Fallo> {
        self.metodo(DEVS, funcion, valor).map(drop)
    }

    /// Fija y exige que el firmware conteste 1.
    fn fijar_seguro(&self, funcion: u32, valor: u32) -> Result<(), Fallo> {
        match self.metodo(DEVS, funcion, valor)? {
            1 => Ok(()),
            r => Err(Fallo::protocolo(format!("el firmware contestó {:#x} al fijar {:#010x} en {}", r, funcion, valor))),
        }
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        let Some((funcion, tabla)) = &self.perfil else { return Err(no_admite()) };
        let (funcion, codigo) = (*funcion, codigo_de(tabla, perfil)?);
        // La política térmica no dice si se aplicó: hay equipos que contestan cualquier cosa.
        self.fijar(funcion, codigo)?;
        self.perfil_actual = codigo;
        Ok(())
    }

    /// Las gráficas tienen combinaciones que dejan el equipo sin imagen.
    fn conmutar(&self, funcion: u32, si: bool) -> Result<(), Fallo> {
        let puesto = |f: u32| self.estado(f).is_ok_and(|v| v & PRESENTE != 0 && v & ENCENDIDO != 0);
        let solo_dedicada =
            [GRAFICA_MUX, GRAFICA_MUX_VIVO].into_iter().any(|f| self.estado(f).is_ok_and(|v| v & PRESENTE != 0 && v & ENCENDIDO == 0));
        let choca = match funcion {
            GRAFICA_APAGADA | GRAFICA_EXTERNA => si && solo_dedicada,
            GRAFICA_MUX | GRAFICA_MUX_VIVO => !si && (puesto(GRAFICA_APAGADA) || puesto(GRAFICA_EXTERNA)),
            _ => false,
        };
        if choca {
            return Err(Fallo::no_soportado("con la pantalla en la gráfica dedicada no se la apaga ni se usa otra externa"));
        }
        match self.metodo(DEVS, funcion, u32::from(si))? {
            0 | 1 => Ok(()),
            r => Err(Fallo::protocolo(format!("el firmware contestó {:#x} al fijar {:#010x}", r, funcion))),
        }
    }

    fn siguiente_perfil(&mut self) -> Result<(), Fallo> {
        let Some((_, tabla)) = &self.perfil else { return Ok(()) };
        let en = tabla.iter().position(|p| p.1 == self.perfil_actual).map_or(0, |i| i + 1);
        match tabla.get(en % tabla.len().max(1)) {
            Some(p) => self.fijar_perfil(p.0),
            None => Ok(()),
        }
    }

    fn nivel(&self) -> Result<u32, Fallo> {
        let v = self.estado(LUZ_TECLADO)? & 0xffff;
        // 0x8000: estado desconocido, que es apagado.
        Ok(if v == 0x8000 { 0 } else { (v & 0x7f).min(NIVEL_MAXIMO) })
    }

    fn fijar_nivel(&self, nivel: u32) -> Result<(), Fallo> {
        self.fijar(LUZ_TECLADO, 0x80 | (nivel.min(NIVEL_MAXIMO) & 0x7f))
    }

    fn fijar_rgb(&mut self, funcion: u32, o: &OrdenLuces) -> Result<(), Fallo> {
        let e = o.estado;
        let Some(&(_, modo)) = EFECTOS.get(usize::from(e.efecto)) else { return Err(fuera("efecto")) };
        let velocidad = VELOCIDADES[usize::from(e.velocidad).min(VELOCIDADES.len() - 1)];
        let [r, g, b] = e.color.map(u32::from);
        // 0xb3 aplica sin guardar en el firmware (0xb4 lo guardaría).
        let a = 0xb3 | (u32::from(modo) << 8) | (r << 16) | (g << 24);
        self.wmi.llamar(GESTION, 0, DEVS, &palabras(&[funcion, a, b | (u32::from(velocidad) << 8), 0, 0, 0]))?;
        self.rgb = e;
        Ok(())
    }

    fn leer_tableta(&self) -> Result<bool, Fallo> {
        let Some((funcion, _, al_reves)) = self.tableta else { return Err(no_admite()) };
        Ok((self.estado(funcion)? & ENCENDIDO != 0) != al_reves)
    }

    /// El suceso de una tecla: lo que hace el controlador y lo que avisa.
    fn tecla(&mut self, codigo: u32, diario: &mut Diario) -> Vec<Suceso> {
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let mut v = Vec::new();
        if let Some((_, c, _)) = self.tableta
            && c == codigo
        {
            match self.leer_tableta() {
                Ok(si) => v.push(suceso(teclas, Novedad::Tecla(Tecla::ModoTableta(si)))),
                Err(f) => diario.avisar(format!("modo tableta: {}", f)),
            }
            return v;
        }
        let que = match codigo {
            0x11..=0x1f | 0x2f => Novedad::SubirBrillo,
            0x20..=0x2e => Novedad::BajarBrillo,
            0x30 => Novedad::Tecla(Tecla::SubirVolumen),
            0x31 => Novedad::Tecla(Tecla::BajarVolumen),
            0x32 => Novedad::Tecla(Tecla::Silencio),
            0x33 | 0x35 => Novedad::Tecla(Tecla::Bloquear),
            0x5d..=0x5f | 0x7d | 0x7e | 0x88 => Novedad::Tecla(Tecla::ModoAvion),
            0x60 | 0x6b => Novedad::Tecla(Tecla::PanelTactil),
            0x61..=0x67 | 0x8c..=0x93 | 0xa0..=0xa7 => Novedad::Tecla(Tecla::CambiarPantalla),
            0x7c => Novedad::Tecla(Tecla::SilencioMicrofono),
            0x82 | 0x85 => Novedad::Tecla(Tecla::Camara),
            // La tecla del modo de ventilador: el cambio lo hace el sistema.
            0x99 | 0xae => {
                if let Err(f) = self.siguiente_perfil() {
                    diario.avisar(format!("no se pudo cambiar de perfil: {}", f));
                }
                if let Some(p) = self.partes.primera(Clase::Perfil) {
                    v.push(suceso(p, Novedad::Cambio));
                }
                Novedad::Tecla(Tecla::Perfil)
            }
            // La luz del teclado: también la cambia el sistema.
            0xc4 | 0xc5 | 0xc7 => {
                let cambio = self.nivel().and_then(|n| {
                    self.fijar_nivel(match codigo {
                        0xc4 => n.saturating_add(1),
                        0xc5 => n.saturating_sub(1),
                        _ if n >= NIVEL_MAXIMO => 0,
                        _ => n + 1,
                    })
                });
                if let Err(f) = cambio {
                    diario.avisar(format!("luz del teclado: {}", f));
                }
                if let Some(p) = self.partes.primera(Clase::LuzTeclado) {
                    v.push(suceso(p, Novedad::Cambio));
                }
                Novedad::Tecla(Tecla::LuzTeclado)
            }
            0x4e => {
                self.fijar_fn = !self.fijar_fn;
                if let Err(f) = self.fijar(FIJAR_FN, u32::from(self.fijar_fn)) {
                    diario.avisar(format!("bloqueo de Fn: {}", f));
                }
                return v;
            }
            // Avisos de la batería, el cargador, el sensor de luz y las pantallas.
            0x2a..=0x2c | 0x57 | 0x58 | 0x6e | 0x79 | 0x7b | 0xc0 | 0xc6 | 0xcf => return v,
            otro => Novedad::Tecla(Tecla::Otra(otro)),
        };
        v.push(suceso(teclas, que));
        v
    }
}

impl Equipo for Asus {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let mut t = format!("ASUS por WMI en {}\n", self.wmi.acpi().ruta());
        if let Ok(si) = self.leer_tableta() {
            t.push_str(&format!("modo tableta: {}\n", if si { "sí" } else { "no" }));
        }
        t
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Conmutador(funcion) => Lectura::Interruptor(self.estado(funcion)? & ENCENDIDO != 0),
            Clave::BloqueoFn => Lectura::Interruptor(self.fijar_fn),
            Clave::LuzTeclado => niveles(self.nivel()?, NIVEL_MAXIMO),
            // El firmware no dice lo que muestra: lo último mandado.
            Clave::Rgb(_) => Lectura::Luces(Luces {
                zonas: alloc::vec![String::from("teclado")],
                efectos: EFECTOS.iter().map(|e| String::from(e.0)).collect(),
                estado: alloc::vec![self.rgb],
            }),
            Clave::Luz(funcion) => {
                let si = self.luces.iter().any(|l| l.0 == funcion && l.1);
                Lectura::Luces(Luces {
                    zonas: alloc::vec![String::from("luz")],
                    efectos: alloc::vec![String::from("apagada"), String::from("encendida")],
                    estado: alloc::vec![EstadoZona { efecto: u8::from(si), ..EstadoZona::default() }],
                })
            }
            // Décimas de kelvin.
            Clave::Temperatura => {
                let v = i64::from(self.estado(TEMPERATURA)? & 0xffff);
                sensor(Magnitud::Temperatura, v * 100 - 273_150)
            }
            // En centenas de revoluciones.
            Clave::Giro(funcion) => giro(u64::from(self.estado(funcion)? & 0xffff) * 100),
            Clave::Perfil => {
                let Some((_, tabla)) = &self.perfil else { return Err(no_admite()) };
                perfiles(tabla, self.perfil_actual)
            }
            Clave::Limite => Lectura::LimiteCarga(LimiteCarga { inicio: None, fin: self.limite, finales: Vec::new() }),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::LuzTeclado, Orden::Brillo(n)) if *n <= NIVEL_MAXIMO => self.fijar_nivel(*n)?,
            (Clave::Rgb(funcion), Orden::Luces(o)) => self.fijar_rgb(funcion, o)?,
            (Clave::Luz(funcion), Orden::Luces(o)) => {
                let si = o.estado.efecto != 0;
                self.fijar(funcion, u32::from(si))?;
                self.luces.retain(|l| l.0 != funcion);
                self.luces.push((funcion, si));
            }
            (Clave::Perfil, Orden::Perfil(p)) => self.fijar_perfil(*p)?,
            (Clave::Conmutador(funcion), Orden::Interruptor(si)) => self.conmutar(funcion, *si)?,
            (Clave::BloqueoFn, Orden::Interruptor(si)) => {
                self.fijar(FIJAR_FN, u32::from(*si))?;
                self.fijar_fn = *si;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) if (20..=100).contains(f) => {
                self.fijar_seguro(LIMITE_CARGA, u32::from(*f))?;
                self.limite = Some(*f);
            }
            (Clave::LuzTeclado, Orden::Brillo(_)) => return Err(fuera("nivel de la luz del teclado")),
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("límite de carga (solo el final, de 20 a 100)")),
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
            diario.avisar(format!("suceso {:#04x}: {}", s.aviso, f));
        }
        match s.datos.as_ref().map(marcas::entero) {
            Some(Ok(codigo)) => self.tecla((codigo & 0xffff) as u32, diario),
            _ => Vec::new(),
        }
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for f in self.wmi.activar_todos(false) {
            diario.avisar(format!("sucesos: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if self.wmi.tiene(GESTION)
            && let Err(f) = self.metodo(INIT, 0, 0)
        {
            diario.anotar(format!("INIT: {}", f));
        }
        for f in self.wmi.activar_todos(true) {
            diario.avisar(format!("sucesos: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let wmi = Wmi::nuevo(aparato.acpi()?)?;
    // Los aparatos con `_UID` «ASUSWMI» preguntan con `DCTS`; los demás, con `DSTS`.
    let preguntar = if wmi.acpi().uid() == "ASUSWMI" { DCTS } else { DSTS };
    let mut a = Asus {
        wmi,
        partes: Partes::default(),
        preguntar,
        perfil: None,
        perfil_actual: 0,
        rgb: EstadoZona { efecto: 0, color: [255; 3], brillo: 255, velocidad: 1 },
        luces: Vec::new(),
        limite: None,
        tableta: None,
        fijar_fn: false,
    };
    if a.wmi.bloques().iter().any(|b| b.es_suceso()) {
        if let Err(f) = a.wmi.avisar(&avisos, AVISO) {
            diario.avisar(format!("sin avisos de sus sucesos: {}", f));
        }
        a.partes.agregar(Clase::Teclas, "teclas del fabricante", Clave::Teclas);
    }
    a.despertar(&mut diario)?;
    if a.wmi.tiene(GESTION) {
        partes_de_gestion(&mut a, &mut diario);
    }
    marcas::controlador(a, diario)
}

fn partes_de_gestion(a: &mut Asus, diario: &mut Diario) {
    if a.hay(LUZ_TECLADO) {
        a.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
    }
    if let Some(funcion) = [RGB, RGB_2].into_iter().find(|f| a.hay(*f)) {
        a.partes.agregar(Clase::Luces, "teclado de colores", Clave::Rgb(funcion));
    }
    for (funcion, nombre) in [(BARRA_DE_LUZ, "barra de luz"), (LUZ_MICROFONO, "luz del micrófono")] {
        if a.hay(funcion) {
            a.partes.agregar(Clase::Luces, nombre, Clave::Luz(funcion));
        }
    }
    if a.estado(TEMPERATURA).is_ok_and(|v| v & 0xffff != 0) {
        a.partes.agregar(Clase::Sensor, "temperatura del procesador", Clave::Temperatura);
    }
    for (funcion, nombre) in [(GIRO_CPU, "ventilador del procesador"), (GIRO_GPU, "ventilador de la gráfica"), (GIRO_MEDIO, "ventilador central")]
    {
        if a.hay(funcion) {
            a.partes.agregar(Clase::Sensor, nombre, Clave::Giro(funcion));
        }
    }
    a.perfil = if a.hay(POLITICA_TERMICA) {
        Some((POLITICA_TERMICA, DE_POLITICA.to_vec()))
    } else if a.hay(POLITICA_TERMICA_VIVO) {
        Some((POLITICA_TERMICA_VIVO, DE_POLITICA_VIVO.to_vec()))
    } else {
        // El modo de ventilador dice en sus dos bits bajos cuáles admite.
        a.estado(MODO_VENTILADOR).ok().filter(|v| v & PRESENTE != 0 && v & 3 != 0).map(|v| {
            let mut tabla = alloc::vec![(Perfil::Equilibrado, 0)];
            if v & 1 != 0 {
                tabla.push((Perfil::Rendimiento, 1));
            }
            if v & 2 != 0 {
                tabla.push((Perfil::Silencioso, 2));
            }
            (MODO_VENTILADOR, tabla)
        })
    };
    if a.perfil.is_some() {
        a.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
        // El firmware no dice cuál tiene: se parte del equilibrado.
        if let Err(f) = a.fijar_perfil(Perfil::Equilibrado) {
            diario.avisar(format!("no se pudo fijar el perfil equilibrado: {}", f));
        }
    }
    for (funcion, nombre) in CONMUTADORES {
        if a.hay(funcion) {
            a.partes.agregar(Clase::Interruptor, nombre, Clave::Conmutador(funcion));
        }
    }
    if a.hay(FIJAR_FN) {
        a.partes.agregar(Clase::Interruptor, "bloqueo de Fn", Clave::BloqueoFn);
    }
    if a.hay(LIMITE_CARGA) {
        a.partes.agregar(Clase::LimiteCarga, "límite de carga", Clave::Limite);
    }
    let tableta = [(GIRADA, 0xfa, false), (GIRADA_ROG, 0xbd, false), (BASE_TECLADO, 0x75, true)].into_iter().find(|t| a.hay(t.0));
    if let Some(t) = tableta {
        a.tableta = Some(t);
        if a.partes.primera(Clase::Teclas).is_none() {
            a.partes.agregar(Clase::Teclas, "teclas del fabricante", Clave::Teclas);
        }
    }
}
