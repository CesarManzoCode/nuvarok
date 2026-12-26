//! Un ConnectX o ConnectX-2/3 entero: arranque, canales, reparto por RSS,
//! envío, sucesos, vigilancia, reinicio y apagado. Cada función PCI maneja un
//! puerto.
//!
//! El vector MSI-X 0 es el de la EQ de sucesos y el i+1 el de la EQ del canal
//! i, con su cola de envío y su cola de recepción.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::familias::Reanudacion;
use controlador::familias::red::{
    Capacidades, Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades, Trama,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Fallo};
use rednube::{Cabeceras, Red, Reinicios, TRAMAS_POR_VUELTA, Vigia};

use crate::arranque::{self, Prestada};
use crate::colas::{Contexto, Descargas, Envios, Eq, MAXIMA_CABECERA, Mesa, Recepciones};
use crate::direccion::{Caso, Grupos};
use crate::hcr::{Ordenes, op};
use crate::puerto;
use crate::recursos::{self, Equipo, Puerto, Reparto, banderas};

const MAX_CANALES: u32 = 4;
const LOG_ENVIOS: u32 = 9;
const LOG_EQ: u32 = 10;
const LOG_EQ_SUCESOS: u32 = 8;
/// Cabecera, etiqueta y CRC sobre el MTU.
const SOBRA_MTU: u32 = 22;
const MTU_TOPE: u16 = 9600;
/// Con más grupos que estos se aceptan todos.
const MAX_GRUPOS: usize = 128;
/// La trama más corta que se le da al chip.
const MINIMA: usize = 17;
/// Bytes que como mucho se le dan de una vez para segmentar.
const MAX_SEGMENTAR: u32 = 65535;

/// Tipos de suceso.
mod suceso {
    pub const TERMINACION: u8 = 0x00;
    pub const ERROR_CQ: u8 = 0x04;
    pub const CATASTROFE_LOCAL: u8 = 0x08;
    pub const PUERTO: u8 = 0x09;
    pub const AVISO_GRAVE: u8 = 0x1b;
}

/// Errores de colas que obligan a reiniciar.
const ERRORES_COLA: [u8; 6] = [0x05, 0x06, 0x07, 0x10, 0x11, 0x12];

/// Los sucesos que se piden en la EQ de sucesos.
const MASCARA: u64 = 1 << 1
    | 1 << 2
    | 1 << 3
    | 1 << 4
    | 1 << 5
    | 1 << 6
    | 1 << 7
    | 1 << 8
    | 1 << 9
    | 1 << 0x0e
    | 1 << 0x10
    | 1 << 0x11
    | 1 << 0x12
    | 1 << 0x13
    | 1 << 0x14
    | 1 << 0x1b
    | 1 << 0x1c;

const VIRTUALES: [u16; 2] = [0x1002, 0x1004];

fn nombre_chip(id: u16) -> &'static str {
    match id {
        0x1002 => "ConnectX-2 (función virtual)",
        0x1003 => "ConnectX-3",
        0x1004 => "ConnectX-3 (función virtual)",
        0x1007 => "ConnectX-3 Pro",
        0x1005..=0x1010 => "ConnectX-3 (variante)",
        _ => "ConnectX o ConnectX-2",
    }
}

struct Canal {
    eq: Eq,
    tx: Envios,
    rx: Recepciones,
    vigia: Vigia,
}

/// La QP que reparte y la memoria que su contexto nombra.
struct Rss {
    qpn: u32,
    _pila: Coherente,
    _registro: Coherente,
}

/// Lo que existe mientras el aparato está en marcha.
struct Activo {
    o: Ordenes,
    dma: Dma,
    equipo: Equipo,
    reparto: Reparto,
    /// La memoria del firmware y sus tablas (función física).
    prestada: Prestada,
    bar0: Option<Registros>,
    bar2: Registros,
    /// El búfer de fallos del firmware: dónde dijo que está `(BAR, desde,
    /// palabras)` y, ya mapeado, `(registros, desde, palabras)`.
    fallos_en: Option<(u32, u64, u32)>,
    fallos: Option<(Registros, usize, usize)>,
    puerto: Puerto,
    /// Dónde está dentro del BAR 2 la página de timbres.
    uar_en: usize,
    llave: Option<u32>,
    sucesos: Option<Eq>,
    canales: Vec<Canal>,
    rss: Option<Rss>,
    grupos: Option<Grupos>,
    /// Donde suman las QP (el contador sumidero).
    contador: u8,
    eq_primera: u32,
    eq_cuantas: u32,
}

impl Activo {
    fn mesa(&mut self) -> Mesa<'_> {
        Mesa {
            o: &mut self.o,
            dma: &self.dma,
            equipo: &self.equipo,
            reparto: &mut self.reparto,
            prestada: self.bar0.is_some().then_some(&self.prestada),
        }
    }

    /// Lo que dejó el firmware en su búfer de fallos; `None` si está limpio.
    fn volcar_fallos(&self) -> Option<String> {
        let (r, desde, palabras) = self.fallos.as_ref()?;
        if r.leer32(*desde) == 0 {
            return None;
        }
        let v: Vec<String> =
            (0..*palabras).map(|i| format!("{:08x}", u32::from_be(r.leer32(*desde + i * 4)))).collect();
        Some(v.join(" "))
    }
}

