//! El lado de `sonido` de un grupo o una difusión de LE Audio: la tarjeta que
//! publica, sus flujos y el PCM en cola, por el mismo puente que A2DP y HFP.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

use administrador::{AparatoPublicado, BusAparato};
use bluetooth_pila::datos::Lector;
use controlador::Identidad;
use puente_bluetooth::sonido::{self as puente, Punto};
use puente_bluetooth::{MAX_DATOS, Mensaje, respuesta};

use crate::perfil::{Contexto, SucesoPuente};

pub const SALIDA: u32 = 1;
pub const ENTRADA: u32 = 2;
const ADELANTO_US: u32 = 100_000;

/// Lo que el módulo de sonido pide que haga el perfil.
pub enum Orden {
    /// Algún flujo empezó o dejó de correr.
    Cambio,
    /// Volumen (0 a 100) y silencio de un punto que lo tiene propio.
    Volumen(u8, bool),
}

struct Flujo {
    punto: u32,
    corriendo: bool,
    base_consumidas: u64,
    base_vacios: u64,
}

pub struct Tarjeta {
    /// El identificador estable con que se publica.
    ruta: String,
    ficha: Option<u32>,
    abierta: bool,
    pub puntos: Vec<Punto>,
    flujos: BTreeMap<u32, Flujo>,
    cola: VecDeque<i16>,
    consumidas: u64,
    vacios: u64,
}

impl Tarjeta {
    pub fn nueva(ruta: String) -> Tarjeta {
        Tarjeta {
            ruta,
            ficha: None,
            abierta: false,
            puntos: Vec::new(),
            flujos: BTreeMap::new(),
            cola: VecDeque::new(),
            consumidas: 0,
            vacios: 0,
        }
    }

    pub fn es(&self, ficha: u32) -> bool {
        self.ficha == Some(ficha)
    }

    pub fn punto(&self, id: u32) -> Option<&Punto> {
        self.puntos.iter().find(|p| p.id == id)
    }

    /// Algún flujo corre en ese punto.
    pub fn corre(&self, punto: u32) -> bool {
        self.flujos.values().any(|f| f.punto == punto && f.corriendo)
    }

    /// Publica al haber puntos, los dice al cambiar y se retira sin ninguno.
    pub fn actualizar(&mut self, ctx: &mut Contexto, perfil: &'static str, puntos: Vec<Punto>) {
        if puntos.is_empty() {
            self.retirar(ctx);
            return;
        }
        let cambiaron = puntos != self.puntos;
        self.puntos = puntos;
        if self.ficha.is_none() {
            let aparato = AparatoPublicado::nuevo(
                BusAparato::Bluetooth,
                Identidad::otro(puente::BUS, &[puente::ID]),
                &self.ruta,
                "audio",
            );
            self.ficha = Some(ctx.puentes.publicar(perfil, aparato));
        } else if cambiaron {
            self.decir_puntos(ctx);
        }
    }

    pub fn retirar(&mut self, ctx: &mut Contexto) {
        if let Some(f) = self.ficha.take() {
            ctx.puentes.retirar(f);
        }
        self.abierta = false;
        self.puntos.clear();
        self.flujos.clear();
        self.cola.clear();
    }

    fn decir_puntos(&self, ctx: &mut Contexto) {
        if let Some(f) = self.ficha
            && self.abierta
        {
            let mut m = Mensaje::nuevo(puente::aviso::PUNTOS).u8(self.puntos.len() as u8);
            for p in &self.puntos {
                m = p.escribir(m);
            }
            ctx.puentes.enviar(f, m.0);
        }
    }

    /// Los flujos dejan de servir.
    pub fn averia(&mut self, ctx: &mut Contexto, texto: &str) {
        let Some(f) = self.ficha else { return };
        for (&flujo, x) in &mut self.flujos {
            if x.corriendo {
                x.corriendo = false;
                ctx.puentes.enviar(f, Mensaje::nuevo(puente::aviso::AVERIA).u32(flujo).texto(texto).0);
            }
        }
        self.cola.clear();
    }

    pub fn puente(&mut self, ctx: &mut Contexto, ficha: u32, s: SucesoPuente) -> Option<Orden> {
        match s {
            SucesoPuente::Abierto => {
                self.abierta = true;
                self.decir_puntos(ctx);
                None
            }
            SucesoPuente::Cerrado => {
                self.abierta = false;
                self.flujos.clear();
                self.cola.clear();
                Some(Orden::Cambio)
            }
            SucesoPuente::Fallo(t) => {
                ctx.avisos.push(alloc::format!("LE Audio: no se pudo publicar la tarjeta: {t}"));
                self.ficha = None;
                None
            }
            SucesoPuente::Mensaje { id, datos } => {
                let mut l = Lector::nuevo(&datos);
                let op = l.u32()?;
                let mut orden = None;
                let r = self.pedido(op, &mut l, &mut orden);
                ctx.puentes.responder(ficha, id, respuesta(r.as_deref().map_err(|t| *t)));
                orden
            }
        }
    }

