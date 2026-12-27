//! Teclado y punteros PS/2 detrás de un controlador 8042, el de los portátiles
//! y las placas con conector PS/2.
//!
//! El firmware lo describe como dos aparatos: el del teclado trae los puertos y
//! la interrupción 1, y es el que maneja el controlador entero y ofrece todos
//! los aparatos de entrada (0 el teclado, 1 a 4 los punteros); el del ratón solo
//! trae la interrupción 12 (`irq12.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod control;
mod irq12;
mod relevo;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::acpi::{AparatoAcpi, Recurso};
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Ajuste, Cambios, Capacidades, Conexion, ControladorEntrada, Entrada, InfoAparato, Reanudacion, Salida, Suceso, clase, luz,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Contexto, Fallo, Regla};
use ps2::teclado::{Decodificador, Tecla};
use ps2::{Protocolo, orden};

use control::{Control, DeAparato, Origen};

/// Los protocolos propios de paneles, en el orden en que se prueban; si ninguno
/// reconoce el aparato se usa el estándar.
const PROPIOS: &[ps2::Detectar] = &[
    // FocalTech va antes que nada: las preguntas de los demás lo confunden.
    ps2::focaltech::detectar,
    ps2::lifebook::detectar,
    ps2::synaptics::detectar,
    ps2::cypress::detectar,
    ps2::alps::detectar,
    ps2::elantech::detectar,
    // TrackPoint antes que Sentelic: leer sus registros lo confunde.
    ps2::trackpoint::detectar,
    ps2::sentelic::detectar,
];

controlador::modulo! {
    nombre: "ctl-entrada-i8042",
    familia: Entrada,
    reglas: &[
        // Teclados.
        Regla::acpi("PNP0300"), Regla::acpi("PNP0301"), Regla::acpi("PNP0302"), Regla::acpi("PNP0303"),
        Regla::acpi("PNP0304"), Regla::acpi("PNP0305"), Regla::acpi("PNP0306"), Regla::acpi("PNP0309"),
        Regla::acpi("PNP030A"), Regla::acpi("PNP030B"), Regla::acpi("PNP0320"), Regla::acpi("PNP0343"),
        Regla::acpi("PNP0344"), Regla::acpi("PNP0345"), Regla::acpi("CPQA0D7"),
        // Punteros.
        Regla::acpi("AUI0200"), Regla::acpi("FJC6000"), Regla::acpi("FJC6001"), Regla::acpi("PNP0F03"),
        Regla::acpi("PNP0F0B"), Regla::acpi("PNP0F0E"), Regla::acpi("PNP0F12"), Regla::acpi("PNP0F13"),
        Regla::acpi("PNP0F19"), Regla::acpi("PNP0F1C"), Regla::acpi("SYN0801"),
        // Los paneles que `buses` halla también por SMBus.
        Regla::otro("i2c", "ps2-relevo-synaptics").dato(1), Regla::otro("i2c", "ps2-relevo-elan").dato(2),
        // El nombre del equipo, que también publica `buses`.
        Regla::otro("i2c", "equipo-ps2").dato(3),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// El aviso de la interrupción del teclado.
const AVISO_TECLADO: u32 = 1;
/// Cada cuánto se miran los puertos si falta alguna interrupción, y de respaldo.
const SIN_INTERRUPCION_MS: u64 = 10;
const RESPALDO_MS: u64 = 500;
/// Silencio que corta un paquete a medias y que confirma una reconexión.
const SILENCIO_MS: u64 = 100;
/// Bytes que se atienden de una vez.
const MAX_SEGUIDOS: usize = 256;
/// Punteros: el puerto auxiliar o los cuatro del multiplexor.
const PUNTEROS: usize = 4;

const TECLA_PAUSA: u16 = 0x48;

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, identidad, .. } = contexto;
    if dato == relevo::EQUIPO {
        return relevo::iniciar_equipo(aparato.i2c()?, &identidad.textos);
    }
    if dato != 0 {
        return relevo::iniciar(aparato.i2c()?, dato);
    }
    let aparato = aparato.acpi()?;
    let recursos = aparato.recursos()?;
    let puerto = |base: u16| recursos.iter().position(|r| matches!(r, Recurso::Puertos { base: b, .. } if *b == base));
    if !recursos.iter().any(|r| matches!(r, Recurso::Puertos { .. })) {
        return Ok(Box::new(irq12::Irq12::nuevo(aparato, &avisos)?));
    }
    let (Some(datos), Some(mando)) = (puerto(0x60), puerto(0x64)) else {
        return Err(Fallo::no_soportado(&format!("un 8042 sin los puertos 0x60 y 0x64: {:?}", recursos)));
    };
    let control = Control::nuevo(aparato.puertos(datos)?, aparato.puertos(mando)?);
    let irq = recursos.iter().position(|r| matches!(r, Recurso::Interrupcion { .. }));
    let despierta = recursos.iter().any(|r| matches!(r, Recurso::Interrupcion { despierta: true, .. }));
    let mut principal = Principal {
        aparato,
        control,
        irq: None,
        teclado: None,
        punteros: Default::default(),
        relevados: [false; PUNTEROS],
        por_reiniciar: Vec::new(),
        despierta,
        despertar: false,
        dormido: false,
        consulta: Instante::ahora(),
        diario,
    };
    if let Some(n) = irq {
        match principal.vincular(n, &avisos) {
            Ok(i) => principal.irq = Some(i),
            Err(f) => principal.diario.avisar(format!("sin la interrupción del teclado, se consulta: {}", f)),
        }
    }
    principal.preparar()?;
    *irq12::PRINCIPAL.tomar() = Some(avisos);
    Ok(Box::new(principal))
}

