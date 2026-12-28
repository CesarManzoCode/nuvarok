//! El DSP de Bay Trail, Cherry Trail y Broadwell como tarjeta de la familia
//! `sonido`. Los códecs van en I²S por los puertos SSP del DSP y los maneja cada
//! uno su módulo; aquí el DSP lleva las muestras entre el anillo del anfitrión y
//! el puerto, y escribe en el buzón por dónde va.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::Memoria;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::acpi::{AparatoAcpi, Recurso};
use controlador::familias::Comun;
use controlador::familias::sonido::{
    Destino, Enlace, EnlaceDigital, FRECUENCIAS, FlujoAbierto, Formato, Modo, Novedad, PROFUNDIDADES, PedidoFlujo,
    Posicion, Punto, Reanudacion, Sentido, TarjetaSonido,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, Firmware, Identidad};
use nv::sinc::Mutex;
use sof::ipc3;
use sof::motor::{Anfitrion, FormatoPcm, Motor, tabla_de_paginas};
use sof::tplg::Topologia;

use crate::atom::{self, Atom, Chip};
use crate::dai::Enlaces;
use crate::plataforma::{Gen, Plataforma};
use crate::reloj::Reloj;
use crate::tarjeta_dsp::{AMPLIFICADORES, PUERTO_AMPLIFICADOR, PUERTO_I2S, enlace_i2s};
use crate::topologias::{self, Equipo};

/// Un flujo en marcha que no avanza en este tiempo está atascado.
const ATASCO_MS: u64 = 1000;
/// Cada periodo son 10 ms, y el anillo son ocho.
const PERIODOS_POR_SEGUNDO: u32 = 100;
const PERIODOS: usize = 8;
/// La DMA del DSP solo alcanza los 2 GiB bajos.
const BITS_DMA: u32 = 31;

struct Flujo {
    id: u32,
    captura: bool,
    /// Con qué lo nombra el motor; `None` si el DSP ya no lo tiene.
    motor: Option<usize>,
    pcm: usize,
    formato: Formato,
    memoria: Coherente,
    /// La tabla de páginas del anillo, que el DSP lee por DMA.
    tabla: Coherente,
    largo: usize,
    periodo: usize,
    /// La posición del DSP dentro del anillo la última vez que se miró.
    ultimo: usize,
    /// Cuánto va corrido el anillo respecto de los contadores.
    desfase: usize,
    reproducidos: u64,
    escritos: u64,
    leidos: u64,
    limpiado: u64,
    corriendo: bool,
    /// Ya se detuvo alguna vez: antes de arrancar se vuelve a montar.
    usado: bool,
    /// Corría al dormir.
    corria: bool,
    avance: Instante,
    vacios: u64,
    averia: Option<Fallo>,
}

impl Flujo {
    fn en(&self, contador: u64) -> usize {
        ((contador % self.largo as u64) as usize + self.desfase) % self.largo
    }

    /// Copia al anillo desde el byte `contador`.
    fn poner(&self, contador: u64, datos: &[u8]) {
        let mut pos = self.en(contador);
        let mut hechos = 0;
        while hechos < datos.len() {
            let n = (datos.len() - hechos).min(self.largo - pos);
            self.memoria.copiar_a(pos, &datos[hechos..hechos + n]);
            self.memoria.vaciar_cache(pos, n);
            hechos += n;
            pos = 0;
        }
    }

    fn sacar(&self, contador: u64, destino: &mut [u8]) {
        let mut pos = self.en(contador);
        let mut hechos = 0;
        while hechos < destino.len() {
            let n = (destino.len() - hechos).min(self.largo - pos);
            self.memoria.vaciar_cache(pos, n);
            self.memoria.copiar_de(pos, &mut destino[hechos..hechos + n]);
            hechos += n;
            pos = 0;
        }
    }

    fn libres(&self) -> usize {
        let ocupados = self.escritos - self.reproducidos.min(self.escritos);
        let guarda = if self.corriendo { self.periodo as u64 } else { 0 };
        let cuadro = self.formato.bytes_cuadro().max(1);
        let libre = (self.largo as u64).saturating_sub(ocupados).saturating_sub(guarda) as usize;
        libre / cuadro * cuadro
    }
}

