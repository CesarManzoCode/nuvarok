//! Los contextos de los clientes (su MMU, su memoria, sus colas) y las colas de
//! trabajos: un anillo de 4 KiB que el firmware vacía cuando suena su timbre.

use alloc::collections::BTreeMap;
use alloc::format;

use controlador::familias::plataforma::ZonaAcelerador;
use controlador::pci::dma::{self, Dma, Tramos};
use controlador::{Causa, Fallo};

use crate::memoria::{Huecos, PAGINA, Rango, Rangos, Tablas};

/// Contextos de cliente: el 0 es el del firmware y el 1 está reservado.
pub const PRIMER_CONTEXTO: u32 = 2;
pub const ULTIMO_CONTEXTO: u32 = 127;
pub const COLAS_POR_CONTEXTO: usize = 16;
const BUFERES_POR_CONTEXTO: usize = 1024;

const CABECERA: usize = 64;
const ENTRADA: usize = 64;
/// Entradas que caben en la página de una cola.
const ENTRADAS: u32 = ((PAGINA as usize - CABECERA) / ENTRADA) as u32;

/// Memoria de un contexto, mapeada en la NPU.
pub struct Bufer {
    pub direccion: u64,
    pub mem: Tramos,
    /// De qué reparto salió su dirección.
    reparto: usize,
}

impl Bufer {
    pub fn bytes(&self) -> u64 {
        self.mem.largo() as u64
    }
}

/// Las direcciones de un contexto: sus tablas y lo repartido en cada rango.
pub struct Espacio {
    pub tablas: Tablas,
    repartos: [Huecos; 3],
    alta_es_general: bool,
}

impl Espacio {
    pub fn nuevo(dma: &Dma, bits: u32, general: Rango, baja: Rango, alta: Rango) -> Result<Espacio, Fallo> {
        Ok(Espacio {
            tablas: Tablas::nuevas(dma, bits)?,
            repartos: [Huecos::nuevos(general), Huecos::nuevos(baja), Huecos::nuevos(alta)],
            alta_es_general: alta.desde == general.desde,
        })
    }

    pub fn cliente(dma: &Dma, bits: u32, r: &Rangos) -> Result<Espacio, Fallo> {
        Espacio::nuevo(dma, bits, r.general, r.baja, r.alta)
    }

    fn reparto(&self, zona: ZonaAcelerador) -> usize {
        match zona {
            ZonaAcelerador::General | ZonaAcelerador::Programa => 0,
            ZonaAcelerador::Baja => 1,
            ZonaAcelerador::Alta if self.alta_es_general => 0,
            ZonaAcelerador::Alta => 2,
        }
    }

    fn mapear(&mut self, dma: &Dma, direccion: u64, reparto: usize, bytes: usize) -> Result<Bufer, Fallo> {
        let hecho = dma.tramos(bytes).and_then(|mem| {
            self.tablas.mapear(dma, direccion, mem.tramos())?;
            mem.vaciar_cache(0, mem.largo());
            Ok(Bufer { direccion, mem, reparto })
        });
        if hecho.is_err() {
            self.tablas.quitar(direccion, bytes as u64);
            self.repartos[reparto].soltar(direccion);
        }
        hecho
    }

    /// Memoria nueva en cero en la zona pedida.
    pub fn reservar(&mut self, dma: &Dma, bytes: u64, zona: ZonaAcelerador) -> Result<Bufer, Fallo> {
        let n = self.reparto(zona);
        let largo = usize::try_from(bytes)
            .ok()
            .filter(|_| bytes != 0)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} bytes de memoria", bytes)))?;
        let direccion = self.repartos[n]
            .tomar(bytes, PAGINA)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("no quedan {} bytes de direcciones en esa zona", bytes)))?;
        self.mapear(dma, direccion, n, largo)
    }

    /// Memoria en la dirección que manda el firmware.
    pub fn reservar_en(&mut self, dma: &Dma, direccion: u64, bytes: u64) -> Result<Bufer, Fallo> {
        let n = (0..self.repartos.len())
            .find(|&n| self.repartos[n].apartar(direccion, bytes))
            .ok_or_else(|| Fallo::protocolo(format!("el firmware pide {:#x}+{:#x}, que no está libre", direccion, bytes)))?;
        self.mapear(dma, direccion, n, bytes as usize)
    }

    /// Quita el mapeo. Falta invalidar la TLB antes de soltar la memoria.
    pub fn desmapear(&mut self, b: &Bufer) {
        self.tablas.quitar(b.direccion, b.bytes());
        self.repartos[b.reparto].soltar(b.direccion);
    }

    pub fn libres(&self) -> u64 {
        self.repartos[0].libres()
    }
}

/// Un trabajo entregado y sin terminar.
pub struct Trabajo {
    pub cola: u32,
    pub secuencia: u64,
}

pub struct Cola {
    /// El anillo, en el contexto global.
    pub anillo: Bufer,
    pub timbre: u32,
    pub banda: u32,
    /// El firmware la conoce (se pierde con un arranque en frío).
    pub registrada: bool,
    /// Donde el firmware guarda un trabajo que interrumpe: (primario, secundario).
    pub desalojo: (Option<Bufer>, Option<Bufer>),
    pub siguiente_secuencia: u64,
}

