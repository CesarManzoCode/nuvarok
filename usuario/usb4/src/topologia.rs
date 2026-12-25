//! El árbol de enrutadores y sus adaptadores: qué hay y cómo se llega.
//!
//! Los enrutadores se nombran con un número que no se repite, así un túnel o un
//! pedido que quedó atrás no toca al que ocupó su lugar. Los datos de un
//! adaptador se copian al leerlos: quien los usa sigue llamando al dominio sin
//! tener nada prestado.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::registros::{SALTO_MINIMO, tipo};
use crate::retimers::Retimer;
use crate::tmu::ModoTmu;

/// Un adaptador: enrutador y puerto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ad {
    pub e: u32,
    pub p: u8,
}

/// Ancho de un enlace visto desde un adaptador, con los valores del registro.
pub mod ancho {
    pub const UNO: u8 = 1;
    pub const DOS: u8 = 2;
    /// Tres carriles de ida y uno de vuelta.
    pub const ASIMETRICO_TX: u8 = 4;
    pub const ASIMETRICO_RX: u8 = 8;

    pub const fn nombre(a: u8) -> &'static str {
        match a {
            UNO => "un carril",
            DOS => "dos carriles",
            ASIMETRICO_TX => "tres de subida y uno de bajada",
            ASIMETRICO_RX => "uno de subida y tres de bajada",
            _ => "ancho desconocido",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Adaptador {
    pub tipo: u32,
    pub deshabilitado: bool,
    /// Mayores identificadores de salto que admite de entrada y de salida.
    pub salto_entrada: u16,
    pub salto_salida: u16,
    pub contadores: u16,
    /// La palabra 4 de su espacio: los créditos sin control de flujo, escritos.
    pub cs4: u32,
    pub creditos: u16,
    pub creditos_control: u16,
    /// Búferes que ya tomaron los túneles entre equipos.
    pub creditos_equipos: u16,
    pub cap_carril: u32,
    pub cap_usb4: u32,
    pub cap_protocolo: u32,
    pub cap_tmu: u32,
    /// Los dos carriles van unidos.
    pub unido: bool,
    /// Número del carril dentro de su puerto físico.
    pub carril: u8,
    pub pareja: Option<u8>,
    /// El otro lado del enlace.
    pub remoto: Option<Ad>,
    pub equipo: Option<u32>,
    /// Lo más que da de USB 3, si el chip tiene menos de lo que dice.
    pub banda_maxima: u32,
    /// Grupo de reparto de ancho de banda DisplayPort.
    pub grupo: Option<u8>,
    /// El monitor va directo por el chip, sin túnel.
    pub redirigido: bool,
}

impl Adaptador {
    pub fn es(&self, t: u32) -> bool {
        !self.deshabilitado && self.tipo == t
    }

    pub fn es_carril(&self) -> bool {
        self.es(tipo::CARRIL)
    }

    pub fn es_dp(&self) -> bool {
        self.es(tipo::DP_ENTRADA) || self.es(tipo::DP_SALIDA)
    }

    pub fn nombre(&self) -> &'static str {
        match self.tipo {
            _ if self.deshabilitado => "deshabilitado",
            tipo::INACTIVO => "inactivo",
            tipo::CARRIL => "carril",
            tipo::NHI => "NHI",
            tipo::DP_ENTRADA => "entrada DisplayPort",
            tipo::DP_SALIDA => "salida DisplayPort",
            tipo::PCIE_ABAJO => "PCIe de bajada",
            tipo::PCIE_ARRIBA => "PCIe de subida",
            tipo::USB3_ABAJO => "USB 3 de bajada",
            tipo::USB3_ARRIBA => "USB 3 de subida",
            _ => "de tipo desconocido",
        }
    }
}

/// Qué chip es, donde el protocolo depende de eso.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modelo {
    #[default]
    Otro,
    LightRidge,
    EagleRidge,
    PortRidge,
    CactusRidge,
    FalconRidge,
    AlpineRidge,
    TitanRidge,
    IceLake,
    TigerLake,
}