struct Teclado {
    decodificador: Decodificador,
    juego: u8,
    identificador: [u8; 2],
    luces: u32,
}

struct Puntero {
    protocolo: Box<dyn Protocolo>,
    ultimo: Instante,
    /// Para reconocer `AA 00`: el aparato se ha vuelto a enchufar.
    saludo: u8,
}

struct Principal {
    aparato: Box<dyn AparatoAcpi>,
    control: Control,
    irq: Option<Interrupcion>,
    teclado: Option<Teclado>,
    punteros: [Option<Puntero>; PUNTEROS],
    /// Los que ahora se leen por SMBus: su puerto PS/2 calla.
    relevados: [bool; PUNTEROS],
    por_reiniciar: Vec<Origen>,
    despierta: bool,
    despertar: bool,
    dormido: bool,
    /// La última vez que se miraron los puertos por plazo.
    consulta: Instante,
    diario: Diario,
}

impl Principal {
    fn vincular(&mut self, recurso: usize, avisos: &Avisos) -> Result<Interrupcion, Fallo> {
        let irq = self.aparato.interrupcion(recurso)?;
        avisos.vincular(AVISO_TECLADO, &irq)?;
        Ok(irq)
    }

    /// Todo desde cero: el controlador, cada aparato y por último las
    /// interrupciones y los informes.
    fn preparar(&mut self) -> Result<(), Fallo> {
        self.por_reiniciar.clear();
        self.control.iniciar()?;
        self.control.abrir(false)?;
        let luces = self.teclado.as_ref().map_or(luz::BLOQ_NUM, |t| t.luces);
        self.teclado = match self.preparar_teclado(luces) {
            Ok(t) => Some(t),
            Err(f) => {
                self.diario.anotar(format!("sin teclado PS/2: {}", f));
                None
            }
        };
        let cuantos = match (self.control.hay_aux, self.control.mux) {
            (false, _) => 0,
            (true, 0) => 1,
            _ => PUNTEROS,
        };
        for n in 0..PUNTEROS {
            // Al relevado no se lo reinicia: desharía lo que configuró el otro.
            if self.relevados[n] && self.punteros[n].as_ref().is_some_and(|p| relevo::tomado(&p.protocolo.aparato().nombre)) {
                if let Err(f) = self.control.enviar(Origen::Aux(n as u8), orden::APAGAR) {
                    self.diario.anotar(format!("el puntero {} relevado no se apagó: {}", n, f));
                }
                continue;
            }
            self.relevados[n] = false;
            self.punteros[n] = None;
            if n < cuantos {
                match self.preparar_puntero(n as u8) {
                    Ok(p) => self.punteros[n] = Some(p),
                    Err(f) => self.diario.anotar(format!("sin puntero en el puerto auxiliar {}: {}", n, f)),
                }
            }
        }
        self.control.abrir(self.irq.is_some())?;
        if self.teclado.is_some() {
            self.control.enviar(Origen::Teclado, orden::ENCENDER)?;
        }
        for n in 0..PUNTEROS {
            if self.punteros[n].is_some()
                && !self.relevados[n]
                && let Err(f) = self.control.enviar(Origen::Aux(n as u8), orden::ENCENDER)
            {
                self.diario.avisar(format!("el puntero {} no empezó a informar: {}", n, f));
            }
        }
        if let Some(irq) = &self.irq
            && let Err(e) = irq.confirmar()
        {
            self.diario.avisar(format!("no se confirmó la interrupción del teclado: {}", e.nombre()));
        }
        Ok(())
    }

