//! La memoria de la controladora MegaRAID y lo que `lsi::Hba` le pide: entregar
//! y recoger órdenes, tareas, reinicio, suspensión.
//!
//! Las órdenes llevan número desde 1: las fichas, luego la administrativa, la de
//! los sucesos, la de tareas, la de acompañamiento y las dos de los mapas; en las
//! Fusion siguen las segundas peticiones de cada ficha. En las MFI ese número
//! elige la trama; en las Fusion es el SMID.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::eprintln;
use controlador::familias::almacenamiento::{Aviso, ClaseFallo, FalloOrden, Reanudacion, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, espera};
use lsi::memoria::{le16, poner, poner16, poner32, poner64};
use lsi::{Adaptador, Alcance, Clase, Destino, Fin, Gestion, PLAZO_GESTION_US, Peticion, Resultado};

use crate::chip::{self, Modelo};
use crate::fusion::{self, Colas};
use crate::mapa::{self, Forma, Mapa, Reparto, Suelto, Via};
use crate::ordenes::{self, ASA_VOLUMEN, SIN_ESTADO};

/// Bytes por orden: la trama MFI con su lista.
const HUECO: usize = 1024;
const BYTES_SENTIDO: usize = 128;
const LARGO_SENTIDO: u8 = 96;
const BYTES_PAGINA: usize = 8192;
const MAX_FICHAS: u16 = 128;
const MAX_BYTES_ORDEN: u32 = 1 << 20;
/// Estado MFI: el número de secuencia de la orden ya no es el del volumen.
const CAMBIO_LA_CONFIGURACION: u8 = 0x67;
/// Donde empieza la lista de una orden SCSI por trama MFI.
const LISTA_MFI: usize = 0x30;

enum Modo {
    /// La cola de respuestas es un anillo de contextos con índices en memoria.
    Mfi { comun: Coherente, entradas: u32, consumidor: u32 },
    Fusion(Colas),
}

struct Ocupada {
    largo: u32,
    /// Peticiones sin contestar: bit 0 la primera, bit 1 la del espejo.
    faltan: u8,
    /// La primera que acabó mal: su SMID, estado MFI y estado SCSI.
    fallo: Option<(u16, u8, u8)>,
    /// Disco que cuenta en el reparto de lecturas.
    disco: Option<u16>,
}

/// Los mapas del firmware: con ellos una orden va derecho a su disco.
#[derive(Default)]
pub struct Mapas {
    /// La controladora admite más de 64 volúmenes.
    pub muchos: bool,
    /// Los discos sueltos llevan número de secuencia.
    pub con_secuencia: bool,
    /// Y su propio número de destino.
    pub destino_propio: bool,
    pub memoria: Option<(Forma, Coherente)>,
    pub mapa: Option<Mapa>,
    pub esperando: bool,
    pub memoria_discos: Option<Coherente>,
    pub secuencias: Option<Vec<u8>>,
    pub esperando_discos: bool,
}

pub struct Mega {
    aparato: Aparato,
    regs: Registros,
    modelo: Modelo,
    vectores: Vectores,
    control: Dma,
    datos_dma: Dma,
    huecos: Coherente,
    sentidos: Coherente,
    pub pagina: Coherente,
    pub sucesos: Coherente,
    modo: Option<Modo>,
    fichas: u16,
    max_tramos: u32,
    ocupadas: Vec<Option<Ocupada>>,
    pendientes: Vec<Fin>,
    pub secuencia: Option<u32>,
    pub esperando_suceso: bool,
    pub mapas: Mapas,
    reparto: Reparto,
    /// Alcanzan las órdenes del firmware para mandar dos por ficha.
    pares: bool,
    pub diario: Diario,
    _avisos: Avisos,
    ausente: bool,
    quieta: bool,
}

/// Si el lugar en los discos de un volumen se calcula aquí. Apagado mientras no se
/// compruebe en una tarjeta real: un cálculo malo escribiría en otro lugar.
const LUGAR_PROPIO: bool = false;