/// Rarezas de un chip que no se pueden leer de él.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rarezas {
    pub sin_clx: bool,
    pub forzar_energia: bool,
    /// No dejarlo dormir mientras un monitor va directo.
    pub despierto_con_monitor: bool,
}

/// Cuántos búferes quiere el enrutador para cada protocolo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Creditos {
    pub repartidos: bool,
    pub usb3: u16,
    pub dp_aux: u16,
    pub dp_video: u16,
    pub pcie: u16,
    pub equipos: u16,
}

/// Estado de aprobación de un aparato.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Permiso {
    #[default]
    Pendiente,
    /// Puede usar PCIe.
    Dado,
    /// Dado, y además demostró tener la llave guardada.
    ConLlave,
    Negado,
}

impl Permiso {
    pub fn vale(self) -> bool {
        matches!(self, Permiso::Dado | Permiso::ConLlave)
    }
}

#[derive(Debug, Default)]
pub struct Enrutador {
    pub ruta: u64,
    pub padre: Option<u32>,
    pub profundidad: u8,
    /// Adaptador por el que sube hacia el equipo.
    pub subida: u8,
    /// Palabras 0 a 4 de su espacio.
    pub cabecera: [u32; 5],
    pub fabricante: u16,
    pub dispositivo: u16,
    pub revision: u8,
    /// Versión de USB4: 0 si es Thunderbolt.
    pub usb4: u8,
    /// 1 a 3 en Thunderbolt, 4 en USB4.
    pub generacion: u8,
    pub modelo: Modelo,
    pub uid: u64,
    pub uuid: [u8; 16],
    pub marca: String,
    pub nombre: String,
    /// Identificadores de la DROM.
    pub drom_marca: u16,
    pub drom_modelo: u16,
    pub nvm: Option<(u32, u32)>,

    pub cap_eventos: u32,
    pub cap_tiempo: u32,
    pub cap_lc: u32,
    pub cap_bajo_consumo: u32,
    pub cap_tmu: u32,

    pub adaptadores: Vec<Adaptador>,
    entradas: Vec<BTreeSet<u16>>,
    salidas: Vec<BTreeSet<u16>>,

    pub rarezas: Rarezas,
    pub creditos: Creditos,
    /// Gigabits por carril y ancho del enlace que sube.
    pub velocidad: u8,
    pub ancho: u8,
    pub ancho_preferido: u8,
    /// El enlace que sube es USB4 y no Thunderbolt 3.
    pub enlace_usb4: bool,
    pub tmu: ModoTmu,
    pub tmu_pedido: ModoTmu,
    pub tmu_unidireccional: bool,
    /// Estados CL encendidos en el enlace que sube.
    pub clx: u8,
    pub permiso: Permiso,
    /// Lo conectó el firmware del equipo antes de arrancar.
    pub de_arranque: bool,
    /// Se fue: no se le escribe más.
    pub ido: bool,
    pub retimers: Vec<Retimer>,

    // Solo con administrador de firmware.
    pub enlace_firmware: u8,
    pub conexion_firmware: u8,
    pub llave_firmware: u8,
}

impl Enrutador {
    pub fn es_usb4(&self) -> bool {
        self.usb4 >= 1
    }

    /// Prepara un lugar por adaptador.
    pub fn con_adaptadores(&mut self, ultimo: u8) {
        let n = usize::from(ultimo) + 1;
        self.adaptadores = alloc::vec![Adaptador::default(); n];
        self.entradas = alloc::vec![BTreeSet::new(); n];
        self.salidas = alloc::vec![BTreeSet::new(); n];
    }

    pub fn ultimo(&self) -> u8 {
        self.adaptadores.len().saturating_sub(1) as u8
    }

    /// El primero de un tipo.
    pub fn primero(&self, t: u32) -> Option<u8> {
        self.adaptadores.iter().position(|a| a.es(t)).map(|p| p as u8)
    }

