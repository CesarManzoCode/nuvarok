//! El ACP como tarjeta de la familia `sonido`.
//!
//! - Sus puntos propios son los micrófonos PDM y, cuando el servicio le une un
//!   amplificador, los altavoces del enlace I²S donde va.
//! - Los códecs de clavija traen sus puntos; la tarjeta solo dice el enlace.
//! - Sin flujos puede quedar apagada entera (`fijar_ahorro`).
//! - Al despertar se vuelve a tomar siempre: nada del bloque se supone vivo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::fmt::Write;

use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::sonido::{
    Destino, Enlace, EnlaceDigital, EnlaceI2s, FlujoAbierto, Formato, FormatoI2s, Modo, Novedad, PedidoFlujo, Posicion,
    Presencia, Punto, Reanudacion, Sentido, TarjetaSonido, TipoPunto,
};
use controlador::pci::Dma;
use controlador::reglas::Identidad;
use controlador::{Causa, Contexto, Diario, Fallo};

use crate::acp::Acp;
use crate::anillo::{Anillo, Camino};
use crate::chip::Declarado;
use crate::codecs::{self, Papel};
use crate::enlace::Instancia;

const PUNTO_MICROFONOS: u32 = 1;
const PUNTO_ALTAVOCES: u32 = 2;

/// Máscaras de `FRECUENCIAS` y `PROFUNDIDADES`.
const F_48K: u32 = 1 << 6;
/// Lo que sale entero del reloj del ACP: 8, 16, 32, 48, 96 y 192 kHz.
const F_ACP: u32 = 1 | 1 << 2 | 1 << 4 | F_48K | 1 << 8 | 1 << 10;
/// Con el códec de amo: 48 y 96 kHz.
const F_CODEC: u32 = F_48K | 1 << 8;
/// 16, 24 y 32 bits.
const P_I2S: u32 = 1 << 1 | 1 << 3 | 1 << 4;
const P_PDM: u32 = 1 << 4;

struct Flujo {
    id: u32,
    anillo: Anillo,
}

pub struct Tarjeta {
    nombre: String,
    acp: Acp,
    dma: Dma,
    patillas: u32,
    declarado: Declarado,
    /// El enlace de los amplificadores y si todos tienen volumen propio. El
    /// servicio los anuncia preguntando `puerto_para`.
    amplificadores: Cell<Option<(Instancia, bool)>>,
    flujos: Vec<Flujo>,
    siguiente: u32,
    dormida: bool,
    diario: Diario,
}

impl Tarjeta {
    pub fn nueva(contexto: Contexto) -> Result<Tarjeta, Fallo> {
        let Contexto { nombre, aparato, identidad, mut diario, .. } = contexto;
        let mut acp = Acp::abrir(aparato.pci()?, identidad.revision as u8)?;
        diario.anotar(format!("{}, revisión {:#04x}", acp.chip.nombre(), acp.chip.revision));
        acp.encender()?;
        let patillas = acp.patillas();
        let declarado = Declarado::leer(acp.chip.familia, patillas);
        diario.anotar(format!(
            "ACP_PIN_CONFIG = {}: micrófonos PDM {}, I2S {}, SoundWire {}",
            patillas,
            si(declarado.pdm),
            si(declarado.i2s),
            si(declarado.soundwire)
        ));
        if !declarado.pdm && !declarado.i2s {
            let apagado = acp.apagar();
            let porque = if declarado.soundwire {
                "el equipo solo declara SoundWire en el ACP y su gestor no está escrito"
            } else {
                "el equipo no declara nada conectado al ACP; no se toma"
            };
            let mut texto = format!("{} (ACP_PIN_CONFIG = {})", porque, patillas);
            if let Err(f) = apagado {
                let _ = write!(texto, "; además no se pudo apagar: {}", f);
            }
            return Err(Fallo::no_soportado(&texto));
        }
        if declarado.soundwire {
            diario.avisar("SoundWire declarado y sin gestor escrito: sus códecs no se ven");
        }
        let dma = Dma::nuevo(acp.aparato(), 63)?;
        Ok(Tarjeta {
            nombre,
            acp,
            dma,
            patillas,
            declarado,
            amplificadores: Cell::new(None),
            flujos: Vec::new(),
            siguiente: 1,
            dormida: false,
            diario,
        })
    }

    fn modo_i2s(&self) -> Modo {
        let frecuencias = if self.acp.chip.acp_amo() { F_ACP } else { F_CODEC };
        Modo { canales: 2, frecuencias, profundidades: P_I2S }
    }

    fn posicion_de(&self, flujo: u32) -> Option<usize> {
        self.flujos.iter().position(|f| f.id == flujo)
    }