    fn preparar_teclado(&mut self, luces: u32) -> Result<Teclado, Fallo> {
        let o = Origen::Teclado;
        self.control.reiniciar(o)?;
        self.control.enviar(o, orden::APAGAR)?;
        // Un teclado AT no contesta identificador; uno MF2 da dos bytes.
        let mut identificador = [0u8; 2];
        self.control.enviar(o, orden::IDENTIFICAR)?;
        for byte in &mut identificador {
            let Ok(b) = self.control.esperar(o, 50_000) else { break };
            *byte = b;
        }
        // El juego 2; si no lo acepta, el 3, y se pregunta cuál quedó.
        let pedir = |c: &mut Control, juego: u8| c.enviar(o, orden::JUEGO).and_then(|()| c.enviar(o, juego));
        if pedir(&mut self.control, 2).is_err() {
            let _ = pedir(&mut self.control, 3);
        }
        let activo = pedir(&mut self.control, 0).and_then(|()| self.control.esperar(o, 50_000));
        let juego = match activo {
            _ if self.control.traduce() => 1,
            Ok(j @ 1..=3) => j,
            _ => 2,
        };
        if juego == 3 {
            self.control.enviar(o, orden::PULSAR_Y_SOLTAR)?;
        }
        // La repetición la pone el servicio: que la del teclado sea la más lenta.
        let _ = self.control.enviar(o, orden::FRECUENCIA).and_then(|()| self.control.enviar(o, 0x7f));
        let mut teclado = Teclado { decodificador: Decodificador::nuevo(juego), juego, identificador, luces };
        if let Err(f) = poner_luces(&mut self.control, &mut teclado, luces) {
            self.diario.anotar(format!("el teclado no encendió sus luces: {}", f));
        }
        Ok(teclado)
    }

    fn preparar_puntero(&mut self, n: u8) -> Result<Puntero, Fallo> {
        let origen = Origen::Aux(n);
        self.control.reiniciar(origen)?;
        let identificadores = irq12::IDENTIFICADORES.tomar().clone();
        let equipo = irq12::EQUIPO.tomar().as_ref().map(|(_, producto)| producto.clone());
        let mut propio = None;
        for detectar in PROPIOS {
            let mut puerto = DeAparato { control: &mut self.control, origen, identificadores: &identificadores, equipo: equipo.clone() };
            match detectar(&mut puerto) {
                Ok(Some(p)) => {
                    propio = Some(p);
                    break;
                }
                Ok(None) => {}
                Err(f) => {
                    self.diario.avisar(format!("un protocolo propio falló en el puntero {}: {}", n, f));
                    self.control.reiniciar(origen)?;
                }
            }
        }
        let protocolo = match propio {
            Some(p) => p,
            // Las preguntas pueden haberlo dejado a medias: se empieza limpio.
            None => {
                self.control.reiniciar(origen)?;
                ps2::raton::detectar(&mut DeAparato { control: &mut self.control, origen, identificadores: &identificadores, equipo })?
            }
        };
        Ok(Puntero { protocolo, ultimo: Instante::ahora(), saludo: 0 })
    }

