//! El ACP 7.B y 7.F como tarjeta de la familia `sonido`: sus micrófonos
//! digitales pasan por el DSP, que lleva las muestras al anillo del anfitrión y
//! escribe su posición en el buzón.
//!
//! Los altavoces y la clavija de estos equipos cuelgan de SoundWire, que en
//! estas revisiones todavía no se maneja.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::sonido::{
    Destino, Enlace, EnlaceDigital, FlujoAbierto, Formato, Modo, Novedad, OrdenCanales, PedidoFlujo, Posicion, Presencia, Punto,
    Reanudacion, Sentido, TarjetaSonido, TipoPunto,
};
use controlador::familias::Comun;
use controlador::pci::Coherente;
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo};
use sof::bytes::Escritor;
use sof::ipc3;
use sof::motor::{Anfitrion, Dai, Dai3, FormatoPcm, Motor, Plataforma, tipo_dai};
use sof::tokens as tk;
use sof::tplg::Topologia;

use crate::dsp::{self, Dsp};

/// Un flujo en marcha que no avanza en este tiempo está atascado.
const ATASCO_MS: u64 = 1000;
/// Cada periodo son 10 ms.
const PERIODOS_POR_SEGUNDO: u32 = 100;
const PERIODOS_MAXIMOS: usize = 16;

/// La configuración de los enlaces del ACP que pide la topología.
struct Enlaces;

impl Plataforma for Enlaces {
    fn dai3(&mut self, dai: &Dai<'_>, formato: &FormatoPcm) -> Result<Dai3, Fallo> {
        if dai.tipo != "ACPDMIC" {
            return Err(Fallo::no_soportado(&format!("el DAI {} en este ACP", dai.tipo)));
        }
        let datos = dai.enlace.map(|e| &e.datos);
        let frecuencia = datos.and_then(|d| d.numero(tk::AMD_DMIC_FRECUENCIA)).unwrap_or(formato.frecuencia);
        let canales = datos.and_then(|d| d.numero(tk::AMD_DMIC_CANALES)).unwrap_or(formato.canales);
        Ok(Dai3 {
            tipo: tipo_dai(&dai.tipo)?,
            indice: dai.indice,
            formato: dai.enlace.and_then(|e| e.config()).map_or(0, ipc3::formato_dai),
            parametros: Escritor::nuevo().u32(frecuencia).u32(canales).fin(),
        })
    }

    fn posicion_continua(&self) -> bool {
        true
    }
}

struct Flujo {
    id: u32,
    /// Cuál de las tablas de páginas del DSP usa.
    ranura: usize,
    /// Con qué lo nombra el motor; `None` si el DSP ya no lo tiene.
    motor: Option<usize>,
    pcm: usize,
    formato: Formato,
    memoria: Coherente,
    largo: usize,
    periodo: usize,
    /// La posición del DSP dentro del anillo la última vez que se miró.
    ultimo: usize,
    /// Cuánto va corrido el anillo respecto de los contadores.
    desfase: usize,
    reproducidos: u64,
    leidos: u64,
    corriendo: bool,
    /// Ya se detuvo alguna vez: antes de arrancar se vuelve a montar.
    usado: bool,
    /// Corría al dormir.
    corria: bool,
    avance: Instante,
    vacios: u64,
    averia: Option<Fallo>,
}

pub struct TarjetaDsp {
    nombre: String,
    /// Antes que los flujos: al soltarse apaga el DSP y deja libre su memoria.
    dsp: Dsp,
    imagen: Vec<u8>,
    motor: Motor,
    /// Las entradas de micrófono de la topología.
    puntos: Vec<sof::motor::Punto>,
    flujos: Vec<Flujo>,
    siguiente: u32,
    dormida: bool,
    fallos: Vec<String>,
    diario: Diario,
}

