//! Los puertos MIDI de una función USB: las interfaces MIDIStreaming, sus
//! cables (1.0) o bloques de terminales de grupo (2.0), y sus transferencias.
//!
//! Con MIDI 1.0 hay un puerto por cable. Con MIDI 2.0 (la alternativa con
//! `bcdMSC` 2.00, que se prefiere) hay un puerto traducido a bytes MIDI 1.0 por
//! grupo, y además uno que deja pasar los paquetes UMP tal cual (palabras de 32
//! bits, el byte bajo primero).
//!
//! Se lee del aparato solo mientras hay un puerto de entrada abierto. Nada
//! espera: lo que se manda se encola y, si el aparato no lo toma, `enviar`
//! acepta menos.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::avisos::Avisos;
use controlador::buses::usb::{AparatoUsb, Pedido, Transferencia, tipo};
use controlador::familias::sonido::PuertoMidi;
use controlador::{Causa, Fallo, espera};

use crate::descriptores::{Alterna, alternas};
use crate::flujo::{AUmp, Empaquetador, Ensamblador, Mensaje, de_paquete, de_ump, palabras};

const CLASE_AUDIO: u8 = 0x01;
const SUBCLASE_MIDI: u8 = 0x03;
const CS_INTERFAZ: u8 = 0x24;
const CS_PUNTO: u8 = 0x25;
/// `bDescriptorSubtype`: cabecera de la interfaz; `MS_GENERAL` y
/// `MS_GENERAL_2_0` de un punto.
const CABECERA: u8 = 0x01;
const GENERAL: u8 = 0x01;
const GENERAL_2: u8 = 0x02;
/// Los descriptores de bloques de terminales de grupo (MIDI 2.0, 5.4 y 6).
const CS_BLOQUES: u8 = 0x26;
const PEDIR_DESCRIPTOR: u8 = 0x06;

/// Lecturas encoladas en cada punto de entrada.
const LECTURAS: usize = 2;
/// Bytes en camino al aparato como mucho, por interfaz.
const MAX_EN_VUELO: usize = 4096;
/// Bytes recibidos sin recoger por puerto; lo más viejo se pierde.
const MAX_COLA: usize = 8192;
/// Fallos seguidos de un punto de entrada antes de dejar de leerlo.
const MAX_ERRORES: u32 = 8;
const PLAZO_CONTROL_MS: u32 = 1000;

struct Extremo {
    punto: u8,
    paquete: usize,
}

struct Interfaz {
    numero: u8,
    alternativa: u8,
    ump: bool,
    entrada: Option<Extremo>,
    salida: Option<Extremo>,
    leyendo: Vec<u64>,
    /// Lo que se está mandando y cuánto ocupa.
    mandando: Vec<(u64, usize)>,
    errores: u32,
    /// Palabras de un paquete UMP que todavía no llegó entero.
    resto: Vec<u32>,
}

impl Interfaz {
    fn en_vuelo(&self) -> usize {
        self.mandando.iter().map(|m| m.1).sum()
    }
}

#[derive(Clone, Copy)]
enum Clase {
    /// Cables de MIDI 1.0.
    Cable { entra: Option<u8>, sale: Option<u8> },
    /// Un grupo UMP traducido; `midi2`: su bloque habla MIDI 2.0.
    Grupo { grupo: u8, midi2: bool },
    Ump,
}

struct Puerto {
    interfaz: usize,
    clase: Clase,
    nombre: String,
    entrada: bool,
    salida: bool,
    abierto: bool,
    cola: VecDeque<u8>,
    ensamblador: Ensamblador,
    empaquetador: Empaquetador,
    a_ump: AUmp,
    /// Bytes de una palabra UMP a medio escribir.
    suelto: Vec<u8>,
}

impl Puerto {
    fn nuevo(interfaz: usize, clase: Clase, nombre: String, entrada: bool, salida: bool) -> Puerto {
        Puerto {
            interfaz,
            clase,
            nombre,
            entrada,
            salida,
            abierto: false,
            cola: VecDeque::new(),
            ensamblador: Ensamblador::default(),
            empaquetador: Empaquetador::default(),
            a_ump: AUmp::default(),
            suelto: Vec::new(),
        }
    }

    fn guardar(&mut self, bytes: &[u8]) {
        self.cola.extend(bytes);
        let sobran = self.cola.len().saturating_sub(MAX_COLA);
        self.cola.drain(..sobran);
    }
}