#[derive(Default)]
struct Cuentas {
    rx_tramas: u64,
    rx_bytes: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    interrupciones: u64,
}

pub struct Mlx4 {
    aparato: Aparato,
    avisos: Avisos,
    pub diario: Diario,
    id: u16,
    virtual_: bool,
    vectores: Option<Vectores>,
    activo: Option<Activo>,
    mac: [u8; 6],
    mtu: u16,
    mtu_maximo: u16,
    version_fw: (u32, u32, u32),
    log_gso: u32,
    banderas: u64,
    puerto: u8,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    pub enlace: EstadoEnlace,
    dicho: EstadoEnlace,
    despertar: bool,
    cuentas: Cuentas,
    del_puerto: Contadores,
    reinicios: Reinicios,
    vueltas: u32,
    pub ausente: bool,
    suspendido: bool,
}

/// El búfer de recepción para un MTU: toda la trama en uno.
fn bufer(mtu: u16) -> usize {
    ((u32::from(mtu) + SOBRA_MTU) as usize).next_power_of_two().max(2048)
}

/// La suma de Internet de `d` desde `desde`, escrita en `lugar` (donde ya viene
/// la de la seudocabecera).
fn sumar_en_programa(d: &mut [u8], desde: usize, lugar: usize) {
    let mut suma = 0u64;
    for par in d.get(desde..).unwrap_or(&[]).chunks(2) {
        suma += u64::from(par[0]) << 8 | par.get(1).map_or(0, |&b| u64::from(b));
    }
    while suma >> 16 != 0 {
        suma = (suma & 0xffff) + (suma >> 16);
    }
    let mut s = !(suma as u16);
    if s == 0 {
        s = 0xffff;
    }
    if let Some(t) = d.get_mut(lugar..lugar + 2) {
        t.copy_from_slice(&s.to_be_bytes());
    }
}

fn mac_de(v: u64) -> [u8; 6] {
    let [_, _, a, b, c, d, e, f] = v.to_be_bytes();
    [a, b, c, d, e, f]
}

fn numero_de(m: &[u8; 6]) -> u64 {
    m.iter().fold(0, |n, &b| n << 8 | u64::from(b))
}

/// El puerto que se maneja: el primero con enlace, o el primero de Ethernet.
fn elegir(o: &mut Ordenes, equipo: &Equipo) -> Result<Puerto, Fallo> {
    let hay: Vec<Puerto> = equipo.puertos.iter().copied().filter(|p| p.numero != 0).collect();
    for p in &hay {
        if puerto::enlace(o, p.numero)?.arriba {
            return Ok(*p);
        }
    }
    hay.first().copied().ok_or_else(|| {
        Fallo::no_soportado("un aparato sin puertos en Ethernet (se cambia con la herramienta del fabricante)")
    })
}

/// Las colas de los canales y la QP que reparte entre ellos, sobre el HCA ya
/// iniciado.
fn crear_colas(a: &mut Activo, mtu: u16, canales: u32) -> Result<(), Fallo> {
    let Puerto { numero: puerto, .. } = a.puerto;
    let contador = a.contador;
    let tam = bufer(mtu);
    let log_rx = if tam > 4096 { 9 } else { 10 };
    let llave = {
        let mut mesa = a.mesa();
        mesa.llave()?
    };
    a.llave = Some(llave);
    let base = {
        let mesa = a.mesa();
        mesa.reparto.qps(mesa.o, canales)?
    };
    for i in 0..canales {
        let numero_eq = a.eq_primera + 1 + i;
        let mut mesa = a.mesa();
        let eq = Eq::crear(&mut mesa, numero_eq, LOG_EQ, (i + 1) as u8)?;
        let rx = Recepciones::crear(&mut mesa, puerto, base + i, log_rx, tam, numero_eq, llave, contador)?;
        let tx = Envios::crear(&mut mesa, puerto, LOG_ENVIOS, numero_eq, contador)?;
        a.canales.push(Canal { eq, tx, rx, vigia: Vigia::default() });
    }
    // La QP de reparto: sin colas propias.
    let pila = a.dma.coherente(4096)?;
    let registro = a.dma.coherente(64)?;
    let cq = a.canales.first().map_or(0, |c| c.rx.cq.numero);
    let udp = a.equipo.banderas & banderas::RSS_UDP != 0;
    let toeplitz = a.equipo.rss_toeplitz;
    let mut mesa = a.mesa();
    let qpn = mesa.reparto.qps(mesa.o, 1)?;
    let mtt = mesa.mtt(&pila)?;
    let mut c = Contexto::nuevo(mesa.equipo, puerto, qpn, cq, contador);
    c.reparto(base, canales, udp, toeplitz, &rednube::CLAVE_RSS);
    c.levantar(mesa.o, qpn, mtt)?;
    a.rss = Some(Rss { qpn, _pila: pila, _registro: registro });
    Ok(())
}

