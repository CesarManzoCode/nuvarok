//! El adaptador: arranque, envío de órdenes, lo que vuelve, abortar, recuperar,
//! reiniciar, dormir y apagar.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, RegistrosAta, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Tramo, Vectores, dma};
use controlador::{Avisos, Con, Fallo};
use hba::util::{be32, le32, pon_bytes, pon32, sentido_fijo, u8_en};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::Resultado;

use crate::mpi::{CARGA, Mensaje, Mpi};
use crate::registros::{Tarjeta, io, orden, phy, suceso, vuelve};
use crate::sas::{Disp, Unidad};
use crate::sat;
use crate::reinicio;

/// Etiquetas de lo que no es una orden del servicio; las de este van de 0 a
/// `ranuras - 1`.
pub const INTERNA: u32 = 0x200;
pub const AVISO: u32 = 0x201;
const ABORTO: u32 = 0x202;

const MAXIMO_RANURAS: u32 = 256;
pub const MAXIMO_TRAMOS: usize = 64;
const BYTES_PRD: usize = MAXIMO_TRAMOS * 16;
/// Lugares de la memoria propia: pedido y respuesta SMP, y datos.
pub const PROPIO_SMP: usize = 0;
pub const PROPIO_SMP_VUELTA: usize = 0x800;
pub const PROPIO_DATOS: usize = 0x1000;
const BYTES_PROPIO: usize = 0x2000;

/// Mensaje de una orden de datos (vale para las dos generaciones).
pub type Orden60 = [u8; 60];

#[derive(Clone, Copy, Default)]
pub struct Phy {
    pub arriba: bool,
    /// Cayó desde la última exploración: lo que había puede ser otra cosa.
    pub cayo: bool,
    pub sata: bool,
    pub puerto: u8,
    /// Como la dice el suceso: 1, 2, 4, 8 para 1,5 a 12 Gb/s.
    pub velocidad: u8,
    /// Tipo SAS de lo conectado.
    pub tipo: u8,
    pub direccion: u64,
}

#[derive(Default)]
struct Ranura {
    dentro: bool,
    lanzada: bool,
    sas: u64,
    sata: bool,
    codigo: u32,
    mensaje: Option<Box<Orden60>>,
    ncq: bool,
    etiqueta: Option<u8>,
    exclusiva: bool,
    /// Pidió de vuelta los registros ATA.
    registros: bool,
    /// Si vuelve abortada, se repite en vez de darse por cancelada.
    repetir: bool,
    /// Lo que se contesta cuando el firmware la devuelva.
    veredicto: Option<Final>,
}

pub struct Pm80xx {
    aparato: Aparato,
    dma: Dma,
    vectores: Vectores,
    pub mpi: Mpi,
    pub propio: Coherente,
    prd: Coherente,
    recortes: Coherente,
    pub direccion: u64,
    direccion_leida: bool,
    pub phys: [Phy; 16],
    pub aparatos: BTreeMap<u64, Disp>,
    /// Clave de cada unidad que se presenta.
    pub unidades: BTreeMap<u64, Unidad>,
    pub claves: BTreeMap<(u64, u64), u64>,
    ranuras: Vec<Ranura>,
    diferidas: VecDeque<u16>,
    sueltos: Vec<Hecho>,
    respuesta: Option<(u32, Mensaje)>,
    por_recuperar: Vec<u64>,
    cambiaron: bool,
    pub ultimo_suceso: u64,
    roto: Option<String>,
    apagado: bool,
    ausente: bool,
    firmware: u32,
    desconocidos: u64,
}

pub fn msj_datos(m: &mut Orden60, tag: u32, aparato: u32, largo: u32) {
    pon32(m, 0, tag);
    pon32(m, 4, aparato);
    pon32(m, 8, largo);
}

/// Un mensaje SSP: orden SCSI para una unidad.
pub fn msj_ssp(tag: u32, aparato: u32, largo: u32, sentido: Sentido, lun: &[u8; 8], cdb: &[u8]) -> Orden60 {
    let mut m = [0u8; 60];
    msj_datos(&mut m, tag, aparato, largo);
    pon32(&mut m, 12, direccion_de(sentido) << 8);
    pon_bytes(&mut m, 16, lun);
    pon_bytes(&mut m, 28, cdb.get(..cdb.len().min(16)).unwrap_or(&[]));
    m
}

/// Un mensaje SATA: una FIS de dispositivo.
pub fn msj_sata(tag: u32, aparato: u32, largo: u32, sentido: Sentido, modo: sat::Modo, registros: bool, fis: &[u8; 20]) -> Orden60 {
    let mut m = [0u8; 60];
    msj_datos(&mut m, tag, aparato, largo);
    pon32(&mut m, 12, u32::from(registros) << 24 | modo.atap() << 10 | direccion_de(sentido) << 8);
    pon_bytes(&mut m, 16, fis);
    m
}