pub struct TarjetaAtom {
    nombre: String,
    plat: Plataforma,
    /// Antes que los flujos: al soltarse para el DSP y deja libre su memoria.
    dsp: Atom,
    dma: Dma,
    _acpi: Box<dyn AparatoAcpi>,
    /// El reloj maestro de la plataforma, si el códec lo pide.
    reloj: Option<Reloj>,
    archivo: Firmware,
    imagen: Vec<u8>,
    motor: Option<Motor>,
    puntos: Vec<sof::motor::Punto>,
    topologia: String,
    /// Bay Trail CR cablea el códec a SSP0 en vez de SSP2.
    ssp0: bool,
    /// Los códecs que el servicio fue ofreciendo, y si hay alguno sin mirar.
    codecs: Mutex<(Vec<String>, bool)>,
    flujos: Vec<Flujo>,
    siguiente: u32,
    dormida: bool,
    fallos: Vec<String>,
    diario: Diario,
}

/// Monta un flujo en el DSP, conservando lo que quedaba por reproducir.
fn montar(dsp: &mut Atom, motor: &mut Motor, f: &mut Flujo) -> Result<(), Fallo> {
    let pendientes = f.escritos.saturating_sub(f.reproducidos).min(f.largo as u64) as usize;
    let mut copia = alloc::vec![0u8; pendientes];
    if !f.captura {
        f.sacar(f.reproducidos, &mut copia);
    }
    f.memoria.poner_cero(0, f.largo);
    f.memoria.vaciar_cache(0, f.largo);
    // El DSP empieza por el principio del anillo.
    f.desfase = (f.largo - (f.reproducidos % f.largo as u64) as usize) % f.largo;
    f.ultimo = 0;
    f.leidos = f.reproducidos;
    f.limpiado = f.reproducidos;
    if !f.captura {
        f.poner(f.reproducidos, &copia);
    }
    let anfitrion = Anfitrion {
        etiqueta: 0,
        tabla: f.tabla.bus() as u32,
        paginas: f.largo.div_ceil(4096) as u32,
        bytes: f.largo as u32,
        bytes_periodo: f.periodo as u32,
    };
    let pcm = FormatoPcm {
        frecuencia: f.formato.frecuencia,
        contenedor: u32::from(f.formato.bits),
        validos: u32::from(f.formato.bits),
        canales: u32::from(f.formato.canales),
    };
    let mut enlaces = Enlaces { nhlt: None, etiqueta_enlace: 0, alh: None, continua: true };
    let id = motor.abrir(dsp, &mut enlaces, f.pcm, f.captura, pcm, anfitrion)?;
    if let Some(p) = motor.posicion_buzon(id) {
        dsp.borrar_posicion(p);
    }
    f.motor = Some(id);
    f.usado = false;
    Ok(())
}

/// Suma a los contadores lo que el DSP haya movido.
fn contar(dsp: &Atom, motor: &Motor, f: &mut Flujo) {
    let Some(donde) = f.motor.and_then(|id| motor.posicion_buzon(id)) else { return };
    let Some(posicion) = dsp.posicion(donde) else { return };
    let en = (posicion % f.largo as u64) as usize;
    let movido = (en + f.largo - f.ultimo) % f.largo;
    if movido == 0 {
        return;
    }
    f.ultimo = en;
    f.reproducidos = f.reproducidos.saturating_add(movido as u64);
    f.avance = Instante::ahora();
    if f.captura {
        return;
    }
    if f.reproducidos > f.escritos {
        f.vacios = f.vacios.saturating_add(1);
        let cuadro = f.formato.bytes_cuadro().max(1) as u64;
        f.escritos = (f.reproducidos + f.periodo as u64).div_ceil(cuadro) * cuadro;
    }
    // Lo ya sonado se borra: si el cliente se atrasa, suena silencio.
    let desde = f.limpiado.max(f.reproducidos.saturating_sub(f.largo as u64));
    let ceros = alloc::vec![0u8; f.reproducidos.saturating_sub(desde) as usize];
    f.poner(desde, &ceros);
    f.limpiado = f.reproducidos;
}