impl Mega {
    pub fn abrir(contexto: Contexto) -> Result<Mega, Fallo> {
        let Contexto { aparato, identidad, dato, avisos, diario, .. } = contexto;
        let aparato = aparato.pci()?;
        let Some(modelo) = Modelo::de(dato) else { return Err(Fallo::no_soportado("un modelo sin generación")) };
        Capacidades::de(&aparato).despertar()?;
        let regs = Registros::bar(&aparato, modelo.bar(), 0x400)?;
        // Tramas y colas por debajo de 4 GiB; los datos, donde sea.
        let control = Dma::nuevo(&aparato, 32)?;
        let datos_dma = Dma::nuevo(&aparato, 64)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let slots = usize::from(MAX_FICHAS) + usize::from(fusion::PROPIAS) + 1;
        let huecos = control.coherente(slots * HUECO)?;
        let sentidos = control.coherente((slots + usize::from(MAX_FICHAS)) * BYTES_SENTIDO)?;
        let pagina = control.coherente(BYTES_PAGINA)?;
        let sucesos = control.coherente(4096)?;
        let mut m = Mega {
            aparato,
            regs,
            modelo,
            vectores,
            control,
            datos_dma,
            huecos,
            sentidos,
            pagina,
            sucesos,
            modo: None,
            fichas: 0,
            max_tramos: 0,
            ocupadas: Vec::new(),
            pendientes: Vec::new(),
            secuencia: None,
            esperando_suceso: false,
            mapas: Mapas::default(),
            reparto: Reparto::nuevo(),
            pares: false,
            diario,
            _avisos: avisos,
            ausente: false,
            quieta: false,
        };
        m.diario.anotar(format!("MegaRAID {:#06x} ({:?}), interrupción {}", identidad.valores[1], modelo, m.vectores.nombre()));
        m.iniciar()?;
        Ok(m)
    }

    pub fn smid_admin(&self) -> u16 {
        self.fichas + 1
    }

    pub fn smid_sucesos(&self) -> u16 {
        self.fichas + 2
    }

    fn smid_tarea(&self) -> u16 {
        self.fichas + 3
    }

    fn smid_extra(&self) -> u16 {
        self.fichas + 4
    }

    pub fn smid_mapa(&self) -> u16 {
        self.fichas + 5
    }

    pub fn smid_secuencias(&self) -> u16 {
        self.fichas + 6
    }

    /// La segunda petición de una ficha.
    fn smid_espejo(&self, ficha: u16) -> u16 {
        self.fichas + fusion::PROPIAS + 1 + ficha
    }

    pub fn modelo(&self) -> Modelo {
        self.modelo
    }

    pub fn registros(&self) -> &Registros {
        &self.regs
    }

    /// La memoria que el firmware alcanza (por debajo de 4 GiB).
    pub fn control(&self) -> &Dma {
        &self.control
    }

    /// Las «skinny» usan elementos IEEE en las tramas MFI.
    pub fn ieee(&self) -> bool {
        self.modelo == Modelo::Skinny
    }