    fn reiniciar_luego(&mut self, origen: Origen) {
        if !self.por_reiniciar.contains(&origen) {
            self.por_reiniciar.push(origen);
        }
    }

    fn byte_teclado(&mut self, byte: u8, salida: &mut Salida) {
        // `AA`: terminó su autoprueba, se acaba de enchufar. Traducido no se
        // distingue de soltar la mayúscula izquierda.
        let Some(teclado) = self.teclado.as_mut() else {
            if byte == 0xaa {
                self.reiniciar_luego(Origen::Teclado);
            }
            return;
        };
        if byte == 0xaa && teclado.juego != 1 {
            self.reiniciar_luego(Origen::Teclado);
            return;
        }
        // Se le llenó el búfer o dejó de entender las teclas.
        if byte == 0xff || (byte == 0x00 && teclado.juego != 1) {
            teclado.decodificador.olvidar();
            salida.push((0, Suceso::Perdidos));
            return;
        }
        let mut tecla = |pagina: u16, uso: u16, presionada: bool| salida.push((0, Suceso::Tecla { pagina, uso, presionada }));
        match teclado.decodificador.byte(byte) {
            Some(Tecla::Cambio(pagina, uso, presionada)) => tecla(pagina, uso, presionada),
            Some(Tecla::Pausa) => {
                tecla(7, TECLA_PAUSA, true);
                tecla(7, TECLA_PAUSA, false);
            }
            Some(Tecla::Golpe(uso)) => {
                tecla(7, uso, true);
                tecla(7, uso, false);
            }
            None => {}
        }
    }

    fn byte_puntero(&mut self, n: u8, byte: u8, salida: &mut Salida) {
        if self.relevados.get(usize::from(n)) == Some(&true) {
            return;
        }
        let Some(puntero) = self.punteros.get_mut(usize::from(n)).and_then(Option::as_mut) else {
            if byte == 0xaa {
                self.reiniciar_luego(Origen::Aux(n));
            }
            return;
        };
        let ahora = Instante::ahora();
        if !puntero.protocolo.al_principio() && ahora > puntero.ultimo.mas(Duracion::desde_ms(SILENCIO_MS)) {
            puntero.protocolo.cortar();
        }
        puntero.ultimo = ahora;
        puntero.saludo = match (puntero.saludo, byte) {
            (0, 0xaa) if puntero.protocolo.al_principio() => 1,
            (1, 0x00) => 2,
            _ => 0,
        };
        puntero.protocolo.byte(byte, 1 + u16::from(n), salida);
    }

    fn drenar(&mut self, salida: &mut Salida) {
        for _ in 0..MAX_SEGUIDOS {
            match self.control.siguiente() {
                Some((Origen::Teclado, b)) => self.byte_teclado(b, salida),
                Some((Origen::Aux(n), b)) => self.byte_puntero(n, b, salida),
                None => break,
            }
        }
    }

    /// Lo que se conectó o se reinició mientras funcionaba, y lo que haya que contar.
    fn terminar(&mut self, salida: &mut Salida, cambios: &mut Cambios) {
        self.relevar(salida, cambios);
        for origen in core::mem::take(&mut self.por_reiniciar) {
            cambios.aparatos = true;
            let hecho = match origen {
                Origen::Teclado => {
                    let luces = self.teclado.as_ref().map_or(luz::BLOQ_NUM, |t| t.luces);
                    salida.push((0, Suceso::Perdidos));
                    self.teclado = None;
                    self.preparar_teclado(luces).map(|t| self.teclado = Some(t))
                }
                Origen::Aux(n) => {
                    let i = usize::from(n) % PUNTEROS;
                    salida.push((1 + u16::from(n), Suceso::Perdidos));
                    self.punteros[i] = None;
                    self.preparar_puntero(n).map(|p| self.punteros[i] = Some(p))
                }
            };
            match hecho.and_then(|()| self.control.enviar(origen, orden::ENCENDER)) {
                Ok(()) => cambios.notas.push(format!("{:?} PS/2 reiniciado", origen)),
                Err(f) => cambios.notas.push(format!("{:?} PS/2 no volvió a arrancar: {}", origen, f)),
            }
        }
        for nota in core::mem::take(&mut self.control.notas) {
            self.diario.anotar(nota.clone());
            cambios.notas.push(nota);
        }
    }