/// Las posiciones de los recursos de memoria dentro de `_CRS`.
fn memorias(recursos: &[Recurso]) -> Vec<usize> {
    recursos.iter().enumerate().filter(|(_, r)| matches!(r, Recurso::Memoria { .. })).map(|(i, _)| i).collect()
}

impl TarjetaAtom {
    pub fn nueva(
        nombre: String,
        acpi: Box<dyn AparatoAcpi>,
        plat: Plataforma,
        archivo: Firmware,
        reloj: Option<Memoria>,
        mut diario: Diario,
    ) -> Result<TarjetaAtom, Fallo> {
        let chip = if plat.gen_ == Gen::Broadwell { Chip::Bdw } else { Chip::Byt };
        // Sin `_PS0` sigue como lo dejó el firmware.
        if let Err(f) = acpi.fijar_energia(0) {
            diario.anotar(format!("no se pudo pasar el DSP a D0 por ACPI: {f}"));
        }
        let recursos = acpi.recursos()?;
        let memoria = memorias(&recursos);
        let base = *memoria.first().ok_or_else(|| Fallo::protocolo("el ACPI no da la memoria del DSP"))?;
        let regs = acpi.registros(base)?;
        if regs.largo() < chip.minimo() {
            return Err(Fallo::protocolo(format!("la memoria del DSP mide {:#x} bytes y hacen falta {:#x}", regs.largo(), chip.minimo())));
        }
        let config = match chip {
            Chip::Byt => None,
            Chip::Bdw => {
                let n = *memoria.get(1).ok_or_else(|| Fallo::protocolo("el ACPI no da la configuración PCI del DSP"))?;
                Some(acpi.registros(n)?)
            }
        };
        // Los Bay Trail CR no listan las seis interrupciones de los demás.
        let interrupciones = recursos.iter().filter(|r| matches!(r, Recurso::Interrupcion { .. })).count();
        let ssp0 = plat.nombre == "byt" && interrupciones < 6;
        // Llega solo si el códec lo pide. En Bay Trail los 19,2 MHz salen del
        // PLL; en Cherry Trail, del cristal.
        let reloj = match reloj {
            Some(m) => {
                let r = Reloj::nuevo(m, plat.nombre == "byt")?;
                r.encender();
                diario.anotar("reloj maestro de la plataforma encendido a 19,2 MHz");
                Some(r)
            }
            None => None,
        };
        let dma = acpi.dma(BITS_DMA)?;
        let (_, ruta) = plat.firmwares().into_iter().next().ok_or_else(|| Fallo::protocolo("sin firmware para este DSP"))?;
        let imagen = archivo.leer(&ruta)?;
        let mut dsp = Atom::nuevo(chip, regs, config);
        dsp.arrancar(&imagen).map_err(|f| f.en("arrancar el DSP"))?;
        diario.anotar(format!("DSP de {} en marcha con el firmware {}", plat.nombre, dsp.version));
        if ssp0 {
            diario.anotar("Bay Trail CR: el códec va en SSP0");
        }
        Ok(TarjetaAtom {
            nombre,
            plat,
            dsp,
            dma,
            _acpi: acpi,
            reloj,
            archivo,
            imagen,
            motor: None,
            puntos: Vec::new(),
            topologia: String::new(),
            ssp0,
            codecs: Mutex::new((Vec::new(), false)),
            flujos: Vec::new(),
            siguiente: 1,
            dormida: false,
            fallos: Vec::new(),
            diario,
        })
    }

