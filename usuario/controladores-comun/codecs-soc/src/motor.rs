//! La parte de un códec que es igual en todos: implementa `CodecSonido` sobre un
//! `Chip`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::{Paquete, modo_espera, senales};
use biblioteca::manija::Temporizador;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::sonido::{
    CodecSonido, Enlace, EnlaceDigital, Modo, Novedad, OrdenCanales, Presencia, Punto, Sentido, TipoEnlace, TipoPunto,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Avisos, Con, Fallo};
use soundwire::puerto;

use crate::acceso::Acceso;
use crate::chip::{Chip, Clavija, Entorno};

/// El aviso de su interrupción o de sus alertas.
const AVISO_IRQ: u32 = 0;
/// El aviso de lo que un chip dejó para más tarde.
const AVISO_TIEMPO: u32 = 1;
/// Fallos guardados como mucho.
const MAX_FALLOS: usize = 16;

#[derive(Clone, Copy, Default)]
struct Estado {
    volumen: u32,
    silencio: bool,
    enlace: Option<Enlace>,
    decimas: Option<i32>,
}

pub struct Codec {
    chip: Box<dyn Chip>,
    acceso: Acceso,
    entorno: Entorno,
    estados: Vec<Estado>,
    clavija: Option<Clavija>,
    fallos: Vec<String>,
    ausente: bool,
    suspendido: bool,
    interrupciones: bool,
    avisos: Avisos,
    reloj: Option<Temporizador>,
}

impl Codec {
    /// Arranca el chip y queda listo. La interrupción, si la hay, llega a `avisos`.
    pub fn nuevo(mut chip: Box<dyn Chip>, acceso: Acceso, mut entorno: Entorno, avisos: Avisos) -> Result<Codec, Fallo> {
        chip.arrancar(&acceso, &mut entorno).con(&chip.nombre())?;
        let estados = chip
            .puntos()
            .iter()
            .map(|p| Estado { volumen: if p.sentido == Sentido::Entrada { 100 } else { 70 }, ..Estado::default() })
            .collect();
        let mut interrupciones = false;
        let vinculada = if let Some(a) = acceso.soundwire() {
            a.avisar_alertas(&avisos, AVISO_IRQ)
        } else if let Some(a) = acceso.i2c() {
            a.vincular_interrupcion(&avisos, AVISO_IRQ)
        } else if let Some(a) = acceso.spi() {
            a.vincular_interrupcion(&avisos, AVISO_IRQ)
        } else {
            Ok(())
        };
        match vinculada {
            Ok(()) => interrupciones = true,
            Err(f) => entorno.diario.anotar(format!("sin interrupción: {}", f)),
        }
        let mut c = Codec {
            chip,
            acceso,
            entorno,
            estados,
            clavija: None,
            fallos: Vec::new(),
            ausente: false,
            suspendido: false,
            interrupciones,
            avisos,
            reloj: None,
        };
        c.leer_clavija();
        c.entorno.diario.anotar(format!("{} en {}", c.chip.nombre(), c.acceso.por_donde()));
        Ok(c)
    }

    fn fallo(&mut self, texto: String) {
        self.entorno.diario.avisar(texto.clone());
        if self.fallos.len() < MAX_FALLOS {
            self.fallos.push(texto);
        }
    }

    /// Arma el aviso de lo que el chip tenga pendiente.
    fn programar(&mut self) {
        let Some(ms) = self.chip.pendiente() else { return };
        if self.reloj.is_none() {
            match Temporizador::crear() {
                Ok(t) => self.reloj = Some(t),
                Err(e) => return self.fallo(format!("sin temporizador: {:?}", e)),
            }
        }
        let Some(reloj) = &self.reloj else { return };
        self.avisos.cancelar(AVISO_TIEMPO);
        let armado = reloj
            .armar(Instante::ahora().mas(Duracion::desde_ms(ms)).plazo(), 1_000_000)
            .map_err(|e| format!("{:?}", e))
            .and_then(|()| {
                self.avisos.observar(AVISO_TIEMPO, reloj, senales::VENCIDO, modo_espera::UNA_VEZ).map_err(|f| format!("{}", f))
            });
        if let Err(e) = armado {
            self.fallo(format!("armar el temporizador: {}", e));
        }
    }

    /// `true` si cambió.
    fn leer_clavija(&mut self) -> bool {
        match self.chip.clavija(&self.acceso) {
            Ok(c) => {
                let cambio = c != self.clavija;
                self.clavija = c;
                cambio
            }
            Err(f) => {
                self.fallo(format!("detección de clavija: {}", f));
                false
            }
        }
    }

