//! Las Lenovo IdeaPad, Yoga y ThinkBook por el aparato `VPC2004` del ACPI. Sus
//! métodos hablan con el controlador embebido: `VPCW`/`VPCR` son un buzón de
//! órdenes numeradas, `GBMD`/`SBMC` la carga, `KBLC` (o `HALS`/`SALS`) la luz del
//! teclado y `DYTC` los perfiles. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Novedad, Orden, Perfil, Plataforma, Respuesta, Suceso, Tecla,
};
use controlador::modulo::Diario;
use controlador::{Contexto, Fallo, Regla, espera};
use marcas::{AVISO, Equipo, Partes, codigo_de, fuera, metodo, niveles, no_admite, perfiles, suceso};

controlador::modulo! {
    nombre: "ctl-plataforma-lenovo-ideapad",
    familia: Plataforma,
    reglas: &[Regla::acpi("VPC2004")],
    firmware: &[],
    iniciar: iniciar,
}

// Órdenes del buzón.
const R_CAUSAS_1: u64 = 0x10;
const R_CAUSAS_2: u64 = 0x1a;
const R_RADIOS: u64 = 0x23;
const R_PANEL_TACTIL: u64 = 0x1b;
const R_CAMARA: u64 = 0x1d;
const W_VENTILADOR: u64 = 0x22;
const W_WIFI: u64 = 0x15;
const W_BLUETOOTH: u64 = 0x17;
const W_PANEL_TACTIL: u64 = 0x1c;
const W_CAMARA: u64 = 0x1e;
const W_3G: u64 = 0x20;
/// Cada radio con su bit de `_CFG` y sus órdenes de leer y fijar.
const RADIOS: [(u32, u64, u64, &str); 3] =
    [(18, 0x14, W_WIFI, "wifi"), (16, 0x16, W_BLUETOOTH, "bluetooth"), (17, 0x1f, W_3G, "red móvil")];
const CFG_CAMARA: u32 = 19;
// Bits de `HALS` y órdenes de `SALS`: hay, está puesto, poner y quitar.
const USB_APAGADO: (u32, u32, u64, u64) = (6, 7, 0xa, 0xb);
const BLOQUEO_FN: (u32, u32, u64, u64) = (9, 10, 0xe, 0xf);
const R_VENTILADOR: u64 = 0x2b;
const R_ESPECIALES: u64 = 0x31;
/// Plazo de una orden del buzón.
const PLAZO_NS: i64 = 200_000_000;
/// Entre pregunta y pregunta: hay equipos cuyo controlador se traba si se le
/// pregunta más seguido.
const PAUSA_US: u64 = 200;

// Bits de `GBMD` y órdenes de `SBMC`.
const CONSERVANDO: u64 = 1 << 5;
const CARGA_RAPIDA: u64 = 1 << 2;
const HAY_CARGA_RAPIDA: u64 = 1 << 17;
const CONSERVAR: u64 = 3;
const NO_CONSERVAR: u64 = 5;
const SIN_CARGA_RAPIDA: u64 = 8;
/// El porcentaje con que se nombra el modo de conservación; el real lo fija el
/// firmware de cada modelo.
const CONSERVACION: u8 = 80;

// Luz del teclado.
const KBLC_TIPO: u64 = 1;
const KBLC_LEER: u64 = 2;
const KBLC_FIJAR: u64 = 3;
const HALS_HAY_LUZ: u64 = 1 << 4;
const HALS_LUZ: u64 = 1 << 5;
const SALS_ENCENDER: u64 = 0x8;
const SALS_APAGAR: u64 = 0x9;

// `DYTC`, modo de escritorio (MMC).
const DYTC_CONSULTAR: u64 = 0;
const DYTC_ACTUAL: u64 = 2;
const DYTC_REPONER: u64 = 0x1ff;
const DYTC_REGAZO: u64 = 1;
const DYTC_MMC: u64 = 11;
const DE_DYTC: [(Perfil, u32); 3] = [(Perfil::BajoConsumo, 3), (Perfil::Equilibrado, 0xf), (Perfil::Rendimiento, 2)];
/// Los modos de ventilador, para los que no tienen `DYTC`.
const DE_VENTILADOR: [(Perfil, u32); 3] = [(Perfil::Silencioso, 0), (Perfil::Equilibrado, 1), (Perfil::Rendimiento, 4)];

const fn dytc_fijar(funcion: u64, modo: u64, encender: bool) -> u64 {
    1 | (funcion << 12) | (modo << 16) | ((encender as u64) << 20)
}