    /// Calla los punteros que ya se leen por SMBus y devuelve a PS/2 los que
    /// dejaron de leerse.
    fn relevar(&mut self, salida: &mut Salida, cambios: &mut Cambios) {
        for n in 0..PUNTEROS {
            let tomado = self.punteros[n].as_ref().is_some_and(|p| relevo::tomado(&p.protocolo.aparato().nombre));
            if tomado == self.relevados[n] {
                continue;
            }
            let origen = Origen::Aux(n as u8);
            self.relevados[n] = tomado;
            cambios.aparatos = true;
            if tomado {
                salida.push((1 + n as u16, Suceso::Perdidos));
                cambios.notas.push(match self.control.enviar(origen, orden::APAGAR) {
                    Ok(()) => format!("el puntero {} pasa de PS/2 a SMBus", n),
                    Err(f) => format!("el puntero {} pasa a SMBus, pero no se apagó su PS/2: {}", n, f),
                });
            } else {
                cambios.notas.push(format!("el puntero {} vuelve a PS/2", n));
                self.reiniciar_luego(origen);
            }
        }
    }

    fn periodo(&self) -> Duracion {
        let sin_aux = self.control.hay_aux && irq12::FUENTES.load(Ordering::Relaxed) == 0;
        Duracion::desde_ms(if self.irq.is_none() || sin_aux { SIN_INTERRUPCION_MS } else { RESPALDO_MS })
    }
}

/// Si lo que ahora dice el firmware cambia cómo se maneja el puntero.
fn cambia_el_puntero() -> bool {
    irq12::IDENTIFICADORES.tomar().iter().any(|i| i.starts_with("FLT"))
        || irq12::EQUIPO.tomar().as_ref().is_some_and(|(_, p)| ps2::lifebook::conocido(p) || ps2::alps::botones_aparte(p))
}

fn poner_luces(control: &mut Control, teclado: &mut Teclado, luces: u32) -> Result<(), Fallo> {
    let mut bits = 0u8;
    for (una, bit) in [(luz::BLOQ_DESPL, 1u8), (luz::BLOQ_NUM, 2), (luz::BLOQ_MAYUS, 4)] {
        if luces & una != 0 {
            bits |= bit;
        }
    }
    teclado.luces = luces;
    control.enviar(Origen::Teclado, orden::LUCES)?;
    control.enviar(Origen::Teclado, bits)
}

impl Comun for Principal {
    fn describir(&self) -> String {
        let mut d = self.control.describir();
        if let Some(t) = &self.teclado {
            d.push_str(&format!("; teclado {:02x}{:02x}, juego {}", t.identificador[0], t.identificador[1], t.juego));
        }
        for p in self.punteros.iter().flatten() {
            d.push_str("; ");
            d.push_str(&p.protocolo.aparato().nombre);
        }
        d
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.dormido = true;
        for n in 0..PUNTEROS {
            if self.punteros[n].is_some()
                && let Err(f) = self.control.enviar(Origen::Aux(n as u8), orden::APAGAR)
            {
                notas.push(format!("el puntero {} no se apagó: {}", n, f));
            }
        }
        if self.despertar {
            notas.push(String::from("el teclado PS/2 queda encendido para despertar al equipo"));
        } else {
            if self.teclado.is_some()
                && let Err(f) = self.control.enviar(Origen::Teclado, orden::APAGAR)
            {
                notas.push(format!("el teclado no se apagó: {}", f));
            }
            self.control.cerrar();
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.preparar()?;
        self.dormido = false;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: core::mem::take(&mut self.control.notas) })
    }
}