/// Monta un flujo en el DSP: su tabla de páginas y sus componentes.
fn montar(dsp: &mut Dsp, motor: &mut Motor, f: &mut Flujo) -> Result<(), Fallo> {
    f.memoria.poner_cero(0, f.largo);
    f.memoria.vaciar_cache(0, f.largo);
    let tabla = dsp.tabla_de_flujo(f.ranura, &f.memoria, f.largo);
    let anfitrion = Anfitrion {
        etiqueta: f.ranura as u32 + 1,
        tabla,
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
    let id = motor.abrir(dsp, &mut Enlaces, f.pcm, true, pcm, anfitrion)?;
    if let Some(p) = motor.posicion_buzon(id) {
        dsp.borrar_posicion(p);
    }
    f.motor = Some(id);
    f.usado = false;
    // El DSP empieza a escribir en el principio del anillo.
    f.ultimo = 0;
    f.desfase = (f.largo - (f.reproducidos % f.largo as u64) as usize) % f.largo;
    f.leidos = f.reproducidos;
    Ok(())
}

/// Suma a los contadores lo que el DSP haya escrito.
fn contar(dsp: &Dsp, motor: &Motor, f: &mut Flujo) {
    let Some(donde) = f.motor.and_then(|id| motor.posicion_buzon(id)) else { return };
    let Some(posicion) = dsp.posicion(donde) else { return };
    let en = (posicion % f.largo as u64) as usize;
    let movido = (en + f.largo - f.ultimo) % f.largo;
    if movido != 0 {
        f.ultimo = en;
        f.reproducidos = f.reproducidos.saturating_add(movido as u64);
        f.avance = Instante::ahora();
    }
}

impl TarjetaDsp {
    pub fn nueva(contexto: Contexto) -> Result<TarjetaDsp, Fallo> {
        let Contexto { nombre, aparato, identidad, mut diario, firmware, .. } = contexto;
        let chip = if identidad.revision == 0x7b { "acp7b" } else { "acp7f" };
        let imagen = firmware.leer(&format!("amd/sof/sof-{chip}.ri"))?;
        let ruta = format!("amd/sof-tplg/sof-{chip}.tplg");
        let topologia = Topologia::leer(&firmware.leer(&ruta)?).map_err(|f| f.en(&ruta))?;
        let motor = Motor::nuevo(topologia, None);
        let puntos: Vec<sof::motor::Punto> = motor.puntos().into_iter().filter(|p| p.captura && p.dai == "ACPDMIC").collect();
        if puntos.is_empty() {
            return Err(Fallo::no_soportado(&format!("la topología {ruta} no trae micrófonos digitales")));
        }
        let mut dsp = Dsp::abrir(aparato.pci()?)?;
        dsp.arrancar(&imagen)?;
        diario.anotar(format!("ACP {chip}: DSP en marcha con el firmware {}; topología {ruta}", dsp.version));
        diario.anotar("altavoces y clavija por SoundWire: esta revisión del ACP todavía no se maneja");
        Ok(TarjetaDsp {
            nombre,
            dsp,
            imagen,
            motor,
            puntos,
            flujos: Vec::new(),
            siguiente: 1,
            dormida: false,
            fallos: Vec::new(),
            diario,
        })
    }

    fn posicion_de(&self, flujo: u32) -> Option<usize> {
        self.flujos.iter().position(|f| f.id == flujo)
    }

    fn sin_flujo(flujo: u32) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el ACP no tiene abierto el flujo {}", flujo))
    }

    /// Tras una caída del DSP se vuelve a cargar, cuando ya no quedan flujos.
    fn recuperar(&mut self) -> Result<(), Fallo> {
        if !self.dsp.caido {
            return Ok(());
        }
        if !self.flujos.is_empty() {
            return Err(Fallo::nuevo(Causa::Protocolo, "el firmware del DSP se cayó; se vuelve a cargar al cerrar sus flujos"));
        }
        self.dsp.apagar()?;
        self.motor.olvidar();
        self.dsp.arrancar(&self.imagen)?;
        self.diario.avisar("el DSP se cayó y se volvió a cargar");
        Ok(())
    }

    fn arrancar(&mut self, i: usize) -> Result<(), Fallo> {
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
            for e in self.motor.cerrar(&mut self.dsp, id) {
                self.diario.avisar(format!("cerrar el flujo en el DSP: {e}"));
            }
        }
        if f.motor.is_none() {
            montar(&mut self.dsp, &mut self.motor, f)?;
        }
        let id = f.motor.ok_or_else(|| Fallo::protocolo("el flujo no está montado en el DSP"))?;
        self.motor.iniciar(&mut self.dsp, id)?;
        f.corriendo = true;
        f.avance = Instante::ahora();
        Ok(())
    }

    fn parar(&mut self, i: usize) {
        let f = &mut self.flujos[i];
        if !f.corriendo {
            return;
        }
        contar(&self.dsp, &self.motor, f);
        f.corriendo = false;
        f.usado = true;
        if let Some(id) = f.motor
            && !self.dsp.caido
            && let Err(e) = self.motor.parar(&mut self.dsp, id)
        {
            f.averia = Some(e);
        }
    }
}