#[derive(Clone, Copy, PartialEq)]
enum Luz {
    /// Sin `KBLC`: solo encendida o apagada.
    Simple,
    /// El tipo que dice `KBLC`: 2 (dos niveles) o 3 (dos y automático).
    Niveles(u64),
}

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    LuzTeclado,
    Limite,
    Perfil,
    /// Lo que el buzón lee y fija.
    Buzon(u64, u64),
    /// Lo que `HALS` dice y `SALS` fija.
    Hals((u32, u32, u64, u64)),
}

struct IdeaPad {
    acpi: Box<dyn AparatoAcpi>,
    partes: Partes<Clave>,
    luz: Option<Luz>,
    /// Con `DYTC`; si no, por el modo de ventilador.
    con_dytc: bool,
    perfil: Perfil,
}

impl IdeaPad {
    fn llamar(&self, nombre: &str, argumentos: &[u64]) -> Result<u64, Fallo> {
        metodo(self.acpi.as_ref(), nombre, argumentos)
    }

    fn escribir_buzon(&self, registro: u64, valor: u64) -> Result<(), Fallo> {
        let argumentos = [controlador::buses::acpi::Valor::Entero(registro), controlador::buses::acpi::Valor::Entero(valor)];
        self.acpi.evaluar("VPCW", &argumentos).map(drop)
    }

    /// Espera a que el controlador embebido tome la orden.
    fn esperar_buzon(&self, orden: u64) -> Result<(), Fallo> {
        let plazo = monotonico().saturating_add(PLAZO_NS);
        loop {
            espera::pausa_us(PAUSA_US);
            if self.llamar("VPCR", &[1])? == 0 {
                return Ok(());
            }
            if monotonico() >= plazo {
                return Err(Fallo::plazo(&format!("la orden {:#x} del controlador embebido", orden)));
            }
        }
    }

    fn leer_ce(&self, orden: u64) -> Result<u64, Fallo> {
        self.escribir_buzon(1, orden)?;
        self.esperar_buzon(orden)?;
        self.llamar("VPCR", &[0])
    }

    fn fijar_ce(&self, orden: u64, valor: u64) -> Result<(), Fallo> {
        self.escribir_buzon(0, valor)?;
        self.escribir_buzon(1, orden)?;
        self.esperar_buzon(orden)
    }

    fn kblc(&self, operacion: u64, tipo: u64, valor: u64) -> Result<u64, Fallo> {
        let r = self.llamar("KBLC", &[operacion | (tipo << 4) | (valor << 16)])?;
        if r & 1 == 0 {
            return Err(Fallo::protocolo(format!("KBLC rechazó la operación {} (contestó {:#x})", operacion, r)));
        }
        Ok((r >> 1) & 0x7fff)
    }

    fn maximo(&self) -> u32 {
        if self.luz == Some(Luz::Simple) { 1 } else { 2 }
    }

    fn nivel(&self) -> Result<u32, Fallo> {
        Ok(match self.luz {
            Some(Luz::Simple) => u32::from(self.llamar("HALS", &[])? & HALS_LUZ != 0),
            Some(Luz::Niveles(t)) => {
                let n = self.kblc(KBLC_LEER, t, 0)?;
                // El 3 es el modo automático.
                if n > 2 { 0 } else { n as u32 }
            }
            None => return Err(no_admite()),
        })
    }

    fn fijar_nivel(&self, nivel: u32) -> Result<(), Fallo> {
        if nivel > self.maximo() {
            return Err(fuera("nivel de la luz del teclado"));
        }
        match self.luz {
            Some(Luz::Simple) => self.llamar("SALS", &[if nivel != 0 { SALS_ENCENDER } else { SALS_APAGAR }]).map(drop),
            Some(Luz::Niveles(t)) => self.kblc(KBLC_FIJAR, t, u64::from(nivel)).map(drop),
            None => Err(no_admite()),
        }
    }

    fn buscar_luz(&self) -> Option<Luz> {
        if self.acpi.tiene("KBLC")
            && let Ok(t @ 2..=3) = self.kblc(KBLC_TIPO, 0, 0)
        {
            return Some(Luz::Niveles(t));
        }
        (self.acpi.tiene("HALS") && self.acpi.tiene("SALS") && self.llamar("HALS", &[]).is_ok_and(|v| v & HALS_HAY_LUZ != 0))
            .then_some(Luz::Simple)
    }