impl ControladorEntrada for Principal {
    fn aparatos(&self) -> Vec<InfoAparato> {
        let ruta = self.aparato.ruta();
        let mut lista = Vec::new();
        if self.teclado.is_some() {
            lista.push(InfoAparato {
                id: 0,
                clase: clase::TECLADO,
                nombre: String::from("teclado PS/2"),
                conexion: Conexion::Ps2,
                ruta: ruta.clone(),
                capacidades: Capacidades {
                    luces: luz::BLOQ_NUM | luz::BLOQ_MAYUS | luz::BLOQ_DESPL,
                    despierta: self.despierta,
                    ..Capacidades::default()
                },
                ..InfoAparato::default()
            });
        }
        for (n, (p, &relevado)) in (0u16..).zip(self.punteros.iter().zip(&self.relevados)) {
            let Some(p) = p else { continue };
            if relevado {
                continue;
            }
            let mut aparato = p.protocolo.aparato();
            aparato.id = 1 + n;
            aparato.conexion = Conexion::Ps2;
            aparato.ruta = format!("{}/aux{}", ruta, n);
            lista.push(aparato);
        }
        lista
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        // Un panel que se tomó antes de saber qué era o en qué equipo está.
        if numero == irq12::AVISO_IDENTIFICADORES && !self.dormido && cambia_el_puntero() {
            self.reiniciar_luego(Origen::Aux(0));
        }
        self.drenar(salida);
        if numero == AVISO_TECLADO
            && let Some(irq) = &self.irq
        {
            if let Err(e) = irq.confirmar() {
                cambios.notas.push(format!("no se confirmó la interrupción del teclado: {}", e.nombre()));
            }
            // Lo que llegó entre la lectura y la confirmación.
            self.drenar(salida);
        }
        self.terminar(salida, &mut cambios);
        cambios
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        if self.dormido {
            return None;
        }
        if self.control.hay_guardados() {
            return Some(Instante::ahora());
        }
        let consulta = self.consulta.mas(self.periodo());
        let saludo = self.punteros.iter().flatten().filter(|p| p.saludo == 2).map(|p| p.ultimo.mas(Duracion::desde_ms(SILENCIO_MS))).min();
        Some(saludo.map_or(consulta, |s| s.min(consulta)))
    }

    fn vencer(&mut self, ahora: Instante, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        self.consulta = ahora;
        self.drenar(salida);
        for n in 0..PUNTEROS {
            if let Some(p) = &mut self.punteros[n]
                && p.saludo == 2
                && ahora >= p.ultimo.mas(Duracion::desde_ms(SILENCIO_MS))
            {
                p.saludo = 0;
                self.reiniciar_luego(Origen::Aux(n as u8));
            }
        }
        self.terminar(salida, &mut cambios);
        cambios
    }

    fn fijar_luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        match self.teclado.as_mut() {
            Some(t) if aparato == 0 => poner_luces(&mut self.control, t, luces),
            _ => Err(Fallo::no_soportado("las luces de este aparato")),
        }
    }

    fn ajustar(&mut self, aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        let Some(n) = aparato.checked_sub(1).filter(|n| usize::from(*n) < PUNTEROS) else {
            return Err(Fallo::no_soportado("ese ajuste en el teclado"));
        };
        let Some(puntero) = self.punteros[usize::from(n)].as_mut() else {
            return Err(Fallo::ausente("ese puntero ya no está"));
        };
        let origen = Origen::Aux(n as u8);
        self.control.enviar(origen, orden::APAGAR)?;
        let identificadores = irq12::IDENTIFICADORES.tomar().clone();
        let hecho = puntero.protocolo.ajustar(&mut DeAparato { control: &mut self.control, origen, identificadores: &identificadores, equipo: None }, ajuste);
        puntero.protocolo.cortar();
        self.control.enviar(origen, orden::ENCENDER)?;
        hecho
    }

    fn permitir_despertar(&mut self, si: bool) -> Result<(), Fallo> {
        if self.teclado.is_none() {
            return Err(Fallo::ausente("no hay teclado PS/2 con el que despertar"));
        }
        self.aparato.despertar(si)?;
        self.despertar = si;
        Ok(())
    }
}

impl Drop for Principal {
    fn drop(&mut self) {
        *irq12::PRINCIPAL.tomar() = None;
        self.control.cerrar();
    }
}