/// Lo que pasó al atender una transferencia.
#[derive(Default)]
pub struct Atendido {
    /// Los puertos a los que llegó algo.
    pub llegados: Vec<u32>,
    pub fallos: Vec<String>,
}

pub struct Midi {
    avisos: Avisos,
    aviso: u32,
    interfaces: Vec<Interfaz>,
    puertos: Vec<Puerto>,
    /// Lo que se hizo y lo que no se pudo, para el informe.
    diario: Vec<String>,
    dormido: bool,
}

/// Los `bGrpTrmBlkType`: bidireccional, solo entrada al aparato, solo salida.
const SOLO_AL_APARATO: u8 = 1;
const SOLO_DEL_APARATO: u8 = 2;

struct Bloque {
    id: u8,
    tipo: u8,
    primero: u8,
    cuantos: u8,
    protocolo: u8,
}

fn leer_bloques(aparato: &dyn AparatoUsb, interfaz: u8, alternativa: u8) -> Result<Vec<Bloque>, Fallo> {
    let pedido = Pedido {
        tipo: tipo::ESTANDAR | tipo::INTERFAZ,
        pedido: PEDIR_DESCRIPTOR,
        valor: u16::from(CS_BLOQUES) << 8 | u16::from(alternativa),
        indice: u16::from(interfaz),
    };
    let mut cabecera = [0u8; 5];
    let n = aparato.control_entrada(pedido, &mut cabecera, PLAZO_CONTROL_MS)?;
    if n < 5 || cabecera[1] != CS_BLOQUES {
        return Err(Fallo::protocolo(format!("la cabecera de los bloques MIDI 2.0 llegó mal: {:02x?}", &cabecera[..n.min(5)])));
    }
    let total = usize::from(u16::from_le_bytes([cabecera[3], cabecera[4]])).clamp(5, 4096);
    let mut todo = alloc::vec![0u8; total];
    let n = aparato.control_entrada(pedido, &mut todo, PLAZO_CONTROL_MS)?;
    todo.truncate(n);
    let mut bloques = Vec::new();
    let mut resto = todo.get(5..).unwrap_or_default();
    while let Some(&largo) = resto.first() {
        let largo = usize::from(largo);
        if largo < 2 || largo > resto.len() {
            break;
        }
        if largo >= 13 && resto[1] == CS_BLOQUES && resto[2] == GENERAL_2 {
            bloques.push(Bloque { id: resto[3], tipo: resto[4], primero: resto[5] & 0x0f, cuantos: resto[6], protocolo: resto[8] });
        }
        resto = &resto[largo..];
    }
    Ok(bloques)
}

fn es_midi2(a: &Alterna) -> bool {
    a.extra.iter().any(|d| d.len() >= 5 && d[1] == CS_INTERFAZ && d[2] == CABECERA && d[4] >= 2)
}

/// El punto de datos de ese sentido y la lista de su descriptor de clase.
fn extremo(a: &Alterna, entrada: bool, subtipo: u8) -> Option<(Extremo, Vec<u8>)> {
    // Bulk, o de interrupción en algunos aparatos viejos.
    let p = a.puntos.iter().find(|p| (p.direccion & 0x80 != 0) == entrada && p.atributos & 3 >= 2)?;
    let ids = p
        .extra
        .iter()
        .find(|d| d.len() >= 4 && d[1] == CS_PUNTO && d[2] == subtipo)
        .map(|d| d[4..].iter().take(usize::from(d[3])).copied().collect())
        // Sin descriptor de clase: un cable.
        .unwrap_or_else(|| alloc::vec![0]);
    let paquete = usize::from(p.paquete & 0x7ff).max(4);
    Some((Extremo { punto: p.direccion, paquete }, ids))
}

