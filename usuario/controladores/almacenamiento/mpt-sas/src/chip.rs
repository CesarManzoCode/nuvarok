//! La controladora MPI 2.x: registros, reinicios, inicio, colas y órdenes.
//!
//! Cada orden ocupa una trama de petición con un número (SMID) y se entrega con
//! un descriptor de 8 bytes. Las respuestas llegan a una cola de descriptores:
//! un éxito de entrada y salida, o la dirección de una trama de respuesta que
//! hay que devolver a la cola de tramas libres.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::eprintln;
use controlador::familias::almacenamiento::{Aviso, ClaseFallo, FalloOrden, Reanudacion, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, espera};
use lsi::memoria::{le16, le32, poner, poner16, poner32, poner64};
use lsi::mpi::{self, Final, Lista};
use lsi::{Adaptador, Alcance, Clase, Destino, Fin, Gestion, Peticion, timbre};

use crate::{SAS2, SAS3, firmware};

const RESPUESTAS_LIBRES: usize = 0x48;
const RESPUESTAS_PUESTAS: usize = 0x6c;
const PETICION_BAJA: usize = 0xc0;
const PETICION_ALTA: usize = 0xc4;

const DIAG_PERMITIDO: u32 = 0x0000_0080;
const DIAG_REINICIAR: u32 = 0x0000_0004;
const CLAVES_DIAG: [u32; 7] = [0x00, 0x0f, 0x04, 0x0b, 0x02, 0x07, 0x0d];

/// Tipos de descriptor de petición.
const PETICION_SCSI: u8 = 0x00;
pub const PETICION_PRIORITARIA: u8 = 0x06;
pub const PETICION_COMUN: u8 = 0x08;

/// Tipos de descriptor de respuesta.
const RESPUESTA_SCSI_BIEN: u8 = 0x00;
const RESPUESTA_CON_TRAMA: u8 = 0x01;
const RESPUESTA_RAPIDA_BIEN: u8 = 0x06;
const RESPUESTA_PCIE_BIEN: u8 = 0x08;
const RESPUESTA_VACIA: u8 = 0x0f;

const FUNCION_SCSI: u8 = 0x00;
const FUNCION_IOC_INIT: u8 = 0x02;
const FUNCION_IOC_FACTS: u8 = 0x03;
pub const FUNCION_SUCESOS: u8 = 0x07;

const CAPACIDAD_REPITE_SUCESOS: u32 = 0x2000;
pub const CAPACIDAD_RAID: u32 = 0x1000;

/// Donde empieza la lista de tramos de una orden SCSI, y donde acaba la parte
/// de la trama que se usa (dos elementos).
const LISTA_SCSI: usize = 0x60;
const FIN_LISTA_SCSI: usize = 0x80;
const CADENAS: usize = 4096;
const BYTES_SENTIDO: usize = 256;
const LARGO_SENTIDO: u8 = 252;
const BYTES_PAGINA: usize = 4096;
const MAX_FICHAS: u16 = 128;
/// Tramas de respuesta de más para los sucesos.
const DE_SUCESOS: usize = 32;
const MAX_BYTES_ORDEN: u32 = 4 << 20;
const MAX_BYTES_NVME: u32 = 128 << 10;

/// Lo que dijo de sí el firmware.
#[derive(Clone, Copy, Debug, Default)]
pub struct Datos {
    pub version_mpi: u16,
    pub producto: u16,
    pub firmware: u32,
    pub capacidades: u32,
    pub creditos: u16,
    pub trama: usize,
    pub trama_respuesta: usize,
    pub segmento: usize,
    pub profundidad: usize,
    pub cadenas: u8,
}

/// La memoria de las colas, dimensionada con lo que dijo el firmware.
struct Colas {
    peticiones: Coherente,
    cadenas: Coherente,
    sentidos: Coherente,
    respuestas: Coherente,
    puestas: Coherente,
    libres: Coherente,
    n_respuestas: usize,
    n_puestas: usize,
    n_libres: usize,
    siguiente_puesta: usize,
    siguiente_libre: usize,
}

