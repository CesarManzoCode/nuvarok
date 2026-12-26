//! La tarjeta que ve el servicio `sonido`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::avisos::Avisos;
use controlador::buses::usb::{AparatoUsb, TipoPunto, Transferencia};
use controlador::familias::Comun;
use controlador::familias::sonido::{
    Componente, Destino, Enlace, EnlaceDigital, FRECUENCIAS, FlujoAbierto, Formato, Novedad, PedidoFlujo, Posicion, Presencia,
    PuertoMidi, Punto, Reanudacion, Sentido, TarjetaSonido,
};
use controlador::modulo::Diario;
use controlador::{Causa, Con, Fallo, espera};
use usb_midi::Midi;
use usb_midi::descriptores::alternas;

use crate::armado::{self, PuntoPropio};
use crate::control::Canal;
use crate::flujo::{Bus, Flujo};
use crate::formato::{self as muestras, Codificacion};
use crate::mezclador;
use crate::modelo::{self, Alt, Control, Frecuencias, Sincronia, Version};
use crate::rarezas::{self, Rarezas};
use crate::v4;

const AVISO_RETIRO: u32 = 0;
const AVISO_ESTADO: u32 = 1;
const AVISO_MIDI: u32 = 2;
const AVISO_AUDIO: u32 = 3;

/// Cuánto conviene que la mezcla vaya por delante.
const ADELANTO_US: u32 = 40_000;
/// `AC_POWER_DOMAIN_CONTROL` (3.0) y `PD_POWER_STATE_CONTROL` (4.0).
const DOMINIO: u8 = 0x02;
const DOMINIO_4: u8 = 0x01;

struct Activo {
    flujo: Flujo,
    punto: usize,
    /// La alternativa está puesta y el reloj fijado.
    puesto: bool,
    /// Lo que corría al dormir.
    corria: bool,
    /// La captura que se abre solo para marcar el ritmo de esta reproducción.
    marca: Option<Box<Flujo>>,
}

struct Tarjeta {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    rarezas: Rarezas,
    version: Version,
    control_if: u8,
    control: Control,
    alts: Vec<Alt>,
    /// Las frecuencias de cada alternativa (bits de `FRECUENCIAS`).
    mascaras: Vec<u32>,
    puntos: Vec<PuntoPropio>,
    flujos: Vec<Activo>,
    /// Transferencias canceladas que faltan por recoger.
    sueltos: Vec<u64>,
    midi: Midi,
    midi_abiertos: Vec<u32>,
    /// El punto de interrupción de estado y su lectura en vuelo.
    estado: Option<(u8, usize)>,
    lectura: Option<u64>,
    siguiente: u32,
    fallos: Vec<String>,
    ahorrando: bool,
    dormida: bool,
}