impl Midi {
    /// Toma las interfaces MIDIStreaming que haya entre las de la función.
    /// `aviso`: el número con que llegan las transferencias terminadas.
    pub fn nuevo(aparato: &mut dyn AparatoUsb, avisos: Avisos, aviso: u32) -> Midi {
        let mut midi = Midi { avisos, aviso, interfaces: Vec::new(), puertos: Vec::new(), diario: Vec::new(), dormido: false };
        let (_, configuracion) = aparato.descriptores();
        let propias: Vec<u8> = aparato.interfaces().iter().filter(|i| i.clase == CLASE_AUDIO && i.subclase == SUBCLASE_MIDI).map(|i| i.numero).collect();
        let todas = alternas(&configuracion);
        let mut hechas: Vec<u8> = Vec::new();
        for numero in propias {
            if hechas.contains(&numero) {
                continue;
            }
            hechas.push(numero);
            let suyas = || todas.iter().filter(|a| a.interfaz == numero && a.clase == CLASE_AUDIO && a.subclase == SUBCLASE_MIDI);
            if let Some(a) = suyas().find(|a| es_midi2(a)) {
                match midi.tomar_2(aparato, a) {
                    Ok(()) => continue,
                    Err(f) => midi.diario.push(format!("interfaz {}: MIDI 2.0 no sirve ({}); se usa MIDI 1.0", numero, f)),
                }
            }
            if let Some(a) = suyas().find(|a| !es_midi2(a)) {
                if let Err(f) = midi.tomar_1(aparato, a) {
                    midi.diario.push(format!("interfaz {}: {}", numero, f));
                }
            }
        }
        midi
    }

    fn poner_interfaz(&mut self, a: &Alterna, ump: bool, entrada: Option<Extremo>, salida: Option<Extremo>) -> usize {
        self.interfaces.push(Interfaz {
            numero: a.interfaz,
            alternativa: a.alternativa,
            ump,
            entrada,
            salida,
            leyendo: Vec::new(),
            mandando: Vec::new(),
            errores: 0,
            resto: Vec::new(),
        });
        self.interfaces.len() - 1
    }

    fn tomar_1(&mut self, aparato: &mut dyn AparatoUsb, a: &Alterna) -> Result<(), Fallo> {
        if a.alternativa != 0 {
            aparato.alternar(a.interfaz, a.alternativa)?;
        }
        let entrada = extremo(a, true, GENERAL);
        let salida = extremo(a, false, GENERAL);
        if entrada.is_none() && salida.is_none() {
            return Err(Fallo::protocolo("la interfaz MIDI no tiene puntos de datos"));
        }
        // El número de cable es el lugar del conector en la lista del punto.
        let cables_entrada = entrada.as_ref().map_or(0, |e| e.1.len().min(16));
        let cables_salida = salida.as_ref().map_or(0, |e| e.1.len().min(16));
        let i = self.poner_interfaz(a, false, entrada.map(|e| e.0), salida.map(|e| e.0));
        let cuantos = cables_entrada.max(cables_salida);
        for k in 0..cuantos {
            let nombre = if cuantos > 1 { format!("MIDI {}", k + 1) } else { String::from("MIDI") };
            let entra = (k < cables_entrada).then_some(k as u8);
            let sale = (k < cables_salida).then_some(k as u8);
            self.puertos.push(Puerto::nuevo(i, Clase::Cable { entra, sale }, nombre, entra.is_some(), sale.is_some()));
        }
        self.diario.push(format!("MIDI 1.0 en la interfaz {}: {} cables de entrada y {} de salida", a.interfaz, cables_entrada, cables_salida));
        Ok(())
    }

    fn tomar_2(&mut self, aparato: &mut dyn AparatoUsb, a: &Alterna) -> Result<(), Fallo> {
        let entrada = extremo(a, true, GENERAL_2);
        let salida = extremo(a, false, GENERAL_2);
        if entrada.is_none() && salida.is_none() {
            return Err(Fallo::protocolo("la alternativa MIDI 2.0 no tiene puntos de datos"));
        }
        let bloques = leer_bloques(aparato, a.interfaz, a.alternativa)?;
        aparato.alternar(a.interfaz, a.alternativa)?;
        // Los bloques que nombra cada punto.
        let de_entrada = entrada.as_ref().map(|e| e.1.clone()).unwrap_or_default();
        let de_salida = salida.as_ref().map(|e| e.1.clone()).unwrap_or_default();
        let i = self.poner_interfaz(a, true, entrada.map(|e| e.0), salida.map(|e| e.0));
        // Por grupo: si entra, si sale y si habla MIDI 2.0.
        let mut grupos = [(false, false, false); 16];
        for b in &bloques {
            let lee = de_entrada.contains(&b.id) && b.tipo != SOLO_AL_APARATO;
            let escribe = de_salida.contains(&b.id) && b.tipo != SOLO_DEL_APARATO;
            let desde = usize::from(b.primero);
            for g in grupos.iter_mut().skip(desde).take(usize::from(b.cuantos)) {
                g.0 |= lee;
                g.1 |= escribe;
                g.2 |= b.protocolo >= 0x11;
            }
        }
        for (grupo, &(entra, sale, midi2)) in grupos.iter().enumerate() {
            if entra || sale {
                let clase = Clase::Grupo { grupo: grupo as u8, midi2 };
                self.puertos.push(Puerto::nuevo(i, clase, format!("MIDI grupo {}", grupo + 1), entra, sale));
            }
        }
        let (e, s) = (self.interfaces[i].entrada.is_some(), self.interfaces[i].salida.is_some());
        self.puertos.push(Puerto::nuevo(i, Clase::Ump, String::from("MIDI UMP"), e, s));
        self.diario.push(format!("MIDI 2.0 en la interfaz {}: {} bloques de terminales de grupo", a.interfaz, bloques.len()));
        Ok(())
    }