pub struct Sas {
    aparato: Aparato,
    pub regs: Registros,
    vectores: Vectores,
    control: Dma,
    datos_dma: Dma,
    colas: Option<Colas>,
    pub pagina: Coherente,
    pub datos: Datos,
    generacion: u64,
    fichas: u16,
    /// Bytes y clase de la orden de cada ficha ocupada.
    largos: Vec<Option<u32>>,
    pendientes: Vec<Fin>,
    pub esperada: Option<u16>,
    pub respuesta: Option<Vec<u8>>,
    /// Sucesos que piden acuse.
    pub acuses: Vec<(u16, u32)>,
    pub cambio: bool,
    pub diario: Diario,
    _avisos: Avisos,
    ausente: bool,
    quieta: bool,
}

impl Sas {
    pub fn abrir(contexto: Contexto) -> Result<Sas, Fallo> {
        let Contexto { aparato, identidad, dato: generacion, avisos, diario, .. } = contexto;
        let aparato = aparato.pci()?;
        Capacidades::de(&aparato).despertar()?;
        let (_, regs) = Registros::primero(&aparato, 0x100)?;
        // Las colas van por debajo de 4 GiB (una sola parte alta); los datos no.
        let control = Dma::nuevo(&aparato, 32)?;
        let datos_dma = Dma::nuevo(&aparato, 64)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let pagina = control.coherente(BYTES_PAGINA)?;
        let mut s = Sas {
            aparato,
            regs,
            vectores,
            control,
            datos_dma,
            colas: None,
            pagina,
            datos: Datos::default(),
            generacion,
            fichas: 0,
            largos: Vec::new(),
            pendientes: Vec::new(),
            esperada: None,
            respuesta: None,
            acuses: Vec::new(),
            cambio: false,
            diario,
            _avisos: avisos,
            ausente: false,
            quieta: false,
        };
        s.diario.anotar(format!("MPI 2.x {:#06x}, interrupción {}", identidad.valores[1], s.vectores.nombre()));
        s.a_lista()?;
        s.preguntar()?;
        // Un firmware que no repite los sucesos ya perdidos hay que arrancarlo de cero.
        if s.datos.capacidades & CAPACIDAD_REPITE_SUCESOS == 0 {
            s.reinicio_de_diagnostico()?;
            s.preguntar()?;
        }
        s.iniciar()?;
        Ok(s)
    }

    fn a_lista(&mut self) -> Result<(), Fallo> {
        let t = timbre::leer(&self.regs)?;
        if t & timbre::DUENO_MASCARA == timbre::DUENO_OTRO_PCI {
            return Err(Fallo::protocolo(format!("otro equipo del bus es el dueño de la controladora ({:#010x})", t)));
        }
        if t & timbre::EN_USO == 0 {
            match t & timbre::ESTADO_MASCARA {
                timbre::ESTADO_LISTA => return Ok(()),
                timbre::ESTADO_OPERANDO => match timbre::reiniciar_mensajes(&self.regs) {
                    Ok(()) => return Ok(()),
                    Err(f) => self.diario.avisar(format!("{}", f)),
                },
                timbre::ESTADO_FALLA => self.diario.avisar(format!("firmware en falla, código {:#06x}", t & timbre::CODIGO_FALLA)),
                // Puede estar arrancando.
                _ => {
                    if timbre::esperar_lista(&self.regs, 60_000_000).is_ok() {
                        return Ok(());
                    }
                }
            }
        }
        self.reinicio_de_diagnostico()
    }

