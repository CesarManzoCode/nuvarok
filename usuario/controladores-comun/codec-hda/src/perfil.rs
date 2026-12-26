//! El códec genérico con lo propio de un fabricante encima. Un `Perfil` dice qué
//! hacer en cada momento; `CodecFabricante` lo llama y lleva las luces de
//! silencio. Lo demás lo sigue haciendo el genérico.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::fallo::Fallo;
use controlador::familias::sonido::{CodecSonido, Enlace, Novedad, Presencia, Punto, Reanudacion, Sentido, TipoEnlace};
use controlador::familias::Comun;

use crate::bus::Bus;
use crate::codec::Codec;
use crate::modelos::{Led, Rasgos};
use crate::verbos::*;
use crate::CodecGenerico;

const V_LEER_GPIO_DATO: u32 = 0xf15;
/// El nodo de los coeficientes de los Realtek.
const NODO_COEFICIENTES: u16 = 0x20;

/// Las salidas y entradas tal como están, para quien decide qué hacer.
pub struct Salidas<'a> {
    pub puntos: &'a [Punto],
}

impl Salidas<'_> {
    /// El pin del primer punto de ese tipo que tenga algo conectado o fijo.
    pub fn presente(&self, sentido: Sentido, tipo: controlador::familias::sonido::TipoPunto) -> Option<u16> {
        self.puntos
            .iter()
            .find(|p| p.sentido == sentido && p.tipo == tipo && matches!(p.presencia, Presencia::Conectado | Presencia::Fijo))
            .map(|p| p.nodo)
    }

    /// El pin del primer punto de ese tipo, conectado o no.
    pub fn pin(&self, sentido: Sentido, tipo: controlador::familias::sonido::TipoPunto) -> Option<u16> {
        self.puntos.iter().find(|p| p.sentido == sentido && p.tipo == tipo).map(|p| p.nodo)
    }
}

/// Lo que un fabricante hace además del genérico. Todo es opcional.
pub trait Perfil: Send {
    /// Al armar el códec y otra vez al reanudar.
    fn iniciar(&mut self, bus: &Bus, codec: &Codec, puntos: &Salidas) -> Result<(), Fallo> {
        let _ = (bus, codec, puntos);
        Ok(())
    }

    /// Antes de dormir: apagar amplificadores sin chasquido.
    fn apagar(&mut self, bus: &Bus, codec: &Codec, puntos: &Salidas) -> Result<(), Fallo> {
        let _ = (bus, codec, puntos);
        Ok(())
    }

    /// Se conectó o desconectó algo.
    fn conexion(&mut self, bus: &Bus, codec: &Codec, puntos: &Salidas) -> Result<(), Fallo> {
        let _ = (bus, codec, puntos);
        Ok(())
    }

    /// Antes de que un flujo se enganche a ese punto, y después de soltarlo.
    fn flujo(&mut self, bus: &Bus, codec: &Codec, punto: &Punto, activo: bool) -> Result<(), Fallo> {
        let _ = (bus, codec, punto, activo);
        Ok(())
    }

    /// Una línea para el informe.
    fn describir(&self) -> String {
        String::new()
    }
}

pub struct CodecFabricante<P: Perfil> {
    generico: CodecGenerico,
    perfil: P,
    rasgos: &'static Rasgos,
    /// (punto, silenciado) de los que se les fijó volumen.
    mudos: Vec<(u32, Sentido, bool)>,
    presencias: Vec<(u32, Presencia)>,
    fallos: Vec<String>,
}

impl<P: Perfil> CodecFabricante<P> {
    /// Envuelve el genérico ya armado y corre el arranque del perfil.
    pub fn nuevo(generico: CodecGenerico, perfil: P, rasgos: &'static Rasgos) -> CodecFabricante<P> {
        let mut c = CodecFabricante { generico, perfil, rasgos, mudos: Vec::new(), presencias: Vec::new(), fallos: Vec::new() };
        c.arrancar();
        c
    }

    fn anotar(&mut self, que: &str, r: Result<(), Fallo>) {
        if let Err(f) = r {
            self.fallos.push(format!("{}: {}", que, f));
        }
    }

    fn arrancar(&mut self) {
        let puntos = self.generico.puntos();
        let s = Salidas { puntos: &puntos };
        let r = self.perfil.iniciar(self.generico.bus(), self.generico.codec(), &s);
        self.anotar("arranque propio del códec", r);
        let r = self.perfil.conexion(self.generico.bus(), self.generico.codec(), &s);
        self.anotar("lo conectado", r);
        self.presencias = puntos.iter().map(|p| (p.id, p.presencia)).collect();
        self.luces();
    }

    fn revisar_presencias(&mut self) {
        let puntos = self.generico.puntos();
        let ahora: Vec<(u32, Presencia)> = puntos.iter().map(|p| (p.id, p.presencia)).collect();
        if ahora != self.presencias {
            self.presencias = ahora;
            let r = self.perfil.conexion(self.generico.bus(), self.generico.codec(), &Salidas { puntos: &puntos });
            self.anotar("al cambiar lo conectado", r);
        }
    }

    /// Encendida cuando todo lo de ese sentido que se ha tocado está en silencio.
    fn todo_mudo(&self, sentido: Sentido) -> bool {
        let mut de = self.mudos.iter().filter(|m| m.1 == sentido).peekable();
        de.peek().is_some() && de.all(|m| m.2)
    }