pub fn armar(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos, mut diario: Diario) -> Result<Componente, Fallo> {
    let ac = aparato
        .interfaces()
        .into_iter()
        .find(|i| i.clase == modelo::CLASE_AUDIO && i.subclase == modelo::CONTROL)
        .ok_or_else(|| Fallo::protocolo("la función no trae su interfaz AudioControl"))?;
    let (version, control_if) = (modelo::version(ac.protocolo), ac.numero);
    let rarezas = Rarezas::de(aparato.fabricante(), aparato.producto());
    match rarezas::preparar_modelo(&*aparato) {
        Ok(true) => diario.anotar("registros de arranque del modelo escritos"),
        Ok(false) => {}
        Err(f) => diario.avisar(format!("los registros de arranque del modelo: {}", f)),
    }
    let todas = alternas(&aparato.descriptores().1);
    let propia = todas
        .iter()
        .find(|a| a.interfaz == control_if && a.alternativa == ac.alternativa)
        .ok_or_else(|| Fallo::protocolo("la interfaz AudioControl no está en la configuración"))?;
    // En 4.0 los descriptores no están en la configuración: se piden.
    let mut control = if version == Version::V4 { Control::default() } else { modelo::leer_control(version, propia) };
    armado::tomar_interfaces(&mut *aparato, version, &control, control_if, &todas, &mut diario);

    let interfaces = aparato.interfaces();
    let velocidad = aparato.velocidad();
    let de_streaming = todas.iter().filter(|a| {
        a.alternativa != 0
            && a.clase == modelo::CLASE_AUDIO
            && a.subclase == modelo::STREAMING
            && interfaces.iter().any(|i| i.numero == a.interfaz)
    });
    let mut alts = Vec::new();
    if version == Version::V4 {
        let canal = Canal { aparato: &*aparato, version, interfaz: control_if, rarezas: &rarezas, pin: 0 };
        let propias: Vec<_> = de_streaming.collect();
        (control, alts) = v4::leer(&canal, velocidad, &interfaces, propia, &propias, &mut diario)?;
    } else {
        for a in de_streaming {
            match modelo::leer_alt(version, velocidad, &interfaces, a) {
                Some(mut alt) => {
                    if version == Version::V3 {
                        let canal = Canal { aparato: &*aparato, version, interfaz: control_if, rarezas: &rarezas, pin: 0 };
                        match canal.canales_del_grupo(alt.cluster) {
                            Ok(n) => alt.canales = n,
                            Err(f) => diario.avisar(format!("interfaz {} alternativa {}: {}", a.interfaz, a.alternativa, f)),
                        }
                    }
                    if alt.canales > 0 {
                        alts.push(alt);
                    }
                }
                None => diario.anotar(format!("interfaz {} alternativa {}: formato que no se sabe usar", a.interfaz, a.alternativa)),
            }
        }
    }

    let midi = Midi::nuevo(&mut *aparato, avisos.duplicar()?, AVISO_MIDI);
    for linea in midi.diario() {
        diario.anotar(linea);
    }
    aparato.avisar_retiro(&avisos, AVISO_RETIRO)?;
    let estado = ac
        .puntos
        .iter()
        .find(|p| p.tipo == TipoPunto::Interrupcion && p.es_entrada())
        .map(|p| (p.direccion, p.bytes_por_intervalo().max(1)));

    let mut t = Tarjeta {
        aparato,
        avisos,
        diario,
        rarezas,
        version,
        control_if,
        control,
        alts,
        mascaras: Vec::new(),
        puntos: Vec::new(),
        flujos: Vec::new(),
        sueltos: Vec::new(),
        midi,
        midi_abiertos: Vec::new(),
        estado,
        lectura: None,
        siguiente: 1,
        fallos: Vec::new(),
        ahorrando: false,
        dormida: false,
    };
    t.encender_dominios();
    let canal = Canal { aparato: &*t.aparato, version: t.version, interfaz: t.control_if, rarezas: &t.rarezas, pin: 0 };
    t.mascaras = t.alts.iter().map(|a| armado::frecuencias(&canal, &t.control, a)).collect();
    t.puntos = armado::puntos(&canal, &t.control, &t.alts, &t.mascaras, &mut t.diario);
    // Una interfaz AudioControl sin audio propio (la de un aparato solo MIDI)
    // queda como tarjeta sin puntos.
    if t.puntos.is_empty() && t.midi.vacio() && !t.alts.is_empty() {
        return Err(Fallo::no_soportado("ninguna de sus alternativas de audio se puede usar"));
    }
    t.leer_estado();
    Ok(Componente::Tarjeta(Box::new(t)))
}

fn sin_flujo() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "ese flujo de audio no existe")
}