    /// Busca la topología del códec que haya. Con flujos abiertos no se cambia.
    fn cargar_topologia(&mut self) -> bool {
        self.codecs.tomar().1 = false;
        if self.dsp.caido || !self.dsp.encendido || !self.flujos.is_empty() {
            return false;
        }
        let equipo = Equipo { codecs: self.codecs.tomar().0.clone(), ..Equipo::default() };
        let carpeta = self.plat.carpeta_topologias(3);
        let mut rutas = Vec::new();
        for n in topologias::candidatas(self.plat.nombre, &equipo) {
            if self.ssp0 {
                rutas.push(format!("{carpeta}/{}-ssp0.tplg", n.trim_end_matches(".tplg")));
            }
            rutas.push(format!("{carpeta}/{n}"));
        }
        if rutas.is_empty() || rutas.contains(&self.topologia) {
            return false;
        }
        let nombres: Vec<&str> = rutas.iter().map(String::as_str).collect();
        let leida = self.archivo.primero(&nombres).and_then(|(nombre, bytes)| {
            Ok((String::from(nombre), Topologia::leer(&bytes).map_err(|f| f.en(nombre))?))
        });
        match leida {
            Ok((nombre, t)) => {
                let motor = Motor::nuevo(t, None);
                self.puntos = motor.puntos();
                self.motor = Some(motor);
                self.diario.anotar(format!("topología {nombre}: {} PCM", self.puntos.len()));
                self.topologia = nombre;
                true
            }
            Err(f) => {
                self.fallos.push(format!("falta la topología del DSP ({}): {f}", rutas.join(" o ")));
                false
            }
        }
    }

    /// El PCM por el que va el códec de ese puerto: uno libre de los suyos, uno
    /// suyo aunque esté tomado o cualquiera por SSP.
    fn punto_para(&self, puerto: u32, captura: bool) -> Option<usize> {
        if puerto != PUERTO_I2S && puerto != PUERTO_AMPLIFICADOR {
            return None;
        }
        let libre = |pcm: usize| !self.flujos.iter().any(|f| f.pcm == pcm && f.captura == captura);
        let del_bus = |p: &sof::motor::Punto| p.captura == captura && p.dai == "SSP";
        let suyo = |p: &sof::motor::Punto| {
            let texto = |s: &str| p.nombre.contains(s) || p.dai_nombre.contains(s);
            del_bus(p) && (texto("Speaker") || texto("Amp")) == (puerto == PUERTO_AMPLIFICADOR)
        };
        let todos = || self.puntos.iter().enumerate();
        todos()
            .find(|(_, p)| suyo(p) && libre(p.pcm))
            .or_else(|| todos().find(|(_, p)| suyo(p)))
            .or_else(|| todos().find(|(_, p)| del_bus(p)))
            .map(|(i, _)| i)
    }

    fn posicion_de(&self, flujo: u32) -> Option<usize> {
        self.flujos.iter().position(|f| f.id == flujo)
    }

    fn sin_flujo(flujo: u32) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el DSP no tiene abierto el flujo {}", flujo))
    }

    /// Tras una caída del DSP se vuelve a cargar, cuando ya no quedan flujos.
    fn recuperar(&mut self) -> Result<(), Fallo> {
        if !self.dsp.caido {
            return Ok(());
        }
        if !self.flujos.is_empty() {
            return Err(Fallo::nuevo(Causa::Protocolo, "el firmware del DSP se cayó; se vuelve a cargar al cerrar sus flujos"));
        }
        self.dsp.apagar();
        if let Some(m) = self.motor.as_mut() {
            m.olvidar();
        }
        self.dsp.arrancar(&self.imagen)?;
        self.diario.avisar("el DSP se cayó y se volvió a cargar");
        Ok(())
    }

    fn arrancar(&mut self, i: usize) -> Result<(), Fallo> {
        let motor = self.motor.as_mut().ok_or_else(|| Fallo::protocolo("no hay topología cargada"))?;
        let f = &mut self.flujos[i];
        if let Some(a) = &f.averia {
            return Err(a.clone());
        }
        if f.corriendo {
            return Ok(());
        }
        // Como tras cerrar y volver a abrir: el DSP cuenta desde cero.
        if f.usado
            && let Some(id) = f.motor.take()
        {
            for e in motor.cerrar(&mut self.dsp, id) {
                self.diario.avisar(format!("cerrar el flujo en el DSP: {e}"));
            }
        }
        if f.motor.is_none() {
            montar(&mut self.dsp, motor, f)?;
        }
        let id = f.motor.ok_or_else(|| Fallo::protocolo("el flujo no está montado en el DSP"))?;
        motor.iniciar(&mut self.dsp, id)?;
        f.corriendo = true;
        f.avance = Instante::ahora();
        Ok(())
    }

    fn parar(&mut self, i: usize) {
        let Some(motor) = self.motor.as_mut() else { return };
        let f = &mut self.flujos[i];
        if !f.corriendo {
            return;
        }
        contar(&self.dsp, motor, f);
        f.corriendo = false;
        f.usado = true;
        if let Some(id) = f.motor
            && !self.dsp.caido
            && let Err(e) = motor.parar(&mut self.dsp, id)
        {
            f.averia = Some(e);
        }
    }

    fn atender_dsp(&mut self) -> Vec<Novedad> {
        self.dsp.atender();
        let mut novedades = Vec::new();
        for n in core::mem::take(&mut self.dsp.novedades) {
            match n {
                atom::Novedad::Xrun(comp) => self.diario.anotar(format!("el DSP avisa un vacío en el componente {comp}")),
                atom::Novedad::Caido(por) => novedades.push(Novedad::Fallo(por)),
            }
        }
        novedades
    }
}

