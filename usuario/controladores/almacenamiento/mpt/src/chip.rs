//! La controladora MPT 1: sus registros, reinicios, inicio y colas.
//!
//! Las órdenes se entregan escribiendo la dirección de su trama en la cola de
//! órdenes; las respuestas salen de la cola de respuestas, como un contexto (una
//! orden SCSI que salió bien) o como la dirección de una trama de respuesta que
//! hay que devolver.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::eprintln;
use controlador::familias::almacenamiento::{Aviso, ClaseFallo, FalloOrden, Reanudacion, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, espera};
use lsi::memoria::{le16, le32, poner16, poner32, poner64};
use lsi::mpi::{self, Final, Lista};
use lsi::{Adaptador, Alcance, Clase, Destino, Fin, Gestion, Peticion, timbre};

use crate::firmware;

const COLA_ORDENES: usize = 0x40;
const COLA_RESPUESTAS: usize = 0x44;
/// Reinicio directo del SAS1078.
const REINICIO_1078: usize = 0x10fc;
const COLA_VACIA: u32 = 0xffff_ffff;
const RESPUESTA_CON_TRAMA: u32 = 0x8000_0000;

/// Bits de `DIAGNOSTICO`.
const DIAG_PERMITIDO: u32 = 0x0000_0080;
const DIAG_REINICIAR: u32 = 0x0000_0004;
const DIAG_PARAR_ARM: u32 = 0x0000_0002;
/// La secuencia que abre el registro de diagnóstico.
const CLAVES_DIAG: [u32; 6] = [0xff, 0x04, 0x0b, 0x02, 0x07, 0x0d];

const FUNCION_SCSI: u8 = 0x00;
const FUNCION_IOC_INIT: u8 = 0x02;
const FUNCION_IOC_FACTS: u8 = 0x03;
const FUNCION_PORT_FACTS: u8 = 0x05;
const DUENO_CONTROLADOR: u8 = 0x04;
const VERSION_MPI: u16 = 0x0105;
const VERSION_ENCABEZADOS: u16 = 0x1400;
const CONTROL_ESCRIBIR: u32 = 0x0100_0000;
const CONTROL_LEER: u32 = 0x0200_0000;
pub const PUERTO_SCSI: u8 = 0x01;
pub const PUERTO_SAS: u8 = 0x30;

/// Contextos de lo que no es una orden con ficha (bits 29 y 30 en cero, que es
/// el tipo de iniciador SCSI).
pub const CTX_ADMIN: u32 = 0x1000_0000;
pub const CTX_SUCESOS: u32 = 0x1000_0001;
pub const CTX_TAREA: u32 = 0x1000_0002;

/// Bytes por ficha: la trama de la orden y detrás sus cadenas.
const AREA: usize = 4096;
const BYTES_RESPUESTA: usize = 256;
const BYTES_SENTIDO: usize = 256;
const LARGO_SENTIDO: u8 = 252;
const MAX_FICHAS: u16 = 128;
const MAX_RESPUESTAS: usize = 256;
const BYTES_PAGINA: usize = 4096;
/// Donde empieza la lista de tramos en una orden SCSI.
const LISTA_SCSI: usize = 0x30;
const MAX_BYTES_ORDEN: u32 = 4 << 20;

/// Lo que dijo de sí el firmware.
#[derive(Clone, Copy, Debug, Default)]
pub struct Datos {
    pub version_mpi: u16,
    pub producto: u16,
    pub firmware: u32,
    pub creditos: u16,
    pub trama: usize,
    pub cadenas: u8,
    pub puertos: u8,
    pub banderas: u8,
    pub capacidades: u32,
    pub tipo_puerto: u8,
    pub destinos: u16,
    pub iniciador: u16,
}