fn direccion_de(s: Sentido) -> u32 {
    match s {
        Sentido::Ninguno => 0,
        Sentido::DelAparato => 1,
        Sentido::AlAparato => 2,
    }
}

/// La dirección y el largo de un solo tramo.
pub fn poner_tramo(m: &mut Orden60, bus: u64, largo: u32) {
    pon32(m, 44, bus as u32);
    pon32(m, 48, (bus >> 32) as u32);
    pon32(m, 52, largo);
    pon32(m, 56, 0);
}

fn revisar_medio(estado: u8, clave: sat::Clave) -> Resultado {
    Resultado { estado, sentido: sentido_fijo(clave.0, clave.1, clave.2), resto: 0 }
}

fn bien() -> Final {
    Final::Scsi(Resultado { estado: scsi::estado::BIEN, sentido: Vec::new(), resto: 0 })
}

fn fallo(clase: ClaseFallo, texto: String) -> Final {
    Final::Fallo(FalloOrden::nuevo(clase, texto))
}

impl Pm80xx {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, tarjeta: Tarjeta, diario: &mut Diario) -> Result<Pm80xx, Fallo> {
        let dma = Dma::nuevo(&aparato, 44)?;
        let mpi = Mpi::nuevo(&aparato, &dma, tarjeta)?;
        let propio = dma.coherente(BYTES_PROPIO)?;
        let prd = dma.coherente(MAXIMO_RANURAS as usize * BYTES_PRD)?;
        let recortes = dma.coherente(MAXIMO_RANURAS as usize * 512)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        let mut a = Pm80xx {
            aparato,
            dma,
            vectores,
            mpi,
            propio,
            prd,
            recortes,
            // La que usa el firmware de fábrica cuando no hay otra.
            direccion: 0x5001_0c60_0047_f9d0,
            direccion_leida: false,
            phys: [Phy::default(); 16],
            aparatos: BTreeMap::new(),
            unidades: BTreeMap::new(),
            claves: BTreeMap::new(),
            ranuras: Vec::new(),
            diferidas: VecDeque::new(),
            sueltos: Vec::new(),
            respuesta: None,
            por_recuperar: Vec::new(),
            cambiaron: false,
            ultimo_suceso: 0,
            roto: None,
            apagado: false,
            ausente: false,
            firmware: 0,
            desconocidos: 0,
        };
        reinicio::esperar(&a.mpi)?;
        reinicio::suave(&mut a.mpi, false)?;
        a.arrancar(diario)?;
        Ok(a)
    }

    /// Arma las colas y arranca los phys.
    fn arrancar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        reinicio::esperar(&self.mpi)?;
        let tabla = self.mpi.armar()?;
        self.firmware = tabla.firmware;
        let n = tabla.maximo_ordenes.saturating_sub(8).clamp(2, MAXIMO_RANURAS);
        self.ranuras.clear();
        self.ranuras.resize_with(n as usize, Ranura::default);
        self.roto = None;
        self.mpi.interrupciones(true, self.vectores.es_linea());
        if !self.direccion_leida {
            match self.leer_direccion() {
                Ok(()) => self.direccion_leida = true,
                Err(f) => diario.avisar(format!("no se pudo leer la dirección SAS de la tarjeta ({}); se usa {:016x}", f, self.direccion)),
            }
        }
        self.arrancar_phys()?;
        Ok(())
    }

    /// Recoge todo lo que haya en la cola de salida.
    pub fn drenar(&mut self) {
        while let Some((codigo, m)) = self.mpi.sacar() {
            self.despachar(codigo, m);
        }
    }

    fn despachar(&mut self, codigo: u32, m: Mensaje) {
        let tag = le32(&m, 0);
        let suceso_propio = if self.mpi.tarjeta.spc { vuelve::SUCESO_SPC } else { vuelve::SUCESO_SPCV };
        match codigo {
            c if c == suceso_propio => self.suceso(&m),
            vuelve::SSP | vuelve::SATA | vuelve::SMP | vuelve::SSP_ABORTADA | vuelve::SATA_ABORTADA | vuelve::SMP_ABORTADA | vuelve::NVMD | vuelve::REGISTRADO_SPC | vuelve::REGISTRADO_SPCV => {
                if tag == INTERNA {
                    self.respuesta = Some((codigo, m));
                } else if codigo == vuelve::SSP {
                    self.fin_ssp(tag, le32(&m, 4), le32(&m, 8), &m);
                } else if codigo == vuelve::SATA {
                    self.fin_sata(tag, le32(&m, 4), le32(&m, 8), &m);
                }
            }
            vuelve::SUCESO_SATA => {
                let (evento, aparato) = (le32(&m, 4), le32(&m, 12));
                if evento == io::NCQ_ABORTADAS {
                    // No dice qué orden falló: se averigua en la recuperación.
                    let sas = self.aparatos.iter().find(|(_, d)| d.id == aparato).map(|(&s, _)| s);
                    if let Some(sas) = sas
                        && !self.por_recuperar.contains(&sas)
                    {
                        self.por_recuperar.push(sas);
                    }
                } else if tag == INTERNA {
                    self.respuesta = Some((codigo, m));
                } else {
                    self.fin_sata(tag, evento, 0, &m);
                }
            }
            vuelve::SUCESO_SSP => {
                if tag == INTERNA {
                    self.respuesta = Some((codigo, m));
                } else {
                    self.fin_ssp(tag, le32(&m, 4), 0, &m);
                }
            }
            vuelve::CONTROL_PHY | vuelve::BORRADO | vuelve::APARATO_LLEGA | vuelve::PHY_ARRANCADO | vuelve::PHY_PARADO => {}
            _ => self.desconocidos = self.desconocidos.saturating_add(1),
        }
    }

    fn suceso(&mut self, m: &Mensaje) {
        let (w0, w2) = (le32(m, 0), le32(m, 8));
        let evento = w0 >> 8 & 0xffff;
        let (puerto, n) = if self.mpi.tarjeta.spc { (w0 & 0x0f, w0 >> 4 & 0x0f) } else { (w0 & 0xff, w2 >> 16 & 0xff) };
        let estado_puerto = w2 & 0x0f;
        let n = n as usize;
        if n >= usize::from(self.mpi.tarjeta.phys) {
            return;
        }
        self.ultimo_suceso = monotonico();
        let directa = self.direccion.wrapping_add(n as u64);
        match evento {
            suceso::SAS_ARRIBA => {
                // La trama IDENTIFY de lo conectado empieza en el byte 12.
                let mut d = [0u8; 8];
                for (i, b) in d.iter_mut().enumerate() {
                    *b = u8_en(m, 24 + i);
                }
                if let Some(p) = self.phys.get_mut(n) {
                    *p = Phy {
                        arriba: true,
                        cayo: p.cayo,
                        sata: false,
                        puerto: puerto as u8,
                        velocidad: (w0 >> 28) as u8,
                        tipo: u8_en(m, 12) >> 4 & 0x7,
                        direccion: u64::from_be_bytes(d),
                    };
                }
                self.control_phy(n as u32, phy::AVISAR_GIRO);
                self.cambiaron = true;
            }
            suceso::SATA_ARRIBA => {
                if let Some(p) = self.phys.get_mut(n) {
                    *p = Phy { arriba: true, cayo: p.cayo, sata: true, puerto: puerto as u8, velocidad: (w0 >> 28) as u8, tipo: 1, direccion: directa };
                }
                self.cambiaron = true;
            }
            suceso::SATA_ESPERA_GIRO => self.control_phy(n as u32, phy::AVISAR_GIRO),
            // Con el puerto reiniciándose vuelve solo.
            suceso::PHY_ABAJO if estado_puerto == 0x04 => {}
            suceso::PHY_ABAJO | suceso::PUERTO_INVALIDO => {
                let sata = self.phys.get(n).is_some_and(|p| p.sata);
                if let Some(p) = self.phys.get_mut(n) {
                    p.arriba = false;
                    p.cayo = true;
                }
                if evento == suceso::PHY_ABAJO && sata && matches!(estado_puerto, suceso::PUERTO_EN_PERDIDA | suceso::PUERTO_SIN_VALIDEZ) {
                    self.atendido(suceso::PHY_ABAJO, puerto, n as u32, 0);
                }
                self.cambiaron = true;
            }
            suceso::CAMBIO_DIFUNDIDO => {
                self.atendido(suceso::CAMBIO_DIFUNDIDO, puerto, n as u32, 1);
                self.cambiaron = true;
            }
            _ => {}
        }
    }

    pub fn control_phy(&mut self, n: u32, operacion: u32) {
        let mut m = [0u8; 8];
        pon32(&mut m, 0, AVISO);
        pon32(&mut m, 4, operacion << 8 | n);
        // Si la cola no lo admite, la próxima exploración lo verá.
        let _ = self.mpi.meter(orden::CONTROL_PHY, &m);
    }

    fn atendido(&mut self, evento: u32, puerto: u32, n: u32, p0: u32) {
        let mut m = [0u8; 16];
        pon32(&mut m, 0, AVISO);
        let lugar = if self.mpi.tarjeta.spc { (n & 0x0f) << 4 | (puerto & 0x0f) } else { n << 24 | (puerto & 0xff) };
        pon32(&mut m, 4, evento << 8 | lugar);
        pon32(&mut m, 8, p0);
        let codigo = self.mpi.codigo_atendido();
        let _ = self.mpi.meter(codigo, &m);
    }

    /// Manda algo propio con la etiqueta `INTERNA` y espera su respuesta.
    pub fn interno(&mut self, codigo: u32, mensaje: &[u8], plazo_ms: u64, que: &str) -> Result<(u32, Mensaje), Fallo> {
        self.respuesta = None;
        dma::publicar();
        self.mpi.meter(codigo, mensaje).map_err(|f| Fallo::protocolo(format!("{}: {}", que, f)))?;
        if !self.esperar_respuesta(plazo_ms) {
            return Err(Fallo::protocolo(format!("{}: el controlador no contestó en {} ms", que, plazo_ms)));
        }
        dma::recoger();
        self.respuesta.take().ok_or_else(|| Fallo::protocolo(format!("{}: sin respuesta", que)))
    }

    fn esperar_respuesta(&mut self, plazo_ms: u64) -> bool {
        espera::hasta(plazo_ms.saturating_mul(1000), || {
            self.drenar();
            self.respuesta.is_some() || self.mpi.ausente()
        }) && self.respuesta.is_some()
    }

    /// Una orden de datos propia (identificar, listar LUN): si no vuelve, se
    /// aborta; si tampoco, el controlador queda para reiniciar.
    pub fn es_interna(&mut self, codigo: u32, abortar: u32, aparato: u32, mensaje: &Orden60, que: &str) -> Result<(u32, Mensaje), Fallo> {
        let r = self.interno(codigo, mensaje, 10_000, que);
        if r.is_err() {
            let mut m = [0u8; 16];
            pon32(&mut m, 0, ABORTO);
            pon32(&mut m, 4, aparato);
            pon32(&mut m, 8, INTERNA);
            self.respuesta = None;
            if self.mpi.meter(abortar, &m).is_err() || !self.esperar_respuesta(2_000) {
                self.roto = Some(format!("{}: no terminó ni se dejó abortar", que));
            }
        }
        r
    }

    pub fn tiene_dentro(&self, sas: u64) -> bool {
        self.ranuras.iter().any(|r| r.lanzada && r.sas == sas)
    }

    /// Aborta todo lo que un aparato tiene dentro; lo del servicio se repite.
    pub fn abortar_todo(&mut self, sas: u64) -> Result<(), Fallo> {
        let Some(d) = self.aparatos.get(&sas) else { return Ok(()) };
        let (id, codigo) = (d.id, if d.sata { orden::SATA_ABORTAR } else { orden::SSP_ABORTAR });
        for r in &mut self.ranuras {
            if r.lanzada && r.sas == sas {
                r.repetir = true;
            }
        }
        let mut m = [0u8; 16];
        pon32(&mut m, 0, INTERNA);
        pon32(&mut m, 4, id);
        pon32(&mut m, 12, 1);
        self.interno(codigo, &m, 5_000, "abortar lo del aparato").map(|_| ())
    }

    pub fn operativo(&mut self, id: u32) {
        let mut m = [0u8; 12];
        pon32(&mut m, 0, AVISO);
        pon32(&mut m, 4, id);
        pon32(&mut m, 8, 0x01);
        let _ = self.mpi.meter(orden::ESTADO_APARATO, &m);
    }

    /// Tras un error de la cola NCQ: se lee del disco qué orden falló, se aborta
    /// el resto y se lo vuelve a dar por operativo.
    fn recuperar(&mut self, sas: u64) {
        let Some(id) = self.aparatos.get(&sas).map(|d| d.id) else { return };
        if let Some(d) = self.aparatos.get_mut(&sas) {
            d.recuperando = true;
        }
        // READ LOG EXT de la página 10h (errores NCQ), que además destraba al disco.
        let r = RegistrosAta { orden: 0x2f, cuenta: 1, lba: 0x10, aparato: 0x40, ..RegistrosAta::default() };
        let fis = ata::mas::fis_de(&r, true);
        let mut m = msj_sata(INTERNA, id, 512, Sentido::DelAparato, sat::Modo::Pio, false, &fis);
        poner_tramo(&mut m, self.propio.bus_en(PROPIO_DATOS), 512);
        self.propio.poner_cero(PROPIO_DATOS, 512);
        if self.es_interna(orden::SATA, orden::SATA_ABORTAR, id, &m, "leer el registro de errores NCQ").is_ok() {
            let mut log = [0u8; 4];
            self.propio.copiar_de(PROPIO_DATOS, &mut log);
            if log[0] & 0x80 == 0 {
                let etiqueta = log[0] & 0x1f;
                for r in &mut self.ranuras {
                    if r.lanzada && r.sas == sas && r.etiqueta == Some(etiqueta) {
                        r.veredicto = Some(Final::Scsi(revisar_medio(scsi::estado::REVISAR, sat::sentido_de_error(log[3]))));
                    }
                }
            }
        }
        if let Err(f) = self.abortar_todo(sas) {
            self.roto = Some(format!("recuperar un disco: {}", f));
        }
        self.operativo(id);
        if let Some(d) = self.aparatos.get_mut(&sas) {
            d.recuperando = false;
        }
        self.lanzar();
    }

    /// Libera la ranura y entrega `fin`.
    fn terminar(&mut self, n: usize, fin: Final) {
        let Some(r) = self.ranuras.get_mut(n) else { return };
        if !r.dentro {
            return;
        }
        r.dentro = false;
        r.mensaje = None;
        let fin = r.veredicto.take().unwrap_or(fin);
        let lanzada = core::mem::take(&mut r.lanzada);
        let (sas, etiqueta, exclusiva) = (r.sas, r.etiqueta.take(), core::mem::take(&mut r.exclusiva));
        if lanzada && let Some(d) = self.aparatos.get_mut(&sas) {
            if let Some(e) = etiqueta {
                d.etiquetas &= !(1u32 << (e & 31));
            }
            if exclusiva {
                d.sin_cola = false;
            }
        }
        self.sueltos.push(Hecho { ranura: n as u16, fin });
    }

    fn por_estado(&self, n: usize, estado: u32, resto: u32) -> Final {
        let repetir = self.ranuras.get(n).is_some_and(|r| r.repetir);
        match estado {
            io::BIEN => bien(),
            io::FALTAN => Final::Scsi(Resultado { estado: scsi::estado::BIEN, sentido: Vec::new(), resto }),
            io::ABORTADA if repetir => Final::Repetir,
            io::ABORTADA => fallo(ClaseFallo::Cancelada, "abortada".into()),
            io::SIN_APARATO => fallo(ClaseFallo::Ausente, "el aparato ya no está".into()),
            io::CORTE | io::PHY_NO_LISTO | io::APERTURA_PRIMERA..=io::APERTURA_ULTIMA | io::PUERTO_REINICIANDO => {
                fallo(ClaseFallo::Enlace, format!("fallo del enlace SAS ({:#x})", estado))
            }
            io::APERTURA_REINTENTOS | io::APARATO_INOPERATIVO | io::APARATO_RECUPERANDO | io::APARATO_EN_ERROR => Final::Repetir,
            io::SOBRAN => fallo(ClaseFallo::Aparato, format!("el aparato mandó {} bytes de más", resto)),
            _ => fallo(ClaseFallo::Aparato, format!("el controlador la devolvió con estado {:#x}", estado)),
        }
    }

    fn reponer(&mut self, n: usize, estado: u32) {
        if matches!(estado, io::APARATO_INOPERATIVO | io::APARATO_RECUPERANDO | io::APARATO_EN_ERROR) {
            let id = self.ranuras.get(n).and_then(|r| self.aparatos.get(&r.sas)).map(|d| d.id);
            if let Some(id) = id {
                self.operativo(id);
            }
        }
    }

    fn fin_ssp(&mut self, tag: u32, estado: u32, param: u32, m: &Mensaje) {
        let n = tag as usize;
        if self.ranuras.get(n).is_none_or(|r| !r.lanzada) {
            return;
        }
        let fin = if estado == io::BIEN && param != 0 {
            // La respuesta SSP empieza en el byte 16.
            let datapres = u8_en(m, 26) & 0x3;
            let largo = if datapres == 2 { be32(m, 32) as usize } else { 0 };
            let sentido = m.get(40..).map(|s| s.get(..largo.min(s.len())).unwrap_or(s).to_vec()).unwrap_or_default();
            Final::Scsi(Resultado { estado: u8_en(m, 27), sentido, resto: 0 })
        } else {
            self.por_estado(n, estado, param)
        };
        self.reponer(n, estado);
        self.terminar(n, fin);
        self.lanzar();
    }

    fn fin_sata(&mut self, tag: u32, estado: u32, param: u32, m: &Mensaje) {
        let n = tag as usize;
        let Some(r) = self.ranuras.get(n).filter(|r| r.lanzada) else { return };
        let (registros, sas, ncq) = (r.registros, r.sas, r.ncq);
        let fin = if estado == io::BIEN && param != 0 {
            // La FIS que devolvió el disco empieza en el byte 12.
            let fis = m.get(12..32).unwrap_or(&[]);
            let (estado_ata, error) = (u8_en(fis, 2), u8_en(fis, 3));
            let mal = estado_ata & 0x21 != 0;
            if mal && ncq && !self.por_recuperar.contains(&sas) {
                self.por_recuperar.push(sas);
            }
            if registros {
                Final::Scsi(Resultado { estado: scsi::estado::REVISAR, sentido: sat::sentido_registros(fis), resto: 0 })
            } else if mal {
                Final::Scsi(revisar_medio(scsi::estado::REVISAR, sat::sentido_de_error(error)))
            } else {
                bien()
            }
        } else {
            self.por_estado(n, estado, param)
        };
        self.reponer(n, estado);
        self.terminar(n, fin);
        self.lanzar();
    }

    /// Manda lo que espera, en orden por aparato: NCQ mientras haya etiquetas,
    /// y lo demás SATA de a una y sola.
    fn lanzar(&mut self) {
        let mut trabados: Vec<u64> = Vec::new();
        let mut i = 0;
        while let Some(&ranura) = self.diferidas.get(i) {
            let n = usize::from(ranura);
            let Some(r) = self.ranuras.get_mut(n).filter(|r| r.dentro && !r.lanzada) else {
                self.diferidas.remove(i);
                continue;
            };
            let Some(d) = self.aparatos.get_mut(&r.sas) else {
                self.diferidas.remove(i);
                self.terminar(n, fallo(ClaseFallo::Ausente, "el aparato ya no está".into()));
                continue;
            };
            if trabados.contains(&r.sas) || d.recuperando || (r.sata && d.sin_cola) {
                trabados.push(r.sas);
                i += 1;
                continue;
            }
            let mut etiqueta = None;
            if r.sata {
                if r.ncq {
                    let profundidad = d.disco.as_ref().map_or(1, |x| x.profundidad());
                    etiqueta = (0..profundidad as u8).find(|&e| d.etiquetas & (1u32 << e) == 0);
                    if etiqueta.is_none() {
                        trabados.push(r.sas);
                        i += 1;
                        continue;
                    }
                } else if d.etiquetas != 0 {
                    trabados.push(r.sas);
                    i += 1;
                    continue;
                }
            }
            let Some(mut m) = r.mensaje.take() else {
                self.diferidas.remove(i);
                continue;
            };
            if let Some(e) = etiqueta {
                // La etiqueta va en la cuenta de la FIS y en el mensaje.
                if let Some(b) = m.get_mut(28) {
                    *b = e << 3;
                }
                let w = le32(&m[..], 12) | u32::from(e) << 16;
                pon32(&mut m[..], 12, w);
            }
            dma::publicar();
            match self.mpi.meter(r.codigo, &m[..]) {
                Ok(()) => {
                    r.lanzada = true;
                    r.etiqueta = etiqueta;
                    if let Some(e) = etiqueta {
                        d.etiquetas |= 1u32 << e;
                    } else if r.sata {
                        r.exclusiva = true;
                        d.sin_cola = true;
                    }
                    self.diferidas.remove(i);
                }
                Err(f) => {
                    self.diferidas.remove(i);
                    self.terminar(n, Final::Fallo(f));
                }
            }
        }
    }

    /// Direcciones y largo de los datos de una orden del servicio.
    fn poner_datos(&self, n: usize, m: &mut Orden60, tramos: &[Tramo], largo: u32) {
        match tramos {
            [] => {}
            [t] if t.bus >> 32 == (t.bus + (t.largo as u64).saturating_sub(1)) >> 32 => poner_tramo(m, t.bus, largo),
            _ => {
                let base = n * BYTES_PRD;
                for (i, t) in tramos.iter().take(MAXIMO_TRAMOS).enumerate() {
                    let mut e = [0u8; 16];
                    pon32(&mut e, 0, t.bus as u32);
                    pon32(&mut e, 4, (t.bus >> 32) as u32);
                    pon32(&mut e, 8, t.largo as u32);
                    self.prd.copiar_a(base + i * 16, &e);
                }
                poner_tramo(m, self.prd.bus_en(base), 0);
                pon32(m, 56, 1 << 31);
            }
        }
    }

    /// El mensaje de una orden SATA; `Err` con el final si no va al disco.
    fn armar_sata(&self, p: &Pedido<'_>, id: u32, disco: &sat::Disco) -> Result<(Orden60, bool, bool), Final> {
        let tag = u32::from(p.ranura);
        let n = usize::from(p.ranura);
        match sat::traducir(disco, p.cdb) {
            Err(c) => Err(Final::Scsi(revisar_medio(scsi::estado::REVISAR, c))),
            Ok(sat::Ata::Nada) => Err(bien()),
            Ok(sat::Ata::Fis { fis, modo, registros }) => {
                let (largo, sentido) = if modo == sat::Modo::SinDatos { (0, Sentido::Ninguno) } else { (p.largo, p.direccion) };
                let mut m = msj_sata(tag, id, largo, sentido, modo, registros, &fis);
                if largo != 0 {
                    self.poner_datos(n, &mut m, p.tramos, largo);
                }
                Ok((m, false, registros))
            }
            Ok(sat::Ata::Ncq { orden, lba, sectores, forzar }) => {
                let fis = ata::identificar::fis_registro(orden, lba, sectores, true, 0, forzar);
                let mut m = msj_sata(tag, id, p.largo, p.direccion, sat::Modo::Ncq, false, &fis);
                self.poner_datos(n, &mut m, p.tramos, p.largo);
                Ok((m, true, false))
            }
            Ok(sat::Ata::Recortar { lba, sectores }) => {
                let lista = ata::mas::lista_trim(&[(lba, sectores)]);
                if lista.len() > 512 {
                    return Err(Final::Scsi(revisar_medio(scsi::estado::REVISAR, sat::CAMPO_INVALIDO)));
                }
                let lugar = n * 512;
                self.recortes.poner_cero(lugar, 512);
                self.recortes.copiar_a(lugar, &lista);
                let fis = ata::mas::fis_trim(1);
                let mut m = msj_sata(tag, id, 512, Sentido::AlAparato, sat::Modo::Dma, false, &fis);
                poner_tramo(&mut m, self.recortes.bus_en(lugar), 512);
                Ok((m, false, false))
            }
        }
    }

    fn vaciar_uno(&mut self, sas: u64, lun: [u8; 8]) -> Result<(), Fallo> {
        let Some(d) = self.aparatos.get(&sas) else { return Ok(()) };
        let id = d.id;
        let r = if let Some(x) = &d.disco {
            let orden_ata = if x.id.vaciar_ext { ata::identificar::orden::VACIAR_CACHE_EXT } else { ata::identificar::orden::VACIAR_CACHE };
            let fis = ata::identificar::fis_sin_datos(orden_ata);
            let m = msj_sata(INTERNA, id, 0, Sentido::Ninguno, sat::Modo::SinDatos, false, &fis);
            self.es_interna(orden::SATA, orden::SATA_ABORTAR, id, &m, "vaciar la caché de un disco")?
        } else {
            // SYNCHRONIZE CACHE (10) de todo el medio.
            let mut cdb = [0u8; 10];
            cdb[0] = 0x35;
            let m = msj_ssp(INTERNA, id, 0, Sentido::Ninguno, &lun, &cdb);
            self.es_interna(orden::SSP_ES, orden::SSP_ABORTAR, id, &m, "vaciar la caché de una unidad")?
        };
        if le32(&r.1, 4) == io::BIEN { Ok(()) } else { Err(Fallo::protocolo(format!("vaciar la caché: estado {:#x}", le32(&r.1, 4)))) }
    }

    /// Se olvida de todo lo que dependía del firmware en marcha.
    fn olvidar(&mut self) {
        self.aparatos.clear();
        self.unidades.clear();
        self.diferidas.clear();
        self.sueltos.clear();
        self.por_recuperar.clear();
        self.phys = [Phy::default(); 16];
        for r in &mut self.ranuras {
            *r = Ranura::default();
        }
    }
}