    /// Una orden de `DYTC` quitando antes el modo de regazo, si está, y
    /// poniéndolo después.
    fn dytc(&self, orden: u64) -> Result<u64, Fallo> {
        let regazo = (self.llamar("DYTC", &[DYTC_ACTUAL])? >> 8) & 0xf == DYTC_REGAZO;
        if regazo {
            self.llamar("DYTC", &[dytc_fijar(DYTC_REGAZO, 0xf, false)])?;
        }
        let r = self.llamar("DYTC", &[orden]);
        if regazo {
            self.llamar("DYTC", &[dytc_fijar(DYTC_REGAZO, 0xf, true)])?;
        }
        r
    }

    fn tabla(&self) -> &'static [(Perfil, u32)] {
        if self.con_dytc { &DE_DYTC } else { &DE_VENTILADOR }
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        let codigo = u64::from(codigo_de(self.tabla(), perfil)?);
        if !self.con_dytc {
            self.fijar_ce(W_VENTILADOR, codigo)?;
        } else if perfil == Perfil::Equilibrado {
            self.llamar("DYTC", &[DYTC_REPONER])?;
        } else {
            self.dytc(dytc_fijar(DYTC_MMC, codigo, true))?;
        }
        self.perfil = perfil;
        Ok(())
    }

    fn causas(&mut self, causas: u64, diario: &mut Diario) -> Vec<Suceso> {
        let teclas = self.partes.primera(Clase::Teclas).unwrap_or(0);
        let mut v = Vec::new();
        for bit in (0..16u32).filter(|b| causas & (1 << b) != 0) {
            let tecla = match bit {
                6 => Tecla::CambiarPantalla,
                7 => Tecla::Camara,
                8 => Tecla::SilencioMicrofono,
                9 | 13 => Tecla::ModoAvion,
                5 => Tecla::PanelTactil,
                // El brillo y la luz de la pantalla los atiende el brillo del ACPI.
                2 | 4 => continue,
                // Ángulo de las bisagras: sin el servicio de Windows no es fiable.
                10 => continue,
                // Cambió la luz del teclado (hay equipos que lo mandan solos).
                1 | 12 => {
                    v.extend(self.partes.primera(Clase::LuzTeclado).map(|p| suceso(p, Novedad::Cambio)));
                    continue;
                }
                0 => {
                    match self.leer_ce(R_ESPECIALES) {
                        Ok(b) => {
                            v.extend((0..16u32).filter(|i| b & (1 << i) != 0).map(|i| suceso(teclas, Novedad::Tecla(Tecla::Otra(0x100 + i)))))
                        }
                        Err(f) => diario.avisar(format!("botones especiales: {}", f)),
                    }
                    continue;
                }
                otro => Tecla::Otra(otro),
            };
            v.push(suceso(teclas, Novedad::Tecla(tecla)));
        }
        v
    }
}

impl Equipo for IdeaPad {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        let mut t = format!("IdeaPad por {}\n", self.acpi.ruta());
        if let Ok(v) = self.llamar("_CFG", &[]) {
            t.push_str(&format!("_CFG {:#010x}\n", v));
        }
        for (orden, nombre) in [(R_RADIOS, "radios"), (R_VENTILADOR, "modo de ventilador")] {
            if let Ok(v) = self.leer_ce(orden) {
                t.push_str(&format!("{}: {}\n", nombre, v));
            }
        }
        if let Ok(v) = self.llamar("GBMD", &[])
            && v & HAY_CARGA_RAPIDA != 0
        {
            t.push_str(&format!("carga rápida: {}\n", if v & CARGA_RAPIDA != 0 { "sí" } else { "no" }));
        }
        t
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Buzon(leer, _) => Lectura::Interruptor(self.leer_ce(leer)? != 0),
            Clave::Hals((_, puesto, ..)) => Lectura::Interruptor(self.llamar("HALS", &[])? & (1 << puesto) != 0),
            Clave::LuzTeclado => niveles(self.nivel()?, self.maximo()),
            Clave::Limite => {
                let conservando = self.llamar("GBMD", &[])? & CONSERVANDO != 0;
                let fin = Some(if conservando { CONSERVACION } else { 100 });
                Lectura::LimiteCarga(LimiteCarga { inicio: None, fin, finales: alloc::vec![CONSERVACION, 100] })
            }
            Clave::Perfil => perfiles(self.tabla(), codigo_de(self.tabla(), self.perfil)?),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::LuzTeclado, Orden::Brillo(n)) => self.fijar_nivel(*n)?,
            (Clave::Limite, Orden::LimiteCarga { inicio: None, fin: Some(f) }) if *f == CONSERVACION || *f == 100 => {
                if *f == 100 {
                    self.llamar("SBMC", &[NO_CONSERVAR])?;
                } else {
                    // Conservar y cargar rápido se excluyen.
                    if self.llamar("GBMD", &[])? & HAY_CARGA_RAPIDA != 0 {
                        self.llamar("SBMC", &[SIN_CARGA_RAPIDA])?;
                    }
                    self.llamar("SBMC", &[CONSERVAR])?;
                }
            }
            (Clave::Limite, Orden::LimiteCarga { .. }) => return Err(fuera("límite de carga (conservación o 100)")),
            (Clave::Perfil, Orden::Perfil(p)) => self.fijar_perfil(*p)?,
            (Clave::Buzon(_, fijar), Orden::Interruptor(si)) => self.fijar_ce(fijar, u64::from(*si))?,
            (Clave::Hals((_, _, poner, quitar)), Orden::Interruptor(si)) => {
                self.llamar("SALS", &[if *si { poner } else { quitar }])?;
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let causas = self.leer_ce(R_CAUSAS_1).and_then(|bajo| Ok((self.leer_ce(R_CAUSAS_2)? << 8) | (bajo & 0xff)));
        match causas {
            Ok(c) => self.causas(c, diario),
            Err(f) => {
                diario.avisar(format!("no se pudo saber qué pasó: {}", f));
                Vec::new()
            }
        }
    }
}