    fn reinicio_de_diagnostico(&mut self) -> Result<(), Fallo> {
        self.regs.escribir32(timbre::AVISO_ESTADO, 0);
        let mut abierto = false;
        for _ in 0..20 {
            for clave in CLAVES_DIAG {
                self.regs.escribir32(timbre::SECUENCIA, clave);
            }
            espera::pausa_ms(100);
            if self.regs.leer32(timbre::DIAGNOSTICO) & DIAG_PERMITIDO != 0 {
                abierto = true;
                break;
            }
        }
        if !abierto {
            return Err(Fallo::protocolo("el registro de diagnóstico no se abre"));
        }
        let diag = self.regs.leer32(timbre::DIAGNOSTICO);
        self.regs.escribir32(timbre::DIAGNOSTICO, diag | DIAG_REINICIAR);
        // Mientras arranca, el chip no contesta lecturas.
        espera::pausa_ms(256);
        espera::exigir("que el reinicio de diagnóstico termine", 300_000_000, || {
            let d = self.regs.leer32(timbre::DIAGNOSTICO);
            d != u32::MAX && d & DIAG_REINICIAR == 0
        })?;
        let fin = timbre::esperar_lista(&self.regs, 300_000_000);
        self.regs.escribir32(timbre::SECUENCIA, 0);
        fin
    }

    fn preguntar(&mut self) -> Result<(), Fallo> {
        let mut p = [0u8; 12];
        p[3] = FUNCION_IOC_FACTS;
        let mut r = [0u8; 0x44];
        timbre::saludar(&self.regs, "IOC FACTS", &p, &mut r)?;
        comprobar("IOC FACTS", &r)?;
        let version_mpi = le16(&r, 0x00);
        let trama = usize::from(le16(&r, 0x24)) * 4;
        // En MPI 2.5 los segmentos de cadena miden lo que diga el firmware.
        let segmento = if version_mpi >= 0x0205 && le16(&r, 0x26) != 0 {
            (usize::from(le16(&r, 0x26)) * 16).min(1024)
        } else {
            trama.min(1024)
        };
        let d = Datos {
            version_mpi,
            producto: le16(&r, 0x1a),
            firmware: le32(&r, 0x20),
            capacidades: le32(&r, 0x1c),
            creditos: le16(&r, 0x18),
            trama,
            trama_respuesta: usize::from(r[0x36]) * 4,
            segmento: segmento / 16 * 16,
            profundidad: usize::from(le16(&r, 0x34)),
            cadenas: r[0x14],
        };
        if d.trama < FIN_LISTA_SCSI || d.trama > 1024 || d.trama_respuesta < 0x24 || d.creditos < 8 || d.segmento < 64 {
            return Err(Fallo::protocolo(format!(
                "IOC FACTS da tramas de {} y {} bytes, segmentos de {} y {} créditos",
                d.trama, d.trama_respuesta, d.segmento, d.creditos
            )));
        }
        self.datos = d;
        Ok(())
    }