impl Cola {
    /// Deja el anillo vacío.
    pub fn vaciar(&mut self) {
        self.anillo.mem.poner_cero(0, self.anillo.mem.largo());
        self.anillo.mem.vaciar_cache(0, self.anillo.mem.largo());
    }

    /// Apunta un trabajo al final del anillo. Después hay que tocar el timbre.
    pub fn poner(&mut self, programa: u64, trabajo: u32) -> Result<(), Fallo> {
        let m = &self.anillo.mem;
        m.vaciar_cache(0, CABECERA);
        let cabeza = m.leer32(4);
        let cola = m.leer32(8);
        if cabeza >= ENTRADAS || cola >= ENTRADAS {
            return Err(Fallo::protocolo(format!("la cola de trabajos quedó con índices {} y {} de {}", cabeza, cola, ENTRADAS)));
        }
        let siguiente = (cola + 1) % ENTRADAS;
        if siguiente == cabeza {
            return Err(Fallo::nuevo(Causa::Lleno, "la cola de trabajos está llena"));
        }
        let en = CABECERA + cola as usize * ENTRADA;
        m.poner_cero(en, ENTRADA);
        m.escribir(en, programa);
        m.escribir(en + 8, trabajo);
        let tamano = |b: &Option<Bufer>| b.as_ref().map_or((0, 0), |b| (b.direccion, b.bytes() as u32));
        let (primario, primario_bytes) = tamano(&self.desalojo.0);
        let (secundario, secundario_bytes) = tamano(&self.desalojo.1);
        m.escribir(en + 32, primario);
        m.escribir(en + 40, primario_bytes);
        m.escribir(en + 44, secundario_bytes);
        m.escribir(en + 48, secundario);
        m.vaciar_cache(en, ENTRADA);
        dma::publicar();
        m.escribir(8, siguiente);
        m.vaciar_cache(0, CABECERA);
        dma::barrera();
        Ok(())
    }
}

pub struct Contexto {
    pub espacio: Espacio,
    pub buferes: BTreeMap<u32, Bufer>,
    pub colas: BTreeMap<u32, Cola>,
    /// Trabajos en curso, por su número.
    pub trabajos: BTreeMap<u32, Trabajo>,
    /// Falló y se abortó: no admite más envíos.
    pub averiado: bool,
    siguiente_bufer: u32,
    siguiente_cola: u32,
    siguiente_trabajo: u8,
}

impl Contexto {
    pub fn nuevo(espacio: Espacio) -> Contexto {
        Contexto {
            espacio,
            buferes: BTreeMap::new(),
            colas: BTreeMap::new(),
            trabajos: BTreeMap::new(),
            averiado: false,
            siguiente_bufer: 1,
            siguiente_cola: 1,
            siguiente_trabajo: 0,
        }
    }

    pub fn guardar_bufer(&mut self, b: Bufer) -> Result<u32, Fallo> {
        if self.buferes.len() >= BUFERES_POR_CONTEXTO {
            return Err(Fallo::nuevo(Causa::Lleno, "el contexto ya tiene todos los búferes que admite"));
        }
        while self.buferes.contains_key(&self.siguiente_bufer) {
            self.siguiente_bufer = self.siguiente_bufer.wrapping_add(1).max(1);
        }
        let id = self.siguiente_bufer;
        self.siguiente_bufer = id.wrapping_add(1).max(1);
        self.buferes.insert(id, b);
        Ok(id)
    }

    pub fn numero_de_cola(&mut self) -> Result<u32, Fallo> {
        if self.colas.len() >= COLAS_POR_CONTEXTO {
            return Err(Fallo::nuevo(Causa::Lleno, format!("un contexto admite {} colas", COLAS_POR_CONTEXTO)));
        }
        while self.colas.contains_key(&self.siguiente_cola) {
            self.siguiente_cola = self.siguiente_cola % 0xfffe + 1;
        }
        let id = self.siguiente_cola;
        self.siguiente_cola = id % 0xfffe + 1;
        Ok(id)
    }

    /// El número de un trabajo lleva su contexto arriba.
    pub fn numero_de_trabajo(&mut self, ssid: u32) -> Result<u32, Fallo> {
        for _ in 0..=u8::MAX {
            self.siguiente_trabajo = self.siguiente_trabajo.wrapping_add(1);
            let n = ssid << 8 | u32::from(self.siguiente_trabajo);
            if !self.trabajos.contains_key(&n) {
                return Ok(n);
            }
        }
        Err(Fallo::nuevo(Causa::Lleno, "el contexto tiene demasiados trabajos en curso"))
    }

    /// Lo que el cliente escribió llega a memoria, y lo que escribió la NPU deja
    /// de estar tapado por la caché: antes de entregar y al terminar.
    pub fn sincronizar(&self) {
        for b in self.buferes.values() {
            b.mem.vaciar_cache(0, b.mem.largo());
        }
    }
}