    pub fn titulo(&self) -> String {
        if self.marca.is_empty() && self.nombre.is_empty() {
            format!("enrutador {:04x}:{:04x} en {:x}", self.fabricante, self.dispositivo, self.ruta)
        } else {
            format!("{} {} en {:x}", self.marca, self.nombre, self.ruta)
        }
    }
}

#[derive(Default)]
pub struct Topologia {
    enrutadores: BTreeMap<u32, Enrutador>,
    siguiente: u32,
    pub raiz: Option<u32>,
}

impl Topologia {
    pub fn agregar(&mut self, enrutador: Enrutador) -> u32 {
        self.siguiente = self.siguiente.wrapping_add(1);
        self.enrutadores.insert(self.siguiente, enrutador);
        self.siguiente
    }

    pub fn quitar(&mut self, e: u32) -> Option<Enrutador> {
        if self.raiz == Some(e) {
            self.raiz = None;
        }
        self.enrutadores.remove(&e)
    }

    pub fn vaciar(&mut self) {
        self.enrutadores.clear();
        self.raiz = None;
    }

    pub fn hay(&self, e: u32) -> bool {
        self.enrutadores.contains_key(&e)
    }

    pub fn ver(&self, e: u32) -> Option<&Enrutador> {
        self.enrutadores.get(&e)
    }

    pub fn enr(&self, e: u32) -> Result<&Enrutador, Fallo> {
        self.enrutadores.get(&e).ok_or_else(|| Fallo::ausente("un enrutador que ya se quitó"))
    }

    pub fn enr_mut(&mut self, e: u32) -> Result<&mut Enrutador, Fallo> {
        self.enrutadores.get_mut(&e).ok_or_else(|| Fallo::ausente("un enrutador que ya se quitó"))
    }

    pub fn todos(&self) -> impl Iterator<Item = (u32, &Enrutador)> {
        self.enrutadores.iter().map(|(n, e)| (*n, e))
    }

    pub fn ids(&self) -> Vec<u32> {
        self.enrutadores.keys().copied().collect()
    }

    pub fn por_ruta(&self, ruta: u64) -> Option<u32> {
        self.enrutadores.iter().find(|(_, e)| e.ruta == ruta && !e.ido).map(|(n, _)| *n)
    }

    pub fn por_uuid(&self, uuid: &[u8; 16]) -> Option<u32> {
        self.enrutadores.iter().find(|(_, e)| e.uuid == *uuid).map(|(n, _)| *n)
    }

    /// Se fue, o nunca estuvo.
    pub fn ido(&self, e: u32) -> bool {
        self.enrutadores.get(&e).is_none_or(|e| e.ido)
    }

    /// Los datos de un adaptador; uno que no existe es uno deshabilitado.
    pub fn ad(&self, a: Ad) -> Adaptador {
        self.enrutadores
            .get(&a.e)
            .and_then(|e| e.adaptadores.get(usize::from(a.p)))
            .copied()
            .unwrap_or(Adaptador { deshabilitado: true, ..Adaptador::default() })
    }

    pub fn cambiar(&mut self, a: Ad, como: impl FnOnce(&mut Adaptador)) {
        if let Some(x) = self.enrutadores.get_mut(&a.e).and_then(|e| e.adaptadores.get_mut(usize::from(a.p))) {
            como(x);
        }
    }

    /// Los adaptadores de un enrutador, sin el 0, que es él mismo.
    pub fn puertos(&self, e: u32) -> Vec<Ad> {
        match self.enrutadores.get(&e) {
            Some(x) => (1..=x.ultimo()).map(|p| Ad { e, p }).collect(),
            None => Vec::new(),
        }
    }

    pub fn puertos_de(&self, e: u32, t: u32) -> Vec<Ad> {
        self.puertos(e).into_iter().filter(|a| self.ad(*a).es(t)).collect()
    }

    pub fn subida(&self, e: u32) -> Ad {
        Ad { e, p: self.ver(e).map_or(0, |x| x.subida) }
    }