/// Cámara y radios, las que el firmware dice tener (`_CFG`), y el panel táctil.
fn partes_del_buzon(p: &mut IdeaPad) {
    let cfg = p.llamar("_CFG", &[]).unwrap_or(0);
    if cfg & (1 << CFG_CAMARA) != 0 {
        p.partes.agregar(Clase::Interruptor, "cámara", Clave::Buzon(R_CAMARA, W_CAMARA));
    }
    for (bit, leer, fijar, nombre) in RADIOS {
        if cfg & (1 << bit) != 0 {
            p.partes.agregar(Clase::Interruptor, nombre, Clave::Buzon(leer, fijar));
        }
    }
    if p.leer_ce(R_PANEL_TACTIL).is_ok() {
        p.partes.agregar(Clase::Interruptor, "panel táctil", Clave::Buzon(R_PANEL_TACTIL, W_PANEL_TACTIL));
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut p = IdeaPad { acpi: aparato.acpi()?, partes: Partes::default(), luz: None, con_dytc: false, perfil: Perfil::Equilibrado };
    if p.acpi.tiene("VPCR") && p.acpi.tiene("VPCW") {
        match p.acpi.avisar_notificaciones(&avisos, AVISO) {
            Ok(()) => {
                p.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    p.luz = p.buscar_luz();
    if p.luz.is_some() {
        p.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::LuzTeclado);
    }
    if p.acpi.tiene("GBMD") && p.acpi.tiene("SBMC") && p.llamar("GBMD", &[]).is_ok() {
        p.partes.agregar(Clase::LimiteCarga, "conservación de la batería", Clave::Limite);
    }
    // Las versiones de `DYTC` anteriores a la 5 no son de fiar.
    p.con_dytc = p.acpi.tiene("DYTC") && p.llamar("DYTC", &[DYTC_CONSULTAR]).is_ok_and(|v| v & (1 << 8) != 0 && (v >> 28) & 0xf >= 5);
    if p.con_dytc || p.leer_ce(R_VENTILADOR).is_ok() {
        match p.fijar_perfil(Perfil::Equilibrado) {
            Ok(()) => {
                p.partes.agregar(Clase::Perfil, "perfil de energía", Clave::Perfil);
            }
            Err(f) => diario.avisar(format!("sin perfiles: {}", f)),
        }
    }
    if p.acpi.tiene("VPCR") && p.acpi.tiene("VPCW") {
        partes_del_buzon(&mut p);
    }
    if p.acpi.tiene("HALS") && p.acpi.tiene("SALS") {
        let hals = p.llamar("HALS", &[]).unwrap_or(0);
        for (cual, nombre) in [(BLOQUEO_FN, "bloqueo de Fn"), (USB_APAGADO, "carga por USB con el equipo apagado")] {
            if hals & (1 << cual.0) != 0 {
                p.partes.agregar(Clase::Interruptor, nombre, Clave::Hals(cual));
            }
        }
    }
    marcas::controlador(p, diario)
}