    /// Firmware a LISTO (reiniciando el chip si hace falta), colas y sucesos.
    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        let palabra = match chip::a_listo(&self.regs, self.modelo) {
            Ok(p) => p,
            Err(f) => {
                self.diario.avisar(format!("{}: se intenta reiniciar el chip", f));
                chip::reiniciar_chip(&self.regs, self.modelo)?;
                chip::a_listo(&self.regs, self.modelo)?
            }
        };
        let ordenes_fw = palabra & 0xffff;
        if ordenes_fw < 16 {
            return Err(Fallo::protocolo(format!("el firmware dice admitir {} órdenes", ordenes_fw)));
        }
        let propias = u32::from(fusion::PROPIAS) + 1;
        self.fichas = (ordenes_fw - propias).min(u32::from(MAX_FICHAS)) as u16;
        self.pares = u32::from(self.fichas) * 2 + propias <= ordenes_fw;
        // La memoria de la vez anterior se suelta antes de pedir otra.
        self.modo = None;
        self.ocupadas = (0..self.fichas).map(|_| None).collect();
        self.pendientes.clear();
        self.esperando_suceso = false;
        self.secuencia = None;
        self.mapas = Mapas::default();
        self.reparto = Reparto::nuevo();
        self.quieta = false;
        if self.modelo.fusion() {
            let colas = fusion::iniciar(&self.regs, self.modelo, &self.control, ordenes_fw, self.fichas)?;
            self.modo = Some(Modo::Fusion(colas));
            self.max_tramos = fusion::tramos_por_orden();
        } else {
            self.iniciar_mfi(ordenes_fw)?;
            let del_firmware = (palabra >> 16) & 0xff;
            let caben = ((HUECO - LISTA_MFI) / self.elemento()) as u32;
            self.max_tramos = del_firmware.max(2).min(caben);
        }
        chip::avisos(&self.regs, self.modelo, true);
        if self.modelo.fusion() {
            if let Err(f) = ordenes::abrir_mapas(self) {
                self.mapas.mapa = None;
                self.diario.avisar(format!("{}: sin vía rápida, todo va por el firmware", f));
            } else if let Err(f) = ordenes::abrir_secuencias(self) {
                self.mapas.secuencias = None;
                self.diario.avisar(format!("{}: los discos sueltos van por el firmware", f));
            }
        }
        if let Err(f) = ordenes::esperar_sucesos(self) {
            self.diario.avisar(format!("sin avisos de sucesos: {}", f));
        }
        Ok(())
    }

    fn iniciar_mfi(&mut self, ordenes_fw: u32) -> Result<(), Fallo> {
        let entradas = ordenes_fw + 1;
        // Productor, consumidor y las respuestas.
        let comun = self.control.coherente(8 + entradas as usize * 4)?;
        chip::avisos(&self.regs, self.modelo, false);
        let mut t = [0u8; 64];
        t[0] = ordenes::INIT;
        t[2] = SIN_ESTADO;
        poner16(&mut t, 0x10, ordenes::NO_PONER_EN_COLA);
        poner32(&mut t, 0x14, 32);
        poner32(&mut t, 0x18, (self.huecos.bus() + 64) as u32);
        let mut q = [0u8; 32];
        poner32(&mut q, 4, entradas);
        poner32(&mut q, 8, (comun.bus() + 8) as u32);
        poner32(&mut q, 16, comun.bus() as u32);
        poner32(&mut q, 24, (comun.bus() + 4) as u32);
        self.huecos.copiar_a(64, &q);
        self.huecos.copiar_a(0, &t);
        controlador::pci::dma::publicar();
        chip::entregar_mfi(&self.regs, self.modelo, self.huecos.bus() as u32, 1);
        self.modo = Some(Modo::Mfi { comun, entradas, consumidor: 0 });
        let mut fin = [SIN_ESTADO];
        let llego = espera::hasta(180_000_000, || {
            controlador::pci::dma::recoger();
            self.huecos.copiar_de(2, &mut fin);
            fin[0] != SIN_ESTADO
        });
        match (llego, fin[0]) {
            (true, 0) => Ok(()),
            (true, s) => Err(Fallo::protocolo(format!("MFI INIT: el firmware contestó {:#04x}", s))),
            _ => Err(Fallo::plazo("MFI INIT")),
        }
    }

    fn elemento(&self) -> usize {
        if self.ieee() { 16 } else { 12 }
    }

    /// Entrega la trama MFI `t` en el hueco de `smid`, sin esperar.
    pub fn poner_trama(&mut self, smid: u16, t: &[u8]) -> Result<(), Fallo> {
        let desde = usize::from(smid) * HUECO;
        if t.len() > HUECO {
            return Err(Fallo::nuevo(Causa::Argumento, "una trama que no cabe en su hueco"));
        }
        self.huecos.poner_cero(desde, HUECO);
        self.huecos.copiar_a(desde, t);
        controlador::pci::dma::publicar();
        match &self.modo {
            Some(Modo::Fusion(c)) => c.envolver(&self.regs, smid, self.huecos.bus_en(desde)),
            Some(Modo::Mfi { .. }) => {
                let de_mas = (t.len().div_ceil(64) as u32).saturating_sub(1);
                chip::entregar_mfi(&self.regs, self.modelo, self.huecos.bus_en(desde) as u32, de_mas);
            }
            None => return Err(Fallo::protocolo("la controladora no tiene colas")),
        }
        Ok(())
    }

    /// El estado MFI que el firmware dejó en la trama de `smid`.
    pub fn estado_de(&self, smid: u16) -> u8 {
        let mut b = [SIN_ESTADO];
        controlador::pci::dma::recoger();
        self.huecos.copiar_de(usize::from(smid) * HUECO + 2, &mut b);
        b[0]
    }

    /// Entrega una trama MFI y espera su estado.
    pub fn entregar_trama(&mut self, smid: u16, t: &[u8], plazo_us: u64) -> Result<u8, Fallo> {
        self.poner_trama(smid, t)?;
        let mut fin = SIN_ESTADO;
        let llego = espera::hasta(plazo_us, || {
            self.vaciar_cola();
            fin = self.estado_de(smid);
            fin != SIN_ESTADO
        });
        if llego { Ok(fin) } else { Err(Fallo::plazo(&format!("la orden MFI {:#04x}", t.first().copied().unwrap_or(0)))) }
    }

    /// Lo que haya en la cola de respuestas.
    fn vaciar_cola(&mut self) {
        let terminadas = match &mut self.modo {
            Some(Modo::Fusion(c)) => c.respuestas(&self.regs),
            Some(Modo::Mfi { comun, entradas, consumidor }) => {
                let mut v = Vec::new();
                controlador::pci::dma::recoger();
                let productor = comun.leer32(0);
                // Un índice fuera de la cola no se sigue.
                while productor < *entradas && *consumidor != productor && v.len() < *entradas as usize {
                    v.push(comun.leer32(8 + *consumidor as usize * 4) as u16);
                    *consumidor = (*consumidor + 1) % *entradas;
                }
                if !v.is_empty() {
                    comun.escribir(4, *consumidor);
                }
                v
            }
            None => return,
        };
        for smid in terminadas {
            self.terminar(smid);
        }
    }

    fn terminar(&mut self, smid: u16) {
        let primera_de_espejo = self.smid_espejo(0);
        let (ficha, bit) = if smid >= primera_de_espejo { (smid - primera_de_espejo, 2) } else { (smid.wrapping_sub(1), 1) };
        // Una respuesta repetida no se atiende.
        let esperada = self.ocupadas.get(usize::from(ficha)).and_then(Option::as_ref).is_some_and(|o| o.faltan & bit != 0);
        if !esperada {
            return;
        }
        let (estado, scsi) = match &self.modo {
            Some(Modo::Fusion(c)) => c.final_de(smid),
            _ => {
                let mut b = [0u8; 2];
                self.huecos.copiar_de(usize::from(smid) * HUECO + 2, &mut b);
                (b[0], b[1])
            }
        };
        if estado == CAMBIO_LA_CONFIGURACION {
            // El mapa quedó viejo: por el firmware hasta que llegue el nuevo.
            self.mapas.mapa = None;
            self.mapas.secuencias = None;
        }
        let Some(hueco) = self.ocupadas.get_mut(usize::from(ficha)) else { return };
        let Some(mut o) = hueco.take() else { return };
        o.faltan &= !bit;
        if estado != 0 && o.fallo.is_none() {
            o.fallo = Some((smid, estado, scsi));
        }
        if o.faltan != 0 {
            *hueco = Some(o);
            return;
        }
        if let Some(d) = o.disco {
            self.reparto.terminar(d);
        }
        let (smid, estado, scsi) = o.fallo.unwrap_or((smid, estado, scsi));
        let resultado = self.resultado(smid, o.largo, estado, scsi);
        self.pendientes.push(Fin { ficha, resultado });
    }

    fn resultado(&self, smid: u16, largo: u32, estado: u8, scsi: u8) -> Result<Resultado, FalloOrden> {
        let fallo = |clase, que: &str| Err(FalloOrden::nuevo(clase, format!("{} (estado MFI {:#04x})", que, estado)));
        match estado {
            0x00 => Ok(Resultado { estado: 0, sentido: Vec::new(), resto: 0 }),
            // El disco contestó con error: sentido en el búfer.
            0x2d | 0x2e => {
                let mut s = [0u8; LARGO_SENTIDO as usize];
                self.sentidos.copiar_de(usize::from(smid) * BYTES_SENTIDO, &mut s);
                let n = (usize::from(s[7]) + 8).min(s.len());
                let sentido = if s[0] == 0 { Vec::new() } else { s[..n].to_vec() };
                Ok(Resultado { estado: if scsi == 0 { 0x02 } else { scsi }, sentido, resto: largo })
            }
            0x0c | 0x33 => fallo(ClaseFallo::Ausente, "el disco o volumen no está"),
            CAMBIO_LA_CONFIGURACION => fallo(ClaseFallo::NoLista, "la configuración cambió"),
            _ => fallo(ClaseFallo::Aparato, "la controladora rechazó la orden"),
        }
    }

    /// Orden SCSI en una trama MFI.
    fn enviar_mfi(&mut self, smid: u16, p: &Peticion) -> Result<(), FalloOrden> {
        let elemento = self.elemento();
        let mut t = alloc::vec![0u8; LISTA_MFI + p.tramos.len() * elemento];
        let volumen = p.asa & ASA_VOLUMEN != 0;
        t[0] = if volumen { ordenes::SCSI_DE_VOLUMEN } else { ordenes::SCSI_DE_DISCO };
        t[1] = LARGO_SENTIDO;
        t[2] = SIN_ESTADO;
        t[4] = p.asa as u8;
        t[5] = p.lun.to_be_bytes()[1];
        t[6] = p.cdb.len() as u8;
        t[7] = p.tramos.len() as u8;
        poner32(&mut t, 0x08, u32::from(smid));
        let mut banderas = match p.sentido {
            Sentido::Ninguno => 0,
            Sentido::DelAparato => ordenes::LEER,
            Sentido::AlAparato => ordenes::ESCRIBIR,
        } | ordenes::LISTA_64;
        if self.ieee() {
            banderas |= ordenes::LISTA_IEEE;
        }
        poner16(&mut t, 0x10, banderas);
        poner32(&mut t, 0x14, p.largo);
        poner64(&mut t, 0x18, self.sentidos.bus_en(usize::from(smid) * BYTES_SENTIDO));
        poner(&mut t, 0x20, p.cdb);
        for (i, tramo) in p.tramos.iter().enumerate() {
            let d = LISTA_MFI + i * elemento;
            poner64(&mut t, d, tramo.bus);
            poner32(&mut t, d + 8, tramo.largo as u32);
        }
        self.poner_trama(smid, &t).map_err(|f| FalloOrden::nuevo(ClaseFallo::Aparato, format!("{}", f)))
    }

    /// Por dónde conviene que vaya una orden y el disco que se cuenta en el
    /// reparto de lecturas.
    fn via(&mut self, p: &Peticion) -> (Via, Option<u16>) {
        let (Some(m), Some(t)) = (&self.mapas.mapa, mapa::traslado(p.cdb)) else { return (Via::Firmware, None) };
        if p.lun != 0 {
            return (Via::Firmware, None);
        }
        let id = p.asa as u8;
        if p.asa & ASA_VOLUMEN != 0 {
            if !LUGAR_PROPIO {
                return (Via::Firmware, None);
            }
            let Some(mut c) = m.camino(self.modelo, u16::from(id), &t, p.largo, self.pares) else { return (Via::Firmware, None) };
            let disco = self.reparto.elegir(&mut c, &t);
            return (Via::Volumen(c, t), disco);
        }
        let Some((asa, interfaz)) = m.disco(u16::from(id)) else { return (Via::Firmware, None) };
        if !mapa::nvme_cabe(interfaz, p.largo) {
            return (Via::Firmware, None);
        }
        let suelto = if self.mapas.con_secuencia {
            let Some(e) = self.mapas.secuencias.as_ref().and_then(|b| b.get(8 + usize::from(id) * 8..16 + usize::from(id) * 8)) else {
                return (Via::Firmware, None);
            };
            let asa = le16(e, 2);
            if asa == 0 || asa == 0xffff {
                return (Via::Firmware, None);
            }
            let destino = if self.mapas.destino_propio { le16(e, 6) } else { u16::from(id) + 255 };
            Suelto { asa, secuencia: Some((le16(e, 0), destino)) }
        } else {
            Suelto { asa, secuencia: None }
        };
        (Via::Suelto(suelto), None)
    }

    fn enviar_fusion(&mut self, smid: u16, p: &Peticion) -> Result<(), FalloOrden> {
        let (via, disco) = self.via(p);
        let fin = self.enviar_por(smid, p, &via);
        match (&fin, self.ocupadas.get_mut(usize::from(smid - 1)).and_then(Option::as_mut)) {
            (Ok(espejo), Some(o)) => {
                o.disco = disco;
                if *espejo {
                    o.faltan |= 2;
                }
            }
            _ => {
                if let Some(d) = disco {
                    self.reparto.terminar(d);
                }
            }
        }
        fin.map(|_| ())
    }

    /// Entrega la orden; `true` si fue en dos peticiones, una por copia.
    fn enviar_por(&self, smid: u16, p: &Peticion, via: &Via) -> Result<bool, FalloOrden> {
        let Some(Modo::Fusion(c)) = &self.modo else {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, String::from("la controladora no tiene colas")));
        };
        let mut t = [0u8; fusion::TRAMA];
        let (tipo, asa) = fusion::peticion(
            &mut t,
            self.modelo,
            p.asa & ASA_VOLUMEN != 0,
            p.asa as u8,
            p.lun,
            p.cdb,
            p.sentido,
            p.largo,
            self.sentidos.bus_en(usize::from(smid) * BYTES_SENTIDO),
            LARGO_SENTIDO,
            p.tramos.len(),
            via,
        );
        c.listar(self.modelo, &mut t, smid - 1, p.tramos)?;
        let espejo = match via {
            Via::Volumen(camino, _) if fusion::es_rapida(tipo) => camino.rapida.and_then(|r| r.espejo),
            _ => None,
        };
        let Some(asa_espejo) = espejo else {
            c.entregar(&self.regs, smid, &t, tipo, asa);
            return Ok(false);
        };
        let otro = self.smid_espejo(smid - 1);
        let desde = usize::from(otro) * BYTES_SENTIDO;
        self.sentidos.poner_cero(desde, BYTES_SENTIDO);
        let dos = fusion::espejar(&mut t, smid, otro, asa_espejo, self.sentidos.bus_en(desde));
        c.entregar(&self.regs, smid, &t, tipo, asa);
        c.entregar(&self.regs, otro, &dos, tipo, asa_espejo);
        Ok(true)
    }

    /// Una tarea SCSI de las Fusion sobre un disco expuesto.
    fn tarea(&mut self, tipo: u8, asa: u32, lun: u64, abortada: u16) -> Result<(), Fallo> {
        if asa & ASA_VOLUMEN != 0 {
            return Err(Fallo::no_soportado("una tarea SCSI sobre un volumen"));
        }
        let dispositivo = ordenes::asa_de_disco(self, asa)?;
        let smid = self.smid_tarea();
        let mut t = [0u8; fusion::TRAMA];
        poner16(&mut t, 0x00, dispositivo);
        t[3] = fusion::FUNCION_SCSI_TAREA;
        t[5] = tipo;
        t[0x0d] = lun.to_be_bytes()[1];
        poner16(&mut t, 0x30, abortada);
        // Tarea sobre un disco.
        poner32(&mut t, 0x80, 1 << 1);
        let Some(Modo::Fusion(c)) = &mut self.modo else {
            return Err(Fallo::protocolo("la controladora no tiene colas"));
        };
        c.entregar(&self.regs, smid, &t, fusion::PETICION_PRIORITARIA, dispositivo);
        let mut otras = Vec::new();
        let llego = espera::hasta(PLAZO_GESTION_US, || {
            otras.append(&mut c.respuestas(&self.regs));
            otras.contains(&smid)
        });
        for o in otras {
            self.terminar(o);
        }
        if llego { Ok(()) } else { Err(Fallo::plazo("una tarea SCSI")) }
    }

    fn aquietar(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        if self.quieta {
            return hecho;
        }
        // Lo que está pedido sin plazo se aborta antes de apagar.
        let pedidas = [
            (self.esperando_suceso, self.smid_sucesos(), "el aviso de sucesos"),
            (self.mapas.esperando, self.smid_mapa(), "el mapa de RAID"),
            (self.mapas.esperando_discos, self.smid_secuencias(), "el mapa de discos"),
        ];
        for (_, pendiente, que) in pedidas.into_iter().filter(|p| p.0) {
            let smid = self.smid_extra();
            let mut t = [0u8; 64];
            let bus = self.huecos.bus_en(usize::from(pendiente) * HUECO);
            ordenes::trama_abortar(&mut t, u32::from(smid), u32::from(pendiente), bus);
            if let Err(f) = self.entregar_trama(smid, &t, 10_000_000) {
                hecho.push(format!("no se abortó {}: {}", que, f));
            }
        }
        self.esperando_suceso = false;
        self.mapas.esperando = false;
        self.mapas.esperando_discos = false;
        self.mapas.mapa = None;
        self.mapas.secuencias = None;
        for (que, codigo, mbox) in [("cachés vaciadas", ordenes::VACIAR_CACHE, 0x03u8), ("firmware apagado", ordenes::APAGAR, 0)] {
            match ordenes::directa(self, codigo, &[mbox], 0) {
                Ok((0, _)) => hecho.push(String::from(que)),
                Ok((s, _)) => hecho.push(format!("{}: el firmware contestó {:#04x}", que, s)),
                Err(f) => {
                    eprintln!("megaraid: {}", f);
                    hecho.push(format!("{}: {}", que, f));
                }
            }
        }
        chip::avisos(&self.regs, self.modelo, false);
        if let Err(f) = chip::a_listo(&self.regs, self.modelo) {
            hecho.push(format!("el firmware no volvió a LISTO: {}", f));
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            hecho.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        self.ocupadas.iter_mut().for_each(|o| *o = None);
        self.quieta = true;
        hecho
    }

    fn rehacer(&mut self) -> Result<(), Fallo> {
        chip::avisos(&self.regs, self.modelo, false);
        self.iniciar()
    }
}