    /// Desde LISTA: colas, IOC INIT, sucesos y puerto.
    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        let d = self.datos;
        // SMID 0 no se usa; tras las fichas van el administrativo, el de tareas
        // y el de los acuses.
        let fichas = (d.creditos - 4).min(MAX_FICHAS);
        let smids = usize::from(fichas) + 4;
        let n_respuestas = usize::from(fichas) + 3 + DE_SUCESOS;
        let n_libres = (n_respuestas + 1).next_multiple_of(16);
        let n_puestas = n_libres.min(d.profundidad.max(16) / 16 * 16);
        let n_respuestas = n_respuestas.min(n_puestas.saturating_sub(1));
        // La memoria de la vez anterior se suelta antes de pedir otra.
        self.colas = None;
        let colas = Colas {
            peticiones: self.control.coherente(smids * d.trama)?,
            cadenas: self.control.coherente(usize::from(fichas) * CADENAS)?,
            sentidos: self.control.coherente(smids * BYTES_SENTIDO)?,
            respuestas: self.control.coherente(n_respuestas * d.trama_respuesta)?,
            puestas: self.control.coherente(n_puestas * 8)?,
            libres: self.control.coherente(n_libres * 4)?,
            n_respuestas,
            n_puestas,
            n_libres,
            siguiente_puesta: 0,
            siguiente_libre: n_respuestas,
        };
        for i in 0..n_puestas {
            colas.puestas.escribir(i * 8, u64::MAX);
        }
        for i in 0..n_respuestas {
            colas.libres.escribir(i * 4, colas.respuestas.bus_en(i * d.trama_respuesta) as u32);
        }
        let mut p = [0u8; 0x48];
        p[0] = 0x04; // controlador del equipo
        p[3] = FUNCION_IOC_INIT;
        poner16(&mut p, 0x0c, 0x0200);
        poner16(&mut p, 0x0e, 0x3400);
        p[0x16] = 12; // páginas de 4 KiB
        p[0x17] = u8::from(!self.vectores.es_linea());
        poner16(&mut p, 0x1a, (d.trama / 4) as u16);
        poner16(&mut p, 0x1c, n_puestas as u16);
        poner16(&mut p, 0x1e, n_libres as u16);
        poner32(&mut p, 0x20, (colas.sentidos.bus() >> 32) as u32);
        poner32(&mut p, 0x24, (colas.respuestas.bus() >> 32) as u32);
        poner64(&mut p, 0x28, colas.peticiones.bus());
        poner64(&mut p, 0x30, colas.puestas.bus());
        poner64(&mut p, 0x38, colas.libres.bus());
        // La hora, en milisegundos desde 1970, para los registros del firmware.
        poner64(&mut p, 0x40, biblioteca::tiempo::pared().max(0) as u64 / 1_000_000);
        let mut r = [0u8; 0x14];
        controlador::pci::dma::publicar();
        timbre::saludar(&self.regs, "IOC INIT", &p, &mut r)?;
        comprobar("IOC INIT", &r)?;
        self.colas = Some(colas);
        self.regs.escribir32(RESPUESTAS_LIBRES, n_respuestas as u32);
        self.regs.escribir32(RESPUESTAS_PUESTAS, 0);
        self.fichas = fichas;
        self.largos = (0..fichas).map(|_| None).collect();
        self.pendientes.clear();
        self.acuses.clear();
        self.quieta = false;
        timbre::avisos(&self.regs, true);
        firmware::pedir_sucesos(self)?;
        firmware::encender_puerto(self)
    }

    pub fn smid_admin(&self) -> u16 {
        self.fichas + 1
    }

    pub fn smid_tarea(&self) -> u16 {
        self.fichas + 2
    }

    pub fn smid_acuse(&self) -> u16 {
        self.fichas + 3
    }

    /// Entrega la trama `smid` con el descriptor pedido.
    pub fn entregar(&mut self, smid: u16, pedido: &[u8], tipo: u8, asa: u16) -> Result<(), Fallo> {
        let trama = self.datos.trama;
        let Some(c) = &self.colas else { return Err(Fallo::protocolo("la controladora no tiene colas")) };
        if pedido.len() > trama {
            return Err(Fallo::nuevo(Causa::Argumento, "una orden que no cabe en la trama"));
        }
        let desde = usize::from(smid) * trama;
        c.peticiones.poner_cero(desde, trama);
        c.peticiones.copiar_a(desde, pedido);
        controlador::pci::dma::publicar();
        let [a, b] = smid.to_le_bytes();
        self.regs.escribir32(PETICION_BAJA, u32::from_le_bytes([tipo, 0, a, b]));
        self.regs.escribir32(PETICION_ALTA, u32::from(asa) << 16);
        Ok(())
    }

    /// Entrega una orden de administración y espera su respuesta.
    pub fn administrar(&mut self, pedido: &[u8], smid: u16, tipo: u8, plazo_us: u64) -> Result<Vec<u8>, Fallo> {
        self.esperada = Some(smid);
        self.respuesta = None;
        self.entregar(smid, pedido, tipo, 0)?;
        let llego = espera::hasta(plazo_us, || {
            self.vaciar_cola();
            self.respuesta.is_some()
        });
        self.esperada = None;
        match self.respuesta.take() {
            Some(r) if llego => Ok(r),
            _ => Err(Fallo::plazo(&format!("la orden de función {:#04x}", pedido.get(3).copied().unwrap_or(0)))),
        }
    }

    pub fn vaciar_cola(&mut self) {
        let mut procesadas = 0;
        let cota = self.colas.as_ref().map_or(0, |c| c.n_puestas);
        while procesadas < cota {
            let Some(c) = &mut self.colas else { return };
            let d = c.siguiente_puesta * 8;
            controlador::pci::dma::recoger();
            let bajo = c.puestas.leer32(d);
            let alto = c.puestas.leer32(d + 4);
            let tipo = bajo as u8 & 0x0f;
            if tipo == RESPUESTA_VACIA || alto == u32::MAX {
                break;
            }
            let smid = (bajo >> 16) as u16;
            let mut trama = Vec::new();
            if tipo == RESPUESTA_CON_TRAMA {
                let largo = self.datos.trama_respuesta;
                let desplazamiento = alto.wrapping_sub(c.respuestas.bus() as u32) as usize;
                if desplazamiento % largo == 0 && desplazamiento / largo < c.n_respuestas {
                    trama = alloc::vec![0u8; largo];
                    c.respuestas.copiar_de(desplazamiento, &mut trama);
                    c.libres.escribir(c.siguiente_libre * 4, alto);
                    c.siguiente_libre = (c.siguiente_libre + 1) % c.n_libres;
                    controlador::pci::dma::publicar();
                    self.regs.escribir32(RESPUESTAS_LIBRES, c.siguiente_libre as u32);
                } else {
                    self.diario.avisar(format!("la cola trajo la trama {:#010x}, que no es nuestra", alto));
                }
            }
            c.puestas.escribir(d, u64::MAX);
            c.siguiente_puesta = (c.siguiente_puesta + 1) % c.n_puestas;
            procesadas += 1;
            match tipo {
                RESPUESTA_SCSI_BIEN | RESPUESTA_RAPIDA_BIEN | RESPUESTA_PCIE_BIEN => self.bien(smid),
                RESPUESTA_CON_TRAMA if !trama.is_empty() => self.con_trama(smid, trama),
                _ => {}
            }
        }
        if procesadas > 0
            && let Some(c) = &self.colas
        {
            self.regs.escribir32(RESPUESTAS_PUESTAS, c.siguiente_puesta as u32);
        }
        self.acusar();
    }

    fn acusar(&mut self) {
        // Uno por vuelta: comparten trama.
        if let Some((suceso, contexto)) = self.acuses.pop() {
            let smid = self.smid_acuse();
            if let Err(f) = self.entregar(smid, &firmware::acuse(suceso, contexto), PETICION_COMUN, 0) {
                self.diario.avisar(format!("{}", f));
            }
        }
    }

    fn ficha_de(&mut self, smid: u16) -> Option<(u16, u32)> {
        let ficha = smid.checked_sub(1)?;
        let largo = self.largos.get_mut(usize::from(ficha))?.take()?;
        Some((ficha, largo))
    }

    fn bien(&mut self, smid: u16) {
        if self.esperada == Some(smid) {
            self.respuesta = Some(Vec::new());
            return;
        }
        if let Some((ficha, _)) = self.ficha_de(smid) {
            let resultado = Ok(lsi::Resultado { estado: 0, sentido: Vec::new(), resto: 0 });
            self.pendientes.push(Fin { ficha, resultado });
        }
    }

    fn con_trama(&mut self, smid: u16, t: Vec<u8>) {
        let funcion = t.get(3).copied().unwrap_or(0);
        if funcion == FUNCION_SUCESOS && t.len() >= 0x1c {
            firmware::suceso(self, &t);
        }
        if self.esperada == Some(smid) {
            self.respuesta = Some(t);
            return;
        }
        if funcion != FUNCION_SCSI || t.len() < 0x24 {
            return;
        }
        let Some((ficha, largo)) = self.ficha_de(smid) else { return };
        let mut sentido = [0u8; LARGO_SENTIDO as usize];
        let n = (le32(&t, 0x18) as usize).min(sentido.len());
        if let Some(c) = &self.colas {
            c.sentidos.copiar_de(usize::from(smid) * BYTES_SENTIDO, &mut sentido[..n]);
        }
        let resultado = mpi::resultado(
            largo,
            &Final {
                ioc: le16(&t, 0x0e),
                registro: le32(&t, 0x10),
                estado: t[0x0c],
                situacion: t[0x0d],
                transferidos: le32(&t, 0x14),
                sentido: &sentido[..n],
            },
        );
        self.pendientes.push(Fin { ficha, resultado });
    }

    fn aquietar(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        if self.quieta {
            return hecho;
        }
        timbre::avisos(&self.regs, false);
        match timbre::reiniciar_mensajes(&self.regs) {
            Ok(()) => hecho.push(String::from("unidad de mensajes reiniciada: sin órdenes ni DMA")),
            Err(f) => {
                let texto = format!("no se pudo reiniciar la unidad de mensajes: {}", f);
                eprintln!("mpt-sas: {}", texto);
                hecho.push(texto);
            }
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            hecho.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        self.largos.iter_mut().for_each(|l| *l = None);
        self.quieta = true;
        hecho
    }

    fn rehacer(&mut self) -> Result<(), Fallo> {
        timbre::avisos(&self.regs, false);
        self.largos.iter_mut().for_each(|l| *l = None);
        self.pendientes.clear();
        self.a_lista()?;
        self.preguntar()?;
        self.iniciar()
    }
}