pub struct Mpt {
    aparato: Aparato,
    pub regs: Registros,
    vectores: Vectores,
    datos_dma: Dma,
    areas: Coherente,
    sentidos: Coherente,
    respuestas: Coherente,
    cuantas_respuestas: usize,
    /// Páginas de configuración y datos de sondeo.
    pub pagina: Coherente,
    pub datos: Datos,
    fichas: u16,
    /// Bytes de la orden de cada ficha ocupada.
    largos: Vec<Option<u32>>,
    pendientes: Vec<Fin>,
    /// Contexto que se espera y su trama cuando llega.
    pub esperada: Option<u32>,
    pub respuesta: Option<Vec<u8>>,
    pub cambio: bool,
    pub diario: Diario,
    _avisos: Avisos,
    es_1078: bool,
    ausente: bool,
    quieta: bool,
}

impl Mpt {
    pub fn abrir(contexto: Contexto) -> Result<Mpt, Fallo> {
        let Contexto { aparato, identidad, avisos, diario, .. } = contexto;
        let aparato = aparato.pci()?;
        let modelo = identidad.valores[1] as u16;
        Capacidades::de(&aparato).despertar()?;
        let (_, regs) = Registros::primero(&aparato, 0x100)?;
        let es_1078 = modelo == 0x0062;
        if es_1078 && regs.largo() <= REINICIO_1078 {
            return Err(Fallo::protocolo(format!("el SAS1078 da {:#x} bytes de registros", regs.largo())));
        }
        // Las colas llevan direcciones de 32 bits; los datos, de 64.
        let control = Dma::nuevo(&aparato, 32)?;
        let datos_dma = Dma::nuevo(&aparato, 64)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let areas = control.coherente((usize::from(MAX_FICHAS) + 1) * AREA)?;
        let sentidos = control.coherente((usize::from(MAX_FICHAS) + 1) * BYTES_SENTIDO)?;
        let respuestas = control.coherente(MAX_RESPUESTAS * BYTES_RESPUESTA)?;
        let pagina = control.coherente(BYTES_PAGINA)?;
        let mut m = Mpt {
            aparato,
            regs,
            vectores,
            datos_dma,
            areas,
            sentidos,
            respuestas,
            cuantas_respuestas: 0,
            pagina,
            datos: Datos::default(),
            fichas: 0,
            largos: Vec::new(),
            pendientes: Vec::new(),
            esperada: None,
            respuesta: None,
            cambio: false,
            diario,
            _avisos: avisos,
            es_1078,
            ausente: false,
            quieta: false,
        };
        m.diario.anotar(format!("MPT 1 {:#06x}, interrupción {}", modelo, m.vectores.nombre()));
        m.a_lista()?;
        m.iniciar()?;
        Ok(m)
    }

    fn estado(&self) -> u32 {
        self.regs.leer32(timbre::TIMBRE) & timbre::ESTADO_MASCARA
    }