impl Tarjeta {
    fn canal(&self) -> Canal<'_> {
        Canal { aparato: &*self.aparato, version: self.version, interfaz: self.control_if, rarezas: &self.rarezas, pin: 0 }
    }

    fn encender_dominios(&mut self) {
        let mut espera_us = 0;
        for k in 0..self.control.dominios.len() {
            let Some(d) = self.control.dominios.get(k) else { break };
            let (id, recuperacion) = (d.id, d.recuperacion_us);
            let mando = if self.version == Version::V4 { DOMINIO_4 } else { DOMINIO };
            let r = self.canal().fijar(mando, 0, id, &[0]);
            match r {
                Ok(()) => espera_us = espera_us.max(recuperacion),
                Err(f) => self.diario.avisar(format!("encender el dominio de alimentación {}: {}", id, f)),
            }
        }
        if espera_us > 0 {
            espera::pausa_us(u64::from(espera_us.min(1_000_000)));
        }
    }

    fn leer_estado(&mut self) {
        let Some((punto, largo)) = self.estado else { return };
        if self.lectura.is_some() {
            return;
        }
        match self.aparato.encolar(punto, Transferencia::Leer(largo), &self.avisos, AVISO_ESTADO) {
            Ok(id) => self.lectura = Some(id),
            Err(f) => self.diario.avisar(format!("leer los avisos de estado: {}", f)),
        }
    }

    fn dejar_estado(&mut self) {
        let Some((punto, _)) = self.estado else { return };
        if let Some(id) = self.lectura.take() {
            let _ = self.aparato.cancelar(punto);
            if matches!(self.aparato.recoger(id), Err(f) if f.causa == Causa::Lleno) {
                self.sueltos.push(id);
            }
        }
    }

    /// Algo cambió en el aparato (un conector, un mando): se vuelve a preguntar.
    fn releer(&mut self) -> bool {
        let canal = Canal { aparato: &*self.aparato, version: self.version, interfaz: self.control_if, rarezas: &self.rarezas, pin: 0 };
        let mut cambio = false;
        for p in &mut self.puntos {
            let extremo = p.ruta.as_ref().map(|r| r.extremo);
            if let Some(hay) = extremo.and_then(|e| mezclador::enchufado(&canal, &self.control, e)) {
                let nueva = if hay { Presencia::Conectado } else { Presencia::Desconectado };
                cambio |= p.punto.presencia != nueva;
                p.punto.presencia = nueva;
            }
            // Solo lo que ya se fijó: antes no hay con qué comparar.
            if p.punto.decimas_db.is_some()
                && let Some(db) = p.mandos.as_ref().and_then(|m| m.leer_db(&canal))
            {
                cambio |= p.punto.decimas_db != Some(db);
                p.punto.decimas_db = Some(db);
            }
        }
        cambio
    }

    // --- Flujos ---

    fn indice(&self, flujo: u32) -> Option<usize> {
        self.flujos.iter().position(|a| a.flujo.id == flujo)
    }

    /// La fuente de reloj de una alternativa (2.0 y 3.0).
    fn reloj(&self, alt: &Alt) -> Option<(u16, u32, u32)> {
        if self.version == Version::V1 {
            return None;
        }
        self.canal().fuente_de_reloj(&self.control, armado::reloj_de(&self.control, alt.terminal)).ok()
    }

    /// Pone la frecuencia y la alternativa.
    fn poner(&mut self, alt: &Alt, hz: u32) -> Result<(), Fallo> {
        if self.version != Version::V1 {
            let reloj = armado::reloj_de(&self.control, alt.terminal);
            let canal = self.canal();
            let (fuente, num, den) = canal.fuente_de_reloj(&self.control, reloj)?;
            let del_reloj = (u64::from(hz) * u64::from(den) / u64::from(num.max(1))) as u32;
            canal.poner_reloj(&self.control, fuente, del_reloj)?;
        }
        if self.rarezas.tiene(rarezas::DESDE_CERO) {
            self.aparato.alternar(alt.interfaz, 0).con("volver a la alternativa 0")?;
            self.rarezas.tras_alternativa();
        }
        self.aparato.alternar(alt.interfaz, alt.alternativa).con("abrir la alternativa de audio")?;
        self.rarezas.tras_alternativa();
        if self.version == Version::V1 {
            let varias = !matches!(&alt.frecuencias, Frecuencias::Lista(l) if l.len() == 1);
            if alt.fija_frecuencia || self.rarezas.tiene(rarezas::FRECUENCIA_SIEMPRE) {
                let r = self.canal().poner_frecuencia_punto(alt.datos.direccion, hz);
                // Con una sola frecuencia, que no se deje fijar no importa.
                if varias {
                    r?;
                }
            }
        }
        Ok(())
    }

    /// Deja la interfaz sin ancho de banda reservado, si nadie más la usa.
    fn soltar(&mut self, interfaz: u8) {
        let ocupada = self
            .flujos
            .iter()
            .any(|a| (a.puesto && a.flujo.alt.interfaz == interfaz) || a.marca.as_ref().is_some_and(|m| m.alt.interfaz == interfaz));
        if !ocupada
            && !self.aparato.ausente()
            && let Err(f) = self.aparato.alternar(interfaz, 0)
        {
            self.fallos.push(format!("cerrar la interfaz de audio {}: {}", interfaz, f));
        }
    }

    fn quitar_marca(&mut self, k: usize) {
        let Some(mut m) = self.flujos.get_mut(k).and_then(|a| a.marca.take()) else { return };
        self.sueltos.extend(m.detener(&*self.aparato));
        self.soltar(m.alt.interfaz);
    }

    /// La captura que marca el ritmo de una reproducción, si la necesita.
    fn captura_de(&self, alt: &Alt) -> Option<usize> {
        let entrada = |a: &&Alt| a.datos.direccion & 0x80 != 0;
        if let Some((punto, interfaz)) = self.rarezas.captura_de_ritmo {
            return self.alts.iter().position(|a| a.datos.direccion == punto && a.interfaz == interfaz);
        }
        let forzada = self.rarezas.tiene(rarezas::RETRO_IMPLICITA);
        if alt.datos.sincronia != Sincronia::Asincrona || (alt.retro.is_some() && !forzada) {
            return None;
        }
        self.alts
            .iter()
            .position(|a| entrada(&a) && a.interfaz != alt.interfaz && (a.datos.implicito || forzada))
    }

    /// Cada reproducción que sigue a una captura: si ya hay una corriendo en esa
    /// interfaz se usa; si no, se abre una propia.
    fn ajustar_marcas(&mut self) {
        for k in 0..self.flujos.len() {
            let Some(a) = self.flujos.get(k) else { break };
            if a.flujo.sentido != Sentido::Salida {
                continue;
            }
            let interfaz = self.captura_de(&a.flujo.alt).and_then(|c| self.alts.get(c)).map(|c| c.interfaz);
            let Some(interfaz) = interfaz else { continue };
            let corre = a.flujo.corriendo && !self.dormida;
            let ajena = self
                .flujos
                .iter()
                .any(|b| b.flujo.sentido == Sentido::Entrada && b.flujo.alt.interfaz == interfaz && b.flujo.corriendo);
            let tiene = self.flujos.get(k).is_some_and(|a| a.marca.is_some());
            if tiene && (!corre || ajena) {
                self.quitar_marca(k);
            } else if !tiene && corre && !ajena {
                if let Err(f) = self.poner_marca(k) {
                    self.fallos.push(format!("la captura que marca el ritmo: {}", f));
                }
            }
            let implicito = corre && (ajena || self.flujos.get(k).is_some_and(|a| a.marca.is_some()));
            if let Some(a) = self.flujos.get_mut(k) {
                a.flujo.implicito = implicito;
            }
        }
    }

    fn poner_marca(&mut self, k: usize) -> Result<(), Fallo> {
        let Some(a) = self.flujos.get(k) else { return Ok(()) };
        let (hz, salida) = (a.flujo.hz, a.flujo.alt.clone());
        let Some(elegida) = self.captura_de(&salida) else { return Ok(()) };
        let Some(marca) = self.alts.get(elegida) else { return Ok(()) };
        let interfaz = marca.interfaz;
        // Una captura abierta y parada en esa interfaz ya dice qué alternativa.
        let abierta = self.flujos.iter().find(|b| b.flujo.sentido == Sentido::Entrada && b.flujo.alt.interfaz == interfaz);
        let marca = match abierta {
            Some(b) => b.flujo.alt.clone(),
            None => {
                // La primera de esa interfaz que admita la frecuencia.
                let bit = FRECUENCIAS.iter().position(|&f| f == hz).map_or(0, |n| 1 << n);
                self.alts
                    .iter()
                    .zip(&self.mascaras)
                    .find(|(x, m)| x.interfaz == interfaz && x.datos.direccion & 0x80 != 0 && *m & bit != 0)
                    .map(|(x, _)| x.clone())
                    .ok_or_else(|| Fallo::no_soportado("capturar a la frecuencia de la reproducción"))?
            }
        };
        self.poner(&marca, hz)?;
        let formato = Formato { frecuencia: hz, bits: 32, canales: u32::from(marca.canales) };
        let mut flujo = Flujo::nuevo(0, Sentido::Entrada, marca, formato);
        let bus = Bus { aparato: &*self.aparato, avisos: &self.avisos, aviso: AVISO_AUDIO };
        flujo.iniciar(&bus)?;
        if let Some(a) = self.flujos.get_mut(k) {
            a.marca = Some(Box::new(flujo));
        }
        Ok(())
    }

    /// Recoge todo lo terminado y reparte las cuentas de las capturas. Devuelve
    /// los flujos que avanzaron.
    fn cosechar(&mut self) -> Vec<u32> {
        let bus = Bus { aparato: &*self.aparato, avisos: &self.avisos, aviso: AVISO_AUDIO };
        let mut avanzaron = Vec::new();
        // Por interfaz de captura: las cuentas y su ritmo de paquetes.
        let mut cuentas: Vec<(u8, u32, Vec<u32>)> = Vec::new();
        for a in &mut self.flujos {
            if a.flujo.cosechar(&bus) || a.flujo.averia.is_some() {
                avanzaron.push(a.flujo.id);
            }
            let propia = a.flujo.tomar_cuentas();
            if a.flujo.sentido == Sentido::Entrada && !propia.is_empty() {
                cuentas.push((a.flujo.alt.interfaz, a.flujo.alt.datos.por_segundo, propia));
            }
            if let Some(m) = &mut a.marca {
                m.cosechar(&bus);
                // Lo capturado solo para el ritmo se tira.
                let mut nada = Vec::new();
                m.leer(&mut nada);
                let suyas = m.tomar_cuentas();
                if !suyas.is_empty() {
                    cuentas.push((m.alt.interfaz, m.alt.datos.por_segundo, suyas));
                }
            }
        }
        for k in 0..self.flujos.len() {
            let Some(a) = self.flujos.get(k).filter(|a| a.flujo.implicito) else { continue };
            let interfaz = self.captura_de(&a.flujo.alt).and_then(|c| self.alts.get(c)).map(|c| c.interfaz);
            if let Some((_, ritmo, c)) = cuentas.iter().find(|x| Some(x.0) == interfaz)
                && let Some(a) = self.flujos.get_mut(k)
            {
                a.flujo.seguir(c, *ritmo);
            }
        }
        avanzaron
    }

    /// Para un flujo y suelta su interfaz.
    fn parar(&mut self, k: usize) {
        let Some(a) = self.flujos.get_mut(k) else { return };
        self.sueltos.extend(a.flujo.detener(&*self.aparato));
        a.puesto = false;
        let interfaz = a.flujo.alt.interfaz;
        self.quitar_marca(k);
        self.soltar(interfaz);
        self.ajustar_marcas();
    }

    fn elegir_alt(&self, p: &PuntoPropio, f: Formato) -> Option<usize> {
        let bit = FRECUENCIAS.iter().position(|&x| x == f.frecuencia).map(|n| 1u32 << n)?;
        let bits_de = |k: usize| {
            self.alts.get(k).map(|a| match a.muestra.codificacion {
                Codificacion::Flotante => 32,
                _ if p.comprimido => 16,
                _ => a.muestra.bits,
            })
        };
        let candidatas = p.alts.iter().copied().filter(|&k| {
            self.alts.get(k).is_some_and(|a| u32::from(a.canales) == f.canales) && self.mascaras.get(k).is_some_and(|m| m & bit != 0)
        });
        // La de menos bits que no recorte; si no, la de más.
        candidatas.min_by_key(|&k| {
            let b = bits_de(k).unwrap_or(0);
            if b >= f.bits { (0, b - f.bits) } else { (1, f.bits - b) }
        })
    }

    fn poner_volumen(&mut self, punto: u32, volumen: u32, silencio: bool, ruta: bool) -> Result<Option<i32>, Fallo> {
        let canal = Canal { aparato: &*self.aparato, version: self.version, interfaz: self.control_if, rarezas: &self.rarezas, pin: 0 };
        let p = self.puntos.iter_mut().find(|p| p.punto.id == punto).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese punto no existe"))?;
        (p.volumen, p.silencio) = (volumen, silencio);
        let (Some(r), Some(m)) = (&p.ruta, &p.mandos) else { return Ok(None) };
        if ruta {
            for aviso in mezclador::preparar(&canal, &self.control, r, m) {
                self.diario.avisar(aviso);
            }
        }
        // El comprimido no admite atenuación: pasa entero o se calla.
        let pedido = if p.comprimido { 100 } else { volumen };
        let db = m.poner(&canal, pedido, silencio)?;
        p.punto.decimas_db = db;
        Ok(db)
    }
}