    pub fn es_subida(&self, a: Ad) -> bool {
        self.ver(a.e).is_some_and(|x| x.subida == a.p)
    }

    pub fn ruta(&self, e: u32) -> u64 {
        self.ver(e).map_or(0, |x| x.ruta)
    }

    pub fn padre(&self, e: u32) -> Option<u32> {
        self.ver(e)?.padre
    }

    /// El adaptador del padre al que está conectado `e`.
    pub fn bajada_hacia(&self, e: u32) -> Option<Ad> {
        let x = self.ver(e)?;
        let padre = x.padre?;
        Some(Ad { e: padre, p: puerto_en(x.ruta, x.profundidad.checked_sub(1)?) })
    }

    pub fn pareja(&self, a: Ad) -> Option<Ad> {
        self.ad(a).pareja.map(|p| Ad { e: a.e, p })
    }

    /// Un carril que lleva a otro enrutador.
    pub fn con_remoto(&self, a: Ad) -> bool {
        let x = self.ad(a);
        // Con los carriles unidos solo cuenta el primero, o se recorrería dos veces.
        x.es_carril() && !self.es_subida(a) && x.remoto.is_some() && !(x.pareja.is_some() && x.carril != 0)
    }

    /// Enrutadores conectados directamente por debajo.
    pub fn hijos(&self, e: u32) -> Vec<u32> {
        self.puertos(e).into_iter().filter(|a| self.con_remoto(*a)).filter_map(|a| self.ad(a).remoto).map(|r| r.e).collect()
    }

    /// `e` y todo lo que cuelga de él, los de arriba primero.
    pub fn rama(&self, e: u32) -> Vec<u32> {
        let mut todos = alloc::vec![e];
        let mut n = 0;
        while n < todos.len() {
            for h in self.hijos(todos[n]) {
                if !todos.contains(&h) {
                    todos.push(h);
                }
            }
            n += 1;
        }
        todos
    }

    /// `b` cuelga de `a` o es él mismo.
    fn alcanza(&self, a: u32, b: u32) -> bool {
        let (Some(a), Some(b)) = (self.ver(a), self.ver(b)) else { return false };
        if a.profundidad > b.profundidad {
            return false;
        }
        let bits = u32::from(a.profundidad) * 8;
        let mascara = 1u64.checked_shl(bits).map_or(u64::MAX, |x| x - 1);
        a.ruta & mascara == b.ruta & mascara
    }

    /// El adaptador que sigue a `previo` yendo de `desde` a `hasta`: alterna el
    /// de salida de un enrutador y el de entrada del siguiente.
    fn siguiente_en_ruta(&self, desde: Ad, hasta: Ad, previo: Option<Ad>) -> Option<Ad> {
        let Some(previo) = previo else { return Some(desde) };
        if previo.e == hasta.e {
            return (previo != hasta).then_some(hasta);
        }
        let p = self.ad(previo);
        let sigue = if self.alcanza(previo.e, hasta.e) {
            let destino = self.ver(hasta.e)?;
            let nivel = self.ver(previo.e)?.profundidad;
            let baja = Ad { e: previo.e, p: puerto_en(destino.ruta, nivel) };
            match p.remoto {
                Some(remoto) if baja == previo || self.pareja(baja) == Some(previo) => remoto,
                _ => baja,
            }
        } else if self.es_subida(previo) {
            p.remoto?
        } else {
            let sube = self.subida(previo.e);
            let s = self.ad(sube);
            match s.pareja {
                Some(otra) if s.carril != p.carril => Ad { e: sube.e, p: otra },
                _ => sube,
            }
        };
        (sigue != previo).then_some(sigue)
    }