/// El IOCStatus de una respuesta de administración.
fn comprobar(que: &str, r: &[u8]) -> Result<(), Fallo> {
    let ioc = le16(r, 0x0e) & 0x7fff;
    if ioc != mpi::IOC_BIEN {
        return Err(Fallo::protocolo(format!("{}: IOCStatus {:#06x}, LogInfo {:#010x}", que, ioc, le32(r, 0x10))));
    }
    Ok(())
}

impl Drop for Sas {
    fn drop(&mut self) {
        // El firmware deja de escribir antes de que la memoria se suelte.
        if !self.ausente {
            self.aquietar();
        } else {
            let _ = self.aparato.bus_maestro(false);
        }
    }
}

impl Adaptador for Sas {
    fn dma(&self) -> Dma {
        self.datos_dma.clone()
    }

    fn fichas(&self) -> u16 {
        self.fichas
    }

    fn alcance(&self, clase: Clase) -> Alcance {
        let d = &self.datos;
        let elemento = if self.generacion == SAS2 { mpi::elemento_mpi() } else { mpi::elemento_ieee() };
        let segmentos = (CADENAS / d.segmento.max(1)).min(usize::from(d.cadenas.max(1)));
        let tramos = mpi::caben(FIN_LISTA_SCSI - LISTA_SCSI, d.segmento, segmentos, elemento) as u32;
        let tope = if clase == Clase::Nvme { MAX_BYTES_NVME } else { MAX_BYTES_ORDEN };
        let bytes = tramos.saturating_sub(1).max(1).saturating_mul(4096).min(tope);
        Alcance { bytes, tramos, bytes_tramo: mpi::MPI_BYTES_ELEMENTO, por_unidad: 32 }
    }