    pub fn vacio(&self) -> bool {
        self.puertos.is_empty()
    }

    pub fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    pub fn puertos(&self) -> Vec<PuertoMidi> {
        self.puertos
            .iter()
            .enumerate()
            .map(|(k, p)| PuertoMidi { id: k as u32, nombre: p.nombre.clone(), entrada: p.entrada, salida: p.salida, ump: matches!(p.clase, Clase::Ump) })
            .collect()
    }

    fn puerto(&mut self, id: u32) -> Result<&mut Puerto, Fallo> {
        self.puertos.get_mut(id as usize).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay puerto MIDI {}", id)))
    }

    pub fn abrir(&mut self, aparato: &dyn AparatoUsb, id: u32) -> Result<(), Fallo> {
        let p = self.puerto(id)?;
        p.abierto = true;
        p.cola.clear();
        p.ensamblador = Ensamblador::default();
        p.empaquetador = Empaquetador::default();
        p.a_ump = AUmp::default();
        p.suelto.clear();
        let (i, entrada) = (p.interfaz, p.entrada);
        if entrada {
            self.interfaces[i].errores = 0;
            self.leer(aparato, i)?;
        }
        Ok(())
    }

    pub fn cerrar(&mut self, aparato: &dyn AparatoUsb, id: u32) {
        let Ok(p) = self.puerto(id) else { return };
        p.abierto = false;
        p.cola.clear();
        let i = p.interfaz;
        if !self.hay_quien_lea(i)
            && !self.interfaces[i].leyendo.is_empty()
            && let Some(e) = &self.interfaces[i].entrada
            && let Err(f) = aparato.cancelar(e.punto)
        {
            self.diario.push(format!("cancelar la lectura MIDI: {}", f));
        }
    }

    fn hay_quien_lea(&self, i: usize) -> bool {
        self.puertos.iter().any(|p| p.interfaz == i && p.abierto && p.entrada)
    }

    /// Completa las lecturas encoladas de la interfaz `i`.
    fn leer(&mut self, aparato: &dyn AparatoUsb, i: usize) -> Result<(), Fallo> {
        if self.dormido || !self.hay_quien_lea(i) || self.interfaces[i].errores >= MAX_ERRORES {
            return Ok(());
        }
        let Some((punto, paquete)) = self.interfaces[i].entrada.as_ref().map(|e| (e.punto, e.paquete)) else { return Ok(()) };
        while self.interfaces[i].leyendo.len() < LECTURAS {
            let id = aparato.encolar(punto, Transferencia::Leer(paquete), &self.avisos, self.aviso)?;
            self.interfaces[i].leyendo.push(id);
        }
        Ok(())
    }