    fn sin_flujo(flujo: u32) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el ACP no tiene abierto el flujo {}", flujo))
    }

    fn camino(&self, pedido: &PedidoFlujo) -> Result<Camino, Fallo> {
        match pedido.destino {
            Destino::Punto(PUNTO_MICROFONOS) if self.declarado.pdm && pedido.sentido == Sentido::Entrada => Ok(Camino::Pdm),
            Destino::Punto(PUNTO_ALTAVOCES) if pedido.sentido == Sentido::Salida => match self.amplificadores.get() {
                Some((i, _)) => Ok(Camino::I2s(i)),
                None => Err(Fallo::nuevo(Causa::Argumento, "el ACP no tiene ningún amplificador unido")),
            },
            Destino::Codec(puerto) => match Instancia::de_puerto(puerto) {
                Some(i) if i.existe(self.acp.chip.familia) => Ok(Camino::I2s(i)),
                _ => Err(Fallo::nuevo(Causa::Argumento, format!("este ACP no tiene el enlace {}", puerto))),
            },
            Destino::Punto(p) => Err(Fallo::nuevo(Causa::Argumento, format!("el ACP no tiene el punto {} en ese sentido", p))),
        }
    }

    fn admite(camino: Camino, modo: Modo, f: Formato) -> bool {
        let frecuencia = controlador::familias::sonido::FRECUENCIAS.iter().position(|v| *v == f.frecuencia);
        let bits = controlador::familias::sonido::PROFUNDIDADES.iter().position(|v| *v == f.bits);
        let pdm = camino == Camino::Pdm;
        f.canales == modo.canales
            && frecuencia.is_some_and(|n| modo.frecuencias & (1 << n) != 0)
            && bits.is_some_and(|n| modo.profundidades & (1 << n) != 0)
            && (!pdm || f.bits == 32)
    }

    fn apagar_si_libre(&mut self) -> Result<(), Fallo> {
        if self.flujos.is_empty() && self.acp.encendido { self.acp.apagar() } else { Ok(()) }
    }
}

fn si(valor: bool) -> &'static str {
    if valor { "sí" } else { "no" }
}

impl Comun for Tarjeta {
    fn describir(&self) -> String {
        let c = self.acp.chip;
        let mut t = format!(
            "{}, revisión {:#04x}; ACP_PIN_CONFIG = {} (PDM {}, I2S {}, SoundWire {}); relojes I2S del {}; {}\n",
            c.nombre(),
            c.revision,
            self.patillas,
            si(self.declarado.pdm),
            si(self.declarado.i2s),
            si(self.declarado.soundwire),
            if c.acp_amo() { "ACP" } else { "códec" },
            if self.acp.encendido { "encendido" } else { "apagado" }
        );
        for f in &self.flujos {
            let _ = writeln!(t, "{}", f.anillo.descripcion());
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.acp.regs.ausente(self.acp.chip.pgfsm_estado)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut detenidos = 0;
        for f in &mut self.flujos {
            f.anillo.corria = f.anillo.corriendo;
            if f.anillo.corriendo {
                f.anillo.detener(&self.acp);
                detenidos += 1;
            }
        }
        self.dormida = true;
        let mut notas = alloc::vec![format!("{} flujos detenidos", detenidos)];
        if self.acp.encendido {
            match self.acp.apagar() {
                Ok(()) => notas.push(String::from("ACP apagado")),
                Err(f) => notas.push(format!("no se pudo apagar el ACP: {}", f)),
            }
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.acp.encender().map_err(|f| f.en("volver a encender el ACP"))?;
        self.dormida = false;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("ACP encendido y reiniciado")] })
    }
}

impl TarjetaSonido for Tarjeta {
    fn puerto_para(&self, identidad: &Identidad) -> Option<u32> {
        let (instancia, papel) = codecs::donde(self.acp.chip.familia, identidad)?;
        if !self.declarado.i2s {
            return None;
        }
        if let Papel::Amplificador { con_volumen } = papel {
            let todos = self.amplificadores.get().map_or(true, |(_, antes)| antes);
            self.amplificadores.set(Some((instancia, todos && con_volumen)));
        }
        Some(instancia.puerto())
    }

    fn modos_enlace(&self, puerto: u32, _sentido: Sentido) -> Vec<Modo> {
        match Instancia::de_puerto(puerto) {
            Some(_) => alloc::vec![self.modo_i2s()],
            None => Vec::new(),
        }
    }