    fn aviso(&self) -> Aviso {
        Aviso::from(self.vectores.modo())
    }

    fn enviar(&mut self, ficha: u16, p: &Peticion) -> Result<(), FalloOrden> {
        if p.cdb.len() > 32 {
            return Err(FalloOrden::no_soportado("un CDB de más de 32 bytes"));
        }
        let n = usize::from(ficha);
        if n >= self.largos.len() || self.largos[n].is_some() {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la ficha {} no está libre", ficha)));
        }
        let smid = ficha + 1;
        let Some(c) = &self.colas else {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, String::from("la controladora no tiene colas")));
        };
        let asa = p.asa as u16;
        let mut t = [0u8; FIN_LISTA_SCSI];
        poner16(&mut t, 0x00, asa);
        t[3] = FUNCION_SCSI;
        poner32(&mut t, 0x0c, c.sentidos.bus_en(usize::from(smid) * BYTES_SENTIDO) as u32);
        t[0x12] = LARGO_SENTIDO;
        t[0x14] = (LISTA_SCSI / 4) as u8;
        poner32(&mut t, 0x1c, p.largo);
        // Un CDB de más de 16 bytes dice cuántas palabras de más trae.
        let de_mas = if p.cdb.len() > 16 { (p.cdb.len() - 16).div_ceil(4) as u32 } else { 0 };
        poner16(&mut t, 0x24, p.cdb.len() as u16);
        poner(&mut t, 0x34, &p.lun.to_be_bytes());
        let direccion = match p.sentido {
            Sentido::Ninguno => 0,
            Sentido::DelAparato => 0x0200_0000,
            Sentido::AlAparato => 0x0100_0000,
        };
        poner32(&mut t, 0x3c, direccion | de_mas << 26);
        poner(&mut t, 0x40, p.cdb);
        let desde = n * CADENAS;
        let mut cadenas = alloc::vec![0u8; CADENAS / self.datos.segmento.max(1) * self.datos.segmento];
        let cadenas_bus = c.cadenas.bus_en(desde);
        let tramos = lsi::memoria::partir(p.tramos, mpi::MPI_BYTES_ELEMENTO as usize, usize::MAX)?;
        let mut lista = Lista { trama: &mut t, desde: LISTA_SCSI, cadenas: &mut cadenas, cadenas_bus, segmento: self.datos.segmento };
        let cadena = if self.generacion == SAS2 { lista.mpi(&tramos, p.sentido == Sentido::AlAparato)? } else { lista.ieee(&tramos)? };
        t[2] = cadena;
        c.cadenas.copiar_a(desde, &cadenas);
        self.largos[n] = Some(p.largo);
        self.entregar(smid, &t, PETICION_SCSI, asa).map_err(|f| {
            self.largos[n] = None;
            FalloOrden::nuevo(ClaseFallo::Aparato, format!("{}", f))
        })
    }

    fn recoger(&mut self, fines: &mut Vec<Fin>) {
        if !self.quieta {
            self.vaciar_cola();
            // Sin vector pendiente no hace nada.
            let _ = self.vectores.confirmar(0);
        }
        fines.append(&mut self.pendientes);
    }

    fn gestionar(&mut self, gestion: Gestion) -> Result<(), Fallo> {
        firmware::tarea(self, gestion)
    }

    fn destinos(&mut self) -> Result<Vec<Destino>, Fallo> {
        firmware::destinos(self)
    }

    fn olvidar(&mut self, asa: u32) {
        firmware::quitar(self, asa as u16);
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn sano(&mut self) -> Result<(), Fallo> {
        let t = self.regs.leer32(timbre::TIMBRE);
        if t == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("la controladora"));
        }
        if t & timbre::ESTADO_MASCARA == timbre::ESTADO_OPERANDO {
            return Ok(());
        }
        Err(Fallo::protocolo(format!(
            "el firmware dejó de operar: timbre {:#010x}, código de falla {:#06x}",
            t,
            t & timbre::CODIGO_FALLA
        )))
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
        let d = &self.datos;
        let generacion = match self.generacion {
            SAS2 => "SAS 2 (MPI 2.0)",
            SAS3 => "SAS 3 (MPI 2.5)",
            _ => "SAS 3.5 (MPI 2.6)",
        };
        format!(
            "{}: producto {:#06x}, firmware {}.{:02}.{:02}.{:02}, MPI {}.{:02}, {} órdenes, tramas de {} bytes, {}",
            generacion,
            d.producto,
            d.firmware >> 24,
            (d.firmware >> 16) & 0xff,
            (d.firmware >> 8) & 0xff,
            d.firmware & 0xff,
            d.version_mpi >> 8,
            d.version_mpi & 0xff,
            self.fichas,
            d.trama,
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