impl Comun for TarjetaAtom {
    fn describir(&self) -> String {
        let mut t = format!(
            "{}: DSP de {} con firmware SOF {}, {}; topología {}\n",
            self.nombre,
            self.plat.nombre,
            self.dsp.version,
            if self.dsp.caido {
                "caído"
            } else if self.dsp.encendido {
                "en marcha"
            } else {
                "apagado"
            },
            if self.topologia.is_empty() { "sin cargar (no se ha visto ningún códec)" } else { &self.topologia },
        );
        for f in &self.flujos {
            t.push_str(&format!(
                "flujo {} de {}: {} Hz, {} bits, {} canales, anillo de {} bytes, {} vacíos\n",
                f.id,
                if f.captura { "captura" } else { "reproducción" },
                f.formato.frecuencia,
                f.formato.bits,
                f.formato.canales,
                f.largo,
                f.vacios
            ));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.dsp.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut detenidos = 0;
        for i in 0..self.flujos.len() {
            self.flujos[i].corria = self.flujos[i].corriendo;
            if self.flujos[i].corriendo {
                self.parar(i);
                detenidos += 1;
            }
        }
        self.dormida = true;
        if let Some(r) = &self.reloj {
            r.apagar();
        }
        let mut notas = alloc::vec![format!("{detenidos} flujos detenidos")];
        if self.dsp.encendido && !self.dsp.caido {
            if let Err(f) = ipc3::pedir(&mut self.dsp, &ipc3::guardar_contexto()) {
                notas.push(format!("el DSP no guardó su contexto: {f}"));
            }
        }
        self.dsp.apagar();
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if let Some(r) = &self.reloj {
            r.encender();
        }
        self.dsp.arrancar(&self.imagen).map_err(|f| f.en("volver a cargar el DSP"))?;
        self.dormida = false;
        let mut notas = alloc::vec![String::from("DSP vuelto a cargar")];
        if let Some(motor) = self.motor.as_mut() {
            motor.olvidar();
            for f in &mut self.flujos {
                f.motor = None;
                if let Err(e) = montar(&mut self.dsp, motor, f) {
                    notas.push(format!("no se pudo volver a montar el flujo {}: {}", f.id, e));
                    f.averia = Some(e);
                }
            }
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl TarjetaSonido for TarjetaAtom {
    fn puerto_para(&self, identidad: &Identidad) -> Option<u32> {
        let es_amplificador = |id: &String| AMPLIFICADORES.iter().any(|a| a.eq_ignore_ascii_case(id));
        let id = identidad.textos.iter().find(|i| codecs_soc::hay_acpi(i) || es_amplificador(i))?;
        {
            let mut vistos = self.codecs.tomar();
            if !vistos.0.contains(id) {
                vistos.0.push(id.clone());
                vistos.1 = true;
            }
        }
        Some(if es_amplificador(id) { PUERTO_AMPLIFICADOR } else { PUERTO_I2S })
    }

    fn modos_enlace(&self, puerto: u32, sentido: Sentido) -> Vec<Modo> {
        self.punto_para(puerto, sentido == Sentido::Entrada).and_then(|i| self.puntos.get(i)).map_or(Vec::new(), sof::motor::modos)
    }

    /// El DSP no tiene puntos propios: todo sale por los códecs.
    fn puntos(&self) -> Vec<Punto> {
        Vec::new()
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        let mut novedades = Vec::new();
        if self.codecs.tomar().1 && self.cargar_topologia() {
            novedades.push(Novedad::Puntos);
        }
        Ok(novedades)
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        if self.dormida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el DSP está dormido"));
        }
        let Destino::Codec(puerto) = pedido.destino else {
            return Err(Fallo::no_soportado("este DSP no tiene puntos propios"));
        };
        let captura = pedido.sentido == Sentido::Entrada;
        self.recuperar()?;
        if self.codecs.tomar().1 {
            self.cargar_topologia();
        }
        let p = self
            .punto_para(puerto, captura)
            .and_then(|i| self.puntos.get(i))
            .ok_or_else(|| Fallo::no_soportado(&format!("la topología «{}» no tiene un PCM para ese códec", self.topologia)))?;
        let formato = pedido.formato;
        let frecuencia = FRECUENCIAS.iter().position(|v| *v == formato.frecuencia);
        let bits = PROFUNDIDADES.iter().position(|v| *v == formato.bits);
        let admitido = sof::motor::modos(p).iter().any(|m| {
            m.canales == formato.canales
                && frecuencia.is_some_and(|n| m.frecuencias & (1 << n) != 0)
                && bits.is_some_and(|n| m.profundidades & (1 << n) != 0)
        });
        if !admitido {
            return Err(Fallo::no_soportado(&format!(
                "el DSP no admite {} Hz, {} bits, {} canales",
                formato.frecuencia, formato.bits, formato.canales
            )));
        }
        let pcm = p.pcm;
        let config = p.dai_config.ok_or_else(|| Fallo::protocolo("la topología no dice cómo va el SSP"))?;
        if self.flujos.iter().any(|f| f.pcm == pcm && f.captura == captura) {
            return Err(Fallo::nuevo(Causa::Lleno, "ese camino del DSP ya tiene un flujo"));
        }
        let cuadro = formato.bytes_cuadro().max(1);
        let periodo = (formato.frecuencia / PERIODOS_POR_SEGUNDO) as usize * cuadro;
        let largo = periodo * PERIODOS;
        if periodo == 0 {
            return Err(Fallo::no_soportado("esa frecuencia en el DSP"));
        }
        let memoria = self.dma.coherente(largo.next_multiple_of(4096))?;
        let paginas: Vec<u64> = (0..largo.div_ceil(4096)).map(|i| memoria.bus_en(i * 4096)).collect();
        let comprimida = tabla_de_paginas(&paginas);
        let tabla = self.dma.coherente(comprimida.len().next_multiple_of(4096))?;
        tabla.copiar_a(0, &comprimida);
        tabla.vaciar_cache(0, comprimida.len());
        let id = self.siguiente;
        let mut f = Flujo {
            id,
            captura,
            motor: None,
            pcm,
            formato,
            memoria,
            tabla,
            largo,
            periodo,
            ultimo: 0,
            desfase: 0,
            reproducidos: 0,
            escritos: 0,
            leidos: 0,
            limpiado: 0,
            corriendo: false,
            usado: false,
            corria: false,
            avance: Instante::ahora(),
            vacios: 0,
            averia: None,
        };
        let motor = self.motor.as_mut().ok_or_else(|| Fallo::protocolo("no hay topología cargada"))?;
        montar(&mut self.dsp, motor, &mut f).map_err(|e| e.en("armar las tuberías del DSP"))?;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.flujos.push(f);
        Ok(FlujoAbierto {
            flujo: id,
            enlace: Enlace { formato, digital: EnlaceDigital::I2s(enlace_i2s(&config, captura)) },
            adelanto_us: 0,
            latencia_us: 0,
        })
    }

    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        let Some(i) = self.posicion_de(flujo) else { return 0 };
        let f = &mut self.flujos[i];
        let cuadro = f.formato.bytes_cuadro().max(1);
        let n = datos.len().min(f.libres()) / cuadro * cuadro;
        if f.captura || n == 0 {
            return 0;
        }
        f.poner(f.escritos, &datos[..n]);
        f.escritos += n as u64;
        n
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        let Some(i) = self.posicion_de(flujo) else { return 0 };
        let f = &mut self.flujos[i];
        if !f.captura {
            return 0;
        }
        let cuadro = f.formato.bytes_cuadro().max(1) as u64;
        let hasta = f.reproducidos / cuadro * cuadro;
        // El periodo que el DSP está por pisar no se lee.
        let tope = (f.largo - f.periodo) as u64 / cuadro * cuadro;
        let mut perdidos = 0;
        if hasta.saturating_sub(f.leidos) > tope {
            perdidos = hasta - f.leidos - tope;
            f.leidos = hasta - tope;
            f.vacios = f.vacios.saturating_add(1);
        }
        let n = hasta.saturating_sub(f.leidos) as usize;
        let inicio = destino.len();
        destino.resize(inicio + n, 0);
        f.sacar(f.leidos, &mut destino[inicio..]);
        f.leidos += n as u64;
        perdidos
    }

    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        self.arrancar(i)
    }

    fn detener(&mut self, flujo: u32) {
        if let Some(i) = self.posicion_de(flujo) {
            self.parar(i);
        }
    }

    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        self.dsp.atender();
        let f = &mut self.flujos[i];
        if self.dsp.caido && f.averia.is_none() {
            f.averia = Some(Fallo::nuevo(Causa::Protocolo, "el firmware del DSP se cayó"));
        }
        if f.corriendo
            && f.averia.is_none()
            && let Some(motor) = self.motor.as_ref()
        {
            contar(&self.dsp, motor, f);
            if Instante::ahora().duracion_desde(f.avance) >= Duracion::desde_ms(ATASCO_MS) {
                f.averia = Some(Fallo::nuevo(
                    Causa::PlazoVencido,
                    format!("el DSP no avanza la posición del flujo desde hace {} ms ({} bytes)", ATASCO_MS, f.reproducidos),
                ));
            }
        }
        if let Some(a) = &f.averia {
            return Err(a.clone());
        }
        Ok(Posicion {
            reproducidos: f.reproducidos,
            escritos: if f.captura { f.reproducidos } else { f.escritos },
            libres: if f.captura { 0 } else { f.libres() },
            corriendo: f.corriendo,
            en_espera: self.dormida,
            vacios: f.vacios,
        })
    }