impl Adaptador for Pm80xx {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        self.vectores.modo()
    }

    fn ranuras(&self) -> u16 {
        self.ranuras.len().max(2) as u16
    }

    fn simular(&mut self, destino: u64, cdb: &[u8]) -> Option<Result<Vec<u8>, (u8, u8, u8)>> {
        let u = self.unidades.get(&destino)?;
        let disco = self.aparatos.get(&u.sas)?.disco.as_ref()?;
        sat::contestar(disco, cdb)
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        let n = usize::from(p.ranura);
        if self.apagado || self.ranuras.get(n).is_none_or(|r| r.dentro) {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, format!("la ranura {} no está libre", n)));
        }
        if p.tramos.len() > MAXIMO_TRAMOS {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} tramos en una orden", p.tramos.len())));
        }
        let ausente = || FalloOrden::nuevo(ClaseFallo::Ausente, "el controlador ya no la presenta");
        let u = self.unidades.get(&p.destino).ok_or_else(ausente)?;
        let (sas, lun) = (u.sas, u.lun);
        let d = self.aparatos.get(&sas).ok_or_else(ausente)?;
        let (mensaje, sata, ncq, registros) = if d.sata {
            let disco = d.disco.as_ref().ok_or_else(ausente)?;
            match self.armar_sata(p, d.id, disco) {
                Ok((m, ncq, registros)) => (m, true, ncq, registros),
                Err(fin) => {
                    self.sueltos.push(Hecho { ranura: p.ranura, fin });
                    return Ok(());
                }
            }
        } else {
            if p.cdb.len() > 16 {
                return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes en este controlador"));
            }
            let mut m = msj_ssp(u32::from(p.ranura), d.id, p.largo, p.direccion, &lun, p.cdb);
            self.poner_datos(n, &mut m, p.tramos, p.largo);
            (m, false, false, false)
        };
        let codigo = if sata { orden::SATA } else { orden::SSP_ES };
        if let Some(r) = self.ranuras.get_mut(n) {
            *r = Ranura { dentro: true, sas, sata, codigo, mensaje: Some(Box::new(mensaje)), ncq, registros, ..Ranura::default() };
        }
        self.diferidas.push_back(p.ranura);
        self.lanzar();
        Ok(())
    }

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        self.drenar();
        while let Some(sas) = self.por_recuperar.pop() {
            self.recuperar(sas);
        }
        hechos.append(&mut self.sueltos);
    }

    fn atender(&mut self, numero: u32) {
        let linea = self.vectores.es_linea();
        self.mpi.interrupciones(false, linea);
        self.drenar();
        self.mpi.interrupciones(true, linea);
        // Si no se rearma, el sondeo de `revisar` sigue recogiendo.
        let _ = self.vectores.confirmar(numero);
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.mpi.ausente() {
            self.ausente = true;
            return Ok(());
        }
        if self.apagado {
            return Ok(());
        }
        if let Some(t) = self.mpi.fatal() {
            return Err(Fallo::protocolo(t));
        }
        if let Some(t) = &self.roto {
            return Err(Fallo::protocolo(t.clone()));
        }
        self.drenar();
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambiaron)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        self.explorar()
    }

    fn abortar(&mut self, ranura: u16) -> Result<(), Fallo> {
        let n = usize::from(ranura);
        let Some(r) = self.ranuras.get(n).filter(|r| r.dentro) else { return Ok(()) };
        if !r.lanzada {
            self.diferidas.retain(|&x| x != ranura);
            self.terminar(n, fallo(ClaseFallo::Cancelada, "cancelada antes de salir".into()));
            return Ok(());
        }
        let codigo = if r.sata { orden::SATA_ABORTAR } else { orden::SSP_ABORTAR };
        let id = self.aparatos.get(&r.sas).map(|d| d.id).ok_or_else(|| Fallo::ausente("el aparato"))?;
        let mut m = [0u8; 16];
        pon32(&mut m, 0, ABORTO);
        pon32(&mut m, 4, id);
        pon32(&mut m, 8, u32::from(ranura));
        self.mpi.meter(codigo, &m).map_err(|f| Fallo::protocolo(format!("abortar: {}", f)))
    }

    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo> {
        let u = self.unidades.get(&destino).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let (sas, lun) = (u.sas, u.lun);
        self.abortar_todo(sas)?;
        let d = self.aparatos.get(&sas).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let (id, sata, n, padre) = (d.id, d.sata, d.phy, d.padre);
        if !sata {
            // Gestión de tarea: LOGICAL UNIT RESET.
            let mut m = [0u8; 28];
            pon32(&mut m, 0, INTERNA);
            pon32(&mut m, 4, id);
            pon32(&mut m, 12, 0x08);
            pon_bytes(&mut m, 16, &lun);
            if !self.mpi.tarjeta.spc {
                pon32(&mut m, 24, 0x08);
            }
            let r = self.interno(orden::SSP_TAREA, &m, 10_000, "reiniciar la unidad")?;
            if le32(&r.1, 4) != io::BIEN {
                return Err(Fallo::protocolo(format!("el reinicio de la unidad contestó {:#x}", le32(&r.1, 4))));
            }
        } else {
            match padre {
                None => self.control_phy(u32::from(n), phy::REINICIO_FUERTE),
                Some(expansor) => self.reiniciar_phy_de_expansor(expansor, n)?,
            }
            espera::pausa_ms(2000);
            self.drenar();
            // La caída la pidió el reinicio: es el mismo disco.
            if padre.is_none()
                && let Some(p) = self.phys.get_mut(usize::from(n))
            {
                p.cayo = false;
            }
        }
        self.operativo(id);
        Ok(())
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let mut diario = Diario::nuevo("pm80xx");
        let caido = self.mpi.fatal().is_some();
        reinicio::suave(&mut self.mpi, caido)?;
        self.olvidar();
        self.arrancar(&mut diario)?;
        self.explorar().map(|_| ())
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        let todas: Vec<(u64, [u8; 8])> = self.unidades.values().map(|u| (u.sas, u.lun)).collect();
        let mut primero = Ok(());
        for (sas, lun) in todas {
            let r = self.vaciar_uno(sas, lun);
            if primero.is_ok() {
                primero = r;
            }
        }
        primero
    }

    fn suspender(&mut self) {
        self.apagar();
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        self.apagado = false;
        let mut diario = Diario::nuevo("pm80xx");
        self.olvidar();
        self.arrancar(&mut diario)?;
        self.explorar()?;
        Ok(true)
    }

    fn apagar(&mut self) {
        if self.apagado || self.ausente {
            return;
        }
        // Si el chip no vuelve, igual se le quita el bus maestro.
        let caido = self.mpi.fatal().is_some();
        let _ = reinicio::suave(&mut self.mpi, caido);
        self.apagado = true;
        let _ = self.aparato.bus_maestro(false);
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        let t = self.mpi.tarjeta;
        format!(
            "PMC/Microchip {:04x}:{:04x} ({}): firmware {:08x}, {} phys, dirección {:016x}, {} órdenes, interrupciones {}; {} unidades, {} mensajes desconocidos",
            t.fabricante,
            t.aparato,
            if t.spc { "SPC" } else { "SPCv" },
            self.firmware,
            t.phys,
            self.direccion,
            self.ranuras.len(),
            self.vectores.nombre(),
            self.unidades.len(),
            self.desconocidos
        )
    }
}

const _: () = assert!(CARGA >= 60);