impl Mlx4 {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario) -> Result<Mlx4, Fallo> {
        let capacidades = controlador::pci::Capacidades::de(&aparato);
        let id = capacidades.leer16(2)?;
        capacidades.despertar()?;
        let mut yo = Mlx4 {
            aparato,
            avisos,
            diario,
            id,
            virtual_: VIRTUALES.contains(&id),
            vectores: None,
            activo: None,
            mac: [0; 6],
            mtu: 1500,
            mtu_maximo: 1500,
            version_fw: (0, 0, 0),
            log_gso: 0,
            banderas: 0,
            puerto: 0,
            // Al arrancar se aceptan todos los grupos.
            filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
            vlan: None,
            enlace: EstadoEnlace::default(),
            dicho: EstadoEnlace::default(),
            despertar: false,
            cuentas: Cuentas::default(),
            del_puerto: Contadores::default(),
            reinicios: Reinicios::default(),
            vueltas: 0,
            ausente: false,
            suspendido: false,
        };
        yo.levantar()?;
        yo.dicho = yo.enlace;
        Ok(yo)
    }

    /// Arranca el HCA (o saluda a la función física) sin crear colas todavía.
    fn encender(&mut self) -> Result<Activo, Fallo> {
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("encender el bus maestro", e))?;
        let dma = Dma::nuevo(&self.aparato, 64)?;
        let bar2 = Registros::bar(&self.aparato, 2, 0x1000)?;
        let mut contador = 0xff;
        if self.virtual_ {
            let mut o = Ordenes::virtual_(Registros::bar(&self.aparato, 2, 0x1000)?, &dma)?;
            return match arranque::virtual_(&mut o, &mut contador) {
                Ok(a) => Ok(Self::activo(o, dma, a, Prestada::default(), None, bar2, contador)),
                Err(f) => {
                    let _ = o.soltar_virtual();
                    Err(f)
                }
            };
        }
        let bar0 = Registros::bar(&self.aparato, 0, 0x806a0)?;
        let mut o = Ordenes::fisica(Registros::bar(&self.aparato, 0, 0x806a0)?, &dma)?;
        let mut prestada = Prestada::default();
        match arranque::fisica(&mut o, &bar0, &dma, &mut prestada, &mut contador) {
            Ok(a) => Ok(Self::activo(o, dma, a, prestada, Some(bar0), bar2, contador)),
            Err(f) => {
                // Antes de soltar la memoria, que el aparato deje de usarla.
                self.reiniciar_funcion();
                if prestada.tomado {
                    bar0.escribir32(0x8069c, 0);
                }
                Err(f)
            }
        }
    }

    fn activo(
        o: Ordenes,
        dma: Dma,
        a: arranque::Arrancado,
        prestada: Prestada,
        bar0: Option<Registros>,
        bar2: Registros,
        contador: u8,
    ) -> Activo {
        Activo {
            o,
            dma,
            equipo: a.equipo,
            reparto: a.reparto,
            prestada,
            bar0,
            bar2,
            fallos_en: a.fallos,
            fallos: None,
            puerto: Puerto::default(),
            uar_en: 0,
            llave: None,
            sucesos: None,
            canales: Vec::new(),
            rss: None,
            grupos: None,
            contador,
            eq_primera: a.eq_primera,
            eq_cuantas: a.eq_cuantas,
        }
    }

    fn levantar(&mut self) -> Result<(), Fallo> {
        let mut a = self.encender()?;
        if let Some((bar, desde, palabras)) = a.fallos_en {
            // Basta con las primeras palabras; lo demás lo dice el firmware.
            let palabras = palabras.min(64) as usize;
            match usize::try_from(desde) {
                Ok(desde) if palabras != 0 && desde % 4 == 0 && bar < 6 => {
                    match Registros::bar(&self.aparato, bar, desde.saturating_add(palabras * 4)) {
                        Ok(r) => a.fallos = Some((r, desde, palabras)),
                        Err(f) => self.diario.anotar(format!("sin el búfer de fallos del firmware: {}", f)),
                    }
                }
                _ => self.diario.anotar("el firmware no dio un búfer de fallos usable"),
            }
        }
        match self.montar(&mut a) {
            Ok(()) => {
                self.activo = Some(a);
                self.revisar_puerto();
                Ok(())
            }
            Err(f) => {
                self.cortar(a);
                Err(f)
            }
        }
    }

    fn montar(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        self.version_fw = a.equipo.version;
        self.log_gso = a.equipo.log_gso;
        self.banderas = a.equipo.banderas;
        a.puerto = elegir(&mut a.o, &a.equipo)?;
        self.puerto = a.puerto.numero;
        self.mtu_maximo = a.puerto.mtu_eth.saturating_sub(SOBRA_MTU as u16).min(MTU_TOPE).max(1500);
        self.mtu = self.mtu.min(self.mtu_maximo);
        // Una fijada con `fijar_mac` se conserva entre reinicios.
        if !rednube::mac_valida(&self.mac) {
            let de_fabrica = mac_de(a.puerto.mac);
            self.mac = if rednube::mac_valida(&de_fabrica) {
                de_fabrica
            } else {
                let m = rednube::mac_al_azar();
                self.diario.avisar(format!("el aparato no trae dirección: se usa {}", rednube::texto_mac(&m)));
                m
            };
        }
        // La página de timbres dentro del BAR 2.
        let paginas = a.bar2.largo() / 4096;
        let uar = a.equipo.uar as usize;
        a.uar_en = if self.virtual_ { uar % paginas.max(1) * 4096 } else { uar * 4096 };
        if a.uar_en + 4096 > a.bar2.largo() {
            return Err(Fallo::protocolo(format!("la página de timbres {} queda fuera del BAR 2", uar)));
        }

        // Vectores: uno para los sucesos y uno por canal.
        let hay = self
            .aparato
            .capacidad_interrupciones(ModoInterrupcion::MsiX)
            .map_err(|e| Fallo::sistema("contar los vectores MSI-X", e))?;
        let posibles = MAX_CANALES.min(hay.saturating_sub(1)).min(a.eq_cuantas.saturating_sub(1)).max(1);
        if self.vectores.is_none() {
            self.vectores =
                Some(Vectores::pedir_de(&self.aparato, &self.avisos, 0, posibles + 1, 2, &[ModoInterrupcion::MsiX])?);
        }
        let canales = self.vectores.as_ref().map_or(2, Vectores::cantidad).saturating_sub(1).clamp(1, posibles);
        // Las colas repartidas tienen que ser una potencia de dos.
        let canales = 1u32 << canales.ilog2().min(a.equipo.log_tabla_rss);

        let numero = a.eq_primera;
        let eq = Eq::crear(&mut a.mesa(), numero, LOG_EQ_SUCESOS, 0)?;
        a.o.simple(op::MAP_EQ, 0, numero, MASCARA)?;
        eq.timbre(&a.bar2);
        a.sucesos = Some(eq);

        puerto::general(&mut a.o, self.puerto, self.mtu)?;
        if a.bar0.is_some() {
            puerto::tabla_mac(&mut a.o, self.puerto, numero_de(&self.mac))?;
        } else {
            recursos::anotar_mac(&mut a.o, self.puerto, numero_de(&self.mac))?;
        }
        puerto::filtro_vlan(&mut a.o, self.puerto, self.vlan_en_puerto())?;
        if let Err(f) = puerto::sin_filtro_multi(&mut a.o, self.puerto) {
            self.diario.anotar(format!("filtro de multidifusión del puerto: {}", f));
        }

        crear_colas(a, self.mtu, canales)?;
        puerto::iniciar(&mut a.o, self.puerto)?;

        let qpn = a.rss.as_ref().map_or(0, |r| r.qpn);
        a.grupos = Some(Grupos::nuevo(a.equipo.direccion, self.puerto, qpn, a.equipo.hash_mc));
        self.aplicar_filtro(a)?;

        for c in &a.canales {
            c.tx.cq.armar(&a.bar2, a.uar_en);
            c.rx.cq.armar(&a.bar2, a.uar_en);
            c.eq.timbre(&a.bar2);
        }
        if a.bar0.is_some()
            && self.puede_despertar()
            && let Err(f) = puerto::despertar(&mut a.o, self.puerto, false)
        {
            self.diario.anotar(format!("no se pudo quitar el despertar: {}", f));
        }
        Ok(())
    }

    /// Las VLAN que filtra el puerto; en modo promiscuo, ninguna.
    fn vlan_en_puerto(&self) -> Option<&[u16]> {
        if self.filtro.promiscuo { None } else { self.vlan.as_deref() }
    }

    /// Qué tramas se quieren según la MAC y el filtro.
    fn casos(&self) -> Vec<Caso> {
        let mut c = alloc::vec![Caso::Uc(self.mac), Caso::Mc([0xff; 6])];
        let f = &self.filtro;
        for &d in f.direcciones.iter().take(MAX_GRUPOS) {
            c.push(Caso::Uc(d));
        }
        if f.todos_los_grupos || f.promiscuo || f.grupos.len() > MAX_GRUPOS {
            c.push(Caso::TodoMc);
        } else {
            for &g in &f.grupos {
                c.push(Caso::Mc(g));
            }
        }
        if f.promiscuo || f.direcciones.len() > MAX_GRUPOS {
            c.push(Caso::TodoUc);
        }
        c
    }

    fn aplicar_filtro(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        let casos = self.casos();
        let Some(g) = &mut a.grupos else { return Ok(()) };
        g.aplicar(&mut a.o, &casos)
    }

    /// Con el aparato en marcha, vuelve a aplicar direcciones y VLAN.
    fn refiltrar(&mut self) -> Result<(), Fallo> {
        if self.ausente || self.suspendido {
            return Err(Fallo::ausente("cambiar los filtros"));
        }
        let Some(mut a) = self.activo.take() else { return Err(Fallo::ausente("cambiar los filtros")) };
        let r = puerto::filtro_vlan(&mut a.o, self.puerto, self.vlan_en_puerto()).and_then(|()| self.aplicar_filtro(&mut a));
        self.activo = Some(a);
        r
    }

    fn reiniciar_funcion(&mut self) {
        if let Err(e) = self.aparato.bus_maestro(false) {
            self.diario.avisar(format!("no se pudo apagar el bus maestro: {:?}", e));
        }
        if let Err(e) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo reiniciar la función PCI: {:?}", e));
        }
    }

    /// Sin orden: se reinicia la función antes de soltar la memoria que el
    /// aparato pudiera estar usando.
    fn cortar(&mut self, mut a: Activo) {
        if self.virtual_
            && let Err(f) = a.o.soltar_virtual()
        {
            self.diario.avisar(format!("la función física no recuperó los recursos: {}", f));
        }
        self.reiniciar_funcion();
        if a.prestada.tomado
            && let Some(bar0) = &a.bar0
        {
            bar0.escribir32(0x8069c, 0);
        }
        drop(a);
    }

    /// Cierra en orden. Si algo no sale, corta.
    fn apagar(&mut self) {
        let Some(mut a) = self.activo.take() else { return };
        if a.o.rota || self.ausente {
            self.cortar(a);
            return;
        }
        match self.desmontar(&mut a) {
            Ok(()) => {
                if let Err(e) = self.aparato.bus_maestro(false) {
                    self.diario.avisar(format!("no se pudo apagar el bus maestro: {:?}", e));
                }
                drop(a);
            }
            Err(f) => {
                self.diario.avisar(format!("apagado del HCA: {}", f));
                self.cortar(a);
            }
        }
    }

    fn desmontar(&mut self, a: &mut Activo) -> Result<(), Fallo> {
        // Lo que falle al soltar lo limpia el cierre del HCA: se sigue igual.
        let mut anotar = |r: Result<(), Fallo>| {
            if let Err(f) = r {
                self.diario.anotar(format!("al cerrar: {}", f));
            }
        };
        if let Some(mut g) = a.grupos.take() {
            anotar(g.aplicar(&mut a.o, &[]));
        }
        let qps = a.rss.iter().map(|r| r.qpn).chain(a.canales.iter().flat_map(|c| [c.tx.qpn, c.rx.qpn]));
        for qpn in qps {
            anotar(a.o.simple(op::TO_RST_QP, 2, qpn, 0));
        }
        anotar(puerto::cerrar(&mut a.o, self.puerto));
        for c in &a.canales {
            anotar(a.o.simple(op::HW2SW_CQ, 1, c.tx.cq.numero, 0));
            anotar(a.o.simple(op::HW2SW_CQ, 1, c.rx.cq.numero, 0));
            anotar(a.o.simple(op::HW2SW_EQ, 1, c.eq.numero, 0));
        }
        if let Some(e) = &a.sucesos {
            anotar(a.o.simple(op::MAP_EQ, 0, 1 << 31 | e.numero, MASCARA));
            anotar(a.o.simple(op::HW2SW_EQ, 1, e.numero, 0));
        }
        if let Some(llave) = a.llave.take() {
            anotar(a.o.simple(op::HW2SW_MPT, 1, llave >> 8 | llave << 24, 0));
        }
        match &a.bar0 {
            Some(bar0) => arranque::cerrar(&mut a.o, bar0, &a.prestada),
            None => a.o.soltar_virtual(),
        }
    }

    fn reiniciar(&mut self, texto: &str) {
        self.diario.avisar(format!("se reinicia el aparato: {}", texto));
        if let Some(a) = &self.activo
            && let Some(t) = a.volcar_fallos()
        {
            self.diario.avisar(format!("fallo del firmware: {}", t));
        }
        let permitido = self.reinicios.permitir(monotonico());
        if let Some(a) = self.activo.take() {
            self.cortar(a);
        }
        self.enlace = EstadoEnlace::default();
        if !permitido {
            self.diario.avisar("demasiados reinicios seguidos: se da por perdido");
            self.ausente = true;
            return;
        }
        if let Err(f) = self.levantar() {
            self.diario.avisar(format!("no volvió a arrancar: {}", f));
            self.ausente = true;
        }
    }

    fn revisar_puerto(&mut self) {
        let Some(a) = &mut self.activo else { return };
        match puerto::enlace(&mut a.o, self.puerto) {
            Ok(e) => self.enlace = e,
            Err(f) => self.diario.anotar(format!("estado del puerto: {}", f)),
        }
    }

    fn cambio(&mut self) -> Option<EstadoEnlace> {
        (self.enlace != self.dicho).then(|| {
            self.dicho = self.enlace;
            self.enlace
        })
    }

    /// Atiende la EQ de sucesos. `Some` si hay que reiniciar.
    fn atender_sucesos(&mut self) -> Option<String> {
        let a = self.activo.as_mut()?;
        let eq = a.sucesos.as_mut()?;
        let mut falla = None;
        let mut puerto_cambio = false;
        for _ in 0..1u32 << LOG_EQ_SUCESOS {
            let Some(s) = eq.siguiente() else { break };
            match s.tipo {
                suceso::PUERTO => puerto_cambio = true,
                suceso::ERROR_CQ => {
                    falla = Some(format!(
                        "error en la CQ {} (síndrome {:#04x})",
                        s.dato[0] & 0x00ff_ffff,
                        s.dato[2] & 0xff
                    ));
                }
                suceso::CATASTROFE_LOCAL => falla = Some(String::from("el aparato avisó de un error grave")),
                suceso::AVISO_GRAVE => self.diario.avisar("aviso de temperatura alta"),
                t if ERRORES_COLA.contains(&t) => {
                    falla = Some(format!("error {:#04x} en la cola {}", t, s.dato[0] & 0x00ff_ffff));
                }
                otro => self.diario.anotar(format!("suceso {:#04x}/{} sin atender", otro, s.subtipo)),
            }
        }
        eq.timbre(&a.bar2);
        if puerto_cambio {
            self.revisar_puerto();
        }
        falla
    }

    fn atender_canal(&mut self, i: usize, numero: u32, tramas: &mut Vec<Trama>) -> Option<String> {
        let reponer = self.vlan.is_none();
        let a = self.activo.as_mut()?;
        let c = a.canales.get_mut(i)?;
        for _ in 0..1u32 << LOG_EQ {
            let Some(s) = c.eq.siguiente() else { break };
            if s.tipo == suceso::TERMINACION {
                let cq = s.dato[0] & 0x00ff_ffff;
                if cq == c.tx.cq.numero {
                    c.tx.cq.avisada();
                } else if cq == c.rx.cq.numero {
                    c.rx.cq.avisada();
                }
            }
        }
        let envio = c.tx.recoger();
        c.rx.recoger(i as u16, TRAMAS_POR_VUELTA, reponer, tramas);
        c.tx.cq.armar(&a.bar2, a.uar_en);
        if c.rx.cq.hay() {
            if let Err(f) = self.avisos.avisar(numero, [0; 4]) {
                self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
                c.rx.cq.armar(&a.bar2, a.uar_en);
            }
        } else {
            c.rx.cq.armar(&a.bar2, a.uar_en);
        }
        c.eq.timbre(&a.bar2);
        envio.err()
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        self.cuentas.interrupciones = self.cuentas.interrupciones.saturating_add(1);
        if self.suspendido || self.ausente {
            return novedades;
        }
        let falla = if numero == 0 {
            self.atender_sucesos()
        } else {
            self.atender_canal(numero as usize - 1, numero, &mut novedades.tramas)
        };
        for t in &novedades.tramas {
            self.cuentas.rx_tramas = self.cuentas.rx_tramas.saturating_add(1);
            self.cuentas.rx_bytes = self.cuentas.rx_bytes.saturating_add(t.datos.len() as u64);
        }
        if let Some(texto) = falla {
            self.reiniciar(&texto);
        }
        if let Some(v) = &self.vectores
            && numero < v.cantidad()
            && let Err(f) = v.confirmar(numero)
        {
            self.diario.anotar(format!("interrupción {}: {}", numero, f));
        }
        if numero == 0 {
            novedades.enlace = self.cambio();
        }
        novedades
    }

    /// El aparato dejó de estar en el bus.
    fn retirado(&self) -> bool {
        matches!(controlador::pci::Capacidades::de(&self.aparato).leer16(0), Ok(0xffff))
    }

    /// Cada segundo: retiro, fallos, sucesos, colas colgadas, enlace y
    /// contadores.
    pub fn revisar(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.retirado() {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            self.apagar();
            return self.cambio();
        }
        let mut falla = self.atender_sucesos();
        let ahora = monotonico();
        if let Some(a) = &mut self.activo {
            if a.volcar_fallos().is_some() {
                falla = Some(String::from("el firmware declaró un fallo"));
            }
            if a.o.canal_con_error() {
                falla = Some(String::from("la función física cayó en un error interno"));
            }
            if a.o.rota {
                falla = Some(String::from("una orden quedó sin respuesta"));
            }
            for (i, c) in a.canales.iter_mut().enumerate() {
                // Por si se perdió una interrupción.
                if let Err(t) = c.tx.recoger() {
                    falla = Some(t);
                }
                if c.vigia.colgada(c.tx.hechos, c.tx.pendientes() != 0, ahora) {
                    falla = Some(format!("la cola de envío {} dejó de avanzar", i));
                }
                if c.rx.cq.hay()
                    && let Err(f) = self.avisos.avisar(i as u32 + 1, [0; 4])
                {
                    self.diario.anotar(format!("aviso de recepción: {}", f));
                }
            }
        }
        if let Some(texto) = falla {
            self.reiniciar(&texto);
        }
        self.revisar_puerto();
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas % 5 == 1
            && let Some(a) = &mut self.activo
            && a.bar0.is_some()
        {
            match puerto::contadores(&mut a.o, self.puerto) {
                Ok(c) => self.del_puerto = c,
                Err(f) => self.diario.anotar(format!("contadores del puerto: {}", f)),
            }
        }
        self.cambio()
    }

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        let c = rednube::revisar_envio(envio, &self.capacidades(), self.mtu)?;
        let virtual_ = self.virtual_;
        let Some(a) = &mut self.activo else { return Err(ErrorTx::Ausente) };
        let Some(llave) = a.llave else { return Err(ErrorTx::Ausente) };
        let Some(canal) = a.canales.get_mut(usize::from(envio.cola)) else { return Err(ErrorTx::NoSoportado) };

        let mut datos = envio.datos.to_vec();
        let mut d = Descargas { vlan: envio.vlan, ..Descargas::default() };
        if let Some(mss) = envio.segmentar {
            if c.datos > MAXIMA_CABECERA {
                return Err(ErrorTx::NoSoportado);
            }
            rednube::seudocabecera_sin_largo(&mut datos, &c);
            d.segmentar = Some((mss, c.datos));
            d.suma_ip = c.red == Red::Ipv4;
            d.suma_l4 = true;
        } else if let Some(s) = envio.suma {
            if Self::del_chip(&c, usize::from(s.desde), usize::from(s.lugar)) {
                d.suma_ip = c.red == Red::Ipv4;
                d.suma_l4 = true;
            } else {
                sumar_en_programa(&mut datos, usize::from(s.desde), usize::from(s.lugar));
            }
        }
        if datos.len() < MINIMA {
            datos.resize(MINIMA, 0);
        }
        if virtual_ {
            d.destino = datos.get(..6).and_then(|m| m.try_into().ok());
        }
        match canal.tx.poner(&a.bar2, a.uar_en, llave, &[&datos], &d) {
            Ok(()) => {
                self.cuentas.tx_tramas = self.cuentas.tx_tramas.saturating_add(1);
                self.cuentas.tx_bytes = self.cuentas.tx_bytes.saturating_add(datos.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.cuentas.tx_errores = self.cuentas.tx_errores.saturating_add(1);
                Err(e)
            }
        }
    }

    /// El chip pone las sumas de TCP y UDP donde él las reconoce.
    fn del_chip(c: &Cabeceras, desde: usize, lugar: usize) -> bool {
        let en = match c.protocolo {
            6 => c.l4 + 16,
            17 => c.l4 + 6,
            _ => return false,
        };
        desde == c.l4 && lugar == en
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn chip(&self) -> String {
        format!("NVIDIA Mellanox {} (15b3:{:04x})", nombre_chip(self.id), self.id)
    }

    fn colas(&self) -> u16 {
        self.activo.as_ref().map_or(1, |a| a.canales.len().max(1) as u16)
    }

    fn puede_despertar(&self) -> bool {
        let bit = match self.puerto {
            1 => banderas::DESPERTAR_P1,
            2 => banderas::DESPERTAR_P2,
            _ => 0,
        };
        !self.virtual_ && self.banderas & bit != 0
    }

    pub fn capacidades(&self) -> Capacidades {
        let segmentacion =
            if self.log_gso != 0 { (1u32 << self.log_gso.min(30)).min(MAX_SEGMENTAR) } else { 0 };
        Capacidades {
            mtu_maximo: self.mtu_maximo,
            colas_envio: self.colas(),
            colas_recepcion: self.colas(),
            suma_envio: true,
            suma_recepcion: true,
            segmentacion,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: 0,
            despierta_magico: self.puede_despertar(),
            despierta_enlace: false,
        }
    }

    pub fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !rednube::mac_valida(&mac) {
            return Err(Fallo::nuevo(Causa::Argumento, "esa dirección no sirve para un equipo"));
        }
        if self.ausente || self.suspendido {
            return Err(Fallo::ausente("cambiar la dirección"));
        }
        let puerto = self.puerto;
        let Some(a) = &mut self.activo else { return Err(Fallo::ausente("cambiar la dirección")) };
        if a.bar0.is_some() {
            puerto::tabla_mac(&mut a.o, puerto, numero_de(&mac))?;
        } else {
            recursos::anotar_mac(&mut a.o, puerto, numero_de(&mac))?;
        }
        let anterior = self.mac;
        self.mac = mac;
        self.refiltrar().inspect_err(|_| self.mac = anterior)
    }

    pub fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        let anterior = core::mem::replace(&mut self.filtro, filtro.clone());
        self.refiltrar().inspect_err(|_| self.filtro = anterior)
    }

    pub fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        let anterior = core::mem::replace(&mut self.vlan, vlan.map(<[u16]>::to_vec));
        self.refiltrar().inspect_err(|_| self.vlan = anterior)
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(68..=self.mtu_maximo).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU va de 68 a {}", self.mtu_maximo)));
        }
        if self.ausente || self.suspendido {
            return Err(Fallo::ausente("cambiar el MTU"));
        }
        let anterior = self.mtu;
        if bufer(mtu) == bufer(anterior) {
            let puerto = self.puerto;
            let Some(a) = &mut self.activo else { return Err(Fallo::ausente("cambiar el MTU")) };
            puerto::general(&mut a.o, puerto, mtu)?;
            self.mtu = mtu;
            return Ok(());
        }
        // Cambian los búferes: se arman las colas de nuevo.
        self.apagar();
        self.mtu = mtu;
        if let Err(f) = self.levantar() {
            self.mtu = anterior;
            self.diario.avisar(format!("con MTU {} no arrancó ({}); se vuelve a {}", mtu, f, anterior));
            if let Err(g) = self.levantar() {
                self.diario.avisar(format!("no volvió a arrancar: {}", g));
                self.ausente = true;
            }
            return Err(f);
        }
        Ok(())
    }

    pub fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        match como {
            // El puerto ya negocia todo lo que puede.
            Negociar::Todo => Ok(()),
            _ => Err(Fallo::no_soportado("elegir la velocidad en ConnectX-2 y 3")),
        }
    }

    pub fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if (que.magico && !self.puede_despertar()) || que.enlace {
            return Err(Fallo::no_soportado("despertar al equipo de esa forma"));
        }
        self.despertar = que.magico;
        Ok(())
    }

    pub fn contadores(&self) -> Contadores {
        let c = &self.cuentas;
        let (mut rx, mut tx) = (0u64, 0u64);
        if let Some(a) = &self.activo {
            for canal in &a.canales {
                rx = rx.saturating_add(canal.rx.errores);
                tx = tx.saturating_add(canal.tx.errores);
            }
        }
        let p = &self.del_puerto;
        let mut otros = alloc::vec![(String::from("reinicios"), self.reinicios.total)];
        if !self.virtual_ {
            otros.extend([
                (String::from("tramas recibidas según el puerto"), p.rx_tramas),
                (String::from("bytes recibidos según el puerto"), p.rx_bytes),
                (String::from("tramas enviadas según el puerto"), p.tx_tramas),
                (String::from("bytes enviados según el puerto"), p.tx_bytes),
            ]);
        }
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: rx.saturating_add(p.rx_errores),
            rx_perdidas: p.rx_perdidas,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores.saturating_add(tx).saturating_add(p.tx_errores),
            interrupciones: c.interrupciones,
            otros,
        }
    }

    pub fn describir(&self) -> String {
        let (mayor, menor, rev) = self.version_fw;
        let mut t = format!(
            "{}, firmware {}.{}.{}, puerto {}, {} canales, MTU {}, MAC {}\n{}\n",
            self.chip(),
            mayor,
            menor,
            rev,
            self.puerto,
            self.colas(),
            self.mtu,
            rednube::texto_mac(&self.mac),
            self.enlace.texto()
        );
        if let Some(a) = &self.activo {
            for (i, c) in a.canales.iter().enumerate() {
                t.push_str(&format!(
                    "canal {}: envío QP {} ({} pendientes), recepción QP {} con búferes de {} bytes\n",
                    i,
                    c.tx.qpn,
                    c.tx.pendientes(),
                    c.rx.qpn,
                    c.rx.tam
                ));
            }
        }
        t
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let perdidas: usize = self.activo.as_ref().map_or(0, |a| a.canales.iter().map(|c| c.tx.pendientes()).sum());
        let mut notas = Vec::new();
        let puerto = self.puerto;
        if self.despertar
            && let Some(a) = &mut self.activo
        {
            match puerto::despertar(&mut a.o, puerto, true) {
                Ok(()) => notas.push(String::from("queda armado para despertar al equipo")),
                Err(f) => notas.push(format!("no se pudo armar el despertar: {}", f)),
            }
        }
        self.apagar();
        self.suspendido = true;
        self.enlace = EstadoEnlace::default();
        self.dicho = self.enlace;
        notas.push(format!("HCA cerrado; {} envíos sin confirmar", perdidas));
        notas
    }

    pub fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        // La tabla MSI-X no sobrevive a la suspensión: se pide de nuevo.
        self.vectores = None;
        controlador::pci::Capacidades::de(&self.aparato).despertar()?;
        if let Err(f) = self.levantar() {
            self.ausente = true;
            return Err(f);
        }
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("HCA y colas creados de nuevo")] })
    }
}

impl Drop for Mlx4 {
    fn drop(&mut self) {
        self.apagar();
    }
}