    fn puntos(&self) -> Vec<Punto> {
        let mut puntos = Vec::new();
        if self.declarado.pdm {
            puntos.push(Punto {
                id: PUNTO_MICROFONOS,
                sentido: Sentido::Entrada,
                tipo: TipoPunto::Microfono,
                nombre: String::from("micrófonos digitales"),
                presencia: Presencia::Fijo,
                utilizable: true,
                modos: alloc::vec![Modo { canales: 2, frecuencias: F_48K, profundidades: P_PDM }],
                volumen_software: true,
                detalle: String::from("PDM directo al ACP"),
                ..Punto::default()
            });
        }
        if let Some((instancia, con_volumen)) = self.amplificadores.get() {
            puntos.push(Punto {
                id: PUNTO_ALTAVOCES,
                sentido: Sentido::Salida,
                tipo: TipoPunto::Altavoz,
                nombre: String::from("altavoces"),
                presencia: Presencia::Fijo,
                utilizable: true,
                modos: alloc::vec![self.modo_i2s()],
                recurso: Some(instancia.puerto()),
                // Con un amplificador mudo, el volumen lo pone la mezcla.
                volumen_software: !con_volumen,
                detalle: format!("I2S {}", instancia.nombre()),
                ..Punto::default()
            });
        }
        puntos
    }

    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        if self.dormida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el ACP está dormido"));
        }
        let camino = self.camino(pedido)?;
        let formato = pedido.formato;
        let modo = match camino {
            Camino::Pdm => Modo { canales: 2, frecuencias: F_48K, profundidades: P_PDM },
            Camino::I2s(_) => self.modo_i2s(),
        };
        if !Self::admite(camino, modo, formato) {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el ACP no admite {} Hz, {} bits, {} canales en ese camino", formato.frecuencia, formato.bits, formato.canales),
            ));
        }
        if self.flujos.iter().any(|f| f.anillo.camino == camino && f.anillo.sentido == pedido.sentido) {
            return Err(Fallo::nuevo(Causa::Lleno, "ese enlace del ACP ya tiene un flujo en ese sentido"));
        }
        // Los dos sentidos de un enlace comparten los relojes.
        if let Some(f) = self.flujos.iter().find(|f| f.anillo.camino == camino)
            && (f.anillo.formato.frecuencia, f.anillo.formato.bits) != (formato.frecuencia, formato.bits)
        {
            return Err(Fallo::nuevo(
                Causa::Lleno,
                format!("el enlace anda a {} Hz y {} bits en el otro sentido", f.anillo.formato.frecuencia, f.anillo.formato.bits),
            ));
        }
        if !self.acp.encendido {
            self.acp.encender().map_err(|f| f.en("encender el ACP"))?;
        }
        let anillo = Anillo::nuevo(&self.acp, &self.dma, camino, pedido.sentido, formato)?;
        let digital = match camino {
            Camino::Pdm => EnlaceDigital::Interno,
            Camino::I2s(_) => {
                let bits_ranura: u8 = if formato.bits == 16 { 16 } else { 32 };
                EnlaceDigital::I2s(EnlaceI2s {
                    formato: FormatoI2s::I2s,
                    bits_ranura,
                    ranuras: 2,
                    mascara: 0b11,
                    reloj_bit_hz: formato.frecuencia.saturating_mul(2).saturating_mul(u32::from(bits_ranura)),
                    reloj_maestro_hz: 0,
                    codec_amo: !self.acp.chip.acp_amo(),
                })
            }
        };
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.flujos.push(Flujo { id, anillo });
        Ok(FlujoAbierto { flujo: id, enlace: Enlace { formato, digital }, adelanto_us: 0, latencia_us: 0 })
    }

    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        self.posicion_de(flujo).map_or(0, |i| self.flujos[i].anillo.escribir(datos))
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        self.posicion_de(flujo).map_or(0, |i| self.flujos[i].anillo.leer(destino))
    }

    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        self.flujos[i].anillo.iniciar(&self.acp)
    }

    fn detener(&mut self, flujo: u32) {
        if let Some(i) = self.posicion_de(flujo) {
            self.flujos[i].anillo.detener(&self.acp);
        }
    }

    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        let a = &mut self.flujos[i].anillo;
        a.actualizar(&self.acp);
        if let Some(f) = &a.averia {
            return Err(f.clone());
        }
        Ok(Posicion {
            reproducidos: a.reproducidos,
            escritos: if a.sentido == Sentido::Entrada { a.reproducidos } else { a.escritos() },
            libres: a.libres(),
            corriendo: a.corriendo,
            en_espera: self.dormida,
            vacios: a.vacios,
        })
    }

    fn cerrar_flujo(&mut self, flujo: u32) {
        if let Some(i) = self.posicion_de(flujo) {
            // Se para antes de soltar la memoria.
            self.flujos[i].anillo.detener(&self.acp);
            self.flujos.remove(i);
        }
    }

    fn describir_flujo(&self, flujo: u32) -> String {
        self.posicion_de(flujo).map_or_else(String::new, |i| self.flujos[i].anillo.descripcion())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        Vec::new()
    }

    fn continuar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let mut arrancados = 0;
        for f in &mut self.flujos {
            if !core::mem::take(&mut f.anillo.corria) {
                continue;
            }
            match f.anillo.iniciar(&self.acp) {
                Ok(()) => arrancados += 1,
                Err(e) => {
                    notas.push(format!("no se pudo volver a arrancar el flujo {}: {}", f.id, e));
                    f.anillo.averia = Some(e);
                }
            }
        }
        notas.push(format!("{} flujos vueltos a arrancar", arrancados));
        notas
    }

    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        if self.dormida {
            return Ok(());
        }
        if activo {
            self.apagar_si_libre()
        } else if self.acp.encendido {
            Ok(())
        } else {
            self.acp.encender()
        }
    }
}

impl Drop for Tarjeta {
    /// Sin DMA y con el bus maestro apagado antes de que se suelte la memoria.
    fn drop(&mut self) {
        for f in &mut self.flujos {
            f.anillo.detener(&self.acp);
        }
        if self.acp.encendido
            && let Err(f) = self.acp.apagar()
        {
            self.diario.avisar(format!("{}: no se pudo apagar el ACP al soltarlo: {}", self.nombre, f));
        }
    }
}