    /// Lleva la controladora a LISTA: reinicio de mensajes si se puede y el
    /// reinicio de diagnóstico si no.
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
                    if timbre::esperar_lista(&self.regs, 10_000_000).is_ok() {
                        return Ok(());
                    }
                }
            }
        }
        self.reinicio_de_diagnostico()
    }

    fn reinicio_de_diagnostico(&mut self) -> Result<(), Fallo> {
        // Ciertas placas reciben su firmware del equipo y no lo traen consigo.
        if self.datos.banderas & 0x01 != 0 {
            return Err(Fallo::no_soportado("reiniciar del todo una placa cuyo firmware lo carga el equipo"));
        }
        if self.es_1078 {
            self.regs.escribir32(REINICIO_1078, 0x07);
            espera::pausa_ms(1000);
            return timbre::esperar_lista(&self.regs, 60_000_000);
        }
        let guardado = self.guardar_configuracion()?;
        for _ in 0..20 {
            if self.regs.leer32(timbre::DIAGNOSTICO) & DIAG_PERMITIDO != 0 {
                break;
            }
            for clave in CLAVES_DIAG {
                self.regs.escribir32(timbre::SECUENCIA, clave);
            }
            espera::pausa_ms(100);
        }
        let diag = self.regs.leer32(timbre::DIAGNOSTICO);
        if diag & DIAG_PERMITIDO == 0 {
            self.diario.avisar(format!("el registro de diagnóstico no se abrió ({:#010x}); se intenta igual", diag));
        }
        self.regs.escribir32(timbre::DIAGNOSTICO, diag | DIAG_PARAR_ARM);
        espera::pausa_ms(1);
        self.regs.escribir32(timbre::DIAGNOSTICO, diag | DIAG_REINICIAR);
        espera::pausa_ms(500);
        self.restaurar_configuracion(&guardado);
        self.regs.escribir32(timbre::SECUENCIA, 0xffff_ffff);
        timbre::esperar_lista(&self.regs, 60_000_000)
    }

    /// El reinicio de diagnóstico puede dejar en blanco el espacio de
    /// configuración: se guarda lo que hay que devolver.
    fn guardar_configuracion(&self) -> Result<[(u32, u32); 9], Fallo> {
        let c = Capacidades::de(&self.aparato);
        let mut g = [(0x04, 0), (0x0c, 0), (0x10, 0), (0x14, 0), (0x18, 0), (0x1c, 0), (0x20, 0), (0x30, 0), (0x3c, 0)];
        for (d, v) in &mut g {
            *v = c.leer32(*d)?;
        }
        Ok(g)
    }

    fn restaurar_configuracion(&mut self, guardado: &[(u32, u32); 9]) {
        let mut fallos = Vec::new();
        {
            let c = Capacidades::de(&self.aparato);
            // El registro de mando va al final, cuando las bases ya están.
            for &(d, v) in guardado.iter().skip(1).chain(guardado.iter().take(1)) {
                if c.leer32(d).is_ok_and(|ahora| ahora == v) {
                    continue;
                }
                if let Err(f) = c.escribir32(d, v) {
                    fallos.push(format!("{}", f));
                }
            }
        }
        for f in fallos {
            self.diario.avisar(format!("al restaurar la configuración PCI: {}", f));
        }
    }

    /// Un mensaje por el timbre con su respuesta.
    fn saludo(&mut self, que: &str, pedido: &[u8]) -> Result<[u8; 128], Fallo> {
        let mut r = [0u8; 128];
        timbre::saludar(&self.regs, que, pedido, &mut r)?;
        let ioc = le16(&r, 0x0e) & 0x7fff;
        if ioc != mpi::IOC_BIEN {
            return Err(Fallo::protocolo(format!("{}: IOCStatus {:#06x}, LogInfo {:#010x}", que, ioc, le32(&r, 0x10))));
        }
        Ok(r)
    }

    fn preguntar(&mut self) -> Result<(), Fallo> {
        let mut p = [0u8; 12];
        p[3] = FUNCION_IOC_FACTS;
        let r = self.saludo("IOC FACTS", &p)?;
        let d = &mut self.datos;
        d.version_mpi = le16(&r, 0x00);
        d.cadenas = r[0x14];
        d.banderas = r[0x17];
        d.trama = usize::from(le16(&r, 0x1a)) * 4;
        d.producto = le16(&r, 0x1e);
        d.creditos = le16(&r, 0x24);
        d.puertos = r[0x26];
        d.capacidades = le32(&r, 0x34);
        d.firmware = le32(&r, 0x38);
        if d.trama < 0x60 || d.trama > 1020 || d.creditos < 3 {
            return Err(Fallo::protocolo(format!("IOC FACTS da tramas de {} bytes y {} créditos", d.trama, d.creditos)));
        }
        let mut p = [0u8; 12];
        p[3] = FUNCION_PORT_FACTS;
        let r = self.saludo("PORT FACTS", &p)?;
        self.datos.tipo_puerto = r[0x15];
        self.datos.destinos = le16(&r, 0x16);
        self.datos.iniciador = le16(&r, 0x18);
        if !matches!(self.datos.tipo_puerto, PUERTO_SCSI | PUERTO_SAS) {
            return Err(Fallo::no_soportado(&format!("un puerto de tipo {:#04x} (canal de fibra o iSCSI)", self.datos.tipo_puerto)));
        }
        Ok(())
    }

    /// Desde LISTA: datos, IOC INIT, colas, sucesos y puerto.
    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.preguntar()?;
        let mut p = [0u8; 0x2c];
        p[0] = DUENO_CONTROLADOR;
        p[3] = FUNCION_IOC_INIT;
        // 0 destinos por bus quiere decir 256.
        p[6] = 16;
        poner16(&mut p, 0x0c, BYTES_RESPUESTA as u16);
        poner32(&mut p, 0x10, (self.areas.bus() >> 32) as u32);
        poner32(&mut p, 0x14, (self.sentidos.bus() >> 32) as u32);
        poner16(&mut p, 0x28, VERSION_MPI);
        poner16(&mut p, 0x2a, VERSION_ENCABEZADOS);
        self.saludo("IOC INIT", &p)?;
        espera::bits("que la controladora opere", 10_000_000, timbre::ESTADO_MASCARA, timbre::ESTADO_OPERANDO, || {
            self.regs.leer32(timbre::TIMBRE)
        })?;
        self.fichas = (self.datos.creditos - 1).min(MAX_FICHAS);
        self.largos = (0..self.fichas).map(|_| None).collect();
        self.pendientes.clear();
        self.cuantas_respuestas = usize::from(self.datos.creditos - 1).min(MAX_RESPUESTAS);
        for i in 0..self.cuantas_respuestas {
            self.regs.escribir32(COLA_RESPUESTAS, self.respuestas.bus_en(i * BYTES_RESPUESTA) as u32);
        }
        self.quieta = false;
        timbre::avisos(&self.regs, true);
        firmware::pedir_sucesos(self);
        firmware::encender_puerto(self)
    }

    /// Manda la trama de `n` bytes de administración y espera su respuesta.
    pub fn administrar(&mut self, pedido: &[u8], contexto: u32, plazo_us: u64) -> Result<Vec<u8>, Fallo> {
        let desde = usize::from(MAX_FICHAS) * AREA;
        if pedido.len() > AREA {
            return Err(Fallo::nuevo(Causa::Argumento, "una orden de administración que no cabe"));
        }
        self.areas.copiar_a(desde, pedido);
        controlador::pci::dma::publicar();
        self.regs.escribir32(COLA_ORDENES, self.areas.bus_en(desde) as u32);
        self.esperar(contexto, plazo_us, pedido.first().copied().unwrap_or(0))
    }

    /// Espera la respuesta con `contexto`, atendiendo lo demás.
    pub fn esperar(&mut self, contexto: u32, plazo_us: u64, que: u8) -> Result<Vec<u8>, Fallo> {
        self.esperada = Some(contexto);
        self.respuesta = None;
        let llego = espera::hasta(plazo_us, || {
            self.vaciar_cola();
            self.respuesta.is_some()
        });
        self.esperada = None;
        match self.respuesta.take() {
            Some(r) if llego => Ok(r),
            _ => Err(Fallo::plazo(&format!("la orden de administración {:#010x} ({})", contexto, que))),
        }
    }

    pub fn bus_de_sonda(&self) -> (u64, u64) {
        let desde = usize::from(MAX_FICHAS) * BYTES_SENTIDO;
        (self.pagina.bus(), self.sentidos.bus_en(desde))
    }

    /// Lo que haya en la cola de respuestas.
    pub fn vaciar_cola(&mut self) {
        // Cota: una ronda no puede traer más que las tramas y las fichas.
        for _ in 0..(self.cuantas_respuestas + usize::from(self.fichas) + 8) {
            let d = self.regs.leer32(COLA_RESPUESTAS);
            if d == COLA_VACIA {
                break;
            }
            controlador::pci::dma::recoger();
            if d & RESPUESTA_CON_TRAMA == 0 {
                self.bien(d);
                continue;
            }
            let bus = d << 1;
            let base = self.respuestas.bus() as u32;
            let desplazamiento = bus.wrapping_sub(base) as usize;
            if desplazamiento % BYTES_RESPUESTA != 0 || desplazamiento >= self.cuantas_respuestas * BYTES_RESPUESTA {
                self.diario.avisar(format!("la cola trajo la trama {:#010x}, que no es nuestra", bus));
                continue;
            }
            let mut trama = [0u8; BYTES_RESPUESTA];
            self.respuestas.copiar_de(desplazamiento, &mut trama);
            self.regs.escribir32(COLA_RESPUESTAS, bus);
            self.con_trama(&trama);
        }
    }

    /// Una orden SCSI que salió bien: todo movido y estado GOOD.
    fn bien(&mut self, contexto: u32) {
        if self.esperada == Some(contexto) {
            self.respuesta = Some(Vec::new());
            return;
        }
        let ficha = contexto & 0x1fff_ffff;
        if let Some(p) = self.largos.get_mut(ficha as usize)
            && p.take().is_some()
        {
            let resultado = Ok(lsi::Resultado { estado: 0, sentido: Vec::new(), resto: 0 });
            self.pendientes.push(Fin { ficha: ficha as u16, resultado });
        }
    }

    fn con_trama(&mut self, t: &[u8; BYTES_RESPUESTA]) {
        let contexto = le32(t, 0x08);
        if contexto == CTX_SUCESOS {
            firmware::suceso(self, t);
            return;
        }
        if self.esperada == Some(contexto) {
            self.respuesta = Some(t.to_vec());
            return;
        }
        if t[3] != FUNCION_SCSI {
            return;
        }
        let Some(largo) = self.largos.get_mut(contexto as usize).and_then(Option::take) else { return };
        let mut sentido = [0u8; LARGO_SENTIDO as usize];
        let n = (le32(t, 0x18) as usize).min(sentido.len());
        self.sentidos.copiar_de(contexto as usize * BYTES_SENTIDO, &mut sentido[..n]);
        let resultado = mpi::resultado(
            largo,
            &Final {
                ioc: le16(t, 0x0e),
                registro: le32(t, 0x10),
                estado: t[0x0c],
                situacion: t[0x0d],
                transferidos: le32(t, 0x14),
                sentido: &sentido[..n],
            },
        );
        self.pendientes.push(Fin { ficha: contexto as u16, resultado });
    }

    /// Arma en `trama` una orden SCSI a `asa` (bus y destino).
    pub fn orden_scsi(trama: &mut [u8], asa: u32, lun: u64, cdb: &[u8], contexto: u32, sentido: Sentido, largo: u32, sentidos_bus: u64) {
        trama[0] = asa as u8;
        trama[1] = (asa >> 8) as u8;
        trama[3] = FUNCION_SCSI;
        trama[4] = cdb.len().min(16) as u8;
        trama[5] = LARGO_SENTIDO;
        poner32(trama, 0x08, contexto);
        // El LUN va como lo dio REPORT LUNS.
        lsi::memoria::poner(trama, 0x0c, &lun.to_be_bytes());
        let direccion = match sentido {
            Sentido::Ninguno => 0,
            Sentido::DelAparato => CONTROL_LEER,
            Sentido::AlAparato => CONTROL_ESCRIBIR,
        };
        poner32(trama, 0x14, direccion);
        lsi::memoria::poner(trama, 0x18, &cdb[..cdb.len().min(16)]);
        poner32(trama, 0x28, largo);
        poner32(trama, 0x2c, sentidos_bus as u32);
    }

    /// Una orden de datos sin lista: la prueba de si hay un destino SCSI.
    pub fn sondear(&mut self, asa: u32, cdb: &[u8], largo: u32) -> Option<Vec<u8>> {
        let (datos, sentidos) = self.bus_de_sonda();
        let mut p = [0u8; LISTA_SCSI + 12];
        Mpt::orden_scsi(&mut p, asa, 0, cdb, CTX_ADMIN, Sentido::DelAparato, largo, sentidos);
        // Un elemento simple de 64 bits que cierra la lista.
        poner32(&mut p, LISTA_SCSI, 0xd300_0000 | largo);
        poner64(&mut p, LISTA_SCSI + 4, datos);
        self.pagina.poner_cero(0, largo as usize);
        let r = self.administrar(&p, CTX_ADMIN, 10_000_000).ok()?;
        // Vacía: salió bien; si no, solo vale quedarse corto.
        let bien = r.is_empty()
            || (matches!(le16(&r, 0x0e) & 0x7fff, mpi::IOC_BIEN | mpi::IOC_DE_MENOS) && r.get(0x0c) == Some(&0));
        if !bien {
            return None;
        }
        let mut datos = alloc::vec![0u8; largo as usize];
        self.pagina.copiar_de(0, &mut datos);
        Some(datos)
    }

    /// Sin avisos, sin colas y sin bus maestro.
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
                eprintln!("mpt: {}", texto);
                hecho.push(texto);
            }
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            hecho.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        for p in &mut self.largos {
            *p = None;
        }
        self.quieta = true;
        hecho
    }

    fn rehacer(&mut self) -> Result<(), Fallo> {
        timbre::avisos(&self.regs, false);
        for p in &mut self.largos {
            *p = None;
        }
        self.pendientes.clear();
        self.a_lista()?;
        self.iniciar()
    }
}