impl Comun for TarjetaDsp {
    fn describir(&self) -> String {
        let mut t = format!(
            "{}: DSP del ACP con firmware SOF {}, {}\n",
            self.nombre,
            self.dsp.version,
            if self.dsp.caido {
                "caído"
            } else if self.dsp.encendido {
                "en marcha"
            } else {
                "apagado"
            }
        );
        for f in &self.flujos {
            t.push_str(&format!(
                "micrófonos por el DSP: {} Hz, {} bits, {} canales, anillo de {} bytes, {} vacíos\n",
                f.formato.frecuencia, f.formato.bits, f.formato.canales, f.largo, f.vacios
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
        let mut notas = alloc::vec![format!("{} flujos detenidos", detenidos)];
        match self.dsp.apagar() {
            Ok(()) => notas.push(String::from("ACP apagado")),
            Err(f) => notas.push(format!("no se pudo apagar el ACP: {}", f)),
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.dsp.arrancar(&self.imagen).map_err(|f| f.en("volver a cargar el DSP"))?;
        self.motor.olvidar();
        self.dormida = false;
        let mut notas = alloc::vec![String::from("DSP vuelto a cargar")];
        for f in &mut self.flujos {
            f.motor = None;
            if let Err(e) = montar(&mut self.dsp, &mut self.motor, f) {
                notas.push(format!("no se pudo volver a montar el flujo {}: {}", f.id, e));
                f.averia = Some(e);
            }
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl TarjetaSonido for TarjetaDsp {
    fn puntos(&self) -> Vec<Punto> {
        self.puntos
            .iter()
            .enumerate()
            .map(|(i, p)| Punto {
                id: i as u32,
                sentido: Sentido::Entrada,
                tipo: TipoPunto::Microfono,
                nombre: format!("Micrófono digital ({})", p.nombre),
                presencia: Presencia::Fijo,
                utilizable: !self.dsp.caido,
                aviso: if self.dsp.caido { String::from("el DSP se cayó") } else { String::new() },
                detalle: format!("DMIC {} por el DSP", p.dai_indice),
                modos: sof::motor::modos(p),
                orden: OrdenCanales::Wave,
                tope_directo: 0,
                recurso: None,
                latencia_us: 10_000,
                volumen_inicial: None,
                decimas_db: None,
                volumen_software: !self.motor.tiene_volumen(p.pcm, true),
                codec: 0,
                nodo: 0,
            })
            .collect()
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let p = self.puntos.get(punto as usize).ok_or_else(|| Fallo::protocolo("punto que no existe"))?;
        if self.dormida || self.dsp.caido {
            return Ok(None);
        }
        self.motor.volumen(&mut self.dsp, p.pcm, true, volumen, silencio)
    }

    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        if self.dormida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el ACP está dormido"));
        }
        let Destino::Punto(punto) = pedido.destino else {
            return Err(Fallo::no_soportado("en este ACP solo se manejan los micrófonos digitales"));
        };
        if pedido.sentido != Sentido::Entrada {
            return Err(Fallo::nuevo(Causa::Argumento, "los micrófonos solo capturan"));
        }
        self.recuperar()?;
        let p = self.puntos.get(punto as usize).ok_or_else(|| Fallo::protocolo("punto que no existe"))?;
        let formato = pedido.formato;
        let modos: Vec<Modo> = sof::motor::modos(p);
        let frecuencia = controlador::familias::sonido::FRECUENCIAS.iter().position(|v| *v == formato.frecuencia);
        let bits = controlador::familias::sonido::PROFUNDIDADES.iter().position(|v| *v == formato.bits);
        let admitido = modos.iter().any(|m| {
            m.canales == formato.canales
                && frecuencia.is_some_and(|n| m.frecuencias & (1 << n) != 0)
                && bits.is_some_and(|n| m.profundidades & (1 << n) != 0)
        });
        if !admitido {
            return Err(Fallo::no_soportado(&format!(
                "el DSP no admite {} Hz, {} bits, {} canales en los micrófonos",
                formato.frecuencia, formato.bits, formato.canales
            )));
        }
        let pcm = p.pcm;
        if self.flujos.iter().any(|f| f.pcm == pcm) {
            return Err(Fallo::nuevo(Causa::Lleno, "esos micrófonos ya tienen un flujo"));
        }
        let ranura = (0..dsp::FLUJOS)
            .find(|n| !self.flujos.iter().any(|f| f.ranura == *n))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan flujos en el DSP"))?;
        let periodo = (formato.frecuencia / PERIODOS_POR_SEGUNDO) as usize * formato.bytes_cuadro();
        let periodos = (dsp::PAGINAS_FLUJO * 4096).checked_div(periodo).unwrap_or(0).min(PERIODOS_MAXIMOS);
        if periodos < 2 {
            return Err(Fallo::no_soportado("ese formato no cabe en el anillo del DSP"));
        }
        let largo = periodo * periodos;
        let memoria = self.dsp.dma.coherente(largo.next_multiple_of(4096))?;
        let id = self.siguiente;
        let mut f = Flujo {
            id,
            ranura,
            motor: None,
            pcm,
            formato,
            memoria,
            largo,
            periodo,
            ultimo: 0,
            desfase: 0,
            reproducidos: 0,
            leidos: 0,
            corriendo: false,
            usado: false,
            corria: false,
            avance: Instante::ahora(),
            vacios: 0,
            averia: None,
        };
        montar(&mut self.dsp, &mut self.motor, &mut f)?;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.flujos.push(f);
        Ok(FlujoAbierto {
            flujo: id,
            enlace: Enlace { formato, digital: EnlaceDigital::Interno },
            adelanto_us: 0,
            latencia_us: 0,
        })
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        let Some(i) = self.posicion_de(flujo) else { return 0 };
        let f = &mut self.flujos[i];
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
        let mut pos = (f.leidos.wrapping_add(f.desfase as u64) % f.largo as u64) as usize;
        let mut hechos = 0;
        while hechos < n {
            let bytes = (n - hechos).min(f.largo - pos);
            f.memoria.vaciar_cache(pos, bytes);
            f.memoria.copiar_de(pos, &mut destino[inicio + hechos..inicio + hechos + bytes]);
            hechos += bytes;
            pos = 0;
        }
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
        if f.corriendo && f.averia.is_none() {
            contar(&self.dsp, &self.motor, f);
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
            escritos: f.reproducidos,
            libres: 0,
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
        {
            for e in self.motor.cerrar(&mut self.dsp, id) {
                self.diario.avisar(format!("cerrar el flujo en el DSP: {e}"));
            }
        }
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        Vec::new()
    }

    fn necesita_sondeo(&self) -> bool {
        !self.flujos.is_empty() && !self.dormida
    }

    fn sondear(&mut self) -> Vec<Novedad> {
        self.dsp.atender();
        let mut novedades = Vec::new();
        for n in core::mem::take(&mut self.dsp.novedades) {
            match n {
                dsp::Novedad::Xrun(comp) => self.diario.anotar(format!("el DSP perdió muestras en el componente {comp}")),
                dsp::Novedad::Caido(por) => novedades.push(Novedad::Fallo(por)),
            }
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
        notas.push(format!("{} flujos vueltos a arrancar", arrancados));
        notas
    }
}