    /// Los adaptadores que se cruzan de `desde` a `hasta`, los dos incluidos;
    /// vacío si no se llega.
    pub fn trayecto(&self, desde: Ad, hasta: Ad) -> Vec<Ad> {
        let mut lista: Vec<Ad> = Vec::new();
        while let Some(a) = self.siguiente_en_ruta(desde, hasta, lista.last().copied()) {
            if lista.len() >= 2 * crate::registros::SALTOS_MAXIMOS {
                return Vec::new();
            }
            lista.push(a);
        }
        if lista.last() == Some(&hasta) { lista } else { Vec::new() }
    }

    /// Reserva un identificador de salto en `minimo..=maximo`; `None` en el
    /// máximo es el del adaptador.
    fn reservar(&mut self, a: Ad, entrada: bool, minimo: u16, maximo: Option<u16>) -> Result<u16, Fallo> {
        let x = self.ad(a);
        let tope = if entrada { x.salto_entrada } else { x.salto_salida };
        // El NHI no aparta los primeros para el protocolo.
        let minimo = if x.tipo == tipo::NHI { minimo } else { minimo.max(SALTO_MINIMO) };
        let maximo = maximo.map_or(tope, |m| m.min(tope));
        let usados = self
            .enrutadores
            .get_mut(&a.e)
            .and_then(|e| if entrada { e.entradas.get_mut(usize::from(a.p)) } else { e.salidas.get_mut(usize::from(a.p)) })
            .ok_or_else(|| Fallo::ausente("un adaptador que ya no está"))?;
        match (minimo..=maximo).find(|n| !usados.contains(n)) {
            Some(n) => {
                usados.insert(n);
                Ok(n)
            }
            None => Err(Fallo::nuevo(
                Causa::Lleno,
                format!(
                    "el adaptador {} no tiene libre ningún identificador de {} entre {} y {}",
                    a.p,
                    if entrada { "entrada" } else { "salida" },
                    minimo,
                    maximo
                ),
            )),
        }
    }

    pub fn reservar_entrada(&mut self, a: Ad, minimo: u16, maximo: Option<u16>) -> Result<u16, Fallo> {
        self.reservar(a, true, minimo, maximo)
    }

    pub fn reservar_salida(&mut self, a: Ad, minimo: u16, maximo: Option<u16>) -> Result<u16, Fallo> {
        self.reservar(a, false, minimo, maximo)
    }

    pub fn soltar_entrada(&mut self, a: Ad, salto: u16) {
        if let Some(u) = self.enrutadores.get_mut(&a.e).and_then(|e| e.entradas.get_mut(usize::from(a.p))) {
            u.remove(&salto);
        }
    }

    pub fn soltar_salida(&mut self, a: Ad, salto: u16) {
        if let Some(u) = self.enrutadores.get_mut(&a.e).and_then(|e| e.salidas.get_mut(usize::from(a.p))) {
            u.remove(&salto);
        }
    }

    /// Une los dos lados de un enlace, y sus segundos carriles si los tienen.
    pub fn conectar(&mut self, bajada: Ad, subida: Ad) {
        self.cambiar(bajada, |a| a.remoto = Some(subida));
        self.cambiar(subida, |a| a.remoto = Some(bajada));
        if let (Some(b), Some(s)) = (self.pareja(bajada), self.pareja(subida)) {
            self.cambiar(b, |a| a.remoto = Some(s));
            self.cambiar(s, |a| a.remoto = Some(b));
        }
    }

    pub fn desconectar(&mut self, bajada: Ad) {
        for a in [Some(bajada), self.pareja(bajada)].into_iter().flatten() {
            self.cambiar(a, |x| {
                x.remoto = None;
                x.unido = false;
            });
        }
    }
}

/// El adaptador de bajada que toma una ruta en el nivel dado.
pub fn puerto_en(ruta: u64, nivel: u8) -> u8 {
    (ruta.checked_shr(u32::from(nivel) * 8).unwrap_or(0) & 0x3F) as u8
}

/// Cuántos enrutadores hay que cruzar para llegar a una ruta.
pub fn profundidad(ruta: u64) -> u8 {
    (64 - ruta.leading_zeros()).div_ceil(8) as u8
}