impl Drop for Mpt {
    fn drop(&mut self) {
        if !self.ausente {
            self.aquietar();
        } else {
            let _ = self.aparato.bus_maestro(false);
        }
    }
}

impl Adaptador for Mpt {
    fn dma(&self) -> Dma {
        self.datos_dma.clone()
    }

    fn fichas(&self) -> u16 {
        self.fichas
    }

    fn alcance(&self, _clase: Clase) -> Alcance {
        let principal = self.datos.trama.saturating_sub(LISTA_SCSI);
        let segmentos = (AREA / self.datos.trama.max(1)).saturating_sub(1).min(usize::from(self.datos.cadenas));
        let tramos = mpi::caben(principal, self.datos.trama, segmentos, mpi::elemento_mpi()) as u32;
        // Un tramo puede no empezar en página: uno menos.
        let bytes = tramos.saturating_sub(1).max(1).saturating_mul(4096).min(MAX_BYTES_ORDEN);
        Alcance { bytes, tramos, bytes_tramo: mpi::MPI_BYTES_ELEMENTO, por_unidad: 32 }
    }

    fn aviso(&self) -> Aviso {
        Aviso::from(self.vectores.modo())
    }

    fn enviar(&mut self, ficha: u16, p: &Peticion) -> Result<(), FalloOrden> {
        if p.cdb.len() > 16 {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes en una controladora MPT 1"));
        }
        let n = usize::from(ficha);
        if n >= self.largos.len() || self.largos[n].is_some() {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la ficha {} no está libre", ficha)));
        }
        let trama = self.datos.trama;
        let desde = n * AREA;
        let segmentos = (AREA / trama).saturating_sub(1).min(usize::from(self.datos.cadenas));
        let mut area = alloc::vec![0u8; (segmentos + 1) * trama];
        let sentidos = self.sentidos.bus_en(n * BYTES_SENTIDO);
        let (principal, cadenas) = area.split_at_mut(trama);
        Mpt::orden_scsi(principal, p.asa, p.lun, p.cdb, u32::from(ficha), p.sentido, p.largo, sentidos);
        let tramos = lsi::memoria::partir(p.tramos, mpi::MPI_BYTES_ELEMENTO as usize, usize::MAX)?;
        let mut lista = Lista { trama: principal, desde: LISTA_SCSI, cadenas, cadenas_bus: self.areas.bus_en(desde + trama), segmento: trama };
        let cadena = lista.mpi(&tramos, p.sentido == Sentido::AlAparato)?;
        principal[2] = cadena;
        self.areas.copiar_a(desde, &area);
        self.largos[n] = Some(p.largo);
        controlador::pci::dma::publicar();
        self.regs.escribir32(COLA_ORDENES, self.areas.bus_en(desde) as u32);
        Ok(())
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

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn sano(&mut self) -> Result<(), Fallo> {
        let t = self.regs.leer32(timbre::TIMBRE);
        if t == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("la controladora"));
        }
        if self.estado() == timbre::ESTADO_OPERANDO {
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
        format!(
            "Fusion-MPT {}: producto {:#06x}, firmware {}.{:02}.{:02}.{:02}, MPI {}.{:02}, puerto {}, {} órdenes, tramas de {} bytes, {}",
            if d.tipo_puerto == PUERTO_SAS { "SAS" } else { "SCSI" },
            d.producto,
            d.firmware >> 24,
            (d.firmware >> 16) & 0xff,
            (d.firmware >> 8) & 0xff,
            d.firmware & 0xff,
            d.version_mpi >> 8,
            d.version_mpi & 0xff,
            d.puertos,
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