    fn indice(&self, punto: u32) -> Result<usize, Fallo> {
        let i = punto as usize;
        if i < self.estados.len() {
            Ok(i)
        } else {
            Err(Fallo::protocolo(format!("el {} no tiene el punto {}", self.chip.nombre(), punto)))
        }
    }

    fn vivo(&self) -> Result<(), Fallo> {
        if self.suspendido {
            return Err(Fallo::nuevo(controlador::fallo::Causa::Suspendido, "el códec está suspendido"));
        }
        Ok(())
    }

    /// El puerto SoundWire del chip para ese punto: el que ponga la tarjeta o,
    /// si pone 0, el propio del chip.
    fn puerto_de(&self, i: usize, pedido: u8) -> Result<u8, Fallo> {
        let propio = self.chip.puntos().get(i).map(|p| p.puerto_sdw).unwrap_or(0);
        match if pedido != 0 { pedido } else { propio } {
            0 => Err(Fallo::protocolo(format!("el {} no dice qué puerto SoundWire lleva ese punto", self.chip.nombre()))),
            p => Ok(p),
        }
    }

    fn enganchar(&mut self, i: usize, enlace: &Enlace) -> Result<(), Fallo> {
        self.chip.configurar(&self.acceso, i, enlace, &mut self.entorno).con("configurar el enlace")?;
        if let EnlaceDigital::SoundWire(p) = &enlace.digital {
            let numero = self.puerto_de(i, p.puerto)?;
            let preparar = self.chip.prepara_puertos();
            let Some(a) = self.acceso.soundwire() else {
                return Err(Fallo::protocolo("un enlace SoundWire para un códec que no está en SoundWire"));
            };
            puerto::configurar(a, numero, p, preparar)?;
        }
        self.chip.activar(&self.acceso, i, true, &mut self.entorno).con("encender el camino")?;
        let e = self.estados.get(i).copied().unwrap_or_default();
        let d = self.chip.volumen(&self.acceso, i, e.volumen, e.silencio)?;
        if let Some(x) = self.estados.get_mut(i) {
            x.enlace = Some(*enlace);
            x.decimas = d;
        }
        self.programar();
        Ok(())
    }

    fn soltar(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(enlace) = self.estados.get(i).and_then(|e| e.enlace) else { return Ok(()) };
        if let Some(x) = self.estados.get_mut(i) {
            x.enlace = None;
        }
        let r = self.chip.activar(&self.acceso, i, false, &mut self.entorno).con("apagar el camino");
        if let EnlaceDigital::SoundWire(p) = &enlace.digital {
            let numero = self.puerto_de(i, p.puerto)?;
            if let Some(a) = self.acceso.soundwire() {
                puerto::apagar(a, numero, self.chip.prepara_puertos())?;
            }
        }
        r
    }

    fn presencia(&self, tipo: TipoPunto) -> Presencia {
        match (tipo, self.clavija) {
            (TipoPunto::Auriculares, Some(c)) => {
                if c.auriculares {
                    Presencia::Conectado
                } else {
                    Presencia::Desconectado
                }
            }
            (TipoPunto::Microfono, Some(c)) if self.chip.puntos().iter().any(|p| p.tipo == TipoPunto::Auriculares) => {
                if c.microfono {
                    Presencia::Conectado
                } else {
                    Presencia::Desconectado
                }
            }
            (TipoPunto::Altavoz | TipoPunto::Digital, _) => Presencia::Fijo,
            _ => Presencia::NoDetectable,
        }
    }
}

/// Los bits de `Modo` para las frecuencias y profundidades que se admiten.
fn mascara(admitidas: &[u32], tabla: &[u32]) -> u32 {
    tabla.iter().enumerate().filter(|(_, v)| admitidas.contains(v)).fold(0, |m, (i, _)| m | (1 << i))
}