impl Drop for Mega {
    fn drop(&mut self) {
        // El firmware deja de escribir antes de que la memoria se suelte.
        if !self.ausente {
            self.aquietar();
        } else {
            let _ = self.aparato.bus_maestro(false);
        }
    }
}

impl Adaptador for Mega {
    fn dma(&self) -> Dma {
        self.datos_dma.clone()
    }

    fn fichas(&self) -> u16 {
        self.fichas
    }

    fn alcance(&self, _clase: Clase) -> Alcance {
        let bytes = self.max_tramos.saturating_sub(1).max(1).saturating_mul(4096).min(MAX_BYTES_ORDEN);
        Alcance { bytes, tramos: self.max_tramos, bytes_tramo: 1 << 20, por_unidad: 32 }
    }

    fn aviso(&self) -> Aviso {
        Aviso::from(self.vectores.modo())
    }

    fn enviar(&mut self, ficha: u16, p: &Peticion) -> Result<(), FalloOrden> {
        if p.cdb.len() > 16 {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes"));
        }
        if p.tramos.len() > self.max_tramos as usize {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} tramos en una orden", p.tramos.len())));
        }
        let n = usize::from(ficha);
        if n >= self.ocupadas.len() || self.ocupadas[n].is_some() {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la ficha {} no está libre", ficha)));
        }
        let smid = ficha + 1;
        self.sentidos.poner_cero(usize::from(smid) * BYTES_SENTIDO, BYTES_SENTIDO);
        self.ocupadas[n] = Some(Ocupada { largo: p.largo, faltan: 1, fallo: None, disco: None });
        let fin = if self.modelo.fusion() { self.enviar_fusion(smid, p) } else { self.enviar_mfi(smid, p) };
        if fin.is_err() {
            self.ocupadas[n] = None;
        }
        fin
    }

    fn recoger(&mut self, fines: &mut Vec<Fin>) {
        if !self.quieta {
            if !self.modelo.fusion() {
                chip::atendido(&self.regs, self.modelo);
            }
            self.vaciar_cola();
            ordenes::mirar_mapas(self);
            // Sin vector pendiente no hace nada.
            let _ = self.vectores.confirmar(0);
        }
        fines.append(&mut self.pendientes);
    }

    fn gestionar(&mut self, gestion: Gestion) -> Result<(), Fallo> {
        if !self.modelo.fusion() {
            let Gestion::AbortarOrden { ficha, .. } = gestion else {
                return Err(Fallo::no_soportado("reiniciar un disco en una controladora MFI"));
            };
            let smid = self.smid_extra();
            let mut t = [0u8; 64];
            let bus = self.huecos.bus_en(usize::from(ficha + 1) * HUECO);
            ordenes::trama_abortar(&mut t, u32::from(smid), u32::from(ficha + 1), bus);
            return match self.entregar_trama(smid, &t, PLAZO_GESTION_US)? {
                0 => Ok(()),
                s => Err(Fallo::nuevo(Causa::Rechazado, format!("abortar: el firmware contestó {:#04x}", s))),
            };
        }
        match gestion {
            Gestion::AbortarOrden { ficha, asa, lun } => self.tarea(0x01, asa, lun, ficha + 1),
            Gestion::ReiniciarUnidad { asa, lun } => self.tarea(0x05, asa, lun, 0),
            Gestion::ReiniciarDestino { asa } => self.tarea(0x03, asa, 0, 0),
        }
    }

    fn destinos(&mut self) -> Result<Vec<Destino>, Fallo> {
        ordenes::destinos(self)
    }

    fn cambiaron(&mut self) -> bool {
        ordenes::mirar_sucesos(self)
    }

    fn sano(&mut self) -> Result<(), Fallo> {
        let palabra = match chip::estado(&self.regs) {
            Ok(p) => p,
            Err(f) => {
                self.ausente = true;
                return Err(f);
            }
        };
        let bien = palabra & 0xf000_0000 != chip::FALLA && (chip::operando(palabra) || palabra & 0xf000_0000 == chip::LISTO);
        if bien { Ok(()) } else { Err(Fallo::protocolo(format!("el firmware dejó de operar ({:#010x})", palabra))) }
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let fin = self.rehacer();
        if fin.is_err() {
            let _ = self.aparato.bus_maestro(false);
            self.quieta = true;
        }
        fin
    }

    fn detener(&mut self) -> Vec<String> {
        self.aquietar()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.rehacer()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("controladora iniciada de nuevo")] })
    }

    fn describir(&self) -> String {
        let palabra = chip::estado(&self.regs).unwrap_or(0);
        let via = match &self.mapas.mapa {
            Some(m) => format!("vía rápida con mapa de {} volúmenes", m.cuantos()),
            None => String::from("todo por el firmware"),
        };
        format!(
            "MegaRAID {:?}: {} órdenes, {} tramos por orden, {}, estado {:#010x}, {}",
            self.modelo,
            self.fichas,
            self.max_tramos,
            via,
            palabra,
            self.vectores.nombre(),
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn anotar(&mut self, linea: String) {
        self.diario.anotar(linea);
    }

    fn ausente(&self) -> bool {
        self.ausente
    }
}