    fn pedido(&mut self, op: u32, l: &mut Lector, orden: &mut Option<Orden>) -> Result<Vec<u8>, &'static str> {
        let corto = "pedido cortado";
        match op {
            puente::pedido::ABRIR => {
                let flujo = l.u32().ok_or(corto)?;
                let punto = l.u32().ok_or(corto)?;
                let frecuencia = l.u32().ok_or(corto)?;
                let (bits, canales) = (l.u8().ok_or(corto)?, l.u8().ok_or(corto)?);
                let p = self.punto(punto).ok_or("ese punto ya no existe")?;
                if p.frecuencia != frecuencia || p.canales != canales || bits != 16 {
                    return Err("formato que el aparato no admite");
                }
                let latencia = p.latencia_us;
                let (base_consumidas, base_vacios) = (self.consumidas, self.vacios);
                self.flujos.insert(flujo, Flujo { punto, corriendo: false, base_consumidas, base_vacios });
                Ok(Mensaje::default().u32(ADELANTO_US).u32(latencia).0)
            }
            puente::pedido::DATOS => {
                let flujo = l.u32().ok_or(corto)?;
                if self.flujos.get(&flujo).is_some_and(|f| f.punto == SALIDA)
                    && let Some(p) = self.punto(SALIDA)
                {
                    // No más que lo que el módulo cree en el aire.
                    let tope = (u64::from(p.frecuencia) * puente::ANILLO_US / 1_000_000) as usize * usize::from(p.canales);
                    let libres = tope.saturating_sub(self.cola.len());
                    let pcm = l.resto().chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
                    self.cola.extend(pcm.take(libres));
                }
                Ok(Vec::new())
            }
            puente::pedido::INICIAR | puente::pedido::DETENER | puente::pedido::CERRAR => {
                let flujo = l.u32().ok_or(corto)?;
                let x = self.flujos.get_mut(&flujo).ok_or("ese flujo no está abierto")?;
                x.corriendo = op == puente::pedido::INICIAR;
                if op != puente::pedido::INICIAR && x.punto == SALIDA {
                    self.cola.clear();
                }
                if op == puente::pedido::CERRAR {
                    self.flujos.remove(&flujo);
                }
                *orden = Some(Orden::Cambio);
                Ok(Vec::new())
            }
            puente::pedido::VOLUMEN => {
                let punto = l.u32().ok_or(corto)?;
                let (volumen, silencio) = (l.u8().ok_or(corto)?, l.u8().ok_or(corto)?);
                let propio = self.punto(punto).is_some_and(|p| p.volumen_propio);
                if propio {
                    *orden = Some(Orden::Volumen(volumen.min(100), silencio != 0));
                }
                Ok(Vec::from([u8::from(propio)]))
            }
            // Suspender y reanudar llegan además como aviso de energía.
            puente::pedido::SUSPENDER | puente::pedido::REANUDAR => Ok(Vec::new()),
            _ => Err("pedido desconocido"),
        }
    }

    /// Las siguientes `cuadros` muestras por canal de la salida, completadas con
    /// silencio; cuentan como salidas.
    pub fn tomar(&mut self, cuadros: usize, canales: usize) -> Vec<i16> {
        let n = cuadros * canales;
        let mut v: Vec<i16> = self.cola.drain(..n.min(self.cola.len())).collect();
        if self.corre(SALIDA) {
            if v.len() < n {
                self.vacios += 1;
            }
            self.consumidas += (v.len() / canales.max(1)) as u64;
        }
        v.resize(n, 0);
        v
    }

    /// PCM capturado hacia los flujos de entrada.
    pub fn capturar(&self, ctx: &mut Contexto, pcm: &[i16]) {
        let Some(f) = self.ficha else { return };
        for (&flujo, _) in self.flujos.iter().filter(|(_, x)| x.punto == ENTRADA && x.corriendo) {
            for parte in pcm.chunks(MAX_DATOS / 2) {
                let bytes: Vec<u8> = parte.iter().flat_map(|m| m.to_le_bytes()).collect();
                ctx.puentes.enviar(f, Mensaje::nuevo(puente::aviso::CAPTURA).u32(flujo).resto(&bytes).0);
            }
        }
    }

    /// Dice cuánto va de cada reproducción.
    pub fn posiciones(&self, ctx: &mut Contexto) {
        let (Some(f), Some(p)) = (self.ficha, self.punto(SALIDA)) else { return };
        let cuadro = u64::from(p.canales) * 2;
        for (&flujo, x) in self.flujos.iter().filter(|(_, x)| x.punto == SALIDA && x.corriendo) {
            let m = Mensaje::nuevo(puente::aviso::POSICION)
                .u32(flujo)
                .u64(self.consumidas.saturating_sub(x.base_consumidas).saturating_mul(cuadro))
                .u64(self.vacios.saturating_sub(x.base_vacios));
            ctx.puentes.enviar(f, m.0);
        }
    }
}