    fn luz(&self, led: Led, mudo: bool) -> Result<(), Fallo> {
        let bus = self.generico.bus();
        match led {
            Led::Ninguno => Ok(()),
            Led::Gpio { mascara, invertido } => {
                let Some(grupo) = self.generico.codec().grupo_audio else { return Ok(()) };
                let antes = bus.v12(grupo, V_LEER_GPIO_DATO, 0)? as u8;
                let dato = if mudo != invertido { antes | mascara } else { antes & !mascara };
                bus.v12(grupo, V_FIJAR_GPIO_DATO, u32::from(dato)).map(|_| ())
            }
            Led::Pin { nodo, invertido } => {
                let antes = bus.v12(u16::from(nodo), V_LEER_CONTROL_PIN, 0)? as u8;
                let vref = if mudo != invertido { 4 } else { 0 };
                bus.v12(u16::from(nodo), V_FIJAR_CONTROL_PIN, u32::from((antes & !7) | vref)).map(|_| ())
            }
            Led::Coeficiente { indice, mascara, encendido, apagado } => {
                let valor = if mudo { encendido } else { apagado };
                bus.v4(NODO_COEFICIENTES, V4_FIJAR_INDICE_COEFICIENTE, u32::from(indice))?;
                let antes = bus.v4(NODO_COEFICIENTES, V4_LEER_COEFICIENTE, 0)? as u16;
                bus.v4(NODO_COEFICIENTES, V4_FIJAR_INDICE_COEFICIENTE, u32::from(indice))?;
                bus.v4(NODO_COEFICIENTES, V4_FIJAR_COEFICIENTE, u32::from((antes & !mascara) | (valor & mascara))).map(|_| ())
            }
        }
    }

    fn luces(&mut self) {
        let r = self.luz(self.rasgos.led_mudo, self.todo_mudo(Sentido::Salida));
        self.anotar("luz de silencio", r);
        let r = self.luz(self.rasgos.led_micro, self.todo_mudo(Sentido::Entrada));
        self.anotar("luz de micrófono silenciado", r);
    }

    fn silencio_de(&mut self, punto: u32, silencio: bool) {
        let Some(sentido) = self.generico.puntos().iter().find(|p| p.id == punto).map(|p| p.sentido) else { return };
        match self.mudos.iter_mut().find(|m| m.0 == punto) {
            Some(m) => m.2 = silencio,
            None => self.mudos.push((punto, sentido, silencio)),
        }
        self.luces();
    }

    fn flujo_de(&mut self, punto: u32, activo: bool) {
        let puntos = self.generico.puntos();
        if let Some(p) = puntos.iter().find(|p| p.id == punto) {
            let r = self.perfil.flujo(self.generico.bus(), self.generico.codec(), p, activo);
            self.anotar("al empezar o terminar un flujo", r);
        }
    }
}

impl<P: Perfil> Comun for CodecFabricante<P> {
    fn describir(&self) -> String {
        let mut t = self.generico.describir();
        let propio = self.perfil.describir();
        if !propio.is_empty() {
            t.push_str(&format!("    {}\n", propio));
        }
        if !self.rasgos.amplificador.is_empty() {
            t.push_str(&format!("    este equipo lleva además: {}\n", self.rasgos.amplificador));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.generico.diario()
    }

    fn ausente(&self) -> bool {
        self.generico.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let puntos = self.generico.puntos();
        let r = self.perfil.apagar(self.generico.bus(), self.generico.codec(), &Salidas { puntos: &puntos });
        let mut notas = self.generico.suspender();
        if let Err(f) = r {
            notas.push(format!("al dormir: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = self.generico.reanudar()?;
        self.arrancar();
        Ok(r)
    }
}

impl<P: Perfil> CodecSonido for CodecFabricante<P> {
    fn enlace(&self) -> TipoEnlace {
        self.generico.enlace()
    }

    fn puntos(&self) -> Vec<Punto> {
        self.generico.puntos()
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        let r = self.generico.revisar()?;
        self.revisar_presencias();
        Ok(r)
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        let mut f = self.generico.tomar_fallos();
        f.append(&mut self.fallos);
        f
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let r = self.generico.preparar(punto, volumen, silencio)?;
        self.silencio_de(punto, silencio);
        Ok(r)
    }

    fn conectar(&mut self, punto: u32, enlace: &Enlace) -> Result<(), Fallo> {
        self.flujo_de(punto, true);
        self.generico.conectar(punto, enlace)
    }

    fn desconectar(&mut self, punto: u32) -> Result<(), Fallo> {
        let r = self.generico.desconectar(punto);
        self.flujo_de(punto, false);
        r
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let r = self.generico.fijar_volumen(punto, volumen, silencio)?;
        self.silencio_de(punto, silencio);
        Ok(r)
    }

    fn explicar_averia(&mut self, punto: u32, averia: Fallo) -> Fallo {
        self.generico.explicar_averia(punto, averia)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Novedad> {
        let r = self.generico.atender(numero, paquete);
        if !r.is_empty() {
            self.revisar_presencias();
        }
        r
    }

    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        self.generico.fijar_ahorro(activo)
    }
}