impl Comun for Codec {
    fn describir(&self) -> String {
        let mut t = format!("{}, {}\n", self.chip.nombre(), self.acceso.por_donde());
        for (i, p) in self.chip.puntos().iter().enumerate() {
            let e = self.estados.get(i).copied().unwrap_or_default();
            t.push_str(&format!(
                "  {}: volumen {}{}{}\n",
                p.nombre,
                e.volumen,
                if e.silencio { " (silencio)" } else { "" },
                if e.enlace.is_some() { ", enlazado" } else { "" }
            ));
        }
        if !self.suspendido && !self.ausente {
            for &(nombre, r) in self.chip.registros_de_informe() {
                match self.acceso.leer(r) {
                    Ok(v) => t.push_str(&format!("  {} = {:#010x}\n", nombre, v)),
                    Err(f) => t.push_str(&format!("  {}: {}\n", nombre, f)),
                }
            }
        }
        if !self.interrupciones {
            t.push_str("  sin interrupción: la clavija solo se mira al abrir\n");
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.entorno.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.estados.len() {
            if let Err(f) = self.soltar(i) {
                notas.push(format!("al soltar el punto {}: {}", i, f));
            }
        }
        if let Err(f) = self.chip.apagar(&self.acceso) {
            notas.push(format!("al apagar: {}", f));
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.acceso.olvidar();
        self.chip.arrancar(&self.acceso, &mut self.entorno).con(&self.chip.nombre())?;
        self.suspendido = false;
        self.leer_clavija();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![format!("{} arrancado otra vez", self.chip.nombre())] })
    }
}

impl CodecSonido for Codec {
    fn enlace(&self) -> TipoEnlace {
        if self.acceso.soundwire().is_some() { TipoEnlace::SoundWire } else { TipoEnlace::I2s }
    }

    fn es_amplificador(&self) -> bool {
        self.chip.es_amplificador()
    }

    fn puntos(&self) -> Vec<Punto> {
        let admite = self.chip.admite();
        let frecuencias = mascara(admite.frecuencias, &controlador::familias::sonido::FRECUENCIAS);
        let profundidades = mascara(admite.profundidades, &controlador::familias::sonido::PROFUNDIDADES);
        // Un amplificador no tiene puntos propios: sigue a los de la tarjeta.
        if self.chip.es_amplificador() {
            return Vec::new();
        }
        self.chip
            .puntos()
            .iter()
            .enumerate()
            .map(|(i, p)| Punto {
                id: i as u32,
                sentido: p.sentido,
                tipo: p.tipo,
                nombre: String::from(p.nombre),
                presencia: self.presencia(p.tipo),
                utilizable: true,
                aviso: String::new(),
                detalle: format!("{} ({})", self.chip.nombre(), self.acceso.por_donde()),
                modos: vec![Modo { canales: u32::from(p.canales), frecuencias, profundidades }],
                orden: OrdenCanales::Wave,
                tope_directo: 48_000,
                recurso: None,
                latencia_us: 1_000,
                volumen_inicial: None,
                decimas_db: self.estados.get(i).and_then(|e| e.decimas),
                volumen_software: false,
                codec: 0,
                nodo: i as u16,
            })
            .collect()
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        if self.suspendido {
            return Ok(Vec::new());
        }
        Ok(if self.leer_clavija() { vec![Novedad::Puntos] } else { Vec::new() })
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.fijar_volumen(punto, volumen, silencio)
    }

    fn conectar(&mut self, punto: u32, enlace: &Enlace) -> Result<(), Fallo> {
        self.vivo()?;
        let i = self.indice(punto)?;
        self.soltar(i)?;
        self.enganchar(i, enlace)
    }

    fn desconectar(&mut self, punto: u32) -> Result<(), Fallo> {
        let i = self.indice(punto)?;
        self.soltar(i)
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.vivo()?;
        let i = self.indice(punto)?;
        let d = self.chip.volumen(&self.acceso, i, volumen, silencio)?;
        if let Some(e) = self.estados.get_mut(i) {
            e.volumen = volumen;
            e.silencio = silencio;
            e.decimas = d;
        }
        Ok(d)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        if self.suspendido {
            return Vec::new();
        }
        if numero == AVISO_TIEMPO {
            if let Err(f) = self.chip.reintentar(&self.acceso, &mut self.entorno) {
                self.fallo(format!("{}", f));
            }
            self.programar();
            return Vec::new();
        }
        if numero != AVISO_IRQ {
            return Vec::new();
        }
        if let Err(f) = self.chip.atender_interrupcion(&self.acceso, &mut self.entorno) {
            self.fallo(format!("interrupción: {}", f));
        }
        let cambio = self.leer_clavija();
        let confirmada = if let Some(a) = self.acceso.i2c() {
            a.confirmar_interrupcion()
        } else if let Some(a) = self.acceso.spi() {
            a.confirmar_interrupcion()
        } else {
            Ok(())
        };
        if let Err(f) = confirmada {
            self.fallo(format!("confirmar la interrupción: {}", f));
        }
        if cambio { vec![Novedad::Puntos] } else { Vec::new() }
    }
}