    fn cerrar_flujo(&mut self, flujo: u32) {
        let Some(i) = self.posicion_de(flujo) else { return };
        self.parar(i);
        let f = self.flujos.remove(i);
        if let Some(id) = f.motor
            && !self.dsp.caido
            && !self.dormida
            && let Some(motor) = self.motor.as_mut()
        {
            for e in motor.cerrar(&mut self.dsp, id) {
                self.diario.avisar(format!("cerrar el flujo en el DSP: {e}"));
            }
        }
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        Vec::new()
    }

    fn necesita_sondeo(&self) -> bool {
        !self.dormida && (!self.flujos.is_empty() || self.codecs.tomar().1)
    }

    fn sondear(&mut self) -> Vec<Novedad> {
        let mut novedades = self.atender_dsp();
        if self.codecs.tomar().1 && self.cargar_topologia() {
            novedades.push(Novedad::Puntos);
        }
        novedades
    }

    fn continuar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let mut arrancados = 0;
        for i in 0..self.flujos.len() {
            if !core::mem::take(&mut self.flujos[i].corria) {
                continue;
            }
            match self.arrancar(i) {
                Ok(()) => arrancados += 1,
                Err(e) => {
                    notas.push(format!("no se pudo volver a arrancar el flujo {}: {}", self.flujos[i].id, e));
                    self.flujos[i].averia = Some(e);
                }
            }
        }
        notas.push(format!("{arrancados} flujos vueltos a arrancar"));
        notas
    }
}