impl Comun for Tarjeta {
    fn describir(&self) -> String {
        let (fabricante, producto, _) = self.aparato.textos();
        let version = match self.version {
            Version::V1 => "1.0",
            Version::V2 => "2.0",
            Version::V3 => "3.0",
            Version::V4 => "4.0",
        };
        let midi = if self.midi.vacio() { String::new() } else { format!("; {}", self.midi.describir()) };
        format!(
            "{} {} ({:04x}:{:04x}), USB Audio {}, {} puntos{}",
            fabricante,
            producto,
            self.aparato.fabricante(),
            self.aparato.producto(),
            version,
            self.puntos.len(),
            midi
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.dormida = true;
        for k in 0..self.flujos.len() {
            let Some(a) = self.flujos.get_mut(k) else { break };
            a.corria = a.flujo.corriendo;
            a.flujo.en_espera = true;
            self.sueltos.extend(a.flujo.detener(&*self.aparato));
            a.puesto = false;
            let interfaz = a.flujo.alt.interfaz;
            self.quitar_marca(k);
            self.soltar(interfaz);
        }
        notas.append(&mut self.fallos);
        self.dejar_estado();
        notas.extend(self.midi.suspender(&*self.aparato));
        // Falla si el servicio USB usa otra función del mismo aparato: entonces
        // duerme con el equipo.
        if let Err(f) = self.aparato.suspender(false) {
            notas.push(format!("no se suspendió el aparato: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.ahorrando = false;
        self.aparato.reanudar()?;
        self.midi.reanudar(&mut *self.aparato)?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl TarjetaSonido for Tarjeta {
    fn puntos(&self) -> Vec<Punto> {
        self.puntos.iter().map(|p| p.punto.clone()).collect()
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        let cambio = self.releer();
        Ok(if cambio { Vec::from([Novedad::Puntos]) } else { Vec::new() })
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.poner_volumen(punto, volumen, silencio, true)
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        self.poner_volumen(punto, volumen, silencio, false)
    }

    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        let Destino::Punto(punto) = pedido.destino else {
            return Err(Fallo::no_soportado("un aparato USB Audio no tiene códecs aparte"));
        };
        let f = pedido.formato;
        let (k, p) = self
            .puntos
            .iter()
            .enumerate()
            .find(|(_, p)| p.punto.id == punto && p.punto.sentido == pedido.sentido)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese punto no existe"))?;
        let elegida = self
            .elegir_alt(p, f)
            .and_then(|n| self.alts.get(n))
            .ok_or_else(|| Fallo::no_soportado(&format!("{} Hz, {} bits, {} canales", f.frecuencia, f.bits, f.canales)))?
            .clone();
        if self.flujos.iter().any(|a| a.flujo.alt.interfaz == elegida.interfaz) {
            return Err(Fallo::nuevo(Causa::Lleno, "esa interfaz de audio ya tiene un flujo abierto"));
        }
        // Los que comparten reloj van a la misma frecuencia.
        let reloj = self.reloj(&elegida);
        let pareja = self.captura_de(&elegida).and_then(|c| self.alts.get(c)).map(|c| c.interfaz);
        for otro in &self.flujos {
            let comparte = (reloj.is_some() && self.reloj(&otro.flujo.alt).map(|r| r.0) == reloj.map(|r| r.0))
                || pareja == Some(otro.flujo.alt.interfaz)
                || self.captura_de(&otro.flujo.alt).and_then(|c| self.alts.get(c)).is_some_and(|c| c.interfaz == elegida.interfaz);
            if comparte && otro.flujo.hz != f.frecuencia {
                return Err(Fallo::nuevo(
                    Causa::Lleno,
                    format!("el reloj del aparato ya corre a {} Hz por otro flujo", otro.flujo.hz),
                ));
            }
        }
        // Una captura propia en esta interfaz le deja el sitio al flujo nuevo.
        for n in 0..self.flujos.len() {
            if self.flujos.get(n).is_some_and(|a| a.marca.as_ref().is_some_and(|m| m.alt.interfaz == elegida.interfaz)) {
                self.quitar_marca(n);
            }
        }
        self.poner(&elegida, f.frecuencia)?;
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        let flujo = Flujo::nuevo(id, pedido.sentido, elegida, f);
        let latencia_us = flujo.latencia_us();
        self.flujos.push(Activo { flujo, punto: k, puesto: true, corria: false, marca: None });
        Ok(FlujoAbierto {
            flujo: id,
            enlace: Enlace { formato: f, digital: EnlaceDigital::Interno },
            adelanto_us: ADELANTO_US,
            latencia_us,
        })
    }

    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        match self.indice(flujo).and_then(|k| self.flujos.get_mut(k)) {
            Some(a) => a.flujo.escribir(datos),
            None => 0,
        }
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        match self.indice(flujo).and_then(|k| self.flujos.get_mut(k)) {
            Some(a) => a.flujo.leer(destino),
            None => 0,
        }
    }

    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo> {
        let k = self.indice(flujo).ok_or_else(sin_flujo)?;
        let Some(a) = self.flujos.get(k) else { return Err(sin_flujo()) };
        if a.flujo.corriendo {
            return Ok(());
        }
        if !a.puesto {
            let (alt, hz) = (a.flujo.alt.clone(), a.flujo.hz);
            // Si la captura propia de otro flujo ocupa esta interfaz, se quita.
            for n in 0..self.flujos.len() {
                if self.flujos.get(n).is_some_and(|x| x.marca.as_ref().is_some_and(|m| m.alt.interfaz == alt.interfaz)) {
                    self.quitar_marca(n);
                }
            }
            self.poner(&alt, hz)?;
        }
        let bus = Bus { aparato: &*self.aparato, avisos: &self.avisos, aviso: AVISO_AUDIO };
        let Some(a) = self.flujos.get_mut(k) else { return Err(sin_flujo()) };
        a.puesto = true;
        a.flujo.iniciar(&bus)?;
        self.ajustar_marcas();
        Ok(())
    }

    fn detener(&mut self, flujo: u32) {
        if let Some(k) = self.indice(flujo) {
            self.parar(k);
        }
    }

    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo> {
        self.cosechar();
        let a = self.indice(flujo).and_then(|k| self.flujos.get(k)).ok_or_else(sin_flujo)?;
        match &a.flujo.averia {
            Some(f) => Err(f.clone()),
            None => Ok(a.flujo.posicion()),
        }
    }

    fn cerrar_flujo(&mut self, flujo: u32) {
        if let Some(k) = self.indice(flujo) {
            self.parar(k);
            self.flujos.remove(k);
            self.ajustar_marcas();
        }
    }

    fn describir_flujo(&self, flujo: u32) -> String {
        let Some(a) = self.indice(flujo).and_then(|k| self.flujos.get(k)) else { return String::new() };
        let alt = &a.flujo.alt;
        let ritmo = if a.flujo.implicito {
            "ritmo de su captura"
        } else {
            match (alt.datos.sincronia, alt.retro.is_some()) {
                (Sincronia::Asincrona, true) => "asíncrono con retroalimentación",
                (Sincronia::Asincrona, false) => "asíncrono",
                (Sincronia::Adaptativa, _) => "adaptativo",
                (Sincronia::Sincrona, _) => "síncrono",
                (Sincronia::Ninguna, _) => "sin sincronía declarada",
            }
        };
        let punto = self.puntos.get(a.punto).map_or("", |p| p.punto.nombre.as_str());
        format!(
            "{}: interfaz {} alternativa {}, {} bits en {} bytes ({} en el servicio), {}",
            punto,
            alt.interfaz,
            alt.alternativa,
            alt.muestra.bits,
            alt.muestra.hueco,
            muestras::ancho(a.flujo.formato.bits),
            ritmo
        )
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Novedad> {
        let id = paquete.datos[0];
        if let Some(k) = self.sueltos.iter().position(|&s| s == id) {
            if !matches!(self.aparato.recoger(id), Err(f) if f.causa == Causa::Lleno) {
                self.sueltos.swap_remove(k);
            }
            return Vec::new();
        }
        match numero {
            AVISO_AUDIO => self.cosechar().into_iter().map(Novedad::Flujo).collect(),
            AVISO_ESTADO => {
                if self.lectura != Some(id) {
                    return Vec::new();
                }
                let r = self.aparato.recoger(id);
                if matches!(&r, Err(f) if f.causa == Causa::Lleno) {
                    return Vec::new();
                }
                self.lectura = None;
                match r {
                    Ok(_) => {
                        let cambio = self.releer();
                        self.leer_estado();
                        if cambio { Vec::from([Novedad::Puntos]) } else { Vec::new() }
                    }
                    Err(f) if f.causa == Causa::Suspendido || f.causa == Causa::Ausente => Vec::new(),
                    // Se deja de escuchar: los conectores se miran al revisar.
                    Err(f) => Vec::from([Novedad::Fallo(format!("los avisos de estado: {}", f))]),
                }
            }
            AVISO_MIDI => {
                let r = self.midi.sondear(&*self.aparato);
                let mut n: Vec<Novedad> = r.llegados.into_iter().map(Novedad::Midi).collect();
                n.extend(r.fallos.into_iter().map(Novedad::Fallo));
                n
            }
            AVISO_RETIRO => Vec::from([Novedad::Fallo(String::from("el aparato se desenchufó"))]),
            _ => Vec::new(),
        }
    }

    fn reprogramar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.encender_dominios();
        let puntos: Vec<(u32, u32, bool)> = self
            .flujos
            .iter()
            .filter_map(|a| self.puntos.get(a.punto).map(|p| (p.punto.id, p.volumen, p.silencio)))
            .collect();
        for (punto, volumen, silencio) in puntos {
            if let Err(f) = self.poner_volumen(punto, volumen, silencio, true) {
                notas.push(format!("reponer el volumen: {}", f));
            }
        }
        for k in 0..self.flujos.len() {
            let Some(a) = self.flujos.get(k) else { break };
            let (alt, hz) = (a.flujo.alt.clone(), a.flujo.hz);
            let r = self.poner(&alt, hz);
            let Some(a) = self.flujos.get_mut(k) else { break };
            match r {
                Ok(()) => a.puesto = true,
                Err(f) => {
                    notas.push(format!("volver a poner el flujo de la interfaz {}: {}", alt.interfaz, f));
                    a.flujo.averia = Some(f);
                }
            }
        }
        notas
    }

    fn continuar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.dormida = false;
        for k in 0..self.flujos.len() {
            let bus = Bus { aparato: &*self.aparato, avisos: &self.avisos, aviso: AVISO_AUDIO };
            let Some(a) = self.flujos.get_mut(k) else { break };
            a.flujo.en_espera = false;
            if core::mem::take(&mut a.corria) && a.flujo.averia.is_none() {
                match a.flujo.iniciar(&bus) {
                    Ok(()) => notas.push(format!("flujo {} de audio otra vez andando", a.flujo.id)),
                    Err(f) => notas.push(format!("arrancar el flujo {}: {}", a.flujo.id, f)),
                }
            }
        }
        self.ajustar_marcas();
        self.leer_estado();
        notas
    }

    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        if !activo {
            if self.ahorrando {
                self.aparato.reanudar().con("reanudar el aparato")?;
                self.ahorrando = false;
                self.leer_estado();
            }
            return Ok(());
        }
        // Con un flujo o un puerto abierto se sigue despierto.
        if self.flujos.is_empty() && self.midi_abiertos.is_empty() && !self.ahorrando {
            self.dejar_estado();
            if let Err(f) = self.aparato.suspender(true) {
                self.leer_estado();
                return Err(f);
            }
            self.ahorrando = true;
        }
        Ok(())
    }

    fn puertos_midi(&self) -> Vec<PuertoMidi> {
        self.midi.puertos()
    }

    fn abrir_midi(&mut self, puerto: u32) -> Result<(), Fallo> {
        self.fijar_ahorro(false)?;
        self.midi.abrir(&*self.aparato, puerto)?;
        self.midi_abiertos.push(puerto);
        Ok(())
    }

    fn enviar_midi(&mut self, puerto: u32, datos: &[u8]) -> Result<usize, Fallo> {
        self.midi.enviar(&*self.aparato, puerto, datos)
    }

    fn recibir_midi(&mut self, puerto: u32, destino: &mut Vec<u8>) -> Result<(), Fallo> {
        self.midi.recibir(puerto, destino)
    }

    fn cerrar_midi(&mut self, puerto: u32) {
        self.midi_abiertos.retain(|&p| p != puerto);
        self.midi.cerrar(&*self.aparato, puerto);
    }
}