    pub fn enviar(&mut self, aparato: &dyn AparatoUsb, id: u32, datos: &[u8]) -> Result<usize, Fallo> {
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el aparato está suspendido"));
        }
        // Lo que ya terminó deja lugar.
        self.sondear(aparato);
        let p = self.puertos.get_mut(id as usize).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay puerto MIDI {}", id)))?;
        if !p.salida || !p.abierto {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el puerto MIDI {} no está abierto para mandar", id)));
        }
        let i = p.interfaz;
        let Some((punto, paquete)) = self.interfaces[i].salida.as_ref().map(|e| (e.punto, e.paquete)) else {
            return Err(Fallo::no_soportado("mandar por una interfaz MIDI sin punto de salida"));
        };
        // Un byte puede ocupar hasta 8 (un mensaje de tiempo real en UMP de 2.0).
        let cabe = MAX_EN_VUELO.saturating_sub(self.interfaces[i].en_vuelo()) / 8;
        let tomados = datos.len().min(cabe);
        if tomados == 0 {
            return Ok(0);
        }
        let mut bytes = Vec::new();
        let mut mensajes: Vec<Mensaje> = Vec::new();
        match p.clase {
            Clase::Cable { sale, .. } => {
                let cable = sale.ok_or_else(|| Fallo::no_soportado("este puerto MIDI no tiene cable de salida"))?;
                for &b in &datos[..tomados] {
                    p.ensamblador.byte(b, &mut mensajes);
                }
                for &m in &mensajes {
                    p.empaquetador.mensaje(cable, m, &mut bytes);
                }
            }
            Clase::Grupo { grupo, midi2 } => {
                let mut palabras = Vec::new();
                for &b in &datos[..tomados] {
                    p.ensamblador.byte(b, &mut mensajes);
                }
                for &m in &mensajes {
                    p.a_ump.mensaje(grupo, midi2, m, &mut palabras);
                }
                bytes.extend(palabras.iter().flat_map(|w| w.to_le_bytes()));
            }
            Clase::Ump => {
                // Solo paquetes enteros, para no cortar uno entre dos mensajes.
                p.suelto.extend_from_slice(&datos[..tomados]);
                let mut enteros = 0;
                while let Some(w) = p.suelto.get(enteros..enteros + 4) {
                    let n = palabras(u32::from_le_bytes([w[0], w[1], w[2], w[3]])) * 4;
                    if enteros + n > p.suelto.len() {
                        break;
                    }
                    enteros += n;
                }
                bytes.extend(p.suelto.drain(..enteros));
            }
        }
        // Cada transferencia es de un paquete como mucho y no parte palabras.
        for trozo in bytes.chunks(paquete & !3) {
            let id = aparato.encolar(punto, Transferencia::Escribir(Vec::from(trozo), false), &self.avisos, self.aviso)?;
            self.interfaces[i].mandando.push((id, trozo.len()));
        }
        Ok(tomados)
    }

    pub fn recibir(&mut self, id: u32, destino: &mut Vec<u8>) -> Result<(), Fallo> {
        let p = self.puerto(id)?;
        destino.extend(p.cola.drain(..));
        Ok(())
    }

    fn llegaron(&mut self, i: usize, datos: &[u8], llegados: &mut Vec<u32>) {
        let ump = self.interfaces[i].ump;
        let puertos = &mut self.puertos;
        let mut poner = |clase_es: &dyn Fn(Clase) -> bool, bytes: &[u8]| {
            for (k, p) in puertos.iter_mut().enumerate() {
                if p.interfaz == i && p.abierto && p.entrada && clase_es(p.clase) && !bytes.is_empty() {
                    p.guardar(bytes);
                    if !llegados.contains(&(k as u32)) {
                        llegados.push(k as u32);
                    }
                }
            }
        };
        if !ump {
            for trozo in datos.chunks_exact(4) {
                let (cable, bytes) = de_paquete([trozo[0], trozo[1], trozo[2], trozo[3]]);
                poner(&|c| matches!(c, Clase::Cable { entra: Some(n), .. } if n == cable), &bytes);
            }
            return;
        }
        let resto = &mut self.interfaces[i].resto;
        resto.extend(datos.chunks_exact(4).map(|t| u32::from_le_bytes([t[0], t[1], t[2], t[3]])));
        let mut hecho = 0;
        while let Some(&w) = resto.get(hecho) {
            let n = palabras(w);
            let Some(paquete) = resto.get(hecho..hecho + n) else { break };
            hecho += n;
            let crudo: Vec<u8> = paquete.iter().flat_map(|w| w.to_le_bytes()).collect();
            poner(&|c| matches!(c, Clase::Ump), &crudo);
            // Los tipos 1 a 4 llevan grupo y tienen equivalente en bytes.
            if (1..=4).contains(&(w >> 28)) {
                let mut bytes = Vec::new();
                de_ump(paquete, &mut bytes);
                let grupo = (w >> 24) as u8 & 0x0f;
                poner(&|c| matches!(c, Clase::Grupo { grupo: g, .. } if g == grupo), &bytes);
            }
        }
        resto.drain(..hecho);
    }

    /// Recoge lo que haya terminado.
    pub fn sondear(&mut self, aparato: &dyn AparatoUsb) -> Atendido {
        let mut r = Atendido::default();
        for i in 0..self.interfaces.len() {
            self.recoger_mandado(aparato, i, &mut r);
            for id in self.interfaces[i].leyendo.clone() {
                match aparato.recoger(id) {
                    Err(f) if f.causa == Causa::Lleno => continue,
                    Ok(t) => {
                        self.interfaces[i].errores = 0;
                        let datos = t.datos.get(..t.largo).unwrap_or(&t.datos);
                        self.llegaron(i, datos, &mut r.llegados);
                    }
                    // La cancelación al cerrar o al dormir.
                    Err(f) if f.causa == Causa::Suspendido || f.causa == Causa::Ausente => {}
                    Err(f) => {
                        self.interfaces[i].errores += 1;
                        if f.causa == Causa::Rechazado
                            && let Some(e) = &self.interfaces[i].entrada
                            && let Err(d) = aparato.despejar(e.punto)
                        {
                            r.fallos.push(format!("despejar la entrada MIDI: {}", d));
                        }
                        if self.interfaces[i].errores >= MAX_ERRORES {
                            r.fallos.push(format!("la entrada MIDI de la interfaz {} dejó de leerse: {}", self.interfaces[i].numero, f));
                        }
                    }
                }
                self.interfaces[i].leyendo.retain(|&x| x != id);
            }
            if !aparato.ausente()
                && let Err(f) = self.leer(aparato, i)
            {
                r.fallos.push(format!("encolar la lectura MIDI: {}", f));
            }
        }
        r
    }

    fn recoger_mandado(&mut self, aparato: &dyn AparatoUsb, i: usize, r: &mut Atendido) {
        for (id, _) in self.interfaces[i].mandando.clone() {
            match aparato.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => continue,
                Ok(_) => {}
                Err(f) if f.causa == Causa::Suspendido || f.causa == Causa::Ausente => {}
                Err(f) => {
                    if f.causa == Causa::Rechazado
                        && let Some(e) = &self.interfaces[i].salida
                        && let Err(d) = aparato.despejar(e.punto)
                    {
                        r.fallos.push(format!("despejar la salida MIDI: {}", d));
                    }
                    r.fallos.push(format!("mandar MIDI: {}", f));
                }
            }
            self.interfaces[i].mandando.retain(|&x| x.0 != id);
        }
    }

    /// Cancela lo encolado y espera a que termine.
    pub fn suspender(&mut self, aparato: &dyn AparatoUsb) -> Vec<String> {
        self.dormido = true;
        let mut notas = Vec::new();
        for f in &self.interfaces {
            let puntos = [(f.entrada.as_ref(), f.leyendo.is_empty()), (f.salida.as_ref(), f.mandando.is_empty())];
            for (e, vacio) in puntos {
                if let Some(e) = e
                    && !vacio
                    && let Err(x) = aparato.cancelar(e.punto)
                {
                    notas.push(format!("cancelar el MIDI del punto {:#04x}: {}", e.punto, x));
                }
            }
        }
        let listo = espera::hasta(500_000, || {
            self.sondear(aparato);
            self.interfaces.iter().all(|f| f.leyendo.is_empty() && f.mandando.is_empty())
        });
        if !listo {
            notas.push(String::from("quedaron transferencias MIDI sin terminar al suspender"));
        }
        notas
    }

    pub fn reanudar(&mut self, aparato: &mut dyn AparatoUsb) -> Result<(), Fallo> {
        self.dormido = false;
        for i in 0..self.interfaces.len() {
            let (numero, alternativa) = (self.interfaces[i].numero, self.interfaces[i].alternativa);
            if alternativa != 0 {
                aparato.alternar(numero, alternativa)?;
            }
            self.interfaces[i].errores = 0;
            self.interfaces[i].resto.clear();
            self.leer(aparato, i)?;
        }
        Ok(())
    }

    pub fn describir(&self) -> String {
        let abiertos = self.puertos.iter().filter(|p| p.abierto).count();
        format!("{} puertos MIDI ({} abiertos)", self.puertos.len(), abiertos)
    }
}
